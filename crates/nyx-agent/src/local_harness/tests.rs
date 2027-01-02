use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use crate::brain::{Brief, Intent};
use crate::client::{
    CancelToken, ClientError, ContentPart, FunctionCall, InputItem, ModelClient, ResponsesRequest,
    StreamEvent, TurnOutput,
};
use crate::gate::{Gate, PermMode};
use crate::route::local::{ForceOn, LocalRuntime};
use crate::tools::registry;

struct Device {
    n_ctx: u64,
    sent: Mutex<Vec<ResponsesRequest>>,
}

impl LocalRuntime for Device {
    fn classify(&self, _: &str, _: &[&str]) -> Result<Value, String> {
        Err("unused".into())
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({"summary": "from the chat model"}))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Err("unused".into())
    }
    fn context_tokens(&self) -> Option<u64> {
        Some(self.n_ctx)
    }
    fn chat_tools(&self, req: &ResponsesRequest, _: &CancelToken) -> Result<TurnOutput, String> {
        self.sent.lock().unwrap().push(req.clone());
        Ok(TurnOutput {
            text: "ok".into(),
            ..Default::default()
        })
    }
}

fn device(n_ctx: u64) -> Arc<Device> {
    Arc::new(Device {
        n_ctx,
        sent: Mutex::default(),
    })
}

fn msg(role: &str, text: &str) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

fn chat_tools() -> Vec<Value> {
    crate::tools::schemas_for(&Gate {
        mode: PermMode::Always,
        readonly_session: false,
        attended: true,
        desktop: false,
    })
}

fn request(id: &str, input: Vec<InputItem>, tools: Vec<Value>) -> ResponsesRequest {
    ResponsesRequest {
        text_format: None,
        model: crate::route::local::live_tier().into(),
        effort: Some("low".into()),
        input,
        conversation_id: id.into(),
        tools,
        hosted_search: false,
        call_timeout: None,
    }
}

fn names(tools: &[Value]) -> Vec<&str> {
    tools.iter().filter_map(|t| t["name"].as_str()).collect()
}

fn serve(rt: &Device, req: &ResponsesRequest) -> ResponsesRequest {
    crate::route::local::serve_request("chat:default", req, &CancelToken::new()).unwrap();
    rt.sent.lock().unwrap().last().unwrap().clone()
}

#[test]
fn tiers_follow_available_memory() {
    let gpu = |mb| {
        Memory {
            vram_mb: mb,
            ram_mb: 32_768,
            unified: false,
        }
        .tier()
    };
    assert_eq!(gpu(2_048), Tier::T0);
    assert_eq!(gpu(8_192), Tier::T1);
    assert_eq!(gpu(16_384), Tier::T2);
    assert_eq!(gpu(24_576), Tier::T3);
    let unified = |mb| {
        Memory {
            vram_mb: 0,
            ram_mb: mb,
            unified: true,
        }
        .tier()
    };
    assert_eq!(unified(15_900), Tier::T2);
    assert_eq!(unified(32_000), Tier::T3);
    assert!(!Tier::T0.pools() && !Tier::T1.pools());
    assert!(Tier::T2.pools() && Tier::T3.pools());
}

#[test]
fn schema_sanitizer_keeps_only_grammar_safe_keywords() {
    let raw = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "type": "object",
        "$defs": {"mode": {"oneOf": [{"const": "fast"}, {"const": "safe"}]}},
        "properties": {
            "path": {"type": "string", "pattern": "\\.rs", "format": "uri", "maxLength": 100000},
            "key": {"type": "string", "pattern": "^[a-z]+$"},
            "mode": {"$ref": "#/$defs/mode"},
            "count": {"type": "integer", "minimum": 0, "exclusiveMinimum": true, "multipleOf": 2},
            "tags": {"type": "array", "items": [{"type": "string"}], "uniqueItems": true},
            "note": {"type": "string", "nullable": true}
        },
        "required": ["path", "missing", "path"],
        "additionalProperties": false,
        "if": {"required": ["path"]}
    });
    let clean = grammar::sanitize_arguments(&raw);
    assert_eq!(
        clean,
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "key": {"type": "string", "pattern": "^[a-z]+$"},
                "mode": {"anyOf": [{"enum": ["fast"]}, {"enum": ["safe"]}]},
                "count": {"type": "integer", "exclusiveMinimum": 0},
                "tags": {"type": "array", "items": {"type": "string"}},
                "note": {"type": ["string", "null"]}
            },
            "required": ["path"],
            "additionalProperties": false
        })
    );
    assert!(crate::tools::unsupported_keywords(&clean).is_empty());

    let tools = [json!({"name": "t", "parameters": raw})];
    let ok = r#"{"path":"a.txt","mode":"safe","key":"abc"}"#;
    assert_eq!(crate::tools::local_schema_miss(&tools, "t", ok), None);
    assert!(crate::tools::local_schema_miss(&tools, "t", r#"{"key":"abc"}"#).is_some());
    assert!(crate::tools::local_schema_miss(&tools, "t", r#"{"path":"a","count":0}"#).is_some());
}

#[test]
fn schema_sanitizer_breaks_cycles_and_defaults_to_an_object() {
    let tree = json!({
        "type": "object",
        "$defs": {"node": {"type": "object", "properties": {"next": {"$ref": "#/$defs/node"}}}},
        "properties": {"root": {"$ref": "#/$defs/node"}}
    });
    assert_eq!(
        grammar::sanitize(&tree),
        json!({"type": "object", "properties": {"root": {"type": "object", "properties": {"next": {}}}}})
    );
    assert_eq!(
        grammar::sanitize_arguments(&json!(true)),
        json!({"type": "object", "properties": {}})
    );
}

#[test]
fn disclosure_shows_task_tools_and_reveals_others_on_demand() {
    let id = "harness-disclose";
    crate::tools::registry::begin_turn(id);
    let all = chat_tools();
    let before = names(&all).len();
    let ask = "search the web for the latest news";
    let turn = vec![msg("system", "Be brief."), msg("user", ask)];
    let mut req = request(id, turn.clone(), all.clone());
    assert!(disclosure::disclose(&mut req, ask, Tier::T0, &[], true));
    let shown = names(&req.tools);
    assert_eq!(&shown[..2], ["tool_search", "load_tool_schema"]);
    assert_eq!(shown[2], "web_search");
    assert!(!shown.contains(&"write"), "{shown:?}");
    assert!(shown.len() < before, "{shown:?}");
    let search = req.tools[0]["description"].as_str().unwrap().to_string();
    assert!(search.contains("write"), "{search}");

    // The same turn again sends the same tools.
    let mut again = request(id, turn.clone(), all.clone());
    disclosure::disclose(&mut again, ask, Tier::T0, &[], false);
    assert_eq!(again.tools, req.tools);

    let found = crate::tools::registry::run_tool_search(&json!({"query": "write", "limit": 50}));
    assert!(
        found.text.lines().any(|l| l.starts_with("write — ")),
        "{}",
        found.text
    );
    let loaded = crate::tools::registry::run_load_tool_schema(&json!({"name": "write"}));
    assert!(!loaded.failed, "{}", loaded.text);
    let mut next = request(id, turn, all);
    disclosure::disclose(&mut next, ask, Tier::T0, &[], false);
    assert_eq!(&next.tools[..req.tools.len()], req.tools.as_slice());
    assert_eq!(names(&next.tools).last(), Some(&"write"));
}

#[test]
fn disclosure_leaves_a_list_without_discovery_whole() {
    let tools = vec![json!({"name": "read_file"}), json!({"name": "write"})];
    let mut req = request("harness-nodisc", vec![msg("user", "hi")], tools.clone());
    assert!(!disclosure::disclose(&mut req, "hi", Tier::T0, &[], true));
    assert_eq!(req.tools, tools);
}

#[test]
fn steady_keeps_the_first_order_and_appends_new_tools() {
    let id = "harness-steady";
    let tool = |n: &str| json!({"name": n});
    let mut first = vec![tool("read_file"), tool("write")];
    disclosure::steady(id, &mut first);
    let mut second = vec![tool("grep"), tool("write"), tool("read_file")];
    disclosure::steady(id, &mut second);
    assert_eq!(names(&second), ["read_file", "write", "grep"]);
}

#[test]
fn on_device_turns_keep_a_byte_identical_prefix() {
    let rt = device(32_768);
    let _on = ForceOn::with(Some(rt.clone()));
    let _tier = ForceTier::set(Tier::T1);
    let id = "harness-prefix";
    let sys = |t: &str| format!("Be brief.\n\n<turn-context>\nCurrent time: {t}\n</turn-context>");
    let ask = "read the notes in my folder";
    let first = request(
        id,
        vec![msg("system", &sys("10:00")), msg("user", ask)],
        chat_tools(),
    );
    let a = serve(&rt, &first);
    let mut second = request(
        id,
        vec![
            msg("system", &sys("10:05")),
            msg("user", ask),
            msg("assistant", "Done."),
            msg("user", ask),
        ],
        chat_tools(),
    );
    second.effort = Some("high".into());
    let b = serve(&rt, &second);

    let text = |r: &ResponsesRequest| {
        let mut i = r.input.clone();
        system_mut(&mut i).unwrap().clone()
    };
    let (pa, ca) = prefix::split(&text(&a));
    let (pb, cb) = prefix::split(&text(&b));
    assert!(pa.starts_with("Be brief."));
    assert!(pa.contains(crate::route::identity::TAG));
    assert!(!pa.contains("reasoning effort"), "{pa}");
    assert_eq!(pa, pb);
    assert!(ca.contains("10:00") && cb.contains("10:05"));
    assert_ne!(ca, cb);
    assert_eq!(
        serde_json::to_string(&a.tools).unwrap(),
        serde_json::to_string(&b.tools).unwrap()
    );
    assert!(a.tools.len() < first.tools.len());
    assert_eq!(window::current(id, 0), None);
    crate::route::local_live::note_step_here(id, true, false);
    assert_eq!(window::current(id, 1).map(|w| w.tokens), Some(32_768));
}

#[test]
fn turn_context_keeps_the_safety_closer_last() {
    let closer = nyx_core::talk::VOLATILE_SAFETY_CLOSER.trim();
    let mut input = vec![msg(
        "system",
        &format!("Prefix.\n\n<turn-context>\nTime.\n\n{closer}\n</turn-context>\n\nExtra."),
    )];
    prefix::stamp(&mut input, "grok-4", None, Some("none"));
    let text = system_mut(&mut input).unwrap().clone();
    assert_eq!(
        text,
        format!(
            "Prefix.\n\nExtra.\n\n<turn-context>\nTime.\n\n[Effort] This reply's reasoning effort: off. Say so if asked.\n\n{closer}\n</turn-context>"
        )
    );
}

fn editing(id: &str, tier: Tier) {
    with_session(id, |s| s.window = Some(window::Window::new(tier, 8_192, 0)));
}

fn call(ws: &std::path::Path, id: &str, tool: &str, args: Value) -> crate::tools::ToolOutput {
    let stop = || false;
    let ctx = crate::tools::ToolCtx {
        workspace: ws,
        desktop: None,
        stop: &stop,
        tasks: None,
        owner: None,
        session: Some(id),
        live: None,
    };
    crate::tools::dispatch(&ctx, tool, &args.to_string())
}

#[test]
fn hashline_edits_replace_labeled_lines() {
    let ws = crate::harness::test_dir("harness-hashline");
    let file = ws.join("a.txt");
    std::fs::write(&file, "one\ntwo\ntwo\nthree\n").unwrap();
    let id = "harness-hashline";
    editing(id, Tier::T1);
    let read = call(&ws, id, "read_file", json!({"target_file": "a.txt"}));
    let two = hashline::tag("two");
    assert_eq!(
        read.text,
        format!(
            "1:{}|one\n2:{two}|two\n3:{two}|two\n4:{}|three\n",
            hashline::tag("one"),
            hashline::tag("three")
        )
    );
    let edit = |old: &str, new: &str| {
        call(
            &ws,
            id,
            "search_replace",
            json!({"file_path": "a.txt", "old_string": old, "new_string": new}),
        )
    };
    let done = edit(&format!("3:{two}"), "second two");
    assert!(!done.failed, "{}", done.text);
    assert!(done
        .text
        .contains(&format!("3:{}|second two", hashline::tag("second two"))));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "one\ntwo\nsecond two\nthree\n"
    );
    let stale = edit(&format!("3:{two}-4:{}", hashline::tag("three")), "x");
    assert!(stale.failed);
    let range = format!("1:{}-2:{two}", hashline::tag("one"));
    assert!(!edit(&range, "start").failed);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "start\nsecond two\nthree\n"
    );
    assert!(!edit(&format!("2:{}", hashline::tag("second two")), "").failed);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "start\nthree\n");

    // Every tier reads and edits by labels, the largest included.
    editing(id, Tier::T3);
    let labeled = call(&ws, id, "read_file", json!({"target_file": "a.txt"}));
    assert_eq!(
        labeled.text,
        format!(
            "1:{}|start\n2:{}|three\n",
            hashline::tag("start"),
            hashline::tag("three")
        )
    );
    // A chat that is not on this device reads plain line numbers.
    let plain = call(
        &ws,
        "harness-hashline-off",
        "read_file",
        json!({"target_file": "a.txt"}),
    );
    assert_eq!(plain.text, "1|start\n2|three\n");
}

#[test]
fn local_edits_forgive_copied_labels_and_spacing() {
    let text = "fn a() {\n    let x = 1;\n    run(x);\n}\n";
    let copied = format!("2:{}|    let x = 1;", hashline::tag("    let x = 1;"));
    let r = hashline::resolve(text, &copied, "    let x = 2;")
        .unwrap()
        .unwrap();
    assert_eq!((r.at, r.old.as_str()), (9, "    let x = 1;"));
    let r = hashline::resolve(text, "let x = 1;\nrun(x);", "let y = 1;\nrun(y);")
        .unwrap()
        .unwrap();
    assert_eq!(r.old, "    let x = 1;\n    run(x);");
    assert_eq!(r.new, "    let y = 1;\n    run(y);");
    assert_eq!(hashline::resolve(text, "missing", "x"), Ok(None));
}

#[test]
fn micro_tasks_use_the_pooled_side_model_and_fall_back() {
    struct Side(bool);
    impl LocalRuntime for Side {
        fn classify(&self, _: &str, _: &[&str]) -> Result<Value, String> {
            Err("unused".into())
        }
        fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
            if self.0 {
                Ok(json!({"summary": "from the small model"}))
            } else {
                Err("down".into())
            }
        }
        fn difficulty(&self, _: &str) -> Result<Value, String> {
            Err("unused".into())
        }
    }
    let _on = ForceOn::with(Some(device(8_192)));
    let run = || {
        crate::route::local::serve("background:summarize", "a long note", &CancelToken::new())
            .unwrap()
            .text
    };
    pool::with_side(Arc::new(Side(true)), || {
        assert_eq!(run(), r#"{"summary":"from the small model"}"#);
    });
    pool::with_side(Arc::new(Side(false)), || {
        assert_eq!(run(), r#"{"summary":"from the chat model"}"#);
    });
    assert!(pool::fits("short"));
    assert!(!pool::fits(&"x".repeat(20_000)));
}

/// The real chat system prompt, as a chat turn sends it.
fn real_system() -> InputItem {
    let ws = crate::harness::test_dir("harness-fit");
    msg(
        "system",
        &crate::system_prompt_parts(
            &nyx_core::cabin_rules::cabin_static_rules(false),
            &nyx_core::personality::nyx().prompt_block(),
            &ws,
        ),
    )
}

fn tool<'a>(req: &'a ResponsesRequest, name: &str) -> &'a Value {
    req.tools
        .iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing from {:?}", names(&req.tools)))
}

fn args(t: &Value) -> Vec<&str> {
    let mut args: Vec<&str> = t["parameters"]["properties"]
        .as_object()
        .map(|p| p.keys().map(String::as_str).collect())
        .unwrap_or_default();
    args.sort_unstable();
    args
}

fn fits(req: &ResponsesRequest, n_ctx: u64) -> bool {
    use crate::route::local_fit::{reply_reserve, request_tokens};
    request_tokens(req) + reply_reserve(n_ctx) <= n_ctx
}

#[test]
fn a_trimmed_chat_keeps_the_tools_each_turn_needs_with_their_arguments() {
    for n_ctx in [8_192, 16_384] {
        let rt = device(n_ctx);
        let _on = ForceOn::with(Some(rt.clone()));
        let _tier = ForceTier::set(Tier::T1);
        let id = format!("harness-trimmed-{n_ctx}");
        let mut input = vec![real_system()];
        let mut turn = |ask: &str| {
            if input.len() > 1 {
                input.push(msg("assistant", "Done."));
            }
            input.push(msg("user", ask));
            crate::tools::registry::begin_turn(&id);
            let sent = serve(&rt, &request(&id, input.clone(), chat_tools()));
            assert!(fits(&sent, n_ctx), "{n_ctx}: {ask}");
            (sent, input.clone())
        };
        // Three other tools come first, then the chat outgrows the window.
        turn("what do you remember about me");
        for i in 0..40 {
            turn(&format!("question {i} {}", "filler ".repeat(200)));
        }

        let (sent, _) = turn("remind me in 30 minutes");
        assert!(
            format!("{:?}", sent.input[0]).contains(crate::route::local_fit::TRIMMED_NOTE),
            "{n_ctx}: history was trimmed"
        );
        let kept = args(tool(&sent, "follow_up"));
        for arg in ["action", "text", "in_minutes"] {
            assert!(kept.contains(&arg), "{n_ctx} {arg}: {kept:?}");
        }
        let (sent, _) = turn("take a screenshot");
        assert_eq!(args(tool(&sent, "look_at_screen")), ["monitor"]);
        let (sent, _) = turn("what's new in my pulse");
        assert!(args(tool(&sent, "pulse_read")).contains(&"query"));
        let (sent, _) = turn("recall what you know about my dog");
        assert!(args(tool(&sent, "recall_memory")).contains(&"query"));

        // A tool the model loads by name is in the next step.
        let (sent, mut input) = turn("and what about tomorrow");
        assert!(!names(&sent.tools).contains(&"diagnose"));
        let loaded = crate::tools::registry::run_load_tool_schema(&json!({"name": "diagnose"}));
        assert!(!loaded.failed, "{}", loaded.text);
        input.push(InputItem::FunctionCall {
            call_id: "load-1".into(),
            name: "load_tool_schema".into(),
            arguments: r#"{"name":"diagnose"}"#.into(),
        });
        input.push(InputItem::FunctionCallOutput {
            call_id: "load-1".into(),
            output: loaded.text,
        });
        let next = serve(&rt, &request(&id, input, chat_tools()));
        assert!(fits(&next, n_ctx));
        tool(&next, "diagnose");
    }
}

#[test]
fn print_lab_on_an_8k_window_keeps_the_slicer_for_a_slice_ask() {
    let rt = device(8_192);
    let _on = ForceOn::with(Some(rt.clone()));
    let _tier = ForceTier::set(Tier::T0);
    let id = "shell-printlab-harness-fit";
    crate::tools::registry::begin_turn(id);
    crate::tools::registry::ensure_pinned_tools(id);
    let state = r#"{"printer":{"status":"idle","filament":"PLA"},"history":["repair","inspect"]}"#;
    let ask = format!(
        "slice the bracket model\n\n{}\n{}{}",
        nyx_core::ATTACHED_CONTEXT_HEADER,
        nyx_core::at_context::PRINT_LAB_LEAD,
        crate::fence_print_lab_context(state)
    );
    assert_eq!(
        nyx_core::at_context::without_print_lab(&ask),
        "slice the bracket model"
    );
    let sent = serve(
        &rt,
        &request(id, vec![real_system(), msg("user", &ask)], chat_tools()),
    );
    assert!(fits(&sent, 8_192));
    let slice = tool(&sent, "print3d_slice");
    let kept = args(slice);
    for arg in ["model", "process", "filaments"] {
        assert!(kept.contains(&arg), "{arg}: {kept:?}");
    }
    let desc = slice["description"].as_str().unwrap();
    assert!(desc.contains("Slice Print Lab models"), "{desc}");
}

// ---- full tool access ----

fn gate(readonly: bool) -> Gate {
    Gate {
        mode: PermMode::Always,
        readonly_session: readonly,
        attended: true,
        desktop: false,
    }
}

fn brief(intent: Intent, domain: &str) -> Brief {
    Brief {
        intent,
        domain: domain.into(),
        by: "rules".into(),
        confidence: 100,
        ..Default::default()
    }
}

fn project(id: &str) {
    crate::code_guard::set(id, Some(Arc::new(|_, _, _| None)));
    crate::code_guard::set_project_chat(id, true);
}

fn unbind(id: &str) {
    crate::code_guard::set(id, None);
    crate::code_guard::set_project_chat(id, false);
    crate::code_guard::set_chat_only(id, false);
}

fn fcall(id: &str, name: &str, args: Value) -> TurnOutput {
    TurnOutput {
        calls: vec![FunctionCall {
            call_id: id.into(),
            name: name.into(),
            arguments: args.to_string(),
        }],
        ..Default::default()
    }
}

type Probe = Box<dyn FnOnce(&ResponsesRequest) + Send>;

/// A model that answers each request from a script and keeps what it got.
struct Scripted {
    script: Mutex<Vec<TurnOutput>>,
    sent: Mutex<Vec<ResponsesRequest>>,
    /// Runs on the first request, inside the turn.
    probe: Mutex<Option<Probe>>,
}

impl Scripted {
    fn new(script: Vec<TurnOutput>) -> Arc<Self> {
        Arc::new(Self {
            script: Mutex::new(script),
            sent: Mutex::default(),
            probe: Mutex::default(),
        })
    }

    fn answer(&self, req: &ResponsesRequest) -> TurnOutput {
        self.sent.lock().unwrap().push(req.clone());
        if let Some(probe) = self.probe.lock().unwrap().take() {
            probe(req);
        }
        let mut script = self.script.lock().unwrap();
        if script.is_empty() {
            TurnOutput {
                text: "All set.".into(),
                ..Default::default()
            }
        } else {
            script.remove(0)
        }
    }
}

impl LocalRuntime for Scripted {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({"label": labels.first().copied().unwrap_or("routine"), "score": 1.0}))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({"summary": "noted"}))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Ok(json!({"d": 0.2}))
    }
    fn context_tokens(&self) -> Option<u64> {
        Some(65_536)
    }
    fn chat_tools(&self, req: &ResponsesRequest, _: &CancelToken) -> Result<TurnOutput, String> {
        Ok(self.answer(req))
    }
}

struct Online(Arc<Scripted>);

impl ModelClient for Online {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _: &CancelToken,
        _: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        Ok(self.0.answer(req))
    }
}

struct Never;
impl crate::run::HaltCheck for Never {
    fn halted(&self) -> bool {
        false
    }
}

fn run_turn(
    client: &dyn ModelClient,
    ws: &std::path::Path,
    id: &str,
    model: &str,
    gate: Gate,
    ask: &str,
) -> Vec<InputItem> {
    let input = crate::run::LoopIn {
        client,
        workspace: ws,
        model,
        effort: None,
        system: "You help.",
        conversation_id: id,
        max_turns: 6,
        usage_base: crate::client::Usage::default(),
        cancel: &CancelToken::new(),
        steer: &crate::run::SteerQueue::new(),
        halt: &Never,
        gate,
        desktop: None,
        permits: &crate::gate::ClosedPermits,
        perms: None,
        context_length: 65_536,
        tasks: None,
        depth: 0,
        agent_id: None,
        shared_client: None,
        shared_permits: None,
        shared_desktop: None,
        plan: Default::default(),
    };
    let mut history = Vec::new();
    crate::run_loop(&input, &mut history, ask, None, &mut |_| {});
    history
}

fn output(history: &[InputItem], id: &str) -> String {
    history
        .iter()
        .find_map(|i| match i {
            InputItem::FunctionCallOutput { call_id, output } if call_id == id => {
                Some(output.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no output for {id}: {history:?}"))
}

fn index_of(id: &str) -> Vec<String> {
    registry::bind_session(id);
    registry::deferred_index()
        .lines()
        .filter_map(|l| l.split(" — ").next())
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect()
}

/// Every tool an online turn in a chat like `id` can call, up front or
/// after one load.
fn reachable_online(id: &str, gate: &Gate) -> Vec<String> {
    registry::begin_turn(id);
    let tools = crate::tools::schemas_for(gate);
    let mut all: Vec<String> = names(&tools).into_iter().map(str::to_string).collect();
    for n in index_of(id) {
        if !registry::run_load_tool_schema(&json!({"name": n})).failed {
            all.push(n);
        }
    }
    all.sort();
    all.dedup();
    all
}

/// Tools of `all` that `req` neither shows nor reaches in one load.
fn out_of_reach(id: &str, req: &ResponsesRequest, all: &[String]) -> Vec<String> {
    registry::bind_session(id);
    let shown = names(&req.tools);
    let can_load = shown.contains(&"load_tool_schema");
    all.iter()
        .filter(|n| !shown.contains(&n.as_str()))
        .filter(|n| !can_load || registry::run_load_tool_schema(&json!({"name": n})).failed)
        .cloned()
        .collect()
}

#[test]
fn every_tool_an_online_turn_reaches_is_one_load_away_locally() {
    let dir = crate::harness::test_dir("r7-parity");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
    let _online = nyx_core::offline::force_for_thread(false);
    let _tier = ForceTier::set(Tier::T1);
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cases = [
        ("plain", false, false, brief(Intent::Task, "general")),
        ("plain-code", false, false, brief(Intent::Task, "code")),
        ("plain-ro", false, true, brief(Intent::Task, "general")),
        ("project", true, false, brief(Intent::Task, "code")),
        ("project-ro", true, true, brief(Intent::Repair, "code")),
        ("project-ask", true, false, brief(Intent::Question, "code")),
    ];
    for (case, bound, readonly, b) in cases {
        let setup = |id: &str| {
            if bound {
                project(id);
            }
            crate::checkpoint::set_turn_brief(id, b.clone());
        };
        let (on, off) = (format!("r7-on-{case}"), format!("r7-off-{case}"));
        setup(&on);
        setup(&off);
        let all = reachable_online(&on, &gate(readonly));
        assert!(all.iter().any(|n| n == "web_search"), "{case}: {all:?}");
        assert_eq!(all.iter().any(|n| n == "write"), !readonly, "{case}");

        let rt = Scripted::new(Vec::new());
        let missing = Arc::new(Mutex::new(None));
        let (seen, id, want) = (missing.clone(), off.clone(), all.clone());
        *rt.probe.lock().unwrap() = Some(Box::new(move |req| {
            *seen.lock().unwrap() = Some(out_of_reach(&id, req, &want));
        }));
        let _on = ForceOn::with(Some(rt.clone()));
        let unused = Online(Scripted::new(Vec::new()));
        run_turn(
            &unused,
            &ws,
            &off,
            "local:small",
            gate(readonly),
            "fix the parser in src/lib.rs",
        );
        let first = rt.sent.lock().unwrap()[0].clone();
        assert!(first.tools.len() < all.len(), "{case}");
        assert_eq!(
            missing.lock().unwrap().take(),
            Some(Vec::new()),
            "{case}: {:?}",
            names(&first.tools)
        );
        if readonly {
            registry::bind_session(&off);
            let no = registry::run_load_tool_schema(&json!({"name": "write"}));
            assert!(no.failed, "{case}: {}", no.text);
        }
        unbind(&on);
        unbind(&off);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_chat_without_a_project_still_gets_no_code_tools() {
    let rt = device(65_536);
    let _on = ForceOn::with(Some(rt.clone()));
    let id = "r7-chat-only";
    crate::code_guard::set_chat_only(id, true);
    crate::checkpoint::set_turn_brief(id, brief(Intent::Task, "code"));
    crate::code_guard::set_chat_only("r7-chat-only-ref", true);
    let all = reachable_online("r7-chat-only-ref", &gate(false));
    assert!(!all.iter().any(|n| n == "repo_map"), "{all:?}");
    registry::begin_turn(id);
    let sent = serve(
        &rt,
        &request(
            id,
            vec![msg("user", "fix the bug in main.rs")],
            chat_tools(),
        ),
    );
    assert_eq!(out_of_reach(id, &sent, &all), Vec::<String>::new());
    let no = registry::run_load_tool_schema(&json!({"name": "repo_map"}));
    assert!(no.failed, "{}", no.text);
    unbind(id);
    unbind("r7-chat-only-ref");
}

struct Web;
impl crate::tools::PageFetch for Web {
    fn resolve(&self, _: &str, _: u16) -> Result<Vec<std::net::IpAddr>, String> {
        Ok(vec![std::net::IpAddr::from([93, 184, 216, 34])])
    }
    fn get(&self, _: &str) -> Result<crate::tools::FetchResp, String> {
        Ok(crate::tools::FetchResp {
            status: 200,
            location: None,
            content_type: "text/html".into(),
            body: br#"<a class="result-link" href="https://example.org/parser">Parser guide</a>"#
                .to_vec(),
        })
    }
}

fn web() -> crate::tools::ports::Guard {
    crate::tools::ports::enter(crate::tools::ports::Ports {
        fetch: Some(Arc::new(Web) as Arc<dyn crate::tools::PageFetch>),
        ..Default::default()
    })
}

#[test]
fn a_local_project_task_loads_and_runs_web_search() {
    let dir = crate::harness::test_dir("r7-web");
    let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
    let _online = nyx_core::offline::force_for_thread(false);
    let _tier = ForceTier::set(Tier::T1);
    let _web = web();
    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let id = "r7-web-project";
    project(id);
    crate::checkpoint::set_turn_brief(id, brief(Intent::Task, "code"));
    let rt = Scripted::new(vec![
        fcall("c1", "load_tool_schema", json!({"name": "web_search"})),
        fcall("c2", "web_search", json!({"query": "r7 parser guide"})),
    ]);
    let _on = ForceOn::with(Some(rt.clone()));
    let unused = Online(Scripted::new(Vec::new()));
    let history = run_turn(
        &unused,
        &ws,
        id,
        "local:small",
        gate(false),
        "fix the parser in src/lib.rs",
    );
    unbind(id);
    let sent = rt.sent.lock().unwrap().clone();
    assert!(sent.len() >= 3, "{history:?}");
    let first = names(&sent[0].tools);
    assert_eq!(
        &first[..7],
        [
            "tool_search",
            "load_tool_schema",
            "read_file",
            "search_replace",
            "run_terminal_command",
            "grep",
            "write"
        ]
    );
    assert!(!first.contains(&"web_search"), "{first:?}");
    let index = tool(&sent[0], "tool_search")["description"]
        .as_str()
        .unwrap();
    assert!(index.contains("web_search"), "{index}");
    assert_eq!(names(&sent[1].tools).last(), Some(&"web_search"));
    let found = output(&history, "c2");
    assert!(found.contains("https://example.org/parser"), "{found}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_coding_ask_for_the_web_shows_web_search_up_front() {
    let _online = nyx_core::offline::force_for_thread(false);
    let rt = device(65_536);
    let _on = ForceOn::with(Some(rt.clone()));
    let _tier = ForceTier::set(Tier::T0);
    let id = "r7-web-ask";
    project(id);
    crate::checkpoint::set_turn_brief(id, brief(Intent::Task, "code"));
    registry::begin_turn(id);
    let ask = "look up the serde rename attribute and fix src/lib.rs";
    let sent = serve(&rt, &request(id, vec![msg("user", ask)], chat_tools()));
    assert_eq!(names(&sent.tools)[7], "web_search");
    // The cheap lane a chat's own step may run in keeps the same reach.
    let id2 = "r7-web-quick";
    project(id2);
    crate::checkpoint::set_turn_brief(id2, brief(Intent::Task, "code"));
    registry::begin_turn(id2);
    let req = request(id2, vec![msg("user", ask)], chat_tools());
    crate::route::local::serve_request("chat:quick", &req, &CancelToken::new()).unwrap();
    let quick = rt.sent.lock().unwrap().last().unwrap().clone();
    assert_eq!(names(&quick.tools), names(&sent.tools));
    unbind(id);
    unbind(id2);
}

#[test]
fn a_local_only_project_task_keeps_web_tools_out() {
    let dir = crate::harness::test_dir("r7-local-only");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _scope = crate::code_panel::TestSessionScope::enter();
    let _web = web();
    let ws = dir.join("proj");
    std::fs::create_dir_all(&ws).unwrap();
    crate::code_panel::save_settings(
        &dir,
        &ws,
        crate::code_panel::PanelSettings {
            code_local_only: true,
            ..Default::default()
        },
    )
    .unwrap();
    let id = "r7-local-only";
    crate::code_panel::bind_session(id, &dir, Some(&ws));
    project(id);
    crate::checkpoint::set_turn_brief(id, brief(Intent::Task, "code"));
    let rt = device(65_536);
    let _on = ForceOn::with(Some(rt.clone()));
    registry::begin_turn(id);
    let first = serve(
        &rt,
        &request(
            id,
            vec![msg("user", "look up the serde docs and fix src/lib.rs")],
            chat_tools(),
        ),
    );
    assert!(names(&first.tools).contains(&"load_tool_schema"));
    assert!(!names(&first.tools).contains(&"web_search"));
    let index = tool(&first, "tool_search")["description"].as_str().unwrap();
    assert!(!index.contains("web_"), "{index}");
    let ctx = crate::tools::ToolCtx {
        workspace: &ws,
        desktop: None,
        stop: &|| false,
        tasks: None,
        owner: None,
        session: Some(id),
        live: None,
    };
    for (name, args) in [
        ("load_tool_schema", r#"{"name":"web_fetch"}"#),
        ("web_search", r#"{"query":"r7 private"}"#),
    ] {
        let out = crate::tools::dispatch_for_job(&ctx, name, args, None);
        assert!(
            out.text.contains("stays on this computer"),
            "{name}: {}",
            out.text
        );
    }
    registry::bind_session(id);
    for n in ["video_generate", "image_generate"] {
        let no = registry::run_load_tool_schema(&json!({"name": n}));
        assert!(
            no.text.contains("stays on this computer"),
            "{n}: {}",
            no.text
        );
    }
    let found = registry::run_tool_search(&json!({"query": "web_fetch"}));
    assert!(
        found.text.starts_with("No deferred tools"),
        "{}",
        found.text
    );
    unbind(id);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_offline_coding_turn_holds_back_web_tools_only() {
    let rt = device(65_536);
    let _on = ForceOn::with(Some(rt.clone()));
    let _down = crate::route::connectivity::ForceOffline::on();
    let id = "r7-offline";
    project(id);
    crate::checkpoint::set_turn_brief(id, brief(Intent::Task, "code"));
    registry::begin_turn(id);
    let sent = serve(
        &rt,
        &request(id, vec![msg("user", "fix src/lib.rs")], chat_tools()),
    );
    assert!(names(&sent.tools).contains(&"tool_search"));
    let no = registry::run_load_tool_schema(&json!({"name": "web_search"}));
    assert!(no.failed, "{}", no.text);
    let yes = registry::run_load_tool_schema(&json!({"name": "diagnose"}));
    assert!(!yes.failed, "{}", yes.text);
    unbind(id);
}

#[test]
fn always_local_holds_back_web_tools_in_a_coding_turn() {
    use crate::route::route_mode::{save, RouteMode};
    let dir = crate::harness::test_dir("r7-always-local");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _online = nyx_core::offline::force_for_thread(false);
    let rt = device(65_536);
    let _on = ForceOn::with(Some(rt.clone()));
    let load = |id: &str| {
        project(id);
        crate::checkpoint::set_turn_brief(id, brief(Intent::Task, "code"));
        registry::begin_turn(id);
        serve(
            &rt,
            &request(id, vec![msg("user", "fix src/lib.rs")], chat_tools()),
        );
        let out = registry::run_load_tool_schema(&json!({"name": "web_search"}));
        unbind(id);
        out
    };
    let open = load("r7-mode-auto");
    assert!(!open.failed, "{}", open.text);
    save(&dir, RouteMode::AlwaysLocal).unwrap();
    let held = load("r7-mode-local");
    assert!(
        held.text.contains("stays on this computer"),
        "{}",
        held.text
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parked_tools_outside_the_registry_load_locally() {
    let id = "r7-parked";
    registry::begin_turn(id);
    let mut tools = chat_tools();
    let at = tools
        .iter()
        .position(|t| t["name"] == "ask_user_question")
        .unwrap();
    let parked = tools.remove(at);
    registry::note_parked_tools(
        id,
        vec![(
            "ask_user_question".into(),
            "ask_user_question — Ask [parked]".into(),
        )],
    );
    disclosure::note_parked(id, vec![parked]);
    let mut req = request(id, vec![msg("user", "hello")], tools.clone());
    assert!(disclosure::disclose(&mut req, "hello", Tier::T0, &[], true));
    let got = registry::run_load_tool_schema(&json!({"name": "ask_user_question"}));
    assert!(!got.failed, "{}", got.text);
    let mut next = request(id, vec![msg("user", "hello")], tools);
    disclosure::disclose(&mut next, "hello", Tier::T0, &[], false);
    assert_eq!(names(&next.tools).last(), Some(&"ask_user_question"));
    registry::note_parked_tools(id, Vec::new());
}

const WEAK: &str = "local:qwen2.5-coder-7b-instruct-q4_k_m";
const MIDDLE: &str = "local:qwen3-coder-30b-a3b-instruct-q4_k_m";
const STRONG: &str = "local:qwen3-coder-next-80b-a3b-q4_k_m";
const STRONGEST: &str = "local:muse-glimmer-1.5-30b-q4_k";

fn coding_step(id: &str, model: &str, n_ctx: u64, system: InputItem) -> ResponsesRequest {
    let rt = device(n_ctx);
    let _on = ForceOn::with(Some(rt.clone()));
    project(id);
    crate::checkpoint::set_turn_brief(id, brief(Intent::Task, "code"));
    registry::begin_turn(id);
    let mut req = request(
        id,
        vec![system, msg("user", "fix the bug in src/parser.rs")],
        chat_tools(),
    );
    req.model = model.into();
    let sent = serve(&rt, &req);
    unbind(id);
    sent
}

#[test]
fn the_tool_budget_follows_the_model_and_its_window() {
    let _tier = ForceTier::set(Tier::T3);
    let shown = |id: &str, model: &str, n_ctx: u64| {
        coding_step(id, model, n_ctx, msg("system", "You help."))
            .tools
            .len()
            - 2
    };
    assert_eq!(shown("r7-b1", WEAK, 131_072), 8);
    assert_eq!(shown("r7-b2", MIDDLE, 131_072), 10);
    assert_eq!(shown("r7-b3", STRONG, 131_072), 12);
    assert_eq!(shown("r7-b4", STRONGEST, 131_072), 14);
    assert_eq!(shown("r7-b5", STRONGEST, 16_384), 10);
    assert_eq!(shown("r7-b6", STRONGEST, 8_192), 8);
}

#[test]
fn the_default_coding_set_costs_at_most_a_tenth_more() {
    use crate::route::local_fit::request_tokens;
    let _tier = ForceTier::set(Tier::T3);
    let id = "r7-cost-old";
    project(id);
    let ask = "fix the bug in src/parser.rs";
    let mut old = request(
        id,
        vec![real_system(), msg("user", ask)],
        crate::slim_profile::coding_tools(&gate(false), &(id, "local:small", ask)),
    );
    unbind(id);
    crate::slim_profile::apply_slim_local_profile_for_model(&mut old.input, ask, "local:small");
    prefix::stamp(&mut old.input, "local:small", None, Some("low"));
    let before = request_tokens(&old);
    for (i, model) in [WEAK, MIDDLE, STRONG, "local:small"]
        .into_iter()
        .enumerate()
    {
        let sent = coding_step(&format!("r7-cost-{i}"), model, 65_536, real_system());
        assert!(names(&sent.tools).contains(&"tool_search"));
        let after = request_tokens(&sent);
        assert!(after * 100 <= before * 110, "{model}: {before} -> {after}");
    }
}

#[test]
fn the_domain_preloads_its_tools() {
    use nyx_core::local_facts::routing::Domain;
    let shown = |id: &str, domain: Option<Domain>| -> Vec<String> {
        registry::begin_turn(id);
        let mut req = request(id, vec![msg("user", "go ahead with that")], chat_tools());
        let plan = disclosure::Plan {
            budget: 10,
            domain,
            coding: false,
        };
        assert!(disclosure::disclose_for(
            &mut req,
            "go ahead with that",
            plan,
            &[],
            true
        ));
        names(&req.tools)[2..]
            .iter()
            .map(|n| n.to_string())
            .collect()
    };
    let none = shown("r7-d0", None);
    assert!(!none.contains(&"todo_write".to_string()), "{none:?}");
    assert_eq!(
        &shown("r7-d1", Some(Domain::Agentic))[..2],
        ["run_terminal_command", "todo_write"]
    );
    assert_eq!(
        &shown("r7-d2", Some(Domain::LongContext))[..2],
        ["grep", "session_search"]
    );
    assert_eq!(
        &shown("r7-d3", Some(Domain::Code))[..2],
        ["read_file", "search_replace"]
    );
    assert_eq!(shown("r7-d4", Some(Domain::Chat)), none);
}

#[test]
fn the_interim_domain_comes_from_a_confident_brief() {
    use nyx_core::local_facts::routing::Domain;
    let id = "r7-interim";
    let of = |b: Brief| {
        crate::checkpoint::set_turn_brief(id, b);
        disclosure::interim_domain(id, "hello", false)
    };
    assert_eq!(disclosure::interim_domain(id, "hello", false), None);
    assert_eq!(of(brief(Intent::Repair, "system")), Some(Domain::Agentic));
    assert_eq!(of(brief(Intent::Task, "code")), Some(Domain::Code));
    assert_eq!(of(brief(Intent::Research, "web")), Some(Domain::Reasoning));
    assert_eq!(
        of(brief(Intent::Creative, "general")),
        Some(Domain::Writing)
    );
    assert_eq!(of(brief(Intent::Question, "general")), Some(Domain::Chat));
    assert_eq!(
        disclosure::interim_domain(id, &"a".repeat(20_000), false),
        Some(Domain::LongContext)
    );
    let mut unsure = brief(Intent::Task, "general");
    unsure.confidence = 20;
    assert_eq!(of(unsure), None);
}

fn system_of(req: &ResponsesRequest) -> String {
    let mut input = req.input.clone();
    system_mut(&mut input).unwrap().clone()
}

#[test]
fn the_prompt_profile_follows_the_model_that_answers() {
    use crate::slim_profile::{pick_model_size_profile, ModelSizeProfile::*};
    assert_eq!(pick_model_size_profile(MIDDLE), Small);
    assert_eq!(pick_model_size_profile(STRONG), Mid);
    assert_eq!(pick_model_size_profile(STRONGEST), Large);

    let full = crate::prompt::template_body();
    let lean = crate::prompt::lean_template_body();
    let rules = "<agents>\n# AGENTS.md\n\n## Gardening\nWater the tomatoes on Sunday.\n</agents>";
    let sys = || msg("system", &format!("{}\n\n{rules}", full.trim()));

    let small = system_of(&coding_step("r7-p1", MIDDLE, 65_536, sys()));
    assert!(small.starts_with(lean.trim()), "{small}");
    assert!(small.contains("## Tool Examples"), "{small}");
    assert!(!small.contains("tomatoes"), "{small}");

    let mid = system_of(&coding_step("r7-p2", STRONG, 65_536, sys()));
    assert!(mid.starts_with(lean.trim()), "{mid}");
    assert!(!mid.contains("## Tool Examples"), "{mid}");
    assert!(mid.contains("tomatoes"), "{mid}");

    let large = system_of(&coding_step("r7-p3", STRONGEST, 131_072, sys()));
    assert!(large.starts_with(full.trim()), "{large}");
    assert!(large.contains("tomatoes"), "{large}");

    // A strong model in a small window reads the small prompt.
    let tight = system_of(&coding_step("r7-p4", STRONG, 16_384, sys()));
    assert!(tight.contains("## Tool Examples"), "{tight}");
}

#[test]
fn a_prompt_prepared_for_another_model_is_rebuilt_for_the_one_answering() {
    let ws = crate::harness::test_dir("r7-rebuild");
    std::fs::write(ws.join("lib.rs"), "pub fn parse_line() -> u8 { 1 }\n").unwrap();
    let id = "r7-rebuild";
    let mut wire = vec![real_system()];
    let mut nested = crate::prompt::NestedAgents::new(&ws);
    crate::slim_profile::apply_session_prompt(
        (id, &gate(false)),
        &mut wire,
        &mut nested,
        &ws,
        "local:small",
        "fix the bug in src/parser.rs",
        65_536,
    );
    assert!(system_mut(&mut wire).unwrap().contains("## Tool Examples"));
    let sent = system_of(&coding_step(id, STRONG, 65_536, wire.remove(0)));
    assert!(!sent.contains("## Tool Examples"), "{sent}");
    assert_eq!(sent.matches("<repo_map ").count(), 1, "{sent}");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn tool_examples_name_only_tools_present() {
    use crate::slim_profile::tool_examples;
    assert_eq!(
        tool_examples(&["read_file", "grep", "tool_search", "load_tool_schema"]),
        "## Tool Examples\n\
- a tool you need is missing -> `tool_search`, then `load_tool_schema` with its name\n\
- \"where is parse_line used\" -> `grep`, then `read_file`"
    );
    assert_eq!(
        tool_examples(&[
            "read_file",
            "search_replace",
            "run_terminal_command",
            "grep",
            "tool_search",
            "load_tool_schema"
        ]),
        "## Tool Examples\n\
- \"fix src/lib.rs\" -> `read_file`, `search_replace`, then test with `run_terminal_command`\n\
- a tool you need is missing -> `tool_search`, then `load_tool_schema` with its name"
    );
    assert_eq!(tool_examples(&["web_search"]), "");

    let rt = device(65_536);
    let _on = ForceOn::with(Some(rt.clone()));
    let id = "r7-examples-ro";
    project(id);
    crate::checkpoint::set_turn_brief(id, brief(Intent::Task, "code"));
    registry::begin_turn(id);
    let sent = serve(
        &rt,
        &request(
            id,
            vec![msg("system", "You help."), msg("user", "fix src/lib.rs")],
            crate::tools::schemas_for(&gate(true)),
        ),
    );
    unbind(id);
    let text = system_of(&sent);
    let block = &text[text.find("## Tool Examples").expect("examples")..];
    let block = block.split("\n\n").next().unwrap();
    let named: Vec<&str> = block.split('`').skip(1).step_by(2).collect();
    assert_eq!(
        named,
        ["tool_search", "load_tool_schema", "grep", "read_file"]
    );
    for n in named {
        assert!(names(&sent.tools).contains(&n), "{n}");
    }
}
