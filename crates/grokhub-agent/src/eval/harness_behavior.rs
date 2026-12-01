//! Order 0.1197 agent-behavior eval arm (20 deterministic cases across intent,
//! tool ranking/read-only MCP, card pinning/todo seeding, stall recovery, and prompt profiles).

use serde_json::json;

use crate::gate::{Gate, PermMode};
use crate::route::{read_intent, IntentCtx, UserIntent};
use crate::session_tools::seed_from_card;
use crate::slim_profile::{pick_model_size_profile, ModelSizeProfile, SLIM_LOCAL_TOKEN_TARGET};
use crate::stall::{Did, RecoveryStep, StallTracker, TASK_READ};
use crate::tools::coding::prefer_connector_mcp_first;
use crate::tools::rank::{rank_and_cap, RankCtx, SessionKind, TOOL_CAP};
use crate::tools::ToolOutput;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseResult {
    pub id: &'static str,
    pub area: &'static str,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessBehaviorReport {
    pub passed: usize,
    pub total: usize,
    pub chat_rules_tokens: u64,
    pub code_rules_tokens: u64,
    pub cases: Vec<CaseResult>,
}

fn push_case(
    cases: &mut Vec<CaseResult>,
    id: &'static str,
    area: &'static str,
    passed: bool,
    detail: impl Into<String>,
) {
    cases.push(CaseResult {
        id,
        area,
        passed,
        detail: detail.into(),
    });
}

/// Run the 20-case deterministic agent-behavior suite covering Order 0.1197 Scopes 1-5.
pub fn run_harness_behavior_eval() -> HarnessBehaviorReport {
    let mut cases = Vec::with_capacity(20);
    let services = vec!["notion".to_string(), "github".to_string()];
    let ctx = IntentCtx {
        connected_services: &services,
        board_connector: Some("notion"),
    };

    // 1-5: Intent reading
    let r1 = read_intent("use the notion connection to get my card", &ctx);
    push_case(
        &mut cases,
        "hb-01",
        "intent",
        r1 == UserIntent::CallTool("notion".into()),
        format!("{r1:?}"),
    );

    let r2 = read_intent("fix the notion connector's code", &ctx);
    push_case(
        &mut cases,
        "hb-02",
        "intent",
        r2 == UserIntent::CodeEdit,
        format!("{r2:?}"),
    );

    let r3 = read_intent("you have a card in the notion command center", &ctx);
    push_case(
        &mut cases,
        "hb-03",
        "intent",
        r3 == UserIntent::FetchCard("notion".into()),
        format!("{r3:?}"),
    );

    let r4 = read_intent("use mcp connection", &ctx);
    push_case(
        &mut cases,
        "hb-04",
        "intent",
        r4 == UserIntent::CallTool("mcp".into()),
        format!("{r4:?}"),
    );

    let r5 = read_intent("notion stuff", &ctx);
    push_case(
        &mut cases,
        "hb-05",
        "intent",
        matches!(r5, UserIntent::Ambiguous { .. }),
        format!("{r5:?}"),
    );

    // 6-10: Tool ranking, read-only MCP & no off-card file detours
    let mut pool = Vec::new();
    for core in [
        "read_file",
        "write",
        "grep",
        "glob",
        "run_terminal_command",
        "todo_write",
        "tool_search",
        "load_tool_schema",
    ] {
        pool.push(json!({"type": "function", "name": core}));
    }
    for i in 0..48 {
        pool.push(json!({"type": "function", "name": format!("extra__t_{i:02}")}));
    }
    pool.push(json!({"type": "function", "name": "notion__notion-search"}));
    pool.push(json!({"type": "function", "name": "notion__notion-fetch"}));
    pool.push(json!({"type": "function", "name": "jira__get_issue"}));
    pool.push(json!({"type": "function", "name": "recent__tool"}));
    let ranked = rank_and_cap(
        pool,
        &RankCtx {
            session_kind: SessionKind::Code,
            intent_connector: Some("notion"),
            card_connector: Some("jira"),
            recent_tools: &["recent__tool".into()],
            cap: TOOL_CAP,
        },
    );
    let kept_names: Vec<&str> = ranked
        .kept
        .iter()
        .filter_map(|v| v["name"].as_str())
        .collect();
    push_case(
        &mut cases,
        "hb-06",
        "tool_rank",
        kept_names.len() == 40
            && kept_names.contains(&"notion__notion-search")
            && kept_names.contains(&"read_file"),
        format!("kept={}, parked={}", kept_names.len(), ranked.parked.len()),
    );
    push_case(
        &mut cases,
        "hb-07",
        "tool_rank",
        kept_names.contains(&"jira__get_issue"),
        "card connector prioritized in cap",
    );
    push_case(
        &mut cases,
        "hb-08",
        "tool_rank",
        kept_names.contains(&"recent__tool"),
        "recent session tool prioritized in cap",
    );

    let ro_gate = Gate::phase_readonly();
    let ro_schemas = crate::tools::schemas_for(&ro_gate);
    let ro_names: Vec<&str> = ro_schemas
        .iter()
        .filter_map(|v| v["name"].as_str())
        .collect();
    push_case(
        &mut cases,
        "hb-09",
        "tool_rank",
        ro_gate.readonly_session && ro_names.contains(&"read_file") && !ro_names.contains(&"write"),
        format!(
            "readonly={}, has_read={}, write_hidden={}",
            ro_gate.readonly_session,
            ro_names.contains(&"read_file"),
            !ro_names.contains(&"write")
        ),
    );

    let mut ordered = vec![
        json!({"name": "read_file"}),
        json!({"name": "grep"}),
        json!({"name": "notion__search"}),
    ];
    prefer_connector_mcp_first(
        &mut ordered,
        "you have a card in the notion command center",
        None,
    );
    push_case(
        &mut cases,
        "hb-10",
        "tool_rank",
        ordered.first().and_then(|v| v["name"].as_str()) == Some("notion__search"),
        format!(
            "first={:?}",
            ordered.first().and_then(|v| v["name"].as_str())
        ),
    );

    // 11-14: Stay on card & todo seeding
    let mut step1 = grokhub_core::WorkStep::new("Ship slice", grokhub_core::StepStatus::Doing);
    step1.done_when = "All 20 eval cases pass".into();
    let step2 = grokhub_core::WorkStep::new("Merge PR", grokhub_core::StepStatus::Planned);
    let mut card = grokhub_core::BoardCard::new("Order 0.1197", "Harness rewrite", "High");
    card.id = "card-01197".into();
    card.thread_id = Some("thread-1197".into());
    card.run = true;
    card.status = grokhub_core::BoardStatus::InProgress;
    card.steps = vec![step1, step2];
    let pin = grokhub_core::card_pin_block(&card);

    push_case(
        &mut cases,
        "hb-11",
        "card_pin",
        pin.contains("Card: Order 0.1197") && pin.contains("Acceptance: All 20 eval cases pass"),
        "pin has title & acceptance",
    );
    let mut done_card = grokhub_core::BoardCard::new("Done card", "", "");
    done_card.thread_id = Some("thread-1197".into());
    done_card.status = grokhub_core::BoardStatus::Done;
    done_card.run = true;
    let pool_cards = vec![done_card, card.clone()];
    let picked = grokhub_core::active_card_for_thread(&pool_cards, "thread-1197");
    push_case(
        &mut cases,
        "hb-12",
        "card_pin",
        picked.is_some_and(|c| c.id == "card-01197"),
        "skips Done card",
    );
    push_case(
        &mut cases,
        "hb-13",
        "card_pin",
        pin.contains("immediately return to the current step")
            && pin.contains("Current step: Ship slice"),
        "off-goal redirect present",
    );
    let mut seed_card = card.clone();
    seed_card.steps[0].status = grokhub_core::StepStatus::Planned;
    let todos = seed_from_card(&seed_card);
    push_case(
        &mut cases,
        "hb-14",
        "card_pin",
        todos.len() == 2 && todos[0].status == "in_progress" && todos[1].status == "pending",
        "card steps seeded to session todos",
    );

    // 15-17: Stall recovery & waits
    let mut st = StallTracker::default();
    let out = ToolOutput::ok("same");
    let _ = st.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out);
    let _ = st.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out);
    let s1 = st.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out);
    let s2 = st.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out);
    let s3 = st.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out);
    let s4 = st.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out);
    let s5 = st.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out);
    push_case(
        &mut cases,
        "hb-15",
        "stall",
        matches!(s1, Some(RecoveryStep::RetryWithHint(_)))
            && matches!(s2, Some(RecoveryStep::SwitchTool(_)))
            && matches!(s5, Some(RecoveryStep::Blocked(_))),
        format!(
            "rungs walked={:?}/{:?}/{:?}",
            s1.is_some(),
            s3.is_some(),
            s4.is_some()
        ),
    );

    let mut to_st = StallTracker::default();
    let to_res = to_st.note_call(
        "run_terminal_command",
        "{}",
        Did::Nothing,
        &ToolOutput::err("timed out"),
    );
    push_case(
        &mut cases,
        "hb-16",
        "stall",
        matches!(to_res, Some(RecoveryStep::SwitchTool(_))),
        format!("{to_res:?}"),
    );

    let mut wait_st = StallTracker::default();
    let waited = (0..10).all(|_| {
        wait_st
            .note_call(TASK_READ, "{}", Did::Waited, &ToolOutput::ok("running"))
            .is_none()
    });
    for _ in 0..5 {
        let _ = wait_st.note_round_todos(1, 0);
    }
    let flat = wait_st.note_round_todos(1, 0);
    let reset = wait_st.note_round_todos(0, 1);
    push_case(
        &mut cases,
        "hb-17",
        "stall",
        waited
            && matches!(flat, Some(RecoveryStep::RetryWithHint(_)))
            && reset.is_none()
            && wait_st.rung() == 0,
        "waits neutral, 6 flat rounds stall, completion resets",
    );

    // 18-20: Prompt profiles & rule dedupe
    let small_ok = pick_model_size_profile("local/qwen2.5-coder-7b") == ModelSizeProfile::Small
        && pick_model_size_profile("local/qwen3-30b-a3b") == ModelSizeProfile::Small
        && pick_model_size_profile("grok-4") == ModelSizeProfile::Large;
    push_case(
        &mut cases,
        "hb-18",
        "profiles",
        small_ok,
        "7b/30b->Small, grok-4->Large",
    );

    let slim_sample = format!(
        "{}\n\n{}\n\n<code_skills>\n- git-workflow: git\n</code_skills>\n\n{}",
        crate::prompt::lean_template_body(),
        grokhub_core::cabin_rules::cabin_code_rules(false),
        crate::slim_profile::SMALL_TOOL_EXAMPLES
    );
    let slim_toks = crate::tokens::estimate_tokens(&slim_sample);
    push_case(
        &mut cases,
        "hb-19",
        "profiles",
        slim_toks <= SLIM_LOCAL_TOKEN_TARGET,
        format!("small_code_tokens={slim_toks} (target <= {SLIM_LOCAL_TOKEN_TARGET})"),
    );

    let chat_rules = grokhub_core::cabin_rules::cabin_static_rules(false);
    let code_rules = grokhub_core::cabin_rules::cabin_code_rules(false);
    let chat_rules_tokens = crate::tokens::estimate_tokens(&chat_rules);
    let code_rules_tokens = crate::tokens::estimate_tokens(&code_rules);
    let _unused_gate = PermMode::Ask;
    push_case(
        &mut cases,
        "hb-20",
        "profiles",
        !code_rules.contains("Do not paste code, diffs, or logs")
            && code_rules_tokens < chat_rules_tokens,
        format!("chat_rules={chat_rules_tokens}tok -> code_rules={code_rules_tokens}tok"),
    );

    let passed = cases.iter().filter(|c| c.passed).count();
    let total = cases.len();
    HarnessBehaviorReport {
        passed,
        total,
        chat_rules_tokens,
        code_rules_tokens,
        cases,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_behavior_eval_20_cases_all_pass() {
        let report = run_harness_behavior_eval();
        println!(
            "harness_behavior_eval: {}/{} passed; cabin_rules tokens before={} after={}",
            report.passed, report.total, report.chat_rules_tokens, report.code_rules_tokens
        );
        for c in &report.cases {
            assert!(c.passed, "{} ({}) failed: {}", c.id, c.area, c.detail);
        }
        assert_eq!(report.total, 20);
        assert_eq!(report.passed, 20);
    }
}
