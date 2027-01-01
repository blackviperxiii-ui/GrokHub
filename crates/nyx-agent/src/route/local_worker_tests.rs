use super::*;
use crate::work_order::{Format, Report, Target, WorkOrder};

fn order(size: Size, writes: &[&str], steps: usize) -> WorkOrder {
    WorkOrder {
        title: String::new(),
        goal: "do it".into(),
        context: Default::default(),
        steps: (0..steps).map(|i| format!("step {i}")).collect(),
        constraints: Vec::new(),
        invariants: Vec::new(),
        verify: String::new(),
        target: Target {
            writes: writes.iter().map(|s| (*s).to_string()).collect(),
            reads: Vec::new(),
            symbols: Vec::new(),
        },
        acceptance: vec![crate::work_order::Check::File {
            path: "out.txt".into(),
        }],
        report: Report {
            format: Format::Plain,
            max_words: None,
        },
        size,
        tier: Default::default(),
        depends_on: Vec::new(),
        continues: String::new(),
        isolation: String::new(),
    }
}

#[test]
fn admits_only_small_single_write_short_orders() {
    assert!(admits(&order(Size::Small, &[], 1)));
    assert!(admits(&order(Size::Small, &["a.rs"], 3)));
    assert!(admits(&order(Size::Small, &["a.rs"], 8)));
    assert!(!admits(&order(Size::Medium, &["a.rs"], 1)));
    assert!(!admits(&order(Size::Large, &[], 1)));
    assert!(!admits(&order(Size::Small, &["a.rs", "b.rs"], 1)));
    assert!(!admits(&order(Size::Small, &["a.rs"], 9)));
    assert_eq!(skip_why(&order(Size::Medium, &[], 1)), Some(SkipWhy::Size));
    assert_eq!(
        skip_why(&order(Size::Small, &["a", "b"], 1)),
        Some(SkipWhy::Writes)
    );
    assert_eq!(skip_why(&order(Size::Small, &[], 9)), Some(SkipWhy::Rounds));
}

#[test]
fn empty_steps_count_as_one_round() {
    let mut o = order(Size::Small, &[], 0);
    o.steps.clear();
    assert_eq!(rounds_hint(&o), 1);
    assert!(admits(&o));
}

#[test]
fn local_rung_skips_worker_high() {
    assert_eq!(next_rung_local(Rung::Worker), Some(Rung::Lead));
    assert_eq!(next_rung_local(Rung::WorkerHigh), Some(Rung::Lead));
    assert_eq!(next_rung_local(Rung::Lead), None);
}

#[test]
fn quant_pref_ranks_q8_above_q4() {
    assert!(quant_pref("model-Q8_0.gguf") > quant_pref("model-Q6_K.gguf"));
    assert!(quant_pref("model-Q6_K.gguf") > quant_pref("model-Q5_K_M.gguf"));
    assert!(quant_pref("model-Q5_K_M.gguf") > quant_pref("model-Q4_K_M.gguf"));
    assert_eq!(quant_pref("model-bf16.gguf"), 0);
}

#[test]
fn tool_grammar_keeps_jinja_only_when_help_lists_it() {
    let _guard = ToolGrammarCapsGuard::set(ToolGrammarCaps::default());
    let mut with = vec!["--host".into(), "--jinja".into(), "--port".into()];
    let mut known_without = with.clone();
    let mut unknown = with.clone();
    let mut opts = std::collections::BTreeSet::new();
    opts.insert("--jinja".into());
    opts.insert("--grammar".into());
    let caps_with = apply_tool_grammar(&mut with, &opts);
    assert!(with.iter().any(|a| a == "--jinja"));
    assert!(!caps_with.jinja_stripped);
    assert!(!caps_with.force_schema_check);
    assert!(caps_with.accepts_gbnf);
    assert!(!force_schema_check());

    let mut no_jinja = std::collections::BTreeSet::new();
    no_jinja.insert("--threads".into());
    no_jinja.insert("--grammar".into());
    let caps_without = apply_tool_grammar(&mut known_without, &no_jinja);
    assert!(!known_without.iter().any(|a| a == "--jinja"));
    assert!(caps_without.jinja_stripped);
    assert!(caps_without.force_schema_check);
    assert!(caps_without.accepts_gbnf);
    assert!(jinja_stripped());
    assert!(force_schema_check());
    assert!(force_schema_check_for_turn(true));
    assert!(!force_schema_check_for_turn(false));
    assert!(accepts_gbnf());

    // Empty probe keeps jinja (fail open) and clears stripped capability flag.
    let caps_unknown = apply_tool_grammar(&mut unknown, &std::collections::BTreeSet::new());
    assert!(unknown.iter().any(|a| a == "--jinja"));
    assert!(!caps_unknown.jinja_stripped);
    assert!(!caps_unknown.force_schema_check);
    assert!(!force_schema_check());
    assert!(!force_schema_check_for_turn(true));
}

#[test]
fn minimal_tool_call_gbnf_constrains_names_and_required_mode() {
    assert!(MINIMAL_TOOL_CALL_GBNF.contains("root ::= tool-call | reply-obj"));
    assert!(MINIMAL_TOOL_CALL_GBNF.contains("tool-call ::="));
    assert!(MINIMAL_TOOL_CALL_GBNF.contains("object ::="));

    let optional = tool_call_gbnf(&["read_file", "grep"], false);
    assert!(optional.starts_with("root ::= tool-call | reply-obj\n"));
    assert!(optional.contains(r#"tool-name ::= ("\"read_file\"" | "\"grep\"") ws"#));

    let required = tool_call_gbnf(&["read_file"], true);
    assert!(required.starts_with("root ::= tool-call\n"));
    assert!(required.contains(r#"tool-name ::= ("\"read_file\"") ws"#));

    let mut body = serde_json::json!({
        "model": "local",
        "response_format": {"type": "json_schema"},
        "json_schema": {"type": "object"}
    });
    assert!(!apply_tool_call_gbnf(
        &mut body,
        &["read_file"],
        false,
        false
    ));
    assert!(body.get("grammar").is_none());
    assert!(body.get("response_format").is_some());

    assert!(apply_tool_call_gbnf(&mut body, &["read_file"], true, true));
    assert!(body.get("response_format").is_none());
    assert!(body.get("json_schema").is_none());
    let grammar = body["grammar"].as_str().expect("grammar string");
    assert!(grammar.starts_with("root ::= tool-call\n"));
    assert!(grammar.contains(r#"\"read_file\""#));
}

#[test]
fn same_failing_tool_twice_stops_the_worker() {
    clear_fails();
    set_on_worker(false);
    assert!(!note_tool_fail("read_file", r#"{"path":"a"}"#));
    set_on_worker(true);
    assert!(!note_tool_fail("read_file", r#"{"path":"a"}"#));
    assert!(note_tool_fail("read_file", r#"{"path":"a"}"#));
    clear_fails();
    assert!(!note_tool_fail("read_file", r#"{"path":"a"}"#));
    assert!(!note_tool_fail("write", r#"{"path":"a"}"#));
    set_on_worker(false);
}
