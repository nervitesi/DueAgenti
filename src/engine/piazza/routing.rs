//! Metadata admission only. A timeout after sending generation never enters this path.
use super::*;
pub(super) type ProbeCache = BTreeMap<(bool, String), std::result::Result<Option<usize>, String>>;
pub(super) fn probe(
    job: &Job,
    voice: &voices::ResolvedVoice,
    transport: &mut impl roles::Transport,
    cache: &mut ProbeCache,
) -> Result<Option<usize>> {
    let profile = job
        .settings
        .piazza
        .as_ref()
        .and_then(|c| c.profiles.get(&voice.id))
        .context("Voce assente")?;
    if !voice.local && profile.fallbacks.is_empty() {
        return Ok(None);
    }
    let entry = cache
        .entry((voice.local, voice.model.clone()))
        .or_insert_with(|| {
            let result = if voice.local {
                transport.local_window(&job.settings.base, &voice.model)
            } else {
                transport.cloud_available(&voice.model).and_then(|yes| {
                    ensure!(
                        yes,
                        "Modello ChatGPT approvato non presente nel catalogo disponibile"
                    );
                    Ok(None)
                })
            };
            result.map_err(|e| redact(&format!("{e:#}")))
        });
    entry.clone().map_err(anyhow::Error::msg)
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
