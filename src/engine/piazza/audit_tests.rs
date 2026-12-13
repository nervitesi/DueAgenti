//! Every Piazza contribution uses its configured voice, independent of the legacy Executor.
use super::*;
use transport_tests::{Fixture, room};
use voices::VoiceId;

#[test]
fn all_nine_voices_use_their_approved_cloud_route_in_the_real_coordinator() {
    for (index, id) in VoiceId::ALL.into_iter().enumerate() {
        let (mut job, _) = room(id);
        job.settings.mode = WorkMode::Piazza;
        assert!(!job.settings.needs_local());
        let snapshot = job.settings.clone();
        let discussion = job.settings.piazza.as_ref().unwrap().discussion();
        let profile = job
            .settings
            .piazza
            .as_mut()
            .unwrap()
            .profiles
            .get_mut(&id)
            .unwrap();
        let model = format!("fixture-gpt-{}", id.key());
        profile.route = Route::Model(model.clone());
        profile.effort = if index % 2 == 0 {
            crate::reasoning::Effort::Low
        } else {
            crate::reasoning::Effort::High
        };
        profile
            .accept_for(&snapshot, &job.prompt, discussion)
            .unwrap();
        let effort = profile.effort.api().to_string();
        let (kind, text) = match id {
            VoiceId::Orchestrator => ("decision", "Decisione proposta da verificare"),
            VoiceId::Inventor => ("proposal", "Nuova ipotesi e prova falsificante"),
            VoiceId::Researcher => ("question", "Quale fonte primaria manca?"),
            VoiceId::Architect => ("comment", "Bozza di architettura"),
            VoiceId::Builder => ("correction", "Correzione proposta, non applicata"),
            VoiceId::Critic => ("objection", "Critica costruttiva con alternativa"),
            VoiceId::Verifier => ("comment", "Revisione: mancano prove decisive"),
            VoiceId::Librarian => ("comment", "Lezione candidata, non certificata"),
            VoiceId::Optimizer => ("comment", "Ottimizzazione candidata da misurare"),
        };
        let response = json!({"kind":kind,"text":text,"proposal":if id==VoiceId::Inventor{Some("Ipotesi esplicita")}else{None},"would_change_my_mind":"Un controesempio riproducibile"}).to_string();
        let mut fixture = Fixture::new(&[&response]);
        let _lease = recovery::Lease::acquire(&job.id).unwrap();
        runtime::run_with(&mut job, &AtomicBool::new(false), &|_, _| {}, &mut fixture).unwrap();
        assert_eq!(fixture.calls.len(), 1, "{}", id.key());
        assert_eq!(fixture.calls[0].0, model);
        assert_eq!(fixture.calls[0].1, effort);
        assert!(fixture.calls[0].2.contains(id.key()));
        assert!(!fixture.calls[0].2.contains("three local voices"));
        assert_eq!(job.usage[0].voice_id, Some(id));
        assert_eq!(job.usage[0].agent, id.agent());
        assert_eq!(job.usage[0].role, id.role().label());
        assert_eq!(job.usage[0].model, model);
        assert_eq!(job.usage[0].effort, effort);
        assert_eq!(job.usage[0].total, Some(48));
        assert!(events::page(&job.id,0,50).unwrap().iter().any(|e|matches!(&e.author,events::Author::Voice{id:seen,requested_model,..} if *seen==id && requested_model==&model) && e.contribution.text==text));
        assert!(job.piazza.as_ref().unwrap().waiting);
        let mut recovered = phone::job(&job.id).unwrap().unwrap();
        runtime::run_with(
            &mut recovered,
            &AtomicBool::new(false),
            &|_, _| {},
            &mut fixture,
        )
        .unwrap();
        assert_eq!(fixture.calls.len(), 1);
        assert_eq!(recovered.usage.len(), 1);
    }
}
