use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::Arc;

use super::*;
use crate::client::{CancelToken, ContentPart, InputItem, ResponsesRequest};
use crate::route::local::LocalRuntime;
use crate::route::local_http::HttpLocalRuntime;

/// A scripted llama-server. Past its script it answers "Done.".
pub(crate) struct FakeEngine {
    pub(crate) base: String,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl FakeEngine {
    pub(crate) fn start(script: Vec<(u16, String, &'static str)>) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let mut script = VecDeque::from(script);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                if reader.read_line(&mut first).unwrap_or(0) == 0 {
                    continue;
                }
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                let (status, reply, kind) = if first.starts_with("GET /props") {
                    let props = json!({
                        "default_generation_settings": {"n_ctx": 65_536},
                        "chat_template": "<|im_start|> <tool_call>",
                        "chat_template_caps": {
                            "supports_tools": true,
                            "supports_tool_calls": true,
                            "supports_system_role": true
                        }
                    });
                    (200, props.to_string(), "application/json")
                } else if first.starts_with("POST") {
                    log.lock()
                        .unwrap()
                        .push(serde_json::from_slice(&body).unwrap());
                    script.pop_front().unwrap_or_else(|| says("Done."))
                } else {
                    (404, "{}".into(), "application/json")
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        Self { base, seen }
    }

    pub(crate) fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

pub(crate) type Scripted = (u16, String, &'static str);

fn stream(delta: Value, finish: &str) -> Scripted {
    let chunk = json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        "usage": {"prompt_tokens": 100, "completion_tokens": 50}});
    (
        200,
        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        "text/event-stream",
    )
}

pub(crate) fn says(text: &str) -> Scripted {
    stream(json!({"content": text}), "stop")
}

fn call_delta(name: &str, arguments: &str) -> Value {
    json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function",
        "function": {"name": name, "arguments": arguments}}]})
}

pub(crate) fn calls(name: &str, arguments: &str) -> Scripted {
    stream(call_delta(name, arguments), "tool_calls")
}

pub(crate) fn cut_call(name: &str, arguments: &str) -> Scripted {
    stream(call_delta(name, arguments), "length")
}

fn tools() -> Vec<Value> {
    vec![
        json!({"type": "function", "name": "read_file", "description": "Read.",
        "parameters": {"type": "object", "properties": {
            "target_file": {"type": "string"},
            "limit": {"type": "integer"},
            "raw": {"type": "boolean"},
            "mode": {"type": "string", "enum": ["head", "tail"]},
            "tags": {"type": "array", "items": {"type": "string"}}
        }, "required": ["target_file"]}}),
        json!({"type": "function", "name": "write", "description": "Write.",
        "parameters": {"type": "object", "properties": {
            "path": {"type": "string"}, "content": {"type": "string"}
        }, "required": ["path", "content"]}}),
    ]
}

fn request(id: &str) -> ResponsesRequest {
    ResponsesRequest {
        model: "local:small".into(),
        effort: Some("low".into()),
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("Read notes.txt".into())],
        }],
        conversation_id: id.into(),
        tools: tools(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    }
}

fn run_as(
    model: &str,
    id: &str,
    script: Vec<Scripted>,
) -> (Result<TurnOutput, String>, Vec<Value>) {
    let engine = FakeEngine::start(script);
    let rt = HttpLocalRuntime::new(&engine.base, "t").with_model(model);
    let out = rt.chat_tools(&request(id), &CancelToken::new());
    (out, engine.seen())
}

fn run(id: &str, script: Vec<Scripted>) -> (TurnOutput, Vec<Value>) {
    let (out, seen) = run_as("local", id, script);
    (out.unwrap(), seen)
}

fn only(turn: &TurnOutput) -> (String, Value) {
    assert_eq!(turn.calls.len(), 1, "{turn:?}");
    let call = &turn.calls[0];
    (
        call.name.clone(),
        serde_json::from_str(&call.arguments).unwrap(),
    )
}

fn last_message(body: &Value) -> &Value {
    body["messages"].as_array().unwrap().last().unwrap()
}

fn constrained(body: &Value) -> bool {
    body.get("tools").is_none() && body["response_format"]["json_schema"]["name"] == "tool_calls"
}

const GOOD: &str = r#"{"target_file":"notes.txt"}"#;
const LISTED: &str = r#"{"calls":[{"name":"read_file","arguments":{"target_file":"notes.txt"}}]}"#;

fn good() -> (String, Value) {
    ("read_file".into(), json!({"target_file": "notes.txt"}))
}

#[test]
fn broken_json_is_mended_without_asking_again() {
    let want = (
        "write".to_string(),
        json!({"path": "a.txt", "content": "one\ntwo"}),
    );
    for bad in [
        r#"{'path': 'a.txt', 'content': 'one\ntwo',}"#,
        "{path: \"a.txt\" content: \"one\ntwo\"}",
        r#"{"path": "a.txt", "content": "one\ntwo""#,
        r#"{"path": "a.txt", "content": "one\ntwo"}}"#,
        r#""{\"path\": \"a.txt\", \"content\": \"one\\ntwo\"}""#,
    ] {
        let (turn, seen) = run("mend", vec![calls("write", bad)]);
        assert_eq!(only(&turn), want, "{bad}");
        assert_eq!(seen.len(), 1, "{bad}");
    }
    let written = "<tool_call>\n{'name': 'write', 'arguments': {'path': 'a.txt', 'content': 'one\\ntwo',}}\n</tool_call>";
    let (turn, seen) = run("mend", vec![says(written)]);
    assert_eq!(only(&turn), want);
    assert_eq!(seen.len(), 1);
}

#[test]
fn a_string_left_open_is_never_closed_by_guessing() {
    assert_eq!(mend(r#"{"command": "rm -rf /home/user/pro"#), None);
    assert_eq!(mend("I would rather not"), None);
    assert_eq!(mend(r#"{"a": 1} and then {"b": 2}"#), None);
    assert_eq!(
        mend(r#"{'re': '\d+', 'on': True, 'off': None, 'e': '\u00e9'}"#),
        Some(json!({"re": "\\d+", "on": true, "off": null, "e": "é"}))
    );
}

#[test]
fn wrong_names_and_stringified_values_fit_the_schema() {
    let (turn, seen) = run(
        "fit",
        vec![calls(
            "read_file",
            r#"{"file_path":"notes.txt","limit":"20","raw":"True","mode":"TAIL","tags":"[\"a\"]"}"#,
        )],
    );
    assert_eq!(
        only(&turn).1,
        json!({"target_file": "notes.txt", "limit": 20, "raw": true, "mode": "tail", "tags": ["a"]})
    );
    assert_eq!(seen.len(), 1);
    assert_eq!(take("fit"), Some(Outcome::Sound));

    let (turn, _) = run(
        "fit",
        vec![calls(
            "write",
            r#"{"arguments":{"filePath":"a","contents":"b"}}"#,
        )],
    );
    assert_eq!(only(&turn).1, json!({"path": "a", "content": "b"}));

    let (turn, _) = run(
        "fit",
        vec![says("<tool_call>{\"name\":\"write_file\",\"arguments\":{\"path\":\"a\",\"content\":\"b\"}}</tool_call>")],
    );
    assert_eq!(only(&turn).0, "write");

    // A call that fits is passed on byte for byte.
    let exact = r#"{ "target_file": "notes.txt", "limit": 3 }"#;
    let (turn, _) = run("fit", vec![calls("read_file", exact)]);
    assert_eq!(turn.calls[0].arguments, exact);
}

#[test]
fn a_misfit_is_asked_again_with_the_exact_error() {
    let (turn, seen) = run(
        "reask",
        vec![
            calls("read_file", r#"{"limit":5}"#),
            calls("read_file", GOOD),
        ],
    );
    assert_eq!(only(&turn), good());
    assert_eq!(seen.len(), 2);
    assert!(seen[1].get("tools").is_some());
    let note = last_message(&seen[1])["content"].as_str().unwrap();
    assert!(note.contains("read_file: missing target_file"), "{note}");
    assert!(note.contains(r#"{"limit":5}"#), "{note}");
    assert_eq!(turn.usage.output_tokens, 100);
}

#[test]
fn a_second_failure_is_retried_under_a_grammar() {
    let (turn, seen) = run(
        "grammar",
        vec![
            calls("read_file", r#"{"limit":5}"#),
            calls("read_file", r#"{"target_file":"a","limit":"many"}"#),
            says(LISTED),
        ],
    );
    assert_eq!(only(&turn), good());
    assert_eq!(seen.len(), 3);
    assert!(!constrained(&seen[1]));
    assert!(constrained(&seen[2]));
    let note = last_message(&seen[2])["content"].as_str().unwrap();
    assert!(note.contains("limit is not an integer"), "{note}");
    assert_eq!(take("grammar"), Some(Outcome::Sound));
}

#[test]
fn repair_stops_after_two_extra_generations() {
    let bad = || calls("read_file", r#"{"limit":5}"#);
    let listed_bad = r#"{"calls":[{"name":"read_file","arguments":{"limit":6}}]}"#;
    let (turn, seen) = run("spent", vec![bad(), bad(), says(listed_bad), bad()]);
    assert_eq!(seen.len(), 3);
    assert_eq!(only(&turn).1, json!({"limit": 6}));
    assert_eq!(take("spent"), Some(Outcome::Failed));
    assert_eq!(take("spent"), None);

    let broken = || says("<tool_call>{\"name\": \"read_file\", \"arguments\": ???}</tool_call>");
    let (out, seen) = run_as(
        "local",
        "spent",
        vec![broken(), broken(), broken(), broken()],
    );
    assert_eq!(seen.len(), 3);
    assert!(out
        .unwrap_err()
        .starts_with(local_harmony::UNREADABLE_TOOL_CALL));

    let refused = || {
        (
            500,
            r#"{"error":{"message":"Failed to parse tool call"}}"#.to_string(),
            "application/json",
        )
    };
    let (turn, seen) = run("spent", vec![refused(), refused(), says(LISTED)]);
    assert_eq!(only(&turn), good());
    assert!(constrained(&seen[2]));
}

#[test]
fn a_cut_call_is_carried_on_from_where_it_stopped() {
    let (turn, seen) = run(
        "cut",
        vec![
            cut_call("write", r#"{"path":"a.txt","content":"The quick bro"#),
            says(r#"wn fox."}}]}"#),
        ],
    );
    assert!(!turn.truncated);
    assert_eq!(turn.truncate_reason, None);
    assert_eq!(
        only(&turn).1,
        json!({"path": "a.txt", "content": "The quick brown fox."})
    );
    assert_eq!(seen.len(), 2);
    assert_eq!(
        *last_message(&seen[1]),
        json!({"role": "assistant", "content":
            r#"{"calls":[{"name":"write","arguments":{"path":"a.txt","content":"The quick bro"#})
    );
    assert!(seen[1].get("tools").is_none() && seen[1].get("response_format").is_none());

    // A call written as text.
    let (turn, _) = run(
        "cut",
        vec![
            stream(
                json!({"content": "<tool_call>\n{\"name\": \"write\", \"arguments\": {\"path\": \"a\", \"content\": \"b"}),
                "length",
            ),
            says("c\"}}\n</tool_call>"),
        ],
    );
    assert!(!turn.truncated);
    assert_eq!(only(&turn).1, json!({"path": "a", "content": "bc"}));

    // A constrained call, answered in one body that repeats the start.
    let start = r#"{"calls":[{"name":"read_file","argu"#;
    let whole = json!({"choices": [{"finish_reason": "stop", "message": {"content": LISTED}}]});
    let (out, seen) = run_as(
        "qwen2.5-coder-3b-instruct-q4_k_m",
        "cut",
        vec![
            stream(json!({"content": start}), "length"),
            (200, whole.to_string(), "application/json"),
        ],
    );
    assert!(constrained(&seen[0]));
    assert_eq!(only(&out.unwrap()), good());
}

#[test]
fn a_continuation_that_fails_is_asked_again_with_more_room() {
    let cut = || cut_call("write", r#"{"path":"a.txt","content":"The quick bro"#);
    let (turn, seen) = run(
        "widen",
        vec![
            cut(),
            says(" and so on"),
            calls("write", r#"{"path":"a.txt","content":"x"}"#),
        ],
    );
    assert!(!turn.truncated);
    assert_eq!(only(&turn).1, json!({"path": "a.txt", "content": "x"}));
    assert_eq!(seen.len(), 3);
    assert!(seen[2]["max_tokens"].as_u64() > seen[0]["max_tokens"].as_u64());

    let (turn, seen) = run("widen", vec![cut(), says(" and so on"), cut(), cut()]);
    assert!(turn.truncated);
    assert_eq!(seen.len(), 3);

    // Cut prose is the loop's to continue.
    let (turn, seen) = run(
        "widen",
        vec![stream(json!({"content": "Once upon"}), "length")],
    );
    assert!(turn.truncated);
    assert_eq!(seen.len(), 1);
}

#[test]
fn miscounted_closers_after_a_continuation_are_put_right() {
    for end in [r#"xt"}]}"#, r#"xt"}"#, r#"xt"}}}]}]"#] {
        let (turn, seen) = run(
            "closers",
            vec![
                cut_call("read_file", r#"{"limit":2,"target_file":"notes.t"#),
                says(end),
            ],
        );
        assert_eq!(
            only(&turn).1,
            json!({"limit": 2, "target_file": "notes.txt"}),
            "{end}"
        );
        assert_eq!(seen.len(), 2);
    }
}

#[test]
fn a_split_escape_and_a_loop_are_not_carried_on() {
    assert_eq!(whole_prefix(r#"{"a":"bc\"#), r#"{"a":"bc"#);
    assert_eq!(whole_prefix(r#"{"a":"bc\\"#), r#"{"a":"bc\\"#);
    assert_eq!(whole_prefix(r#"{"a":"bc\u00"#), r#"{"a":"bc"#);
    assert!(loops(&"again and again ".repeat(50)));
    let varied: String = (0..200).map(|i| format!("line {i}\n")).collect();
    assert!(!loops(&varied));

    // A full window still allows one shorter try.
    let caps = Caps {
        n_ctx: Some(8_192),
        ..Caps::default()
    };
    let mut turn = TurnOutput::default();
    turn.usage.input_tokens = 1_000;
    turn.usage.output_tokens = 2_000;
    assert_eq!(
        room(&json!({"max_tokens": 2_000}), &caps, &turn, false),
        Some(4_000)
    );
    assert_eq!(
        room(&json!({"max_tokens": 7_000}), &caps, &turn, false),
        Some(7_000)
    );
}

#[test]
fn the_next_request_can_be_held_to_a_grammar() {
    constrain_next("held");
    let (turn, seen) = run("held", vec![says(LISTED)]);
    assert!(constrained(&seen[0]));
    assert_eq!(only(&turn), good());
    let (_, seen) = run("held", vec![says("Done.")]);
    assert!(!constrained(&seen[0]));
}
