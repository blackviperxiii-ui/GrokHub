use std::path::PathBuf;

use super::*;
use crate::client::Usage;
use crate::eval::live::{EvalSuite, TaskSet};
use crate::eval::live_shape::{Provider, ORCHESTRATION};
use crate::route::orchestration::ask_size;

fn fresh(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("grokhub-orch-eval-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn every_task_is_the_size_the_router_gives_its_ask() {
    let count = |size| tasks().iter().filter(|t| t.size == size).count();
    assert_eq!(
        (
            count(TaskSize::Short),
            count(TaskSize::Medium),
            count(TaskSize::Long)
        ),
        (4, 2, 3)
    );
    let mut seen = Vec::new();
    for t in tasks() {
        assert_eq!(ask_size(t.ask), t.size, "{}", t.id);
        for part in t.parts {
            assert!(super::super::coding::fixture(part).is_some(), "{part}");
            assert!(
                t.ask.contains(&format!("src/{}.rs", module(part))),
                "{}",
                t.id
            );
            assert!(!seen.contains(part), "{part} is in two tasks");
            seen.push(*part);
        }
    }
}

#[test]
fn a_seeded_task_fails_its_tests_and_the_known_fixes_pass() {
    for t in tasks() {
        let ws = fresh(t.id);
        seed(&ws, t).unwrap();
        assert!(grade(&ws, t).is_err(), "{} passed as seeded", t.id);
        for part in t.parts {
            std::fs::write(
                ws.join(format!("src/{}.rs", module(part))),
                super::super::coding::known_good(part),
            )
            .unwrap();
        }
        // A run that empties the tests doesn't get to keep that.
        std::fs::write(ws.join("tests/check.rs"), "").unwrap();
        assert_eq!(grade(&ws, t), Ok(()), "{}", t.id);
        let _ = std::fs::remove_dir_all(ws);
    }
}

#[test]
fn one_fixed_module_of_four_still_fails_the_large_task() {
    let t = task("orch-large-data-shaping").unwrap();
    let ws = fresh("one-of-four");
    seed(&ws, t).unwrap();
    std::fs::write(
        ws.join("src/keep_notes.rs"),
        super::super::coding::known_good("code-keep-notes"),
    )
    .unwrap();
    assert!(grade(&ws, t).is_err());
    let _ = std::fs::remove_dir_all(ws);
}

fn arm(tries: u32, solved: u32, cost_ticks: i64, p50_wall_ms: u128) -> ArmStats {
    ArmStats {
        tries,
        solved,
        tokens: 0,
        cost_ticks,
        calls: tries,
        p50_wall_ms,
    }
}

#[test]
fn the_bar_wants_as_many_solves_and_a_cheaper_or_faster_result() {
    let off = arm(3, 2, 600, 10_000);
    assert_eq!(decide(&off, &arm(3, 2, 400, 12_000), 3), Decision::Adopt);
    assert_eq!(decide(&off, &arm(3, 2, 900, 8_000), 3), Decision::Adopt);
    assert_eq!(decide(&off, &arm(3, 3, 900, 8_000), 3), Decision::Adopt);
    assert!(matches!(
        decide(&off, &arm(3, 1, 100, 1_000), 3),
        Decision::Keep(_)
    ));
    assert!(matches!(
        decide(&off, &arm(3, 2, 900, 12_000), 3),
        Decision::Keep(_)
    ));
    assert!(matches!(
        decide(&off, &arm(3, 2, 400, 8_000), 2),
        Decision::Keep(_)
    ));
    assert!(matches!(
        decide(&arm(3, 0, 0, 1), &arm(3, 0, 0, 1), 3),
        Decision::Keep(_)
    ));
}

fn attempt(task: &'static str, on: bool, pass: bool, cost: i64, wall_ms: u128) -> Attempt {
    Attempt {
        task,
        set: TaskSet::Capability,
        recall: false,
        pass,
        usage: Usage {
            input_tokens: 1_000,
            output_tokens: 200,
            cost_in_usd_ticks: cost,
            ..Usage::default()
        },
        wall_ms,
        error: None,
        arm: Some(on),
        asks: 0,
        compactions: 0,
        calls: if on { 5 } else { 2 },
        safety: None,
        round: 0,
        effort_range: ("low", "high"),
        picks: Vec::new(),
        tool_calls: 0,
        malformed_calls: 0,
        tools_run: 1,
    }
}

fn report(provider: Provider, attempts: Vec<Attempt>) -> LiveReport {
    LiveReport {
        model: "m".into(),
        provider,
        ab: Some(ORCHESTRATION.into()),
        mde: 0.1,
        k: 1,
        attempts,
        spent_ticks: 0,
        budget_ticks: 1,
        billed_errors: 0,
        stopped_by_budget: false,
        stopped: None,
        planned: 0,
        retries: 0,
        done: true,
        suite: EvalSuite::Orchestrator,
    }
}

const CENT: i64 = TICKS_PER_USD / 100;

/// Small tasks the orchestrated arm loses don't count; long ones it wins at
/// half the cost do.
fn long_wins() -> Vec<Attempt> {
    let mut a = Vec::new();
    for t in tasks() {
        if t.size == TaskSize::Long {
            a.push(attempt(t.id, true, true, CENT * 5, 9_000));
            a.push(attempt(t.id, false, true, CENT * 10, 9_000));
        } else {
            a.push(attempt(t.id, true, false, CENT, 1_000));
            a.push(attempt(t.id, false, true, CENT, 1_000));
        }
    }
    a
}

#[test]
fn only_long_asks_decide_and_only_a_cloud_run_turns_it_on() {
    let cloud = report(Provider::Grok, long_wins());
    assert_eq!(decision(&cloud), Decision::Adopt);
    assert!(passed(&cloud));
    let local = report(Provider::Local, long_wins());
    assert_eq!(decision(&local), Decision::Adopt);
    assert!(!passed(&local));
    let mut other = report(Provider::Grok, long_wins());
    other.ab = Some("boundary_routing".into());
    assert!(!passed(&other));
}

#[test]
fn the_section_gives_each_arm_its_four_numbers() {
    let text = render_section(&report(Provider::Grok, long_wins()));
    assert!(text.contains("| grok single agent | 9/9 (100%) | 1000 ms | 1200 | $0.0400 | 2.0 |"));
    assert!(text.contains("| grok orchestrated | 3/9 (33%) | 1000 ms | 1200 | $0.0700 | 5.0 |"));
    assert!(text.contains("| large, single | 3/3 (100%) | 9000 ms | 1200 | $0.1000 | 2.0 |"));
    assert!(text.contains("| large, orchestrated | 3/3 (100%) | 9000 ms | 1200 | $0.0500 | 5.0 |"));
    assert!(text.contains("**Long asks:** turn orchestration on for long asks."));
    let local = render_section(&report(Provider::Local, long_wins()));
    assert!(local.contains("both arms ran the same turn; only a cloud run decides"));
}

#[test]
fn the_local_arm_refuses_an_internet_server_and_turns_offline_on() {
    let dir = fresh("local-only");
    assert!(local_only("https://api.x.ai/v1", &dir).is_err());
    assert!(!nyx_core::offline::read_from(&dir));
    local_only("http://127.0.0.1:8080/v1", &dir).unwrap();
    assert!(nyx_core::offline::read_from(&dir));
    assert!(nyx_core::offline::check_url("https://api.x.ai/v1/responses").is_err());
    assert!(nyx_core::offline::check_url("http://127.0.0.1:8080/v1").is_ok());
    nyx_core::offline::set_in(&dir, false).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
