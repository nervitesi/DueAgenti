//! What the phone reads of the saved work: the jobs whose agents have spoken, the chat of one of
//! them a page at a time, and whether the process that runs it is still alive. It reads what the
//! window reads, so a meeting run by another DueAgenti, as one started from the command line, is
//! followed the same way.

use super::*;
use rusqlite::OptionalExtension;

/// A job whose agents have spoken, with its latest turn.
pub struct Listed {
    pub job: Job,
    /// When its latest turn was saved.
    pub ms: u64,
}

/// The jobs whose agents spoke last, latest first.
pub fn jobs(limit: usize) -> Result<Vec<Listed>> {
    let conn = db()?;
    let mut query = conn.prepare(
        "SELECT MAX(c.seq), MAX(c.ms), j.data FROM chats c JOIN jobs j ON j.id=c.job GROUP BY c.job ORDER BY MAX(c.seq) DESC LIMIT ?1",
    )?;
    let rows = query
        .query_map(params![limit as i64], |row| {
            Ok((row.get::<_, i64>(1)?, row.get::<_, String>(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(ms, data)| {
            Some(Listed {
                job: serde_json::from_str(&data).ok()?,
                ms: ms.max(0) as u64,
            })
        })
        .collect())
}

/// The saved job with this id.
pub fn job(id: &str) -> Result<Option<Job>> {
    db()?
        .query_row("SELECT data FROM jobs WHERE id=?1", params![id], |row| {
            row.get::<_, String>(0)
        })
        .optional()?
        .map(|data| Ok(serde_json::from_str(&data)?))
        .transpose()
}

/// At most `limit` turns of a job before turn `before`, oldest first: the end of a long chat
/// without reading it all.
pub fn before(job: &str, before: i64, limit: usize) -> Result<Vec<chat::Message>> {
    let first: Option<i64> = db()?
        .query_row(
            "SELECT seq FROM chats WHERE job=?1 AND seq<?2 ORDER BY seq DESC LIMIT 1 OFFSET ?3",
            params![job, before, limit.saturating_sub(1) as i64],
            |row| row.get(0),
        )
        .optional()?;
    let mut turns = chat::messages(job, first.map_or(0, |seq| seq - 1))?;
    turns.retain(|turn| turn.seq < before);
    Ok(turns)
}

/// Whether the process that saved the latest turn of the job lives: the job is at work there.
pub fn running(job: &str) -> Result<bool> {
    let owner: Option<String> = db()?
        .query_row(
            "SELECT owner FROM chats WHERE job=?1 AND owner<>'' ORDER BY seq DESC LIMIT 1",
            params![job],
            |row| row.get(0),
        )
        .optional()?;
    Ok(owner.is_some_and(|owner| chat::alive(&owner)))
}

/// The folder of a free task, such as `…\incarichi\incarico-20261211-224454`, beside its work.
pub fn folder(job: &Job) -> Option<PathBuf> {
    job.comparison
        .as_deref()?
        .strip_prefix(free_task::MARK)?
        .strip_prefix(" · ")?;
    job.settings.workspace.parent().map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_chat_comes_a_page_at_a_time() {
        test_storage();
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "roles": {"orchestrator": {"Model": "gpt-6.1-sol"}, "executor": "Local"},
            "workspace": r"D:\incarichi\incarico-telefono\lavoro", "base": "http://127.0.0.1:1/v1",
            "qwen": "qwen4-35b-a3b", "gpt": "gpt-6.1-sol", "effort": "", "max_reviews": 1,
            "allow_process": false, "allow_web": false, "mode": "meeting", "meeting_rounds": 30
        }))
        .unwrap();
        let mut job = Job::new("Una riunione per il telefono".into(), settings);
        job.comparison = Some(format!("{} · incarico-telefono", free_task::MARK));
        save(&job).unwrap();
        for word in ["uno", "due", "tre", "quattro", "cinque"] {
            chat::from_user(&job.id, word).unwrap();
        }
        let last = before(&job.id, i64::MAX, 2).unwrap();
        let words: Vec<_> = last.iter().map(|turn| turn.reply.as_str()).collect();
        assert_eq!(words, ["quattro", "cinque"]);
        let earlier = before(&job.id, last[0].seq, 10).unwrap();
        assert_eq!(earlier.len(), 3);
        assert_eq!(earlier[0].reply, "uno");
        assert!(!running(&job.id).unwrap());
        assert_eq!(
            folder(&job),
            Some(PathBuf::from(r"D:\incarichi\incarico-telefono"))
        );
        let listed = jobs(500).unwrap();
        let mine = listed
            .iter()
            .find(|listed| listed.job.id == job.id)
            .unwrap();
        assert_eq!(mine.ms, last[1].ms);
    }
}
