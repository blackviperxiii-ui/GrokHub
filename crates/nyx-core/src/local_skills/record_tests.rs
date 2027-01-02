use super::*;
use crate::local_facts::routing::{Override, ThinkMode};

const MUSE: &str = "muse-glimmer-1.5-30b-q4_k";
const NANBEIGE: &str = "nanbeige4.3-33b-q4_k_m";
const GEMMA: &str = "gemma-4-26b-a4b-it-abliterated-q4_k";
const SMALL: &str = "gemma-4-e2b-it-abliterated-q4_k";
const CODER_7B: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const QWEN4: &str = "qwen4-35b-a3b-uncensored-q4_k_m";

fn rec(id: &str) -> CapabilityRecord {
    for_catalog(local_setup::model_by_id(id).unwrap(), None, Memory::Gpu)
}

fn limits() -> Thresholds {
    routing::current().thresholds()
}

fn order(records: &[CapabilityRecord], d: Domain) -> Vec<&str> {
    ranked(records, d, &limits())
        .into_iter()
        .map(|r| r.id.as_str())
        .collect()
}

fn synthetic(id: &str, code: u8, speed: Option<f64>) -> CapabilityRecord {
    let mut r = rec(CODER_7B);
    r.id = id.into();
    r.skills.insert(Domain::Code, Skill::estimated(code));
    r.measured.decode_tok_s = speed;
    r.expected_tok_s = None;
    r
}

#[test]
fn every_chat_and_big_row_has_a_complete_record() {
    for m in local_setup::local_models()
        .iter()
        .filter(|m| m.is_chat() && !m.is_drafter)
    {
        let r = for_catalog(m, None, Memory::Gpu);
        assert_eq!(r.origin, Origin::Catalog);
        assert_eq!(r.skills.len(), 6, "{}", m.id);
        assert!(r.skills.values().all(|s| s.score > 0), "{}", m.id);
        assert!(
            r.arch.is_some() && !r.execution.source.is_empty(),
            "{}",
            m.id
        );
        assert!(r.tool_reliability.score > 0, "{}", m.id);
        assert!(
            r.usable_context > 0 && r.max_context >= r.usable_context,
            "{}",
            m.id
        );
        assert!(r.expected_tok_s.is_some(), "{}", m.id);
        for build in [None, Some(9_000), Some(99_999)] {
            assert_eq!(
                for_catalog(m, build, Memory::Gpu).tool_standing,
                local_setup::facts(m.id).unwrap().tool_standing(build),
                "{}",
                m.id
            );
        }
    }
}

#[test]
fn qualification_table() {
    use Domain::*;
    use Level::*;
    for (id, domain, level, tools, want) in [
        (MUSE, Code, Heavy, true, true),
        (MUSE, Code, Extreme, true, true),
        (NANBEIGE, Reasoning, Heavy, false, true),
        (NANBEIGE, Reasoning, Extreme, false, true),
        (GEMMA, Writing, Heavy, false, true),
        (GEMMA, Code, Heavy, true, false),
        (SMALL, Chat, Light, false, true),
        (SMALL, Chat, Standard, false, false),
        (CODER_7B, Code, Standard, true, false),
        (QWEN4, Code, Heavy, false, true),
        (QWEN4, Code, Heavy, true, false),
        ("qwen2.5-coder-3b-instruct-q4_k_m", Code, Light, false, true),
        ("qwen2.5-coder-3b-instruct-q4_k_m", Code, Light, true, false),
    ] {
        assert_eq!(
            rec(id).qualifies(domain, level, tools, &limits()),
            want,
            "{id} {domain:?} {level:?} tools={tools}"
        );
    }
}

#[test]
fn ranking_table() {
    let set = [SMALL, CODER_7B, GEMMA, NANBEIGE].map(rec);
    for (domain, want) in [
        (Domain::Code, [NANBEIGE, GEMMA, CODER_7B, SMALL]),
        (Domain::Reasoning, [NANBEIGE, GEMMA, CODER_7B, SMALL]),
        (Domain::Writing, [GEMMA, NANBEIGE, SMALL, CODER_7B]),
    ] {
        assert_eq!(order(&set, domain), want, "{domain:?}");
    }
}

#[test]
fn speed_breaks_ties_only() {
    let set = [
        synthetic("a", 70, Some(20.0)),
        synthetic("b", 68, Some(60.0)),
        synthetic("c", 60, Some(500.0)),
    ];
    assert_eq!(order(&set, Domain::Code), ["b", "a", "c"]);
    for bad in [None, Some(0.0), Some(f64::NAN), Some(f64::INFINITY)] {
        let set = [synthetic("b", 70, bad), synthetic("a", 70, Some(20.0))];
        assert_eq!(order(&set, Domain::Code), ["a", "b"], "{bad:?}");
    }
}

#[test]
fn records_carry_family_and_source() {
    let n = rec(NANBEIGE);
    assert_eq!(n.family(), "nanbeige");
    assert_eq!(
        n.skills[&Domain::Reasoning],
        Skill {
            score: 86,
            source: SkillSource::Published
        }
    );
    assert_eq!(rec(MUSE).execution.thinking.mode, ThinkMode::Levels);
    assert_eq!(
        rec(QWEN4).engine_issues[0].issue,
        "ggml-org/llama.cpp#34529"
    );
}

#[test]
fn a_row_without_facts_is_estimated_from_the_catalog() {
    let _o = Override::set(None);
    let m = local_setup::model_by_id(CODER_7B).unwrap();
    let r = rec(CODER_7B);
    assert_eq!(
        r.skills[&Domain::Code],
        Skill::estimated(crate::local_skills::resolved(m).code)
    );
    assert_eq!(r.tool_standing, ToolStanding::Clear);
    assert_eq!(r.execution.supported_tools, ["function_calling"]);
}

#[test]
fn listed_ids_need_skills() {
    assert_eq!(for_listed("small", None), None);
    let _o = Override::set(Some(
        r#"{"schema":1,"legacy":{"acme":{"skills":{"code":{"score":77,"source":"measured"}},
           "tool_reliability":80,"supported_tools":["function_calling"]}}}"#,
    ));
    let r = for_listed("acme", None).unwrap();
    assert_eq!((r.origin, r.skill(Domain::Code)), (Origin::Listed, 77));
    assert_eq!(r.tool_standing, ToolStanding::NotDefault);
    assert!(r.qualifies(Domain::Code, Level::Heavy, true, &limits()));
}
