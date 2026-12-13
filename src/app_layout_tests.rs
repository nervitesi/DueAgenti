//! Headless egui checks: logical sizes and application scaling, not physical Windows DPI tests.
use super::*;

fn visible_text(shapes: &[egui::epaint::ClippedShape], screen: egui::Rect, label: &str) -> bool {
    shapes.iter().any(|shape| {
        if let egui::epaint::Shape::Text(text) = &shape.shape {
            let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
            text.galley.job.text == label
                && screen.contains(rect.center())
                && shape.clip_rect.contains(rect.center())
        } else {
            false
        }
    })
}

#[test]
fn the_ordinary_piazza_action_bar_stays_visible_at_all_required_logical_sizes_scales_and_themes() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx);
    let dir = tempfile::tempdir().unwrap();
    let mut project = dir.path().canonicalize().unwrap();
    for i in 0..8 {
        project = project.join(format!("progetto lungo con spazi è Ω {i}"));
    }
    std::fs::create_dir_all(&project).unwrap();
    let mut job = engine::memory::tests::job();
    job.settings.workspace = project.clone();
    job.settings.mode = WorkMode::Piazza;
    job.settings.base = "DISABLED-NO-LOCAL".into();
    job.settings.gpt_token_budget = 0;
    job.settings.piazza = Some(engine::piazza::Config::manual(&job.settings));
    job.prompt = "Domanda scientifica Ω, codice Rust, emoji 🧪 e formula ∑x². ".repeat(90);
    app.workspace = project.to_string_lossy().into_owned();
    app.prompt = job.prompt.clone();
    app.settings = job.settings.clone();
    app.latest = Some(job);
    app.gpt.clear();
    assert!(!app.looking_gpt && !app.looking_local);
    for [width, height] in [[760.0, 540.0], [1360.0, 900.0], [2560.0, 1440.0]] {
        for scale in [1.25, 1.5, 2.0] {
            for theme in [egui::ThemePreference::Light, egui::ThemePreference::Dark] {
                ctx.set_theme(theme);
                ctx.set_pixels_per_point(scale);
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
                let mut last = None;
                for _ in 0..3 {
                    last = Some(ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| app.draw(ctx),
                    ));
                }
                let output = last.unwrap();
                for label in ["Avvia incarico", "Pausa", "Riprendi"] {
                    assert!(
                        visible_text(&output.shapes, screen, label),
                        "{label}: {width}x{height}, {scale}, {theme:?}"
                    );
                }
                assert_eq!(app.settings.gpt_token_budget, 0);
                assert_eq!(app.settings.base, "DISABLED-NO-LOCAL");
                assert!(!app.active && !app.looking_local && !app.looking_gpt);
                assert!(app.latest.as_ref().unwrap().usage.is_empty());
            }
        }
    }
}
