//! The research tools of the group's voices and the library they share. A voice searches papers on
//! arXiv and Semantic Scholar together, reads a paper or a page by sections, and finds who cites a
//! paper. Everything opened enters the library of the job with what was read of it, so that the
//! report can tell a source read in full from one only seen among the results.

use super::*;
use scraper::{ElementRef, Html, Node};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What a voice reads of one lookup.
pub const LOOKUP_CHARS: usize = 12_000;
/// The sources a library keeps: the ones only seen among the results go first.
const KEPT: usize = 400;
/// The most bytes read of a page: the HTML of a long paper, with its formulas, fits.
const PAGE_BYTES: u64 = 8_000_000;
const AGENT: &str = "DueAgenti/0.1 (desktop research)";

/// How much of a source the group has read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Depth {
    /// It came up in a search or among the citations, with at most the start of its abstract.
    #[default]
    Seen,
    /// Only its abstract could be opened.
    Abstract,
    /// Its text was opened: `sections` says where.
    Text,
}

/// A source of the group: a paper, under its arXiv number, or a page, under its address.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Source {
    pub key: String,
    pub title: String,
    pub depth: Depth,
    pub sections: Vec<String>,
}

impl Source {
    /// The source and what was read of it, in one line.
    pub fn line(&self) -> String {
        let read = match self.depth {
            Depth::Seen => "vista solo fra i risultati di una ricerca".to_owned(),
            Depth::Abstract => "letto solo l'abstract".to_owned(),
            Depth::Text => format!("testo aperto: {}", self.sections.join("; ")),
        };
        format!("{} · {} · {read}", self.key, self.title)
    }
}

/// Adds what was just read to the library.
pub fn record(library: &mut Vec<Source>, found: Source) {
    if let Some(known) = library.iter_mut().find(|source| source.key == found.key) {
        known.depth = known.depth.max(found.depth);
        if known.title.is_empty() {
            known.title = found.title;
        }
        for section in found.sections {
            if !known.sections.contains(&section) && known.sections.len() < 24 {
                known.sections.push(section);
            }
        }
        return;
    }
    if library.len() >= KEPT {
        let oldest = library
            .iter()
            .position(|source| source.depth == Depth::Seen)
            .unwrap_or(0);
        library.remove(oldest);
    }
    library.push(found);
}

/// The addresses of a web search, as it returns them.
pub fn results(text: &str) -> Vec<Source> {
    serde_json::from_str::<Vec<Value>>(text)
        .unwrap_or_default()
        .iter()
        .filter_map(|found| {
            Some(Source {
                key: key_of(found["url"].as_str()?),
                title: spaced(found["titolo"].as_str().unwrap_or_default()),
                ..Source::default()
            })
        })
        .collect()
}

/// The sources the group has opened, for the prompts.
pub fn opened(library: &[Source]) -> String {
    library
        .iter()
        .filter(|source| source.depth > Depth::Seen)
        .map(|source| format!("- {}", source.line()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The sources that a text cites, each once, with their entry of the library when there is one.
pub fn cited(text: &str, library: &[Source]) -> Vec<(String, Option<Source>)> {
    static CITED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?:https://|gitea:)[^\s<>()\[\]{}'`|]+|(?i:arxiv:)\s?\d{4}\.\d{4,5}(?:v\d+)?",
        )
        .unwrap()
    });
    let mut found: Vec<(String, Option<Source>)> = Vec::new();
    for cited in CITED.find_iter(text) {
        let key = key_of(
            cited
                .as_str()
                .trim_end_matches(['.', ',', ';', ':', '»', '"', '”', '*', '_']),
        );
        if !found.iter().any(|(known, _)| *known == key) {
            let source = library
                .iter()
                .find(|source| same(&key, &source.key))
                .cloned();
            found.push((key, source));
        }
    }
    found
}

/// Whether a citation names a source: the owner of a Gitea repository and the commit may be left
/// out, but a different commit is another version of the file.
fn same(cited: &str, known: &str) -> bool {
    let (Some(cited), Some(known)) = (cited.strip_prefix("gitea:"), known.strip_prefix("gitea:"))
    else {
        return cited == known;
    };
    let split = |text: &str| {
        text.rsplit_once('@').map_or_else(
            || (text.to_lowercase(), String::new()),
            |(path, at)| (path.to_lowercase(), at.to_lowercase()),
        )
    };
    let ((cited, a), (known, b)) = (split(cited), split(known));
    let path = cited == known
        || known
            .split_once('/')
            .is_some_and(|(_, without_owner)| without_owner == cited);
    path && (a.is_empty() || b.is_empty() || a.starts_with(&b) || b.starts_with(&a))
}

/// The arXiv number in an address or a reference, without its version.
fn arxiv_id(text: &str) -> Option<String> {
    static ID: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^(?:arxiv:\s?|https?://(?:www\.|export\.)?arxiv\.org/(?:abs|pdf|html)/|https?://(?:ar5iv\.labs\.arxiv\.org|ar5iv\.org|alphaxiv\.org)/(?:html|abs)/)?(\d{4}\.\d{4,5}|[a-z-]+(?:\.[a-z]{2})?/\d{7})(?:v\d+)?(?:\.pdf)?/?(?:[#?].*)?$",
        )
        .unwrap()
    });
    ID.captures(text.trim()).map(|found| found[1].to_owned())
}

/// The name of a source in the library: every address of the same paper is the same source.
fn key_of(target: &str) -> String {
    match arxiv_id(target) {
        Some(id) => format!("https://arxiv.org/abs/{id}"),
        None => target
            .split('#')
            .next()
            .unwrap_or(target)
            .trim_end_matches('/')
            .to_owned(),
    }
}

/// The request inside the tool call that Qwen4 writes by habit, as the plain line DueAgenti asks
/// for: `<tool_call><function=READ><parameter=target>arXiv:1</parameter>…` is `READ arXiv:1`. The
/// values follow the name in their order, whatever the parameters are called. Of more calls
/// together, the first counts.
pub fn unwrapped(answer: &str) -> Option<String> {
    static TAGS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"</?(?:tool_call|function|parameter)>?").unwrap());
    static NAMED: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?s)^\s*[a-z_]+\s*>(.*)$").unwrap());
    let text = answer.trim();
    if !text.starts_with("<tool_call") && !text.starts_with("<function") {
        return None;
    }
    let clean = |text: &str| {
        spaced(&TAGS.replace_all(text, " "))
            .trim_matches(['<', '>', ' '])
            .to_owned()
    };
    let (name, values) = match text.split("<function=").nth(1) {
        Some(call) => {
            let call = call.split("</function>").next().unwrap_or(call);
            let mut parts = call.split("<parameter=");
            let name = clean(parts.next()?);
            let values = parts
                .map(|part| match NAMED.captures(part) {
                    Some(value) => clean(&value[1]),
                    None => clean(part),
                })
                .collect::<Vec<_>>();
            (name, values)
        }
        None => {
            let call = &text[text.find('{')?..];
            let call = serde_json::Deserializer::from_str(call)
                .into_iter::<Value>()
                .next()?
                .ok()?;
            let values = call["arguments"]
                .as_object()?
                .values()
                .map(|value| {
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned)
                })
                .collect();
            (call["name"].as_str()?.to_owned(), values)
        }
    };
    let (verb, rest) = name.split_once([' ', '>']).unwrap_or((name.as_str(), ""));
    let values = std::iter::once(rest.trim().to_owned())
        .chain(values)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    Some(format!("{} {values}", verb.to_uppercase()))
}

/// What a voice asks for, in one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// `PAPERS terms`
    Papers(String),
    /// `READ arXiv:2202.05262 | section | part`, or a file of the workspace; `FETCH https://…`
    /// reads a page in the same way.
    Read {
        target: String,
        section: String,
        part: usize,
    },
    /// `CITES arXiv:2202.05262`
    Cites(String),
}

impl Lookup {
    pub fn parse(answer: &str) -> Option<Self> {
        let line = answer.trim();
        if line.contains('\n') {
            return None;
        }
        let (verb, rest) = line.split_once(' ')?;
        let rest = rest.trim();
        if rest.is_empty() {
            return None;
        }
        match verb {
            "PAPERS" => Some(Self::Papers(rest.into())),
            "CITES" => arxiv_id(rest).map(Self::Cites),
            "READ" | "FETCH" => {
                let mut fields = rest.split('|').map(str::trim);
                let target = fields.next()?.to_owned();
                let section = fields.next().unwrap_or_default().to_owned();
                let part = match fields.next() {
                    Some(part) => part.parse().ok().filter(|part| *part > 0)?,
                    None => 1,
                };
                // An address has no spaces: what follows one is a comment, not a page.
                if target.is_empty() || (target.contains("://") && target.contains(' ')) {
                    return None;
                }
                Some(Self::Read {
                    target,
                    section,
                    part,
                })
            }
            _ => None,
        }
    }

    /// The request in plain words, as the chats show it.
    pub fn readable(&self) -> String {
        match self {
            Self::Papers(terms) => format!("Cerca paper: «{terms}»"),
            Self::Cites(id) => format!("Cerca chi cita arXiv:{id}"),
            Self::Read {
                target,
                section,
                part,
            } => {
                let mut text = format!("Legge {target}");
                if !section.is_empty() {
                    text.push_str(&format!(", sezione «{section}»"));
                }
                if *part > 1 {
                    text.push_str(&format!(", parte {part}"));
                }
                text
            }
        }
    }

    /// Runs the request; the sources it touched come with the text for the voice.
    pub fn run(&self, root: &Path) -> Result<(String, Vec<Source>)> {
        match self {
            Self::Papers(terms) => papers(terms),
            Self::Cites(id) => citations(id),
            Self::Read {
                target,
                section,
                part,
            } => read(root, target, section, *part),
        }
    }
}

/// One heading of a page with the text under it, up to the next heading.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Section {
    level: u8,
    heading: String,
    text: String,
}

/// A page or a paper, by sections.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    title: String,
    sections: Vec<Section>,
    /// The links of the text, with their words.
    links: Vec<(String, String)>,
    /// Only the abstract of the paper could be opened.
    abstract_only: bool,
}

impl Page {
    /// The text of an HTML page in reading order: headings open the sections, lists and tables
    /// keep their shape, formulas become LaTeX, and menus and scripts stay out.
    pub fn from_html(source: &str, base: Option<&url::Url>) -> Self {
        let html = Html::parse_document(source);
        let first = |selector: &str| {
            let selector = scraper::Selector::parse(selector).unwrap();
            html.select(&selector).next()
        };
        let title = first("title")
            .map(|element| spaced(&element.text().collect::<String>()))
            .unwrap_or_default();
        let mut page = Self {
            title,
            sections: vec![Section::default()],
            ..Self::default()
        };
        // The main part of the page, when it is marked and is not an empty shell.
        let main = ["article", "main", "[role=main]", "body"]
            .into_iter()
            .filter_map(first)
            .find(|element| element.text().map(str::len).sum::<usize>() > 400)
            .or_else(|| first("body"));
        if let Some(main) = main {
            page.walk(main, base);
        }
        page.tidy();
        page
    }

    /// A Markdown or text file, with its `#` headings.
    pub fn from_text(title: &str, source: &str) -> Self {
        let mut page = Self {
            title: title.into(),
            sections: vec![Section::default()],
            ..Self::default()
        };
        let mut code = false;
        for line in source.lines() {
            code ^= line.trim_start().starts_with("```");
            let level = line.bytes().take_while(|byte| *byte == b'#').count();
            if !code && (1..=6).contains(&level) && line[level..].starts_with(' ') {
                page.sections.push(Section {
                    level: level as u8,
                    heading: line[level..].trim().into(),
                    text: String::new(),
                });
            } else if let Some(section) = page.sections.last_mut() {
                section.text.push_str(line);
                section.text.push('\n');
            }
        }
        page.tidy();
        page
    }

    fn push(&mut self, text: &str) {
        if let Some(section) = self.sections.last_mut() {
            section.text.push_str(text);
        }
    }

    fn walk(&mut self, element: ElementRef, base: Option<&url::Url>) {
        for child in element.children() {
            if let Node::Text(text) = child.value() {
                // The line breaks of the source are spaces on the page.
                let text: String = text
                    .chars()
                    .map(|c| if c.is_whitespace() { ' ' } else { c })
                    .collect();
                self.push(&text);
                continue;
            }
            let Some(child) = ElementRef::wrap(child) else {
                continue;
            };
            let tag = child.value().name();
            match tag {
                "script" | "style" | "noscript" | "template" | "svg" | "nav" | "footer"
                | "button" | "form" | "select" | "iframe" | "head" => {}
                "math" => {
                    let formula = child
                        .value()
                        .attr("alttext")
                        .map(str::to_owned)
                        .unwrap_or_else(|| child.text().collect());
                    self.push(&format!(" ${}$ ", spaced(&formula)));
                }
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let heading = spaced(&child.text().collect::<String>());
                    if !heading.is_empty() {
                        self.sections.push(Section {
                            level: tag.as_bytes()[1] - b'0',
                            heading,
                            text: String::new(),
                        });
                    }
                }
                "pre" => {
                    self.push(&format!(
                        "\n```\n{}\n```\n",
                        child.text().collect::<String>().trim_end()
                    ));
                }
                "br" => self.push("\n"),
                "li" => {
                    self.push("\n- ");
                    self.walk(child, base);
                    self.push("\n");
                }
                "td" | "th" => {
                    self.walk(child, base);
                    self.push(" | ");
                }
                "a" => {
                    if let Some(link) = child
                        .value()
                        .attr("href")
                        .filter(|href| !href.starts_with('#'))
                        .and_then(|href| match base {
                            Some(base) => base.join(href).ok(),
                            None => url::Url::parse(href).ok(),
                        })
                        .filter(|link| link.scheme() == "https")
                    {
                        let words = spaced(&child.text().collect::<String>());
                        let link = link.to_string();
                        if !words.is_empty()
                            && self.links.len() < 120
                            && !self.links.iter().any(|(_, known)| *known == link)
                        {
                            self.links.push((words, link));
                        }
                    }
                    self.walk(child, base);
                }
                "p" | "div" | "section" | "article" | "main" | "header" | "aside" | "ul" | "ol"
                | "dl" | "dt" | "dd" | "table" | "tr" | "blockquote" | "figure" | "figcaption"
                | "details" | "summary" => {
                    self.push("\n");
                    self.walk(child, base);
                    self.push("\n");
                }
                _ => self.walk(child, base),
            }
        }
    }

    /// Drops repeated spaces, empty lines and empty sections without a place in the index.
    fn tidy(&mut self) {
        for section in &mut self.sections {
            let mut code = false;
            let mut lines: Vec<String> = Vec::new();
            for line in section.text.lines() {
                let fence = line.trim_start().starts_with("```");
                let line = if code && !fence {
                    line.trim_end().to_owned()
                } else {
                    spaced(line)
                };
                code ^= fence;
                if !line.is_empty() && line != "-" && line != "|" {
                    lines.push(line);
                }
            }
            section.text = lines.join("\n");
        }
        self.sections
            .retain(|section| !section.heading.is_empty() || !section.text.is_empty());
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// The whole text, with its headings.
    pub fn text(&self) -> String {
        Self::join(&self.sections)
    }

    fn join(sections: &[Section]) -> String {
        sections
            .iter()
            .map(|section| {
                if section.heading.is_empty() {
                    section.text.clone()
                } else {
                    format!(
                        "{} {}\n{}",
                        "#".repeat(usize::from(section.level.max(1))),
                        section.heading,
                        section.text
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// The headings with their number in this page and the length of their text.
    fn index(&self) -> String {
        self.sections
            .iter()
            .enumerate()
            .filter(|(_, section)| !section.heading.is_empty())
            .take(80)
            .map(|(number, section)| {
                format!(
                    "{}[{number}] {} ({} characters)",
                    "  ".repeat(usize::from(section.level.saturating_sub(1).min(4))),
                    clip(&section.heading, 120),
                    section.text.chars().count()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The section a voice asked for, by its number in the index or by words of its heading,
    /// with its subsections.
    fn section(&self, wanted: &str) -> Option<&[Section]> {
        let wanted = wanted
            .trim()
            .trim_matches(['[', ']', '"', '«', '»'])
            .to_lowercase();
        let start = match wanted.parse::<usize>() {
            Ok(number) if number < self.sections.len() => number,
            _ => {
                let heading = |section: &Section| section.heading.to_lowercase();
                self.sections
                    .iter()
                    .position(|section| heading(section) == wanted)
                    .or_else(|| {
                        self.sections
                            .iter()
                            .position(|section| heading(section).contains(&wanted))
                    })?
            }
        };
        let level = self.sections[start].level;
        let end = self.sections[start + 1..]
            .iter()
            .position(|section| section.level <= level)
            .map_or(self.sections.len(), |offset| start + 1 + offset);
        Some(&self.sections[start..end])
    }
}

fn spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Part `part` of a long text, cut at characters, and how many parts there are.
fn part_of(text: &str, part: usize, room: usize) -> (String, usize) {
    let chars: Vec<char> = text.chars().collect();
    let parts = chars.len().div_ceil(room).max(1);
    let start = (part - 1).saturating_mul(room).min(chars.len());
    let end = (start + room).min(chars.len());
    (chars[start..end].iter().collect(), parts)
}

/// The text of one public address, with the address it ended at.
fn get(address: &str) -> Result<(url::Url, String)> {
    let parsed = url::Url::parse(address)
        .with_context(|| format!("«{address}» non è un indirizzo, un numero arXiv o un file"))?;
    ensure!(
        parsed.scheme() == "https" && parsed.username().is_empty() && parsed.password().is_none(),
        "Usa un URL HTTPS pubblico"
    );
    let response = provider::client()?
        .get(parsed)
        .header("User-Agent", AGENT)
        .timeout(Duration::from_secs(60))
        .send()?
        .error_for_status()?;
    let end = response.url().clone();
    let mut bytes = Vec::new();
    response.take(PAGE_BYTES).read_to_end(&mut bytes)?;
    ensure!(
        !bytes.starts_with(b"%PDF"),
        "È un PDF, che DueAgenti non legge: cerca la pagina HTML o il numero arXiv dello stesso lavoro"
    );
    Ok((end, String::from_utf8_lossy(&bytes).into_owned()))
}

/// The answer of Semantic Scholar, which refuses requests too close together: it gets two more
/// tries after a wait.
fn scholar(path: &str, query: &[(&str, &str)]) -> Result<Value> {
    let mut waits = [5, 20].into_iter();
    loop {
        pace_web();
        let response = provider::client()?
            .get(format!("https://api.semanticscholar.org/graph/v1/{path}"))
            .header("User-Agent", AGENT)
            .query(query)
            .timeout(Duration::from_secs(30))
            .send()?;
        if response.status().as_u16() == 429
            && let Some(wait) = waits.next()
        {
            std::thread::sleep(Duration::from_secs(wait));
            continue;
        }
        return Ok(response.error_for_status()?.json()?);
    }
}

/// A paper of Semantic Scholar: its line for the voice and its place in the library.
fn scholar_paper(paper: &Value) -> Option<(Value, Source)> {
    let title = paper["title"].as_str()?.to_owned();
    let address = match paper["externalIds"]["ArXiv"].as_str() {
        Some(id) => format!("https://arxiv.org/abs/{id}"),
        None => match paper["externalIds"]["DOI"].as_str() {
            Some(doi) => format!("https://doi.org/{doi}"),
            None => paper["url"].as_str()?.to_owned(),
        },
    };
    let line = json!({
        "titolo": title,
        "url": address,
        "anno": paper["year"],
        "citazioni": paper["citationCount"],
        "abstract": clip(paper["abstract"].as_str().unwrap_or_default(), 600),
    });
    let source = Source {
        key: key_of(&address),
        title,
        ..Source::default()
    };
    Some((line, source))
}

/// The papers on some terms, from Semantic Scholar and arXiv together, each once. One of the two
/// is enough when the other does not answer.
fn papers(terms: &str) -> Result<(String, Vec<Source>)> {
    ensure!(
        terms.len() <= 350,
        "Ricerca troppo lunga: usa pochi termini in inglese"
    );
    let mut lines = Vec::new();
    let mut sources: Vec<Source> = Vec::new();
    let mut notes = Vec::new();
    match scholar(
        "paper/search",
        &[
            ("query", terms),
            ("limit", "10"),
            (
                "fields",
                "title,year,citationCount,abstract,externalIds,url",
            ),
        ],
    ) {
        Ok(found) => {
            for paper in found["data"].as_array().into_iter().flatten() {
                if let Some((line, source)) = scholar_paper(paper) {
                    lines.push(line);
                    sources.push(source);
                }
            }
        }
        Err(_) => notes.push("Semantic Scholar non ha risposto: mancano le citazioni."),
    }
    match arxiv_search(terms) {
        Ok(found) => {
            for paper in found {
                let key = key_of(paper["url"].as_str().unwrap_or_default());
                if sources.iter().any(|source| source.key == key) {
                    continue;
                }
                sources.push(Source {
                    key,
                    title: paper["titolo"].as_str().unwrap_or_default().to_owned(),
                    ..Source::default()
                });
                lines.push(paper);
            }
        }
        Err(_) => notes.push("arXiv non ha risposto."),
    }
    ensure!(
        !lines.is_empty(),
        "Nessun paper trovato. {} Prova termini più brevi, in inglese",
        notes.join(" ")
    );
    let mut text = lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    text.push_str(&format!(
        "\n{}\nThese are only abstracts: open a paper with READ arXiv:number before you rely on it.",
        notes.join(" ")
    ));
    Ok((text, sources))
}

/// The papers that cite one, the most cited first: replications, critiques and later methods.
fn citations(id: &str) -> Result<(String, Vec<Source>)> {
    let found = scholar(
        &format!("paper/arXiv:{id}/citations"),
        &[
            ("limit", "1000"),
            (
                "fields",
                "title,year,citationCount,abstract,externalIds,url",
            ),
        ],
    )?;
    let mut papers: Vec<&Value> = found["data"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| &entry["citingPaper"])
        .collect();
    papers.sort_by_key(|paper| std::cmp::Reverse(paper["citationCount"].as_u64().unwrap_or(0)));
    let (lines, sources): (Vec<Value>, Vec<Source>) = papers
        .into_iter()
        .filter_map(scholar_paper)
        .take(14)
        .unzip();
    ensure!(!lines.is_empty(), "Nessuna citazione nota per arXiv:{id}");
    let text = lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    Ok((text, sources))
}

/// The full text of a paper: the HTML of arXiv, then its ar5iv copy, then the abstract alone.
fn paper(id: &str) -> Result<Page> {
    for address in [
        format!("https://arxiv.org/html/{id}"),
        format!("https://ar5iv.labs.arxiv.org/html/{id}"),
    ] {
        pace_web();
        if let Ok((end, html)) = get(&address)
            // ar5iv sends a paper it could not convert back to the abstract.
            && end.path().starts_with("/html/")
        {
            let page = Page::from_html(&html, Some(&end));
            if page.text().chars().count() > 4_000 {
                return Ok(page);
            }
        }
    }
    pace_web();
    let (end, html) = get(&format!("https://arxiv.org/abs/{id}"))?;
    let mut page = Page::from_html(&html, Some(&end));
    page.abstract_only = true;
    Ok(page)
}

/// A paper, a page or a file of the workspace: without a section, its index and how it starts.
fn read(root: &Path, target: &str, section: &str, part: usize) -> Result<(String, Vec<Source>)> {
    static CACHE: LazyLock<Mutex<HashMap<String, Arc<Page>>>> = LazyLock::new(Mutex::default);
    let cache = || CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    let file = arxiv_id(target).is_none() && !target.contains("://");
    let key = if file {
        target.to_owned()
    } else {
        key_of(target)
    };
    let known = if file {
        None
    } else {
        cache().get(&key).cloned()
    };
    let page = match known {
        Some(page) => page,
        None if file => {
            let path = workspace_path(root, target)?;
            let source = fs::read_to_string(&path).with_context(|| {
                format!("«{target}» non è un numero arXiv né un file leggibile")
            })?;
            Arc::new(Page::from_text(target, &source))
        }
        None => {
            let page = match arxiv_id(target) {
                Some(id) => paper(&id)?,
                None => {
                    let (end, source) = get(target)?;
                    let start = source.trim_start().to_lowercase();
                    let html = start.starts_with('<') || start.contains("<html");
                    if html {
                        Page::from_html(&source, Some(&end))
                    } else {
                        Page::from_text(target, &source)
                    }
                }
            };
            ensure!(
                !page.text().trim().is_empty(),
                "Pagina senza testo leggibile"
            );
            let page = Arc::new(page);
            let mut cache = cache();
            if cache.len() >= 80 {
                cache.clear();
            }
            cache.insert(key.clone(), page.clone());
            page
        }
    };
    let (text, read) = show(&page, &key, section, part)?;
    let sources = if file {
        Vec::new()
    } else {
        vec![Source {
            key,
            title: clip(&page.title, 200),
            depth: if page.abstract_only {
                Depth::Abstract
            } else {
                Depth::Text
            },
            sections: vec![read],
        }]
    };
    Ok((text, sources))
}

/// What the voice gets of a page, and the name of what it read.
pub fn show(page: &Page, key: &str, section: &str, part: usize) -> Result<(String, String)> {
    let mut head = format!("{}\n{key}\n", page.title);
    if page.abstract_only {
        head.push_str("Only the abstract page could be opened: say so when you cite it.\n");
    }
    let lower = section.to_lowercase();
    if lower == "links" || lower == "link" {
        let links = page
            .links
            .iter()
            .map(|(words, link)| format!("- {} {link}", clip(words, 100)))
            .collect::<Vec<_>>()
            .join("\n");
        ensure!(!links.is_empty(), "La pagina non ha link");
        return Ok((format!("{head}Links:\n{links}"), "link".into()));
    }
    if section.is_empty() {
        let index = page.index();
        let room = LOOKUP_CHARS
            .saturating_sub(index.chars().count() + 600)
            .max(3_000);
        let (text, parts) = part_of(&page.text(), part, room);
        ensure!(part <= parts, "La pagina ha {parts} parti");
        let read = if parts == 1 {
            "per intero".to_owned()
        } else {
            format!("parte {part} di {parts}")
        };
        return Ok((
            format!(
                "{head}Index:\n{index}\n\nText, part {part} of {parts}:\n{text}\n\nFor a section: READ {key} | heading or [number]. For the links: READ {key} | links."
            ),
            read,
        ));
    }
    let found = page.section(section).with_context(|| {
        format!(
            "Nessuna sezione «{section}». Indice:\n{}",
            clip(&page.index(), 5_000)
        )
    })?;
    let (text, parts) = part_of(&Page::join(found), part, LOOKUP_CHARS - 600);
    ensure!(part <= parts, "La sezione ha {parts} parti");
    let name = if found[0].heading.is_empty() {
        "inizio".to_owned()
    } else {
        clip(&found[0].heading, 80)
    };
    let more = if part < parts {
        format!("\n\nIt goes on: READ {key} | {section} | {}", part + 1)
    } else {
        String::new()
    };
    Ok((
        format!("{head}Section «{name}», part {part} of {parts}:\n{text}{more}"),
        name,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_read_by_sections_with_lists_tables_formulas_and_links() {
        let html = r##"<html><head><title>Un  paper</title><script>no()</script></head><body>
            <nav>menu</nav><article><h1>Un paper</h1><p>Sommario
            breve.</p><h2>3 Metodo</h2><p>Il vettore <math alttext="v_*"><mi>v</mi></math> si trova
            con <a href="/abs/2202.05262">la discesa</a>.</p><ul><li><p>primo</p></li><li>secondo</li></ul>
            <h3>3.1 Costo</h3><table><tr><th>Modello</th><th>Ore</th></tr><tr><td>GPT-J</td><td>2</td></tr></table>
            <h2>4 Risultati</h2><p>Buoni.</p></article><footer>piede</footer></body></html>"##;
        let base = url::Url::parse("https://arxiv.org/html/2401.00001").unwrap();
        let page = Page::from_html(html, Some(&base));
        let text = page.text();
        assert_eq!(page.title, "Un paper");
        assert!(text.contains("Sommario breve."), "{text}");
        assert!(
            text.contains("Il vettore $v_*$ si trova con la discesa."),
            "{text}"
        );
        assert!(text.contains("primo\n- secondo"), "{text}");
        assert!(text.contains("GPT-J | 2 |"), "{text}");
        assert!(!text.contains("menu") && !text.contains("piede") && !text.contains("no()"));
        assert_eq!(
            page.links,
            [(
                "la discesa".to_owned(),
                "https://arxiv.org/abs/2202.05262".to_owned()
            )]
        );
        // A section comes with its subsections, by its heading or by its number in the index.
        let (shown, name) = show(&page, "k", "metodo", 1).unwrap();
        assert!(
            shown.contains("3.1 Costo") && !shown.contains("Buoni."),
            "{shown}"
        );
        assert_eq!(name, "3 Metodo");
        assert!(page.index().contains("[1] 3 Metodo"), "{}", page.index());
        assert_eq!(show(&page, "k", "[1]", 1).unwrap().1, "3 Metodo");
        assert!(
            show(&page, "k", "appendice", 1)
                .unwrap_err()
                .to_string()
                .contains("4 Risultati")
        );
        assert!(show(&page, "k", "metodo", 2).is_err());
    }

    #[test]
    fn a_lookup_is_one_line_and_every_address_of_a_paper_is_the_same_source() {
        assert_eq!(
            Lookup::parse("READ arXiv:2202.05262v5 | 3 Method | 2"),
            Some(Lookup::Read {
                target: "arXiv:2202.05262v5".into(),
                section: "3 Method".into(),
                part: 2
            })
        );
        assert_eq!(
            Lookup::parse("CITES https://arxiv.org/abs/2312.06681v4"),
            Some(Lookup::Cites("2312.06681".into()))
        );
        assert_eq!(
            Lookup::parse("PAPERS activation steering"),
            Some(Lookup::Papers("activation steering".into()))
        );
        assert_eq!(Lookup::parse("PAPERS uno\nPAPERS due"), None);
        assert_eq!(Lookup::parse("CITES il paper di Meng"), None);
        assert_eq!(Lookup::parse("Leggo il paper di Meng."), None);
        for address in [
            "arXiv:2202.05262",
            "https://arxiv.org/pdf/2202.05262v5.pdf",
            "https://arxiv.org/html/2202.05262v5#S3",
            "https://ar5iv.labs.arxiv.org/html/2202.05262",
        ] {
            assert_eq!(
                key_of(address),
                "https://arxiv.org/abs/2202.05262",
                "{address}"
            );
        }
    }

    /// The forms that Qwen4 wrote in the first meetings, and the JSON one of its older kin.
    #[test]
    fn the_tool_calls_of_qwen4_are_read_as_the_line_they_wrap() {
        for (call, line) in [
            (
                "<tool_call>\n<function=READ arXiv:2509.09660\n</parameter>\n</function>\n</tool_call>",
                "READ arXiv:2509.09660",
            ),
            (
                "<tool_call>\n<function=FETCH>\n<parameter=https://github.com/a/b?c=1\n</parameter>\n</function>\n</tool_call>",
                "FETCH https://github.com/a/b?c=1",
            ),
            (
                "<tool_call>\n<function=READ>\n<parameter=target>\narXiv:2202.05262\n</parameter>\n<parameter=section>\n3.1 Rank-One\n</parameter>\n</function>\n</tool_call>",
                "READ arXiv:2202.05262 | 3.1 Rank-One",
            ),
            (
                "<tool_call>\n<function=PAPERS>\n<parameter=query>\nsteering moe\n</parameter>\n</function>\n</tool_call>\n<tool_call>\n<function=PAPERS>\n<parameter=query>\naltro\n</parameter>\n</function>\n</tool_call>",
                "PAPERS steering moe",
            ),
            (
                "<tool_call>\n{\"name\":\"cites\",\"arguments\":{\"paper\":\"arXiv:2312.06681\"}}\n</tool_call>",
                "CITES arXiv:2312.06681",
            ),
        ] {
            assert_eq!(unwrapped(call).as_deref(), Some(line), "{call}");
            assert!(Lookup::parse(line).is_some(), "{line}");
        }
        assert_eq!(unwrapped("READ arXiv:2202.05262"), None);
    }

    #[test]
    fn the_library_says_what_was_read_and_which_citations_nobody_opened() {
        let mut library = Vec::new();
        let source = |depth, section: &str| Source {
            key: key_of("arXiv:2202.05262"),
            title: "ROME".into(),
            depth,
            sections: [section.to_owned()]
                .into_iter()
                .filter(|name| !name.is_empty())
                .collect(),
        };
        record(&mut library, source(Depth::Seen, ""));
        assert_eq!(opened(&library), "");
        record(&mut library, source(Depth::Text, "3 Method"));
        record(&mut library, source(Depth::Seen, ""));
        assert_eq!(library.len(), 1);
        assert!(opened(&library).contains("testo aperto: 3 Method"));
        let cited = cited(
            "ROME (https://arxiv.org/abs/2202.05262v5), ancora arXiv:2202.05262, e **https://arxiv.org/abs/2601.00001**.",
            &library,
        );
        assert_eq!(cited.len(), 2, "{cited:?}");
        assert!(cited[0].1.is_some());
        assert_eq!(cited[1], ("https://arxiv.org/abs/2601.00001".into(), None));
    }

    /// The real services: run it by hand with `cargo test --release -- --ignored prova_vera`.
    #[test]
    #[ignore]
    fn prova_vera_dei_servizi() {
        let root = Path::new(".");
        for line in [
            "PAPERS activation steering mixture of experts",
            "READ arXiv:2202.05262",
            "READ https://arxiv.org/abs/2202.05262v5 | Method",
            "CITES arXiv:2312.06681",
            "FETCH https://github.com/ggml-org/llama.cpp/tree/master/tools/cvector-generator",
        ] {
            match Lookup::parse(line).unwrap().run(root) {
                Ok((text, sources)) => println!(
                    "=== {line}\n{}\n… {} caratteri · {} fonti · {:?}\n",
                    clip(&text, 2_500),
                    text.chars().count(),
                    sources.len(),
                    sources.first()
                ),
                Err(error) => println!("=== {line}\nERRORE {error:#}\n"),
            }
        }
    }
}
