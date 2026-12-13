//! Piazza approvals authorize their own project scope; classic team approvals remain separate.
use super::*;
use crate::reasoning::Effort;

pub(in crate::engine) fn check(job: &Job, voice: &voices::ResolvedVoice) -> Result<()> {
    let config = job
        .settings
        .piazza
        .as_ref()
        .context("Configurazione Piazza assente")?;
    config.validate_job(job)?;
    check_unknown(job)?;
    voice.check(job)?;
    let calls = job
        .usage
        .iter()
        .filter(|c| c.voice_id.is_some())
        .collect::<Vec<_>>();
    ensure!(
        calls.len() < config.max_cycles as usize,
        "Limite totale di richieste della Piazza raggiunto"
    );
    if !voice.local && Effort::parse(&voice.effort).is_some_and(Effort::deep) {
        let deep = calls
            .iter()
            .filter(|c| {
                c.provider == "ChatGPT" && Effort::parse(&c.effort).is_some_and(Effort::deep)
            })
            .count();
        ensure!(
            deep < config.max_deep_calls as usize,
            "Limite di ragionamenti profondi della Piazza raggiunto"
        );
    }
    Ok(())
}

pub(super) fn grant_limits(settings: &Settings) -> (u32, u32) {
    settings.piazza.as_ref().map_or_else(
        || {
            let c = Config::default();
            (c.max_cycles, c.max_deep_calls)
        },
        |c| (c.max_cycles, c.max_deep_calls),
    )
}

/// Conservative reservation, never displayed as measured/provider usage.
/// With a voice, count its unknown calls across providers; the global ceiling is GPT only.
pub(in crate::engine) fn unknown_tokens(job: &Job, voice: Option<voices::VoiceId>) -> Result<u64> {
    job.usage.iter().filter(|c|c.total.is_none()&&voice.map_or(c.provider=="ChatGPT",|id|c.voice_id==Some(id)))
        .try_fold(0u64,|sum,call|{
            let context=call.context.as_ref().context("Consumo ignoto senza limite di contesto salvato: nessun nuovo turno con budget finito")?;
            let bound=context.input_estimate.saturating_add(context.output_reserve) as u64;
            ensure!(bound>0,"Consumo ignoto senza stima prudenziale: serve un nuovo incarico o una riconciliazione verificabile");
            Ok(sum.saturating_add(bound))
        })
}
fn check_unknown(job: &Job) -> Result<()> {
    let acknowledged = job
        .piazza
        .as_ref()
        .map(|s| {
            s.intents
                .values()
                .filter(|i| i.status == runtime::IntentStatus::Abandoned)
                .filter_map(|i| i.usage_index)
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    ensure!(
        job.usage
            .iter()
            .enumerate()
            .all(|(index, c)| c.total.is_some() || acknowledged.contains(&index)),
        "Una richiesta ha esito incerto: riconcilia o archivia esplicitamente senza reinvio prima di altri turni"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::transport_tests::{Fixture, room};
    use super::*;
    use voices::VoiceId;
    #[test]
    fn a_piazza_voice_uses_its_own_scope_without_inheriting_another_classic_project() {
        let (mut job, voice) = room(VoiceId::Builder);
        job.settings.approved_policy = Some(team::ApprovedPolicy {
            scope: "other-project".into(),
            proposal: team::Proposal {
                complexity: "simple".into(),
                explanation: "Old team".into(),
                assignments: vec![],
                max_calls: 1,
                max_deep_calls: 0,
            },
        });
        let mut f = Fixture::new(&["Risposta nello scopo corrente"]);
        let answer = roles::reply_voice(
            &mut job,
            &voice,
            &provider::client().unwrap(),
            &mut provider::LocalContext::new(None),
            &[],
            &mut f,
        )
        .unwrap();
        assert_eq!(answer, "Risposta nello scopo corrente");
        assert_eq!(f.calls.len(), 1);
        // The original guard still applies to classic unscoped calls.
        assert!(
            metrics::begin_as(
                &mut job,
                "gpt-6.2-sol",
                false,
                "Esecutore",
                "low",
                "Esecutore",
                None
            )
            .is_err()
        );
    }
    #[test]
    fn a_global_budget_change_invalidates_the_dependent_voice_approval() {
        let (mut job, voice) = room(VoiceId::Critic);
        assert!(voice.check(&job).is_ok());
        job.settings.gpt_token_budget = 1000;
        assert!(voice.check(&job).is_err());
        job.settings.gpt_token_budget = 0;
        job.settings.piazza.as_mut().unwrap().max_deep_calls = 1;
        assert!(voice.check(&job).is_err());
    }
    #[test]
    fn a_deep_limit_stops_before_a_second_reservation_or_transport_call() {
        let (mut job, _) = room(VoiceId::Critic);
        job.settings.piazza.as_mut().unwrap().max_cycles = 2;
        job.settings.piazza.as_mut().unwrap().max_deep_calls = 1;
        let settings = job.settings.clone();
        job.settings
            .piazza
            .as_mut()
            .unwrap()
            .profiles
            .get_mut(&VoiceId::Critic)
            .unwrap()
            .accept_for(&settings, &job.prompt, true)
            .unwrap();
        let voice = voices::resolve(
            &job,
            &job.settings.piazza.as_ref().unwrap().profiles[&VoiceId::Critic],
            true,
        )
        .unwrap();
        let mut f = Fixture::new(&["Prima", "Seconda"]);
        roles::reply_voice(
            &mut job,
            &voice,
            &provider::client().unwrap(),
            &mut provider::LocalContext::new(None),
            &[],
            &mut f,
        )
        .unwrap();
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
        assert_eq!(job.usage.len(), 1);
        assert_eq!(f.calls.len(), 1);
        assert_eq!(job.total_gpt_tokens(), 48);
    }
    #[test]
    fn unscoped_piazza_requests_cannot_bypass_voice_permissions_and_limits() {
        let (mut job, _) = room(VoiceId::Builder);
        job.settings.mode = WorkMode::Piazza;
        assert!(
            metrics::begin_as(
                &mut job,
                "gpt-6.2-sol",
                false,
                "Esecutore",
                "low",
                "specialista",
                None
            )
            .is_err()
        );
        assert!(metrics::outside_begin(&mut job, "specialista", "other", "model").is_err());
        assert!(job.usage.is_empty());
    }
}

#[cfg(test)]
mod context_consent_tests {
    use super::*;
    #[test]
    fn a_changed_context_ceiling_invalidates_only_dependent_voice_approvals() {
        let (mut job, voice) = super::super::transport_tests::room(voices::VoiceId::Builder);
        job.settings
            .model_contexts
            .insert("unrelated-fixture-model".into(), 32768);
        assert!(voice.check(&job).is_ok());
        job.settings
            .model_contexts
            .insert(voice.model.clone(), 32768);
        assert!(voice.check(&job).is_err());
    }
}
