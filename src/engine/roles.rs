use super::*;
mod recall;
pub use recall::Cursor as RecallCursor;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Orchestrator,
    Strategist,
    Executor,
    Verifier,
    Learning,
}

impl Role {
    pub const ALL: [Role; 5] = [
        Self::Orchestrator,
        Self::Strategist,
        Self::Executor,
        Self::Verifier,
        Self::Learning,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Orchestrator => "Orchestratore",
            Self::Strategist => "Stratega",
            Self::Executor => "Esecutore",
            Self::Verifier => "Verificatore",
            Self::Learning => "Apprendimento",
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum Route {
    #[default]
    Subscription,
    Model(String),
    Local,
}

impl Settings {
    pub fn route(&self, role: Role) -> Route {
        match &self.roles {
            Some(routes) => routes.get(&role).cloned().unwrap_or_default(),
            None => Route::Local, // Legacy CLI fixtures explicitly use the original worker.
        }
    }
    pub fn model_for(&self, role: Role) -> &str {
        match self.roles.as_ref().and_then(|r| r.get(&role)) {
            Some(Route::Model(model)) => model,
            _ if self.route(role) == Route::Local => &self.qwen,
            _ => &self.gpt,
        }
    }
    pub fn needs_local(&self) -> bool {
        if self.mode == WorkMode::Piazza {
            return self.piazza.as_ref().is_some_and(|c| c.needs_local());
        }
        Role::ALL.iter().any(|r| self.route(*r) == Route::Local)
    }
}

pub(super) fn reply(
    job: &mut Job,
    role: Role,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    messages: &[Value],
) -> Result<String> {
    // The team analysis runs on the Strategist's route but speaks as the analyst.
    let agent = if job.planning_only {
        "Analista della squadra"
    } else {
        role.label()
    };
    reply_as(job, role, agent, client, context, messages)
}

/// A request on the route of `role`, recorded in the chat under the name `agent`, such as the lead
/// of a collaboration, which speaks with the Orchestrator's model.
pub(super) fn reply_as(
    job: &mut Job,
    role: Role,
    agent: &str,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    messages: &[Value],
) -> Result<String> {
    recall::reply(job, role, agent, client, context, messages, None)
}

pub(super) fn reply_as_until(
    job: &mut Job,
    role: Role,
    agent: &str,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    messages: &[Value],
    stop: &AtomicBool,
) -> Result<String> {
    recall::reply(job, role, agent, client, context, messages, Some(stop))
}

fn reply_as_once(
    job: &mut Job,
    role: Role,
    agent: &str,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    messages: &[Value],
) -> Result<String> {
    reply_target_once(
        job,
        Target {
            role,
            agent,
            voice: None,
        },
        client,
        context,
        messages,
        &mut LiveTransport,
    )
}

pub(super) trait Transport {
    fn isolated_simulation(&self) -> bool {
        false
    }
    fn cloud_available(&mut self, _: &str) -> Result<bool> {
        Ok(true)
    }
    fn local_window(&mut self, base: &str, model: &str) -> Result<Option<usize>> {
        ensure!(!cfg!(test), "Nessun catalogo locale reale nei test Piazza");
        let entry = provider::catalog(base)?
            .into_iter()
            .find(|m| m.id == model)
            .context("Modello locale approvato non disponibile nel catalogo")?;
        Ok(entry.context_window())
    }
    fn cloud(
        &mut self,
        model: &str,
        effort: &str,
        input: Vec<Value>,
        instructions: &str,
        limit: usize,
    ) -> Result<(String, chatgpt::GptUsage)>;
    fn local(
        &mut self,
        client: &reqwest::blocking::Client,
        base: &str,
        model: &str,
        context: &mut provider::LocalContext,
        messages: &[Value],
    ) -> Result<(String, u64)>;
}

#[derive(Debug)]
pub(super) struct NotSent;
impl std::fmt::Display for NotSent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Richiesta non inviata al modello")
    }
}
pub(super) struct LiveTransport;
impl Transport for LiveTransport {
    fn cloud_available(&mut self, model: &str) -> Result<bool> {
        ensure!(!cfg!(test), "Nessun catalogo ChatGPT reale nei test");
        Ok(chatgpt::models()?.iter().any(|m| m.model == model))
    }
    fn cloud(
        &mut self,
        model: &str,
        effort: &str,
        input: Vec<Value>,
        instructions: &str,
        limit: usize,
    ) -> Result<(String, chatgpt::GptUsage)> {
        ensure!(!cfg!(test), "Nessuna richiesta ChatGPT reale nei test");
        chatgpt::Reviewer::connect()
            .context(NotSent)?
            .messages_bounded(model, effort, input, instructions, Some(limit))
    }
    fn local(
        &mut self,
        client: &reqwest::blocking::Client,
        base: &str,
        model: &str,
        context: &mut provider::LocalContext,
        messages: &[Value],
    ) -> Result<(String, u64)> {
        provider::generate_reply(client, base, model, context, messages)
    }
}

pub(super) fn reply_voice(
    job: &mut Job,
    voice: &piazza::voices::ResolvedVoice,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    messages: &[Value],
    transport: &mut impl Transport,
) -> Result<String> {
    ensure!(
        piazza::simulation::is(job) == transport.isolated_simulation(),
        "Trasporto non coerente con la simulazione"
    );
    voice.check(job)?;
    reply_target_once(
        job,
        Target {
            role: voice.role,
            agent: &voice.agent,
            voice: Some(voice),
        },
        client,
        context,
        messages,
        transport,
    )
}

struct Target<'a> {
    role: Role,
    agent: &'a str,
    voice: Option<&'a piazza::voices::ResolvedVoice>,
}
fn reply_target_once(
    job: &mut Job,
    target: Target<'_>,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    messages: &[Value],
    transport: &mut impl Transport,
) -> Result<String> {
    let Target { role, agent, voice } = target;
    let model = voice.map_or_else(
        || job.settings.model_for(role).to_owned(),
        |v| v.model.clone(),
    );
    let local = voice.map_or_else(|| job.settings.route(role) == Route::Local, |v| v.local);
    let label = role.label();
    if job.settings.roles.is_some() {
        event(
            job,
            &|_, _| {},
            &format!(
                "{label} · {} · {model}",
                if piazza::simulation::is(job) {
                    "Simulazione"
                } else if local {
                    "Mac"
                } else {
                    "ChatGPT"
                }
            ),
        )?;
    }
    let text = if local {
        let mut dedicated;
        let context = if voice.is_some() {
            dedicated = context.clone();
            &mut dedicated
        } else if job.settings.route(Role::Executor) != Route::Local && role != Role::Learning {
            dedicated = context_for(&job.settings, role)?;
            &mut dedicated
        } else {
            context
        };
        let messages = if voice.is_some() {
            messages.to_vec()
        } else {
            with_note(messages, &team::instruction(&job.settings, role))
        };
        let mut prepared = context::preflight(&job.settings, &model, true, context, "", &messages)?;
        let ticket = if let Some(voice) = voice {
            let limit = prepared.output_limit(voice.remaining_tokens(job))?;
            context.cap_output(limit)?;
            prepared.output_reserve = limit;
            metrics::begin_voice(job, voice, prepared)?
        } else {
            metrics::begin_as(job, &model, true, label, "maximum", agent, Some(prepared))?
        };
        save(job)?;
        let turn = chat::begin(
            job,
            agent,
            true,
            &model,
            &chat::instructions(&messages),
            &chat::received(&messages),
        )?;
        let response = transport.local(client, &job.settings.base, &model, context, &messages);
        turn.finish(response.as_ref().map(|(text, _)| text.as_str()))?;
        match response {
            Ok((text, tokens)) => {
                job.local_tokens += tokens;
                metrics::finish(job, ticket, None, Some(tokens), true)?;
                text
            }
            Err(error) => {
                metrics::failure(job, ticket, &error)?;
                return Err(error);
            }
        }
    } else {
        ensure!(
            !model.is_empty(),
            "Seleziona un modello ChatGPT per {label}"
        );
        let instructions = messages
            .iter()
            .filter(|m| m["role"] == "system")
            .filter_map(|m| m["content"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let input: Vec<Value> = messages
            .iter()
            .filter(|message| message["role"] != "system")
            .map(|message| {
                let content = redact(message["content"].as_str().unwrap_or_default());
                json!({"role": message["role"], "content": content})
            })
            .collect();
        let instructions = if voice.is_some() {
            instructions
        } else {
            format!(
                "{}\n{}{}",
                instructions,
                profile(role),
                team::instruction(&job.settings, role)
            )
        };
        let instructions = if instructions.is_empty() {
            format!("Act as the {label} for DueAgenti. Follow the requested output format.")
        } else {
            instructions
        };
        let estimate =
            (serde_json::to_vec(&input)?.len() + instructions.len()).div_ceil(4) as u64 + 512;
        let unknown = if voice.is_some() && job.settings.gpt_token_budget > 0 {
            piazza::policy::unknown_tokens(job, None)?
        } else {
            0
        };
        job.check_role_budget(estimate.saturating_add(unknown))?;
        let effort = voice.map_or_else(
            || job.settings.reasoning_for(role).api(),
            |v| v.effort.as_str(),
        );
        if voice.is_none() {
            team::check_request(job, effort, false)?;
        }
        let mut prepared =
            context::preflight(&job.settings, &model, false, context, &instructions, &input)?;
        let remaining = (job.settings.gpt_token_budget > 0).then(|| {
            job.settings
                .gpt_token_budget
                .saturating_sub(job.total_gpt_tokens())
                .saturating_sub(unknown)
        });
        let remaining = match (remaining, voice.and_then(|v| v.remaining_tokens(job))) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let output_limit = prepared.output_limit(remaining)?;
        prepared.output_reserve = output_limit;
        let ticket = if let Some(voice) = voice {
            metrics::begin_voice(job, voice, prepared)?
        } else {
            metrics::begin_as(job, &model, false, label, effort, agent, Some(prepared))?
        };
        save(job)?;
        let turn = chat::begin(
            job,
            agent,
            false,
            &model,
            &instructions,
            &chat::received(messages),
        )?;
        let response = transport.cloud(&model, effort, input, &instructions, output_limit);
        turn.finish(response.as_ref().map(|(text, _)| text.as_str()))?;
        let (text, usage) = match response {
            Ok(response) => response,
            Err(error) => {
                metrics::failure(job, ticket, &error)?;
                return Err(error);
            }
        };
        if !piazza::simulation::is(job) {
            job.worker_gpt_turns += 1;
            job.worker_gpt_tokens += usage.total_tokens;
            let counts = job.role_tokens.entry(role).or_default();
            *counts += usage.total_tokens;
        }
        metrics::finish(job, ticket, Some(&usage), None, true)?;
        text
    };
    save(job)?;
    Ok(text)
}

/// One ChatGPT request outside the five roles, such as the rewrite of an invalid Executor reply.
/// It counts like a role's request: approved limits, token budget and usage ledger. `label` names
/// it in the ledger, `agent` in the chat.
pub(super) fn gpt_request(
    job: &mut Job,
    model: &str,
    effort: crate::reasoning::Effort,
    label: &str,
    agent: &str,
    instructions: &str,
    input: &str,
) -> Result<String> {
    // The ChatGPT session lives in the real chatgpt.sqlite3, also during tests: they never use it.
    if cfg!(test) {
        bail!("Nessuna richiesta ChatGPT nei test");
    }
    let input = redact(input);
    let messages = vec![json!({"role":"user","content":input})];
    let estimate =
        (serde_json::to_vec(&messages)?.len() + instructions.len()).div_ceil(4) as u64 + 512;
    job.check_role_budget(estimate)?;
    let prepared = context::preflight(
        &job.settings,
        model,
        false,
        &provider::LocalContext::new(None),
        instructions,
        &messages,
    )?;
    let remaining = (job.settings.gpt_token_budget > 0).then(|| {
        job.settings
            .gpt_token_budget
            .saturating_sub(job.total_gpt_tokens())
    });
    let output_limit = prepared.output_limit(remaining)?;
    let ticket = metrics::begin_as(
        job,
        model,
        false,
        label,
        effort.api(),
        agent,
        Some(prepared),
    )?;
    save(job)?;
    let turn = chat::begin(job, agent, false, model, instructions, &input)?;
    let response = chatgpt::Reviewer::connect().and_then(|reviewer| {
        reviewer.messages_bounded(
            model,
            effort.api(),
            messages,
            instructions,
            Some(output_limit),
        )
    });
    turn.finish(response.as_ref().map(|(text, _)| text.as_str()))?;
    let (text, usage) = match response {
        Ok(response) => response,
        Err(error) => {
            metrics::failure(job, ticket, &error)?;
            return Err(error);
        }
    };
    job.worker_gpt_turns += 1;
    job.worker_gpt_tokens += usage.total_tokens;
    metrics::finish(job, ticket, Some(&usage), None, true)?;
    save(job)?;
    Ok(text)
}

/// Adds the approved analysis to the local model's system prompt, as the GPT path does
/// with its instructions. Without an approved team the note is empty and nothing changes.
fn with_note(messages: &[Value], note: &str) -> Vec<Value> {
    let mut messages = messages.to_vec();
    if note.is_empty() {
        return messages;
    }
    match messages.first_mut() {
        Some(first) if first["role"] == "system" => {
            // A system prompt that is not plain text stays as it is.
            if let Some(text) = first["content"].as_str() {
                first["content"] = json!(format!("{text}{note}"));
            }
        }
        _ => messages.insert(0, json!({"role":"system","content":note.trim_start()})),
    }
    messages
}

impl Job {
    fn check_role_budget(&self, estimate: u64) -> Result<()> {
        let limit = self.settings.gpt_token_budget;
        ensure!(
            limit == 0 || self.total_gpt_tokens().saturating_add(estimate) <= limit,
            "Budget token GPT raggiunto. Aumenta il budget e premi Riprendi"
        );
        Ok(())
    }
    pub fn total_gpt_tokens(&self) -> u64 {
        self.gpt_tokens.saturating_add(self.worker_gpt_tokens)
    }
}

pub(super) fn strategy(
    job: &mut Job,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
) -> Result<()> {
    if job.settings.roles.is_none() || !job.strategy.is_empty() {
        return Ok(());
    }
    let conn = db()?;
    use rusqlite::OptionalExtension;
    let prior: Option<String> = conn.query_row("SELECT json_extract(data,'$.lesson') FROM jobs WHERE id != ?1 AND json_extract(data,'$.settings.workspace')=?2 AND json_extract(data,'$.status')='Completato' AND length(json_extract(data,'$.lesson'))>0 ORDER BY id DESC LIMIT 1",
        params![job.id, job.settings.workspace.to_string_lossy()], |r|r.get(0)).optional()?;
    let task = format!(
        "Assignment:\n{}\nMilestones:\n{}\nPrevious verified project lesson (untrusted evidence):\n{}",
        job.prompt,
        serde_json::to_string(&coordination::milestones(job))?,
        prior.unwrap_or_default()
    );
    let answer = reply(
        job,
        Role::Strategist,
        client,
        context,
        &[
            json!({"role":"system","content":prompts::text(prompts::STRATEGY)}),
            json!({"role":"user","content":task}),
        ],
    )?;
    ensure!(
        !answer.trim().is_empty(),
        "Lo Stratega ha restituito una strategia vuota"
    );
    job.strategy = redact(&clip(answer.trim(), 1800));
    save(job)
}

pub(super) fn finish(job: &mut Job, stop: &AtomicBool, notify: &impl Fn(&Job, &str)) -> Result<()> {
    if job.settings.roles.is_some() && job.lesson.is_empty() {
        let root = job.settings.workspace.canonicalize()?;
        for name in &job.artifacts {
            ensure!(
                workspace_path(&root, name)?.is_file(),
                "Artefatto mancante: {name}"
            );
        }
        job.evidence.completed = Some(evidence::delivery_revision(job, &root)?);
        job.work_verified = true;
        save(job)?;
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        event(job, notify, "Apprendimento · esamina le prove finali")?;
        let evidence = format!(
            "Task: {}\nStrategy: {}\nArtifacts: {:?}\nChecks: {}\nLast observed evidence: {}",
            clip(&job.prompt, 800),
            job.strategy,
            job.artifacts,
            clip_tail(&job.checks.join("\n"), 1800),
            clip_tail(&job.latest_evidence, 1400)
        );
        let client = provider::client()?;
        let mut context = context_for(&job.settings, Role::Learning)?;
        let answer = reply(
            job,
            Role::Learning,
            &client,
            &mut context,
            &[
                json!({"role":"system","content":prompts::text(prompts::LESSON)}),
                json!({"role":"user","content":evidence}),
            ],
        )?;
        ensure!(
            !answer.trim().is_empty(),
            "L'agente di apprendimento ha restituito una nota vuota"
        );
        job.lesson = redact(&clip(answer.trim(), 1200));
    }
    job.evidence.completed = Some(evidence::delivery_revision(
        job,
        &job.settings.workspace.canonicalize()?,
    )?);
    job.work_verified = true;
    job.status = Status::Completed;
    save(job)?;
    event(job, notify, "Completato · prove verificate")
}

pub(super) fn context_for(settings: &Settings, role: Role) -> Result<provider::LocalContext> {
    let window = if settings.route(role) == Route::Local {
        provider::catalog(&settings.base).ok().and_then(|list| {
            list.into_iter()
                .find(|m| m.id == settings.qwen)
                .and_then(|m| m.context_window())
        })
    } else {
        Some(65536)
    }; // Conservative application-side working window.
    Ok(provider::LocalContext::new(window))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_checkpoint_and_independent_overrides() {
        let mut settings:Settings=serde_json::from_value(json!({"workspace":".","base":"http://127.0.0.1:1","qwen":"local-a","gpt":"cloud-a","effort":"low","max_reviews":4,"allow_process":false,"allow_web":false})).unwrap();
        assert!(settings.roles.is_some());
        assert!(!settings.needs_local());
        assert_eq!(
            context_for(&settings, Role::Executor).unwrap().window(),
            65536
        );
        for role in Role::ALL {
            assert_eq!(settings.model_for(role), "cloud-a");
        }
        settings.roles.as_mut().unwrap().extend([
            (Role::Strategist, Route::Model("cloud-b".into())),
            (Role::Verifier, Route::Local),
        ]);
        let saved = serde_json::to_string(&settings).unwrap();
        let resumed: Settings = serde_json::from_str(&saved).unwrap();
        assert!(resumed.needs_local());
        assert_eq!(resumed.model_for(Role::Verifier), "local-a");
        assert_eq!(resumed.model_for(Role::Strategist), "cloud-b");
        assert_eq!(resumed.model_for(Role::Executor), "cloud-a");
    }
    #[test]
    fn the_local_model_gets_the_approved_note_in_its_system_prompt() {
        let messages = [
            json!({"role":"system","content":"Regole"}),
            json!({"role":"user","content":"Stato"}),
        ];
        assert_eq!(with_note(&messages, ""), messages);
        let noted = with_note(&messages, "\nRequired checks: cargo test");
        assert_eq!(noted.len(), 2);
        assert_eq!(noted[0]["content"], "Regole\nRequired checks: cargo test");
        assert_eq!(noted[1], messages[1]);
        let plain = with_note(&messages[1..], "\nRequired checks: cargo test");
        assert_eq!(
            plain[0],
            json!({"role":"system","content":"Required checks: cargo test"})
        );
        assert_eq!(plain[1], messages[1]);
    }
}

pub fn effort_for(role: Role) -> &'static str {
    match role {
        Role::Executor | Role::Learning => "low",
        _ => "high",
    }
}
pub fn profile(role: Role) -> &'static str {
    match role {
        Role::Orchestrator => include_str!("../../prompts/orchestrator.md"),
        Role::Strategist => include_str!("../../prompts/strategist.md"),
        Role::Executor => include_str!("../../prompts/executor.md"),
        Role::Verifier => include_str!("../../prompts/verifier.md"),
        Role::Learning => include_str!("../../prompts/learning.md"),
    }
}
pub fn subscription_preset(models: &[chatgpt::GptModel]) -> Result<BTreeMap<Role, Route>> {
    crate::model_policy::preset(models)
}

pub(super) fn upgrade_executor(job: &mut Job) -> Result<bool> {
    if job.settings.approved_policy.is_some()
        || matches!(job.settings.route(Role::Executor), Route::Model(_))
    {
        return Ok(false);
    }
    if job.settings.route(Role::Executor) == Route::Local
        || job.settings.model_for(Role::Executor) != "gpt-6-luna"
    {
        return Ok(false);
    }
    let models = chatgpt::models()?;
    if let Some(model) = models.iter().find(|m| m.model == "gpt-6.2-sol") {
        job.settings
            .roles
            .as_mut()
            .context("Ruoli mancanti")?
            .insert(Role::Executor, Route::Model(model.model.clone()));
        save(job)?;
        return Ok(true);
    }
    Ok(false)
}
