use crate::prompts;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Purpose {
    Error,
    Question,
    Quality,
    Plan,
    Art,
    Vectors,
    ResearchPlan,
    ResearchSynthesis,
}

pub(crate) fn instructions(purpose: Purpose) -> String {
    match purpose {
        Purpose::ResearchPlan => return prompts::text(prompts::SUPERVISOR_RESEARCH_PLAN),
        Purpose::ResearchSynthesis => return prompts::text(prompts::SUPERVISOR_RESEARCH_SYNTHESIS),
        Purpose::Vectors => return prompts::text(prompts::SUPERVISOR_VECTORS),
        Purpose::Art => return prompts::text(prompts::SUPERVISOR_ART),
        Purpose::Plan => return prompts::text(prompts::SUPERVISOR_PLAN),
        _ => {}
    }
    let (task, decisions) = match purpose {
        Purpose::Error => (
            "Identify the most plausible cause of the observed failure. Give Qwen one actionable change that preserves existing contracts, and a check that would show it worked.",
            "correggi|servono_prove",
        ),
        Purpose::Question => (
            "Answer Qwen's focused question or objection. Compare the proposed alternatives against the evidence, then suggest a check or primary source if it would resolve uncertainty.",
            "approva|correggi|servono_prove",
        ),
        Purpose::Quality => (
            "Independently review this delivery. For research inspect claims, sources and limitations. For software inspect actual behavior. For visual work inspect any supplied screenshot against the brief, focusing on hierarchy, readability and consistency. Give at most three actionable findings, each with the observed evidence, impact, suggested correction and a concrete verification.",
            "approva|correggi|servono_prove",
        ),
        _ => unreachable!(),
    };
    format!(
        "{}\n{task} If decisive evidence is missing, request it as a focused question. Respond only with JSON {{\"decision\":\"{decisions}\",\"feedback\":\"...\"}}. Choose one decision, with at most 90 words of feedback.",
        include_str!("../prompts/supervisore.md").trim()
    )
}

/// Keep both the setup and the outcome of a long single-line record.
fn excerpt(text: &str, budget: usize) -> String {
    if text.len() <= budget {
        return text.to_owned();
    }
    const GAP: &str = " […] ";
    let available = budget - GAP.len();
    let head = available * 2 / 3;
    let end = text.floor_char_boundary(head);
    let start = text.ceil_char_boundary(text.len() - (available - head));
    format!("{}{}{}", &text[..end], GAP, &text[start..])
}

/// Select lines before clipping. A failing test near the end of a long tool log
/// must compete on relevance, rather than having to fit in its first page.
fn select_evidence(data: &str, goal: &str, question: &str, limit: usize) -> String {
    if data.len() <= limit {
        return data.to_owned();
    }
    let terms: BTreeSet<String> = [question, goal]
        .iter()
        .flat_map(|text| text.split(|c: char| !c.is_alphanumeric()))
        .filter(|word| word.chars().count() >= 4)
        .map(str::to_lowercase)
        .collect();
    let lines: Vec<_> = data
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let mut ranked = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        let lower = line.to_lowercase();
        let mut rank = terms
            .iter()
            .filter(|term| lower.contains(*term))
            .take(4)
            .count();
        if lower.contains("error") || lower.contains("failed") || lower.contains("fallit") {
            rank += 12;
        }
        if lower.starts_with("criteri:") || lower.starts_with("artefatti") {
            rank += 8;
        }
        if lower.contains("https://") || lower.contains("test result:") || lower.starts_with("ok ")
        {
            rank += 6;
        }
        if index == 0 || index + 1 == lines.len() {
            rank += 2;
        }
        // Among equally relevant records, the most recent result wins.
        ranked.push((rank, index));
    }
    ranked.sort_unstable_by(|a, b| b.cmp(a));
    let mut records = Vec::new();
    let mut seen = BTreeSet::new();
    let mut remaining = limit - "Estratti:\n".len();
    for (_, index) in ranked {
        if remaining < 48 {
            break;
        }
        if !seen.insert(lines[index].trim()) {
            continue;
        }
        let row = excerpt(lines[index], (remaining - 1).min(720));
        remaining -= row.len() + 1;
        records.push((index, row));
    }
    records.sort_unstable_by_key(|record| record.0);
    let mut result = String::from("Estratti:\n");
    for (_, line) in records {
        result.push_str(&line);
        result.push('\n');
    }
    result
}

/// The caller supplies redacted material from the active milestone only.
/// Compiler-only escalations keep their compact existing wire format.
pub(crate) fn packet(purpose: Purpose, objective: &str, question: &str, evidence: &str) -> String {
    let limit = match purpose {
        Purpose::Error => 2400,
        Purpose::Question => 2800,
        Purpose::Quality => 4200,
        Purpose::Plan | Purpose::Art | Purpose::Vectors => 6400,
        Purpose::ResearchPlan | Purpose::ResearchSynthesis => 7600,
    };
    let objective = excerpt(
        objective.trim(),
        if matches!(
            purpose,
            Purpose::Plan
                | Purpose::Art
                | Purpose::Vectors
                | Purpose::ResearchPlan
                | Purpose::ResearchSynthesis
        ) {
            6400
        } else {
            700
        },
    );
    let question = excerpt(question.trim(), 500);
    let evidence = select_evidence(evidence, &objective, &question, limit);
    if objective.is_empty() && question.is_empty() {
        return evidence;
    }
    let mut fields = Vec::new();
    if !objective.is_empty() {
        fields.push(format!("Goal: {objective}"));
    }
    if !question.is_empty() {
        fields.push(format!("Question: {question}"));
    }
    fields.push(format!("Evidence:\n{evidence}"));
    fields.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_compiler_diagnostic_survives_unchanged() {
        let input = "error[E0277]: cannot send future\nsrc/lib.rs\n9 | let token = lock();";
        assert_eq!(packet(Purpose::Error, "", "", input), input);
    }

    #[test]
    fn planning_keeps_the_visual_requirements_of_a_long_request() {
        let objective = format!(
            "{}\nPalette ottone e indaco. Prova un lancio.",
            "requisito ".repeat(200)
        );
        let data = packet(Purpose::Plan, &objective, "", "Verifica sul dispositivo");
        assert!(data.contains(&objective));
        assert!(instructions(Purpose::Plan).contains("acceptance checks"));
    }

    #[test]
    fn late_test_and_source_survive_noise_with_bounded_utf8_size() {
        let mut log = (0..800)
            .map(|n| format!("progress {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        log.push_str("\nhttps://example.org/study — misura 42\ntest result: FAILED on case 43");
        let goal = "qualità 🌊 ".repeat(200);
        let question = "è davvero così? ".repeat(150);
        let result = packet(Purpose::Question, &goal, &question, &log);
        assert!(result.len() <= 4100);
        assert!(result.contains("https://example.org/study — misura 42"));
        assert!(result.contains("test result: FAILED on case 43"));
    }

    #[test]
    fn compiler_failure_cannot_be_approved_by_design() {
        assert!(!instructions(Purpose::Error).contains("approva"));
        assert!(instructions(Purpose::Quality).contains("approva"));
        assert!(instructions(Purpose::Question).contains("objection"));
    }
}
