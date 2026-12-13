use crate::{chatgpt, provider};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) struct Renderer {
    executable: PathBuf,
    images: PathBuf,
    model: String,
}

pub(crate) struct Usage {
    pub input: u64,
    pub output: u64,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input.saturating_add(self.output)
    }
}

impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} token Codex · input {} · output {}",
            self.total(),
            self.input,
            self.output
        )
    }
}

#[cfg(windows)]
fn executable() -> Result<PathBuf> {
    let output = provider::hidden("powershell.exe")
        .args([
            "-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
            "[Console]::OutputEncoding = [Text.Encoding]::UTF8; (Get-AppxPackage -Name OpenAI.Codex | Sort-Object Version -Descending | Select-Object -First 1).InstallLocation",
        ])
        .output()
        .context("Ricerca dell'app ufficiale Codex")?;
    let location = String::from_utf8(output.stdout)?;
    let path = Path::new(location.trim()).join("app/resources/codex.exe");
    ensure!(
        output.status.success() && path.is_absolute() && path.is_file(),
        "La grafica raster richiede l'app ufficiale Codex per Windows"
    );
    Ok(path)
}

#[cfg(not(windows))]
fn executable() -> Result<PathBuf> {
    Ok(PathBuf::from("codex"))
}

fn codex(executable: &Path) -> Command {
    let mut command = provider::hidden(executable);
    for name in [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
    ] {
        command.env_remove(name);
    }
    command.stdin(Stdio::null());
    command
}

impl Renderer {
    pub(crate) fn connect(model: String) -> Result<Self> {
        let executable = executable()?;
        let output = codex(&executable).args(["login", "status"]).output()?;
        ensure!(
            output.status.success()
                && [output.stdout, output.stderr]
                    .iter()
                    .any(|stream| String::from_utf8_lossy(stream)
                        .lines()
                        .any(|line| line.trim() == "Logged in using ChatGPT")),
            "Per la grafica raster serve una sessione ChatGPT attiva nell'app ufficiale Codex"
        );
        let home = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                    .map(|path| PathBuf::from(path).join(".codex"))
            });
        let images = home
            .context("Cartella Codex non disponibile")?
            .join("generated_images");
        Ok(Self {
            executable,
            images,
            model,
        })
    }

    pub(crate) fn generate_asset(
        &self,
        prompt: &str,
        orientation: &str,
        transparent: bool,
    ) -> Result<(Vec<u8>, Usage)> {
        let directory = tempfile::tempdir()?;
        let events = tempfile::tempfile()?;
        let alpha = if transparent {
            "Use a genuinely transparent background and preserve its alpha channel."
        } else {
            "Use an opaque background."
        };
        let prompt = format!(
            "Use the native image_gen tool exactly once to generate one original raster PNG. Orientation: {orientation}. {alpha} Do not use the shell, API keys, external tools, SVG or code. If native image_gen is unavailable, report that.\n\n{prompt}"
        );
        let mut child = codex(&self.executable)
            .args([
                "-a",
                "never",
                "--disable",
                "shell_tool",
                "--no-daemon",
                "exec",
                "-C",
            ])
            .arg(directory.path())
            .args([
                "-s",
                "read-only",
                "--ephemeral",
                "--ignore-user-config",
                "--skip-git-repo-check",
                "--json",
                "-m",
            ])
            .arg(&self.model)
            .arg(prompt)
            .stdout(events.try_clone()?)
            .stderr(Stdio::null())
            .spawn()
            .context("Avvio del generatore nativo Codex")?;
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if started.elapsed() >= Duration::from_secs(360) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Generazione nativa Codex senza esito dopo 6 minuti");
            }
            std::thread::sleep(Duration::from_millis(250));
        };
        ensure!(
            status.success(),
            "Il generatore nativo Codex ha terminato con {status}"
        );
        use std::io::{Seek, SeekFrom};
        let mut events = events;
        events.seek(SeekFrom::Start(0))?;
        let (thread, usage) = read_turn(BufReader::new(events.take(2 * 1024 * 1024)))?;
        let folder = self.images.join(thread);
        ensure!(
            folder.is_dir() && !fs::symlink_metadata(&folder)?.is_symlink(),
            "Codex non ha prodotto un PNG nativo per questo turno"
        );
        let mut files = Vec::new();
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry.path().extension().is_some_and(|ext| ext == "png")
            {
                files.push(entry.path());
            }
        }
        let [file] = files.as_slice() else {
            bail!("Il turno Codex deve produrre esattamente un PNG nativo");
        };
        let mut png = Vec::new();
        const MAX_PNG: u64 = 32 * 1024 * 1024;
        fs::File::open(file)?
            .take(MAX_PNG + 1)
            .read_to_end(&mut png)?;
        ensure!(png.len() as u64 <= MAX_PNG, "PNG nativo troppo grande");
        chatgpt::validate_asset(&png, transparent)?;
        Ok((png, usage))
    }
}

fn read_turn(events: impl BufRead) -> Result<(String, Usage)> {
    let mut thread = None;
    let mut usage = None;
    for line in events.lines() {
        let line = line?;
        let event: Value = serde_json::from_str(&line).context("Evento JSONL Codex non valido")?;
        match event["type"].as_str() {
            Some("thread.started") => {
                let id = event["thread_id"]
                    .as_str()
                    .context("ID turno Codex assente")?;
                ensure!(
                    id.len() == 36
                        && id.bytes().enumerate().all(|(i, b)| {
                            if [8, 13, 18, 23].contains(&i) {
                                b == b'-'
                            } else {
                                b.is_ascii_hexdigit()
                            }
                        }),
                    "ID turno Codex non valido"
                );
                thread = Some(id.to_owned());
            }
            Some("turn.completed") => {
                let count = &event["usage"];
                usage = Some(Usage {
                    input: count["input_tokens"]
                        .as_u64()
                        .context("Input Codex non riportato")?,
                    output: count["output_tokens"]
                        .as_u64()
                        .context("Output Codex non riportato")?,
                });
            }
            Some("turn.failed") => bail!("Il turno grafico nativo Codex non è riuscito"),
            _ => {}
        }
    }
    Ok((
        thread.context("Turno Codex non identificato")?,
        usage.context("Turno Codex non completato")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_a_native_turn_directory_and_measures_usage() {
        let events =
            br#"{"type":"thread.started","thread_id":"01a21330-f1a8-7ca0-961f-414f519c2a7d"}
{"type":"item.completed","item":{"text":"C:/anywhere/example.png"}}
{"type":"turn.completed","usage":{"input_tokens":35543,"output_tokens":265}}
"#;
        let (thread, usage) = read_turn(&events[..]).unwrap();
        assert_eq!(thread, "01a21330-f1a8-7ca0-961f-414f519c2a7d");
        assert_eq!(usage.total(), 35808);
        assert!(
            read_turn(&br#"{"type":"thread.started","thread_id":"../../example.png"}"#[..])
                .is_err()
        );
    }
}
