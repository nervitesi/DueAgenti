//! Piazza presentation. Database I/O is performed by workers, never by the render callback.
use crate::{
    chatgpt::GptModel,
    engine::{self, Job, Route, Settings},
    reasoning::Effort,
};
use eframe::egui::{self, Color32, RichText};
use engine::piazza::{
    self, Config, Priority, Purpose,
    events::{Author, Event},
    inbox::{self, Input, Mode},
    voices::{Materials, VoiceId},
};
use std::{
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

mod choices;
mod handoff;

/// A read-only summary. Availability and consent are checked separately in the Piazza panel.
pub fn summary(ui: &mut egui::Ui, settings: &Settings, job: Option<&Job>) {
    ui.heading("Voci della Piazza");
    let Some(config) = settings.piazza.as_ref() else {
        ui.label("Apri Piazza per scegliere le voci.");
        return;
    };
    for profile in config.profiles.values().filter(|p| p.enabled) {
        egui::Frame::new()
            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(53, 82, 121)))
            .corner_radius(6)
            .inner_margin(7)
            .show(ui, |ui| {
                ui.strong(profile.id.label());
                ui.label(profile.model(settings));
                ui.small(if profile.route == Route::Local {
                    "Ragionamento massimo locale"
                } else {
                    profile.effort.label()
                });
                if !profile.fallbacks.is_empty() {
                    ui.small(format!(
                        "{} sostituti elencati · stessi limiti",
                        profile.fallbacks.len()
                    ));
                }
                if let Some(call) = job.and_then(|j| {
                    j.usage
                        .iter()
                        .rev()
                        .find(|c| c.voice_id == Some(profile.id))
                }) {
                    ui.small(format!(
                        "Ultima richiesta: {} · {}",
                        call.model, call.status
                    ));
                }
            });
        ui.add_space(5.);
    }
    ui.small("Modelli configurati; la disponibilità viene verificata prima dell’invio. Modifica voci, permessi e limiti in Apri Piazza.");
}

enum Reply {
    Loaded(String, Vec<Event>, usize, u64),
    Detail(String, u64, Option<Box<Event>>),
    Sent(String),
    Failed(String),
    Scope(String, Result<String, String>),
    Analysis(Box<Job>, bool),
    AnalysisLoaded(Option<Box<Job>>),
    AnalysisApplied(Box<Job>),
    AnalysisFailed(String),
    Recovered(Box<Job>),
    Converted(String, String, Result<Box<Job>, String>),
    Approved(VoiceId, String, piazza::voices::Profile),
}
pub struct Project<'a> {
    pub prompt: &'a str,
    pub workspace: &'a Path,
}
pub struct PiazzaUi {
    pub open: bool,
    config: bool,
    for_current: bool,
    job: String,
    events: Vec<Event>,
    selected: Option<u64>,
    selected_event: Option<Event>,
    page_window: piazza::events::Window,
    page_generation: u64,
    loaded_thread: String,
    thread: String,
    input: String,
    import_text: String,
    mode: Mode,
    recipients: std::collections::BTreeSet<VoiceId>,
    pending: usize,
    note: String,
    busy: bool,
    analysis: Option<Box<Job>>,
    analysis_running: bool,
    analysis_loaded: bool,
    applied_job: Option<Job>,
    converted: Option<Job>,
    conversion_draft: Option<handoff::Draft>,
    conversion_pending: Option<String>,
    conversion_running: bool,
    recovery_reason: String,
    recovery_ack: bool,
    scopes: std::collections::BTreeMap<String, Option<Result<String, String>>>,
    last_wake: Option<(String, usize)>,
    stamp: Option<(String, u64)>,
    refreshed: Option<Instant>,
    tx: mpsc::Sender<Reply>,
    rx: mpsc::Receiver<Reply>,
}
impl Default for PiazzaUi {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            open: false,
            config: true,
            for_current: false,
            job: String::new(),
            events: vec![],
            selected: None,
            selected_event: None,
            page_window: Default::default(),
            page_generation: 0,
            loaded_thread: String::new(),
            thread: String::new(),
            input: String::new(),
            import_text: String::new(),
            mode: Mode::Question,
            recipients: Default::default(),
            pending: 0,
            note: String::new(),
            busy: false,
            analysis: None,
            analysis_running: false,
            analysis_loaded: false,
            applied_job: None,
            converted: None,
            conversion_draft: None,
            conversion_pending: None,
            conversion_running: false,
            recovery_reason: String::new(),
            recovery_ack: false,
            scopes: Default::default(),
            last_wake: None,
            stamp: None,
            refreshed: None,
            tx,
            rx,
        }
    }
}

impl PiazzaUi {
    fn scope(&mut self, ctx: &egui::Context, prompt: &str, workspace: &Path) -> Option<String> {
        let bytes = serde_json::to_vec(&(prompt, workspace)).ok()?;
        let key = format!("{:?}", ring::digest::digest(&ring::digest::SHA256, &bytes));
        if let Some(result) = self.scopes.get(&key) {
            return result.as_ref().and_then(|r| r.as_ref().ok()).cloned();
        }
        if self.scopes.len() >= 64 {
            self.scopes.pop_first();
        }
        self.scopes.insert(key.clone(), None);
        let (prompt, path, tx, ctx) = (
            prompt.to_owned(),
            workspace.to_path_buf(),
            self.tx.clone(),
            ctx.clone(),
        );
        std::thread::spawn(move || {
            let result = engine::team::scope(&prompt, &path, None).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Reply::Scope(key, result));
            ctx.request_repaint();
        });
        None
    }
    pub fn ready(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        prompt: &str,
        workspace: &Path,
        catalog: &[GptModel],
    ) -> bool {
        if self.analysis_running {
            return false;
        }
        let Some(scope) = self.scope(ctx, prompt, workspace) else {
            return false;
        };
        let mut snapshot = settings.clone();
        snapshot.workspace = workspace.into();
        snapshot.piazza.as_ref().is_some_and(|c| {
            c.validate(&snapshot).is_ok()
                && c.profiles.values().filter(|p| p.enabled).all(|p| {
                    p.accepted_scope == scope
                        && (0..=p.fallbacks.len()).any(|i| {
                            p.choice(&snapshot, i).is_ok_and(|c| {
                                c.route == Route::Local
                                    || catalog.iter().any(|m| m.model == c.model)
                            })
                        })
                })
        })
    }

    pub fn analysis_busy(&self) -> bool {
        self.analysis_running || self.conversion_running
    }
    pub fn take_applied(&mut self) -> Option<Job> {
        self.applied_job.take()
    }
    pub fn show_room(&mut self) {
        self.open = true;
        self.config = false;
    }
    pub fn launcher(&mut self, ui: &mut egui::Ui) {
        if ui.button("Apri Piazza · voci e conversazione").clicked() {
            self.open = true;
        }
    }
    fn refresh(&mut self, ctx: &egui::Context, job: &Job) {
        if self.busy {
            return;
        }
        self.busy = true;
        let id = job.id.clone();
        let (position, generation, thread) =
            (self.page_window, self.page_generation, self.thread.clone());
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<_> {
                let rows = piazza::events::window(
                    &id,
                    position,
                    (!thread.is_empty()).then_some(thread.as_str()),
                    50,
                )?;
                Ok((rows, inbox::pending(&id)?))
            })();
            let reply = match result {
                Ok((rows, pending)) => Reply::Loaded(id, rows, pending, generation),
                Err(e) => Reply::Failed(format!("{e:#}")),
            };
            let _ = tx.send(reply);
            ctx.request_repaint();
        });
        self.refreshed = Some(Instant::now());
    }
    /// True means a saved user message should wake the same paused job.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
        project: Project<'_>,
        catalog: &[GptModel],
        job: Option<&Job>,
        active: bool,
    ) -> bool {
        let Project { prompt, workspace } = project;
        let mut wake = false;
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::Loaded(id, rows, pending, generation) => {
                    self.busy = false;
                    if id == self.job && generation == self.page_generation {
                        if !rows.is_empty() || self.page_window == piazza::events::Window::Tail {
                            self.events = rows;
                            if self.page_window != piazza::events::Window::Tail
                                && let Some(last) = self.events.last()
                            {
                                self.page_window =
                                    piazza::events::Window::Before(last.seq.saturating_add(1));
                            }
                        } else {
                            self.note = "Nessun altro messaggio in questa direzione".into();
                        }
                        self.pending = pending;
                        if pending == 0 {
                            self.last_wake = None;
                        } else if !active
                            && job.is_some_and(|j| {
                                j.id == id
                                    && j.settings.mode == engine::WorkMode::Piazza
                                    && j.status != engine::Status::Completed
                                    && j.piazza.as_ref().is_some_and(|s| s.waiting)
                            })
                            && self.last_wake.as_ref() != Some(&(id.clone(), pending))
                        {
                            self.last_wake = Some((id, pending));
                            wake = true;
                        }
                    }
                }
                Reply::Detail(id, seq, event) => {
                    if id == self.job && self.selected == Some(seq) {
                        self.selected_event = event.map(|e| *e);
                    }
                }
                Reply::Sent(id) => {
                    self.busy = false;
                    self.note = "Messaggio accodato al coordinatore".into();
                    self.stamp = None;
                    if self.job == id {
                        self.input.clear();
                        wake = !active
                            && job.is_some_and(|j| {
                                j.id == id
                                    && j.settings.mode == engine::WorkMode::Piazza
                                    && j.status != engine::Status::Completed
                            });
                    }
                }
                Reply::Failed(error) => {
                    self.busy = false;
                    self.note = error;
                }
                Reply::Analysis(job, running) => {
                    self.analysis = Some(job);
                    self.analysis_running = running;
                    self.analysis_loaded = true;
                }
                Reply::AnalysisLoaded(job) => {
                    if self.analysis.is_none() {
                        self.analysis = job;
                    }
                }
                Reply::AnalysisApplied(job) => {
                    self.analysis_running = false;
                    settings.piazza = job.settings.piazza.clone();
                    self.applied_job = Some((*job).clone());
                    self.analysis = Some(job);
                    self.scopes.clear();
                    self.note="Proposta applicata, nessun lavoro avviato. Approva ogni voce e premi Avvia incarico.".into();
                }
                Reply::Converted(key, previous, result) => {
                    if self.conversion_pending.as_ref() == Some(&key) {
                        self.conversion_running = false;
                        self.conversion_pending = None;
                        if handoff::guard(settings, prompt, workspace).ok().as_deref()
                            != Some(&previous)
                        {
                            self.note="Configurazione o mandato cambiati: preparazione conservata ma non applicata. Nessun lavoro avviato.".into();
                        } else {
                            match result {
                                Ok(job) => {
                                    *settings = job.settings.clone();
                                    self.converted = Some(*job);
                                    self.conversion_draft = None;
                                    self.for_current = false;
                                    self.config = true;
                                    self.scopes.clear();
                                    self.note="Incarico preparato, nessun lavoro avviato. Controlla criteri e permessi, approva ogni voce e premi Avvia incarico.".into();
                                }
                                Err(error) => self.note = error,
                            }
                        }
                    } else if self.conversion_pending.is_none() {
                        self.conversion_running = false;
                    }
                }
                Reply::Recovered(job) => {
                    self.busy = false;
                    self.applied_job = Some(*job);
                    self.stamp = None;
                    self.recovery_ack = false;
                    self.recovery_reason.clear();
                    self.note="Richiesta archiviata senza reinvio. Nessun turno avviato; consumo ignoto conservato.".into();
                }
                Reply::AnalysisFailed(error) => {
                    self.analysis_running = false;
                    self.note = error;
                }
                Reply::Scope(key, result) => {
                    if self.scopes.contains_key(&key) {
                        self.scopes.insert(key, Some(result));
                    }
                }
                Reply::Approved(id, previous, profile) => {
                    self.busy = false;
                    if let Some(current) = settings
                        .piazza
                        .as_mut()
                        .and_then(|c| c.profiles.get_mut(&id))
                    {
                        if serde_json::to_string(current).ok().as_deref() == Some(&previous) {
                            *current = profile;
                            self.scopes.clear();
                            self.note = format!(
                                "{}: configurazione accettata, nessun lavoro avviato",
                                id.label()
                            );
                        } else {
                            self.note="Configurazione cambiata: approvazione scartata, ricontrolla la voce".into();
                        }
                    }
                }
            }
        }
        let job = job.filter(|j| j.settings.mode == engine::WorkMode::Piazza);
        if let Some(job) = job {
            if self.job != job.id {
                self.job = job.id.clone();
                self.events.clear();
                self.selected = None;
                self.selected_event = None;
                self.page_window = piazza::events::Window::Tail;
                self.page_generation = self.page_generation.wrapping_add(1);
                self.loaded_thread.clear();
                self.thread.clear();
                self.stamp = None;
            }
            if self.loaded_thread != self.thread {
                self.loaded_thread = self.thread.clone();
                self.navigate(piazza::events::Window::Tail);
            }
            let stamp = (job.id.clone(), job.piazza.as_ref().map_or(0, |s| s.seq));
            if self.stamp.as_ref() != Some(&stamp)
                || self
                    .refreshed
                    .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
            {
                self.refresh(ctx, job);
                self.stamp = Some(stamp);
            }
        }
        if !self.open {
            if job.is_some() {
                ctx.request_repaint_after(Duration::from_secs(2));
            }
            return wake;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        self.conversion(ctx, settings, Project { prompt, workspace }, active);
        let mut open = self.open;
        egui::Window::new("Piazza · idee, obiezioni e prove").open(&mut open).default_size([1100.0,760.0])
            .min_width(420.0).show(ctx,|ui|{
                ui.horizontal_wrapped(|ui|{
                    ui.selectable_value(&mut self.config,true,"Per il prossimo incarico · voci");
                    ui.selectable_value(&mut self.config,false,"In uso ora · stanza");
                    if self.busy {ui.spinner();}
                });ui.separator();
                if self.config {
                    if job.is_some(){ui.checkbox(&mut self.for_current,"Configura per il mandato dell’incarico visibile");}
                    egui::ScrollArea::vertical().id_salt("piazza-config").max_height(ui.available_height()-25.0).show(ui,|ui|{
                        let (mandate,path)=if self.for_current {job.map(|j|(piazza::mandate(j),j.settings.workspace.as_path())).unwrap_or((prompt,workspace))}else{(prompt,workspace)};
                        self.configuration(ui,settings,mandate,path,catalog,active);
                    });
                } else if let Some(job)=job {
                    ui.label(format!("Incarico {} · {} · {} token GPT misurati",job.id,job.status.label(),job.total_gpt_tokens()));
                    if let Some(state)=&job.piazza {ui.label(&state.summary);
                        if let Some(record)=&state.handoff {
                            ui.collapsing("Origine e criteri iniziali dell’incarico",|ui| {
                                ui.label(format!("Discussione {} · {} · SHA-256 {}",record.source.job_id,record.source.event_id,record.source.payload_sha256));
                                for (i,c) in record.criteria.iter().enumerate(){ui.label(format!("C{} · {c}",i+1));}
                            });
                        }
                    }
                    self.recovery_controls(ui,job,active);
                    ui.small("Le menzioni assegnano attenzione. Tutta la stanza può leggere i messaggi: non sono privati.");
                    let height=(ui.available_height()-205.0).max(120.0);
                    if ui.available_width()>=850.0 {
                        ui.columns(3,|cols|{
                            egui::ScrollArea::vertical().id_salt("piazza-threads").max_height(height).show(&mut cols[0],|ui|self.threads(ui,job));
                            egui::ScrollArea::vertical().id_salt("piazza-stream").max_height(height).show(&mut cols[1],|ui|self.stream(ui));
                            egui::ScrollArea::vertical().id_salt("piazza-detail").max_height(height).show(&mut cols[2],|ui|self.detail(ui,job,active));
                        });
                    } else {
                        egui::ScrollArea::vertical().id_salt("piazza-narrow").max_height(height).show(ui,|ui|{
                            ui.collapsing("Argomenti e voci",|ui|self.threads(ui,job));self.stream(ui);
                            ui.collapsing("Dettaglio selezionato",|ui|self.detail(ui,job,active));
                        });
                    }
                    ui.separator();self.composer(ui,ctx,job);
                } else {ui.label("Avvia un incarico in modo Piazza per aprire la stanza.");}
                if !self.note.is_empty(){ui.label(&self.note);}
            });
        self.open = open;
        wake
    }
    fn configuration(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        prompt: &str,
        workspace: &Path,
        catalog: &[GptModel],
        active: bool,
    ) {
        ui.heading("Una squadra minima, configurabile voce per voce");
        ui.label("L’accettazione salva modello, livello, strumenti, limiti, mandato e cartella. Non avvia il lavoro.");
        ui.label(format!("Progetto: {}", workspace.display()));
        let scope = self.scope(ui.ctx(), prompt, workspace);
        let mut snapshot = settings.clone();
        snapshot.workspace = workspace.into();
        let mut config = settings
            .piazza
            .take()
            .unwrap_or_else(|| Config::manual(&snapshot));
        ui.add_enabled_ui(!active && !self.analysis_running,|ui|{
            ui.horizontal_wrapped(|ui|{
                ui.selectable_value(&mut config.purpose,Purpose::Discussion,"Discussione libera");
                ui.selectable_value(&mut config.purpose,Purpose::Delivery,"Incarico con consegna");
            });
            ui.horizontal_wrapped(|ui|{
                ui.label("Priorità");
                for (value,label) in [(Priority::Savings,"Risparmio"),(Priority::Balanced,"Equilibrio"),(Priority::Quality,"Qualità")] {
                    ui.selectable_value(&mut config.priority,value,label);
                }
                ui.label("Richieste massime");ui.add(egui::DragValue::new(&mut config.max_cycles).range(1..=1000));
                config.max_deep_calls=config.max_deep_calls.min(config.max_cycles);
                ui.label("Di cui profonde");ui.add(egui::DragValue::new(&mut config.max_deep_calls).range(0..=config.max_cycles));
            });
            ui.small("Analista facoltativo: scegli e approva il profilo Orchestratore qui sotto, poi richiedi una singola analisi. Le altre voci non devono essere già approvate.");
            ui.collapsing("Importa un profilo JSON come proposta",|ui|{
                ui.add(egui::TextEdit::multiline(&mut self.import_text).desired_rows(3).desired_width(f32::INFINITY));
                if ui.button("Importa · richiede nuove approvazioni").clicked(){
                    match Config::imported(&self.import_text) {Ok(proposal)=>{config=proposal;self.note="Proposta importata, consensi azzerati. Nessun lavoro avviato.".into();},Err(e)=>self.note=format!("{e:#}")}
                }
            });
            snapshot.piazza=Some(config.clone());
            egui::CollapsingHeader::new("Analisi facoltativa · proposta di squadra").default_open(true).show(ui,|ui|{
                self.analyst(ui,&snapshot,Project{prompt,workspace},catalog,active);
            });
            let discussion=config.discussion();
            for id in VoiceId::ALL {
                let p=config.profiles.entry(id).or_insert_with(||piazza::voices::Profile::new(id,&snapshot.gpt));
                egui::Frame::group(ui.style()).show(ui,|ui|{
                    ui.push_id(id.key(),|ui|{
                        ui.horizontal_wrapped(|ui|{
                            ui.checkbox(&mut p.enabled,id.label());ui.small(format!("ID: {} · ruolo: {}",id.key(),id.role().label()));
                        });
                        ui.add_enabled_ui(p.enabled,|ui|{
                            egui::ComboBox::from_id_salt("model").width(300.0).selected_text(format!("{} · {}",if p.route==Route::Local {"Mac"}else{"ChatGPT"},p.model(&snapshot))).show_ui(ui,|ui|{
                                ui.selectable_value(&mut p.route,Route::Subscription,"ChatGPT · predefinito");
                                for m in catalog {ui.selectable_value(&mut p.route,Route::Model(m.model.clone()),&m.display_name);}
                                ui.selectable_value(&mut p.route,Route::Local,"Mac · modello locale configurato");
                            });
                            if p.route==Route::Local {
                                ui.add(egui::TextEdit::singleline(&mut p.local_model).hint_text("ID locale per questa voce · vuoto usa il modello generale"));
                                ui.small(format!("Ragionamento massimo · {} · {}",p.model(&snapshot),snapshot.base));
                                if crate::provider::disabled_base(&snapshot.base){ui.colored_label(Color32::YELLOW,"Indirizzo locale disabilitato. Nessun discovery automatico.");}
                            } else {
                                let model=p.model(&snapshot).to_owned();
                                egui::ComboBox::from_id_salt("reasoning").selected_text(p.effort.label()).show_ui(ui,|ui|{
                                    for level in Effort::ALL {ui.add_enabled_ui(level.supported(&model),|ui|{ui.selectable_value(&mut p.effort,level,level.label());});}
                                });
                            }
                            ui.horizontal_wrapped(|ui|{
                                ui.checkbox(&mut p.tools.read,"Lettura");ui.checkbox(&mut p.tools.write,"Scrittura");
                                ui.checkbox(&mut p.tools.process,"Processi");ui.checkbox(&mut p.tools.web,"Internet");
                            });
                            if discussion {ui.small("Discussione: scrittura, processi, grafica e prove operative restano esclusi.");}
                            ui.small("Restano validi anche i permessi generali del progetto.");
                            ui.horizontal_wrapped(|ui|{
                                ui.label("Chiamate");ui.add(egui::DragValue::new(&mut p.max_calls).range(1..=1000));
                                ui.label("Token · 0 = limite generale");ui.add(egui::DragValue::new(&mut p.max_tokens).range(0..=100_000_000u64));
                                ui.label("Priorità");ui.add(egui::DragValue::new(&mut p.priority).range(0..=100));
                            });
                            egui::ComboBox::from_id_salt("materials").selected_text(match p.materials {Materials::Assigned=>"Materiali: assegnati",Materials::Thread=>"Materiali: argomento",Materials::Room=>"Materiali: stanza"}).show_ui(ui,|ui|{
                                ui.selectable_value(&mut p.materials,Materials::Assigned,"Assegnati");
                                ui.selectable_value(&mut p.materials,Materials::Thread,"Argomento");
                                ui.selectable_value(&mut p.materials,Materials::Room,"Stanza");
                            });
                            ui.add(egui::TextEdit::multiline(&mut p.reason).desired_rows(2).desired_width(f32::INFINITY).hint_text("Motivo della scelta e verifica attesa"));

                            Self::substitutes(ui,p,&snapshot,catalog);
                            let accepted=p.approved(&snapshot,discussion) && scope.as_ref().is_some_and(|s|s==&p.accepted_scope);
                            ui.horizontal(|ui|{
                                ui.label(RichText::new(if accepted {"Approvato per questo mandato"}else{"Da approvare"}).color(if accepted {Color32::LIGHT_GREEN}else{Color32::YELLOW}));
                                if ui.add_enabled(!self.busy,egui::Button::new(if p.fallbacks.is_empty(){"Accetta questa voce"}else{"Accetta voce e sostituti elencati"})).clicked() {
                                    let previous=serde_json::to_string(p).unwrap_or_default();
                                    let(mut profile,snapshot,prompt,tx,ctx)=(p.clone(),snapshot.clone(),prompt.to_owned(),self.tx.clone(),ui.ctx().clone());
                                    self.busy=true;
                                    std::thread::spawn(move||{
                                        let reply=match profile.accept_for(&snapshot,&prompt,discussion) {
                                            Ok(())=>Reply::Approved(id,previous,profile),Err(e)=>Reply::Failed(format!("{e:#}"))};
                                        let _=tx.send(reply);ctx.request_repaint();
                                    });
                                }
                            });
                        });
                    });
                });ui.add_space(6.0);
            }
        });
        settings.piazza = Some(config);
    }
    fn analyst(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        project: Project<'_>,
        catalog: &[GptModel],
        active: bool,
    ) {
        let Project { prompt, workspace } = project;
        if !self.analysis_loaded {
            self.analysis_loaded = true;
            let (tx, ctx) = (self.tx.clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                let reply = match piazza::analysis::latest() {
                    Ok(job) => Reply::AnalysisLoaded(job.map(Box::new)),
                    Err(e) => Reply::AnalysisFailed(format!("{e:#}")),
                };
                let _ = tx.send(reply);
                ctx.request_repaint();
            });
        }
        ui.separator();
        ui.heading("Analista iniziale · facoltativo");
        ui.small("Una richiesta GPT visibile. Nessuna esecuzione del progetto. Il consumo resta incluso nell’incarico successivo; la quota residua del piano non è deducibile dai token.");
        let scope = self.scope(ui.ctx(), prompt, workspace);
        let ready = settings
            .piazza
            .as_ref()
            .and_then(|c| c.profiles.get(&VoiceId::Orchestrator).map(|p| (c, p)))
            .is_some_and(|(c, p)| {
                p.enabled
                    && p.route != Route::Local
                    && p.approved(settings, c.discussion())
                    && scope.as_deref() == Some(&p.accepted_scope)
                    && catalog.iter().any(|m| m.model == p.model(settings))
            });
        if ui
            .add_enabled(
                !active && !self.analysis_running && ready,
                egui::Button::new("Nuova analisi · 1 richiesta GPT"),
            )
            .clicked()
        {
            self.analysis_running = true;
            let (settings, prompt, tx, ctx) = (
                settings.clone(),
                prompt.to_owned(),
                self.tx.clone(),
                ui.ctx().clone(),
            );
            let catalog:Vec<GptModel>=catalog.iter().map(|m|serde_json::from_value(serde_json::json!({"slug":m.model,"display_name":m.display_name,"context_window":m.context_window})).unwrap()).collect();
            std::thread::spawn(move || {
                match piazza::analysis::prepare(prompt, settings, &catalog) {
                    Ok(mut job) => {
                        let _ = tx.send(Reply::Analysis(Box::new(job.clone()), true));
                        ctx.request_repaint();
                        let _ = piazza::analysis::analyze(&mut job);
                        let _ = tx.send(Reply::Analysis(Box::new(job), false));
                    }
                    Err(e) => {
                        let _ = tx.send(Reply::AnalysisFailed(format!("{e:#}")));
                    }
                }
                ctx.request_repaint();
            });
        }
        if self.analysis_running {
            ui.spinner();
            ui.label("Analisi in corso: nessun incarico avviato.");
        }
        if let Some(job) = self.analysis.as_ref() {
            ui.label(format!(
                "Analisi {} · {} token GPT misurati · {} richieste registrate",
                job.id,
                job.total_gpt_tokens(),
                job.usage.len()
            ));
            if let Ok(rec) = piazza::analysis::record(job) {
                if !rec.error.is_empty() {
                    ui.colored_label(Color32::YELLOW, &rec.error);
                }
                if job.usage.iter().any(|c| c.total.is_none()) {
                    ui.colored_label(
                        Color32::YELLOW,
                        "Consumo non comunicato: esito incerto, nessun reinvio automatico.",
                    );
                }
                if let Some(text) = &rec.proposal
                    && let Ok(proposal) = Config::imported(text)
                {
                    ui.label(format!("Proposta: massimo {} richieste, {} profonde · applicazione separata dall’avvio",proposal.max_cycles,proposal.max_deep_calls));
                    for p in proposal.profiles.values().filter(|p| p.enabled) {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.label(format!(
                                "{} · {} · {}",
                                p.id.label(),
                                p.model(&job.settings),
                                p.effort.label()
                            ));
                            ui.label(&p.reason);
                        });
                    }
                    let matches = scope.as_deref() == Some(&rec.scope);
                    if !matches {
                        ui.colored_label(
                            Color32::YELLOW,
                            "Proposta per un altro mandato o progetto: non applicabile.",
                        );
                    }
                    if ui
                        .add_enabled(
                            !active && !self.analysis_running && matches && !rec.applied,
                            egui::Button::new("Applica proposta · non avvia"),
                        )
                        .clicked()
                    {
                        let (mut job, prompt, workspace, tx, ctx) = (
                            (**job).clone(),
                            prompt.to_owned(),
                            workspace.to_path_buf(),
                            self.tx.clone(),
                            ui.ctx().clone(),
                        );
                        self.analysis_running = true;
                        std::thread::spawn(move || {
                            let reply = match piazza::analysis::apply(&mut job, &prompt, &workspace)
                            {
                                Ok(()) => Reply::AnalysisApplied(Box::new(job)),
                                Err(e) => Reply::AnalysisFailed(format!("{e:#}")),
                            };
                            let _ = tx.send(reply);
                            ctx.request_repaint();
                        });
                    }
                }
            }
        }
    }
    fn recovery_controls(&mut self, ui: &mut egui::Ui, job: &Job, active: bool) {
        use piazza::{IntentStatus, Request};
        let unknown = job
            .usage
            .iter()
            .filter(|c| c.provider == "ChatGPT" && c.total.is_none())
            .count();
        if unknown > 0 {
            ui.small(format!("{unknown} richieste GPT con consumo ignoto · i token misurati sono un totale parziale"));
            match piazza::reconcile::reservation(job) {
                Ok(tokens) => {
                    ui.small(format!("Riserva prudenziale di budget: {tokens} token stimati, non consumo misurato e non quota del piano."));
                }
                Err(e) => {
                    ui.small(format!("Nessuna riserva verificabile: {e}"));
                }
            }
        }
        let Some(state) = &job.piazza else {
            return;
        };
        for intent in state
            .intents
            .values()
            .filter(|i| matches!(i.status, IntentStatus::InFlight | IntentStatus::Uncertain))
        {
            egui::CollapsingHeader::new(format!("Richiesta {} · esito incerto",intent.id)).id_salt(&intent.id).default_open(true).show(ui,|ui|{
                ui.label(intent.error.as_deref().unwrap_or("La richiesta era in corso all’interruzione."));
                if matches!(intent.request,Request::Model{..}) {
                    ui.small("Puoi archiviare questa richiesta senza reinviarla e senza inventare la risposta. Il costo ignoto resta nel registro; prima di altri turni si applica una riserva nei budget finiti. Per nuovi tentativi usa una nuova richiesta esplicita.");
                    ui.add(egui::TextEdit::singleline(&mut self.recovery_reason).hint_text("Motivo della scelta"));
                    ui.checkbox(&mut self.recovery_ack,"Confermo: nessun reinvio, risultato mancante e consumo eventualmente ignoto");
                    if ui.add_enabled(!active&&!self.busy&&self.recovery_ack&&!self.recovery_reason.trim().is_empty(),egui::Button::new("Archivia senza reinviare · non avvia")).clicked(){
                        self.busy=true;
                        let (job_id,intent_id,hash,reason,tx,ctx)=(job.id.clone(),intent.id.clone(),intent.input_sha256.clone(),self.recovery_reason.clone(),self.tx.clone(),ui.ctx().clone());
                        std::thread::spawn(move||{
                            let reply=match piazza::reconcile::abandon_model(&job_id,&intent_id,&hash,&reason){Ok(job)=>Reply::Recovered(Box::new(job)),Err(e)=>Reply::Failed(format!("{e:#}"))};
                            let _=tx.send(reply);ctx.request_repaint();
                        });
                    }
                }else{ui.small("Lo strumento può aver cambiato il progetto. Ispeziona risultati e processi; questa scelta non lo reinvia e non ne dichiara il successo.");}
            });
        }
    }
    fn threads(&mut self, ui: &mut egui::Ui, job: &Job) {
        ui.heading("Argomenti");
        ui.selectable_value(&mut self.thread, String::new(), "Tutti");
        if let Some(state) = &job.piazza {
            for thread in state.threads.values() {
                ui.selectable_value(
                    &mut self.thread,
                    thread.id.clone(),
                    format!("{} · {}", thread.id, thread.title),
                );
            }
        }
        ui.separator();
        ui.heading("Voci configurate");
        if let Some(config) = &job.settings.piazza {
            for p in config.profiles.values() {
                ui.label(format!(
                    "{} {}",
                    if p.enabled { "●" } else { "○" },
                    p.id.label()
                ));
                ui.small(format!("Principale: {}", p.model(&job.settings)));
                for (index, c) in p.fallbacks.iter().enumerate() {
                    ui.small(format!(
                        "Sostituto {}: {}",
                        index + 1,
                        c.model(&job.settings)
                    ));
                }
                if let Some(call) = job.usage.iter().rev().find(|c| c.voice_id == Some(p.id)) {
                    ui.small(format!(
                        "Ultima richiesta registrata: {} · {}",
                        call.model, call.status
                    ));
                }
            }
        }
        ui.small(
            "Il punto indica l’attivazione nel profilo. La disponibilità è verificata prima dell’invio; il registro distingue richieste registrate e interventi effettivi.",
        );
    }
    fn navigate(&mut self, position: piazza::events::Window) {
        self.page_window = position;
        self.page_generation = self.page_generation.wrapping_add(1);
        self.stamp = None;
        self.refreshed = None;
    }
    fn stream(&mut self, ui: &mut egui::Ui) {
        ui.heading("Conversazione");
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.busy && self.events.first().is_some_and(|e| e.seq > 1),
                    egui::Button::new("Precedenti"),
                )
                .clicked()
            {
                self.navigate(piazza::events::Window::Before(
                    self.events.first().unwrap().seq,
                ));
            }
            if ui
                .add_enabled(
                    !self.busy && !self.events.is_empty(),
                    egui::Button::new("Successivi"),
                )
                .clicked()
            {
                self.navigate(piazza::events::Window::After(
                    self.events.last().unwrap().seq,
                ));
            }
            if ui
                .add_enabled(!self.busy, egui::Button::new("Ultimi · segui"))
                .clicked()
            {
                self.navigate(piazza::events::Window::Tail);
            }
        });
        ui.small(format!(
            "{} messaggi in memoria · archivio integrale conservato · {}",
            self.events.len(),
            if self.page_window == piazza::events::Window::Tail {
                "aggiornamento in diretta"
            } else {
                "pagina storica"
            }
        ));
        for event in &self.events {
            if !self.thread.is_empty() && event.contribution.thread_id != self.thread {
                continue;
            }
            egui::Frame::group(ui.style()).show(ui, |ui| {
                let actor = actor(&event.author);
                if ui
                    .selectable_label(
                        self.selected == Some(event.seq),
                        format!(
                            "{} · {} · {}",
                            event.event_id,
                            actor,
                            event.contribution.kind.label()
                        ),
                    )
                    .clicked()
                {
                    self.selected = Some(event.seq);
                    self.selected_event = Some(event.clone());
                }
                ui.label(
                    event
                        .contribution
                        .text
                        .chars()
                        .take(500)
                        .collect::<String>(),
                );
                if let Some(parent) = &event.contribution.reply_to
                    && ui.link(format!("Risposta a {parent} · apri")).clicked()
                    && let Some(seq) = parent.strip_prefix('m').and_then(|v| v.parse::<u64>().ok())
                {
                    self.selected = Some(seq);
                    self.selected_event = None;
                    let (id, tx, ctx) = (self.job.clone(), self.tx.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let reply = match piazza::events::get(&id, seq) {
                            Ok(event) => Reply::Detail(id, seq, event.map(Box::new)),
                            Err(e) => Reply::Failed(format!("{e:#}")),
                        };
                        let _ = tx.send(reply);
                        ctx.request_repaint();
                    });
                }
            });
            ui.add_space(4.0);
        }
    }
    fn detail(&mut self, ui: &mut egui::Ui, job: &Job, active: bool) {
        ui.heading("Dettaglio e provenienza");
        if let Some(event) = self
            .selected_event
            .as_ref()
            .filter(|e| Some(e.seq) == self.selected)
            .or_else(|| self.events.iter().find(|e| Some(e.seq) == self.selected))
        {
            ui.label(format!(
                "{} · sequenza {} · obiettivo r{}",
                event.event_id, event.seq, event.goal_revision
            ));
            ui.label(actor(&event.author));
            if let Author::Voice {
                requested_model,
                effective_model,
                ..
            } = &event.author
            {
                ui.label(format!("Modello richiesto: {requested_model}"));
                ui.small(format!(
                    "Modello effettivo: {}",
                    effective_model
                        .as_deref()
                        .unwrap_or("non comunicato dal servizio")
                ));
            }
            ui.small(format!("SHA-256 {}", event.payload_sha256));
            ui.separator();
            ui.label(&event.contribution.text);
            if let Some(proposal) = &event.contribution.proposal {
                ui.separator();
                ui.label(format!("Proposta: {proposal}"));
            }
            if let Some(check) = &event.contribution.would_change_my_mind {
                ui.label(format!("Condizione di revisione: {check}"));
            }
            if job.settings.piazza.as_ref().is_some_and(Config::discussion)
                && event.contribution.kind == piazza::protocol::Kind::Proposal
                && event
                    .contribution
                    .proposal
                    .as_ref()
                    .is_some_and(|s| !s.trim().is_empty())
                && ui
                    .add_enabled(
                        !active && !self.conversion_running,
                        egui::Button::new("Prepara incarico da questa proposta…"),
                    )
                    .clicked()
            {
                self.conversion_draft = Some(handoff::Draft::from_event(event));
            }
            ui.small(format!(
                "Prove: {}",
                event.contribution.evidence_ids.join(", ")
            ));
        } else {
            ui.label("Seleziona un intervento per leggere tutto il testo e i riferimenti.");
        }
    }
    fn composer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, job: &Job) {
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("piazza-input-mode")
                .selected_text(self.mode.label())
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.mode,
                        Mode::Question,
                        "Domanda · conserva il mandato",
                    );
                    ui.selectable_value(
                        &mut self.mode,
                        Mode::Directive,
                        "Direttiva · nuova revisione",
                    );
                    ui.selectable_value(&mut self.mode, Mode::NewThread, "Nuovo argomento");
                    ui.selectable_value(&mut self.mode, Mode::Reopen, "Riapri argomento");
                    ui.selectable_value(&mut self.mode, Mode::CloseThread, "Chiudi argomento");
                    ui.selectable_value(&mut self.mode, Mode::CloseRoom, "Chiudi stanza");
                });
            ui.label(format!("In coda: {}", self.pending));
            ui.menu_button("Destinatari", |ui| {
                for id in VoiceId::ALL {
                    let mut selected = self.recipients.contains(&id);
                    if ui.checkbox(&mut selected, id.label()).changed() {
                        if selected {
                            self.recipients.insert(id);
                        } else {
                            self.recipients.remove(&id);
                        }
                    }
                }
            });
        });
        let response = ui.add(
            egui::TextEdit::multiline(&mut self.input)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text(
                    "Messaggio alla stanza · Invio per inviare, Maiusc+Invio per una nuova riga",
                ),
        );
        let enter = response.has_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
        if ui
            .add_enabled(
                !self.busy && !self.input.trim().is_empty(),
                egui::Button::new("Invia alla Piazza"),
            )
            .clicked()
            || (enter && !self.busy && !self.input.trim().is_empty())
        {
            let input = Input {
                mode: self.mode.clone(),
                text: self.input.trim_end_matches('\n').into(),
                thread_id: self.thread.clone(),
                recipients: self.recipients.iter().map(|id| id.key().into()).collect(),
                reply_to: self.selected.map(|seq| format!("m{seq}")),
            };
            let id = job.id.clone();
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            let nonce = format!("desktop-{}", inbox::fresh_nonce());
            self.busy = true;
            std::thread::spawn(move || {
                let reply = match inbox::enqueue(&id, &nonce, "desktop", input) {
                    Ok(()) => Reply::Sent(id),
                    Err(e) => Reply::Failed(format!("{e:#}")),
                };
                let _ = tx.send(reply);
                ctx.request_repaint();
            });
        }
        if matches!(self.mode, Mode::CloseThread | Mode::CloseRoom) {
            ui.small("Chiusura al prossimo confine sicuro, senza certificare il risultato. Per interrompere un processo usa Pausa.");
        }
        if self.mode == Mode::Directive {
            ui.colored_label(
                Color32::YELLOW,
                "La nuova revisione richiederà di riapprovare le voci per il mandato modificato.",
            );
        }
    }
}
fn actor(author: &Author) -> String {
    match author {
        Author::Human { source } => format!("Utente · {source}"),
        Author::Voice { id, .. } => id.label().into(),
        Author::Application => "DueAgenti · osservazione".into(),
    }
}

#[cfg(test)]
mod tests;
