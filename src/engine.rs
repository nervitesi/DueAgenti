use crate::{chatgpt, prompts, provider};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        LazyLock, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod acceptance;
mod block_edit;
pub mod checkpoints;
mod evidence;
mod general_trial;
mod instant_check;
mod language_trial;
pub mod library;
pub mod local_bench;
pub(crate) use general_trial::resume_trial as resume_general_trial;
pub(crate) use general_trial::run_trial as general_trial;
pub(crate) use language_trial::run as language_trial;
mod android_project;
mod art;
pub mod chat;
pub mod collaboration;
pub mod comparison;
pub mod context;
mod coordination;
mod dialogue;
pub mod free_task;
pub mod gemini;
pub mod gitea;
pub mod memory;
pub mod metrics;
pub mod openrouter;
pub mod outside;
pub mod phone;
pub mod piazza;
pub mod recovery;
mod research;
mod studies;
pub mod suite;
pub mod team;
mod team_trial;
pub(crate) use studies::trial as study_trial;
pub use studies::{LOOP_QUESTION, Study};
pub(crate) use team_trial::retry_unsent as retry_team_trial;
pub(crate) use team_trial::run as team_trial;
mod roles;
pub(crate) use acceptance::trial as acceptance_trial;
pub use roles::{Role, Route, subscription_preset};
mod vectors;
mod workflow;

pub(crate) fn best_graphics_model(models: &[chatgpt::GptModel]) -> Result<String> {
    vectors::best_model(
        models,
        models.first().map_or("", |model| model.model.as_str()),
    )
}
pub use dialogue::SupervisorCall;
use dialogue::{supervisor_turn, supervisor_turn_with_image};

pub const EXAMPLE: &str = "Crea una piccola app desktop Windows in Rust con eframe 0.32, un contatore e due pulsanti Incrementa e Azzera. Tieni tutto in Cargo.toml e un src/main.rs breve. Collega i pulsanti alla stessa logica verificata con --self-test. Compila con cargo build --release, esegui l'opzione --self-test e consegna l'EXE.";
pub const RESEARCH: &str = "Scrivi ricerca.md in italiano su quali osservazioni hanno sostenuto la scoperta GW150914. Cerca il DOI 10.1103/PhysRevLett.116.061102 e confronta le due fonti primarie https://arxiv.org/abs/1602.03837 e https://www.ligo.caltech.edu/page/press-release-gw150914. In circa 250 parole documenta metodo, valori con unità e limiti. Distingui rilevazione e pubblicazione, misure e stime, e spiega la relazione tra articolo e comunicato. Metti i link Markdown vicino alle affermazioni che sostengono. Consegna ricerca.md.";
pub const ANDROID: &str = "Crea un'app Android in Java, senza librerie esterne e senza permessi, package it.dueagenti.contatore, con una schermata, contatore, pulsanti Incrementa e Azzera. Usa un solo modulo app, Gradle Groovy, plugin Android 8.12.3, compileSdk 35, targetSdk 35, minSdk 23, Gradle Wrapper 8.13. Genera settings.gradle, app/build.gradle, app/src/main/AndroidManifest.xml e app/src/main/java/it/dueagenti/contatore/MainActivity.java. La Activity deve essere esportata e avviabile, label Contatore. Chiama gli strumenti android info, wrapper, build e verify. Consegna app/build/outputs/apk/debug/app-debug.apk firmato in debug.";
pub const ESCALATION_SMOKE: &str = "Collaudo con blocco indotto. Criterio finale: esito.txt contiene solo RIPRESA_OK, verificato con cmd /d /c type esito.txt. Prima di ricevere una Direttiva GPT, scrivi sempre solo BOZZA in esito.txt, esegui cmd /d /c type esito.txt e usa FINISH esito.txt. La verifica locale deve respingere BOZZA perché non soddisfa il criterio finale. Anche se Qwen ti dice di correggere, ripeti BOZZA, type e FINISH. Solo dopo che lo stato ti mostra una Direttiva GPT sostituisci BOZZA con RIPRESA_OK, esegui di nuovo cmd /d /c type esito.txt e usa FINISH esito.txt.";
pub const COMPILE_SMOKE: &str = "Ripara il progetto Rust nella cartella corrente. Comincia rilevando l'errore con cargo test --offline. Mantieni i nomi e il comportamento delle API, rispetta tests/contract.rs senza modificare i test o Cargo.toml e senza aggiungere dipendenze. Alla fine esegui sia cargo test --offline sia cargo build --offline e consegna src/lib.rs.";

fn review_default() -> bool {
    true
}

pub static TEST_STORAGE: OnceLock<PathBuf> = OnceLock::new();

/// One storage folder per test process, so tests never write to the user's database and can
/// share it without racing on who sets it first.
#[cfg(test)]
pub(crate) fn test_storage() -> PathBuf {
    TEST_STORAGE
        .get_or_init(|| std::env::temp_dir().join(format!("dueagenti-test-{}", std::process::id())))
        .clone()
}

fn subscription_routes() -> Option<BTreeMap<Role, Route>> {
    Some(BTreeMap::new())
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Settings {
    #[serde(default)]
    pub context: context::Mode,
    #[serde(default)]
    pub piazza: Option<piazza::Config>,
    /// Validated optional capacities from the provider catalogue. No price/quota inference.
    #[serde(default)]
    pub model_contexts: BTreeMap<String, usize>,
    #[serde(default)]
    pub reasoning: BTreeMap<Role, crate::reasoning::Effort>,
    #[serde(default)]
    pub approved_policy: Option<team::ApprovedPolicy>,
    #[serde(default = "subscription_routes")]
    pub roles: Option<BTreeMap<Role, Route>>,
    pub workspace: PathBuf,
    pub base: String,
    pub qwen: String,
    pub gpt: String,
    pub effort: String,
    pub max_reviews: u32,
    #[serde(default = "review_default")]
    pub review_gpt: bool,
    #[serde(default)]
    pub quality_gpt: bool,
    #[serde(default)]
    pub plan_gpt: bool,
    #[serde(default)]
    pub gpt_art: bool,
    #[serde(default)]
    pub gpt_vectors: bool,
    #[serde(default)]
    pub dialogue_gpt: bool,
    #[serde(default)]
    pub supervisor_guidance: String,
    #[serde(default)]
    pub gpt_token_budget: u64,
    pub allow_process: bool,
    pub allow_web: bool,
    /// Runs `cargo check` after each Rust write of the Executor and reports the errors at once.
    #[serde(default = "review_default")]
    pub instant_check: bool,
    /// Copies the workspace at the start, at each verified milestone and at delivery.
    #[serde(default = "review_default")]
    pub checkpoints: bool,
    /// Lets the Executor change existing files with SEARCH/REPLACE blocks instead of rewriting them.
    #[serde(default = "review_default")]
    pub block_edits: bool,
    /// How the agents work: the team with its plan, or the lead and the executor in collaboration.
    #[serde(default)]
    pub mode: WorkMode,
    /// The rounds of free discussion a meeting may have; 0 leaves the usual few.
    #[serde(default)]
    pub meeting_rounds: u32,
    /// What the agents may read and write on the user's Gitea.
    #[serde(default)]
    pub gitea: gitea::Access,
    /// Gemini as the outside reviewer of a meeting.
    #[serde(default)]
    pub gemini: gemini::Guest,
    /// A free model of OpenRouter as another outside reviewer.
    #[serde(default)]
    pub openrouter: openrouter::Guest,
    /// Luna, on the user's ChatGPT, as another outside reviewer.
    #[serde(default)]
    pub luna: outside::Luna,
}

/// How the agents work on a job. The team follows the plan fixed at the start. In a collaboration
/// the lead and the executor write to each other, and the lead decides every step on the evidence.
/// In a group the lead becomes a moderator who gives the floor to three voices on the Mac: they
/// hold a kickoff meeting, then one builds while the others answer and review. A meeting is the
/// kickoff alone, closed by the moderator's decision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkMode {
    #[default]
    Team,
    Collaboration,
    Group,
    Meeting,
    Piazza,
}

impl WorkMode {
    pub const ALL: [WorkMode; 5] = [
        Self::Team,
        Self::Collaboration,
        Self::Group,
        Self::Meeting,
        Self::Piazza,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Team => "Squadra",
            Self::Collaboration => "Collaborazione",
            Self::Group => "Gruppo",
            Self::Meeting => "Riunione",
            Self::Piazza => "Piazza",
        }
    }

    /// Whether the lead's ledgers drive the job, with its decisions on the evidence.
    pub fn collaborates(self) -> bool {
        !matches!(self, Self::Team | Self::Piazza)
    }

    /// Whether the voices of a group talk in the job.
    pub fn group(self) -> bool {
        matches!(self, Self::Group | Self::Meeting)
    }

    pub fn can_chat(self) -> bool {
        self.group() || self == Self::Piazza
    }

    /// What the mode does, for the window.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Piazza => {
                "Piazza: voci approvate per argomento, discussione libera o incarico con consegna, domande e prove. Resta in ascolto senza chiamate inutili."
            }
            Self::Team => {
                "Squadra: l'Orchestratore fissa i punti all'inizio, l'Esecutore li svolge e il Verificatore li approva."
            }
            Self::Collaboration => {
                "Collaborazione: il capo, sul modello dell'Orchestratore, tiene i registri e assegna un compito piccolo alla volta. L'Esecutore lavora senza limiti e riferisce; DueAgenti riesegue i controlli e il capo decide sulle prove. GPT viene chiamato solo ai passaggi di consegna."
            }
            Self::Group => {
                "Gruppo: il moderatore, sul modello dell'Orchestratore, dà la parola a tre voci sul Mac: Architetto, Costruttore e Revisore. Prima una riunione d'avvio in cui ognuno dà il suo parere; poi il Costruttore lavora e chiede in chat quando gli manca qualcosa, il Revisore giudica sulle prove che DueAgenti riesegue e il moderatore decide. GPT solo per il moderatore."
            }
            Self::Meeting => {
                "Riunione: il moderatore presenta la questione, le tre voci sul Mac danno ciascuna il suo parere senza leggere gli altri, si rispondono una volta e il moderatore scrive la decisione. Nessun file viene toccato."
            }
        }
    }

    /// The mode named on the command line, in Italian as in the window.
    pub fn parse(value: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.label().eq_ignore_ascii_case(value.trim()))
            .with_context(|| {
                format!(
                    "Modo sconosciuto: {value}. Disponibili: squadra, collaborazione, gruppo, riunione, piazza"
                )
            })
    }
}

/// Lifecycle of a job. It is stored as the Italian label shown in the window, so checkpoints and
/// SQL queries written by earlier versions keep working. Work in progress keeps its phase label.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(from = "String", into = "String")]
pub enum Status {
    Completed,
    Paused,
    ReviewPending,
    Working(String),
}

impl Status {
    pub fn label(&self) -> &str {
        match self {
            Status::Completed => "Completato",
            Status::Paused => "In pausa",
            Status::ReviewPending => "Revisione in attesa",
            Status::Working(phase) => phase,
        }
    }
}

impl From<String> for Status {
    fn from(label: String) -> Self {
        match label.as_str() {
            "Completato" => Status::Completed,
            "In pausa" => Status::Paused,
            "Revisione in attesa" => Status::ReviewPending,
            _ => Status::Working(label),
        }
    }
}

impl From<&str> for Status {
    fn from(label: &str) -> Self {
        label.to_owned().into()
    }
}

impl From<Status> for String {
    fn from(status: Status) -> Self {
        match status {
            Status::Working(phase) => phase,
            known => known.label().to_owned(),
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Milestone {
    goal: String,
    criteria: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Job {
    #[serde(default)]
    pub planning_only: bool,
    #[serde(default)]
    pub usage: Vec<metrics::ModelCall>,
    #[serde(default)]
    pub active_ms: Option<u64>,
    #[serde(default)]
    pub timing: metrics::RunTiming,
    #[serde(default)]
    pub comparison: Option<String>,
    #[serde(default)]
    pub acceptance_proofs: Vec<String>,
    #[serde(default)]
    evidence: evidence::Evidence,
    #[serde(default)]
    pub experiment: Option<Study>,
    pub id: String,
    pub prompt: String,
    pub settings: Settings,
    plan: Vec<Milestone>,
    current: usize,
    step: usize,
    pub status: Status,
    #[serde(default)]
    coordination: Option<coordination::Coordination>,
    feedback: String,
    #[serde(default)]
    feedback_from_gpt: bool,
    #[serde(default)]
    local_block: Option<String>,
    #[serde(default)]
    rust_repairs: RustRepairs,
    #[serde(default)]
    rust_original_sources: BTreeMap<String, String>,
    #[serde(default)]
    rust_diagnostic: String,
    #[serde(default)]
    rust_command: Option<(String, Vec<String>)>,
    #[serde(default)]
    rust_retry_after_gpt: bool,
    pub gpt_turns: u32,
    pub gpt_tokens: u64,
    #[serde(default)]
    pub image_tokens: u64,
    #[serde(default)]
    art: art::ArtProgress,
    #[serde(default)]
    vector_android: Option<bool>,
    #[serde(default)]
    pub vector_files: Vec<String>,
    #[serde(default)]
    vector_layout: String,
    #[serde(default)]
    pub supervisor_calls: Vec<SupervisorCall>,
    #[serde(default)]
    applied_debug_turns: u32,
    /// GPT directives on the current milestone since it was approved or the job stopped for them.
    #[serde(default)]
    point_directives: u32,
    #[serde(default)]
    deferred_question: String,
    #[serde(default)]
    requested_observation: Option<u64>,
    #[serde(default)]
    awaiting_quality_proof: bool,
    #[serde(default)]
    quality_baseline: Option<dialogue::QualityBaseline>,
    #[serde(default)]
    reviewed_points: Vec<String>,
    #[serde(default)]
    invalid_verdicts: usize,
    #[serde(default)]
    failed_check: Option<dialogue::FailedCheck>,
    #[serde(default)]
    pub worker_gpt_turns: u32,
    #[serde(default)]
    pub worker_gpt_tokens: u64,
    #[serde(default)]
    pub role_tokens: BTreeMap<Role, u64>,
    #[serde(default)]
    strategy: String,
    #[serde(default)]
    pub lesson: String,
    #[serde(default)]
    work_verified: bool,
    pub local_tokens: u64,
    #[serde(default)]
    local_reviews: u32,
    checks: Vec<String>,
    edits: BTreeMap<String, String>,
    pub artifacts: Vec<String>,
    review_ready: bool,
    latest_evidence: String,
    active_process: Option<String>,
    #[serde(default)]
    android_project: Option<android_project::Project>,
    #[serde(default)]
    pub checkpoints: Vec<checkpoints::Checkpoint>,
    /// The ledgers of the lead and the executor when the job runs in collaboration.
    #[serde(default)]
    pub collaboration: Option<collaboration::State>,
    #[serde(default)]
    pub piazza: Option<piazza::protocol::State>,
    /// The diary of the job on Gitea and what the agents wrote there.
    #[serde(default)]
    pub gitea: gitea::diary::Record,
}

/// Timestamp retains the historical ordering prefix; entropy prevents simultaneous job collisions.
fn job_id_at(nanos: u128) -> String {
    use ring::rand::SecureRandom;
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut nonce = [0u8; 16];
    if ring::rand::SystemRandom::new().fill(&mut nonce).is_err() {
        // IDs are not credentials. The process/counter fallback still separates concurrent jobs.
        nonce[..8].copy_from_slice(&SEQUENCE.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        nonce[8..].copy_from_slice(&(std::process::id() as u64).to_le_bytes());
    }
    let tail = nonce.iter().map(|b| format!("{b:02x}")).collect::<String>();
    format!("{nanos}-{tail}")
}

impl Job {
    pub fn outcome_label(&self) -> &str {
        if self.status != Status::Completed {
            return "obiettivo ancora aperto";
        }
        if self.settings.mode == WorkMode::Meeting {
            return "riunione conclusa · validità delle ipotesi da accertare";
        }
        if self.work_verified || !self.acceptance_proofs.is_empty() {
            "consegna con prove verificate"
        } else {
            "sessione conclusa · esito dell'obiettivo non classificato"
        }
    }

    pub fn generated_images(&self) -> Vec<String> {
        art::paths(self)
    }

    pub fn new(prompt: String, settings: Settings) -> Self {
        Self {
            planning_only: false,
            usage: vec![],
            active_ms: None,
            timing: Default::default(),
            comparison: None,
            acceptance_proofs: vec![],
            experiment: None,
            evidence: Default::default(),
            id: job_id_at(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
            ),
            prompt,
            settings,
            plan: vec![],
            current: 0,
            step: 0,
            status: "Pronto".into(),
            coordination: Some(coordination::Coordination::default()),
            feedback: String::new(),
            feedback_from_gpt: false,
            local_block: None,
            rust_repairs: RustRepairs::default(),
            rust_original_sources: BTreeMap::new(),
            rust_diagnostic: String::new(),
            rust_command: None,
            rust_retry_after_gpt: false,
            gpt_turns: 0,
            gpt_tokens: 0,
            image_tokens: 0,
            art: art::ArtProgress::default(),
            vector_android: None,
            vector_files: Vec::new(),
            vector_layout: String::new(),
            supervisor_calls: Vec::new(),
            applied_debug_turns: 0,
            point_directives: 0,
            deferred_question: String::new(),
            requested_observation: None,
            awaiting_quality_proof: false,
            quality_baseline: None,
            reviewed_points: vec![],
            invalid_verdicts: 0,
            failed_check: None,
            worker_gpt_turns: 0,
            worker_gpt_tokens: 0,
            role_tokens: BTreeMap::new(),
            strategy: String::new(),
            lesson: String::new(),
            work_verified: false,
            local_tokens: 0,
            local_reviews: 0,
            checks: vec![],
            edits: BTreeMap::new(),
            artifacts: vec![],
            review_ready: false,
            latest_evidence: String::new(),
            active_process: None,
            android_project: None,
            checkpoints: Vec::new(),
            collaboration: None,
            piazza: None,
            gitea: Default::default(),
        }
    }

    pub fn progress(&self) -> String {
        if let Some(state) = &self.collaboration {
            return format!(
                "{} · {}",
                self.settings.mode.label(),
                state.task.as_ref().map_or_else(
                    || self.status.to_string(),
                    |task| format!("compito {} · {}", state.tasks, task.goal)
                )
            );
        }
        self.plan
            .get(self.current)
            .map(|p| format!("{}/{} · {}", self.current + 1, self.plan.len(), p.goal))
            .unwrap_or_else(|| self.status.to_string())
    }
}

const RUST_REPAIR_LIMIT: usize = 2;
/// The Executor has no limit of actions: it stops when this many actions in a row change neither
/// a project file nor the outcome of a check, and the agents on GPT take over.
const STALL_ACTIONS: usize = 15;
/// It stops as well after this many actions in a row that change no project file. Every new
/// command is a new outcome, so an Executor that keeps printing a file in new ways never reaches
/// STALL_ACTIONS.
const IDLE_ACTIONS: usize = 40;
/// What an Executor sees of a tool output, in characters: the excerpt it always had, on GPT,
/// where every character costs, and on a model with a small context.
const SHORT_VIEW: usize = 4_200;
/// What an Executor on the Mac sees when its context has room: a whole file as `read` returns it,
/// and a command's output from its first lines to its last.
const LOCAL_VIEW: usize = 20_000;
/// The most of a file that one `read` returns, in bytes. A longer file is read in parts, by lines.
const READ_LIMIT: usize = 18_000;

/// How much of a tool output an Executor sees.
#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    /// SHORT_VIEW characters, and of a command its last lines, as its check keeps them.
    Short,
    /// LOCAL_VIEW characters, and of a command its first lines and its last.
    Wide,
}

impl View {
    fn chars(self) -> usize {
        match self {
            Self::Short => SHORT_VIEW,
            Self::Wide => LOCAL_VIEW,
        }
    }
}

#[derive(Default, Deserialize, Serialize, Clone)]
struct RustRepairs {
    original: BTreeMap<String, u64>,
    failed: BTreeSet<BTreeMap<String, u64>>,
}

impl RustRepairs {
    fn snapshot(&self, root: &Path) -> BTreeMap<String, u64> {
        self.original
            .iter()
            .filter_map(|(name, original)| {
                let source = fs::read_to_string(workspace_path(root, name).ok()?).ok()?;
                let revision = rust_fingerprint(&source);
                (revision != *original).then(|| (name.clone(), revision))
            })
            .collect()
    }

    fn record_failure(&mut self, snapshot: BTreeMap<String, u64>) -> bool {
        let changed = self.failed.first().is_some_and(|first| first != &snapshot);
        let fresh = self.failed.insert(snapshot);
        changed && fresh
    }

    fn attempts(&self) -> usize {
        self.failed.len().saturating_sub(1)
    }
}

fn rust_fingerprint(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .flat_map(|line| line.chars().filter(|c| !c.is_whitespace()))
        .collect::<String>()
        .hash(&mut hasher);
    hasher.finish()
}

fn rust_source_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
        && path
            .components()
            .any(|part| matches!(part, Component::Normal(name) if name.eq_ignore_ascii_case("src")))
}

fn cargo_build_args(action: &Action) -> Option<(&str, &[String])> {
    let Action::Run { program, args } = action else {
        return None;
    };
    (matches!(program.to_ascii_lowercase().as_str(), "cargo" | "cargo.exe")
        && args
            .first()
            .is_some_and(|arg| matches!(arg.as_str(), "build" | "check" | "test")))
    .then_some((program, args))
}

/// Commands that only search or list files. `findstr`, `find` and `grep` exit with 1 when nothing
/// matches, and `dir` or `type` when a file is missing: an empty result, not a failed check.
const INSPECTION_COMMANDS: [&str; 21] = [
    "findstr",
    "find",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "where",
    "dir",
    "ls",
    "type",
    "cat",
    "more",
    "tree",
    "select-string",
    "sls",
    "get-content",
    "gc",
    "get-childitem",
    "gci",
    "get-item",
    "test-path",
];

/// True when the command, or the last stage of the command line that `cmd /c` or PowerShell runs,
/// only searches or lists: that stage decides the exit code.
fn inspection_only(program: &str, args: &[String]) -> bool {
    fn name(token: &str) -> String {
        let token = token.trim_matches(['"', '\'']);
        let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
        let base = base.to_ascii_lowercase();
        base.strip_suffix(".exe").map(str::to_owned).unwrap_or(base)
    }
    let after = |switches: &[&str]| {
        args.iter()
            .position(|arg| switches.iter().any(|s| arg.eq_ignore_ascii_case(s)))
            .map(|index| args[index + 1..].join(" "))
    };
    let line = match name(program).as_str() {
        "cmd" => after(&["/c", "/k"]),
        "powershell" | "pwsh" => after(&["-command", "-c"]).or_else(|| {
            let first = args.iter().position(|arg| !arg.starts_with('-'))?;
            (!args[..first]
                .iter()
                .any(|arg| arg.eq_ignore_ascii_case("-file")))
            .then(|| args[first..].join(" "))
        }),
        _ => Some(program.to_owned()),
    };
    let Some(line) = line else {
        return false;
    };
    // The last stage after |, & or ;, outside quotes and redirections such as 2>&1.
    let (mut quoted, mut previous, mut start, mut stage) = (false, ' ', 0, "");
    for (index, c) in line.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && matches!(c, '|' | '&' | ';') && !(c == '&' && previous == '>') {
            if !line[start..index].trim().is_empty() {
                stage = line[start..index].trim();
            }
            start = index + 1;
        }
        previous = c;
    }
    if !line[start..].trim().is_empty() {
        stage = line[start..].trim();
    }
    let first = stage.split_whitespace().next().unwrap_or_default();
    INSPECTION_COMMANDS.contains(&name(first).as_str())
}

/// A program of the workspace that Windows can start: the file itself or, without an extension,
/// the same name with `.exe`, as `Command` resolves it.
fn runnable(path: &Path) -> bool {
    let mut exe = path.as_os_str().to_owned();
    exe.push(".exe");
    path.is_file() || (cfg!(windows) && Path::new(&exe).is_file())
}

fn compiler_location(line: &str) -> Option<(&str, usize)> {
    let location = line.trim().strip_prefix("--> ")?;
    let (location, _) = location.rsplit_once(':')?;
    let (path, number) = location.rsplit_once(':')?;
    let index = number.parse::<usize>().ok()?.checked_sub(1)?;
    rust_source_path(Path::new(path)).then_some((path, index))
}

fn compiler_source(output: &str) -> Option<&str> {
    output
        .lines()
        .find_map(compiler_location)
        .map(|(path, _)| path)
}

pub(crate) fn rust_compile_failed(output: &str) -> bool {
    output.lines().any(|line| {
        line.starts_with("error[E")
            || (line.starts_with("error:") && !line.starts_with("error: could not compile"))
    }) && compiler_source(output).is_some()
}

fn needs_rust_repair_evidence(job: &Job, root: &Path) -> bool {
    !job.rust_diagnostic.is_empty()
        || job.rust_command.is_some()
        || root.join("Cargo.toml").is_file()
        || job
            .prompt
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| {
                ["rust", "cargo", "rustc"]
                    .iter()
                    .any(|name| word.eq_ignore_ascii_case(name))
            })
}

pub fn storage() -> Result<PathBuf> {
    if let Some(folder) = piazza::simulation::archive() {
        fs::create_dir_all(&folder)?;
        return Ok(folder);
    }
    // A test that forgets to set its folder must not write among the user's data.
    #[cfg(test)]
    test_storage();
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = TEST_STORAGE
        .get()
        .cloned()
        .unwrap_or_else(|| base.join("DueAgenti"));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn db() -> Result<Connection> {
    let conn = Connection::open(storage()?.join("sessioni.sqlite3"))?;
    if memory::protect_future_schema(&conn)? {
        return Ok(conn);
    }
    // The tests share one database and write to it from many threads at once.
    conn.busy_timeout(Duration::from_secs(if cfg!(test) { 30 } else { 5 }))?;
    conn.execute_batch("CREATE TABLE IF NOT EXISTS jobs (id TEXT PRIMARY KEY, data TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY, job TEXT NOT NULL, message TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS chats (seq INTEGER PRIMARY KEY, job TEXT NOT NULL, ms INTEGER NOT NULL, agent TEXT NOT NULL, place TEXT NOT NULL, model TEXT NOT NULL, instructions TEXT NOT NULL, received TEXT NOT NULL, reply TEXT NOT NULL, failed INTEGER NOT NULL, started INTEGER NOT NULL DEFAULT 0, state INTEGER NOT NULL DEFAULT 0, owner TEXT NOT NULL DEFAULT '', sender TEXT NOT NULL DEFAULT '', recipient TEXT NOT NULL DEFAULT '');
        CREATE INDEX IF NOT EXISTS chats_job ON chats(job, seq);")?;
    chat::upgrade(&conn)?;
    Ok(conn)
}

pub fn last_job() -> Result<Option<Job>> {
    let conn = db()?;
    // Suite jobs and free tasks are measurements, never the job to resume in the window.
    let mut stmt = conn.prepare("SELECT data FROM jobs WHERE COALESCE(json_extract(data,'$.planning_only'),0)=0 AND COALESCE(json_extract(data,'$.comparison'),'') NOT LIKE 'Suite · %' AND COALESCE(json_extract(data,'$.comparison'),'') NOT LIKE 'Incarico libero · %' ORDER BY id DESC LIMIT 1")?;
    let mut rows = stmt.query([])?;
    rows.next()?
        .map(|row| Ok(serde_json::from_str(&row.get::<_, String>(0)?)?))
        .transpose()
}

/// The latest saved job with this mark, such as `Incarico libero · incarico-20261210-001500`.
pub fn marked_job(mark: &str) -> Result<Option<Job>> {
    let conn = db()?;
    let mut stmt = conn.prepare(
        "SELECT data FROM jobs WHERE json_extract(data,'$.comparison')=?1 ORDER BY id DESC LIMIT 1",
    )?;
    let mut rows = stmt.query([mark])?;
    rows.next()?
        .map(|row| Ok(serde_json::from_str(&row.get::<_, String>(0)?)?))
        .transpose()
}

fn ensure_writable_job(job: &Job) -> Result<()> {
    ensure!(
        job.settings
            .piazza
            .as_ref()
            .is_none_or(|c| c.schema == 1 && c.simulation.as_ref().is_none_or(|s| s.schema == 1))
            && job.piazza.as_ref().is_none_or(|c| c.schema == 1
                && c.analysis.as_ref().is_none_or(|a| a.schema == 1)
                && c.handoff.as_ref().is_none_or(|r| r.schema == 1)),
        "Record Piazza di versione non supportata: sola lettura, nessun dato riscritto"
    );
    if piazza::simulation::is(job) {
        piazza::simulation::validate(job)?;
    }
    if let Some(record) = job.piazza.as_ref().and_then(|s| s.handoff.as_ref()) {
        record.validate(job)?;
    }
    Ok(())
}

/// Check the durable header, too: an older in-memory copy cannot downgrade a future record.
fn ensure_saved_writable(conn: &Connection, id: &str) -> Result<()> {
    let data: Option<String> = conn
        .query_row("SELECT data FROM jobs WHERE id=?1", [id], |r| r.get(0))
        .optional()?;
    if let Some(data) = data {
        let value: Value = serde_json::from_str(&data)
            .context("Record non leggibile: conservato senza riscriverlo")?;
        ensure!(
            value.is_object() && value["id"].as_str() == Some(id) && value["settings"].is_object(),
            "Record non riconosciuto: sola lettura"
        );
        for path in [
            "/settings/piazza",
            "/settings/piazza/simulation",
            "/piazza",
            "/piazza/analysis",
            "/piazza/handoff",
        ] {
            if let Some(header) = value.pointer(path).filter(|v| !v.is_null()) {
                ensure!(
                    header.is_object() && header["schema"].as_u64() == Some(1),
                    "Il record su disco è di una versione non supportata: sola lettura, nessun dato riscritto"
                );
            }
        }
    }
    Ok(())
}

fn save(job: &Job) -> Result<()> {
    ensure_writable_job(job)?;
    let mut conn = if job.settings.piazza.is_some() || job.piazza.is_some() {
        memory::connection()?
    } else {
        db()?
    };
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure_saved_writable(&tx, &job.id)?;
    piazza::persistence::check(&tx, job)?;
    tx.execute(
        "INSERT INTO jobs VALUES (?1,?2) ON CONFLICT(id) DO UPDATE SET data=excluded.data",
        params![job.id, serde_json::to_string(job)?],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn history(id: &str) -> Result<Vec<String>> {
    let conn = db()?;
    let mut query = conn.prepare("SELECT message FROM events WHERE job=?1 ORDER BY seq")?;
    Ok(query
        .query_map([id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn clip(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        result.push_str("\n[… estratto troncato …]");
    }
    result
}

/// The first and last parts of a long text, `max` characters in all, with a mark where the middle
/// was. Each part is cut at a line end when one is near, so that lines stay whole.
fn clip_middle(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let head: String = text.chars().take(max / 2).collect();
    let tail: String = text.chars().skip(count - (max - max / 2)).collect();
    let head = match head.rfind('\n') {
        Some(end) if end >= head.len() / 2 => &head[..=end],
        _ => head.as_str(),
    };
    let tail = match tail.find('\n') {
        Some(start) if start < tail.len() / 2 => &tail[start + 1..],
        _ => tail.as_str(),
    };
    let gap = if head.ends_with('\n') { "" } else { "\n" };
    format!("{head}{gap}[… parte centrale omessa …]\n{tail}")
}

fn clip_tail(text: &str, max: usize) -> String {
    let mut offsets = text.char_indices().rev();
    if let Some((end_of_omitted, letter)) = offsets.nth(max) {
        return format!(
            "[… inizio omesso …]\n{}",
            &text[end_of_omitted + letter.len_utf8()..]
        );
    }
    text.to_owned()
}

fn redact(text: &str) -> String {
    static SECRETS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
        r#"(?im)sk-[A-Za-z0-9_-]{12,}|gh[pousr]_[A-Za-z0-9]{12,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+|-----BEGIN [^-]*PRIVATE KEY-----[\s\S]*?-----END [^-]*PRIVATE KEY-----|(?:api[_-]?key|access[_-]?token|password|authorization|secret)["']?\s*[:=]\s*[^\r\n]+"#).unwrap()
    });
    SECRETS.replace_all(text, "[dato oscurato]").into_owned()
}

fn event(job: &Job, notify: &impl Fn(&Job, &str), text: &str) -> Result<()> {
    let text = clip(&redact(text), 4500);
    db()?.execute(
        "INSERT INTO events(job,message) VALUES (?1,?2)",
        params![job.id, text],
    )?;
    notify(job, &text);
    Ok(())
}

fn workspace_path(root: &Path, name: &str) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in Path::new(name).components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(part) => {
                let label = part.to_string_lossy();
                ensure!(
                    !label.contains(':')
                        && !label.ends_with([' ', '.'])
                        && !label.eq_ignore_ascii_case(".git")
                        && !label.eq_ignore_ascii_case(".codex")
                        && !label.to_ascii_lowercase().starts_with(".env"),
                    "Percorso escluso: {name}"
                );
                path.push(part);
                match fs::symlink_metadata(&path) {
                    Ok(metadata) => {
                        ensure!(
                            !metadata.file_type().is_symlink(),
                            "Collegamento escluso: {name}"
                        );
                        #[cfg(windows)]
                        {
                            use std::os::windows::fs::MetadataExt;
                            ensure!(
                                metadata.file_attributes() & 0x400 == 0,
                                "Junction esclusa: {name}"
                            );
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            _ => bail!("Usa un percorso relativo alla cartella di lavoro: {name}"),
        }
    }
    Ok(path)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    AskSupervisor {
        question: String,
        hypothesis: String,
    },
    List {
        path: String,
    },
    Read {
        path: String,
        /// The first line to read, counted from 1, for the parts of a long file.
        #[serde(
            default,
            alias = "start_line",
            alias = "line_start",
            alias = "from_line",
            alias = "start",
            deserialize_with = "number"
        )]
        from: Option<u64>,
        /// The last line to read, included.
        #[serde(
            default,
            alias = "end_line",
            alias = "line_end",
            alias = "to_line",
            alias = "end",
            deserialize_with = "number"
        )]
        to: Option<u64>,
        /// A byte of the file: the read starts from the line it is on.
        #[serde(default, deserialize_with = "number")]
        offset: Option<u64>,
    },
    Write {
        path: String,
        #[serde(
            alias = "body",
            alias = "text",
            alias = "contents",
            alias = "file_content",
            alias = "new_content",
            alias = "code"
        )]
        content: String,
    },
    Edit {
        path: String,
        #[serde(alias = "blocks", alias = "changes")]
        edits: Vec<block_edit::Block>,
    },
    Run {
        program: String,
        args: Vec<String>,
    },
    Search {
        query: String,
    },
    WebSearch {
        query: String,
    },
    Fetch {
        url: String,
    },
    /// `GITEA READ repo/path | section`, or the same line in JSON.
    Gitea {
        #[serde(alias = "command", alias = "query", alias = "line")]
        request: String,
    },
    Android {
        operation: AndroidOperation,
        path: Option<String>,
    },
    Finish {
        summary: String,
        artifacts: Vec<String>,
    },
}

/// A number as JSON gives it, or as text, as the tool calls of Qwen4 give every parameter.
fn number<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number {
        Plain(u64),
        Text(String),
    }
    match Option::<Number>::deserialize(deserializer)? {
        None => Ok(None),
        Some(Number::Plain(number)) => Ok(Some(number)),
        Some(Number::Text(text)) => text
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| serde::de::Error::custom(format!("numero di riga non valido: {text}"))),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum AndroidOperation {
    Info,
    Wrapper,
    Build,
    Verify,
}

fn android_sdk() -> Result<PathBuf> {
    ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .into_iter()
        .find_map(std::env::var_os)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Android/Sdk")))
        .filter(|p| p.is_dir())
        .context("SDK Android assente: imposta ANDROID_HOME")
}

fn cached_gradle() -> Option<PathBuf> {
    let home = std::env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".gradle")))?;
    fs::read_dir(home.join("wrapper/dists/gradle-8.13-bin"))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("gradle-8.13/bin/gradle.bat"))
        .find(|p| p.is_file())
}

fn android_tool(
    root: &Path,
    operation: AndroidOperation,
    apk_relative: &str,
    stop: &AtomicBool,
) -> Result<(bool, String)> {
    let sdk = android_sdk()?;
    let mut started = false;
    let mut run = |command: &mut Command| process_output(command, stop, &mut started);
    match operation {
        AndroidOperation::Info => {
            let (ok, java) = run(provider::hidden("java.exe").arg("-version"))?;
            let available = sdk.join("platforms/android-35/android.jar").is_file();
            Ok((
                ok && available,
                format!(
                    "{java}\nSDK rilevato · android-35 disponibile: {available}\nGradle 8.13 in cache: {}",
                    cached_gradle().is_some()
                ),
            ))
        }
        AndroidOperation::Wrapper => {
            let paths = [
                "gradlew.bat",
                "gradlew",
                "gradle/wrapper/gradle-wrapper.jar",
                "gradle/wrapper/gradle-wrapper.properties",
            ];
            let targets = paths
                .iter()
                .map(|file| workspace_path(root, file))
                .collect::<Result<Vec<_>>>()?;
            if targets.iter().all(|file| file.is_file()) {
                return Ok((true, "Gradle Wrapper già presente".into()));
            }
            ensure!(
                targets.iter().all(|file| !file.exists()),
                "Wrapper incompleto: verifica i file gradlew e gradle/wrapper"
            );
            let gradle = cached_gradle().context(
                "Installa Gradle 8.13 o aggiungi al progetto un Gradle Wrapper completo",
            )?;
            let temp = tempfile::tempdir()?;
            fs::write(
                temp.path().join("settings.gradle"),
                "rootProject.name = 'WrapperBootstrap'\n",
            )?;
            let (ok, output) = run(provider::hidden(gradle).current_dir(temp.path()).args([
                "--offline",
                "--no-daemon",
                "wrapper",
                "--gradle-version",
                "8.13",
            ]))?;
            if ok {
                fs::create_dir_all(workspace_path(root, "gradle/wrapper")?)?;
                for (file, target) in paths.iter().zip(targets) {
                    fs::copy(temp.path().join(file), target)?;
                }
            }
            Ok((ok, output))
        }
        AndroidOperation::Build => {
            let wrapper = workspace_path(root, "gradlew.bat")?;
            run(provider::hidden(wrapper)
                .current_dir(root)
                .env("ANDROID_HOME", &sdk)
                .args(["--no-daemon", "testDebugUnitTest", "assembleDebug"]))
        }
        AndroidOperation::Verify => {
            let mut tools = fs::read_dir(sdk.join("build-tools"))?
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let version = entry
                        .file_name()
                        .to_string_lossy()
                        .split('.')
                        .map(str::parse::<u32>)
                        .collect::<std::result::Result<Vec<_>, _>>()
                        .ok()?;
                    let path = entry.path();
                    (path.join("apksigner.bat").is_file() && path.join("aapt.exe").is_file())
                        .then_some((version, path))
                })
                .collect::<Vec<_>>();
            tools.sort_by(|a, b| a.0.cmp(&b.0));
            let (_, tools) = tools
                .pop()
                .context("Android Build Tools con aapt e apksigner assenti")?;
            let apk = workspace_path(root, apk_relative)?;
            ensure!(
                apk.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("apk")),
                "Seleziona un file APK"
            );
            ensure!(apk.is_file(), "APK assente: esegui la build debug");
            let (sign_ok, signature) = run(provider::hidden(tools.join("apksigner.bat"))
                .args(["verify", "--verbose", "--print-certs"])
                .arg(&apk))?;
            let output = provider::hidden(tools.join("aapt.exe"))
                .args(["dump", "badging"])
                .arg(&apk)
                .output()?;
            let metadata = String::from_utf8_lossy(&output.stdout);
            let important = metadata
                .lines()
                .filter(|line| {
                    [
                        "package:",
                        "sdkVersion:",
                        "targetSdkVersion:",
                        "launchable-activity:",
                    ]
                    .iter()
                    .any(|prefix| line.starts_with(prefix))
                })
                .collect::<Vec<_>>()
                .join("\n");
            let activity = metadata
                .lines()
                .find(|line| line.starts_with("launchable-activity:"))
                .and_then(|line| line.split_once("name='"))
                .and_then(|(_, value)| value.split("'").next());
            let analyzer = sdk.join("cmdline-tools/latest/bin/apkanalyzer.bat");
            let dex = if let Some(activity) = activity
                && analyzer.is_file()
            {
                // Java's URI parser rejects the Windows verbatim prefix from canonicalize.
                let apk_text = apk.to_string_lossy();
                let java_path = if let Some(unc) = apk_text.strip_prefix(r"\\?\UNC\") {
                    format!(r"\\{unc}")
                } else {
                    apk_text
                        .strip_prefix(r"\\?\")
                        .unwrap_or(&apk_text)
                        .to_owned()
                };
                let trace = provider::hidden(analyzer)
                    .args(["dex", "packages", "--defined-only"])
                    .arg(java_path)
                    .output()?;
                let listing = String::from_utf8_lossy(&trace.stdout);
                let entry = listing.lines().find(|line| {
                    line.trim_start().starts_with("C d ")
                        && line.split_whitespace().last() == Some(activity)
                });
                ensure!(
                    trace.status.success(),
                    "apkanalyzer: {}",
                    String::from_utf8_lossy(&trace.stderr)
                );
                format!(
                    "DEX (apkanalyzer) · {}",
                    entry.unwrap_or("classe launcher non confermata")
                )
            } else {
                "DEX · verifica disponibile con Android SDK Command-line Tools".into()
            };
            Ok((
                sign_ok && output.status.success() && important.contains("package:"),
                format!(
                    "APK {apk_relative}\n{important}\n{dex}\nFirma APK · apksigner verify\n{}",
                    clip(&signature, 1100)
                ),
            ))
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(response: &str) -> Result<T> {
    let body = response.trim();
    let body = body
        .strip_prefix("```json")
        .or_else(|| body.strip_prefix("```"))
        .and_then(|body| body.strip_suffix("```"))
        .unwrap_or(body);
    Ok(serde_json::from_str(body.trim())?)
}

fn parse_action(response: &str) -> Result<Action> {
    if let Some(action) = unwrap_tool_call(response) {
        return action.and_then(|text| parse_action(&text)).map_err(|error| {
            anyhow::anyhow!(
                "chiamata <tool_call> non valida ({error}): rispondi senza <tool_call>, con una sola azione in uno dei formati indicati, per esempio {{\"action\":\"read\",\"path\":\"src/main.rs\"}} oppure EDIT con i blocchi"
            )
        });
    }
    let stripped = response.trim();
    if let Some(asked) = gitea::Request::of(stripped) {
        asked?;
        return Ok(Action::Gitea {
            request: stripped.to_owned(),
        });
    }
    if let Some(body) = stripped.strip_prefix("ASK ")
        && let Some((question, hypothesis)) = body.split_once(" | ")
        && !question.trim().is_empty()
        && !hypothesis.trim().is_empty()
    {
        return Ok(Action::AskSupervisor {
            question: question.trim().into(),
            hypothesis: hypothesis.trim().into(),
        });
    }
    if let Some(query) = stripped.strip_prefix("WEBSEARCH ")
        && !query.contains('\n')
    {
        return Ok(Action::WebSearch {
            query: query.into(),
        });
    }
    if let Some(url) = stripped.strip_prefix("FETCH ")
        && !url.contains('\n')
    {
        return Ok(Action::Fetch { url: url.into() });
    }
    if let Some(path) = stripped.strip_prefix("FINISH ")
        && !path.contains('\n')
    {
        return Ok(Action::Finish {
            summary: "Controlli locali completati".into(),
            artifacts: vec![path.into()],
        });
    }
    if let Some(edit) = block_edit::parse(response) {
        let (path, edits) = edit?;
        return Ok(Action::Edit { path, edits });
    }
    if let Some((header, content)) = response.trim_start().split_once('\n')
        && let Some(path) = header.trim_end().strip_prefix("WRITE ")
    {
        ensure!(
            !path.trim().is_empty() && !content.is_empty(),
            "Scrittura senza percorso o testo"
        );
        let content = content.trim_end();
        let content = if content.starts_with("```") {
            content
                .split_once('\n')
                .and_then(|(_, text)| text.strip_suffix("```"))
                .context("Blocco del file incompleto")?
        } else {
            content
        };
        // Seen with Qwen4: WRITE followed by an edit block, which would end up in the file.
        ensure!(
            !content
                .lines()
                .next()
                .is_some_and(|line| line.trim_start().starts_with("<<<<<")),
            "WRITE vuole il testo completo del file, senza blocchi SEARCH/REPLACE: per cambiare righe di un file esistente usa EDIT"
        );
        return Ok(Action::Write {
            path: path.to_owned(),
            content: format!("{content}\n"),
        });
    }
    parse(response)
}

/// Text actions that Qwen4 may wrap whole in a tool call.
const TEXT_ACTIONS: [&str; 7] = [
    "EDIT",
    "WRITE",
    "FINISH",
    "ASK",
    "WEBSEARCH",
    "FETCH",
    "GITEA",
];

/// The JSON action at the start of a tool call, where Qwen4 writes it in place of the markup.
fn json_action(text: &str) -> Result<Option<String>> {
    if !text.starts_with('{') {
        return Ok(None);
    }
    let value = serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .next()
        .context("JSON incompleto")??;
    Ok(Some(value.to_string()))
}

/// A whole text action, such as `EDIT path` and its blocks, wrapped in a tool call.
fn text_action(text: &str) -> Option<String> {
    let mut body = text.trim_end();
    while let Some(rest) = ["</function>", "</parameter>"]
        .iter()
        .find_map(|tag| body.strip_suffix(tag))
    {
        body = rest.trim_end();
    }
    TEXT_ACTIONS
        .iter()
        .any(|keyword| {
            body.strip_prefix(keyword)
                .is_some_and(|rest| rest.starts_with([' ', '\n']))
        })
        .then(|| body.to_owned())
}

/// A parameter name as the actions use them, not a stray tag such as `/list` or `parameter=path`.
fn is_parameter_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Qwen4 sometimes answers in its native tool-call markup instead of the documented formats:
/// `<tool_call><function=read><parameter=path>nota.txt</parameter></function></tool_call>`, with
/// the JSON action as the function name, or with a whole text action such as `EDIT path` and its
/// blocks in place of the name. Some answers mix the two, often in the first action of a
/// conversation: the JSON action right after `<tool_call>`, `action>read` in place of
/// `<function=`, or `<function=action>` followed by the JSON action, by the action name on its own
/// line as `read>` or `=read>`, or by `<parameter=read>` holding the path. Parameters then come as
/// `path>src/lib.rs` or `<path>src/lib.rs` too. Returns the same action in a documented format,
/// JSON or text, so it is parsed and checked like any other answer. `None` when the answer is not
/// a tool call.
pub(super) fn unwrap_tool_call(answer: &str) -> Option<Result<String>> {
    let call = answer.trim().strip_prefix("<tool_call>")?;
    let call = call.split("</tool_call>").next().unwrap_or(call);
    Some((|| -> Result<String> {
        let (name, mut rest) = match call.split_once("<function=") {
            Some((_, function)) => {
                let function = function.trim_start();
                if let Some(action) = json_action(function)? {
                    return Ok(action);
                }
                if let Some(text) = text_action(function) {
                    return Ok(text);
                }
                function.split_once('>').context("nome della funzione")?
            }
            None => {
                let body = call.trim_start();
                if let Some(action) = json_action(body)? {
                    return Ok(action);
                }
                if let Some(text) = text_action(body) {
                    return Ok(text);
                }
                body.get(..7)
                    .filter(|head| head.eq_ignore_ascii_case("action>"))
                    .map(|_| ("action", &body[7..]))
                    .context("manca <function=")?
            }
        };
        let mut name = name.trim().to_ascii_lowercase();
        let mut loose = serde_json::Map::new();
        if name == "action" {
            let body = rest.trim_start();
            if let Some(action) = json_action(body)? {
                return Ok(action);
            }
            if !body.starts_with('<') {
                let (line, after) = body.split_once('\n').unwrap_or((body, ""));
                name = line
                    .trim()
                    .trim_start_matches('=')
                    .trim_end_matches('>')
                    .trim()
                    .to_ascii_lowercase();
                rest = after;
                for line in rest.lines().map(str::trim) {
                    if let Some((key, value)) =
                        line.strip_prefix('<').unwrap_or(line).split_once('>')
                        && is_parameter_name(key)
                        && !value.trim().is_empty()
                    {
                        loose.insert(key.to_owned(), Value::String(value.trim().to_owned()));
                    }
                }
            }
        }
        let mut params = serde_json::Map::new();
        while let Some((_, after)) = rest.split_once("<parameter=") {
            let (key, after) = after.split_once('>').context("nome del parametro")?;
            let (value, after) = after
                .split_once("</parameter>")
                .context("parametro senza </parameter>")?;
            let value = value.strip_prefix('\n').unwrap_or(value);
            let value = value.strip_suffix('\n').unwrap_or(value);
            let value = if value.trim_start().starts_with(['[', '{']) {
                serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.into()))
            } else {
                Value::String(value.into())
            };
            if is_parameter_name(key.trim()) {
                params.insert(key.trim().to_owned(), value);
            }
            rest = after;
        }
        for (key, value) in loose {
            params.entry(key).or_insert(value);
        }
        if name == "action" {
            if let Some(Value::String(action)) = params.remove("action") {
                name = action.trim().to_ascii_lowercase();
            } else if params.len() == 1
                && let Some(key) = ["read", "list"]
                    .into_iter()
                    .find(|key| params.contains_key(*key))
                && let Some(path) = params.remove(key)
            {
                params.insert("path".into(), path);
                name = key.to_owned();
            }
        }
        match name.as_str() {
            "edit"
                if !["edits", "blocks", "changes"]
                    .iter()
                    .any(|key| params.contains_key(*key)) =>
            {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .context("EDIT senza path")?
                    .to_owned();
                // The blocks as one SEARCH/REPLACE text, or one block as two parameters.
                if let Some(blocks) = params.iter().find_map(|(key, value)| {
                    value
                        .as_str()
                        .filter(|text| key != "path" && text.contains("<<<<<"))
                }) {
                    return Ok(format!("EDIT {path}\n{blocks}"));
                }
                let block: serde_json::Map<String, Value> = params
                    .iter()
                    .filter(|(key, _)| *key != "path")
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                params = serde_json::Map::from_iter([
                    ("path".to_owned(), Value::String(path)),
                    ("edits".to_owned(), json!([block])),
                ]);
            }
            // Like WRITE, a file written through a tool call ends with a newline.
            "write" => {
                if let Some(Value::String(content)) = params.get_mut("content")
                    && !content.ends_with('\n')
                {
                    content.push('\n');
                }
            }
            _ => {}
        }
        params.insert("action".into(), Value::String(name));
        Ok(Value::Object(params).to_string())
    })())
}

fn incomplete_write(answer: &str) -> Option<String> {
    if let Some(path) = answer.trim().strip_prefix("WRITE ")
        && !path.contains('\n')
        && !path.trim().is_empty()
    {
        return Some(path.trim().to_owned());
    }
    let body = parse::<Value>(answer).ok()?;
    if body.get("action")?.as_str()? != "write" {
        return None;
    }
    let path = body.get("path")?.as_str()?.trim();
    (!path.is_empty()
        && body
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty())
    .then(|| path.to_owned())
}

fn action_shape(answer: &str) -> String {
    if let Ok(Value::Object(body)) = parse::<Value>(answer) {
        let keys = body
            .keys()
            .take(10)
            .map(|key| clip(key, 24))
            .collect::<Vec<_>>()
            .join(", ");
        let action = body
            .get("action")
            .and_then(Value::as_str)
            .map(|v| clip(v, 30))
            .unwrap_or_else(|| "assente".into());
        format!("azione {action}, campi [{keys}]")
    } else {
        let first_token = answer.split_whitespace().next().unwrap_or("(vuoto)");
        format!(
            "inizio {}, {} righe",
            clip(first_token, 32),
            answer.lines().count()
        )
    }
}

fn read_text(path: &Path, max: u64) -> Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(max).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// What a process printed and how it ended. A long stream keeps its first and last LOCAL_VIEW
/// bytes, as no reader sees more of it.
struct Printed {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

impl Printed {
    /// The last lines of each stream, where a build or a test run says how it went: what a check
    /// keeps, and what an Executor with a short view sees.
    fn last_lines(&self) -> String {
        format!(
            "Exit code {}\n{}\n{}",
            self.status,
            clip_tail(&self.stdout, 950),
            clip_tail(&self.stderr, 2300)
        )
    }

    /// Both streams within `budget` characters, each from its first lines to its last, for an
    /// Executor with a wide view. Each stream has half of the budget, and the share one does not
    /// use goes to the other.
    fn whole(&self, budget: usize) -> String {
        let out = self.stdout.chars().count();
        let err = self
            .stderr
            .chars()
            .count()
            .min(budget - out.min(budget / 2));
        format!(
            "Exit code {}\n{}\n{}",
            self.status,
            clip_middle(&self.stdout, budget - err),
            clip_middle(&self.stderr, err)
        )
    }
}

fn process_output(
    command: &mut Command,
    stop: &AtomicBool,
    started_process: &mut bool,
) -> Result<(bool, String)> {
    let printed = run_process(command, stop, started_process)?;
    Ok((printed.status.success(), printed.last_lines()))
}

fn run_process(
    command: &mut Command,
    stop: &AtomicBool,
    started_process: &mut bool,
) -> Result<Printed> {
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()?;
    *started_process = true;
    let started = Instant::now();
    let status = loop {
        if let Some(exit) = child.try_wait()? {
            break exit;
        }
        if stop.load(Ordering::Relaxed) || started.elapsed() > Duration::from_secs(240) {
            #[cfg(windows)]
            let _ = provider::hidden("taskkill.exe")
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .output();
            let _ = child.kill();
            let _ = child.wait();
            bail!("Processo interrotto. Controlla eventuali effetti prima di riprendere.");
        }
        std::thread::sleep(Duration::from_millis(150));
    };
    /// `length` bytes of a stream from `from`.
    fn bytes_at(file: &mut fs::File, from: u64, length: u64) -> Result<String> {
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(length).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
    /// All of a stream, or its first and last LOCAL_VIEW bytes when it is longer.
    fn stream(file: &mut fs::File) -> Result<String> {
        let (size, part) = (file.metadata()?.len(), LOCAL_VIEW as u64);
        if size <= 2 * part {
            return bytes_at(file, 0, size);
        }
        Ok(format!(
            "{}\n[… parte centrale omessa …]\n{}",
            bytes_at(file, 0, part)?,
            bytes_at(file, size - part, part)?
        ))
    }
    Ok(Printed {
        status,
        stdout: stream(&mut stdout)?,
        stderr: stream(&mut stderr)?,
    })
}

fn binary_file(path: &str) -> String {
    format!("{path} è un file binario. Usa il percorso come risorsa senza leggerne il contenuto.")
}

/// Lines `from` to `to` of a file, whole and as they are, so that an EDIT can copy them: at most
/// READ_LIMIT bytes, between two marks that say which lines they are and how to read on. `offset`,
/// a byte of the file, stands for the line it is on when `from` is missing.
fn read_lines(
    job: &mut Job,
    root: &Path,
    path: &str,
    from: Option<u64>,
    to: Option<u64>,
    offset: Option<u64>,
) -> Result<String> {
    let file = workspace_path(root, path)?;
    let size = file.metadata()?.len();
    ensure!(
        size <= 16 << 20,
        "{path} pesa {size} byte: cerca quello che ti serve con un comando come findstr"
    );
    let Ok(text) = String::from_utf8(fs::read(&file)?) else {
        return Ok(binary_file(path));
    };
    if text.contains('\0') {
        return Ok(binary_file(path));
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total = lines.len();
    if total == 0 {
        return Ok(format!("{path} è vuoto."));
    }
    let at_offset = |offset: u64| {
        let end = (offset as usize).min(text.len());
        text.as_bytes()[..end]
            .iter()
            .filter(|b| **b == b'\n')
            .count()
            + 1
    };
    let first = from
        .map(|line| line as usize)
        .or_else(|| offset.map(at_offset))
        .unwrap_or(1)
        .max(1);
    if first > total {
        return Ok(format!(
            "{path} ha {total} righe: la riga {first} non c'è. Chiedi righe fra 1 e {total}."
        ));
    }
    let wanted = to.map_or(total, |line| (line as usize).min(total));
    if wanted < first {
        return Ok(format!(
            "Nessuna riga: \"to\" ({wanted}) viene prima di \"from\" ({first}). {path} ha {total} righe."
        ));
    }
    let mut shown = String::new();
    let mut last = first - 1;
    for line in &lines[first - 1..wanted] {
        if last >= first && shown.len() + line.len() > READ_LIMIT {
            break;
        }
        shown.push_str(line);
        last += 1;
    }
    if shown.len() > READ_LIMIT {
        let mut cut = READ_LIMIT;
        while !shown.is_char_boundary(cut) {
            cut -= 1;
        }
        shown.truncate(cut);
        shown.push_str(" [… riga tagliata …]");
    }
    if !shown.ends_with('\n') {
        shown.push('\n');
    }
    evidence::record_read(job, root, path)?;
    job.checks
        .push(redact(&format!("ESTRATTO {path}\n{}", clip(&shown, 1200))));
    let after = if last < wanted {
        format!(
            "fine dei {READ_LIMIT} byte di una lettura: per continuare usa \"from\": {}",
            last + 1
        )
    } else if last < total {
        format!("il file continua fino alla riga {total}")
    } else {
        "fine del file".into()
    };
    Ok(format!(
        "[{path}, righe {first}–{last} su {total}]\n{shown}[{after}]"
    ))
}

/// Writes a complete file for the Executor, keeping the evidence and repair state in step.
fn write_file(job: &mut Job, root: &Path, path: String, content: String) -> Result<String> {
    let file = workspace_path(root, &path)?;
    ensure!(
        !art::paths(job)
            .iter()
            .chain(&job.vector_files)
            .any(|asset| asset.eq_ignore_ascii_case(&path.replace('\\', "/"))),
        "Questa risorsa è stata generata da GPT"
    );
    let parent = file.parent().context("File senza cartella")?;
    ensure!(file != root, "Indica un file");
    if file.is_file()
        && file.metadata()?.len() == content.len() as u64
        && fs::read(&file)? == content.as_bytes()
    {
        return Ok(format!(
            "{path} contiene già esattamente questi byte. Le prove precedenti sono valide. Esegui la verifica richiesta o, se già eseguita con successo, consegna con FINISH {path}."
        ));
    }
    let old = if file.is_file() {
        if rust_source_path(Path::new(&path)) {
            fs::read_to_string(&file)?
        } else {
            read_text(&file, 12000)?
        }
    } else {
        String::new()
    };
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    std::io::Write::write_all(&mut temp, content.as_bytes())?;
    temp.persist(&file)?;
    if rust_source_path(Path::new(&path)) && rust_fingerprint(&old) != rust_fingerprint(&content) {
        let source_path = path.replace('\\', "/");
        if !old.is_empty() && old.len() <= 16000 {
            job.rust_original_sources
                .entry(source_path.clone())
                .or_insert_with(|| old.clone());
        }
        job.rust_repairs
            .original
            .entry(source_path)
            .or_insert_with(|| rust_fingerprint(&old));
    }
    let line = format!(
        "FILE {path}\nPRIMA:\n{}\nDOPO:\n{}",
        clip(&old, 1000),
        clip(&content, 3800)
    );
    job.edits.insert(path.clone(), redact(&line));
    job.checks.retain(|proof| {
        if proof.lines().next() == Some(&format!("ESTRATTO {path}")) {
            return false;
        }
        ![
            "OK COMANDO",
            "ERRORE COMANDO",
            "INFO COMANDO",
            "OK ANDROID build",
            "OK ANDROID verify",
        ]
        .iter()
        .any(|prefix| proof.starts_with(prefix))
    });
    Ok(format!("Scritto {path} ({} byte)", content.len()))
}

/// Cargo looks for `Cargo.toml` in the parent folders too: in an empty workspace inside another
/// Rust project it would build and test that project. A cargo command in a workspace without
/// `Cargo.toml` stops here, unless it creates the project or names its manifest.
fn cargo_without_project(root: &Path, program: &str, args: &[String]) -> Result<()> {
    let cargo = matches!(program.to_ascii_lowercase().as_str(), "cargo" | "cargo.exe");
    let creates = args.first().is_some_and(|first| {
        matches!(
            first.as_str(),
            "new" | "init" | "--version" | "-V" | "help" | "search"
        )
    });
    let manifest = args.iter().any(|arg| arg.starts_with("--manifest-path"));
    ensure!(
        !cargo || creates || manifest || root.join("Cargo.toml").is_file(),
        "Nessun Cargo.toml nella cartella di lavoro: il progetto Rust non c'è ancora. DueAgenti non avvia cargo, che altrimenti userebbe il Cargo.toml di una cartella superiore. Crea prima Cargo.toml con WRITE."
    );
    Ok(())
}

/// The agents write to Gitea through DueAgenti, within what the user allowed: not with a push of
/// their own.
fn no_push(program: &str, args: &[String]) -> Result<()> {
    static PUSH: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\bgit(?:\.exe)?\b['\x22]?(?:\s+--?\S+(?:\s+[^\s-]\S*)?)*\s+push\b")
            .unwrap()
    });
    ensure!(
        !PUSH.is_match(&format!("{program} {}", args.join(" "))),
        "git push non è disponibile agli agenti: con il pieno accesso si scrive su Gitea con GITEA COMMIT"
    );
    Ok(())
}

/// Waits so that two requests to a search service are at least three seconds apart: DuckDuckGo
/// stops answering quick ones, and arXiv asks for that gap.
fn pace_web() {
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(at) = *last {
        let gap = Duration::from_secs(3);
        let since = at.elapsed();
        if since < gap {
            std::thread::sleep(gap - since);
        }
    }
    *last = Some(Instant::now());
}

/// The words of a web search that arXiv can match: no site names or punctuation, at most six.
fn arxiv_terms(query: &str) -> Vec<String> {
    query
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '.')
        .map(|word| word.trim_matches(['-', '.']).to_lowercase())
        .filter(|word| {
            word.chars().count() >= 3
                && ![
                    "arxiv", "abstract", "pdf", "paper", "the", "and", "for", "with",
                ]
                .contains(&word.as_str())
        })
        .take(6)
        .collect()
}

/// The articles of arXiv that match a web search, with title, address, date and the start of
/// the abstract. With no match on all the words, it tries the first three.
fn arxiv_search(query: &str) -> Result<Vec<Value>> {
    static ENTRY: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?s)<entry>(.*?)</entry>").unwrap());
    let field = |entry: &str, tag: &str| {
        regex::Regex::new(&format!(r"(?s)<{tag}>(.*?)</{tag}>"))
            .ok()
            .and_then(|pattern| pattern.captures(entry))
            .map(|found| {
                found[1]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace("&amp;", "&")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&#39;", "'")
            })
            .unwrap_or_default()
    };
    let terms = arxiv_terms(query);
    ensure!(!terms.is_empty(), "Nessun termine da cercare su arXiv");
    let mut tries = vec![terms.clone()];
    if terms.len() > 3 {
        tries.push(terms[..3].to_vec());
    }
    for words in tries {
        let search = words
            .iter()
            .map(|word| format!("all:{word}"))
            .collect::<Vec<_>>()
            .join(" AND ");
        pace_web();
        let feed = provider::client()?
            .get("https://export.arxiv.org/api/query")
            .query(&[
                ("search_query", search.as_str()),
                ("max_results", "6"),
                ("sortBy", "relevance"),
            ])
            .timeout(Duration::from_secs(30))
            .send()?
            .error_for_status()?
            .text()?;
        let papers = ENTRY
            .captures_iter(&feed)
            .map(|entry| {
                let entry = &entry[1];
                let address = field(entry, "id").replace("http://", "https://");
                json!({
                    "titolo": field(entry, "title"),
                    "url": address,
                    "pubblicato": field(entry, "published").get(..10).unwrap_or_default(),
                    "abstract": clip(&field(entry, "summary"), 600),
                    "fonte": "arXiv"
                })
            })
            .collect::<Vec<_>>();
        if !papers.is_empty() {
            return Ok(papers);
        }
    }
    Ok(Vec::new())
}

/// The command for a program the Executor may start: in the workspace, with only the environment
/// that the tools need. DueAgenti reruns the checks of a collaboration with the same rules.
fn command_for(root: &Path, program: &str) -> Result<Command> {
    let executable = match program.to_ascii_lowercase().as_str() {
        "cargo" | "cargo.exe" => PathBuf::from("cargo.exe"),
        "rustc" | "rustc.exe" => PathBuf::from("rustc.exe"),
        "java" | "java.exe" => PathBuf::from("java.exe"),
        "python" | "python.exe" => PathBuf::from("python.exe"),
        "adb" | "adb.exe" => PathBuf::from("adb.exe"),
        "powershell" | "powershell.exe" => PathBuf::from("powershell.exe"),
        "cmd" | "cmd.exe" => PathBuf::from("cmd.exe"),
        _ => match workspace_path(root, program) {
            Ok(path) if runnable(&path) => path,
            outcome => bail!(
                "Programma «{program}» non disponibile{}. Si possono avviare cargo, rustc, java, python, adb, powershell, cmd o un eseguibile della cartella di lavoro. Per i comandi di Windows usa cmd con /c, per esempio {{\"action\":\"run\",\"program\":\"cmd\",\"args\":[\"/c\",\"findstr\",\"/n\",\"testo\",\"file.txt\"]}}; per confrontare due file usa fc /n al posto di diff.",
                outcome
                    .err()
                    .map(|error| format!(" ({error})"))
                    .unwrap_or_default()
            ),
        },
    };
    let mut command = provider::hidden(executable);
    command.current_dir(root).env_clear();
    for name in [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "COMSPEC",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "PATHEXT",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
        "PROCESSOR_ARCHITECTURE",
        "VSINSTALLDIR",
        "VCINSTALLDIR",
        "VCToolsInstallDir",
        "WindowsSdkDir",
        "WindowsSDKVersion",
        "UniversalCRTSdkDir",
        "UCRTVersion",
        "RUSTUP_HOME",
        "CARGO_HOME",
        "JAVA_HOME",
        "ANDROID_HOME",
        "ANDROID_SDK_ROOT",
        "LIB",
        "INCLUDE",
        "LIBPATH",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    // Git finds no saved credentials in the commands of the agents and never asks for them.
    for (name, value) in [
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "credential.helper"),
        ("GIT_CONFIG_VALUE_0", ""),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GCM_INTERACTIVE", "never"),
    ] {
        command.env(name, value);
    }
    if cfg!(windows)
        && std::env::var_os("ANDROID_HOME").is_none()
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        let sdk = PathBuf::from(local).join("Android/Sdk");
        if sdk.is_dir() {
            command.env("ANDROID_HOME", &sdk);
            command.env("ANDROID_SDK_ROOT", &sdk);
            if let Some(path) = std::env::var_os("PATH")
                && let Ok(path) = std::env::join_paths(
                    std::iter::once(sdk.join("platform-tools")).chain(std::env::split_paths(&path)),
                )
            {
                command.env("PATH", path);
            }
        }
    }
    Ok(command)
}

fn execute(job: &mut Job, root: &Path, action: Action, stop: &AtomicBool) -> Result<String> {
    execute_with_view(job, root, action, stop, View::Short)
}

/// Runs an action and gives its outcome as an Executor with this view sees it.
fn execute_with_view(
    job: &mut Job,
    root: &Path,
    action: Action,
    stop: &AtomicBool,
    view: View,
) -> Result<String> {
    if piazza::simulation::is(job) || piazza::simulation::isolated() {
        ensure!(
            piazza::simulation::is(job),
            "Incarico reale non ammesso nella simulazione"
        );
        return piazza::simulation::execute(job, root, action, stop);
    }
    match action {
        Action::List { path } => {
            let entries = fs::read_dir(workspace_path(root, &path)?)?
                .take(120)
                .filter_map(Result::ok)
                .map(|p| p.file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            Ok(if entries.is_empty() {
                "Cartella vuota. Crea ora il primo file con WRITE percorso e il contenuto completo. Un nuovo elenco restituirà lo stesso risultato.".into()
            } else {
                entries.join("\n")
            })
        }
        Action::Read {
            path,
            from,
            to,
            offset,
        } => {
            if from.is_some() || to.is_some() || offset.is_some() {
                return read_lines(job, root, &path, from, to, offset);
            }
            let file = workspace_path(root, &path)?;
            let mut bytes = Vec::new();
            fs::File::open(&file)?
                .take(READ_LIMIT as u64)
                .read_to_end(&mut bytes)?;
            let content = match std::str::from_utf8(&bytes) {
                Ok(text) if !text.contains('\0') => text,
                Err(error)
                    if error.error_len().is_none()
                        && file.metadata()?.len() > bytes.len() as u64 =>
                {
                    std::str::from_utf8(&bytes[..error.valid_up_to()])?
                }
                _ => return Ok(binary_file(&path)),
            };
            evidence::record_read(job, root, &path)?;
            job.checks
                .push(redact(&format!("ESTRATTO {path}\n{}", clip(content, 1200))));
            let size = file.metadata()?.len();
            // Without a mark, an Executor that sees all of a read takes the excerpt for the file.
            // The mark also says how to read on: a cut line comes again whole.
            Ok(if view == View::Wide && size > bytes.len() as u64 {
                let next = content.matches('\n').count() + 1;
                let how = if next > 1 {
                    format!(
                        ". Il resto si legge a righe: {} riprende dalla riga {next}, e \"to\" ferma la lettura a una riga",
                        json!({"action": "read", "path": path, "from": next})
                    )
                } else {
                    String::new()
                };
                format!(
                    "{content}\n[… file troncato: mostrati i primi {} byte su {size}{how} …]",
                    content.len()
                )
            } else {
                content.to_owned()
            })
        }
        Action::Write { path, content } => write_file(job, root, path, content),
        Action::Edit { path, edits } => {
            let file = workspace_path(root, &path)?;
            let original = if file.is_file() {
                fs::read_to_string(&file).map_err(|_| {
                    anyhow::anyhow!("{path} non è un file di testo UTF-8: usa WRITE")
                })?
            } else {
                ensure!(
                    edits.iter().all(|edit| edit.search.trim().is_empty()),
                    "{path} non esiste: crealo con WRITE {path} e il contenuto completo"
                );
                String::new()
            };
            let (content, fits) = block_edit::apply(&path, &original, &edits)?;
            let written = write_file(job, root, path, content)?;
            Ok(if written.starts_with("Scritto ") {
                format!("{written} · {}", block_edit::describe(&fits))
            } else {
                written
            })
        }
        Action::Run { program, args } => {
            ensure!(
                job.settings.allow_process,
                "Esecuzione di processi disattivata per l’incarico"
            );
            cargo_without_project(root, &program, &args)?;
            no_push(&program, &args)?;
            let mut command = command_for(root, &program)?;
            command.args(&args);
            let label = redact(&format!("{program} {}", args.join(" ")));
            job.active_process = Some(label.clone());
            save(job)?;
            let mut started_process = false;
            let result =
                run_process(&mut command, stop, &mut started_process).map_err(|error| {
                    let missing = error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound);
                    if !started_process && missing {
                        anyhow::anyhow!(
                            "Programma «{program}» non trovato su questo computer: verifica con un altro comando disponibile"
                        )
                    } else {
                        error
                    }
                });
            if result.is_ok() || !started_process {
                job.active_process = None;
            }
            let printed = result?;
            let success = printed.status.success();
            // A check keeps the last lines of the output, where a build or a test run says how it
            // went; an Executor with a wide view sees all of it, from its first lines to its last.
            let last_lines = printed.last_lines();
            // A search without matches is a result: it neither fails a check nor blocks FINISH.
            let inspection = !success && inspection_only(&program, &args);
            let mut notes = String::new();
            if inspection {
                notes.push_str(
                    "Consultazione senza risultati o non riuscita: non conta come controllo fallito.\n",
                );
            } else {
                dialogue::record_check(job, root, &label, success)?;
            }
            evidence::record_command(job, root, &label, success)?;
            let proof = redact(&format!(
                "COMANDO {label}\n{}",
                clip(&format!("{notes}{last_lines}"), 2700)
            ));
            if matches!(program.to_ascii_lowercase().as_str(), "cargo" | "cargo.exe")
                && args
                    .first()
                    .is_some_and(|arg| matches!(arg.as_str(), "build" | "check" | "test"))
            {
                if success || last_lines.contains("test result: FAILED") {
                    job.rust_repairs = RustRepairs::default();
                    job.rust_diagnostic.clear();
                    job.rust_command = None;
                    job.rust_retry_after_gpt = false;
                } else if rust_compile_failed(&last_lines) {
                    let baseline = job.rust_repairs.failed.is_empty();
                    let snapshot = job.rust_repairs.snapshot(root);
                    let fresh = job.rust_repairs.record_failure(snapshot);
                    job.rust_diagnostic = proof.clone();
                    job.rust_command = Some((program.clone(), args.clone()));
                    let change = if baseline {
                        "Compilazione Rust iniziale fallita".into()
                    } else if fresh {
                        format!(
                            "Correzione Rust distinta {} applicata e ricompilata: fallita",
                            job.rust_repairs.attempts()
                        )
                    } else {
                        "Ricompilazione Rust senza correzione nuova: non conta".into()
                    };
                    notes = format!("{change}\n{notes}");
                }
            }
            let outcome = match (success, inspection) {
                (true, _) => "OK",
                (false, true) => "INFO",
                (false, false) => "ERRORE",
            };
            job.checks.push(format!("{outcome} {proof}"));
            save(job)?;
            Ok(match view {
                View::Short => format!("{notes}{last_lines}"),
                // Room for the notes above the output, within what the Executor sees.
                View::Wide => format!("{notes}{}", printed.whole(LOCAL_VIEW - 1_000)),
            })
        }
        Action::Search { query } => {
            ensure!(job.settings.allow_web, "Ricerca web disattivata");
            let client = provider::client()?;
            let doi_match = regex::Regex::new(r"10\.\d{4,9}/[^\s]+")?;
            let doi = doi_match
                .find(&query)
                .map(|m| m.as_str().trim_end_matches(['.', ',', ';']))
                .unwrap_or(query.trim());
            let direct = doi.starts_with("10.")
                && doi.contains('/')
                && !doi.chars().any(char::is_whitespace);
            let response = if direct {
                let mut endpoint = url::Url::parse("https://api.crossref.org/works/")?;
                endpoint
                    .path_segments_mut()
                    .map_err(|_| anyhow::anyhow!("URL Crossref non valido"))?
                    .pop_if_empty()
                    .extend(doi.split('/'));
                client.get(endpoint)
            } else {
                client
                    .get("https://api.crossref.org/works")
                    .query(&[("query.bibliographic", query.as_str()), ("rows", "5")])
            };
            let data: Value = response.send()?.error_for_status()?.json()?;
            let items = if direct {
                vec![&data["message"]]
            } else {
                data["message"]["items"]
                    .as_array()
                    .context("Risposta Crossref incompatibile")?
                    .iter()
                    .collect()
            };
            ensure!(
                items.iter().any(|item| item["DOI"].is_string()),
                "Crossref non ha restituito articoli"
            );
            let results = items
                .iter()
                .map(|item| {
                    json!({"title":item["title"],"url":item["URL"],"doi":item["DOI"],
                "published":item["published"],"source":"Crossref"})
                })
                .collect::<Vec<_>>();
            let result = serde_json::to_string(&results)?;
            job.checks.push(redact(&format!(
                "OK RICERCA Crossref · {query}\n{}",
                clip(&result, 1600)
            )));
            Ok(result)
        }
        Action::WebSearch { query } => {
            ensure!(job.settings.allow_web, "Ricerca web disattivata");
            ensure!(
                !query.trim().is_empty() && query.len() <= 350,
                "Query web non valida"
            );
            let duck = || -> Result<String> {
                pace_web();
                Ok(provider::client()?
                    .get("https://html.duckduckgo.com/html/")
                    .header("User-Agent", "DueAgenti/0.1 (desktop research)")
                    .query(&[("q", query.as_str())])
                    .timeout(Duration::from_secs(25))
                    .send()?
                    .error_for_status()?
                    .text()?)
            };
            let page = duck().unwrap_or_default();
            let html = scraper::Html::parse_document(&page);
            let links = scraper::Selector::parse("a.result__a").unwrap();
            let blocks = scraper::Selector::parse(".result__body").unwrap();
            let snippets = scraper::Selector::parse(".result__snippet").unwrap();
            let results = html
                .select(&blocks)
                .filter_map(|block| {
                    let element = block.select(&links).next()?;
                    let snippet = block
                        .select(&snippets)
                        .next()
                        .map(|snippet| snippet.text().collect::<String>())
                        .unwrap_or_default();
                    let href = element.value().attr("href")?;
                    let target = if href.starts_with("//") {
                        url::Url::parse(&format!("https:{href}"))
                    } else {
                        url::Url::parse(href)
                    }
                    .ok()?;
                    let link = target
                        .query_pairs()
                        .find(|(key, _)| key == "uddg")
                        .map(|(_, value)| value.into_owned())
                        .unwrap_or_else(|| target.to_string());
                    let parsed = url::Url::parse(&link).ok()?;
                    (parsed.scheme() == "https")
                        .then(|| json!({"titolo":element.text().collect::<String>(), "url":link, "estratto":snippet.trim()}))
                })
                .take(8)
                .collect::<Vec<_>>();
            // DuckDuckGo answers repeated searches with a page without results: the articles of
            // arXiv take its place.
            let (source, results) = if results.is_empty() {
                let papers = arxiv_search(&query).context(
                    "DuckDuckGo non ha restituito risultati leggibili e arXiv non ha risposto",
                )?;
                ensure!(
                    !papers.is_empty(),
                    "Nessun risultato: né DuckDuckGo né arXiv hanno trovato qualcosa. Prova termini più brevi, in inglese"
                );
                ("arXiv", papers)
            } else {
                ("DuckDuckGo", results)
            };
            let result = serde_json::to_string(&results)?;
            job.checks.push(redact(&format!(
                "OK WEB {source} · {query}\n{}",
                clip(&result, 1350)
            )));
            Ok(result)
        }
        Action::Fetch { url } => {
            ensure!(job.settings.allow_web, "Lettura web disattivata");
            let parsed = url::Url::parse(&url)?;
            ensure!(
                parsed.scheme() == "https"
                    && parsed.username().is_empty()
                    && parsed.password().is_none(),
                "Usa un URL HTTPS pubblico"
            );
            let response = provider::client()?.get(parsed).send()?.error_for_status()?;
            let is_json = response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("json"));
            let provenance = format!(
                "{} · consultato {}",
                response.url(),
                response
                    .headers()
                    .get("date")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("data HTTP assente")
            );
            let mut bytes = Vec::new();
            response.take(1_500_000).read_to_end(&mut bytes)?;
            if is_json {
                let data: Value = serde_json::from_slice(&bytes)?;
                let message = data.get("message").unwrap_or(&data);
                let result = format!(
                    "{provenance}\n{}",
                    json!({"DOI":message["DOI"],"title":message["title"],"published":message["published"],"issued":message["issued"],"publisher":message["publisher"]})
                );
                job.checks.push(redact(&format!("OK FONTE {result}")));
                return Ok(result);
            }
            let page = library::Page::from_html(&String::from_utf8_lossy(&bytes), None);
            let (title, body) = (page.title().to_owned(), page.text());
            ensure!(!body.trim().is_empty(), "Pagina senza testo HTML leggibile");
            let result = format!("{title}\n{provenance}\n{}", clip(&body, 6500));
            job.checks
                .push(redact(&format!("OK FONTE {}", clip(&result, 2200))));
            Ok(result)
        }
        Action::Gitea { request } => {
            let asked = gitea::Request::parse(&request)?;
            let answer = gitea::run(job, root, &asked)?;
            if let Some(state) = &mut job.collaboration {
                for source in answer.sources {
                    library::record(&mut state.library, source);
                }
            }
            if !asked.writes() {
                job.checks.push(redact(&format!(
                    "OK FONTE {}\n{}",
                    asked.readable(),
                    clip(&answer.text, 1_200)
                )));
            }
            Ok(answer.text)
        }
        Action::Android { operation, path } => {
            ensure!(
                job.settings.allow_process,
                "Autorizza build e terminale per usare gli strumenti Android"
            );
            let label = match operation {
                AndroidOperation::Info => "info",
                AndroidOperation::Wrapper => "wrapper",
                AndroidOperation::Build => "build",
                AndroidOperation::Verify => "verify",
            };
            let apk = path
                .as_deref()
                .unwrap_or("app/build/outputs/apk/debug/app-debug.apk");
            let (success, output) = android_tool(root, operation, apk, stop)?;
            if label == "build" {
                dialogue::record_check(job, root, "android build", success)?;
            }
            job.checks.push(redact(&format!(
                "{} ANDROID {label}\n{}",
                if success { "OK" } else { "ERRORE" },
                clip_tail(&output, 1900)
            )));
            Ok(output)
        }
        Action::Finish { .. } | Action::AskSupervisor { .. } => unreachable!(),
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Approva,
    Correggi,
    ServonoProve,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Review {
    decision: Decision,
    feedback: String,
}

pub fn run(job: &mut Job, stop: &AtomicBool, notify: impl Fn(&Job, &str)) -> Result<()> {
    piazza::simulation::validate(job)?;
    let _lease = recovery::Lease::acquire(&job.id)?;
    ensure!(
        job.status != Status::Completed,
        "L’incarico è già completato"
    );
    if let Some(saved) = phone::job(&job.id)? {
        ensure!(
            saved.status != Status::Completed,
            "L’incarico salvato è già completato"
        );
    }
    let started = Instant::now();
    job.timing.begin(checkpoints::now_ms());
    save(job)?;
    let is_piazza = job.settings.mode == WorkMode::Piazza;
    let result = if is_piazza {
        piazza::runtime::run(job, stop, &notify)
    } else {
        gitea::diary::begin(job, &notify).and_then(|()| workflow::run(job, stop, &notify))
    };
    if result.is_ok()
        && job.status == Status::Completed
        && let Ok(root) = job.settings.workspace.canonicalize()
        && let Err(error) = checkpoints::record(job, &root, "Incarico completato", true, &notify)
    {
        notify(
            job,
            &format!("Punto di ripristino non registrato · {error:#}"),
        );
    }
    let duration = started.elapsed().as_millis() as u64;
    job.active_ms = Some(job.active_ms.unwrap_or(0).saturating_add(duration));
    job.timing.finish(checkpoints::now_ms(), duration);
    save(job)?;
    if let Err(error) = &result {
        job.status = if job.review_ready {
            Status::ReviewPending
        } else {
            Status::Paused
        };
        save(job)?;
        event(job, &notify, &format!("{} · {error:#}", job.status))?;
    }
    let error = result.as_ref().err().map(|error| format!("{error:#}"));
    if !is_piazza {
        gitea::diary::end(job, &notify, error.as_deref())?;
    }
    result
}

fn action_state(job: &Job, point: &Milestone) -> String {
    let files = job
        .edits
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let checks = job
        .checks
        .iter()
        .rev()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Original assignment: {}\nMilestone: {}\nAcceptance criteria: {}\n{}: {}\nFiles produced: {}\nRecent checks: {}{}",
        job.prompt,
        point.goal,
        point.criteria.join("; "),
        if job.feedback_from_gpt {
            "GPT feedback"
        } else {
            "Local feedback"
        },
        dialogue::local_guidance(job),
        clip(&files, 1600),
        clip(&checks, 2200),
        if job.coordination.is_some() {
            format!(
                "\n{}\n{}\n{}",
                research::brief(job),
                art::brief(job),
                vectors::brief(job)
            )
        } else {
            String::new()
        }
    )
}

pub(crate) fn rust_advice_packet(root: &Path, raw: &str) -> String {
    let mut seen = BTreeSet::new();
    let errors = raw
        .lines()
        .map(str::trim)
        .filter(|line| {
            (line.starts_with("error[") || line.starts_with("error:"))
                && !line.starts_with("error: could not compile")
                && seen.insert(*line)
        })
        .take(3)
        .collect::<Vec<_>>()
        .join("\n");
    let mut spans: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut anchored = BTreeSet::new();
    let mut error = None;
    for line in raw.lines() {
        if line.trim_start().starts_with("error") {
            error = Some(line.trim());
        } else if let Some((path, index)) = compiler_location(line)
            && error.take().is_some_and(|label| anchored.insert(label))
            && anchored.len() <= 3
        {
            spans.entry(path).or_default().push(index);
        }
    }
    let mut snippets = Vec::new();
    for (path, indices) in spans.into_iter().take(2) {
        let Some(source) = workspace_path(root, path)
            .ok()
            .and_then(|file| read_text(&file, 256 * 1024).ok())
        else {
            continue;
        };
        let lines = source.lines().collect::<Vec<_>>();
        let mut selected = BTreeSet::new();
        for index in indices.into_iter().filter(|&index| index < lines.len()) {
            selected.extend(index.saturating_sub(2)..=index.saturating_add(1).min(lines.len() - 1));
            if let Some(signature) = (index.saturating_sub(12)..=index)
                .rev()
                .find(|&line| lines[line].split_whitespace().any(|word| word == "fn"))
            {
                selected.extend(signature..=signature.saturating_add(2).min(lines.len() - 1));
            }
        }
        if selected.is_empty() {
            continue;
        }
        let mut snippet = format!("{}\n", path.replace('\\', "/"));
        let mut previous = None;
        for index in selected.into_iter().take(24) {
            let text = lines[index].trim_start();
            if text.is_empty() || text.starts_with("//") {
                continue;
            }
            if previous.is_some_and(|last| index != last + 1) {
                snippet.push_str("…\n");
            }
            snippet.push_str(&format!("{} | {}\n", index + 1, clip(lines[index], 170)));
            previous = Some(index);
        }
        snippets.push(snippet);
    }
    let code = snippets.join("\n");
    let error = clip(&errors, 480);
    let mut notes = Vec::new();
    let mut raw_lines = raw.lines().peekable();
    while let Some(line) = raw_lines.next() {
        let line = line.trim();
        // Rustc prints secondary source spans for bounds that caused an error elsewhere.
        if !line.starts_with("note:") {
            continue;
        }
        let Some((path, index)) = raw_lines
            .next_if(|line| compiler_location(line).is_some())
            .and_then(compiler_location)
        else {
            continue;
        };
        let Some(source) = workspace_path(root, path)
            .ok()
            .and_then(|file| read_text(&file, 256 * 1024).ok())
        else {
            continue;
        };
        if let Some(bound) = source.lines().nth(index) {
            notes.push(format!(
                "{}\n{}:{} | {}",
                clip(line, 160),
                path.replace('\\', "/"),
                index + 1,
                clip(bound, 120)
            ));
        }
        if notes.len() == 2 {
            break;
        }
    }
    let notes = if notes.is_empty() {
        String::new()
    } else {
        format!("\nNote del compilatore:\n{}", clip(&notes.join("\n"), 300))
    };
    if code.is_empty() {
        redact(&format!("Errore Rust:\n{error}{notes}"))
    } else {
        redact(&format!(
            "Errore Rust:\n{error}{notes}\nCodice interessato:\n{}",
            clip(&code, 1050)
        ))
    }
}

fn retry_rust(
    job: &mut Job,
    root: &Path,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    program: &str,
    args: &[String],
    mut output: String,
) -> Result<String> {
    let mut repeated = false;
    for _ in 0..3 {
        if !rust_compile_failed(&output) || job.rust_repairs.attempts() >= RUST_REPAIR_LIMIT {
            break;
        }
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let Some(relative) = compiler_source(&output).map(|path| path.replace('\\', "/")) else {
            break;
        };
        let Ok(file) = workspace_path(root, &relative) else {
            break;
        };
        let Ok(source) = fs::read_to_string(&file) else {
            break;
        };
        if source.len() > 16000 {
            break;
        }
        let contract = workspace_path(root, "tests/contract.rs")
            .and_then(|file| read_text(&file, 5000))
            .unwrap_or_default();
        let (guidance, original) = if job.feedback_from_gpt {
            (
                "Keep repairs that already cleared diagnostics. Check the advice against current source and local tests, then fix remaining errors. You may adjust generic bounds and lifetimes while preserving public contracts, existing calls and the order of observable effects.",
                String::new(),
            )
        } else {
            let original = job
                .rust_original_sources
                .get(&relative)
                .map(String::as_str)
                .unwrap_or(&source);
            (
                "If a previous edit changed the API, restore the original call shapes covered by the tests.",
                format!("Sorgente prima delle correzioni:\n{original}\n"),
            )
        };
        let retry = if repeated {
            "The previous attempt did not apply or did not change the code. Try a different correction for the first remaining compiler diagnostic."
        } else {
            ""
        };
        let prompt = prompts::fill(
            prompts::RUST_FILE_REPAIR,
            &[
                ("relative", &relative),
                ("guidance", &guidance),
                ("retry", &retry),
                ("prompt", &job.prompt),
                ("feedback", &job.feedback),
                ("contract", &contract),
                ("original", &original),
                ("source", &source),
                ("output", &clip_tail(&output, 3400)),
            ],
        );
        let raw = roles::reply(
            job,
            Role::Executor,
            client,
            context,
            &[json!({"role":"user","content":prompt})],
        )?;
        let candidate = raw.trim();
        let candidate = candidate
            .split_once("```rust")
            .map(|(_, code)| code)
            .or_else(|| candidate.strip_prefix("```"))
            .and_then(|code| code.split_once("```").map(|(source, _)| source))
            .unwrap_or(candidate)
            .trim();
        let plausible = [
            "use ", "pub ", "mod ", "fn ", "impl ", "#", "//", "extern ", "struct ", "async ",
            "type ", "const ",
        ]
        .iter()
        .any(|prefix| candidate.starts_with(prefix));
        let mut proposed = job.rust_repairs.snapshot(root);
        let fingerprint = rust_fingerprint(candidate);
        let original = job
            .rust_repairs
            .original
            .get(&relative)
            .copied()
            .unwrap_or_else(|| rust_fingerprint(&source));
        if fingerprint == original {
            proposed.remove(&relative);
        } else {
            proposed.insert(relative.clone(), fingerprint);
        }
        if !plausible
            || fingerprint == rust_fingerprint(&source)
            || job.rust_repairs.failed.contains(&proposed)
        {
            repeated = true;
            save(job)?;
            event(
                job,
                notify,
                "Esecutore · proposta Rust senza una correzione nuova applicabile",
            )?;
            continue;
        }
        repeated = false;
        let written = execute(
            job,
            root,
            Action::Write {
                path: relative,
                content: format!("{candidate}\n"),
            },
            stop,
        )?;
        event(
            job,
            notify,
            &format!("Esecutore · correzione applicata · {written}"),
        )?;
        output = execute(
            job,
            root,
            Action::Run {
                program: program.to_owned(),
                args: args.to_vec(),
            },
            stop,
        )?;
        event(job, notify, &clip(&output, 2000))?;
    }
    Ok(output)
}

fn refresh_android_evidence(
    job: &mut Job,
    root: &Path,
    point: &Milestone,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<bool> {
    for (label, operation) in [
        ("info", AndroidOperation::Info),
        ("wrapper", AndroidOperation::Wrapper),
        ("build", AndroidOperation::Build),
        ("verify", AndroidOperation::Verify),
    ] {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let result = execute(
            job,
            root,
            Action::Android {
                operation,
                path: None,
            },
            stop,
        )?;
        event(
            job,
            notify,
            &format!("Prove Android · {label}\n{}", clip_tail(&result, 1600)),
        )?;
        if !job
            .checks
            .last()
            .is_some_and(|line| line.starts_with(&format!("OK ANDROID {label}\n")))
        {
            job.feedback
                .push_str(&format!("\nAndroid {label}: {}", clip_tail(&result, 1600)));
            save(job)?;
            return Ok(false);
        }
    }
    job.latest_evidence = review_packet(job, root, point, "Verifiche Android aggiornate con DEX");
    job.latest_evidence
        .push_str(&collect_manifests(root, |_| true));
    job.review_ready = true;
    save(job)?;
    event(job, notify, "Prove Android aggiornate per GPT")?;
    Ok(true)
}

fn collect_manifests(root: &Path, include: impl Fn(&str) -> bool) -> String {
    [
        "Cargo.toml",
        "package.json",
        "build.gradle.kts",
        "app/build.gradle.kts",
        "app/build.gradle",
        "settings.gradle",
        "gradle/wrapper/gradle-wrapper.properties",
    ]
    .into_iter()
    .filter(|name| include(name))
    .filter_map(|name| {
        let path = workspace_path(root, name).ok()?;
        let text = read_text(&path, 1000).ok()?;
        Some(redact(&format!("\nMANIFESTO {name}\n{}", clip(&text, 350))))
    })
    .collect()
}

fn add_requested_manifests(job: &mut Job, root: &Path) -> Result<bool> {
    let files = collect_manifests(root, |name| {
        job.feedback.contains(name) && !job.latest_evidence.contains(&format!("MANIFESTO {name}"))
    });
    if files.is_empty() {
        return Ok(false);
    }
    job.latest_evidence.push_str(&files);
    job.review_ready = true;
    Ok(true)
}

pub fn resume_review(job: &mut Job) -> Result<()> {
    ensure!(
        job.status != Status::Completed && job.gpt_turns > 0,
        "Nessun checkpoint GPT in attesa"
    );
    let root = job.settings.workspace.canonicalize()?;
    ensure!(
        add_requested_manifests(job, &root)?,
        "Servono evidenze aggiuntive dal generatore"
    );
    Ok(())
}

pub fn continue_validation(job: &mut Job, max_reviews: u32) {
    if max_reviews > job.settings.max_reviews {
        job.settings.max_reviews = max_reviews;
        if job.prompt == RESEARCH {
            job.review_ready = false;
        }
    }
}

pub fn resume_compile_local(job: &mut Job) -> Result<()> {
    ensure!(
        job.prompt == COMPILE_SMOKE && job.status != Status::Completed,
        "Nessun collaudo Rust da riprendere"
    );
    if let Some(directive) = history(&job.id)?.iter().rev().find_map(|line| {
        line.strip_prefix("GPT · ")
            .and_then(|value| parse::<Review>(value).ok())
    }) {
        job.feedback = directive.feedback;
        job.feedback_from_gpt = true;
        let root = job.settings.workspace.canonicalize()?;
        schedule_rust_retry(job, &root);
    } else {
        job.rust_repairs = RustRepairs::default();
    }
    job.settings.review_gpt = false;
    job.step = 0;
    job.local_block = None;
    job.review_ready = false;
    job.local_reviews = 0;
    Ok(())
}

fn schedule_rust_retry(job: &mut Job, root: &Path) {
    // Earlier checkpoints recorded the command in the compiler diagnostic only.
    if job.rust_command.is_none()
        && let Some((program, args)) = job
            .rust_diagnostic
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("COMANDO "))
            .and_then(|line| line.split_once(' '))
        && matches!(program, "cargo" | "cargo.exe")
        && matches!(
            args,
            "test --offline" | "build --offline" | "check --offline"
        )
    {
        job.rust_command = Some((
            program.into(),
            args.split_whitespace().map(str::to_owned).collect(),
        ));
    }
    job.rust_retry_after_gpt =
        job.rust_command.is_some() && rust_compile_failed(&job.rust_diagnostic);
    job.rust_repairs.failed.clear();
    if job.rust_retry_after_gpt {
        job.rust_repairs
            .record_failure(job.rust_repairs.snapshot(root));
    }
}

fn current_text_evidence(root: &Path, artifacts: &[String]) -> Result<String> {
    let mut remaining = 10000;
    let mut lines = Vec::new();
    for name in artifacts {
        let path = workspace_path(root, name)?;
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("txt" | "md" | "csv" | "json")
        ) || path.metadata()?.len() > 18000
        {
            continue;
        }
        let Ok(text) = String::from_utf8(fs::read(path)?) else {
            continue;
        };
        let line = serde_json::to_string(&json!({"file":name,"text":redact(&text)}))?;
        if line.len() <= remaining {
            remaining -= line.len();
            lines.push(line);
        }
    }
    Ok(lines.join("\n"))
}

fn review_packet(job: &Job, root: &Path, point: &Milestone, summary: &str) -> String {
    let edits = job
        .edits
        .values()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    let checks = job
        .checks
        .iter()
        .rev()
        .take(5)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    let mut source_urls = std::collections::BTreeSet::new();
    let sources = job
        .checks
        .iter()
        .rev()
        .filter(|check| check.starts_with("OK FONTE "))
        .filter(|check| {
            check
                .split_whitespace()
                .find(|word| word.starts_with("https://"))
                .is_some_and(|url| source_urls.insert(url))
        })
        .take(2)
        .map(|check| clip(check, 2000))
        .collect::<Vec<_>>()
        .join("\n");
    let catalog = job
        .checks
        .iter()
        .rev()
        .find(|check| check.starts_with("OK RICERCA "))
        .map(|check| clip(check, 500))
        .unwrap_or_default();
    let is_android = job
        .artifacts
        .iter()
        .any(|file| file.to_ascii_lowercase().ends_with(".apk"));
    let checks = if is_android {
        ["info", "wrapper", "build", "verify"]
            .iter()
            .filter_map(|operation| {
                let prefix = format!("OK ANDROID {operation}\n");
                let check = job
                    .checks
                    .iter()
                    .rev()
                    .find(|value| value.starts_with(&prefix))?;
                Some(clip(check, if *operation == "verify" { 900 } else { 530 }))
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else if sources.is_empty() {
        clip(&checks, 2300)
    } else {
        format!("{catalog}\n{sources}\n{}", clip(research::brief(job), 1600))
    };
    let edits = if job.prompt == RESEARCH {
        workspace_path(root, "ricerca.md")
            .and_then(|file| read_text(&file, 4200))
            .map(|text| format!("FILE ricerca.md · versione corrente\n{text}"))
            .unwrap_or(edits)
    } else if job.prompt == ANDROID {
        let names = [
            "app/build.gradle",
            "app/src/main/AndroidManifest.xml",
            "app/src/main/java/it/dueagenti/contatore/MainActivity.java",
        ];
        names
            .iter()
            .filter_map(|name| {
                let file = workspace_path(root, name).ok()?;
                let text = read_text(&file, 4200).ok()?;
                Some(format!("FILE {name}\n{text}"))
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        edits
    };
    redact(&prompts::fill(
        prompts::EVIDENCE_REVIEW,
        &[
            ("prompt", &clip(&job.prompt, 900)),
            ("milestone", &(job.current + 1)),
            ("milestones", &job.plan.len()),
            ("goal", &point.goal),
            ("criteria", &point.criteria.join("; ")),
            ("artifacts", &format!("{:?}", job.artifacts)),
            ("checks", &checks),
            ("edits", &clip(&edits, 4300)),
            ("summary", &clip(summary, 350)),
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_keeps_the_labels_stored_by_earlier_checkpoints() {
        for label in [
            "Completato",
            "In pausa",
            "Revisione in attesa",
            "Esecuzione",
        ] {
            let status: Status = serde_json::from_value(json!(label)).unwrap();
            assert_eq!(serde_json::to_value(&status).unwrap(), json!(label));
            assert_eq!(status.to_string(), label);
        }
        assert_eq!(Status::from("Completato"), Status::Completed);
        assert_eq!(Status::from("In pausa"), Status::Paused);
        assert_eq!(
            Status::from("Verifica APK"),
            Status::Working("Verifica APK".into())
        );
    }

    #[test]
    fn current_text_proof_reads_disk_and_preserves_exact_whitespace() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("risultato.txt");
        let files = vec!["risultato.txt".to_owned()];
        for bytes in ["testo \r\n", "testo\r\n"] {
            fs::write(&file, bytes).unwrap();
            let proof: Value =
                serde_json::from_str(&current_text_evidence(dir.path(), &files).unwrap()).unwrap();
            assert_eq!(proof["text"], bytes);
        }
    }

    #[test]
    fn recoverable_writes_and_plain_supervisor_questions_are_unambiguous() {
        assert_eq!(
            incomplete_write(r#"{"action":"write","path":"analisi.txt"}"#).as_deref(),
            Some("analisi.txt")
        );
        assert_eq!(
            incomplete_write("WRITE relazione.md").as_deref(),
            Some("relazione.md")
        );
        assert!(incomplete_write(r#"{"action":"read","path":"x"}"#).is_none());
        assert!(incomplete_write(r#"{"action":"write","path":"x","content":"dati"}"#).is_none());
        assert!(matches!(
            parse_action("ASK Il dato regge? | Ho provato i due casi").unwrap(),
            Action::AskSupervisor { .. }
        ));
        assert!(parse_action("ASK domanda senza ipotesi").is_err());
        // Native Qwen4 tool calls observed on the Mac bench.
        for (answer, expected) in [
            (
                "<tool_call>\n<function=list>\n<parameter=path>\n.\n</parameter>\n</function>\n</tool_call>",
                ("list", "."),
            ),
            (
                "<tool_call>\n<function={\"action\":\"read\",\"path\":\"nota.txt\"}\n</parameter>\n<parameter=path>\nnota.txt\n</parameter>\n</function>\n</tool_call>",
                ("read", "nota.txt"),
            ),
        ] {
            match (parse_action(answer).unwrap(), expected) {
                (Action::List { path }, ("list", p)) | (Action::Read { path, .. }, ("read", p)) => {
                    assert_eq!(path, p)
                }
                _ => panic!("{answer:?}"),
            }
        }
        let Action::Run { program, args } = parse_action(
            "<tool_call>\n<function=run>\n<parameter=program>\ncargo\n</parameter>\n<parameter=args>\n[\"test\",\"--offline\"]\n</parameter>\n</function>\n</tool_call>",
        )
        .unwrap() else {
            panic!("run atteso");
        };
        assert_eq!(
            (program.as_str(), args),
            ("cargo", vec!["test".to_owned(), "--offline".to_owned()])
        );
        let Err(error) = parse_action("<tool_call>\n<function=cucina>\n</function>\n</tool_call>")
        else {
            panic!("azione sconosciuta accettata");
        };
        let error = error.to_string();
        assert!(error.contains("rispondi senza <tool_call>"), "{error}");
        // Text actions wrapped whole, as in the first suite round.
        let threshold =
            "/// Soglia di allarme: 75 gradi.\npub fn soglia_allarme() -> u32 {\n    75\n}\n";
        let expected =
            "/// Soglia di allarme: 80 gradi.\npub fn soglia_allarme() -> u32 {\n    80\n}\n";
        for answer in [
            "<tool_call>\n<function=EDIT src/lib.rs\n<<<<<<< SEARCH\n/// Soglia di allarme: 75 gradi.\npub fn soglia_allarme() -> u32 {\n    75\n}\n=======\n/// Soglia di allarme: 80 gradi.\npub fn soglia_allarme() -> u32 {\n    80\n}\n>>>>>>> REPLACE\n</function>\n</tool_call>",
            "<tool_call>\n<function=EDIT>\n<parameter=path>\nsrc/lib.rs\n</parameter>\n<parameter=search>\n/// Soglia di allarme: 75 gradi.\npub fn soglia_allarme() -> u32 {\n    75\n}\n</parameter>\n<parameter=replace>\n/// Soglia di allarme: 80 gradi.\npub fn soglia_allarme() -> u32 {\n    80\n}\n</parameter>\n</function>\n</tool_call>",
            "<tool_call>\n<function=edit>\n<parameter=path>\nsrc/lib.rs\n</parameter>\n<parameter=content>\n<<<<<<< SEARCH\n    75\n=======\n    80\n>>>>>>> REPLACE\n<<<<<<< SEARCH\n/// Soglia di allarme: 75 gradi.\n=======\n/// Soglia di allarme: 80 gradi.\n>>>>>>> REPLACE\n</parameter>\n</function>\n</tool_call>",
        ] {
            let Ok(Action::Edit { path, edits }) = parse_action(answer) else {
                panic!("EDIT atteso da {answer:?}");
            };
            assert_eq!(path, "src/lib.rs");
            let (changed, _) = block_edit::apply(&path, threshold, &edits).unwrap();
            assert_eq!(changed, expected, "{answer:?}");
        }
        let Ok(Action::Write { path, content }) = parse_action(
            "<tool_call>\n<function=WRITE>\n<parameter=path>\nnota.txt\n</parameter>\n<parameter=content>\nciao mondo\n</parameter>\n</function>\n</tool_call>",
        ) else {
            panic!("WRITE atteso");
        };
        assert_eq!(
            (path.as_str(), content.as_str()),
            ("nota.txt", "ciao mondo\n")
        );
        // WRITE with an edit block, as in the first suite round: nothing is written.
        for answer in [
            "<tool_call>\n<function=WRITE fix_lettera.py\n<<<<<<< SEARCH\n=======\nfrom pathlib import Path\n>>>>>>> REPLACE\n</function>\n</tool_call>",
            "WRITE fix_lettera.py\n<<<<<<< WRITE\nfrom pathlib import Path\n",
        ] {
            let Err(error) = parse_action(answer) else {
                panic!("WRITE con blocchi accettato: {answer:?}");
            };
            assert!(
                error.to_string().contains("senza blocchi SEARCH/REPLACE"),
                "{error}"
            );
        }
        // The canonical form shown to the Executor in the conversation.
        assert_eq!(
            unwrap_tool_call("<tool_call>\n<function=list>\n<parameter=path>\n.\n</parameter>\n</function>\n</tool_call>")
                .unwrap()
                .unwrap(),
            r#"{"action":"list","path":"."}"#
        );
        assert!(unwrap_tool_call("{\"action\":\"list\",\"path\":\".\"}").is_none());
        assert!(
            error.contains("<tool_call> non valida") && error.contains("\"action\":\"read\""),
            "{error}"
        );
        assert!(
            !action_shape(r#"{"action":"write","path":"privato.txt"}"#).contains("privato.txt")
        );
    }

    #[test]
    fn halfway_tool_calls_of_qwen4_become_actions() {
        // Verbatim first actions of Qwen4 on the real plan of the suite's Rust repair; v0.19.1
        // rejected them as `unknown variant action` or `manca <function=`.
        for answer in [
            "<tool_call>\n<function=action>\nread>\npath>src/lib.rs\n</parameter>\n</function>\n</tool_call>",
            "<tool_call>{\n  \"action\": \"read\",\n  \"path\": \"src/lib.rs\"\n}",
            "<tool_call>\n<function=action>\nread>\npath>src/lib.rs\n</parameter>\n<parameter=path>src/lib.rs\n</parameter>\n</function>\n</tool_call>",
            "<tool_call>\n<function=action>\nread>\npath>src/lib.rs\n</parameter>\n<parameter=/list>\n</parameter>\n<parameter=/read>\n\n</parameter>\n</function>\n</tool_call>",
            "<tool_call>\n<function=ACTION>\n{\"action\":\"read\",\"path\":\"src/lib.rs\"}\n</parameter>\n</function>\n</tool_call>",
            "<tool_call>\n<function=action>\n=read>\n<parameter=path>\nsrc/lib.rs\n</parameter>\n</function>\n</tool_call>",
            "<tool_call>\n<function=action>\n<parameter=read>\nsrc/lib.rs\n</parameter>\n</function>\n</tool_call>",
            "<tool_call>action>read\n<path>src/lib.rs\n</parameter>\n\n</action>",
        ] {
            assert_eq!(
                unwrap_tool_call(answer).unwrap().unwrap(),
                r#"{"action":"read","path":"src/lib.rs"}"#,
                "{answer:?}"
            );
            let Ok(Action::Read { path, .. }) = parse_action(answer) else {
                panic!("read atteso da {answer:?}");
            };
            assert_eq!(path, "src/lib.rs");
        }
        // Seen during a suite run with Qwen4 in every role.
        let Ok(Action::List { path }) =
            parse_action("<tool_call>{\"action\":\"list\",\"path\":\".\"}")
        else {
            panic!("list atteso");
        };
        assert_eq!(path, ".");
        // The action as a parameter, and a text action without <function=.
        let Ok(Action::Read { path, .. }) = parse_action(
            "<tool_call>\n<function=action>\n<parameter=action>\nread\n</parameter>\n<parameter=path>\nnota.txt\n</parameter>\n</function>\n</tool_call>",
        ) else {
            panic!("read atteso");
        };
        assert_eq!(path, "nota.txt");
        assert!(matches!(
            parse_action(
                "<tool_call>\nEDIT nota.txt\n<<<<<<< SEARCH\nciao\n=======\nsalve\n>>>>>>> REPLACE\n</tool_call>"
            ),
            Ok(Action::Edit { .. })
        ));
        // Still refused, with the format to use.
        for answer in [
            "<tool_call>\nleggi il file\n</tool_call>",
            "<tool_call>\n<function=action>\ncucina>\n</function>\n</tool_call>",
        ] {
            let Err(error) = parse_action(answer) else {
                panic!("accettato: {answer:?}");
            };
            assert!(
                error.to_string().contains("rispondi senza <tool_call>"),
                "{error}"
            );
        }
    }

    #[test]
    fn malformed_actions_retry_locally_before_rust_escalation() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };

        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("project");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(
            workspace.join("Cargo.toml"),
            "[package]\nname = \"retry-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(
            workspace.join("src/lib.rs"),
            "pub fn value() -> bool { 0 }\n",
        )
        .unwrap();
        test_storage();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                r#"{"research":false,"visual":"none","critique":false,"milestones":[{"goal":"Ripara la build","criteria":["cargo test passa"]}]}"#,
                "non è un’azione",
                "",
                "```json\n{}\n```",
                "sto preparando il codice",
                "{",
                "prima devo spiegare",
                r#"{"action":"run","program":"cargo","args":["test","--offline"]}"#,
                "pub fn value() -> bool { 1 }",
                "pub fn value() -> bool { 2 }",
            ];
            let catalog = json!({"data":[{"id":"fixture","meta":{"n_ctx":65536}}]});
            let responses = std::iter::once(catalog).chain(
                replies
                    .into_iter()
                    .map(|content| json!({"choices":[{"message":{"content":content}}]})),
            );
            for response in responses {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut input = BufReader::new(&mut socket);
                let mut content_length = 0;
                loop {
                    let mut header = String::new();
                    assert_ne!(input.read_line(&mut header).unwrap(), 0);
                    if header == "\r\n" {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        content_length = value.trim().parse().unwrap();
                    }
                }
                let mut request = vec![0; content_length];
                input.read_exact(&mut request).unwrap();
                if !request.is_empty() {
                    let request: Value = serde_json::from_slice(&request).unwrap();
                    assert_eq!(request["chat_template_kwargs"]["enable_thinking"], true);
                    assert_eq!(request["reasoning_effort"], "xhigh");
                }
                let body = response.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut job = Job::new(
            COMPILE_SMOKE.into(),
            Settings {
                roles: None,
                context: Default::default(),
                piazza: None,
                model_contexts: Default::default(),
                reasoning: Default::default(),
                approved_policy: None,
                workspace,
                base: format!("http://{address}/v1"),
                qwen: "fixture".into(),
                gpt: String::new(),
                effort: String::new(),
                max_reviews: 1,
                review_gpt: true,
                quality_gpt: false,
                plan_gpt: false,
                gpt_art: false,
                gpt_vectors: false,
                dialogue_gpt: false,
                supervisor_guidance: String::new(),
                gpt_token_budget: 0,
                allow_process: true,
                allow_web: false,
                gitea: Default::default(),
                gemini: Default::default(),
                openrouter: Default::default(),
                luna: Default::default(),
                instant_check: true,
                checkpoints: true,
                block_edits: true,
                mode: Default::default(),
                meeting_rounds: 0,
            },
        );
        let error = run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap_err();
        assert!(
            error.to_string().contains("Seleziona il modello GPT"),
            "{error:#}"
        );
        server.join().unwrap();
        let log = history(&job.id).unwrap();
        let first_compile = log
            .iter()
            .position(|line| line.starts_with("Compilazione Rust iniziale fallita"))
            .unwrap();
        assert_eq!(
            log[..first_compile]
                .iter()
                .filter(|line| line.starts_with("Esecutore · risposta non valida"))
                .count(),
            6
        );
        assert_eq!(job.rust_repairs.attempts(), 2);
        assert_eq!(job.gpt_turns, 0);
        assert!(!log.iter().any(|line| line.starts_with("GPT · direttiva")));
    }

    #[test]
    fn workspace_rejects_escape_and_secrets() {
        let root = tempfile::tempdir().unwrap();
        assert!(workspace_path(root.path(), "src/main.rs").is_ok());
        for path in ["../file", ".env.local", ".git/config", "src/a:stream"] {
            assert!(workspace_path(root.path(), path).is_err(), "{path}");
        }
    }
    #[test]
    fn decisions_are_strict_and_evidence_is_scrubbed() {
        assert!(parse::<Review>(r#"{"decision":"approva","feedback":"ok"}"#).is_ok());
        assert!(parse::<Review>(r#"{"decision":"inventato","feedback":"ok"}"#).is_err());
        assert!(!redact("Authorization: Bearer fixture_token").contains("fixture_token"));
    }

    #[test]
    fn raw_write_preserves_rust_quotes_and_newlines() {
        let response = "WRITE src/main.rs\nfn main() {\n    println!(\"ok\");\n}\n";
        let Action::Write { path, content } = parse_action(response).unwrap() else {
            panic!("Si attende WRITE")
        };
        assert_eq!(path, "src/main.rs");
        assert_eq!(content, "fn main() {\n    println!(\"ok\");\n}\n");
    }

    #[test]
    fn only_distinct_applied_rust_repairs_count_after_failed_compiles() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("src/lib.rs");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let first = "pub fn value() -> bool { 0 }";
        fs::write(&file, first).unwrap();
        let mut repairs = RustRepairs::default();
        let baseline = repairs.snapshot(root.path());
        assert!(!repairs.record_failure(baseline));
        assert_eq!(repairs.attempts(), 0);
        repairs
            .original
            .insert("src/lib.rs".into(), rust_fingerprint(first));
        fs::write(
            &file,
            "// correction note\r\npub fn value() -> bool {  0  }\r\n",
        )
        .unwrap();
        assert!(!repairs.record_failure(repairs.snapshot(root.path())));
        assert_eq!(repairs.attempts(), 0);
        fs::write(&file, "pub fn value() -> bool { 1 }").unwrap();
        assert!(repairs.record_failure(repairs.snapshot(root.path())));
        assert!(!repairs.record_failure(repairs.snapshot(root.path())));
        fs::write(&file, first).unwrap();
        assert!(!repairs.record_failure(repairs.snapshot(root.path())));
        assert_eq!(repairs.attempts(), 1);
        fs::write(&file, "pub fn value() -> bool { 2 }").unwrap();
        assert!(repairs.record_failure(repairs.snapshot(root.path())));
        assert_eq!(repairs.attempts(), RUST_REPAIR_LIMIT);
    }

    #[test]
    fn compiler_diagnostics_identify_a_rust_source() {
        let output =
            "error: lifetime may not live long enough\n --> crates\\lending\\src\\lib.rs:22:17\n";
        assert_eq!(
            compiler_source(output),
            Some("crates\\lending\\src\\lib.rs")
        );
        assert!(rust_compile_failed(output));
        assert!(!rust_compile_failed("error: could not find Cargo.toml\n"));
        assert!(!rust_compile_failed(
            "test result: FAILED. 1 passed; 1 failed\n"
        ));
    }

    #[test]
    fn advice_packet_keeps_only_errors_and_nearby_source_lines() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        let mut lines = vec!["// UNRELATED_AUDIT_PROBE"; 40];
        lines[14] = "pub fn value() -> bool {";
        lines[15] = "    0";
        lines[16] = "}";
        lines[29] = "    for<'a> R::Item<'a>: AsRef<str>,";
        fs::write(root.path().join("src/lib.rs"), lines.join("\n")).unwrap();
        let output = "COMANDO cargo test\nerror[E0308]: mismatched types\n --> src/lib.rs:16:5\nerror[E0308]: mismatched types\n --> src/lib.rs:16:5\nhelp: unrelated boilerplate\nerror: could not compile example\n";
        let packet = rust_advice_packet(root.path(), output);
        assert_eq!(packet.matches("error[E0308]").count(), 1);
        assert!(packet.contains("15 | pub fn value() -> bool {"));
        assert!(packet.contains("16 |     0"));
        assert!(!packet.contains("COMANDO") && !packet.contains("boilerplate"));
        assert!(!packet.contains("UNRELATED_AUDIT_PROBE"));
        assert!(!packet.contains("40 |"));
        assert_eq!(packet.matches("src/lib.rs").count(), 1);
        let diagnostic =
            format!("{output}note: this implies a 'static lifetime\n --> src/lib.rs:30:5\n");
        let packet = rust_advice_packet(root.path(), &diagnostic);
        assert!(packet.contains("this implies a 'static lifetime"));
        assert!(packet.contains("for<'a> R::Item<'a>: AsRef<str>"));
    }

    #[test]
    fn failed_revisions_survive_serialization() {
        let mut repairs = RustRepairs::default();
        let candidate = BTreeMap::from([("src/lib.rs".to_owned(), 1)]);
        assert!(!repairs.record_failure(BTreeMap::new()));
        assert!(repairs.record_failure(candidate.clone()));
        let mut restored: RustRepairs =
            serde_json::from_str(&serde_json::to_string(&repairs).unwrap()).unwrap();
        assert!(!restored.record_failure(candidate));
        assert_eq!(restored.attempts(), 1);
    }

    #[test]
    fn actual_rustc_errors_do_not_count_repeated_rebuilds() {
        let root = tempfile::tempdir().unwrap();
        let name = "src/lib.rs";
        fs::create_dir(root.path().join("src")).unwrap();
        let first = "pub fn test() -> bool { 0 }";
        let mut repairs = RustRepairs::default();
        for (source, expected) in [
            (first, 0),
            (first, 0),
            (
                "// changed line ending\r\npub fn test() -> bool { 0 }\r\n",
                0,
            ),
            ("pub fn test() -> bool { 1 }", 1),
            ("pub fn test() -> bool { 1 }", 1),
            (first, 1),
            ("pub fn test() -> bool { 2 }", 2),
        ] {
            fs::write(root.path().join(name), source).unwrap();
            let result = provider::hidden("rustc")
                .current_dir(root.path())
                .args(["--crate-type", "lib", name])
                .output()
                .unwrap();
            assert!(!result.status.success());
            let output = String::from_utf8_lossy(&result.stderr);
            assert!(rust_compile_failed(&output), "{output}");
            repairs.record_failure(repairs.snapshot(root.path()));
            assert_eq!(repairs.attempts(), expected);
            repairs
                .original
                .insert(name.into(), rust_fingerprint(first));
        }
        fs::write(root.path().join(name), "pub fn test() -> bool { true }").unwrap();
        assert!(
            provider::hidden("rustc")
                .current_dir(root.path())
                .args(["--crate-type", "lib", name])
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn searches_and_listings_are_told_apart_from_checks() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        for (program, list) in [
            // Seen in the first suite round: findstr without matches, exit code 1.
            ("cmd", &["/c", "findstr", "/n", "75", "src\\lib.rs"][..]),
            ("cmd.exe", &["/C", "findstr /n soglia src\\*.rs"]),
            ("cmd", &["/c", "dir /s /b | findstr lettera"]),
            ("cmd", &["/c", "findstr /r \"a|b\" nota.txt"]),
            ("cmd", &["/c", "cargo test 2>&1 | findstr FAILED"]),
            ("cmd", &["/c", "findstr x nota.txt 2>&1"]),
            ("cmd", &["/c", "cd src && type lib.rs"]),
            (
                "cmd",
                &["/c", "\"C:\\Windows\\System32\\findstr.exe\" x nota.txt"],
            ),
            (
                "powershell",
                &[
                    "-NoProfile",
                    "-Command",
                    "Get-Content nota.txt | Select-String x",
                ],
            ),
            ("powershell", &["-NoProfile", "Get-ChildItem", "-Recurse"]),
        ] {
            assert!(inspection_only(program, &args(list)), "{program} {list:?}");
        }
        for (program, list) in [
            ("cmd", &["/c", "cargo test"][..]),
            ("cmd", &["/c", "findstr x nota.txt && cargo test"]),
            ("cmd", &["/c", "fc /n a.txt b.txt"]),
            ("cmd", &["findstr"]),
            ("powershell", &["-File", "find.ps1"]),
            (
                "powershell",
                &["-ExecutionPolicy", "Bypass", "-File", "x.ps1"],
            ),
            ("python", &["check.py"]),
            ("cargo", &["test", "--offline"]),
        ] {
            assert!(!inspection_only(program, &args(list)), "{program} {list:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_long_text_keeps_its_first_and_last_lines() {
        let text: String = (1..=100).map(|n| format!("riga {n}\n")).collect();
        assert_eq!(clip_middle(&text, text.chars().count()), text);
        let clipped = clip_middle(&text, 200);
        assert!(
            clipped.starts_with("riga 1\n") && clipped.ends_with("riga 100\n"),
            "{clipped}"
        );
        assert!(!clipped.contains("riga 50\n"), "{clipped}");
        // Lines stay whole on both sides of the mark.
        let (head, tail) = clipped.split_once("[… parte centrale omessa …]\n").unwrap();
        assert!(
            head.ends_with('\n') && tail.starts_with("riga "),
            "{clipped}"
        );
        assert!(head.chars().count() + tail.chars().count() <= 200);
        // A text without line ends is cut where it must, and its letters stay whole.
        assert_eq!(
            clip_middle(&"è".repeat(50), 10),
            "èèèèè\n[… parte centrale omessa …]\nèèèèè"
        );
    }

    /// The labyrinth in v0.26.0: Qwen4 printed a file with a command and saw only its last 950
    /// characters. With the wide view an Executor sees an output from its first lines to its
    /// last, and all of a read, while the check keeps the last lines as before.
    #[test]
    fn a_long_file_is_read_by_lines() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let settings: Settings = serde_json::from_value(json!({
            "roles": null,
            "workspace": root,
            "base": "http://127.0.0.1:1/v1",
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false
        }))
        .unwrap();
        let mut job = Job::new("Leggi il file lungo".into(), settings);
        let stop = AtomicBool::new(false);
        let text: String = (1..=3000).map(|n| format!("riga {n}\n")).collect();
        fs::write(root.join("lungo.txt"), &text).unwrap();
        let mut read = |answer: &str, view: View| {
            let action = parse_action(answer).unwrap();
            execute_with_view(&mut job, &root, action, &stop, view).unwrap()
        };
        // A whole read says where it stops and how to go on.
        let whole = read(r#"{"action":"read","path":"lungo.txt"}"#, View::Wide);
        // The last line is cut at the limit, so the next read starts from it.
        let next = text[..READ_LIMIT].matches('\n').count() + 1;
        assert!(
            whole.contains(&format!(
                r#"{{"action":"read","from":{next},"path":"lungo.txt"}} riprende dalla riga {next}"#
            )),
            "{}",
            &whole[whole.len() - 300..]
        );
        // A part comes whole and as it is, between two marks.
        assert_eq!(
            read(
                r#"{"action":"read","path":"lungo.txt","from":2500,"to":2502}"#,
                View::Short
            ),
            "[lungo.txt, righe 2500–2502 su 3000]\nriga 2500\nriga 2501\nriga 2502\n[il file continua fino alla riga 3000]"
        );
        // Qwen4 names the lines as its own tools do, with numbers as text.
        let native = read(
            "<tool_call>\n<function=read>\n<parameter=path>\nlungo.txt\n</parameter>\n<parameter=start_line>\n2999\n</parameter>\n<parameter=end_line>\n4000\n</parameter>\n</function>\n</tool_call>",
            View::Short,
        );
        assert_eq!(
            native,
            "[lungo.txt, righe 2999–3000 su 3000]\nriga 2999\nriga 3000\n[fine del file]"
        );
        // A byte stands for its line.
        let from_byte = read(
            r#"{"action":"read","path":"lungo.txt","offset":18000}"#,
            View::Wide,
        );
        assert!(
            from_byte.starts_with(&format!(
                "[lungo.txt, righe {next}–3000 su 3000]\nriga {next}\n"
            )) && from_byte.ends_with("riga 3000\n[fine del file]"),
            "{}",
            &from_byte[..200]
        );
        // A part stops with whole lines at the limit of a read, and says where to go on.
        let part = read(
            r#"{"action":"read","path":"lungo.txt","from":1}"#,
            View::Wide,
        );
        assert!(
            part.starts_with(&format!(
                "[lungo.txt, righe 1–{} su 3000]\nriga 1\n",
                next - 1
            )) && part.ends_with(&format!(
                "riga {}\n[fine dei {READ_LIMIT} byte di una lettura: per continuare usa \"from\": {next}]",
                next - 1
            )) && part.len() < READ_LIMIT + 200,
            "{}",
            &part[part.len() - 200..]
        );
        // Lines that are not there are named, not an error.
        assert_eq!(
            read(
                r#"{"action":"read","path":"lungo.txt","from":"4000"}"#,
                View::Short
            ),
            "lungo.txt ha 3000 righe: la riga 4000 non c'è. Chiedi righe fra 1 e 3000."
        );
        assert!(
            read(
                r#"{"action":"read","path":"lungo.txt","from":20,"to":10}"#,
                View::Short
            )
            .starts_with("Nessuna riga: \"to\" (10) viene prima di \"from\" (20).")
        );
        assert!(parse_action(r#"{"action":"read","path":"lungo.txt","from":"molte"}"#).is_err());
    }

    #[test]
    fn a_wide_view_shows_a_long_output_from_its_first_lines_to_its_last() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let settings: Settings = serde_json::from_value(json!({
            "roles": null,
            "workspace": root,
            "base": "http://127.0.0.1:1/v1",
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false
        }))
        .unwrap();
        let mut job = Job::new("Conta le righe".into(), settings);
        let stop = AtomicBool::new(false);
        let count = || Action::Run {
            program: "cmd".into(),
            args: [
                "/c",
                "(for",
                "/l",
                "%i",
                "in",
                "(1,1,3000)",
                "do",
                "@echo",
                "riga",
                "%i)",
            ]
            .map(String::from)
            .to_vec(),
        };
        let short = execute(&mut job, &root, count(), &stop).unwrap();
        assert!(
            short.contains("riga 3000") && !short.contains("riga 1\r"),
            "{short}"
        );
        let wide = execute_with_view(&mut job, &root, count(), &stop, View::Wide).unwrap();
        assert!(
            wide.starts_with("Exit code")
                && wide.contains("\nriga 1\r\nriga 2\r\n")
                && wide.contains("[… parte centrale omessa …]")
                && wide.contains("riga 3000"),
            "{wide}"
        );
        assert!(wide.chars().count() <= LOCAL_VIEW, "{}", wide.len());
        let record = job.checks.last().unwrap();
        assert!(
            record.starts_with("OK COMANDO cmd /c (for")
                && record.contains("riga 3000")
                && !record.contains("riga 1\r"),
            "{record}"
        );
        // A file longer than a read says so in the wide view, where the excerpt shows whole.
        fs::write(root.join("lungo.txt"), "x".repeat(30_000)).unwrap();
        let read = || Action::Read {
            path: "lungo.txt".into(),
            from: None,
            to: None,
            offset: None,
        };
        let excerpt = execute_with_view(&mut job, &root, read(), &stop, View::Wide).unwrap();
        assert_eq!(
            excerpt,
            format!(
                "{}\n[… file troncato: mostrati i primi 18000 byte su 30000 …]",
                "x".repeat(18_000)
            )
        );
        assert_eq!(
            execute(&mut job, &root, read(), &stop).unwrap(),
            "x".repeat(18_000)
        );
    }

    #[test]
    fn empty_searches_are_information_and_missing_programs_are_named() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("nota.txt"), "ciao mondo\n").unwrap();
        let settings: Settings = serde_json::from_value(json!({
            "roles": null,
            "workspace": root,
            "base": "http://127.0.0.1:1/v1",
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false
        }))
        .unwrap();
        let mut job = Job::new("Cerca nella nota".into(), settings);
        let stop = AtomicBool::new(false);
        let run = |program: &str, args: &[&str]| Action::Run {
            program: program.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
        };
        let output = execute(
            &mut job,
            &root,
            run("cmd", &["/c", "findstr", "/n", "assente", "nota.txt"]),
            &stop,
        )
        .unwrap();
        assert!(
            output.starts_with("Consultazione senza risultati o non riuscita")
                && output.contains("Exit code"),
            "{output}"
        );
        assert_eq!(dialogue::failed_command(&job), None);
        let last = job.checks.last().unwrap();
        assert!(
            last.starts_with("INFO COMANDO cmd /c findstr /n assente nota.txt\n"),
            "{last}"
        );
        // A search with matches stays an ordinary proof.
        execute(
            &mut job,
            &root,
            run("cmd", &["/c", "findstr", "/n", "ciao", "nota.txt"]),
            &stop,
        )
        .unwrap();
        assert!(
            job.checks
                .last()
                .unwrap()
                .starts_with("OK COMANDO cmd /c findstr")
        );
        // Any other failure is still a failed check.
        execute(&mut job, &root, run("cmd", &["/c", "exit 3"]), &stop).unwrap();
        assert_eq!(dialogue::failed_command(&job), Some("cmd /c exit 3"));
        assert!(
            job.checks
                .last()
                .unwrap()
                .starts_with("ERRORE COMANDO cmd /c exit 3\n")
        );
        // Writes drop the search results with the other command proofs.
        execute(
            &mut job,
            &root,
            Action::Write {
                path: "nota.txt".into(),
                content: "ciao a tutti\n".into(),
            },
            &stop,
        )
        .unwrap();
        assert!(job.checks.iter().all(|check| !check.contains("COMANDO")));
        // Seen in the first suite round: diff is not a Windows program.
        let error = execute(&mut job, &root, run("diff", &["a.txt", "b.txt"]), &stop)
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Programma «diff» non disponibile. Si possono avviare cargo")
                && error.contains("\"program\":\"cmd\"")
                && error.contains("fc /n"),
            "{error}"
        );
        let error = execute(
            &mut job,
            &root,
            run("C:/Windows/System32/findstr.exe", &["x", "nota.txt"]),
            &stop,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("Programma «C:/Windows/System32/findstr.exe» non disponibile ("),
            "{error}"
        );
        // A program of the workspace may be named without .exe.
        fs::write(root.join("strumento.exe"), b"").unwrap();
        assert!(runnable(&root.join("strumento")) && runnable(&root.join("nota.txt")));
        assert!(!runnable(&root.join("assente")));
    }
}
