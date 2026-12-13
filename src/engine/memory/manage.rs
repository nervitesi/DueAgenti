//! Explicit archive controls, serialized with the same lease as execution.
use super::*;
use std::io::Write;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Provenance {
    pub stored_ms: u64,
    pub app_version: String,
    pub provider: String,
    pub model: String,
    pub origin: String,
    pub sha256: String,
}

fn hash(text: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, text.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn record(conn: &Connection, job: &Job, seq: u64, from: &str, body: &str) -> Result<()> {
    let call = job
        .usage
        .iter()
        .rev()
        .find(|call| call.agent == from || call.agent.split(" · ").next() == Some(from));
    let origin = if from == chat::USER {
        "utente"
    } else if call.is_some() {
        "modello richiesto nel registro: collegamento per autore, non prova del modello effettivo né attribuzione causale"
    } else {
        "messaggio condiviso; modello non disponibile"
    };
    conn.execute(
        "INSERT INTO memory_metadata(job,seq,app_version,provider,model,origin,sha256)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            job.id,
            seq,
            env!("CARGO_PKG_VERSION"),
            call.map(|c| c.provider.as_str()).unwrap_or(""),
            call.map(|c| c.model.as_str()).unwrap_or(""),
            origin,
            hash(body)
        ],
    )?;
    Ok(())
}

pub fn provenance(job: &str, seq: u64) -> Result<Provenance> {
    let conn = connection()?;
    Ok(conn.query_row(
        "SELECT p.stored_ms,COALESCE(m.app_version,''),COALESCE(m.provider,''),
         COALESCE(m.model,''),COALESCE(m.origin,'storico: provenienza non disponibile'),
         COALESCE(m.sha256,'') FROM memory_posts p
         LEFT JOIN memory_metadata m ON m.job=p.job AND m.seq=p.seq
         WHERE p.job=?1 AND p.seq=?2",
        params![job, seq],
        |r| {
            Ok(Provenance {
                stored_ms: r.get(0)?,
                app_version: r.get(1)?,
                provider: r.get(2)?,
                model: r.get(3)?,
                origin: r.get(4)?,
                sha256: r.get(5)?,
            })
        },
    )?)
}

#[derive(Clone)]
pub enum Change {
    Pin { seq: u64, keep: bool },
    Retention(Option<u32>),
    DeleteCompleted,
}

/// Retention is an explicit reminder; it never silently deletes a constraint or evidence.
pub fn change(id: &str, change: Change) -> Result<Job> {
    let _lease = recovery::Lease::acquire(id)?;
    let mut conn = connection()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let data: String = tx.query_row("SELECT data FROM jobs WHERE id=?1", [id], |r| r.get(0))?;
    let mut job: Job = serde_json::from_str(&data)?;
    ensure_writable_job(&job)?;
    ensure!(
        matches!(
            job.status,
            Status::Paused | Status::ReviewPending | Status::Completed
        ),
        "Metti l'incarico in pausa prima di modificare l'archivio"
    );
    let closed = job.status == Status::Completed;
    let state = job
        .collaboration
        .as_mut()
        .context("Nessuna conversazione condivisa")?;
    let message = match change {
        Change::Pin { seq, keep } => {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM memory_posts WHERE job=?1 AND seq=?2)",
                params![id, seq],
                |r| r.get(0),
            )?;
            ensure!(exists, "Riferimento g{seq} assente dall'incarico");
            if keep {
                state.context_pins.insert(seq);
            } else {
                state.context_pins.remove(&seq);
            }
            format!("Archivio · g{seq} · conservazione obbligatoria nel contesto: {keep}")
        }
        Change::Retention(days) => {
            ensure!(
                days.is_none_or(|d| (1..=3650).contains(&d)),
                "Conservazione: da 1 a 3650 giorni"
            );
            state.retention_days = days;
            format!(
                "Archivio · promemoria conservazione: {days:?} giorni; nessuna eliminazione automatica"
            )
        }
        Change::DeleteCompleted => {
            ensure!(
                closed,
                "Si elimina l'archivio soltanto dopo la chiusura dell'incarico"
            );
            tx.execute("DELETE FROM memory_metadata WHERE job=?1", [id])?;
            tx.execute("DELETE FROM memory_posts WHERE job=?1", [id])?;
            state.posts.clear();
            state.context_pins.clear();
            state.recall.clear();
            state.meeting.opinions.clear();
            state.archive_next = 0;
            state.archive_partial = true;
            state.archive_removed_ms = Some(checkpoints::now_ms());
            "Archivio condiviso eliminato esplicitamente; chat tecniche, esportazioni e backup separati restano conservati".into()
        }
    };
    tx.execute(
        "UPDATE jobs SET data=?2 WHERE id=?1",
        params![id, serde_json::to_string(&job)?],
    )?;
    tx.execute(
        "INSERT INTO events(job,message) VALUES(?1,?2)",
        params![id, message],
    )?;
    tx.commit()?;
    Ok(job)
}

/// Export one consistent snapshot; historical losses remain explicit.
pub fn export(job: &Job, destination: &Path) -> Result<()> {
    let conn = connection()?;
    let parent = destination
        .parent()
        .context("Cartella di esportazione assente")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    writeln!(
        temp,
        "# Archivio condiviso · {}\n\nIncarico {} · DueAgenti v{}\n",
        redact(&job.prompt),
        job.id,
        env!("CARGO_PKG_VERSION")
    )?;
    if job
        .collaboration
        .as_ref()
        .is_some_and(|s| s.archive_partial)
    {
        writeln!(
            temp,
            "Archivio parziale: parti storiche perse o eliminate non sono ricostruibili.\n"
        )?;
    }
    let mut query = conn.prepare(
        "SELECT p.seq,p.author,p.recipient,p.body,p.stored_ms,COALESCE(m.app_version,'non disponibile'),
         COALESCE(m.provider,''),COALESCE(m.model,''),COALESCE(m.sha256,'non disponibile')
         FROM memory_posts p LEFT JOIN memory_metadata m ON m.job=p.job AND m.seq=p.seq
         WHERE p.job=?1 ORDER BY p.seq")?;
    let mut rows = query.query([&job.id])?;
    while let Some(row) = rows.next()? {
        let body: String = row.get(3)?;
        let longest = body
            .split(|c| c != char::from(96))
            .map(str::len)
            .max()
            .unwrap_or(0);
        let fence = char::from(96).to_string().repeat(longest.max(2) + 1);
        writeln!(
            temp,
            "## g{} · {} → {}\n\nSalvato {} ms UTC · app {} · {} {} · SHA-256 {}\n\n{fence}text\n{body}\n{fence}\n",
            row.get::<_, u64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, u64>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
            row.get::<_, String>(8)?
        )?;
    }
    temp.as_file_mut().sync_all()?;
    temp.persist(destination)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_display_names_resolve_to_the_recorded_request_without_guessing_an_effective_model() {
        let mut job = super::super::tests::job();
        job.usage.push(serde_json::from_value(json!({"model":"fixture-requested","provider":"Fixture",
            "role":"Esecutore","agent":"Revisore · gruppo","effort":"","started_ms":0,"status":"Completata","total":50})).unwrap());
        append(&mut job, "Revisore", "tutti", "Obiezione con provenienza").unwrap();
        let metadata = provenance(&job.id, 1).unwrap();
        assert_eq!(metadata.model, "fixture-requested");
        assert_eq!(metadata.provider, "Fixture");
        assert!(
            metadata.origin.contains("modello richiesto") && metadata.origin.contains("non prova")
        );
    }

    #[test]
    fn archive_controls_preserve_pins_and_require_an_inactive_completed_job_to_delete() {
        let mut job = super::super::tests::job();
        append(&mut job, chat::USER, "tutti", "Numero corretto: 42 Ω").unwrap();
        assert!(change(&job.id, Change::Pin { seq: 1, keep: true }).is_err());
        job.status = Status::Paused;
        save(&job).unwrap();
        job = change(&job.id, Change::Pin { seq: 1, keep: true }).unwrap();
        assert!(
            job.collaboration
                .as_ref()
                .unwrap()
                .context_pins
                .contains(&1)
        );
        assert!(change(&job.id, Change::Pin { seq: 2, keep: true }).is_err());
        job = change(&job.id, Change::Retention(Some(30))).unwrap();
        assert_eq!(job.collaboration.as_ref().unwrap().retention_days, Some(30));
        assert!(change(&job.id, Change::DeleteCompleted).is_err());
        let meta = provenance(&job.id, 1).unwrap();
        assert_eq!(meta.sha256, hash("Numero corretto: 42 Ω"));
        assert_eq!(meta.app_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(meta.origin, "utente");
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("Archivio Ω.md");
        export(&job, &out).unwrap();
        assert!(
            fs::read_to_string(out)
                .unwrap()
                .contains("Numero corretto: 42 Ω")
        );
        let running = recovery::Lease::acquire(&job.id).unwrap();
        assert!(change(&job.id, Change::Retention(None)).is_err());
        drop(running);
        job.status = Status::Completed;
        save(&job).unwrap();
        job = change(&job.id, Change::DeleteCompleted).unwrap();
        assert!(page(&job.id, 0, 50).unwrap().is_empty());
        assert!(
            job.collaboration
                .as_ref()
                .unwrap()
                .archive_removed_ms
                .is_some()
        );
        assert!(job.collaboration.as_ref().unwrap().posts.is_empty());
    }
}
