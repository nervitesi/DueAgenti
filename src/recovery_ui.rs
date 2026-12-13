use crate::{Event, engine};
use eframe::egui;
use std::sync::mpsc::Sender;

pub fn panel(ui: &mut egui::Ui, job: &engine::Job, active: bool, tx: &Sender<Event>) {
    let pending = engine::recovery::pending(job);
    if pending.is_empty() {
        return;
    }
    ui.group(|ui| {
        ui.label("Richieste con esito incerto");
        ui.label(
            "Controlla prima la chat. La richiesta precedente potrebbe essere stata consumata.",
        );
        for request in pending {
            ui.label(request.label());
            ui.add_enabled_ui(
                !active
                    && matches!(
                        job.status,
                        engine::Status::Paused | engine::Status::ReviewPending
                    ),
                |ui| {
                    let mut choice = None;
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(if request.draft {
                                "Mantieni la bozza precedente"
                            } else {
                                "Salta questa revisione"
                            })
                            .clicked()
                        {
                            choice = Some(false);
                        }
                        if ui.button("Ripeti alla ripresa").clicked() {
                            choice = Some(true);
                        }
                    });
                    if let Some(retry) = choice {
                        let (id, tx) = (job.id.clone(), tx.clone());
                        std::thread::spawn(move || {
                            let result = engine::recovery::resolve(&id, &request, retry)
                                .map(Box::new)
                                .map_err(|error| format!("{error:#}"));
                            let _ = tx.send(Event::Recovery(result));
                        });
                    }
                },
            );
        }
    });
}
