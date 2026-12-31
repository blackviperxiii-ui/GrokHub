//! Pass-scoped state for one `sync_with_peer` run: single item refresh,
//! single AMR backup, deferred FTS flush, and catch-up tagging.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

thread_local! {
    static PASS_DEPTH: Cell<u32> = const { Cell::new(0) };
    static AMR_BACKUP_DONE: Cell<bool> = const { Cell::new(false) };
    static FTS_DIRTY: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
    static FTS_FULL: Cell<bool> = const { Cell::new(false) };
    static CATCHUP: Cell<bool> = const { Cell::new(false) };
    static REFRESH_DONE: Cell<bool> = const { Cell::new(false) };
    static CONFIG_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

static AMR_BACKUP_COUNT: AtomicU64 = AtomicU64::new(0);
static FTS_UPDATE_COUNT: AtomicU64 = AtomicU64::new(0);

/// Test counters.
pub fn reset_pass_counters() {
    AMR_BACKUP_COUNT.store(0, Ordering::Relaxed);
    FTS_UPDATE_COUNT.store(0, Ordering::Relaxed);
}

pub fn amr_backup_count() -> u64 {
    AMR_BACKUP_COUNT.load(Ordering::Relaxed)
}

pub fn fts_update_count() -> u64 {
    FTS_UPDATE_COUNT.load(Ordering::Relaxed)
}

pub fn note_amr_backup() {
    AMR_BACKUP_COUNT.fetch_add(1, Ordering::Relaxed);
}

pub fn note_fts_update() {
    FTS_UPDATE_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Guard that begins a sync pass and flushes deferred FTS work on drop
/// (including partial failure / early return).
pub struct SyncPassGuard {
    config_dir: PathBuf,
}

impl SyncPassGuard {
    pub fn begin(config_dir: &Path, catchup: bool) -> Self {
        PASS_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
        if PASS_DEPTH.with(|d| d.get()) == 1 {
            AMR_BACKUP_DONE.with(|c| c.set(false));
            FTS_DIRTY.with(|c| c.borrow_mut().clear());
            FTS_FULL.with(|c| c.set(false));
            CATCHUP.with(|c| c.set(catchup));
            REFRESH_DONE.with(|c| c.set(false));
            CONFIG_DIR.with(|c| *c.borrow_mut() = Some(config_dir.to_path_buf()));
            // Finish any dirty FTS work left by a previous crash.
            let pending = load_pending_fts(config_dir);
            if !pending.is_empty() {
                let _ = crate::mesh_chat::rebuild_session_search_index(config_dir);
                note_fts_update();
                clear_pending_fts(config_dir);
            }
        }
        Self {
            config_dir: config_dir.to_path_buf(),
        }
    }

    pub fn mark_refresh_done(&self) {
        REFRESH_DONE.with(|c| c.set(true));
    }
}

impl Drop for SyncPassGuard {
    fn drop(&mut self) {
        let depth = PASS_DEPTH.with(|d| {
            let next = d.get().saturating_sub(1);
            d.set(next);
            next
        });
        if depth == 0 {
            flush_fts(&self.config_dir);
            CATCHUP.with(|c| c.set(false));
            REFRESH_DONE.with(|c| c.set(false));
            CONFIG_DIR.with(|c| *c.borrow_mut() = None);
        }
    }
}

pub fn in_pass() -> bool {
    PASS_DEPTH.with(|d| d.get() > 0)
}

/// True when `config_dir` is the device that owns the active sync pass.
pub fn in_pass_for(config_dir: &Path) -> bool {
    if !in_pass() {
        return false;
    }
    CONFIG_DIR.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|p| p.as_path() == config_dir)
    })
}

pub fn catchup_active() -> bool {
    CATCHUP.with(|c| c.get())
}

pub fn refresh_already_done() -> bool {
    REFRESH_DONE.with(|c| c.get())
}

/// Returns true when this pass should create an AMR backup (at most once).
pub fn take_amr_backup_slot() -> bool {
    if !in_pass() {
        return true; // outside a pass: backup every merge (legacy)
    }
    AMR_BACKUP_DONE.with(|c| {
        if c.get() {
            false
        } else {
            c.set(true);
            true
        }
    })
}

pub fn mark_fts_dirty_session(session_id: &str) {
    if session_id.is_empty() {
        return;
    }
    FTS_DIRTY.with(|c| {
        c.borrow_mut().insert(session_id.to_string());
    });
    if let Some(dir) = CONFIG_DIR.with(|c| c.borrow().clone()) {
        persist_pending_fts(&dir);
    }
}

pub fn mark_fts_full_rebuild() {
    FTS_FULL.with(|c| c.set(true));
    if let Some(dir) = CONFIG_DIR.with(|c| c.borrow().clone()) {
        persist_pending_fts(&dir);
    }
}

fn pending_fts_path(config_dir: &Path) -> PathBuf {
    config_dir.join("mesh-fts-pending.json")
}

fn load_pending_fts(config_dir: &Path) -> Vec<String> {
    match fs_read(config_dir) {
        Some(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        None => Vec::new(),
    }
}

fn fs_read(config_dir: &Path) -> Option<String> {
    std::fs::read_to_string(pending_fts_path(config_dir)).ok()
}

fn persist_pending_fts(config_dir: &Path) {
    let mut ids: BTreeSet<String> = load_pending_fts(config_dir).into_iter().collect();
    FTS_DIRTY.with(|c| ids.extend(c.borrow().iter().cloned()));
    if FTS_FULL.with(|c| c.get()) {
        ids.insert("*".into());
    }
    let body = serde_json::to_vec_pretty(&ids.into_iter().collect::<Vec<_>>()).unwrap_or_default();
    let _ = crate::work_file::write_private_atomic(&pending_fts_path(config_dir), &body);
}

fn clear_pending_fts(config_dir: &Path) {
    let _ = std::fs::remove_file(pending_fts_path(config_dir));
}

fn flush_fts(config_dir: &Path) {
    let full = FTS_FULL.with(|c| c.get());
    let dirty = FTS_DIRTY.with(|c| c.borrow().clone());
    if !full && dirty.is_empty() {
        clear_pending_fts(config_dir);
        return;
    }
    // Stamp-based rebuild already skips unchanged sessions.
    if crate::mesh_chat::rebuild_session_search_index(config_dir).is_ok() {
        note_fts_update();
        clear_pending_fts(config_dir);
        FTS_DIRTY.with(|c| c.borrow_mut().clear());
        FTS_FULL.with(|c| c.set(false));
    }
}

/// Force flush (for tests / crash recovery callers).
pub fn flush_deferred_fts(config_dir: &Path) {
    flush_fts(config_dir);
}
