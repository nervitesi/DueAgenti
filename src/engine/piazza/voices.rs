//! Stable identities and explicit per-voice configuration. No transport or discovery here.
use super::*;
use crate::reasoning::Effort;
mod choices;
pub use choices::Fallback;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceId {
    Orchestrator,
    Inventor,
    Researcher,
    Architect,
    Builder,
    Critic,
    Verifier,
    Librarian,
    Optimizer,
}

impl VoiceId {
    pub const ALL: [Self; 9] = [
        Self::Orchestrator,
        Self::Inventor,
        Self::Researcher,
        Self::Architect,
        Self::Builder,
        Self::Critic,
        Self::Verifier,
        Self::Librarian,
        Self::Optimizer,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Inventor => "inventor",
            Self::Researcher => "researcher",
            Self::Architect => "architect",
            Self::Builder => "builder",
            Self::Critic => "critic",
            Self::Verifier => "verifier",
            Self::Librarian => "librarian",
            Self::Optimizer => "optimizer",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Orchestrator => "Orchestratore",
            Self::Inventor => "Inventore",
            Self::Researcher => "Ricercatore",
            Self::Architect => "Architetto",
            Self::Builder => "Esecutore",
            Self::Critic => "Avvocato del diavolo",
            Self::Verifier => "Verificatore",
            Self::Librarian => "Bibliotecario",
            Self::Optimizer => "Ottimizzatore",
        }
    }
    pub fn role(self) -> Role {
        match self {
            Self::Orchestrator => Role::Orchestrator,
            Self::Inventor | Self::Architect => Role::Strategist,
            Self::Builder | Self::Researcher => Role::Executor,
            Self::Critic | Self::Verifier => Role::Verifier,
            Self::Librarian | Self::Optimizer => Role::Learning,
        }
    }
    pub fn agent(self) -> String {
        format!("Piazza · {}", self.key())
    }
    pub fn instructions(self, language: &str, scope: &str) -> String {
        let common = prompts::fill(
            prompts::PIAZZA_BASE,
            &[
                ("voice_id", &self.key()),
                ("language", &language),
                ("scope", &scope),
            ],
        );
        let specific = match self {
            Self::Orchestrator => prompts::text(prompts::PIAZZA_ORCHESTRATOR),
            Self::Inventor => prompts::text(prompts::PIAZZA_INVENTOR),
            Self::Researcher => prompts::text(prompts::PIAZZA_RESEARCHER),
            Self::Architect => prompts::text(prompts::PIAZZA_ARCHITECT),
            Self::Builder => prompts::text(prompts::PIAZZA_BUILDER),
            Self::Critic => prompts::text(prompts::PIAZZA_CRITIC),
            Self::Verifier => prompts::text(prompts::PIAZZA_VERIFIER),
            Self::Librarian => prompts::text(prompts::PIAZZA_LIBRARIAN),
            Self::Optimizer => prompts::text(prompts::PIAZZA_OPTIMIZER),
        };
        format!("{common}\n\n{specific}")
    }

    pub fn parse(value: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|id| id.key() == value || id.label().eq_ignore_ascii_case(value))
            .with_context(|| format!("Voce sconosciuta: {value}"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    pub read: bool,
    pub write: bool,
    pub process: bool,
    pub web: bool,
    pub graphics: bool,
    pub trials: bool,
}

impl Tools {
    pub fn intersect(&self, settings: &Settings, discussion: bool) -> Self {
        Self {
            read: self.read,
            write: self.write && !discussion,
            process: self.process && settings.allow_process && !discussion,
            web: self.web && settings.allow_web,
            graphics: self.graphics && (settings.gpt_art || settings.gpt_vectors) && !discussion,
            trials: self.trials && settings.allow_process && !discussion,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Materials {
    Assigned,
    Thread,
    #[default]
    Room,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: VoiceId,
    pub enabled: bool,
    pub route: Route,
    pub effort: Effort,
    #[serde(default)]
    pub local_model: String,
    #[serde(default)]
    pub fallbacks: Vec<Fallback>,
    pub tools: Tools,
    pub materials: Materials,
    pub priority: u8,
    pub max_calls: u32,
    pub max_tokens: u64,
    pub reason: String,
    #[serde(default)]
    pub accepted_hash: String,
    #[serde(default)]
    pub accepted_scope: String,
}

impl Profile {
    pub fn new(id: VoiceId, model: &str) -> Self {
        Self {
            id,enabled:matches!(id,VoiceId::Orchestrator|VoiceId::Builder|VoiceId::Critic),
            route:Route::Model(model.into()),
            effort:if matches!(id,VoiceId::Critic|VoiceId::Verifier|VoiceId::Inventor) { Effort::High } else { Effort::Low },
            local_model:String::new(),fallbacks:vec![],
            tools:Tools {
                read:true,write:id==VoiceId::Builder,process:id==VoiceId::Builder,
                web:id==VoiceId::Researcher,graphics:false,trials:false,
            },
            materials:Materials::Room,priority:50,max_calls:8,max_tokens:0,
            reason:"Profilo manuale modificabile: controlla modello, strumenti e limiti prima di accettare.".into(),
            accepted_hash:String::new(),accepted_scope:String::new(),
        }
    }
    pub fn accept_for(
        &mut self,
        settings: &Settings,
        prompt: &str,
        discussion: bool,
    ) -> Result<()> {
        self.accepted_scope = team::scope(prompt, &settings.workspace, None)?;
        self.accept(settings, discussion)
    }
    pub fn model<'a>(&'a self, settings: &'a Settings) -> &'a str {
        match &self.route {
            Route::Model(model) => model,
            Route::Subscription => &settings.gpt,
            Route::Local => {
                if self.local_model.trim().is_empty() {
                    &settings.qwen
                } else {
                    self.local_model.trim()
                }
            }
        }
    }
    pub fn fingerprint(&self, settings: &Settings, discussion: bool) -> Result<String> {
        let body = serde_json::to_vec(&(
            (
                3,
                (self.route != Route::Local)
                    .then(|| settings.model_contexts.get(self.model(settings))),
                (self.route == Route::Local).then_some(&settings.base),
                (self.route != Route::Local).then_some(settings.gpt_token_budget),
                policy::grant_limits(settings),
            ),
            self.id,
            self.enabled,
            &self.route,
            self.model(settings),
            self.effort,
            &self.tools,
            self.tools.intersect(settings, discussion),
            self.materials,
            self.priority,
            self.max_calls,
            self.max_tokens,
            &self.reason,
            (&settings.workspace, &self.accepted_scope),
            discussion,
        ))?;
        let primary = ring::digest::digest(&ring::digest::SHA256, &body)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let hash = self.extend_fingerprint(settings, primary)?;
        if let Some(scenario) = settings.piazza.as_ref().and_then(|c| c.simulation.as_ref()) {
            return super::inbox::digest(&("isolated-simulation-v1", hash, scenario));
        }
        Ok(hash)
    }
    pub fn approved(&self, settings: &Settings, discussion: bool) -> bool {
        !self.accepted_hash.is_empty()
            && self
                .fingerprint(settings, discussion)
                .is_ok_and(|hash| hash == self.accepted_hash)
    }
    /// Call only from an authenticated user configuration action; profile imports must clear it.
    pub fn accept(&mut self, settings: &Settings, discussion: bool) -> Result<()> {
        self.validate_choices(settings)?;
        let model = self.model(settings).trim();
        ensure!(!model.is_empty(), "Seleziona un modello prima di accettare");
        ensure!(
            self.route == Route::Local || self.effort.supported(model),
            "Ragionamento non disponibile per {model}"
        );
        ensure!(
            (1..=1000).contains(&self.max_calls) && self.priority <= 100,
            "Limiti del profilo non validi"
        );
        ensure!(self.reason.len() <= 8000, "Motivazione troppo lunga");
        self.accepted_hash = self.fingerprint(settings, discussion)?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedVoice {
    pub id: VoiceId,
    pub agent: String,
    pub role: Role,
    pub model: String,
    pub local: bool,
    pub effort: String,
    pub tools: Tools,
    pub materials: Materials,
    pub reason: String,
    pub consent_hash: String,
    #[serde(default, skip_serializing_if = "primary_choice")]
    pub choice_index: usize,
}

fn primary_choice(index: &usize) -> bool {
    *index == 0
}
impl ResolvedVoice {
    /// Resolve again at the actual send boundary; callers cannot manufacture a wider target.
    pub fn check(&self, job: &Job) -> Result<()> {
        let config = job
            .settings
            .piazza
            .as_ref()
            .context("Configurazione Piazza assente")?;
        ensure!(config.schema == 1, "Versione Piazza non supportata");
        let profile = config.profiles.get(&self.id).context("Voce assente")?;
        if !profile.accepted_scope.is_empty() {
            ensure!(
                profile.accepted_scope == team::scope(mandate(job), &job.settings.workspace, None)?,
                "Mandato cambiato dopo l'approvazione"
            );
        }
        ensure!(
            resolve_inner(job, profile, config.discussion(), true, self.choice_index)? == *self,
            "Destinazione della voce cambiata dopo la risoluzione"
        );
        Ok(())
    }
    pub fn authorize(&self, job: &Job) -> Result<()> {
        let config = job
            .settings
            .piazza
            .as_ref()
            .context("Configurazione assente")?;
        ensure!(config.schema == 1, "Versione non supportata");
        let profile = config.profiles.get(&self.id).context("Voce assente")?;
        ensure!(
            profile.accepted_scope.is_empty()
                || profile.accepted_scope
                    == team::scope(mandate(job), &job.settings.workspace, None)?,
            "Mandato cambiato"
        );
        ensure!(
            resolve_inner(job, profile, config.discussion(), false, self.choice_index)? == *self,
            "Profilo o strumenti cambiati"
        );
        Ok(())
    }
    pub fn remaining_tokens(&self, job: &Job) -> Option<u64> {
        let cap = job
            .settings
            .piazza
            .as_ref()?
            .profiles
            .get(&self.id)?
            .max_tokens;
        (cap > 0).then(|| {
            cap.saturating_sub(policy::unknown_tokens(job, Some(self.id)).unwrap_or(u64::MAX))
                .saturating_sub(
                    job.usage
                        .iter()
                        .filter(|c| {
                            c.voice_id == Some(self.id)
                                || (c.voice_id.is_none() && c.agent == self.agent)
                        })
                        .filter_map(|c| c.total)
                        .fold(0u64, u64::saturating_add),
                )
        })
    }
}

pub fn resolve(job: &Job, profile: &Profile, discussion: bool) -> Result<ResolvedVoice> {
    resolve_inner(job, profile, discussion, true, 0)
}
pub fn resolve_choice(
    job: &Job,
    profile: &Profile,
    discussion: bool,
    index: usize,
) -> Result<ResolvedVoice> {
    resolve_inner(job, profile, discussion, true, index)
}
fn resolve_inner(
    job: &Job,
    profile: &Profile,
    discussion: bool,
    check_limits: bool,
    choice_index: usize,
) -> Result<ResolvedVoice> {
    ensure!(
        profile.enabled,
        "La voce {} non è attiva",
        profile.id.label()
    );
    ensure!(
        profile.approved(&job.settings, discussion),
        "Accetta la configurazione di {}",
        profile.id.label()
    );
    ensure!(
        (1..=1000).contains(&profile.max_calls),
        "Il limite chiamate deve essere fra 1 e 1000"
    );
    ensure!(profile.priority <= 100, "Priorità fuori intervallo");
    profile.validate_choices(&job.settings)?;
    let choice = profile.choice(&job.settings, choice_index)?;
    let local = choice.route == Route::Local;
    let model = choice.model.trim();
    ensure!(
        !model.is_empty(),
        "Seleziona un modello per {}",
        profile.id.label()
    );
    ensure!(
        local || choice.effort.supported(model),
        "Livello non disponibile per {model}"
    );
    let agent = profile.id.agent();
    let calls = job
        .usage
        .iter()
        .filter(|call| {
            call.voice_id == Some(profile.id) || (call.voice_id.is_none() && call.agent == agent)
        })
        .collect::<Vec<_>>();
    ensure!(
        !check_limits || calls.len() < profile.max_calls as usize,
        "Limite chiamate della voce raggiunto"
    );
    let reserved = if check_limits && profile.max_tokens > 0 {
        policy::unknown_tokens(job, Some(profile.id))?
    } else {
        0
    };
    let known = calls
        .iter()
        .filter_map(|call| call.total)
        .fold(0u64, u64::saturating_add);
    ensure!(
        !check_limits
            || profile.max_tokens == 0
            || known.saturating_add(reserved) < profile.max_tokens,
        "Limite token della voce raggiunto"
    );
    Ok(ResolvedVoice {
        id: profile.id,
        agent,
        role: profile.id.role(),
        model: model.into(),
        local,
        effort: if local {
            "xhigh".into()
        } else {
            choice.effort.api().into()
        },
        tools: profile.tools.intersect(&job.settings, discussion),
        materials: profile.materials,
        reason: choice.reason,
        consent_hash: profile.accepted_hash.clone(),
        choice_index,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_voice_has_a_stable_id_and_a_specific_non_authoritative_prompt() {
        let scope = "Only read this project's supplied evidence. No new permissions.";
        let mut ids = BTreeSet::new();
        for id in VoiceId::ALL {
            assert!(ids.insert(id.key()));
            let prompt = id.instructions("italiano", scope);
            assert!(prompt.contains(id.key()) && prompt.contains(scope));
            assert!(prompt.contains("Rust assigns") && prompt.contains("requested_action"));
            assert_eq!(VoiceId::parse(id.key()).unwrap(), id);
        }
        assert_eq!(ids.len(), 9);
    }
}
