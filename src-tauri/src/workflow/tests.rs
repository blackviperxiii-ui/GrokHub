use std::path::PathBuf;

use nyx_core::test_support::shell::fail_with;
use nyx_core::workflow::drive::{next_move, Move};
use nyx_core::workflow::{GateKind, Verdict};
use nyx_core::{BoardStatus, StepStatus};

use super::*;

const NOW: u64 = 1_700_000_000_000;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "loadout-shell-workflow-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// A board with one card running the default workflow, its test step
/// running `test`.
fn started(name: &str, test: &str) -> (PathBuf, String) {
    let dir = temp_dir(name);
    workboard::add(&dir, "Fix the tray", "").unwrap();
    let id = cards(&dir).unwrap()[0].id.clone();
    let vars = BTreeMap::from([("test_command".to_string(), test.to_string())]);
    attach(&dir, &id, "default", &vars, NOW).unwrap();
    (dir, id)
}

fn passes(_: &Job, _: &str, _: &str) -> Result<Ran, String> {
    Ok(Ran::Proof(Proof::new(
        GateKind::Reviewer,
        Verdict::Pass,
        "matches the card",
        "grok-4.7",
    )))
}

fn check(dir: &Path, id: &str, answer: Option<bool>, now: u64) -> CheckView {
    run_check(dir, dir, id, answer, now, &passes).unwrap()
}

#[test]
fn every_shipped_workflow_is_offered() {
    let ids: Vec<String> = templates(&temp_dir("offered"))
        .into_iter()
        .map(|t| t.id)
        .collect();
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
    assert_eq!(
        attach(&temp_dir("none"), "w1", "teleport", &BTreeMap::new(), NOW),
        Err("There is no workflow called teleport.".into())
    );
}

#[test]
fn attaching_starts_the_first_step_and_logs_it() {
    let (dir, id) = started("attach", "exit 0");
    let p = pipeline(&dir, &id).unwrap();
    assert_eq!(p.current, Some(0));
    assert_eq!(p.workflow.as_ref().unwrap().id, "default");
    let names: Vec<&str> = p.steps.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(names, ["Plan", "Build", "Test", "Verify", "Done"]);
    assert_eq!(p.steps[0].status, StepStatus::Doing);
    assert_eq!(
        p.log.last().unwrap().text,
        "Started the Plan, build, test, verify workflow"
    );
}

#[test]
fn a_failed_command_check_is_logged_and_retried() {
    let (dir, id) = started("retry", &fail_with("2 tests failed", 3));
    assert_eq!(check(&dir, &id, None, NOW).end, CheckEnd::Advanced);
    assert_eq!(check(&dir, &id, None, NOW).end, CheckEnd::Advanced);
    let v = check(&dir, &id, None, NOW);
    assert_eq!(v.end, CheckEnd::Retry);
    assert_eq!(v.message, "Test: command check failed (shell): exit 3");
    assert_eq!(
        v.check_in.as_deref(),
        Some("Not quite yet. Test failed its check: exit 3. Try 1 of 3, so it goes back to be fixed. 🔁")
    );
    let test = &v.pipeline.steps[2];
    assert_eq!((test.status, test.attempts), (StepStatus::Doing, 1));
    assert_eq!(test.proof[0].evidence, ["2 tests failed"]);
    assert_eq!(v.pipeline.log.last().unwrap().kind, "check");
    assert_eq!(
        run_check(&dir, &dir, &id, None, NOW + 1, &passes).unwrap_err(),
        "\"Test\" can be checked again in 30s."
    );
}

#[test]
fn a_persons_check_waits_for_an_answer_however_long_it_takes() {
    const HOUR: u64 = 3_600_000;
    let (dir, id) = started("human", "exit 0");
    for _ in 0..4 {
        check(&dir, &id, None, NOW);
    }
    let host = nyx_core::work_resume::HOST_SHELL;
    workboard::change(&dir, |cards| {
        cards[0].status = BoardStatus::InProgress;
        Ok(())
    })
    .unwrap();
    let next = |at| next_move(&cards(&dir).unwrap()[0], host, false, at);
    assert_eq!(next(NOW + 10), Move::Check { step: 4 });
    let parked = check(&dir, &id, None, NOW + 10);
    assert_eq!(parked.end, CheckEnd::Parked);
    assert_eq!(parked.message, "Is this card finished?");
    assert_eq!(parked.pipeline.steps[4].parked_ms, NOW + 10);
    assert_eq!(parked.pipeline.steps[4].attempts, 0);
    assert_eq!(check(&dir, &id, None, NOW + 20).end, CheckEnd::Parked);

    let later = NOW + 10 + HOUR;
    assert_eq!(next(later), Move::Wait);
    let yes = check(&dir, &id, Some(true), later);
    assert_eq!(yes.end, CheckEnd::Finished, "{}", yes.message);
    assert_eq!(yes.pipeline.steps[4].attempts, 1, "passed on the first try");
    assert_eq!(cards(&dir).unwrap()[0].status, BoardStatus::Done);
}

#[test]
fn a_late_no_still_fails_a_persons_check() {
    let (dir, id) = started("human-no", "exit 0");
    for _ in 0..4 {
        check(&dir, &id, None, NOW);
    }
    assert_eq!(check(&dir, &id, None, NOW).end, CheckEnd::Parked);
    let later = NOW + 3_600_000;
    assert_eq!(check(&dir, &id, None, later).end, CheckEnd::Parked);
    let no = check(&dir, &id, Some(false), later);
    assert_eq!(no.end, CheckEnd::Retry);
    assert_eq!(no.message, "Done: your OK check failed (you): you said no");
}

#[test]
fn a_passing_check_says_what_is_next() {
    let (dir, id) = started("passed", "exit 0");
    let v = check(&dir, &id, None, NOW);
    assert_eq!(v.end, CheckEnd::Advanced);
    assert_eq!(
        v.check_in.as_deref(),
        Some("Nice, that one's through. Plan passed its check. Next: Build. ✅")
    );
}

#[test]
fn a_saved_workflow_can_go_on_a_card() {
    let dir = temp_dir("saved");
    let mut t = template(&dir, "app-update").unwrap();
    t.id = "my-app-update".into();
    workflow_store::save(&dir, t).unwrap();
    assert!(templates(&dir).iter().any(|t| t.id == "my-app-update"));
    workboard::add(&dir, "Update the editor", "").unwrap();
    let id = cards(&dir).unwrap()[0].id.clone();
    let vars = BTreeMap::from([
        ("update".to_string(), "echo updated".to_string()),
        ("launch".to_string(), "echo up".to_string()),
    ]);
    let p = attach(&dir, &id, "my-app-update", &vars, NOW).unwrap();
    assert_eq!(p.workflow.unwrap().id, "my-app-update");
}

#[test]
fn advance_restarts_a_blocked_workflow() {
    let (dir, id) = started("blocked", "exit 1");
    check(&dir, &id, None, NOW);
    check(&dir, &id, None, NOW);
    let mut at = NOW;
    assert_eq!(check(&dir, &id, None, at).end, CheckEnd::Retry);
    at += 10_000_000;
    assert_eq!(check(&dir, &id, None, at).end, CheckEnd::Blocked);
    at += 10_000_000;
    assert_eq!(cards(&dir).unwrap()[0].status, BoardStatus::Blocked);
    let feed = crate::pulse::cards(&dir).unwrap();
    let blocked = feed
        .iter()
        .find(|c| c.source_id == format!("workflow:{id}"))
        .unwrap();
    assert_eq!(blocked.title, "Fix the tray failed");
    assert_eq!(
        blocked.body.as_deref(),
        Some("I hit a wall here. Test is blocked: exit 1. It needs you. ⛔")
    );
    assert!(nyx_core::update_feed::card_needs_you(blocked));
    let p = advance(&dir, &id, at).unwrap();
    assert_eq!(
        (p.steps[2].status, p.steps[2].attempts),
        (StepStatus::Doing, 0)
    );
    assert_eq!(p.log.last().unwrap().text, "On Test");
    assert_eq!(cards(&dir).unwrap()[0].status, BoardStatus::InProgress);
}

#[test]
fn redoing_step_at_new_version_logs_stale_reset_reason() {
    let dir = temp_dir("stale-log");
    let t = nyx_core::workflow::parse(
        r#"
id = "two-file"
name = "Build and bundle"
summary = "File proofs bind to content hashes."

[[step]]
name = "Build"
done_when = "dist built."
gate = { kind = "file_exists", path = "dist.bin" }

[[step]]
name = "Package"
done_when = "bundle exists."
gate = { kind = "file_exists", path = "bundle.zip" }
"#,
    )
    .unwrap();
    workflow_store::save(&dir, t).unwrap();
    workboard::add(&dir, "Ship binary", "").unwrap();
    let id = cards(&dir).unwrap()[0].id.clone();
    attach(&dir, &id, "two-file", &BTreeMap::new(), NOW).unwrap();
    std::fs::write(dir.join("dist.bin"), b"build-v1").unwrap();
    std::fs::write(dir.join("bundle.zip"), b"pkg-v1").unwrap();

    assert_eq!(check(&dir, &id, None, NOW).end, CheckEnd::Advanced);
    assert_eq!(check(&dir, &id, None, NOW + 10).end, CheckEnd::Finished);

    // Rebuild dist.bin and run Build again: Package's proof hashed the old build.
    std::fs::write(dir.join("dist.bin"), b"build-v2").unwrap();
    let p = redo(&dir, &id, 0, NOW + 20).unwrap();
    assert_eq!(p.current, Some(0));
    assert_eq!(p.steps[0].attempts, 0);
    assert_eq!(cards(&dir).unwrap()[0].status, BoardStatus::InProgress);
    let v = check(&dir, &id, None, NOW + 30);
    assert_eq!(v.end, CheckEnd::Advanced);
    assert_eq!(v.pipeline.steps[1].status, StepStatus::Doing);
    let reset = &v.pipeline.log.last().expect("reset log entry").text;
    for jargon in ["artifact", "stale proof"] {
        assert!(!reset.contains(jargon), "{reset}");
    }
    assert!(
        !reset
            .split_whitespace()
            .any(|w| w.len() >= 12 && w.chars().all(|c| c.is_ascii_hexdigit())),
        "{reset}"
    );
    let face = crate::workboard::load(&dir).unwrap();
    let card = face
        .columns
        .iter()
        .flat_map(|c| &c.cards)
        .find(|c| c.id == id)
        .unwrap();
    assert_eq!(
        card.workflow.as_ref().and_then(|w| w.reset.as_deref()),
        Some(reset.as_str())
    );

    // Package passes on the new build: the card finishes and the line goes.
    std::fs::write(dir.join("bundle.zip"), b"pkg-v2").unwrap();
    assert_eq!(check(&dir, &id, None, NOW + 40).end, CheckEnd::Finished);
    let face = crate::workboard::load(&dir).unwrap();
    let card = face
        .columns
        .iter()
        .flat_map(|c| &c.cards)
        .find(|c| c.id == id)
        .unwrap();
    assert_eq!(card.workflow.as_ref().and_then(|w| w.reset.clone()), None);
}

#[test]
fn run_again_refuses_a_step_not_finished_and_logs_one_that_is() {
    let (dir, id) = started("run-again", "true");
    assert!(redo(&dir, &id, 1, NOW + 1).is_err());
    assert_eq!(cards(&dir).unwrap()[0].steps[1].status, StepStatus::Planned);
    workboard::change(&dir, |cards| {
        cards[0].steps[1].status = StepStatus::Done;
        cards[0].steps[1].attempts = 2;
        Ok(())
    })
    .unwrap();
    let p = redo(&dir, &id, 1, NOW + 2).unwrap();
    assert_eq!(
        (p.steps[1].status, p.steps[1].attempts),
        (StepStatus::Doing, 0)
    );
    assert_eq!(p.log.last().unwrap().text, "Running Build again");
}

/// One doer turn as the driver runs it: the work order goes to the card's
/// chat, the doer answers there, and the turn settles on the card.
fn doer_turn(
    dir: &Path,
    id: &str,
    chat: &str,
    work: &[nyx_agent::InputItem],
    reply: &str,
) -> String {
    let (say, _) = workboard::change(dir, |cards| {
        let c = cards.iter_mut().find(|c| c.id == id).unwrap();
        c.status = BoardStatus::InProgress;
        nyx_core::work_chat::start_card_chat(
            c,
            chat,
            crate::card_chat::ours,
            nyx_core::work_resume::HOST_SHELL,
            nyx_core::wire::PermissionMode::Auto,
            NOW,
        )
    })
    .unwrap();
    let message = |role: &str, text: &str| nyx_agent::InputItem::Message {
        role: role.into(),
        content: vec![nyx_agent::ContentPart::InputText(text.into())],
    };
    let mut items = vec![message("user", &say.message)];
    items.extend_from_slice(work);
    items.push(message("assistant", reply));
    let _config = nyx_agent::perm::ConfigGuard::set(dir);
    nyx_agent::record_turn(
        &say.chat,
        "/work",
        "m",
        &items,
        &nyx_agent::Usage::default(),
        "none",
        &say.message,
    )
    .unwrap();
    crate::card_chat::start_turn(&say.chat);
    assert!(crate::card_chat::turn_ended(
        dir,
        &say.chat,
        &Ok("end_turn".into())
    ));
    say.message
}

/// What the reviewer was given to read, and the check's end.
fn reviewed(dir: &Path, id: &str, pass: bool, now: u64) -> (String, CheckEnd) {
    let seen = std::cell::RefCell::new(String::new());
    let review = |j: &Job, ask: &str, model: &str| {
        *seen.borrow_mut() = j.work.clone();
        if pass {
            return passes(j, ask, model);
        }
        Ok(Ran::Proof(Proof::new(
            GateKind::Reviewer,
            Verdict::Fail,
            "no test named",
            "grok-4.7",
        )))
    };
    let end = run_check(dir, dir, id, None, now, &review).unwrap().end;
    (seen.into_inner(), end)
}

#[test]
fn the_reviewer_reads_what_the_doer_wrote_for_the_step() {
    let (dir, id) = started("doer-work", "exit 0");
    let chat = "shell-doer-work";
    let order = doer_turn(&dir, &id, chat, &[], "Plan: rebuild the tray icon cache.");
    assert_eq!(
        reviewed(&dir, &id, false, NOW),
        (
            "What the doer wrote for this step:\nPlan: rebuild the tray icon cache.".to_string(),
            CheckEnd::Retry
        )
    );
    assert!(
        order.ends_with("Write the plan or the result in your reply, with the files you changed."),
        "{order}"
    );

    let plan = "Plan: rebuild the tray icon cache and test it with tray::tests.";
    doer_turn(&dir, &id, chat, &[], plan);
    let later = NOW + 60_000;
    let (work, end) = reviewed(&dir, &id, true, later);
    assert_eq!(end, CheckEnd::Advanced);
    assert_eq!(
        work,
        format!(
            "What the doer wrote for this step:\n{plan}\n\nIts earlier try:\nPlan: rebuild the tray icon cache."
        )
    );

    let edit = [
        nyx_agent::InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "write".into(),
            arguments: r#"{"path":"src/tray.rs","content":"fn tray() {}"}"#.into(),
        },
        nyx_agent::InputItem::FunctionCallOutput {
            call_id: "c1".into(),
            output: "wrote src/tray.rs".into(),
        },
    ];
    doer_turn(&dir, &id, chat, &edit, "Rebuilt the cache.");
    workboard::change(&dir, |cards| {
        nyx_core::work_run::note_refs(&mut cards[0], &["assets/tray.png".into()], later);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        reviewed(&dir, &id, true, later).0,
        format!(
            "What the doer wrote for this step:\nRebuilt the cache.\n\n\
             Files changed:\n- assets/tray.png\n- src/tray.rs\n\n\
             Earlier step, Plan:\n{plan}"
        )
    );
}
