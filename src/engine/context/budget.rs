//! Conservative transport preflight. Provider usage remains authoritative.
use super::*;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Volume {
    pub bytes: usize,
    pub characters: usize,
    pub estimated_tokens: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Usage {
    pub method: String,
    pub capacity_source: String,
    pub window: usize,
    pub output_reserve: usize,
    pub margin: usize,
    pub input_estimate: usize,
    pub input_budget: usize,
    pub components: BTreeMap<String, Volume>,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<super::Selection>,
}

impl Usage {
    pub fn output_limit(&self, remaining_budget: Option<u64>) -> Result<usize> {
        let output = remaining_budget.map_or(self.output_reserve, |remaining| {
            self.output_reserve.min(
                remaining
                    .saturating_sub(self.input_estimate as u64)
                    .min(usize::MAX as u64) as usize,
            )
        });
        ensure!(
            output >= 16,
            "Budget insufficiente per istruzioni, input e risposta: richiesta non inviata, nessun vincolo tagliato"
        );
        Ok(output)
    }
}

/// This is a working limit, not a claim about a provider's undocumented capacity.
pub fn window(
    settings: &Settings,
    model: &str,
    local: bool,
    context: &provider::LocalContext,
) -> (usize, String) {
    if local {
        return (
            context.window(),
            if context.declared.is_some() {
                "catalogo locale: n_ctx dichiarato; stima tokenizer".into()
            } else {
                "finestra prudenziale locale non dichiarata: 8192".into()
            },
        );
    }
    if let Some(window) = settings
        .model_contexts
        .get(model)
        .copied()
        .filter(|w| (1024..=4_000_000).contains(w))
    {
        (
            window,
            "catalogo del fornitore: finestra dichiarata, non misurata".into(),
        )
    } else {
        (
            65536,
            "finestra di lavoro prudenziale 65536; capacità del modello non esposta".into(),
        )
    }
}

pub fn working_room(settings: &Settings, role: Role, context: &provider::LocalContext) -> usize {
    let local = settings.route(role) == Route::Local;
    let (window, _) = window(settings, settings.model_for(role), local, context);
    let input = window
        .saturating_sub(window / 4)
        .saturating_sub((window / 16).clamp(256, 8192));
    input
        * if settings.mode == WorkMode::Meeting {
            3
        } else {
            2
        }
        / 5
}

fn category(line: &str, current: &str) -> String {
    let lower = line.to_lowercase();
    if lower.contains("group chat,") || lower.starts_with("archived message ") {
        return "cronologia".into();
    }
    if lower.starts_with("library:") || lower.contains("sources already") {
        return "fonti".into();
    }
    if lower.starts_with("draft of the report") || lower.starts_with("approved project policy") {
        return "memoria".into();
    }
    if lower.starts_with("## recent checks")
        || lower.starts_with("## files you produced")
        || lower.starts_with("[tool")
        || lower.starts_with("esito:")
    {
        return "strumenti".into();
    }
    if lower.starts_with("request from the user:")
        || lower.starts_with("## original assignment")
        || lower.starts_with("acceptance criteria:")
        || lower.starts_with("you speak ")
    {
        return "domanda".into();
    }
    current.into()
}

pub fn preflight(
    settings: &Settings,
    model: &str,
    local: bool,
    context: &provider::LocalContext,
    instructions: &str,
    input: &[Value],
) -> Result<Usage> {
    let (window, capacity_source) = window(settings, model, local, context);
    let mut usage=Usage {
        method:"Stima conservativa testo: 1 token per byte UTF-8 più 128 e 16 per messaggio. Componenti riconosciute per intestazione, senza tokenizer del modello; nessuna quota del piano dedotta.".into(),
        capacity_source,window,output_reserve:window/4,margin:(window/16).clamp(256,8192),
        ..Default::default()
    };
    usage.input_budget = window
        .saturating_sub(usage.output_reserve)
        .saturating_sub(usage.margin);
    let mut selection = None;
    let mut add = |category: &str, text: &str| {
        let entry = usage.components.entry(category.into()).or_default();
        entry.bytes = entry.bytes.saturating_add(text.len());
        entry.characters = entry.characters.saturating_add(text.chars().count());
        entry.estimated_tokens = entry.estimated_tokens.saturating_add(text.len());
    };
    add("istruzioni", instructions);
    for message in input {
        let Some(text) = message["content"].as_str() else {
            bail!(
                "Preflight del contesto: contenuto non testuale senza metadati di capienza. Dividi il materiale prima dell'invio."
            );
        };
        if message["role"] != "system"
            && let Ok(packet) = serde_json::from_str::<Value>(text)
            && let Some(meta) = packet.get("piazza_context").filter(|v| v.is_object())
        {
            if let Some(raw) = meta.get("selection") {
                selection = Some(serde_json::from_value::<super::Selection>(raw.clone())?);
            }
            let mut counted = 0usize;
            for (key, value) in packet.as_object().context("Pacchetto Piazza non valido")? {
                let part = serde_json::to_string(value)?;
                counted = counted.saturating_add(part.len());
                add(
                    match key.as_str() {
                        "events" => "cronologia",
                        "latest_tool_result" => "strumenti",
                        "piazza_context" => "memoria",
                        _ => "domanda",
                    },
                    &part,
                );
            }
            ensure!(
                counted <= text.len(),
                "Conteggio del pacchetto non coerente"
            );
            add("memoria", &" ".repeat(text.len() - counted));
            continue;
        }
        let mut current = if message["role"] == "system" {
            "istruzioni"
        } else {
            "domanda"
        }
        .to_owned();
        for line in text.split_inclusive('\n') {
            if message["role"] != "system" {
                current = category(line, &current);
            }
            add(&current, line);
        }
    }
    usage.selection = selection;
    usage.input_estimate = usage
        .components
        .values()
        .map(|v| v.estimated_tokens)
        .sum::<usize>()
        .saturating_add(128)
        .saturating_add(input.len().saturating_mul(16));
    let mut hashed = instructions.as_bytes().to_vec();
    hashed.extend(serde_json::to_vec(input)?);
    usage.sha256 = ring::digest::digest(&ring::digest::SHA256, &hashed)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(
        usage.input_estimate <= usage.input_budget,
        "Contesto completo fuori capienza per {model}: stima conservativa {} token, budget {} dopo riserva output {} e margine {}. {}. Nessun vincolo tagliato: scegli memoria selettiva, dividi il compito o un modello con capienza dichiarata maggiore.",
        usage.input_estimate,
        usage.input_budget,
        usage.output_reserve,
        usage.margin,
        usage.capacity_source
    );
    Ok(usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multilingual_code_and_emoji_are_counted_in_bytes_and_characters_separately() {
        let job = memory::tests::job();
        let input = vec![
            json!({"role":"user","content":"Request from the user:\n中文 😀 αβ\nGroup chat, selected:\nVincolo Ω\nLibrary:\nfonte"}),
        ];
        let usage = preflight(
            &job.settings,
            "fixture",
            false,
            &provider::LocalContext::new(None),
            "Istruzioni",
            &input,
        )
        .unwrap();
        assert!(usage.components["domanda"].bytes > usage.components["domanda"].characters);
        let bytes: usize = usage.components.values().map(|v| v.bytes).sum();
        assert_eq!(
            bytes,
            "Istruzioni".len() + input[0]["content"].as_str().unwrap().len()
        );
        assert_eq!(usage.input_estimate, bytes + 128 + 16);
        assert_eq!(usage.window, 65536);
        assert!(usage.capacity_source.contains("non esposta"));
        let changed = preflight(
            &job.settings,
            "fixture",
            false,
            &provider::LocalContext::new(None),
            "Istruzioni diverse",
            &input,
        )
        .unwrap();
        assert_ne!(usage.sha256, changed.sha256);
    }
    #[test]
    fn output_never_exceeds_the_explicit_remaining_token_budget() {
        let usage = Usage {
            input_estimate: 1000,
            output_reserve: 4096,
            ..Default::default()
        };
        assert_eq!(usage.output_limit(None).unwrap(), 4096);
        assert_eq!(usage.output_limit(Some(1400)).unwrap(), 400);
        assert!(usage.output_limit(Some(1000)).is_err());
    }

    #[test]
    fn declared_small_windows_pause_before_sending_without_cutting_the_request() {
        let mut job = memory::tests::job();
        job.settings.model_contexts.insert("fixture".into(), 2048);
        let input = vec![json!({"role":"user","content":"vincolo ".repeat(1000)})];
        assert!(
            preflight(
                &job.settings,
                "fixture",
                false,
                &provider::LocalContext::new(None),
                "",
                &input
            )
            .unwrap_err()
            .to_string()
            .contains("Nessun vincolo tagliato")
        );
        let media =
            vec![json!({"role":"user","content":[{"type":"input_image","image_url":"test"}]})];
        assert!(
            preflight(
                &job.settings,
                "fixture",
                false,
                &provider::LocalContext::new(None),
                "",
                &media
            )
            .is_err()
        );
    }
}
