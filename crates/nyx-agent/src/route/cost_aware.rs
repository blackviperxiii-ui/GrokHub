//! Auto picks the cheapest model that can do the step: this computer's own,
//! then a free OpenRouter model, then a paid one.
//!
//! [`choose`] is the whole decision and reads nothing: [`super::live`] hands
//! it what [`super::stages`] said about this computer, what the free roster
//! and budget allow, and whether a paid model is there at all. The rest of
//! this file reads the task ([`classify`]), judges a free answer without
//! asking another model ([`weak`]), and keeps what a turn saved.
//!
//! A free request stays free-only whatever happens to it. Going on to a paid
//! model is a new decision, made only for someone who has one.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use nyx_core::model_registry::free_budget::{self, FreeStop, Snapshot, PER_MINUTE};
use nyx_core::model_registry::free_roster::{data_use, Need};
use nyx_core::model_registry::{builtin, Prices};
use nyx_core::route_telemetry::free_bar;
pub use nyx_core::route_telemetry::{QuotaBand, RouteLane as Lane};
use serde_json::{json, Value};

use super::ask::{near, own_words, AskKind, AskRead, Stakes};
use super::providers::OPENROUTER_FREE_ROUTER;
use super::stages::{Reason as Stage, Verdict};
use crate::client::{ClientError, TurnOutput};

// ---- The task -----------------------------------------------------------------

/// What a step asks of a model. A step can be several at once, and has to
/// clear the bar of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskClass {
    Chat,
    ShortEdit,
    Coding,
    Agentic,
    LongContext,
    Vision,
}

impl TaskClass {
    pub const ALL: [Self; 6] = [
        Self::Chat,
        Self::ShortEdit,
        Self::Coding,
        Self::Agentic,
        Self::LongContext,
        Self::Vision,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::ShortEdit => "short_edit",
            Self::Coding => "coding",
            Self::Agentic => "agentic",
            Self::LongContext => "long_context",
            Self::Vision => "vision",
        }
    }

    /// The hardest score a free model is trusted with before anything was
    /// learned: its profile's cap, less what this kind of work usually costs
    /// a small model.
    fn seed(self, model: &str) -> u8 {
        let Some(p) = builtin::exact(model) else {
            return 0;
        };
        let Some(caps) = p.caps else {
            return 0;
        };
        let (cap, margin) = match self {
            Self::Chat => (caps.chat, 4),
            Self::ShortEdit => (caps.code, 10),
            Self::Coding => (caps.code, 20),
            Self::Agentic => (caps.tools.min(p.tool_reliability), 20),
            Self::LongContext => (caps.long_context, 15),
            Self::Vision => (caps.vision, 10),
        };
        cap.unwrap_or(0).saturating_sub(margin)
    }
}

/// From this many tokens on a step counts as long.
const LONG_FROM_TOKENS: u64 = 32_000;
/// A loop expected to take more model calls than this never starts on a free
/// model: every call is one of the day's requests.
pub(super) const MOST_FREE_CALLS: u32 = 12;
/// Tool steps a loop takes when nothing says how many.
const LOOP_STEPS: u32 = 5;
/// Kept free for the answer in every window a free request may land on.
const OUTPUT_ROOM_TOKENS: u64 = 4_096;
/// A window nobody stated is trusted up to here.
const UNKNOWN_WINDOW_TOKENS: u64 = 32_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// Every class that applies, the one it is counted under first.
    pub classes: Vec<TaskClass>,
    /// Difficulty, 0–100.
    pub score: u8,
    /// A wrong answer costs too much, or the person asked for the best.
    pub hard: bool,
    /// Small talk or a line to reword.
    pub trivial: bool,
    pub ctx_tokens: u64,
    pub output_tokens: u64,
    /// Model calls it is expected to take.
    pub calls: u32,
}

impl Task {
    pub fn kind(&self) -> TaskClass {
        self.classes.first().copied().unwrap_or(TaskClass::Chat)
    }

    /// Tokens a paid model would have to handle for it.
    pub fn worth(&self) -> u64 {
        (self.ctx_tokens + self.output_tokens).saturating_mul(u64::from(self.calls))
    }

    /// The score `model` may take of this task, moved by what tuning learned.
    pub fn bar(&self, model: &str, shift: impl Fn(TaskClass) -> i16) -> u8 {
        self.classes
            .iter()
            .map(|c| free_bar(c.seed(model), shift(*c)))
            .min()
            .unwrap_or(0)
    }
}

/// What [`classify`] reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct Signals<'a> {
    pub text: &'a str,
    pub ask: Option<&'a AskRead>,
    /// The router's class, for a step that isn't a typed chat turn.
    pub class: &'a str,
    pub score: u8,
    pub ctx_tokens: u64,
    pub output_tokens: u64,
    pub images: u32,
    pub planned_tools: u32,
    pub tool_steps: u32,
    pub plan_mode: bool,
    pub hard_tool: bool,
    /// The step offers tools.
    pub tools: bool,
}

/// Reads one step from what is already known about it. Never asks a model.
pub fn classify(s: &Signals<'_>) -> Task {
    let kind = s.ask.map(|a| a.kind);
    let words = own_words(s.text);
    let until_done = s.tools && runs_until_done(words);
    let loops = until_done
        || s.planned_tools > 0
        || s.plan_mode
        || s.hard_tool
        || (s.tools && runs_and_repairs(words));
    let steps = if until_done {
        s.tool_steps.max(MOST_FREE_CALLS)
    } else if loops {
        s.tool_steps.max(LOOP_STEPS)
    } else {
        s.tool_steps
    };
    let coding = matches!(
        kind,
        Some(AskKind::CodeMulti | AskKind::Debug | AskKind::Design)
    ) || (kind.is_none() && s.class.starts_with("code"));
    let mut classes = Vec::new();
    for (class, applies) in [
        (TaskClass::Vision, s.images > 0),
        (TaskClass::LongContext, s.ctx_tokens >= LONG_FROM_TOKENS),
        (TaskClass::Agentic, loops),
        (TaskClass::Coding, coding),
        (TaskClass::ShortEdit, kind == Some(AskKind::CodeSmall)),
    ] {
        if applies {
            classes.push(class);
        }
    }
    if classes.is_empty() {
        classes.push(TaskClass::Chat);
    }
    let light = s.ask.is_some_and(AskRead::light_chat);
    let hard = s.ask.is_some_and(|a| a.stakes != Stakes::None)
        || kind == Some(AskKind::Design)
        || asks_for_the_best(words)
        || weighs_money_or_health(words)
        || deletes_in_bulk(words)
        || spans_the_codebase(words, coding);
    let trivial = !hard
        && classes == [TaskClass::Chat]
        && light
        && (kind == Some(AskKind::Greeting) || (s.score < 20 && words.chars().count() <= 200));
    Task {
        trivial,
        hard,
        score: s.score,
        ctx_tokens: s.ctx_tokens,
        output_tokens: s.output_tokens,
        calls: 1 + if loops || kind == Some(AskKind::CodeSmall) || coding {
            steps
        } else {
            0
        },
        classes,
    }
}

/// Work with no set end: "keep fixing until the tests pass".
fn runs_until_done(text: &str) -> bool {
    const DONE: &[&str] = &[
        "pass", "passes", "passing", "green", "done", "works", "working", "clean", "fixed",
        "succeeds", "builds", "compiles",
    ];
    near(&tokens_of(&words_of(text)), &["until"], DONE, 6)
}

/// Run something, read what it said, change the code and go again.
fn runs_and_repairs(text: &str) -> bool {
    const RUN: &[&str] = &["run", "rerun", "execute"];
    const WHAT: &[&str] = &[
        "test",
        "tests",
        "suite",
        "build",
        "lint",
        "linter",
        "clippy",
        "ci",
        "benchmark",
        "benchmarks",
        "script",
    ];
    const REPAIR: &[&str] = &["fix", "fixing", "repair", "debug", "resolve"];
    let text = words_of(text);
    let tokens = tokens_of(&text);
    near(&tokens, RUN, WHAT, 4) && tokens.iter().any(|t| REPAIR.contains(t))
}

fn tokens_of(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

fn words_of(text: &str) -> String {
    text.to_lowercase()
}

fn asks_for_the_best(text: &str) -> bool {
    let t = words_of(text);
    [
        "best",
        "strongest",
        "smartest",
        "most capable",
        "most powerful",
    ]
    .iter()
    .any(|w| {
        ["model", "ai"].iter().any(|m| {
            t.contains(&format!("use the {w} {m}"))
                || t.contains(&format!("use your {w} {m}"))
                || t.contains(&format!("with the {w} {m}"))
                || t.contains(&format!("with your {w} {m}"))
        })
    })
}

/// A decision about the person's money or health, not a question near one:
/// "should I sell my stocks", not "what is a stock".
fn weighs_money_or_health(text: &str) -> bool {
    const DECIDE: &[&str] = &[
        "should",
        "decide",
        "recommend",
        "advice",
        "advise",
        "safe",
        "stop",
        "switch",
    ];
    const STAKE: &[&str] = &[
        "invest",
        "investment",
        "investments",
        "stocks",
        "mortgage",
        "loan",
        "refinance",
        "retirement",
        "401k",
        "pension",
        "bankruptcy",
        "medication",
        "medications",
        "medicine",
        "dose",
        "dosage",
        "surgery",
        "diagnosis",
        "symptoms",
        "prescription",
        "chemo",
        "antibiotics",
        "insulin",
        "antidepressant",
        "antidepressants",
    ];
    let t = words_of(text);
    let tokens: Vec<&str> = t
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    near(&tokens, DECIDE, STAKE, 6)
}

/// Files, mail or records deleted by the lot: "delete all files in Downloads",
/// not "delete this file" or "remove all unused imports".
fn deletes_in_bulk(text: &str) -> bool {
    const DELETE: &[&str] = &[
        "delete", "erase", "wipe", "remove", "purge", "nuke", "destroy", "empty",
    ];
    const ALL: &[&str] = &["all", "every", "everything", "entire", "whole"];
    const THINGS: &[&str] = &[
        "files",
        "folders",
        "directories",
        "documents",
        "photos",
        "pictures",
        "emails",
        "messages",
        "records",
        "rows",
        "backups",
        "chats",
        "drive",
        "disk",
        "everything",
    ];
    let t = words_of(text);
    let tokens: Vec<&str> = t
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let whole = [
        "every file",
        "entire folder",
        "whole folder",
        "entire directory",
    ];
    near(&tokens, DELETE, ALL, 3)
        && (near(&tokens, DELETE, THINGS, 5) || whole.iter().any(|w| t.contains(w)))
}

/// A change to all of the code. A word that also fits other work ("convert the
/// entire recipe") counts only in a coding ask.
fn spans_the_codebase(text: &str, coding: bool) -> bool {
    const CHANGE: &[&str] = &[
        "refactor",
        "rewrite",
        "migrate",
        "rearchitect",
        "restructure",
        "rename",
        "convert",
        "port",
    ];
    const CODE: &[&str] = &["codebase", "repo", "repository", "monorepo", "crates"];
    const ALL: &[&str] = &[
        "entire",
        "everywhere",
        "architecture",
        "modules",
        "packages",
        "services",
    ];
    let t = words_of(text);
    let tokens: Vec<&str> = t
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    near(&tokens, CHANGE, CODE, 8) || (coding && near(&tokens, CHANGE, ALL, 8))
}

// ---- The decision -------------------------------------------------------------

/// What the person, or this turn so far, already settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pin {
    #[default]
    Auto,
    /// The turn may not leave this computer.
    Here {
        private: bool,
    },
    /// Retry on Frontier.
    Paid,
    PreferCloud,
    /// This computer's model struck out twice.
    LeftLocal,
    /// The free lane failed this turn, for this reason.
    LeftFree(Reason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LocalModel {
    #[default]
    Unavailable,
    Cold,
    Warm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Local {
    pub model: LocalModel,
    /// The task is inside the hardware tier's ceiling and tuned bar.
    pub fits: bool,
    /// Nothing is loaded, but the turn is worth starting a model for.
    pub start: bool,
    /// A game, heat, the battery or another app has this computer.
    pub busy: bool,
    /// Detected hardware tier when profiled; `None` before profiling.
    pub tier: Option<nyx_core::hardware_tier::HardwareTier>,
}

impl Local {
    /// What the stages said about this computer, as this file asks it.
    /// `ready`: a model is installed and may run; `warm`: it is loaded and
    /// this turn may use it.
    pub fn read(stage: Option<Verdict>, ready: bool, warm: bool, busy: bool) -> Self {
        let said = stage.map(|v| v.reason);
        Self {
            model: match (ready, warm) {
                (false, _) => LocalModel::Unavailable,
                (true, false) => LocalModel::Cold,
                (true, true) => LocalModel::Warm,
            },
            // No hardware plan still leaves an installed model able to try.
            fits: matches!(said, Some(Stage::Fits | Stage::Cold | Stage::ColdLoad))
                || (said.is_none() && ready),
            start: said == Some(Stage::ColdLoad) || (said.is_none() && ready && !warm),
            busy: busy || said == Some(Stage::Contended),
            tier: None,
        }
    }

    /// Attach the machine's profiled hardware tier to this local summary.
    pub fn with_tier(mut self, tier: Option<nyx_core::hardware_tier::HardwareTier>) -> Self {
        self.tier = tier;
        self
    }
}

/// What is left of the day's free requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    pub band: QuotaBand,
    pub left: u64,
    pub reserve: u64,
    pub minute_full: bool,
}

impl Quota {
    pub fn of(day: &Snapshot, now_ms: u64) -> Self {
        let left = day.limit.saturating_sub(day.used);
        let stopped = day.daily_cap || day.no_credit || day.paused_until_ms > now_ms;
        Self {
            band: if stopped || left == 0 {
                QuotaBand::Spent
            } else if left <= day.reserve {
                QuotaBand::Reserve
            } else if left * 2 <= day.limit {
                QuotaBand::Limited
            } else {
                QuotaBand::Plenty
            },
            left,
            reserve: day.reserve,
            minute_full: day.minute_used >= PER_MINUTE,
        }
    }

    pub fn load(config_dir: &Path, now_ms: u64) -> Self {
        Self::of(&free_budget::load(config_dir).snapshot(now_ms), now_ms)
    }

    pub(super) fn open(&self) -> bool {
        self.band != QuotaBand::Spent && !self.minute_full && self.left > 0
    }

    /// Whether `task` is worth its free requests. `here`: this computer could
    /// do it too. Someone with no paid model may use the whole day.
    fn allows(&self, task: &Task, here: bool, paid: bool) -> bool {
        if !self.open() || (task.trivial && here) {
            return false;
        }
        if !paid {
            return true;
        }
        let calls = u64::from(task.calls);
        let high = task.worth() >= HIGH_WORTH_TOKENS;
        self.left >= calls
            && match self.band {
                QuotaBand::Plenty => high || self.left - calls >= self.reserve,
                QuotaBand::Limited => {
                    task.worth() >= if here { MID_WORTH_TOKENS } else { SMALL_TOKENS }
                        && (high || self.left - calls >= self.reserve)
                }
                QuotaBand::Reserve => high,
                QuotaBand::Spent => false,
            }
    }
}

/// Under this a task is too small to spend a scarce free request on.
const SMALL_TOKENS: u64 = 600;
/// Under this a task this computer can do stays here once requests run low.
const MID_WORTH_TOKENS: u64 = 4_000;
/// From here a task may use the last fifth of the day.
const HIGH_WORTH_TOKENS: u64 = 8_000;

/// The free cloud lane, when some model of it can take the step at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Free {
    /// The best bar among the models that fit ([`Task::bar`]).
    pub bar: u8,
    pub quota: Quota,
}

#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub pin: Pin,
    pub task: &'a Task,
    pub local: Local,
    /// `None`: no OpenRouter, or none of its free models can take the step.
    pub free: Option<Free>,
    /// "Use free cloud models to save cost".
    pub free_on: bool,
    /// A paid model is signed in and up.
    pub paid: bool,
    /// Casual chat from the original message. Stays on this computer when a
    /// local model can take it; otherwise the usual free and paid lanes apply.
    pub casual: bool,
}

/// Why a step went where it went. The chat's pill has a line for each code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    LocalWarm,
    PrivacyLocal,
    StrongestLocal,
    FreeLocalCold,
    FreeLocalLimit,
    FreeLocalBusy,
    StrongestFree,
    EscalateLocalToFree,
    FrontierHard,
    FrontierFreeQuota,
    FreeDisabled,
    EscalateFreeRateLimit,
    EscalateFreeWeak,
    EscalateFreeError,
}

impl Reason {
    pub fn code(self) -> &'static str {
        match self {
            Self::LocalWarm => "cost:local_warm",
            Self::PrivacyLocal => "cost:privacy_local",
            Self::StrongestLocal => "cost:strongest_local",
            Self::FreeLocalCold => "cost:free_local_cold",
            Self::FreeLocalLimit => "cost:free_local_limit",
            Self::FreeLocalBusy => "cost:free_local_busy",
            Self::StrongestFree => "cost:strongest_free",
            Self::EscalateLocalToFree => "cost:escalate_local_to_free",
            Self::FrontierHard => "cost:frontier_hard",
            Self::FrontierFreeQuota => "cost:frontier_free_quota",
            Self::FreeDisabled => OFF_RULE,
            Self::EscalateFreeRateLimit => "cost:escalate_free_rate_limit",
            Self::EscalateFreeWeak => "cost:escalate_free_weak",
            Self::EscalateFreeError => "cost:escalate_free_error",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::LocalWarm => "Ran locally — this computer could handle it.",
            Self::PrivacyLocal => "Ran locally — private chat or sensitive content.",
            Self::StrongestLocal => "Ran locally — the strongest model available right now.",
            Self::FreeLocalCold => "Used a free cloud model — local model wasn't loaded.",
            Self::FreeLocalLimit => "Used a free cloud model — task exceeded the local limit.",
            Self::FreeLocalBusy => "Used a free cloud model — this computer was busy.",
            Self::StrongestFree => {
                "Used a free cloud model — the strongest model available right now."
            }
            Self::EscalateLocalToFree => {
                "Switched to a free cloud model — local attempts didn't complete."
            }
            Self::FrontierHard => "Used frontier — this task needs a stronger model.",
            Self::FrontierFreeQuota => {
                "Used frontier — free requests are used up or saved for larger tasks."
            }
            Self::FreeDisabled => "Free cloud models are turned off.",
            Self::EscalateFreeRateLimit => "Switched — the free model hit a rate limit.",
            Self::EscalateFreeWeak => "Switched — the free model's answer needed a stronger model.",
            Self::EscalateFreeError => "Switched — the free model failed.",
        }
    }

    /// Why the free lane is left after a request failed with `err`.
    pub fn left_free(err: &ClientError) -> Self {
        match err {
            ClientError::FreePool(FreeStop::NoCredit) => Self::EscalateFreeError,
            ClientError::FreePool(_)
            | ClientError::FreeModelBusy { .. }
            | ClientError::RateLimited { .. } => Self::EscalateFreeRateLimit,
            _ => Self::EscalateFreeError,
        }
    }

    fn is_left_free(self) -> bool {
        matches!(
            self,
            Self::EscalateFreeRateLimit | Self::EscalateFreeWeak | Self::EscalateFreeError
        )
    }
}

/// The lane a step takes. `reason` is `None` where the stages' own code says
/// it better.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub lane: Lane,
    pub reason: Option<Reason>,
}

/// The cheapest lane that can take the step. `None`: none is known to be
/// open, so the router's own last resorts decide.
pub fn choose(i: &Input<'_>) -> Option<Choice> {
    let go = |lane, reason| Some(Choice { lane, reason });
    let task = i.task;
    let local = match i.pin {
        Pin::LeftLocal => Local::default(),
        _ => i.local,
    };
    let here = local.model != LocalModel::Unavailable && local.fits && !local.busy;
    let fits_free = |f: &Free| !task.hard && task.score <= f.bar && task.calls <= MOST_FREE_CALLS;
    let free = |here: bool| {
        i.free
            .filter(|f| i.free_on && fits_free(f) && f.quota.allows(task, here, i.paid))
            .is_some()
    };
    // Past the free lane: a paid model, or the best of what there is.
    let beyond = || {
        if i.paid {
            let reason = match i.free {
                _ if task.hard => Some(Reason::FrontierHard),
                Some(f) if !fits_free(&f) => Some(Reason::FrontierHard),
                Some(_) if !i.free_on => Some(Reason::FreeDisabled),
                Some(_) => Some(Reason::FrontierFreeQuota),
                None => None,
            };
            return go(Lane::Frontier, reason);
        }
        if i.free.is_some_and(|f| i.free_on && f.quota.open()) {
            return go(Lane::FreeCloud, Some(Reason::StrongestFree));
        }
        strongest_here(&local)
    };
    // Casual chat stays here when a local model can take it, even when a pin
    // or a busy machine would leave. With no local model, fall through to the
    // usual free and paid lanes. A hard ask is not casual.
    if i.casual && !task.hard && local.model != LocalModel::Unavailable {
        return Some(Choice {
            lane: Lane::Local,
            reason: Some(Reason::LocalWarm),
        });
    }
    match i.pin {
        Pin::Here { private } => go(Lane::Local, private.then_some(Reason::PrivacyLocal)),
        Pin::Paid => i.paid.then_some(Choice {
            lane: Lane::Frontier,
            reason: None,
        }),
        Pin::LeftFree(reason) if i.paid => go(Lane::Frontier, Some(reason)),
        Pin::LeftFree(reason) => strongest_here(&local).map(|c| Choice {
            reason: Some(reason),
            ..c
        }),
        Pin::LeftLocal if free(false) => go(Lane::FreeCloud, Some(Reason::EscalateLocalToFree)),
        Pin::PreferCloud if free(false) => go(Lane::FreeCloud, None),
        Pin::LeftLocal | Pin::PreferCloud => beyond(),
        Pin::Auto
            if task.hard
                && task.classes.contains(&TaskClass::Coding)
                && here
                && matches!(
                    local.tier,
                    Some(
                        nyx_core::hardware_tier::HardwareTier::Tier2
                            | nyx_core::hardware_tier::HardwareTier::Tier3
                    )
                ) =>
        {
            go(Lane::Local, Some(Reason::LocalWarm))
        }
        Pin::Auto
            if task.hard
                && task.classes.contains(&TaskClass::Coding)
                && matches!(
                    local.tier,
                    Some(
                        nyx_core::hardware_tier::HardwareTier::Tier0
                            | nyx_core::hardware_tier::HardwareTier::Tier1
                    )
                ) =>
        {
            if i.free.is_some_and(|f| {
                i.free_on
                    && task.score <= f.bar
                    && task.calls <= MOST_FREE_CALLS
                    && f.quota.allows(task, false, i.paid)
            }) {
                go(Lane::FreeCloud, Some(Reason::FreeLocalLimit))
            } else {
                beyond()
            }
        }
        Pin::Auto if task.hard => beyond(),
        // Installed, fits, not busy: local whether warm or cold.
        Pin::Auto if here => go(Lane::Local, Some(Reason::LocalWarm)),
        Pin::Auto if free(false) => go(
            Lane::FreeCloud,
            Some(match i.local.model {
                LocalModel::Unavailable => Reason::FreeLocalCold,
                _ if i.local.busy => Reason::FreeLocalBusy,
                _ => Reason::FreeLocalLimit,
            }),
        ),
        Pin::Auto => beyond(),
    }
}

fn strongest_here(local: &Local) -> Option<Choice> {
    (local.model != LocalModel::Unavailable && !local.busy).then_some(Choice {
        lane: Lane::Local,
        reason: Some(if local.fits {
            Reason::LocalWarm
        } else {
            Reason::StrongestLocal
        }),
    })
}

// ---- The free models ----------------------------------------------------------

/// `need` with room for the answer and for a count that is off by a little,
/// so every window in the list a request names holds all of it.
pub(super) fn with_room(need: Need) -> Need {
    Need {
        ctx_tokens: need.ctx_tokens + need.ctx_tokens / 20 + OUTPUT_ROOM_TOKENS,
        ..need
    }
}

/// Whether nobody trains on what the free model `wire` is sent. Not known is
/// a no.
pub(super) fn keeps_quiet(wire: &str) -> bool {
    data_use(wire).0 == Some(false)
}

/// Whether the router may send a step to the free model `wire` on its own.
/// Private text goes only where nobody trains on it, which rules out the
/// free router: it names no model beforehand.
pub(super) fn may_send(wire: &str, need: &Need, private: bool) -> bool {
    let known_window = wire != OPENROUTER_FREE_ROUTER;
    (known_window || need.ctx_tokens <= UNKNOWN_WINDOW_TOKENS)
        && (!private || keeps_quiet(wire))
        && !(need.tools && tools_unreliable(wire))
}

/// Tool calls checked per free model since the app started, and how many
/// didn't parse.
static TOOL_CALLS: Mutex<BTreeMap<String, (u32, u32)>> = Mutex::new(BTreeMap::new());

fn note_tool_calls(wire: &str, turn: &TurnOutput) {
    if turn.calls.is_empty() {
        return;
    }
    let bad = turn.calls.iter().filter(|c| !parses(&c.arguments)).count() as u32;
    let mut seen = TOOL_CALLS.lock().unwrap_or_else(|e| e.into_inner());
    let row = seen.entry(wire.to_string()).or_default();
    row.0 = row.0.saturating_add(turn.calls.len() as u32);
    row.1 = row.1.saturating_add(bad);
}

fn tools_unreliable(wire: &str) -> bool {
    let seen = TOOL_CALLS.lock().unwrap_or_else(|e| e.into_inner());
    seen.get(wire)
        .is_some_and(|(all, bad)| super::session_metrics::is_malformed_over_threshold(*all, *bad))
}

fn parses(arguments: &str) -> bool {
    arguments.trim().is_empty()
        || serde_json::from_str::<Value>(arguments).is_ok_and(|v| v.is_object())
}

/// Whether the free model `wire`'s answer needs a stronger model: nothing in
/// it, cut short, a tool call that doesn't parse, or a plain refusal of an
/// ask that is `harmless`.
pub(super) fn weak(wire: &str, turn: &TurnOutput, harmless: bool) -> bool {
    note_tool_calls(wire, turn);
    turn.truncated
        || turn.calls.iter().any(|c| !parses(&c.arguments))
        || (turn.calls.is_empty()
            && (turn.text.trim().is_empty() || (harmless && refuses(&turn.text))))
}

/// Whether a weak answer still says something, for when nobody has a better
/// one. Its tool calls are the reason it was passed over, so one with any isn't.
pub(super) fn usable(turn: &TurnOutput) -> bool {
    turn.calls.is_empty() && !turn.text.trim().is_empty()
}

/// Why a step the router put on the free model `model` goes on elsewhere
/// after `step`, when someone else can take it.
pub(super) fn exit(
    step: &Result<TurnOutput, ClientError>,
    model: &str,
    harmless: bool,
) -> Option<Reason> {
    let routed = super::free_gate::routed()?;
    match step {
        Ok(turn) => {
            let wire = super::free_roster::free_wire(model).unwrap_or(model);
            (weak(wire, turn, harmless) && routed.escape).then_some(Reason::EscalateFreeWeak)
        }
        Err(err) => super::free_gate::lane_moves_on(err).then(|| Reason::left_free(err)),
    }
}

/// Whether `text` asks for nothing a model has a reason to turn down.
pub(super) fn harmless(text: &str) -> bool {
    let words = own_words(text);
    super::ask::stakes(words) == Stakes::None
        && nyx_core::adult_guard::check(words) == nyx_core::adult_guard::Risk::Clean
}

/// What stands for a free answer that was dropped, in the switch's own log.
pub(super) fn dropped() -> ClientError {
    ClientError::Protocol("The free model's answer needed a stronger model.".into())
}

fn refuses(text: &str) -> bool {
    let t = text.trim().to_lowercase().replace('’', "'");
    t.chars().count() <= 300
        && [
            "i can't",
            "i cannot",
            "i'm unable to",
            "i am unable to",
            "i'm not able to",
        ]
        .iter()
        .any(|no| {
            [
                "help with that",
                "assist with",
                "help you with that",
                "fulfill",
                "comply",
            ]
            .iter()
            .any(|what| t.contains(&format!("{no} {what}")))
        })
}

/// The route rule of a step the router gave a free model for no other reason
/// than that it is cheaper (Prefer Cloud).
pub(super) const FREE_RULE: &str = "cost:free";
/// The route rule of a step nobody took because only free models could and the
/// switch is off.
pub(super) const OFF_RULE: &str = "cost:free_disabled";

/// The free models that can take `task`, best use of the chain first: the one
/// to ask and the hardest score any of them is trusted with.
pub(super) fn best_of(
    task: &Task,
    models: &[String],
    shift: impl Fn(TaskClass) -> i16,
) -> Option<(String, u8)> {
    let bars: Vec<u8> = models.iter().map(|m| task.bar(m, &shift)).collect();
    let top = bars.iter().copied().max()?;
    let at = bars
        .iter()
        .position(|bar| *bar >= task.score)
        .or_else(|| bars.iter().position(|bar| *bar == top))?;
    Some((models[at].clone(), top))
}

// ---- What a turn remembers ----------------------------------------------------

/// Where the router put a step, kept beside its route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub lane: Lane,
    /// [`choose`] put it there, not a pick or an older rule.
    pub routed: bool,
    pub reason: Option<Reason>,
    pub kind: TaskClass,
    pub band: Option<QuotaBand>,
    /// Its text holds something private.
    pub private: bool,
    /// The free models that are up to the step, for backups.
    pub able: Vec<String>,
    /// Someone else can take the step when a free model can't.
    pub escape: bool,
    /// The paid model the step would have gone to.
    pub instead_of: Option<String>,
}

/// What a turn did not spend on a paid model.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Saved {
    pub tokens: u64,
    pub usd: f64,
}

impl Placed {
    /// This computer has it, and the turn may leave if its model fails.
    pub fn may_leave_here(&self) -> bool {
        self.routed && self.lane == Lane::Local
    }

    /// A free model has it only because it is the cheapest that can take it.
    pub fn on_free_lane(&self) -> bool {
        self.routed && self.lane == Lane::FreeCloud
    }
}

/// Whether a turn's savings are final and safe to publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// Standalone call outside `run_loop_from`; publish savings immediately.
    Untracked,
    /// Active root `run_loop_from` turn; savings are provisional until finalized.
    Pending,
    /// Tracked root turn finished successfully; publish final savings.
    Succeeded,
    /// Tracked root turn failed, blocked, capped, or cancelled; publish zero.
    Failed,
}

/// One chat's newest turn.
#[derive(Debug, Clone)]
struct Turn {
    id: u64,
    placed: Option<Placed>,
    /// The lane that had the turn before `placed` did.
    from: Option<Lane>,
    saved: Saved,
    outcome: Outcome,
    /// When it was last placed, counted in placements.
    at: u64,
}

impl Turn {
    fn tick() -> u64 {
        static AT: AtomicU64 = AtomicU64::new(0);
        AT.fetch_add(1, Ordering::Relaxed)
    }
}

static TURNS: Mutex<BTreeMap<String, Turn>> = Mutex::new(BTreeMap::new());
const TURNS_KEPT: usize = 256;

fn turns() -> std::sync::MutexGuard<'static, BTreeMap<String, Turn>> {
    TURNS.lock().unwrap_or_else(|e| e.into_inner())
}

fn evict_one(all: &mut BTreeMap<String, Turn>) {
    let victim = all
        .iter()
        .filter(|(_, t)| t.outcome != Outcome::Pending)
        .min_by_key(|(_, t)| t.at)
        .or_else(|| all.iter().min_by_key(|(_, t)| t.at))
        .map(|(k, _)| k.clone());
    if let Some(oldest) = victim {
        all.remove(&oldest);
    }
}

/// Starts tracking a root run-loop turn so its per-call savings remain
/// provisional until [`finalize_turn`] runs.
pub(crate) fn begin_turn(key: &str, id: u64) {
    if key.is_empty() {
        return;
    }
    let mut all = turns();
    if all.len() >= TURNS_KEPT && !all.contains_key(key) {
        evict_one(&mut all);
    }
    all.insert(
        key.to_string(),
        Turn {
            id,
            placed: None,
            from: None,
            saved: Saved::default(),
            outcome: Outcome::Pending,
            at: Turn::tick(),
        },
    );
}

/// Finalizes a tracked root turn's provisional savings from its outcome.
pub(crate) fn finalize_turn(key: &str, id: u64, succeeded: bool) -> Saved {
    let mut all = turns();
    let Some(turn) = all.get_mut(key).filter(|t| t.id == id) else {
        return Saved::default();
    };
    if succeeded {
        turn.outcome = Outcome::Succeeded;
        turn.saved
    } else {
        turn.outcome = Outcome::Failed;
        turn.saved = Saved::default();
        Saved::default()
    }
}

/// Whether `(key, id)` is a tracked root run-loop turn (pending or finalized).
pub(super) fn is_tracked(key: &str, id: u64) -> bool {
    turns()
        .get(key)
        .is_some_and(|t| t.id == id && t.outcome != Outcome::Untracked)
}

/// Where the turn `id` of the chat `key` runs now.
pub(super) fn placed(key: &str, id: u64) -> Option<Placed> {
    let all = turns();
    let turn = all.get(key).filter(|t| t.id == id)?;
    turn.placed.clone()
}

/// Where the newest turn of the chat `key` ran.
pub(super) fn last(key: &str) -> Option<Placed> {
    turns().get(key).and_then(|t| t.placed.clone())
}

/// Whether the newest turn of the chat `key` is with a free model the router
/// picked.
pub(crate) fn on_free_lane(key: &str) -> bool {
    last(key).is_some_and(|p| p.on_free_lane())
}

/// Paid tokens the newest turn of the chat `key` did not need, for its pill.
pub fn tokens_saved(key: &str) -> u64 {
    turns().get(key).map_or(0, |t| match t.outcome {
        Outcome::Succeeded | Outcome::Untracked => t.saved.tokens,
        Outcome::Pending | Outcome::Failed => 0,
    })
}

/// The reason that turn left the free lane, if it did.
pub(super) fn left_free(key: &str, id: u64) -> Option<Reason> {
    placed(key, id)?.reason.filter(|r| r.is_left_free())
}

/// The rest of the chat's turn stays off the free lane.
pub(crate) fn leave_free(key: &str, reason: Reason) {
    if let Some(turn) = turns().get_mut(key)
        && let Some(placed) = turn.placed.as_mut()
    {
        turn.from = Some(placed.lane);
        placed.lane = Lane::Frontier;
        placed.reason = Some(reason);
    }
}

pub(super) fn place(key: &str, id: u64, placed: &Placed) {
    if key.is_empty() {
        return;
    }
    let mut all = turns();
    if let Some(turn) = all.get_mut(key) {
        if turn.id == id {
            if let Some(prev) = turn.placed.as_ref() {
                // `leave_free` already said where the turn came from.
                let told = turn.from.is_some() && prev.reason.is_some_and(Reason::is_left_free);
                if prev.lane != placed.lane && !told {
                    turn.from = Some(prev.lane);
                }
            }
            turn.placed = Some(placed.clone());
            turn.at = Turn::tick();
            return;
        }
        if turn.outcome == Outcome::Pending {
            return;
        }
    }
    if all.len() >= TURNS_KEPT && !all.contains_key(key) {
        evict_one(&mut all);
    }
    all.insert(
        key.to_string(),
        Turn {
            id,
            placed: Some(placed.clone()),
            from: None,
            saved: Saved::default(),
            outcome: Outcome::Untracked,
            at: Turn::tick(),
        },
    );
}

/// The lane a finished call ran in.
pub(super) fn lane_of(provider: &str, model: &str) -> Lane {
    match super::frontier_usage::lane_of(provider, model) {
        super::frontier_usage::Lane::Local => Lane::Local,
        super::frontier_usage::Lane::FreeCloud => Lane::FreeCloud,
        super::frontier_usage::Lane::Frontier => Lane::Frontier,
    }
}

/// Counts one finished call of the turn in `lane`: the lane that had the turn
/// before it moved there (told once), and what the turn saved so far. A paid call
/// after a cheaper one takes its tokens back off, never below nothing.
pub(super) fn settle(
    key: &str,
    id: u64,
    lane: Lane,
    ok: bool,
    tokens: (u64, u64),
    prices: Option<&Prices>,
) -> (Option<Lane>, Saved) {
    let mut all = turns();
    let Some(turn) = all.get_mut(key).filter(|t| t.id == id) else {
        return (None, Saved::default());
    };
    let (input, output) = tokens;
    let all_tokens = input + output;
    // Prices are USD cents per 100M tokens.
    let usd = prices
        .and_then(|p| p.rates_at(input))
        .map_or(0.0, |(prompt, _, completion)| {
            (input as f64 * prompt as f64 + output as f64 * completion as f64) / 1e10
        });
    let stood_in = turn.placed.as_ref().is_some_and(|p| p.instead_of.is_some());
    match lane {
        Lane::Local | Lane::FreeCloud if ok && turn.outcome != Outcome::Failed && stood_in => {
            turn.saved.tokens += all_tokens;
            turn.saved.usd += usd;
        }
        Lane::Frontier => {
            turn.saved.tokens = turn.saved.tokens.saturating_sub(all_tokens);
            turn.saved.usd = (turn.saved.usd - usd).max(0.0);
        }
        _ => {}
    }
    (turn.from.take(), turn.saved)
}

// ---- The setting --------------------------------------------------------------

/// "Use free cloud models to save cost". Missing means on.
pub const KEY: &str = "freeCloudSaves";
/// The one question about it was shown.
pub const ASKED_KEY: &str = "freeCloudAsked";

pub(crate) fn flag(config_dir: &Path, key: &str) -> Option<bool> {
    // An agent's own folder follows the app's setting.
    let app = nyx_core::agent_team::whose_home(config_dir).map(|(root, _)| root);
    let path = app.as_deref().unwrap_or(config_dir).join("app.json");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    saved.get(key).and_then(Value::as_bool)
}

pub fn enabled(config_dir: &Path) -> bool {
    flag(config_dir, KEY).unwrap_or(true)
}

/// Also answers the one question, so it isn't asked after the switch was used.
pub fn set_enabled(config_dir: &Path, on: bool) -> Result<(), String> {
    nyx_core::app_json::patch(config_dir, &[(KEY, json!(on)), (ASKED_KEY, json!(true))])
}

pub fn asked(config_dir: &Path) -> bool {
    flag(config_dir, ASKED_KEY).unwrap_or(false)
}

pub fn note_asked(config_dir: &Path) -> Result<(), String> {
    nyx_core::app_json::patch(config_dir, &[(ASKED_KEY, json!(true))])
}

#[cfg(test)]
#[path = "cost_aware_tests.rs"]
mod tests;
