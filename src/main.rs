#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agents_ui;
mod bench_ui;
mod chat_ui;
mod chatgpt;
mod checkpoints_ui;
mod codex_image;
mod engine;
mod gemini_ui;
mod gitea_ui;
mod live_ui;
mod memory_ui;
mod model_guide;
mod model_policy;
mod outside_ui;
mod phone;
mod phone_ui;
mod piazza_ui;
mod prompts;
mod provider;
mod reasoning;
mod recovery_ui;
mod suite_ui;
mod supervisor;
mod team_ui;
mod usage_ui;

use chatgpt::GptModel;
use eframe::egui::{self, Color32, RichText};
use engine::{Job, Role, Route, Settings, WorkMode};
use provider::LocalModel;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

const APP_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Copy)]
enum GptAction {
    Check,
    Login,
    NewAccount,
    Logout,
}

enum Event {
    Recovery(Result<Box<Job>, String>),
    Local(Result<Vec<LocalModel>, String>),
    Gpt(Result<(String, Vec<GptModel>), String>),
    Progress(Box<Job>, String),
    Finished(Box<Job>),
    ComparisonFinished(Result<Vec<Job>, String>),
    /// A line of the task started from the command line with `--finestra`.
    Outside(String),
    /// That task as it stands.
    OutsideJob(Box<Job>),
    /// That task is over, with its last line.
    OutsideFinished(String, OutsideTask),
}

struct App {
    settings: Settings,
    workspace: String,
    prompt: String,
    experiment: Option<engine::Study>,
    local: Vec<LocalModel>,
    gpt: Vec<GptModel>,
    local_status: String,
    account: String,
    looking_local: bool,
    looking_gpt: bool,
    log: Vec<String>,
    latest: Option<Job>,
    active: bool,
    show_supervisor: bool,
    dashboard: usage_ui::Dashboard,
    archive: memory_ui::Archive,
    bench: bench_ui::BenchUi,
    suite: suite_ui::SuiteUi,
    checkpoints: checkpoints_ui::CheckpointsUi,
    model_guide: model_guide::Guide,
    team: team_ui::TeamUi,
    piazza_ui: piazza_ui::PiazzaUi,
    chat: chat_ui::ChatUi,
    agents: agents_ui::AgentsUi,
    gitea: gitea_ui::GiteaUi,
    gemini: gemini_ui::GeminiUi,
    outside: outside_ui::OutsideUi,
    phone: phone_ui::PhoneUi,
    /// Whether this window had work running at the previous frame: the agents' window opens by
    /// itself when work starts.
    was_working: bool,
    /// A few initial redraws avoid a blank native surface until the first keyboard input.
    startup_repaints: u8,
    stop: Arc<AtomicBool>,
    /// Asked to close while work was running: the window waits for a second answer.
    closing: Closing,
    /// The log of a task started from the command line, which hears why the window closed.
    outside_note: Option<Note>,
    /// That task, which «Riprendi» resumes in place of the last job of the window.
    outside_task: Option<OutsideTask>,
    /// That task as it stands, shown in place of the last job of the window.
    outside_job: Option<Job>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
}

/// A task started from the command line in this window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct OutsideTask {
    /// Where it is saved, once known.
    folder: Option<PathBuf>,
    completed: bool,
}

impl OutsideTask {
    /// How a run left the task: one that failed stays to be resumed when its folder is known.
    fn after(
        config: &engine::free_task::Config,
        outcome: Option<&engine::free_task::Outcome>,
    ) -> Self {
        match outcome {
            Some(outcome) => Self {
                folder: Some(outcome.folder.clone()),
                completed: outcome.completed,
            },
            None => Self {
                folder: config.resume.clone(),
                completed: false,
            },
        }
    }

    /// The folder to resume from, unless the task is complete.
    fn to_resume(&self) -> Option<&PathBuf> {
        self.folder.as_ref().filter(|_| !self.completed)
    }
}

/// A log that hears lines from any thread.
type Note = Arc<dyn Fn(&str) + Send + Sync>;

/// Where a request to close the window stands while agents are at work.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closing {
    Open,
    /// The window asks whether to stop the work.
    Asked,
    /// The user chose to close anyway.
    Confirmed,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        ctx.set_theme(egui::ThemePreference::Dark);
        symbol_fonts(ctx);
        let mut style = (*ctx.style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = Color32::from_rgb(13, 19, 30);
        style.visuals.extreme_bg_color = Color32::from_rgb(26, 37, 54);
        style.visuals.selection.bg_fill = Color32::from_rgb(47, 94, 171);
        style.visuals.selection.stroke =
            egui::Stroke::new(1.5_f32, Color32::from_rgb(126, 189, 255));
        style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 51, 73);
        style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(35, 51, 73);
        style.visuals.widgets.inactive.bg_stroke =
            egui::Stroke::new(1.2_f32, Color32::from_rgb(85, 116, 155));
        style.visuals.widgets.hovered.bg_stroke =
            egui::Stroke::new(1.5_f32, Color32::from_rgb(131, 194, 255));
        style.visuals.widgets.active.bg_stroke =
            egui::Stroke::new(1.5_f32, Color32::from_rgb(119, 204, 255));
        style.spacing.item_spacing = egui::vec2(10.0, 11.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        ctx.set_style(style);
        let (tx, rx) = mpsc::channel();
        let latest = engine::last_job().ok().flatten();
        let mut settings = latest
            .as_ref()
            .map(|job| job.settings.clone())
            .unwrap_or_else(|| Settings {
                roles: Some(Default::default()),
                context: Default::default(),
                piazza: None,
                model_contexts: Default::default(),
                reasoning: Default::default(),
                approved_policy: None,
                workspace: PathBuf::new(),
                base: provider::BASE.into(),
                qwen: provider::QWEN.into(),
                gpt: String::new(),
                effort: String::new(),
                max_reviews: 5,
                review_gpt: true,
                quality_gpt: true,
                plan_gpt: false,
                gpt_art: false,
                gpt_vectors: false,
                dialogue_gpt: true,
                supervisor_guidance: String::new(),
                gpt_token_budget: 12000,
                allow_process: false,
                allow_web: false,
                instant_check: true,
                checkpoints: true,
                block_edits: true,
                mode: Default::default(),
                meeting_rounds: 0,
                gitea: Default::default(),
                gemini: engine::gemini::Guest::saved(),
                openrouter: engine::openrouter::Guest::saved(),
                luna: engine::outside::Luna::saved(),
            });
        if latest.as_ref().is_some_and(|job| !job.uses_team()) {
            settings.max_reviews = settings.max_reviews.max(5);
            settings.review_gpt |= settings.quality_gpt || settings.dialogue_gpt;
        }
        // A saved explicit zero, disabled endpoint and legacy routing remain the user's choices.
        // A finished job does not pass on its permission to write to Gitea; one to resume keeps it.
        if latest.as_ref().is_none_or(|job| {
            job.status == engine::Status::Completed || !job.settings.gitea.enabled
        }) {
            settings.gitea = engine::gitea::Access::saved();
        }
        if latest
            .as_ref()
            .is_none_or(|job| job.status == engine::Status::Completed)
        {
            settings.gemini = engine::gemini::Guest::saved();
            settings.openrouter = engine::openrouter::Guest::saved();
            settings.luna = engine::outside::Luna::saved();
        }
        let log = latest
            .as_ref()
            .and_then(|job| engine::history(&job.id).ok())
            .unwrap_or_default();
        let prompt = latest
            .as_ref()
            .map(|job| job.prompt.clone())
            .unwrap_or_default();
        let workspace = engine::storage()
            .ok()
            .and_then(|dir| std::fs::read_to_string(dir.join("workspace.txt")).ok())
            .filter(|path| std::path::Path::new(path).is_dir())
            .unwrap_or_else(|| settings.workspace.to_string_lossy().into_owned());
        let experiment = latest.as_ref().and_then(|job| job.experiment.clone());
        let chat = chat_ui::ChatUi::default();
        let agents = agents_ui::AgentsUi::new(chat.feed());
        let mut app = Self {
            experiment,
            settings,
            workspace,
            prompt,
            local: vec![],
            gpt: vec![],
            local_status: String::new(),
            account: String::new(),
            looking_local: false,
            looking_gpt: false,
            log,
            latest,
            active: false,
            show_supervisor: false,
            dashboard: Default::default(),
            archive: Default::default(),
            bench: Default::default(),
            suite: Default::default(),
            checkpoints: Default::default(),
            model_guide: Default::default(),
            team: Default::default(),
            piazza_ui: Default::default(),
            chat,
            agents,
            gitea: Default::default(),
            gemini: Default::default(),
            outside: Default::default(),
            phone: Default::default(),
            was_working: false,
            startup_repaints: 3,
            stop: Arc::new(AtomicBool::new(false)),
            closing: Closing::Open,
            outside_note: None,
            outside_task: None,
            outside_job: None,
            tx,
            rx,
        };
        // Discovery of the Mac is an explicit action; opening a window does not grant access.
        if engine::piazza::simulation::isolated() {
            app.account = "SIMULAZIONE OFFLINE · nessun account reale".into();
            app.gpt = vec![serde_json::from_value(serde_json::json!({"slug":engine::piazza::simulation::MODEL,"display_name":"Fixture offline","context_window":32768})).expect("catalogo fixture costante")];
        } else if !cfg!(test) {
            app.check_gpt(ctx, GptAction::Check);
        }
        app
    }

    fn check_local(&mut self, ctx: &egui::Context) {
        if engine::piazza::simulation::isolated() {
            return;
        }
        self.looking_local = true;
        let (tx, ctx, base) = (self.tx.clone(), ctx.clone(), self.settings.base.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Event::Local(
                provider::catalog(&base).map_err(|e| format!("{e:#}")),
            ));
            ctx.request_repaint();
        });
    }

    fn check_gpt(&mut self, ctx: &egui::Context, action: GptAction) {
        if engine::piazza::simulation::isolated() {
            return;
        }
        self.looking_gpt = true;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<_> {
                match action {
                    GptAction::Check => {}
                    GptAction::Login => chatgpt::login(false)?,
                    GptAction::NewAccount => chatgpt::login(true)?,
                    GptAction::Logout => chatgpt::logout()?,
                }
                match chatgpt::account()? {
                    Some(email) => Ok((format!("Piano ChatGPT · {email}"), chatgpt::models()?)),
                    None => Ok(("Account ChatGPT disconnesso".into(), vec![])),
                }
            })();
            let _ = tx.send(Event::Gpt(result.map_err(|e| format!("{e:#}"))));
            ctx.request_repaint();
        });
    }

    fn start(&mut self, ctx: &egui::Context, resume: bool) {
        if self.piazza_ui.analysis_busy() {
            self.log.push(
                "Attendi la conclusione della preparazione Piazza prima di avviare un incarico"
                    .into(),
            );
            return;
        }
        if self.settings.mode != WorkMode::Piazza
            && self.team.blocking(
                &self.prompt,
                std::path::Path::new(self.workspace.trim()),
                self.experiment.as_ref().map(|s| s.sources.as_str()),
                &self.settings,
            )
        {
            self.log.push(
                "Accetta e applica tutti gli agenti proposti oppure scegli le impostazioni manuali"
                    .into(),
            );
            return;
        }
        let mut job = if resume {
            let Some(mut job) = self.latest.clone() else {
                return;
            };
            job.settings.roles.clone_from(&self.settings.roles);
            job.settings.reasoning.clone_from(&self.settings.reasoning);
            job.settings.context = self.settings.context;
            if job.settings.mode == WorkMode::Piazza && self.settings.mode == WorkMode::Piazza {
                job.settings.piazza.clone_from(&self.settings.piazza);
            }
            job.settings
                .model_contexts
                .clone_from(&self.settings.model_contexts);
            job.settings
                .approved_policy
                .clone_from(&self.settings.approved_policy);
            job.settings.base.clone_from(&self.settings.base);
            job.settings.qwen.clone_from(&self.settings.qwen);
            job.settings.gpt.clone_from(&self.settings.gpt);
            job.settings.effort.clone_from(&self.settings.effort);
            job.settings.max_reviews = self.settings.max_reviews;
            job.settings.gpt_token_budget = self.settings.gpt_token_budget;
            job.settings.review_gpt = self.settings.review_gpt;
            job.settings.quality_gpt = self.settings.review_gpt;
            job.settings.dialogue_gpt = self.settings.review_gpt;
            job.settings.allow_web = self.settings.allow_web;
            job.settings.allow_process = self.settings.allow_process;
            job.settings.instant_check = self.settings.instant_check;
            job.settings.checkpoints = self.settings.checkpoints;
            job.settings.block_edits = self.settings.block_edits;
            job.settings.gitea.clone_from(&self.settings.gitea);
            job.settings.gemini.clone_from(&self.settings.gemini);
            job.settings
                .openrouter
                .clone_from(&self.settings.openrouter);
            job.settings.luna.clone_from(&self.settings.luna);
            job.settings
                .supervisor_guidance
                .clone_from(&self.settings.supervisor_guidance);
            job
        } else {
            self.settings.workspace = PathBuf::from(self.workspace.trim());
            if !self.settings.workspace.is_dir() {
                self.log
                    .push("Scegli una cartella di lavoro esistente.".into());
                return;
            }
            self.save_workspace();
            self.log.clear();
            let mut settings = self.settings.clone();
            settings.quality_gpt = settings.review_gpt;
            settings.dialogue_gpt = settings.review_gpt;
            settings.plan_gpt = false;
            settings.gpt_art = false;
            settings.gpt_vectors = false;
            let mut job = if engine::piazza::simulation::isolated() {
                let Some(job) = self.latest.clone() else {
                    return;
                };
                if job.prompt != self.prompt || job.settings.workspace != settings.workspace {
                    self.log
                        .push("Fixture modificata: riapri la simulazione".into());
                    return;
                }
                job
            } else if settings.mode == WorkMode::Piazza {
                let prepared = match engine::piazza::handoff::reuse_prepared(
                    self.latest.as_ref(),
                    &self.prompt,
                    &settings,
                ) {
                    Ok(job) => job,
                    Err(error) => {
                        self.log.push(format!("{error:#}"));
                        return;
                    }
                };
                prepared
                    .or_else(|| {
                        engine::piazza::analysis::reuse_prepared(
                            self.latest.as_ref(),
                            &self.prompt,
                            &settings,
                        )
                    })
                    .unwrap_or_else(|| Job::new(self.prompt.clone(), settings))
            } else {
                Job::new(self.prompt.clone(), settings)
            };
            job.experiment = self.experiment.as_ref().map(|draft| {
                let mut study = engine::Study::default();
                study.sources.clone_from(&draft.sources);
                study
            });
            job
        };
        if job.settings.mode == WorkMode::Piazza {
            let checked = job
                .settings
                .piazza
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Configura le voci Piazza"))
                .and_then(|c| c.validate_job(&job));
            if let Err(error) = checked {
                self.log.push(format!("{error:#}"));
                self.piazza_ui.open = true;
                return;
            }
            self.piazza_ui.show_room();
        }
        self.active = true;
        self.outside_task = None;
        self.outside_job = None;
        self.latest = Some(job.clone());
        // A group talks: its chat shows how the voices react to each other.
        if job.settings.mode.group() {
            self.agents.show_group();
        }
        self.stop = Arc::new(AtomicBool::new(false));
        let (tx, ctx, stop) = (self.tx.clone(), ctx.clone(), Arc::clone(&self.stop));
        std::thread::spawn(move || {
            let _ = engine::run(&mut job, &stop, |job, line| {
                let _ = tx.send(Event::Progress(Box::new(job.clone()), line.into()));
                ctx.request_repaint();
            });
            let _ = tx.send(Event::Finished(Box::new(job)));
            ctx.request_repaint();
        });
    }

    fn job_actions(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("job_actions").show(ctx, |ui| {
            let mac_ready = self.settings.mode==WorkMode::Piazza || !self.settings.needs_local()
                || self.local.iter().any(|m| m.id == self.settings.qwen);
            let piazza_mode=self.settings.mode==WorkMode::Piazza;
            let models_ready = if engine::piazza::simulation::isolated() {self.latest.as_ref().is_some_and(|j|j.settings.piazza.as_ref().is_some_and(|c|c.validate_job(j).is_ok()))} else if piazza_mode {self.piazza_ui.ready(ctx,&self.settings,&self.prompt,std::path::Path::new(self.workspace.trim()),&self.gpt)}else{Role::ALL.iter().all(|&r| {
                self.settings.route(r) == Route::Local
                    || self
                        .gpt
                        .iter()
                        .any(|m| m.model == self.settings.model_for(r))
            })};
            let team_blocked=!piazza_mode && self.team.blocking(&self.prompt,std::path::Path::new(self.workspace.trim()),self.experiment.as_ref().map(|s|s.sources.as_str()),&self.settings);
            let ready = !self.active && !self.piazza_ui.analysis_busy() && !self.suite.running() && !team_blocked && mac_ready && models_ready && !self.prompt.trim().is_empty();
            let resumable = !self.active && !self.piazza_ui.analysis_busy()
                && !self.suite.running()
                && match &self.outside_task {
                    // It has its own team, checked when it starts.
                    Some(task) => task.to_resume().is_some(),
                    None if self.latest.as_ref().is_some_and(|j|j.settings.mode==WorkMode::Piazza && j.status!=engine::Status::Completed)=>true,
                    None => {
                        !team_blocked
                            && mac_ready
                            && models_ready
                            && self
                                .latest
                                .as_ref()
                                .is_some_and(|j| j.status != engine::Status::Completed)
                    }
                };
            ui.horizontal_wrapped(|ui| {
                // The mode of a new job. Experiments follow their own protocol, and a resumed job
                // keeps the mode it started with.
                ui.add_enabled_ui(!self.active && self.experiment.is_none() && !engine::piazza::simulation::isolated(), |ui| {
                    for mode in WorkMode::ALL {
                        if ui.selectable_value(&mut self.settings.mode, mode, mode.label())
                            .on_hover_text(mode.hint()).changed() && mode==WorkMode::Piazza {self.piazza_ui.open=true;}
                    }
                });
                ui.separator();
                if ui
                    .add_enabled(
                        ready,
                        egui::Button::new(
                            RichText::new("Avvia incarico")
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(42, 87, 175)),
                    )
                    .clicked()
                {
                    self.start(ctx, false);
                }
                let resume_hint = if self.outside_task.is_some() {
                    "Riprende dal punto salvato l'incarico partito dalla riga di comando, con la sua squadra e il suo budget GPT. I revisori esterni sono quelli scelti ora nella finestra.".to_owned()
                } else {
                    self.latest.as_ref().map_or_else(String::new, |job| {
                        format!(
                            "Riprende l'ultimo incarico nel modo in cui è partito: {}",
                            job.settings.mode.label()
                        )
                    })
                };
                if ui
                    .add_enabled(resumable, egui::Button::new("Riprendi"))
                    .on_hover_text(resume_hint)
                    .clicked()
                {
                    if self.outside_task.is_some() {
                        self.resume_outside(ctx);
                    } else {
                        self.start(ctx, true);
                    }
                }
                if ui
                    .add_enabled(self.active, egui::Button::new("Pausa"))
                    .clicked()
                {
                    self.stop.store(true, Ordering::Relaxed);
                }
                if self.experiment.is_some() && ui.add_enabled(!self.active && !self.team.busy() && !self.gpt.is_empty(),egui::Button::new("Confronta / riprendi GPT")).on_hover_text("Tre autori: Luna, Sol, Astra (low). Revisore comune Astra high. Stesse fonti congelate, massimo preventivo 24.000 token per variante, nessun Qwen. La cartella confronto-modelli conserva i checkpoint.").clicked() { self.compare(ctx); }
                if !engine::piazza::simulation::isolated() { if piazza_mode {self.piazza_ui.launcher(ui);}else{self.team.launcher(ui,!self.active);} }
                if team_blocked && !self.active && self.outside_task.is_none() {ui.label("Squadra da approvare · apri Analisi e approvazione squadra");}
                if self.active {
                    ui.spinner();
                } else if self.prompt.trim().is_empty() {
                    ui.label("Inserisci un prompt");
                } else if self.looking_local {
                    ui.label("Connessione al Mac…");
                } else if !mac_ready {
                    ui.label("Verifica Tailscale e aggiorna i modelli");
                } else if !models_ready {
                    ui.label("Accedi a ChatGPT e scegli i modelli disponibili");
                }
            });
        });
    }

    fn compare(&mut self, ctx: &egui::Context) {
        let Some(study) = self.experiment.clone() else {
            return;
        };
        let workspace = PathBuf::from(self.workspace.trim());
        if !workspace.is_dir() {
            self.log
                .push("Scegli una cartella di lavoro esistente".into());
            return;
        }
        self.active = true;
        self.stop = Arc::new(AtomicBool::new(false));
        let (tx, ctx, stop) = (self.tx.clone(), ctx.clone(), Arc::clone(&self.stop));
        let settings = self.settings.clone();
        let prompt = self.prompt.clone();
        self.dashboard.open = true;
        std::thread::spawn(move || {
            let root = if workspace.join("confronto.json").is_file() {
                workspace
            } else {
                workspace.join("confronto-modelli")
            };
            let result =
                engine::comparison::run(root, settings, prompt, study, &stop, |job, line| {
                    let _ = tx.send(Event::Progress(Box::new(job.clone()), line.into()));
                    ctx.request_repaint();
                })
                .map_err(|error| format!("{error:#}"));
            let _ = tx.send(Event::ComparisonFinished(result));
            ctx.request_repaint();
        });
    }

    /// Runs a free task from the command line in this window: one process, so one ChatGPT
    /// session, with the agents' window open, on the group chat for a group. The window stays open
    /// when the task ends, until the user closes it; Pausa stops the task.
    fn follow(&mut self, ctx: &egui::Context, config: engine::free_task::Config, note: Note) {
        self.outside_task = Some(OutsideTask::after(&config, None));
        // The form shows the reviewers of this task: the user may change them before resuming it.
        self.settings.mode = config.settings.mode;
        self.settings.context = config.settings.context;
        self.settings.gemini.clone_from(&config.settings.gemini);
        self.settings
            .openrouter
            .clone_from(&config.settings.openrouter);
        self.settings.luna.clone_from(&config.settings.luna);
        self.outside_note = Some(Arc::clone(&note));
        self.active = true;
        self.stop = Arc::new(AtomicBool::new(false));
        self.agents.set_open(true);
        if config.settings.mode.group() {
            self.agents.show_group();
        }
        self.log = vec![format!(
            "Incarico dalla riga di comando · {} · {}",
            config.settings.mode.label(),
            config.prompt
        )];
        let (tx, ctx, stop) = (self.tx.clone(), ctx.clone(), Arc::clone(&self.stop));
        std::thread::spawn(move || {
            let progress = |line: &str| {
                note(line);
                let _ = tx.send(Event::Outside(line.to_owned()));
                ctx.request_repaint();
            };
            // A panic of the agents' thread would otherwise leave no line in the log.
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                engine::free_task::run(&config, &stop, &progress, &|job| {
                    let _ = tx.send(Event::OutsideJob(Box::new(job.clone())));
                    ctx.request_repaint();
                })
            }));
            let task =
                OutsideTask::after(&config, run.as_ref().ok().and_then(|run| run.as_ref().ok()));
            let line = match run {
                Ok(Ok(outcome)) => free_task_line(&config, &outcome),
                Ok(Err(error)) => format!("Errore · {error:#}"),
                Err(panic) => format!("Errore grave · {}", panic_text(&panic)),
            };
            note(&line);
            let _ = tx.send(Event::OutsideFinished(line, task));
            ctx.request_repaint();
        });
    }

    /// Resumes the task of the command line from where it is saved, as `--riprendi` does: with its
    /// own team and GPT budget, and with the outside reviewers now chosen in the form.
    fn resume_outside(&mut self, ctx: &egui::Context) {
        let Some((folder, note)) = self
            .outside_task
            .as_ref()
            .and_then(OutsideTask::to_resume)
            .cloned()
            .zip(self.outside_note.clone())
        else {
            return;
        };
        match engine::free_task::Config::resume(&folder) {
            Ok(mut config) => {
                config.settings.context = self.settings.context;
                config
                    .settings
                    .model_contexts
                    .extend(self.settings.model_contexts.clone());
                config.settings.gemini.clone_from(&self.settings.gemini);
                config
                    .settings
                    .openrouter
                    .clone_from(&self.settings.openrouter);
                config.settings.luna.clone_from(&self.settings.luna);
                self.follow(ctx, config, note);
            }
            Err(error) => self.log.push(format!("Errore · {error:#}")),
        }
    }

    /// Closing the window ends the process and with it the agents' thread, in the middle of a
    /// turn. While work runs the window asks first; closing anyway asks the work to stop and
    /// writes in the log of a command-line task that the window closed and how to go on.
    fn guard_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            if !self.active || self.closing == Closing::Confirmed {
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = Closing::Asked;
        }
        if self.closing != Closing::Asked {
            return;
        }
        if !self.active {
            self.closing = Closing::Open;
            return;
        }
        egui::Window::new("Agenti al lavoro")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label("Gli agenti stanno lavorando. Se chiudi la finestra il lavoro si ferma a metà turno.");
                ui.label("Un incarico dalla riga di comando si riprende con --riprendi e la sua cartella.");
                ui.horizontal(|ui| {
                    if ui.button("Continua il lavoro").clicked() {
                        self.closing = Closing::Open;
                    }
                    if ui.button("Chiudi comunque").clicked() {
                        self.stop.store(true, Ordering::Relaxed);
                        if let Some(note) = &self.outside_note {
                            note("Finestra chiusa durante l'incarico · il lavoro si ferma qui · per continuare: DueAgenti --riprendi <cartella dell'incarico>");
                        }
                        self.closing = Closing::Confirmed;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
    }

    fn save_workspace(&mut self) {
        let result = engine::storage().and_then(|dir| {
            std::fs::write(dir.join("workspace.txt"), &self.workspace)?;
            Ok(())
        });
        if let Err(error) = result {
            self.log.push(format!(
                "Impossibile ricordare la cartella di lavoro: {error}"
            ));
        }
    }

    /// The choice of the outside reviewers of a meeting.
    fn reviewers(&mut self, ui: &mut egui::Ui) {
        self.gemini.line(ui, &mut self.settings.gemini);
        self.outside.openrouter(ui, &mut self.settings.openrouter);
        self.outside.luna(ui, &mut self.settings.luna);
    }

    fn receive(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Recovery(result) => match result {
                    Ok(job) => {
                        self.log
                            .push("Recupero registrato. Riprendi per proseguire.".into());
                        if self
                            .outside_job
                            .as_ref()
                            .is_some_and(|shown| shown.id == job.id)
                        {
                            self.outside_job = Some(*job);
                        } else {
                            self.latest = Some(*job);
                        }
                    }
                    Err(error) => self.log.push(format!("Recupero non applicato · {error}")),
                },
                Event::Local(result) => {
                    self.looking_local = false;
                    match result {
                        Ok(models) => {
                            self.local_status =
                                format!("Mac raggiungibile · {} modelli", models.len());
                            // A saved model the Mac no longer serves, or none at all, gives way
                            // to the model the Mac serves.
                            if let Some(model) =
                                provider::served_model(&self.settings.qwen, &models)
                                && model != self.settings.qwen
                            {
                                self.local_status.push_str(&format!(" · scelto {model}"));
                                self.settings.qwen = model.to_owned();
                            }
                            self.local = models;
                        }
                        Err(error) => {
                            self.local.clear();
                            self.local_status = error;
                        }
                    }
                }
                Event::Gpt(result) => {
                    self.looking_gpt = false;
                    match result {
                        Ok((account, models)) => {
                            self.account = account;
                            for model in &models {
                                if let Some(window) = model
                                    .context_window
                                    .filter(|n| (1024..=4_000_000).contains(n))
                                {
                                    self.settings
                                        .model_contexts
                                        .insert(model.model.clone(), window);
                                }
                            }
                            self.gpt = models;
                            if self.settings.roles.as_ref().is_some_and(|routes| {
                                routes.values().all(|route| *route == Route::Subscription)
                            }) {
                                if let Ok(routes) = engine::subscription_preset(&self.gpt) {
                                    self.settings.roles = Some(routes);
                                }
                            }
                            if !self.gpt.iter().any(|m| m.model == self.settings.gpt) {
                                self.settings.gpt = self
                                    .gpt
                                    .iter()
                                    .find(|m| m.model == "gpt-6.2-sol")
                                    .or(self.gpt.first())
                                    .map(|m| m.model.clone())
                                    .unwrap_or_default();
                                self.settings.effort.clear();
                            }
                        }
                        Err(error) => {
                            self.gpt.clear();
                            self.account = error;
                        }
                    }
                }
                Event::Progress(job, line) => {
                    self.latest = Some(*job);
                    self.log.push(line);
                }
                Event::ComparisonFinished(result) => {
                    self.active = false;
                    match result {
                        Ok(jobs) => {
                            if let Some(job) = jobs.last() {
                                self.latest = Some(job.clone());
                            }
                            self.log.push("Confronto salvato. Consulta Consumi e confronti e CONFRONTO.md nella cartella selezionata.".into());
                        }
                        Err(error) => self.log.push(error),
                    }
                }
                Event::Finished(job) => {
                    if job.status == engine::Status::Completed {
                        self.settings.gitea.level = Default::default();
                        self.settings.gitea.main = false;
                    }
                    self.latest = Some(*job);
                    self.active = false;
                }
                // A free task is a measurement, never the job the window resumes: the window
                // shows its lines, and its chats in the agents' window.
                Event::Outside(line) => self.log.push(line),
                Event::OutsideJob(job) => self.outside_job = Some(*job),
                Event::OutsideFinished(line, task) => {
                    self.log.push(line);
                    self.outside_task = Some(task);
                    self.active = false;
                }
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.draw(ctx);
    }
}
impl App {
    fn draw(&mut self, ctx: &egui::Context) {
        if engine::piazza::simulation::isolated() {
            self.simulation_view(ctx);
            return;
        }
        if self.startup_repaints > 0 {
            self.startup_repaints -= 1;
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.receive();
        self.guard_close(ctx);
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.heading(
                    RichText::new("DueAgenti")
                        .size(32.0)
                        .strong()
                        .color(Color32::from_rgb(160, 218, 255)),
                );
                ui.label(RichText::new(APP_VERSION).strong());
                let agents_open = self.agents.is_open();
                if ui
                    .selectable_label(agents_open, RichText::new("Finestra Agenti").strong())
                    .on_hover_text(
                        "Una chat per agente, collegate fra loro; l'agente al lavoro si illumina",
                    )
                    .clicked()
                {
                    self.agents.set_open(!agents_open);
                }
                if ui.button("Guida ai modelli").clicked() {
                    self.model_guide.open = true;
                }
                if ui.button("Consumi e confronti").clicked() {
                    self.dashboard.open = true;
                }
                if ui.button("Banco modelli Mac").clicked() {
                    self.bench.open = true;
                }
                if ui.button("Suite di collaudo").clicked() {
                    self.suite.open = true;
                }
                self.phone.button(ui);
                ui.label(RichText::new("Ricerca · Software · Progetti").color(Color32::LIGHT_BLUE));
            });
            ui.add_space(8.0);
        });
        self.job_actions(ctx);
        egui::SidePanel::left("providers")
            .resizable(true)
            .default_width(255.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().id_salt("provider_settings").show(ui, |ui| {
                ui.add_space(10.0);
                let live = self.active || self.outside_task.is_some();
                if live && let Some(job) = self.outside_job.as_ref().or(self.latest.as_ref()) {
                    let feed = self.chat.feed();
                    if job.settings.mode==WorkMode::Piazza {piazza_ui::summary(ui,&job.settings,Some(job));}else{live_ui::team(ui, job, &chat_ui::lock(&feed));}
                    ui.add_space(8.0);
                    ui.separator();
                }
                egui::CollapsingHeader::new(RichText::new("Per il prossimo incarico").size(16.0).strong())
                .id_salt(("prossima_squadra", live))
                .default_open(!live)
                .show(ui, |ui| {
                ui.add_enabled_ui(!self.active, |ui| {
                    if self.settings.mode==WorkMode::Piazza {
                        piazza_ui::summary(ui,&self.settings,None);
                    } else {
                    ui.heading("Squadra");
                    if ui.button("Applica modelli consigliati").on_hover_text("Sol coordina ed esegue; Astra pianifica e verifica; Luna sintetizza le lezioni. Usa solo modelli presenti nel catalogo dell'account. Non attiva il Mac.").clicked() {
                        match engine::subscription_preset(&self.gpt) {
                            Ok(routes)=>self.settings.roles=Some(routes),
                            Err(error)=>self.log.push(error.to_string()),
                        }
                    }
                    ui.add_space(10.0);
                    for role in Role::ALL {
                        ui.label(RichText::new(role.label()).strong().size(13.0));
                        ui.label(RichText::new(format!("{} · {}",self.settings.model_for(role),if self.settings.route(role)==Route::Local {"massimo Mac"}else{self.settings.reasoning_for(role).label()})).small().color(Color32::from_rgb(150,175,205)));
                        model_guide::advice(ui,role,&self.settings,&self.gpt);
                    }
                    ui.small("Listini e consigli verificati il 07/12/2026. Quote effettive del piano da controllare nell'account.");
                    ui.separator();
                    }
                    ui.collapsing("Modelli e connessioni", |ui| {
                    if self.settings.mode!=WorkMode::Piazza {
                    ui.heading("Modello per ruolo");
                    let needed = self.settings.needs_local();
                    let gpt_default=self.settings.gpt.clone();let mac_default=self.settings.qwen.clone();
                    let routes=self.settings.roles.get_or_insert_with(Default::default);
                    for role in Role::ALL {
                        let route=routes.entry(role).or_default();
                        ui.label(RichText::new(role.label()).strong());
                        let label=match &*route {
                            Route::Subscription => "ChatGPT · modello predefinito",
                            Route::Local => "Mac · modello locale",
                            Route::Model(name) => name.as_str(),
                        };
                        egui::ComboBox::from_id_salt(("role",role.label())).width(270.0).selected_text(label).show_ui(ui,|ui|{
                            ui.selectable_value(route,Route::Subscription,"ChatGPT · modello predefinito");
                            for model in &self.gpt {
                                ui.selectable_value(route,Route::Model(model.model.clone()),&model.display_name);
                            }
                            ui.selectable_value(route,Route::Local,"Mac · modello locale");
                        });
                        if *route==Route::Local {ui.small("Ragionamento massimo sul Mac");} else {
                            let model=match route {Route::Model(id)=>id.clone(),Route::Subscription=>gpt_default.clone(),_=>mac_default.clone()};
                            let fallback=match role {Role::Executor|Role::Learning=>reasoning::Effort::Low,_=>reasoning::Effort::High};
                            let level=self.settings.reasoning.entry(role).or_insert(fallback);
                            team_ui::effort_selector(ui,role,level,&model);
                        }
                    }
                    if self.settings.needs_local() && !needed && self.local.is_empty() && !self.looking_local {self.check_local(ctx);}
                    }
                    if self.settings.mode!=WorkMode::Piazza || self.settings.needs_local() {
                    // Always visible: the team analysis can offer the Mac only once it is configured here.
                    ui.separator();
                    ui.heading("Mac · Tailscale");
                    ui.label(RichText::new("Indirizzo del server").strong());
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.base)
                            .desired_width(f32::INFINITY),
                    );
                    if ui
                        .add_enabled(!self.looking_local, egui::Button::new("Aggiorna modelli"))
                        .clicked()
                    {
                        self.check_local(ctx);
                    }
                    ui.label(if self.looking_local {
                        "Connessione…"
                    } else {
                        &self.local_status
                    });
                    ui.label(RichText::new("Modello locale · ragionamento massimo").strong());
                    egui::ComboBox::from_id_salt("qwen")
                        .width(275.0)
                        .selected_text(&self.settings.qwen)
                        .show_ui(ui, |ui| {
                            for model in &self.local {
                                let label = model.display_name.as_deref().unwrap_or(&model.id);
                                ui.selectable_value(
                                    &mut self.settings.qwen,
                                    model.id.clone(),
                                    label,
                                );
                            }
                        });
                    if let Some(model) = self.local.iter().find(|model| model.id == self.settings.qwen) {
                        ui.label(match model.context_window() {
                            Some(window) => format!("Contesto dichiarato · {window} token"),
                            None => "Contesto di ripiego · 8192 token".to_owned(),
                        });
                    }
                    ui.separator();
                    }
                    ui.heading("Accesso ChatGPT");
                    ui.horizontal_wrapped(|ui| {
                        let enabled = !self.looking_gpt && !self.active;
                        for (label, action) in [
                            ("Continua con ChatGPT", GptAction::Login),
                            ("Cambia account", GptAction::NewAccount),
                            ("Esci", GptAction::Logout),
                        ] {
                            if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                                self.check_gpt(ctx, action);
                            }
                        }
                    });
                    ui.label(if self.looking_gpt { "Connessione diretta a ChatGPT…" } else { &self.account });
                    ui.hyperlink_to("Gestisci utilizzo ChatGPT", "https://chatgpt.com/settings/usage");
                    let mut changed = false;
                    ui.label(RichText::new("Modello ChatGPT predefinito").strong());
                    egui::ComboBox::from_id_salt("gpt")
                        .width(275.0)
                        .selected_text(if self.settings.gpt.is_empty() {
                            "Scegli GPT"
                        } else {
                            &self.settings.gpt
                        })
                        .show_ui(ui, |ui| {
                            for model in &self.gpt {
                                changed |= ui
                                    .selectable_value(
                                        &mut self.settings.gpt,
                                        model.model.clone(),
                                        &model.display_name,
                                    )
                                    .changed();
                            }
                        });
                    if changed {
                        self.settings.effort.clear();
                    }
                    if self.settings.roles.is_none() && self.gpt.iter().any(|m| m.model == self.settings.gpt) {
                        egui::ComboBox::from_id_salt("effort")
                            .selected_text(if self.settings.effort.is_empty() {
                                "Ragionamento basso"
                            } else {
                                &self.settings.effort
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.settings.effort,
                                    String::new(),
                                    "Basso (predefinito)",
                                );
                                for effort in ["medium", "high"] {
                                    ui.selectable_value(
                                        &mut self.settings.effort,
                                        effort.to_owned(),
                                        effort,
                                    );
                                }
                            });
                    }
                    if self.settings.mode!=WorkMode::Piazza {
                    ui.horizontal(|ui| {
                        ui.label("Interventi specialistici massimi");
                        ui.add(egui::DragValue::new(&mut self.settings.max_reviews).range(1..=30));
                    });
                    }
                    ui.horizontal(|ui| {
                        ui.label("Limite di sicurezza token GPT").on_hover_text(
                            "Stima prima dell’invio. ChatGPT comunica il consumo effettivo al termine del turno.");
                        team_ui::token_budget(ui,&mut self.settings.gpt_token_budget);
                    });
                });
                });
                });
                });
            });
        egui::SidePanel::right("delivery").resizable(true).default_width(345.0).min_width(255.0).show(ctx,|ui|{
            ui.add_space(12.0);
            ui.heading("Risultati e verifiche");
            ui.add_space(10.0);
            egui::ScrollArea::vertical().id_salt("delivery_details").show(ui,|ui|{
            if let Some(job) = self.outside_job.as_ref().or(self.latest.as_ref()) {
                let color=if job.status == engine::Status::Completed {Color32::from_rgb(105,220,165)} else {Color32::from_rgb(140,193,255)};
                ui.label(RichText::new(job.status.label()).size(21.0).strong().color(color));
                ui.label(job.outcome_label());
                recovery_ui::panel(ui, job, self.active, &self.tx);
                self.archive.button(ui, job);
                memory_ui::context_panel(ui, job);
                ui.label(job.progress());
                ui.collapsing("Agenti assegnati", |ui| {
                    if job.settings.mode==WorkMode::Piazza {piazza_ui::summary(ui,&job.settings,Some(job));}
                    else {for (role, model) in job.team() { ui.label(format!("{role} · {model}")); }}
                });
                ui.label(format!(
                    "ChatGPT · {} turni · {}   |   Mac · {} token",
                    job.gpt_turns+job.worker_gpt_turns,
                    if job.total_gpt_tokens() == 0 && job.gpt_turns > 0 {
                        "token non riportati".into()
                    } else {
                        format!("{} token", job.total_gpt_tokens())
                    },
                    job.local_tokens
                ));
                if let Some(state) = &job.collaboration {
                    collaboration_panel(ui, state, job.settings.mode);
                }
                if !job.acceptance_proofs.is_empty(){ui.collapsing("Prove registrate",|ui|{
                    for proof in job.acceptance_proofs.iter().rev().take(12){ui.label(proof);}
                });}
                if !job.role_tokens.is_empty() {
                    ui.collapsing("Token ChatGPT per ruolo operativo",|ui| {
                        for (role,tokens) in &job.role_tokens {ui.label(format!("{} · {tokens}",role.label()));}
                    });
                }
                if !job.lesson.is_empty(){ui.collapsing("Lezione del progetto",|ui|{ui.label(&job.lesson);});}
                if !job.supervisor_calls.is_empty() {
                    egui::CollapsingHeader::new("Consumo per intervento specialistico").show(ui, |ui| {
                        egui::ScrollArea::vertical().id_salt("consumi").max_height(100.0).show(ui, |ui| {
                            for call in &job.supervisor_calls {
                                let counts = match (call.input_tokens, call.output_tokens, call.tokens) {
                                    (Some(input), Some(output), Some(total)) => format!("{input} input + {output} output · {total} totali"),
                                    (_,_,Some(total)) => format!("{total} token"),
                                    _ => "consumo non disponibile".to_owned(),
                                };
                                ui.label(format!("{} · {} · {counts}", call.mode,call.model.as_deref().unwrap_or("GPT")));
                            }
                        });
                    });
                }
                let generated_images = job.generated_images();
                if !job.vector_files.is_empty() {
                    ui.collapsing("Disegni vettoriali GPT", |ui| {
                        for file in &job.vector_files {
                            if ui.link(file).clicked() {
                                let _ = open::that_detached(job.settings.workspace.join(file));
                            }
                        }
                    });
                }
                if !generated_images.is_empty() {
                    ui.collapsing(format!("GPT Image · {} asset · {} token rendicontati", generated_images.len(), job.image_tokens), |ui| {
                        for image in &generated_images {
                            if ui.link(image).clicked() {
                                let _ = open::that_detached(job.settings.workspace.join(image));
                            }
                        }
                    });
                }
                ui.separator();
                ui.label(RichText::new("File consegnati").strong());
                for artifact in &job.artifacts {
                    if ui.link(artifact).clicked() {
                        let _ = open::that_detached(job.settings.workspace.join(artifact));
                    }
                }
                self.checkpoints.list(ui, job, self.active);
            }

                if self.latest.is_none() && self.outside_job.is_none(){ui.label("Gli artefatti e le prove appariranno qui durante il lavoro.");}
            });
        });
        // The agents' conversation stays in view whenever a task runs. Starting work from this
        // window opens the agents' window too; once closed, it stays closed until the next start.
        let working = self.active
            || self.suite.running()
            || self.team.busy()
            || self.piazza_ui.analysis_busy();
        if working && !self.was_working {
            if self
                .latest
                .as_ref()
                .is_some_and(|j| j.settings.mode == WorkMode::Piazza)
            {
                self.piazza_ui.show_room();
            } else {
                self.agents.set_open(true);
            }
        }
        self.was_working = working;
        self.chat.show(ctx, working);
        self.agents.show(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().id_salt("job_content").show(ui, |ui| {
            ui.add_space(14.0);
            let outside = self.outside_task.is_some();
            // A paused task of the command line asks here who reads it from outside when it resumes.
            let joining = !self.active
                && self.outside_task.as_ref().is_some_and(|task| task.to_resume().is_some())
                && self.settings.mode == WorkMode::Meeting;
            if let Some(job) = &self.outside_job {
                live_ui::job(ui, job, self.active);
            }
            if self.settings.mode!=WorkMode::Piazza { self.outside.key(ui); }
            if joining {
                ui.label(RichText::new("Revisori esterni alla ripresa").strong());
                self.reviewers(ui);
            }
            if outside {
                ui.add_enabled_ui(!self.active, |ui| {
                    memory_ui::choice(ui, &mut self.settings.context, self.settings.mode.can_chat());
                });
                ui.separator();
            }
            egui::CollapsingHeader::new(
                RichText::new(if outside { "Prossimo incarico" } else { "Incarico" }).size(20.0).strong(),
            )
            .id_salt(("modulo_incarico", outside))
            .default_open(!outside)
            .show(ui, |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgb(21, 32, 49))
                .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(53, 82, 121)))
                .corner_radius(10)
                .inner_margin(14)
                .show(ui, |ui| {
                    ui.add_enabled_ui(!self.active, |ui| {
                        ui.label(RichText::new("Cartella di lavoro").size(16.0).strong());
                        ui.horizontal(|ui| {
                            if ui.button(RichText::new("Sfoglia…").strong()).clicked() {
                                let mut dialog = rfd::FileDialog::new()
                                    .set_title("Scegli la cartella di lavoro");
                                if std::path::Path::new(self.workspace.trim()).is_dir() {
                                    dialog = dialog.set_directory(self.workspace.trim());
                                }
                                if let Some(path) = dialog.pick_folder() {
                                    self.workspace = path.to_string_lossy().into_owned();
                                    self.save_workspace();
                                }
                            }
                            ui.add(
                                egui::TextEdit::singleline(&mut self.workspace)
                                    .hint_text("Cartella di lavoro")
                                    .desired_width(f32::INFINITY),
                            );
                        });
                        ui.horizontal(|ui|{
                            if ui.selectable_label(self.experiment.is_none(),"Incarico").clicked(){self.experiment=None;}
                            if ui.selectable_label(self.experiment.is_some(),"Esperimenti").clicked(){
                                self.experiment=Some(engine::Study::default());self.prompt=engine::LOOP_QUESTION.into();self.settings.allow_web=true;self.settings.allow_process=true;
                            }
                        });
                        if let Some(study)=&mut self.experiment {
                            ui.label("Prepara protocollo e codice · esecuzione sui pesi dopo la scelta del modello");
                            ui.collapsing("Fonti di partenza",|ui|{ui.add(egui::TextEdit::multiline(&mut study.sources).desired_rows(3).desired_width(f32::INFINITY));});
                        }
                        let exact=self.prompt.strip_prefix("FILE_ESATTO ").and_then(|text|serde_json::from_str::<serde_json::Value>(text).ok());
                        if let Some(value)=exact {
                            let mut path=value["path"].as_str().unwrap_or_default().to_owned();
                            let mut content=value["content"].as_str().unwrap_or_default().to_owned();
                            ui.label(RichText::new("File da verificare e consegnare").strong());
                            ui.add(egui::TextEdit::singleline(&mut path).desired_width(f32::INFINITY).hint_text("Percorso relativo"));
                            ui.label("Contenuto esatto atteso");
                            ui.add(egui::TextEdit::multiline(&mut content).desired_rows(5).desired_width(f32::INFINITY));
                            self.prompt=format!("FILE_ESATTO {}",serde_json::json!({"path":path,"content":content}));
                            if ui.button("Torna al prompt libero").clicked(){self.prompt.clear();}
                        } else {
                memory_ui::choice(ui, &mut self.settings.context, self.settings.mode.can_chat());
                            ui.label(RichText::new("Prompt dell’incarico").size(16.0).strong());
                            egui::ScrollArea::vertical().id_salt("job_prompt").max_height(220.0).show(ui,|ui| {
                                ui.add(egui::TextEdit::multiline(&mut self.prompt).desired_rows(8).desired_width(f32::INFINITY).hint_text("Descrivi il risultato e come verificarlo"));
                            });
                        }
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("File esatto").clicked() {
                                self.experiment=None;
                                self.prompt="FILE_ESATTO {\"path\":\"risultato.txt\",\"content\":\"HELLO DUEAGENTI\\n\"}".into();
                            }
                            if ui.button("Esempio desktop").clicked() {self.experiment=None;
                                self.prompt = engine::EXAMPLE.into();
                            }
                            if ui.button("Esempio ricerca").clicked() {self.experiment=None;
                                self.prompt = engine::RESEARCH.into();
                            }
                            if ui.button("Esempio Android").clicked() {self.experiment=None;
                                self.prompt = engine::ANDROID.into();
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut self.settings.review_gpt, "Revisione critica")
                                .on_hover_text("Revisione delle prove e qualità, domande di Esecutore e direttive sui blocchi dopo i tentativi locali.");
                            if ui.button("Criteri del critico…").clicked() {
                                self.show_supervisor = true;
                            }
                        });
                        ui.checkbox(
                            &mut self.settings.allow_process,
                            "Autorizza build e terminale con i permessi di Windows",
                        );
                        ui.add_enabled(
                            self.settings.allow_process,
                            egui::Checkbox::new(
                                &mut self.settings.instant_check,
                                "Controllo immediato Rust dopo ogni scrittura",
                            ),
                        )
                        .on_hover_text("Dopo ogni file Rust scritto dall'Esecutore, cargo check --offline restituisce subito gli errori. Attivo dopo la prima build del progetto.");
                        ui.checkbox(
                            &mut self.settings.block_edits,
                            "Modifiche a blocchi per l'Esecutore (EDIT)",
                        )
                        .on_hover_text("L'Esecutore può cambiare solo le righe necessarie di un file esistente con blocchi SEARCH/REPLACE, invece di riscrivere tutto il file. WRITE resta disponibile per i file nuovi.");
                        ui.checkbox(
                            &mut self.settings.checkpoints,
                            "Punti di ripristino a ogni passo verificato",
                        )
                        .on_hover_text("Copia i file della cartella di lavoro all'inizio, dopo ogni punto verificato e alla consegna, in un archivio separato di DueAgenti. Il .git del progetto non viene toccato. I punti compaiono in Risultati e verifiche, con le modifiche e il ripristino.");
                        ui.checkbox(
                            &mut self.settings.allow_web,
                            "Autorizza ricerca web con GPT‑6.2 Sol Light",
                        );
                        self.gitea.line(ui, &mut self.settings.gitea);
                        if !joining {
                            self.reviewers(ui);
                        }
                    })
                });
            });
            ui.separator();
            ui.label(RichText::new("Attività").size(17.0).strong());
            egui::ScrollArea::vertical()
                .id_salt("job_history")
                .max_height(280.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.log {
                        ui.label(RichText::new(line).monospace().size(12.0));
                    }
                });
            });
        });
        self.dashboard.show(ctx);
        self.suite.show(
            ctx,
            &self.settings,
            std::path::Path::new(self.workspace.trim()),
            self.active,
        );
        if let Some((job, line)) = self.checkpoints.show(ctx, self.active) {
            self.log.push(line);
            if self.outside_job.is_some() {
                self.outside_job = Some(job);
            } else {
                self.latest = Some(job);
            }
        }
        if self.bench.show(
            ctx,
            &self.settings.base,
            std::path::Path::new(self.workspace.trim()),
            &self.local,
            &self.local_status,
        ) {
            self.check_local(ctx);
        }
        let visible = self.outside_job.as_ref().or(self.latest.as_ref());
        if self.piazza_ui.show(
            ctx,
            &mut self.settings,
            piazza_ui::Project {
                prompt: &self.prompt,
                workspace: std::path::Path::new(self.workspace.trim()),
            },
            &self.gpt,
            visible,
            self.active || self.piazza_ui.analysis_busy(),
        ) && !self.active
        {
            self.start(ctx, true);
        }
        if let Some(job) = self.piazza_ui.take_conversion() {
            self.settings = job.settings.clone();
            self.workspace = job.settings.workspace.to_string_lossy().into_owned();
            self.prompt = job.prompt.clone();
            self.experiment = None;
            self.outside_task = None;
            self.outside_job = None;
            self.latest = Some(job);
            self.save_workspace();
        }
        if let Some(job) = self.piazza_ui.take_applied() {
            self.latest = Some(job);
        }
        self.archive.show(ctx, self.active);
        if let Some(job) = self.archive.take_updated() {
            if self.latest.as_ref().is_some_and(|j| j.id == job.id) {
                self.latest = Some(job.clone());
            }
            if self.outside_job.as_ref().is_some_and(|j| j.id == job.id) {
                self.outside_job = Some(job);
            }
        }
        self.model_guide.show(ctx, &self.settings, &self.gpt);
        self.phone.window(ctx);
        self.gitea.show(ctx, &mut self.settings.gitea, self.active);
        let local = self.local.iter().find(|m| m.id == self.settings.qwen);
        self.team.show(
            ctx,
            &mut self.settings,
            &self.prompt,
            std::path::Path::new(self.workspace.trim()),
            self.experiment.as_ref().map(|s| s.sources.as_str()),
            &self.gpt,
            local,
            self.active,
        );
        egui::Window::new("Criteri del critico").open(&mut self.show_supervisor)
            .default_width(510.0).show(ctx, |ui| {
                ui.label("Criteri aggiuntivi per questo incarico");
                ui.add_enabled(!self.active, egui::TextEdit::multiline(&mut self.settings.supervisor_guidance)
                    .desired_rows(4).desired_width(f32::INFINITY).char_limit(800)
                    .hint_text("Per esempio, chiedi una fonte primaria per ogni conclusione contestabile."));
                ui.collapsing("Leggi le istruzioni di base", |ui| {
                    egui::ScrollArea::vertical().max_height(250.0).show(ui, |ui| {
                        ui.label(include_str!("../prompts/supervisore.md"));
                    });
                });
            });
    }
}

/// The collaboration in Risultati e verifiche: the task the executor works on, what came back
/// with the checks DueAgenti reran, the lead's ledgers and the final report.
fn collaboration_panel(
    ui: &mut egui::Ui,
    state: &engine::collaboration::State,
    mode: engine::WorkMode,
) {
    // A meeting assigns no task and makes no plan: there is nothing to count.
    let header = if mode == engine::WorkMode::Meeting {
        mode.label().to_owned()
    } else {
        format!(
            "{} · {}",
            mode.label(),
            engine::collaboration::counts(state)
        )
    };
    egui::CollapsingHeader::new(header)
        .default_open(true)
        .show(ui, |ui| {
            if let Some(task) = &state.task {
                ui.label(
                    RichText::new(format!("Compito {} · {}", state.tasks, task.goal)).strong(),
                );
                for criterion in &task.criteria {
                    ui.label(format!("- {criterion}"));
                }
                for check in &task.checks {
                    ui.label(RichText::new(check.label()).monospace().size(12.0));
                }
                for excerpt in &task.excerpts {
                    let from = if excerpt.find.is_empty() {
                        String::new()
                    } else {
                        format!(" da «{}»", excerpt.find)
                    };
                    ui.label(
                        RichText::new(format!("Estratto per il capo · {}{from}", excerpt.path))
                            .monospace()
                            .size(12.0),
                    );
                }
            }
            if !state.message.is_empty() {
                ui.label(format!("Capo: {}", state.message));
            }
            if let Some(report) = &state.report {
                ui.label(format!(
                    "Esecutore · {} · {}",
                    report.kind.label(),
                    report.text
                ));
                for rerun in &report.reruns {
                    let (word, color) = if rerun.passed {
                        ("superato", Color32::from_rgb(105, 220, 165))
                    } else {
                        ("fallito", Color32::from_rgb(255, 150, 130))
                    };
                    ui.label(
                        RichText::new(format!("Controllo {word} · {}", rerun.check)).color(color),
                    );
                }
                if report.reruns.is_empty() && !report.note.is_empty() {
                    ui.label(&report.note);
                }
            }
            if !state.refusal.is_empty() {
                ui.label(
                    RichText::new("Chiusura rifiutata: un controllo rieseguito fallisce")
                        .color(Color32::from_rgb(255, 150, 130)),
                );
            }
            ui.collapsing("Registro del compito", |ui| {
                for (title, items) in [
                    ("Fatti", &state.ledger.facts),
                    ("Supposizioni", &state.ledger.guesses),
                    ("Piano", &state.ledger.plan),
                ] {
                    ui.label(RichText::new(title).strong());
                    if items.is_empty() {
                        ui.label("- nessuno");
                    }
                    for item in items {
                        ui.label(format!("- {item}"));
                    }
                }
            });
            if !state.progress.is_empty() {
                ui.collapsing("Registro dei progressi", |ui| {
                    for (index, progress) in state.progress.iter().enumerate() {
                        ui.label(format!(
                            "{}. {} · {}",
                            index + 1,
                            progress.decision,
                            progress.reason
                        ));
                    }
                });
            }
            if !state.outcome.is_empty() {
                ui.label(RichText::new("Rapporto").strong());
                ui.label(&state.outcome);
            }
        });
}

fn smoke(
    root: PathBuf,
    report: &std::path::Path,
    mode: &std::ffi::OsStr,
    max_reviews: Option<u32>,
) -> anyhow::Result<()> {
    use std::io::Write;
    if mode == "--retry-squadra" {
        return engine::retry_team_trial(root, report);
    }
    if mode == "--smoke-squadra" {
        return engine::team_trial(root, report);
    }
    if mode == "--smoke-confronto" {
        return engine::comparison::trial(root, report);
    }
    if mode == "--smoke-esperimento" {
        return engine::study_trial(root, report);
    }
    if mode == "--resume-generale" {
        return engine::resume_general_trial(root, report);
    }
    if mode == "--smoke-lingue" {
        return engine::language_trial(report);
    }
    if mode == "--smoke-generale" {
        return engine::general_trial(root, report);
    }
    if mode == "--smoke-prove" {
        return engine::acceptance_trial(root, report);
    }
    let _ = engine::TEST_STORAGE.set(report.with_extension("session"));
    let mut output = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(report)?;
    let result = (|| -> anyhow::Result<()> {
        std::fs::create_dir_all(&root)?;
        if mode == "--smoke-context" {
            return smoke_context(&mut output);
        }
        if mode == "--smoke-grafica" {
            let models = chatgpt::models()?;
            let model = engine::best_graphics_model(&models)?;
            let (png, usage) = codex_image::Renderer::connect(model)?.generate_asset(
                "Generate one original small desktop application icon. A cobalt ceramic cloud with a single brass drop, centered, distinct silhouette, transparent background, no words, no logos.",
                "square 1:1",
                true,
            )?;
            let mut image = tempfile::NamedTempFile::new_in(&root)?;
            image.write_all(&png)?;
            image.persist_noclobber(root.join("grafica-gpt.png"))?;
            writeln!(output, "PNG con trasparenza verificato · {usage}")?;
            return Ok(());
        }
        if mode == "--chatgpt-login" {
            writeln!(
                output,
                "Apertura dell’autorizzazione di DueAgenti nel browser"
            )?;
            output.flush()?;
            chatgpt::login(false)?;
            writeln!(output, "Consenso ChatGPT verificato")?;
            return Ok(());
        }
        if mode == "--smoke-gpt-packet" || mode == "--preview-gpt-packet" {
            return smoke_gpt_packet(&root, &mut output, mode == "--smoke-gpt-packet");
        }
        let escalation = mode == "--smoke-escalation";
        let collaboration = mode == "--smoke-collaborazione";
        let compile_trial = mode == "--smoke-compile"
            || mode == "--smoke-compile-local"
            || mode == "--resume-compile-local"
            || mode == "--resume-compile-gpt";
        let contract = if compile_trial {
            ["Cargo.toml", "tests/contract.rs"]
                .iter()
                .map(|file| Ok((*file, std::fs::read(root.join(file))?)))
                .collect::<anyhow::Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        if escalation {
            anyhow::ensure!(
                !root.join("esito.txt").exists(),
                "Scegli una cartella nuova per il collaudo"
            );
        }
        let role_trial = mode == "--smoke-ruoli-gpt" || mode == "--resume-ruoli-gpt";
        let local_only = mode == "--continue-local"
            || mode == "--smoke-compile-local"
            || mode == "--resume-compile-local";
        let (gpt, effort) = if local_only {
            writeln!(output, "Qwen locale: {} · GPT disattivato", provider::QWEN)?;
            (String::new(), String::new())
        } else {
            let models = chatgpt::models()?;
            let model = models
                .iter()
                .find(|m| m.model == "gpt-6.2-sol")
                .or(models.first())
                .ok_or_else(|| anyhow::anyhow!("Nessun modello GPT nel catalogo ChatGPT"))?;
            writeln!(output, "ChatGPT diretto: {}", model.model)?;
            (model.model.clone(), "low".into())
        };
        let settings = Settings {
            roles: role_trial.then(Default::default),
            context: Default::default(),
            piazza: None,
            model_contexts: Default::default(),
            reasoning: Default::default(),
            approved_policy: None,
            workspace: root,
            base: provider::BASE.into(),
            qwen: provider::QWEN.into(),
            gpt,
            effort,
            max_reviews: if escalation || compile_trial {
                1
            } else if collaboration {
                2
            } else {
                4
            },
            review_gpt: !local_only,
            dialogue_gpt: collaboration,
            quality_gpt: collaboration,
            plan_gpt: false,
            gpt_art: false,
            gpt_vectors: false,
            supervisor_guidance: String::new(),
            gpt_token_budget: if escalation || compile_trial || collaboration || role_trial {
                12000
            } else {
                0
            },
            allow_process: !local_only || compile_trial,
            allow_web: mode == "--smoke-research",
            gitea: Default::default(),
            gemini: Default::default(),
            openrouter: Default::default(),
            luna: Default::default(),
            // Historical smoke tests keep the flow they were recorded with.
            instant_check: false,
            checkpoints: false,
            block_edits: false,
            mode: Default::default(),
            meeting_rounds: 0,
        };
        let prompt = if collaboration {
            "In un unico punto, verifica questa affermazione: se due gruppi hanno tassi di successo del 90% e del 50%, il tasso totale è sempre 70%. Calcola un controesempio con gruppi di dimensione diversa. Prima della consegna fai una domanda al critico sulla tua ipotesi, presentandogli i numeri. Scrivi una breve risposta in analisi.txt e sottoponi la versione verificata alla revisione di qualità."
        } else if escalation {
            engine::ESCALATION_SMOKE
        } else if compile_trial {
            engine::COMPILE_SMOKE
        } else if mode == "--smoke-research" {
            engine::RESEARCH
        } else if mode == "--smoke-android" {
            engine::ANDROID
        } else if mode == "--smoke-counter" {
            engine::EXAMPLE
        } else {
            "Crea un file UTF-8 risultato.txt con una sola riga HELLO DUEAGENTI. Usa cmd /d /c type risultato.txt come verifica e consegna il file."
        };
        let output_ref = std::cell::RefCell::new(&mut output);
        let mut job = if mode == "--resume-ruoli-gpt"
            || mode == "--resume-smoke"
            || mode == "--continue-smoke"
            || mode == "--continue-local"
            || mode == "--resume-compile-local"
            || mode == "--resume-compile-gpt"
        {
            let mut job =
                engine::last_job()?.ok_or_else(|| anyhow::anyhow!("Checkpoint assente"))?;
            if mode == "--resume-ruoli-gpt" {
                anyhow::ensure!(
                    job.settings.roles.is_some()
                        && !job.settings.needs_local()
                        && job.settings.workspace == settings.workspace,
                    "Checkpoint cloud del collaudo non trovato"
                );
                if let Some(budget) = max_reviews {
                    job.settings.gpt_token_budget = budget.into();
                }
            } else if mode == "--resume-compile-gpt" {
                anyhow::ensure!(job.gpt_turns == 0, "Il collaudo ha già usato GPT");
                job.settings.review_gpt = true;
                job.settings.gpt = settings.gpt;
                job.settings.effort = settings.effort;
                job.settings.max_reviews = 1;
                job.settings.gpt_token_budget = 12000;
            } else if mode == "--resume-compile-local" {
                engine::resume_compile_local(&mut job)?;
            } else if mode == "--continue-local" {
                job.settings.review_gpt = false;
                job.settings.dialogue_gpt = false;
                job.settings.quality_gpt = false;
            } else if mode == "--resume-smoke" {
                engine::resume_review(&mut job)?;
            } else if let Some(max_reviews) = max_reviews {
                engine::continue_validation(&mut job, max_reviews);
            }
            job
        } else {
            Job::new(prompt.into(), settings)
        };
        engine::run(&mut job, &AtomicBool::new(false), |job, line| {
            let _ = writeln!(output_ref.borrow_mut(), "{} · {line}", job.status);
        })?;
        if role_trial {
            anyhow::ensure!(
                job.status == engine::Status::Completed
                    && job.local_tokens == 0
                    && !job.lesson.is_empty()
                    && Role::ALL
                        .iter()
                        .all(|role| job.role_tokens.get(role).is_some_and(|tokens| *tokens > 0)),
                "Collaudo dei cinque ruoli incompleto"
            );
            anyhow::ensure!(
                std::fs::read_to_string(job.settings.workspace.join("risultato.txt"))?
                    .lines()
                    .eq(["HELLO DUEAGENTI"]),
                "Contenuto inatteso"
            );
            writeln!(
                output,
                "Cinque ruoli completati · {} token GPT · {} token Mac",
                job.total_gpt_tokens(),
                job.local_tokens
            )?;
        }
        if escalation {
            verify_escalation(&job)?;
            writeln!(
                output,
                "COLLAUDO OK · tre verifiche locali respinte, una direttiva GPT, ripresa e approvazione Qwen · Qwen {} token · GPT {} token",
                job.local_tokens, job.gpt_tokens
            )?;
        }
        if compile_trial {
            verify_compile(&job, &contract, &mut output)?;
        }
        if collaboration {
            anyhow::ensure!(
                job.status == engine::Status::Completed,
                "Incarico ancora aperto"
            );
            anyhow::ensure!(
                job.gpt_turns == 2
                    && ["domanda", "qualità"].iter().all(|mode| job
                        .supervisor_calls
                        .iter()
                        .any(|call| call.mode == *mode && call.tokens.is_some())),
                "Attese una domanda e una revisione qualità con consumo rendicontato"
            );
            anyhow::ensure!(
                job.settings.workspace.join("analisi.txt").is_file(),
                "Analisi mancante"
            );
            writeln!(
                output,
                "Completato · Qwen {} token · GPT {} turni, {} token",
                job.local_tokens, job.gpt_turns, job.gpt_tokens
            )?;
        }
        if mode == "--smoke-research" {
            let report = std::fs::read_to_string(job.settings.workspace.join("ricerca.md"))?;
            anyhow::ensure!(
                job.status == engine::Status::Completed
                    && ["ricerca-piano", "ricerca-sintesi"].iter().all(|mode| job
                        .supervisor_calls
                        .iter()
                        .any(|call| call.mode == *mode && call.tokens.is_some()))
                    && report.contains("https://arxiv.org/abs/1602.03837")
                    && report.contains("https://www.ligo.caltech.edu/page/press-release-gw150914"),
                "Attese ricerca GPT rendicontata, fonti primarie e consegna Qwen"
            );
            writeln!(
                output,
                "COLLAUDO OK · ricerca GPT e consegna Qwen · GPT {} turni, {} token · Qwen {} token",
                job.gpt_turns, job.gpt_tokens, job.local_tokens
            )?;
        }
        Ok(())
    })();
    if let Err(error) = &result {
        writeln!(output, "ERRORE: {error:#}")?;
    }
    result
}

fn smoke_gpt_packet(
    root: &std::path::Path,
    out: &mut impl std::io::Write,
    send: bool,
) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    let result = provider::hidden("cargo.exe")
        .current_dir(root)
        .args(["test", "--offline"])
        .output()?;
    let error = String::from_utf8_lossy(&result.stderr);
    ensure!(
        !result.status.success() && engine::rust_compile_failed(&error),
        "Il progetto del collaudo deve fallire in compilazione"
    );
    let packet = engine::rust_advice_packet(root, &error);
    writeln!(
        out,
        "Pacchetto {} byte · solo diagnostica e riferimento al sorgente\n{packet}",
        packet.len()
    )?;
    if !send {
        return Ok(());
    }
    out.flush()?;
    ensure!(
        packet.len() == 642,
        "Il pacchetto deve coincidere con la prova da 642 byte"
    );
    let model = "gpt-6.2-sol";
    let catalog = chatgpt::models()?;
    let model = catalog
        .iter()
        .find(|candidate| candidate.model == model)
        .or_else(|| catalog.first())
        .context("Catalogo ChatGPT senza modelli")?;
    writeln!(out, "ChatGPT diretto · {} · low", model.model)?;
    out.flush()?;
    let (answer, usage) = chatgpt::Reviewer::connect()?.review(&model.model, "low", &packet)?;
    writeln!(
        out,
        "Un turno ChatGPT diretto · {usage}\nDirettiva · {answer}"
    )?;
    out.flush()?;
    smoke_qwen_repair(root, out, &answer, &error)
}

fn smoke_qwen_repair(
    root: &std::path::Path,
    out: &mut impl std::io::Write,
    directive: &str,
    diagnostic: &str,
) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use serde_json::json;
    use std::fs;
    let source = root.join("src/lib.rs");
    let contract = fs::read(root.join("tests/contract.rs"))?;
    let manifest = fs::read(root.join("Cargo.toml"))?;
    let client = provider::client()?;
    let declared = provider::catalog(provider::BASE)?
        .iter()
        .find(|model| model.id == provider::QWEN)
        .and_then(LocalModel::context_window);
    let mut context = provider::LocalContext::new(declared);
    let mut error = diagnostic.to_owned();
    let mut previous = std::collections::BTreeSet::new();
    for attempt in 1..=4 {
        let current = fs::read_to_string(&source)?;
        let request = format!(
            "Correggi src/lib.rs. Conserva gli argomenti delle API, il tipo Step, commit, rollback e Send. Usa la direttiva come suggerimento tecnico e scarta solo le parti incompatibili col contratto. Finché il compilatore fallisce, prova una modifica diversa. Rispondi con il contenuto completo di lib.rs in un unico blocco Rust.\nDirettiva GPT: {directive}\nContratto immutabile:\n{}\nSorgente corrente:\n{current}\nErrore reale:\n{error}",
            String::from_utf8_lossy(&contract)
        );
        let messages = [json!({"role":"user","content":request})];
        let (answer, tokens) = provider::generate(
            &client,
            provider::BASE,
            provider::QWEN,
            &mut context,
            &messages,
        )?;
        let candidate = answer
            .split_once("```rust")
            .and_then(|(_, rest)| rest.split_once("```"))
            .map(|(code, _)| code.trim())
            .unwrap_or_else(|| answer.trim());
        if candidate == current.trim()
            || !candidate.contains("pub async fn transact")
            || !candidate.contains("pub fn append")
            || !previous.insert(candidate.to_owned())
        {
            writeln!(
                out,
                "Qwen tentativo {attempt} · {tokens} token locali · nessuna nuova modifica valida"
            )?;
            error.push_str(
                "\nLa risposta precedente ha ripetuto il file o ha omesso parte dell’API.",
            );
            out.flush()?;
            continue;
        }
        fs::write(&source, format!("{candidate}\n"))?;
        let tests = provider::hidden("cargo.exe")
            .current_dir(root)
            .args(["test", "--offline"])
            .output()?;
        writeln!(
            out,
            "Qwen modifica {attempt} · {tokens} token locali · cargo test {}",
            tests.status
        )?;
        writeln!(
            out,
            "{}{}",
            String::from_utf8_lossy(&tests.stdout),
            String::from_utf8_lossy(&tests.stderr)
        )?;
        out.flush()?;
        if !tests.status.success() {
            error = String::from_utf8_lossy(&tests.stderr).into_owned();
            continue;
        }
        let build = provider::hidden("cargo.exe")
            .current_dir(root)
            .args(["build", "--offline"])
            .output()?;
        writeln!(
            out,
            "cargo build {}\n{}",
            build.status,
            String::from_utf8_lossy(&build.stderr)
        )?;
        ensure!(build.status.success(), "Build fallita");
        ensure!(
            contract == fs::read(root.join("tests/contract.rs"))?
                && manifest == fs::read(root.join("Cargo.toml"))?,
            "Contratto del collaudo modificato"
        );
        out.flush()?;
        let messages = [json!({"role":"user","content":format!(
            "Verifica il codice e il contratto. Cargo build è passato. Se i test qui riportati e il codice rispettano il contratto rispondi solo APPROVA. Altrimenti indica il difetto.\nCodice:\n{candidate}\nContratto:\n{}\nOutput reale cargo test:\n{}",
            String::from_utf8_lossy(&contract), String::from_utf8_lossy(&tests.stdout)
        )})];
        let (verdict, _) = provider::generate(
            &client,
            provider::BASE,
            provider::QWEN,
            &mut context,
            &messages,
        )
        .context("Verifica finale locale")?;
        writeln!(out, "Qwen verifica finale · {verdict}")?;
        ensure!(
            verdict.trim() == "APPROVA",
            "Qwen non ha approvato la correzione"
        );
        return Ok(());
    }
    anyhow::bail!("Qwen non ha risolto la compilazione nei tentativi locali")
}

fn smoke_context(out: &mut impl std::io::Write) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use serde_json::json;
    let window = provider::catalog(provider::BASE)?
        .into_iter()
        .find(|model| model.id == provider::QWEN)
        .and_then(|model| model.context_window())
        .context("Il Mac non ha dichiarato il contesto del modello del collaudo")?;
    let mut context = provider::LocalContext::new(Some(window));
    let mut messages = vec![
        json!({"role":"system","content":"Rispondi esclusivamente OK."}),
        json!({"role":"user","content":"Incarico: conferma la ricezione dell'esito più recente."}),
        json!({"role":"assistant","content":"Azione storica sintetica."}),
        json!({"role":"user","content":"x".repeat(window.saturating_mul(3))}),
        json!({"role":"assistant","content":"Verifica più recente."}),
        json!({"role":"user","content":"La verifica è riuscita. Rispondi OK."}),
    ];
    let before = context.estimate(&messages);
    let removed = context.compact(&mut messages)?;
    let after = context.estimate(&messages);
    ensure!(
        removed == 1 && messages.len() == 4 && after < 300,
        "La prova non ha ridotto il contesto come previsto"
    );
    let (answer, tokens) = provider::generate(
        &provider::client()?,
        provider::BASE,
        provider::QWEN,
        &mut context,
        &messages,
    )?;
    ensure!(
        answer
            .trim()
            .trim_end_matches('.')
            .eq_ignore_ascii_case("OK"),
        "Risposta Qwen inattesa: {answer}"
    );
    writeln!(
        out,
        "COLLAUDO CONTESTO OK · {} · {window} dichiarati · stima {before} → {after} prima dell’invio · Qwen: {} · {tokens} token riportati · 0 turni GPT",
        provider::QWEN,
        answer.trim()
    )?;
    Ok(())
}

fn verify_compile(
    job: &Job,
    contract: &[(&str, Vec<u8>)],
    out: &mut impl std::io::Write,
) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    for (file, before) in contract {
        ensure!(
            std::fs::read(job.settings.workspace.join(file))? == *before,
            "Qwen ha modificato il contratto: {file}"
        );
    }
    let history = engine::history(&job.id)?;
    let escalation = history
        .iter()
        .position(|entry| entry.starts_with("GPT · direttiva "));
    let fail = |entry: &&String| entry.contains("Exit code") && engine::rust_compile_failed(entry);
    let failures = history[..escalation.unwrap_or(history.len())]
        .iter()
        .filter(fail)
        .count();
    ensure!(
        failures > 0,
        "Nessun errore reale del compilatore nel registro"
    );
    if let Some(escalation) = escalation {
        let repairs = history[..escalation]
            .iter()
            .filter(|entry| entry.starts_with("Correzione Rust distinta "))
            .count();
        ensure!(
            failures >= 3 && repairs >= 2 && job.gpt_turns == 1,
            "Escalation anticipata o più di un turno GPT"
        );
        let downstream = &history[escalation + 1..];
        let advice = downstream
            .iter()
            .position(|entry| entry.starts_with("GPT · {"))
            .context("Direttiva non ricevuta")?;
        let resume = downstream[advice + 1..]
            .iter()
            .position(|entry| entry == "Esecutore · ripresa con direttiva GPT")
            .context("Qwen non ha ripreso")?;
        let after = &downstream[advice + resume + 2..];
        ensure!(
            after
                .iter()
                .any(|entry| entry.contains("Scritto src/lib.rs")),
            "Qwen non ha corretto il file"
        );
        ensure!(
            after.iter().any(|entry| entry.contains("Exit code")
                && entry.contains("test result: ok")
                && entry.contains("2 passed")),
            "I test non risultano passati al nuovo tentativo"
        );
        ensure!(
            after
                .iter()
                .any(|entry| entry.starts_with("Verificatore · verifica ")
                    && entry.ends_with(" · APPROVA")),
            "Esito Qwen assente"
        );
    } else {
        ensure!(job.gpt_turns == 0, "Turno GPT non tracciato");
    }
    for task in ["test", "build"] {
        let command = provider::hidden("cargo.exe")
            .current_dir(&job.settings.workspace)
            .args([task, "--offline"])
            .output()?;
        writeln!(
            out,
            "Controllo indipendente cargo {task} --offline · {}",
            command.status
        )?;
        out.write_all(&command.stdout)?;
        out.write_all(&command.stderr)?;
        ensure!(command.status.success(), "Fallito cargo {task} --offline");
    }
    writeln!(
        out,
        "COLLAUDO OK · {failures} compilazioni fallite prima della risoluzione · {} turni GPT · Qwen {} token · GPT {} token",
        job.gpt_turns, job.local_tokens, job.gpt_tokens
    )?;
    Ok(())
}

fn verify_escalation(job: &Job) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    ensure!(
        job.gpt_turns == 1 && job.status == engine::Status::Completed,
        "Attesi un turno GPT e completamento"
    );
    let history = engine::history(&job.id)?;
    let escalation = history
        .iter()
        .position(|line| line.starts_with("GPT · direttiva "))
        .context("Direttiva GPT assente")?;
    let rejected = history[..escalation]
        .iter()
        .filter(|line| {
            line.starts_with("Verificatore · verifica ") && !line.ends_with(" · APPROVA")
        })
        .count();
    ensure!(
        rejected == 3,
        "Attese tre verifiche locali respinte, trovate {rejected}"
    );
    let downstream = &history[escalation + 1..];
    let directive = downstream
        .iter()
        .position(|line| line.starts_with("GPT · {") && line.contains("RIPRESA_OK"))
        .context("La direttiva GPT non specifica la correzione attesa")?;
    let downstream = &downstream[directive + 1..];
    let resume = downstream
        .iter()
        .position(|line| line == "Esecutore · ripresa con direttiva GPT")
        .context("Ripresa Qwen assente")?;
    let downstream = &downstream[resume + 1..];
    let proof = downstream
        .iter()
        .position(|line| {
            line.contains("Exit code") && line.lines().any(|text| text.trim() == "RIPRESA_OK")
        })
        .context("La verifica del contenuto non risulta eseguita")?;
    ensure!(
        downstream[proof + 1..].iter().any(
            |line| line.starts_with("Verificatore · verifica ") && line.ends_with(" · APPROVA")
        ),
        "Approvazione finale Qwen assente"
    );
    ensure!(
        std::fs::read_to_string(job.settings.workspace.join("esito.txt"))?.trim() == "RIPRESA_OK",
        "Contenuto finale inatteso"
    );
    Ok(())
}

/// `--banco-mac <cartella> <indirizzo> [--ripetizioni N] [--contesto-lungo] [modello...]`.
/// Without models, every model of the catalog is tested.
fn bench_cli(args: Vec<String>) -> anyhow::Result<()> {
    use anyhow::Context;
    use engine::local_bench::{self, Probe};
    use std::io::Write;
    let mut args = args.into_iter();
    let folder = std::path::PathBuf::from(args.next().context("Indica la cartella dei risultati")?);
    let base = args.next().context("Indica l'indirizzo del Mac")?;
    // The release build has no console: progress and errors also go to banco.log.
    std::fs::create_dir_all(&folder)?;
    let log = std::cell::RefCell::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join("banco.log"))?,
    );
    let note = |line: &str| {
        println!("{line}");
        let _ = writeln!(log.borrow_mut(), "{line}");
    };
    let result = (|| -> anyhow::Result<()> {
        let mut repetitions = 1;
        let mut long_context = false;
        let mut models = Vec::new();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--ripetizioni" => {
                    repetitions = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .context("--ripetizioni richiede un numero da 1 a 5")?;
                }
                "--contesto-lungo" => long_context = true,
                _ => models.push(arg),
            }
        }
        if models.is_empty() {
            models = provider::catalog(&base)?
                .into_iter()
                .map(|m| m.id)
                .collect();
        }
        let config = local_bench::Config {
            base,
            models,
            probes: Probe::ALL
                .into_iter()
                .filter(|p| p.default_selected() || (long_context && *p == Probe::LongContext))
                .collect(),
            repetitions,
            folder: folder.clone(),
            record: true,
        };
        let outcome = local_bench::run(&config, &std::sync::atomic::AtomicBool::new(false), &note)?;
        for row in local_bench::rows(&outcome, false) {
            note(&format!(
                "{} · {}/{} superate",
                row.model, row.passed, row.runs
            ));
        }
        Ok(())
    })();
    if let Err(error) = &result {
        note(&format!("Errore · {error:#}"));
    }
    result
}

/// The options that change the saved team for one run of the suite or of a free task: the Mac
/// with its model and roles, the GPT model and its reasoning, and the mode.
#[derive(Default)]
struct TeamOptions {
    base: Option<String>,
    model: Option<String>,
    local_roles: Vec<String>,
    gpt: Option<String>,
    reasoning: Option<reasoning::Effort>,
    /// A run measures the team: a collaboration is chosen explicitly, not inherited from the
    /// last job of the window.
    mode: WorkMode,
    context: Option<engine::context::Mode>,
    /// The GPT tokens a run may spend, in place of the budget of the saved team; 0 is no limit.
    budget: Option<u64>,
    /// The agents may search the web and open public pages.
    web: bool,
    /// The rounds of free discussion of a meeting; 0 leaves the usual few.
    rounds: u32,
    /// What the run may do on Gitea; without `--gitea` nothing, whatever the window allows.
    gitea: Option<engine::gitea::Level>,
    /// The repositories of the run, in place of those chosen in the window.
    repos: Vec<String>,
    /// With full access, also the main branch.
    main_branch: bool,
    /// Gemini reviews the meeting from outside; without `--gemini` it does not, whatever the
    /// window says.
    gemini: bool,
    /// Its model and its program, in place of those chosen in the window.
    gemini_model: Option<String>,
    gemini_program: Option<String>,
    /// The other outside reviewers, in the same way: a free model of OpenRouter, and Luna.
    openrouter: bool,
    openrouter_model: Option<String>,
    luna: bool,
}

impl TeamOptions {
    /// Takes `arg`, with its value, when it is one of these options.
    fn take(&mut self, arg: &str, args: &mut impl Iterator<Item = String>) -> anyhow::Result<bool> {
        use anyhow::Context;
        let mut value = |what: &str| {
            args.next()
                .with_context(|| format!("{arg} richiede {what}"))
        };
        match arg {
            "--mac" => self.base = Some(value("l'indirizzo")?),
            "--modello-mac" => self.model = Some(value("il modello")?),
            "--ruoli-mac" => {
                self.local_roles = value("un elenco separato da virgole")?
                    .split(',')
                    .map(str::to_owned)
                    .collect();
            }
            "--modello-gpt" => self.gpt = Some(value("il modello")?),
            "--ragionamento-gpt" => {
                self.reasoning = Some(engine::suite::reasoning_level(&value("il livello")?)?)
            }
            "--modo" => {
                self.mode = WorkMode::parse(&value("squadra, collaborazione, gruppo o riunione")?)?
            }
            "--contesto" => {
                self.context = Some(engine::context::Mode::parse(&value(
                    "intero, selettivo oppure auto",
                )?)?)
            }
            "--budget-gpt" => self.budget = Some(budget_tokens(args.next())?),
            "--web" => self.web = true,
            "--gitea" => {
                use engine::gitea::Level;
                self.gitea = Some(match value("lettura, diario o pieno")?.trim() {
                    "lettura" => Level::Read,
                    "diario" => Level::Diary,
                    "pieno" => Level::Full,
                    other => anyhow::bail!("--gitea vuole lettura, diario o pieno, non {other}"),
                })
            }
            "--repository" => {
                self.repos = value("un elenco separato da virgole, o tutti")?
                    .split(',')
                    .map(|name| name.trim().to_owned())
                    .filter(|name| !name.is_empty())
                    .collect();
            }
            "--ramo-principale" => self.main_branch = true,
            "--gemini" => self.gemini = true,
            "--modello-gemini" => self.gemini_model = Some(value("il modello")?),
            "--programma-gemini" => self.gemini_program = Some(value("il percorso di agy.exe")?),
            "--openrouter" => self.openrouter = true,
            "--modello-openrouter" => self.openrouter_model = Some(value("il modello")?),
            "--luna" => self.luna = true,
            "--giri" => self.rounds = meeting_rounds(args.next())?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The team of the last job saved by the window, with these changes. The saved team stays as
    /// it is.
    fn settings(self) -> anyhow::Result<Settings> {
        use anyhow::Context;
        use engine::suite;
        let mut settings = engine::last_job()?.map(|job| job.settings).context(
            "Nessuna squadra salvata: apri l'app, configura i ruoli e avvia almeno un incarico",
        )?;
        settings.mode = self.mode;
        if let Some(context) = self.context {
            settings.context = context;
        }
        suite::team_on_mac(&mut settings, self.base, self.model, &self.local_roles)?;
        if let Some(gpt) = self.gpt {
            // The catalog also proves that the ChatGPT sign-in works before any task starts.
            let available: Vec<String> = chatgpt::models()?.into_iter().map(|m| m.model).collect();
            suite::team_on_gpt(&mut settings, &gpt, &available)?;
        }
        if let Some(reasoning) = self.reasoning {
            suite::gpt_reasoning(&mut settings, reasoning)?;
        }
        if let Some(budget) = self.budget {
            settings.gpt_token_budget = budget;
        }
        // A run without --web keeps the web off, whatever the last job of the window allowed.
        settings.allow_web = self.web;
        settings.meeting_rounds = self.rounds;
        settings.gitea = engine::gitea::Access::saved();
        settings.gitea.enabled = self.gitea.is_some();
        settings.gitea.level = self.gitea.unwrap_or_default();
        settings.gitea.main = self.main_branch;
        settings.gemini = engine::gemini::Guest::saved();
        settings.gemini.enabled = self.gemini;
        anyhow::ensure!(
            !(self.gemini || self.openrouter || self.luna) || self.mode == WorkMode::Meeting,
            "--gemini, --openrouter e --luna valgono per --modo riunione"
        );
        settings.openrouter = engine::openrouter::Guest::saved();
        settings.openrouter.enabled = self.openrouter;
        if let Some(model) = self.openrouter_model {
            settings.openrouter.model = model;
        }
        settings.luna = engine::outside::Luna::saved();
        settings.luna.enabled = self.luna;
        if let Some(model) = self.gemini_model {
            settings.gemini.model = model;
        }
        if let Some(program) = self.gemini_program {
            settings.gemini.program = program;
        }
        anyhow::ensure!(
            settings.gitea.enabled || (self.repos.is_empty() && !self.main_branch),
            "--repository e --ramo-principale vogliono --gitea lettura, diario o pieno"
        );
        if self.repos == ["tutti"] {
            settings.gitea.all = true;
        } else if !self.repos.is_empty() {
            anyhow::ensure!(
                self.repos.iter().all(|name| name.split('/').count() == 2),
                "--repository vuole nomi come Nervitesi/DueAgenti, separati da virgole, o tutti"
            );
            settings.gitea.all = false;
            settings.gitea.repos = self.repos;
        }
        Ok(settings)
    }
}

/// A log for the command line: the release build has no console, so every line also goes to a
/// file of the folder.
fn cli_log(
    folder: &std::path::Path,
    file: &str,
) -> anyhow::Result<impl Fn(&str) + Send + Sync + 'static> {
    use std::io::Write;
    std::fs::create_dir_all(folder)?;
    let log = std::sync::Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join(file))?,
    );
    Ok(move |line: &str| {
        println!("{line}");
        if let Ok(mut log) = log.lock() {
            let _ = writeln!(log, "{line}");
        }
    })
}

/// The text of a caught panic.
fn panic_text(panic: &Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic senza messaggio".to_owned())
}

/// The last line of a free task: how it ended and where its report is.
fn free_task_line(
    config: &engine::free_task::Config,
    outcome: &engine::free_task::Outcome,
) -> String {
    format!(
        "{} · {} · rapporto in {}",
        outcome.name,
        match (outcome.completed, config.settings.mode) {
            (true, WorkMode::Meeting) => "riunione chiusa con la decisione del moderatore",
            (true, _) => "consegnato con prove verificate",
            (false, _) => "non consegnato",
        },
        outcome.folder.join("RAPPORTO.md").display()
    )
}

/// `--incarico <cartella> "<richiesta>" [--modo squadra|collaborazione|gruppo|riunione]
/// [--mac indirizzo] [--modello-mac modello] [--ruoli-mac esecutore,…] [--modello-gpt modello]
/// [--ragionamento-gpt livello] [--budget-gpt token] [--web] [--giri numero] [--allega file]
/// [--gitea lettura|diario|pieno] [--repository a/b,…|tutti] [--ramo-principale] [--gemini]
/// [--modello-gemini modello] [--programma-gemini percorso] [--openrouter]
/// [--modello-openrouter modello] [--luna] [--finestra]`: one free task with the team of the suite, in a new subfolder of `<cartella>`.
/// `--giri` sets how many rounds a meeting may discuss, and each `--allega` copies a document into
/// the work folder. With `--web` the agents may search the web
/// and open public pages; without it the web stays off. Progress and errors also go to `incarichi.log`
/// there. With `--finestra` the task runs inside the DueAgenti window, which shows the agents'
/// chats live and stays open after the task.
fn incarico_cli(args: Vec<String>) -> anyhow::Result<()> {
    use anyhow::Context;
    use engine::free_task;
    let mut args = args.into_iter();
    let folder =
        std::path::PathBuf::from(args.next().context("Indica la cartella degli incarichi")?);
    let note = cli_log(&folder, "incarichi.log")?;
    let mut window = false;
    let prepared = (|| -> anyhow::Result<free_task::Config> {
        let prompt = args
            .next()
            .context("Indica la richiesta dell'incarico, fra virgolette")?;
        let mut team = TeamOptions::default();
        let mut attachments = Vec::new();
        while let Some(arg) = args.next() {
            if arg == "--finestra" {
                window = true;
                continue;
            }
            if arg == "--allega" {
                let file =
                    std::path::PathBuf::from(args.next().context("--allega richiede un file")?);
                anyhow::ensure!(file.is_file(), "Allegato non trovato: {}", file.display());
                attachments.push(file);
                continue;
            }
            anyhow::ensure!(team.take(&arg, &mut args)?, "Argomento sconosciuto: {arg}");
        }
        Ok(free_task::Config {
            folder: folder.clone(),
            prompt,
            settings: team.settings()?,
            resume: None,
            attachments,
        })
    })();
    let config = match prepared {
        Ok(config) => config,
        Err(error) => {
            note(&format!("Errore · {error:#}"));
            return Err(error);
        }
    };
    run_free_task(config, note, window)
}

/// The rounds after `--giri`, from 1 to 60.
fn meeting_rounds(value: Option<String>) -> anyhow::Result<u32> {
    value
        .and_then(|rounds| rounds.trim().parse().ok())
        .filter(|rounds| (1..=engine::collaboration::MOST_ROUNDS).contains(rounds))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "--giri richiede un numero da 1 a {}",
                engine::collaboration::MOST_ROUNDS
            )
        })
}

/// The GPT tokens after `--budget-gpt`, a whole number; 0 is no limit.
fn budget_tokens(value: Option<String>) -> anyhow::Result<u64> {
    use anyhow::Context;
    let tokens = value.context("--budget-gpt richiede un numero di token")?;
    tokens
        .trim()
        .parse()
        .with_context(|| format!("--budget-gpt richiede un numero intero di token, non {tokens}"))
}

/// The outside reviewers that join a meeting when it resumes.
#[derive(Default)]
struct Joining {
    gemini: bool,
    gemini_model: Option<String>,
    openrouter: bool,
    openrouter_model: Option<String>,
    luna: bool,
}

impl Joining {
    /// Takes `arg`, with its value, when it is one of these options.
    fn take(&mut self, arg: &str, args: &mut impl Iterator<Item = String>) -> anyhow::Result<bool> {
        use anyhow::Context;
        let mut model = || {
            args.next()
                .with_context(|| format!("{arg} richiede il modello"))
        };
        match arg {
            "--gemini" => self.gemini = true,
            "--modello-gemini" => self.gemini_model = Some(model()?),
            "--openrouter" => self.openrouter = true,
            "--modello-openrouter" => self.openrouter_model = Some(model()?),
            "--luna" => self.luna = true,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Adds them to the saved ones. One that was not there comes as the user set it in the window.
    fn join(self, settings: &mut Settings) -> anyhow::Result<()> {
        anyhow::ensure!(
            !(self.gemini || self.openrouter || self.luna) || settings.mode == WorkMode::Meeting,
            "--gemini, --openrouter e --luna valgono per una riunione"
        );
        if self.gemini && !settings.gemini.enabled {
            settings.gemini = engine::gemini::Guest::saved();
            settings.gemini.enabled = true;
        }
        if let Some(model) = self.gemini_model {
            settings.gemini.model = model;
        }
        if self.openrouter && !settings.openrouter.enabled {
            settings.openrouter = engine::openrouter::Guest::saved();
            settings.openrouter.enabled = true;
        }
        if let Some(model) = self.openrouter_model {
            settings.openrouter.model = model;
        }
        if self.luna && !settings.luna.enabled {
            settings.luna = engine::outside::Luna::saved();
            settings.luna.enabled = true;
        }
        Ok(())
    }
}

/// `--riprendi <cartella dell'incarico> [--budget-gpt token] [--giri numero] [--gemini]
/// [--modello-gemini modello] [--openrouter] [--modello-openrouter modello] [--luna] [--finestra]`: a free task stopped
/// halfway, such as one whose process was closed or that spent its GPT budget, goes on from its
/// saved job in its own folder. `--budget-gpt` replaces the saved budget, counted on the whole
/// task, the tokens already spent included. A meeting resumes from
/// the step where it stopped, with its chat; the outside reviewers named here join those it had.
fn riprendi_cli(args: Vec<String>) -> anyhow::Result<()> {
    use anyhow::Context;
    let mut args = args.into_iter();
    let folder = std::path::PathBuf::from(
        args.next()
            .context("Indica la cartella dell'incarico da riprendere")?,
    );
    let parent = folder
        .parent()
        .context("La cartella dell'incarico deve stare in una cartella degli incarichi")?
        .to_path_buf();
    let note = cli_log(&parent, "incarichi.log")?;
    let mut window = false;
    let mut budget = None;
    let mut rounds = None;
    let mut context_mode = None;
    let mut joining = Joining::default();
    let parsed = (|| -> anyhow::Result<()> {
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--finestra" => window = true,
                "--budget-gpt" => budget = Some(budget_tokens(args.next())?),
                "--giri" => rounds = Some(meeting_rounds(args.next())?),
                "--contesto" => {
                    context_mode = Some(engine::context::Mode::parse(
                        &args.next().context("--contesto richiede un valore")?,
                    )?)
                }
                other => anyhow::ensure!(
                    joining.take(other, &mut args)?,
                    "Argomento sconosciuto: {other}"
                ),
            }
        }
        Ok(())
    })();
    let config = match parsed
        .and_then(|()| engine::free_task::Config::resume(&folder))
        .and_then(|mut config| {
            joining.join(&mut config.settings)?;
            Ok(config)
        }) {
        Ok(mut config) => {
            if let Some(budget) = budget {
                config.settings.gpt_token_budget = budget;
                note(&format!(
                    "Ripresa con un budget GPT di {budget} token in tutto"
                ));
            }
            if let Some(rounds) = rounds {
                config.settings.meeting_rounds = rounds;
            }
            if let Some(context) = context_mode {
                config.settings.context = context;
            }
            config
        }
        Err(error) => {
            note(&format!("Errore · {error:#}"));
            return Err(error);
        }
    };
    run_free_task(config, note, window)
}

/// `--scrivi <cartella dell'incarico> "<messaggio>"`: a message of the user to the group at work
/// in another DueAgenti, or to a stopped one, which reads it when it resumes.
fn scrivi_cli(args: Vec<String>) -> anyhow::Result<()> {
    use anyhow::Context;
    let [folder, text] = args.as_slice() else {
        anyhow::bail!("Uso: --scrivi <cartella dell'incarico> \"<messaggio>\"");
    };
    let folder = std::path::Path::new(folder);
    let parent = folder
        .parent()
        .context("La cartella dell'incarico deve stare in una cartella degli incarichi")?;
    let note = cli_log(parent, "incarichi.log")?;
    let outcome = engine::free_task::write(folder, text);
    match &outcome {
        Ok(()) => note("Utente · messaggio inviato al gruppo"),
        Err(error) => note(&format!("Errore · messaggio non inviato · {error:#}")),
    }
    outcome
}

/// Runs a free task, inside the window or in this process, and notes how it ended.
fn run_free_task(
    config: engine::free_task::Config,
    note: impl Fn(&str) + Send + Sync + 'static,
    window: bool,
) -> anyhow::Result<()> {
    use engine::free_task;
    if window {
        return eframe::run_native(
            "DueAgenti",
            native_options(),
            Box::new(move |cc| {
                let mut app = App::new(&cc.egui_ctx);
                app.follow(&cc.egui_ctx, config, Arc::new(note));
                Ok(Box::new(app))
            }),
        )
        .map_err(|error| anyhow::anyhow!("Finestra non avviata: {error}"));
    }
    let result = free_task::run(
        &config,
        &std::sync::atomic::AtomicBool::new(false),
        &note,
        &|_| {},
    )
    .map(|outcome| note(&free_task_line(&config, &outcome)));
    if let Err(error) = &result {
        note(&format!("Errore · {error:#}"));
    }
    result
}

/// The main window: its title carries the version.
/// The default fonts lack arrows, mathematical signs, check marks and many other symbols that the
/// models write: Windows's own fonts fill them in, after the default ones.
fn symbol_fonts(ctx: &egui::Context) {
    let folder = std::env::var_os("WINDIR")
        .map_or_else(
            || std::path::PathBuf::from(r"C:\Windows"),
            std::path::PathBuf::from,
        )
        .join("Fonts");
    let mut fonts = egui::FontDefinitions::default();
    for file in ["segoeui.ttf", "seguisym.ttf"] {
        let Ok(bytes) = std::fs::read(folder.join(file)) else {
            continue;
        };
        fonts.font_data.insert(
            file.to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push(file.to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("DueAgenti {APP_VERSION}"))
            .with_inner_size([1360.0, 900.0])
            .with_min_inner_size([760.0, 540.0]),
        ..Default::default()
    }
}

/// `--suite <cartella> [--compiti a,b] [--ripetizioni N] [--con-ricerca] [--mac indirizzo]
/// [--modello-mac modello] [--ruoli-mac esecutore,…] [--modello-gpt modello]
/// [--ragionamento-gpt livello] [--modo squadra|collaborazione|gruppo|riunione]
/// [--budget-gpt token]`, with the
/// team of the last job saved by the window, optionally with some roles moved to the Mac. The
/// mode is Squadra unless `--modo` says otherwise.
fn suite_cli(args: Vec<String>) -> anyhow::Result<()> {
    use anyhow::Context;
    use engine::suite;
    let mut args = args.into_iter();
    let folder = std::path::PathBuf::from(args.next().context("Indica la cartella della suite")?);
    let note = cli_log(&folder, "suite.log")?;
    let result = (|| -> anyhow::Result<()> {
        let mut tasks: Vec<String> = suite::tasks()
            .iter()
            .filter(|task| task.default_selected())
            .map(|task| task.id.to_owned())
            .collect();
        let mut repetitions = 1;
        let mut team = TeamOptions::default();
        while let Some(arg) = args.next() {
            if team.take(&arg, &mut args)? {
                continue;
            }
            match arg.as_str() {
                "--compiti" => {
                    tasks = args
                        .next()
                        .context("--compiti richiede un elenco separato da virgole")?
                        .split(',')
                        .map(|id| id.trim().to_owned())
                        .collect();
                }
                "--ripetizioni" => {
                    repetitions = args
                        .next()
                        .and_then(|n| n.parse().ok())
                        .context("--ripetizioni richiede un numero da 1 a 3")?;
                }
                "--con-ricerca" => tasks.push("ricerca".into()),
                other => anyhow::bail!("Argomento sconosciuto: {other}"),
            }
        }
        for id in &tasks {
            anyhow::ensure!(
                suite::tasks().iter().any(|task| task.id == id),
                "Incarico sconosciuto: {id}. Disponibili: {}",
                suite::tasks()
                    .iter()
                    .map(|task| task.id)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let config = suite::Config {
            folder: folder.clone(),
            tasks,
            repetitions,
            settings: team.settings()?,
        };
        let run = suite::run(&config, &std::sync::atomic::AtomicBool::new(false), &note)?;
        let accepted = run.results.iter().filter(|r| r.accepted).count();
        note(&format!(
            "{} · verifica della suite superata {accepted}/{} · rapporto in {}",
            run.name,
            run.results.len(),
            folder.join(&run.name).join("SUITE.md").display()
        ));
        Ok(())
    })();
    if let Err(error) = &result {
        note(&format!("Errore · {error:#}"));
    }
    result
}

fn main() -> eframe::Result {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--simulazione")
    {
        let args = std::env::args_os()
            .skip(2)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        std::process::exit(match simulation_cli(args) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e:#}");
                1
            }
        });
    }
    for (mode, cli) in [
        (
            "--suite",
            suite_cli as fn(Vec<String>) -> anyhow::Result<()>,
        ),
        ("--incarico", incarico_cli),
        ("--riprendi", riprendi_cli),
        ("--scrivi", scrivi_cli),
        ("--telefono", phone::cli),
        ("--piazza", engine::piazza::commands::cli),
    ] {
        if std::env::args_os().nth(1).is_some_and(|arg| arg == mode) {
            let args = std::env::args_os()
                .skip(2)
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            std::process::exit(match cli(args) {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("{error:#}");
                    1
                }
            });
        }
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|mode| mode == "--banco-mac")
    {
        let args = std::env::args_os()
            .skip(2)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        std::process::exit(match bench_cli(args) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("{error:#}");
                1
            }
        });
    }
    let mut args = std::env::args_os().skip(1);
    if let (Some(mode), Some(root), Some(report)) = (args.next(), args.next(), args.next()) {
        if [
            "--smoke",
            "--smoke-prove",
            "--smoke-generale",
            "--smoke-esperimento",
            "--smoke-confronto",
            "--smoke-squadra",
            "--retry-squadra",
            "--resume-generale",
            "--smoke-lingue",
            "--smoke-collaborazione",
            "--smoke-counter",
            "--smoke-ruoli-gpt",
            "--resume-ruoli-gpt",
            "--resume-smoke",
            "--continue-smoke",
            "--smoke-research",
            "--smoke-android",
            "--continue-local",
            "--smoke-escalation",
            "--smoke-compile",
            "--smoke-compile-local",
            "--resume-compile-local",
            "--resume-compile-gpt",
            "--smoke-context",
            "--smoke-grafica",
            "--chatgpt-login",
            "--smoke-gpt-packet",
            "--preview-gpt-packet",
        ]
        .iter()
        .any(|flag| mode == *flag)
        {
            std::process::exit(
                if smoke(
                    root.into(),
                    std::path::Path::new(&report),
                    &mode,
                    args.next()
                        .and_then(|arg| arg.to_str()?.parse::<u32>().ok()),
                )
                .is_ok()
                {
                    0
                } else {
                    1
                },
            );
        }
    }
    eframe::run_native(
        "DueAgenti",
        native_options(),
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))),
    )
}

impl App {
    fn simulation_view(&mut self, ctx: &egui::Context) {
        if self.startup_repaints > 0 {
            self.startup_repaints -= 1;
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.receive();
        self.guard_close(ctx);
        egui::TopBottomPanel::top("simulation_header").show(ctx, |ui| {
            ui.heading(format!("DueAgenti {APP_VERSION} · SIMULAZIONE OFFLINE"));
            ui.label("Risposte fisse, zero modelli reali. Questo collaudo non misura la qualità di GPT o Qwen.");
        });
        self.job_actions(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.strong("Mandato della fixture (non modificabile)");
                ui.label(&self.prompt);
                ui.label(format!("Progetto isolato: {}", self.workspace));
                if let Some(job) = &self.latest {
                    ui.separator();
                    ui.label(format!("Incarico: {}", job.id));
                    ui.heading(job.status.to_string());
                    ui.label(format!(
                        "Turni fixture: {} · Token GPT reali: {}",
                        job.usage.len(),
                        job.total_gpt_tokens()
                    ));
                    for artifact in &job.artifacts {
                        if ui.link(artifact).clicked() {
                            let _ = open::that_detached(job.settings.workspace.join(artifact));
                        }
                    }
                    if let Ok(report) = engine::piazza::simulation::report(job) {
                        ui.label(format!(
                            "Fixture conclusa e rilettura verificata: {}",
                            report["fixture_passed"]
                        ));
                    }
                }
                ui.separator();
                for line in &self.log {
                    ui.label(line);
                }
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

fn simulation_cli(args: Vec<String>) -> anyhow::Result<()> {
    use engine::piazza::simulation;
    let Some(options) = simulation::parse(args)? else {
        println!("{}", simulation::HELP);
        return Ok(());
    };
    let environment = simulation::environment(&options.folder)?;
    simulation::install(environment.clone())?;
    let mut job = if let Some(id) = &options.resume {
        simulation::resume(id)?
    } else {
        simulation::prepare(&environment, options.case, options.delay_ms)?
    };
    simulation::persist(&job)?;
    if options.window {
        let selected = job.clone();
        eframe::run_native(
            "DueAgenti · SIMULAZIONE OFFLINE",
            native_options(),
            Box::new(move |cc| {
                let mut app = App::new(&cc.egui_ctx);
                app.prompt = selected.prompt.clone();
                app.workspace = selected.settings.workspace.to_string_lossy().into_owned();
                app.settings = selected.settings.clone();
                app.log = engine::history(&selected.id).unwrap_or_default();
                app.latest = Some(selected);
                Ok(Box::new(app))
            }),
        )
        .map_err(|e| anyhow::anyhow!("Finestra simulazione: {e}"))?;
        job = engine::phone::job(&job.id)?
            .ok_or_else(|| anyhow::anyhow!("Simulazione non più presente"))?;
    } else {
        engine::run(&mut job, &AtomicBool::new(false), |_, line| {
            println!("{line}")
        })?;
    }
    let report = simulation::report(&job)?;
    std::fs::write(
        options.folder.join("esito-simulazione.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("{report}");
    std::fs::write(
        options.folder.join(format!("esito-{}.json", job.id)),
        serde_json::to_vec_pretty(&report)?,
    )?;
    if !options.window {
        anyhow::ensure!(
            report["fixture_passed"] == true,
            "Fixture non conclusa: vedi esito-simulazione.json"
        );
    }
    Ok(())
}

#[cfg(test)]
mod app_layout_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn context_cli_choices_are_explicit_and_invalid_values_are_rejected() {
        let mut team = super::TeamOptions::default();
        assert!(
            team.take("--contesto", &mut vec!["selettivo".to_owned()].into_iter())
                .unwrap()
        );
        assert_eq!(team.context, Some(crate::engine::context::Mode::Selective));
        assert!(team.take("--contesto", &mut std::iter::empty()).is_err());
        assert!(
            team.take("--contesto", &mut vec!["casuale".to_owned()].into_iter())
                .is_err()
        );
    }

    use super::*;

    #[test]
    fn a_run_takes_its_gpt_budget_as_a_number_of_tokens() {
        let mut team = TeamOptions::default();
        let mut args = ["50000".to_owned()].into_iter();
        assert!(team.take("--budget-gpt", &mut args).unwrap());
        assert_eq!(team.budget, Some(50_000));
        let mut wrong = ["molti".to_owned()].into_iter();
        let error = team.take("--budget-gpt", &mut wrong).unwrap_err();
        assert!(
            error.to_string().contains("numero intero di token"),
            "{error}"
        );
        assert!(team.take("--budget-gpt", &mut std::iter::empty()).is_err());
        assert!(!team.take("--budget", &mut std::iter::empty()).unwrap());
        let mut level = ["pieno".to_owned()].into_iter();
        assert!(team.take("--gitea", &mut level).unwrap());
        assert_eq!(team.gitea, Some(engine::gitea::Level::Full));
        let mut wrong = ["tutto".to_owned()].into_iter();
        assert!(team.take("--gitea", &mut wrong).is_err());
    }

    fn saved_task(mode: &str) -> engine::free_task::Config {
        let settings = serde_json::from_value(serde_json::json!({
            "roles": null, "workspace": "", "base": "http://127.0.0.1:1/v1", "qwen": "fixture",
            "gpt": "", "effort": "", "max_reviews": 1, "allow_process": false,
            "allow_web": false, "mode": mode
        }))
        .unwrap();
        engine::free_task::Config {
            folder: PathBuf::from("incarichi"),
            prompt: "Che cosa proviamo?".into(),
            settings,
            resume: Some(PathBuf::from("incarichi/incarico-uno")),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn a_reviewer_joins_a_resumed_meeting_and_the_others_stay() {
        engine::test_storage();
        let mut settings = saved_task("meeting").settings;
        settings.gemini.enabled = true;
        settings.gemini.model = "modello della riunione".into();
        let mut joining = Joining::default();
        let mut args = ["nvidia/prova:free".to_owned()].into_iter();
        assert!(
            joining
                .take("--openrouter", &mut std::iter::empty())
                .unwrap()
        );
        assert!(joining.take("--modello-openrouter", &mut args).unwrap());
        assert!(joining.take("--gemini", &mut std::iter::empty()).unwrap());
        assert!(!joining.take("--web", &mut std::iter::empty()).unwrap());
        joining.join(&mut settings).unwrap();
        assert!(settings.gemini.enabled && settings.gemini.model == "modello della riunione");
        assert!(settings.openrouter.enabled && settings.openrouter.model == "nvidia/prova:free");
        assert!(!settings.luna.enabled);
        let luna = Joining {
            luna: true,
            ..Default::default()
        };
        assert!(luna.join(&mut saved_task("group").settings).is_err());
    }

    #[test]
    fn the_window_resumes_the_task_of_the_command_line_until_it_is_complete() {
        let mut config = saved_task("meeting");
        let outcome = |completed| engine::free_task::Outcome {
            name: "incarico-due".into(),
            folder: PathBuf::from("incarichi/incarico-due"),
            completed,
        };
        let paused = OutsideTask::after(&config, Some(&outcome(false)));
        assert_eq!(
            paused.to_resume(),
            Some(&PathBuf::from("incarichi/incarico-due"))
        );
        assert_eq!(
            OutsideTask::after(&config, Some(&outcome(true))).to_resume(),
            None
        );
        // A run that failed before it began leaves the saved task to resume.
        assert_eq!(
            OutsideTask::after(&config, None).to_resume(),
            config.resume.as_ref()
        );
        config.resume = None;
        assert_eq!(OutsideTask::after(&config, None).to_resume(), None);
    }
}
