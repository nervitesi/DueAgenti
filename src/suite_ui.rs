//! Finestra «Suite di collaudo»: sceglie gli incarichi, lancia la suite in background con la
//! squadra configurata e mostra esito degli agenti, verifica della suite, tempi e token.

use crate::engine::{
    Settings,
    suite::{self, Config, Run},
};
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
    Done(Result<Run, String>),
}

pub struct SuiteUi {
    pub open: bool,
    selected: BTreeSet<&'static str>,
    repetitions: u32,
    folder: String,
    running: bool,
    stop: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Update>>,
    log: Vec<String>,
    run: Option<Run>,
    error: String,
}

impl Default for SuiteUi {
    fn default() -> Self {
        Self {
            open: false,
            selected: suite::tasks()
                .iter()
                .filter(|task| task.default_selected())
                .map(|task| task.id)
                .collect(),
            repetitions: 1,
            folder: String::new(),
            running: false,
            stop: Arc::new(AtomicBool::new(false)),
            rx: None,
            log: Vec::new(),
            run: None,
            error: String::new(),
        }
    }
}

impl SuiteUi {
    /// A suite in progress uses the Mac and the GPT budget: the window keeps jobs from starting.
    pub fn running(&self) -> bool {
        self.running
    }

    pub fn show(&mut self, ctx: &egui::Context, settings: &Settings, workspace: &Path, busy: bool) {
        self.receive();
        if !self.open {
            return;
        }
        if self.folder.is_empty() && !workspace.as_os_str().is_empty() {
            self.folder = workspace
                .join("suite-collaudo")
                .to_string_lossy()
                .into_owned();
        }
        let mut open = true;
        egui::Window::new("Suite di collaudo")
            .open(&mut open)
            .default_size([900.0, 640.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.label("Incarichi reali e ripetibili, eseguiti dalla squadra configurata. A incarico finito la suite verifica il risultato con controlli propri, che gli agenti non vedono, e confronta il giro con il precedente.");
                ui.label(RichText::new("Consuma token GPT secondo i ruoli assegnati e richiede il Mac per i ruoli locali. Gli incarichi della suite compaiono in Consumi e confronti ma non diventano l'incarico da riprendere.").color(Color32::from_rgb(255, 205, 120)));
                ui.horizontal(|ui| {
                    ui.label("Cartella della suite");
                    ui.add_enabled(!self.running, egui::TextEdit::singleline(&mut self.folder).desired_width(460.0));
                    if ui.add_enabled(!self.running, egui::Button::new("Sfoglia")).clicked()
                        && let Some(folder) = rfd::FileDialog::new().pick_folder()
                    {
                        self.folder = folder.to_string_lossy().into_owned();
                    }
                });
                ui.label(RichText::new("Ogni giro crea una sottocartella; storico.json conserva tutti i giri per i confronti tra release.").weak());
                ui.separator();
                for task in suite::tasks() {
                    let mut chosen = self.selected.contains(task.id);
                    let label = if task.web {
                        format!("{} (ricerca web)", task.label)
                    } else {
                        task.label.to_owned()
                    };
                    if ui
                        .add_enabled(!self.running, egui::Checkbox::new(&mut chosen, label))
                        .on_hover_text(task.description)
                        .changed()
                    {
                        if chosen {
                            self.selected.insert(task.id);
                        } else {
                            self.selected.remove(task.id);
                        }
                    }
                }
                ui.horizontal(|ui| {
                    ui.label("Ripetizioni");
                    ui.add_enabled(!self.running, egui::Slider::new(&mut self.repetitions, 1..=3));
                });
                ui.label(format!("Modo · {}", settings.mode.label()))
                    .on_hover_text("Il modo scelto accanto ad Avvia incarico. Da riga di comando si sceglie con --modo.");
                ui.horizontal(|ui| {
                    let ready = !self.running && !busy && !self.selected.is_empty() && !self.folder.trim().is_empty();
                    if ui.add_enabled(ready, egui::Button::new(RichText::new("Avvia suite").strong())).clicked() {
                        self.start(ctx, settings);
                    }
                    if ui.add_enabled(self.running, egui::Button::new("Ferma")).on_hover_text("Mette in pausa l'incarico in corso e chiude la suite").clicked() {
                        self.stop.store(true, Ordering::Relaxed);
                    }
                    if self.running {
                        ui.spinner();
                    } else if busy {
                        ui.label("Attendi la fine dell'incarico in corso.");
                    }
                    if let Some(run) = &self.run
                        && ui.button("Apri SUITE.md").clicked()
                    {
                        let _ = open::that_detached(PathBuf::from(self.folder.trim()).join(&run.name).join("SUITE.md"));
                    }
                });
                if !self.error.is_empty() {
                    ui.label(RichText::new(&self.error).color(Color32::from_rgb(255, 128, 128)));
                }
                if let Some(run) = &self.run {
                    results(ui, run);
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("suite_log")
                    .max_height(180.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.label(RichText::new(line).monospace().size(12.0));
                        }
                    });
            });
        self.open = open;
    }

    fn start(&mut self, ctx: &egui::Context, settings: &Settings) {
        let config = Config {
            folder: PathBuf::from(self.folder.trim()),
            tasks: suite::tasks()
                .iter()
                .filter(|task| self.selected.contains(task.id))
                .map(|task| task.id.to_owned())
                .collect(),
            repetitions: self.repetitions,
            settings: settings.clone(),
        };
        self.running = true;
        self.error.clear();
        self.log.clear();
        self.run = None;
        self.stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let (stop, ctx) = (Arc::clone(&self.stop), ctx.clone());
        std::thread::spawn(move || {
            let line_tx = tx.clone();
            let line_ctx = ctx.clone();
            let progress = move |line: &str| {
                let _ = line_tx.send(Update::Line(line.to_owned()));
                line_ctx.request_repaint();
            };
            let result = suite::run(&config, &stop, &progress).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Update::Done(result));
            ctx.request_repaint();
        });
    }

    fn receive(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        while let Ok(update) = rx.try_recv() {
            match update {
                Update::Line(line) => {
                    self.log.push(line);
                    if self.log.len() > 300 {
                        self.log.drain(..self.log.len() - 300);
                    }
                }
                Update::Done(result) => {
                    self.running = false;
                    match result {
                        Ok(run) => self.run = Some(run),
                        Err(error) => self.error = error,
                    }
                }
            }
        }
    }
}

fn results(ui: &mut egui::Ui, run: &Run) {
    let accepted = run.results.iter().filter(|r| r.accepted).count();
    ui.label(
        RichText::new(format!(
            "{} · verifica della suite superata {accepted}/{}",
            run.name,
            run.results.len()
        ))
        .strong(),
    );
    egui::Grid::new("suite_results")
        .striped(true)
        .num_columns(9)
        .show(ui, |ui| {
            for title in [
                "Incarico",
                "Giro",
                "Agenti",
                "Verifica suite",
                "Tempo",
                "Token GPT",
                "Token Mac",
                "Azioni",
                "EDIT / WRITE",
            ] {
                ui.label(RichText::new(title).strong());
            }
            ui.end_row();
            for result in &run.results {
                let label = suite::tasks()
                    .iter()
                    .find(|task| task.id == result.task)
                    .map_or(result.task.as_str(), |task| task.label);
                ui.label(label);
                ui.label(result.round.to_string());
                ui.label(if result.completed {
                    "consegnato".to_owned()
                } else {
                    result.status.clone()
                });
                let (text, color) = if result.accepted {
                    ("superata", Color32::from_rgb(105, 220, 165))
                } else {
                    ("fallita", Color32::from_rgb(255, 128, 128))
                };
                let mut hover = result.note.clone();
                if !result.error.is_empty() {
                    hover.push_str(&format!("\nErrore: {}", result.error));
                }
                ui.label(RichText::new(text).color(color))
                    .on_hover_text(hover);
                ui.label(suite::minutes(result.wall_ms));
                ui.label(result.gpt_tokens.to_string());
                ui.label(result.local_tokens.to_string());
                ui.label(result.actions.to_string());
                ui.label(format!("{} / {}", result.edits, result.writes));
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::suite::TaskResult;

    #[test]
    fn suite_window_renders_with_results() {
        let root = tempfile::tempdir().unwrap();
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "roles": null,
            "workspace": root.path(),
            "base": "http://127.0.0.1:1/v1",
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": false,
            "allow_web": false
        }))
        .unwrap();
        let mut view = SuiteUi {
            open: true,
            run: Some(Run {
                name: "giro-20261207-140509".into(),
                version: "0.18.0".into(),
                results: vec![TaskResult {
                    task: "testo".into(),
                    round: 1,
                    completed: true,
                    accepted: true,
                    note: "quattro correzioni, nessun'altra modifica".into(),
                    wall_ms: 65_000,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!view.selected.contains("ricerca") && view.selected.contains("riparazione"));
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            view.show(ctx, &settings, root.path(), false);
        });
        assert!(view.open && !view.running());
        assert!(view.folder.ends_with("suite-collaudo"));
    }
}
