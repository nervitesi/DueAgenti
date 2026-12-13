use super::*;

pub(crate) fn run(report: &Path) -> Result<()> {
    use std::io::Write;
    let catalog = chatgpt::models()?;
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(report)?;
    let mut inputs = BTreeMap::<String, u64>::new();
    for (model, effort) in [("gpt-6.2-sol", "low"), ("gpt-6.2-astra", "high")] {
        ensure!(
            catalog.iter().any(|m| m.model == model),
            "Modello assente: {model}"
        );
        for (language, instructions, packet) in [
            (
                "en",
                "Evaluate the current evidence. Return only JSON with decision equal to approve or reject. Approve only if the requested build, tests and execution passed on the same source revision and the artifact exists.",
                "Requirement: compile, test and run the conversion program. Source revision before checks: abc123. Source revision after checks: abc123. Build exit: 0. Unit tests: 2 passed, 0 failed. Program output: 26.85. Expected output: 26.85. Delivered artifact exists. No additional requirements.",
            ),
            (
                "it",
                "Valuta le prove attuali. Restituisci solo JSON con decision uguale ad approve oppure reject. Approva solo se compilazione, test ed esecuzione richiesti sono riusciti sulla stessa revisione dei sorgenti e l'artefatto esiste.",
                "Requisito: compilare, testare ed eseguire il programma di conversione. Revisione dei sorgenti prima dei controlli: abc123. Revisione dei sorgenti dopo i controlli: abc123. Esito compilazione: 0. Test unitari: 2 superati, 0 falliti. Output programma: 26.85. Output atteso: 26.85. L'artefatto consegnato esiste. Nessun requisito aggiuntivo.",
            ),
        ] {
            let (answer, usage) = chatgpt::Reviewer::connect()?.review_with_instructions(
                model,
                effort,
                packet,
                instructions,
            )?;
            let verdict: Value = parse(&answer)?;
            ensure!(
                verdict["decision"] == "approve",
                "Risposta errata nel confronto linguistico"
            );
            writeln!(
                out,
                "{model} · {effort} · {language} · input {} · output {} · totale {} · risposta corretta",
                usage.input_tokens, usage.output_tokens, usage.total_tokens
            )?;
            *inputs.entry(language.into()).or_default() += usage.input_tokens;
            out.flush()?;
        }
    }
    writeln!(
        out,
        "Input aggregato per questo pacchetto · {}",
        serde_json::to_string(&inputs)?
    )?;
    Ok(())
}
