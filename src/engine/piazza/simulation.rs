//! Explicit offline fixtures. They exercise the real coordinator, never a model's quality.
use super::*;

pub const MODEL: &str = "fixture-simulazione";
pub const FILE: &str = "simulazione-risultato.txt";
pub const CONTENT: &str = "SIMULAZIONE_DUEAGENTI_OK\n";
pub const GOAL: &str = "SIMULAZIONE OFFLINE: scrivi simulazione-risultato.txt con SIMULAZIONE_DUEAGENTI_OK seguito da una nuova riga e rileggi gli stessi byte. Nessuna inferenza, ricerca o certificazione della qualità di un modello.";
pub const DISCUSSION_GOAL: &str = "SIMULAZIONE OFFLINE: discuti soltanto della fixture, poi resta in ascolto. Nessuna scrittura, inferenza, ricerca o certificazione della qualità di un modello.";
impl Case {
    pub fn goal(self) -> &'static str {
        match self {
            Self::File => GOAL,
            Self::Discussion => DISCUSSION_GOAL,
        }
    }
}
const MARKER: &str = ".dueagenti-simulazione.json";
static ENVIRONMENT: OnceLock<Environment> = OnceLock::new();

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Case {
    #[default]
    File,
    Discussion,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub schema: u32,
    pub case: Case,
    pub workspace: PathBuf,
    pub delay_ms: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    schema: u32,
    root: PathBuf,
    pub workspace: PathBuf,
    pub archive: PathBuf,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub folder: PathBuf,
    pub window: bool,
    pub case: Case,
    pub delay_ms: u64,
    pub resume: Option<String>,
}
pub const HELP: &str = "DueAgenti --simulazione --cartella <cartella isolata> [--finestra] [--scenario file|discussione] [--ritardo-ms 0..5000] [--riprendi <id>]\nFixture offline: nessun modello, login, invio o accesso esterno. Archivio e progetto separati dai dati reali. Con --finestra prepara soltanto: premi Avvia incarico; Pausa e Riprendi usano il coordinatore ordinario. Senza finestra esegue e scrive esito-simulazione.json. Una nuova invocazione prepara un nuovo incarico; --riprendi ID e Riprendi nella finestra conservano lo stesso. Con --riprendi non cambiare scenario o ritardo. Codici: 0 riuscito/help, 1 errore. Nessuna combinazione con opzioni di incarico o login reali. Il successo della fixture non certifica la qualità di un LLM.";

pub fn parse(args: Vec<String>) -> Result<Option<Options>> {
    if args == ["--help"] || args == ["-h"] {
        return Ok(None);
    }
    let (mut folder, mut window, mut case, mut delay) = (None, false, Case::File, None);
    let mut resume = None;
    let mut seen = BTreeSet::new();
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        ensure!(seen.insert(flag.clone()), "Opzione ripetuta: {flag}");
        match flag.as_str() {
            "--cartella" => {
                let value = args.next().context("Manca --cartella")?;
                ensure!(
                    !value.trim().is_empty() && !value.starts_with("--"),
                    "Cartella non valida"
                );
                folder = Some(PathBuf::from(value));
            }
            "--finestra" => window = true,
            "--riprendi" => {
                let id = args.next().context("Manca l'ID dopo --riprendi")?;
                ensure!(
                    !id.is_empty()
                        && id.len() <= 128
                        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
                    "ID di simulazione non valido"
                );
                resume = Some(id);
            }
            "--scenario" => {
                case = match args.next().as_deref() {
                    Some("file") => Case::File,
                    Some("discussione") => Case::Discussion,
                    _ => bail!("Scenario: file o discussione"),
                }
            }
            "--ritardo-ms" => {
                let value = args.next().context("Manca --ritardo-ms")?.parse::<u64>()?;
                ensure!(value <= 5000, "Ritardo massimo 5000 ms");
                delay = Some(value);
            }
            _ => bail!("Opzione non ammessa nella simulazione: {flag}"),
        }
    }
    ensure!(
        resume.is_none() || (!seen.contains("--scenario") && !seen.contains("--ritardo-ms")),
        "Una ripresa conserva scenario e ritardo già salvati"
    );
    Ok(Some(Options {
        folder: folder.context("Indica --cartella per isolare i dati")?,
        window,
        case,
        delay_ms: delay.unwrap_or(if window { 3000 } else { 0 }),
        resume,
    }))
}
pub fn isolated() -> bool {
    ENVIRONMENT.get().is_some()
}
pub fn archive() -> Option<PathBuf> {
    ENVIRONMENT.get().map(|e| e.archive.clone())
}
pub fn real_access() -> Result<()> {
    ensure!(!isolated(), "SIMULAZIONE: accesso reale disabilitato");
    Ok(())
}
pub fn is(job: &Job) -> bool {
    job.settings
        .piazza
        .as_ref()
        .is_some_and(|c| c.simulation.is_some())
}
pub fn environment(root: &Path) -> Result<Environment> {
    ensure!(
        root.is_absolute(),
        "La cartella di simulazione deve essere assoluta"
    );
    #[cfg(windows)]
    ensure!(
        matches!(root.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))),
        "Usa una cartella su disco locale, non UNC o dispositivo"
    );
    fs::create_dir_all(root)?;
    let root = root.canonicalize()?;
    let environment = Environment {
        schema: 1,
        workspace: root.join("progetto"),
        archive: root.join("archivio"),
        root: root.clone(),
    };
    let marker = root.join(MARKER);
    if marker.exists() {
        ensure!(marker.metadata()?.len() <= 16_384, "Marker troppo grande");
        let previous: Environment = serde_json::from_slice(&fs::read(&marker)?)?;
        ensure!(
            previous == environment,
            "Cartella con marker diverso o versione non supportata"
        );
    } else {
        ensure!(
            fs::read_dir(&root)?.next().is_none(),
            "La cartella deve essere vuota o una simulazione riconosciuta"
        );
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&marker)?;
        std::io::Write::write_all(&mut file, &serde_json::to_vec_pretty(&environment)?)?;
        file.sync_all()?;
    }
    for path in [&environment.workspace, &environment.archive] {
        fs::create_dir_all(path)?;
        ensure!(
            path.canonicalize()? == *path,
            "Sottocartella della simulazione reindirizzata"
        );
    }
    Ok(environment)
}
pub fn install(environment: Environment) -> Result<()> {
    ensure!(
        ENVIRONMENT.set(environment).is_ok(),
        "Simulazione già inizializzata"
    );
    Ok(())
}
pub fn prepare(environment: &Environment, case: Case, delay_ms: u64) -> Result<Job> {
    ensure!(delay_ms <= 5000, "Ritardo fuori intervallo");
    let mut settings: Settings = serde_json::from_value(json!({
        "workspace":environment.workspace,"base":"DISABLED-SIMULATION","qwen":"DISABLED",
        "gpt":MODEL,"effort":"low","max_reviews":0,"review_gpt":false,
        "allow_process":false,"allow_web":false,"instant_check":false,"checkpoints":false,
        "block_edits":true,"mode":"piazza","roles":{},"gpt_token_budget":0
    }))?;
    let mut config = Config {
        purpose: if case == Case::File {
            Purpose::Delivery
        } else {
            Purpose::Discussion
        },
        max_cycles: 8,
        max_deep_calls: 0,
        simulation: Some(Scenario {
            schema: 1,
            case,
            workspace: environment.workspace.clone(),
            delay_ms,
        }),
        ..Default::default()
    };
    let mut profile = Profile::new(VoiceId::Builder, MODEL);
    profile.enabled = true;
    profile.effort = crate::reasoning::Effort::Low;
    profile.tools = voices::Tools {
        read: true,
        write: case == Case::File,
        ..Default::default()
    };
    profile.reason = "SIMULAZIONE: risposte fisse offline, nessun accesso a GPT o al Mac".into();
    config.profiles.insert(profile.id, profile);
    settings.piazza = Some(config);
    let snapshot = settings.clone();
    // This grant is bound to the fixture descriptor, fixed goal and local workspace. It is not a real-model grant.
    settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .accept_for(&snapshot, case.goal(), case == Case::Discussion)?;
    let mut job = Job::new(case.goal().into(), settings);
    job.status = Status::Paused;
    validate(&job)?;
    Ok(job)
}
pub fn validate(job: &Job) -> Result<()> {
    let Some(scenario) = job
        .settings
        .piazza
        .as_ref()
        .and_then(|c| c.simulation.as_ref())
    else {
        ensure!(
            !isolated(),
            "La simulazione non può avviare un incarico reale"
        );
        return Ok(());
    };
    ensure!(
        scenario.schema == 1 && scenario.delay_ms <= 5000,
        "Fixture non supportata"
    );
    let settings = &job.settings;
    ensure!(
        settings.mode == WorkMode::Piazza
            && (job.prompt == scenario.case.goal()
                || (scenario.case == Case::Discussion && job.prompt == GOAL))
            && mandate(job) == job.prompt
            && !job.planning_only
            && job.experiment.is_none(),
        "Mandato della simulazione modificato"
    );
    ensure!(
        settings.workspace == scenario.workspace
            && scenario.workspace.canonicalize()? == scenario.workspace,
        "Cartella della simulazione modificata"
    );
    let root = scenario
        .workspace
        .parent()
        .context("Cartella senza radice")?;
    let marker = root.join(MARKER);
    ensure!(marker.metadata()?.len() <= 16_384, "Marker troppo grande");
    let environment: Environment = serde_json::from_slice(&fs::read(marker)?)?;
    ensure!(
        environment.schema == 1
            && environment.root == root
            && environment.workspace == scenario.workspace
            && environment.archive == root.join("archivio")
            && scenario.workspace == root.join("progetto"),
        "Marker non coerente"
    );
    if let Some(active) = ENVIRONMENT.get() {
        ensure!(*active == environment, "Archivio della simulazione diverso");
    }
    ensure!(
        !settings.allow_process
            && !settings.allow_web
            && !settings.review_gpt
            && !settings.quality_gpt
            && !settings.dialogue_gpt
            && !settings.plan_gpt
            && !settings.gpt_art
            && !settings.gpt_vectors
            && !settings.instant_check
            && !settings.checkpoints
            && !settings.gitea.enabled
            && !settings.gemini.enabled
            && !settings.openrouter.enabled
            && !settings.luna.enabled,
        "Accessi esterni non ammessi nella simulazione"
    );
    let config = settings.piazza.as_ref().unwrap();
    ensure!(
        config.max_cycles <= 8
            && config.max_deep_calls == 0
            && !config.initial_analysis
            && config.purpose
                == if scenario.case == Case::File {
                    Purpose::Delivery
                } else {
                    Purpose::Discussion
                },
        "Limiti della simulazione modificati"
    );
    for profile in config.profiles.values().filter(|p| p.enabled) {
        ensure!(
            profile.id == VoiceId::Builder
                && profile.model(settings) == MODEL
                && profile.route != Route::Local
                && profile.fallbacks.is_empty()
                && profile.effort == crate::reasoning::Effort::Low
                && profile.tools
                    == (voices::Tools {
                        read: true,
                        write: scenario.case == Case::File,
                        ..Default::default()
                    }),
            "Profilo non ammesso nella simulazione"
        );
    }
    Ok(())
}
pub(in crate::engine) fn execute(
    job: &mut Job,
    root: &Path,
    action: Action,
    stop: &AtomicBool,
) -> Result<String> {
    validate(job)?;
    ensure!(!stop.load(Ordering::Relaxed), "Simulazione in pausa");
    ensure!(
        root == job.settings.workspace,
        "Radice diversa dalla fixture"
    );
    let operation = match action {
        Action::Write { path, content } if path == FILE && content == CONTENT => {
            ensure!(
                job.settings.piazza.as_ref().unwrap().purpose == Purpose::Delivery,
                "Discussione in sola lettura"
            );
            write_file(job, root, path, content)?;
            if !job.artifacts.iter().any(|a| a == FILE) {
                job.artifacts.push(FILE.into());
            }
            "write"
        }
        Action::Read {
            path,
            from: None,
            to: None,
            offset: None,
        } if path == FILE => "read",
        _ => bail!("SIMULAZIONE: ammessi soltanto scrittura fissa e lettura di {FILE}"),
    };
    let path = workspace_path(root, FILE)?;
    ensure!(
        path.metadata()?.len() <= 4096,
        "Risultato fixture troppo grande"
    );
    let actual = fs::read(&path)?;
    Ok(serde_json::to_string(
        &json!({"simulation":true,"operation":operation,"path":FILE,"bytes":actual.len(),"content_sha256":ring::digest::digest(&ring::digest::SHA256,&actual).as_ref().iter().map(|b|format!("{b:02x}")).collect::<String>(),"matches_fixture":actual == CONTENT.as_bytes()}),
    )?)
}

pub(super) struct Fixture<'a> {
    pub stop: &'a AtomicBool,
    pub scenario: Scenario,
}
impl roles::Transport for Fixture<'_> {
    fn isolated_simulation(&self) -> bool {
        true
    }
    fn cloud(
        &mut self,
        model: &str,
        _: &str,
        input: Vec<Value>,
        _: &str,
        _: usize,
    ) -> Result<(String, chatgpt::GptUsage)> {
        ensure!(model == MODEL, "Una fixture non è un modello GPT");
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(self.scenario.delay_ms) {
            if self.stop.load(Ordering::Relaxed) {
                return Err(
                    anyhow::Error::msg("Fixture interrotta prima della risposta")
                        .context(roles::NotSent),
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.stop.load(Ordering::Relaxed) {
            return Err(anyhow::Error::msg("Fixture in pausa").context(roles::NotSent));
        }
        let body = input
            .iter()
            .rev()
            .find_map(|m| m["content"].as_str())
            .context("Materiali fixture assenti")?;
        let packet: Value = serde_json::from_str(body)?;
        let latest = packet["latest_tool_result"]["text"]
            .as_str()
            .and_then(|t| serde_json::from_str::<Value>(t).ok());
        let reply = if self.scenario.case == Case::Discussion {
            json!({"kind":"pass","text":"SIMULAZIONE: discussione in ascolto, nessuna inferenza o ricerca eseguita."})
        } else if latest
            .as_ref()
            .is_some_and(|v| v["operation"] == "read" && v["matches_fixture"] == true)
        {
            json!({"kind":"pass","text":"SIMULAZIONE: file scritto e byte riletti corretti. Questo esito non certifica un modello o un incarico reale."})
        } else if latest.as_ref().is_some_and(|v| v["operation"] == "write") {
            json!({"kind":"comment","text":"SIMULAZIONE: rileggo il risultato reale della fixture.","requested_action":{"action":"read","path":FILE}})
        } else {
            json!({"kind":"comment","text":"SIMULAZIONE: scrivo il contenuto fisso della fixture.","requested_action":{"action":"write","path":FILE,"content":CONTENT}})
        };
        Ok((
            reply.to_string(),
            serde_json::from_value(json!({"input_tokens":0,"output_tokens":0,"total_tokens":0}))?,
        ))
    }
    fn local(
        &mut self,
        _: &reqwest::blocking::Client,
        _: &str,
        _: &str,
        _: &mut provider::LocalContext,
        _: &[Value],
    ) -> Result<(String, u64)> {
        bail!("SIMULAZIONE: modelli locali disabilitati")
    }
    fn local_window(&mut self, _: &str, _: &str) -> Result<Option<usize>> {
        bail!("SIMULAZIONE: cataloghi locali disabilitati")
    }
}
pub fn resume(id: &str) -> Result<Job> {
    let job = phone::job(id)?.context("Incarico di simulazione assente nell'archivio scelto")?;
    ensure!(
        is(&job),
        "La ripresa della simulazione non accetta un incarico reale"
    );
    validate(&job)?;
    ensure!(job.status != Status::Completed, "Simulazione chiusa");
    Ok(job)
}
pub fn persist(job: &Job) -> Result<()> {
    validate(job)?;
    save(job)
}
pub fn report(job: &Job) -> Result<Value> {
    validate(job)?;
    let scenario = job
        .settings
        .piazza
        .as_ref()
        .unwrap()
        .simulation
        .as_ref()
        .unwrap();
    let file_ok = if scenario.case == Case::File {
        fs::read(job.settings.workspace.join(FILE))
            .ok()
            .is_some_and(|b| b == CONTENT.as_bytes())
    } else {
        false
    };
    let read_verified = job.piazza.as_ref().is_some_and(|s|s.intents.values().any(|i| {
        i.status == IntentStatus::Applied && !i.cancelled && matches!(&i.request,Request::Tool{action,..} if action["action"]=="read" && action["path"]==FILE)
            && payloads::read(job,&i.id).ok().and_then(|r|serde_json::from_str::<Value>(&r).ok()).is_some_and(|r|r["simulation"]==true && r["operation"]=="read" && r["matches_fixture"]==true)
    }));
    let fixture_passed = job.piazza.as_ref().is_some_and(|s| s.waiting)
        && (scenario.case == Case::Discussion || (file_ok && read_verified));
    Ok(
        json!({"fixture_passed":fixture_passed,"coordinator_read_verified":read_verified,"simulation":true,"quality_claim":false,"job":job.id,"status":job.status,"waiting":job.piazza.as_ref().is_some_and(|s|s.waiting),"file_matches_fixture":file_ok,"real_gpt_tokens":job.total_gpt_tokens(),"fixture_turns":job.usage.len(),"usage":job.usage}),
    )
}

#[cfg(test)]
#[path = "simulation_tests.rs"]
mod tests;
