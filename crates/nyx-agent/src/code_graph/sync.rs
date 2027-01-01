//! Incremental content-hash sync of the workspace into the SQLite cache.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use super::extract::{self, Lang};
use super::resolve;
use super::sampling;
use super::schema;

const MAX_FILES: usize = 50_000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const HASH_TTL_MS: i64 = 10_000;
const RESOLVER_VERSION: &str = "3";

#[derive(Debug, Clone, Default)]
pub struct SyncStats {
    pub indexed: usize,
    pub changed: usize,
    pub removed: usize,
    pub skipped: usize,
    pub files: usize,
    pub capped: bool,
    pub total_files: usize,
}

#[derive(Default)]
struct DirtyState {
    next: u64,
    /// Canonical file path -> generation of its latest edit.
    files: HashMap<PathBuf, u64>,
}

static DIRTY: LazyLock<Mutex<DirtyState>> = LazyLock::new(|| Mutex::new(DirtyState::default()));

#[derive(Default)]
struct WorkspaceWatches {
    watches: nyx_core::file_watch::FileWatches,
    /// Canonical workspace root -> (watch id, access sequence).
    ids: HashMap<PathBuf, (String, u64)>,
    seq: u64,
}

static WORKSPACE_WATCHES: LazyLock<Mutex<WorkspaceWatches>> =
    LazyLock::new(|| Mutex::new(WorkspaceWatches::default()));

/// Poll [`nyx_core::file_watch::FileWatches`] for external changes under
/// `workspace` and feed any changed paths into [`mark_dirty`]. First call
/// establishes the baseline snapshot; subsequent calls detect external edits.
pub fn poll_workspace_watch(workspace: &Path) -> usize {
    let root = canonical_root(workspace);
    let root_str = root.to_string_lossy().into_owned();
    let events = {
        let mut pool = WORKSPACE_WATCHES.lock().unwrap_or_else(|e| e.into_inner());
        pool.seq = pool.seq.saturating_add(1);
        let seq = pool.seq;
        if let Some((id, last_used)) = pool.ids.get_mut(&root) {
            *last_used = seq;
            let id = id.clone();
            pool.watches.events(&id).unwrap_or_default()
        } else {
            if pool.ids.len() >= nyx_core::file_watch::WATCH_MAX {
                if let Some((oldest_root, (oldest_id, _))) = pool
                    .ids
                    .iter()
                    .min_by_key(|(_, (_, used))| *used)
                    .map(|(r, (id, u))| (r.clone(), (id.clone(), *u)))
                {
                    let _ = pool.watches.unwatch(&oldest_id);
                    pool.ids.remove(&oldest_root);
                }
            }
            if let Ok(watching) = pool
                .watches
                .watch_with_limits(&root_str, nyx_core::file_watch::WatchLimits::workspace())
            {
                pool.ids.insert(root.clone(), (watching.id, seq));
            }
            Vec::new()
        }
    };
    if events.is_empty() {
        return 0;
    }
    let paths: Vec<PathBuf> = events.into_iter().map(|e| e.path).collect();
    let count = paths.len();
    mark_dirty(workspace, &paths);
    count
}

fn canonical_root(workspace: &Path) -> PathBuf {
    workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf())
}

/// Record files edited by the agent or seen by a watcher.
pub fn mark_dirty(workspace: &Path, paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let root = canonical_root(workspace);
    let normalized: Vec<PathBuf> = paths
        .iter()
        .filter(|p| {
            Lang::from_path(p).is_some()
                || p.file_name()
                    .is_some_and(|n| n == ".gitignore" || n == ".ignore")
        })
        .map(|p| {
            let abs = if p.is_absolute() {
                p.clone()
            } else {
                root.join(p)
            };
            crate::tools::canonical_prefix(&abs)
        })
        .collect();
    if normalized.is_empty() {
        return;
    }
    let mut dirty = DIRTY.lock().unwrap_or_else(|e| e.into_inner());
    for p in normalized {
        dirty.next += 1;
        let generation = dirty.next;
        dirty.files.insert(p, generation);
    }
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
pub fn sync_workspace(
    workspace: &Path,
    config_dir: &Path,
) -> Result<(Connection, SyncStats), String> {
    sync_focused(workspace, config_dir, &[], MAX_FILES)
}

pub fn sync_focused(
    workspace: &Path,
    config_dir: &Path,
    focus: &[String],
    limit: usize,
) -> Result<(Connection, SyncStats), String> {
    let _ = poll_workspace_watch(workspace);
    let root = canonical_root(workspace);
    let snapshot: Vec<(PathBuf, u64)> = {
        let dirty = DIRTY.lock().unwrap_or_else(|e| e.into_inner());
        dirty
            .files
            .iter()
            .filter(|(p, _)| p.starts_with(&root))
            .map(|(p, g)| (p.clone(), *g))
            .collect()
    };
    let dirty: HashSet<String> = snapshot.iter().map(|(p, _)| relative(&root, p)).collect();

    // Keep the caller's root for walking so returned paths and metadata stay consistent.
    let result = sync_inner(workspace, config_dir, focus, limit, &dirty);
    if result.is_ok() && !snapshot.is_empty() {
        let mut state = DIRTY.lock().unwrap_or_else(|e| e.into_inner());
        for (p, generation) in snapshot {
            if state.files.get(&p) == Some(&generation) {
                state.files.remove(&p);
            }
        }
    }
    result
}

pub const DEFAULT_LIMIT: usize = MAX_FILES;

#[cfg(test)]
pub fn is_dirty(workspace: &Path, path: &Path) -> bool {
    let root = canonical_root(workspace);
    let abs = crate::tools::canonical_prefix(&root.join(path));
    DIRTY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .files
        .contains_key(&abs)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn meta(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
        [key, value],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

type Candidate = (String, PathBuf, Lang);
type DirtyFiles = (Vec<Candidate>, Vec<String>);

fn sync_inner(
    workspace: &Path,
    config_dir: &Path,
    focus: &[String],
    limit: usize,
    dirty: &HashSet<String>,
) -> Result<(Connection, SyncStats), String> {
    let db = super::db_path(workspace, config_dir);
    let mut conn = schema::open(&db)?;
    if schema::needs_migration(&conn) {
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        match schema::migrate_if_needed(&tx) {
            Ok(()) => {
                let stats = sync_tx(&tx, workspace, focus, limit, dirty)?;
                tx.commit().map_err(|e| e.to_string())?;
                return Ok((conn, stats));
            }
            Err(_) => {
                drop(tx);
                drop(conn);
                schema::wipe(&db);
                conn = schema::open(&db)?;
            }
        }
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let stats = sync_tx(&tx, workspace, focus, limit, dirty)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok((conn, stats))
}

fn sync_tx(
    tx: &Connection,
    workspace: &Path,
    focus: &[String],
    limit: usize,
    dirty: &HashSet<String>,
) -> Result<SyncStats, String> {
    set_meta(tx, "root", workspace.to_string_lossy().as_ref())?;

    let stored = load_stored(tx)?;
    let now = now_ms();
    let last_hash = meta(tx, "last_full_hash_ms")?.and_then(|v| v.parse::<i64>().ok());
    let expired = match last_hash {
        Some(last) => now < last || now - last >= HASH_TTL_MS,
        None => true,
    };
    let resolver_current = meta(tx, "resolver_version")?.as_deref() == Some(RESOLVER_VERSION);
    let previous_total = meta(tx, "capped_total")?
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let previous_capped = previous_total > 0;
    let focus_key = serde_json::to_string(focus).map_err(|e| e.to_string())?;
    let focus_changed =
        previous_capped && meta(tx, "sample_focus")?.as_deref() != Some(focus_key.as_str());

    let mut dirty_only = None;
    if !dirty.is_empty() && !expired && resolver_current && !focus_changed {
        dirty_only = collect_dirty(workspace, dirty, &stored, previous_capped)?;
    }

    let (candidates, mut removed, capped, total_files, partial) = match dirty_only {
        Some((candidates, removed)) => (
            candidates,
            removed,
            previous_capped,
            if previous_capped {
                previous_total
            } else {
                stored.len()
            },
            true,
        ),
        None => {
            let (candidates, total) = collect_source_files(workspace, limit, focus);
            let seen: HashSet<&str> = candidates.iter().map(|c| c.0.as_str()).collect();
            let removed: Vec<String> = stored
                .keys()
                .filter(|rel| !seen.contains(rel.as_str()))
                .cloned()
                .collect();
            let capped = total > limit;
            (candidates, removed, capped, total, false)
        }
    };
    removed.sort();

    let mut stats = SyncStats {
        capped,
        total_files,
        ..SyncStats::default()
    };
    let mut changes = resolve::Changes::default();

    for (rel, abs, lang) in &candidates {
        let metadata = std::fs::metadata(abs).map_err(|e| e.to_string())?;
        let size = metadata.len() as i64;
        let mtime = mtime_ns(&metadata);
        if let Some(row) = stored.get(rel)
            && row.mtime_ns == mtime
            && row.size == size
            && !expired
            && !dirty.contains(rel)
        {
            continue;
        }
        let bytes = std::fs::read(abs).map_err(|e| e.to_string())?;
        let hash = hex_sha256(&bytes);
        if let Some(row) = stored.get(rel)
            && row.hash == hash
        {
            if row.mtime_ns != mtime || row.size != size {
                tx.execute(
                    "UPDATE files SET mtime_ns = ?1, size = ?2 WHERE id = ?3",
                    params![mtime, size, row.id],
                )
                .map_err(|e| e.to_string())?;
            }
            continue;
        }
        if bytes.contains(&0) {
            stats.skipped += 1;
            continue;
        }
        let Ok(src) = std::str::from_utf8(&bytes) else {
            stats.skipped += 1;
            continue;
        };
        let Some(parsed) = extract::parse_file(src, *lang) else {
            stats.skipped += 1;
            continue;
        };
        if let Some(row) = stored.get(rel) {
            delete_file(tx, row.id, &mut changes)?;
            stats.changed += 1;
        } else {
            changes.added_or_removed.push(rel.clone());
            stats.indexed += 1;
        }
        let file_id = insert_file(tx, rel, lang.as_str(), mtime, size, &hash, &parsed)?;
        changes.files.insert(file_id);
        changes
            .names
            .extend(parsed.symbols.iter().map(|s| s.name.clone()));
    }

    for rel in &removed {
        if let Some(row) = stored.get(rel) {
            delete_file(tx, row.id, &mut changes)?;
            changes.added_or_removed.push(rel.clone());
            stats.removed += 1;
        }
    }

    if !resolver_current || (stored.is_empty() && stats.indexed > 0) {
        resolve::resolve_all(tx)?;
        set_meta(tx, "resolver_version", RESOLVER_VERSION)?;
    } else if stats.indexed + stats.changed + stats.removed > 0 {
        resolve::resolve_changed(tx, &changes)?;
    }

    stats.files = count_files(tx)?;
    if !partial {
        // Only a sync that actually rehashed every file restarts the TTL.
        if expired {
            set_meta(tx, "last_full_hash_ms", &now.to_string())?;
        }
        set_meta(
            tx,
            "capped_total",
            &if capped { total_files } else { 0 }.to_string(),
        )?;
        set_meta(tx, "sample_focus", &focus_key)?;
    }
    set_meta(tx, "last_sync_ms", &now.to_string())?;
    Ok(stats)
}

fn delete_file(conn: &Connection, id: i64, changes: &mut resolve::Changes) -> Result<(), String> {
    {
        let mut stmt = conn
            .prepare_cached("SELECT name FROM symbols WHERE file_id = ?1")
            .map_err(|e| e.to_string())?;
        let names = stmt
            .query_map([id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for name in names {
            changes.names.insert(name.map_err(|e| e.to_string())?);
        }
    }
    conn.execute("DELETE FROM files WHERE id = ?1", [id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Files for a dirty-only sync. `None` means a full walk is needed to apply
/// ignore rules or to choose a new sample.
fn collect_dirty(
    workspace: &Path,
    dirty: &HashSet<String>,
    stored: &HashMap<String, Stored>,
    capped: bool,
) -> Result<Option<DirtyFiles>, String> {
    let mut candidates = Vec::new();
    let mut removed = Vec::new();
    let mut paths: Vec<&String> = dirty.iter().collect();
    paths.sort();
    for rel in paths {
        let abs = workspace.join(rel);
        let name = abs.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == ".gitignore" || name == ".ignore" {
            return Ok(None);
        }
        let metadata = match std::fs::symlink_metadata(&abs) {
            Ok(m) => Some(m),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let eligible = metadata
            .as_ref()
            .is_some_and(|m| m.is_file() && m.len() <= MAX_FILE_BYTES);
        if stored.contains_key(rel) {
            match (eligible, Lang::from_path(&abs)) {
                (true, Some(lang)) => candidates.push((rel.clone(), abs, lang)),
                _ => {
                    if capped {
                        return Ok(None);
                    }
                    removed.push(rel.clone());
                }
            }
        } else if eligible && Lang::from_path(&abs).is_some() {
            return Ok(None);
        }
    }
    Ok(Some((candidates, removed)))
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
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO files(path, lang, mtime_ns, size, hash) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![rel, lang, mtime_ns, size, hash],
    )
    .map_err(|e| e.to_string())?;
    let file_id = conn.last_insert_rowid();
    let path_toks = schema::path_tokens(rel);
    let mut ids = Vec::with_capacity(parsed.symbols.len());
    for sym in &parsed.symbols {
        conn.execute(
            "INSERT INTO symbols(file_id, name, qualified, kind, signature, start_line, end_line, parent_id, exported, path_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9)",
            params![
                file_id,
                sym.name,
                sym.qualified,
                sym.kind,
                sym.signature,
                sym.start_line as i64,
                sym.end_line as i64,
                i64::from(sym.exported),
                path_toks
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
    Ok(file_id)
}

fn count_files(conn: &Connection) -> Result<usize, String> {
    conn.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))
        .map(|n| n as usize)
        .map_err(|e| e.to_string())
}

fn collect_source_files(root: &Path, limit: usize, focus: &[String]) -> (Vec<Candidate>, usize) {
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
        out.push((relative(root, path), path.to_path_buf(), lang));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    let total = out.len();
    sampling::sample(root, &mut out, limit, focus);
    (out, total)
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
