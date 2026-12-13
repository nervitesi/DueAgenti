//! Finestra «Agenti»: una chat per agente, tutte aperte insieme e collegate da linee fra chi passa
//! la parola e chi la riceve. L'agente al lavoro si illumina finché non arriva la risposta, e un
//! punto percorre la linea del messaggio su cui sta lavorando. La vista «Gruppo» mostra invece
//! tutti i messaggi in ordine, come una chat fra persone. È una finestra vera del sistema,
//! separata dalla principale, e segue la stessa conversazione del pannello in basso.

use crate::chat_ui::{self, Feed, SharedFeed, clipped, color};
use crate::engine::{
    chat::{self, EVERYONE, Message, State},
    checkpoints::now_ms,
    collaboration,
    suite::minutes,
};
use eframe::egui::{
    self, Align, Color32, Layout, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind,
    UiBuilder, pos2, vec2,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Turns shown in each chat.
const PER_CHAT: usize = 80;
/// Characters of a reply shown before «Risposta completa».
const PREVIEW: usize = 700;
const COLUMNS: usize = 4;
/// The selected turn and the passages around it.
const ACCENT: Color32 = Color32::from_rgb(110, 175, 255);
/// The last passage between two agents, and the message on its way.
const PASSAGE: Color32 = Color32::from_rgb(255, 150, 90);
const LINE: Color32 = Color32::from_rgb(96, 112, 140);

/// The agents' chats, in the order of the grid: two rows of four.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Analyst,
    Strategist,
    Orchestrator,
    Supervisor,
    Learning,
    Verifier,
    Executor,
    Format,
}

const NODES: [Node; 8] = [
    Node::Analyst,
    Node::Strategist,
    Node::Orchestrator,
    Node::Supervisor,
    Node::Learning,
    Node::Verifier,
    Node::Executor,
    Node::Format,
];

impl Node {
    /// The chat where a turn of `agent` appears.
    fn of(agent: &str) -> Self {
        if agent.ends_with(" · formato") {
            return Self::Format;
        }
        match agent.split(" · ").next().unwrap_or(agent) {
            "Analista della squadra" => Self::Analyst,
            // The voices of a group sit in the chats of the roles they stand for.
            "Stratega" | "Architetto" => Self::Strategist,
            // The user writes to the group, and the moderator takes the direction.
            "Orchestratore" | "Moderatore" | chat::USER => Self::Orchestrator,
            "Apprendimento" => Self::Learning,
            "Verificatore" | "Revisore" | "Gemini" | "OpenRouter" | "Luna" | "DueAgenti" => {
                Self::Verifier
            }
            "Esecutore" | "Costruttore" => Self::Executor,
            // GPT's specialist modes, and GPT's turns when there is no team.
            _ => Self::Supervisor,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Analyst => "Analista della squadra",
            Self::Strategist => "Stratega",
            Self::Orchestrator => "Orchestratore",
            Self::Supervisor => "Supervisore GPT",
            Self::Learning => "Apprendimento",
            Self::Verifier => "Verificatore",
            Self::Executor => "Esecutore",
            Self::Format => "Revisore del formato",
        }
    }

    /// What the agent does, shown until it speaks.
    fn hint(self) -> &'static str {
        match self {
            Self::Analyst => "Propone la squadra prima di un incarico.",
            Self::Strategist => "Prepara la strategia quando l'incarico la prevede.",
            Self::Orchestrator => "Divide l'incarico in tappe per l'Esecutore.",
            Self::Supervisor => {
                "Interviene con GPT per grafica, vettori e ricerca; senza squadra, per ogni revisione."
            }
            Self::Learning => "Scrive la lezione alla fine dell'incarico.",
            Self::Verifier => {
                "Giudica il lavoro dell'Esecutore, lo corregge e gli dà le direttive."
            }
            Self::Executor => "Lavora su file e comandi, tappa per tappa.",
            Self::Format => "Riscrive nel formato giusto le azioni non valide del Mac.",
        }
    }

    fn color(self) -> Color32 {
        color(self.title())
    }

    /// Row and column in the grid.
    fn slot(self) -> (usize, usize) {
        let index = NODES.iter().position(|node| *node == self).unwrap_or(0);
        (index / COLUMNS, index % COLUMNS)
    }
}

/// The lines between the chats.
#[derive(Debug, Default, PartialEq)]
struct Links {
    /// Each pair of agents that passed messages, in grid order, with whether a message went from
    /// the first to the second and from the second to the first.
    pairs: BTreeMap<(Node, Node), (bool, bool)>,
    /// The last passage between two chats, and whether its recipient is still working on it.
    last: Option<(Node, Node, bool)>,
}

fn add(pairs: &mut BTreeMap<(Node, Node), (bool, bool)>, from: Node, to: Node) {
    if from == to {
        return;
    }
    let directions = pairs.entry((from.min(to), from.max(to))).or_default();
    if from < to {
        directions.0 = true;
    } else {
        directions.1 = true;
    }
}

/// Whether a sender or a recipient is one agent with its own chat: a message to the whole group
/// draws no line.
fn one(agent: &str) -> bool {
    !agent.is_empty() && agent != EVERYONE
}

/// Every passage appears twice, as the recipient of a turn and as the sender of the next one:
/// both count, so a line stays even when one of the two turns is no longer kept.
fn links<'a>(turns: impl IntoIterator<Item = &'a Message>) -> Links {
    let mut links = Links::default();
    let mut last = i64::MIN;
    for turn in turns {
        let node = Node::of(&turn.agent);
        if one(&turn.sender) {
            let from = Node::of(&turn.sender);
            add(&mut links.pairs, from, node);
            if from != node && turn.seq > last {
                last = turn.seq;
                links.last = Some((from, node, turn.state == State::Working));
            }
        }
        if one(&turn.recipient) {
            add(&mut links.pairs, node, Node::of(&turn.recipient));
        }
    }
    links
}

/// The grid: two rows of four chats, with room between them for the lines.
fn layout(area: Rect) -> BTreeMap<Node, Rect> {
    const MARGIN: f32 = 14.0;
    const GAP_X: f32 = 44.0;
    const GAP_Y: f32 = 70.0;
    let width =
        ((area.width() - 2.0 * MARGIN - GAP_X * (COLUMNS - 1) as f32) / COLUMNS as f32).max(140.0);
    let height = ((area.height() - 2.0 * MARGIN - GAP_Y) / 2.0).max(140.0);
    NODES
        .iter()
        .map(|&node| {
            let (row, column) = node.slot();
            let min = pos2(
                area.left() + MARGIN + column as f32 * (width + GAP_X),
                area.top() + MARGIN + row as f32 * (height + GAP_Y),
            );
            (node, Rect::from_min_size(min, vec2(width, height)))
        })
        .collect()
}

/// Whether two chats face each other across a gap, so that a straight line joins them.
fn straight(a: Node, b: Node) -> bool {
    let ((row_a, column_a), (row_b, column_b)) = (a.slot(), b.slot());
    (row_a == row_b && column_a.abs_diff(column_b) == 1) || (column_a == column_b && row_a != row_b)
}

/// The line from chat `a` to chat `b`. Neighbours are joined straight across the gap; the others
/// run through the gap between the two rows at height `lane`, so the line never crosses a chat.
fn route(rects: &BTreeMap<Node, Rect>, a: Node, b: Node, lane: f32) -> Vec<Pos2> {
    let (rect_a, rect_b) = (rects[&a], rects[&b]);
    let ((row_a, column_a), (row_b, column_b)) = (a.slot(), b.slot());
    if row_a == row_b && column_a.abs_diff(column_b) == 1 {
        let y = rect_a.center().y;
        return if column_b > column_a {
            vec![pos2(rect_a.right(), y), pos2(rect_b.left(), y)]
        } else {
            vec![pos2(rect_a.left(), y), pos2(rect_b.right(), y)]
        };
    }
    if column_a == column_b && row_a != row_b {
        let x = rect_a.center().x;
        return if row_b > row_a {
            vec![pos2(x, rect_a.bottom()), pos2(x, rect_b.top())]
        } else {
            vec![pos2(x, rect_a.top()), pos2(x, rect_b.bottom())]
        };
    }
    // Each line leaves a chat on the side of the other chat, so lines to different chats part.
    let port =
        |rect: Rect, (row, column): (usize, usize), (other_row, other_column): (usize, usize)| {
            let shift = 0.13 * (other_column as f32 - column as f32)
                + if other_row == row { -0.04 } else { 0.04 };
            let x = rect.left() + rect.width() * (0.5 + shift).clamp(0.08, 0.92);
            pos2(x, if row == 0 { rect.bottom() } else { rect.top() })
        };
    let start = port(rect_a, (row_a, column_a), (row_b, column_b));
    let end = port(rect_b, (row_b, column_b), (row_a, column_a));
    vec![start, pos2(start.x, lane), pos2(end.x, lane), end]
}

/// One lane between the rows for each pair whose line runs there.
fn lanes(rects: &BTreeMap<Node, Rect>, links: &Links) -> BTreeMap<(Node, Node), f32> {
    let top = rects[&Node::Analyst].bottom();
    let bottom = rects[&Node::Learning].top();
    let routed: Vec<(Node, Node)> = links
        .pairs
        .keys()
        .copied()
        .filter(|&(a, b)| !straight(a, b))
        .collect();
    let count = routed.len() as f32;
    routed
        .into_iter()
        .enumerate()
        .map(|(index, pair)| {
            (
                pair,
                top + (bottom - top) * (index as f32 + 1.0) / (count + 1.0),
            )
        })
        .collect()
}

/// The line of a passage, from the chat that sends to the chat that receives.
fn path(
    rects: &BTreeMap<Node, Rect>,
    lanes: &BTreeMap<(Node, Node), f32>,
    from: Node,
    to: Node,
) -> Vec<Pos2> {
    let pair = (from.min(to), from.max(to));
    let lane = lanes
        .get(&pair)
        .copied()
        .unwrap_or_else(|| (rects[&Node::Analyst].bottom() + rects[&Node::Learning].top()) / 2.0);
    let mut points = route(rects, pair.0, pair.1, lane);
    if from > to {
        points.reverse();
    }
    points
}

/// The point at `fraction` of the way along a line.
fn along(points: &[Pos2], fraction: f32) -> Pos2 {
    let lengths: Vec<f32> = points.windows(2).map(|w| w[0].distance(w[1])).collect();
    let mut left = lengths.iter().sum::<f32>() * fraction.clamp(0.0, 1.0);
    for (segment, &length) in points.windows(2).zip(&lengths) {
        if left <= length && length > 0.0 {
            return segment[0] + (segment[1] - segment[0]) * (left / length);
        }
        left -= length;
    }
    points.last().copied().unwrap_or(Pos2::ZERO)
}

fn with_alpha(color: Color32, strength: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (255.0 * strength.clamp(0.0, 1.0)) as u8,
    )
}

fn arrow(painter: &egui::Painter, from: Pos2, tip: Pos2, color: Color32) {
    let direction = (tip - from).normalized();
    let side = vec2(-direction.y, direction.x) * 4.5;
    let back = tip - direction * 10.0;
    painter.add(Shape::convex_polygon(
        vec![tip, back + side, back - side],
        color,
        Stroke::NONE,
    ));
}

/// A line, with an arrow at each end that received a message.
fn paint_line(
    painter: &egui::Painter,
    points: &[Pos2],
    stroke: Stroke,
    forward: bool,
    backward: bool,
) {
    let count = points.len();
    if count < 2 {
        return;
    }
    painter.line(points.to_vec(), stroke);
    if forward {
        arrow(painter, points[count - 2], points[count - 1], stroke.color);
    }
    if backward {
        arrow(painter, points[1], points[0], stroke.color);
    }
}

/// The halo around the chat of an agent at work: it breathes while the agent thinks.
fn glow(painter: &egui::Painter, rect: Rect, color: Color32, time: f64) {
    let pulse = (0.5 + 0.5 * (time * 3.0).sin()) as f32;
    for ring in 1..=5 {
        let spread = ring as f32 * 2.6;
        let strength = (1.0 - ring as f32 / 6.0) * (0.25 + 0.55 * pulse);
        painter.rect_stroke(
            rect.expand(spread),
            10.0 + spread,
            Stroke::new(2.6_f32, with_alpha(color, strength)),
            StrokeKind::Outside,
        );
    }
}

#[derive(Default)]
struct View {
    /// Whether the window shows the group chat instead of one chat per agent.
    group: bool,
    /// The turn whose passage is shown: who handed it over and who received its reply.
    selected: Option<i64>,
    /// Turns to bring into view in their chats.
    scroll: Vec<i64>,
    /// Frames since `scroll` was set: two are enough for every chat to see it.
    scroll_age: u8,
    /// What the user is writing to the group, and what came of the last message sent.
    words: String,
    sent: String,
}

/// The turn that handed `turn` its message, and the turn that received its reply.
fn passage<'a>(feed: &'a Feed, turn: &Message) -> (Option<&'a Message>, Option<&'a Message>) {
    let before = feed
        .by_agent
        .get(&turn.sender)
        .and_then(|turns| turns.iter().rev().find(|old| old.seq < turn.seq));
    let after = feed
        .by_agent
        .get(&turn.recipient)
        .and_then(|turns| turns.iter().find(|new| new.seq > turn.seq));
    (before, after)
}

fn select(view: &mut View, feed: &Feed, turn: &Message, ctx: &egui::Context) {
    if view.selected == Some(turn.seq) {
        view.selected = None;
        view.scroll.clear();
        return;
    }
    view.selected = Some(turn.seq);
    let (before, after) = passage(feed, turn);
    view.scroll = before
        .into_iter()
        .chain(after)
        .map(|other| other.seq)
        .collect();
    view.scroll_age = 0;
    ctx.request_repaint();
}

/// What every chat needs to draw itself.
struct Scene<'a> {
    feed: &'a Feed,
    /// The selected turn and the turns of its passage, outlined.
    linked: Vec<i64>,
    now: u64,
    time: f64,
}

pub struct AgentsUi {
    open: Arc<AtomicBool>,
    feed: SharedFeed,
    view: Arc<Mutex<View>>,
}

impl AgentsUi {
    pub fn new(feed: SharedFeed) -> Self {
        Self {
            open: Arc::new(AtomicBool::new(false)),
            feed,
            view: Arc::default(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    pub fn set_open(&self, open: bool) {
        self.open.store(open, Ordering::Relaxed);
    }

    /// Shows the group chat, as a job of a group asks for it.
    pub fn show_group(&self) {
        self.view
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .group = true;
    }

    /// Keeps the window open: the main window calls it at every frame while it is open.
    pub fn show(&self, ctx: &egui::Context) {
        if !self.is_open() {
            return;
        }
        let (open, feed, view) = (
            Arc::clone(&self.open),
            Arc::clone(&self.feed),
            Arc::clone(&self.view),
        );
        ctx.show_viewport_deferred(
            egui::ViewportId::from_hash_of("finestra_agenti"),
            egui::ViewportBuilder::default()
                .with_title("Agenti · DueAgenti")
                .with_inner_size([1440.0, 900.0])
                .with_min_inner_size([960.0, 600.0]),
            move |ctx, class| {
                if ctx.input(|input| input.viewport().close_requested()) {
                    open.store(false, Ordering::Relaxed);
                    // The main window stops showing this one at its next frame.
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                    return;
                }
                let mut feed = chat_ui::lock(&feed);
                feed.refresh();
                let mut view = view.lock().unwrap_or_else(PoisonError::into_inner);
                if class == egui::ViewportClass::Embedded {
                    // Without separate windows, the same content stays inside the main one.
                    let mut still_open = true;
                    egui::Window::new("Agenti")
                        .open(&mut still_open)
                        .resizable(true)
                        .default_size([1100.0, 720.0])
                        .show(ctx, |ui| draw(ui, &feed, &mut view));
                    if !still_open {
                        open.store(false, Ordering::Relaxed);
                    }
                } else {
                    egui::CentralPanel::default().show(ctx, |ui| draw(ui, &feed, &mut view));
                }
                // Twenty frames a second move the halo and the message on its way smoothly;
                // otherwise once a second is enough to see new turns.
                ctx.request_repaint_after(if feed.working() {
                    Duration::from_millis(50)
                } else {
                    Duration::from_secs(1)
                });
            },
        );
    }
}

fn draw(ui: &mut egui::Ui, feed: &Feed, view: &mut View) {
    if view.group {
        let working = feed
            .turns
            .iter()
            .filter(|turn| turn.state == State::Working)
            .count();
        header(ui, feed, working, view);
        // Only a group reads what the user writes.
        if feed
            .by_agent
            .keys()
            .any(|agent| agent.ends_with(" · gruppo"))
        {
            egui::TopBottomPanel::bottom("scrivi_al_gruppo")
                .show_inside(ui, |ui| write_to_group(ui, feed, view));
        }
        group_chat(ui, feed, ui.input(|input| input.time));
        return;
    }
    if view.scroll_age >= 2 {
        view.scroll.clear();
    }
    let mut chats: BTreeMap<Node, Vec<&Message>> = BTreeMap::new();
    for (agent, turns) in &feed.by_agent {
        chats.entry(Node::of(agent)).or_default().extend(turns);
    }
    for turns in chats.values_mut() {
        turns.sort_by_key(|turn| turn.seq);
        let excess = turns.len().saturating_sub(PER_CHAT);
        turns.drain(..excess);
    }
    let links = links(feed.by_agent.values().flatten());
    let working = chats
        .values()
        .filter(|turns| {
            turns
                .last()
                .is_some_and(|turn| turn.state == State::Working)
        })
        .count();
    let selected = view.selected.and_then(|seq| {
        feed.by_agent
            .values()
            .flatten()
            .find(|turn| turn.seq == seq)
    });
    if selected.is_none() {
        view.selected = None;
    }
    let (before, after) = selected.map_or((None, None), |turn| passage(feed, turn));
    let scene = Scene {
        feed,
        linked: [selected, before, after]
            .into_iter()
            .flatten()
            .map(|turn| turn.seq)
            .collect(),
        now: now_ms(),
        time: ui.input(|input| input.time),
    };
    header(ui, feed, working, view);
    let area = ui.available_rect_before_wrap();
    ui.allocate_rect(area, Sense::hover());
    let rects = layout(area);
    let lanes = lanes(&rects, &links);
    for node in NODES {
        let turns = chats.get(&node).map_or(&[][..], Vec::as_slice);
        chat(ui, rects[&node], node, turns, &scene, view);
    }
    let painter = ui.painter();
    for (&(a, b), &(forward, backward)) in &links.pairs {
        paint_line(
            painter,
            &path(&rects, &lanes, a, b),
            Stroke::new(1.4_f32, LINE),
            forward,
            backward,
        );
    }
    if let Some((from, to, flowing)) = links.last {
        let points = path(&rects, &lanes, from, to);
        paint_line(painter, &points, Stroke::new(2.8_f32, PASSAGE), true, false);
        if flowing {
            let dot = along(&points, (scene.time % 1.4 / 1.4) as f32);
            painter.circle_filled(dot, 9.0, with_alpha(PASSAGE, 0.25));
            painter.circle_filled(dot, 5.0, PASSAGE);
        }
    }
    if let Some(turn) = selected {
        let node = Node::of(&turn.agent);
        let mut steps = Vec::new();
        if one(&turn.sender) {
            steps.push((Node::of(&turn.sender), node));
        }
        if one(&turn.recipient) {
            steps.push((node, Node::of(&turn.recipient)));
        }
        for (from, to) in steps.into_iter().filter(|(from, to)| from != to) {
            paint_line(
                painter,
                &path(&rects, &lanes, from, to),
                Stroke::new(2.8_f32, ACCENT),
                true,
                false,
            );
        }
    }
    if !view.scroll.is_empty() {
        view.scroll_age = view.scroll_age.saturating_add(1);
    }
}

fn header(ui: &mut egui::Ui, feed: &Feed, working: usize, view: &mut View) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Agenti")
                .size(24.0)
                .strong()
                .color(Color32::from_rgb(160, 218, 255)),
        );
        ui.selectable_value(&mut view.group, false, "Chat per agente")
            .on_hover_text("Una chat per agente, collegate da linee fra chi passa la parola");
        ui.selectable_value(&mut view.group, true, "Gruppo")
            .on_hover_text("Tutti i messaggi in ordine, come una chat fra persone");
        if feed.job.is_empty() {
            ui.label(
                RichText::new(
                    "Quando parte un compito, qui si vedono le chat di tutti gli agenti.",
                )
                .weak(),
            );
        } else {
            ui.label(RichText::new(clipped(&feed.prompt, 160)).weak());
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("{} interventi", feed.total));
        ui.label(
            RichText::new(match working {
                0 => "nessun agente al lavoro".to_owned(),
                1 => "1 agente al lavoro".to_owned(),
                count => format!("{count} agenti al lavoro"),
            })
            .strong(),
        );
        ui.separator();
        if view.group {
            ui.label(
                RichText::new("azioni e decisioni in parole semplici: il testo grezzo è a un clic")
                    .small()
                    .weak(),
            );
            return;
        }
        ui.label(
            RichText::new("bordo luminoso: sta lavorando")
                .small()
                .weak(),
        );
        ui.label(
            RichText::new(
                "linea arancio: ultimo passaggio, il punto è il messaggio in lavorazione",
            )
            .small()
            .color(PASSAGE),
        );
        ui.label(
            RichText::new("clic sull'ora di un messaggio: da chi arrivava e a chi è passato")
                .small()
                .color(ACCENT),
        );
    });
}

/// Where the user writes to the group: Enter sends, Shift and Enter start a new line.
fn write_to_group(ui: &mut egui::Ui, feed: &Feed, view: &mut View) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let box_width = (ui.available_width() - 110.0).max(200.0);
        let field = ui.add_sized(
            [box_width, 48.0],
            egui::TextEdit::multiline(&mut view.words)
                .desired_rows(2)
                .return_key(egui::KeyboardShortcut::new(
                    egui::Modifiers::SHIFT,
                    egui::Key::Enter,
                ))
                .hint_text("Scrivi al gruppo: una domanda o una direzione. Rispondono tutti."),
        );
        let enter = field.has_focus()
            && ui.input(|input| input.key_pressed(egui::Key::Enter) && !input.modifiers.shift);
        let ready = !view.words.trim().is_empty();
        let button = ui
            .add_enabled(ready, egui::Button::new("Invia").min_size(vec2(90.0, 48.0)))
            .on_hover_text("Invio manda il messaggio, Maiusc e Invio vanno a capo");
        if ready && (enter || button.clicked()) {
            view.sent = match chat::from_user(&feed.job, &view.words) {
                Ok(()) => {
                    view.words.clear();
                    if feed.working() {
                        "Inviato: il gruppo lo legge appena finisce il turno in corso.".into()
                    } else {
                        "Salvato: il gruppo è fermo e lo legge quando riprende.".into()
                    }
                }
                Err(error) => format!("Non inviato: {error:#}"),
            };
            field.request_focus();
        }
    });
    if !view.sent.is_empty() {
        ui.label(RichText::new(&view.sent).small().weak());
    }
    ui.add_space(4.0);
}

/// The group chat: every turn of the job in order, as in a chat among people. The voices speak in
/// their own words; an action of the agent at work takes one line.
fn group_chat(ui: &mut egui::Ui, feed: &Feed, time: f64) {
    let now = now_ms();
    egui::ScrollArea::vertical()
        .id_salt("chat_di_gruppo")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if feed.turns.is_empty() {
                ui.label(
                    RichText::new(
                        "Quando parte un compito, qui si vede la chat di gruppo: chi parla, a chi risponde e che cosa dice.",
                    )
                    .weak(),
                );
            }
            for turn in &feed.turns {
                group_message(ui, turn, feed.start, now, time);
            }
        });
}

/// The name of an agent without its function, such as «Architetto» for «Architetto · gruppo».
fn short(agent: &str) -> &str {
    agent.split(" · ").next().unwrap_or(agent)
}

/// One message of the group chat.
fn group_message(ui: &mut egui::Ui, turn: &Message, start: u64, now: u64, time: f64) {
    let color = color(&turn.agent);
    let when = format!("dopo {}", minutes(turn.ms.saturating_sub(start)));
    // An action of the agent at work is a line of its work, not a message to the others.
    if turn.state == State::Done
        && !turn.failed
        && chat_ui::works(&turn.agent)
        && collaboration::reply_is_action(&turn.reply)
        && let Some(plain) = chat_ui::readable(turn)
    {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(18.0);
            ui.label(
                RichText::new(short(&turn.agent))
                    .small()
                    .strong()
                    .color(color),
            );
            ui.label(RichText::new(plain).small());
            ui.label(RichText::new(when).small().weak());
        });
        ui.indent(("gruppo_azione", turn.seq), |ui| {
            egui::CollapsingHeader::new(RichText::new("testo grezzo").small().weak())
                .id_salt(("gruppo_grezzo", turn.seq))
                .show(ui, |ui| {
                    chat_ui::text(ui, &collaboration::raw_reply(&turn.reply))
                });
        });
        return;
    }
    egui::Frame::new()
        .fill(Color32::from_rgb(20, 29, 44))
        .stroke(Stroke::new(
            if turn.state == State::Working {
                2.0_f32
            } else {
                1.0
            },
            color.gamma_multiply(0.75),
        ))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_max_width(1100.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(short(&turn.agent))
                        .size(16.0)
                        .strong()
                        .color(color),
                );
                let place = if turn.model.is_empty() {
                    turn.place.clone()
                } else {
                    format!("{} · {}", turn.place, turn.model)
                };
                ui.label(RichText::new(place).small().weak());
                ui.label(RichText::new(&when).small().weak());
                if !turn.recipient.is_empty() {
                    ui.label(
                        RichText::new(format!("a {}", short(&turn.recipient)))
                            .small()
                            .color(chat_ui::color(&turn.recipient)),
                    );
                }
            });
            match turn.state {
                State::Working => {
                    ui.horizontal(|ui| {
                        pulse_dot(ui, color, time);
                        ui.label(
                            RichText::new(format!(
                                "sta scrivendo · {}",
                                minutes(now.saturating_sub(turn.started))
                            ))
                            .italics()
                            .color(color),
                        );
                    });
                }
                State::Interrupted => {
                    ui.label(RichText::new(chat_ui::INTERRUPTED).weak());
                }
                State::Done if turn.failed => {
                    ui.label(RichText::new(&turn.reply).color(Color32::from_rgb(255, 128, 128)));
                }
                State::Done => match chat_ui::readable(turn) {
                    Some(plain) => {
                        ui.label(RichText::new(plain).size(14.5));
                        egui::CollapsingHeader::new(RichText::new("testo grezzo").small().weak())
                            .id_salt(("gruppo_grezzo", turn.seq))
                            .show(ui, |ui| {
                                chat_ui::text(ui, &collaboration::raw_reply(&turn.reply))
                            });
                    }
                    None => {
                        ui.label(RichText::new(&turn.reply).size(14.5));
                    }
                },
            }
            // What a model received is there on request; DueAgenti's own messages received nothing.
            if turn.place != "DueAgenti" {
                egui::CollapsingHeader::new(RichText::new("che cosa ha ricevuto").small().weak())
                    .id_salt(("gruppo_ricevuto", turn.seq))
                    .show(ui, |ui| {
                        if !turn.instructions.is_empty() {
                            ui.label(RichText::new("Istruzioni del ruolo").small().strong());
                            chat_ui::text(ui, &turn.instructions);
                        }
                        chat_ui::text(ui, &turn.received);
                    });
            }
        });
    ui.add_space(4.0);
}

fn pulse_dot(ui: &mut egui::Ui, color: Color32, time: f64) {
    let (rect, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
    let strength = 0.45 + 0.55 * (0.5 + 0.5 * (time * 3.0).sin()) as f32;
    ui.painter()
        .circle_filled(rect.center(), 5.5, with_alpha(color, strength));
}

/// One agent's chat: its name, where it runs, what it is doing and its turns.
fn chat(
    ui: &mut egui::Ui,
    rect: Rect,
    node: Node,
    turns: &[&Message],
    scene: &Scene<'_>,
    view: &mut View,
) {
    let color = node.color();
    let last = turns.last().copied();
    let working = last.filter(|turn| turn.state == State::Working);
    let painter = ui.painter();
    painter.rect_filled(rect, 10.0, Color32::from_rgb(17, 25, 39));
    if working.is_some() {
        glow(painter, rect, color, scene.time);
    }
    let border = match (working, last) {
        (Some(_), _) => Stroke::new(2.6_f32, color),
        (None, Some(_)) => Stroke::new(1.2_f32, color.gamma_multiply(0.65)),
        (None, None) => Stroke::new(1.0_f32, Color32::from_rgb(52, 66, 88)),
    };
    painter.rect_stroke(rect, 10.0, border, StrokeKind::Inside);
    let inner = rect.shrink(12.0);
    let mut ui = ui.new_child(
        UiBuilder::new()
            .id_salt(("chat_agente", node.title()))
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    let clip = inner.intersect(ui.clip_rect());
    ui.set_clip_rect(clip);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(node.title())
                .size(15.5)
                .strong()
                .color(if last.is_some() {
                    color
                } else {
                    color.gamma_multiply(0.6)
                }),
        );
        if let Some(turn) = last {
            ui.label(
                RichText::new(format!("{} · {}", turn.place, turn.model))
                    .small()
                    .weak(),
            );
        }
    });
    match (working, last) {
        (Some(turn), _) => {
            ui.horizontal(|ui| {
                pulse_dot(ui, color, scene.time);
                ui.label(
                    RichText::new(format!(
                        "sta lavorando · {}",
                        minutes(scene.now.saturating_sub(turn.started))
                    ))
                    .strong()
                    .color(color),
                );
            });
        }
        (None, Some(turn)) if turn.state == State::Interrupted => {
            ui.label(RichText::new("interrotto prima della risposta").weak());
        }
        (None, Some(turn)) => {
            let ago = minutes(scene.now.saturating_sub(turn.ms));
            if turn.failed {
                ui.label(
                    RichText::new(format!("senza risposta · {ago} fa"))
                        .color(Color32::from_rgb(255, 128, 128)),
                );
            } else {
                ui.label(RichText::new(format!("ha risposto {ago} fa")).weak());
            }
        }
        (None, None) => {
            ui.label(RichText::new(node.hint()).weak());
        }
    }
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt(("chat_agente_turni", node.title()))
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(&mut ui, |ui| {
            for turn in turns {
                card(ui, turn, scene, view);
            }
        });
}

/// One turn in an agent's chat.
fn card(ui: &mut egui::Ui, turn: &Message, scene: &Scene<'_>, view: &mut View) {
    let stroke = if view.selected == Some(turn.seq) {
        Stroke::new(2.0_f32, ACCENT)
    } else if scene.linked.contains(&turn.seq) {
        Stroke::new(1.6_f32, ACCENT)
    } else {
        Stroke::new(0.8_f32, Color32::from_rgb(44, 60, 86))
    };
    let response = egui::Frame::new()
        .fill(Color32::from_rgb(24, 35, 53))
        .stroke(stroke)
        .corner_radius(6)
        .inner_margin(7)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let mode = turn
                    .agent
                    .split_once(" · ")
                    .map_or(String::new(), |(_, mode)| format!(" · {mode}"));
                let when = ui
                    .add(
                        egui::Label::new(
                            RichText::new(format!(
                                "dopo {}{mode}",
                                minutes(turn.ms.saturating_sub(scene.feed.start))
                            ))
                            .small()
                            .underline(),
                        )
                        .sense(Sense::click()),
                    )
                    .on_hover_text("Mostra da chi arrivava questo messaggio e a chi è passato");
                chat_ui::route(ui, turn);
                if when.clicked() {
                    select(view, scene.feed, turn, ui.ctx());
                }
            });
            if !turn.instructions.is_empty() {
                egui::CollapsingHeader::new("Istruzioni del ruolo")
                    .id_salt(("agenti_istruzioni", turn.seq))
                    .show(ui, |ui| chat_ui::text(ui, &turn.instructions));
            }
            egui::CollapsingHeader::new("Ha ricevuto")
                .id_salt(("agenti_ricevuto", turn.seq))
                .show(ui, |ui| chat_ui::text(ui, &turn.received));
            match turn.state {
                State::Working => {
                    ui.label(
                        RichText::new("sta lavorando…")
                            .italics()
                            .color(color(&turn.agent)),
                    );
                }
                State::Interrupted => {
                    ui.label(RichText::new(chat_ui::INTERRUPTED).weak());
                }
                State::Done if turn.failed => {
                    ui.label(
                        RichText::new(clipped(&turn.reply, PREVIEW))
                            .color(Color32::from_rgb(255, 128, 128)),
                    );
                }
                State::Done => chat_ui::reply(ui, turn, PREVIEW, "agenti"),
            }
        })
        .response;
    if view.scroll.contains(&turn.seq) {
        response.scroll_to_me(Some(Align::Center));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_ui::tests::turn;

    fn spoken(seq: i64, agent: &str, sender: &str, recipient: &str) -> Message {
        let mut message = turn(seq, agent);
        message.sender = sender.into();
        message.recipient = recipient.into();
        message
    }

    /// The box under the group chat: Shift and Enter start a line, Enter sends. The job of this
    /// feed is not saved, so the message comes back with the reason and stays in the box.
    #[test]
    fn enter_sends_what_the_user_wrote_and_shift_enter_starts_a_line() {
        crate::engine::test_storage();
        let ctx = egui::Context::default();
        let mut feed = Feed::default();
        feed.job = "incarico-che-non-esiste".into();
        let mut view = View::default();
        let mut frame = |events: Vec<egui::Event>, modifiers: egui::Modifiers| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 300.0))),
                events,
                modifiers,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| write_to_group(ui, &feed, &mut view));
            });
            (view.words.clone(), view.sent.clone())
        };
        let none = egui::Modifiers::NONE;
        let click = |pressed| egui::Event::PointerButton {
            pos: pos2(120.0, 35.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: none,
        };
        let enter = |modifiers| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        frame(vec![], none);
        frame(
            vec![egui::Event::PointerMoved(pos2(120.0, 35.0)), click(true)],
            none,
        );
        frame(vec![click(false)], none);
        frame(vec![egui::Event::Text("Prima riga".into())], none);
        let (words, sent) = frame(vec![enter(egui::Modifiers::SHIFT)], egui::Modifiers::SHIFT);
        assert_eq!((words.as_str(), sent.as_str()), ("Prima riga\n", ""));
        frame(vec![egui::Event::Text("seconda".into())], none);
        let (words, sent) = frame(vec![enter(none)], none);
        assert_eq!(words, "Prima riga\nseconda");
        assert!(sent.starts_with("Non inviato: L'incarico"), "{sent}");
    }

    #[test]
    fn each_turn_goes_to_the_chat_of_its_agent() {
        assert_eq!(Node::of("Esecutore"), Node::Executor);
        assert_eq!(Node::of("Verificatore · direttiva"), Node::Verifier);
        assert_eq!(
            Node::of("Verificatore · risposta all'Esecutore"),
            Node::Verifier
        );
        assert_eq!(Node::of("Verificatore · formato"), Node::Format);
        assert_eq!(Node::of("Orchestratore · formato"), Node::Format);
        assert_eq!(Node::of("GPT · ricerca-piano"), Node::Supervisor);
        assert_eq!(Node::of("Analista della squadra"), Node::Analyst);
        assert_eq!(Node::of("Apprendimento"), Node::Learning);
        assert_eq!(Node::Format.color(), color("Verificatore · formato"));
        assert_eq!(Node::Executor.slot(), (1, 2));
    }

    #[test]
    fn the_voices_of_a_group_sit_in_the_chats_of_their_roles() {
        assert_eq!(Node::of("Moderatore · gruppo"), Node::Orchestrator);
        assert_eq!(Node::of("Architetto · gruppo"), Node::Strategist);
        assert_eq!(Node::of("Costruttore · gruppo"), Node::Executor);
        assert_eq!(Node::of("Revisore · gruppo"), Node::Verifier);
        assert_eq!(Node::of("DueAgenti · controlli"), Node::Verifier);
        assert_eq!(color("Revisore · gruppo"), color("Verificatore"));
        assert_eq!(color("Moderatore · gruppo"), color("Orchestratore · capo"));
        assert_eq!(color("Costruttore · gruppo"), color("Esecutore"));
        assert_ne!(color("Revisore · gruppo"), Node::Format.color());
        assert_eq!(short("Architetto · gruppo"), "Architetto");
        assert_eq!(short("DueAgenti"), "DueAgenti");
        // A group job opens the window on the group chat.
        let agents = AgentsUi::new(Default::default());
        assert!(!agents.view.lock().unwrap().group);
        agents.show_group();
        assert!(agents.view.lock().unwrap().group);
    }

    #[test]
    fn a_message_to_the_whole_group_draws_no_line() {
        let turns = [
            spoken(
                1,
                "Architetto · gruppo",
                "Moderatore · gruppo",
                "Moderatore · gruppo",
            ),
            spoken(2, "Revisore · gruppo", EVERYONE, EVERYONE),
        ];
        let found = links(&turns);
        let pairs: Vec<&(Node, Node)> = found.pairs.keys().collect();
        assert_eq!(
            pairs,
            [&(
                Node::Strategist.min(Node::Orchestrator),
                Node::Strategist.max(Node::Orchestrator)
            )]
        );
        assert_eq!(color(EVERYONE), Color32::from_rgb(200, 200, 200));
        assert_eq!(short(EVERYONE), EVERYONE);
    }

    #[test]
    fn the_lines_join_who_passed_a_message_to_whom() {
        let mut working = spoken(6, "Verificatore", "Esecutore", "");
        working.state = State::Working;
        let turns = [
            spoken(1, "Orchestratore", "", "Esecutore"),
            spoken(2, "Esecutore", "Orchestratore", ""),
            spoken(3, "Esecutore", "", "Verificatore"),
            spoken(4, "Verificatore", "Esecutore", "Esecutore"),
            spoken(5, "Esecutore", "Verificatore", "Verificatore"),
            working,
        ];
        let found = links(&turns);
        assert_eq!(
            found.pairs.into_iter().collect::<Vec<_>>(),
            [
                ((Node::Orchestrator, Node::Executor), (true, false)),
                ((Node::Verifier, Node::Executor), (true, true)),
            ]
        );
        // The Verifier is working on the Executor's last message.
        assert_eq!(found.last, Some((Node::Executor, Node::Verifier, true)));
        // A passage inside the same chat draws no line.
        let directive = [spoken(1, "Verificatore · direttiva", "Verificatore", "")];
        assert_eq!(links(&directive), Links::default());
    }

    #[test]
    fn lines_cross_the_gaps_and_never_a_chat() {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 800.0));
        let rects = layout(area);
        // Neighbours in a row: straight across the gap.
        let line = route(&rects, Node::Verifier, Node::Executor, 0.0);
        assert_eq!(line.len(), 2);
        assert_eq!(
            line[0],
            pos2(
                rects[&Node::Verifier].right(),
                rects[&Node::Verifier].center().y
            )
        );
        assert_eq!(line[1].x, rects[&Node::Executor].left());
        // One above the other: straight down.
        let line = route(&rects, Node::Orchestrator, Node::Executor, 0.0);
        assert_eq!(
            line,
            [
                pos2(
                    rects[&Node::Orchestrator].center().x,
                    rects[&Node::Orchestrator].bottom()
                ),
                pos2(
                    rects[&Node::Executor].center().x,
                    rects[&Node::Executor].top()
                ),
            ]
        );
        // Far apart: through the gap between the rows, from edge to edge.
        let mut links = Links::default();
        add(&mut links.pairs, Node::Verifier, Node::Format);
        add(&mut links.pairs, Node::Supervisor, Node::Executor);
        let lanes = lanes(&rects, &links);
        let gap = rects[&Node::Analyst].bottom()..rects[&Node::Learning].top();
        assert_eq!(lanes.len(), 2);
        assert!(lanes.values().all(|lane| gap.contains(lane)));
        let line = path(&rects, &lanes, Node::Format, Node::Verifier);
        assert_eq!(line.len(), 4);
        assert_eq!(line[0].y, rects[&Node::Format].top());
        assert_eq!(line[3].y, rects[&Node::Verifier].top());
        assert!(rects[&Node::Format].x_range().contains(line[0].x));
        assert!(rects[&Node::Verifier].x_range().contains(line[3].x));
        assert!(gap.contains(&line[1].y) && line[1].y == line[2].y);
        // The two lanes differ, so the lines do not overlap.
        let mut heights: Vec<f32> = lanes.values().copied().collect();
        heights.dedup();
        assert_eq!(heights.len(), 2);
        assert_eq!(
            along(&[pos2(0.0, 0.0), pos2(10.0, 0.0), pos2(10.0, 10.0)], 0.75),
            pos2(10.0, 5.0)
        );
    }

    #[test]
    fn a_selected_turn_shows_who_handed_it_over_and_who_received_it() {
        let mut feed = Feed::default();
        for message in [
            spoken(1, "Esecutore", "", "Verificatore"),
            spoken(2, "Verificatore", "Esecutore", "Esecutore"),
            spoken(3, "Esecutore", "Verificatore", ""),
        ] {
            feed.by_agent
                .entry(message.agent.clone())
                .or_default()
                .push_back(message);
        }
        let verdict = feed.by_agent["Verificatore"][0].clone();
        let (before, after) = passage(&feed, &verdict);
        assert_eq!(
            (before.map(|t| t.seq), after.map(|t| t.seq)),
            (Some(1), Some(3))
        );
        let mut view = View::default();
        select(&mut view, &feed, &verdict, &egui::Context::default());
        assert_eq!((view.selected, view.scroll.clone()), (Some(2), vec![1, 3]));
        // A second click hides the passage.
        select(&mut view, &feed, &verdict, &egui::Context::default());
        assert_eq!(view.selected, None);
    }
}
