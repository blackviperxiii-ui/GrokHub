//! SQLite DDL and open/rebuild for the code graph cache.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

pub const SCHEMA_VERSION: &str = "4";
const PREV_SCHEMA_VERSION: &str = "3";
pub const PATH_TOKENS_VERSION: &str = "1";

const DDL: &str = "
PRAGMA foreign_keys = ON;
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE files (
  id       INTEGER PRIMARY KEY,
  path     TEXT NOT NULL UNIQUE,
  lang     TEXT NOT NULL,
  mtime_ns INTEGER NOT NULL,
  size     INTEGER NOT NULL,
  hash     TEXT NOT NULL
);
CREATE TABLE symbols (
  id          INTEGER PRIMARY KEY,
  file_id     INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  name        TEXT NOT NULL,
  qualified   TEXT NOT NULL,
  kind        TEXT NOT NULL,
  signature   TEXT NOT NULL,
  start_line  INTEGER NOT NULL,
  end_line    INTEGER NOT NULL,
  parent_id   INTEGER REFERENCES symbols(id) ON DELETE SET NULL,
  exported    INTEGER NOT NULL DEFAULT 0,
  path_tokens TEXT NOT NULL DEFAULT ''
);
CREATE INDEX symbols_name ON symbols(name);
CREATE INDEX symbols_file ON symbols(file_id);
CREATE TABLE edges (
  id         INTEGER PRIMARY KEY,
  src_file   INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  src_symbol INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
  dst_symbol INTEGER REFERENCES symbols(id) ON DELETE SET NULL,
  dst_name   TEXT NOT NULL,
  kind       TEXT NOT NULL CHECK (kind IN ('calls','imports','extends','contains','references')),
  line       INTEGER NOT NULL,
  import_path TEXT,
  import_orig TEXT,
  soft       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX edges_dst ON edges(dst_symbol, kind);
CREATE INDEX edges_src ON edges(src_symbol, kind);
CREATE INDEX edges_dst_name ON edges(dst_name);
CREATE INDEX edges_src_file ON edges(src_file, dst_name);
";

const FTS_DDL: &str = "
CREATE VIRTUAL TABLE symbols_fts USING fts5(
  name, qualified, signature, path_tokens, terms, doc, body, place,
  content='symbols',
  content_rowid='id'
);
CREATE TRIGGER symbols_fts_ai AFTER INSERT ON symbols BEGIN
  INSERT INTO symbols_fts(rowid, name, qualified, signature, path_tokens, terms, doc, body, place)
  VALUES (new.id, new.name, new.qualified, new.signature, new.path_tokens, new.terms, new.doc, new.body, new.place);
END;
CREATE TRIGGER symbols_fts_ad AFTER DELETE ON symbols BEGIN
  INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified, signature, path_tokens, terms, doc, body, place)
  VALUES ('delete', old.id, old.name, old.qualified, old.signature, old.path_tokens, old.terms, old.doc, old.body, old.place);
END;
CREATE TRIGGER symbols_fts_au AFTER UPDATE OF name, qualified, signature, path_tokens, terms, doc, body, place ON symbols BEGIN
  INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified, signature, path_tokens, terms, doc, body, place)
  VALUES ('delete', old.id, old.name, old.qualified, old.signature, old.path_tokens, old.terms, old.doc, old.body, old.place);
  INSERT INTO symbols_fts(rowid, name, qualified, signature, path_tokens, terms, doc, body, place)
  VALUES (new.id, new.name, new.qualified, new.signature, new.path_tokens, new.terms, new.doc, new.body, new.place);
END;
";

/// Columns concept search reads, and the files an older cache still has
/// to fill them for.
const SEARCH_DDL: &str = "
ALTER TABLE symbols ADD COLUMN terms TEXT NOT NULL DEFAULT '';
ALTER TABLE symbols ADD COLUMN doc TEXT NOT NULL DEFAULT '';
ALTER TABLE symbols ADD COLUMN body TEXT NOT NULL DEFAULT '';
ALTER TABLE symbols ADD COLUMN place TEXT NOT NULL DEFAULT '';
CREATE TABLE IF NOT EXISTS search_backfill (file_id INTEGER PRIMARY KEY);
";
const SEARCH_VERSION: &str = "1";

/// Build space-separated FTS5-searchable tokens from a relative file path.
/// Splits on separators (`/`, `\`, `_`, `-`, `.`, whitespace) and on
/// camelCase / PascalCase / acronym / digit-to-upper boundaries, keeping
/// both the split parts and the original joined segment when split.
pub fn path_tokens(rel_path: &str) -> String {
    let mut out = Vec::new();
    for seg in rel_path
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        let parts = split_camel_case(seg);
        if parts.len() > 1 {
            out.extend(parts);
            out.push(seg);
        } else {
            out.push(seg);
        }
    }
    out.join(" ")
}

pub(super) fn split_camel_case(s: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    if chars.len() <= 1 {
        return vec![s];
    }
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let (_, prev) = chars[i - 1];
        let (byte_idx, curr) = chars[i];
        let next = chars.get(i + 1).map(|&(_, c)| c);
        let boundary = (prev.is_lowercase() && curr.is_uppercase())
            || (prev.is_ascii_digit() && curr.is_uppercase())
            || (prev.is_uppercase() && curr.is_uppercase() && next.is_some_and(char::is_lowercase));
        if boundary {
            parts.push(&s[start..byte_idx]);
            start = byte_idx;
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Indexes added since schema 4, made on open so older caches get them.
/// Without `symbols_parent`, deleting a symbol scans every symbol.
const MORE_INDEXES: &str = "
CREATE INDEX IF NOT EXISTS edges_src_file ON edges(src_file, dst_name);
CREATE INDEX IF NOT EXISTS symbols_parent ON symbols(parent_id);
CREATE INDEX IF NOT EXISTS symbols_qualified ON symbols(qualified);
CREATE INDEX IF NOT EXISTS edges_imports ON edges(src_file) WHERE kind = 'imports';
";

pub fn open(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    match try_open(path) {
        Ok(conn) => Ok(conn),
        // Another process is writing: the cache is busy, not broken.
        Err(e) if e.contains("database is locked") || e.contains("database table is locked") => {
            Err(e)
        }
        Err(_) => {
            wipe(path);
            try_open(path)
        }
    }
}

fn try_open(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -32768; PRAGMA foreign_keys = ON;",
    )
    .map_err(|e| e.to_string())?;
    let version: Option<String> = match conn.query_row(
        "SELECT value FROM meta WHERE key = 'schema_version'",
        [],
        |r| r.get(0),
    ) {
        Ok(v) => Some(v),
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
            return Err(e.to_string());
        }
        Err(_) => None,
    };
    match version.as_deref() {
        Some(SCHEMA_VERSION) => {
            let _: i64 = conn
                .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let _: i64 = conn
                .query_row("SELECT count(*) FROM symbols_fts", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            if !has_column(&conn, "symbols", "path_tokens")? {
                return Err("missing symbols.path_tokens".into());
            }
            conn.execute_batch(MORE_INDEXES)
                .map_err(|e| e.to_string())?;
            Ok(conn)
        }
        Some(PREV_SCHEMA_VERSION) => {
            let _: i64 = conn
                .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let _: i64 = conn
                .query_row("SELECT count(*) FROM symbols", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let _: i64 = conn
                .query_row("SELECT count(*) FROM edges", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            Ok(conn)
        }
        Some(_) => Err("schema version mismatch".into()),
        None => {
            let tables: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='files'",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if tables > 0 {
                return Err("incomplete schema".into());
            }
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute_batch(DDL).map_err(|e| e.to_string())?;
            tx.execute_batch(SEARCH_DDL).map_err(|e| e.to_string())?;
            tx.execute_batch(FTS_DDL).map_err(|e| e.to_string())?;
            tx.execute_batch(MORE_INDEXES).map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO meta(key, value) VALUES ('schema_version', ?1)",
                [SCHEMA_VERSION],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO meta(key, value) VALUES ('path_tokens_version', ?1)",
                [PATH_TOKENS_VERSION],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO meta(key, value) VALUES ('search_version', ?1)",
                [SEARCH_VERSION],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(conn)
        }
    }
}

/// A connection that reads what is committed while another one writes.
/// It never creates, changes or wipes the cache.
pub fn open_reader(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    conn.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|e| e.to_string())?;
    Ok(conn)
}

/// An empty cache held in memory.
pub fn open_scratch() -> Result<Connection, String> {
    let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    conn.execute_batch(DDL).map_err(|e| e.to_string())?;
    conn.execute_batch(SEARCH_DDL).map_err(|e| e.to_string())?;
    conn.execute_batch(FTS_DDL).map_err(|e| e.to_string())?;
    Ok(conn)
}

fn has_column(conn: &Connection, table: &str, col: &str) -> Result<bool, String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| e.to_string())?;
    for row in rows {
        if row.map_err(|e| e.to_string())? == col {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn needs_migration(conn: &Connection) -> bool {
    let schema_ver: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    let path_ver: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'path_tokens_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    schema_ver.as_deref() != Some(SCHEMA_VERSION)
        || path_ver.as_deref() != Some(PATH_TOKENS_VERSION)
        || !search_current(conn)
}

fn search_current(conn: &Connection) -> bool {
    let version: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'search_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    version.as_deref() == Some(SEARCH_VERSION) && has_column(conn, "symbols", "terms") == Ok(true)
}

/// Add the concept search columns and queue every stored file to fill them.
fn add_search(tx: &Connection) -> Result<(), String> {
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS symbols_fts_ai;
         DROP TRIGGER IF EXISTS symbols_fts_ad;
         DROP TRIGGER IF EXISTS symbols_fts_au;
         DROP TABLE IF EXISTS symbols_fts;",
    )
    .map_err(|e| e.to_string())?;
    if !has_column(tx, "symbols", "terms")? {
        tx.execute_batch(SEARCH_DDL).map_err(|e| e.to_string())?;
    }
    tx.execute_batch(FTS_DDL).map_err(|e| e.to_string())?;
    tx.execute_batch(
        "INSERT INTO symbols_fts(symbols_fts) VALUES('rebuild');
         INSERT OR IGNORE INTO search_backfill(file_id) SELECT id FROM files;",
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('search_version', ?1)",
        [SEARCH_VERSION],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Upgrade an older cache inside `tx`.
pub fn migrate_if_needed(tx: &Connection) -> Result<(), String> {
    migrate_paths(tx)?;
    if !search_current(tx) {
        add_search(tx)?;
    }
    Ok(())
}

/// Upgrade a v3 DB (or backfill stale `path_tokens` on a v4 DB) inside `tx`.
fn migrate_paths(tx: &Connection) -> Result<(), String> {
    let schema_ver: Option<String> = tx
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    let path_ver: Option<String> = tx
        .query_row(
            "SELECT value FROM meta WHERE key = 'path_tokens_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    match schema_ver.as_deref() {
        Some(PREV_SCHEMA_VERSION) => {
            tx.execute_batch(
                "DROP TRIGGER IF EXISTS symbols_fts_ai;
                 DROP TRIGGER IF EXISTS symbols_fts_ad;
                 DROP TRIGGER IF EXISTS symbols_fts_au;
                 DROP TABLE IF EXISTS symbols_fts;
                 CREATE INDEX IF NOT EXISTS edges_src_file ON edges(src_file, dst_name);",
            )
            .map_err(|e| e.to_string())?;
            tx.execute_batch(MORE_INDEXES).map_err(|e| e.to_string())?;
            if !has_column(tx, "symbols", "path_tokens")? {
                tx.execute_batch(
                    "ALTER TABLE symbols ADD COLUMN path_tokens TEXT NOT NULL DEFAULT '';",
                )
                .map_err(|e| e.to_string())?;
            }
            backfill_path_tokens(tx)?;
            if !has_column(tx, "symbols", "terms")? {
                tx.execute_batch(SEARCH_DDL).map_err(|e| e.to_string())?;
            }
            tx.execute("DELETE FROM meta WHERE key = 'search_version'", [])
                .map_err(|e| e.to_string())?;
            tx.execute_batch(FTS_DDL).map_err(|e| e.to_string())?;
            tx.execute("INSERT INTO symbols_fts(symbols_fts) VALUES('rebuild')", [])
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', ?1)",
                [SCHEMA_VERSION],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES ('path_tokens_version', ?1)",
                [PATH_TOKENS_VERSION],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        }
        Some(SCHEMA_VERSION) if path_ver.as_deref() != Some(PATH_TOKENS_VERSION) => {
            backfill_path_tokens(tx)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES ('path_tokens_version', ?1)",
                [PATH_TOKENS_VERSION],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        }
        Some(SCHEMA_VERSION) => Ok(()),
        _ => Err("unexpected schema version during migration".into()),
    }
}

fn backfill_path_tokens(tx: &Connection) -> Result<(), String> {
    let files: Vec<(i64, String)> = {
        let mut stmt = tx
            .prepare("SELECT id, path FROM files")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    let mut update = tx
        .prepare("UPDATE symbols SET path_tokens = ?1 WHERE file_id = ?2 AND path_tokens != ?1")
        .map_err(|e| e.to_string())?;
    for (file_id, path) in files {
        let toks = path_tokens(&path);
        update
            .execute(rusqlite::params![toks, file_id])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn wipe(path: &Path) {
    let _ = std::fs::remove_file(path);
    let wal = PathBuf::from(format!("{}-wal", path.display()));
    let shm = PathBuf::from(format!("{}-shm", path.display()));
    let _ = std::fs::remove_file(wal);
    let _ = std::fs::remove_file(shm);
}
