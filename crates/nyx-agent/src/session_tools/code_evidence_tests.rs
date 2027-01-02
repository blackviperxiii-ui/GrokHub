use serde_json::{json, Value};

use crate::checkpoint::project_turn_tests::{fix, read, sh, Chat, FakeGo, Step, GO_REPO};

const ASK: &str = "Fix the bug in a.go so the tests pass.";

fn todos(rows: Value) -> Step {
    ("todo_write", json!({ "todos": rows }))
}

fn close(ids: &[&str]) -> Step {
    let rows: Vec<Value> = ids
        .iter()
        .map(|id| json!({"id": id, "status": "completed", "findings": ["done"]}))
        .collect();
    ("todo_write", json!({"merge": true, "todos": rows}))
}

fn plan() -> Step {
    todos(json!([
        {"id": "1", "content": "Fix the operator", "status": "in_progress"},
        {"id": "2", "content": "Verify with the suite", "status": "pending"},
    ]))
}

fn live_row() -> Step {
    todos(json!([{
        "id": "1",
        "content": "Fix the bug in a.go so `go test ./...` passes.",
        "findings": ["Changed the return statement to a + b."],
        "how": "Identified the issue in the code, modified the function to correct the logic, and verified that the tests pass.",
        "kind": "update",
        "source": "Code change",
        "status": "completed"
    }]))
}

fn kind(chat: &Chat) -> Value {
    chat.offered("todo_write")["parameters"]["properties"]["todos"]["items"]["properties"]["kind"]
        .clone()
}

#[test]
fn project_chats_offer_connector_and_describe_each_kind() {
    let mut chat = Chat::project("f3-schema", GO_REPO);
    chat.turn(ASK, vec![]);
    let kind = kind(&chat);
    assert_eq!(
        kind["enum"],
        json!(["read", "write", "test", "connector", "text", "any"])
    );
    let about = kind["description"].as_str().unwrap();
    for k in [
        "read (",
        "write (",
        "test (",
        "connector (",
        "text (",
        "any (",
    ] {
        assert!(about.contains(k), "{about}");
    }
}

#[test]
fn an_update_todo_closes_after_an_edit() {
    let _go = FakeGo::install("f3-update");
    for local in [false, true] {
        let mut chat = if local {
            Chat::local("f3-update-local", GO_REPO)
        } else {
            Chat::project("f3-update", GO_REPO)
        };
        let turn = chat.turn(ASK, vec![fix(), sh("go test ./..."), live_row()]);
        assert!(turn.outputs[2].contains("[completed] 1"), "{turn:?}");
        assert_eq!(turn.calls, 4, "{turn:?}");
    }
}

#[test]
fn an_update_todo_for_an_outside_service_still_needs_a_connector() {
    let _go = FakeGo::install("f3-outside");
    let mut chat = Chat::project("f3-outside", GO_REPO);
    let row = todos(json!([{
        "id": "1", "content": "Update the Notion card", "kind": "update",
        "status": "completed", "findings": ["done"]
    }]));
    let turn = chat.turn(ASK, vec![fix(), sh("go test ./..."), row]);
    assert!(
        turn.outputs[2].contains("no successful external update call was recorded"),
        "{turn:?}"
    );
}

#[test]
fn edit_and_test_todos_close_together() {
    let _go = FakeGo::install("f3-batch");
    let mut chat = Chat::project("f3-batch", GO_REPO);
    let turn = chat.turn(
        ASK,
        vec![plan(), fix(), sh("go test ./..."), close(&["1", "2"])],
    );
    assert!(turn.outputs[3].contains("[completed] 1"), "{turn:?}");
    assert!(turn.outputs[3].contains("[completed] 2"), "{turn:?}");
    assert_eq!(turn.calls, 5, "{turn:?}");
}

#[test]
fn a_test_before_the_edit_leaves_its_todo_open() {
    let _go = FakeGo::install("f3-early");
    let good = [
        ("go.mod", GO_REPO[0].1),
        (
            "a.go",
            "package ex\n\nfunc Add(a, b int) int { return a + b }\n",
        ),
    ];
    let mut chat = Chat::project("f3-early", &good);
    let edit = (
        "search_replace",
        json!({"file_path": "a.go", "old_string": "a + b", "new_string": "b + a"}),
    );
    let turn = chat.turn(
        ASK,
        vec![plan(), sh("go test ./..."), edit, close(&["1", "2"])],
    );
    assert!(turn.outputs[3].contains("[completed] 1"), "{turn:?}");
    assert!(
        turn.outputs[3].contains("Step 2 (Verify with the suite) is still open"),
        "{turn:?}"
    );
}

#[test]
fn a_read_an_edit_and_a_test_close_in_work_order() {
    let _go = FakeGo::install("f3-order");
    let mut chat = Chat::project("f3-order", GO_REPO);
    let rows = todos(json!([
        {"id": "1", "content": "Inspect the operator", "status": "in_progress"},
        {"id": "2", "content": "Flip the sign", "status": "pending"},
        {"id": "3", "content": "Verify with the suite", "status": "pending"},
    ]));
    let turn = chat.turn(
        ASK,
        vec![
            rows,
            read("a.go"),
            fix(),
            sh("go test ./..."),
            close(&["1", "2", "3"]),
        ],
    );
    for id in ["1", "2", "3"] {
        assert!(
            turn.outputs[4].contains(&format!("[completed] {id}")),
            "{turn:?}"
        );
    }
}

#[test]
fn plain_chat_keeps_its_todo_rules() {
    let _go = FakeGo::install("f3-plain");
    let mut chat = Chat::plain("f3-plain", GO_REPO);
    let turn = chat.turn(ASK, vec![fix(), sh("go test ./..."), live_row()]);
    assert_eq!(
        kind(&chat)["enum"],
        json!(["read", "write", "test", "update", "text", "any"])
    );
    assert!(
        turn.outputs[2].contains("no successful external update call was recorded"),
        "{turn:?}"
    );
}
