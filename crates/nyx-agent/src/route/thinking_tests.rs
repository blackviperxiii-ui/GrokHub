//! Thinking from every provider: it reaches the chat while it streams, and
//! what a provider needs back (a sealed block, a signature) goes back as it
//! came. Each stream here has the wire shape its provider documents.

use std::collections::VecDeque;

use serde_json::Value;

use super::*;

/// Answers each streamed request with the next canned reply and keeps what
/// was sent.
struct Replies {
    sent: Mutex<Vec<Sent>>,
    queue: Mutex<VecDeque<(u16, String)>>,
}

impl Replies {
    fn sent(&self, n: usize) -> Sent {
        self.sent.lock().unwrap()[n].clone()
    }

    fn body(&self, n: usize) -> Value {
        serde_json::from_str(&self.sent(n).2).unwrap()
    }

    fn count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }
}

impl ProviderTransport for Replies {
    fn get(&self, _url: &str, _headers: &[(String, String)]) -> Result<HttpReply, String> {
        Err("no listing here".into())
    }

    fn post(&self, _: &str, _: &[(String, String)], _: &str) -> Result<HttpReply, String> {
        Err("a chat turn asks for a stream".into())
    }

    fn post_streamed(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &str,
        _limit: Option<std::time::Duration>,
    ) -> Result<HttpStream, String> {
        self.sent
            .lock()
            .unwrap()
            .push((url.into(), headers.to_vec(), body.into()));
        let (status, reply) = self.queue.lock().unwrap().pop_front().ok_or("no reply")?;
        Ok(HttpStream {
            status,
            headers: Vec::new(),
            reader: Box::new(std::io::Cursor::new(reply.into_bytes())),
        })
    }
}

/// One provider in a fresh config dir, with the replies it will give.
struct Host {
    dir: PathBuf,
    wire: Arc<Replies>,
    model: String,
}

impl Host {
    fn new(label: &str, url: &str, model: &str, replies: &[(u16, &str)]) -> Self {
        let dir = test_dir(label);
        providers::use_vault_for(&dir, Arc::new(MemoryVault::default()));
        let wire = Arc::new(Replies {
            sent: Mutex::default(),
            queue: Mutex::new(replies.iter().map(|(s, r)| (*s, r.to_string())).collect()),
        });
        providers::use_transport_for(&dir, wire.clone());
        let p = add_provider(&dir, url, KEY, NOW).unwrap();
        let host = url
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap();
        grant_destination(&dir, host, CALL_DATA, UserClick::from_click()).unwrap();
        let model = format!("{}/{model}", p.id);
        Self { dir, wire, model }
    }

    /// One step: what the chat saw, in order, and the turn.
    fn step(
        &self,
        input: &[InputItem],
        effort: Option<&str>,
        native: bool,
    ) -> (Vec<String>, Result<TurnOutput, ClientError>) {
        let req = ResponsesRequest {
            model: self.model.clone(),
            input: input.to_vec(),
            hosted_search: native,
            ..hello()
        };
        let mut seen = Vec::new();
        let out = providers::stream_model(
            &self.dir,
            "chat:default",
            &self.model,
            effort,
            &req,
            CALL_DATA,
            "conv-1:21",
            &CancelToken::new(),
            &mut |ev| match ev {
                StreamEvent::ReasoningDelta(t) => seen.push(format!("thought:{t}")),
                StreamEvent::TextDelta(t) => seen.push(format!("text:{t}")),
                _ => {}
            },
        );
        (seen, out)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn ask(text: &str) -> InputItem {
    InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

/// The chat as the run saves it after a step: the turn's sealed items, its
/// words, its calls, and `result` for each call.
fn after(mut input: Vec<InputItem>, turn: &TurnOutput, result: &str) -> Vec<InputItem> {
    input.extend(turn.reasoning_items.iter().cloned());
    if !turn.text.is_empty() {
        input.push(InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText(turn.text.clone())],
        });
    }
    for c in &turn.calls {
        input.push(InputItem::FunctionCall {
            call_id: c.call_id.clone(),
            name: c.name.clone(),
            arguments: c.arguments.clone(),
        });
    }
    for c in &turn.calls {
        input.push(InputItem::FunctionCallOutput {
            call_id: c.call_id.clone(),
            output: result.into(),
        });
    }
    input
}

/// Server-sent events, one `data:` line for each value.
fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

fn header<'a>(sent: &'a Sent, name: &str) -> Option<&'a str> {
    sent.1
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

const CLAUDE: &str = "https://api.anthropic.com";
const OPENAI: &str = "https://api.openai.com/v1";
const GEMINI: &str = "https://generativelanguage.googleapis.com/v1beta/openai";

fn claude_done() -> String {
    sse(&[
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"4C."}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
        json!({"type":"message_stop"}),
    ])
}

fn claude_tool_step() -> String {
    sse(&[
        json!({"type":"message_start","message":{"usage":{"input_tokens":9,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Look up "}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Oslo."}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig-1"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"sealed-2"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Checking."}}),
        json!({"type":"content_block_stop","index":2}),
        json!({"type":"content_block_start","index":3,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":3,"delta":{"type":"signature_delta","signature":"sig-3"}}),
        json!({"type":"content_block_stop","index":3}),
        json!({"type":"content_block_start","index":4,"content_block":{"type":"tool_use","id":"t1","name":"weather","input":{}}}),
        json!({"type":"content_block_delta","index":4,"delta":{"type":"input_json_delta","partial_json":"{\"city\":\"Oslo\"}"}}),
        json!({"type":"content_block_stop","index":4}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}),
        json!({"type":"message_stop"}),
    ])
}

/// Anthropic refuses a tool result whose call lost its thinking, so every
/// block goes back as it came and where it stood, the empty and the redacted
/// ones too.
#[test]
fn claude_thinking_streams_and_a_tool_step_sends_every_block_back_in_place() {
    let host = Host::new(
        "think-claude-loop",
        CLAUDE,
        "claude-opus-5-6",
        &[(200, &claude_tool_step()), (200, &claude_done())],
    );
    let input = vec![ask("weather?")];
    let (seen, turn) = host.step(&input, Some("high"), false);
    let turn = turn.unwrap();
    assert_eq!(
        seen,
        ["thought:Look up ", "thought:Oslo.", "text:Checking."]
    );
    assert_eq!(turn.reasoning, "Look up Oslo.");
    let first = host.wire.body(0);
    assert_eq!(
        first["thinking"],
        json!({
            "type": "adaptive",
            "display": "summarized",
            "block_binding": {"prefix_mismatch_behavior": "drop_block"},
        })
    );
    assert_eq!(
        header(&host.wire.sent(0), "anthropic-beta"),
        Some("thinking-binding-controls-2026-08-01")
    );

    let (seen, done) = host.step(&after(input, &turn, "4C"), Some("high"), false);
    assert_eq!(
        (seen, done.unwrap().text),
        (vec!["text:4C.".to_string()], "4C.".into())
    );
    let messages = host.wire.body(1)["messages"].clone();
    assert_eq!(
        messages[1],
        json!({"role": "assistant", "content": [
            {"type": "thinking", "thinking": "Look up Oslo.", "signature": "sig-1"},
            {"type": "redacted_thinking", "data": "sealed-2"},
            {"type": "text", "text": "Checking."},
            {"type": "thinking", "thinking": "", "signature": "sig-3"},
            {"type": "tool_use", "id": "t1", "name": "weather", "input": {"city": "Oslo"}},
        ]})
    );
    assert_eq!(messages[2]["content"][0]["tool_use_id"], "t1");
}

/// The chat file keeps what the next request needs.
#[test]
fn sealed_blocks_survive_a_save_and_a_reload() {
    let host = Host::new(
        "think-claude-save",
        CLAUDE,
        "claude-opus-5-6",
        &[(200, &claude_tool_step())],
    );
    let _config = crate::perm::ConfigGuard::set(&host.dir);
    let (_, turn) = host.step(&[ask("weather?")], Some("high"), false);
    let items = after(vec![ask("weather?")], &turn.unwrap(), "4C");
    crate::session::record_turn(
        "think-save",
        "/work",
        "m",
        &items,
        &crate::Usage::default(),
        "none",
        "weather?",
    )
    .unwrap();
    let back = crate::session::load_session("think-save").unwrap().input();
    assert_eq!(back, items);
}

/// A model from before adaptive thinking takes a budget, and only when the
/// step under way opened with thinking.
#[test]
fn an_older_claude_thinks_on_a_budget_unless_another_model_began_the_step() {
    let hello = ResponsesRequest {
        input: vec![ask("weather?")],
        ..turn("high")
    };
    let body = |model: &str, effort: Option<&str>, req: &ResponsesRequest| {
        request_body(ProviderKind::Anthropic, model, effort, req, None)
    };
    let old = body("claude-haiku-4-5", Some("high"), &hello);
    assert_eq!(old["thinking"]["type"], "enabled");
    let budget = old["thinking"]["budget_tokens"].as_u64().unwrap();
    assert!(
        (1024..old["max_tokens"].as_u64().unwrap()).contains(&budget),
        "{old}"
    );
    // `turn` is mid-step, its call made by a model that sealed nothing.
    assert_eq!(
        body("claude-haiku-4-5", Some("high"), &turn("high")).get("thinking"),
        None
    );
    assert_eq!(body("claude-haiku-4-5", None, &hello).get("thinking"), None);
    assert_eq!(
        body("claude-3-5-haiku", Some("high"), &hello).get("thinking"),
        None
    );
    assert_eq!(
        body("claude-opus-5-6", Some("high"), &turn("high"))["thinking"]["type"],
        "adaptive"
    );
}

/// A reply cut off while it thought leaves blocks with nothing after them,
/// which Anthropic refuses at the end of a message.
#[test]
fn a_reply_that_never_got_past_its_thinking_is_not_sent_back() {
    let cut = crate::client::TurnOutput {
        reasoning_items: vec![InputItem::reasoning(
            r#"{"type":"anthropic_thinking","after_calls":0,"after_text":false,"block":{"type":"thinking","thinking":"Hm","signature":"s"}}"#,
            "claude-opus-5-6",
        )
        .unwrap()],
        ..Default::default()
    };
    let mut input = after(vec![ask("one")], &cut, "");
    input.push(ask("two"));
    let req = ResponsesRequest {
        input,
        ..turn("high")
    };
    let body = request_body(ProviderKind::Anthropic, "claude-opus-5-6", None, &req, None);
    let roles: Vec<_> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert!(!roles.contains(&"assistant"), "{body}");
    assert!(!body.to_string().contains("\"Hm\""), "{body}");
}

#[test]
fn openai_summaries_stream_and_the_sealed_reasoning_goes_back_before_its_call() {
    let sealed = json!({"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"Look it up."}],"encrypted_content":"enc-1"});
    let first = sse(&[
        json!({"type":"response.created","response":{"id":"r1"}}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":0,"delta":"Look "}),
        json!({"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":0,"delta":"it up."}),
        json!({"type":"response.output_item.done","output_index":0,"item":sealed}),
        json!({"type":"response.output_text.delta","delta":"Checking."}),
        json!({"type":"response.output_item.done","output_index":2,"item":{"type":"function_call","id":"fc_1","call_id":"c1","name":"weather","arguments":"{}"}}),
        json!({"type":"response.completed","response":{"id":"r1","status":"completed","output":[],"usage":{"input_tokens":5,"output_tokens":8,"output_tokens_details":{"reasoning_tokens":4}}}}),
    ]);
    let done = sse(&[
        json!({"type":"response.output_text.delta","delta":"4C."}),
        json!({"type":"response.completed","response":{"id":"r2","status":"completed","output":[]}}),
    ]);
    let host = Host::new(
        "think-openai",
        OPENAI,
        "gpt-5.2",
        &[(200, &first), (200, &done)],
    );
    let input = vec![ask("weather?")];
    let (seen, turn) = host.step(&input, Some("low"), true);
    let turn = turn.unwrap();
    assert_eq!(seen, ["thought:Look ", "thought:it up.", "text:Checking."]);
    assert_eq!(turn.reasoning, "Look it up.");
    assert_eq!(turn.usage.reasoning_tokens, 4);
    let body = host.wire.body(0);
    assert_eq!(host.wire.sent(0).0, "https://api.openai.com/v1/responses");
    assert_eq!(body["stream"], json!(true));
    assert_eq!(
        body["reasoning"],
        json!({"effort": "low", "summary": "auto"})
    );
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));

    let next = after(input, &turn, "4C");
    host.step(&next, Some("low"), true).1.unwrap();
    let sent = host.wire.body(1)["input"].as_array().unwrap().clone();
    let at = sent.iter().position(|i| i["type"] == "reasoning").unwrap();
    assert_eq!(
        sent[at],
        json!({
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "Look it up."}],
            "encrypted_content": "enc-1",
        })
    );
    assert_eq!(sent[at + 1]["content"], "Checking.");
    assert_eq!(sent[at + 2]["type"], "function_call");
    // Another OpenAI model can't open it.
    let other = providers::openai_responses_body(
        "gpt-5.4",
        None,
        &ResponsesRequest {
            input: next,
            ..hello()
        },
    );
    assert!(!other.to_string().contains("enc-1"), "{other}");
}

/// `gpt-4.1` answers a request for reasoning with an error, so it gets none.
#[test]
fn an_openai_model_that_does_not_reason_is_not_asked_to() {
    for (model, reasons) in [
        ("gpt-5.2", true),
        ("o4-mini", true),
        ("gpt-4.1", false),
        ("gpt-5-chat-latest", false),
        ("omni-moderation-latest", false),
    ] {
        let body = providers::openai_responses_body(model, None, &hello());
        assert_eq!(body.get("include").is_some(), reasons, "{model}");
        assert_eq!(body.get("reasoning").is_some(), reasons, "{model}");
    }
}

/// Google signs the first call of a step and refuses the result without it.
#[test]
fn gemini_thoughts_stream_and_its_signature_goes_back_on_the_call() {
    let first = sse(&[
        json!({"candidates":[{"content":{"role":"model","parts":[{"text":"Look it up.","thought":true}]}}]}),
        json!({"candidates":[{"content":{"role":"model","parts":[{"text":"Checking."}]}}]}),
        json!({"candidates":[{"content":{"role":"model","parts":[
            {"functionCall":{"name":"weather","args":{"city":"Oslo"}},"thoughtSignature":"gsig-1"},
            {"functionCall":{"name":"wind","args":{}}},
        ]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":6,"thoughtsTokenCount":7}}),
    ]);
    let done = sse(&[
        json!({"candidates":[{"content":{"role":"model","parts":[{"text":"4C."}]},"finishReason":"STOP"}]}),
    ]);
    let host = Host::new(
        "think-gemini",
        GEMINI,
        "gemini-3-pro",
        &[(200, &first), (200, &done)],
    );
    let input = vec![ask("weather?")];
    let (seen, turn) = host.step(&input, None, true);
    let turn = turn.unwrap();
    assert_eq!(seen, ["thought:Look it up.", "text:Checking."]);
    assert_eq!(turn.usage.reasoning_tokens, 7);
    assert_eq!(
        host.wire.sent(0).0,
        "https://generativelanguage.googleapis.com/v1beta/models/gemini-3-pro:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        host.wire.body(0)["generationConfig"],
        json!({"thinkingConfig": {"includeThoughts": true}})
    );

    let next = after(input, &turn, "4C");
    host.step(&next, None, true).1.unwrap();
    let parts = host.wire.body(1)["contents"][1]["parts"].clone();
    assert_eq!(
        parts,
        json!([
            {"text": "Checking."},
            {"functionCall": {"name": "weather", "args": {"city": "Oslo"}}, "thoughtSignature": "gsig-1"},
            {"functionCall": {"name": "wind", "args": {}}},
        ])
    );
    // A call some other model made has no signature: Google's stand-in goes.
    let body = providers::gemini_body("gemini-3-pro", &turn_of("high"));
    assert_eq!(
        body["contents"][1]["parts"][0]["thoughtSignature"],
        "skip_thought_signature_validator"
    );
    let older = providers::gemini_body("gemini-2.0-flash", &turn_of("high"));
    assert!(older.get("generationConfig").is_none(), "{older}");
    assert!(!older.to_string().contains("thoughtSignature"), "{older}");
}

fn turn_of(effort: &str) -> ResponsesRequest {
    super::turn(effort)
}

/// Any other host streams too: vLLM, DeepSeek and most local servers say
/// `reasoning_content`, OpenRouter can send its details alone.
#[test]
fn every_openai_compatible_host_streams_its_thinking_under_any_of_its_names() {
    for (label, delta) in [
        ("content", json!({"reasoning_content": "Think."})),
        ("plain", json!({"reasoning": "Think."})),
        (
            "details",
            json!({"reasoning_details": [{"type": "reasoning.text", "text": "Think.", "index": 0}]}),
        ),
        (
            "summary",
            json!({"reasoning_details": [{"type": "reasoning.summary", "summary": "Think.", "index": 0}]}),
        ),
    ] {
        let reply = sse(&[
            json!({"choices":[{"index":0,"delta":delta}]}),
            json!({"choices":[{"index":0,"delta":{"content":"Hi."}}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        ]) + "data: [DONE]\n\n";
        let host = Host::new(
            &format!("think-host-{label}"),
            "https://api.example.com/v1",
            "vendor/model",
            &[(200, &reply)],
        );
        let (seen, turn) = host.step(&[ask("hi")], None, false);
        assert_eq!(seen, ["thought:Think.", "text:Hi."], "{label}");
        assert_eq!(turn.unwrap().reasoning, "Think.", "{label}");
        assert_eq!(host.wire.body(0)["stream"], json!(true), "{label}");
    }
}

/// A host that knows less than the newest API still answers: the field its
/// error names comes out and the same turn goes again.
#[test]
fn a_host_that_refuses_a_thinking_field_gets_the_turn_without_it() {
    let openai_done = sse(&[
        json!({"type":"response.output_text.delta","delta":"Hi."}),
        json!({"type":"response.completed","response":{"id":"r","status":"completed","output":[]}}),
    ]);
    let host = Host::new(
        "think-refused-summary",
        OPENAI,
        "gpt-5.2",
        &[
            (
                400,
                r#"{"error":{"message":"Your organization must be verified to generate reasoning summaries.","param":"reasoning.summary"}}"#,
            ),
            (200, &openai_done),
        ],
    );
    assert_eq!(
        host.step(&[ask("hi")], Some("low"), true).1.unwrap().text,
        "Hi."
    );
    assert_eq!(host.wire.body(1)["reasoning"], json!({"effort": "low"}));

    let host = Host::new(
        "think-refused-signature",
        CLAUDE,
        "claude-opus-5-6",
        &[
            (200, &claude_tool_step()),
            (
                400,
                r#"{"error":{"type":"invalid_request_error","message":"messages.1.content.0: Invalid `signature` in `thinking` block"}}"#,
            ),
            (200, &claude_done()),
        ],
    );
    let input = vec![ask("weather?")];
    let turn = host.step(&input, Some("high"), false).1.unwrap();
    let last = host.step(&after(input, &turn, "4C"), Some("high"), false).1;
    assert_eq!(last.unwrap().text, "4C.");
    let kinds: Vec<_> = host.wire.body(2)["messages"][1]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(kinds, ["text", "tool_use"]);

    // An error about something else is the answer, asked once.
    let host = Host::new(
        "think-refused-other",
        CLAUDE,
        "claude-opus-5-6",
        &[(400, r#"{"error":{"message":"max_tokens: too large"}}"#)],
    );
    assert!(host.step(&[ask("hi")], Some("high"), false).1.is_err());
    assert_eq!(host.wire.count(), 1);
}

/// With thinking shown, an easy chat question still reasons a little. Other
/// work, and a chat with it off, keep the level the router picked.
#[test]
fn a_light_chat_turn_reasons_at_low_when_its_thoughts_are_shown() {
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            super::super::policy::set_show_thinking(false);
        }
    }
    let _off = Off;
    let effort = |class: &str, menu: &[&str]| {
        let mut reg = Registry::default();
        let mut model = xai("grok-4.7", 350_000);
        model.efforts = Some(menu.iter().map(|e| e.to_string()).collect());
        reg.apply_refresh(&[Listing::new(SourceKind::XaiApi, vec![model])], &[], 1);
        let input = RouteInput {
            provider: "xai",
            class,
            current_model: "grok-4.7",
            start: Some("none"),
            ..RouteInput::default()
        };
        let table = RoutingTable::default();
        Router::choose(&input, &reg, &BTreeMap::new(), &table, 10).effort
    };
    let full = ["none", "low", "medium", "high"];
    assert_eq!(effort("chat:quick", &full).as_deref(), Some("none"));
    super::super::policy::set_show_thinking(true);
    assert_eq!(effort("chat:quick", &full).as_deref(), Some("low"));
    // A model with no low goes up to its next level.
    assert_eq!(
        effort("chat:quick", &["none", "high"]).as_deref(),
        Some("high")
    );
    assert_eq!(
        effort("background:classify", &full).as_deref(),
        Some("none")
    );
}

/// A local model that hands over its whole reply at once, as a paired
/// computer's can.
struct ThinksWhole;

impl super::super::local::LocalRuntime for ThinksWhole {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "" }))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.3 }))
    }
    fn chat_stream(
        &self,
        _: &[super::super::local::ChatMessage],
        _: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        Err("a chat turn takes its tools".into())
    }
    fn chat_tools(&self, _: &ResponsesRequest, _: &CancelToken) -> Result<TurnOutput, String> {
        Ok(TurnOutput {
            text: "Hey.".into(),
            reasoning: "They said hi.".into(),
            ..TurnOutput::default()
        })
    }
}

#[test]
fn a_local_reply_that_comes_whole_still_shows_its_thinking_first() {
    let (dir, _wire) = setup("think-local-whole");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let mut reg = fleet();
    reg.entitlement.credential = Credential::None;
    save_registry(&dir, &reg).unwrap();
    let _on = super::super::local::ForceOn::with(Some(Arc::new(ThinksWhole)));
    let mut seen = Vec::new();
    let out = live::stream_routed(
        &XaiSignedOut,
        &chat("think-local-whole", &["hey"]),
        &CancelToken::new(),
        &mut |ev| match ev {
            StreamEvent::ReasoningDelta(t) => seen.push(format!("thought:{t}")),
            StreamEvent::TextDelta(t) => seen.push(format!("text:{t}")),
            _ => {}
        },
        "chat:default",
    );
    assert_eq!(out.unwrap().text, "Hey.");
    let tail = &seen[seen.len() - 2..];
    assert_eq!(tail, ["thought:They said hi.", "text:Hey."], "{seen:?}");
    let _ = std::fs::remove_dir_all(dir);
}
