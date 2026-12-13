//! Finestra «Banco modelli Mac»: sceglie modelli e prove, avvia il banco in background e mostra
//! una matrice modello × prova con esiti e tempi.

use crate::engine::local_bench::{self, Config, Outcome, Probe};
use crate::provider::LocalModel;
use eframe::egui::{self, Color32, RichText};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

enum Update {
    Line(String),
    Done(Result<Outcome, String>),
}

pub struct BenchUi {
    pub open: bool,
    models: BTreeSet<String>,
    probes: BTreeSet<Probe>,
    repetitions: u32,
    record: bool,
    running: bool,
    stop: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Update>>,
    log: Vec<String>,
    outcome: Option<Outcome>,
    folder: Option<PathBuf>,
    error: String,
}

impl Default for BenchUi {
    fn default() -> Self {
        Self {
            open: false,
            models: BTreeSet::new(),
            probes: Probe::ALL
                .into_iter()
                .filter(|p| p.default_selected())
                .collect(),
            repetitions: 1,
            record: true,
            running: false,
            stop: Arc::new(AtomicBool::new(false)),
            rx: None,
            log: Vec::new(),
            outcome: None,
            folder: None,
            error: String::new(),
        }
    }
}

impl BenchUi {
    /// Shows the window. Returns true when the user asks to refresh the Mac catalog.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        base: &str,
        workspace: &Path,
        catalog: &[LocalModel],
        status: &str,
    ) -> bool {
        if !self.open {
            return false;
        }
        self.receive();
        if self.running {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let mut refresh = false;
        let mut open = self.open;
        egui::Window::new("Banco modelli Mac")
            .open(&mut open)
            .default_size([860.0, 660.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.label("Le stesse prove su ogni modello selezionato, con i parametri delle chiamate reali di DueAgenti. Le chiamate restano sul Mac: nessun token GPT.");
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Mac · {base}")).monospace());
                    if ui
                        .add_enabled(!self.running, egui::Button::new("Aggiorna catalogo"))
                        .clicked()
                    {
                        refresh = true;
                    }
                });
                if !status.is_empty() {
                    ui.label(RichText::new(status).color(Color32::GRAY));
                }
                ui.separator();
                ui.columns(2, |columns| {
                    columns[0].label(RichText::new("Modelli").strong());
                    if catalog.is_empty() {
                        columns[0].label("Catalogo vuoto: premi Aggiorna catalogo.");
                    }
                    for model in catalog {
                        let mut selected = self.models.contains(&model.id);
                        let label = match model.context_window() {
                            Some(window) => format!("{} · contesto {window}", model.id),
                            None => model.id.clone(),
                        };
                        if columns[0]
                            .add_enabled(!self.running, egui::Checkbox::new(&mut selected, label))
                            .changed()
                        {
                            if selected {
                                self.models.insert(model.id.clone());
                            } else {
                                self.models.remove(&model.id);
                            }
                        }
                    }
                    columns[1].label(RichText::new("Prove").strong());
                    for probe in Probe::ALL {
                        let mut selected = self.probes.contains(&probe);
                        if columns[1]
                            .add_enabled(
                                !self.running,
                                egui::Checkbox::new(&mut selected, probe.label()),
                            )
                            .on_hover_text(probe.description())
                            .changed()
                        {
                            if selected {
                                self.probes.insert(probe);
                            } else {
                                self.probes.remove(&probe);
                            }
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Ripetizioni");
                    ui.add_enabled(
                        !self.running,
                        egui::Slider::new(&mut self.repetitions, 1..=5),
                    );
                    ui.add_enabled(
                        !self.running,
                        egui::Checkbox::new(&mut self.record, "Registra in Consumi e confronti"),
                    );
                });
                let models: Vec<String> = catalog
                    .iter()
                    .filter(|m| self.models.contains(&m.id))
                    .map(|m| m.id.clone())
                    .collect();
                let workspace_ready = !workspace.as_os_str().is_empty() && workspace.is_dir();
                if !workspace_ready {
                    ui.colored_label(
                        Color32::LIGHT_RED,
                        "Scegli prima una cartella di lavoro: il banco salva lì BANCO.md e risultati.json.",
                    );
                }
                ui.horizontal(|ui| {
                    let ready = !self.running
                        && workspace_ready
                        && !models.is_empty()
                        && !self.probes.is_empty();
                    if ui
                        .add_enabled(ready, egui::Button::new("Avvia banco"))
                        .clicked()
                    {
                        self.start(ctx, base, workspace, models);
                    }
                    if self.running && ui.button("Ferma").clicked() {
                        self.stop.store(true, Ordering::Relaxed);
                        self.log.push(
                            "Arresto richiesto: il banco si ferma dopo la risposta in corso.".into(),
                        );
                    }
                    if self.running {
                        ui.spinner();
                    }
                    if let Some(folder) = &self.folder
                        && folder.join("BANCO.md").is_file()
                        && ui.link("Apri BANCO.md").clicked()
                    {
                        let _ = open::that(folder.join("BANCO.md"));
                    }
                });
                if !self.error.is_empty() {
                    ui.colored_label(Color32::LIGHT_RED, &self.error);
                }
                if let Some(outcome) = &self.outcome {
                    results(ui, outcome);
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("bench_log")
                    .stick_to_bottom(true)
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.label(RichText::new(line).monospace().size(12.0));
                        }
                    });
            });
        self.open = open;
        refresh
    }

    fn start(&mut self, ctx: &egui::Context, base: &str, workspace: &Path, models: Vec<String>) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let folder = workspace.join(format!("banco-mac-{stamp}"));
        let config = Config {
            base: base.to_owned(),
            models,
            probes: Probe::ALL
                .into_iter()
                .filter(|p| self.probes.contains(p))
                .collect(),
            repetitions: self.repetitions,
            folder: folder.clone(),
            record: self.record,
        };
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.running = true;
        self.stop = Arc::new(AtomicBool::new(false));
        self.log.clear();
        self.outcome = None;
        self.error.clear();
        self.folder = Some(folder);
        let (stop, ctx) = (self.stop.clone(), ctx.clone());
        std::thread::spawn(move || {
            let progress = |line: &str| {
                let _ = tx.send(Update::Line(line.to_owned()));
                ctx.request_repaint();
            };
            let result = local_bench::run(&config, &stop, &progress).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Update::Done(result));
            ctx.request_repaint();
        });
    }

    fn receive(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        loop {
            match rx.try_recv() {
                Ok(Update::Line(line)) => self.log.push(line),
                Ok(Update::Done(result)) => {
                    self.running = false;
                    match result {
                        Ok(outcome) => self.outcome = Some(outcome),
                        Err(error) => {
                            self.error = error;
                            // Results measured before the interruption are already on disk.
                            self.outcome = self.folder.as_ref().and_then(|folder| {
                                serde_json::from_slice(
                                    &std::fs::read(folder.join("risultati.json")).ok()?,
                                )
                                .ok()
                            });
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if self.running {
                        self.running = false;
                        self.error = "Il banco si è interrotto senza esito. Controlla risultati.json nella cartella.".into();
                    }
                    break;
                }
            }
        }
    }
}

/// Matrix of models × probes: passed runs, median time and a colour for the overall outcome.
fn results(ui: &mut egui::Ui, outcome: &Outcome) {
    let per_probe = local_bench::rows(outcome, true);
    let summary = local_bench::rows(outcome, false);
    let probes: Vec<Probe> = Probe::ALL
        .into_iter()
        .filter(|probe| per_probe.iter().any(|row| row.probe == Some(*probe)))
        .collect();
    ui.add_space(6.0);
    ui.label(RichText::new("Risultati").strong().size(16.0));
    egui::ScrollArea::horizontal()
        .id_salt("bench_results")
        .show(ui, |ui| {
            egui::Grid::new("bench_matrix")
                .striped(true)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Modello").strong());
                    for probe in &probes {
                        ui.label(RichText::new(probe.label()).strong())
                            .on_hover_text(probe.description());
                    }
                    ui.label(RichText::new("Totale").strong());
                    ui.label(RichText::new("Primo avvio").strong());
                    ui.end_row();
                    for total in &summary {
                        ui.label(&total.model);
                        for probe in &probes {
                            match per_probe
                                .iter()
                                .find(|row| row.model == total.model && row.probe == Some(*probe))
                            {
                                Some(row) => {
                                    ui.label(cell(row));
                                }
                                None => {
                                    ui.label("—");
                                }
                            }
                        }
                        ui.label(cell(total));
                        let warmup = outcome.warmups.iter().find(|w| w.model == total.model);
                        ui.label(warmup.map_or("—".to_owned(), |w| {
                            if w.ok {
                                local_bench::seconds(w.duration_ms)
                            } else {
                                "non riuscito".to_owned()
                            }
                        }));
                        ui.end_row();
                    }
                });
        });
}

fn cell(row: &local_bench::Row) -> RichText {
    let color = if row.passed == row.runs {
        Color32::from_rgb(105, 220, 165)
    } else if row.passed == 0 {
        Color32::LIGHT_RED
    } else {
        Color32::from_rgb(240, 200, 110)
    };
    RichText::new(format!(
        "{}/{} · {}",
        row.passed,
        row.runs,
        row.median_ms.map_or("n/d".to_owned(), local_bench::seconds)
    ))
    .color(color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::local_bench::{Trial, Warmup};

    #[test]
    fn bench_window_renders_without_network_and_with_results() {
        let root = tempfile::tempdir().unwrap();
        let catalog: Vec<LocalModel> = serde_json::from_value(serde_json::json!([
            {"id":"qwen3.8-flash-next","meta":{"n_ctx":65536}},
            {"id":"qwen4"}
        ]))
        .unwrap();
        let mut view = BenchUi {
            open: true,
            outcome: Some(Outcome {
                warmups: vec![Warmup {
                    model: "qwen4".into(),
                    duration_ms: 4200,
                    ok: true,
                    note: String::new(),
                }],
                trials: vec![Trial {
                    model: "qwen4".into(),
                    probe: Probe::Action,
                    round: 1,
                    passed: true,
                    duration_ms: 1800,
                    tokens: Some(64),
                    note: String::new(),
                }],
            }),
            ..Default::default()
        };
        view.models.insert("qwen4".into());
        let ctx = egui::Context::default();
        let mut refresh = true;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            refresh = view.show(ctx, "http://127.0.0.1:1/v1", root.path(), &catalog, "");
        });
        assert!(!refresh && !view.running && view.open);
        assert!(!view.probes.contains(&Probe::LongContext));
    }
}
