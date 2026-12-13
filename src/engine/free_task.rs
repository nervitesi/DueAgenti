//! A free task from the command line: one request, carried out by the team of the suite in a new
//! folder. The agents work in its `lavoro` folder; the chat and the report sit beside it, where the
//! agents never look. Like the suite's jobs, a free task never becomes the job that the window
//! resumes, so the saved team stays as it was.

use super::*;

/// What marks a free task among the saved jobs, as `Suite · ` marks the suite's.
pub const MARK: &str = "Incarico libero";

pub struct Config {
    /// Each free task gets a new subfolder here.
    pub folder: PathBuf,
    pub prompt: String,
    /// The team, as the suite would use it.
    pub settings: Settings,
    /// A free task stopped halfway to resume in its own folder, with its saved job.
    pub resume: Option<PathBuf>,
    /// Documents copied into the work folder before the agents start.
    pub attachments: Vec<PathBuf>,
}

impl Config {
    /// The free task saved in `folder`, such as `…\incarichi\incarico-20261210-001500`, to resume
    /// with its own request and team.
    pub fn resume(folder: &Path) -> Result<Self> {
        let job = saved(folder)?;
        Ok(Self {
            folder: folder.parent().map(Path::to_path_buf).unwrap_or_default(),
            prompt: job.prompt,
            settings: job.settings,
            resume: Some(folder.to_path_buf()),
            attachments: Vec::new(),
        })
    }
}

/// Writes to the group of the free task in `folder`, at work or stopped.
pub fn write(folder: &Path, text: &str) -> Result<()> {
    chat::from_user(&saved(folder)?.id, text)
}

/// The job of the free task in `folder`.
fn saved(folder: &Path) -> Result<Job> {
    let name = folder
        .file_name()
        .and_then(|name| name.to_str())
        .context("Indica la cartella di un incarico, come incarico-20261210-001500")?;
    marked_job(&format!("{MARK} · {name}"))?
        .with_context(|| format!("Nessun incarico salvato per {name}"))
}

pub struct Outcome {
    pub name: String,
    pub folder: PathBuf,
    /// The agents delivered with verified evidence.
    pub completed: bool,
}

/// Runs the task. `progress` hears each line, `watch` sees the job as it goes.
pub fn run(
    config: &Config,
    stop: &AtomicBool,
    progress: &dyn Fn(&str),
    watch: &dyn Fn(&Job),
) -> Result<Outcome> {
    // The job to resume is in view even when the Mac does not answer.
    if let Some(folder) = &config.resume {
        watch(&saved(folder)?);
    }
    if config.settings.needs_local() {
        provider::catalog(&config.settings.base)?;
    }
    run_with(config, stop, progress, watch, &|job, stop, notify| {
        super::run(job, stop, notify)
    })
}

fn run_with(
    config: &Config,
    stop: &AtomicBool,
    progress: &dyn Fn(&str),
    watch: &dyn Fn(&Job),
    agents: &suite::Agents,
) -> Result<Outcome> {
    ensure!(
        !config.prompt.trim().is_empty(),
        "Scrivi la richiesta dell'incarico"
    );
    fs::create_dir_all(&config.folder)?;
    let started_ms = checkpoints::now_ms();
    let (name, folder, workspace, mut job) = match &config.resume {
        // A stopped free task goes on from its saved job, in its own folder.
        Some(folder) => {
            let mut job = saved(folder)?;
            // The budget may be raised for the resumed run, as with --budget-gpt.
            job.settings.gpt_token_budget = config.settings.gpt_token_budget;
            job.settings.meeting_rounds = config.settings.meeting_rounds;
            job.settings.context = config.settings.context;
            job.settings
                .model_contexts
                .clone_from(&config.settings.model_contexts);
            // An outside reviewer may join, or leave, a meeting halfway.
            job.settings.gemini.clone_from(&config.settings.gemini);
            job.settings
                .openrouter
                .clone_from(&config.settings.openrouter);
            job.settings.luna.clone_from(&config.settings.luna);
            let name = folder
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            progress(&format!("{name} · riprende l'incarico salvato"));
            (name, folder.clone(), job.settings.workspace.clone(), job)
        }
        None => {
            let mut name = format!("incarico-{}", suite::stamp(started_ms));
            let mut suffix = 2;
            while config.folder.join(&name).exists() {
                name = format!("incarico-{}-{suffix}", suite::stamp(started_ms));
                suffix += 1;
            }
            let folder = config.folder.join(&name);
            let workspace = folder.join("lavoro");
            fs::create_dir_all(&workspace)?;
            for document in &config.attachments {
                let name = document
                    .file_name()
                    .with_context(|| format!("«{}» non è un file", document.display()))?;
                fs::copy(document, workspace.join(name))
                    .with_context(|| format!("Allegato non copiato: {}", document.display()))?;
            }
            let mut settings = config.settings.clone();
            // As in the suite: an approved team covers another assignment, and the checks must run.
            settings.approved_policy = None;
            settings.allow_process = true;
            settings.workspace = workspace.clone();
            let mut job = Job::new(config.prompt.trim().to_owned(), settings);
            job.comparison = Some(format!("{MARK} · {name}"));
            (name, folder, workspace, job)
        }
    };
    // If the process ends before the agents do, this report stays and says how to go on.
    fs::write(
        folder.join("RAPPORTO.md"),
        format!(
            "# {MARK} · {name}\n\nIn corso dal processo {}, avviato il {}.\n\nSe questo file resta così, il processo si è chiuso prima di finire. La chat e il lavoro fatto restano salvati; per continuare:\n\n    DueAgenti --riprendi \"{}\"\n",
            std::process::id(),
            suite::stamp(checkpoints::now_ms()),
            folder.display()
        ),
    )?;
    progress(&format!(
        "{name} · avviato dal processo {} · cartella {}",
        std::process::id(),
        folder.display()
    ));
    watch(&job);
    let began = Instant::now();
    let outcome = agents(&mut job, stop, &|job, line| {
        watch(job);
        let line = line.lines().next().unwrap_or_default();
        progress(&format!("{name} · {}", checkpoints::short(line, 160)));
    });
    watch(&job);
    let wall_ms = began.elapsed().as_millis() as u64;
    let mut conversation = chat::markdown(&job, &format!("{MARK} · {name}"))
        .unwrap_or_else(|error| format!("Chat non disponibile: {error:#}\n"));
    if let Some(state) = &job.collaboration {
        conversation.push_str(&format!(
            "\n{}",
            collaboration::markdown(state, job.settings.mode)
        ));
    }
    fs::write(folder.join("CHAT-COMPLETA.md"), conversation)?;
    let mut readable =
        chat::readable_markdown(&job, &format!("{MARK} · {name}"), "CHAT-COMPLETA.md")
            .unwrap_or_else(|error| format!("Chat non disponibile: {error:#}\n"));
    if let Some(state) = &job.collaboration {
        readable.push_str(&format!(
            "\n{}",
            collaboration::markdown(state, job.settings.mode)
        ));
    }
    if job
        .collaboration
        .as_ref()
        .is_some_and(|s| s.archive_next > 0)
    {
        memory::export(&job, &folder.join("ARCHIVIO-GRUPPO.md"))?;
        readable.push_str("\nMessaggi condivisi integrali, ID e provenienza: ARCHIVIO-GRUPPO.md. La chat tecnica resta una vista limitata.\n");
    }
    fs::write(folder.join("CHAT.md"), readable)?;
    if let Some(text) = research_report(&job) {
        fs::write(folder.join("RELAZIONE.md"), text)?;
    }
    fs::write(
        folder.join("RAPPORTO.md"),
        report(
            &job,
            &name,
            started_ms,
            wall_ms,
            outcome.as_ref().err(),
            &workspace,
        ),
    )?;
    Ok(Outcome {
        name,
        folder,
        completed: job.status == Status::Completed,
    })
}

/// The report of a closed meeting: the moderator's decision, written as a report, with the
/// addresses the voices cited or opened in the chat. `None` for any other job.
fn research_report(job: &Job) -> Option<String> {
    let state = job.collaboration.as_ref()?;
    if job.settings.mode != WorkMode::Meeting
        || job.status != Status::Completed
        || state.outcome.trim().is_empty()
    {
        return None;
    }
    let address = regex::Regex::new(r"https://[^\s<>()\[\]{}'`]+").ok()?;
    let mut sources: Vec<String> = Vec::new();
    for post in &state.posts {
        for found in address.find_iter(&post.text) {
            let url = found
                .as_str()
                .trim_end_matches(['.', ',', ';', ':', '»', '"', '*'])
                .to_owned();
            if !sources.contains(&url) {
                sources.push(url);
            }
        }
    }
    // A long meeting wrote its report round by round: the moderator's decision closes it.
    let body = if state.meeting.draft.is_empty() {
        state.outcome.trim().to_owned()
    } else {
        format!(
            "{}\n\n## Decisione finale del moderatore\n\n{}",
            state.meeting.draft.trim(),
            state.outcome.trim()
        )
    };
    let mut text = format!(
        "# Relazione della riunione\n\n## Domanda\n\n{}\n\n{body}\n",
        job.prompt.trim(),
    );
    if !state.library.is_empty() {
        text.push_str(&sources_checked(&body, &state.library));
        return Some(gitea::linked(&text, &job.settings.gitea.base));
    }
    if !sources.is_empty() {
        text.push_str("\n## Indirizzi comparsi nella discussione\n\n");
        for url in sources {
            text.push_str(&format!("- {url}\n"));
        }
    }
    Some(text)
}

/// What DueAgenti knows of each source the report cites: which parts the group opened, or that
/// nobody opened it. Then the sources read and not cited.
fn sources_checked(body: &str, library: &[library::Source]) -> String {
    use library::Depth;
    let cited = library::cited(body, library);
    let mut text = String::from(
        "\n## Verifica delle fonti\n\nScritta da DueAgenti, che ha registrato ogni pagina aperta dalle voci. Dice che cosa è stato letto, non se l'affermazione è giusta.\n\n",
    );
    for (key, source) in &cited {
        match source {
            Some(source) if source.depth > Depth::Seen => {
                text.push_str(&format!("- {}\n", source.line()));
            }
            Some(source) => text.push_str(&format!("- ⚠ Mai aperta · {}\n", source.line())),
            None => text.push_str(&format!("- ⚠ Mai vista dal gruppo · {key}\n")),
        }
    }
    if cited.is_empty() {
        text.push_str("- la relazione non cita fonti\n");
    }
    let unused = library
        .iter()
        .filter(|source| source.depth > Depth::Seen)
        .filter(|source| !cited.iter().any(|(key, _)| *key == source.key))
        .map(|source| format!("- {}\n", source.line()))
        .collect::<String>();
    if !unused.is_empty() {
        text.push_str(&format!("\n### Lette e non citate\n\n{unused}"));
    }
    text
}

/// The report of a free task: the request, the team, the outcome with its counters, the files the
/// agents produced and the lesson.
fn report(
    job: &Job,
    name: &str,
    started_ms: u64,
    wall_ms: u64,
    error: Option<&anyhow::Error>,
    workspace: &Path,
) -> String {
    let measured = suite::measure(job, 1, MARK);
    let team = suite::team_lines(&job.settings)
        .iter()
        .map(|line| format!("- {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut text = format!(
        "# {MARK} · {name}\n\nDueAgenti v{} · {} · modo {}.\n\n## Richiesta\n\n{}\n\n## Squadra\n\n{team}\n\n## Esito\n\n{}",
        env!("CARGO_PKG_VERSION"),
        suite::utc(started_ms),
        job.settings.mode.label(),
        job.prompt,
        job.status.label()
    );
    if let Some(error) = error {
        text.push_str(&format!(" · {}", clip(&format!("{error:#}"), 600)));
    }
    text.push_str(&format!(
        ".\n\nTempo {} · token GPT {} · token Mac {} · azioni {} · risposte non valide {} · EDIT / WRITE {} / {}.\n",
        suite::minutes(wall_ms),
        measured.gpt_tokens,
        measured.local_tokens,
        measured.actions,
        measured.invalid,
        measured.edits,
        measured.writes
    ));
    text.push_str(&metrics::report(job, wall_ms));
    if let Some(state) = &job.collaboration {
        let heading = match job.settings.mode {
            WorkMode::Meeting => "Decisione della riunione",
            WorkMode::Group => "Rapporto del moderatore",
            _ => "Rapporto del capo",
        };
        // A meeting assigns no task and makes no plan: only its decision counts.
        let counted = if job.settings.mode == WorkMode::Meeting {
            String::new()
        } else {
            format!("{} · ", collaboration::counts(state))
        };
        text.push_str(&format!(
            "\n## {heading}\n\n{counted}{}\n",
            if state.outcome.is_empty() {
                "nessun rapporto"
            } else {
                &state.outcome
            }
        ));
    }
    if let Some(url) = job.gitea.url(&job.settings.gitea) {
        text.push_str(&format!("\n## Diario su Gitea\n\n{url}\n"));
    }
    if !job.gitea.writes.is_empty() {
        text.push_str("\n## Scritto su Gitea dagli agenti\n\n");
        for line in &job.gitea.writes {
            text.push_str(&format!("- {line}\n"));
        }
    }
    text.push_str("\n## File prodotti\n\n");
    let files = files(workspace);
    if files.is_empty() {
        text.push_str("- nessuno\n");
    }
    for (path, size) in files {
        text.push_str(&format!("- `{path}` · {size} byte\n"));
    }
    if !job.lesson.is_empty() {
        text.push_str(&format!("\n## Lezione del progetto\n\n{}\n", job.lesson));
    }
    text.push_str("\nLa conversazione fra gli agenti è in `CHAT.md`, accanto a questo rapporto.\n");
    text
}

/// The files of the work folder with their sizes, without build outputs.
fn files(root: &Path) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !matches!(
                    entry.file_name().to_str(),
                    Some("target" | ".git" | "node_modules")
                ) {
                    pending.push(path);
                }
            } else if kind.is_file() {
                let relative = path.strip_prefix(root).map_or_else(
                    |_| path.display().to_string(),
                    |relative| relative.to_string_lossy().replace('\\', "/"),
                );
                found.push((relative, entry.metadata().map_or(0, |data| data.len())));
            }
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The report says what was read of each source it cites, and which ones nobody opened.
    #[test]
    fn resumed_tasks_apply_an_explicit_context_choice_before_agents_run() {
        test_storage();
        let directory = tempfile::tempdir().unwrap();
        let name = format!("incarico-context-{}", std::process::id());
        let folder = directory.path().join(&name);
        let workspace = folder.join("lavoro");
        fs::create_dir_all(&workspace).unwrap();
        let settings: Settings = serde_json::from_value(json!({
            "workspace": workspace, "base": "http://127.0.0.1:1/v1", "qwen": "fixture",
            "gpt": "gpt-6.1-sol", "effort": "", "max_reviews": 1,
            "allow_process": false, "allow_web": false
        }))
        .unwrap();
        let mut job = Job::new("Ripresa del contesto".into(), settings);
        job.comparison = Some(format!("{MARK} · {name}"));
        job.status = Status::Paused;
        save(&job).unwrap();
        let mut config = Config::resume(&folder).unwrap();
        assert_eq!(config.settings.context, context::Mode::Whole);
        config.settings.context = context::Mode::Selective;
        let outcome = run_with(
            &config,
            &AtomicBool::new(false),
            &|_| {},
            &|_| {},
            &|job, _, _| {
                assert_eq!(job.settings.context, context::Mode::Selective);
                assert!(job.usage.is_empty());
                job.status = Status::Completed;
                save(job)
            },
        )
        .unwrap();
        assert!(outcome.completed);
        assert_eq!(
            saved(&folder).unwrap().settings.context,
            context::Mode::Selective
        );
    }

    #[test]
    fn the_report_tells_the_sources_read_from_the_ones_never_opened() {
        let source = |id: &str, depth, sections: &[&str]| library::Source {
            key: format!("https://arxiv.org/abs/{id}"),
            title: format!("Paper {id}"),
            depth,
            sections: sections.iter().map(|name| (*name).to_owned()).collect(),
        };
        let text = sources_checked(
            "Vedi https://arxiv.org/abs/2202.05262v5, arXiv:2210.07229 e https://arxiv.org/abs/2601.00001.",
            &[
                source("2202.05262", library::Depth::Text, &["3.1 ROME"]),
                source("2210.07229", library::Depth::Seen, &[]),
                source("2312.06681", library::Depth::Abstract, &[]),
            ],
        );
        assert!(
            text.contains("Paper 2202.05262 · testo aperto: 3.1 ROME"),
            "{text}"
        );
        assert!(
            text.contains("⚠ Mai aperta · https://arxiv.org/abs/2210.07229"),
            "{text}"
        );
        assert!(
            text.contains("⚠ Mai vista dal gruppo · https://arxiv.org/abs/2601.00001"),
            "{text}"
        );
        let unused = text.split("### Lette e non citate").nth(1).unwrap();
        assert!(
            unused.contains("2312.06681") && !unused.contains("2202.05262"),
            "{text}"
        );
    }

    /// A closed meeting leaves its report with the addresses that came up in the chat, each once;
    /// a free task stopped halfway is found again from its folder.
    #[test]
    fn a_closed_meeting_writes_its_report_and_a_stopped_task_is_found_by_its_folder() {
        test_storage();
        let settings: Settings = serde_json::from_value(json!({
            "roles": null, "workspace": "", "base": "http://127.0.0.1:1/v1", "qwen": "fixture",
            "gpt": "", "effort": "", "max_reviews": 1, "allow_process": false,
            "allow_web": true, "mode": "meeting"
        }))
        .unwrap();
        let mut job = Job::new("Come si cambia un modello?".into(), settings);
        assert!(research_report(&job).is_none());
        let state = collaboration::State {
            outcome: "## Decisione\nProvare lo steering.".into(),
            posts: vec![
            collaboration::Post {
                from: "Architetto".into(),
                to: "tutti".into(),
                text: "ROME (https://arxiv.org/abs/2202.05262). Vedi anche https://arxiv.org/abs/2202.05262.".into(),
            },
            collaboration::Post {
                from: "Revisore".into(),
                to: "tutti".into(),
                text: "MEMIT: https://arxiv.org/abs/2210.07229, ma non è replicato.".into(),
            },
            ],
            ..Default::default()
        };
        job.collaboration = Some(state);
        assert!(
            research_report(&job).is_none(),
            "solo una riunione chiusa ha la relazione"
        );
        job.status = Status::Completed;
        let text = research_report(&job).unwrap();
        assert!(
            text.starts_with(
                "# Relazione della riunione\n\n## Domanda\n\nCome si cambia un modello?"
            ) && text.contains("Provare lo steering.")
                && text.contains(
                    "- https://arxiv.org/abs/2202.05262\n- https://arxiv.org/abs/2210.07229\n"
                ),
            "{text}"
        );
        assert_eq!(text.matches("2202.05262").count(), 1);
        let dir = tempfile::tempdir().unwrap();
        let name = format!("incarico-ripresa-{}", std::process::id());
        job.comparison = Some(format!("{MARK} · {name}"));
        save(&job).unwrap();
        let config = Config::resume(&dir.path().join(&name)).unwrap();
        assert_eq!(config.prompt, "Come si cambia un modello?");
        assert_eq!(config.folder, dir.path());
        assert!(config.settings.allow_web);
        assert!(Config::resume(&dir.path().join("incarico-inesistente")).is_err());
    }

    #[test]
    fn a_free_task_works_in_a_new_folder_and_reports_beside_it() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let settings: Settings = serde_json::from_value(json!({
            "roles": null,
            "workspace": "",
            "base": "http://127.0.0.1:1/v1",
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": false,
            "allow_web": false,
            "mode": "collaboration"
        }))
        .unwrap();
        let config = Config {
            resume: None,
            folder: dir.path().join("incarichi"),
            prompt: " Genera un labirinto ".into(),
            settings,
            attachments: Vec::new(),
        };
        let lines = std::cell::RefCell::new(Vec::new());
        let seen = std::cell::RefCell::new(Vec::new());
        let progress = |line: &str| lines.borrow_mut().push(line.to_owned());
        let id = format!("zzzzzz-libero-{}", std::process::id());
        let outcome = run_with(
            &config,
            &AtomicBool::new(false),
            &progress,
            &|job| seen.borrow_mut().push(job.status.label().to_owned()),
            &|job, _, notify| {
                let root = job.settings.workspace.clone();
                assert!(job.settings.allow_process && root.ends_with("lavoro"));
                assert_eq!(
                    fs::read_dir(&root)?.count(),
                    0,
                    "the work folder starts empty"
                );
                assert_eq!(job.prompt, "Genera un labirinto");
                // While the agents work, the report says how to resume if the process ends.
                let waiting = fs::read_to_string(root.parent().unwrap().join("RAPPORTO.md"))?;
                assert!(
                    waiting.contains("In corso dal processo") && waiting.contains("--riprendi"),
                    "{waiting}"
                );
                // The highest id: without its mark the job would be the one the window resumes.
                job.id.clone_from(&id);
                fs::create_dir_all(root.join("src"))?;
                fs::write(root.join("src/main.rs"), "fn main() {}\n")?;
                fs::write(root.join("labirinto.svg"), "<svg/>")?;
                fs::create_dir_all(root.join("target/debug"))?;
                fs::write(root.join("target/debug/labirinto.exe"), "x")?;
                event(job, &notify, "Esecutore · azione 1 · Scrivi il labirinto")?;
                job.collaboration = Some(collaboration::State {
                    tasks: 1,
                    plans: 1,
                    outcome: "Labirinto pronto".into(),
                    ..Default::default()
                });
                job.lesson = "Verificare il percorso con un test.".into();
                job.status = Status::Completed;
                save(job)
            },
        )
        .unwrap();
        // The window sees the job from its start to its end.
        assert!(seen.borrow().len() >= 3, "{seen:?}");
        assert_eq!(seen.borrow().last().unwrap(), "Completato");
        assert!(outcome.completed && outcome.name.starts_with("incarico-"));
        assert_eq!(outcome.folder, config.folder.join(&outcome.name));
        let report = fs::read_to_string(outcome.folder.join("RAPPORTO.md")).unwrap();
        for expected in [
            "# Incarico libero · incarico-",
            "· modo Collaborazione.",
            "## Richiesta\n\nGenera un labirinto\n",
            "- Modo · Collaborazione",
            "## Esito\n\nCompletato.\n",
            "azioni 1 · risposte non valide 0",
            "1 compito · 1 piano · Labirinto pronto",
            "- `labirinto.svg` · 6 byte\n- `src/main.rs` · 13 byte\n",
            "Verificare il percorso con un test.",
        ] {
            assert!(report.contains(expected), "{expected}\n{report}");
        }
        assert!(!report.contains("target/"), "{report}");
        for file in ["CHAT.md", "CHAT-COMPLETA.md"] {
            let chat = fs::read_to_string(outcome.folder.join(file)).unwrap();
            assert!(
                chat.contains("# Chat degli agenti · Incarico libero · incarico-")
                    && chat.contains("## Registri della Collaborazione"),
                "{file}\n{chat}"
            );
        }
        assert!(
            lines.borrow().iter().any(|line| line.starts_with(&format!(
                "{} · avviato dal processo {}",
                outcome.name,
                std::process::id()
            ))),
            "{:?}",
            lines.borrow()
        );
        assert!(
            lines.borrow().iter().any(|line| line
                == &format!(
                    "{} · Esecutore · azione 1 · Scrivi il labirinto",
                    outcome.name
                )),
            "{:?}",
            lines.borrow()
        );
        assert!(last_job().unwrap().is_none_or(|job| job.id != id));

        // A failed task keeps its error in the report, and a second task gets its own folder.
        let failed = run_with(
            &config,
            &AtomicBool::new(false),
            &|_| {},
            &|_| {},
            &|_, _, _| bail!("Mac irraggiungibile"),
        )
        .unwrap();
        assert!(!failed.completed && failed.name != outcome.name);
        let report = fs::read_to_string(failed.folder.join("RAPPORTO.md")).unwrap();
        assert!(
            report.contains("## Esito\n\nPronto · Mac irraggiungibile.")
                && report.contains("- nessuno"),
            "{report}"
        );
        // A resumed task runs with the budget and the outside reviewers it is given, not the saved
        // ones.
        let mut resumed = Config::resume(&outcome.folder).unwrap();
        resumed.settings.gpt_token_budget = 1_000_000;
        assert!(!resumed.settings.openrouter.enabled);
        resumed.settings.openrouter.enabled = true;
        let budget = std::sync::Mutex::new(0);
        run_with(
            &resumed,
            &AtomicBool::new(false),
            &|_| {},
            &|_| {},
            &|job, _, _| {
                assert!(job.settings.openrouter.enabled && !job.settings.luna.enabled);
                *budget.lock().unwrap() = job.settings.gpt_token_budget;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(*budget.lock().unwrap(), 1_000_000);
        let empty = Config {
            resume: None,
            prompt: "  ".into(),
            ..config
        };
        assert!(
            run_with(
                &empty,
                &AtomicBool::new(false),
                &|_| {},
                &|_| {},
                &|_, _, _| Ok(())
            )
            .is_err()
        );
    }
}
