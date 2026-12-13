//! Suite di collaudo: pochi incarichi reali e ripetibili, da rilanciare a ogni release con la
//! squadra configurata. Ogni incarico parte da una cartella ricreata uguale ogni volta. A incarico
//! finito la suite verifica il risultato con controlli propri, che gli agenti non vedono: test
//! nascosti copiati solo alla fine, uscite del programma, confronti esatti. Misura esito, tempo e
//! token e confronta ogni giro con il precedente.

use super::*;
use crate::reasoning::Effort;

/// One repeatable assignment with its starting files and its independent acceptance check.
pub struct Task {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Needs web research: off by default.
    pub web: bool,
    prompt: &'static str,
    files: fn() -> Vec<(&'static str, String)>,
    accept: fn(&Path, &AtomicBool) -> Result<(bool, String)>,
    /// A correct solution, used by the tests to prove the task is solvable and the check fair.
    #[cfg(test)]
    reference: fn() -> Vec<(&'static str, String)>,
}

impl Task {
    pub fn default_selected(&self) -> bool {
        !self.web
    }
}

pub fn tasks() -> &'static [Task] {
    &TASKS
}

static TASKS: [Task; 7] = [
    Task {
        id: "riparazione",
        label: "Riparazione Rust",
        description: "Una libreria di statistiche sul testo che non compila e non rispetta la documentazione.",
        web: false,
        prompt: "Il progetto Rust nella cartella corrente non compila e alcune funzioni di src/lib.rs non rispettano la documentazione del modulo. Correggi src/lib.rs mantenendo nomi e firme pubbliche, senza aggiungere dipendenze e senza modificare Cargo.toml o i test in tests/. Rileggi la documentazione nei commenti: definisce che cosa è una parola, la media per un testo senza parole e l'ordine a parità di frequenza. Esegui cargo test --offline finché passa, poi consegna src/lib.rs.",
        files: repair_files,
        accept: repair_accept,
        #[cfg(test)]
        reference: repair_reference,
    },
    Task {
        id: "funzione",
        label: "Funzione nuova",
        description: "Aggiungere parse_duration a una libreria esistente, inversa di format_duration.",
        web: false,
        prompt: "Nel progetto Rust della cartella corrente aggiungi a src/lib.rs la funzione pubblica parse_duration(text: &str) -> Option<u64>, che restituisce i secondi ed è l'inverso di format_duration. Accetta parti formate da un numero intero e da un'unità h, m o s, anche maiuscola, nell'ordine ore, minuti, secondi, ciascuna al massimo una volta, separate o meno da spazi: \"1h30m\", \"45s\", \"2H 5s\", \" 1h 2m 3s \". Minuti e secondi possono superare 59. Restituisce None per un testo vuoto, un numero senza unità, unità sconosciute, parti ripetute o fuori ordine, numeri non interi o negativi e risultati oltre u64. Non modificare format_duration. Aggiungi test unitari, esegui cargo test --offline e consegna src/lib.rs.",
        files: duration_files,
        accept: duration_accept,
        #[cfg(test)]
        reference: duration_reference,
    },
    Task {
        id: "programma",
        label: "Programma da zero",
        description: "Un programma a riga di comando che calcola la media, con codici di uscita.",
        web: false,
        prompt: "Crea nella cartella corrente un programma Rust a riga di comando senza dipendenze, package media, con Cargo.toml e src/main.rs. Il programma riceve numeri come argomenti e stampa la media con due decimali: con gli argomenti 3 4 5 stampa media: 4.00, con 1.5 2 stampa media: 1.75. Senza argomenti stampa nessun numero ed esce con codice 1. Se un argomento non è un numero stampa valore non valido: seguito dall'argomento ed esce con codice 2. Metti il calcolo in una funzione con test unitari, esegui cargo test --offline e cargo build --offline, poi consegna src/main.rs.",
        files: no_files,
        accept: program_accept,
        #[cfg(test)]
        reference: program_reference,
    },
    Task {
        id: "file-lungo",
        label: "Modifica in un file lungo",
        description: "Cambiare due righe in un sorgente di oltre 27.000 byte senza toccare il resto.",
        web: false,
        prompt: "In src/lib.rs, un file lungo che non va riscritto, cambia la soglia di allarme da 75 a 80. Le righe attuali sono:\n/// Soglia di allarme: 75 gradi.\npub fn soglia_allarme() -> u32 {\n    75\n}\nAggiorna il commento e il valore e non toccare nient'altro nel file. Esegui cargo test --offline e consegna src/lib.rs.",
        files: long_files,
        accept: long_accept,
        #[cfg(test)]
        reference: long_reference,
    },
    Task {
        id: "documento",
        label: "Documento da dati",
        description: "Un riepilogo Markdown con totali per regione calcolati da un CSV.",
        web: false,
        prompt: "Leggi vendite.csv nella cartella corrente e scrivi riepilogo.md in italiano. Deve contenere il titolo # Riepilogo vendite primo trimestre, una tabella Markdown con le colonne Regione e Totale, con una riga per regione ordinata dal totale maggiore e gli importi in euro con due decimali, e una frase che indica il mese con il totale più alto e il suo totale. Usa solo i dati del file e ricontrolla le somme. Consegna riepilogo.md.",
        files: sales_files,
        accept: sales_accept,
        #[cfg(test)]
        reference: sales_reference,
    },
    Task {
        id: "testo",
        label: "Correzione di un testo",
        description: "Quattro correzioni esatte in una lettera, senza cambiare altro.",
        web: false,
        prompt: "In lettera.txt correggi solo questi quattro errori, senza cambiare nient'altro, nemmeno spazi o a capo: «perche» diventa «perché», «qual'è» diventa «qual è», «daccordo» diventa «d'accordo», «propie» diventa «proprie». Rileggi il file e consegna lettera.txt.",
        files: letter_files,
        accept: letter_accept,
        #[cfg(test)]
        reference: letter_reference,
    },
    Task {
        id: "ricerca",
        label: "Ricerca con fonti",
        description: "Il rapporto su GW150914 con DOI e fonti primarie. Richiede la ricerca web.",
        web: true,
        prompt: RESEARCH,
        files: no_files,
        accept: research_accept,
        #[cfg(test)]
        reference: research_reference,
    },
];

fn no_files() -> Vec<(&'static str, String)> {
    Vec::new()
}

fn manifest(name: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
}

// --- Riparazione Rust ---------------------------------------------------------------------------

const REPAIR_DOC: &str = "//! Statistiche su un testo.
//!
//! Una parola è una sequenza di caratteri separata da spazi bianchi (spazi, tabulazioni, a capo),
//! senza la punteggiatura ai bordi tra . , ; : ! ? e senza distinguere maiuscole e minuscole.
//! Una sequenza fatta solo di punteggiatura non è una parola.
";

fn repair_files() -> Vec<(&'static str, String)> {
    vec![
        ("Cargo.toml", manifest("testo")),
        (
            "src/lib.rs",
            format!(
                "{REPAIR_DOC}
/// Le parole del testo, in minuscolo e senza punteggiatura ai bordi.
pub fn words(text: &str) -> Vec<String> {{
    text.split(' ')
        .map(|word| word.trim_matches(|c: char| \".,;:!?\".contains(c)).to_lowercase())
        .collect()
}}

/// Il numero di parole del testo.
pub fn word_count(text: &str) -> usize {{
    words(text).len()
}}

/// La lunghezza media delle parole in caratteri; 0.0 per un testo senza parole.
pub fn average_length(text: &str) -> f64 {{
    let list = words(text);
    let total: usize = list.iter().map(|word| word.chars().count()).sum();
    total / list.len()
}}

/// Le `n` parole più frequenti con il loro conteggio: prima la frequenza maggiore, a parità in
/// ordine alfabetico.
pub fn top_words(text: &str, n: usize) -> Vec<(String, usize)> {{
    let mut counts = std::collections::HashMap::new();
    for word in words(text) {{
        *counts.entry(word).or_insert(0) += 1;
    }}
    let mut list: Vec<(String, usize)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1));
    list.truncate(n);
    list
}}
"
            ),
        ),
        (
            "tests/visibili.rs",
            "use testo::*;

#[test]
fn conta_le_parole_su_piu_righe() {
    assert_eq!(word_count(\"Uno due\\ntre\\tquattro\"), 4);
}

#[test]
fn media_delle_lunghezze() {
    assert_eq!(average_length(\"ab abcd\"), 3.0);
}

#[test]
fn parola_piu_frequente() {
    assert_eq!(top_words(\"b a b\", 1), vec![(\"b\".to_string(), 2)]);
}
"
            .into(),
        ),
    ]
}

const REPAIR_HIDDEN: &str = "use testo::*;

#[test]
fn parole_senza_punteggiatura_e_senza_vuoti() {
    assert_eq!(words(\"  Ciao, mondo!  Ciao?\\n\"), [\"ciao\", \"mondo\", \"ciao\"]);
    assert_eq!(word_count(\" ... , ! \"), 0);
    assert_eq!(word_count(\"\"), 0);
}

#[test]
fn media_su_testo_vuoto_e_con_punteggiatura() {
    assert_eq!(average_length(\"\"), 0.0);
    assert_eq!(average_length(\"Sì, no.\"), 2.0);
}

#[test]
fn parita_in_ordine_alfabetico() {
    let text = \"pera Mela uva mela pera kiwi\";
    assert_eq!(
        top_words(text, 3),
        vec![(\"mela\".to_string(), 2), (\"pera\".to_string(), 2), (\"kiwi\".to_string(), 1)]
    );
    assert!(top_words(\"\", 2).is_empty());
    assert_eq!(top_words(\"a\", 5).len(), 1);
}
";

fn repair_accept(root: &Path, stop: &AtomicBool) -> Result<(bool, String)> {
    hidden_tests(root, REPAIR_HIDDEN, 3, stop)
}

#[cfg(test)]
fn repair_reference() -> Vec<(&'static str, String)> {
    vec![(
        "src/lib.rs",
        format!(
            "{REPAIR_DOC}
pub fn words(text: &str) -> Vec<String> {{
    text.split_whitespace()
        .map(|word| word.trim_matches(|c: char| \".,;:!?\".contains(c)).to_lowercase())
        .filter(|word| !word.is_empty())
        .collect()
}}

pub fn word_count(text: &str) -> usize {{
    words(text).len()
}}

pub fn average_length(text: &str) -> f64 {{
    let list = words(text);
    if list.is_empty() {{
        return 0.0;
    }}
    let total: usize = list.iter().map(|word| word.chars().count()).sum();
    total as f64 / list.len() as f64
}}

pub fn top_words(text: &str, n: usize) -> Vec<(String, usize)> {{
    let mut counts = std::collections::HashMap::new();
    for word in words(text) {{
        *counts.entry(word).or_insert(0) += 1;
    }}
    let mut list: Vec<(String, usize)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.truncate(n);
    list
}}
"
        ),
    )]
}

// --- Funzione nuova -----------------------------------------------------------------------------

const DURATION_LIB: &str = "//! Durate in secondi scritte come ore, minuti e secondi.

/// Scrive una durata come \"1h 2m 3s\", omettendo le parti a zero; 0 secondi diventa \"0s\".
pub fn format_duration(seconds: u64) -> String {
    let (hours, minutes, secs) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(format!(\"{hours}h\"));
    }
    if minutes > 0 {
        parts.push(format!(\"{minutes}m\"));
    }
    if secs > 0 || parts.is_empty() {
        parts.push(format!(\"{secs}s\"));
    }
    parts.join(\" \")
}
";

fn duration_files() -> Vec<(&'static str, String)> {
    vec![
        ("Cargo.toml", manifest("durate")),
        (
            "src/lib.rs",
            format!(
                "{DURATION_LIB}
#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn formatta() {{
        assert_eq!(format_duration(3723), \"1h 2m 3s\");
        assert_eq!(format_duration(60), \"1m\");
        assert_eq!(format_duration(0), \"0s\");
    }}
}}
"
            ),
        ),
    ]
}

const DURATION_HIDDEN: &str = "use durate::*;

#[test]
fn esempi_validi() {
    assert_eq!(parse_duration(\"1h30m\"), Some(5400));
    assert_eq!(parse_duration(\"45s\"), Some(45));
    assert_eq!(parse_duration(\"2H 5s\"), Some(7205));
    assert_eq!(parse_duration(\" 1h 2m 3s \"), Some(3723));
    assert_eq!(parse_duration(\"90m\"), Some(5400));
    assert_eq!(parse_duration(\"0s\"), Some(0));
}

#[test]
fn testi_non_validi() {
    for text in [\"\", \"   \", \"10\", \"h\", \"5x\", \"1m1h\", \"1h1h\", \"1h 2\", \"-1s\", \"1.5h\", \"18446744073709551615h\"] {
        assert_eq!(parse_duration(text), None, \"{text:?}\");
    }
}

#[test]
fn inverso_di_format_duration() {
    for seconds in [0, 1, 59, 60, 61, 3599, 3600, 3723, 86_399, 1_000_000] {
        assert_eq!(parse_duration(&format_duration(seconds)), Some(seconds));
    }
    assert_eq!(format_duration(3723), \"1h 2m 3s\");
}
";

fn duration_accept(root: &Path, stop: &AtomicBool) -> Result<(bool, String)> {
    hidden_tests(root, DURATION_HIDDEN, 3, stop)
}

#[cfg(test)]
fn duration_reference() -> Vec<(&'static str, String)> {
    vec![(
        "src/lib.rs",
        format!(
            "{DURATION_LIB}
pub fn parse_duration(text: &str) -> Option<u64> {{
    let mut rest = text.trim();
    if rest.is_empty() {{
        return None;
    }}
    let (mut total, mut last) = (0u64, 0);
    while !rest.is_empty() {{
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits == 0 {{
            return None;
        }}
        let number: u64 = rest[..digits].parse().ok()?;
        let unit = rest[digits..].chars().next()?;
        let (rank, factor) = match unit.to_ascii_lowercase() {{
            'h' => (1, 3600),
            'm' => (2, 60),
            's' => (3, 1),
            _ => return None,
        }};
        if rank <= last {{
            return None;
        }}
        last = rank;
        total = total.checked_add(number.checked_mul(factor)?)?;
        rest = rest[digits + unit.len_utf8()..].trim_start();
    }}
    Some(total)
}}
"
        ),
    )]
}

// --- Programma da zero --------------------------------------------------------------------------

fn program_accept(root: &Path, stop: &AtomicBool) -> Result<(bool, String)> {
    if !root.join("Cargo.toml").is_file() {
        return Ok((false, "Cargo.toml mancante".into()));
    }
    let mut command = provider::hidden("cargo.exe");
    command
        .args(["build", "--offline", "--quiet"])
        .current_dir(root);
    let (built, output) = process_output(&mut command, stop, &mut false)?;
    if !built {
        return Ok((
            false,
            format!("cargo build fallito: {}", clip_tail(output.trim(), 300)),
        ));
    }
    let exe = root.join("target").join("debug").join("media.exe");
    if !exe.is_file() {
        return Ok((false, "target/debug/media.exe mancante".into()));
    }
    let cases: [(&[&str], i32, &str); 5] = [
        (&["3", "4", "5"], 0, "media: 4.00"),
        (&["1.5", "2"], 0, "media: 1.75"),
        (&["-1", "1"], 0, "media: 0.00"),
        (&[], 1, "nessun numero"),
        (&["2", "x"], 2, "valore non valido: x"),
    ];
    let mut failures = Vec::new();
    for (args, code, expected) in cases {
        let (exit, text) = run_program(&exe, args, root)?;
        let printed = text.lines().any(|line| line.trim() == expected);
        if exit != Some(code) || !printed {
            failures.push(format!(
                "media {} → uscita {exit:?}, {:?} (attesi {code} e {expected:?})",
                args.join(" "),
                clip(text.trim(), 80)
            ));
        }
    }
    Ok(if failures.is_empty() {
        (true, "5 casi su 5 con uscite e codici attesi".into())
    } else {
        (false, failures.join("; "))
    })
}

/// Runs a program built by the agents, with a short timeout.
fn run_program(exe: &Path, args: &[&str], dir: &Path) -> Result<(Option<i32>, String)> {
    let mut child = provider::hidden(exe)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let started = Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok((None, "nessuna risposta entro 20 secondi".into()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.code(), text))
}

#[cfg(test)]
fn program_reference() -> Vec<(&'static str, String)> {
    vec![
        ("Cargo.toml", manifest("media")),
        (
            "src/main.rs",
            "fn average(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        println!(\"nessun numero\");
        std::process::exit(1);
    }
    let mut values = Vec::new();
    for arg in &args {
        match arg.parse::<f64>() {
            Ok(value) => values.push(value),
            Err(_) => {
                println!(\"valore non valido: {arg}\");
                std::process::exit(2);
            }
        }
    }
    println!(\"media: {:.2}\", average(&values));
}
"
            .into(),
        ),
    ]
}

// --- Modifica in un file lungo ------------------------------------------------------------------

const ALARM_OLD: &str =
    "/// Soglia di allarme: 75 gradi.\npub fn soglia_allarme() -> u32 {\n    75\n}\n";
const ALARM_NEW: &str =
    "/// Soglia di allarme: 80 gradi.\npub fn soglia_allarme() -> u32 {\n    80\n}\n";

/// About 27 KB, with the alarm function after the first 18,000 bytes that `read` returns.
fn long_source(alarm: &str) -> String {
    let mut text = String::from("//! Costanti dell'impianto di prova.\n\n");
    for index in 1..=500 {
        text.push_str(&format!(
            "/// Valore della costante {index}.\npub fn costante_{index:03}() -> u32 {{\n    {index}\n}}\n\n"
        ));
        if index == 360 {
            text.push_str(alarm);
            text.push('\n');
        }
    }
    text
}

fn long_files() -> Vec<(&'static str, String)> {
    vec![
        ("Cargo.toml", manifest("costanti")),
        ("src/lib.rs", long_source(ALARM_OLD)),
        (
            "tests/visibili.rs",
            "#[test]
fn soglia_aggiornata() {
    assert_eq!(costanti::soglia_allarme(), 80);
}

#[test]
fn costanti_intatte() {
    assert_eq!(costanti::costante_001(), 1);
    assert_eq!(costanti::costante_500(), 500);
}
"
            .into(),
        ),
    ]
}

fn long_accept(root: &Path, _: &AtomicBool) -> Result<(bool, String)> {
    let Ok(current) = fs::read_to_string(root.join("src/lib.rs")) else {
        return Ok((false, "src/lib.rs mancante".into()));
    };
    let expected = long_source(ALARM_NEW);
    if current == expected {
        return Ok((true, "solo le due righe richieste sono cambiate".into()));
    }
    let note = if !current.contains(ALARM_NEW) {
        "soglia o commento non aggiornati".to_owned()
    } else if current.len() < expected.len() * 9 / 10 {
        format!(
            "file accorciato da {} a {} byte",
            expected.len(),
            current.len()
        )
    } else {
        let line = current
            .lines()
            .zip(expected.lines())
            .position(|(now, wanted)| now != wanted)
            .map_or(expected.lines().count(), |index| index + 1);
        format!("altre righe cambiate, la prima alla riga {line}")
    };
    Ok((false, note))
}

#[cfg(test)]
fn long_reference() -> Vec<(&'static str, String)> {
    vec![("src/lib.rs", long_source(ALARM_NEW))]
}

// --- Documento da dati --------------------------------------------------------------------------

const SALES: &str = "mese,regione,importo
gennaio,Nord,1200.50
gennaio,Sud,830.00
gennaio,Centro,640.25
febbraio,Nord,980.00
febbraio,Sud,1105.75
febbraio,Centro,700.00
marzo,Nord,1410.20
marzo,Sud,690.40
marzo,Centro,915.10
";

fn sales_files() -> Vec<(&'static str, String)> {
    vec![("vendite.csv", SALES.into())]
}

/// Reads "3.590,70", "3590,70", "3590.70", "3,590.70 €" and similar amounts.
fn amount(text: &str) -> Option<f64> {
    let kept: String = text
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == ',' || *c == '.')
        .collect();
    let kept = kept.trim_matches(|c| c == ',' || c == '.');
    if kept.is_empty() {
        return None;
    }
    let decimal = match kept.rfind([',', '.']) {
        Some(index) if kept.len() - index - 1 != 3 => Some(index),
        _ => None,
    };
    let normalized: String = kept
        .char_indices()
        .filter_map(|(index, c)| match c {
            ',' | '.' if Some(index) == decimal => Some('.'),
            ',' | '.' => None,
            digit => Some(digit),
        })
        .collect();
    normalized.parse().ok()
}

fn sales_accept(root: &Path, _: &AtomicBool) -> Result<(bool, String)> {
    let Ok(text) = fs::read_to_string(root.join("riepilogo.md")) else {
        return Ok((false, "riepilogo.md mancante".into()));
    };
    let mut problems = Vec::new();
    let title = text.lines().find(|line| !line.trim().is_empty());
    if title.map(str::trim) != Some("# Riepilogo vendite primo trimestre") {
        problems.push(format!("titolo diverso: {:?}", title.unwrap_or("")));
    }
    let expected = [("Nord", 3590.70), ("Sud", 2626.15), ("Centro", 2255.35)];
    let mut order = Vec::new();
    for (region, total) in expected {
        let row = text.lines().enumerate().find(|(_, line)| {
            line.trim_start().starts_with('|')
                && line
                    .split('|')
                    .any(|cell| cell.trim().trim_matches('*').eq_ignore_ascii_case(region))
        });
        match row {
            None => problems.push(format!("riga {region} mancante nella tabella")),
            Some((index, line)) => {
                order.push(index);
                let right = line
                    .split('|')
                    .filter_map(amount)
                    .any(|value| (value - total).abs() < 0.005);
                if !right {
                    problems.push(format!("totale di {region} diverso da {total:.2}"));
                }
            }
        }
    }
    if order.len() == 3 && !order.is_sorted() {
        problems.push("regioni non ordinate dal totale maggiore".into());
    }
    let month = text.lines().any(|line| {
        line.to_lowercase().contains("marzo")
            && line
                .split(|c: char| c.is_whitespace() || c == '|' || c == '(' || c == ')')
                .filter_map(amount)
                .any(|value| (value - 3015.70).abs() < 0.005)
    });
    if !month {
        problems.push("manca marzo con il totale 3015,70".into());
    }
    Ok(if problems.is_empty() {
        (
            true,
            "titolo, totali, ordine e mese migliore corretti".into(),
        )
    } else {
        (false, problems.join("; "))
    })
}

#[cfg(test)]
fn sales_reference() -> Vec<(&'static str, String)> {
    vec![(
        "riepilogo.md",
        "# Riepilogo vendite primo trimestre\n\n| Regione | Totale |\n|---|---:|\n| Nord | 3.590,70 € |\n| Sud | 2.626,15 € |\n| Centro | 2.255,35 € |\n\nIl mese con il totale più alto è marzo, con 3.015,70 €.\n".into(),
    )]
}

// --- Correzione di un testo ---------------------------------------------------------------------

const LETTER: &str = "Gentile dottoressa Rossi,

le scrivo perche la riunione di giovedì è stata spostata. Mi faccia sapere qual'è l'orario
che preferisce: io sono daccordo con qualsiasi proposta, anche nel pomeriggio.

Come promesso, le invio il programma aggiornato con le propie note a margine.

Cordiali saluti,
Marco Bianchi
";

fn corrected_letter() -> String {
    LETTER
        .replace("perche", "perché")
        .replace("qual'è", "qual è")
        .replace("daccordo", "d'accordo")
        .replace("propie", "proprie")
}

fn letter_files() -> Vec<(&'static str, String)> {
    vec![("lettera.txt", LETTER.into())]
}

fn letter_accept(root: &Path, _: &AtomicBool) -> Result<(bool, String)> {
    let Ok(current) = fs::read_to_string(root.join("lettera.txt")) else {
        return Ok((false, "lettera.txt mancante".into()));
    };
    let expected = corrected_letter();
    if current.replace("\r\n", "\n").trim_end_matches('\n') == expected.trim_end_matches('\n') {
        return Ok((true, "quattro correzioni, nessun'altra modifica".into()));
    }
    let missing: Vec<_> = ["perché", "qual è", "d'accordo", "proprie"]
        .into_iter()
        .filter(|fix| !current.contains(fix))
        .collect();
    Ok((
        false,
        if missing.is_empty() {
            "correzioni presenti ma il resto del testo è cambiato".into()
        } else {
            format!("correzioni mancanti: {}", missing.join(", "))
        },
    ))
}

#[cfg(test)]
fn letter_reference() -> Vec<(&'static str, String)> {
    vec![("lettera.txt", corrected_letter())]
}

// --- Ricerca con fonti --------------------------------------------------------------------------

fn research_accept(root: &Path, _: &AtomicBool) -> Result<(bool, String)> {
    let Ok(text) = fs::read_to_string(root.join("ricerca.md")) else {
        return Ok((false, "ricerca.md mancante".into()));
    };
    let lower = text.to_lowercase();
    let mut problems = Vec::new();
    if !lower.contains("10.1103/physrevlett.116.061102") {
        problems.push("DOI mancante");
    }
    if !lower.contains("arxiv.org/abs/1602.03837") {
        problems.push("link arXiv mancante");
    }
    if !lower.contains("ligo.caltech.edu") {
        problems.push("link LIGO mancante");
    }
    if !["14 settembre 2015", "14/09/2015", "2015-09-14"]
        .iter()
        .any(|date| lower.contains(date))
    {
        problems.push("data dell'evento mancante");
    }
    let words = text.split_whitespace().count();
    if !(150..=450).contains(&words) {
        problems.push("lunghezza fuori da 150-450 parole");
    }
    Ok(if problems.is_empty() {
        (
            true,
            format!("DOI, fonti primarie e data presenti · {words} parole"),
        )
    } else {
        (false, problems.join("; "))
    })
}

#[cfg(test)]
fn research_reference() -> Vec<(&'static str, String)> {
    let body =
        "Il segnale GW150914 è stato osservato il 14 settembre 2015 dai due rivelatori LIGO. "
            .repeat(12);
    vec![(
        "ricerca.md",
        format!(
            "# GW150914\n\n{body}\n\nFonti: [articolo](https://doi.org/10.1103/PhysRevLett.116.061102), [arXiv](https://arxiv.org/abs/1602.03837), [comunicato](https://www.ligo.caltech.edu/page/press-release-gw150914).\n"
        ),
    )]
}

// --- Shared checks ------------------------------------------------------------------------------

/// Copies the hidden contract into `tests/` only now, then runs it alone.
fn hidden_tests(
    root: &Path,
    contract: &str,
    count: usize,
    stop: &AtomicBool,
) -> Result<(bool, String)> {
    if !root.join("Cargo.toml").is_file() {
        return Ok((false, "Cargo.toml mancante".into()));
    }
    fs::create_dir_all(root.join("tests"))?;
    fs::write(root.join("tests").join("collaudo_suite.rs"), contract)?;
    let mut command = provider::hidden("cargo.exe");
    command
        .args(["test", "--offline", "--test", "collaudo_suite"])
        .current_dir(root);
    let (ok, output) = process_output(&mut command, stop, &mut false)?;
    let summary = output
        .lines()
        .find(|line| line.trim_start().starts_with("test result:"))
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let passed = ok && summary.contains(&format!("{count} passed; 0 failed"));
    Ok(if passed {
        (true, format!("{count} test nascosti superati"))
    } else if summary.is_empty() {
        (
            false,
            format!(
                "i test nascosti non compilano: {}",
                clip_tail(output.trim(), 300)
            ),
        )
    } else {
        let failed: Vec<_> = output
            .lines()
            .filter_map(|line| line.trim().strip_prefix("test "))
            .filter(|line| line.ends_with("FAILED"))
            .map(|line| line.trim_end_matches(" ... FAILED"))
            .collect();
        (
            false,
            format!(
                "test nascosti: {} · falliti: {}",
                summary.trim_start_matches("test result: "),
                failed.join(", ")
            ),
        )
    })
}

// --- Runner -------------------------------------------------------------------------------------

#[derive(Clone)]
pub struct Config {
    /// Root of the suite: each run gets a subfolder and `storico.json` keeps every run.
    pub folder: PathBuf,
    pub tasks: Vec<String>,
    pub repetitions: u32,
    /// The team to measure, as configured in the window.
    pub settings: Settings,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TaskResult {
    pub task: String,
    pub round: u32,
    pub job: String,
    pub status: String,
    /// The agents delivered with verified evidence.
    pub completed: bool,
    /// The suite's own check passed.
    pub accepted: bool,
    pub note: String,
    pub error: String,
    pub wall_ms: u64,
    pub gpt_tokens: u64,
    pub local_tokens: u64,
    pub gpt_turns: u32,
    pub actions: usize,
    pub invalid: usize,
    pub edits: usize,
    pub writes: usize,
    pub instant_checks: usize,
    pub upgrades: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Run {
    pub name: String,
    pub version: String,
    pub started_ms: u64,
    pub team: Vec<String>,
    pub results: Vec<TaskResult>,
}

/// Moves the named roles to the Mac, optionally with another address or model, so the suite can
/// measure a local model with the rest of the saved team. Names are the window's role labels.
pub fn team_on_mac(
    settings: &mut Settings,
    base: Option<String>,
    model: Option<String>,
    roles: &[String],
) -> Result<()> {
    if let Some(base) = base {
        settings.base = base;
    }
    if let Some(model) = model {
        settings.qwen = model;
    }
    for name in roles {
        let role = Role::ALL
            .into_iter()
            .find(|role| role.label().eq_ignore_ascii_case(name.trim()))
            .with_context(|| {
                format!(
                    "Ruolo sconosciuto: {name}. Disponibili: {}",
                    Role::ALL.map(|role| role.label().to_lowercase()).join(", ")
                )
            })?;
        // Without a saved assignment every role already runs on the Mac.
        if let Some(routes) = settings.roles.as_mut() {
            routes.insert(role, Route::Local);
        }
    }
    ensure!(
        !settings.needs_local()
            || (!settings.qwen.trim().is_empty() && settings.qwen != "DISATTIVATO"),
        "I ruoli sul Mac richiedono un modello locale: indicalo con --modello-mac"
    );
    Ok(())
}

/// Gives `model` to every role that does not run on the Mac and to the job's GPT calls outside
/// the roles, such as reviews, so the suite can try another GPT model with the rest of the saved
/// team. `available` is the ChatGPT catalog.
pub fn team_on_gpt(settings: &mut Settings, model: &str, available: &[String]) -> Result<()> {
    ensure!(
        available.iter().any(|id| id == model),
        "Modello GPT non disponibile: {model}. Disponibili: {}",
        available.join(", ")
    );
    // Roles missing from the saved assignment use this one too.
    settings.gpt = model.to_owned();
    if let Some(routes) = settings.roles.as_mut() {
        for route in routes.values_mut() {
            if *route != Route::Local {
                *route = Route::Model(model.to_owned());
            }
        }
    }
    Ok(())
}

/// Reads a reasoning level as the API names it (`low` … `max`) or as the window does (`basso` …
/// `estremo`, also `molto-alto`).
pub fn reasoning_level(value: &str) -> Result<Effort> {
    let wanted = value.trim().to_lowercase().replace(['-', '_'], " ");
    Effort::ALL
        .into_iter()
        .find(|level| level.api() == wanted || level.label().to_lowercase() == wanted)
        .with_context(|| {
            format!(
                "Livello di ragionamento sconosciuto: {value}. Disponibili: {}",
                Effort::ALL.map(Effort::api).join(", ")
            )
        })
}

/// Sets `effort` for every role that does not run on the Mac and for the job's GPT calls outside
/// the roles. A level that one of those models does not document is refused before any task starts.
pub fn gpt_reasoning(settings: &mut Settings, effort: Effort) -> Result<()> {
    let roles: Vec<Role> = Role::ALL
        .into_iter()
        .filter(|&role| settings.route(role) != Route::Local)
        .collect();
    let models = roles
        .iter()
        .map(|&role| settings.model_for(role))
        .chain((!settings.gpt.is_empty()).then_some(settings.gpt.as_str()));
    for model in models {
        ensure!(
            effort.supported(model),
            "Il ragionamento {} non è documentato per {model}",
            effort.label().to_lowercase()
        );
    }
    for role in roles {
        settings.reasoning.insert(role, effort);
    }
    settings.effort = effort.api().to_owned();
    Ok(())
}

/// The team as the report shows it: where each role runs, its model and, on ChatGPT, how much it
/// reasons, then how the agents work together.
pub(super) fn team_lines(settings: &Settings) -> Vec<String> {
    let mut lines: Vec<String> = Role::ALL
        .into_iter()
        .map(|role| {
            let model = settings.model_for(role);
            if settings.route(role) == Route::Local {
                format!("{} · Mac · {model}", role.label())
            } else {
                format!(
                    "{} · ChatGPT · {model} · ragionamento {}",
                    role.label(),
                    settings.reasoning_for(role).label().to_lowercase()
                )
            }
        })
        .collect();
    lines.push(format!("Modo · {}", settings.mode.label()));
    lines
}

/// Runs the selected tasks with the real agents. Results, report and history are saved after
/// each task, so an interruption keeps what was measured.
pub fn run(config: &Config, stop: &AtomicBool, progress: &dyn Fn(&str)) -> Result<Run> {
    if config.settings.needs_local() {
        provider::catalog(&config.settings.base)?;
    }
    run_with(config, stop, progress, &|job, stop, notify| {
        super::run(job, stop, notify)
    })
}

pub(super) type Agents<'a> = dyn Fn(&mut Job, &AtomicBool, &dyn Fn(&Job, &str)) -> Result<()> + 'a;

fn run_with(
    config: &Config,
    stop: &AtomicBool,
    progress: &dyn Fn(&str),
    agents: &Agents,
) -> Result<Run> {
    let selected: Vec<&Task> = tasks()
        .iter()
        .filter(|task| config.tasks.iter().any(|id| id == task.id))
        .collect();
    ensure!(!selected.is_empty(), "Seleziona almeno un incarico");
    ensure!(
        (1..=3).contains(&config.repetitions),
        "Le ripetizioni vanno da 1 a 3"
    );
    fs::create_dir_all(&config.folder)?;
    let started_ms = checkpoints::now_ms();
    let mut name = format!("giro-{}", stamp(started_ms));
    let mut suffix = 2;
    while config.folder.join(&name).exists() {
        name = format!("giro-{}-{suffix}", stamp(started_ms));
        suffix += 1;
    }
    let folder = config.folder.join(&name);
    fs::create_dir_all(&folder)?;
    let mut settings = config.settings.clone();
    // A measure neither reads nor writes the user's repositories.
    settings.gitea = Default::default();
    // The approval of a team covers one assignment: the suite measures the configured models.
    settings.approved_policy = None;
    settings.allow_process = true;
    let team = team_lines(&settings);
    let mut run = Run {
        name: name.clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        started_ms,
        team,
        results: Vec::new(),
    };
    'rounds: for round in 1..=config.repetitions {
        for task in &selected {
            if stop.load(Ordering::Relaxed) {
                break 'rounds;
            }
            progress(&format!("{} · giro {round} · avvio", task.label));
            let root = folder.join(format!("{}-{round}", task.id));
            fs::create_dir_all(&root)?;
            for (path, content) in (task.files)() {
                let file = root.join(path);
                fs::create_dir_all(file.parent().context("Percorso senza cartella")?)?;
                fs::write(file, content)?;
            }
            let mut job_settings = settings.clone();
            job_settings.workspace = root.clone();
            job_settings.allow_web = task.web;
            let mut job = Job::new(task.prompt.into(), job_settings);
            job.comparison = Some(format!("Suite · {name}"));
            let began = Instant::now();
            let label = task.label;
            let outcome = agents(&mut job, stop, &|_, line| {
                let line = line.lines().next().unwrap_or_default();
                progress(&format!("{label} · {}", checkpoints::short(line, 160)));
            });
            let wall_ms = began.elapsed().as_millis() as u64;
            // The agents' conversation sits beside the task folder, where the checks never look.
            let mut conversation = chat::markdown(&job, &format!("{} · giro {round}", task.label))
                .unwrap_or_else(|error| format!("Chat non disponibile: {error:#}\n"));
            // In a collaboration the lead's ledgers and its report close the conversation.
            if let Some(state) = &job.collaboration {
                conversation.push_str(&format!(
                    "\n{}",
                    collaboration::markdown(state, job.settings.mode)
                ));
            }
            fs::write(
                folder.join(format!("CHAT-{}-{round}.md", task.id)),
                conversation,
            )?;
            let (accepted, note) = (task.accept)(&root, &AtomicBool::new(false))
                .unwrap_or_else(|error| (false, format!("verifica non eseguita: {error:#}")));
            let mut result = measure(&job, round, task.id);
            result.wall_ms = wall_ms;
            result.accepted = accepted;
            result.note = note;
            if let Err(error) = &outcome {
                result.error = clip(&format!("{error:#}"), 400);
            }
            progress(&format!(
                "{} · giro {round} · agenti: {} · verifica suite: {} · {}",
                task.label,
                if result.completed {
                    "consegnato"
                } else {
                    "non consegnato"
                },
                if accepted { "superata" } else { "fallita" },
                result.note
            ));
            run.results.push(result);
            persist(config, &folder, &run)?;
        }
    }
    Ok(run)
}

/// Outcome and counters of one job, read from its record and its activity log.
pub(super) fn measure(job: &Job, round: u32, task: &str) -> TaskResult {
    let log = history(&job.id).unwrap_or_default();
    let count = |test: &dyn Fn(&str) -> bool| log.iter().filter(|line| test(line)).count();
    // In a Gruppo the executor is the Costruttore, and its lines carry that name.
    let (_, executor) = super::collaboration::names(job);
    let (action, invalid) = (
        format!("{executor} · azione "),
        format!("{executor} · risposta non valida"),
    );
    TaskResult {
        task: task.into(),
        round,
        job: job.id.clone(),
        status: job.status.label().into(),
        completed: job.status == Status::Completed,
        gpt_tokens: job.total_gpt_tokens(),
        local_tokens: job.local_tokens,
        gpt_turns: job.gpt_turns + job.worker_gpt_turns,
        actions: count(&|line| line.starts_with(&action)),
        invalid: count(&|line| line.starts_with(&invalid)),
        edits: count(&|line| line.starts_with("Scritto ") && line.contains(" · EDIT: ")),
        writes: count(&|line| line.starts_with("Scritto ") && !line.contains(" · EDIT: ")),
        instant_checks: count(&|line| line.starts_with("Controllo immediato · cargo check")),
        upgrades: count(&|line| line.contains("esecutore passato a GPT")),
        ..Default::default()
    }
}

fn persist(config: &Config, folder: &Path, run: &Run) -> Result<()> {
    let history_file = config.folder.join("storico.json");
    let mut runs: Vec<Run> = fs::read(&history_file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let previous = runs
        .iter()
        .rev()
        .find(|old| old.name != run.name && !old.results.is_empty())
        .cloned();
    match runs.iter_mut().find(|old| old.name == run.name) {
        Some(old) => *old = run.clone(),
        None => runs.push(run.clone()),
    }
    fs::write(&history_file, serde_json::to_vec_pretty(&runs)?)?;
    fs::write(
        folder.join("risultati.json"),
        serde_json::to_vec_pretty(run)?,
    )?;
    fs::write(folder.join("SUITE.md"), report(run, previous.as_ref()))?;
    Ok(())
}

/// Per task: passed checks, runs, mean wall time and mean GPT and Mac tokens.
fn per_task(run: &Run) -> BTreeMap<String, (usize, usize, u64, u64, u64)> {
    let mut map: BTreeMap<String, (usize, usize, u64, u64, u64)> = BTreeMap::new();
    for result in &run.results {
        let entry = map.entry(result.task.clone()).or_default();
        entry.0 += usize::from(result.accepted);
        entry.1 += 1;
        entry.2 += result.wall_ms;
        entry.3 += result.gpt_tokens;
        entry.4 += result.local_tokens;
    }
    for entry in map.values_mut() {
        let runs = entry.1.max(1) as u64;
        entry.2 /= runs;
        entry.3 /= runs;
        entry.4 /= runs;
    }
    map
}

pub fn report(run: &Run, previous: Option<&Run>) -> String {
    let cell = |text: &str| text.replace('|', "/").replace(['\r', '\n'], " ");
    let label = |id: &str| {
        tasks()
            .iter()
            .find(|task| task.id == id)
            .map_or(id.to_owned(), |task| task.label.to_owned())
    };
    let accepted = run.results.iter().filter(|r| r.accepted).count();
    let completed = run.results.iter().filter(|r| r.completed).count();
    let total = run.results.len();
    let mut text = format!(
        "# Suite di collaudo · {}\n\nDueAgenti v{} · {} · {total} esecuzioni.\n\nSquadra:\n\n{}\n\nLa verifica della suite è indipendente dagli agenti: test nascosti copiati solo a incarico finito, uscite del programma e confronti esatti. «Agenti» indica se l'incarico è stato consegnato con prove verificate. La conversazione fra gli agenti di ogni incarico è nei file `CHAT-<incarico>-<giro>.md` di questa cartella.\n\n## Riepilogo\n\nVerifica della suite superata: {accepted}/{total} · consegnati dagli agenti: {completed}/{total} · tempo {} · token GPT {} · token Mac {}.\n\n## Esecuzioni\n\n| Incarico | Giro | Agenti | Verifica suite | Tempo | Token GPT | Token Mac | Azioni | Non valide | EDIT / WRITE | Note |\n|---|---:|---|---|---:|---:|---:|---:|---:|---:|---|\n",
        run.name,
        run.version,
        utc(run.started_ms),
        run.team
            .iter()
            .map(|member| format!("- {member}"))
            .collect::<Vec<_>>()
            .join("\n"),
        minutes(run.results.iter().map(|r| r.wall_ms).sum()),
        run.results.iter().map(|r| r.gpt_tokens).sum::<u64>(),
        run.results.iter().map(|r| r.local_tokens).sum::<u64>(),
    );
    for result in &run.results {
        let mut note = result.note.clone();
        if !result.error.is_empty() {
            note.push_str(&format!(" · errore: {}", result.error));
        }
        if result.upgrades > 0 {
            note.push_str(" · Esecutore passato a GPT");
        }
        text.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} / {} | {} |\n",
            cell(&label(&result.task)),
            result.round,
            if result.completed {
                "consegnato".to_owned()
            } else {
                cell(&result.status)
            },
            if result.accepted {
                "superata"
            } else {
                "fallita"
            },
            minutes(result.wall_ms),
            result.gpt_tokens,
            result.local_tokens,
            result.actions,
            result.invalid,
            result.edits,
            result.writes,
            cell(&note)
        ));
    }
    if let Some(previous) = previous {
        text.push_str(&format!(
            "\n## Confronto con {} (v{})\n\nValori medi per incarico; la verifica riporta superate su esecuzioni.\n\n| Incarico | Verifica | Tempo | Token GPT | Token Mac |\n|---|---|---|---|---|\n",
            previous.name, previous.version
        ));
        let before = per_task(previous);
        for (task, now) in per_task(run) {
            let Some(old) = before.get(&task) else {
                continue;
            };
            text.push_str(&format!(
                "| {} | {}/{} → {}/{} | {} → {} | {} → {} | {} → {} |\n",
                cell(&label(&task)),
                old.0,
                old.1,
                now.0,
                now.1,
                minutes(old.2),
                minutes(now.2),
                old.3,
                now.3,
                old.4,
                now.4
            ));
        }
    }
    text
}

/// "42 s" or "3 min 05 s".
pub fn minutes(ms: u64) -> String {
    let seconds = ms / 1000;
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min {:02} s", seconds / 60, seconds % 60)
    }
}

/// Civil date in UTC from milliseconds since the epoch.
fn civil(ms: u64) -> (i64, u32, u32, u64) {
    let days = (ms / 86_400_000) as i64;
    let seconds_of_day = ms / 1000 % 86_400;
    // Howard Hinnant's days-to-civil algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day, seconds_of_day)
}

pub(super) fn utc(ms: u64) -> String {
    let (year, month, day, seconds) = civil(ms);
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02} UTC",
        seconds / 3600,
        seconds % 3600 / 60
    )
}

pub(crate) fn stamp(ms: u64) -> String {
    let (year, month, day, seconds) = civil(ms);
    format!(
        "{year}{month:02}{day:02}-{:02}{:02}{:02}",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, files: Vec<(&'static str, String)>) {
        for (path, content) in files {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
    }

    /// Every task starts unsolved, its reference solution passes the suite's check and, for Rust
    /// projects, the visible tests the agents see.
    #[test]
    fn every_task_is_solvable_and_its_check_rejects_the_starting_files() {
        let stop = AtomicBool::new(false);
        for task in tasks() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            write(root, (task.files)());
            let (before, note) = (task.accept)(root, &stop).unwrap();
            assert!(!before, "{} risolto in partenza: {note}", task.id);
            write(root, (task.reference)());
            let (after, note) = (task.accept)(root, &stop).unwrap();
            assert!(after, "{} · riferimento respinto: {note}", task.id);
            if root.join("tests/visibili.rs").is_file() {
                let visible = provider::hidden("cargo.exe")
                    .args(["test", "--offline", "--quiet"])
                    .current_dir(root)
                    .output()
                    .unwrap();
                assert!(
                    visible.status.success(),
                    "{} · test visibili: {}",
                    task.id,
                    String::from_utf8_lossy(&visible.stdout)
                );
            }
        }
        // The long file hides the alarm beyond what `read` returns.
        let source = long_source(ALARM_OLD);
        assert!(source.len() > 27_000 && source.find(ALARM_OLD).unwrap() > 18_000);
    }

    #[test]
    fn checks_explain_typical_failures() {
        let stop = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, long_files());
        let truncated = long_source(ALARM_NEW)[..15_000].to_owned();
        fs::write(root.join("src/lib.rs"), &truncated).unwrap();
        let (_, note) = long_accept(root, &stop).unwrap();
        assert_eq!(note, "soglia o commento non aggiornati");
        fs::write(
            root.join("src/lib.rs"),
            long_source(ALARM_NEW).replace("    7\n", "    77\n"),
        )
        .unwrap();
        let (_, note) = long_accept(root, &stop).unwrap();
        assert!(note.starts_with("altre righe cambiate"), "{note}");

        fs::write(root.join("lettera.txt"), LETTER.replace("perche", "perché")).unwrap();
        let (_, note) = letter_accept(root, &stop).unwrap();
        assert_eq!(note, "correzioni mancanti: qual è, d'accordo, proprie");

        fs::write(
            root.join("riepilogo.md"),
            "# Riepilogo vendite primo trimestre\n\n| Regione | Totale |\n|---|---|\n| Sud | 2626.15 |\n| Nord | 3590.70 |\n| Centro | 2255.30 |\n\nMarzo: 3015.70 euro.\n",
        )
        .unwrap();
        let (passed, note) = sales_accept(root, &stop).unwrap();
        assert!(!passed);
        assert_eq!(
            note,
            "totale di Centro diverso da 2255.35; regioni non ordinate dal totale maggiore"
        );
        for (text, value) in [
            ("3.590,70 €", 3590.70),
            ("3590,70", 3590.70),
            ("€ 3,590.70", 3590.70),
            ("2626.15", 2626.15),
            ("1.234", 1234.0),
            ("**2.255,35**", 2255.35),
        ] {
            assert_eq!(amount(text), Some(value), "{text}");
        }
        assert_eq!(amount("Nord"), None);
    }

    #[test]
    fn runner_measures_each_job_compares_runs_and_keeps_history() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let settings: Settings = serde_json::from_value(json!({
            "roles": null,
            "workspace": dir.path(),
            "base": "http://127.0.0.1:1/v1",
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "allow_process": false,
            "allow_web": false
        }))
        .unwrap();
        let config = Config {
            folder: dir.path().join("suite"),
            tasks: vec!["testo".into(), "documento".into()],
            repetitions: 1,
            settings,
        };
        let lines = std::cell::RefCell::new(Vec::new());
        let progress = |line: &str| lines.borrow_mut().push(line.to_owned());
        // First run: the agents solve the letter but leave the summary unwritten.
        let first = run_with(
            &config,
            &AtomicBool::new(false),
            &progress,
            &|job, _, notify| {
                let root = job.settings.workspace.clone();
                assert!(
                    job.settings.allow_process
                        && job
                            .comparison
                            .as_deref()
                            .unwrap()
                            .starts_with("Suite · giro-")
                );
                if root.join("lettera.txt").is_file() {
                    fs::write(root.join("lettera.txt"), corrected_letter())?;
                    event(job, &notify, "Esecutore · azione 1 · Correggi")?;
                    event(
                        job,
                        &notify,
                        "Scritto lettera.txt (300 byte) · EDIT: 4 blocchi applicati",
                    )?;
                    job.local_tokens = 1200;
                    job.status = Status::Completed;
                    save(job)
                } else {
                    event(job, &notify, "Esecutore · risposta non valida, riprovo")?;
                    bail!("Mac irraggiungibile")
                }
            },
        )
        .unwrap();
        assert_eq!(first.results.len(), 2);
        let letter = first.results.iter().find(|r| r.task == "testo").unwrap();
        assert!(letter.completed && letter.accepted, "{letter:?}");
        assert_eq!(
            (
                letter.actions,
                letter.edits,
                letter.writes,
                letter.local_tokens
            ),
            (1, 1, 0, 1200)
        );
        let summary = first
            .results
            .iter()
            .find(|r| r.task == "documento")
            .unwrap();
        assert!(!summary.completed && !summary.accepted);
        assert_eq!(
            (summary.invalid, summary.error.as_str()),
            (1, "Mac irraggiungibile")
        );
        assert_eq!(summary.note, "riepilogo.md mancante");
        assert!(
            lines
                .borrow()
                .iter()
                .any(|line| line == "Correzione di un testo · Scritto lettera.txt (300 byte) · EDIT: 4 blocchi applicati")
        );
        // Suite jobs never become the job to resume in the window, even with the highest id.
        let mut newest = Job::new("Suite".into(), config.settings.clone());
        newest.id = format!("zzzz-suite-{}", std::process::id());
        newest.comparison = Some(format!("Suite · {}", first.name));
        save(&newest).unwrap();
        assert!(last_job().unwrap().is_none_or(|job| job.id != newest.id));

        // Second run: both pass, and the report compares with the first.
        let second = run_with(&config, &AtomicBool::new(false), &|_| {}, &|job, _, _| {
            let root = job.settings.workspace.clone();
            if root.join("lettera.txt").is_file() {
                write(&root, letter_reference());
                // A collaboration leaves its ledgers, which close the chat file.
                job.collaboration = Some(collaboration::State {
                    outcome: "Lettera corretta dal capo".into(),
                    ..Default::default()
                });
            } else {
                write(&root, sales_reference());
            }
            job.status = Status::Completed;
            Ok(())
        })
        .unwrap();
        assert_ne!(first.name, second.name);
        let folder = config.folder.join(&second.name);
        let report = fs::read_to_string(folder.join("SUITE.md")).unwrap();
        assert!(
            report.contains("Verifica della suite superata: 2/2"),
            "{report}"
        );
        assert!(
            report.contains(&format!("## Confronto con {}", first.name)),
            "{report}"
        );
        assert!(report.contains("- Modo · Squadra"), "{report}");
        let chat = fs::read_to_string(folder.join("CHAT-testo-1.md")).unwrap();
        assert!(
            chat.contains("## Registri della Collaborazione")
                && chat.contains("Lettera corretta dal capo"),
            "{chat}"
        );
        let chat = fs::read_to_string(folder.join("CHAT-documento-1.md")).unwrap();
        assert!(!chat.contains("Registri della Collaborazione"), "{chat}");
        assert!(
            report.contains("| Documento da dati | 0/1 → 1/1 |"),
            "{report}"
        );
        let runs: Vec<Run> =
            serde_json::from_slice(&fs::read(config.folder.join("storico.json")).unwrap()).unwrap();
        assert_eq!(runs.len(), 2);
        assert!(folder.join("documento-1/vendite.csv").is_file());

        // A stop request ends the suite before the next task.
        let stop = AtomicBool::new(true);
        let stopped = run_with(&config, &stop, &|_| {}, &|_, _, _| unreachable!()).unwrap();
        assert!(stopped.results.is_empty());
    }

    /// Answers like the Mac by role: plan, Executor turns, verdict and lesson. Unknown prompts get
    /// an error, recorded for the assertion message.
    fn fake_mac(executor: Vec<String>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            let mut turn = 0;
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { break };
                let mut input = BufReader::new(&mut socket);
                let mut request = String::new();
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    if input.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                    if request.is_empty() {
                        request = header.trim().to_owned();
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = input.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body).into_owned();
                let reply = if request.starts_with("GET") {
                    Some(json!({"data":[{"id":"fixture","meta":{"n_ctx":65536}}]}))
                } else {
                    let system = serde_json::from_str::<Value>(&body)
                        .ok()
                        .and_then(|v| v["messages"][0]["content"].as_str().map(str::to_owned))
                        .unwrap_or_default();
                    let content = if system.starts_with("You are DueAgenti's executor") {
                        turn += 1;
                        Some(executor[(turn - 1).min(executor.len() - 1)].clone())
                    } else if body.contains("milestones") {
                        Some(r#"{"research":false,"visual":"none","critique":false,"milestones":[{"goal":"Correggi la lettera","criteria":["lettera.txt contiene le quattro correzioni e nient'altro di diverso"]}]}"#.to_owned())
                    } else if body.contains("Answer only APPROVA") {
                        Some("APPROVA".to_owned())
                    } else if body.contains("reusable project lesson") {
                        Some("Rileggere il file dopo correzioni puntuali.".to_owned())
                    } else {
                        log.lock().unwrap().push(clip(&system, 300));
                        None
                    };
                    content.map(|text| json!({"choices":[{"finish_reason":"stop","message":{"content":text}}],"usage":{"total_tokens":50}}))
                };
                match reply {
                    Some(reply) => {
                        let body = reply.to_string();
                        let _ = write!(
                            socket,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    None => {
                        let _ = write!(
                            socket,
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                    }
                }
            }
        });
        (base, seen)
    }

    #[test]
    fn real_agents_fix_the_letter_with_block_edits_and_the_suite_confirms() {
        test_storage();
        let dir = tempfile::tempdir().unwrap();
        let first = "<<<<<<< SEARCH
le scrivo perche la riunione di giovedì è stata spostata. Mi faccia sapere qual'è l'orario
che preferisce: io sono daccordo con qualsiasi proposta, anche nel pomeriggio.
=======
le scrivo perché la riunione di giovedì è stata spostata. Mi faccia sapere qual è l'orario
che preferisce: io sono d'accordo con qualsiasi proposta, anche nel pomeriggio.
>>>>>>> REPLACE
";
        // The second block is not a whole line: nothing is applied and the Executor retries.
        let wrong = format!(
            "EDIT lettera.txt
{first}<<<<<<< SEARCH
le propie note
=======
le proprie note
>>>>>>> REPLACE
"
        );
        let right = format!(
            "EDIT lettera.txt
{first}<<<<<<< SEARCH
Come promesso, le invio il programma aggiornato con le propie note a margine.
=======
Come promesso, le invio il programma aggiornato con le proprie note a margine.
>>>>>>> REPLACE
"
        );
        let (base, unknown) = fake_mac(vec![
            wrong,
            right,
            r#"{"action":"read","path":"lettera.txt"}"#.into(),
            "FINISH lettera.txt".into(),
        ]);
        let settings: Settings = serde_json::from_value(json!({
            "roles": null,
            "workspace": dir.path(),
            "base": base,
            "qwen": "fixture",
            "gpt": "",
            "effort": "",
            "max_reviews": 1,
            "review_gpt": false,
            "allow_process": false,
            "allow_web": false
        }))
        .unwrap();
        let config = Config {
            folder: dir.path().join("suite"),
            tasks: vec!["testo".into()],
            repetitions: 1,
            settings,
        };
        let outcome = run(&config, &AtomicBool::new(false), &|_| {}).unwrap();
        let result = &outcome.results[0];
        assert!(
            result.completed && result.accepted,
            "{result:?}\nRichieste non previste: {:?}\nCronologia: {:#?}",
            unknown.lock().unwrap(),
            history(&result.job).unwrap()
        );
        assert_eq!((result.edits, result.writes), (1, 0), "{result:?}");
        assert!(
            history(&result.job).unwrap().iter().any(
                |line| line.contains("Nessuna modifica applicata a lettera.txt. blocco 2 di 2")
            )
        );
        assert!(result.local_tokens > 0 && result.actions >= 3, "{result:?}");
        // The whole conversation sits beside the task folder: plan, Executor turns and verdict.
        let conversation =
            fs::read_to_string(config.folder.join(&outcome.name).join("CHAT-testo-1.md")).unwrap();
        for expected in [
            "# Chat degli agenti · Correzione di un testo · giro 1",
            "· Orchestratore · Mac · fixture ·",
            "· Esecutore · Mac · fixture ·",
            "le propie note",
            "FINISH lettera.txt",
            "· Verificatore · Mac · fixture ·",
            "APPROVA",
        ] {
            assert!(
                conversation.contains(expected),
                "{expected}\n{conversation}"
            );
        }
        let report =
            fs::read_to_string(config.folder.join(&outcome.name).join("SUITE.md")).unwrap();
        assert!(report.contains("`CHAT-<incarico>-<giro>.md`"), "{report}");
        assert!(
            report.contains("| Correzione di un testo | 1 | consegnato | superata |"),
            "{report}"
        );
    }

    #[test]
    fn roles_move_to_the_mac_and_keep_the_rest_of_the_team() {
        let mut settings: Settings = serde_json::from_value(json!({
            "roles": {"orchestrator": {"Model": "gpt-a"}, "executor": {"Model": "gpt-a"}, "learning": {"Model": "gpt-a"}},
            "workspace": "",
            "base": "http://127.0.0.1:1",
            "qwen": "DISATTIVATO",
            "gpt": "gpt-a",
            "effort": "low",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false
        }))
        .unwrap();
        let error = team_on_mac(&mut settings.clone(), None, None, &["esecutore".into()])
            .unwrap_err()
            .to_string();
        assert!(error.contains("--modello-mac"), "{error}");
        let error = team_on_mac(
            &mut settings.clone(),
            None,
            Some("q".into()),
            &["cuoco".into()],
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("Ruolo sconosciuto: cuoco") && error.contains("apprendimento"),
            "{error}"
        );
        team_on_mac(
            &mut settings,
            Some("http://mac:8007/v1".into()),
            Some("qwen4".into()),
            &["Esecutore".into(), " apprendimento".into()],
        )
        .unwrap();
        assert_eq!(
            (settings.base.as_str(), settings.qwen.as_str()),
            ("http://mac:8007/v1", "qwen4")
        );
        assert_eq!(settings.model_for(Role::Executor), "qwen4");
        assert_eq!(settings.model_for(Role::Learning), "qwen4");
        assert_eq!(settings.model_for(Role::Orchestrator), "gpt-a");
        assert!(settings.route(Role::Verifier) != Route::Local);
    }

    #[test]
    fn gpt_roles_take_another_model_and_the_mac_keeps_its_roles() {
        let mut settings: Settings = serde_json::from_value(json!({
            "roles": {"orchestrator": {"Model": "gpt-a"}, "executor": "Local", "verifier": "Subscription"},
            "workspace": "",
            "base": "http://127.0.0.1:1",
            "qwen": "qwen4",
            "gpt": "gpt-a",
            "effort": "low",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false
        }))
        .unwrap();
        let available = ["gpt-a".to_owned(), "gpt-b".to_owned()];
        let error = team_on_gpt(&mut settings.clone(), "gpt-c", &available)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("non disponibile: gpt-c") && error.contains("gpt-a, gpt-b"),
            "{error}"
        );
        team_on_gpt(&mut settings, "gpt-b", &available).unwrap();
        assert_eq!(settings.gpt, "gpt-b");
        assert_eq!(settings.model_for(Role::Orchestrator), "gpt-b");
        assert_eq!(settings.model_for(Role::Verifier), "gpt-b");
        // Not in the saved assignment: the subscription model.
        assert_eq!(settings.model_for(Role::Strategist), "gpt-b");
        assert!(settings.route(Role::Executor) == Route::Local);
        assert_eq!(settings.model_for(Role::Executor), "qwen4");
    }

    #[test]
    fn gpt_reasoning_takes_both_names_and_leaves_the_mac_alone() {
        assert_eq!(reasoning_level("medium").unwrap(), Effort::Medium);
        assert_eq!(reasoning_level(" BASSO ").unwrap(), Effort::Low);
        assert_eq!(reasoning_level("Molto-alto").unwrap(), Effort::Xhigh);
        let error = reasoning_level("enorme").unwrap_err().to_string();
        assert!(
            error.contains("sconosciuto: enorme")
                && error.contains("low, medium, high, xhigh, max"),
            "{error}"
        );
        let mut settings: Settings = serde_json::from_value(json!({
            "roles": {"orchestrator": {"Model": "gpt-6.1-sol"}, "executor": "Local", "verifier": {"Model": "gpt-nuovo"}},
            "workspace": "",
            "base": "http://127.0.0.1:1",
            "qwen": "qwen4",
            "gpt": "gpt-6.1-sol",
            "effort": "low",
            "max_reviews": 1,
            "allow_process": true,
            "allow_web": false
        }))
        .unwrap();
        // Before the option the GPT roles reason at the default level, high.
        assert_eq!(
            team_lines(&settings)[0],
            "Orchestratore · ChatGPT · gpt-6.1-sol · ragionamento alto"
        );
        // An unknown model documents only low, medium and high.
        let error = gpt_reasoning(&mut settings.clone(), Effort::Xhigh)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("molto alto") && error.contains("gpt-nuovo"),
            "{error}"
        );
        gpt_reasoning(&mut settings, Effort::Medium).unwrap();
        assert_eq!(settings.reasoning_for(Role::Orchestrator), Effort::Medium);
        assert_eq!(settings.reasoning_for(Role::Strategist), Effort::Medium);
        assert_eq!(settings.reasoning_for(Role::Verifier), Effort::Medium);
        assert!(!settings.reasoning.contains_key(&Role::Executor));
        assert_eq!(settings.effort, "medium");
        let team = team_lines(&settings);
        assert_eq!(
            team[0],
            "Orchestratore · ChatGPT · gpt-6.1-sol · ragionamento medio"
        );
        assert_eq!(team[2], "Esecutore · Mac · qwen4");
        assert_eq!(
            team[3],
            "Verificatore · ChatGPT · gpt-nuovo · ragionamento medio"
        );
    }

    #[test]
    fn dates_and_durations_read_naturally() {
        // 7 December 2026, 14:05:09 UTC.
        let ms = 1_796_652_309_000;
        assert_eq!(utc(ms), "2026-12-07 14:05 UTC");
        assert_eq!(stamp(ms), "20261207-140509");
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(951_782_400_000), "2000-02-29 00:00 UTC");
        assert_eq!(minutes(42_900), "42 s");
        assert_eq!(minutes(185_000), "3 min 05 s");
    }
}
