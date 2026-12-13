//! «Collegamento telefono»: a small web server that lets the user's phone follow the chat of a
//! group and write to it through Tailscale. It listens only on this machine's Tailscale address,
//! never on every address, and refuses to start without one. The phone pairs once with a code
//! shown in the window and gets a token kept by its browser; every request for data without a
//! valid token gets 401. The tokens are never logged nor shown: only their hash is saved, in
//! `telefoni.json` beside the database, from which the window revokes them.
//!
//! The page is written by hand and built into the program: nothing is downloaded.

use crate::{
    chat_ui,
    engine::{self, Job, Status, chat, checkpoints::now_ms, phone as saved},
    live_ui,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// The port of the server, the same every time so that the page saved on the phone keeps working.
pub const PORT: u16 = 8790;
/// Turns sent when a chat opens, and with each request for earlier ones.
const PAGE: usize = 40;
mod messages;
/// Longest text of a turn sent to the phone.
const LONGEST: usize = 30_000;
/// Wrong codes before the code changes.
const WRONG: u32 = 5;
/// Connections served at once.
const AT_ONCE: usize = 32;

/// Whether an address is in Tailscale's range, 100.64.0.0/10.
pub fn tailnet(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// This machine's Tailscale address: the one the system would use to reach Tailscale's own
/// resolver, 100.100.100.100. Connecting a UDP socket sends nothing: it only picks the route.
pub fn tailscale() -> Result<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let route = socket.connect((Ipv4Addr::new(100, 100, 100, 100), 53));
    let local = route.and_then(|()| socket.local_addr());
    match local {
        Ok(SocketAddr::V4(address)) if tailnet(*address.ip()) => Ok(*address.ip()),
        _ => anyhow::bail!(
            "Tailscale non è attivo su questo computer: il collegamento telefono ascolta solo sull'indirizzo Tailscale"
        ),
    }
}

/// A random text of `length` letters and digits that are not mistaken for one another.
fn random(length: usize) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = vec![0_u8; length];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .expect("Generatore casuale del sistema non disponibile");
    // 256 is a multiple of 32: every letter is equally likely.
    bytes
        .iter()
        .map(|byte| LETTERS[usize::from(*byte) % LETTERS.len()] as char)
        .collect()
}

/// A new pairing code, as XXXXX-XXXXX: 50 random bits.
fn new_code() -> String {
    let code = random(10);
    format!("{}-{}", &code[..5], &code[5..])
}

/// A code as typed: capitals, without spaces and dashes.
fn plain(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Equal texts, compared in a time that does not depend on where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |diff, (x, y)| diff | (x ^ y))
            == 0
}

fn hash(token: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, token.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A paired phone. Only the hash of its token is kept.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    hash: String,
    pub paired_ms: u64,
    #[serde(default)]
    pub seen_ms: u64,
}

/// The file of the paired phones is written by one thread at a time.
static FILE: Mutex<()> = Mutex::new(());

fn file() -> Result<PathBuf> {
    Ok(engine::storage()?.join("telefoni.json"))
}

/// The paired phones, earliest first.
pub fn phones() -> Result<Vec<Phone>> {
    let path = file()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(serde_json::from_str(&text).context("telefoni.json non leggibile")?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

fn change(edit: impl FnOnce(&mut Vec<Phone>)) -> Result<()> {
    let _guard = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut list = phones()?;
    edit(&mut list);
    let path = file()?;
    let temporary = path.with_extension("json.nuovo");
    std::fs::write(&temporary, serde_json::to_string_pretty(&list)?)?;
    std::fs::rename(&temporary, &path)?;
    Ok(())
}

/// Takes the token of a phone away: its next request gets 401.
pub fn revoke(id: &str) -> Result<()> {
    change(|list| list.retain(|phone| phone.id != id))
}

/// Pairs a new phone and gives its token, which is shown only to it.
fn pair(name: &str) -> Result<String> {
    let token = random(43);
    let name: String = name.trim().chars().take(40).collect();
    let phone = Phone {
        id: random(8),
        name: if name.is_empty() {
            "Telefono".into()
        } else {
            name
        },
        hash: hash(&token),
        paired_ms: now_ms(),
        seen_ms: now_ms(),
    };
    change(|list| list.push(phone))?;
    Ok(token)
}

/// The phone of a token, noting when it was last seen at most once a minute.
fn phone_of(token: &str) -> Option<Phone> {
    let hashed = hash(token);
    let phone = phones()
        .ok()?
        .into_iter()
        .find(|phone| same(&phone.hash, &hashed))?;
    if now_ms().saturating_sub(phone.seen_ms) > 60_000 {
        let _ = change(|list| {
            if let Some(seen) = list.iter_mut().find(|seen| seen.id == phone.id) {
                seen.seen_ms = now_ms();
            }
        });
    }
    Some(phone)
}

/// The code to pair a phone and the wrong attempts made with it.
struct Pairing {
    code: String,
    wrong: u32,
}

/// The server at work. It stops when dropped.
pub struct Server {
    /// What to open on the phone, as http://100.64.0.2:8790.
    pub address: String,
    pairing: Arc<Mutex<Pairing>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Starts listening on the Tailscale address only.
    pub fn start() -> Result<Self> {
        let ip = tailscale()?;
        Self::on(ip, PORT)
    }

    fn on(ip: Ipv4Addr, port: u16) -> Result<Self> {
        let listener = TcpListener::bind((ip, port))
            .with_context(|| format!("Porta {port} non disponibile su {ip}"))?;
        listener.set_nonblocking(true)?;
        let address = format!("http://{ip}:{}", listener.local_addr()?.port());
        let pairing = Arc::new(Mutex::new(Pairing {
            code: new_code(),
            wrong: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (pairing, stop) = (pairing.clone(), stop.clone());
            thread::Builder::new()
                .name("collegamento-telefono".into())
                .spawn(move || serve(&listener, &pairing, &stop))?
        };
        Ok(Self {
            address,
            pairing,
            stop,
            thread: Some(thread),
        })
    }

    /// The code that pairs a phone now.
    pub fn code(&self) -> String {
        self.pairing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .code
            .clone()
    }

    /// Replaces the code: the old one no longer pairs.
    pub fn renew(&self) {
        let mut pairing = self.pairing.lock().unwrap_or_else(PoisonError::into_inner);
        pairing.code = new_code();
        pairing.wrong = 0;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(listener: &TcpListener, pairing: &Arc<Mutex<Pairing>>, stop: &AtomicBool) {
    static OPEN: AtomicUsize = AtomicUsize::new(0);
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                // Only machines of the tailnet reach this address; anything else is dropped.
                let IpAddr::V4(ip) = peer.ip() else { continue };
                if !tailnet(ip) || OPEN.load(Ordering::Relaxed) >= AT_ONCE {
                    continue;
                }
                OPEN.fetch_add(1, Ordering::Relaxed);
                let pairing = pairing.clone();
                let spawned = thread::Builder::new()
                    .name("richiesta-telefono".into())
                    .spawn(move || {
                        let _ = connection(stream, &pairing);
                        OPEN.fetch_sub(1, Ordering::Relaxed);
                    });
                if spawned.is_err() {
                    OPEN.fetch_sub(1, Ordering::Relaxed);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(_) => thread::sleep(Duration::from_millis(250)),
        }
    }
}

/// A request as the server reads it.
struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    token: Option<String>,
    body: Vec<u8>,
}

impl Request {
    fn param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut data = Vec::new();
    let mut buffer = [0_u8; 4096];
    let end = loop {
        if let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        if data.len() > 16 * 1024 {
            return None;
        }
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        data.extend_from_slice(&buffer[..read]);
    };
    let head = std::str::from_utf8(&data[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let target = first.next()?;
    let mut length = 0;
    let mut token = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            length = value.parse().ok()?;
        } else if name.eq_ignore_ascii_case("authorization") {
            token = value.strip_prefix("Bearer ").map(str::to_owned);
        }
    }
    if length > 64 * 1024 {
        return None;
    }
    let mut body = data[end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&buffer[..read]);
    }
    body.truncate(length);
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    Some(Request {
        method,
        path: path.to_owned(),
        query: url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect(),
        token,
        body,
    })
}

/// An answer: its status, type and body.
struct Answer {
    status: u16,
    kind: &'static str,
    body: Vec<u8>,
}

impl Answer {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            kind: "application/json; charset=utf-8",
            body: value.to_string().into_bytes(),
        }
    }

    fn error(status: u16, text: &str) -> Self {
        Self::json(status, &json!({ "errore": text }))
    }

    fn file(kind: &'static str, body: &[u8]) -> Self {
        Self {
            status: 200,
            kind,
            body: body.to_vec(),
        }
    }
}

fn connection(mut stream: TcpStream, pairing: &Mutex<Pairing>) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let answer = match read_request(&mut stream) {
        Some(request) => answer(&request, pairing),
        None => Answer::error(400, "Richiesta non valida"),
    };
    let reason = match answer.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self'; manifest-src 'self'; worker-src 'self'\r\nConnection: close\r\n\r\n",
        answer.status,
        answer.kind,
        answer.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&answer.body)?;
    stream.flush()
}

const INDEX: &str = include_str!("phone/index.html");
const STYLE: &str = include_str!("phone/app.css");
const SCRIPT: &str = include_str!("phone/app.js");
const COMPOSE: &str = include_str!("phone/compose.js");
const WORKER: &str = include_str!("phone/sw.js");
const MANIFEST: &str = include_str!("phone/manifest.webmanifest");

/// The page and its parts, open to anyone who reaches the address: they hold no data.
fn shell(path: &str) -> Option<Answer> {
    Some(match path {
        "/" | "/index.html" => Answer::file("text/html; charset=utf-8", INDEX.as_bytes()),
        "/app.css" => Answer::file("text/css; charset=utf-8", STYLE.as_bytes()),
        "/compose.js" => Answer::file("text/javascript; charset=utf-8", COMPOSE.as_bytes()),
        "/app.js" => Answer::file("text/javascript; charset=utf-8", SCRIPT.as_bytes()),
        "/sw.js" => Answer::file(
            "text/javascript; charset=utf-8",
            WORKER
                .replace("{{version}}", env!("CARGO_PKG_VERSION"))
                .as_bytes(),
        ),
        "/manifest.webmanifest" => Answer::file(
            "application/manifest+json; charset=utf-8",
            MANIFEST.as_bytes(),
        ),
        "/icona-192.png" => Answer::file("image/png", icon(192)),
        "/icona-512.png" => Answer::file("image/png", icon(512)),
        _ => return None,
    })
}

/// The icon of the page: two speech bubbles, drawn once for each size.
fn icon(size: u32) -> &'static [u8] {
    static SMALL: OnceLock<Vec<u8>> = OnceLock::new();
    static LARGE: OnceLock<Vec<u8>> = OnceLock::new();
    let cell = if size <= 192 { &SMALL } else { &LARGE };
    cell.get_or_init(|| {
        let s = size as f32;
        let bubbles = [
            (0.40, 0.42, 0.22, [190_u8, 150, 255]),
            (0.60, 0.58, 0.22, [100, 210, 200]),
        ];
        let image = image::RgbaImage::from_fn(size, size, |x, y| {
            let (x, y) = ((x as f32 + 0.5) / s, (y as f32 + 0.5) / s);
            let mut color = [20_u8, 29, 44];
            for (cx, cy, r, fill) in bubbles {
                let inside = (x - cx).powi(2) + (y - cy).powi(2) <= r * r;
                // Each bubble has a small tail below, toward its side.
                let tail = y > cy
                    && y < cy + r * 1.25
                    && (x - cx).abs() < (cy + r * 1.25 - y) * 0.5
                    && (x - (cx - r * 0.45)).abs() < r * 0.4;
                if inside || tail {
                    color = fill;
                }
            }
            image::Rgba([color[0], color[1], color[2], 255])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("Icona non codificata");
        png.into_inner()
    })
}

fn answer(request: &Request, pairing: &Mutex<Pairing>) -> Answer {
    if request.method == "GET"
        && let Some(answer) = shell(&request.path)
    {
        return answer;
    }
    if request.method == "POST" && request.path == "/api/abbina" {
        return pair_request(request, pairing);
    }
    let Some(phone) = request.token.as_deref().and_then(phone_of) else {
        return Answer::error(401, "Telefono non abbinato");
    };
    let result = match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/api/riunioni") => meetings(),
        ("GET", "/api/chat") => chat_of(request),
        ("GET", "/api/precedenti") => earlier(request),
        ("POST", "/api/scrivi") => messages::write(request, &phone),
        ("GET", "/api/piazza") => messages::read(request),
        ("POST", "/api/esci") => revoke(&phone.id).map(|()| json!({ "fatto": true })),
        ("GET" | "POST", _) => return Answer::error(404, "Indirizzo sconosciuto"),
        _ => return Answer::error(405, "Metodo non ammesso"),
    };
    match result {
        Ok(value) => Answer::json(200, &value),
        Err(error) => Answer::error(409, &format!("{error:#}")),
    }
}

fn pair_request(request: &Request, pairing: &Mutex<Pairing>) -> Answer {
    #[derive(Deserialize)]
    struct Asked {
        codice: String,
        #[serde(default)]
        nome: String,
    }
    let Ok(asked) = serde_json::from_slice::<Asked>(&request.body) else {
        return Answer::error(400, "Richiesta non valida");
    };
    let right = {
        let mut pairing = pairing.lock().unwrap_or_else(PoisonError::into_inner);
        let right = same(&plain(&asked.codice), &plain(&pairing.code));
        if !right {
            pairing.wrong += 1;
            if pairing.wrong >= WRONG {
                pairing.code = new_code();
                pairing.wrong = 0;
            }
        }
        right
    };
    if !right {
        // A slow answer makes guessing slower still.
        thread::sleep(Duration::from_secs(1));
        return Answer::error(401, "Codice sbagliato");
    }
    match pair(&asked.nome) {
        Ok(token) => Answer::json(200, &json!({ "gettone": token })),
        Err(error) => Answer::error(500, &format!("{error:#}")),
    }
}

/// Where a job stands, in a word.
fn condition(job: &Job) -> &'static str {
    match &job.status {
        Status::Completed => "conclusa",
        Status::Paused | Status::ReviewPending => "in pausa",
        Status::Working(_) if saved::running(&job.id).unwrap_or(false) => "in corso",
        Status::Working(_) => "ferma",
    }
}

/// The first line of a request, for a title.
fn title(prompt: &str) -> String {
    let line = prompt.trim().lines().next().unwrap_or_default();
    let mut title: String = line.chars().take(120).collect();
    if line.chars().count() > 120 || prompt.trim().lines().nth(1).is_some() {
        title.push('…');
    }
    title
}

fn meetings() -> Result<Value> {
    let listed = saved::jobs(30)?;
    Ok(json!({
        "riunioni": listed
            .iter()
            .map(|listed| {
                let job = &listed.job;
                json!({
                    "id": job.id,
                    "titolo": title(&job.prompt),
                    "modo": job.settings.mode.label(),
                    "cartella": saved::folder(job)
                        .and_then(|folder| Some(folder.file_name()?.to_string_lossy().into_owned())),
                    "condizione": condition(job),
                    "giro": live_ui::round(job),
                    "ms": listed.ms,
                    "gruppo": job.settings.mode.can_chat(),
                })
            })
            .collect::<Vec<_>>()
    }))
}

fn the_job(request: &Request) -> Result<Job> {
    let id = request.param("job").context("Manca la riunione")?;
    saved::job(id)?.context("Riunione non trovata")
}

/// A turn as the phone shows it.
fn turn(turn: &chat::Message) -> Value {
    let who = turn.agent.split(" · ").next().unwrap_or_default();
    let text = match turn.state {
        chat::State::Working => String::new(),
        chat::State::Interrupted => {
            "Turno interrotto: il processo che aspettava la risposta si è chiuso.".into()
        }
        chat::State::Done => chat::readable(turn).unwrap_or_else(|| turn.reply.clone()),
    };
    let long = text.chars().count() > LONGEST;
    let mut text: String = text.chars().take(LONGEST).collect();
    if long {
        text.push_str("\n\n[… il resto è nella chat completa sul computer …]");
    }
    let [r, g, b, _] = chat_ui::color(&turn.agent).to_array();
    json!({
        "seq": turn.seq,
        "chi": who,
        "agente": turn.agent,
        "modello": turn.model,
        "luogo": turn.place,
        "colore": format!("#{r:02x}{g:02x}{b:02x}"),
        "ms": turn.ms,
        "a": turn.recipient,
        "testo": text,
        "stato": match turn.state {
            chat::State::Done => "fatto",
            chat::State::Working => "in corso",
            chat::State::Interrupted => "interrotto",
        },
        "errore": turn.failed,
        "utente": turn.agent == chat::USER,
    })
}

/// How the job stands: its round, who speaks with which model, its tokens. The participants
/// come from the latest turn of each agent, which may be far back in a long meeting.
fn status(job: &Job) -> Result<Value> {
    let each = chat::latest_of_each(&job.id)?;
    let prompt: String = job.prompt.trim().chars().take(4_000).collect();
    Ok(json!({
        "id": job.id,
        "titolo": title(&job.prompt),
        "richiesta": prompt,
        "modo": job.settings.mode.label(),
        "giro": live_ui::round(job),
        "condizione": condition(job),
        "fase": job.status.label(),
        "esito_obiettivo": job.outcome_label(),
        "token_gpt": live_ui::count(job.total_gpt_tokens()),
        "token_mac": live_ui::count(job.local_tokens),
        "partecipanti": messages::participants(job, &each)?,
        "piazza": messages::metadata(job),
        "scrivibile": job.settings.mode.can_chat() && job.status != Status::Completed,
    }))
}

/// The latest turns of a job with its status, or the turns after `dopo` when the phone has the
/// rest: from the earliest turn still at work, so that it sees it finish.
fn chat_of(request: &Request) -> Result<Value> {
    let job = the_job(request)?;
    let latest = saved::before(&job.id, i64::MAX, PAGE)?;
    let turns = match request
        .param("dopo")
        .and_then(|after| after.parse::<i64>().ok())
    {
        Some(after) if latest.first().is_none_or(|first| first.seq <= after + 1) => latest
            .iter()
            .filter(|turn| turn.seq > after)
            .cloned()
            .collect(),
        Some(after) => chat::messages(&job.id, after)?,
        None => latest.clone(),
    };
    let first = latest.first().map_or(0, |turn| turn.seq);
    let earlier = !saved::before(&job.id, first, 1)?.is_empty();
    Ok(json!({
        "stato": status(&job)?,
        "voci": turns.iter().map(turn).collect::<Vec<_>>(),
        "precedenti": request.param("dopo").is_none() && earlier,
    }))
}

fn earlier(request: &Request) -> Result<Value> {
    let job = the_job(request)?;
    let before: i64 = request
        .param("prima")
        .and_then(|seq| seq.parse().ok())
        .context("Manca il punto da cui caricare")?;
    let turns = saved::before(&job.id, before, PAGE)?;
    let more = match turns.first() {
        Some(first) => !saved::before(&job.id, first.seq, 1)?.is_empty(),
        None => false,
    };
    Ok(json!({
        "voci": turns.iter().map(turn).collect::<Vec<_>>(),
        "precedenti": more,
    }))
}

/// `--telefono`: the server alone, without the window, until the process is stopped. The address
/// and the code go to the console and to `telefono.log` beside the database.
pub fn cli(args: Vec<String>) -> Result<()> {
    anyhow::ensure!(args.is_empty(), "Uso: --telefono");
    let server = Server::start()?;
    let line = format!(
        "{} · Collegamento telefono acceso su {} · codice di abbinamento {}",
        engine::suite::stamp(now_ms()),
        server.address,
        server.code()
    );
    println!("{line}");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(engine::storage()?.join("telefono.log"))
        .and_then(|mut log| writeln!(log, "{line}"));
    loop {
        thread::sleep(Duration::from_secs(3600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_of_the_tailnet() {
        assert!(tailnet(Ipv4Addr::new(100, 117, 0, 41)));
        assert!(tailnet(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(!tailnet(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!tailnet(Ipv4Addr::new(192, 168, 0, 104)));
        assert!(!tailnet(Ipv4Addr::LOCALHOST));
        let code = new_code();
        assert_eq!((code.len(), &code[5..6]), (11, "-"));
        assert!(same(
            &plain(&code.to_lowercase().replace('-', " ")),
            &plain(&code)
        ));
        assert!(!same("ABC", "ABD") && !same("AB", "ABC"));
    }

    /// Only the code pairs, and only a valid token reads; a revoked one no longer does. The test
    /// listens on the loopback address, where the server drops what does not come from the
    /// tailnet: so the requests are answered by calling `answer` directly.
    #[test]
    fn a_phone_pairs_reads_and_is_revoked() {
        engine::test_storage();
        let pairing = Mutex::new(Pairing {
            code: "ABCDE-FGHJK".into(),
            wrong: 0,
        });
        let request = |method: &str, path: &str, token: Option<&str>, body: &str| Request {
            method: method.into(),
            path: path.into(),
            query: Vec::new(),
            token: token.map(str::to_owned),
            body: body.as_bytes().to_vec(),
        };
        assert_eq!(answer(&request("GET", "/", None, ""), &pairing).status, 200);
        assert_eq!(
            answer(&request("GET", "/icona-192.png", None, ""), &pairing).status,
            200
        );
        assert_eq!(
            answer(&request("GET", "/api/riunioni", None, ""), &pairing).status,
            401
        );
        assert_eq!(
            answer(&request("GET", "/segreto", None, ""), &pairing).status,
            401
        );
        assert_eq!(
            answer(
                &request("GET", "/api/riunioni", Some("inventato"), ""),
                &pairing
            )
            .status,
            401
        );
        let wrong = answer(
            &request("POST", "/api/abbina", None, r#"{"codice":"ZZZZZ-ZZZZZ"}"#),
            &pairing,
        );
        assert_eq!(wrong.status, 401);
        let paired = answer(
            &request(
                "POST",
                "/api/abbina",
                None,
                r#"{"codice":"abcde fghjk","nome":"Pixel di prova"}"#,
            ),
            &pairing,
        );
        assert_eq!(paired.status, 200);
        let token = serde_json::from_slice::<Value>(&paired.body).unwrap()["gettone"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            !std::fs::read_to_string(file().unwrap())
                .unwrap()
                .contains(&token)
        );
        let listed = answer(&request("GET", "/api/riunioni", Some(&token), ""), &pairing);
        assert_eq!(
            listed.status,
            200,
            "{}",
            String::from_utf8_lossy(&listed.body)
        );
        let mine = phones()
            .unwrap()
            .into_iter()
            .find(|phone| phone.name == "Pixel di prova")
            .unwrap();
        revoke(&mine.id).unwrap();
        assert_eq!(
            answer(&request("GET", "/api/riunioni", Some(&token), ""), &pairing).status,
            401
        );
    }

    /// Five wrong codes change the code.
    #[test]
    fn guessing_changes_the_code() {
        let pairing = Mutex::new(Pairing {
            code: "ABCDE-FGHJK".into(),
            wrong: WRONG - 1,
        });
        let request = Request {
            method: "POST".into(),
            path: "/api/abbina".into(),
            query: Vec::new(),
            token: None,
            body: br#"{"codice":"ZZZZZ"}"#.to_vec(),
        };
        assert_eq!(answer(&request, &pairing).status, 401);
        assert_ne!(pairing.lock().unwrap().code, "ABCDE-FGHJK");
    }

    /// The server reads real requests from the network and drops those from outside the tailnet.
    #[test]
    fn the_server_drops_what_is_not_from_the_tailnet() {
        let server = Server::on(Ipv4Addr::LOCALHOST, 0).unwrap();
        let mut stream = TcpStream::connect(server.address.trim_start_matches("http://")).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let _ = stream.write_all(b"GET / HTTP/1.1\r\n\r\n");
        let mut text = Vec::new();
        let _ = stream.read_to_end(&mut text);
        assert!(text.is_empty());
    }
}
