//! Ordinary jobs: preparation, planning, execution by the Executor and verification of each
//! milestone. Experiments, exact files and Android projects branch off to their own modules.

use super::*;

/// Result of one execution pass over the current milestone.
#[derive(PartialEq, Eq)]
enum Flow {
    /// Continue with the next iteration of the milestone loop.
    Next,
    /// Stop the workflow: a process with an uncertain outcome must be inspected first.
    Exit,
}

/// Handles shared by the phases of one workflow run.
struct Phase<'a, N: Fn(&Job, &str)> {
    root: &'a Path,
    client: &'a reqwest::blocking::Client,
    context: &'a mut provider::LocalContext,
    stop: &'a AtomicBool,
    notify: &'a N,
}

impl<N: Fn(&Job, &str)> Phase<'_, N> {
    fn paused(&self) -> Result<()> {
        ensure!(!self.stop.load(Ordering::Relaxed), "Pausa richiesta");
        Ok(())
    }
}

pub(super) fn run(job: &mut Job, stop: &AtomicBool, notify: &impl Fn(&Job, &str)) -> Result<()> {
    let root = preflight(job, notify)?;
    let label = if job.status.label() == "Pronto" {
        "Inizio dell'incarico"
    } else {
        "Ripresa dell'incarico"
    };
    checkpoints::record(job, &root, label, job.checkpoints.is_empty(), notify)?;
    if job.experiment.is_some() {
        return studies::run(job, &root, stop, notify);
    }
    if job.settings.mode.collaborates() {
        return collaboration::run(job, &root, stop, notify);
    }
    if acceptance::run(job, &root, stop, notify)? {
        return Ok(());
    }
    if roles::upgrade_executor(job)? {
        event(
            job,
            notify,
            "Coordinatore · flusso con strumenti affidato a Sol; Luna resta disponibile per generazione mirata",
        )?;
    }
    let client = provider::client()?;
    if job.work_verified {
        if job.evidence.completed.as_ref() == Some(&evidence::delivery_revision(job, &root)?) {
            return roles::finish(job, stop, notify);
        }
        job.work_verified = false;
        job.current = 0;
        job.review_ready = true;
    }
    let mut context = roles::context_for(&job.settings, Role::Executor)?;
    for (role, model) in job.team() {
        event(job, notify, &format!("{role} · {model}"))?;
    }
    let mut phase = Phase {
        root: &root,
        client: &client,
        context: &mut context,
        stop,
        notify,
    };
    if prepare(job, &mut phase)? {
        return android_project::run(job, &root, &client, phase.context, stop, notify);
    }
    adopt_coordinated_plan(job, notify)?;
    let mut android_evidence_requested = android_evidence_pending(job)?;
    plan_with_strategist(job, &mut phase)?;
    while job.current < job.plan.len() {
        phase.paused()?;
        let point = job.plan[job.current].clone();
        if !job.review_ready {
            evidence::collect(job, &root, stop, notify)?;
            evidence::candidate(job, &root, &point, notify)?;
        }
        if job.rust_retry_after_gpt {
            resume_rust_after_directive(job, &mut phase)?;
        }
        if job.review_ready {
            review_checkpoint(job, &mut phase, &point, &mut android_evidence_requested)?;
            continue;
        }
        if execute_milestone(job, &mut phase, &point, &mut android_evidence_requested)?
            == Flow::Exit
        {
            return Ok(());
        }
    }
    for artifact in &job.artifacts {
        ensure!(
            workspace_path(&root, artifact)?.is_file(),
            "Artefatto mancante: {artifact}"
        );
    }
    roles::finish(job, stop, notify)
}

/// Rejects jobs that cannot run and returns the canonical workspace.
fn preflight(job: &mut Job, notify: &impl Fn(&Job, &str)) -> Result<PathBuf> {
    ensure!(
        !job.planning_only,
        "Un'analisi di squadra non può essere eseguita come incarico"
    );
    team::check_scope(job)?;
    ensure!(
        job.status != Status::Completed,
        "L’incarico è già completato"
    );
    dialogue::recover_legacy_connect_timeout(job, notify)?;
    ensure!(!job.prompt.trim().is_empty(), "Inserisci un incarico");
    ensure!(
        job.active_process.is_none(),
        "L’ultimo processo ha un esito incerto: {:?}. Ispeziona i risultati e avvia un nuovo incarico per proseguire",
        job.active_process
    );
    let root = job.settings.workspace.canonicalize()?;
    ensure!(root.is_dir(), "Scegli una cartella");
    save(job)?;
    Ok(root)
}

/// Chooses the route, then lets coordinator, strategist, researcher and designers prepare the
/// job. Returns whether the job continues on the Android path.
fn prepare(job: &mut Job, phase: &mut Phase<'_, impl Fn(&Job, &str)>) -> Result<bool> {
    let (root, stop, notify) = (phase.root, phase.stop, phase.notify);
    let adopting = job.settings.allow_process
        && job.vector_android != Some(false)
        && android_project::existing(root)?.is_some();
    let android = if adopting || job.android_project.is_some() {
        true
    } else {
        art::routing(job)
            .or(job.vector_android)
            .map_or_else(|| android_project::applies(job, root), Ok)?
    };
    coordination::prepare(job, phase.client, phase.context, android, stop, notify)?;
    phase.paused()?;
    roles::strategy(job, phase.client, phase.context)?;
    if job.coordination.is_none() {
        art::select_raster(job);
    }
    research::run(job, root, stop, notify)?;
    if adopting && job.settings.gpt_art {
        art::adopt_android(job, root, stop, notify)?;
    }
    art::prepare(job, root, android, stop, notify)?;
    vectors::prepare(job, root, android, stop, notify)?;
    if job.plan.is_empty()
        && job.android_project.is_none()
        && job.settings.plan_gpt
        && !job.settings.gpt_art
        && job.vector_files.is_empty()
    {
        phase.paused()?;
        dialogue::plan_before_execution(job, android, notify)?;
        phase.paused()?;
    }
    Ok(android)
}

/// The built-in samples are small enough for a single milestone. Any other job has as many as the
/// work needs: the Mac executes them without a limit, the GPT agents verify them.
fn single_milestone(job: &Job) -> bool {
    [EXAMPLE, RESEARCH, ANDROID, ESCALATION_SMOKE, COMPILE_SMOKE].contains(&job.prompt.as_str())
}

/// Uses the milestones the coordinator already agreed with the specialists.
fn adopt_coordinated_plan(job: &mut Job, notify: &impl Fn(&Job, &str)) -> Result<()> {
    if job.plan.is_empty()
        && let Some(plan) = coordination::milestones(job)
    {
        job.plan = plan;
        save(job)?;
        event(
            job,
            notify,
            "Coordinatore · criteri consegnati all’esecutore",
        )?;
    }
    Ok(())
}

/// Whether the reviewer last asked for more evidence on the Android sample.
fn android_evidence_pending(job: &Job) -> Result<bool> {
    Ok(job.prompt == ANDROID
        && !job.review_ready
        && history(&job.id)?
            .iter()
            .rev()
            .find_map(|line| {
                line.strip_prefix("GPT · ")
                    .and_then(|json| parse::<Review>(json).ok())
            })
            .is_some_and(|review| matches!(review.decision, Decision::ServonoProve)))
}

/// Without coordinated milestones, the Strategist plans verifiable ones.
fn plan_with_strategist(job: &mut Job, phase: &mut Phase<'_, impl Fn(&Job, &str)>) -> Result<()> {
    if !job.plan.is_empty() {
        return Ok(());
    }
    let notify = phase.notify;
    let single = single_milestone(job);
    job.status = "Pianificazione".into();
    event(job, notify, "Stratega prepara il piano")?;
    let count = if single {
        "Use a single milestone."
    } else {
        "Use the milestones the work needs, as few as possible."
    };
    let prompt = format!(
        "Plan verifiable milestones in the language of the assignment. Keep writing, building, testing and delivering one artifact in one milestone. {count} Return only a JSON array with goal (string) and criteria (array of observable checks).\nAssignment: {}\n{}",
        job.prompt,
        [
            dialogue::planning_brief(job),
            art::brief(job),
            vectors::brief(job)
        ]
        .join("\n")
    );
    let answer = roles::reply(
        job,
        Role::Strategist,
        phase.client,
        phase.context,
        &[json!({"role":"user","content":prompt})],
    )?;
    let plan: Vec<Milestone> =
        parse(&answer).context("Stratega ha restituito un piano non valido")?;
    ensure!(
        !plan.is_empty()
            && (!single || plan.len() == 1)
            && plan
                .iter()
                .all(|p| !p.goal.trim().is_empty() && !p.criteria.is_empty()),
        "Piano incompleto"
    );
    job.plan = plan;
    save(job)?;
    event(
        job,
        notify,
        &format!(
            "Piano pronto · {}",
            job.plan
                .iter()
                .map(|p| p.goal.as_str())
                .collect::<Vec<_>>()
                .join(" → ")
        ),
    )
}

/// Applies a GPT directive to the Rust build that was blocked before the directive.
fn resume_rust_after_directive(
    job: &mut Job,
    phase: &mut Phase<'_, impl Fn(&Job, &str)>,
) -> Result<()> {
    let (program, args) = job
        .rust_command
        .clone()
        .context("Comando Rust da riprendere assente")?;
    let diagnostic = job.rust_diagnostic.clone();
    job.status = "Esecuzione".into();
    event(
        job,
        phase.notify,
        "Esecutore · riparazione Rust con la direttiva GPT",
    )?;
    retry_rust(
        job,
        phase.root,
        phase.client,
        phase.context,
        phase.stop,
        phase.notify,
        &program,
        &args,
        diagnostic,
    )?;
    job.rust_retry_after_gpt = false;
    save(job)
}

/// Verifies a ready checkpoint: automatic checks first, then the Verifier, and once local work is
/// exhausted one GPT directive for the Executor.
fn review_checkpoint(
    job: &mut Job,
    phase: &mut Phase<'_, impl Fn(&Job, &str)>,
    point: &Milestone,
    android_evidence_requested: &mut bool,
) -> Result<()> {
    let (root, notify) = (phase.root, phase.notify);
    if job.settings.roles.is_some()
        && job.local_block.is_none()
        && let Err(error) = evidence::validate(job, root)
    {
        job.feedback = error.to_string();
        job.review_ready = false;
        job.step = 0;
        job.checks.retain(|c| {
            c.starts_with("OK FONTE") || c.starts_with("OK WEB") || c.starts_with("OK RICERCA")
        });
        event(
            job,
            notify,
            &format!("Verifica automatica · {}", job.feedback),
        )?;
        return save(job);
    }
    if job.local_reviews < 3 && job.local_block.is_none() {
        return verify_locally(job, phase, point);
    }
    require_local_repairs(job)?;
    ensure!(
        job.settings.review_gpt,
        "Tentativi locali esauriti. GPT è disattivato."
    );
    limit_directives(job, point)?;
    gpt_directive(job, root, android_evidence_requested, notify)
}

/// GPT directives on one milestone before the job stops for the user. In the second suite run
/// the Verifier repeated the same objection after every directive, until the GPT budget ran out.
const DIRECTIVE_LIMIT: u32 = 1;

/// Stops instead of asking GPT again when a directive did not get the milestone approved. Resuming
/// lets the Executor continue from the last objection, with new checks and one more directive.
fn limit_directives(job: &mut Job, point: &Milestone) -> Result<()> {
    if job.point_directives < DIRECTIVE_LIMIT {
        return Ok(());
    }
    job.point_directives = 0;
    job.review_ready = false;
    job.local_block = None;
    job.local_reviews = 0;
    job.step = 0;
    bail!(
        "Il punto «{}» resta bloccato anche dopo una direttiva GPT: {}. L'incarico si ferma per non consumare altri token. Riprendi fa ripartire l'Esecutore da qui e consente un'altra direttiva GPT.",
        clip(&point.goal, 120),
        clip(job.feedback.trim_end_matches(['.', ' ']), 300)
    )
}

/// Characters of the diff since the start given to the Verifier.
const CHANGES_BUDGET: usize = 8000;

/// The Verifier judges the checkpoint against the original criteria and current files.
fn verify_locally(
    job: &mut Job,
    phase: &mut Phase<'_, impl Fn(&Job, &str)>,
    point: &Milestone,
) -> Result<()> {
    let (root, notify) = (phase.root, phase.notify);
    job.status = "Verifica delle prove".into();
    for artifact in &job.artifacts {
        ensure!(
            workspace_path(root, artifact)?.is_file(),
            "Artefatto spostato: {artifact}"
        );
    }
    let current_files = current_text_evidence(root, &job.artifacts)?;
    // These are the same entries App::update renders as clickable artifact links.
    let links = serde_json::to_string(&job.artifacts)?;
    // The excerpts above can be truncated: the diff shows that nothing else changed.
    let changes = checkpoints::diff_since_start(job, root, CHANGES_BUDGET)
        .map(|diff| {
            format!(
                "\nChanges since the start of the job, as a diff against the first restore point. It includes files created by the agents and leaves out Cargo.lock, which cargo regenerates at every build, and build folders:\n{}",
                redact(&diff)
            )
        })
        .unwrap_or_default();
    let prompt = prompts::fill(
        prompts::FINAL_REVIEW,
        &[
            ("links", &links),
            ("guidance", &job.settings.supervisor_guidance),
            ("evidence", &job.latest_evidence),
            ("current_files", &current_files),
            ("changes", &changes),
        ],
    );
    let answer = evidence::verdict(
        job,
        root,
        point,
        &prompt,
        phase.client,
        phase.context,
        notify,
    )?;
    job.local_reviews += 1;
    let verdict = answer
        .trim()
        .trim_matches(|c: char| c == '.' || c == '*' || c == '`');
    let accepted = verdict.eq_ignore_ascii_case("APPROVA");
    let rejected = verdict.to_ascii_uppercase().starts_with("CORREGGI");
    if !accepted && !rejected {
        job.local_reviews -= 1;
        job.invalid_verdicts += 1;
        event(
            job,
            notify,
            "Verificatore · formato della verifica non valido, riprovo",
        )?;
        save(job)?;
        if job.invalid_verdicts >= 3 {
            job.invalid_verdicts = 0;
            bail!(
                "Verificatore ha restituito tre verifiche locali non interpretabili. Riprendi per ripetere la verifica."
            );
        }
        return Ok(());
    }
    job.invalid_verdicts = 0;
    event(
        job,
        notify,
        &format!(
            "Verificatore · verifica {} · {}",
            job.local_reviews,
            clip(verdict, 650)
        ),
    )?;
    if accepted {
        if quality_review_requests_changes(job, root, point, notify)? {
            return Ok(());
        }
        advance_milestone(job, root, point);
        let text = format!(
            "{}\n\nPunto {} di {} verificato.\n\n### Criteri soddisfatti\n\n{}\n### Giudizio del Verificatore\n\n{}",
            point.goal,
            job.current,
            job.plan.len(),
            point
                .criteria
                .iter()
                .map(|item| format!("- {item}\n"))
                .collect::<String>(),
            clip(verdict, 3_000)
        );
        gitea::diary::note(job, notify, "Punto verificato", &text)?;
        // The last milestone is followed by the delivery checkpoint.
        if job.current < job.plan.len() {
            let label = format!(
                "Punto verificato {}/{} · {}",
                job.current,
                job.plan.len(),
                checkpoints::short(&point.goal, 80)
            );
            checkpoints::record(job, root, &label, false, notify)?;
        }
    } else {
        job.feedback = redact(&clip(verdict, 950));
        job.feedback_from_gpt = false;
        job.review_ready = job.local_reviews >= 3;
        if !job.review_ready {
            job.step = 0;
        }
    }
    save(job)
}

/// Final GPT quality review of the last milestone, when enabled. Returns true when the Executor
/// must address a critique before the milestone can be accepted.
fn quality_review_requests_changes(
    job: &mut Job,
    root: &Path,
    point: &Milestone,
    notify: &impl Fn(&Job, &str),
) -> Result<bool> {
    let enabled = job.settings.quality_gpt
        && (job.settings.roles.is_none() || job.settings.gpt_art || job.settings.gpt_vectors)
        && job.current + 1 == job.plan.len()
        && !job.awaiting_quality_proof;
    if !enabled {
        return Ok(false);
    }
    let mut packet = dialogue::checkpoint_evidence(job, root, point);
    let brief = dialogue::planning_brief(job);
    if !brief.is_empty() {
        packet.push_str(&format!("\n{brief}"));
    }
    let preview = dialogue::quality_preview(job, root)?;
    if let Some((name, _)) = &preview {
        packet.push_str(&format!("\nProva visiva allegata: {name}"));
    }
    let review = dialogue::supervisor_turn_with_image(
        job,
        "qualità",
        "quality-final",
        &packet,
        preview.as_ref().map(|(_, file)| file.path()),
        notify,
    )?;
    if matches!(review.decision, Decision::Approva) {
        return Ok(false);
    }
    if matches!(review.decision, Decision::Correggi) {
        job.quality_baseline = Some(dialogue::QualityBaseline::capture(job, root)?);
    }
    job.feedback = review.feedback;
    job.feedback_from_gpt = true;
    job.awaiting_quality_proof = true;
    job.local_reviews = 0;
    job.review_ready = false;
    job.step = 0;
    job.checks.clear();
    save(job)?;
    event(
        job,
        notify,
        "Esecutore · riceve la critica di qualità e raccoglie una nuova prova",
    )?;
    Ok(true)
}

/// Records an accepted milestone and resets the per-milestone state for the next one.
fn advance_milestone(job: &mut Job, root: &Path, point: &Milestone) {
    if job.current + 1 < job.plan.len() {
        let checked = dialogue::checkpoint_evidence(job, root, point);
        job.reviewed_points.push(format!(
            "Punto verificato {}\n{}",
            clip(&point.goal, 140),
            clip(&checked, 400)
        ));
    }
    job.current += 1;
    job.local_reviews = 0;
    job.point_directives = 0;
    job.step = 0;
    job.edits.clear();
    if job.current < job.plan.len() {
        job.checks.clear();
    }
    job.feedback.clear();
    job.feedback_from_gpt = false;
    job.review_ready = false;
}

/// GPT is consulted only after the required distinct local repairs have failed: two Rust repairs
/// for a compiler error, two different changes for a failing check. Without either, the three
/// rejections of the Verifier, or the local block, are enough: no repair can be counted there.
fn require_local_repairs(job: &mut Job) -> Result<()> {
    let compiler_gate = !job.rust_diagnostic.is_empty();
    if compiler_gate
        && (!rust_compile_failed(&job.rust_diagnostic)
            || job.rust_repairs.attempts() < RUST_REPAIR_LIMIT)
    {
        job.review_ready = false;
        job.local_block = None;
        job.step = 0;
        bail!(
            "Prima di GPT servono due correzioni Rust distinte applicate e ricompilate. Provate: {}.",
            job.rust_repairs.attempts()
        );
    }
    if !compiler_gate
        && let Some(attempts) = dialogue::verified_repairs(job)
        && attempts < 2
    {
        job.review_ready = false;
        job.local_block = None;
        job.step = 0;
        bail!(
            "Prima di GPT servono due correzioni diverse con esito negativo sullo stesso controllo. Provate: {attempts}."
        );
    }
    Ok(())
}

/// What GPT receives for a directive: the compiler error, the output of the failing check, or,
/// when no check fails, the reason the checkpoint reached GPT with the goal it is about.
fn directive_guidance(job: &Job, root: &Path) -> String {
    if !job.rust_diagnostic.is_empty() {
        return rust_advice_packet(root, &job.rust_diagnostic);
    }
    if let Some(command) = dialogue::failed_command(job) {
        let failed = format!("ERRORE COMANDO {command}\n");
        let error = job
            .checks
            .iter()
            .rev()
            .find(|entry| entry.starts_with(&failed))
            .or_else(|| {
                job.checks
                    .iter()
                    .rev()
                    .find(|entry| entry.starts_with("ERRORE "))
            })
            .map(String::as_str)
            .unwrap_or(&job.feedback);
        return redact(&format!("Errore:\n{}", clip(error, 400)));
    }
    let goal = job
        .plan
        .get(job.current)
        .map(|point| clip(&point.goal, 300))
        .unwrap_or_default();
    let reason = if job.local_block.is_some() {
        format!("Blocco locale sul punto «{goal}»:")
    } else {
        format!(
            "Il Verificatore ha respinto {} volte il punto «{goal}». Nessun controllo locale risulta fallito. Ultima obiezione:",
            job.local_reviews
        )
    };
    redact(&format!("{reason}\n{}", clip(&job.feedback, 900)))
}

/// Asks GPT for one directive on the blocking error and resumes the Executor with it.
fn gpt_directive(
    job: &mut Job,
    root: &Path,
    android_evidence_requested: &mut bool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    let guidance = directive_guidance(job, root);
    let error_key = format!("error-{}-{}", job.current, job.applied_debug_turns);
    job.status = "Direttiva GPT".into();
    let review = supervisor_turn(job, "errore", &error_key, &guidance, notify)?;
    *android_evidence_requested =
        job.prompt == ANDROID && matches!(review.decision, Decision::ServonoProve);
    job.feedback = redact(&review.feedback);
    job.feedback_from_gpt = true;
    job.local_block = None;
    dialogue::reset_failed_revisions(job, root)?;
    job.applied_debug_turns += 1;
    job.point_directives += 1;
    schedule_rust_retry(job, root);
    job.local_reviews = 0;
    job.step = 0;
    job.review_ready = false;
    save(job)?;
    event(job, notify, "Esecutore · ripresa con direttiva GPT")
}

/// Instructions and tool formats for the Executor.
pub(super) fn executor_system(job: &Job) -> String {
    let process = if job.settings.allow_process {
        "Abilitati"
    } else {
        "Disabilitati"
    };
    let web = if job.settings.allow_web && job.coordination.is_none() {
        "Abilitati"
    } else {
        "Disabilitati"
    };
    // The EDIT instructions end with a newline, before the next tool.
    let edit_tool = if job.settings.block_edits {
        prompts::text(prompts::EXECUTOR_EDIT) + "\n"
    } else {
        String::new()
    };
    // In a collaboration the Executor's questions go to the lead, as its own replies say; in a
    // group, to the voice they name.
    let collaboration = job.settings.mode.collaborates();
    let dialogue_prompt = if job.settings.dialogue_gpt && !collaboration {
        prompts::text(prompts::STUDENT_GUIDANCE)
    } else {
        String::new()
    };
    let tools = prompts::fill(
        prompts::EXECUTOR_TOOLS,
        &[
            ("edit_tool", &edit_tool),
            ("process", &process),
            ("web", &web),
            ("dialogue_prompt", &dialogue_prompt),
        ],
    );
    let tools = tools.trim_end().to_owned() + &gitea::rules(&job.settings.gitea, true);
    if job.settings.mode.group() {
        format!(
            "{}
{}
{}",
            tools.trim_end(),
            prompts::text(prompts::COLLABORATION_EXECUTOR),
            prompts::text(prompts::GROUP_BUILDER)
        )
    } else if collaboration {
        format!(
            "{}
{}",
            tools.trim_end(),
            prompts::text(prompts::COLLABORATION_EXECUTOR)
        )
    } else {
        tools
    }
}

/// What the Executor has changed so far: the project files and the outcome of its checks. Reading
/// a file only adds an excerpt to the checks, which is not progress. Of a check only its first line
/// counts, what ran and how it went, such as `OK COMANDO cargo test --offline`: its output changes
/// at every run, as cargo prints its timings, and the same check repeated is no progress.
/// `files` is the revision of the project, `None` for a project too large for it, which is judged
/// by its checks alone.
pub(super) fn progress_mark(job: &Job, files: &Option<String>) -> String {
    let checks: BTreeSet<&str> = job
        .checks
        .iter()
        .filter(|check| !check.starts_with("ESTRATTO "))
        .map(|check| check.lines().next().unwrap_or_default())
        .collect();
    studies::file_hash(format!("{files:?}\n{checks:?}").as_bytes())
}

/// Why the Executor stops: it no longer advances.
#[derive(Debug, PartialEq)]
pub(super) enum Stall {
    /// STALL_ACTIONS actions in a row changed neither a project file nor the outcome of a check.
    Still,
    /// IDLE_ACTIONS actions in a row changed no project file, though their checks kept changing.
    Idle,
}

impl Stall {
    pub(super) fn actions(&self) -> usize {
        match self {
            Self::Still => STALL_ACTIONS,
            Self::Idle => IDLE_ACTIONS,
        }
    }
}

/// Counts the Executor's actions in a row that do not advance its work.
#[derive(Default)]
pub(super) struct Progress {
    mark: String,
    files: Option<String>,
    still: usize,
    idle: usize,
}

impl Progress {
    /// Takes note of the project and of the checks before the next action, and says whether the
    /// Executor must stop. A project too large for the revision is judged by its checks alone.
    pub(super) fn stall(&mut self, job: &Job, root: &Path) -> Option<Stall> {
        let files = evidence::revision(root).ok();
        let mark = progress_mark(job, &files);
        if mark == self.mark {
            self.still += 1;
        } else {
            (self.mark, self.still) = (mark, 0);
        }
        if files.is_some() && files == self.files {
            self.idle += 1;
        } else {
            (self.files, self.idle) = (files, 0);
        }
        if self.still >= STALL_ACTIONS {
            Some(Stall::Still)
        } else if self.idle >= IDLE_ACTIONS {
            Some(Stall::Idle)
        } else {
            None
        }
    }

    /// The actions in a row that changed no project file, as `stall` last counted them.
    pub(super) fn idle(&self) -> usize {
        self.idle
    }
}

/// How much of a tool output the Executor sees. On the Mac it sees the wide view when its context
/// has room: a tool output takes at most a quarter of the input budget, at three bytes a token as
/// the context estimates them. On GPT the view stays short, so the Executor there costs no more.
pub(super) fn executor_view(job: &Job, context: &provider::LocalContext) -> View {
    if job.settings.route(Role::Executor) == Route::Local
        && context.input_budget() / 4 * 3 >= LOCAL_VIEW
    {
        View::Wide
    } else {
        View::Short
    }
}

/// GPT rewrites of invalid Executor replies in one job.
const FORMAT_REWRITES: usize = 5;
/// How the usage ledger names a rewrite.
const FORMAT_LABEL: &str = "Formato";

/// After two invalid replies in a row, the GPT agent that corrects the Mac rewrites the last one
/// in the format the parser accepts, without changing what it does. The parser checks the rewrite
/// like any reply. Without a GPT agent, past the limit or after a failed request, the Mac simply
/// tries again.
fn rewrite_reply(
    job: &mut Job,
    answer: &str,
    diagnostic: &str,
    notify: &impl Fn(&Job, &str),
) -> Result<Option<(String, Action)>> {
    let Some(text) = format_rewrite(job, answer, diagnostic, notify)? else {
        return Ok(None);
    };
    match parse_action(&text) {
        Ok(action) => Ok(Some((text, action))),
        Err(error) => {
            let line = format!("GPT · riscrittura non valida, l'Esecutore riprova · {error}");
            event(job, notify, &line)?;
            Ok(None)
        }
    }
}

/// The request of [`rewrite_reply`]: the invalid reply rewritten by the GPT agent that corrects the
/// Mac, still to be parsed. `None` without a GPT agent, past the limit or after a failed request.
pub(super) fn format_rewrite(
    job: &mut Job,
    answer: &str,
    diagnostic: &str,
    notify: &impl Fn(&Job, &str),
) -> Result<Option<String>> {
    let rewrites = job
        .usage
        .iter()
        .filter(|call| call.role == FORMAT_LABEL)
        .count();
    let allowed = job.settings.roles.is_some()
        && job.settings.route(Role::Executor) == Route::Local
        && job.settings.review_gpt
        && rewrites < FORMAT_REWRITES;
    let Some(role) = [Role::Verifier, Role::Orchestrator, Role::Strategist]
        .into_iter()
        .find(|&role| job.settings.route(role) != Route::Local)
        .filter(|_| allowed)
    else {
        return Ok(None);
    };
    let model = job.settings.model_for(role).to_owned();
    event(
        job,
        notify,
        &format!("GPT · riscrive nel formato giusto l'azione dell'Esecutore · {model}"),
    )?;
    let instructions = format!(
        "{}\n\n{}",
        executor_system(job),
        prompts::text(prompts::EXECUTOR_FORMAT)
    );
    let input = format!(
        "Invalid reply:\n{}\n\nParser error: {diagnostic}",
        clip(answer, 12_000)
    );
    let text = match roles::gpt_request(
        job,
        &model,
        crate::reasoning::Effort::Low,
        FORMAT_LABEL,
        &format!("{} · formato", role.label()),
        &instructions,
        &input,
    ) {
        Ok(text) => text.trim().to_owned(),
        Err(error) => {
            let line = format!("GPT · riscrittura non riuscita, l'Esecutore riprova · {error:#}");
            event(job, notify, &redact(&line))?;
            return Ok(None);
        }
    };
    Ok(Some(text))
}

/// Stops local execution and hands the evidence collected so far to the verification phase.
fn hand_to_review(
    job: &mut Job,
    root: &Path,
    point: &Milestone,
    feedback: String,
    block: String,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    job.latest_evidence = review_packet(job, root, point, &feedback);
    job.feedback = feedback;
    job.local_block = Some(block);
    job.review_ready = true;
    save(job)?;
    event(job, notify, &job.feedback)
}

/// Lets the Executor act with tools on the current milestone until a checkpoint is ready for
/// verification or the local attempts are exhausted.
fn execute_milestone(
    job: &mut Job,
    phase: &mut Phase<'_, impl Fn(&Job, &str)>,
    point: &Milestone,
    android_evidence_requested: &mut bool,
) -> Result<Flow> {
    let (root, stop, notify) = (phase.root, phase.stop, phase.notify);
    job.status = "Esecuzione".into();
    if *android_evidence_requested && !job.latest_evidence.contains("DEX (apkanalyzer) · C d ") {
        *android_evidence_requested = false;
        if refresh_android_evidence(job, root, point, stop, notify)? {
            return Ok(Flow::Next);
        }
    }
    let mut messages = vec![
        json!({"role":"system","content":executor_system(job)}),
        json!({"role":"user","content":action_state(job,point)}),
    ];
    let mut last_tool = String::new();
    let mut repeated_tools = 0;
    let mut invalid_actions = 0;
    let mut action_diagnostic = String::new();
    let mut progress = Progress::default();
    let view = executor_view(job, phase.context);
    while !job.review_ready {
        evidence::collect(job, root, stop, notify)?;
        if evidence::candidate(job, root, point, notify)? {
            break;
        }
        phase.paused()?;
        // No limit of actions: the Executor stops only when it no longer advances.
        if let Some(stall) = progress.stall(job, root) {
            if invalid_actions > 0 {
                job.step = 0;
                bail!(
                    "L'Esecutore non avanza da {} azioni e le ultime risposte non erano valide. GPT non è stato chiamato per questo blocco: Riprendi fa ripartire l'Esecutore.",
                    stall.actions()
                );
            }
            let reason = match stall {
                Stall::Still => format!(
                    "Esecutore fermo: {STALL_ACTIONS} azioni di fila senza cambiare un file del progetto o l'esito di un controllo"
                ),
                Stall::Idle => format!(
                    "Esecutore fermo: {IDLE_ACTIONS} azioni di fila senza cambiare un file del progetto, pur con comandi sempre nuovi"
                ),
            };
            hand_to_review(
                job,
                root,
                point,
                reason,
                "Esecutore senza avanzamento".into(),
                notify,
            )?;
            break;
        }
        job.step += 1;
        event(
            job,
            notify,
            &format!("Esecutore · azione {} · {}", job.step, point.goal),
        )?;
        let mut state = action_state(job, point);
        if invalid_actions > 0 {
            state.push_str(&format!("\nUltimo errore di formato: {action_diagnostic}. Una sola azione. Per scrivere usa WRITE nome.txt sulla prima riga e tutto il testo dalle righe successive.{} Per consultare GPT usa ASK domanda | ipotesi e prova sulla stessa riga. Per verificare un testo già scritto usa {{\"action\":\"read\",\"path\":\"nome.txt\"}}.", if job.settings.block_edits { " Per cambiare righe di un file esistente usa EDIT nome.txt seguito dai blocchi <<<<<<< SEARCH, =======, >>>>>>> REPLACE." } else { "" }));
        }
        messages[1]["content"] = json!(state);
        if job.settings.roles.is_some() && messages.len() > 6 {
            messages.drain(2..messages.len() - 4);
        }
        let before = phase.context.estimate(&messages);
        let removed = phase.context.compact(&mut messages)?;
        if removed > 0 {
            event(
                job,
                notify,
                &format!(
                    "Contesto Esecutore compattato · rimosse {removed} coppie azione/esito · ~{before} → ~{} token",
                    phase.context.estimate(&messages)
                ),
            )?;
        }
        let mut answer = roles::reply(job, Role::Executor, phase.client, phase.context, &messages)?;
        save(job)?;
        let mut parsed = parse_action(&answer);
        if parsed.is_err()
            && let Some(path) = incomplete_write(&answer)
            && path.len() <= 600
            && workspace_path(root, &path).is_ok_and(|target| target != root && !target.is_dir())
            && let Some(action) = complete_missing_write(job, phase, point, path)?
        {
            parsed = Ok(action);
        }
        let action = match parsed {
            Ok(action) => action,
            Err(error) => {
                action_diagnostic = format!("{} · {}", error, action_shape(&answer));
                invalid_actions += 1;
                if invalid_actions >= 2 && roles::upgrade_executor(job)? {
                    event(
                        job,
                        notify,
                        "Coordinatore · formato inaffidabile, esecutore passato a GPT Sol",
                    )?;
                }
                let rewrite = if invalid_actions >= 2 {
                    rewrite_reply(job, &answer, &action_diagnostic, notify)?
                } else {
                    None
                };
                let Some((text, action)) = rewrite else {
                    if invalid_actions % 3 == 0 {
                        messages.truncate(2);
                    }
                    event(
                        job,
                        notify,
                        &format!("Esecutore · risposta non valida, riprovo · {action_diagnostic}"),
                    )?;
                    continue;
                };
                // The history shows the Mac its action in the right format.
                answer = text;
                action
            }
        };
        invalid_actions = 0;
        // A native tool call goes back into the conversation in the documented format, so the
        // Executor keeps seeing the format its instructions ask for.
        let shown = unwrap_tool_call(&answer).and_then(Result::ok);
        let compile =
            cargo_build_args(&action).map(|(program, args)| (program.to_owned(), args.to_vec()));
        let written = match &action {
            Action::Write { path, .. } | Action::Edit { path, .. } => Some(path.clone()),
            _ => None,
        };
        let outcome = match action {
            Action::AskSupervisor {
                question,
                hypothesis,
            } => {
                // A network error may represent a spent turn. Surface it without allowing an automatic second call.
                Ok(dialogue::ask_question(
                    job,
                    root,
                    point,
                    &question,
                    &hypothesis,
                    notify,
                )?)
            }
            Action::Finish { summary, artifacts } => {
                match finish_gate(job, root, point, &summary, artifacts, notify)? {
                    None => break,
                    Some(refusal) => Err(refusal),
                }
            }
            Action::Search { .. }
            | Action::WebSearch { .. }
            | Action::Fetch { .. }
            | Action::Gitea { .. }
                if job.coordination.is_some() =>
            {
                Err(anyhow::anyhow!(
                    "Web research belongs to the research agent. Use the verified handoff or ask a focused follow-up."
                ))
            }
            action => execute_with_view(job, root, action, stop, view),
        };
        if job.active_process.is_some() {
            outcome?;
            return Ok(Flow::Exit);
        }
        let shape = match &shown {
            Some(text) => format!("{} · da <tool_call>", action_shape(text)),
            None => action_shape(&answer),
        };
        event(job, notify, &format!("Strumento · {shape}"))?;
        // A failed action is an outcome like any other: only a lack of progress stops the Mac.
        let output = outcome.unwrap_or_else(|error| format!("Errore: {error:#}"));
        let output = match written {
            Some(path) if output.starts_with("Scritto ") => {
                match instant_feedback(job, root, &path, stop, notify)? {
                    Some(errors) => format!("{output}\n{errors}"),
                    None => output,
                }
            }
            _ => output,
        };
        let signature = format!("{}\n{output}", answer.trim());
        if signature == last_tool {
            repeated_tools += 1;
        } else {
            repeated_tools = 0;
            last_tool = signature;
        }
        if repeated_tools >= 2 {
            if roles::upgrade_executor(job)? {
                event(
                    job,
                    notify,
                    "Coordinatore · azioni ripetute senza avanzamento, esecutore passato a GPT Sol",
                )?;
            }
            repeated_tools = 0;
        }
        let mut output = redact(&output);
        save(job)?;
        event(job, notify, &clip(&output, 1600))?;
        if let Some((program, args)) = compile
            && rust_compile_failed(&output)
            && job.rust_repairs.attempts() < RUST_REPAIR_LIMIT
        {
            output = retry_rust(
                job,
                root,
                phase.client,
                phase.context,
                stop,
                notify,
                &program,
                &args,
                output,
            )?;
        }
        if !job.rust_diagnostic.is_empty() && job.rust_repairs.attempts() >= RUST_REPAIR_LIMIT {
            let feedback = format!(
                "{} correzioni Rust distinte applicate e ricompilate senza successo",
                job.rust_repairs.attempts()
            );
            hand_to_review(job, root, point, feedback.clone(), feedback, notify)?;
            break;
        }
        if job.rust_diagnostic.is_empty() && dialogue::verified_repairs(job).is_some_and(|n| n >= 2)
        {
            let feedback = String::from(
                "Due correzioni diverse sono state applicate e hanno fallito lo stesso controllo",
            );
            hand_to_review(job, root, point, feedback.clone(), feedback, notify)?;
            break;
        }
        messages.push(
            json!({"role":"assistant","content":clip(shown.as_deref().unwrap_or(&answer),SHORT_VIEW)}),
        );
        messages.push(json!({"role":"user","content":format!("Esito verificato dello strumento:\n{}",clip(&output,view.chars()))}));
    }
    Ok(Flow::Next)
}

/// After a Rust write, gives the Executor the errors of `cargo check` at once, before the build it
/// was asked to run. Only a hint: evidence and repair counters still come from requested commands.
pub(super) fn instant_feedback(
    job: &Job,
    root: &Path,
    path: &str,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<Option<String>> {
    if !(job.settings.allow_process && job.settings.instant_check) {
        return Ok(None);
    }
    let Some(manifest) = instant_check::manifest_for(root, path) else {
        return Ok(None);
    };
    // A check that cannot run only removes the hint; the requested build still follows.
    let Ok(Some(report)) = instant_check::check(&manifest, stop) else {
        return Ok(None);
    };
    event(job, notify, &report.summary)?;
    Ok(Some(report.message))
}

/// The Executor announced a file without its content: ask once for the complete file.
fn complete_missing_write(
    job: &mut Job,
    phase: &mut Phase<'_, impl Fn(&Job, &str)>,
    point: &Milestone,
    path: String,
) -> Result<Option<Action>> {
    event(
        job,
        phase.notify,
        &format!("Esecutore · completa il contenuto mancante di {path}"),
    )?;
    let prompt = format!(
        "The coordinator received {path} without content. Apply the latest feedback to the relevant parts and preserve correct behavior. Return only the complete updated file.\n{}\nCurrent file:\n{}",
        action_state(job, point),
        dialogue::file_sample(phase.root, &path).unwrap_or_else(|| "File nuovo".into())
    );
    let body = roles::reply(
        job,
        Role::Executor,
        phase.client,
        phase.context,
        &[json!({"role":"user","content":prompt})],
    )?;
    save(job)?;
    let content = body.trim();
    if let Ok(Action::Write {
        path: given,
        content,
    }) = parse_action(content)
    {
        return Ok((given == path).then_some(Action::Write { path, content }));
    }
    if !content.is_empty()
        && !content.starts_with("WRITE ")
        && parse_action(content).is_err()
        && incomplete_write(content).is_none()
    {
        let unwrapped = content
            .strip_prefix("```")
            .and_then(|b| b.split_once('\n'))
            .and_then(|(_, b)| b.strip_suffix("```"))
            .unwrap_or(content)
            .trim();
        if !unwrapped.is_empty() {
            return Ok(Some(Action::Write {
                path,
                content: format!("{unwrapped}\n"),
            }));
        }
    }
    Ok(None)
}

/// Accepts FINISH only with real artifacts and passing evidence, then prepares the checkpoint.
/// Returns the reason for a refusal, which the Executor receives as the tool result.
fn finish_gate(
    job: &mut Job,
    root: &Path,
    point: &Milestone,
    summary: &str,
    artifacts: Vec<String>,
    notify: &impl Fn(&Job, &str),
) -> Result<Option<anyhow::Error>> {
    let quality_proof_ok = match &job.quality_baseline {
        Some(baseline) => baseline.has_fresh_result(job, root)?,
        None => true,
    };
    let real = !artifacts.is_empty()
        && artifacts
            .iter()
            .all(|p| workspace_path(root, p).is_ok_and(|p| p.is_file()));
    let passed = job
        .checks
        .iter()
        .rev()
        .find(|check| check.starts_with("OK ") || check.starts_with("ERRORE "))
        .is_some_and(|check| check.starts_with("OK "));
    let read_back = !artifacts.is_empty()
        && artifacts.iter().all(|p| {
            matches!(
                Path::new(p).extension().and_then(|v| v.to_str()),
                Some("md" | "txt" | "csv" | "json")
            ) && job
                .checks
                .iter()
                .any(|check| check.lines().next() == Some(&format!("ESTRATTO {p}")))
        });
    let research_ready = !coordination::assigned_research(job) || !research::brief(job).is_empty();
    let android_ready = artifacts
        .iter()
        .filter(|file| file.to_ascii_lowercase().ends_with(".apk"))
        .all(|file| {
            job.checks.iter().any(|check| {
                check.starts_with("OK ANDROID verify\n")
                    && check
                        .lines()
                        .nth(1)
                        .and_then(|line| line.strip_prefix("APK "))
                        .is_some_and(|path| Path::new(path) == Path::new(file))
            })
        });
    if real
        && quality_proof_ok
        && (passed || read_back)
        && job.failed_check.is_none()
        && research_ready
        && android_ready
    {
        for artifact in artifacts {
            if !job.artifacts.contains(&artifact) {
                job.artifacts.push(artifact);
            }
        }
        job.latest_evidence = review_packet(job, root, point, summary);
        let manifests = collect_manifests(root, |_| true);
        job.latest_evidence.push_str(&manifests);
        job.review_ready = true;
        save(job)?;
        event(job, notify, "Checkpoint pronto per il verificatore")?;
        return Ok(None);
    }
    Ok(Some(if !quality_proof_ok {
        anyhow::anyhow!(
            "La direttiva GPT richiede una modifica verificabile oppure un nuovo controllo riproducibile che sostenga la tua obiezione."
        )
    } else {
        anyhow::anyhow!(
            "Servono gli artefatti, i controlli riusciti, le fonti richieste per la ricerca o la verifica della firma per un APK."
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    #[test]
    fn progress_is_a_changed_file_or_check_and_a_read_is_not() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("lettera.txt"), "perche").unwrap();
        let settings: Settings = serde_json::from_value(json!({"roles":null,"workspace":root,"base":"http://127.0.0.1:1/v1","qwen":"fixture","gpt":"","effort":"","max_reviews":1,"allow_process":false,"allow_web":false})).unwrap();
        let mut job = Job::new("Correggi la lettera".into(), settings);
        let mark = |job: &Job| progress_mark(job, &evidence::revision(&root).ok());
        let start = mark(&job);
        job.checks.push("ESTRATTO lettera.txt\nperche".into());
        assert_eq!(mark(&job), start);
        fs::write(root.join("lettera.txt"), "perché").unwrap();
        let written = mark(&job);
        assert_ne!(written, start);
        job.checks
            .push("ERRORE COMANDO python check.py\nExit code 1".into());
        let failed = mark(&job);
        assert_ne!(failed, written);
        // The same failure again is no progress; a different outcome is.
        job.checks
            .push("ERRORE COMANDO python check.py\nExit code 1".into());
        assert_eq!(mark(&job), failed);
        job.checks
            .push("OK COMANDO python check.py\nExit code 0".into());
        let passed = mark(&job);
        assert_ne!(passed, failed);
        // The same outcome with another output, as cargo prints new timings at every run, is no
        // progress either; another command is.
        job.checks
            .push("OK COMANDO python check.py\nExit code 0 in 0,31 s".into());
        assert_eq!(mark(&job), passed);
        job.checks
            .push("OK COMANDO python check.py --tutti\nExit code 0".into());
        assert_ne!(mark(&job), passed);
    }

    /// The labyrinth's loop in v0.26.0: the Executor printed a file in ever new windows, so every
    /// action was a new check. Without a changed file it stops all the same after IDLE_ACTIONS.
    #[test]
    fn new_commands_without_a_changed_file_stop_the_executor_too() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("main.rs"), "fn main() {}").unwrap();
        let settings: Settings = serde_json::from_value(json!({"roles":null,"workspace":root,"base":"http://127.0.0.1:1/v1","qwen":"fixture","gpt":"","effort":"","max_reviews":1,"allow_process":false,"allow_web":false})).unwrap();
        let mut job = Job::new("Aggiungi A*".into(), settings);
        let mut progress = Progress::default();
        assert_eq!(progress.stall(&job, &root), None);
        for window in 1..IDLE_ACTIONS {
            job.checks.push(format!(
                "OK COMANDO powershell Get-Content main.rs -First {window}\nExit code 0"
            ));
            assert_eq!(progress.stall(&job, &root), None, "{window}");
        }
        job.checks
            .push("OK COMANDO powershell Get-Content main.rs\nExit code 0".into());
        assert_eq!(progress.stall(&job, &root), Some(Stall::Idle));
        // A changed file starts the count again.
        fs::write(root.join("main.rs"), "fn main() { println!(\"A*\"); }").unwrap();
        assert_eq!(progress.stall(&job, &root), None);
    }

    #[test]
    fn only_an_executor_on_the_mac_with_room_has_the_wide_view() {
        let settings = |executor: &str| -> Settings {
            serde_json::from_value(json!({
                "roles": {"orchestrator":"Subscription","strategist":"Subscription","executor":executor,"verifier":"Subscription","learning":"Local"},
                "workspace": ".",
                "base": "http://127.0.0.1:1/v1",
                "qwen": "fixture",
                "gpt": "gpt-6.1-sol",
                "effort": "",
                "max_reviews": 1,
                "allow_process": false,
                "allow_web": false
            }))
            .unwrap()
        };
        let mac = Job::new("Aggiungi A*".into(), settings("Local"));
        let gpt = Job::new("Aggiungi A*".into(), settings("Subscription"));
        let large = provider::LocalContext::new(Some(262_144));
        assert_eq!(executor_view(&mac, &large), View::Wide);
        // A small context keeps the short view, and so does an Executor on GPT, where it costs.
        assert_eq!(
            executor_view(&mac, &provider::LocalContext::new(None)),
            View::Short
        );
        assert_eq!(executor_view(&gpt, &large), View::Short);
    }

    #[test]
    fn gpt_rewrites_the_format_only_for_the_mac_and_within_its_limit() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let settings: Settings = serde_json::from_value(json!({"roles":{"orchestrator":{"Model":"gpt-6.1-sol"},"strategist":{"Model":"gpt-6.1-sol"},"executor":"Local","verifier":{"Model":"gpt-6.1-sol"},"learning":"Local"},"workspace":dir.path(),"base":"http://127.0.0.1:1/v1","qwen":"fixture","gpt":"gpt-6.1-sol","effort":"low","max_reviews":1,"allow_process":false,"allow_web":false})).unwrap();
        let attempts = |job: &Job| {
            history(&job.id)
                .unwrap()
                .iter()
                .filter(|line| line.starts_with("GPT · riscrive"))
                .count()
        };
        let rewrite = |job: &mut Job| {
            rewrite_reply(job, "leggi il file", "formato", &|_, _| {})
                .unwrap()
                .is_none()
        };
        // The Verifier on GPT steps in. Tests never send the request, so the Mac retries.
        let mut job = Job::new("Correggi".into(), settings.clone());
        assert!(rewrite(&mut job));
        assert_eq!(attempts(&job), 1);
        assert!(
            history(&job.id)
                .unwrap()
                .iter()
                .any(|line| line.starts_with("GPT · riscrittura non riuscita"))
        );
        // Past the limit of the job it no longer does.
        let call: metrics::ModelCall = serde_json::from_value(json!({"model":"gpt-6.1-sol","provider":"ChatGPT","role":FORMAT_LABEL,"effort":"low","started_ms":0,"duration_ms":1,"input":1,"output":1,"total":2,"cached":0,"reasoning":0,"status":"Completata"})).unwrap();
        job.usage = vec![call; FORMAT_REWRITES];
        assert!(rewrite(&mut job));
        assert_eq!(attempts(&job), 1);
        // Neither without GPT supervision nor for an Executor on GPT.
        let mut job = Job::new("Correggi".into(), settings.clone());
        job.settings.review_gpt = false;
        assert!(rewrite(&mut job));
        let mut job_gpt = Job::new("Correggi".into(), settings);
        job_gpt
            .settings
            .roles
            .as_mut()
            .unwrap()
            .insert(Role::Executor, Route::Model("gpt-6.1-sol".into()));
        assert!(rewrite(&mut job_gpt));
        assert_eq!(attempts(&job) + attempts(&job_gpt), 0);
    }

    #[test]
    fn block_edits_share_the_write_bookkeeping_and_can_be_turned_off() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn uno() -> u8 {\n    1\n}\n").unwrap();
        let mut settings: Settings = serde_json::from_value(json!({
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
            settings.block_edits,
            "enabled by default for saved settings"
        );
        let mut job = Job::new("Correggi uno".into(), settings.clone());
        job.checks.push("OK COMANDO cargo test".into());
        let stop = AtomicBool::new(false);
        let action =
            parse_action("EDIT src/lib.rs\n<<<<<<< SEARCH\n1\n=======\n2\n>>>>>>> REPLACE")
                .unwrap();
        let output = execute(&mut job, &root, action, &stop).unwrap();
        assert_eq!(
            output,
            "Scritto src/lib.rs (29 byte) · EDIT: 1 blocco applicato (1 con rientro adattato)"
        );
        assert_eq!(
            fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            "pub fn uno() -> u8 {\n    2\n}\n"
        );
        // Same bookkeeping as WRITE: the edit is recorded, stale command proofs are dropped and
        // the original Rust source is kept for the repair counters.
        assert!(job.edits["src/lib.rs"].contains("DOPO:\npub fn uno() -> u8 {\n    2"));
        assert!(job.checks.is_empty());
        assert!(job.rust_original_sources.contains_key("src/lib.rs"));
        // Missing files and failed blocks change nothing.
        let missing =
            parse_action("EDIT nuovo.rs\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE").unwrap();
        let error = execute(&mut job, &root, missing, &stop)
            .unwrap_err()
            .to_string();
        assert!(error.contains("crealo con WRITE nuovo.rs"), "{error}");
        let wrong = parse_action("EDIT src/lib.rs\n<<<<<<< SEARCH\n7\n=======\n8\n>>>>>>> REPLACE")
            .unwrap();
        assert!(execute(&mut job, &root, wrong, &stop).is_err());
        assert!(
            fs::read_to_string(root.join("src/lib.rs"))
                .unwrap()
                .contains("    2")
        );
        // The JSON form is accepted too.
        let json_edit = parse_action(
            r#"{"action":"edit","path":"src/lib.rs","edits":[{"old_string":"    2","new_string":"    3"}]}"#,
        )
        .unwrap();
        execute(&mut job, &root, json_edit, &stop).unwrap();
        assert!(
            fs::read_to_string(root.join("src/lib.rs"))
                .unwrap()
                .contains("    3")
        );

        assert!(executor_system(&job).contains("<<<<<<< SEARCH"));
        settings.block_edits = false;
        let off = Job::new("Correggi uno".into(), settings);
        let prompt = executor_system(&off);
        assert!(!prompt.contains("EDIT") && prompt.contains("WRITE src/main.rs"));
    }

    #[test]
    fn executor_receives_cargo_check_errors_right_after_a_rust_write() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("progetto");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(
            workspace.join("Cargo.toml"),
            "[package]\nname = \"immediato\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(
            workspace.join("src/lib.rs"),
            "pub fn value() -> bool { true }\n",
        )
        .unwrap();
        let built = provider::hidden("cargo.exe")
            .args(["build", "--offline", "--quiet"])
            .current_dir(&workspace)
            .status()
            .unwrap();
        assert!(built.success());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                json!({"data":[{"id":"fixture","meta":{"n_ctx":65536}}]}),
                json!({"choices":[{"message":{"content":r#"{"research":false,"visual":"none","critique":false,"milestones":[{"goal":"Correggi value","criteria":["cargo test passa"]}]}"#}}]}),
                // Wrapped in Qwen4's native tool-call markup, as seen in the first suite round.
                json!({"choices":[{"message":{"content":"<tool_call>\n<function=EDIT src/lib.rs\n<<<<<<< SEARCH\npub fn value() -> bool { true }\n=======\npub fn value() -> bool { 0 }\n>>>>>>> REPLACE\n</function>\n</tool_call>"}}]}),
            ];
            let mut requests = Vec::new();
            // The fourth request is the Executor turn that follows the write; it is answered with
            // an error so that the job pauses there.
            for index in 0..4 {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(30)))
                    .unwrap();
                let mut input = BufReader::new(&mut socket);
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    assert_ne!(input.read_line(&mut header).unwrap(), 0);
                    if header == "\r\n" {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                input.read_exact(&mut body).unwrap();
                requests.push(String::from_utf8(body).unwrap());
                if let Some(reply) = replies.get(index) {
                    let body = reply.to_string();
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                } else {
                    write!(socket, "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
            requests
        });
        let settings: Settings = serde_json::from_value(json!({
            "roles": null,
            "workspace": workspace,
            "base": format!("http://{address}/v1"),
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "review_gpt": false,
            "allow_process": true,
            "allow_web": false
        }))
        .unwrap();
        assert!(
            settings.instant_check,
            "enabled by default for saved settings"
        );
        let mut job = Job::new(
            "Correggi la funzione value in src/lib.rs e verifica con cargo test".into(),
            settings,
        );
        job.id = format!("test-controllo-immediato-{}", std::process::id());
        let error = super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap_err();
        let requests = server.join().unwrap();
        assert!(format!("{error:#}").contains("500"), "{error:#}");
        // The Executor is offered EDIT and its block goes through the same write as WRITE.
        assert!(requests[2].contains("<<<<<<< SEARCH"));
        let follow_up = &requests[3];
        assert!(
            follow_up.contains("EDIT: 1 blocco applicato"),
            "{follow_up}"
        );
        // The conversation shows the Executor its edit in the documented format.
        assert!(
            follow_up.contains(
                r#"{"content":"EDIT src/lib.rs\n<<<<<<< SEARCH\npub fn value() -> bool { true }\n=======\npub fn value() -> bool { 0 }\n>>>>>>> REPLACE","role":"assistant"}"#
            ) && !follow_up.contains("<tool_call>"),
            "{follow_up}"
        );
        assert!(
            follow_up.contains("Controllo immediato (cargo check --offline): 1 errore"),
            "{follow_up}"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("src/lib.rs")).unwrap(),
            "pub fn value() -> bool { 0 }\n"
        );
        assert!(follow_up.contains("E0308"), "{follow_up}");
        let log = history(&job.id).unwrap();
        assert!(
            log.iter()
                .any(|line| line.starts_with("Controllo immediato · cargo check · 1 errore")),
            "{log:?}"
        );
        assert!(
            log.iter()
                .any(|line| line.starts_with("Strumento · inizio EDIT")
                    && line.ends_with(" · da <tool_call>")),
            "{log:?}"
        );
        // The hint does not count as a compile attempt or as evidence.
        assert_eq!(job.rust_repairs.attempts(), 0);
        assert!(!job.checks.iter().any(|check| check.contains("cargo check")));
        // The files were copied before the first write, without the build folder; a paused job
        // gets no delivery checkpoint.
        assert_eq!(job.checkpoints.len(), 1);
        let start = &job.checkpoints[0];
        assert_eq!(start.label, "Inizio dell'incarico");
        assert!(start.changes.iter().any(|c| c.path == "src/lib.rs"));
        assert!(start.changes.iter().all(|c| !c.path.starts_with("target/")));
        assert!(
            log.iter()
                .any(|line| line.starts_with("Punto di ripristino · Inizio dell'incarico")),
            "{log:?}"
        );
    }

    #[test]
    fn three_rejections_without_a_failing_check_reach_gpt_with_the_objection() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        // A Rust project, as in the first suite round, where no check fails now that an empty
        // search is not counted: v0.19.0 paused here asking for two Rust repairs.
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"soglia\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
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
        let mut job = Job::new("Porta la soglia a 80".into(), settings);
        job.plan = vec![Milestone {
            goal: "Porta la soglia di allarme a 80 gradi".into(),
            criteria: vec!["cargo test passa".into()],
        }];
        job.local_reviews = 3;
        job.review_ready = true;
        job.feedback = "CORREGGI: il commento della funzione indica ancora 75 gradi".into();
        // An old failure of a command that passed afterwards.
        job.checks
            .push("ERRORE COMANDO cargo test\nExit code 101\nerrore superato".into());
        job.checks
            .push("OK COMANDO cargo test\ntest result: ok".into());
        require_local_repairs(&mut job).unwrap();
        let guidance = directive_guidance(&job, &root);
        assert!(
            guidance.starts_with(
                "Il Verificatore ha respinto 3 volte il punto «Porta la soglia di allarme a 80 gradi». Nessun controllo locale risulta fallito. Ultima obiezione:\nCORREGGI: il commento"
            ) && !guidance.contains("errore superato"),
            "{guidance}"
        );
        job.local_block = Some("raggiungimento del limite di azioni Esecutore".into());
        job.feedback = "Esecutore ha raggiunto il limite di azioni senza prove sufficienti".into();
        assert!(directive_guidance(&job, &root).starts_with(
            "Blocco locale sul punto «Porta la soglia di allarme a 80 gradi»:\nEsecutore ha raggiunto"
        ));
        // A failing check still needs two different repairs, and GPT sees its output.
        dialogue::record_check(&mut job, &root, "python check.py", false).unwrap();
        job.checks
            .push("ERRORE COMANDO python check.py\nExit code 1\nAssertionError: 75 != 80".into());
        job.checks
            .push("OK COMANDO cargo test\ntest result: ok".into());
        let guidance = directive_guidance(&job, &root);
        assert!(guidance.contains("AssertionError: 75 != 80"), "{guidance}");
        let error = require_local_repairs(&mut job).unwrap_err().to_string();
        assert!(error.contains("due correzioni diverse"), "{error}");
        assert!(!job.review_ready && job.local_block.is_none());
        // So does a compiler error, with two distinct Rust repairs.
        job.failed_check = None;
        job.rust_diagnostic =
            "COMANDO cargo test --offline\nerror[E0308]: mismatched types\n --> src/lib.rs:2:5"
                .into();
        let error = require_local_repairs(&mut job).unwrap_err().to_string();
        assert!(error.contains("correzioni Rust distinte"), "{error}");
    }

    #[test]
    fn a_second_directive_on_the_same_point_waits_for_the_user() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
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
        let mut job = Job::new("Correggi la libreria".into(), settings);
        let point = Milestone {
            goal: "Correggere e consegnare src/lib.rs".into(),
            criteria: vec!["cargo test passa".into()],
        };
        job.plan = vec![
            point.clone(),
            Milestone {
                goal: "Consegnare".into(),
                criteria: vec![],
            },
        ];
        job.local_reviews = 3;
        job.review_ready = true;
        // As in the second suite run, after one directive the Verifier still objects.
        job.feedback = "CORREGGI — Il diff include anche `Cargo.lock`.".into();
        limit_directives(&mut job, &point).unwrap();
        job.point_directives = 1;
        let error = limit_directives(&mut job, &point).unwrap_err().to_string();
        assert_eq!(
            error,
            "Il punto «Correggere e consegnare src/lib.rs» resta bloccato anche dopo una direttiva GPT: CORREGGI — Il diff include anche `Cargo.lock`. L'incarico si ferma per non consumare altri token. Riprendi fa ripartire l'Esecutore da qui e consente un'altra direttiva GPT."
        );
        // Resuming starts from the Executor, with new checks and one more directive.
        assert!(!job.review_ready && job.local_reviews == 0 && job.step == 0);
        limit_directives(&mut job, &point).unwrap();
        // An approved milestone starts the count again.
        job.point_directives = 1;
        advance_milestone(&mut job, &root, &point);
        assert_eq!((job.current, job.point_directives), (1, 0));
    }
}
