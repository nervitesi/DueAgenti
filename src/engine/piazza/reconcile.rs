//! Explicit user disposition of an unknown model result. Never a retry or a guessed receipt.
use super::*;
use runtime::{IntentStatus, Request};

pub fn abandon_model(
    job_id: &str,
    intent_id: &str,
    input_sha256: &str,
    reason: &str,
) -> Result<Job> {
    ensure!(
        !reason.trim().is_empty() && reason.len() <= 4000,
        "Spiega la scelta in 1–4000 byte"
    );
    let _lease = recovery::Lease::acquire(job_id)?;
    let mut job = phone::job(job_id)?.context("Incarico assente")?;
    ensure_writable_job(&job)?;
    ensure!(
        job.active_process.is_none(),
        "Un processo ha esito incerto: ispeziona il progetto, non archiviare come richiesta modello"
    );
    let intent = job
        .piazza
        .as_ref()
        .and_then(|s| s.intents.get(intent_id))
        .context("Richiesta assente")?
        .clone();
    ensure!(
        intent.input_sha256 == input_sha256,
        "La richiesta visibile è cambiata: rileggi lo stato"
    );
    if intent.status == IntentStatus::Abandoned {
        return Ok(job);
    }
    ensure!(
        matches!(
            intent.status,
            IntentStatus::InFlight | IntentStatus::Uncertain
        ),
        "Questa richiesta non ha un esito incerto"
    );
    let Request::Model { voice, .. } = &intent.request else {
        bail!(
            "Uno strumento può aver cambiato il progetto: serve una verifica distinta, nessun reinvio automatico"
        )
    };
    let index=intent.usage_index.context("Richiesta storica priva del collegamento al consumo: conservarla e avviare un nuovo incarico, senza inventare un conteggio")?;
    let call = job.usage.get(index).context("Consumo collegato assente")?;
    ensure!(
        call.voice_id == Some(voice.id) && call.model == voice.model,
        "Il consumo non corrisponde alla richiesta"
    );
    let state = job.piazza.as_mut().unwrap();
    let old = state.intents.get_mut(intent_id).unwrap();
    old.status = IntentStatus::Abandoned;
    old.cancelled = true;
    old.error = Some(format!(
        "Archiviata esplicitamente senza reinvio: {}",
        redact(reason)
    ));
    runtime::archive(old);
    state.waiting = true;
    state.summary="Richiesta archiviata senza reinvio. Il consumo ignoto resta ignoto; si applica una riserva prudenziale prima di nuovi turni nei budget finiti.".into();
    job.status = Status::Paused;
    let c = protocol::Contribution::comment(
        &format!(
            "Archiviazione esplicita della richiesta {intent_id}, senza reinvio né applicazione di risultati mancanti. Consumo conservato. Motivo: {reason}"
        ),
        &state.current_thread,
    );
    events::human(
        &mut job,
        &format!("abandon:{intent_id}"),
        "desktop-recovery",
        c,
    )?;
    Ok(job)
}

pub fn reservation(job: &Job) -> Result<u64> {
    policy::unknown_tokens(job, None)
}

#[cfg(test)]
#[path = "reconcile_tests.rs"]
mod tests;
