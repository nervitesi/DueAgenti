//! «In uso ora»: who takes part in the job at work, with the model each one really uses, where it
//! runs, its reasoning, its tokens and who is speaking. It reads the job and its chat, never the
//! choices of the form, which are for the next job.

use crate::{
    chat_ui::{self, Feed, color},
    engine::{
        self, Job, Role, Route, Status, WorkMode, chat::State, checkpoints::now_ms, suite::minutes,
    },
};
use eframe::egui::{self, Color32, RichText};

/// One participant of a job.
#[derive(Debug, PartialEq, Eq)]
struct Seat {
    name: &'static str,
    model: String,
    place: &'static str,
    reasoning: String,
}

/// The participants of a job: the group with its outside reviewers, or the roles of a team.
fn seats(job: &Job) -> Vec<Seat> {
    let settings = &job.settings;
    let seat = |name, role| {
        let local = settings.route(role) == Route::Local;
        Seat {
            name,
            model: settings.model_for(role).to_owned(),
            place: if local { "Mac" } else { "ChatGPT" },
            reasoning: if local {
                "massimo".into()
            } else {
                settings.reasoning_for(role).label().to_lowercase()
            },
        }
    };
    if !settings.mode.group() {
        return Role::ALL.map(|role| seat(role.label(), role)).into();
    }
    // The voices share the model of the Esecutore, the moderator has that of the Orchestratore.
    let mut seats = vec![
        seat("Moderatore", Role::Orchestrator),
        seat("Architetto", Role::Executor),
        seat("Costruttore", Role::Executor),
        seat("Revisore", Role::Executor),
    ];
    if settings.mode == WorkMode::Meeting {
        let outside = |name, model: &str, place, reasoning: &str| Seat {
            name,
            model: model.to_owned(),
            place,
            reasoning: reasoning.to_lowercase(),
        };
        if settings.gemini.enabled {
            seats.push(outside("Gemini", &settings.gemini.model, "Google", ""));
        }
        if settings.openrouter.enabled {
            seats.push(outside(
                "OpenRouter",
                &settings.openrouter.model,
                "OpenRouter",
                "",
            ));
        }
        if settings.luna.enabled {
            let effort = settings.luna.effort.label();
            seats.push(outside("Luna", engine::outside::LUNA, "ChatGPT", effort));
        }
    }
    seats
}

/// Whether a turn or a call of `agent`, such as «Revisore · gruppo», is of the participant `name`.
fn is(agent: &str, name: &str) -> bool {
    agent.split(" · ").next() == Some(name) && !agent.ends_with(" · formato")
}

/// The tokens of a participant. Calls before v0.34.0 do not say who made them: those of a role
/// held by one participant are still its own.
fn tokens(job: &Job, name: &str) -> u64 {
    let group = job.settings.mode.group();
    let calls: u64 = job
        .usage
        .iter()
        .filter(|call| {
            if call.agent.is_empty() {
                let role = if group && name == "Moderatore" {
                    "Orchestratore"
                } else {
                    name
                };
                is(&call.role, role)
            } else {
                is(&call.agent, name)
            }
        })
        .filter_map(|call| call.total)
        .sum();
    let outside = job
        .collaboration
        .as_ref()
        .and_then(|state| state.meeting.outside_tokens.get(name));
    calls + engine::metrics::legacy_outside(job, name, outside.copied().unwrap_or(0))
}

/// The tokens of the voices of a group that no call assigns to one of them.
fn shared(job: &Job) -> u64 {
    if !job.settings.mode.group() {
        return 0;
    }
    job.usage
        .iter()
        .filter(|call| call.agent.is_empty() && is(&call.role, Role::Executor.label()))
        .filter_map(|call| call.total)
        .sum()
}

/// A count of tokens as it is read at a glance.
pub fn count(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..1_000_000 => format!("{} mila", tokens / 1_000),
        _ => format!(
            "{},{} milioni",
            tokens / 1_000_000,
            tokens % 1_000_000 / 100_000
        ),
    }
}

/// How long ago, with the hours when there are any.
fn ago(ms: u64) -> String {
    match ms / 60_000 {
        0 => "meno di 1 min".into(),
        minutes @ 1..60 => format!("{minutes} min"),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// What a participant is doing, whether it is speaking, and the model of its last turn when it is
/// not the one of the job.
fn doing(job: &Job, feed: &Feed, seat: &Seat, now: u64) -> (String, bool, Option<String>) {
    if feed.job != job.id {
        return ("in attesa".into(), false, None);
    }
    let last = feed
        .by_agent
        .iter()
        .filter(|(agent, _)| is(agent, seat.name))
        .filter_map(|(_, turns)| turns.back())
        .max_by_key(|turn| turn.seq);
    let Some(turn) = last else {
        return ("non ha ancora parlato".into(), false, None);
    };
    let other = (!turn.model.is_empty() && turn.model != seat.model).then(|| turn.model.clone());
    match turn.state {
        State::Working => (
            format!("al lavoro da {}", minutes(now.saturating_sub(turn.started))),
            true,
            other,
        ),
        State::Interrupted => ("turno interrotto".into(), false, other),
        State::Done if turn.failed => ("ultima risposta mancata".into(), false, other),
        State::Done => (
            format!("ultimo turno {} fa", ago(now.saturating_sub(turn.ms))),
            false,
            other,
        ),
    }
}

/// A participant of the job as the phone shows it.
#[derive(Debug, serde::Serialize)]
pub struct Now {
    pub nome: String,
    pub modello: String,
    pub luogo: String,
    pub ragionamento: String,
    pub token: String,
    pub stato: String,
    pub parla: bool,
    pub colore: String,
}

/// The participants of the job, from its latest turns, as «In uso ora» shows them.
pub fn now(job: &Job, turns: &[engine::chat::Message]) -> Vec<Now> {
    let mut feed = Feed::default();
    feed.job.clone_from(&job.id);
    for turn in turns {
        feed.by_agent
            .entry(turn.agent.clone())
            .or_default()
            .push_back(turn.clone());
    }
    let now = now_ms();
    seats(job)
        .into_iter()
        .map(|seat| {
            let (stato, parla, other) = doing(job, &feed, &seat, now);
            let used = tokens(job, seat.name);
            let [r, g, b, _] = color(seat.name).to_array();
            Now {
                nome: seat.name.to_owned(),
                modello: other.unwrap_or(seat.model),
                luogo: seat.place.to_owned(),
                ragionamento: seat.reasoning,
                token: if used > 0 { count(used) } else { String::new() },
                stato,
                parla,
                colore: format!("#{r:02x}{g:02x}{b:02x}"),
            }
        })
        .collect()
}

/// The participants of the job, one below the other.
pub fn team(ui: &mut egui::Ui, job: &Job, feed: &Feed) {
    let now = now_ms();
    ui.heading("In uso ora");
    ui.label(RichText::new(job.settings.mode.label()).strong());
    for seat in seats(job) {
        let (state, working, other) = doing(job, feed, &seat, now);
        let color = color(seat.name);
        egui::Frame::new()
            .fill(Color32::from_rgb(20, 29, 44))
            .stroke(egui::Stroke::new(
                if working { 2.0_f32 } else { 1.0 },
                if working {
                    color
                } else {
                    Color32::from_rgb(45, 62, 88)
                },
            ))
            .corner_radius(8)
            .inner_margin(8)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(seat.name).strong().color(color));
                    let state = RichText::new(state).small();
                    ui.label(if working {
                        state.strong().color(color)
                    } else {
                        state.weak()
                    });
                });
                ui.label(RichText::new(&seat.model).strong().size(13.0));
                let mut line = seat.place.to_owned();
                if !seat.reasoning.is_empty() {
                    line.push_str(&format!(" · ragionamento {}", seat.reasoning));
                }
                let used = tokens(job, seat.name);
                if used > 0 {
                    line.push_str(&format!(" · {} token", count(used)));
                }
                ui.label(RichText::new(line).small());
                if let Some(model) = other {
                    ui.label(
                        RichText::new(format!("L'ultimo turno era con {model}"))
                            .small()
                            .color(Color32::YELLOW),
                    );
                }
            });
    }
    let shared = shared(job);
    if shared > 0 {
        ui.label(
            RichText::new(format!(
                "Altri {} token delle tre voci, registrati prima della v0.34.0 senza dire di chi.",
                count(shared)
            ))
            .small()
            .weak(),
        );
    }
}

/// How far the discussion of a meeting is.
pub fn round(job: &Job) -> Option<String> {
    let state = job.collaboration.as_ref()?;
    (job.settings.mode == WorkMode::Meeting && state.meeting.round > 0).then(|| {
        format!(
            "giro {} di {}",
            state.meeting.round,
            engine::collaboration::rounds_of(job)
        )
    })
}

/// The job that this window runs for the command line: what it is, where it is and how far.
pub fn job(ui: &mut egui::Ui, job: &Job, active: bool) {
    ui.heading(
        RichText::new(if active {
            "Lavoro in corso"
        } else if job.status == Status::Completed {
            "Lavoro concluso"
        } else {
            "Lavoro in pausa"
        })
        .size(24.0)
        .strong(),
    );
    let mut line = job.settings.mode.label().to_owned();
    if let Some(round) = round(job) {
        line.push_str(&format!(" · {round}"));
    }
    ui.label(RichText::new(line).strong().size(16.0));
    ui.label(job.status.label());
    ui.label(job.outcome_label());
    let unknown = job.usage.iter().filter(|call| call.total.is_none()).count();
    if unknown > 0 {
        ui.label(format!("{unknown} richieste con consumo sconosciuto"));
    }
    let folder = &job.settings.workspace;
    if ui
        .link(folder.display().to_string())
        .on_hover_text("Apre la cartella di lavoro")
        .clicked()
    {
        let _ = open::that_detached(folder);
    }
    let budget = match job.settings.gpt_token_budget {
        0 => "senza limite".to_owned(),
        limit => format!("su {}", count(limit)),
    };
    ui.label(format!(
        "Token GPT {} {budget} · token Mac {}",
        count(job.total_gpt_tokens()),
        count(job.local_tokens)
    ));
    egui::CollapsingHeader::new("Richiesta")
        .id_salt("richiesta_in_corso")
        .default_open(false)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("testo_richiesta_in_corso")
                .max_height(120.0)
                .show(ui, |ui| chat_ui::text(ui, &job.prompt));
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_ui::tests::turn;

    fn meeting() -> Job {
        let settings = serde_json::from_value(serde_json::json!({
            "roles": {"orchestrator": {"Model": "gpt-6.1-sol"}, "executor": "Local"},
            "workspace": "D:/riunione/lavoro", "base": "http://127.0.0.1:1/v1",
            "qwen": "qwen4-35b-a3b", "gpt": "gpt-6.2-astra", "effort": "", "max_reviews": 1,
            "allow_process": false, "allow_web": false, "mode": "meeting", "meeting_rounds": 30
        }))
        .unwrap();
        let mut job = Job::new("Che cosa proviamo?".into(), settings);
        job.settings.gemini.enabled = true;
        job.settings.luna.enabled = true;
        job
    }

    fn call(agent: &str, role: &str, total: u64) -> engine::metrics::ModelCall {
        serde_json::from_value(serde_json::json!({
            "model": "m", "provider": "Mac", "role": role, "agent": agent, "effort": "",
            "started_ms": 0, "total": total, "status": "Completata"
        }))
        .unwrap()
    }

    fn texts(frame: egui::FullOutput) -> String {
        frame
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn each_participant_shows_the_model_of_the_job_at_work() {
        crate::engine::test_storage();
        let mut job = meeting();
        job.usage = vec![
            call("", "Orchestratore", 1_500_000),
            call("Moderatore · gruppo", "Orchestratore", 100_000),
            call("", "Esecutore", 40_000),
            call("Architetto · gruppo", "Esecutore", 7_000),
            call("", "Luna · revisore esterno", 900),
        ];
        let mut state = engine::collaboration::State::default();
        state.meeting.round = 28;
        state.meeting.outside_tokens.insert("Gemini".into(), 75_622);
        job.collaboration = Some(state);
        let names: Vec<_> = seats(&job).iter().map(|seat| seat.name).collect();
        assert_eq!(
            names,
            [
                "Moderatore",
                "Architetto",
                "Costruttore",
                "Revisore",
                "Gemini",
                "Luna"
            ]
        );
        assert_eq!(tokens(&job, "Moderatore"), 1_600_000);
        assert_eq!(
            (tokens(&job, "Architetto"), tokens(&job, "Revisore")),
            (7_000, 0)
        );
        assert_eq!(
            (tokens(&job, "Luna"), tokens(&job, "Gemini")),
            (900, 75_622)
        );
        assert_eq!(shared(&job), 40_000);
        assert_eq!(
            (ago(59_000), ago(300_000)),
            ("meno di 1 min".into(), "5 min".into())
        );
        assert_eq!(ago(219 * 60_000), "3 h 39 min");

        let mut feed = Feed::default();
        feed.job.clone_from(&job.id);
        let mut speaking = turn(5, "Architetto · gruppo");
        speaking.state = State::Working;
        feed.by_agent
            .entry(speaking.agent.clone())
            .or_default()
            .push_back(speaking);
        let mut before = turn(3, "Moderatore · gruppo");
        before.model = "gpt-6.2-astra".into();
        feed.by_agent
            .entry(before.agent.clone())
            .or_default()
            .push_back(before);
        let ctx = egui::Context::default();
        let text = texts(ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                team(ui, &job, &feed);
            });
        }));
        for expected in [
            "gpt-6.1-sol",
            "qwen4-35b-a3b",
            "gpt-6-luna",
            "al lavoro da",
            "non ha ancora parlato",
            "1,6 milioni token",
            "L'ultimo turno era con gpt-6.2-astra",
            "Altri 40 mila token",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        let text = texts(ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| super::job(ui, &job, true));
        }));
        assert!(
            text.contains("Lavoro in corso") && text.contains("Riunione · giro 28 di 30"),
            "{text}"
        );
        assert!(
            text.contains("senza limite") && text.contains("riunione"),
            "{text}"
        );
    }

    #[test]
    fn a_team_shows_its_roles() {
        let mut job = meeting();
        job.settings.mode = WorkMode::Team;
        let seats = seats(&job);
        assert_eq!(seats.len(), Role::ALL.len());
        assert!(
            seats
                .iter()
                .any(|seat| seat.name == "Esecutore" && seat.place == "Mac")
        );
        assert_eq!(shared(&job), 0);
    }
}
