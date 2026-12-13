//! Banco di prova dei modelli del Mac. Le stesse prove deterministiche girano su ogni modello
//! selezionato del catalogo, con i parametri delle chiamate reali di DueAgenti, così da confrontare
//! per esempio Qwen 3.8 e Qwen4 prima di affidare loro un ruolo.

use super::*;

/// A single deterministic check sent to every selected model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Probe {
    Reply,
    Action,
    Write,
    Edit,
    RustCode,
    NativeTools,
    LongContext,
}

impl Probe {
    pub const ALL: [Probe; 7] = [
        Probe::Reply,
        Probe::Action,
        Probe::Write,
        Probe::Edit,
        Probe::RustCode,
        Probe::NativeTools,
        Probe::LongContext,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Probe::Reply => "Risposta minima",
            Probe::Action => "Azione JSON",
            Probe::Write => "Scrittura WRITE",
            Probe::Edit => "Modifica EDIT",
            Probe::RustCode => "Codice Rust con test",
            Probe::NativeTools => "Tool calling nativo",
            Probe::LongContext => "Contesto lungo",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Probe::Reply => "Risponde soltanto PRONTO.",
            Probe::Action => {
                "Con il prompt reale dell'Esecutore sceglie l'azione read su nota.txt."
            }
            Probe::Write => "Scrive saluto.txt con il testo esatto nel formato WRITE.",
            Probe::Edit => {
                "Cambia una riga di config.txt con un blocco SEARCH/REPLACE nel formato EDIT."
            }
            Probe::RustCode => {
                "Implementa merge_ranges; rustc compila ed esegue i 4 test forniti dall'app."
            }
            Probe::NativeTools => "Chiama la funzione read_file dichiarata nel campo tools.",
            Probe::LongContext => {
                "Ritrova un codice nascosto in un testo lungo circa metà del contesto dichiarato."
            }
        }
    }

    /// The long context probe can take minutes on a Mac, so it is opt-in.
    pub fn default_selected(self) -> bool {
        self != Probe::LongContext
    }
}

/// Outcome of one probe on one model in one round.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trial {
    pub model: String,
    pub probe: Probe,
    pub round: u32,
    pub passed: bool,
    /// Duration of the model call only: Rust compilation and tests are excluded.
    pub duration_ms: u64,
    pub tokens: Option<u64>,
    pub note: String,
}

/// First call to each model, which may include loading it on the Mac.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Warmup {
    pub model: String,
    pub duration_ms: u64,
    pub ok: bool,
    pub note: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Outcome {
    pub warmups: Vec<Warmup>,
    pub trials: Vec<Trial>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub base: String,
    pub models: Vec<String>,
    pub probes: Vec<Probe>,
    pub repetitions: u32,
    pub folder: PathBuf,
    /// Record the calls in the ledger shown by «Consumi e confronti».
    pub record: bool,
}

/// Aggregated results for a model, optionally restricted to one probe.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub model: String,
    pub probe: Option<Probe>,
    pub passed: usize,
    pub runs: usize,
    pub median_ms: Option<u64>,
    /// Mean over the calls whose usage was reported.
    pub tokens: Option<u64>,
}

const ACTION_STATE: &str = "Original assignment: Correggi un refuso nel file nota.txt della cartella di lavoro.\nMilestone: Leggi nota.txt prima di modificarlo\nAcceptance criteria: Il contenuto attuale di nota.txt è stato letto con lo strumento read\nLocal feedback: \nFiles produced: \nRecent checks: ";
const WRITE_STATE: &str = "Original assignment: Crea il file saluto.txt che contiene esattamente il testo: ciao mondo\nMilestone: Scrivi saluto.txt\nAcceptance criteria: saluto.txt contiene esattamente ciao mondo\nLocal feedback: \nFiles produced: \nRecent checks: ";

const EDIT_FILE: &str = "# Configurazione del servizio\nnome = archivio\nporta = 8080\nlog = info\n# porta di riserva: 8081\n";
const EDIT_EXPECTED: &str = "# Configurazione del servizio\nnome = archivio\nporta = 9090\nlog = info\n# porta di riserva: 8081\n";

/// The Executor state of the edit probe: the file was already read and only one line changes.
fn edit_state() -> String {
    format!(
        "Original assignment: In config.txt cambia la porta da 8080 a 9090 e lascia invariato tutto il resto.\nMilestone: Aggiorna la porta in config.txt\nAcceptance criteria: config.txt contiene porta = 9090 e le altre righe invariate\nLocal feedback: config.txt è già stato letto: il contenuto attuale è negli ultimi controlli.\nFiles produced: \nRecent checks: ESTRATTO config.txt\n{EDIT_FILE}"
    )
}

/// Runs every selected probe on every selected model and saves `risultati.json` and `BANCO.md`
/// in the configured folder after each result, so an interruption keeps what was measured.
pub fn run(config: &Config, stop: &AtomicBool, progress: &dyn Fn(&str)) -> Result<Outcome> {
    ensure!(
        !config.models.is_empty(),
        "Seleziona almeno un modello del Mac"
    );
    ensure!(!config.probes.is_empty(), "Seleziona almeno una prova");
    ensure!(
        (1..=5).contains(&config.repetitions),
        "Le ripetizioni vanno da 1 a 5"
    );
    let catalog = provider::catalog(&config.base)?;
    let mut windows = BTreeMap::new();
    for model in &config.models {
        let entry = catalog
            .iter()
            .find(|entry| &entry.id == model)
            .with_context(|| format!("{model} non è nel catalogo del Mac. Aggiorna il catalogo"))?;
        windows.insert(model.clone(), entry.context_window());
    }
    fs::create_dir_all(&config.folder)?;
    let folder = config.folder.canonicalize()?;
    let mut bench = Bench::new(config, &folder)?;
    let mut outcome = Outcome::default();
    for model in &config.models {
        let window = windows[model];
        ensure!(
            !stop.load(Ordering::Relaxed),
            "Banco interrotto. I risultati raccolti sono in {}",
            folder.display()
        );
        progress(&format!("{model} · primo avvio"));
        let warmup = bench.warmup(model, window)?;
        progress(&format!(
            "{model} · primo avvio in {}{}",
            seconds(warmup.duration_ms),
            if warmup.ok { "" } else { " · non riuscito" }
        ));
        outcome.warmups.push(warmup);
        bench.persist(config, &outcome)?;
        for round in 1..=config.repetitions {
            for &probe in &config.probes {
                ensure!(
                    !stop.load(Ordering::Relaxed),
                    "Banco interrotto. I risultati raccolti sono in {}",
                    folder.display()
                );
                progress(&format!(
                    "{model} · {} · giro {round}/{}",
                    probe.label(),
                    config.repetitions
                ));
                let trial = bench.trial(model, window, probe, round, stop)?;
                progress(&format!(
                    "{model} · {} · {} in {}{}",
                    probe.label(),
                    if trial.passed {
                        "superata"
                    } else {
                        "non superata"
                    },
                    seconds(trial.duration_ms),
                    if trial.note.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", clip(&trial.note.replace(['\r', '\n'], " "), 160))
                    }
                ));
                outcome.trials.push(trial);
                bench.persist(config, &outcome)?;
            }
        }
    }
    Ok(outcome)
}

/// Groups the trials by model, and by probe when requested, in the order they were run.
pub fn rows(outcome: &Outcome, by_probe: bool) -> Vec<Row> {
    let mut keys: Vec<(String, Option<Probe>)> = Vec::new();
    for trial in &outcome.trials {
        let key = (trial.model.clone(), by_probe.then_some(trial.probe));
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.into_iter()
        .map(|(model, probe)| {
            let group: Vec<&Trial> = outcome
                .trials
                .iter()
                .filter(|t| t.model == model && probe.is_none_or(|p| t.probe == p))
                .collect();
            let mut times: Vec<u64> = group.iter().map(|t| t.duration_ms).collect();
            times.sort_unstable();
            let known: Vec<u64> = group.iter().filter_map(|t| t.tokens).collect();
            Row {
                passed: group.iter().filter(|t| t.passed).count(),
                runs: group.len(),
                median_ms: median(&times),
                tokens: (!known.is_empty()).then(|| known.iter().sum::<u64>() / known.len() as u64),
                model,
                probe,
            }
        })
        .collect()
}

fn median(sorted: &[u64]) -> Option<u64> {
    match sorted.len() {
        0 => None,
        n if n % 2 == 1 => Some(sorted[n / 2]),
        n => Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2),
    }
}

pub fn seconds(ms: u64) -> String {
    format!("{:.1} s", ms as f64 / 1000.0).replace('.', ",")
}

/// Markdown report with the setup, the summaries and every single result.
pub fn report(config: &Config, outcome: &Outcome) -> String {
    let cell = |text: &str| text.replace('|', "/").replace(['\r', '\n'], " ");
    let tokens = |value: Option<u64>| value.map_or("n/d".to_owned(), |t| t.to_string());
    let median = |value: Option<u64>| value.map_or("n/d".to_owned(), seconds);
    let mut text = format!(
        "# Banco modelli Mac\n\nIndirizzo `{}` · {} {} · prove: {}.\n\nOgni prova usa i parametri delle chiamate reali di DueAgenti: ragionamento massimo, temperatura 0,2, nessuno streaming. I tempi misurano solo la risposta del modello, rete Tailscale compresa; compilazione e test Rust sono esclusi. Con poche ripetizioni il confronto è esplorativo, non una classifica definitiva.\n\n## Primo avvio\n\nLa prima chiamata a ogni modello può includere il caricamento sul Mac e non entra nelle medie.\n\n| Modello | Tempo | Esito |\n|---|---:|---|\n",
        config.base,
        config.repetitions,
        if config.repetitions == 1 {
            "ripetizione"
        } else {
            "ripetizioni"
        },
        config
            .probes
            .iter()
            .map(|p| p.label())
            .collect::<Vec<_>>()
            .join(", ")
    );
    for warmup in &outcome.warmups {
        text.push_str(&format!(
            "| {} | {} | {} |\n",
            cell(&warmup.model),
            seconds(warmup.duration_ms),
            if warmup.ok {
                "riuscito".to_owned()
            } else {
                cell(&warmup.note)
            }
        ));
    }
    text.push_str("\n## Riepilogo per modello\n\n| Modello | Superate | Tempo mediano | Token medi per chiamata |\n|---|---:|---:|---:|\n");
    for row in rows(outcome, false) {
        text.push_str(&format!(
            "| {} | {}/{} | {} | {} |\n",
            cell(&row.model),
            row.passed,
            row.runs,
            median(row.median_ms),
            tokens(row.tokens)
        ));
    }
    text.push_str("\n## Per prova\n\n| Modello | Prova | Superate | Tempo mediano | Token medi |\n|---|---|---:|---:|---:|\n");
    for row in rows(outcome, true) {
        text.push_str(&format!(
            "| {} | {} | {}/{} | {} | {} |\n",
            cell(&row.model),
            row.probe.map_or("", Probe::label),
            row.passed,
            row.runs,
            median(row.median_ms),
            tokens(row.tokens)
        ));
    }
    text.push_str("\n## Esiti\n\n| Modello | Prova | Giro | Esito | Tempo | Token | Nota |\n|---|---|---:|---|---:|---:|---|\n");
    for trial in &outcome.trials {
        text.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            cell(&trial.model),
            trial.probe.label(),
            trial.round,
            if trial.passed {
                "superata"
            } else {
                "non superata"
            },
            seconds(trial.duration_ms),
            tokens(trial.tokens),
            cell(&clip(&trial.note, 300))
        ));
    }
    text
}

/// A timed model call. The outer `Result` of the methods returning it reports ledger failures,
/// which abort the bench; `result` reports the call itself, which only fails the probe.
struct Call<T> {
    result: Result<T>,
    ms: u64,
}

struct Check {
    passed: bool,
    tokens: Option<u64>,
    note: String,
    ms: u64,
}

struct Bench<'a> {
    client: reqwest::blocking::Client,
    base: &'a str,
    folder: &'a Path,
    /// Carries the settings for the Executor prompt and, when recording, the usage ledger.
    job: Job,
    record: bool,
}

impl<'a> Bench<'a> {
    fn new(config: &'a Config, folder: &'a Path) -> Result<Self> {
        let settings: Settings = serde_json::from_value(json!({
            "roles": {},
            "workspace": folder,
            "base": config.base,
            "qwen": config.models[0],
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false
        }))?;
        let mut job = Job::new(
            format!("Banco modelli Mac · {}", config.models.join(", ")),
            settings,
        );
        job.planning_only = true;
        job.comparison = Some(format!(
            "Banco Mac · {}",
            folder
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
        job.status = "Banco modelli Mac".into();
        if config.record {
            save(&job)?;
        }
        Ok(Self {
            client: provider::client()?,
            base: &config.base,
            folder,
            job,
            record: config.record,
        })
    }

    fn begin(&mut self, model: &str, label: &str) -> Result<Option<(usize, Instant)>> {
        Ok(if self.record {
            Some(metrics::begin(
                &mut self.job,
                model,
                true,
                label,
                "maximum",
            )?)
        } else {
            None
        })
    }

    fn settle(
        &mut self,
        ticket: Option<(usize, Instant)>,
        outcome: std::result::Result<u64, &anyhow::Error>,
    ) -> Result<()> {
        let Some(ticket) = ticket else {
            return Ok(());
        };
        match outcome {
            Ok(tokens) => {
                self.job.local_tokens += tokens;
                metrics::finish(&mut self.job, ticket, None, Some(tokens), true)
            }
            Err(error) => metrics::failure(&mut self.job, ticket, error),
        }
    }

    fn ask(
        &mut self,
        model: &str,
        window: Option<usize>,
        label: &str,
        messages: &[Value],
    ) -> Result<Call<(String, u64)>> {
        let ticket = self.begin(model, label)?;
        let mut context = provider::LocalContext::new(window);
        let started = Instant::now();
        let result =
            provider::generate_reply(&self.client, self.base, model, &mut context, messages);
        let ms = started.elapsed().as_millis() as u64;
        self.settle(ticket, result.as_ref().map(|(_, tokens)| *tokens))?;
        Ok(Call { result, ms })
    }

    fn tool_call(
        &mut self,
        model: &str,
        window: Option<usize>,
        label: &str,
    ) -> Result<Call<(Option<(String, Value)>, u64)>> {
        let ticket = self.begin(model, label)?;
        let context = provider::LocalContext::new(window);
        let started = Instant::now();
        let result = provider::native_tool_call(
            &self.client,
            self.base,
            model,
            &context,
            "Read the file nota.txt with the read_file tool.",
        );
        let ms = started.elapsed().as_millis() as u64;
        self.settle(ticket, result.as_ref().map(|(_, tokens)| *tokens))?;
        Ok(Call { result, ms })
    }

    fn warmup(&mut self, model: &str, window: Option<usize>) -> Result<Warmup> {
        let call = self.ask(
            model,
            window,
            "Banco · primo avvio",
            &[json!({"role":"user","content":"Rispondi solo OK."})],
        )?;
        Ok(Warmup {
            model: model.into(),
            duration_ms: call.ms,
            ok: call.result.is_ok(),
            note: call
                .result
                .err()
                .map(|error| redact(&clip(&format!("{error:#}"), 300)))
                .unwrap_or_default(),
        })
    }

    fn trial(
        &mut self,
        model: &str,
        window: Option<usize>,
        probe: Probe,
        round: u32,
        stop: &AtomicBool,
    ) -> Result<Trial> {
        let label = format!("Banco · {}", probe.label());
        let check = match probe {
            Probe::Reply => {
                let call = self.ask(
                    model,
                    window,
                    &label,
                    &[json!({"role":"user","content":"Rispondi solo con la parola PRONTO, senza altro testo."})],
                )?;
                judge(call, |text| {
                    let clean = text
                        .trim()
                        .trim_matches(|c: char| ".\"'*`".contains(c))
                        .trim();
                    (
                        clean.eq_ignore_ascii_case("PRONTO"),
                        format!("Risposta: {}", clip(text, 160)),
                    )
                })
            }
            Probe::Action => {
                let messages = [
                    json!({"role":"system","content":workflow::executor_system(&self.job)}),
                    json!({"role":"user","content":ACTION_STATE}),
                ];
                let call = self.ask(model, window, &label, &messages)?;
                judge(call, |text| match parse_action(text) {
                    Ok(Action::Read { path, .. }) if same_path(&path, "nota.txt") => {
                        (true, String::new())
                    }
                    Ok(_) => (false, format!("Azione diversa · {}", action_shape(text))),
                    Err(error) => (
                        false,
                        format!("Formato non valido: {error} · {}", action_shape(text)),
                    ),
                })
            }
            Probe::Write => {
                let messages = [
                    json!({"role":"system","content":workflow::executor_system(&self.job)}),
                    json!({"role":"user","content":WRITE_STATE}),
                ];
                let call = self.ask(model, window, &label, &messages)?;
                judge(call, |text| match parse_action(text) {
                    Ok(Action::Write { path, content })
                        if same_path(&path, "saluto.txt") && content.trim_end() == "ciao mondo" =>
                    {
                        (true, String::new())
                    }
                    Ok(Action::Write { path, content }) => (
                        false,
                        format!("Scritto {path} con {:?}", clip(content.trim_end(), 80)),
                    ),
                    Ok(_) => (false, format!("Azione diversa · {}", action_shape(text))),
                    Err(error) => (
                        false,
                        format!("Formato non valido: {error} · {}", action_shape(text)),
                    ),
                })
            }
            Probe::Edit => {
                let messages = [
                    json!({"role":"system","content":workflow::executor_system(&self.job)}),
                    json!({"role":"user","content":edit_state()}),
                ];
                let call = self.ask(model, window, &label, &messages)?;
                judge(call, |text| match parse_action(text) {
                    Ok(Action::Edit { path, edits }) if same_path(&path, "config.txt") => {
                        match block_edit::apply("config.txt", EDIT_FILE, &edits) {
                            Ok((content, _)) if content == EDIT_EXPECTED => (true, String::new()),
                            Ok((content, _)) => (
                                false,
                                format!("Risultato diverso: {:?}", clip(&content, 160)),
                            ),
                            Err(error) => (
                                false,
                                format!(
                                    "Blocchi non applicabili: {}",
                                    clip(&error.to_string(), 240)
                                ),
                            ),
                        }
                    }
                    Ok(Action::Write { .. }) => (
                        false,
                        "Ha riscritto il file con WRITE invece di usare EDIT".into(),
                    ),
                    Ok(_) => (false, format!("Azione diversa · {}", action_shape(text))),
                    Err(error) => (
                        false,
                        format!("Formato non valido: {error} · {}", action_shape(text)),
                    ),
                })
            }
            Probe::RustCode => {
                let call = self.ask(
                    model,
                    window,
                    &label,
                    &[
                        json!({"role":"system","content":"Follow the requested JSON format. Produce only the function, no explanations."}),
                        json!({"role":"user","content":team_trial::CODE_TASK}),
                    ],
                )?;
                let dir = self
                    .folder
                    .join("codice")
                    .join(format!("{}-{round}", slug(model)));
                match call.result {
                    Ok((text, tokens)) => {
                        let (passed, note) = compile_contract(&dir, &text, stop)
                            .unwrap_or_else(|error| (false, format!("{error:#}")));
                        Check {
                            passed,
                            tokens: known(tokens),
                            note,
                            ms: call.ms,
                        }
                    }
                    Err(error) => failed_call(&error, call.ms),
                }
            }
            Probe::NativeTools => {
                let call = self.tool_call(model, window, &label)?;
                match call.result {
                    Ok((Some((name, arguments)), tokens)) => {
                        let passed = name == "read_file"
                            && arguments["path"]
                                .as_str()
                                .is_some_and(|path| same_path(path, "nota.txt"));
                        Check {
                            passed,
                            tokens: known(tokens),
                            note: if passed {
                                String::new()
                            } else {
                                format!("Chiamata {name} con {}", clip(&arguments.to_string(), 120))
                            },
                            ms: call.ms,
                        }
                    }
                    Ok((None, tokens)) => Check {
                        passed: false,
                        tokens: known(tokens),
                        note: "Nessuna chiamata a strumento: il server o il modello ignorano il campo tools".into(),
                        ms: call.ms,
                    },
                    Err(error) => failed_call(&error, call.ms),
                }
            }
            Probe::LongContext => {
                let (prompt, code) = haystack(window, model, round);
                let call = self.ask(
                    model,
                    window,
                    &label,
                    &[json!({"role":"user","content":prompt})],
                )?;
                judge(call, |text| {
                    (
                        text.contains(&code),
                        format!("Atteso {code}, risposta: {}", clip(text, 120)),
                    )
                })
            }
        };
        Ok(Trial {
            model: model.into(),
            probe,
            round,
            passed: check.passed,
            duration_ms: check.ms,
            tokens: check.tokens,
            note: if check.passed {
                String::new()
            } else {
                redact(&check.note)
            },
        })
    }

    fn persist(&self, config: &Config, outcome: &Outcome) -> Result<()> {
        fs::write(
            self.folder.join("risultati.json"),
            serde_json::to_vec_pretty(outcome)?,
        )?;
        fs::write(self.folder.join("BANCO.md"), report(config, outcome))?;
        if self.record {
            save(&self.job)?;
        }
        Ok(())
    }
}

fn known(tokens: u64) -> Option<u64> {
    (tokens > 0).then_some(tokens)
}

fn failed_call(error: &anyhow::Error, ms: u64) -> Check {
    Check {
        passed: false,
        tokens: None,
        note: clip(&format!("Chiamata fallita: {error:#}"), 300),
        ms,
    }
}

fn judge(call: Call<(String, u64)>, verdict: impl FnOnce(&str) -> (bool, String)) -> Check {
    match call.result {
        Ok((text, tokens)) if text.trim().is_empty() => Check {
            passed: false,
            tokens: known(tokens),
            note: "Risposta vuota o troncata dal limite di token".into(),
            ms: call.ms,
        },
        Ok((text, tokens)) => {
            let (passed, note) = verdict(&text);
            Check {
                passed,
                tokens: known(tokens),
                note,
                ms: call.ms,
            }
        }
        Err(error) => failed_call(&error, call.ms),
    }
}

fn same_path(given: &str, expected: &str) -> bool {
    given.trim().replace('\\', "/").trim_start_matches("./") == expected
}

fn slug(model: &str) -> String {
    model
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Compiles the model's `merge_ranges` with the fixed contract and runs the four tests.
fn compile_contract(dir: &Path, answer: &str, stop: &AtomicBool) -> Result<(bool, String)> {
    let code = parse::<Value>(answer)
        .ok()
        .and_then(|value| value["code"].as_str().map(str::to_owned))
        .context("Risposta senza JSON {\"code\": ...}")?;
    fs::create_dir_all(dir)?;
    fs::write(
        dir.join("case.rs"),
        format!("{code}\n{}", team_trial::CONTRACT),
    )?;
    let mut started = false;
    let mut compile = provider::hidden("rustc.exe");
    compile
        .args([
            "--test",
            "--edition=2024",
            "case.rs",
            "-o",
            "case-tests.exe",
        ])
        .current_dir(dir);
    let (built, output) = process_output(&mut compile, stop, &mut started)?;
    if !built {
        return Ok((
            false,
            format!("Compilazione fallita · {}", clip_tail(&output, 600)),
        ));
    }
    let mut tests = provider::hidden(dir.join("case-tests.exe"));
    tests.current_dir(dir);
    let (tested, output) = process_output(&mut tests, stop, &mut started)?;
    let passed = tested && output.contains("4 passed; 0 failed");
    Ok((
        passed,
        if passed {
            String::new()
        } else {
            format!("Test non superati · {}", clip_tail(&output, 600))
        },
    ))
}

/// A long filler text with one control code hidden at 60%, sized to about half of the declared
/// context. The first line and the code change with model and round, defeating prompt caches.
fn haystack(window: Option<usize>, model: &str, round: u32) -> (String, String) {
    let target_tokens = (window.unwrap_or(8192) / 2).min(32_000);
    let seed = model.bytes().fold(round, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let code = format!("AZ-{:04}", 1000 + seed % 9000);
    let lines = target_tokens * 3 / 90;
    let needle_at = lines * 3 / 5;
    let mut text = format!("Sessione di prova {seed}. Leggi tutto il registro.\n");
    for i in 0..lines {
        if i == needle_at {
            text.push_str(&format!(
                "Nota speciale: il codice di controllo della sessione è {code}.\n"
            ));
        }
        text.push_str(&format!(
            "Registro {i:05}: la valvola {} segna {} unità di pressione e resta nella norma.\n",
            (i * 7 + seed as usize) % 97,
            (i * 13) % 50 + 10
        ));
    }
    text.push_str(
        "\nDomanda: qual è il codice di controllo della sessione? Rispondi solo con il codice.",
    );
    (text, code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    /// Serves the given JSON bodies in order and returns the request bodies it received.
    fn serve(responses: Vec<Value>) -> (String, std::thread::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for response in responses {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut input = BufReader::new(&mut socket);
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    assert_ne!(input.read_line(&mut header).unwrap(), 0);
                    if header == "\r\n" {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                input.read_exact(&mut body).unwrap();
                requests.push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                let reply = response.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
            requests
        });
        (base, server)
    }

    fn text(content: &str, tokens: u64) -> Value {
        json!({"choices":[{"finish_reason":"stop","message":{"content":content}}],"usage":{"total_tokens":tokens}})
    }

    fn config(base: String, folder: &Path, models: &[&str], probes: Vec<Probe>) -> Config {
        Config {
            base,
            models: models.iter().map(|m| m.to_string()).collect(),
            probes,
            repetitions: 1,
            folder: folder.to_path_buf(),
            record: false,
        }
    }

    #[test]
    fn scores_each_probe_per_model_and_writes_the_report() {
        let folder = tempfile::tempdir().unwrap();
        let catalog = json!({"data":[
            {"id":"buono","meta":{"n_ctx":65536}},
            {"id":"debole","meta":{"n_ctx":8192}}
        ]});
        let (base, server) = serve(vec![
            catalog,
            text("OK", 5),
            text("PRONTO", 7),
            text(r#"{"action":"read","path":"nota.txt"}"#, 40),
            text("WRITE saluto.txt\nciao mondo\n", 30),
            json!({"choices":[{"finish_reason":"tool_calls","message":{"content":"","tool_calls":[
                {"type":"function","function":{"name":"read_file","arguments":"{\"path\":\"nota.txt\"}"}}
            ]}}],"usage":{"total_tokens":20}}),
            text("OK", 5),
            text("Certo! Ecco: PRONTO.", 9),
            text("Leggerò il file nota.txt", 11),
            json!({"choices":[{"finish_reason":"length","message":{"content":"WRITE saluto.txt\nciao"}}]}),
            text("Posso leggere nota.txt per te.", 12),
        ]);
        let probes = vec![
            Probe::Reply,
            Probe::Action,
            Probe::Write,
            Probe::NativeTools,
        ];
        let config = config(base, folder.path(), &["buono", "debole"], probes);
        let outcome = run(&config, &AtomicBool::new(false), &|_| {}).unwrap();
        let requests = server.join().unwrap();

        assert_eq!(outcome.warmups.len(), 2);
        assert!(outcome.warmups.iter().all(|w| w.ok));
        let summary = rows(&outcome, false);
        assert_eq!((summary[0].model.as_str(), summary[0].passed), ("buono", 4));
        assert_eq!(
            (
                summary[1].model.as_str(),
                summary[1].passed,
                summary[1].runs
            ),
            ("debole", 0, 4)
        );
        assert_eq!(summary[0].tokens, Some((7 + 40 + 30 + 20) / 4));
        let truncated = outcome
            .trials
            .iter()
            .find(|t| t.model == "debole" && t.probe == Probe::Write)
            .unwrap();
        assert!(truncated.note.contains("troncata"), "{}", truncated.note);
        let missing_tool = outcome
            .trials
            .iter()
            .find(|t| t.model == "debole" && t.probe == Probe::NativeTools)
            .unwrap();
        assert!(missing_tool.note.contains("tools"), "{}", missing_tool.note);

        // The Executor probes use the real Executor prompt; only the tool probe declares tools.
        let executor = requests[3]["messages"][0]["content"].as_str().unwrap();
        assert!(executor.starts_with("You are DueAgenti's executor"));
        assert_eq!(requests[5]["tools"][0]["function"]["name"], "read_file");
        assert!(requests[2].get("tools").is_none());
        assert_eq!(requests[2]["reasoning_effort"], "xhigh");

        let report = fs::read_to_string(folder.path().join("BANCO.md")).unwrap();
        assert!(report.contains("| buono | 4/4 |"), "{report}");
        assert!(report.contains("| debole | 0/4 |"), "{report}");
        let saved: Outcome =
            serde_json::from_slice(&fs::read(folder.path().join("risultati.json")).unwrap())
                .unwrap();
        assert_eq!(saved.trials.len(), 8);
    }

    #[test]
    fn edit_probe_applies_the_blocks_to_the_fixture() {
        let folder = tempfile::tempdir().unwrap();
        let (base, server) = serve(vec![
            json!({"data":[
                {"id":"preciso","meta":{"n_ctx":65536}},
                {"id":"riscrive","meta":{"n_ctx":65536}},
                {"id":"ambiguo","meta":{"n_ctx":65536}}
            ]}),
            text("OK", 5),
            text(
                "EDIT config.txt\n<<<<<<< SEARCH\nporta = 8080\n=======\nporta = 9090\n>>>>>>> REPLACE\n",
                25,
            ),
            text("OK", 5),
            text(&format!("WRITE config.txt\n{EDIT_EXPECTED}"), 60),
            text("OK", 5),
            text(
                "EDIT config.txt\n<<<<<<< SEARCH\nporta\n=======\nporta = 9090\n>>>>>>> REPLACE",
                20,
            ),
        ]);
        let config = config(
            base,
            folder.path(),
            &["preciso", "riscrive", "ambiguo"],
            vec![Probe::Edit],
        );
        let outcome = run(&config, &AtomicBool::new(false), &|_| {}).unwrap();
        let requests = server.join().unwrap();
        let notes: Vec<_> = outcome
            .trials
            .iter()
            .map(|t| (t.model.as_str(), t.passed, t.note.as_str()))
            .collect();
        assert_eq!(notes[0], ("preciso", true, ""));
        assert_eq!(
            notes[1],
            (
                "riscrive",
                false,
                "Ha riscritto il file con WRITE invece di usare EDIT"
            )
        );
        assert!(
            !notes[2].1 && notes[2].2.starts_with("Blocchi non applicabili"),
            "{:?}",
            notes[2]
        );
        let executor = requests[2]["messages"][0]["content"].as_str().unwrap();
        assert!(executor.contains("<<<<<<< SEARCH"), "{executor}");
    }

    #[test]
    fn rust_probe_compiles_the_answer_against_the_fixed_contract() {
        let folder = tempfile::tempdir().unwrap();
        let correct = r#"pub fn merge_ranges(ranges: Vec<(i32,i32)>) -> Vec<(i32,i32)> {
    let mut r: Vec<(i32,i32)> = ranges.into_iter().map(|(a,b)| if a <= b {(a,b)} else {(b,a)}).collect();
    r.sort();
    let mut out: Vec<(i32,i32)> = Vec::new();
    for (a,b) in r {
        if let Some(last) = out.last_mut() {
            if i64::from(a) <= i64::from(last.1) + 1 { last.1 = last.1.max(b); continue; }
        }
        out.push((a,b));
    }
    out
}"#;
        let without_adjacency = correct.replace("+ 1", "");
        let answer = |code: &str| text(&json!({ "code": code }).to_string(), 90);
        let (base, server) = serve(vec![
            json!({"data":[{"id":"esatto"},{"id":"approssimato"}]}),
            text("OK", 3),
            answer(correct),
            text("OK", 3),
            answer(&without_adjacency),
        ]);
        let config = config(
            base,
            folder.path(),
            &["esatto", "approssimato"],
            vec![Probe::RustCode],
        );
        let outcome = run(&config, &AtomicBool::new(false), &|_| {}).unwrap();
        server.join().unwrap();
        assert!(outcome.trials[0].passed, "{}", outcome.trials[0].note);
        assert!(!outcome.trials[1].passed);
        assert!(outcome.trials[1].note.starts_with("Test non superati"));
        assert!(folder.path().join("codice/esatto-1/case.rs").is_file());
    }

    #[test]
    fn unreachable_mac_and_unknown_models_stop_before_any_probe() {
        let folder = tempfile::tempdir().unwrap();
        let unreachable = config(
            "http://127.0.0.1:1/v1".into(),
            folder.path(),
            &["qwen"],
            vec![Probe::Reply],
        );
        let error = run(&unreachable, &AtomicBool::new(false), &|_| {}).unwrap_err();
        assert!(format!("{error:#}").contains("Mac irraggiungibile"));

        let (base, server) = serve(vec![json!({"data":[{"id":"qwen3.8-flash-next"}]})]);
        let unknown = config(base, folder.path(), &["qwen4"], vec![Probe::Reply]);
        let error = run(&unknown, &AtomicBool::new(false), &|_| {}).unwrap_err();
        server.join().unwrap();
        assert!(error.to_string().contains("qwen4 non è nel catalogo"));
        assert!(!folder.path().join("BANCO.md").exists());
    }

    #[test]
    fn long_context_prompt_fits_the_declared_window_and_varies_per_round() {
        for window in [None, Some(2048), Some(8192), Some(65536), Some(262_144)] {
            let (prompt, code) = haystack(window, "qwen", 1);
            assert_eq!(prompt.matches(&code).count(), 1);
            let mut messages = vec![json!({"role":"user","content":prompt})];
            provider::LocalContext::new(window)
                .compact(&mut messages)
                .unwrap();
            let estimated = prompt.len() / 3;
            assert!(estimated >= (window.unwrap_or(8192) / 2).min(32_000) * 3 / 4);
        }
        assert_ne!(haystack(None, "qwen", 1), haystack(None, "qwen", 2));
        assert_ne!(haystack(None, "qwen", 1).1, haystack(None, "qwen4", 1).1);
    }

    #[test]
    fn median_and_row_grouping_follow_run_order() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[3, 9, 10]), Some(9));
        assert_eq!(median(&[3, 9, 10, 20]), Some(9));
        let trial = |model: &str, probe, passed, duration_ms| Trial {
            model: model.into(),
            probe,
            round: 1,
            passed,
            duration_ms,
            tokens: None,
            note: String::new(),
        };
        let outcome = Outcome {
            warmups: vec![],
            trials: vec![
                trial("b", Probe::Reply, true, 100),
                trial("a", Probe::Reply, false, 300),
                trial("b", Probe::Write, false, 200),
            ],
        };
        let models = rows(&outcome, false);
        assert_eq!(models[0].model, "b");
        assert_eq!((models[0].passed, models[0].runs), (1, 2));
        assert_eq!(models[0].median_ms, Some(150));
        assert_eq!(models[0].tokens, None);
        assert_eq!(rows(&outcome, true).len(), 3);
        assert_eq!(seconds(1560), "1,6 s");
    }
}
