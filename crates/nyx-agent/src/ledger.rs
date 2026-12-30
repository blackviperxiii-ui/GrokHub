//! The work ledger: one durable row per piece of work, on the session's todo
//! list. A work order gets its row before its helper starts; the helper's
//! report and verdict land on that row; compaction keeps it; and a run that
//! stopped mid-turn (a crash, a quit) resumes from the first unfinished row.

use serde::{Deserialize, Serialize};

use crate::session_tools::TodoItem;
use crate::work_order::WorkOrder;

/// Characters of a helper's report kept as one finding.
const FINDING_CHARS: usize = 300;

/// Where a row stands. Stored on [`TodoItem::status`] by [`State::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    InProgress,
    /// Waits on the person's answer.
    WaitingUser,
    /// Waits on something outside the run: a review, a build, a reply.
    WaitingExternal,
    Completed,
    Cancelled,
    Failed,
}

impl State {
    /// Every name a row may carry. `done` and `canceled` read as
    /// `completed` and `cancelled`.
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw.trim() {
            "pending" => Self::Pending,
            "in_progress" => Self::InProgress,
            "waiting_user" => Self::WaitingUser,
            "waiting_external" => Self::WaitingExternal,
            "completed" | "done" => Self::Completed,
            "cancelled" | "canceled" => Self::Cancelled,
            "failed" => Self::Failed,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::WaitingUser => "waiting_user",
            Self::WaitingExternal => "waiting_external",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    /// Work the run can do now.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::InProgress)
    }

    /// Not finished: open, or waiting on someone.
    pub fn is_unfinished(self) -> bool {
        self.is_open() || matches!(self, Self::WaitingUser | Self::WaitingExternal)
    }

    /// The A2A task state a row reads as. Waiting on something outside is
    /// still working; only the person's answer is input required.
    pub fn a2a(self) -> nyx_core::a2a::TaskState {
        use nyx_core::a2a::TaskState;
        match self {
            Self::Pending => TaskState::Submitted,
            Self::InProgress | Self::WaitingExternal => TaskState::Working,
            Self::WaitingUser => TaskState::InputRequired,
            Self::Completed => TaskState::Completed,
            Self::Cancelled => TaskState::Canceled,
            Self::Failed => TaskState::Failed,
        }
    }
}

/// A row's state; `None` for a status no [`State`] names.
pub fn state_of(row: &TodoItem) -> Option<State> {
    State::parse(&row.status)
}

/// A row the ledger keeps through compaction: unfinished, or a helper's.
pub fn kept(row: &TodoItem) -> bool {
    row.worker.is_some() || state_of(row).is_some_and(State::is_unfinished)
}

/// What checks a row's work and how it came out.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Verification {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// `pending` until the helper ends, then `pass`, `fail` or `incomplete`.
    #[serde(default)]
    pub verdict: String,
}

/// A work order handed to a helper.
pub struct Dispatch<'a> {
    pub order: &'a WorkOrder,
    /// The helper's task id.
    pub worker: &'a str,
    pub model: &'a str,
    pub rung: Option<u8>,
}

/// Write the order's row before its helper starts and return the row's id.
/// The row is the one the order continues, else the plan's unfinished row
/// with the order's title, else a new row. Running it again for the same
/// helper changes nothing.
pub fn dispatch(session: &str, d: &Dispatch<'_>) -> Option<String> {
    if session.trim().is_empty() {
        return None;
    }
    let title = d.order.title_line().to_string();
    let continues = d.order.continues.trim();
    let mut id = None;
    crate::session_tools::update_todos(session, |rows| {
        let at = rows
            .iter()
            .position(|r| r.worker.as_deref() == Some(d.worker))
            .or_else(|| {
                (!continues.is_empty())
                    .then(|| {
                        rows.iter()
                            .position(|r| r.worker.as_deref() == Some(continues))
                    })
                    .flatten()
            })
            .or_else(|| {
                rows.iter().position(|r| {
                    r.worker.is_none()
                        && r.content.trim() == title
                        && state_of(r).is_some_and(State::is_unfinished)
                })
            });
        let at = at.unwrap_or_else(|| {
            rows.push(TodoItem {
                id: format!("order-{}", d.worker),
                content: title.clone(),
                ..TodoItem::default()
            });
            rows.len() - 1
        });
        let row = &mut rows[at];
        let before = row.clone();
        row.status = State::InProgress.as_str().to_string();
        row.worker = Some(d.worker.to_string());
        row.order = Some(d.order.goal.trim().to_string());
        row.model = Some(d.model.to_string()).filter(|m| !m.is_empty());
        row.rung = d.rung;
        row.verification = Some(Verification {
            checks: d.order.acceptance.iter().map(|c| c.line()).collect(),
            verdict: "pending".into(),
        });
        id = Some(row.id.clone());
        *row != before
    });
    id
}

/// How a helper's run ended, for its row.
pub struct Landing<'a> {
    pub worker: &'a str,
    /// done, partial, failed, failed:stalled or stopped.
    pub status: &'a str,
    pub report: &'a str,
    /// What the run or its report failed; empty when it met the order.
    pub defects: &'a [String],
    pub model: &'a str,
    pub rung: Option<u8>,
}

/// Mark a helper's row as checking its acceptance before the verdict lands.
pub fn mark_checking(session: &str, worker: &str) {
    if session.trim().is_empty() || worker.trim().is_empty() {
        return;
    }
    crate::session_tools::update_todos(session, |rows| {
        let Some(row) = rows
            .iter_mut()
            .find(|r| r.worker.as_deref() == Some(worker))
        else {
            return false;
        };
        let before = row.verification.clone();
        row.verification
            .get_or_insert_with(Verification::default)
            .verdict = "checking".into();
        row.verification != before
    });
}

/// Put a helper's report and verdict on its row. A report that met the
/// order completes it; a failed run or report fails it; a stopped run is
/// cancelled; a partial run stays in progress. A stall lands as failed
/// with a `failed: stalled` finding for the Plan card.
pub fn land(session: &str, l: &Landing<'_>) {
    if session.trim().is_empty() {
        return;
    }
    let stalled = l.status == "failed:stalled";
    let (state, verdict) = match l.status {
        "done" if l.defects.is_empty() => (State::Completed, "pass"),
        "done" | "failed" | "failed:stalled" => (State::Failed, "fail"),
        "stopped" => (State::Cancelled, "incomplete"),
        _ => (State::InProgress, "incomplete"),
    };
    let mut completed_id = None;
    crate::session_tools::update_todos(session, |rows| {
        let Some(row) = rows
            .iter_mut()
            .find(|r| r.worker.as_deref() == Some(l.worker))
        else {
            return false;
        };
        row.status = state.as_str().to_string();
        if state == State::Completed {
            row.evidence = Some(format!("helper:{}", l.worker));
            completed_id = Some(row.id.clone());
        } else {
            row.evidence = None;
        }
        row.model = Some(l.model.to_string()).filter(|m| !m.is_empty());
        row.rung = l.rung.or(row.rung);
        let said = one_line(l.report, FINDING_CHARS);
        let stalled_line = stalled.then(|| "failed: stalled".to_string());
        let found = stalled_line
            .into_iter()
            .chain(std::iter::once(said).filter(|s| !s.is_empty()))
            .chain(l.defects.iter().map(|d| format!("defect: {d}")));
        for line in found {
            if !row.findings.contains(&line) {
                row.findings.push(line);
            }
        }
        row.verification
            .get_or_insert_with(Verification::default)
            .verdict = verdict.into();
        true
    });
    if let Some(step_id) = completed_id {
        crate::session_tools::record_helper_completion(session, &step_id, l.worker);
    }
}

/// The note a turn carries when the last run stopped mid-turn and left
/// unfinished rows: the rows, and the one to pick up at. `None` otherwise.
pub fn resume_note(session: &str) -> Option<String> {
    if session.trim().is_empty() {
        return None;
    }
    let rows = crate::session_tools::todos_for(session);
    if !rows
        .iter()
        .any(|r| state_of(r).is_some_and(State::is_unfinished))
    {
        return None;
    }
    let info = crate::session::load_session(session).ok()?;
    if !crate::session::turn_is_open(&info) {
        return None;
    }
    let mut lines = vec![
        "The last run stopped before it finished (the app closed or the engine stopped). \
         Its work ledger is restored:"
            .to_string(),
    ];
    for row in rows
        .iter()
        .filter(|r| state_of(r).is_some_and(State::is_unfinished))
    {
        let mut line = format!("- [{}] {}: {}", row.status, row.id, row.content);
        if let (Some(worker), Some(State::InProgress)) = (&row.worker, state_of(row)) {
            line.push_str(&format!(
                " (its helper {worker} stopped with the run; send the order again with continue: {worker})"
            ));
        }
        lines.push(line);
    }
    if let Some(first) = rows
        .iter()
        .find(|r| state_of(r).is_some_and(State::is_open))
    {
        lines.push(format!(
            "Pick up at {}: {}, unless the person's new message asks for something else.",
            first.id, first.content
        ));
    }
    Some(lines.join("\n"))
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[path = "ledger_tests.rs"]
mod tests;
