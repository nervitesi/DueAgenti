use super::*;

pub(super) const MODEL: &str = "gpt-6.2-sol";
const MAX_SOURCES: usize = 4;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Progress {
    sources: Vec<Source>,
    queried: BTreeSet<String>,
    opened: BTreeSet<String>,
    candidates: Vec<String>,
    brief: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct Source {
    url: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchPlan {
    queries: Vec<Query>,
    urls: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    text: String,
    scholarly: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    findings: Vec<Finding>,
    limitations: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Finding {
    source: usize,
    claim: String,
    passage: String,
}

fn progress(job: &Job) -> &Progress {
    &job.coordination.as_ref().unwrap().research
}

fn progress_mut(job: &mut Job) -> &mut Progress {
    &mut job.coordination.as_mut().unwrap().research
}

pub(super) fn brief(job: &Job) -> &str {
    job.coordination
        .as_ref()
        .map_or("", |state| &state.research.brief)
}

pub(super) fn run(
    job: &mut Job,
    root: &Path,
    stop: &AtomicBool,
    notify: &impl Fn(&Job, &str),
) -> Result<()> {
    if !coordination::assigned_research(job) || !brief(job).is_empty() {
        return Ok(());
    }
    ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
    let used = job
        .supervisor_calls
        .iter()
        .filter(|call| call.mode.starts_with("ricerca-"))
        .count();
    let needed = 2_u32.saturating_sub(used as u32)
        + u32::from(job.settings.gpt_art || job.settings.gpt_vectors)
        + u32::from(job.settings.quality_gpt);
    ensure!(
        job.gpt_turns.saturating_add(needed) <= job.settings.max_reviews,
        "Aumenta il limite dei turni GPT per completare i ruoli assegnati e premi Riprendi"
    );
    job.status = "Ricerca · GPT‑6.2 Sol Light".into();
    event(
        job,
        notify,
        "Ricercatore · scelta delle ricerche e delle fonti",
    )?;
    let plan = supervisor_turn(job, "ricerca-piano", "research-query-plan", "", notify)?;
    let plan: SearchPlan = parse(&plan.feedback).context("Piano ricerca GPT non leggibile")?;
    ensure!(
        plan.queries.len() <= 2
            && plan.urls.len() <= MAX_SOURCES
            && !(plan.queries.is_empty() && plan.urls.is_empty()),
        "Il piano di ricerca deve proporre al massimo due query e quattro fonti dirette"
    );
    let mut urls = plan.urls;
    for query in plan.queries {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        if progress(job).queried.contains(&query.text) {
            continue;
        }
        let action = if query.scholarly {
            Action::Search {
                query: query.text.clone(),
            }
        } else {
            Action::WebSearch {
                query: query.text.clone(),
            }
        };
        match execute(job, root, action, stop) {
            Ok(result) => {
                let results: Vec<Value> = serde_json::from_str(&result)?;
                for url in results.iter().filter_map(|row| row["url"].as_str()).take(3) {
                    urls.push(url.to_owned());
                }
                event(
                    job,
                    notify,
                    &format!("Ricercatore · query eseguita · {}", query.text),
                )?;
            }
            Err(error) => event(
                job,
                notify,
                &format!("Ricerca web · query senza esito · {error:#}"),
            )?,
        }
        progress_mut(job).queried.insert(query.text);
        // Keep discovered URLs across a pause while the sources are being opened.
        for url in &urls {
            if !progress(job).candidates.contains(url) {
                progress_mut(job).candidates.push(url.clone());
            }
        }
        save(job)?;
    }
    for url in progress(job).candidates.iter() {
        if !urls.contains(url) {
            urls.push(url.clone());
        }
    }
    for url in urls.into_iter().take(10) {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        if progress(job).sources.len() >= MAX_SOURCES {
            break;
        }
        if progress(job).opened.contains(&url) {
            continue;
        }
        match execute(job, root, Action::Fetch { url: url.clone() }, stop) {
            Ok(text) => {
                progress_mut(job).sources.push(Source {
                    url: url.clone(),
                    text,
                });
                event(job, notify, &format!("Ricercatore · fonte aperta · {url}"))?;
            }
            Err(error) => event(
                job,
                notify,
                &format!("Fonte senza esito · {url} · {error:#}"),
            )?,
        }
        progress_mut(job).opened.insert(url);
        save(job)?;
    }
    ensure!(
        !progress(job).sources.is_empty(),
        "Nessuna fonte leggibile. Fornisci un URL pubblico o avvia la ricerca con un riferimento più preciso"
    );
    ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
    let sources = progress(job)
        .sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            format!(
                "Source {} | {}\n{}",
                index + 1,
                source.url,
                clip(&source.text, 1500)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    event(
        job,
        notify,
        "Ricercatore · valutazione dei passaggi e sintesi",
    )?;
    let result = supervisor_turn(
        job,
        "ricerca-sintesi",
        "research-synthesis",
        &sources,
        notify,
    )?;
    let report: Report = parse(&result.feedback).context("Sintesi ricerca GPT non leggibile")?;
    let brief = verified_brief(report, &progress(job).sources)?;
    progress_mut(job).brief = brief;
    save(job)?;
    event(
        job,
        notify,
        "Coordinatore · fonti verificate consegnate all’esecutore",
    )
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn verified_brief(report: Report, sources: &[Source]) -> Result<String> {
    let mut brief = String::from("Verified research handoff (use the URLs as inline citations):\n");
    let mut confirmed = 0;
    for finding in report.findings.into_iter().take(8) {
        let Some(index) = finding.source.checked_sub(1) else {
            continue;
        };
        let Some(source) = sources.get(index) else {
            continue;
        };
        let evidence = normalize(&finding.passage);
        if evidence.len() < 15
            || evidence.len() > 420
            || finding.claim.trim().is_empty()
            || !normalize(&source.text).contains(&evidence)
        {
            continue;
        }
        brief.push_str(&format!(
            "- {}\n  {}\n  Passage: {}\n",
            clip(&finding.claim, 420),
            source.url,
            evidence
        ));
        confirmed += 1;
    }
    ensure!(
        confirmed > 0,
        "GPT non ha riportato passaggi letterali verificabili nelle fonti aperte"
    );
    if !report.limitations.trim().is_empty() {
        brief.push_str(&format!(
            "Limits and open questions: {}",
            clip(&report.limitations, 600)
        ));
    }
    Ok(brief)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_research_findings_to_observed_passages() {
        let source = Source {
            url: "https://example.org/study".into(),
            text: "The experiment yielded a 41% response rate.".into(),
        };
        let report = Report {
            findings: vec![
                Finding {
                    source: 1,
                    claim: "Risposta del 41%".into(),
                    passage: "yielded a 41% response rate".into(),
                },
                Finding {
                    source: 1,
                    claim: "Dato inventato".into(),
                    passage: "yielded a 99% response rate".into(),
                },
            ],
            limitations: String::new(),
        };
        let brief = verified_brief(report, &[source]).unwrap();
        assert!(brief.contains("https://example.org/study") && brief.contains("41%"));
        assert!(!brief.contains("99%"));
    }
}

pub(super) fn validate_delivery(job: &Job, root: &Path) -> Result<()> {
    if !coordination::assigned_research(job) {
        return Ok(());
    }
    ensure!(
        !brief(job).is_empty(),
        "Manca la sintesi con passaggi verificati delle fonti"
    );
    let links = regex::Regex::new(r"(https://[^\s)<>]+)")?;
    let mut count = 0;
    for name in &job.artifacts {
        if !matches!(
            Path::new(name).extension().and_then(|e| e.to_str()),
            Some("md" | "txt")
        ) {
            continue;
        }
        let text = read_text(&workspace_path(root, name)?, 32000)?;
        for capture in links.captures_iter(&text) {
            let url = capture[1].trim_end_matches(['.', ',', ';']);
            ensure!(
                progress(job).sources.iter().any(|source| source.url == url),
                "Citazione senza fonte aperta: {url}. Usa le fonti effettivamente consultate"
            );
            count += 1;
        }
    }
    ensure!(
        count > 0,
        "Il rapporto deve citare i link delle fonti consultate"
    );
    Ok(())
}

#[cfg(test)]
mod delivery_tests {
    use super::*;
    #[test]
    fn delivery_rejects_a_citation_that_was_never_opened() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut job=Job::new("Ricerca scientifica".into(),serde_json::from_value(json!({"workspace":root,"base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"cloud","effort":"low","max_reviews":3,"allow_process":false,"allow_web":false})).unwrap());
        job.coordination=Some(serde_json::from_value(json!({"assignment":{"research":true,"visual":"none","critique":true,"milestones":[]},"research":{"sources":[],"queried":[],"opened":[],"candidates":[],"brief":""}})).unwrap());
        progress_mut(&mut job).brief = "Verified observation".into();
        progress_mut(&mut job).sources.push(Source {
            url: "https://example.org/study".into(),
            text: "Observed source text".into(),
        });
        job.artifacts = vec!["report.md".into()];
        fs::write(
            root.join("report.md"),
            "Claim [invented](https://example.org/fake)",
        )
        .unwrap();
        assert!(validate_delivery(&job, root).is_err());
        fs::write(
            root.join("report.md"),
            "Claim [study](https://example.org/study)",
        )
        .unwrap();
        assert!(validate_delivery(&job, root).is_ok());
    }
}
