//! Scrittura dei file del progetto Android: sorgenti Java, risorse vettoriali e integrazione
//! della grafica già generata.

use super::*;

pub(super) fn integrate_existing_art(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    project: &mut Project,
) -> Result<()> {
    let resources = art::paths(job)
        .iter()
        .filter_map(|path| {
            let name = Path::new(path).file_stem()?.to_str()?;
            Some(format!("R.drawable.{name}"))
        })
        .collect::<Vec<_>>();
    ensure!(!resources.is_empty(), "Risorse raster Android assenti");
    let mut selected = None;
    for file in &project.files {
        let source = fs::read_to_string(workspace_path(root, &file.path)?)?;
        if references_all_art(&source, &resources) {
            project.integrated_art = true;
            return Ok(());
        }
        let score = source.matches("R.drawable.").count()
            + usize::from(file.path.ends_with("/MainActivity.java"));
        if selected
            .as_ref()
            .is_none_or(|(_, previous)| score > *previous)
        {
            selected = Some((file, score));
        }
    }
    let (file, _) = selected.context("Nessun sorgente Android per integrare i PNG")?;
    job.status = "Esecutore integra i PNG esistenti".into();
    event(
        job,
        notify,
        &format!("Android · integrazione raster in {}", file.path),
    )?;
    let directive = prompts::fill(
        prompts::ANDROID_ART_INTEGRATION,
        &[("resources", &resources.join(", "))],
    );
    for _ in 0..2 {
        generate(
            job, root, client, context, stop, notify, project, file, &directive,
        )?;
        let source = fs::read_to_string(workspace_path(root, &file.path)?)?;
        if references_all_art(&source, &resources) {
            project.integrated_art = true;
            return event(
                job,
                notify,
                "Android · tutti i PNG del checkpoint referenziati dal sorgente",
            );
        }
    }
    bail!("Esecutore non ha integrato tutti gli asset PNG nel sorgente Android")
}

pub(super) fn references_all_art(source: &str, resources: &[String]) -> bool {
    resources.iter().all(|id| {
        source.match_indices(id).any(|(offset, text)| {
            source[offset + text.len()..]
                .chars()
                .next()
                .is_none_or(|next| !next.is_ascii_alphanumeric() && next != '_')
        })
    })
}

pub(super) fn generate(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    project: &Project,
    file: &ProjectFile,
    diagnostic: &str,
) -> Result<()> {
    if file.path.ends_with(".xml") {
        return generate_drawable(job, root, client, context, stop, notify, file, diagnostic);
    }
    let path = workspace_path(root, &file.path)?;
    let original = fs::read_to_string(&path).unwrap_or_default();
    let mut dependency_api = String::new();
    for dependency in project
        .files
        .iter()
        .filter(|dep| dep.path != file.path && dep.path.ends_with(".java"))
    {
        if let Ok(text) = fs::read_to_string(workspace_path(root, &dependency.path)?) {
            dependency_api.push_str(&format!("\n{}\n", dependency.path));
            for line in text
                .lines()
                .map(str::trim)
                .filter(|line| line.starts_with("public ") || line.starts_with("protected "))
            {
                dependency_api.push_str(line);
                dependency_api.push('\n');
            }
        }
    }
    if !diagnostic.is_empty() && !original.is_empty() {
        let patch_prompt = prompts::fill(
            prompts::ANDROID_JAVA_PATCH,
            &[
                ("path", &file.path),
                ("prompt", &job.prompt),
                ("diagnostic", &clip_tail(diagnostic, REPAIR_FEEDBACK_CHARS)),
                ("interfaces", &clip(&dependency_api, 5000)),
                ("source", &clip(&original, 19000)),
            ],
        );
        event(
            job,
            notify,
            &format!("Esecutore · prepara una modifica mirata per {}", file.path),
        )?;
        let raw = ask(job, Role::Executor, client, context, stop, &patch_prompt)?;
        if let Ok(corrected) =
            parse_object::<SourceEdits>(&raw).and_then(|edits| edits.apply(&original))
            && java_reply(&corrected, &file.path, &project.package).is_some()
        {
            return write(job, root, stop, notify, &file.path, corrected);
        }
        event(
            job,
            notify,
            "Esecutore · modifica mirata non applicabile, tento la riscrittura locale del file",
        )?;
    }
    let details = project
        .files
        .iter()
        .map(|file| format!("{}: {}", file.path, file.purpose))
        .collect::<Vec<_>>()
        .join("\n");
    let mut sources = String::new();
    let source_budget = context.window().saturating_mul(2).clamp(4500, 18000);
    for dependency in project
        .files
        .iter()
        .filter(|dep| dep.path != file.path && dep.path.ends_with(".java"))
    {
        if let Ok(text) = fs::read_to_string(workspace_path(root, &dependency.path)?) {
            let remaining = source_budget.saturating_sub(sources.len());
            if remaining < 500 {
                break;
            }
            sources.push_str(&format!(
                "\n{}\n{}\n",
                dependency.path,
                clip(&text, remaining.min(6500))
            ));
        }
    }
    let test = project.tap.map_or_else(|| "Nessun tocco di avvio".into(), |[x,y]| format!(
        "Se non può identificare il controllo di avvio, il collaudo toccherà il punto normalizzato ({x}/1000, {y}/1000) dopo l'avvio. Il comando iniziale deve accettare il tocco a quella posizione. Per una View Canvas aggiorna la contentDescription quando cambia schermata."));
    let prompt = prompts::fill(
        prompts::ANDROID_JAVA_FILE,
        &[
            ("path", &file.path),
            ("test", &test),
            ("prompt", &job.prompt),
            ("details", &details),
            ("purpose", &file.purpose),
            ("interfaces", &clip(&dependency_api, 5000)),
            ("sources", &sources),
            ("current", &clip(&original, 12000)),
            ("diagnostic", &clip_tail(diagnostic, REPAIR_FEEDBACK_CHARS)),
        ],
    );
    event(job, notify, &format!("Esecutore · genera {}", file.path))?;
    let mut feedback = "";
    let mut draft = String::new();
    for _ in 0..4 {
        let request = if draft.is_empty() {
            format!("{prompt}{feedback}")
        } else {
            prompts::fill(
                prompts::ANDROID_JAVA_CONTINUE,
                &[
                    ("path", &file.path),
                    ("purpose", &file.purpose),
                    ("prompt", &job.prompt),
                    ("details", &details),
                    ("head", &clip(&draft, 1400)),
                    ("tail", &clip_tail(&draft, 3600)),
                ],
            )
        };
        let raw = ask(job, Role::Executor, client, context, stop, &request)?;
        let mut candidate = java_reply(&raw, &file.path, &project.package);
        if candidate.is_none() && !draft.is_empty() && !raw.contains("package ") {
            draft = join_java(&draft, &raw);
            candidate = java_reply(&draft, &file.path, &project.package);
        } else if candidate.is_none()
            && let Some(prefix) = java_source(&raw, &file.path, &project.package)
            && prefix.len() >= 400
            && brace_depth(&prefix) > 0
        {
            draft = prefix
                .rsplit_once('\n')
                .map_or(prefix.as_str(), |(lines, _)| lines)
                .to_owned();
        }
        if let Some(text) = candidate {
            if text.trim() != original.trim() {
                return write(
                    job,
                    root,
                    stop,
                    notify,
                    &file.path,
                    format!("{}\n", text.trim()),
                );
            }
            draft.clear();
            feedback = "\nIl file precedente era identico: correggi l'errore nella diagnostica con una modifica reale.";
        } else if !draft.is_empty() && draft.len() < 45_000 {
            event(
                job,
                notify,
                "Esecutore · sorgente Java troncato, chiedo la parte rimanente",
            )?;
            continue;
        } else {
            draft.clear();
            feedback = "\nLa risposta precedente non conteneva il file intero nel formato richiesto. Riprova con solo il sorgente completo.";
            event(
                job,
                notify,
                &format!(
                    "Esecutore · anteprima del formato ricevuto: {}",
                    clip(raw.trim().lines().next().unwrap_or("risposta vuota"), 120)
                ),
            )?;
        }
        event(
            job,
            notify,
            "Esecutore · risposta per file incompleta o invariata, riprovo",
        )?;
    }
    bail!(
        "Esecutore non ha prodotto un file completo applicabile: {}",
        file.path
    )
}

pub(super) fn generate_drawable(
    job: &mut Job,
    root: &Path,
    client: &Client,
    context: &mut provider::LocalContext,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
    file: &ProjectFile,
    diagnostic: &str,
) -> Result<()> {
    let target = workspace_path(root, &file.path)?;
    if !diagnostic.trim().is_empty() && target.is_file() {
        let current = VectorRecipe::from_rendered(&fs::read_to_string(target)?)?;
        let prompt = prompts::fill(
            prompts::ANDROID_VECTOR_REFINE,
            &[
                ("path", &file.path),
                ("purpose", &file.purpose),
                ("prompt", &job.prompt),
                ("directive", &clip(diagnostic, REPAIR_FEEDBACK_CHARS)),
                ("recipe", &serde_json::to_string(&current)?),
            ],
        );
        event(
            job,
            notify,
            &format!("Esecutore · raffina le forme esistenti di {}", file.path),
        )?;
        let mut retry = String::new();
        for _ in 0..3 {
            let raw = ask(
                job,
                Role::Executor,
                client,
                context,
                stop,
                &format!("{prompt}{retry}"),
            )?;
            match parse_object::<VectorRefinement>(&raw).and_then(|changes| current.refine(changes))
            {
                Ok(xml) => return write(job, root, stop, notify, &file.path, xml),
                Err(error) => {
                    retry = format!(
                        "\nLa modifica non è applicabile: {}. Correggi solo il JSON di modifica.",
                        clip(&error.to_string(), 200)
                    )
                }
            }
        }
        bail!("Esecutore non ha fornito una modifica vettoriale valida: {retry}");
    }
    let prompt = prompts::fill(
        prompts::ANDROID_VECTOR_NEW,
        &[
            ("path", &file.path),
            ("purpose", &file.purpose),
            ("prompt", &job.prompt),
            ("diagnostic", &clip(diagnostic, REPAIR_FEEDBACK_CHARS)),
        ],
    );
    event(job, notify, &format!("Esecutore · disegna {}", file.path))?;
    let mut correction = String::new();
    for _ in 0..3 {
        let raw = ask(
            job,
            Role::Executor,
            client,
            context,
            stop,
            &format!("{prompt}{correction}"),
        )?;
        match VectorRecipe::from_reply(&raw).and_then(|recipe| recipe.render()) {
            Ok(content) => return write(job, root, stop, notify, &file.path, content),
            Err(error) => {
                correction = format!(
                    "\nCorreggi questa risposta: {}. Regola: solo un oggetto JSON completo, senza spiegazioni.",
                    clip(&error.to_string(), 180)
                );
                event(
                    job,
                    notify,
                    &format!("Esecutore · risorsa vettoriale da rigenerare: {error}"),
                )?;
            }
        }
    }
    bail!(
        "Esecutore non ha completato la risorsa vettoriale {}",
        file.path
    )
}

pub(super) fn java_source(raw: &str, path: &str, package: &str) -> Option<String> {
    let wrapped = match parse_action(raw) {
        Ok(Action::Write {
            path: target,
            content,
        }) if target.replace('\\', "/") == path => Some(content),
        Ok(Action::Write { .. }) => return None,
        _ => None,
    };
    let mut text = wrapped.as_deref().unwrap_or(raw).trim();
    let expected = format!("package {package};");
    if let Some(start) = text.find(&expected) {
        text = text[start..].split("```").next()?.trim();
    }
    let name = Path::new(path).file_stem()?.to_str()?;
    let words = text
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty());
    let declared = words
        .clone()
        .zip(words.skip(1))
        .any(|(kind, word)| matches!(kind, "class" | "interface" | "enum") && word == name);
    (text.starts_with(&expected) && declared).then(|| text.to_owned())
}

pub(super) fn parse_object<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    parse(raw).or_else(|error| {
        let (start, end) = raw
            .find('{')
            .zip(raw.rfind('}'))
            .filter(|(start, end)| start < end)
            .ok_or(error)?;
        Ok(serde_json::from_str(&raw[start..=end])?)
    })
}

pub(super) fn java_reply(raw: &str, path: &str, package: &str) -> Option<String> {
    java_source(raw, path, package).filter(|text| text.ends_with('}') && brace_depth(text) == 0)
}

pub(super) fn brace_depth(text: &str) -> i32 {
    let mut depth = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            '"' | '\'' => {
                while let Some(value) = chars.next() {
                    if value == '\\' {
                        chars.next();
                    } else if value == c {
                        break;
                    }
                }
            }
            '/' if chars.next_if_eq(&'/').is_some() => {
                for value in chars.by_ref() {
                    if value == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.next_if_eq(&'*').is_some() => {
                while let Some(value) = chars.next() {
                    if value == '*' && chars.next_if_eq(&'/').is_some() {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    depth
}

pub(super) fn join_java(prefix: &str, suffix: &str) -> String {
    let suffix = if let Some((_, rest)) = suffix.split_once("```") {
        rest.split_once('\n')
            .map_or(rest, |(_, code)| code)
            .split("```")
            .next()
            .unwrap_or_default()
    } else {
        suffix
    };
    let previous = prefix.trim_end().lines().collect::<Vec<_>>();
    let next = suffix.trim().lines().collect::<Vec<_>>();
    let overlap = (1..=previous.len().min(next.len()).min(16))
        .rev()
        .find(|&n| {
            previous[previous.len() - n..]
                .iter()
                .zip(&next[..n])
                .all(|(a, b)| a.trim() == b.trim())
        })
        .unwrap_or(0);
    format!("{}\n{}", prefix.trim_end(), next[overlap..].join("\n"))
}
