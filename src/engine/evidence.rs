use super::*;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Evidence {
    commands: Option<String>,
    #[serde(default)]
    collected: Option<String>,
    #[serde(default)]
    command_revisions: BTreeMap<String, String>,
    #[serde(default)]
    rejected: Option<String>,
    reads: BTreeMap<String, String>,
    approvals: BTreeSet<String>,
    pub completed: Option<String>,
}

fn digest(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// Cover project inputs and outputs, including edits made by a terminal command.
// Build caches, VCS metadata and linked directories are excluded.
pub(super) fn revision(root: &Path) -> Result<String> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = BTreeMap::new();
    let mut bytes = 0u64;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if kind.is_symlink()
                || matches!(
                    name.as_ref(),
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
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let len = entry.metadata()?.len();
            bytes += len;
            ensure!(
                files.len() < 2000 && bytes <= 128 * 1024 * 1024,
                "Progetto troppo grande per la verifica delle revisioni. Riduci la cartella di lavoro"
            );
            files.insert(
                path.strip_prefix(root)?.to_string_lossy().into_owned(),
                digest(&fs::read(path)?),
            );
        }
    }
    Ok(digest(&serde_json::to_vec(&files)?))
}

pub(super) fn delivery_revision(job: &Job, root: &Path) -> Result<String> {
    let artifacts = job
        .artifacts
        .iter()
        .map(|name| Ok((name, digest(&fs::read(workspace_path(root, name)?)?))))
        .collect::<Result<BTreeMap<_, _>>>()?;
    Ok(digest(&serde_json::to_vec(
        &json!({"project":revision(root)?,"artifacts":artifacts,"task":job.prompt,"guidance":job.settings.supervisor_guidance,"reviewer":job.settings.model_for(Role::Verifier),"reasoning":job.settings.reasoning_for(Role::Verifier),"policy":team::instruction(&job.settings,Role::Verifier)}),
    )?))
}

pub(super) fn record_command(job: &mut Job, root: &Path, label: &str, success: bool) -> Result<()> {
    if job.settings.roles.is_some() {
        let current = revision(root)?;
        job.evidence.commands = Some(current.clone());
        if success {
            job.evidence.command_revisions.insert(label.into(), current);
        } else {
            job.evidence.command_revisions.remove(label);
        }
    }
    Ok(())
}
pub(super) fn record_read(job: &mut Job, root: &Path, path: &str) -> Result<()> {
    if job.settings.roles.is_some() {
        job.evidence
            .reads
            .insert(path.into(), digest(&fs::read(workspace_path(root, path)?)?));
    }
    Ok(())
}

pub(super) fn validate(job: &Job, root: &Path) -> Result<String> {
    ensure!(
        !job.artifacts.is_empty(),
        "Mancano gli artefatti da consegnare"
    );
    for path in &job.artifacts {
        ensure!(
            workspace_path(root, path)?.is_file(),
            "Artefatto mancante: {path}"
        );
    }
    let current = revision(root)?;
    if job.settings.roles.is_some() {
        if job.checks.iter().any(|c| c.starts_with("OK COMANDO")) {
            ensure!(
                job.evidence.commands.as_ref() == Some(&current),
                "Le prove dei comandi si riferiscono a una revisione precedente. Ripeti build e controlli sui file attuali"
            );
        } else {
            for name in &job.artifacts {
                let observed = digest(&fs::read(workspace_path(root, name)?)?);
                ensure!(
                    job.evidence.reads.get(name) == Some(&observed),
                    "Rileggi il file attuale {name} prima di consegnarlo"
                );
            }
        }
    }
    for required in coordination::required_commands(job) {
        let label = redact(&format!("{} {}", required.program, required.args.join(" ")));
        ensure!(
            job.evidence.command_revisions.get(&label) == Some(&current),
            "Required check is missing or stale: {label}. Run it on current sources"
        );
        let expected = format!("OK COMANDO {label}\n");
        ensure!(
            job.checks.iter().any(|c| c.starts_with(&expected)),
            "Required check missing: {label}. Execute it on current sources"
        );
    }
    research::validate_delivery(job, root)?;
    Ok(current)
}

fn candidate_key(job: &Job, root: &Path) -> Result<String> {
    // A read adds an excerpt of the file to the checks, not a new delivery: a rejected delivery
    // that is only read again must not go back to the Verifier.
    let checks: BTreeSet<_> = job
        .checks
        .iter()
        .filter(|check| !check.starts_with("ESTRATTO "))
        .collect();
    Ok(digest(&serde_json::to_vec(
        &json!({"delivery":delivery_revision(job,root)?,"checks":checks}),
    )?))
}

pub(super) fn verdict(
    job: &mut Job,
    root: &Path,
    point: &Milestone,
    prompt: &str,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    notify: &impl Fn(&Job, &str),
) -> Result<String> {
    if job.settings.roles.is_none() {
        return roles::reply(
            job,
            Role::Verifier,
            client,
            context,
            &[json!({"role":"user","content":prompt})],
        );
    }
    let current = validate(job, root)?;
    let artifacts = job
        .artifacts
        .iter()
        .map(|name| Ok((name, digest(&fs::read(workspace_path(root, name)?)?))))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let key = digest(&serde_json::to_vec(
        &json!({"revision":current,"artifacts":artifacts,"task":job.prompt,"point":point.goal,"criteria":point.criteria,"model":job.settings.model_for(Role::Verifier),"guidance":job.settings.supervisor_guidance,"profile":roles::profile(Role::Verifier),"reasoning":job.settings.reasoning_for(Role::Verifier),"policy":team::instruction(&job.settings,Role::Verifier)}),
    )?);
    if job.evidence.approvals.contains(&key) {
        event(
            job,
            notify,
            "Verifica · approvazione riutilizzata sui file invariati",
        )?;
        return Ok("APPROVA".into());
    }
    event(
        job,
        notify,
        "Verifica · prove attuali raccolte, controllo semantico dei requisiti",
    )?;
    let answer = roles::reply(
        job,
        Role::Verifier,
        client,
        context,
        &[json!({"role":"user","content":prompt})],
    )?;
    ensure!(
        revision(root)? == current,
        "I file sono cambiati durante la verifica. Riprendi per ricontrollare"
    );
    if answer
        .trim()
        .trim_matches(|c: char| c == '.' || c == '*' || c == '`')
        .eq_ignore_ascii_case("APPROVA")
    {
        job.evidence.rejected = None;
        job.evidence.approvals.insert(key);
        job.acceptance_proofs.push(format!(
            "OK · {} · revisione {} · requisiti verificati",
            point.goal,
            &current[..12]
        ));
        save(job)?;
    }
    if answer.trim().to_ascii_uppercase().starts_with("CORREGGI") {
        job.evidence.rejected = Some(candidate_key(job, root)?);
        save(job)?;
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_changes_invalidate_approval_but_build_cache_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("source.rs"), "fn main(){}").unwrap();
        let before = revision(root).unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join("target/app.exe"), "binary").unwrap();
        assert_eq!(before, revision(root).unwrap());
        fs::write(root.join("source.rs"), "bad").unwrap();
        assert_ne!(before, revision(root).unwrap());
        fs::remove_file(root.join("source.rs")).unwrap();
        assert_ne!(before, revision(root).unwrap());
    }

    #[test]
    fn unrelated_success_cannot_refresh_an_old_required_test() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("report.md"), "one").unwrap();
        let mut job = fixture(root);
        job.artifacts = vec!["report.md".into()];
        job.coordination.as_mut().unwrap().assignment=Some(serde_json::from_value(json!({"research":false,"visual":"none","critique":false,"milestones":[],"commands":[{"program":"cargo","args":["test"]}]})).unwrap());
        job.checks.push("OK COMANDO cargo test\npassed".into());
        record_command(&mut job, root, "cargo test", true).unwrap();
        assert!(validate(&job, root).is_ok());
        fs::write(root.join("report.md"), "two").unwrap();
        record_command(&mut job, root, "cmd /c dir", true).unwrap();
        assert!(validate(&job, root).is_err());
        record_command(&mut job, root, "cargo test", true).unwrap();
        assert!(validate(&job, root).is_ok());
    }
    #[test]
    fn rejected_unchanged_delivery_is_not_resubmitted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("report.md"), "one").unwrap();
        let mut job = fixture(root);
        job.artifacts = vec!["report.md".into()];
        record_read(&mut job, root, "report.md").unwrap();
        let key = candidate_key(&job, root).unwrap();
        job.evidence.rejected = Some(key.clone());
        let point = Milestone {
            goal: "Deliver report".into(),
            criteria: vec!["Correct contents".into()],
        };
        assert!(!candidate(&mut job, root, &point, &|_, _| {}).unwrap());
        // Reading the file again adds an excerpt to the checks: still the rejected delivery.
        job.checks.push("ESTRATTO report.md\none".into());
        assert_eq!(key, candidate_key(&job, root).unwrap());
        assert!(!candidate(&mut job, root, &point, &|_, _| {}).unwrap());
        // A new command proof is new evidence.
        job.checks.push("OK COMANDO cargo test\npassed".into());
        assert_ne!(key, candidate_key(&job, root).unwrap());
        job.checks.clear();
        fs::write(root.join("report.md"), "corrected").unwrap();
        record_read(&mut job, root, "report.md").unwrap();
        assert_ne!(key, candidate_key(&job, root).unwrap());
    }
    #[test]
    fn starting_files_wait_for_the_executor() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("lettera.txt"), "perche\n").unwrap();
        let mut job = fixture(&root);
        job.id = format!(
            "test-partenza-{}-{}",
            std::process::id(),
            checkpoints::now_ms()
        );
        let lines = std::cell::RefCell::new(Vec::<String>::new());
        let notify = |_: &Job, line: &str| lines.borrow_mut().push(line.to_owned());
        checkpoints::record(&mut job, &root, "Inizio dell'incarico", true, &notify).unwrap();
        assert_eq!(job.checkpoints.len(), 1, "{:?}", lines.borrow());
        let point = Milestone {
            goal: "Correggi la lettera".into(),
            criteria: vec!["Quattro correzioni".into()],
        };
        job.artifacts = vec!["lettera.txt".into()];
        // Read but not changed yet: the Executor goes on, no final verification.
        record_read(&mut job, &root, "lettera.txt").unwrap();
        assert!(!candidate(&mut job, &root, &point, &notify).unwrap());
        assert!(!job.review_ready);
        // Changed and read again: the delivery goes to the Verifier.
        fs::write(root.join("lettera.txt"), "perché\n").unwrap();
        record_read(&mut job, &root, "lettera.txt").unwrap();
        assert!(candidate(&mut job, &root, &point, &notify).unwrap());
        assert!(job.review_ready);
        // Back to the starting bytes: waiting again.
        job.review_ready = false;
        fs::write(root.join("lettera.txt"), "perche\n").unwrap();
        record_read(&mut job, &root, "lettera.txt").unwrap();
        assert!(!candidate(&mut job, &root, &point, &notify).unwrap());
        // A file created by the agents is new by definition.
        fs::write(root.join("riepilogo.md"), "# Riepilogo\n").unwrap();
        job.artifacts = vec!["riepilogo.md".into()];
        record_read(&mut job, &root, "riepilogo.md").unwrap();
        assert!(candidate(&mut job, &root, &point, &notify).unwrap());
        // Without restore points the starting files go to the Verifier as before.
        job.review_ready = false;
        job.settings.checkpoints = false;
        job.artifacts = vec!["lettera.txt".into()];
        assert!(candidate(&mut job, &root, &point, &notify).unwrap());
        let ready = lines
            .borrow()
            .iter()
            .filter(|line| line.starts_with("Coordinatore · artefatti e prove pronti"))
            .count();
        assert_eq!(ready, 3);
    }
    fn fixture(root: &Path) -> Job {
        Job::new("Consegna il programma verificato".into(),serde_json::from_value(json!({"workspace":root,"base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"cloud","effort":"low","max_reviews":3,"allow_process":false,"allow_web":false})).unwrap())
    }
    #[test]
    fn current_read_and_command_evidence_reject_external_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("report.md"), "verified").unwrap();
        let mut job = fixture(root);
        job.artifacts = vec!["report.md".into()];
        record_read(&mut job, root, "report.md").unwrap();
        assert!(validate(&job, root).is_ok());
        fs::write(root.join("report.md"), "changed outside tools").unwrap();
        assert!(validate(&job, root).is_err());
        job.checks.push("OK COMANDO cargo test".into());
        record_command(&mut job, root, "cargo test", true).unwrap();
        assert!(validate(&job, root).is_ok());
        fs::write(root.join("source.rs"), "invalid").unwrap();
        assert!(validate(&job, root).is_err());
    }
    #[test]
    fn completed_receipt_includes_executable_bytes_and_review_criteria() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join("target/program.exe"), "binary one").unwrap();
        let mut job = fixture(root);
        job.artifacts = vec!["target/program.exe".into()];
        let before = delivery_revision(&job, root).unwrap();
        fs::write(root.join("target/program.exe"), "binary two").unwrap();
        assert_ne!(before, delivery_revision(&job, root).unwrap());
        let after = delivery_revision(&job, root).unwrap();
        job.settings
            .reasoning
            .insert(Role::Verifier, crate::reasoning::Effort::Max);
        assert_ne!(after, delivery_revision(&job, root).unwrap());
        let after = delivery_revision(&job, root).unwrap();
        job.settings.supervisor_guidance = "New quality requirement".into();
        assert_ne!(after, delivery_revision(&job, root).unwrap());
    }
}

pub(super) fn candidate(
    job: &mut Job,
    root: &Path,
    point: &Milestone,
    notify: &impl Fn(&Job, &str),
) -> Result<bool> {
    if job.settings.roles.is_none() || job.local_block.is_some() {
        return Ok(false);
    }
    let files = coordination::candidates(job);
    if files.is_empty()
        || !files
            .iter()
            .all(|p| workspace_path(root, p).is_ok_and(|p| p.is_file()))
    {
        return Ok(false);
    }
    let old = std::mem::replace(&mut job.artifacts, files);
    if validate(job, root).is_err() {
        job.artifacts = old;
        return Ok(false);
    }
    if job.evidence.rejected.as_ref() == Some(&candidate_key(job, root)?) {
        job.artifacts = old;
        return Ok(false);
    }
    // The files as they were at the start are not a delivery: the Executor works on them first.
    // FINISH still submits them, for a task that needs no change.
    if checkpoints::unchanged_since_start(job, root, &job.artifacts) {
        job.artifacts = old;
        return Ok(false);
    }
    job.latest_evidence = review_packet(
        job,
        root,
        point,
        "Host receipt: requested files exist, current reads or command proofs and required checks are present.",
    );
    job.latest_evidence
        .push_str(&collect_manifests(root, |_| true));
    job.review_ready = true;
    save(job)?;
    event(
        job,
        notify,
        "Coordinatore · artefatti e prove pronti, passo alla verifica finale",
    )?;
    Ok(true)
}

pub(super) fn collect(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    if job.settings.roles.is_none() || !job.settings.allow_process {
        return Ok(());
    }
    let commands = coordination::required_commands(job).to_vec();
    let files = coordination::candidates(job);
    if commands.is_empty() || files.is_empty() {
        return Ok(());
    }
    let inputs: Vec<_> = files
        .iter()
        .filter(|f| {
            !f.starts_with("target/") && !f.starts_with("build/") && !f.starts_with("dist/")
        })
        .collect();
    if inputs.is_empty()
        || !inputs
            .iter()
            .all(|f| workspace_path(root, f).is_ok_and(|p| p.is_file()))
    {
        return Ok(());
    }
    let current = revision(root)?;
    if job.evidence.collected.as_ref() == Some(&current) {
        return Ok(());
    }
    job.evidence.collected = Some(current);
    save(job)?;
    for command in commands {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let label = redact(&format!("{} {}", command.program, command.args.join(" ")));
        if job.evidence.command_revisions.get(&label) == Some(&revision(root)?) {
            continue;
        }
        event(job, notify, &format!("Verifica automatica · {label}"))?;
        let output = execute(
            job,
            root,
            Action::Run {
                program: command.program,
                args: command.args,
            },
            stop,
        )?;
        if job.evidence.command_revisions.get(&label) != Some(&revision(root)?) {
            job.feedback = format!(
                "Required command failed: {label}\n{}",
                clip_tail(&output, 1800)
            );
            save(job)?;
            event(job, notify, &job.feedback)?;
            break;
        }
    }
    job.evidence.collected = Some(revision(root)?);
    save(job)
}
