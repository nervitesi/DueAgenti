//! Controllo immediato: dopo ogni scrittura di un sorgente Rust o di `Cargo.toml` l'Esecutore
//! riceve subito gli errori di `cargo check`, senza attendere la build completa. L'idea riprende
//! OpenCode, che passa all'agente la diagnostica del language server dopo ogni modifica.
//!
//! Il controllo è un aiuto per l'Esecutore: non entra nelle prove, nei contatori delle
//! riparazioni né nella verifica, che restano basati sui comandi richiesti dall'utente.

use super::*;

/// What the Executor and the activity log receive after a check.
pub(super) struct Report {
    /// One line for the activity log.
    pub summary: String,
    /// Appended to the tool result of the write.
    pub message: String,
}

/// The manifest of the package that owns the written file, only for Rust sources or manifests
/// and only after a first build, so that dependencies are already available offline.
pub(super) fn manifest_for(root: &Path, written: &str) -> Option<PathBuf> {
    let path = Path::new(written);
    let relevant = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
        || path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("Cargo.toml"));
    if !relevant {
        return None;
    }
    let file = workspace_path(root, written).ok()?;
    let manifest = file
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .map(|dir| dir.join("Cargo.toml"))
        .find(|manifest| manifest.is_file())?;
    let built = manifest
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .any(|dir| dir.join("target").is_dir() && dir.join("Cargo.lock").is_file());
    built.then_some(manifest)
}

/// Runs `cargo check --offline` on the package. Returns `None` when the check could not judge the
/// sources, for example because a dependency is missing offline.
pub(super) fn check(manifest: &Path, stop: &AtomicBool) -> Result<Option<Report>> {
    let mut command = provider::hidden("cargo.exe");
    command
        .args(["check", "--offline", "--message-format=short"])
        .current_dir(manifest.parent().context("Manifest senza cartella")?);
    let started = Instant::now();
    let mut spawned = false;
    let (ok, output) = process_output(&mut command, stop, &mut spawned)?;
    Ok(interpret(ok, &output, started.elapsed()))
}

fn interpret(ok: bool, output: &str, elapsed: Duration) -> Option<Report> {
    let time = format!("{:.1} s", elapsed.as_secs_f64()).replace('.', ",");
    let offline_gap = [
        "failed to download",
        "attempting to make an HTTP request",
        "--offline",
    ]
    .iter()
    .any(|hint| output.contains(hint));
    let mut errors: Vec<&str> = Vec::new();
    for line in output.lines().map(str::trim) {
        let is_error = (line.starts_with("error") || line.contains(": error"))
            && !line.starts_with("error: could not compile")
            && !line.starts_with("error: aborting");
        if is_error && !errors.contains(&line) {
            errors.push(line);
        }
    }
    let warnings = output
        .lines()
        .filter(|line| line.contains(": warning"))
        .count();
    if ok {
        let warnings = match warnings {
            0 => String::new(),
            1 => ", 1 avviso".into(),
            n => format!(", {n} avvisi"),
        };
        return Some(Report {
            summary: format!("Controllo immediato · cargo check senza errori{warnings} in {time}"),
            message: format!(
                "Controllo immediato (cargo check --offline): nessun errore di compilazione{warnings}."
            ),
        });
    }
    if offline_gap || errors.is_empty() {
        return None;
    }
    let count = output
        .lines()
        .find_map(|line| {
            line.split("due to ")
                .nth(1)?
                .split_whitespace()
                .next()?
                .parse::<usize>()
                .ok()
        })
        .unwrap_or(errors.len());
    let shown = errors
        .iter()
        .take(10)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let label = if count == 1 { "errore" } else { "errori" };
    Some(Report {
        summary: format!("Controllo immediato · cargo check · {count} {label} in {time}"),
        message: redact(&format!(
            "Controllo immediato (cargo check --offline): {count} {label}. Correggi i sorgenti prima della build richiesta.\n{shown}"
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cargo(root: &Path, args: &[&str]) {
        let status = provider::hidden("cargo.exe")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn reports_errors_after_a_write_only_once_the_project_was_built() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"controllo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
        fs::write(root.join("note.md"), "testo").unwrap();
        // Before the first build dependencies may be missing offline: no check.
        assert!(manifest_for(&root, "src/lib.rs").is_none());
        cargo(&root, &["build", "--offline", "--quiet"]);
        assert!(manifest_for(&root, "note.md").is_none());
        assert!(manifest_for(&root, "../fuori.rs").is_none());
        let manifest = manifest_for(&root, "src/lib.rs").unwrap();
        assert_eq!(manifest, root.join("Cargo.toml"));
        assert_eq!(manifest_for(&root, "Cargo.toml").unwrap(), manifest);

        let stop = AtomicBool::new(false);
        fs::write(
            root.join("src/lib.rs"),
            "pub fn value() -> u8 { \"uno\" }\npub fn other() -> u8 { missing() }\n",
        )
        .unwrap();
        let broken = check(&manifest, &stop).unwrap().unwrap();
        assert!(broken.summary.contains("2 errori"), "{}", broken.summary);
        assert!(broken.message.contains("E0308"), "{}", broken.message);
        assert!(broken.message.contains("E0425"), "{}", broken.message);

        fs::write(root.join("src/lib.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
        let fixed = check(&manifest, &stop).unwrap().unwrap();
        assert!(fixed.summary.contains("senza errori"), "{}", fixed.summary);
    }

    #[test]
    fn nested_packages_use_their_own_manifest_and_missing_offline_crates_stay_silent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let package = root.join("strumento");
        fs::create_dir_all(package.join("src/bin")).unwrap();
        fs::create_dir_all(package.join("target")).unwrap();
        fs::write(package.join("Cargo.toml"), "[package]\nname = \"s\"\n").unwrap();
        fs::write(package.join("Cargo.lock"), "").unwrap();
        assert_eq!(
            manifest_for(&root, "strumento/src/bin/main.rs").unwrap(),
            package.join("Cargo.toml")
        );
        let offline = "error: no matching package named `serde` found\nlocation searched: registry `crates-io`\nAs a reminder, you're using offline mode (--offline)";
        assert!(interpret(false, offline, Duration::from_millis(300)).is_none());
        let warning = "src\\lib.rs:1:4: warning: function `x` is never used";
        let clean = interpret(true, warning, Duration::from_millis(1240)).unwrap();
        assert_eq!(
            clean.summary,
            "Controllo immediato · cargo check senza errori, 1 avviso in 1,2 s"
        );
        let manifest_error = "error: failed to parse manifest at `C:\\p\\Cargo.toml`";
        let report = interpret(false, manifest_error, Duration::from_millis(100)).unwrap();
        assert!(report.summary.contains("1 errore"));
    }
}
