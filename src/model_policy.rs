use crate::{
    chatgpt::GptModel,
    engine::{Role, Route, metrics::ModelCall},
};
use std::collections::BTreeMap;

pub const CHECKED: &str = "07/12/2026";
pub const API_SOURCE: &str = "https://developers.openai.com/api/docs/pricing";
pub const PLAN_SOURCE: &str = "https://learn.chatgpt.com/docs/pricing";
pub const SELECTION_SOURCE: &str = "https://developers.openai.com/api/docs/guides/model-selection";
pub const LIMITATION: &str = "Riferimento Standard: stime di input/output e cache letta. Non sono addebiti, quota residua o consumo effettivo del piano. Esclusi strumenti, immagini, scritture cache API, sovrapprezzi regionali e modalità accelerate. I crediti si riferiscono al listino acquistabile, non alla quota inclusa. Prezzi verificati il 07/12/2026; da ricontrollare se il listino cambia.";

pub struct Card {
    pub id: &'static str,
    /// Standard, short-context prices per million tokens: input, cache read, output.
    pub usd: [f64; 3],
    pub credits: [f64; 3],
    pub strengths: &'static str,
}
pub const CARDS: [Card; 5] = [
    Card {
        id: "gpt-6-luna",
        usd: [0.1, 0.01, 0.5],
        credits: [2.5, 0.25, 12.5],
        strengths: "Estrazioni e sintesi brevi, modifiche con risultato preciso. Nel nostro studio: tre JSON invalidi; non consigliato come autore scientifico principale.",
    },
    Card {
        id: "gpt-6.1-terra",
        usd: [1., 0.05, 5.],
        credits: [25., 1.25, 125.],
        strengths: "Lettura di schermate, ragionamento visivo e scrittura. Alternativa da collaudare: nessun confronto locale in DueAgenti.",
    },
    Card {
        id: "gpt-6.2-sol",
        usd: [2., 0.1, 10.],
        credits: [50., 2.5, 250.],
        strengths: "Codice, strumenti e incarichi generali. Buon punto di partenza per il rapporto tra capacità e costo; studio passato al primo tentativo.",
    },
    Card {
        id: "gpt-6.2-astra",
        usd: [8., 0.4, 40.],
        credits: [200., 10., 1000.],
        strengths: "Strategie, ricerca complessa, critica e design. Nel nostro studio meno token e tempo di Sol, ma equivalente economico maggiore.",
    },
    Card {
        id: "gpt-6.1-sol",
        usd: [2., 0.1, 10.],
        credits: [50., 2.5, 250.],
        strengths: "Alternativa a Sol 6.2 quando non disponibile. L'API ha regole di contesto diverse dall'uso incluso nel piano.",
    },
];

pub fn card(id: &str) -> Option<&'static Card> {
    CARDS.iter().find(|c| c.id == id)
}
pub fn preferred(role: Role) -> &'static str {
    match role {
        Role::Orchestrator | Role::Executor => "gpt-6.2-sol",
        Role::Strategist | Role::Verifier => "gpt-6.2-astra",
        Role::Learning => "gpt-6-luna",
    }
}
pub fn reason(role: Role) -> &'static str {
    match role {
        Role::Orchestrator => {
            "Sol per distribuire compiti e controllare lo stato. Riserva Astra alle decisioni difficili."
        }
        Role::Strategist => {
            "Astra per ipotesi, architettura e scelte con molti vincoli. Piano breve e riusabile."
        }
        Role::Executor => {
            "Sol per scrivere codice e usare gli strumenti. Luna solo per operazioni brevi con verifica precisa; ha fallito il formato del protocollo complesso."
        }
        Role::Verifier => {
            "Astra per critica costruttiva e controllo delle prove. Prima esegui controlli deterministici, poi invia solo le prove necessarie."
        }
        Role::Learning => {
            "Luna per sintetizzare brevemente lezioni già verificate. Non deve aggiungere fatti o sostituire il giudizio scientifico."
        }
    }
}
pub fn suggested(role: Role, models: &[GptModel]) -> Option<&'static str> {
    let order = match role {
        Role::Orchestrator | Role::Executor => ["gpt-6.2-sol", "gpt-6.1-sol", "gpt-6.2-astra"],
        Role::Strategist | Role::Verifier => ["gpt-6.2-astra", "gpt-6.2-sol", "gpt-6.1-sol"],
        Role::Learning => ["gpt-6-luna", "gpt-6.2-sol", "gpt-6.1-sol"],
    };
    order
        .into_iter()
        .find(|id| models.iter().any(|m| m.model == *id))
}
pub fn preset(models: &[GptModel]) -> anyhow::Result<BTreeMap<Role, Route>> {
    Role::ALL
        .into_iter()
        .map(|role| {
            let model = suggested(role, models).ok_or_else(|| {
                anyhow::anyhow!(
                    "Nessun modello consigliato disponibile per {}",
                    role.label()
                )
            })?;
            Ok((role, Route::Model(model.into())))
        })
        .collect()
}

#[derive(Default)]
pub struct Estimate {
    pub usd: f64,
    pub credits: f64,
    pub priced: usize,
    pub unpriced: usize,
}
fn weighted(tokens: [u64; 3], rate: [f64; 3]) -> f64 {
    tokens
        .into_iter()
        .zip(rate)
        .map(|(n, r)| n as f64 * r / 1_000_000.)
        .sum()
}
/// Per-request calculation: a long input changes the price of the whole request.
/// Purchased-credit projection is withheld above 272k: no rule for that case is assumed.
pub fn estimate(calls: &[ModelCall]) -> Estimate {
    let mut result = Estimate::default();
    for call in calls {
        let parts = (call.input, call.cached, call.output, call.total);
        let Some(rate) = card(&call.model).filter(|_| call.provider == "ChatGPT") else {
            result.unpriced += 1;
            continue;
        };
        let (Some(input), Some(cached), Some(output), Some(total)) = parts else {
            result.unpriced += 1;
            continue;
        };
        if cached > input || input.checked_add(output) != Some(total) || input > 272_000 {
            result.unpriced += 1;
            continue;
        }
        let tokens = [input - cached, cached, output];
        result.usd += weighted(tokens, rate.usd);
        result.credits += weighted(tokens, rate.credits);
        result.priced += 1;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn call(model: &str, input: u64, cached: u64, output: u64) -> ModelCall {
        serde_json::from_value(serde_json::json!({"model":model,"provider":"ChatGPT","role":"Executor","effort":"low","started_ms":0,"duration_ms":1,"input":input,"cached":cached,"output":output,"total":input+output,"reasoning":output/2,"status":"Completata"})).unwrap()
    }
    #[test]
    fn cache_and_reasoning_are_not_billed_twice() {
        let estimate = estimate(&[call("gpt-6.2-sol", 100_000, 20_000, 10_000)]);
        assert!((estimate.usd - 0.262).abs() < 1e-10);
        assert!((estimate.credits - 6.55).abs() < 1e-10);
        assert_eq!((estimate.priced, estimate.unpriced), (1, 0));
    }
    #[test]
    fn unknown_models_usage_and_long_context_remain_unpriced() {
        let mut missing = call("gpt-6.2-astra", 100, 0, 20);
        missing.cached = None;
        let mut local = call("gpt-6.2-sol", 100, 0, 20);
        local.provider = "Mac".into();
        let result = estimate(&[
            missing,
            local,
            call("unknown", 100, 0, 20),
            call("gpt-6.2-sol", 272_001, 0, 20),
            call("gpt-6.2-sol", 100, 101, 20),
        ]);
        assert_eq!((result.priced, result.unpriced), (0, 5));
        assert_eq!(result.usd, 0.);
    }
    #[test]
    fn balanced_profile_honors_catalog_without_local_or_silent_luna_executor() {
        let catalog:Vec<GptModel>=serde_json::from_value(serde_json::json!([
            {"slug":"gpt-6-luna","display_name":"Luna"},{"slug":"gpt-6.2-sol","display_name":"Sol"},{"slug":"gpt-6.2-astra","display_name":"Astra"}
        ])).unwrap();
        let routes = preset(&catalog).unwrap();
        for role in Role::ALL {
            assert!(matches!(&routes[&role],Route::Model(id) if id==preferred(role)));
        }
        assert!(preset(&catalog[..1]).is_err());
        assert!(preset(&[]).is_err());
        assert_eq!(
            suggested(Role::Verifier, &catalog[..2]),
            Some("gpt-6.2-sol")
        );
    }
    #[test]
    fn real_trial_fewer_tokens_do_not_imply_lower_cost() {
        let sol = [
            call("gpt-6.2-sol", 2387, 0, 4074),
            call("gpt-6.2-astra", 6236, 0, 565),
        ];
        let astra = [
            call("gpt-6.2-astra", 2387, 0, 2780),
            call("gpt-6.2-astra", 4941, 0, 477),
        ];
        let sol_price = estimate(&sol);
        let astra_price = estimate(&astra);
        assert!(
            sol.iter().map(|c| c.total.unwrap()).sum::<u64>()
                > astra.iter().map(|c| c.total.unwrap()).sum::<u64>()
        );
        assert!(sol_price.usd < astra_price.usd && sol_price.credits < astra_price.credits);
        assert!((sol_price.usd - 0.118002).abs() < 1e-10);
        assert!((astra_price.usd - 0.188904).abs() < 1e-10);
    }
    #[test]
    fn pricing_each_call_prevents_summing_inputs_into_long_context() {
        let calls: Vec<_> = (0..4)
            .map(|_| call("gpt-6.2-sol", 100_000, 0, 1_000))
            .collect();
        let result = estimate(&calls);
        assert_eq!((result.priced, result.unpriced), (4, 0));
        assert!((result.usd - 0.84).abs() < 1e-10);
    }
}
