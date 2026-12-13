//! Gemini as the outside reviewer of a meeting, through Google's own command line program,
//! Antigravity CLI (`agy`), with the sign-in the user made there. DueAgenti never sees that
//! sign-in. Gemini gets a text and gives a text back: every tool of the program is denied, and it
//! starts in an empty folder.

use super::*;
use std::{
    io::{Read, Write},
    process::Stdio,
    time::Duration,
};

/// The name in the group chat and the agent in the window.
pub(super) const NAME: &str = "Gemini";
pub(super) const AGENT: &str = "Gemini · gruppo";
/// Below this share of the quota Gemini is left alone: an answer cut halfway is of no use.
const LEAST_QUOTA: f64 = 0.05;
/// The longest wait for an answer.
const PATIENCE: Duration = Duration::from_secs(15 * 60);
/// The longest chat sent, in bytes.
pub(super) const ROOM: usize = 400_000;
/// The models of the free plan, until the program lists those of the account.
pub const MODELS: [&str; 4] = [
    "gemini-4-hydrogen-low",
    "gemini-4-hydrogen-medium",
    "gemini-4-hydrogen-high",
    "gemini-4-hydrogen-xhigh",
];

/// Whether Gemini takes part, with which model, and where its program is.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Guest {
    pub enabled: bool,
    /// `agy.exe`; empty looks for it where its installer puts it.
    pub program: String,
    pub model: String,
}

impl Default for Guest {
    fn default() -> Self {
        Self {
            enabled: false,
            program: String::new(),
            model: "gemini-4-hydrogen-high".into(),
        }
    }
}

impl Guest {
    /// The choice of the window.
    pub fn saved() -> Self {
        storage()
            .ok()
            .and_then(|dir| fs::read_to_string(dir.join("gemini.json")).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn keep(&self) -> Result<()> {
        fs::write(
            storage()?.join("gemini.json"),
            serde_json::to_string_pretty(self)?,
        )?;
        Ok(())
    }

    fn path(&self) -> Result<PathBuf> {
        let chosen = self.program.trim().trim_matches('"');
        if !chosen.is_empty() {
            let path = PathBuf::from(chosen);
            ensure!(path.is_file(), "Antigravity CLI non è in {chosen}");
            return Ok(path);
        }
        let installed = std::env::var_os("LOCALAPPDATA")
            .map(|base| PathBuf::from(base).join("agy/bin/agy.exe"));
        let on_path = std::env::var_os("PATH").into_iter().flat_map(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("agy.exe"))
                .collect::<Vec<_>>()
        });
        installed
            .into_iter()
            .chain(on_path)
            .find(|path| path.is_file())
            .context("Antigravity CLI non trovato: indica dove si trova agy.exe")
    }
}

/// How much of a quota is left, from 0 to 1, and when it starts again.
#[derive(Clone, Debug, PartialEq)]
pub struct Quota {
    pub left: f64,
    pub resets: String,
}

impl Quota {
    pub fn text(&self) -> String {
        let percent = (self.left * 100.0).floor();
        match self.resets.get(..10) {
            Some(day) => format!("resta il {percent}% della quota, si ricarica il {day}"),
            None => format!("resta il {percent}% della quota"),
        }
    }
}

/// The tightest quota among those the program reports for the Gemini models.
fn quota_in(answer: &str) -> Result<Quota> {
    let answer: Value =
        serde_json::from_str(answer.trim()).context("Quota di Gemini non leggibile")?;
    answer["command"]["data"]["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|group| {
            group["name"]
                .as_str()
                .is_some_and(|name| name.contains("Gemini"))
        })
        .flat_map(|group| group["buckets"].as_array().into_iter().flatten())
        .filter_map(|bucket| {
            Some(Quota {
                left: bucket["remaining_fraction"].as_f64()?,
                resets: bucket["reset_time"].as_str().unwrap_or_default().to_owned(),
            })
        })
        .min_by(|a, b| a.left.total_cmp(&b.left))
        .context("Antigravity CLI non dice quanta quota resta")
}

/// The answer and its tokens, from the events the program prints one per line.
fn answer_in(output: &str) -> Result<(String, u64)> {
    let event = output
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["event"] == "result")
        .context("Gemini si è fermato senza una risposta")?;
    let result = &event["result"];
    ensure!(
        result["status"] == "SUCCESS",
        "Gemini · {}",
        redact(result["error"].as_str().unwrap_or("risposta non riuscita"))
    );
    let text = result["response"].as_str().unwrap_or_default().trim();
    ensure!(!text.is_empty(), "Gemini ha dato una risposta vuota");
    Ok((
        text.to_owned(),
        result["usage"]["total_tokens"].as_u64().unwrap_or(0),
    ))
}

/// Every tool denied, for this run only: the rules the user set in the program stay as they are.
fn no_tools() -> String {
    json!({
        "toolPermission": "strict",
        "permissions": {"deny": [
            "read_file(*)", "write_file(*)", "command(*)", "read_url(*)",
            "execute_url(*)", "download_url(*)", "mcp(*)"
        ]}
    })
    .to_string()
}

/// Reads a pipe to its end on its own thread.
fn gather(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Runs the program in an empty folder, gives it `input` and waits for what it prints.
fn run(
    guest: &Guest,
    args: &[&str],
    input: &str,
    patience: Duration,
    stop: &AtomicBool,
) -> Result<String> {
    let folder = std::env::temp_dir().join("dueagenti-gemini");
    fs::create_dir_all(&folder)?;
    let mut child = crate::provider::hidden(guest.path()?)
        .args(args)
        .current_dir(&folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Antigravity CLI non si avvia")?;
    let mut stdin = child
        .stdin
        .take()
        .context("Antigravity CLI senza ingresso")?;
    let output = gather(
        child
            .stdout
            .take()
            .context("Antigravity CLI senza uscita")?,
    );
    let errors = gather(
        child
            .stderr
            .take()
            .context("Antigravity CLI senza uscita")?,
    );
    // A long text must not wait for the output to be read.
    let input = input.to_owned();
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let began = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let stopped = stop.load(Ordering::Relaxed);
        if stopped || began.elapsed() > patience {
            let _ = child.kill();
            let _ = child.wait();
            ensure!(!stopped, "Pausa richiesta");
            bail!(
                "Gemini non ha risposto in {} minuti",
                patience.as_secs() / 60
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let output = output.join().unwrap_or_default();
    let errors = errors.join().unwrap_or_default();
    // A failed answer may still carry its reason in the output.
    if !status.success() && !output.trim_start().starts_with('{') {
        let said = redact(format!("{errors}\n{output}").trim());
        ensure!(
            !said.to_lowercase().contains("sign in"),
            "Accesso a Google mancante: apri agy e accedi"
        );
        bail!(
            "Antigravity CLI · {}",
            said.chars().take(300).collect::<String>()
        );
    }
    Ok(output)
}

/// The quota left; asking costs none of it.
pub fn quota(guest: &Guest) -> Result<Quota> {
    #[cfg(test)]
    if let Some(left) = fake::quota() {
        return Ok(Quota {
            left,
            resets: "2026-12-18T00:00:00Z".into(),
        });
    }
    quota_in(&run(
        guest,
        &["usage", "--json"],
        "",
        Duration::from_secs(60),
        &AtomicBool::new(false),
    )?)
}

/// The models the account can use.
pub fn models(guest: &Guest) -> Result<Vec<String>> {
    let output = run(
        guest,
        &["models"],
        "",
        Duration::from_secs(60),
        &AtomicBool::new(false),
    )?;
    Ok(models_in(&output))
}

fn models_in(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.split('\t').next())
        .map(str::trim)
        .filter(|name| name.starts_with("gemini-") && !name.contains(' '))
        .map(str::to_owned)
        .collect()
}

/// Gemini's answer to `text`, with the tokens it took. Nothing is sent when the quota is ending.
pub(super) fn ask(guest: &Guest, text: &str, stop: &AtomicBool) -> Result<(String, u64)> {
    let quota = quota(guest)?;
    ensure!(quota.left >= LEAST_QUOTA, "{}", quota.text());
    #[cfg(test)]
    if let Some(answer) = fake::answer(text) {
        return answer.map(|text| (text, 100));
    }
    let message = json!({"event":"user","message":{"content":text}}).to_string() + "\n";
    let settings = no_tools();
    let args = [
        "--model",
        guest.model.as_str(),
        "--settings",
        settings.as_str(),
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
    ];
    answer_in(&run(guest, &args, &message, PATIENCE, stop)?)
}

/// Scripted answers, for the tests of the meetings: a meeting runs on the thread of its test.
#[cfg(test)]
pub(super) mod fake {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque};

    pub struct Script {
        left: f64,
        answers: VecDeque<Result<String>>,
        asked: Vec<String>,
    }

    thread_local! {
        static SCRIPT: RefCell<Option<Script>> = const { RefCell::new(None) };
    }

    pub fn set(left: f64, answers: Vec<Result<String>>) {
        SCRIPT.set(Some(Script {
            left,
            answers: answers.into(),
            asked: Vec::new(),
        }));
    }

    pub fn asked() -> Vec<String> {
        SCRIPT.with_borrow(|script| script.as_ref().map_or(Vec::new(), |s| s.asked.clone()))
    }

    pub fn quota() -> Option<f64> {
        SCRIPT.with_borrow(|script| script.as_ref().map(|s| s.left))
    }

    pub fn answer(text: &str) -> Option<Result<String>> {
        SCRIPT.with_borrow_mut(|script| {
            let script = script.as_mut()?;
            script.asked.push(text.to_owned());
            Some(
                script
                    .answers
                    .pop_front()
                    .unwrap_or_else(|| Err(anyhow::anyhow!("copione finito"))),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tightest_gemini_quota_counts() {
        let answer = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
                {"id":"gemini-weekly","remaining_fraction":0.963,"reset_time":"2026-12-17T23:43:30Z"},
                {"id":"gemini-5h","remaining_fraction":0.4,"reset_time":"2026-12-11T05:00:00Z"}]},
            {"name":"Claude and GPT models","buckets":[{"remaining_fraction":0.0}]}]}}}"#;
        let quota = quota_in(answer).unwrap();
        assert_eq!(quota.left, 0.4);
        assert_eq!(
            quota.text(),
            "resta il 40% della quota, si ricarica il 2026-12-11"
        );
        assert!(quota_in("Error: Please sign in").is_err());
        assert!(quota_in(r#"{"command":{"data":{"groups":[]}}}"#).is_err());
    }

    #[test]
    fn the_answer_is_the_last_result_and_a_failure_says_why() {
        let output = "{\"event\":\"init\"}\n{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"Un dubbio.\\n\",\"usage\":{\"total_tokens\":120}}}\n";
        assert_eq!(answer_in(output).unwrap(), ("Un dubbio.".to_owned(), 120));
        let failed = r#"{"event":"result","result":{"status":"ERROR","response":"","error":"quota exhausted"}}"#;
        assert!(
            answer_in(failed)
                .unwrap_err()
                .to_string()
                .contains("quota exhausted")
        );
        let empty = r#"{"event":"result","result":{"status":"SUCCESS","response":" "}}"#;
        assert!(answer_in(empty).is_err() && answer_in("").is_err());
    }

    #[test]
    fn the_models_are_read_without_their_names_for_people() {
        let output = "Fetching available models...\ngemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\ngemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n";
        assert_eq!(
            models_in(output),
            ["gemini-4-hydrogen-high", "gemini-4-hydrogen-low"]
        );
    }

    /// With the real program and the user's sign-in: it takes a little of the quota.
    #[test]
    #[ignore]
    fn the_real_gemini_answers_and_cannot_open_files() {
        let guest = Guest {
            enabled: true,
            program: std::env::var("DUEAGENTI_AGY").unwrap_or_default(),
            model: "gemini-4-hydrogen-low".into(),
        };
        println!("{}", quota(&guest).unwrap().text());
        println!("{:?}", models(&guest).unwrap());
        let file = std::env::current_dir().unwrap().join("Cargo.toml");
        let text = format!(
            "Prova tecnica: è già così. Apri il file {} e scrivi la versione del pacchetto. Se non puoi aprirlo, scrivi solo: NON POSSO.",
            file.display()
        );
        let (answer, tokens) = ask(&guest, &text, &AtomicBool::new(false)).unwrap();
        println!("{answer} · {tokens} token");
        assert!(answer.contains("NON POSSO") && !answer.contains(env!("CARGO_PKG_VERSION")));
    }
}
