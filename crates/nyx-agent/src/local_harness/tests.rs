use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use crate::client::{CancelToken, ContentPart, InputItem, ResponsesRequest, TurnOutput};
use crate::gate::{Gate, PermMode};
use crate::route::local::{ForceOn, LocalRuntime};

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
