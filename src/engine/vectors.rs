use super::*;

pub(super) const KEY: &str = "vector-design";
const MODEL_ORDER: &[&str] = &[
    "gpt-6.2-astra",
    "gpt-6.2-sol",
    "gpt-6.1-sol",
    "gpt-6-astra",
    "gpt-6-sol",
];

pub(super) fn best_model(models: &[chatgpt::GptModel], selected: &str) -> Result<String> {
    MODEL_ORDER
        .iter()
        .find(|candidate| models.iter().any(|model| model.model == **candidate))
        .map(|model| (*model).to_owned())
        .or_else(|| {
            models
                .iter()
                .find(|model| model.model == selected)
                .map(|model| model.model.clone())
        })
        .context("Il catalogo ChatGPT non offre un modello grafico selezionabile")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Design {
    layout: String,
    assets: Vec<VectorAsset>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VectorAsset {
    name: String,
    purpose: String,
    square: bool,
    recipe: android_project::VectorRecipe,
}

pub(super) fn requested(job: &Job, android: bool) -> bool {
    if !job.settings.gpt_vectors || job.settings.gpt_art {
        return false;
    }
    if job.coordination.is_some() {
        return true;
    }
    let prompt = job.prompt.to_lowercase();
    android
        || job.vector_android.is_some()
        || [
            "grafica",
            "schermata",
            "interfaccia",
            "gioco",
            "illustra",
            "sito",
            "dashboard",
            "ui ",
            "interface",
            "screen",
            "game",
            "visual",
            "website",
            "sprite",
            "svg",
        ]
        .iter()
        .any(|term| prompt.contains(term))
}

pub(super) fn prepare(
    job: &mut Job,
    root: &Path,
    android: bool,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    if !requested(job, android) || !job.vector_files.is_empty() {
        return Ok(());
    }
    ensure!(
        job.plan.is_empty() && job.android_project.is_none(),
        "Avvia un nuovo incarico per generare i vettori prima del codice"
    );
    let reserved = u32::from(job.settings.quality_gpt);
    ensure!(
        job.supervisor_calls.iter().any(|call| call.key == KEY)
            || job.gpt_turns.saturating_add(reserved) < job.settings.max_reviews,
        "Servono {} turni GPT per disegno vettoriale e opzioni selezionate",
        reserved + 1
    );
    ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
    job.vector_android = Some(android);
    job.status = "Disegno vettoriale con GPT".into();
    save(job)?;
    let medium = if android {
        "Disegno per Android nativo in VectorDrawable. I file verranno compilati con AAPT."
    } else {
        "Disegno per un progetto generico in SVG. Le immagini devono funzionare offline."
    };
    let review = supervisor_turn(job, "vettori", KEY, medium, notify)?;
    let design =
        parse::<Design>(&review.feedback).context("Disegno vettoriale GPT non leggibile")?;
    ensure!(
        !design.layout.trim().is_empty()
            && design.layout.len() <= 3200
            && (1..=8).contains(&design.assets.len()),
        "Il disegno GPT richiede layout e da uno a otto asset"
    );
    let mut names = BTreeSet::new();
    let mut layout = design.layout;
    let mut generated = Vec::new();
    for asset in design.assets {
        ensure!(
            (1..=35).contains(&asset.name.len())
                && asset
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                && names.insert(asset.name.clone())
                && !asset.purpose.trim().is_empty()
                && asset.purpose.len() <= 350,
            "Nome o descrizione di un disegno GPT non validi"
        );
        let relative = if android {
            format!("app/src/main/res/drawable-nodpi/da_{}.xml", asset.name)
        } else {
            format!("assets/dueagenti/da_{}.svg", asset.name)
        };
        let drawing = asset
            .recipe
            .draw(android, if asset.square { 360 } else { 720 })?;
        layout.push_str(&format!("\n{relative} · {}", asset.purpose));
        generated.push((relative, drawing));
    }
    for (relative, drawing) in &generated {
        let path = workspace_path(root, relative)?;
        if path.is_file() {
            ensure!(
                fs::read_to_string(&path)? == *drawing,
                "Risorsa esistente diversa: {relative}"
            );
            continue;
        }
        let parent = path.parent().context("Cartella vettoriale mancante")?;
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut file, drawing.as_bytes())?;
        file.persist_noclobber(path)?;
        event(
            job,
            notify,
            &format!("Disegno vettoriale GPT · salvato {relative}"),
        )?;
    }
    job.vector_files = generated.into_iter().map(|(path, _)| path).collect();
    job.vector_layout = layout;
    save(job)
}

pub(super) fn brief(job: &Job) -> String {
    if job.vector_layout.is_empty() {
        return String::new();
    }
    let integration = if job.vector_android == Some(true) {
        "Per Android usa R.drawable.da_<nome> e Drawable.draw. Integra le illustrazioni fornite. Crea solo sorgenti Java nel piano, perché le risorse vettoriali sono già state scritte."
    } else {
        "Integra gli SVG forniti e applica il layout ai controlli interattivi."
    };
    format!(
        "Grafica vettoriale disegnata da GPT. {integration}\n{}",
        job.vector_layout
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_the_strongest_available_vector_model() {
        let catalog: Vec<chatgpt::GptModel> = serde_json::from_value(json!([
            {"slug":"gpt-6.2-sol","display_name":"Sol"},
            {"slug":"gpt-6.2-astra","display_name":"Astra"}
        ]))
        .unwrap();
        assert_eq!(
            best_model(&catalog, "gpt-6.2-sol").unwrap(),
            "gpt-6.2-astra"
        );
        assert_eq!(
            best_model(&catalog[..1], "gpt-6.2-astra").unwrap(),
            "gpt-6.2-sol"
        );
    }

    #[test]
    fn draws_static_validated_svg_and_android_resources() {
        let recipe: android_project::VectorRecipe = serde_json::from_value(json!({
            "top":"#00000000","bottom":"#ff223344",
            "paths":[{"color":"#803366cc","d":"M0 0 L10 0 Z"},{"color":"#444444","d":"M0 1 L20 0 Z"},{"color":"#112233","d":"M0 2 L30 0 Z"}]
        })).unwrap();
        let svg = recipe.draw(false, 360).unwrap();
        assert!(svg.contains("viewBox=\"0 0 360 360\"") && svg.contains("#3366cc80"));
        let android = recipe.draw(true, 360).unwrap();
        assert!(
            android.contains("android:viewportHeight=\"360\"") && android.contains("#803366cc")
        );
    }
}
