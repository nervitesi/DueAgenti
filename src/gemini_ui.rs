//! Gemini in the form of the assignment: whether it reviews the meeting, with which model, and
//! how much of its quota is left. The choice stays for the next jobs.

use crate::engine::gemini::{self, Guest, Quota};
use eframe::egui::{self, Color32, RichText};
use std::sync::mpsc;

/// The quota left and the models of the account.
type Found = Result<(Quota, Vec<String>), String>;

#[derive(Default)]
pub struct GeminiUi {
    found: Option<Found>,
    asking: Option<mpsc::Receiver<Found>>,
    kept: Option<Guest>,
    error: Option<String>,
}

impl GeminiUi {
    pub fn line(&mut self, ui: &mut egui::Ui, guest: &mut Guest) {
        if let Some(found) = self.asking.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.asking = None;
            self.found = Some(found);
        }
        ui.horizontal_wrapped(|ui| {
            let changed = ui
                .checkbox(&mut guest.enabled, "Gemini revisore esterno nelle riunioni")
                .on_hover_text("Nella modalità Riunione Gemini legge la richiesta, la bozza e la chat intera e interviene tre volte: dopo i primi pareri, a metà e prima della decisione. Quel testo va ai server di Google: niente dati riservati. Non può aprire file né usare strumenti. Se la quota è finita la riunione va avanti senza.")
                .changed();
            if !guest.enabled {
                return;
            }
            if changed && self.found.is_none() {
                self.ask(ui.ctx(), guest);
            }
            let listed = match &self.found {
                Some(Ok((_, models))) if !models.is_empty() => models.clone(),
                _ => gemini::MODELS.map(str::to_owned).to_vec(),
            };
            egui::ComboBox::from_id_salt("gemini_model")
                .width(210.0)
                .selected_text(guest.model.as_str())
                .show_ui(ui, |ui| {
                    for model in listed {
                        ui.selectable_value(&mut guest.model, model.clone(), model);
                    }
                });
            if self.asking.is_some() {
                ui.spinner();
            } else if ui
                .button("Quota")
                .on_hover_text("Legge la quota rimasta, senza consumarla.")
                .clicked()
            {
                self.ask(ui.ctx(), guest);
            }
            match &self.found {
                Some(Ok((quota, _))) => {
                    let color = if quota.left < 0.2 {
                        Color32::YELLOW
                    } else {
                        Color32::from_rgb(125, 215, 203)
                    };
                    ui.label(RichText::new(quota.text()).small().color(color));
                }
                Some(Err(error)) => {
                    ui.label(RichText::new(error).small().color(Color32::LIGHT_RED));
                }
                None => {}
            }
        });
        if guest.enabled {
            ui.horizontal_wrapped(|ui| {
                ui.small("Programma");
                ui.add(
                    egui::TextEdit::singleline(&mut guest.program)
                        .hint_text("agy.exe, vuoto per cercarlo")
                        .desired_width(300.0),
                );
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if self.kept.as_ref() != Some(guest) {
            // The first time the choice is the saved one, or that of the job to resume.
            if self.kept.is_some() {
                self.error = guest
                    .keep()
                    .err()
                    .map(|error| format!("Scelta non salvata: {error:#}"));
            }
            self.kept = Some(guest.clone());
        }
    }

    fn ask(&mut self, ctx: &egui::Context, guest: &Guest) {
        let (tx, rx) = mpsc::channel();
        self.asking = Some(rx);
        let (ctx, guest) = (ctx.clone(), guest.clone());
        std::thread::spawn(move || {
            let found = gemini::quota(&guest)
                .map(|quota| (quota, gemini::models(&guest).unwrap_or_default()))
                .map_err(|error| format!("{error:#}"));
            let _ = tx.send(found);
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_shows_the_quota_and_stays_for_the_next_jobs() {
        crate::engine::test_storage();
        let mut guest = Guest::default();
        let mut window = GeminiUi {
            found: Some(Ok((
                Quota {
                    left: 0.953,
                    resets: "2026-12-17T23:43:30Z".into(),
                },
                vec!["gemini-4-hydrogen-high".into()],
            ))),
            ..GeminiUi::default()
        };
        let mut draw = |guest: &mut Guest| {
            let ctx = egui::Context::default();
            let frame = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| window.line(ui, guest));
            });
            frame
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(!draw(&mut guest).contains("95%"));
        guest.enabled = true;
        let text = draw(&mut guest);
        assert!(text.contains("resta il 95% della quota"), "{text}");
        assert!(text.contains("gemini-4-hydrogen-high"), "{text}");
        assert!(Guest::saved().enabled);
    }
}
