use super::*;
use crate::local_setup;
use crate::model_registry::builtin;

#[test]
fn the_bundled_facts_parse_and_cover_every_chat_row() {
    let facts = RoutingFacts::parse(BUNDLED).expect("bundled facts parse");
    let t = facts.thresholds();
    assert_eq!(
        [Level::Light, Level::Standard, Level::Heavy, Level::Extreme].map(|l| t.required(l)),
        [40, 60, 75, 85]
    );
    assert_eq!((t.tool_reliability, t.tie_points), (75, 3));

    let mut rows = 0;
    for m in local_setup::local_models()
        .iter()
        .filter(|m| m.is_chat() && !m.is_drafter)
    {
        rows += 1;
        let row = facts
            .model(m.id)
            .unwrap_or_else(|| panic!("{} has no facts", m.id));
        for d in Domain::ALL {
            let s = row
                .skills
                .get(&d)
                .unwrap_or_else(|| panic!("{} lacks {d:?}", m.id));
            assert!((1..=100).contains(&s.score), "{} {d:?}", m.id);
        }
        assert!(row.tool_reliability.is_some_and(|r| r > 0), "{}", m.id);
        let arch = row
            .arch
            .as_deref()
            .unwrap_or_else(|| panic!("{} has no arch", m.id));
        assert!(facts.arch(arch).is_some(), "{} {arch}", m.id);
        assert!(row.profile.is_some(), "{}", m.id);
        assert_eq!(
            row.standing(None),
            None,
            "{}: the catalog owns standing",
            m.id
        );
    }
    assert!(rows >= 26, "{rows}");
    for id in facts.catalog_ids() {
        assert!(
            local_setup::model_by_id(id).is_some(),
            "{id} left the catalog"
        );
    }
}

#[test]
fn every_execution_profile_is_complete() {
    let facts = current();
    for (key, p) in facts.profiles() {
        assert!(!p.family.is_empty(), "{key}");
        assert!(p.source.starts_with("https://"), "{key}");
        assert!(p.output_tokens >= 4_096, "{key}");
        assert_ne!(p.tool_syntax, ToolSyntax::None, "{key}");
        assert!(!p.supported_tools.is_empty(), "{key}");
        let c = &p.thinking;
        assert_eq!(c.switch.is_some(), c.mode == ThinkMode::Switch, "{key}");
        if c.mode == ThinkMode::Levels {
            assert!(c.levels.len() > 1, "{key}");
        }
        if let Some(d) = &c.default_level {
            assert!(c.levels.contains(d), "{key}");
        }
        assert_eq!(p.sampling.thinking.is_some(), c.thinks(), "{key}");
        assert_eq!(p.sampling.non_thinking.is_some(), c.can_turn_off(), "{key}");
        for s in [
            p.sampling.thinking,
            p.sampling.thinking_code,
            p.sampling.non_thinking,
        ]
        .into_iter()
        .flatten()
        {
            assert!(
                s.temperature.is_some_and(|t| (0.0..=2.0).contains(&t)),
                "{key}"
            );
        }
    }
    let hermes = &facts.profile("hermes4").unwrap().thinking;
    assert_eq!(
        (hermes.switch.as_deref(), hermes.default_on),
        (Some("thinking"), false)
    );
    let muse = &facts.profile("muse-glimmer").unwrap().thinking;
    assert_eq!(muse.mode, ThinkMode::Levels);
    assert_eq!(muse.default_level.as_deref(), Some("xhigh"));
}

#[test]
fn ids_match_exactly_or_by_alias() {
    let facts = current();
    assert_eq!(
        facts.model("tiny").unwrap().standing(None),
        Some(ToolStanding::Clear)
    );
    assert_eq!(
        facts.model("QWEN4-35B-A3B-Q8_0").unwrap().standing(None),
        Some(ToolStanding::Held)
    );
    assert!(facts.model("tiny-other").is_none());
    assert!(facts.model("qwen4-custom-30b").is_none());
}

#[test]
fn recorded_standing_puts_the_catalog_first_and_ends_at_the_fixing_build() {
    let _o = Override::set(Some(
        r#"{"schema":1,"legacy":{
          "devstral-small2-24b-q4_k_m":{"tool_standing":"held"},
          "acme-9":{"engine_issues":[{"issue":"x#1","effect":"hold-tool-turns","what":"w","fixed_in":9000}]},
          "acme-quiet":{}}}"#,
    ));
    assert_eq!(
        local_setup::recorded_standing("devstral-small2-24b-q4_k_m", None),
        Some(ToolStanding::Clear)
    );
    assert_eq!(
        local_setup::recorded_standing("acme-9", None),
        Some(ToolStanding::Held)
    );
    assert_eq!(
        local_setup::recorded_standing("acme-9", Some(8_999)),
        Some(ToolStanding::Held)
    );
    assert_eq!(
        local_setup::recorded_standing("acme-9", Some(9_000)),
        Some(ToolStanding::Clear)
    );
    assert_eq!(local_setup::recorded_standing("acme-quiet", None), None);
    assert_eq!(local_setup::recorded_standing("nobody", None), None);
}

#[test]
fn missing_or_corrupt_facts_read_as_none() {
    for text in [
        None,
        Some(""),
        Some("{not json"),
        Some(r#"{"schema":2}"#),
        Some(r#"{"schema":1,"models":{"a":{"profile":"gone"}}}"#),
        Some(
            r#"{"schema":1,"models":{"a":{"skills":{"code":{"score":101,"source":"measured"}}}}}"#,
        ),
        Some(r#"{"schema":1,"models":{"a":{"aliases":["b"]}},"legacy":{"b":{}}}"#),
    ] {
        let facts = RoutingFacts::parse_or_empty(text);
        assert_eq!(facts.catalog_ids().count(), 0, "{text:?}");
        assert_eq!(facts.thresholds().standard, 60);
        assert!(facts.cloud("grok-4.8").is_none());
    }
    let _o = Override::set(Some("{not json"));
    assert!(local_setup::routing_facts("small").is_none());
    assert_eq!(
        local_setup::recorded_standing("qwen4-35b-a3b-uncensored-q4_k_m", None),
        Some(ToolStanding::Held)
    );
    assert!(builtin::is_multi_agent("grok-4.20-multi-agent-0309"));
}

#[test]
fn cloud_seeds_fill_in_only_where_no_profile_lane_exists() {
    let seed = builtin::fallback_seed("grok-4.8-0101").unwrap();
    assert_eq!(
        (seed.reasoning, seed.code, seed.long_context, seed.tools),
        (Some(98), Some(81), Some(88), Some(91))
    );
    assert_eq!(
        builtin::fallback_seed("grok-4.20-reasoning-latest").and_then(|s| s.speed),
        Some(68)
    );
    assert_eq!(builtin::fallback_seed("grok-4.80"), None);
    let _o = Override::set(Some(
        r#"{"schema":1,"cloud":{"grok-4.7":{"seed":{"code":1}}}}"#,
    ));
    assert_eq!(builtin::fallback_seed("grok-4.7"), None);
}

#[test]
fn multi_agent_comes_from_profile_roles_then_the_flag() {
    for id in [
        "grok-4.20-multi-agent-0309",
        "grok-4.20-multi-agent",
        "grok-4.20-multi-agent-latest",
        "x-ai/Grok-4.20-Multi-Agent-0309",
    ] {
        assert!(builtin::is_multi_agent(id), "{id}");
        assert_eq!(builtin::multi_agent_name(id), "multi-agent");
    }
    assert!(!builtin::is_multi_agent("grok-4.20-multi-agentx"));
    assert!(!builtin::is_multi_agent("grok-4.7"));

    let _o = Override::set(Some(
        r#"{"schema":1,"multi_agent_roles":["long"],"cloud":{
          "acme-swarm":{"multi_agent":true},
          "grok-4.20-multi-agent-0309":{"multi_agent":true}}}"#,
    ));
    assert!(builtin::is_multi_agent("grok-4.20-0309-reasoning"));
    assert!(!builtin::is_multi_agent("grok-4.20-multi-agent-0309"));
    assert!(builtin::is_multi_agent("acme-swarm"));
    assert_eq!(builtin::multi_agent_name("acme-swarm"), "acme-swarm");
}
