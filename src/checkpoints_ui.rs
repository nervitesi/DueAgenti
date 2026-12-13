//! Sezione «Punti di ripristino» del pannello dei risultati: elenco dei punti dell'incarico, le
//! modifiche di ciascun punto e il ripristino dei file dopo una conferma che mostra cosa cambia.
//! Le operazioni git girano in background.

use crate::engine::{
    Job,
    checkpoints::{self, Change, Checkpoint, Kind, Plan},
};
use eframe::egui::{self, Color32, RichText};
use std::sync::mpsc;

enum Reply {
    Diff(Result<String, String>),
    Plan(Result<Plan, String>),
    Restored(Result<(Box<Job>, String), String>),
}

struct Diff {
    title: String,
    text: Option<Result<String, String>>,
}

struct Confirm {
    job: Box<Job>,
    commit: String,
    label: String,
    plan: Option<Result<Plan, String>>,
    restoring: bool,
}

pub struct CheckpointsUi {
    diff: Option<Diff>,
    confirm: Option<Confirm>,
    message: String,
    tx: mpsc::Sender<Reply>,
    rx: mpsc::Receiver<Reply>,
}

impl Default for CheckpointsUi {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            diff: None,
            confirm: None,
            message: String::new(),
            tx,
            rx,
        }
    }
}

const GREEN: Color32 = Color32::from_rgb(105, 220, 165);
const RED: Color32 = Color32::from_rgb(255, 128, 128);
const BLUE: Color32 = Color32::from_rgb(140, 193, 255);

impl CheckpointsUi {
    /// The list in the results panel. Restores are offered only while no job is running.
    pub fn list(&mut self, ui: &mut egui::Ui, job: &Job, active: bool) {
        if job.checkpoints.is_empty() {
            return;
        }
        ui.separator();
        egui::CollapsingHeader::new(format!(
            "Punti di ripristino · {}",
            job.checkpoints.len()
        ))
        .id_salt("punti_di_ripristino")
        .show(ui, |ui| {
            if active {
                ui.label(RichText::new("Il ripristino è disponibile a incarico fermo.").weak());
            }
            let now = checkpoints::now_ms();
            for point in job.checkpoints.iter().rev().take(40) {
                ui.group(|ui| {
                    ui.label(RichText::new(&point.label).strong());
                    let line = format!(
                        "{} · {}",
                        ago(point.at_ms, now),
                        checkpoints::describe(&point.changes, point.total)
                    );
                    let hover = hover_text(point);
                    let summary = ui.label(line);
                    if !hover.is_empty() {
                        summary.on_hover_text(hover);
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(point.total > 0, egui::Button::new("Modifiche"))
                            .clicked()
                        {
                            self.open_diff(ui.ctx(), job, point);
                        }
                        let free = !active && self.confirm.is_none();
                        if ui
                            .add_enabled(free, egui::Button::new("Ripristina"))
                            .on_hover_text("Riporta i file della cartella di lavoro a questo punto, dopo una conferma")
                            .clicked()
                        {
                            self.open_confirm(ui.ctx(), job, point);
                        }
                    });
                });
            }
        });
        if !self.message.is_empty() {
            ui.label(RichText::new(&self.message).color(BLUE));
        }
    }

    /// Windows and background replies. Returns the job after a restore, with the line to log.
    pub fn show(&mut self, ctx: &egui::Context, active: bool) -> Option<(Job, String)> {
        let mut restored = None;
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::Diff(text) => {
                    if let Some(diff) = &mut self.diff {
                        diff.text = Some(text);
                    }
                }
                Reply::Plan(plan) => {
                    if let Some(confirm) = &mut self.confirm {
                        confirm.plan = Some(plan);
                    }
                }
                Reply::Restored(Ok((job, line))) => {
                    self.confirm = None;
                    self.message = line.clone();
                    restored = Some((*job, line));
                }
                Reply::Restored(Err(error)) => {
                    if let Some(confirm) = &mut self.confirm {
                        confirm.restoring = false;
                        confirm.plan = Some(Err(error));
                    }
                }
            }
        }
        self.diff_window(ctx);
        self.confirm_window(ctx, active);
        restored
    }

    fn open_diff(&mut self, ctx: &egui::Context, job: &Job, point: &Checkpoint) {
        self.diff = Some(Diff {
            title: format!("Modifiche · {}", point.label),
            text: None,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        let (workspace, commit) = (job.settings.workspace.clone(), point.commit.clone());
        std::thread::spawn(move || {
            let text = checkpoints::changes_text(&workspace, &commit).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Reply::Diff(text));
            ctx.request_repaint();
        });
    }

    fn open_confirm(&mut self, ctx: &egui::Context, job: &Job, point: &Checkpoint) {
        self.message.clear();
        self.confirm = Some(Confirm {
            job: Box::new(job.clone()),
            commit: point.commit.clone(),
            label: point.label.clone(),
            plan: None,
            restoring: false,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        let (workspace, commit) = (job.settings.workspace.clone(), point.commit.clone());
        std::thread::spawn(move || {
            let plan = checkpoints::plan(&workspace, &commit).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Reply::Plan(plan));
            ctx.request_repaint();
        });
    }

    fn diff_window(&mut self, ctx: &egui::Context) {
        let Some(diff) = &self.diff else {
            return;
        };
        let mut open = true;
        egui::Window::new(diff.title.as_str())
            .id(egui::Id::new("modifiche_punto"))
            .open(&mut open)
            .default_size([780.0, 560.0])
            .resizable(true)
            .show(ctx, |ui| match &diff.text {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Lettura delle modifiche…");
                    });
                }
                Some(Err(error)) => {
                    ui.label(RichText::new(error).color(RED));
                }
                Some(Ok(text)) => {
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for line in text.lines().take(6000) {
                                let color = if line.starts_with("+++") || line.starts_with("---") {
                                    Color32::LIGHT_GRAY
                                } else if line.starts_with('+') {
                                    GREEN
                                } else if line.starts_with('-') {
                                    RED
                                } else if line.starts_with("@@") || line.starts_with("diff --git") {
                                    BLUE
                                } else {
                                    Color32::GRAY
                                };
                                ui.label(RichText::new(line).monospace().color(color));
                            }
                        });
                }
            });
        if !open {
            self.diff = None;
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context, active: bool) {
        let Some(confirm) = &mut self.confirm else {
            return;
        };
        let (mut open, mut start, mut cancel) = (true, false, false);
        egui::Window::new("Ripristina i file")
            .id(egui::Id::new("ripristino_punto"))
            .open(&mut open)
            .default_width(560.0)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label(format!(
                    "La cartella {} tornerà com'era al punto «{}».",
                    confirm.job.settings.workspace.display(),
                    confirm.label
                ));
                let mut ready = false;
                match &confirm.plan {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Confronto con i file attuali…");
                        });
                    }
                    Some(Err(error)) => {
                        ui.label(RichText::new(error).color(RED));
                    }
                    Some(Ok(plan)) if plan.changes.is_empty() => {
                        ui.label("I file coincidono già con questo punto: non c'è nulla da ripristinare.");
                    }
                    Some(Ok(plan)) => {
                        ui.label(RichText::new(summary(&plan.changes)).strong());
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                for change in plan.changes.iter().take(500) {
                                    let (verb, color) = verb(change.kind);
                                    ui.label(
                                        RichText::new(format!("{verb} · {}", change.path))
                                            .monospace()
                                            .color(color),
                                    );
                                }
                            });
                        if plan.conflicts.is_empty() {
                            ready = true;
                        } else {
                            ui.label(RichText::new(format!(
                                "Il ripristino sovrascriverebbe file che nessuna copia contiene, perché esclusi o ignorati: {}. Spostali o rinominali e riprova.",
                                plan.conflicts.join(", ")
                            )).color(RED));
                        }
                    }
                }
                ui.label(RichText::new("Prima del ripristino lo stato attuale viene salvato come nuovo punto, così puoi annullarlo. Restano intatti le cartelle di build e delle dipendenze, i file ignorati o oltre 50 MB e i progetti git annidati. Lo stato dell'incarico non torna indietro: alla ripresa le prove vengono raccolte di nuovo.").weak());
                ui.horizontal(|ui| {
                    let enabled = ready && !confirm.restoring && !active;
                    if ui
                        .add_enabled(enabled, egui::Button::new(RichText::new("Ripristina i file").strong()))
                        .clicked()
                    {
                        start = true;
                    }
                    if ui.add_enabled(!confirm.restoring, egui::Button::new("Annulla")).clicked() {
                        cancel = true;
                    }
                    if confirm.restoring {
                        ui.spinner();
                    }
                });
            });
        if start {
            confirm.restoring = true;
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            let (mut job, commit) = (confirm.job.clone(), confirm.commit.clone());
            std::thread::spawn(move || {
                let result = checkpoints::restore(&mut job, &commit)
                    .map(|line| (job, line))
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(Reply::Restored(result));
                ctx.request_repaint();
            });
        }
        if (!open || cancel) && !confirm.restoring {
            self.confirm = None;
        }
    }
}

fn verb(kind: Kind) -> (&'static str, Color32) {
    match kind {
        Kind::Added => ("ricreato", GREEN),
        Kind::Deleted => ("eliminato", RED),
        Kind::Modified => ("riportato", BLUE),
    }
}

fn summary(changes: &[Change]) -> String {
    let count = |kind| changes.iter().filter(|c| c.kind == kind).count();
    format!(
        "{} file ricreati, {} eliminati, {} riportati alla versione del punto",
        count(Kind::Added),
        count(Kind::Deleted),
        count(Kind::Modified)
    )
}

fn hover_text(point: &Checkpoint) -> String {
    let mut lines: Vec<String> = point
        .changes
        .iter()
        .take(30)
        .map(|change| {
            let mark = match change.kind {
                Kind::Added => '+',
                Kind::Modified => '~',
                Kind::Deleted => '-',
            };
            format!("{mark} {}", change.path)
        })
        .collect();
    if point.total > lines.len() {
        lines.push(format!("… altri {}", point.total - lines.len()));
    }
    if !point.skipped.is_empty() {
        lines.push(format!("Esclusi: {}", point.skipped.join(", ")));
    }
    lines.join("\n")
}

/// "adesso", "5 min fa", "3 h fa", "ieri", "4 giorni fa".
fn ago(at_ms: u64, now_ms: u64) -> String {
    let minutes = now_ms.saturating_sub(at_ms) / 60_000;
    match minutes {
        0 => "adesso".into(),
        1..60 => format!("{minutes} min fa"),
        60..1440 => format!("{} h fa", minutes / 60),
        1440..2880 => "ieri".into(),
        _ => format!("{} giorni fa", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_read_naturally() {
        let now = 10 * 86_400_000;
        assert_eq!(ago(now - 20_000, now), "adesso");
        assert_eq!(ago(now - 5 * 60_000, now), "5 min fa");
        assert_eq!(ago(now - 3 * 3_600_000, now), "3 h fa");
        assert_eq!(ago(now - 30 * 3_600_000, now), "ieri");
        assert_eq!(ago(now - 4 * 86_400_000, now), "4 giorni fa");
        assert_eq!(ago(now + 1000, now), "adesso");
    }

    #[test]
    fn checkpoint_list_and_windows_render() {
        let root = tempfile::tempdir().unwrap();
        let settings: crate::engine::Settings = serde_json::from_value(serde_json::json!({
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
        let mut job = Job::new("Prova".into(), settings);
        job.checkpoints.push(Checkpoint {
            commit: "0".repeat(40),
            label: "Punto verificato 1/2 · interfaccia".into(),
            at_ms: checkpoints::now_ms(),
            changes: vec![Change {
                kind: Kind::Modified,
                path: "src/main.rs".into(),
            }],
            total: 1,
            skipped: vec!["dati.bin (80 MB)".into()],
        });
        let mut view = CheckpointsUi {
            diff: Some(Diff {
                title: "Modifiche · prova".into(),
                text: Some(Ok("diff --git a/x b/x\n@@ -1 +1 @@\n-uno\n+due".into())),
            }),
            confirm: Some(Confirm {
                job: Box::new(job.clone()),
                commit: "0".repeat(40),
                label: "Punto verificato 1/2 · interfaccia".into(),
                plan: Some(Ok(Plan {
                    changes: vec![Change {
                        kind: Kind::Added,
                        path: "note.txt".into(),
                    }],
                    conflicts: vec!["app.log".into()],
                })),
                restoring: false,
            }),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut restored = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| view.list(ui, &job, false));
            restored = view.show(ctx, false);
        });
        assert!(restored.is_none() && view.diff.is_some() && view.confirm.is_some());
        assert_eq!(
            hover_text(&job.checkpoints[0]),
            "~ src/main.rs\nEsclusi: dati.bin (80 MB)"
        );
        assert_eq!(
            summary(&[Change {
                kind: Kind::Deleted,
                path: "a".into()
            }]),
            "0 file ricreati, 1 eliminati, 0 riportati alla versione del punto"
        );
    }
}
