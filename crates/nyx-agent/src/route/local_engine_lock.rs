//! Global engine lifecycle lock (Local B10 / L20).
//!
//! Coordinates local engine installation/upgrades (`local_engine.rs`) with
//! chat turns (`local_sidecar.rs`) so incoming local chats queue cleanly until
//! the engine binary is Ready instead of failing mid-install or racing an
//! in-progress binary swap.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Maximum time a foreground chat waits for an active engine install before
/// timing out cleanly.
pub const ENGINE_INSTALL_WAIT: Duration = Duration::from_secs(300);

const WAIT_POLL: Duration = Duration::from_millis(50);

struct GateState {
    installing: usize,
    waiters: usize,
    generation: u64,
    last_error: Option<String>,
}

struct EngineGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

impl EngineGate {
    const fn new() -> Self {
        Self {
            state: Mutex::new(GateState {
                installing: 0,
                waiters: 0,
                generation: 0,
                last_error: None,
            }),
            changed: Condvar::new(),
        }
    }

    fn begin_install(&self) -> EngineInstallGuard<'_> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.installing = s.installing.saturating_add(1);
        s.generation = s.generation.wrapping_add(1);
        s.last_error = None;
        EngineInstallGuard {
            gate: self,
            finished: false,
        }
    }

    fn is_installing(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .installing
            > 0
    }

    fn waiter_count(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).waiters
    }

    fn wait_ready(&self, timeout: Duration, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        // Declared before `s` so the MutexGuard always drops first (both on
        // return and unwind), avoiding re-locking `self.state` while held.
        struct WaiterDrop<'a> {
            gate: &'a EngineGate,
            armed: bool,
        }
        impl Drop for WaiterDrop<'_> {
            fn drop(&mut self) {
                if self.armed {
                    let mut s = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
                    s.waiters = s.waiters.saturating_sub(1);
                }
            }
        }
        let mut waiter = WaiterDrop {
            gate: self,
            armed: false,
        };
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.installing == 0 {
            return Ok(());
        }
        s.waiters = s.waiters.saturating_add(1);
        waiter.armed = true;
        let deadline = Instant::now() + timeout;
        while s.installing > 0 {
            if cancelled() {
                return Err(
                    "cancelled while waiting for the local engine to finish installing".into(),
                );
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("timed out waiting for the local engine to finish installing".into());
            }
            let slice = (deadline - now).min(WAIT_POLL);
            let (guard, _) = self
                .changed
                .wait_timeout(s, slice)
                .unwrap_or_else(|e| e.into_inner());
            s = guard;
        }
        if let Some(err) = s.last_error.clone() {
            return Err(format!("local engine installation failed: {err}"));
        }
        Ok(())
    }
}

/// RAII guard holding the global engine install lock.
///
/// Dropping without calling [`Self::finish_ready`] or [`Self::finish_failed`]
/// still releases the lock and wakes queued chats so panics never deadlock.
pub struct EngineInstallGuard<'a> {
    gate: &'a EngineGate,
    finished: bool,
}

impl EngineInstallGuard<'_> {
    /// Mark the engine install Ready and wake all queued chat turns.
    pub fn finish_ready(mut self) {
        self.release(None);
        self.finished = true;
    }

    /// Mark the engine install failed and wake queued chat turns with `err`.
    pub fn finish_failed(mut self, err: String) {
        self.release(Some(err));
        self.finished = true;
    }

    fn release(&self, err: Option<String>) {
        let mut s = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        s.installing = s.installing.saturating_sub(1);
        s.last_error = err;
        self.gate.changed.notify_all();
    }
}

impl Drop for EngineInstallGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.release(None);
        }
    }
}

static GLOBAL_ENGINE_GATE: EngineGate = EngineGate::new();

/// Claim the global engine lock for an install or binary replacement.
pub fn begin_engine_install() -> EngineInstallGuard<'static> {
    GLOBAL_ENGINE_GATE.begin_install()
}

/// True while the local engine is currently being downloaded or replaced.
pub fn engine_installing() -> bool {
    GLOBAL_ENGINE_GATE.is_installing()
}

/// Number of chat requests currently queued waiting for the engine to be Ready.
pub fn engine_waiters() -> usize {
    GLOBAL_ENGINE_GATE.waiter_count()
}

/// Queue until an active engine install finishes, or return immediately when
/// the engine is already Ready.
pub fn wait_for_engine_ready(
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    GLOBAL_ENGINE_GATE.wait_ready(timeout, cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn queued_chats_wait_until_engine_install_finishes_ready() {
        let gate = Arc::new(EngineGate::new());
        assert!(!gate.is_installing());
        assert_eq!(gate.wait_ready(Duration::from_secs(1), &|| false), Ok(()));

        let guard = gate.begin_install();
        assert!(gate.is_installing());

        let done = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..3 {
            let g = Arc::clone(&gate);
            let d = Arc::clone(&done);
            handles.push(thread::spawn(move || {
                g.wait_ready(Duration::from_secs(5), &|| false)
                    .expect("engine becomes ready");
                d.fetch_add(1, Ordering::SeqCst);
            }));
        }

        // Wait until all 3 chats are queued on the gate.
        let spin_until = Instant::now() + Duration::from_secs(2);
        while gate.waiter_count() < 3 && Instant::now() < spin_until {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(gate.waiter_count(), 3, "all 3 chats must queue");
        assert_eq!(
            done.load(Ordering::SeqCst),
            0,
            "no chat proceeds while install holds the lock"
        );

        guard.finish_ready();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(done.load(Ordering::SeqCst), 3);
        assert!(!gate.is_installing());
        assert_eq!(gate.waiter_count(), 0);
    }

    #[test]
    fn failed_engine_install_wakes_waiters_with_error_and_cancel_exits_early() {
        let gate = Arc::new(EngineGate::new());
        let guard = gate.begin_install();
        let cancel = Arc::new(AtomicBool::new(false));

        let g_cancel = Arc::clone(&gate);
        let c_flag = Arc::clone(&cancel);
        let cancel_handle = thread::spawn(move || {
            g_cancel.wait_ready(Duration::from_secs(5), &|| c_flag.load(Ordering::SeqCst))
        });

        let g_fail = Arc::clone(&gate);
        let fail_handle =
            thread::spawn(move || g_fail.wait_ready(Duration::from_secs(5), &|| false));

        let spin_until = Instant::now() + Duration::from_secs(2);
        while gate.waiter_count() < 2 && Instant::now() < spin_until {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(gate.waiter_count(), 2);

        cancel.store(true, Ordering::SeqCst);
        let cancel_err = cancel_handle.join().unwrap().expect_err("cancelled");
        assert!(cancel_err.contains("cancelled"), "{cancel_err}");

        guard.finish_failed("checksum mismatch".into());
        let fail_err = fail_handle.join().unwrap().expect_err("failed install");
        assert!(fail_err.contains("checksum mismatch"), "{fail_err}");
        assert_eq!(gate.waiter_count(), 0);
    }

    #[test]
    fn dropping_install_guard_without_finish_still_releases_waiters() {
        let gate = Arc::new(EngineGate::new());
        let guard = gate.begin_install();
        let g = Arc::clone(&gate);
        let h = thread::spawn(move || g.wait_ready(Duration::from_secs(5), &|| false));
        let spin_until = Instant::now() + Duration::from_secs(2);
        while gate.waiter_count() < 1 && Instant::now() < spin_until {
            thread::sleep(Duration::from_millis(10));
        }
        drop(guard);
        assert_eq!(h.join().unwrap(), Ok(()));
        assert!(!gate.is_installing());
    }
}
