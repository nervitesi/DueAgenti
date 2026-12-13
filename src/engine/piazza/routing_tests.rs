use super::super::transport_tests::{Fixture, room};
use super::*;
use voices::{Fallback, VoiceId};

struct Router {
    model: Fixture,
    unavailable: BTreeSet<String>,
    probes: Vec<String>,
    local_available: BTreeSet<String>,
    local_calls: Vec<(String, usize)>,
}
impl Router {
    fn new(replies: &[&str], missing: &[&str]) -> Self {
        Self {
            model: Fixture::new(replies),
            unavailable: missing.iter().map(|s| s.to_string()).collect(),
            probes: vec![],
            local_available: BTreeSet::new(),
            local_calls: vec![],
        }
    }
}
impl roles::Transport for Router {
    fn cloud_available(&mut self, model: &str) -> Result<bool> {
        self.probes.push(format!("cloud:{model}"));
        Ok(!self.unavailable.contains(model))
    }
    fn local_window(&mut self, _: &str, model: &str) -> Result<Option<usize>> {
        self.probes.push(format!("local:{model}"));
        ensure!(
            self.local_available.contains(model),
            "Synthetic local catalog unavailable; no network"
        );
        Ok(Some(32768))
    }
    fn cloud(
        &mut self,
        model: &str,
        effort: &str,
        input: Vec<Value>,
        instructions: &str,
        limit: usize,
    ) -> Result<(String, chatgpt::GptUsage)> {
        roles::Transport::cloud(&mut self.model, model, effort, input, instructions, limit)
    }
    fn local(
        &mut self,
        _: &reqwest::blocking::Client,
        _: &str,
        model: &str,
        context: &mut provider::LocalContext,
        _: &[Value],
    ) -> Result<(String, u64)> {
        self.local_calls.push((model.into(), context.max_output()));
        Ok((
            r#"{"kind":"pass","text":"Synthetic local transport only; no model executed"}"#.into(),
            22,
        ))
    }
}
fn configured() -> Job {
    let (mut job, _) = room(VoiceId::Builder);
    job.settings.mode = WorkMode::Piazza;
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .fallbacks = vec![Fallback::new("gpt-6.2-astra")];
    approve(&mut job);
    job
}
fn approve(job: &mut Job) {
    let settings = job.settings.clone();
    let goal = mandate(job).to_owned();
    let discussion = settings.piazza.as_ref().unwrap().discussion();
    for p in job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .values_mut()
        .filter(|p| p.enabled)
    {
        p.accept_for(&settings, &goal, discussion).unwrap();
    }
    save(job).unwrap();
}
fn run(job: &mut Job, router: &mut Router) -> Result<()> {
    let _lease = recovery::Lease::acquire(&job.id)?;
    runtime::run_with(job, &AtomicBool::new(false), &|_, _| {}, router)
}

#[test]
fn an_unavailable_primary_uses_only_the_approved_backup_with_correct_identity_and_shared_caps() {
    let mut job = configured();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .max_calls = 1;
    approve(&mut job);
    let mut router = Router::new(
        &[r#"{"kind":"pass","text":"Risposta del sostituto"}"#],
        &["gpt-6.2-sol"],
    );
    run(&mut job, &mut router).unwrap();
    assert_eq!(router.model.calls.len(), 1);
    assert_eq!(router.model.calls[0].0, "gpt-6.2-astra");
    assert!(router.model.calls[0].2.contains("Model: gpt-6.2-astra"));
    assert_eq!(job.usage.len(), 1);
    assert_eq!(job.usage[0].voice_id, Some(VoiceId::Builder));
    assert_eq!(job.total_gpt_tokens(), 48);
    assert_eq!(
        job.piazza.as_ref().unwrap().intents["intent-1"].status,
        runtime::IntentStatus::FailedSafe
    );
    let events = events::page(&job.id, 0, 20).unwrap();
    assert!(events.iter().any(|e|matches!(&e.author,events::Author::Voice{requested_model,..} if requested_model=="gpt-6.2-astra")));
    inbox::enqueue(
        &job.id,
        "again-capped",
        "desktop",
        inbox::Input::question("Un altro turno"),
    )
    .unwrap();
    run(&mut job, &mut router).unwrap();
    assert_eq!(router.model.calls.len(), 1);
    assert_eq!(router.probes.len(), 2);
    assert!(router.local_calls.is_empty());
}

#[test]
fn probes_are_cached_but_each_real_backup_reply_retains_the_original_question_and_tools() {
    let mut job = configured();
    fs::write(
        job.settings.workspace.join("dato.txt"),
        "dato verificabile Ω",
    )
    .unwrap();
    let mut q = inbox::Input::question("Controlla il dato per questa domanda");
    q.recipients = vec!["builder".into()];
    inbox::enqueue(&job.id, "original-question", "phone", q).unwrap();
    let mut router = Router::new(
        &[
            r#"{"kind":"comment","text":"Leggo il dato","requested_action":{"action":"read","path":"dato.txt"}}"#,
            r#"{"kind":"pass","text":"Dato letto e conservato","evidence_ids":["e1"]}"#,
        ],
        &["gpt-6.2-sol"],
    );
    run(&mut job, &mut router).unwrap();
    assert_eq!(router.model.calls.len(), 2);
    assert_eq!(router.probes.len(), 2);
    assert!(router.model.calls.iter().all(|c| c.0 == "gpt-6.2-astra"));
    assert!(
        serde_json::to_string(&router.model.inputs[0])
            .unwrap()
            .contains("Controlla il dato per questa domanda")
    );
    assert!(
        serde_json::to_string(&router.model.inputs[0])
            .unwrap()
            .contains("m2")
    );
    assert!(
        serde_json::to_string(&router.model.inputs[1])
            .unwrap()
            .contains("dato verificabile Ω")
    );
    assert_eq!(job.total_gpt_tokens(), 96);
}

#[test]
fn a_generation_with_an_uncertain_result_never_switches_to_a_backup_on_resume() {
    let mut job = configured();
    let mut router = Router::new(&[], &[]);
    assert!(run(&mut job, &mut router).is_err());
    assert_eq!(router.model.calls.len(), 1);
    assert_eq!(router.model.calls[0].0, "gpt-6.2-sol");
    let mut restored = phone::job(&job.id).unwrap().unwrap();
    assert!(run(&mut restored, &mut router).is_err());
    assert_eq!(router.model.calls.len(), 1);
    assert_eq!(router.probes.len(), 1);
    assert_eq!(restored.usage[0].total, None);
}

#[test]
fn unavailable_choices_stop_without_reservation_and_without_an_unapproved_third_model() {
    let mut job = configured();
    let mut router = Router::new(&[], &["gpt-6.2-sol", "gpt-6.2-astra"]);
    run(&mut job, &mut router).unwrap();
    assert_eq!(router.probes.len(), 2);
    assert!(router.model.calls.is_empty());
    assert!(job.usage.is_empty());
    assert_eq!(job.piazza.as_ref().unwrap().attention.len(), 1);
    assert!(
        job.piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .all(|i| i.status == runtime::IntentStatus::FailedSafe)
    );
}

#[test]
fn edits_to_a_backup_invalidate_consent_and_manufactured_choice_indexes_never_reach_transport() {
    let mut job = configured();
    let p = &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder];
    let mut backup = voices::resolve_choice(&job, p, true, 1).unwrap();
    backup.choice_index = 2;
    let mut transport = Fixture::new(&[]);
    assert!(
        roles::reply_voice(
            &mut job,
            &backup,
            &provider::client().unwrap(),
            &mut provider::LocalContext::new(None),
            &[],
            &mut transport
        )
        .is_err()
    );
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .fallbacks[0]
        .effort = crate::reasoning::Effort::High;
    assert!(
        job.settings
            .piazza
            .as_ref()
            .unwrap()
            .validate_job(&job)
            .is_err()
    );
    assert!(transport.calls.is_empty());
    assert!(job.usage.is_empty());
    let imported =
        Config::imported(&serde_json::to_string(job.settings.piazza.as_ref().unwrap()).unwrap())
            .unwrap();
    assert!(
        imported
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty())
    );
}

#[test]
fn a_backup_in_discussion_cannot_gain_the_primarys_operational_tools() {
    let mut job = configured();
    let mut router = Router::new(
        &[
            r#"{"kind":"comment","text":"Non è un’autorizzazione","requested_action":{"action":"write","path":"forbidden.txt","content":"no"}}"#,
        ],
        &["gpt-6.2-sol"],
    );
    run(&mut job, &mut router).unwrap();
    assert!(!job.settings.workspace.join("forbidden.txt").exists());
    assert_eq!(router.model.calls.len(), 1);
    assert!(
        events::page(&job.id, 0, 20)
            .unwrap()
            .iter()
            .any(|e| e.contribution.text.contains("Azione rifiutata"))
    );
}

#[test]
fn a_voice_can_select_a_specific_local_model_at_maximum_reasoning_without_contacting_the_mac() {
    let mut job = configured();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap();
    p.route = Route::Local;
    p.local_model = "local-specific-fixture".into();
    p.fallbacks.clear();
    approve(&mut job);
    let original = job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder]
        .accepted_hash
        .clone();
    job.settings.qwen = "different-global-model".into();
    assert_eq!(
        job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder]
            .fingerprint(&job.settings, true)
            .unwrap(),
        original
    );
    let mut router = Router::new(&[], &[]);
    router
        .local_available
        .insert("local-specific-fixture".into());
    run(&mut job, &mut router).unwrap();
    assert_eq!(router.local_calls.len(), 1);
    assert_eq!(router.local_calls[0].0, "local-specific-fixture");
    assert!(router.model.calls.is_empty());
    assert_eq!(job.usage[0].effort, "xhigh");
    assert_eq!(job.usage[0].model, "local-specific-fixture");
}

#[test]
fn a_cloud_backup_of_a_local_primary_remains_bound_to_the_gpt_budget_and_actual_voice() {
    let mut job = configured();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap();
    p.route = Route::Local;
    p.local_model = "offline-local-fixture".into();
    approve(&mut job);
    let before = job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder]
        .accepted_hash
        .clone();
    job.settings.gpt_token_budget = 100_000;
    assert_ne!(
        before,
        job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder]
            .fingerprint(&job.settings, true)
            .unwrap()
    );
    approve(&mut job);
    let mut router = Router::new(&[r#"{"kind":"pass","text":"Solo backup approvato"}"#], &[]);
    run(&mut job, &mut router).unwrap();
    assert!(router.local_calls.is_empty());
    assert_eq!(router.model.calls.len(), 1);
    assert_eq!(router.model.calls[0].0, "gpt-6.2-astra");
    assert_eq!(
        router.probes,
        vec!["local:offline-local-fixture", "cloud:gpt-6.2-astra"]
    );
}

#[test]
fn an_old_primary_request_keeps_its_exact_hash_after_loading_without_choice_metadata() {
    let (job, voice) = room(VoiceId::Builder);
    let request = runtime::Request::Model {
        voice,
        messages: vec![json!({"role":"user","content":"Originale Ω"})],
    };
    let legacy = serde_json::to_string(&request)
        .unwrap()
        .replace(",\"choice_index\":0", "");
    let loaded: runtime::Request = serde_json::from_str(&legacy).unwrap();
    assert_eq!(serde_json::to_string(&loaded).unwrap(), legacy);
    assert_eq!(
        inbox::digest(&loaded).unwrap(),
        studies::file_hash(legacy.as_bytes())
    );
    let old = job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder].clone();
    assert!(old.approved(&job.settings, true));
    let mut value = serde_json::to_value(&old).unwrap();
    value.as_object_mut().unwrap().remove("fallbacks");
    value.as_object_mut().unwrap().remove("local_model");
    let restored: voices::Profile = serde_json::from_value(value).unwrap();
    assert_eq!(
        restored.fingerprint(&job.settings, true).unwrap(),
        old.accepted_hash
    );
}

#[test]
fn a_paid_backup_receipt_is_replayed_without_catalog_or_generation_even_at_its_call_limit() {
    let mut job = configured();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .max_calls = 1;
    approve(&mut job);
    let p = &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder];
    let voice = voices::resolve_choice(&job, p, true, 1).unwrap();
    let id = runtime::stage(
        &mut job,
        runtime::Request::Model {
            voice: voice.clone(),
            messages: vec![],
        },
    )
    .unwrap();
    save(&job).unwrap();
    let intent = job.piazza.as_mut().unwrap().intents.get_mut(&id).unwrap();
    intent.status = runtime::IntentStatus::InFlight;
    intent.usage_index = Some(0);
    save(&job).unwrap();
    let ticket = metrics::begin_voice(&mut job, &voice, Default::default()).unwrap();
    metrics::finish(&mut job, ticket, None, Some(12), true).unwrap();
    payloads::received(
        &mut job,
        &id,
        r#"{"kind":"pass","text":"Ricevuta già pagata del sostituto"}"#,
    )
    .unwrap();
    let mut restored = phone::job(&job.id).unwrap().unwrap();
    let mut router = Router::new(&[], &["gpt-6.2-sol", "gpt-6.2-astra"]);
    run(&mut restored, &mut router).unwrap();
    assert!(router.probes.is_empty() && router.model.calls.is_empty());
    assert_eq!(
        restored.piazza.as_ref().unwrap().intents[&id].status,
        runtime::IntentStatus::Applied
    );
    assert_eq!(restored.usage.len(), 1);
}
#[test]
fn the_local_transport_receives_the_shared_voice_output_cap_without_mutating_legacy_contexts() {
    let mut job = configured();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap();
    p.route = Route::Local;
    p.local_model = "local-capped-fixture".into();
    p.fallbacks.clear();
    approve(&mut job);
    let p = &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder];
    let voice = voices::resolve(&job, p, true).unwrap();
    let messages = vec![
        json!({"role":"system","content":"Read-only fixture"}),
        json!({"role":"user","content":"Return one short comment"}),
    ];
    let context = provider::LocalContext::new(Some(32768));
    let prepared =
        context::preflight(&job.settings, &voice.model, true, &context, "", &messages).unwrap();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .max_tokens = prepared.input_estimate as u64 + 64;
    approve(&mut job);
    let p = &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder];
    let voice = voices::resolve(&job, p, true).unwrap();
    let mut original = context;
    let mut router = Router::new(&[], &[]);
    roles::reply_voice(
        &mut job,
        &voice,
        &provider::client().unwrap(),
        &mut original,
        &messages,
        &mut router,
    )
    .unwrap();
    assert_eq!(router.local_calls[0].1, 64);
    assert_eq!(original.max_output(), 8192);
    assert_eq!(job.usage[0].context.as_ref().unwrap().output_reserve, 64);
    assert!(job.usage[0].input.is_none());
}

#[test]
fn a_received_backup_with_unknown_historical_usage_does_not_need_another_finite_budget_reservation()
{
    let mut job = configured();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap();
    p.max_calls = 1;
    p.max_tokens = 1;
    approve(&mut job);
    let p = &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder];
    let voice = voices::resolve_choice(&job, p, true, 1).unwrap();
    let id = runtime::stage(
        &mut job,
        runtime::Request::Model {
            voice: voice.clone(),
            messages: vec![],
        },
    )
    .unwrap();
    save(&job).unwrap();
    let intent = job.piazza.as_mut().unwrap().intents.get_mut(&id).unwrap();
    intent.status = runtime::IntentStatus::InFlight;
    intent.usage_index = Some(0);
    save(&job).unwrap();
    // Synthetic legacy checkpoint: complete body, no provider usage or context bound.
    let _ticket = metrics::begin_voice(&mut job, &voice, Default::default()).unwrap();
    payloads::received(
        &mut job,
        &id,
        r#"{"kind":"pass","text":"Ricevuta completa, costo storico ignoto"}"#,
    )
    .unwrap();
    let mut router = Router::new(&[], &[]);
    run(&mut job, &mut router).unwrap();
    assert!(router.probes.is_empty() && router.model.calls.is_empty());
    assert_eq!(
        job.piazza.as_ref().unwrap().intents[&id].status,
        runtime::IntentStatus::Applied
    );
    assert_eq!(job.usage[0].total, None);
    assert_eq!(
        payloads::read(&job, &id).unwrap(),
        r#"{"kind":"pass","text":"Ricevuta completa, costo storico ignoto"}"#
    );
}
