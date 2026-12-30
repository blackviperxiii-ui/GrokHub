use super::*;
use crate::gate::{Gate, PermMode};

fn everything() -> Gate {
    Gate {
        mode: PermMode::Always,
        readonly_session: false,
        attended: true,
        desktop: true,
    }
}

/// What the app offers `session`, as a step to any other model gets it.
fn offered(session: &str) -> Vec<Value> {
    registry::bind_session(session);
    registry::begin_turn(session);
    registry::ensure_pinned_tools(session);
    crate::tools::schemas_for(&everything())
}

fn names(tools: &[Value]) -> Vec<&str> {
    let mut all: Vec<&str> = tools.iter().map(name).collect();
    all.sort_unstable();
    all
}

fn slimmed(session: &str, class: &str, ask: &str, used: &[&str]) -> Vec<Value> {
    let mut tools = offered(session);
    let step = Step {
        session,
        class,
        ask,
        used,
    };
    slim(&mut tools, &step);
    tools
}

fn tool<'a>(tools: &'a [Value], n: &str) -> &'a Value {
    tools.iter().find(|t| name(t) == n).unwrap()
}

/// Tokens of the definitions, at four bytes each.
fn tokens(tools: &[Value]) -> usize {
    tools.iter().map(|t| t.to_string().len()).sum::<usize>() / 4
}

const CHAT: &str = "chat:default";
const CODE: &str = "code:multi-file";

#[test]
fn chat_sends_search_and_recall_only() {
    let tools = slimmed("free-modes-chat", CHAT, "what is a monad?", &[]);
    assert_eq!(
        names(&tools),
        [
            "load_tool_schema",
            "recall_memory",
            "tool_search",
            "web_search"
        ]
    );
}

#[test]
fn coding_sends_files_search_edit_and_shell() {
    let tools = slimmed("free-modes-code", CODE, "add a retry", &[]);
    assert_eq!(
        names(&tools),
        [
            "get_command_or_subagent_output",
            "glob",
            "grep",
            "list_dir",
            "load_tool_schema",
            "read_file",
            "run_terminal_command",
            "search_replace",
            "skill",
            "todo_write",
            "tool_search",
            "web_search",
            "write",
        ]
    );
}

#[test]
fn print_lab_sends_its_print_tools() {
    let tools = slimmed("shell-printlab-free-1", CHAT, "how is it?", &[]);
    assert_eq!(
        names(&tools),
        [
            "blender_inspect_scene",
            "cad_compile",
            "cad_gen3d",
            "cad_repair_export",
            "cad_status",
            "list_dir",
            "load_tool_schema",
            "print3d_add",
            "print3d_inspect",
            "print3d_ledger_read",
            "print3d_ledger_write",
            "print3d_printers",
            "print3d_profiles",
            "print3d_repair",
            "print3d_slice",
            "print3d_tune",
            "print_lab_models",
            "read_file",
            "tool_search",
            "web_search",
        ]
    );
}

/// The saving in each mode. Run with `--nocapture` for the exact counts.
#[test]
fn a_free_request_spends_far_fewer_tokens_on_tools() {
    for (session, class, most) in [
        ("free-modes-size-chat", CHAT, 20),
        ("free-modes-size-code", CODE, 40),
        ("shell-printlab-free-size", CHAT, 55),
    ] {
        let before = tokens(&offered(session));
        let after = tokens(&slimmed(session, class, "hello", &[]));
        println!("{session}: {before} -> {after} tokens");
        assert!(
            after * 100 <= before * most,
            "{session}: {before} -> {after}"
        );
    }
}

#[test]
fn an_ask_or_an_attached_file_brings_its_group() {
    let print = slimmed("free-ask-print", CHAT, "Is my 3D printer idle?", &[]);
    // The printing tools are deferred in plain chat: a search finds them.
    let index = tool(&print, TOOL_SEARCH)["description"].as_str().unwrap();
    assert!(index.contains("print3d_printers"), "{index}");

    let file = "what does it say?\n\n--- Attached context ---\n### file:notes.md\nhello";
    let tools = slimmed("free-ask-file", CHAT, file, &[]);
    assert!(names(&tools).contains(&"read_file"));
    assert!(!names(&tools).contains(&"run_terminal_command"));

    let tools = slimmed("free-ask-shell", CHAT, "install ripgrep please", &[]);
    assert!(names(&tools).contains(&"run_terminal_command"));
}

#[test]
fn a_tool_the_turn_used_stays() {
    let tools = slimmed("free-used", CHAT, "go on", &["pulse_read"]);
    assert!(names(&tools).contains(&"pulse_read"));
}

#[test]
fn every_tool_held_back_is_named_by_search_and_comes_once_loaded() {
    let session = "free-held";
    let before = offered(session);
    let tools = slimmed(session, CHAT, "what is a monad?", &[]);
    let index = tool(&tools, TOOL_SEARCH)["description"].as_str().unwrap();
    let held: Vec<&str> = names(&before)
        .into_iter()
        .filter(|n| !names(&tools).contains(n))
        .collect();
    assert_eq!(held.len(), 26);
    for n in held {
        assert!(index.contains(n), "{n} is not in the index");
        let hits = registry::run_tool_search(&serde_json::json!({"query": n}));
        assert!(hits.text.contains(n), "{n}: {}", hits.text);
        let loaded = registry::run_load_tool_schema(&serde_json::json!({"name": n}));
        assert!(!loaded.failed, "{n}: {}", loaded.text);
        assert!(loaded.text.contains("parameters"), "{n}: {}", loaded.text);
        let step = Step {
            session,
            class: CHAT,
            ask: "what is a monad?",
            used: &[],
        };
        let mut again = crate::tools::schemas_for(&everything());
        slim(&mut again, &step);
        assert!(names(&again).contains(&n), "{n} didn't come back");
    }
}

#[test]
fn descriptions_are_a_sentence_and_what_a_call_needs_stays() {
    let before = offered("free-short");
    let tools = slimmed("free-short", CODE, "add a retry", &[]);
    for t in &tools {
        let was = tool(&before, name(t));
        let shape = |t: &Value| {
            let mut p = t["parameters"].clone();
            drop_words(&mut p);
            p
        };
        assert_eq!(shape(t), shape(was), "{}", name(t));
    }
    let grep = tool(&tools, "grep");
    assert_eq!(
        grep["parameters"]["properties"]["output_mode"]["enum"],
        serde_json::json!(["content", "files", "count"])
    );
    let limit = &tool(&tools, "read_file")["parameters"]["properties"]["limit"];
    assert_eq!(
        limit["description"],
        "How many lines to return. Default 2000, max 5000."
    );
}

/// `schema` without its descriptions.
fn drop_words(schema: &mut Value) {
    match schema {
        Value::Object(fields) => {
            if fields.get("description").is_some_and(Value::is_string) {
                fields.remove("description");
            }
            fields.values_mut().for_each(drop_words);
        }
        Value::Array(all) => all.iter_mut().for_each(drop_words),
        _ => {}
    }
}

#[test]
fn the_tools_keep_their_order_from_one_step_to_the_next() {
    let order = |ask| {
        let tools = slimmed("free-order", CODE, ask, &[]);
        tools
            .iter()
            .map(|t| name(t).to_string())
            .collect::<Vec<_>>()
    };
    let all: Vec<String> = offered("free-order")
        .iter()
        .map(|t| name(t).to_string())
        .collect();
    let first = order("add a retry");
    assert_eq!(first, order("and a test"));
    let mut as_offered = all;
    as_offered.retain(|n| first.contains(n));
    assert_eq!(first, as_offered);
}

#[test]
fn a_list_without_the_way_to_find_tools_is_left_whole() {
    let mut tools: Vec<Value> = offered("free-fixed")
        .into_iter()
        .filter(|t| name(t) != LOAD_TOOL_SCHEMA)
        .collect();
    let before = tools.len();
    slim(
        &mut tools,
        &Step {
            session: "free-fixed",
            class: CHAT,
            ask: "hi",
            used: &[],
        },
    );
    assert_eq!(tools.len(), before);
}

#[test]
fn a_sentence_ends_at_a_stop_before_a_capital() {
    let all: Vec<&str> = sentences("Runs main.rs, e.g. now. Max 1.5 s. Then it ends").collect();
    assert_eq!(
        all,
        ["Runs main.rs, e.g. now.", "Max 1.5 s.", "Then it ends"]
    );
}
