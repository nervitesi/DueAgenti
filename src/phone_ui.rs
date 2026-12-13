//! The window «Collegamento telefono»: the switch of the phone server, the address to open on the
//! phone, the code that pairs it, and the paired phones with the button that revokes each one. The
//! server is off at every start of DueAgenti.

use crate::{
    engine::{checkpoints::now_ms, suite::minutes},
    phone::{self, Phone, Server},
};
use eframe::egui::{self, Color32, RichText};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct PhoneUi {
    pub open: bool,
    server: Option<Server>,
    error: Option<String>,
    phones: Vec<Phone>,
    read: Option<Instant>,
}

impl PhoneUi {
    /// The button of the header, which says whether the server is on.
    pub fn button(&mut self, ui: &mut egui::Ui) {
        let text = if self.server.is_some() {
            RichText::new("Collegamento telefono · acceso").color(Color32::from_rgb(125, 215, 203))
        } else {
            RichText::new("Collegamento telefono")
        };
        if ui
            .selectable_label(self.open, text)
            .on_hover_text("Segui la chat e scrivi al gruppo dal telefono, attraverso Tailscale")
            .clicked()
        {
            self.open = !self.open;
        }
    }

    fn switch(&mut self, on: bool) {
        self.error = None;
        if on {
            match Server::start() {
                Ok(server) => self.server = Some(server),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        } else {
            self.server = None;
        }
    }

    pub fn window(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        if self
            .read
            .is_none_or(|read| read.elapsed() > Duration::from_secs(2))
        {
            self.read = Some(Instant::now());
            match phone::phones() {
                Ok(phones) => self.phones = phones,
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        let mut open = self.open;
        egui::Window::new("Collegamento telefono")
            .open(&mut open)
            .default_width(430.0)
            .show(ctx, |ui| self.contents(ui));
        self.open = open;
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        let mut on = self.server.is_some();
        if ui
            .checkbox(&mut on, RichText::new("Collegamento telefono").strong())
            .on_hover_text("Ascolta solo sull'indirizzo Tailscale di questo computer, porta 8790")
            .changed()
        {
            self.switch(on);
        }
        if let Some(server) = &self.server {
            ui.label("Apri sul telefono, con Tailscale acceso:");
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&server.address)
                        .monospace()
                        .size(18.0)
                        .strong(),
                );
                if ui.small_button("Copia").clicked() {
                    ui.ctx().copy_text(server.address.clone());
                }
            });
            ui.add_space(4.0);
            ui.label("Codice di abbinamento, da scrivere una volta sul telefono:");
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(server.code())
                        .monospace()
                        .size(24.0)
                        .strong()
                        .color(Color32::from_rgb(160, 218, 255)),
                );
                if ui
                    .small_button("Nuovo codice")
                    .on_hover_text("Il codice attuale non abbina più nessun telefono")
                    .clicked()
                {
                    server.renew();
                }
            });
            ui.label(
                RichText::new("Dopo cinque codici sbagliati il codice cambia da solo. Il codice cambia anche a ogni accensione; i telefoni già abbinati restano abbinati.")
                    .small()
                    .weak(),
            );
        } else {
            ui.label(RichText::new("Spento. Nessun telefono può leggere la chat.").weak());
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(Color32::LIGHT_RED));
        }
        ui.separator();
        ui.heading("Telefoni abbinati");
        if self.phones.is_empty() {
            ui.label(RichText::new("Nessuno").weak());
        }
        let now = now_ms();
        let mut revoked = None;
        for phone in &self.phones {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&phone.name).strong());
                ui.label(
                    RichText::new(format!(
                        "abbinato {} fa · visto {} fa",
                        minutes(now.saturating_sub(phone.paired_ms)),
                        minutes(now.saturating_sub(phone.seen_ms))
                    ))
                    .small()
                    .weak(),
                );
                if ui
                    .small_button("Revoca")
                    .on_hover_text(
                        "Il telefono non legge più nulla finché non viene abbinato di nuovo",
                    )
                    .clicked()
                {
                    revoked = Some(phone.id.clone());
                }
            });
        }
        if let Some(id) = revoked {
            match phone::revoke(&id) {
                Ok(()) => self.phones.retain(|phone| phone.id != id),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_starts_off() {
        crate::engine::test_storage();
        let mut ui = PhoneUi {
            open: true,
            ..PhoneUi::default()
        };
        let ctx = egui::Context::default();
        // A new window measures itself in its first frame and shows its contents from the second.
        let _ = ctx.run(egui::RawInput::default(), |ctx| ui.window(ctx));
        let frame = ctx.run(egui::RawInput::default(), |ctx| ui.window(ctx));
        let text: String = frame
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Spento") && text.contains("Telefoni abbinati"),
            "{text}"
        );
        assert!(ui.server.is_none());
    }
}
