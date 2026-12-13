//! Preserve paid receipts and append-only usage even when a caller retained an older Job.
use super::*;
use runtime::IntentStatus as S;
use rusqlite::OptionalExtension;

pub(in crate::engine) fn check(conn: &Connection, proposed: &Job) -> Result<()> {
    let data: Option<String> = conn
        .query_row("SELECT data FROM jobs WHERE id=?1", [&proposed.id], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(data) = data else {
        return Ok(());
    };
    let stored: Job = serde_json::from_str(&data)?;
    ensure!(
        stored
            .settings
            .piazza
            .as_ref()
            .and_then(|c| c.simulation.as_ref())
            == proposed
                .settings
                .piazza
                .as_ref()
                .and_then(|c| c.simulation.as_ref()),
        "Il descrittore della simulazione salvata non può cambiare o essere rimosso: prepara un nuovo incarico"
    );
    let Some(old) = stored.piazza.as_ref() else {
        return Ok(());
    };
    let new = proposed
        .piazza
        .as_ref()
        .context("Una copia vecchia non può eliminare la stanza salvata")?;
    ensure!(
        new.seq >= old.seq,
        "La stanza su disco è più recente: rileggi l’incarico"
    );
    for (id, previous) in &old.intents {
        let next = new
            .intents
            .get(id)
            .context("Una copia vecchia non può eliminare richieste o ricevute salvate")?;
        ensure!(
            previous.input_sha256 == next.input_sha256,
            "Una richiesta salvata non può cambiare identità"
        );
        ensure!(
            previous.usage_index.is_none() || previous.usage_index == next.usage_index,
            "Collegamento al consumo cambiato"
        );
        ensure!(
            previous.turn_priority == next.turn_priority,
            "Priorità di una richiesta salvata cambiata"
        );
        let valid = previous.status == next.status
            || match previous.status {
                S::Prepared => matches!(next.status, S::InFlight | S::FailedSafe | S::Superseded),
                S::InFlight => matches!(
                    next.status,
                    S::Received | S::FailedSafe | S::Uncertain | S::Abandoned
                ),
                S::Uncertain => next.status == S::Abandoned,
                S::Received => next.status == S::Applied,
                _ => false,
            };
        ensure!(
            valid,
            "La ricevuta {id} su disco è più recente: nessun reinvio o regressione di stato"
        );
        ensure!(
            !previous.cancelled || next.cancelled,
            "Una richiesta annullata non può essere riattivata da una copia precedente"
        );
        ensure!(
            previous.receipt_sha256.is_none() || previous.receipt_sha256 == next.receipt_sha256,
            "Una ricevuta salvata non può essere rimossa o sostituita"
        );
    }
    ensure!(
        proposed.usage.len() >= stored.usage.len(),
        "Una copia vecchia non può cancellare consumi salvati"
    );
    for (old, new) in stored.usage.iter().zip(&proposed.usage) {
        ensure!(
            old.model == new.model
                && old.provider == new.provider
                && old.voice_id == new.voice_id
                && old.role == new.role
                && old.agent == new.agent
                && old.effort == new.effort
                && old.started_ms == new.started_ms,
            "Identità di un consumo salvato cambiata"
        );
        ensure!(
            old.context.is_none()
                || serde_json::to_value(&old.context)? == serde_json::to_value(&new.context)?,
            "La stima di una richiesta già registrata non può cambiare"
        );
        for (old, new) in [
            (old.input, new.input),
            (old.output, new.output),
            (old.total, new.total),
            (old.cached, new.cached),
            (old.reasoning, new.reasoning),
        ] {
            ensure!(
                old.is_none() || old == new,
                "Consumo già comunicato non può tornare sconosciuto o cambiare"
            );
        }
    }
    if let Some(record) = &old.handoff {
        let next = new
            .handoff
            .as_ref()
            .context("Una conversione salvata non può scomparire")?;
        ensure!(
            record.frozen_sha256 == next.frozen_sha256,
            "Origine e criteri iniziali della conversione non possono cambiare"
        );
        ensure!(
            !record.launched || next.launched,
            "Una conversione avviata non può tornare una preparazione nuova"
        );
    }
    if let Some(record) = &old.analysis {
        let next = new
            .analysis
            .as_ref()
            .context("Un’analisi salvata non può scomparire")?;
        ensure!(
            record.scope == next.scope && record.intent == next.intent,
            "Identità dell’analisi cambiata"
        );
        ensure!(
            !record.applied || next.applied,
            "Una proposta applicata non può tornare da applicare"
        );
        ensure!(
            !record.launched || next.launched,
            "Un incarico avviato non può tornare una preparazione nuova"
        );
        ensure!(
            record.proposal.is_none() || record.proposal == next.proposal,
            "Una proposta ricevuta non può sparire o cambiare"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::transport_tests::{Fixture, room};
    use super::*;
    fn pending() -> (Job, voices::ResolvedVoice, String) {
        let (mut job, voice) = room(VoiceId::Builder);
        job.settings.mode = WorkMode::Piazza;
        let id = runtime::stage(
            &mut job,
            runtime::Request::Model {
                voice: voice.clone(),
                messages: vec![],
            },
        )
        .unwrap();
        save(&job).unwrap();
        (job, voice, id)
    }
    fn raw(job: &Job) -> String {
        memory::connection()
            .unwrap()
            .query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))
            .unwrap()
    }
    #[test]
    fn a_stale_prepared_copy_cannot_erase_a_paid_receipt_or_send_a_duplicate_request() {
        let (mut job, voice, id) = pending();
        let mut stale = job.clone();
        job.piazza
            .as_mut()
            .unwrap()
            .intents
            .get_mut(&id)
            .unwrap()
            .status = S::InFlight;
        save(&job).unwrap();
        let ticket = metrics::begin_voice(&mut job, &voice, Default::default()).unwrap();
        metrics::finish(&mut job, ticket, None, Some(48), true).unwrap();
        payloads::received(&mut job, &id, r#"{"kind":"pass","text":"Ricevuta pagata"}"#).unwrap();
        let before = raw(&job);
        assert!(save(&stale).is_err());
        let mut f = Fixture::new(&[]);
        assert!(
            runtime::run_with(&mut stale, &AtomicBool::new(false), &|_, _| {}, &mut f).is_err()
        );
        assert!(f.calls.is_empty());
        assert_eq!(raw(&job), before);
        assert!(
            payloads::read(&job, &id)
                .unwrap()
                .contains("Ricevuta pagata")
        );
    }
    #[test]
    fn known_usage_cannot_be_rolled_back_by_a_same_cursor_event_or_an_old_save() {
        let (mut job, voice, id) = pending();
        job.piazza
            .as_mut()
            .unwrap()
            .intents
            .get_mut(&id)
            .unwrap()
            .status = S::InFlight;
        save(&job).unwrap();
        let ticket = metrics::begin_voice(&mut job, &voice, Default::default()).unwrap();
        let mut stale = job.clone();
        metrics::finish(&mut job, ticket, None, Some(48), true).unwrap();
        let before = raw(&job);
        assert!(save(&stale).is_err());
        assert!(
            events::application(
                &mut stale,
                "stale-write",
                protocol::Contribution::comment("Non perdere i consumi", "t1")
            )
            .is_err()
        );
        assert_eq!(raw(&job), before);
        assert!(events::page(&job.id, 0, 20).unwrap().is_empty());
        assert_eq!(
            phone::job(&job.id).unwrap().unwrap().usage[0].total,
            Some(48)
        );
    }
}
