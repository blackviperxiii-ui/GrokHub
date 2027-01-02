//! Checks a work order helper's finished work against the order's acceptance
//! checks before the lead reads it as done.
//!
//! Command, file, CI and screenshot checks run through
//! [`crate::workflow_gate::run_gate`]; judge checks go to a fresh-context
//! judge that sees only the order and the artifact ([`crate::judge::grade_order`]).
//! Each check leaves a [`WorkStep`] with its proof, stamped with the version
//! of the order's write targets. The rows of a session's helpers are kept
//! until the lead's turn ends: a row whose checks failed, or whose targets
//! changed after they passed, heads the lead's reply as NOT VERIFIED.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use nyx_core::defect_ledger::{delta_note, DefectDelta};
use nyx_core::work_item::{StepStatus, WorkStep};
use nyx_core::workflow::{done_allowed_for_version, GateKind, Proof, Verdict};
use serde_json::{json, Value};

use crate::board_github::GithubCall;
use crate::client::ModelClient;
use crate::skills::clip_chars;
use crate::work_order::{Check, WorkOrder};
use crate::workflow_gate::{paths_version, run_gate, GateCtx, GateRun};
use crate::{CancelToken, Usage};

/// Tries the same helper gets, on one rung, after an answer fails a check.
pub const RETRIES_PER_RUNG: u32 = 2;
/// Send-backs a local-pair worker gets before the order climbs to the lead.
pub const RETRIES_LOCAL_WORKER: u32 = crate::route::local_worker::RETRIES_LOCAL_WORKER;

/// How much of each written file the judge sees.
const FILE_CLIP: usize = 4000;
/// How many written files the judge sees.
const FILES_SHOWN: usize = 8;
/// How much of a failed check's output goes back to the helper.
const EVIDENCE_CLIP: usize = 1500;

/// Where a helper's checks run.
pub struct Ctx<'a> {
    pub cwd: &'a Path,
    pub github: &'a dyn GithubCall,
    pub client: &'a dyn ModelClient,
    pub model: &'a str,
    pub cancel: &'a CancelToken,
    pub conversation_id: &'a str,
}

/// What checking one finished try came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// One step per acceptance check, in order, each with its proof.
    pub steps: Vec<WorkStep>,
    /// Why the work cannot be checked at all; no retry fixes it.
    pub unchecked: Option<String>,
}

impl Checked {
    pub fn passed(&self) -> bool {
        self.unchecked.is_none() && self.failed().next().is_none()
    }

    fn failed(&self) -> impl Iterator<Item = (&WorkStep, &Proof)> {
        self.steps.iter().filter_map(|step| {
            step.proof
                .last()
                .filter(|p| p.verdict == Verdict::Fail)
                .map(|p| (step, p))
        })
    }

    /// Each failed check with what it saw, for the defect ledger and the
    /// helper.
    pub fn failures(&self) -> Vec<String> {
        self.failed()
            .map(|(step, proof)| {
                let mut line = format!("{}: {}", step.text, proof.reason);
                let evidence = proof.evidence.join("\n");
                if !evidence.trim().is_empty() {
                    line.push('\n');
                    line.push_str(&tail(evidence.trim(), EVIDENCE_CLIP));
                }
                line
            })
            .collect()
    }

    /// The failed checks in one line each, for a climb's brief.
    pub fn defects(&self) -> Vec<String> {
        self.failed()
            .map(|(step, proof)| format!("check failed: {} ({})", step.text, proof.reason))
            .collect()
    }

    /// The note that sends the same helper back, with the failed checks,
    /// what they saw, and what the ledger makes of the defects.
    pub fn send_back_note(&self, delta: &DefectDelta) -> String {
        let mut lines = vec!["These acceptance checks of the work order failed:".to_string()];
        lines.extend(self.failures().iter().map(|f| format!("- {f}")));
        lines.push(delta_note(delta));
        lines.push("Fix them and finish the order.".into());
        lines.join("\n")
    }
}

/// Runs every acceptance check of `order` against the helper's finished
/// work. `said` is the helper's report. The judge's tokens go on `usage`.
pub fn check(order: &WorkOrder, ctx: &Ctx, said: &str, usage: &mut Usage) -> Checked {
    let version = paths_version(ctx.cwd, &order.target.writes);
    let judged = judge_proofs(order, ctx, said, usage);
    let mut steps = Vec::new();
    let mut unchecked = None;
    let mut judged = judged.map(|proofs| proofs.into_iter());
    for check in &order.acceptance {
        let proof = match check {
            Check::Judge { .. } => match judged.as_mut() {
                Ok(proofs) => proofs.next(),
                Err(why) => {
                    unchecked.get_or_insert_with(|| why.clone());
                    None
                }
            },
            _ => match run_gate(order.title_line(), &check.gate(), &gate_ctx(ctx)) {
                GateRun::Done(proof) => Some(proof),
                GateRun::Wait { reason } | GateRun::Refused(reason) => {
                    unchecked.get_or_insert_with(|| format!("{}: {reason}", check.line()));
                    None
                }
            },
        };
        let proof = proof.map(|p| match &version {
            Some(v) => p.with_artifact_version(v.clone()),
            None => p,
        });
        steps.push(step(check, proof));
    }
    Checked { steps, unchecked }
}

fn gate_ctx<'a>(ctx: &'a Ctx<'a>) -> GateCtx<'a> {
    GateCtx {
        cwd: ctx.cwd,
        github: ctx.github,
    }
}

fn step(check: &Check, proof: Option<Proof>) -> WorkStep {
    let status = match proof.as_ref().map(|p| p.verdict) {
        Some(Verdict::Pass) => StepStatus::Done,
        Some(Verdict::Fail) => StepStatus::Failed,
        None => StepStatus::Planned,
    };
    let mut step = WorkStep::new(check.line(), status);
    step.gate = Some(check.gate());
    step.attempts = u32::from(proof.is_some());
    step.proof = proof.into_iter().collect();
    step
}

/// One proof per judge check, in order, or why the judge could not grade.
fn judge_proofs(
    order: &WorkOrder,
    ctx: &Ctx,
    said: &str,
    usage: &mut Usage,
) -> Result<Vec<Proof>, String> {
    let asks = crate::judge::order_criteria(order);
    if asks.is_empty() {
        return Ok(Vec::new());
    }
    let model = order
        .acceptance
        .iter()
        .find_map(|check| match check {
            Check::Judge { model, .. } if !model.trim().is_empty() => Some(model.trim()),
            _ => None,
        })
        .unwrap_or(ctx.model);
    let artifact = artifact(ctx.cwd, &order.target.writes, said);
    let verdict = crate::judge::grade_order(
        ctx.client,
        ctx.cancel,
        model,
        ctx.conversation_id,
        order,
        &artifact,
        usage,
    );
    let unmet = match verdict {
        crate::judge::Verdict::Satisfied => Vec::new(),
        crate::judge::Verdict::Unmet(unmet) => unmet,
        crate::judge::Verdict::Failed(why) => {
            return Err(format!("the independent judge could not grade it: {why}"))
        }
        crate::judge::Verdict::Cancelled => return Err("the judge was stopped".into()),
    };
    Ok(asks
        .iter()
        .map(|ask| match unmet.iter().find(|u| &u.criterion == ask) {
            Some(u) => Proof::new(GateKind::Reviewer, Verdict::Fail, &u.reason, model),
            None => Proof::new(GateKind::Reviewer, Verdict::Pass, "met", model),
        })
        .collect())
}

/// What the order judge grades: the helper's report, then the files it may
/// change as they are now.
pub fn artifact(cwd: &Path, writes: &[String], said: &str) -> String {
    let mut out = vec!["Report:".to_string(), said.trim().to_string()];
    let mut files = Vec::new();
    for path in writes.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        let full = cwd.join(path);
        if full.is_file() {
            files.push((path.to_string(), full));
        } else if let Ok(entries) = std::fs::read_dir(&full) {
            let mut inside: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            inside.sort();
            files.extend(inside.into_iter().map(|p| {
                let shown = p.strip_prefix(cwd).unwrap_or(&p).display().to_string();
                (shown, p)
            }));
        } else {
            out.push(format!("--- {path}: not there"));
        }
    }
    for (shown, full) in files.into_iter().take(FILES_SHOWN) {
        let text = std::fs::read_to_string(&full)
            .map(|t| clip_chars(&t, FILE_CLIP))
            .unwrap_or_else(|_| "(not text)".into());
        out.push(format!("--- {shown}"));
        out.push(text);
    }
    out.join("\n")
}

fn tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let kept: String = text.chars().skip(count - max).collect();
    format!("…{kept}")
}

/// One ordered helper's outcome, held for the lead's turn.
#[derive(Debug, Clone)]
pub struct Row {
    pub title: String,
    pub cwd: PathBuf,
    pub writes: Vec<String>,
    pub steps: Vec<WorkStep>,
    /// Why the row is not verified; `None` once every check passed.
    pub not_verified: Option<String>,
}

impl Row {
    /// The row for an ordered helper that ended `status` (done, partial,
    /// failed, stopped) after its last check `checked`.
    pub fn new(
        order: &WorkOrder,
        cwd: &Path,
        status: &str,
        report_ok: bool,
        checked: Option<&Checked>,
    ) -> Self {
        let not_verified = match (status, checked) {
            ("done", _) if !report_ok => {
                Some("its report broke the order's report contract".into())
            }
            ("done", Some(c)) if c.passed() => None,
            ("done", Some(c)) => Some(match &c.unchecked {
                Some(why) => format!("not checked: {why}"),
                None => format!("still failing: {}", c.defects().join("; ")),
            }),
            ("done", None) => Some("its checks did not run".into()),
            (other, _) => Some(format!("the helper's run ended {other}")),
        };
        Self {
            title: order.title_line().to_string(),
            cwd: cwd.to_path_buf(),
            writes: order.target.writes.clone(),
            steps: checked.map(|c| c.steps.clone()).unwrap_or_default(),
            not_verified,
        }
    }

    /// The result block's verification part: whether the row is done or
    /// blocked, and every check's proof.
    pub fn block(&self) -> Value {
        json!({
            "verified": self.not_verified.is_none(),
            "row": if self.not_verified.is_none() { "done" } else { "blocked" },
            "why": self.not_verified,
            "checks": self.steps.iter().map(|s| json!({
                "check": s.text,
                "proof": s.proof.last(),
            })).collect::<Vec<_>>(),
        })
    }

    /// The line the lead's reply carries for an unverified row.
    pub fn banner_line(&self) -> Option<String> {
        self.not_verified
            .as_ref()
            .map(|why| format!("{NOT_VERIFIED}{} ({why})", self.title))
    }

    /// A verified row whose write targets changed after its checks passed is
    /// no longer verified: its proofs are stamped with the old version.
    fn recheck(&mut self) {
        if self.not_verified.is_some() || self.steps.is_empty() {
            return;
        }
        let now = paths_version(&self.cwd, &self.writes);
        if self
            .steps
            .iter()
            .any(|step| !done_allowed_for_version(step, now.as_deref()))
        {
            self.not_verified = Some(format!(
                "{} changed after its checks passed",
                self.writes.join(", ")
            ));
        }
    }
}

/// How an unverified row's line starts.
pub const NOT_VERIFIED: &str = "NOT VERIFIED: ";

static ROWS: OnceLock<Mutex<HashMap<String, Vec<Row>>>> = OnceLock::new();

fn rows() -> &'static Mutex<HashMap<String, Vec<Row>>> {
    ROWS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The first acceptance command that ran and passed among `steps`.
fn passed_command(steps: &[WorkStep]) -> Option<String> {
    steps.iter().find_map(|step| match &step.gate {
        Some(nyx_core::workflow::Gate::Command { run, .. })
            if step
                .proof
                .last()
                .is_some_and(|p| p.verdict == Verdict::Pass) =>
        {
            Some(run.clone())
        }
        _ => None,
    })
}

impl Checked {
    /// Whether these checks passed and one of them ran a command.
    pub(crate) fn ran_and_passed(&self) -> bool {
        self.passed() && passed_command(&self.steps).is_some()
    }
}

/// Tells `helper`'s run whether `order` checks its changes with a command
/// once it finishes.
pub(crate) fn expect(helper: &str, order: Option<&WorkOrder>) {
    let runs = order.is_some_and(|o| {
        o.acceptance
            .iter()
            .any(|c| matches!(c, Check::Command { risky: false, .. }))
    });
    crate::checkpoint::credit::expect_acceptance(helper, runs);
}

/// A passed acceptance command and the files it covered.
pub(crate) type Credit = (String, Vec<String>);

static CREDITS: OnceLock<Mutex<HashMap<String, Vec<Credit>>>> = OnceLock::new();

fn credits() -> &'static Mutex<HashMap<String, Vec<Credit>>> {
    CREDITS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Acceptance commands that passed for `session`'s helpers since the last call.
pub(crate) fn take_credits(session: &str) -> Vec<Credit> {
    credits()
        .lock()
        .ok()
        .and_then(|mut map| map.remove(session))
        .unwrap_or_default()
}

/// Keep `row` for the lead whose session is `session`, until its turn ends.
pub fn record(session: &str, row: Row) {
    let writes = row.writes.clone();
    record_crediting(session, row, writes);
}

/// [`record`], crediting a passed check for `writes`.
pub(crate) fn record_crediting(session: &str, row: Row, writes: Vec<String>) {
    if row.not_verified.is_none()
        && crate::checkpoint::credit::applies(session)
        && let Some(command) = passed_command(&row.steps)
        && let Ok(mut map) = credits().lock()
    {
        map.entry(session.to_string())
            .or_default()
            .push((command, writes));
    }
    if let Ok(mut map) = rows().lock() {
        map.entry(session.to_string()).or_default().push(row);
    }
}

/// Ends `session`'s rows: the lines for every row not verified now, a
/// verified row rechecked against its targets as they are.
pub fn take_unverified(session: &str) -> Vec<String> {
    take_credits(session);
    let taken = rows()
        .lock()
        .ok()
        .and_then(|mut map| map.remove(session))
        .unwrap_or_default();
    taken
        .into_iter()
        .filter_map(|mut row| {
            row.recheck();
            row.banner_line()
        })
        .collect()
}

#[cfg(test)]
#[path = "order_check_tests.rs"]
mod tests;
