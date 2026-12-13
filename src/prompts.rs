//! Istruzioni ai modelli, nei file di `prompts/`. Un segnaposto `{{nome}}` riceve un valore da
//! [`fill`]; il resto del file arriva al modello così com'è, salvo i ritorni a capo di Windows,
//! che diventano `\n`, e l'ultimo a capo del file, che viene tolto.

use std::fmt::{Display, Write};

#[derive(Clone, Copy)]
pub(crate) struct Template {
    file: &'static str,
    text: &'static str,
}

macro_rules! templates {
    ($($name:ident => $file:literal,)*) => {
        $(
            pub(crate) const $name: Template = Template {
                file: $file,
                text: include_str!(concat!("../prompts/", $file)),
            };
        )*
        #[cfg(test)]
        const ALL: &[(&str, Template)] = &[$((stringify!($name), $name)),*];
    };
}

templates! {
    PIAZZA_ANALYST => "piazza-analyst.md",
    PIAZZA_BASE => "piazza-base.md",
    PIAZZA_ORCHESTRATOR => "piazza-orchestrator.md",
    PIAZZA_INVENTOR => "piazza-inventor.md",
    PIAZZA_RESEARCHER => "piazza-researcher.md",
    PIAZZA_ARCHITECT => "piazza-architect.md",
    PIAZZA_BUILDER => "piazza-builder.md",
    PIAZZA_CRITIC => "piazza-critic.md",
    PIAZZA_VERIFIER => "piazza-verifier.md",
    PIAZZA_LIBRARIAN => "piazza-librarian.md",
    PIAZZA_OPTIMIZER => "piazza-optimizer.md",
    ARCHIVE_RECALL => "archive-recall.md",
    EXECUTOR_TOOLS => "executor-tools.md",
    EXECUTOR_EDIT => "executor-edit.md",
    EXECUTOR_FORMAT => "executor-format.md",
    COLLABORATION_LEAD => "collaboration-lead.md",
    COLLABORATION_EXECUTOR => "collaboration-executor.md",
    GROUP_OPENING => "group-opening.md",
    GROUP_VOICE => "group-voice.md",
    GROUP_MODERATOR => "group-moderator.md",
    GROUP_REVIEW => "group-review.md",
    GROUP_BUILDER => "group-builder.md",
    GROUP_ROUND => "group-round.md",
    GROUP_DRAFT => "group-draft.md",
    GROUP_OUTSIDE => "group-outside.md",
    STUDENT_GUIDANCE => "student-guidance.md",
    FINAL_REVIEW => "final-review.md",
    EVIDENCE_REVIEW => "evidence-review.md",
    RUST_FILE_REPAIR => "rust-file-repair.md",
    COORDINATOR => "coordinator.md",
    STRATEGY => "strategy.md",
    LESSON => "lesson.md",
    BYTE_CONTRACT_DIRECTIVE => "byte-contract-directive.md",
    BYTE_CONTRACT_FIX => "byte-contract-fix.md",
    ART_BRIEF => "art-brief.md",
    ART_BRIEF_ANDROID => "art-brief-android.md",
    SUPERVISOR_PLAN => "supervisor-plan.md",
    SUPERVISOR_ART => "supervisor-art.md",
    SUPERVISOR_VECTORS => "supervisor-vectors.md",
    SUPERVISOR_RESEARCH_PLAN => "supervisor-research-plan.md",
    SUPERVISOR_RESEARCH_SYNTHESIS => "supervisor-research-synthesis.md",
    ANDROID_PLAN => "android-plan.md",
    ANDROID_PLAN_GPT_ASSETS => "android-plan-gpt-assets.md",
    ANDROID_PLAN_OWN_ASSETS => "android-plan-own-assets.md",
    ANDROID_JAVA_FILE => "android-java-file.md",
    ANDROID_JAVA_CONTINUE => "android-java-continue.md",
    ANDROID_JAVA_PATCH => "android-java-patch.md",
    ANDROID_ART_INTEGRATION => "android-art-integration.md",
    ANDROID_VECTOR_NEW => "android-vector-new.md",
    ANDROID_VECTOR_REFINE => "android-vector-refine.md",
    ANDROID_SOURCE_REVIEW => "android-source-review.md",
    ANDROID_QUALITY => "android-quality.md",
    ANDROID_VISUAL_DOUBT => "android-visual-doubt.md",
    ANDROID_VISUAL_EVIDENCE => "android-visual-evidence.md",
}

/// The text as the model receives it. A Git checkout on Windows may turn the file's line endings
/// into `\r\n`, and editors add a final newline: neither belongs to the prompt.
fn body(template: Template) -> String {
    let text = template.text.replace("\r\n", "\n");
    match text.strip_suffix('\n') {
        Some(text) => text.to_owned(),
        None => text,
    }
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Names of the `{{name}}` placeholders, in order of appearance.
fn placeholders(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) if is_name(&after[..end]) => {
                names.push(&after[..end]);
                rest = &after[end + 2..];
            }
            _ => rest = after,
        }
    }
    names
}

/// A template without placeholders.
pub(crate) fn text(template: Template) -> String {
    let text = body(template);
    debug_assert!(
        placeholders(&text).is_empty(),
        "{} ha segnaposti: usa fill",
        template.file
    );
    text
}

/// Replaces every `{{name}}` with its value, in a single pass: a value that itself contains
/// `{{...}}`, such as the user's assignment, is inserted as it is.
pub(crate) fn fill(template: Template, values: &[(&str, &dyn Display)]) -> String {
    let text = body(template);
    let mut out = String::with_capacity(text.len() + 1024);
    let mut used = vec![false; values.len()];
    let mut rest = text.as_str();
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) if is_name(&after[..end]) => {
                let name = &after[..end];
                out.push_str(&rest[..start]);
                match values.iter().position(|(key, _)| *key == name) {
                    Some(index) => {
                        used[index] = true;
                        let _ = write!(out, "{}", values[index].1);
                    }
                    None => {
                        debug_assert!(false, "{}: manca il valore di {name}", template.file);
                        out.push_str(&rest[start..start + end + 4]);
                    }
                }
                rest = &after[end + 2..];
            }
            _ => {
                out.push_str(&rest[..start + 2]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    debug_assert!(
        used.iter().all(|used| *used),
        "{}: valori senza segnaposto",
        template.file
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeSet, fs, path::Path};

    #[test]
    fn values_are_inserted_once_and_verbatim() {
        let template = Template {
            file: "prova.md",
            text: "Incarico: {{prompt}}\r\nJSON {\"a\":{\"b\":1}} e {{prompt}} di nuovo; {{ non è un nome }}\r\n",
        };
        assert_eq!(placeholders(template.text), ["prompt", "prompt"]);
        assert_eq!(
            fill(template, &[("prompt", &"scrivi {{web}} e {x}")]),
            "Incarico: scrivi {{web}} e {x}\nJSON {\"a\":{\"b\":1}} e scrivi {{web}} e {x} di nuovo; {{ non è un nome }}"
        );
        let numbers = Template {
            file: "numeri.md",
            text: "Passo {{n}}/{{total}}",
        };
        assert_eq!(fill(numbers, &[("n", &2), ("total", &3usize)]), "Passo 2/3");
    }

    /// The text of a call's argument list, from just after `(` to its matching `)`.
    fn arguments(source: &str) -> &str {
        let mut depth = 0;
        let mut in_string = false;
        let mut escaped = false;
        for (i, c) in source.char_indices() {
            if in_string {
                match c {
                    _ if escaped => escaped = false,
                    '\\' => escaped = true,
                    '"' => in_string = false,
                    _ => {}
                }
                continue;
            }
            match c {
                '"' => in_string = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' if depth == 0 => return &source[..i],
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
        panic!("chiamata non chiusa");
    }

    fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && !path.ends_with("prompts.rs")
            {
                out.push((
                    path.display().to_string(),
                    fs::read_to_string(&path).unwrap(),
                ));
            }
        }
    }

    /// Every call passes exactly the placeholders of its template, and every template is used:
    /// prompts reached only on a real device or with GPT are checked too.
    #[test]
    fn every_call_matches_its_template() {
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let mut used = BTreeSet::new();
        for (path, source) in &files {
            for (call, filled) in [("prompts::fill(", true), ("prompts::text(", false)] {
                for (at, _) in source.match_indices(call) {
                    let args = arguments(&source[at + call.len()..]);
                    let name = args
                        .trim_start()
                        .strip_prefix("prompts::")
                        .and_then(|rest| rest.split([',', ')']).next())
                        .unwrap_or_else(|| panic!("{path}: modello non riconosciuto in {args}"))
                        .trim();
                    let (_, template) = ALL
                        .iter()
                        .find(|(constant, _)| *constant == name)
                        .unwrap_or_else(|| panic!("{path}: {name} non esiste"));
                    used.insert(name.to_owned());
                    let expected: BTreeSet<&str> =
                        placeholders(template.text).into_iter().collect();
                    if !filled {
                        assert!(expected.is_empty(), "{path}: {name} va riempito con fill");
                        continue;
                    }
                    let given: Vec<&str> = args
                        .split("(\"")
                        .skip(1)
                        .filter_map(|pair| pair.split('"').next())
                        .filter(|key| is_name(key))
                        .collect();
                    let given_set: BTreeSet<&str> = given.iter().copied().collect();
                    assert_eq!(
                        given.len(),
                        given_set.len(),
                        "{path}: {name} ripete un valore"
                    );
                    assert_eq!(given_set, expected, "{path}: valori di {name}");
                }
            }
        }
        for (name, template) in ALL {
            assert!(used.contains(*name), "{} non è usato", template.file);
            assert!(!body(*template).is_empty(), "{} è vuoto", template.file);
        }
    }

    #[test]
    fn edits_to_the_executor_prompt_keep_the_tool_list_in_place() {
        let edit = text(EXECUTOR_EDIT);
        assert!(edit.starts_with("To change part of an existing file, reply with EDIT"));
        // Qwen4 omitted the EDIT line when the example showed only the blocks.
        assert!(edit.contains("Example:\nEDIT src/main.rs\n<<<<<<< SEARCH\n"));
        assert!(edit.ends_with("Use WRITE for new files and complete rewrites."));
        let tools = body(EXECUTOR_TOOLS);
        assert!(
            tools.contains("\n{{edit_tool}}{\"action\":\"run\""),
            "{tools}"
        );
    }
}
