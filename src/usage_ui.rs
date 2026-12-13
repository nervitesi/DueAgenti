use crate::{Role, engine};
use eframe::egui::{self, Color32, RichText};

#[derive(Default)]
pub struct Dashboard {
    pub open: bool,
    jobs: Vec<engine::Job>,
    refreshed: Option<std::time::Instant>,
    error: String,
    scope: Option<String>,
}
impl Dashboard {
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        if self.refreshed.is_none_or(|t| t.elapsed().as_secs() >= 2) {
            match engine::metrics::jobs() {
                Ok(jobs) => {
                    self.jobs = jobs;
                    self.error.clear();
                }
                Err(error) => self.error = format!("{error:#}"),
            }
            self.refreshed = Some(std::time::Instant::now());
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        egui::Window::new("Consumi e confronti").open(&mut self.open).default_size([900.,680.]).resizable(true).show(ctx,|ui| {
            ui.label("Token effettivi e tempi per modello · registrazione dalla versione 0.11");
            let suites:std::collections::BTreeSet<_>=self.jobs.iter().filter_map(|j|j.comparison.clone()).collect();
            egui::ComboBox::from_id_salt("usage_scope").selected_text(self.scope.as_deref().unwrap_or("Tutti gli incarichi")).width(600.).show_ui(ui,|ui|{
                ui.selectable_value(&mut self.scope,None,"Tutti gli incarichi");
                for suite in suites { ui.selectable_value(&mut self.scope,Some(suite.clone()),suite); }
            });
            if !self.error.is_empty() { ui.colored_label(Color32::LIGHT_RED,&self.error); }
            egui::ScrollArea::both().id_salt("usage_scroll").show(ui,|ui|{
                let jobs:Vec<_>=self.jobs.iter().filter(|j|self.scope.as_ref().is_none_or(|s|j.comparison.as_ref()==Some(s))).collect();
                let calls:Vec<_>=jobs.iter().flat_map(|job|job.usage.clone()).collect();
                let stats=engine::metrics::aggregate(&calls);
                let max_tokens=stats.iter().map(|s|s.tokens).max().unwrap_or(1).max(1) as f32;
                let max_time=stats.iter().map(|s|s.duration_ms).max().unwrap_or(1).max(1) as f32;
                let max_cost=stats.iter().map(|item| {
                    let group:Vec<_>=calls.iter().filter(|c|c.model==item.model && c.provider==item.provider).cloned().collect();
                    crate::model_policy::estimate(&group).usd
                }).fold(0.0_f64,f64::max).max(0.000001);
                if stats.is_empty() { ui.label("Nessuna chiamata registrata. I vecchi incarichi mantengono i totali originali; tempi e modello per chiamata non sono ricostruiti."); }
                for item in stats {
                    ui.add_space(8.);
                    ui.label(RichText::new(format!("{} · {}",item.model,item.provider)).strong().size(17.));
                    let shown=|value:u64, count:usize| if count==0 {"n/d".to_owned()} else {format!("{value}{}",if count<item.calls {" + n/d"} else {""})};
                    let tokens=shown(item.tokens,item.calls-item.unknown);
                    let input=shown(item.input,item.details);
                    let output=shown(item.output,item.details);
                    let cached=shown(item.cached,item.cache_known);
                    let reasoning=shown(item.reasoning,item.reasoning_known);
                    let width=ui.available_width().clamp(200.,850.);
                    let (rect,response)=ui.allocate_exact_size(egui::vec2(width,28.),egui::Sense::hover());
                    let painter=ui.painter();
                    painter.rect_filled(rect,4.,Color32::from_rgb(27,39,58));
                    let token_width=rect.width()*item.tokens as f32/max_tokens;
                    let input_ratio=if item.tokens>0 {item.input as f32/item.tokens as f32} else {0.};
                    painter.rect_filled(egui::Rect::from_min_size(rect.min,egui::vec2(token_width,rect.height())),4.,Color32::from_rgb(111,79,179));
                    painter.rect_filled(egui::Rect::from_min_size(rect.min,egui::vec2(token_width*input_ratio,rect.height())),4.,Color32::from_rgb(32,100,159));
                    painter.text(rect.left_center()+egui::vec2(8.,0.),egui::Align2::LEFT_CENTER,format!("{tokens} token · input {input} · output {output}"),egui::FontId::proportional(14.),Color32::WHITE);
                    response.on_hover_text(format!("Input blu, output viola. Cache {cached} ⊂ input; ragionamento {reasoning} ⊂ output. {} chiamate, {} errori, {} consumi sconosciuti.",item.calls,item.errors,item.unknown));
                    ui.add(egui::ProgressBar::new(item.duration_ms as f32/max_time).fill(Color32::from_rgb(31,130,113)).text(if item.timed==0 {"Durata n/d · nessuna chiamata conclusa".into()} else {format!("{:.1} s cumulativi · {} chiamate cronometrate",item.duration_ms as f64/1000.,item.timed)}));
                    ui.small(format!("{} chiamate · {} errori · {} consumi sconosciuti · cache {cached} · ragionamento {reasoning}",item.calls,item.errors,item.unknown));
                    let model_calls:Vec<_>=calls.iter().filter(|c|c.model==item.model && c.provider==item.provider).cloned().collect();
                    let projected=crate::model_policy::estimate(&model_calls);
                    if projected.priced>0 {
                        ui.add(egui::ProgressBar::new((projected.usd/max_cost) as f32).fill(Color32::from_rgb(158,105,32)).text(format!("Equivalente API, parti note ${:.5}",projected.usd)));
                        ui.small(format!("Equivalente Standard, parti note: API ${:.5} · crediti acquistati {:.5} · {} chiamate calcolate, {} n/d",projected.usd,projected.credits,projected.priced,projected.unpriced));
                    } else {ui.small("Equivalente economico n/d · modello o usage non coperto dal listino");}
                }
                ui.label(crate::model_policy::LIMITATION);
                ui.hyperlink_to("Confronta listini ufficiali e limiti del piano",crate::model_policy::PLAN_SOURCE);
                ui.separator();
                ui.label(RichText::new("Preparazione scientifica · qualità e durata dell’incarico").strong());
                egui::Grid::new("study_metrics").striped(true).spacing([14.,8.]).show(ui,|ui|{
                    for title in ["Autore","Revisore","Esito","GPT token","Equiv. API USD","Crediti rif.","Durata","Bozze","Qualità /16","Prove"] {ui.strong(title);} ui.end_row();
                    for job in &jobs {
                        if let Some(study)=&job.experiment {
                            ui.label(job.settings.model_for(Role::Executor));ui.label(job.settings.model_for(Role::Verifier));
                            ui.label(job.status.label());ui.label(job.total_gpt_tokens().to_string());
                            let projection=crate::model_policy::estimate(&job.usage);
                            let partial=if projection.unpriced>0 {" + n/d"} else {""};
                            ui.label(if projection.priced>0 {format!("${:.5}{partial}",projection.usd)} else {"n/d".into()});
                            ui.label(if projection.priced>0 {format!("{:.5}{partial}",projection.credits)} else {"n/d".into()});
                            ui.label(job.active_ms.map_or("n/d".into(),|ms|format!("{:.1} s",ms as f64/1000.)));
                            ui.label(study.attempts().to_string());ui.label(study.score().map_or("n/d".into(),|score|score.to_string())).on_hover_text("Giudizio GPT: fonti, disegno sperimentale, codice e limiti. Ogni dimensione 0–4; non equivale a una misura indipendente della qualità.");
                            if ui.link(if job.status == engine::Status::Completed {"Sintassi + self-test ✓"} else {"Apri cartella"}).clicked() {let _=open::that(&job.settings.workspace);}
                            ui.end_row();
                        }
                    }
                });
                ui.add_space(8.);
                ui.small("La durata delle chiamate include attesa e trasferimento; la durata dell’incarico include strumenti e revisioni, esclude pause. Cache e ragionamento sono sottoinsiemi. PNG nativi hanno un contatore separato nell’incarico. L’abbonamento non espone un prezzo in euro o la quota residua per token.");
                ui.small("I confronti con una prova per configurazione sono esplorativi. Più token o un punteggio GPT maggiore non garantiscono un risultato migliore.");
                ui.collapsing("Registro delle chiamate",|ui|{
                    for job in &jobs { for call in &job.usage {
                        ui.monospace(format!("{} · {} · {} · {} · {} token · {} ms · {}",job.id,call.model,call.role,call.effort,call.total.map_or("n/d".into(),|x|x.to_string()),call.duration_ms.map_or("n/d".into(),|x|x.to_string()),call.status));
                    }}
                });
            });
        });
    }
}
