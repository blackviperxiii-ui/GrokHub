//! Guardrails for the on-device small worker beside the orchestrator.
//!
//! A local worker only takes [`crate::work_order::Size::Small`] orders with at
//! most one write target (or read-only) and at most [`WORKER_MAX_ROUNDS`]
//! planned steps. Larger orders run on the loaded orchestrator. After one
//! failed acceptance check the order climbs straight to the lead; the same
//! failing tool call twice stops the worker run so the climb can take over.

use std::cell::{Cell, RefCell};

use crate::subagent_policy::Rung;
use crate::work_order::{Size, WorkOrder};

/// Planned tool rounds a local worker may take (order `steps`, or 1 when empty).
pub const WORKER_MAX_ROUNDS: usize = 8;
/// Write targets a local worker may touch (read-only orders are fine).
pub const WORKER_MAX_WRITES: usize = 1;
/// Send-backs on the worker after a failed check before climbing to the lead.
pub const RETRIES_LOCAL_WORKER: u32 = 1;

/// Why an order is too big for the local worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipWhy {
    Size,
    Writes,
    Rounds,
}

/// How many tool rounds the order plans for.
pub fn rounds_hint(order: &WorkOrder) -> usize {
    order.steps.len().max(1)
}

/// Whether the local worker may run this order.
pub fn admits(order: &WorkOrder) -> bool {
    skip_why(order).is_none()
}

/// The first reason the worker must refuse, if any.
pub fn skip_why(order: &WorkOrder) -> Option<SkipWhy> {
    if order.size != Size::Small {
        return Some(SkipWhy::Size);
    }
    if order.target.writes.len() > WORKER_MAX_WRITES {
        return Some(SkipWhy::Writes);
    }
    if rounds_hint(order) > WORKER_MAX_ROUNDS {
        return Some(SkipWhy::Rounds);
    }
    None
}

/// Local-pair ladder: after the worker, escalate to the loaded lead (skip the
/// online-only worker-high effort bump).
pub fn next_rung_local(rung: Rung) -> Option<Rung> {
    match rung {
        Rung::Worker | Rung::WorkerHigh => Some(Rung::Lead),
        Rung::Lead => None,
    }
}

/// Prefer higher quants when several worker files fit (Q8 > Q6 > Q5 > Q4).
pub fn quant_pref(file_name: &str) -> u8 {
    let upper = file_name.to_ascii_uppercase();
    if upper.contains("Q8") {
        4
    } else if upper.contains("Q6") {
        3
    } else if upper.contains("Q5") {
        2
    } else if upper.contains("Q4") {
        1
    } else {
        0
    }
}

/// Drop `--jinja` from launch args when the engine's help is known and does
/// not list it. An empty option set (probe failed) keeps `--jinja`.
pub fn apply_tool_grammar(args: &mut Vec<String>, options: &std::collections::BTreeSet<String>) {
    if !options.is_empty() && !options.contains("--jinja") {
        args.retain(|a| a != "--jinja");
    }
}

thread_local! {
    /// Counts the same failing tool call (name + args) on a worker run.
    static FAIL: RefCell<Option<(String, u32)>> = const { RefCell::new(None) };
    /// This helper thread is running on the local worker role.
    static ON_WORKER: Cell<bool> = const { Cell::new(false) };
}

/// Mark whether this helper thread is answering on the local worker.
pub fn set_on_worker(on: bool) {
    ON_WORKER.with(|c| c.set(on));
    if !on {
        clear_fails();
    }
}

/// This helper is on the local worker (for repeat-after-error).
pub fn on_worker() -> bool {
    ON_WORKER.with(Cell::get)
}

/// Forget the worker's failing-call streak (new run or leave worker).
pub fn clear_fails() {
    FAIL.with(|f| *f.borrow_mut() = None);
}

/// Note a failed tool call. Returns true when the same call has failed twice
/// and the worker must stop.
pub fn note_tool_fail(name: &str, arguments: &str) -> bool {
    if !on_worker() {
        return false;
    }
    let key = format!("{name}\n{arguments}");
    FAIL.with(|f| {
        let mut slot = f.borrow_mut();
        match slot.as_mut() {
            Some((prev, n)) if *prev == key => {
                *n = n.saturating_add(1);
                *n >= 2
            }
            _ => {
                *slot = Some((key, 1));
                false
            }
        }
    })
}

#[cfg(test)]
#[path = "local_worker_tests.rs"]
mod tests;
