//! Deliver outbound signed lifecycle webhooks.
//!
//! Config and signing live in `nyx_core::outbound_webhooks`. This module
//! POSTs matching endpoints after Offline only, public-URL, and quiet egress
//! checks. Failures are logged and never raise into the agent loop.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use nyx_core::http;
use nyx_core::outbound_webhooks::{matching, prepare_post, LifecycleKind, OutboundHook};
use nyx_core::{now_ms, public_http_url};
use serde_json::Value;

use crate::harness::{guard_quiet, EgressReq};

const CONNECT: Duration = Duration::from_secs(5);
const OVERALL: Duration = Duration::from_secs(10);
const QUEUE_CAPACITY: usize = 64;
/// Best-effort shutdown budget, shared by desktop and headless entry points.
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(test)]
type TestDeliverFn = std::sync::Arc<
    dyn Fn(&Path, &OutboundHook, LifecycleKind, &str, &str, &Value, u64) -> Result<(), String>
        + Send
        + Sync,
>;

#[cfg(test)]
thread_local! {
    static TEST_DELIVER: std::cell::RefCell<Option<TestDeliverFn>> =
        const { std::cell::RefCell::new(None) };
}

struct DeliveryJob {
    config_dir: PathBuf,
    hook: OutboundHook,
    kind: LifecycleKind,
    event: String,
    session: String,
    detail: Value,
    now_ms: u64,
    #[cfg(test)]
    deliver_override: Option<TestDeliverFn>,
}

#[derive(Default)]
struct Pending {
    count: Mutex<usize>,
    drained: Condvar,
}

impl Pending {
    fn add(&self) {
        *self.count.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    }

    fn finish(&self) {
        let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        *count -= 1;
        if *count == 0 {
            self.drained.notify_all();
        }
    }

    fn flush(&self, timeout: Duration) -> bool {
        let count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        let (count, _) = self
            .drained
            .wait_timeout_while(count, timeout, |count| *count != 0)
            .unwrap_or_else(|e| e.into_inner());
        *count == 0
    }
}

struct Dispatcher {
    tx: SyncSender<DeliveryJob>,
    pending: Arc<Pending>,
}

impl Dispatcher {
    fn new(
        capacity: usize,
        deliver: impl Fn(DeliveryJob) -> Result<(), String> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel::<DeliveryJob>(capacity);
        let pending = Arc::new(Pending::default());
        let worker_pending = Arc::clone(&pending);
        let _ = thread::Builder::new()
            .name("nyx-outbound-hooks".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let name = job.hook.name.clone();
                    if let Err(err) = deliver(job) {
                        eprintln!("outbound webhook {name}: {err}");
                    }
                    worker_pending.finish();
                }
            });
        Self { tx, pending }
    }

    fn enqueue(&self, job: DeliveryJob) -> bool {
        // Count before trying to send: the worker may finish immediately.
        self.pending.add();
        match self.tx.try_send(job) {
            Ok(()) => true,
            Err(TrySendError::Full(job)) => {
                self.pending.finish();
                eprintln!(
                    "outbound webhook {}: queue full, dropping event {}",
                    job.hook.name, job.event
                );
                false
            }
            Err(TrySendError::Disconnected(job)) => {
                self.pending.finish();
                eprintln!(
                    "outbound webhook {}: worker stopped, dropping event {}",
                    job.hook.name, job.event
                );
                false
            }
        }
    }

    fn flush(&self, timeout: Duration) -> bool {
        self.pending.flush(timeout)
    }
}

static DISPATCHER: OnceLock<Dispatcher> = OnceLock::new();

fn dispatcher() -> &'static Dispatcher {
    DISPATCHER.get_or_init(|| {
        Dispatcher::new(QUEUE_CAPACITY, |job| {
            #[cfg(test)]
            if let Some(func) = job.deliver_override {
                return func(
                    &job.config_dir,
                    &job.hook,
                    job.kind,
                    &job.event,
                    &job.session,
                    &job.detail,
                    job.now_ms,
                );
            }
            post_one(
                &job.config_dir,
                &job.hook,
                job.kind,
                &job.event,
                &job.session,
                &job.detail,
                job.now_ms,
            )
        })
    })
}

/// Wait for queued and in-flight delivery attempts up to the shutdown budget.
/// Returns false when work remains. Does not create a worker if none was used.
pub fn flush(timeout: Duration) -> bool {
    DISPATCHER
        .get()
        .is_none_or(|dispatcher| dispatcher.flush(timeout))
}

/// Fire every matching outbound hook for one lifecycle event. Best-effort and non-blocking.
pub fn emit(config_dir: &Path, kind: LifecycleKind, event: &str, session: &str, detail: &Value) {
    let hooks = matching(config_dir, kind);
    if hooks.is_empty() {
        return;
    }
    let now = now_ms();
    #[cfg(test)]
    let deliver_override = TEST_DELIVER.with(|slot| slot.borrow().clone());
    for hook in hooks {
        dispatcher().enqueue(DeliveryJob {
            config_dir: config_dir.to_path_buf(),
            hook,
            kind,
            event: event.to_string(),
            session: session.to_string(),
            detail: detail.clone(),
            now_ms: now,
            #[cfg(test)]
            deliver_override: deliver_override.clone(),
        });
    }
}

fn post_one(
    config_dir: &Path,
    hook: &OutboundHook,
    kind: LifecycleKind,
    event: &str,
    session: &str,
    detail: &Value,
    now_ms: u64,
) -> Result<(), String> {
    if nyx_core::offline::refuse().is_err() {
        return Err("offline only".into());
    }
    if !public_http_url(&hook.url) || !hook.url.to_ascii_lowercase().starts_with("https://") {
        return Err("url is not a public https address".into());
    }
    guard_quiet(config_dir, &EgressReq::new(&hook.url, &[]))?;
    let (url, headers, body) = prepare_post(hook, kind, event, session, detail, now_ms)?;
    let agent = http::agent(http::Opts {
        connect: CONNECT,
        overall: Some(OVERALL),
        redirects: 0,
        public_only: true,
        ..Default::default()
    });
    let mut req = agent.post(&url);
    for (key, value) in &headers {
        req = req.header(key, value);
    }
    let resp = req.send_bytes(&body).map_err(|e| e.to_string())?;
    let status = resp.status();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    Ok(())
}

/// Convenience: session lifecycle.
pub fn emit_session(config_dir: &Path, event: &str, session: &str, detail: Value) {
    emit(config_dir, LifecycleKind::Session, event, session, &detail);
}

/// Convenience: turn lifecycle.
pub fn emit_turn(config_dir: &Path, event: &str, session: &str, detail: Value) {
    emit(config_dir, LifecycleKind::Turn, event, session, &detail);
}

/// Convenience: tool lifecycle.
pub fn emit_tool(config_dir: &Path, event: &str, session: &str, detail: Value) {
    emit(config_dir, LifecycleKind::Tool, event, session, &detail);
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::outbound_webhooks::{add_outbound, remove_outbound};
    use serde_json::json;
    use std::time::Instant;

    struct DeliverGuard;

    impl Drop for DeliverGuard {
        fn drop(&mut self) {
            TEST_DELIVER.with(|slot| *slot.borrow_mut() = None);
        }
    }

    fn set_test_deliver(func: TestDeliverFn) -> DeliverGuard {
        TEST_DELIVER.with(|slot| *slot.borrow_mut() = Some(func));
        DeliverGuard
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gh-out-deliv-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn emit_with_no_hooks_is_a_no_op() {
        let dir = scratch("empty");
        emit(
            &dir,
            LifecycleKind::Session,
            "SessionStart",
            "s1",
            &json!({}),
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_then_emit_with_no_network_still_returns() {
        let dir = scratch("offline");
        let hook = add_outbound(
            &dir,
            "audit",
            "https://hooks.example.com/life",
            &[LifecycleKind::Session],
        )
        .unwrap();
        // Signing stays local; emit is best-effort and must not panic when the
        // host is unreachable or Offline only refuses.
        let prepared = nyx_core::outbound_webhooks::prepare_post(
            &hook,
            LifecycleKind::Session,
            "SessionStart",
            "s1",
            &json!({"source": "startup"}),
            nyx_core::now_ms(),
        )
        .unwrap();
        assert!(prepared.0.starts_with("https://"));
        let _guard = set_test_deliver(Arc::new(|_, _, _, _, _, _, _| {
            Err("synthetic delivery failure".into())
        }));
        emit_session(&dir, "SessionStart", "s1", json!({"source": "startup"}));
        assert!(remove_outbound(&dir, "audit").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emit_returns_immediately_when_webhook_stalls() {
        let dir = scratch("slow");
        add_outbound(
            &dir,
            "slow-audit",
            "https://hooks.example.com/slow",
            &[LifecycleKind::Tool],
        )
        .unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let _guard = set_test_deliver(Arc::new(move |_, hook, _, event, _, _, _| {
            if hook.name == "slow-audit" && event == "PostToolUse" {
                let _ = started_tx.send(());
                let _ = release_rx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .recv_timeout(Duration::from_secs(5));
            }
            Ok(())
        }));

        let start = Instant::now();
        emit_tool(&dir, "PostToolUse", "s-slow", json!({"tool": "read_file"}));
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "emit blocked for {:?}",
            start.elapsed()
        );
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("background worker should receive stalled webhook job");
        let _ = release_tx.send(());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatcher_drops_cleanly_when_queue_is_full() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_worker = Arc::clone(&seen);
        let dispatcher = Dispatcher::new(1, move |job| {
            let _ = started_tx.send(job.event.clone());
            let _ = release_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recv_timeout(Duration::from_secs(5));
            seen_worker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(job.event);
            Ok(())
        });

        let make_job = |event: &str| DeliveryJob {
            config_dir: PathBuf::new(),
            hook: OutboundHook {
                name: "cap".into(),
                url: "https://hooks.example.com/cap".into(),
                secret: "sec".into(),
                kinds: std::collections::BTreeSet::from([LifecycleKind::Turn]),
                enabled: true,
            },
            kind: LifecycleKind::Turn,
            event: event.into(),
            session: "s-cap".into(),
            detail: json!({}),
            now_ms: 1,
            deliver_override: None,
        };

        assert!(dispatcher.enqueue(make_job("e1")));
        assert_eq!(
            started_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "e1"
        );
        assert!(dispatcher.enqueue(make_job("e2")));
        let start = Instant::now();
        assert!(!dispatcher.enqueue(make_job("e3")));
        assert!(start.elapsed() < Duration::from_millis(200));

        // Both the in-flight and queued jobs count, but the dropped one does not.
        let start = Instant::now();
        assert!(!dispatcher.flush(Duration::from_millis(20)));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(seen.lock().unwrap_or_else(|e| e.into_inner()).is_empty());

        let _ = release_tx.send(());
        let _ = release_tx.send(());
        assert!(dispatcher.flush(Duration::from_secs(5)));
        assert!(dispatcher.flush(Duration::ZERO));
        assert_eq!(
            *seen.lock().unwrap_or_else(|e| e.into_inner()),
            vec!["e1".to_string(), "e2".to_string()]
        );
    }
}
