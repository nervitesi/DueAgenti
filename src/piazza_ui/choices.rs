use super::*;
impl PiazzaUi {
    pub(super) fn substitutes(
        ui: &mut egui::Ui,
        p: &mut piazza::voices::Profile,
        settings: &Settings,
        catalog: &[GptModel],
    ) {
        ui.collapsing("Sostituti preapprovati · facoltativi",|ui|{
            ui.small("Usati in ordine solo se il modello precedente è indisponibile prima dell’invio. Errori ambigui e risposte mancanti non attivano sostituzioni. Tutti condividono strumenti, materiali e massimali della voce.");
            let mut remove=None;
            for (index,c) in p.fallbacks.iter_mut().enumerate() {
                ui.push_id(index,|ui|{egui::Frame::group(ui.style()).show(ui,|ui|{
                    ui.horizontal_wrapped(|ui|{
                        ui.label(format!("Sostituto {}",index+1));
                        egui::ComboBox::from_id_salt("substitute-model").selected_text(c.model(settings)).show_ui(ui,|ui|{
                            for m in catalog{ui.selectable_value(&mut c.route,Route::Model(m.model.clone()),&m.display_name);}
                            ui.selectable_value(&mut c.route,Route::Local,"Mac · modello locale");
                        });
                        if ui.small_button("Rimuovi").clicked(){remove=Some(index);}
                    });
                    if c.route==Route::Local {
                        ui.add(egui::TextEdit::singleline(&mut c.local_model).hint_text("ID locale · vuoto usa il modello generale"));
                        ui.small(format!("Ragionamento massimo · {}",settings.base));
                    }else{
                        let model=c.model(settings).to_owned();
                        egui::ComboBox::from_id_salt("substitute-effort").selected_text(c.effort.label()).show_ui(ui,|ui|{
                            for level in Effort::ALL{ui.add_enabled_ui(level.supported(&model),|ui|{ui.selectable_value(&mut c.effort,level,level.label());});}
                        });
                    }
                    ui.add(egui::TextEdit::multiline(&mut c.reason).desired_rows(2).hint_text("Perché è un sostituto adeguato e quali limiti presenta").desired_width(f32::INFINITY));
                });});
            }
            if let Some(index)=remove{p.fallbacks.remove(index);}
            if ui.add_enabled(p.fallbacks.len()<2,egui::Button::new("Aggiungi sostituto da approvare")).clicked(){p.fallbacks.push(piazza::voices::Fallback::new(&settings.gpt));}
            if !p.fallbacks.is_empty(){ui.small("Accettando la voce autorizzi anche questi modelli e livelli esatti. Qualsiasi modifica richiede nuova accettazione.");}
        });
    }
}
