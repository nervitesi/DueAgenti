use super::*;

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Visual {
    #[default]
    None,
    Vector,
    Raster,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Assignment {
    #[serde(default)]
    deliverables: Vec<String>,
    #[serde(default)]
    commands: Vec<RequiredCommand>,
    research: bool,
    visual: Visual,
    critique: bool,
    milestones: Vec<Milestone>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RequiredCommand {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Coordination {
    pub assignment: Option<Assignment>,
    pub research: research::Progress,
}

pub(super) fn prepare(
    job: &mut Job,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    android: bool,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    let Some(coordination) = &job.coordination else {
        return Ok(());
    };
    if coordination.assignment.is_none() {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        job.status = "Coordinatore · assegna i compiti".into();
        event(job, notify, "Orchestratore · assegna i compiti")?;
        let lower = job.prompt.to_lowercase();
        let web_requested = job.prompt == RESEARCH
            || [
                "cerca online",
                "cerca su internet",
                "cerca in internet",
                "ricerca scientifica",
                "search the web",
                "browse the web",
            ]
            .iter()
            .any(|term| lower.contains(term));
        let planning = if android {
            "Use an empty milestones array. The Android builder creates its own execution plan."
        } else {
            "Create the sequential milestones the work needs, as few as possible: the local model executes each one without a limit of attempts and a GPT agent verifies it. Keep implementation, build, tests and delivery of the same artifact together. Each milestone has explicit, observable acceptance criteria. Do not create milestones for the specialist preflight phases."
        };
        let system = prompts::fill(prompts::COORDINATOR, &[("planning", &planning)]);
        let mut assignment = None;
        for attempt in 0..3 {
            ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
            let correction = if attempt == 0 {
                ""
            } else {
                "\nThe previous reply was invalid. Return exactly one JSON object and include every required key."
            };
            let answer = roles::reply(
                job,
                Role::Orchestrator,
                client,
                context,
                &[
                    json!({"role":"system","content":format!("{system}{correction}")}),
                    json!({"role":"user","content":job.prompt}),
                ],
            )?;
            if let Ok(value) = parse::<Assignment>(&answer)
                && (android
                    || !value.milestones.is_empty()
                        && value.milestones.iter().all(|p| {
                            !p.goal.trim().is_empty()
                                && !p.criteria.is_empty()
                                && p.criteria
                                    .iter()
                                    .all(|criterion| !criterion.trim().is_empty())
                        }))
            {
                assignment = Some(value);
                break;
            }
            save(job)?;
            event(job, notify, "Coordinatore · formato non valido, riprova")?;
        }
        let mut assignment = assignment.context("Piano inutilizzabile dopo tre tentativi")?;
        assignment.research |= web_requested;
        job.coordination.as_mut().unwrap().assignment = Some(assignment);
        save(job)?;
    }
    let assignment = job
        .coordination
        .as_ref()
        .unwrap()
        .assignment
        .as_ref()
        .unwrap();
    ensure!(
        !assignment.research || job.settings.allow_web,
        "Abilita la ricerca web GPT e premi Riprendi"
    );
    job.settings.gpt_art = assignment.visual == Visual::Raster;
    job.settings.gpt_vectors = assignment.visual == Visual::Vector;
    job.settings.quality_gpt &= assignment.critique || assignment.visual != Visual::None;
    job.settings.plan_gpt = false;
    Ok(())
}

pub(super) fn milestones(job: &Job) -> Option<Vec<Milestone>> {
    if job.settings.mode == WorkMode::Piazza && !job.plan.is_empty() {
        return Some(job.plan.clone());
    }
    let plan = &job.coordination.as_ref()?.assignment.as_ref()?.milestones;
    (!plan.is_empty()).then(|| plan.clone())
}

pub(super) fn assigned_research(job: &Job) -> bool {
    job.coordination
        .as_ref()
        .and_then(|c| c.assignment.as_ref())
        .is_some_and(|a| a.research)
}

impl Job {
    pub fn uses_team(&self) -> bool {
        self.coordination.is_some()
    }

    pub fn team(&self) -> Vec<(&'static str, String)> {
        Role::ALL
            .iter()
            .map(|&role| {
                let location = if self.settings.route(role) == Route::Local {
                    "Mac"
                } else {
                    "ChatGPT"
                };
                (
                    role.label(),
                    format!("{location} · {}", self.settings.model_for(role)),
                )
            })
            .collect()
    }
}

pub(super) fn candidates(job: &Job) -> Vec<String> {
    let declared = job
        .coordination
        .as_ref()
        .and_then(|c| c.assignment.as_ref())
        .map(|a| a.deliverables.clone())
        .unwrap_or_default();
    if !declared.is_empty() {
        return declared;
    }
    if !job.artifacts.is_empty() {
        return job.artifacts.clone();
    }
    if assigned_research(job) {
        return job
            .edits
            .keys()
            .filter(|p| p.ends_with(".md") || p.ends_with(".txt"))
            .cloned()
            .collect();
    }
    vec![]
}
pub(super) fn required_commands(job: &Job) -> &[RequiredCommand] {
    job.coordination
        .as_ref()
        .and_then(|c| c.assignment.as_ref())
        .map_or(&[], |a| a.commands.as_slice())
}
