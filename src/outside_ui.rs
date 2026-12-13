//! OpenRouter and Luna in the form of the assignment, as outside reviewers of a meeting beside
//! Gemini: whether each takes part, with which model or reasoning, and the key of OpenRouter. The
//! choices stay for the next jobs.

use crate::{
    engine::{
        openrouter::{self, Guest, Quota},
        outside::Luna,
    },
    reasoning::Effort,
};
use eframe::egui::{self, Color32, RichText};
use std::sync::mpsc;

const GOOD: Color32 = Color32::from_rgb(125, 215, 203);

/// The free models, and the requests left when there is a key.
type Found = Result<(Vec<String>, Option<Quota>), String>;

#[derive(Default)]
pub struct OutsideUi {
    /// The key as it is typed: it is wiped as soon as it is saved.
    key: String,
    has_key: bool,
    /// Whether the line has already looked for the saved key.
    looked: bool,
    found: Option<Found>,
    asking: Option<mpsc::Receiver<Found>>,
    kept: Option<Guest>,
    kept_luna: Option<Luna>,
    error: Option<String>,
}

impl OutsideUi {
    pub fn openrouter(&mut self, ui: &mut egui::Ui, guest: &mut Guest) {
        self.read();
        ui.horizontal_wrapped(|ui| {
            let changed = ui
                .checkbox(&mut guest.enabled, "OpenRouter revisore esterno (modelli gratuiti)")
                .on_hover_text("Un modello gratuito legge la richiesta, la bozza e la chat intera e interviene negli stessi tre momenti di Gemini, senza leggere il parere degli altri revisori. Il testo va a OpenRouter e all'azienda del modello, che può conservarlo e usarlo per l'addestramento: niente dati riservati. DueAgenti chiama solo modelli gratuiti, mai a pagamento.")
                .changed();
            if !guest.enabled {
                return;
            }
            if changed && self.found.is_none() {
                self.ask(ui.ctx());
            }
            let listed = match &self.found {
                Some(Ok((models, _))) if !models.is_empty() => models.clone(),
                _ => openrouter::MODELS.map(str::to_owned).to_vec(),
            };
            egui::ComboBox::from_id_salt("openrouter_model")
                .width(300.0)
                .selected_text(guest.model.as_str())
                .show_ui(ui, |ui| {
                    for model in listed {
                        ui.selectable_value(&mut guest.model, model.clone(), model);
                    }
                });
            if !self.has_key {
                ui.label(
                    RichText::new("Manca la chiave: si salva nella riga «Chiave OpenRouter».")
                        .small()
                        .color(Color32::YELLOW),
                );
            }
        });
        if self.kept.as_ref() != Some(guest) {
            // The first time the choice is the saved one, or that of the job to resume.
            if self.kept.is_some() {
                self.note(guest.keep());
            }
            self.kept = Some(guest.clone());
        }
    }

    /// Takes the answer of OpenRouter when it arrives, and looks for the saved key the first time.
    fn read(&mut self) {
        if !self.looked {
            self.looked = true;
            self.has_key = openrouter::has_key();
        }
        if let Some(found) = self.asking.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.asking = None;
            self.found = Some(found);
        }
    }

    /// The key of OpenRouter: always in view, also while the agents work, so that the user sees
    /// whether it is saved. It stays for every later start.
    pub fn key(&mut self, ui: &mut egui::Ui) {
        self.read();
        self.key_line(ui);
        ui.horizontal_wrapped(|ui| match &self.found {
            Some(Ok((_, Some(quota)))) => {
                let color = if quota.left < 5 {
                    Color32::YELLOW
                } else {
                    GOOD
                };
                ui.label(RichText::new(quota.text()).small().color(color));
            }
            Some(Err(error)) => {
                ui.label(RichText::new(error).small().color(Color32::LIGHT_RED));
            }
            _ => {}
        });
        if let Some(error) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
    }

    fn key_line(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Chiave OpenRouter").strong());
            if self.has_key {
                ui.label(
                    RichText::new("Salvata e cifrata: resta anche dopo la chiusura.")
                        .small()
                        .color(GOOD),
                );
                if self.asking.is_some() {
                    ui.spinner();
                } else if ui
                    .button("Verifica")
                    .on_hover_text(
                        "Legge i modelli gratuiti e le richieste rimaste oggi. Non consuma nulla.",
                    )
                    .clicked()
                {
                    self.ask(ui.ctx());
                }
                if ui.button("Rimuovi la chiave").clicked() {
                    self.save_key(ui.ctx(), "");
                }
                return;
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.key)
                    .password(true)
                    .hint_text("Incolla qui la chiave sk-or-…")
                    .desired_width(300.0),
            );
            let ready = !self.key.trim().is_empty();
            if ui
                .add_enabled(ready, egui::Button::new("Salva la chiave"))
                .clicked()
            {
                let key = std::mem::take(&mut self.key);
                self.save_key(ui.ctx(), &key);
            }
            ui.hyperlink_to("Crea una chiave", "https://openrouter.ai/settings/keys");
            ui.hyperlink_to("Uso dei testi", "https://openrouter.ai/settings/privacy");
        });
    }

    fn save_key(&mut self, ctx: &egui::Context, key: &str) {
        self.note(openrouter::save_key(key));
        self.has_key = openrouter::has_key();
        self.found = None;
        if self.has_key {
            self.ask(ctx);
        }
    }

    fn note(&mut self, outcome: anyhow::Result<()>) {
        self.error = outcome.err().map(|error| format!("{error:#}"));
    }

    fn ask(&mut self, ctx: &egui::Context) {
        // The tests draw the window without the network.
        if cfg!(test) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.asking = Some(rx);
        let (ctx, has_key) = (ctx.clone(), self.has_key);
        std::thread::spawn(move || {
            let found = openrouter::models()
                .and_then(|models| {
                    let quota = if has_key { openrouter::quota()? } else { None };
                    Ok((models, quota))
                })
                .map_err(|error| format!("{error:#}"));
            let _ = tx.send(found);
            ctx.request_repaint();
        });
    }

    pub fn luna(&mut self, ui: &mut egui::Ui, luna: &mut Luna) {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut luna.enabled, "Luna revisore esterno (ChatGPT)")
                .on_hover_text("GPT‑6 Luna, piccolo ed economico, interviene negli stessi tre momenti. Usa il tuo accesso a ChatGPT: i suoi token contano nel budget GPT dell'incarico.");
            if luna.enabled {
                egui::ComboBox::from_id_salt("luna_effort")
                    .selected_text(luna.effort.label())
                    .show_ui(ui, |ui| {
                        for level in Effort::ALL {
                            ui.selectable_value(&mut luna.effort, level, level.label());
                        }
                    });
            }
        });
        if self.kept_luna.as_ref() != Some(luna) {
            if self.kept_luna.is_some() {
                self.note(luna.keep());
            }
            self.kept_luna = Some(luna.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choices_stay_and_the_key_is_never_drawn() {
        crate::engine::test_storage();
        let mut window = OutsideUi::default();
        let (mut guest, mut luna) = (Guest::default(), Luna::default());
        let draw = |window: &mut OutsideUi, guest: &mut Guest, luna: &mut Luna| {
            let ctx = egui::Context::default();
            let frame = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    window.key(ui);
                    window.openrouter(ui, guest);
                    window.luna(ui, luna);
                });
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
        let text = draw(&mut window, &mut guest, &mut luna);
        // The line of the key is there before OpenRouter takes part.
        assert!(text.contains("Chiave OpenRouter"), "{text}");
        assert!(
            text.contains("OpenRouter") && !text.contains("nemotron"),
            "{text}"
        );
        (guest.enabled, luna.enabled, luna.effort) = (true, true, Effort::High);
        window.has_key = false;
        window.key = "sk-or-v1-segretissima".into();
        window.found = Some(Ok((
            vec![],
            Some(Quota {
                left: 38,
                limit: 50,
            }),
        )));
        let text = draw(&mut window, &mut guest, &mut luna);
        assert!(
            text.contains("nemotron-3-ultra") && text.contains("restano 38"),
            "{text}"
        );
        assert!(text.contains("Manca la chiave"), "{text}");
        assert!(
            text.contains("Alto") && !text.contains("segretissima"),
            "{text}"
        );
        assert!(Guest::saved().enabled);
        // A saved key is found again by a window opened later.
        let saved = OutsideUi {
            has_key: true,
            looked: true,
            ..Default::default()
        };
        let mut later = saved;
        let text = draw(&mut later, &mut guest, &mut luna);
        assert!(
            text.contains("Salvata e cifrata") && !text.contains("Manca la chiave"),
            "{text}"
        );
        assert_eq!(Luna::saved(), luna);
    }
}
