use anyhow::{Context, Result, ensure};
use reqwest::{
    StatusCode,
    blocking::{Client, RequestBuilder, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{process::Command, time::Duration};

pub const BASE: &str = "http://127.0.0.1:8007/v1";
pub const QWEN: &str = "qwen3.8-flash-next";

#[derive(Clone, Debug, Deserialize)]
pub struct LocalModel {
    pub id: String,
    pub display_name: Option<String>,
    pub meta: Option<ModelMetadata>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ModelMetadata {
    pub n_ctx: Option<usize>,
}

impl LocalModel {
    pub fn context_window(&self) -> Option<usize> {
        self.meta.as_ref()?.n_ctx.filter(|&window| window >= 1024)
    }
}

/// The address a job leaves when it switches the Mac off, such as the scientific comparison.
pub fn disabled_base(base: &str) -> bool {
    base.trim().trim_end_matches('/').trim_end_matches("/v1") == "http://127.0.0.1:1"
}

/// The model to use on the Mac: the saved one if the Mac serves it, otherwise the first it serves.
pub fn served_model<'a>(saved: &str, catalog: &'a [LocalModel]) -> Option<&'a str> {
    catalog
        .iter()
        .find(|model| model.id == saved)
        .or_else(|| catalog.first())
        .map(|model| model.id.as_str())
}

#[derive(Clone)]
pub struct LocalContext {
    output_cap: Option<usize>,
    pub declared: Option<usize>,
    prompt_overhead: usize,
}

impl LocalContext {
    pub fn new(declared: Option<usize>) -> Self {
        Self {
            declared,
            output_cap: None,
            prompt_overhead: 64,
        }
    }

    pub fn window(&self) -> usize {
        self.declared.unwrap_or(8192)
    }

    /// A quarter of the window, with no fixed ceiling: a truncated reply is an empty reply.
    pub fn max_output(&self) -> usize {
        (self.window() / 4).min(self.output_cap.unwrap_or(usize::MAX))
    }
    pub fn cap_output(&mut self, limit: usize) -> Result<()> {
        ensure!(limit >= 16, "Limite output insufficiente");
        self.output_cap = Some(limit.min(self.max_output()));
        Ok(())
    }

    /// How long a reply may take. It grows with the allowed length, assuming at least 20 tokens
    /// per second, so that only a server that stopped answering hits it.
    fn reply_timeout(&self) -> Duration {
        Duration::from_secs((self.max_output() as u64 / 20).max(900))
    }

    /// The tokens a conversation may take: the window less the reply and a margin.
    pub fn input_budget(&self) -> usize {
        self.window()
            .saturating_sub(self.max_output())
            .saturating_sub((self.window() / 16).clamp(256, 2048))
    }

    pub fn estimate(&self, messages: &[Value]) -> usize {
        self.prompt_overhead + Self::estimate_text(messages)
    }

    fn estimate_text(messages: &[Value]) -> usize {
        messages
            .iter()
            .map(|entry| {
                12 + entry["content"].as_str().map_or_else(
                    || entry.to_string().len().div_ceil(3),
                    |text| text.len().div_ceil(3),
                )
            })
            .sum::<usize>()
    }

    pub fn compact(&self, messages: &mut Vec<Value>) -> Result<usize> {
        let mut removed = 0;
        while self.estimate(messages) > self.input_budget() && messages.len() >= 6 {
            // Preserve the system prompt, the current job state and the newest tool exchange.
            ensure!(
                messages[2]["role"] == "assistant" && messages[3]["role"] == "user",
                "La cronologia non contiene una coppia azione/esito da compattare"
            );
            messages.drain(2..4);
            removed += 1;
        }
        self.ensure_fits(messages)?;
        Ok(removed)
    }

    fn ensure_fits(&self, messages: &[Value]) -> Result<()> {
        ensure!(
            self.estimate(messages) <= self.input_budget(),
            "Contesto locale insufficiente: ~{} token di input, budget {} dopo la riserva di risposta. Riduci l’input o scegli un modello con un contesto maggiore.",
            self.estimate(messages),
            self.input_budget()
        );
        Ok(())
    }

    fn observe(&mut self, messages: &[Value], prompt_tokens: usize) {
        self.prompt_overhead = self
            .prompt_overhead
            .max(prompt_tokens.saturating_sub(Self::estimate_text(messages)));
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    fn conversation(pairs: usize, tool_size: usize) -> Vec<Value> {
        let mut messages = vec![
            json!({"role":"system","content":"Regole degli strumenti"}),
            json!({"role":"user","content":"Incarico originale, direttiva GPT e prove recenti"}),
        ];
        for i in 0..pairs {
            messages.push(json!({"role":"assistant","content":format!("azione {i}")}));
            messages.push(
                json!({"role":"user","content":format!("esito {i}: {}", "x".repeat(tool_size))}),
            );
        }
        messages
    }

    #[test]
    fn compact_depends_on_selected_model_and_preserves_recent_evidence() {
        let full = conversation(16, 15000);
        let mut small = full.clone();
        let mut larger = full.clone();
        let mut largest = full.clone();
        assert!(LocalContext::new(Some(65536)).compact(&mut small).unwrap() > 0);
        assert_eq!(
            LocalContext::new(Some(131072))
                .compact(&mut larger)
                .unwrap(),
            0
        );
        assert_eq!(
            LocalContext::new(Some(262144))
                .compact(&mut largest)
                .unwrap(),
            0
        );
        assert_eq!(&small[..2], &full[..2]);
        assert_eq!(&small[small.len() - 2..], &full[full.len() - 2..]);
        assert_eq!(small.len() % 2, 0);
    }

    #[test]
    fn fallback_and_oversized_pinned_state_are_explicit() {
        let budget = LocalContext::new(None);
        assert_eq!((budget.window(), budget.max_output()), (8192, 2048));
        let mut messages = conversation(8, 5400);
        assert!(budget.compact(&mut messages).unwrap() > 0);
        let mut pinned = vec![
            json!({"role":"system","content":"x".repeat(30000)}),
            json!({"role":"user","content":"Incarico"} ),
        ];
        assert!(budget.compact(&mut pinned).is_err());
        assert_eq!(pinned.len(), 2);
    }

    #[test]
    fn the_mac_switched_off_by_a_job_is_found_again_with_the_model_it_serves() {
        assert!(disabled_base("http://127.0.0.1:1"));
        assert!(disabled_base("http://127.0.0.1:1/v1/"));
        assert!(!disabled_base(BASE));
        let catalog: Vec<LocalModel> =
            serde_json::from_value(json!([{"id":"qwen4-35b-a3b"},{"id":"altro"}])).unwrap();
        assert_eq!(served_model("altro", &catalog), Some("altro"));
        assert_eq!(served_model("DISATTIVATO", &catalog), Some("qwen4-35b-a3b"));
        assert_eq!(served_model("DISATTIVATO", &[]), None);
    }

    #[test]
    fn the_mac_answers_with_a_quarter_of_its_context() {
        assert_eq!(LocalContext::new(Some(262_144)).max_output(), 65_536);
        assert_eq!(LocalContext::new(Some(65_536)).max_output(), 16_384);
    }

    #[test]
    fn counts_only_reported_usage_and_falls_back_to_complete_component_counts() {
        assert_eq!(
            usage_total(&json!({"total_tokens":31,"prompt_tokens":12,"completion_tokens":15})),
            Some(31)
        );
        assert_eq!(
            usage_total(&json!({"prompt_tokens":12,"completion_tokens":15})),
            Some(27)
        );
        assert_eq!(
            usage_total(&json!({"total_tokens":0,"prompt_tokens":12,"completion_tokens":15})),
            Some(27)
        );
        assert_eq!(usage_total(&json!({"prompt_tokens":12})), None);
        assert_eq!(usage_total(&Value::Null), None);
    }

    #[test]
    fn excludes_reasoning_and_truncated_output_from_executable_actions() {
        let response = json!({"choices":[{"finish_reason":"stop","message":{
            "content":"<think>Investigate before using tools</think>\nFINISH result.txt",
            "reasoning_content":"private working text"
        }}]});
        assert_eq!(final_content(&response), "FINISH result.txt");
        let mut truncated = response;
        truncated["choices"][0]["finish_reason"] = json!("length");
        assert!(final_content(&truncated).is_empty());
    }
}

pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(240))
        .no_proxy()
        .build()?)
}

/// The waits before trying again a request that the Mac did not take: a gap in Tailscale or a
/// server that restarts lasts seconds or a minute, and must not pause a job of an hour.
const RETRY_WAITS: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

/// Sends a request to the Mac and sends it again after each of `waits` while the Mac does not take
/// the connection, or answers that it is not ready, as while it loads the model. Any other answer
/// or error comes back at once: a request the Mac took may have run, and a reply that is too slow
/// would be as slow again.
fn send_patiently(request: RequestBuilder, waits: &[Duration]) -> Result<Response> {
    let mut left = waits.iter();
    loop {
        let outcome = request
            .try_clone()
            .context("Richiesta a Qwen non ripetibile")?
            .send();
        let unavailable = match &outcome {
            Err(error) => error.is_connect(),
            Ok(response) => response.status() == StatusCode::SERVICE_UNAVAILABLE,
        };
        match left.next() {
            Some(wait) if unavailable => std::thread::sleep(*wait),
            _ => {
                let tries = waits.len() - left.len();
                return outcome.with_context(|| {
                    if unavailable && tries > 0 {
                        let seconds: u64 = waits.iter().map(Duration::as_secs).sum();
                        format!(
                            "Connessione a Qwen interrotta, anche dopo {tries} nuovi tentativi in circa {seconds} s"
                        )
                    } else {
                        "Connessione a Qwen interrotta".into()
                    }
                });
            }
        }
    }
}

pub fn catalog(base: &str) -> Result<Vec<LocalModel>> {
    crate::engine::piazza::simulation::real_access()?;
    #[derive(Deserialize)]
    struct Catalog {
        data: Vec<LocalModel>,
    }
    Ok(client()?
        .get(format!("{}/models", base.trim_end_matches('/')))
        .timeout(Duration::from_secs(12))
        .send()
        .context("Mac irraggiungibile. Controlla Tailscale e l’indirizzo.")?
        .error_for_status()?
        .json::<Catalog>()
        .context("Catalogo dei modelli incompatibile")?
        .data)
}

pub fn generate(
    client: &Client,
    base: &str,
    model: &str,
    context: &mut LocalContext,
    messages: &[Value],
) -> Result<(String, u64)> {
    let (content, tokens) = generate_reply(client, base, model, context, messages)?;
    ensure!(
        !content.trim().is_empty(),
        "Qwen ha restituito una risposta vuota"
    );
    Ok((content, tokens))
}

pub fn generate_reply(
    client: &Client,
    base: &str,
    model: &str,
    context: &mut LocalContext,
    messages: &[Value],
) -> Result<(String, u64)> {
    crate::engine::piazza::simulation::real_access()?;
    context.ensure_fits(messages)?;
    let request = client
        .post(format!("{}/chat/completions", base.trim_end_matches('/')))
        .timeout(context.reply_timeout())
        .json(
            &json!({"model":model,"messages":messages,"stream":false,"max_tokens":context.max_output(),
            "temperature":0.2,"reasoning_effort":"xhigh",
            "chat_template_kwargs":{"enable_thinking":true,"reasoning_effort":"xhigh"}}),
        );
    let response: Value = send_patiently(request, &RETRY_WAITS)?
        .error_for_status()?
        .json()?;
    if let Some(tokens) = response["usage"]["prompt_tokens"].as_u64() {
        context.observe(messages, tokens as usize);
    }
    let content = final_content(&response);
    Ok((
        content.to_owned(),
        usage_total(&response["usage"]).unwrap_or_default(),
    ))
}

/// Asks the model to call a declared function. DueAgenti normally uses one JSON action per turn;
/// this probe verifies native tool calling separately. Returns the first call as (name, arguments)
/// together with the reported tokens.
pub fn native_tool_call(
    client: &Client,
    base: &str,
    model: &str,
    context: &LocalContext,
    request: &str,
) -> Result<(Option<(String, Value)>, u64)> {
    let request = client
        .post(format!("{}/chat/completions", base.trim_end_matches('/')))
        .timeout(Duration::from_secs(900))
        .json(&json!({
            "model": model,
            "messages": [{"role":"user","content":request}],
            "tools": [{"type":"function","function":{
                "name":"read_file",
                "description":"Read a UTF-8 text file in the workspace",
                "parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}
            }}],
            "tool_choice": "auto",
            "stream": false,
            "max_tokens": context.max_output(),
            "temperature": 0.2,
            "reasoning_effort": "xhigh",
            "chat_template_kwargs": {"enable_thinking":true,"reasoning_effort":"xhigh"}
        }));
    let response: Value = send_patiently(request, &RETRY_WAITS)?
        .error_for_status()?
        .json()?;
    let call = response
        .pointer("/choices/0/message/tool_calls/0/function")
        .and_then(|function| {
            let name = function["name"].as_str()?.to_owned();
            let arguments = match &function["arguments"] {
                Value::String(text) => serde_json::from_str(text).ok()?,
                other => other.clone(),
            };
            Some((name, arguments))
        });
    Ok((call, usage_total(&response["usage"]).unwrap_or_default()))
}

fn final_content(response: &Value) -> &str {
    if response
        .pointer("/choices/0/finish_reason")
        .and_then(Value::as_str)
        == Some("length")
    {
        return "";
    }
    let content = response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if content.starts_with("<think>") {
        return content
            .split_once("</think>")
            .map_or("", |(_, answer)| answer.trim());
    }
    content
}

fn usage_total(usage: &Value) -> Option<u64> {
    let total = usage["total_tokens"].as_u64();
    if total.is_some_and(|count| count > 0) {
        return total;
    }
    let components = usage["prompt_tokens"]
        .as_u64()
        .zip(usage["completion_tokens"].as_u64());
    components
        .and_then(|(input, output)| input.checked_add(output))
        .or(total)
}

pub fn hidden(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env_remove("DUEAGENTI_IMAGE_API_KEY");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    /// A port where nothing listens yet.
    fn free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    /// Opens `port` after `delay` and answers one request with each status of `statuses`.
    fn server_later(port: u16, delay: Duration, statuses: Vec<u16>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
            for status in statuses {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                reader
                    .by_ref()
                    .take(length)
                    .read_to_end(&mut Vec::new())
                    .unwrap();
                let body = format!("{{\"status\":{status}}}");
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        })
    }

    #[test]
    fn a_mac_that_comes_back_gets_the_request_again() {
        let port = free_port();
        // Refused while the server is down, then 503 while it loads the model, then the answer.
        let server = server_later(port, Duration::from_millis(600), vec![503, 200]);
        let request = client()
            .unwrap()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&json!({"model":"prova"}));
        let started = Instant::now();
        let response = send_patiently(request, &[Duration::from_millis(250); 8]).unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().unwrap(), json!({"status":200}));
        assert!(started.elapsed() >= Duration::from_millis(600));
        server.join().unwrap();
    }

    #[test]
    fn a_mac_that_stays_away_pauses_the_job_after_the_waits() {
        let port = free_port();
        let request = client()
            .unwrap()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&json!({"model":"prova"}));
        let error = send_patiently(request, &[Duration::from_millis(50); 2]).unwrap_err();
        assert!(
            format!("{error:#}")
                .starts_with("Connessione a Qwen interrotta, anche dopo 2 nuovi tentativi"),
            "{error:#}"
        );
        // Other answers come back at once, to be read as before.
        let server = server_later(port, Duration::ZERO, vec![500]);
        std::thread::sleep(Duration::from_millis(200));
        let request = client()
            .unwrap()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&json!({"model":"prova"}));
        let started = Instant::now();
        let response = send_patiently(request, &[Duration::from_secs(5); 3]).unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(started.elapsed() < Duration::from_secs(5));
        server.join().unwrap();
    }
}

#[cfg(test)]
mod capped_request_tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };
    #[test]
    fn an_explicit_local_cap_reaches_the_actual_loopback_http_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut data = vec![];
            let mut buffer = [0; 4096];
            let mut target = None;
            loop {
                let count = stream.read(&mut buffer).unwrap();
                assert!(count > 0);
                data.extend_from_slice(&buffer[..count]);
                if target.is_none()
                    && let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let header = String::from_utf8_lossy(&data[..end]).to_lowercase();
                    let length = header
                        .lines()
                        .find_map(|s| s.strip_prefix("content-length:"))
                        .unwrap()
                        .trim()
                        .parse::<usize>()
                        .unwrap();
                    target = Some((end + 4, length));
                }
                if let Some((start, length)) = target
                    && data.len() >= start + length
                {
                    let request: Value =
                        serde_json::from_slice(&data[start..start + length]).unwrap();
                    let body=json!({"choices":[{"message":{"content":"synthetic response"},"finish_reason":"stop"}],"usage":{"prompt_tokens":4,"completion_tokens":9,"total_tokens":13}}).to_string();
                    write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                    return request;
                }
                assert!(data.len() < 64 * 1024);
            }
        });
        let mut context = LocalContext::new(Some(32768));
        context.cap_output(64).unwrap();
        let result = generate_reply(
            &client().unwrap(),
            &format!("http://{address}/v1"),
            "fixture-only",
            &mut context,
            &[json!({"role":"user","content":"Only a fixture"})],
        )
        .unwrap();
        assert_eq!(result.0, "synthetic response");
        let request = server.join().unwrap();
        assert_eq!(request["max_tokens"], 64);
        assert_eq!(request["reasoning_effort"], "xhigh");
        assert_eq!(request["model"], "fixture-only");
    }
}
