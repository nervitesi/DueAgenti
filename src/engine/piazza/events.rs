//! Durable room events. Actor and provenance are assigned by Rust, never parsed from model text.
use super::*;
use protocol::{Contribution, State};
use rusqlite::OptionalExtension;
use voices::{ResolvedVoice, VoiceId};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Author {
    Human {
        source: String,
    },
    Voice {
        id: VoiceId,
        requested_model: String,
        effective_model: Option<String>,
    },
    Application,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub schema: u32,
    pub job_id: String,
    pub event_id: String,
    pub seq: u64,
    pub utc_ms: u64,
    pub author: Author,
    pub goal_revision: u32,
    pub contribution: Contribution,
    pub payload_sha256: String,
}

fn hash(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn model(
    job: &mut Job,
    key: &str,
    voice: &ResolvedVoice,
    contribution: Contribution,
) -> Result<Event> {
    let config = job
        .settings
        .piazza
        .as_ref()
        .context("Profilo Piazza assente")?;
    let profile = config.profiles.get(&voice.id).context("Voce assente")?;
    ensure!(
        profile.enabled
            && profile.approved(&job.settings, config.discussion())
            && profile.accepted_hash == voice.consent_hash
            && profile.choice(&job.settings, voice.choice_index)?.model == voice.model,
        "Configurazione cambiata: risposta conservata nel trasporto, nessuna azione applicata"
    );
    voice.authorize(job)?;
    append(
        job,
        key,
        Author::Voice {
            id: voice.id,
            requested_model: voice.model.clone(),
            effective_model: None,
        },
        contribution,
    )
}

/// Caller must have authenticated the user at the desktop/CLI/phone boundary.
/// The request payload cannot supply its own actor or model.
pub fn human(job: &mut Job, key: &str, source: &str, contribution: Contribution) -> Result<Event> {
    ensure!(
        !source.is_empty() && source.len() <= 128,
        "Origine autenticata non valida"
    );
    ensure!(
        contribution.requested_action.is_none(),
        "Un messaggio umano non esegue azioni incorporate"
    );
    append(
        job,
        key,
        Author::Human {
            source: source.into(),
        },
        contribution,
    )
}

pub(super) fn from_inbox(
    job: &mut Job,
    nonce: &str,
    source: &str,
    contribution: Contribution,
) -> Result<Event> {
    append_inner(
        job,
        &format!("input:{nonce}"),
        Author::Human {
            source: source.into(),
        },
        contribution,
        Some(nonce),
    )
}

pub(super) fn application(job: &mut Job, key: &str, contribution: Contribution) -> Result<Event> {
    append(job, key, Author::Application, contribution)
}

fn append(job: &mut Job, key: &str, author: Author, contribution: Contribution) -> Result<Event> {
    append_inner(job, key, author, contribution, None)
}

fn append_inner(
    job: &mut Job,
    key: &str,
    author: Author,
    mut contribution: Contribution,
    inbox: Option<&str>,
) -> Result<Event> {
    ensure_writable_job(job)?;
    ensure!(
        !key.is_empty() && key.len() <= 200,
        "Chiave evento non valida"
    );
    ensure!(job.status != Status::Completed, "Incarico chiuso");
    let config = job
        .settings
        .piazza
        .clone()
        .context("Configurazione Piazza assente")?;
    ensure!(
        config.schema == 1,
        "Configurazione di versione non supportata: sola lettura"
    );
    let mut updated = job.clone();
    let state = updated
        .piazza
        .get_or_insert_with(|| State::first(&job.prompt));
    if matches!(author, Author::Voice { .. }) {
        ensure!(!state.closed, "Stanza chiusa");
        contribution.validate(state, &config)?;
    } else if state.closed
        || state
            .threads
            .get(if contribution.thread_id.is_empty() {
                &state.current_thread
            } else {
                &contribution.thread_id
            })
            .is_some_and(|t| t.closed)
    {
        // A trusted control event or application receipt records the closure itself.
        // Models can never take this path; the durable room remains closed.
        let mut view = state.clone();
        view.closed = false;
        let target = if contribution.thread_id.is_empty() {
            view.current_thread.clone()
        } else {
            contribution.thread_id.clone()
        };
        if let Some(thread) = view.threads.get_mut(&target) {
            thread.closed = false;
        }
        contribution.validate(&view, &config)?;
    } else {
        contribution.validate(state, &config)?;
    }
    let payload = serde_json::to_vec(&(&author, &contribution))?;
    let payload_hash = hash(&payload);
    let mut conn = memory::connection()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure_saved_writable(&tx, &job.id)?;
    // Dedupe returns the durable job before checking a stale caller's state.
    let existing: Option<(String, String)> = tx
        .query_row(
            "SELECT data,payload_hash FROM piazza_events WHERE job=?1 AND dedupe=?2",
            params![job.id, key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((data, expected)) = existing {
        ensure!(
            expected == payload_hash,
            "La stessa chiave evento ha già un contenuto diverso"
        );
        let saved: String =
            tx.query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))?;
        let event: Event = serde_json::from_str(&data)?;
        let saved: Job = serde_json::from_str(&saved)?;
        tx.commit()?;
        *job = saved;
        return Ok(event);
    }
    persistence::check(&tx, job)?;
    let stored: u64 = tx.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM piazza_events WHERE job=?1",
        [&job.id],
        |r| r.get(0),
    )?;
    ensure!(
        stored == state.seq,
        "La stanza è cambiata: rileggi lo stato prima di scrivere"
    );
    ensure!(stored < i64::MAX as u64, "Sequenza della stanza esaurita");
    let seq = stored + 1;
    let event = Event {
        schema: 1,
        job_id: job.id.clone(),
        event_id: format!("m{seq}"),
        seq,
        utc_ms: checkpoints::now_ms(),
        author,
        goal_revision: state.goal_revision,
        contribution,
        payload_sha256: payload_hash,
    };
    state.seq = seq;
    state.message_ids.insert(event.event_id.clone());
    state.waiting = false;
    tx.execute("INSERT INTO piazza_events(job,id,seq,created_ms,dedupe,payload_hash,data) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![job.id,event.event_id,seq,event.utc_ms,key,event.payload_sha256,serde_json::to_string(&event)?])?;
    // Backward-compatible readable projection for the existing phone API, committed once with the event.
    let (agent, place, model) = match &event.author {
        Author::Human { .. } => (chat::USER.to_owned(), "Piazza".to_owned(), String::new()),
        Author::Voice {
            id,
            requested_model,
            ..
        } => (
            id.agent(),
            if simulation::is(job) {
                "Simulazione"
            } else {
                "Piazza"
            }
            .to_owned(),
            requested_model.clone(),
        ),
        Author::Application => ("DueAgenti · Piazza".into(), "Piazza".into(), String::new()),
    };
    let recipients = event.contribution.recipients.join(", ");
    tx.execute("INSERT INTO chats(job,ms,agent,place,model,instructions,received,reply,failed,started,state,owner,sender,recipient) VALUES(?1,?2,?3,?4,?5,'','',?6,0,?2,0,'','',?7)",
        params![job.id,event.utc_ms,agent,place,model,event.contribution.text,if recipients.is_empty(){chat::EVERYONE}else{&recipients}])?;
    if let Some(nonce) = inbox {
        ensure!(tx.execute("UPDATE piazza_inbox SET consumed_ms=?3 WHERE job=?1 AND nonce=?2 AND consumed_ms IS NULL",
            params![job.id,nonce,event.utc_ms])? == 1,"Messaggio già consumato o assente");
    }
    tx.execute(
        "INSERT INTO jobs(id,data) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET data=excluded.data",
        params![job.id, serde_json::to_string(&updated)?],
    )?;
    tx.commit()?;
    *job = updated;
    Ok(event)
}

pub fn page(job: &str, after: u64, limit: usize) -> Result<Vec<Event>> {
    ensure!(
        after <= i64::MAX as u64 && (1..=200).contains(&limit),
        "Pagina eventi fuori intervallo"
    );
    let conn = memory::connection()?;
    let mut query = conn
        .prepare("SELECT data FROM piazza_events WHERE job=?1 AND seq>?2 ORDER BY seq LIMIT ?3")?;
    let data = query
        .query_map(params![job, after, limit as i64], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    data.into_iter()
        .map(|text| {
            let event: Event = serde_json::from_str(&text)?;
            ensure!(
                event.schema == 1 && event.job_id == job,
                "Versione o ambito evento non supportati"
            );
            Ok(event)
        })
        .collect()
}

/// Bounded keyset paging. All bodies remain in the journal, independently of the UI cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Window {
    #[default]
    Tail,
    Before(u64),
    After(u64),
}
pub fn window(
    job: &str,
    position: Window,
    thread: Option<&str>,
    limit: usize,
) -> Result<Vec<Event>> {
    ensure!((1..=200).contains(&limit), "Pagina fuori intervallo");
    let (pivot, sql) = match position {
        Window::Tail => (
            i64::MAX as u64,
            "SELECT data FROM (SELECT seq,data FROM piazza_events WHERE job=?1 AND (?2 IS NULL OR json_extract(data,'$.contribution.thread_id')=?2) AND seq<=?3 ORDER BY seq DESC LIMIT ?4) ORDER BY seq ASC",
        ),
        Window::Before(seq) => (
            seq,
            "SELECT data FROM (SELECT seq,data FROM piazza_events WHERE job=?1 AND (?2 IS NULL OR json_extract(data,'$.contribution.thread_id')=?2) AND seq<?3 ORDER BY seq DESC LIMIT ?4) ORDER BY seq ASC",
        ),
        Window::After(seq) => (
            seq,
            "SELECT data FROM piazza_events WHERE job=?1 AND (?2 IS NULL OR json_extract(data,'$.contribution.thread_id')=?2) AND seq>?3 ORDER BY seq LIMIT ?4",
        ),
    };
    ensure!(pivot <= i64::MAX as u64, "Cursore fuori intervallo");
    let conn = memory::connection()?;
    let mut query = conn.prepare(sql)?;
    let rows = query
        .query_map(params![job, thread, pivot, limit as i64], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(|text| decode(job, &text)).collect()
}
pub fn get(job: &str, seq: u64) -> Result<Option<Event>> {
    use rusqlite::OptionalExtension;
    ensure!(seq <= i64::MAX as u64, "Cursore fuori intervallo");
    let conn = memory::connection()?;
    let body: Option<String> = conn
        .query_row(
            "SELECT data FROM piazza_events WHERE job=?1 AND seq=?2",
            params![job, seq],
            |r| r.get(0),
        )
        .optional()?;
    body.map(|text| decode(job, &text)).transpose()
}
/// Text excerpts link back to the immutable full tool receipt, when this is a tool event.
pub(super) fn full_text(job: &Job, event: &Event) -> Result<String> {
    let key: Option<String> = memory::connection()?
        .query_row(
            "SELECT dedupe FROM piazza_events WHERE job=?1 AND id=?2",
            params![job.id, event.event_id],
            |r| r.get(0),
        )
        .optional()?;
    if matches!(event.author, Author::Application)
        && event.contribution.kind == protocol::Kind::Evidence
        && let Some(intent) = key.as_deref().and_then(|k| k.strip_prefix("tool:"))
    {
        return payloads::read(job, intent)
            .context("Ricevuta originale della prova mancante o modificata");
    }
    Ok(event.contribution.text.clone())
}
pub fn verify(event: &Event) -> Result<()> {
    ensure!(
        event.event_id == format!("m{}", event.seq)
            && event.payload_sha256
                == hash(&serde_json::to_vec(&(&event.author, &event.contribution))?),
        "Impronta del messaggio {} non valida: nessun invio",
        event.event_id
    );
    Ok(())
}
fn decode(job: &str, text: &str) -> Result<Event> {
    let event: Event = serde_json::from_str(text)?;
    ensure!(
        event.schema == 1 && event.job_id == job,
        "Versione o ambito evento non supportati"
    );
    Ok(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn room() -> Job {
        let mut job = memory::tests::job();
        job.settings.piazza = Some(Config::manual(&job.settings));
        job.piazza = Some(State::first("Domanda originale"));
        job
    }
    #[test]
    fn event_and_state_commit_together_and_duplicate_receipts_do_not_create_messages() {
        let mut job = room();
        let message = Contribution::comment("Dato Ω e domanda", "t1");
        let mut stale = job.clone();
        let first = human(&mut job, "nonce-1", "desktop", message.clone()).unwrap();
        assert_eq!(first.event_id, "m1");
        assert_eq!(job.piazza.as_ref().unwrap().seq, 1);
        let duplicate = human(&mut stale, "nonce-1", "desktop", message).unwrap();
        assert_eq!(duplicate.event_id, "m1");
        assert_eq!(stale.piazza.as_ref().unwrap().seq, 1);
        assert_eq!(page(&job.id, 0, 20).unwrap().len(), 1);
        job.piazza.as_mut().unwrap().goal_revision = 2;
        save(&job).unwrap();
        let again = human(
            &mut job,
            "nonce-1",
            "desktop",
            Contribution::comment("Dato Ω e domanda", "t1"),
        )
        .unwrap();
        assert_eq!(again.goal_revision, 1);
        assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 2);
        assert!(
            human(
                &mut job,
                "nonce-1",
                "desktop",
                Contribution::comment("testo diverso", "t1")
            )
            .is_err()
        );
        let saved = phone::job(&job.id).unwrap().unwrap();
        assert_eq!(saved.piazza.as_ref().unwrap().seq, 1);
        assert!(page("altro-incarico", 0, 20).unwrap().is_empty());
    }
    #[test]
    fn future_row_versions_remain_unchanged_across_every_job_mutation_entry() {
        let mut job = room();
        job.settings.mode = WorkMode::Group;
        job.status = Status::Paused;
        job.collaboration = Some(collaboration::State::default());
        job.collaboration.as_mut().unwrap().meeting.draft_pending = "fixture".into();
        human(
            &mut job,
            "start",
            "desktop",
            Contribution::comment("Originale", "t1"),
        )
        .unwrap();
        for config_version in [false, true] {
            let mut raw = serde_json::to_value(&job).unwrap();
            let value = if config_version {
                &mut raw["settings"]["piazza"]
            } else {
                &mut raw["piazza"]
            };
            value["schema"] = json!(999);
            value["future_extra"] = json!({"critical":"preservare esattamente"});
            let original = serde_json::to_string(&raw).unwrap();
            memory::connection()
                .unwrap()
                .execute(
                    "UPDATE jobs SET data=?2 WHERE id=?1",
                    params![job.id, original],
                )
                .unwrap();
            let mut future: Job = serde_json::from_str(&original).unwrap();
            assert!(save(&future).is_err());
            assert!(memory::append(&mut future, "Utente", "tutti", "Non scrivere").is_err());
            assert!(memory::change(&job.id, memory::Change::Retention(Some(30))).is_err());
            assert!(chat::from_user(&job.id, "Non scrivere").is_err());
            assert!(
                recovery::resolve(
                    &job.id,
                    &recovery::Pending {
                        key: "fixture".into(),
                        draft: true
                    },
                    false
                )
                .is_err()
            );
            assert!(
                human(
                    &mut future,
                    "future",
                    "desktop",
                    Contribution::comment("Non scrivere", "t1")
                )
                .is_err()
            );
            let stored: String = memory::connection()
                .unwrap()
                .query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))
                .unwrap();
            assert_eq!(stored, original);
        }
    }

    #[test]
    fn the_last_reserved_reply_is_saved_when_the_call_limit_is_now_reached() {
        let mut job = room();
        let mut config = job.settings.piazza.clone().unwrap();
        let profile = config.profiles.get_mut(&VoiceId::Builder).unwrap();
        profile.max_calls = 1;
        profile.accept(&job.settings, true).unwrap();
        job.settings.piazza = Some(config);
        let voice = voices::resolve(
            &job,
            &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder],
            true,
        )
        .unwrap();
        job.usage.push(serde_json::from_value(json!({"model":voice.model,"provider":"Fixture",
            "role":"Esecutore","agent":voice.agent,"effort":"low","started_ms":0,"status":"Completata","total":50})).unwrap());
        assert!(
            voices::resolve(
                &job,
                &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder],
                true
            )
            .is_err()
        );
        let event = model(
            &mut job,
            "reply-1",
            &voice,
            Contribution::comment("Risposta già ricevuta", "t1"),
        )
        .unwrap();
        assert!(matches!(
            event.author,
            Author::Voice {
                id: VoiceId::Builder,
                ..
            }
        ));
        assert_eq!(page(&job.id, 0, 10).unwrap().len(), 1);
    }

    #[test]
    fn a_stale_writer_and_a_forged_action_cannot_overwrite_the_room() {
        let mut job = room();
        let mut stale = job.clone();
        human(
            &mut job,
            "nonce-a",
            "desktop",
            Contribution::comment("Primo", "t1"),
        )
        .unwrap();
        assert!(
            human(
                &mut stale,
                "nonce-b",
                "desktop",
                Contribution::comment("Secondo", "t1")
            )
            .is_err()
        );
        assert_eq!(page(&job.id, 0, 20).unwrap().len(), 1);
        let mut forged = Contribution::comment("azione nel testo", "t1");
        forged.requested_action = Some(json!({"action":"write","path":"x","content":"y"}));
        assert!(human(&mut job, "nonce-c", "desktop", forged).is_err());
        assert_eq!(page(&job.id, 0, 20).unwrap().len(), 1);
    }
    #[test]
    fn a_stale_current_copy_cannot_replace_a_future_record_already_on_disk() {
        let mut job = room();
        job.status = Status::Paused;
        let mut value = serde_json::to_value(&job).unwrap();
        value["piazza"]["schema"] = json!(2);
        value["future_opaque"] = json!({"keep":"Ω"});
        let raw = serde_json::to_string(&value).unwrap();
        memory::connection()
            .unwrap()
            .execute(
                "INSERT INTO jobs(id,data) VALUES(?1,?2)",
                params![job.id, raw],
            )
            .unwrap();
        assert!(save(&job).is_err());
        assert!(memory::append(&mut job, "Utente", "tutti", "Non scrivere").is_err());
        assert!(
            human(
                &mut job,
                "stale",
                "desktop",
                Contribution::comment("Non scrivere", "t1")
            )
            .is_err()
        );
        let stored: String = memory::connection()
            .unwrap()
            .query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, raw);
        assert!(page(&job.id, 0, 20).unwrap().is_empty());
    }
    #[test]
    fn parallel_jobs_keep_distinct_ids_even_with_a_frozen_clock() {
        let workers = (0..8)
            .map(|_| std::thread::spawn(|| (0..1000).map(|_| job_id_at(42)).collect::<Vec<_>>()))
            .collect::<Vec<_>>();
        let mut ids = BTreeSet::new();
        for worker in workers {
            for id in worker.join().unwrap() {
                assert!(id.starts_with("42-"));
                assert!(ids.insert(id));
            }
        }
        assert_eq!(ids.len(), 8000);
    }
}

#[cfg(test)]
mod reader_tests {
    fn room() -> Job {
        super::super::transport_tests::room(VoiceId::Builder).0
    }
    use super::*;
    #[test]
    fn keyset_pages_keep_the_whole_archive_and_filter_threads_before_limiting_rows() {
        let mut job = room();
        let sample = human(
            &mut job,
            "seed",
            "desktop",
            Contribution::comment("Corpo integrale Ω con provenienza", "t1"),
        )
        .unwrap();
        // Synthetic reader fixture: one transaction, no inference or coordinator bypass in production.
        let mut conn = memory::connection().unwrap();
        let tx = conn.transaction().unwrap();
        for seq in 2..=1001u64 {
            let mut row = sample.clone();
            row.seq = seq;
            row.event_id = format!("m{seq}");
            row.contribution.thread_id = if seq % 2 == 0 { "t2" } else { "t1" }.into();
            row.contribution.text = format!("Corpo integrale Ω {seq} {}", "dettaglio ".repeat(90));
            tx.execute(
                "INSERT INTO piazza_events(job,id,seq,dedupe,data,created_ms,payload_hash) VALUES(?1,?2,?3,?4,?5,0,'synthetic-reader-fixture')",
                params![
                    job.id,
                    row.event_id,
                    seq,
                    format!("fixture-{seq}"),
                    serde_json::to_string(&row).unwrap()
                ],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        let tail = window(&job.id, Window::Tail, None, 50).unwrap();
        assert_eq!(tail.len(), 50);
        assert_eq!(tail[0].seq, 952);
        assert_eq!(tail[49].seq, 1001);
        let older = window(&job.id, Window::Before(952), None, 50).unwrap();
        assert_eq!(older[0].seq, 902);
        assert_eq!(older[49].seq, 951);
        let newer = window(&job.id, Window::After(951), None, 50).unwrap();
        assert_eq!(
            newer.iter().map(|e| e.seq).collect::<Vec<_>>(),
            tail.iter().map(|e| e.seq).collect::<Vec<_>>()
        );
        let thread = window(&job.id, Window::Tail, Some("t2"), 50).unwrap();
        assert_eq!(thread.len(), 50);
        assert_eq!(thread[0].seq, 902);
        assert_eq!(thread[49].seq, 1000);
        assert!(thread.iter().all(|e| e.contribution.thread_id == "t2"));
        assert!(
            get(&job.id, 2)
                .unwrap()
                .unwrap()
                .contribution
                .text
                .ends_with(&"dettaglio ".repeat(90))
        );
        assert!(get("other-job", 2).unwrap().is_none());
        assert!(
            window("other-job", Window::Tail, None, 50)
                .unwrap()
                .is_empty()
        );
        assert!(window(&job.id, Window::Tail, None, 201).is_err());
        assert!(window(&job.id, Window::Before(u64::MAX), None, 50).is_err());
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM piazza_events WHERE job=?1",
                [&job.id],
                |r| r.get::<_, usize>(0)
            )
            .unwrap(),
            1001
        );
    }
}
