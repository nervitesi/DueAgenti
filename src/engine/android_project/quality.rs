//! Verifica di qualità dell'app Android: valutazione locale, esperimenti visivi, confronto
//! con la schermata di partenza e revisione dei sorgenti.

use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct LocalAssessment {
    pub(super) decision: Decision,
    #[serde(default)]
    pub(super) path: String,
    #[serde(default)]
    pub(super) first_line: usize,
    pub(super) observation: String,
    #[serde(default)]
    pub(super) question: String,
    #[serde(default)]
    pub(super) objection: String,
    #[serde(default)]
    pub(super) quote: String,
}

pub(super) fn source_excerpt(
    root: &Path,
    project: &Project,
    assessment: &LocalAssessment,
) -> Result<String> {
    if assessment.first_line == 0
        || !project
            .files
            .iter()
            .any(|file| file.path == assessment.path)
    {
        return Ok(String::new());
    }
    let source = fs::read_to_string(workspace_path(root, &assessment.path)?)?;
    let lines = source
        .lines()
        .skip(assessment.first_line - 1)
        .take(10)
        .collect::<Vec<_>>()
        .join("\n");
    if lines.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "{}:{}\n{}",
        assessment.path,
        assessment.first_line,
        clip(&lines, 800)
    ))
}

pub(super) fn assess_for_teacher(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    project: &Project,
    proof: &str,
    directive: &str,
) -> Result<LocalAssessment> {
    let budget = context.window().saturating_mul(2).clamp(6000, 42000);
    let mut sources = String::new();
    for file in &project.files {
        let source = fs::read_to_string(workspace_path(root, &file.path)?)?;
        let remaining = budget.saturating_sub(sources.len());
        if remaining < 500 {
            break;
        }
        let numbered = source
            .lines()
            .enumerate()
            .map(|(n, line)| format!("{} {line}", n + 1))
            .collect::<Vec<_>>()
            .join("\n");
        sources.push_str(&format!(
            "\n{}\n{}\n",
            file.path,
            clip(&numbered, remaining)
        ));
    }
    let question_policy = if job.settings.dialogue_gpt {
        "Formula una sola domanda o obiezione motivata a GPT se risolve un dubbio decisivo. Altrimenti lascia question vuota."
    } else {
        "Il dialogo è disattivato. Lascia question vuota."
    };
    let correction_policy = if project.visual_correction_due() {
        "Il supervisore ha rilevato il difetto nella schermata reale. Proponi una correzione nel file responsabile e la sua verifica. Solo per contestare il rilievo estendi il JSON con i campi objection e quote. In objection spiega concretamente l'incompatibilità fra osservazione e sorgente, in quote copia le parole esatte delle righe a partire da first_line. Un generico giudizio di conformità non dimostra un risultato visivo."
    } else {
        ""
    };
    let prompt = prompts::fill(
        prompts::ANDROID_QUALITY,
        &[
            ("question_policy", &question_policy),
            ("correction_policy", &correction_policy),
            ("prompt", &job.prompt),
            ("directive", &directive),
            ("proof", &proof),
            ("sources", &sources),
        ],
    );
    for _ in 0..3 {
        let raw = ask(job, Role::Verifier, client, context, stop, &prompt)?;
        if let Ok(mut value) = parse_object::<LocalAssessment>(&raw)
            && !value.observation.trim().is_empty()
            && (!matches!(value.decision, Decision::Correggi)
                || project.files.iter().any(|file| file.path == value.path))
        {
            if !job.settings.dialogue_gpt {
                value.question.clear();
            }
            if matches!(value.decision, Decision::Approva)
                && project.visual_correction_due()
                && !supported_objection(root, project, &value)?
            {
                continue;
            }
            return Ok(value);
        }
    }
    bail!("Verificatore non ha prodotto una valutazione Android utilizzabile per il dialogo")
}

pub(super) fn supported_objection(
    root: &Path,
    project: &Project,
    value: &LocalAssessment,
) -> Result<bool> {
    let quote = value.quote.trim();
    if value.objection.trim().is_empty() || quote.chars().count() < 12 {
        return Ok(false);
    }
    let excerpt = source_excerpt(root, project, value)?;
    Ok(excerpt
        .split_once('\n')
        .is_some_and(|(_, source)| source.contains(quote)))
}

pub(super) fn propose_visual_experiment(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    project: &Project,
    device_proof: &str,
    observation: &str,
) -> Result<LocalAssessment> {
    let per_file =
        context.window().saturating_mul(2).clamp(2400, 18000) / project.files.len().max(1);
    let mut excerpts = String::new();
    for file in &project.files {
        let source = fs::read_to_string(workspace_path(root, &file.path)?)?;
        let numbered = source
            .lines()
            .enumerate()
            .map(|(index, text)| format!("{} {text}", index + 1))
            .collect::<Vec<_>>()
            .join("\n");
        excerpts.push_str(&format!("\n{} ({})\n", file.path, file.purpose));
        if numbered.chars().count() > per_file {
            excerpts.push_str(&clip(&numbered, per_file / 2));
            excerpts.push_str(&clip_tail(&numbered, per_file / 2));
        } else {
            excerpts.push_str(&numbered);
        }
    }
    let prompt = prompts::fill(
        prompts::ANDROID_VISUAL_DOUBT,
        &[
            ("prompt", &job.prompt),
            ("guidance", &project.teacher_guidance()),
            ("device", &device_proof),
            ("observation", &clip(observation, 650)),
            ("sources", &excerpts),
        ],
    );
    let raw = ask(job, Role::Verifier, client, context, stop, &prompt)?;
    let checked = parse_object::<LocalAssessment>(&raw).and_then(|plan| {
        ensure!(
            !plan.observation.trim().is_empty(),
            "Esecutore non ha motivato l'esperimento visivo"
        );
        match plan.decision {
            Decision::Correggi => ensure!(
                !source_excerpt(root, project, &plan)?.is_empty(),
                "La modifica sperimentale richiede un riferimento valido al sorgente"
            ),
            Decision::Approva => ensure!(
                supported_objection(root, project, &plan)?,
                "Obiezione sperimentale senza riscontro verificabile"
            ),
            Decision::ServonoProve => {}
        }
        Ok(plan)
    });
    Ok(checked.unwrap_or_else(|error| LocalAssessment {
        decision: Decision::ServonoProve,
        path: String::new(),
        first_line: 0,
        observation: format!(
            "Proposta locale non utilizzabile: {}",
            clip(&error.to_string(), 240)
        ),
        question: String::new(),
        objection: String::new(),
        quote: String::new(),
    }))
}

// Runs after each real build and device check. Every edit re-enters both checks before completion.
pub(super) fn store_baseline(conn: &Connection, job_id: &str, path: &Path) -> Result<()> {
    let bytes = chatgpt::snapshot_bytes(path)?;
    chatgpt::snapshot_thumbnail(&bytes)?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS android_visual_baselines (
        job TEXT PRIMARY KEY, png BLOB NOT NULL, sha256 BLOB NOT NULL)",
    )?;
    // One atomic insert keeps the first trusted image, including if another resume reaches this point.
    conn.execute(
        "INSERT INTO android_visual_baselines(job,png,sha256) VALUES (?1,?2,?3)
        ON CONFLICT(job) DO NOTHING",
        params![job_id, bytes, digest.as_ref()],
    )?;
    Ok(())
}

pub(super) fn load_baseline(
    conn: &Connection,
    job_id: &str,
) -> Result<Option<(tempfile::NamedTempFile, image::GrayImage)>> {
    use rusqlite::OptionalExtension;
    let exists: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='android_visual_baselines')", [], |row| row.get(0))?;
    if !exists {
        return Ok(None);
    }
    let stored = conn.query_row("SELECT png,sha256 FROM android_visual_baselines WHERE job=?1 AND length(png) BETWEEN 1 AND ?2",
        params![job_id,chatgpt::MAX_SNAPSHOT_BYTES as i64], |row| Ok((row.get::<_,Vec<u8>>(0)?,row.get::<_,Vec<u8>>(1)?))).optional()?;
    let Some((bytes, digest)) = stored else {
        return Ok(None);
    };
    ensure!(
        ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref() == digest,
        "Integrità della cattura iniziale non verificata"
    );
    let thumbnail = chatgpt::snapshot_thumbnail(&bytes)?.into_luma8();
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(&bytes)?;
    file.flush()?;
    Ok(Some((file, thumbnail)))
}

pub(super) fn broad_luma(before: &image::GrayImage, after: &image::GrayImage) -> Option<String> {
    let (w, h) = before.dimensions();
    if before.dimensions() != after.dimensions() || w < 3 || h < 3 {
        return None;
    }
    let mut report = Vec::new();
    for (band, label) in ["alta", "centrale", "bassa"].into_iter().enumerate() {
        let range = |img: &image::GrayImage| {
            let mut values = Vec::new();
            for y in band as u32 * h / 3..(band as u32 + 1) * h / 3 {
                for x in w / 10..w - w / 10 {
                    values.push(img.get_pixel(x, y)[0]);
                }
            }
            values.sort_unstable();
            let last = values.len() - 1;
            (values[last / 10], values[last * 9 / 10])
        };
        let (a, b) = range(before);
        let (c, d) = range(after);
        report.push(format!("{label} {a}–{b} → {c}–{d}"));
    }
    Some(format!(
        "Luminanza su scala 0–255, percentili 10–90 nell'80% centrale della larghezza, per fascia: {}. Le scene possono differire. Verifica leggibilità e contrasti sugli elementi specifici.",
        report.join(", ")
    ))
}

pub(super) fn quality_cycle(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    project: &mut Project,
    pending: Option<&str>,
    screenshot: Option<&Path>,
    teacher_repairs_at_start: usize,
) -> Result<bool> {
    let device = match job.artifacts.len() {
        3 => "Activity in primo piano e tocco inviato. Cattura dopo il tocco.",
        2 => "Activity in primo piano. Cattura dell'avvio.",
        _ => "Dispositivo non verificato.",
    };
    let mut proof = format!(
        "Gradle OK. APK firmato e Activity di avvio verificata. {device} Rilievo locale aperto: {}.",
        pending.unwrap_or("nessuno")
    );
    let baseline = if project.teacher_repairs > 0 && screenshot.is_some() {
        match db().and_then(|conn| load_baseline(&conn, &job.id)) {
            Ok(image) => image,
            Err(error) => {
                event(
                    job,
                    notify,
                    &format!("Android · confronto con la cattura iniziale indisponibile · {error}"),
                )?;
                None
            }
        }
    } else {
        None
    };
    if let (Some((_, before)), Some(current)) = (&baseline, screenshot) {
        let after = chatgpt::snapshot_thumbnail(&chatgpt::snapshot_bytes(current)?)?.into_luma8();
        if let Some(metrics) = broad_luma(before, &after) {
            event(job, notify, &format!("Android · {metrics}"))?;
            proof.push('\n');
            proof.push_str(&metrics);
        }
    }
    if project.can_review_image(job)
        && let Some(image) = screenshot
    {
        let evidence = prompts::fill(
            prompts::ANDROID_VISUAL_EVIDENCE,
            &[
                ("directive", &clip(&project.teacher_guidance(), 850)),
                ("proof", &proof),
            ],
        );
        let single = format!(
            "{evidence}\nAllegata solo la cattura attuale. Valuta i difetti attualmente visibili."
        );
        let review = if let Some((first, _)) = &baseline {
            let pair = format!(
                "Immagine 1 = PRIMA della direttiva. Immagine 2 = DOPO la modifica. Confronta entrambe, considerando eventuali differenze di scena.\n{evidence}"
            );
            match dialogue::supervisor_turn_with_images(
                job,
                "qualità",
                VISUAL_PROOF_KEY,
                &pair,
                &[first.path(), image],
                notify,
            ) {
                Err(error) if error.is::<dialogue::BudgetReached>() => {
                    event(
                        job,
                        notify,
                        "Android · confronto locale disponibile, il budget per le immagini viene ricalcolato con la sola cattura corrente",
                    )?;
                    supervisor_turn_with_image(
                        job,
                        "qualità",
                        VISUAL_PROOF_KEY,
                        &single,
                        Some(image),
                        notify,
                    )
                }
                other => other,
            }
        } else {
            supervisor_turn_with_image(
                job,
                "qualità",
                VISUAL_PROOF_KEY,
                &single,
                Some(image),
                notify,
            )
        };
        match review {
            Ok(review) => {
                project.visual_proof = Some(VisualProof {
                    review,
                    repairs_before_verdict: project.teacher_repairs,
                    objection: String::new(),
                    experiment: None,
                });
                project.teacher_approved = false;
                job.android_project = Some(project.clone());
                save(job)?;
                event(
                    job,
                    notify,
                    "Android · GPT ha verificato la schermata successiva alla modifica",
                )?;
            }
            Err(error) if error.is::<dialogue::BudgetReached>() => {
                event(
                    job,
                    notify,
                    "Android · budget disponibile insufficiente per una seconda revisione visiva, Verificatore verifica in locale",
                )?;
            }
            Err(error) => return Err(error),
        }
    }
    if project.teacher_approved {
        return Ok(false);
    }
    let saved_experiment = project
        .visual_proof
        .as_ref()
        .and_then(|v| v.experiment.as_ref())
        .filter(|_| project.visual_correction_due());
    let mut student = if let Some(experiment) = saved_experiment
        && !matches!(experiment.proposal.decision, Decision::ServonoProve)
    {
        experiment.proposal.clone()
    } else {
        assess_for_teacher(
            job,
            root,
            client,
            context,
            stop,
            project,
            &proof,
            &project.teacher_guidance(),
        )?
    };
    let mut consulted = false;
    if project.teacher_directive.is_empty() {
        let mode = if job.settings.quality_gpt {
            "qualità"
        } else if !student.question.trim().is_empty() {
            "domanda"
        } else {
            project.teacher_approved = true;
            return Ok(false);
        };
        let evidence = format!(
            "{proof}\nValutazione Verificatore: {}\nEstratto letto dal file: {}\nDomanda Verificatore: {}",
            clip(&student.observation, 600),
            source_excerpt(root, project, &student)?,
            clip(&student.question, 400)
        );
        if !student.question.trim().is_empty() {
            event(
                job,
                notify,
                &format!(
                    "Esecutore · domanda al supervisore · {}",
                    clip(&student.question, 400)
                ),
            )?;
        }
        let key = if mode == "qualità" {
            "quality-final"
        } else {
            "android-question"
        };
        let image = screenshot.filter(|_| mode == "qualità");
        if let Some(pre_edit) = image
            && project.teacher_repairs == 0
            && !job.supervisor_calls.iter().any(|call| call.key == key)
        {
            if let Err(error) = db().and_then(|conn| store_baseline(&conn, &job.id, pre_edit)) {
                event(
                    job,
                    notify,
                    &format!(
                        "Android · archivio privato della cattura iniziale indisponibile · {error}"
                    ),
                )?;
            }
        }
        if mode == "domanda"
            && job.gpt_turns >= job.settings.max_reviews
            && !job.supervisor_calls.iter().any(|call| call.key == key)
        {
            event(
                job,
                notify,
                "Esecutore · domanda facoltativa rinviata per limite di turni",
            )?;
            project.teacher_approved = true;
            return Ok(false);
        }
        let answer = match supervisor_turn_with_image(job, mode, key, &evidence, image, notify) {
            Err(error) if mode == "domanda" && error.is::<dialogue::BudgetReached>() => {
                event(
                    job,
                    notify,
                    "Verificatore · domanda facoltativa rinviata per budget, proseguo con le verifiche locali",
                )?;
                project.teacher_approved = true;
                return Ok(false);
            }
            result => result?,
        };
        if matches!(answer.decision, Decision::Approva)
            && matches!(student.decision, Decision::Approva)
        {
            project.teacher_approved = true;
            return Ok(false);
        }
        project.teacher_directive = answer.feedback;
        job.android_project = Some(project.clone());
        save(job)?;
        student = assess_for_teacher(
            job,
            root,
            client,
            context,
            stop,
            project,
            &proof,
            &project.teacher_guidance(),
        )?;
        consulted = true;
    }
    // An objection carries evidence and is optional under the shared call budget.
    let saved_followup = job
        .supervisor_calls
        .iter()
        .any(|call| call.key == "android-followup");
    if job.settings.dialogue_gpt
        && project.teacher_clarification.is_empty()
        && (saved_followup
            || (project.teacher_repairs == 0
                && !student.question.trim().is_empty()
                && project.can_request_clarification(job, screenshot.is_some())))
    {
        let evidence = format!(
            "Direttiva precedente: {}\nDomanda dell’esecutore: {}\n{}\n{}",
            project.teacher_directive,
            clip(&student.question, 350),
            proof,
            source_excerpt(root, project, &student)?
        );
        event(
            job,
            notify,
            &format!(
                "Esecutore · chiede un chiarimento · {}",
                clip(&student.question, 350)
            ),
        )?;
        match supervisor_turn(job, "domanda", "android-followup", &evidence, notify) {
            Err(error) if error.is::<dialogue::BudgetReached>() => {
                event(
                    job,
                    notify,
                    "Verificatore · chiarimento facoltativo rinviato per budget, proseguo con la verifica della direttiva",
                )?;
            }
            result => {
                let clarification = result?.feedback;
                // Older versions stored only the most recent reply in teacher_directive.
                if saved_followup && project.teacher_directive == clarification {
                    for (key, mode, enabled) in [
                        ("quality-final", "qualità", job.settings.quality_gpt),
                        ("android-question", "domanda", job.settings.dialogue_gpt),
                    ] {
                        if enabled && job.supervisor_calls.iter().any(|call| call.key == key) {
                            project.teacher_directive =
                                supervisor_turn(job, mode, key, "", notify)?.feedback;
                            break;
                        }
                    }
                }
                project.teacher_clarification = clarification;
                job.android_project = Some(project.clone());
                save(job)?;
                student = assess_for_teacher(
                    job,
                    root,
                    client,
                    context,
                    stop,
                    project,
                    &proof,
                    &project.teacher_guidance(),
                )?;
            }
        }
    }
    if project.visual_correction_due() && matches!(student.decision, Decision::ServonoProve) {
        if let Some(experiment) = project
            .visual_proof
            .as_ref()
            .and_then(|v| v.experiment.as_ref())
        {
            student = experiment.proposal.clone();
        } else {
            event(
                job,
                notify,
                "Verificatore · cerca un esperimento locale per verificare il rilievo visivo di GPT",
            )?;
            let proposal = propose_visual_experiment(
                job,
                root,
                client,
                context,
                stop,
                project,
                &proof,
                &student.observation,
            )?;
            project
                .visual_proof
                .as_mut()
                .context("Verdetto visivo assente")?
                .experiment = Some(VisualExperiment {
                proposal: proposal.clone(),
                started_on_revision: None,
            });
            job.android_project = Some(project.clone());
            save(job)?;
            student = proposal;
        }
    }
    event(
        job,
        notify,
        &format!(
            "Esecutore · riscontro alla direttiva · {}",
            clip(&student.observation, 600)
        ),
    )?;
    if project.visual_correction_due() && matches!(student.decision, Decision::Approva) {
        ensure!(
            supported_objection(root, project, &student)?,
            "La correzione visiva richiede una modifica o un'obiezione documentata"
        );
        let objection = format!(
            "{} · {}:{} · {}",
            clip(&student.objection, 450),
            student.path,
            student.first_line,
            clip(&student.quote, 250)
        );
        event(
            job,
            notify,
            &format!("Esecutore · obiezione documentata alla revisione visiva · {objection}"),
        )?;
        if let Some(proof) = &mut project.visual_proof {
            proof.objection = objection;
        }
    }
    match student.decision {
        Decision::Correggi => {
            ensure!(
                project
                    .teacher_repairs
                    .saturating_sub(teacher_repairs_at_start)
                    < REVIEW_REPAIR_LIMIT,
                "Qualità Android ancora da verificare: {}",
                student.observation
            );
            let file = project
                .files
                .iter()
                .find(|file| file.path == student.path)
                .context("Percorso Android non pianificato")?
                .clone();
            let feedback = format!(
                "Direttiva del supervisore: {}\nRiscontro e piano di Stratega: {}",
                project.teacher_guidance(),
                clip(&student.observation, 600)
            );
            let target = workspace_path(root, &file.path)?;
            let before = fs::read_to_string(&target)?;
            if project.visual_correction_due()
                && let Some(experiment) = project
                    .visual_proof
                    .as_mut()
                    .and_then(|v| v.experiment.as_mut())
                && matches!(experiment.proposal.decision, Decision::Correggi)
            {
                let revision = source_revision(&file.path, &before);
                if !experiment.should_write(revision)? {
                    project.teacher_repairs += 1;
                    project.reviewed = false;
                    event(
                        job,
                        notify,
                        "Android · revisione del file cambiata dopo l’avvio dell’esperimento, ricompilo e verifico sul dispositivo",
                    )?;
                    return Ok(true);
                }
                job.android_project = Some(project.clone());
                save(job)?;
            }
            generate(
                job, root, client, context, stop, notify, project, &file, &feedback,
            )?;
            let after = fs::read_to_string(&target)?;
            ensure!(
                source_revision(&file.path, &before) != source_revision(&file.path, &after),
                "Verificatore ha restituito un file invariato per la correzione del supervisore. Serve una nuova revisione verificabile"
            );
            project.teacher_repairs += 1;
            project.reviewed = false;
            Ok(true)
        }
        Decision::Approva if consulted => {
            event(
                job,
                notify,
                "Android · raccolgo una verifica aggiornata prima del giudizio finale di Verificatore",
            )?;
            Ok(true)
        }
        Decision::Approva => {
            project.teacher_approved = true;
            Ok(false)
        }
        Decision::ServonoProve if consulted => {
            event(
                job,
                notify,
                "Android · ripeto build, verifica APK e collaudo disponibile per Verificatore",
            )?;
            Ok(true)
        }
        Decision::ServonoProve => bail!(
            "Qualità Android in attesa di una prova: {}",
            student.observation
        ),
    }
}

pub(super) fn review_sources(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    project: &Project,
) -> Result<Option<ReviewFinding>> {
    event(
        job,
        notify,
        "Verificatore · controlla i percorsi d’uso dell’app Android",
    )?;
    let mut files = project
        .files
        .iter()
        .filter(|file| file.path.ends_with(".java"))
        .collect::<Vec<_>>();
    files.sort_by_key(|file| !file.path.ends_with("/MainActivity.java"));
    let mut sources = String::new();
    let budget = context.window().saturating_mul(2).clamp(6000, 42000);
    for file in files {
        let remaining = budget.saturating_sub(sources.len());
        if remaining < 500 {
            break;
        }
        let source = fs::read_to_string(workspace_path(root, &file.path)?)?;
        sources.push_str(&format!("\n\n{}\n{}", file.path, clip(&source, remaining)));
    }
    let prompt = prompts::fill(
        prompts::ANDROID_SOURCE_REVIEW,
        &[("prompt", &job.prompt), ("sources", &sources)],
    );
    for attempt in 0..3 {
        let correction = if attempt == 0 {
            ""
        } else {
            "\nRestituisci esclusivamente l'oggetto JSON con la decisione; se correggi usa un percorso esistente e la direttiva."
        };
        let raw = ask(
            job,
            Role::Verifier,
            client,
            context,
            stop,
            &format!("{prompt}{correction}"),
        )?;
        if let Ok(review) = parse_object::<ProjectReview>(&raw) {
            match (review.decision, review.path, review.feedback) {
                (Decision::Approva, _, _) => {
                    event(job, notify, "Verificatore · verifica Android · APPROVA")?;
                    return Ok(None);
                }
                (Decision::Correggi, Some(path), Some(feedback))
                    if !feedback.trim().is_empty()
                        && project.files.iter().any(|file| file.path == path) =>
                {
                    let feedback = clip(&feedback, 1600);
                    event(
                        job,
                        notify,
                        &format!(
                            "Verificatore · verifica Android da correggere · {path} · {feedback}"
                        ),
                    )?;
                    return Ok(Some(ReviewFinding {
                        path,
                        feedback,
                        blocks_install: false,
                    }));
                }
                _ => {}
            }
        }
    }
    bail!("Verificatore non ha restituito un esito utilizzabile per la verifica Android")
}
