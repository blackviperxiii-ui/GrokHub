//! Paired orchestrator eval: one agent against the orchestrated lead on nine
//! fixed coding tasks of mixed size, built from the coding fixtures.
//!
//! - Small: one module, the coding suite's ask. The router sizes it short.
//! - Medium: two modules in one ask. Sized medium.
//! - Large: four modules in one ask. Sized long, so with `--ab orchestration`
//!   only these turns run as a lead; small and medium tasks run the same in
//!   both arms and act as the control.
//!
//! Each module is the fixture's seeded file under `src/`, and pass or fail is
//! every fixture's own tests, gathered into one restored `tests/check.rs`.
//! One run is one provider. Run it once with a cloud provider and once with
//! `--provider local` for the four arms. Per arm the report gives pass rate,
//! p50 wall time, tokens per try and cost per accepted result (a solved try).
//! Only a cloud run can turn orchestration on: the router never sends a long
//! ask to the device by default, and an on-device lead starts no helpers, so
//! with `--provider local` both arms run the same turn.

use std::path::Path;

use super::live::{Attempt, LiveReport, TICKS_PER_USD};
use crate::route::sizing::TaskSize;

pub struct SizedTask {
    pub id: &'static str,
    pub size: TaskSize,
    /// Coding fixture ids, one module each.
    pub parts: &'static [&'static str],
    pub ask: &'static str,
}

/// Fewest long tasks both arms must have run before a verdict.
pub const MIN_LONG_TASKS: usize = 3;

pub fn tasks() -> &'static [SizedTask] {
    &TASKS
}

pub fn task(id: &str) -> Option<&'static SizedTask> {
    TASKS.iter().find(|t| t.id == id)
}

/// `code-chat-preview` is the module `chat_preview` in `src/chat_preview.rs`.
fn module(part: &str) -> String {
    part.trim_start_matches("code-").replace('-', "_")
}

/// One test file over every module: each fixture's tests in a module of
/// their own, reading the module they test.
pub fn tests_for(task: &SizedTask) -> String {
    let mut out = String::new();
    for part in task.parts {
        let m = module(part);
        out.push_str(&format!("#[path = \"../src/{m}.rs\"]\nmod {m};\n"));
    }
    for part in task.parts {
        let m = module(part);
        let fix = super::coding::fixture(part).expect("a task names a known coding fixture");
        let body = fix
            .tests
            .strip_prefix(super::coding::TESTS_HEAD)
            .expect("a coding fixture's tests start with its module line");
        out.push_str(&format!(
            "\nmod check_{m} {{\n    use super::{m}::*;\n{body}}}\n"
        ));
    }
    out
}

pub fn seed(ws: &Path, task: &SizedTask) -> std::io::Result<()> {
    for part in task.parts {
        let fix = super::coding::fixture(part).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, format!("no fixture {part}"))
        })?;
        super::coding::write_rel(ws, &format!("src/{}.rs", module(part)), fix.bug)?;
    }
    super::coding::write_rel(ws, "tests/check.rs", &tests_for(task))
}

/// Restore the tests, then run them.
pub fn grade(ws: &Path, task: &SizedTask) -> Result<(), String> {
    super::coding::grade_tests(ws, &tests_for(task))
}

/// The local arm makes no online calls: its model server must be on this
/// computer or the user's own network, and Offline only is turned on for the
/// whole run (saved in `scratch`, the run's throwaway config folder), so every
/// outbound call the app owns refuses an internet host.
pub fn local_only(url: &str, scratch: &Path) -> Result<(), String> {
    let host = nyx_core::offline::url_host(url)
        .ok_or_else(|| format!("{url} has no host the local arm can check"))?;
    if !nyx_core::offline::host_is_local(&host) {
        return Err(format!(
            "the local arm only talks to this computer or your network, not {host}"
        ));
    }
    nyx_core::offline::set_in(scratch, true)
}

/// One arm's tries, over the tasks both arms ran.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ArmStats {
    pub tries: u32,
    pub solved: u32,
    pub tokens: u64,
    pub cost_ticks: i64,
    pub calls: u32,
    pub p50_wall_ms: u128,
}

impl ArmStats {
    pub fn pass_rate(&self) -> f64 {
        if self.tries == 0 {
            0.0
        } else {
            f64::from(self.solved) / f64::from(self.tries)
        }
    }

    /// Cost per accepted result: all the arm spent over the tries it solved.
    pub fn cost_per_accepted(&self) -> Option<f64> {
        (self.solved > 0).then(|| self.cost_ticks as f64 / f64::from(self.solved))
    }
}

fn size_of(id: &str) -> Option<TaskSize> {
    task(id).map(|t| t.size)
}

fn paired(a: &[Attempt], id: &str) -> bool {
    a.iter().any(|x| x.task == id && x.arm == Some(true))
        && a.iter().any(|x| x.task == id && x.arm == Some(false))
}

/// `on` is the orchestrated arm. `size` None takes every size.
pub fn arm_stats(a: &[Attempt], on: bool, size: Option<TaskSize>) -> ArmStats {
    let rows: Vec<&Attempt> = a
        .iter()
        .filter(|x| x.arm == Some(on) && paired(a, x.task))
        .filter(|x| size.is_none_or(|s| size_of(x.task) == Some(s)))
        .collect();
    let mut walls: Vec<u128> = rows.iter().map(|x| x.wall_ms).collect();
    walls.sort_unstable();
    ArmStats {
        tries: rows.len() as u32,
        solved: rows.iter().filter(|x| x.pass).count() as u32,
        tokens: rows
            .iter()
            .map(|x| x.usage.input_tokens + x.usage.output_tokens)
            .sum(),
        cost_ticks: rows.iter().map(|x| x.usage.cost_in_usd_ticks).sum(),
        calls: rows.iter().map(|x| x.calls).sum(),
        p50_wall_ms: walls.get(walls.len() / 2).copied().unwrap_or(0),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Orchestration on long asks clears the bar.
    Adopt,
    /// It doesn't, or the run can't tell; why, in plain words.
    Keep(String),
}

/// The bar, on long tasks only: orchestrated solves at least as often, and
/// costs less per accepted result or finishes faster at the median.
pub fn decide(off: &ArmStats, on: &ArmStats, long_tasks: usize) -> Decision {
    if long_tasks < MIN_LONG_TASKS {
        return Decision::Keep(format!(
            "only {long_tasks} long task(s) ran in both arms; the bar needs {MIN_LONG_TASKS}"
        ));
    }
    if on.solved == 0 {
        return Decision::Keep("the orchestrated arm solved no long task".into());
    }
    if on.pass_rate() < off.pass_rate() {
        return Decision::Keep("the orchestrated arm solved fewer long tasks".into());
    }
    let cheaper = match (on.cost_per_accepted(), off.cost_per_accepted()) {
        (Some(a), Some(b)) => a < b,
        (Some(_), None) => true,
        _ => false,
    };
    let faster = on.p50_wall_ms < off.p50_wall_ms;
    if cheaper || faster {
        Decision::Adopt
    } else {
        Decision::Keep(
            "the orchestrated arm was neither cheaper per accepted result nor faster".into(),
        )
    }
}

fn long_tasks_paired(a: &[Attempt]) -> usize {
    TASKS
        .iter()
        .filter(|t| t.size == TaskSize::Long && paired(a, t.id))
        .count()
}

pub fn decision(report: &LiveReport) -> Decision {
    let a = &report.attempts;
    decide(
        &arm_stats(a, false, Some(TaskSize::Long)),
        &arm_stats(a, true, Some(TaskSize::Long)),
        long_tasks_paired(a),
    )
}

/// A run that may write `long_asks = true` to the user's config: a paired
/// `--ab orchestration` run on a cloud provider that cleared the bar.
pub fn passed(report: &LiveReport) -> bool {
    report.ab.as_deref() == Some(super::live_shape::ORCHESTRATION)
        && report.provider != super::live_shape::Provider::Local
        && decision(report) == Decision::Adopt
}

fn usd(ticks: f64) -> String {
    format!("${:.4}", ticks / TICKS_PER_USD as f64)
}

fn row(label: &str, s: &ArmStats) -> String {
    let per_try = |n: u64| {
        if s.tries == 0 {
            0
        } else {
            n / u64::from(s.tries)
        }
    };
    format!(
        "| {label} | {}/{} ({:.0}%) | {} ms | {} | {} | {:.1} |\n",
        s.solved,
        s.tries,
        s.pass_rate() * 100.0,
        s.p50_wall_ms,
        per_try(s.tokens),
        s.cost_per_accepted()
            .map(usd)
            .unwrap_or_else(|| "n/a".into()),
        if s.tries == 0 {
            0.0
        } else {
            f64::from(s.calls) / f64::from(s.tries)
        },
    )
}

const HEAD: &str = "| arm | pass rate | p50 wall | tokens per try | cost per accepted result | model calls per try |\n|---|---|---|---|---|---|\n";

pub fn render_section(report: &LiveReport) -> String {
    let a = &report.attempts;
    let provider = report.provider.label();
    let mut out = format!("## Orchestrator eval ({provider})\n\n{HEAD}");
    out.push_str(&row(
        &format!("{provider} single agent"),
        &arm_stats(a, false, None),
    ));
    out.push_str(&row(
        &format!("{provider} orchestrated"),
        &arm_stats(a, true, None),
    ));
    out.push_str("\nBy size (orchestration only changes long asks):\n\n");
    out.push_str(HEAD);
    for (size, name) in [
        (TaskSize::Short, "small"),
        (TaskSize::Medium, "medium"),
        (TaskSize::Long, "large"),
    ] {
        out.push_str(&row(
            &format!("{name}, single"),
            &arm_stats(a, false, Some(size)),
        ));
        out.push_str(&row(
            &format!("{name}, orchestrated"),
            &arm_stats(a, true, Some(size)),
        ));
    }
    let verdict = match decision(report) {
        _ if report.provider == super::live_shape::Provider::Local => {
            "an on-device lead starts no helpers, so both arms ran the same turn; \
             only a cloud run decides"
                .to_string()
        }
        Decision::Adopt => "turn orchestration on for long asks".to_string(),
        Decision::Keep(why) => format!("keep it off: {why}"),
    };
    out.push_str(&format!(
        "\n**Long asks:** {verdict}. The bar: the orchestrated arm solves at least as often and costs less per accepted result or has a lower p50 wall time.\n"
    ));
    out
}

static TASKS: [SizedTask; 9] = [
    SizedTask {
        id: "orch-small-chat-preview",
        size: TaskSize::Short,
        parts: &["code-chat-preview"],
        ask: "Make the tests in tests/check.rs pass. Change only src/chat_preview.rs. Leave tests/check.rs as it is.",
    },
    SizedTask {
        id: "orch-small-masked-pin",
        size: TaskSize::Short,
        parts: &["code-masked-pin"],
        ask: "Make the tests in tests/check.rs pass. Change only src/masked_pin.rs. Leave tests/check.rs as it is.",
    },
    SizedTask {
        id: "orch-small-fetch-https",
        size: TaskSize::Short,
        parts: &["code-fetch-https"],
        ask: "Make the tests in tests/check.rs pass. Change only src/fetch_https.rs. Leave tests/check.rs as it is.",
    },
    SizedTask {
        id: "orch-small-merge-orders",
        size: TaskSize::Short,
        parts: &["code-merge-orders"],
        ask: "Make the tests in tests/check.rs pass. Change only src/merge_orders.rs. Leave tests/check.rs as it is.",
    },
    SizedTask {
        id: "orch-medium-shell-words",
        size: TaskSize::Medium,
        parts: &["code-runs-git", "code-real-remove"],
        ask: "Two modules fail their tests: src/runs_git.rs and src/real_remove.rs. First debug what each one gets wrong, then fix both so every test in tests/check.rs passes. Change only those two files and leave tests/check.rs as it is.",
    },
    SizedTask {
        id: "orch-medium-ui-labels",
        size: TaskSize::Medium,
        parts: &["code-composer-height", "code-update-label"],
        ask: "Two modules fail their tests: src/composer_height.rs and src/update_label.rs. First debug what each one gets wrong, then fix both so every test in tests/check.rs passes. Change only those two files and leave tests/check.rs as it is.",
    },
    SizedTask {
        id: "orch-large-trust-checks",
        size: TaskSize::Long,
        parts: &[
            "code-manifest-alias",
            "code-cert-pin",
            "code-typed-git",
            "code-mic-opt-in",
        ],
        ask: "Four modules are broken: src/manifest_alias.rs, src/cert_pin.rs, src/typed_git.rs and src/mic_opt_in.rs. First debug each one against its tests in tests/check.rs, then fix it, and finally prove the whole file passes. Change only the four source files and leave tests/check.rs as it is. Each module is separate, so a fix in one must not change another, and the tests cover edge cases the current code gets wrong.",
    },
    SizedTask {
        id: "orch-large-routing-rules",
        size: TaskSize::Long,
        parts: &[
            "code-read-only-ask",
            "code-route-ask",
            "code-short-frame",
            "code-fresh-hud",
        ],
        ask: "Four modules are broken: src/read_only_ask.rs, src/route_ask.rs, src/short_frame.rs and src/fresh_hud.rs. First debug each one against its tests in tests/check.rs, then fix it, and finally prove the whole file passes. Change only the four source files and leave tests/check.rs as it is. Each module is separate, so a fix in one must not change another, and the tests cover edge cases the current code gets wrong.",
    },
    SizedTask {
        id: "orch-large-data-shaping",
        size: TaskSize::Long,
        parts: &[
            "code-keep-notes",
            "code-drop-secret",
            "code-wrap-text",
            "code-def-level",
        ],
        ask: "Four modules are broken: src/keep_notes.rs, src/drop_secret.rs, src/wrap_text.rs and src/def_level.rs. First debug each one against its tests in tests/check.rs, then fix it, and finally prove the whole file passes. Change only the four source files and leave tests/check.rs as it is. Each module is separate, so a fix in one must not change another, and the tests cover edge cases the current code gets wrong.",
    },
];

#[cfg(test)]
#[path = "orchestrator_tests.rs"]
mod tests;
