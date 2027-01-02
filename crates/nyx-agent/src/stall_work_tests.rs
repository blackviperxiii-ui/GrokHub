//! Steady work and the working voice in a bound project chat, driven through
//! `NativeEngine`.

use serde_json::json;

use super::*;
use crate::compact::reads_tests::{call, read, reply, text_of, Chat, FINAL};
use crate::{Engine, ResponsesRequest, TurnOutput};

const ASK: &str = "The Add function returns the wrong value, please correct it";

fn todo(id: &str, status: &str) -> TurnOutput {
    call(
        id,
        "todo_write",
        json!({"todos": [{"id": "1", "content": "look through the handlers", "status": status,
            "findings": ["read every handler"]}]}),
    )
}

fn files(n: usize) -> Vec<(String, String)> {
    (0..n)
        .map(|i| (format!("f{i}.txt"), format!("handler number {i}\n")))
        .collect()
}

fn chat_with(name: &str, files: &[(String, String)]) -> Chat {
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    Chat::new(name, &refs)
}

/// One user turn: its stop reason and the text it showed.
fn run(chat: &mut Chat, ask: &str) -> (String, String) {
    let (mut stop, mut shown) = (String::new(), String::new());
    chat.engine
        .prompt(ask, None, &mut |event| match event {
            nyx_core::wire::AcpEvent::Done { stop_reason, .. } => stop = stop_reason,
            nyx_core::wire::AcpEvent::Text(text) => shown.push_str(&text),
            _ => {}
        })
        .unwrap();
    (stop, shown)
}

fn first(chat: &Chat) -> ResponsesRequest {
    chat.model.seen.lock().unwrap()[0].clone()
}

fn tool_names(req: &ResponsesRequest) -> Vec<String> {
    req.tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn sixty_distinct_reads_under_one_open_todo_reach_the_reply() {
    let files = files(60);
    let mut chat = chat_with("work-reads", &files);
    chat.then(todo("t1", "in_progress"));
    for (i, (path, _)) in files.iter().enumerate() {
        chat.then(read(&format!("r{i}"), path));
    }
    chat.then(todo("t2", "completed"));
    let (stop, shown) = run(&mut chat, ASK);
    assert_eq!(stop, "end_turn", "{shown}");
    assert!(shown.contains(FINAL), "{shown}");
    assert_eq!(chat.out("r59").trim(), "1|handler number 59");
    let seen = chat.model.seen.lock().unwrap();
    assert_eq!(seen.len(), 63);
    assert!(!text_of(&seen[62]).contains("Stall recovery"));
}

#[test]
fn twelve_identical_calls_still_stop() {
    let mut chat = chat_with("work-same", &files(1));
    chat.then(todo("t1", "in_progress"));
    for i in 0..20 {
        chat.then(read(&format!("r{i}"), "f0.txt"));
    }
    let (_, shown) = run(&mut chat, ASK);
    let calls = chat.model.seen.lock().unwrap().len();
    assert!(calls <= 13, "{calls} calls");
    assert!(!shown.contains(FINAL), "{shown}");
    assert!(
        shown.contains("I stopped because I kept repeating the same already-fetched read"),
        "{shown}"
    );
}

#[test]
fn an_identical_command_under_an_open_todo_still_stops() {
    let mut chat = chat_with("work-same-run", &files(1));
    chat.then(todo("t1", "in_progress"));
    for i in 0..30 {
        chat.then(call(
            &format!("c{i}"),
            "run_terminal_command",
            json!({"command": "touch same.out", "description": "touch a file"}),
        ));
    }
    let (_, shown) = run(&mut chat, ASK);
    let calls = chat.model.seen.lock().unwrap().len();
    assert!(calls <= 27, "{calls} calls: {shown}");
    assert!(shown.contains("I hit a wall on that step"), "{shown}");
}

#[test]
fn idle_rounds_under_an_open_todo_still_count() {
    let mut chat = chat_with("work-idle", &[]);
    for i in 0..8 {
        std::fs::create_dir(chat.ws.join(format!("p{i}"))).unwrap();
    }
    chat.then(todo("t1", "in_progress"));
    for i in 0..8 {
        chat.then(call(
            &format!("l{i}"),
            "list_dir",
            json!({"path": format!("p{i}")}),
        ));
    }
    chat.then(todo("t2", "completed"));
    chat.ask(ASK);
    let seen = chat.model.seen.lock().unwrap();
    let text = text_of(&seen[10]);
    assert!(
        text.contains("6 rounds with 1 open todo(s) and no completed progress"),
        "{text}"
    );
}

#[test]
fn a_stalled_project_chat_gets_the_coding_redirect() {
    let mut chat = chat_with("work-redirect", &[]);
    for i in 0..8 {
        std::fs::create_dir(chat.ws.join(format!("p{i}"))).unwrap();
        chat.then(call(
            &format!("l{i}"),
            "list_dir",
            json!({"path": format!("p{i}")}),
        ));
    }
    chat.ask(ASK);
    let seen = chat.model.seen.lock().unwrap();
    let text = text_of(&seen[8]);
    assert!(
        text.contains("Redirect: the last several steps did no new work"),
        "{text}"
    );
    assert!(
        text.contains("read the error and the code around it"),
        "{text}"
    );
    assert!(!text.contains("updater"), "{text}");
}

#[test]
fn an_explain_ask_keeps_every_tool_and_gets_no_talk_cue() {
    let mut chat = chat_with("work-explain", &files(1));
    chat.then(read("r1", "f0.txt"));
    chat.ask("Explain how this codebase is structured");
    let req = first(&chat);
    let names = tool_names(&req);
    for tool in [
        "read_file",
        "grep",
        "write",
        "search_replace",
        "run_terminal_command",
    ] {
        assert!(
            names.iter().any(|n| n == tool),
            "{tool} missing from {names:?}"
        );
    }
    assert_eq!(
        crate::tools::talk::profile(&chat.id),
        crate::tools::talk::Profile::Full
    );
    assert!(!text_of(&req).contains("Talk like a person this turn"));
}

#[test]
fn a_repair_ask_gets_no_mood_cue_and_is_told_to_fix_forward() {
    let mut chat = chat_with("work-repair", &files(1));
    chat.then(read("r1", "f0.txt"));
    chat.then(reply(FINAL));
    chat.ask("Run the tests and tell me what fails");
    let text = text_of(&first(&chat));
    assert!(
        text.contains("Steps for this turn: Code changes."),
        "{text}"
    );
    assert!(!text.contains("they sound stressed"), "{text}");
    assert!(
        text.contains(
            "Undo: If a change breaks the build or tests, read the error and fix it forward first."
        ),
        "{text}"
    );
}

#[test]
fn only_new_work_holds_the_todo_counter() {
    let mut tracker = StallTracker::default();
    let mut n = 0;
    // `rounds` rounds of one call each; the recovery steps they drew.
    let mut rounds = |rounds: u32, did: Did, out: &str, compactions: u32| {
        let mut steps = Vec::new();
        for _ in 0..rounds {
            n += 1;
            let args = match did {
                Did::Worked => "same".to_string(),
                _ => n.to_string(),
            };
            tracker.note_call("tool", &args, did, &ToolOutput::ok(out));
            steps.extend(tracker.note_working_round_todos(compactions, 1, 0));
        }
        steps
    };
    for i in 0..30 {
        assert_eq!(rounds(1, Did::Looked, &format!("body {i}"), 0), []);
        assert_eq!(rounds(1, Did::Waited, "still running", 0), []);
    }
    assert_eq!(rounds(5, Did::Looked, "body 0", 0), []);
    assert_eq!(
        rounds(1, Did::Looked, "body 0", 0),
        [RecoveryStep::RetryWithHint(
            "Stall recovery (1/5 retry with hint): 6 rounds with 1 open todo(s) and no completed progress. Adjust parameters or arguments instead of repeating the same call.".into()
        )]
    );
    // After a compaction the same read is new again.
    assert_eq!(rounds(5, Did::Looked, "body 1", 0), []);
    assert_eq!(rounds(6, Did::Looked, "body 1", 1), []);
    // The same run with the same result is not.
    assert_eq!(rounds(6, Did::Worked, "ok", 1), []);
    assert_eq!(rounds(1, Did::Worked, "ok", 1).len(), 1);
}

#[test]
fn a_registered_voice_adds_no_mood_line_in_a_project_chat() {
    let mut chat = chat_with("work-voice", &files(1));
    crate::voice_session::register(
        &chat.id,
        crate::voice_session::VoiceConfig {
            home: nyx_core::personality::nyx(),
            adult: None,
            utc_offset_min: 0,
        },
    );
    chat.then(read("r1", "f0.txt"));
    chat.ask("I'm so tired of my pc crashing, fix the bug in the handler");
    let text = text_of(&first(&chat));
    assert!(text.contains("Stay in voice: Nyx."), "{text}");
    assert!(!text.contains("They sound low or unwell"), "{text}");
    assert!(!text.contains("Talk like a person this turn"), "{text}");
    crate::voice_session::forget(&chat.id);
}

#[test]
fn an_early_code_explore_answer_is_asked_again() {
    use crate::code_graph;
    let mut files: Vec<(String, String)> = (0..80)
        .map(|i| {
            (
                format!("m{i:02}.rs"),
                format!("pub fn part{i}() -> u32 {{\n    part{}() + 1\n}}\n", i + 1),
            )
        })
        .collect();
    files.push(("zz.rs".into(), "pub fn alpha() -> u32 {\n    7\n}\n".into()));
    let mut chat = chat_with("work-index", &files);
    crate::tools::registry::set_enabled_for_tests(Some(true));
    let (ws, cfg) = (chat.ws.clone(), chat.cfg.clone());
    code_graph::hold_index(&ws, &cfg, 1);
    code_graph::warm_up(&ws, &cfg);
    code_graph::wait_index_held(&ws, &cfg);
    let ask = |id: &str| call(id, "code_explore", json!({"query": "part70"}));
    chat.then(ask("e1"));
    chat.then(ask("e2"));
    chat.then_with(move |_| {
        code_graph::release_index(&ws, &cfg);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while code_graph::is_indexing(&ws, &cfg) {
            assert!(std::time::Instant::now() < until, "indexing never finished");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        ask("e3")
    });
    chat.then(ask("e4"));
    chat.ask("Inspect the source files in this project and explain the part70 function");
    crate::tools::registry::set_enabled_for_tests(None);
    for id in ["e1", "e2"] {
        assert!(
            chat.out(id)
                .starts_with("Index: 24 of 81 files covered (29%)"),
            "{}",
            chat.out(id)
        );
    }
    let full = chat.out("e3");
    assert!(
        full.starts_with("Sync: indexed 81, changed 0, removed 0\n"),
        "{full}"
    );
    assert!(full.contains("m69.rs:2  part69  part70() + 1"), "{full}");
    let again = chat.out("e4");
    assert!(again.contains("Already fetched"), "{again}");
}
