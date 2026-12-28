//! Coalesce viewport inspection work, and make unmount/selection cancellation
//! reach the real worker rather than just hiding its eventual result.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

const MAX_PENDING: usize = 16;
const MAX_CANCELLED: usize = 128;
const CANCELLED: &str = "Mesh check cancelled.";

#[derive(Default)]
struct Pending {
    live: Vec<(String, Arc<AtomicBool>)>,
    cancelled: VecDeque<String>,
}

pub(super) struct InspectionJobs {
    pending: Mutex<Pending>,
    worker: Mutex<()>,
}

impl InspectionJobs {
    pub(super) const fn new() -> Self {
        Self {
            pending: Mutex::new(Pending {
                live: Vec::new(),
                cancelled: VecDeque::new(),
            }),
            worker: Mutex::new(()),
        }
    }

    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn begin(&self, id: String) -> Result<Inspection<'_>, String> {
        if !valid_id(&id) {
            return Err("Invalid mesh check request.".into());
        }
        let mut pending = self.pending();
        if pending.cancelled.contains(&id) {
            return Err(CANCELLED.into());
        }
        if pending.live.iter().any(|(token, _)| token == &id) {
            return Err("That mesh check is already running.".into());
        }
        if pending.live.len() >= MAX_PENDING {
            return Err("Too many mesh checks are pending. Try again.".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        pending.live.push((id.clone(), stop.clone()));
        Ok(Inspection {
            jobs: self,
            id,
            stop,
        })
    }

    pub(super) fn cancel(&self, id: String) {
        if !valid_id(&id) {
            return;
        }
        let mut pending = self.pending();
        if let Some(i) = pending.live.iter().position(|(token, _)| token == &id) {
            let (_, stop) = pending.live.swap_remove(i);
            stop.store(true, Ordering::Release);
        }
        // The cancel IPC can arrive before its matching start or just after
        // completion. Keep a bounded tombstone so the start cannot resurrect.
        if !pending.cancelled.contains(&id) {
            if pending.cancelled.len() == MAX_CANCELLED {
                pending.cancelled.pop_front();
            }
            pending.cancelled.push_back(id);
        }
    }

    pub(super) fn repair_gate(&self) -> MutexGuard<'_, ()> {
        self.worker.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 96 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

pub(super) struct Inspection<'a> {
    jobs: &'a InspectionJobs,
    id: String,
    stop: Arc<AtomicBool>,
}

impl Inspection<'_> {
    pub(super) fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(super) fn run<T>(
        &self,
        work: impl FnOnce(&dyn Fn() -> bool) -> Result<T, String>,
    ) -> Result<T, String> {
        // Only one desktop inspection/repair may hold the worker gate. A
        // queued cancelled request exits even while an install is pending.
        let _guard = loop {
            if self.cancelled() {
                return Err(CANCELLED.into());
            }
            match self.jobs.worker.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::Poisoned(err)) => break err.into_inner(),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(25)),
            }
        };
        if self.cancelled() {
            return Err(CANCELLED.into());
        }
        let result = work(&|| self.cancelled());
        if self.cancelled() {
            return Err(CANCELLED.into());
        }
        result
    }
}

impl Drop for Inspection<'_> {
    fn drop(&mut self) {
        self.jobs
            .pending()
            .live
            .retain(|(id, stop)| id != &self.id || !Arc::ptr_eq(stop, &self.stop));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_before_start_cannot_resurrect_or_cancel_a_different_request() {
        let jobs = InspectionJobs::new();
        jobs.cancel("older".into());
        assert!(jobs.begin("older".into()).is_err());
        let newer = jobs.begin("newer".into()).unwrap();
        assert_eq!(newer.run(|stop| Ok(!stop())), Ok(true));
        jobs.cancel("older".into());
        assert!(!newer.cancelled());
    }

    #[test]
    fn a_cancelled_queued_check_does_not_wait_for_an_install_or_launch_work() {
        let jobs = InspectionJobs::new();
        let install = jobs.repair_gate();
        let ticket = jobs.begin("queued".into()).unwrap();
        std::thread::scope(|scope| {
            let job = scope.spawn(move || ticket.run(|_| panic!("cancelled check launched")));
            jobs.cancel("queued".into());
            assert_eq!(job.join().unwrap(), Err::<(), _>(CANCELLED.into()));
        });
        drop(install);
    }

    #[test]
    fn cancellation_reaches_running_callback_and_releases_gate() {
        let jobs = InspectionJobs::new();
        let ticket = jobs.begin("running".into()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let job = scope.spawn(move || {
                ticket.run(|stop| {
                    tx.send(()).unwrap();
                    while !stop() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Ok(())
                })
            });
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            jobs.cancel("running".into());
            assert_eq!(job.join().unwrap(), Err(CANCELLED.into()));
        });
        let next = jobs.begin("next".into()).unwrap();
        assert_eq!(next.run(|_| Ok(42)), Ok(42));
    }

    #[test]
    fn queue_and_cancel_tombstones_are_bounded() {
        let jobs = InspectionJobs::new();
        let tickets = (0..MAX_PENDING)
            .map(|n| jobs.begin(format!("job-{n}")).unwrap())
            .collect::<Vec<_>>();
        assert!(jobs.begin("overflow".into()).is_err());
        jobs.cancel("job-0".into());
        assert!(jobs.begin("new".into()).is_ok());
        drop(tickets);
        assert!(jobs.pending().live.is_empty());
        for n in 0..MAX_CANCELLED + 20 {
            jobs.cancel(format!("cancel-{n}"));
        }
        assert_eq!(jobs.pending().cancelled.len(), MAX_CANCELLED);
        assert!(jobs.begin("invalid/id".into()).is_err());
    }
}
