//! Structured ToolOutput error kinds (AC-1, AC-3, AC-4).

use super::{
    classify_transport_err, retry_transient_once, ToolErrorKind, ToolOutput, TRANSIENT_TOOL_BACKOFF,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "gh-kind-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn read_missing_file_sets_not_found_kind() {
    let ws = scratch("read-miss");
    let out = super::read_file::run(
        &ws,
        None,
        &json!({"target_file": "no-such-file.txt"}),
    );
    assert!(out.failed, "{}", out.text);
    assert_eq!(out.error_kind, Some(ToolErrorKind::NotFound));
    assert!(
        out.text.starts_with("[not_found] "),
        "model prefix missing: {}",
        out.text
    );
    assert!(out.text.contains("no-such-file"), "{}", out.text);
}

#[test]
fn search_replace_missing_file_sets_not_found_kind() {
    let ws = scratch("edit-miss");
    let out = super::search_replace::run(
        &ws,
        None,
        &json!({
            "file_path": "gone.txt",
            "old_string": "a",
            "new_string": "b",
        }),
    );
    assert!(out.failed, "{}", out.text);
    assert_eq!(out.error_kind, Some(ToolErrorKind::NotFound));
    assert!(out.text.contains("file not found"), "{}", out.text);
}

#[test]
fn search_replace_stale_edit_sets_stale_kind() {
    let ws = scratch("edit-stale");
    let path = ws.join("note.txt");
    std::fs::write(&path, "one\n").unwrap();
    let _ = super::read_file::run(
        &ws,
        Some("chat-kind"),
        &json!({"target_file": "note.txt"}),
    );
    std::fs::write(&path, "two\n").unwrap();
    let out = super::search_replace::run(
        &ws,
        Some("chat-kind"),
        &json!({
            "file_path": "note.txt",
            "old_string": "one",
            "new_string": "ONE",
        }),
    );
    assert!(out.failed, "{}", out.text);
    assert_eq!(out.error_kind, Some(ToolErrorKind::StaleOrConflict));
    assert!(
        out.text.starts_with("[stale_or_conflict] "),
        "{}",
        out.text
    );
}

#[test]
fn shell_exit_127_sets_not_found_kind() {
    let out = super::shell::finish_for_test("exit 127", b"bash: ruff: command not found", true);
    assert!(out.failed);
    assert_eq!(out.error_kind, Some(ToolErrorKind::NotFound));
    assert!(out.text.contains("[not_found]"), "{}", out.text);
    assert!(out.text.contains("command not found"), "{}", out.text);
}

#[test]
fn shell_timeout_sets_timeout_kind() {
    let out = super::shell::finish_for_test("timed out after 1000ms", b"", true);
    assert!(out.failed);
    assert_eq!(out.error_kind, Some(ToolErrorKind::Timeout));
    assert!(out.text.starts_with("[timeout] "), "{}", out.text);
}

#[test]
fn transport_timeout_and_transient_classify() {
    let (kind, _) = classify_transport_err("fetch failed: timed out").unwrap();
    assert_eq!(kind, ToolErrorKind::Timeout);
    let (kind, _) = classify_transport_err("connection reset by peer").unwrap();
    assert_eq!(kind, ToolErrorKind::Transient);
    let (kind, _) = classify_transport_err("MCP server `box` stopped: HTTP 401").unwrap();
    assert_eq!(kind, ToolErrorKind::MissingCredential);
}

#[test]
fn plain_err_sets_no_kind_and_keeps_text() {
    let out = ToolOutput::err("schema mismatch: expected string");
    assert!(out.failed);
    assert_eq!(out.error_kind, None);
    assert_eq!(out.recovery_hint, None);
    assert_eq!(out.text, "schema mismatch: expected string");
}

#[test]
fn transient_is_retried_once_with_wait_deterministic_is_not() {
    let hits = AtomicUsize::new(0);
    let first = ToolOutput::err_kind(
        "flaky network",
        ToolErrorKind::Transient,
        "Wait briefly and retry once; then change approach if it fails again.",
    );
    let started = Instant::now();
    let (second, retried) = retry_transient_once(first, || {
        hits.fetch_add(1, Ordering::SeqCst);
        ToolOutput::ok("recovered")
    });
    assert!(retried);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(!second.failed);
    assert_eq!(second.text, "recovered");
    assert!(
        started.elapsed() >= TRANSIENT_TOOL_BACKOFF.saturating_sub(Duration::from_millis(5)),
        "expected a backoff wait, got {:?}",
        started.elapsed()
    );

    let hits2 = AtomicUsize::new(0);
    let det = ToolOutput::err_kind(
        "missing",
        ToolErrorKind::NotFound,
        "Check the path or create the file.",
    );
    let (same, retried) = retry_transient_once(det.clone(), || {
        hits2.fetch_add(1, Ordering::SeqCst);
        ToolOutput::ok("should not run")
    });
    assert!(!retried);
    assert_eq!(hits2.load(Ordering::SeqCst), 0);
    assert_eq!(same, det);
}

#[test]
fn fenced_shell_failure_keeps_its_hint_line_outside_the_fence() {
    let out = super::shell::finish_for_test("exit 127", b"bash: ruff: command not found", true);
    let fenced = super::shell::fence_network_for_test(&out);
    let first = fenced.lines().next().unwrap();
    assert!(first.starts_with("[not_found] "), "{fenced}");
    assert!(!first.contains("UNTRUSTED"), "{fenced}");
    let body_at = fenced.find("<<<UNTRUSTED").expect("body is fenced");
    assert!(fenced[body_at..].contains("command not found"), "{fenced}");
    assert!(!fenced[body_at..].contains("[not_found]"), "line repeated inside: {fenced}");
}

#[test]
fn fenced_success_is_fenced_whole() {
    let out = super::shell::finish_for_test("exit 0", b"downloaded 3 files", false);
    let fenced = super::shell::fence_network_for_test(&out);
    assert!(fenced.starts_with("<<<UNTRUSTED"), "{fenced}");
}

#[test]
fn error_line_goes_back_on_top_after_a_rewrite() {
    let mut out = ToolOutput::err_kind(
        "no such file",
        ToolErrorKind::NotFound,
        "Check the path with list_dir.",
    );
    out.text = "path rewritten by a later step".into();
    out.ensure_error_line();
    assert_eq!(
        out.text,
        "[not_found] Check the path with list_dir.\npath rewritten by a later step"
    );
    // Already on top: unchanged, never doubled.
    let before = out.text.clone();
    out.ensure_error_line();
    assert_eq!(out.text, before);
}

#[test]
fn success_and_plain_failures_get_no_error_line() {
    let mut ok = ToolOutput::ok("fine");
    ok.ensure_error_line();
    assert_eq!(ok.text, "fine");
    assert_eq!(ok.error_line(), None);
    let mut plain = ToolOutput::err("schema mismatch");
    plain.ensure_error_line();
    assert_eq!(plain.text, "schema mismatch");
}

#[test]
fn a_stale_refusal_is_still_read_as_one_under_its_kind_line() {
    let out = ToolOutput::err_kind(
        "a.txt changed since you last read it (the person, a helper or a command edited it). Nothing was changed: read it again with read_file, then edit what is there now.",
        ToolErrorKind::StaleOrConflict,
        "Read the file again with read_file, then edit what is there now.",
    );
    assert!(super::seen::is_refusal(&out.text), "{}", out.text);
    assert_eq!(
        super::without_error_line("[not_a_kind] x\nbody"),
        "[not_a_kind] x\nbody"
    );
}
