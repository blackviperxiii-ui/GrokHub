use super::*;
use crate::local_facts::routing::{Level, SkillSource};
use crate::local_skills::record::{for_catalog, ranked, Memory};

const SWITCH_TOOLS: &str =
    "{% if tools %}<tool_call>{% endif %}{% if enable_thinking is defined and enable_thinking is false %}<think></think>{% endif %}";

fn text(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u64).to_le_bytes());
    out.extend(s.as_bytes());
}

fn gguf_bytes() -> Vec<u8> {
    let mut kv = Vec::new();
    let mut keys = 0u64;
    let mut key = |kv: &mut Vec<u8>, k: &str, t: u32| {
        text(kv, k);
        kv.extend(t.to_le_bytes());
        keys += 1;
    };
    for (k, v) in [
        ("general.architecture", "acme"),
        ("general.name", "Acme Coder"),
        ("tokenizer.chat_template", SWITCH_TOOLS),
    ] {
        key(&mut kv, k, 8);
        text(&mut kv, v);
    }
    for (k, v) in [
        ("acme.context_length", 131_072u32),
        ("acme.expert_count", 8),
        ("acme.expert_used_count", 2),
        ("general.sampling.top_k", 20),
    ] {
        key(&mut kv, k, 4);
        kv.extend(v.to_le_bytes());
    }
    key(&mut kv, "general.sampling.temp", 6);
    kv.extend(0.6f32.to_le_bytes());
    key(&mut kv, "tokenizer.ggml.tokens", 9);
    kv.extend(8u32.to_le_bytes());
    kv.extend(2u64.to_le_bytes());
    text(&mut kv, "a");
    text(&mut kv, "b");
    key(&mut kv, "tokenizer.ggml.scores", 9);
    kv.extend(6u32.to_le_bytes());
    kv.extend(2u64.to_le_bytes());
    kv.extend([0u8; 8]);

    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(2u64.to_le_bytes());
    out.extend(keys.to_le_bytes());
    out.extend(kv);
    for (name, dims) in [
        ("token_embd.weight", [1_000u64, 4_000_000]),
        ("blk.0.ffn_up_exps.weight", [1_000, 12_000_000]),
    ] {
        text(&mut out, name);
        out.extend(2u32.to_le_bytes());
        for d in dims {
            out.extend(d.to_le_bytes());
        }
        out.extend([0u8; 12]);
    }
    out
}

fn header(arch: &str, size: &str, template: &str) -> Header {
    Header {
        arch: arch.into(),
        size_label: Some(size.into()),
        context: 131_072,
        template: template.into(),
        ..Header::default()
    }
}

#[test]
fn reads_the_header_and_counts_parameters() {
    let h = parse_header(&gguf_bytes()[..]).unwrap();
    assert_eq!(h.arch, "acme");
    assert_eq!(h.names, ["Acme Coder"]);
    assert_eq!((h.context, h.experts, h.experts_used), (131_072, 8, 2));
    assert_eq!(
        (h.params, h.expert_params),
        (16_000_000_000, 12_000_000_000)
    );
    assert_eq!(
        (h.sampling.temperature, h.sampling.top_k),
        (Some(0.6), Some(20))
    );
    assert_eq!(h.params_b("model"), 16.0);
    assert_eq!(h.active_b(16.0, "model"), 7.0);
    assert_eq!(h.active_b(30.0, "model-30B-A3B"), 3.0);
}

#[test]
fn broken_headers_are_errors() {
    let good = gguf_bytes();
    assert!(parse_header(&b"nope"[..]).is_err());
    assert!(parse_header(&good[..good.len() - 5]).is_err());
    let mut huge = good[..24].to_vec();
    huge.extend(u64::MAX.to_le_bytes());
    assert!(parse_header(&huge[..]).is_err());
    let mut many = good.clone();
    many[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(parse_header(&many[..]).is_err());
}

#[test]
fn templates_tell_thinking_and_syntax() {
    for (template, mode, switch, on) in [
        ("{{ messages }}", ThinkMode::None, None, false),
        ("<think>", ThinkMode::Always, None, true),
        (
            SWITCH_TOOLS,
            ThinkMode::Switch,
            Some("enable_thinking"),
            true,
        ),
        (
            "{% if enable_thinking is defined and enable_thinking is true %}",
            ThinkMode::Switch,
            Some("enable_thinking"),
            false,
        ),
        (
            "{% if not thinking is defined %}{% set thinking = false %}{% endif %}",
            ThinkMode::Switch,
            Some("thinking"),
            false,
        ),
        ("You are good at thinking.", ThinkMode::None, None, false),
        (
            "{# text and thinking #}{% if block['type'] == 'thinking' %}[THINK]{% endif %}{{ 'or thinking' }}",
            ThinkMode::Always,
            None,
            true,
        ),
        (
            "{% set r = reasoning_effort | default('low') %} 'high'",
            ThinkMode::Levels,
            None,
            true,
        ),
    ] {
        let c = template_thinking(template);
        assert_eq!(
            (c.mode, c.switch.as_deref(), c.default_on),
            (mode, switch, on),
            "{template}"
        );
    }
    for (template, want) in [
        ("{{ messages }}", ToolSyntax::None),
        ("tools <tool_call><function=", ToolSyntax::XmlTags),
        ("tools <tool_call>", ToolSyntax::JsonTags),
        ("tools [TOOL_CALLS]", ToolSyntax::Mistral),
        ("tools <|tool_call>", ToolSyntax::Gemma),
        ("tools <|channel|>", ToolSyntax::Harmony),
        ("tools <atem:invoke", ToolSyntax::Muse),
        ("tools {}", ToolSyntax::Json),
    ] {
        assert_eq!(template_syntax(template), want, "{template}");
    }
}

#[test]
fn an_unknown_architecture_is_estimated_from_size_and_template() {
    let r = estimate("local:x", "x", &header("acme", "16B", SWITCH_TOOLS), None);
    let got = Domain::ALL.map(|d| r.skill(d));
    // chat, writing, agentic, code, reasoning, long context
    assert_eq!(got, [64, 62, 60, 58, 66, 64]);
    assert!(r
        .skills
        .values()
        .all(|s| s.source == SkillSource::Estimated));
    assert_eq!(r.tool_reliability.score, 78);
    assert_eq!(r.tool_standing, ToolStanding::NotDefault);
    assert_eq!(r.family(), "acme");
    assert_eq!(r.execution.output_tokens, 16_384);
    assert!(r.execution.sampling.thinking.is_some());
    assert!(r.execution.sampling.non_thinking.is_some());

    let huge = estimate("local:y", "y", &header("acme", "900B", SWITCH_TOOLS), None);
    assert_eq!(huge.skill(Domain::Reasoning), 82);
}

#[test]
fn known_architectures_bring_their_family_and_standing() {
    let mut h = header("llama", "33B", SWITCH_TOOLS);
    h.names = vec!["Nanbeige4.3 33B".into()];
    let r = estimate("local:n", "n", &h, None);
    assert_eq!(
        (r.family(), r.tool_standing),
        ("nanbeige", ToolStanding::Clear)
    );

    let held = estimate("local:q", "plain", &header("qwen4exp", "35B", ""), None);
    assert_eq!(held.tool_standing, ToolStanding::Held);
    assert_eq!(held.engine_issues.len(), 2);

    // A variant that never thinks drops the family's switch.
    let r = estimate(
        "local:v",
        "v",
        &header("qwen3", "8B", "tools <tool_call>"),
        None,
    );
    assert_eq!(r.execution.thinking.mode, ThinkMode::None);
    assert_eq!(r.execution.sampling.thinking, None);
}

#[test]
fn an_added_27b_coder_outranks_a_7b() {
    let t = routing::current().thresholds();
    let small = for_catalog(
        crate::local_setup::model_by_id("qwen2.5-coder-7b-instruct-q4_k_m").unwrap(),
        None,
        Memory::Gpu,
    );
    let added = estimate(
        "local:mine",
        "mine-coder-27B-Q4_K_M",
        &header("acme", "", SWITCH_TOOLS),
        None,
    );
    assert_eq!(added.skill(Domain::Code), 77);
    assert!(added.qualifies(Domain::Code, Level::Heavy, true, &t));
    let set = [small, added];
    assert_eq!(ranked(&set, Domain::Code, &t)[0].id, "local:mine");
}
