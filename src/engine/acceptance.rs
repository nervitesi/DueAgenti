use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExactFile {
    path: String,
    content: String,
}

fn contract(prompt: &str) -> Result<Option<ExactFile>> {
    let Some(text) = prompt.trim().strip_prefix("FILE_ESATTO ") else {
        return Ok(None);
    };
    let value: ExactFile =
        serde_json::from_str(text).context("Usa FILE_ESATTO con path e content JSON")?;
    ensure!(
        value.content.len() <= 32768,
        "Contenuto esatto troppo grande (massimo 32 KiB)"
    );
    ensure!(!value.path.trim().is_empty(), "Percorso del file mancante");
    Ok(Some(value))
}

fn observe(path: &Path) -> Result<Option<Vec<u8>>> {
    if let Ok(meta) = fs::metadata(path) {
        ensure!(
            meta.len() <= 1024 * 1024,
            "File troppo grande per la verifica esatta (massimo 1 MiB)"
        );
    }
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn fingerprint(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn run(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<bool> {
    let Some(spec) = contract(&job.prompt)? else {
        return Ok(false);
    };
    let path = workspace_path(root, &spec.path)?;
    ensure!(path != root, "Indica un file");
    let mut before = observe(&path)?;
    if before.as_deref() != Some(spec.content.as_bytes()) {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let failure = format!(
            "ERRORE · {} · contenuto differente · SHA256 atteso {} · osservato {}",
            spec.path,
            fingerprint(spec.content.as_bytes()),
            before
                .as_deref()
                .map(fingerprint)
                .unwrap_or_else(|| "file assente".into())
        );
        job.acceptance_proofs.push(failure.clone());
        event(job, notify, &failure)?;
        let client = provider::client()?;
        let mut context = roles::context_for(&job.settings, Role::Verifier)?;
        let directive = roles::reply(
            job,
            Role::Verifier,
            &client,
            &mut context,
            &[
                json!({"role":"system","content":prompts::text(prompts::BYTE_CONTRACT_DIRECTIVE)}),
                json!({"role":"user","content":serde_json::to_string(&json!({"path":spec.path,"expected":spec.content,"observed":before.as_ref().map(|b|String::from_utf8_lossy(b).into_owned())}))?}),
            ],
        )?;
        for attempt in 1..=2 {
            ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
            let raw = roles::reply(
                job,
                Role::Executor,
                &client,
                &mut context,
                &[
                    json!({"role":"system","content":prompts::text(prompts::BYTE_CONTRACT_FIX)}),
                    json!({"role":"user","content":serde_json::to_string(&json!({"expected":spec.content,"directive":directive,"attempt":attempt}))?}),
                ],
            )?;
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Replacement {
                content: String,
            }
            let result = parse::<Replacement>(&raw);
            let Ok(result) = result else {
                event(job, notify, "Esecutore · formato non valido, riprova")?;
                continue;
            };
            ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
            ensure!(
                workspace_path(root, &spec.path)? == path && observe(&path)? == before,
                "Il file è cambiato durante la generazione. Riprendi per ricontrollarlo"
            );
            let parent = path.parent().context("Cartella mancante")?;
            fs::create_dir_all(parent)?;
            let mut temp = tempfile::NamedTempFile::new_in(parent)?;
            std::io::Write::write_all(&mut temp, result.content.as_bytes())?;
            temp.as_file_mut().sync_all()?;
            temp.persist(&path)?;
            before = observe(&path)?;
            let passed = before.as_deref() == Some(spec.content.as_bytes());
            let proof = format!(
                "{} · {} · correzione {attempt} · {} byte · SHA256 {}",
                if passed { "OK" } else { "ERRORE" },
                spec.path,
                result.content.len(),
                fingerprint(result.content.as_bytes())
            );
            job.acceptance_proofs.push(proof.clone());
            save(job)?;
            event(job, notify, &proof)?;
            if passed {
                break;
            }
        }
    }
    ensure!(
        observe(&path)?.as_deref() == Some(spec.content.as_bytes()),
        "Contenuto ancora errato dopo due correzioni. Incarico conservato per la ripresa"
    );
    ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
    let proof = format!(
        "OK · {} · {} byte · SHA256 {} · consegnato",
        spec.path,
        spec.content.len(),
        fingerprint(spec.content.as_bytes())
    );
    job.acceptance_proofs.push(proof.clone());
    job.artifacts = vec![spec.path];
    job.status = Status::Completed;
    save(job)?;
    event(job, notify, &proof)?;
    Ok(true)
}

pub(crate) fn trial(root: PathBuf, report: &Path) -> Result<()> {
    use std::io::Write;
    TEST_STORAGE
        .set(report.with_extension("session"))
        .map_err(|_| anyhow::anyhow!("Archivio di prova già impostato"))?;
    fs::create_dir_all(&root)?;
    let models = chatgpt::models()?;
    let routes = roles::subscription_preset(&models)?;
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(report)?;
    for (role, route) in &routes {
        if let Route::Model(model) = route {
            writeln!(
                out,
                "{} · {model} · {}",
                role.label(),
                roles::effort_for(*role)
            )?;
        }
    }
    let expected = "HELLO DUEAGENTI\n";
    for (name, initial) in [("corretto", expected), ("errato", "HELLO DUEAGENTI \n")] {
        let folder = root.join(name);
        fs::create_dir_all(&folder)?;
        let path = folder.join("risultato.txt");
        ensure!(!path.exists(), "Scegli una cartella nuova per il collaudo");
        fs::write(&path, initial)?;
        let settings: Settings = serde_json::from_value(
            json!({"workspace":folder,"base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"","effort":"low","max_reviews":4,"gpt_token_budget":6000,"allow_process":false,"allow_web":false,"roles":routes}),
        )?;
        let prompt = format!(
            "FILE_ESATTO {}",
            json!({"path":"risultato.txt","content":expected})
        );
        let mut job = Job::new(prompt, settings);
        super::run(&mut job, &AtomicBool::new(false), |_, _| {})?;
        ensure!(
            job.status == Status::Completed
                && job.local_tokens == 0
                && fs::read(&path)? == expected.as_bytes(),
            "Collaudo incompleto"
        );
        if name == "corretto" {
            ensure!(
                job.total_gpt_tokens() == 0 && job.worker_gpt_turns == 0,
                "Il file corretto ha usato GPT"
            );
        } else {
            ensure!(
                job.role_tokens.contains_key(&Role::Verifier)
                    && job.role_tokens.contains_key(&Role::Executor),
                "Collaborazione GPT assente"
            );
        }
        writeln!(
            out,
            "{name} · {} turni · {} token GPT · {} token Mac",
            job.worker_gpt_turns,
            job.total_gpt_tokens(),
            job.local_tokens
        )?;
        for (role, tokens) in &job.role_tokens {
            writeln!(out, "{} · {tokens} token", role.label())?;
        }
        let tokens = job.total_gpt_tokens();
        let turns = job.worker_gpt_turns;
        job.status = Status::Paused;
        super::run(&mut job, &AtomicBool::new(false), |_, _| {})?;
        ensure!(
            tokens == job.total_gpt_tokens() && turns == job.worker_gpt_turns,
            "La ripresa ha consumato GPT"
        );
        writeln!(out, "Ripresa {name} · 0 turni aggiuntivi")?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn contract_is_explicit_complete_and_whitespace_sensitive() {
        assert!(contract("Scrivi una ricerca").unwrap().is_none());
        assert!(contract("FILE_ESATTO {\"path\":\"x\",\"content\":\"ok\"} e poi ricerca").is_err());
        let value = contract("FILE_ESATTO {\"path\":\"x\",\"content\":\"ok \\n\"}")
            .unwrap()
            .unwrap();
        assert_eq!(value.content.as_bytes(), b"ok \n");
        assert_ne!(fingerprint(b"ok\n"), fingerprint(value.content.as_bytes()));
    }
    #[test]
    fn current_disk_content_controls_the_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        assert!(observe(&path).unwrap().is_none());
        fs::write(&path, "wrong").unwrap();
        assert_ne!(observe(&path).unwrap().unwrap(), b"ok\n");
        fs::write(&path, "ok\n").unwrap();
        assert_eq!(observe(&path).unwrap().unwrap(), b"ok\n");
        fs::write(&path, "changed").unwrap();
        assert_ne!(observe(&path).unwrap().unwrap(), b"ok\n");
    }
}
