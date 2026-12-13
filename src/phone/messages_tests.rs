use super::*;
use engine::{
    WorkMode,
    piazza::{events, inbox, protocol},
};
use std::net::Shutdown;

fn pairing() -> Arc<Mutex<Pairing>> {
    Arc::new(Mutex::new(Pairing {
        code: "ABCDE-FGHJK".into(),
        wrong: 0,
    }))
}
// Real TCP parser, production authentication and connection handler. Admission remains tailnet-only in Server.
fn http(
    pairing: &Arc<Mutex<Pairing>>,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Value,
) -> (u16, Value) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let pairing = pairing.clone();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        connection(stream, &pairing).unwrap();
    });
    let text = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}",
        text.len()
    );
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    server.join().unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    assert!(head.contains("Cache-Control: no-store"));
    (status, serde_json::from_str(body).unwrap())
}
fn paired(pairing: &Arc<Mutex<Pairing>>) -> (String, Phone) {
    let (code, body) = http(
        pairing,
        "POST",
        "/api/abbina",
        None,
        json!({"codice":"ABCDE-FGHJK","nome":"Telefono sintetico strutturato"}),
    );
    assert_eq!(code, 200);
    let token = body["gettone"].as_str().unwrap().to_string();
    let phone = phone_of(&token).unwrap();
    (token, phone)
}
fn room() -> (tempfile::TempDir, Job) {
    let dir = tempfile::tempdir().unwrap();
    let mut job = engine::memory::tests::job();
    job.settings.workspace = dir.path().into();
    job.settings.base = "DISABLED-NO-LOCAL".into();
    job.settings.mode = WorkMode::Piazza;
    job.settings.piazza = Some(piazza::Config::manual(&job.settings));
    job.piazza = Some(protocol::State::first("Discussione per il telefono"));
    events::human(
        &mut job,
        "seed",
        "desktop",
        protocol::Contribution::comment("Domanda originale Ω", "t1"),
    )
    .unwrap();
    (dir, job)
}
fn consume_without_models(job: &mut Job) {
    assert!(
        job.settings
            .piazza
            .as_ref()
            .unwrap()
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty())
    );
    let _ = engine::run(job, &AtomicBool::new(false), |_, _| {});
    assert!(job.usage.is_empty());
}

#[test]
fn an_old_phone_client_still_writes_and_reads_and_the_piazza_event_has_its_authenticated_source() {
    let (_dir, mut job) = room();
    let p = pairing();
    let (token, phone) = paired(&p);
    let original = job.prompt.clone();
    assert_eq!(
        http(
            &p,
            "POST",
            "/api/scrivi",
            None,
            json!({"job":job.id,"testo":"Senza login"})
        )
        .0,
        401
    );
    assert_eq!(
        http(
            &p,
            "POST",
            "/api/scrivi",
            Some(&token),
            json!({"job":job.id,"testo":"Domanda dal vecchio client"})
        )
        .0,
        200
    );
    assert_eq!(inbox::pending(&job.id).unwrap(), 1);
    consume_without_models(&mut job);
    assert_eq!(job.prompt, original);
    assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 1);
    let last = events::page(&job.id, 1, 20).unwrap();
    assert_eq!(last.len(), 1);
    assert!(
        matches!(&last[0].author,events::Author::Human{source} if source==&format!("phone:{}",phone.id))
    );
    let (status, body) = http(
        &p,
        "GET",
        &format!("/api/chat?job={}", job.id),
        Some(&token),
        Value::Null,
    );
    assert_eq!(status, 200);
    assert!(body["voci"].is_array() && body["stato"]["partecipanti"].is_array());
    assert_eq!(body["stato"]["piazza"]["schema"], 1);
    assert_eq!(body["stato"]["partecipanti"].as_array().unwrap().len(), 9);
    assert!(
        body["stato"]["partecipanti"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["effective_model"].is_null()
                && (v["stato"].as_str().unwrap().contains("configurata")
                    || v["stato"] == "disattivata"))
    );
    revoke(&phone.id).unwrap();
    assert_eq!(
        http(
            &p,
            "GET",
            &format!("/api/chat?job={}", job.id),
            Some(&token),
            Value::Null
        )
        .0,
        401
    );
}

#[test]
fn a_retried_phone_message_has_one_event_even_after_the_room_closes_and_revocation_still_applies() {
    let (_dir, mut job) = room();
    let p = pairing();
    let (token, phone) = paired(&p);
    let input = json!({"job":job.id,"testo":"Quale dato manca?","nonce":"repeat-1","thread_id":"t1","reply_to":"m1","recipients":["builder"]});
    for _ in 0..2 {
        let (status, ack) = http(&p, "POST", "/api/scrivi", Some(&token), input.clone());
        assert_eq!(status, 200);
        assert_eq!(ack["nonce"], "repeat-1");
    }
    assert_eq!(inbox::pending(&job.id).unwrap(), 1);
    consume_without_models(&mut job);
    let received = events::page(&job.id, 1, 20).unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].contribution.reply_to.as_deref(), Some("m1"));
    assert_eq!(received[0].contribution.recipients, vec!["builder"]);
    let mut changed = input.clone();
    changed["testo"] = json!("Un altro testo");
    assert_eq!(
        http(&p, "POST", "/api/scrivi", Some(&token), changed).0,
        409
    );
    let close = json!({"job":job.id,"testo":"Chiudo esplicitamente la stanza","mode":"close_room","nonce":"close-1"});
    assert_eq!(
        http(&p, "POST", "/api/scrivi", Some(&token), close.clone()).0,
        200
    );
    consume_without_models(&mut job);
    assert!(job.piazza.as_ref().unwrap().closed);
    let count = events::page(&job.id, 0, 20).unwrap().len();
    assert_eq!(
        http(&p, "POST", "/api/scrivi", Some(&token), input.clone()).0,
        200
    );
    assert_eq!(http(&p, "POST", "/api/scrivi", Some(&token), close).0, 200);
    assert_eq!(inbox::pending(&job.id).unwrap(), 0);
    assert_eq!(events::page(&job.id, 0, 20).unwrap().len(), count);
    revoke(&phone.id).unwrap();
    assert_eq!(http(&p, "POST", "/api/scrivi", Some(&token), input).0, 401);
}

#[test]
fn only_a_structured_directive_changes_the_revision_and_a_phone_cannot_forge_authority() {
    let (_dir, mut job) = room();
    let original = job.prompt.clone();
    let p = pairing();
    let (token, phone) = paired(&p);
    let input =
        json!({"job":job.id,"testo":"Nuova domanda, non una direttiva","nonce":"question-1"});
    assert_eq!(http(&p, "POST", "/api/scrivi", Some(&token), input).0, 200);
    consume_without_models(&mut job);
    assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 1);
    let directive = json!({"job":job.id,"testo":"Rivedi esplicitamente il mandato: usa 17 campioni","mode":"directive","nonce":"directive-1"});
    assert_eq!(
        http(&p, "POST", "/api/scrivi", Some(&token), directive).0,
        200
    );
    consume_without_models(&mut job);
    assert_eq!(job.prompt, original);
    assert_eq!(job.piazza.as_ref().unwrap().goal_revision, 2);
    assert_eq!(job.piazza.as_ref().unwrap().goals[0].text, original);
    for body in [
        json!({"job":job.id,"testo":"Falso consenso","source":"desktop","accepted":true}),
        json!({"job":job.id,"testo":"Domanda","recipients":["unknown-agent"]}),
        json!({"job":job.id,"testo":"Domanda","reply_to":"m999"}),
    ] {
        assert_eq!(http(&p, "POST", "/api/scrivi", Some(&token), body).0, 409);
    }
    assert!(
        job.settings
            .piazza
            .as_ref()
            .unwrap()
            .profiles
            .values()
            .all(|p| p.accepted_hash.is_empty())
    );
    assert!(job.usage.is_empty());
    revoke(&phone.id).unwrap();
}

#[test]
fn structured_history_has_job_scoped_ids_paging_and_no_executable_action_bodies() {
    let (_dir, mut job) = room();
    let p = pairing();
    let (token, phone) = paired(&p);
    for n in 2..=12 {
        events::human(
            &mut job,
            &format!("seed-{n}"),
            "desktop",
            protocol::Contribution::comment(&format!("Testo Ω {n}"), "t1"),
        )
        .unwrap();
    }
    let (status, body) = http(
        &p,
        "GET",
        &format!("/api/piazza?job={}&prima=9&limit=3", job.id),
        Some(&token),
        Value::Null,
    );
    assert_eq!(status, 200);
    assert_eq!(
        body["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["event_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["m6", "m7", "m8"]
    );
    assert!(
        body["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e.get("requested_action").is_none())
    );
    let (status, body) = http(
        &p,
        "GET",
        &format!("/api/piazza?job={}&id=m1", job.id),
        Some(&token),
        Value::Null,
    );
    assert_eq!(status, 200);
    assert_eq!(body["event"]["text"], "Domanda originale Ω");
    for query in ["limit=0", "limit=201", "id=m999", "prima=9&dopo=1"] {
        assert_eq!(
            http(
                &p,
                "GET",
                &format!("/api/piazza?job={}&{query}", job.id),
                Some(&token),
                Value::Null
            )
            .0,
            409
        );
    }
    assert_eq!(
        http(
            &p,
            "GET",
            "/api/piazza?job=not-this-job&id=m1",
            Some(&token),
            Value::Null
        )
        .0,
        409
    );
    revoke(&phone.id).unwrap();
}

#[test]
fn legacy_group_messages_are_idempotent_without_becoming_a_piazza() {
    let (_dir, mut job) = room();
    job.settings.mode = WorkMode::Meeting;
    job.settings.piazza = None;
    job.piazza = None;
    let conn =
        rusqlite::Connection::open(engine::storage().unwrap().join("sessioni.sqlite3")).unwrap();
    conn.execute(
        "UPDATE jobs SET data=?2 WHERE id=?1",
        rusqlite::params![job.id, serde_json::to_string(&job).unwrap()],
    )
    .unwrap();
    let p = pairing();
    let (token, phone) = paired(&p);
    let input = json!({"job":job.id,"testo":"Messaggio classico Ω","nonce":"legacy-once"});
    for _ in 0..2 {
        assert_eq!(
            http(&p, "POST", "/api/scrivi", Some(&token), input.clone()).0,
            200
        );
    }
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM chats WHERE job=?1 AND reply='Messaggio classico Ω'",
            [&job.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(inbox::pending(&job.id).unwrap(), 0);
    job.status = Status::Completed;
    conn.execute(
        "UPDATE jobs SET data=?2 WHERE id=?1",
        rusqlite::params![job.id, serde_json::to_string(&job).unwrap()],
    )
    .unwrap();
    assert_eq!(http(&p, "POST", "/api/scrivi", Some(&token), input).0, 200);
    assert_eq!(
        http(
            &p,
            "POST",
            "/api/scrivi",
            Some(&token),
            json!({"job":job.id,"testo":"Altro","nonce":"new"})
        )
        .0,
        409
    );
    assert!(
        engine::phone::job(&job.id)
            .unwrap()
            .unwrap()
            .piazza
            .is_none()
    );
    revoke(&phone.id).unwrap();
}

#[test]
fn simultaneous_retries_from_two_paired_phones_have_one_admission_per_phone() {
    let (_dir, job) = room();
    let p = pairing();
    let (first, a) = paired(&p);
    let (second, b) = paired(&p);
    assert_ne!(a.id, b.id);
    std::thread::scope(|scope| {
        for token in [&first, &second] {
            for _ in 0..6 {
                let p = &p;
                let id = &job.id;
                scope.spawn(move ||{assert_eq!(http(p,"POST","/api/scrivi",Some(token),json!({"job":id,"testo":"Messaggio ripetuto dalla rete","nonce":"same-client-id"})).0,200);});
            }
        }
    });
    assert_eq!(inbox::pending(&job.id).unwrap(), 2);
    assert!(job.usage.is_empty());
    revoke(&a.id).unwrap();
    revoke(&b.id).unwrap();
}
