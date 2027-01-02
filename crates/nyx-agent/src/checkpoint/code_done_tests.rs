use nyx_core::wire::PlanTrigger;
use serde_json::json;

use super::project_turn_tests::{fix, read, sh, Chat, FakeGo, GO_REPO, REPLY};
use crate::plan_run::PlanRunCtx;

const ASK: &str = "Fix the bug in a.go so the tests pass.";

fn done(chat: &Chat) -> Vec<String> {
    crate::checkpoint::turn_brief(&chat.id).unwrap().done
}

#[test]
fn a_verified_fix_ends_on_the_first_reply() {
    let _go = FakeGo::install("f1-online");
    let mut chat = Chat::project("f1-online", GO_REPO);
    let turn = chat.turn(ASK, vec![read("a.go"), fix(), sh("go test ./...")]);
    assert!(turn.outputs[2].contains("ok"), "{turn:?}");
    assert_eq!(
        std::fs::read_to_string(chat.ws.join("a.go")).unwrap(),
        "package ex\n\nfunc Add(a, b int) int { return a + b }\n"
    );
    assert_eq!(turn.calls, 4, "{turn:?}");
    assert_eq!(turn.notes, Vec::<String>::new());
    assert_eq!(turn.reply, REPLY);
    assert_eq!(turn.stop, "end_turn");
    assert_eq!(turn.findings, 0);
    let brief = crate::checkpoint::turn_brief(&chat.id).unwrap();
    assert_eq!(brief.intent, crate::brain::Intent::Repair);
    assert_eq!(brief.done, Vec::<String>::new());
}

#[test]
fn a_verified_fix_on_the_local_path_ends_on_the_first_reply() {
    let _go = FakeGo::install("f1-local");
    let mut chat = Chat::local("f1-local", GO_REPO);
    let turn = chat.turn(ASK, vec![read("a.go"), fix(), sh("go test ./...")]);
    assert!(turn.outputs[2].contains("ok"), "{turn:?}");
    assert_eq!(turn.calls, 4, "{turn:?}");
    assert_eq!(turn.notes, Vec::<String>::new());
    assert_eq!(turn.reply, REPLY);
    assert_eq!(turn.findings, 0);
}

#[test]
fn an_unchecked_edit_still_gets_a_nudge() {
    let mut chat = Chat::project(
        "f1-unchecked",
        &[(
            "a.go",
            "package ex\n\nfunc Add(a, b int) int { return a - b }\n",
        )],
    );
    let turn = chat.turn(ASK, vec![read("a.go"), fix()]);
    assert!(
        turn.noted("Not verified since your last change to a.go"),
        "{turn:?}"
    );
    assert!(!turn.noted("This ask is done only when"), "{turn:?}");
    assert!(!turn.noted("report_findings"), "{turn:?}");
    assert_eq!(turn.findings, 0);
}

#[test]
fn todos_the_model_wrote_still_bind() {
    let _go = FakeGo::install("f1-todos");
    let mut chat = Chat::project("f1-todos", GO_REPO);
    let todos = (
        "todo_write",
        json!({"todos": [{"id": "t1", "content": "Add a Sub function", "status": "in_progress"}]}),
    );
    let turn = chat.turn(ASK, vec![todos, fix(), sh("go test ./...")]);
    assert!(turn.noted("Add a Sub function"), "{turn:?}");
    assert!(!turn.noted("This ask is done only when"), "{turn:?}");
}

#[test]
fn a_plain_chat_repair_keeps_its_checklist() {
    let _go = FakeGo::install("f1-plain");
    let mut chat = Chat::plain("f1-plain", GO_REPO);
    let turn = chat.turn(ASK, vec![read("a.go"), fix(), sh("go test ./...")]);
    assert_eq!(
        done(&chat),
        ["it builds", "tests pass", "the error is gone"]
    );
    assert!(turn.noted("This ask is done only when"), "{turn:?}");
    assert!(turn.noted("End with the findings card"), "{turn:?}");
    assert_eq!(turn.findings, 1, "{turn:?}");
}

#[test]
fn board_cards_workflows_and_unattended_runs_keep_their_checklist() {
    let mut chat = Chat::project("f1-kept", GO_REPO);
    let kept = ["it builds", "tests pass", "the error is gone"];
    let look = |chat: &mut Chat, ask: &str| {
        chat.turn(ask, vec![read("a.go")]);
        done(chat)
    };
    assert_eq!(look(&mut chat, ASK), Vec::<String>::new());

    chat.engine
        .set_plan_ctx(PlanRunCtx::user(PlanTrigger::Composer).with_board_card("card-1"));
    assert_eq!(look(&mut chat, ASK), kept);

    chat.engine
        .set_plan_ctx(PlanRunCtx::user(PlanTrigger::Workflow));
    assert_eq!(look(&mut chat, ASK), kept);

    chat.engine
        .set_plan_ctx(PlanRunCtx::nyx(PlanTrigger::Background));
    assert_eq!(look(&mut chat, ASK), kept);

    chat.engine
        .set_plan_ctx(PlanRunCtx::user(PlanTrigger::Composer));
    assert_eq!(
        look(&mut chat, "work the card"),
        ["it builds", "tests pass"]
    );
    // Picking that work back up keeps its rules.
    assert_eq!(look(&mut chat, "continue"), ["it builds", "tests pass"]);
}
