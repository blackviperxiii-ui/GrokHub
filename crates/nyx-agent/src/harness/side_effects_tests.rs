use super::*;
use std::time::SystemTime;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-side-effects-{tag}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

const TOOL: &str = "gmail__send_message";
const ARGS: &str = r#"{"to":"team@example.com","subject":"Standup","body":"secret body text"}"#;

/// The send path's steps: look up, mark dispatched, send, record the end.
/// Returns what the caller sees and counts real sends in `sent`.
fn send(
    dir: &Path,
    scope: &str,
    attended: bool,
    sent: &mut u32,
    how: Ended,
) -> Result<String, String> {
    let key = action_key(&scope_of(dir, scope), TOOL, ARGS);
    match start(dir, &key, TOOL, attended) {
        Start::Go(claim) => {
            claim.dispatched();
            *sent += 1;
            claim.ended(how);
            Ok("sent".into())
        }
        Start::Done(text) => Ok(text),
        Start::Blocked(text) => Err(text),
    }
}

fn stage(dir: &Path, scope: &str) -> Option<Stage> {
    let key = action_key(scope, TOOL, ARGS);
    read(&ledger(dir), &key).map(|r| r.stage)
}

#[test]
fn a_replayed_send_is_skipped_with_the_earlier_outcome() {
    let dir = scratch("replay");
    let mut sent = 0;
    assert_eq!(
        send(&dir, "chat-a", true, &mut sent, Ended::Sent).unwrap(),
        "sent"
    );
    let again = send(&dir, "chat-a", true, &mut sent, Ended::Sent).unwrap();
    assert_eq!(sent, 1);
    assert!(again.starts_with("Already sent"), "{again}");
    assert!(again.contains(TOOL), "{again}");
    // Same arguments with keys reordered are the same send.
    let reordered = r#"{"body":"secret body text","subject":"Standup","to":"team@example.com"}"#;
    assert_eq!(
        action_key("chat-a", TOOL, ARGS),
        action_key("chat-a", TOOL, reordered)
    );
    // Another chat is another send.
    send(&dir, "chat-b", true, &mut sent, Ended::Sent).unwrap();
    assert_eq!(sent, 2);
}

#[test]
fn a_crash_after_dispatch_is_never_resent_and_reads_as_unknown() {
    let dir = scratch("crash");
    let key = action_key("chat-a", TOOL, ARGS);
    let Start::Go(claim) = start(&dir, &key, TOOL, false) else {
        panic!("first send should go");
    };
    claim.dispatched();
    drop(claim); // the app died before the answer came back
    assert_eq!(stage(&dir, "chat-a"), Some(Stage::Dispatched));
    let mut sent = 0;
    let err = send(&dir, "chat-a", true, &mut sent, Ended::Sent).unwrap_err();
    assert_eq!(sent, 0);
    assert!(err.contains("may already have gone"), "{err}");
}

#[test]
fn a_lost_answer_is_recorded_unknown_and_blocks_the_retry() {
    let dir = scratch("unknown");
    let mut sent = 0;
    send(&dir, "chat-a", false, &mut sent, Ended::Maybe).unwrap();
    assert_eq!(stage(&dir, "chat-a"), Some(Stage::Unknown));
    assert!(send(&dir, "chat-a", false, &mut sent, Ended::Sent).is_err());
    assert_eq!(sent, 1);
}

#[test]
fn an_intended_send_that_never_left_runs_exactly_once() {
    let dir = scratch("intended");
    let key = action_key("chat-a", TOOL, ARGS);
    let Start::Go(claim) = start(&dir, &key, TOOL, false) else {
        panic!("first send should go");
    };
    drop(claim); // the app died during the Undo window
    assert_eq!(stage(&dir, "chat-a"), Some(Stage::Intended));
    let mut sent = 0;
    send(&dir, "chat-a", false, &mut sent, Ended::Sent).unwrap();
    send(&dir, "chat-a", false, &mut sent, Ended::Sent).unwrap();
    assert_eq!(sent, 1);
}

#[test]
fn a_plain_failure_frees_the_send_for_a_retry() {
    let dir = scratch("failed");
    let mut sent = 0;
    send(&dir, "chat-a", false, &mut sent, Ended::NotSent).unwrap();
    assert_eq!(stage(&dir, "chat-a"), None);
    send(&dir, "chat-a", false, &mut sent, Ended::Sent).unwrap();
    assert_eq!(sent, 2);
}

#[test]
fn the_same_send_running_now_is_not_started_twice() {
    let dir = scratch("live");
    let key = action_key("chat-a", TOOL, ARGS);
    let Start::Go(_claim) = start(&dir, &key, TOOL, true) else {
        panic!("first send should go");
    };
    let Start::Blocked(text) = start(&dir, &key, TOOL, true) else {
        panic!("second call while the first runs must not go");
    };
    assert!(text.contains("already going out"), "{text}");
}

#[test]
fn an_undone_send_is_not_replayed_without_the_person() {
    let dir = scratch("undo");
    let key = action_key("chat-a", TOOL, ARGS);
    let Start::Go(claim) = start(&dir, &key, TOOL, true) else {
        panic!("first send should go");
    };
    claim.cancelled();
    assert_eq!(stage(&dir, "chat-a"), Some(Stage::Cancelled));
    let mut sent = 0;
    let err = send(&dir, "chat-a", false, &mut sent, Ended::Sent).unwrap_err();
    assert!(err.contains("undone or stopped"), "{err}");
    assert_eq!(sent, 0);
    // With the person watching it goes again, behind a fresh Undo.
    send(&dir, "chat-a", true, &mut sent, Ended::Sent).unwrap();
    assert_eq!(sent, 1);
}

#[test]
fn a_resumed_card_in_a_fresh_session_keeps_the_first_sessions_sends() {
    let dir = scratch("resume");
    let mut sent = 0;
    send(&dir, "card-run-1", false, &mut sent, Ended::Sent).unwrap();
    link(&dir, "shell-resume-card-7-100", "card-run-1").unwrap();
    link(&dir, "shell-resume-card-7-200", "shell-resume-card-7-100").unwrap();
    assert_eq!(scope_of(&dir, "shell-resume-card-7-200"), "card-run-1");
    let out = send(
        &dir,
        "shell-resume-card-7-200",
        false,
        &mut sent,
        Ended::Sent,
    )
    .unwrap();
    assert!(out.starts_with("Already sent"), "{out}");
    assert_eq!(sent, 1);
}

#[test]
fn a_link_loop_ends() {
    let dir = scratch("loop");
    link(&dir, "a", "b").unwrap();
    link(&dir, "b", "a").unwrap();
    let scope = scope_of(&dir, "a");
    assert!(scope == "a" || scope == "b");
}

#[test]
fn records_hold_no_message_and_go_after_a_day() {
    let dir = scratch("retention");
    let mut sent = 0;
    send(&dir, "chat-a", false, &mut sent, Ended::Sent).unwrap();
    link(&dir, "chat-b", "chat-a").unwrap();
    for entry in fs::read_dir(ledger(&dir)).unwrap().flatten() {
        let body = fs::read_to_string(entry.path()).unwrap();
        assert!(!body.contains("secret body text"), "{body}");
        assert!(!body.contains("team@example.com"), "{body}");
    }
    let old = SystemTime::now() - KEEP - Duration::from_secs(60);
    for entry in fs::read_dir(ledger(&dir)).unwrap().flatten() {
        fs::File::options()
            .write(true)
            .open(entry.path())
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    prune(&dir);
    assert_eq!(fs::read_dir(ledger(&dir)).unwrap().count(), 0);
    // A day later the same send is a new one.
    send(&dir, "chat-a", false, &mut sent, Ended::Sent).unwrap();
    assert_eq!(sent, 2);
}

#[test]
fn the_wire_key_is_stable_for_one_send() {
    let a = wire_key(&action_key("chat-a", TOOL, ARGS));
    assert_eq!(a.len(), 32);
    assert_eq!(a, wire_key(&action_key("chat-a", TOOL, ARGS)));
    assert_ne!(a, wire_key(&action_key("chat-b", TOOL, ARGS)));
}

#[test]
fn a_lost_answer_reads_as_maybe_and_a_refusal_as_not_sent() {
    assert_eq!(ended_from(false, false, "ok"), Ended::Sent);
    assert_eq!(ended_from(true, true, "anything"), Ended::Maybe);
    assert_eq!(
        ended_from(true, false, "connection reset by peer"),
        Ended::Maybe
    );
    assert_eq!(
        ended_from(true, false, "HTTP 400 bad recipient"),
        Ended::NotSent
    );
}
