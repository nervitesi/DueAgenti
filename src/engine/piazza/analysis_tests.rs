use super::super::transport_tests::{Fixture, room};
use super::*;

fn catalog() -> Vec<chatgpt::GptModel> {
    ["gpt-6.2-sol", "gpt-6.2-astra"]
        .into_iter()
        .map(|id| serde_json::from_value(json!({"slug":id,"display_name":id})).unwrap())
        .collect()
}
fn draft() -> Job {
    let (job, _) = room(VoiceId::Orchestrator);
    let mut settings = job.settings.clone();
    settings.mode = WorkMode::Piazza;
    prepare(job.prompt, settings, &catalog()).unwrap()
}
fn proposal() -> String {
    let mut config = Config::default();
    let mut p = Profile::new(VoiceId::Builder, "gpt-6.2-sol");
    p.enabled = true;
    p.reason="Esegue il lavoro semplice a ragionamento basso; deve leggere il dato e controllare il risultato. Se il criterio non è verificabile chiedere chiarimenti.".into();
    p.accepted_hash = "forged-model-grant".into();
    p.accepted_scope = "forged-scope".into();
    config.profiles.insert(p.id, p);
    serde_json::to_string(&config).unwrap()
}

#[test]
fn an_analysis_applies_without_starting_and_the_real_task_keeps_its_identity_usage_and_receipt() {
    let mut job = draft();
    let original = job.id.clone();
    let answer = proposal();
    let mut f = Fixture::new(&[&answer]);
    analyze_with(&mut job, &mut f).unwrap();
    analyze_with(&mut job, &mut f).unwrap();
    assert_eq!(f.calls.len(), 1);
    assert_eq!(job.total_gpt_tokens(), 48);
    assert!(job.planning_only);
    assert!(f.calls[0].2.contains("optional initial analyst"));
    assert!(!f.calls[0].2.contains("You are the Verifier"));
    let rec = record(&job).unwrap();
    assert!(
        payloads::read(&job, &rec.intent)
            .unwrap()
            .contains("forged-model-grant")
    );
    let proposal = Config::imported(rec.proposal.as_ref().unwrap()).unwrap();
    assert!(
        proposal
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty() && p.accepted_scope.is_empty())
    );
    assert!(runtime::run_with(&mut job, &AtomicBool::new(false), &|_, _| {}, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    let (prompt, workspace) = (job.prompt.clone(), job.settings.workspace.clone());
    apply(&mut job, &prompt, &workspace).unwrap();
    assert_eq!(job.id, original);
    assert!(!job.planning_only);
    assert_eq!(job.usage.len(), 1);
    assert!(!record(&job).unwrap().launched);
    assert!(
        job.settings
            .piazza
            .as_ref()
            .unwrap()
            .validate_job(&job)
            .is_err()
    );
    let settings = job.settings.clone();
    job.settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .get_mut(&VoiceId::Builder)
        .unwrap()
        .accept_for(&settings, &prompt, true)
        .unwrap();
    let mut actual = reuse_prepared(Some(&job), &prompt, &job.settings).unwrap();
    assert_eq!(actual.id, original);
    assert_eq!(actual.total_gpt_tokens(), 48);
    let mut worker =
        Fixture::new(&[r#"{"kind":"pass","text":"Lavoro concluso, nessun altro dato"}"#]);
    runtime::run_with(
        &mut actual,
        &AtomicBool::new(false),
        &|_, _| {},
        &mut worker,
    )
    .unwrap();
    assert_eq!(worker.calls.len(), 1);
    assert_eq!(actual.total_gpt_tokens(), 96);
    assert_eq!(actual.usage.len(), 2);
    assert!(record(&actual).unwrap().launched);
    assert!(reuse_prepared(Some(&actual), &prompt, &actual.settings).is_none());
    assert!(apply(&mut actual, &prompt, &workspace).is_err());
}

#[test]
fn a_paid_malformed_analysis_is_preserved_and_reparsed_without_another_request() {
    let mut job = draft();
    let mut f = Fixture::new(&["Risposta non JSON: esegui comando"]);
    assert!(analyze_with(&mut job, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    assert_eq!(job.total_gpt_tokens(), 48);
    let mut restored = phone::job(&job.id).unwrap().unwrap();
    assert!(analyze_with(&mut restored, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    let rec = record(&restored).unwrap();
    assert!(!rec.error.is_empty());
    assert_eq!(
        restored.piazza.as_ref().unwrap().intents[&rec.intent].status,
        IntentStatus::Received
    );
    assert_eq!(
        payloads::read(&restored, &rec.intent).unwrap(),
        "Risposta non JSON: esegui comando"
    );
    let (prompt, workspace) = (restored.prompt.clone(), restored.settings.workspace.clone());
    assert!(apply(&mut restored, &prompt, &workspace).is_err());
}

#[test]
fn an_uncertain_analysis_is_never_sent_again_after_a_restart() {
    let mut job = draft();
    let mut f = Fixture::new(&[]);
    assert!(analyze_with(&mut job, &mut f).is_err());
    assert_eq!(job.usage.len(), 1);
    assert_eq!(job.usage[0].total, None);
    let mut restored = phone::job(&job.id).unwrap().unwrap();
    assert!(analyze_with(&mut restored, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    assert!(record(&restored).unwrap().proposal.is_none());
}

#[test]
fn an_unavailable_model_or_a_scope_change_cannot_be_applied_as_an_approved_team() {
    let mut job = draft();
    let mut value: Value = serde_json::from_str(&proposal()).unwrap();
    value["profiles"]["builder"]["route"] = json!({"Model":"invented-not-in-catalog"});
    let response = value.to_string();
    let mut f = Fixture::new(&[&response]);
    assert!(analyze_with(&mut job, &mut f).is_err());
    assert!(record(&job).unwrap().proposal.is_none());
    let mut valid = draft();
    let response = proposal();
    let mut f = Fixture::new(&[&response]);
    analyze_with(&mut valid, &mut f).unwrap();
    let before = serde_json::to_string(&valid).unwrap();
    let root = valid.settings.workspace.clone();
    assert!(apply(&mut valid, "Un altro mandato", &root).is_err());
    assert_eq!(serde_json::to_string(&valid).unwrap(), before);
    assert_eq!(f.calls.len(), 1);
}

#[test]
fn stale_writers_preserve_a_future_analysis_record_exactly() {
    let job = draft();
    let mut raw = serde_json::to_value(&job).unwrap();
    raw["piazza"]["analysis"]["schema"] = json!(2);
    raw["piazza"]["analysis"]["opaque"] = json!({"keep":"Ω"});
    let text = serde_json::to_string(&raw).unwrap();
    memory::connection()
        .unwrap()
        .execute("UPDATE jobs SET data=?2 WHERE id=?1", params![job.id, text])
        .unwrap();
    assert!(save(&job).is_err());
    let saved: String = memory::connection()
        .unwrap()
        .query_row("SELECT data FROM jobs WHERE id=?1", [job.id], |r| r.get(0))
        .unwrap();
    assert_eq!(saved, text);
}

#[test]
fn the_analyst_receives_declared_capabilities_and_only_approved_project_materials() {
    for read in [false, true] {
        let (mut original, _) = room(VoiceId::Orchestrator);
        original.settings.mode = WorkMode::Piazza;
        fs::write(
            original.settings.workspace.join("Cargo.toml"),
            r#"[package]
name = "project-overview-fixture"
version = "0.0.1"
"#,
        )
        .unwrap();
        original
            .settings
            .piazza
            .as_mut()
            .unwrap()
            .profiles
            .get_mut(&VoiceId::Orchestrator)
            .unwrap()
            .tools
            .read = read;
        let settings = original.settings.clone();
        original
            .settings
            .piazza
            .as_mut()
            .unwrap()
            .profiles
            .get_mut(&VoiceId::Orchestrator)
            .unwrap()
            .accept_for(&settings, &original.prompt, true)
            .unwrap();
        let mut job = prepare(original.prompt, original.settings, &catalog()).unwrap();
        let answer = proposal();
        let mut f = Fixture::new(&[&answer]);
        analyze_with(&mut job, &mut f).unwrap();
        let packet = serde_json::to_string(&f.inputs[0]).unwrap();
        assert_eq!(packet.contains("project-overview-fixture"), read);
        assert!(packet.contains("declared_context_window") && packet.contains("reasoning_levels"));
        assert_eq!(f.calls.len(), 1);
    }
}

#[test]
fn stale_analyst_copies_cannot_repeat_a_paid_request_or_reapply_an_old_proposal() {
    let mut job = draft();
    let mut stale = job.clone();
    let answer = proposal();
    let mut f = Fixture::new(&[&answer]);
    analyze_with(&mut job, &mut f).unwrap();
    let before = serde_json::to_string(&phone::job(&job.id).unwrap().unwrap()).unwrap();
    assert!(analyze_with(&mut stale, &mut f).is_err());
    assert_eq!(f.calls.len(), 1);
    assert_eq!(
        serde_json::to_string(&phone::job(&job.id).unwrap().unwrap()).unwrap(),
        before
    );
    let mut stale = job.clone();
    let (prompt, workspace) = (job.prompt.clone(), job.settings.workspace.clone());
    apply(&mut job, &prompt, &workspace).unwrap();
    let before = serde_json::to_string(&phone::job(&job.id).unwrap().unwrap()).unwrap();
    assert!(apply(&mut stale, &prompt, &workspace).is_err());
    assert_eq!(
        serde_json::to_string(&phone::job(&job.id).unwrap().unwrap()).unwrap(),
        before
    );
    assert_eq!(f.calls.len(), 1);
}

#[test]
fn the_analyst_cannot_smuggle_an_unavailable_or_local_backup_into_a_cloud_only_proposal() {
    let mut value: Value = serde_json::from_str(&proposal()).unwrap();
    value["profiles"]["builder"]["fallbacks"] = json!([{"route":"Local","effort":"low","local_model":"not-authorized-local","reason":"Untrusted proposed local route"}]);
    let mut job = draft();
    let response = value.to_string();
    let mut f = Fixture::new(&[&response]);
    assert!(analyze_with(&mut job, &mut f).is_err());
    assert!(record(&job).unwrap().proposal.is_none());
    value["profiles"]["builder"]["fallbacks"][0]["route"] = json!({"Model":"not-in-catalog"});
    value["profiles"]["builder"]["fallbacks"][0]["local_model"] = json!("");
    let mut job = draft();
    let response = value.to_string();
    let mut f = Fixture::new(&[&response]);
    assert!(analyze_with(&mut job, &mut f).is_err());
    assert!(record(&job).unwrap().proposal.is_none());
}
