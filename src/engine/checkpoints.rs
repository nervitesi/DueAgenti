//! Punti di ripristino: una copia dei file della cartella di lavoro all'inizio dell'incarico, a ogni
//! punto verificato e alla consegna, con le modifiche di ciascun punto e il ripristino dei file.
//! L'idea riprende i checkpoint di Cline e Claude Code.
//!
//! Le copie stanno in un repository git «ombra» dentro l'archivio di DueAgenti, uno per cartella
//! di lavoro. Il `.git` dell'utente non viene mai letto né modificato. Restano esclusi le cartelle
//! di build e delle dipendenze, i file indicati nei `.gitignore`, i file oltre 50 MB, i
//! collegamenti e i progetti git annidati. Un punto che non si può creare produce solo una riga
//! nella cronologia: l'incarico prosegue.

use super::*;

/// Patterns always left out of the copies: build outputs, dependencies, editor state, secrets.
const BASE_EXCLUDE: &str = "/.git/\ntarget/\nbuild/\n.gradle/\nnode_modules/\ndist/\nout/\n.idea/\n.vs/\n__pycache__/\n*.pyc\n.venv/\nvenv/\n.env\n.env.*\n";
/// Byte-exact copies: no line-ending conversion, filters (LFS) or keyword expansion, whatever the
/// `.gitattributes` of the workspace say. `info/attributes` takes precedence over them.
const ATTRIBUTES: &str = "* -text -filter -ident -working-tree-encoding -export-subst\n";
const MB: u64 = 1024 * 1024;
const MAX_FILE: u64 = 50 * MB;
const MAX_TOTAL: u64 = 500 * MB;
const MAX_FILES: usize = 20_000;
/// Changes stored with each checkpoint; the total is kept apart.
const LISTED: usize = 200;
const GIT_MISSING: &str =
    "Git non trovato: installa Git per Windows per usare i punti di ripristino";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub enum Kind {
    #[serde(rename = "A")]
    Added,
    #[serde(rename = "M")]
    Modified,
    #[serde(rename = "D")]
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Change {
    pub kind: Kind,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Checkpoint {
    pub commit: String,
    pub label: String,
    pub at_ms: u64,
    /// Changes since the previous copy of the same folder, at most [`LISTED`].
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub total: usize,
    /// Files and folders left out of this copy, with the reason.
    #[serde(default)]
    pub skipped: Vec<String>,
}

/// What a restore would do, computed before asking the user.
pub struct Plan {
    /// From the current files to the checkpoint: added files are recreated, deleted files removed.
    pub changes: Vec<Change>,
    /// Files the restore would overwrite although no copy holds their current content.
    pub conflicts: Vec<String>,
}

/// One line for the activity log and the window: "3 file: 1 nuovo, 2 modificati".
pub fn describe(changes: &[Change], total: usize) -> String {
    if total == 0 {
        return "nessuna modifica".into();
    }
    let count = |kind| changes.iter().filter(|c| c.kind == kind).count();
    let parts = [
        (count(Kind::Added), "nuovo", "nuovi"),
        (count(Kind::Modified), "modificato", "modificati"),
        (count(Kind::Deleted), "eliminato", "eliminati"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
    .collect::<Vec<_>>()
    .join(", ");
    let shown = if total > changes.len() {
        format!(" (elencati {})", changes.len())
    } else {
        String::new()
    };
    format!("{total} file: {parts}{shown}")
}

/// Records a checkpoint of the workspace when enabled. Git failures only add a line to the log;
/// the error returned is a failure of the job database. Without `always` a checkpoint identical
/// to the last one of this job is not repeated.
pub(super) fn record(
    job: &mut Job,
    root: &Path,
    label: &str,
    always: bool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    if !job.settings.checkpoints {
        return Ok(());
    }
    let skip = (!always)
        .then(|| job.checkpoints.last().map(|point| point.commit.clone()))
        .flatten();
    match Shadow::open(root).and_then(|shadow| shadow.snapshot(label, skip.as_deref())) {
        Ok(Some(point)) => {
            let mut text = format!(
                "Punto di ripristino · {label} · {}",
                describe(&point.changes, point.total)
            );
            if !point.skipped.is_empty() {
                text.push_str(&format!(" · esclusi: {}", point.skipped.join(", ")));
            }
            job.checkpoints.push(point);
            save(job)?;
            event(job, notify, &text)
        }
        Ok(None) => Ok(()),
        Err(error) => event(
            job,
            notify,
            &format!("Punto di ripristino non creato · {label} · {error:#}"),
        ),
    }
}

/// The changes recorded by a checkpoint, as a unified diff with a summary per file.
pub fn changes_text(workspace: &Path, commit: &str) -> Result<String> {
    let shadow = Shadow::open(&workspace.canonicalize()?)?;
    let text = shadow.git(
        None,
        &[
            "show",
            "--format=",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            "--stat=110",
            "--patch",
            commit,
        ],
    )?;
    Ok(clip(&text, 300_000))
}

/// Left out of the Verifier's diff: `cargo test` recreates `Cargo.lock` at every run, and in the
/// second suite round the Verifier asked again and again to delete it. Restore points keep it;
/// build folders such as `target/` never enter them.
const REGENERATED: &str = ":(exclude,glob)**/Cargo.lock";

/// What changed in the workspace since the first restore point of the job, as a unified diff with a
/// summary per file: the Verifier sees the scope of the changes, files left by the agents
/// included, even when the files are too long to show. `None` without restore points or git.
pub(super) fn diff_since_start(job: &Job, root: &Path, budget: usize) -> Option<String> {
    if !job.settings.checkpoints {
        return None;
    }
    let start = job.checkpoints.first()?;
    let shadow = Shadow::open(root).ok()?;
    let tree = shadow.current_tree().ok()?;
    let text = shadow
        .git(
            None,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-renames",
                "--stat=110",
                "--patch",
                &start.commit,
                &tree,
                "--",
                ".",
                REGENERATED,
            ],
        )
        .ok()?;
    Some(if text.trim().is_empty() {
        "Nessun file cambiato.".into()
    } else {
        clip(&text, budget)
    })
}

/// Whether `files` are all byte for byte as in the first restore point of the job: the agents have
/// not changed them yet. `false` whenever that is not certain: restore points off or missing, git
/// unavailable, a file absent from the first copy because it is new, ignored or too large.
pub(super) fn unchanged_since_start(job: &Job, root: &Path, files: &[String]) -> bool {
    let Some(start) = job.checkpoints.first().filter(|_| job.settings.checkpoints) else {
        return false;
    };
    if files.is_empty() {
        return false;
    }
    let Ok(shadow) = Shadow::open(root) else {
        return false;
    };
    let paths: Vec<String> = files
        .iter()
        .map(|file| {
            let path = file.replace('\\', "/");
            path.strip_prefix("./").unwrap_or(&path).to_owned()
        })
        .collect();
    let mut listing = vec![
        "--literal-pathspecs",
        "ls-tree",
        "-z",
        start.commit.as_str(),
        "--",
    ];
    listing.extend(paths.iter().map(String::as_str));
    let mut hashing = vec!["hash-object", "--no-filters", "--"];
    hashing.extend(paths.iter().map(String::as_str));
    let (Ok(saved), Ok(current)) = (shadow.git(None, &listing), shadow.git(None, &hashing)) else {
        return false;
    };
    // Each entry of the listing is "<mode> blob <id>\t<path>".
    let saved: BTreeMap<&str, &str> = saved
        .split('\0')
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            Some((path, meta.split(' ').nth(2)?))
        })
        .collect();
    let current: Vec<&str> = current.lines().map(str::trim).collect();
    current.len() == paths.len()
        && paths
            .iter()
            .zip(current)
            .all(|(path, id)| saved.get(path.as_str()) == Some(&id))
}

/// What restoring a checkpoint would change in the workspace now.
pub fn plan(workspace: &Path, commit: &str) -> Result<Plan> {
    let root = workspace.canonicalize()?;
    plan_with(&Shadow::open(&root)?, commit)
}

/// Brings the files back to a checkpoint of the job. The current files are saved first as a new
/// checkpoint, so the restore can be undone. Returns the line shown to the user.
pub fn restore(job: &mut Job, commit: &str) -> Result<String> {
    let target = job
        .checkpoints
        .iter()
        .find(|point| point.commit == commit)
        .context("Punto di ripristino sconosciuto per questo incarico")?
        .clone();
    let root = job.settings.workspace.canonicalize()?;
    let shadow = Shadow::open(&root)?;
    let plan = plan_with(&shadow, commit)?;
    ensure!(
        plan.conflicts.is_empty(),
        "Il ripristino sovrascriverebbe file senza copia di sicurezza (esclusi o ignorati): {}. Spostali o rinominali e riprova",
        plan.conflicts.join(", ")
    );
    if plan.changes.is_empty() {
        return Ok(format!(
            "I file coincidono già con il punto «{}»: nessuna modifica",
            target.label
        ));
    }
    let safety = shadow
        .snapshot(&format!("Prima del ripristino di «{}»", target.label), None)?
        .context("Copia di sicurezza non creata")?;
    shadow.git(None, &["reset", "-q", "--hard", commit])?;
    let total = plan.changes.len();
    let mut changes = plan.changes;
    changes.truncate(LISTED);
    let summary = format!(
        "Ripristino · file riportati al punto «{}» · {} · lo stato precedente è salvato come «{}»",
        target.label,
        describe(&changes, total),
        safety.label
    );
    job.checkpoints.push(safety);
    job.checkpoints.push(Checkpoint {
        commit: commit.to_owned(),
        label: format!("Ripristinato «{}»", target.label),
        at_ms: now_ms(),
        changes,
        total,
        skipped: vec![],
    });
    if job.status != Status::Completed {
        // Evidence and verdicts described the files before the restore: collect them again.
        job.review_ready = false;
        job.work_verified = false;
        job.step = 0;
        job.checks.clear();
        job.feedback = format!(
            "L'utente ha riportato i file al punto di ripristino «{}». Rileggi i file prima di continuare.",
            target.label
        );
        job.feedback_from_gpt = false;
    }
    save(job)?;
    event(job, &|_: &Job, _: &str| {}, &summary)?;
    Ok(summary)
}

fn plan_with(shadow: &Shadow, commit: &str) -> Result<Plan> {
    let tree = shadow.current_tree()?;
    let changes = parse_changes(&shadow.git(
        None,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--name-status",
            "--no-renames",
            &tree,
            commit,
        ],
    )?);
    // Recreated files that already exist on disk are excluded or ignored, so no copy has them.
    let conflicts = changes
        .iter()
        .filter(|change| {
            change.kind == Kind::Added
                && fs::symlink_metadata(shadow.root.join(&change.path)).is_ok()
        })
        .map(|change| change.path.clone())
        .collect();
    Ok(Plan { changes, conflicts })
}

struct Shadow {
    git_dir: PathBuf,
    root: PathBuf,
}

impl Shadow {
    fn open(root: &Path) -> Result<Self> {
        let store = storage()?;
        ensure!(
            !store.canonicalize()?.starts_with(root),
            "la cartella di lavoro contiene l'archivio di DueAgenti"
        );
        let key =
            ring::digest::digest(&ring::digest::SHA256, plain(root).to_lowercase().as_bytes());
        let key = key.as_ref()[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let git_dir = store.join("punti-di-ripristino").join(key);
        if !git_dir.join("HEAD").is_file() {
            fs::create_dir_all(&git_dir)?;
            let output = clean(provider::hidden("git.exe"))
                .args(["init", "--bare", "-q"])
                .arg(plain(&git_dir))
                .output()
                .context(GIT_MISSING)?;
            ensure!(
                output.status.success(),
                "git init: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        fs::create_dir_all(git_dir.join("info"))?;
        fs::write(git_dir.join("info").join("attributes"), ATTRIBUTES)?;
        fs::write(git_dir.join("cartella.txt"), plain(root))?;
        Ok(Self {
            git_dir,
            root: root.to_path_buf(),
        })
    }

    /// Runs git on the shadow repository with the workspace as work tree. User and global
    /// settings that could change the copy, sign commits or run hooks are overridden.
    fn git(&self, index: Option<&Path>, args: &[&str]) -> Result<String> {
        let mut command = clean(provider::hidden("git.exe"));
        command
            .current_dir(&self.root)
            .arg(format!("--git-dir={}", plain(&self.git_dir)))
            .arg("--work-tree=.");
        let hooks = format!("core.hooksPath={}", plain(&self.git_dir.join("hooks")));
        for setting in [
            "user.name=DueAgenti",
            "user.email=dueagenti@localhost",
            "core.autocrlf=false",
            "core.safecrlf=false",
            "core.longpaths=true",
            "core.quotepath=false",
            "core.fsmonitor=false",
            "core.untrackedCache=false",
            "commit.gpgsign=false",
            "gc.autoDetach=false",
            &hooks,
        ] {
            command.args(["-c", setting]);
        }
        if let Some(index) = index {
            command.env("GIT_INDEX_FILE", index);
        }
        let output = command.args(args).output().context(GIT_MISSING)?;
        ensure!(
            output.status.success(),
            "git {}: {}",
            args.iter().find(|arg| !arg.starts_with('-')).unwrap_or(&""),
            clip(String::from_utf8_lossy(&output.stderr).trim(), 600)
        );
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// The tree of the workspace as it is now, without a checkpoint. A copy of the index keeps
    /// git's file cache without touching the real one.
    fn current_tree(&self) -> Result<String> {
        let index = self.temp("indice");
        let real = self.git_dir.join("index");
        if real.is_file() {
            fs::copy(&real, &index)?;
        }
        let staged = self.stage(Some(&index));
        let _ = fs::remove_file(&index);
        Ok(staged?.0)
    }

    fn temp(&self, name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        self.git_dir
            .join(format!("{name}-{}-{nanos}", std::process::id()))
    }

    /// Stages the workspace into `index` (the real index by default) and returns the tree with
    /// the list of what was left out. Fails when the folder is too large for a copy.
    fn stage(&self, index: Option<&Path>) -> Result<(String, Vec<String>)> {
        let exclude = self.git_dir.join("info").join("exclude");
        fs::write(&exclude, BASE_EXCLUDE)?;
        let listed = self.git(
            index,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )?;
        let (mut extra, mut skipped) = (Vec::new(), Vec::new());
        let (mut bytes, mut files) = (0u64, 0usize);
        for path in listed.split('\0').filter(|path| !path.is_empty()) {
            // Nested repositories are listed as folders: `git add` cannot copy their files.
            if let Some(folder) = path.strip_suffix('/') {
                extra.push(folder.to_owned());
                skipped.push(format!("{folder}/ (progetto git annidato)"));
                continue;
            }
            let Ok(metadata) = fs::symlink_metadata(self.root.join(path)) else {
                continue; // Deleted since the last copy.
            };
            if metadata.file_type().is_symlink() || reparse_point(&metadata) {
                extra.push(path.to_owned());
                skipped.push(format!("{path} (collegamento)"));
            } else if metadata.len() > MAX_FILE {
                extra.push(path.to_owned());
                skipped.push(format!("{path} ({} MB)", metadata.len() / MB));
            } else if metadata.is_file() {
                bytes += metadata.len();
                files += 1;
            }
        }
        ensure!(
            bytes <= MAX_TOTAL && files <= MAX_FILES,
            "cartella troppo grande per una copia: {files} file, {} MB. Limiti {MAX_FILES} file e {} MB, escluse le cartelle di build e i file oltre {} MB",
            bytes / MB,
            MAX_TOTAL / MB,
            MAX_FILE / MB
        );
        if !extra.is_empty() {
            let mut text = BASE_EXCLUDE.to_owned();
            for path in &extra {
                text.push_str(&pattern(path));
                text.push('\n');
            }
            fs::write(&exclude, text)?;
            // Files excluded now may have been copied before: take them out of the index too.
            let list = self.temp("esclusi");
            fs::write(&list, extra.join("\0"))?;
            let removed = self.git(
                index,
                &[
                    "--literal-pathspecs",
                    "rm",
                    "-r",
                    "-q",
                    "-f",
                    "--cached",
                    "--ignore-unmatch",
                    &format!("--pathspec-from-file={}", plain(&list)),
                    "--pathspec-file-nul",
                ],
            );
            let _ = fs::remove_file(&list);
            removed?;
        }
        self.git(index, &["add", "-A"])?;
        let tree = self.git(index, &["write-tree"])?.trim().to_owned();
        skipped.truncate(20);
        Ok((tree, skipped))
    }

    /// Commits the workspace. Returns `None` without committing when nothing changed since
    /// `skip`, the last checkpoint of the job, if it is still the latest copy of the folder.
    fn snapshot(&self, label: &str, skip: Option<&str>) -> Result<Option<Checkpoint>> {
        let (tree, skipped) = self.stage(None)?;
        let head = self
            .git(None, &["rev-parse", "-q", "--verify", "HEAD"])
            .ok()
            .map(|head| head.trim().to_owned());
        if let (Some(head), Some(skip)) = (&head, skip)
            && head == skip
            && self
                .git(None, &["rev-parse", &format!("{head}^{{tree}}")])?
                .trim()
                == tree
        {
            return Ok(None);
        }
        self.git(
            None,
            &["commit", "-q", "--no-verify", "--allow-empty", "-m", label],
        )?;
        let commit = self.git(None, &["rev-parse", "HEAD"])?.trim().to_owned();
        // Restores move HEAD back: a ref per checkpoint keeps every copy reachable.
        self.git(
            None,
            &["update-ref", &format!("refs/dueagenti/{commit}"), &commit],
        )?;
        let mut changes = parse_changes(&self.git(
            None,
            &[
                "diff-tree",
                "-r",
                "-z",
                "--root",
                "--no-commit-id",
                "--name-status",
                "--no-renames",
                &commit,
            ],
        )?);
        let total = changes.len();
        changes.truncate(LISTED);
        Ok(Some(Checkpoint {
            commit,
            label: label.to_owned(),
            at_ms: now_ms(),
            changes,
            total,
            skipped,
        }))
    }
}

/// Git must not follow variables set for another repository.
fn clean(mut command: Command) -> Command {
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_CEILING_DIRECTORIES",
    ] {
        command.env_remove(name);
    }
    command.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    command
}

/// Git for Windows does not accept verbatim `\\?\` paths.
fn plain(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
    }
}

/// An exclude pattern that matches exactly this path from the workspace root.
fn pattern(path: &str) -> String {
    let mut out = String::from("/");
    for letter in path.chars() {
        if matches!(letter, '\\' | '*' | '?' | '[' | ']' | '!' | '#') {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

fn reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

fn parse_changes(raw: &str) -> Vec<Change> {
    let mut parts = raw.split('\0').filter(|part| !part.is_empty());
    let mut changes = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        let kind = match status.chars().next() {
            Some('A') => Kind::Added,
            Some('D') => Kind::Deleted,
            _ => Kind::Modified,
        };
        changes.push(Change {
            kind,
            path: path.to_owned(),
        });
    }
    changes
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// A milestone goal shortened for a checkpoint label.
pub(super) fn short(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let mut chars = line.chars();
    let mut shortened: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        shortened.push('…');
    }
    shortened
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job_in(root: &Path) -> Job {
        test_storage();
        let settings: Settings = serde_json::from_value(json!({
            "roles": null,
            "workspace": root,
            "base": "http://127.0.0.1:1/v1",
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": false,
            "allow_web": false
        }))
        .unwrap();
        assert!(
            settings.checkpoints,
            "enabled by default for saved settings"
        );
        let mut job = Job::new("Prova dei punti di ripristino".into(), settings);
        job.id = format!("test-punti-{}-{}", std::process::id(), now_ms());
        job
    }

    #[test]
    fn the_verifier_diff_covers_every_change_since_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let long: String = (1..=400).map(|n| format!("riga {n}\n")).collect();
        fs::write(root.join("lungo.txt"), &long).unwrap();
        fs::write(root.join("vecchio.txt"), "da togliere\n").unwrap();
        let mut job = job_in(&root);
        let quiet = |_: &Job, _: &str| {};
        assert!(diff_since_start(&job, &root, 8000).is_none());
        record(&mut job, &root, "Inizio dell'incarico", true, &quiet).unwrap();
        assert_eq!(
            diff_since_start(&job, &root, 8000).as_deref(),
            Some("Nessun file cambiato.")
        );
        // Lock files written by cargo are not changes of the agents.
        fs::create_dir_all(root.join("strumento")).unwrap();
        for lock in ["Cargo.lock", "strumento/Cargo.lock"] {
            fs::write(root.join(lock), "version = 4\n").unwrap();
        }
        assert_eq!(
            diff_since_start(&job, &root, 8000).as_deref(),
            Some("Nessun file cambiato.")
        );

        fs::write(
            root.join("lungo.txt"),
            long.replace("riga 300\n", "riga trecento\n"),
        )
        .unwrap();
        fs::remove_file(root.join("vecchio.txt")).unwrap();
        fs::write(root.join("aiuto.py"), "print('prova')\n").unwrap();
        let diff = diff_since_start(&job, &root, 8000).unwrap();
        for expected in [
            "lungo.txt",
            "-riga 300",
            "+riga trecento",
            "vecchio.txt",
            "-da togliere",
            "aiuto.py",
            "+print('prova')",
        ] {
            assert!(diff.contains(expected), "{expected} in {diff}");
        }
        // Only the changed line and its context, not the whole long file.
        assert!(!diff.contains("riga 200\n"), "{diff}");
        assert!(!diff.contains("Cargo.lock"), "{diff}");
        // No checkpoint was added and the real index was not touched. Restoring still removes the
        // lock files: only the Verifier's diff leaves them out.
        assert_eq!(job.checkpoints.len(), 1);
        assert_eq!(
            plan(&root, &job.checkpoints[0].commit)
                .unwrap()
                .changes
                .len(),
            5
        );

        job.settings.checkpoints = false;
        assert!(diff_since_start(&job, &root, 8000).is_none());
    }

    #[test]
    fn only_untouched_starting_files_count_as_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn uno() {}\n").unwrap();
        fs::write(root.join("a[1].txt"), "parentesi\n").unwrap();
        fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        fs::write(root.join("app.log"), "ignorato\n").unwrap();
        let mut job = job_in(&root);
        let quiet = |_: &Job, _: &str| {};
        let files = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        // No restore point yet: not known, so not unchanged.
        assert!(!unchanged_since_start(&job, &root, &files(&["src/lib.rs"])));
        record(&mut job, &root, "Inizio dell'incarico", true, &quiet).unwrap();
        assert!(unchanged_since_start(
            &job,
            &root,
            &files(&["src/lib.rs", "a[1].txt"])
        ));
        assert!(unchanged_since_start(
            &job,
            &root,
            &files(&["src\\lib.rs", "./a[1].txt"])
        ));
        assert!(!unchanged_since_start(&job, &root, &files(&[])));
        // Ignored files have no copy.
        assert!(!unchanged_since_start(&job, &root, &files(&["app.log"])));
        // A new file is a change, and so is one changed file among unchanged ones.
        fs::write(root.join("nuovo.md"), "testo\n").unwrap();
        assert!(!unchanged_since_start(
            &job,
            &root,
            &files(&["src/lib.rs", "nuovo.md"])
        ));
        fs::write(root.join("a[1].txt"), "parentesi quadre\n").unwrap();
        assert!(!unchanged_since_start(
            &job,
            &root,
            &files(&["src/lib.rs", "a[1].txt"])
        ));
        // Later restore points do not move the start.
        record(
            &mut job,
            &root,
            "Punto verificato 1/1 · prova",
            false,
            &quiet,
        )
        .unwrap();
        assert_eq!(job.checkpoints.len(), 2);
        assert!(!unchanged_since_start(&job, &root, &files(&["a[1].txt"])));
        assert!(unchanged_since_start(&job, &root, &files(&["src/lib.rs"])));
        job.settings.checkpoints = false;
        assert!(!unchanged_since_start(&job, &root, &files(&["src/lib.rs"])));
    }

    #[test]
    fn records_restores_and_undoes_without_touching_excluded_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn uno() -> u8 { 1 }\n").unwrap();
        fs::write(root.join("note.txt"), "riga\n").unwrap();
        fs::write(root.join(".gitattributes"), "* text=auto eol=crlf\n").unwrap();
        fs::write(root.join("target/debug/app.exe"), "binario").unwrap();
        fs::write(root.join(".env"), "TOKEN=segreto").unwrap();
        let mut job = job_in(&root);
        let quiet = |_: &Job, _: &str| {};

        record(&mut job, &root, "Inizio dell'incarico", true, &quiet).unwrap();
        assert_eq!(job.checkpoints.len(), 1);
        let start = job.checkpoints[0].clone();
        let mut paths: Vec<_> = start.changes.iter().map(|c| c.path.as_str()).collect();
        paths.sort();
        assert_eq!(paths, [".gitattributes", "note.txt", "src/lib.rs"]);
        assert!(start.changes.iter().all(|c| c.kind == Kind::Added));

        // Nothing changed: no duplicate checkpoint unless asked.
        record(&mut job, &root, "Ripresa dell'incarico", false, &quiet).unwrap();
        assert_eq!(job.checkpoints.len(), 1);

        fs::write(root.join("src/lib.rs"), "pub fn uno() -> u8 { 2 }\n").unwrap();
        fs::remove_file(root.join("note.txt")).unwrap();
        fs::write(root.join("nuovo.md"), "testo").unwrap();
        fs::write(root.join("target/debug/app.exe"), "binario nuovo").unwrap();
        record(
            &mut job,
            &root,
            "Punto verificato 1/2 · prima parte",
            false,
            &quiet,
        )
        .unwrap();
        let verified = job.checkpoints[1].clone();
        assert_eq!(verified.total, 3);
        assert_eq!(
            describe(&verified.changes, verified.total),
            "3 file: 1 nuovo, 1 modificato, 1 eliminato"
        );
        let diff = changes_text(&root, &verified.commit).unwrap();
        assert!(diff.contains("+pub fn uno() -> u8 { 2 }"), "{diff}");
        assert!(diff.contains("nuovo.md"), "{diff}");

        let preview = plan(&root, &start.commit).unwrap();
        assert!(preview.conflicts.is_empty());
        let mut kinds: Vec<_> = preview
            .changes
            .iter()
            .map(|c| (c.path.as_str(), c.kind))
            .collect();
        kinds.sort();
        assert_eq!(
            kinds,
            [
                ("note.txt", Kind::Added),
                ("nuovo.md", Kind::Deleted),
                ("src/lib.rs", Kind::Modified)
            ]
        );

        let line = restore(&mut job, &start.commit).unwrap();
        assert!(line.contains("Inizio dell'incarico"), "{line}");
        // Byte-exact despite eol=crlf in the workspace attributes.
        assert_eq!(fs::read(root.join("note.txt")).unwrap(), b"riga\n");
        assert_eq!(
            fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            "pub fn uno() -> u8 { 1 }\n"
        );
        assert!(!root.join("nuovo.md").exists());
        // Excluded files are never touched.
        assert_eq!(
            fs::read_to_string(root.join("target/debug/app.exe")).unwrap(),
            "binario nuovo"
        );
        assert_eq!(
            fs::read_to_string(root.join(".env")).unwrap(),
            "TOKEN=segreto"
        );
        let labels: Vec<_> = job.checkpoints.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels[2..],
            [
                "Prima del ripristino di «Inizio dell'incarico»",
                "Ripristinato «Inizio dell'incarico»"
            ]
        );
        assert!(job.feedback.contains("Rileggi i file"));

        // The restore can be undone from the safety copy.
        let safety = job.checkpoints[2].commit.clone();
        restore(&mut job, &safety).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            "pub fn uno() -> u8 { 2 }\n"
        );
        assert!(root.join("nuovo.md").is_file() && !root.join("note.txt").exists());
        let saved = history(&job.id).unwrap();
        assert!(saved.iter().any(|line| line.starts_with("Ripristino · ")));
    }

    #[test]
    fn nested_repositories_large_files_and_ignored_overwrites_are_kept_safe() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("app.log"), "prima versione").unwrap();
        fs::write(root.join("dati.bin"), "piccolo").unwrap();
        fs::write(root.join("a[1].txt"), "parentesi").unwrap();
        let mut job = job_in(&root);
        let quiet = |_: &Job, _: &str| {};
        record(&mut job, &root, "Inizio dell'incarico", true, &quiet).unwrap();
        let start = job.checkpoints[0].commit.clone();
        fs::remove_file(root.join("app.log")).unwrap();
        record(
            &mut job,
            &root,
            "Punto verificato 1/3 · pulizia",
            false,
            &quiet,
        )
        .unwrap();

        // A nested repository and a file over the size limit are left out, not copied.
        let nested = root.join("libreria");
        fs::create_dir_all(&nested).unwrap();
        let init = clean(provider::hidden("git.exe"))
            .args(["init", "-q"])
            .current_dir(&nested)
            .status()
            .unwrap();
        assert!(init.success());
        fs::write(nested.join("codice.rs"), "fn main() {}").unwrap();
        let big = fs::File::create(root.join("dati.bin")).unwrap();
        big.set_len(MAX_FILE + 1).unwrap();
        drop(big);
        // A file recreated where the workspace now ignores it.
        fs::write(
            root.join(".gitignore"),
            "*.log
",
        )
        .unwrap();
        fs::write(root.join("app.log"), "versione da non perdere").unwrap();
        record(
            &mut job,
            &root,
            "Punto verificato 2/3 · dati",
            false,
            &quiet,
        )
        .unwrap();
        let point = job.checkpoints.last().unwrap().clone();
        assert!(
            point
                .skipped
                .iter()
                .any(|s| s == "libreria/ (progetto git annidato)")
                && point.skipped.iter().any(|s| s == "dati.bin (50 MB)"),
            "{:?}",
            point.skipped
        );
        let mut kinds: Vec<_> = point
            .changes
            .iter()
            .map(|c| (c.path.as_str(), c.kind))
            .collect();
        kinds.sort();
        assert_eq!(
            kinds,
            [(".gitignore", Kind::Added), ("dati.bin", Kind::Deleted)]
        );

        // Restoring the start would overwrite two files no copy holds now: refused.
        let mut conflicts = plan(&root, &start).unwrap().conflicts;
        conflicts.sort();
        assert_eq!(conflicts, ["app.log", "dati.bin"]);
        let error = restore(&mut job, &start).unwrap_err().to_string();
        assert!(
            error.contains("app.log") && error.contains("dati.bin"),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(root.join("app.log")).unwrap(),
            "versione da non perdere"
        );
        assert_eq!(
            fs::metadata(root.join("dati.bin")).unwrap().len(),
            MAX_FILE + 1
        );

        fs::remove_file(root.join("app.log")).unwrap();
        fs::remove_file(root.join("dati.bin")).unwrap();
        restore(&mut job, &start).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("app.log")).unwrap(),
            "prima versione"
        );
        assert_eq!(
            fs::read_to_string(root.join("dati.bin")).unwrap(),
            "piccolo"
        );
        assert!(root.join("a[1].txt").is_file() && !root.join(".gitignore").exists());
        assert_eq!(
            fs::read_to_string(nested.join("codice.rs")).unwrap(),
            "fn main() {}"
        );
    }

    #[test]
    fn disabled_or_failing_checkpoints_never_stop_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut job = job_in(&root);
        job.settings.checkpoints = false;
        record(
            &mut job,
            &root,
            "Inizio dell'incarico",
            true,
            &|_: &Job, _: &str| {},
        )
        .unwrap();
        assert!(job.checkpoints.is_empty());

        job.settings.checkpoints = true;
        let missing = root.join("cartella-sparita");
        let lines = std::cell::RefCell::new(Vec::new());
        let notify = |_: &Job, line: &str| lines.borrow_mut().push(line.to_owned());
        record(&mut job, &missing, "Inizio dell'incarico", true, &notify).unwrap();
        assert!(job.checkpoints.is_empty());
        assert!(
            lines.borrow()[0].starts_with("Punto di ripristino non creato · Inizio dell'incarico"),
            "{:?}",
            lines.borrow()
        );
        assert_eq!(short("Prima riga molto lunga\nseconda", 10), "Prima riga…");
        assert_eq!(pattern("a[1]*.txt"), r"/a\[1\]\*.txt");
    }
}
