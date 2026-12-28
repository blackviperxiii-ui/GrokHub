//! SQLite DDL and open/rebuild for the code graph cache.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

pub const SCHEMA_VERSION: &str = "3";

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
  id         INTEGER PRIMARY KEY,
  file_id    INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  name       TEXT NOT NULL,
  qualified  TEXT NOT NULL,
  kind       TEXT NOT NULL,
  signature  TEXT NOT NULL,
  start_line INTEGER NOT NULL,
  end_line   INTEGER NOT NULL,
  parent_id  INTEGER REFERENCES symbols(id) ON DELETE SET NULL,
  exported   INTEGER NOT NULL DEFAULT 0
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
CREATE VIRTUAL TABLE symbols_fts USING fts5(name, qualified, signature, content='symbols', content_rowid='id');
CREATE TRIGGER symbols_fts_ai AFTER INSERT ON symbols BEGIN
  INSERT INTO symbols_fts(rowid, name, qualified, signature)
  VALUES (new.id, new.name, new.qualified, new.signature);
END;
CREATE TRIGGER symbols_fts_ad AFTER DELETE ON symbols BEGIN
  INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified, signature)
  VALUES ('delete', old.id, old.name, old.qualified, old.signature);
END;
CREATE TRIGGER symbols_fts_au AFTER UPDATE ON symbols BEGIN
  INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified, signature)
  VALUES ('delete', old.id, old.name, old.qualified, old.signature);
  INSERT INTO symbols_fts(rowid, name, qualified, signature)
  VALUES (new.id, new.name, new.qualified, new.signature);
END;
";

pub fn open(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    match try_open(path) {
        Ok(conn) => Ok(conn),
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
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
        .map_err(|e| e.to_string())?;
    let version: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    match version.as_deref() {
        Some(SCHEMA_VERSION) => {
            let _: i64 = conn
                .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS edges_src_file ON edges(src_file, dst_name);",
            )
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
            conn.execute_batch(DDL).map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO meta(key, value) VALUES ('schema_version', ?1)",
                [SCHEMA_VERSION],
            )
            .map_err(|e| e.to_string())?;
            Ok(conn)
        }
    }
}

pub fn wipe(path: &Path) {
    let _ = std::fs::remove_file(path);
    let wal = PathBuf::from(format!("{}-wal", path.display()));
    let shm = PathBuf::from(format!("{}-shm", path.display()));
    let _ = std::fs::remove_file(wal);
    let _ = std::fs::remove_file(shm);
}
