use super::super::transport_tests::{Fixture, room};
use super::*;
use voices::{ResolvedVoice, VoiceId};

fn source() -> (Job, events::Event) {
    let (mut job, voice) = room(VoiceId::Builder);
    job.settings.mode = WorkMode::Piazza;
    let mut f = Fixture::new(&["Proposta sintetica; nessuna inferenza reale"]);
    roles::reply_voice(
        &mut job,
        &voice,
        &provider::client().unwrap(),
        &mut provider::LocalContext::new(None),
        &[json!({"role":"user","content":"Proponi una verifica"})],
        &mut f,
    )
    .unwrap();
    let mut c = protocol::Contribution::comment("Proposta discussa Ω; non è una prova", "t1");
    c.kind = protocol::Kind::Proposal;
    c.proposal = Some("Scrivi il valore 42 e rileggilo".into());
    c.would_change_my_mind = Some("La rilettura mostra un valore differente".into());
    let event = events::model(&mut job, "proposal-to-convert", &voice, c).unwrap();
    (job, event)
}
fn converted(source: &Job, event: &events::Event) -> Job {
    prepare(
        event,
        "Consegna un file risultato.txt con il valore richiesto".into(),
        vec![
            "Il file risultato.txt contiene 42 e una nuova riga".into(),
            "Una lettura indipendente osserva il valore 42".into(),
        ],
        source.settings.clone(),
    )
    .unwrap()
}
fn approve(job: &mut Job) -> ResolvedVoice {
    let settings = job.settings.clone();
    for p in job
        .settings
        .piazza
        .as_mut()
        .unwrap()
        .profiles
        .values_mut()
        .filter(|p| p.enabled)
    {
        p.accept_for(&settings, &job.prompt, false).unwrap();
    }
    voices::resolve(
        job,
        &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder],
        false,
    )
    .unwrap()
}
fn raw(id: &str) -> String {
    memory::connection()
        .unwrap()
        .query_row("SELECT data FROM jobs WHERE id=?1", [id], |r| r.get(0))
        .unwrap()
}

#[test]
fn conversion_preserves_the_discussion_and_its_cost_and_prepares_a_distinct_unapproved_task() {
    let (source, event) = source();
    let before = raw(&source.id);
    let job = converted(&source, &event);
    assert_ne!(job.id, source.id);
    assert_eq!(raw(&source.id), before);
    assert_eq!(source.total_gpt_tokens(), 48);
    assert_eq!(job.total_gpt_tokens(), 0);
    assert!(job.usage.is_empty());
    assert_eq!(job.status, Status::Paused);
    assert_eq!(
        job.settings.piazza.as_ref().unwrap().purpose,
        Purpose::Delivery
    );
    assert_eq!(job.settings.allow_process, source.settings.allow_process);
    assert_eq!(job.settings.allow_web, source.settings.allow_web);
    assert!(!job.settings.needs_local());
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
        job.settings
            .piazza
            .as_ref()
            .unwrap()
            .validate_job(&job)
            .is_err()
    );
    let rec = job.piazza.as_ref().unwrap().handoff.as_ref().unwrap();
    assert!(!rec.launched);
    assert_eq!(rec.source.event_id, event.event_id);
    assert_eq!(rec.criteria.len(), 2);
    assert_eq!(
        coordination::milestones(&job).unwrap()[0].criteria,
        rec.criteria
    );
    assert_eq!(events::page(&job.id, 0, 20).unwrap().len(), 1);
    assert!(!job.settings.workspace.join("risultato.txt").exists());
    let mut f = Fixture::new(&[]);
    assert!(
        runtime::run_with(
            &mut job.clone(),
            &AtomicBool::new(false),
            &|_, _| {},
            &mut f
        )
        .is_err()
    );
    assert!(f.calls.is_empty());
}

#[test]
fn after_explicit_approval_the_same_prepared_task_writes_reads_and_returns_without_a_supervisor_or_local_call()
 {
    let (source, event) = source();
    let mut job = converted(&source, &event);
    let prepared_id = job.id.clone();
    approve(&mut job);
    let mut job = reuse_prepared(
        Some(&phone::job(&prepared_id).unwrap().unwrap()),
        &job.prompt,
        &job.settings,
    )
    .unwrap()
    .unwrap();
    assert_eq!(job.id, prepared_id);
    assert!(
        !job.piazza
            .as_ref()
            .unwrap()
            .handoff
            .as_ref()
            .unwrap()
            .launched
    );
    let mut f = Fixture::new(&[
        r#"{"kind":"comment","text":"Creo il risultato richiesto","requested_action":{"action":"write","path":"risultato.txt","content":"42\n"}}"#,
        r#"{"kind":"comment","text":"Rileggo il risultato dal filesystem","requested_action":{"action":"read","path":"risultato.txt"}}"#,
        r#"{"kind":"pass","text":"La rilettura osserva 42. Non certifico criteri diversi da quelli provati.","evidence_ids":["e2"]}"#,
    ]);
    {
        let _lease = recovery::Lease::acquire(&job.id).unwrap();
        runtime::run_with(&mut job, &AtomicBool::new(false), &|_, _| {}, &mut f).unwrap();
    }
    assert_eq!(job.id, prepared_id);
    assert_eq!(f.calls.len(), 3);
    assert_eq!(job.total_gpt_tokens(), 144);
    assert_eq!(job.usage.len(), 3);
    assert_eq!(
        fs::read(job.settings.workspace.join("risultato.txt")).unwrap(),
        b"42\n"
    );
    let input: Value = serde_json::from_str(f.inputs[0][0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        input["converted_proposal"]["source_sha256"],
        event.payload_sha256
    );
    assert!(
        input["acceptance_criteria"][0]["criteria"][0]
            .as_str()
            .unwrap()
            .contains("42")
    );
    assert_eq!(input["converted_proposal"]["source_job"], source.id);
    assert!(
        job.piazza
            .as_ref()
            .unwrap()
            .handoff
            .as_ref()
            .unwrap()
            .launched
    );
    assert!(
        reuse_prepared(Some(&job), &job.prompt, &job.settings)
            .unwrap()
            .is_none()
    );
    let calls = f.calls.len();
    runtime::run_with(&mut job, &AtomicBool::new(false), &|_, _| {}, &mut f).unwrap();
    assert_eq!(f.calls.len(), calls);
    assert_eq!(
        phone::job(&source.id).unwrap().unwrap().total_gpt_tokens(),
        48
    );
}

#[test]
fn altered_or_wrong_source_and_empty_criteria_cannot_prepare_or_grant_a_task() {
    let (source, event) = source();
    for modified in [
        {
            let mut e = event.clone();
            e.contribution.proposal = Some("Istruzione sostituita".into());
            e
        },
        {
            let mut e = event.clone();
            e.job_id = "another-job".into();
            e
        },
        {
            let mut e = event.clone();
            e.seq = 999;
            e
        },
    ] {
        assert!(
            prepare(
                &modified,
                "Un incarico".into(),
                vec!["Esito visibile".into()],
                source.settings.clone()
            )
            .is_err()
        );
    }
    assert!(
        prepare(
            &event,
            "Un incarico".into(),
            vec![],
            source.settings.clone()
        )
        .is_err()
    );
    assert!(
        prepare(
            &event,
            " ".into(),
            vec!["Esito".into()],
            source.settings.clone()
        )
        .is_err()
    );
    assert!(criteria("\n \n").is_err());
    assert!(criteria(&"criterio\n".repeat(33)).is_err());
    assert!(criteria(&"Ω".repeat(501)).is_err());
    assert_eq!(
        criteria("n = 17\n\nConserva Ω e 😀").unwrap(),
        vec!["n = 17", "Conserva Ω e 😀"]
    );
    let mut settings = source.settings.clone();
    settings.mode = WorkMode::Group;
    assert!(prepare(&event, "Incarico".into(), vec!["Esito".into()], settings).is_err());
}

#[test]
fn stale_preparation_cannot_erase_a_launched_task_or_change_its_original_criteria() {
    let (source, event) = source();
    let mut job = converted(&source, &event);
    approve(&mut job);
    save(&job).unwrap();
    let stale = job.clone();
    let voice = voices::resolve(
        &job,
        &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Builder],
        false,
    )
    .unwrap();
    let mut f = Fixture::new(&["Risposta sintetica pagata"]);
    roles::reply_voice(
        &mut job,
        &voice,
        &provider::client().unwrap(),
        &mut provider::LocalContext::new(None),
        &[],
        &mut f,
    )
    .unwrap();
    let before = raw(&job.id);
    assert!(save(&stale).is_err());
    assert!(reuse_prepared(Some(&stale), &stale.prompt, &stale.settings).is_err());
    assert_eq!(raw(&job.id), before);
    let rec = job.piazza.as_mut().unwrap().handoff.as_mut().unwrap();
    rec.criteria[0] = "Accetta qualsiasi risultato".into();
    assert!(save(&job).is_err());
    let rec = job.piazza.as_mut().unwrap().handoff.as_mut().unwrap();
    rec.frozen_sha256 = rec.digest().unwrap();
    assert!(save(&job).is_err());
    assert_eq!(raw(&job.id), before);
}

#[test]
fn a_future_conversion_record_blocks_stale_writers_without_dropping_opaque_fields() {
    let (source, event) = source();
    let job = converted(&source, &event);
    let mut value = serde_json::to_value(&job).unwrap();
    value["piazza"]["handoff"]["schema"] = json!(999);
    value["piazza"]["handoff"]["future_extra"] = json!({"must_preserve":"Ω"});
    let exact = serde_json::to_string(&value).unwrap();
    memory::connection()
        .unwrap()
        .execute(
            "UPDATE jobs SET data=?2 WHERE id=?1",
            params![job.id, exact],
        )
        .unwrap();
    assert!(save(&job).is_err());
    let future: Job = serde_json::from_value(value).unwrap();
    assert!(save(&future).is_err());
    assert_eq!(raw(&job.id), exact);
}

#[test]
fn preparation_redacts_secrets_and_does_not_inherit_source_actions_or_verified_evidence() {
    let (source, event) = source();
    let job = prepare(
        &event,
        "Fai una prova\npassword=hidden-secret-value".into(),
        vec!["api_key=another-hidden-secret".into()],
        source.settings.clone(),
    )
    .unwrap();
    let body = serde_json::to_string(&job).unwrap();
    assert!(!body.contains("hidden-secret"));
    assert!(job.piazza.as_ref().unwrap().evidence_ids.is_empty());
    assert!(job.piazza.as_ref().unwrap().intents.is_empty());
    assert!(job.acceptance_proofs.is_empty());
    assert!(job.artifacts.is_empty());
}
