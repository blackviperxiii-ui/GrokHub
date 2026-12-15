use super::*;
use crate::harness::{decide, holds_send, GateOutcome, HardClass, Step, UNCOVERABLE_CLASSES};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-send-hold-{tag}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn held(id: &str) -> HeldSend {
    HeldSend {
        id: id.into(),
        chat: "chat-1".into(),
        label: "Send email to test@example.com".into(),
        held_ms: 1,
    }
}

/// Presses Undo once the hold is waiting. A fixed sleep raced the hold's
/// record write, which is slow on Windows, and the Undo came too late.
fn undo_when_waiting(id: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !live()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(id)
    {
        assert!(Instant::now() < deadline, "hold {id} never started waiting");
        std::thread::sleep(Duration::from_millis(1));
    }
    undo(id, UndoAsk::from_click())
}

const DRAFT: &str = r#"{"to":"test@example.com","body":"See you at 3"}"#;

#[test]
fn undo_at_two_seconds_sends_nothing_and_keeps_the_draft() {
    let dir = scratch("undo");
    let sends = AtomicUsize::new(0);
    let undoer = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(2));
        undo("call-undo-2s", UndoAsk::from_click())
    });
    let start = Instant::now();
    let (end, sent) = hold_then(&dir, &held("call-undo-2s"), WINDOW, &|| false, || {
        sends.fetch_add(1, SeqCst)
    });
    assert_eq!(undoer.join().unwrap(), Ok(()));
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(end, HoldState::Undone);
    assert_eq!(sent, None);
    assert_eq!(sends.load(SeqCst), 0);
    assert_eq!(
        not_sent_text(end, DRAFT),
        "Cancelled: the person pressed Undo, so nothing was sent. Do not send it again unless they ask. The draft is kept: {\"to\":\"test@example.com\",\"body\":\"See you at 3\"}"
    );
    assert_eq!(unsent(&dir), Vec::<HeldSend>::new());
}

#[test]
fn no_click_sends_exactly_once_after_the_window() {
    let dir = scratch("release");
    let sends = AtomicUsize::new(0);
    let start = Instant::now();
    let (end, sent) = hold_then(
        &dir,
        &held("call-release"),
        Duration::from_millis(300),
        &|| false,
        || sends.fetch_add(1, SeqCst),
    );
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(end, HoldState::Sent);
    assert_eq!(sent, Some(0));
    assert_eq!(sends.load(SeqCst), 1);
    assert_eq!(
        undo("call-release", UndoAsk::from_click()),
        Err("Too late to undo: that send already left or was stopped.".to_string())
    );
}

#[test]
fn the_window_is_ten_seconds() {
    assert_eq!(WINDOW, Duration::from_secs(10));
}

#[test]
fn stop_during_the_hold_sends_nothing() {
    let dir = scratch("stop");
    let sends = AtomicUsize::new(0);
    let (end, sent) = hold_then(&dir, &held("call-stop"), WINDOW, &|| true, || {
        sends.fetch_add(1, SeqCst)
    });
    assert_eq!(end, HoldState::Stopped);
    assert_eq!(sent, None);
    assert_eq!(sends.load(SeqCst), 0);
    assert_eq!(
        not_sent_text(end, DRAFT),
        "Cancelled: the run stopped, so nothing was sent. Do not send it again unless they ask. The draft is kept: {\"to\":\"test@example.com\",\"body\":\"See you at 3\"}"
    );
}

/// Only the app's click handler may call `undo`: no model tool, session
/// tool or run step names it, and no tool schema offers an undo or release.
#[test]
fn a_model_or_automation_cannot_undo_or_release_a_hold() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut callers = Vec::new();
    let mut stack = vec![src];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !path.ends_with("harness/send_hold.rs")
                && !path.ends_with("harness/send_hold_tests.rs")
                && fs::read_to_string(&path)
                    .unwrap()
                    .contains("send_hold::undo")
            {
                callers.push(path);
            }
        }
    }
    assert_eq!(callers, Vec::<PathBuf>::new());
    let names: Vec<String> = crate::tools::tool_schemas()
        .iter()
        .filter_map(|s| s.get("name").and_then(|n| n.as_str()).map(str::to_string))
        .collect();
    assert!(!names.is_empty());
    for name in &names {
        assert!(
            !(name.contains("undo") && name.contains("send")) && !name.contains("send_hold"),
            "{name} reaches the send hold"
        );
    }
}

#[test]
fn a_hold_the_app_never_finished_shows_as_not_sent() {
    let dir = scratch("unsent");
    let left = held("call-left-behind");
    super::super::private_write(
        &record_path(&dir, &left.id),
        &serde_json::to_vec(&left).unwrap(),
    )
    .unwrap();
    assert_eq!(unsent(&dir), vec![left.clone()]);
    assert_eq!(dismiss_unsent(&dir, &left.id), Ok(()));
    assert_eq!(unsent(&dir), Vec::<HeldSend>::new());
}

#[test]
fn uncoverable_classes_unchanged_and_a_send_runs_on_the_send_rail() {
    assert_eq!(
        UNCOVERABLE_CLASSES,
        [
            HardClass::Money,
            HardClass::Send,
            HardClass::Credentials,
            HardClass::OutsideValue,
            HardClass::Ship,
            HardClass::PhysicalAccess,
        ]
    );
    assert_eq!(
        decide(Step::Tool {
            name: "gmail__send_email",
            arguments: DRAFT,
        }),
        GateOutcome::Allow
    );
}

#[test]
fn the_rate_limit_is_five_a_minute_and_thirty_an_hour() {
    let start = Instant::now();
    let mut log = VecDeque::new();
    for _ in 0..PER_MINUTE {
        assert_eq!(rate_within(&mut log, start), Ok(()));
        log.push_back(start);
    }
    assert_eq!(
        rate_within(&mut log, start + Duration::from_secs(59)),
        Err("5 sends in the last minute, the limit is 5; send the rest later".to_string())
    );
    assert_eq!(
        rate_within(&mut log, start + Duration::from_secs(60)),
        Ok(())
    );
    let mut log: VecDeque<Instant> = (0..PER_HOUR as u64)
        .map(|i| start + Duration::from_secs(i * 100))
        .collect();
    let late = start + Duration::from_secs(3599);
    assert_eq!(
        rate_within(&mut log, late),
        Err("30 sends in the last hour, the limit is 30; send the rest later".to_string())
    );
    assert_eq!(
        rate_within(&mut log, start + Duration::from_secs(3600)),
        Ok(())
    );
    assert_eq!(log.len(), PER_HOUR - 1);
}

#[test]
fn only_sends_loadout_puts_on_the_wire_are_held() {
    assert!(holds_send("gmail__send_email", DRAFT));
    assert!(holds_send("slack__sendMessage", r#"{"text":"hi"}"#));
    assert!(holds_send(
        "run_terminal_command",
        r#"{"command":"mail -s hi test@example.com < note.txt"}"#
    ));
    assert!(!holds_send("gmail__list_messages", "{}"));
    assert!(!holds_send("type", r#"{"text":"hi\n"}"#));
    assert!(!holds_send(
        "playwright__browser_click",
        r#"{"element":"Send"}"#
    ));
    assert!(!holds_send("browser__send_keys", r#"{"keys":"Enter"}"#));
}

#[test]
fn cancelled_holds_release_their_rate_limit_reservation() {
    let dir = scratch("cancel-rate-release");
    let before = sent_log().lock().unwrap().len();
    for i in 0..PER_MINUTE {
        let id = format!("call-cancel-{i}");
        let id_clone = id.clone();
        let undoer = std::thread::spawn(move || undo_when_waiting(&id_clone));
        assert_eq!(hold(&dir, &held(&id), WINDOW, &|| false), HoldState::Undone);
        assert_eq!(undoer.join().unwrap(), Ok(()));
        assert_eq!(
            hold(&dir, &held(&format!("call-stop-{i}")), WINDOW, &|| true),
            HoldState::Stopped
        );
    }
    assert!(sent_log().lock().unwrap().len() <= before);
    assert_eq!(rate_check(Instant::now()), Ok(()));
    let _ = fs::remove_dir_all(&dir);
}
