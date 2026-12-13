use super::*;

/// No prompts, credentials or responses are retained in the usage ledger.
#[derive(Clone, Serialize, Deserialize)]
pub struct ModelCall {
    pub model: String,
    pub provider: String,
    pub role: String,
    /// Who spoke, as in the chat: several agents share a role. Empty before v0.34.0.
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub voice_id: Option<piazza::voices::VoiceId>,
    pub effort: String,
    pub started_ms: u64,
    pub duration_ms: Option<u64>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub total: Option<u64>,
    pub cached: Option<u64>,
    pub reasoning: Option<u64>,
    pub status: String,
    /// Prepared text volume and conservative estimate, distinct from provider token usage.
    #[serde(default)]
    pub context: Option<context::Usage>,
}

pub(super) fn begin(
    job: &mut Job,
    model: &str,
    local: bool,
    role: &str,
    effort: &str,
) -> Result<(usize, Instant)> {
    begin_as(job, model, local, role, effort, role, None)
}

/// The identity and context are present in the very first durable reservation.
pub(super) fn begin_as(
    job: &mut Job,
    model: &str,
    local: bool,
    role: &str,
    effort: &str,
    agent: &str,
    context: Option<context::Usage>,
) -> Result<(usize, Instant)> {
    ensure!(
        job.settings.mode != WorkMode::Piazza,
        "Una richiesta Piazza richiede una voce approvata, senza percorsi indiretti anonimi"
    );
    super::team::check_request(job, effort, local)?;
    if !local {
        super::team::check_model(
            job,
            model,
            crate::reasoning::Effort::parse(if effort.is_empty() { "low" } else { effort }),
        )?;
    }
    if !local {
        ensure!(
            crate::reasoning::Effort::parse(if effort.is_empty() { "low" } else { effort })
                .is_some_and(|level| level.supported(model)),
            "Livello di ragionamento non supportato per {model}"
        );
    }
    reserve(
        job,
        model,
        local,
        role,
        effort,
        Origin {
            agent,
            voice_id: None,
            context,
        },
    )
}

/// An approved Piazza target is checked by identity, not by an unrelated legacy role.
pub(super) fn begin_voice(
    job: &mut Job,
    voice: &piazza::voices::ResolvedVoice,
    context: context::Usage,
) -> Result<(usize, Instant)> {
    piazza::policy::check(job, voice)?;
    if !job.planning_only
        && let Some(record) = job.piazza.as_mut().and_then(|s| s.analysis.as_mut())
    {
        record.launched = true;
    }
    if !job.planning_only
        && let Some(record) = job.piazza.as_mut().and_then(|s| s.handoff.as_mut())
    {
        record.launched = true;
    }
    reserve(
        job,
        &voice.model,
        voice.local,
        voice.role.label(),
        &voice.effort,
        Origin {
            agent: &voice.agent,
            voice_id: Some(voice.id),
            context: Some(context),
        },
    )
}

struct Origin<'a> {
    agent: &'a str,
    voice_id: Option<piazza::voices::VoiceId>,
    context: Option<context::Usage>,
}
fn reserve(
    job: &mut Job,
    model: &str,
    local: bool,
    role: &str,
    effort: &str,
    origin: Origin<'_>,
) -> Result<(usize, Instant)> {
    let Origin {
        agent,
        voice_id,
        context,
    } = origin;
    let index = job.usage.len();
    job.usage.push(ModelCall {
        model: model.into(),
        provider: if piazza::simulation::is(job) {
            "Simulazione"
        } else if local {
            "Mac"
        } else {
            "ChatGPT"
        }
        .into(),
        role: role.into(),
        agent: agent.into(),
        voice_id,
        effort: effort.into(),
        started_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
        duration_ms: None,
        input: None,
        output: None,
        total: None,
        cached: None,
        reasoning: None,
        status: "In corso / esito incerto".into(),
        context,
    });
    save(job)?;
    Ok((index, Instant::now()))
}

/// Outside providers are enabled independently and never charged to the GPT token budget.
pub(super) fn outside_begin(
    job: &mut Job,
    agent: &str,
    provider: &str,
    model: &str,
) -> Result<(usize, Instant)> {
    ensure!(
        job.settings.mode != WorkMode::Piazza,
        "Un revisore esterno Piazza richiede un profilo dedicato approvato"
    );
    let index = job.usage.len();
    job.usage.push(ModelCall {
        model: model.into(),
        provider: provider.into(),
        role: "Revisore esterno".into(),
        agent: agent.into(),
        voice_id: None,
        effort: String::new(),
        started_ms: checkpoints::now_ms(),
        duration_ms: None,
        input: None,
        output: None,
        total: None,
        cached: None,
        reasoning: None,
        status: "In corso / esito incerto".into(),
        context: None,
    });
    save(job)?;
    Ok((index, Instant::now()))
}

/// Older jobs kept successful outside totals apart from the per-call ledger.
pub fn legacy_outside(job: &Job, reviewer: &str, total: u64) -> u64 {
    let recorded: u64 = job
        .usage
        .iter()
        .filter(|c| {
            c.provider != "ChatGPT"
                && c.provider != "Mac"
                && c.agent.split(" · ").next() == Some(reviewer)
        })
        .filter_map(|c| c.total)
        .sum();
    total.saturating_sub(recorded)
}

pub(super) fn finish(
    job: &mut Job,
    ticket: (usize, Instant),
    usage: Option<&chatgpt::GptUsage>,
    local_tokens: Option<u64>,
    ok: bool,
) -> Result<()> {
    let call = &mut job.usage[ticket.0];
    call.duration_ms = Some(ticket.1.elapsed().as_millis() as u64);
    call.status = if ok {
        "Completata"
    } else {
        "Errore · consumo sconosciuto"
    }
    .into();
    if let Some(usage) = usage {
        call.input = Some(usage.input_tokens);
        call.output = Some(usage.output_tokens);
        call.total = Some(usage.total_tokens);
        call.cached = usage.cached_tokens();
        call.reasoning = usage.reasoning_tokens();
    } else {
        call.total = local_tokens;
    }
    save(job)
}

pub(super) fn failure(
    job: &mut Job,
    ticket: (usize, Instant),
    error: &anyhow::Error,
) -> Result<()> {
    let index = ticket.0;
    if let Some(usage) = error
        .downcast_ref::<chatgpt::ResponseStopped>()
        .and_then(|e| e.usage.as_ref())
    {
        if job.usage[index].provider == "ChatGPT" && job.usage[index].total.is_none() {
            job.worker_gpt_tokens = job.worker_gpt_tokens.saturating_add(usage.total_tokens);
            job.worker_gpt_turns = job.worker_gpt_turns.saturating_add(1);
            if let Some(role) = Role::ALL
                .into_iter()
                .find(|r| r.label() == job.usage[index].role)
            {
                let count = job.role_tokens.entry(role).or_default();
                *count = count.saturating_add(usage.total_tokens);
            }
        }
        finish(job, ticket, Some(usage), None, false)?;
        job.usage[index].status = "Risposta interrotta · consumo del fornitore registrato".into();
        save(job)?;
        return Ok(());
    }
    finish(job, ticket, None, None, false)?;
    if super::dialogue::known_unsent(error) {
        let call = &mut job.usage[index];
        call.status = if error.downcast_ref::<roles::NotSent>().is_some() {
            "Errore prima dell’invio · non inviata"
        } else {
            "Errore di connessione · non inviata"
        }
        .into();
        call.input = Some(0);
        call.output = Some(0);
        call.total = Some(0);
        call.cached = Some(0);
        call.reasoning = Some(0);
        save(job)?;
    }
    Ok(())
}

#[derive(Default)]
pub struct ModelStats {
    pub model: String,
    pub provider: String,
    pub calls: usize,
    pub errors: usize,
    pub unknown: usize,
    pub tokens: u64,
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub reasoning: u64,
    pub duration_ms: u64,
    pub timed: usize,
    pub details: usize,
    pub cache_known: usize,
    pub reasoning_known: usize,
}

pub fn aggregate(calls: &[ModelCall]) -> Vec<ModelStats> {
    let mut groups: BTreeMap<(String, String), ModelStats> = BTreeMap::new();
    for call in calls {
        let item = groups
            .entry((call.provider.clone(), call.model.clone()))
            .or_insert_with(|| ModelStats {
                model: call.model.clone(),
                provider: call.provider.clone(),
                ..Default::default()
            });
        item.calls += 1;
        item.details += usize::from(call.input.is_some() && call.output.is_some());
        item.cache_known += usize::from(call.cached.is_some());
        item.reasoning_known += usize::from(call.reasoning.is_some());
        item.errors += usize::from(call.status.starts_with("Errore"));
        item.unknown += usize::from(call.total.is_none());
        item.tokens += call.total.unwrap_or(0);
        item.input += call.input.unwrap_or(0);
        item.output += call.output.unwrap_or(0);
        item.cached += call.cached.unwrap_or(0);
        item.reasoning += call.reasoning.unwrap_or(0);
        if let Some(duration) = call.duration_ms {
            item.duration_ms += duration;
            item.timed += 1;
        }
    }
    groups.into_values().collect()
}

pub fn jobs() -> Result<Vec<Job>> {
    let conn = db()?;
    let mut query = conn.prepare("SELECT data FROM jobs ORDER BY id DESC")?;
    let values = query
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    values
        .iter()
        .map(|value| serde_json::from_str(value).map_err(Into::into))
        .collect()
}

/// Persisted clock boundaries. Active time remains a lower bound after an interrupted process.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RunTiming {
    pub first_started_ms: Option<u64>,
    pub running_since_ms: Option<u64>,
    pub last_finished_ms: Option<u64>,
    pub last_duration_ms: Option<u64>,
    pub interrupted: u32,
}

impl RunTiming {
    pub fn begin(&mut self, now: u64) {
        if self.running_since_ms.is_some() {
            self.interrupted = self.interrupted.saturating_add(1);
        }
        self.first_started_ms.get_or_insert(now);
        self.running_since_ms = Some(now);
        self.last_duration_ms = None;
    }

    pub fn finish(&mut self, now: u64, duration: u64) {
        self.running_since_ms = None;
        self.last_finished_ms = Some(now);
        self.last_duration_ms = Some(duration);
    }
}

/// The clock of the last CLI invocation is distinct from cumulative tokens and active time.
pub fn report(job: &Job, last_ms: u64) -> String {
    let active = job
        .active_ms
        .map_or("non disponibile".into(), suite::minutes);
    let span = job
        .timing
        .first_started_ms
        .zip(job.timing.last_finished_ms)
        .map_or("non disponibile".into(), |(from, to)| {
            suite::minutes(to.saturating_sub(from))
        });
    let unknown = job.usage.iter().filter(|c| c.total.is_none()).count();
    let mut text = format!(
        "\nEsito dell'obiettivo · {}.\n\nUltima esecuzione {} · tempo attivo cumulato {} · intervallo a calendario {} · intervalli interrotti {} · richieste con consumo sconosciuto {}.\n",
        job.outcome_label(),
        suite::minutes(last_ms),
        active,
        span,
        job.timing.interrupted,
        unknown
    );
    for stats in aggregate(&job.usage) {
        text.push_str(&format!(
            "\n- {} · {} · {} chiamate · {} token noti · {} consumi ignoti · somma durate {}.\n",
            stats.provider,
            stats.model,
            stats.calls,
            stats.tokens,
            stats.unknown,
            suite::minutes(stats.duration_ms)
        ));
    }
    if let Some(state) = &job.collaboration {
        for (reviewer, tokens) in &state.meeting.outside_tokens {
            let legacy = legacy_outside(job, reviewer, *tokens);
            if legacy > 0 {
                text.push_str(&format!(
                    "\n- {reviewer} · {legacy} token storici registrati separatamente.\n"
                ));
            }
        }
        if !state.meeting.close_reason.is_empty() {
            text.push_str(&format!("\nChiusura · {}.\n", state.meeting.close_reason));
        }
        if state.meeting.outside_unread {
            text.push_str("\nObiezioni successive alla bozza ancora da integrare. Leggere la decisione e la chat.\n");
        }
    }
    text.push_str(&format!("\nImmagini · {} token registrati a parte. La somma delle durate delle chiamate può sovrapporsi. I token non indicano la quota residua del piano.\n",job.image_tokens));
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_first_reservation_already_identifies_the_actual_voice() {
        let mut job = memory::tests::job();
        let _ticket = begin_as(
            &mut job,
            "fixture",
            true,
            "Esecutore",
            "maximum",
            "Costruttore · gruppo",
            None,
        )
        .unwrap();
        let saved = phone::job(&job.id).unwrap().unwrap();
        assert_eq!(saved.usage[0].agent, "Costruttore · gruppo");
        assert_eq!(saved.usage[0].role, "Esecutore");
        assert!(saved.usage[0].total.is_none());
        assert!(saved.usage[0].status.contains("esito incerto"));
    }

    #[test]
    fn incomplete_provider_usage_is_counted_once_even_without_a_successful_reply() {
        let mut job = memory::tests::job();
        job.usage.push(
            serde_json::from_value(json!({"model":"fixture","provider":"ChatGPT",
            "role":"Esecutore","agent":"Voce","effort":"low","started_ms":0,"status":"In corso"}))
            .unwrap(),
        );
        let event = json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":20,"output_tokens":10,"total_tokens":30}}});
        let stream = format!("data: {event}\n\n");
        let error = chatgpt::read_response_for_test(stream.as_bytes()).unwrap_err();
        let ticket = (0, Instant::now());
        failure(&mut job, ticket, &error).unwrap();
        failure(&mut job, ticket, &error).unwrap();
        assert_eq!(job.total_gpt_tokens(), 30);
        assert_eq!(job.role_tokens[&Role::Executor], 30);
        assert_eq!(job.usage[0].input, Some(20));
        assert_eq!(job.usage[0].total, Some(30));
        assert!(job.usage[0].status.contains("registrato"));
    }

    #[test]
    fn outside_history_is_reconciled_without_counting_new_calls_twice() {
        test_storage();
        let settings: Settings = serde_json::from_value(json!({
            "workspace": "", "base": "http://127.0.0.1:1/v1", "qwen": "fixture",
            "gpt": "gpt-6.1-sol", "effort": "", "max_reviews": 1,
            "allow_process": false, "allow_web": false
        }))
        .unwrap();
        let mut job = Job::new("Somma esterna".into(), settings);
        let ticket = outside_begin(&mut job, "Gemini · gruppo", "Google", "fixture").unwrap();
        finish(&mut job, ticket, None, Some(100), true).unwrap();
        assert_eq!(legacy_outside(&job, "Gemini", 250), 150);
        assert_eq!(legacy_outside(&job, "Gemini", 100), 0);
        assert_eq!(legacy_outside(&job, "OpenRouter", 100), 100);
        assert_eq!(job.total_gpt_tokens(), 0);
        assert_eq!(aggregate(&job.usage)[0].tokens, 100);
        assert_eq!(aggregate(&job.usage)[0].details, 0);
        let ticket = outside_begin(&mut job, "Gemini · gruppo", "Google", "fixture").unwrap();
        finish(&mut job, ticket, None, None, false).unwrap();
        assert_eq!(aggregate(&job.usage)[0].unknown, 1);
        assert_eq!(legacy_outside(&job, "Gemini", 250), 150);
    }

    #[test]
    fn interrupted_time_and_pauses_are_not_invented() {
        let mut time = RunTiming::default();
        time.begin(100);
        time.finish(200, 100);
        time.begin(10_000);
        assert_eq!(time.interrupted, 0);
        time.begin(20_000);
        assert_eq!(time.interrupted, 1);
        time.finish(20_100, 100);
        assert_eq!(time.first_started_ms, Some(100));
        assert_eq!(time.last_duration_ms, Some(100));
        let old: RunTiming = serde_json::from_str("{}").unwrap();
        assert_eq!(old.first_started_ms, None);
    }

    #[test]
    fn unknown_and_cached_tokens_are_not_invented_or_added_twice() {
        let mut call: ModelCall = serde_json::from_value(json!({"model":"test","provider":"ChatGPT","role":"Executor","effort":"low","started_ms":0,"duration_ms":100,"input":80,"output":20,"total":100,"cached":30,"reasoning":10,"status":"Completata"})).unwrap();
        let mut calls = vec![call.clone()];
        call.total = None;
        call.input = None;
        call.output = None;
        call.cached = None;
        call.reasoning = None;
        call.duration_ms = None;
        call.status = "Errore · consumo sconosciuto".into();
        calls.push(call);
        let stats = aggregate(&calls);
        assert_eq!(
            (
                stats[0].tokens,
                stats[0].unknown,
                stats[0].errors,
                stats[0].calls,
                stats[0].timed
            ),
            (100, 1, 1, 2, 1)
        );
        assert_eq!(
            (
                stats[0].input,
                stats[0].output,
                stats[0].cached,
                stats[0].reasoning
            ),
            (80, 20, 30, 10)
        );
    }
}
