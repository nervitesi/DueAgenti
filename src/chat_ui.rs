//! Pannello «Chat degli agenti»: segue la conversazione più recente, cioè l'incarico i cui agenti
//! hanno parlato per ultimi, e la aggiorna in diretta. Vale per gli incarichi della finestra, per
//! quelli della suite e per l'analisi della squadra. La stessa conversazione alimenta la finestra
//! «Agenti».

use crate::engine::{
    chat::{self, Message, State},
    checkpoints::now_ms,
    collaboration,
    suite::minutes,
};
use eframe::egui::{self, Color32, RichText};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// Turns kept for the panel; older ones stay in the database and in the suite's files.
const SHOWN: usize = 200;
/// Turns kept for each agent, for its chat in the agents' window.
const PER_AGENT: usize = 80;
/// Characters of a reply shown before «Risposta completa».
const PREVIEW: usize = 1200;

/// The conversation being followed, shared by the panel and the agents' window.
#[derive(Default)]
pub struct Feed {
    pub job: String,
    pub prompt: String,
    /// When the job's first turn started: the times «dopo …» count from here.
    pub start: u64,
    /// Turns of the job read so far.
    pub total: usize,
    /// The latest turns of the job, oldest first.
    pub turns: VecDeque<Message>,
    /// The latest turns of each agent, oldest first.
    pub by_agent: BTreeMap<String, VecDeque<Message>>,
    checked: Option<Instant>,
}

pub type SharedFeed = Arc<Mutex<Feed>>;

pub fn lock(feed: &SharedFeed) -> MutexGuard<'_, Feed> {
    feed.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Feed {
    /// Adds the turns read from the database: new ones at the end, turns read again in place.
    /// Another job speaking now starts the conversation over.
    fn merge(&mut self, job: &str, prompt: &str, new: Vec<Message>) {
        if job != self.job {
            *self = Feed {
                job: job.to_owned(),
                start: new.first().map_or(0, |turn| {
                    if turn.started > 0 {
                        turn.started
                    } else {
                        turn.ms
                    }
                }),
                checked: self.checked,
                ..Feed::default()
            };
        }
        self.prompt = prompt.to_owned();
        for turn in new {
            if upsert(&mut self.turns, turn.clone(), SHOWN) {
                self.total += 1;
            }
            upsert(
                self.by_agent.entry(turn.agent.clone()).or_default(),
                turn,
                PER_AGENT,
            );
        }
    }

    /// Where the next reading starts: from the first turn still working, whose reply is due, or
    /// from the last turn, whose recipient is known only when the next agent speaks.
    fn after(&self) -> i64 {
        let last = self.turns.back().map_or(0, |turn| turn.seq);
        self.turns
            .iter()
            .filter(|turn| turn.state == State::Working)
            .map(|turn| turn.seq)
            .chain([last])
            .min()
            .unwrap_or(0)
            - 1
    }

    /// Reads the database at most once per second. A busy database only delays the update.
    pub fn refresh(&mut self) {
        if self
            .checked
            .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.checked = Some(Instant::now());
        let Ok(Some((job, prompt))) = chat::latest() else {
            return;
        };
        let after = if job == self.job { self.after() } else { 0 };
        if let Ok(new) = chat::messages(&job, after) {
            self.merge(&job, &prompt, new);
        }
    }

    /// Whether an agent is working on a request right now.
    pub fn working(&self) -> bool {
        self.turns.iter().any(|turn| turn.state == State::Working)
    }
}

/// Puts a turn in its list: in place of the same turn read before, or at the end. Says whether
/// the turn is new.
fn upsert(list: &mut VecDeque<Message>, turn: Message, cap: usize) -> bool {
    if let Some(slot) = list.iter_mut().rev().find(|old| old.seq == turn.seq) {
        *slot = turn;
        return false;
    }
    list.push_back(turn);
    if list.len() > cap {
        list.pop_front();
    }
    true
}

#[derive(Default)]
pub struct ChatUi {
    feed: SharedFeed,
}

impl ChatUi {
    /// The conversation, for the agents' window.
    pub fn feed(&self) -> SharedFeed {
        Arc::clone(&self.feed)
    }

    pub fn show(&mut self, ctx: &egui::Context, busy: bool) {
        let mut feed = lock(&self.feed);
        feed.refresh();
        let fast = busy || feed.working();
        ctx.request_repaint_after(Duration::from_secs(if fast { 1 } else { 3 }));
        egui::TopBottomPanel::bottom("agent_chat")
            .resizable(true)
            .default_height(320.0)
            .min_height(120.0)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Chat degli agenti").size(17.0).strong());
                    if !feed.prompt.is_empty() {
                        ui.label(RichText::new(clipped(&feed.prompt, 110)).weak());
                    }
                    ui.label(format!("{} messaggi", feed.total));
                });
                egui::ScrollArea::vertical()
                    .id_salt("agent_chat_messages")
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if feed.turns.is_empty() {
                            ui.label("Quando parte un compito, qui compaiono i messaggi che ogni agente riceve e le sue risposte.");
                        }
                        let now = now_ms();
                        for message in &feed.turns {
                            bubble(ui, message, feed.start, now);
                        }
                    });
            });
    }
}

/// One turn: who spoke, from whom and to whom, what it received (on request) and its reply.
fn bubble(ui: &mut egui::Ui, message: &Message, start: u64, now: u64) {
    let color = color(&message.agent);
    egui::Frame::new()
        .fill(Color32::from_rgb(20, 29, 44))
        .stroke(egui::Stroke::new(
            if message.state == State::Working {
                2.0_f32
            } else {
                1.0
            },
            color,
        ))
        .corner_radius(8)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&message.agent).strong().color(color));
                ui.label(
                    RichText::new(format!(
                        "{} · {} · dopo {}",
                        message.place,
                        message.model,
                        minutes(message.ms.saturating_sub(start))
                    ))
                    .weak(),
                );
                route(ui, message);
                if message.failed {
                    ui.label(
                        RichText::new("senza risposta").color(Color32::from_rgb(255, 128, 128)),
                    );
                }
            });
            if !message.instructions.is_empty() {
                egui::CollapsingHeader::new("Istruzioni del ruolo")
                    .id_salt(("istruzioni", message.seq))
                    .show(ui, |ui| text(ui, &message.instructions));
            }
            egui::CollapsingHeader::new("Cosa ha ricevuto")
                .id_salt(("ricevuto", message.seq))
                .show(ui, |ui| text(ui, &message.received));
            match message.state {
                State::Working => {
                    ui.label(
                        RichText::new(format!(
                            "Sta lavorando · {}",
                            minutes(now.saturating_sub(message.started))
                        ))
                        .strong()
                        .color(color),
                    );
                }
                State::Interrupted => {
                    ui.label(RichText::new(INTERRUPTED).weak());
                }
                State::Done => reply(ui, message, PREVIEW, "pannello"),
            }
        });
}

pub use crate::engine::chat::{readable, works};

/// The reply of a finished turn: in plain words when it has them, with the raw text on request;
/// otherwise its beginning, with the whole reply on request.
pub fn reply(ui: &mut egui::Ui, message: &Message, preview: usize, salt: &str) {
    match readable(message) {
        Some(plain) => {
            ui.label(RichText::new(plain).size(13.5));
            egui::CollapsingHeader::new(RichText::new("Testo grezzo").small())
                .id_salt((salt, "grezzo", message.seq))
                .show(ui, |ui| text(ui, &collaboration::raw_reply(&message.reply)));
        }
        None => {
            text(ui, &clipped(&message.reply, preview));
            if message.reply.chars().count() > preview {
                egui::CollapsingHeader::new("Risposta completa")
                    .id_salt((salt, "risposta", message.seq))
                    .show(ui, |ui| text(ui, &message.reply));
            }
        }
    }
}

pub const INTERRUPTED: &str = "Interrotto: il processo che aspettava la risposta si è chiuso.";

/// «da …» and «a …», each in the colour of its agent. The default fonts have no arrow glyph.
pub fn route(ui: &mut egui::Ui, message: &Message) {
    if !message.sender.is_empty() {
        ui.label(
            RichText::new(format!("da {}", message.sender))
                .small()
                .color(color(&message.sender)),
        );
    }
    if !message.recipient.is_empty() {
        ui.label(
            RichText::new(format!("a {}", message.recipient))
                .small()
                .color(color(&message.recipient)),
        );
    }
}

pub fn text(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).monospace().size(12.0));
}

pub fn clipped(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut shown: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        shown.push('…');
    }
    shown
}

/// Each agent keeps its colour; GPT's specialist modes share one, and so do the format rewrites.
/// The voices of a group take the colours of the roles they stand for.
pub fn color(agent: &str) -> Color32 {
    if agent.ends_with(" · formato") || agent.starts_with("Revisore del formato") {
        return Color32::from_rgb(240, 140, 190);
    }
    if agent == chat::EVERYONE {
        return Color32::from_rgb(200, 200, 200);
    }
    if agent == chat::USER {
        return Color32::from_rgb(120, 190, 255);
    }
    let palette = [
        ("Orchestratore", Color32::from_rgb(190, 150, 255)),
        ("Moderatore", Color32::from_rgb(190, 150, 255)),
        ("Stratega", Color32::from_rgb(100, 210, 200)),
        ("Analista", Color32::from_rgb(100, 210, 200)),
        ("Architetto", Color32::from_rgb(100, 210, 200)),
        ("Esecutore", Color32::from_rgb(105, 220, 165)),
        ("Costruttore", Color32::from_rgb(105, 220, 165)),
        ("Verificatore", Color32::from_rgb(255, 185, 110)),
        ("Revisore", Color32::from_rgb(255, 185, 110)),
        ("Apprendimento", Color32::from_rgb(140, 193, 255)),
        ("Gemini", Color32::from_rgb(255, 130, 130)),
        ("OpenRouter", Color32::from_rgb(170, 215, 90)),
        ("Luna", Color32::from_rgb(235, 150, 215)),
    ];
    palette
        .iter()
        .find(|(name, _)| agent.starts_with(name))
        .map_or(Color32::from_rgb(240, 220, 120), |(_, color)| *color)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn actions_and_decisions_show_in_plain_words() {
        let mut action = turn(1, "Costruttore · gruppo");
        action.reply = r#"{"action":"read","path":"src/lib.rs"}"#.into();
        assert_eq!(readable(&action).as_deref(), Some("Legge src/lib.rs"));
        assert!(works("Esecutore") && works("Verificatore · formato"));
        // A voice speaks in its own words, even the Costruttore in the meeting.
        let mut voice = turn(2, "Costruttore · gruppo");
        voice.reply = "Parto dal modulo dati.".into();
        assert!(readable(&voice).is_none());
        let mut decision = turn(3, "Moderatore · gruppo");
        decision.reply = r#"{"decision":"done","summary":"Due moduli."}"#.into();
        assert_eq!(
            readable(&decision).as_deref(),
            Some("Decisione: chiude\n\nDue moduli.")
        );
        let mut opening = turn(4, "Moderatore · gruppo");
        opening.reply = "Decidiamo.\n@Architetto: come?".into();
        assert!(readable(&opening).is_none());
        // A reply still due, or failed, shows as it is.
        let mut working = action.clone();
        working.state = State::Working;
        assert!(readable(&working).is_none());
        let mut failed = action;
        failed.failed = true;
        assert!(readable(&failed).is_none());
    }

    pub(crate) fn turn(seq: i64, agent: &str) -> Message {
        Message {
            seq,
            ms: seq as u64 * 1000,
            started: seq as u64 * 1000 - 500,
            agent: agent.into(),
            place: "Mac".into(),
            model: "qwen4-35b-a3b".into(),
            instructions: String::new(),
            received: String::new(),
            reply: "READ lettera.txt".into(),
            failed: false,
            state: State::Done,
            sender: String::new(),
            recipient: String::new(),
        }
    }

    #[test]
    fn the_panel_follows_the_job_that_spoke_last_and_keeps_the_latest_turns() {
        let mut feed = Feed::default();
        feed.merge(
            "a",
            "Correggi la lettera",
            vec![turn(1, "Esecutore"), turn(2, "Verificatore")],
        );
        feed.merge("a", "Correggi la lettera", vec![turn(3, "Esecutore")]);
        assert_eq!(
            feed.turns.iter().map(|m| m.seq).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!((feed.start, feed.total), (500, 3));
        assert_eq!(feed.by_agent["Esecutore"].len(), 2);
        // Another job speaks: its conversation replaces the previous one.
        feed.merge("b", "Scrivi il riepilogo", vec![turn(7, "Orchestratore")]);
        assert_eq!((feed.job.as_str(), feed.turns.len()), ("b", 1));
        assert!(!feed.by_agent.contains_key("Esecutore"));
        feed.merge(
            "b",
            "Scrivi il riepilogo",
            (8..8 + SHOWN as i64)
                .map(|seq| turn(seq, "Esecutore"))
                .collect(),
        );
        assert_eq!(feed.turns.len(), SHOWN);
        assert_eq!(feed.turns.back().unwrap().seq, 7 + SHOWN as i64);
        assert_eq!(feed.total, SHOWN + 1);
        // Each agent keeps its own latest turns: the Orchestrator's single turn stays.
        assert_eq!(feed.by_agent["Esecutore"].len(), PER_AGENT);
        assert_eq!(feed.by_agent["Orchestratore"].len(), 1);
        assert_eq!(
            color("Verificatore · formato"),
            color("Revisore del formato")
        );
        assert_ne!(color("Verificatore · formato"), color("Verificatore"));
        assert_eq!(color("Verificatore · direttiva"), color("Verificatore"));
        assert_eq!(
            color("GPT · ricerca-piano"),
            Color32::from_rgb(240, 220, 120)
        );
        assert_eq!(clipped("abcdef", 3), "abc…");
    }

    #[test]
    fn a_working_turn_is_read_again_until_its_reply_arrives() {
        let mut feed = Feed::default();
        let mut working = turn(2, "Verificatore");
        working.state = State::Working;
        working.sender = "Esecutore".into();
        feed.merge("a", "", vec![turn(1, "Esecutore"), working.clone()]);
        assert!(feed.working());
        // The next reading starts again from the working turn.
        assert_eq!(feed.after(), 1);
        let mut first = turn(1, "Esecutore");
        first.recipient = "Verificatore".into();
        let mut done = working;
        done.state = State::Done;
        done.reply = "APPROVA".into();
        feed.merge("a", "", vec![first, done]);
        assert!(!feed.working());
        assert_eq!(feed.total, 2);
        assert_eq!(feed.turns[0].recipient, "Verificatore");
        assert_eq!(feed.by_agent["Verificatore"][0].reply, "APPROVA");
        // With nothing working, only the last turn is read again, for its recipient.
        assert_eq!(feed.after(), 1);
        assert_eq!(Feed::default().after(), -1);
    }
}
