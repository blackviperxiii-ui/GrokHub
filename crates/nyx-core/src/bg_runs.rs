//! Durable `/bg` and `/send` runs. The desktop shell saves each run before it
//! starts, checkpoints its steps, and keeps the result until it reaches the
//! chat that launched it.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

pub const DB_FILE: &str = "bg_runs.sqlite";
const CHECKPOINT_ENTRIES: usize = 12;
const CHECKPOINT_CHARS: usize = 1200;
const MAX_AUTO_RESUMES: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Queued,
    Running,
    Paused,
    Done,
    Failed,
    Stopped,
}

impl Status {
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    pub fn finished(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Stopped)
    }
}

/// A tool call the model asked for, saved before the engine runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub call_id: String,
    pub name: String,
    pub side_effect: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub turns: u32,
    /// Recent findings, oldest first, bounded so a long run stays small.
    pub entries: Vec<String>,
    pub inflight: Vec<Step>,
}

impl Checkpoint {
    pub fn push(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let text = crate::redact_secrets(text);
        let clipped: String = if text.chars().count() > CHECKPOINT_CHARS {
            text.chars()
                .take(CHECKPOINT_CHARS)
                .chain(std::iter::once('…'))
                .collect()
        } else {
            text
        };
        if self.entries.last() == Some(&clipped) {
            return;
        }
        self.entries.push(clipped);
        if self.entries.len() > CHECKPOINT_ENTRIES {
            let extra = self.entries.len() - CHECKPOINT_ENTRIES;
            self.entries.drain(..extra);
        }
    }

    pub fn unsafe_inflight(&self) -> bool {
        self.inflight.iter().any(|s| s.side_effect)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Delivery {
    /// No chat to post to, or the run has not ended.
    None,
    Pending,
    Delivered,
    /// The originating chat was deleted; the result stays in the inbox.
    ChatDeleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRun {
    pub id: u64,
    pub idempotency_key: String,
    pub conversation_id: Option<String>,
    pub task: String,
    pub title: String,
    pub model: String,
    pub workspace: PathBuf,
    pub session_id: String,
    pub scratch: bool,
    pub browser: bool,
    pub readonly: bool,
    pub status: Status,
    pub checkpoint: Checkpoint,
    pub result: String,
    pub stop_requested: bool,
    pub resumes: u32,
    pub delivery: Delivery,
    pub reviewed: bool,
    /// Set when Try again created this run; cleared when the worker starts.
    #[serde(default)]
    pub from_retry: bool,
    pub created_at: u64,
    pub updated_at: u64,
}

/// What a caller asks to start.
#[derive(Debug, Clone)]
pub struct NewRun {
    /// `None` makes a new key, unless the same chat already has the same task
    /// active, in which case that run is returned.
    pub idempotency_key: Option<String>,
    pub conversation_id: Option<String>,
    pub task: String,
    pub model: String,
    pub workspace: PathBuf,
    pub scratch: bool,
    pub browser: bool,
}

impl StoredRun {
    /// The message posted into the originating chat.
    pub fn chat_message(&self) -> String {
        let head = match self.status {
            Status::Failed => format!("Background task failed · {}", self.title),
            _ => format!("Background task finished · {}", self.title),
        };
        if self.result.trim().is_empty() {
            head
        } else {
            format!("{head}\n\n{}", self.result)
        }
    }

    /// The prompt for a run that continues after an interruption.
    pub fn resume_prompt(&self) -> String {
        let mut prompt = crate::bg_task_prompt(&self.task);
        prompt.push_str(
            "\n\nThe app restarted before this background task finished. Continue from the saved progress below and give the final result.",
        );
        for entry in &self.checkpoint.entries {
            prompt.push_str("\n- ");
            prompt.push_str(entry);
        }
        prompt
    }

    /// The prompt for Try again: same task, with any saved progress as context.
    pub fn retry_prompt(&self) -> String {
        let mut prompt = crate::bg_task_prompt(&self.task);
        if self.checkpoint.entries.is_empty() {
            return prompt;
        }
        prompt.push_str(
            "\n\nThis is a retry of a previous background task. Continue from the saved progress below and give the final result.",
        );
        for entry in &self.checkpoint.entries {
            prompt.push_str("\n- ");
            prompt.push_str(entry);
        }
        prompt
    }
}

pub struct Store {
    conn: Mutex<Connection>,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("Background task storage: {e}")
}

fn decode(data: String) -> Result<StoredRun, String> {
    serde_json::from_str(&data).map_err(err)
}

fn read_all(conn: &Connection) -> Result<Vec<StoredRun>, String> {
    let mut stmt = conn
        .prepare("SELECT data FROM bg_runs ORDER BY id")
        .map_err(err)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(decode(row.map_err(err)?)?);
    }
    Ok(out)
}

fn read_one(conn: &Connection, id: u64) -> Result<StoredRun, String> {
    let data: Option<String> = conn
        .query_row("SELECT data FROM bg_runs WHERE id = ?1", [id as i64], |r| {
            r.get(0)
        })
        .optional()
        .map_err(err)?;
    decode(data.ok_or_else(|| "That background task no longer exists.".to_string())?)
}

fn write(conn: &Connection, run: &mut StoredRun) -> Result<(), String> {
    run.updated_at = crate::now_ms();
    let data = serde_json::to_string(run).map_err(err)?;
    conn.execute(
        "UPDATE bg_runs SET data = ?2 WHERE id = ?1",
        params![run.id as i64, data],
    )
    .map_err(err)?;
    Ok(())
}

fn new_key() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(err)?;
    Ok(format!("bg-{}", hex::encode(bytes)))
}

impl Store {
    pub fn path(config_dir: &Path) -> PathBuf {
        config_dir.join(DB_FILE)
    }

    pub fn open(config_dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(config_dir).map_err(err)?;
        let path = Self::path(config_dir);
        if !path.exists() {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(_) => {
                    #[cfg(windows)]
                    crate::win_acl::restrict_user_only(&path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(err(e)),
            }
        }
        let conn = Connection::open(&path).map_err(err)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(err)?;
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .map_err(err)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(err(format!("could not enable WAL (journal mode {mode})")));
        }
        conn.execute_batch(
            "PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS bg_runs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 idempotency_key TEXT NOT NULL UNIQUE,
                 data TEXT NOT NULL
             );",
        )
        .map_err(err)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn transaction<T>(
        &self,
        work: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let out = work(&tx)?;
        tx.commit().map_err(err)?;
        Ok(out)
    }

    /// Saves a run before it starts. Returns the existing run and `false`
    /// when the request repeats one already saved.
    pub fn create(
        &self,
        new: NewRun,
        session_for: impl FnOnce(bool, u64, &str) -> String,
    ) -> Result<(StoredRun, bool), String> {
        self.transaction(|tx| {
            if let Some(key) = &new.idempotency_key {
                let found: Option<String> = tx
                    .query_row(
                        "SELECT data FROM bg_runs WHERE idempotency_key = ?1",
                        [key],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(err)?;
                if let Some(data) = found {
                    let run = decode(data)?;
                    if run.task != new.task || run.conversation_id != new.conversation_id {
                        return Err(
                            "That idempotency key belongs to a different background task.".into(),
                        );
                    }
                    return Ok((run, false));
                }
            } else if new.conversation_id.is_some() {
                if let Some(run) = read_all(tx)?.into_iter().find(|r| {
                    r.conversation_id == new.conversation_id
                        && r.task == new.task
                        && r.workspace == new.workspace
                        && r.browser == new.browser
                        && !r.stop_requested
                        && (r.status.active() || r.status == Status::Paused)
                }) {
                    return Ok((run, false));
                }
            }
            let key = match new.idempotency_key {
                Some(key) => key,
                None => new_key()?,
            };
            tx.execute(
                "INSERT INTO bg_runs (idempotency_key, data) VALUES (?1, '')",
                [&key],
            )
            .map_err(err)?;
            let id = tx.last_insert_rowid() as u64;
            let now = crate::now_ms();
            let mut run = StoredRun {
                id,
                session_id: session_for(new.scratch, id, &key),
                idempotency_key: key,
                conversation_id: new.conversation_id,
                title: crate::bg_task_title(&new.task),
                task: new.task,
                model: new.model,
                workspace: new.workspace,
                scratch: new.scratch,
                browser: new.browser,
                readonly: true,
                status: Status::Running,
                checkpoint: Checkpoint::default(),
                result: String::new(),
                stop_requested: false,
                resumes: 0,
                delivery: Delivery::None,
                reviewed: false,
                from_retry: false,
                created_at: now,
                updated_at: now,
            };
            write(tx, &mut run)?;
            Ok((run, true))
        })
    }

    pub fn list(&self) -> Result<Vec<StoredRun>, String> {
        read_all(&self.conn())
    }

    pub fn get(&self, id: u64) -> Result<StoredRun, String> {
        read_one(&self.conn(), id)
    }

    pub fn update<T>(
        &self,
        id: u64,
        change: impl FnOnce(&mut StoredRun) -> Result<T, String>,
    ) -> Result<(StoredRun, T), String> {
        self.transaction(|tx| {
            let mut run = read_one(tx, id)?;
            let out = change(&mut run)?;
            write(tx, &mut run)?;
            Ok((run, out))
        })
    }

    /// Called once when the app starts. Read-only interruptions are queued to
    /// resume; a run with an unfinished side effect waits for the user.
    pub fn recover(&self) -> Result<Vec<StoredRun>, String> {
        self.transaction(|tx| {
            for mut run in read_all(tx)? {
                if !run.status.active() {
                    continue;
                }
                if run.stop_requested {
                    run.status = Status::Stopped;
                    run.checkpoint.inflight.clear();
                } else if run.checkpoint.unsafe_inflight() {
                    run.status = Status::Paused;
                    run.result = "Paused after a restart because a step that changes something may have run. Check that step before resuming.".into();
                } else if !run.readonly {
                    run.status = Status::Paused;
                    run.result =
                        "Paused after a restart because this task can change things.".into();
                } else if run.resumes >= MAX_AUTO_RESUMES {
                    run.status = Status::Paused;
                    run.result =
                        "Paused because this task was interrupted several times. Resume it to try again."
                            .into();
                } else {
                    if run.status == Status::Running {
                        run.resumes += 1;
                    }
                    run.status = Status::Queued;
                    run.checkpoint.inflight.clear();
                }
                write(tx, &mut run)?;
            }
            read_all(tx)
        })
    }

    /// Saves the end of a run. A run that already ended keeps its first end.
    pub fn finish(&self, id: u64, end: &crate::BgEnd, reply: &str) -> Result<StoredRun, String> {
        self.update(id, |run| {
            if run.status.finished() {
                return Ok(());
            }
            let end = if run.stop_requested {
                crate::BgEnd::Stopped
            } else {
                end.clone()
            };
            run.result = crate::redact_secrets(&crate::bg_result_body(&end, reply));
            run.status = match end {
                crate::BgEnd::Done => Status::Done,
                crate::BgEnd::Failed(_) => Status::Failed,
                crate::BgEnd::Stopped => Status::Stopped,
            };
            run.checkpoint.inflight.clear();
            run.delivery = if run.delivery == Delivery::ChatDeleted {
                Delivery::ChatDeleted
            } else if run.conversation_id.is_some()
                && matches!(run.status, Status::Done | Status::Failed)
            {
                Delivery::Pending
            } else {
                Delivery::None
            };
            Ok(())
        })
        .map(|(run, ())| run)
    }

    /// Removes a finished run from the inbox.
    pub fn remove(&self, id: u64) -> Result<(), String> {
        self.transaction(|tx| {
            let run = read_one(tx, id)?;
            if !run.status.finished() {
                return Err("Stop this background task before removing it.".into());
            }
            if matches!(run.delivery, Delivery::Pending) {
                return Err("This result has not reached its chat yet.".into());
            }
            tx.execute("DELETE FROM bg_runs WHERE id = ?1", [id as i64])
                .map_err(err)?;
            Ok(())
        })
    }

    /// The originating chat was deleted: keep results in the inbox only.
    pub fn forget_chat(&self, chat: &str) -> Result<(), String> {
        self.transaction(|tx| {
            for mut run in read_all(tx)? {
                if run.conversation_id.as_deref() == Some(chat) {
                    run.conversation_id = None;
                    run.delivery = Delivery::ChatDeleted;
                    write(tx, &mut run)?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Self {
            let dir = std::env::temp_dir()
                .join(format!("nyx-bg-store-{}", new_key().expect("random key")));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn request(chat: &str, task: &str, key: Option<&str>) -> NewRun {
        NewRun {
            idempotency_key: key.map(str::to_string),
            conversation_id: Some(chat.into()),
            task: task.into(),
            model: "grok-4.7".into(),
            workspace: PathBuf::from("/home/user/my-app"),
            scratch: false,
            browser: false,
        }
    }

    fn add(store: &Store, new: NewRun) -> StoredRun {
        store
            .create(new, |_, id, _| format!("shell-bg-{id}"))
            .unwrap()
            .0
    }

    #[test]
    fn runs_and_checkpoints_survive_reopening_in_wal() {
        let dir = Dir::new();
        let store = Store::open(&dir.0).unwrap();
        let run = add(&store, request("shell-a", "read the notes", Some("key-1")));
        store
            .update(run.id, |r| {
                r.checkpoint.push("read_file: the ferry leaves at seven");
                r.checkpoint.inflight.push(Step {
                    call_id: "c2".into(),
                    name: "read_file".into(),
                    side_effect: false,
                });
                Ok(())
            })
            .unwrap();
        let mode: String = store
            .conn()
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        assert!(dir.0.join("bg_runs.sqlite-wal").is_file());
        drop(store);

        let store = Store::open(&dir.0).unwrap();
        let recovered = store.recover().unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].status, Status::Queued);
        assert_eq!(recovered[0].idempotency_key, "key-1");
        assert_eq!(recovered[0].conversation_id.as_deref(), Some("shell-a"));
        assert_eq!(
            recovered[0].checkpoint.entries,
            vec!["read_file: the ferry leaves at seven"]
        );
        assert!(recovered[0]
            .resume_prompt()
            .contains("the ferry leaves at seven"));

        let done = store.finish(run.id, &crate::BgEnd::Done, "Seven.").unwrap();
        assert_eq!(done.delivery, Delivery::Pending);
        drop(store);
        let store = Store::open(&dir.0).unwrap();
        let again = store.recover().unwrap();
        assert_eq!(again[0].status, Status::Done);
        assert_eq!(again[0].result, "Seven.");
        assert_eq!(again[0].delivery, Delivery::Pending);
    }

    #[test]
    fn an_interrupted_side_effect_pauses_and_a_stopped_run_stays_stopped() {
        let dir = Dir::new();
        let store = Store::open(&dir.0).unwrap();
        let writing = add(&store, request("shell-a", "write", None));
        let stopped = add(&store, request("shell-a", "stop me", None));
        store
            .update(writing.id, |r| {
                r.checkpoint.inflight.push(Step {
                    call_id: "w".into(),
                    name: "write".into(),
                    side_effect: true,
                });
                Ok(())
            })
            .unwrap();
        store
            .update(stopped.id, |r| {
                r.stop_requested = true;
                Ok(())
            })
            .unwrap();
        drop(store);

        let store = Store::open(&dir.0).unwrap();
        store.recover().unwrap();
        assert_eq!(store.get(writing.id).unwrap().status, Status::Paused);
        assert_eq!(store.get(stopped.id).unwrap().status, Status::Stopped);
        // Recovering twice does not turn a paused run into a running one.
        store.recover().unwrap();
        assert_eq!(store.get(writing.id).unwrap().status, Status::Paused);
    }

    #[test]
    fn repeated_requests_return_the_saved_run() {
        let dir = Dir::new();
        let store = Store::open(&dir.0).unwrap();
        let first = add(&store, request("shell-a", "count files", Some("same")));
        let duplicate = add(&store, request("shell-a", "count files", None));
        assert_eq!(duplicate.id, first.id);
        let other = add(&store, request("shell-b", "count files", None));
        assert_ne!(other.id, first.id);

        store
            .finish(first.id, &crate::BgEnd::Done, "Three.")
            .unwrap();
        drop(store);
        let store = Store::open(&dir.0).unwrap();
        let (again, created) = store
            .create(
                request("shell-a", "count files", Some("same")),
                |_, _, _| String::new(),
            )
            .unwrap();
        assert!(!created);
        assert_eq!(again.id, first.id);
        assert_eq!(again.result, "Three.");
        assert!(store
            .create(
                request("shell-a", "another task", Some("same")),
                |_, _, _| { String::new() }
            )
            .is_err());
        let fresh = add(&store, request("shell-a", "count files", None));
        assert_ne!(fresh.id, first.id);
        assert_eq!(store.list().unwrap().len(), 3);
    }

    #[test]
    fn deleting_a_chat_keeps_its_result_only_in_the_inbox() {
        let dir = Dir::new();
        let store = Store::open(&dir.0).unwrap();
        let run = add(&store, request("shell-a", "count files", None));
        store.forget_chat("shell-a").unwrap();
        let done = store.finish(run.id, &crate::BgEnd::Done, "Three.").unwrap();
        assert_eq!(done.conversation_id, None);
        assert_eq!(done.delivery, Delivery::ChatDeleted);
        store.remove(run.id).unwrap();
        assert!(store.list().unwrap().is_empty());
        let next = add(&store, request("shell-b", "count files", None));
        assert!(next.id > run.id);
    }
}
