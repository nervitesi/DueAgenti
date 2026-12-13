use super::*;
use crate::supervisor::{self, Purpose};

#[derive(Debug)]
pub(super) struct BudgetReached(String);
impl std::fmt::Display for BudgetReached {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.write_str(&self.0)
    }
}
impl std::error::Error for BudgetReached {}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct FailedCheck {
    command: String,
    revisions: BTreeSet<BTreeMap<String, u64>>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct QualityBaseline {
    files: BTreeMap<String, u64>,
    observations: BTreeSet<u64>,
}

fn digest(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn file_revisions<'a>(
    root: &Path,
    names: impl Iterator<Item = &'a String>,
) -> Result<BTreeMap<String, u64>> {
    let mut files = BTreeMap::new();
    for name in names {
        if files.contains_key(name) {
            continue;
        }
        let path = workspace_path(root, name)?;
        if path.is_file() {
            let mut file = fs::File::open(path)?;
            let mut hasher = DefaultHasher::new();
            let mut buffer = [0u8; 32768];
            loop {
                let size = file.read(&mut buffer)?;
                if size == 0 {
                    break;
                }
                hasher.write(&buffer[..size]);
            }
            files.insert(name.clone(), hasher.finish());
        }
    }
    Ok(files)
}

impl QualityBaseline {
    pub(super) fn capture(job: &Job, root: &Path) -> Result<Self> {
        Ok(Self {
            files: file_revisions(root, job.artifacts.iter().chain(job.edits.keys()))?,
            observations: job.checks.iter().map(digest).collect(),
        })
    }

    pub(super) fn has_fresh_result(&self, job: &Job, root: &Path) -> Result<bool> {
        Ok(
            self.files != file_revisions(root, job.artifacts.iter().chain(job.edits.keys()))?
                || job
                    .checks
                    .iter()
                    .any(|obs| obs.starts_with("OK ") && !self.observations.contains(&digest(obs))),
        )
    }
}

pub(super) fn record_check(job: &mut Job, root: &Path, command: &str, success: bool) -> Result<()> {
    if success {
        if job
            .failed_check
            .as_ref()
            .is_some_and(|f| f.command == command)
        {
            job.failed_check = None;
        }
        return Ok(());
    }
    let snapshot = file_revisions(root, job.edits.keys())?;
    if !job
        .failed_check
        .as_ref()
        .is_some_and(|f| f.command == command)
    {
        job.failed_check = Some(FailedCheck {
            command: command.into(),
            revisions: BTreeSet::new(),
        });
    }
    if let Some(check) = &mut job.failed_check {
        check.revisions.insert(snapshot);
    }
    Ok(())
}

pub(super) fn failed_command(job: &Job) -> Option<&str> {
    job.failed_check.as_ref().map(|f| f.command.as_str())
}

pub(super) fn verified_repairs(job: &Job) -> Option<usize> {
    job.failed_check
        .as_ref()
        .map(|f| f.revisions.len().saturating_sub(1))
}

pub(super) fn reset_failed_revisions(job: &mut Job, root: &Path) -> Result<()> {
    if let Some(previous) = job.failed_check.take() {
        record_check(job, root, &previous.command, false)?;
    }
    Ok(())
}

#[derive(Clone, Deserialize, Serialize)]
pub struct SupervisorCall {
    pub key: String,
    pub mode: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    question: String,
    pub tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    reply: Option<Review>,
    // Older checkpoints need their immediately adjacent log events to distinguish pre-send failures.
    #[serde(default)]
    tracks_connect_errors: bool,
}

const RESPONSES_URL: &str = "https://api.openai.com/v1/responses";

pub(super) fn known_unsent(error: &anyhow::Error) -> bool {
    error.downcast_ref::<roles::NotSent>().is_some()
        || error.downcast_ref::<reqwest::Error>().is_some_and(|e| {
            e.is_connect() && e.url().is_some_and(|url| url.as_str() == RESPONSES_URL)
        })
}

fn pending_reservation(job: &Job, key: &str) -> bool {
    job.gpt_turns > 0
        && job.supervisor_calls.last().is_some_and(|c| {
            c.key == key
                && c.tokens.is_none()
                && c.input_tokens.is_none()
                && c.output_tokens.is_none()
                && c.reply.is_none()
        })
}

fn release_reservation(job: &mut Job, key: &str, notify: &impl Fn(&Job, &str)) -> Result<()> {
    ensure!(
        pending_reservation(job, key),
        "La prenotazione GPT è cambiata"
    );
    job.supervisor_calls.pop();
    job.gpt_turns -= 1;
    save(job)?;
    event(
        job,
        notify,
        "GPT · connessione non stabilita prima dell’invio, turno nuovamente disponibile",
    )
}

fn legacy_unsent_quality(job: &Job, reservation: &str, pause: &str) -> bool {
    if job.status != Status::Paused
        || !pending_reservation(job, "quality-final")
        || !job
            .supervisor_calls
            .last()
            .is_some_and(|c| !c.tracks_connect_errors && c.mode == "qualità")
    {
        return false;
    }
    let announcement = format!(
        "GPT · direttiva {} dopo qualità · qualità · pacchetto ",
        job.gpt_turns
    );
    let bytes = reservation
        .strip_prefix(&announcement)
        .and_then(|s| s.strip_suffix(" byte"));
    bytes
        .and_then(|n| n.parse::<usize>().ok())
        .is_some_and(|n| n > 0)
        && pause
            == format!(
                "In pausa · error sending request for url ({RESPONSES_URL}): client error (Connect): operation timed out"
            )
}

pub(super) fn recover_legacy_connect_timeout(
    job: &mut Job,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    if job.status != Status::Paused
        || !pending_reservation(job, "quality-final")
        || job
            .supervisor_calls
            .last()
            .is_some_and(|c| c.tracks_connect_errors)
    {
        return Ok(());
    }
    let conn = db()?;
    let mut query =
        conn.prepare("SELECT message FROM events WHERE job=?1 ORDER BY seq DESC LIMIT 2")?;
    let tail = query
        .query_map([&job.id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if let [pause, reservation] = tail.as_slice()
        && legacy_unsent_quality(job, reservation, pause)
    {
        release_reservation(job, "quality-final", notify)?;
    }
    Ok(())
}

pub(super) fn supervisor_turn(
    job: &mut Job,
    mode: &str,
    key: &str,
    evidence: &str,
    notify: &impl Fn(&Job, &str),
) -> Result<Review> {
    supervisor_turn_with_image(job, mode, key, evidence, None, notify)
}

pub(super) fn supervisor_turn_with_image(
    job: &mut Job,
    mode: &str,
    key: &str,
    evidence: &str,
    image: Option<&Path>,
    notify: &impl Fn(&Job, &str),
) -> Result<Review> {
    match image {
        Some(path) => supervisor_turn_with_images(job, mode, key, evidence, &[path], notify),
        None => supervisor_turn_with_images(job, mode, key, evidence, &[], notify),
    }
}

pub(super) fn supervisor_turn_with_images(
    job: &mut Job,
    mode: &str,
    key: &str,
    evidence: &str,
    images: &[&Path],
    notify: &impl Fn(&Job, &str),
) -> Result<Review> {
    ensure!(images.len() <= 2, "Sono previste al massimo due schermate");
    let (purpose, enabled) = match mode {
        "errore" => (Purpose::Error, job.settings.review_gpt),
        "qualità" => (Purpose::Quality, job.settings.quality_gpt),
        "domanda" => (Purpose::Question, job.settings.dialogue_gpt),
        "piano" => (Purpose::Plan, job.settings.plan_gpt),
        "grafica" => (Purpose::Art, job.settings.gpt_art),
        "vettori" => (Purpose::Vectors, job.settings.gpt_vectors),
        "ricerca-piano" => (Purpose::ResearchPlan, job.settings.allow_web),
        "ricerca-sintesi" => (Purpose::ResearchSynthesis, job.settings.allow_web),
        _ => bail!("Modalità supervisore sconosciuta"),
    };
    ensure!(enabled, "Supervisione GPT disattivata per {mode}");
    if let Some(call) = job.supervisor_calls.iter().find(|c| c.key == key) {
        return call.reply.clone().context("Turno GPT già inviato con esito incerto o risposta invalida. Consulta il registro prima di avviare una nuova revisione.");
    }
    let research = mode.starts_with("ricerca-");
    if job.supervisor_calls.len() >= job.settings.max_reviews as usize {
        return Err(BudgetReached("Limite di turni GPT raggiunto".into()).into());
    }
    let routed_role = match mode {
        "errore" | "qualità" | "domanda" => Some(Role::Verifier),
        "piano" => Some(Role::Strategist),
        _ => None,
    }
    .filter(|_| job.settings.roles.is_some());
    let local = routed_role.is_some_and(|r| job.settings.route(r) == Route::Local);
    let model = if let Some(role) = routed_role {
        job.settings.model_for(role).to_owned()
    } else if research {
        research::MODEL.into()
    } else if mode == "vettori" || mode == "grafica" {
        let catalog = chatgpt::models().or_else(|error| {
            if error
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_connect)
            {
                chatgpt::models()
            } else {
                Err(error)
            }
        })?;
        vectors::best_model(&catalog, &job.settings.gpt)?
    } else {
        ensure!(
            !job.settings.gpt.is_empty(),
            "Seleziona il modello GPT per la revisione"
        );
        job.settings.gpt.clone()
    };
    let planned_effort = if research {
        "low".to_owned()
    } else if let Some(role) = routed_role {
        job.settings.reasoning_for(role).api().to_owned()
    } else if job.settings.effort.is_empty() {
        "low".to_owned()
    } else {
        job.settings.effort.clone()
    };
    team::check_request(job, &planned_effort, local)?;
    if !local {
        team::check_model(
            job,
            &model,
            crate::reasoning::Effort::parse(&planned_effort),
        )?;
    }
    let mut instructions = supervisor::instructions(purpose);
    if let Some(role) = routed_role {
        instructions.push_str("\n");
        instructions.push_str(roles::profile(role));
        instructions.push_str(&team::instruction(&job.settings, role));
    }
    if !research && !job.settings.supervisor_guidance.trim().is_empty() {
        instructions.push_str("\nCriteri aggiuntivi dell'utente per la revisione:\n");
        instructions.push_str(&redact(&clip(&job.settings.supervisor_guidance, 1200)));
    }
    let objective = if mode == "errore" { "" } else { &job.prompt };
    let question = if mode == "errore" || research {
        ""
    } else {
        &job.deferred_question
    };
    let receipt = if mode == "errore" || research {
        String::new()
    } else {
        last_receipt(job)
    };
    let evidence = format!("{receipt}{evidence}");
    let packet = supervisor::packet(purpose, &redact(objective), question, &redact(&evidence));
    let estimate = 512_u64
        .saturating_add((packet.len() + instructions.len()).div_ceil(4) as u64)
        .saturating_add(1024 * images.len() as u64)
        .max(
            job.gpt_tokens
                .checked_div(job.gpt_turns.into())
                .unwrap_or(0),
        );
    if !local
        && job.settings.gpt_token_budget != 0
        && job.total_gpt_tokens().saturating_add(estimate) > job.settings.gpt_token_budget
    {
        return Err(BudgetReached(format!(
            "Budget GPT preventivo raggiunto ({} usati, ~{estimate} per il prossimo turno)",
            job.total_gpt_tokens()
        ))
        .into());
    }
    let reviewer = if local {
        None
    } else {
        Some(chatgpt::Reviewer::connect()?)
    };
    if !local {
        job.gpt_turns += 1;
    }
    job.supervisor_calls.push(SupervisorCall {
        key: key.into(),
        mode: mode.into(),
        model: Some(model.clone()),
        question: if mode == "domanda" {
            redact(&clip(
                if question.is_empty() {
                    &evidence
                } else {
                    question
                },
                420,
            ))
        } else {
            String::new()
        },
        tokens: None,
        input_tokens: None,
        output_tokens: None,
        reply: None,
        tracks_connect_errors: true,
    });
    // Persist the reservation before the request. Resuming must never spend the same turn twice.
    save(job)?;
    let reason = job.local_block.as_deref().unwrap_or(mode);
    if mode == "vettori" || mode == "grafica" || research {
        event(job, notify, &format!("GPT · modello per {mode} · {model}"))?;
    }
    event(
        job,
        notify,
        &format!(
            "{} · direttiva {} dopo {reason} · {mode} · pacchetto {} byte",
            if local { "Mac" } else { "GPT" },
            job.supervisor_calls.len(),
            packet.len()
        ),
    )?;
    let effort = planned_effort;
    // In the chat the turn speaks as the role it is routed to, or as GPT for the specialist modes.
    let agent = format!(
        "{} · {}",
        routed_role.map_or("GPT", Role::label),
        match mode {
            "errore" => "direttiva",
            "domanda" => "risposta all'Esecutore",
            other => other,
        }
    );
    let received = if images.is_empty() {
        packet.clone()
    } else {
        format!("{packet}\n[{} schermate]", images.len())
    };
    let (answer, total, input, output) = if let Some(reviewer) = reviewer {
        let ticket = metrics::begin(job, &model, false, mode, &effort)?;
        let turn = chat::begin(job, &agent, false, &model, &instructions, &received)?;
        let response = reviewer.review_with_images(&model, &effort, &packet, &instructions, images);
        turn.finish(response.as_ref().map(|(text, _)| text.as_str()))?;
        if response.as_ref().is_err_and(known_unsent) {
            release_reservation(job, key, notify)?;
        }
        let (answer, usage) = match response {
            Ok(response) => response,
            Err(error) => {
                metrics::failure(job, ticket, &error)?;
                return Err(error);
            }
        };
        job.gpt_tokens += usage.total_tokens;
        if let Some(role) = routed_role {
            *job.role_tokens.entry(role).or_default() += usage.total_tokens;
        }
        metrics::finish(job, ticket, Some(&usage), None, true)?;
        (
            answer,
            usage.total_tokens,
            Some(usage.input_tokens),
            Some(usage.output_tokens),
        )
    } else {
        let mut content = vec![json!({"type":"text","text":packet})];
        for path in images {
            let frame = chatgpt::snapshot_input(path)?;
            content.push(json!({"type":"image_url","image_url":{"url":frame["image_url"]}}));
        }
        let user = if images.is_empty() {
            json!(packet)
        } else {
            json!(content)
        };
        let mut context = roles::context_for(&job.settings, Role::Verifier)?;
        let ticket = metrics::begin(job, &model, true, mode, "maximum")?;
        let turn = chat::begin(job, &agent, true, &model, &instructions, &received)?;
        let result = provider::generate_reply(
            &provider::client()?,
            &job.settings.base,
            &model,
            &mut context,
            &[
                json!({"role":"system","content":instructions}),
                json!({"role":"user","content":user}),
            ],
        );
        turn.finish(result.as_ref().map(|(text, _)| text.as_str()))?;
        if result.is_err() {
            job.supervisor_calls.pop();
            save(job)?;
        }
        let (answer, total) = match result {
            Ok(response) => response,
            Err(error) => {
                metrics::failure(job, ticket, &error)?;
                return Err(error);
            }
        };
        job.local_tokens += total;
        metrics::finish(job, ticket, None, Some(total), true)?;
        (answer, total, None, None)
    };
    let call = job
        .supervisor_calls
        .last_mut()
        .context("Intervento assente")?;
    call.tokens = Some(total);
    call.input_tokens = input;
    call.output_tokens = output;
    let verdict = parse::<Review>(&answer).and_then(|mut review| {
        ensure!(
            !review.feedback.trim().is_empty(),
            "Verdetto GPT senza motivazione"
        );
        ensure!(
            mode != "errore" || !matches!(review.decision, Decision::Approva),
            "Serve una direttiva o una richiesta di prove per l'errore"
        );
        ensure!(
            mode != "piano" || matches!(review.decision, Decision::Approva),
            "GPT non ha consegnato un piano utilizzabile"
        );
        if mode == "grafica" || mode == "vettori" || research {
            let limit = match mode {
                "vettori" => 32_000,
                "grafica" => 18_000,
                _ => 9_000,
            };
            ensure!(
                matches!(review.decision, Decision::Approva) && review.feedback.len() <= limit,
                "Risposta strutturata GPT troppo lunga o non utilizzabile"
            );
            review.feedback = redact(&review.feedback);
        } else {
            review.feedback = redact(&clip(&review.feedback, 1800));
        }
        Ok(review)
    });
    call.reply = verdict.as_ref().ok().cloned();
    save(job)?;
    event(
        job,
        notify,
        &format!(
            "{} · {mode} · {model} · {total} token",
            if local { "Mac" } else { "GPT" }
        ),
    )?;
    if mode == "vettori" {
        event(
            job,
            notify,
            &format!("GPT · disegni vettoriali ricevuti da {model}"),
        )?;
    } else if !research {
        event(
            job,
            notify,
            &format!("{} · {answer}", if local { "Mac" } else { "GPT" }),
        )?;
    }
    verdict.context("Formato del verdetto GPT non valido")
}

const PLAN_KEY: &str = "plan-before-execution";

pub(super) fn plan_before_execution(
    job: &mut Job,
    android: bool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    let reserved_for_review = u32::from(job.settings.quality_gpt);
    if !job.supervisor_calls.iter().any(|call| call.key == PLAN_KEY)
        && job.settings.max_reviews.saturating_sub(job.gpt_turns) <= reserved_for_review
    {
        return event(
            job,
            notify,
            "Piano GPT saltato per conservare il turno di revisione",
        );
    }
    let capabilities = format!(
        "Il lavoratore può leggere e scrivere file nella cartella di lavoro. Terminale: {}. Web: {}. Flusso Android dedicato: {}. Gli asset originali vanno progettati nei formati compatibili con il progetto. Indica quali prove richiedono un dispositivo o un'anteprima.",
        job.settings.allow_process, job.settings.allow_web, android
    );
    job.status = "Pianificazione con GPT".into();
    save(job)?;
    match supervisor_turn(job, "piano", PLAN_KEY, &capabilities, notify) {
        Ok(_) => Ok(()),
        Err(error) if error.is::<BudgetReached>() => {
            event(job, notify, &format!("Piano GPT saltato · {error}"))
        }
        Err(error) => Err(error),
    }
}

pub(super) fn planning_brief(job: &Job) -> String {
    if !job.strategy.is_empty() {
        return job.strategy.clone();
    }
    job.supervisor_calls
        .iter()
        .find(|call| call.key == PLAN_KEY)
        .and_then(|call| call.reply.as_ref())
        .map(|reply| format!("Piano iniziale GPT. Seguilo entro i vincoli dell'incarico e verifica le prove richieste.\n{}", reply.feedback))
        .unwrap_or_default()
}

fn last_receipt(job: &Job) -> String {
    let calls = &job.supervisor_calls;
    let question = calls
        .iter()
        .rposition(|c| c.mode == "domanda" && c.reply.is_some());
    let quality = calls
        .iter()
        .rposition(|c| c.mode == "qualità" && c.reply.is_some());
    let latest = calls.iter().rposition(|c| c.reply.is_some());
    let indices: BTreeSet<_> = [question, quality, latest].into_iter().flatten().collect();
    let mut receipt = String::new();
    for idx in indices {
        let call = &calls[idx];
        let Some(reply) = &call.reply else { continue };
        let decision = match reply.decision {
            Decision::Approva => "approva",
            Decision::Correggi => "correggi",
            Decision::ServonoProve => "servono_prove",
        };
        receipt.push_str(&format!(
            "Registro DueAgenti · turno GPT {} ({}) già avvenuto. {}Risposta {}: {}\n",
            idx + 1,
            call.mode,
            if call.question.is_empty() {
                String::new()
            } else {
                format!("Domanda registrata: {} · ", clip(&call.question, 220))
            },
            decision,
            clip(&reply.feedback, 300)
        ));
    }
    receipt
}

pub(super) fn file_sample(root: &Path, name: &str) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    let path = workspace_path(root, name).ok()?;
    let mut file = fs::File::open(&path).ok()?;
    let size = file.metadata().ok()?.len();
    let mut head = vec![0; size.min(2048) as usize];
    file.read_exact(&mut head).ok()?;
    let prefix = match std::str::from_utf8(&head) {
        Ok(s) if !s.contains('\0') => s,
        Err(e) if e.error_len().is_none() && size > 2048 => {
            std::str::from_utf8(&head[..e.valid_up_to()]).ok()?
        }
        _ => return Some(format!("Artefatto binario {name} · {size} byte")),
    };
    if size <= 2048 {
        return Some(format!(
            "FILE VERIFICATO {name} · {size} byte · integrale\n{prefix}\nFINE FILE VERIFICATO"
        ));
    }
    file.seek(SeekFrom::End(-640)).ok()?;
    let mut tail = vec![0; 640];
    file.read_exact(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail);
    Some(format!(
        "FILE VERIFICATO {name} · estratti di {size} byte\n{}\n[… parte centrale omessa …]\n{tail}\nFINE FILE VERIFICATO",
        &prefix[..prefix.floor_char_boundary(1152.min(prefix.len()))]
    ))
}

/// Reopen the delivered or locally inspected file instead of sending a truncated transcript of a read.
pub(super) fn checkpoint_evidence(job: &Job, root: &Path, point: &Milestone) -> String {
    let mut parts = vec![format!(
        "Criteri: {}",
        clip(&point.criteria.join(", "), 350)
    )];
    let reads = job
        .checks
        .iter()
        .rev()
        .filter_map(|c| c.lines().next()?.strip_prefix("ESTRATTO "));
    let mut files = BTreeSet::new();
    for name in job.artifacts.iter().rev().map(String::as_str).chain(reads) {
        if files.contains(name) {
            continue;
        }
        if let Some(sample) = file_sample(root, name) {
            files.insert(name);
            parts.push(sample);
        }
        if files.len() == 2 {
            break;
        }
    }
    let mut seen = BTreeSet::new();
    for check in job.checks.iter().rev() {
        let header = check.lines().next().unwrap_or("");
        if header
            .strip_prefix("ESTRATTO ")
            .is_some_and(|name| files.contains(name))
        {
            continue;
        }
        let kind = header
            .split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" ");
        if seen.insert(kind) {
            parts.push(clip(check, 350));
        }
        if seen.len() == 3 {
            break;
        }
    }
    parts.extend(job.reviewed_points.iter().map(|prior| clip(prior, 250)));
    redact(&parts.join("\n"))
}

pub(super) fn quality_preview(
    job: &Job,
    root: &Path,
) -> Result<Option<(String, tempfile::NamedTempFile)>> {
    for name in job.artifacts.iter().rev() {
        if !Path::new(name)
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("png"))
        {
            continue;
        }
        let path = workspace_path(root, name)?;
        let Ok(bytes) = chatgpt::snapshot_bytes(&path) else {
            continue;
        };
        if chatgpt::snapshot_thumbnail(&bytes).is_err() {
            continue;
        }
        let mut file = tempfile::NamedTempFile::new()?;
        std::io::Write::write_all(&mut file, &bytes)?;
        return Ok(Some((name.clone(), file)));
    }
    Ok(None)
}

pub(super) fn local_guidance(job: &Job) -> String {
    let quality = job
        .supervisor_calls
        .iter()
        .find(|call| call.key == "quality-final")
        .and_then(|call| call.reply.as_ref())
        .filter(|_| job.awaiting_quality_proof)
        .map(|r| r.feedback.as_str())
        .unwrap_or("");
    let receipt = last_receipt(job);
    let planning = planning_brief(job);
    let design = art::brief(job);
    let vectors = vectors::brief(job);
    [
        job.feedback.as_str(),
        quality,
        &job.deferred_question,
        &receipt,
        &planning,
        &design,
        &vectors,
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

pub(super) fn ask_question(
    job: &mut Job,
    root: &Path,
    point: &Milestone,
    question: &str,
    hypothesis: &str,
    notify: &impl Fn(&Job, &str),
) -> Result<String> {
    if !job.settings.dialogue_gpt {
        return Ok("Dialogo GPT disattivato. Prosegui con una verifica locale.".into());
    }
    if question.trim().is_empty() || hypothesis.trim().is_empty() || job.checks.is_empty() {
        return Ok("Raccogli una prova locale. Indica domanda, ipotesi e prova pertinente.".into());
    }
    let rust_compiled = job.checks.iter().any(|c| {
        c.starts_with("OK COMANDO cargo build")
            || c.starts_with("OK COMANDO cargo test")
            || c.starts_with("OK COMANDO cargo check")
    });
    if job.failed_check.is_some()
        || !job.rust_diagnostic.is_empty()
        || (needs_rust_repair_evidence(job, root) && !rust_compiled)
    {
        return Ok("Controllo locale fallito. Applica una correzione e ripeti il controllo. Il coordinatore gestisce la richiesta di aiuto sul blocco.".into());
    }
    let content = redact(&format!(
        "{}\nIpotesi di Esecutore: {}",
        clip(question, 300),
        clip(hypothesis, 350)
    ));
    let evidence = checkpoint_evidence(job, root, point);
    let observation = digest((&evidence, job.current));
    if job.requested_observation == Some(observation) {
        return Ok("GPT ha chiesto una prova. Esegui un controllo aggiuntivo o apri la fonte pertinente prima di rispondere.".into());
    }
    let key = format!(
        "question-{}-{:x}",
        job.current,
        digest((&content, &evidence))
    );
    job.deferred_question = content.clone();
    event(
        job,
        notify,
        &format!("Esecutore · domanda al supervisore · {content}"),
    )?;
    let reserve = u32::from(
        job.settings.quality_gpt
            && !job
                .supervisor_calls
                .iter()
                .any(|c| c.key == "quality-final"),
    );
    if job.gpt_turns.saturating_add(reserve) >= job.settings.max_reviews
        && !job.supervisor_calls.iter().any(|c| c.key == key)
    {
        save(job)?;
        return Ok("Domanda registrata. I turni disponibili sono già impegnati. Prosegui con una verifica locale e riporta la conclusione.".into());
    }
    let review = match supervisor_turn(job, "domanda", &key, &evidence, notify) {
        Ok(reply) => reply,
        Err(error) if error.is::<BudgetReached>() => {
            save(job)?;
            event(
                job,
                notify,
                &format!("Esecutore · continua con il modello assegnato · {error}"),
            )?;
            return Ok(
                "Domanda registrata. Il budget disponibile richiede una verifica locale.".into(),
            );
        }
        Err(error) => return Err(error),
    };
    job.deferred_question.clear();
    job.requested_observation =
        matches!(review.decision, Decision::ServonoProve).then_some(observation);
    job.feedback_from_gpt = true;
    job.feedback = review.feedback.clone();
    save(job)?;
    Ok(format!(
        "Risposta del supervisore: {}\nVerifica in locale. Se hai prove contrarie, riportale con la prossima domanda.",
        review.feedback
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(root: &Path) -> Job {
        let settings = serde_json::from_value(json!({
            "workspace":root, "base":"", "qwen":"local", "gpt":"teacher",
            "effort":"low", "max_reviews":2, "allow_process":false, "allow_web":false,
            "quality_gpt":true, "dialogue_gpt":true
        }))
        .unwrap();
        Job::new("Confronta le ipotesi".into(), settings)
    }

    #[test]
    fn a_turn_of_the_verifier_on_the_mac_is_recorded_in_the_chat() {
        use std::io::{BufRead, BufReader, Read, Write};
        test_storage();
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        // The catalog for the context window, then the verdict.
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let Ok(mut socket) = stream else { break };
                let mut input = BufReader::new(&mut socket);
                let (mut first, mut length) = (String::new(), 0);
                loop {
                    let mut header = String::new();
                    if input.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                    if first.is_empty() {
                        first.clone_from(&header);
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = input.read_exact(&mut body);
                let reply = if first.starts_with("GET") {
                    json!({"data":[{"id":"local","meta":{"n_ctx":65536}}]})
                } else {
                    json!({"choices":[{"message":{"content":r#"{"decision":"approva","feedback":"Il totale torna"}"#}}],"usage":{"total_tokens":40}})
                };
                let body = reply.to_string();
                let _ = write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let mut job = job(root.path());
        job.settings.base = base;
        job.settings.roles = Some([(Role::Verifier, Route::Local)].into());
        let review = supervisor_turn(
            &mut job,
            "domanda",
            "chat-domanda",
            "Il totale è 59/110?",
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(review.feedback, "Il totale torna");
        let turns = chat::messages(&job.id, 0).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(
            (
                turns[0].agent.as_str(),
                turns[0].place.as_str(),
                turns[0].model.as_str()
            ),
            ("Verificatore · risposta all'Esecutore", "Mac", "local")
        );
        assert!(turns[0].received.contains("Il totale è 59/110?"));
        assert!(turns[0].reply.contains("Il totale torna") && !turns[0].instructions.is_empty());
    }

    #[test]
    fn supervisor_receives_whole_observed_text_before_finish_and_reads_the_real_receipt() {
        let root = tempfile::tempdir().unwrap();
        let mut job = job(root.path());
        let point = Milestone {
            goal: "calcolo".into(),
            criteria: vec!["verificare il totale".into()],
        };
        let content = format!("{}\nRisultato 59/110\n", "misure ".repeat(200));
        fs::write(root.path().join("analisi.txt"), &content).unwrap();
        job.edits.insert("analisi.txt".into(), "bozza".into());
        job.checks
            .push("ESTRATTO analisi.txt\nvecchio estratto breve".into());
        let before = checkpoint_evidence(&job, root.path(), &point);
        assert!(before.contains(&content));
        assert!(!before.contains("vecchio estratto"));
        job.artifacts.push("analisi.txt".into());
        let after = checkpoint_evidence(&job, root.path(), &point);
        assert_eq!(after.matches("Risultato 59/110").count(), 1);
        job.supervisor_calls.push(SupervisorCall {
            model: None,
            key: "k".into(),
            mode: "domanda".into(),
            question: "Somma ponderata?".into(),
            tokens: Some(90),
            input_tokens: Some(70),
            output_tokens: Some(20),
            reply: Some(Review {
                decision: Decision::Approva,
                feedback: "Controlla il denominatore".into(),
            }),
            tracks_connect_errors: true,
        });
        let receipt = last_receipt(&job);
        assert!(
            receipt.contains("turno GPT 1")
                && receipt.contains("Somma ponderata?")
                && receipt.contains("approva")
        );
        assert!(local_guidance(&job).contains(&receipt));
        let mut quality = job.supervisor_calls[0].clone();
        quality.mode = "qualità".into();
        quality.question.clear();
        job.supervisor_calls.push(quality);
        let receipt = local_guidance(&job);
        assert!(receipt.find("turno GPT 1").unwrap() < receipt.find("turno GPT 2").unwrap());
        fs::write(
            root.path().join("analisi.txt"),
            format!("inizio{}fine", "d".repeat(3000)),
        )
        .unwrap();
        let sample = file_sample(root.path(), "analisi.txt").unwrap();
        assert!(
            sample.contains("parte centrale omessa")
                && sample.contains("inizio")
                && sample.contains("fine")
        );
    }

    #[test]
    fn equal_write_preserves_evidence_and_different_tail_invalidates_it() {
        let root = tempfile::tempdir().unwrap();
        let mut job = job(root.path());
        let data = format!("{}X", "z".repeat(20000));
        let path = "res.txt";
        fs::write(root.path().join(path), &data).unwrap();
        let stop = AtomicBool::new(false);
        let check = "ESTRATTO res.txt\nprova".to_owned();
        job.checks.push(check.clone());
        let action =
            parse_action(&json!({"action":"write","path":path,"body":data}).to_string()).unwrap();
        let outcome = execute(&mut job, root.path(), action, &stop).unwrap();
        assert!(outcome.contains("FINISH res.txt"));
        assert_eq!(job.checks, [check]);
        assert!(job.edits.is_empty());
        let revised = format!("{}Y", "z".repeat(20000));
        let action = Action::Write {
            path: path.into(),
            content: revised.clone(),
        };
        execute(&mut job, root.path(), action, &stop).unwrap();
        assert!(job.checks.is_empty());
        assert_eq!(fs::read_to_string(root.path().join(path)).unwrap(), revised);
    }

    #[test]
    fn identical_rechecks_and_unrelated_success_never_unlock_a_compile_question() {
        let root = tempfile::tempdir().unwrap();
        let mut job = job(root.path());
        let point = Milestone {
            goal: "Verifica".into(),
            criteria: vec!["prova".into()],
        };
        job.checks.push("ERRORE test".into());
        job.edits.insert("app.py".into(), String::new());
        for source in ["a", "a", "b", "b"] {
            fs::write(root.path().join("app.py"), source).unwrap();
            record_check(&mut job, root.path(), "check app", false).unwrap();
        }
        record_check(&mut job, root.path(), "version", true).unwrap();
        assert_eq!(verified_repairs(&job), Some(1));
        let outcome = ask_question(
            &mut job,
            root.path(),
            &point,
            "Come risolvo?",
            "Ipotesi A",
            &|_, _| {},
        )
        .unwrap();
        assert!(outcome.contains("Controllo locale fallito"));
        assert!(job.supervisor_calls.is_empty());
        fs::write(root.path().join("app.py"), "c").unwrap();
        record_check(&mut job, root.path(), "check app", false).unwrap();
        assert_eq!(verified_repairs(&job), Some(2));
    }

    #[test]
    fn quality_requires_a_new_artifact_revision_or_new_successful_evidence() {
        let root = tempfile::tempdir().unwrap();
        let mut job = job(root.path());
        job.artifacts.push("result.md".into());
        fs::write(root.path().join("result.md"), "primo").unwrap();
        job.checks.push("OK prova iniziale".into());
        let baseline = QualityBaseline::capture(&job, root.path()).unwrap();
        job.checks.push("OK prova iniziale".into());
        assert!(!baseline.has_fresh_result(&job, root.path()).unwrap());
        job.checks.push("OK prova alternativa".into());
        assert!(baseline.has_fresh_result(&job, root.path()).unwrap());
        job.checks.clear();
        fs::write(root.path().join("result.md"), "secondo").unwrap();
        assert!(baseline.has_fresh_result(&job, root.path()).unwrap());
    }

    #[test]
    fn legacy_recovery_requires_the_last_unanswered_quality_reservation_and_exact_connect_failure()
    {
        let root = tempfile::tempdir().unwrap();
        let mut job = job(root.path());
        job.status = Status::Paused;
        job.gpt_turns = 1;
        let call: SupervisorCall =
            serde_json::from_value(json!({"key":"quality-final","mode":"qualità"})).unwrap();
        job.supervisor_calls.push(call);
        let reserved = "GPT · direttiva 1 dopo qualità · qualità · pacchetto 2297 byte";
        let prefix =
            "In pausa · error sending request for url (https://api.openai.com/v1/responses): ";
        let connect = format!("{prefix}client error (Connect): operation timed out");
        assert!(legacy_unsent_quality(&job, reserved, &connect));
        for other in [
            "operation timed out",
            "connection reset by peer",
            "stream ended before message completed",
            "client error (SendRequest): operation timed out",
        ] {
            assert!(!legacy_unsent_quality(
                &job,
                reserved,
                &format!("{prefix}{other}")
            ));
        }
        assert!(!legacy_unsent_quality(
            &job,
            "GPT · consumo · qualità · 23 totali",
            &connect
        ));
        assert!(!legacy_unsent_quality(
            &job,
            &reserved.replace("direttiva 1", "direttiva 2"),
            &connect
        ));
        job.supervisor_calls[0].key = "android-followup".into();
        assert!(!legacy_unsent_quality(&job, reserved, &connect));
        job.supervisor_calls[0].key = "quality-final".into();
        job.supervisor_calls[0].tracks_connect_errors = true;
        assert!(!legacy_unsent_quality(&job, reserved, &connect));
        job.supervisor_calls[0].tracks_connect_errors = false;
        job.supervisor_calls[0].tokens = Some(0);
        assert!(!legacy_unsent_quality(&job, reserved, &connect));
    }

    #[test]
    fn connected_request_timing_out_before_the_response_has_an_uncertain_outcome() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        // The socket accepts the connection but returns no HTTP response while this request runs.
        let error = client
            .post(format!("http://{address}"))
            .timeout(Duration::from_millis(150))
            .send()
            .unwrap_err()
            .with_url(RESPONSES_URL.parse().unwrap());
        assert!(error.is_timeout());
        assert!(!known_unsent(&error.into()));
        drop(listener);
        let error = client
            .post(format!("http://{address}"))
            .timeout(Duration::from_secs(5))
            .send()
            .unwrap_err()
            .with_url(RESPONSES_URL.parse().unwrap());
        assert!(error.is_connect());
        assert!(known_unsent(&error.into()));
    }

    #[test]
    fn saved_reply_is_idempotent_even_after_exhausting_budget() {
        let root = tempfile::tempdir().unwrap();
        let mut job = job(root.path());
        job.gpt_turns = 2;
        job.supervisor_calls.push(SupervisorCall {
            model: None,
            key: "quality-final".into(),
            mode: "qualità".into(),
            question: String::new(),
            tokens: Some(20),
            input_tokens: Some(12),
            output_tokens: Some(8),
            reply: Some(Review {
                decision: Decision::ServonoProve,
                feedback: "Confronta i casi".into(),
            }),
            tracks_connect_errors: true,
        });
        let persisted = serde_json::to_string(&job).unwrap();
        let mut restored: Job = serde_json::from_str(&persisted).unwrap();
        let result =
            supervisor_turn(&mut restored, "qualità", "quality-final", "", &|_, _| {}).unwrap();
        assert_eq!(result.feedback, "Confronta i casi");
        assert_eq!(restored.gpt_turns, 2);
        restored.supervisor_calls[0].reply = None;
        let error = supervisor_turn(&mut restored, "qualità", "quality-final", "", &|_, _| {})
            .err()
            .unwrap();
        assert!(error.to_string().contains("incerto"));
    }
}
