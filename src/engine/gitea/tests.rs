use super::*;
use std::io::{BufRead, BufReader, Write as _};

/// A small Gitea with one repository: it answers what the agents read, keeps what they write and
/// may lose its answers.
#[derive(Default)]
pub struct Fake {
    /// Every request: method, path with its query, whether it carried the key, and its body.
    seen: Vec<(String, String, bool, Value)>,
    pub issues: Vec<String>,
    pub comments: Vec<String>,
    branches: Vec<String>,
    /// Requests to write that fail with 500: before keeping the text, or after it.
    fail_before: usize,
    fail_after: usize,
}

pub const KEY: &str = "0123456789abcdef0123456789abcdef01234567";
const HEAD: &str = "aaaaaaaaaabbbbbbbbbbccccccccccdddddddddd";
const REPORT: &str = "# E1\n\nIntro.\n\n## Metodo\n\nModifica minima dei pesi.\n\n## Esito\n\nNessun trasferimento su casi nuovi.\npassword = segretissima\n";

pub fn fake() -> (String, Arc<Mutex<Fake>>) {
    test_storage();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new(Fake::default()));
    let shared = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let shared = shared.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_owned();
                let path = parts.next().unwrap_or_default().to_owned();
                let (mut length, mut signed) = (0, false);
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim().to_owned();
                    if header.is_empty() {
                        break;
                    }
                    let lower = header.to_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    signed |= header.ends_with(&format!("token {KEY}"));
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let (status, kind, answer) =
                    route(&mut locked(&shared), &method, &path, signed, &body);
                locked(&shared).seen.push((method, path, signed, body));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            });
        }
    });
    (base, state)
}

fn route(
    fake: &mut Fake,
    method: &str,
    path: &str,
    signed: bool,
    body: &Value,
) -> (u16, &'static str, String) {
    let ok = |value: Value| (200, "application/json", value.to_string());
    let failed = |status: u16, message: &str| {
        (
            status,
            "application/json",
            json!({"message":message}).to_string(),
        )
    };
    let bare = path
        .split('?')
        .next()
        .unwrap()
        .trim_start_matches("/api/v1/")
        .to_owned();
    if method != "GET" {
        if !signed {
            return failed(401, "token required");
        }
        if fake.fail_before > 0 {
            fake.fail_before -= 1;
            return failed(500, "guasto");
        }
    }
    let text = || body["body"].as_str().unwrap_or_default().to_owned();
    let written = match (method, bare.as_str()) {
        ("POST", "repos/Casa/ricerca/issues") => {
            fake.issues.push(text());
            Some(json!({"number":fake.issues.len()}))
        }
        ("POST", "repos/Casa/ricerca/issues/1/comments") => {
            fake.comments.push(text());
            Some(json!({"id":fake.comments.len()}))
        }
        ("POST", "repos/Casa/ricerca/contents") => {
            if let Some(branch) = body["new_branch"].as_str() {
                fake.branches.push(branch.to_owned());
            }
            Some(json!({"commit":{"sha":"eeeeeeeeeeffffffffff00000000001111111111"}}))
        }
        ("POST", "repos/Casa/ricerca/pulls") => Some(json!({"number":7})),
        ("POST", "repos/Casa/ricerca/pulls/7/merge") | ("PATCH", "repos/Casa/ricerca/issues/1") => {
            Some(json!({}))
        }
        _ => None,
    };
    if let Some(answer) = written {
        if fake.fail_after > 0 {
            fake.fail_after -= 1;
            return failed(500, "risposta persa");
        }
        return ok(answer);
    }
    let blob = |text: &str| {
        ok(
            json!({"encoding":"base64","content":base64::engine::general_purpose::STANDARD.encode(text)}),
        )
    };
    let texts = |items: &[String]| {
        json!(
            items
                .iter()
                .map(|body| json!({"number":1,"title":"t","state":"open","body":body}))
                .collect::<Vec<_>>()
        )
    };
    match bare.as_str() {
        "repos/search" => ok(json!({"data":[
            {"full_name":"Casa/ricerca","private":false,"default_branch":"main"},
            {"full_name":"Casa/ricerca2","private":false,"default_branch":"main"}
        ]})),
        "repos/Casa/ricerca" => ok(json!({"default_branch":"main"})),
        "repos/Casa/ricerca/commits" => ok(json!([
            {"sha":HEAD,"created":"2026-12-06T00:24:08+01:00","commit":{"message":"research: esiti\n\naltro","author":{"email":"privata@example.com"}}}
        ])),
        "repos/Casa/ricerca/branches/main" => ok(json!({"name":"main","commit":{"id":HEAD}})),
        "repos/Casa/ricerca/issues" => ok(texts(&fake.issues)),
        "repos/Casa/ricerca/issues/1/comments" => ok(texts(&fake.comments)),
        "repos/Casa/ricerca/pulls/7" => ok(json!({"base":{"ref":"main"},"head":{"sha":HEAD}})),
        _ if bare.starts_with("repos/Casa/ricerca/git/trees/") => ok(json!({"total_count":4,"tree":[
            {"path":"docs","type":"tree","sha":"t1"},
            {"path":"docs/e1.md","type":"blob","size":120,"sha":"b1"},
            {"path":"codice.py","type":"blob","size":20,"sha":"b2"},
            {"path":"modello.gguf","type":"blob","size":9_000_000_000_u64,"sha":"b3"}
        ]})),
        "repos/Casa/ricerca/git/blobs/b1" => blob(REPORT),
        "repos/Casa/ricerca/git/blobs/b2" => blob("print('trasferimento')\n"),
        "repos/Casa/ricerca/git/commits/aaaaaaaaaabbbbbbbbbbccccccccccdddddddddd.diff" => (
            200,
            "text/plain",
            "diff --git a/codice.py b/codice.py\n+print('trasferimento')\n\ndiff --git a/docs/e1.md b/docs/e1.md\n+# E1\n".into(),
        ),
        _ => failed(404, "Not Found"),
    }
}

fn job(workspace: &Path, base: &str, level: Level) -> Job {
    test_storage();
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut job = Job::new(
        "Continua la ricerca sui pesi".into(),
        serde_json::from_value(json!({
            "workspace":workspace,"base":"http://127.0.0.1:1","qwen":"fixture","gpt":"","effort":"low",
            "max_reviews":1,"allow_process":false,"allow_web":false,
            "roles":{"orchestrator":"Local","strategist":"Local","executor":"Local","verifier":"Local","learning":"Local"},
            "gitea":{"enabled":true,"base":base,"repos":["Casa/ricerca"],"level":level,"diary":"Casa/ricerca"}
        }))
        .unwrap(),
    );
    job.id = format!(
        "test-gitea-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    job
}

fn ask(job: &mut Job, line: &str) -> Result<String> {
    let root = job.settings.workspace.clone();
    run(job, &root, &Request::parse(line)?).map(|answer| answer.text)
}

#[test]
fn a_request_is_one_line_and_the_text_may_follow_it() {
    let read = Request::parse("GITEA READ ricerca/docs/a b.md@research/e1 | Esito | 2").unwrap();
    assert_eq!(
        read,
        Request::Read {
            target: "ricerca/docs/a b.md@research/e1".into(),
            section: "Esito".into(),
            part: 2
        }
    );
    assert_eq!(
        Request::parse("GITEA COMMIT ricerca@prova | Aggiunge | note.md -> docs/note.md, dati.csv, delete vecchio.txt").unwrap(),
        Request::Commit {
            target: "ricerca@prova".into(),
            message: "Aggiunge".into(),
            files: vec![
                Change::Put { from: "note.md".into(), to: "docs/note.md".into() },
                Change::Put { from: "dati.csv".into(), to: "dati.csv".into() },
                Change::Delete("vecchio.txt".into()),
            ],
        }
    );
    let open = Request::parse("GITEA OPEN ricerca | Titolo\nPrima riga.\n\n- a | b").unwrap();
    assert!(matches!(open, Request::Open { ref text, .. } if text == "Prima riga.\n\n- a | b"));
    for wrong in [
        "GITEA READ",
        "GITEA ISSUE ricerca | dodici",
        "GITEA COMMENT ricerca | 1",
        "GITEA CANCELLA ricerca",
    ] {
        assert!(Request::parse(wrong).is_err(), "{wrong}");
    }
    assert!(Request::of("Il GITEA non serve").is_none());
    // The address of a result is read back as it is shown.
    assert!(matches!(
        Request::of("READ gitea:Casa/ricerca/a.md@aaaaaaaaaa | 2"),
        Some(Ok(Request::Read { .. }))
    ));
    // Both as a line and in JSON it is an action of the executor, also inside a tool call.
    for answer in [
        "GITEA FILES ricerca",
        r#"{"action":"gitea","request":"GITEA FILES ricerca"}"#,
        "<tool_call><function=GITEA FILES ricerca</function></tool_call>",
    ] {
        assert!(
            matches!(parse_action(answer), Ok(Action::Gitea { .. })),
            "{answer}"
        );
    }
}

#[test]
fn a_repository_is_found_by_its_whole_name_only_among_those_allowed() {
    let names = ["Casa/Nova".to_owned(), "Casa/Nova2".to_owned()];
    let found =
        |target: &str| place(&names, target).map(|place| (place.repo, place.path, place.at));
    let is = |repo: &str, path: &str, at: &str| (repo.to_owned(), path.to_owned(), at.to_owned());
    assert_eq!(
        found("nova2/a/b.md").unwrap(),
        is("Casa/Nova2", "a/b.md", "")
    );
    assert_eq!(
        found("Casa/Nova@research/e1").unwrap(),
        is("Casa/Nova", "", "research/e1")
    );
    assert_eq!(
        found("gitea:Casa/Nova/a.md@abc1234").unwrap(),
        is("Casa/Nova", "a.md", "abc1234")
    );
    assert!(
        found("Privato/tutto")
            .unwrap_err()
            .to_string()
            .contains("Casa/Nova2")
    );
    assert!(found("Nova3").is_err());
}

#[test]
fn plain_http_stays_inside_the_network() {
    for good in [
        "http://192.168.0.2:3000",
        "http://100.64.0.2:3000/",
        "http://nas:3000",
        "https://git.example.com/gitea",
    ] {
        assert!(server(good).is_ok(), "{good}");
    }
    for bad in [
        "http://git.example.com",
        "http://8.8.8.8",
        "ftp://nas",
        "http://utente:segreto@nas",
        "nas",
    ] {
        assert!(server(bad).is_err(), "{bad}");
    }
    assert_eq!(
        address("https://git.example.com/gitea", "repos/a/b/raw/x y#?.md")
            .unwrap()
            .as_str(),
        "https://git.example.com/gitea/api/v1/repos/a/b/raw/x%20y%23%3F.md"
    );
}

#[test]
fn the_agents_read_search_and_cite_without_the_key() {
    let (base, fake) = fake();
    let dir = tempfile::tempdir().unwrap();
    let mut job = job(dir.path(), &base, Level::Read);
    save_key(&base, KEY).unwrap();
    let listed = ask(&mut job, "GITEA FILES ricerca").unwrap();
    assert!(
        listed.contains("- docs/ · 1 file") && listed.contains("- codice.py · 20 byte"),
        "{listed}"
    );
    let section = ask(&mut job, "GITEA READ ricerca/docs/e1.md | Esito").unwrap();
    assert!(
        section.contains("Nessun trasferimento") && !section.contains("Modifica minima"),
        "{section}"
    );
    assert!(!section.contains("segretissima"), "{section}");
    let whole = ask(&mut job, "GITEA READ ricerca/docs/e1.md").unwrap();
    assert!(
        whole.contains("GITEA READ gitea:Casa/ricerca/docs/e1.md@aaaaaaaaaa | heading"),
        "{whole}"
    );
    let found = ask(&mut job, "GITEA GREP ricerca | trasferimento").unwrap();
    assert!(
        found.contains("2 lines in 2 files · searched 2 of 2"),
        "{found}"
    );
    assert!(
        found.contains("docs/e1.md:11 Nessun trasferimento"),
        "{found}"
    );
    let history = ask(&mut job, "GITEA COMMITS ricerca").unwrap();
    assert!(
        history.contains("aaaaaaaaaa · 2026-12-06 · research: esiti")
            && !history.contains("privata@"),
        "{history}"
    );
    let changed = ask(&mut job, "GITEA DIFF ricerca | aaaaaaaaaa").unwrap();
    assert!(changed.contains("- codice.py\n- docs/e1.md"), "{changed}");
    let missing = ask(&mut job, "GITEA READ ricerca/e1.md")
        .unwrap_err()
        .to_string();
    assert!(missing.contains("Simili: docs/e1.md"), "{missing}");
    assert!(
        ask(&mut job, "GITEA READ ricerca/modello.gguf")
            .unwrap_err()
            .to_string()
            .contains("grande")
    );
    assert!(ask(&mut job, "GITEA READ altro/a.md").is_err());
    let text = overview(&job.settings.gitea);
    assert!(
        text.contains("research: esiti") && text.contains("- docs/e1.md"),
        "{text}"
    );
    // The key travels only when the server asks who is there.
    assert!(locked(&fake).seen.iter().all(|(_, _, signed, _)| !signed));
    // The source enters the library of the group, and the citation is recognised.
    job.settings.mode = WorkMode::Meeting;
    job.collaboration = Some(Default::default());
    let root = dir.path().to_path_buf();
    execute(
        &mut job,
        &root,
        parse_action("GITEA READ ricerca/docs/e1.md | Esito").unwrap(),
        &AtomicBool::new(false),
    )
    .unwrap();
    let library = &job.collaboration.as_ref().unwrap().library;
    for cited in [
        "gitea:Casa/ricerca/docs/e1.md@aaaaaaaaaa",
        "gitea:ricerca/docs/e1.md",
    ] {
        let found = library::cited(&format!("Vedi {cited}."), library);
        assert!(
            found.len() == 1 && found[0].1.is_some(),
            "{cited} {found:?}"
        );
    }
    assert!(
        library::cited("gitea:ricerca/docs/e1.md@bbbbbbbbbb", library)[0]
            .1
            .is_none()
    );
}

#[test]
fn who_may_only_read_cannot_write() {
    let (base, fake) = fake();
    let dir = tempfile::tempdir().unwrap();
    save_key(&base, KEY).unwrap();
    for level in [Level::Read, Level::Diary] {
        let mut job = job(dir.path(), &base, level);
        for line in [
            "GITEA OPEN ricerca | t | x",
            "GITEA CLOSE ricerca | 1",
            "GITEA COMMIT ricerca | m | a.md",
            "GITEA MERGE ricerca | 7",
        ] {
            let error = ask(&mut job, line).unwrap_err().to_string();
            assert!(error.contains("pieno accesso"), "{line} {error}");
        }
        assert!(!rules(&job.settings.gitea, true).contains("GITEA COMMIT repo"));
    }
    assert!(locked(&fake).seen.is_empty());
    let mut off = job(dir.path(), &base, Level::Full);
    off.settings.gitea.enabled = false;
    assert!(ask(&mut off, "GITEA FILES ricerca").is_err());
    assert_eq!(rules(&off.settings.gitea, true), "");
}

#[test]
fn full_access_commits_to_a_branch_and_leaves_the_main_one_closed() {
    let (base, fake) = fake();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("note.md"), "# Esito\n").unwrap();
    fs::write(dir.path().join("chiavi.md"), "api_key = abcdef\n").unwrap();
    let mut job = job(dir.path(), &base, Level::Full);
    // Without the key nothing leaves.
    let error = ask(&mut job, "GITEA OPEN ricerca | t | x")
        .unwrap_err()
        .to_string();
    assert!(error.contains("Manca la chiave"), "{error}");
    save_key(&base, KEY).unwrap();
    let done = ask(&mut job, "GITEA COMMIT ricerca | Aggiunge | note.md -> docs/e1.md, note.md -> docs/nuovo.md, delete codice.py").unwrap();
    assert!(
        done.contains("ramo nuovo")
            && done.contains(&format!("{base}/Casa/ricerca/commit/eeeeeeeeee")),
        "{done}"
    );
    {
        let fake = locked(&fake);
        let (_, _, signed, body) = fake
            .seen
            .iter()
            .find(|(_, path, ..)| path.ends_with("/contents"))
            .unwrap();
        assert!(signed);
        assert_eq!(body["branch"], "main");
        assert_eq!(body["new_branch"], format!("dueagenti/{}", job.id));
        assert_eq!(body["files"][0]["operation"], "update");
        assert_eq!(body["files"][0]["sha"], "b1");
        assert_eq!(body["files"][1]["operation"], "create");
        assert_eq!(body["files"][2]["operation"], "delete");
    }
    for (line, why) in [
        (
            "GITEA COMMIT ricerca@main | m | note.md",
            "chiuso agli agenti",
        ),
        (
            "GITEA COMMIT ricerca | m | note.md -> .gitea/workflows/a.yml",
            "automazioni",
        ),
        (
            "GITEA COMMIT ricerca | m | note.md -> ../fuori.md",
            "non valido",
        ),
        ("GITEA COMMIT ricerca | m | ../fuori.md -> a.md", "relativo"),
        ("GITEA COMMIT ricerca | m | chiavi.md", "password"),
        ("GITEA OPEN ricerca | t | password: abc", "password"),
        ("GITEA MERGE ricerca | 7", "l'utente"),
    ] {
        let error = format!("{:#}", ask(&mut job, line).unwrap_err());
        assert!(error.contains(why), "{line} {error}");
    }
    let pull = ask(
        &mut job,
        "GITEA PULL ricerca | Esiti | Chiedo a @Revisore di guardare",
    )
    .unwrap();
    assert!(pull.contains("richiesta 7"), "{pull}");
    {
        let fake = locked(&fake);
        let body = &fake
            .seen
            .iter()
            .find(|(method, path, ..)| method == "POST" && path.ends_with("/pulls"))
            .unwrap()
            .3;
        assert_eq!(body["head"], format!("dueagenti/{}", job.id));
        // Nobody on Gitea is called by the name of a voice.
        assert!(body["body"].as_str().unwrap().contains("a Revisore"));
    }
    assert_eq!(job.gitea.writes.len(), 2);
    // With the main branch open, both the commit and the merge go through.
    job.settings.gitea.main = true;
    let done = ask(&mut job, "GITEA COMMIT ricerca@main | m | note.md").unwrap();
    assert!(
        done.contains("ramo main") && !done.contains("ramo nuovo"),
        "{done}"
    );
    assert!(
        ask(&mut job, "GITEA MERGE ricerca | 7")
            .unwrap()
            .contains("Unita")
    );
    // The key of a server never goes to another.
    let (other, _) = self::fake();
    assert!(has_key(&base) && !has_key(&other));
    save_key(&base, "").unwrap();
    assert!(!has_key(&base));
    assert!(save_key(&base, "troppo corta").is_err());
}

#[test]
fn the_diary_survives_a_server_that_fails_and_never_writes_twice() {
    let (base, fake) = fake();
    save_key(&base, KEY).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut job = job(dir.path(), &base, Level::Diary);
    let lines: Mutex<Vec<String>> = Mutex::default();
    let notify = |_: &Job, line: &str| locked(&lines).push(line.to_owned());
    // Down at the start: the job goes on, the step waits.
    locked(&fake).fail_before = 1;
    diary::begin(&mut job, &notify).unwrap();
    assert!(locked(&fake).issues.is_empty() && job.gitea.issue == 0);
    assert!(
        locked(&lines)
            .iter()
            .any(|line| line.contains("riprovo alla prossima tappa"))
    );
    // The issue is kept but its answer is lost: the next step finds it instead of opening another.
    locked(&fake).fail_after = 1;
    diary::note(&mut job, &notify, "Uno", "Primo passo di @Architetto").unwrap();
    assert_eq!(
        (locked(&fake).issues.len(), job.gitea.issue),
        (1, 0),
        "{:?}",
        locked(&lines)
    );
    diary::note(
        &mut job,
        &notify,
        "Due",
        "Vedi gitea:Casa/ricerca/docs/e1.md@aaaaaaaaaa",
    )
    .unwrap();
    {
        let fake = locked(&fake);
        assert_eq!(
            (fake.issues.len(), fake.comments.len(), job.gitea.issue),
            (1, 2, 1)
        );
        assert!(
            fake.issues[0].contains("Continua la ricerca sui pesi"),
            "{}",
            fake.issues[0]
        );
        assert!(
            fake.comments[0].contains("Primo passo di Architetto"),
            "{}",
            fake.comments[0]
        );
        assert!(
            fake.comments[1].contains(&format!(
                "[docs/e1.md · aaaaaaaaaa]({base}/Casa/ricerca/src/commit/aaaaaaaaaa/docs/e1.md)"
            )),
            "{}",
            fake.comments[1]
        );
    }
    // A saved job goes on with the same issue.
    let saved: Job = serde_json::from_str(&serde_json::to_string(&job).unwrap()).unwrap();
    assert_eq!(saved.gitea.issue, 1);
    job.status = Status::Completed;
    diary::end(&mut job, &notify, None).unwrap();
    assert!(locked(&fake).comments[2].contains("## Fine"));
    // Reading alone keeps no diary.
    let mut silent = self::job(dir.path(), &base, Level::Read);
    diary::begin(&mut silent, &notify).unwrap();
    assert_eq!(locked(&fake).issues.len(), 1);
}

#[test]
fn the_terminal_of_the_agents_does_not_push() {
    let push = |program: &str, args: &[&str]| {
        no_push(
            program,
            &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
        )
    };
    assert!(push("cmd", &["/c", "git", "push", "origin", "main"]).is_err());
    assert!(push("powershell", &["-Command", "cd x; git -C . -c a=b push"]).is_err());
    assert!(push("cmd", &["/c", "git log && git.exe --no-pager push"]).is_err());
    assert!(push("cmd", &["/c", "git", "log", "--grep", "push"]).is_ok());
    assert!(push("cargo", &["test", "push"]).is_ok());
}

/// The real server, read only: run it by hand with
/// `cargo test prova_vera_di_gitea -- --ignored --nocapture`.
#[test]
#[ignore]
fn prova_vera_di_gitea() {
    let dir = tempfile::tempdir().unwrap();
    let mut job = job(dir.path(), BASE, Level::Read);
    job.settings.gitea.repos = Access::default().repos;
    println!("{}", overview(&job.settings.gitea));
    for line in [
        "GITEA FILES gguf-debugger | experiments",
        "GITEA READ gguf-debugger/RESEARCH.md",
        "GITEA READ gguf-debugger/reviews/2026-12-01-controverifica-e1.md | 1",
        "GITEA GREP gguf-debugger | no evidence transfer",
        "GITEA COMMITS gguf-debugger@research/e1-coppie-minime",
        "GITEA DIFF gguf-debugger | c1495703ad",
        "GITEA BRANCHES gguf-debugger",
        "GITEA ISSUES gguf-debugger",
    ] {
        let began = Instant::now();
        let answer = ask(&mut job, line);
        println!("=== {line} · {:?}", began.elapsed());
        match answer {
            Ok(text) => println!("{} caratteri\n{}", text.chars().count(), clip(&text, 1_300)),
            Err(error) => println!("ERRORE {error:#}"),
        }
    }
}

/// The moderator writes both bare addresses and links of its own.
#[test]
fn an_address_inside_a_link_does_not_open_another_one() {
    let sha = "c1495703ad";
    let page = format!("http://casa:3000/Casa/ricerca/src/commit/{sha}/README.md");
    let file = format!("gitea:Casa/ricerca/README.md@{sha}");
    let turned = |text: String| linked(&text, "http://casa:3000/");
    assert_eq!(
        turned(format!("Fonte: [README, V149]({file}); poi.")),
        format!("Fonte: [README, V149]({page}); poi.")
    );
    assert_eq!(
        turned(format!("({file})")),
        format!("([README.md · {sha}]({page}))")
    );
    assert_eq!(
        turned(format!("[{file}]({file})")),
        format!("[README.md · {sha}]({page})")
    );
    assert_eq!(
        turned(format!("[commit](gitea:Casa/ricerca@{sha})")),
        format!("[commit](http://casa:3000/Casa/ricerca/commit/{sha})")
    );
}
