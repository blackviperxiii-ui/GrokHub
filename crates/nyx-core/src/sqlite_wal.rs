//! Opening the SQLite files that more than one part of the app uses at once,
//! plus startup `PRAGMA quick_check` / `integrity_check` and runtime recovery
//! for confirmed corruption.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::sync_recovery::{self, RecoveryPhase};

const WAIT: Duration = Duration::from_secs(5);
const MAX_RECOVERY_ATTEMPTS: u32 = 2;

static STARTUP_CHECKED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
static RECOVERY_ATTEMPTS: OnceLock<Mutex<HashMap<PathBuf, u32>>> = OnceLock::new();

fn startup_checked() -> &'static Mutex<HashSet<PathBuf>> {
    STARTUP_CHECKED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn recovery_attempts() -> &'static Mutex<HashMap<PathBuf, u32>> {
    RECOVERY_ATTEMPTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Open (or create) `path` in WAL mode, waiting up to five seconds for a lock.
///
/// A transaction that will write should start with `BEGIN IMMEDIATE`. In WAL
/// mode one that reads first (an FTS5 delete does) fails at once, with no
/// wait, if another connection commits in between.
pub fn open_wal(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(WAIT)?;
    let deadline = Instant::now() + WAIT;
    // The first switch to WAL needs the file to itself, and SQLite can report
    // it busy without using the timeout above.
    loop {
        match conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;") {
            Err(e)
                if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
            Ok(()) => return Ok(conn),
        }
    }
}

/// True ONLY for genuine SQLite corruption errors (`SQLITE_CORRUPT`, `SQLITE_NOTADB`).
/// Busy, locked, permission, readonly, and disk-full errors return `false`.
pub fn is_corruption_error(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

/// Result of checking a SQLite database file's integrity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqliteHealth {
    Missing,
    Ok,
    /// Confirmed corrupt (holds a summary with no user row contents).
    Corrupt(String),
}

fn collect_pragma_lines(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

/// Run `PRAGMA quick_check` on `path`; if anything other than `"ok"` comes back,
/// confirm with `PRAGMA integrity_check` without logging any user content.
pub fn check_sqlite_integrity(path: &Path) -> rusqlite::Result<SqliteHealth> {
    if !path.exists() {
        return Ok(SqliteHealth::Missing);
    }
    // Check the 16-byte SQLite magic header before letting SQLite touch the
    // file or unlink its `-wal`/`-shm` sidecars.
    if let Ok(mut f) = std::fs::File::open(path) {
        use std::io::Read;
        let mut magic = [0u8; 16];
        let n = f.read(&mut magic).unwrap_or(0);
        if n > 0 && (n < 16 || &magic != b"SQLite format 3\0") {
            return Ok(SqliteHealth::Corrupt(
                "open failed: file is not a database".into(),
            ));
        }
    }
    let conn = match Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(c) => c,
        Err(e) if is_corruption_error(&e) => {
            return Ok(SqliteHealth::Corrupt(format!("open failed: {e}")));
        }
        Err(_) => match open_wal(path) {
            Ok(c) => c,
            Err(e) if is_corruption_error(&e) => {
                return Ok(SqliteHealth::Corrupt(format!("open failed: {e}")));
            }
            Err(e) => return Err(e),
        },
    };
    let quick = match collect_pragma_lines(&conn, "PRAGMA quick_check;") {
        Ok(lines) => lines,
        Err(e) if is_corruption_error(&e) => {
            drop(conn);
            return Ok(SqliteHealth::Corrupt(format!("quick_check failed: {e}")));
        }
        Err(e) => return Err(e),
    };
    if quick.len() == 1 && quick[0].eq_ignore_ascii_case("ok") {
        return Ok(SqliteHealth::Ok);
    }
    let full = match collect_pragma_lines(&conn, "PRAGMA integrity_check;") {
        Ok(lines) => lines,
        Err(e) if is_corruption_error(&e) => {
            drop(conn);
            return Ok(SqliteHealth::Corrupt(format!(
                "integrity_check failed: {e}"
            )));
        }
        Err(e) => return Err(e),
    };
    if full.len() == 1 && full[0].eq_ignore_ascii_case("ok") {
        return Ok(SqliteHealth::Ok);
    }
    let issue_count = full.len();
    drop(conn);
    Ok(SqliteHealth::Corrupt(format!(
        "integrity_check reported {issue_count} issue(s)"
    )))
}

/// Outcome of verifying and (if needed) recovering a sync SQLite database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqliteCheckOutcome {
    Healthy,
    QuarantinedAndRebuilt { quarantined_path: PathBuf },
}

fn check_and_bump_attempt(
    config_dir: &Path,
    db_path: &Path,
    store_name: &str,
    now_ms: u64,
) -> Result<(), String> {
    let mut attempts = recovery_attempts()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let count = attempts.entry(db_path.to_path_buf()).or_insert(0);
    if *count >= MAX_RECOVERY_ATTEMPTS {
        let msg = format!(
            "{store_name} failed integrity recovery {count} times; sync paused to prevent a loop."
        );
        sync_recovery::mark_recovery_paused_error(config_dir, store_name, now_ms, msg.clone());
        return Err(msg);
    }
    *count = count.saturating_add(1);
    Ok(())
}

fn reset_attempt(db_path: &Path) {
    let mut attempts = recovery_attempts()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    attempts.remove(db_path);
}

/// Quarantine a corrupt SQLite database bundle (`db`, `-wal`, `-shm`) and
/// invoke `rebuild` from healthy source files. Protected by a loop guard so
/// repeated corruption pauses sync instead of spinning forever.
pub fn recover_corrupt_sqlite_runtime<F>(
    config_dir: &Path,
    db_path: &Path,
    store_name: &str,
    now_ms: u64,
    summary: &str,
    rebuild: F,
) -> Result<SqliteCheckOutcome, String>
where
    F: FnOnce() -> Result<(), String>,
{
    check_and_bump_attempt(config_dir, db_path, store_name, now_ms)?;
    let quarantined_path = sync_recovery::quarantine_sqlite_bundle(db_path, now_ms)?;
    let quarantined_name = quarantined_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    eprintln!("sync recovery: quarantined corrupt {store_name} ({summary})");
    if let Err(err) = rebuild() {
        sync_recovery::mark_recovery_paused_error(
            config_dir,
            store_name,
            now_ms,
            format!("rebuild failed: {err}"),
        );
        return Err(format!("rebuild {store_name}: {err}"));
    }
    sync_recovery::record_store_repaired(
        config_dir,
        store_name,
        &quarantined_name,
        now_ms,
        RecoveryPhase::Resyncing,
        Some(summary.to_string()),
        false,
    );
    Ok(SqliteCheckOutcome::QuarantinedAndRebuilt { quarantined_path })
}

/// Verify `db_path` with `PRAGMA quick_check` (confirming with
/// `PRAGMA integrity_check`) and recover if confirmed corrupt.
/// I/O and lock errors return `Err` without quarantining the database.
pub fn verify_and_recover_sqlite<F>(
    config_dir: &Path,
    db_path: &Path,
    store_name: &str,
    now_ms: u64,
    rebuild: F,
) -> Result<SqliteCheckOutcome, String>
where
    F: FnOnce() -> Result<(), String>,
{
    match check_sqlite_integrity(db_path) {
        Ok(SqliteHealth::Missing) => Ok(SqliteCheckOutcome::Healthy),
        Ok(SqliteHealth::Ok) => {
            reset_attempt(db_path);
            Ok(SqliteCheckOutcome::Healthy)
        }
        Ok(SqliteHealth::Corrupt(summary)) => recover_corrupt_sqlite_runtime(
            config_dir, db_path, store_name, now_ms, &summary, rebuild,
        ),
        Err(err) => Err(format!("check {store_name}: {err}")),
    }
}

/// Run once-per-startup integrity checks (off the UI thread, before the first
/// sync export) on sync-related SQLite databases: `session_search.sqlite` and
/// `amr/index.sqlite`.
pub fn run_startup_sync_db_checks(
    config_dir: &Path,
    amr_store: Option<&crate::amr::AmrStore>,
    now_ms: u64,
) -> Result<Vec<SqliteCheckOutcome>, String> {
    let key = config_dir.to_path_buf();
    {
        let mut checked = startup_checked().lock().unwrap_or_else(|e| e.into_inner());
        if checked.contains(&key) {
            return Ok(Vec::new());
        }
        checked.insert(key.clone());
    }
    let mut outcomes = Vec::new();
    let search_db = config_dir.join("session_search.sqlite");
    if search_db.exists() {
        let cfg = config_dir.to_path_buf();
        outcomes.push(verify_and_recover_sqlite(
            config_dir,
            &search_db,
            "session_search.sqlite",
            now_ms,
            || crate::mesh_chat::rebuild_session_search_index(&cfg),
        )?);
    }
    let amr_db = config_dir.join("amr").join(crate::amr::INDEX_FILE);
    if amr_db.exists() {
        let owned;
        let store = match amr_store {
            Some(s) => s,
            None => {
                owned = crate::amr::AmrStore::at(config_dir.join("amr"));
                &owned
            }
        };
        outcomes.push(verify_and_recover_sqlite(
            config_dir,
            &amr_db,
            "amr/index.sqlite",
            now_ms,
            || store.rebuild_index().map(|_| ()).map_err(|e| e.to_string()),
        )?);
    }
    Ok(outcomes)
}

#[cfg(test)]
pub fn reset_startup_check_for_tests(config_dir: &Path) {
    let mut checked = startup_checked().lock().unwrap_or_else(|e| e.into_inner());
    checked.remove(config_dir);
    let mut attempts = recovery_attempts()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    attempts.remove(&config_dir.join("session_search.sqlite"));
    attempts.remove(&config_dir.join("amr").join(crate::amr::INDEX_FILE));
}
