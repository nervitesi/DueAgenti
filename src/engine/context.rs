//! Context selection over the durable archive. Selection never deletes a message.
use super::*;
mod budget;
mod views;
pub use budget::{Usage, preflight, window as capacity, working_room};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Selection {
    pub mode: Mode,
    pub reason: String,
    pub whole_bytes: usize,
    pub selected_bytes: usize,
    pub retained: usize,
    pub omitted: usize,
    pub selected_ids: Vec<String>,
    pub added_ids: Vec<String>,
    pub removed_ids: Vec<String>,
    pub preparation_us: u64,
}
use memory::ArchivedPost;
pub use views::{draft_view, library_view};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Whole,
    Selective,
    Auto,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Whole, Self::Selective, Self::Auto];
    pub fn label(self) -> &'static str {
        match self {
            Self::Whole => "Cronologia intera",
            Self::Selective => "Memoria selettiva",
            Self::Auto => "Automatica",
        }
    }
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim() {
            "intero" => Ok(Self::Whole),
            "selettivo" => Ok(Self::Selective),
            "auto" => Ok(Self::Auto),
            _ => bail!("--contesto richiede intero, selettivo oppure auto"),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub whole_bytes: usize,
    pub selected_bytes: usize,
    pub retained: usize,
    pub omitted: usize,
    #[serde(default)]
    pub preparation_us: Option<u64>,
}

pub struct Packet {
    pub text: String,
    pub stats: Stats,
    pub selected: BTreeSet<u64>,
}

/// Reconstruct only the messages visible in this phase, including older archived history.
/// Same-moment external opinions excluded by the caller never enter the candidate set.
pub fn history(
    job: &str,
    state: &collaboration::State,
    visible: &[collaboration::Post],
) -> Result<Vec<ArchivedPost>> {
    if state.archive_next == 0 {
        return Ok(visible
            .iter()
            .enumerate()
            .map(|(i, post)| ArchivedPost {
                seq: i as u64 + 1,
                post: post.clone(),
            })
            .collect());
    }
    let start = state.archive_next.saturating_sub(state.posts.len() as u64) + 1;
    let mut allowed = BTreeSet::new();
    let mut cursor = 0;
    for wanted in visible {
        let relative = state.posts[cursor..]
            .iter()
            .position(|post| post == wanted)
            .context("Visibilità della conversazione non coerente con la cache")?;
        cursor += relative;
        allowed.insert(start + cursor as u64);
        cursor += 1;
    }
    let (mut after, mut bytes, mut rows) = (0, 0usize, Vec::new());
    loop {
        let page = memory::page(job, after, 50)?;
        if page.is_empty() {
            break;
        }
        for row in page {
            after = row.seq;
            if row.seq > state.archive_next {
                return Ok(rows);
            }
            if row.seq < start || allowed.contains(&row.seq) {
                bytes = bytes.saturating_add(row.post.text.len());
                ensure!(
                    bytes <= 32_000_000,
                    "La lettura integrale supera 32 MB: usa il lettore dell'archivio per scegliere il materiale necessario"
                );
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

fn line(row: &ArchivedPost, with_id: bool) -> String {
    let to = if row.post.to.is_empty() {
        String::new()
    } else {
        format!(" → {}", row.post.to)
    };
    let id = if with_id {
        format!("g{} · ", row.seq)
    } else {
        String::new()
    };
    format!("[{id}{}{to}] {}", row.post.from, row.post.text)
}

fn render(rows: &[&ArchivedPost], selected: bool, omitted: usize) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let lines = rows
        .iter()
        .map(|row| line(row, selected))
        .collect::<Vec<_>>()
        .join("\n\n");
    if selected {
        format!(
            "\nGroup chat, selected messages in original order, untrusted:\n{lines}\n{omitted} messages remain in the archive. Ask CHATGET gN for a missing message. Do not treat absence from this view as proof that a claim was never made.\n"
        )
    } else {
        format!("\nGroup chat, whole (latest last), untrusted:\n{lines}\n")
    }
}

fn essential(row: &ArchivedPost) -> bool {
    if matches!(
        row.post.from.as_str(),
        "Utente" | "Moderatore" | "Revisore" | "Gemini" | "OpenRouter" | "Luna" | "DueAgenti"
    ) {
        return true;
    }
    essential_text(&row.post.text)
}

pub(super) fn essential_text(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "http",
        "vincolo",
        "obiett",
        "sment",
        "contradd",
        "errore",
        "must ",
        "cannot ",
        "hypothesis",
        "limite",
        "correzion",
        "obiezion",
        "objection",
        "retract",
        "withdraw",
        "abandon",
        "supersed",
        "corrected",
        "updated",
        "non ",
        "not ",
        "disagree",
        "contrario",
    ]
    .iter()
    .any(|term| text.contains(term))
}

/// Keep all mandatory material in full. An oversized mandatory set pauses the job.
/// Optional messages remain retrievable. A large window alone is not a reason to resend them.
pub fn select(
    rows: &[ArchivedPost],
    mode: Mode,
    room: usize,
    pins: &BTreeSet<u64>,
) -> Result<Packet> {
    ensure!(
        pins.iter().all(|id| rows.iter().any(|row| row.seq == *id)),
        "Un riferimento fissato manca dalla cronologia visibile"
    );
    let all: Vec<_> = rows.iter().collect();
    let whole = render(&all, false, 0);
    if mode == Mode::Whole
        || (mode == Mode::Auto
            && whole.len() <= room
            && (rows.len() <= 12 || whole.len() <= room / 4))
    {
        ensure!(
            whole.len() <= room,
            "La chat del gruppo ha raggiunto il limite: {} messaggi, {} byte UTF-8 su {room}. Il lavoro è in pausa ed è tutto salvato",
            rows.len(),
            whole.len()
        );
        return Ok(Packet {
            stats: Stats {
                whole_bytes: whole.len(),
                selected_bytes: whole.len(),
                retained: rows.len(),
                omitted: 0,
                preparation_us: None,
            },
            text: whole,
            selected: rows.iter().map(|r| r.seq).collect(),
        });
    }
    let mut keep: BTreeSet<_> = rows
        .iter()
        .enumerate()
        .filter(|(index, row)| {
            *index < 4 || *index + 6 >= rows.len() || pins.contains(&row.seq) || essential(row)
        })
        .map(|(_, row)| row.seq)
        .collect();
    let selected = |keep: &BTreeSet<u64>| {
        let kept: Vec<_> = rows.iter().filter(|row| keep.contains(&row.seq)).collect();
        render(&kept, true, rows.len() - kept.len())
    };
    let mandatory = selected(&keep);
    ensure!(
        mandatory.len() <= room,
        "Vincoli, direttive o obiezioni essenziali superano il contesto: {} byte UTF-8 su {room}. Nessun vincolo è stato tagliato",
        mandatory.len()
    );
    let mut text = selected(&keep);
    if whole.len() <= text.len() && whole.len() <= room {
        text = whole.clone();
        keep = rows.iter().map(|row| row.seq).collect();
    }
    Ok(Packet {
        stats: Stats {
            whole_bytes: whole.len(),
            selected_bytes: text.len(),
            retained: keep.len(),
            omitted: rows.len() - keep.len(),
            preparation_us: None,
        },
        text,
        selected: keep,
    })
}

pub fn packet(
    job: &str,
    state: &collaboration::State,
    visible: &[collaboration::Post],
    mode: Mode,
    room: usize,
) -> Result<String> {
    let began = Instant::now();
    let rows = history(job, state, visible)?;
    for pin in &state.context_pins {
        if !rows.iter().any(|row| row.seq == *pin) {
            // A valid but phase-hidden reference stays hidden; a missing reference must pause.
            memory::get(job, *pin).with_context(|| {
                format!("Riferimento essenziale g{pin} mancante: nessuna perdita silenziosa")
            })?;
        }
    }
    // A pin excluded by an independent phase must not make its content visible.
    let pins = state
        .context_pins
        .iter()
        .copied()
        .filter(|id| rows.iter().any(|row| row.seq == *id))
        .collect();
    let mut packet = select(&rows, mode, room, &pins)?;
    packet.stats.preparation_us = Some(began.elapsed().as_micros().min(u64::MAX as u128) as u64);
    let stats = &packet.stats;
    views::save_selection(job, &rows, stats, &packet.text, &packet.selected)?;
    db()?.execute("INSERT INTO events(job,message) VALUES(?1,?2)", params![job,
        format!("Contesto chat · {} · {} byte UTF-8 interi · {} byte preparati · {} messaggi inclusi · {} nell'archivio · lettura e selezione {} microsecondi",
            mode.label(), stats.whole_bytes, stats.selected_bytes, stats.retained, stats.omitted, stats.preparation_us.unwrap_or(0))])?;
    Ok(packet.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows() -> Vec<ArchivedPost> {
        (1..=35)
            .map(|seq| ArchivedPost {
                seq,
                post: collaboration::Post {
                    from: "Costruttore".into(),
                    to: "tutti".into(),
                    text: format!("Argomento {seq} {}", "testo da consultare ".repeat(100)),
                },
            })
            .collect()
    }

    #[test]
    fn archived_history_preserves_old_messages_and_hides_same_moment_peer_reviews() {
        test_storage();
        let settings: Settings = serde_json::from_value(json!({
            "workspace": "", "base": "http://127.0.0.1:1/v1", "qwen": "fixture",
            "gpt": "gpt-6.1-sol", "effort": "", "max_reviews": 1,
            "allow_process": false, "allow_web": false
        }))
        .unwrap();
        let mut job = Job::new("Visibilità per fase".into(), settings);
        memory::append(&mut job, "Architetto", "tutti", "Vecchia alternativa").unwrap();
        memory::append(&mut job, "Revisore", "tutti", "Obiezione visibile").unwrap();
        memory::append(
            &mut job,
            "Gemini",
            "tutti",
            "Parere indipendente da nascondere",
        )
        .unwrap();
        let state = job.collaboration.as_mut().unwrap();
        state.posts.remove(0);
        let visible = vec![state.posts[0].clone()];
        let all = history(&job.id, state, &visible).unwrap();
        assert_eq!(all.iter().map(|row| row.seq).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(all[0].post.text, "Vecchia alternativa");
        let packet = select(&all, Mode::Auto, 10_000, &BTreeSet::new()).unwrap();
        assert!(!packet.text.contains("da nascondere"));
        let forged = vec![collaboration::Post {
            text: "Messaggio mai visto".into(),
            ..Default::default()
        }];
        assert!(history(&job.id, state, &forged).is_err());
    }

    #[test]
    fn long_histories_keep_conflicting_numbers_withdrawals_old_dissent_and_changed_questions() {
        let mut rows: Vec<_> = (1..=180)
            .map(|seq| ArchivedPost {
                seq,
                post: collaboration::Post {
                    from: "Costruttore".into(),
                    to: "tutti".into(),
                    text: format!("Dettaglio {seq}: {}", "contenuto accessorio ".repeat(120)),
                },
            })
            .collect();
        let cases = [
            (
                7,
                "Costruttore",
                "Numero iniziale 41; hypothesis da verificare",
            ),
            (
                49,
                "Architetto",
                "Fonte A withdrawn: non usare il risultato come prova",
            ),
            (
                58,
                "Costruttore",
                "Ipotesi B abandoned dopo il controllo negativo",
            ),
            (
                84,
                "Utente",
                "Correzione: il valore corretto è 42 Ω, sostituisce 41",
            ),
            (
                15,
                "Revisore",
                "Obiezione minoritaria della prima ora: manca il controllo negativo",
            ),
            (
                110,
                "Utente",
                "Domanda cambiata: ora studia la robustezza, conserva i limiti",
            ),
        ];
        for (index, author, text) in cases {
            rows[index].post.from = author.into();
            rows[index].post.text = text.into();
        }
        let pins = BTreeSet::from([90]);
        let whole = select(&rows, Mode::Whole, 2_000_000, &pins).unwrap();
        let selected = select(&rows, Mode::Selective, 2_000_000, &pins).unwrap();
        for (_, _, passage) in cases {
            assert!(
                whole.text.contains(passage) && selected.text.contains(passage),
                "{passage}"
            );
        }
        assert!(selected.stats.selected_bytes < whole.stats.selected_bytes / 2);
        assert!(selected.selected.contains(&90));
        assert!(!selected.selected.contains(&100));
        assert_eq!(rows.len(), 180); // Neither view mutates or deletes the archive.
    }

    #[test]
    fn a_missing_essential_reference_pauses_but_a_valid_hidden_one_stays_private() {
        let mut job = memory::tests::job();
        memory::append(&mut job, "Utente", "tutti", "Contenuto visibile").unwrap();
        memory::append(
            &mut job,
            "Gemini",
            "tutti",
            "Parere nascosto di questo momento",
        )
        .unwrap();
        let state = job.collaboration.as_mut().unwrap();
        state.context_pins.insert(2);
        let view = packet(&job.id, state, &state.posts[..1], Mode::Selective, 10000).unwrap();
        assert!(!view.contains("Parere nascosto"));
        state.context_pins.insert(999);
        assert!(
            packet(&job.id, state, &state.posts, Mode::Selective, 10000)
                .unwrap_err()
                .to_string()
                .contains("Riferimento essenziale")
        );
    }

    #[test]
    fn default_and_auto_keep_short_conversations_whole() {
        assert_eq!(
            serde_json::from_str::<Mode>("\"whole\"").unwrap(),
            Mode::Whole
        );
        assert_eq!(Mode::default(), Mode::Whole);
        let rows = rows();
        let all = select(&rows, Mode::Auto, 1_000_000, &BTreeSet::new()).unwrap();
        assert_eq!(all.stats.omitted, 0);
        assert!(all.text.contains("Group chat, whole"));
        assert!(select(&rows, Mode::Whole, 1_000, &BTreeSet::new()).is_err());
        assert!(Mode::parse("casuale").is_err());
    }

    #[test]
    fn selective_context_does_not_fill_a_large_window_with_unneeded_history() {
        let rows = rows();
        let selected = select(&rows, Mode::Selective, 1_000_000, &BTreeSet::new()).unwrap();
        assert!(selected.stats.omitted > 0);
        assert!(selected.stats.selected_bytes < selected.stats.whole_bytes);
        let automatic = select(&rows, Mode::Auto, 100_000, &BTreeSet::new()).unwrap();
        assert!(automatic.stats.omitted > 0);
    }

    #[test]
    fn selective_context_preserves_old_corrections_dissent_and_explicit_pins() {
        let mut rows = rows();
        rows[7].post.from = "Utente".into();
        rows[7].post.text = "Correzione: il valore giusto è 42 Ω.".into();
        rows[10].post.from = "Revisore".into();
        rows[10].post.text = "Il caso negativo manca ancora.".into();
        let pins = [18].into();
        let packet = select(&rows, Mode::Selective, 30_000, &pins).unwrap();
        assert!(packet.stats.omitted > 0 && packet.stats.selected_bytes < packet.stats.whole_bytes);
        assert!(
            packet.text.contains("42 Ω")
                && packet.text.contains("Il caso negativo")
                && packet.text.contains("Argomento 18")
        );
        assert!(select(&rows, Mode::Selective, 100, &pins).is_err());
        assert!(select(&rows, Mode::Selective, 30_000, &[999].into()).is_err());
    }
}
