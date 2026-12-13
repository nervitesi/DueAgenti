//! The window of Gitea: the server, the access key, the repositories the agents see and what they
//! may do there. The choice of the repositories stays for the next jobs; the permission to write is
//! given job by job.

use crate::engine::gitea::{self, Access, Level, Repo};
use eframe::egui::{self, Color32, RichText};
use std::sync::mpsc;

const GOOD: Color32 = Color32::from_rgb(125, 215, 203);

#[derive(Default)]
pub struct GiteaUi {
    pub open: bool,
    /// The key as it is typed: it is wiped as soon as it is saved.
    key: String,
    has_key: bool,
    repos: Vec<Repo>,
    filter: String,
    note: Option<Result<String, String>>,
    asking: Option<mpsc::Receiver<Found>>,
    kept: Option<Access>,
}

/// The repositories of the server and, when there is a key, whether the server takes it.
type Found = Result<(Vec<Repo>, Option<Result<(), String>>), String>;

impl GiteaUi {
    /// What the job may do, in the form of the assignment.
    pub fn line(&mut self, ui: &mut egui::Ui, access: &mut Access) {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut access.enabled, "Usa Gitea in questo incarico")
                .on_hover_text("Gli agenti leggono i repository che scegli: file, ricerche già fatte, storia dei commit, rami e segnalazioni. Il testo letto arriva anche ai modelli GPT della squadra.");
            if ui.button("Gitea…").clicked() {
                self.open = true;
                self.has_key = gitea::has_key(&access.base);
                if self.repos.is_empty() {
                    self.ask(ui.ctx(), access);
                }
            }
            if access.enabled {
                let repos = if access.all {
                    "tutti i repository".to_owned()
                } else {
                    format!("{} repository", access.repos.len())
                };
                let color = if access.level == Level::Full {
                    Color32::YELLOW
                } else {
                    GOOD
                };
                ui.label(
                    RichText::new(format!("{repos} · {}", access.level.label().to_lowercase()))
                        .small()
                        .color(color),
                );
            }
        });
        self.keep(access);
    }

    /// Saves the choice for the next jobs when it changes.
    fn keep(&mut self, access: &Access) {
        if self.kept.as_ref() != Some(access) {
            // The first time the choice is the saved one, or that of the job to resume.
            if self.kept.is_some()
                && let Err(error) = access.keep()
            {
                self.note = Some(Err(format!("Scelta non salvata: {error:#}")));
            }
            self.kept = Some(access.clone());
        }
    }

    fn ask(&mut self, ctx: &egui::Context, access: &Access) {
        let (tx, rx) = mpsc::channel();
        self.asking = Some(rx);
        self.note = None;
        let (ctx, access) = (ctx.clone(), access.clone());
        std::thread::spawn(move || {
            let found = gitea::repositories(&access.base)
                .map(|repos| {
                    let probe = repos
                        .iter()
                        .find(|repo| repo.name == access.diary)
                        .or(repos.first());
                    let key = gitea::has_key(&access.base)
                        .then(|| {
                            probe.map(|repo| {
                                gitea::try_key(&access.base, &repo.name)
                                    .map_err(|error| format!("{error:#}"))
                            })
                        })
                        .flatten();
                    (repos, key)
                })
                .map_err(|error| format!("{error:#}"));
            let _ = tx.send(found);
            ctx.request_repaint();
        });
    }

    fn receive(&mut self) {
        let Some(found) = self.asking.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.asking = None;
        self.note = Some(match found {
            Err(error) => Err(error),
            Ok((repos, key)) => {
                let count = repos.len();
                self.repos = repos;
                match key {
                    None => Ok(format!("{count} repository visibili, senza chiave")),
                    Some(Ok(())) => Ok(format!("{count} repository visibili, chiave accettata")),
                    Some(Err(error)) => Err(format!("{count} repository visibili, ma: {error}")),
                }
            }
        });
    }

    pub fn show(&mut self, ctx: &egui::Context, access: &mut Access, working: bool) {
        self.receive();
        if !self.open {
            return;
        }
        let mut open = true;
        egui::Window::new("Gitea")
            .open(&mut open)
            .default_size([720.0, 640.0])
            .resizable(true)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("gitea_scroll")
                    .show(ui, |ui| {
                        if working {
                            ui.colored_label(
                                Color32::YELLOW,
                                "Un incarico è in corso: la scelta vale dal prossimo.",
                            );
                        }
                        ui.add_enabled_ui(!working, |ui| self.contents(ui, access));
                    });
            });
        self.open = open;
        if !open {
            self.key.clear();
        }
        self.keep(access);
    }

    fn contents(&mut self, ui: &mut egui::Ui, access: &mut Access) {
        ui.label(RichText::new("Indirizzo").strong());
        ui.horizontal(|ui| {
            if ui
                .add(egui::TextEdit::singleline(&mut access.base).desired_width(380.0))
                .changed()
            {
                self.repos.clear();
                self.note = None;
                self.has_key = gitea::has_key(&access.base);
            }
            if self.asking.is_some() {
                ui.spinner();
            } else if ui.button("Verifica").clicked() {
                self.ask(ui.ctx(), access);
            }
        });
        match &self.note {
            Some(Ok(text)) => {
                ui.colored_label(GOOD, text);
            }
            Some(Err(text)) => {
                ui.colored_label(Color32::LIGHT_RED, text);
            }
            None => {}
        }

        ui.separator();
        ui.label(RichText::new("Che cosa possono fare gli agenti").strong());
        for level in Level::ALL {
            ui.radio_value(&mut access.level, level, level.label())
                .on_hover_text(match level {
                    Level::Read => "Leggono e basta. Non serve la chiave per i repository pubblici.",
                    Level::Diary => "In più DueAgenti apre una segnalazione per l'incarico e ci scrive ogni tappa: ipotesi, prove, esiti, fallimenti e prossimo passo.",
                    Level::Full => "In più gli agenti fanno commit, creano rami, aprono, commentano e chiudono segnalazioni e propongono unioni.",
                });
        }
        if access.level == Level::Full {
            ui.indent("gitea_main", |ui| {
                ui.checkbox(&mut access.main, "Anche sul ramo principale")
                    .on_hover_text("Senza questa scelta gli agenti lavorano su un ramo dell'incarico e le unioni le fai tu. Nessuno può cancellare repository o rami, né riscrivere la storia.");
            });
        }
        if access.level != Level::Read {
            ui.small("Vale per un incarico: quando è completato si torna alla sola lettura.");
            if !self.has_key {
                ui.colored_label(Color32::YELLOW, "Per scrivere serve la chiave, qui sotto.");
            }
            egui::ComboBox::from_label("Diario nelle segnalazioni di")
                .width(320.0)
                .selected_text(if access.diary.is_empty() {
                    "nessun diario"
                } else {
                    access.diary.as_str()
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut access.diary, String::new(), "nessun diario");
                    let names: Vec<String> = if access.all {
                        self.repos.iter().map(|repo| repo.name.clone()).collect()
                    } else {
                        access.repos.clone()
                    };
                    for name in names {
                        ui.selectable_value(&mut access.diary, name.clone(), name);
                    }
                });
        }

        ui.separator();
        ui.label(RichText::new("Chiave di accesso").strong());
        if self.has_key {
            ui.horizontal(|ui| {
                ui.colored_label(GOOD, "Salvata e cifrata per il tuo utente di Windows.");
                if ui.button("Rimuovi").clicked() {
                    self.save_key(ui.ctx(), access, "");
                }
            });
        } else {
            ui.label("In Gitea: Impostazioni → Applicazioni → Genera nuovo token. Per il diario basta il permesso «issue» in lettura e scrittura; per il pieno accesso anche «repository».");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.key)
                        .password(true)
                        .hint_text("Incolla qui la chiave")
                        .desired_width(380.0),
                );
                let ready = !self.key.trim().is_empty();
                if ui.add_enabled(ready, egui::Button::new("Salva")).clicked() {
                    let key = std::mem::take(&mut self.key);
                    self.save_key(ui.ctx(), access, &key);
                }
            });
            if let Ok(page) = url::Url::parse(&access.base)
                .and_then(|base| base.join("user/settings/applications"))
            {
                ui.hyperlink_to("Apri la pagina delle chiavi", page.to_string());
            }
        }

        ui.separator();
        ui.label(RichText::new("Repository aperti agli agenti").strong());
        ui.checkbox(&mut access.all, "Tutti, anche quelli che creerai");
        if access.all {
            return;
        }
        // What was chosen stays in view even when the server does not answer.
        let mut names: Vec<(String, bool)> = self
            .repos
            .iter()
            .map(|repo| (repo.name.clone(), repo.private))
            .collect();
        for name in &access.repos {
            if !names.iter().any(|(known, _)| known == name) {
                names.push((name.clone(), false));
            }
        }
        if names.len() > 12 {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filtra")
                    .desired_width(240.0),
            );
        }
        let filter = self.filter.to_lowercase();
        for (name, private) in names {
            if !name.to_lowercase().contains(&filter) {
                continue;
            }
            let mut chosen = access.repos.contains(&name);
            let label = if private {
                format!("{name} · privato")
            } else {
                name.clone()
            };
            if ui.checkbox(&mut chosen, label).changed() {
                if chosen {
                    access.repos.push(name);
                } else {
                    access.repos.retain(|known| *known != name);
                    if access.diary == name {
                        access.diary.clear();
                    }
                }
            }
        }
    }

    fn save_key(&mut self, ctx: &egui::Context, access: &Access, key: &str) {
        match gitea::save_key(&access.base, key) {
            Ok(()) => {
                self.has_key = gitea::has_key(&access.base);
                self.ask(ctx, access);
            }
            Err(error) => self.note = Some(Err(format!("{error:#}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text drawn in one frame.
    fn drawn(window: &mut GiteaUi, access: &mut Access) -> String {
        fn texts(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Text(text) => {
                    out.push_str(text.galley.text());
                    out.push('\n');
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut out = String::new();
        for _ in 0..3 {
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 1600.0),
                    )),
                    ..Default::default()
                },
                |ctx| window.show(ctx, access, false),
            );
            out.clear();
            for shape in &frame.shapes {
                texts(&shape.shape, &mut out);
            }
        }
        out
    }

    #[test]
    fn the_window_says_what_the_agents_may_do() {
        crate::engine::test_storage();
        let mut access = Access {
            base: "http://127.0.0.1:1".into(),
            ..Access::default()
        };
        let mut window = GiteaUi {
            open: true,
            ..GiteaUi::default()
        };
        let text = drawn(&mut window, &mut access);
        assert!(
            text.contains("Solo lettura") && text.contains("Nervitesi/gguf-debugger"),
            "{text}"
        );
        assert!(!text.contains("Anche sul ramo principale"), "{text}");
        access.level = Level::Full;
        window.key = "segretissima".into();
        let text = drawn(&mut window, &mut access);
        assert!(text.contains("Anche sul ramo principale"), "{text}");
        assert!(text.contains("Per scrivere serve la chiave"), "{text}");
        // The key is never drawn in clear.
        assert!(!text.contains("segretissima"), "{text}");
        // The choice stays for the next jobs, the permission to write does not.
        access.repos.push("Nervitesi/altro".into());
        drawn(&mut window, &mut access);
        let saved = Access::saved();
        assert!(saved.repos.contains(&"Nervitesi/altro".to_owned()));
        assert_eq!(saved.level, Level::Read);
    }
}
