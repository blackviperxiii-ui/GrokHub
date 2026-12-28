use std::io::Write;

use super::*;
use crate::client::{ContentPart, InputItem, ResponsesRequest};
use crate::route::local::LocalRuntime;

fn history() -> Vec<Value> {
    vec![
        json!({"role": "system", "content": "Be brief."}),
        json!({"role": "user", "content": "Read main.rs"}),
        json!({"role": "assistant", "content": "", "tool_calls": [{
            "id": "c1", "type": "function",
            "function": {"name": "read_file", "arguments": "{\"path\":\"main.rs\"}"}
        }]}),
        json!({"role": "tool", "tool_call_id": "c1", "content": "fn main() {}"}),
    ]
}

fn tools() -> Value {
    json!([{"type": "function", "function": {
        "name": "read_file",
        "description": "Read a file.",
        "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
    }}])
}

fn caps(native: bool) -> Caps {
    Caps::from_props(
        &json!({
            "chat_template": "<|im_start|> {{ enable_thinking }}",
            "chat_template_caps": {
                "supports_tools": native,
                "supports_tool_calls": native,
                "supports_system_role": true,
                "reasoning_effort_levels": ["low", "medium", "high"]
            }
        }),
        "qwen3",
    )
}

fn info() -> RequestInfo<'static> {
    RequestInfo {
        server: "server".into(),
        conversation: "conversation",
        model: "qwen3",
        effort: Some("low"),
        format: None,
    }
}

#[test]
fn tool_history_matches_golden_template_for_each_family() {
    for (template, family, golden) in [
        (
            "<|im_start|>",
            Family::Qwen,
            include_str!("../fixtures/qwen.txt"),
        ),
        (
            "<start_of_turn>",
            Family::Gemma,
            include_str!("../fixtures/gemma.txt"),
        ),
        (
            "<|turn>",
            Family::Gemma4,
            include_str!("../fixtures/gemma4.txt"),
        ),
        (
            "<|start_header_id|>",
            Family::Llama,
            include_str!("../fixtures/llama.txt"),
        ),
        (
            "<|channel|>",
            Family::Harmony,
            include_str!("../fixtures/harmony.txt"),
        ),
        (
            "<atem:function_calls>",
            Family::Muse,
            include_str!("../fixtures/muse.txt"),
        ),
        (
            "[SYSTEM_PROMPT]",
            Family::Mistral,
            include_str!("../fixtures/mistral.txt"),
        ),
    ] {
        let detected = Family::known(template, "local").unwrap();
        assert_eq!(detected, family);
        assert_eq!(
            render(detected, &history()).unwrap(),
            (family, golden.to_string())
        );
        assert_eq!(render(detected, &history()).unwrap().1, golden);
    }
}

/// A new question after the tool step closes the turn Gemma 4 left open.
#[test]
fn gemma4_closes_the_tool_turn_before_the_next_question() {
    let mut messages = history();
    messages.push(json!({"role": "assistant", "content": "It is empty."}));
    messages.push(json!({"role": "user", "content": "Thanks"}));
    let (_, prompt) = render(Family::Gemma4, &messages).unwrap();
    assert!(
        prompt.ends_with(
            "<tool_response|>It is empty.<turn|>\n<|turn>user\nThanks<turn|>\n<|turn>model\n"
        ),
        "{prompt}"
    );
    messages.remove(4);
    let (_, prompt) = render(Family::Gemma4, &messages).unwrap();
    assert!(
        prompt.ends_with("<tool_response|><turn|>\n<|turn>user\nThanks<turn|>\n<|turn>model\n"),
        "{prompt}"
    );
}

#[test]
fn a_tool_step_sends_the_thinking_back_and_an_older_turn_does_not() {
    let details = |text: &str| json!([{"type": "reasoning.text", "text": text}]);
    let messages = || {
        let mut messages = history();
        messages[2]["reasoning_details"] = details("Read it first.");
        messages.insert(
            1,
            json!({"role": "assistant", "content": "Hi.", "reasoning_details": details("Greet.")}),
        );
        messages.insert(1, json!({"role": "user", "content": "Hello"}));
        json!({ "messages": messages })
    };
    let send = |template: &str| {
        let caps = Caps::from_props(&json!({ "chat_template": template }), "local");
        let mut body = messages();
        prepare(&mut body, &caps, info()).unwrap();
        body
    };
    let thinking = |body: &Value| {
        let of = |i: usize| body["messages"][i]["reasoning_content"].clone();
        (of(2), of(4))
    };

    let qwen = send("<|im_start|>{{ reasoning_content }}{{ preserve_thinking }}");
    assert_eq!(thinking(&qwen), (Value::Null, json!("Read it first.")));
    assert_eq!(qwen["chat_template_kwargs"]["preserve_thinking"], true);
    assert!(!qwen.to_string().contains("reasoning_details"));

    // This template keeps every turn's thinking by itself.
    let keeps = send(
        "<|im_start|>{{ reasoning_content }}{% set preserve_thinking = preserve_thinking | default(true) %}",
    );
    assert_eq!(thinking(&keeps), (json!("Greet."), json!("Read it first.")));
    assert!(keeps["chat_template_kwargs"]
        .get("preserve_thinking")
        .is_none());

    let blind = send("<|im_start|>");
    assert_eq!(thinking(&blind), (Value::Null, Value::Null));
}

#[test]
fn harmony_gets_a_call_with_thinking_or_words_and_never_both() {
    let caps = Caps::from_props(
        &json!({"chat_template": "<|channel|>{{ thinking }}"}),
        "local",
    );
    let mut messages = history();
    messages[2]["content"] = json!("Reading it.");
    messages[2]["reasoning_details"] = json!([{"type": "reasoning.text", "text": "Look first."}]);
    let mut body = json!({ "messages": messages });
    prepare(&mut body, &caps, info()).unwrap();
    assert_eq!(body["messages"][2]["content"], "");
    assert_eq!(
        body["messages"][2]["reasoning_content"],
        "Look first.\n\nReading it."
    );

    // The raw prompt, for when the server's template fails, keeps both too.
    let (_, prompt) = render(Family::Harmony, body["messages"].as_array().unwrap()).unwrap();
    assert!(
        prompt.contains(concat!(
            "<|start|>assistant<|channel|>analysis<|message|>Look first.\n\nReading it.<|end|>",
            "<|start|>assistant to=functions.read_file<|channel|>commentary json<|message|>"
        )),
        "{prompt}"
    );
}

#[test]
fn http_family_reply_streams_its_thinking_and_keeps_it_for_the_next_step() {
    let (out, _) = run_http(
        vec![
            props(true),
            stream_reply(vec![
                json!({"content": "Look first.\n</thi"}),
                json!({"content": "nk>\n\nReading.\n<tool_call>\n<function=read_file>\n"}),
                json!({"content": "<parameter=path>\nmain.rs\n</parameter>\n</function>\n</tool_call>"}),
            ]),
        ],
        1,
    );
    let turn = out[0].as_ref().unwrap();
    assert_eq!(turn.reasoning, "Look first.");
    assert_eq!(turn.text, "Reading.");
    assert_eq!(turn.calls[0].name, "read_file");
    assert_eq!(turn.calls[0].arguments, r#"{"path":"main.rs"}"#);
    assert_eq!(turn.reasoning_items.len(), 1);

    // The next step's request, as the agent loop builds it.
    let mut next = ResponsesRequest {
        model: "local".into(),
        effort: None,
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("Read main.rs".into())],
        }],
        conversation_id: "http-test".into(),
        tools: vec![],
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    next.input.extend(turn.reasoning_items.clone());
    next.input.push(InputItem::FunctionCall {
        call_id: turn.calls[0].call_id.clone(),
        name: turn.calls[0].name.clone(),
        arguments: turn.calls[0].arguments.clone(),
    });
    next.input.push(InputItem::FunctionCallOutput {
        call_id: turn.calls[0].call_id.clone(),
        output: "fn main() {}".into(),
    });
    let sent = |model: &str| {
        let mut body = crate::route::providers::openai_body(model, None, &next);
        let caps = Caps::from_props(
            &json!({"chat_template": "<|im_start|>{{ reasoning_content }}"}),
            "local",
        );
        prepare(&mut body, &caps, info()).unwrap();
        body["messages"][1]["reasoning_content"].clone()
    };
    assert_eq!(sent("local"), "Look first.");
    assert_eq!(sent("another-model"), Value::Null);
}

#[test]
fn invalid_messages_and_templates_are_rejected() {
    let bad = vec![json!({"role": "unknown", "content": "hello"})];
    assert_eq!(
        render(Family::Qwen, &bad).unwrap_err(),
        "unsupported message role: unknown"
    );
    assert!(render(Family::Gemma, &bad)
        .unwrap_err()
        .contains("fallback: unsupported message role: unknown"));
    let tokens = tokenize("{% for x in message.calls %}text").unwrap();
    assert_eq!(
        parse(&tokens, &mut 0, &[]).unwrap_err(),
        "unclosed template block"
    );
    let a = compile(Family::Qwen.template()).unwrap();
    let b = compile(Family::Qwen.template()).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
}

#[test]
fn native_tools_are_preferred_and_fallback_schemas_are_reused() {
    let mut native = json!({"messages": history(), "tools": tools()});
    let p = prepare(&mut native, &caps(true), info()).unwrap();
    assert_eq!(p.mode, Mode::Native);
    assert_eq!(native["tools"], tools());
    assert!(native.get("response_format").is_none());
    assert_eq!(native["cache_prompt"], true);
    assert_eq!(native["reasoning_effort"], "low");
    assert_eq!(native["reasoning_budget_tokens"], 512);

    let mut fallback = json!({"messages": history(), "tools": tools()});
    let p = prepare(&mut fallback, &caps(false), info()).unwrap();
    assert_eq!(p.mode, Mode::FallbackTools);
    assert!(fallback.get("tools").is_none());
    assert_eq!(fallback["messages"][3]["role"], "user");
    assert_eq!(
        fallback["messages"][3]["content"],
        "<tool_response name=\"read_file\">\nfn main() {}\n</tool_response>"
    );
    assert_eq!(
        fallback.pointer("/response_format/json_schema/schema/anyOf/0/properties/name/enum"),
        Some(&json!(["read_file"]))
    );

    let list = tools().as_array().unwrap().clone();
    let first = compiled_tools(&list);
    let second = compiled_tools(&list);
    assert!(Arc::ptr_eq(&first, &second));
    let mut changed = list.clone();
    changed[0]["function"]["name"] = json!("write_file");
    let third = compiled_tools(&changed);
    assert!(!Arc::ptr_eq(&first, &third));
    assert_eq!(
        third
            .required
            .pointer("/json_schema/schema/anyOf/0/properties/name/enum"),
        Some(&json!(["write_file"]))
    );

    let mut turn = crate::route::providers::parse_openai_reply(
        &json!({"choices":[{"message":{"content":
            "{\"name\":\"read_file\",\"arguments\":{\"path\":\"main.rs\"}}"
        }}]})
        .to_string(),
    )
    .unwrap();
    decode_fallback(&mut turn, &p);
    assert_eq!(turn.calls.len(), 1);
    assert_eq!(turn.calls[0].name, "read_file");
    assert_eq!(turn.calls[0].arguments, r#"{"path":"main.rs"}"#);
    assert_eq!(turn.text, "");

    let mut unknown = crate::route::providers::parse_openai_reply(
        &json!({"choices":[{"message":{"content":
            "{\"name\":\"delete_file\",\"arguments\":{}}"
        }}]})
        .to_string(),
    )
    .unwrap();
    decode_fallback(&mut unknown, &p);
    assert!(unknown.calls.is_empty());

    let mut closed_call = crate::route::providers::parse_openai_reply(
        &json!({"choices":[{"message":{"content":
            "<think>Consider {\"name\":\"read_file\",\"arguments\":{\"path\":\"a.rs\"}}</think>"
        }}]})
        .to_string(),
    )
    .unwrap();
    decode_fallback(&mut closed_call, &p);
    assert!(closed_call.calls.is_empty());
    assert_eq!(
        closed_call.text,
        "<think>Consider {\"name\":\"read_file\",\"arguments\":{\"path\":\"a.rs\"}}</think>"
    );

    let mut closed_reply = crate::route::providers::parse_openai_reply(
        &json!({"choices":[{"message":{"content":
            "<think>Maybe {\"reply\":\"Hello\"}</think>"
        }}]})
        .to_string(),
    )
    .unwrap();
    decode_fallback(&mut closed_reply, &p);
    assert!(closed_reply.calls.is_empty());
    assert_eq!(
        closed_reply.text,
        "<think>Maybe {\"reply\":\"Hello\"}</think>"
    );

    let mut unclosed = crate::route::providers::parse_openai_reply(
        &json!({"choices":[{"message":{"content":
            "<think>Answer now.\n{\"reply\":\"Hello\"}"
        }}]})
        .to_string(),
    )
    .unwrap();
    decode_fallback(&mut unclosed, &p);
    assert_eq!(unclosed.text, "Hello");
}

#[test]
fn structured_reply_uses_json_schema() {
    let mut body = json!({"messages": [{"role": "user", "content": "Classify"}]});
    let mut request = info();
    request.format = Some(TextFormat {
        name: "answer",
        schema: r#"{"type":"object","properties":{"ok":{"type":"boolean"}}}"#,
    });
    prepare(&mut body, &caps(true), request).unwrap();
    assert_eq!(
        body["response_format"],
        json!({"type":"json_schema","json_schema":{
            "name":"answer","strict":true,
            "schema":{"type":"object","properties":{"ok":{"type":"boolean"}}}
        }})
    );
}

#[test]
fn dynamic_context_shrinks_and_preserves_tool_prefix() {
    let closer = nyx_core::talk::VOLATILE_SAFETY_CLOSER;
    let tail = |time: &str| super::super::DynamicTail {
        timestamp: time.into(),
        active_files: "Open: main.rs".into(),
        reminders: "Open: main.rs".into(),
        volatile: format!("Be brief.\n\n{closer}"),
    };
    assert_eq!(
        tail("10:00").render(),
        format!("Current time: 10:00\n\nOpen: main.rs\n\nBe brief.\n\n{closer}")
    );
    let make = |time: &str, count: usize| {
        let mut messages = history();
        messages.truncate(count);
        messages[0]["content"] = json!(super::super::AssembledPrompt {
            prefix: "Be brief.".into(),
            suffix: tail(time).render(),
        }
        .render());
        let mut body = json!({"messages": messages, "tools": tools()});
        prepare(&mut body, &caps(true), info()).unwrap();
        body["messages"].as_array().unwrap().clone()
    };
    let first = make("10:00", 2);
    let second = make("10:01", 4);
    assert_eq!(first[0]["content"], "Be brief.");
    assert_eq!(first[..2], second[..2]);
    assert_eq!(second[3]["role"], "tool");
    assert_eq!(
        second[4]["content"],
        format!(
            "<turn-context>\nCurrent time: 10:01\n\nOpen: main.rs\n\n{closer}\n</turn-context>"
        )
    );
    let code = "```\na\n\na\n```";
    assert_eq!(compact_context(code, ""), code);
}

#[test]
fn shortened_tool_results_stay_short_on_later_turns() {
    let mut body = json!({"messages": history()});
    let original = history();
    let saved = restore_tool_results(&mut body, "cache-test", "one");
    body["messages"][3]["content"] = json!("short result");
    save_tool_results(&body, &original, &saved);

    let mut next = json!({"messages": history()});
    restore_tool_results(&mut next, "cache-test", "one");
    assert_eq!(next["messages"][3]["content"], "short result");

    let mut other = json!({"messages": history()});
    restore_tool_results(&mut other, "cache-test", "two");
    assert_eq!(other["messages"][3]["content"], "fn main() {}");
}

#[test]
fn thinking_stream_stops_at_budget_and_preserves_answers() {
    let event = |delta: Value| format!("data: {}\n\n", json!({"choices":[{"delta":delta}]}));
    let input = [
        event(json!({"content": "<thi"})),
        event(json!({"content": "nk>one two"})),
        event(json!({"content": " three four"})),
        event(json!({"content": "should not be read"})),
    ]
    .concat();
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut stream = GuardedStream::new(input.as_bytes(), 3, flag.clone(), false);
    let mut out = String::new();
    let err = stream.read_to_string(&mut out).unwrap_err();
    assert_eq!(err.to_string(), THINKING_EXCEEDED);
    assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!out.contains("should not be read"));

    let answer = [
        event(json!({"reasoning_content": "one two"})),
        event(json!({"content": "This answer is longer than the thinking budget."})),
    ]
    .concat();
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut stream = GuardedStream::new(answer.as_bytes(), 3, flag.clone(), false);
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    assert_eq!(out, answer);
    assert!(!flag.load(std::sync::atomic::Ordering::SeqCst));
}

struct Reply {
    status: u16,
    content_type: &'static str,
    body: String,
}

fn json_reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        content_type: "application/json",
        body: body.to_string(),
    }
}

fn stream_reply(deltas: Vec<Value>) -> Reply {
    let mut body = String::new();
    for delta in deltas {
        body.push_str(&format!(
            "data: {}\n\n",
            json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]})
        ));
    }
    body.push_str("data: [DONE]\n\n");
    Reply {
        status: 200,
        content_type: "text/event-stream",
        body,
    }
}

type HttpRun = (Vec<Result<TurnOutput, String>>, Vec<(String, Value)>);

/// Serve a fixed sequence of replies and return the requests actually received.
fn run_http(replies: Vec<Reply>, calls: usize) -> HttpRun {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for reply in replies {
            let start = Instant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        if start.elapsed() > Duration::from_secs(5) {
                            return seen;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut len = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let body = if body.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&body).unwrap()
            };
            seen.push((first.trim().to_string(), body));
            let response = format!(
                "HTTP/1.1 {} Test\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.status,
                reply.content_type,
                reply.body.len(),
                reply.body
            );
            let _ = stream.write_all(response.as_bytes());
        }
        seen
    });

    let rt = crate::route::local_http::HttpLocalRuntime::new(&base, "test-token");
    let req = ResponsesRequest {
        model: "qwen3".into(),
        effort: Some("none".into()),
        input: vec![
            InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText(
                    "Be brief.\n\n<turn-context>\nCurrent time: 10:00\n</turn-context>".into(),
                )],
            },
            InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("Read main.rs".into())],
            },
        ],
        conversation_id: "http-test".into(),
        tools: tools().as_array().unwrap().clone(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    let results = (0..calls)
        .map(|_| rt.chat_tools(&req, &crate::client::CancelToken::new()))
        .collect();
    (results, server.join().unwrap())
}

fn props(native: bool) -> Reply {
    json_reply(
        200,
        json!({
            "n_ctx": 8192,
            "chat_template": "<|im_start|> {{ enable_thinking }}",
            "chat_template_caps": {
                "supports_tools": native,
                "supports_tool_calls": native,
                "supports_system_role": true
            }
        }),
    )
}

#[test]
fn http_native_tools_detect_capabilities_once() {
    let answer = || stream_reply(vec![json!({"content": "Done."})]);
    let (out, seen) = run_http(vec![props(true), answer(), answer()], 2);
    assert_eq!(out[0].as_ref().unwrap().text, "Done.");
    assert_eq!(out[1].as_ref().unwrap().text, "Done.");
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].0, "GET /props HTTP/1.1");
    for (path, body) in &seen[1..] {
        assert_eq!(*path, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(body["tools"][0]["function"]["name"], "read_file");
        assert!(body.get("response_format").is_none());
        assert_eq!(body["cache_prompt"], true);
        assert_eq!(body["messages"][0]["content"], "Be brief.");
        assert_eq!(
            body["messages"][2]["content"],
            "<turn-context>\nCurrent time: 10:00\n</turn-context>"
        );
    }
}

#[test]
fn http_unsupported_native_tools_decode_constrained_json() {
    let call = r#"{"name":"read_file","arguments":{"path":"main.rs"}}"#;
    let (out, seen) = run_http(
        vec![props(false), stream_reply(vec![json!({"content": call})])],
        1,
    );
    let turn = out[0].as_ref().unwrap();
    assert_eq!(turn.calls.len(), 1);
    assert_eq!(turn.calls[0].name, "read_file");
    assert_eq!(turn.calls[0].arguments, r#"{"path":"main.rs"}"#);
    assert_eq!(seen[1].1["response_format"]["type"], "json_schema");
    assert!(seen[1].1.get("tools").is_none());
}

#[test]
fn http_template_error_retries_with_rendered_completion() {
    let (out, seen) = run_http(
        vec![
            props(true),
            json_reply(
                500,
                json!({"error":{"message":"Error executing jinja template"}}),
            ),
            Reply {
                status: 200,
                content_type: "text/event-stream",
                body: format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({"choices":[{
                        "index": 0,
                        "text": "{\"reply\":\"Rendered answer.\"}",
                        "finish_reason": "stop"
                    }]})
                ),
            },
        ],
        1,
    );
    assert_eq!(out[0].as_ref().unwrap().text, "Rendered answer.");
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[2].0, "POST /v1/completions HTTP/1.1");
    let prompt = seen[2].1["prompt"].as_str().unwrap();
    assert!(prompt.starts_with("<|im_start|>system\nBe brief."));
    assert!(prompt.contains("<|im_start|>user\nRead main.rs<|im_end|>"));
    assert!(prompt.ends_with("<|im_start|>assistant\n"));
    assert_eq!(seen[2].1["cache_prompt"], true);
}

#[test]
fn http_thinking_overflow_retries_once_without_thinking() {
    let long = (0..80).map(|i| format!("step{i} ")).collect::<String>();
    let (out, seen) = run_http(
        vec![
            props(true),
            stream_reply(vec![json!({"reasoning_content": long})]),
            stream_reply(vec![json!({"content": "Final answer."})]),
        ],
        1,
    );
    assert_eq!(out[0].as_ref().unwrap().text, "Final answer.");
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[1].1["reasoning_budget_tokens"], 64);
    assert_eq!(seen[2].1["reasoning_budget_tokens"], 0);
    assert_eq!(seen[2].1["chat_template_kwargs"]["enable_thinking"], false);

    let (out, seen) = run_http(
        vec![
            props(true),
            stream_reply(vec![json!({"reasoning_content": long})]),
            stream_reply(vec![json!({"reasoning_content": long})]),
        ],
        1,
    );
    assert_eq!(out[0].as_ref().unwrap_err(), THINKING_EXCEEDED);
    assert_eq!(seen.len(), 3);
}

#[test]
fn prepare_uses_minimal_tool_call_gbnf_when_jinja_is_stripped_and_engine_accepts_gbnf() {
    use crate::route::local_worker::{ToolGrammarCaps, ToolGrammarCapsGuard};

    let _guard = ToolGrammarCapsGuard::set(ToolGrammarCaps {
        jinja_stripped: true,
        accepts_gbnf: true,
        force_schema_check: true,
    });
    let caps = Caps {
        llama: true,
        native_tools: Some(true),
        tool_calls: Some(true),
        system_role: Some(true),
        family: Some(Family::Qwen),
        ..Default::default()
    };
    let mut body = json!({
        "model": "qwen3",
        "stream": true,
        "messages": [
            {"role": "system", "content": "Be brief."},
            {"role": "user", "content": "Read main.rs"}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file",
                "parameters": {"type": "object", "properties": {"target_file": {"type": "string"}}}
            }
        }]
    });
    let prepared = prepare(
        &mut body,
        &caps,
        RequestInfo {
            server: "s1".into(),
            conversation: "c1",
            model: "qwen3",
            effort: None,
            format: None,
        },
    )
    .expect("prepare");
    assert_eq!(prepared.mode, Mode::FallbackTools);
    assert!(body.get("tools").is_none());
    assert!(body.get("response_format").is_none());
    let grammar = body["grammar"].as_str().expect("gbnf grammar attached");
    assert!(grammar.contains("root ::= tool-call | reply-obj"));
    assert!(grammar.contains(r#"\"read_file\""#));
}

#[test]
fn raw_completion_preserves_required_tool_choice_under_gbnf() {
    use crate::route::local_worker::{ToolGrammarCaps, ToolGrammarCapsGuard};

    let _guard = ToolGrammarCapsGuard::set(ToolGrammarCaps {
        jinja_stripped: true,
        accepts_gbnf: true,
        force_schema_check: true,
    });
    let caps = Caps {
        llama: true,
        native_tools: Some(true),
        tool_calls: Some(true),
        system_role: Some(true),
        family: Some(Family::Qwen),
        template: Some(String::new()),
        ..Default::default()
    };
    let mut body = json!({
        "model": "qwen3",
        "stream": true,
        "tool_choice": "required",
        "messages": [
            {"role": "system", "content": "Be brief."},
            {"role": "user", "content": "Read main.rs"}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file",
                "parameters": {"type": "object", "properties": {"target_file": {"type": "string"}}}
            }
        }]
    });
    let mut prepared = prepare(
        &mut body,
        &caps,
        RequestInfo {
            server: "s1".into(),
            conversation: "c1",
            model: "qwen3",
            effort: None,
            format: None,
        },
    )
    .expect("prepare");
    assert!(prepared.require_tool);
    let chat_grammar = body["grammar"].as_str().expect("chat gbnf grammar");
    assert!(chat_grammar.starts_with("root ::= tool-call\n"));
    assert!(!chat_grammar.contains("root ::= tool-call | reply-obj"));

    let raw = raw_completion(&body, &mut prepared).expect("raw_completion");
    assert!(raw.get("json_schema").is_none());
    let raw_grammar = raw["grammar"].as_str().expect("raw gbnf grammar");
    assert!(raw_grammar.starts_with("root ::= tool-call\n"));
    assert!(!raw_grammar.contains("root ::= tool-call | reply-obj"));
    assert!(raw_grammar.contains(r#"\"read_file\""#));
}

#[test]
fn prepared_tools_and_turn_context_use_the_local_harness() {
    let mut list = tools();
    list[0]["function"]["parameters"]["properties"]["path"]["format"] = json!("uri");
    let system = "Prefix.\n\n<turn-context>\nTime: 1\n</turn-context>\n\nAppended.";
    let mut body = json!({"messages": [
        {"role": "system", "content": system},
        {"role": "user", "content": "hi"},
    ], "tools": list});
    prepare(&mut body, &caps(true), info()).unwrap();
    assert_eq!(body["messages"][0]["content"], "Prefix.\n\nAppended.");
    assert_eq!(
        body["messages"][2]["content"],
        "<turn-context>\nTime: 1\n</turn-context>"
    );
    assert_eq!(
        body["tools"][0]["function"]["parameters"],
        json!({"type": "object", "properties": {"path": {"type": "string"}}})
    );
}
