use super::*;

const AUTHORS: [&str; 3] = ["gpt-6-luna", "gpt-6.2-sol", "gpt-6.2-astra"];
const JUDGE: &str = "gpt-6.2-astra";

#[derive(Serialize, Deserialize)]
struct Suite {
    prompt: String,
    fixture: Study,
    pub inputs_sha256: String,
    jobs: Vec<String>,
}

/// Reusing a folder resumes its persisted jobs. No failed/uncertain call is silently repeated.
pub fn run(
    root: PathBuf,
    settings: Settings,
    prompt: String,
    fixture: Study,
    stop: &AtomicBool,
    notify: impl Fn(&Job, &str),
) -> Result<Vec<Job>> {
    fs::create_dir_all(&root)?;
    let root = root.canonicalize()?;
    let lease = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("confronto.lock"))?;
    lease
        .try_lock()
        .context("Questo confronto è già in esecuzione in un'altra finestra o processo")?;
    let manifest = root.join("confronto.json");
    let mut suite: Suite = if manifest.is_file() {
        let existing: Suite = serde_json::from_slice(&fs::read(&manifest)?)?;
        ensure!(
            existing.prompt == prompt && existing.fixture.sources == fixture.sources,
            "Questo confronto usa un altro prompt o altre fonti. Scegli una nuova cartella per un nuovo confronto"
        );
        existing
    } else {
        let suite = Suite {
            prompt,
            fixture: fixture.fresh(),
            inputs_sha256: String::new(),
            jobs: vec![],
        };
        fs::write(&manifest, serde_json::to_vec_pretty(&suite)?)?;
        suite
    };
    if !suite.inputs_sha256.is_empty() {
        ensure!(
            suite.inputs_sha256 == input_hash(&suite)?,
            "I profili o gli input del confronto sono cambiati. Usa una nuova cartella per mantenere confrontabili le prove"
        );
    } else if !suite.fixture.evidence_empty() {
        suite.inputs_sha256 = input_hash(&suite)?;
        fs::write(&manifest, serde_json::to_vec_pretty(&suite)?)?;
    }
    let catalog = chatgpt::models()?;
    for model in AUTHORS.into_iter().chain([JUDGE]) {
        ensure!(
            catalog.iter().any(|entry| entry.model == model),
            "Modello {model} assente dal catalogo dell'account; confronto interrotto senza sostituzioni"
        );
    }
    let mut results = vec![];
    for (index, author) in AUTHORS.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut job = if let Some(id) = suite.jobs.get(index) {
            metrics::jobs()?
                .into_iter()
                .find(|job| &job.id == id)
                .context("Checkpoint confronto mancante")?
        } else {
            let mut variant = settings.clone();
            variant.gitea = Default::default();
            variant.workspace = root.join(author.replace('.', "_"));
            fs::create_dir_all(&variant.workspace)?;
            variant.base = "http://127.0.0.1:1".into();
            variant.qwen = "DISATTIVATO".into();
            variant.roles = Some(
                Role::ALL
                    .into_iter()
                    .map(|role| {
                        (
                            role,
                            Route::Model(
                                if role == Role::Executor {
                                    *author
                                } else {
                                    JUDGE
                                }
                                .into(),
                            ),
                        )
                    })
                    .collect(),
            );
            // Diagnostic comparison uses its documented fixed levels, independently of a task proposal.
            variant.reasoning.clear();
            variant.approved_policy = None;
            variant.gpt = JUDGE.into();
            variant.allow_web = true;
            variant.allow_process = true;
            // Same preventive token allowance for every variant. Actual usage is always recorded.
            variant.gpt_token_budget = 24000;
            let mut job = Job::new(suite.prompt.clone(), variant);
            job.experiment = Some(suite.fixture.fresh());
            job.comparison = Some(root.to_string_lossy().into_owned());
            save(&job)?;
            suite.jobs.push(job.id.clone());
            fs::write(&manifest, serde_json::to_vec_pretty(&suite)?)?;
            job
        };
        if job.status != Status::Completed
            && job
                .experiment
                .as_ref()
                .is_some_and(|study| !study.uncertain())
        {
            let _ = super::run(&mut job, stop, &notify);
        }
        ensure!(
            job.local_tokens == 0,
            "Un confronto GPT ha usato il modello locale"
        );
        if suite.fixture.evidence_empty() {
            suite.fixture = job.experiment.as_ref().unwrap().fresh();
        }
        ensure!(
            !suite.fixture.evidence_empty(),
            "Non è stato possibile congelare le fonti per il confronto"
        );
        if suite.inputs_sha256.is_empty() {
            suite.inputs_sha256 = input_hash(&suite)?;
        }
        fs::write(&manifest, serde_json::to_vec_pretty(&suite)?)?;
        results.push(job);
        write_report(&root, &suite, &results)?;
    }
    Ok(results)
}

fn input_hash(suite: &Suite) -> Result<String> {
    Ok(studies::file_hash(&serde_json::to_vec(
        &json!({"question":suite.prompt,"sources":suite.fixture,"designer":include_str!("../../prompts/experiment_designer.md"),"reviewer":include_str!("../../prompts/experiment_reviewer.md"),"executor":roles::profile(Role::Executor),"verifier":roles::profile(Role::Verifier)}),
    )?))
}

fn write_report(root: &Path, suite: &Suite, jobs: &[Job]) -> Result<()> {
    let mut report = format!(
        "# Confronto GPT · preparazione scientifica\n\nStessa domanda, fonti congelate, autore low e revisore Astra high comune. Una prova per configurazione: confronto esplorativo, senza conclusioni statistiche. Qualità valutata dal modello su 4 dimensioni da 0 a 4; sintassi e self-test sono controlli eseguiti. Nessun checkpoint LLM eseguito.\n\nSHA-256 input: `{}`\n\n| Autore | Esito | Token GPT totali | Autore | Revisore | Durata attiva s | Bozze | Qualità /16 |\n|---|---|---:|---:|---:|---:|---:|---:|\n",
        suite.inputs_sha256
    );
    let mut total = 0;
    for job in jobs {
        let study = job.experiment.as_ref().unwrap();
        report.push_str(&format!(
            "| {} | {} | {} | {} | {} | {:.1} | {} | {} |\n",
            job.settings.model_for(Role::Executor),
            job.status,
            job.total_gpt_tokens(),
            job.role_tokens.get(&Role::Executor).unwrap_or(&0),
            job.role_tokens.get(&Role::Verifier).unwrap_or(&0),
            job.active_ms.unwrap_or(0) as f64 / 1000.,
            study.attempts(),
            study.score().map_or("n/d".into(), |s| s.to_string())
        ));
        total += job.total_gpt_tokens();
    }
    report.push_str(&format!("\nToken GPT effettivi registrati: **{total}**. I consumi di risposte prive di usage restano sconosciuti. Cache e ragionamento sono sottoinsiemi di input e output. I token dell'abbonamento non sono convertiti in euro o in quota residua.\n\n"));
    for job in jobs {
        report.push_str(&format!(
            "## {}\n\nIncarico `{}` · Qwen {} token.\n\n",
            job.settings.model_for(Role::Executor),
            job.id,
            job.local_tokens
        ));
        for line in history(&job.id)?
            .into_iter()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            report.push_str(&format!("```text\n{line}\n```\n\n"));
        }
        for path in &job.artifacts {
            let absolute = job.settings.workspace.join(path);
            let href = absolute
                .strip_prefix(root)
                .unwrap_or(&absolute)
                .to_string_lossy()
                .replace('\\', "/");
            report.push_str(&format!("- [{path}](<{href}>)\n"));
        }
        report.push_str("\n| Modello | Ruolo | Ragionamento | Input | Output | Totale | Cache | Token ragionamento | Secondi | Stato |\n|---|---|---|---:|---:|---:|---:|---:|---:|---|\n");
        for call in &job.usage {
            let number = |x: Option<u64>| x.map_or("n/d".to_owned(), |v| v.to_string());
            report.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                call.model,
                call.role,
                call.effort,
                number(call.input),
                number(call.output),
                number(call.total),
                number(call.cached),
                number(call.reasoning),
                call.duration_ms
                    .map_or("n/d".into(), |ms| format!("{:.1}", ms as f64 / 1000.)),
                call.status
            ));
        }
        report.push('\n');
    }
    fs::write(root.join("CONFRONTO.md"), report)?;
    fs::write(
        root.join("risultati.json"),
        serde_json::to_vec_pretty(jobs)?,
    )?;
    Ok(())
}

pub(crate) fn trial(root: PathBuf, seed_db: &Path) -> Result<()> {
    let conn = Connection::open_with_flags(seed_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let data:String=conn.query_row("SELECT data FROM jobs WHERE json_extract(data,'$.experiment') IS NOT NULL ORDER BY id DESC LIMIT 1",[],|row|row.get(0))?;
    let seed: Job = serde_json::from_str(&data)?;
    run(
        root,
        seed.settings,
        seed.prompt,
        seed.experiment.context("Ricerca precedente assente")?,
        &AtomicBool::new(false),
        |job, line| {
            println!(
                "{} · {} · {line}",
                job.settings.model_for(Role::Executor),
                job.status
            )
        },
    )?;
    Ok(())
}
