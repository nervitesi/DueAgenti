//! Durable, job-scoped group messages, separate from the bounded cache in the saved Job.
use super::*;
use collaboration::Post;
use std::sync::Mutex;

mod manage;
pub use manage::{Change, Provenance, change, export, provenance};

const VERSION: i64 = 6;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS memory_schema(version INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS memory_posts(
             job TEXT NOT NULL, seq INTEGER NOT NULL, author TEXT NOT NULL,
             recipient TEXT NOT NULL, body TEXT NOT NULL, stored_ms INTEGER NOT NULL,
             PRIMARY KEY(job,seq)
         );
         CREATE TABLE IF NOT EXISTS memory_metadata(
             job TEXT NOT NULL, seq INTEGER NOT NULL, app_version TEXT NOT NULL,
             provider TEXT NOT NULL, model TEXT NOT NULL, origin TEXT NOT NULL,
             sha256 TEXT NOT NULL, PRIMARY KEY(job,seq)
         );
         CREATE TABLE IF NOT EXISTS context_selections(
             job TEXT NOT NULL, seq INTEGER PRIMARY KEY, prepared_ms INTEGER NOT NULL,
             state TEXT NOT NULL, delta TEXT NOT NULL, input_sha256 TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS context_selections_job ON context_selections(job,seq);
         CREATE TABLE IF NOT EXISTS piazza_events(
             job TEXT NOT NULL,id TEXT NOT NULL,seq INTEGER NOT NULL,created_ms INTEGER NOT NULL,
             dedupe TEXT NOT NULL,payload_hash TEXT NOT NULL,data TEXT NOT NULL,
             PRIMARY KEY(job,id),UNIQUE(job,seq),UNIQUE(job,dedupe));
         CREATE TABLE IF NOT EXISTS piazza_inbox(
             seq INTEGER PRIMARY KEY AUTOINCREMENT,job TEXT NOT NULL,nonce TEXT NOT NULL,
             source TEXT NOT NULL,data TEXT NOT NULL,payload_hash TEXT NOT NULL,
             created_ms INTEGER NOT NULL,consumed_ms INTEGER,UNIQUE(job,nonce));
         CREATE INDEX IF NOT EXISTS piazza_inbox_pending ON piazza_inbox(job,consumed_ms,seq);
         CREATE TABLE IF NOT EXISTS piazza_payloads(
             job TEXT NOT NULL,id TEXT NOT NULL,sha256 TEXT NOT NULL,kind TEXT NOT NULL,
             data TEXT NOT NULL,created_ms INTEGER NOT NULL,PRIMARY KEY(job,id));
         CREATE TABLE IF NOT EXISTS input_receipts(
             job TEXT NOT NULL,source TEXT NOT NULL,nonce TEXT NOT NULL,payload_hash TEXT NOT NULL,
             chat_seq INTEGER NOT NULL,created_ms INTEGER NOT NULL,PRIMARY KEY(job,source,nonce));
         DELETE FROM memory_schema;
         INSERT INTO memory_schema(version) VALUES(6);";
const MAX_POST_BYTES: usize = 1_000_000;
static MIGRATION: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug)]
pub struct ArchivedPost {
    pub seq: u64,
    pub post: Post,
}

fn schema(conn: &Connection) -> Result<Option<i64>> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_schema')",
        [],
        |row| row.get(0),
    )?;
    if exists {
        Ok(Some(conn.query_row(
            "SELECT version FROM memory_schema",
            [],
            |row| row.get(0),
        )?))
    } else {
        Ok(None)
    }
}

pub(super) fn connection() -> Result<Connection> {
    let mut conn = db()?;
    if let Some(version) = schema(&conn)? {
        if version > VERSION {
            conn.pragma_update(None, "query_only", true)?;
            return Ok(conn);
        }
        if version == VERSION {
            return Ok(conn);
        }
    }
    let _local = MIGRATION
        .lock()
        .map_err(|_| anyhow::anyhow!("Migrazione memoria interrotta"))?;
    let _lease = recovery::Lease::acquire("schema-memoria-v1")?;
    // Another thread or process may have initialized it while this one waited.
    if let Some(version) = schema(&conn)? {
        ensure!(
            version <= VERSION,
            "Archivio memoria versione {version} non supportata"
        );
        if version == VERSION {
            return Ok(conn);
        }
    }
    let backups = storage()?.join("copie-sessioni");
    fs::create_dir_all(&backups)?;
    let backup = backups.join(format!(
        "prima-memoria-{}-{}.sqlite3",
        checkpoints::now_ms(),
        std::process::id()
    ));
    // SQLite takes a consistent snapshot, including concurrent commits, without copying credentials.
    conn.execute("VACUUM INTO ?1", params![backup.to_string_lossy()])?;
    let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    transaction.execute_batch(SCHEMA)?;
    transaction.commit()?;
    Ok(conn)
}

/// An older executable can inspect existing data but cannot migrate or overwrite future records.
pub(super) fn protect_future_schema(conn: &Connection) -> Result<bool> {
    if schema(conn)?.is_some_and(|version| version > VERSION) {
        conn.pragma_update(None, "query_only", true)?;
        return Ok(true);
    }
    Ok(false)
}

/// Append the full redacted message and the updated job cache in one transaction.
/// A failed transaction leaves both the caller's Job and the durable archive unchanged.
pub(super) fn append(job: &mut Job, from: &str, to: &str, text: &str) -> Result<()> {
    ensure_writable_job(job)?;
    let text = redact(text);
    ensure!(
        text.len() <= MAX_POST_BYTES,
        "Messaggio di {} byte oltre il limite dell'archivio di {MAX_POST_BYTES}",
        text.len()
    );
    let mut conn = connection()?;
    let transaction = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure_saved_writable(&transaction, &job.id)?;
    let mut updated = job.clone();
    let state = updated.collaboration.get_or_insert_with(Default::default);
    let stored: u64 = transaction.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM memory_posts WHERE job=?1",
        params![job.id],
        |row| row.get(0),
    )?;
    ensure!(
        stored == state.archive_next,
        "L'archivio è cambiato: rileggi l'incarico prima di continuare"
    );
    let now = checkpoints::now_ms();
    // Historical records contain only the old bounded cache. Mark that provenance explicitly.
    if state.archive_next == 0 && !state.posts.is_empty() {
        state.archive_partial = true;
        for post in &state.posts {
            state.archive_next += 1;
            transaction.execute(
                "INSERT INTO memory_posts(job,seq,author,recipient,body,stored_ms) VALUES(?1,?2,?3,?4,?5,?6)",
                params![job.id, state.archive_next, post.from, post.to, redact(&post.text), now],
            )?;
        }
    }
    ensure!(
        state.archive_next < i64::MAX as u64,
        "Sequenza archivio esaurita"
    );
    state.archive_next += 1;
    transaction.execute(
        "INSERT INTO memory_posts(job,seq,author,recipient,body,stored_ms) VALUES(?1,?2,?3,?4,?5,?6)",
        params![job.id, state.archive_next, from, to, text, now],
    )?;
    let seq = state.archive_next;
    manage::record(&transaction, job, seq, from, &text)?;
    state.posts.push(Post {
        from: from.into(),
        to: to.into(),
        text: clip(text.trim(), 20_000),
    });
    let excess = state.posts.len().saturating_sub(1_000);
    state.posts.drain(..excess);
    transaction.execute(
        "INSERT INTO jobs(id,data) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET data=excluded.data",
        params![job.id, serde_json::to_string(&updated)?],
    )?;
    transaction.commit()?;
    *job = updated;
    Ok(())
}

/// Stable sequence IDs are scoped to one job. Reading a page does not invoke a model.
pub fn page(job: &str, after: u64, limit: usize) -> Result<Vec<ArchivedPost>> {
    ensure!(
        (1..=2_000).contains(&limit),
        "La pagina deve contenere da 1 a 2000 messaggi"
    );
    ensure!(after <= i64::MAX as u64, "Sequenza fuori intervallo");
    let conn = connection()?;
    let mut query = conn.prepare(
        "SELECT seq,author,recipient,body FROM memory_posts WHERE job=?1 AND seq>?2 ORDER BY seq LIMIT ?3"
    )?;
    Ok(query
        .query_map(params![job, after, limit as i64], |row| {
            Ok(ArchivedPost {
                seq: row.get(0)?,
                post: Post {
                    from: row.get(1)?,
                    to: row.get(2)?,
                    text: row.get(3)?,
                },
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn index_page(job: &str, after: u64, limit: usize) -> Result<Vec<ArchivedPost>> {
    ensure!(
        (1..=100).contains(&limit) && after <= i64::MAX as u64,
        "Pagina indice fuori limite"
    );
    let conn = connection()?;
    let mut query=conn.prepare("SELECT seq,author,recipient,substr(body,1,160) FROM memory_posts WHERE job=?1 AND seq>?2 ORDER BY seq LIMIT ?3")?;
    Ok(query
        .query_map(params![job, after, limit as i64], |r| {
            Ok(ArchivedPost {
                seq: r.get(0)?,
                post: Post {
                    from: r.get(1)?,
                    to: r.get(2)?,
                    text: r.get(3)?,
                },
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Retrieve the exact archived body. Callers must supply the current job's id.
pub fn get(job: &str, seq: u64) -> Result<ArchivedPost> {
    ensure!(seq > 0, "I messaggi dell'archivio partono da 1");
    page(job, seq - 1, 1)?
        .into_iter()
        .next()
        .filter(|post| post.seq == seq)
        .with_context(|| format!("Messaggio {seq} non presente nell'incarico"))
}

#[derive(Clone, Debug)]
pub struct Search {
    pub phrase: String,
    pub author: String,
    pub app_version: String,
    pub after_id: u64,
    pub before_ms: Option<u64>,
    pub newest_first: bool,
    pub limit: usize,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            phrase: String::new(),
            author: String::new(),
            app_version: String::new(),
            after_id: 0,
            before_ms: None,
            newest_first: true,
            limit: 20,
        }
    }
}

/// Deterministic literal/author/version/reference-range/recency filters, scoped to one job.
pub fn search(job: &str, filter: &Search) -> Result<Vec<ArchivedPost>> {
    let phrase = filter.phrase.trim();
    ensure!(
        phrase.chars().count() <= 256
            && filter.author.len() <= 256
            && filter.app_version.len() <= 64,
        "Filtro troppo lungo"
    );
    ensure!(
        !phrase.is_empty()
            || !filter.author.is_empty()
            || !filter.app_version.is_empty()
            || filter.after_id > 0
            || filter.before_ms.is_some(),
        "Indica una frase o un filtro"
    );
    ensure!(
        (1..=100).contains(&filter.limit),
        "Richiedi da 1 a 100 risultati"
    );
    ensure!(
        filter.after_id <= i64::MAX as u64 && filter.before_ms.is_none_or(|t| t <= i64::MAX as u64),
        "Intervallo fuori limite"
    );
    let escaped = phrase
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_");
    let pattern = format!("%{escaped}%");
    let conn = connection()?;
    let mut statement = conn.prepare(
        "SELECT p.seq,p.author,p.recipient,p.body FROM memory_posts p
         LEFT JOIN memory_metadata m ON m.job=p.job AND m.seq=p.seq
         WHERE p.job=?1 AND (p.body LIKE ?2 ESCAPE '!' OR p.author LIKE ?2 ESCAPE '!')
         AND (?3='' OR p.author=?3) AND (?4='' OR m.app_version=?4)
         AND p.seq>?5 AND (?6 IS NULL OR p.stored_ms<=?6)
         ORDER BY CASE WHEN ?7 THEN -p.seq ELSE p.seq END LIMIT ?8",
    )?;
    Ok(statement
        .query_map(
            params![
                job,
                pattern,
                filter.author,
                filter.app_version,
                filter.after_id,
                filter.before_ms,
                filter.newest_first,
                filter.limit as i64
            ],
            |row| {
                Ok(ArchivedPost {
                    seq: row.get(0)?,
                    post: Post {
                        from: row.get(1)?,
                        to: row.get(2)?,
                        text: row.get(3)?,
                    },
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Literal phrase search for model recall; no arbitrary SQL or project identifier in the tool.
pub fn search_archive(job: &str, phrase: &str, limit: usize) -> Result<Vec<ArchivedPost>> {
    ensure!(
        !phrase.trim().is_empty(),
        "Cerca una frase da 1 a 256 caratteri"
    );
    ensure!((1..=20).contains(&limit), "Richiedi da 1 a 20 risultati");
    search(
        job,
        &Search {
            phrase: phrase.into(),
            limit,
            ..Default::default()
        },
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn job() -> Job {
        test_storage();
        let settings: Settings = serde_json::from_value(json!({
            "workspace": "", "base": "http://127.0.0.1:1/v1", "qwen": "fixture",
            "gpt": "gpt-6.1-sol", "effort": "", "max_reviews": 1,
            "allow_process": false, "allow_web": false
        }))
        .unwrap();
        Job::new("Archivio sintetico".into(), settings)
    }

    #[test]
    fn upgrading_v2_preserves_existing_messages_and_opaque_job_json_and_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE memory_schema(version INTEGER NOT NULL); INSERT INTO memory_schema VALUES(2);
            CREATE TABLE memory_posts(job TEXT NOT NULL,seq INTEGER NOT NULL,author TEXT NOT NULL,recipient TEXT NOT NULL,body TEXT NOT NULL,stored_ms INTEGER NOT NULL,PRIMARY KEY(job,seq));
            CREATE TABLE jobs(id TEXT PRIMARY KEY,data TEXT NOT NULL);
            INSERT INTO memory_posts VALUES('legacy',7,'Utente','tutti','Vincolo Ω',12);
            INSERT INTO jobs VALUES('legacy','opaque-record-that-must-not-be-rewritten');").unwrap();
        for _ in 0..2 {
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            tx.execute_batch(SCHEMA).unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(schema(&conn).unwrap(), Some(VERSION));
        assert_eq!(
            conn.query_row(
                "SELECT body FROM memory_posts WHERE job='legacy' AND seq=7",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "Vincolo Ω"
        );
        assert_eq!(
            conn.query_row("SELECT data FROM jobs WHERE id='legacy'", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "opaque-record-that-must-not-be-rewritten"
        );
        assert!(
            conn.prepare("SELECT id,seq,data FROM piazza_events")
                .is_ok()
        );
    }

    #[test]
    fn future_archives_open_read_only_and_reject_writes_without_migration() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE memory_schema(version INTEGER NOT NULL); INSERT INTO memory_schema VALUES(999);").unwrap();
        assert!(protect_future_schema(&conn).unwrap());
        assert!(
            conn.execute("UPDATE memory_schema SET version=2", [])
                .is_err()
        );
        assert_eq!(schema(&conn).unwrap(), Some(999));
    }

    #[test]
    fn archive_search_is_literal_and_cannot_cross_job_boundaries() {
        let mut first = job();
        let mut second = job();
        append(
            &mut first,
            "Utente",
            "tutti",
            "Valore 100%_Ω da controllare",
        )
        .unwrap();
        append(
            &mut second,
            "Utente",
            "tutti",
            "Valore 100%_Ω di un altro progetto",
        )
        .unwrap();
        let found = search_archive(&first.id, "%_Ω", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert!(!found[0].post.text.contains("altro progetto"));
        assert!(
            search_archive(&first.id, "' OR 1=1 --", 10)
                .unwrap()
                .is_empty()
        );
        assert!(search_archive(&first.id, "", 10).is_err());
        assert!(search_archive(&first.id, "Valore", 0).is_err());
    }

    #[test]
    fn search_filters_version_author_reference_range_and_recency_without_leaking_other_jobs() {
        let mut job = job();
        append(&mut job, "Utente", "tutti", "Frase Ω!").unwrap();
        append(&mut job, "Revisore", "tutti", "Frase Ω!").unwrap();
        let filter = Search {
            phrase: "Ω!".into(),
            author: "Revisore".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            after_id: 1,
            ..Default::default()
        };
        let rows = search(&job.id, &filter).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].seq, 2);
        assert!(
            search(
                &job.id,
                &Search {
                    before_ms: Some(0),
                    ..filter.clone()
                }
            )
            .unwrap()
            .is_empty()
        );
        assert!(search("altro-incarico", &filter).unwrap().is_empty());
        assert!(
            search(
                &job.id,
                &Search {
                    app_version: "versione-inesistente".into(),
                    ..filter
                }
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn parallel_jobs_keep_atomic_archives_without_read_to_write_deadlocks() {
        test_storage();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|index| {
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let mut job = job();
                    job.id = format!("archive-parallel-{index}-{}", std::process::id());
                    barrier.wait();
                    for n in 0..4 {
                        append(&mut job, "Costruttore", "tutti", &format!("Passo {n}")).unwrap();
                    }
                    let rows = page(&job.id, 0, 10).unwrap();
                    assert_eq!(rows.len(), 4);
                    assert_eq!(rows[3].seq, 4);
                    assert_eq!(rows[3].post.text, "Passo 3");
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }

    #[test]
    fn long_messages_and_whitespace_survive_the_bounded_cache() {
        let mut job = job();
        let text = format!("  {}\n  ", "Dato importante Ω ".repeat(2_000));
        append(&mut job, "Revisore", "tutti", &text).unwrap();
        assert!(job.collaboration.as_ref().unwrap().posts[0].text.len() < text.len());
        assert_eq!(get(&job.id, 1).unwrap().post.text, text);
        assert!(
            index_page(&job.id, 0, 50).unwrap()[0]
                .post
                .text
                .chars()
                .count()
                <= 160
        );
        assert!(!job.collaboration.as_ref().unwrap().archive_partial);
        assert!(get("altro-incarico", 1).is_err());
        assert!(get(&job.id, 0).is_err());
    }

    #[test]
    fn legacy_posts_are_marked_and_a_stale_writer_cannot_erase_new_messages() {
        let mut job = job();
        job.collaboration = Some(collaboration::State::default());
        job.collaboration.as_mut().unwrap().posts.push(Post {
            from: "Utente".into(),
            to: "tutti".into(),
            text: "Vecchio vincolo".into(),
        });
        let mut stale = job.clone();
        append(&mut job, "Architetto", "tutti", "Nuova proposta").unwrap();
        assert!(job.collaboration.as_ref().unwrap().archive_partial);
        assert_eq!(page(&job.id, 0, 10).unwrap().len(), 2);
        assert!(append(&mut stale, "Revisore", "tutti", "Vecchia copia").is_err());
        assert_eq!(stale.collaboration.as_ref().unwrap().posts.len(), 1);
        let saved = phone::job(&job.id).unwrap().unwrap();
        assert_eq!(saved.collaboration.as_ref().unwrap().archive_next, 2);
        assert_eq!(get(&job.id, 2).unwrap().post.text, "Nuova proposta");
        assert!(page(&job.id, 0, 0).is_err());
    }
}

#[cfg(test)]
mod phone_receipt_migration_tests {
    use super::*;
    #[test]
    fn upgrading_v5_keeps_piazza_receipts_and_opaque_jobs_and_adds_atomic_input_receipts() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE memory_schema(version INTEGER NOT NULL);INSERT INTO memory_schema VALUES(5);
            CREATE TABLE jobs(id TEXT PRIMARY KEY,data TEXT NOT NULL);INSERT INTO jobs VALUES('original','opaque-original');
            CREATE TABLE piazza_payloads(job TEXT NOT NULL,id TEXT NOT NULL,sha256 TEXT NOT NULL,kind TEXT NOT NULL,data TEXT NOT NULL,created_ms INTEGER NOT NULL,PRIMARY KEY(job,id));
            INSERT INTO piazza_payloads VALUES('original','intent-1','original-sha','model','ricevuta Ω',12);").unwrap();
        for _ in 0..2 {
            let tx = conn.transaction().unwrap();
            tx.execute_batch(SCHEMA).unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(schema(&conn).unwrap(), Some(6));
        assert_eq!(
            conn.query_row("SELECT data FROM jobs WHERE id='original'", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "opaque-original"
        );
        assert_eq!(
            conn.query_row(
                "SELECT data FROM piazza_payloads WHERE job='original'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "ricevuta Ω"
        );
        conn.execute(
            "INSERT INTO input_receipts VALUES('original','phone:test','n1','hash',1,12)",
            [],
        )
        .unwrap();
        assert!(conn.execute("INSERT INTO input_receipts VALUES('original','phone:test','n1','different-hash',2,13)",[]).is_err());
    }
}
