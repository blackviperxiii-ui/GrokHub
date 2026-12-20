//! Incremental mtime+hash sync of the workspace into the SQLite cache.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use super::extract::{self, Lang};
use super::resolve;
use super::schema;

const MAX_FILES: usize = 50_000;
const MAX_FILE_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone, Default)]
pub struct SyncStats {
    pub indexed: usize,
    pub changed: usize,
    pub removed: usize,
    pub files: usize,
    pub capped: bool,
}

static DIRTY: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());

/// Optional hook: record paths a watcher saw. Lazy sync stays the source of truth.
pub fn mark_dirty(workspace: &Path, paths: &[PathBuf]) {
    if let Ok(mut dirty) = DIRTY.lock() {
        for p in paths {
            dirty.push((workspace.to_path_buf(), p.clone()));
        }
    }
}

pub fn sync_workspace(
    workspace: &Path,
    config_dir: &Path,
) -> Result<(Connection, SyncStats), String> {
    if let Ok(mut dirty) = DIRTY.lock() {
        dirty.retain(|(ws, _)| ws != workspace);
    }
    let db = super::db_path(workspace, config_dir);
    let conn = schema::open(&db)?;
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('root', ?1)",
        [workspace.to_string_lossy().as_ref()],
    )
    .map_err(|e| e.to_string())?;

    let (candidates, capped) = collect_source_files(workspace);
    let mut stats = SyncStats {
        capped,
        ..SyncStats::default()
    };

    let stored = load_stored(&conn)?;
    let mut seen: HashSet<String> = HashSet::new();

    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for (rel, abs, lang) in &candidates {
        seen.insert(rel.clone());
        let meta = std::fs::metadata(abs).map_err(|e| e.to_string())?;
        let size = meta.len() as i64;
        let mtime_ns = mtime_ns(&meta);
        if let Some(row) = stored.get(rel)
            && row.mtime_ns == mtime_ns
            && row.size == size
        {
            continue;
        }
        let bytes = std::fs::read(abs).map_err(|e| e.to_string())?;
        let hash = hex_sha256(&bytes);
        if let Some(row) = stored.get(rel)
            && row.hash == hash
        {
            tx.execute(
                "UPDATE files SET mtime_ns = ?1, size = ?2 WHERE id = ?3",
                params![mtime_ns, size, row.id],
            )
            .map_err(|e| e.to_string())?;
            continue;
        }
        let src = String::from_utf8_lossy(&bytes);
        let parsed = extract::parse_file(&src, *lang).ok_or_else(|| format!("parse {rel}"))?;
        if let Some(row) = stored.get(rel) {
            tx.execute("DELETE FROM files WHERE id = ?1", [row.id])
                .map_err(|e| e.to_string())?;
            stats.changed += 1;
        } else {
            stats.indexed += 1;
        }
        insert_file(&tx, rel, lang.as_str(), mtime_ns, size, &hash, &parsed)?;
    }

    for (rel, row) in &stored {
        if !seen.contains(rel) {
            tx.execute("DELETE FROM files WHERE id = ?1", [row.id])
                .map_err(|e| e.to_string())?;
            stats.removed += 1;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;

    if stored.is_empty() || stats.indexed + stats.changed + stats.removed > 0 {
        resolve::resolve_all(&conn)?;
    }

    stats.files = count_files(&conn)?;
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('last_sync_ms', ?1)",
        [now.to_string()],
    )
    .map_err(|e| e.to_string())?;
    Ok((conn, stats))
}

struct Stored {
    id: i64,
    mtime_ns: i64,
    size: i64,
    hash: String,
}

fn load_stored(conn: &Connection) -> Result<HashMap<String, Stored>, String> {
    let mut stmt = conn
        .prepare("SELECT id, path, mtime_ns, size, hash FROM files")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(1)?,
                Stored {
                    id: r.get(0)?,
                    mtime_ns: r.get(2)?,
                    size: r.get(3)?,
                    hash: r.get(4)?,
                },
            ))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn insert_file(
    conn: &Connection,
    rel: &str,
    lang: &str,
    mtime_ns: i64,
    size: i64,
    hash: &str,
    parsed: &extract::ExtractedFile,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO files(path, lang, mtime_ns, size, hash) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![rel, lang, mtime_ns, size, hash],
    )
    .map_err(|e| e.to_string())?;
    let file_id = conn.last_insert_rowid();
    let mut ids = Vec::with_capacity(parsed.symbols.len());
    for sym in &parsed.symbols {
        conn.execute(
            "INSERT INTO symbols(file_id, name, qualified, kind, signature, start_line, end_line, parent_id, exported)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
            params![
                file_id,
                sym.name,
                sym.qualified,
                sym.kind,
                sym.signature,
                sym.start_line as i64,
                sym.end_line as i64,
                i64::from(sym.exported)
            ],
        )
        .map_err(|e| e.to_string())?;
        ids.push(conn.last_insert_rowid());
    }
    for (i, sym) in parsed.symbols.iter().enumerate() {
        if let Some(p) = sym.parent {
            conn.execute(
                "UPDATE symbols SET parent_id = ?1 WHERE id = ?2",
                params![ids[p], ids[i]],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    for edge in &parsed.edges {
        let src_symbol = edge.src_symbol.map(|i| ids[i]);
        conn.execute(
            "INSERT INTO edges(src_file, src_symbol, dst_symbol, dst_name, kind, line, import_path, import_orig)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7)",
            params![
                file_id,
                src_symbol,
                edge.dst_name,
                edge.kind,
                edge.line as i64,
                edge.import_path,
                edge.import_orig
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn count_files(conn: &Connection) -> Result<usize, String> {
    conn.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))
        .map(|n| n as usize)
        .map_err(|e| e.to_string())
}

fn collect_source_files(root: &Path) -> (Vec<(String, PathBuf, Lang)>, bool) {
    let mut out = Vec::new();
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                "target" | "node_modules" | ".git" | "dist" | "build" | "__pycache__" | ".venv"
            )
        });

    for entry in builder.build().flatten() {
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        let Some(lang) = Lang::from_path(path) else {
            continue;
        };
        if let Ok(meta) = entry.metadata()
            && meta.len() > MAX_FILE_BYTES
        {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        out.push((rel, path.to_path_buf(), lang));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    let capped = out.len() > MAX_FILES;
    if capped {
        out.truncate(MAX_FILES);
    }
    (out, capped)
}

fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
