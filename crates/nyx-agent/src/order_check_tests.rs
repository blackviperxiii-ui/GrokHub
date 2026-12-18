use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::json;

use super::*;
use crate::client::{ClientError, ResponsesRequest, StreamEvent, TurnOutput};
use crate::InputItem;

/// A model that answers every judge call with `reply(req)` and keeps each
/// request it was sent.
struct Judge {
    reply: fn(&ResponsesRequest) -> String,
    seen: Mutex<Vec<ResponsesRequest>>,
}

impl ModelClient for Judge {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        _sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.seen.lock().unwrap().push(req.clone());
        Ok(TurnOutput {
            text: (self.reply)(req),
            ..Default::default()
        })
    }
}

fn judge(reply: fn(&ResponsesRequest) -> String) -> Judge {
    Judge {
        reply,
        seen: Mutex::new(Vec::new()),
    }
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gh-order-check-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir
}

fn order(acceptance: serde_json::Value) -> WorkOrder {
    crate::work_order::parse(&json!({
        "goal": "fix the parser",
        "acceptance": acceptance,
        "report": {"format": "markdown"},
        "target": {"writes": ["src"], "reads": []}
    }))
    .unwrap()
}

fn run_check(order: &WorkOrder, cwd: &Path, client: &Judge, said: &str) -> Checked {
    let github = crate::board_github::LiveGithub;
    let cancel = CancelToken::new();
    let ctx = Ctx {
        cwd,
        github: &github,
        client,
        model: "grok-4-fast",
        cancel: &cancel,
        conversation_id: "lead/helper-1",
    };
    check(order, &ctx, said, &mut Usage::default())
}

fn text_of(item: &InputItem) -> String {
    crate::compact::message_text(item)
}

#[test]
fn a_judge_check_sees_only_the_order_and_the_artifact() {
    let dir = scratch("judge-only");
    std::fs::write(dir.join("src/parse.rs"), "fn parse() {}\n").unwrap();
    let order = order(json!([{"kind": "judge", "ask": "The fix is minimal"}]));
    let client = judge(crate::judge::passing_verdict);
    let checked = run_check(&order, &dir, &client, "Fixed the parser.");
    assert!(checked.passed());
    let seen = client.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let req = &seen[0];
    assert!(req.tools.is_empty());
    assert_eq!(req.input.len(), 2);
    assert_eq!(
        text_of(&req.input[1]),
        format!(
            "{}\n\nCriteria:\n1. The fix is minimal\nArtifact:\nReport:\nFixed the parser.\n--- src/parse.rs\nfn parse() {{}}",
            order.render()
        )
    );
    drop(seen);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_judge_that_finds_the_work_short_fails_its_check() {
    let dir = scratch("judge-unmet");
    let order = order(json!([{"kind": "judge", "ask": "The fix is minimal"}]));
    let client = judge(|_| {
        json!({"criteria": [{"id": 1, "pass": false, "reason": "it rewrote the lexer"}]})
            .to_string()
    });
    let checked = run_check(&order, &dir, &client, "Fixed the parser.");
    assert!(!checked.passed());
    assert_eq!(
        checked.defects(),
        ["check failed: a reviewer agrees: The fix is minimal (it rewrote the lexer)"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_verified_row_is_not_verified_once_a_later_edit_changes_its_target() {
    let dir = scratch("stale");
    std::fs::write(dir.join("src/parse.rs"), "fn parse() {}\n").unwrap();
    let order = order(json!([{"kind": "command", "run": "true"}]));
    let client = judge(crate::judge::passing_verdict);
    let checked = run_check(&order, &dir, &client, "Fixed the parser.");
    assert!(checked.passed());
    let row = Row::new(&order, &dir, "done", true, Some(&checked));
    assert_eq!(row.banner_line(), None);

    let session = format!("stale-{}", std::process::id());
    record(&session, row.clone());
    assert_eq!(take_unverified(&session), Vec::<String>::new());

    record(&session, row);
    std::fs::write(dir.join("src/parse.rs"), "fn parse() { todo!() }\n").unwrap();
    assert_eq!(
        take_unverified(&session),
        ["NOT VERIFIED: fix the parser (src changed after its checks passed)"]
    );
    assert_eq!(take_unverified(&session), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_check_names_what_it_saw_and_the_ledger_stops_a_repeat() {
    let dir = scratch("send-back");
    let order = order(json!([{"kind": "command", "run": "echo 'parse.rs:3 expected ;'; exit 1"}]));
    let client = judge(crate::judge::passing_verdict);
    let checked = run_check(&order, &dir, &client, "Fixed the parser.");
    assert_eq!(
        checked.failures(),
        ["`echo 'parse.rs:3 expected ;'; exit 1` exits 0: exit 1\nparse.rs:3 expected ;"]
    );
    let mut ledger = nyx_core::defect_ledger::DefectLedger::default();
    let first = ledger.observe(&checked.failures().join("\n"), 0);
    assert!(first.remaining.iter().all(|(_, times)| *times == 1));
    let note = checked.send_back_note(&first);
    assert!(note.starts_with(
        "These acceptance checks of the work order failed:\n- `echo 'parse.rs:3 expected ;'; exit 1` exits 0: exit 1\nparse.rs:3 expected ;\n"
    ), "{note}");
    assert!(note.ends_with("\nFix them and finish the order."), "{note}");
    let again = ledger.observe(&checked.failures().join("\n"), 0);
    assert!(again.remaining.iter().any(|(_, times)| *times >= 2));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rows_version_covers_its_files_and_any_missing_target() {
    let dir = scratch("version");
    std::fs::write(dir.join("src/a.rs"), "a").unwrap();
    let writes = vec!["src".to_string()];
    let first = paths_version(&dir, &writes).unwrap();
    assert_eq!(paths_version(&dir, &writes).unwrap(), first);
    std::fs::write(dir.join("src/a.rs"), "b").unwrap();
    assert_ne!(paths_version(&dir, &writes).unwrap(), first);
    assert_eq!(paths_version(&dir, &[]), None);
    let gone = vec!["docs".to_string()];
    let missing = paths_version(&dir, &gone).unwrap();
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    assert_ne!(paths_version(&dir, &gone).unwrap(), missing);
    let _ = std::fs::remove_dir_all(&dir);
}
