//! One leased coordinator: durable requests, bounded turns and a quiet waiting state.
use super::*;
use protocol::{Contribution, Kind};
use scheduler::{Cause, Priority as TurnPriority, Seat, active, preferred};
use voices::{ResolvedVoice, VoiceId};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentStatus {
    Prepared,
    InFlight,
    Received,
    Applied,
    FailedSafe,
    Uncertain,
    Superseded,
    Abandoned,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    Model {
        voice: ResolvedVoice,
        messages: Vec<Value>,
    },
    Tool {
        voice: ResolvedVoice,
        action: Value,
    },
}
fn first_revision() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Intent {
    pub id: String,
    pub attempt: u32,
    #[serde(default = "first_revision")]
    pub goal_revision: u32,
    #[serde(default)]
    pub thread_id: String,
    pub created_ms: u64,
    pub input_sha256: String,
    pub status: IntentStatus,
    pub request: Request,
    pub response: Option<String>,
    #[serde(default)]
    pub receipt_sha256: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub usage_index: Option<usize>,
    #[serde(default)]
    pub turn_priority: TurnPriority,
    pub error: Option<String>,
}

pub(in crate::engine) fn run(
    job: &mut Job,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    simulation::validate(job)?;
    if let Some(scenario) = job
        .settings
        .piazza
        .as_ref()
        .and_then(|c| c.simulation.clone())
    {
        return run_with(
            job,
            stop,
            notify,
            &mut simulation::Fixture { stop, scenario },
        );
    }
    run_with(job, stop, notify, &mut roles::LiveTransport)
}

pub(super) fn archive(intent: &mut Intent) {
    if let Request::Model { messages, .. } = &mut intent.request {
        messages.clear();
    }
    if let Request::Tool { action, .. } = &mut intent.request
        && (action["action"] == "write" || action["action"] == "edit")
    {
        *action = json!({"action":action["action"],"path":action["path"],"original_input_sha256":intent.input_sha256});
    }
    intent.response = None;
    intent.archived = true;
}

fn attend(job: &mut Job, id: VoiceId) {
    let Some(state) = job.piazza.as_ref() else {
        return;
    };
    let (thread, seq) = (state.current_thread.clone(), state.seq);
    scheduler::attend(
        job,
        id,
        &thread,
        Cause {
            id: None,
            seq,
            priority: TurnPriority::Discussion,
        },
    );
}
fn retry_turn(job: &mut Job, voice: &ResolvedVoice, thread: &str) {
    let seq = job.piazza.as_ref().unwrap().seq;
    scheduler::attend(
        job,
        voice.id,
        thread,
        Cause {
            id: None,
            seq,
            priority: TurnPriority::Discussion,
        },
    );
}
fn receive_humans(job: &mut Job) -> Result<usize> {
    let messages = inbox::drain(job)?;
    for event in &messages {
        if job.piazza.as_ref().is_some_and(|s| {
            s.closed
                || s.threads
                    .get(&event.contribution.thread_id)
                    .is_none_or(|t| t.closed)
        }) {
            continue;
        }
        // A named disabled/unavailable voice is recorded, never silently replaced by all agents.
        if event.contribution.recipients.is_empty()
            || event.contribution.recipients.iter().any(|r| r == "all")
        {
            if let Some(id) = preferred(job) {
                scheduler::attend(
                    job,
                    id,
                    &event.contribution.thread_id,
                    Cause {
                        id: Some(&event.event_id),
                        seq: event.seq,
                        priority: TurnPriority::Human,
                    },
                );
            }
        } else {
            for recipient in &event.contribution.recipients {
                scheduler::attend(
                    job,
                    VoiceId::parse(recipient)?,
                    &event.contribution.thread_id,
                    Cause {
                        id: Some(&event.event_id),
                        seq: event.seq,
                        priority: TurnPriority::Human,
                    },
                );
            }
        }
    }
    if !messages.is_empty() {
        save(job)?;
    }
    Ok(messages.len())
}

fn materials(
    job: &Job,
    voice: &ResolvedVoice,
    seat: &Seat,
    transport: &mut impl roles::Transport,
    probes: &mut routing::ProbeCache,
) -> Result<Vec<Value>> {
    let metadata = routing::probe(job, voice, transport, probes);
    materials::compose(
        job,
        voice,
        seat,
        metadata.as_ref().ok().copied().flatten(),
        metadata.is_ok(),
    )
}

#[cfg(test)]
fn prepare(job: &mut Job, request: Request, thread: &str) -> Result<String> {
    prepare_turn(job, request, thread, TurnPriority::Discussion)
}
fn prepare_turn(
    job: &mut Job,
    request: Request,
    thread: &str,
    priority: TurnPriority,
) -> Result<String> {
    let id = stage_for(job, request, thread)?;
    job.piazza
        .as_mut()
        .unwrap()
        .intents
        .get_mut(&id)
        .unwrap()
        .turn_priority = priority;
    save(job)?;
    Ok(id)
}
fn stage_for(job: &mut Job, request: Request, thread: &str) -> Result<String> {
    let id = stage(job, request)?;
    job.piazza
        .as_mut()
        .unwrap()
        .intents
        .get_mut(&id)
        .unwrap()
        .thread_id = thread.into();
    Ok(id)
}
pub(super) fn stage(job: &mut Job, request: Request) -> Result<String> {
    let state = job.piazza.as_mut().context("Stanza assente")?;
    let id = format!("intent-{}", state.intents.len() + 1);
    let intent = Intent {
        id: id.clone(),
        attempt: 1,
        goal_revision: state.goal_revision,
        thread_id: state.current_thread.clone(),
        created_ms: checkpoints::now_ms(),
        input_sha256: inbox::digest(&request)?,
        status: IntentStatus::Prepared,
        request,
        response: None,
        receipt_sha256: None,
        archived: false,
        cancelled: false,
        usage_index: None,
        turn_priority: TurnPriority::Discussion,
        error: None,
    };
    state.intents.insert(id.clone(), intent);
    Ok(id)
}

fn wait(job: &mut Job, reason: &str, notify: &impl Fn(&Job, &str)) -> Result<()> {
    job.piazza.as_mut().context("Stanza assente")?.waiting = true;
    job.status = Status::Paused;
    job.piazza.as_mut().unwrap().summary = format!(
        "Piazza in ascolto · {reason}\nEsito dell’obiettivo non certificato. Messaggi e prove restano disponibili."
    );
    save(job)?;
    event(job, notify, &job.piazza.as_ref().unwrap().summary)
}

pub(super) fn run_with(
    job: &mut Job,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    transport: &mut impl roles::Transport,
) -> Result<()> {
    simulation::validate(job)?;
    ensure!(
        simulation::is(job) == transport.isolated_simulation(),
        "Trasporto simulato e incarico reale non sono intercambiabili"
    );
    ensure!(
        job.settings.mode == WorkMode::Piazza,
        "Percorso riservato alla Piazza"
    );
    ensure!(
        !job.planning_only,
        "Un’analisi non può partire come un incarico Piazza"
    );
    ensure!(
        job.active_process.is_none(),
        "Processo con esito incerto: riconcilia prima di riprendere"
    );
    ensure!(
        job.status != Status::Completed,
        "L’incarico è già completato"
    );
    ensure!(!job.prompt.trim().is_empty(), "Inserisci un argomento");
    ensure_writable_job(job)?;
    let config = job
        .settings
        .piazza
        .clone()
        .context("Configura e approva le voci della Piazza")?;
    job.piazza
        .get_or_insert_with(|| protocol::State::first(&job.prompt));
    let first = job.piazza.as_ref().unwrap().seq == 0;
    let untouched = job.piazza.as_ref().unwrap().intents.is_empty();
    if first {
        let c = Contribution::comment(&job.prompt, &job.piazza.as_ref().unwrap().current_thread);
        events::human(job, "initial-mandate", "initial-task", c)?;
    }
    let incoming = receive_humans(job)?;
    if job.piazza.as_ref().unwrap().closed {
        return wait(
            job,
            "stanza chiusa dall’utente; riapri un argomento per continuare",
            notify,
        );
    }
    // A resumed quiet room does not spend even one model turn without new input.
    let state = job.piazza.as_ref().unwrap();
    let has_pending = state.intents.values().any(|i| {
        matches!(
            i.status,
            IntentStatus::Prepared
                | IntentStatus::InFlight
                | IntentStatus::Received
                | IntentStatus::Uncertain
        )
    });
    if incoming == 0 && state.waiting && state.attention.is_empty() && !has_pending {
        return Ok(());
    }
    config.validate_job(job)?;
    job.piazza.as_mut().unwrap().waiting = false;
    if first
        && untouched
        && incoming == 0
        && job.piazza.as_ref().unwrap().attention.is_empty()
        && let Some(id) = preferred(job)
    {
        attend(job, id);
        save(job)?;
    }
    let client = provider::client()?;
    // Keep unavailable turns durable, but do not spin or starve other approved voices.
    let mut blocked = std::collections::BTreeSet::new();
    let mut probes = routing::ProbeCache::new();
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        receive_humans(job)?;
        if job.piazza.as_ref().unwrap().closed {
            return wait(
                job,
                "stanza chiusa dall’utente; nessuna certificazione dell’obiettivo",
                notify,
            );
        }
        job.settings
            .piazza
            .as_ref()
            .context("Configurazione assente")?
            .validate_job(job)?;
        let pending = job
            .piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .find(|i| {
                matches!(
                    i.status,
                    IntentStatus::Prepared
                        | IntentStatus::InFlight
                        | IntentStatus::Received
                        | IntentStatus::Uncertain
                )
            })
            .cloned();
        let intent = if let Some(intent) = pending {
            intent
        } else {
            let state = job.piazza.as_mut().unwrap();
            if state.cycles >= config.max_cycles {
                return wait(
                    job,
                    "limite dei turni raggiunto; valuta risultati e limiti",
                    notify,
                );
            }
            if state.attention.is_empty() {
                return wait(job, "nessun intervento utile in coda", notify);
            }
            let mut forced = None;
            if state.no_progress_cycles >= 2
                && !state
                    .attention
                    .iter()
                    .any(|s| s.priority == TurnPriority::Human)
            {
                if !state.escape_attempted && active(job, VoiceId::Inventor) {
                    let state = job.piazza.as_mut().unwrap();
                    state.escape_attempted = true;
                    let thread = state
                        .attention
                        .front()
                        .map_or_else(|| state.current_thread.clone(), |s| s.thread_id.clone());
                    let seq = state.seq;
                    scheduler::attend(
                        job,
                        VoiceId::Inventor,
                        &thread,
                        Cause {
                            id: None,
                            seq,
                            priority: TurnPriority::Risk,
                        },
                    );
                    let state = job.piazza.as_mut().unwrap();
                    if let Some(position) = state
                        .attention
                        .iter()
                        .position(|s| s.voice_id == VoiceId::Inventor && s.thread_id == thread)
                    {
                        forced = state.attention.remove(position);
                    }
                } else {
                    return wait(
                        job,
                        "nessun progresso dimostrato: serve una nuova strada o una prova discriminante",
                        notify,
                    );
                }
            }
            let next = if forced.is_some() {
                forced
            } else if blocked.is_empty() {
                scheduler::next(job)
            } else {
                scheduler::next_except(job, &blocked)
            };
            let Some(seat) = next else {
                return wait(
                    job,
                    "nessuna voce disponibile nei limiti attuali; turni conservati per la ripresa",
                    notify,
                );
            };
            let Some(profile) = job
                .settings
                .piazza
                .as_ref()
                .unwrap()
                .profiles
                .get(&seat.voice_id)
                .filter(|p| p.enabled)
            else {
                continue;
            };
            if job
                .piazza
                .as_ref()
                .unwrap()
                .threads
                .get(&seat.thread_id)
                .is_none_or(|t| t.closed)
            {
                continue;
            }
            let voice = match voices::resolve(job, profile, config.discussion()) {
                Ok(voice) => voice,
                Err(error) => {
                    blocked.insert(seat.voice_id);
                    job.piazza.as_mut().unwrap().attention.push_back(seat);
                    save(job)?;
                    event(job, notify, &format!("Turno conservato: {error:#}"))?;
                    continue;
                }
            };
            let messages = match materials(job, &voice, &seat, transport, &mut probes) {
                Ok(messages) => messages,
                Err(error) => {
                    job.piazza.as_mut().unwrap().attention.push_back(seat);
                    save(job)?;
                    return Err(error);
                }
            };
            let id = prepare_turn(
                job,
                Request::Model { voice, messages },
                &seat.thread_id,
                seat.priority,
            )?;
            job.piazza.as_ref().unwrap().intents[&id].clone()
        };
        ensure!(
            !matches!(
                intent.status,
                IntentStatus::InFlight | IntentStatus::Uncertain
            ),
            "{}: esito incerto. Nessun reinvio automatico; riconcilia la ricevuta prima di continuare",
            intent.id
        );
        ensure!(
            intent.input_sha256 == inbox::digest(&intent.request)?,
            "Impronta della richiesta cambiata"
        );
        let grant_changed = match &intent.request {
            Request::Model { voice, .. } | Request::Tool { voice, .. } => {
                voice.authorize(job).is_err()
            }
        };
        if intent.status == IntentStatus::Prepared && grant_changed {
            let id = match &intent.request {
                Request::Model { voice, .. } | Request::Tool { voice, .. } => voice.id,
            };
            let old = job
                .piazza
                .as_mut()
                .unwrap()
                .intents
                .get_mut(&intent.id)
                .unwrap();
            old.status = IntentStatus::Superseded;
            old.error=Some("Configurazione cambiata prima dell’invio: richiesta sostituita, nessuna azione applicata".into());
            archive(old);
            scheduler::attend(
                job,
                id,
                &intent.thread_id,
                Cause {
                    id: None,
                    seq: job.piazza.as_ref().unwrap().seq,
                    priority: TurnPriority::Discussion,
                },
            );
            save(job)?;
            continue;
        }
        if intent.status == IntentStatus::Received
            && (intent.cancelled
                || intent.goal_revision != job.piazza.as_ref().unwrap().goal_revision
                || grant_changed)
        {
            let raw = payloads::read(job, &intent.id)?;
            let mut updated = job.clone();
            let current = updated.piazza.as_ref().unwrap().current_thread.clone();
            let c = Contribution::observed(
                &format!(
                    "Ricevuta storica {} del mandato r{}, argomento {}. Non applicata: richiesta annullata oppure mandato o consenso cambiato.\n{}",
                    intent.id, intent.goal_revision, intent.thread_id, raw
                ),
                &current,
            );
            let old = updated
                .piazza
                .as_mut()
                .unwrap()
                .intents
                .get_mut(&intent.id)
                .unwrap();
            old.status = IntentStatus::Applied;
            archive(old);
            events::application(&mut updated, &format!("history:{}", intent.id), c)?;
            *job = updated;
            continue;
        }
        match intent.request.clone() {
            Request::Model { voice, messages } => {
                let response = if intent.status == IntentStatus::Received {
                    payloads::read(job, &intent.id)?
                } else {
                    voice.check(job)?;
                    // Availability is checked before generation; only explicitly approved substitutes qualify.
                    let window = match routing::probe(job, &voice, transport, &mut probes) {
                        Ok(window) => window,
                        Err(error) => {
                            let profile =
                                &job.settings.piazza.as_ref().unwrap().profiles[&voice.id];
                            let next = voice.choice_index + 1;
                            let backup = if next <= profile.fallbacks.len() {
                                Some(voices::resolve_choice(
                                    job,
                                    profile,
                                    config.discussion(),
                                    next,
                                )?)
                            } else {
                                None
                            };
                            let packet = if let Some(backup) = backup {
                                let answer_ids = messages
                                    .iter()
                                    .filter(|m| m["role"] == "user")
                                    .filter_map(|m| m["content"].as_str())
                                    .find_map(|s| serde_json::from_str::<Value>(s).ok())
                                    .and_then(|v| {
                                        serde_json::from_value::<Vec<String>>(
                                            v["answer_message_ids"].clone(),
                                        )
                                        .ok()
                                    })
                                    .unwrap_or_default();
                                let seat = Seat {
                                    voice_id: voice.id,
                                    thread_id: intent.thread_id.clone(),
                                    priority: intent.turn_priority,
                                    created_seq: job.piazza.as_ref().unwrap().seq,
                                    messages: answer_ids,
                                };
                                let messages =
                                    materials(job, &backup, &seat, transport, &mut probes)?;
                                Some((backup, messages))
                            } else {
                                None
                            };
                            let old = job
                                .piazza
                                .as_mut()
                                .unwrap()
                                .intents
                                .get_mut(&intent.id)
                                .unwrap();
                            old.status = IntentStatus::FailedSafe;
                            old.error = Some(redact(&format!("{error:#}")));
                            archive(old);
                            if let Some((backup, messages)) = packet {
                                let line = format!(
                                    "{}: {} indisponibile prima dell’invio; sostituto preapprovato {} · {}. Stessi permessi e massimali.",
                                    voice.id.label(),
                                    voice.model,
                                    backup.model,
                                    backup.effort
                                );
                                prepare_turn(
                                    job,
                                    Request::Model {
                                        voice: backup,
                                        messages,
                                    },
                                    &intent.thread_id,
                                    intent.turn_priority,
                                )?;
                                event(job, notify, &line)?;
                            } else {
                                retry_turn(job, &voice, &intent.thread_id);
                                blocked.insert(voice.id);
                                save(job)?;
                                event(
                                    job,
                                    notify,
                                    &format!(
                                        "{} non disponibile, turno conservato senza invio: {error:#}",
                                        voice.id.label()
                                    ),
                                )?;
                            }
                            continue;
                        }
                    };
                    ensure!(
                        !stop.load(Ordering::Relaxed),
                        "Pausa richiesta dopo la lettura del catalogo: nessun invio"
                    );
                    let previous = job.usage.len();
                    let pending = job
                        .piazza
                        .as_mut()
                        .unwrap()
                        .intents
                        .get_mut(&intent.id)
                        .unwrap();
                    pending.status = IntentStatus::InFlight;
                    pending.usage_index = Some(previous);
                    save(job)?;
                    job.status = Status::Working(format!("Piazza · {}", voice.id.label()));
                    event(
                        job,
                        notify,
                        &format!("{} · {} · {}", voice.id.label(), voice.model, voice.effort),
                    )?;
                    let result = roles::reply_voice(
                        job,
                        &voice,
                        &client,
                        &mut provider::LocalContext::new(window),
                        &messages,
                        transport,
                    );
                    match result {
                        Ok(text) => {
                            payloads::received(job, &intent.id, &text)?;
                            payloads::read(job, &intent.id)?
                        }
                        Err(error) => {
                            let safe =
                                job.usage.len() == previous || dialogue::known_unsent(&error);
                            let receipt = job
                                .piazza
                                .as_mut()
                                .unwrap()
                                .intents
                                .get_mut(&intent.id)
                                .unwrap();
                            receipt.status = if safe {
                                IntentStatus::FailedSafe
                            } else {
                                IntentStatus::Uncertain
                            };
                            receipt.error = Some(redact(&format!("{error:#}")));
                            if safe {
                                retry_turn(job, &voice, &intent.thread_id);
                            }
                            save(job)?;
                            return Err(error);
                        }
                    }
                };
                let mut view = job.piazza.as_ref().unwrap().clone();
                if !intent.thread_id.is_empty() {
                    view.current_thread.clone_from(&intent.thread_id);
                }
                let parsed = protocol::parse(&response, &view, &config);
                let contribution = parsed.contribution;
                let action = contribution.requested_action.clone();
                let next = contribution.recipients.clone();
                let kind = contribution.kind;
                let text_hash =
                    inbox::digest(&(&kind, &contribution.text, &contribution.proposal))?;
                // Stage all consequences in a clone: event, cursor, queue and next tool commit atomically.
                let mut updated = job.clone();
                let state = updated.piazza.as_mut().unwrap();
                let novel = kind == Kind::Proposal
                    && contribution.proposal.is_some()
                    && state.proposal_hashes.insert(text_hash);
                state.cycles += 1;
                if intent.turn_priority != TurnPriority::Human {
                    state.nonhuman_turns = state.nonhuman_turns.saturating_add(1);
                }
                state.no_progress_cycles = if novel {
                    0
                } else {
                    state.no_progress_cycles.saturating_add(1)
                };
                state.changes.push(format!(
                    "Turno {} · {:?} · {}",
                    state.cycles,
                    kind,
                    if novel {
                        "proposta nuova, ancora da verificare"
                    } else {
                        "nessuna prova nuova dimostrata"
                    }
                ));
                state.intents.get_mut(&intent.id).unwrap().status = IntentStatus::Applied;
                let rejected = if let Some(action) = action {
                    if let Err(error) =
                        protocol::permitted_action(&voice, &action, config.discussion())
                    {
                        Some(format!("Azione rifiutata: {error:#}"))
                    } else {
                        stage_for(
                            &mut updated,
                            Request::Tool {
                                voice: voice.clone(),
                                action,
                            },
                            &contribution.thread_id,
                        )?;
                        None
                    }
                } else {
                    let seq = updated.piazza.as_ref().unwrap().seq + 1;
                    let source = format!("m{seq}");
                    let priority = if matches!(kind, Kind::Objection | Kind::Correction) {
                        TurnPriority::Risk
                    } else {
                        TurnPriority::Discussion
                    };
                    if kind != Kind::Pass && next.iter().any(|s| s != "all") {
                        for target in next.iter().filter(|s| s.as_str() != "all") {
                            scheduler::attend(
                                &mut updated,
                                VoiceId::parse(target)?,
                                &contribution.thread_id,
                                Cause {
                                    id: Some(&source),
                                    seq,
                                    priority,
                                },
                            );
                        }
                    } else if kind == Kind::Proposal && voice.id != VoiceId::Critic {
                        scheduler::attend(
                            &mut updated,
                            VoiceId::Critic,
                            &contribution.thread_id,
                            Cause {
                                id: Some(&source),
                                seq,
                                priority: TurnPriority::Risk,
                            },
                        );
                    }
                    None
                };
                archive(
                    updated
                        .piazza
                        .as_mut()
                        .unwrap()
                        .intents
                        .get_mut(&intent.id)
                        .unwrap(),
                );
                let saved = events::model(
                    &mut updated,
                    &format!("reply:{}", intent.id),
                    &voice,
                    contribution,
                )?;
                *job = updated;
                let _ = saved; // The same transaction projected this event into the legacy phone/chat view.
                if let Some(error) = parsed.format_error {
                    event(
                        job,
                        notify,
                        &format!("Formato non valido: commento conservato senza azioni · {error}"),
                    )?;
                }
                if let Some(error) = rejected {
                    let c =
                        Contribution::comment(&error, &job.piazza.as_ref().unwrap().current_thread);
                    events::application(job, &format!("rejected:{}", intent.id), c)?;
                }
            }
            Request::Tool { voice, action } => {
                // Tools recheck consent and permissions without reserving another model call.
                voice.authorize(job)?;
                let tool = protocol::permitted_action(&voice, &action, config.discussion())?;
                let output = if intent.status == IntentStatus::Received {
                    payloads::read(job, &intent.id)?
                } else {
                    let root = job.settings.workspace.canonicalize()?;
                    job.piazza
                        .as_mut()
                        .unwrap()
                        .intents
                        .get_mut(&intent.id)
                        .unwrap()
                        .status = IntentStatus::InFlight;
                    save(job)?;
                    let read_only_journal = tool.read_only_journal();
                    match tool.execute(job, &voice, &intent.thread_id, &root, stop) {
                        Ok(output) => {
                            payloads::received(job, &intent.id, &output)?;
                            payloads::read(job, &intent.id)?
                        }
                        Err(error) => {
                            let receipt = job
                                .piazza
                                .as_mut()
                                .unwrap()
                                .intents
                                .get_mut(&intent.id)
                                .unwrap();
                            receipt.status = if read_only_journal {
                                IntentStatus::FailedSafe
                            } else {
                                IntentStatus::Uncertain
                            };
                            receipt.error = Some(redact(&format!("{error:#}")));
                            if read_only_journal {
                                retry_turn(job, &voice, &intent.thread_id);
                                let c = Contribution::comment(
                                    &format!(
                                        "Errore nel richiamo in sola lettura: {error:#}. Nessun originale recuperato, nessuna prova nuova."
                                    ),
                                    &intent.thread_id,
                                );
                                events::application(
                                    job,
                                    &format!("recall-error:{}", intent.id),
                                    c,
                                )?;
                            } else {
                                save(job)?;
                            }
                            return Err(error);
                        }
                    }
                };
                let mut updated = job.clone();
                updated.latest_evidence = redact(&output);
                let state = updated.piazza.as_mut().unwrap();
                let proof = format!("e{}", state.evidence_ids.len() + 1);
                state.evidence_ids.insert(proof.clone());
                let fresh = state
                    .proof_hashes
                    .insert(inbox::digest(&(&action, &output))?);
                if fresh {
                    state.no_progress_cycles = 0;
                }
                state.changes.push(format!(
                    "Strumento {} · {}",
                    intent.id,
                    if fresh {
                        "osservazione nuova, non certificazione"
                    } else {
                        "osservazione ripetuta"
                    }
                ));
                state.intents.get_mut(&intent.id).unwrap().status = IntentStatus::Applied;
                let thread = if intent.thread_id.is_empty() {
                    state.current_thread.clone()
                } else {
                    intent.thread_id.clone()
                };
                let mut contribution = Contribution::observed(&output, &thread);
                contribution.kind = Kind::Evidence;
                contribution.evidence_ids.push(proof);
                contribution.recipients.push(voice.id.key().into());
                let seq = updated.piazza.as_ref().unwrap().seq + 1;
                let source = format!("m{seq}");
                scheduler::attend(
                    &mut updated,
                    voice.id,
                    &thread,
                    Cause {
                        id: Some(&source),
                        seq,
                        priority: TurnPriority::Evidence,
                    },
                );
                archive(
                    updated
                        .piazza
                        .as_mut()
                        .unwrap()
                        .intents
                        .get_mut(&intent.id)
                        .unwrap(),
                );
                events::application(&mut updated, &format!("tool:{}", intent.id), contribution)?;
                *job = updated;
            }
        }
    }
}

#[cfg(test)]
mod tests;
