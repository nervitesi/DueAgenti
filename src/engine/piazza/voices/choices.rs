//! Explicit substitutes inherit the voice's permissions and shared spending ceilings.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub struct Fallback {
    pub route: Route,
    pub effort: Effort,
    #[serde(default)]
    pub local_model: String,
    pub reason: String,
}
pub struct Choice {
    pub route: Route,
    pub model: String,
    pub effort: Effort,
    pub reason: String,
}
fn model<'a>(route: &'a Route, local: &'a str, settings: &'a Settings) -> &'a str {
    match route {
        Route::Subscription => &settings.gpt,
        Route::Model(id) => id,
        Route::Local => {
            if local.trim().is_empty() {
                &settings.qwen
            } else {
                local.trim()
            }
        }
    }
}
impl Fallback {
    pub fn new(model: &str) -> Self {
        Self{route:Route::Model(model.into()),effort:Effort::Low,local_model:String::new(),reason:"Sostituto solo se il modello precedente è indisponibile prima dell’invio; stessi permessi e budget della voce.".into()}
    }
    pub fn model<'a>(&'a self, settings: &'a Settings) -> &'a str {
        model(&self.route, &self.local_model, settings)
    }
}
impl Profile {
    pub fn choice(&self, settings: &Settings, index: usize) -> Result<Choice> {
        if index == 0 {
            return Ok(Choice {
                route: self.route.clone(),
                model: self.model(settings).into(),
                effort: self.effort,
                reason: self.reason.clone(),
            });
        }
        let c = self
            .fallbacks
            .get(index - 1)
            .context("Sostituto non dichiarato nella voce")?;
        Ok(Choice {
            route: c.route.clone(),
            model: c.model(settings).into(),
            effort: c.effort,
            reason: format!(
                "{}\nSostituto preapprovato {index}: {}",
                self.reason, c.reason
            ),
        })
    }
    pub fn validate_choices(&self, settings: &Settings) -> Result<()> {
        ensure!(self.fallbacks.len() <= 2, "Massimo due sostituti per voce");
        ensure!(
            self.local_model.len() <= 512,
            "Identificativo locale troppo lungo"
        );
        for index in 0..=self.fallbacks.len() {
            let c = self.choice(settings, index)?;
            ensure!(
                !c.model.trim().is_empty() && c.model.trim() == c.model && c.model.len() <= 512,
                "Modello mancante o troppo lungo"
            );
            ensure!(
                c.route == Route::Local || c.effort.supported(&c.model),
                "Livello non supportato per {}",
                c.model
            );
            if index > 0 {
                let f = &self.fallbacks[index - 1];
                ensure!(
                    !f.reason.trim().is_empty()
                        && f.reason.len() <= 4000
                        && f.local_model.len() <= 512,
                    "Motivazione o identificativo del sostituto non validi"
                );
            }
        }
        Ok(())
    }
    pub fn needs_local(&self) -> bool {
        self.route == Route::Local || self.fallbacks.iter().any(|c| c.route == Route::Local)
    }
    pub(super) fn extend_fingerprint(
        &self,
        settings: &Settings,
        primary_hash: String,
    ) -> Result<String> {
        // Existing profiles keep the exact v3 consent and already-paid receipts.
        if self.fallbacks.is_empty() && self.local_model.is_empty() {
            return Ok(primary_hash);
        }
        let mut targets = vec![];
        let mut cloud = false;
        for index in 0..=self.fallbacks.len() {
            let c = self.choice(settings, index)?;
            let local = c.route == Route::Local;
            cloud |= !local;
            targets.push(json!({"index":index,"route":c.route,"model":c.model,"effort":c.effort,"reason":c.reason,
                "declared_window":(!local).then(||settings.model_contexts.get(&c.model))}));
        }
        let body = serde_json::to_vec(
            &json!({"version":4,"primary":primary_hash,"targets":targets,
            "local_endpoint":self.needs_local().then_some(&settings.base),"gpt_budget":cloud.then_some(settings.gpt_token_budget)}),
        )?;
        Ok(studies::file_hash(&body))
    }
}
