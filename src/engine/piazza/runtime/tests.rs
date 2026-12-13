use super::super::transport_tests::{Fixture, room};
use super::*;

fn start(id: VoiceId) -> Job {
    let (mut job, _) = room(id);
    job.settings.mode = WorkMode::Piazza;
    save(&job).unwrap();
    job
}
fn voice(job: &Job, id: VoiceId) -> ResolvedVoice {
    voices::resolve(
        job,
        &job.settings.piazza.as_ref().unwrap().profiles[&id],
        true,
    )
    .unwrap()
}
fn run_fixture(job: &mut Job, fixture: &mut Fixture) -> Result<()> {
    let _lease = recovery::Lease::acquire(&job.id)?;
    run_with(job, &AtomicBool::new(false), &|_, _| {}, fixture)
}

#[test]
fn a_quiet_room_restarts_without_a_model_call_and_a_new_question_wakes_only_its_recipient() {
    let mut job = start(VoiceId::Researcher);
    let mut f = Fixture::new(&[
        r#"{"kind":"comment","text":"Servono dati verificabili"}"#,
        r#"{"kind":"pass","text":"Nessun altro dato"}"#,
    ]);
    run_fixture(&mut job, &mut f).unwrap();
    assert!(job.piazza.as_ref().unwrap().waiting);
    assert_eq!(f.calls.len(), 1);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    let original = job.prompt.clone();
    let mut input = inbox::Input::question("Quali dati mancano?");
    input.recipients = vec!["researcher".into()];
    inbox::enqueue(&job.id, "human-1", "desktop", input).unwrap();
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    assert_eq!(job.prompt, original);
    assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 1);
    assert_eq!(job.total_gpt_tokens(), 96);
}

#[test]
fn malformed_output_and_a_disallowed_write_remain_comments_without_project_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut job = start(VoiceId::Builder);
    job.settings.workspace = dir.path().to_path_buf();
    let settings = job.settings.clone();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .accept_for(&settings, &job.prompt, true)
        .unwrap();
    save(&job).unwrap();
    let mut f = Fixture::new(&[
        r#"{"kind":"comment","text":"Scrivo un file", "requested_action":{"action":"write","path":"forbidden.txt","content":"x"}}"#,
    ]);
    run_fixture(&mut job, &mut f).unwrap();
    assert!(!dir.path().join("forbidden.txt").exists());
    assert_eq!(f.calls.len(), 1);
    let events = events::page(&job.id, 0, 20).unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.contribution.text.contains("Azione rifiutata"))
    );
    let mut input = inbox::Input::question("Riprendi");
    input.recipients = vec!["builder".into()];
    inbox::enqueue(&job.id, "again", "desktop", input).unwrap();
    f.replies
        .push_back("WRITE forbidden.txt con testo non strutturato".into());
    run_fixture(&mut job, &mut f).unwrap();
    assert!(!dir.path().join("forbidden.txt").exists());
    assert!(
        job.piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .all(|i| matches!(i.request, Request::Model { .. }))
    );
}

#[test]
fn an_uncertain_model_request_is_not_sent_again_on_resume() {
    let mut job = start(VoiceId::Critic);
    let mut f = Fixture::new(&[]);
    assert!(run_fixture(&mut job, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    assert!(
        job.piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .any(|i| i.status == IntentStatus::Uncertain)
    );
    let mut recovered = phone::job(&job.id).unwrap().unwrap();
    assert!(run_fixture(&mut recovered, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    assert!(recovered.usage[0].total.is_none());
}

#[test]
fn a_received_reply_is_replayed_after_a_restart_even_when_its_call_cap_is_exhausted() {
    let mut job = start(VoiceId::Critic);
    let settings = job.settings.clone();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Critic)
        .unwrap();
    p.max_calls = 1;
    p.accept_for(&settings, &job.prompt, true).unwrap();
    let voice = voice(&job, VoiceId::Critic);
    let id = prepare(
        &mut job,
        Request::Model {
            voice: voice.clone(),
            messages: vec![],
        },
        "t1",
    )
    .unwrap();
    // Model a real send transition before preserving the legacy inline receipt.
    job.piazza
        .as_mut()
        .unwrap()
        .intents
        .get_mut(&id)
        .unwrap()
        .status = IntentStatus::InFlight;
    save(&job).unwrap();
    let usage: context::Usage = Default::default();
    let ticket = metrics::begin_voice(&mut job, &voice, usage).unwrap();
    metrics::finish(&mut job, ticket, None, Some(12), true).unwrap();
    let receipt = job.piazza.as_mut().unwrap().intents.get_mut(&id).unwrap();
    receipt.status = IntentStatus::Received;
    receipt.response = Some(r#"{"kind":"comment","text":"Ricevuta già pagata"}"#.into());
    save(&job).unwrap();
    let mut recovered = phone::job(&job.id).unwrap().unwrap();
    let mut f = Fixture::new(&[]);
    run_fixture(&mut recovered, &mut f).unwrap();
    assert!(f.calls.is_empty());
    assert_eq!(events::page(&job.id, 0, 20).unwrap().len(), 2);
    run_fixture(&mut recovered, &mut f).unwrap();
    assert_eq!(events::page(&job.id, 0, 20).unwrap().len(), 2);
}

#[test]
fn a_directive_is_saved_as_a_new_revision_and_requires_renewed_scope_consent() {
    let mut job = start(VoiceId::Builder);
    let original = job.prompt.clone();
    let mut input = inbox::Input::question("Cambia obiettivo esplicitamente");
    input.mode = inbox::Mode::Directive;
    inbox::enqueue(&job.id, "directive-1", "phone", input).unwrap();
    let mut f = Fixture::new(&[]);
    assert!(run_fixture(&mut job, &mut f).is_err());
    assert!(f.calls.is_empty());
    assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 2);
    assert_eq!(job.prompt, original);
    assert_eq!(job.piazza.as_ref().unwrap().goals[0].text, original);
}

#[test]
fn a_real_file_read_returns_evidence_and_resumes_the_same_voice_without_writing_the_project() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("dato Ω.txt"), "42\n").unwrap();
    let mut job = start(VoiceId::Researcher);
    job.settings.workspace = dir.path().to_path_buf();
    let settings = job.settings.clone();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Researcher)
        .unwrap()
        .accept_for(&settings, &job.prompt, true)
        .unwrap();
    save(&job).unwrap();
    let mut f = Fixture::new(&[
        r#"{"kind":"comment","text":"Leggo il dato", "requested_action":{"action":"read","path":"dato Ω.txt"}}"#,
        r#"{"kind":"comment","text":"Il file contiene 42", "evidence_ids":["e1"]}"#,
    ]);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    let events = events::page(&job.id, 0, 20).unwrap();
    assert_eq!(events.len(), 4);
    assert!(
        events
            .iter()
            .any(|e| matches!(e.author, events::Author::Application)
                && e.contribution.text.contains("42"))
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("dato Ω.txt")).unwrap(),
        "42\n"
    );
    assert!(!job.work_verified);
    assert_eq!(job.total_gpt_tokens(), 96);
}

#[test]
fn a_disabled_address_does_not_invoke_a_fallback_or_broadcast() {
    let mut job = start(VoiceId::Builder);
    let mut disabled = voices::Profile::new(VoiceId::Critic, "gpt-6.2-sol");
    disabled.enabled = false;
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .insert(disabled.id, disabled);
    // Mark an existing quiet conversation so there is no initial automatic floor allocation.
    job.piazza.as_mut().unwrap().waiting = true;
    save(&job).unwrap();
    let mut input = inbox::Input::question("Solo al critico");
    input.recipients = vec!["critic".into()];
    inbox::enqueue(&job.id, "disabled-1", "desktop", input).unwrap();
    let mut f = Fixture::new(&[]);
    run_fixture(&mut job, &mut f).unwrap();
    assert!(f.calls.is_empty());
    assert!(job.piazza.as_ref().unwrap().waiting);
}

#[test]
fn two_human_questions_keep_their_own_threads_without_an_extra_inventor_turn() {
    let mut job = start(VoiceId::Builder);
    let settings = job.settings.clone();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap();
    p.materials = voices::Materials::Thread;
    p.accept_for(&settings, &job.prompt, true).unwrap();
    let mut inventor = voices::Profile::new(VoiceId::Inventor, "gpt-6.2-sol");
    inventor.enabled = true;
    inventor
        .accept_for(&job.settings, &job.prompt, true)
        .unwrap();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .insert(inventor.id, inventor);
    save(&job).unwrap();
    let mut second = inbox::Input::question("Domanda soltanto secondo argomento");
    second.mode = inbox::Mode::NewThread;
    second.recipients = vec!["builder".into()];
    inbox::enqueue(&job.id, "two-1", "phone", second).unwrap();
    let mut first = inbox::Input::question("Domanda soltanto primo argomento");
    first.thread_id = "t1".into();
    first.recipients = vec!["builder".into()];
    inbox::enqueue(&job.id, "two-2", "desktop", first).unwrap();
    let mut f = Fixture::new(&[
        r#"{"kind":"comment","text":"Risposta al secondo"}"#,
        r#"{"kind":"comment","text":"Risposta al primo"}"#,
    ]);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    let events = events::page(&job.id, 0, 30).unwrap();
    let replies = events
        .iter()
        .filter(|e| matches!(e.author, events::Author::Voice { .. }))
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0].contribution.thread_id, "t2");
    assert_eq!(replies[1].contribution.thread_id, "t1");
    assert!(
        !serde_json::to_string(&f.inputs[0])
            .unwrap()
            .contains("Domanda soltanto primo argomento")
    );
    assert!(
        !serde_json::to_string(&f.inputs[1])
            .unwrap()
            .contains("Domanda soltanto secondo argomento")
    );
}

fn operational_job() -> (tempfile::TempDir, Job, ResolvedVoice) {
    let dir = tempfile::tempdir().unwrap();
    let mut job = start(VoiceId::Builder);
    job.settings.workspace = dir.path().to_path_buf();
    job.settings.piazza.as_mut().unwrap().purpose = Purpose::Delivery;
    let settings = job.settings.clone();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .accept_for(&settings, &job.prompt, false)
        .unwrap();
    let voice = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder],
        false,
    )
    .unwrap();
    save(&job).unwrap();
    (dir, job, voice)
}
fn redirect(job: &Job, nonce: &str) {
    let mut input = inbox::Input::question(
        "Nuovo mandato esplicito: rispondi senza scrivere il file precedente",
    );
    input.mode = inbox::Mode::Directive;
    input.recipients = vec!["builder".into()];
    inbox::enqueue(&job.id, nonce, "desktop", input).unwrap();
}
fn reapprove(job: &mut Job) {
    let settings = job.settings.clone();
    let goal = mandate(job).to_owned();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .accept_for(&settings, &goal, false)
        .unwrap();
    save(job).unwrap();
}

#[test]
fn a_directive_supersedes_an_unsent_write_before_it_can_touch_the_project() {
    let (dir, mut job, voice) = operational_job();
    let id = stage(
        &mut job,
        Request::Tool {
            voice,
            action: json!({"action":"write","path":"old.txt","content":"vecchio"}),
        },
    )
    .unwrap();
    save(&job).unwrap();
    redirect(&job, "redirect-unsent");
    let mut f = Fixture::new(&[]);
    assert!(run_fixture(&mut job, &mut f).is_err());
    assert_eq!(
        job.piazza.as_ref().unwrap().intents[&id].status,
        IntentStatus::Superseded
    );
    assert!(!dir.path().join("old.txt").exists());
    assert!(f.calls.is_empty());
    reapprove(&mut job);
    f.replies
        .push_back(r#"{"kind":"comment","text":"Nuovo mandato ricevuto"}"#.into());
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert!(!dir.path().join("old.txt").exists());
}

#[test]
fn an_old_paid_reply_is_archived_as_history_without_executing_its_action_under_the_new_goal() {
    let (dir, mut job, voice) = operational_job();
    let id = stage(
        &mut job,
        Request::Model {
            voice,
            messages: vec![],
        },
    )
    .unwrap();
    job.piazza
        .as_mut()
        .unwrap()
        .intents
        .get_mut(&id)
        .unwrap()
        .status = IntentStatus::InFlight;
    save(&job).unwrap();
    let raw = r#"{"kind":"comment","text":"Scrittura del mandato precedente","requested_action":{"action":"write","path":"old.txt","content":"vietato nel nuovo mandato"}}"#;
    payloads::received(&mut job, &id, raw).unwrap();
    redirect(&job, "redirect-received");
    let mut f = Fixture::new(&[]);
    assert!(run_fixture(&mut job, &mut f).is_err());
    assert!(f.calls.is_empty());
    reapprove(&mut job);
    f.replies
        .push_back(r#"{"kind":"comment","text":"Risposta soltanto al mandato nuovo"}"#.into());
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert_eq!(payloads::read(&job, &id).unwrap(), raw);
    assert!(
        events::page(&job.id, 0, 30)
            .unwrap()
            .iter()
            .any(|e| matches!(e.author, events::Author::Application)
                && e.contribution.text.contains("Ricevuta storica"))
    );
    assert!(!dir.path().join("old.txt").exists());
}

#[test]
fn a_new_thread_arriving_during_a_model_call_does_not_move_the_old_tool_result_or_leak_it() {
    struct Interleaved {
        inner: Fixture,
        job: String,
    }
    impl roles::Transport for Interleaved {
        fn cloud(
            &mut self,
            model: &str,
            effort: &str,
            input: Vec<Value>,
            instructions: &str,
            limit: usize,
        ) -> Result<(String, chatgpt::GptUsage)> {
            let result = roles::Transport::cloud(
                &mut self.inner,
                model,
                effort,
                input,
                instructions,
                limit,
            )?;
            if self.inner.calls.len() == 1 {
                let mut next = inbox::Input::question("Domanda indipendente nel secondo argomento");
                next.mode = inbox::Mode::NewThread;
                next.recipients = vec!["builder".into()];
                inbox::enqueue(&self.job, "during-call", "phone", next)?;
            }
            Ok(result)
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
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("dato.txt"),
        "valore-solo-del-primo-argomento",
    )
    .unwrap();
    let mut job = start(VoiceId::Builder);
    job.settings.workspace = dir.path().to_path_buf();
    let settings = job.settings.clone();
    let p = job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap();
    p.materials = voices::Materials::Thread;
    p.accept_for(&settings, &job.prompt, true).unwrap();
    save(&job).unwrap();
    let mut transport = Interleaved {
        job: job.id.clone(),
        inner: Fixture::new(&[
            r#"{"kind":"comment","text":"Leggo il primo argomento","requested_action":{"action":"read","path":"dato.txt"}}"#,
            r#"{"kind":"comment","text":"Rispondo al secondo"}"#,
            r#"{"kind":"comment","text":"Ho controllato il file del primo","evidence_ids":["e1"]}"#,
        ]),
    };
    run_with(
        &mut job,
        &AtomicBool::new(false),
        &|_, _| {},
        &mut transport,
    )
    .unwrap();
    assert_eq!(transport.inner.calls.len(), 3);
    let all = events::page(&job.id, 0, 30).unwrap();
    let proof = all
        .iter()
        .find(|e| {
            e.contribution.evidence_ids == ["e1"] && matches!(e.author, events::Author::Application)
        })
        .unwrap();
    assert_eq!(proof.contribution.thread_id, "t1");
    assert!(
        !serde_json::to_string(&transport.inner.inputs[1])
            .unwrap()
            .contains("valore-solo-del-primo-argomento")
    );
    assert!(
        serde_json::to_string(&transport.inner.inputs[2])
            .unwrap()
            .contains("valore-solo-del-primo-argomento")
    );
}

fn reapprove_room(job: &mut Job) {
    let settings = job.settings.clone();
    let goal = mandate(job).to_owned();
    let discussion = settings.piazza.as_ref().unwrap().discussion();
    for profile in job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .values_mut()
        .filter(|p| p.enabled)
    {
        profile.accept_for(&settings, &goal, discussion).unwrap();
    }
    save(job).unwrap();
}

#[test]
fn a_waiting_turn_resumes_after_an_explicitly_reapproved_limit_increase() {
    let mut job = start(VoiceId::Builder);
    let config = job.settings.piazza.as_mut().unwrap();
    config.max_cycles = 1;
    config.max_deep_calls = 0;
    reapprove_room(&mut job);
    let mut f = Fixture::new(&[
        r#"{"kind":"question","text":"Controllo il limite","recipients":["builder"]}"#,
        r#"{"kind":"pass","text":"Ripreso lo stesso turno"}"#,
    ]);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert!(job.piazza.as_ref().unwrap().waiting);
    assert_eq!(job.piazza.as_ref().unwrap().attention.len(), 1);
    job.settings.piazza.as_mut().unwrap().max_cycles = 2;
    reapprove_room(&mut job);
    let mut restored = phone::job(&job.id).unwrap().unwrap();
    run_fixture(&mut restored, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    assert_eq!(restored.total_gpt_tokens(), 96);
    assert!(restored.piazza.as_ref().unwrap().attention.is_empty());
    run_fixture(&mut restored, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
}

#[test]
fn a_pre_send_budget_rejection_keeps_the_turn_without_reserving_or_sending() {
    let mut job = start(VoiceId::Builder);
    job.settings.gpt_token_budget = 1;
    reapprove_room(&mut job);
    let mut f = Fixture::new(&[r#"{"kind":"pass","text":"Budget ora sufficiente"}"#]);
    assert!(run_fixture(&mut job, &mut f).is_err());
    assert!(f.calls.is_empty());
    assert!(job.usage.is_empty());
    assert_eq!(job.piazza.as_ref().unwrap().attention.len(), 1);
    assert!(
        job.piazza
            .as_ref()
            .unwrap()
            .intents
            .values()
            .any(|i| i.status == IntentStatus::FailedSafe)
    );
    job.settings.gpt_token_budget = 0;
    reapprove_room(&mut job);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert_eq!(job.usage.len(), 1);
}

#[test]
fn a_prepared_request_is_replaced_after_reapproval_instead_of_using_the_old_effort() {
    let mut job = start(VoiceId::Builder);
    let old_voice = voice(&job, VoiceId::Builder);
    let id = prepare(
        &mut job,
        Request::Model {
            voice: old_voice,
            messages: vec![],
        },
        "t1",
    )
    .unwrap();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .effort = crate::reasoning::Effort::Medium;
    reapprove_room(&mut job);
    let mut f = Fixture::new(&[r#"{"kind":"pass","text":"Nuovo livello approvato"}"#]);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert_eq!(f.calls[0].1, "medium");
    assert_eq!(
        job.piazza.as_ref().unwrap().intents[&id].status,
        IntentStatus::Superseded
    );
    assert_eq!(job.usage.len(), 1);
}

#[test]
fn an_unavailable_local_voice_does_not_contact_a_model_or_starve_an_approved_gpt_voice() {
    let mut job = start(VoiceId::Researcher);
    let config = job.settings.piazza.as_mut().unwrap();
    config.profiles.get_mut(&VoiceId::Researcher).unwrap().route = Route::Local;
    let mut builder = voices::Profile::new(VoiceId::Builder, "gpt-6.2-sol");
    builder.enabled = true;
    config.profiles.insert(VoiceId::Builder, builder);
    reapprove_room(&mut job);
    let mut q = inbox::Input::question("Rispondete al dato ciascuno nel proprio ruolo");
    q.recipients = vec!["researcher".into(), "builder".into()];
    inbox::enqueue(&job.id, "both-unavailable", "desktop", q).unwrap();
    let mut f = Fixture::new(&[r#"{"kind":"pass","text":"GPT ha risposto, manca il locale"}"#]);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert_eq!(job.usage.len(), 1);
    assert_eq!(job.usage[0].voice_id, Some(VoiceId::Builder));
    let state = job.piazza.as_ref().unwrap();
    assert!(state.waiting);
    assert_eq!(state.attention.len(), 1);
    assert_eq!(state.attention[0].voice_id, VoiceId::Researcher);
    assert!(
        state
            .intents
            .values()
            .any(|i| i.status == IntentStatus::FailedSafe)
    );
    assert!(
        !state
            .intents
            .values()
            .any(|i| matches!(i.status, IntentStatus::InFlight | IntentStatus::Uncertain))
    );
}

#[test]
fn an_exhausted_voice_keeps_its_question_while_another_voice_can_answer() {
    let mut job = start(VoiceId::Builder);
    let mut f = Fixture::new(&[
        r#"{"kind":"pass","text":"Prima risposta"}"#,
        r#"{"kind":"pass","text":"Risposta del ricercatore"}"#,
    ]);
    run_fixture(&mut job, &mut f).unwrap();
    let config = job.settings.piazza.as_mut().unwrap();
    config
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .max_calls = 1;
    let mut other = voices::Profile::new(VoiceId::Researcher, "gpt-6.2-sol");
    other.enabled = true;
    config.profiles.insert(VoiceId::Researcher, other);
    reapprove_room(&mut job);
    let mut q = inbox::Input::question("Seconda domanda a due voci");
    q.recipients = vec!["builder".into(), "researcher".into()];
    inbox::enqueue(&job.id, "both-capped", "desktop", q).unwrap();
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 2);
    assert_eq!(job.usage[1].voice_id, Some(VoiceId::Researcher));
    assert_eq!(
        job.piazza.as_ref().unwrap().attention[0].voice_id,
        VoiceId::Builder
    );
}

#[test]
fn a_planning_job_or_unknown_process_cannot_enter_the_operational_piazza() {
    let mut job = start(VoiceId::Builder);
    let mut f = Fixture::new(&[]);
    job.planning_only = true;
    assert!(run_fixture(&mut job, &mut f).is_err());
    job.planning_only = false;
    job.active_process = Some("unknown cargo process".into());
    assert!(run_fixture(&mut job, &mut f).is_err());
    assert!(f.calls.is_empty());
    assert!(job.usage.is_empty());
    assert_eq!(job.piazza.as_ref().unwrap().seq, 0);
}

#[test]
fn closing_a_room_before_work_spends_nothing_and_only_an_explicit_reopen_wakes_it() {
    let mut job = start(VoiceId::Builder);
    let mut close = inbox::Input::question("Chiudo per ora, senza attestare successo");
    close.mode = inbox::Mode::CloseRoom;
    inbox::enqueue(&job.id, "close-initial", "desktop", close).unwrap();
    let mut f = Fixture::new(&[r#"{"kind":"pass","text":"Ripreso dopo la riapertura"}"#]);
    run_fixture(&mut job, &mut f).unwrap();
    assert!(job.piazza.as_ref().unwrap().closed);
    assert!(f.calls.is_empty());
    assert_eq!(job.status, Status::Paused);
    assert!(
        inbox::enqueue(
            &job.id,
            "closed-question",
            "phone",
            inbox::Input::question("Domanda senza riapertura")
        )
        .is_err()
    );
    run_fixture(&mut job, &mut f).unwrap();
    assert!(f.calls.is_empty());
    let mut reopen = inbox::Input::question("Riapriamo il filo");
    reopen.mode = inbox::Mode::Reopen;
    inbox::enqueue(&job.id, "reopen-initial", "phone", reopen).unwrap();
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert!(!job.piazza.as_ref().unwrap().closed);
    assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 1);
}

#[test]
fn closing_a_received_write_keeps_the_receipt_and_never_executes_it_on_reopen() {
    let (dir, mut job, voice) = operational_job();
    let id = prepare(
        &mut job,
        Request::Model {
            voice,
            messages: vec![],
        },
        "t1",
    )
    .unwrap();
    job.piazza
        .as_mut()
        .unwrap()
        .intents
        .get_mut(&id)
        .unwrap()
        .status = IntentStatus::InFlight;
    save(&job).unwrap();
    let raw = r#"{"kind":"comment","text":"Proposta prima della chiusura","requested_action":{"action":"write","path":"cancelled.txt","content":"non scrivere"}}"#;
    payloads::received(&mut job, &id, raw).unwrap();
    let stale = job.clone();
    let mut close = inbox::Input::question("Annulla questa attività");
    close.mode = inbox::Mode::CloseRoom;
    inbox::enqueue(&job.id, "close-received", "desktop", close).unwrap();
    let mut f = Fixture::new(&[r#"{"kind":"pass","text":"Ricevuta solo storica"}"#]);
    run_fixture(&mut job, &mut f).unwrap();
    assert!(f.calls.is_empty());
    assert!(!dir.path().join("cancelled.txt").exists());
    assert!(job.piazza.as_ref().unwrap().intents[&id].cancelled);
    assert_eq!(payloads::read(&job, &id).unwrap(), raw);
    assert!(save(&stale).is_err());
    let mut reopen = inbox::Input::question("Riapri, ma non ripetere l’azione annullata");
    reopen.mode = inbox::Mode::Reopen;
    inbox::enqueue(&job.id, "reopen-received", "desktop", reopen).unwrap();
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert!(!dir.path().join("cancelled.txt").exists());
    assert_eq!(
        job.piazza.as_ref().unwrap().intents[&id].status,
        IntentStatus::Applied
    );
    assert_eq!(payloads::read(&job, &id).unwrap(), raw);
}

#[test]
fn closing_a_thread_preserves_other_turns_and_a_later_queued_close_cannot_reopen_the_room() {
    let mut job = start(VoiceId::Builder);
    job.piazza.as_mut().unwrap().threads.insert(
        "t2".into(),
        protocol::Thread {
            id: "t2".into(),
            title: "Altro filo".into(),
            opened_revision: 1,
            closed: false,
        },
    );
    save(&job).unwrap();
    let mut close = inbox::Input::question("Chiudo soltanto il primo");
    close.mode = inbox::Mode::CloseThread;
    close.thread_id = "t1".into();
    inbox::enqueue(&job.id, "close-thread", "desktop", close.clone()).unwrap();
    let mut other = inbox::Input::question("Rispondi sul secondo");
    other.thread_id = "t2".into();
    inbox::enqueue(&job.id, "other-thread", "phone", other).unwrap();
    let mut f = Fixture::new(&[r#"{"kind":"pass","text":"Solo secondo filo"}"#]);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert!(job.piazza.as_ref().unwrap().threads["t1"].closed);
    assert!(!job.piazza.as_ref().unwrap().closed);
    assert!(
        serde_json::to_string(&f.inputs[0])
            .unwrap()
            .contains("Rispondi sul secondo")
    );
    let mut end = inbox::Input::question("Chiudo tutta la stanza");
    end.mode = inbox::Mode::CloseRoom;
    end.thread_id = "t2".into();
    close.thread_id = "t2".into();
    inbox::enqueue(&job.id, "end-room", "desktop", end).unwrap();
    inbox::enqueue(&job.id, "queued-close", "phone", close).unwrap();
    run_fixture(&mut job, &mut f).unwrap();
    assert!(job.piazza.as_ref().unwrap().closed);
    assert_eq!(f.calls.len(), 1);
}

#[test]
fn reopening_does_not_authorize_an_automatic_resend_of_an_uncertain_request() {
    let mut job = start(VoiceId::Builder);
    let mut f = Fixture::new(&[]);
    assert!(run_fixture(&mut job, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    let mut close = inbox::Input::question("Ferma questa stanza incerta");
    close.mode = inbox::Mode::CloseRoom;
    inbox::enqueue(&job.id, "close-uncertain", "desktop", close).unwrap();
    run_fixture(&mut job, &mut f).unwrap();
    let mut reopen = inbox::Input::question("Riapri il filo");
    reopen.mode = inbox::Mode::Reopen;
    inbox::enqueue(&job.id, "reopen-uncertain", "desktop", reopen).unwrap();
    assert!(run_fixture(&mut job, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    assert!(job.usage[0].total.is_none());
}

#[test]
fn an_anti_stall_inventor_turn_preserves_other_pending_voices_for_the_next_human_input() {
    let mut job = start(VoiceId::Builder);
    for id in [VoiceId::Inventor, VoiceId::Researcher] {
        let mut p = voices::Profile::new(id, "gpt-6.2-sol");
        p.enabled = true;
        job.settings.piazza.as_mut().unwrap().profiles.insert(id, p);
    }
    reapprove_room(&mut job);
    let mut f = Fixture::new(&[
        r#"{"kind":"question","text":"Non ho ancora una prova","recipients":["builder"]}"#,
        r#"{"kind":"question","text":"Chiedo al ricercatore un dato nuovo","recipients":["researcher"]}"#,
        r#"{"kind":"pass","text":"Non propongo una falsa alternativa"}"#,
        r#"{"kind":"pass","text":"Rispondo dopo la richiesta esplicita"}"#,
    ]);
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 3);
    assert_eq!(job.usage[2].voice_id, Some(VoiceId::Inventor));
    let state = job.piazza.as_ref().unwrap();
    assert!(state.waiting && state.escape_attempted);
    assert!(
        state
            .attention
            .iter()
            .any(|s| s.voice_id == VoiceId::Researcher)
    );
    let mut input = inbox::Input::question("Ora ascoltiamo il ricercatore");
    input.recipients = vec!["researcher".into()];
    inbox::enqueue(&job.id, "minority-after-stall", "desktop", input).unwrap();
    run_fixture(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 4);
    assert_eq!(job.usage[3].voice_id, Some(VoiceId::Researcher));
    assert_eq!(job.piazza.as_ref().unwrap().nonhuman_turns, 3);
}
