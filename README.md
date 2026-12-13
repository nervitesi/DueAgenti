# DueAgenti 0.37.0

DueAgenti is a Windows desktop application for coordinating local and hosted language models. Piazza lets up to nine participants discuss a question, address messages to specific roles and turn a proposal into a task. Each role has its own model, permissions and limits. Persistent state supports pausing and resuming a task.

## Run an offline example

Use Windows x64, stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools, a Windows SDK and Node.js. The first Cargo build downloads dependencies unless they are already cached. In PowerShell, from the project directory, run the following commands.

```powershell
cargo build --release --locked
$folder = Join-Path $env:TEMP ("DueAgenti-" + [guid]::NewGuid())
Start-Process .\target\release\due-agenti.exe -ArgumentList ('--simulazione --cartella "' + $folder + '" --ritardo-ms 0') -Wait
Get-Content (Join-Path $folder 'esito-simulazione.json')
```

Look for `fixture_passed` set to true and `real_gpt_tokens` equal to zero. The coordinator writes and reads back a test file using fixed replies. This checks the workflow without measuring model quality.

## Test on Windows

```powershell
node --test tests/phone-compose.test.cjs
cargo test --locked
cargo test --release --locked
```

Some tests start local HTTP servers and need loopback connections. Four tests for live services are ignored by default. The original Windows release recorded 409 passing Rust tests in each profile and six passing JavaScript tests. This source package changes the default addresses and examples. Run the tests on your own build before deployment.

## Uso in italiano

DueAgenti coordina modelli locali e remoti. In Piazza puoi scegliere fino a nove voci, assegnare strumenti e limiti a ciascuna, discutere una proposta e trasformarla in un incarico. Puoi sospendere il lavoro e riprenderlo dalla sessione salvata.

Per provare il coordinatore senza usare modelli reali, esegui i comandi PowerShell sopra. Il risultato atteso è `fixture_passed` uguale a `true` e `real_gpt_tokens` uguale a zero. La simulazione scrive un file di prova e ne verifica il contenuto. I test HTTP richiedono connessioni locali a 127.0.0.1.

## Configuration / Configurazione

The local model endpoint defaults to `http://127.0.0.1:8007/v1`. Gitea defaults to `http://127.0.0.1:3000` and is disabled initially. Configure your own services and repository names before granting access. Live services may incur charges.

Prima di attivare i servizi, imposta gli indirizzi e i repository che vuoi utilizzare. Verifica le autorizzazioni per ogni voce e i costi dei servizi reali. Per aprire la finestra principale avvia `target\release\due-agenti.exe` senza parametri.

## License / Licenza

[Apache License 2.0](LICENSE) · [Notice](NOTICE)
