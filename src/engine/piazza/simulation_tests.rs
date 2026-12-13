use super::*;

fn setup(case: Case, delay: u64) -> (tempfile::TempDir, Job) {
    let dir = tempfile::tempdir().unwrap();
    let environment = environment(&dir.path().join("isolata")).unwrap();
    let job = prepare(&environment, case, delay).unwrap();
    (dir, job)
}
fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

#[test]
fn parser_requires_isolation_and_rejects_live_options_missing_values_duplicates_and_ranges() {
    assert_eq!(parse(args(&["--help"])).unwrap(), None);
    assert!(parse(vec![]).is_err());
    for values in [
        vec!["--cartella"],
        vec!["--cartella", "--finestra"],
        vec!["--cartella", "x", "--scenario"],
        vec!["--cartella", "x", "--scenario", "mac"],
        vec!["--cartella", "x", "--ritardo-ms", "5001"],
        vec!["--cartella", "x", "--ritardo-ms", "-1"],
        vec!["--cartella", "x", "--ritardo-ms"],
        vec!["--cartella", "x", "--finestra", "--finestra"],
        vec!["--cartella", "x", "--solo-gpt"],
        vec!["--cartella", "x", "--chatgpt-login"],
        vec!["--help", "--finestra"],
    ] {
        assert!(parse(args(&values)).is_err(), "{values:?}");
    }
    let valid = parse(args(&[
        "--cartella",
        "C:/prova con Unicode è Ω",
        "--finestra",
        "--scenario",
        "discussione",
    ]))
    .unwrap()
    .unwrap();
    assert_eq!(valid.case, Case::Discussion);
    assert_eq!(valid.delay_ms, 3000);
    assert!(valid.window);
    assert_eq!(
        parse(args(&["--cartella", "x", "--ritardo-ms", "0"]))
            .unwrap()
            .unwrap()
            .delay_ms,
        0
    );
}

#[test]
fn fixture_coordinator_writes_rereads_waits_and_resume_never_spends_real_tokens() {
    let (_dir, mut job) = setup(Case::File, 0);
    assert!(!report(&job).unwrap()["fixture_passed"].as_bool().unwrap());
    let stop = AtomicBool::new(false);
    super::super::super::run(&mut job, &stop, |_, _| {}).unwrap();
    assert_eq!(
        fs::read(job.settings.workspace.join(FILE)).unwrap(),
        CONTENT.as_bytes()
    );
    assert_eq!(job.usage.len(), 3);
    assert!(job.usage.iter().all(|c| c.provider == "Simulazione"
        && c.total == Some(0)
        && c.voice_id == Some(VoiceId::Builder)));
    assert_eq!(job.worker_gpt_turns, 0);
    assert!(job.role_tokens.is_empty());
    assert_eq!(job.total_gpt_tokens(), 0);
    assert!(job.piazza.as_ref().unwrap().waiting);
    assert_eq!(job.artifacts, vec![FILE]);
    assert_eq!(report(&job).unwrap()["fixture_passed"], true);
    assert!(
        chat::messages(&job.id, 0)
            .unwrap()
            .iter()
            .filter(|m| m.model == MODEL)
            .all(|m| m.place == "Simulazione")
    );
    let mut recovered = phone::job(&job.id).unwrap().unwrap();
    super::super::super::run(&mut recovered, &stop, |_, _| {}).unwrap();
    assert_eq!(recovered.usage.len(), 3);
    fs::write(job.settings.workspace.join(FILE), "alterato").unwrap();
    assert_eq!(report(&recovered).unwrap()["fixture_passed"], false);
}

#[test]
fn pausing_a_fixture_before_reply_is_safe_and_resuming_reuses_the_original_job() {
    let (_dir, mut job) = setup(Case::File, 100);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(25));
            stop.store(true, Ordering::Relaxed);
        });
        let _ = super::super::super::run(&mut job, &stop, |_, _| {});
    });
    assert!(!job.settings.workspace.join(FILE).exists());
    assert_eq!(job.total_gpt_tokens(), 0);
    assert!(job.piazza.as_ref().is_none_or(|s| {
        s.intents
            .values()
            .all(|i| i.status != IntentStatus::Uncertain)
    }));
    let id = job.id.clone();
    let mut recovered = phone::job(&id).unwrap().unwrap();
    stop.store(false, Ordering::Relaxed);
    super::super::super::run(&mut recovered, &stop, |_, _| {}).unwrap();
    assert_eq!(recovered.id, id);
    assert_eq!(report(&recovered).unwrap()["fixture_passed"], true);
    assert!(
        recovered
            .usage
            .iter()
            .all(|c| c.provider == "Simulazione" && c.total == Some(0))
    );
}

#[test]
fn discussion_fixture_does_not_create_a_result_or_claim_a_real_delivery() {
    let (_dir, mut job) = setup(Case::Discussion, 0);
    super::super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!(job.artifacts.is_empty());
    assert!(!job.settings.workspace.join(FILE).exists());
    assert_eq!(job.usage.len(), 1);
    assert_eq!(report(&job).unwrap()["fixture_passed"], true);
    assert_eq!(report(&job).unwrap()["quality_claim"], false);
    assert_ne!(job.status, Status::Completed);
}

#[test]
fn fixture_grants_cannot_be_imported_or_reused_with_live_transport_or_without_the_descriptor() {
    use roles::Transport;
    let (_dir, mut job) = setup(Case::File, 0);
    let config = job.settings.piazza.as_ref().unwrap();
    assert!(Config::imported(&serde_json::to_string(config).unwrap()).is_err());
    let voice = voices::resolve(&job, &config.profiles[&VoiceId::Builder], false).unwrap();
    let mut live = super::super::transport_tests::Fixture::new(&["not sent"]);
    let result = runtime::run_with(&mut job, &AtomicBool::new(false), &|_, _| {}, &mut live);
    assert!(result.unwrap_err().to_string().contains("intercambiabili"));
    assert!(live.calls.is_empty() && job.usage.is_empty());
    let scenario = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .simulation
        .take()
        .unwrap();
    assert!(
        !job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder]
            .approved(&job.settings, false)
    );
    let stop = AtomicBool::new(false);
    let mut fixture = Fixture {
        stop: &stop,
        scenario,
    };
    assert!(fixture.isolated_simulation());
    assert!(runtime::run_with(&mut job, &stop, &|_, _| {}, &mut fixture).is_err());
    assert!(job.usage.is_empty());
    assert!(voice.check(&job).is_err());
}

#[test]
fn the_fixed_fixture_cannot_run_processes_fetch_urls_write_other_files_or_change_its_goal() {
    let (_dir, mut job) = setup(Case::File, 0);
    let root = job.settings.workspace.clone();
    let stop = AtomicBool::new(false);
    for action in [
        Action::Write {
            path: "altro.txt".into(),
            content: CONTENT.into(),
        },
        Action::Write {
            path: FILE.into(),
            content: "diverso".into(),
        },
        Action::Run {
            program: "cmd".into(),
            args: vec![],
        },
        Action::Fetch {
            url: "http://127.0.0.1:1".into(),
        },
        Action::Read {
            path: "../altro.txt".into(),
            from: None,
            to: None,
            offset: None,
        },
    ] {
        assert!(execute(&mut job, &root, action, &stop).is_err());
    }
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    job.settings.allow_web = true;
    assert!(validate(&job).is_err());
    job.settings.allow_web = false;
    job.prompt.push_str(" cambia il file");
    assert!(validate(&job).is_err());
}

#[test]
fn an_unrelated_nonempty_directory_or_unknown_marker_is_never_reused_or_removed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("mantieni.txt"), "originale").unwrap();
    assert!(environment(dir.path()).is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("mantieni.txt")).unwrap(),
        "originale"
    );
    assert!(!dir.path().join(MARKER).exists());
    let empty = tempfile::tempdir().unwrap();
    fs::write(empty.path().join(MARKER), r#"{"schema":99}"#).unwrap();
    assert!(environment(empty.path()).is_err());
    assert_eq!(
        fs::read_to_string(empty.path().join(MARKER)).unwrap(),
        r#"{"schema":99}"#
    );
    assert!(environment(Path::new("relativa")).is_err());
}

#[test]
fn future_fixture_headers_and_stale_descriptors_cannot_overwrite_saved_data() {
    let (_dir, job) = setup(Case::File, 0);
    persist(&job).unwrap();
    let conn = memory::connection().unwrap();
    let original: String = conn
        .query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))
        .unwrap();
    let mut future: Value = serde_json::from_str(&original).unwrap();
    future["settings"]["piazza"]["simulation"]["schema"] = json!(99);
    future["settings"]["piazza"]["simulation"]["opaque_future"] = json!({"preserve":"Ω"});
    let future = serde_json::to_string(&future).unwrap();
    conn.execute(
        "UPDATE jobs SET data=?2 WHERE id=?1",
        params![job.id, future],
    )
    .unwrap();
    assert!(save(&job).is_err());
    let unchanged: String = conn
        .query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))
        .unwrap();
    assert_eq!(unchanged, future);
    conn.execute(
        "UPDATE jobs SET data=?2 WHERE id=?1",
        params![job.id, original],
    )
    .unwrap();
    let mut stripped = job.clone();
    stripped.settings.piazza.as_mut().unwrap().simulation = None;
    assert!(save(&stripped).is_err());
    let mut changed = job.clone();
    changed
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .simulation
        .as_mut()
        .unwrap()
        .delay_ms = 1;
    assert!(save(&changed).is_err());
    let mut typed_future = job.clone();
    typed_future
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .simulation
        .as_mut()
        .unwrap()
        .schema = 2;
    assert!(save(&typed_future).is_err());
    let unchanged: String = conn
        .query_row("SELECT data FROM jobs WHERE id=?1", [&job.id], |r| r.get(0))
        .unwrap();
    assert_eq!(unchanged, original);
}

#[test]
fn cli_resume_selects_the_same_fixture_and_rejects_reconfiguration_or_real_jobs() {
    for values in [
        vec!["--cartella", "x", "--riprendi"],
        vec!["--cartella", "x", "--riprendi", "../id"],
        vec!["--cartella", "x", "--riprendi", "id", "--ritardo-ms", "0"],
        vec!["--cartella", "x", "--riprendi", "id", "--scenario", "file"],
    ] {
        assert!(parse(args(&values)).is_err(), "{values:?}");
    }
    let options = parse(args(&[
        "--cartella",
        "x",
        "--riprendi",
        "same-id",
        "--finestra",
    ]))
    .unwrap()
    .unwrap();
    assert_eq!(options.resume.as_deref(), Some("same-id"));
    let (_dir, mut job) = setup(Case::File, 0);
    persist(&job).unwrap();
    super::super::super::run(&mut job, &AtomicBool::new(false), |_, _| {}).unwrap();
    let mut recovered = resume(&job.id).unwrap();
    super::super::super::run(&mut recovered, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert_eq!(job.id, recovered.id);
    assert_eq!(recovered.usage.len(), 3);
    let legacy = memory::tests::job();
    save(&legacy).unwrap();
    assert!(resume(&legacy.id).is_err());
    assert!(resume("absent").is_err());
    let (_dir, discussion) = setup(Case::Discussion, 0);
    assert_eq!(discussion.prompt, DISCUSSION_GOAL);
    assert_ne!(discussion.prompt, GOAL);
    let mut old_discussion = discussion.clone();
    old_discussion.prompt = GOAL.into();
    assert!(validate(&old_discussion).is_ok()); // Old isolated fixture remains readable, never a delivery.
}
