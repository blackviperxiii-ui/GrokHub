use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::*;
use crate::harness::safety_events::EVENTS_FILE;
use crate::harness::send_hold::HOLDS_DIR;
use crate::harness::{append_span, audit_file, search_spans, span_path, AccessMode, Audit, Span};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn step(chat: &str, claim: &str) -> Span {
    Span::soft_allow(
        chat,
        "click",
        "{}",
        "ok",
        claim,
        AccessMode::Supervised,
        "grok_build",
    )
    .in_turn(chat, 1)
}

/// One real span written for `chat`, padded to `len` bytes, last written `age` ago.
fn trace(dir: &Path, chat: &str, len: u64, age: Duration, now: SystemTime) {
    let path = append_span(dir, &step(chat, "click OK")).unwrap();
    let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
    if len > 0 {
        f.set_len(len).unwrap();
    }
    f.set_modified(now - age).unwrap();
}

fn none() -> HashSet<String> {
    HashSet::new()
}

#[test]
fn limits_are_thirty_days_and_one_gib() {
    assert_eq!(SPAN_KEEP_DAYS, 30);
    assert_eq!(SPAN_CAP_BYTES, 1_073_741_824);
    assert_eq!(SPAN_SWEEP_EVERY, Duration::from_secs(86_400));
}

#[test]
fn a_file_past_thirty_days_goes_and_a_newer_one_stays() {
    let dir = crate::harness::test_dir("span-ret-age");
    let now = SystemTime::now();
    trace(&dir, "chat-old", 0, 31 * DAY, now);
    trace(&dir, "chat-29", 0, 29 * DAY, now);

    let swept = sweep_spans(&dir, &none(), SPAN_KEEP_DAYS, SPAN_CAP_BYTES, now);

    assert_eq!(swept.removed, 1);
    assert!(!span_path(&dir, "chat-old").exists());
    assert!(span_path(&dir, "chat-29").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn over_the_cap_the_oldest_files_go_first_until_it_fits() {
    let dir = crate::harness::test_dir("span-ret-cap");
    let now = SystemTime::now();
    trace(&dir, "chat-a", 100, 3 * DAY, now);
    trace(&dir, "chat-b", 100, 2 * DAY, now);
    trace(&dir, "chat-c", 100, DAY, now);

    let swept = sweep_spans(&dir, &none(), SPAN_KEEP_DAYS, 150, now);

    assert_eq!(
        swept,
        SpanSweep {
            removed: 2,
            freed_bytes: 200,
            left_bytes: 100
        }
    );
    assert!(!span_path(&dir, "chat-a").exists());
    assert!(!span_path(&dir, "chat-b").exists());
    assert!(span_path(&dir, "chat-c").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_live_run_and_the_kept_traces_never_go() {
    let dir = crate::harness::test_dir("span-ret-live");
    let now = SystemTime::now();
    trace(&dir, "chat-live", 100, 90 * DAY, now);
    trace(&dir, PROACTIVE_TRACE, 100, 90 * DAY, now);
    trace(&dir, MODEL_TRACE, 100, 90 * DAY, now);
    trace(&dir, "chat-done", 100, 90 * DAY, now);
    let live: HashSet<String> = ["chat-live".to_string()].into();

    let swept = sweep_spans(&dir, &live, SPAN_KEEP_DAYS, 0, now);

    assert_eq!(swept.removed, 1);
    assert_eq!(swept.left_bytes, 100);
    assert!(span_path(&dir, "chat-live").exists());
    assert!(span_path(&dir, PROACTIVE_TRACE).exists());
    assert!(span_path(&dir, MODEL_TRACE).exists());
    assert!(!span_path(&dir, "chat-done").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn no_spans_folder_sweeps_nothing() {
    let dir = crate::harness::test_dir("span-ret-empty");
    let swept = sweep_spans(&dir, &none(), 0, 0, SystemTime::now());
    assert_eq!(swept, SpanSweep::default());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn search_and_audit_still_work_after_a_sweep() {
    let dir = crate::harness::test_dir("span-ret-readers");
    let now = SystemTime::now();
    trace(&dir, "chat-a", 0, 40 * DAY, now);
    trace(&dir, "chat-b", 0, DAY, now);
    sweep_spans(&dir, &none(), SPAN_KEEP_DAYS, SPAN_CAP_BYTES, now);

    let titles: HashMap<String, String> = [
        ("chat-a".to_string(), "Old chat".to_string()),
        ("chat-b".to_string(), "New chat".to_string()),
    ]
    .into();
    let found = search_spans(&dir, "click", &titles, &[]);
    let chats: Vec<&str> = found.hits.iter().map(|h| h.chat_id.as_str()).collect();
    assert_eq!(chats, vec!["chat-b"]);
    assert_eq!(found.files_read, 1);

    assert_eq!(audit_file(&dir, "chat-a", None), Ok(Audit::default()));
    assert_eq!(audit_file(&dir, "chat-b", None).unwrap().windows.len(), 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn remove_session_spans_takes_the_chat_file_and_is_quiet_without_one() {
    let dir = crate::harness::test_dir("span-ret-remove");
    let now = SystemTime::now();
    trace(&dir, "chat-x", 0, DAY, now);
    trace(&dir, PROACTIVE_TRACE, 0, DAY, now);

    assert_eq!(remove_session_spans(&dir, "chat-x"), Ok(()));
    assert!(!span_path(&dir, "chat-x").exists());
    assert_eq!(remove_session_spans(&dir, "chat-x"), Ok(()));
    assert_eq!(remove_session_spans(&dir, "never-had-spans"), Ok(()));
    assert_eq!(remove_session_spans(&dir, PROACTIVE_TRACE), Ok(()));
    assert!(span_path(&dir, PROACTIVE_TRACE).exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn safety_events_and_send_holds_outlive_the_sweep_and_a_chat_delete() {
    let dir = crate::harness::test_dir("span-ret-safety");
    let now = SystemTime::now();
    trace(&dir, "chat-s", 0, 90 * DAY, now);
    let events = dir.join(EVENTS_FILE);
    fs::write(&events, "{\"kind\":\"refused\"}\n").unwrap();
    let holds = dir.join(HOLDS_DIR);
    fs::create_dir_all(&holds).unwrap();
    let hold = holds.join("chat-s.json");
    fs::write(&hold, "{}").unwrap();
    for f in [&events, &hold] {
        fs::OpenOptions::new()
            .write(true)
            .open(f)
            .unwrap()
            .set_modified(now - 90 * DAY)
            .unwrap();
    }

    sweep_spans(&dir, &none(), SPAN_KEEP_DAYS, 0, now);
    remove_session_spans(&dir, "chat-s").unwrap();

    assert!(!span_path(&dir, "chat-s").exists());
    assert_eq!(
        fs::read_to_string(&events).unwrap(),
        "{\"kind\":\"refused\"}\n"
    );
    assert_eq!(fs::read_to_string(&hold).unwrap(), "{}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_kept_trace_past_the_cap_does_not_push_out_a_fresh_chat() {
    let dir = crate::harness::test_dir("span-ret-kept-cap");
    let now = SystemTime::now();
    trace(&dir, MODEL_TRACE, 500, 40 * DAY, now);
    trace(&dir, "chat-today", 100, Duration::ZERO, now);

    let swept = sweep_spans(&dir, &HashSet::new(), SPAN_KEEP_DAYS, 300, now);

    assert_eq!(
        swept,
        SpanSweep {
            removed: 0,
            freed_bytes: 0,
            left_bytes: 100
        }
    );
    assert!(span_path(&dir, MODEL_TRACE).exists());
    assert!(span_path(&dir, "chat-today").exists());
    let _ = fs::remove_dir_all(&dir);
}
