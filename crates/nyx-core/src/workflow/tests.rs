use super::*;
use crate::work_item::Checkpoint;

const NOW: u64 = 1_000_000;

fn three_step() -> Template {
    parse(
        r#"
id = "three"
name = "Three steps"
summary = "Plan it, test it, ship it."
vars = ["test_command"]

[[step]]
name = "Plan"
done_when = "There is a plan."
gate = { kind = "reviewer", ask = "Is the plan complete?" }

[[step]]
name = "Test"
done_when = "The test passes."
gate = { kind = "command", run = "{test_command}" }

[[step]]
name = "Ship"
done_when = "You said it shipped."
gate = { kind = "human", ask = "Did it ship?" }
"#,
    )
    .unwrap()
}

fn board(t: &Template) -> Vec<BoardCard> {
    let mut c = BoardCard::new("Fix the tray", "", "");
    c.id = "w1".into();
    c.status = BoardStatus::InProgress;
    let mut cards = vec![c];
    let vars = BTreeMap::from([("test_command".to_string(), "cargo test".to_string())]);
    attach(&mut cards, "w1", t, &vars, NOW).unwrap();
    cards
}

fn pass(kind: GateKind) -> Proof {
    Proof::new(kind, Verdict::Pass, "looks right", "test")
}

fn fail(kind: GateKind, reason: &str) -> Proof {
    Proof::new(kind, Verdict::Fail, reason, "shell")
}

#[test]
fn every_builtin_parses() {
    let ids: Vec<String> = builtins().into_iter().map(|t| t.id).collect();
    assert_eq!(
        ids,
        [
            "default",
            "code-change",
            "pc-driver-update",
            "game-mod-install",
            "shader-cache-clear",
            "app-update"
        ]
    );
    for text in BUILTIN {
        parse(text).unwrap();
    }
}

#[test]
fn default_runs_plan_build_test_verify_done() {
    let t = parse(BUILTIN[0]).unwrap();
    let names: Vec<&str> = t.steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Plan", "Build", "Test", "Verify", "Done"]);
    assert_eq!(
        t.retry,
        Retry {
            max: 3,
            backoff_s: 30
        }
    );
}

#[test]
fn driver_update_runs_on_its_rail_without_waiting() {
    let t = parse(BUILTIN[2]).unwrap();
    let update = &t.steps[2].gate;
    assert!(!update.needs_you());
    assert_eq!(
        update,
        &Gate::Command {
            run: "{update}".into(),
            expect: String::new(),
            risky: true,
            stays_up_s: 0
        }
    );
}

#[test]
fn mod_install_checks_the_game_stays_up() {
    let t = parse(BUILTIN[3]).unwrap();
    assert_eq!(
        t.steps[2].gate,
        Gate::Command {
            run: "{launch}".into(),
            expect: String::new(),
            risky: false,
            stays_up_s: 60
        }
    );
}

#[test]
fn attach_starts_the_first_step_and_fixes_the_plan() {
    let cards = board(&three_step());
    let c = &cards[0];
    let status: Vec<StepStatus> = c.steps.iter().map(|s| s.status).collect();
    assert_eq!(
        status,
        [StepStatus::Doing, StepStatus::Planned, StepStatus::Planned]
    );
    assert!(c.user_steps);
    assert_eq!(c.workflow.as_ref().unwrap().retry_max, 3);
    assert_eq!(c.steps[1].done_when, "The test passes.");
    assert_eq!(c.checkpoint.as_ref().unwrap().next, "Plan");
    assert_eq!(current(c), Some(0));
}

#[test]
fn attach_refuses_a_second_workflow_and_unknown_values() {
    let t = three_step();
    let mut cards = board(&t);
    assert_eq!(
        attach(&mut cards, "w1", &t, &BTreeMap::new(), NOW),
        Err("This card already runs the Three steps workflow.".into())
    );
    let mut fresh = vec![BoardCard::new("Other", "", "")];
    let id = fresh[0].id.clone();
    let vars = BTreeMap::from([("nope".to_string(), "x".to_string())]);
    assert_eq!(
        attach(&mut fresh, &id, &t, &vars, NOW),
        Err("This workflow has no value named `nope`.".into())
    );
}

#[test]
fn same_defect_unchanged_reason_blocks_without_third_retry() {
    let mut cards = board(&three_step());
    assert_eq!(
        record(&mut cards, "w1", 0, pass(GateKind::Reviewer), NOW).unwrap(),
        Outcome::Advanced { next: 1 }
    );
    let first = record(
        &mut cards,
        "w1",
        1,
        fail(GateKind::Command, "test:foo still broken"),
        NOW,
    )
    .unwrap();
    assert!(matches!(first, Outcome::Retry { attempt: 1, .. }));
    assert!(
        cards[0]
            .checkpoint
            .as_ref()
            .unwrap()
            .defects
            .contains("Defects:"),
        "retry should stamp a defect summary"
    );

    let t2 = NOW + 30_000;
    let second = record(
        &mut cards,
        "w1",
        1,
        fail(GateKind::Command, "test:foo still broken"),
        t2,
    )
    .unwrap();
    assert_eq!(second, Outcome::Blocked);
    assert_eq!(cards[0].steps[1].attempts, 2);
    assert_eq!(cards[0].status, BoardStatus::Blocked);
    assert!(
        cards[0]
            .checkpoint
            .as_ref()
            .unwrap()
            .defects
            .contains("test:foo"),
        "{:?}",
        cards[0].checkpoint
    );
}

#[test]
fn a_failing_command_gate_retries_then_blocks_the_card() {
    let mut cards = board(&three_step());
    assert_eq!(
        record(&mut cards, "w1", 0, pass(GateKind::Reviewer), NOW).unwrap(),
        Outcome::Advanced { next: 1 }
    );
    assert_eq!(cards[0].steps[0].status, StepStatus::Done);
    assert_eq!(cards[0].steps[1].status, StepStatus::Doing);

    let first = record(
        &mut cards,
        "w1",
        1,
        fail(GateKind::Command, "2 tests failed"),
        NOW,
    )
    .unwrap();
    assert_eq!(
        first,
        Outcome::Retry {
            attempt: 1,
            at_ms: NOW + 30_000
        }
    );
    let step = &cards[0].steps[1];
    assert_eq!(step.status, StepStatus::Doing);
    assert_eq!(step.attempts, 1);
    assert_eq!(
        cards[0].checkpoint.as_ref().unwrap().next,
        "Fix Test, then check again: 2 tests failed"
    );
    assert_eq!(
        ready(&cards[0], 1, NOW + 29_999),
        Err("\"Test\" can be checked again in 1s.".into())
    );

    let t2 = NOW + 30_000;
    let second = record(
        &mut cards,
        "w1",
        1,
        fail(GateKind::Command, "1 test failed"),
        t2,
    )
    .unwrap();
    assert_eq!(
        second,
        Outcome::Retry {
            attempt: 2,
            at_ms: t2 + 60_000
        }
    );

    let t3 = t2 + 60_000;
    let third = record(
        &mut cards,
        "w1",
        1,
        fail(GateKind::Command, "1 test failed"),
        t3,
    )
    .unwrap();
    assert_eq!(third, Outcome::Blocked);
    let c = &cards[0];
    assert_eq!(c.steps[1].status, StepStatus::Failed);
    assert_eq!(c.steps[1].attempts, 3);
    assert_eq!(c.status, BoardStatus::Blocked);
    assert_eq!(
        c.checkpoint.as_ref().unwrap().blocker,
        "Test failed its check: 1 test failed"
    );
    assert_eq!(
        record(
            &mut cards,
            "w1",
            1,
            fail(GateKind::Command, "again"),
            t3 + 1
        ),
        Err("\"Test\" is not in Doing.".into())
    );
}

#[test]
fn advance_restarts_a_failed_step_with_no_attempts() {
    let mut cards = board(&three_step());
    record(&mut cards, "w1", 0, pass(GateKind::Reviewer), NOW).unwrap();
    for n in 0..3 {
        let at = NOW + n * 10_000_000;
        record(
            &mut cards,
            "w1",
            1,
            fail(GateKind::Command, &format!("red {n}")),
            at,
        )
        .unwrap();
    }
    assert_eq!(cards[0].status, BoardStatus::Blocked);
    assert_eq!(advance(&mut cards, "w1", NOW + 50_000_000), Ok(1));
    let c = &cards[0];
    assert_eq!(c.steps[1].status, StepStatus::Doing);
    assert_eq!(c.steps[1].attempts, 0);
    assert_eq!(c.status, BoardStatus::InProgress);
    assert_eq!(c.checkpoint.as_ref().unwrap().blocker, "");
}

#[test]
fn a_per_template_cap_overrides_the_default() {
    let t = parse(BUILTIN[2]).unwrap();
    let mut c = BoardCard::new("GPU driver", "", "");
    c.id = "w2".into();
    let mut cards = vec![c];
    attach(&mut cards, "w2", &t, &BTreeMap::new(), NOW).unwrap();
    record(
        &mut cards,
        "w2",
        0,
        fail(GateKind::Command, "no score"),
        NOW,
    )
    .unwrap();
    let out = record(
        &mut cards,
        "w2",
        0,
        fail(GateKind::Command, "no score"),
        NOW + 60_000,
    )
    .unwrap();
    assert_eq!(out, Outcome::Blocked);
    assert_eq!(cards[0].steps[0].attempts, 2);
}

#[test]
fn backoff_doubles_and_stops_at_the_cap() {
    assert_eq!(backoff_ms(30, 1), 30_000);
    assert_eq!(backoff_ms(30, 2), 60_000);
    assert_eq!(backoff_ms(30, 3), 120_000);
    assert_eq!(backoff_ms(30, 9), 900_000);
    assert_eq!(backoff_ms(30, 200), 900_000);
}

#[test]
fn the_last_pass_moves_the_card_to_done() {
    let mut cards = board(&three_step());
    record(&mut cards, "w1", 0, pass(GateKind::Reviewer), NOW).unwrap();
    record(&mut cards, "w1", 1, pass(GateKind::Command), NOW).unwrap();
    assert_eq!(
        record(&mut cards, "w1", 2, pass(GateKind::Human), NOW).unwrap(),
        Outcome::Finished
    );
    assert_eq!(cards[0].status, BoardStatus::Done);
    assert_eq!(current(&cards[0]), None);
    assert_eq!(
        advance(&mut cards, "w1", NOW),
        Err("Every step is done.".into())
    );
}

#[test]
fn done_is_refused_with_no_proof() {
    let mut cards = board(&three_step());
    assert_eq!(
        mark_done(&mut cards, "w1", 0, NOW),
        Err("\"Plan\" needs a passing check before it is Done.".into())
    );
    assert_eq!(cards[0].steps[0].status, StepStatus::Doing);
    assert!(!done_allowed(&cards[0].steps[0]));
    cards[0].steps[0]
        .proof
        .push(fail(GateKind::Reviewer, "missing tests"));
    assert!(!done_allowed(&cards[0].steps[0]));
    cards[0].steps[0].proof.push(pass(GateKind::Reviewer));
    assert_eq!(mark_done(&mut cards, "w1", 0, NOW), Ok(()));
    assert_eq!(cards[0].steps[0].status, StepStatus::Done);
    assert!(done_allowed(&WorkStep::new(
        "A plain step",
        StepStatus::Planned
    )));
}

#[test]
fn a_result_needs_a_reason_and_the_right_gate() {
    let mut cards = board(&three_step());
    assert_eq!(
        record(
            &mut cards,
            "w1",
            0,
            Proof::new(GateKind::Reviewer, Verdict::Pass, "  ", "x"),
            NOW
        ),
        Err("A check result needs a reason.".into())
    );
    assert_eq!(
        record(&mut cards, "w1", 0, pass(GateKind::Command), NOW),
        Err("That is a command result; this step's check is review.".into())
    );
    assert_eq!(
        record(&mut cards, "w1", 1, pass(GateKind::Command), NOW),
        Err("Check the step the workflow is on.".into())
    );
    assert_eq!(cards[0].steps[0].attempts, 0);
    assert!(cards[0].steps[0].proof.is_empty());
}

#[test]
fn proof_is_capped() {
    let long = "x".repeat(500);
    let p = Proof::new(GateKind::Command, Verdict::Fail, &long, &long)
        .with_evidence(vec![
            format!("head {long} tail"),
            "b".into(),
            " ".into(),
            "c".into(),
            "d".into(),
            "e".into(),
        ])
        .clean();
    assert_eq!(p.reason.chars().count(), REASON_MAX);
    assert_eq!(p.by.chars().count(), BY_MAX);
    assert_eq!(p.evidence.len(), EVIDENCE_ITEMS_MAX);
    assert_eq!(p.evidence[0].len(), EVIDENCE_ITEM_MAX);
    assert!(p.evidence[0].ends_with("x tail"));
    assert_eq!(p.evidence[1..], ["b", "c", "d"]);

    let mut cards = board(&three_step());
    record(&mut cards, "w1", 0, pass(GateKind::Reviewer), NOW).unwrap();
    for n in 0..2 {
        record(
            &mut cards,
            "w1",
            1,
            fail(GateKind::Command, &format!("fail {n}")),
            NOW + n * 10_000_000,
        )
        .unwrap();
    }
    assert_eq!(cards[0].steps[1].proof.len(), 2);
    let kept: Vec<&str> = cards[0].steps[1]
        .proof
        .iter()
        .map(|p| p.reason.as_str())
        .collect();
    assert_eq!(kept, ["fail 0", "fail 1"]);
    assert_eq!(cards[0].steps[1].proof[1].at_ms, NOW + 10_000_000);
}

#[test]
fn gates_fill_in_the_cards_values() {
    let g = Gate::CiGreen {
        target: "{pr}".into(),
    };
    let vars = BTreeMap::from([("pr".to_string(), "acme/app#12".to_string())]);
    assert_eq!(
        g.with_vars(&vars),
        Ok(Gate::CiGreen {
            target: "acme/app#12".into()
        })
    );
    assert_eq!(
        g.with_vars(&BTreeMap::new()),
        Err("This check needs a value for `pr` first.".into())
    );
    assert_eq!(
        placeholders(r"\d{3} {a1} {_x} {Bad} {ok_2}"),
        ["a1", "ok_2"]
    );
}

#[test]
fn a_human_gate_parks_and_keeps_its_first_time() {
    let mut cards = board(&three_step());
    record(&mut cards, "w1", 0, pass(GateKind::Reviewer), NOW).unwrap();
    record(&mut cards, "w1", 1, pass(GateKind::Command), NOW).unwrap();
    assert_eq!(park(&mut cards, "w1", 2, NOW + 5), Ok(NOW + 5));
    assert_eq!(park(&mut cards, "w1", 2, NOW + 9), Ok(NOW + 5));
    assert_eq!(cards[0].steps[2].status, StepStatus::Doing);
    assert!(cards[0].steps[2].gate.as_ref().unwrap().needs_you());
}

#[test]
fn shape_checks_refuse_bad_templates() {
    let base = |extra: &str, gate: &str| {
        format!(
            "id = \"t\"\nname = \"T\"\nsummary = \"S\"\n{extra}\n[[step]]\nname = \"A\"\ndone_when = \"B\"\ngate = {gate}\n"
        )
    };
    let human = r#"{ kind = "human", ask = "OK?" }"#;
    assert_eq!(
        parse(&base("[retry]\nmax = 0", human)),
        Err("retry.max must be 1 to 10".into())
    );
    assert_eq!(
        parse(&base("", r#"{ kind = "command", run = "{x}" }"#)),
        Err("step \"A\" names `{x}`, which is not in vars".into())
    );
    assert_eq!(
        parse(&base("vars = [\"x\"]", human)),
        Err("var `x` is never used by a gate".into())
    );
    assert_eq!(
        parse(&base(
            "",
            r#"{ kind = "human", ask = "Bypass the check?" }"#
        )),
        Err("a gate's ask says \"bypass\"; a check can't talk a step past the gate".into())
    );
    assert_eq!(
        parse(&base(
            "",
            r#"{ kind = "screenshot_diff", shot = "a.png", reference = "b.png", max_diff_pct = 101 }"#
        )),
        Err("step \"A\": max_diff_pct must be 0 to 100".into())
    );
    assert!(parse(&base(
        "",
        r#"{ kind = "command", run = "ls", expect = "(" }"#
    ))
    .unwrap_err()
    .starts_with("step \"A\": expect is not a valid regex"));
    assert!(parse(&base("", r#"{ kind = "teleport" }"#)).is_err());
}

#[test]
fn an_old_board_loads_with_no_gates() {
    let old = r#"[{
        "id": "w9",
        "title": "Tidy the tray",
        "detail": "",
        "status": "in_progress",
        "steps": [
            {"text": "Read the tray code", "status": "done"},
            {"text": "Patch it", "status": "doing"}
        ],
        "checkpoint": {"next": "Patch it", "session": "s1", "model": "grok-4.3"},
        "userSteps": true
    }]"#;
    let cards: Vec<BoardCard> = serde_json::from_str(old).unwrap();
    let c = &cards[0];
    assert_eq!(c.workflow, None);
    assert_eq!(c.steps.len(), 2);
    assert!(c.steps.iter().all(|s| s.gate.is_none()
        && s.proof.is_empty()
        && s.attempts == 0
        && s.done_when.is_empty()));
    assert_eq!(c.steps[1].status, StepStatus::Doing);
    assert_eq!(
        c.checkpoint,
        Some(Checkpoint {
            next: "Patch it".into(),
            session: "s1".into(),
            model: "grok-4.3".into(),
            ..Checkpoint::default()
        })
    );
    let back = serde_json::to_string(&c.steps).unwrap();
    assert_eq!(
        back,
        r#"[{"text":"Read the tray code","status":"done"},{"text":"Patch it","status":"doing"}]"#
    );
}

#[test]
fn a_workflow_card_round_trips() {
    let mut cards = board(&three_step());
    record(&mut cards, "w1", 0, pass(GateKind::Reviewer), NOW).unwrap();
    let json = serde_json::to_string(&cards).unwrap();
    let back: Vec<BoardCard> = serde_json::from_str(&json).unwrap();
    assert_eq!(back[0].workflow, cards[0].workflow);
    assert_eq!(back[0].steps, cards[0].steps);
    assert!(json.contains(r#""gate":{"kind":"reviewer","ask":"Is the plan complete?"}"#));
}

#[test]
fn run_todos_and_step_edits_leave_a_workflow_alone() {
    let mut cards = board(&three_step());
    let before = cards[0].steps.clone();
    let todos = vec![("Plan".to_string(), "completed".to_string())];
    assert!(!crate::work_run::mirror_todos(&mut cards[0], &todos, NOW));
    assert!(!crate::work_triage::edit_steps(
        &mut cards[0],
        "[x] Plan\n[x] Test\n[x] Ship",
        NOW
    ));
    assert_eq!(cards[0].steps, before);
}

#[test]
fn the_log_line_says_what_was_checked() {
    let p = Proof::new(GateKind::Command, Verdict::Fail, "exit 101", "shell");
    assert_eq!(
        log_text("Test", &p),
        "Test: command check failed (shell): exit 101"
    );
    assert_eq!(
        log_text(
            "Ship",
            &Proof::new(GateKind::Human, Verdict::Pass, "you said yes", "")
        ),
        "Ship: your OK check passed: you said yes"
    );
}

#[test]
fn a_step_keeps_its_last_three_results() {
    let mut cards = board(&three_step());
    record(&mut cards, "w1", 0, pass(GateKind::Reviewer), NOW).unwrap();
    for n in 0..3 {
        record(
            &mut cards,
            "w1",
            1,
            fail(GateKind::Command, &format!("fail {n}")),
            NOW + n * 10_000_000,
        )
        .unwrap();
    }
    advance(&mut cards, "w1", NOW + 40_000_000).unwrap();
    record(
        &mut cards,
        "w1",
        1,
        pass(GateKind::Command),
        NOW + 40_000_000,
    )
    .unwrap();
    let kept: Vec<&str> = cards[0].steps[1]
        .proof
        .iter()
        .map(|p| p.reason.as_str())
        .collect();
    assert_eq!(kept, ["fail 1", "fail 2", "looks right"]);
    assert_eq!(cards[0].steps[1].status, StepStatus::Done);
}

#[test]
fn redo_at_new_sha_resets_only_stale_downstream_steps_and_blocks_finish() {
    let t = parse(
        r#"
id = "build-test-notes"
name = "Build, test, notes"
summary = "Build and test on current artifact, keep legacy step."

[[step]]
name = "Build"
done_when = "Build compiles."
gate = { kind = "command", run = "cargo build" }

[[step]]
name = "Test"
done_when = "Tests pass."
gate = { kind = "command", run = "cargo test" }

[[step]]
name = "Notes"
done_when = "Release notes confirmed."
gate = { kind = "human", ask = "Notes ready?" }
"#,
    )
    .unwrap();
    let mut c = BoardCard::new("Fix the tray", "", "");
    c.id = "w1".into();
    c.status = BoardStatus::InProgress;
    let mut cards = vec![c];
    attach(&mut cards, "w1", &t, &BTreeMap::new(), NOW).unwrap();
    record(
        &mut cards,
        "w1",
        0,
        pass(GateKind::Command).with_artifact_version("sha-aaa111"),
        NOW,
    )
    .unwrap();
    record(
        &mut cards,
        "w1",
        1,
        pass(GateKind::Command).with_artifact_version("sha-aaa111"),
        NOW + 10,
    )
    .unwrap();
    assert_eq!(
        record(&mut cards, "w1", 2, pass(GateKind::Human), NOW + 20).unwrap(),
        Outcome::Finished
    );
    assert_eq!(cards[0].status, BoardStatus::Done);

    // Redo Build at SHA B: Test (versioned SHA A) resets, Notes (unversioned) stays Done.
    redo(&mut cards, "w1", 0, NOW + 30).unwrap();
    assert_eq!(cards[0].status, BoardStatus::InProgress);
    assert_eq!(cards[0].steps[0].status, StepStatus::Doing);

    let (outcome, reset) = record_with_invalidation(
        &mut cards,
        "w1",
        0,
        pass(GateKind::Command).with_artifact_version("sha-bbb222"),
        NOW + 40,
    )
    .unwrap();
    assert_eq!(reset, vec!["Test".to_string()]);
    assert_eq!(outcome, Outcome::Advanced { next: 1 });
    assert_eq!(cards[0].steps[0].status, StepStatus::Done);
    assert_eq!(cards[0].steps[1].status, StepStatus::Doing);
    assert_eq!(cards[0].steps[2].status, StepStatus::Done);
    assert_ne!(cards[0].status, BoardStatus::Done);

    // Cannot mark Test Done manually while its proof still points to SHA A.
    let err = mark_done(&mut cards, "w1", 1, NOW + 45).unwrap_err();
    assert!(err.contains("current artifact"), "{err}");

    // Passing Test at SHA B finishes the card because Notes stayed Done.
    assert_eq!(
        record(
            &mut cards,
            "w1",
            1,
            pass(GateKind::Command).with_artifact_version("sha-bbb222"),
            NOW + 50,
        )
        .unwrap(),
        Outcome::Finished
    );
    assert_eq!(cards[0].status, BoardStatus::Done);

    // Re-running Build on the SAME artifact SHA B must not reset Test.
    redo(&mut cards, "w1", 0, NOW + 60).unwrap();
    let (same_out, same_reset) = record_with_invalidation(
        &mut cards,
        "w1",
        0,
        pass(GateKind::Command).with_artifact_version("sha-bbb222"),
        NOW + 70,
    )
    .unwrap();
    assert!(same_reset.is_empty(), "{same_reset:?}");
    assert_eq!(same_out, Outcome::Finished);
    assert_eq!(cards[0].status, BoardStatus::Done);
}

#[test]
fn ci_green_stale_after_new_push() {
    let t = parse(
        r#"
id = "ci"
name = "CI"
summary = "Build then wait for CI on PR head."

[[step]]
name = "Build"
done_when = "Build passes."
gate = { kind = "command", run = "cargo test" }

[[step]]
name = "CI"
done_when = "All checks green."
gate = { kind = "ci_green", target = "acme/app#12" }
"#,
    )
    .unwrap();
    let mut c = BoardCard::new("PR CI check", "", "");
    c.id = "w1".into();
    c.status = BoardStatus::InProgress;
    let mut cards = vec![c];
    attach(&mut cards, "w1", &t, &BTreeMap::new(), NOW).unwrap();
    assert_eq!(
        record(
            &mut cards,
            "w1",
            0,
            pass(GateKind::Command).with_artifact_version("abc123"),
            NOW,
        )
        .unwrap(),
        Outcome::Advanced { next: 1 }
    );
    assert_eq!(
        record(
            &mut cards,
            "w1",
            1,
            pass(GateKind::CiGreen).with_artifact_version("abc123"),
            NOW + 10,
        )
        .unwrap(),
        Outcome::Finished
    );
    assert_eq!(cards[0].status, BoardStatus::Done);

    redo(&mut cards, "w1", 0, NOW + 50).unwrap();
    let (outcome, reset) = record_with_invalidation(
        &mut cards,
        "w1",
        0,
        pass(GateKind::Command).with_artifact_version("def456"),
        NOW + 100,
    )
    .unwrap();
    assert_eq!(reset, vec!["CI".to_string()]);
    assert_eq!(outcome, Outcome::Advanced { next: 1 });
    assert_eq!(cards[0].steps[1].status, StepStatus::Doing);
    assert_eq!(cards[0].status, BoardStatus::InProgress);
    assert_eq!(current(&cards[0]), Some(1));
}

#[test]
fn legacy_proof_without_artifact_version_loads_and_behaves_as_unversioned() {
    let legacy_json =
        r#"{"kind":"command","verdict":"pass","reason":"exit 0","by":"shell","atMs":42}"#;
    let proof: Proof = serde_json::from_str(legacy_json).expect("legacy proof deserializes");
    assert_eq!(proof.artifact_version, None);
    let roundtrip = serde_json::to_string(&proof).expect("serialize");
    assert!(!roundtrip.contains("artifactVersion"), "{roundtrip}");

    let mut step = crate::WorkStep {
        text: "Test".into(),
        status: StepStatus::Done,
        gate: Some(Gate::Command {
            run: "cargo test".into(),
            expect: String::new(),
            risky: false,
            stays_up_s: 0,
        }),
        proof: vec![proof],
        ..crate::WorkStep::default()
    };
    assert!(done_allowed_for_version(&step, Some("sha-bbb222")));

    // A versioned proof that mismatches current version is refused.
    step.proof[0].artifact_version = Some("sha-aaa111".into());
    assert!(!done_allowed_for_version(&step, Some("sha-bbb222")));
    assert!(done_allowed_for_version(&step, Some("sha-aaa111")));
}

#[test]
fn reset_text_says_in_plain_words_which_steps_run_again() {
    assert_eq!(reset_text("Build", &[]), None);
    assert_eq!(
        reset_text("Build", &["Test".into()]).as_deref(),
        Some("Test will run again because Build changed the work after it passed.")
    );
    let many = reset_text("Build", &["Test".into(), "Lint".into(), "Deploy".into()]).unwrap();
    assert!(
        many.starts_with("Test, Lint and Deploy will run again"),
        "{many}"
    );
    assert!(many.ends_with("after they passed."), "{many}");
}

#[test]
fn a_reset_shows_on_the_card_until_its_steps_pass_again() {
    let mut cards = build_test_notes_done();
    assert_eq!(reset_line(&cards[0]), None);
    redo(&mut cards, "w1", 0, NOW + 30).unwrap();
    record_with_invalidation(
        &mut cards,
        "w1",
        0,
        pass(GateKind::Command).with_artifact_version("sha-bbb222"),
        NOW + 40,
    )
    .unwrap();
    let line = reset_line(&cards[0]).expect("a reset line after the invalidation");
    for jargon in ["sha-bbb222", "artifact", "stale proof"] {
        assert!(!line.contains(jargon), "{line}");
    }
    assert!(line.starts_with("Test "), "{line}");
    record(
        &mut cards,
        "w1",
        1,
        pass(GateKind::Command).with_artifact_version("sha-bbb222"),
        NOW + 50,
    )
    .unwrap();
    assert_eq!(reset_line(&cards[0]), None);

    // Running Test again later changed nothing yet: no old reason comes back.
    redo(&mut cards, "w1", 1, NOW + 60).unwrap();
    assert_eq!(reset_line(&cards[0]), None);
}

#[test]
fn run_again_on_a_blocked_card_lets_the_failed_step_run_after_it() {
    let mut cards = build_test_notes_done();
    cards[0].steps[2].status = StepStatus::Failed;
    cards[0].steps[2].attempts = 3;
    place_card(&mut cards, "w1", KanbanColumn::Blocked, None, NOW + 20);
    assert_eq!(cards[0].status, BoardStatus::Blocked);

    redo(&mut cards, "w1", 1, NOW + 30).unwrap();
    assert_eq!(cards[0].status, BoardStatus::InProgress);
    let notes = &cards[0].steps[2];
    assert_eq!((notes.status, notes.attempts), (StepStatus::Planned, 0));

    let out = record(
        &mut cards,
        "w1",
        1,
        pass(GateKind::Command).with_artifact_version("sha-aaa111"),
        NOW + 40,
    )
    .unwrap();
    assert_eq!(out, Outcome::Advanced { next: 2 });
    assert_eq!(cards[0].steps[2].status, StepStatus::Doing);
}

#[test]
fn run_again_reopens_a_finished_step_which_must_pass_its_check_again() {
    let mut cards = build_test_notes_done();
    assert_eq!(cards[0].status, BoardStatus::Done);
    assert!(cards[0].steps[1].attempts > 0);

    redo(&mut cards, "w1", 1, NOW + 30).unwrap();
    let s = &cards[0].steps[1];
    assert_eq!((s.status, s.attempts), (StepStatus::Doing, 0));
    assert_eq!(cards[0].status, BoardStatus::InProgress);
    assert_eq!(current(&cards[0]), Some(1));

    let out = record(
        &mut cards,
        "w1",
        1,
        fail(GateKind::Command, "red"),
        NOW + 40,
    )
    .unwrap();
    assert!(matches!(out, Outcome::Retry { attempt: 1, .. }), "{out:?}");
    assert_ne!(cards[0].status, BoardStatus::Done);
    assert_eq!(
        record(
            &mut cards,
            "w1",
            1,
            pass(GateKind::Command).with_artifact_version("sha-aaa111"),
            NOW + 1_000_000,
        )
        .unwrap(),
        Outcome::Finished
    );
    assert_eq!(cards[0].status, BoardStatus::Done);
}

#[test]
fn only_a_finished_step_runs_again() {
    let mut cards = board(&three_step());
    let err = redo(&mut cards, "w1", 1, NOW).unwrap_err();
    assert!(err.contains("not finished"), "{err}");
    assert_eq!(cards[0].steps[1].status, StepStatus::Planned);
    assert!(redo(&mut cards, "w1", 9, NOW).is_err());
}

/// The Build, Test, Notes workflow with every step passed at sha-aaa111.
fn build_test_notes_done() -> Vec<BoardCard> {
    let t = parse(
        r#"
id = "build-test-notes"
name = "Build, test, notes"
summary = "Build and test."

[[step]]
name = "Build"
done_when = "Build compiles."
gate = { kind = "command", run = "cargo build" }

[[step]]
name = "Test"
done_when = "Tests pass."
gate = { kind = "command", run = "cargo test" }

[[step]]
name = "Notes"
done_when = "Release notes confirmed."
gate = { kind = "human", ask = "Notes ready?" }
"#,
    )
    .unwrap();
    let mut c = BoardCard::new("Fix the tray", "", "");
    c.id = "w1".into();
    c.status = BoardStatus::InProgress;
    let mut cards = vec![c];
    attach(&mut cards, "w1", &t, &BTreeMap::new(), NOW).unwrap();
    for step in 0..2 {
        record(
            &mut cards,
            "w1",
            step,
            pass(GateKind::Command).with_artifact_version("sha-aaa111"),
            NOW,
        )
        .unwrap();
    }
    record(&mut cards, "w1", 2, pass(GateKind::Human), NOW).unwrap();
    cards
}
