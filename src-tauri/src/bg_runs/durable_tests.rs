use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nyx_agent::web_origin::RunOrigin;
use nyx_agent::{
    CancelToken, ClientError, FunctionCall, ModelClient, ResponsesRequest, StreamEvent, TurnOutput,
};
use nyx_core::bg_runs::{Delivery, NewRun, Status, Step, Store};
use nyx_core::BgEnd;

use super::durable::{self, Action};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-durable-bg-{name}-{}-{}-{}",
            std::process::id(),
            nyx_core::now_ms(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Reader {
    requests: Mutex<Vec<String>>,
    read_first: bool,
}

impl ModelClient for Reader {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        let mut requests = self.requests.lock().unwrap();
        requests.push(format!("{:?}", req.input));
        if self.read_first && requests.len() == 1 {
            return Ok(TurnOutput {
                calls: vec![FunctionCall {
                    call_id: "read-1".into(),
                    name: "read_file".into(),
                    arguments: r#"{"target_file":"notes.txt"}"#.into(),
                }],
                ..TurnOutput::default()
            });
        }
        sink(StreamEvent::TextDelta("The ferry leaves at seven.".into()));
        Ok(TurnOutput {
            text: "The ferry leaves at seven.".into(),
            ..TurnOutput::default()
        })
    }
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(15), "timed out");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn messages(chat: &str) -> Vec<(String, String)> {
    nyx_agent::message_pairs(&nyx_agent::load_session(chat).unwrap())
}

fn seed(store: &Store, chat: &str, task: &str, ws: &Dir) -> u64 {
    store
        .create(
            NewRun {
                idempotency_key: None,
                conversation_id: Some(chat.into()),
                task: task.into(),
                model: "grok-4.7".into(),
                workspace: ws.0.clone(),
                scratch: false,
                browser: false,
            },
            |scratch, id, key| nyx_agent::scratch::shell_id(scratch, &format!("bg-{id}-{key}")),
        )
        .unwrap()
        .0
        .id
}

#[test]
fn a_background_result_is_saved_and_posted_only_to_its_chat() {
    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("cfg"), Dir::new("ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    std::fs::write(ws.0.join("notes.txt"), "Ferry timetable: seven.").unwrap();
    nyx_agent::ensure_background_chat("shell-other", "", "grok-4.7", "Other").unwrap();
    let client = Arc::new(Reader {
        read_first: true,
        ..Reader::default()
    });

    super::start_in_chat(
        cfg.0.clone(),
        client.clone(),
        "grok-4.7".into(),
        ws.0.clone(),
        "find the ferry time",
        false,
        RunOrigin::Window,
        Some("shell-origin"),
    )
    .unwrap();

    let store = durable::store(&cfg.0).unwrap();
    wait_until(|| {
        store
            .list()
            .unwrap()
            .first()
            .is_some_and(|r| r.delivery == Delivery::Delivered)
    });
    let saved = Store::open(&cfg.0).unwrap().list().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].status, Status::Done);
    assert_eq!(saved[0].checkpoint.turns, 2);
    assert!(
        saved[0]
            .checkpoint
            .entries
            .iter()
            .any(|e| e.contains("Ferry timetable: seven.")),
        "{:?}",
        saved[0].checkpoint
    );
    assert_eq!(
        messages("shell-origin"),
        vec![(
            "assistant".to_string(),
            "Background task finished · find the ferry time\n\nThe ferry leaves at seven."
                .to_string()
        )]
    );
    assert!(messages("shell-other").is_empty());

    // A crash after writing the chat but before marking the run delivered.
    store
        .update(saved[0].id, |r| {
            r.delivery = Delivery::Pending;
            Ok(())
        })
        .unwrap();
    durable::deliver_pending(&cfg.0, None);
    assert_eq!(messages("shell-origin").len(), 1);
    assert_eq!(
        store.get(saved[0].id).unwrap().delivery,
        Delivery::Delivered
    );

    // A restarted app has no in-memory runs and still lists the saved one.
    runs_cleared_keep_active();
    assert_eq!(
        super::status(),
        "Done · find the ferry time\nThe ferry leaves at seven."
    );
    super::clear_for_test();
}

fn runs_cleared_keep_active() {
    super::runs().clear();
}

#[test]
fn a_result_waits_for_the_chat_turn_and_a_deleted_chat_stays_deleted() {
    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("busy"), Dir::new("busy-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    for chat in ["shell-busy", "shell-deleted"] {
        nyx_agent::ensure_background_chat(chat, "", "grok-4.7", "Chat").unwrap();
    }
    let busy = seed(&store, "shell-busy", "read notes", &ws);
    crate::agent::background_test_turn("shell-busy", true);
    store.finish(busy, &BgEnd::Done, "Seven.").unwrap();
    durable::deliver_pending(&cfg.0, None);
    assert!(messages("shell-busy").is_empty());
    assert_eq!(store.get(busy).unwrap().delivery, Delivery::Pending);

    crate::agent::background_test_turn("shell-busy", false);
    assert_eq!(
        messages("shell-busy"),
        vec![(
            "assistant".to_string(),
            "Background task finished · read notes\n\nSeven.".to_string()
        )]
    );

    let deleted = seed(&store, "shell-deleted", "read more notes", &ws);
    crate::history::delete(&cfg.0, "shell-deleted").unwrap();
    store.finish(deleted, &BgEnd::Done, "Eight.").unwrap();
    durable::deliver_pending(&cfg.0, None);
    assert!(!nyx_agent::session_file("shell-deleted").unwrap().exists());
    let kept = store.get(deleted).unwrap();
    assert_eq!(kept.delivery, Delivery::ChatDeleted);
    assert_eq!(kept.result, "Eight.");
    super::clear_for_test();
}

#[test]
fn restart_resumes_read_only_runs_and_pauses_interrupted_side_effects() {
    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("restart"), Dir::new("restart-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    nyx_agent::ensure_background_chat("shell-restart", "", "grok-4.7", "Chat").unwrap();
    let reading = seed(&store, "shell-restart", "find the ferry time", &ws);
    let writing = seed(&store, "shell-restart", "change the schedule", &ws);
    store
        .update(reading, |r| {
            r.checkpoint.push("read_file: saved timetable says seven");
            r.checkpoint.inflight.push(Step {
                call_id: "r".into(),
                name: "read_file".into(),
                side_effect: false,
            });
            Ok(())
        })
        .unwrap();
    store
        .update(writing, |r| {
            r.readonly = false;
            r.checkpoint.inflight.push(Step {
                call_id: "w".into(),
                name: "write".into(),
                side_effect: true,
            });
            Ok(())
        })
        .unwrap();

    store.recover().unwrap();
    let client = Arc::new(Reader::default());
    durable::pump_with(&cfg.0, Ok(client.clone()));
    wait_until(|| store.get(reading).unwrap().delivery == Delivery::Delivered);

    let requests = client.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("saved timetable says seven"));
    assert_eq!(store.get(reading).unwrap().resumes, 1);
    assert_eq!(store.get(writing).unwrap().status, Status::Paused);
    assert_eq!(messages("shell-restart").len(), 1);

    let inbox = durable::inbox(&cfg.0).unwrap();
    assert_eq!(
        inbox.iter().map(|r| (r.id, r.group)).collect::<Vec<_>>(),
        vec![(writing, "waiting"), (reading, "review")]
    );
    assert!(durable::remote_inbox(&cfg.0, |_| false).unwrap().is_empty());
    assert!(durable::remote_action(&cfg.0, writing, Action::Stop, |_| false).is_err());

    durable::act(&cfg.0, writing, Action::Stop).unwrap();
    assert_eq!(store.get(writing).unwrap().status, Status::Stopped);
    durable::act(&cfg.0, reading, Action::Review).unwrap();
    durable::act(&cfg.0, reading, Action::Remove).unwrap();
    assert_eq!(store.list().unwrap().len(), 1);
    super::clear_for_test();
}

#[test]
fn a_run_paused_without_a_model_gives_a_plain_reason() {
    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("no-model"), Dir::new("no-model-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    let id = seed(&store, "shell-no-model", "find the ferry time", &ws);
    store
        .update(id, |r| {
            r.status = Status::Queued;
            Ok(())
        })
        .unwrap();

    durable::pump_with(
        &cfg.0,
        Err("error sending request for url (http://127.0.0.1:8080/v1)".into()),
    );

    let inbox = durable::inbox(&cfg.0).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].status, Status::Paused);
    assert_eq!(
        inbox[0].result,
        "Paused — the AI model isn't reachable right now. Resume when it's back."
    );
    super::clear_for_test();
}

#[test]
fn repeating_an_active_task_in_the_same_chat_starts_one_run() {
    struct Blocked {
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }
    impl ModelClient for Blocked {
        fn stream(
            &self,
            _req: &ResponsesRequest,
            cancel: &CancelToken,
            _sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            let release = self.release.lock().unwrap();
            while !cancel.is_cancelled() {
                if release.recv_timeout(Duration::from_millis(20)).is_ok() {
                    break;
                }
            }
            Ok(TurnOutput {
                text: "Finished.".into(),
                ..TurnOutput::default()
            })
        }
    }

    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("dup"), Dir::new("dup-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let (send, receive) = std::sync::mpsc::channel();
    let client = Arc::new(Blocked {
        release: Mutex::new(receive),
    });
    for _ in 0..2 {
        super::start_in_chat(
            cfg.0.clone(),
            client.clone(),
            "grok-4.7".into(),
            ws.0.clone(),
            "count files",
            false,
            RunOrigin::Window,
            Some("shell-dup"),
        )
        .unwrap();
    }
    let store = durable::store(&cfg.0).unwrap();
    assert_eq!(store.list().unwrap().len(), 1);
    let id = store.list().unwrap()[0].id;
    durable::act(&cfg.0, id, Action::Stop).unwrap();
    let _ = send.send(());
    wait_until(|| !super::any_live());
    assert_eq!(store.get(id).unwrap().status, Status::Stopped);
    assert!(messages("shell-dup").is_empty());
    super::clear_for_test();
}

#[test]
fn finishing_a_workboard_resume_starts_the_queued_inbox_run() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            *durable::TEST_CLIENT
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("queue"), Dir::new("queue-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    nyx_agent::ensure_background_chat("shell-queue", "", "grok-4.7", "Chat").unwrap();
    let id = seed(&store, "shell-queue", "find the ferry time", &ws);
    store
        .update(id, |r| {
            r.status = Status::Paused;
            Ok(())
        })
        .unwrap();

    let client = Arc::new(Reader::default());
    let _reset = Reset;
    *durable::TEST_CLIENT.lock().unwrap() = Some((cfg.0.clone(), client.clone()));

    let mut held: Vec<_> = (0..nyx_core::BG_TASK_MAX)
        .map(|n| crate::run_resume::hold_for_test(&cfg.0, &format!("queue-card-{n}")))
        .collect();
    durable::act(&cfg.0, id, Action::Resume).unwrap();
    assert_eq!(store.get(id).unwrap().status, Status::Queued);
    assert!(client.requests.lock().unwrap().is_empty());

    drop(held.pop());
    wait_until(|| store.get(id).unwrap().delivery == Delivery::Delivered);
    assert_eq!(store.get(id).unwrap().status, Status::Done);
    assert_eq!(
        messages("shell-queue"),
        vec![(
            "assistant".to_string(),
            "Background task finished · find the ferry time\n\nThe ferry leaves at seven."
                .to_string()
        )]
    );
    drop(held);
    wait_until(|| !super::any_live());
    super::clear_for_test();
}

/// Answers nothing until it is cancelled.
#[cfg(desktop)]
struct Hangs;

#[cfg(desktop)]
impl ModelClient for Hangs {
    fn stream(
        &self,
        _req: &ResponsesRequest,
        cancel: &CancelToken,
        _sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(ClientError::Cancelled)
    }
}

#[cfg(desktop)]
#[test]
fn halt_stops_running_queued_resumed_and_job_runs() {
    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("halt"), Dir::new("halt-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    super::start(
        cfg.0.clone(),
        Arc::new(Hangs),
        "grok-4.7".into(),
        ws.0.clone(),
        "read the harbor log",
        false,
        RunOrigin::Window,
    )
    .unwrap();
    let running = store.list().unwrap()[0].id;
    let job = super::start_job("Slice boat", |cancel| {
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("cancelled".into())
    })
    .unwrap();
    let resumed = crate::run_resume::hold_for_test(&cfg.0, "halt-card");
    let queued = seed(&store, "shell-halt", "find the ferry time", &ws);
    store
        .update(queued, |r| {
            r.status = Status::Queued;
            Ok(())
        })
        .unwrap();
    assert_eq!(super::live_count(), 2);
    assert!(!crate::run_resume::stop_asked_for_test("halt-card"));

    let (busy, _) = crate::halt_work(&cfg.0, &Mutex::new(std::collections::HashMap::new()));

    assert_eq!(busy, Vec::<String>::new());
    assert!(crate::run_resume::stop_asked_for_test("halt-card"));
    // Queued work is over at once; nothing starts it as the slots free up.
    assert_eq!(store.get(queued).unwrap().status, Status::Stopped);
    wait_until(|| !super::any_live());
    let ended = store.get(running).unwrap();
    assert_eq!(
        (ended.status, ended.stop_requested),
        (Status::Stopped, true)
    );
    assert_eq!(super::job_phase(job.id()), Some(super::BgJobPhase::Stopped));
    assert_eq!(store.get(queued).unwrap().status, Status::Stopped);
    drop(resumed);
    super::clear_for_test();
}

#[test]
fn try_again_requeues_a_failed_task_and_marks_the_old_row_reviewed() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            *durable::TEST_CLIENT
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("retry-fail"), Dir::new("retry-fail-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    nyx_agent::ensure_background_chat("shell-retry-fail", "", "grok-4.7", "Chat").unwrap();
    let id = seed(&store, "shell-retry-fail", "find the ferry time", &ws);
    store
        .update(id, |r| {
            r.status = Status::Failed;
            r.result = "Model unavailable".into();
            r.checkpoint.push("read_file: saved timetable says seven");
            Ok(())
        })
        .unwrap();

    let client = Arc::new(Reader::default());
    let _reset = Reset;
    *durable::TEST_CLIENT.lock().unwrap() = Some((cfg.0.clone(), client.clone()));

    durable::act(&cfg.0, id, Action::Retry).unwrap();
    assert!(store.get(id).unwrap().reviewed);
    let inbox = durable::inbox(&cfg.0).unwrap();
    let working = inbox
        .iter()
        .find(|r| r.group == "working" && !r.reviewed)
        .expect("retry should appear under Still working");
    assert_ne!(working.id, id);
    assert_eq!(working.title, store.get(id).unwrap().title);

    wait_until(|| {
        store
            .get(working.id)
            .ok()
            .is_some_and(|r| r.delivery == Delivery::Delivered)
    });
    let requests = client.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].contains("saved timetable says seven"),
        "{requests:?}"
    );
    assert!(
        requests[0].contains("retry of a previous background task"),
        "{requests:?}"
    );
    assert_eq!(
        messages("shell-retry-fail"),
        vec![(
            "assistant".to_string(),
            "Background task finished · find the ferry time\n\nThe ferry leaves at seven."
                .to_string()
        )]
    );
    assert!(durable::remote_action(&cfg.0, id, Action::Retry, |_| false).is_err());
    wait_until(|| !super::any_live());
    super::clear_for_test();
}

#[test]
fn try_again_requeues_a_stopped_task() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            *durable::TEST_CLIENT
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("retry-stop"), Dir::new("retry-stop-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    nyx_agent::ensure_background_chat("shell-retry-stop", "", "grok-4.7", "Chat").unwrap();
    let id = seed(&store, "shell-retry-stop", "count the docks", &ws);
    store
        .update(id, |r| {
            r.status = Status::Stopped;
            r.stop_requested = true;
            Ok(())
        })
        .unwrap();

    let client = Arc::new(Reader::default());
    let _reset = Reset;
    *durable::TEST_CLIENT.lock().unwrap() = Some((cfg.0.clone(), client.clone()));

    durable::remote_action(&cfg.0, id, Action::Retry, |chat| chat == "shell-retry-stop")
        .unwrap();
    assert!(store.get(id).unwrap().reviewed);
    let next = store
        .list()
        .unwrap()
        .into_iter()
        .find(|r| r.id != id)
        .expect("a new run");
    wait_until(|| store.get(next.id).unwrap().delivery == Delivery::Delivered);
    assert_eq!(store.get(next.id).unwrap().status, Status::Done);
    assert_eq!(messages("shell-retry-stop").len(), 1);
    wait_until(|| !super::any_live());
    super::clear_for_test();
}

#[test]
fn try_again_refuses_a_running_task() {
    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("retry-run"), Dir::new("retry-run-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    let id = seed(&store, "shell-retry-run", "still going", &ws);
    store
        .update(id, |r| {
            r.status = Status::Running;
            Ok(())
        })
        .unwrap();

    let err = durable::act(&cfg.0, id, Action::Retry).unwrap_err();
    assert_eq!(
        err,
        "Only a failed or stopped background task can try again."
    );
    assert!(!store.get(id).unwrap().reviewed);
    assert_eq!(store.list().unwrap().len(), 1);
    super::clear_for_test();
}

#[test]
fn try_again_keeps_working_when_the_chat_was_deleted() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            *durable::TEST_CLIENT
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    let _serial = super::tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    super::clear_for_test();
    let (cfg, ws) = (Dir::new("retry-gone"), Dir::new("retry-gone-ws"));
    let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
    let store = durable::store(&cfg.0).unwrap();
    nyx_agent::ensure_background_chat("shell-retry-gone", "", "grok-4.7", "Chat").unwrap();
    let id = seed(&store, "shell-retry-gone", "find the ferry time", &ws);
    store
        .update(id, |r| {
            r.status = Status::Failed;
            r.result = "Model unavailable".into();
            Ok(())
        })
        .unwrap();
    store.forget_chat("shell-retry-gone").unwrap();
    assert_eq!(store.get(id).unwrap().delivery, Delivery::ChatDeleted);
    assert!(store.get(id).unwrap().conversation_id.is_none());

    let client = Arc::new(Reader::default());
    let _reset = Reset;
    *durable::TEST_CLIENT.lock().unwrap() = Some((cfg.0.clone(), client.clone()));

    durable::act(&cfg.0, id, Action::Retry).unwrap();
    assert!(store.get(id).unwrap().reviewed);
    let next = store
        .list()
        .unwrap()
        .into_iter()
        .find(|r| r.id != id)
        .expect("a new run");
    assert_eq!(next.delivery, Delivery::ChatDeleted);
    assert!(next.conversation_id.is_none());
    let inbox = durable::inbox(&cfg.0).unwrap();
    let row = inbox.iter().find(|r| r.id == next.id).unwrap();
    assert!(row.chat_deleted);
    assert_eq!(row.group, "working");

    wait_until(|| store.get(next.id).unwrap().status == Status::Done);
    assert!(messages("shell-retry-gone").is_empty());
    wait_until(|| !super::any_live());
    super::clear_for_test();
}
