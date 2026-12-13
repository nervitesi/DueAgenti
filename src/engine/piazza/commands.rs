//! Explicit CLI boundaries for Piazza. Preparation and input do not invoke models or grant consent.
use super::*;

pub const HELP: &str = "DueAgenti --piazza prepara --cartella <progetto esistente> (--prompt <testo>|--prompt-file <file>) [--modo piazza] [--discussione] [--profilo <json>] [--contesto intero|selettivo|auto] [--solo-gpt] [--web] [--processi]\nDueAgenti --piazza riprendi --incarico <id> [--solo-gpt]\nDueAgenti --piazza scrivi --incarico <id> --testo <testo> [--tipo domanda|direttiva|nuovo-argomento|riapri|chiudi-argomento|chiudi-stanza] [--argomento <id>] [--a <voce,voce|all>] [--rispondi-a <mN>] [--nonce <id>]\nDueAgenti --piazza mostra --incarico <id> [--argomento <id>]\nprepara salva in pausa, azzera i consensi e non avvia modelli. Apri l'app per approvare le voci. riprendi usa soltanto configurazione e consensi già salvati e può consumare il piano; nessun reinvio incerto automatico. scrivi accoda, non avvia. mostra restituisce al massimo 50 eventi. --solo-gpt rifiuta primari o sostituti locali, senza sostituirli. --simulazione è il comando offline separato. Singolo/Qualità, --tentativi e il confronto avanzato appartengono alla tappa v0.38 e non sono ancora eseguibili qui. Codici: 0 riuscito/help, 1 errore. Output JSON; progressi di riprendi su stderr.";

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub command: String,
    pub folder: Option<PathBuf>,
    pub prompt: Option<String>,
    pub prompt_file: Option<PathBuf>,
    pub profile: Option<PathBuf>,
    pub discussion: bool,
    pub context: Option<context::Mode>,
    pub cloud_only: bool,
    pub web: bool,
    pub process: bool,
    pub job: Option<String>,
    pub text: Option<String>,
    pub input_mode: inbox::Mode,
    pub thread: String,
    pub recipients: Vec<String>,
    pub reply: Option<String>,
    pub nonce: Option<String>,
}
fn value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    let value = args
        .next()
        .with_context(|| format!("Valore mancante per {flag}"))?;
    ensure!(
        !value.trim().is_empty() && !value.starts_with("--"),
        "Valore mancante per {flag}"
    );
    Ok(value)
}
pub fn parse(args: Vec<String>) -> Result<Option<Options>> {
    if args == ["--help"] || args == ["-h"] {
        return Ok(None);
    }
    let mut args = args.into_iter();
    let command = args
        .next()
        .context("Scegli prepara, riprendi, scrivi o mostra; --help per la guida")?;
    let allowed: &[&str] = match command.as_str() {
        "prepara" => &[
            "--cartella",
            "--prompt",
            "--prompt-file",
            "--modo",
            "--discussione",
            "--profilo",
            "--contesto",
            "--solo-gpt",
            "--web",
            "--processi",
        ],
        "riprendi" => &["--incarico", "--solo-gpt"],
        "scrivi" => &[
            "--incarico",
            "--testo",
            "--tipo",
            "--argomento",
            "--a",
            "--rispondi-a",
            "--nonce",
        ],
        "mostra" => &["--incarico", "--argomento"],
        _ => bail!("Comando Piazza sconosciuto: {command}"),
    };
    let mut options = Options {
        command: command.clone(),
        ..Default::default()
    };
    let mut seen = BTreeSet::new();
    while let Some(flag) = args.next() {
        ensure!(
            allowed.contains(&flag.as_str()),
            "Opzione non ammessa per {command}: {flag}"
        );
        ensure!(seen.insert(flag.clone()), "Opzione ripetuta: {flag}");
        match flag.as_str() {
            "--cartella" => options.folder = Some(value(&mut args, &flag)?.into()),
            "--prompt" => options.prompt = Some(value(&mut args, &flag)?),
            "--prompt-file" => options.prompt_file = Some(value(&mut args, &flag)?.into()),
            "--profilo" => options.profile = Some(value(&mut args, &flag)?.into()),
            "--modo" => ensure!(
                value(&mut args, &flag)? == "piazza",
                "Questa versione esegue --modo piazza; Singolo/Qualità richiedono v0.38"
            ),
            "--discussione" => options.discussion = true,
            "--solo-gpt" => options.cloud_only = true,
            "--web" => options.web = true,
            "--processi" => options.process = true,
            "--contesto" => {
                options.context = Some(context::Mode::parse(&value(&mut args, &flag)?)?)
            }
            "--incarico" => {
                let id = value(&mut args, &flag)?;
                ensure!(
                    id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
                    "ID incarico non valido"
                );
                options.job = Some(id);
            }
            "--testo" => options.text = Some(value(&mut args, &flag)?),
            "--tipo" => {
                options.input_mode = match value(&mut args, &flag)?.as_str() {
                    "domanda" => inbox::Mode::Question,
                    "direttiva" => inbox::Mode::Directive,
                    "nuovo-argomento" => inbox::Mode::NewThread,
                    "riapri" => inbox::Mode::Reopen,
                    "chiudi-argomento" => inbox::Mode::CloseThread,
                    "chiudi-stanza" => inbox::Mode::CloseRoom,
                    _ => bail!("Tipo di messaggio non supportato"),
                }
            }
            "--argomento" => {
                options.thread = value(&mut args, &flag)?;
                ensure!(options.thread.len() <= 100, "Argomento troppo lungo");
            }
            "--a" => {
                let recipients = value(&mut args, &flag)?;
                let mut unique = BTreeSet::new();
                for recipient in recipients.split(',').map(str::trim) {
                    ensure!(!recipient.is_empty(), "Destinatario vuoto");
                    unique.insert(if recipient == "all" {
                        "all".to_string()
                    } else {
                        VoiceId::parse(recipient)?.key().to_string()
                    });
                }
                options.recipients = if unique.contains("all") {
                    vec!["all".into()]
                } else {
                    unique.into_iter().collect()
                };
            }
            "--rispondi-a" => {
                let id = value(&mut args, &flag)?;
                ensure!(
                    id.strip_prefix('m')
                        .and_then(|n| n.parse::<u64>().ok())
                        .is_some_and(|n| n > 0),
                    "Risposta: usa mN con N positivo"
                );
                options.reply = Some(id);
            }
            "--nonce" => {
                let nonce = value(&mut args, &flag)?;
                ensure!(nonce.len() <= 96, "Nonce oltre 96 byte UTF-8");
                options.nonce = Some(nonce);
            }
            _ => unreachable!(),
        }
    }
    if command == "prepara" {
        ensure!(options.folder.is_some(), "Indica --cartella");
        ensure!(
            options.prompt.is_some() != options.prompt_file.is_some(),
            "Usa uno solo tra --prompt e --prompt-file"
        );
    } else {
        ensure!(options.job.is_some(), "Indica --incarico");
        if command == "scrivi" {
            ensure!(
                options.text.as_ref().is_some_and(|s| s.len() <= 32000),
                "Messaggio mancante o oltre 32000 byte UTF-8"
            );
        }
    }
    Ok(Some(options))
}
fn read_bounded(path: &Path, limit: u64) -> Result<String> {
    ensure!(path.metadata()?.len() <= limit, "File oltre {limit} byte");
    let text = fs::read_to_string(path)?;
    ensure!(text.len() as u64 <= limit, "File cresciuto oltre il limite");
    Ok(text)
}
fn cloud_only(config: &Config) -> Result<()> {
    ensure!(
        !config.needs_local(),
        "--solo-gpt: una voce o un sostituto attivo usa il Mac; modifica il profilo e riapprova, nessuna sostituzione automatica"
    );
    Ok(())
}
pub fn prepare(options: &Options, saved: Option<&Settings>) -> Result<Job> {
    let folder = options.folder.as_ref().context("Cartella mancante")?;
    ensure!(folder.is_dir(), "La cartella del progetto deve esistere");
    let workspace = folder.canonicalize()?;
    let prompt = if let Some(path) = &options.prompt_file {
        read_bounded(path, 32000)?
    } else {
        options.prompt.clone().context("Mandato mancante")?
    };
    ensure!(
        !prompt.trim().is_empty() && prompt.len() <= 32000,
        "Mandato vuoto o oltre 32000 byte UTF-8"
    );
    let mut settings = if let Some(saved) = saved {
        saved.clone()
    } else {
        serde_json::from_value(
            json!({"workspace":workspace,"base":"DISABLED-NO-LOCAL","qwen":"","gpt":"","effort":"low","max_reviews":0,"allow_process":false,"allow_web":false,"instant_check":false,"checkpoints":false,"block_edits":true}),
        )?
    };
    settings.workspace = workspace;
    settings.mode = WorkMode::Piazza;
    settings.approved_policy = None;
    settings.allow_web = options.web;
    settings.allow_process = options.process;
    settings.gitea = Default::default();
    settings.gemini = Default::default();
    settings.openrouter = Default::default();
    settings.luna = Default::default();
    settings.review_gpt = false;
    settings.quality_gpt = false;
    settings.dialogue_gpt = false;
    settings.plan_gpt = false;
    settings.gpt_art = false;
    settings.gpt_vectors = false;
    if let Some(context) = options.context {
        settings.context = context;
    }
    let mut config = if let Some(path) = &options.profile {
        Config::imported(&read_bounded(path, 256000)?)?
    } else {
        saved
            .and_then(|s| s.piazza.as_ref())
            .cloned()
            .unwrap_or_else(|| Config::manual(&settings))
    };
    ensure!(
        config.simulation.is_none(),
        "Un profilo fixture non prepara un incarico reale"
    );
    config.purpose = if options.discussion {
        Purpose::Discussion
    } else {
        Purpose::Delivery
    };
    ensure!(
        config.schema == 1
            && !config.initial_analysis
            && (1..=1000).contains(&config.max_cycles)
            && config.max_deep_calls <= config.max_cycles,
        "Profilo o limiti non supportati"
    );
    ensure!(
        config.profiles.iter().all(|(id, p)| *id == p.id),
        "Identità del profilo non coerente"
    );
    for profile in config.profiles.values_mut() {
        profile.accepted_hash.clear();
        profile.accepted_scope.clear();
        profile.reason = redact(&profile.reason);
    }
    if options.cloud_only {
        cloud_only(&config)?;
    }
    settings.piazza = Some(config);
    let mut job = Job::new(redact(&prompt), settings);
    job.status = Status::Paused;
    job.piazza = Some(protocol::State::first("Incarico preparato dalla CLI"));
    Ok(job)
}
fn selected(options: &Options) -> Result<Job> {
    let job =
        phone::job(options.job.as_deref().context("ID mancante")?)?.context("Incarico assente")?;
    ensure!(
        job.settings.mode == WorkMode::Piazza && !simulation::is(&job),
        "Questo comando richiede una Piazza reale; per fixture usa --simulazione"
    );
    ensure_writable_job(&job)?;
    Ok(job)
}
pub fn execute(options: Options) -> Result<Value> {
    match options.command.as_str() {
        "prepara" => {
            let saved = last_job()?;
            let job = prepare(&options, saved.as_ref().map(|j| &j.settings))?;
            save(&job)?;
            Ok(
                json!({"job":job.id,"status":job.status,"started":false,"consent_required":true,"workspace":job.settings.workspace,"purpose":job.settings.piazza.as_ref().unwrap().purpose}),
            )
        }
        "riprendi" => {
            let mut job = selected(&options)?;
            let config = job.settings.piazza.as_ref().context("Configura Piazza")?;
            if options.cloud_only {
                cloud_only(config)?;
            }
            config.validate_job(&job)?;
            super::super::run(&mut job, &AtomicBool::new(false), |_, line| {
                eprintln!("{line}")
            })?;
            Ok(
                json!({"job":job.id,"status":job.status,"waiting":job.piazza.as_ref().is_some_and(|s|s.waiting),"tokens_observed":job.total_gpt_tokens()}),
            )
        }
        "scrivi" => {
            let job = selected(&options)?;
            let nonce = options.nonce.unwrap_or_else(inbox::fresh_nonce);
            let nonce = format!("cli:{nonce}");
            chat::addressed(
                &job.id,
                &nonce,
                "cli",
                inbox::Input {
                    mode: options.input_mode,
                    text: options.text.context("Testo mancante")?,
                    thread_id: options.thread,
                    recipients: options.recipients,
                    reply_to: options.reply,
                },
            )?;
            Ok(json!({"job":job.id,"queued":true,"nonce":nonce,"started":false}))
        }
        "mostra" => {
            let job = selected(&options)?;
            let rows = events::window(
                &job.id,
                events::Window::Tail,
                (!options.thread.is_empty()).then_some(options.thread.as_str()),
                50,
            )?;
            for event in &rows {
                events::verify(event)?;
            }
            Ok(
                json!({"job":job.id,"status":job.status,"purpose":job.settings.piazza.as_ref().map(|c|c.purpose),"events":rows,"tokens_observed":job.total_gpt_tokens()}),
            )
        }
        _ => bail!("Comando non riconosciuto"),
    }
}
pub fn cli(args: Vec<String>) -> Result<()> {
    if let Some(options) = parse(args)? {
        println!("{}", execute(options)?);
    } else {
        println!("{HELP}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
