//! Tests replace only the remote I/O. Resolution, preparation, chat and accounting are real.
use super::*;
use voices::{Profile, ResolvedVoice, VoiceId};

pub(super) struct Fixture {
    pub replies: std::collections::VecDeque<String>,
    pub calls: Vec<(String, String, String, usize)>,
    pub inputs: Vec<Vec<Value>>,
}
impl Fixture {
    pub fn new(replies: &[&str]) -> Self {
        Self {
            replies: replies.iter().map(|s| s.to_string()).collect(),
            calls: vec![],
            inputs: vec![],
        }
    }
}
impl roles::Transport for Fixture {
    fn local_window(&mut self, _: &str, _: &str) -> Result<Option<usize>> {
        anyhow::bail!("Catalogo locale fixture non disponibile: nessun contatto di rete")
    }
    fn cloud(
        &mut self,
        model: &str,
        effort: &str,
        input: Vec<Value>,
        instructions: &str,
        limit: usize,
    ) -> Result<(String, chatgpt::GptUsage)> {
        self.inputs.push(input.clone());
        self.calls
            .push((model.into(), effort.into(), instructions.into(), limit));
        ensure!(
            input.iter().all(|m| m["role"] != "system"),
            "System leaked into input"
        );
        let reply = self.replies.pop_front().context("Fixture exhausted")?;
        let usage = serde_json::from_value(
            json!({"input_tokens":31,"output_tokens":17,"total_tokens":48}),
        )?;
        Ok((reply, usage))
    }
    fn local(
        &mut self,
        _: &reqwest::blocking::Client,
        _: &str,
        _: &str,
        _: &mut provider::LocalContext,
        _: &[Value],
    ) -> Result<(String, u64)> {
        panic!("An all-GPT Piazza must never contact a local model")
    }
}
pub(super) fn room(id: VoiceId) -> (Job, ResolvedVoice) {
    let mut job = memory::tests::job();
    job.settings.workspace = storage()
        .unwrap()
        .join("piazza-fixture-projects")
        .join(&job.id);
    fs::create_dir_all(&job.settings.workspace).unwrap();
    job.settings.base = "DISABLED-NO-LOCAL".into();
    job.settings.gpt_token_budget = 0;
    let mut profile = Profile::new(id, "gpt-6.2-sol");
    profile.enabled = true;
    profile
        .accept_for(&job.settings, &job.prompt, true)
        .unwrap();
    let mut config = Config::default();
    config.profiles.insert(id, profile);
    job.settings.piazza = Some(config);
    job.piazza = Some(protocol::State::first("Domanda originale"));
    let voice = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&id],
        true,
    )
    .unwrap();
    (job, voice)
}

#[test]
fn approved_voice_uses_its_own_model_effort_prompt_and_first_durable_identity() {
    let (mut job, voice) = room(VoiceId::Critic);
    let mut transport = Fixture::new(&["Risposta critica"]);
    let messages = vec![
        json!({"role":"system","content":voice.id.instructions("italiano","scope-esatto")}),
        json!({"role":"user","content":"Quale controllo manca?"}),
    ];
    let answer = roles::reply_voice(
        &mut job,
        &voice,
        &provider::client().unwrap(),
        &mut provider::LocalContext::new(None),
        &messages,
        &mut transport,
    )
    .unwrap();
    assert_eq!(answer, "Risposta critica");
    assert_eq!(transport.calls.len(), 1);
    let (model, effort, prompt, limit) = &transport.calls[0];
    assert_eq!(model, "gpt-6.2-sol");
    assert_eq!(effort, "high");
    assert!(prompt.contains("scope-esatto") && prompt.contains("critic"));
    assert!(!prompt.contains("You are the Verifier"));
    assert!(*limit >= 16);
    let saved = phone::job(&job.id).unwrap().unwrap();
    assert_eq!(saved.usage[0].voice_id, Some(VoiceId::Critic));
    assert_eq!(saved.usage[0].agent, "Piazza · critic");
    assert_eq!(saved.usage[0].model, "gpt-6.2-sol");
    assert_eq!(saved.usage[0].total, Some(48));
    assert_eq!(job.total_gpt_tokens(), 48);
    assert!(saved.usage[0].context.is_some());
}

#[test]
fn manufactured_or_changed_voice_is_rejected_before_io_and_reservation() {
    let (mut job, voice) = room(VoiceId::Builder);
    let mut transport = Fixture::new(&[]);
    let mut bad = voice.clone();
    bad.model = "gpt-6.2-astra".into();
    for changed in [bad, {
        let mut v = voice.clone();
        v.tools.write = true;
        v
    }] {
        assert!(
            roles::reply_voice(
                &mut job,
                &changed,
                &provider::client().unwrap(),
                &mut provider::LocalContext::new(None),
                &[],
                &mut transport
            )
            .is_err()
        );
    }
    job.settings.workspace.push("different");
    assert!(voice.check(&job).is_err());
    assert!(transport.calls.is_empty() && job.usage.is_empty());
}

#[test]
fn per_voice_limits_count_stable_ids_and_cannot_be_bypassed_by_a_display_name() {
    let (mut job, voice) = room(VoiceId::Critic);
    let mut profile = job.settings.piazza.as_ref().unwrap().profiles[&voice.id].clone();
    profile.max_calls = 1;
    profile.accept(&job.settings, true).unwrap();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .insert(profile.id, profile);
    let voice = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&voice.id],
        true,
    )
    .unwrap();
    let mut transport = Fixture::new(&["Risposta"]);
    roles::reply_voice(
        &mut job,
        &voice,
        &provider::client().unwrap(),
        &mut provider::LocalContext::new(None),
        &[],
        &mut transport,
    )
    .unwrap();
    job.usage[0].agent = "Nome nuovo".into();
    assert!(voice.check(&job).is_err());
    assert_eq!(transport.calls.len(), 1);
}

#[test]
fn changing_a_local_endpoint_invalidates_the_exact_voice_approval_without_contact() {
    let (mut job, _) = room(VoiceId::Builder);
    let mut profile = job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder].clone();
    profile.route = Route::Local;
    profile.accept(&job.settings, true).unwrap();
    assert!(profile.approved(&job.settings, true));
    job.settings.base = "http://127.0.0.1:1/v1".into();
    assert!(!profile.approved(&job.settings, true));
}
