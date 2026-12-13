//! Explicit recovery of final requests interrupted before their result was persisted.
use super::*;
use std::fs::{File, OpenOptions};

/// One coordinator per saved job, shared by desktop, CLI and recovery operations.
pub(super) struct Lease {
    _file: File,
}

impl Lease {
    pub fn acquire(id: &str) -> Result<Self> {
        let directory = storage()?.join("incarichi-in-corso");
        fs::create_dir_all(&directory)?;
        let hash: String = ring::digest::digest(&ring::digest::SHA256, id.as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join(format!("{hash}.lock")))?;
        file.try_lock()
            .context("L'incarico è già attivo in un altro esecutore")?;
        Ok(Self { _file: file })
    }
}

#[derive(Clone, Debug)]
pub struct Pending {
    pub key: String,
    pub draft: bool,
}

impl Pending {
    pub fn label(&self) -> String {
        if self.draft {
            "Aggiornamento della bozza".into()
        } else {
            format!("Revisione esterna · {}", self.key)
        }
    }
}

pub fn pending(job: &Job) -> Vec<Pending> {
    let Some(state) = &job.collaboration else {
        return Vec::new();
    };
    let meeting = &state.meeting;
    let mut list: Vec<_> = meeting
        .outside_pending
        .iter()
        .map(|key| Pending {
            key: key.clone(),
            draft: false,
        })
        .collect();
    if !meeting.draft_pending.is_empty() {
        list.push(Pending {
            key: meeting.draft_pending.clone(),
            draft: true,
        });
    }
    list
}

/// Retry permits a new request only after the user resumes. Skip keeps the earlier draft.
pub fn resolve(id: &str, request: &Pending, retry: bool) -> Result<Job> {
    let _lease = Lease::acquire(id)?;
    let mut job = phone::job(id)?.context("Incarico non trovato")?;
    ensure_writable_job(&job)?;
    ensure!(
        job.status == Status::Paused || job.status == Status::ReviewPending,
        "Metti in pausa l'incarico prima di risolvere una richiesta incerta"
    );
    let state = job
        .collaboration
        .as_mut()
        .context("Nessuna riunione salvata")?;
    let meeting = &mut state.meeting;
    if request.draft {
        ensure!(
            meeting.draft_pending == request.key,
            "La prenotazione della bozza è cambiata"
        );
        if !retry {
            meeting.rejected_drafts.insert(request.key.clone());
        }
        meeting.draft_pending.clear();
    } else {
        ensure!(
            meeting.outside_pending.remove(&request.key),
            "La prenotazione della revisione è cambiata"
        );
        if !retry && !meeting.outside.contains(&request.key) {
            meeting.outside.push(request.key.clone());
        }
    }
    let message = format!(
        "Recupero scelto dall'utente · {} · {}",
        request.label(),
        if retry {
            "nuovo tentativo alla ripresa"
        } else {
            "richiesta saltata, conservate le prove precedenti"
        }
    );
    // Both the state and the audit entry commit together.
    let mut conn = db()?;
    let transaction = conn.transaction()?;
    transaction.execute(
        "UPDATE jobs SET data=?2 WHERE id=?1",
        params![id, serde_json::to_string(&job)?],
    )?;
    transaction.execute(
        "INSERT INTO events(job,message) VALUES (?1,?2)",
        params![id, &message],
    )?;
    transaction.commit()?;
    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_job() -> Job {
        test_storage();
        let settings: Settings = serde_json::from_value(json!({
            "workspace": "", "base": "http://127.0.0.1:1/v1", "qwen": "fixture",
            "gpt": "gpt-6.1-sol", "effort": "", "max_reviews": 1,
            "allow_process": false, "allow_web": false
        }))
        .unwrap();
        let mut job = Job::new("Recupero esplicito".into(), settings);
        job.status = Status::Paused;
        let mut state = collaboration::State::default();
        state.meeting.draft_pending = "hash-bozza".into();
        state
            .meeting
            .outside_pending
            .insert("prima della decisione".into());
        job.collaboration = Some(state);
        save(&job).unwrap();
        job
    }

    #[test]
    fn a_job_cannot_have_two_coordinators_and_releases_its_lease() {
        let job = saved_job();
        let lease = Lease::acquire(&job.id).unwrap();
        assert!(Lease::acquire(&job.id).is_err());
        assert!(resolve(&job.id, &pending(&job)[0], false).is_err());
        drop(lease);
        assert!(Lease::acquire(&job.id).is_ok());
    }

    #[test]
    fn recovery_is_explicit_atomic_and_does_not_repeat_or_erase_uncertain_usage() {
        let job = saved_job();
        let draft = pending(&job).into_iter().find(|p| p.draft).unwrap();
        let skipped = resolve(&job.id, &draft, false).unwrap();
        let m = &skipped.collaboration.as_ref().unwrap().meeting;
        assert!(m.draft_pending.is_empty() && m.rejected_drafts.contains("hash-bozza"));
        assert!(resolve(&job.id, &draft, false).is_err());
        assert!(
            history(&job.id)
                .unwrap()
                .iter()
                .any(|line| line.contains("richiesta saltata"))
        );
        let reviewer = pending(&skipped).pop().unwrap();
        let retried = resolve(&job.id, &reviewer, true).unwrap();
        assert!(
            retried
                .collaboration
                .as_ref()
                .unwrap()
                .meeting
                .outside_pending
                .is_empty()
        );
        assert!(
            retried
                .collaboration
                .as_ref()
                .unwrap()
                .meeting
                .outside
                .is_empty()
        );
        assert!(retried.usage.is_empty());
        assert_eq!(retried.status, Status::Paused);
    }
}
