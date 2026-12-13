use super::super::transport_tests::{Fixture, room};
use super::*;
fn uncertain() -> (Job, Fixture, String, String) {
    let (mut job, _) = room(VoiceId::Builder);
    job.settings.mode = WorkMode::Piazza;
    save(&job).unwrap();
    let mut f = Fixture::new(&[]);
    assert!(runtime::run_with(&mut job, &AtomicBool::new(false), &|_, _| {}, &mut f).is_err());
    let intent = job
        .piazza
        .as_ref()
        .unwrap()
        .intents
        .values()
        .find(|i| i.status == IntentStatus::Uncertain)
        .unwrap();
    let (id, hash) = (intent.id.clone(), intent.input_sha256.clone());
    assert_eq!(f.calls.len(), 1);
    (job, f, id, hash)
}
fn approve(job: &mut Job) {
    let settings = job.settings.clone();
    let goal = mandate(job).to_owned();
    for p in job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .values_mut()
        .filter(|p| p.enabled)
    {
        p.accept_for(&settings, &goal, true).unwrap();
    }
    save(job).unwrap();
}
fn question(job: &Job, nonce: &str) {
    inbox::enqueue(
        &job.id,
        nonce,
        "desktop",
        inbox::Input::question(
            "Nuova richiesta esplicita: rispondi senza inventare il risultato mancante",
        ),
    )
    .unwrap();
}
#[test]
fn abandoning_is_idempotent_preserves_unknown_usage_and_never_resends_or_starts_work() {
    let (job, mut f, id, hash) = uncertain();
    let mut recovered = abandon_model(
        &job.id,
        &id,
        &hash,
        "Conservo la risposta mancante senza ripetere la richiesta",
    )
    .unwrap();
    assert_eq!(
        recovered.piazza.as_ref().unwrap().intents[&id].status,
        IntentStatus::Abandoned
    );
    assert!(recovered.usage[0].total.is_none());
    assert_eq!(recovered.usage.len(), 1);
    let events = events::page(&job.id, 0, 20).unwrap().len();
    recovered = abandon_model(
        &job.id,
        &id,
        &hash,
        "La stessa scelta non crea un secondo evento",
    )
    .unwrap();
    assert_eq!(events::page(&job.id, 0, 20).unwrap().len(), events);
    runtime::run_with(&mut recovered, &AtomicBool::new(false), &|_, _| {}, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert!(reservation(&recovered).unwrap() > 0);
}
#[test]
fn an_unknown_result_reserves_budget_before_an_explicit_new_request_and_keeps_real_counts_separate()
{
    let (job, mut f, id, hash) = uncertain();
    let mut recovered = abandon_model(
        &job.id,
        &id,
        &hash,
        "Accetto di procedere con costo ignoto e riserva prudenziale",
    )
    .unwrap();
    let reserve = reservation(&recovered).unwrap();
    recovered.settings.gpt_token_budget = 1;
    approve(&mut recovered);
    question(&recovered, "new-budget-request");
    f.replies
        .push_back(r#"{"kind":"pass","text":"Nuova risposta con budget approvato"}"#.into());
    assert!(
        runtime::run_with(&mut recovered, &AtomicBool::new(false), &|_, _| {}, &mut f).is_err()
    );
    assert_eq!(f.calls.len(), 1);
    assert_eq!(recovered.usage.len(), 1);
    recovered.settings.gpt_token_budget = reserve + 30_000;
    approve(&mut recovered);
    runtime::run_with(&mut recovered, &AtomicBool::new(false), &|_, _| {}, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    assert_eq!(recovered.usage.len(), 2);
    assert_eq!(recovered.usage[0].total, None);
    assert_eq!(recovered.usage[1].total, Some(48));
    assert_eq!(recovered.total_gpt_tokens(), 48);
    assert_eq!(reservation(&recovered).unwrap(), reserve);
}
#[test]
fn the_individual_voice_ceiling_also_reserves_its_unknown_usage() {
    let (job, mut f, id, hash) = uncertain();
    let mut recovered =
        abandon_model(&job.id, &id, &hash, "Procedo nei limiti del profilo").unwrap();
    let reserve = reservation(&recovered).unwrap();
    recovered
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .max_tokens = 1;
    approve(&mut recovered);
    question(&recovered, "voice-budget-request");
    runtime::run_with(&mut recovered, &AtomicBool::new(false), &|_, _| {}, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    recovered
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .max_tokens = reserve + 30_000;
    approve(&mut recovered);
    f.replies
        .push_back(r#"{"kind":"pass","text":"Nuovo turno del profilo"}"#.into());
    runtime::run_with(&mut recovered, &AtomicBool::new(false), &|_, _| {}, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    assert!(f.calls[1].3 <= 30_000);
}
#[test]
fn recovery_rejects_a_changed_identity_a_live_lease_and_an_unknown_process() {
    let (mut job, f, id, hash) = uncertain();
    assert!(
        abandon_model(
            &job.id,
            &id,
            "wrong-hash",
            "Non autorizzare un’altra richiesta"
        )
        .is_err()
    );
    {
        let _lease = recovery::Lease::acquire(&job.id).unwrap();
        assert!(abandon_model(&job.id, &id, &hash, "Altro coordinatore ancora attivo").is_err());
    }
    job.active_process = Some("processo con esito ignoto".into());
    save(&job).unwrap();
    assert!(
        abandon_model(
            &job.id,
            &id,
            &hash,
            "Non cancellare il marcatore del processo"
        )
        .is_err()
    );
    assert_eq!(f.calls.len(), 1);
    assert!(
        phone::job(&job.id)
            .unwrap()
            .unwrap()
            .active_process
            .is_some()
    );
}
#[test]
fn direct_voice_calls_cannot_bypass_an_unacknowledged_unknown_request() {
    let (mut job, mut f, _, _) = uncertain();
    let p = &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder];
    let voice = voices::resolve(&job, p, true).unwrap();
    assert!(
        roles::reply_voice(
            &mut job,
            &voice,
            &provider::client().unwrap(),
            &mut provider::LocalContext::new(None),
            &[],
            &mut f
        )
        .is_err()
    );
    assert_eq!(f.calls.len(), 1);
    assert_eq!(job.usage.len(), 1);
}

#[test]
fn a_proven_pre_send_auth_failure_is_not_unknown_and_retries_only_on_explicit_resume() {
    struct AuthFixture {
        fail: bool,
        attempts: usize,
        model: Fixture,
    }
    impl roles::Transport for AuthFixture {
        fn cloud(
            &mut self,
            model: &str,
            effort: &str,
            input: Vec<Value>,
            instructions: &str,
            limit: usize,
        ) -> Result<(String, chatgpt::GptUsage)> {
            self.attempts += 1;
            if self.fail {
                self.fail = false;
                return Err(anyhow::anyhow!("Sessione fixture assente").context(roles::NotSent));
            }
            roles::Transport::cloud(&mut self.model, model, effort, input, instructions, limit)
        }
        fn local(
            &mut self,
            _: &reqwest::blocking::Client,
            _: &str,
            _: &str,
            _: &mut provider::LocalContext,
            _: &[Value],
        ) -> Result<(String, u64)> {
            panic!("No local inference")
        }
    }
    let (mut job, _) = room(VoiceId::Builder);
    job.settings.mode = WorkMode::Piazza;
    save(&job).unwrap();
    let mut transport = AuthFixture {
        fail: true,
        attempts: 0,
        model: Fixture::new(&[
            r#"{"kind":"pass","text":"Nuovo tentativo dopo accesso ripristinato"}"#,
        ]),
    };
    assert!(
        runtime::run_with(
            &mut job,
            &AtomicBool::new(false),
            &|_, _| {},
            &mut transport
        )
        .is_err()
    );
    assert_eq!(job.usage[0].total, Some(0));
    assert_eq!(job.total_gpt_tokens(), 0);
    assert!(transport.model.calls.is_empty());
    assert_eq!(transport.attempts, 1);
    assert!(
        job.piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .any(|i| i.status == IntentStatus::FailedSafe)
    );
    runtime::run_with(
        &mut job,
        &AtomicBool::new(false),
        &|_, _| {},
        &mut transport,
    )
    .unwrap();
    assert_eq!(transport.attempts, 2);
    assert_eq!(transport.model.calls.len(), 1);
    assert_eq!(job.total_gpt_tokens(), 48);
    assert_eq!(job.usage[0].total, Some(0));
}
#[test]
fn an_old_unknown_receipt_without_a_context_bound_cannot_spend_a_finite_budget() {
    let (job, mut f, id, hash) = uncertain();
    // Synthetic legacy checkpoint; production writers cannot remove a saved context estimate.
    let mut raw = serde_json::to_value(&job).unwrap();
    raw["usage"][0]["context"] = Value::Null;
    memory::connection()
        .unwrap()
        .execute(
            "UPDATE jobs SET data=?2 WHERE id=?1",
            params![job.id, raw.to_string()],
        )
        .unwrap();
    let mut recovered = abandon_model(
        &job.id,
        &id,
        &hash,
        "Conservo il costo ignoto privo di limite storico",
    )
    .unwrap();
    assert!(reservation(&recovered).is_err());
    recovered.settings.gpt_token_budget = 100_000;
    approve(&mut recovered);
    question(&recovered, "legacy-unknown-bound");
    assert!(
        runtime::run_with(&mut recovered, &AtomicBool::new(false), &|_, _| {}, &mut f).is_err()
    );
    assert_eq!(f.calls.len(), 1);
    assert_eq!(recovered.usage[0].total, None);
}
#[test]
fn an_uncertain_tool_cannot_be_archived_as_a_model_request() {
    let (mut job, voice) = room(VoiceId::Builder);
    job.settings.mode = WorkMode::Piazza;
    let id = runtime::stage(
        &mut job,
        Request::Tool {
            voice,
            action: json!({"action":"read","path":"x"}),
        },
    )
    .unwrap();
    save(&job).unwrap();
    let entry = job.piazza.as_mut().unwrap().intents.get_mut(&id).unwrap();
    entry.status = IntentStatus::InFlight;
    let hash = entry.input_sha256.clone();
    save(&job).unwrap();
    assert!(
        abandon_model(
            &job.id,
            &id,
            &hash,
            "Non confondere uno strumento con un modello"
        )
        .is_err()
    );
    let saved = phone::job(&job.id).unwrap().unwrap();
    assert_eq!(
        saved.piazza.as_ref().unwrap().intents[&id].status,
        IntentStatus::InFlight
    );
    assert!(saved.usage.is_empty());
}
