use crate::engine::{
    self,
    memory::{ArchivedPost, Change, Provenance},
};
use eframe::egui;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};

enum Request {
    Page(u64),
    Body(u64),
    Search(engine::memory::Search),
    Change(Change),
    Export(PathBuf),
}
enum Loaded {
    Page(Vec<ArchivedPost>),
    Body(ArchivedPost, Provenance),
    Updated(Box<engine::Job>),
    Exported(PathBuf),
}

#[derive(Default)]
pub struct Archive {
    open: bool,
    job: String,
    partial: bool,
    closed: bool,
    removed: bool,
    after: u64,
    previous: Vec<u64>,
    rows: Vec<ArchivedPost>,
    selected: Option<(ArchivedPost, Provenance)>,
    pending: Option<Receiver<Result<Loaded, String>>>,
    updated: Option<engine::Job>,
    pins: BTreeSet<u64>,
    retention: Option<u32>,
    query: String,
    lookup_id: String,
    filter_author: String,
    filter_version: String,
    confirm_delete: bool,
    notice: String,
    error: String,
}

impl Archive {
    fn sync(&mut self, job: &engine::Job) {
        self.closed = job.status == engine::Status::Completed;
        if let Some(state) = &job.collaboration {
            self.partial = state.archive_partial;
            self.removed = state.archive_removed_ms.is_some();
            self.pins.clone_from(&state.context_pins);
            self.retention = state.retention_days;
        }
    }

    pub fn button(&mut self, ui: &mut egui::Ui, job: &engine::Job) {
        let Some(state) = &job.collaboration else {
            return;
        };
        if state.archive_next == 0 && state.archive_removed_ms.is_none() {
            return;
        }
        if ui
            .button(format!(
                "Archivio condiviso · {} messaggi",
                state.archive_next
            ))
            .clicked()
        {
            self.open = true;
            self.job.clone_from(&job.id);
            self.sync(job);
            self.after = 0;
            self.previous.clear();
            self.rows.clear();
            self.selected = None;
            self.confirm_delete = false;
            self.query.clear();
            self.notice.clear();
            self.load(ui.ctx(), Request::Page(0));
        }
    }

    fn load(&mut self, ctx: &egui::Context, request: Request) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error.clear();
        let (job, ctx) = (self.job.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<Loaded> {
                Ok(match request {
                    Request::Page(after) => {
                        Loaded::Page(engine::memory::index_page(&job, after, 50)?)
                    }
                    Request::Search(filter) => Loaded::Page(engine::memory::search(&job, &filter)?),
                    Request::Body(seq) => Loaded::Body(
                        engine::memory::get(&job, seq)?,
                        engine::memory::provenance(&job, seq)?,
                    ),
                    Request::Change(change) => {
                        Loaded::Updated(Box::new(engine::memory::change(&job, change)?))
                    }
                    Request::Export(path) => {
                        let saved = engine::phone::job(&job)?
                            .ok_or_else(|| anyhow::anyhow!("Incarico assente"))?;
                        engine::memory::export(&saved, &path)?;
                        Loaded::Exported(path)
                    }
                })
            })()
            .map_err(|error| format!("{error:#}"));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    pub fn take_updated(&mut self) -> Option<engine::Job> {
        self.updated.take()
    }

    pub fn show(&mut self, ctx: &egui::Context, active: bool) {
        if !self.open {
            return;
        }
        if let Some(result) = self.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.pending = None;
            match result {
                Ok(Loaded::Page(rows)) => self.rows = rows,
                Ok(Loaded::Body(body, meta)) => self.selected = Some((body, meta)),
                Ok(Loaded::Exported(path)) => {
                    self.notice = format!("Archivio esportato: {}", path.display())
                }
                Ok(Loaded::Updated(job)) => {
                    self.sync(&job);
                    if self.removed {
                        self.rows.clear();
                        self.selected = None;
                    }
                    self.confirm_delete = false;
                    self.updated = Some(*job);
                    self.notice =
                        "Modifica dell'archivio salvata. Nessuna chiamata a modelli.".into();
                }
                Err(error) => self.error = error,
            }
        }
        if self.pending.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        let mut open = self.open;
        egui::Window::new("Archivio condiviso della conversazione")
            .open(&mut open).default_size(egui::vec2(850.0,620.0)).resizable(true)
            .show(ctx,|ui| {
                ui.label(format!("Incarico {}",self.job));
                if self.partial { ui.label("Archivio parziale: parti storiche perse o eliminate non sono ricostruibili."); }
                ui.label("Cache: ultimi 1.000 messaggi, 20.000 caratteri ciascuno. Archivio: testo ammesso integrale fino a 1 MB per messaggio. Chat tecnica separata: fino a 60.000 caratteri per parte.");
                if self.removed { ui.label("Archivio eliminato esplicitamente. Esportazioni, chat tecniche e backup separati non sono cancellati."); }
                ui.add_enabled_ui(self.pending.is_none(),|ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(!self.previous.is_empty(),egui::Button::new("Precedenti")).clicked() {
                            self.after=self.previous.pop().unwrap_or(0);
                            self.load(ctx,Request::Page(self.after));
                        }
                        if ui.add_enabled(self.query.is_empty() && self.rows.len()==50,egui::Button::new("Successivi")).clicked()
                            && let Some(last)=self.rows.last() {
                            let next=last.seq; self.previous.push(self.after); self.after=next;
                            self.load(ctx,Request::Page(next));
                        }
                        if ui.button("Ricarica pagina").clicked() { self.query.clear(); self.load(ctx,Request::Page(self.after)); }
                        if ui.button("Esporta integrale…").clicked()
                            && let Some(path)=rfd::FileDialog::new().set_file_name("ARCHIVIO-GRUPPO.md").save_file() {
                            self.load(ctx,Request::Export(path));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Frase letterale o autore").desired_width(260.0));
                        if ui.button("Cerca nell'incarico").clicked() { self.load(ctx,Request::Search(engine::memory::Search{phrase:self.query.clone(),author:self.filter_author.clone(),app_version:self.filter_version.clone(),..Default::default()})); }
                        ui.add(egui::TextEdit::singleline(&mut self.lookup_id).hint_text("g123").desired_width(70.0));
                        if ui.button("Apri ID").clicked() {
                            match self.lookup_id.trim().trim_start_matches('g').parse::<u64>() {
                                Ok(seq) => self.load(ctx,Request::Body(seq)),
                                Err(_) => self.error="Inserisci un ID come g123".into(),
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.filter_author).hint_text("Autore esatto (opzionale)").desired_width(200.0));
                        ui.add(egui::TextEdit::singleline(&mut self.filter_version).hint_text("Versione app (opzionale)").desired_width(150.0));
                    });
                    ui.collapsing("Conservazione e cancellazione esplicita",|ui| {
                        ui.label("Conservazione senza scadenza per impostazione iniziale. Il promemoria non cancella automaticamente dati o vincoli.");
                        ui.add_enabled_ui(!active,|ui| {
                            let before=self.retention;
                            egui::ComboBox::from_id_salt("retention").selected_text(
                                self.retention.map_or("Senza scadenza".into(),|d|format!("Promemoria dopo {d} giorni"))
                            ).show_ui(ui,|ui| {
                                ui.selectable_value(&mut self.retention,None,"Senza scadenza");
                                for d in [30,90,365] { ui.selectable_value(&mut self.retention,Some(d),format!("Promemoria {d} giorni")); }
                            });
                            if self.retention!=before { self.load(ctx,Request::Change(Change::Retention(self.retention))); }
                            ui.label("Elimina solo i messaggi condivisi di questo incarico chiuso. Chat tecniche, file esportati e copie di sicurezza restano separati.");
                            ui.checkbox(&mut self.confirm_delete,"Confermo di eliminare questo archivio condiviso");
                            if ui.add_enabled(self.closed && self.confirm_delete && !self.removed,egui::Button::new("Elimina archivio chiuso")).clicked() {
                                self.load(ctx,Request::Change(Change::DeleteCompleted));
                            }
                        });
                    });
                });
                if !self.error.is_empty() { ui.colored_label(egui::Color32::LIGHT_RED,&self.error); }
                if !self.notice.is_empty() { ui.label(&self.notice); }
                if self.pending.is_some() { ui.label("Lettura archivio…"); }
                let list_height=if self.selected.is_some() {
                    (ui.available_height()*0.32).clamp(60.0,170.0)
                } else { ui.available_height().max(80.0) };
                egui::ScrollArea::vertical().id_salt("full_archive").max_height(list_height).show(ui,|ui| {
                    let mut selected=None;
                    for row in &self.rows {
                        let preview:String=row.post.text.chars().take(100).collect();
                        let pin=if self.pins.contains(&row.seq) { " · fissato" } else { "" };
                        let label=format!("g{} · {} → {}{pin} · {}",row.seq,row.post.from,row.post.to,preview.replace('\n'," "));
                        if ui.add_enabled(self.pending.is_none(),egui::Button::new(label).wrap()).clicked() { selected=Some(row.seq); }
                    }
                    if let Some(seq)=selected { self.load(ctx,Request::Body(seq)); }
                });
                let mut toggle=None;
                    if let Some((body,meta))=&self.selected {
                        ui.separator();
                        ui.label(format!("g{} · {} → {}",body.seq,body.post.from,body.post.to));
                        ui.label(format!("Salvato {} ms UTC · app {} · {} {} · {}",meta.stored_ms,meta.app_version,meta.provider,meta.model,meta.origin));
                        ui.label(format!("SHA-256 {}",meta.sha256));
                        let mut pinned=self.pins.contains(&body.seq);
                        if ui.add_enabled(!active && self.pending.is_none(),egui::Checkbox::new(&mut pinned,"Mantieni integralmente nel contesto")).changed() {
                            toggle=Some((body.seq,pinned));
                        }
                        if ui.button("Copia testo completo").clicked() { ctx.copy_text(body.post.text.clone()); }
                        let mut text=body.post.text.as_str();
                        let height=ui.available_height().max(70.0);
                        egui::ScrollArea::vertical().id_salt("archive_body").max_height(height).show(ui,|ui| {
                            ui.add(egui::TextEdit::multiline(&mut text).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY).desired_rows(5));
                        });
                    }
                if let Some((seq,keep))=toggle { self.load(ctx,Request::Change(Change::Pin{seq,keep})); }
            });
        self.open = open;
    }
}

pub fn choice(ui: &mut egui::Ui, mode: &mut engine::context::Mode, group: bool) {
    ui.add_enabled_ui(group, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label("Contesto della conversazione");
            egui::ComboBox::from_id_salt(ui.next_auto_id())
                .selected_text(mode.label())
                .show_ui(ui, |ui| {
                    for value in engine::context::Mode::ALL {
                        ui.selectable_value(mode, value, value.label());
                    }
                });
        });
    });
}

pub fn context_panel(ui: &mut egui::Ui, job: &engine::Job) {
    let prepared = job
        .usage
        .iter()
        .rev()
        .filter(|c| c.context.is_some())
        .take(6)
        .collect::<Vec<_>>();
    if prepared.is_empty() {
        return;
    }
    ui.collapsing("Composizione del contesto",|ui| {
        ui.label("Byte UTF-8 e caratteri del testo preparato. Le componenti sono riconosciute per intestazione; il consumo del fornitore resta il dato autorevole.");
        for call in prepared {
            let context=call.context.as_ref().unwrap();
            ui.separator();
            ui.label(format!("{} · {} · {}",call.agent,call.provider,call.model));
            ui.label(format!("Stima input {} token / budget {} · riserva risposta {} · margine {}",
                context.input_estimate,context.input_budget,context.output_reserve,context.margin));
            ui.label(call.input.map_or_else(||"Input del fornitore: non disponibile".into(),|n|format!("Input del fornitore: {n} token")));
            ui.small(&context.capacity_source);
            ui.small(&context.method);
            if let Some(selection)=&context.selection {
                ui.label(format!("{} · cronologia: {} → {} byte UTF-8 · {} inclusi · {} recuperabili nell’archivio",
                    selection.mode.label(),selection.whole_bytes,selection.selected_bytes,selection.retained,selection.omitted));
                ui.small(&selection.reason);
                ui.small(format!("Preparazione {} µs · aggiunti {} · esclusi dalla vista {}",selection.preparation_us,selection.added_ids.len(),selection.removed_ids.len()));
            }
            egui::Grid::new(("context_parts",call.started_ms,&call.agent)).striped(true).show(ui,|ui| {
                ui.strong("Componente");ui.strong("Byte");ui.strong("Caratteri");ui.end_row();
                for (name,volume) in &context.components {
                    ui.label(name);ui.label(volume.bytes.to_string());ui.label(volume.characters.to_string());ui.end_row();
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_selected_body_remains_visible_with_fifty_rows_in_the_index() {
        let ctx = egui::Context::default();
        let body = ArchivedPost {
            seq: 1,
            post: engine::collaboration::Post {
                from: "Revisore".into(),
                to: "tutti".into(),
                text: "Dettaglio completo Ω".into(),
            },
        };
        let mut archive = Archive {
            open: true,
            job: "fixture".into(),
            rows: (1..=50)
                .map(|seq| ArchivedPost {
                    seq,
                    post: engine::collaboration::Post {
                        from: "Voce".into(),
                        to: "tutti".into(),
                        text: format!("Anteprima {seq}"),
                    },
                })
                .collect(),
            selected: Some((body, Provenance::default())),
            ..Default::default()
        };
        let mut visible = false;
        for _ in 0..3 {
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ctx| archive.show(ctx, false),
            );
            visible = frame.shapes.iter().any(|shape| {
                if let egui::Shape::Text(text) = &shape.shape {
                    text.galley.text().contains("Dettaglio completo Ω")
                        && shape.clip_rect.contains(text.pos)
                } else {
                    false
                }
            });
        }
        assert!(
            visible,
            "Il testo selezionato deve essere visibile senza scorrere tutte le cinquanta righe"
        );
    }
}
