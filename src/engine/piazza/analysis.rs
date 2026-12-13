//! Optional, visible, one-request team planning. The later task retains the same usage ledger.
use super::*;
use runtime::{IntentStatus, Request};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    pub scope: String,
    pub intent: String,
    pub catalog: Vec<String>,
    pub proposal: Option<String>,
    pub error: String,
    pub applied: bool,
    #[serde(default)]
    pub launched: bool,
}

pub fn prepare(
    prompt: String,
    mut settings: Settings,
    catalog: &[chatgpt::GptModel],
) -> Result<Job> {
    ensure!(settings.mode == WorkMode::Piazza, "Seleziona Piazza");
    ensure!(
        !prompt.trim().is_empty(),
        "Inserisci l’incarico da analizzare"
    );
    let scope = team::scope(&prompt, &settings.workspace, None)?;
    let mut config = settings
        .piazza
        .clone()
        .context("Configura e approva l’Orchestratore come analista")?;
    ensure!(config.schema == 1, "Versione non supportata");
    let profile = config
        .profiles
        .get(&VoiceId::Orchestrator)
        .context("Orchestratore assente")?;
    ensure!(
        profile.enabled && profile.route != Route::Local,
        "L’analista deve essere un Orchestratore ChatGPT abilitato e approvato"
    );
    ensure!(
        catalog.iter().any(|m| m.model == profile.model(&settings)),
        "Il modello scelto per l’analista non è nel catalogo disponibile"
    );
    // This does not grant anything: the selected profile still needs its exact existing approval.
    config.initial_analysis = false;
    for (id, p) in &mut config.profiles {
        if *id != VoiceId::Orchestrator {
            p.enabled = false;
        }
    }
    settings.piazza = Some(config.clone());
    let mut job = Job::new(prompt, settings);
    job.planning_only = true;
    job.piazza = Some(protocol::State::first(&job.prompt));
    config.validate_job(&job)?;
    let voice = voices::resolve(
        &job,
        &config.profiles[&VoiceId::Orchestrator],
        config.discussion(),
    )?;
    ensure!(!voice.local, "L’analista non usa il Mac");
    let catalog_ids = catalog.iter().map(|m| m.model.clone()).collect::<Vec<_>>();
    let mut example = voices::Profile::new(VoiceId::Builder, &job.settings.gpt);
    example.enabled = true;
    let mut example = serde_json::to_value(example)?;
    example.as_object_mut().unwrap().remove("accepted_hash");
    example.as_object_mut().unwrap().remove("accepted_scope");
    let available=catalog.iter().map(|m|json!({"id":m.model,"declared_context_window":m.context_window,
        "reasoning_levels":crate::reasoning::Effort::ALL.iter().filter(|e|e.supported(&m.model)).map(|e|e.api()).collect::<Vec<_>>()})).collect::<Vec<_>>();
    let overview = if voice.tools.read {
        team::overview(&job.settings.workspace.canonicalize()?)?
    } else {
        "Project reading not approved; analyze only the supplied task.".into()
    };
    let packet = json!({"task":job.prompt,"project_overview":overview,"priority":config.priority,"purpose":config.purpose,
        "available_models":available,"local_models":[],"voice_ids":VoiceId::ALL.iter().map(|id|id.key()).collect::<Vec<_>>(),
        "declared_limits":{"requests":config.max_cycles,"deep_requests":config.max_deep_calls,"gpt_tokens":job.settings.gpt_token_budget},
        "plan_quota_remaining":"unknown; tokens and API prices do not reveal subscription quota",
        "global_tools":{"read":true,"write":!config.discussion(),"process":job.settings.allow_process&&!config.discussion(),"web":job.settings.allow_web},
        "config_example":{"schema":1,"purpose":config.purpose,"priority":config.priority,"max_cycles":config.max_cycles,
            "max_deep_calls":config.max_deep_calls,"initial_analysis":false,"profiles":{"builder":example}},
        "request":"Propose only a minimal sufficient team. Give each active profile a specific reason and verification responsibility. No tool execution, no self approval."});
    let messages = vec![
        json!({"role":"system","content":prompts::text(prompts::PIAZZA_ANALYST)}),
        json!({"role":"user","content":redact(&packet.to_string())}),
    ];
    let id = runtime::stage(&mut job, Request::Model { voice, messages })?;
    job.piazza.as_mut().unwrap().analysis = Some(Record {
        schema: 1,
        scope,
        intent: id,
        catalog: catalog_ids,
        proposal: None,
        error: String::new(),
        applied: false,
        launched: false,
    });
    job.status = Status::Paused;
    let c = protocol::Contribution::observed(&job.prompt, "t1");
    events::human(&mut job, "analysis-mandate", "desktop-analysis-request", c)?;
    save(&job)?;
    Ok(job)
}

pub fn analyze(job: &mut Job) -> Result<()> {
    let _lease = recovery::Lease::acquire(&job.id)?;
    analyze_with(job, &mut roles::LiveTransport)
}
pub(super) fn analyze_with(job: &mut Job, transport: &mut impl roles::Transport) -> Result<()> {
    ensure_writable_job(job)?;
    ensure!(
        job.planning_only && job.settings.mode == WorkMode::Piazza,
        "Questa sessione non è un’analisi Piazza"
    );
    let record = record(job)?.clone();
    ensure!(!record.applied, "Proposta già applicata");
    ensure!(
        record.scope == team::scope(&job.prompt, &job.settings.workspace, None)?,
        "Scopo dell’analisi cambiato"
    );
    if record.proposal.is_some() {
        return Ok(());
    }
    let result = analyze_once(job, &record, transport);
    job.status = Status::Paused;
    job.piazza
        .as_mut()
        .unwrap()
        .analysis
        .as_mut()
        .unwrap()
        .error = result
        .as_ref()
        .err()
        .map_or_else(String::new, |e| redact(&format!("{e:#}")));
    save(job)?;
    result
}
fn analyze_once(
    job: &mut Job,
    record: &Record,
    transport: &mut impl roles::Transport,
) -> Result<()> {
    let intent = job
        .piazza
        .as_ref()
        .unwrap()
        .intents
        .get(&record.intent)
        .context("Richiesta dell’analista assente")?
        .clone();
    ensure!(
        intent.input_sha256 == inbox::digest(&intent.request)?,
        "Impronta della richiesta cambiata"
    );
    let Request::Model { voice, messages } = intent.request else {
        bail!("L’analista non esegue strumenti")
    };
    let text = match intent.status {
        IntentStatus::Received => payloads::read(job, &record.intent)?,
        IntentStatus::Prepared => {
            policy::check(job, &voice)?;
            let previous = job.usage.len();
            let pending = job
                .piazza
                .as_mut()
                .unwrap()
                .intents
                .get_mut(&record.intent)
                .unwrap();
            pending.status = IntentStatus::InFlight;
            pending.usage_index = Some(previous);
            save(job)?;
            match roles::reply_voice(
                job,
                &voice,
                &provider::client()?,
                &mut provider::LocalContext::new(None),
                &messages,
                transport,
            ) {
                Ok(text) => {
                    payloads::received(job, &record.intent, &text)?;
                    payloads::read(job, &record.intent)?
                }
                Err(error) => {
                    let safe = job.usage.len() == previous || dialogue::known_unsent(&error);
                    let pending = job
                        .piazza
                        .as_mut()
                        .unwrap()
                        .intents
                        .get_mut(&record.intent)
                        .unwrap();
                    pending.status = if safe {
                        IntentStatus::FailedSafe
                    } else {
                        IntentStatus::Uncertain
                    };
                    pending.error = Some(redact(&format!("{error:#}")));
                    save(job)?;
                    return Err(error);
                }
            }
        }
        _ => bail!(
            "Analisi già tentata o incerta: nessun reinvio automatico; una nuova analisi richiede una nuova richiesta visibile"
        ),
    };
    let proposal = validate_proposal(&text, &record.catalog)?;
    let mut updated = job.clone();
    let state = updated.piazza.as_mut().unwrap();
    state.analysis.as_mut().unwrap().proposal = Some(serde_json::to_string(&proposal)?);
    state.intents.get_mut(&record.intent).unwrap().status = IntentStatus::Applied;
    runtime::archive(state.intents.get_mut(&record.intent).unwrap());
    let c = protocol::Contribution::comment(
        "Analista: proposta della squadra disponibile. Modelli, livelli, motivi e limiti richiedono approvazione individuale. Nessun incarico avviato.",
        &state.current_thread,
    );
    events::application(&mut updated, &format!("analysis:{}", record.intent), c)?;
    *job = updated;
    Ok(())
}
fn validate_proposal(text: &str, catalog: &[String]) -> Result<Config> {
    let proposal = Config::imported(text)?;
    ensure!(
        !proposal.initial_analysis,
        "Una proposta non può richiedere analisi ricorsive"
    );
    ensure!(
        (1..=1000).contains(&proposal.max_cycles) && proposal.max_deep_calls <= proposal.max_cycles,
        "Limiti non validi"
    );
    ensure!(
        !proposal.profiles.is_empty() && proposal.profiles.len() <= 9,
        "Squadra assente o eccessiva"
    );
    let mut enabled = 0;
    for (id, p) in &proposal.profiles {
        ensure!(*id == p.id, "Identità della proposta incoerente");
        if !p.enabled {
            continue;
        }
        enabled += 1;
        ensure!(
            p.local_model.is_empty() && p.fallbacks.len() <= 2,
            "La proposta non dispone di modelli locali e ammette al massimo due sostituti"
        );
        for f in &p.fallbacks {
            let Route::Model(model) = &f.route else {
                bail!("Il sostituto deve essere un modello esplicito ChatGPT del catalogo");
            };
            ensure!(
                catalog.contains(model) && f.effort.supported(model) && f.local_model.is_empty(),
                "Sostituto non disponibile"
            );
            ensure!(
                !f.reason.trim().is_empty() && f.reason.len() <= 4000,
                "Motivazione del sostituto non valida"
            );
        }
        let Route::Model(model) = &p.route else {
            bail!(
                "La proposta richiede un modello esplicito del catalogo, senza sostituzioni o Mac"
            )
        };
        ensure!(
            catalog.contains(model) && p.effort.supported(model),
            "Modello o livello non disponibile per {}",
            id.label()
        );
        ensure!(
            !p.reason.trim().is_empty() && p.reason.len() <= 8000,
            "Motivazione mancante o eccessiva"
        );
        ensure!(
            (1..=1000).contains(&p.max_calls) && p.priority <= 100,
            "Limiti della voce non validi"
        );
    }
    ensure!(enabled > 0, "Attiva almeno una voce nella proposta");
    Ok(proposal)
}
pub fn record(job: &Job) -> Result<&Record> {
    let record = job
        .piazza
        .as_ref()
        .and_then(|s| s.analysis.as_ref())
        .context("Analisi assente")?;
    ensure!(
        record.schema == 1,
        "Versione dell’analisi non supportata: sola lettura"
    );
    Ok(record)
}
/// Authenticated UI action. Applying suggestions preserves usage and never starts work.
pub fn apply(job: &mut Job, prompt: &str, workspace: &Path) -> Result<()> {
    let _lease = recovery::Lease::acquire(&job.id)?;
    ensure_writable_job(job)?;
    let rec = record(job)?.clone();
    let saved = phone::job(&job.id)?.context("Analisi salvata assente")?;
    ensure_writable_job(&saved)?;
    ensure!(
        serde_json::to_value(&saved)? == serde_json::to_value(&*job)?,
        "Analisi su disco più recente: rileggi prima di applicare"
    );
    ensure!(
        job.planning_only && !rec.applied,
        "Analisi già applicata o sessione operativa"
    );
    ensure!(
        rec.scope == team::scope(prompt, workspace, None)?,
        "La proposta appartiene a un altro mandato o progetto"
    );
    let proposal = validate_proposal(
        rec.proposal
            .as_deref()
            .context("Proposta non disponibile")?,
        &rec.catalog,
    )?;
    let mut updated = job.clone();
    updated.settings.piazza = Some(proposal);
    updated.planning_only = false;
    updated.status = Status::Paused;
    let state = updated.piazza.as_mut().unwrap();
    state.analysis.as_mut().unwrap().applied = true;
    state.waiting = false;
    state.summary="Squadra proposta applicata: approva ciascuna voce, poi premi Avvia incarico. Consumo dell’analista incluso.".into();
    if let Some(id) = scheduler::preferred(&updated) {
        let state = updated.piazza.as_ref().unwrap();
        let (thread, seq) = (state.current_thread.clone(), state.seq);
        scheduler::attend(
            &mut updated,
            id,
            &thread,
            scheduler::Cause {
                id: None,
                seq,
                priority: scheduler::Priority::Human,
            },
        );
    }
    save(&updated)?;
    *job = updated;
    Ok(())
}

pub fn latest() -> Result<Option<Job>> {
    use rusqlite::OptionalExtension;
    let conn = memory::connection()?;
    let text:Option<String>=conn.query_row("SELECT data FROM jobs WHERE json_extract(data,'$.settings.mode')='piazza' AND json_extract(data,'$.planning_only')=1 AND json_type(data,'$.piazza.analysis')='object' ORDER BY id DESC LIMIT 1",[],|r|r.get(0)).optional()?;
    text.map(|text| {
        let job: Job = serde_json::from_str(&text)?;
        ensure_writable_job(&job)?;
        record(&job)?;
        Ok(job)
    })
    .transpose()
}

/// A fresh task started after Apply keeps the analyst's original job and ledger.
pub fn reuse_prepared(previous: Option<&Job>, prompt: &str, settings: &Settings) -> Option<Job> {
    let old = previous?;
    let rec = record(old).ok()?;
    if !rec.applied
        || rec.launched
        || old.planning_only
        || old.status != Status::Paused
        || old.prompt != prompt
    {
        return None;
    }
    if team::scope(prompt, &settings.workspace, None)
        .ok()
        .as_deref()
        != Some(&rec.scope)
    {
        return None;
    }
    let mut job = old.clone();
    job.settings = settings.clone();
    Some(job)
}

#[cfg(test)]
#[path = "analysis_tests.rs"]
mod tests;
