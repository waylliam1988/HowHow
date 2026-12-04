//! A persistent SQLite connection; immutable message bodies are written only when changed.
use crate::context::{CompactionAttempt, ContextCheckpoint};
use crate::errors::ErrorCode;
use crate::session::{Message, MessageId, Role, Session};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

struct Database {
    connection: Connection,
    attachments: PathBuf,
    saved: HashMap<String, Vec<Message>>,
}

#[derive(serde::Deserialize)]
struct LegacySummary {
    summary_message_id: MessageId,
    covered_through: MessageId,
    #[serde(default)]
    pinned_user_ids: Vec<MessageId>,
}

impl LegacySummary {
    fn into_checkpoint(self, session: &Session) -> Option<ContextCheckpoint> {
        let end = session
            .messages
            .iter()
            .position(|message| message.id == self.covered_through)?;
        if session
            .projection
            .checkpoints
            .iter()
            .any(|checkpoint| checkpoint.summary_id == self.summary_message_id)
            || !session.messages.iter().any(|message| {
                message.id == self.summary_message_id && message.role == Role::Summary
            })
        {
            return None;
        }
        let already_covered: HashSet<_> = session
            .projection
            .checkpoints
            .iter()
            .flat_map(|checkpoint| &checkpoint.source_ids)
            .collect();
        let source_ids: Vec<_> = session.messages[..=end]
            .iter()
            .filter(|message| {
                message.included()
                    && message.role != Role::Summary
                    && !self.pinned_user_ids.contains(&message.id)
                    && !already_covered.contains(&message.id)
            })
            .map(|message| message.id.clone())
            .collect();
        (!source_ids.is_empty()).then_some(ContextCheckpoint {
            summary_id: self.summary_message_id,
            source_ids,
        })
    }
}

fn restore_projection(session: &mut Session, legacy: Option<LegacySummary>) {
    if let Some(checkpoint) = legacy.and_then(|legacy| legacy.into_checkpoint(session)) {
        session.projection.checkpoints.insert(0, checkpoint);
    }
    if let CompactionAttempt::Committed {
        run_id, summary_id, ..
    } = &mut session.projection.last_attempt
        && summary_id.is_none()
    {
        // Checkpoint merges can replace an earlier range. Use message creation order
        // and require a live checkpoint from this attempt's run.
        *summary_id = session
            .messages
            .iter()
            .rev()
            .find(|message| {
                message.role == Role::Summary
                    && message.run_id == *run_id
                    && session
                        .projection
                        .checkpoints
                        .iter()
                        .any(|checkpoint| checkpoint.summary_id == message.id)
            })
            .map(|message| message.id.clone());
    }
}

#[derive(Clone)]
pub struct Store {
    database: Arc<Mutex<Database>>,
}

impl Store {
    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        let path = path.to_owned();
        let attachments = path.with_file_name("attachments");
        let database=tokio::task::spawn_blocking(move || -> anyhow::Result<Database> {
            let connection=Connection::open(path)?;
            connection.busy_timeout(Duration::from_secs(5))?;
            connection.execute_batch("PRAGMA journal_mode=WAL;
                CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, document TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS preferences (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS messages (session_id TEXT NOT NULL, position INTEGER NOT NULL,
                    document TEXT NOT NULL, PRIMARY KEY(session_id, position));
                CREATE TABLE IF NOT EXISTS model_requests (
                    session_id TEXT NOT NULL, id TEXT NOT NULL, run_id TEXT NOT NULL,
                    started_ms INTEGER NOT NULL, kind TEXT NOT NULL, input_tokens INTEGER NOT NULL,
                    request TEXT NOT NULL, elapsed_ms INTEGER, result TEXT,
                    PRIMARY KEY(session_id, id));
                CREATE INDEX IF NOT EXISTS model_requests_by_session
                    ON model_requests(session_id, started_ms DESC);")?;
            Ok(Database {connection,attachments,saved:HashMap::new()})
        }).await??;
        Ok(Self {
            database: Arc::new(Mutex::new(database)),
        })
    }

    async fn with_database<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Database) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let database = self.database.clone();
        tokio::task::spawn_blocking(move || {
            let mut database = database.lock().map_err(|_| {
                crate::errors::error(ErrorCode::DatabaseUnavailable, "数据库连接不可用")
            })?;
            operation(&mut database)
        })
        .await?
    }

    pub async fn load(&self) -> anyhow::Result<Vec<Session>> {
        self.with_database(|database| {
            let mut sessions = Vec::new();
            {
                let mut statement = database.connection.prepare(
                    "SELECT document, CASE
                        WHEN json_extract(document, '$.projection.summary_message_id') IS NOT NULL
                         AND json_extract(document, '$.projection.covered_through') IS NOT NULL
                        THEN json_extract(document, '$.projection')
                        END FROM sessions ORDER BY rowid",
                )?;
                let rows = statement.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?;
                for row in rows {
                    let (document, legacy) = row?;
                    let mut session: Session = serde_json::from_str(&document)?;
                    for attachment in &mut session.experience.attachments {
                        let path = &mut attachment.stored_path;
                        let Some(name) = attachment_file_name(path) else {
                            continue;
                        };
                        let local = database.attachments.join(name);
                        // Older databases used absolute paths. Prefer the file
                        // beside the database after its data directory is moved.
                        if path.as_path() == Path::new(name)
                            || (path.is_absolute()
                                && path.parent().and_then(Path::file_name)
                                    == Some("attachments".as_ref())
                                && local.try_exists()?)
                        {
                            *path = local;
                        }
                    }
                    let mut query = database.connection.prepare(
                        "SELECT document FROM messages WHERE session_id=?1 ORDER BY position",
                    )?;
                    let bodies = query.query_map([&session.id.0], |row| row.get::<_, String>(0))?;
                    let bodies: Vec<Message> = bodies
                        .map(|row| Ok(serde_json::from_str(&row?)?))
                        .collect::<anyhow::Result<_>>()?;
                    // Legacy rows still embed messages. The first save migrates them atomically.
                    if !bodies.is_empty() {
                        session.messages = bodies;
                    }
                    let legacy = legacy.as_deref().map(serde_json::from_str).transpose()?;
                    restore_projection(&mut session, legacy);
                    sessions.push(session);
                }
            }
            for session in &sessions {
                // Cache only already normalized rows; legacy rows must be written on first save.
                let normalized: bool = database.connection.query_row(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE session_id=?1)",
                    [&session.id.0],
                    |row| row.get(0),
                )?;
                if normalized {
                    database
                        .saved
                        .insert(session.id.0.clone(), session.messages.clone());
                }
            }
            Ok(sessions)
        })
        .await
    }

    pub async fn save(&self, session: &Session) -> anyhow::Result<()> {
        // Large settled block bodies are Arc-shared; neither this clone nor the cache copies them.
        let mut metadata = session.clone();
        let messages = std::mem::take(&mut metadata.messages);
        self.with_database(move |database| {
            for attachment in &mut metadata.experience.attachments {
                let path = &mut attachment.stored_path;
                if let Ok(relative) = path.strip_prefix(&database.attachments)
                    && relative.components().count() == 1
                    && attachment_file_name(relative).is_some()
                {
                    *path = relative.to_owned();
                }
            }
            let before = database.saved.get(&metadata.id.0);
            let transaction = database.connection.transaction()?;
            transaction.execute(
                "INSERT INTO sessions(id,document) VALUES (?1,?2)
                ON CONFLICT(id) DO UPDATE SET document=excluded.document",
                params![metadata.id.0, serde_json::to_string(&metadata)?],
            )?;
            for (position, message) in messages.iter().enumerate() {
                if before
                    .and_then(|messages| messages.get(position))
                    .is_some_and(|old| old.same_revision(message))
                {
                    continue;
                }
                transaction.execute(
                    "INSERT INTO messages(session_id,position,document) VALUES (?1,?2,?3)
                    ON CONFLICT(session_id,position) DO UPDATE SET document=excluded.document",
                    params![metadata.id.0, position, serde_json::to_string(message)?],
                )?;
            }
            transaction.execute(
                "DELETE FROM messages WHERE session_id=?1 AND position>=?2",
                params![metadata.id.0, messages.len()],
            )?;
            transaction.commit()?;
            database.saved.insert(metadata.id.0, messages);
            Ok(())
        })
        .await
    }

    pub async fn preference(&self, key: &str) -> anyhow::Result<Option<String>> {
        let key = key.to_owned();
        self.with_database(move |database| {
            Ok(database
                .connection
                .query_row("SELECT value FROM preferences WHERE key=?1", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        })
        .await
    }

    pub async fn save_preference(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let key = key.to_owned();
        let value = value.to_owned();
        self.with_database(move |database| {
            database.connection.execute(
                "INSERT INTO preferences(key,value) VALUES (?1,?2)
                ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn start_model_request(
        &self,
        entry: crate::trajectory::Request,
    ) -> anyhow::Result<()> {
        self.with_database(move |database| {
            database.connection.execute(
                "INSERT INTO model_requests(session_id,id,run_id,started_ms,kind,input_tokens,request)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![entry.session.0, entry.id.0, entry.run.0, entry.started_ms,
                    entry.kind, entry.input_tokens, serde_json::to_string(&entry.input)?],
            )?;
            Ok(())
        }).await
    }

    pub async fn finish_model_request(
        &self,
        session: String,
        id: String,
        elapsed_ms: u64,
        result: serde_json::Value,
    ) -> anyhow::Result<()> {
        self.with_database(move |database| {
            database.connection.execute(
                "UPDATE model_requests SET elapsed_ms=?3,result=?4 WHERE session_id=?1 AND id=?2",
                params![session, id, elapsed_ms, serde_json::to_string(&result)?],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn model_requests(
        &self,
        session: String,
        offset: usize,
        limit: usize,
        before: Option<String>,
    ) -> anyhow::Result<Vec<serde_json::Value>> {
        self.with_database(move |database| {
            let mut query = database.connection.prepare(
                "SELECT id,run_id,started_ms,kind,input_tokens,elapsed_ms,
                    json_extract(result,'$.status'),json_extract(result,'$.usage'),
                    json_extract(result,'$.timing') FROM model_requests
                 WHERE session_id=?1 AND (?4 IS NULL OR (started_ms, rowid) <=
                    (SELECT started_ms, rowid FROM model_requests WHERE session_id=?1 AND id=?4))
                 ORDER BY started_ms DESC,rowid DESC LIMIT ?3 OFFSET ?2",
            )?;
            let rows = query.query_map(params![session, offset, limit, before], |row| {
                let usage: Option<String> = row.get(7)?;
                let timing: Option<String> = row.get(8)?;
                Ok(serde_json::json!({
                    "id":row.get::<_,String>(0)?, "run_id":row.get::<_,String>(1)?,
                    "started_ms":row.get::<_,u64>(2)?, "kind":row.get::<_,String>(3)?,
                    "input_tokens":row.get::<_,usize>(4)?, "elapsed_ms":row.get::<_,Option<u64>>(5)?,
                    "status":row.get::<_,Option<String>>(6)?,
                    "usage":usage.as_deref().and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok()),
                    "timing":timing.as_deref().and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok()),
                }))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        }).await
    }

    pub async fn matching_requests(
        &self,
        session: String,
        query: String,
    ) -> anyhow::Result<Vec<String>> {
        self.with_database(move |database| {
            let mut statement = database.connection.prepare(
                "SELECT id FROM model_requests WHERE session_id=?1
                 AND (instr(lower(request),?2)>0 OR instr(lower(result),?2)>0)",
            )?;
            let rows = statement.query_map(params![session, query], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub async fn performance(
        &self,
        session: String,
        tool_ms: u64,
    ) -> anyhow::Result<crate::trajectory::Performance> {
        self.with_database(move |database| {
            let mut query = database.connection.prepare(
                "SELECT run_id,elapsed_ms,json_extract(result,'$.usage'),json_extract(result,'$.timing')
                 FROM model_requests WHERE session_id=?1 AND result IS NOT NULL",
            )?;
            let mut rows = query.query([session])?;
            let mut report = crate::trajectory::Performance { tool_ms, ..Default::default() };
            let mut runs = std::collections::HashSet::new();
            while let Some(row) = rows.next()? {
                let run: String = row.get(0)?;
                let elapsed: Option<u64> = row.get(1)?;
                let usage: Option<String> = row.get(2)?;
                let timing: Option<String> = row.get(3)?;
                let value = |value: Option<String>| value.as_deref()
                    .and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
                runs.insert(run);
                report.record(elapsed, &value(usage), &value(timing));
            }
            report.turns = runs.len();
            Ok(report)
        }).await
    }

    pub async fn model_request(
        &self,
        session: String,
        id: String,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        self.with_database(move |database| {
            let row: Option<(String, Option<String>)> = database.connection.query_row(
                "SELECT request,result FROM model_requests WHERE session_id=?1 AND id=?2",
                params![session, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            row.map(|(request, result)| {
                Ok(serde_json::json!({
                    "input":serde_json::from_str::<serde_json::Value>(&request)?,
                    "result":result.as_deref().map(serde_json::from_str::<serde_json::Value>).transpose()?,
                }))
            }).transpose()
        }).await
    }
}

fn attachment_file_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    uuid::Uuid::parse_str(name).ok()?;
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::RunId;

    #[test]
    fn backfills_committed_summary_by_creation_order_after_checkpoint_merge() {
        let mut session = Session::new("project".into());
        let run_id = RunId::new();
        let source_a = Message::user(MessageId::new(), run_id.clone(), "first".into(), false);
        let source_b = Message::user(MessageId::new(), run_id.clone(), "second".into(), false);
        let mut older = Message::user(
            MessageId::new(),
            run_id.clone(),
            "older summary".into(),
            false,
        );
        older.role = Role::Summary;
        let mut merged = Message::user(
            MessageId::new(),
            run_id.clone(),
            "merged summary".into(),
            false,
        );
        merged.role = Role::Summary;
        let merged_id = merged.id.clone();
        session.projection.checkpoints = vec![
            ContextCheckpoint {
                summary_id: merged_id.clone(),
                source_ids: vec![source_a.id.clone()],
            },
            ContextCheckpoint {
                summary_id: older.id.clone(),
                source_ids: vec![source_b.id.clone()],
            },
        ];
        session.messages = vec![source_a, source_b, older, merged];
        session.projection.last_attempt = CompactionAttempt::Committed {
            run_id,
            summary_id: None,
            covered_messages: 1,
            input_before: 9000,
            input_after: 3000,
            trigger: 8192,
        };
        restore_projection(&mut session, None);
        assert!(matches!(session.projection.last_attempt,
            CompactionAttempt::Committed { summary_id: Some(id), .. } if id == merged_id));
    }

    #[tokio::test]
    async fn large_settled_messages_are_not_rewritten_for_drafts() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("test.sqlite3");
        let store = Store::open(&path).await?;
        let audit = Connection::open(&path)?;
        audit.execute_batch("CREATE TABLE audit(count INTEGER); INSERT INTO audit VALUES(0);
            CREATE TRIGGER message_insert AFTER INSERT ON messages BEGIN UPDATE audit SET count=count+1; END;
            CREATE TRIGGER message_update AFTER UPDATE ON messages BEGIN UPDATE audit SET count=count+1; END;")?;
        let mut session = Session::new(temp.path().to_owned());
        session.messages.push(Message::user(
            MessageId::new(),
            RunId::new(),
            "x".repeat(1024 * 1024),
            false,
        ));
        store.save(&session).await?;
        for index in 0..8 {
            session.draft.text = format!("draft {index}");
            store.save(&session).await?;
        }
        let writes: u32 = audit.query_row("SELECT count FROM audit", [], |row| row.get(0))?;
        assert_eq!(writes, 1);
        let document: String =
            audit.query_row("SELECT document FROM sessions", [], |row| row.get(0))?;
        assert!(document.len() < 8192);
        let loaded = store.load().await?;
        assert_eq!(
            serde_json::to_value(&loaded[0])?,
            serde_json::to_value(&session)?
        );
        Ok(())
    }
    #[tokio::test]
    async fn legacy_full_json_migrates_atomically_on_first_save() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("test.sqlite3");
        let store = Store::open(&path).await?;
        let connection = Connection::open(&path)?;
        let mut session = Session::new(temp.path().to_owned());
        session.messages.push(Message::user(
            MessageId::new(),
            RunId::new(),
            "旧会话原文".into(),
            false,
        ));
        connection.execute(
            "INSERT INTO sessions(id,document) VALUES(?1,?2)",
            params![session.id.0, serde_json::to_string(&session)?],
        )?;
        let loaded = store.load().await?;
        assert_eq!(loaded[0].messages[0].text(), "旧会话原文");
        store.save(&loaded[0]).await?;
        drop(store);
        let restored = Store::open(&path).await?.load().await?;
        assert_eq!(
            serde_json::to_value(&restored[0])?,
            serde_json::to_value(&session)?
        );
        Ok(())
    }

    #[tokio::test]
    async fn copied_data_uses_local_attachments_and_saves_relative_paths() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let original = temp.path().join("original");
        let moved = temp.path().join("moved");
        std::fs::create_dir_all(original.join("attachments"))?;
        std::fs::create_dir_all(moved.join("attachments"))?;
        let name = uuid::Uuid::new_v4().to_string();
        let old_file = original.join("attachments").join(&name);
        let local_file = moved.join("attachments").join(&name);
        std::fs::write(&old_file, b"original attachment")?;
        std::fs::copy(&old_file, &local_file)?;
        let database = moved.join("howhow.sqlite3");
        let store = Store::open(&database).await?;
        let audit = Connection::open(database)?;
        let mut session = Session::new(temp.path().to_owned());
        session
            .experience
            .attachments
            .push(crate::attachments::Attachment {
                id: uuid::Uuid::new_v4().to_string(),
                name: "test.txt".into(),
                mime: "text/plain".into(),
                bytes: 19,
                stored_path: old_file,
                model_image: None,
                text: "original attachment".into(),
                sha256: String::new(),
            });
        audit.execute(
            "INSERT INTO sessions(id,document) VALUES(?1,?2)",
            params![session.id.0, serde_json::to_string(&session)?],
        )?;
        let restored = store.load().await?.remove(0);
        assert_eq!(restored.experience.attachments[0].stored_path, local_file);
        store.save(&restored).await?;
        let document: String =
            audit.query_row("SELECT document FROM sessions", [], |row| row.get(0))?;
        assert_eq!(
            serde_json::from_str::<Session>(&document)?
                .experience
                .attachments[0]
                .stored_path,
            Path::new(&name),
        );
        let restored_again = store.load().await?.remove(0);
        assert_eq!(
            restored_again.experience.attachments[0].stored_path,
            local_file
        );
        Ok(())
    }
}
