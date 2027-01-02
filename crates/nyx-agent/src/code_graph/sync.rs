//! Incremental content-hash sync of the workspace into the SQLite cache.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use super::extract::{self, Lang};
use super::resolve;
use super::sampling;
use super::schema;
use super::search;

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

pub const DEFAULT_LIMIT: usize = MAX_FILES;

#[cfg(test)]
pub fn sync_workspace(
    workspace: &Path,
    config_dir: &Path,
) -> Result<(Connection, SyncStats), String> {
    sync_focused(workspace, config_dir, &[], MAX_FILES)
}

#[cfg(test)]
pub fn sync_focused(
    workspace: &Path,
    config_dir: &Path,
    focus: &[String],
    limit: usize,
) -> Result<(Connection, SyncStats), String> {
    match sync_with(workspace, config_dir, focus, limit, &Control::default())? {
        (conn, Some(stats)) => Ok((conn, stats)),
        (_, None) => Err("indexing was cancelled".into()),
    }
}

/// What a sync shares with whoever waits on it.
#[derive(Default)]
pub struct Control {
    pub cancel: AtomicBool,
    pub state: Mutex<Progress>,
    pub moved: Condvar,
    /// Tests hold the sync once this many more batches are committed.
    #[cfg(test)]
    pub hold_after: Mutex<Option<usize>>,
}

/// How far a sync has come, and what waiting queries ask of it.
#[derive(Default)]
pub struct Progress {
    /// The cache is open and may be read.
    pub opened: bool,
    /// Every source file the sync covers; `None` until the walk is done.
    pub files: Option<Arc<Vec<Candidate>>>,
    /// Files still to be read.
    pub pending: HashSet<String>,
    /// Files a query wants read next.
    pub wanted: Vec<String>,
    /// Names whose edges a query wants resolved before the rest.
    pub around: Vec<String>,
    pub resolved: HashSet<String>,
    pub stats: SyncStats,
    #[cfg(test)]
    pub held: bool,
    /// `Some` once the thread is done.
    pub done: Option<Result<Option<SyncStats>, String>>,
}

impl Control {
    pub fn lock(&self) -> MutexGuard<'_, Progress> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn update(&self, f: impl FnOnce(&mut Progress)) {
        f(&mut self.lock());
        self.moved.notify_all();
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.update(|_| {});
    }
}

/// Sync, committing as it goes. No stats when `control` cancelled it; the
/// batches committed before that stay.
pub fn sync_with(
    workspace: &Path,
    config_dir: &Path,
    focus: &[String],
    limit: usize,
    control: &Control,
) -> Result<(Connection, Option<SyncStats>), String> {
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
    let result = sync_inner(workspace, config_dir, focus, limit, &dirty, control);
    if matches!(result, Ok((_, Some(_)))) && !snapshot.is_empty() {
        let mut state = DIRTY.lock().unwrap_or_else(|e| e.into_inner());
        for (p, generation) in snapshot {
            if state.files.get(&p) == Some(&generation) {
                state.files.remove(&p);
            }
        }
    }
    result
}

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

pub type Candidate = (String, PathBuf, Lang);
type DirtyFiles = (Vec<Candidate>, Vec<String>);

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn sync_inner(
    workspace: &Path,
    config_dir: &Path,
    focus: &[String],
    limit: usize,
    dirty: &HashSet<String>,
    control: &Control,
) -> Result<(Connection, Option<SyncStats>), String> {
    let db = super::db_path(workspace, config_dir);
    let mut conn = schema::open(&db)?;
    if schema::needs_migration(&conn) {
        let tx = conn.unchecked_transaction().map_err(err)?;
        match schema::migrate_if_needed(&tx) {
            Ok(()) => tx.commit().map_err(err)?,
            Err(_) => {
                drop(tx);
                drop(conn);
                schema::wipe(&db);
                conn = schema::open(&db)?;
            }
        }
    }
    control.update(|p| p.opened = true);
    let stats = sync_files(&conn, workspace, focus, limit, dirty, control)?;
    Ok((conn, stats))
}

/// A file that differs from what the cache holds.
struct Fresh {
    rel: String,
    lang: Lang,
    mtime: i64,
    size: i64,
    hash: String,
    parsed: Option<extract::ExtractedFile>,
    words: Vec<search::Words>,
}

enum Read {
    Same,
    Touched { id: i64, mtime: i64, size: i64 },
    Gone,
    Fresh(Box<Fresh>),
}

fn read_candidate(
    (rel, abs, lang): &Candidate,
    stored: Option<&Stored>,
    recheck: bool,
) -> Result<Read, String> {
    let gone = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Ok(Read::Gone)
        } else {
            Err(e.to_string())
        }
    };
    let metadata = match std::fs::metadata(abs) {
        Ok(m) => m,
        Err(e) => return gone(e),
    };
    let size = metadata.len() as i64;
    let mtime = mtime_ns(&metadata);
    let same_stamp = stored.is_some_and(|row| row.mtime_ns == mtime && row.size == size);
    if same_stamp && !recheck {
        return Ok(Read::Same);
    }
    let bytes = match std::fs::read(abs) {
        Ok(b) => b,
        Err(e) => return gone(e),
    };
    let hash = hex_sha256(&bytes);
    if let Some(row) = stored
        && row.hash == hash
    {
        return Ok(if same_stamp {
            Read::Same
        } else {
            Read::Touched {
                id: row.id,
                mtime,
                size,
            }
        });
    }
    let parsed = parse_bytes(&bytes, *lang);
    let words = match (&parsed, std::str::from_utf8(&bytes)) {
        (Some(parsed), Ok(src)) => {
            let spans: Vec<search::Span> = parsed
                .symbols
                .iter()
                .map(|s| search::Span {
                    name: &s.name,
                    qualified: &s.qualified,
                    kind: &s.kind,
                    start_line: s.start_line,
                    end_line: s.end_line,
                })
                .collect();
            search::words_for(src, *lang, &spans)
        }
        _ => Vec::new(),
    };
    Ok(Read::Fresh(Box::new(Fresh {
        rel: rel.clone(),
        lang: *lang,
        mtime,
        size,
        hash,
        parsed,
        words,
    })))
}

fn parse_bytes(bytes: &[u8], lang: Lang) -> Option<extract::ExtractedFile> {
    if bytes.contains(&0) {
        return None;
    }
    extract::parse_file(std::str::from_utf8(bytes).ok()?, lang)
}

/// Threads that read and parse files: one core stays free for the app.
pub fn workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .saturating_sub(1)
        .clamp(1, 6)
}

/// `f` over `items` on several threads, results in the same order.
pub fn in_parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = workers().min(items.len());
    if threads <= 1 {
        return items.iter().map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let mut out: Vec<(usize, R)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else {
                            return mine;
                        };
                        mine.push((i, f(item)));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, r)| r).collect()
}

/// Set while committed batches wait for their edges to be resolved.
const PENDING: &str = "resolve_pending";
/// Files one committed batch holds.
const BATCH: usize = 24;

fn sync_files(
    conn: &Connection,
    workspace: &Path,
    focus: &[String],
    limit: usize,
    dirty: &HashSet<String>,
    control: &Control,
) -> Result<Option<SyncStats>, String> {
    if !backfill_search(conn, workspace, control)? {
        return Ok(None);
    }
    let stored = load_stored(conn)?;
    let now = now_ms();
    let last_hash = meta(conn, "last_full_hash_ms")?.and_then(|v| v.parse::<i64>().ok());
    let expired = match last_hash {
        Some(last) => now < last || now - last >= HASH_TTL_MS,
        None => true,
    };
    let resolver_current = meta(conn, "resolver_version")?.as_deref() == Some(RESOLVER_VERSION)
        && meta(conn, PENDING)?.is_none();
    let previous_total = meta(conn, "capped_total")?
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let previous_capped = previous_total > 0;
    let focus_key = serde_json::to_string(focus).map_err(|e| e.to_string())?;
    let focus_changed =
        previous_capped && meta(conn, "sample_focus")?.as_deref() != Some(focus_key.as_str());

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
        files: stored.len(),
        ..SyncStats::default()
    };
    let candidates = Arc::new(candidates);
    control.update(|p| {
        p.files = Some(candidates.clone());
        p.pending = candidates.iter().map(|c| c.0.clone()).collect();
        p.stats = stats.clone();
    });
    let mut changes = resolve::Changes::default();

    let queue = Queue::new(&candidates);
    let read = |i: usize| {
        let c = &candidates[i];
        (
            i,
            read_candidate(c, stored.get(&c.0), expired || dirty.contains(&c.0)),
        )
    };
    let batch_size = BATCH;
    let mut split = false;

    // One transaction holds a small sync whole, so it lands at once.
    let mut tx = conn.unchecked_transaction().map_err(err)?;
    set_meta(&tx, "root", workspace.to_string_lossy().as_ref())?;

    // Files are read and parsed ahead while this thread writes.
    let finished = std::thread::scope(|scope| -> Result<Option<rusqlite::Transaction>, String> {
        let (send, receive) = std::sync::mpsc::sync_channel(batch_size);
        let receive = receive;
        let ahead = if candidates.len() > 1 { workers() } else { 0 };
        for _ in 0..ahead {
            let send = send.clone();
            let (queue, read) = (&queue, &read);
            scope.spawn(move || {
                while !control.cancelled()
                    && let Some(i) = queue.next(control)
                {
                    if send.send(read(i)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(send);
        let mut left = candidates.len();
        while left > 0 {
            if control.cancelled() {
                return Ok(None);
            }
            let mut batch: Vec<usize> = Vec::with_capacity(batch_size);
            let mut wrote = false;
            let size = batch_size.min(left);
            left -= size;
            for _ in 0..size {
                let (i, read) = if ahead == 0 {
                    match queue.next(control) {
                        Some(i) => read(i),
                        None => return Ok(None),
                    }
                } else {
                    match receive.recv() {
                        Ok(done) => done,
                        Err(_) if control.cancelled() => return Ok(None),
                        Err(e) => return Err(err(e)),
                    }
                };
                batch.push(i);
                match read? {
                    Read::Same | Read::Gone => {}
                    Read::Touched { id, mtime, size } => {
                        tx.prepare_cached(
                            "UPDATE files SET mtime_ns = ?1, size = ?2 WHERE id = ?3",
                        )
                        .and_then(|mut s| s.execute(params![mtime, size, id]))
                        .map_err(err)?;
                    }
                    Read::Fresh(fresh) => {
                        let Some(parsed) = fresh.parsed else {
                            stats.skipped += 1;
                            continue;
                        };
                        if let Some(row) = stored.get(&fresh.rel) {
                            delete_file(&tx, row.id, &mut changes)?;
                            stats.changed += 1;
                        } else {
                            changes.added_or_removed.push(fresh.rel.clone());
                            stats.indexed += 1;
                            stats.files += 1;
                        }
                        let file_id = insert_file(
                            &tx,
                            &fresh.rel,
                            fresh.lang.as_str(),
                            fresh.mtime,
                            fresh.size,
                            &fresh.hash,
                            &parsed,
                            &fresh.words,
                        )?;
                        changes.files.insert(file_id);
                        changes
                            .names
                            .extend(parsed.symbols.into_iter().map(|s| s.name));
                        wrote = true;
                    }
                }
            }
            if (wrote || split) && (left > 0 || split) {
                if wrote && !split {
                    set_meta(&tx, PENDING, "1")?;
                }
                tx.commit().map_err(err)?;
                split = true;
                control.update(|p| {
                    for &i in &batch {
                        p.pending.remove(&candidates[i].0);
                    }
                    p.stats = stats.clone();
                });
                resolve_asked(conn, control)?;
                #[cfg(test)]
                hold(conn, control)?;
                tx = conn.unchecked_transaction().map_err(err)?;
            } else {
                let mut p = control.lock();
                for &i in &batch {
                    p.pending.remove(&candidates[i].0);
                }
            }
        }
        Ok((!control.cancelled()).then_some(tx))
    })?;
    let Some(mut tx) = finished else {
        return Ok(None);
    };

    for rel in &removed {
        if let Some(row) = stored.get(rel) {
            delete_file(&tx, row.id, &mut changes)?;
            changes.added_or_removed.push(rel.clone());
            stats.removed += 1;
        }
    }

    if split || !resolver_current || (stored.is_empty() && stats.indexed > 0) {
        if split || stats.indexed + stats.changed + stats.removed > 0 {
            set_meta(&tx, PENDING, "1")?;
        }
        tx.commit().map_err(err)?;
        control.update(|p| {
            p.pending.clear();
            p.stats = stats.clone();
        });
        let stop = || {
            let _ = resolve_asked(conn, control);
            control.cancelled()
        };
        if !resolve::resolve_all_until(conn, &stop)? {
            return Ok(None);
        }
        tx = conn.unchecked_transaction().map_err(err)?;
        tx.execute("DELETE FROM meta WHERE key = ?1", [PENDING])
            .map_err(err)?;
        set_meta(&tx, "resolver_version", RESOLVER_VERSION)?;
    } else if stats.indexed + stats.changed + stats.removed > 0 {
        resolve::resolve_changed(&tx, &changes)?;
    }

    stats.files = count_files(&tx)?;
    if !partial {
        // Only a sync that actually rehashed every file restarts the TTL.
        if expired {
            set_meta(&tx, "last_full_hash_ms", &now.to_string())?;
        }
        set_meta(
            &tx,
            "capped_total",
            &if capped { total_files } else { 0 }.to_string(),
        )?;
        set_meta(&tx, "sample_focus", &focus_key)?;
    }
    set_meta(&tx, "last_sync_ms", &now.to_string())?;
    tx.commit().map_err(err)?;
    Ok(Some(stats))
}

/// Fill the concept search columns of files an older cache holds, in
/// committed batches. `false` when cancelled.
fn backfill_search(conn: &Connection, root: &Path, control: &Control) -> Result<bool, String> {
    let files: Vec<(i64, String)> = conn
        .prepare("SELECT f.id, f.path FROM search_backfill b JOIN files f ON f.id = b.file_id")
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()
        })
        .map_err(err)?;
    type Row = (i64, String, String, String, i64, i64);
    for chunk in files.chunks(BATCH * 2) {
        if control.cancelled() {
            return Ok(false);
        }
        let mut work: Vec<(&str, Vec<Row>)> = Vec::new();
        for (id, rel) in chunk {
            let rows = conn
                .prepare_cached(
                    "SELECT id, name, qualified, kind, start_line, end_line FROM symbols WHERE file_id = ?1",
                )
                .and_then(|mut s| {
                    s.query_map([id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
                    })?
                    .collect::<Result<Vec<Row>, _>>()
                })
                .map_err(err)?;
            work.push((rel, rows));
        }
        let filled = in_parallel(&work, |(rel, rows)| {
            let path = root.join(rel);
            let lang = Lang::from_path(&path)?;
            let src = std::fs::read_to_string(&path).ok()?;
            let spans: Vec<search::Span> = rows
                .iter()
                .map(|r| search::Span {
                    name: &r.1,
                    qualified: &r.2,
                    kind: &r.3,
                    start_line: r.4 as usize,
                    end_line: r.5 as usize,
                })
                .collect();
            Some((search::words_for(&src, lang, &spans), search::place(rel)))
        });
        let tx = conn.unchecked_transaction().map_err(err)?;
        for (((_, rows), filled), (id, _)) in work.iter().zip(filled).zip(chunk) {
            if let Some((words, place)) = filled {
                for (row, w) in rows.iter().zip(words) {
                    tx.prepare_cached(
                        "UPDATE symbols SET terms = ?1, doc = ?2, body = ?3, place = ?4 WHERE id = ?5",
                    )
                    .and_then(|mut s| s.execute(params![w.terms, w.doc, w.body, place, row.0]))
                    .map_err(err)?;
                }
            }
            tx.execute("DELETE FROM search_backfill WHERE file_id = ?1", [id])
                .map_err(err)?;
        }
        tx.commit().map_err(err)?;
    }
    Ok(true)
}

/// The files a sync still has to read, those a query wants first.
struct Queue<'a> {
    index: HashMap<&'a str, usize>,
    state: Mutex<QueueState>,
}

struct QueueState {
    taken: Vec<bool>,
    cursor: usize,
    wanted: std::collections::VecDeque<usize>,
}

impl<'a> Queue<'a> {
    fn new(files: &'a [Candidate]) -> Self {
        Self {
            index: files
                .iter()
                .enumerate()
                .map(|(i, c)| (c.0.as_str(), i))
                .collect(),
            state: Mutex::new(QueueState {
                taken: vec![false; files.len()],
                cursor: 0,
                wanted: Default::default(),
            }),
        }
    }

    fn next(&self, control: &Control) -> Option<usize> {
        let asked = std::mem::take(&mut control.lock().wanted);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let q = &mut *guard;
        q.wanted
            .extend(asked.iter().filter_map(|rel| self.index.get(rel.as_str())));
        while let Some(i) = q.wanted.pop_front() {
            if !std::mem::replace(&mut q.taken[i], true) {
                return Some(i);
            }
        }
        while q.cursor < q.taken.len() {
            let i = q.cursor;
            q.cursor += 1;
            if !std::mem::replace(&mut q.taken[i], true) {
                return Some(i);
            }
        }
        None
    }
}

/// Wait here while a test holds the sync.
#[cfg(test)]
fn hold(conn: &Connection, control: &Control) -> Result<(), String> {
    {
        let mut hold = control.hold_after.lock().unwrap();
        let Some(left) = hold.as_mut() else {
            return Ok(());
        };
        *left = left.saturating_sub(1);
        if *left > 0 {
            return Ok(());
        }
    }
    control.update(|p| p.held = true);
    while !control.cancelled() && control.hold_after.lock().unwrap().is_some() {
        resolve_asked(conn, control)?;
        let p = control.lock();
        let _ = control
            .moved
            .wait_timeout(p, std::time::Duration::from_millis(5))
            .unwrap();
    }
    control.update(|p| p.held = false);
    Ok(())
}

/// Resolve the edges waiting queries asked for.
fn resolve_asked(conn: &Connection, control: &Control) -> Result<(), String> {
    let asked = std::mem::take(&mut control.lock().around);
    if asked.is_empty() {
        return Ok(());
    }
    for name in &asked {
        resolve::resolve_around(conn, name)?;
    }
    control.update(|p| p.resolved.extend(asked));
    Ok(())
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
    words: &[search::Words],
) -> Result<i64, String> {
    conn.prepare_cached(
        "INSERT INTO files(path, lang, mtime_ns, size, hash) VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .and_then(|mut s| s.execute(params![rel, lang, mtime_ns, size, hash]))
    .map_err(err)?;
    let file_id = conn.last_insert_rowid();
    let path_toks = schema::path_tokens(rel);
    let place = search::place(rel);
    let mut ids: Vec<i64> = Vec::with_capacity(parsed.symbols.len());
    let mut symbol = conn
        .prepare_cached(
            "INSERT INTO symbols(file_id, name, qualified, kind, signature, start_line, end_line, parent_id, exported, path_tokens, terms, doc, body, place)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )
        .map_err(err)?;
    for (sym, w) in parsed.symbols.iter().zip(words) {
        symbol
            .execute(params![
                file_id,
                sym.name,
                sym.qualified,
                sym.kind,
                sym.signature,
                sym.start_line as i64,
                sym.end_line as i64,
                sym.parent.and_then(|p| ids.get(p).copied()),
                i64::from(sym.exported),
                path_toks,
                w.terms,
                w.doc,
                w.body,
                place
            ])
            .map_err(err)?;
        ids.push(conn.last_insert_rowid());
    }
    for (i, sym) in parsed.symbols.iter().enumerate() {
        if let Some(p) = sym.parent
            && p >= i
        {
            conn.execute(
                "UPDATE symbols SET parent_id = ?1 WHERE id = ?2",
                params![ids[p], ids[i]],
            )
            .map_err(err)?;
        }
    }
    let mut insert = conn
        .prepare_cached(
            "INSERT INTO edges(src_file, src_symbol, dst_symbol, dst_name, kind, line, import_path, import_orig)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .map_err(err)?;
    let local = resolve::Local::new(parsed);
    for edge in parsed.edges.iter().filter(|e| local.keeps(e)) {
        insert
            .execute(params![
                file_id,
                edge.src_symbol.map(|i| ids[i]),
                local.target(edge).map(|i| ids[i]),
                edge.dst_name,
                edge.kind,
                edge.line as i64,
                edge.import_path,
                edge.import_orig
            ])
            .map_err(err)?;
    }
    Ok(file_id)
}

/// Fill an empty cache with `files`, for an answer that can't wait.
pub fn fill_scratch(conn: &Connection, files: &[&Candidate]) -> Result<(), String> {
    let read = in_parallel(files, |c| read_candidate(c, None, true));
    let tx = conn.unchecked_transaction().map_err(err)?;
    for read in read {
        if let Ok(Read::Fresh(fresh)) = read
            && let Some(parsed) = fresh.parsed
        {
            insert_file(
                &tx,
                &fresh.rel,
                fresh.lang.as_str(),
                fresh.mtime,
                fresh.size,
                &fresh.hash,
                &parsed,
                &fresh.words,
            )?;
        }
    }
    resolve::resolve_all_until(&tx, &|| false)?;
    tx.commit().map_err(err)
}

fn count_files(conn: &Connection) -> Result<usize, String> {
    conn.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))
        .map(|n| n as usize)
        .map_err(|e| e.to_string())
}

pub fn collect_source_files(
    root: &Path,
    limit: usize,
    focus: &[String],
) -> (Vec<Candidate>, usize) {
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
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in digest.iter() {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 15)] as char);
    }
    out
}
