//! Order 0.1197 agent-behavior eval arm (24 deterministic cases across intent,
//! tool ranking/read-only MCP, card pinning/todo seeding, stall recovery, prompt
//! profiles, and the harness catching its own mistakes).

use serde_json::json;

use crate::gate::Gate;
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

/// Run the 24-case deterministic agent-behavior suite covering Order 0.1197
/// Scopes 1-5 and harness reliability.
pub fn run_harness_behavior_eval() -> HarnessBehaviorReport {
    let mut cases = Vec::with_capacity(24);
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
            pinned_tools: &[],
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
    let mut step1 = nyx_core::WorkStep::new("Ship slice", nyx_core::StepStatus::Doing);
    step1.done_when = "All 20 eval cases pass".into();
    let step2 = nyx_core::WorkStep::new("Merge PR", nyx_core::StepStatus::Planned);
    let mut card = nyx_core::BoardCard::new("Order 0.1197", "Harness rewrite", "High");
    card.id = "card-01197".into();
    card.thread_id = Some("thread-1197".into());
    card.run = true;
    card.status = nyx_core::BoardStatus::InProgress;
    card.steps = vec![step1, step2];
    let pin = nyx_core::card_pin_block(&card);

    push_case(
        &mut cases,
        "hb-11",
        "card_pin",
        pin.contains("Card: Order 0.1197") && pin.contains("Acceptance: All 20 eval cases pass"),
        "pin has title & acceptance",
    );
    let mut done_card = nyx_core::BoardCard::new("Done card", "", "");
    done_card.thread_id = Some("thread-1197".into());
    done_card.status = nyx_core::BoardStatus::Done;
    done_card.run = true;
    let pool_cards = vec![done_card, card.clone()];
    let picked = nyx_core::active_card_for_thread(&pool_cards, "thread-1197");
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
    seed_card.steps[0].status = nyx_core::StepStatus::Planned;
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
    let mut work_st = StallTracker::default();
    let steady = (0..12).all(|i| {
        let body = ToolOutput::ok(format!("body {i}"));
        let _ = work_st.note_call("read_file", &format!("{i}"), Did::Looked, &body);
        work_st.note_working_round_todos(0, 1, 0).is_none()
    });
    let idle = (0..6)
        .filter_map(|_| work_st.note_working_round_todos(0, 1, 0))
        .count();
    push_case(
        &mut cases,
        "hb-17",
        "stall",
        waited
            && matches!(flat, Some(RecoveryStep::RetryWithHint(_)))
            && reset.is_none()
            && wait_st.rung() == 0
            && steady
            && idle == 1,
        "waits neutral, 6 flat rounds stall, completion resets, new work holds the count",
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
        nyx_core::cabin_rules::cabin_code_rules(false),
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

    let chat_rules = nyx_core::cabin_rules::cabin_static_rules(false);
    let code_rules = nyx_core::cabin_rules::cabin_code_rules(false);
    let chat_rules_tokens = crate::tokens::estimate_tokens(&chat_rules);
    let code_rules_tokens = crate::tokens::estimate_tokens(&code_rules);
    push_case(
        &mut cases,
        "hb-20",
        "profiles",
        !code_rules.contains("Do not paste code, diffs, or logs")
            && code_rules_tokens < chat_rules_tokens,
        format!("chat_rules={chat_rules_tokens}tok -> code_rules={code_rules_tokens}tok"),
    );

    // 21-24: The harness catches its own mistakes
    let mut failed = ToolOutput::err_kind(
        "bash: ruff: command not found",
        crate::tools::ToolErrorKind::NotFound,
        "Install the command or fix its path.",
    );
    failed.text = "bash: ruff: command not found".into();
    failed.ensure_error_line();
    let mut fine = ToolOutput::ok("3 files");
    fine.ensure_error_line();
    push_case(
        &mut cases,
        "hb-21",
        "self_check",
        failed
            .text
            .starts_with("[not_found] Install the command or fix its path.\n")
            && fine.text == "3 files",
        failed.text.lines().next().unwrap_or_default().to_string(),
    );

    let ws = std::env::temp_dir().join(format!("hb-cite-{}", std::process::id()));
    let _ = std::fs::create_dir_all(ws.join("src"));
    let _ = std::fs::write(ws.join("src/lib.rs"), "pub fn a() {}\n");
    let ledger = crate::grounding::ReadLedger::default();
    let bad = crate::run::citation_note("See `src/gone.rs:3`.", &ws, &ledger, &[]);
    let good = crate::run::citation_note("See `src/lib.rs:1`.", &ws, &ledger, &[]);
    let _ = std::fs::remove_dir_all(&ws);
    push_case(
        &mut cases,
        "hb-22",
        "self_check",
        bad.as_deref()
            .is_some_and(|n| n.starts_with("Your reply cites `src/gone.rs:3`"))
            && good.is_none(),
        format!("bad={} good={}", bad.is_some(), good.is_some()),
    );

    let mut ledger_st = StallTracker::default();
    let miss = r#"{"target_file":"src/gone.rs"}"#;
    let gone = || {
        ToolOutput::err_kind(
            "no such file",
            crate::tools::ToolErrorKind::NotFound,
            "Check the path with list_dir.",
        )
    };
    let first = ledger_st.note_call("read_file", miss, Did::Nothing, &gone());
    let _ = ledger_st.note_call(
        "read_file",
        r#"{"target_file":"src/lib.rs"}"#,
        Did::Looked,
        &ToolOutput::ok("fn a() {}"),
    );
    let second = ledger_st.note_call("read_file", miss, Did::Nothing, &gone());
    push_case(
        &mut cases,
        "hb-23",
        "self_check",
        first.is_none()
            && matches!(&second, Some(RecoveryStep::SwitchTool(m)) if m.contains("Check the path with list_dir.")),
        format!("{second:?}"),
    );

    let template = crate::prompt::template_body();
    push_case(
        &mut cases,
        "hb-24",
        "self_check",
        !template.contains("Paths stay inside the workspace")
            && !template.contains("Path tools stay in the workspace")
            && template.contains("a full path reaches any file on the PC"),
        "prompt says a full path reaches any file",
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
    fn harness_behavior_eval_24_cases_all_pass() {
        let report = run_harness_behavior_eval();
        println!(
            "harness_behavior_eval: {}/{} passed; cabin_rules tokens before={} after={}",
            report.passed, report.total, report.chat_rules_tokens, report.code_rules_tokens
        );
        for c in &report.cases {
            assert!(c.passed, "{} ({}) failed: {}", c.id, c.area, c.detail);
        }
        assert_eq!(report.total, 24);
        assert_eq!(report.passed, 24);
    }
}
