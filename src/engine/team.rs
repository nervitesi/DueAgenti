use super::*;
use crate::reasoning::Effort;

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Economy,
    #[default]
    Balanced,
    Quality,
}
impl Priority {
    pub fn label(self) -> &'static str {
        match self {
            Self::Economy => "Risparmio del piano",
            Self::Balanced => "Bilanciato",
            Self::Quality => "Qualità prioritaria",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub role: Role,
    pub model: String,
    pub effort: Effort,
    pub reason: String,
    pub validation: String,
    pub escalate_when: String,
    #[serde(default)]
    pub accepted: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub complexity: String,
    pub explanation: String,
    pub assignments: Vec<Assignment>,
    pub max_calls: u32,
    pub max_deep_calls: u32,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct ApprovedPolicy {
    pub scope: String,
    pub proposal: Proposal,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Draft {
    #[serde(default)]
    pub manual: bool,
    pub job: Job,
    pub scope: String,
    pub priority: Priority,
    pub proposal: Option<Proposal>,
    pub error: String,
    pub pending: bool,
    /// The Mac model offered to the analyst. None when the Mac was not configured or did not answer.
    #[serde(default)]
    pub local: Option<String>,
}

/// Marks the Mac model among the analyst's choices, as in `mac:qwen4-35b-a3b`.
pub const MAC: &str = "mac:";
/// What the suite measured with the local model. The analyst reads it with the model's name.
const MEASURED: &str = "Measured on 2026-12-08 with qwen4-35b-a3b as executor and learning, with GPT orchestrator, strategist and verifier, on DueAgenti's six-task suite (Rust code, text correction, data report): 6 of 6 delivered and verified by GPT. About 1 reply in 10 had an invalid action format and was recovered automatically at the next attempt. Median about 11 s per reply. The GPT verifier caught its mistakes, such as a typo introduced while correcting a letter.";

/// The Mac model an assignment names, if the assignment is on the Mac.
pub fn local_model(id: &str) -> Option<&str> {
    id.strip_prefix(MAC)
}
/// How the window shows an assignment's model.
pub fn model_label(id: &str) -> String {
    local_model(id).map_or_else(|| id.to_owned(), |model| format!("Mac · {model}"))
}
/// Whether the settings still follow an accepted choice.
pub fn follows(settings: &Settings, choice: &Assignment) -> bool {
    choice.accepted
        && match local_model(&choice.model) {
            Some(model) => settings.route(choice.role) == Route::Local && settings.qwen == model,
            None => {
                settings.route(choice.role) != Route::Local
                    && settings.model_for(choice.role) == choice.model
                    && settings.reasoning_for(choice.role) == choice.effort
            }
        }
}

pub fn scope(prompt: &str, workspace: &Path, sources: Option<&str>) -> Result<String> {
    let path = workspace.canonicalize()?;
    Ok(studies::file_hash(&serde_json::to_vec(
        &json!({"task":prompt,"workspace":path,"sources":sources}),
    )?))
}
pub fn load() -> Result<Option<Draft>> {
    let path = storage()?.join("squadra-proposta.json");
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
}
pub fn persist(draft: &Draft) -> Result<()> {
    let path = storage()?.join("squadra-proposta.json");
    let mut file = tempfile::NamedTempFile::new_in(storage()?)?;
    use std::io::Write;
    file.write_all(&serde_json::to_vec_pretty(draft)?)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
/// `local` is the Mac model that may appear in the proposal, prefixed with `MAC`.
pub fn validate(
    proposal: &Proposal,
    catalog: &[chatgpt::GptModel],
    local: Option<&str>,
) -> Result<()> {
    ensure!(
        ["simple", "moderate", "complex", "extreme"].contains(&proposal.complexity.as_str()),
        "Complessità non valida"
    );
    ensure!(
        !proposal.explanation.trim().is_empty() && proposal.explanation.len() <= 2000,
        "Spiegazione non valida"
    );
    ensure!(
        proposal.assignments.len() == Role::ALL.len(),
        "Serve una scelta per ognuno dei cinque agenti"
    );
    let roles: BTreeSet<_> = proposal.assignments.iter().map(|a| a.role).collect();
    ensure!(
        roles.len() == Role::ALL.len(),
        "Agente duplicato o mancante"
    );
    ensure!(
        (5..=60).contains(&proposal.max_calls) && proposal.max_deep_calls <= proposal.max_calls,
        "Limiti di richieste non validi"
    );
    // The limits count only ChatGPT requests: the Mac always reasons at its maximum.
    ensure!(
        proposal.max_deep_calls > 0
            || proposal
                .assignments
                .iter()
                .all(|a| local_model(&a.model).is_some() || !a.effort.deep()),
        "Servono richieste profonde disponibili per i livelli proposti"
    );
    for choice in &proposal.assignments {
        if let Some(model) = local_model(&choice.model) {
            ensure!(
                local == Some(model),
                "Il Mac non è disponibile con il modello {model}: controlla indirizzo e modello in Mac · Tailscale e premi Aggiorna modelli"
            );
        } else {
            ensure!(
                catalog.iter().any(|m| m.model == choice.model),
                "Modello proposto non presente nel catalogo: {}",
                choice.model
            );
            ensure!(
                choice.effort.supported(&choice.model),
                "Livello non documentato per {}",
                choice.model
            );
        }
        for value in [&choice.reason, &choice.validation, &choice.escalate_when] {
            ensure!(
                !value.trim().is_empty() && value.len() <= 700,
                "Motivo, controllo e condizione di escalation devono essere brevi e presenti"
            );
        }
    }
    Ok(())
}
pub fn apply(
    draft: &Draft,
    settings: &mut Settings,
    prompt: &str,
    workspace: &Path,
    sources: Option<&str>,
    catalog: &[chatgpt::GptModel],
    local: Option<&str>,
) -> Result<()> {
    ensure!(
        !draft.pending,
        "Analisi ancora in corso o con esito incerto"
    );
    ensure!(
        draft.scope == scope(prompt, workspace, sources)?,
        "La proposta riguarda un altro prompt, cartella o fonti: ripeti l'analisi"
    );
    let proposal = draft.proposal.as_ref().context("Proposta assente")?;
    validate(proposal, catalog, local)?;
    ensure!(
        proposal.assignments.iter().all(|a| a.accepted),
        "Accetta ogni singolo agente prima di applicare la squadra"
    );
    let (mut routes, mut reasoning) = (BTreeMap::new(), BTreeMap::new());
    for a in &proposal.assignments {
        if local_model(&a.model).is_some() {
            routes.insert(a.role, Route::Local);
        } else {
            routes.insert(a.role, Route::Model(a.model.clone()));
            reasoning.insert(a.role, a.effort);
        }
    }
    // validate() has checked that every Mac choice names this model.
    if let Some(model) = local.filter(|_| routes.values().any(|r| *r == Route::Local)) {
        settings.qwen = model.to_owned();
    }
    settings.roles = Some(routes);
    settings.reasoning = reasoning;
    settings.approved_policy = Some(ApprovedPolicy {
        scope: draft.scope.clone(),
        proposal: proposal.clone(),
    });
    Ok(())
}
pub fn check_scope(job: &Job) -> Result<()> {
    if let Some(policy) = &job.settings.approved_policy {
        ensure!(
            policy.scope
                == scope(
                    &job.prompt,
                    &job.settings.workspace,
                    job.experiment.as_ref().map(|s| s.sources.as_str())
                )?,
            "La squadra approvata riguarda un altro incarico: aggiorna la proposta o scegli le impostazioni manuali"
        );
        for a in &policy.proposal.assignments {
            ensure!(
                follows(&job.settings, a),
                "Configurazione modificata dopo l'approvazione per {}: riapprova la squadra o usa le impostazioni manuali",
                a.role.label()
            );
        }
    }
    Ok(())
}
pub(super) fn check_model(job: &Job, model: &str, effort: Option<Effort>) -> Result<()> {
    if let Some(policy) = &job.settings.approved_policy {
        let accepted: Vec<_> = policy
            .proposal
            .assignments
            .iter()
            .filter(|a| a.accepted && a.model == model)
            .collect();
        ensure!(
            !accepted.is_empty(),
            "Il modello specialistico {model} non è compreso nella squadra approvata. Aggiorna la proposta prima di usarlo"
        );
        if let Some(level) = effort {
            ensure!(
                accepted.iter().any(|a| level <= a.effort),
                "Il livello richiesto per {model} supera quelli accettati. Rinnova l'approvazione"
            );
        }
    }
    Ok(())
}

pub(super) fn check_request(job: &Job, effort: &str, local: bool) -> Result<()> {
    if local {
        return Ok(());
    }
    check_scope(job)?;
    if let Some(policy) = &job.settings.approved_policy {
        let calls: Vec<_> = job
            .usage
            .iter()
            .filter(|c| c.provider == "ChatGPT")
            .collect();
        ensure!(
            calls.len() < policy.proposal.max_calls as usize,
            "Limite di chiamate approvato raggiunto. Controlla le prove e approva un nuovo limite per continuare"
        );
        if Effort::parse(effort).is_some_and(Effort::deep) {
            let deep = calls
                .iter()
                .filter(|c| Effort::parse(&c.effort).is_some_and(Effort::deep))
                .count();
            ensure!(
                deep < policy.proposal.max_deep_calls as usize,
                "Limite di ragionamenti profondi approvato raggiunto"
            );
        }
    }
    Ok(())
}
/// The approved analysis for an agent: every agent gets its own line, the planners the whole analysis.
pub(super) fn instruction(settings: &Settings, role: Role) -> String {
    let Some(policy) = &settings.approved_policy else {
        return String::new();
    };
    let proposal = &policy.proposal;
    let mut text = String::new();
    if matches!(role, Role::Orchestrator | Role::Strategist) {
        text.push_str(&format!(
            "\nApproved project analysis: complexity {}. {}\nAgents and the checks they must pass:",
            proposal.complexity, proposal.explanation
        ));
        for a in &proposal.assignments {
            let model = match local_model(&a.model) {
                Some(model) => format!("local model {model} on the user's Mac"),
                None => format!("{} with {} reasoning", a.model, a.effort.api()),
            };
            text.push_str(&format!(
                "\n- {:?}: {model}. Checks: {}",
                a.role, a.validation
            ));
        }
        text.push_str("\nPlan from this analysis: give each milestone work that its agent can deliver and these checks can prove.");
    }
    if let Some(a) = proposal.assignments.iter().find(|a| a.role == role) {
        text.push_str(&format!(
            "\nApproved project policy (concise justification, not hidden reasoning): {}\nRequired checks: {}\nIf blocked: {}. Do not silently change the approved model or reasoning level.",
            a.reason, a.validation, a.escalate_when
        ));
    }
    text
}

pub fn prepare(
    prompt: String,
    settings: Settings,
    sources: Option<String>,
    priority: Priority,
    model: String,
    effort: Effort,
) -> Result<Draft> {
    ensure!(
        !prompt.trim().is_empty(),
        "Inserisci il prompt del progetto"
    );
    ensure!(
        effort.supported(&model),
        "Ragionamento non supportato dall'analista"
    );
    let key = scope(&prompt, &settings.workspace, sources.as_deref())?;
    let mut job = Job::new(prompt, settings);
    job.planning_only = true;
    job.settings.roles = Some(
        Role::ALL
            .into_iter()
            .map(|r| (r, Route::Model(model.clone())))
            .collect(),
    );
    job.settings.reasoning.insert(Role::Strategist, effort);
    job.settings.approved_policy = None;
    job.status = "Analisi squadra · prenotata".into();
    let draft = Draft {
        manual: false,
        job,
        scope: key,
        priority,
        proposal: None,
        error: String::new(),
        pending: true,
        local: None,
    };
    persist(&draft)?;
    save(&draft.job)?;
    Ok(draft)
}
pub(super) fn overview(root: &Path) -> Result<String> {
    let mut names = vec![];
    for item in fs::read_dir(root)?.take(100) {
        let item = item?;
        let name = item.file_name().to_string_lossy().to_string();
        if !name.starts_with('.') && !["target", "node_modules", "dist"].contains(&name.as_str()) {
            names.push(name);
        }
    }
    names.sort();
    names.truncate(40);
    let mut result = format!("Top-level names: {}\n", names.join(", "));
    for name in [
        "Cargo.toml",
        "package.json",
        "settings.gradle",
        "app/build.gradle",
    ] {
        if let Ok(path) = workspace_path(root, name) {
            if let Ok(text) = fs::read_to_string(path) {
                result.push_str(&format!("\n{name}:\n{}", clip(&redact(&text), 1200)));
            }
        }
    }
    Ok(result)
}
/// What the analyst receives. The Mac model joins the GPT catalog when the window found it.
fn packet(
    draft: &Draft,
    root: &Path,
    catalog: &[chatgpt::GptModel],
    local: Option<&provider::LocalModel>,
) -> Result<Value> {
    let mut available: Vec<String> = catalog.iter().map(|m| m.model.clone()).collect();
    let local_model = local.map(|model| {
        let id = format!("{MAC}{}", model.id);
        available.push(id.clone());
        json!({
            "id": id,
            "runs_on": "the user's Mac through Tailscale; it does not use the ChatGPT plan",
            "effort": "max: it always reasons at its maximum",
            "context_window_tokens": model.context_window(),
            "counts_toward_ceilings": false,
            "measured": MEASURED,
        })
    });
    Ok(
        json!({"task":redact(&draft.job.prompt),"project_summary":overview(root)?,"priority":draft.priority,"available_models":available,"local_model":local_model,"web_allowed":draft.job.settings.allow_web,"terminal_allowed":draft.job.settings.allow_process,"plan_remaining":"unknown; do not infer from tokens, API prices or purchased credit rates"}),
    )
}
/// The Mac always reasons at its maximum, whatever level the analyst wrote. No choice starts accepted.
fn settle(proposal: &mut Proposal) {
    for choice in &mut proposal.assignments {
        choice.accepted = false;
        if local_model(&choice.model).is_some() {
            choice.effort = Effort::Max;
        }
    }
}
/// `local` is the configured Mac model, when the Mac lists it.
pub fn analyze(
    draft: &mut Draft,
    catalog: &[chatgpt::GptModel],
    local: Option<&provider::LocalModel>,
) -> Result<()> {
    ensure!(
        draft.pending && draft.job.usage.is_empty(),
        "Questa analisi è già stata inviata: non viene ripetuta automaticamente"
    );
    draft.local = local.map(|model| model.id.clone());
    let result = (|| -> Result<()> {
        let root = draft.job.settings.workspace.canonicalize()?;
        let packet = packet(draft, &root, catalog, local)?;
        let answer = roles::reply(
            &mut draft.job,
            Role::Strategist,
            &provider::client()?,
            &mut provider::LocalContext::new(Some(65536)),
            &[
                json!({"role":"system","content":include_str!("../../prompts/team_analyst.md")}),
                json!({"role":"user","content":packet.to_string()}),
            ],
        )?;
        let mut proposal: Proposal = parse(&answer)?;
        settle(&mut proposal);
        validate(&proposal, catalog, draft.local.as_deref())?;
        draft.proposal = Some(proposal);
        draft.job.status = "Analisi squadra · proposta da approvare".into();
        Ok(())
    })();
    draft.pending = draft
        .job
        .usage
        .last()
        .is_some_and(|call| call.total.is_none());
    if let Err(error) = &result {
        draft.error = redact(&format!("{error:#}"));
        draft.job.status = "Analisi squadra · da controllare".into();
    }
    save(&draft.job)?;
    persist(draft)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> Vec<chatgpt::GptModel> {
        serde_json::from_value(json!([{"slug":"gpt-6.2-sol","display_name":"Sol"},{"slug":"gpt-6.2-astra","display_name":"Astra"},{"slug":"gpt-6-luna","display_name":"Luna"}])).unwrap()
    }
    fn settings(root: &Path) -> Settings {
        serde_json::from_value(json!({"roles":{},"workspace":root,"base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"gpt-6.2-sol","effort":"low","max_reviews":6,"allow_process":true,"allow_web":true})).unwrap()
    }
    fn proposal() -> Proposal {
        Proposal {
            complexity: "moderate".into(),
            explanation: "Bounded software change with deterministic checks".into(),
            max_calls: 5,
            max_deep_calls: 1,
            assignments: Role::ALL
                .into_iter()
                .map(|role| Assignment {
                    role,
                    model: "gpt-6.2-sol".into(),
                    effort: Effort::Low,
                    reason: "Bounded change".into(),
                    validation: "Run the tests".into(),
                    escalate_when: "A reproducible failing test remains".into(),
                    accepted: false,
                })
                .collect(),
        }
    }
    fn draft(root: &Path) -> Draft {
        Draft {
            manual: false,
            job: Job::new("Task".into(), settings(root)),
            scope: scope("Task", root, None).unwrap(),
            priority: Priority::Balanced,
            proposal: Some(proposal()),
            error: String::new(),
            pending: false,
            local: None,
        }
    }
    #[test]
    fn partial_approval_is_rejected_without_changing_configuration() {
        let root = tempfile::tempdir().unwrap();
        let mut draft = draft(root.path());
        let mut settings = settings(root.path());
        for a in &mut draft.proposal.as_mut().unwrap().assignments[..4] {
            a.accepted = true;
        }
        assert!(
            apply(
                &draft,
                &mut settings,
                "Task",
                root.path(),
                None,
                &catalog(),
                None
            )
            .is_err()
        );
        assert!(settings.approved_policy.is_none() && settings.reasoning.is_empty());
        draft.proposal.as_mut().unwrap().assignments[4].accepted = true;
        apply(
            &draft,
            &mut settings,
            "Task",
            root.path(),
            None,
            &catalog(),
            None,
        )
        .unwrap();
        let job = Job::new("Task".into(), settings);
        assert!(check_scope(&job).is_ok());
    }
    #[test]
    fn changed_task_workspace_sources_or_effort_require_new_approval() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut draft = draft(root.path());
        let mut settings = settings(root.path());
        for a in &mut draft.proposal.as_mut().unwrap().assignments {
            a.accepted = true;
        }
        assert!(
            apply(
                &draft,
                &mut settings,
                "Different",
                root.path(),
                None,
                &catalog(),
                None
            )
            .is_err()
        );
        assert!(
            apply(
                &draft,
                &mut settings,
                "Task",
                other.path(),
                None,
                &catalog(),
                None
            )
            .is_err()
        );
        assert!(
            apply(
                &draft,
                &mut settings,
                "Task",
                root.path(),
                Some("https://example.com"),
                &catalog(),
                None
            )
            .is_err()
        );
        apply(
            &draft,
            &mut settings,
            "Task",
            root.path(),
            None,
            &catalog(),
            None,
        )
        .unwrap();
        settings.reasoning.insert(Role::Executor, Effort::Max);
        assert!(check_scope(&Job::new("Task".into(), settings)).is_err());
    }
    #[test]
    fn request_ceilings_include_unknown_requests_and_do_not_spend_another_turn() {
        let root = tempfile::tempdir().unwrap();
        let mut draft = draft(root.path());
        let mut settings = settings(root.path());
        for a in &mut draft.proposal.as_mut().unwrap().assignments {
            a.accepted = true;
        }
        apply(
            &draft,
            &mut settings,
            "Task",
            root.path(),
            None,
            &catalog(),
            None,
        )
        .unwrap();
        let mut job = Job::new("Task".into(), settings);
        let request:metrics::ModelCall=serde_json::from_value(json!({"model":"gpt-6.2-sol","provider":"ChatGPT","role":"Verifier","effort":"max","started_ms":0,"duration_ms":null,"input":null,"output":null,"total":null,"cached":null,"reasoning":null,"status":"In corso / esito incerto"})).unwrap();
        job.usage.push(request.clone());
        assert!(check_request(&job, "high", false).is_err());
        assert!(check_request(&job, "low", false).is_ok());
        job.usage = vec![request; 5];
        assert!(check_request(&job, "low", false).is_err());
        assert_eq!(job.worker_gpt_turns, 0);
    }
    #[test]
    fn specialist_cannot_bypass_approved_model_and_effort() {
        let root = tempfile::tempdir().unwrap();
        let mut draft = draft(root.path());
        let mut settings = settings(root.path());
        for a in &mut draft.proposal.as_mut().unwrap().assignments {
            a.accepted = true;
        }
        apply(
            &draft,
            &mut settings,
            "Task",
            root.path(),
            None,
            &catalog(),
            None,
        )
        .unwrap();
        let job = Job::new("Task".into(), settings);
        assert!(check_model(&job, "gpt-6.2-sol", Some(Effort::Low)).is_ok());
        assert!(check_model(&job, "gpt-6.2-sol", Some(Effort::Max)).is_err());
        assert!(check_model(&job, "gpt-6.2-astra", None).is_err());
    }
    #[test]
    fn malformed_catalog_choices_duplicates_and_impossible_limits_are_rejected() {
        let mut p = proposal();
        p.assignments[0].model = "invented".into();
        assert!(validate(&p, &catalog(), None).is_err());
        p = proposal();
        p.assignments[1].role = p.assignments[0].role;
        assert!(validate(&p, &catalog(), None).is_err());
        p = proposal();
        p.max_deep_calls = 0;
        p.assignments[0].effort = Effort::High;
        assert!(validate(&p, &catalog(), None).is_err());
    }
    #[test]
    fn old_settings_keep_legacy_defaults_and_new_levels_survive_checkpoints() {
        let root = tempfile::tempdir().unwrap();
        let mut settings = settings(root.path());
        assert_eq!(settings.reasoning_for(Role::Executor), Effort::Low);
        assert_eq!(settings.reasoning_for(Role::Verifier), Effort::High);
        settings.reasoning.insert(Role::Executor, Effort::Max);
        let restored: Settings =
            serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(restored.reasoning_for(Role::Executor), Effort::Max);
    }
    #[test]
    fn mac_choices_follow_the_offered_model_and_stay_out_of_the_limits() {
        let root = tempfile::tempdir().unwrap();
        let mut draft = draft(root.path());
        let p = draft.proposal.as_mut().unwrap();
        for a in &mut p.assignments {
            if matches!(a.role, Role::Executor | Role::Learning) {
                a.model = format!("{MAC}qwen-prova");
                a.accepted = true;
            }
        }
        settle(p);
        assert!(p.assignments.iter().all(|a| !a.accepted));
        assert!(
            p.assignments
                .iter()
                .all(|a| local_model(&a.model).is_none() || a.effort == Effort::Max)
        );
        // The Mac reasons at its maximum without spending deep ChatGPT requests.
        p.max_deep_calls = 0;
        assert!(validate(p, &catalog(), Some("qwen-prova")).is_ok());
        assert!(validate(p, &catalog(), None).is_err());
        assert!(validate(p, &catalog(), Some("altro")).is_err());
        for a in &mut p.assignments {
            a.accepted = true;
        }
        let mut settings = settings(root.path());
        assert!(
            apply(
                &draft,
                &mut settings,
                "Task",
                root.path(),
                None,
                &catalog(),
                None
            )
            .is_err()
        );
        assert!(settings.approved_policy.is_none());
        apply(
            &draft,
            &mut settings,
            "Task",
            root.path(),
            None,
            &catalog(),
            Some("qwen-prova"),
        )
        .unwrap();
        assert!(settings.route(Role::Executor) == Route::Local);
        assert!(settings.route(Role::Learning) == Route::Local);
        assert_eq!(settings.qwen, "qwen-prova");
        assert_eq!(settings.model_for(Role::Verifier), "gpt-6.2-sol");
        assert!(!settings.reasoning.contains_key(&Role::Executor));
        assert!(check_scope(&Job::new("Task".into(), settings.clone())).is_ok());
        let mut other = settings.clone();
        other.qwen = "altro".into();
        assert!(check_scope(&Job::new("Task".into(), other)).is_err());
        let mut moved = settings;
        moved
            .roles
            .as_mut()
            .unwrap()
            .insert(Role::Executor, Route::Model("gpt-6.2-sol".into()));
        assert!(check_scope(&Job::new("Task".into(), moved)).is_err());
    }
    #[test]
    fn planners_receive_the_whole_analysis_and_each_agent_its_line() {
        let root = tempfile::tempdir().unwrap();
        let mut settings = settings(root.path());
        assert!(instruction(&settings, Role::Orchestrator).is_empty());
        let mut proposal = proposal();
        proposal.assignments[2].model = format!("{MAC}qwen-prova");
        proposal.assignments[2].validation = "Run cargo test".into();
        settings.approved_policy = Some(ApprovedPolicy {
            scope: String::new(),
            proposal,
        });
        for role in [Role::Orchestrator, Role::Strategist] {
            let text = instruction(&settings, role);
            assert!(text.contains("complexity moderate. Bounded software change"));
            assert!(text.contains(
                "- Executor: local model qwen-prova on the user's Mac. Checks: Run cargo test"
            ));
            assert!(text.contains("- Verifier: gpt-6.2-sol with low reasoning"));
            assert!(text.contains("Approved project policy"));
        }
        let own = instruction(&settings, Role::Executor);
        assert!(own.contains("Required checks: Run cargo test"));
        assert!(!own.contains("complexity"));
    }
    #[test]
    fn the_analyst_sees_the_mac_only_when_the_window_found_it() {
        let root = tempfile::tempdir().unwrap();
        let draft = draft(root.path());
        let without = packet(&draft, root.path(), &catalog(), None).unwrap();
        assert!(without["local_model"].is_null());
        assert_eq!(without["available_models"].as_array().unwrap().len(), 3);
        let mac: provider::LocalModel =
            serde_json::from_value(json!({"id":"qwen-prova","meta":{"n_ctx":262144}})).unwrap();
        let with = packet(&draft, root.path(), &catalog(), Some(&mac)).unwrap();
        assert!(
            with["available_models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m == "mac:qwen-prova")
        );
        assert_eq!(with["local_model"]["context_window_tokens"], 262144);
        let prompt = include_str!("../../prompts/team_analyst.md");
        assert!(!prompt.contains("GPT only") && prompt.contains("local_model"));
    }
}
