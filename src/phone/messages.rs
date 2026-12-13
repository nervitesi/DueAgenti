//! Optional structured phone fields; the original {job,testo} request remains valid.
use super::*;
use engine::piazza::{self, inbox};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    job: String,
    testo: String,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    mode: inbox::Mode,
    #[serde(default)]
    thread_id: String,
    #[serde(default)]
    recipients: Vec<String>,
    #[serde(default)]
    reply_to: Option<String>,
}
pub(super) fn write(request: &Request, phone: &Phone) -> Result<Value> {
    let written: Written = serde_json::from_slice(&request.body).context("Richiesta non valida")?;
    let nonce = written.nonce.unwrap_or_else(inbox::fresh_nonce);
    anyhow::ensure!(
        !nonce.is_empty() && nonce.len() <= 96,
        "Identificativo invio fuori limite"
    );
    let source = format!("phone:{}", phone.id);
    let scoped_nonce = format!("{}:{nonce}", phone.id);
    let input = inbox::Input {
        mode: written.mode,
        text: written.testo,
        thread_id: written.thread_id,
        recipients: written.recipients,
        reply_to: written.reply_to,
    };
    // answer authenticated this exact token; recheck after parsing, before admitting any input.
    anyhow::ensure!(
        request
            .token
            .as_deref()
            .and_then(phone_of)
            .is_some_and(|p| p.id == phone.id),
        "Telefono non più abbinato"
    );
    chat::addressed(&written.job, &scoped_nonce, &source, input)?;
    Ok(json!({"fatto":true,"nonce":nonce}))
}
pub(super) fn metadata(job: &Job) -> Value {
    if job.settings.mode != engine::WorkMode::Piazza {
        return Value::Null;
    }
    json!({"schema":1,"current_thread":job.piazza.as_ref().map(|s|&s.current_thread),
        "closed":job.piazza.as_ref().is_some_and(|s|s.closed),"waiting":job.piazza.as_ref().is_some_and(|s|s.waiting),
        "threads":job.piazza.as_ref().map(|s|s.threads.values().collect::<Vec<_>>()).unwrap_or_default(),
        "voices":job.settings.piazza.as_ref().map(|c|c.profiles.values().map(|p|json!({"id":p.id.key(),"label":p.id.label(),"enabled":p.enabled})).collect::<Vec<_>>()).unwrap_or_default(),
        "notice":"I destinatari assegnano attenzione; i messaggi sono condivisi nella stanza. Nessun permesso viene concesso dal telefono."})
}
fn dto(event: piazza::events::Event) -> Result<Value> {
    piazza::events::verify(&event)?;
    let c = &event.contribution;
    Ok(
        json!({"schema":event.schema,"job_id":event.job_id,"event_id":event.event_id,"seq":event.seq,
        "utc_ms":event.utc_ms,"author":event.author,"goal_revision":event.goal_revision,"sha256":event.payload_sha256,
        "kind":c.kind,"thread_id":c.thread_id,"reply_to":c.reply_to,"recipients":c.recipients,
        "idea_id":c.idea_id,"text":c.text,"proposal":c.proposal,"evidence_ids":c.evidence_ids,
        "would_change_my_mind":c.would_change_my_mind,"has_action_proposal":c.requested_action.is_some()}),
    )
}
pub(super) fn read(request: &Request) -> Result<Value> {
    let job = the_job(request)?;
    anyhow::ensure!(
        job.settings.mode == engine::WorkMode::Piazza,
        "Questa sessione non è una Piazza"
    );
    if let Some(id) = request.param("id") {
        let seq = id
            .strip_prefix('m')
            .and_then(|n| n.parse::<u64>().ok())
            .filter(|n| *n > 0)
            .context("ID messaggio non valido")?;
        let event =
            piazza::events::get(&job.id, seq)?.context("Messaggio assente da questo incarico")?;
        return Ok(json!({"event":dto(event)?}));
    }
    let number = |key: &str| -> Result<Option<u64>> {
        request
            .param(key)
            .map(|s| {
                s.parse::<u64>()
                    .with_context(|| format!("Cursore {key} non valido"))
            })
            .transpose()
    };
    let (after, before) = (number("dopo")?, number("prima")?);
    anyhow::ensure!(after.is_none() || before.is_none(), "Usa un solo cursore");
    let limit = request
        .param("limit")
        .map(|s| s.parse::<usize>())
        .transpose()
        .context("Limite pagina non valido")?
        .unwrap_or(PAGE);
    let position = if let Some(n) = after {
        piazza::events::Window::After(n)
    } else if let Some(n) = before {
        piazza::events::Window::Before(n)
    } else {
        piazza::events::Window::Tail
    };
    let events = piazza::events::window(&job.id, position, request.param("thread_id"), limit)?;
    let rows = events.into_iter().map(dto).collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"job":job.id,"events":rows,"piazza":metadata(&job),"order":"seq ascending; cursors are job scoped"}),
    )
}

pub(super) fn participants(job: &Job, latest: &[chat::Message]) -> Result<Vec<Value>> {
    let Some(config) = job
        .settings
        .piazza
        .as_ref()
        .filter(|_| job.settings.mode == engine::WorkMode::Piazza)
    else {
        return Ok(live_ui::now(job, latest)
            .into_iter()
            .map(serde_json::to_value)
            .collect::<serde_json::Result<Vec<_>>>()?);
    };
    let running = saved::running(&job.id)?;
    Ok(config.profiles.values().map(|p| {
        let last=job.usage.iter().rev().find(|c|c.voice_id==Some(p.id));
        let active=running && latest.iter().any(|m|m.agent==p.id.agent() && m.state==chat::State::Working);
        let [r,g,b,_]=chat_ui::color(&p.id.agent()).to_array();
        let state=if !p.enabled {"disattivata".to_string()}else if active {"richiesta in corso".into()}
            else if let Some(call)=last {call.status.clone()}else {"configurata · disponibilità da verificare".into()};
        json!({"voice_id":p.id.key(),"nome":p.id.label(),"stato":state,"parla":active,
            "modello":last.map_or_else(||format!("configurato: {}",p.model(&job.settings)),|c|format!("richiesto: {}",c.model)),
            "configured_model":p.model(&job.settings),"requested_model":last.map(|c|&c.model),"effective_model":null,
            "luogo":last.map_or_else(||if p.route==engine::Route::Local {"Mac configurato"}else{"ChatGPT configurato"},|c|c.provider.as_str()),
            "ragionamento":last.map_or_else(||if p.route==engine::Route::Local {"massimo"}else{p.effort.label()},|c|c.effort.as_str()),
            "token":last.and_then(|c|c.total),"colore":format!("#{r:02x}{g:02x}{b:02x}")})
    }).collect())
}

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
