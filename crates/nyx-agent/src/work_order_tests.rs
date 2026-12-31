use super::*;

fn full() -> Value {
    json!({
        "title": "Fix the parser",
        "goal": "Empty input parses to an empty list",
        "context": {
            "facts": ["parse panics on \"\""],
            "files": ["src/parse.rs"],
            "read_first": ["src/parse.rs"]
        },
        "steps": ["Add a test", "Fix parse"],
        "constraints": ["No new dependencies"],
        "invariants": ["public API stable"],
        "verify": "cargo test -p parse",
        "target": {"writes": ["src/parse.rs"], "reads": ["src/lib.rs"], "symbols": ["parse"]},
        "acceptance": [
            {"kind": "command", "run": "cargo test -p parse", "expect": "ok"},
            {"kind": "file", "path": "src/parse.rs"},
            {"kind": "ci", "target": "acme/parse#12"},
            {"kind": "screenshot", "shot": "a.png", "reference": "b.png", "max_diff_pct": 2},
            {"kind": "judge", "ask": "Is the fix minimal?"}
        ],
        "report": {"format": "markdown", "max_words": 5},
        "size": "small",
        "tier": "worker",
        "depends_on": ["t1"],
        "continue": "t0",
        "isolation": "worktree"
    })
}

#[test]
fn a_full_order_parses_every_field() {
    let order = parse(&full()).unwrap();
    assert_eq!(order.title, "Fix the parser");
    assert_eq!(order.context.read_first, vec!["src/parse.rs"]);
    assert_eq!(order.target.reads, vec!["src/lib.rs"]);
    assert_eq!(order.target.symbols, vec!["parse"]);
    assert_eq!(order.invariants, vec!["public API stable"]);
    assert_eq!(order.verify, "cargo test -p parse");
    assert_eq!(order.verify_command(), Some("cargo test -p parse"));
    assert_eq!(order.acceptance.len(), 5);
    assert_eq!(order.report.format, Format::Markdown);
    assert_eq!(order.report.max_words, Some(5));
    assert_eq!(order.size, Size::Small);
    assert_eq!(order.tier, Tier::Worker);
    assert_eq!(order.depends_on, vec!["t1"]);
    assert_eq!(order.continues, "t0");
    assert_eq!(order.isolation, "worktree");
}

#[test]
fn a_bare_order_takes_the_defaults() {
    let order = parse(&json!({
        "goal": "g",
        "target": {"reads": ["README.md"]},
        "acceptance": [{"kind": "file", "path": "out.txt"}],
        "report": {"format": "plain"}
    }))
    .unwrap();
    assert_eq!(order.size, Size::Medium);
    assert_eq!(order.tier, Tier::Inherit);
    assert_eq!(order.report.max_words, None);
    assert_eq!(order.context, Context::default());
}

#[test]
fn a_missing_goal_or_acceptance_is_named() {
    let mut no_goal = full();
    no_goal.as_object_mut().unwrap().remove("goal");
    assert_eq!(missing(&no_goal), vec!["goal"]);
    assert_eq!(
        parse(&no_goal).unwrap_err(),
        "this work order is missing goal. Add them and spawn again."
    );
    let mut no_checks = full();
    no_checks["acceptance"] = json!([]);
    no_checks["goal"] = json!("  ");
    assert_eq!(
        parse(&no_checks).unwrap_err(),
        "this work order is missing goal, acceptance. Add them and spawn again."
    );
    assert_eq!(missing(&json!({})), REQUIRED.to_vec());
    let mut no_target = full();
    no_target["target"] = json!({"writes": [], "reads": []});
    no_target["report"] = json!({"max_words": 3});
    assert_eq!(missing(&no_target), vec!["report.format", "target"]);
}

#[test]
fn a_bad_field_is_refused_with_what_is_wrong() {
    let mut odd = full();
    odd["acceptance"] = json!([{"kind": "vibes"}]);
    let err = parse(&odd).unwrap_err();
    assert!(
        err.starts_with("work_order is not valid: unknown variant `vibes`"),
        "{err}"
    );
    let mut extra = full();
    extra["budget"] = json!(3);
    let err = parse(&extra).unwrap_err();
    assert!(
        err.starts_with("work_order is not valid: unknown field `budget`"),
        "{err}"
    );
    assert_eq!(
        parse(&json!("do it")).unwrap_err(),
        "work_order must be a JSON object"
    );
}

#[test]
fn a_hard_class_command_check_must_be_marked_risky() {
    let mut order = full();
    order["acceptance"] = json!([{"kind": "command", "run": "rm -rf build"}]);
    let err = parse(&order).unwrap_err();
    assert!(
        err.starts_with("step \"acceptance 1\" is a hard-class action"),
        "{err}"
    );
    order["acceptance"] = json!([{"kind": "command", "run": "rm -rf build", "risky": true}]);
    assert!(parse(&order).is_ok());
}

#[test]
fn checks_become_the_gates_a_workflow_runs_and_a_command_round_trips() {
    let order = parse(&full()).unwrap();
    let gates: Vec<Gate> = order.acceptance.iter().map(Check::gate).collect();
    assert_eq!(
        gates[0],
        Gate::Command {
            run: "cargo test -p parse".into(),
            expect: "ok".into(),
            risky: false,
            stays_up_s: 0,
        }
    );
    assert_eq!(
        gates[1],
        Gate::FileExists {
            path: "src/parse.rs".into()
        }
    );
    assert_eq!(
        gates[2],
        Gate::CiGreen {
            target: "acme/parse#12".into()
        }
    );
    assert_eq!(
        gates[3],
        Gate::ScreenshotDiff {
            shot: "a.png".into(),
            reference: "b.png".into(),
            max_diff_pct: 2,
        }
    );
    assert_eq!(
        gates[4],
        Gate::Reviewer {
            ask: "Is the fix minimal?".into(),
            model: String::new(),
        }
    );
    // The command gate the order made is the one a workflow step stores.
    let stored = serde_json::to_value(&gates[0]).unwrap();
    assert_eq!(
        stored,
        json!({"kind": "command", "run": "cargo test -p parse", "expect": "ok"})
    );
    let back: Gate = serde_json::from_value(stored).unwrap();
    assert_eq!(back, gates[0]);
    assert_eq!(back.kind(), nyx_core::workflow::GateKind::Command);
}

#[test]
fn the_rendered_task_carries_the_whole_order() {
    let text = parse(&full()).unwrap().render();
    assert_eq!(
        text,
        "Work order: Fix the parser\n\
         Goal: Empty input parses to an empty list\n\
         Facts:\n- parse panics on \"\"\n\
         Files:\n- src/parse.rs\n\
         Read first:\n- src/parse.rs\n\
         Continues task t0.\n\
         Steps:\n1. Add a test\n2. Fix parse\n\
         Constraints:\n- No new dependencies\n\
         Invariants:\n- public API stable\n\
         You may change:\n- src/parse.rs\n\
         Read only:\n- src/lib.rs\n\
         Symbols:\n- parse\n\
         Verify with: `cargo test -p parse`\n\
         Done when every check passes:\n\
         - `cargo test -p parse` exits 0 and its output matches `ok`\n\
         - `src/parse.rs` exists\n\
         - every CI check on acme/parse#12 passes\n\
         - `a.png` differs from `b.png` in at most 2% of pixels\n\
         - a reviewer agrees: Is the fix minimal?\n\
         Report as markdown, at most 5 words. Say which checks passed and which did not."
    );
}

fn block(order: &WorkOrder, status: &str, report: &str) -> Value {
    let line = result_block(order, "task-7", status, report, None);
    let json = line.strip_prefix("result block: ").unwrap();
    serde_json::from_str(json).unwrap()
}

#[test]
fn the_result_block_carries_status_task_id_and_report_fields() {
    let order = parse(&full()).unwrap();
    let done = block(&order, "done", "All five checks passed.");
    assert_eq!(done["status"], "done");
    assert_eq!(done["task_id"], "task-7");
    assert_eq!(
        done["report"],
        json!({"format": "markdown", "max_words": 5, "words": 4, "ok": true})
    );
    assert_eq!(done["acceptance"].as_array().unwrap().len(), 5);
    assert_eq!(
        done["acceptance"][1],
        json!({"kind": "file_exists", "path": "src/parse.rs"})
    );
    let long = block(&order, "partial", "one two three four five six");
    assert_eq!(long["status"], "partial");
    assert_eq!(long["report"]["words"], 6);
    assert_eq!(long["report"]["ok"], false);
    assert_eq!(block(&order, "stopped", "")["report"]["ok"], false);
}

#[test]
fn a_json_report_must_parse() {
    let mut value = full();
    value["report"] = json!({"format": "json"});
    let order = parse(&value).unwrap();
    let fenced = block(&order, "done", "```json\n{\"fixed\": true}\n```");
    assert_eq!(
        fenced["report"],
        json!({"format": "json", "max_words": null, "words": 4, "ok": true})
    );
    assert_eq!(block(&order, "failed", "it broke")["report"]["ok"], false);
}

#[test]
fn report_defects_name_what_a_report_breaks() {
    let order = parse(&full()).unwrap();
    assert_eq!(
        report_defects(&order, "All five checks passed."),
        Vec::<String>::new()
    );
    assert_eq!(
        report_defects(&order, "one two three four five six"),
        ["the report runs 6 words, over its 5-word limit"]
    );
    assert_eq!(report_defects(&order, "  "), ["the report is empty"]);
    let mut value = full();
    value["report"] = json!({"format": "json", "max_words": 2});
    let order = parse(&value).unwrap();
    assert_eq!(
        report_defects(&order, "it broke badly"),
        [
            "the report runs 3 words, over its 2-word limit",
            "the report is not valid JSON"
        ]
    );
}
