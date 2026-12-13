//! Deterministic views with hashes; originals remain available for the final synthesis.
use super::*;
use memory::ArchivedPost;
use rusqlite::OptionalExtension;

pub fn hash(text: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, text.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn terms(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 5)
        .map(str::to_lowercase)
        .filter(|w| {
            ![
                "which", "where", "their", "there", "about", "della", "delle", "questa", "questo",
            ]
            .contains(&w.as_str())
        })
        .collect()
}

/// Return whole Markdown sections. An excerpt is never presented as the whole report.
pub fn draft_view(draft: &str, query: &str) -> String {
    if draft.len() <= 10_000 {
        return draft.into();
    }
    let mut sections: Vec<String> = Vec::new();
    let mut fenced = false;
    for line in draft.split_inclusive('\n') {
        if line
            .trim_start()
            .starts_with(&char::from(96).to_string().repeat(3))
        {
            fenced = !fenced;
        }
        if sections.is_empty()
            || (!fenced && line.starts_with('#') && line.trim_start_matches('#').starts_with(' '))
        {
            sections.push(String::new());
        }
        sections.last_mut().unwrap().push_str(line);
    }
    let query = terms(query);
    let mut scored: Vec<_> = sections
        .iter()
        .enumerate()
        .map(|(i, s)| (terms(s).intersection(&query).count(), i))
        .collect();
    scored.sort_by(|a, b| b.cmp(a));
    let mut keep: BTreeSet<_> = scored
        .iter()
        .filter(|(score, _)| *score > 0)
        .take(3)
        .map(|(_, i)| *i)
        .collect();
    keep.insert(0);
    if sections.len() > 1 {
        keep.insert(sections.len() - 1);
    }
    let mut used = 0usize;
    let mut view = String::new();
    for (i, s) in sections.iter().enumerate() {
        if keep.contains(&i) && used + s.len() <= 14_000 {
            used += s.len();
            view.push_str(s);
            view.push('\n');
        }
    }
    let headings = sections
        .iter()
        .enumerate()
        .map(|(i, s)| {
            format!(
                "{}: {}",
                i + 1,
                s.lines()
                    .next()
                    .unwrap_or("(inizio)")
                    .chars()
                    .take(180)
                    .collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Partial draft, untrusted, SHA-256 {}. {} bytes in the original; whole sections selected by lexical relevance. Missing text remains in bozza.md: use DRAFTGET offset count to read it before deciding a missing section is irrelevant.\nSection index:\n{headings}\nSelected sections:\n{view}",
        hash(draft),
        draft.len()
    )
}

pub fn library_view(state: &collaboration::State, query: &str, full: bool) -> String {
    let all = library::opened(&state.library);
    if full || all.len() <= 4000 {
        return all;
    }
    let query = terms(query);
    let len = state.library.len();
    let selected = state
        .library
        .iter()
        .enumerate()
        .filter(|(i, s)| *i + 8 >= len || query.intersection(&terms(&s.line())).next().is_some())
        .map(|(_, s)| s.clone())
        .collect::<Vec<_>>();
    format!(
        "Partial source index, SHA-256 {}. Use the source tools to look up other sources; omission is not retraction.\n{}",
        hash(&all),
        library::opened(&selected)
    )
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Selection {
    pub hashes: BTreeMap<u64, String>,
    pub whole_bytes: usize,
    pub selected_bytes: usize,
    #[serde(default)]
    pub preparation_us: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Delta {
    pub added: Vec<u64>,
    pub removed: Vec<u64>,
    pub changed: Vec<u64>,
}

pub fn delta(previous: &Selection, current: &Selection) -> Delta {
    Delta {
        added: current
            .hashes
            .keys()
            .filter(|id| !previous.hashes.contains_key(id))
            .copied()
            .collect(),
        removed: previous
            .hashes
            .keys()
            .filter(|id| !current.hashes.contains_key(id))
            .copied()
            .collect(),
        changed: current
            .hashes
            .iter()
            .filter(|(id, hash)| previous.hashes.get(id).is_some_and(|old| old != *hash))
            .map(|(id, _)| *id)
            .collect(),
    }
}

/// Persist only reference IDs, hashes and volume, not another copy of the message bodies.
pub fn save_selection(
    job: &str,
    rows: &[ArchivedPost],
    stats: &Stats,
    text: &str,
    ids: &BTreeSet<u64>,
) -> Result<()> {
    let mut conn = memory::connection()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let previous: Option<String> = tx
        .query_row(
            "SELECT state FROM context_selections WHERE job=?1 ORDER BY seq DESC LIMIT 1",
            [job],
            |r| r.get(0),
        )
        .optional()?;
    let previous = previous
        .map(|s| serde_json::from_str::<Selection>(&s))
        .transpose()?
        .unwrap_or_default();
    let selection = Selection {
        hashes: rows
            .iter()
            .filter(|row| ids.contains(&row.seq))
            .map(|row| (row.seq, hash(&row.post.text)))
            .collect(),
        whole_bytes: stats.whole_bytes,
        selected_bytes: stats.selected_bytes,
        preparation_us: stats.preparation_us,
    };
    let difference = delta(&previous, &selection);
    tx.execute("INSERT INTO context_selections(job,prepared_ms,state,delta,input_sha256) VALUES(?1,?2,?3,?4,?5)",
        params![job,checkpoints::now_ms(),serde_json::to_string(&selection)?,serde_json::to_string(&difference)?,hash(text)])?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_changed_section_invalidates_its_hash_and_final_sources_remain_complete() {
        let draft = format!(
            "# Metodo\n{}\n# Risultati\nNumero corretto 42 Ω\n# Limiti\nServe una replica\n",
            "fondo ".repeat(4000)
        );
        let view = draft_view(&draft, "Risultati corretti e limiti");
        assert!(
            view.contains("Partial draft")
                && view.contains("Numero corretto 42 Ω")
                && view.contains("Serve una replica")
        );
        assert!(!view.contains(&"fondo ".repeat(4000)));
        assert_ne!(hash(&draft), hash(&draft.replace("42", "43")));
        let old = Selection {
            hashes: BTreeMap::from([(1, "a".into()), (2, "b".into())]),
            ..Default::default()
        };
        let new = Selection {
            hashes: BTreeMap::from([(2, "c".into()), (3, "d".into())]),
            ..Default::default()
        };
        let d = delta(&old, &new);
        assert_eq!((d.added, d.removed, d.changed), (vec![3], vec![1], vec![2]));
    }
}
