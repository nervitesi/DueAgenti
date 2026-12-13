use super::super::transport_tests::{Fixture, room};
use super::*;
use voices::{Fallback, VoiceId};

fn seat(voice: &ResolvedVoice) -> Seat {
    Seat {
        voice_id: voice.id,
        thread_id: "t1".into(),
        priority: scheduler::Priority::Human,
        created_seq: 0,
        messages: vec![],
    }
}
fn add(job: &mut Job, voice: &ResolvedVoice, kind: protocol::Kind, text: &str) -> Event {
    let mut c = protocol::Contribution::comment(text, "t1");
    c.kind = kind;
    let key = format!("fixture-{}", job.piazza.as_ref().unwrap().seq + 1);
    events::model(job, &key, voice, c).unwrap()
}
fn long() -> (Job, ResolvedVoice) {
    let (mut job, voice) = room(VoiceId::Researcher);
    job.settings.mode = WorkMode::Piazza;
    for i in 0..40 {
        add(
            &mut job,
            &voice,
            protocol::Kind::Comment,
            &format!("Dettaglio opzionale {i} Ω 😀 {}", "abcde ".repeat(75)),
        );
    }
    (job, voice)
}
fn packet(messages: &[Value]) -> Value {
    serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap()
}
fn run(job: &mut Job, f: &mut impl roles::Transport) -> Result<()> {
    let _lease = recovery::Lease::acquire(&job.id)?;
    runtime::run_with(job, &AtomicBool::new(false), &|_, _| {}, f)
}
fn attend(job: &mut Job, voice: &ResolvedVoice) {
    scheduler::attend(
        job,
        voice.id,
        "t1",
        scheduler::Cause {
            id: None,
            seq: 0,
            priority: scheduler::Priority::Human,
        },
    );
    save(job).unwrap();
}

#[test]
fn selective_context_keeps_early_dissent_number_correction_and_original_references_without_deleting_history()
 {
    let (mut job, voice) = long();
    job.settings
        .model_contexts
        .insert(voice.model.clone(), 131072);
    let settings = job.settings.clone();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&voice.id)
        .unwrap()
        .accept_for(&settings, &job.prompt, true)
        .unwrap();
    let voice = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&voice.id],
        true,
    )
    .unwrap();
    let referenced = events::get(&job.id, 12).unwrap().unwrap();
    let mut objection = protocol::Contribution::comment(
        "Il campione esclude il gruppo raro: serve una prova discriminante",
        "t1",
    );
    objection.kind = protocol::Kind::Objection;
    objection.reply_to = Some(referenced.event_id.clone());
    let objection = events::model(&mut job, "early-dissent", &voice, objection).unwrap();
    let correction = add(
        &mut job,
        &voice,
        protocol::Kind::Correction,
        "Rettifica: 17 campioni, il numero 71 era sbagliato",
    );
    let mut human = protocol::Contribution::comment("Usa 17 campioni e preserva il dissenso", "t1");
    human.reply_to = Some(correction.event_id.clone());
    events::human(&mut job, "human-correction", "desktop", human).unwrap();
    for i in 0..20 {
        add(
            &mut job,
            &voice,
            protocol::Kind::Comment,
            &format!("Appendice {i} {}", "abcde ".repeat(75)),
        );
    }
    let count = job.piazza.as_ref().unwrap().seq;
    job.settings.context = context::Mode::Whole;
    let whole = compose(&job, &voice, &seat(&voice), None, true).unwrap();
    job.settings.context = context::Mode::Selective;
    let selected = compose(&job, &voice, &seat(&voice), None, true).unwrap();
    let body = packet(&selected);
    let meta = &body["piazza_context"]["selection"];
    assert!(meta["omitted"].as_u64().unwrap() > 30);
    assert!(
        selected[1]["content"].as_str().unwrap().len()
            < whole[1]["content"].as_str().unwrap().len()
    );
    let ids = body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["event_id"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert!(
        ids.contains(referenced.event_id.as_str())
            && ids.contains(objection.event_id.as_str())
            && ids.contains(correction.event_id.as_str())
    );
    assert!(
        selected[1]["content"]
            .as_str()
            .unwrap()
            .contains("17 campioni")
    );
    assert_eq!(history(&job).unwrap().len(), count as usize);
    assert_eq!(
        events::get(&job.id, 12).unwrap().unwrap().payload_sha256,
        referenced.payload_sha256
    );
    assert!(job.usage.is_empty());
}

#[test]
fn auto_uses_whole_for_small_rooms_and_saves_real_context_components_and_selection_deltas() {
    let (mut job, voice) = room(VoiceId::Researcher);
    job.settings.context = context::Mode::Auto;
    add(
        &mut job,
        &voice,
        protocol::Kind::Comment,
        "Testo breve Ω 😀",
    );
    let messages = compose(&job, &voice, &seat(&voice), None, true).unwrap();
    assert_eq!(
        packet(&messages)["piazza_context"]["selection"]["omitted"],
        0
    );
    let mut f = Fixture::new(&["Risposta fixture"]);
    roles::reply_voice(
        &mut job,
        &voice,
        &provider::client().unwrap(),
        &mut provider::LocalContext::new(None),
        &messages,
        &mut f,
    )
    .unwrap();
    let usage = job.usage[0].context.as_ref().unwrap();
    assert_eq!(
        usage.components.values().map(|v| v.bytes).sum::<usize>(),
        messages
            .iter()
            .map(|m| m["content"].as_str().unwrap().len())
            .sum::<usize>()
    );
    assert!(usage.components["cronologia"].bytes > 0 && usage.components["istruzioni"].bytes > 0);
    assert_eq!(usage.selection.as_ref().unwrap().added_ids, vec!["m1"]);
    add(&mut job, &voice, protocol::Kind::Comment, "Appendice breve");
    let next = packet(&compose(&job, &voice, &seat(&voice), None, true).unwrap());
    assert_eq!(
        next["piazza_context"]["selection"]["added_ids"],
        json!(["m2"])
    );
    assert_eq!(
        next["piazza_context"]["selection"]["removed_ids"],
        json!([])
    );
    assert_eq!(job.total_gpt_tokens(), 48); // Fixture only; no provider contacted.
}

#[test]
fn indispensable_material_that_does_not_fit_pauses_before_any_call_and_keeps_the_turn() {
    let (mut job, voice) = room(VoiceId::Researcher);
    job.settings.mode = WorkMode::Piazza;
    job.settings.context = context::Mode::Selective;
    events::human(
        &mut job,
        "large-human",
        "desktop",
        protocol::Contribution::comment(&"Vincolo indispensabile Ω ".repeat(1000), "t1"),
    )
    .unwrap();
    job.settings
        .model_contexts
        .insert(voice.model.clone(), 8192);
    let settings = job.settings.clone();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&voice.id)
        .unwrap()
        .accept_for(&settings, &job.prompt, true)
        .unwrap();
    let voice = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&voice.id],
        true,
    )
    .unwrap();
    attend(&mut job, &voice);
    let mut f = Fixture::new(&[]);
    let error = run(&mut job, &mut f).unwrap_err();
    assert!(format!("{error:#}").contains("nessun vincolo"));
    assert!(f.calls.is_empty() && job.usage.is_empty());
    assert_eq!(job.piazza.as_ref().unwrap().attention.len(), 1);
    assert!(
        events::get(&job.id, 1)
            .unwrap()
            .unwrap()
            .contribution
            .text
            .ends_with("Ω ")
    );
}

#[test]
fn gaps_modified_bodies_and_missing_critical_references_stop_context_construction() {
    for corrupt in ["gap", "body", "reference"] {
        let (mut job, voice) = long();
        job.settings.context = context::Mode::Selective;
        let conn = memory::connection().unwrap();
        match corrupt {
            "gap" => {
                conn.execute(
                    "DELETE FROM piazza_events WHERE job=?1 AND seq=12",
                    [&job.id],
                )
                .unwrap();
            }
            "body" => {
                conn.execute("UPDATE piazza_events SET data=json_set(data,'$.contribution.text','alterato') WHERE job=?1 AND seq=12",[&job.id]).unwrap();
            }
            _ => {
                job.piazza
                    .as_mut()
                    .unwrap()
                    .message_ids
                    .insert("m999".into());
                let mut c = protocol::Contribution::comment("Riferimento essenziale", "t1");
                c.reply_to = Some("m999".into());
                events::model(&mut job, "missing-reference", &voice, c).unwrap();
            }
        }
        assert!(
            compose(&job, &voice, &seat(&voice), None, true).is_err(),
            "{corrupt}"
        );
        assert!(job.usage.is_empty());
    }
}

#[test]
fn recall_uses_only_this_job_and_approved_materials_and_search_has_stable_filters() {
    let (mut job, voice) = long();
    let original = recall::Recall::Recall { id: "m12".into() }
        .run(&job, &voice, "t1")
        .unwrap();
    assert!(original.contains("Dettaglio opzionale 11"));
    let mut other = room(VoiceId::Researcher).0;
    events::human(
        &mut other,
        "secret",
        "desktop",
        protocol::Contribution::comment("Segreto altro progetto", "t1"),
    )
    .unwrap();
    let search = recall::Recall::RecallSearch {
        query: "Dettaglio".into(),
        thread_id: Some("t1".into()),
        author: Some("researcher".into()),
        revision: Some(1),
        after: Some(5),
        before: Some(35),
        limit: 3,
    }
    .run(&job, &voice, "t1")
    .unwrap();
    let result: Value = serde_json::from_str(&search).unwrap();
    assert_eq!(result["total_matches"], 29);
    assert_eq!(result["matches"].as_array().unwrap().len(), 3);
    assert_eq!(result["matches"][0]["id"], "m34");
    assert!(!search.contains("Segreto altro"));
    let settings = job.settings.clone();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&voice.id)
        .unwrap();
    p.materials = Materials::Thread;
    p.accept_for(&settings, &job.prompt, true).unwrap();
    let scoped = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&voice.id],
        true,
    )
    .unwrap();
    job.piazza.as_mut().unwrap().threads.insert(
        "t2".into(),
        protocol::Thread {
            id: "t2".into(),
            title: "Altro".into(),
            opened_revision: 1,
            closed: false,
        },
    );
    save(&job).unwrap();
    let hidden = events::human(
        &mut job,
        "other-thread",
        "desktop",
        protocol::Contribution::comment("Materiale altro argomento", "t2"),
    )
    .unwrap();
    assert!(
        recall::Recall::Recall {
            id: hidden.event_id
        }
        .run(&job, &scoped, "t1")
        .is_err()
    );
    assert!(
        protocol::permitted_action(
            &scoped,
            &json!({"action":"recall","id":"m1","job":other.id}),
            true
        )
        .is_err()
    );
    assert!(
        recall::Recall::RecallSearch {
            query: String::new(),
            thread_id: None,
            author: None,
            revision: None,
            after: None,
            before: None,
            limit: 21
        }
        .run(&job, &scoped, "t1")
        .is_err()
    );
}

#[test]
fn omitted_original_can_be_recalled_and_used_in_the_next_reply_with_no_extra_supervisor() {
    let (mut job, voice) = long();
    job.settings.context = context::Mode::Selective;
    attend(&mut job, &voice);
    let mut f = Fixture::new(&[
        r#"{"kind":"comment","text":"Recupero il dato originale","requested_action":{"action":"recall","id":"m12"}}"#,
        r#"{"kind":"pass","text":"Dato originale recuperato, nessuna conclusione non verificata"}"#,
    ]);
    run(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    assert_eq!(job.total_gpt_tokens(), 96);
    let first: Value = serde_json::from_str(f.inputs[0][0]["content"].as_str().unwrap()).unwrap();
    assert!(
        !first["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["event_id"] == "m12")
    );
    let second: Value = serde_json::from_str(f.inputs[1][0]["content"].as_str().unwrap()).unwrap();
    assert!(
        second["latest_tool_result"]["text"]
            .as_str()
            .unwrap()
            .contains("Dettaglio opzionale 11")
    );
    let calls = f.calls.len();
    run(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), calls);
    assert_eq!(job.usage.len(), 2);
}

#[test]
fn full_tool_receipt_is_preserved_beyond_the_visible_excerpt_and_damage_stops_recall() {
    let (mut job, voice) = room(VoiceId::Researcher);
    let id = runtime::stage(
        &mut job,
        runtime::Request::Tool {
            voice: voice.clone(),
            action: json!({"action":"read","path":"fixture"}),
        },
    )
    .unwrap();
    job.piazza
        .as_mut()
        .unwrap()
        .intents
        .get_mut(&id)
        .unwrap()
        .status = runtime::IntentStatus::InFlight;
    save(&job).unwrap();
    let raw = format!("{}FINE_ORIGINALE_Ω", "dati ".repeat(10000));
    payloads::received(&mut job, &id, &raw).unwrap();
    let state = job.piazza.as_mut().unwrap();
    state.intents.get_mut(&id).unwrap().status = runtime::IntentStatus::Applied;
    runtime::archive(state.intents.get_mut(&id).unwrap());
    state.evidence_ids.insert("e1".into());
    let mut c = protocol::Contribution::observed(&raw, "t1");
    c.kind = protocol::Kind::Evidence;
    c.evidence_ids = vec!["e1".into()];
    let event = events::application(&mut job, &format!("tool:{id}"), c).unwrap();
    assert!(
        event.contribution.text.len() <= 32000
            && !event.contribution.text.contains("FINE_ORIGINALE")
    );
    let result = recall::Recall::Recall {
        id: event.event_id.clone(),
    }
    .run(&job, &voice, "t1")
    .unwrap();
    assert!(result.contains("FINE_ORIGINALE_Ω"));
    job.settings
        .model_contexts
        .insert(voice.model.clone(), 262144);
    let settings = job.settings.clone();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&voice.id)
        .unwrap()
        .accept_for(&settings, &job.prompt, true)
        .unwrap();
    let voice = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&voice.id],
        true,
    )
    .unwrap();
    let body = packet(&compose(&job, &voice, &seat(&voice), None, true).unwrap());
    assert_eq!(body["latest_tool_result"]["text"], raw);
    memory::connection()
        .unwrap()
        .execute(
            "UPDATE piazza_payloads SET data='alterato' WHERE job=?1",
            [&job.id],
        )
        .unwrap();
    assert!(compose(&job, &voice, &seat(&voice), None, true).is_err());
    assert!(job.usage.is_empty());
}

#[test]
fn a_pause_while_metadata_is_pending_prevents_generation_and_the_saved_turn_can_resume() {
    struct Pausing<'a> {
        stop: &'a AtomicBool,
        inner: Fixture,
    }
    impl roles::Transport for Pausing<'_> {
        fn cloud_available(&mut self, _: &str) -> Result<bool> {
            self.stop.store(true, Ordering::Relaxed);
            Ok(true)
        }
        fn cloud(
            &mut self,
            m: &str,
            e: &str,
            i: Vec<Value>,
            s: &str,
            l: usize,
        ) -> Result<(String, chatgpt::GptUsage)> {
            roles::Transport::cloud(&mut self.inner, m, e, i, s, l)
        }
        fn local(
            &mut self,
            _: &reqwest::blocking::Client,
            _: &str,
            _: &str,
            _: &mut provider::LocalContext,
            _: &[Value],
        ) -> Result<(String, u64)> {
            panic!("No local network")
        }
    }
    let (mut job, voice) = room(VoiceId::Researcher);
    job.settings.mode = WorkMode::Piazza;
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&voice.id)
        .unwrap()
        .fallbacks = vec![Fallback::new("gpt-6.2-astra")];
    let settings = job.settings.clone();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&voice.id)
        .unwrap()
        .accept_for(&settings, &job.prompt, true)
        .unwrap();
    save(&job).unwrap();
    let stop = AtomicBool::new(false);
    let mut f = Pausing {
        stop: &stop,
        inner: Fixture::new(&[]),
    };
    {
        let _lease = recovery::Lease::acquire(&job.id).unwrap();
        assert!(runtime::run_with(&mut job, &stop, &|_, _| {}, &mut f).is_err());
    }
    assert!(f.inner.calls.is_empty() && job.usage.is_empty());
    assert!(
        job.piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .any(|i| i.status == runtime::IntentStatus::Prepared)
    );
    let mut resume = Fixture::new(&[r#"{"kind":"pass","text":"Ripreso dalla richiesta salvata"}"#]);
    run(&mut job, &mut resume).unwrap();
    assert_eq!(resume.calls.len(), 1);
    assert_eq!(job.usage.len(), 1);
}

#[test]
fn automatic_selection_fits_where_whole_history_pauses_and_retains_every_original() {
    let (mut job, voice) = long();
    for i in 0..25 {
        add(
            &mut job,
            &voice,
            protocol::Kind::Comment,
            &format!("Appendice {i} {}", "abcde ".repeat(75)),
        );
    }
    job.settings.context = context::Mode::Whole;
    assert!(compose(&job, &voice, &seat(&voice), None, true).is_err());
    job.settings.context = context::Mode::Auto;
    let body = packet(&compose(&job, &voice, &seat(&voice), None, true).unwrap());
    assert!(
        body["piazza_context"]["selection"]["omitted"]
            .as_u64()
            .unwrap()
            > 30
    );
    assert_eq!(history(&job).unwrap().len(), 65);
    assert_eq!(
        events::get(&job.id, 30)
            .unwrap()
            .unwrap()
            .contribution
            .text
            .len(),
        "Dettaglio opzionale 29 Ω 😀 ".len() + "abcde ".repeat(75).len()
    );
}

#[test]
fn a_missing_last_checkpoint_row_followed_by_a_newer_row_returns_an_error_instead_of_spinning() {
    let (mut job, voice) = long();
    let snapshot = job.clone();
    add(
        &mut job,
        &voice,
        protocol::Kind::Comment,
        "Arrivato dopo il checkpoint",
    );
    memory::connection()
        .unwrap()
        .execute(
            "DELETE FROM piazza_events WHERE job=?1 AND seq=40",
            [&job.id],
        )
        .unwrap();
    let error = history(&snapshot).unwrap_err();
    assert!(format!("{error:#}").contains("m40"));
}

#[test]
fn missing_read_only_recall_is_not_an_uncertain_external_action_or_a_new_proof() {
    let (mut job, voice) = long();
    job.settings.context = context::Mode::Selective;
    attend(&mut job, &voice);
    let mut f = Fixture::new(&[
        r#"{"kind":"comment","text":"Cerco il riferimento indicato","requested_action":{"action":"recall","id":"m999"}}"#,
        r#"{"kind":"pass","text":"L’originale manca; chiedo nuovi dati senza inventare una prova"}"#,
    ]);
    assert!(run(&mut job, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    assert!(job.piazza.as_ref().unwrap().evidence_ids.is_empty());
    assert!(
        !job.piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .any(|i| matches!(
                i.status,
                runtime::IntentStatus::InFlight | runtime::IntentStatus::Uncertain
            ))
    );
    assert!(
        job.piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .any(|i| matches!(i.request, runtime::Request::Tool { .. })
                && i.status == runtime::IntentStatus::FailedSafe)
    );
    run(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    assert_eq!(job.total_gpt_tokens(), 96);
    assert!(
        f.inputs[1][0]["content"]
            .as_str()
            .unwrap()
            .contains("Nessun originale recuperato")
    );
}

#[test]
fn assigned_materials_cannot_gain_another_voices_text_through_a_visible_citation() {
    let (mut job, voice) = long();
    let settings = job.settings.clone();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&voice.id)
        .unwrap();
    p.materials = Materials::Assigned;
    p.accept_for(&settings, &job.prompt, true).unwrap();
    let scoped = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&voice.id],
        true,
    )
    .unwrap();
    let mut c = protocol::Contribution::comment("Riferimento a un testo non assegnato", "t1");
    c.reply_to = Some("m12".into());
    events::human(&mut job, "citation", "desktop", c).unwrap();
    assert!(compose(&job, &scoped, &seat(&scoped), None, true).is_err());
    assert!(
        recall::Recall::Recall { id: "m12".into() }
            .run(&job, &scoped, "t1")
            .is_err()
    );
    assert!(
        protocol::permitted_action(&scoped, &json!({"action":"recall","id":"m0"}), true).is_err()
    );
    assert!(
        protocol::permitted_action(&scoped, &json!({"action":"recall_search","limit":21}), true)
            .is_err()
    );
}

#[test]
fn simulated_local_metadata_capacity_is_used_before_composing_the_actual_turn() {
    struct LocalOnly {
        probes: usize,
        calls: usize,
    }
    impl roles::Transport for LocalOnly {
        fn local_window(&mut self, base: &str, model: &str) -> Result<Option<usize>> {
            assert_eq!(base, "DISABLED-NO-LOCAL");
            assert_eq!(model, "simulated-context-model");
            self.probes += 1;
            Ok(Some(32768))
        }
        fn cloud(
            &mut self,
            _: &str,
            _: &str,
            _: Vec<Value>,
            _: &str,
            _: usize,
        ) -> Result<(String, chatgpt::GptUsage)> {
            panic!("No cloud inference")
        }
        fn local(
            &mut self,
            _: &reqwest::blocking::Client,
            base: &str,
            model: &str,
            context: &mut provider::LocalContext,
            messages: &[Value],
        ) -> Result<(String, u64)> {
            assert_eq!(base, "DISABLED-NO-LOCAL");
            assert_eq!(model, "simulated-context-model");
            assert_eq!(context.window(), 32768);
            assert!(messages[1]["content"].as_str().unwrap().len() > 9000);
            self.calls += 1;
            Ok((
                r#"{"kind":"pass","text":"Risposta sintetica; nessun LLM eseguito"}"#.into(),
                22,
            ))
        }
    }
    let (mut job, voice) = room(VoiceId::Researcher);
    job.settings.mode = WorkMode::Piazza;
    let settings = job.settings.clone();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&voice.id)
        .unwrap();
    p.route = Route::Local;
    p.local_model = "simulated-context-model".into();
    p.accept_for(&settings, &job.prompt, true).unwrap();
    events::human(
        &mut job,
        "critical",
        "desktop",
        protocol::Contribution::comment(&"Vincolo Ω ".repeat(1000), "t1"),
    )
    .unwrap();
    let voice = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&voice.id],
        true,
    )
    .unwrap();
    attend(&mut job, &voice);
    assert!(compose(&job, &voice, &seat(&voice), None, true).is_err());
    let mut f = LocalOnly {
        probes: 0,
        calls: 0,
    };
    run(&mut job, &mut f).unwrap();
    assert_eq!((f.probes, f.calls), (1, 1));
    assert_eq!(job.usage[0].context.as_ref().unwrap().window, 32768);
}
