//! The agents' chat: every message an agent receives from DueAgenti and every reply it gives. It
//! is saved apart from the job, which stays light, so that the window can show the conversation
//! while it happens and the suite can write it next to each task. A turn is saved when its request
//! leaves, so the agents' window can light the agent up until the reply arrives.

use super::*;
use rusqlite::OptionalExtension;
use std::sync::{Mutex, PoisonError};

/// Where a turn stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    /// The reply, or the error in its place, has arrived.
    #[default]
    Done,
    /// The request has left and the agent is still working on it.
    Working,
    /// The process that waited for the reply ended first.
    Interrupted,
}

impl State {
    fn code(self) -> i64 {
        match self {
            Self::Done => 0,
            Self::Working => 1,
            Self::Interrupted => 2,
        }
    }

    fn from_code(code: i64) -> Self {
        match code {
            1 => Self::Working,
            2 => Self::Interrupted,
            _ => Self::Done,
        }
    }
}

/// One turn of one agent: what it received and what it answered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub seq: i64,
    /// When the reply arrived; while the agent works, when the request left.
    pub ms: u64,
    /// When the request left: zero for the turns saved before v0.24.0.
    pub started: u64,
    pub agent: String,
    pub place: String,
    pub model: String,
    /// The agent's instructions, only when they changed since its previous turn in the job.
    pub instructions: String,
    pub received: String,
    pub reply: String,
    pub failed: bool,
    pub state: State,
    /// The agent that spoke just before in the job: in DueAgenti's flow, the one whose reply this
    /// agent receives. Empty when the same agent spoke before, as the Executor between actions.
    pub sender: String,
    /// The agent that spoke right after, which received this reply.
    pub recipient: String,
}

/// Longest text kept for each part of a turn: a whole file written by the Executor still fits.
const KEPT: usize = 60_000;

/// Columns added in v0.24.0, for a chat table created by v0.23.0.
const COLUMNS: [(&str, &str); 5] = [
    ("started", "INTEGER NOT NULL DEFAULT 0"),
    ("state", "INTEGER NOT NULL DEFAULT 0"),
    ("owner", "TEXT NOT NULL DEFAULT ''"),
    ("sender", "TEXT NOT NULL DEFAULT ''"),
    ("recipient", "TEXT NOT NULL DEFAULT ''"),
];

/// Adds the missing columns to the chat table of an older database.
pub(super) fn upgrade(conn: &Connection) -> Result<()> {
    let present: String = conn.query_row(
        "SELECT COALESCE(group_concat(name, ','), '') FROM pragma_table_info('chats')",
        [],
        |row| row.get(0),
    )?;
    let present: Vec<&str> = present.split(',').collect();
    for (column, definition) in COLUMNS {
        if present.contains(&column) {
            continue;
        }
        // Another DueAgenti process may add the same column in the meantime.
        match conn.execute(
            &format!("ALTER TABLE chats ADD COLUMN {column} {definition}"),
            [],
        ) {
            Ok(_) => {}
            Err(error) if error.to_string().contains("duplicate column") => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// What the agent received in this turn: the first request of its conversation and everything
/// after its last reply. The replies and outcomes in between were shown in the previous turns.
pub(super) fn received(messages: &[Value]) -> String {
    let last_reply = messages.iter().rposition(|m| m["role"] == "assistant");
    let first_request = messages.iter().position(|m| m["role"] == "user");
    let mut shown = Vec::new();
    if let (Some(first), Some(last)) = (first_request, last_reply)
        && first < last
    {
        shown.push(&messages[first]);
    }
    shown.extend(
        messages
            .iter()
            .skip(last_reply.map_or(0, |last| last + 1))
            .filter(|m| m["role"] != "system"),
    );
    shown
        .iter()
        .map(|m| text(&m["content"]))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The instructions of a conversation: its system messages.
pub(super) fn instructions(messages: &[Value]) -> String {
    messages
        .iter()
        .filter(|m| m["role"] == "system")
        .map(|m| text(&m["content"]))
        .collect::<Vec<_>>()
        .join("\n")
}

fn text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|part| {
                part["text"]
                    .as_str()
                    .map_or_else(|| "[immagine]".to_owned(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

/// This process's lease: a file it keeps locked while it lives. The system releases the lock when
/// the process ends, even by a crash, so a turn left working by a process that has ended can be
/// told apart from one whose agent is still thinking.
static LEASE: Mutex<Option<(String, fs::File)>> = Mutex::new(None);

fn leases() -> Result<PathBuf> {
    let dir = storage()?.join("turni-in-corso");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// The name of this process's lease, taken on its first turn.
fn owner() -> Result<String> {
    let mut lease = LEASE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((name, _)) = lease.as_ref() {
        return Ok(name.clone());
    }
    let dir = leases()?;
    // The leases of processes that have ended stay as unlocked files: they go.
    for entry in fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "lock")
            && !held(&path)
        {
            let _ = fs::remove_file(&path);
        }
    }
    let name = format!("{}-{}", std::process::id(), checkpoints::now_ms());
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{name}.lock")))?;
    file.try_lock()
        .context("Impossibile bloccare il file che segnala i turni in corso")?;
    *lease = Some((name.clone(), file));
    Ok(name)
}

/// Whether a living process holds the lease file. When in doubt, it does.
fn held(path: &Path) -> bool {
    match fs::OpenOptions::new().write(true).open(path) {
        // Taking the lock means that nobody holds it; it is released when the file closes.
        Ok(file) => file.try_lock().is_err(),
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Whether the process that saved a turn is still waiting for its reply.
pub(super) fn alive(owner: &str) -> bool {
    if owner.is_empty()
        || !owner
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'-')
    {
        return false;
    }
    if LEASE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|(name, _)| name == owner)
    {
        return true;
    }
    let Ok(dir) = leases() else {
        return true;
    };
    let path = dir.join(format!("{owner}.lock"));
    let living = held(&path);
    if !living {
        let _ = fs::remove_file(&path);
    }
    living
}

/// A turn on its way, saved when the request leaves. `finish` adds the reply. A turn dropped
/// unfinished, for example by a panic during the request, stays as interrupted.
#[must_use = "a turn must be finished with the reply"]
pub(super) struct Turn {
    seq: i64,
    finished: bool,
}

/// Saves a turn whose request is leaving now. In DueAgenti's flow the agent that spoke just before
/// in the job hands over to this one: it becomes the sender of this turn, and this agent the
/// recipient of that reply.
pub(super) fn begin(
    job: &Job,
    agent: &str,
    local: bool,
    model: &str,
    instructions: &str,
    received: &str,
) -> Result<Turn> {
    let place = if piazza::simulation::is(job) {
        "Simulazione"
    } else if local {
        "Mac"
    } else {
        "ChatGPT"
    };
    record(job, agent, place, model, instructions, received)
}

/// As `begin`, for a reviewer outside the team: `place` says whose model answers.
pub(super) fn begin_outside(
    job: &Job,
    agent: &str,
    place: &str,
    model: &str,
    instructions: &str,
    received: &str,
) -> Result<Turn> {
    record(job, agent, place, model, instructions, received)
}

/// A message that DueAgenti itself writes in the chat, such as the outcome of the checks it reran:
/// no model answers it, so it is saved done at once.
pub(super) fn post(job: &Job, agent: &str, text: &str) -> Result<()> {
    record(job, agent, "DueAgenti", "", "", "")?.finish(Ok(text))
}

/// The recipient of a message meant for the whole group.
pub const EVERYONE: &str = "tutti";

/// The sender and the recipient that the flow gives the turns of a job, in place of the order in
/// which the agents speak: in a group a voice answers the moderator's question, or speaks to
/// everyone. A missing sender is the agent that spoke last.
static ROUTES: Mutex<BTreeMap<String, (Option<String>, String)>> = Mutex::new(BTreeMap::new());

/// While it lives, every turn of the job comes from its sender and goes to its recipient.
#[must_use = "the route holds only while it lives"]
pub(super) struct Addressed {
    job: String,
}

/// The turns of `job` that begin from now on come from `sender`, or from the agent that spoke last
/// when it is `None`, and go to `recipient`, until the returned guard is dropped.
pub(super) fn address(job: &Job, sender: Option<&str>, recipient: &str) -> Addressed {
    ROUTES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(
            job.id.clone(),
            (sender.map(str::to_owned), recipient.to_owned()),
        );
    Addressed {
        job: job.id.clone(),
    }
}

impl Drop for Addressed {
    fn drop(&mut self) {
        ROUTES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.job);
    }
}

/// Gives the last turn of `agent` the recipient that the flow learned only from its reply: a
/// task reported done goes to the Revisore, a decision to close goes to everyone.
pub(super) fn readdress(job: &Job, agent: &str, recipient: &str) -> Result<()> {
    db()?.execute(
        "UPDATE chats SET recipient=?1 WHERE seq=(SELECT MAX(seq) FROM chats WHERE job=?2 AND agent=?3)",
        params![recipient, job.id, agent],
    )?;
    Ok(())
}

fn record(
    job: &Job,
    agent: &str,
    place: &str,
    model: &str,
    instructions: &str,
    received: &str,
) -> Result<Turn> {
    let owner = owner()?;
    let mut conn = db()?;
    let instructions = clip(&redact(instructions), KEPT);
    // The transaction reads and then writes: it takes the write lock from the start, so that a
    // busy database is waited for instead of failing at once when another writer gets in between.
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let previous_instructions: Option<String> = tx
        .query_row(
            "SELECT instructions FROM chats WHERE job=?1 AND agent=?2 AND instructions<>'' ORDER BY seq DESC LIMIT 1",
            params![job.id, agent],
            |row| row.get(0),
        )
        .optional()?;
    let instructions = if previous_instructions.as_deref() == Some(instructions.as_str()) {
        String::new()
    } else {
        instructions
    };
    let previous: Option<(i64, String)> = tx
        .query_row(
            "SELECT seq, agent FROM chats WHERE job=?1 ORDER BY seq DESC LIMIT 1",
            params![job.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let previous = previous.filter(|(_, speaker)| speaker != agent);
    let route = ROUTES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&job.id)
        .cloned();
    let sender = match &route {
        Some((Some(sender), _)) => sender.as_str(),
        _ => previous
            .as_ref()
            .map_or("", |(_, speaker)| speaker.as_str()),
    };
    let recipient = route
        .as_ref()
        .map_or("", |(_, recipient)| recipient.as_str());
    let now = checkpoints::now_ms() as i64;
    tx.execute(
        "INSERT INTO chats(job,ms,agent,place,model,instructions,received,reply,failed,started,state,owner,sender,recipient) VALUES (?1,?2,?3,?4,?5,?6,?7,'',0,?2,?8,?9,?10,?11)",
        params![
            job.id,
            now,
            agent,
            place,
            model,
            instructions,
            clip(&redact(received), KEPT),
            State::Working.code(),
            owner,
            sender,
            recipient,
        ],
    )?;
    let seq = tx.last_insert_rowid();
    if let Some((previous, _)) = &previous {
        tx.execute(
            "UPDATE chats SET recipient=?1 WHERE seq=?2 AND recipient=''",
            params![agent, previous],
        )?;
    }
    tx.commit()?;
    Ok(Turn {
        seq,
        finished: false,
    })
}

impl Turn {
    /// Saves the reply, or the error in its place when the request failed.
    pub(super) fn finish(mut self, reply: std::result::Result<&str, &anyhow::Error>) -> Result<()> {
        let (reply, failed) = match reply {
            Ok(text) => (text.to_owned(), false),
            Err(error) => (format!("{error:#}"), true),
        };
        db()?.execute(
            "UPDATE chats SET ms=?1, reply=?2, failed=?3, state=?4 WHERE seq=?5",
            params![
                checkpoints::now_ms() as i64,
                clip(&redact(&reply), KEPT),
                failed,
                State::Done.code(),
                self.seq
            ],
        )?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if !self.finished {
            let _ = interrupt(self.seq);
        }
    }
}

fn interrupt(seq: i64) -> Result<()> {
    db()?.execute(
        "UPDATE chats SET ms=?1, state=?2 WHERE seq=?3 AND state=?4",
        params![
            checkpoints::now_ms() as i64,
            State::Interrupted.code(),
            seq,
            State::Working.code()
        ],
    )?;
    Ok(())
}

/// The turns of a job after `after`, oldest first. A turn left working by a process that has
/// ended will never get its reply: it is saved as interrupted.
pub fn messages(job: &str, after: i64) -> Result<Vec<Message>> {
    read(
        "SELECT seq,ms,started,agent,place,model,instructions,received,reply,failed,state,owner,sender,recipient FROM chats WHERE job=?1 AND seq>?2 ORDER BY seq",
        job,
        after,
    )
}

/// The latest turn of each agent of a job, oldest first.
pub fn latest_of_each(job: &str) -> Result<Vec<Message>> {
    read(
        "SELECT seq,ms,started,agent,place,model,instructions,received,reply,failed,state,owner,sender,recipient FROM chats WHERE seq IN (SELECT MAX(seq) FROM chats WHERE job=?1 AND seq>?2 GROUP BY agent) ORDER BY seq",
        job,
        0,
    )
}

/// The turns that a query of `job` and of a turn number selects, in the columns of `messages`.
fn read(sql: &str, job: &str, after: i64) -> Result<Vec<Message>> {
    let conn = db()?;
    let mut query = conn.prepare(sql)?;
    let rows = query
        .query_map(params![job, after], |row| {
            Ok((
                Message {
                    seq: row.get(0)?,
                    ms: row.get::<_, i64>(1)?.max(0) as u64,
                    started: row.get::<_, i64>(2)?.max(0) as u64,
                    agent: row.get(3)?,
                    place: row.get(4)?,
                    model: row.get(5)?,
                    instructions: row.get(6)?,
                    received: row.get(7)?,
                    reply: row.get(8)?,
                    failed: row.get(9)?,
                    state: State::from_code(row.get(10)?),
                    sender: row.get(12)?,
                    recipient: row.get(13)?,
                },
                row.get::<_, String>(11)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut messages = Vec::with_capacity(rows.len());
    for (mut message, owner) in rows {
        if message.state == State::Working && !alive(&owner) {
            conn.execute(
                "UPDATE chats SET state=?1 WHERE seq=?2 AND state=?3",
                params![
                    State::Interrupted.code(),
                    message.seq,
                    State::Working.code()
                ],
            )?;
            message.state = State::Interrupted;
        }
        messages.push(message);
    }
    Ok(messages)
}

/// The user in the chat of a group.
pub const USER: &str = "Utente";
/// Longest message of the user.
const WORDS: usize = 4_000;

/// Puts a message of the user in the chat of a group. The agents read it between two turns, in
/// this process or in another one, and a stopped job finds it when it resumes.
pub fn from_user(job: &str, text: &str) -> Result<()> {
    let text = text.trim();
    ensure!(!text.is_empty(), "Scrivi un messaggio");
    ensure!(
        text.chars().count() <= WORDS,
        "Messaggio troppo lungo: al massimo {WORDS} caratteri"
    );
    let conn = db()?;
    let data: String = conn
        .query_row("SELECT data FROM jobs WHERE id=?1", params![job], |row| {
            row.get(0)
        })
        .optional()?
        .context("L'incarico di questa chat non è salvato")?;
    let saved: Job = serde_json::from_str(&data)?;
    ensure_writable_job(&saved)?;
    if saved.settings.mode == WorkMode::Piazza {
        let nonce = format!("legacy-{}", piazza::inbox::fresh_nonce());
        return piazza::inbox::enqueue(
            job,
            &nonce,
            "authenticated-chat",
            piazza::inbox::Input::question(text),
        );
    }
    ensure!(
        saved.settings.mode.group(),
        "Si può scrivere solo a un Gruppo o a una Riunione"
    );
    ensure!(
        saved.status != Status::Completed,
        "Il lavoro è già chiuso: il gruppo non legge più i messaggi"
    );
    conn.execute(
        "INSERT INTO chats(job,ms,agent,place,model,instructions,received,reply,failed,started,state,owner,sender,recipient) VALUES (?1,?2,?3,'DueAgenti','','','',?4,0,?2,?5,'','',?6)",
        params![
            job,
            checkpoints::now_ms() as i64,
            USER,
            redact(text),
            State::Done.code(),
            EVERYONE
        ],
    )?;
    Ok(())
}

/// Authenticated structured input. The source is assigned by the caller, never read from model text.
pub fn addressed(job: &str, nonce: &str, source: &str, input: piazza::inbox::Input) -> Result<()> {
    ensure!(
        !nonce.is_empty() && nonce.len() <= 160 && !source.is_empty() && source.len() <= 128,
        "Origine o identificativo non valido"
    );
    let mut conn = memory::connection()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure_saved_writable(&tx, job)?;
    let data: String = tx.query_row("SELECT data FROM jobs WHERE id=?1", [job], |r| r.get(0))?;
    let saved: Job = serde_json::from_str(&data)?;
    ensure_writable_job(&saved)?;
    if saved.settings.mode == WorkMode::Piazza {
        drop(tx);
        drop(conn);
        return piazza::inbox::enqueue(job, nonce, source, input);
    }
    ensure!(
        saved.settings.mode.group(),
        "La sessione non accetta messaggi"
    );
    ensure!(
        input.mode == piazza::inbox::Mode::Question
            && input.thread_id.is_empty()
            && input.reply_to.is_none()
            && (input.recipients.is_empty() || input.recipients == ["all"]),
        "Argomenti e controlli strutturati richiedono Piazza"
    );
    let text = input.text.trim();
    ensure!(
        !text.is_empty() && text.chars().count() <= WORDS,
        "Messaggio vuoto o oltre 4000 caratteri"
    );
    let text = redact(text);
    let digest = piazza::inbox::digest(&(source, &text))?;
    let old: Option<String> = tx
        .query_row(
            "SELECT payload_hash FROM input_receipts WHERE job=?1 AND source=?2 AND nonce=?3",
            params![job, source, nonce],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(old) = old {
        ensure!(
            old == digest,
            "Identificativo già usato per un altro messaggio"
        );
        return Ok(());
    }
    ensure!(
        saved.status != Status::Completed,
        "Sessione chiusa: il gruppo non legge altri messaggi"
    );
    tx.execute("INSERT INTO chats(job,ms,agent,place,model,instructions,received,reply,failed,started,state,owner,sender,recipient) VALUES (?1,?2,?3,'DueAgenti','','','',?4,0,?2,0,'','',?5)",
        params![job,checkpoints::now_ms(),USER,text,EVERYONE])?;
    tx.execute("INSERT INTO input_receipts(job,source,nonce,payload_hash,chat_seq,created_ms) VALUES(?1,?2,?3,?4,?5,?6)",
        params![job,source,nonce,digest,tx.last_insert_rowid(),checkpoints::now_ms()])?;
    tx.commit()?;
    Ok(())
}

/// The messages of the user after turn `after`, oldest first, with their number.
pub(super) fn words(job: &str, after: i64) -> Result<Vec<(i64, String)>> {
    let conn = db()?;
    let mut query = conn
        .prepare("SELECT seq,reply FROM chats WHERE job=?1 AND agent=?2 AND seq>?3 ORDER BY seq")?;
    let words = query
        .query_map(params![job, USER, after], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(words)
}

/// The job whose agents spoke last, with its assignment: the conversation the window follows.
pub fn latest() -> Result<Option<(String, String)>> {
    Ok(db()?
        .query_row(
            "SELECT c.job, COALESCE(json_extract(j.data,'$.prompt'),'') FROM chats c LEFT JOIN jobs j ON j.id=c.job ORDER BY c.seq DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// The chat of a job as Markdown, for the file the suite writes next to each task.
pub(super) fn markdown(job: &Job, title: &str) -> Result<String> {
    let turns = messages(&job.id, 0)?;
    let mut text = format!(
        "# Chat degli agenti · {title}\n\nIncarico: {}\n\n",
        job.prompt
    );
    text.push_str("Nota di conservazione: la chat tecnica mantiene al massimo 60.000 caratteri per parte di turno; ricevuto è una vista incrementale. Non è la copia integrale delle richieste. I messaggi condivisi integrali sono nell'archivio separato, quando disponibile.\n\n");
    let Some(start) = turns.first().map(|turn| turn.ms) else {
        text.push_str("Nessun messaggio registrato.\n");
        return Ok(text);
    };
    for (index, turn) in turns.iter().enumerate() {
        text.push_str(&format!(
            "## {} · {} · {} · {} · dopo {}\n\n",
            index + 1,
            turn.agent,
            turn.place,
            turn.model,
            suite::minutes(turn.ms.saturating_sub(start))
        ));
        let route = match (turn.sender.as_str(), turn.recipient.as_str()) {
            ("", "") => String::new(),
            (sender, "") => format!("Da {sender}"),
            ("", recipient) => format!("A {recipient}"),
            (sender, recipient) => format!("Da {sender} · a {recipient}"),
        };
        if !route.is_empty() {
            text.push_str(&format!("*{route}*\n\n"));
        }
        if !turn.instructions.is_empty() {
            section(&mut text, "Istruzioni del ruolo", &turn.instructions);
        }
        section(&mut text, "Ha ricevuto", &turn.received);
        match turn.state {
            State::Working => section(
                &mut text,
                "In corso",
                "Il turno era ancora in corso quando è stato scritto questo file.",
            ),
            State::Interrupted => section(
                &mut text,
                "Interrotto",
                "Il processo che aspettava la risposta si è chiuso prima che arrivasse.",
            ),
            State::Done => {
                let title = if turn.failed { "Errore" } else { "Ha risposto" };
                section(&mut text, title, &turn.reply);
            }
        }
    }
    Ok(text)
}

/// Whether the agent works with tools: its replies are actions and reports.
pub fn works(agent: &str) -> bool {
    agent.starts_with("Esecutore")
        || agent.starts_with("Costruttore")
        || agent.ends_with(" · formato")
}

/// A reply as the chats show it first: the actions and reports of the agent that works with tools
/// and the decisions of the lead in plain Italian. `None` when the reply reads well as it is.
pub fn readable(message: &Message) -> Option<String> {
    if message.state != State::Done || message.failed {
        return None;
    }
    let agent = message.agent.as_str();
    if agent.ends_with(" · gruppo")
        && let Some(text) = collaboration::readable_lookup(&message.reply)
    {
        Some(text)
    } else if works(agent) {
        collaboration::readable_reply(&message.reply)
    } else if agent.starts_with("Orchestratore · capo") || agent.starts_with("Moderatore") {
        collaboration::readable_decision(&message.reply)
    } else {
        None
    }
}

/// The chat of a job as people read it: who spoke to whom and what they said, in plain Italian
/// where DueAgenti knows the form, one line for each action. The role instructions and what each
/// agent received stay in the complete chat, named in `complete`.
pub(super) fn readable_markdown(job: &Job, title: &str, complete: &str) -> Result<String> {
    let turns = messages(&job.id, 0)?;
    let mut text = format!(
        "# Chat degli agenti · {title}\n\nIncarico: {}\n\nChi parla a chi e che cosa dice. Le istruzioni dei ruoli e tutto ciò che ogni agente ha ricevuto sono in {complete}.\n\n",
        job.prompt.trim()
    );
    let Some(start) = turns.first().map(|turn| turn.ms) else {
        text.push_str("Nessun messaggio registrato.\n");
        return Ok(text);
    };
    for (index, turn) in turns.iter().enumerate() {
        let route = match (turn.sender.as_str(), turn.recipient.as_str()) {
            (_, "") => String::new(),
            (_, recipient) => format!(" → {recipient}"),
        };
        text.push_str(&format!(
            "### {} · {} · {}{route}\n\n",
            index + 1,
            suite::minutes(turn.ms.saturating_sub(start)),
            turn.agent,
        ));
        let body = match turn.state {
            State::Working => "*(turno ancora in corso quando è stato scritto questo file)*".to_owned(),
            State::Interrupted => {
                "*(interrotto: il processo che aspettava la risposta si è chiuso prima che arrivasse)*"
                    .to_owned()
            }
            State::Done if turn.failed => format!("*Errore:* {}", turn.reply.trim()),
            State::Done => match readable(turn) {
                Some(plain) => plain,
                None => turn.reply.trim().to_owned(),
            },
        };
        text.push_str(&quoted(&body));
        text.push_str("\n\n");
    }
    Ok(text)
}

/// A reply in the readable chat: as it is, unless it holds code fences or tool markup that would
/// break the page, which then go in a fence.
fn quoted(body: &str) -> String {
    if body.contains("```") || body.contains("<tool_call>") || body.trim_start().starts_with('{') {
        let mut text = String::new();
        section(&mut text, "Testo", body);
        text.trim_end().to_owned()
    } else {
        body.to_owned()
    }
}

/// A block of text fenced with more backticks than it contains, so that its own fences survive.
fn section(text: &mut String, title: &str, body: &str) {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    text.push_str(&format!("**{title}**\n\n{fence}text\n{body}\n{fence}\n\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        serde_json::from_value(json!({"roles":null,"workspace":std::env::temp_dir(),"base":"http://127.0.0.1:1/v1","qwen":"fixture","gpt":"","effort":"","max_reviews":1,"allow_process":false,"allow_web":false})).unwrap()
    }

    #[test]
    fn a_turn_shows_the_request_and_what_came_after_the_last_reply() {
        let simple = [
            json!({"role":"system","content":"Sei il Verificatore"}),
            json!({"role":"user","content":"Prove: cargo test passa"}),
        ];
        assert_eq!(received(&simple), "Prove: cargo test passa");
        assert_eq!(instructions(&simple), "Sei il Verificatore");
        // The Executor keeps its state first and its last action with the outcome at the end.
        let executor = [
            json!({"role":"system","content":"Sei l'Esecutore"}),
            json!({"role":"user","content":"Tappa: correggi la lettera"}),
            json!({"role":"assistant","content":"READ lettera.txt"}),
            json!({"role":"user","content":"Esito: Gentile dottoressa"}),
            json!({"role":"assistant","content":"EDIT lettera.txt"}),
            json!({"role":"user","content":"Esito: Scritto lettera.txt"}),
        ];
        assert_eq!(
            received(&executor),
            "Tappa: correggi la lettera\n\nEsito: Scritto lettera.txt"
        );
        let picture = [
            json!({"role":"user","content":[{"type":"text","text":"Guarda"},{"type":"image_url","image_url":{"url":"data:"}}]}),
        ];
        assert_eq!(received(&picture), "Guarda\n[immagine]");
    }

    #[test]
    fn turns_are_saved_when_the_request_leaves_and_name_who_hands_over_to_whom() {
        test_storage();
        let job = Job::new("Correggi la lettera".into(), settings());
        save(&job).unwrap();
        let first = begin(
            &job,
            "Esecutore",
            true,
            "fixture",
            "Sei l'Esecutore",
            "Tappa: correggi",
        )
        .unwrap();
        // While the agent works, its turn is already there, without a reply.
        let working = messages(&job.id, 0).unwrap();
        assert_eq!(working.len(), 1);
        assert_eq!(working[0].state, State::Working);
        assert!(working[0].reply.is_empty() && working[0].started > 0);
        first
            .finish(Ok(r#"{"action":"read","path":"lettera.txt"}"#))
            .unwrap();
        begin(
            &job,
            "Esecutore",
            true,
            "fixture",
            "Sei l'Esecutore",
            "Esito: letto",
        )
        .unwrap()
        .finish(Ok("FINISH lettera.txt\n```"))
        .unwrap();
        let error = anyhow::anyhow!("Il Mac non ha risposto");
        begin(
            &job,
            "Verificatore",
            false,
            "gpt-6.1-sol",
            "Giudica",
            "password: segreta",
        )
        .unwrap()
        .finish(Err(&error))
        .unwrap();
        let turns = messages(&job.id, 0).unwrap();
        assert_eq!(turns.len(), 3);
        assert!(turns.iter().all(|turn| turn.state == State::Done));
        assert!(turns.iter().all(|turn| turn.started <= turn.ms));
        assert_eq!(
            (
                turns[0].agent.as_str(),
                turns[0].place.as_str(),
                turns[0].instructions.as_str()
            ),
            ("Esecutore", "Mac", "Sei l'Esecutore")
        );
        // The same instructions are not repeated; a different agent gets its own.
        assert!(turns[1].instructions.is_empty() && turns[2].instructions == "Giudica");
        // The Executor speaks twice in a row: no hand-over between its own actions.
        let route: Vec<(&str, &str)> = turns
            .iter()
            .map(|turn| (turn.sender.as_str(), turn.recipient.as_str()))
            .collect();
        assert_eq!(route, [("", ""), ("", "Verificatore"), ("Esecutore", "")]);
        assert!(
            turns[2].failed
                && turns[2].place == "ChatGPT"
                && turns[2].reply.contains("non ha risposto")
        );
        assert!(
            turns[2].received.contains("[dato oscurato]") && !turns[2].received.contains("segreta")
        );
        assert_eq!(messages(&job.id, turns[1].seq).unwrap(), turns[2..]);
        // Other tests may record in between: when this job is the latest, it comes with its prompt.
        let (latest, prompt) = latest().unwrap().unwrap();
        assert!(latest != job.id || prompt == job.prompt);
        // The readable chat says who spoke to whom in plain words, without instructions or what
        // the agents received, and fences the reply that holds a code fence.
        let plain = readable_markdown(&job, "Prova", "CHAT-COMPLETA.md").unwrap();
        for expected in [
            "sono in CHAT-COMPLETA.md",
            " · Esecutore\n\nLegge lettera.txt\n",
            " · Esecutore → Verificatore\n",
            " · Verificatore\n\n*Errore:* ",
        ] {
            assert!(plain.contains(expected), "{expected}\n{plain}");
        }
        assert!(
            !plain.contains("Sei l'Esecutore") && !plain.contains("Tappa: correggi"),
            "{plain}"
        );
        let text = markdown(&job, "Prova").unwrap();
        assert!(
            text.contains("## 1 · Esecutore · Mac · fixture · dopo 0 s"),
            "{text}"
        );
        assert!(
            text.contains("*A Verificatore*") && text.contains("*Da Esecutore*"),
            "{text}"
        );
        assert!(
            text.contains("**Errore**") && text.contains("````text\nFINISH lettera.txt\n```\n````"),
            "{text}"
        );
        let empty = Job::new("Niente".into(), settings());
        assert!(
            markdown(&empty, "Vuota")
                .unwrap()
                .contains("Nessun messaggio registrato.")
        );
    }

    #[test]
    fn the_flow_says_who_a_turn_comes_from_and_goes_to() {
        test_storage();
        let job = Job::new("Decidete il formato".into(), settings());
        save(&job).unwrap();
        let speak = |agent: &str| {
            begin(&job, agent, true, "fixture", "", "")
                .unwrap()
                .finish(Ok("parere"))
                .unwrap()
        };
        {
            let _route = address(&job, Some(""), EVERYONE);
            speak("Moderatore · gruppo");
        }
        for agent in ["Architetto · gruppo", "Costruttore · gruppo"] {
            let _route = address(&job, Some("Moderatore · gruppo"), "Moderatore · gruppo");
            speak(agent);
        }
        // Without a route the turn comes from the agent that spoke last, and that turn, still
        // without a recipient, now goes to this one; a turn with its recipient keeps it.
        speak("Revisore · gruppo");
        speak("Moderatore · gruppo");
        readdress(&job, "Moderatore · gruppo", EVERYONE).unwrap();
        let turns = messages(&job.id, 0).unwrap();
        let route: Vec<(&str, &str)> = turns
            .iter()
            .map(|turn| (turn.sender.as_str(), turn.recipient.as_str()))
            .collect();
        assert_eq!(
            route,
            [
                ("", EVERYONE),
                ("Moderatore · gruppo", "Moderatore · gruppo"),
                ("Moderatore · gruppo", "Moderatore · gruppo"),
                ("Costruttore · gruppo", "Moderatore · gruppo"),
                ("Revisore · gruppo", EVERYONE)
            ]
        );
        // Once the guard is gone the turns follow the order of the agents again.
        assert!(!ROUTES.lock().unwrap().contains_key(&job.id));
    }

    #[test]
    fn turns_saved_at_the_same_time_wait_for_each_other() {
        test_storage();
        // Several jobs record at once, as the suite and the window do: a busy database is waited
        // for, never reported as locked.
        let workers: Vec<_> = (0..4)
            .map(|worker| {
                std::thread::spawn(move || {
                    let mut job = Job::new(format!("Lavoro {worker}"), settings());
                    job.id = format!("{}-{worker}", job.id);
                    for index in 0..8 {
                        let agent = if index % 2 == 0 {
                            "Esecutore"
                        } else {
                            "Verificatore"
                        };
                        begin(&job, agent, true, "fixture", agent, "Tappa")
                            .unwrap()
                            .finish(Ok("fatto"))
                            .unwrap();
                    }
                    job.id
                })
            })
            .collect();
        for worker in workers {
            let job = worker.join().unwrap();
            let turns = messages(&job, 0).unwrap();
            assert_eq!(turns.len(), 8);
            assert!(turns.iter().all(|turn| turn.state == State::Done));
            assert!(
                turns
                    .windows(2)
                    .all(|pair| pair[1].sender == pair[0].agent
                        && pair[0].recipient == pair[1].agent)
            );
        }
    }

    #[test]
    fn a_turn_without_its_reply_ends_up_interrupted() {
        test_storage();
        let job = Job::new("Scrivi il riepilogo".into(), settings());
        save(&job).unwrap();
        // Dropped without a reply, as during a panic.
        drop(
            begin(
                &job,
                "Orchestratore",
                false,
                "gpt-6.1-sol",
                "Pianifica",
                "Incarico",
            )
            .unwrap(),
        );
        // Left working by a process that has ended: its lease is gone.
        db().unwrap()
            .execute(
                "INSERT INTO chats(job,ms,agent,place,model,instructions,received,reply,failed,started,state,owner,sender,recipient) VALUES (?1,1,'Esecutore','Mac','fixture','','','',0,1,1,'999999-1','Orchestratore','')",
                params![job.id],
            )
            .unwrap();
        let turns = messages(&job.id, 0).unwrap();
        assert_eq!(turns.len(), 2);
        assert!(turns.iter().all(|turn| turn.state == State::Interrupted));
        // The state is saved: the next reading finds it as it is.
        assert_eq!(messages(&job.id, 0).unwrap(), turns);
        let text = markdown(&job, "Interrotta").unwrap();
        assert!(text.contains("**Interrotto**"), "{text}");
    }

    #[test]
    fn a_lease_lives_while_its_file_stays_locked() {
        test_storage();
        let path = leases().unwrap().join("4242-1.lock");
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .unwrap();
        file.try_lock().unwrap();
        assert!(alive("4242-1"));
        drop(file);
        assert!(!alive("4242-1"));
        assert!(!path.exists(), "the lease of an ended process goes");
        assert!(!alive("") && !alive("../sessioni"));
        let own = owner().unwrap();
        assert!(alive(&own));
    }

    #[test]
    fn an_older_chat_table_gets_the_new_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE chats (seq INTEGER PRIMARY KEY, job TEXT NOT NULL, ms INTEGER NOT NULL, agent TEXT NOT NULL, place TEXT NOT NULL, model TEXT NOT NULL, instructions TEXT NOT NULL, received TEXT NOT NULL, reply TEXT NOT NULL, failed INTEGER NOT NULL);
            INSERT INTO chats VALUES (1,'a',5,'Esecutore','Mac','fixture','','','READ lettera.txt',0);",
        )
        .unwrap();
        upgrade(&conn).unwrap();
        upgrade(&conn).unwrap();
        let (started, state, sender, recipient): (i64, i64, String, String) = conn
            .query_row(
                "SELECT started, state, sender, recipient FROM chats",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (
                started,
                State::from_code(state),
                sender.as_str(),
                recipient.as_str()
            ),
            (0, State::Done, "", "")
        );
    }
}
