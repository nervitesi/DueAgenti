use super::*;

fn fixture() -> (tempfile::TempDir, Job) {
    let dir = tempfile::tempdir().unwrap();
    let mut job = engine::memory::tests::job();
    job.settings.workspace = dir.path().to_path_buf();
    job.settings.mode = engine::WorkMode::Piazza;
    job.settings.gpt = "gpt-6.2-sol".into();
    job.settings.piazza = Some(Config::manual(&job.settings));
    job.piazza = Some(piazza::protocol::State::first("Domanda di prova"));
    (dir, job)
}
fn deliver(view: &mut PiazzaUi, settings: &mut Settings, job: Option<&Job>) -> bool {
    view.show(
        &egui::Context::default(),
        settings,
        Project {
            prompt: "mandato",
            workspace: Path::new("."),
        },
        &[],
        job,
        false,
    )
}

#[test]
fn a_late_approval_cannot_overwrite_a_profile_edited_while_the_worker_was_running() {
    let (_dir, job) = fixture();
    let mut settings = job.settings.clone();
    let original = settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder].clone();
    let previous = serde_json::to_string(&original).unwrap();
    let mut approved = original.clone();
    approved.accept_for(&settings, &job.prompt, true).unwrap();
    settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .max_calls = 3;
    let mut view = PiazzaUi::default();
    view.tx
        .send(Reply::Approved(VoiceId::Builder, previous, approved))
        .unwrap();
    assert!(!deliver(&mut view, &mut settings, None));
    let current = &settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder];
    assert_eq!(current.max_calls, 3);
    assert!(current.accepted_hash.is_empty());
    assert!(view.note.contains("scartata"));
}

#[test]
fn phone_input_wakes_only_the_followed_waiting_piazza_once_for_the_same_queue() {
    let (_dir, mut job) = fixture();
    job.piazza.as_mut().unwrap().waiting = true;
    let mut settings = job.settings.clone();
    let mut view = PiazzaUi {
        job: job.id.clone(),
        ..Default::default()
    };
    view.tx
        .send(Reply::Loaded(job.id.clone(), vec![], 1, 0))
        .unwrap();
    assert!(deliver(&mut view, &mut settings, Some(&job)));
    view.tx
        .send(Reply::Loaded(job.id.clone(), vec![], 1, 0))
        .unwrap();
    assert!(!deliver(&mut view, &mut settings, Some(&job)));
    let mut other = job.clone();
    other.id = "other-current-job".into();
    other.settings.mode = engine::WorkMode::Team;
    view.tx
        .send(Reply::Loaded(job.id.clone(), vec![], 2, 0))
        .unwrap();
    assert!(!deliver(&mut view, &mut settings, Some(&other)));
}

#[test]
fn the_room_and_composer_render_with_visible_provenance_without_network_or_database_io() {
    let (_dir, job) = fixture();
    let mut settings = job.settings.clone();
    let event = Event {
        schema: 1,
        job_id: job.id.clone(),
        event_id: "m1".into(),
        seq: 1,
        utc_ms: 0,
        author: Author::Voice {
            id: VoiceId::Critic,
            requested_model: "modello-richiesto".into(),
            effective_model: None,
        },
        goal_revision: 1,
        contribution: piazza::protocol::Contribution::comment("Osservazione integrale Ω", "t1"),
        payload_sha256: "hash".into(),
    };
    for width in [1200.0, 560.0] {
        let ctx = egui::Context::default();
        let mut view = PiazzaUi {
            open: true,
            config: false,
            job: job.id.clone(),
            events: vec![event.clone()],
            selected: Some(1),
            busy: true,
            refreshed: Some(Instant::now()),
            stamp: Some((job.id.clone(), 0)),
            ..Default::default()
        };
        let mut composer_visible = false;
        let mut labels = String::new();
        for _ in 0..3 {
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    assert!(!view.show(
                        ctx,
                        &mut settings,
                        Project {
                            prompt: &job.prompt,
                            workspace: job.settings.workspace.as_path()
                        },
                        &[],
                        Some(&job),
                        false
                    ));
                },
            );
            labels.clear();
            composer_visible = false;
            for shape in frame.shapes {
                if let egui::Shape::Text(text) = shape.shape {
                    labels.push_str(text.galley.text());
                    labels.push('\n');
                    if text.galley.text().contains("Invia alla Piazza")
                        && shape.clip_rect.contains(text.pos)
                    {
                        composer_visible = true;
                    }
                }
            }
        }
        assert!(
            composer_visible,
            "Composer must stay visible at width {width}"
        );
        assert!(labels.contains("Conversazione"));
        if width > 850.0 {
            assert!(labels.contains("non comunicato dal servizio"));
            assert!(labels.contains("Osservazione integrale Ω"));
        }
    }
}

#[test]
fn historical_pages_replace_the_cache_and_late_pages_cannot_overwrite_a_newer_navigation() {
    let (_dir, job) = fixture();
    let mut settings = job.settings.clone();
    let event = Event {
        schema: 1,
        job_id: job.id.clone(),
        event_id: "m1".into(),
        seq: 1,
        utc_ms: 0,
        author: Author::Human {
            source: "desktop".into(),
        },
        goal_revision: 1,
        contribution: piazza::protocol::Contribution::comment("Dettaglio precedente Ω", "t1"),
        payload_sha256: "hash".into(),
    };
    let mut view = PiazzaUi {
        job: job.id.clone(),
        selected: Some(1),
        selected_event: Some(event.clone()),
        events: vec![event.clone()],
        ..Default::default()
    };
    view.navigate(piazza::events::Window::After(1));
    let generation = view.page_generation;
    let mut newer = event.clone();
    newer.seq = 500;
    newer.event_id = "m500".into();
    view.tx
        .send(Reply::Loaded(
            job.id.clone(),
            vec![newer.clone()],
            0,
            generation - 1,
        ))
        .unwrap();
    deliver(&mut view, &mut settings, None);
    assert_eq!(view.events[0].seq, 1);
    view.tx
        .send(Reply::Loaded(job.id.clone(), vec![newer], 0, generation))
        .unwrap();
    deliver(&mut view, &mut settings, None);
    assert_eq!(view.events.len(), 1);
    assert_eq!(view.events[0].seq, 500);
    assert_eq!(
        view.selected_event.as_ref().unwrap().contribution.text,
        "Dettaglio precedente Ω"
    );
    assert_eq!(view.page_window, piazza::events::Window::Before(501));
    view.tx
        .send(Reply::Detail("other-job".into(), 1, None))
        .unwrap();
    deliver(&mut view, &mut settings, None);
    assert!(view.selected_event.is_some());
}

#[test]
fn applying_the_analyst_suggestion_is_visible_but_never_wakes_or_approves_the_task() {
    let (_dir, job) = fixture();
    let mut settings = job.settings.clone();
    let mut view = PiazzaUi {
        analysis_running: true,
        ..Default::default()
    };
    view.tx
        .send(Reply::AnalysisApplied(Box::new(job.clone())))
        .unwrap();
    assert!(!deliver(&mut view, &mut settings, None));
    assert!(!view.analysis_busy());
    let applied = view.take_applied().unwrap();
    assert_eq!(applied.id, job.id);
    assert!(
        settings
            .piazza
            .as_ref()
            .unwrap()
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty())
    );
    assert!(view.take_applied().is_none());
    assert!(view.note.contains("nessun lavoro avviato"));
}

#[test]
fn an_explicit_recovery_updates_the_visible_job_without_starting_or_changing_grants() {
    let (_dir, job) = fixture();
    let mut settings = job.settings.clone();
    let before = serde_json::to_value(&settings).unwrap();
    let mut view = PiazzaUi {
        busy: true,
        recovery_ack: true,
        recovery_reason: "Decisione esplicita".into(),
        ..Default::default()
    };
    view.tx
        .send(Reply::Recovered(Box::new(job.clone())))
        .unwrap();
    assert!(!deliver(&mut view, &mut settings, None));
    assert_eq!(view.take_applied().unwrap().id, job.id);
    assert_eq!(serde_json::to_value(&settings).unwrap(), before);
    assert!(!view.busy && !view.recovery_ack);
    assert!(view.recovery_reason.is_empty());
}

#[test]
fn preparing_a_conversion_updates_the_next_task_without_waking_or_approving_it() {
    let (_dir, mut job) = fixture();
    let mut settings = job.settings.clone();
    let previous = handoff::guard(&settings, "mandato", Path::new(".")).unwrap();
    for p in job.settings.piazza.as_mut().unwrap().profiles.values_mut() {
        p.accepted_hash.clear();
        p.accepted_scope.clear();
    }
    job.settings.piazza.as_mut().unwrap().purpose = Purpose::Delivery;
    let mut view = PiazzaUi {
        conversion_running: true,
        conversion_pending: Some("convert-1".into()),
        ..Default::default()
    };
    view.tx
        .send(Reply::Converted(
            "convert-1".into(),
            previous,
            Ok(Box::new(job.clone())),
        ))
        .unwrap();
    assert!(!deliver(&mut view, &mut settings, None));
    assert!(!view.analysis_busy());
    assert_eq!(view.take_conversion().unwrap().id, job.id);
    assert!(view.take_conversion().is_none());
    assert_eq!(settings.piazza.as_ref().unwrap().purpose, Purpose::Delivery);
    assert!(
        settings
            .piazza
            .as_ref()
            .unwrap()
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty())
    );
    assert!(view.note.contains("nessun lavoro avviato"));
}

#[test]
fn a_late_or_cancelled_conversion_cannot_replace_the_newly_edited_configuration() {
    let (_dir, job) = fixture();
    for cancelled in [false, true] {
        let mut settings = job.settings.clone();
        let previous = handoff::guard(&settings, "mandato", Path::new(".")).unwrap();
        settings.allow_web = !settings.allow_web;
        let before = serde_json::to_value(&settings).unwrap();
        let mut view = PiazzaUi {
            conversion_running: true,
            conversion_pending: (!cancelled).then(|| "convert-1".into()),
            ..Default::default()
        };
        view.tx
            .send(Reply::Converted(
                "convert-1".into(),
                previous,
                Ok(Box::new(job.clone())),
            ))
            .unwrap();
        assert!(!deliver(&mut view, &mut settings, None));
        assert!(view.take_conversion().is_none());
        assert_eq!(serde_json::to_value(&settings).unwrap(), before);
        assert!(!view.analysis_busy());
    }
}

#[test]
fn an_unrelated_conversion_reply_cannot_unlock_a_different_pending_preparation() {
    let (_dir, job) = fixture();
    let mut settings = job.settings.clone();
    let previous = handoff::guard(&settings, "mandato", Path::new(".")).unwrap();
    let mut view = PiazzaUi {
        conversion_running: true,
        conversion_pending: Some("newer".into()),
        ..Default::default()
    };
    view.tx
        .send(Reply::Converted("old".into(), previous, Ok(Box::new(job))))
        .unwrap();
    assert!(!deliver(&mut view, &mut settings, None));
    assert!(view.analysis_busy());
    assert!(view.take_conversion().is_none());
    assert_eq!(view.conversion_pending.as_deref(), Some("newer"));
}
