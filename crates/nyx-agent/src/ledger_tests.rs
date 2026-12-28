use super::*;
use crate::client::{ContentPart, InputItem};
use crate::session_tools::{invalidate_todos, set_todos_in_cache, todos_for};
use nyx_core::a2a::TaskState;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};

fn unique() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "gh-ledger-{tag}-{}-{}",
        std::process::id(),
        unique()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sid(tag: &str) -> String {
    format!("ledger{tag}{}{}", std::process::id(), unique())
}

fn order(title: &str, continues: &str) -> WorkOrder {
    crate::work_order::parse(&json!({
        "title": title,
        "goal": "Empty input parses to an empty list",
        "target": {"writes": ["src/parse.rs"]},
        "acceptance": [
            {"kind": "command", "run": "cargo test -p parse"},
            {"kind": "file", "path": "src/parse.rs"}
        ],
        "report": {"format": "plain"},
        "continue": continues
    }))
    .unwrap()
}

fn row(id: &str, content: &str, status: &str) -> TodoItem {
    TodoItem {
        id: id.into(),
        content: content.into(),
        status: status.into(),
        ..TodoItem::default()
    }
}

fn send(session: &str, order: &WorkOrder, worker: &str, rung: u8) -> Option<String> {
    dispatch(
        session,
        &Dispatch {
            order,
            worker,
            model: "grok-code-fast",
            rung: Some(rung),
        },
    )
}

fn end(session: &str, worker: &str, status: &str, report: &str, defects: &[String]) {
    land(
        session,
        &Landing {
            worker,
            status,
            report,
            defects,
            model: "grok-4.7",
            rung: Some(2),
        },
    );
}

#[test]
fn every_state_parses_to_one_name_and_one_a2a_state() {
    let table = [
        ("pending", "pending", TaskState::Submitted),
        ("in_progress", "in_progress", TaskState::Working),
        ("waiting_user", "waiting_user", TaskState::InputRequired),
        ("waiting_external", "waiting_external", TaskState::Working),
        ("completed", "completed", TaskState::Completed),
        ("done", "completed", TaskState::Completed),
        ("cancelled", "cancelled", TaskState::Canceled),
        ("canceled", "cancelled", TaskState::Canceled),
        ("failed", "failed", TaskState::Failed),
    ];
    for (raw, name, a2a) in table {
        let state = State::parse(raw).unwrap();
        assert_eq!(state.as_str(), name, "{raw}");
        assert_eq!(state.a2a(), a2a, "{raw}");
    }
    assert_eq!(State::parse("blocked"), None);
    let open: Vec<&str> = table
        .iter()
        .filter(|(raw, ..)| State::parse(raw).unwrap().is_open())
        .map(|(raw, ..)| *raw)
        .collect();
    assert_eq!(open, vec!["pending", "in_progress"]);
    let unfinished: Vec<&str> = table
        .iter()
        .filter(|(raw, ..)| State::parse(raw).unwrap().is_unfinished())
        .map(|(raw, ..)| *raw)
        .collect();
    assert_eq!(
        unfinished,
        vec!["pending", "in_progress", "waiting_user", "waiting_external"]
    );
}

#[test]
fn an_order_gets_its_row_before_the_helper_and_its_verdict_after() {
    let cfg = scratch("land");
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    let session = sid("land");
    let fix = order("Fix the parser", "");

    assert_eq!(send(&session, &fix, "t1", 1).as_deref(), Some("order-t1"));
    let rows = todos_for(&session);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].content, "Fix the parser");
    assert_eq!(rows[0].status, "in_progress");
    assert_eq!(rows[0].worker.as_deref(), Some("t1"));
    assert_eq!(
        rows[0].order.as_deref(),
        Some("Empty input parses to an empty list")
    );
    assert_eq!(rows[0].model.as_deref(), Some("grok-code-fast"));
    assert_eq!(rows[0].rung, Some(1));
    assert_eq!(
        rows[0].verification,
        Some(Verification {
            checks: vec![
                "`cargo test -p parse` exits 0".into(),
                "`src/parse.rs` exists".into()
            ],
            verdict: "pending".into(),
        })
    );
    // Sending the same helper again changes nothing.
    assert_eq!(send(&session, &fix, "t1", 1).as_deref(), Some("order-t1"));
    assert_eq!(todos_for(&session), rows);

    end(&session, "t1", "done", "Fixed parse.\nAdded a test.", &[]);
    invalidate_todos(&session);
    let landed = todos_for(&session);
    assert_eq!(landed[0].status, "completed");
    assert_eq!(landed[0].findings, vec!["Fixed parse. Added a test."]);
    assert_eq!(landed[0].model.as_deref(), Some("grok-4.7"));
    assert_eq!(landed[0].rung, Some(2));
    assert_eq!(landed[0].verification.as_ref().unwrap().verdict, "pass");
    // Landing the same report twice keeps one finding.
    end(&session, "t1", "done", "Fixed parse.\nAdded a test.", &[]);
    assert_eq!(todos_for(&session)[0].findings.len(), 1);
}

#[test]
fn a_report_that_fails_the_order_fails_its_row() {
    let cfg = scratch("fail");
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    let session = sid("fail");
    send(&session, &order("Fix the parser", ""), "t1", 3);
    end(
        &session,
        "t1",
        "done",
        "",
        &["the report is empty".to_string()],
    );
    let rows = todos_for(&session);
    assert_eq!(rows[0].status, "failed");
    assert_eq!(rows[0].findings, vec!["defect: the report is empty"]);
    assert_eq!(rows[0].verification.as_ref().unwrap().verdict, "fail");

    send(&session, &order("Ship docs", ""), "t2", 1);
    end(&session, "t2", "stopped", "", &[]);
    send(&session, &order("Write notes", ""), "t3", 1);
    end(&session, "t3", "partial", "Half done", &[]);
    let rows = todos_for(&session);
    assert_eq!(rows[1].status, "cancelled");
    assert_eq!(rows[2].status, "in_progress");
    assert_eq!(rows[2].verification.as_ref().unwrap().verdict, "incomplete");
}

#[test]
fn an_order_lands_on_the_plan_row_it_names_or_continues() {
    let cfg = scratch("attach");
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    let session = sid("attach");
    set_todos_in_cache(
        &session,
        vec![
            row("a", "Fix the parser", "pending"),
            row("b", "Ship docs", "pending"),
        ],
    );
    assert_eq!(
        send(&session, &order("Fix the parser", ""), "t1", 1).as_deref(),
        Some("a")
    );
    end(&session, "t1", "partial", "Half", &[]);
    // A later order that continues t1 picks the same row back up.
    assert_eq!(
        send(&session, &order("Finish the parser", "t1"), "t2", 1).as_deref(),
        Some("a")
    );
    let rows = todos_for(&session);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].worker.as_deref(), Some("t2"));
    assert_eq!(rows[0].findings, vec!["Half"]);
    assert_eq!(rows[1].worker, None);
}

#[test]
fn a_run_that_stopped_mid_turn_resumes_at_the_first_unfinished_row() {
    let cfg = scratch("crash");
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    let session = sid("crash");
    set_todos_in_cache(
        &session,
        vec![
            row("a", "Read the logs", "completed"),
            row("b", "Pick a color", "waiting_user"),
            row("c", "Patch the handler", "pending"),
        ],
    );
    send(&session, &order("Fix the parser", ""), "t1", 1);
    // Nothing on disk yet: no run stopped.
    assert_eq!(resume_note(&session), None);

    // The run marks its turn open, then the app dies before it closes.
    let user = InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText("fix it".into())],
    };
    crate::session::append_turn_progress(&session, "/tmp", "grok-4.7", &[user], &[], true).unwrap();
    invalidate_todos(&session);

    let restored = todos_for(&session);
    let states: Vec<(&str, &str)> = restored
        .iter()
        .map(|r| (r.id.as_str(), r.status.as_str()))
        .collect();
    assert_eq!(
        states,
        vec![
            ("a", "completed"),
            ("b", "waiting_user"),
            ("c", "pending"),
            ("order-t1", "in_progress")
        ]
    );
    assert_eq!(restored[3].worker.as_deref(), Some("t1"));
    let note = resume_note(&session).unwrap();
    assert_eq!(
        note,
        "The last run stopped before it finished (the app closed or the engine stopped). \
         Its work ledger is restored:\n\
         - [waiting_user] b: Pick a color\n\
         - [pending] c: Patch the handler\n\
         - [in_progress] order-t1: Fix the parser (its helper t1 stopped with the run; \
         send the order again with continue: t1)\n\
         Pick up at c: Patch the handler, unless the person's new message asks for something else."
    );
}

#[test]
fn mark_checking_sets_the_verdict_while_the_row_stays_in_progress() {
    let cfg = scratch("checking");
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    let session = sid("checking");
    send(&session, &order("Fix the parser", ""), "s1", 1);
    mark_checking(&session, "s1");
    let row = &todos_for(&session)[0];
    assert_eq!(row.status, "in_progress");
    assert_eq!(
        row.verification.as_ref().map(|v| v.verdict.as_str()),
        Some("checking")
    );
}

#[test]
fn a_stalled_landing_fails_with_failed_stalled_finding() {
    let cfg = scratch("stalled");
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    let session = sid("stalled");
    send(&session, &order("Fix the parser", ""), "s1", 1);
    end(
        &session,
        "s1",
        "failed:stalled",
        "got as far as the lexer",
        &[],
    );
    let row = &todos_for(&session)[0];
    assert_eq!(row.status, "failed");
    assert!(
        row.findings.iter().any(|f| f == "failed: stalled"),
        "{:?}",
        row.findings
    );
    assert_eq!(
        row.verification.as_ref().map(|v| v.verdict.as_str()),
        Some("fail")
    );
}

#[test]
fn compaction_keeps_every_ledger_row_and_drops_closed_plain_rows() {
    let cfg = scratch("compact");
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    let session = sid("compact");
    set_todos_in_cache(
        &session,
        vec![
            row("a", "Read the logs", "completed"),
            row("b", "Wait on the review", "waiting_external"),
        ],
    );
    send(&session, &order("Fix the parser", ""), "t1", 1);
    end(&session, "t1", "done", "Fixed parse.", &[]);
    let history = vec![InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText("fix it".into())],
    }];
    let blob = crate::compact::build_compacted_history_for(&session, &history, "summary", &[])
        .iter()
        .map(crate::compact::message_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(blob.contains("Work ledger:"), "{blob}");
    assert!(
        blob.contains("- [waiting_external] b: Wait on the review"),
        "{blob}"
    );
    assert!(
        blob.contains(
            "- [completed] order-t1: Fix the parser (helper t1, verdict pass) — found: Fixed parse."
        ),
        "{blob}"
    );
    assert!(!blob.contains("Read the logs"), "{blob}");
}
