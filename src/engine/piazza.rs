//! Piazza foundations. Legacy jobs retain their original route and state.
use super::*;
pub mod analysis;
pub mod commands;
pub mod events;
pub mod handoff;
pub mod inbox;
mod materials;
pub mod payloads;
pub(super) mod persistence;
pub(super) mod policy;
pub mod protocol;
mod recall;
pub mod reconcile;
mod routing;
pub(super) mod runtime;
pub use runtime::{IntentStatus, Request};
pub mod scheduler;
pub mod simulation;
pub mod voices;
use voices::{Profile, VoiceId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    #[default]
    Discussion,
    Delivery,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Savings,
    #[default]
    Balanced,
    Quality,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema: u32,
    pub purpose: Purpose,
    pub priority: Priority,
    pub profiles: BTreeMap<VoiceId, Profile>,
    pub max_cycles: u32,
    pub max_deep_calls: u32,
    pub initial_analysis: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulation: Option<simulation::Scenario>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema: 1,
            purpose: Purpose::Discussion,
            priority: Priority::Balanced,
            profiles: BTreeMap::new(),
            max_cycles: 12,
            max_deep_calls: 6,
            initial_analysis: false,
            simulation: None,
        }
    }
}

pub fn mandate(job: &Job) -> &str {
    job.piazza
        .as_ref()
        .and_then(|s| s.goals.last())
        .map_or(job.prompt.as_str(), |r| r.text.as_str())
}

impl Config {
    pub fn validate_job(&self, job: &Job) -> Result<()> {
        simulation::validate(job)?;
        self.validate(&job.settings)?;
        ensure!(
            job.experiment.is_none(),
            "Un esperimento storico non diventa automaticamente una Piazza"
        );
        let scope = team::scope(mandate(job), &job.settings.workspace, None)?;
        for profile in self.profiles.values().filter(|p| p.enabled) {
            ensure!(
                !profile.accepted_scope.is_empty() && profile.accepted_scope == scope,
                "Riapprova {} per il mandato e il progetto correnti",
                profile.id.label()
            );
        }
        Ok(())
    }

    pub fn manual(settings: &Settings) -> Self {
        let mut config = Self::default();
        for id in VoiceId::ALL {
            let mut profile = Profile::new(id, &settings.gpt);
            profile.route = Route::Subscription;
            config.profiles.insert(id, profile);
        }
        config
    }
    pub fn discussion(&self) -> bool {
        self.purpose == Purpose::Discussion
    }
    pub fn validate(&self, settings: &Settings) -> Result<()> {
        ensure!(
            self.schema == 1,
            "Profilo Piazza versione {} non supportata: sola lettura",
            self.schema
        );
        ensure!(
            !self.initial_analysis,
            "Analista Piazza ancora da configurare: usa la scelta manuale"
        );
        ensure!(
            (1..=1000).contains(&self.max_cycles),
            "Limite cicli fuori intervallo"
        );
        ensure!(
            self.max_deep_calls <= self.max_cycles,
            "Il limite profondo supera quello totale"
        );
        ensure!(
            self.profiles.iter().all(|(id, p)| *id == p.id),
            "Identità del profilo non coerente"
        );
        let active = self
            .profiles
            .values()
            .filter(|p| p.enabled)
            .collect::<Vec<_>>();
        ensure!(!active.is_empty(), "Attiva almeno una voce");
        for profile in active {
            ensure!(
                profile.approved(settings, self.discussion()),
                "Accetta la configurazione di {}",
                profile.id.label()
            );
        }
        Ok(())
    }
    /// External configuration files are suggestions, never a new grant of consent.
    pub fn imported(text: &str) -> Result<Self> {
        ensure!(text.len() <= 256_000, "Profilo troppo grande");
        let mut config: Self = serde_json::from_str(text)?;
        ensure!(config.schema == 1, "Versione profilo non supportata");
        ensure!(
            config.simulation.is_none(),
            "Una fixture non è un profilo importabile"
        );
        for profile in config.profiles.values_mut() {
            profile.accepted_hash.clear();
            profile.accepted_scope.clear();
        }
        Ok(config)
    }
    pub fn needs_local(&self) -> bool {
        self.profiles.values().any(|p| p.enabled && p.needs_local())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_import_never_imports_consent_and_disabled_voices_do_not_block() {
        let mut job = memory::tests::job();
        job.settings.workspace = PathBuf::from("progetto-autorizzato");
        let mut config = Config::manual(&job.settings);
        for profile in config.profiles.values_mut() {
            if profile.enabled {
                profile.accept(&job.settings, true).unwrap();
            }
        }
        config.validate(&job.settings).unwrap();
        let imported = Config::imported(&serde_json::to_string(&config).unwrap()).unwrap();
        assert!(imported.validate(&job.settings).is_err());
        assert!(
            imported
                .profiles
                .values()
                .all(|p| p.accepted_hash.is_empty())
        );
        config.profiles.get_mut(&VoiceId::Critic).unwrap().enabled = false;
        config.validate(&job.settings).unwrap();
        config.purpose = Purpose::Delivery;
        assert!(config.validate(&job.settings).is_err());
    }
    #[test]
    fn permission_model_and_workspace_changes_invalidate_only_dependent_voice_consent() {
        let mut job = memory::tests::job();
        let mut builder = Profile::new(VoiceId::Builder, "gpt-6.2-sol");
        builder.accept(&job.settings, true).unwrap();
        assert!(builder.approved(&job.settings, true));
        builder.route = Route::Model("gpt-6.2-astra".into());
        assert!(!builder.approved(&job.settings, true));
        builder.accept(&job.settings, true).unwrap();
        job.settings.workspace = PathBuf::from("altro-progetto");
        assert!(!builder.approved(&job.settings, true));
        assert!(!Config::manual(&job.settings).needs_local());
        let effective = builder.tools.intersect(&job.settings, true);
        assert!(!effective.write && !effective.process && !effective.graphics && !effective.trials);
    }
}

#[cfg(test)]
mod transport_tests;

#[cfg(test)]
#[path = "piazza/audit_tests.rs"]
mod audit_tests;
