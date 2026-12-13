//! The diary of a job on Gitea: one issue for each job, with a comment at every step. DueAgenti
//! writes it from the ledgers and the checks it keeps, without asking a model for anything. A
//! server that does not answer never stops the job: what it missed goes out at the next step.

use super::*;

/// DueAgenti's messages about the diary in the chats.
const AGENT: &str = "DueAgenti · Gitea";
/// The most characters of one comment.
const ROOM: usize = 55_000;

/// What a job did on Gitea.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Record {
    /// The issue of the diary and its repository; 0 until it is open.
    pub issue: u64,
    pub repo: String,
    /// The steps not on Gitea yet, oldest first, and how many were queued in all.
    pending: Vec<Step>,
    steps: u64,
    /// The last attempt failed with the outcome unknown: the step may be there already.
    unsure: bool,
    /// The messages of the group chat already in the diary, counted from the first one.
    told: usize,
    /// What the agents wrote to Gitea themselves.
    pub writes: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Step {
    number: u64,
    title: String,
    text: String,
}

impl Record {
    /// The address of the diary, once it is open.
    pub fn url(&self, access: &Access) -> Option<String> {
        (self.issue > 0).then(|| issue_url(access, &self.repo, self.issue))
    }
}

/// Adds a step to the diary and sends what is waiting. Without a diary it does nothing.
pub(in crate::engine) fn note(
    job: &mut Job,
    notify: &impl Fn(&Job, &str),
    title: &str,
    text: &str,
) -> Result<()> {
    if !job.settings.gitea.keeps_diary() || text.trim().is_empty() {
        return Ok(());
    }
    let text = clip(&redact(text.trim()), ROOM);
    let number = job.gitea.steps;
    job.gitea.steps += 1;
    job.gitea.pending.push(Step {
        number,
        title: title.to_owned(),
        text,
    });
    save(job)?;
    if let Err(error) = flush(job, notify) {
        job.gitea.unsure = true;
        save(job)?;
        event(
            job,
            notify,
            &format!(
                "Gitea · diario non aggiornato, riprovo alla prossima tappa · {}",
                clip(&format!("{error:#}"), 300)
            ),
        )?;
    }
    Ok(())
}

/// A mark that the page does not show, to find a step again when its sending was cut halfway.
fn mark(job: &Job, number: u64) -> String {
    format!("<!-- dueagenti {} {number} -->", job.id)
}

fn flush(job: &mut Job, notify: &impl Fn(&Job, &str)) -> Result<()> {
    let access = job.settings.gitea.clone();
    let repo = if access.all {
        access.diary.clone()
    } else {
        // The diary goes only to a repository that the user opened.
        access
            .repos
            .iter()
            .find(|name| name.eq_ignore_ascii_case(&access.diary))
            .cloned()
            .with_context(|| format!("{} non è fra i repository scelti", access.diary))?
    };
    if job.gitea.repo != repo {
        job.gitea.repo = repo.clone();
        job.gitea.issue = 0;
    }
    while let Some(step) = job.gitea.pending.first().cloned() {
        let mark = mark(job, step.number);
        let body = format!(
            "## {}\n\n{}\n\n{mark}",
            step.title,
            quiet(&linked(&step.text, &access.base))
        );
        if job.gitea.issue == 0 {
            let before = if job.gitea.unsure {
                sent(&access, &format!("repos/{repo}/issues"), &mark)?
                    .and_then(|issue| issue["number"].as_u64())
            } else {
                None
            };
            let number = match before {
                Some(number) => number,
                None => post(
                    &access,
                    &format!("repos/{repo}/issues"),
                    &json!({"title":title(job),"body":body}),
                )?["number"]
                    .as_u64()
                    .context("Gitea non dice il numero della segnalazione")?,
            };
            job.gitea.issue = number;
            let url = issue_url(&access, &repo, number);
            chat::post(job, AGENT, &format!("Diario dei progressi aperto: {url}"))?;
            event(job, notify, &format!("Gitea · diario aperto · {url}"))?;
        } else {
            let path = format!("repos/{repo}/issues/{}/comments", job.gitea.issue);
            if !(job.gitea.unsure && sent(&access, &path, &mark)?.is_some()) {
                post(&access, &path, &json!({"body":body}))?;
            }
            chat::post(job, AGENT, &format!("Diario aggiornato · {}", step.title))?;
            event(
                job,
                notify,
                &format!("Gitea · diario aggiornato · {}", step.title),
            )?;
        }
        job.gitea.unsure = false;
        job.gitea.pending.remove(0);
        save(job)?;
    }
    Ok(())
}

/// The issue or the comment that carries this mark, among the latest.
fn sent(access: &Access, path: &str, mark: &str) -> Result<Option<Value>> {
    let found = get(
        access,
        path,
        &[("state", "all".into()), ("limit", "50".into())],
    )?;
    Ok(found
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| {
            item["body"]
                .as_str()
                .is_some_and(|body| body.contains(mark))
        })
        .cloned())
}

/// The title of the issue: the start of the request.
fn title(job: &Job) -> String {
    let first = job
        .prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("incarico");
    redact(&format!("DueAgenti · {}", checkpoints::short(first, 110)))
}

fn list(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("- {}\n", item.trim()))
        .collect()
}

/// The request and the team, at the start of a job.
pub(in crate::engine) fn begin(job: &mut Job, notify: &impl Fn(&Job, &str)) -> Result<()> {
    if job.gitea.steps > 0 {
        let text = format!("L'incarico riprende. Stato: {}.", job.progress());
        return note(job, notify, "Ripresa", &text);
    }
    let team = suite::team_lines(&job.settings)
        .iter()
        .map(|line| format!("- {line}\n"))
        .collect::<String>();
    let text = format!(
        "DueAgenti {} · modo {} · incarico `{}`\n\n### Richiesta\n\n{}\n\n### Squadra\n\n{team}\nQui sotto DueAgenti scrive da solo che cosa è successo a ogni tappa.",
        env!("CARGO_PKG_VERSION"),
        job.settings.mode.label(),
        job.id,
        clip(&job.prompt, 12_000)
    );
    note(job, notify, "Avvio", &text)
}

/// The ledger of the lead after a decision: what was judged, on which checks, and what follows.
pub(in crate::engine) fn decision(
    job: &mut Job,
    notify: &impl Fn(&Job, &str),
    judged: Option<(collaboration::Task, collaboration::Report)>,
) -> Result<()> {
    let Some(state) = job.collaboration.clone() else {
        return Ok(());
    };
    let mut text = String::new();
    if let Some((task, report)) = judged {
        text.push_str(&format!(
            "### Compito esaminato\n\n{}\n\n**Esito riferito:** {} · {}\n",
            task.goal.trim(),
            report.kind.label(),
            clip(report.text.trim(), 3_000)
        ));
        if !report.reruns.is_empty() {
            text.push_str("\n**Controlli rieseguiti da DueAgenti:**\n");
            for rerun in &report.reruns {
                text.push_str(&format!(
                    "- {} · `{}`\n",
                    if rerun.passed {
                        "superato"
                    } else {
                        "**fallito**"
                    },
                    rerun.check.replace('`', "'")
                ));
            }
        } else if !report.note.is_empty() {
            text.push_str(&format!("\nNessun controllo rieseguito: {}\n", report.note));
        }
    }
    if let Some(progress) = state.progress.last() {
        text.push_str(&format!(
            "\n### Decisione\n\n{}{}\n",
            progress.decision,
            if progress.reason.trim().is_empty() {
                String::new()
            } else {
                format!(" · {}", progress.reason.trim())
            }
        ));
    }
    let ledger = &state.ledger;
    for (heading, items) in [
        ("Fatti accertati", &ledger.facts),
        ("Ipotesi ancora da provare", &ledger.guesses),
        ("Piano", &ledger.plan),
    ] {
        if !items.is_empty() {
            text.push_str(&format!("\n### {heading}\n\n{}", list(items)));
        }
    }
    if let Some(task) = &state.task {
        text.push_str(&format!("\n### Prossimo passo\n\n{}\n", task.goal.trim()));
        if !task.criteria.is_empty() {
            text.push_str(&format!("\nÈ fatto quando:\n{}", list(&task.criteria)));
        }
    }
    let title = match state.tasks {
        0 | 1 if state.progress.is_empty() => "Piano e primo compito".to_owned(),
        tasks => format!("Passaggio di consegna · compito {tasks}"),
    };
    note(job, notify, &title, &text)
}

/// What the group said since the last step.
pub(in crate::engine) fn words(
    job: &mut Job,
    notify: &impl Fn(&Job, &str),
    title: &str,
) -> Result<()> {
    if !job.settings.gitea.keeps_diary() {
        return Ok(());
    }
    let posts = job
        .collaboration
        .as_ref()
        .map(|state| state.posts.clone())
        .unwrap_or_default();
    // A long chat drops its oldest messages: then the last ones of a step are told.
    let from = if job.gitea.told > posts.len() {
        posts.len().saturating_sub(4)
    } else {
        job.gitea.told
    };
    let text = posts[from..]
        .iter()
        .map(|post| format!("**{}**\n\n{}", post.from, post.text.trim()))
        .collect::<Vec<_>>()
        .join("\n\n---\n\n");
    job.gitea.told = posts.len();
    note(job, notify, title, &text)
}

/// The report of a long meeting as it stands.
pub(in crate::engine) fn draft(
    job: &mut Job,
    notify: &impl Fn(&Job, &str),
    round: u32,
) -> Result<()> {
    let (text, posts) = job
        .collaboration
        .as_ref()
        .map(|state| (state.meeting.draft.clone(), state.posts.len()))
        .unwrap_or_default();
    job.gitea.told = posts;
    note(
        job,
        notify,
        &format!("Relazione dopo il giro {round}"),
        &text,
    )
}

/// How the job ended, or why it stopped.
pub(in crate::engine) fn end(
    job: &mut Job,
    notify: &impl Fn(&Job, &str),
    error: Option<&str>,
) -> Result<()> {
    if !job.settings.gitea.keeps_diary() {
        return Ok(());
    }
    let mut text = format!("**Stato: {}**", job.status.label());
    if let Some(error) = error {
        text.push_str(&format!(" · {}", clip(error, 1_500)));
    }
    text.push('\n');
    if let Some(state) = &job.collaboration {
        if !state.outcome.trim().is_empty() && error.is_none() {
            text.push_str(&format!("\n### Conclusione\n\n{}\n", state.outcome.trim()));
        }
        for (heading, items) in [
            ("Fatti accertati", &state.ledger.facts),
            ("Ipotesi ancora da provare", &state.ledger.guesses),
            ("Passi previsti", &state.ledger.plan),
        ] {
            if !items.is_empty() {
                text.push_str(&format!("\n### {heading}\n\n{}", list(items)));
            }
        }
    }
    if !job.artifacts.is_empty() {
        text.push_str(&format!(
            "\n### File consegnati\n\n{}",
            list(&job.artifacts)
        ));
    }
    if !job.gitea.writes.is_empty() {
        text.push_str(&format!(
            "\n### Scritto su Gitea dagli agenti\n\n{}",
            list(&job.gitea.writes)
        ));
    }
    if !job.lesson.trim().is_empty() {
        text.push_str(&format!("\n### Lezione\n\n{}\n", job.lesson.trim()));
    }
    text.push_str(&format!(
        "\nToken GPT {} · token Mac {}\n",
        job.total_gpt_tokens(),
        job.local_tokens
    ));
    let title = if job.status == Status::Completed {
        "Fine"
    } else {
        "Fermo"
    };
    note(job, notify, title, &text)
}
