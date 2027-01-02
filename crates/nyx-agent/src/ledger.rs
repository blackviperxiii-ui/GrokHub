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

/// [`dispatch_on`] with no row named.
#[cfg(test)]
pub fn dispatch(session: &str, d: &Dispatch<'_>) -> Option<String> {
    dispatch_on(session, d, None)
}

/// Write the order's row before its helper starts and return the row's id.
/// The row is the one the order continues, else the plan's free row `row`,
/// else the plan's unfinished row with the order's title, else a new row.
/// Running it again for the same helper changes nothing.
pub(crate) fn dispatch_on(session: &str, d: &Dispatch<'_>, row: Option<&str>) -> Option<String> {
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
                let row = row?;
                rows.iter().position(|r| r.id == row && r.worker.is_none())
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

/// The plan's unfinished row a helper's `description` names: by its id, as
/// `"<id>: <task>"`, or by its text.
pub(crate) fn plan_row(session: &str, description: &str) -> Option<String> {
    let description = description.trim();
    if description.is_empty() {
        return None;
    }
    let rows = crate::session_tools::todos_for(session);
    let open = || {
        rows.iter()
            .filter(|r| r.worker.is_none() && state_of(r).is_some_and(State::is_unfinished))
    };
    let named = description
        .split_once(':')
        .map_or(description, |(id, _)| id);
    open()
        .find(|r| !r.id.is_empty() && r.id == named.trim())
        .or_else(|| open().find(|r| r.content.trim().eq_ignore_ascii_case(description)))
        .map(|r| r.id.clone())
}

/// Moves a helper's row between waiting (`pending`) and running.
pub(crate) fn set_state(session: &str, worker: &str, state: State) {
    crate::session_tools::update_todos(session, |rows| {
        rows.iter_mut()
            .find(|r| r.worker.as_deref() == Some(worker))
            .map(|r| r.status = state.as_str().to_string())
            .is_some()
    });
}

/// Records the checks that ran on a helper's work, when they were chosen
/// after it started.
pub(crate) fn set_checks(session: &str, worker: &str, order: &WorkOrder) {
    let checks: Vec<String> = order.acceptance.iter().map(|c| c.line()).collect();
    crate::session_tools::update_todos(session, |rows| {
        rows.iter_mut()
            .find(|r| r.worker.as_deref() == Some(worker))
            .map(|r| {
                r.verification
                    .get_or_insert_with(Verification::default)
                    .checks = checks
            })
            .is_some()
    });
}

/// Where a task another one depends on stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Standing {
    Waiting,
    Done,
    /// It ended without finishing, and how.
    Failed(String),
}

/// One helper of a project chat, as the helpers after it see it.
struct Started {
    hub: String,
    id: String,
    names: Vec<String>,
    row: Option<String>,
    ticket: u64,
    after: Vec<String>,
    ended: Option<Standing>,
}

/// Helpers remembered across chats.
const STARTED_CAP: usize = 512;

static STARTED: std::sync::Mutex<Vec<Started>> = std::sync::Mutex::new(Vec::new());

fn started() -> std::sync::MutexGuard<'static, Vec<Started>> {
    STARTED.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a new helper waits for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct After {
    /// The helpers it builds on, and the ones those built on.
    pub ids: Vec<String>,
    /// The ones it names itself.
    pub named: Vec<String>,
    /// Their places in the spawn policy.
    pub tickets: Vec<u64>,
    /// A task that already failed, and how.
    pub failed: Option<String>,
}

/// A helper that started in a project chat.
pub(crate) struct Start<'a> {
    pub id: &'a str,
    pub names: [&'a str; 2],
    pub row: Option<String>,
    pub ticket: u64,
    pub after: &'a After,
}

pub(crate) fn remember(hub: &crate::tasks::TaskHub, s: Start<'_>) {
    let mut all = started();
    if all.len() >= STARTED_CAP {
        let oldest = all.iter().position(|h| h.ended.is_some()).unwrap_or(0);
        all.remove(oldest);
    }
    all.push(Started {
        hub: hub.nonce().to_string(),
        id: s.id.to_string(),
        names: s
            .names
            .iter()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect(),
        row: s.row,
        ticket: s.ticket,
        after: s.after.ids.clone(),
        ended: None,
    });
}

/// Notes how helper `id` ended, before its result is handed over.
pub(crate) fn ended(hub: &crate::tasks::TaskHub, id: &str, standing: Standing) {
    if let Some(h) = started()
        .iter_mut()
        .rev()
        .find(|h| h.hub == hub.nonce() && h.id == id)
    {
        h.ended = Some(standing);
    }
}

fn standing(hub: &crate::tasks::TaskHub, h: &Started) -> Standing {
    if let Some(ended) = &h.ended {
        return ended.clone();
    }
    match hub.rows().into_iter().find(|r| r.id == h.id) {
        Some(row) if row.state == crate::tasks::TaskState::Running => Standing::Waiting,
        _ => Standing::Failed("stopped".into()),
    }
}

fn not_done(name: &str, how: &str) -> String {
    format!("it depends on {name}, which {how}")
}

/// Where the helpers in `after` stand now: `Err` names one that failed,
/// `Ok(true)` means every one is done.
pub(crate) fn ready(hub: &crate::tasks::TaskHub, after: &After) -> Result<bool, String> {
    if let Some(why) = &after.failed {
        return Err(why.clone());
    }
    let all = started();
    let mut done = true;
    for id in &after.named {
        let Some(h) = all
            .iter()
            .rev()
            .find(|h| h.hub == hub.nonce() && &h.id == id)
        else {
            return Err(not_done(id, "is gone"));
        };
        match standing(hub, h) {
            Standing::Done => {}
            Standing::Waiting => done = false,
            Standing::Failed(how) => return Err(not_done(id, &how)),
        }
    }
    Ok(done)
}

/// Resolves `depends_on` for a new helper of `session`: each entry is a
/// helper's task id, a ledger row's id, or a helper's title. `own` are the
/// new helper's names and `caller` the helper starting it.
pub(crate) fn resolve(
    hub: &crate::tasks::TaskHub,
    session: &str,
    depends_on: &[String],
    own: &[&str],
    caller: Option<&str>,
) -> Result<After, String> {
    let mut after = After::default();
    let wanted: Vec<&str> = depends_on
        .iter()
        .map(|d| d.trim())
        .filter(|d| !d.is_empty())
        .collect();
    if wanted.is_empty() {
        return Ok(after);
    }
    let rows = crate::session_tools::todos_for(session);
    let all = started();
    let here: Vec<&Started> = all.iter().filter(|h| h.hub == hub.nonce()).collect();
    for name in wanted {
        let is = |other: &str| !other.trim().is_empty() && other.trim().eq_ignore_ascii_case(name);
        if own.iter().any(|o| is(o)) {
            return Err(format!(
                "depends_on names `{name}`, which is this task itself"
            ));
        }
        let row = rows
            .iter()
            .rev()
            .find(|r| r.id == name)
            .or_else(|| {
                rows.iter()
                    .rev()
                    .find(|r| r.worker.as_deref() == Some(name))
            })
            .or_else(|| rows.iter().rev().find(|r| is(&r.content)));
        let helper = here
            .iter()
            .rev()
            .find(|h| h.id == name)
            .or_else(|| {
                let row = row?;
                here.iter()
                    .rev()
                    .find(|h| h.row.as_deref() == Some(&row.id))
            })
            .or_else(|| here.iter().rev().find(|h| h.names.iter().any(|n| is(n))));
        let Some(h) = helper else {
            let Some(row) = row else {
                return Err(format!(
                    "depends_on names `{name}`, and no helper or task here has that id or \
                     title. Start that task first, then name its task id."
                ));
            };
            let how = match state_of(row) {
                Some(State::Completed) => continue,
                Some(State::Failed) => "failed",
                Some(State::Cancelled) => "was cancelled",
                _ if row.worker.is_some() => "did not finish",
                _ => {
                    return Err(format!(
                        "depends_on names `{name}`, which has not started. Start that task \
                         first."
                    ))
                }
            };
            after.failed.get_or_insert_with(|| not_done(name, how));
            continue;
        };
        let mut chain = h.after.clone();
        chain.push(h.id.clone());
        if caller.is_some_and(|c| chain.iter().any(|id| id == c)) {
            return Err(format!(
                "depends_on names `{name}`, the helper starting this one, which can't finish first"
            ));
        }
        if let Standing::Failed(how) = standing(hub, h) {
            after.failed.get_or_insert_with(|| not_done(name, &how));
        }
        if !after.named.contains(&h.id) {
            after.named.push(h.id.clone());
        }
        for id in chain {
            if !after.ids.contains(&id) {
                after
                    .tickets
                    .extend(here.iter().filter(|o| o.id == id).map(|o| o.ticket));
                after.ids.push(id);
            }
        }
    }
    Ok(after)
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
