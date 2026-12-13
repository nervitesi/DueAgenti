use super::*;

pub(super) struct Draft {
    pub source: Event,
    pub goal: String,
    pub criteria: String,
}
impl Draft {
    pub fn from_event(source: &Event) -> Self {
        Self {
            source: source.clone(),
            goal: source.contribution.proposal.clone().unwrap_or_default(),
            criteria: String::new(),
        }
    }
}
pub(super) fn guard(settings: &Settings, prompt: &str, workspace: &Path) -> anyhow::Result<String> {
    let mut snapshot = settings.clone();
    snapshot.workspace = workspace.into();
    // Serialized settings include the exact current policy, independently of catalog/UI labels.
    Ok(format!(
        "{:?}",
        ring::digest::digest(
            &ring::digest::SHA256,
            &serde_json::to_vec(&(prompt, workspace, snapshot))?
        )
    ))
}
impl PiazzaUi {
    pub fn take_conversion(&mut self) -> Option<Job> {
        self.converted.take()
    }
    pub(super) fn conversion(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        project: Project<'_>,
        active: bool,
    ) {
        let Some(draft) = self.conversion_draft.as_mut() else {
            return;
        };
        let mut open = true;
        let mut cancel = false;
        egui::Window::new("Da proposta a incarico · preparazione").open(&mut open).default_size([690.,650.]).show(ctx,|ui| {
            ui.label(format!("Origine {} · {} · r{}",draft.source.job_id,draft.source.event_id,draft.source.goal_revision));
            ui.small(format!("SHA-256 {}",draft.source.payload_sha256));
            ui.label("Un nuovo incarico conserva il collegamento e la proposta originale. La discussione rimane intatta.");
            egui::ScrollArea::vertical().id_salt("conversion-fields").max_height((ui.available_height()-100.).max(180.)).show(ui,|ui|{
                ui.collapsing("Leggi la proposta originale",|ui|{ui.label(&draft.source.contribution.text);if let Some(p)=&draft.source.contribution.proposal {ui.label(p);}});
                ui.strong("Mandato operativo");ui.add_enabled(!active&&!self.conversion_running,egui::TextEdit::multiline(&mut draft.goal).desired_rows(4).desired_width(f32::INFINITY));
                ui.strong("Criteri di riuscita · uno per riga");
                ui.add_enabled(!active&&!self.conversion_running,egui::TextEdit::multiline(&mut draft.criteria).desired_rows(5).desired_width(f32::INFINITY).hint_text("Esiti osservabili richiesti, soglie e come verificarli. Nessun criterio viene inventato o accettato automaticamente."));
                ui.label(format!("Cartella: {}",project.workspace.display()));
                ui.label(format!("Permessi generali attuali: processi {} · Internet {}",settings.allow_process,settings.allow_web));
                ui.small("Le voci e gli strumenti restano proposti con tutti i consensi azzerati. Preparare non avvia modelli, processi o modifiche ai file. Approverai ogni voce in Piazza.");
            });
            let valid=piazza::handoff::criteria(&draft.criteria).is_ok()&&!draft.goal.trim().is_empty()&&draft.goal.len()<=8000;
            ui.horizontal_wrapped(|ui|{
                if ui.add_enabled(!active&&!self.conversion_running&&valid,egui::Button::new("Prepara il prossimo incarico · non avvia")).clicked(){
                    let mut snapshot=settings.clone();snapshot.workspace=project.workspace.into();
                    let previous=match guard(settings,project.prompt,project.workspace) {Ok(v)=>v,Err(e)=>{self.note=format!("Configurazione non leggibile: {e}");return;}};
                    let (source,goal,criteria,tx,ctx)=(draft.source.clone(),draft.goal.clone(),draft.criteria.clone(),self.tx.clone(),ctx.clone());
                    let key=inbox::fresh_nonce();self.conversion_pending=Some(key.clone());self.conversion_running=true;
                    std::thread::spawn(move ||{
                        let result=piazza::handoff::criteria(&criteria).and_then(|c|piazza::handoff::prepare(&source,goal,c,snapshot));
                        let reply=Reply::Converted(key,previous,result.map(Box::new).map_err(|e|format!("{e:#}")));
                        let _=tx.send(reply);ctx.request_repaint();
                    });
                }
                if ui.button("Annulla preparazione").clicked(){cancel=true;}
                if self.conversion_running {ui.spinner();ui.label("Preparazione in corso, nessun modello avviato");}
            });
        });
        if !open || cancel {
            self.conversion_draft = None;
            self.conversion_pending = None;
        }
    }
}
