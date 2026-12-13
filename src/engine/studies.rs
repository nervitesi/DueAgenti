use super::*;

pub const LOOP_QUESTION: &str = "È possibile aggiungere calcolo ricorrente a un LLM preaddestrato, intervenendo sui pesi o riusando blocchi Transformer, senza alcun riaddestramento? Prepara un protocollo scientifico e codice da eseguire dopo la scelta del checkpoint. Distingui la modifica dei soli tensori, la duplicazione dei layer nel checkpoint e il riuso dei blocchi durante l'inferenza. Cerca evidenze favorevoli e contrarie. Il modello operativo verrà scelto successivamente.";

#[derive(Clone, Serialize, Deserialize)]
pub struct Study {
    pub sources: String,
    #[serde(default)]
    evidence: Vec<String>,
    #[serde(default)]
    draft: Option<Draft>,
    #[serde(default)]
    approved: bool,
    #[serde(default)]
    approved_files: BTreeMap<String, String>,
    #[serde(default)]
    pending: Option<String>,
    #[serde(default)]
    attempts: usize,
    #[serde(default)]
    feedback: String,
    #[serde(default)]
    quality: Option<[u8; 4]>,
}
impl Study {
    pub fn fresh(&self) -> Self {
        Self {
            sources: self.sources.clone(),
            evidence: if self
                .sources
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .count()
                == self.evidence.len()
                && self
                    .sources
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .zip(&self.evidence)
                    .all(|(url, text)| text.starts_with(&format!("{url}\n")))
            {
                self.evidence.clone()
            } else {
                vec![]
            },
            ..Default::default()
        }
    }
    pub fn evidence_empty(&self) -> bool {
        self.evidence.is_empty()
    }
    pub fn uncertain(&self) -> bool {
        self.pending.is_some()
    }
    pub fn attempts(&self) -> usize {
        self.attempts
    }
    pub fn score(&self) -> Option<u16> {
        self.quality
            .map(|scores| scores.iter().map(|x| *x as u16).sum())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StudyReview {
    decision: Decision,
    feedback: String,
    quality: [u8; 4],
}
impl Default for Study {
    fn default() -> Self {
        Self {
            sources: [
                "https://arxiv.org/html/2605.23872v1",
                "https://aclanthology.org/2025.findings-emnlp.967/",
            ]
            .join("\n"),
            evidence: Vec::new(),
            draft: None,
            approved: false,
            approved_files: BTreeMap::new(),
            pending: None,
            attempts: 0,
            feedback: String::new(),
            quality: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    protocol: String,
    files: Vec<StudyFile>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StudyFile {
    path: String,
    content: String,
}

fn validate(draft: &Draft) -> Result<()> {
    ensure!(
        !draft.protocol.trim().is_empty() && draft.protocol.len() <= 10000,
        "Protocollo vuoto o troppo lungo"
    );
    ensure!(
        (1..=2).contains(&draft.files.len()),
        "Servono uno o due script di esperimento"
    );
    let names = regex::Regex::new(r"^[a-z][a-z0-9_]{0,60}\.py$")?;
    let mut seen = BTreeSet::new();
    for file in &draft.files {
        ensure!(
            names.is_match(&file.path) && seen.insert(&file.path),
            "Nome script non valido o duplicato"
        );
        ensure!(
            !file.content.trim().is_empty() && file.content.len() <= 24000,
            "Script vuoto o troppo lungo"
        );
    }
    Ok(())
}

fn call(job: &mut Job, role: Role, label: &str, messages: &[Value]) -> Result<String> {
    ensure!(
        job.settings.route(role) != Route::Local,
        "Seleziona un modello ChatGPT per il ruolo di ricerca"
    );
    ensure!(
        job.experiment.as_ref().unwrap().pending.is_none(),
        "La chiamata precedente ha esito incerto. Controlla il registro prima di crearne un'altra"
    );
    team::check_request(job, job.settings.reasoning_for(role).api(), false)?;
    job.experiment.as_mut().unwrap().pending = Some(label.into());
    save(job)?;
    let result = roles::reply(
        job,
        role,
        &provider::client()?,
        &mut provider::LocalContext::new(Some(65536)),
        messages,
    );
    // A missing response leaves a reservation so a resume cannot duplicate an uncertain request.
    if result.is_ok() || result.as_ref().is_err_and(dialogue::known_unsent) {
        job.experiment.as_mut().unwrap().pending = None;
        save(job)?;
    }
    result
}

pub(super) fn run(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    ensure!(
        job.settings.allow_web,
        "Autorizza la ricerca internet per preparare l'esperimento"
    );
    ensure!(
        job.settings.allow_process,
        "Autorizza il terminale per il controllo sintattico del codice"
    );
    ensure!(
        job.experiment.as_ref().unwrap().pending.is_none(),
        "Esito di una chiamata GPT incerto. Il checkpoint conserva il protocollo precedente"
    );
    let urls: Vec<String> = job
        .experiment
        .as_ref()
        .unwrap()
        .sources
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    ensure!(
        (1..=4).contains(&urls.len()),
        "Indica da una a quattro fonti HTTPS"
    );
    while job.experiment.as_ref().unwrap().evidence.len() < urls.len() {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let index = job.experiment.as_ref().unwrap().evidence.len();
        job.status = "Esperimenti · lettura delle fonti".into();
        event(job, notify, &format!("Fonte · {}", urls[index]))?;
        let text = match execute(
            job,
            root,
            Action::Fetch {
                url: urls[index].clone(),
            },
            stop,
        ) {
            Ok(text) => text,
            Err(error) => format!("UNAVAILABLE: {error:#}"),
        };
        job.experiment.as_mut().unwrap().evidence.push(format!(
            "{}\n{}",
            urls[index],
            clip(&text, 4500)
        ));
        save(job)?;
    }
    ensure!(
        job.experiment
            .as_ref()
            .unwrap()
            .evidence
            .iter()
            .any(|entry| !entry.contains("UNAVAILABLE:")),
        "Nessuna fonte leggibile per la preparazione"
    );
    let folder = format!("esperimenti/{}", job.id);
    let directory = workspace_path(root, &folder)?;
    fs::create_dir_all(&directory)?;
    let approved = job.experiment.as_ref().unwrap().approved;
    if approved {
        let changed = job
            .experiment
            .as_ref()
            .unwrap()
            .approved_files
            .iter()
            .any(|(name, hash)| {
                workspace_path(root, name)
                    .and_then(|path| fs::read(path).map_err(Into::into))
                    .map_or(true, |bytes| file_hash(&bytes) != *hash)
            });
        if changed {
            let mut draft = job
                .experiment
                .as_ref()
                .unwrap()
                .draft
                .clone()
                .context("Bozza approvata assente")?;
            for file in &mut draft.files {
                file.content =
                    fs::read_to_string(workspace_path(root, &format!("{folder}/{}", file.path))?)?;
            }
            draft.protocol =
                fs::read_to_string(workspace_path(root, &format!("{folder}/protocollo.md"))?)?;
            let state = job.experiment.as_mut().unwrap();
            state.approved = false;
            state.draft = Some(draft);
            state.feedback = "Existing files changed. Review these current contents.".into();
            save(job)?;
        }
    }
    let dossier = job.experiment.as_ref().unwrap().evidence.join("\n\n");
    let source_file = format!("{folder}/fonti.txt");
    fs::write(workspace_path(root, &source_file)?, &dossier)?;
    while !job.experiment.as_ref().unwrap().approved {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        if job.experiment.as_ref().unwrap().draft.is_none() {
            let state = job.experiment.as_ref().unwrap();
            ensure!(
                state.attempts < 3,
                "Limite di tre tentativi di bozza raggiunto. Consulta diagnostica e riscontri"
            );
            let feedback = state.feedback.clone();
            job.experiment.as_mut().unwrap().attempts += 1;
            save(job)?;
            job.status = "Esperimenti · protocollo e codice con GPT".into();
            event(
                job,
                notify,
                "Strategia sperimentale · GPT prepara protocollo e script",
            )?;
            let instructions = include_str!("../../prompts/experiment_designer.md");
            let raw = call(
                job,
                Role::Executor,
                "protocollo",
                &[
                    json!({"role":"system","content":instructions}),
                    json!({"role":"user","content":format!("Question:\n{}\nObserved sources:\n{dossier}\nReview feedback:\n{feedback}",job.prompt)}),
                ],
            )?;
            let draft = match parse::<Draft>(&raw).and_then(|draft| {
                validate(&draft)?;
                Ok(draft)
            }) {
                Ok(draft) => draft,
                Err(error) => {
                    job.experiment.as_mut().unwrap().feedback = format!(
                        "Invalid draft format: {error:#}. Return valid JSON matching the schema and size limits. Previous response:\n{}",
                        clip(&raw, 16000)
                    );
                    save(job)?;
                    event(
                        job,
                        notify,
                        "Bozza non valida · il modello selezionato riprova entro il limite di tre tentativi",
                    )?;
                    continue;
                }
            };
            job.experiment.as_mut().unwrap().draft = Some(draft);
            save(job)?;
        }
        let draft = job.experiment.as_ref().unwrap().draft.clone().unwrap();
        validate(&draft)?;
        let mut files = vec![];
        for file in &draft.files {
            let name = format!("{folder}/{}", file.path);
            fs::write(workspace_path(root, &name)?, &file.content)?;
            files.push(name);
        }
        let protocol_path = format!("{folder}/protocollo.md");
        fs::write(
            workspace_path(root, &protocol_path)?,
            format!(
                "# Esperimento da eseguire dopo la scelta del modello\n\n{}\n\n## Stato\n\nProtocollo e codice preparati. Le prestazioni su checkpoint LLM reali sono da misurare.\n",
                draft.protocol
            ),
        )?;
        let plan_path = format!("{folder}/protocollo.json");
        fs::write(
            workspace_path(root, &plan_path)?,
            serde_json::to_string_pretty(&draft)?,
        )?;
        let mut args = vec!["-m".into(), "py_compile".into()];
        args.extend(files.clone());
        let check = execute(
            job,
            root,
            Action::Run {
                program: "python".into(),
                args,
            },
            stop,
        )?;
        if !check.contains("Exit code exit code: 0") {
            let state = job.experiment.as_mut().unwrap();
            state.feedback = format!(
                "Python compilation failed. Fix this current draft while preserving its valid parts.\n{check}\nCurrent draft:\n{}",
                serde_json::to_string(&draft)?
            );
            state.draft = None;
            save(job)?;
            continue;
        }
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        job.status = "Esperimenti · revisione scientifica GPT".into();
        event(
            job,
            notify,
            "Verificatore · esamina ipotesi, fonti, controlli e codice",
        )?;
        let answer = call(
            job,
            Role::Verifier,
            "revisione",
            &[
                json!({"role":"system","content":include_str!("../../prompts/experiment_reviewer.md")}),
                json!({"role":"user","content":format!("Question: {}\nSources:\n{dossier}\nProposed protocol and code:\n{}\nPython syntax check passed. No LLM inference or training has been executed.",job.prompt,serde_json::to_string(&draft)?)}),
            ],
        )?;
        for file in &draft.files {
            ensure!(
                fs::read_to_string(workspace_path(root, &format!("{folder}/{}", file.path))?)?
                    == file.content,
                "Script modificato durante la revisione. Riprendi per ricontrollare"
            );
        }
        let review: StudyReview = parse(&answer)?;
        ensure!(
            review.quality.iter().all(|score| *score <= 4),
            "Punteggio del revisore fuori scala"
        );
        job.experiment.as_mut().unwrap().quality = Some(review.quality);
        save(job)?;
        let feedback = redact(&review.feedback);
        event(
            job,
            notify,
            &format!("Revisione del protocollo · {feedback}"),
        )?;
        if matches!(review.decision, Decision::Approva) {
            let mut diagnostics = String::from(
                "Diagnostici matematici in Python standard, separati dalla futura valutazione LLM.\n",
            );
            let mut passed = true;
            for name in &files {
                ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
                let output = execute(
                    job,
                    root,
                    Action::Run {
                        program: "python".into(),
                        args: vec!["-I".into(), "-S".into(), name.clone(), "--self-test".into()],
                    },
                    stop,
                )?;
                passed &= output.contains("Exit code exit code: 0");
                diagnostics.push_str(&format!("\n{name}\n{output}"));
            }
            if !passed {
                let state = job.experiment.as_mut().unwrap();
                state.feedback = format!(
                    "Standard-library --self-test failed. It must exit before all optional model imports. Preserve other correct parts.\n{diagnostics}\nCurrent draft:\n{}",
                    serde_json::to_string(&draft)?
                );
                state.draft = None;
                save(job)?;
                continue;
            }
            let diagnostics_path = format!("{folder}/diagnostica.txt");
            fs::write(workspace_path(root, &diagnostics_path)?, diagnostics)?;

            job.experiment.as_mut().unwrap().approved = true;
            let review_path = format!("{folder}/revisione.md");
            fs::write(workspace_path(root, &review_path)?, &feedback)?;
            job.artifacts = vec![
                protocol_path,
                plan_path,
                source_file.clone(),
                review_path,
                diagnostics_path,
            ];
            job.artifacts.extend(files);
            let hashes = job
                .artifacts
                .iter()
                .map(|name| {
                    Ok((
                        name.clone(),
                        file_hash(&fs::read(workspace_path(root, name)?)?),
                    ))
                })
                .collect::<Result<BTreeMap<_, _>>>()?;
            job.experiment.as_mut().unwrap().approved_files = hashes;
        } else {
            let state = job.experiment.as_mut().unwrap();
            state.feedback = format!(
                "{feedback}\nCurrent rejected draft (preserve correct parts):\n{}",
                serde_json::to_string(&draft)?
            );
            state.draft = None;
        }
        save(job)?;
    }
    job.status = Status::Completed;
    job.acceptance_proofs.push("OK · protocollo revisionato, sintassi e diagnostici matematici verificati · esecuzione sui pesi da avviare dopo la scelta del modello".into());
    save(job)?;
    event(
        job,
        notify,
        "Esperimenti · protocollo e codice pronti per la scelta del checkpoint",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frozen_sources_reset_progress_and_invalidate_edited_urls() {
        let mut study = Study::default();
        study.evidence = study
            .sources
            .lines()
            .map(|url| format!("{url}\nobserved text"))
            .collect();
        study.approved = true;
        study.pending = Some("uncertain".into());
        study.attempts = 3;
        study.quality = Some([4; 4]);
        let fresh = study.fresh();
        assert_eq!(fresh.evidence, study.evidence);
        assert!(
            !fresh.approved
                && !fresh.uncertain()
                && fresh.attempts() == 0
                && fresh.score().is_none()
        );
        study.sources = "https://example.com/new".into();
        assert!(study.fresh().evidence_empty());
    }
    #[test]
    fn validates_study_files_and_checkpoint_round_trip() {
        let draft = Draft {
            protocol: "Hypothesis with controls".into(),
            files: vec![StudyFile {
                path: "loop_probe.py".into(),
                content: "print('prepared')".into(),
            }],
        };
        assert!(validate(&draft).is_ok());
        let mut bad = draft.clone();
        bad.files[0].path = "../model.py".into();
        assert!(validate(&bad).is_err());
        let mut duplicate = draft.clone();
        duplicate.files.push(draft.files[0].clone());
        assert!(validate(&duplicate).is_err());
        let mut study = Study::default();
        study.pending = Some("uncertain".into());
        study.draft = Some(draft);
        let restored: Study =
            serde_json::from_str(&serde_json::to_string(&study).unwrap()).unwrap();
        assert_eq!(restored.pending.as_deref(), Some("uncertain"));
        assert!(restored.draft.is_some());
    }
}

pub(crate) fn trial(root: PathBuf, report: &Path) -> Result<()> {
    use std::io::Write;
    TEST_STORAGE
        .set(report.with_extension("session"))
        .map_err(|_| anyhow::anyhow!("Archivio già impostato"))?;
    fs::create_dir_all(&root)?;
    let settings: Settings = serde_json::from_value(
        json!({"roles":roles::subscription_preset(&chatgpt::models()?)?,"workspace":root,"base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"gpt-6.2-sol","effort":"low","max_reviews":6,"gpt_token_budget":20000,"allow_process":true,"allow_web":true}),
    )?;
    let mut job = last_job()?
        .filter(|j| j.experiment.is_some() && j.status != Status::Completed)
        .unwrap_or_else(|| {
            let mut job = Job::new(LOOP_QUESTION.into(), settings);
            job.experiment = Some(Study::default());
            job
        });
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(report)?;
    let output = std::cell::RefCell::new(&mut out);
    let result = super::run(&mut job, &AtomicBool::new(false), |job, line| {
        let _ = writeln!(output.borrow_mut(), "{} · {line}", job.status);
    });
    writeln!(
        out,
        "{} · {} token GPT · {} turni · {} token Qwen",
        job.status,
        job.total_gpt_tokens(),
        job.worker_gpt_turns,
        job.local_tokens
    )?;
    result?;
    ensure!(
        job.experiment.as_ref().unwrap().approved && job.local_tokens == 0,
        "Preparazione non completata"
    );
    for (role, tokens) in &job.role_tokens {
        writeln!(out, "{} · {tokens} token", role.label())?;
    }
    for path in &job.artifacts {
        ensure!(workspace_path(&root, path)?.is_file(), "Artefatto mancante");
        writeln!(out, "{path}")?;
    }
    Ok(())
}

pub(super) fn file_hash(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
