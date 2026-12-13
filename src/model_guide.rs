use crate::{
    chatgpt::GptModel,
    engine::{Role, Route, Settings},
    model_policy as policy,
};
use eframe::egui::{self, Color32, RichText};

#[derive(Default)]
pub struct Guide {
    pub open: bool,
}

pub fn advice(ui: &mut egui::Ui, role: Role, settings: &Settings, catalog: &[GptModel]) {
    let recommended = policy::suggested(role, catalog);
    let fallback = recommended.is_some_and(|id| id != policy::preferred(role));
    let text = match recommended {
        Some(id) => format!(
            "Consigliato: {id}{}",
            if fallback {
                " · alternativa disponibile"
            } else {
                ""
            }
        ),
        None => format!(
            "Consigliato: {} · disponibilità da verificare",
            policy::preferred(role)
        ),
    };
    ui.label(
        RichText::new(text)
            .small()
            .color(Color32::from_rgb(125, 215, 203)),
    )
    .on_hover_text(policy::reason(role));
    let current = settings.model_for(role);
    if settings.route(role) == Route::Local {
        ui.colored_label(
            Color32::YELLOW,
            "Mac: confronto di qualità e durata ancora da eseguire.",
        );
    } else if current == "gpt-6-luna"
        && matches!(role, Role::Executor | Role::Verifier | Role::Strategist)
    {
        ui.label(RichText::new("Attenzione: Luna è economico, ma qui può richiedere più correzioni. Per incarichi complessi usa il modello consigliato.").small().color(Color32::YELLOW));
    } else if current == "gpt-6.2-astra"
        && matches!(role, Role::Executor | Role::Orchestrator | Role::Learning)
    {
        ui.label(
            RichText::new(
                "Astra: tariffa per token 4× Sol. Utile se la maggiore qualità evita più lavoro.",
            )
            .small()
            .color(Color32::YELLOW),
        );
    }
}
impl Guide {
    pub fn show(&mut self, ctx: &egui::Context, settings: &Settings, catalog: &[GptModel]) {
        if !self.open {
            return;
        }
        egui::Window::new("Guida ai modelli · costi e capacità").open(&mut self.open).default_size([900.,650.]).resizable(true).show(ctx,|ui| {
            ui.label(RichText::new(format!("Listini ufficiali · verificati il {}",policy::CHECKED)).strong().size(18.));
            ui.label("Il modello che usa meno token può costare di più. Sol è il punto di partenza generale; Astra per strategia e critica; Luna per sintesi brevi e operazioni verificabili.");
            egui::ScrollArea::both().id_salt("model_guide_scroll").show(ui,|ui|{
                ui.label(RichText::new("USD API per 1 milione di token · Standard, input fino a 272.000").strong());
                egui::Grid::new("model_rate_table").striped(true).spacing([14.,8.]).show(ui,|ui|{
                    for title in ["Modello","Input","Cache letta","Output","Nel catalogo"] {ui.strong(title);}ui.end_row();
                    for card in &policy::CARDS {
                        ui.label(card.id).on_hover_text(card.strengths);
                        for price in card.usd { ui.label(format!("${price:.2}")); }
                        ui.label(if catalog.iter().any(|entry|entry.model==card.id) {"Disponibile"} else {"Da verificare / assente"});ui.end_row();
                    }
                });
                ui.add_space(10.);
                ui.label(RichText::new("Crediti acquistati per 1 milione di token · Standard").strong());
                egui::Grid::new("model_credit_table").striped(true).spacing([14.,8.]).show(ui,|ui|{
                    for title in ["Modello","Input","Cache letta","Output"] {ui.strong(title);}ui.end_row();
                    for card in &policy::CARDS {ui.label(card.id);for credit in card.credits {ui.label(format!("{credit:.2}"));}ui.end_row();}
                });
                ui.add_space(8.);
                ui.label(policy::LIMITATION);
                ui.small("Contesto massimo API dichiarato: 1.050.000 token, output massimo 128.000 per i modelli in tabella. Sono limiti del modello API; il contesto utilizzabile nell'app dipende dal flusso e dall'accesso. Oltre 272.000 token di input le proiezioni sono n/d; l'API applica sovrapprezzi. Fast e Ultrafast consumano di più.");
                ui.separator();ui.label(RichText::new("Consiglio per ciascun agente").strong().size(17.));
                for role in Role::ALL {
                    ui.label(RichText::new(format!("{} · {}",role.label(),policy::preferred(role))).strong());
                    ui.label(policy::reason(role));
                    ui.small(format!("Impostazione attuale: {} · ragionamento {}",settings.model_for(role),if settings.route(role)==Route::Local {"massimo Mac"} else {settings.reasoning_for(role).api()}));
                }
                ui.label("Ricerca web: Sol low per cercare e selezionare le fonti, Astra per le decisioni scientifiche. Grafica e interfacce: Astra per progetto e critica, Terra come alternativa per leggere schermate. I PNG richiedono lo strumento immagini dedicato; la sola risposta testuale non genera un PNG.");
                ui.label("LLM locale: prove in attesa. Quando disponibili confronteremo lo stesso incarico, controlli, latenza e token; nessuna selezione locale viene applicata dal consiglio.");
                ui.separator();
                ui.label("Nel collaudo del 7 dicembre: Luna ha fallito il formato; Sol + Astra è passato con equivalente testuale API $0,11800 / 2,95005 crediti acquistati; Astra + Astra $0,18890 / 4,72260 crediti. Astra ha usato il 20,2% di token in meno, ma la proiezione economica è circa il 60,1% maggiore. Una prova per configurazione; questi valori non sono addebiti del tuo piano.");
                ui.horizontal_wrapped(|ui|{
                    ui.hyperlink_to("Listino API",policy::API_SOURCE);
                    ui.hyperlink_to("Piano e crediti",policy::PLAN_SOURCE);
                    ui.hyperlink_to("Capacità e scelta",policy::SELECTION_SOURCE);
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guide_renders_with_empty_catalog_without_network() {
        let settings:Settings=serde_json::from_value(serde_json::json!({"roles":{},"workspace":".","base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"gpt-6.2-sol","effort":"low","max_reviews":3,"allow_process":false,"allow_web":false})).unwrap();
        let ctx = egui::Context::default();
        let mut guide = Guide { open: true };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            guide.show(ctx, &settings, &[])
        });
        assert!(guide.open);
    }
}
