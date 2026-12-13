use super::*;

const BRIEF_KEY: &str = "graphic-production-brief";
const MAX_ASSETS: usize = 8;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ArtPlan {
    design: String,
    assets: Vec<Asset>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    name: String,
    purpose: String,
    prompt: String,
    format: Format,
    transparent: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Format {
    Square,
    Portrait,
    Landscape,
}

impl Format {
    fn size(self) -> &'static str {
        match self {
            Self::Square => "square 1:1",
            Self::Portrait => "portrait 2:3",
            Self::Landscape => "landscape 3:2",
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct ArtProgress {
    plan: Option<ArtPlan>,
    android: bool,
    completed: usize,
    pending: bool,
    #[serde(default)]
    existing_android: bool,
}

impl ArtPlan {
    fn from_feedback(text: &str) -> Result<Self> {
        let plan: Self = parse(text)?;
        ensure!(
            !plan.design.trim().is_empty()
                && plan.design.len() <= 2500
                && (1..=MAX_ASSETS).contains(&plan.assets.len()),
            "Il piano grafico GPT richiede una specifica e da 1 a {MAX_ASSETS} asset"
        );
        let mut names = BTreeSet::new();
        for asset in &plan.assets {
            ensure!(
                (1..=35).contains(&asset.name.len())
                    && asset
                        .name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    && names.insert(&asset.name),
                "Nome di asset GPT non valido o duplicato"
            );
            ensure!(
                !asset.purpose.trim().is_empty()
                    && asset.purpose.len() <= 400
                    && !asset.prompt.trim().is_empty()
                    && asset.prompt.len() <= 1400,
                "Specifiche mancanti o troppo lunghe per l'asset {}",
                asset.name
            );
        }
        Ok(plan)
    }
}

impl Asset {
    fn path(&self, android: bool) -> String {
        self.destination(android, false)
    }

    fn destination(&self, android: bool, existing_android: bool) -> String {
        if android {
            let prefix = if existing_android {
                "da_raster_"
            } else {
                "da_"
            };
            format!("app/src/main/res/drawable-nodpi/{prefix}{}.png", self.name)
        } else {
            format!("assets/dueagenti/da_{}.png", self.name)
        }
    }
}

pub(super) fn paths(job: &Job) -> Vec<String> {
    let state = &job.art;
    state
        .plan
        .iter()
        .flat_map(|plan| &plan.assets)
        .take(state.completed)
        .map(|asset| asset.destination(state.android, state.existing_android))
        .collect()
}

pub(super) fn routing(job: &Job) -> Option<bool> {
    job.art.plan.as_ref().map(|_| job.art.android)
}

pub(super) fn adopt_android(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    if job.art.android {
        return Ok(());
    }
    let copied = copy_existing_android_assets(&mut job.art, root, stop)?;
    save(job)?;
    if copied > 0 {
        event(
            job,
            notify,
            &format!("Android · riutilizzati {copied} PNG dal checkpoint"),
        )?;
    }
    Ok(())
}

fn copy_existing_android_assets(
    state: &mut ArtProgress,
    root: &Path,
    stop: &AtomicBool,
) -> Result<usize> {
    ensure!(!state.pending, "Esito della generazione precedente incerto");
    let mut copied = 0;
    if let Some(plan) = &state.plan {
        for asset in plan.assets.iter().take(state.completed) {
            ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
            let original = workspace_path(root, &asset.path(false))?;
            let destination = workspace_path(root, &asset.destination(true, true))?;
            let bytes = fs::read(&original).with_context(|| {
                format!("Asset GPT del checkpoint mancante: {}", original.display())
            })?;
            chatgpt::validate_asset(&bytes, asset.transparent)?;
            if destination.exists() {
                ensure!(
                    fs::read(&destination)? == bytes,
                    "Risorsa Android già presente con contenuto diverso: {}",
                    destination.display()
                );
            } else {
                let parent = destination
                    .parent()
                    .context("Cartella delle risorse assente")?;
                fs::create_dir_all(parent)?;
                let mut staged = tempfile::NamedTempFile::new_in(parent)?;
                std::io::Write::write_all(&mut staged, &bytes)?;
                staged.persist_noclobber(destination)?;
            }
            copied += 1;
        }
    }
    state.android = true;
    state.existing_android = true;
    Ok(copied)
}

pub(super) fn select_raster(job: &mut Job) {
    if job.settings.gpt_art
        || !job.settings.gpt_vectors
        || job.vector_android.is_some()
        || job.android_project.is_some()
        || !job.plan.is_empty()
    {
        return;
    }
    let prompt = job.prompt.to_lowercase();
    job.settings.gpt_art = !["vettori gpt", "grafica vettoriale", "solo svg"]
        .iter()
        .any(|term| prompt.contains(term))
        && [
            "sfondo",
            "sprite",
            "illustr",
            "disegn",
            "grafica raster",
            "imagegen",
            "gpt image",
            "background",
            "picture",
            "asset grafici",
            "personaggi",
            "fotoreal",
        ]
        .iter()
        .any(|term| prompt.contains(term));
}

pub(super) fn brief(job: &Job) -> String {
    let state = &job.art;
    let Some(plan) = &state.plan else {
        return String::new();
    };
    if state.completed != plan.assets.len() {
        return String::new();
    }
    let mut text = prompts::fill(prompts::ART_BRIEF, &[("design", &plan.design)]);
    for asset in &plan.assets {
        text.push_str(&format!(
            "\n{} · {}",
            asset.destination(state.android, state.existing_android),
            asset.purpose
        ));
    }
    if state.android {
        text.push('\n');
        text.push_str(&prompts::text(prompts::ART_BRIEF_ANDROID));
    }
    text
}

pub(super) fn prepare(
    job: &mut Job,
    root: &Path,
    android: bool,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    if !job.settings.gpt_art {
        return Ok(());
    }
    let images_ready = job
        .art
        .plan
        .as_ref()
        .is_some_and(|p| job.art.completed == p.assets.len());
    let renderer = if images_ready {
        None
    } else {
        let catalog = chatgpt::models()?;
        let model = vectors::best_model(&catalog, &job.settings.gpt)?;
        team::check_model(job, &model, None)?;
        Some(crate::codex_image::Renderer::connect(model)?)
    };
    if job.art.plan.is_none() {
        ensure!(
            job.gpt_turns
                .saturating_add(u32::from(job.settings.quality_gpt))
                < job.settings.max_reviews,
            "Servono abbastanza turni GPT per la progettazione grafica e la revisione selezionata"
        );
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        job.status = "Progettazione grafica con GPT".into();
        let medium = if android {
            "Android Canvas con immagini in drawable-nodpi"
        } else {
            "Progetto generico con PNG in assets/dueagenti"
        };
        let review = supervisor_turn(job, "grafica", BRIEF_KEY, medium, notify)?;
        let plan = ArtPlan::from_feedback(&review.feedback)?;
        ensure!(
            plan.assets.len() <= 3,
            "Il piano raster ammette fino a tre richieste di immagine"
        );
        job.art.plan = Some(plan);
        job.art.android = android;
        save(job)?;
    }
    let plan = job.art.plan.clone().context("Piano grafico assente")?;
    ensure!(
        job.art.android == android,
        "Destinazione degli asset GPT cambiata"
    );
    for asset in plan.assets.iter().take(job.art.completed) {
        let path = workspace_path(root, &asset.destination(android, job.art.existing_android))?;
        ensure!(
            path.is_file(),
            "Asset GPT del checkpoint mancante: {}",
            asset.name
        );
    }
    if job.art.completed == plan.assets.len() {
        return Ok(());
    }
    let renderer = renderer.context("Generatore di immagini non disponibile")?;
    while let Some(asset) = plan.assets.get(job.art.completed) {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        let relative = asset.destination(android, job.art.existing_android);
        let path = workspace_path(root, &relative)?;
        ensure!(
            !job.art.pending,
            "Esito della generazione precedente incerto per {relative}. Consulta il registro prima di ripartire."
        );
        ensure!(
            !path.exists(),
            "Esiste già un file destinato a GPT Image: {relative}"
        );
        fs::create_dir_all(path.parent().context("Cartella dell'asset mancante")?)?;
        job.status = "Generazione asset con GPT Image".into();
        event(
            job,
            notify,
            &format!("GPT Image · {} · {}", asset.purpose, relative),
        )?;
        job.art.pending = true;
        save(job)?;
        let prompt = redact(&format!(
            "Genera un singolo asset originale di produzione. Direzione grafica comune: {}. Uso: {}. Specifica: {}. Mantieni la coerenza della palette. Rendi solo l'asset richiesto.",
            plan.design, asset.purpose, asset.prompt
        ));
        let (png, usage) =
            renderer.generate_asset(&prompt, asset.format.size(), asset.transparent)?;
        let mut output = tempfile::NamedTempFile::new_in(
            path.parent().context("Cartella dell'asset mancante")?,
        )?;
        std::io::Write::write_all(&mut output, &png)?;
        output.persist_noclobber(&path)?;
        job.image_tokens = job.image_tokens.saturating_add(usage.total());
        job.art.pending = false;
        job.art.completed += 1;
        save(job)?;
        event(
            job,
            notify,
            &format!("GPT Image · salvato {relative} · {usage}"),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_the_saved_png_without_overwriting_an_existing_drawable() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut state: ArtProgress = serde_json::from_value(json!({
            "plan":{"design":"Style","assets":[{
                "name":"cloud","purpose":"Background","prompt":"Cloud","format":"portrait","transparent":false
            }]},
            "android":false,"completed":1,"pending":false
        })).unwrap();
        let input = root.join("assets/dueagenti/da_cloud.png");
        let drawables = root.join("app/src/main/res/drawable-nodpi");
        fs::create_dir_all(input.parent().unwrap()).unwrap();
        fs::create_dir_all(&drawables).unwrap();
        fs::write(drawables.join("da_cloud.xml"), "<vector/>").unwrap();
        image::RgbImage::new(2, 2).save(&input).unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(
            copy_existing_android_assets(&mut state, root, &stop).unwrap(),
            1
        );
        assert_eq!(
            copy_existing_android_assets(&mut state, root, &stop).unwrap(),
            1
        );
        assert_eq!(state.completed, 1);
        assert!(state.android && state.existing_android);
        assert_eq!(
            fs::read(input).unwrap(),
            fs::read(drawables.join("da_raster_cloud.png")).unwrap()
        );
        assert_eq!(
            fs::read_to_string(drawables.join("da_cloud.xml")).unwrap(),
            "<vector/>"
        );
    }

    #[test]
    fn rejects_unsafe_and_duplicate_names() {
        let item = json!({"name":"cloud","purpose":"sfondo","prompt":"illustrazione","format":"portrait","transparent":false});
        let one = json!({"design":"stile","assets":[item.clone()]});
        let plan = ArtPlan::from_feedback(&one.to_string()).unwrap();
        assert_eq!(
            plan.assets[0].path(true),
            "app/src/main/res/drawable-nodpi/da_cloud.png"
        );
        assert_eq!(plan.assets[0].path(false), "assets/dueagenti/da_cloud.png");
        let duplicate = json!({"design":"stile","assets":[item.clone(),item.clone()]});
        assert!(ArtPlan::from_feedback(&duplicate.to_string()).is_err());
        let mut unsafe_name = one;
        unsafe_name["assets"][0]["name"] = json!("../cloud");
        assert!(ArtPlan::from_feedback(&unsafe_name.to_string()).is_err());
    }
}
