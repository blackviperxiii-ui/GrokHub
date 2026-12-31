//! Persistent, bounded, redacted sync activity log stored in SQLite.
//!
//! Records one concise summary row per sync pass. Never stores message bodies,
//! memory contents, tokens, pairing codes, or unredacted private paths.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

/// SQLite file name under `{config_dir}`.
pub const ACTIVITY_DB_FILE: &str = "sync-activity.sqlite";

/// Maximum age of stored activity entries (30 days).
pub const ACTIVITY_MAX_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// Maximum number of stored activity entries.
pub const ACTIVITY_MAX_ENTRIES: usize = 5_000;

const MAX_TEXT_CHARS: usize = 240;

static DB_LOCK: Mutex<()> = Mutex::new(());

/// Filter applied when listing activity entries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActivityFilter {
    #[default]
    All,
    Errors,
    Conflicts,
    Skipped,
}

impl ActivityFilter {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "errors" | "error" => Self::Errors,
            "conflicts" | "conflict" => Self::Conflicts,
            "skipped" | "skip" => Self::Skipped,
            _ => Self::All,
        }
    }
}

/// One persisted redacted sync pass summary row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncActivityEntry {
    pub id: i64,
    pub ts_ms: u64,
    pub peer_id: String,
    pub peer_name: String,
    pub transport: String,
    pub direction: String,
    /// `"ok"`, `"error"`, `"conflict"`, `"skipped"`, or `"paused"`.
    pub status: String,
    pub pulled_count: usize,
    pub pushed_count: usize,
    pub conflict_count: usize,
    pub skipped_count: usize,
    pub summary: String,
}

/// Input summary to record for one sync pass.
#[derive(Debug, Clone, Default)]
pub struct NewSyncActivity<'a> {
    pub peer_id: &'a str,
    pub peer_name: &'a str,
    pub transport: &'a str,
    pub direction: &'a str,
    pub status: &'a str,
    pub pulled_count: usize,
    pub pushed_count: usize,
    pub conflict_count: usize,
    pub skipped_count: usize,
    pub summary: &'a str,
}

/// Paginated slice of sync activity entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityPage {
    pub entries: Vec<SyncActivityEntry>,
    pub total: usize,
    pub has_more: bool,
}

fn db_path(config_dir: &Path) -> PathBuf {
    config_dir.join(ACTIVITY_DB_FILE)
}

fn open_db(config_dir: &Path) -> Result<Connection, String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let path = db_path(config_dir);
    let conn = Connection::open(&path).map_err(|e| format!("{ACTIVITY_DB_FILE}: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS sync_activity (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           ts_ms INTEGER NOT NULL,
           peer_id TEXT NOT NULL,
           peer_name TEXT NOT NULL,
           transport TEXT NOT NULL,
           direction TEXT NOT NULL,
           status TEXT NOT NULL,
           pulled_count INTEGER NOT NULL DEFAULT 0,
           pushed_count INTEGER NOT NULL DEFAULT 0,
           conflict_count INTEGER NOT NULL DEFAULT 0,
           skipped_count INTEGER NOT NULL DEFAULT 0,
           summary TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_sync_activity_ts ON sync_activity(ts_ms DESC);
         CREATE INDEX IF NOT EXISTS idx_sync_activity_status ON sync_activity(status);
         CREATE INDEX IF NOT EXISTS idx_sync_activity_peer ON sync_activity(peer_id);",
    )
    .map_err(|e| format!("{ACTIVITY_DB_FILE}: {e}"))?;
    Ok(conn)
}

fn strip_home_paths(input: &str) -> String {
    let mut out = input.to_string();
    for prefix in ["/home/", "/Users/", "C:\\Users\\", "c:\\users\\"] {
        while let Some(pos) = out.find(prefix) {
            let after = pos + prefix.len();
            let rest = &out[after..];
            let end = rest
                .find(|c: char| c == '/' || c == '\\' || c.is_whitespace() || c == ':' || c == '"')
                .unwrap_or(rest.len());
            out.replace_range(pos..after + end, "[path]");
        }
    }
    out
}

fn strip_pairing_codes(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 7 <= chars.len()
            && chars[i + 3] == '-'
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
            && (i + 7 == chars.len() || !chars[i + 7].is_ascii_alphanumeric())
            && chars[i..i + 3]
                .iter()
                .all(|c| c.is_ascii_uppercase() || ('2'..='9').contains(c))
            && chars[i + 4..i + 7]
                .iter()
                .all(|c| c.is_ascii_uppercase() || ('2'..='9').contains(c))
        {
            out.push_str("[code]");
            i += 7;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn strip_bearer_and_hex_tokens(input: &str) -> String {
    let mut words = Vec::new();
    let mut redact_next = false;
    for word in input.split_whitespace() {
        if redact_next {
            words.push("[redacted]");
            redact_next = false;
            continue;
        }
        let lower = word.to_ascii_lowercase();
        if lower == "bearer" {
            words.push("Bearer");
            redact_next = true;
            continue;
        }
        let stripped = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        if stripped.starts_with("mesh_") && stripped.len() >= 16 {
            words.push("[token]");
            continue;
        }
        if stripped.len() >= 32 && stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
            words.push("[token]");
            continue;
        }
        words.push(word);
    }
    words.join(" ")
}

/// Redact secrets, tokens, pairing codes, and private paths before persistence.
pub fn redact_activity_text(raw: &str, config_dir: &Path) -> String {
    let cfg = config_dir.to_string_lossy();
    let mut s = raw.replace(['\n', '\r'], " ");
    if !cfg.is_empty() {
        s = s.replace(cfg.as_ref(), "[config]");
    }
    s = crate::redact::redact_secrets(&s);
    s = crate::mesh_chat::sanitize_sync_text(&s, config_dir);
    s = strip_home_paths(&s);
    s = strip_pairing_codes(&s);
    s = strip_bearer_and_hex_tokens(&s);
    let trimmed = s.trim();
    if trimmed.chars().count() > MAX_TEXT_CHARS {
        let mut out: String = trimmed.chars().take(MAX_TEXT_CHARS - 1).collect();
        out.push('…');
        out
    } else {
        trimmed.to_string()
    }
}

fn prune_locked(conn: &Connection, now_ms: u64) -> Result<(), String> {
    let cutoff = now_ms.saturating_sub(ACTIVITY_MAX_AGE_MS);
    conn.execute(
        "DELETE FROM sync_activity WHERE ts_ms < ?1",
        params![cutoff as i64],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM sync_activity WHERE id NOT IN (
           SELECT id FROM sync_activity ORDER BY ts_ms DESC, id DESC LIMIT ?1
         )",
        params![ACTIVITY_MAX_ENTRIES as i64],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Append one redacted sync pass summary and enforce the 30-day / 5,000-entry caps.
pub fn record_activity(
    config_dir: &Path,
    entry: &NewSyncActivity<'_>,
    now_ms: u64,
) -> Result<(), String> {
    let _guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let conn = open_db(config_dir)?;
    let summary = redact_activity_text(entry.summary, config_dir);
    let peer_name = redact_activity_text(entry.peer_name, config_dir);
    let peer_id = entry.peer_id.trim();
    let transport = entry.transport.trim();
    let direction = entry.direction.trim();
    let status = entry.status.trim();
    conn.execute(
        "INSERT INTO sync_activity (
           ts_ms, peer_id, peer_name, transport, direction, status,
           pulled_count, pushed_count, conflict_count, skipped_count, summary
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            now_ms as i64,
            peer_id,
            peer_name,
            transport,
            direction,
            status,
            entry.pulled_count as i64,
            entry.pushed_count as i64,
            entry.conflict_count as i64,
            entry.skipped_count as i64,
            summary,
        ],
    )
    .map_err(|e| format!("{ACTIVITY_DB_FILE}: {e}"))?;
    prune_locked(&conn, now_ms)
}

/// Query redacted sync activity entries newest-first with filter and peer scoping.
pub fn query_activity(
    config_dir: &Path,
    filter: ActivityFilter,
    peer_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<ActivityPage, String> {
    let _guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = db_path(config_dir);
    if !path.is_file() {
        return Ok(ActivityPage {
            entries: Vec::new(),
            total: 0,
            has_more: false,
        });
    }
    let conn = open_db(config_dir)?;
    let mut clauses: Vec<String> = Vec::new();
    let mut bind_peer: Option<String> = None;
    match filter {
        ActivityFilter::All => {}
        ActivityFilter::Errors => clauses.push("status = 'error'".into()),
        ActivityFilter::Conflicts => {
            clauses.push("(status = 'conflict' OR conflict_count > 0)".into())
        }
        ActivityFilter::Skipped => clauses.push("(status = 'skipped' OR skipped_count > 0)".into()),
    }
    if let Some(pid) = peer_id.map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("peer_id = ?1".into());
        bind_peer = Some(pid.to_string());
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    let count_sql = format!("SELECT COUNT(*) FROM sync_activity{where_sql}");
    let total: usize = if let Some(ref pid) = bind_peer {
        conn.query_row(&count_sql, params![pid], |r| r.get::<_, i64>(0))
    } else {
        conn.query_row(&count_sql, [], |r| r.get::<_, i64>(0))
    }
    .map_err(|e| e.to_string())?
    .max(0) as usize;

    let cap = limit.clamp(1, 200);
    let select_sql = format!(
        "SELECT id, ts_ms, peer_id, peer_name, transport, direction, status,
                pulled_count, pushed_count, conflict_count, skipped_count, summary
         FROM sync_activity{where_sql}
         ORDER BY ts_ms DESC, id DESC
         LIMIT {} OFFSET {}",
        cap, offset
    );
    let mut stmt = conn.prepare(&select_sql).map_err(|e| e.to_string())?;
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SyncActivityEntry> {
        Ok(SyncActivityEntry {
            id: r.get(0)?,
            ts_ms: r.get::<_, i64>(1)?.max(0) as u64,
            peer_id: r.get(2)?,
            peer_name: r.get(3)?,
            transport: r.get(4)?,
            direction: r.get(5)?,
            status: r.get(6)?,
            pulled_count: r.get::<_, i64>(7)?.max(0) as usize,
            pushed_count: r.get::<_, i64>(8)?.max(0) as usize,
            conflict_count: r.get::<_, i64>(9)?.max(0) as usize,
            skipped_count: r.get::<_, i64>(10)?.max(0) as usize,
            summary: r.get(11)?,
        })
    };
    let rows: Vec<SyncActivityEntry> = if let Some(ref pid) = bind_peer {
        stmt.query_map(params![pid], map_row)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    } else {
        stmt.query_map([], map_row)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let has_more = offset.saturating_add(rows.len()) < total;
    Ok(ActivityPage {
        entries: rows,
        total,
        has_more,
    })
}

/// Remove all entries from the local sync activity log immediately.
pub fn clear_activity(config_dir: &Path) -> Result<(), String> {
    let _guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !db_path(config_dir).is_file() {
        return Ok(());
    }
    let conn = open_db(config_dir)?;
    conn.execute("DELETE FROM sync_activity", [])
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp(label: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-sync-activity-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sync_activity_log_persists_is_bounded_and_redacted() {
        let dir = tmp("bounded");
        let base_ms = 2_000_000_000_000u64;
        let old_ms = base_ms - ACTIVITY_MAX_AGE_MS - 1_000;

        // Sensitive strings must be redacted before writing to SQLite.
        let secret_summary = format!(
            "failed Bearer supersecret99 token=mesh_0123456789abcdef0123456789abcdef code K7M-2QX path {}/notes /home/user/private.txt sk-ant-api03-1234567890abcdef1234567890abcdef",
            dir.display()
        );
        record_activity(
            &dir,
            &NewSyncActivity {
                peer_id: "peer-1",
                peer_name: "Laptop",
                transport: "LAN Direct",
                direction: "both",
                status: "error",
                pulled_count: 1,
                pushed_count: 2,
                conflict_count: 0,
                skipped_count: 0,
                summary: &secret_summary,
            },
            base_ms,
        )
        .unwrap();

        let page = query_activity(&dir, ActivityFilter::Errors, Some("peer-1"), 20, 0).unwrap();
        assert_eq!(page.total, 1);
        let txt = &page.entries[0].summary;
        assert!(!txt.contains("supersecret99"), "bearer leaked: {txt}");
        assert!(!txt.contains("mesh_012345"), "mesh token leaked: {txt}");
        assert!(!txt.contains("K7M-2QX"), "pair code leaked: {txt}");
        assert!(!txt.contains("/home/user"), "home path leaked: {txt}");
        assert!(!txt.contains("sk-ant-api03"), "api key leaked: {txt}");

        // Old entry past 30 days is pruned on next insert.
        record_activity(
            &dir,
            &NewSyncActivity {
                peer_id: "peer-2",
                peer_name: "Old",
                transport: "Tailscale",
                direction: "pull",
                status: "skipped",
                skipped_count: 1,
                summary: "old entry",
                ..NewSyncActivity::default()
            },
            old_ms,
        )
        .unwrap();
        record_activity(
            &dir,
            &NewSyncActivity {
                peer_id: "peer-2",
                peer_name: "Fresh",
                transport: "Tailscale",
                direction: "pull",
                status: "conflict",
                conflict_count: 1,
                summary: "1 conflict created",
                ..NewSyncActivity::default()
            },
            base_ms + 10,
        )
        .unwrap();
        let all = query_activity(&dir, ActivityFilter::All, None, 50, 0).unwrap();
        assert_eq!(all.total, 2, "expired row should be pruned");
        let conflicts = query_activity(&dir, ActivityFilter::Conflicts, None, 50, 0).unwrap();
        assert_eq!(conflicts.total, 1);

        // Enforce 5,000-row cap via bulk insert then trigger prune through record_activity.
        {
            let conn = open_db(&dir).unwrap();
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..5_020usize {
                tx.execute(
                    "INSERT INTO sync_activity (ts_ms, peer_id, peer_name, transport, direction, status, pulled_count, pushed_count, conflict_count, skipped_count, summary)
                     VALUES (?1, 'bulk', 'Bulk', 'LAN Direct', 'both', 'ok', 0, 0, 0, 0, ?2)",
                    params![(base_ms + 100 + i as u64) as i64, format!("row {i}")],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        record_activity(
            &dir,
            &NewSyncActivity {
                peer_id: "bulk",
                peer_name: "Bulk",
                transport: "LAN Direct",
                direction: "both",
                status: "ok",
                summary: "latest",
                ..NewSyncActivity::default()
            },
            base_ms + 10_000,
        )
        .unwrap();
        let capped = query_activity(&dir, ActivityFilter::All, None, 10, 0).unwrap();
        assert_eq!(capped.total, ACTIVITY_MAX_ENTRIES);
        assert_eq!(capped.entries[0].summary, "latest");

        clear_activity(&dir).unwrap();
        let empty = query_activity(&dir, ActivityFilter::All, None, 10, 0).unwrap();
        assert_eq!(empty.total, 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
