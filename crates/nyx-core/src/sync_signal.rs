//! What device sync needs to hear about: this computer's own writes (they
//! wake a sync) and what a peer's data changed here (it refreshes the
//! window). Applying a peer's data never counts as a local write, so two
//! computers can't wake each other forever.

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::RwLock;

use crate::mesh_sync::ApplyReport;

/// Which kinds of data a peer's changes touched. Categories only, never content.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Applied {
    pub prefs: bool,
    pub memory: bool,
    pub chats: bool,
    pub skills: bool,
}

impl Applied {
    pub fn of(report: &ApplyReport) -> Self {
        let memory = &report.memory;
        Self {
            prefs: report.prefs_applied > 0,
            memory: memory.added + memory.updated + memory.tombstoned > 0,
            chats: report.chats_applied
                + report.chats_deleted
                + report.attachments_applied
                + report.attachments_deleted
                > 0,
            skills: report.skills_applied + report.skills_archived > 0
                || !report.quarantined_skills.is_empty(),
        }
    }

    pub fn any(self) -> bool {
        self.prefs || self.memory || self.chats || self.skills
    }

    pub fn merge(&mut self, other: Self) {
        self.prefs |= other.prefs;
        self.memory |= other.memory;
        self.chats |= other.chats;
        self.skills |= other.skills;
    }
}

type RemoteObserver = fn(Applied, bool);

static LOCAL: RwLock<Option<fn()>> = RwLock::new(None);
static REMOTE: RwLock<Option<RemoteObserver>> = RwLock::new(None);

thread_local! {
    static APPLYING: Cell<u32> = const { Cell::new(0) };
}

/// Called after each local write. The observer must not block.
pub fn set_local_write_observer(observer: fn()) {
    *LOCAL.write().unwrap_or_else(|e| e.into_inner()) = Some(observer);
}

/// Called with what a peer's changes touched, and whether they are part of a
/// catch-up. The observer must not block.
pub fn set_remote_apply_observer(observer: RemoteObserver) {
    *REMOTE.write().unwrap_or_else(|e| e.into_inner()) = Some(observer);
}

/// This computer wrote memory, a chat, a skill or a synced preference.
pub fn local_write() {
    if APPLYING.with(Cell::get) > 0 {
        return;
    }
    if let Some(observer) = *LOCAL.read().unwrap_or_else(|e| e.into_inner()) {
        observer();
    }
}

/// A peer's data changed this computer.
pub fn remote_applied(kinds: Applied, catchup: bool) {
    if !kinds.any() {
        return;
    }
    if let Some(observer) = *REMOTE.read().unwrap_or_else(|e| e.into_inner()) {
        observer(kinds, catchup);
    }
}

/// While held, writes on this thread are a peer's data, not local ones.
pub struct RemoteApply(PhantomData<*const ()>);

pub fn remote_apply() -> RemoteApply {
    APPLYING.with(|depth| depth.set(depth.get() + 1));
    RemoteApply(PhantomData)
}

impl Drop for RemoteApply {
    fn drop(&mut self) {
        APPLYING.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static WRITES: AtomicUsize = AtomicUsize::new(0);

    fn count() {
        WRITES.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn sync_remote_apply_is_not_a_local_write() {
        set_local_write_observer(count);
        let config = crate::test_support::shell::tmp_dir("sync-signal");
        let pref = |value: &str| {
            crate::app_json::patch(&config, &[("theme", serde_json::json!(value))]).unwrap();
        };

        let before = WRITES.load(Ordering::SeqCst);
        pref("dark");
        assert_eq!(WRITES.load(Ordering::SeqCst), before + 1);
        // The same value again, or a key that never syncs, wakes nothing.
        pref("dark");
        crate::app_json::patch(&config, &[("preferred_model", serde_json::json!("m"))]).unwrap();
        assert_eq!(WRITES.load(Ordering::SeqCst), before + 1);
        {
            let _remote = remote_apply();
            pref("light");
        }
        assert_eq!(WRITES.load(Ordering::SeqCst), before + 1);
        pref("dark");
        assert_eq!(WRITES.load(Ordering::SeqCst), before + 2);
    }

    #[test]
    fn sync_local_write_suppressed_while_remote_apply_holds() {
        set_local_write_observer(count);
        let before = WRITES.load(Ordering::SeqCst);
        {
            let _remote = remote_apply();
            local_write();
            local_write();
        }
        assert_eq!(WRITES.load(Ordering::SeqCst), before);
        local_write();
        assert_eq!(WRITES.load(Ordering::SeqCst), before + 1);
    }

    #[test]
    fn sync_applied_kinds_name_categories_from_a_report() {
        let mut report = ApplyReport::default();
        assert_eq!(Applied::of(&report), Applied::default());
        report.prefs_applied = 1;
        report.memory.tombstoned = 1;
        report.attachments_applied = 2;
        assert_eq!(
            Applied::of(&report),
            Applied {
                prefs: true,
                memory: true,
                chats: true,
                skills: false
            }
        );
    }
}
