//! Per-run metrics (card 32, step 1 of the bounded self-improvement loop).
//! One record per finished run in `{config}/metrics/runs.jsonl`: whether it
//! worked and was verified, how many steps and how long, the tokens and a
//! cost estimate, user corrections and undos, recoveries and replans, the
//! model and the task class. Built from the run's [`TaskOutcome`] plus counts
//! from its spans.
//!
//! Local only: nothing here touches the network. A late fact (a correction,
//! an undo) is a new line for the same `run`; the newest line wins when the
//! file is read. Lines whose run finished before the retention window
//! (Settings → Memory retention) are dropped on the next write.

use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::outcome::{OutcomeResult, OutcomeTokens, TaskOutcome, REASON_VERIFY_OK};
use crate::redact::redact_secrets;

pub const METRICS_DIR: &str = "metrics";
pub const RUNS_FILE: &str = "runs.jsonl";
/// The file is cut to its newer half past this size.
pub const RUNS_MAX_BYTES: usize = 2 * 1024 * 1024;
/// xAI cost ticks per US dollar (a tick is 1e-10 USD).
pub const TICKS_PER_USD: f64 = 1e10;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunMetrics {
    /// The run: `chat:turn`, same as the outcome's `task`.
    pub run: String,
    /// Task class: the outcome signature (`skill:<name>` or `topic:<words>`).
    pub class: String,
    pub result: OutcomeResult,
    pub verified: bool,
    /// Tool steps that ran (desktop inputs and other allowed steps).
    pub steps: u32,
    /// First span to last span of the run.
    pub wall_ms: u64,
    pub tokens: OutcomeTokens,
    /// `tokens.cost_ticks` in US dollars.
    pub cost_usd: f64,
    #[serde(default)]
    pub corrections: u32,
    #[serde(default)]
    pub undos: u32,
    /// Recovery ladder steps (retry, backtrack, replan, pause).
    #[serde(default)]
    pub recoveries: u32,
    /// The replans among `recoveries`.
    #[serde(default)]
    pub replans: u32,
    /// The model of the run's last routed call. Empty when it made none.
    #[serde(default)]
    pub model: String,
    /// The self-change version on trial for this run's class (card 32 PR B),
    /// and which side of the trial the run was on. Empty and `None` otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arm: Option<Arm>,
    /// Brain 6: the run's Brief and what it picked. Empty on older lines.
    #[serde(default, skip_serializing_if = "RunBrain::is_empty")]
    pub brain: RunBrain,
    /// Why the run stopped short (`stalled`, `repeat_cut`, ...). Empty when
    /// it finished, and on older lines.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub end: String,
    pub finished_at: u64,
    /// When this line was written. A later line for the same run wins.
    pub at: u64,
}

/// The run's Brief (intent, care, domain), the policy row it matched
/// ("repair × critical") and the playbook it picked, by id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunBrain {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub intent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub care: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub policy: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub playbook: String,
}

impl RunBrain {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// True when a trial on `class` (`policy:<row>` or `playbook:<id>`)
    /// covers this run.
    pub fn in_class(&self, class: &str) -> bool {
        match class.split_once(':') {
            Some(("policy", row)) => !row.is_empty() && self.policy == row,
            Some(("playbook", id)) => !id.is_empty() && self.playbook == id,
            _ => false,
        }
    }
}

/// The side of a canary trial a run was on: the new version, or its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arm {
    Canary,
    Control,
}

impl RunMetrics {
    /// The outcome's share of the record; span counts come from the caller.
    pub fn from_outcome(o: &TaskOutcome) -> Self {
        Self {
            run: o.task.clone(),
            class: o.signature.clone(),
            result: o.result,
            verified: o.reasons.iter().any(|r| r == REASON_VERIFY_OK),
            tokens: o.tokens,
            cost_usd: o.tokens.cost_ticks as f64 / TICKS_PER_USD,
            finished_at: o.finished_at,
            at: o.at,
            ..Self::default()
        }
    }

    pub fn with_model(mut self, model: &str) -> Self {
        self.model = redact_secrets(model);
        self
    }

    /// The user said the run was wrong.
    pub fn corrected(&self, at: u64) -> Self {
        let mut next = self.clone();
        next.corrections += 1;
        next.result = OutcomeResult::Failure;
        next.at = at;
        next
    }

    /// The change the run made was undone.
    pub fn undone(&self, at: u64) -> Self {
        let mut next = self.clone();
        next.undos += 1;
        next.result = OutcomeResult::Failure;
        next.at = at;
        next
    }
}

pub fn runs_path(config_dir: &Path) -> PathBuf {
    config_dir.join(METRICS_DIR).join(RUNS_FILE)
}

/// Runs that finished before this are past retention. `days == 0` keeps all.
pub fn retention_cutoff(now: u64, days: u32) -> u64 {
    if days == 0 {
        0
    } else {
        now.saturating_sub(u64::from(days) * DAY_MS)
    }
}

/// Append one line. Then, when the oldest line is past `retention_days`,
/// drop every line that is; and cut the file to its newer half when it
/// outgrew [`RUNS_MAX_BYTES`].
pub fn append_run(config_dir: &Path, m: &RunMetrics, retention_days: u32) -> Result<(), String> {
    crate::learn::hub::note_all(crate::learn::sources::run(m));
    crate::learn::hub::note_all(crate::learn::sources::run_habit(
        m,
        crate::learn::hub::local_hour(m.at),
        matches!(
            crate::learn::hub::context().gaming,
            crate::learn::now::Tri::Yes
        ),
    ));
    let line = serde_json::to_string(m).map_err(|e| e.to_string())?;
    let path = runs_path(config_dir);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    f.write_all(format!("{line}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    drop(f);
    let cutoff = retention_cutoff(m.at, retention_days);
    if oldest_finished_at(&path).is_some_and(|t| t < cutoff) {
        prune_runs(config_dir, cutoff)?;
    }
    let len = fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
    if len > RUNS_MAX_BYTES {
        let raw = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let kept = crate::trajectory::rotate_trajectory(&raw, RUNS_MAX_BYTES);
        fs::write(&path, kept).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `finished_at` of the file's first readable line.
fn oldest_finished_at(path: &Path) -> Option<u64> {
    let f = fs::File::open(path).ok()?;
    std::io::BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .find_map(|l| serde_json::from_str::<RunMetrics>(l.trim()).ok())
        .map(|m| m.finished_at)
}

/// Drop the lines of runs that finished before `cutoff`. Returns how many went.
pub fn prune_runs(config_dir: &Path, cutoff: u64) -> Result<usize, String> {
    let path = runs_path(config_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Ok(0);
    };
    let mut kept = String::new();
    let mut dropped = 0;
    for l in raw.lines() {
        match serde_json::from_str::<RunMetrics>(l.trim()) {
            Ok(m) if m.finished_at < cutoff => dropped += 1,
            Ok(_) => {
                kept.push_str(l);
                kept.push('\n');
            }
            Err(_) => dropped += 1,
        }
    }
    if dropped > 0 {
        fs::write(&path, kept).map_err(|e| e.to_string())?;
    }
    Ok(dropped)
}

/// Every line on disk, oldest first. Bad lines are skipped.
pub fn read_run_lines(config_dir: &Path) -> Vec<RunMetrics> {
    let raw = fs::read_to_string(runs_path(config_dir)).unwrap_or_default();
    raw.lines()
        .filter_map(|l| serde_json::from_str(l.trim()).ok())
        .collect()
}

/// One record per run: the newest line wins. Sorted by `finished_at`.
pub fn fold_runs(lines: Vec<RunMetrics>) -> Vec<RunMetrics> {
    let mut out: Vec<RunMetrics> = Vec::new();
    for line in lines {
        match out.iter_mut().find(|o| o.run == line.run) {
            Some(prev) if line.at >= prev.at => *prev = line,
            Some(_) => {}
            None => out.push(line),
        }
    }
    out.sort_by(|a, b| a.finished_at.cmp(&b.finished_at).then(a.run.cmp(&b.run)));
    out
}

/// One record per finished run, as of the newest line.
pub fn read_runs(config_dir: &Path) -> Vec<RunMetrics> {
    fold_runs(read_run_lines(config_dir))
}

/// The newest record of `run`, if any.
pub fn find_run(config_dir: &Path, run: &str) -> Option<RunMetrics> {
    read_runs(config_dir).into_iter().find(|m| m.run == run)
}

/// Brain 6 PR 2: one area's runs (the run's Brief domain) for the change
/// history. A run worked unless it failed, as the trial evaluator counts it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomainRow {
    pub domain: String,
    pub runs: usize,
    pub worked: usize,
    pub steps: u64,
    /// Runs that passed their verify (the playbook's re-check).
    pub verified: usize,
}

fn pct(n: usize, of: usize) -> usize {
    (n * 100 + of / 2).checked_div(of).unwrap_or(0)
}

impl DomainRow {
    /// "system · 4 runs · 75% worked · 6.5 steps · 50% checked".
    pub fn line(&self) -> String {
        let avg = if self.runs == 0 {
            0.0
        } else {
            self.steps as f64 / self.runs as f64
        };
        format!(
            "{} · {} run{} · {}% worked · {avg:.1} steps · {}% checked",
            self.domain,
            self.runs,
            if self.runs == 1 { "" } else { "s" },
            pct(self.worked, self.runs),
            pct(self.verified, self.runs)
        )
    }
}

/// Rolling 24h window in milliseconds for cost-per-accepted "Today" lines.
pub const COST_DAY_MS: u64 = DAY_MS;
/// Rolling 7-day window in milliseconds for cost-per-accepted "7d" lines.
pub const COST_WEEK_MS: u64 = 7 * DAY_MS;
const UNKNOWN_KEY: &str = "unknown";

/// Cost per accepted result over a window of finished runs.
///
/// Accepted means [`OutcomeResult::Success`], or a [`OutcomeResult::Pending`]
/// run past [`crate::outcome::UNDO_WINDOW_MS`] (no undo). Pending runs still
/// inside that window are never accepted; their count and cost sit in
/// `pending` / `pending_cost_usd` and in `pending_share`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AcceptedCost {
    pub runs: usize,
    pub accepted: usize,
    pub pending: usize,
    pub total_cost_usd: f64,
    pub pending_cost_usd: f64,
    /// `None` when there are no accepted runs (no division by zero).
    pub cost_per_accepted: Option<f64>,
    /// Failures per accepted run. `None` when there are no accepted runs.
    pub retries_per_accepted: Option<f64>,
    /// `pending / runs`, or `0.0` when there are no runs.
    pub pending_share: f64,
}

/// One group key (class or model) and its [`AcceptedCost`].
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedCostGroup {
    pub key: String,
    pub stats: AcceptedCost,
}

/// Rolling 24h ("Today") and 7-day totals, plus the same windows by class and model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AcceptedCostReport {
    pub today: AcceptedCost,
    pub week: AcceptedCost,
    pub by_class_today: Vec<AcceptedCostGroup>,
    pub by_model_today: Vec<AcceptedCostGroup>,
    pub by_class_week: Vec<AcceptedCostGroup>,
    pub by_model_week: Vec<AcceptedCostGroup>,
}

fn group_key(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        UNKNOWN_KEY.into()
    } else {
        t.into()
    }
}

/// True when the run counts as an accepted result as of `now`.
pub fn run_is_accepted(m: &RunMetrics, now: u64) -> bool {
    match m.result {
        OutcomeResult::Success => true,
        OutcomeResult::Pending
            if now.saturating_sub(m.finished_at) >= crate::outcome::UNDO_WINDOW_MS =>
        {
            true
        }
        _ => false,
    }
}

fn run_is_pending(m: &RunMetrics, now: u64) -> bool {
    m.result == OutcomeResult::Pending
        && now.saturating_sub(m.finished_at) < crate::outcome::UNDO_WINDOW_MS
}

fn in_window(m: &RunMetrics, now: u64, window_ms: u64) -> bool {
    m.finished_at <= now && now.saturating_sub(m.finished_at) <= window_ms
}

/// Fold `runs` into one [`AcceptedCost`] for `[now - window_ms, now]`.
pub fn accepted_cost(runs: &[RunMetrics], now: u64, window_ms: u64) -> AcceptedCost {
    let mut s = AcceptedCost::default();
    let mut failures = 0usize;
    for m in runs.iter().filter(|m| in_window(m, now, window_ms)) {
        s.runs += 1;
        s.total_cost_usd += m.cost_usd;
        if run_is_accepted(m, now) {
            s.accepted += 1;
        } else if run_is_pending(m, now) {
            s.pending += 1;
            s.pending_cost_usd += m.cost_usd;
        } else {
            failures += 1;
        }
    }
    s.pending_share = if s.runs == 0 {
        0.0
    } else {
        s.pending as f64 / s.runs as f64
    };
    if s.accepted > 0 {
        s.cost_per_accepted = Some(s.total_cost_usd / s.accepted as f64);
        s.retries_per_accepted = Some(failures as f64 / s.accepted as f64);
    }
    s
}

fn group_accepted(
    runs: &[RunMetrics],
    now: u64,
    window_ms: u64,
    key_of: impl Fn(&RunMetrics) -> String,
) -> Vec<AcceptedCostGroup> {
    let mut keys: Vec<String> = Vec::new();
    for m in runs.iter().filter(|m| in_window(m, now, window_ms)) {
        let k = key_of(m);
        if !keys.iter().any(|x| x == &k) {
            keys.push(k);
        }
    }
    keys.sort();
    keys.into_iter()
        .map(|key| {
            let subset: Vec<RunMetrics> =
                runs.iter().filter(|m| key_of(m) == key).cloned().collect();
            AcceptedCostGroup {
                key,
                stats: accepted_cost(&subset, now, window_ms),
            }
        })
        .collect()
}

/// Rolling 24h ("Today") and 7-day cost per accepted, overall and by class / model.
/// Empty `class` or `model` folds into `"unknown"`.
pub fn accepted_cost_report(runs: &[RunMetrics], now: u64) -> AcceptedCostReport {
    AcceptedCostReport {
        today: accepted_cost(runs, now, COST_DAY_MS),
        week: accepted_cost(runs, now, COST_WEEK_MS),
        by_class_today: group_accepted(runs, now, COST_DAY_MS, |m| group_key(&m.class)),
        by_model_today: group_accepted(runs, now, COST_DAY_MS, |m| group_key(&m.model)),
        by_class_week: group_accepted(runs, now, COST_WEEK_MS, |m| group_key(&m.class)),
        by_model_week: group_accepted(runs, now, COST_WEEK_MS, |m| group_key(&m.model)),
    }
}

fn usd_label(usd: f64) -> String {
    if usd == 0.0 {
        "$0".into()
    } else if usd >= 0.01 {
        format!("${usd:.2}")
    } else {
        // Match the chat usage style for sub-cent amounts.
        format!("${usd:.4}")
    }
}

impl AcceptedCost {
    /// One compact line: cost per accepted, or "no accepted runs".
    pub fn line(&self, label: &str) -> String {
        match self.cost_per_accepted {
            None if self.runs == 0 => format!("{label}: no runs"),
            None => {
                let mut s = format!("{label}: no accepted runs · {} run", self.runs);
                if self.runs != 1 {
                    s.push('s');
                }
                if self.pending > 0 {
                    s.push_str(&format!(
                        " · {} pending ({:.0}%)",
                        self.pending,
                        self.pending_share * 100.0
                    ));
                }
                s
            }
            Some(cpa) => {
                let mut s = format!(
                    "{label}: {} / accepted · {} accepted",
                    usd_label(cpa),
                    self.accepted
                );
                if self.pending > 0 {
                    s.push_str(&format!(
                        " · {} pending ({:.0}%)",
                        self.pending,
                        self.pending_share * 100.0
                    ));
                }
                if let Some(r) = self.retries_per_accepted {
                    if r > 0.0 {
                        s.push_str(&format!(" · {r:.1} retries/accepted"));
                    }
                }
                s
            }
        }
    }

    /// Short fragment for the Home usage tile detail.
    pub fn tile_fragment(&self) -> String {
        match self.cost_per_accepted {
            Some(cpa) => format!("{} / accepted (7d)", usd_label(cpa)),
            None if self.runs == 0 => String::new(),
            None => "no accepted runs (7d)".into(),
        }
    }
}

impl AcceptedCostReport {
    /// Lines for `/usage`: today, 7d, then class and model groups for 7d.
    pub fn usage_lines(&self) -> Vec<String> {
        let mut lines = vec![self.today.line("Today"), self.week.line("7d")];
        if !self.by_class_week.is_empty() {
            let parts: Vec<String> = self
                .by_class_week
                .iter()
                .map(|g| match g.stats.cost_per_accepted {
                    Some(c) => format!("{} {}", g.key, usd_label(c)),
                    None => format!("{} no accepted runs", g.key),
                })
                .collect();
            lines.push(format!("by class (7d): {}", parts.join(" · ")));
        }
        if !self.by_model_week.is_empty() {
            let parts: Vec<String> = self
                .by_model_week
                .iter()
                .map(|g| match g.stats.cost_per_accepted {
                    Some(c) => format!("{} {}", g.key, usd_label(c)),
                    None => format!("{} no accepted runs", g.key),
                })
                .collect();
            lines.push(format!("by model (7d): {}", parts.join(" · ")));
        }
        lines
    }
}

/// One row per domain the runs name, in the Brief's domain order (unknown
/// names after, by name). Runs without a Brain record (older lines) name no
/// domain and are skipped.
pub fn domain_rows(runs: &[RunMetrics]) -> Vec<DomainRow> {
    let mut rows: Vec<DomainRow> = Vec::new();
    for m in runs.iter().filter(|m| !m.brain.domain.is_empty()) {
        let i = match rows.iter().position(|r| r.domain == m.brain.domain) {
            Some(i) => i,
            None => {
                rows.push(DomainRow {
                    domain: m.brain.domain.clone(),
                    ..Default::default()
                });
                rows.len() - 1
            }
        };
        let r = &mut rows[i];
        r.runs += 1;
        r.worked += usize::from(m.result != OutcomeResult::Failure);
        r.steps += u64::from(m.steps);
        r.verified += usize::from(m.verified);
    }
    let rank = |d: &str| {
        crate::playbook::DOMAINS
            .iter()
            .position(|x| *x == d)
            .unwrap_or(usize::MAX)
    };
    rows.sort_by(|a, b| {
        rank(&a.domain)
            .cmp(&rank(&b.domain))
            .then(a.domain.cmp(&b.domain))
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcome::OutcomeSignals;

    fn dir(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("grokhub-run-metrics-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn run(task: &str, finished_at: u64) -> RunMetrics {
        let sig = OutcomeSignals {
            verify_ok: true,
            ..Default::default()
        };
        let o = TaskOutcome::finished(task, "skill:weekly-report", &sig, finished_at).with_tokens(
            OutcomeTokens {
                input: 1_200,
                cached: 300,
                out: 250,
                reasoning: 40,
                cost_ticks: 25_000_000,
            },
        );
        let mut m = RunMetrics::from_outcome(&o).with_model("grok-4-fast");
        m.steps = 4;
        m.wall_ms = 9_500;
        m.recoveries = 2;
        m.replans = 1;
        m
    }

    #[test]
    fn a_finished_run_writes_one_line_with_every_field() {
        let d = dir("fields");
        let now = 1_000 * DAY_MS;
        append_run(&d, &run("chat-a:3", now), 90).unwrap();
        let raw = fs::read_to_string(d.join("metrics").join("runs.jsonl")).unwrap();
        assert_eq!(raw.lines().count(), 1);
        let v: serde_json::Value = serde_json::from_str(raw.trim()).unwrap();
        assert_eq!(v["run"], "chat-a:3");
        assert_eq!(v["class"], "skill:weekly-report");
        assert_eq!(v["result"], "success");
        assert_eq!(v["verified"], true);
        assert_eq!(v["steps"], 4);
        assert_eq!(v["wall_ms"], 9_500);
        assert_eq!(v["tokens"]["in"], 1_200);
        assert_eq!(v["tokens"]["out"], 250);
        assert_eq!(v["tokens"]["cost_ticks"], 25_000_000);
        assert_eq!(v["cost_usd"], 0.0025);
        assert_eq!(v["corrections"], 0);
        assert_eq!(v["undos"], 0);
        assert_eq!(v["recoveries"], 2);
        assert_eq!(v["replans"], 1);
        assert_eq!(v["model"], "grok-4-fast");
        assert_eq!(v["finished_at"], now);
        assert_eq!(read_runs(&d), vec![run("chat-a:3", now)]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_correction_and_an_undo_are_newer_lines_for_the_same_run() {
        let d = dir("late");
        let now = 1_000 * DAY_MS;
        let first = run("chat-a:3", now);
        append_run(&d, &first, 90).unwrap();
        append_run(&d, &run("chat-a:4", now + 5), 90).unwrap();
        append_run(&d, &first.corrected(now + 10), 90).unwrap();
        let undone = find_run(&d, "chat-a:3").unwrap().undone(now + 20);
        append_run(&d, &undone, 90).unwrap();
        assert_eq!(read_run_lines(&d).len(), 4);
        let runs = read_runs(&d);
        assert_eq!(runs.len(), 2);
        assert_eq!(
            (
                runs[0].run.as_str(),
                runs[0].result,
                runs[0].corrections,
                runs[0].undos,
                runs[0].at
            ),
            ("chat-a:3", OutcomeResult::Failure, 1, 1, now + 20)
        );
        assert_eq!(
            (
                runs[1].run.as_str(),
                runs[1].result,
                runs[1].corrections,
                runs[1].undos
            ),
            ("chat-a:4", OutcomeResult::Success, 0, 0)
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn runs_past_retention_are_dropped_on_the_next_write_and_zero_keeps_all() {
        let d = dir("retention");
        let now = 1_000 * DAY_MS;
        append_run(&d, &run("old:1", now - 31 * DAY_MS), 30).unwrap();
        append_run(&d, &run("mid:1", now - 29 * DAY_MS), 30).unwrap();
        assert_eq!(read_run_lines(&d).len(), 2, "nothing past 30 days yet");
        append_run(&d, &run("new:1", now), 0).unwrap();
        assert_eq!(read_run_lines(&d).len(), 3, "0 keeps everything");
        append_run(&d, &run("new:2", now + 1), 30).unwrap();
        let left: Vec<String> = read_runs(&d).into_iter().map(|m| m.run).collect();
        assert_eq!(left, vec!["mid:1", "new:1", "new:2"]);
        assert_eq!(retention_cutoff(now, 0), 0);
        assert_eq!(retention_cutoff(now, 30), now - 30 * DAY_MS);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_line_carries_the_brief_policy_and_playbook_and_an_old_line_still_parses() {
        let d = dir("brain");
        let now = 1_000 * DAY_MS;
        let mut m = run("chat-a:5", now);
        m.brain = RunBrain {
            intent: "repair".into(),
            care: "critical".into(),
            domain: "system".into(),
            policy: "repair × critical".into(),
            playbook: "pc-fix".into(),
        };
        append_run(&d, &m, 90).unwrap();
        let raw = fs::read_to_string(runs_path(&d)).unwrap();
        let v: serde_json::Value = serde_json::from_str(raw.trim()).unwrap();
        assert_eq!(
            v["brain"],
            serde_json::json!({
                "intent": "repair",
                "care": "critical",
                "domain": "system",
                "policy": "repair × critical",
                "playbook": "pc-fix"
            })
        );
        assert_eq!(read_runs(&d)[0].brain.playbook, "pc-fix");
        assert!(m.brain.in_class("policy:repair × critical"));
        assert!(m.brain.in_class("playbook:pc-fix"));
        assert!(!m.brain.in_class("playbook:repair-windows"));
        assert!(!m.brain.in_class("skill:pc-fix"));
        assert!(!RunBrain::default().in_class("playbook:"));
        // A line from before Brain 6 has no `brain` and reads with it empty.
        let old = r#"{"run":"chat-a:1","class":"skill:weekly-report","result":"success","verified":true,"steps":3,"wall_ms":10,"tokens":{"in":1,"out":2},"cost_usd":0.0,"finished_at":5,"at":5}"#;
        let parsed: RunMetrics = serde_json::from_str(old).unwrap();
        assert_eq!(
            (parsed.run.as_str(), parsed.steps, parsed.brain.clone()),
            ("chat-a:1", 3, RunBrain::default())
        );
        let again: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
        assert!(
            again.get("brain").is_none(),
            "an empty brain is not written"
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn an_unverified_run_with_no_calls_costs_nothing() {
        let o = TaskOutcome::finished(
            "chat-b:1",
            "topic:open notes",
            &OutcomeSignals::default(),
            7,
        );
        let m = RunMetrics::from_outcome(&o);
        assert_eq!(
            (m.result, m.verified, m.cost_usd, m.model.as_str(), m.at),
            (OutcomeResult::Pending, false, 0.0, "", 7)
        );
    }

    #[test]
    fn domain_rows_count_runs_success_steps_and_checks_per_domain_and_skip_old_lines() {
        let line = |run: &str, domain: &str, ok: bool, steps: u32, verified: bool| RunMetrics {
            run: run.into(),
            result: if ok {
                OutcomeResult::Success
            } else {
                OutcomeResult::Failure
            },
            steps,
            verified,
            brain: RunBrain {
                domain: domain.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let runs = vec![
            line("a:1", "web", true, 3, false),
            line("a:2", "system", true, 6, true),
            line("a:3", "system", false, 9, false),
            line("a:4", "system", true, 5, true),
            line("a:5", "system", true, 6, false),
            line("a:6", "web", false, 2, false),
            line("a:7", "web", true, 4, true),
            // An older line with no Brain record names no domain: skipped.
            line("a:8", "", false, 40, false),
        ];
        let rows = domain_rows(&runs);
        assert_eq!(
            rows,
            vec![
                DomainRow {
                    domain: "system".into(),
                    runs: 4,
                    worked: 3,
                    steps: 26,
                    verified: 2
                },
                DomainRow {
                    domain: "web".into(),
                    runs: 3,
                    worked: 2,
                    steps: 9,
                    verified: 1
                },
            ]
        );
        let lines: Vec<String> = rows.iter().map(DomainRow::line).collect();
        assert_eq!(
            lines,
            vec![
                "system · 4 runs · 75% worked · 6.5 steps · 50% checked",
                "web · 3 runs · 67% worked · 3.0 steps · 33% checked",
            ]
        );
        assert!(
            domain_rows(&runs[7..]).is_empty(),
            "old lines alone give no rows"
        );
    }

    fn priced(
        run: &str,
        result: OutcomeResult,
        cost_usd: f64,
        finished_at: u64,
        class: &str,
        model: &str,
    ) -> RunMetrics {
        RunMetrics {
            run: run.into(),
            class: class.into(),
            result,
            cost_usd,
            finished_at,
            at: finished_at,
            model: model.into(),
            verified: result == OutcomeResult::Success,
            ..Default::default()
        }
    }

    #[test]
    fn cost_per_accepted_divides_total_by_successes_and_shows_pending_apart() {
        // AC-1: 2 Success, 1 Failure, 1 Pending; costs 10/20/30/40 → total/2.
        let now = 10_000 * DAY_MS;
        let runs = vec![
            priced("a:1", OutcomeResult::Success, 10.0, now, "skill:a", "m1"),
            priced("a:2", OutcomeResult::Success, 20.0, now, "skill:a", "m1"),
            priced("a:3", OutcomeResult::Failure, 30.0, now, "skill:a", "m1"),
            priced("a:4", OutcomeResult::Pending, 40.0, now, "skill:a", "m1"),
        ];
        let s = accepted_cost(&runs, now, COST_DAY_MS);
        assert_eq!((s.runs, s.accepted, s.pending), (4, 2, 1));
        assert_eq!(s.total_cost_usd, 100.0);
        assert_eq!(s.pending_cost_usd, 40.0);
        assert_eq!(s.cost_per_accepted, Some(50.0));
        assert_eq!(s.retries_per_accepted, Some(0.5));
        assert_eq!(s.pending_share, 0.25);
        let line = s.line("Today");
        assert!(line.contains("$50.00 / accepted"), "{line}");
        assert!(line.contains("1 pending (25%)"), "{line}");
    }

    #[test]
    fn zero_accepted_runs_says_so_instead_of_dividing() {
        // AC-2
        let now = 5_000 * DAY_MS;
        let runs = vec![
            priced("b:1", OutcomeResult::Failure, 10.0, now, "skill:x", "m"),
            priced("b:2", OutcomeResult::Pending, 5.0, now, "skill:x", "m"),
        ];
        let s = accepted_cost(&runs, now, COST_DAY_MS);
        assert_eq!(s.accepted, 0);
        assert_eq!(s.cost_per_accepted, None);
        assert_eq!(s.retries_per_accepted, None);
        assert_eq!(
            s.line("Today"),
            "Today: no accepted runs · 2 runs · 1 pending (50%)"
        );
        assert_eq!(AcceptedCost::default().line("Today"), "Today: no runs");
    }

    #[test]
    fn groups_by_class_and_model_and_empty_keys_are_unknown() {
        // AC-3
        let now = 8_000 * DAY_MS;
        let runs = vec![
            priced("c:1", OutcomeResult::Success, 4.0, now, "skill:a", "fast"),
            priced("c:2", OutcomeResult::Success, 6.0, now, "skill:a", ""),
            priced("c:3", OutcomeResult::Success, 10.0, now, "", "fast"),
            priced(
                "c:4",
                OutcomeResult::Failure,
                2.0,
                now - DAY_MS - 1,
                "skill:b",
                "slow",
            ),
        ];
        let report = accepted_cost_report(&runs, now);
        let class_today: Vec<(&str, Option<f64>)> = report
            .by_class_today
            .iter()
            .map(|g| (g.key.as_str(), g.stats.cost_per_accepted))
            .collect();
        assert_eq!(
            class_today,
            vec![
                ("skill:a", Some(5.0)), // (4+6)/2
                ("unknown", Some(10.0)),
            ]
        );
        let model_today: Vec<(&str, Option<f64>)> = report
            .by_model_today
            .iter()
            .map(|g| (g.key.as_str(), g.stats.cost_per_accepted))
            .collect();
        assert_eq!(
            model_today,
            vec![("fast", Some(7.0)), ("unknown", Some(6.0))] // (4+10)/2, 6/1
        );
        // The failure just outside today is still in the week window.
        assert_eq!(report.today.accepted, 3);
        assert_eq!(report.today.runs, 3);
        assert_eq!(report.week.accepted, 3);
        assert_eq!(report.week.runs, 4);
        assert_eq!(report.week.cost_per_accepted, Some(22.0 / 3.0));
        assert!(
            report
                .by_class_week
                .iter()
                .any(|g| g.key == "skill:b" && g.stats.cost_per_accepted.is_none()),
            "{:?}",
            report.by_class_week
        );
        let lines = report.usage_lines();
        assert!(
            lines.iter().any(|l| l.contains("by class (7d):")),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l.contains("unknown")), "{lines:?}");
    }

    #[test]
    fn cost_per_accepted_only_sees_runs_still_on_disk_after_prune() {
        // AC-5: follows runs.jsonl retention / prune.
        let d = dir("cost-retain");
        let now = 2_000 * DAY_MS;
        append_run(
            &d,
            &priced(
                "old:1",
                OutcomeResult::Success,
                100.0,
                now - 40 * DAY_MS,
                "skill:old",
                "m",
            ),
            30,
        )
        .unwrap();
        append_run(
            &d,
            &priced("new:1", OutcomeResult::Success, 10.0, now, "skill:new", "m"),
            30,
        )
        .unwrap();
        // The second write drops the 40-day-old line (retention 30).
        let runs = read_runs(&d);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run, "new:1");
        let s = accepted_cost(&runs, now, COST_WEEK_MS);
        assert_eq!(s.accepted, 1);
        assert_eq!(s.total_cost_usd, 10.0);
        assert_eq!(s.cost_per_accepted, Some(10.0));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_pending_run_past_the_undo_window_counts_as_accepted() {
        let now = 3_000 * DAY_MS;
        let runs = vec![priced(
            "p:1",
            OutcomeResult::Pending,
            8.0,
            now - crate::outcome::UNDO_WINDOW_MS,
            "skill:x",
            "m",
        )];
        let s = accepted_cost(&runs, now, COST_DAY_MS);
        assert_eq!((s.accepted, s.pending), (1, 0));
        assert_eq!(s.cost_per_accepted, Some(8.0));
    }
}
