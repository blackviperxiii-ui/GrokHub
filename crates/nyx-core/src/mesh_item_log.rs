//! Compact WAL SQLite storage for the mesh item log.
//!
//! Migrates atomically from legacy `mesh-sync-items.json`, preserves `logId`
//! (the global cursor) and per-item revisions, and removes the JSON copy once
//! the migration is verified.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

/// Legacy pretty-printed JSON item log (migrated away on first open).
pub const ITEMS_JSON_FILE: &str = "mesh-sync-items.json";
/// Compact WAL SQLite item log.
pub const ITEMS_SQLITE_FILE: &str = "mesh-sync-items.sqlite";

static ITEM_LOG_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemMeta {
    pub rev: u64,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemLog {
    pub cursor: u64,
    pub items: BTreeMap<String, ItemMeta>,
    #[serde(default)]
    pub applied_sync_resume_generation: u64,
    #[serde(default)]
    pub applied_chat_resume_generations: BTreeMap<String, u64>,
}

fn sqlite_path(config_dir: &Path) -> PathBuf {
    config_dir.join(ITEMS_SQLITE_FILE)
}

fn json_path(config_dir: &Path) -> PathBuf {
    config_dir.join(ITEMS_JSON_FILE)
}

fn open_db(config_dir: &Path) -> Result<rusqlite::Connection, String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let conn = crate::sqlite_wal::open_wal(&sqlite_path(config_dir))
        .map_err(|e| format!("{ITEMS_SQLITE_FILE}: {e}"))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY NOT NULL,
            value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS items (
            id TEXT PRIMARY KEY NOT NULL,
            rev INTEGER NOT NULL,
            digest TEXT NOT NULL,
            gone_at_ms INTEGER
         );
         CREATE INDEX IF NOT EXISTS items_rev ON items(rev);
         CREATE TABLE IF NOT EXISTS chat_resume (
            session_id TEXT PRIMARY KEY NOT NULL,
            generation INTEGER NOT NULL
         );",
    )
    .map_err(|e| format!("{ITEMS_SQLITE_FILE} schema: {e}"))?;
    Ok(conn)
}

fn meta_get(conn: &rusqlite::Connection, key: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())
}

fn meta_set(conn: &rusqlite::Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn read_json_legacy(config_dir: &Path) -> Result<Option<ItemLog>, String> {
    match fs::read_to_string(json_path(config_dir)) {
        Ok(raw) if raw.trim().is_empty() => Ok(Some(ItemLog::default())),
        Ok(raw) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| format!("{ITEMS_JSON_FILE}: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{ITEMS_JSON_FILE}: {e}")),
    }
}

fn write_all_tx(conn: &mut rusqlite::Connection, log: &ItemLog) -> Result<(), String> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    tx.execute_batch("DELETE FROM items; DELETE FROM chat_resume;")
        .map_err(|e| e.to_string())?;
    meta_set(&tx, "cursor", &log.cursor.to_string())?;
    meta_set(
        &tx,
        "applied_sync_resume_generation",
        &log.applied_sync_resume_generation.to_string(),
    )?;
    for (id, meta) in &log.items {
        tx.execute(
            "INSERT INTO items(id, rev, digest, gone_at_ms) VALUES(?1, ?2, ?3, ?4)",
            params![
                id,
                meta.rev as i64,
                meta.digest,
                meta.gone_at_ms.map(|v| v as i64)
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    for (sid, generation) in &log.applied_chat_resume_generations {
        tx.execute(
            "INSERT INTO chat_resume(session_id, generation) VALUES(?1, ?2)",
            params![sid, *generation as i64],
        )
        .map_err(|e| e.to_string())?;
    }
    meta_set(&tx, "migration_verified", "1")?;
    tx.commit().map_err(|e| e.to_string())
}

fn read_from_db(conn: &rusqlite::Connection) -> Result<ItemLog, String> {
    let cursor = meta_get(conn, "cursor")?
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let applied_sync_resume_generation = meta_get(conn, "applied_sync_resume_generation")?
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut items = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, rev, digest, gone_at_ms FROM items")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    ItemMeta {
                        rev: r.get::<_, i64>(1)? as u64,
                        digest: r.get(2)?,
                        gone_at_ms: r.get::<_, Option<i64>>(3)?.map(|v| v as u64),
                    },
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id, meta) = row.map_err(|e| e.to_string())?;
            items.insert(id, meta);
        }
    }
    let mut applied_chat_resume_generations = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT session_id, generation FROM chat_resume")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (sid, generation) = row.map_err(|e| e.to_string())?;
            applied_chat_resume_generations.insert(sid, generation);
        }
    }
    Ok(ItemLog {
        cursor,
        items,
        applied_sync_resume_generation,
        applied_chat_resume_generations,
    })
}

/// Ensure the SQLite item log exists, migrating from JSON when needed.
/// Returns whether a JSON→SQLite migration ran.
pub fn ensure_migrated(config_dir: &Path) -> Result<bool, String> {
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut conn = open_db(config_dir)?;
    let verified = meta_get(&conn, "migration_verified")?.as_deref() == Some("1");
    if verified {
        // Drop obsolete JSON once verified.
        let jp = json_path(config_dir);
        if jp.is_file() {
            let _ = fs::remove_file(jp);
        }
        return Ok(false);
    }
    let legacy = read_json_legacy(config_dir)?;
    let log = legacy.unwrap_or_default();
    write_all_tx(&mut conn, &log)?;
    let roundtrip = read_from_db(&conn)?;
    if roundtrip.cursor != log.cursor || roundtrip.items != log.items {
        return Err("item log migration verification failed".into());
    }
    let jp = json_path(config_dir);
    if jp.is_file() {
        let _ = fs::remove_file(jp);
    }
    Ok(true)
}

/// Read the item log (migrating from JSON on first use).
pub fn read_item_log(config_dir: &Path) -> Result<ItemLog, String> {
    let _ = ensure_migrated(config_dir)?;
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let conn = open_db(config_dir)?;
    read_from_db(&conn)
}

/// Persist the item log transactionally.
pub fn write_item_log(config_dir: &Path, log: &ItemLog) -> Result<(), String> {
    let _ = ensure_migrated(config_dir)?;
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut conn = open_db(config_dir)?;
    write_all_tx(&mut conn, log)
}

/// Hold the item-log lock across a read-modify-write (same as the old JSON path).
pub fn with_item_log_lock<R>(f: impl FnOnce() -> R) -> R {
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Path helpers for startup checks (Sync 01).
pub fn items_sqlite_path(config_dir: &Path) -> PathBuf {
    sqlite_path(config_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_item_log_storage_migration_preserves_logid() {
        let dir = std::env::temp_dir().join(format!(
            "nyx-sync-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut log = ItemLog {
            cursor: 42,
            applied_sync_resume_generation: 3,
            ..ItemLog::default()
        };
        log.items.insert(
            "chat:shell-abc".into(),
            ItemMeta {
                rev: 7,
                digest: "deadbeef".into(),
                gone_at_ms: None,
            },
        );
        log.items.insert(
            "pref:theme".into(),
            ItemMeta {
                rev: 42,
                digest: "cafebabe".into(),
                gone_at_ms: Some(99),
            },
        );
        log.applied_chat_resume_generations
            .insert("shell-abc".into(), 2);

        let body = serde_json::to_vec_pretty(&log).unwrap();
        crate::work_file::write_private_atomic(&json_path(&dir), &body).unwrap();

        assert!(ensure_migrated(&dir).unwrap());
        assert!(
            !json_path(&dir).is_file(),
            "legacy JSON removed after verify"
        );
        assert!(sqlite_path(&dir).is_file());

        let loaded = read_item_log(&dir).unwrap();
        assert_eq!(loaded.cursor, 42, "logId/cursor preserved");
        assert_eq!(loaded.items, log.items);
        assert_eq!(loaded.applied_sync_resume_generation, 3);
        assert_eq!(
            loaded.applied_chat_resume_generations.get("shell-abc"),
            Some(&2)
        );

        // Second open is a no-op migration.
        assert!(!ensure_migrated(&dir).unwrap());
        let again = read_item_log(&dir).unwrap();
        assert_eq!(again.cursor, 42);

        // Round-trip write.
        let mut next = again;
        next.cursor = 43;
        write_item_log(&dir, &next).unwrap();
        assert_eq!(read_item_log(&dir).unwrap().cursor, 43);
    }
}
