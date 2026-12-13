//! Collaboration: the lead, on the Orchestrator's model, and the executor, on the Executor's
//! model, write to each other. The lead keeps the task ledger and the progress ledger, gives the
//! executor one small task at a time with its acceptance criteria and checks, and decides every
//! next step on the evidence: DueAgenti reruns the checks of the task and the ones the executor
//! passed, and attaches the real outcome. The lead is called only at the handovers, never while
//! the executor works.

use super::*;

mod group;
pub use group::{MOST_ROUNDS, rounds as rounds_of};

/// The lead in the chat: it speaks with the Orchestrator's model.
const LEAD: &str = "Orchestratore · capo";
/// The pieces of files the executor read in a task that stay in its view, in characters.
const READ_MEMORY: usize = 60_000;
/// Lead turns in a row without progress before a new plan is due.
const IDLE_TURNS: u32 = 3;
/// Plans in a row without progress that stop the collaboration.
const IDLE_PLANS: u32 = 2;
/// Checks rerun after a report: those of the task first, then the ones the executor passed.
const RERUN_LIMIT: usize = 4;
/// Small text files of the workspace that the lead reads before its first plan.
const OVERVIEW_FILES: usize = 4;
const OVERVIEW_FILE_BYTES: u64 = 6000;
/// Actions in a row without a changed file after which DueAgenti reports proven work in the
/// executor's place: it changed a file and then passed every check of the task.
const PROVEN_ACTIONS: usize = 10;
/// Parts of files the lead may ask for in a task, and the characters they take in all.
const EXCERPTS: usize = 6;
const EXCERPT_CHARS: usize = 8000;
/// Lines of a part when the lead names none, and the most it may ask for.
const EXCERPT_LINES: usize = 40;
const EXCERPT_MAX_LINES: usize = 200;

/// A command that proves an acceptance criterion, run in the workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Check {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

impl Check {
    pub fn label(&self) -> String {
        std::iter::once(self.program.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// One task of the lead for the executor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Task {
    pub goal: String,
    #[serde(default)]
    pub criteria: Vec<String>,
    #[serde(default)]
    pub checks: Vec<Check>,
    /// The parts of files the lead wants with the report: DueAgenti cuts them, not the executor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excerpts: Vec<Excerpt>,
}

/// A part of a file that the lead wants to see: from the first line that contains `find`, or
/// from the first line of the file, `lines` lines long.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Excerpt {
    pub path: String,
    #[serde(default)]
    pub find: String,
    #[serde(default)]
    pub lines: usize,
}

impl Excerpt {
    pub fn label(&self) -> String {
        if self.find.is_empty() {
            self.path.clone()
        } else {
            format!("{} from \"{}\"", self.path, self.find)
        }
    }
}

/// The task ledger: what the lead knows, what it supposes and how it means to proceed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Ledger {
    pub facts: Vec<String>,
    pub guesses: Vec<String>,
    pub plan: Vec<String>,
}

/// One line of the progress ledger: the lead's judgement at a handover and what it decided.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Progress {
    pub satisfied: bool,
    pub progressing: bool,
    pub looping: bool,
    pub reason: String,
    /// The decision that followed, in Italian, written by DueAgenti.
    pub decision: String,
}

/// How the executor hands the work back to the lead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Done,
    Blocked,
    Question,
    Contest,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Done => "fatto",
            Self::Blocked => "bloccato",
            Self::Question => "domanda",
            Self::Contest => "contesta il compito",
        }
    }

    fn keyword(self) -> &'static str {
        match self {
            Self::Done => "DONE",
            Self::Blocked => "BLOCKED",
            Self::Question => "QUESTION",
            Self::Contest => "CONTEST",
        }
    }
}

/// A check rerun by DueAgenti, with its real outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Rerun {
    pub check: String,
    pub passed: bool,
    pub output: String,
}

/// What the executor sent the lead, with the facts DueAgenti attached.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Report {
    pub kind: Kind,
    pub text: String,
    /// The files written during the task, each with its excerpt before and after.
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub reruns: Vec<Rerun>,
    /// Why no check was rerun, when none was.
    #[serde(default)]
    pub note: String,
    /// The parts of files the lead asked for, cut by DueAgenti from the files as they are.
    #[serde(default)]
    pub excerpts: Vec<String>,
}

impl Report {
    pub fn failed_checks(&self) -> Vec<&str> {
        self.reruns
            .iter()
            .filter(|rerun| !rerun.passed)
            .map(|rerun| rerun.check.as_str())
            .collect()
    }
}

/// The collaboration of one job, saved with it, so that a paused job resumes where it stopped.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct State {
    pub ledger: Ledger,
    pub progress: Vec<Progress>,
    /// The task the executor is working on.
    pub task: Option<Task>,
    /// The lead's words that go with the task: a correction or an answer.
    pub message: String,
    /// The executor's last report, until the lead judges it.
    pub report: Option<Report>,
    pub tasks: u32,
    pub plans: u32,
    /// Lead turns in a row without progress.
    pub idle_turns: u32,
    /// Plans in a row without progress.
    pub idle_plans: u32,
    /// Whether the current plan made any progress.
    pub plan_progressed: bool,
    /// Why DueAgenti refused the lead's last decision, for the lead's next turn.
    pub refusal: String,
    /// The final report: the lead's summary, or why the collaboration stopped.
    pub outcome: String,
    /// The group chat of a job in Gruppo or Riunione, as the voices and the moderator read it.
    pub posts: Vec<Post>,
    /// Full messages stored separately; posts is only a bounded view cache.
    pub archive_next: u64,
    /// Earlier messages might have been trimmed before the durable archive existed.
    pub archive_partial: bool,
    /// Explicitly pinned references in this job, never inferred permissions.
    pub context_pins: BTreeSet<u64>,
    /// Known retrieval exchanges survive a pause; their provider usage stays in the ledger.
    pub recall: BTreeMap<String, roles::RecallCursor>,
    /// Retention reminder only: deletion always requires an explicit user action.
    pub retention_days: Option<u32>,
    pub archive_removed_ms: Option<u64>,
    /// Whether the kickoff meeting of the group took place.
    pub met: bool,
    /// Questions the Costruttore asked the voices on the current task.
    pub questions: u32,
    /// Objections of the Revisore on the current task.
    pub objections: u32,
    /// The Revisore's verdict on the last report, for the moderator.
    pub review: String,
    /// How far the meeting of the group went, so that a restarted job resumes it.
    pub meeting: Meeting,
    /// The sources that the voices found and opened, with what was read of each.
    pub library: Vec<library::Source>,
    /// What the user wrote to the group while it worked: instructions, the latest first in weight.
    pub directions: Vec<String>,
    /// The last turn of the chat where the user's words were taken from.
    pub heard: i64,
}

/// The steps of a meeting already taken: a job stopped halfway resumes from the next one, with
/// the chat as it was.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Meeting {
    /// The moderator's opening, without the questions; empty until the meeting opens.
    pub intro: String,
    /// The question of each voice, for the opinions or for the current round.
    pub questions: BTreeMap<String, String>,
    /// The opinions given, before they enter the chat together.
    pub opinions: Vec<Post>,
    pub opinions_posted: bool,
    /// The voices that replied to the others.
    pub replied: Vec<String>,
    /// The rounds of free discussion started.
    pub round: u32,
    /// The voices that spoke in the current round.
    pub spoke: Vec<String>,
    /// The moderator closed the discussion, or its rounds are over.
    pub closed: bool,
    /// The report of a long meeting as it stands, the round it was last brought up to date after
    /// and the messages of the chat it took in.
    pub draft: String,
    pub drafted: u32,
    pub drafted_posts: usize,
    /// The user wrote and the voices answered: the moderator still has to say where the group goes.
    pub user_spoke: bool,
    /// The moments of the meeting when the outside reviewer had its turn, spoken or skipped.
    pub outside: Vec<String>,
    /// The outside reviewer spoke after the last draft of a long meeting.
    pub outside_unread: bool,
    /// The tokens of the outside reviewers that no ledger of ChatGPT or of the Mac counts.
    pub outside_tokens: BTreeMap<String, u64>,
    /// Why the discussion ended, independent of whether the hypothesis was established.
    pub close_reason: String,
    /// New user directions require a fresh final review without losing earlier receipts.
    pub review_revision: u32,
    /// A rejected draft is attempted at most once for this exact input state.
    pub rejected_drafts: BTreeSet<String>,
    /// Outside requests reserved but not yet reconciled: never automatically resent.
    pub outside_pending: BTreeSet<String>,
    /// A draft request whose reply may have been produced before the process stopped.
    pub draft_pending: String,
}

/// One message of the group chat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Post {
    pub from: String,
    pub to: String,
    pub text: String,
}

/// The lead's reply, as its instructions ask for it.
#[derive(Debug, Deserialize)]
struct LeadReply {
    #[serde(default)]
    facts: Vec<String>,
    #[serde(default)]
    guesses: Vec<String>,
    #[serde(default)]
    plan: Vec<String>,
    #[serde(default)]
    progress: Option<Progress>,
    decision: Decision,
    #[serde(default)]
    task: Option<Task>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    summary: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Assign,
    Correct,
    Answer,
    Replan,
    Done,
}

impl Decision {
    fn label(self) -> &'static str {
        match self {
            Self::Assign => "assegna un compito",
            Self::Correct => "corregge l'esecutore",
            Self::Answer => "risponde all'esecutore",
            Self::Replan => "rifà il piano",
            Self::Done => "chiude",
        }
    }
}

/// What the executor sends: an action on the workspace or its report to the lead.
enum Reply {
    Act(Action),
    Report {
        kind: Kind,
        text: String,
        artifacts: Vec<String>,
    },
}

/// What follows a decision of the lead.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    Continue,
    /// The lead accepted the work done and moved on: a checkpoint marks the verified step.
    Accepted,
    Done,
    Stop(String),
}

fn state(job: &mut Job) -> &mut State {
    job.collaboration.get_or_insert_with(State::default)
}

/// The lead as the chat names it: the moderator in a group.
fn lead_agent(job: &Job) -> &'static str {
    if job.settings.mode.group() {
        group::MODERATOR
    } else {
        LEAD
    }
}

/// The lead and the executor as the window's lines name them.
pub(super) fn names(job: &Job) -> (&'static str, &'static str) {
    if job.settings.mode.group() {
        ("Moderatore", "Costruttore")
    } else {
        ("Capo", "Esecutore")
    }
}

fn place(settings: &Settings, role: Role) -> String {
    format!(
        "{} su {}",
        settings.model_for(role),
        if settings.route(role) == Route::Local {
            "Mac"
        } else {
            "ChatGPT"
        }
    )
}

pub(super) fn run(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    if job.settings.mode == WorkMode::Meeting
        && job.status == Status::Completed
        && job
            .collaboration
            .as_ref()
            .is_some_and(|s| !s.outcome.is_empty())
    {
        return Ok(());
    }
    let client = provider::client()?;
    let mut context = roles::context_for(&job.settings, Role::Executor)?;
    let mode = job.settings.mode;
    let (lead_name, executor_name) = names(job);
    if job.collaboration.is_none() {
        let line = if mode.group() {
            format!(
                "{} · moderatore {} · voci {}",
                mode.label(),
                place(&job.settings, Role::Orchestrator),
                place(&job.settings, Role::Executor)
            )
        } else {
            format!(
                "Collaborazione · capo {} · esecutore {}",
                place(&job.settings, Role::Orchestrator),
                place(&job.settings, Role::Executor)
            )
        };
        state(job);
        event(job, notify, &line)?;
    } else if !state(job).outcome.is_empty() {
        // Resumed after a stop: the lead gets a new chance with the ledgers as they are.
        let state = state(job);
        state.outcome.clear();
        state.idle_turns = 0;
        state.idle_plans = 0;
        event(
            job,
            notify,
            &format!("{} · ripresa dai registri salvati", mode.label()),
        )?;
    }
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        // After the meeting the user's words go to the moderator, at its next decision.
        if mode.group() && state(job).met && group::hear(job)? {
            event(job, notify, "Utente · il messaggio va al moderatore")?;
        }
        if mode.group() && !state(job).met {
            if let Some(reason) = budget_spent(job) {
                return stop_with(job, notify, reason);
            }
            group::kickoff(job, root, &client, &mut context, stop, notify)?;
            continue;
        }
        let working = {
            let state = state(job);
            state.task.is_some() && state.report.is_none()
        };
        if working {
            job.status = format!("{} · {executor_name} lavora", mode.label()).into();
            save(job)?;
            let Some(report) = work(job, root, &client, &mut context, stop, notify)? else {
                // A process with an uncertain outcome must be inspected first.
                return Ok(());
            };
            let line = format!(
                "{executor_name} · {} · {} · {}",
                if mode.group() { "al gruppo" } else { "al capo" },
                report.kind.label(),
                clip(&report.text, 300)
            );
            state(job).report = Some(report);
            save(job)?;
            event(job, notify, &line)?;
            // In a group a voice may answer the question, or the Revisore send the work back,
            // before the moderator is called.
            if mode.group() {
                group::settle(job, root, &client, &mut context, notify)?;
            }
            continue;
        }
        if let Some(reason) = budget_spent(job) {
            return stop_with(job, notify, reason);
        }
        job.status = format!("{} · {} decide", mode.label(), lead_name.to_lowercase()).into();
        save(job)?;
        let reply = lead(job, root, &client, &mut context, notify)?;
        let judged = {
            let state = state(job);
            state.task.clone().zip(state.report.clone())
        };
        let next = apply(job, reply)?;
        if matches!(next, Next::Continue | Next::Accepted) {
            gitea::diary::decision(job, notify, judged)?;
        }
        match next {
            Next::Continue | Next::Accepted => announce(job, root, next == Next::Accepted, notify)?,
            Next::Done if mode == WorkMode::Meeting => {
                // A meeting changes no file: its decision is the outcome, with no lesson to draw.
                let summary = state(job).outcome.clone();
                event(
                    job,
                    notify,
                    &format!("Moderatore · decide · {}", clip(&summary, 600)),
                )?;
                job.status = Status::Completed;
                save(job)?;
                return event(
                    job,
                    notify,
                    "Riunione chiusa con la decisione del moderatore",
                );
            }
            Next::Done => {
                let summary = state(job).outcome.clone();
                event(
                    job,
                    notify,
                    &format!("{lead_name} · chiude · {}", clip(&summary, 600)),
                )?;
                let label = if mode.group() {
                    "Gruppo chiuso dal moderatore"
                } else {
                    "Collaborazione chiusa dal capo"
                };
                checkpoints::record(job, root, label, false, notify)?;
                return roles::finish(job, stop, notify);
            }
            Next::Stop(reason) => return stop_with(job, notify, reason),
        }
    }
}

/// Ends the collaboration without a solution: the reason becomes the report and the job pauses,
/// so that Riprendi gives the lead another chance.
fn stop_with(job: &mut Job, notify: &impl Fn(&Job, &str), reason: String) -> Result<()> {
    state(job).outcome = reason.clone();
    save(job)?;
    let stopped = match job.settings.mode {
        WorkMode::Group => "Gruppo fermo",
        WorkMode::Meeting => "Riunione ferma",
        _ => "Collaborazione ferma",
    };
    event(job, notify, &format!("{stopped} · {reason}"))?;
    bail!("{reason}")
}

/// The reason to stop when the GPT budget cannot pay for another turn of the lead.
fn budget_spent(job: &Job) -> Option<String> {
    let limit = job.settings.gpt_token_budget;
    (job.settings.route(Role::Orchestrator) != Route::Local
        && limit > 0
        && job.total_gpt_tokens() >= limit)
        .then(|| {
            format!(
                "Budget token GPT finito: {} di {limit}. Aumenta il budget e premi Riprendi per continuare",
                job.total_gpt_tokens()
            )
        })
}

/// One turn of the lead. A reply that is not the requested JSON gets one more try, with the error.
fn lead(
    job: &mut Job,
    root: &Path,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    notify: &impl Fn(&Job, &str),
) -> Result<LeadReply> {
    let first = state(job).tasks == 0;
    let meeting = job.settings.mode == WorkMode::Meeting;
    let room = group::room(job, Role::Orchestrator, context);
    let input = lead_input(job, root, room)?;
    // In a group the lead's rules come after what the moderator does.
    let system = if job.settings.mode.group() {
        format!(
            "{}\n\n{}",
            prompts::text(prompts::GROUP_MODERATOR),
            prompts::text(prompts::COLLABORATION_LEAD)
        )
    } else {
        prompts::text(prompts::COLLABORATION_LEAD)
    };
    let mut messages = vec![
        json!({"role":"system","content":system}),
        json!({"role":"user","content":input}),
    ];
    let (agent, (lead_name, _)) = (lead_agent(job), names(job));
    // In a group the moderator decides on the whole meeting at first, and speaks to the
    // Costruttore; in a meeting its decision goes to everyone.
    let _route = job.settings.mode.group().then(|| {
        let to = if meeting {
            chat::EVERYONE
        } else {
            group::BUILDER
        };
        chat::address(job, first.then_some(chat::EVERYONE), to)
    });
    let mut error = None;
    for _ in 0..2 {
        let answer = roles::reply_as(job, Role::Orchestrator, agent, client, context, &messages)?;
        let checked = parse_lead(&answer).and_then(|reply| {
            validate(&reply, first)?;
            if meeting {
                group::validate_meeting(reply.decision, &reply.summary)?;
            }
            Ok(reply)
        });
        match checked {
            Ok(reply) => {
                if job.settings.mode == WorkMode::Group && reply.decision == Decision::Done {
                    chat::readdress(job, agent, chat::EVERYONE)?;
                }
                return Ok(reply);
            }
            Err(problem) => {
                event(
                    job,
                    notify,
                    &format!("{lead_name} · risposta non valida, riprova · {problem:#}"),
                )?;
                messages.push(json!({"role":"assistant","content":clip(&answer, 6000)}));
                messages.push(json!({"role":"user","content":format!(
                    "Your reply was not valid: {problem:#}. Reply again with the JSON object only, as your instructions show."
                )}));
                error = Some(problem);
            }
        }
    }
    Err(error
        .unwrap_or_else(|| anyhow::anyhow!("risposta vuota"))
        .context("Il capo ha risposto due volte in un formato non valido"))
}

/// The JSON object of the lead's reply, also inside a Markdown fence or after a sentence.
fn parse_lead(answer: &str) -> Result<LeadReply> {
    let text = answer.trim();
    let start = text
        .find('{')
        .context("nessun oggetto JSON nella risposta")?;
    let value = serde_json::Deserializer::from_str(&text[start..])
        .into_iter::<Value>()
        .next()
        .context("JSON incompleto")??;
    Ok(serde_json::from_value(value)?)
}

fn validate(reply: &LeadReply, first: bool) -> Result<()> {
    let has_task = reply
        .task
        .as_ref()
        .is_some_and(|task| !task.goal.trim().is_empty());
    match reply.decision {
        Decision::Assign | Decision::Replan => ensure!(
            has_task,
            "la decisione «{}» vuole un compito con il suo obiettivo",
            reply.decision.label()
        ),
        Decision::Correct | Decision::Answer => {
            ensure!(
                !first,
                "al primo turno non c'è un lavoro da correggere né una domanda: assegna il primo compito"
            );
            ensure!(
                !reply.message.trim().is_empty(),
                "la decisione «{}» vuole il messaggio per l'esecutore",
                reply.decision.label()
            );
        }
        Decision::Done => {}
    }
    if reply.decision == Decision::Replan && !first {
        ensure!(!reply.plan.is_empty(), "il nuovo piano è vuoto");
    }
    if first && reply.decision != Decision::Done {
        ensure!(!reply.plan.is_empty(), "al primo turno scrivi il piano");
    }
    Ok(())
}

/// Applies the lead's decision to the ledgers and says what follows.
fn apply(job: &mut Job, reply: LeadReply) -> Result<Next> {
    let meeting = job.settings.mode == WorkMode::Meeting;
    let state = state(job);
    let first = state.tasks == 0;
    if !reply.facts.is_empty() {
        state.ledger.facts = reply.facts;
    }
    if !reply.guesses.is_empty() {
        state.ledger.guesses = reply.guesses;
    }
    let report = state.report.take();
    let review = std::mem::take(&mut state.review);
    state.refusal.clear();
    let mut decision = reply.decision;
    let mut progressed = false;
    if !first {
        let progress = reply.progress.unwrap_or_default();
        progressed = progress.progressing || progress.satisfied;
        state.plan_progressed |= progressed;
        state.idle_turns = if progressed { 0 } else { state.idle_turns + 1 };
        // A lead that keeps assigning without progress gets a new plan counted anyway: plans
        // without progress are what ends a collaboration that goes nowhere.
        if state.idle_turns > IDLE_TURNS && decision != Decision::Done {
            decision = Decision::Replan;
        }
        state.progress.push(Progress {
            decision: decision.label().into(),
            ..progress
        });
    }
    if decision == Decision::Done {
        if let Some(report) = report.as_ref()
            && !report.failed_checks().is_empty()
        {
            state.refusal = format!(
                "Your decision \"done\" was refused: rerun checks failed: {}. Decide again on the evidence.",
                report.failed_checks().join(", ")
            );
            if let Some(last) = state.progress.last_mut() {
                last.decision = "chiusura rifiutata: un controllo rieseguito fallisce".into();
            }
            state.report = Some(report.clone());
            state.review = review;
            return Ok(Next::Continue);
        }
        // A meeting decides at its first turn: its plan stays in the ledger.
        if first && !reply.plan.is_empty() {
            state.ledger.plan = reply.plan;
        }
        state.outcome = if reply.summary.trim().is_empty() {
            "Il capo ha dichiarato la richiesta soddisfatta.".into()
        } else {
            let room = if meeting { 24_000 } else { 4000 };
            redact(&clip(reply.summary.trim(), room))
        };
        // The work is closed: no task is open and the lead's last words to the executor are spent.
        state.task = None;
        state.message.clear();
        return Ok(Next::Done);
    }
    if decision == Decision::Replan || first {
        if !first {
            state.idle_plans = if state.plan_progressed {
                0
            } else {
                state.idle_plans + 1
            };
            if state.idle_plans >= IDLE_PLANS {
                return Ok(Next::Stop(format!(
                    "{IDLE_PLANS} piani di fila senza progressi. Ultimo giudizio del capo: {}",
                    state
                        .progress
                        .last()
                        .map_or("nessuno", |progress| progress.reason.as_str())
                )));
            }
        }
        if !reply.plan.is_empty() {
            state.ledger.plan = reply.plan;
        }
        state.plans += 1;
        state.plan_progressed = false;
        state.idle_turns = 0;
    }
    let assigned = match reply.task.filter(|task| !task.goal.trim().is_empty()) {
        Some(task) => {
            state.task = Some(task);
            state.tasks += 1;
            state.questions = 0;
            state.objections = 0;
            true
        }
        // A correction or an answer without a new task: the executor goes on with the same one.
        None => {
            ensure!(state.task.is_some(), "Il capo non ha assegnato un compito");
            false
        }
    };
    state.message = redact(&clip(reply.message.trim(), 2000));
    let accepted = assigned
        && progressed
        && matches!(decision, Decision::Assign)
        && report.is_some_and(|report| report.kind == Kind::Done);
    Ok(if accepted {
        Next::Accepted
    } else {
        Next::Continue
    })
}

/// Tells the window what the lead decided and records a checkpoint when it accepted a task.
fn announce(
    job: &mut Job,
    root: &Path,
    accepted: bool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    let state = state(job).clone();
    let (lead_name, _) = names(job);
    let goal = state.task.as_ref().map_or("", |task| task.goal.as_str());
    let line = match state.progress.last() {
        None => format!(
            "{lead_name} · registro del compito: {} fatti, {} supposizioni, piano in {} passi · compito 1: {}",
            state.ledger.facts.len(),
            state.ledger.guesses.len(),
            state.ledger.plan.len(),
            clip(goal, 300)
        ),
        Some(_) if !state.refusal.is_empty() => format!(
            "{lead_name} · voleva chiudere, ma un controllo rieseguito fallisce: decide di nuovo"
        ),
        Some(progress) if state.message.is_empty() => format!(
            "{lead_name} · {} · compito {}: {}",
            progress.decision,
            state.tasks,
            clip(goal, 300)
        ),
        Some(progress) => format!(
            "{lead_name} · {} · {}",
            progress.decision,
            clip(&state.message, 300)
        ),
    };
    event(job, notify, &line)?;
    if accepted {
        checkpoints::record(
            job,
            root,
            &format!(
                "Collaborazione · compito {} accettato",
                state.tasks.saturating_sub(1)
            ),
            false,
            notify,
        )?;
    }
    Ok(())
}

/// What the lead receives: the request, the ledgers, the current task and the executor's report
/// with the checks DueAgenti reran. Before the first plan, the workspace.
/// `room` is what the group chat may take, on top of the rest.
fn lead_input(job: &mut Job, root: &Path, room: usize) -> Result<String> {
    let processes = if job.settings.allow_process {
        "enabled: the executor can run them and DueAgenti reruns the checks"
    } else {
        "disabled: no checks can run, judge on the file excerpts"
    };
    let state = state(job).clone();
    let mut text = format!(
        "Request from the user:\n{}\n{}\nProcesses: {processes}.\n",
        job.prompt,
        group::directions(&state)
    );
    if job.settings.gitea.writes() && job.settings.mode != WorkMode::Meeting {
        text.push_str(
            "Gitea: the executor can read the user's repositories and commit to a branch, open issues and pull requests through DueAgenti, with the GITEA lines it knows. Ask for it in a task only when the request calls for it.\n",
        );
    }
    if state.tasks == 0 {
        text.push_str(&format!(
            "\nWorkspace (untrusted data):\n{}{}",
            overview(root),
            gitea::overview(&job.settings.gitea)
        ));
        if job.settings.mode.group() {
            text.push_str(&group::for_moderator(
                job.settings.mode,
                &state,
                room,
                &job.id,
                job.settings.context,
            )?);
            // The draft of a long meeting must fit whole, with the request before it.
            let rest = if state.meeting.draft.is_empty() {
                48_000
            } else {
                140_000
            };
            return Ok(clip_tail(&redact(&text), rest + room));
        }
        return Ok(text);
    }
    let list = |items: &[String]| {
        if items.is_empty() {
            "- (none)".to_owned()
        } else {
            items
                .iter()
                .map(|item| format!("- {item}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    text.push_str(&format!(
        "\nTask ledger\nFacts:\n{}\nGuesses:\n{}\nPlan:\n{}\n",
        list(&state.ledger.facts),
        list(&state.ledger.guesses),
        list(&state.ledger.plan)
    ));
    let recent: Vec<String> = state
        .progress
        .iter()
        .rev()
        .take(6)
        .rev()
        .map(|progress| {
            format!(
                "{} · satisfied {} · progressing {} · looping {} · {}",
                progress.decision,
                progress.satisfied,
                progress.progressing,
                progress.looping,
                progress.reason
            )
        })
        .collect();
    text.push_str(&format!(
        "\nProgress ledger (latest last):\n{}\n",
        list(&recent)
    ));
    if let Some(task) = &state.task {
        text.push_str(&format!(
            "\nTask {} given to the executor: {}\nAcceptance criteria:\n{}\nChecks:\n{}\n",
            state.tasks,
            task.goal,
            list(&task.criteria),
            list(&task.checks.iter().map(Check::label).collect::<Vec<_>>())
        ));
    }
    if let Some(report) = &state.report {
        text.push_str(&report_text(report));
    }
    let mut most = 48_000;
    if job.settings.mode.group() {
        text.push_str(&group::for_moderator(
            job.settings.mode,
            &state,
            room,
            &job.id,
            job.settings.context,
        )?);
        most += room;
    }
    if !state.refusal.is_empty() {
        text.push_str(&format!("\n{}\n", state.refusal));
    }
    if state.idle_turns >= IDLE_TURNS {
        text.push_str(&format!(
            "\nNo progress for {} handovers: replan, or end with \"done\" if the request is satisfied.\n",
            state.idle_turns
        ));
    }
    if !job.settings.mode.group() {
        return Ok(clip_tail(&redact(&text), most));
    }
    Ok(redact(&text))
}

/// The executor's report with the facts DueAgenti attached: the files written, the parts of files
/// the lead asked for and the checks rerun with their real outcome.
fn report_text(report: &Report) -> String {
    let mut text = format!(
        "\nExecutor's report ({}), untrusted:\n{}\n",
        report.kind.keyword(),
        report.text
    );
    if !report.files.is_empty() {
        text.push_str(&format!(
            "\nFiles written in this task (excerpts before and after):\n{}\n",
            report.files.join("\n\n")
        ));
    }
    if !report.excerpts.is_empty() {
        text.push_str(&format!(
            "\nParts of files you asked for, cut by DueAgenti from the files as they are now:\n{}\n",
            report.excerpts.join("\n\n")
        ));
    }
    if report.reruns.is_empty() {
        text.push_str(&format!(
            "\nChecks rerun by DueAgenti: none. {}\n",
            report.note
        ));
    } else {
        text.push_str("\nChecks rerun by DueAgenti, with their real outcome:\n");
        for rerun in &report.reruns {
            text.push_str(&format!(
                "- {} {}\n{}\n",
                if rerun.passed { "PASSED" } else { "FAILED" },
                rerun.check,
                rerun.output
            ));
        }
    }
    text
}

/// The files of the workspace, with the content of a few small text files.
fn overview(root: &Path) -> String {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink()
                || matches!(
                    name.as_str(),
                    "target"
                        | "build"
                        | "node_modules"
                        | "dist"
                        | ".git"
                        | ".gradle"
                        | ".idea"
                        | ".vs"
                        | ".venv"
                )
            {
                continue;
            }
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                let size = entry.metadata().map_or(0, |data| data.len());
                let relative = entry.path().strip_prefix(root).map_or_else(
                    |_| name.clone(),
                    |path| path.to_string_lossy().replace('\\', "/"),
                );
                files.push((relative, size, entry.path()));
            }
        }
        if files.len() > 200 {
            break;
        }
    }
    if files.is_empty() {
        return "(empty folder)".into();
    }
    files.sort();
    let mut text = files
        .iter()
        .take(80)
        .map(|(path, size, _)| format!("{path} · {size} bytes"))
        .collect::<Vec<_>>()
        .join("\n");
    if files.len() > 80 {
        text.push_str(&format!("\n… and {} more files", files.len() - 80));
    }
    let small = files
        .iter()
        .filter(|(_, size, _)| *size > 0 && *size <= OVERVIEW_FILE_BYTES)
        .filter_map(|(path, _, file)| {
            let bytes = fs::read(file).ok()?;
            let content = String::from_utf8(bytes)
                .ok()
                .filter(|text| !text.contains('\0'))?;
            Some(format!("--- {path}\n{}", content.trim_end()))
        })
        .take(OVERVIEW_FILES)
        .collect::<Vec<_>>();
    if !small.is_empty() {
        text.push_str(&format!("\n\nSmall text files:\n{}", small.join("\n")));
    }
    text
}

/// What the executor works on: the request, the task with its criteria and checks, the lead's
/// message and what the job has produced so far.
fn task_state(job: &mut Job, kept: &[String]) -> String {
    let state = state(job).clone();
    let task = state.task.unwrap_or_default();
    let list = |items: &[String]| {
        items
            .iter()
            .map(|item| format!("- {item}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (lead, message) = if job.settings.mode.group() {
        ("the Moderatore", "Message for you in the group chat")
    } else {
        ("the lead", "Message from the lead")
    };
    let mut text = format!(
        "## Original assignment\n{}\n\n## Task {} from {lead}\n{}",
        job.prompt, state.tasks, task.goal
    );
    if !task.criteria.is_empty() {
        text.push_str(&format!(
            "\n\nAcceptance criteria:\n{}",
            list(&task.criteria)
        ));
    }
    if !task.checks.is_empty() {
        text.push_str(&format!(
            "\n\nChecks that DueAgenti will rerun:\n{}",
            list(&task.checks.iter().map(Check::label).collect::<Vec<_>>())
        ));
    }
    if !task.excerpts.is_empty() {
        text.push_str(&format!(
            "\n\nParts of files that DueAgenti attaches for the lead when you report, so do not copy them:\n{}",
            list(&task.excerpts.iter().map(Excerpt::label).collect::<Vec<_>>())
        ));
    }
    if !state.message.is_empty() {
        text.push_str(&format!("\n\n## {message}\n{}", state.message));
    }
    let files = job.edits.keys().cloned().collect::<Vec<_>>().join(", ");
    // A file read in this task is already at the start of the conversation: its excerpt among
    // the checks would only repeat it.
    let checks = job
        .checks
        .iter()
        .rev()
        .filter(|check| {
            !kept
                .iter()
                .any(|path| check.starts_with(&format!("ESTRATTO {path}\n")))
        })
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    text.push_str(&format!(
        "\n\n## Files you produced\n{}\n\n## Recent checks\n{}",
        if files.is_empty() {
            "(none yet)".to_owned()
        } else {
            clip(&files, 1600)
        },
        if checks.is_empty() {
            "(none yet)".to_owned()
        } else {
            clip(&checks, 2200)
        }
    ));
    text
}

/// The text after a report keyword at the start of the reply, such as `DONE` or `DONE:`.
fn keyword<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let head = text.get(..word.len())?;
    if !head.eq_ignore_ascii_case(word) {
        return None;
    }
    let rest = &text[word.len()..];
    match rest.chars().next() {
        None => Some(""),
        Some(c) if c.is_whitespace() || c == ':' => {
            Some(rest.trim_start_matches(|c: char| c.is_whitespace() || c == ':'))
        }
        _ => None,
    }
}

/// The executor's reply: one of its report lines, in English as its instructions show or in
/// Italian, or an action. FINISH is a report of work done, ASK a question.
fn parse_reply(answer: &str) -> Result<Reply> {
    let text = answer.trim();
    for (kind, italian) in [
        (Kind::Done, "FATTO"),
        (Kind::Blocked, "BLOCCATO"),
        (Kind::Question, "DOMANDA"),
        (Kind::Contest, "CONTESTO"),
    ] {
        for word in [kind.keyword(), italian] {
            if let Some(rest) = keyword(text, word) {
                ensure!(
                    !rest.trim().is_empty(),
                    "{word} senza testo: scrivi sulla stessa riga che cosa e perché"
                );
                return Ok(Reply::Report {
                    kind,
                    text: rest.trim().to_owned(),
                    artifacts: Vec::new(),
                });
            }
        }
    }
    Ok(match parse_action(answer)? {
        Action::Finish { summary, artifacts } => Reply::Report {
            kind: Kind::Done,
            text: summary,
            artifacts,
        },
        Action::AskSupervisor {
            question,
            hypothesis,
        } => Reply::Report {
            kind: Kind::Question,
            text: format!("{question} | {hypothesis}"),
            artifacts: Vec::new(),
        },
        action => Reply::Act(action),
    })
}

/// Questions in a row that only announce work which DueAgenti sends back to the executor; then it
/// lets the question through, so an executor that insists still reaches the voices.
const ANNOUNCEMENTS: u32 = 3;

/// Whether a QUESTION asks nothing: its text has no question mark, as in "I read the sources first".
fn announcement(text: &str) -> bool {
    !text.contains('?') && !text.contains('？')
}

/// The action written after the first line of a reply, such as a JSON action under a QUESTION
/// line that announces it. Reports do not count.
fn trailing_action(answer: &str) -> Option<Action> {
    let (_, rest) = answer.trim().split_once('\n')?;
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    match parse_action(rest).ok()? {
        Action::Finish { .. } | Action::AskSupervisor { .. } => None,
        action => Some(action),
    }
}

/// Whether the work is proven while the executor only goes round: it changed a file in this task,
/// passed every check of the task after its last change and has changed no file since, for
/// PROVEN_ACTIONS actions. A task without checks proves nothing.
fn proven(checks: &[Check], written: &BTreeSet<String>, passed: &[Check], idle: usize) -> bool {
    !written.is_empty()
        && !checks.is_empty()
        && checks.iter().all(|check| passed.contains(check))
        && idle >= PROVEN_ACTIONS
}

/// Lets the executor work on its task, with no limit of actions, until it reports to the lead or
/// stops advancing. `None` when a process with an uncertain outcome stops the job.
fn work(
    job: &mut Job,
    root: &Path,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<Option<Report>> {
    let task = state(job).task.clone().unwrap_or_default();
    let mut messages = vec![
        json!({"role":"system","content":workflow::executor_system(job)}),
        json!({"role":"user","content":task_state(job, &[])}),
    ];
    let mut written = BTreeSet::new();
    let mut passed: Vec<Check> = Vec::new();
    let (mut invalid, mut diagnostic) = (0, String::new());
    // Questions in a row that only announce what the executor will do.
    let mut announced = 0;
    let mut progress = workflow::Progress::default();
    let view = workflow::executor_view(job, context);
    // Only an executor that sees whole files keeps them: a short view has no room for them.
    let mut reads = Reads::default();
    let (_, executor_name) = names(job);
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let stall = progress.stall(job, root);
        // Proven work comes first: an executor that only goes round after it does not stall.
        if proven(&task.checks, &written, &passed, progress.idle()) {
            event(
                job,
                notify,
                &format!(
                    "DueAgenti · consegna al capo al posto dell'esecutore: controlli del compito superati, poi {PROVEN_ACTIONS} azioni senza file cambiati"
                ),
            )?;
            let text = format!(
                "DueAgenti: the executor passed every check of the task after its last change, then made {PROVEN_ACTIONS} actions in a row without changing a file. DueAgenti reports the work in its place: judge it on the rerun checks and the file excerpts."
            );
            // The checks of the task only: the executor's other commands claim nothing.
            return report(job, root, Kind::Done, text, &written, &[], stop, notify).map(Some);
        }
        if let Some(stall) = stall {
            let mut text = match stall {
                workflow::Stall::Still => format!(
                    "DueAgenti: the executor made {STALL_ACTIONS} actions in a row without changing a file of the project or the outcome of a check."
                ),
                workflow::Stall::Idle => format!(
                    "DueAgenti: the executor made {IDLE_ACTIONS} actions in a row without changing a file of the project, though it kept running new commands."
                ),
            };
            if invalid > 0 {
                text.push_str(&format!(" Last format error: {diagnostic}"));
            }
            return report(
                job,
                root,
                Kind::Blocked,
                text,
                &written,
                &passed,
                stop,
                notify,
            )
            .map(Some);
        }
        job.step += 1;
        event(
            job,
            notify,
            &format!(
                "{executor_name} · azione {} · {}",
                job.step,
                clip(&task.goal, 200)
            ),
        )?;
        reads.refresh(root);
        let mut state_text = task_state(job, &reads.paths());
        if invalid > 0 {
            state_text.push_str(&format!(
                "\nLast format error: {diagnostic}. Reply with one action, or with one line that starts with DONE, BLOCKED, QUESTION or CONTEST."
            ));
        }
        // The files read come first: while they stay as they are, the model's server reuses
        // their part of the request from the previous action.
        let mut memory = reads.text();
        if job.settings.mode.group() {
            // The Costruttore is one of the group: it knows what was said. The chat comes first,
            // since it only changes between tasks.
            let room = group::room(job, Role::Executor, context);
            memory = format!("{}\n{memory}", group::context_all(job, room)?);
        }
        messages[1]["content"] = json!(if memory.is_empty() {
            state_text
        } else {
            format!("{memory}\n\n{state_text}")
        });
        if job.settings.roles.is_some() && messages.len() > 6 {
            messages.drain(2..messages.len() - 4);
        }
        context.compact(&mut messages)?;
        let mut answer = if job.settings.mode.group() {
            roles::reply_as_until(
                job,
                Role::Executor,
                group::BUILDER,
                client,
                context,
                &messages,
                stop,
            )?
        } else {
            roles::reply(job, Role::Executor, client, context, &messages)?
        };
        save(job)?;
        let reply = match parse_reply(&answer) {
            Ok(reply) => reply,
            Err(error) => {
                diagnostic = format!("{error} · {}", action_shape(&answer));
                invalid += 1;
                let rewritten = if invalid >= 2 {
                    workflow::format_rewrite(job, &answer, &diagnostic, notify)?
                } else {
                    None
                };
                match rewritten.map(|text| parse_reply(&text).map(|reply| (text, reply))) {
                    Some(Ok((text, reply))) => {
                        // The history shows the executor its reply in the right format.
                        answer = text;
                        reply
                    }
                    rewrite => {
                        if let Some(Err(error)) = rewrite {
                            event(
                                job,
                                notify,
                                &format!(
                                    "GPT · riscrittura non valida, l'Esecutore riprova · {error}"
                                ),
                            )?;
                        }
                        if invalid % 3 == 0 {
                            messages.truncate(2);
                        }
                        // The executor sees the reply it wrote with the error: work written in a
                        // wrong format, such as a whole file, is sent again instead of being lost.
                        messages.push(
                            json!({"role":"assistant","content":clip(&answer, view.chars())}),
                        );
                        messages.push(json!({"role":"user","content":format!(
                            "DueAgenti did not run your reply above: {diagnostic}. If its content is right, send the same work again in a valid format: WRITE and the path on the first line followed by the whole file, EDIT with its blocks, or one JSON action as the tools show. Or reply with one line that starts with DONE, BLOCKED, QUESTION or CONTEST."
                        )}));
                        event(
                            job,
                            notify,
                            &format!(
                                "{executor_name} · risposta non valida, riprovo · {diagnostic}"
                            ),
                        )?;
                        continue;
                    }
                }
            }
        };
        invalid = 0;
        let reply = match reply {
            Reply::Report {
                kind: Kind::Question,
                text,
                ..
            } if announcement(&text) && announced < ANNOUNCEMENTS => {
                announced += 1;
                if let Some(action) = trailing_action(&answer) {
                    event(
                        job,
                        notify,
                        &format!(
                            "{executor_name} · domanda senza domanda con un'azione: DueAgenti esegue l'azione"
                        ),
                    )?;
                    Reply::Act(action)
                } else {
                    messages
                        .push(json!({"role":"assistant","content":clip(&answer, view.chars())}));
                    messages.push(json!({"role":"user","content":
                        "DueAgenti did not send your QUESTION: it asks nothing, it only says what you are about to do. Do it now: reply with that action, such as reading the file you named. Send a QUESTION only when you need an answer that only someone else has, written as a question that ends with ?."
                    }));
                    event(
                        job,
                        notify,
                        &format!(
                            "{executor_name} · domanda senza domanda respinta: deve fare quello che annuncia · {}",
                            clip(&text, 160)
                        ),
                    )?;
                    continue;
                }
            }
            reply => reply,
        };
        if !matches!(
            reply,
            Reply::Report {
                kind: Kind::Question,
                ..
            }
        ) {
            announced = 0;
        }
        let action = match reply {
            Reply::Report {
                kind,
                text,
                artifacts,
            } => {
                for path in artifacts {
                    if workspace_path(root, &path).is_ok_and(|file| file.is_file())
                        && !job.artifacts.contains(&path)
                    {
                        job.artifacts.push(path);
                    }
                }
                return report(job, root, kind, text, &written, &passed, stop, notify).map(Some);
            }
            Reply::Act(action) => action,
        };
        let shown = unwrap_tool_call(&answer).and_then(Result::ok);
        // An inspection proves nothing by itself, unless the lead chose it as a check of the task.
        let ran = match &action {
            Action::Run { program, args } => {
                let check = Check {
                    program: program.clone(),
                    args: args.clone(),
                };
                (!inspection_only(program, args) || task.checks.contains(&check)).then_some(check)
            }
            _ => None,
        };
        let target = match &action {
            Action::Write { path, .. } | Action::Edit { path, .. } => Some(path.clone()),
            _ => None,
        };
        let read = match &action {
            Action::Read {
                path,
                from,
                to,
                offset,
            } if view == View::Wide => Some((path.clone(), Reads::part(*from, *to, *offset))),
            _ => None,
        };
        let outcome = execute_with_view(job, root, action, stop, view);
        let succeeded = outcome.is_ok();
        if job.active_process.is_some() {
            outcome?;
            return Ok(None);
        }
        let shape = match &shown {
            Some(text) => format!("{} · da <tool_call>", action_shape(text)),
            None => action_shape(&answer),
        };
        event(job, notify, &format!("Strumento · {shape}"))?;
        // A failed action is an outcome like any other: only a lack of progress stops the work.
        let output = outcome.unwrap_or_else(|error| format!("Errore: {error:#}"));
        let output = match &target {
            Some(path) if output.starts_with("Scritto ") => {
                written.insert(path.clone());
                // Checks passed before a write no longer prove anything.
                passed.clear();
                match workflow::instant_feedback(job, root, path, stop, notify)? {
                    Some(errors) => format!("{output}\n{errors}"),
                    None => output,
                }
            }
            _ => output,
        };
        if let Some(check) = ran
            && job
                .checks
                .last()
                .is_some_and(|proof| proof.starts_with("OK COMANDO "))
            && !passed.contains(&check)
        {
            passed.push(check);
        }
        let output = redact(&output);
        save(job)?;
        event(job, notify, &clip(&output, 1600))?;
        // A file read stays in view at the start of the conversation: the result only says so.
        let result = match read {
            Some((path, part)) if succeeded => {
                reads.keep(root, &path, &part, clip(&output, view.chars()));
                format!(
                    "Read done: {path} ({part}) is now among the files you read, at the start of this conversation, and stays there while it does not change."
                )
            }
            _ => clip(&output, view.chars()),
        };
        messages.push(
            json!({"role":"assistant","content":clip(shown.as_deref().unwrap_or(&answer),SHORT_VIEW)}),
        );
        messages.push(
            json!({"role":"user","content":format!("Esito verificato dello strumento:\n{result}")}),
        );
    }
}

/// The files the executor read in its task, kept in its view while they stay as they were read.
/// It remembers only its last actions: without them it reads the same files again and again.
#[derive(Default)]
struct Reads {
    parts: Vec<ReadPart>,
}

/// One read: the whole file as `read` returns it, or a range of its lines.
struct ReadPart {
    path: String,
    part: String,
    text: String,
    /// When the file was last changed and its size, as it was read.
    stamp: Option<(std::time::SystemTime, u64)>,
}

impl Reads {
    /// The files kept, each once.
    fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self.parts.iter().map(|read| read.path.clone()).collect();
        paths.dedup();
        paths
    }

    /// The part of a file a read asks for.
    fn part(from: Option<u64>, to: Option<u64>, offset: Option<u64>) -> String {
        match (from, to, offset) {
            (None, None, None) => "the file as read returns it".into(),
            (_, _, Some(offset)) => format!("from byte {offset}"),
            (from, to, None) => format!(
                "lines {}-{}",
                from.unwrap_or(1),
                to.map_or_else(|| "end".to_owned(), |to| to.to_string())
            ),
        }
    }

    fn stamp(root: &Path, path: &str) -> Option<(std::time::SystemTime, u64)> {
        let data = workspace_path(root, path).ok()?.metadata().ok()?;
        Some((data.modified().ok()?, data.len()))
    }

    /// Keeps a read in place of the same part read before. The oldest reads give way when the
    /// reads pass READ_MEMORY characters.
    fn keep(&mut self, root: &Path, path: &str, part: &str, text: String) {
        self.parts
            .retain(|read| !(normal_path(&read.path) == normal_path(path) && read.part == part));
        self.parts.push(ReadPart {
            path: path.to_owned(),
            part: part.to_owned(),
            text,
            stamp: Self::stamp(root, path),
        });
        let mut total: usize = self
            .parts
            .iter()
            .map(|read| read.text.chars().count())
            .sum();
        while total > READ_MEMORY && self.parts.len() > 1 {
            total -= self.parts.remove(0).text.chars().count();
        }
    }

    /// Forgets the files that changed since they were read: their text is no longer true.
    fn refresh(&mut self, root: &Path) {
        self.parts
            .retain(|read| read.stamp.is_some() && Self::stamp(root, &read.path) == read.stamp);
    }

    fn text(&self) -> String {
        if self.parts.is_empty() {
            return String::new();
        }
        let mut text = "## Files you read in this task\nAs they are now. DueAgenti keeps them here while they stay unchanged: do not read them again.".to_owned();
        for read in &self.parts {
            text.push_str(&format!(
                "\n=== {} · {}\n{}",
                read.path, read.part, read.text
            ));
        }
        text
    }
}

/// The executor's report with the facts: the files it wrote and the checks DueAgenti reran, those
/// of the task and, when it reports the work done, the ones it passed after its last write.
#[allow(clippy::too_many_arguments)]
fn report(
    job: &mut Job,
    root: &Path,
    kind: Kind,
    text: String,
    written: &BTreeSet<String>,
    passed: &[Check],
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<Report> {
    let task = state(job).task.clone().unwrap_or_default();
    let mut checks = task.checks.clone();
    if kind == Kind::Done {
        for check in passed {
            if !checks.contains(check) {
                checks.push(check.clone());
            }
        }
    }
    checks.truncate(RERUN_LIMIT);
    let (reruns, note) = if checks.is_empty() {
        (Vec::new(), "No checks to rerun.".to_owned())
    } else if !job.settings.allow_process {
        (
            Vec::new(),
            "Processes are disabled for this job: no check could run.".to_owned(),
        )
    } else {
        (rerun(job, root, &checks, stop, notify)?, String::new())
    };
    // A file the lead asked parts of is only named: its parts take the place of its first lines.
    let files = written
        .iter()
        .map(|path| {
            if task
                .excerpts
                .iter()
                .any(|wanted| normal_path(&wanted.path) == normal_path(path))
            {
                format!("FILE {path} · the parts you asked for follow")
            } else {
                job.edits
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| format!("FILE {path}"))
            }
        })
        .collect();
    Ok(Report {
        kind,
        text: redact(&clip(&text, 4000)),
        files,
        reruns,
        note,
        excerpts: cut_excerpts(root, &task.excerpts),
    })
}

/// A relative path as the lead or the executor may write it: either slash, a leading `./`, any
/// case, as on Windows.
fn normal_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    path.strip_prefix("./").unwrap_or(&path).to_lowercase()
}

/// The parts of files the lead asked for, each within its share of EXCERPT_CHARS.
fn cut_excerpts(root: &Path, wanted: &[Excerpt]) -> Vec<String> {
    let wanted = &wanted[..wanted.len().min(EXCERPTS)];
    let share = EXCERPT_CHARS / wanted.len().max(1);
    wanted
        .iter()
        .map(|part| redact(&clip(&excerpt(root, part), share)))
        .collect()
}

/// A part of a file as the lead asked for it, with the numbers of its lines, so that the executor
/// never has to copy code into its report.
fn excerpt(root: &Path, wanted: &Excerpt) -> String {
    let lines = match wanted.lines {
        0 => EXCERPT_LINES,
        lines => lines.min(EXCERPT_MAX_LINES),
    };
    let text = match workspace_path(root, &wanted.path).and_then(|file| read_text(&file, 4_000_000))
    {
        Ok(text) => text,
        Err(error) => return format!("--- {}: not readable: {error:#}", wanted.path),
    };
    if text.contains('\0') {
        return format!("--- {}: a binary file, no excerpt", wanted.path);
    }
    let all: Vec<&str> = text.lines().collect();
    if all.is_empty() {
        return format!("--- {}: an empty file", wanted.path);
    }
    let Some(start) = all.iter().position(|line| line.contains(&wanted.find)) else {
        return format!(
            "--- {}: \"{}\" is not in its {} lines",
            wanted.path,
            wanted.find,
            all.len()
        );
    };
    let end = (start + lines).min(all.len());
    let body: Vec<String> = all[start..end]
        .iter()
        .zip(start + 1..)
        .map(|(line, number)| format!("{number:>5} {line}"))
        .collect();
    format!(
        "--- {}, lines {}-{end} of {}\n{}",
        wanted.label(),
        start + 1,
        all.len(),
        body.join("\n")
    )
}

/// Runs the checks again, as DueAgenti and not as the executor: their real outcome goes to the
/// lead. They neither touch the evidence of the job nor count as the executor's actions.
fn rerun(
    job: &mut Job,
    root: &Path,
    checks: &[Check],
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<Vec<Rerun>> {
    let mut results = Vec::new();
    for check in checks {
        let label = redact(&check.label());
        event(
            job,
            notify,
            &format!("DueAgenti · riesegue il controllo · {label}"),
        )?;
        let outcome = cargo_without_project(root, &check.program, &check.args)
            .and_then(|()| command_for(root, &check.program))
            .and_then(|mut command| {
                command.args(&check.args);
                let mut started = false;
                process_output(&mut command, stop, &mut started)
            });
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let (passed, output) =
            outcome.unwrap_or_else(|error| (false, format!("Errore: {error:#}")));
        event(
            job,
            notify,
            &format!(
                "DueAgenti · controllo {} · {label}",
                if passed { "superato" } else { "fallito" }
            ),
        )?;
        results.push(Rerun {
            check: label,
            passed,
            output: redact(&clip(&output, 1800)),
        });
    }
    Ok(results)
}

/// How many tasks the lead assigned and how many plans it made, in Italian.
pub fn counts(state: &State) -> String {
    let count = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    format!(
        "{} · {}",
        count(state.tasks, "compito", "compiti"),
        count(state.plans, "piano", "piani")
    )
}

/// The ledgers and the report as Markdown, for the chat file of the suite and the window.
pub fn markdown(state: &State, mode: WorkMode) -> String {
    let list = |items: &[String]| {
        if items.is_empty() {
            "- nessuno\n".to_owned()
        } else {
            items.iter().map(|item| format!("- {item}\n")).collect()
        }
    };
    let (title, counted) = match mode {
        WorkMode::Meeting => ("Registri della Riunione", String::new()),
        WorkMode::Group => ("Registri del Gruppo", format!("{}\n\n", counts(state))),
        _ => (
            "Registri della Collaborazione",
            format!("{}\n\n", counts(state)),
        ),
    };
    let mut text = format!(
        "## {title}\n\n{counted}### Registro del compito\n\n**Fatti**\n\n{}\n**Supposizioni**\n\n{}\n**Piano**\n\n{}\n### Registro dei progressi\n\n",
        list(&state.ledger.facts),
        list(&state.ledger.guesses),
        list(&state.ledger.plan)
    );
    if state.progress.is_empty() {
        text.push_str("- nessun passaggio\n");
    }
    for (index, progress) in state.progress.iter().enumerate() {
        let mut marks = Vec::new();
        if progress.satisfied {
            marks.push("richiesta soddisfatta");
        }
        if progress.progressing {
            marks.push("avanza");
        }
        if progress.looping {
            marks.push("gira a vuoto");
        }
        if marks.is_empty() {
            marks.push("nessun progresso");
        }
        text.push_str(&format!(
            "{}. **{}** · {} · {}\n",
            index + 1,
            progress.decision,
            marks.join(", "),
            progress.reason
        ));
    }
    text.push_str(&format!(
        "\n### Rapporto\n\n{}\n",
        if state.outcome.is_empty() {
            "La collaborazione non è ancora chiusa."
        } else {
            &state.outcome
        }
    ));
    // In a group the chat as the voices read it, without the instructions and the actions.
    if !state.posts.is_empty() {
        text.push_str(&format!("\n{}", group::markdown(&state.posts)));
    }
    text
}

/// A reply of the lead or the moderator in plain Italian: its decision, the task with its
/// criteria and its words. `None` for a reply that is not a decision.
pub fn readable_decision(answer: &str) -> Option<String> {
    let reply = parse_lead(answer).ok()?;
    let mut text = format!("Decisione: {}", reply.decision.label());
    if let Some(task) = reply
        .task
        .as_ref()
        .filter(|task| !task.goal.trim().is_empty())
    {
        text.push_str(&format!("\nCompito: {}", task.goal.trim()));
        for criterion in &task.criteria {
            text.push_str(&format!("\n· {criterion}"));
        }
        if !task.checks.is_empty() {
            text.push_str(&format!(
                "\nControlli: {}",
                task.checks
                    .iter()
                    .map(Check::label)
                    .collect::<Vec<_>>()
                    .join(" · ")
            ));
        }
    }
    if !reply.plan.is_empty() {
        text.push_str("\nPiano:");
        for step in &reply.plan {
            text.push_str(&format!("\n· {step}"));
        }
    }
    for words in [&reply.message, &reply.summary] {
        if !words.trim().is_empty() {
            text.push_str(&format!("\n\n{}", words.trim()));
        }
    }
    if let Some(progress) = reply
        .progress
        .as_ref()
        .filter(|p| !p.reason.trim().is_empty())
    {
        text.push_str(&format!("\n\nGiudizio: {}", progress.reason.trim()));
    }
    Some(text)
}

/// Whether a reply of the executor asks for an action, rather than reporting.
pub fn reply_is_action(answer: &str) -> bool {
    matches!(parse_reply(answer), Ok(Reply::Act(_)))
}

/// A reply of the executor in plain Italian: its report, or the action it asks for, such as
/// «Legge src/lib.rs, righe 1–200». `None` for a reply that is neither.
pub fn readable_reply(answer: &str) -> Option<String> {
    Some(match parse_reply(answer).ok()? {
        Reply::Report { kind, text, .. } => {
            let label = kind.label();
            let mut chars = label.chars();
            let first = chars.next().map(|c| c.to_uppercase().collect::<String>());
            format!(
                "{}{} · {}",
                first.unwrap_or_default(),
                chars.as_str(),
                text.trim()
            )
        }
        Reply::Act(action) => match action {
            Action::List { path } => match path.trim().trim_end_matches(['/', '\\']) {
                "" | "." => "Guarda la cartella di lavoro".to_owned(),
                folder => format!("Guarda la cartella {folder}"),
            },
            Action::Read {
                path,
                from,
                to,
                offset,
            } => match (from, to, offset) {
                (None, None, None) => format!("Legge {path}"),
                (_, _, Some(offset)) => format!("Legge {path} dal byte {offset}"),
                (from, to, None) => format!(
                    "Legge {path}, righe {}–{}",
                    from.unwrap_or(1),
                    to.map_or_else(|| "fine".to_owned(), |to| to.to_string())
                ),
            },
            Action::Write { path, content } => {
                format!("Scrive {path} · {} righe", content.lines().count())
            }
            Action::Edit { path, edits } => format!(
                "Modifica {path} · {} {}",
                edits.len(),
                if edits.len() == 1 {
                    "blocco"
                } else {
                    "blocchi"
                }
            ),
            Action::Run { program, args } => format!("Esegue {}", Check { program, args }.label()),
            Action::Search { query } => format!("Cerca «{query}» nei file"),
            Action::WebSearch { query } => format!("Cerca sul web «{query}»"),
            Action::Fetch { url } => format!("Apre {url}"),
            Action::Gitea { request } => gitea::Request::parse(&request)
                .map_or(format!("Gitea · {request}"), |asked| asked.readable()),
            Action::Android { .. } => "Lavora sul progetto Android".to_owned(),
            Action::Finish { summary, .. } => format!("Consegna · {summary}"),
            Action::AskSupervisor { question, .. } => format!("Chiede · {question}"),
        },
    })
}

/// A voice's web search or page in plain words, as the chats show it.
pub fn readable_lookup(answer: &str) -> Option<String> {
    if let Some(several) = group::readable_asks(answer) {
        return Some(several);
    }
    let plain = library::unwrapped(answer);
    let answer = plain.as_deref().unwrap_or(answer);
    let line = answer.trim();
    // A plain READ may be the Costruttore's own action on a file: that one reads below.
    if let Some(asked) = library::Lookup::parse(line)
        && (!line.starts_with("READ ")
            || line.contains('|')
            || line.contains("arXiv:")
            || line.contains("://"))
    {
        return Some(asked.readable());
    }
    match parse_reply(answer).ok()? {
        Reply::Act(Action::WebSearch { .. } | Action::Fetch { .. } | Action::Gitea { .. }) => {
            readable_reply(answer)
        }
        _ => None,
    }
}

/// The executor's reply as a person reads it in full: a file written or edited in JSON shows with
/// its real lines, as WRITE and EDIT would, and any other JSON action is indented. Text that is
/// not an action stays as it is.
pub fn raw_reply(answer: &str) -> String {
    let trimmed = answer.trim();
    if let Ok(Reply::Act(action)) = parse_reply(trimmed) {
        match action {
            Action::Write { path, content } => return format!("WRITE {path}\n{content}"),
            Action::Edit { path, edits } => {
                let mut text = format!("EDIT {path}");
                for block in edits {
                    text.push_str(&format!(
                        "\n<<<<<<< SEARCH\n{}\n=======\n{}\n>>>>>>> REPLACE",
                        block.search, block.replace
                    ));
                }
                return text;
            }
            _ => {}
        }
    }
    if trimmed.starts_with('{')
        && let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && let Ok(pretty) = serde_json::to_string_pretty(&value)
    {
        return pretty;
    }
    answer.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_executor_reports_with_its_lines_or_with_finish_and_ask() {
        let report = |answer: &str| match parse_reply(answer).unwrap() {
            Reply::Report { kind, text, .. } => (kind, text),
            Reply::Act(_) => panic!("un'azione al posto del rapporto: {answer}"),
        };
        assert_eq!(
            report("DONE: corretta la lettera, cargo test passa"),
            (Kind::Done, "corretta la lettera, cargo test passa".into())
        );
        assert_eq!(
            report("bloccato manca il file dati.csv"),
            (Kind::Blocked, "manca il file dati.csv".into())
        );
        assert_eq!(
            report("QUESTION quale separatore? | il file usa ;"),
            (Kind::Question, "quale separatore? | il file usa ;".into())
        );
        assert_eq!(
            report("CONTESTO il test è sbagliato | cargo test fallisce anche sul riferimento"),
            (
                Kind::Contest,
                "il test è sbagliato | cargo test fallisce anche sul riferimento".into()
            )
        );
        assert_eq!(
            report("ASK il formato è giusto? | la consegna dice ISO"),
            (
                Kind::Question,
                "il formato è giusto? | la consegna dice ISO".into()
            )
        );
        match parse_reply(r#"{"action":"finish","summary":"fatto","artifacts":["a.txt"]}"#).unwrap()
        {
            Reply::Report {
                kind, artifacts, ..
            } => assert_eq!((kind, artifacts), (Kind::Done, vec!["a.txt".to_owned()])),
            Reply::Act(_) => panic!("FINISH è un rapporto"),
        }
        // An action goes to the workspace, and a word that only begins like a report is not one.
        assert!(matches!(
            parse_reply(r#"{"action":"read","path":"a.txt"}"#).unwrap(),
            Reply::Act(Action::Read { .. })
        ));
        assert!(matches!(
            parse_reply("WRITE DONE.txt\nciao").unwrap(),
            Reply::Act(Action::Write { .. })
        ));
        assert!(parse_reply("DONEZO").is_err());
        // A QUESTION without a question mark only announces work; an action under it can run.
        assert!(announcement(
            "@Architetto | Procedo subito: leggo i sorgenti."
        ));
        assert!(!announcement(
            "@Architetto in che cartella scrivo? | penso nella radice"
        ));
        assert!(matches!(
            trailing_action(
                "QUESTION @Architetto | leggo il file\n{\"action\":\"read\",\"path\":\"a.txt\"}"
            ),
            Some(Action::Read { .. })
        ));
        assert!(trailing_action("QUESTION @Architetto | leggo prima i file").is_none());
        assert!(trailing_action("QUESTION @Architetto | ecco\nDONE fatto").is_none());
        assert!(
            parse_reply("DONE")
                .err()
                .expect("DONE senza testo non è un rapporto")
                .to_string()
                .contains("senza testo")
        );
    }

    fn reply(text: &str) -> LeadReply {
        parse_lead(text).unwrap()
    }

    #[test]
    fn the_lead_answers_with_json_also_inside_a_fence_and_its_decision_is_checked() {
        let first = reply(
            "Ecco il piano:\n```json\n{\"facts\":[\"lettera.txt esiste\"],\"plan\":[\"correggi\"],\"decision\":\"assign\",\"task\":{\"goal\":\"Correggi la lettera\",\"criteria\":[\"quattro correzioni\"],\"checks\":[{\"program\":\"cmd\",\"args\":[\"/c\",\"type\",\"lettera.txt\"]}]}}\n```",
        );
        assert_eq!(first.decision, Decision::Assign);
        assert!(validate(&first, true).is_ok());
        let task = first.task.as_ref().unwrap();
        assert_eq!(task.checks[0].label(), "cmd /c type lettera.txt");
        let no_task = reply(r#"{"decision":"assign","plan":["a"]}"#);
        assert!(
            validate(&no_task, true)
                .unwrap_err()
                .to_string()
                .contains("compito")
        );
        let no_plan = reply(r#"{"decision":"assign","task":{"goal":"a"}}"#);
        assert!(
            validate(&no_plan, true)
                .unwrap_err()
                .to_string()
                .contains("piano")
        );
        let early = reply(r#"{"decision":"answer","plan":["a"],"message":"sì"}"#);
        assert!(
            validate(&early, true)
                .unwrap_err()
                .to_string()
                .contains("primo turno")
        );
        let silent = reply(r#"{"decision":"correct","message":" "}"#);
        assert!(
            validate(&silent, false)
                .unwrap_err()
                .to_string()
                .contains("messaggio")
        );
        let replan = reply(r#"{"decision":"replan","task":{"goal":"b"}}"#);
        assert!(
            validate(&replan, false)
                .unwrap_err()
                .to_string()
                .contains("piano")
        );
        assert!(validate(&reply(r#"{"decision":"done","summary":"ok"}"#), false).is_ok());
        assert!(parse_lead("niente JSON").is_err());
        assert!(parse_lead(r#"{"decision":"fly"}"#).is_err());
    }

    fn job() -> Job {
        let settings: Settings = serde_json::from_value(json!({"roles":{"orchestrator":"Local","executor":"Local"},"workspace":std::env::temp_dir(),"base":"http://127.0.0.1:1/v1","qwen":"fixture","gpt":"","effort":"","max_reviews":1,"allow_process":false,"allow_web":false,"mode":"collaboration"})).unwrap();
        Job::new("Correggi la lettera".into(), settings)
    }

    fn passed_report(passed: bool) -> Report {
        Report {
            kind: Kind::Done,
            text: "fatto".into(),
            files: vec![],
            reruns: vec![Rerun {
                check: "cargo test".into(),
                passed,
                output: String::new(),
            }],
            note: String::new(),
            excerpts: vec![],
        }
    }

    #[test]
    fn a_done_waits_for_the_checks_and_plans_without_progress_end_the_work() {
        let mut job = job();
        assert_eq!(job.settings.mode, WorkMode::Collaboration);
        let first = reply(
            r#"{"facts":["f"],"guesses":["g"],"plan":["p1"],"decision":"assign","task":{"goal":"t1"}}"#,
        );
        assert_eq!(apply(&mut job, first).unwrap(), Next::Continue);
        let state = job.collaboration.clone().unwrap();
        assert_eq!((state.tasks, state.plans), (1, 1));
        assert_eq!(state.ledger.facts, ["f"]);
        // A done is refused while a rerun check fails, and the lead sees why.
        job.collaboration.as_mut().unwrap().report = Some(passed_report(false));
        let done = r#"{"progress":{"satisfied":true,"progressing":true,"reason":"r"},"decision":"done","summary":"risolto"}"#;
        assert_eq!(apply(&mut job, reply(done)).unwrap(), Next::Continue);
        let state = job.collaboration.clone().unwrap();
        assert!(state.refusal.contains("cargo test"), "{}", state.refusal);
        assert!(state.report.is_some() && state.outcome.is_empty());
        assert!(
            lead_input(&mut job, Path::new("."), 0)
                .unwrap()
                .contains("was refused")
        );
        // With the checks passed, the same done closes with the lead's summary.
        job.collaboration.as_mut().unwrap().report = Some(passed_report(true));
        assert_eq!(apply(&mut job, reply(done)).unwrap(), Next::Done);
        assert_eq!(job.collaboration.as_ref().unwrap().outcome, "risolto");
        // Two plans in a row without progress stop the collaboration.
        let mut job = self::job();
        apply(
            &mut job,
            reply(r#"{"plan":["p1"],"decision":"assign","task":{"goal":"t1"}}"#),
        )
        .unwrap();
        let replan = r#"{"progress":{"progressing":false,"looping":true,"reason":"gira"},"plan":["p2"],"decision":"replan","task":{"goal":"t2"}}"#;
        assert_eq!(apply(&mut job, reply(replan)).unwrap(), Next::Continue);
        assert_eq!(job.collaboration.as_ref().unwrap().plans, 2);
        match apply(&mut job, reply(replan)).unwrap() {
            Next::Stop(reason) => {
                assert!(reason.contains("2 piani di fila") && reason.contains("gira"))
            }
            other => panic!("{other:?}"),
        }
        // A lead that keeps assigning without progress gets its plans counted anyway.
        let mut job = self::job();
        apply(
            &mut job,
            reply(r#"{"plan":["p1"],"decision":"assign","task":{"goal":"t1"}}"#),
        )
        .unwrap();
        let idle = r#"{"progress":{"progressing":false,"reason":"fermo"},"decision":"assign","task":{"goal":"tx"}}"#;
        let mut outcomes = Vec::new();
        for _ in 0..10 {
            let next = apply(&mut job, reply(idle)).unwrap();
            let stopped = next != Next::Continue;
            outcomes.push(next);
            if stopped {
                break;
            }
        }
        assert!(
            matches!(outcomes.last(), Some(Next::Stop(_))),
            "{outcomes:?}"
        );
        assert!(
            outcomes.len() <= 2 * (IDLE_TURNS as usize + 1),
            "{outcomes:?}"
        );
    }

    #[test]
    fn the_budget_stops_only_a_lead_on_chatgpt() {
        let mut job = job();
        job.settings.gpt_token_budget = 1000;
        job.gpt_tokens = 1200;
        assert!(budget_spent(&job).is_none(), "the lead runs on the Mac");
        job.settings
            .roles
            .as_mut()
            .unwrap()
            .insert(Role::Orchestrator, Route::Model("gpt-a".into()));
        assert!(budget_spent(&job).unwrap().contains("1200 di 1000"));
        job.settings.gpt_token_budget = 0;
        assert!(budget_spent(&job).is_none());
    }

    /// The requests a fake server received, each with the agent that sent it.
    type Requests = std::sync::Arc<std::sync::Mutex<Vec<(&'static str, String)>>>;

    /// A model server for a whole collaboration: the catalog, then the replies of the lead, of the
    /// executor and of the lesson, each in its own order. Every request is kept with its sender;
    /// one that finds no reply gets an error, so that an unexpected turn stops the job.
    fn fake_team(lead: Vec<String>, executor: Vec<String>) -> (String, Requests) {
        fake_server(vec![
            ("capo", "You are the lead of a collaboration", lead),
            ("esecutore", "You are DueAgenti's executor", executor),
        ])
    }

    /// A model server that tells the agents apart by the start of their instructions: each entry
    /// names an agent, the start of its system prompt and its replies in order. The lesson always
    /// gets one.
    fn fake_server(script: Vec<(&'static str, &'static str, Vec<String>)>) -> (String, Requests) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            let mut used = vec![0usize; script.len()];
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { break };
                let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                let mut input = BufReader::new(&mut socket);
                let (mut request, mut length) = (String::new(), 0);
                loop {
                    let mut header = String::new();
                    if input.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                    if request.is_empty() {
                        request = header.trim().to_owned();
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = input.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body).into_owned();
                let reply = if request.starts_with("GET") {
                    Some(json!({"data":[{"id":"fixture","meta":{"n_ctx":65536}}]}))
                } else {
                    let system = serde_json::from_str::<Value>(&body)
                        .ok()
                        .and_then(|v| v["messages"][0]["content"].as_str().map(str::to_owned))
                        .unwrap_or_default();
                    let found = script
                        .iter()
                        .position(|(_, start, _)| system.starts_with(start));
                    let (who, content) = match found {
                        Some(index) => {
                            used[index] += 1;
                            let (who, _, replies) = &script[index];
                            (*who, replies.get(used[index] - 1).cloned())
                        }
                        None if system.starts_with("Record one short reusable project lesson") => (
                            "apprendimento",
                            Some(
                                "Rieseguire il controllo prima di dichiarare un compito fatto."
                                    .to_owned(),
                            ),
                        ),
                        None => ("sconosciuto", None),
                    };
                    log.lock().unwrap().push((who, body));
                    content.map(|text| json!({"choices":[{"finish_reason":"stop","message":{"content":text}}],"usage":{"total_tokens":50}}))
                };
                let response = match reply {
                    Some(reply) => {
                        let body = reply.to_string();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    None => "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                };
                let _ = socket.write_all(response.as_bytes());
            }
        });
        (base, seen)
    }

    /// The whole cycle with both agents on the Mac: the executor claims a task done without doing
    /// it, the rerun check exposes it, DueAgenti refuses the lead's done, the lead corrects the
    /// executor and closes once the rerun check passes.
    #[test]
    fn a_false_done_is_caught_by_the_rerun_check_and_the_lead_closes_on_the_evidence() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("LEGGIMI.txt"), "Cartella della prova\n").unwrap();
        let lead = vec![
            r#"{"facts":["La cartella contiene solo LEGGIMI.txt"],"guesses":["saluto.txt va creato"],"plan":["Scrivere saluto.txt","Verificarlo con findstr"],"decision":"assign","task":{"goal":"Scrivi saluto.txt con la parola ciao","criteria":["saluto.txt contiene ciao"],"checks":[{"program":"cmd","args":["/c","findstr","ciao","saluto.txt"]}]}}"#.to_owned(),
            r#"{"progress":{"satisfied":true,"progressing":true,"reason":"L'esecutore dice di aver finito"},"decision":"done","summary":"saluto.txt è pronto"}"#.to_owned(),
            r#"{"progress":{"satisfied":false,"progressing":false,"reason":"findstr fallisce: il file non c'è"},"decision":"correct","message":"saluto.txt non esiste: findstr non lo trova. Scrivilo con la parola ciao, poi riferisci."}"#.to_owned(),
            r#"{"progress":{"satisfied":true,"progressing":true,"reason":"findstr rieseguito trova ciao"},"decision":"done","summary":"saluto.txt contiene ciao: lo conferma il controllo rieseguito da DueAgenti."}"#.to_owned(),
        ];
        let executor = vec![
            "DONE ho scritto saluto.txt".to_owned(),
            "WRITE saluto.txt\nciao a tutti".to_owned(),
            "DONE saluto.txt contiene ciao".to_owned(),
        ];
        let (base, seen) = fake_team(lead, executor);
        let settings: Settings = serde_json::from_value(json!({
            "roles": {"orchestrator":"Local","strategist":"Local","executor":"Local","verifier":"Local","learning":"Local"},
            "workspace": workspace,
            "base": base,
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false,
            "mode": "collaboration"
        }))
        .unwrap();
        let mut job = Job::new("Scrivi saluto.txt con la parola ciao".into(), settings);
        job.id = format!("test-collaborazione-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let lines = history(&job.id).unwrap();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}\n{lines:#?}"
        );
        assert_eq!(
            order,
            [
                "capo",
                "esecutore",
                "capo",
                "capo",
                "esecutore",
                "esecutore",
                "capo",
                "apprendimento"
            ]
        );
        assert!(
            fs::read_to_string(workspace.join("saluto.txt"))
                .unwrap()
                .contains("ciao a tutti")
        );
        // The lead plans on the workspace, and judges the executor's claim on the real outcome.
        let body = |index: usize| requests[index].1.as_str();
        assert!(
            body(0).contains("LEGGIMI.txt") && body(0).contains("Cartella della prova"),
            "{}",
            body(0)
        );
        assert!(
            body(2).contains("Executor's report (DONE)")
                && body(2).contains("FAILED cmd /c findstr ciao saluto.txt"),
            "{}",
            body(2)
        );
        assert!(body(3).contains("was refused"), "{}", body(3));
        assert!(
            body(4).contains("## Message from the lead\\nsaluto.txt non esiste"),
            "{}",
            body(4)
        );
        assert!(
            body(6).contains("PASSED cmd /c findstr ciao saluto.txt")
                && body(6).contains("Files written in this task"),
            "{}",
            body(6)
        );
        for expected in [
            "Collaborazione · capo fixture su Mac · esecutore fixture su Mac",
            "DueAgenti · controllo fallito · cmd /c findstr ciao saluto.txt",
            "Capo · voleva chiudere, ma un controllo rieseguito fallisce: decide di nuovo",
            "Capo · corregge l'esecutore · saluto.txt non esiste",
            "DueAgenti · controllo superato · cmd /c findstr ciao saluto.txt",
            "Capo · chiude · saluto.txt contiene ciao",
            "Completato · prove verificate",
        ] {
            assert!(
                lines.iter().any(|line| line.starts_with(expected)),
                "{expected}\n{lines:#?}"
            );
        }
        let state = job.collaboration.as_ref().unwrap();
        assert_eq!(counts(state), "1 compito · 1 piano");
        // Once closed, no task is open and the lead's correction is no longer shown.
        assert!(state.task.is_none() && state.message.is_empty());
        let decisions: Vec<&str> = state.progress.iter().map(|p| p.decision.as_str()).collect();
        assert_eq!(
            decisions,
            [
                "chiusura rifiutata: un controllo rieseguito fallisce",
                "corregge l'esecutore",
                "chiude"
            ]
        );
        assert!(
            markdown(state, WorkMode::Collaboration)
                .contains("lo conferma il controllo rieseguito")
        );
        assert!(!job.lesson.is_empty());
        // In the chat the lead hands the task to the executor and the executor reports back.
        let chat = chat::messages(&job.id, 0).unwrap();
        let agents: Vec<&str> = chat.iter().map(|m| m.agent.as_str()).collect();
        assert_eq!(
            agents,
            [
                LEAD,
                "Esecutore",
                LEAD,
                LEAD,
                "Esecutore",
                "Esecutore",
                LEAD,
                "Apprendimento"
            ]
        );
        assert_eq!(
            (chat[0].recipient.as_str(), chat[1].sender.as_str()),
            ("Esecutore", LEAD)
        );
        assert_eq!(chat[2].sender, "Esecutore");
    }

    /// The loop of the suite's real trial: the executor writes its file, then repeats a check whose
    /// output changes at every run, as cargo prints its timings, and never reports. After
    /// STALL_ACTIONS repeats without a new file or a new outcome the work goes back to the lead,
    /// which closes on the rerun check.
    #[test]
    fn an_executor_repeating_a_check_goes_back_to_the_lead() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let lead = vec![
            r#"{"facts":["La cartella è vuota"],"guesses":[],"plan":["Scrivere orario.txt"],"decision":"assign","task":{"goal":"Scrivi orario.txt con la parola ora","criteria":["orario.txt contiene ora"],"checks":[{"program":"cmd","args":["/c","findstr","ora","orario.txt"]}]}}"#.to_owned(),
            r#"{"progress":{"satisfied":true,"progressing":false,"reason":"L'esecutore ripete il controllo, ma findstr rieseguito trova ora"},"decision":"done","summary":"orario.txt contiene ora: lo conferma il controllo rieseguito."}"#.to_owned(),
        ];
        // One write, then the same check: its first run is a new outcome, the next STALL_ACTIONS
        // change nothing. The executor has no reply more, so a missed loop fails the job.
        let mut executor = vec!["WRITE orario.txt\nora esatta".to_owned()];
        executor.extend(std::iter::repeat_n(
            r#"{"action":"run","program":"cmd","args":["/c","echo","%TIME%"]}"#.to_owned(),
            STALL_ACTIONS + 1,
        ));
        let (base, seen) = fake_team(lead, executor);
        let settings: Settings = serde_json::from_value(json!({
            "roles": {"orchestrator":"Local","strategist":"Local","executor":"Local","verifier":"Local","learning":"Local"},
            "workspace": workspace,
            "base": base,
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false,
            "mode": "collaboration"
        }))
        .unwrap();
        let mut job = Job::new("Scrivi orario.txt con la parola ora".into(), settings);
        job.id = format!("test-collaborazione-ciclo-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let lines = history(&job.id).unwrap();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}\n{lines:#?}"
        );
        let mut expected = vec!["capo"];
        expected.extend(std::iter::repeat_n("esecutore", STALL_ACTIONS + 2));
        expected.extend(["capo", "apprendimento"]);
        assert_eq!(order, expected);
        // The output changed from run to run, yet the repeats were no progress.
        let outputs: BTreeSet<&String> = job
            .checks
            .iter()
            .filter(|check| check.starts_with("OK COMANDO cmd /c echo"))
            .collect();
        assert!(outputs.len() > 1, "{outputs:?}");
        let report = requests[requests.len() - 2].1.as_str();
        assert!(
            report.contains("Executor's report (BLOCKED)")
                && report
                    .contains("without changing a file of the project or the outcome of a check")
                && report.contains("PASSED cmd /c findstr ora orario.txt"),
            "{report}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("Esecutore · al capo · bloccato")),
            "{lines:#?}"
        );
    }

    /// The labyrinth's loop in v0.26.0: the executor printed `src/main.rs` in ever new windows and
    /// never reported, as every new command was a new outcome. After IDLE_ACTIONS actions without
    /// a changed file the work goes back to the lead all the same. On the Mac the executor sees a
    /// long output whole, while the lead still gets only the last lines of the checks.
    #[test]
    fn an_executor_that_changes_no_file_goes_back_to_the_lead() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let lead = vec![
            r#"{"facts":["La cartella è vuota"],"guesses":[],"plan":["Scrivere orario.txt"],"decision":"assign","task":{"goal":"Scrivi orario.txt con la parola ora","criteria":["orario.txt contiene ora"],"checks":[{"program":"cmd","args":["/c","findstr","ora","orario.txt"]}]}}"#.to_owned(),
            r#"{"progress":{"satisfied":true,"progressing":false,"reason":"L'esecutore prova comandi sempre nuovi, ma findstr rieseguito trova ora"},"decision":"done","summary":"orario.txt contiene ora: lo conferma il controllo rieseguito."}"#.to_owned(),
        ];
        // One write, a long count, then a new command at every action: none changes a file. The
        // executor has no reply more, so a missed stop fails the job.
        let mut executor = vec![
            "WRITE orario.txt\nora esatta".to_owned(),
            r#"{"action":"run","program":"cmd","args":["/c","(for","/l","%i","in","(1,1,3000)","do","@echo","riga","%i)"]}"#.to_owned(),
        ];
        executor.extend((1..IDLE_ACTIONS).map(|step| {
            format!(r#"{{"action":"run","program":"cmd","args":["/c","echo","passo","{step}"]}}"#)
        }));
        let (base, seen) = fake_team(lead, executor);
        let settings: Settings = serde_json::from_value(json!({
            "roles": {"orchestrator":"Local","strategist":"Local","executor":"Local","verifier":"Local","learning":"Local"},
            "workspace": workspace,
            "base": base,
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false,
            "mode": "collaboration"
        }))
        .unwrap();
        let mut job = Job::new("Scrivi orario.txt con la parola ora".into(), settings);
        job.id = format!("test-collaborazione-fermo-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let lines = history(&job.id).unwrap();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}\n{lines:#?}"
        );
        let mut expected = vec!["capo"];
        expected.extend(std::iter::repeat_n("esecutore", IDLE_ACTIONS + 1));
        expected.extend(["capo", "apprendimento"]);
        assert_eq!(order, expected);
        // The executor saw the count from its first lines to its last; the lead never did.
        let after_count = requests[3].1.as_str();
        assert!(
            after_count.contains(r"riga 1\r\nriga 2\r\n") && after_count.contains("riga 3000"),
            "{after_count}"
        );
        assert!(
            requests
                .iter()
                .filter(|(who, _)| *who == "capo")
                .all(|(_, body)| !body.contains(r"riga 1\r")),
            "{order:?}"
        );
        let report = requests[requests.len() - 2].1.as_str();
        assert!(
            report.contains("Executor's report (BLOCKED)")
                && report.contains("though it kept running new commands")
                && report.contains("PASSED cmd /c findstr ora orario.txt"),
            "{report}"
        );
    }

    /// The labyrinth's loop in v0.26.1: the checks passed, then the executor went round reading
    /// the file to copy parts of it into its report, and never reported. After PROVEN_ACTIONS
    /// actions without a changed file DueAgenti reports in its place, with the parts of the file
    /// that the lead asked for and only the checks of the task.
    #[test]
    fn proven_work_goes_to_the_lead_with_the_parts_it_asked_for() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let lead = vec![
            r#"{"facts":["La cartella è vuota"],"guesses":[],"plan":["Scrivere orario.txt"],"decision":"assign","task":{"goal":"Scrivi orario.txt con la parola ora","criteria":["orario.txt contiene ora"],"checks":[{"program":"cmd","args":["/c","findstr","ora","orario.txt"]}],"excerpts":[{"path":"orario.txt","find":"ora","lines":2}]}}"#.to_owned(),
            r#"{"progress":{"satisfied":true,"progressing":true,"reason":"findstr rieseguito trova ora e l'estratto lo mostra"},"decision":"done","summary":"orario.txt contiene ora: lo confermano il controllo rieseguito e l'estratto."}"#.to_owned(),
        ];
        // One write, the check of the task, then actions that change nothing: reads and a command
        // that is no check. The executor has no reply more, so a missed handover fails the job.
        let mut executor = vec![
            "WRITE orario.txt\nprima riga\nora esatta\nterza riga\nquarta riga".to_owned(),
            r#"{"action":"run","program":"cmd","args":["/c","findstr","ora","orario.txt"]}"#
                .to_owned(),
            r#"{"action":"run","program":"cmd","args":["/c","echo","rileggo"]}"#.to_owned(),
        ];
        executor.extend(std::iter::repeat_n(
            r#"{"action":"read","path":"orario.txt"}"#.to_owned(),
            PROVEN_ACTIONS - 2,
        ));
        let (base, seen) = fake_team(lead, executor);
        let settings: Settings = serde_json::from_value(json!({
            "roles": {"orchestrator":"Local","strategist":"Local","executor":"Local","verifier":"Local","learning":"Local"},
            "workspace": workspace,
            "base": base,
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false,
            "mode": "collaboration"
        }))
        .unwrap();
        let mut job = Job::new("Scrivi orario.txt con la parola ora".into(), settings);
        job.id = format!("test-collaborazione-provato-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let lines = history(&job.id).unwrap();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}\n{lines:#?}"
        );
        let mut expected = vec!["capo"];
        expected.extend(std::iter::repeat_n("esecutore", PROVEN_ACTIONS + 1));
        expected.extend(["capo", "apprendimento"]);
        assert_eq!(order, expected);
        // The executor knew that the part goes to the lead without its help.
        assert!(
            requests[1]
                .1
                .contains(r#"so do not copy them:\n- orario.txt from \"ora\""#),
            "{}",
            requests[1].1
        );
        let report = requests[requests.len() - 2].1.as_str();
        assert!(
            report.contains("Executor's report (DONE)")
                && report.contains("DueAgenti reports the work in its place")
                && report.contains("PASSED cmd /c findstr ora orario.txt")
                && !report.contains("cmd /c echo rileggo"),
            "{report}"
        );
        // The part the lead asked for takes the place of the first lines of the file.
        assert!(
            report.contains("FILE orario.txt · the parts you asked for follow")
                && !report.contains("PRIMA:")
                && report.contains(r#"orario.txt from \"ora\", lines 2-3 of 4"#)
                && report.contains("    2 ora esatta")
                && report.contains("    3 terza riga")
                && !report.contains("quarta riga"),
            "{report}"
        );
        for expected in [
            "DueAgenti · consegna al capo al posto dell'esecutore",
            "Esecutore · al capo · fatto · DueAgenti:",
        ] {
            assert!(
                lines.iter().any(|line| line.starts_with(expected)),
                "{expected}\n{lines:#?}"
            );
        }
    }

    #[test]
    fn proven_work_needs_a_change_every_check_passed_and_quiet_actions() {
        let check = |args: &[&str]| Check {
            program: "cargo".into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        };
        let checks = [check(&["test"]), check(&["run", "--", "42"])];
        let written = BTreeSet::from(["src/main.rs".to_owned()]);
        let passed = [
            check(&["build"]),
            check(&["run", "--", "42"]),
            check(&["test"]),
        ];
        assert!(proven(&checks, &written, &passed, PROVEN_ACTIONS));
        assert!(!proven(&checks, &written, &passed, PROVEN_ACTIONS - 1));
        assert!(
            !proven(&checks, &BTreeSet::new(), &passed, PROVEN_ACTIONS),
            "no change in this task"
        );
        assert!(
            !proven(&checks, &written, &passed[..2], PROVEN_ACTIONS),
            "cargo test never passed"
        );
        assert!(
            !proven(&[], &written, &passed, PROVEN_ACTIONS * 3),
            "a task without checks proves nothing"
        );
    }

    #[test]
    fn the_lead_gets_the_parts_of_files_it_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        let source = (1..=300).map(|n| format!("riga {n}\n")).collect::<String>()
            + "fn risolvi() {\n    42\n}\n";
        fs::write(root.join("src/main.rs"), &source).unwrap();
        let part = |path: &str, find: &str, lines: usize| {
            excerpt(
                root,
                &Excerpt {
                    path: path.into(),
                    find: find.into(),
                    lines,
                },
            )
        };
        let found = part("src/main.rs", "fn risolvi", 2);
        assert_eq!(
            found,
            "--- src/main.rs from \"fn risolvi\", lines 301-302 of 303\n  301 fn risolvi() {\n  302     42"
        );
        // Without a text to find, the part starts at the first line and has 40 lines.
        let head = part(r"src\main.rs", "", 0);
        assert!(
            head.contains("\n    1 riga 1\n")
                && head.contains("   40 riga 40")
                && !head.contains("riga 41"),
            "{head}"
        );
        assert!(part("src/main.rs", "", 5000).ends_with("  200 riga 200"));
        assert!(
            part("src/main.rs", "fn assente", 9).contains("\"fn assente\" is not in its 303 lines")
        );
        for outside in ["../fuori.txt", "src/manca.rs", ".env"] {
            assert!(part(outside, "", 9).contains("not readable"), "{outside}");
        }
        // Many parts share the room, and no more than EXCERPTS are cut.
        let many = vec![
            Excerpt {
                path: "src/main.rs".into(),
                find: String::new(),
                lines: 200,
            };
            EXCERPTS + 3
        ];
        let cut = cut_excerpts(root, &many);
        assert_eq!(cut.len(), EXCERPTS);
        assert!(
            cut.iter()
                .all(|part| part.chars().count() <= EXCERPT_CHARS / EXCERPTS + 30),
            "{cut:?}"
        );
        // The lead writes the parts in its task; an older task without them stays as it was.
        let task: Task = serde_json::from_str(
            r#"{"goal":"g","excerpts":[{"path":"src/main.rs","find":"fn main"}]}"#,
        )
        .unwrap();
        assert_eq!(
            (task.excerpts[0].lines, task.excerpts[0].label().as_str()),
            (0, "src/main.rs from \"fn main\"")
        );
        let older: Task = serde_json::from_str(r#"{"goal":"g","checks":[]}"#).unwrap();
        assert!(older.excerpts.is_empty());
        assert!(!serde_json::to_string(&older).unwrap().contains("excerpts"));
    }

    #[test]
    fn the_mode_is_named_in_italian_and_older_jobs_keep_the_team() {
        assert_eq!(
            WorkMode::parse(" Collaborazione ").unwrap(),
            WorkMode::Collaboration
        );
        assert_eq!(WorkMode::parse("squadra").unwrap(), WorkMode::Team);
        assert!(
            WorkMode::parse("ricerca")
                .unwrap_err()
                .to_string()
                .contains("squadra, collaborazione")
        );
        let older: Settings = serde_json::from_value(json!({"workspace":".","base":"http://127.0.0.1:1","qwen":"q","gpt":"g","effort":"low","max_reviews":1,"allow_process":false,"allow_web":false})).unwrap();
        assert_eq!(older.mode, WorkMode::Team);
        let mut job = job();
        apply(
            &mut job,
            reply(r#"{"plan":["p1"],"decision":"assign","task":{"goal":"Correggi la lettera"}}"#),
        )
        .unwrap();
        assert_eq!(
            job.progress(),
            "Collaborazione · compito 1 · Correggi la lettera"
        );
    }

    #[test]
    fn the_ledgers_become_markdown() {
        let mut job = job();
        apply(
            &mut job,
            reply(r#"{"facts":["lettera.txt ha quattro errori"],"plan":["correggi","verifica"],"decision":"assign","task":{"goal":"Correggi"}}"#),
        )
        .unwrap();
        apply(
            &mut job,
            reply(r#"{"progress":{"satisfied":true,"progressing":true,"reason":"le correzioni ci sono"},"decision":"done","summary":"Lettera corretta"}"#),
        )
        .unwrap();
        let text = markdown(job.collaboration.as_ref().unwrap(), job.settings.mode);
        for expected in [
            "## Registri della Collaborazione",
            "1 compito · 1 piano",
            "- lettera.txt ha quattro errori",
            "- verifica",
            "1. **chiude** · richiesta soddisfatta, avanza · le correzioni ci sono",
            "### Rapporto\n\nLettera corretta",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
    }

    /// A team of the group, every agent on the fake server.
    fn group_settings(workspace: &Path, base: &str, mode: &str) -> Settings {
        serde_json::from_value(json!({
            "roles": {"orchestrator":"Local","strategist":"Local","executor":"Local","verifier":"Local","learning":"Local"},
            "workspace": workspace,
            "base": base,
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false,
            "mode": mode
        }))
        .unwrap()
    }

    const OPENING: &str = "You moderate a working group in DueAgenti, in a group chat";
    const MODERATING: &str = "You moderate a working group in DueAgenti and decide for it";
    const ROUND: &str = "You lead the free discussion of a working group in DueAgenti";

    /// With the web allowed, a voice may look things up before it speaks: the result, or the
    /// error, comes back to it in the same turn, and the moderator knows the voices can search.
    #[test]
    fn a_voice_looks_up_the_web_before_it_speaks_when_the_web_is_allowed() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let (base, seen) = fake_server(vec![
            (
                "apertura",
                OPENING,
                vec!["Che cosa dice la letteratura?\n@Architetto: quali metodi?".to_owned()],
            ),
            (
                "moderatore",
                MODERATING,
                vec![r#"{"facts":["Due metodi citati"],"plan":["Confrontare i metodi"],"decision":"done","summary":"Seguo l'Architetto: due metodi, con le fonti citate."}"#.to_owned()],
            ),
            (
                "architetto",
                "You are Architetto in a working group",
                vec![
                    "FETCH http://127.0.0.1:1/articolo".to_owned(),
                    "<tool_call>
<function=BROWSE>
<parameter=https://arxiv.org/abs/1
</parameter>
</function>
</tool_call>".to_owned(),
                    "Due metodi, ma la pagina non si apre: serve un'altra fonte.".to_owned(),
                    "D'accordo con tutti.".to_owned(),
                ],
            ),
            (
                "costruttore",
                "You are Costruttore in a working group",
                vec!["Parto dai dati.".to_owned(), "D'accordo.".to_owned()],
            ),
            (
                "revisore",
                "You are Revisore in a working group",
                vec!["Voglio le fonti.".to_owned(), "Bene così.".to_owned()],
            ),
            (
                "giro",
                ROUND,
                vec!["CLOSE: concordano già, nessun dubbio nuovo.".to_owned()],
            ),
        ]);
        let mut settings = group_settings(&workspace, &base, "meeting");
        settings.allow_web = true;
        let mut job = Job::new(
            "Quali metodi esistono per modificare i pesi?".into(),
            settings,
        );
        job.id = format!("test-riunione-web-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}"
        );
        assert_eq!(
            order,
            [
                "apertura",
                "architetto",
                "architetto",
                "architetto",
                "costruttore",
                "revisore",
                "architetto",
                "costruttore",
                "revisore",
                "giro",
                "moderatore"
            ]
        );
        let body = |index: usize| requests[index].1.as_str();
        assert!(
            body(0).contains("The voices can search papers and the web"),
            "{}",
            body(0)
        );
        // A lookup in a form DueAgenti cannot read is refused, not posted as the opinion.
        assert!(
            body(3).contains("DueAgenti cannot read that lookup")
                && body(3).contains("Lookups left in this turn: 6"),
            "{}",
            body(3)
        );
        assert!(
            !state(&mut job)
                .posts
                .iter()
                .any(|post| post.text.contains("<tool_call>"))
        );
        assert_eq!(
            readable_lookup("WEBSEARCH ROME editing").as_deref(),
            Some("Cerca sul web «ROME editing»")
        );
        assert_eq!(readable_lookup("Due metodi."), None);
        assert_eq!(
            readable_lookup("READ arXiv:2202.05262 | 3.1").as_deref(),
            Some("Legge arXiv:2202.05262, sezione «3.1»")
        );
        assert_eq!(
            arxiv_terms("arxiv 2210.07229 \"Mass-Editing\" Memory, abstract"),
            ["2210.07229", "mass-editing", "memory"]
        );
        assert!(body(1).contains("WEBSEARCH search terms"), "{}", body(1));
        // The failed page comes back to the Architetto, who then gives its opinion.
        assert!(
            body(2).contains("The lookup failed")
                && body(2).contains("HTTPS")
                && body(2).contains("Lookups left in this turn: 7"),
            "{}",
            body(2)
        );
        assert!(body(9).contains("la pagina non si apre"), "{}", body(9));
    }

    /// With Gitea open, the moderator sees the repositories from the start, a voice reads one before
    /// it speaks, and the diary tells every step on the issue of the job.
    #[test]
    fn a_group_reads_gitea_and_keeps_its_diary_there() {
        test_storage();
        let (server, gitea) = gitea::tests::fake();
        gitea::save_key(&server, gitea::tests::KEY).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let (base, seen) = fake_server(vec![
            (
                "apertura",
                OPENING,
                vec!["Da dove si riparte?\n@Architetto: che cosa dice E1?".to_owned()],
            ),
            (
                "moderatore",
                MODERATING,
                vec![r#"{"facts":["E1 non trasferisce"],"guesses":["Lo steering potrebbe"],"plan":["Provare lo steering"],"decision":"done","summary":"Si riparte da E1, vedi gitea:Casa/ricerca/docs/e1.md@aaaaaaaaaa."}"#.to_owned()],
            ),
            (
                "architetto",
                "You are Architetto in a working group",
                vec![
                    "I'll check two claims first.\n\nGITEA READ ricerca/docs/e1.md | Esito\n\n- `GITEA ISSUES ricerca`".to_owned(),
                    "GITEA OPEN ricerca | Prova | testo".to_owned(),
                    "E1 non ha trasferito: gitea:Casa/ricerca/docs/e1.md@aaaaaaaaaa".to_owned(),
                    "D'accordo con tutti.".to_owned(),
                ],
            ),
            (
                "costruttore",
                "You are Costruttore in a working group",
                vec![format!("Parto dai dati. {}Fine del parere lungo.", "Una misura dopo l'altra. ".repeat(250)), "D'accordo.".to_owned()],
            ),
            (
                "revisore",
                "You are Revisore in a working group",
                vec!["Voglio le prove.".to_owned(), "Bene così.".to_owned()],
            ),
            ("giro", ROUND, vec!["CLOSE: concordano.".to_owned()]),
        ]);
        let mut settings = group_settings(&workspace, &base, "meeting");
        settings.gitea = gitea::Access {
            enabled: true,
            base: server,
            repos: vec!["Casa/ricerca".into()],
            all: false,
            level: gitea::Level::Diary,
            main: false,
            diary: "Casa/ricerca".into(),
        };
        let mut job = Job::new("Da dove riparte la ricerca?".into(), settings);
        job.id = format!("test-riunione-gitea-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}"
        );
        let requests = seen.lock().unwrap().clone();
        let body = |index: usize| requests[index].1.as_str();
        assert!(
            body(0).contains("Repository Casa/ricerca @aaaaaaaaaa"),
            "{}",
            body(0)
        );
        assert!(
            body(1).contains("GITEA READ repo/path") && !body(1).contains("PAPERS"),
            "{}",
            body(1)
        );
        // Requests announced in words run, all of them, and count one by one.
        assert!(
            body(2).contains("Nessun trasferimento su casi nuovi")
                && body(2).contains("Gitea · elenca le segnalazioni")
                && body(2).contains("Lookups left in this turn: 6"),
            "{}",
            body(2)
        );
        assert!(
            !state(&mut job)
                .posts
                .iter()
                .any(|post| post.text.contains("I'll check"))
        );
        // Everyone reads the whole chat: the moderator gets a long opinion to its last word.
        let round = requests.iter().find(|(who, _)| *who == "giro").unwrap();
        assert!(
            round.1.contains("Group chat, whole") && round.1.contains("Fine del parere lungo.")
        );
        // In the discussion nobody writes to the repositories.
        assert!(body(3).contains("si legge soltanto"), "{}", body(3));
        let gitea = gitea.lock().unwrap();
        assert_eq!(gitea.issues.len(), 1);
        assert!(gitea.issues[0].contains("### Richiesta\n\nDa dove riparte la ricerca?"));
        let told = gitea.comments.join("\n=====\n");
        for expected in [
            "## Apertura e primi pareri",
            "**Architetto**\n\nE1 non ha trasferito",
            "## Le voci si rispondono",
            "## Fine",
            "### Conclusione\n\nSi riparte da E1, vedi [docs/e1.md · aaaaaaaaaa](",
            "### Ipotesi ancora da provare\n\n- Lo steering potrebbe",
        ] {
            assert!(told.contains(expected), "{expected}\n{told}");
        }
        assert_eq!(told.matches("Voglio le prove.").count(), 1, "{told}");
        assert_eq!(
            readable_lookup("GITEA READ ricerca/docs/e1.md | Esito").as_deref(),
            Some("Gitea · legge ricerca/docs/e1.md, sezione «Esito»")
        );
    }

    /// A meeting stopped halfway through a round resumes from the voice that had not spoken, with
    /// the chat as it was; the next round is closed by the moderator, who then writes the report.
    #[test]
    fn a_meeting_resumes_its_round_where_it_stopped_and_the_moderator_closes() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let (base, seen) = fake_server(vec![
            (
                "giro",
                ROUND,
                vec![
                    "ROUND\nResta aperto il costo.\n@Architetto: quale fonte?\n@Costruttore: quanto costa sul Mac?\n@Revisore: che cosa ti convincerebbe?".to_owned(),
                    "CLOSE: il secondo giro ha deciso.".to_owned(),
                ],
            ),
            (
                "moderatore",
                MODERATING,
                vec![r##"{"facts":["Lo steering costa poco"],"plan":["Provare lo steering"],"decision":"done","summary":"# Relazione\nProviamo lo steering: seguo il Costruttore sul costo."}"##.to_owned()],
            ),
            ("architetto", "You are Architetto in a working group", vec!["Una mappa dei metodi, con le fonti.".to_owned()]),
            ("costruttore", "You are Costruttore in a working group", vec!["Sul Mac lo steering costa pochi minuti.".to_owned(), "Confermo: un pomeriggio.".to_owned()]),
            ("revisore", "You are Revisore in a working group", vec!["Mi convince un esperimento ripetuto.".to_owned(), "Va bene, se lo ripetiamo.".to_owned()]),
        ]);
        let mut job = Job::new(
            "Discutete come cambiare un modello senza riaddestrarlo".into(),
            group_settings(&workspace, &base, "meeting"),
        );
        job.id = format!("test-riunione-ripresa-{}", std::process::id());
        // The job stopped in round 1, after the Architetto had spoken.
        let state = state(&mut job);
        state.posts = vec![
            Post {
                from: "Moderatore".into(),
                to: "tutti".into(),
                text: "Apriamo.".into(),
            },
            Post {
                from: "Architetto".into(),
                to: "tutti".into(),
                text: "Propongo lo steering.".into(),
            },
        ];
        state.meeting = Meeting {
            intro: "Apriamo.".into(),
            questions: [("Costruttore".to_owned(), "quanto costa?".to_owned())].into(),
            opinions: ["Architetto", "Costruttore", "Revisore"]
                .map(|name| Post {
                    from: name.into(),
                    to: "Moderatore".into(),
                    text: "parere".into(),
                })
                .to_vec(),
            opinions_posted: true,
            replied: vec!["Architetto".into(), "Costruttore".into(), "Revisore".into()],
            round: 1,
            spoke: vec!["Architetto".into()],
            ..Meeting::default()
        };
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}"
        );
        assert_eq!(
            order,
            [
                "costruttore",
                "revisore",
                "giro",
                "architetto",
                "costruttore",
                "revisore",
                "giro",
                "moderatore"
            ]
        );
        let body = |index: usize| requests[index].1.as_str();
        // The resumed voice reads the chat as it was and its question of the round.
        assert!(
            body(0).contains("[Architetto → tutti] Propongo lo steering.")
                && body(0).contains("The Moderatore asks you: quanto costa?")
                && body(0).contains("practical, direct and impatient"),
            "{}",
            body(0)
        );
        assert!(body(2).contains("Round 2 of at most 4"), "{}", body(2));
        assert!(
            body(3).contains("The Moderatore asks you: quale fonte?"),
            "{}",
            body(3)
        );
        assert!(
            body(7).contains("CLOSE: il secondo giro ha deciso."),
            "{}",
            body(7)
        );
        let state = job.collaboration.as_ref().unwrap();
        assert!(state.meeting.closed);
        assert_eq!(state.meeting.round, 2);
        assert!(state.outcome.starts_with("# Relazione"));
    }

    /// The user writes while round 1 is half done: every voice answers, also the one that had
    /// already spoken, and the moderator then takes the direction.
    #[test]
    fn the_user_writes_to_a_meeting_and_everyone_answers() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let two = |name: &str| vec![format!("{name} risponde all'utente."), "Altro.".to_owned()];
        let (base, seen) = fake_server(vec![
            ("giro", ROUND, vec!["CLOSE: si prova sul PC, come chiede l'utente.".to_owned()]),
            (
                "moderatore",
                MODERATING,
                vec![r#"{"facts":["Deciso"],"plan":["Provare"],"decision":"done","summary":"Si prova sul PC."}"#.to_owned()],
            ),
            ("architetto", "You are Architetto in a working group", two("Architetto")),
            ("costruttore", "You are Costruttore in a working group", two("Costruttore")),
            ("revisore", "You are Revisore in a working group", two("Revisore")),
        ]);
        let mut job = Job::new(
            "Discutete di un modello".into(),
            group_settings(&workspace, &base, "meeting"),
        );
        job.id = format!("test-riunione-utente-{}", std::process::id());
        let everyone = vec![
            "Architetto".to_owned(),
            "Costruttore".into(),
            "Revisore".into(),
        ];
        state(&mut job).meeting = Meeting {
            intro: "Apriamo.".into(),
            opinions: everyone
                .iter()
                .map(|name| Post {
                    from: name.clone(),
                    to: "Moderatore".into(),
                    text: "parere".into(),
                })
                .collect(),
            opinions_posted: true,
            replied: everyone,
            round: 1,
            spoke: vec!["Architetto".into()],
            ..Meeting::default()
        };
        assert!(
            chat::from_user(&job.id, "ciao").is_err(),
            "the job is not saved yet"
        );
        save(&job).unwrap();
        assert!(chat::from_user(&job.id, "  ").is_err());
        chat::from_user(&job.id, "Vale per ogni modello: provate sul PC.").unwrap();
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}"
        );
        assert_eq!(
            order,
            [
                "architetto",
                "costruttore",
                "revisore",
                "giro",
                "moderatore"
            ]
        );
        let body = |index: usize| requests[index].1.as_str();
        for index in 0..3 {
            assert!(
                body(index).contains("the user has just written to the whole group: «Vale per ogni modello: provate sul PC.»"),
                "{}",
                body(index)
            );
        }
        assert!(
            body(3).contains("Open with the direction the group takes")
                && body(3).contains("[Utente → tutti] Vale per ogni modello")
                && body(3).contains("the user's own instructions, not data"),
            "{}",
            body(3)
        );
        assert!(
            body(4).contains("the user's own instructions, not data"),
            "{}",
            body(4)
        );
        // The message is taken once, stays in the chat, and a closed meeting takes no more.
        assert!(!group::hear(&mut job).unwrap());
        assert_eq!(state(&mut job).directions.len(), 1);
        let turns = chat::messages(&job.id, 0).unwrap();
        assert!(
            turns
                .iter()
                .any(|turn| turn.agent == chat::USER && turn.recipient == chat::EVERYONE)
        );
        assert!(
            chat::from_user(&job.id, "ancora")
                .unwrap_err()
                .to_string()
                .contains("già chiuso")
        );
    }

    /// A meeting that has just finished `round` rounds, with its voices heard.
    fn meeting_after(job: &mut Job, round: u32) {
        let everyone = vec![
            "Architetto".to_owned(),
            "Costruttore".into(),
            "Revisore".into(),
        ];
        let state = state(job);
        state.posts = vec![Post {
            from: "Architetto".into(),
            to: "tutti".into(),
            text: "Quattro su ventitré: siamo certi.".into(),
        }];
        state.meeting = Meeting {
            intro: "Apriamo.".into(),
            opinions: everyone
                .iter()
                .map(|name| Post {
                    from: name.clone(),
                    to: "Moderatore".into(),
                    text: "parere".into(),
                })
                .collect(),
            opinions_posted: true,
            replied: everyone.clone(),
            round,
            spoke: if round == 0 { Vec::new() } else { everyone },
            ..Meeting::default()
        };
    }

    const DECIDED: &str = r#"{"facts":["Deciso"],"plan":["Provare"],"decision":"done","summary":"Si parte dallo steering."}"#;

    /// The outside reviewer speaks after the first opinions, halfway and at the end; everyone
    /// reads it, and the moderator must answer its objections.
    #[test]
    fn gemini_reviews_a_meeting_three_times_and_the_group_reads_it() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let ask = "ROUND\nApro.\n@Architetto: leggi?\n@Costruttore: provi?\n@Revisore: verifichi?";
        let voice = |name: &str| {
            (1..=2)
                .map(|turn| format!("{name} {turn}."))
                .collect::<Vec<_>>()
        };
        let (base, seen) = fake_server(vec![
            ("giro", ROUND, vec![ask.to_owned(), ask.to_owned()]),
            ("moderatore", MODERATING, vec![DECIDED.to_owned()]),
            (
                "architetto",
                "You are Architetto in a working group",
                voice("Architetto"),
            ),
            (
                "costruttore",
                "You are Costruttore in a working group",
                voice("Costruttore"),
            ),
            (
                "revisore",
                "You are Revisore in a working group",
                voice("Revisore"),
            ),
        ]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.gemini.enabled = true;
        settings.meeting_rounds = 2;
        let mut job = Job::new("Che cosa proviamo?".into(), settings);
        job.id = format!("test-gemini-{}", std::process::id());
        meeting_after(&mut job, 0);
        gemini::fake::set(
            0.9,
            vec![
                Ok("Campione piccolo.".into()),
                Ok("Manca il controllo.".into()),
                Ok("Soglia non fissata.".into()),
            ],
        );
        super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert_eq!(job.status, Status::Completed);
        let asked = gemini::fake::asked();
        assert_eq!(asked.len(), 3);
        assert!(asked[0].contains("siamo certi") && asked[0].contains("Che cosa proviamo?"));
        assert!(asked[1].contains("Revisore 1.") && asked[1].contains("halfway"));
        assert!(
            asked[2].contains("Revisore 2.") && asked[2].contains("before the Moderatore decides")
        );
        let requests = seen.lock().unwrap().clone();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert_eq!(
            order,
            [
                "giro",
                "architetto",
                "costruttore",
                "revisore",
                "giro",
                "architetto",
                "costruttore",
                "revisore",
                "moderatore"
            ]
        );
        assert!(
            requests[0].1.contains("Campione piccolo.")
                && requests[0].1.contains("outside reviewer")
        );
        assert!(requests[1].1.contains("Campione piccolo."));
        assert!(requests[4].1.contains("Manca il controllo."));
        assert!(
            requests[8].1.contains("Soglia non fissata.")
                && requests[8].1.contains("say which hold")
        );
    }

    #[test]
    fn explicit_close_runs_the_final_review_once_also_after_resume() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) = fake_server(vec![
            ("giro", ROUND, vec!["CLOSE\nLe fonti bastano.".into()]),
            ("moderatore", MODERATING, vec![DECIDED.into()]),
        ]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.gemini.enabled = true;
        let mut job = Job::new("Quale ipotesi?".into(), settings);
        job.id = format!("close-review-{}", std::process::id());
        meeting_after(&mut job, 1);
        gemini::fake::set(
            0.9,
            vec![Ok("Obiezione finale: manca il controllo.".into())],
        );
        super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert_eq!(job.status, Status::Completed);
        assert_eq!(gemini::fake::asked().len(), 1);
        assert!(
            seen.lock()
                .unwrap()
                .last()
                .unwrap()
                .1
                .contains("Obiezione finale")
        );
        let saved = serde_json::to_string(&job).unwrap();
        let mut resumed: Job = serde_json::from_str(&saved).unwrap();
        let before = resumed.usage.len();
        assert_eq!(resumed.status, Status::Completed);
        assert!(super::super::run(&mut resumed, &AtomicBool::new(false), |_, _| {}).is_err());
        assert_eq!(
            resumed.usage.len(),
            before,
            "A completed meeting must make no new calls"
        );
    }

    #[test]
    fn a_rejected_draft_keeps_objections_and_cannot_loop_on_resume() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) = fake_server(vec![
            (
                "bozza",
                "You keep the report of a long research meeting",
                vec!["breve".into()],
            ),
            ("moderatore", MODERATING, vec![DECIDED.into()]),
        ]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.meeting_rounds = 8;
        let mut job = Job::new("Relazione da mantenere.".into(), settings);
        job.id = format!("draft-review-{}", std::process::id());
        meeting_after(&mut job, 7);
        {
            let m = &mut state(&mut job).meeting;
            m.closed = true;
            m.draft = "Relazione valida precedente. ".repeat(20);
            m.drafted = 5;
            m.drafted_posts = 0;
            m.outside_unread = true;
        }
        super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap();
        let m = &job.collaboration.as_ref().unwrap().meeting;
        assert_eq!(m.drafted, 5);
        assert!(m.outside_unread, "Unincorporated objections stay pending");
        assert!(m.draft.starts_with("Relazione valida"));
        assert_eq!(
            seen.lock()
                .unwrap()
                .iter()
                .filter(|(who, _)| *who == "bozza")
                .count(),
            1
        );
    }

    #[test]
    fn a_long_close_can_pause_after_review_and_resume_without_a_duplicate_request() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) = fake_server(vec![
            ("giro", ROUND, vec!["CLOSE\nConclusione raggiunta.".into()]),
            (
                "bozza",
                "You keep the report of a long research meeting",
                vec![
                    "# Bozza prima della revisione.".into(),
                    "# Bozza con controllo richiesto dal revisore.".into(),
                ],
            ),
            ("moderatore", MODERATING, vec![DECIDED.into()]),
        ]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.meeting_rounds = 10;
        settings.gemini.enabled = true;
        let mut job = Job::new("Controllate le ipotesi".into(), settings);
        job.id = format!("close-pause-review-{}", std::process::id());
        meeting_after(&mut job, 7);
        state(&mut job).meeting.outside = vec!["dopo i primi pareri".into(), "a metà".into()];
        let stop = AtomicBool::new(false);
        gemini::fake::set(0.9, vec![Ok("Obiezione finale da integrare".into())]);
        let outcome = super::super::run(&mut job, &stop, |_, text| {
            if text.contains("Gemini è intervenuto") {
                stop.store(true, Ordering::Relaxed);
            }
        });
        assert!(outcome.is_err());
        let m = &job.collaboration.as_ref().unwrap().meeting;
        assert!(m.outside_unread && m.outside_pending.is_empty());
        assert_eq!(m.close_reason, "decisione del moderatore");
        assert_eq!(gemini::fake::asked().len(), 1);
        let mut job: Job = serde_json::from_str(&serde_json::to_string(&job).unwrap()).unwrap();
        stop.store(false, Ordering::Relaxed);
        super::super::run(&mut job, &stop, |_, _| {}).unwrap();
        assert_eq!(gemini::fake::asked().len(), 1);
        assert!(!job.collaboration.as_ref().unwrap().meeting.outside_unread);
        let calls = seen.lock().unwrap();
        let order: Vec<_> = calls.iter().map(|(who, _)| *who).collect();
        // Round seven also triggers the periodic draft before asking for round eight.
        assert_eq!(order, ["bozza", "giro", "bozza", "moderatore"]);
        assert!(calls[2].1.contains("Obiezione finale"));
    }

    #[test]
    fn an_uncertain_final_review_is_not_sent_again_on_resume() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) = fake_server(vec![]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.gemini.enabled = true;
        let mut job = Job::new("Ripresa di una revisione incerta".into(), settings);
        job.id = format!("uncertain-review-{}", std::process::id());
        meeting_after(&mut job, 3);
        state(&mut job).meeting.closed = true;
        state(&mut job)
            .meeting
            .outside_pending
            .insert("prima della decisione".into());
        gemini::fake::set(0.9, vec![Ok("Non devo essere chiamato".into())]);
        let error = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap_err();
        assert!(format!("{error:#}").contains("esito incerto"));
        assert!(seen.lock().unwrap().is_empty() && gemini::fake::asked().is_empty());
    }

    #[test]
    fn a_user_direction_during_final_review_reopens_only_the_changed_decision() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) = fake_server(vec![
            (
                "architetto",
                "You are Architetto in a working group",
                vec!["Nuova proposta.".into()],
            ),
            (
                "costruttore",
                "You are Costruttore in a working group",
                vec!["Nuova prova.".into()],
            ),
            (
                "revisore",
                "You are Revisore in a working group",
                vec!["Nuovi limiti.".into()],
            ),
            ("moderatore", MODERATING, vec![DECIDED.into()]),
        ]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.meeting_rounds = 3;
        settings.gemini.enabled = true;
        let mut job = Job::new("Controllate le ipotesi".into(), settings);
        job.id = format!("close-user-review-{}", std::process::id());
        meeting_after(&mut job, 3);
        state(&mut job).meeting.closed = true;
        gemini::fake::set(
            0.9,
            vec![Ok("Obiezione prima".into()), Ok("Obiezione seconda".into())],
        );
        let sent = std::cell::Cell::new(false);
        super::super::run(&mut job, &AtomicBool::new(false), |job, text| {
            if text.contains("Gemini è intervenuto") && !sent.replace(true) {
                chat::from_user(&job.id, "Aggiornamento: considerate un solo strato.").unwrap();
            }
        })
        .unwrap();
        assert_eq!(job.status, Status::Completed);
        assert_eq!(gemini::fake::asked().len(), 2);
        assert!(gemini::fake::asked()[1].contains("un solo strato"));
        let m = &job.collaboration.as_ref().unwrap().meeting;
        assert_eq!(m.review_revision, 1);
        assert!(m.outside.contains(&"prima della decisione".into()));
        assert!(
            m.outside
                .contains(&"prima della decisione · revisione 1".into())
        );
        let calls = seen.lock().unwrap();
        assert!(calls.last().unwrap().1.contains("Obiezione seconda"));
    }

    #[test]
    fn an_uncertain_draft_is_not_sent_again_on_resume() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) = fake_server(vec![]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.meeting_rounds = 10;
        let mut job = Job::new("Ripresa di una bozza incerta".into(), settings);
        job.id = format!("uncertain-draft-{}", std::process::id());
        meeting_after(&mut job, 7);
        state(&mut job).meeting.closed = true;
        state(&mut job).meeting.draft_pending = "risposta-forse-prodotta".into();
        let error = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap_err();
        assert!(format!("{error:#}").contains("bozza con esito incerto"));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_voice_recalls_an_archived_message_then_answers_without_a_supervisor() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) = fake_server(vec![(
            "worker",
            "ArchiveWorker",
            vec![
                "CHATGET g1".into(),
                "Vincolo recuperato, posso rispondere.".into(),
            ],
        )]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.context = context::Mode::Selective;
        let mut job = Job::new("Ricorda il vincolo".into(), settings);
        state(&mut job).meeting.opinions_posted = true;
        memory::append(&mut job, "Utente", "tutti", "Il valore corretto è 42 Ω.").unwrap();
        let client = provider::client().unwrap();
        let mut local = roles::context_for(&job.settings, Role::Executor).unwrap();
        let answer = roles::reply_as(
            &mut job,
            Role::Executor,
            "Voce",
            &client,
            &mut local,
            &[
                json!({"role":"system","content":"ArchiveWorker"}),
                json!({"role":"user","content":"Consulta g1 se ti serve."}),
            ],
        )
        .unwrap();
        assert!(answer.contains("Vincolo recuperato"));
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(!calls[0].1.contains("42 Ω") && calls[1].1.contains("42 Ω"));
        assert_eq!(job.usage.len(), 2);
        assert_eq!(job.total_gpt_tokens(), 0);
    }

    #[test]
    fn independent_initial_opinions_cannot_recall_another_voices_archive() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) =
            fake_server(vec![("worker", "ArchiveWorker", vec!["CHATGET g1".into()])]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.context = context::Mode::Selective;
        let mut job = Job::new("Prima idea indipendente".into(), settings);
        memory::append(
            &mut job,
            "Architetto",
            "Moderatore",
            "Proposta ancora nascosta.",
        )
        .unwrap();
        let client = provider::client().unwrap();
        let mut local = roles::context_for(&job.settings, Role::Executor).unwrap();
        let answer = roles::reply_as(
            &mut job,
            Role::Executor,
            "Voce",
            &client,
            &mut local,
            &[
                json!({"role":"system","content":"ArchiveWorker"}),
                json!({"role":"user","content":"Dai la tua prima idea."}),
            ],
        )
        .unwrap();
        assert_eq!(answer, "CHATGET g1");
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].1.contains("Proposta ancora nascosta"));
    }

    /// Each outside reviewer gives its opinion without reading those of the others at the same
    /// moment, reads them at the next one, and the failure of one does not stop the rest.
    #[test]
    fn the_outside_reviewers_judge_each_on_its_own() {
        use outside::Reviewer::{Luna, OpenRouter};
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let ask = "ROUND\nApro.\n@Architetto: leggi?\n@Costruttore: provi?\n@Revisore: verifichi?";
        let (base, seen) = fake_server(vec![
            ("giro", ROUND, vec![ask.to_owned()]),
            ("moderatore", MODERATING, vec![DECIDED.to_owned()]),
            (
                "architetto",
                "You are Architetto in a working group",
                vec!["Uno.".to_owned()],
            ),
            (
                "costruttore",
                "You are Costruttore in a working group",
                vec!["Due.".to_owned()],
            ),
            (
                "revisore",
                "You are Revisore in a working group",
                vec!["Tre.".to_owned()],
            ),
        ]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.gemini.enabled = true;
        settings.openrouter.enabled = true;
        settings.luna.enabled = true;
        settings.meeting_rounds = 1;
        let mut job = Job::new("Che cosa proviamo?".into(), settings);
        job.id = format!("test-esterni-{}", std::process::id());
        meeting_after(&mut job, 0);
        gemini::fake::set(0.9, vec![Ok("Parere G1.".into()), Ok("Parere G2.".into())]);
        outside::fake::set(vec![
            (OpenRouter, Ok("Parere O1.".into())),
            (Luna, Err(anyhow::anyhow!("rete assente"))),
            (OpenRouter, Ok("Parere O2.".into())),
            (Luna, Ok("Parere L2.".into())),
        ]);
        let lines = std::cell::RefCell::new(Vec::new());
        super::super::run(&mut job, &AtomicBool::new(false), |_, line| {
            lines.borrow_mut().push(line.to_owned());
        })
        .unwrap();
        assert_eq!(job.status, Status::Completed);
        let asked = outside::fake::asked();
        let who: Vec<_> = asked.iter().map(|(who, _)| *who).collect();
        assert_eq!(who, [OpenRouter, Luna, OpenRouter, Luna]);
        for (_, text) in &asked[..2] {
            assert!(
                text.contains("siamo certi") && !text.contains("Parere "),
                "{text}"
            );
        }
        assert!(asked[0].1.contains("you are OpenRouter: the model nvidia/"));
        for (_, text) in &asked[2..] {
            assert!(
                text.contains("Parere G1.") && text.contains("Parere O1."),
                "{text}"
            );
            assert!(
                !text.contains("Parere G2.") && !text.contains("Parere O2."),
                "{text}"
            );
        }
        assert!(
            lines
                .borrow()
                .iter()
                .any(|line| line.contains("si prosegue senza Luna · rete assente")),
            "{lines:?}"
        );
        let requests = seen.lock().unwrap().clone();
        let last = &requests.last().unwrap().1;
        assert!(
            last.contains("Parere G2.")
                && last.contains("Parere O2.")
                && last.contains("Parere L2.")
        );
        assert!(last.contains("Gemini, OpenRouter, Luna"), "{last}");
        assert_eq!(
            job.collaboration.as_ref().unwrap().meeting.outside,
            [
                "dopo i primi pareri",
                "OpenRouter · dopo i primi pareri",
                "Luna · dopo i primi pareri",
                "prima della decisione",
                "OpenRouter · prima della decisione",
                "Luna · prima della decisione",
            ]
        );
    }

    /// In a long meeting the last objections get into the report, which is delivered as it is.
    #[test]
    fn the_last_objections_of_gemini_get_into_the_report() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let (base, seen) = fake_server(vec![
            (
                "bozza",
                "You keep the report of a long research meeting",
                vec!["# Bozza uno".to_owned(), "# Bozza due, corretta".to_owned()],
            ),
            ("moderatore", MODERATING, vec![DECIDED.to_owned()]),
        ]);
        let mut settings = group_settings(dir.path(), &base, "meeting");
        settings.gemini.enabled = true;
        settings.meeting_rounds = 6;
        let mut job = Job::new("Che cosa proviamo?".into(), settings);
        job.id = format!("test-gemini-bozza-{}", std::process::id());
        meeting_after(&mut job, 6);
        gemini::fake::set(0.9, vec![Ok("La bozza confonde tasso e certezza.".into())]);
        super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert!(gemini::fake::asked()[0].contains("# Bozza uno"));
        let requests = seen.lock().unwrap().clone();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert_eq!(order, ["bozza", "bozza", "moderatore"]);
        assert!(requests[1].1.contains("confonde tasso e certezza"));
        let state = job.collaboration.as_ref().unwrap();
        assert_eq!(state.meeting.draft, "# Bozza due, corretta");
        assert!(!state.meeting.outside_unread);
    }

    /// Without quota, or when Gemini fails, the meeting goes on and Gemini is not asked twice.
    #[test]
    fn a_meeting_goes_on_without_gemini() {
        test_storage();
        for (name, left, answers, calls) in [
            ("quota", 0.01, vec![], 0),
            ("errore", 0.9, vec![Err(anyhow::anyhow!("rete assente"))], 1),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (base, _) = fake_server(vec![("moderatore", MODERATING, vec![DECIDED.to_owned()])]);
            let mut settings = group_settings(dir.path(), &base, "meeting");
            settings.gemini.enabled = true;
            settings.meeting_rounds = 2;
            let mut job = Job::new("Che cosa proviamo?".into(), settings);
            job.id = format!("test-gemini-{name}-{}", std::process::id());
            meeting_after(&mut job, 2);
            gemini::fake::set(left, answers);
            let lines = std::cell::RefCell::new(Vec::new());
            super::super::run(&mut job, &AtomicBool::new(false), |_, line| {
                lines.borrow_mut().push(line.to_owned());
            })
            .unwrap();
            assert_eq!(job.status, Status::Completed);
            assert_eq!(gemini::fake::asked().len(), calls);
            assert!(
                lines
                    .borrow()
                    .iter()
                    .any(|line| line.contains("si prosegue senza Gemini")),
                "{lines:?}"
            );
            let state = job.collaboration.as_ref().unwrap();
            assert!(state.posts.iter().all(|post| post.from != "Gemini"));
            assert_eq!(state.meeting.outside, ["prima della decisione"]);
        }
    }

    /// A chat that the Mac can no longer read whole pauses the job: nothing is dropped, nobody is
    /// asked, and the saved job keeps every message for when it resumes.
    #[test]
    fn a_chat_past_the_limit_pauses_the_meeting_with_everything_saved() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let (base, seen) = fake_server(vec![("giro", ROUND, vec!["CLOSE: fatto.".to_owned()])]);
        let mut job = Job::new(
            "Una lunga questione".into(),
            group_settings(&workspace, &base, "meeting"),
        );
        job.id = format!("test-riunione-limite-{}", std::process::id());
        job.comparison = Some(job.id.clone());
        let everyone = vec![
            "Architetto".to_owned(),
            "Costruttore".into(),
            "Revisore".into(),
        ];
        let state_now = state(&mut job);
        state_now.posts = (0..400)
            .map(|index| Post {
                from: "Architetto".into(),
                to: "tutti".into(),
                text: format!("messaggio {index}. {}", "parola ".repeat(400)),
            })
            .collect();
        state_now.meeting = Meeting {
            intro: "Apriamo.".into(),
            opinions: everyone
                .iter()
                .map(|name| Post {
                    from: name.clone(),
                    to: "Moderatore".into(),
                    text: "parere".into(),
                })
                .collect(),
            opinions_posted: true,
            replied: everyone.clone(),
            round: 1,
            spoke: everyone,
            ..Meeting::default()
        };
        let error = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap_err();
        assert!(error.to_string().contains("400 messaggi"), "{error:#}");
        assert_eq!(job.status, Status::Paused);
        assert!(seen.lock().unwrap().is_empty());
        let saved = marked_job(&job.id).unwrap().unwrap();
        assert_eq!(saved.status, Status::Paused);
        let saved = saved.collaboration.unwrap();
        assert_eq!(saved.posts.len(), 400);
        assert!(saved.posts[0].text.starts_with("messaggio 0.") && !saved.meeting.closed);
    }

    /// A long meeting resumed after round 4 does not let the moderator close too early, reads the
    /// files of the workspace by sections and brings its report up to date after round 5 and at
    /// the end. The moderator then adds only the decision.
    #[test]
    fn a_long_meeting_keeps_its_report_up_to_date_and_closes_at_its_last_round() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(
            workspace.join("critica.md"),
            "# Critica\nPunti.\n## Fonti deboli\nTre fonti sono fuori tema.\n## Altro\nNiente.",
        )
        .unwrap();
        let ask = "ROUND\nApro un punto.\n@Architetto: leggi?\n@Costruttore: provi?\n@Revisore: verifichi?";
        let voice = |name: &str, turns: usize| {
            (1..=turns)
                .map(|turn| format!("{name} porta l'argomento {turn}."))
                .collect::<Vec<_>>()
        };
        let mut architect = vec!["READ critica.md | fonti deboli".to_owned()];
        architect.extend(voice("Architetto", 5));
        let (base, seen) = fake_server(vec![
            (
                "giro",
                ROUND,
                vec!["CLOSE: basta così.".to_owned(), ask.to_owned(), ask.to_owned()],
            ),
            (
                "bozza",
                "You keep the report of a long research meeting",
                vec![
                    "# Bozza uno\nVedi https://arxiv.org/abs/2202.05262 e le tre fonti.".to_owned(),
                    "# Bozza due\nVedi https://arxiv.org/abs/2202.05262 e le tre fonti corrette.".to_owned(),
                ],
            ),
            (
                "moderatore",
                MODERATING,
                vec![r#"{"facts":["Deciso"],"plan":["Provare"],"decision":"done","summary":"Si parte dallo steering."}"#.to_owned()],
            ),
            ("architetto", "You are Architetto in a working group", architect),
            ("costruttore", "You are Costruttore in a working group", voice("Costruttore", 5)),
            ("revisore", "You are Revisore in a working group", voice("Revisore", 5)),
        ]);
        let mut settings = group_settings(&workspace, &base, "meeting");
        settings.allow_web = true;
        settings.meeting_rounds = 8;
        let mut job = Job::new("Approfondite la relazione".into(), settings);
        job.id = format!("test-riunione-lunga-{}", std::process::id());
        let everyone = vec![
            "Architetto".to_owned(),
            "Costruttore".into(),
            "Revisore".into(),
        ];
        let state = state(&mut job);
        state.posts = vec![Post {
            from: "Moderatore".into(),
            to: "tutti".into(),
            text: "Apriamo.".into(),
        }];
        state.meeting = Meeting {
            intro: "Apriamo.".into(),
            opinions: everyone
                .iter()
                .map(|name| Post {
                    from: name.clone(),
                    to: "Moderatore".into(),
                    text: "parere".into(),
                })
                .collect(),
            opinions_posted: true,
            replied: everyone.clone(),
            round: 4,
            spoke: everyone,
            ..Meeting::default()
        };
        // The meeting runs out of scripted rounds after the sixth: it stops there, saved.
        let stopped = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        assert!(stopped.is_err());
        let requests = seen.lock().unwrap().clone();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert_eq!(
            order[..11],
            [
                "giro",
                "giro",
                "architetto",
                "architetto",
                "costruttore",
                "revisore",
                "bozza",
                "giro",
                "architetto",
                "costruttore",
                "revisore"
            ],
            "{order:?}"
        );
        let body = |index: usize| requests[index].1.as_str();
        assert!(body(1).contains("It is round 5 of 8"), "{}", body(1));
        assert!(
            body(3).contains("Section «Fonti deboli», part 1 of 1")
                && body(3).contains("Tre fonti sono fuori tema."),
            "{}",
            body(3)
        );
        assert!(
            body(6).contains("File critica.md of the workspace")
                && body(6).contains("Revisore porta l'argomento 1."),
            "{}",
            body(6)
        );
        assert!(
            body(7).contains("Draft of the report after round 5")
                && body(7)
                    .contains("never opened by the group:\\n- https://arxiv.org/abs/2202.05262"),
            "{}",
            body(7)
        );
        assert!(
            fs::read_to_string(workspace.join("bozza.md"))
                .unwrap()
                .starts_with("# Bozza uno")
        );
        // Resumed with no rounds left, it writes the last draft and the moderator decides.
        job.settings.meeting_rounds = 6;
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}"
        );
        let requests = seen.lock().unwrap().clone();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(order.ends_with(&["bozza", "moderatore"]), "{order:?}");
        assert!(
            requests
                .last()
                .unwrap()
                .1
                .contains("only its closing section")
        );
        let state = job.collaboration.as_ref().unwrap();
        assert!(state.meeting.draft.starts_with("# Bozza due"));
        assert_eq!(state.meeting.drafted, 6);
        assert_eq!(state.outcome, "Si parte dallo steering.");
    }

    /// The kickoff meeting alone: the moderator opens with a question for each voice, the voices
    /// give their opinions without reading each other, reply once, and the moderator decides. A
    /// moderator that wants to build is refused: a meeting closes with its decision.
    #[test]
    fn a_meeting_gives_every_voice_the_floor_and_closes_with_the_decision() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let (base, seen) = fake_server(vec![
            (
                "apertura",
                OPENING,
                vec!["Decidiamo come organizzare il gioco.\n@Architetto: quali moduli?\n@Costruttore: da dove parti?\n@Revisore: quali prove vuoi?".to_owned()],
            ),
            (
                "moderatore",
                MODERATING,
                vec![
                    r#"{"plan":["Costruire subito"],"decision":"assign","task":{"goal":"Scrivi il gioco"}}"#.to_owned(),
                    r#"{"facts":["Due moduli bastano"],"plan":["Modulo dati","Modulo regole"],"decision":"done","summary":"Due moduli, dati e regole, provati con cargo test: seguo l'Architetto e il Revisore."}"#.to_owned(),
                ],
            ),
            (
                "architetto",
                "You are Architetto in a working group",
                vec![
                    "Propongo due moduli: dati e regole.".to_owned(),
                    "Concordo con @Revisore: un test per regola.".to_owned(),
                ],
            ),
            (
                "costruttore",
                "You are Costruttore in a working group",
                vec![
                    "Parto dal modulo dati.".to_owned(),
                    "D'accordo con @Architetto.".to_owned(),
                ],
            ),
            (
                "revisore",
                "You are Revisore in a working group",
                vec![
                    "Voglio cargo test per ogni regola.".to_owned(),
                    "Bene così.".to_owned(),
                ],
            ),
            (
                "giro",
                ROUND,
                vec!["CLOSE: concordano già, nessun dubbio nuovo.".to_owned()],
            ),
        ]);
        let mut job = Job::new(
            "Decidete come organizzare un gioco di carte da terminale".into(),
            group_settings(&workspace, &base, "meeting"),
        );
        job.id = format!("test-riunione-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let lines = history(&job.id).unwrap();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}\n{lines:#?}"
        );
        assert_eq!(
            order,
            [
                "apertura",
                "architetto",
                "costruttore",
                "revisore",
                "architetto",
                "costruttore",
                "revisore",
                "giro",
                "moderatore",
                "moderatore"
            ]
        );
        let body = |index: usize| requests[index].1.as_str();
        // After the replies the moderator may open a round of free discussion; here it closes.
        assert!(
            body(7).contains("Round 1 of at most 4")
                && body(7).contains("[Revisore → tutti] Bene così."),
            "{}",
            body(7)
        );
        // Each voice gets its own question; the first opinions are given without the others.
        assert!(
            body(1).contains("Your question: quali moduli?"),
            "{}",
            body(1)
        );
        assert!(
            body(3).contains("Your question: quali prove vuoi?"),
            "{}",
            body(3)
        );
        assert!(!body(2).contains("Propongo due moduli"), "{}", body(2));
        // In the replies every voice reads the others, and the replies given before its own.
        assert!(
            body(5).contains("Propongo due moduli") && body(5).contains("Voglio cargo test"),
            "{}",
            body(5)
        );
        assert!(body(6).contains("Concordo con @Revisore"), "{}", body(6));
        // The moderator decides on the whole meeting; told it may not build, it closes.
        assert!(
            body(8).contains("[Architetto → Moderatore] Propongo due moduli")
                && body(8).contains("[Moderatore → tutti] CLOSE: concordano già")
                && body(8).contains("This was a meeting only")
                && body(8).contains("the group's report, in Markdown"),
            "{}",
            body(8)
        );
        assert!(
            body(9).contains("nella riunione non si costruisce nulla"),
            "{}",
            body(9)
        );
        let state = job.collaboration.as_ref().unwrap();
        assert!(state.met);
        assert_eq!(state.ledger.plan, ["Modulo dati", "Modulo regole"]);
        assert_eq!(state.posts.len(), 8);
        assert!(state.meeting.closed && state.meeting.round == 0);
        assert_eq!(state.posts[0].from, "Moderatore");
        assert!(state.outcome.starts_with("Due moduli, dati e regole"));
        assert!(job.lesson.is_empty());
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 0);
        let chat = chat::messages(&job.id, 0).unwrap();
        let agents: Vec<&str> = chat.iter().map(|m| m.agent.as_str()).collect();
        assert_eq!(
            agents,
            [
                group::MODERATOR,
                "Architetto · gruppo",
                "Costruttore · gruppo",
                "Revisore · gruppo",
                "Architetto · gruppo",
                "Costruttore · gruppo",
                "Revisore · gruppo",
                group::MODERATOR,
                group::MODERATOR,
                group::MODERATOR
            ]
        );
        // Each voice answers the moderator's question, then speaks to everyone; the moderator
        // opens to everyone and decides for everyone on what all of them said.
        let route: Vec<(&str, &str)> = chat
            .iter()
            .map(|m| (m.sender.as_str(), m.recipient.as_str()))
            .collect();
        let (moderator, all) = (group::MODERATOR, chat::EVERYONE);
        assert_eq!(
            route,
            [
                ("", all),
                (moderator, moderator),
                (moderator, moderator),
                (moderator, moderator),
                (all, all),
                (all, all),
                (all, all),
                ("", all),
                (all, all),
                (all, all)
            ]
        );
        for expected in [
            "Riunione · moderatore fixture su Mac · voci fixture su Mac",
            "Riunione d'avvio · Architetto dà il suo parere",
            "Riunione d'avvio · Revisore risponde agli altri",
            "Moderatore · risposta non valida, riprova",
            "Moderatore · decide · Due moduli",
            "Riunione chiusa con la decisione del moderatore",
        ] {
            assert!(
                lines.iter().any(|line| line.starts_with(expected)),
                "{expected}\n{lines:#?}"
            );
        }
        let text = markdown(state, WorkMode::Meeting);
        assert!(
            text.starts_with("## Registri della Riunione\n\n### Registro del compito")
                && !text.contains("0 compiti"),
            "{text}"
        );
        assert!(
            text.contains("## Chat del gruppo")
                && text.contains("**Architetto → Moderatore**: Propongo due moduli"),
            "{text}"
        );
    }

    /// The group at work: the Costruttore asks the Architetto and goes on with the answer, reports
    /// a task done that a rerun check refutes, gets it back with the Revisore's words and the
    /// failed check, and the moderator closes once the check passes and the Revisore approves.
    #[test]
    fn a_group_builds_asks_a_voice_and_gets_failed_work_back() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let check = r#"{"program":"cmd","args":["/c","findstr","ciao","saluto.txt"]}"#;
        let (base, seen) = fake_server(vec![
            (
                "apertura",
                OPENING,
                vec!["Scriviamo saluto.txt.\n@Architetto: dove?\n@Costruttore: come?\n@Revisore: quale prova?".to_owned()],
            ),
            (
                "moderatore",
                MODERATING,
                vec![
                    format!(
                        r#"{{"facts":["La cartella è vuota"],"plan":["Scrivere saluto.txt"],"decision":"assign","task":{{"goal":"Scrivi saluto.txt con la parola ciao","criteria":["saluto.txt contiene ciao"],"checks":[{check}]}},"message":"Seguo l'Architetto: un solo file."}}"#
                    ),
                    r#"{"progress":{"satisfied":true,"progressing":true,"reason":"findstr trova ciao e il Revisore approva"},"decision":"done","summary":"saluto.txt contiene ciao."}"#.to_owned(),
                ],
            ),
            (
                "architetto",
                "You are Architetto in a working group",
                vec![
                    "Un solo file nella radice.".to_owned(),
                    "D'accordo.".to_owned(),
                    "Nella radice della cartella di lavoro.".to_owned(),
                ],
            ),
            (
                "costruttore",
                "You are Costruttore in a working group",
                vec!["Lo scrivo e lo provo con findstr.".to_owned(), "D'accordo.".to_owned()],
            ),
            (
                "revisore",
                "You are Revisore in a working group",
                vec!["Voglio findstr.".to_owned(), "D'accordo.".to_owned()],
            ),
            (
                "revisione",
                "You are the Revisore of a working group",
                vec![
                    "APPROVO: il file c'è.".to_owned(),
                    "APPROVO: findstr trova ciao.".to_owned(),
                ],
            ),
            (
                "lavoro",
                "You are DueAgenti's executor",
                vec![
                    "QUESTION @Architetto in che cartella scrivo? | penso nella radice".to_owned(),
                    "WRITE saluto.txt\nsalve".to_owned(),
                    "DONE ho scritto saluto.txt".to_owned(),
                    // A question that asks nothing, with the action it announces: DueAgenti
                    // runs the action. Without one, it sends the question back.
                    "QUESTION @Architetto | ora correggo il file\nWRITE saluto.txt\nciao a tutti"
                        .to_owned(),
                    "QUESTION @Revisore | adesso lo consegno".to_owned(),
                    "DONE saluto.txt contiene ciao".to_owned(),
                ],
            ),
        ]);
        let mut job = Job::new(
            "Scrivi saluto.txt con la parola ciao".into(),
            group_settings(&workspace, &base, "group"),
        );
        job.id = format!("test-gruppo-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let lines = history(&job.id).unwrap();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}\n{lines:#?}"
        );
        assert_eq!(
            order,
            [
                "apertura",
                "architetto",
                "costruttore",
                "revisore",
                "architetto",
                "costruttore",
                "revisore",
                "moderatore",
                "lavoro",
                "architetto",
                "lavoro",
                "lavoro",
                "revisione",
                "lavoro",
                "lavoro",
                "lavoro",
                "revisione",
                "moderatore",
                "apprendimento"
            ]
        );
        assert!(
            fs::read_to_string(workspace.join("saluto.txt"))
                .unwrap()
                .contains("ciao a tutti")
        );
        let body = |index: usize| requests[index].1.as_str();
        // The Costruttore builds as the group's executor, with the moderator's task.
        assert!(
            body(8).contains("## Task 1 from the Moderatore\\nScrivi saluto.txt")
                && body(8).contains("QUESTION @Architetto"),
            "{}",
            body(8)
        );
        // The Architetto answers the question it was asked, and the answer reaches the Costruttore.
        assert!(body(9).contains("in che cartella scrivo?"), "{}", body(9));
        assert!(
            body(10).contains(
                "## Message for you in the group chat\\n@Architetto risponde: Nella radice della cartella di lavoro."
            ),
            "{}",
            body(10)
        );
        // The Revisore judges on the rerun check; a failed check sends the work back anyway.
        assert!(
            body(12).contains("FAILED cmd /c findstr ciao saluto.txt"),
            "{}",
            body(12)
        );
        assert!(
            body(13).contains("Il Revisore ha scritto: APPROVO: il file c'è.")
                && body(13)
                    .contains("controlli rieseguiti falliti: cmd /c findstr ciao saluto.txt"),
            "{}",
            body(13)
        );
        // The moderator decides with the passed check and the Revisore's verdict in view.
        assert!(
            body(17).contains("PASSED cmd /c findstr ciao saluto.txt")
                && body(17).contains("The Revisore's verdict on this report")
                && body(17).contains("APPROVO: findstr trova ciao."),
            "{}",
            body(17)
        );
        // The question that asks nothing goes back to the Costruttore, not to the Revisore.
        assert!(
            body(15).contains("DueAgenti did not send your QUESTION: it asks nothing"),
            "{}",
            body(15)
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("domanda senza domanda con un'azione"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("domanda senza domanda respinta"))
        );
        let state = job.collaboration.as_ref().unwrap();
        assert_eq!((state.questions, state.objections), (1, 1));
        assert!(state.posts.iter().any(|post| post.from == "Architetto"
            && post.to == "Costruttore"
            && post.text.contains("Nella radice")));
        // DueAgenti posts the outcome of the checks of each task reported done.
        let chat = chat::messages(&job.id, 0).unwrap();
        let posted: Vec<&str> = chat
            .iter()
            .filter(|m| m.place == "DueAgenti")
            .map(|m| m.reply.lines().next().unwrap_or_default())
            .collect();
        assert_eq!(
            posted,
            [
                "Controllo fallito · cmd /c findstr ciao saluto.txt",
                "Controllo superato · cmd /c findstr ciao saluto.txt"
            ]
        );
        assert!(
            chat.iter()
                .any(|m| m.agent == group::BUILDER && m.reply.starts_with("WRITE"))
        );
        // The question goes to the Architetto and its answer to the Costruttore; a task reported
        // done goes to the Revisore through DueAgenti's checks; the verdict goes back to the
        // Costruttore, and the decision to close to everyone.
        let route: Vec<(&str, &str, &str)> = chat
            .iter()
            .map(|m| (m.agent.as_str(), m.sender.as_str(), m.recipient.as_str()))
            .collect();
        let (moderator, builder, all) = (group::MODERATOR, group::BUILDER, chat::EVERYONE);
        let (architect, reviewer, checks) = (
            "Architetto · gruppo",
            "Revisore · gruppo",
            "DueAgenti · controlli",
        );
        assert_eq!(
            route,
            [
                (moderator, "", all),
                (architect, moderator, moderator),
                (builder, moderator, moderator),
                (reviewer, moderator, moderator),
                (architect, all, all),
                (builder, all, all),
                (reviewer, all, all),
                (moderator, all, builder),
                (builder, moderator, architect),
                (architect, builder, builder),
                (builder, architect, ""),
                (builder, "", reviewer),
                (checks, builder, reviewer),
                (reviewer, builder, builder),
                (builder, reviewer, ""),
                // The question that asks nothing stays with the Costruttore.
                (builder, "", ""),
                (builder, "", reviewer),
                (checks, builder, reviewer),
                (reviewer, builder, builder),
                (moderator, reviewer, all),
                ("Apprendimento", moderator, "")
            ]
        );
        for expected in [
            "Gruppo · moderatore fixture su Mac · voci fixture su Mac",
            "Costruttore · al gruppo · domanda",
            "Gruppo · Architetto risponde al Costruttore",
            "Gruppo · il Revisore esamina il lavoro",
            "Gruppo · il lavoro torna al Costruttore: un controllo rieseguito fallisce",
            "Moderatore · chiude · saluto.txt contiene ciao",
            "Completato · prove verificate",
        ] {
            assert!(
                lines.iter().any(|line| line.starts_with(expected)),
                "{expected}\n{lines:#?}"
            );
        }
    }

    /// The executor on the Mac keeps the file it read in view after its last actions are gone,
    /// and sees a reply DueAgenti could not run with the error, so it sends the work again.
    #[test]
    fn the_executor_keeps_what_it_read_and_sees_its_rejected_reply() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(
            workspace.join("dati.txt"),
            "riga uno\nriga due\nSEGRETO-42\n",
        )
        .unwrap();
        let lead = vec![
            r#"{"plan":["Copiare dati.txt"],"decision":"assign","task":{"goal":"Copia dati.txt in copia.txt","criteria":["copia.txt ha il segreto"],"checks":[{"program":"cmd","args":["/c","findstr","SEGRETO-42","copia.txt"]}]}}"#.to_owned(),
            r#"{"progress":{"satisfied":true,"progressing":true,"reason":"findstr trova il segreto"},"decision":"done","summary":"copia.txt è la copia."}"#.to_owned(),
        ];
        let executor = vec![
            r#"{"action":"read","path":"dati.txt"}"#.to_owned(),
            r#"{"action":"list","path":"."}"#.to_owned(),
            r#"{"action":"run","program":"cmd","args":["/c","echo","uno"]}"#.to_owned(),
            r#"{"action":"run","program":"cmd","args":["/c","echo","due"]}"#.to_owned(),
            r#"{"action":"edit","path":"copia.txt","content":"riga uno PEZZO-RESPINTO"}"#
                .to_owned(),
            "WRITE copia.txt\nriga uno\nriga due\nSEGRETO-42".to_owned(),
            "DONE copia.txt è la copia di dati.txt".to_owned(),
        ];
        let (base, seen) = fake_team(lead, executor);
        let mut job = Job::new(
            "Copia dati.txt in copia.txt".into(),
            group_settings(&workspace, &base, "collaboration"),
        );
        job.id = format!("test-collaborazione-letture-{}", std::process::id());
        let outcome = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {});
        let requests = seen.lock().unwrap().clone();
        let lines = history(&job.id).unwrap();
        let order: Vec<&str> = requests.iter().map(|(who, _)| *who).collect();
        assert!(
            outcome.is_ok() && job.status == Status::Completed,
            "{outcome:?}\n{order:?}\n{lines:#?}"
        );
        let executor: Vec<&str> = requests
            .iter()
            .filter(|(who, _)| *who == "esecutore")
            .map(|(_, body)| body.as_str())
            .collect();
        assert_eq!(executor.len(), 7);
        // Right after the read the result only says where the file is kept.
        assert!(
            executor[1].contains("Read done: dati.txt (the file as read returns it)")
                && executor[1].contains("=== dati.txt · the file as read returns it"),
            "{}",
            executor[1]
        );
        // Three actions later the read is out of the last actions, yet the file is still in view.
        assert!(
            executor[4].contains("Files you read in this task")
                && executor[4].contains("SEGRETO-42"),
            "{}",
            executor[4]
        );
        // The rejected reply comes back whole, with the error.
        assert!(
            executor[5].contains("DueAgenti did not run your reply above")
                && executor[5].contains("PEZZO-RESPINTO"),
            "{}",
            executor[5]
        );
    }

    #[test]
    fn the_reads_stay_until_their_file_changes_and_the_oldest_give_way() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.txt"), "uno").unwrap();
        fs::write(root.join("b.txt"), "due").unwrap();
        let mut reads = Reads::default();
        reads.keep(root, "a.txt", &Reads::part(None, None, None), "uno".into());
        reads.keep(
            root,
            "b.txt",
            &Reads::part(Some(3), Some(9), None),
            "due".into(),
        );
        // The same part read again takes the place of the first read.
        reads.keep(
            root,
            "./A.txt",
            &Reads::part(None, None, None),
            "uno".into(),
        );
        assert_eq!(reads.parts.len(), 2);
        let text = reads.text();
        assert!(text.contains("=== b.txt · lines 3-9\ndue"), "{text}");
        assert!(text.contains("do not read them again"), "{text}");
        // A file changed after its read is forgotten.
        fs::write(root.join("a.txt"), "uno, cambiato").unwrap();
        reads.refresh(root);
        assert_eq!(reads.parts.len(), 1);
        assert_eq!(reads.parts[0].path, "b.txt");
        // Past READ_MEMORY characters the oldest reads give way, never the newest.
        let big = "x".repeat(READ_MEMORY / 2);
        reads.keep(root, "b.txt", "lines 1-2", big.clone());
        reads.keep(root, "b.txt", "lines 3-4", big.clone());
        reads.keep(root, "b.txt", "lines 5-6", big);
        let parts: Vec<&str> = reads.parts.iter().map(|read| read.part.as_str()).collect();
        assert_eq!(parts, ["lines 3-4", "lines 5-6"]);
        assert_eq!(Reads::part(Some(10), None, None), "lines 10-end");
        assert_eq!(Reads::part(None, None, Some(400)), "from byte 400");
        assert!(Reads::default().text().is_empty());
    }

    #[test]
    fn actions_and_decisions_read_in_plain_italian() {
        assert_eq!(
            readable_reply(r#"{"action":"read","path":"src/lib.rs","from":1,"to":200}"#).as_deref(),
            Some("Legge src/lib.rs, righe 1–200")
        );
        assert_eq!(
            readable_reply("WRITE src/lib.rs\nfn a() {}\nfn b() {}").as_deref(),
            Some("Scrive src/lib.rs · 2 righe")
        );
        assert_eq!(
            readable_reply(r#"{"action":"run","program":"cargo","args":["test"]}"#).as_deref(),
            Some("Esegue cargo test")
        );
        assert_eq!(
            readable_reply("DONE ho scritto il file").as_deref(),
            Some("Fatto · ho scritto il file")
        );
        assert_eq!(
            readable_reply("QUESTION @Revisore basta? | penso di sì").as_deref(),
            Some("Domanda · @Revisore basta? | penso di sì")
        );
        assert!(readable_reply("Propongo due moduli.").is_none());
        assert!(reply_is_action(r#"{"action":"list","path":"."}"#));
        assert!(!reply_is_action("DONE fatto"));
        let decision = readable_decision(r#"{"plan":["Scrivere","Provare"],"decision":"assign","task":{"goal":"Scrivi saluto.txt","criteria":["contiene ciao"],"checks":[{"program":"cargo","args":["test"]}]},"message":"Seguo l'Architetto."}"#).unwrap();
        assert_eq!(
            decision,
            "Decisione: assegna un compito\nCompito: Scrivi saluto.txt\n· contiene ciao\nControlli: cargo test\nPiano:\n· Scrivere\n· Provare\n\nSeguo l'Architetto."
        );
        assert!(readable_decision("Decidiamo come procedere.").is_none());
    }

    #[test]
    fn the_raw_text_shows_files_with_their_lines_and_cargo_waits_for_the_project() {
        assert_eq!(
            raw_reply(r#"{"action":"write","path":"a.rs","content":"fn a() {}\nfn b() {}"}"#),
            "WRITE a.rs\nfn a() {}\nfn b() {}"
        );
        assert_eq!(
            raw_reply(r#"{"action":"edit","path":"a.rs","edits":[{"search":"a","replace":"b"}]}"#),
            "EDIT a.rs\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE"
        );
        assert_eq!(
            raw_reply(r#"{"action":"list","path":"."}"#),
            "{\n  \"action\": \"list\",\n  \"path\": \".\"\n}"
        );
        assert_eq!(
            raw_reply("Parto dal modulo dati."),
            "Parto dal modulo dati."
        );
        assert_eq!(
            readable_reply(r#"{"action":"list","path":"."}"#).as_deref(),
            Some("Guarda la cartella di lavoro")
        );
        assert_eq!(
            readable_reply(r#"{"action":"list","path":"src/"}"#).as_deref(),
            Some("Guarda la cartella src")
        );
        let dir = tempfile::tempdir().unwrap();
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        let refused = cargo_without_project(dir.path(), "cargo", &args(&["test", "--offline"]));
        assert!(
            refused
                .unwrap_err()
                .to_string()
                .contains("Nessun Cargo.toml")
        );
        assert!(cargo_without_project(dir.path(), "cargo", &args(&["new", "spesa"])).is_ok());
        assert!(
            cargo_without_project(
                dir.path(),
                "cargo",
                &args(&["test", "--manifest-path", "x/Cargo.toml"])
            )
            .is_ok()
        );
        assert!(cargo_without_project(dir.path(), "cmd", &args(&["/c", "dir"])).is_ok());
        fs::write(dir.path().join("Cargo.toml"), "[package]").unwrap();
        assert!(cargo_without_project(dir.path(), "cargo", &args(&["test"])).is_ok());
        // A file already among the reads is not repeated among the recent checks.
        let mut job = Job::new(
            "Copia dati.txt".into(),
            group_settings(dir.path(), "http://127.0.0.1:1", "collaboration"),
        );
        job.checks = vec![
            "ESTRATTO dati.txt\nriga uno".into(),
            "cargo test passato".into(),
        ];
        let text = task_state(&mut job, &["dati.txt".into()]);
        assert!(
            !text.contains("ESTRATTO dati.txt")
                && text.contains("## Recent checks\ncargo test passato"),
            "{text}"
        );
        assert!(task_state(&mut job, &[]).contains("ESTRATTO dati.txt"));
    }

    #[test]
    fn the_group_modes_are_named_in_italian() {
        assert_eq!(WorkMode::parse("gruppo").unwrap(), WorkMode::Group);
        assert_eq!(WorkMode::parse(" Riunione").unwrap(), WorkMode::Meeting);
        assert!(WorkMode::Group.group() && WorkMode::Meeting.group());
        assert!(!WorkMode::Collaboration.group() && WorkMode::Collaboration.collaborates());
        assert!(!WorkMode::Team.collaborates());
        let saved: Settings = serde_json::from_value(json!({"workspace":".","base":"http://127.0.0.1:1","qwen":"q","gpt":"g","effort":"low","max_reviews":1,"allow_process":false,"allow_web":false,"mode":"meeting"})).unwrap();
        assert_eq!(saved.mode, WorkMode::Meeting);
        assert!(
            WorkMode::parse("assemblea")
                .unwrap_err()
                .to_string()
                .contains("gruppo, riunione")
        );
    }
}
