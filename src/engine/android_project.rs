use super::*;
use reqwest::blocking::Client;
use std::io::Write;

mod device;
mod generation;
mod quality;
mod vector;

pub(super) use self::vector::VectorRecipe;
use self::{device::*, generation::*, quality::*, vector::*};

const APK: &str = "app/build/outputs/apk/debug/app-debug.apk";
const REPAIR_LIMIT: usize = 6;
const REVIEW_REPAIR_LIMIT: usize = 5;
// Includes two bounded supervisor replies and Esecutore's proposed amendment.
const REPAIR_FEEDBACK_CHARS: usize = 6600;
const VISUAL_PROOF_KEY: &str = "android-quality-proof";

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    label: String,
    package: String,
    #[serde(default)]
    application_id: Option<String>,
    #[serde(default)]
    adopted: bool,
    #[serde(default)]
    integrated_art: bool,
    #[serde(default)]
    portrait: bool,
    #[serde(default)]
    fullscreen: bool,
    #[serde(default)]
    tap: Option<[u16; 2]>,
    files: Vec<ProjectFile>,
    #[serde(default)]
    written: usize,
    #[serde(default)]
    repairs: usize,
    #[serde(default)]
    reviewed: bool,
    #[serde(default)]
    review_repairs: usize,
    #[serde(default)]
    repair_wave: usize,
    #[serde(default)]
    compiler_failures: CompilerFailures,
    #[serde(default)]
    compiler_advised: bool,
    #[serde(default)]
    teacher_directive: String,
    #[serde(default)]
    teacher_clarification: String,
    #[serde(default)]
    teacher_repairs: usize,
    #[serde(default)]
    teacher_approved: bool,
    #[serde(default)]
    visual_proof: Option<VisualProof>,
}

#[derive(Clone, Serialize, Deserialize)]
struct VisualProof {
    review: Review,
    repairs_before_verdict: usize,
    #[serde(default)]
    objection: String,
    #[serde(default)]
    experiment: Option<VisualExperiment>,
}

#[derive(Clone, Serialize, Deserialize)]
struct VisualExperiment {
    proposal: LocalAssessment,
    #[serde(default)]
    started_on_revision: Option<u64>,
}
impl VisualExperiment {
    fn should_write(&mut self, revision: u64) -> Result<bool> {
        if let Some(start) = self.started_on_revision {
            ensure!(
                revision != start,
                "L'unico esperimento visivo locale è già stato avviato e il sorgente è invariato. Occorre una nuova prova"
            );
            return Ok(false);
        }
        self.started_on_revision = Some(revision);
        Ok(true)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct CompilerFailures {
    issue: String,
    baseline: u64,
    pending: Option<u64>,
    failed: BTreeSet<u64>,
}

impl CompilerFailures {
    fn observe(&mut self, issue: &str, source: u64) -> usize {
        if self.issue != issue {
            *self = Self {
                issue: issue.to_owned(),
                baseline: source,
                ..Self::default()
            };
        } else if self.pending.take() == Some(source) && source != self.baseline {
            self.failed.insert(source);
        }
        self.failed.len()
    }
}

fn java_revision(source: &str) -> u64 {
    static TOKENS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?s)"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|//[^\n]*|/\*.*?\*/|\w+|\S"#)
            .unwrap()
    });
    let mut hasher = DefaultHasher::new();
    for token in TOKENS.find_iter(source).map(|token| token.as_str()) {
        if !token.starts_with("//") && !token.starts_with("/*") {
            token.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn source_revision(path: &str, source: &str) -> u64 {
    if path.ends_with(".java") {
        return java_revision(source);
    }
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    hash.finish()
}

fn compiler_error(output: &str, file: &ProjectFile) -> Option<(String, String)> {
    static JAVAC: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\.java:(\d+):\s*(?:error|errore):\s*(.+)").unwrap()
    });
    let lines = output.lines().collect::<Vec<_>>();
    for (index, line) in lines.iter().enumerate() {
        if !line
            .replace('\\', "/")
            .to_lowercase()
            .contains(&file.path.to_lowercase())
        {
            continue;
        }
        let Some(matched) = JAVAC.captures(line) else {
            continue;
        };
        let near = &lines[index + 1..(index + 5).min(lines.len())];
        let symbol = near
            .iter()
            .find(|line| line.trim_start().starts_with("symbol:"))
            .map_or("", |line| line.trim());
        return Some((
            format!("{} {} {symbol}", file.path, &matched[2]),
            format!(
                "{}:{} {}\n{}",
                file.path,
                &matched[1],
                &matched[2],
                near.join("\n")
            ),
        ));
    }
    None
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    path: String,
    purpose: String,
}

#[derive(Deserialize)]
struct ProjectReview {
    decision: Decision,
    path: Option<String>,
    feedback: Option<String>,
}

struct ReviewFinding {
    path: String,
    feedback: String,
    blocks_install: bool,
}

#[derive(Deserialize)]
struct SourceEdits {
    edits: Vec<SourceEdit>,
}

#[derive(Deserialize)]
struct SourceEdit {
    before: String,
    after: String,
}

impl SourceEdits {
    fn apply(self, source: &str) -> Result<String> {
        ensure!(
            (1..=12).contains(&self.edits.len()),
            "Numero di modifiche non valido"
        );
        let mut result = source.to_owned();
        for edit in self.edits {
            ensure!(
                !edit.before.trim().is_empty()
                    && edit.before != edit.after
                    && result.matches(&edit.before).count() == 1,
                "La modifica non corrisponde a un punto univoco del sorgente"
            );
            result = result.replacen(&edit.before, &edit.after, 1);
        }
        Ok(result)
    }
}

pub(super) fn applies(job: &Job, root: &Path) -> Result<bool> {
    if job.android_project.is_some() {
        return Ok(true);
    }
    if job.settings.allow_process && existing(root)?.is_some() {
        return Ok(true);
    }
    let prompt = job.prompt.to_lowercase();
    Ok(job.plan.is_empty()
        && job.prompt != ANDROID
        && job.settings.allow_process
        && ["android", "java", "apk"]
            .iter()
            .all(|word| prompt.contains(word))
        && fs::read_dir(root)?.next().is_none())
}

pub(super) fn existing(root: &Path) -> Result<Option<Project>> {
    let manifest = root.join("app/src/main/AndroidManifest.xml");
    let gradle = ["app/build.gradle", "app/build.gradle.kts"]
        .iter()
        .map(|name| root.join(name))
        .find(|path| path.is_file());
    let Some(gradle) = gradle.filter(|_| manifest.is_file()) else {
        return Ok(None);
    };
    if !["settings.gradle", "settings.gradle.kts"]
        .iter()
        .any(|name| root.join(name).is_file())
    {
        return Ok(None);
    }
    let manifest = fs::read_to_string(manifest)?;
    if !manifest.contains("android.intent.action.MAIN")
        || !manifest.contains("android.intent.category.LAUNCHER")
    {
        return Ok(None);
    }
    static ID: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"\b(namespace|applicationId)\s*=?\s*["']([a-z][A-Za-z0-9_]*(?:\.[a-z][A-Za-z0-9_]*)+)["']"#).unwrap()
    });
    let gradle = fs::read_to_string(gradle)?;
    let ids: BTreeMap<_, _> = ID
        .captures_iter(&gradle)
        .map(|capture| {
            (
                capture.get(1).unwrap().as_str(),
                capture.get(2).unwrap().as_str(),
            )
        })
        .collect();
    let Some(&package) = ids.get("namespace").or_else(|| ids.get("applicationId")) else {
        return Ok(None);
    };
    if !(manifest.contains("android:name=\".MainActivity\"")
        || manifest.contains(&format!("android:name=\"{package}.MainActivity\"")))
    {
        return Ok(None);
    }
    let prefix = format!("app/src/main/java/{}", package.replace('.', "/"));
    let source = workspace_path(root, &prefix)?;
    if !source.join("MainActivity.java").is_file() {
        return Ok(None);
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(class) = name.to_str().and_then(|name| name.strip_suffix(".java")) else {
            continue;
        };
        if entry.file_type()?.is_file() && identifier(class) {
            files.push(ProjectFile {
                path: format!("{prefix}/{class}.java"),
                purpose: format!("Preserve the existing {class} class and its public interfaces."),
            });
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let project = Project {
        label: "Progetto Android esistente".into(),
        package: package.into(),
        application_id: ids.get("applicationId").map(|value| (*value).to_owned()),
        adopted: true,
        written: files.len(),
        files,
        ..Project::default()
    };
    project.validate()?;
    Ok(Some(project))
}

pub(super) fn run(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    ensure!(
        job.settings.allow_process,
        "Abilita build e terminale per compilare Android"
    );
    adopt_existing(job, root, notify)?;
    if job.android_project.is_none() {
        plan_project(job, client, context, stop, notify)?;
    }

    let mut project = job
        .android_project
        .clone()
        .context("Piano Android assente")?;
    if project.repair_wave != project.review_repairs {
        project.repairs = 0;
        project.repair_wave = project.review_repairs;
    }
    job.status = "Generazione Android".into();
    save(job)?;
    generate_files(job, root, client, context, stop, notify, &mut project)?;

    for operation in [AndroidOperation::Info, AndroidOperation::Wrapper] {
        let (ok, output) = check(job, root, stop, notify, operation)?;
        ensure!(ok, "Preparazione Android fallita: {output}");
    }
    let review_repairs_at_start = project.review_repairs;
    let teacher_repairs_at_start = project.teacher_repairs;
    let require_raster_device = project.adopted
        && project.integrated_art
        && ["galaxy", "dispositivo fisico", "physical device"]
            .iter()
            .any(|term| job.prompt.to_lowercase().contains(term));
    'evaluation: loop {
        let mut pending_review = None;
        let mut device_checked = false;
        loop {
            job.status = "Build Android".into();
            save(job)?;
            let (ok, output) = check(job, root, stop, notify, AndroidOperation::Build)?;
            if ok {
                project.compiler_failures = CompilerFailures::default();
                project.repairs = 0;
                let blocker = project.device_blocker(root)?;
                if blocker.is_none()
                    && (project.needs_teacher_proof() || project.can_review_image(job))
                {
                    event(
                        job,
                        notify,
                        "Android · collaudo della modifica richiesta dal supervisore prima della revisione funzionale",
                    )?;
                    let expected_device = require_raster_device
                        || job.artifacts.iter().any(|name| name.ends_with(".png"));
                    let image =
                        verify_on_device(job, root, stop, notify, &project, expected_device)?;
                    let rebuild = quality_cycle(
                        job,
                        root,
                        client,
                        context,
                        stop,
                        notify,
                        &mut project,
                        Some(
                            "La revisione funzionale generale segue questo collaudo. Valuta ora soltanto l'effetto della direttiva ricevuta e le sue prove. Riporta i limiti del controllo visivo disponibile.",
                        ),
                        image.as_ref().map(|file| file.path()),
                        teacher_repairs_at_start,
                    )?;
                    job.android_project = Some(project.clone());
                    save(job)?;
                    if rebuild {
                        continue 'evaluation;
                    }
                    device_checked = true;
                }
                if project.reviewed && blocker.is_none() {
                    break;
                }
                job.status = "Verifica del sorgente Android".into();
                let finding = match blocker {
                    Some(finding) => {
                        event(
                            job,
                            notify,
                            &format!(
                                "Android · controllo locale prima dell’installazione · {} · {}",
                                finding.path, finding.feedback
                            ),
                        )?;
                        Some(finding)
                    }
                    None => review_sources(job, root, client, context, stop, notify, &project)?,
                };
                if let Some(ReviewFinding {
                    path,
                    feedback,
                    blocks_install,
                }) = finding
                {
                    if project.review_repairs - review_repairs_at_start >= REVIEW_REPAIR_LIMIT
                        || (!blocks_install
                            && project.ready_for_quality_after_resume(
                                job.settings.quality_gpt,
                                review_repairs_at_start,
                            ))
                    {
                        ensure!(
                            !blocks_install,
                            "Il collaudo sul dispositivo richiede la correzione del difetto UI: {feedback}"
                        );
                        event(
                            job,
                            notify,
                            &format!(
                                "Android · proseguo con l'avvio di prova · verifica sorgente aperta: {feedback}"
                            ),
                        )?;
                        pending_review = Some(feedback);
                        break;
                    }
                    let file = project
                        .files
                        .iter()
                        .find(|file| file.path == path)
                        .context("Il file da correggere non appartiene al progetto")?;
                    generate(
                        job, root, client, context, stop, notify, &project, file, &feedback,
                    )?;
                    project.review_repairs += 1;
                    if blocks_install
                        && !project.teacher_directive.is_empty()
                        && !project.teacher_approved
                    {
                        project.teacher_repairs += 1;
                    }
                    device_checked = false;
                    project.reviewed = false;
                    project.repairs = 0;
                    project.repair_wave = project.review_repairs;
                } else {
                    project.reviewed = true;
                }
                job.android_project = Some(project.clone());
                save(job)?;
                if project.reviewed {
                    break;
                }
                continue;
            }
            device_checked = false;
            repair_build(
                job,
                root,
                client,
                context,
                stop,
                notify,
                &mut project,
                &output,
            )?;
        }

        let reviewer_image = if device_checked {
            None
        } else {
            verify_on_device(job, root, stop, notify, &project, require_raster_device)?
        };
        if (job.settings.quality_gpt || job.settings.dialogue_gpt)
            && !project.teacher_approved
            && quality_cycle(
                job,
                root,
                client,
                context,
                stop,
                notify,
                &mut project,
                pending_review.as_deref(),
                reviewer_image.as_ref().map(|file| file.path()),
                teacher_repairs_at_start,
            )?
        {
            job.android_project = Some(project.clone());
            save(job)?;
            continue 'evaluation;
        }
        job.android_project = Some(project.clone());
        if let Some(feedback) = pending_review {
            job.feedback = feedback.clone();
            save(job)?;
            bail!(
                "APK compilato e verificato. Resta aperta questa verifica funzionale: {feedback}"
            );
        }
        job.current = job.plan.len();
        return roles::finish(job, stop, notify);
    }
}

/// Adopts the Gradle project already in the workspace, keeping its sources and configuration.
fn adopt_existing(job: &mut Job, root: &Path, notify: &impl Fn(&Job, &str)) -> Result<()> {
    if job.android_project.is_none()
        && let Some(project) = existing(root)?
    {
        job.android_project = Some(project);
        if job.plan.is_empty() {
            job.plan = vec![Milestone {
                goal: "Aggiornare, compilare e verificare il progetto Android".into(),
                criteria: vec!["APK firmato e avviabile".into()],
            }];
        }
        save(job)?;
        event(
            job,
            notify,
            "Android · progetto esistente riconosciuto, mantengo sorgenti e configurazione",
        )?;
    }
    Ok(())
}

/// Asks the Strategist for the files of a new app, retrying with the reason a plan was rejected.
fn plan_project(
    job: &mut Job,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    job.status = "Pianificazione Android".into();
    event(
        job,
        notify,
        "Stratega · pianifica struttura, interfacce e risorse Android",
    )?;
    let gpt_assets = job.settings.gpt_art || !job.vector_files.is_empty();
    let assets = if gpt_assets {
        prompts::text(prompts::ANDROID_PLAN_GPT_ASSETS)
    } else {
        prompts::text(prompts::ANDROID_PLAN_OWN_ASSETS)
    };
    let prompt = prompts::fill(
        prompts::ANDROID_PLAN,
        &[("assets", &assets), ("prompt", &job.prompt)],
    );
    let mut error = String::new();
    let mut plan = None;
    for _ in 0..3 {
        let text = ask(
            job,
            Role::Strategist,
            client,
            context,
            stop,
            &format!("{prompt}{error}"),
        )?;
        match parse_object::<Project>(&text).and_then(|value| {
            value.validate()?;
            ensure!(
                !gpt_assets || value.files.iter().all(|file| file.path.ends_with(".java")),
                "Con risorse GPT già presenti i file pianificati dallo stratega devono essere Java"
            );
            Ok(value)
        }) {
            Ok(value) => {
                plan = Some(value);
                break;
            }
            Err(problem) => {
                error = format!(
                    "\nIl piano precedente era invalido: {}. Rimuovi dal piano i percorsi non supportati. Sposta testo, palette e layout nelle classi Java. Restituisci da 1 a 9 file e includi MainActivity.java. Restituisci l'oggetto JSON esatto.",
                    clip(&problem.to_string(), 200)
                );
                event(
                    job,
                    notify,
                    &format!("Stratega · piano Android da correggere: {problem}"),
                )?;
            }
        }
    }
    let mut plan = plan.context("Stratega non ha restituito un piano Android valido")?;
    plan.written = 0;
    plan.repairs = 0;
    plan.reviewed = false;
    plan.review_repairs = 0;
    plan.repair_wave = 0;
    plan.compiler_failures = CompilerFailures::default();
    plan.compiler_advised = false;
    plan.teacher_directive.clear();
    plan.teacher_clarification.clear();
    plan.teacher_repairs = 0;
    plan.teacher_approved = false;
    plan.visual_proof = None;
    job.plan = vec![Milestone {
        goal: format!("Creare, compilare e verificare {}", plan.label),
        criteria: vec![
            "APK firmato e avviabile".into(),
            "Incarico utente realizzato".into(),
        ],
    }];
    event(
        job,
        notify,
        &format!(
            "Piano Android · {} · {} file da generare",
            plan.label,
            plan.files.len()
        ),
    )?;
    job.android_project = Some(plan);
    save(job)?;
    Ok(())
}

/// Writes the Gradle scaffold and every planned file not yet generated, then integrates the GPT
/// artwork in an adopted project. Progress is saved after each file, so a pause resumes here.
fn generate_files(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    project: &mut Project,
) -> Result<()> {
    if !project.adopted {
        for (path, content) in project.scaffold() {
            let target = workspace_path(root, path)?;
            if !target.is_file() {
                write(job, root, stop, notify, path, content)?;
            }
        }
    }
    while project.written < project.files.len() {
        let file = &project.files[project.written];
        generate(job, root, client, context, stop, notify, project, file, "")?;
        project.written += 1;
        job.android_project = Some(project.clone());
        save(job)?;
    }
    if project.adopted && !project.integrated_art && job.settings.gpt_art {
        integrate_existing_art(job, root, client, context, stop, notify, project)?;
        job.android_project = Some(project.clone());
        save(job)?;
    }
    Ok(())
}

/// Lets the Executor repair the file the compiler blames, asking GPT once when two distinct
/// revisions keep failing on the same error.
#[allow(clippy::too_many_arguments)]
fn repair_build(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    project: &mut Project,
    output: &str,
) -> Result<()> {
    ensure!(
        project.repairs < REPAIR_LIMIT,
        "Esecutore ha esaurito i tentativi di compilazione Android"
    );
    let file = project
        .file_to_repair(output)
        .or_else(|| {
            project
                .files
                .iter()
                .find(|file| file.path.ends_with("/MainActivity.java"))
        })
        .context("Nessun file Android da correggere")?
        .clone();
    let source_path = workspace_path(root, &file.path)?;
    let before = fs::read_to_string(&source_path)?;
    let mut diagnostic = output.to_owned();
    if let Some((identity, excerpt)) = compiler_error(output, &file) {
        let count = project
            .compiler_failures
            .observe(&identity, java_revision(&before));
        job.android_project = Some(project.clone());
        save(job)?;
        if job.settings.review_gpt && count >= 2 && !project.compiler_advised {
            let evidence = format!(
                "Due revisioni distinte di {} applicate dall’esecutore e ricompilate. Il compilatore segnala ancora:\n{}",
                file.path, excerpt
            );
            let review = supervisor_turn(job, "errore", "android-error", &evidence, notify)?;
            diagnostic.push_str(&format!(
                "\nDirettiva GPT. Verifica con il sorgente e applica localmente: {}",
                review.feedback
            ));
        }
    } else {
        project.compiler_failures = CompilerFailures::default();
    }
    job.status = "Correzione Android".into();
    event(
        job,
        notify,
        &format!(
            "Esecutore · riparazione Android {} · {}",
            project.repairs + 1,
            file.path
        ),
    )?;
    generate(
        job,
        root,
        client,
        context,
        stop,
        notify,
        project,
        &file,
        &diagnostic,
    )?;
    if diagnostic != output {
        project.compiler_advised = true;
    }
    let after = fs::read_to_string(&source_path)?;
    if java_revision(&before) != java_revision(&after) {
        project.compiler_failures.pending = Some(java_revision(&after));
    }
    project.repairs += 1;
    job.android_project = Some(project.clone());
    save(job)?;
    Ok(())
}

fn ui_loop_issue(source: &str) -> Option<String> {
    if !source.contains("onTouchEvent(") || !source.contains("Canvas") {
        return None;
    }
    static POSITION_LOOP: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)\bwhile\s*\(\s*([a-zA-Z_]\w*)\s*(?:>|<)\s*0(?:\.0)?[fF]?\s*\)\s*\{")
            .unwrap()
    });
    for candidate in POSITION_LOOP.captures_iter(source) {
        let coordinate = candidate.get(1)?.as_str();
        let header = candidate.get(0)?;
        let variable_step = regex::Regex::new(&format!(
            r"\b{}\s*[+-]=\s*[a-zA-Z_]\w*",
            regex::escape(coordinate)
        ))
        .ok()?;
        if variable_step.is_match(&clip(&source[header.end()..], 380)) {
            return Some(format!(
                "Il ciclo di simulazione indicato da '{}' nella View dipende solo da una posizione aggiornata con un passo variabile. Un tocco laterale o rivolto verso il basso può impedirne la terminazione sul thread UI. Correggi soltanto questo difetto: limita sempre il numero di iterazioni di ogni tiro (per esempio usando for con massimo 1000 step), normalizza o rifiuta i tiri che non vanno verso l'area di gioco e mantieni i rimbalzi nelle due direzioni. Conserva il resto del comportamento.",
                header.as_str().trim()
            ));
        }
    }
    None
}

impl Project {
    fn device_package(&self) -> &str {
        self.application_id.as_deref().unwrap_or(&self.package)
    }

    fn can_request_clarification(&self, job: &Job, has_screenshot: bool) -> bool {
        let reserve_visual_review =
            job.settings.quality_gpt && has_screenshot && self.visual_proof.is_none();
        job.settings.max_reviews.saturating_sub(job.gpt_turns) > u32::from(reserve_visual_review)
    }

    fn can_review_image(&self, job: &Job) -> bool {
        job.settings.quality_gpt
            && self.teacher_repairs > 0
            && !self.teacher_directive.is_empty()
            && self.visual_proof.is_none()
            && (job.gpt_turns < job.settings.max_reviews
                || job
                    .supervisor_calls
                    .iter()
                    .any(|call| call.key == VISUAL_PROOF_KEY))
    }

    fn visual_correction_due(&self) -> bool {
        self.visual_proof.as_ref().is_some_and(|v| {
            matches!(v.review.decision, Decision::Correggi)
                && self.teacher_repairs <= v.repairs_before_verdict
                && v.objection.is_empty()
        })
    }

    fn needs_teacher_proof(&self) -> bool {
        !self.teacher_approved && self.teacher_repairs > 0 && !self.teacher_directive.is_empty()
    }

    fn device_blocker(&self, root: &Path) -> Result<Option<ReviewFinding>> {
        for file in self.files.iter().filter(|f| f.path.ends_with(".java")) {
            let source = fs::read_to_string(workspace_path(root, &file.path)?)?;
            if let Some(feedback) =
                surface_rendering_issue(&source).or_else(|| ui_loop_issue(&source))
            {
                return Ok(Some(ReviewFinding {
                    path: file.path.clone(),
                    feedback,
                    blocks_install: true,
                }));
            }
        }
        Ok(None)
    }

    fn ready_for_quality_after_resume(
        &self,
        quality_enabled: bool,
        earlier_repairs: usize,
    ) -> bool {
        quality_enabled
            && earlier_repairs >= REVIEW_REPAIR_LIMIT
            && self.teacher_directive.is_empty()
            && !self.teacher_approved
    }

    fn teacher_guidance(&self) -> String {
        let mut guidance = self.teacher_directive.clone();
        if !self.teacher_clarification.is_empty() {
            guidance.push_str("\nChiarimento successivo del supervisore: ");
            guidance.push_str(&self.teacher_clarification);
        }
        if let Some(proof) = &self.visual_proof {
            guidance.push_str("\nVerifica GPT sulla schermata dopo la modifica: ");
            guidance.push_str(&proof.review.feedback);
        }
        guidance
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.label.trim().is_empty()
                && self.label.chars().count() <= 70
                && !self.label.chars().any(char::is_control),
            "Nome dell'app non valido"
        );
        ensure!(
            self.package.len() <= 100
                && self.package.split('.').count() >= 2
                && self
                    .package
                    .split('.')
                    .all(|part| identifier(part) && part.as_bytes()[0].is_ascii_lowercase()),
            "Package Java non valido"
        );
        ensure!(
            !self.files.is_empty() && (self.adopted || self.files.len() <= 9),
            "Servono da 1 a 9 file Android"
        );
        ensure!(
            self.tap
                .is_none_or(|[x, y]| (1..1000).contains(&x) && (1..1000).contains(&y)),
            "Coordinate di prova Android non valide"
        );
        let prefix = format!("app/src/main/java/{}/", self.package.replace('.', "/"));
        let mut names = BTreeSet::new();
        for file in &self.files {
            let java = file
                .path
                .strip_prefix(&prefix)
                .and_then(|name| name.strip_suffix(".java"))
                .is_some_and(identifier);
            let drawable = [
                "app/src/main/res/drawable/",
                "app/src/main/res/drawable-nodpi/",
            ]
            .into_iter()
            .any(|prefix| {
                file.path
                    .strip_prefix(prefix)
                    .and_then(|name| name.strip_suffix(".xml"))
                    .is_some_and(|name| {
                        identifier(name) && name.bytes().all(|b| !b.is_ascii_uppercase())
                    })
            });
            ensure!(
                java || drawable,
                "Percorso Android non valido: {}",
                file.path
            );
            ensure!(
                !file.purpose.trim().is_empty()
                    && file.purpose.len() <= 1800
                    && names.insert(file.path.to_ascii_lowercase()),
                "Descrizione o percorso duplicato non valido: {}",
                file.path
            );
        }
        ensure!(
            self.files
                .iter()
                .any(|file| file.path == format!("{prefix}MainActivity.java")),
            "Pianifica MainActivity.java"
        );
        Ok(())
    }

    fn scaffold(&self) -> [(&'static str, String); 3] {
        let label = self
            .label
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;");
        let orientation = if self.portrait {
            " android:screenOrientation=\"portrait\""
        } else {
            ""
        };
        let theme = if self.fullscreen {
            "@android:style/Theme.Material.NoActionBar.Fullscreen"
        } else {
            "@android:style/Theme.Material.NoActionBar"
        };
        [
            ("settings.gradle", "pluginManagement { repositories { google(); mavenCentral(); gradlePluginPortal() } }\ndependencyResolutionManagement { repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS); repositories { google(); mavenCentral() } }\nrootProject.name = 'AppAndroid'\ninclude ':app'\n".into()),
            ("app/build.gradle", format!("plugins {{ id 'com.android.application' version '8.12.3' }}\nandroid {{\n  namespace '{}'\n  compileSdk 35\n  defaultConfig {{ applicationId '{}'; minSdk 23; targetSdk 35; versionCode 1; versionName '1.0' }}\n  compileOptions {{ sourceCompatibility JavaVersion.VERSION_1_8; targetCompatibility JavaVersion.VERSION_1_8 }}\n}}\n", self.package, self.package)),
            ("app/src/main/AndroidManifest.xml", format!("<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n<application android:label=\"{label}\" android:theme=\"{theme}\" android:allowBackup=\"false\">\n<activity android:name=\".MainActivity\" android:exported=\"true\"{orientation}>\n<intent-filter><action android:name=\"android.intent.action.MAIN\"/><category android:name=\"android.intent.category.LAUNCHER\"/></intent-filter>\n</activity>\n</application>\n</manifest>\n")),
        ]
    }

    fn file_to_repair(&self, output: &str) -> Option<&ProjectFile> {
        let output = output.replace('\\', "/").to_ascii_lowercase();
        self.files
            .iter()
            .find(|file| output.contains(&file.path.to_ascii_lowercase()))
    }
}

fn surface_rendering_issue(source: &str) -> Option<String> {
    let compact: String = source.chars().filter(|c| !c.is_whitespace()).collect();
    (compact.contains("extendsSurfaceView")
        && compact.contains("voidonDraw(")
        && !compact.contains("setWillNotDraw(false)")
        && !compact.contains(".unlockCanvasAndPost("))
    .then(|| "Il sorgente disegna da onDraw di una SurfaceView senza riabilitare il disegno della View o presentare un frame tramite SurfaceHolder. Verifica il percorso di rendering. Per Canvas disegnato dal thread UI usa una normale View, dimensiona il motore in onSizeChanged e conserva il ciclo di frame, l'input e il ciclo di vita. Ricompila e verifica una schermata con contenuto visibile.".into())
}

fn identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn ask(
    job: &mut Job,
    role: Role,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    prompt: &str,
) -> Result<String> {
    ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
    let brief = [
        dialogue::planning_brief(job),
        art::brief(job),
        vectors::brief(job),
        research::brief(job).to_owned(),
    ]
    .into_iter()
    .filter(|text| !text.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let prompt = if brief.is_empty() {
        std::borrow::Cow::Borrowed(prompt)
    } else {
        std::borrow::Cow::Owned(format!("{brief}\n\n{prompt}"))
    };
    let text = roles::reply(
        job,
        role,
        client,
        context,
        &[
            json!({"role":"system","content":"You are DueAgenti's Android specialist. The application handles filesystem operations. Follow the requested response format and return the requested artifact or decision directly. Preserve the requested language for user-visible text."}),
            json!({"role":"user","content":prompt}),
        ],
    )?;
    save(job)?;
    ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
    Ok(text)
}

fn write(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    path: &str,
    content: String,
) -> Result<()> {
    let message = execute(
        job,
        root,
        Action::Write {
            path: path.to_owned(),
            content,
        },
        stop,
    )?;
    event(job, notify, &message)
}

fn check(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    operation: AndroidOperation,
) -> Result<(bool, String)> {
    ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
    let label = match operation {
        AndroidOperation::Info => "info",
        AndroidOperation::Wrapper => "wrapper",
        AndroidOperation::Build => "build",
        AndroidOperation::Verify => "verify",
    };
    event(job, notify, &format!("Android · {label}"))?;
    let (ok, output) = android_tool(root, operation, APK, stop)?;
    let status = if ok { "OK" } else { "ERRORE" };
    let proof = format!("{status} ANDROID {label}\n{}", clip(&output, 3500));
    job.checks.push(redact(&proof));
    save(job)?;
    event(job, notify, &proof)?;
    Ok((ok, output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_an_existing_gradle_java_project_and_keeps_both_android_ids() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let java = root.join("app/src/main/java/it/example/game");
        fs::create_dir_all(&java).unwrap();
        fs::write(root.join("settings.gradle.kts"), "include(\":app\")").unwrap();
        fs::write(
            root.join("app/build.gradle.kts"),
            "android { namespace = \"it.example.game\"\n defaultConfig { applicationId = \"it.example.release\" } }",
        ).unwrap();
        fs::write(root.join("app/src/main/AndroidManifest.xml"),
            r#"<manifest><application><activity android:name=".MainActivity"><intent-filter><action android:name="android.intent.action.MAIN"/><category android:name="android.intent.category.LAUNCHER"/></intent-filter></activity></application></manifest>"#).unwrap();
        fs::write(
            java.join("MainActivity.java"),
            "package it.example.game; class MainActivity {}",
        )
        .unwrap();
        let project = existing(root).unwrap().unwrap();
        assert!(project.adopted);
        assert_eq!(project.package, "it.example.game");
        assert_eq!(project.device_package(), "it.example.release");
        assert_eq!(project.written, project.files.len());
        assert!(!references_all_art(
            "R.drawable.da_raster_cloud_old",
            &["R.drawable.da_raster_cloud".into()]
        ));
    }

    #[test]
    fn private_job_baseline_is_validated_atomic_and_first_capture_wins() {
        let db = Connection::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.png");
        let after = dir.path().join("after.png");
        image::GrayImage::from_pixel(30, 60, image::Luma([180]))
            .save(&first)
            .unwrap();
        image::GrayImage::from_pixel(30, 60, image::Luma([40]))
            .save(&after)
            .unwrap();
        assert!(load_baseline(&db, "old-job").unwrap().is_none());
        store_baseline(&db, "a", &first).unwrap();
        store_baseline(&db, "a", &after).unwrap();
        let (original, shown_before) = load_baseline(&db, "a").unwrap().unwrap();
        assert_eq!(
            fs::read(original.path()).unwrap(),
            fs::read(&first).unwrap()
        );
        assert!(load_baseline(&db, "b").unwrap().is_none());
        let shown_after = chatgpt::snapshot_thumbnail(&fs::read(&after).unwrap())
            .unwrap()
            .into_luma8();
        assert!(
            broad_luma(&shown_before, &shown_after)
                .unwrap()
                .contains("centrale 180–180 → 40–40")
        );
        assert!(broad_luma(&shown_before, &image::GrayImage::new(3, 3)).is_none());
        fs::write(&after, b"damaged").unwrap();
        assert!(store_baseline(&db, "bad", &after).is_err());
        assert!(load_baseline(&db, "bad").unwrap().is_none());
        db.execute(
            "UPDATE android_visual_baselines SET sha256=x'00' WHERE job='a'",
            [],
        )
        .unwrap();
        assert!(load_baseline(&db, "a").is_err());
    }

    #[test]
    fn visual_experiment_recovers_a_changed_file_without_executing_the_write_twice() {
        let mut experiment: VisualExperiment=serde_json::from_value(json!({"proposal":{
            "decision":"correggi","path":"Ui.java","first_line":3,"observation":"Un solo intervento verificabile"}
        })).unwrap();
        assert!(experiment.should_write(14).unwrap());
        let mut resumed: VisualExperiment =
            serde_json::from_str(&serde_json::to_string(&experiment).unwrap()).unwrap();
        assert!(resumed.should_write(14).is_err());
        assert!(!resumed.should_write(19).unwrap());
    }

    #[test]
    fn existing_drawable_can_gain_detail_while_retaining_layers_and_gradient() {
        let recipe = VectorRecipe {
            top: "#010203".into(),
            bottom: "#123456".into(),
            paths: (0..12)
                .map(|i| VectorPath {
                    color: "#abcdef".into(),
                    d: format!("M{i} 0 L1 2 Z"),
                })
                .collect(),
        };
        let xml = recipe.render().unwrap();
        let current = VectorRecipe::from_rendered(&xml).unwrap();
        let changes = json!({"replace":{"6":[{"color":"#334455","d":"M2 1 L4 3 H7 V8 Q4 1 0 2 L2 3 L4 5 Z"}]},
            "append":[{"color":"#33aaff","d":"M5 6 H7 V8 Z"}]});
        let refined = current
            .refine(serde_json::from_value(changes).unwrap())
            .unwrap();
        let result = VectorRecipe::from_rendered(&refined).unwrap();
        assert_eq!(result.top, recipe.top);
        assert_eq!(result.paths.len(), 13);
        for i in (0..12).filter(|&i| i != 6) {
            assert_eq!(result.paths[i].d, recipe.paths[i].d);
        }
        assert!(result.paths[6].d.contains("Q4"));
        assert!(
            current
                .refine(serde_json::from_value(json!({})).unwrap())
                .is_err()
        );
        assert!(
            current
                .refine(serde_json::from_value(json!({"replace":{"20":[]}})).unwrap())
                .is_err()
        );
        assert!(
            VectorRecipe::from_rendered(&xml.replace("</vector>", "<group/></vector>")).is_err()
        );
    }

    #[test]
    fn visual_proof_uses_one_spare_turn_after_a_repair_and_survives_resume() {
        let mut project: Project = serde_json::from_value(json!({
            "label":"Prova","package":"it.example.app","files":[],
            "teacher_directive":"Rendi leggibile il pannello.","teacher_approved":true
        }))
        .unwrap();
        let mut job = Job::new("Prova".into(), serde_json::from_value(json!({
            "workspace":".","base":"","qwen":"locale","gpt":"gpt","effort":"low","max_reviews":2,
            "quality_gpt":true,"allow_web":false,"allow_process":false
        })).unwrap());
        job.gpt_turns = 1;
        assert!(!project.can_review_image(&job));
        project.teacher_repairs = 1;
        assert!(project.can_review_image(&job));
        job.settings.quality_gpt = false;
        assert!(!project.can_review_image(&job));
        job.settings.quality_gpt = true;
        job.gpt_turns = 2;
        assert!(!project.can_review_image(&job));
        job.supervisor_calls.push(serde_json::from_value(json!({
            "key":VISUAL_PROOF_KEY,"mode":"qualità","tokens":44,"input_tokens":30,"output_tokens":14,
            "reply":{"decision":"correggi","feedback":"Ripristina la leggibilità del contenuto."}
        })).unwrap());
        assert!(project.can_review_image(&job)); // Allows only the existing receipt to be replayed.
        project.visual_proof = Some(VisualProof {
            review: Review {
                decision: Decision::Correggi,
                feedback: "Ripristina la leggibilità del contenuto.".into(),
            },
            repairs_before_verdict: 1,
            objection: String::new(),
            experiment: None,
        });
        let mut resumed: Project =
            serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
        assert!(!resumed.can_review_image(&job));
        assert!(resumed.visual_correction_due());
        assert!(
            resumed
                .teacher_guidance()
                .contains(&project.teacher_directive)
        );
        assert!(resumed.teacher_guidance().contains("Ripristina"));
        resumed.teacher_repairs += 1;
        assert!(!resumed.visual_correction_due());
    }

    #[test]
    fn visual_objection_must_quote_the_actual_source_at_the_cited_location() {
        let root = tempfile::tempdir().unwrap();
        let project: Project = serde_json::from_value(json!({
            "label":"Prova","package":"it.example.app","files":[{"path":"Ui.java","purpose":"UI"}]
        }))
        .unwrap();
        fs::write(
            root.path().join("Ui.java"),
            "class Ui {\n    int visibleColor = 0xFFFFFF;\n}\n",
        )
        .unwrap();
        let mut student:LocalAssessment=serde_json::from_value(json!({"decision":"approva",
            "observation":"Colore della modalità selezionata","path":"Ui.java","first_line":2,
            "objection":"La direttiva attribuisce il colore a un'altra modalità.","quote":"int visibleColor = 0xFFFFFF;"
        })).unwrap();
        assert!(supported_objection(root.path(), &project, &student).unwrap());
        student.quote = "int visibleColor = 0x000000;".into();
        assert!(!supported_objection(root.path(), &project, &student).unwrap());
        student.quote = "int visibleColor = 0xFFFFFF;".into();
        student.first_line = 3;
        assert!(!supported_objection(root.path(), &project, &student).unwrap());
    }

    #[test]
    fn post_repair_device_check_precedes_general_review_even_when_resuming() {
        let mut project: Project = serde_json::from_value(json!({
            "label":"Prova", "package":"it.example.app", "files":[],
            "review_repairs":10, "teacher_repairs":1, "teacher_directive":"Separa HUD e area di gioco."
        })).unwrap();
        assert!(!project.reviewed);
        assert!(project.needs_teacher_proof());
        project.teacher_approved = true;
        assert!(!project.needs_teacher_proof());
        assert!(!project.reviewed);
        project.teacher_approved = false;
        project.teacher_repairs = 0;
        assert!(!project.needs_teacher_proof());
    }

    #[test]
    fn device_blocker_also_scans_sources_outside_any_model_context_budget() {
        let root = tempfile::tempdir().unwrap();
        let project: Project = serde_json::from_value(json!({
            "label":"Prova","package":"it.example.app","files":[
                {"path":"Large.java","purpose":"Main UI"},
                {"path":"Later.java","purpose":"Gestures"}
            ]
        }))
        .unwrap();
        fs::write(root.path().join("Large.java"), " ".repeat(45000)).unwrap();
        let later = root.path().join("Later.java");
        fs::write(
            &later,
            "class V { Canvas c; void onTouchEvent() { while(y>0) { y+=velocity; } } }",
        )
        .unwrap();
        let issue = project.device_blocker(root.path()).unwrap().unwrap();
        assert_eq!(issue.path, "Later.java");
        assert!(issue.blocks_install);
        fs::write(&later, "class V {}").unwrap();
        assert!(project.device_blocker(root.path()).unwrap().is_none());
    }

    #[test]
    fn flags_surface_drawing_without_a_frame_path() {
        let source = "class Scene extends SurfaceView { protected void onDraw(Canvas c) {} }";
        assert!(surface_rendering_issue(source).is_some());
        assert!(surface_rendering_issue(&source.replace("SurfaceView", "View")).is_none());
        assert!(
            surface_rendering_issue(&source.replace("{}", "{setWillNotDraw(false);}")).is_none()
        );
        assert!(
            surface_rendering_issue(&source.replace("{}", "{ holder.unlockCanvasAndPost(c); }"))
                .is_none()
        );
    }

    #[test]
    fn resumed_quality_checkpoint_preserves_the_directive_and_clarification() {
        let mut project: Project = serde_json::from_value(json!({
            "label":"Prova", "package":"it.example.app", "files":[],
            "teacher_directive":"Rendi leggibile il punteggio e conserva il fondale."
        }))
        .unwrap();
        assert_eq!(project.teacher_guidance(), project.teacher_directive);
        project.teacher_clarification = "Misura la leggibilità sul primo livello.".into();
        let resumed: Project =
            serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
        let guidance = resumed.teacher_guidance();
        assert!(guidance.starts_with(&project.teacher_directive));
        assert!(guidance.ends_with(&project.teacher_clarification));
    }

    #[test]
    fn resumed_job_can_show_previous_repairs_to_the_supervisor_before_repeating_them() {
        let mut project: Project = serde_json::from_value(json!({
            "label":"Prova", "package":"it.example.app", "files":[]
        }))
        .unwrap();
        assert!(!project.ready_for_quality_after_resume(false, REVIEW_REPAIR_LIMIT));
        assert!(!project.ready_for_quality_after_resume(true, 0));
        assert!(project.ready_for_quality_after_resume(true, REVIEW_REPAIR_LIMIT));
        project.teacher_directive = "Separa il punteggio dall’area di gioco.".into();
        assert!(!project.ready_for_quality_after_resume(true, REVIEW_REPAIR_LIMIT));
        project.teacher_directive.clear();
        project.teacher_approved = true;
        assert!(!project.ready_for_quality_after_resume(true, REVIEW_REPAIR_LIMIT));
    }

    #[test]
    fn capture_requires_the_planned_package_to_own_the_focused_window() {
        let app = "    mCurrentFocus=Window{abc u0 it.example.app/.MainActivity}";
        assert!(focused_package(app, "it.example.app"));
        assert!(!focused_package(app, "it.example"));
        let overlay = "mCurrentFocus=Window{ef0 u0 NotificationShade}";
        assert!(!focused_package(
            &format!("mResumedActivity: it.example.app/.MainActivity\n{overlay}"),
            "it.example.app"
        ));
        assert!(!focused_package(
            &format!("{app}\n{overlay}"),
            "it.example.app"
        ));
    }

    #[test]
    fn android_debugging_counts_only_applied_distinct_failed_builds_of_same_issue() {
        assert_eq!(
            java_revision("int i = 1;"),
            java_revision("/* modificato */ int i = 1; // ok")
        );
        assert_ne!(
            java_revision(r#"return "a b";"#),
            java_revision(r#"return "ab";"#)
        );
        let mut failures = CompilerFailures::default();
        assert_eq!(failures.observe("A", 1), 0);
        assert_eq!(failures.observe("A", 2), 0); // Untracked write.
        failures.pending = Some(2);
        assert_eq!(failures.observe("A", 2), 1);
        failures.pending = Some(2);
        assert_eq!(failures.observe("A", 2), 1);
        failures.pending = Some(1);
        assert_eq!(failures.observe("A", 1), 1);
        failures.pending = Some(3);
        assert_eq!(failures.observe("A", 3), 2);
        failures.pending = Some(4);
        assert_eq!(failures.observe("B", 4), 0);
    }

    #[test]
    fn javac_error_packet_follows_symbol_and_file_instead_of_shifted_lines() {
        let file = ProjectFile {
            path: "app/src/main/java/X.java".into(),
            purpose: "UI".into(),
        };
        let error = r"C:\project\app\src\main\java\X.java:20: error: cannot find symbol
                missing();
                ^
                symbol: method missing()";
        let (key, excerpt) = compiler_error(error, &file).unwrap();
        assert!(excerpt.contains("X.java:20") && excerpt.contains("missing()"));
        assert_eq!(
            compiler_error(&error.replace(":20:", ":24:"), &file)
                .unwrap()
                .0,
            key
        );
        assert_ne!(
            compiler_error(&error.replace("missing", "other"), &file)
                .unwrap()
                .0,
            key
        );
    }

    #[test]
    fn keeps_complete_drawable_shapes_when_a_reply_is_truncated() {
        let text = r##"{"top":"#111122","bottom":"#222233","paths":[{"color":"#334455","d":"M 0 0 L 1 1 Z"},{"color":"#556677","d":"M 0 1 L 2 2 Z"},{"color":"#8899aa","d":"M 1 1 L 3 5 Z"},{"color":"#fff"##;
        let recipe = VectorRecipe::from_reply(text).unwrap();
        assert_eq!(recipe.paths.len(), 3);
        assert!(recipe.render().unwrap().ends_with("</vector>\n"));
    }

    #[test]
    fn applies_only_unambiguous_source_edits() {
        let edits = || SourceEdits {
            edits: vec![SourceEdit {
                before: "float a = b;".into(),
                after: "float a = (float) b;".into(),
            }],
        };
        assert_eq!(
            edits().apply("float a = b;\n").unwrap(),
            "float a = (float) b;\n"
        );
        assert!(edits().apply("float a = b;\nfloat a = b;\n").is_err());
    }

    #[test]
    fn detects_an_unbounded_position_loop_in_touch_code() {
        let code = "class GameView { Canvas canvas; void onTouchEvent() { while (y > 0) { y += velocity; } } }";
        assert!(ui_loop_issue(code).is_some());
        assert!(
            ui_loop_issue(&code.replace(
                "while (y > 0)",
                "for (int step=0; step<1000 && y>0; step++)"
            ))
            .is_none()
        );
    }

    #[test]
    fn extracts_complete_sources_from_local_model_responses() {
        let path = "app/src/main/java/it/example/app/MainActivity.java";
        let java = "package it.example.app;\nclass MainActivity {}";
        let action = json!({"action":"write","path":path,"content":java});
        assert_eq!(
            java_reply(&action.to_string(), path, "it.example.app").as_deref(),
            Some(java)
        );
        assert!(
            java_reply(
                "package it.example.app; class Wrong {}",
                path,
                "it.example.app"
            )
            .is_none()
        );
        let prefix = "package it.example.app;\nclass MainActivity {\n    void run() {\n        String value = \"}\";";
        let suffix = "```java\n        String value = \"}\";\n    }\n}\n```";
        assert!(java_reply(prefix, path, "it.example.app").is_none());
        let joined = join_java(prefix, suffix);
        assert_eq!(joined.matches("String value").count(), 1);
        assert!(java_reply(&joined, path, "it.example.app").is_some());
    }
}
