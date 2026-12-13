//! Immutable receipts outside the bounded Job cache. No new transport is involved.
use super::*;
use rusqlite::OptionalExtension;

/// A received result and its state become durable together, before interpretation or tool use.
pub(super) fn received(job: &mut Job, id: &str, text: &str) -> Result<()> {
    ensure_writable_job(job)?;
    let text = redact(text);
    let sha = inbox::digest(&text)?;
    let intent = job
        .piazza
        .as_ref()
        .and_then(|s| s.intents.get(id))
        .context("Intento assente")?;
    let kind = match intent.request {
        runtime::Request::Model { .. } => "model",
        runtime::Request::Tool { .. } => "tool",
    };
    let mut updated = job.clone();
    let target = updated
        .piazza
        .as_mut()
        .unwrap()
        .intents
        .get_mut(id)
        .unwrap();
    target.status = runtime::IntentStatus::Received;
    target.response = None;
    target.receipt_sha256 = Some(sha.clone());
    let mut conn = memory::connection()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure_saved_writable(&tx, &job.id)?;
    let old: Option<String> = tx
        .query_row(
            "SELECT sha256 FROM piazza_payloads WHERE job=?1 AND id=?2",
            params![job.id, id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(old) = old {
        ensure!(old == sha, "Ricevuta già presente con contenuto diverso");
        let data: String =
            tx.query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))?;
        let saved: Job = serde_json::from_str(&data)?;
        ensure_writable_job(&saved)?;
        tx.commit()?;
        *job = saved;
        return Ok(());
    }
    persistence::check(&tx, &updated)?;
    let data: String =
        tx.query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))?;
    let saved: Job = serde_json::from_str(&data)?;
    ensure_writable_job(&saved)?;
    let current = saved
        .piazza
        .as_ref()
        .and_then(|s| s.intents.get(id))
        .context("Intento non salvato")?;
    ensure!(
        saved.piazza.as_ref().unwrap().seq == job.piazza.as_ref().unwrap().seq
            && current.input_sha256 == intent.input_sha256
            && current.status == runtime::IntentStatus::InFlight,
        "Stato cambiato prima della ricevuta"
    );
    tx.execute(
        "INSERT INTO piazza_payloads(job,id,sha256,kind,data,created_ms) VALUES(?1,?2,?3,?4,?5,?6)",
        params![job.id, id, sha, kind, text, checkpoints::now_ms()],
    )?;
    tx.execute(
        "UPDATE jobs SET data=?2 WHERE id=?1",
        params![job.id, serde_json::to_string(&updated)?],
    )?;
    tx.commit()?;
    *job = updated;
    Ok(())
}

pub fn read(job: &Job, id: &str) -> Result<String> {
    let intent = job
        .piazza
        .as_ref()
        .and_then(|s| s.intents.get(id))
        .context("Intento assente")?;
    if let Some(expected) = &intent.receipt_sha256 {
        let (sha, text): (String, String) = memory::connection()?.query_row(
            "SELECT sha256,data FROM piazza_payloads WHERE job=?1 AND id=?2",
            params![job.id, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        ensure!(
            sha == *expected && inbox::digest(&text)? == sha,
            "Impronta della ricevuta non valida"
        );
        Ok(text)
    } else {
        intent
            .response
            .clone()
            .context("Ricevuta assente: nessun reinvio automatico")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipts_keep_the_whole_unicode_body_outside_job_and_do_not_regress_an_applied_intent() {
        let (mut job, voice) = super::super::transport_tests::room(VoiceId::Critic);
        let id = runtime::stage(
            &mut job,
            runtime::Request::Model {
                voice,
                messages: vec![],
            },
        )
        .unwrap();
        job.piazza
            .as_mut()
            .unwrap()
            .intents
            .get_mut(&id)
            .unwrap()
            .status = runtime::IntentStatus::InFlight;
        save(&job).unwrap();
        let text = "Ω dati sintetici\n".repeat(8000);
        received(&mut job, &id, &text).unwrap();
        assert_eq!(read(&job, &id).unwrap(), text);
        assert!(job.piazza.as_ref().unwrap().intents[&id].response.is_none());
        let mut stale = job.clone();
        job.piazza
            .as_mut()
            .unwrap()
            .intents
            .get_mut(&id)
            .unwrap()
            .status = runtime::IntentStatus::Applied;
        save(&job).unwrap();
        received(&mut stale, &id, &text).unwrap();
        assert_eq!(
            stale.piazza.as_ref().unwrap().intents[&id].status,
            runtime::IntentStatus::Applied
        );
        assert!(received(&mut stale, &id, "diverso").is_err());
        assert_eq!(read(&stale, &id).unwrap(), text);
    }
    #[test]
    fn receipt_reads_are_job_scoped_and_verify_the_saved_body() {
        let (mut job, voice) = super::super::transport_tests::room(VoiceId::Builder);
        let id = runtime::stage(
            &mut job,
            runtime::Request::Model {
                voice,
                messages: vec![],
            },
        )
        .unwrap();
        job.piazza
            .as_mut()
            .unwrap()
            .intents
            .get_mut(&id)
            .unwrap()
            .status = runtime::IntentStatus::InFlight;
        save(&job).unwrap();
        received(&mut job, &id, "corpo").unwrap();
        let mut other = job.clone();
        other.id = "other-job".into();
        assert!(read(&other, &id).is_err());
        memory::connection()
            .unwrap()
            .execute(
                "UPDATE piazza_payloads SET data='changed' WHERE job=?1",
                [&job.id],
            )
            .unwrap();
        assert!(read(&job, &id).is_err());
    }
}
