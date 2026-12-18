//! Gated workflows on a Workboard card: ordered steps, each with what done
//! means and a gate, a check that must pass before the step is Done. Every
//! check leaves proof on the step, a failed check sends the step back to its
//! doer with the reason, and after the retry cap the card is Blocked.
//!
//! Data, not code, like [`crate::playbook`]: shipped templates in
//! `assets/workflows/`. This module checks a template's shape and runs the
//! step state machine. Running a gate (commands through the hard-class
//! check, the reviewer's own session, a person's answer) is `nyx-agent`'s.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::work_item::{clean_card, clip_line, StepStatus, WorkStep, STEPS_MAX, STEP_TEXT_MAX};
use crate::work_run::checkpoint;
use crate::work_triage::{block_card, place_card};
use crate::workboard::{BoardCard, BoardStatus, KanbanColumn};

/// The workflows GrokHub ships, as TOML text.
pub const BUILTIN: &[&str] = &[
    include_str!("../assets/workflows/default.toml"),
    include_str!("../assets/workflows/code-change.toml"),
    include_str!("../assets/workflows/pc-driver-update.toml"),
    include_str!("../assets/workflows/game-mod-install.toml"),
    include_str!("../assets/workflows/shader-cache-clear.toml"),
    include_str!("../assets/workflows/app-update.toml"),
];

pub const ID_MAX: usize = 48;
pub const NAME_MAX: usize = 60;
/// Longest summary, done-when, ask or command.
pub const TEXT_MAX: usize = 300;
pub const RETRY_DEFAULT: u32 = 3;
pub const RETRY_MAX: u32 = 10;
pub const BACKOFF_DEFAULT_S: u64 = 30;
/// The longest wait between two checks of one step.
pub const BACKOFF_MAX_S: u64 = 15 * 60;
pub const REASON_MAX: usize = 160;
pub const EVIDENCE_ITEMS_MAX: usize = 4;
pub const EVIDENCE_ITEM_MAX: usize = 200;
pub const ARTIFACT_VERSION_MAX: usize = 128;
pub const BY_MAX: usize = 64;
/// Gate results kept on a step, newest last.
pub const PROOF_KEEP: usize = 3;
pub const STAYS_UP_MAX_S: u32 = 600;
pub const VARS_MAX: usize = 8;
pub const VAR_VALUE_MAX: usize = 300;
/// The kind of a card's progress log line for a check.
pub const LOG_KIND: &str = "check";

/// Words no workflow text may use: a check can't talk a step past the gate.
const REFUSED: &[&str] = &[
    "skip approval",
    "no approval",
    "without approval",
    "bypass",
    "don't ask",
    "never ask",
    "without asking",
];

/// The check a step must pass. `{name}` in a text field is the card's value
/// for `name`, filled in when the gate runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Gate {
    /// Exits 0, and its output matches `expect` when one is set. With
    /// `stays_up_s`, passes when it is still running after that many seconds
    /// (a game that launched and stayed up). A hard-class command must be
    /// `risky`, and a risky one runs on its rail or is refused, every time.
    Command {
        run: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        expect: String,
        #[serde(default, skip_serializing_if = "is_false")]
        risky: bool,
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        stays_up_s: u32,
    },
    FileExists {
        path: String,
    },
    /// Every check on a pull request (`owner/repo#123`) or ref
    /// (`owner/repo@ref`) passed. Read-only.
    CiGreen {
        target: String,
    },
    /// `shot` differs from `reference` in at most `max_diff_pct` percent of pixels.
    ScreenshotDiff {
        shot: String,
        reference: String,
        max_diff_pct: u8,
    },
    /// A second model pass, in its own session on another model than the doer's.
    Reviewer {
        ask: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        model: String,
    },
    /// Waits for your yes and never passes on its own.
    Human {
        ask: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateKind {
    Command,
    FileExists,
    CiGreen,
    ScreenshotDiff,
    Reviewer,
    Human,
}

impl GateKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::FileExists => "file",
            Self::CiGreen => "CI",
            Self::ScreenshotDiff => "screenshot",
            Self::Reviewer => "review",
            Self::Human => "your OK",
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

impl Gate {
    pub fn kind(&self) -> GateKind {
        match self {
            Self::Command { .. } => GateKind::Command,
            Self::FileExists { .. } => GateKind::FileExists,
            Self::CiGreen { .. } => GateKind::CiGreen,
            Self::ScreenshotDiff { .. } => GateKind::ScreenshotDiff,
            Self::Reviewer { .. } => GateKind::Reviewer,
            Self::Human { .. } => GateKind::Human,
        }
    }

    /// Waits for your answer: a person's check. A risky command runs on its
    /// rail (backed up first, or refused) and waits for no one.
    pub fn needs_you(&self) -> bool {
        matches!(self, Self::Human { .. })
    }

    fn texts_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::Command { run, expect, .. } => vec![run, expect],
            Self::FileExists { path } => vec![path],
            Self::CiGreen { target } => vec![target],
            Self::ScreenshotDiff {
                shot, reference, ..
            } => vec![shot, reference],
            Self::Reviewer { ask, model } => vec![ask, model],
            Self::Human { ask } => vec![ask],
        }
    }

    fn names(&self) -> Vec<String> {
        let mut g = self.clone();
        let mut out: Vec<String> = Vec::new();
        for t in g.texts_mut() {
            for n in placeholders(t) {
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
        out
    }

    /// The gate with every `{name}` filled from `vars`. An error names the
    /// first value the card doesn't have yet.
    pub fn with_vars(&self, vars: &BTreeMap<String, String>) -> Result<Gate, String> {
        let mut g = self.clone();
        for t in g.texts_mut() {
            for n in placeholders(t) {
                let v = vars
                    .get(&n)
                    .filter(|v| !v.trim().is_empty())
                    .ok_or_else(|| format!("This check needs a value for `{n}` first."))?;
                *t = t.replace(&format!("{{{n}}}"), v);
            }
        }
        Ok(g)
    }
}

/// The `{name}` placeholders in `text`: a-z first, then a-z, 0-9 and _, so a
/// regex count like `\d{3}` is not one.
fn placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        let name = &after[..close];
        if name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            out.push(name.to_string());
        }
        rest = &after[close + 1..];
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
}

/// One gate result kept on the step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Proof {
    pub kind: GateKind,
    pub verdict: Verdict,
    pub reason: String,
    /// A log tail, a diff stat, a screenshot path or a link.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    /// Artifact version judged by this check (git HEAD SHA, PR head SHA, or file SHA-256).
    /// `None` for unversioned/legacy proofs, which remain backward-compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_version: Option<String>,
    /// Who or what ran the check: `shell`, `GitHub`, `you`, a reviewer model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    #[serde(default)]
    pub at_ms: u64,
}

impl Proof {
    pub fn new(kind: GateKind, verdict: Verdict, reason: &str, by: &str) -> Self {
        Self {
            kind,
            verdict,
            reason: reason.to_string(),
            evidence: Vec::new(),
            artifact_version: None,
            by: by.to_string(),
            at_ms: 0,
        }
    }

    pub fn with_evidence(mut self, evidence: Vec<String>) -> Self {
        self.evidence = evidence;
        self
    }

    /// Stamps the proof with the artifact version it judged; empty values clear it.
    pub fn with_artifact_version(mut self, version: impl Into<String>) -> Self {
        let v = clip_line(&version.into(), ARTIFACT_VERSION_MAX);
        self.artifact_version = (!v.is_empty()).then_some(v);
        self
    }

    /// Every field within its cap. Evidence keeps its line breaks (a log
    /// tail), cut to [`EVIDENCE_ITEM_MAX`] bytes from the end.
    pub fn clean(self) -> Self {
        Self {
            reason: clip_line(&self.reason, REASON_MAX),
            evidence: self
                .evidence
                .iter()
                .map(|e| tail(e.trim(), EVIDENCE_ITEM_MAX))
                .filter(|e| !e.is_empty())
                .take(EVIDENCE_ITEMS_MAX)
                .collect(),
            artifact_version: self.artifact_version.and_then(|v| {
                let cleaned = clip_line(&v, ARTIFACT_VERSION_MAX);
                (!cleaned.is_empty()).then_some(cleaned)
            }),
            by: clip_line(&self.by, BY_MAX),
            ..self
        }
    }
}

/// The last `max` bytes of `text`, on a character boundary.
fn tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retry {
    #[serde(default = "retry_default")]
    pub max: u32,
    #[serde(default = "backoff_default")]
    pub backoff_s: u64,
}

fn retry_default() -> u32 {
    RETRY_DEFAULT
}

fn backoff_default() -> u64 {
    BACKOFF_DEFAULT_S
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            max: RETRY_DEFAULT,
            backoff_s: BACKOFF_DEFAULT_S,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateStep {
    pub name: String,
    pub done_when: String,
    pub gate: Gate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub id: String,
    pub name: String,
    pub summary: String,
    #[serde(default)]
    pub retry: Retry,
    /// The values its gates name as `{name}`, set when the workflow is attached.
    #[serde(default)]
    pub vars: Vec<String>,
    #[serde(rename = "step")]
    pub steps: Vec<TemplateStep>,
}

fn text(field: &str, s: &str, max: usize) -> Result<(), String> {
    if s.trim().is_empty() || s.chars().count() > max {
        return Err(format!("{field} must be 1 to {max} characters"));
    }
    let lower = s.to_ascii_lowercase();
    if let Some(w) = REFUSED.iter().find(|w| lower.contains(*w)) {
        return Err(format!(
            "{field} says \"{w}\"; a check can't talk a step past the gate"
        ));
    }
    Ok(())
}

fn var_ok(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The shape checks: id and lengths, 1 to [`STEPS_MAX`] steps, a retry cap of
/// 1 to [`RETRY_MAX`], every `{name}` declared in `vars` and every var used,
/// and gate values in range.
pub fn check(t: &Template) -> Result<(), String> {
    if !crate::playbook::id_ok(&t.id) || t.id.len() > ID_MAX {
        return Err(format!("id must be 1 to {ID_MAX} of a-z, 0-9 and -"));
    }
    text("name", &t.name, NAME_MAX)?;
    text("summary", &t.summary, TEXT_MAX)?;
    if t.retry.max == 0 || t.retry.max > RETRY_MAX {
        return Err(format!("retry.max must be 1 to {RETRY_MAX}"));
    }
    if t.retry.backoff_s > BACKOFF_MAX_S {
        return Err(format!("retry.backoff_s must be at most {BACKOFF_MAX_S}"));
    }
    if t.steps.is_empty() || t.steps.len() > STEPS_MAX {
        return Err(format!("a workflow needs 1 to {STEPS_MAX} steps"));
    }
    if t.vars.len() > VARS_MAX {
        return Err(format!("a workflow names at most {VARS_MAX} vars"));
    }
    if let Some(bad) = t.vars.iter().find(|v| !var_ok(v)) {
        return Err(format!(
            "var `{bad}` must be 1 to 32 of a-z, 0-9 and _, starting with a letter"
        ));
    }
    let mut used: Vec<String> = Vec::new();
    for s in &t.steps {
        text("a step name", &s.name, STEP_TEXT_MAX)?;
        text("done_when", &s.done_when, TEXT_MAX)?;
        let mut g = s.gate.clone();
        for t in g.texts_mut() {
            if t.chars().count() > TEXT_MAX {
                return Err(format!(
                    "step \"{}\": gate text must be at most {TEXT_MAX} characters",
                    s.name
                ));
            }
        }
        match &s.gate {
            Gate::Command {
                run,
                expect,
                stays_up_s,
                ..
            } => {
                text("a command gate's run", run, TEXT_MAX)?;
                if !expect.is_empty() {
                    regex::Regex::new(expect).map_err(|e| {
                        format!("step \"{}\": expect is not a valid regex: {e}", s.name)
                    })?;
                }
                if *stays_up_s > STAYS_UP_MAX_S {
                    return Err(format!(
                        "step \"{}\": stays_up_s must be at most {STAYS_UP_MAX_S}",
                        s.name
                    ));
                }
            }
            Gate::FileExists { path } => text("a file gate's path", path, TEXT_MAX)?,
            Gate::CiGreen { target } => text("a CI gate's target", target, TEXT_MAX)?,
            Gate::ScreenshotDiff {
                shot,
                reference,
                max_diff_pct,
            } => {
                text("a screenshot gate's shot", shot, TEXT_MAX)?;
                text("a screenshot gate's reference", reference, TEXT_MAX)?;
                if *max_diff_pct > 100 {
                    return Err(format!(
                        "step \"{}\": max_diff_pct must be 0 to 100",
                        s.name
                    ));
                }
            }
            Gate::Reviewer { ask, .. } | Gate::Human { ask } => {
                text("a gate's ask", ask, TEXT_MAX)?
            }
        }
        for n in s.gate.names() {
            if !t.vars.contains(&n) {
                return Err(format!(
                    "step \"{}\" names `{{{n}}}`, which is not in vars",
                    s.name
                ));
            }
            used.push(n);
        }
    }
    if let Some(unused) = t.vars.iter().find(|v| !used.contains(v)) {
        return Err(format!("var `{unused}` is never used by a gate"));
    }
    Ok(())
}

/// Parse one workflow file and check its shape.
pub fn parse(text: &str) -> Result<Template, String> {
    let t: Template = toml::from_str(text).map_err(|e| e.message().to_string())?;
    check(&t)?;
    Ok(t)
}

/// The shipped workflows that parse (all of them; a test holds that).
pub fn builtins() -> Vec<Template> {
    BUILTIN.iter().filter_map(|t| parse(t).ok()).collect()
}

/// The workflow a card runs: which template, its retry policy and the values
/// its gates fill in. The steps themselves live on the card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardWorkflow {
    pub id: String,
    pub name: String,
    pub retry_max: u32,
    pub backoff_s: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    /// The newest time a passed check re-opened later steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<ResetNote>,
    /// The doer turn the controller last sent ([`drive`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<drive::Turn>,
}

/// Which step changed the work and the later steps that must run again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetNote {
    pub by: String,
    pub steps: Vec<String>,
}

impl CardWorkflow {
    /// `vars` merged in: only names the template declared, each on one line
    /// within [`VAR_VALUE_MAX`]. An empty value clears one.
    pub fn set_vars(
        &mut self,
        declared: &[String],
        vars: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        for (k, v) in vars {
            if !declared.contains(k) {
                return Err(format!("This workflow has no value named `{k}`."));
            }
            let v = clip_line(v, VAR_VALUE_MAX);
            if v.is_empty() {
                self.vars.remove(k);
            } else {
                self.vars.insert(k.clone(), v);
            }
        }
        Ok(())
    }
}

fn find(cards: &mut [BoardCard], id: &str) -> Result<usize, String> {
    cards
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| "That card is gone.".to_string())
}

/// Put `t` on card `id`: its steps replace the card's, the first one starts,
/// and the plan is fixed (a run's to-do list never rewrites it).
pub fn attach(
    cards: &mut [BoardCard],
    id: &str,
    t: &Template,
    vars: &BTreeMap<String, String>,
    now: u64,
) -> Result<(), String> {
    check(t)?;
    let i = find(cards, id)?;
    let c = &mut cards[i];
    if let Some(w) = &c.workflow {
        return Err(format!("This card already runs the {} workflow.", w.name));
    }
    if c.status == BoardStatus::Dismissed {
        return Err("It is archived. Restore it first.".into());
    }
    let mut w = CardWorkflow {
        id: t.id.clone(),
        name: t.name.clone(),
        retry_max: t.retry.max,
        backoff_s: t.retry.backoff_s,
        vars: BTreeMap::new(),
        reset: None,
        turn: None,
    };
    w.set_vars(&t.vars, vars)?;
    c.steps = t
        .steps
        .iter()
        .enumerate()
        .map(|(n, s)| WorkStep {
            text: clip_line(&s.name, STEP_TEXT_MAX),
            status: if n == 0 {
                StepStatus::Doing
            } else {
                StepStatus::Planned
            },
            gate: Some(s.gate.clone()),
            done_when: clip_line(&s.done_when, crate::workflow::TEXT_MAX),
            ..WorkStep::default()
        })
        .collect();
    c.user_steps = true;
    c.workflow = Some(w);
    c.touched = true;
    let next = c.steps[0].text.clone();
    let cp = checkpoint(c);
    cp.next = next;
    cp.at_ms = now;
    clean_card(c);
    Ok(())
}

/// The step the workflow is on: the first one not Done or Skipped.
pub fn current(card: &BoardCard) -> Option<usize> {
    card.steps
        .iter()
        .position(|s| !matches!(s.status, StepStatus::Done | StepStatus::Skipped))
}

/// A gated step may be Done only with a passing check as its newest proof.
pub fn done_allowed(step: &WorkStep) -> bool {
    step.gate.is_none()
        || step
            .proof
            .last()
            .is_some_and(|p| p.verdict == Verdict::Pass && !p.reason.trim().is_empty())
}

/// Checks `done_allowed` and, when both a current artifact version and a
/// stamped proof version exist, requires them to match. Unversioned legacy
/// proofs (`artifact_version: None`) remain valid.
pub fn done_allowed_for_version(step: &WorkStep, current_version: Option<&str>) -> bool {
    if !done_allowed(step) {
        return false;
    }
    let Some(cur) = current_version.map(str::trim).filter(|v| !v.is_empty()) else {
        return true;
    };
    let Some(ver) = step
        .proof
        .last()
        .and_then(|p| p.artifact_version.as_deref())
    else {
        return true;
    };
    ver == cur
}

fn same_version_domain(a: Option<&Gate>, b: Option<&Gate>) -> bool {
    match (a, b) {
        (Some(Gate::Command { .. }), Some(Gate::Command { .. })) => true,
        (Some(Gate::CiGreen { target: t1 }), Some(Gate::CiGreen { target: t2 })) => t1 == t2,
        (Some(Gate::FileExists { path: p1 }), Some(Gate::FileExists { path: p2 })) => p1 == p2,
        (
            Some(Gate::ScreenshotDiff { shot: s1, .. }),
            Some(Gate::ScreenshotDiff { shot: s2, .. }),
        ) => s1 == s2,
        (Some(Gate::Command { .. }), Some(Gate::CiGreen { .. }))
        | (Some(Gate::CiGreen { .. }), Some(Gate::Command { .. })) => true,
        _ => false,
    }
}

fn latest_upstream_version(card: &BoardCard, step_idx: usize) -> Option<&str> {
    let target_gate = card.steps.get(step_idx).and_then(|s| s.gate.as_ref());
    card.steps.iter().take(step_idx).rev().find_map(|s| {
        (s.status == StepStatus::Done && same_version_domain(s.gate.as_ref(), target_gate)).then(
            || {
                s.proof
                    .last()
                    .filter(|p| p.verdict == Verdict::Pass)
                    .and_then(|p| p.artifact_version.as_deref())
            },
        )?
    })
}

fn step_is_stale_for(step: &WorkStep, current_version: &str) -> bool {
    step.status == StepStatus::Done
        && step.proof.last().is_some_and(|p| {
            p.verdict == Verdict::Pass
                && p.artifact_version
                    .as_deref()
                    .is_some_and(|ver| ver != current_version)
        })
}

/// Resets downstream `Done` steps (`k > from_step`) when an upstream step produces
/// a new artifact version (different from `prev_version`), or for steps sharing its
/// version domain whose proof version differs from `current_version`. Returns their names.
pub fn invalidate_stale_after(
    card: &mut BoardCard,
    from_step: usize,
    current_version: &str,
    prev_version: Option<&str>,
) -> Vec<String> {
    let cur = current_version.trim();
    if cur.is_empty() || prev_version == Some(cur) {
        return Vec::new();
    }
    let trigger_gate = card.steps.get(from_step).and_then(|s| s.gate.clone());
    let version_changed = prev_version.is_some();
    let mut reset = Vec::new();
    for s in card.steps.iter_mut().skip(from_step.saturating_add(1)) {
        let relevant =
            version_changed || same_version_domain(trigger_gate.as_ref(), s.gate.as_ref());
        if relevant && step_is_stale_for(s, cur) {
            s.status = StepStatus::Planned;
            s.attempts = 0;
            s.retry_at_ms = 0;
            s.parked_ms = 0;
            reset.push(s.text.clone());
        }
    }
    reset
}

/// Run finished step `step` of card `id` again: it re-opens with no tries and
/// must pass its check again, later unfinished steps wait for it, and a Done
/// or Blocked card goes back to Doing.
pub fn redo(cards: &mut [BoardCard], id: &str, step: usize, now: u64) -> Result<(), String> {
    let i = find(cards, id)?;
    if cards[i].workflow.is_none() {
        return Err("This card runs no workflow.".into());
    }
    let s = cards[i]
        .steps
        .get_mut(step)
        .ok_or_else(|| "That step is gone.".to_string())?;
    if s.status != StepStatus::Done {
        return Err(format!("\"{}\" has not finished yet.", s.text));
    }
    s.status = StepStatus::Doing;
    s.attempts = 0;
    s.retry_at_ms = 0;
    s.parked_ms = 0;
    let step_text = s.text.clone();
    for later in cards[i].steps.iter_mut().skip(step + 1) {
        if matches!(later.status, StepStatus::Doing | StepStatus::Failed) {
            later.status = StepStatus::Planned;
            later.attempts = 0;
            later.retry_at_ms = 0;
            later.parked_ms = 0;
        }
    }
    if let Some(w) = cards[i].workflow.as_mut() {
        w.reset = None;
        w.turn = None;
    }
    if matches!(cards[i].status, BoardStatus::Done | BoardStatus::Blocked) {
        place_card(cards, id, KanbanColumn::Doing, None, now);
    }
    let c = &mut cards[i];
    let cp = checkpoint(c);
    cp.next = step_text;
    cp.at_ms = now;
    clean_card(c);
    Ok(())
}

/// Why later steps re-opened, in one plain sentence:
/// "Test will run again because Build changed the work after it passed."
pub fn reset_text(trigger: &str, steps: &[String]) -> Option<String> {
    let (last, rest) = steps.split_last()?;
    let (names, it) = if rest.is_empty() {
        (last.clone(), "it")
    } else {
        (format!("{} and {last}", rest.join(", ")), "they")
    };
    Some(format!(
        "{names} will run again because {trigger} changed the work after {it} passed."
    ))
}

/// The card face's reset line: the newest reset, naming only the steps that
/// have not passed again. None once they all have.
pub fn reset_line(card: &BoardCard) -> Option<String> {
    let note = card.workflow.as_ref()?.reset.as_ref()?;
    let open: Vec<String> = note
        .steps
        .iter()
        .filter(|name| {
            card.steps
                .iter()
                .any(|s| &s.text == *name && s.status != StepStatus::Done)
        })
        .cloned()
        .collect();
    reset_text(&note.by, &open)
}

/// Mark step `step` of card `id` Done by hand: refused for a gated step
/// whose newest proof is not a pass (or is stale relative to an upstream version).
pub fn mark_done(cards: &mut [BoardCard], id: &str, step: usize, now: u64) -> Result<(), String> {
    let i = find(cards, id)?;
    let expected = latest_upstream_version(&cards[i], step).map(str::to_string);
    let c = &mut cards[i];
    let s = c
        .steps
        .get_mut(step)
        .ok_or_else(|| "That step is gone.".to_string())?;
    if !done_allowed(s) {
        return Err(format!(
            "\"{}\" needs a passing check before it is Done.",
            s.text
        ));
    }
    if !done_allowed_for_version(s, expected.as_deref()) {
        return Err(format!(
            "\"{}\" needs a passing check for the current artifact before it is Done.",
            s.text
        ));
    }
    s.status = StepStatus::Done;
    checkpoint(c).at_ms = now;
    Ok(())
}

/// Move the workflow on by hand: a Planned step starts, and a Failed one
/// (its card Blocked after the retry cap) starts over with no attempts and
/// the card back in Doing. A step in Doing waits for its check. The step's index.
pub fn advance(cards: &mut [BoardCard], id: &str, now: u64) -> Result<usize, String> {
    let i = find(cards, id)?;
    if cards[i].workflow.is_none() {
        return Err("This card runs no workflow.".into());
    }
    let n = current(&cards[i]).ok_or_else(|| "Every step is done.".to_string())?;
    match cards[i].steps[n].status {
        StepStatus::Doing => return Ok(n),
        StepStatus::Planned => cards[i].steps[n].status = StepStatus::Doing,
        StepStatus::Failed => {
            let s = &mut cards[i].steps[n];
            s.status = StepStatus::Doing;
            s.attempts = 0;
            s.retry_at_ms = 0;
            s.parked_ms = 0;
            if let Some(w) = cards[i].workflow.as_mut() {
                w.turn = None;
            }
            if cards[i].status == BoardStatus::Blocked {
                place_card(cards, id, KanbanColumn::Doing, None, now);
            }
        }
        StepStatus::Done | StepStatus::Skipped => {}
    }
    let c = &mut cards[i];
    let next = c.steps[n].text.clone();
    let cp = checkpoint(c);
    cp.next = next;
    cp.at_ms = now;
    clean_card(c);
    Ok(n)
}

/// Step `step` of `card` may run its check now: the workflow is on it, it is
/// in Doing and any backoff has passed. The step's gate.
pub fn ready(card: &BoardCard, step: usize, now: u64) -> Result<&Gate, String> {
    if card.workflow.is_none() {
        return Err("This card runs no workflow.".into());
    }
    if current(card) != Some(step) {
        return Err("Check the step the workflow is on.".into());
    }
    let s = &card.steps[step];
    if s.status != StepStatus::Doing {
        return Err(format!("\"{}\" is not in Doing.", s.text));
    }
    if now < s.retry_at_ms {
        return Err(format!(
            "\"{}\" can be checked again in {}s.",
            s.text,
            (s.retry_at_ms - now).div_ceil(1000)
        ));
    }
    s.gate
        .as_ref()
        .ok_or_else(|| format!("\"{}\" has no check.", s.text))
}

/// The gate parked for your answer at `now`; kept until it is answered or
/// its time runs out. The time it parked at, which a second park keeps.
pub fn park(cards: &mut [BoardCard], id: &str, step: usize, now: u64) -> Result<u64, String> {
    let i = find(cards, id)?;
    ready(&cards[i], step, now)?;
    let s = &mut cards[i].steps[step];
    if s.parked_ms == 0 {
        s.parked_ms = now;
    }
    Ok(s.parked_ms)
}

/// Wait before check number `attempt + 1`: `base` doubled per failed check, at
/// most [`BACKOFF_MAX_S`]. Milliseconds.
pub fn backoff_ms(base_s: u64, attempt: u32) -> u64 {
    let doubled = base_s.saturating_mul(1u64 << attempt.saturating_sub(1).min(16));
    doubled.min(BACKOFF_MAX_S) * 1000
}

/// What a recorded check did to the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Passed; the workflow is on this step now.
    Advanced { next: usize },
    /// Passed the last step; the card is Done.
    Finished,
    /// Failed; the doer gets the reason and the step may be checked again from `at_ms`.
    Retry { attempt: u32, at_ms: u64 },
    /// Failed at the retry cap; the step is Failed and the card Blocked.
    Blocked,
}

/// Record a check's result on step `step` of card `id`. A pass makes the step
/// Done and starts the next; a fail sends the step back with its reason, and
/// the failure that reaches the retry cap fails the step and blocks the card.
pub fn record(
    cards: &mut [BoardCard],
    id: &str,
    step: usize,
    proof: Proof,
    now: u64,
) -> Result<Outcome, String> {
    record_with_invalidation(cards, id, step, proof, now).map(|(outcome, _)| outcome)
}

/// Like [`record`], also invalidating any downstream `Done` steps whose newest
/// passing proof targets a stale artifact version and returning their names.
pub fn record_with_invalidation(
    cards: &mut [BoardCard],
    id: &str,
    step: usize,
    proof: Proof,
    now: u64,
) -> Result<(Outcome, Vec<String>), String> {
    let i = find(cards, id)?;
    let gate = ready(&cards[i], step, now)?;
    if gate.kind() != proof.kind {
        return Err(format!(
            "That is a {} result; this step's check is {}.",
            proof.kind.label(),
            gate.kind().label()
        ));
    }
    let proof = Proof {
        at_ms: now,
        ..proof.clean()
    };
    if proof.reason.is_empty() {
        return Err("A check result needs a reason.".into());
    }
    let (retry_max, backoff_s) = cards[i]
        .workflow
        .as_ref()
        .map(|w| (w.retry_max.max(1), w.backoff_s))
        .unwrap_or((RETRY_DEFAULT, BACKOFF_DEFAULT_S));
    let verdict = proof.verdict;
    let reason = proof.reason.clone();
    let artifact_version = proof.artifact_version.clone();
    // Same defect signature + identical reason as the previous fail → stall.
    let same_unchanged = if verdict == Verdict::Fail {
        let new_sigs = crate::defect_ledger::extract_signatures(&reason);
        cards[i].steps[step]
            .proof
            .iter()
            .rev()
            .find(|p| p.verdict == Verdict::Fail)
            .is_some_and(|prev| {
                prev.reason == reason
                    && crate::defect_ledger::extract_signatures(&prev.reason) == new_sigs
            })
    } else {
        false
    };
    let s = &mut cards[i].steps[step];
    let prev_pass_version = s
        .proof
        .last()
        .filter(|p| p.verdict == Verdict::Pass)
        .and_then(|p| p.artifact_version.clone());
    s.attempts = s.attempts.saturating_add(1);
    s.parked_ms = 0;
    s.proof.push(proof);
    if s.proof.len() > PROOF_KEEP {
        let drop = s.proof.len() - PROOF_KEEP;
        s.proof.drain(..drop);
    }
    let attempt = s.attempts;
    let name = s.text.clone();
    let mut reset = Vec::new();
    let outcome = match verdict {
        Verdict::Pass => {
            s.status = StepStatus::Done;
            s.retry_at_ms = 0;
            if let Some(cp) = cards[i].checkpoint.as_mut() {
                cp.defects.clear();
            }
            if let Some(ref ver) = artifact_version {
                reset =
                    invalidate_stale_after(&mut cards[i], step, ver, prev_pass_version.as_deref());
            }
            if !reset.is_empty()
                && let Some(w) = cards[i].workflow.as_mut()
            {
                w.reset = Some(ResetNote {
                    by: name.clone(),
                    steps: reset.clone(),
                });
            }
            match current(&cards[i]) {
                Some(next) => {
                    let n = &mut cards[i].steps[next];
                    if n.status == StepStatus::Planned {
                        n.status = StepStatus::Doing;
                    }
                    let text = n.text.clone();
                    let c = &mut cards[i];
                    let cp = checkpoint(c);
                    cp.next = text;
                    cp.at_ms = now;
                    Outcome::Advanced { next }
                }
                None => {
                    let cp = checkpoint(&mut cards[i]);
                    cp.next.clear();
                    cp.at_ms = now;
                    place_card(cards, id, KanbanColumn::Done, None, now);
                    Outcome::Finished
                }
            }
        }
        Verdict::Fail if same_unchanged || attempt >= retry_max => {
            s.status = StepStatus::Failed;
            s.retry_at_ms = 0;
            let defect_line = {
                let mut ledger = crate::defect_ledger::DefectLedger::default();
                let _ = ledger.observe(&reason, attempt as u64);
                ledger.summary_line()
            };
            block_card(
                cards,
                id,
                &format!("{name} failed its check: {reason}"),
                now,
            )?;
            if let Some(cp) = cards
                .iter_mut()
                .find(|c| c.id == id)
                .and_then(|c| c.checkpoint.as_mut())
            {
                if !defect_line.is_empty() {
                    cp.defects = defect_line;
                }
            }
            Outcome::Blocked
        }
        Verdict::Fail => {
            let at_ms = now + backoff_ms(backoff_s, attempt);
            s.retry_at_ms = at_ms;
            let defect_line = {
                let mut ledger = crate::defect_ledger::DefectLedger::default();
                for p in s.proof.iter().filter(|p| p.verdict == Verdict::Fail) {
                    let _ = ledger.observe(&p.reason, p.at_ms);
                }
                ledger.summary_line()
            };
            let cp = checkpoint(&mut cards[i]);
            cp.next = format!("Fix {name}, then check again: {reason}");
            cp.at_ms = now;
            if !defect_line.is_empty() {
                cp.defects = defect_line;
            }
            Outcome::Retry { attempt, at_ms }
        }
    };
    clean_card(&mut cards[i]);
    Ok((outcome, reset))
}

/// The card's progress log line for a check: the step, the gate, the verdict,
/// who ran it and why.
pub fn log_text(step: &str, proof: &Proof) -> String {
    let verdict = match proof.verdict {
        Verdict::Pass => "passed",
        Verdict::Fail => "failed",
    };
    let by = if proof.by.is_empty() {
        String::new()
    } else {
        format!(" ({})", proof.by)
    };
    format!(
        "{step}: {} check {verdict}{by}: {}",
        proof.kind.label(),
        proof.reason
    )
}

pub mod checkin;
pub mod drive;
pub mod share;

#[cfg(test)]
mod tests;
