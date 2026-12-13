use super::*;

pub(crate) fn run_trial(root: PathBuf, report: &Path) -> Result<()> {
    use std::io::Write;
    TEST_STORAGE
        .set(report.with_extension("session"))
        .map_err(|_| anyhow::anyhow!("Archivio già impostato"))?;
    fs::create_dir_all(&root)?;
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(report)?;
    let result = (|| -> Result<()> {
        let models = chatgpt::models()?;
        let routes = roles::subscription_preset(&models)?;
        for (role, route) in &routes {
            if let Route::Model(name) = route {
                writeln!(
                    out,
                    "{} · {name} · {}",
                    role.label(),
                    roles::effort_for(*role)
                )?;
            }
        }
        let tasks = [
            (
                "ricerca",
                "Scrivi ricerca.md in italiano, circa 200 parole, sulla rilevazione di GW150914. Cerca su internet anche tramite una query bibliografica Crossref sul DOI 10.1103/PhysRevLett.116.061102 e apri le fonti primarie https://arxiv.org/abs/1602.03837 e https://www.ligo.caltech.edu/page/press-release-gw150914 . Cita entrambe vicino alle affermazioni. Riporta data dell'evento, data di pubblicazione, significatività, metodo e limiti. Usa solo passaggi verificati. Distingui la confidenza statistica dalle stime astrofisiche. Consegna il rapporto dopo averlo riletto.",
            ),
            (
                "programma",
                "Crea un programma Rust CLI senza dipendenze, package conversione, con Cargo.toml e src/main.rs. La funzione pubblica kelvin_to_celsius(k: f64) -> f64 sottrae 273.15. Il main stampa il risultato per 300 K con due decimali, 26.85. Scrivi almeno due test unitari, per 273.15 K e 300 K. Esegui cargo test --offline, cargo build --offline e il programma tramite cargo run --offline. Consegna src/main.rs e target/debug/conversione.exe. Mantieni tutta la logica in src/main.rs. Nessuna interfaccia grafica o risorsa visiva.",
            ),
        ];
        for (name, prompt) in tasks {
            let folder = root.join(name);

            fs::create_dir_all(&folder)?;
            let settings: Settings = serde_json::from_value(
                json!({"roles":routes,"workspace":folder,"base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"gpt-6.2-sol","effort":"low","max_reviews":8,"gpt_token_budget":24000,"review_gpt":true,"quality_gpt":true,"dialogue_gpt":true,"allow_process":true,"allow_web":name=="ricerca"}),
            )?;
            let mut job = if let Some(mut saved) = last_job()?
                .filter(|j| j.settings.workspace == folder && j.status != Status::Completed)
            {
                saved.settings.gpt_token_budget = 72000;
                saved
            } else {
                Job::new(prompt.into(), settings)
            };
            super::run(&mut job, &AtomicBool::new(false), |_, _| {})?;
            ensure!(
                job.status == Status::Completed && job.local_tokens == 0,
                "Collaudo incompleto"
            );
            if name == "ricerca" {
                ensure!(
                    history(&job.id)?
                        .iter()
                        .any(|e| e.contains("query eseguita")),
                    "La ricerca non ha eseguito una query reale"
                );
                research::validate_delivery(&job, &folder)?;
            } else {
                ensure!(
                    job.checks
                        .iter()
                        .any(|c| c.starts_with("OK COMANDO cargo test"))
                        && job
                            .checks
                            .iter()
                            .any(|c| c.starts_with("OK COMANDO cargo build"))
                        && job.checks.iter().any(|c| c.contains("26.85")),
                    "Build, test o esecuzione mancanti"
                );
            }
            writeln!(
                out,
                "{name} · Completato · {} token GPT · {} turni · 0 token Mac",
                job.total_gpt_tokens(),
                job.worker_gpt_turns + job.gpt_turns
            )?;
            for (role, tokens) in &job.role_tokens {
                writeln!(out, "{} · {tokens} token", role.label())?;
            }
            out.flush()?;
            let before = job.total_gpt_tokens();
            job.status = Status::Paused;
            super::run(&mut job, &AtomicBool::new(false), |_, _| {})?;
            ensure!(
                job.total_gpt_tokens() == before,
                "La ripresa invariata ha usato token"
            );
            writeln!(out, "{name} · ripresa invariata · 0 token GPT aggiuntivi")?;
            if name == "programma" {
                let source = folder.join("src/main.rs");
                let valid = fs::read_to_string(&source)?;
                fs::write(
                    &source,
                    format!("{valid}\nTHIS_IS_AN_INJECTED_COMPILATION_ERROR\n"),
                )?;
                job.status = Status::Paused;
                super::run(&mut job, &AtomicBool::new(false), |_, _| {})?;
                ensure!(
                    job.status == Status::Completed
                        && !fs::read_to_string(source)?
                            .contains("THIS_IS_AN_INJECTED_COMPILATION_ERROR")
                        && job.local_tokens == 0,
                    "Correzione e ricontrollo incompleti"
                );
                writeln!(
                    out,
                    "programma · errore reale corretto e ricontrollato · {} token aggiuntivi · {} totali",
                    job.total_gpt_tokens() - before,
                    job.total_gpt_tokens()
                )?;
            }
            out.flush()?;
        }
        Ok(())
    })();
    if let Err(error) = &result {
        writeln!(out, "ERRORE · {error:#}")?;
    }
    result
}

pub(crate) fn resume_trial(root: PathBuf, report: &Path) -> Result<()> {
    use std::io::Write;
    TEST_STORAGE
        .set(report.with_extension("session"))
        .map_err(|_| anyhow::anyhow!("Archivio già impostato"))?;
    let mut job = last_job()?.context("Checkpoint assente")?;
    ensure!(
        job.settings.workspace == root && job.local_tokens == 0,
        "Checkpoint inatteso"
    );
    job.settings.gpt_token_budget = 48000;
    let source = root.join("src/main.rs");
    let valid = fs::read_to_string(&source)?;
    if !valid.contains("THIS_IS_AN_INJECTED_COMPILATION_ERROR") {
        fs::write(
            &source,
            format!("{valid}\nTHIS_IS_AN_INJECTED_COMPILATION_ERROR\n"),
        )?;
    }
    job.status = Status::Paused;
    let output = execute(
        &mut job,
        &root,
        Action::Run {
            program: "cargo".into(),
            args: vec!["test".into(), "--offline".into()],
        },
        &AtomicBool::new(false),
    )?;
    ensure!(
        rust_compile_failed(&output),
        "La prova non ha riprodotto un errore reale di compilazione"
    );
    let mut out = fs::OpenOptions::new().append(true).open(report)?;
    writeln!(
        out,
        "Errore reale riprodotto dal compilatore prima della ripresa\n{output}"
    )?;
    out.flush()?;
    super::run(&mut job, &AtomicBool::new(false), |_, _| {})?;
    ensure!(
        job.status == Status::Completed
            && job.local_tokens == 0
            && !fs::read_to_string(source)?.contains("THIS_IS_AN_INJECTED_COMPILATION_ERROR"),
        "Ripresa incompleta"
    );
    evidence::validate(&job, &root)?;
    writeln!(
        out,
        "programma · correzione e ricontrollo completati · {} token GPT totali · 0 token Mac",
        job.total_gpt_tokens()
    )?;
    let before = job.total_gpt_tokens();
    job.status = Status::Paused;
    super::run(&mut job, &AtomicBool::new(false), |_, _| {})?;
    ensure!(
        before == job.total_gpt_tokens(),
        "La ripresa invariata ha usato token"
    );
    writeln!(
        out,
        "programma corretto · ripresa invariata · 0 token aggiuntivi"
    )?;
    Ok(())
}
