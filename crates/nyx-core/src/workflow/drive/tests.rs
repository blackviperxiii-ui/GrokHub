use std::collections::BTreeMap;

use super::*;
use crate::wire::PermissionMode;
use crate::work_chat::{settle_card_chat, start_card_chat};
use crate::work_resume::{interrupt_orphans, HOST_CABIN, HOST_SHELL};
use crate::work_run::RunEnd;
use crate::workflow::{
    attach, builtins, park, record, GateKind, Outcome, Proof, Verdict, BACKOFF_DEFAULT_S,
};

const NOW: u64 = 1_000_000;
const PLAN: usize = 0;
const BUILD: usize = 1;
const TEST: usize = 2;
const DONE: usize = 4;

/// A card in Doing on the shipped `default` workflow.
fn card(id: &str) -> Vec<BoardCard> {
    let mut c = BoardCard::new("Fix the tray", "", "");
    c.id = id.into();
    c.status = BoardStatus::InProgress;
    let mut cards = vec![c];
    let t = builtins().into_iter().find(|t| t.id == "default").unwrap();
    let vars = BTreeMap::from([("test_command".to_string(), "cargo test".to_string())]);
    attach(&mut cards, id, &t, &vars, NOW).unwrap();
    cards
}

/// What the host does on a Dispatch: start the doer's turn in the card's chat.
fn dispatch(cards: &mut [BoardCard], now: u64) -> String {
    let c = &mut cards[0];
    let chat = format!("chat-{}", c.id);
    start_card_chat(c, &chat, |_| true, HOST_SHELL, PermissionMode::Auto, now)
        .unwrap()
        .message
}

/// The doer's turn ended normally.
fn turn_done(cards: &mut [BoardCard], now: u64) {
    let chat = cards[0].thread_id.clone().unwrap();
    assert_eq!(
        settle_card_chat(cards, &chat, &RunEnd::Done, now),
        Some(cards[0].id.clone())
    );
}

fn pass(kind: GateKind) -> Proof {
    Proof::new(kind, Verdict::Pass, "looks right", "test")
}

fn exit_1() -> Proof {
    exit_1_reason("exit 1: 2 tests failed")
}

fn exit_1_reason(reason: &str) -> Proof {
    let mut p = Proof::new(GateKind::Command, Verdict::Fail, reason, "shell");
    p.evidence = vec!["tray::tests::opens FAILED".into()];
    p
}

/// Drive the card past Plan and Build with passing reviews.
fn through_build(cards: &mut [BoardCard]) -> u64 {
    let mut now = NOW;
    for step in [PLAN, BUILD] {
        assert_eq!(
            next_move(&cards[0], HOST_SHELL, false, now),
            Move::Dispatch { step }
        );
        dispatch(cards, now);
        turn_done(cards, now);
        assert_eq!(
            next_move(&cards[0], HOST_SHELL, false, now),
            Move::Check { step }
        );
        let id = cards[0].id.clone();
        record(cards, &id, step, pass(GateKind::Reviewer), now).unwrap();
        now += 1;
    }
    now
}

#[test]
fn a_failing_check_sends_the_doer_back_with_its_reason_then_blocks() {
    let mut cards = card("w1");
    let mut now = through_build(&mut cards);
    let first = dispatch(&mut cards, now);
    assert!(first.contains("Step 3 of 5: Test."), "{first}");
    assert!(!first.contains("check failed"), "{first}");
    assert_eq!(next_move(&cards[0], HOST_SHELL, true, now), Move::Wait);
    turn_done(&mut cards, now);
    assert_eq!(cards[0].status, BoardStatus::InProgress);
    for attempt in 1..=2u32 {
        assert_eq!(
            next_move(&cards[0], HOST_SHELL, false, now),
            Move::Check { step: TEST }
        );
        let reason = format!("exit 1: {} tests failed", 3 - attempt);
        let at_ms = now + BACKOFF_DEFAULT_S * 1000 * (1 << (attempt - 1));
        assert_eq!(
            record(&mut cards, "w1", TEST, exit_1_reason(&reason), now),
            Ok(Outcome::Retry { attempt, at_ms })
        );
        assert_eq!(
            next_move(&cards[0], HOST_SHELL, false, at_ms - 1),
            Move::Wait
        );
        now = at_ms;
        assert_eq!(
            next_move(&cards[0], HOST_SHELL, false, now),
            Move::Dispatch { step: TEST }
        );
        let order = dispatch(&mut cards, now);
        assert!(
            order.contains(&format!(
                "Its check failed (try {attempt} of 3): {reason}\n- tray::tests::opens FAILED\nFix what the check found."
            )),
            "{order}"
        );
        turn_done(&mut cards, now);
    }
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, now),
        Move::Check { step: TEST }
    );
    assert_eq!(
        record(&mut cards, "w1", TEST, exit_1(), now),
        Ok(Outcome::Blocked)
    );
    assert_eq!(cards[0].status, BoardStatus::Blocked);
    assert_eq!(
        cards[0].checkpoint.as_ref().unwrap().blocker,
        "Test failed its check: exit 1: 2 tests failed"
    );
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, now + 3_600_000),
        Move::Stop
    );
}

#[test]
fn a_pass_moves_on_by_itself_and_a_persons_check_parks() {
    let mut cards = card("w2");
    dispatch(&mut cards, NOW);
    turn_done(&mut cards, NOW);
    assert_eq!(
        record(&mut cards, "w2", PLAN, pass(GateKind::Reviewer), NOW),
        Ok(Outcome::Advanced { next: BUILD })
    );
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, NOW),
        Move::Dispatch { step: BUILD }
    );
    let order = dispatch(&mut cards, NOW);
    assert!(order.contains("Step 2 of 5: Build.\nDone when: Every change in the plan is made."));
    turn_done(&mut cards, NOW);
    for step in [BUILD, TEST, 3] {
        let kind = cards[0].steps[step].gate.as_ref().unwrap().kind();
        if step != BUILD {
            dispatch(&mut cards, NOW);
            turn_done(&mut cards, NOW);
        }
        record(&mut cards, "w2", step, pass(kind), NOW).unwrap();
    }
    // Your OK: the check runs at once, with no doer turn, and parks.
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, NOW),
        Move::Check { step: DONE }
    );
    park(&mut cards, "w2", DONE, NOW).unwrap();
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, NOW + 86_400_000),
        Move::Wait
    );
    assert_eq!(
        cards[0].workflow.as_ref().unwrap().turn,
        Some(Turn {
            step: 3,
            attempts: 0
        })
    );
    assert_eq!(
        record(&mut cards, "w2", DONE, pass(GateKind::Human), NOW),
        Ok(Outcome::Finished)
    );
    assert_eq!(cards[0].status, BoardStatus::Done);
    assert_eq!(next_move(&cards[0], HOST_SHELL, false, NOW), Move::Stop);
}

#[test]
fn only_a_steps_retry_cap_stops_it_with_no_daily_cap() {
    let mut boards: Vec<Vec<BoardCard>> = (0..40).map(|n| card(&format!("c{n}"))).collect();
    let mut now = NOW;
    for round in 1..=2u32 {
        for cards in boards.iter_mut() {
            assert_eq!(
                next_move(&cards[0], HOST_SHELL, false, now),
                Move::Dispatch { step: PLAN }
            );
            dispatch(cards, now);
            turn_done(cards, now);
            let id = cards[0].id.clone();
            let reason = format!("no test named in round {round}");
            let mut p = Proof::new(GateKind::Reviewer, Verdict::Fail, &reason, "m");
            p.at_ms = now;
            assert!(matches!(
                record(cards, &id, PLAN, p, now),
                Ok(Outcome::Retry { attempt, .. }) if attempt == round
            ));
        }
        now += 3_600_000;
    }
    // 80 failed checks in one day: every card still runs.
    assert!(boards
        .iter()
        .all(|b| next_move(&b[0], HOST_SHELL, false, now) == Move::Dispatch { step: PLAN }));
    let cards = &mut boards[7];
    dispatch(cards, now);
    turn_done(cards, now);
    let p = Proof::new(
        GateKind::Reviewer,
        Verdict::Fail,
        "no test named in round 3",
        "m",
    );
    assert_eq!(record(cards, "c7", PLAN, p, now), Ok(Outcome::Blocked));
    assert_eq!(next_move(&cards[0], HOST_SHELL, false, now), Move::Stop);
    assert_eq!(
        cards[0].checkpoint.as_ref().unwrap().blocker,
        "Plan failed its check: no test named in round 3"
    );
    assert_eq!(
        next_move(&boards[8][0], HOST_SHELL, false, now),
        Move::Dispatch { step: PLAN }
    );
}

/// The board as the app saves it and reads it back after a restart.
fn restart(cards: &[BoardCard], now: u64) -> Vec<BoardCard> {
    let text = serde_json::to_string(cards).unwrap();
    let mut back: Vec<BoardCard> = serde_json::from_str(&text).unwrap();
    assert_eq!(
        interrupt_orphans(&mut back, HOST_SHELL, &[], now),
        Vec::<String>::new()
    );
    back
}

#[test]
fn a_restart_goes_on_from_the_card_and_never_sends_a_turn_twice() {
    let mut cards = card("w4");
    let now = through_build(&mut cards);
    dispatch(&mut cards, now);
    // The app quits while the doer works: the cut-short turn is checked, not sent again.
    let mut cards = restart(&cards, now + 10);
    assert_eq!(cards[0].status, BoardStatus::InProgress);
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, now + 10),
        Move::Check { step: TEST }
    );
    let Outcome::Retry { at_ms, .. } = record(&mut cards, "w4", TEST, exit_1(), now + 10).unwrap()
    else {
        panic!("expected a retry");
    };
    // It quits again in the backoff: it waits it out, then sends one turn.
    let mut cards = restart(&cards, at_ms - 5);
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, at_ms - 5),
        Move::Wait
    );
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, at_ms),
        Move::Dispatch { step: TEST }
    );
    dispatch(&mut cards, at_ms);
    let cards = restart(&cards, at_ms + 1);
    assert_eq!(
        next_move(&cards[0], HOST_SHELL, false, at_ms + 1),
        Move::Check { step: TEST }
    );
    assert_eq!(cards[0].steps[PLAN].status, StepStatus::Done);
    assert_eq!(cards[0].steps[BUILD].status, StepStatus::Done);
}

#[test]
fn it_leaves_other_cards_alone() {
    let mut plain = [BoardCard::new("No workflow", "", "")];
    plain[0].status = BoardStatus::InProgress;
    assert_eq!(next_move(&plain[0], HOST_SHELL, false, NOW), Move::Stop);
    let mut todo = card("w5");
    todo[0].status = BoardStatus::Todo;
    assert_eq!(next_move(&todo[0], HOST_SHELL, false, NOW), Move::Stop);
    let mut cabin = card("w6");
    cabin[0].run_state.host = HOST_CABIN.into();
    assert_eq!(next_move(&cabin[0], HOST_SHELL, false, NOW), Move::Stop);
    assert_eq!(work_order(&plain[0]), None);
}

#[test]
fn a_stopped_turn_still_blocks_the_card() {
    let mut cards = card("w7");
    dispatch(&mut cards, NOW);
    let chat = cards[0].thread_id.clone().unwrap();
    settle_card_chat(&mut cards, &chat, &RunEnd::Stopped, NOW);
    assert_eq!(cards[0].status, BoardStatus::Blocked);
    assert_eq!(next_move(&cards[0], HOST_SHELL, false, NOW), Move::Stop);
}
