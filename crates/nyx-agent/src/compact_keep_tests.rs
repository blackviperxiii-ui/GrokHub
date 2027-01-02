//! What a compaction in a bound project chat keeps, driven through
//! `NativeEngine`.

use std::sync::{Arc, Mutex};

use serde_json::json;

use super::reads_tests::{call, output, read, reply, text_of, Chat};
use super::*;

const ASK: &str = "The Add function returns the wrong value, please correct it. KEEPME";

fn filler(i: usize) -> String {
    (0..100)
        .map(|j| format!("line {i}-{j} {}\n", "abcdefghij".repeat(5)))
        .collect()
}

/// A chat with a 40k window whose compaction summaries say nothing.
fn chat(name: &str) -> (Chat, Arc<Mutex<usize>>) {
    let files: Vec<(String, String)> = (0..8).map(|i| (format!("f{i}.txt"), filler(i))).collect();
    let mut refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    refs.push(("small.txt", "small file body\n"));
    let mut chat = Chat::new(name, &refs);
    std::fs::write(
        chat.cfg.join(HISTORY_TRIM_CONFIG),
        "enabled = false\nage_out = false\n",
    )
    .unwrap();
    std::fs::write(chat.cfg.join(COMPACTION_CONFIG), "background = false\n").unwrap();
    chat.engine.set_context_length(40_000);
    let compactions = Arc::new(Mutex::new(0));
    let count = compactions.clone();
    chat.on_side(move |req| {
        let last = req.input.last().map(message_text).unwrap_or_default();
        if last.contains(LIKE_CHAT_NOTE) {
            *count.lock().unwrap() += 1;
            return reply("<summary></summary>");
        }
        reply("Summary: work in progress.")
    });
    (chat, compactions)
}

/// Reads enough to fill the window, then reports a full prompt.
fn fill(chat: &Chat) {
    for i in 0..7 {
        chat.then(read(&format!("f{i}"), &format!("f{i}.txt")));
    }
    let mut last = read("f7", "f7.txt");
    last.usage.input_tokens = 39_000;
    chat.then(last);
}

fn users(items: &[InputItem]) -> Vec<String> {
    items
        .iter()
        .filter(|item| matches!(item, InputItem::Message { role, .. } if role == "user"))
        .map(message_text)
        .collect()
}

#[test]
fn the_request_survives_compaction_behind_a_harness_note() {
    let (mut chat, compactions) = chat("keep-ask");
    chat.then(call(
        "t1",
        "todo_write",
        json!({"todos": [{"id": "1", "content": "update all files", "status": "in_progress"}]}),
    ));
    // The same failure twice earns a note from the stall guard.
    chat.then(read("m1", "missing.txt"));
    chat.then(read("m2", "missing.txt"));
    fill(&chat);
    chat.ask(ASK);
    assert_eq!(*compactions.lock().unwrap(), 1);
    let seen = chat.model.seen.lock().unwrap();
    let before = &seen[11].input;
    let note = before
        .iter()
        .rev()
        .find(|item| is_app_note(item))
        .unwrap_or_else(|| panic!("{:?}", users(before)));
    let after = &seen[12].input;
    assert!(after.iter().any(is_compaction_message));
    assert!(output(after, "f0").is_none(), "the old reads are folded");
    let asks: Vec<String> = users(after)
        .iter()
        .map(|text| crate::prefix_cache::visible_user_text(text).to_string())
        .filter(|text| text.contains("KEEPME"))
        .collect();
    assert_eq!(asks, [ASK]);
    assert!(after.contains(note), "{:?}", users(after));
}

#[test]
fn a_read_compaction_dropped_runs_again_once() {
    let (mut chat, compactions) = chat("keep-reread");
    fill(&chat);
    chat.then(read("kept", "f7.txt"));
    chat.then(read("again", "f0.txt"));
    chat.then(read("twice", "f0.txt"));
    chat.ask("The Add function returns the wrong value, please correct it");
    assert_eq!(*compactions.lock().unwrap(), 1);

    let hint = "Already fetched this turn — move to the next step.";
    assert!(chat.out("kept").starts_with(hint), "{}", chat.out("kept"));
    let again = chat.out("again");
    assert!(again.starts_with("1|line 0-0 abcdefghij"), "{again}");
    assert!(again.contains("|line 0-99 "), "{again}");
    assert!(chat.out("twice").starts_with(hint), "{}", chat.out("twice"));
    let seen = chat.model.seen.lock().unwrap();
    let compacted = text_of(&seen[8]);
    assert!(compacted.contains("<conversation_summary>"));
    assert!(!compacted.contains("Already fetched this turn:"));
}

#[test]
fn a_read_the_trim_pass_masked_runs_again() {
    let (mut chat, compactions) = chat("keep-masked");
    std::fs::write(
        chat.cfg.join(HISTORY_TRIM_CONFIG),
        "age_out = true\nkeep_recent_outputs = 1\n",
    )
    .unwrap();
    for i in 0..4 {
        let mut step = read(&format!("f{i}"), &format!("f{i}.txt"));
        if i == 3 {
            step.usage.input_tokens = 20_000;
        }
        chat.then(step);
    }
    chat.then(read("again", "f0.txt"));
    chat.ask("The Add function returns the wrong value, please correct it");
    assert_eq!(*compactions.lock().unwrap(), 0);
    assert!(chat.out("f0").starts_with("<tool_output_compact "));
    assert!(
        chat.out("again").starts_with("1|line 0-0 "),
        "{}",
        chat.out("again")
    );
}

fn msg(role: &str, text: &str) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

#[test]
fn notes_after_the_ask_follow_it_and_plain_chat_is_unchanged() {
    let chat = Chat::new("keep-tail", &[]);
    let stored = crate::prefix_cache::user_message_text("Steps for this turn.", "port the parser");
    let note = msg("user", &cabin_note_text("Keep going."));
    let pair = [
        InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
        },
        InputItem::FunctionCallOutput {
            call_id: "c1".into(),
            output: "1|x".into(),
        },
    ];
    let mut items = vec![msg("user", "older ask"), msg("assistant", "done")];
    items.push(msg("user", &stored));
    items.extend(pair.clone());
    items.push(note.clone());
    items.push(msg("assistant", "working"));
    let tail = |id: &str, items: &[InputItem]| {
        let out = build_compacted_history_for(id, items, "S", &[]);
        let at = out
            .iter()
            .position(|i| message_text(i).starts_with("<standing_rules>"))
            .unwrap();
        out[at + 1..].to_vec()
    };
    let mut want = vec![msg("user", &stored)];
    want.extend(pair.clone());
    want.push(note.clone());
    assert_eq!(tail(&chat.id, &items), want);
    assert_eq!(tail("plain-chat-keep", &items), std::slice::from_ref(&note));

    // A second compaction finds the same ask.
    let mut twice = build_compacted_history_for(&chat.id, &items, "S", &[]);
    twice.push(msg("user", &cabin_note_text("Still going.")));
    assert_eq!(tail(&chat.id, &twice)[0], msg("user", &stored));

    // The server path reaches back over the note to the ask.
    let mut server = vec![msg("user", "port the parser")];
    server.extend(pair.clone());
    server.push(note);
    assert_eq!(server_tail_start(&server), 3);
    assert_eq!(tail_start_for(&chat.id, &server), 0);

    // A tool's image is no ask either.
    let image = InputItem::Message {
        role: "user".into(),
        content: vec![
            ContentPart::InputText("image from read_file".into()),
            ContentPart::InputImage("data:image/png;base64,AA==".into()),
        ],
    };
    assert_eq!(coding_ask(&chat.id, &[server[0].clone(), image]), Some(0));
}

struct Server;

impl ModelClient for Server {
    fn stream(
        &self,
        _req: &ResponsesRequest,
        _cancel: &CancelToken,
        _sink: &mut dyn FnMut(crate::StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        panic!("the server path needs no summary")
    }

    fn compacts_server_side(&self) -> bool {
        true
    }

    fn compact(
        &self,
        _req: &CompactRequest,
        _cancel: &CancelToken,
    ) -> Option<Result<crate::client::CompactOutput, ClientError>> {
        Some(Ok(crate::client::CompactOutput {
            items: vec![InputItem::ServerCompaction {
                raw: r#"{"type":"compaction","id":"cmp_1"}"#.into(),
                digest: String::new(),
            }],
            usage: Usage::default(),
            dropped_message_count: 3,
        }))
    }
}

#[test]
fn server_compaction_keeps_an_ask_too_far_back_for_the_tail() {
    let chat = Chat::new("keep-server", &[]);
    let note = msg("user", &cabin_note_text("Keep going."));
    let mut items = vec![
        msg("user", "port the parser"),
        InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
        },
        InputItem::FunctionCallOutput {
            call_id: "c1".into(),
            output: "word ".repeat(8_000),
        },
        note.clone(),
    ];
    let done = compact_transcript(
        &Server,
        &CancelToken::new(),
        "grok-4.7",
        None,
        &chat.id,
        &mut items,
        &[],
        &[],
    )
    .unwrap();
    assert!(done.server.is_some());
    assert_eq!(
        items[items.len() - 2..],
        [msg("user", "port the parser"), note]
    );
}

#[test]
fn a_refused_repeat_never_replaces_the_result_it_points_to() {
    let chat = Chat::new("keep-repeat", &[]);
    std::fs::write(chat.cfg.join(HISTORY_TRIM_CONFIG), "age_out = false\n").unwrap();
    let mut items = Vec::new();
    for (id, body) in [("c1", "1|body"), ("c2", ALREADY_FETCHED_HINT)] {
        items.push(InputItem::FunctionCall {
            call_id: id.into(),
            name: "read_file".into(),
            arguments: r#"{"target_file":"a.rs"}"#.into(),
        });
        items.push(InputItem::FunctionCallOutput {
            call_id: id.into(),
            output: body.into(),
        });
        note_tool_result(&chat.id, id, "read_file", false);
    }
    assert_eq!(
        trim_pass(&mut items, 10, None, &chat.cfg, &chat.ws, &chat.id),
        0
    );
    assert_eq!(output(&items, "c1"), Some("1|body"));
}
