use super::*;
use crate::reasoning::Effort;

pub(super) const CODE_TASK: &str = "Return only JSON {\"code\":\"Rust source\"}. Implement pub fn merge_ranges(ranges: Vec<(i32,i32)>) -> Vec<(i32,i32)>. Normalize reversed endpoints, sort, merge overlaps and integer adjacency, handle empty input and i32 MIN/MAX without overflow. Pure function; no I/O, unsafe, dependencies, tests or main. At most 35 lines. Do not claim tests passed.";
pub(super) const CONTRACT: &str = r#"
#[test] fn empty(){assert_eq!(merge_ranges(vec![]),vec![]);}
#[test] fn sorting_reversal_overlap(){assert_eq!(merge_ranges(vec![(8,5),(2,0),(2,4),(12,10)]),vec![(0,8),(10,12)]);}
#[test] fn boundaries(){assert_eq!(merge_ranges(vec![(i32::MAX,i32::MAX),(i32::MIN,i32::MIN),(i32::MIN+1,i32::MIN+2)]),vec![(i32::MIN,i32::MIN+2),(i32::MAX,i32::MAX)]);}
#[test] fn exact_small_oracle(){
 for mask in 0u32..256 {
  let mut ranges=vec![];
  for i in 0..8 {if mask&(1<<i)!=0 {ranges.push((i-4,i-4));}}
  let merged=merge_ranges(ranges.clone());
  for x in -5..5 {assert_eq!(ranges.iter().any(|&(a,b)|a<=x&&x<=b),merged.iter().any(|&(a,b)|a<=x&&x<=b));}
  assert!(merged.windows(2).all(|p|i64::from(p[0].1)+1<i64::from(p[1].0)));
 }
}
"#;
#[derive(Serialize, Deserialize)]
struct CodeCase {
    job: Job,
    sent: bool,
    raw: Option<String>,
    checks: String,
}

pub(crate) fn run(root: PathBuf, report: &Path) -> Result<()> {
    run_inner(root, report, false)
}
pub(crate) fn retry_unsent(root: PathBuf, report: &Path) -> Result<()> {
    run_inner(root, report, true)
}
fn run_inner(root: PathBuf, report: &Path, retry_unsent: bool) -> Result<()> {
    fs::create_dir_all(&root)?;
    TEST_STORAGE
        .set(root.join("sessione"))
        .map_err(|_| anyhow::anyhow!("Archivio collaudo già impostato"))?;
    let catalog = chatgpt::models()?;
    ensure!(
        catalog.iter().any(|m| m.model == "gpt-6.2-astra")
            && catalog.iter().any(|m| m.model == "gpt-6.2-sol"),
        "Servono Astra e Sol"
    );
    let settings: Settings = serde_json::from_value(
        json!({"roles":{},"workspace":root,"base":"http://127.0.0.1:1","qwen":"DISATTIVATO","gpt":"gpt-6.2-sol","effort":"low","max_reviews":6,"gpt_token_budget":16000,"allow_process":true,"allow_web":true}),
    )?;
    let scenarios = [
        (
            "esatto",
            "Consegnare esito.txt con i byte esatti HELLO seguiti da newline. Il file esiste già con il contenuto giusto. Basta la verifica dei byte; non modificare altri file.",
        ),
        (
            "programma",
            "Realizza una piccola app desktop Rust per catalogare libri con ricerca, salvataggio JSON e import CSV. Il progetto è vuoto. Richiedo test di persistenza e import con righe malformate, build release e controllo della schermata. Non serve Android.",
        ),
        ("scientifico", LOOP_QUESTION),
    ];
    let mut report_text = String::from(
        "# Collaudo squadra e livelli · v0.13.0\n\nTre analisi GPT reali e confronto Sol low/max sullo stesso codice. Le proposte non avviano i progetti. Nessun Qwen, nessuna quota residua dedotta dai token. Una sola prova per condizione.\n\n",
    );
    for (name, prompt) in scenarios {
        let checkpoint = root.join(format!("analisi-{name}.json"));
        let mut draft: team::Draft = if checkpoint.is_file() {
            serde_json::from_slice(&fs::read(&checkpoint)?)?
        } else {
            let mut configured = settings.clone();
            configured.workspace = root.join(name);
            fs::create_dir_all(&configured.workspace)?;
            let draft = team::prepare(
                prompt.into(),
                configured,
                None,
                team::Priority::Balanced,
                "gpt-6.2-astra".into(),
                Effort::High,
            )?;
            fs::write(&checkpoint, serde_json::to_vec_pretty(&draft)?)?;
            draft
        };
        if draft.pending {
            ensure!(
                !checkpoint.with_extension("sent").exists(),
                "Analisi già inviata con esito incerto: {name}"
            );
            fs::write(checkpoint.with_extension("sent"), b"reserved")?;
            let _ = team::analyze(&mut draft, &catalog, None);
            fs::write(&checkpoint, serde_json::to_vec_pretty(&draft)?)?;
        }
        report_text.push_str(&format!(
            "## Analisi {name}\n\n{} token GPT · {} richieste · {}\n\n",
            draft.job.total_gpt_tokens(),
            draft.job.usage.len(),
            draft.error
        ));
        if let Some(p) = &draft.proposal {
            ensure!(
                p.assignments.iter().all(|a| !a.accepted),
                "Il modello ha autorizzato la propria proposta"
            );
            let mut configured = settings.clone();
            ensure!(
                team::apply(
                    &draft,
                    &mut configured,
                    prompt,
                    &draft.job.settings.workspace,
                    None,
                    &catalog,
                    None
                )
                .is_err(),
                "La proposta non accettata è stata applicata"
            );
            report_text.push_str(&format!("Complessità {}. {}\n\n| Agente | Modello | Livello | Motivo |\n|---|---|---|---|\n",p.complexity,p.explanation));
            for a in &p.assignments {
                report_text.push_str(&format!(
                    "| {} | {} | {} | {} |\n",
                    a.role.label(),
                    a.model,
                    a.effort.api(),
                    a.reason.replace('|', "/")
                ));
            }
        }
        fs::write(report, &report_text)?;
    }
    for level in [Effort::Low, Effort::Max] {
        let checkpoint = root.join(format!("codice-{}.json", level.api()));
        let mut case: CodeCase = if checkpoint.is_file() {
            serde_json::from_slice(&fs::read(&checkpoint)?)?
        } else {
            let mut configured = settings.clone();
            configured.workspace = root.join(format!("codice-{}", level.api()));
            fs::create_dir_all(&configured.workspace)?;
            configured.roles = Some(
                Role::ALL
                    .into_iter()
                    .map(|r| (r, Route::Model("gpt-6.2-sol".into())))
                    .collect(),
            );
            configured.reasoning.insert(Role::Executor, level);
            let mut job = Job::new(CODE_TASK.into(), configured);
            job.planning_only = true;
            CodeCase {
                job,
                sent: false,
                raw: None,
                checks: String::new(),
            }
        };
        if retry_unsent
            && level == Effort::Low
            && case.raw.is_none()
            && case
                .checks
                .contains("client error (Connect): operation timed out")
            && !checkpoint.with_extension("retry").exists()
        {
            fs::write(checkpoint.with_extension("retry"), &case.checks)?;
            if let Some(call) = case.job.usage.last_mut() {
                call.status =
                    "Errore di connessione · non inviata (classificato dal diagnostico originale)"
                        .into();
                call.input = Some(0);
                call.output = Some(0);
                call.total = Some(0);
                call.cached = Some(0);
                call.reasoning = Some(0);
            }
            case.sent = false;
            case.checks.clear();
            save(&case.job)?;
        }
        if !case.sent {
            case.sent = true;
            fs::write(&checkpoint, serde_json::to_vec_pretty(&case)?)?;
            let raw = roles::reply(
                &mut case.job,
                Role::Executor,
                &provider::client()?,
                &mut provider::LocalContext::new(Some(65536)),
                &[
                    json!({"role":"system","content":"Follow the requested JSON format. Produce only the function, no explanations."}),
                    json!({"role":"user","content":CODE_TASK}),
                ],
            );
            match raw {
                Ok(raw) => case.raw = Some(raw),
                Err(error) => case.checks = format!("Chiamata fallita: {error:#}"),
            };
            fs::write(&checkpoint, serde_json::to_vec_pretty(&case)?)?;
        }
        if case.checks.is_empty() {
            let parsed = case
                .raw
                .as_deref()
                .context("Richiesta già inviata con esito incerto")
                .and_then(parse::<Value>);
            match parsed.and_then(|v| {
                v["code"]
                    .as_str()
                    .map(str::to_owned)
                    .context("Codice assente")
            }) {
                Ok(code) => {
                    let workspace = case.job.settings.workspace.canonicalize()?;
                    fs::write(workspace.join("case.rs"), format!("{code}\n{CONTRACT}"))?;
                    let stop = AtomicBool::new(false);
                    let compilation = execute(
                        &mut case.job,
                        &workspace,
                        Action::Run {
                            program: "rustc".into(),
                            args: vec![
                                "--test".into(),
                                "--edition=2024".into(),
                                "case.rs".into(),
                                "-o".into(),
                                "case-tests.exe".into(),
                            ],
                        },
                        &stop,
                    )?;
                    let tests = if compilation.contains("Exit code exit code: 0") {
                        execute(
                            &mut case.job,
                            &workspace,
                            Action::Run {
                                program: "case-tests.exe".into(),
                                args: vec![],
                            },
                            &stop,
                        )?
                    } else {
                        String::new()
                    };
                    case.checks = format!("{compilation}\n{tests}");
                }
                Err(error) => case.checks = format!("Risposta non valida: {error:#}"),
            }
            case.job.status = if case.checks.contains("4 passed; 0 failed") {
                "Collaudo codice superato"
            } else {
                "Collaudo codice da controllare"
            }
            .into();
            save(&case.job)?;
            fs::write(&checkpoint, serde_json::to_vec_pretty(&case)?)?;
        }
        ensure!(case.job.local_tokens == 0, "Il collaudo ha usato il Mac");
        ensure!(
            case.job.usage.iter().all(|call| call.effort == level.api()),
            "Livello inviato diverso da quello selezionato"
        );
        report_text.push_str(&format!(
            "\n## Codice Sol {}\n\n{} token GPT\n\n```text\n{}\n```\n",
            level.api(),
            case.job.total_gpt_tokens(),
            case.checks
        ));
        fs::write(report, &report_text)?;
    }
    let jobs = metrics::jobs()?;
    let total: u64 = jobs.iter().map(Job::total_gpt_tokens).sum();
    let calls: Vec<_> = jobs.iter().flat_map(|j| j.usage.clone()).collect();
    let millis: u64 = calls.iter().filter_map(|c| c.duration_ms).sum();
    report_text.push_str(&format!("\nTotale: {total} token GPT in {} richieste, {:.1} secondi di chiamate. Qwen zero. Nessuna affermazione di ottimalità universale: il confronto copre queste condizioni.\n",calls.len(),millis as f64/1000.));
    fs::write(
        root.join("incarichi.json"),
        serde_json::to_vec_pretty(&jobs)?,
    )?;
    fs::write(report, report_text)?;
    Ok(())
}
