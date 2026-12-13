//! Modifiche a blocchi: l'Esecutore cambia solo le righe necessarie di un file esistente con
//! blocchi SEARCH/REPLACE, invece di riscrivere tutto il file. Il formato riprende Aider.
//!
//! ```text
//! EDIT src/main.rs
//! <<<<<<< SEARCH
//! righe attuali
//! =======
//! righe nuove
//! >>>>>>> REPLACE
//! ```
//!
//! Un blocco si applica solo se il testo cercato compare una sola volta. La ricerca tollera spazi
//! finali, righe vuote ai bordi e un rientro diverso ma uniforme. I blocchi si applicano tutti o
//! nessuno; il file risultante passa dalla stessa scrittura di WRITE.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct Block {
    #[serde(
        alias = "old",
        alias = "old_string",
        alias = "old_text",
        alias = "find"
    )]
    pub search: String,
    #[serde(
        alias = "new",
        alias = "new_string",
        alias = "new_text",
        alias = "replacement"
    )]
    pub replace: String,
}

/// How a block was located in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fit {
    Exact,
    /// Trailing spaces or blank lines at the edges differed.
    Spaces,
    /// The lines matched with a uniform indentation offset, applied to the replacement too.
    Indent,
    /// Empty SEARCH on an empty or missing file.
    NewFile,
}

/// Parses `EDIT path` followed by SEARCH/REPLACE blocks. `None` when the answer is not an EDIT.
pub(super) fn parse(response: &str) -> Option<Result<(String, Vec<Block>)>> {
    let text = response.trim_start();
    // Qwen4 sometimes sends the blocks alone: say what is missing instead of a JSON error.
    if text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .is_some_and(|line| is_marker(line, '<', "SEARCH"))
    {
        return Some(Err(anyhow::anyhow!(
            "blocchi SEARCH/REPLACE senza la riga EDIT: sulla prima riga scrivi EDIT e il percorso del file, poi i blocchi"
        )));
    }
    let (header, body) = text.split_once('\n').unwrap_or((text, ""));
    let rest = header.trim_end().strip_prefix("EDIT")?;
    if !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        return None;
    }
    let path = rest.trim();
    if path.is_empty() {
        return Some(Err(anyhow::anyhow!("EDIT senza percorso")));
    }
    Some(blocks(body, path).map(|blocks| (path.to_owned(), blocks)))
}

/// The path of an `EDIT path` line, `None` for any other line.
fn header_path(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("EDIT")?;
    let path = rest.trim();
    (rest.starts_with(char::is_whitespace) && !path.is_empty()).then_some(path)
}

fn same_path(a: &str, b: &str) -> bool {
    let normal = |path: &str| {
        let path = path.replace('\\', "/");
        path.strip_prefix("./").unwrap_or(&path).to_owned()
    };
    normal(a) == normal(b)
}

fn blocks(body: &str, path: &str) -> Result<Vec<Block>> {
    enum State<'a> {
        Outside,
        Search(Vec<&'a str>),
        Replace(Vec<&'a str>, Vec<&'a str>),
    }
    let mut state = State::Outside;
    let mut blocks = Vec::new();
    for line in body.lines() {
        let marker = line.trim();
        state = match state {
            State::Outside if is_marker(marker, '<', "SEARCH") => State::Search(Vec::new()),
            State::Outside if marker.is_empty() || marker.starts_with("```") => State::Outside,
            State::Outside => match header_path(marker) {
                // Qwen4 sometimes writes the EDIT line of the same file again before a block.
                Some(other) if same_path(other, path) => State::Outside,
                Some(other) => bail!(
                    "un EDIT cambia un solo file: le modifiche a {} vanno in un'azione successiva",
                    clip(other, 80)
                ),
                None => bail!(
                    "testo fuori dai blocchi SEARCH/REPLACE: {:?}",
                    clip(marker, 80)
                ),
            },
            State::Search(search) if is_divider(marker) => State::Replace(search, Vec::new()),
            State::Search(_) if is_marker(marker, '>', "REPLACE") => {
                bail!("blocco {} senza la riga =======", blocks.len() + 1)
            }
            State::Search(mut search) => {
                search.push(line);
                State::Search(search)
            }
            State::Replace(search, replace) if is_marker(marker, '>', "REPLACE") => {
                blocks.push(Block {
                    search: search.join("\n"),
                    replace: replace.join("\n"),
                });
                State::Outside
            }
            State::Replace(search, mut replace) => {
                replace.push(line);
                State::Replace(search, replace)
            }
        };
    }
    ensure!(
        matches!(state, State::Outside),
        "blocco {} incompleto: chiudilo con >>>>>>> REPLACE",
        blocks.len() + 1
    );
    ensure!(!blocks.is_empty(), "EDIT senza blocchi SEARCH/REPLACE");
    Ok(blocks)
}

/// `<<<<<<< SEARCH` or `>>>>>>> REPLACE`, with 5 to 9 marker characters.
fn is_marker(line: &str, symbol: char, word: &str) -> bool {
    let count = line.chars().take_while(|&c| c == symbol).count();
    (5..=9).contains(&count) && line[count..].trim().eq_ignore_ascii_case(word)
}

fn is_divider(line: &str) -> bool {
    (5..=9).contains(&line.len()) && line.chars().all(|c| c == '=')
}

/// Applies the blocks in order to `original`. Fails, changing nothing, when a block is missing,
/// ambiguous or not applicable. Line endings and the final newline of the file are preserved.
pub(super) fn apply(path: &str, original: &str, blocks: &[Block]) -> Result<(String, Vec<Fit>)> {
    let crlf = original.matches("\r\n").count() * 2 > original.matches('\n').count();
    let normalized = original.replace("\r\n", "\n");
    let final_newline = normalized.ends_with('\n') || normalized.is_empty();
    let mut lines: Vec<String> = if normalized.is_empty() {
        Vec::new()
    } else {
        normalized
            .strip_suffix('\n')
            .unwrap_or(&normalized)
            .split('\n')
            .map(str::to_owned)
            .collect()
    };
    let mut fits = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let prefix = || {
            if blocks.len() == 1 {
                String::new()
            } else {
                format!("blocco {} di {}: ", index + 1, blocks.len())
            }
        };
        let fit = apply_block(&mut lines, block).map_err(|error| {
            anyhow::anyhow!("Nessuna modifica applicata a {path}. {}{error}", prefix())
        })?;
        fits.push(fit);
    }
    let newline = if crlf { "\r\n" } else { "\n" };
    let mut content = lines.join(newline);
    if final_newline && !content.is_empty() {
        content.push_str(newline);
    }
    Ok((content, fits))
}

fn split(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n")
        .split('\n')
        .map(str::to_owned)
        .collect()
}

fn trim_blank_edges(lines: &[String]) -> &[String] {
    let start = lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(start, |last| last + 1);
    &lines[start..end]
}

fn leading(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

fn apply_block(lines: &mut Vec<String>, block: &Block) -> Result<Fit> {
    let search = split(&block.search);
    let replace = split(&block.replace);
    if trim_blank_edges(&search).is_empty() {
        ensure!(
            lines.iter().all(|line| line.trim().is_empty()),
            "SEARCH vuoto: indica le righe da sostituire, oppure usa WRITE per riscrivere il file"
        );
        *lines = trim_blank_edges(&replace).to_vec();
        return Ok(Fit::NewFile);
    }
    let windows = |test: &dyn Fn(&[String]) -> bool, size: usize| -> Vec<usize> {
        if size > lines.len() {
            return Vec::new();
        }
        (0..=lines.len() - size)
            .filter(|&start| test(&lines[start..start + size]))
            .collect()
    };
    // 1. Exact lines.
    let found = windows(&|window| window == search.as_slice(), search.len());
    if let Some(start) = unique(&found, search.len())? {
        lines.splice(start..start + search.len(), replace);
        return Ok(Fit::Exact);
    }
    // 2. Trailing spaces and blank lines at the edges ignored.
    let core = trim_blank_edges(&search);
    let new = trim_blank_edges(&replace).to_vec();
    let found = windows(
        &|window| {
            window
                .iter()
                .zip(core)
                .all(|(line, wanted)| line.trim_end() == wanted.trim_end())
        },
        core.len(),
    );
    if let Some(start) = unique(&found, core.len())? {
        lines.splice(start..start + core.len(), new);
        return Ok(Fit::Spaces);
    }
    // 3. A uniform indentation offset, applied to the replacement as well.
    let found = windows(
        &|window| {
            window
                .iter()
                .zip(core)
                .all(|(line, wanted)| line.trim() == wanted.trim())
                && offset(window, core).is_some()
        },
        core.len(),
    );
    if let Some(start) = unique(&found, core.len())? {
        let window = &lines[start..start + core.len()];
        let shifted = match offset(window, core) {
            Some(Offset::Add(extra)) => new
                .iter()
                .map(|line| {
                    if line.trim().is_empty() {
                        line.clone()
                    } else {
                        format!("{extra}{line}")
                    }
                })
                .collect(),
            Some(Offset::Remove(extra)) => new
                .iter()
                .map(|line| line.strip_prefix(&extra).unwrap_or(line).to_owned())
                .collect(),
            None => new,
        };
        lines.splice(start..start + core.len(), shifted);
        return Ok(Fit::Indent);
    }
    bail!("{}", not_found(lines, core))
}

/// The single match, `None` when there is none, an error when there are several.
fn unique(found: &[usize], size: usize) -> Result<Option<usize>> {
    match found {
        [] => Ok(None),
        [start] => Ok(Some(*start)),
        many => {
            let places = many
                .iter()
                .take(6)
                .map(|start| format!("{}-{}", start + 1, start + size))
                .collect::<Vec<_>>()
                .join(", ");
            bail!(
                "il testo di SEARCH compare {} volte (righe {places}). Aggiungi righe vicine invariate per renderlo unico",
                many.len()
            )
        }
    }
}

enum Offset {
    Add(String),
    Remove(String),
}

/// The indentation the file adds to (or removes from) every non-blank SEARCH line.
fn offset(window: &[String], search: &[String]) -> Option<Offset> {
    let pairs: Vec<(&str, &str)> = window
        .iter()
        .zip(search)
        .filter(|(_, wanted)| !wanted.trim().is_empty())
        .map(|(line, wanted)| (leading(line), leading(wanted)))
        .collect();
    let (file, wanted) = pairs.first()?;
    if let Some(extra) = file.strip_suffix(wanted) {
        let extra = extra.to_owned();
        return pairs
            .iter()
            .all(|(file, wanted)| *file == format!("{extra}{wanted}"))
            .then_some(Offset::Add(extra));
    }
    let extra = wanted.strip_suffix(file)?.to_owned();
    pairs
        .iter()
        .all(|(file, wanted)| *wanted == format!("{extra}{file}"))
        .then_some(Offset::Remove(extra))
}

/// A hint for the next attempt: where the first SEARCH line appears, or a request to read again.
fn not_found(lines: &[String], search: &[String]) -> String {
    let first = search[0].trim();
    let Some(position) = lines.iter().position(|line| line.trim() == first) else {
        return format!(
            "il testo di SEARCH non è nel file; la prima riga {:?} non compare. Rileggi il file con read e copia le righe esatte",
            clip(first, 120)
        );
    };
    let start = position.saturating_sub(2);
    let end = (position + search.len() + 2).min(lines.len());
    let excerpt = (start..end)
        .map(|index| format!("{:>4} | {}", index + 1, lines[index]))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "il testo di SEARCH non è nel file. La prima riga compare alla riga {}, ma le successive sono diverse. Righe attuali:\n{}",
        position + 1,
        clip(&excerpt, 1500)
    )
}

/// "1 blocco applicato" or "3 blocchi applicati (1 con spazi diversi)".
pub(super) fn describe(fits: &[Fit]) -> String {
    let applied = if fits.len() == 1 {
        "EDIT: 1 blocco applicato".to_owned()
    } else {
        format!("EDIT: {} blocchi applicati", fits.len())
    };
    let notes = [
        (Fit::Spaces, "con spazi diversi"),
        (Fit::Indent, "con rientro adattato"),
    ]
    .into_iter()
    .filter_map(|(fit, label)| {
        let count = fits.iter().filter(|&&f| f == fit).count();
        (count > 0).then(|| format!("{count} {label}"))
    })
    .collect::<Vec<_>>();
    if notes.is_empty() {
        applied
    } else {
        format!("{applied} ({})", notes.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(search: &str, replace: &str) -> Block {
        Block {
            search: search.into(),
            replace: replace.into(),
        }
    }

    #[test]
    fn parses_blocks_with_fences_and_marker_variants() {
        let answer = "EDIT src/main.rs\n```rust\n<<<<<<< SEARCH\nfn a() {}\n=======\nfn a() { b() }\n>>>>>>> REPLACE\n\n<<<<< search\nlet x = 1;\n=====\n>>>>>>>>> replace\n```\n";
        let (path, blocks) = parse(answer).unwrap().unwrap();
        assert_eq!(path, "src/main.rs");
        assert_eq!(
            blocks,
            [
                block("fn a() {}", "fn a() { b() }"),
                block("let x = 1;", "")
            ]
        );
        // A divider inside the replacement is content, for example a Markdown heading.
        let (_, blocks) = parse(
            "EDIT nota.md\n<<<<<<< SEARCH\nTitolo\n=======\nTitolo\n=======\n>>>>>>> REPLACE",
        )
        .unwrap()
        .unwrap();
        assert_eq!(blocks, [block("Titolo", "Titolo\n=======")]);
        assert!(parse("WRITE a.txt\nciao").is_none());
        for (answer, error) in [
            ("EDIT \n<<<<<<< SEARCH", "senza percorso"),
            (
                "<<<<<<< SEARCH\nporta = 8080\n=======\nporta = 9090\n>>>>>>> REPLACE",
                "senza la riga EDIT",
            ),
            (
                "```\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE\n```",
                "senza la riga EDIT",
            ),
            ("EDIT a.txt\n", "senza blocchi"),
            (
                "EDIT a.txt\nEcco la modifica:\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE",
                "fuori dai blocchi",
            ),
            (
                "EDIT a.txt\n<<<<<<< SEARCH\na\n>>>>>>> REPLACE",
                "senza la riga =======",
            ),
            ("EDIT a.txt\n<<<<<<< SEARCH\na\n=======\nb", "incompleto"),
        ] {
            let message = parse(answer).unwrap().unwrap_err().to_string();
            assert!(message.contains(error), "{answer:?} → {message}");
        }
    }

    #[test]
    fn accepts_the_edit_line_repeated_for_the_same_file() {
        // The shape of a real Qwen4 answer in the suite with v0.19.3, shortened: two EDIT sections
        // for the same file, the function before the tests and then the new tests.
        let answer = "EDIT src/lib.rs\n<<<<<<< SEARCH\n    parts.join(\" \")\n}\n\n#[cfg(test)]\nmod tests {\n=======\n    parts.join(\" \")\n}\n\npub fn parse_duration(text: &str) -> Option<u64> {\n    text.parse().ok()\n}\n\n#[cfg(test)]\nmod tests {\n>>>>>>> REPLACE\nEDIT src/lib.rs\n<<<<<<< SEARCH\n    #[test]\n    fn formatta() {\n        assert_eq!(format_duration(0), \"0s\");\n    }\n}\n=======\n    #[test]\n    fn formatta() {\n        assert_eq!(format_duration(0), \"0s\");\n    }\n\n    #[test]\n    fn analizza() {\n        assert_eq!(parse_duration(\"45\"), Some(45));\n    }\n}\n>>>>>>> REPLACE";
        let file = "    parts.join(\" \")\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn formatta() {\n        assert_eq!(format_duration(0), \"0s\");\n    }\n}\n";
        let (path, blocks) = parse(answer).unwrap().unwrap();
        assert_eq!((path.as_str(), blocks.len()), ("src/lib.rs", 2));
        let (out, fits) = apply(&path, file, &blocks).unwrap();
        assert_eq!(fits, [Fit::Exact, Fit::Exact]);
        assert_eq!(
            out,
            "    parts.join(\" \")\n}\n\npub fn parse_duration(text: &str) -> Option<u64> {\n    text.parse().ok()\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn formatta() {\n        assert_eq!(format_duration(0), \"0s\");\n    }\n\n    #[test]\n    fn analizza() {\n        assert_eq!(parse_duration(\"45\"), Some(45));\n    }\n}\n"
        );
        // The same file written differently, before the first block or inside a fence.
        for answer in [
            "EDIT src/lib.rs\nEDIT src/lib.rs\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE",
            "EDIT src/lib.rs\n```rust\nEDIT ./src\\lib.rs\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE\n```",
        ] {
            let (path, blocks) = parse(answer).unwrap().unwrap();
            assert_eq!(
                (path.as_str(), blocks),
                ("src/lib.rs", vec![block("a", "b")])
            );
        }
        // Another file still waits for its own action, with a message that says so.
        let message = parse("EDIT src/lib.rs\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE\nEDIT src/main.rs\n<<<<<<< SEARCH\nc\n=======\nd\n>>>>>>> REPLACE")
            .unwrap()
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("un EDIT cambia un solo file") && message.contains("src/main.rs"),
            "{message}"
        );
        for line in ["EDIT", "EDITOR src/lib.rs"] {
            let answer =
                format!("EDIT src/lib.rs\n{line}\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE");
            let message = parse(&answer).unwrap().unwrap_err().to_string();
            assert!(message.contains("fuori dai blocchi"), "{line} → {message}");
        }
    }

    #[test]
    fn applies_exact_tolerant_and_indented_blocks_preserving_line_endings() {
        let file = "fn main() {\r\n    let a = 1;   \r\n    println!(\"{a}\");\r\n}\r\n";
        // Exact, keeping CRLF and the final newline.
        let (out, fits) = apply("m.rs", file, &[block("}", "}\n// fine")]).unwrap();
        assert_eq!(
            out,
            "fn main() {\r\n    let a = 1;   \r\n    println!(\"{a}\");\r\n}\r\n// fine\r\n"
        );
        assert_eq!(fits, [Fit::Exact]);
        // Trailing spaces and blank edges ignored.
        let (out, fits) = apply(
            "m.rs",
            file,
            &[block("\n    let a = 1;\n", "    let a = 2;")],
        )
        .unwrap();
        assert!(out.contains("    let a = 2;\r\n"), "{out:?}");
        assert_eq!(fits, [Fit::Spaces]);
        // Unindented SEARCH: the file indentation is applied to the replacement.
        let (out, fits) = apply(
            "m.rs",
            file,
            &[block(
                "let a = 1;\nprintln!(\"{a}\");",
                "let a = 3;\nif a > 2 {\n    println!(\"{a}\");\n}",
            )],
        )
        .unwrap();
        assert_eq!(
            out,
            "fn main() {\r\n    let a = 3;\r\n    if a > 2 {\r\n        println!(\"{a}\");\r\n    }\r\n}\r\n"
        );
        assert_eq!(fits, [Fit::Indent]);
        // Over-indented SEARCH: the extra indentation is removed from the replacement.
        let (out, _) = apply("m.rs", "a\n  b\n", &[block("    b", "    c")]).unwrap();
        assert_eq!(out, "a\n  c\n");
        assert_eq!(
            describe(&[Fit::Exact, Fit::Spaces, Fit::Indent]),
            "EDIT: 3 blocchi applicati (1 con spazi diversi, 1 con rientro adattato)"
        );
        // A file without final newline keeps it that way; several blocks apply in order.
        let (out, fits) = apply(
            "t.txt",
            "uno\ndue",
            &[block("uno", "1"), block("1\ndue", "1\n2")],
        )
        .unwrap();
        assert_eq!(out, "1\n2");
        assert_eq!(describe(&fits), "EDIT: 2 blocchi applicati");
    }

    #[test]
    fn refuses_ambiguous_missing_and_partial_edits_without_changes() {
        let file = "a = 1\nb = 2\na = 1\n";
        let error = apply("c.txt", file, &[block("a = 1", "a = 9")])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("compare 2 volte (righe 1-1, 3-3)"),
            "{error}"
        );
        let error = apply("c.txt", file, &[block("b = 2\nc = 3", "x")])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("La prima riga compare alla riga 2") && error.contains("   2 | b = 2"),
            "{error}"
        );
        let error = apply("c.txt", file, &[block("zeta", "x")])
            .unwrap_err()
            .to_string();
        assert!(error.contains("Rileggi il file"), "{error}");
        // All or nothing: the second block fails, so the first is not applied either.
        let error = apply("c.txt", file, &[block("b = 2", "b = 3"), block("q", "r")])
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Nessuna modifica applicata a c.txt. blocco 2 di 2:"),
            "{error}"
        );
        // Empty SEARCH only creates an empty or missing file.
        let (out, fits) = apply("n.txt", "", &[block("", "nuovo\ntesto")]).unwrap();
        assert_eq!((out.as_str(), fits[0]), ("nuovo\ntesto\n", Fit::NewFile));
        let error = apply("c.txt", file, &[block("", "x")])
            .unwrap_err()
            .to_string();
        assert!(error.contains("SEARCH vuoto"), "{error}");
        // A different indentation that is not uniform is not guessed.
        assert!(
            apply(
                "i.py",
                "def f():\n    a\n        b\n",
                &[block("a\nb", "c")]
            )
            .is_err()
        );
    }
}
