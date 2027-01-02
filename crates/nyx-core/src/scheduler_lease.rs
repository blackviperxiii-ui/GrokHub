//! Who fires scheduled automations right now (cross-platform Phase 3b).
//!
//! The egui cabin and the Tauri shell read the same `automations.json`. While
//! the cabin is open it writes a beat to `scheduler-lease.json` every
//! [`LEASE_BEAT_MS`], and the shell fires nothing while that beat is fresh.
//! Once the cabin is closed the beat goes stale and the shell takes over,
//! beating as `shell` so a second shell process defers to the first.
//!
//! With the window closed, `grokhub-shell --automations` keeps the jobs
//! firing and beats as `headless`. An open shell takes the lease from it at
//! once, and the headless run waits until the shell's beat goes stale.
//!
//! A run can outlast [`LEASE_FRESH_MS`], so [`keep_fresh`] renews the lease
//! while it goes. The shell may also take over while the headless run is
//! mid-job, so each run holds a [`RunLock`] on its job: an OS file lock the
//! OS drops when the process dies, with an owner record beside it.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const LEASE_FILE: &str = "scheduler-lease.json";
/// How often the owner rewrites its beat.
pub const LEASE_BEAT_MS: u64 = 30_000;
/// A beat younger than this holds the lease. Three missed beats free it.
pub const LEASE_FRESH_MS: u64 = 90_000;
/// The file holds three small fields; anything bigger is not a lease.
const LEASE_CAP: u64 = 4 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeaseOwner {
    Cabin,
    Shell,
    /// `grokhub-shell --automations`, with no window.
    Headless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerLease {
    pub owner: LeaseOwner,
    pub pid: u32,
    pub beat_ms: u64,
}

pub fn lease_path(config_dir: &Path) -> PathBuf {
    config_dir.join(LEASE_FILE)
}

/// Fresh while the beat is under [`LEASE_FRESH_MS`] old. A beat stamped far
/// in the future (a clock that jumped back) is stale, so it cannot hold the
/// lease forever.
pub fn lease_fresh(lease: &SchedulerLease, now_ms: u64) -> bool {
    lease.beat_ms <= now_ms.saturating_add(LEASE_FRESH_MS)
        && now_ms.saturating_sub(lease.beat_ms) < LEASE_FRESH_MS
}

/// The shell fires only when no fresh lease belongs to someone else: the
/// cabin while it is open, or another shell process. A headless run's lease
/// doesn't hold it off: the open app takes over.
pub fn shell_may_fire(lease: Option<&SchedulerLease>, pid: u32, now_ms: u64) -> bool {
    match lease {
        Some(l) if lease_fresh(l, now_ms) => match l.owner {
            LeaseOwner::Shell => l.pid == pid,
            LeaseOwner::Headless => true,
            LeaseOwner::Cabin => false,
        },
        _ => true,
    }
}

/// A headless run fires only while no one else holds a fresh lease: not an
/// open app, and not a second headless run.
pub fn headless_may_fire(lease: Option<&SchedulerLease>, pid: u32, now_ms: u64) -> bool {
    match lease {
        Some(l) if lease_fresh(l, now_ms) => l.owner == LeaseOwner::Headless && l.pid == pid,
        _ => true,
    }
}

/// A missing, oversized or broken file is no lease.
pub fn read_lease(config_dir: &Path) -> Option<SchedulerLease> {
    let path = lease_path(config_dir);
    if std::fs::metadata(&path).ok()?.len() > LEASE_CAP {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// One writer of the lease at a time, across processes, until dropped. A
/// folder that can't hold locks still works, just unserialised.
fn lock_lease(config_dir: &Path) -> Option<File> {
    let dir = config_dir.join(RUN_LOCKS_DIR);
    std::fs::create_dir_all(&dir).ok()?;
    // Run locks are named in hex, so this name is never a job's.
    let file = open_lock(&dir.join("lease")).ok()?;
    file.lock().ok().map(|()| file)
}

/// Writes through a temp file named for this process and a rename, so a
/// reader never sees half a lease.
pub fn write_lease(config_dir: &Path, lease: &SchedulerLease) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let _held = lock_lease(config_dir);
    write_held(config_dir, lease)
}

fn write_held(config_dir: &Path, lease: &SchedulerLease) -> Result<(), String> {
    let raw = serde_json::to_string(lease).map_err(|e| e.to_string())?;
    let tmp = config_dir.join(format!("{LEASE_FILE}.{}.tmp", lease.pid));
    std::fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, lease_path(config_dir)).map_err(|e| e.to_string())
}

/// The cabin's beat, called from its pulse. `last` holds when this process
/// last wrote; the write happens at most once per [`LEASE_BEAT_MS`]. True when
/// it wrote.
pub fn beat_cabin_lease(config_dir: &Path, now_ms: u64, last: &AtomicU64) -> bool {
    let prev = last.load(Ordering::Relaxed);
    if prev != 0 && now_ms.saturating_sub(prev) < LEASE_BEAT_MS {
        return false;
    }
    last.store(now_ms, Ordering::Relaxed);
    let lease = SchedulerLease {
        owner: LeaseOwner::Cabin,
        pid: std::process::id(),
        beat_ms: now_ms,
    };
    write_lease(config_dir, &lease).is_ok()
}

/// Keeps a lease fresh from its own thread until dropped, so a run longer
/// than [`LEASE_FRESH_MS`] doesn't look like a dead process.
pub struct Renewal {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Renew the lease this process holds as `owner` every `every`. A lease
/// someone else took is left with them.
pub fn keep_fresh(config_dir: &Path, owner: LeaseOwner, every: Duration) -> Renewal {
    let (stop, stopped) = mpsc::channel::<()>();
    let dir = config_dir.to_path_buf();
    let pid = std::process::id();
    let thread = std::thread::Builder::new()
        .name("scheduler-lease".into())
        .spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(every) {
                // Held from the check to the write, so a takeover in between
                // isn't overwritten.
                let mine = || read_lease(&dir).is_some_and(|l| l.owner == owner && l.pid == pid);
                if !mine() {
                    continue;
                }
                let _held = lock_lease(&dir);
                if mine() {
                    let beat_ms = crate::now_ms();
                    let _ = write_held(
                        &dir,
                        &SchedulerLease {
                            owner,
                            pid,
                            beat_ms,
                        },
                    );
                }
            }
        })
        .ok();
    Renewal {
        stop: Some(stop),
        thread,
    }
}

impl Drop for Renewal {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The folder under the config dir with one lock per job that ran.
pub const RUN_LOCKS_DIR: &str = "run-locks";

/// Who runs a job now, or ran it when its process died.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOwner {
    pub id: String,
    pub pid: u32,
    pub started_ms: u64,
}

/// One job's run, held across processes until dropped. The owner record sits
/// beside the lock file, since Windows refuses reads of a locked file.
#[derive(Debug)]
pub struct RunLock {
    /// `None` when the folder can't hold locks; the run goes ahead.
    _file: Option<File>,
    record: Option<PathBuf>,
}

fn lock_stem(config_dir: &Path, id: &str) -> PathBuf {
    // FNV-1a: the same name in every process and build.
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    config_dir.join(RUN_LOCKS_DIR).join(format!("{hash:016x}"))
}

fn open_lock(stem: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(stem.with_extension("lock"))
}

fn read_owner(record: &Path) -> Option<RunOwner> {
    serde_json::from_slice(&std::fs::read(record).ok()?).ok()
}

impl RunLock {
    /// `None` while any process, this one included, runs `id`.
    pub fn take(config_dir: &Path, id: &str) -> Option<RunLock> {
        let unlocked = RunLock {
            _file: None,
            record: None,
        };
        let stem = lock_stem(config_dir, id);
        let _ = std::fs::create_dir_all(config_dir.join(RUN_LOCKS_DIR));
        let Ok(file) = open_lock(&stem) else {
            return Some(unlocked);
        };
        // [`run_held`] touches the lock for an instant, so a held one is
        // tried again before the run gives way.
        let mut tries = 0;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if tries < 5 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryLockError::WouldBlock) => return None,
                Err(TryLockError::Error(_)) => return Some(unlocked),
            }
        }
        let owner = RunOwner {
            id: id.to_string(),
            pid: std::process::id(),
            started_ms: crate::now_ms(),
        };
        let record = stem.with_extension("json");
        if let Ok(raw) = serde_json::to_vec(&owner) {
            let _ = std::fs::write(&record, raw);
        }
        Some(RunLock {
            _file: Some(file),
            record: Some(record),
        })
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        // Before the lock goes, so the next holder's record stays.
        if let Some(record) = &self.record {
            let _ = std::fs::remove_file(record);
        }
    }
}

/// Some process holds `id`'s [`RunLock`] now.
pub fn run_held(config_dir: &Path, id: &str) -> bool {
    let path = lock_stem(config_dir, id).with_extension("lock");
    let Ok(file) = OpenOptions::new().read(true).write(true).open(path) else {
        return false;
    };
    matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
}

/// Runs whose process died holding them. Each comes with its lock, so one
/// process settles it; dropping the lock clears the record.
pub fn dead_runs(config_dir: &Path) -> Vec<(RunOwner, RunLock)> {
    let Ok(entries) = std::fs::read_dir(config_dir.join(RUN_LOCKS_DIR)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|record| {
            let owner = read_owner(&record)?;
            if run_held(config_dir, &owner.id) {
                return None;
            }
            let file = open_lock(&lock_stem(config_dir, &owner.id)).ok()?;
            file.try_lock().ok()?;
            // It may have ended, or started again, since the first read.
            (read_owner(&record)? == owner).then_some((
                owner,
                RunLock {
                    _file: Some(file),
                    record: Some(record),
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn lease(owner: LeaseOwner, pid: u32, beat_ms: u64) -> SchedulerLease {
        SchedulerLease {
            owner,
            pid,
            beat_ms,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-lease-{name}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_beat_is_fresh_for_ninety_seconds() {
        let cabin = lease(LeaseOwner::Cabin, 7, NOW);
        assert!(lease_fresh(&cabin, NOW));
        assert!(lease_fresh(&cabin, NOW + 89_999));
        assert!(!lease_fresh(&cabin, NOW + 90_000));
        assert!(!lease_fresh(&cabin, NOW + 3_600_000));
        // A clock that moved back a little keeps the beat; a far-future stamp does not.
        assert!(lease_fresh(&cabin, NOW - 60_000));
        assert!(!lease_fresh(&cabin, NOW - 90_001));
    }

    #[test]
    fn the_shell_defers_to_a_fresh_cabin_or_another_shell() {
        let cabin = lease(LeaseOwner::Cabin, 7, NOW);
        assert!(!shell_may_fire(Some(&cabin), 9, NOW + 30_000));
        assert!(shell_may_fire(Some(&cabin), 9, NOW + 90_000));
        let other = lease(LeaseOwner::Shell, 8, NOW);
        assert!(!shell_may_fire(Some(&other), 9, NOW + 30_000));
        let mine = lease(LeaseOwner::Shell, 9, NOW);
        assert!(shell_may_fire(Some(&mine), 9, NOW + 30_000));
        assert!(shell_may_fire(None, 9, NOW));
    }

    #[test]
    fn an_open_app_takes_over_from_a_headless_run_which_waits_for_it() {
        let headless = lease(LeaseOwner::Headless, 5, NOW);
        assert!(shell_may_fire(Some(&headless), 9, NOW + 30_000));
        assert!(headless_may_fire(Some(&headless), 5, NOW + 30_000));
        assert!(!headless_may_fire(Some(&headless), 6, NOW + 30_000));
        let app = lease(LeaseOwner::Shell, 9, NOW);
        assert!(!headless_may_fire(Some(&app), 5, NOW + 30_000));
        assert!(headless_may_fire(Some(&app), 5, NOW + 90_000));
        let cabin = lease(LeaseOwner::Cabin, 7, NOW);
        assert!(!headless_may_fire(Some(&cabin), 5, NOW + 30_000));
        assert!(headless_may_fire(None, 5, NOW));
        assert_eq!(
            serde_json::to_string(&headless).expect("json"),
            r#"{"owner":"headless","pid":5,"beat_ms":1800000000000}"#
        );
    }

    #[test]
    fn the_lease_file_round_trips_and_a_broken_one_is_no_lease() {
        let dir = temp_dir("file");
        assert_eq!(read_lease(&dir), None);
        let shell = lease(LeaseOwner::Shell, 42, NOW);
        write_lease(&dir, &shell).expect("write");
        assert_eq!(
            std::fs::read_to_string(lease_path(&dir)).expect("raw"),
            r#"{"owner":"shell","pid":42,"beat_ms":1800000000000}"#
        );
        assert_eq!(read_lease(&dir), Some(shell));
        assert!(!dir.join("scheduler-lease.json.42.tmp").exists());
        std::fs::write(lease_path(&dir), "{not json").expect("broken");
        assert_eq!(read_lease(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cabin_beats_at_most_every_thirty_seconds() {
        let dir = temp_dir("beat");
        let last = AtomicU64::new(0);
        assert!(beat_cabin_lease(&dir, NOW, &last));
        let first = read_lease(&dir).expect("first");
        assert_eq!(
            (first.owner, first.pid, first.beat_ms),
            (LeaseOwner::Cabin, std::process::id(), NOW)
        );
        assert!(!beat_cabin_lease(&dir, NOW + 29_999, &last));
        assert_eq!(read_lease(&dir).expect("kept").beat_ms, NOW);
        assert!(beat_cabin_lease(&dir, NOW + 30_000, &last));
        assert_eq!(read_lease(&dir).expect("next").beat_ms, NOW + 30_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_renewal_keeps_its_own_lease_fresh_and_leaves_others() {
        let dir = temp_dir("renew");
        let pid = std::process::id();
        let every = Duration::from_millis(10);
        write_lease(&dir, &lease(LeaseOwner::Headless, pid, 1_000)).expect("write");
        let renewal = keep_fresh(&dir, LeaseOwner::Headless, every);
        let renewed = (0..500).any(|_| {
            std::thread::sleep(every);
            read_lease(&dir).is_some_and(|l| l.beat_ms > 1_000)
        });
        assert!(renewed, "the lease was never renewed");
        let theirs = lease(LeaseOwner::Cabin, pid + 1, 5);
        write_lease(&dir, &theirs).expect("write");
        std::thread::sleep(every * 8);
        drop(renewal);
        assert_eq!(read_lease(&dir), Some(theirs));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_takeover_during_a_renewal_keeps_the_lease() {
        let dir = temp_dir("takeover");
        let pid = std::process::id();
        let mine = lease(LeaseOwner::Headless, pid, 1_000);
        write_lease(&dir, &mine).expect("write");
        std::fs::create_dir_all(dir.join(RUN_LOCKS_DIR)).expect("locks");
        let held = open_lock(&dir.join(RUN_LOCKS_DIR).join("lease")).expect("lock file");
        held.lock().expect("lock");

        // Another writer is mid-change: the renewal and a second writer wait.
        let renewal = keep_fresh(&dir, LeaseOwner::Headless, Duration::from_millis(5));
        let other = temp_dir("takeover-other");
        std::fs::create_dir_all(other.join(RUN_LOCKS_DIR)).expect("locks");
        let held_other = open_lock(&other.join(RUN_LOCKS_DIR).join("lease")).expect("lock");
        held_other.lock().expect("lock");
        let theirs = lease(LeaseOwner::Shell, pid + 1, 5);
        let writer = std::thread::spawn({
            let other = other.clone();
            move || write_lease(&other, &theirs)
        });
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(read_lease(&dir), Some(mine));
        assert_eq!(read_lease(&other), None);

        std::fs::write(lease_path(&dir), serde_json::to_vec(&theirs).expect("json"))
            .expect("takeover");
        drop(held);
        drop(held_other);
        writer.join().expect("join").expect("write");
        std::thread::sleep(Duration::from_millis(50));
        drop(renewal);
        assert_eq!(read_lease(&dir), Some(theirs));
        assert_eq!(read_lease(&other), Some(theirs));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn a_run_lock_holds_one_job_until_dropped() {
        let dir = temp_dir("run-lock");
        assert!(!run_held(&dir, "auto-1"));
        let held = RunLock::take(&dir, "auto-1").expect("free");
        assert!(run_held(&dir, "auto-1"));
        assert!(RunLock::take(&dir, "auto-1").is_none());
        assert!(RunLock::take(&dir, "auto-2").is_some());
        assert!(dead_runs(&dir).is_empty(), "a live run isn't dead");
        drop(held);
        assert!(!run_held(&dir, "auto-1"));
        assert!(dead_runs(&dir).is_empty(), "a clean end leaves nothing");
        assert!(RunLock::take(&dir, "auto-1").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_whose_process_died_is_settled_once() {
        let dir = temp_dir("dead-run");
        let mut held = RunLock::take(&dir, "routine:../a b").expect("free");
        // The OS drops the lock and the record stays.
        held.record = None;
        drop(held);
        let dead = dead_runs(&dir);
        assert_eq!(dead.len(), 1);
        assert_eq!(dead[0].0.id, "routine:../a b");
        assert_eq!(dead[0].0.pid, std::process::id());
        assert!(dead_runs(&dir).is_empty(), "another sweep has it");
        drop(dead);
        assert!(dead_runs(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
