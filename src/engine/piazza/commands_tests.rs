use super::*;
fn args(s: &[&str]) -> Vec<String> {
    s.iter().map(|s| s.to_string()).collect()
}
fn parsed(s: &[&str]) -> Options {
    parse(args(s)).unwrap().unwrap()
}

#[test]
fn parser_rejects_missing_values_conflicting_commands_duplicates_invalid_routes_and_future_modes() {
    assert!(parse(args(&["--help"])).unwrap().is_none());
    for a in [
        vec![],
        vec!["prepara"],
        vec![
            "prepara",
            "--cartella",
            "x",
            "--prompt",
            "p",
            "--prompt-file",
            "f",
        ],
        vec![
            "prepara",
            "--cartella",
            "x",
            "--prompt",
            "p",
            "--modo",
            "qualita",
        ],
        vec![
            "prepara",
            "--cartella",
            "x",
            "--prompt",
            "p",
            "--tentativi",
            "8",
        ],
        vec!["riprendi", "--incarico"],
        vec!["riprendi", "--incarico", "id", "--web"],
        vec!["mostra", "--incarico", "id", "--a", "all"],
        vec![
            "scrivi",
            "--incarico",
            "id",
            "--testo",
            "x",
            "--a",
            "builder,,critic",
        ],
        vec![
            "scrivi",
            "--incarico",
            "id",
            "--testo",
            "x",
            "--a",
            "unknown",
        ],
        vec![
            "scrivi",
            "--incarico",
            "id",
            "--testo",
            "x",
            "--rispondi-a",
            "m0",
        ],
        vec![
            "scrivi",
            "--incarico",
            "id",
            "--testo",
            "x",
            "--tipo",
            "permesso",
        ],
        vec![
            "scrivi",
            "--incarico",
            "id",
            "--testo",
            "x",
            "--nonce",
            "n",
            "--nonce",
            "n",
        ],
        vec![
            "prepara",
            "--cartella",
            "x",
            "--prompt",
            "p",
            "--contesto",
            "bad",
        ],
    ] {
        assert!(parse(args(&a)).is_err(), "{a:?}");
    }
    let p = parsed(&[
        "prepara",
        "--cartella",
        "x è Ω",
        "--prompt",
        "Domanda?",
        "--discussione",
        "--modo",
        "piazza",
        "--contesto",
        "selettivo",
        "--solo-gpt",
    ]);
    assert!(p.cloud_only && p.discussion && p.context == Some(context::Mode::Selective));
    let p = parsed(&[
        "scrivi",
        "--incarico",
        "id",
        "--testo",
        "x",
        "--a",
        "critic,builder,critic",
        "--rispondi-a",
        "m2",
        "--argomento",
        "t1",
    ]);
    assert_eq!(p.recipients, vec!["builder", "critic"]);
    assert_eq!(p.reply.as_deref(), Some("m2"));
    assert_eq!(
        parsed(&[
            "scrivi",
            "--incarico",
            "id",
            "--testo",
            "x",
            "--a",
            "critic,all"
        ])
        .recipients,
        vec!["all"]
    );
}

#[test]
fn preparing_from_saved_settings_or_an_imported_profile_never_inherits_consent_or_runs_a_model() {
    let (source_job, voice) = super::super::transport_tests::room(VoiceId::Builder);
    let source = phone::job(&source_job.id).unwrap();
    assert!(source.is_none());
    let directory = tempfile::tempdir().unwrap();
    let prompt = directory.path().join("mandato è.txt");
    fs::write(&prompt, "Ricerca Ω: confronta dati e controevidenza.").unwrap();
    let mut options = Options {
        command: "prepara".into(),
        folder: Some(directory.path().into()),
        prompt_file: Some(prompt),
        cloud_only: true,
        discussion: true,
        ..Default::default()
    };
    let job = prepare(&options, Some(&source_job.settings)).unwrap();
    assert_eq!(job.status, Status::Paused);
    assert!(job.usage.is_empty() && job.plan.is_empty());
    assert!(
        job.settings
            .piazza
            .as_ref()
            .unwrap()
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty() && p.accepted_scope.is_empty())
    );
    assert!(
        !job.settings.allow_process
            && !job.settings.allow_web
            && !job.settings.gitea.enabled
            && !job.settings.gemini.enabled
            && !job.settings.openrouter.enabled
            && !job.settings.luna.enabled
    );
    assert!(
        job.settings
            .piazza
            .as_ref()
            .unwrap()
            .validate_job(&job)
            .is_err()
    );
    assert!(voice.check(&job).is_err());
    let profile = directory.path().join("profilo.json");
    fs::write(
        &profile,
        serde_json::to_string(&source_job.settings.piazza).unwrap(),
    )
    .unwrap();
    options.profile = Some(profile);
    let imported = prepare(&options, None).unwrap();
    assert!(
        imported
            .settings
            .piazza
            .unwrap()
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty() && p.accepted_scope.is_empty())
    );
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
fn cloud_only_rejects_an_active_local_primary_or_backup_without_silently_substituting_it() {
    let (mut original, _) = super::super::transport_tests::room(VoiceId::Builder);
    let dir = tempfile::tempdir().unwrap();
    let options = Options {
        command: "prepara".into(),
        folder: Some(dir.path().into()),
        prompt: Some("Lavoro di prova".into()),
        cloud_only: true,
        ..Default::default()
    };
    original
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .route = Route::Local;
    assert!(
        prepare(&options, Some(&original.settings))
            .err()
            .unwrap()
            .to_string()
            .contains("solo-gpt")
    );
    let profile = original
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap();
    profile.route = Route::Model("fixture-cloud".into());
    profile.fallbacks = vec![voices::Fallback {
        route: Route::Local,
        effort: crate::reasoning::Effort::Low,
        local_model: "fixture-local".into(),
        reason: "fallback".into(),
    }];
    assert!(prepare(&options, Some(&original.settings)).is_err());
    original
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .enabled = false;
    assert!(prepare(&options, Some(&original.settings)).is_ok());
}

#[test]
fn addressed_cli_input_is_idempotent_and_does_not_invoke_or_approve_a_voice() {
    let dir = tempfile::tempdir().unwrap();
    let options = Options {
        command: "prepara".into(),
        folder: Some(dir.path().into()),
        prompt: Some("Mandato originale".into()),
        ..Default::default()
    };
    let job = prepare(&options, None).unwrap();
    save(&job).unwrap();
    let input = Options {
        command: "scrivi".into(),
        job: Some(job.id.clone()),
        text: Some("Domanda, non una nuova autorizzazione".into()),
        recipients: vec!["builder".into()],
        nonce: Some("ritento-1".into()),
        ..Default::default()
    };
    let ack = execute(input.clone()).unwrap();
    assert_eq!(ack["started"], false);
    execute(input.clone()).unwrap();
    assert_eq!(inbox::pending(&job.id).unwrap(), 1);
    let mut changed = input;
    changed.text = Some("altro contenuto".into());
    assert!(execute(changed).is_err());
    let resume = Options {
        command: "riprendi".into(),
        job: Some(job.id.clone()),
        cloud_only: true,
        ..Default::default()
    };
    assert!(execute(resume).is_err());
    let saved = phone::job(&job.id).unwrap().unwrap();
    assert!(saved.usage.is_empty());
    assert_eq!(saved.prompt, "Mandato originale");
    assert!(
        saved
            .settings
            .piazza
            .as_ref()
            .unwrap()
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty())
    );
    let shown = execute(Options {
        command: "mostra".into(),
        job: Some(job.id.clone()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(shown["job"], job.id);
    assert!(shown["events"].as_array().unwrap().is_empty());
}
