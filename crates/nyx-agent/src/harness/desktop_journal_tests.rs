use super::*;
use crate::tools::ToolOutput;
use std::path::PathBuf;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-desktop-journal-{tag}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn stage_of(dir: &Path, session: &str, call_id: &str) -> Option<Stage> {
    let scope = scope_of(dir, session);
    let key = call_key(&scope, call_id);
    read(&ledger(dir), &key).map(|r| r.stage)
}

fn journal_file_text(dir: &Path) -> String {
    let mut text = String::new();
    let Ok(entries) = fs::read_dir(ledger(dir)) else {
        return text;
    };
    for entry in entries.flatten() {
        if let Ok(body) = fs::read_to_string(entry.path()) {
            text.push_str(&body);
        }
    }
    text
}

#[test]
fn dispatched_then_confirmed_on_a_normal_reply() {
    let dir = scratch("confirm");
    let open = begin(&dir, "chat-a", "c1", "click", r#"{"x":1,"y":2}"#).expect("journal");
    assert_eq!(stage_of(&dir, "chat-a", "c1"), Some(Stage::Dispatched));
    open.settle(&ToolOutput::ok("click ok"));
    assert_eq!(stage_of(&dir, "chat-a", "c1"), Some(Stage::Confirmed));
    assert!(unresolved(&dir, "chat-a").is_empty());
}

#[test]
fn a_crash_after_dispatch_reads_as_unknown() {
    let dir = scratch("crash");
    let open = begin(
        &dir,
        "chat-a",
        "c1",
        "type",
        r#"{"text":"secret typed words"}"#,
    )
    .expect("journal");
    drop(open);
    assert_eq!(stage_of(&dir, "chat-a", "c1"), Some(Stage::Unknown));
    let listed = unresolved(&dir, "chat-a");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].tool, "type");
    assert_eq!(listed[0].stage, Stage::Unknown);
}

#[test]
fn resume_lists_unknown_and_the_note_never_repeats_them() {
    let dir = scratch("resume");
    let open = begin(&dir, "chat-a", "c9", "click", r#"{"x":4,"y":5}"#).expect("journal");
    drop(open);
    let listed = unresolved(&dir, "chat-a");
    assert_eq!(listed.len(), 1);
    let note = reconcile_note(&listed);
    assert!(note.contains(RECONCILE_HEAD), "{note}");
    assert!(note.contains("click"), "{note}");
    assert!(note.contains(RECONCILE_TAIL), "{note}");
    mark_reconciled(&dir, "chat-a");
    assert!(unresolved(&dir, "chat-a").is_empty());
    assert_eq!(stage_of(&dir, "chat-a", "c9"), Some(Stage::Reconciled));
}

#[test]
fn an_intentional_repeat_in_a_live_run_is_never_blocked() {
    let dir = scratch("repeat");
    let args = r#"{"x":10,"y":20}"#;
    let first = begin(&dir, "chat-a", "c1", "click", args).expect("first");
    first.settle(&ToolOutput::ok("click ok"));
    let second = begin(&dir, "chat-a", "c2", "click", args).expect("second");
    second.settle(&ToolOutput::ok("click ok"));
    assert_eq!(stage_of(&dir, "chat-a", "c1"), Some(Stage::Confirmed));
    assert_eq!(stage_of(&dir, "chat-a", "c2"), Some(Stage::Confirmed));
    assert_ne!(call_key("chat-a", "c1"), call_key("chat-a", "c2"));
    assert_eq!(
        call_key("chat-a", "c1"),
        call_key("chat-a", "c1"),
        "the key is the call id, not the click point"
    );
}

#[test]
fn the_journal_never_stores_typed_text() {
    let dir = scratch("typed");
    let secret = "hunter2-typed-value-journal";
    let open = begin(
        &dir,
        "chat-a",
        "c-type",
        "type",
        &format!(r#"{{"text":"{secret}"}}"#),
    )
    .expect("journal");
    open.settle(&ToolOutput::ok("typed"));
    let stored = journal_file_text(&dir);
    assert!(!stored.contains(secret), "{stored}");
    assert!(stored.contains("type"), "{stored}");
}

#[test]
fn a_browser_click_is_journaled_and_a_snapshot_is_not() {
    assert!(mutating("playwright__browser_click", r#"{"ref":"e1"}"#));
    assert!(mutating(
        "use_tool",
        r#"{"name":"playwright__browser_navigate","arguments":{"url":"https://example.com"}}"#
    ));
    assert!(!mutating("browser_snapshot", "{}"));
    assert!(!mutating("screenshot", "{}"));
    assert!(!mutating("scroll", r#"{"dy":1}"#));
}

#[test]
fn a_timeout_settles_unknown() {
    let dir = scratch("timeout");
    let open = begin(&dir, "chat-a", "c1", "browser_click", "{}").expect("journal");
    let mut out = ToolOutput::err("MCP server `playwright` timed out");
    out.error_kind = Some(ToolErrorKind::Timeout);
    open.settle(&out);
    assert_eq!(stage_of(&dir, "chat-a", "c1"), Some(Stage::Unknown));
}
