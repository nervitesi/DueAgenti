//! Authenticated input is queued separately; a UI never overwrites the active coordinator's Job.
use super::*;
use protocol::Contribution;
use rusqlite::OptionalExtension;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Question,
    Directive,
    NewThread,
    Reopen,
    CloseThread,
    CloseRoom,
}

impl Mode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Question => "Domanda",
            Self::Directive => "Direttiva",
            Self::NewThread => "Nuovo argomento",
            Self::Reopen => "Riapri argomento",
            Self::CloseThread => "Chiudi argomento",
            Self::CloseRoom => "Chiudi stanza",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    #[serde(default)]
    pub mode: Mode,
    pub text: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub recipients: Vec<String>,
    #[serde(default)]
    pub reply_to: Option<String>,
}
impl Input {
    pub fn question(text: &str) -> Self {
        Self {
            mode: Mode::Question,
            text: text.into(),
            thread_id: String::new(),
            recipients: vec![],
            reply_to: None,
        }
    }
}

pub(in crate::engine) fn digest(value: &impl Serialize) -> Result<String> {
    Ok(studies::file_hash(&serde_json::to_vec(value)?))
}

pub fn fresh_nonce() -> String {
    job_id_at(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    )
}

/// Source comes from an already authenticated desktop, CLI or phone boundary, never from Input.
pub fn enqueue(job: &str, nonce: &str, source: &str, input: Input) -> Result<()> {
    ensure!(
        !nonce.is_empty() && nonce.len() <= 160,
        "Identificativo di invio non valido"
    );
    ensure!(
        !source.is_empty() && source.len() <= 128,
        "Origine non valida"
    );
    ensure!(
        !input.text.trim().is_empty() && input.text.len() <= 32_000,
        "Messaggio vuoto o troppo lungo"
    );
    ensure!(
        input.recipients.len() <= 9 && input.thread_id.len() <= 100,
        "Destinatari o argomento non validi"
    );
    let mut conn = memory::connection()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let data: String = tx.query_row("SELECT data FROM jobs WHERE id=?1", [job], |r| r.get(0))?;
    let saved: Job = serde_json::from_str(&data)?;
    ensure_writable_job(&saved)?;
    let mut input = input;
    input.text = redact(&input.text);
    let hash = digest(&(source, &input))?;
    let previous: Option<String> = tx
        .query_row(
            "SELECT payload_hash FROM piazza_inbox WHERE job=?1 AND nonce=?2",
            params![job, nonce],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(previous) = previous {
        ensure!(
            previous == hash,
            "Identificativo già usato per un altro messaggio"
        );
        return Ok(());
    }
    ensure!(saved.status != Status::Completed, "Sessione chiusa");
    let config = saved
        .settings
        .piazza
        .as_ref()
        .context("Piazza non configurata")?;
    for recipient in &input.recipients {
        ensure!(
            recipient == "all" || config.profiles.contains_key(&VoiceId::parse(recipient)?),
            "Voce assente"
        );
    }
    if let Some(state) = &saved.piazza {
        ensure!(
            !state.closed || input.mode == Mode::Reopen,
            "Stanza chiusa: usa Riapri argomento"
        );
        let thread = if input.thread_id.is_empty() {
            &state.current_thread
        } else {
            &input.thread_id
        };
        if input.mode != Mode::NewThread {
            let current = state.threads.get(thread).context("Argomento assente")?;
            ensure!(
                !current.closed || input.mode == Mode::Reopen,
                "Argomento chiuso: usa Riapri"
            );
        }
        ensure!(
            input
                .reply_to
                .as_ref()
                .is_none_or(|id| state.message_ids.contains(id)),
            "Messaggio citato assente"
        );
    }
    tx.execute("INSERT INTO piazza_inbox(job,nonce,source,data,payload_hash,created_ms) VALUES(?1,?2,?3,?4,?5,?6)",
        params![job,nonce,source,serde_json::to_string(&input)?,hash,checkpoints::now_ms()])?;
    tx.commit()?;
    Ok(())
}

pub fn pending(job: &str) -> Result<usize> {
    Ok(memory::connection()?.query_row(
        "SELECT COUNT(*) FROM piazza_inbox WHERE job=?1 AND consumed_ms IS NULL",
        [job],
        |r| r.get(0),
    )?)
}

/// Called only by the leased coordinator. Event + revised state + inbox acknowledgement commit together.
pub(super) fn drain(job: &mut Job) -> Result<Vec<events::Event>> {
    let conn = memory::connection()?;
    let mut query=conn.prepare("SELECT nonce,source,data FROM piazza_inbox WHERE job=?1 AND consumed_ms IS NULL ORDER BY seq LIMIT 200")?;
    let rows = query
        .query_map([&job.id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(query);
    drop(conn);
    let mut results = vec![];
    for (nonce, source, data) in rows {
        let input: Input = serde_json::from_str(&data)?;
        let mut updated = job.clone();
        let state = updated
            .piazza
            .get_or_insert_with(|| protocol::State::first(&job.prompt));
        let mut thread = if input.thread_id.is_empty() {
            state.current_thread.clone()
        } else {
            input.thread_id.clone()
        };
        match input.mode {
            Mode::Question => {}
            Mode::Directive => {
                if state.goals.is_empty() {
                    state.goals.push(protocol::GoalRevision {
                        revision: 1,
                        text: job.prompt.clone(),
                        source: "initial".into(),
                    });
                }
                state.goal_revision = state
                    .goal_revision
                    .checked_add(1)
                    .context("Revisioni esaurite")?;
                state.goals.push(protocol::GoalRevision {
                    revision: state.goal_revision,
                    text: input.text.clone(),
                    source: source.clone(),
                });
                state.attention.clear();
                for intent in state
                    .intents
                    .values_mut()
                    .filter(|i| i.status == runtime::IntentStatus::Prepared)
                {
                    intent.status = runtime::IntentStatus::Superseded;
                    intent.error = Some(format!(
                        "Mandato r{} superato dalla direttiva r{}: nessun invio o azione",
                        intent.goal_revision, state.goal_revision
                    ));
                    runtime::archive(intent);
                }
            }
            Mode::NewThread => {
                thread = format!("t{}", state.threads.len() + 1);
                state.threads.insert(
                    thread.clone(),
                    protocol::Thread {
                        id: thread.clone(),
                        title: clip(&input.text, 200),
                        opened_revision: state.goal_revision,
                        closed: false,
                    },
                );
            }
            Mode::CloseThread | Mode::CloseRoom => {
                let entire = input.mode == Mode::CloseRoom;
                state
                    .threads
                    .get_mut(&thread)
                    .context("Argomento assente")?
                    .closed = true;
                if entire {
                    state.closed = true;
                }
                state.attention.retain(|s| !entire && s.thread_id != thread);
                for intent in state
                    .intents
                    .values_mut()
                    .filter(|i| entire || i.thread_id == thread)
                {
                    if intent.status == runtime::IntentStatus::Prepared {
                        intent.status = runtime::IntentStatus::Superseded;
                        intent.error =
                            Some("Chiusura esplicita dell’utente prima dell’invio".into());
                        runtime::archive(intent);
                    } else if matches!(
                        intent.status,
                        runtime::IntentStatus::Received
                            | runtime::IntentStatus::InFlight
                            | runtime::IntentStatus::Uncertain
                    ) {
                        intent.cancelled = true;
                    }
                }
            }
            Mode::Reopen => {
                state
                    .threads
                    .get_mut(&thread)
                    .context("Argomento assente")?
                    .closed = false;
                state.closed = false;
            }
        }
        state.current_thread = thread.clone();
        state.waiting = false;
        state.no_progress_cycles = 0;
        let mut message = Contribution::comment(&input.text, &thread);
        message.kind = if input.mode == Mode::Question {
            protocol::Kind::Question
        } else {
            protocol::Kind::Comment
        };
        message.recipients = input.recipients;
        message.reply_to = input.reply_to;
        let event = events::from_inbox(&mut updated, &nonce, &source, message)?;
        *job = updated;
        results.push(event);
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_is_deduplicated_and_never_rewrites_the_active_job() {
        let (mut job, _) = super::super::transport_tests::room(VoiceId::Builder);
        save(&job).unwrap();
        let before = serde_json::to_string(&phone::job(&job.id).unwrap().unwrap()).unwrap();
        enqueue(
            &job.id,
            "desktop-1",
            "desktop",
            Input::question("Domanda Ω"),
        )
        .unwrap();
        enqueue(
            &job.id,
            "desktop-1",
            "desktop",
            Input::question("Domanda Ω"),
        )
        .unwrap();
        assert!(enqueue(&job.id, "desktop-1", "desktop", Input::question("Diversa")).is_err());
        assert_eq!(
            before,
            serde_json::to_string(&phone::job(&job.id).unwrap().unwrap()).unwrap()
        );
        let events = drain(&mut job).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 1);
        assert_eq!(job.prompt, "Archivio sintetico");
        assert_eq!(pending(&job.id).unwrap(), 0);
        assert!(drain(&mut job).unwrap().is_empty());
    }
    #[test]
    fn directives_keep_old_goals_and_threads_can_reopen_without_losing_messages() {
        let (mut job, _) = super::super::transport_tests::room(VoiceId::Builder);
        save(&job).unwrap();
        let original = job.prompt.clone();
        let mut directive = Input::question("Nuova direzione esplicita");
        directive.mode = Mode::Directive;
        enqueue(&job.id, "phone-1", "phone", directive).unwrap();
        drain(&mut job).unwrap();
        assert_eq!(job.prompt, original);
        assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 2);
        assert_eq!(job.piazza.as_ref().unwrap().goals[0].text, original);
        let mut input = Input::question("Nuovo argomento");
        input.mode = Mode::NewThread;
        enqueue(&job.id, "desktop-2", "desktop", input).unwrap();
        drain(&mut job).unwrap();
        let state = job.piazza.as_mut().unwrap();
        assert_eq!(state.current_thread, "t2");
        state.threads.get_mut("t1").unwrap().closed = true;
        save(&job).unwrap();
        let mut input = Input::question("Riprendiamo il primo filo");
        input.mode = Mode::Reopen;
        input.thread_id = "t1".into();
        enqueue(&job.id, "desktop-3", "desktop", input).unwrap();
        drain(&mut job).unwrap();
        assert_eq!(job.piazza.as_ref().unwrap().current_thread, "t1");
        assert!(!job.piazza.as_ref().unwrap().threads["t1"].closed);
        assert_eq!(events::page(&job.id, 0, 20).unwrap().len(), 3);
    }
    #[test]
    fn concurrent_desktop_and_phone_admissions_keep_distinct_nonces_sources_and_database_order() {
        let (mut job, _) = super::super::transport_tests::room(VoiceId::Builder);
        job.settings.mode = WorkMode::Piazza;
        save(&job).unwrap();
        std::thread::scope(|scope| {
            for source in ["desktop", "phone"] {
                let id = &job.id;
                scope.spawn(move || {
                    for n in 0..16 {
                        enqueue(
                            id,
                            &fresh_nonce(),
                            source,
                            Input::question(&format!("{source}:{n}")),
                        )
                        .unwrap();
                    }
                });
            }
        });
        let conn = memory::connection().unwrap();
        let mut query = conn
            .prepare("SELECT nonce,source,data FROM piazza_inbox WHERE job=?1 ORDER BY seq")
            .unwrap();
        let rows = query
            .query_map([&job.id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 32);
        assert_eq!(rows.iter().map(|r| &r.0).collect::<BTreeSet<_>>().len(), 32);
        let first: Input = serde_json::from_str(&rows[0].2).unwrap();
        enqueue(&job.id, &rows[0].0, &rows[0].1, first).unwrap();
        assert_eq!(pending(&job.id).unwrap(), 32);
        let events = drain(&mut job).unwrap();
        assert_eq!(events.len(), 32);
        for (index, (event, (_, source, data))) in events.iter().zip(&rows).enumerate() {
            let input: Input = serde_json::from_str(data).unwrap();
            assert_eq!(event.seq, index as u64 + 1);
            assert_eq!(event.contribution.text, input.text);
            assert!(matches!(&event.author,events::Author::Human{source:actual} if actual==source));
        }
        assert_eq!(pending(&job.id).unwrap(), 0);
        assert!(job.usage.is_empty());
        assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 1);
    }
}
