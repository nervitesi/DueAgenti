//! Deterministic attention routing. A mention grants no tool or model permission.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Human,
    Risk,
    Evidence,
    #[default]
    Discussion,
}

#[derive(Clone, Debug, Serialize)]
pub struct Seat {
    pub voice_id: VoiceId,
    pub thread_id: String,
    pub priority: Priority,
    pub created_seq: u64,
    pub messages: Vec<String>,
}
impl<'de> Deserialize<'de> for Seat {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Legacy(VoiceId),
            Current {
                voice_id: VoiceId,
                #[serde(default)]
                thread_id: String,
                #[serde(default)]
                priority: Priority,
                #[serde(default)]
                created_seq: u64,
                #[serde(default)]
                messages: Vec<String>,
            },
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Legacy(voice_id) => Self {
                voice_id,
                thread_id: String::new(),
                priority: Priority::Discussion,
                created_seq: 0,
                messages: vec![],
            },
            Wire::Current {
                voice_id,
                thread_id,
                priority,
                created_seq,
                messages,
            } => Self {
                voice_id,
                thread_id,
                priority,
                created_seq,
                messages,
            },
        })
    }
}
pub(super) struct Cause<'a> {
    pub id: Option<&'a str>,
    pub seq: u64,
    pub priority: Priority,
}

pub(super) fn active(job: &Job, id: VoiceId) -> bool {
    job.settings
        .piazza
        .as_ref()
        .and_then(|c| c.profiles.get(&id))
        .is_some_and(|p| p.enabled)
}
pub(super) fn preferred(job: &Job) -> Option<VoiceId> {
    if active(job, VoiceId::Orchestrator) {
        Some(VoiceId::Orchestrator)
    } else {
        job.settings
            .piazza
            .as_ref()?
            .profiles
            .values()
            .filter(|p| p.enabled)
            .max_by_key(|p| p.priority)
            .map(|p| p.id)
    }
}
pub(super) fn attend(job: &mut Job, id: VoiceId, thread: &str, cause: Cause<'_>) {
    if !active(job, id) {
        if let Some(state) = job.piazza.as_mut() {
            state.changes.push(format!(
                "{} non attivo: messaggio registrato senza chiamata",
                id.label()
            ));
        }
        return;
    }
    let Some(state) = job.piazza.as_mut() else {
        return;
    };
    if state.threads.get(thread).is_none_or(|t| t.closed) {
        return;
    }
    if let Some(old) = state
        .attention
        .iter_mut()
        .find(|s| s.voice_id == id && s.thread_id == thread)
    {
        old.priority = old.priority.min(cause.priority);
        old.created_seq = old.created_seq.min(cause.seq);
        if let Some(message) = cause.id
            && !old.messages.iter().any(|m| m == message)
        {
            old.messages.push(message.into());
        }
    } else {
        state.attention.push_back(Seat {
            voice_id: id,
            thread_id: thread.into(),
            priority: cause.priority,
            created_seq: cause.seq,
            messages: cause.id.map(|id| vec![id.into()]).unwrap_or_default(),
        });
    }
}
/// Human input first, then validity/evidence, FIFO within each priority. Profile priority breaks ties.
pub(super) fn next(job: &mut Job) -> Option<Seat> {
    next_except(job, &std::collections::BTreeSet::new())
}
pub(super) fn next_except(
    job: &mut Job,
    blocked: &std::collections::BTreeSet<VoiceId>,
) -> Option<Seat> {
    let state = job.piazza.as_ref()?;
    let human = state
        .attention
        .iter()
        .any(|s| !blocked.contains(&s.voice_id) && s.priority == Priority::Human);
    // Every fourth completed nonhuman contribution gives the oldest eligible pending voice a slot.
    // Human directives always remain first; no call is created for an empty queue.
    let fair = !human && state.nonhuman_turns % 4 == 3;
    let position = state
        .attention
        .iter()
        .enumerate()
        .filter(|(_, seat)| !blocked.contains(&seat.voice_id))
        .min_by_key(|(_, seat)| {
            let preference = job
                .settings
                .piazza
                .as_ref()
                .and_then(|c| c.profiles.get(&seat.voice_id))
                .map_or(0, |p| p.priority);
            (
                if fair {
                    Priority::Discussion
                } else {
                    seat.priority
                },
                seat.created_seq,
                std::cmp::Reverse(preference),
                seat.voice_id,
            )
        })
        .map(|(index, _)| index)?;
    let state = job.piazza.as_mut()?;
    let mut seat = state.attention.remove(position)?;
    if seat.thread_id.is_empty() {
        seat.thread_id.clone_from(&state.current_thread);
    }
    Some(seat)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn simultaneous_questions_keep_distinct_threads_and_human_priority_is_stable() {
        let (mut job, _) = super::super::transport_tests::room(VoiceId::Builder);
        job.piazza.as_mut().unwrap().threads.insert(
            "t2".into(),
            protocol::Thread {
                id: "t2".into(),
                title: "Altro".into(),
                opened_revision: 1,
                closed: false,
            },
        );
        attend(
            &mut job,
            VoiceId::Builder,
            "t1",
            Cause {
                id: Some("m1"),
                seq: 1,
                priority: Priority::Discussion,
            },
        );
        attend(
            &mut job,
            VoiceId::Builder,
            "t2",
            Cause {
                id: Some("m2"),
                seq: 2,
                priority: Priority::Human,
            },
        );
        attend(
            &mut job,
            VoiceId::Builder,
            "t1",
            Cause {
                id: Some("m3"),
                seq: 3,
                priority: Priority::Discussion,
            },
        );
        assert_eq!(job.piazza.as_ref().unwrap().attention.len(), 2);
        let first = next(&mut job).unwrap();
        assert_eq!(first.thread_id, "t2");
        let second = next(&mut job).unwrap();
        assert_eq!(second.thread_id, "t1");
        assert_eq!(second.messages, ["m1", "m3"]);
        assert!(next(&mut job).is_none());
    }
    #[test]
    fn legacy_queue_entries_upgrade_without_losing_their_voice() {
        let seat: Seat = serde_json::from_str("\"critic\"").unwrap();
        assert_eq!(seat.voice_id, VoiceId::Critic);
        assert!(seat.thread_id.is_empty());
        let stored = serde_json::to_string(&seat).unwrap();
        assert_eq!(
            serde_json::from_str::<Seat>(&stored).unwrap().voice_id,
            VoiceId::Critic
        );
    }
    #[test]
    fn an_old_minority_turn_gets_a_slot_after_three_other_nonhuman_contributions() {
        let (mut job, _) = super::super::transport_tests::room(VoiceId::Builder);
        let mut critic = voices::Profile::new(VoiceId::Critic, "gpt-6.2-sol");
        critic.enabled = true;
        job.settings
            .piazza
            .as_mut()
            .unwrap()
            .profiles
            .insert(VoiceId::Critic, critic);
        attend(
            &mut job,
            VoiceId::Builder,
            "t1",
            Cause {
                id: None,
                seq: 1,
                priority: Priority::Discussion,
            },
        );
        for completed in 0..4 {
            attend(
                &mut job,
                VoiceId::Critic,
                "t1",
                Cause {
                    id: None,
                    seq: completed + 2,
                    priority: Priority::Risk,
                },
            );
            let seat = next(&mut job).unwrap();
            assert_eq!(
                seat.voice_id,
                if completed < 3 {
                    VoiceId::Critic
                } else {
                    VoiceId::Builder
                }
            );
            // A completed contribution advances the persisted clock; queue selection itself does not.
            assert_eq!(job.piazza.as_ref().unwrap().nonhuman_turns, completed);
            job.piazza.as_mut().unwrap().nonhuman_turns += 1;
        }
        let encoded = serde_json::to_string(job.piazza.as_ref().unwrap()).unwrap();
        let restored: protocol::State = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored.nonhuman_turns, 4);
    }
    #[test]
    fn human_priority_and_unavailable_turns_do_not_consume_or_bypass_the_fairness_clock() {
        let (mut job, _) = super::super::transport_tests::room(VoiceId::Builder);
        let mut critic = voices::Profile::new(VoiceId::Critic, "gpt-6.2-sol");
        critic.enabled = true;
        job.settings
            .piazza
            .as_mut()
            .unwrap()
            .profiles
            .insert(VoiceId::Critic, critic);
        job.piazza.as_mut().unwrap().nonhuman_turns = 3;
        attend(
            &mut job,
            VoiceId::Builder,
            "t1",
            Cause {
                id: None,
                seq: 1,
                priority: Priority::Discussion,
            },
        );
        attend(
            &mut job,
            VoiceId::Critic,
            "t1",
            Cause {
                id: None,
                seq: 100,
                priority: Priority::Human,
            },
        );
        let excluded = [VoiceId::Builder].into_iter().collect();
        let human = next_except(&mut job, &excluded).unwrap();
        assert_eq!(human.voice_id, VoiceId::Critic);
        assert_eq!(human.priority, Priority::Human);
        assert_eq!(job.piazza.as_ref().unwrap().nonhuman_turns, 3);
        assert!(next_except(&mut job, &excluded).is_none());
        assert_eq!(job.piazza.as_ref().unwrap().attention.len(), 1);
        assert_eq!(next(&mut job).unwrap().voice_id, VoiceId::Builder);
    }
}
