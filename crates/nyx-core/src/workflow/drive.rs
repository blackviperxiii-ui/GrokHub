//! The controller that runs a card's gated workflow on its own: the doer works
//! the current step in the card's chat, the step's check runs once that turn
//! ends, and a failed check sends the doer back with the check's reason and
//! evidence after the backoff. It stops when the last step passes (the card is
//! Done), when a step reaches its `retry.max` (the card is Blocked with the
//! reason), and at a person's check, which parks until you answer. There is no
//! daily cap: only a step's own retry cap ends the loop.
//!
//! Every decision reads the card, so after a restart the controller goes on
//! from where the card says it was. The turn it sent is kept on the card: a
//! step's turn is sent once per check, and a turn the restart cut short is
//! checked, not sent again.

use serde::{Deserialize, Serialize};

use super::{current, Gate, Verdict};
use crate::work_item::StepStatus;
use crate::workboard::{BoardCard, BoardStatus};

/// The doer turn sent for `step` after `attempts` checks of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub step: usize,
    pub attempts: u32,
}

/// What the controller does next for one card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    /// Send the doer a turn on this step.
    Dispatch { step: usize },
    /// Run this step's check.
    Check { step: usize },
    /// A turn runs, the backoff runs, or a person's check waits for you.
    Wait,
    /// No workflow, not in Doing, another host's, or finished.
    Stop,
}

/// The next move for `card` on `host`. `live`: a turn runs in the card's chat now.
pub fn next_move(card: &BoardCard, host: &str, live: bool, now: u64) -> Move {
    let Some(w) = &card.workflow else {
        return Move::Stop;
    };
    let others = !card.run_state.host.is_empty() && card.run_state.host != host;
    if card.status != BoardStatus::InProgress || card.archived_ms > 0 || others {
        return Move::Stop;
    }
    let Some(step) = current(card) else {
        return Move::Stop;
    };
    let s = &card.steps[step];
    if live || s.status != StepStatus::Doing || s.parked_ms > 0 || now < s.retry_at_ms {
        return Move::Wait;
    }
    if matches!(s.gate, Some(Gate::Human { .. })) {
        return Move::Check { step };
    }
    match w.turn {
        Some(t) if t.step == step && t.attempts == s.attempts => Move::Check { step },
        _ => Move::Dispatch { step },
    }
}

/// Note that the doer's turn on the current step starts now.
pub fn begin_turn(card: &mut BoardCard) {
    let Some(step) = current(card) else {
        return;
    };
    let attempts = card.steps[step].attempts;
    if let Some(w) = card.workflow.as_mut() {
        w.turn = Some(Turn { step, attempts });
    }
}

/// The doer's work order for the current step: what it is, what done means,
/// and after a failed check its reason and evidence. None without a workflow.
pub fn work_order(card: &BoardCard) -> Option<String> {
    let w = card.workflow.as_ref()?;
    let step = current(card)?;
    let s = &card.steps[step];
    let mut out = format!(
        "Work on this workboard card: {}\n\nIt runs the {} workflow. Step {} of {}: {}.",
        card.title.trim(),
        w.name,
        step + 1,
        card.steps.len(),
        s.text
    );
    if !s.done_when.is_empty() {
        out.push_str(&format!("\nDone when: {}", s.done_when));
    }
    if let Some(p) = s.proof.last().filter(|p| p.verdict == Verdict::Fail) {
        out.push_str(&format!(
            "\n\nIts check failed (try {} of {}): {}",
            s.attempts,
            w.retry_max.max(1),
            p.reason
        ));
        for e in &p.evidence {
            out.push_str(&format!("\n- {e}"));
        }
        out.push_str("\nFix what the check found.");
    }
    let notes = card.notes.trim();
    if !notes.is_empty() {
        out.push_str("\n\nMy notes for this card (follow them):\n");
        out.push_str(notes);
    }
    out.push_str(
        "\n\nWork only on this step. A separate check runs when you finish and decides if it is done. \
         Write the plan or the result in your reply, with the files you changed.",
    );
    Some(out)
}

/// The step a [`work_order`] is for, or `None` for any other message.
pub fn order_step(message: &str) -> Option<usize> {
    let rest = message
        .trim_start()
        .strip_prefix("Work on this workboard card: ")?;
    let (_, rest) = rest.split_once(" workflow. Step ")?;
    let (n, rest) = rest.split_once(" of ")?;
    let total: String = rest.chars().take_while(char::is_ascii_digit).collect();
    rest[total.len()..].strip_prefix(": ")?;
    total.parse::<usize>().ok()?;
    n.parse::<usize>().ok()?.checked_sub(1)
}

#[cfg(test)]
mod tests;
