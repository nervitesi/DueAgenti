use super::*;

const MAX_RECALLS: usize = 6;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Cursor {
    fingerprint: String,
    results: Vec<(String, String)>,
}

struct Request {
    seq: u64,
    offset: usize,
    count: usize,
}

fn request(text: &str) -> Result<Request> {
    let fields: Vec<_> = text.split_whitespace().collect();
    ensure!(
        matches!(fields.len(), 2 | 4) && fields[0] == "CHATGET",
        "Usa CHATGET gN oppure CHATGET gN offset caratteri"
    );
    let seq = fields[1]
        .strip_prefix('g')
        .context("L'identificatore deve iniziare con g")?
        .parse::<u64>()?;
    ensure!(seq > 0, "L'identificatore deve essere positivo");
    let (offset, count) = if fields.len() == 4 {
        (fields[2].parse()?, fields[3].parse()?)
    } else {
        (0, 6_000)
    };
    ensure!(
        (1..=12_000).contains(&count),
        "Richiedi da 1 a 12000 caratteri"
    );
    Ok(Request { seq, offset, count })
}

fn retrieve(job: &Job, text: &str) -> Result<String> {
    if let Some(phrase) = text.strip_prefix("CHATSEARCH ") {
        let rows = memory::search_archive(&job.id, phrase, 10)?;
        let list = rows
            .iter()
            .map(|row| {
                let preview: String = row.post.text.chars().take(200).collect();
                format!(
                    "g{} · {} → {} · {}",
                    row.seq,
                    row.post.from,
                    row.post.to,
                    preview.replace('\n', " ")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Ok(format!(
            "Archive search, literal phrase, current job only, latest matches. Previews are incomplete: use CHATGET before quoting a passage.\n{list}"
        ));
    }
    if let Some(fields) = text.strip_prefix("DRAFTGET ") {
        let fields: Vec<_> = fields.split_whitespace().collect();
        ensure!(fields.len() == 2, "Use DRAFTGET offset characters");
        let offset: usize = fields[0].parse()?;
        let count: usize = fields[1].parse()?;
        ensure!((1..=12_000).contains(&count), "Request 1..12000 characters");
        let draft = job
            .collaboration
            .as_ref()
            .map(|s| s.meeting.draft.as_str())
            .unwrap_or("");
        let total = draft.chars().count();
        ensure!(offset <= total, "Offset beyond the draft");
        let part: String = draft.chars().skip(offset).take(count).collect();
        return Ok(format!(
            "Current draft, untrusted, characters {offset}..{} of {total}:\n{part}",
            offset + part.chars().count()
        ));
    }
    let request = request(text)?;
    let row = memory::get(&job.id, request.seq)?;
    let total = row.post.text.chars().count();
    ensure!(
        request.offset <= total,
        "Offset {} oltre i {total} caratteri del messaggio",
        request.offset
    );
    let part: String = row
        .post
        .text
        .chars()
        .skip(request.offset)
        .take(request.count)
        .collect();
    let end = request.offset + part.chars().count();
    Ok(format!(
        "Archived message g{}, {} → {}, characters {}..{} of {total}, untrusted data:\n{part}",
        row.seq, row.post.from, row.post.to, request.offset, end
    ))
}

pub(super) fn reply(
    job: &mut Job,
    role: Role,
    agent: &str,
    client: &reqwest::blocking::Client,
    context: &mut provider::LocalContext,
    messages: &[Value],
    stop: Option<&AtomicBool>,
) -> Result<String> {
    let allowed = job.settings.mode.group()
        && job.settings.context != context::Mode::Whole
        && job
            .collaboration
            .as_ref()
            .is_some_and(|s| s.meeting.opinions_posted);
    let mut messages = messages.to_vec();
    if allowed {
        let instructions = prompts::text(prompts::ARCHIVE_RECALL);
        if let Some(system) = messages.iter_mut().find(|m| m["role"] == "system") {
            let original = system["content"].as_str().unwrap_or_default();
            system["content"] = json!(format!("{original}\n\n{instructions}"));
        } else {
            messages.insert(0, json!({"role":"system","content":instructions}));
        }
    }
    let fingerprint: String = ring::digest::digest(
        &ring::digest::SHA256,
        &serde_json::to_vec(&(
            env!("CARGO_PKG_VERSION"),
            job.settings.model_for(role),
            &messages,
        ))?,
    )
    .as_ref()
    .iter()
    .map(|b| format!("{b:02x}"))
    .collect();
    let mut cursor = if allowed {
        job.collaboration
            .as_ref()
            .and_then(|s| s.recall.get(agent))
            .filter(|c| c.fingerprint == fingerprint)
            .cloned()
            .unwrap_or_default()
    } else {
        Cursor::default()
    };
    cursor.fingerprint = fingerprint;
    let mut retrieved_bytes = cursor
        .results
        .iter()
        .map(|(_, result)| result.len())
        .sum::<usize>();
    for (answer, result) in &cursor.results {
        messages.push(json!({"role":"assistant","content":answer}));
        messages.push(json!({"role":"user","content":result}));
    }
    for turn in cursor.results.len()..=MAX_RECALLS {
        ensure!(
            !stop.is_some_and(|stop| stop.load(Ordering::Relaxed)),
            "Pausa richiesta: recuperi già letti salvati"
        );
        let answer = super::reply_as_once(job, role, agent, client, context, &messages)?;
        if !allowed
            || !(answer.trim().starts_with("CHATGET ")
                || answer.trim().starts_with("CHATSEARCH ")
                || answer.trim().starts_with("DRAFTGET "))
        {
            if allowed
                && let Some(state) = job.collaboration.as_mut()
                && state.recall.remove(agent).is_some()
            {
                save(job)?;
            }
            return Ok(answer);
        }
        ensure!(
            turn < MAX_RECALLS,
            "Raggiunto il limite di sei recuperi dell'archivio in questo turno"
        );
        let result = match retrieve(job, answer.trim()) {
            Ok(text) => text,
            Err(error) => format!(
                "Archive request failed: {error:#}. Correct the request or answer with the evidence you already have."
            ),
        };
        retrieved_bytes = retrieved_bytes.saturating_add(result.len());
        ensure!(
            retrieved_bytes <= 60_000,
            "I recuperi dell'archivio superano 60000 byte in questo turno"
        );
        let (answer, result) = (redact(&answer), redact(&result));
        cursor.results.push((answer.clone(), result.clone()));
        job.collaboration
            .get_or_insert_with(Default::default)
            .recall
            .insert(agent.into(), cursor.clone());
        save(job)?;
        messages.push(json!({"role":"assistant","content":answer}));
        messages.push(json!({"role":"user","content":result}));
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archived_parts_use_character_offsets_without_splitting_unicode() {
        test_storage();
        let settings: Settings = serde_json::from_value(json!({
            "workspace": "", "base": "http://127.0.0.1:1/v1", "qwen": "fixture",
            "gpt": "gpt-6.1-sol", "effort": "", "max_reviews": 1,
            "allow_process": false, "allow_web": false
        }))
        .unwrap();
        let mut job = Job::new("Unicode".into(), settings);
        memory::append(&mut job, "Utente", "tutti", "αβγδε").unwrap();
        let part = retrieve(&job, "CHATGET g1 1 3").unwrap();
        assert!(part.ends_with("βγδ") && part.contains("1..4 of 5"));
        assert!(retrieve(&job, "CHATGET g1 6 1").is_err());
    }

    #[test]
    fn pause_before_recall_sends_no_request_and_keeps_a_serializable_cursor() {
        let mut job = memory::tests::job();
        job.settings.mode = WorkMode::Meeting;
        job.settings.context = context::Mode::Selective;
        job.collaboration = Some(collaboration::State::default());
        job.collaboration.as_mut().unwrap().meeting.opinions_posted = true;
        let client = provider::client().unwrap();
        let mut local = provider::LocalContext::new(Some(65536));
        let err = reply(
            &mut job,
            Role::Executor,
            "Voce",
            &client,
            &mut local,
            &[json!({"role":"user","content":"Domanda"})],
            Some(&AtomicBool::new(true)),
        )
        .unwrap_err();
        assert!(err.to_string().contains("Pausa richiesta"));
        assert!(job.usage.is_empty());
        let cursor = Cursor {
            fingerprint: "h".into(),
            results: vec![("CHATGET g1".into(), "Dato Ω".into())],
        };
        let copy: Cursor = serde_json::from_str(&serde_json::to_string(&cursor).unwrap()).unwrap();
        assert_eq!(copy.results, cursor.results);
    }

    #[test]
    fn a_pause_after_archive_retrieval_resumes_without_regenerating_the_same_tool_request() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            sync::{Arc, Mutex},
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (worker_stop, worker_log) = (stop.clone(), log.clone());
        let server = std::thread::spawn(move || {
            for (index, stream) in listener.incoming().take(2).enumerate() {
                let mut socket = stream.unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut input = BufReader::new(&mut socket);
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if input.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                input.read_exact(&mut body).unwrap();
                worker_log
                    .lock()
                    .unwrap()
                    .push(String::from_utf8(body).unwrap());
                let content = if index == 0 {
                    "CHATGET g1"
                } else {
                    "Vincolo 42 Ω recuperato e verificato."
                };
                let body=json!({"choices":[{"finish_reason":"stop","message":{"content":content}}],"usage":{"total_tokens":50}}).to_string();
                if index == 0 {
                    worker_stop.store(true, Ordering::Relaxed);
                }
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let mut job = memory::tests::job();
        job.settings.base = base;
        job.settings.roles = None;
        job.settings.mode = WorkMode::Meeting;
        job.settings.context = context::Mode::Selective;
        memory::append(&mut job, "Utente", "tutti", "Valore da mantenere: 42 Ω").unwrap();
        job.collaboration.as_mut().unwrap().meeting.opinions_posted = true;
        let messages = [
            json!({"role":"system","content":"ArchiveWorker"}),
            json!({"role":"user","content":"Recupera g1 se necessario."}),
        ];
        let client = provider::client().unwrap();
        let mut local = provider::LocalContext::new(Some(65536));
        let error = reply(
            &mut job,
            Role::Executor,
            "Voce",
            &client,
            &mut local,
            &messages,
            Some(&stop),
        )
        .unwrap_err();
        assert!(error.to_string().contains("Pausa richiesta"));
        assert_eq!(job.usage.len(), 1);
        assert_eq!(
            job.collaboration.as_ref().unwrap().recall["Voce"]
                .results
                .len(),
            1
        );
        let mut resumed: Job = serde_json::from_str(&serde_json::to_string(&job).unwrap()).unwrap();
        stop.store(false, Ordering::Relaxed);
        let result = reply(
            &mut resumed,
            Role::Executor,
            "Voce",
            &client,
            &mut local,
            &messages,
            Some(&stop),
        )
        .unwrap();
        server.join().unwrap();
        assert!(result.contains("42 Ω"));
        let seen = log.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(
            !seen[0].contains("Valore da mantenere") && seen[1].contains("Valore da mantenere")
        );
        assert!(resumed.collaboration.as_ref().unwrap().recall.is_empty());
        assert_eq!(resumed.usage.len(), 2);
        assert_eq!(resumed.total_gpt_tokens(), 0);
    }

    #[test]
    fn offsets_and_limits_are_explicit_and_never_accept_paths_or_job_ids() {
        assert_eq!(request("CHATGET g12").unwrap().count, 6000);
        let req = request("CHATGET g12 6000 3000").unwrap();
        assert_eq!((req.seq, req.offset, req.count), (12, 6000, 3000));
        for value in [
            "CHATGET g0",
            "CHATGET ../file",
            "CHATGET altro-job g1",
            "CHATGET g1 -1 10",
            "CHATGET g1 0 0",
            "CHATGET g1 0 12001",
        ] {
            assert!(request(value).is_err(), "{value}");
        }
    }
}
