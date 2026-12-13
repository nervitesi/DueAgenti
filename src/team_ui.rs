use crate::{
    chatgpt::GptModel,
    engine::{
        Role, Settings,
        team::{self, Draft, Priority},
    },
    provider::LocalModel,
    reasoning::Effort,
};
use eframe::egui::{self, Color32, RichText};

pub struct TeamUi {
    open: bool,
    draft: Option<Draft>,
    rx: Option<std::sync::mpsc::Receiver<Draft>>,
    priority: Priority,
    model: String,
    level: Effort,
    error: String,
}
impl Default for TeamUi {
    fn default() -> Self {
        let (draft, error) = match team::load() {
            Ok(draft) => (draft, String::new()),
            Err(error) => (
                None,
                format!("Impossibile leggere la proposta salvata: {error:#}"),
            ),
        };
        let priority = draft.as_ref().map_or(Priority::Balanced, |d| d.priority);
        Self {
            open: false,
            draft,
            rx: None,
            priority,
            model: "gpt-6.2-astra".into(),
            level: Effort::High,
            error,
        }
    }
}
impl TeamUi {
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }
    pub fn blocking(
        &self,
        prompt: &str,
        root: &std::path::Path,
        sources: Option<&str>,
        settings: &Settings,
    ) -> bool {
        if self.busy() {
            return true;
        }
        if let Some(policy) = &settings.approved_policy {
            return !team::scope(prompt, root, sources).is_ok_and(|key| key == policy.scope)
                || policy
                    .proposal
                    .assignments
                    .iter()
                    .any(|a| !team::follows(settings, a));
        }
        self.draft.as_ref().is_some_and(|d| {
            !d.manual
                && settings.approved_policy.is_none()
                && team::scope(prompt, root, sources).is_ok_and(|key| key == d.scope)
        })
    }
    pub fn launcher(&mut self, ui: &mut egui::Ui, enabled: bool) {
        if ui
            .add_enabled(enabled, egui::Button::new("Analisi e approvazione squadra"))
            .clicked()
        {
            self.open = true;
        }
        if self.busy() {
            ui.label("Analisi della complessità in corso…");
        }
    }
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
        prompt: &str,
        root: &std::path::Path,
        sources: Option<&str>,
        catalog: &[GptModel],
        local: Option<&LocalModel>,
        active: bool,
    ) {
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(draft) => {
                    self.draft = Some(draft);
                    self.rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.error="Il processo di analisi si è interrotto. Controlla il registro prima di inviare una nuova richiesta.".into();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(250))
                }
            }
        }
        if !self.open {
            return;
        }
        let busy = self.busy();
        let mut open = self.open;
        egui::Window::new("Squadra per il progetto · proposta e consenso").open(&mut open).default_size([900.,730.]).show(ctx,|ui| {
            ui.label("Il piano include una quota variabile. Qui controlli il lavoro autorizzato: richieste, ragionamento e modelli. La quota residua resta da verificare nel pannello ChatGPT.");
            ui.hyperlink_to("Utilizzo del piano","https://chatgpt.com/settings/usage");
            ui.small("Ricerca web: canale Sol low. I PNG hanno conteggi separati; il modello grafico deve essere fra quelli approvati. Nessuna escalation modifica da sola una scelta accettata.");
            ui.add_enabled_ui(!active && !busy,|ui|{
                egui::ComboBox::from_id_salt("team_priority").selected_text(self.priority.label()).show_ui(ui,|ui|{for p in [Priority::Economy,Priority::Balanced,Priority::Quality]{ui.selectable_value(&mut self.priority,p,p.label());}});
                ui.horizontal_wrapped(|ui|{
                    ui.label("Analista");
                    egui::ComboBox::from_id_salt("team_analyst").selected_text(&self.model).show_ui(ui,|ui|{
                        for item in catalog {ui.selectable_value(&mut self.model,item.model.clone(),&item.display_name);}
                    });
                    effort_selector(ui,"analyst_level",&mut self.level,&self.model);
                });
                ui.small("Invia il prompt, i nomi dei file principali e brevi estratti dei manifesti di progetto. Una richiesta GPT per analisi; non esegue il progetto. Ogni agente richiede accettazione esplicita.");
                match local {
                    Some(model)=>ui.small(format!("Mac · {} · l'analista lo riceve fra le scelte, con le misure della suite: il modello locale lavora, gli agenti GPT lo guidano e lo correggono.",model.id)),
                    None=>ui.colored_label(Color32::YELLOW,"Mac non disponibile: l'analista vedrà solo i modelli GPT. Imposta indirizzo e modello in Modelli e connessioni · Mac · Tailscale, poi premi Aggiorna modelli."),
                };
                if ui.add_enabled(catalog.iter().any(|m|m.model==self.model) && !prompt.trim().is_empty() && root.is_dir(),egui::Button::new(if local.is_some() {"Nuova analisi con GPT"} else {"Nuova analisi senza Mac"})).clicked() {
                    let mut configured=settings.clone();configured.workspace=root.to_path_buf();
                    match team::prepare(prompt.into(),configured,sources.map(str::to_owned),self.priority,self.model.clone(),self.level) {
                        Ok(mut draft)=>{
                            self.error.clear();self.draft=Some(draft.clone());
                            let catalog:Vec<GptModel>=catalog.iter().map(|m|serde_json::from_value(serde_json::json!({"slug":m.model,"display_name":m.display_name})).unwrap()).collect();
                            let (tx,rx)=std::sync::mpsc::channel();self.rx=Some(rx);let ctx=ctx.clone();let local=local.cloned();
                            std::thread::spawn(move||{let _=team::analyze(&mut draft,&catalog,local.as_ref());let _=tx.send(draft);ctx.request_repaint();});
                        },Err(error)=>self.error=format!("{error:#}"),
                    }
                }
            });
            if busy {ui.spinner();ui.label("Analisi in corso. Il progetto non viene avviato.");}
            if !self.error.is_empty(){ui.colored_label(Color32::LIGHT_RED,&self.error);}
            egui::ScrollArea::vertical().id_salt("team_assignments").show(ui,|ui|{
                if let Some(draft)=&mut self.draft {
                    if !draft.error.is_empty(){ui.colored_label(Color32::LIGHT_RED,&draft.error);}
                    if draft.pending && !busy {ui.colored_label(Color32::YELLOW,"L'analisi precedente ha esito incerto. Non viene reinviata automaticamente. Controlla i consumi prima di scegliere Nuova analisi.");}
                    ui.small(format!("Analisi: {} · {} token GPT · {} tentativi registrati",draft.priority.label(),draft.job.total_gpt_tokens(),draft.job.usage.len()));
                    let matches=team::scope(prompt,root,sources).is_ok_and(|key|key==draft.scope);
                    if !matches {ui.colored_label(Color32::YELLOW,"La proposta riguarda un altro prompt, cartella o fonti: occorre una nuova analisi.");}
                    let mut changed=false;
                    if draft.proposal.is_some() {
                        ui.small(match &draft.local {
                            Some(model)=>format!("L'analista ha ricevuto il Mac fra le scelte: {model}."),
                            None=>"L'analista non ha ricevuto il Mac: la proposta usa solo GPT. Per includerlo configura il Mac e ripeti l'analisi, oppure scegli il Mac a mano per un agente.".into(),
                        });
                    }
                    if let Some(proposal)=&mut draft.proposal {
                        ui.heading(format!("Complessità: {}",proposal.complexity));ui.label(&proposal.explanation);
                        ui.add_enabled_ui(matches && !active && !busy,|ui|{
                            for choice in &mut proposal.assignments {
                                ui.separator();ui.label(RichText::new(choice.role.label()).strong().size(17.));
                                let mut edited=false;
                                ui.horizontal_wrapped(|ui|{
                                    let was_local=team::local_model(&choice.model).is_some();
                                    egui::ComboBox::from_id_salt(("team_model",choice.role)).selected_text(team::model_label(&choice.model)).show_ui(ui,|ui|{
                                        if let Some(model)=local {edited|=ui.selectable_value(&mut choice.model,format!("{}{}",team::MAC,model.id),format!("Mac · {}",model.id)).changed();}
                                        for item in catalog {edited|=ui.selectable_value(&mut choice.model,item.model.clone(),&item.display_name).changed();}
                                    });
                                    if team::local_model(&choice.model).is_some() {
                                        // The Mac always reasons at its maximum.
                                        choice.effort=Effort::Max;
                                        ui.label("ragionamento massimo del Mac");
                                    } else {
                                        if was_local {choice.effort=default_effort(choice.role);}
                                        edited|=effort_selector(ui,choice.role,&mut choice.effort,&choice.model);
                                    }
                                });
                                if edited {choice.accepted=false;changed=true;
                                    if !choice.reason.starts_with("Scelta manuale:"){choice.reason=format!("Scelta manuale: modello o livello modificati dall'utente. Motivo originario: {}",choice.reason.chars().take(500).collect::<String>());}
                                }
                                ui.label(format!("Motivo: {}",choice.reason));ui.label(format!("Controllo: {}",choice.validation));ui.label(format!("Quando rivalutare: {}",choice.escalate_when));
                                if edited {ui.small("Modello o livello modificato da te: l'accettazione deve essere rinnovata.");}
                                changed|=ui.checkbox(&mut choice.accepted,"Accetto questo agente e questo livello").changed();
                            }
                            ui.separator();let mut limits=false;
                            ui.horizontal_wrapped(|ui|{
                                ui.label("Richieste GPT testuali massime");limits|=ui.add(egui::DragValue::new(&mut proposal.max_calls).range(5..=60)).changed();
                                ui.label("di cui profonde (Alto–Estremo)");limits|=ui.add(egui::DragValue::new(&mut proposal.max_deep_calls).range(0..=proposal.max_calls)).changed();
                            });
                            if limits {for a in &mut proposal.assignments{a.accepted=false;}changed=true;}
                        });
                    }
                    if changed {if let Err(error)=team::persist(draft){self.error=format!("Salvataggio: {error:#}");}}
                    ui.add_enabled_ui(!active && !busy,|ui|{
                        let ready=matches && !draft.pending && draft.proposal.as_ref().is_some_and(|p|p.assignments.iter().all(|a|a.accepted));
                        if ui.add_enabled(ready,egui::Button::new("Applica squadra approvata")).clicked(){
                            match team::apply(draft,settings,prompt,root,sources,catalog,local.map(|m|m.id.as_str())){Ok(())=>{draft.manual=false;self.error.clear();let _=team::persist(draft);},Err(error)=>self.error=format!("{error:#}")}
                        }
                        if settings.approved_policy.as_ref().is_some_and(|p|p.scope==draft.scope){ui.colored_label(Color32::LIGHT_GREEN,"Squadra applicata. Premi Avvia incarico per eseguire il progetto.");}
                        if ui.button("Usa impostazioni manuali").clicked(){settings.approved_policy=None;draft.manual=true;let _=team::persist(draft);}
                    });
                } else {ui.label("Nessuna analisi ancora richiesta. Puoi usare i selettori manuali o chiedere una proposta motivata.");}
            });
        });
        self.open = open;
    }
}
/// The level a GPT agent starts from when it leaves the Mac, as in the manual settings.
fn default_effort(role: Role) -> Effort {
    match role {
        Role::Executor | Role::Learning => Effort::Low,
        _ => Effort::High,
    }
}
pub fn effort_selector(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    level: &mut Effort,
    model: &str,
) -> bool {
    let before = *level;
    egui::ComboBox::from_id_salt(("effort", id))
        .selected_text(level.label())
        .show_ui(ui, |ui| {
            for value in Effort::ALL {
                ui.add_enabled_ui(value.supported(model), |ui| {
                    ui.selectable_value(level, value, value.label());
                });
            }
        });
    *level != before
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approval_panel_renders_without_login_or_network() {
        let root = tempfile::tempdir().unwrap();
        let mut settings:Settings=serde_json::from_value(serde_json::json!({"roles":{},"workspace":root.path(),"base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"gpt-6.2-sol","effort":"low","max_reviews":3,"allow_process":false,"allow_web":false})).unwrap();
        let mut view = TeamUi {
            open: true,
            draft: None,
            rx: None,
            priority: Priority::Balanced,
            model: "gpt-6.2-astra".into(),
            level: Effort::High,
            error: String::new(),
        };
        let ctx = egui::Context::default();
        let mac: LocalModel =
            serde_json::from_value(serde_json::json!({"id":"qwen-prova"})).unwrap();
        for local in [None, Some(&mac)] {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                view.show(
                    ctx,
                    &mut settings,
                    "Task",
                    root.path(),
                    None,
                    &[],
                    local,
                    false,
                )
            });
        }
        assert!(!view.busy() && settings.approved_policy.is_none());
    }
    #[test]
    fn a_team_on_the_mac_blocks_only_when_the_settings_leave_it() {
        use crate::engine::{
            Route,
            team::{ApprovedPolicy, Assignment, Proposal},
        };
        let root = tempfile::tempdir().unwrap();
        let mut settings:Settings=serde_json::from_value(serde_json::json!({"roles":{"orchestrator":{"Model":"gpt-6.2-sol"},"strategist":{"Model":"gpt-6.2-sol"},"executor":"Local","verifier":{"Model":"gpt-6.2-sol"},"learning":"Local"},"reasoning":{"orchestrator":"low","strategist":"low","verifier":"low"},"workspace":root.path(),"base":"http://127.0.0.1:1","qwen":"qwen-prova","gpt":"gpt-6.2-sol","effort":"low","max_reviews":3,"allow_process":false,"allow_web":false})).unwrap();
        let assignments = Role::ALL
            .into_iter()
            .map(|role| {
                let mac = matches!(role, Role::Executor | Role::Learning);
                Assignment {
                    role,
                    model: if mac { "mac:qwen-prova" } else { "gpt-6.2-sol" }.into(),
                    effort: if mac { Effort::Max } else { Effort::Low },
                    reason: "Motivo".into(),
                    validation: "Controllo".into(),
                    escalate_when: "Condizione".into(),
                    accepted: true,
                }
            })
            .collect();
        settings.approved_policy = Some(ApprovedPolicy {
            scope: team::scope("Task", root.path(), None).unwrap(),
            proposal: Proposal {
                complexity: "moderate".into(),
                explanation: "Spiegazione".into(),
                assignments,
                max_calls: 5,
                max_deep_calls: 0,
            },
        });
        let view = TeamUi {
            open: false,
            draft: None,
            rx: None,
            priority: Priority::Balanced,
            model: "gpt-6.2-sol".into(),
            level: Effort::High,
            error: String::new(),
        };
        assert!(!view.blocking("Task", root.path(), None, &settings));
        settings.qwen = "altro".into();
        assert!(view.blocking("Task", root.path(), None, &settings));
        settings.qwen = "qwen-prova".into();
        settings
            .roles
            .as_mut()
            .unwrap()
            .insert(Role::Executor, Route::Model("gpt-6.2-sol".into()));
        assert!(view.blocking("Task", root.path(), None, &settings));
    }
}

/// Zero is the explicit unlimited token setting; drawing must not silently clamp a saved budget.
pub fn token_budget(ui: &mut egui::Ui, value: &mut u64) {
    ui.add(egui::DragValue::new(value).speed(100).range(0..=u64::MAX));
    ui.small("0 = nessun limite token; restano i massimali di richieste approvati.");
}

#[cfg(test)]
mod budget_display_tests {
    use super::*;
    #[test]
    fn drawing_a_saved_budget_does_not_replace_zero_small_or_large_explicit_values() {
        let ctx = egui::Context::default();
        for expected in [0, 1, 999, 12000, 500000, 1_000_000_000_000, u64::MAX] {
            let mut value = expected;
            for _ in 0..3 {
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| token_budget(ui, &mut value));
                });
                assert_eq!(value, expected);
            }
        }
    }
}
