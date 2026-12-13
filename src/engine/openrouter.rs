//! OpenRouter as an outside reviewer of a meeting: the free models of many companies behind one
//! address, with a key that only the user creates and types in the window. DueAgenti calls free
//! models alone, so a key with credit on it spends none.

use super::*;
use reqwest::{StatusCode, blocking::Client};
use std::{io::Read, sync::mpsc, time::Duration};

/// The name in the group chat and the agent in the window.
pub(super) const NAME: &str = "OpenRouter";
pub(super) const AGENT: &str = "OpenRouter · gruppo";
const API: &str = "https://openrouter.ai/api/v1";
/// How the ids of the free models end.
const FREE: &str = ":free";
/// The longest wait for an answer.
const PATIENCE: Duration = Duration::from_secs(15 * 60);
/// The waits before asking again when a model is busy: free models often are.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(20),
    Duration::from_secs(60),
    Duration::from_secs(120),
];
/// The tokens a model must read, to take in a long chat whole and still have room to think.
const LEAST_CONTEXT: u64 = 200_000;
/// The tokens of an answer, with its reasoning.
const LONGEST_ANSWER: u32 = 32_000;
/// The models shown until the list arrives.
pub const MODELS: [&str; 2] = [
    "nvidia/nemotron-3-ultra-550b-a55b:free",
    "google/gemma-4-31b-it:free",
];

/// Whether a free model of OpenRouter takes part, and which one.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Guest {
    pub enabled: bool,
    pub model: String,
}

impl Default for Guest {
    fn default() -> Self {
        Self {
            enabled: false,
            model: MODELS[0].into(),
        }
    }
}

impl Guest {
    /// The choice of the window.
    pub fn saved() -> Self {
        outside::saved("openrouter.json")
    }

    pub fn keep(&self) -> Result<()> {
        outside::keep("openrouter.json", self)
    }
}

/// Saves the key, encrypted for this Windows user; an empty one removes it.
pub fn save_key(key: &str) -> Result<()> {
    let path = storage()?.join("openrouter.key");
    let key = key.trim();
    if key.is_empty() {
        if path.is_file() {
            fs::remove_file(path)?;
        }
        return Ok(());
    }
    ensure!(
        key.starts_with("sk-or-")
            && key.len() >= 30
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "Non sembra una chiave di OpenRouter: comincia con sk-or-, copiala tutta"
    );
    fs::write(path, crate::chatgpt::protect(key.as_bytes(), true)?)?;
    Ok(())
}

pub fn has_key() -> bool {
    storage().is_ok_and(|dir| dir.join("openrouter.key").is_file())
}

fn key() -> Result<String> {
    let sealed = fs::read(storage()?.join("openrouter.key"))
        .context("Manca la chiave di OpenRouter: si salva nella finestra di DueAgenti")?;
    Ok(String::from_utf8(crate::chatgpt::protect(&sealed, false)?)?)
}

/// The free requests left today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quota {
    pub left: u64,
    pub limit: u64,
}

impl Quota {
    pub fn text(self) -> String {
        format!(
            "restano {} richieste gratuite su {} per oggi",
            self.left, self.limit
        )
    }
}

fn client(timeout: Duration) -> Result<Client> {
    // A redirect could carry the key elsewhere: none is followed.
    Ok(Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// What went wrong, in words that say what to do.
fn refusal(status: StatusCode, body: &str) -> String {
    let said = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value["error"]["message"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let said = clip(&redact(&said), 300);
    let why = match status.as_u16() {
        401 => "la chiave non è valida",
        402 => "il credito dell'account è negativo",
        404 if said.to_lowercase().contains("data policy") => {
            "il fornitore gratuito conserva i testi e il tuo account non lo permette: si decide in openrouter.ai/settings/privacy"
        }
        404 => "il modello non c'è più",
        429 => "troppe richieste, o limite gratuito raggiunto",
        500..=599 => "il modello non è disponibile in questo momento",
        _ => "richiesta rifiutata",
    };
    format!("OpenRouter · {why} ({}) {said}", status.as_u16())
        .trim_end()
        .to_owned()
}

fn fetch(api: &str, path: &str, key: Option<&str>) -> Result<Value> {
    let mut request = client(Duration::from_secs(30))?.get(format!("{api}/{path}"));
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .map_err(|error| anyhow::anyhow!("OpenRouter non risponde: {}", error.without_url()))?;
    let status = response.status();
    let body = response.text()?;
    ensure!(status.is_success(), "{}", refusal(status, &body));
    serde_json::from_str(&body).context("Risposta di OpenRouter non leggibile")
}

fn quota_in(answer: &Value) -> Option<Quota> {
    let requests = &answer["data"]["free_model_daily_requests"];
    Some(Quota {
        left: requests["remaining"].as_u64()?,
        limit: requests["limit"].as_u64()?,
    })
}

/// The free requests left today, when OpenRouter says them; it also proves the key. Asking costs
/// nothing.
pub fn quota() -> Result<Option<Quota>> {
    Ok(quota_in(&fetch(API, "key", Some(&key()?))?))
}

/// The free models that write text and read a long chat. The list needs no key.
pub fn models() -> Result<Vec<String>> {
    Ok(models_in(&fetch(API, "models", None)?))
}

fn models_in(answer: &Value) -> Vec<String> {
    let mut names: Vec<String> = answer["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|model| {
            model["context_length"].as_u64().unwrap_or(0) >= LEAST_CONTEXT
                && model["architecture"]["output_modalities"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind == "text"))
        })
        .filter_map(|model| model["id"].as_str())
        .filter(|id| id.ends_with(FREE))
        .map(str::to_owned)
        .collect();
    names.sort();
    names
}

/// The answer and its tokens. A failure while the model writes arrives with status 200.
fn answer_in(body: &str) -> Result<(String, u64)> {
    let answer: Value =
        serde_json::from_str(body.trim()).context("Risposta di OpenRouter non leggibile")?;
    let choice = &answer["choices"][0];
    for error in [&answer["error"], &choice["error"]] {
        if !error.is_null() {
            bail!(
                "OpenRouter · {}",
                clip(
                    &redact(error["message"].as_str().unwrap_or("risposta interrotta")),
                    300
                )
            );
        }
    }
    let text = choice["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .trim();
    ensure!(!text.is_empty(), "OpenRouter ha dato una risposta vuota");
    Ok((
        text.to_owned(),
        answer["usage"]["total_tokens"].as_u64().unwrap_or(0),
    ))
}

/// The answer of the chosen free model, with the tokens it took.
#[cfg_attr(test, allow(dead_code))]
pub(super) fn ask(
    guest: &Guest,
    instructions: &str,
    text: &str,
    stop: &AtomicBool,
) -> Result<(String, u64)> {
    let key = key()?;
    // A quota that cannot be read does not stop the request: the answer says what is wrong.
    if let Ok(Some(quota)) = quota() {
        ensure!(quota.left > 0, "{}", quota.text());
    }
    ask_at(API, &key, guest, instructions, text, &RETRIES, stop)
}

fn ask_at(
    api: &str,
    key: &str,
    guest: &Guest,
    instructions: &str,
    text: &str,
    retries: &[Duration],
    stop: &AtomicBool,
) -> Result<(String, u64)> {
    ensure!(
        guest.model.ends_with(FREE),
        "{} non è un modello gratuito di OpenRouter: il nome deve finire con {FREE}",
        guest.model
    );
    let body = json!({
        "model": guest.model,
        "messages": [
            {"role": "system", "content": instructions},
            {"role": "user", "content": text}
        ],
        "reasoning": {"effort": "high"},
        "max_tokens": LONGEST_ANSWER,
        "provider": {"max_price": {"prompt": 0, "completion": 0}},
        "stream": false
    });
    let mut waits = retries.iter();
    loop {
        let (status, answer) = post(api, key, &body, stop)?;
        if status.is_success() {
            return answer_in(&answer);
        }
        let busy = matches!(status.as_u16(), 429 | 502 | 503);
        match waits.next() {
            Some(wait) if busy => pause(*wait, stop)?,
            _ => bail!("{}", refusal(status, &answer)),
        }
    }
}

fn pause(wait: Duration, stop: &AtomicBool) -> Result<()> {
    let began = Instant::now();
    while began.elapsed() < wait {
        ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
        std::thread::sleep(Duration::from_millis(100).min(wait));
    }
    Ok(())
}

/// Sends the request from its own thread, so that a pause does not wait for the model.
fn post(api: &str, key: &str, body: &Value, stop: &AtomicBool) -> Result<(StatusCode, String)> {
    let request = client(PATIENCE)?
        .post(format!("{api}/chat/completions"))
        .bearer_auth(key)
        .json(body);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let answer = request
            .send()
            .map_err(|error| anyhow::anyhow!("OpenRouter non risponde: {}", error.without_url()))
            .and_then(|response| {
                let status = response.status();
                let mut text = String::new();
                response
                    .take(4_000_000)
                    .read_to_string(&mut text)
                    .context("Risposta di OpenRouter interrotta")?;
                Ok((status, text))
            });
        let _ = tx.send(answer);
    });
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(answer) => return answer,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                ensure!(!stop.load(Ordering::Relaxed), "Pausa richiesta");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("OpenRouter non risponde"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    /// Answers one request after the other and keeps the head and the body of each.
    fn server(answers: Vec<(u16, String)>) -> (String, mpsc::Receiver<(String, Value)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for (status, answer) in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                tx.send((head, serde_json::from_slice(&body).unwrap_or_default()))
                    .unwrap();
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
            }
        });
        (address, rx)
    }

    const SAID: &str =
        r#"{"choices":[{"message":{"content":"Un dubbio.\n"}}],"usage":{"total_tokens":120}}"#;
    const KEY: &str = "sk-or-v1-0123456789abcdef0123456789abcdef";

    #[test]
    fn a_busy_free_model_is_asked_again_and_only_free_models_are_asked() {
        let busy = r#"{"error":{"code":429,"message":"upstream busy"}}"#;
        let (api, seen) = server(vec![(429, busy.into()), (200, SAID.into())]);
        let stop = AtomicBool::new(false);
        let guest = Guest::default();
        let waits = [Duration::from_millis(5)];
        let answer = ask_at(&api, KEY, &guest, "Regole", "Chat", &waits, &stop).unwrap();
        assert_eq!(answer, ("Un dubbio.".to_owned(), 120));
        assert!(seen.recv().is_ok());
        let (head, body) = seen.recv().unwrap();
        assert!(
            head.contains(KEY) && !head.to_lowercase().contains("dueagenti"),
            "{head}"
        );
        assert_eq!(body["model"], MODELS[0]);
        assert_eq!(body["messages"][1]["content"], "Chat");
        assert_eq!(body["provider"]["max_price"]["prompt"], 0);

        let paid = Guest {
            enabled: true,
            model: "nvidia/nemotron-3-ultra-550b-a55b".into(),
        };
        let error = ask_at(&api, KEY, &paid, "", "", &waits, &stop).unwrap_err();
        assert!(error.to_string().contains("non è un modello gratuito"));
    }

    #[test]
    fn a_refusal_says_what_to_do_and_hides_the_key() {
        let policy = r#"{"error":{"message":"No endpoints found matching your data policy"}}"#;
        assert!(refusal(StatusCode::NOT_FOUND, policy).contains("settings/privacy"));
        let told = format!(r#"{{"error":{{"message":"bad key {KEY}"}}}}"#);
        let text = refusal(StatusCode::UNAUTHORIZED, &told);
        assert!(
            text.contains("non è valida") && !text.contains(KEY),
            "{text}"
        );
        let cut =
            r#"{"choices":[{"error":{"message":"provider fell"},"message":{"content":"mezza"}}]}"#;
        assert!(
            answer_in(cut)
                .unwrap_err()
                .to_string()
                .contains("provider fell")
        );
        assert!(answer_in(r#"{"choices":[{"message":{"content":" "}}]}"#).is_err());
    }

    #[test]
    fn a_pause_does_not_wait_for_the_model() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let began = Instant::now();
        let stop = AtomicBool::new(true);
        let error = ask_at(&api, KEY, &Guest::default(), "", "", &RETRIES, &stop).unwrap_err();
        assert!(error.to_string().contains("Pausa richiesta"));
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn the_list_keeps_free_models_that_read_a_long_chat() {
        let model = |id: &str, context: u64, kind: &str| json!({"id":id,"context_length":context,"architecture":{"output_modalities":[kind]}});
        let answer = json!({"data":[
            model("b/grande:free", 1_000_000, "text"),
            model("a/medio:free", 262_144, "text"),
            model("a/corto:free", 32_000, "text"),
            model("a/immagini:free", 262_144, "image"),
            model("a/pagato", 1_000_000, "text"),
        ]});
        assert_eq!(models_in(&answer), ["a/medio:free", "b/grande:free"]);
        let quota = quota_in(
            &json!({"data":{"free_model_daily_requests":{"used":12,"limit":50,"remaining":38}}}),
        )
        .unwrap();
        assert_eq!(quota.text(), "restano 38 richieste gratuite su 50 per oggi");
        assert_eq!(quota_in(&json!({"data":{}})), None);
    }

    #[test]
    fn the_key_is_kept_encrypted_and_can_be_removed() {
        test_storage();
        assert!(save_key("ciao").is_err());
        save_key(&format!(" {KEY}\n")).unwrap();
        assert!(has_key());
        assert_eq!(key().unwrap(), KEY);
        let file = fs::read(storage().unwrap().join("openrouter.key")).unwrap();
        assert!(!String::from_utf8_lossy(&file).contains("sk-or-"));
        save_key("").unwrap();
        assert!(!has_key() && key().is_err());
    }

    /// The real list of the models, which needs no key.
    #[test]
    #[ignore]
    fn the_real_list_has_the_default_model() {
        let models = models().unwrap();
        println!("{models:#?}");
        assert!(models.iter().any(|name| name == MODELS[0]));
    }
}
