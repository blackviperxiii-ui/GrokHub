use serde_json::json;

use super::project_turn_tests::{fix, read, sh, Chat, FakeGo, Step, GO_REPO, REPLY};
use super::{Fresh, Needs};
use crate::work::test_support::{git, git_repo};

const ASK: &str = "Fix the bug in a.go so the tests pass.";
const GOOD: &str = "package ex\n\nfunc Add(a, b int) int { return a + b }\n";

/// A shell line that rewrites `a.go` to return `expr`.
fn shell_edit(expr: &str) -> String {
    if cfg!(windows) {
        format!("(Get-Content a.go) -replace 'a . b', '{expr}' | Set-Content a.go")
    } else if cfg!(target_os = "macos") {
        format!("sed -i '' 's/a . b/{expr}/' a.go")
    } else {
        format!("sed -i 's/a . b/{expr}/' a.go")
    }
}

fn credited(tag: &str) -> Fresh {
    crate::code_guard::set_project_chat(tag, true);
    let plan = crate::plan_run::PlanRunCtx::user(nyx_core::wire::PlanTrigger::Composer);
    assert!(super::code_done::begin_turn(
        tag,
        &plan,
        &std::env::temp_dir(),
        ASK,
        false
    ));
    crate::code_guard::set_project_chat(tag, false);
    Fresh::for_conversation(tag)
}

fn unchecked(fresh: &mut Fresh, cmd: &str) -> Vec<(String, Needs)> {
    fresh.note("run_terminal_command", &json!({ "command": cmd }));
    fresh.unchecked().to_vec()
}

#[test]
fn a_passing_automatic_check_ends_the_turn() {
    let go = FakeGo::install("f4-auto");
    let mut chat = Chat::project("f4-auto", GO_REPO);
    let turn = chat.turn(ASK, vec![read("a.go"), fix()]);
    assert_eq!(go.runs().len(), 1, "{turn:?}");
    assert!(go.runs()[0].starts_with("test"), "{:?}", go.runs());
    assert_eq!(turn.calls, 3, "{turn:?}");
    assert_eq!(turn.notes, Vec::<String>::new());
    assert_eq!(turn.reply, REPLY);
}

#[test]
fn a_passing_automatic_check_closes_a_test_todo() {
    let _go = FakeGo::install("f4-todo");
    let mut chat = Chat::project("f4-todo", GO_REPO);
    let open = (
        "todo_write",
        json!({"todos": [{"id": "1", "content": "Run the tests", "kind": "test", "status": "in_progress"}]}),
    );
    let close = (
        "todo_write",
        json!({"merge": true, "todos": [{"id": "1", "status": "completed"}]}),
    );
    let turn = chat.turn(ASK, vec![open, fix(), ("", json!(null)), close]);
    assert!(turn.noted("Run the tests"), "{turn:?}");
    assert!(turn.outputs[2].contains("[completed] 1"), "{turn:?}");
}

fn order() -> Step {
    (
        "spawn_subagent",
        json!({
            "type": "general",
            "description": "Fix Add",
            "work_order": {
                "goal": "Fix Add so it adds",
                "acceptance": [{"kind": "command", "run": "go test ./..."}],
                "report": {"format": "markdown"},
                "target": {"writes": ["a.go"]}
            }
        }),
    )
}

#[test]
fn a_verified_work_order_ends_the_turn() {
    let go = FakeGo::install("f4-order");
    let mut chat = Chat::project("f4-order", GO_REPO);
    chat.helper(vec![fix()]);
    let close = (
        "todo_write",
        json!({"merge": true, "todos": [{"id": "t", "content": "tests pass", "status": "completed", "findings": ["tests passed"]}]}),
    );
    let turn = chat.turn(
        "Use a subagent to fix the bug in a.go so the tests pass.",
        vec![order(), close],
    );
    assert_eq!(
        std::fs::read_to_string(chat.ws.join("a.go")).unwrap(),
        GOOD,
        "{turn:?}"
    );
    assert_eq!(go.runs(), ["test ./..."], "{turn:?}");
    assert_eq!(chat.helper_calls(), 2, "{turn:?}");
    assert!(!turn.outputs[0].contains("unchecked:"), "{turn:?}");
    assert!(turn.outputs[1].contains("[completed] t"), "{turn:?}");
    assert_eq!(turn.calls, 3, "{turn:?}");
    assert_eq!(turn.reply, REPLY);
}

#[test]
fn a_commit_after_passing_tests_ends_cleanly() {
    let _go = FakeGo::install("f4-commit");
    let mut chat = Chat::project("f4-commit", GO_REPO);
    git_repo(&chat.ws);
    git(&chat.ws, &["add", "-A"]);
    git(&chat.ws, &["commit", "-m", "code"]);
    let turn = chat.turn(
        ASK,
        vec![
            fix(),
            sh("go test ./..."),
            sh("echo done > run.log"),
            sh("git add -A"),
            sh("git commit -m fix"),
            sh("git switch -c next"),
        ],
    );
    assert_eq!(
        git(&chat.ws, &["log", "-1", "--format=%s"]).trim(),
        "fix",
        "{turn:?}"
    );
    assert_eq!(turn.calls, 7, "{turn:?}");
    assert_eq!(turn.notes, Vec::<String>::new());
    assert_eq!(turn.reply, REPLY);
}

#[test]
fn a_breaking_shell_edit_triggers_a_check() {
    let go = FakeGo::install("f4-shell");
    let mut chat = Chat::project("f4-shell", &[GO_REPO[0], ("a.go", GOOD), GO_REPO[2]]);
    let turn = chat.turn(ASK, vec![sh(&shell_edit("a - b"))]);
    assert!(
        std::fs::read_to_string(chat.ws.join("a.go"))
            .unwrap()
            .contains("a - b"),
        "{turn:?}"
    );
    assert!(
        go.runs().first().is_some_and(|r| r.starts_with("test")),
        "{turn:?}"
    );
    assert!(turn.noted("Verification failed"), "{turn:?}");
}

#[test]
fn a_shell_edit_checked_in_the_same_line_runs_once() {
    let go = FakeGo::install("f4-line");
    let mut chat = Chat::project("f4-line", GO_REPO);
    let join = if cfg!(windows) { ";" } else { "&&" };
    let turn = chat.turn(
        ASK,
        vec![sh(&format!("{} {join} go test ./...", shell_edit("a + b")))],
    );
    assert_eq!(go.runs(), ["test ./..."], "{turn:?}");
    assert_eq!(turn.calls, 2, "{turn:?}");
}

#[test]
fn bookkeeping_and_scratch_writes_need_no_check() {
    let mut fresh = credited("f4-unit");
    for cmd in [
        "git add -A",
        "git -C sub commit -m fix",
        "git switch main",
        "git checkout -b topic",
        "chmod +x run.sh",
        "echo step0 > o0.log",
        "echo step0 >> logs/out.tmp",
        "go env | tee env.log",
        "cp a.go .tmp/a.go",
        "rm out.log",
    ] {
        assert_eq!(unchecked(&mut fresh, cmd), [], "{cmd}");
    }
    fresh.note("write", &json!({"path": "notes.log", "content": "x"}));
    assert_eq!(fresh.unchecked(), []);
    assert_eq!(
        unchecked(&mut fresh, "rm notes.md"),
        [("rm notes.md".to_string(), Needs::Look)]
    );
    let mut plain = Fresh::for_conversation("f4-unit-plain");
    assert_eq!(
        unchecked(&mut plain, "echo step0 > o0.log"),
        [("echo step0 > o0.log".to_string(), Needs::Look)]
    );
}

#[test]
fn the_temp_folder_is_scratch_only_outside_the_project() {
    let ws = std::env::temp_dir().join("f4-ws");
    let inside = ws.join("a.go").to_string_lossy().into_owned();
    let outside = std::env::temp_dir()
        .join("f4-other.txt")
        .to_string_lossy()
        .into_owned();
    assert!(!super::credit::scratch(&inside, Some(&ws)));
    assert!(super::credit::scratch(&outside, Some(&ws)));
}
