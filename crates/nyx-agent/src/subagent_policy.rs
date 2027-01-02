//! Spawn policy (subagents card, A1 and A2): the model proposes a helper and
//! the harness decides. Helpers pay off for wide reading and for keeping big
//! output out of the chat; they cost several times the tokens and multiply
//! mistakes when they write in parallel. So a quick ask gets none, writers
//! that may touch the same files never run side by side in place, a finished
//! helper's work can be continued, and every decision is logged with its
//! rule id so evals can tune the numbers. How many helpers run at once and
//! how many tokens they spend is not capped.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::route::sizing::TaskSize;

/// A turn the router expects to take at most this many tool rounds is a quick
/// ask: the lead answers it in the turn, with no helper.
pub const QUICK_ROUNDS: u32 = 2;
/// A finished helper's work stays open to `continue` for the rest of its turn
/// and this many turns after.
pub const WARM_TURNS: u64 = 2;
/// Finished helpers kept open to `continue`, across chats.
const WARM_CAP: usize = 64;
/// Model turns an explore helper gets.
pub const EXPLORE_TURNS: u32 = 20;
/// `app.json` key configuring a smaller/faster model for read-only Explore helpers.
pub const EXPLORE_MODEL_KEY: &str = "exploreModel";
/// Read-only search tools allowed for an Explore helper (never edit or shell write tools).
pub const EXPLORE_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "glob",
    "repo_map",
    "code_explore",
    "lsp",
];

/// Strict read-only tool set for Explore helpers (no edits or shell writes).
pub fn explore_tool_set() -> crate::tools::ToolSet {
    crate::tools::ToolSet::only_strict(EXPLORE_TOOLS.iter().copied())
}

/// Enforce that `tool_name` is permitted under the Explore helper's read-only policy.
pub fn enforce_explore_readonly(tool_name: &str) -> Result<(), String> {
    if EXPLORE_TOOLS.contains(&tool_name) {
        Ok(())
    } else {
        Err(crate::gate::readonly_refusal(tool_name))
    }
}

/// Choose the smaller/faster model configured for Explore helpers in `app.json`,
/// falling back to `main_model` when none is configured.
pub fn explore_model_for(config_dir: &Path, main_model: &str) -> String {
    setting(config_dir, EXPLORE_MODEL_KEY).unwrap_or_else(|| main_model.to_string())
}

/// `app.json` key naming the model every helper runs on, Dynamic on or off.
pub const WORKER_MODEL_KEY: &str = "workerModel";
/// The lowest catalog skill score (0-100) for the helper's kind of work
/// that makes an on-device model a capable worker.
pub const WORKER_MIN_SKILL: u8 = 60;

fn setting(config_dir: &Path, key: &str) -> Option<String> {
    nyx_core::app_json::read(config_dir)
        .ok()?
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
thread_local! {
    /// Tests only: what [`device_ready`] answers on this thread.
    pub(crate) static DEVICE_READY: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// The device can run a helper's model now.
pub fn device_ready() -> bool {
    #[cfg(test)]
    if let Some(ready) = DEVICE_READY.with(std::cell::Cell::get) {
        return ready;
    }
    crate::route::local::available()
}

/// What a helper's model is picked from.
pub struct WorkerAsk<'a> {
    /// The model the lead turn runs on.
    pub parent: &'a str,
    /// A read-only Explore helper (not a review), which reads `exploreModel` first.
    pub explore: bool,
    /// The helper's work is code (a Code session), not chat.
    pub code: bool,
    /// The Dynamic switch.
    pub dynamic: bool,
    /// The device can run a model now (Local AI on and installed, not paused
    /// for a game or low battery).
    pub device_ready: bool,
    /// Local only or offline: an online model is never picked.
    pub local_only: bool,
    /// The on-device model loaded now, by catalog id.
    pub loaded: Option<&'a str>,
    /// Models and providers the user said not to use.
    pub bench: &'a crate::route::user_bench::UserBench,
    /// A work order's starting rung; `None` for a helper sent a plain prompt.
    pub rung: Option<Rung>,
}

/// Where a work order's helper runs (worker tier routing): the worker
/// model, the worker model one effort rung up, then the lead's own model.
/// A failed check climbs one rung and runs the order again; there is no
/// fourth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rung {
    Worker,
    WorkerHigh,
    Lead,
}

/// Rungs on the ladder.
pub const RUNGS: u8 = 3;

impl Rung {
    /// `tier: strong` starts on the lead; an inherited tier starts a large
    /// order one effort up; everything else starts on the worker.
    pub fn start(order: &crate::work_order::WorkOrder) -> Self {
        use crate::work_order::{Size, Tier};
        match (order.tier, order.size) {
            (Tier::Strong, _) => Self::Lead,
            (Tier::Inherit, Size::Large) => Self::WorkerHigh,
            _ => Self::Worker,
        }
    }

    /// The rung a failed check climbs to; `None` past the lead.
    pub fn next(self) -> Option<Self> {
        match self {
            Self::Worker => Some(Self::WorkerHigh),
            Self::WorkerHigh => Some(Self::Lead),
            Self::Lead => None,
        }
    }

    /// 1 to [`RUNGS`], for the helper's row.
    pub fn number(self) -> u8 {
        match self {
            Self::Worker => 1,
            Self::WorkerHigh => 2,
            Self::Lead => 3,
        }
    }

    /// The rule a climb to this rung logs.
    pub fn rule(self) -> &'static str {
        match self {
            Self::Worker => "rung:worker",
            Self::WorkerHigh => "rung:worker_high",
            Self::Lead => "rung:lead",
        }
    }
}

/// The effort the worker-high rung holds its steps at: the first effort on
/// the model's menu one rung or more above the one the worker last ran at
/// (high when unknown), else the menu's top. A model that takes no effort
/// has none, and the rung is a plain retry.
pub fn effort_up(last: Option<&str>, menu: &[String]) -> Option<&'static str> {
    use nyx_core::model_registry::EFFORT_LADDER;
    let target = last
        .and_then(|e| EFFORT_LADDER.iter().position(|x| *x == e.trim()))
        .map_or(4, |i| (i + 1).min(EFFORT_LADDER.len() - 1));
    let listed = |e: &&&str| menu.iter().any(|m| m == **e);
    EFFORT_LADDER[target..]
        .iter()
        .find(listed)
        .or_else(|| EFFORT_LADDER.iter().rev().find(listed))
        .copied()
}

/// The efforts `model` takes, as the router reads them: its listing's menu,
/// else low and high for a family that takes one, else none.
pub fn effort_menu(
    reg: &nyx_core::model_registry::Registry,
    profiles: &BTreeMap<String, nyx_core::model_registry::profile::ModelProfile>,
    model: &str,
) -> Vec<String> {
    if model.to_ascii_lowercase().contains("non-reasoning") {
        return Vec::new();
    }
    profiles
        .get(model)
        .and_then(|p| p.metadata.efforts.clone())
        .or_else(|| reg.get(model).and_then(|r| r.meta.efforts.clone()))
        .unwrap_or_else(|| {
            if nyx_core::accepts_reasoning_effort(model) {
                vec!["low".into(), "high".into()]
            } else {
                Vec::new()
            }
        })
}

/// The model a helper runs on and the rule that chose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPick {
    pub model: String,
    pub rule: &'static str,
}

/// Pick a helper's model: `exploreModel` for an Explore helper, the lead's
/// own model for a `tier: strong` order, then `workerModel`, then (Dynamic
/// on, an online lead and the device ready) the most capable on-device model
/// for the helper's work, then (Dynamic on, a work order and an online lead)
/// the cheapest online model that does the work, else the lead's own model.
/// A setting is skipped when it names a model the user benched, an online
/// model under local only, or an on-device model that can't run now.
pub fn worker_model(
    config_dir: &Path,
    ask: &WorkerAsk<'_>,
    reg: &nyx_core::model_registry::Registry,
    profiles: &BTreeMap<String, nyx_core::model_registry::profile::ModelProfile>,
) -> WorkerPick {
    use crate::route::local::{is_local, is_local_model};
    let runs = |m: &str| {
        if ask.bench.matches_model(m) {
            return false;
        }
        if !is_local_model(reg, m) {
            return !ask.local_only;
        }
        ask.device_ready
            && !ask.bench.blocks_local()
            && (is_local(m) || reg.get(m).is_some_and(live_on_device))
    };
    let pick = |model: String, rule| WorkerPick { model, rule };
    if ask.explore
        && let Some(m) = setting(config_dir, EXPLORE_MODEL_KEY).filter(|m| runs(m))
    {
        return pick(m, "worker:explore_model");
    }
    if ask.rung == Some(Rung::Lead) {
        // Local lead → escalate a heavy (strong/Lead) subtask online when
        // online is usable. An online lead keeps strong work on itself.
        if ask.dynamic
            && !ask.local_only
            && is_local_model(reg, ask.parent)
            && let Some(m) = strong_online(reg, ask)
        {
            return pick(m, "worker:online_escalate");
        }
        return pick(ask.parent.to_string(), "worker:strong");
    }
    if let Some(m) = setting(config_dir, WORKER_MODEL_KEY).filter(|m| runs(m)) {
        return pick(m, "worker:setting");
    }
    // Online lead → eligible local worker (Dynamic on, device ready).
    if ask.dynamic
        && ask.device_ready
        && !ask.bench.blocks_local()
        && !is_local_model(reg, ask.parent)
        && let Some(m) = capable_local(reg, profiles, ask)
    {
        return pick(m, "worker:capable_local");
    }
    if ask.dynamic
        && ask.rung.is_some()
        && !ask.local_only
        && !is_local_model(reg, ask.parent)
        && let Some(m) = cheap_online(reg, ask).filter(|m| m != ask.parent)
    {
        return pick(m, "worker:cheap");
    }
    pick(ask.parent.to_string(), "worker:parent")
}

/// The online model the router ranks first for `attn`: live, in Auto's
/// own pool, from the built-in catalog (a provider needs its own grant), not
/// benched.
fn pick_online(
    reg: &nyx_core::model_registry::Registry,
    ask: &WorkerAsk<'_>,
    attn: crate::route::attention::Attention,
) -> Option<String> {
    use crate::route::attention::rank_models;
    use crate::route::local::is_local_model;
    use nyx_core::model_registry::ModelState;
    let online: Vec<&str> = reg
        .models
        .iter()
        .filter(|(id, r)| {
            matches!(r.state, ModelState::Live | ModelState::Degraded)
                && !is_local_model(reg, id)
                && !crate::route::policy::is_new_provider(reg, id)
                && crate::route::in_auto_pool(reg, id)
                && !crate::route::is_multi_agent(id)
                && !ask.bench.matches_model(id)
        })
        .map(|(id, _)| id.as_str())
        .collect();
    rank_models(
        attn,
        crate::route::boundary::HELPER_CLASS,
        &online,
        &crate::route::table::RoutingTable::default(),
        reg,
        ask.parent,
        0,
    )
    .into_iter()
    .next()
}

/// Cheapest online model that does helper work (DeEscalate).
fn cheap_online(reg: &nyx_core::model_registry::Registry, ask: &WorkerAsk<'_>) -> Option<String> {
    pick_online(reg, ask, crate::route::attention::Attention::DeEscalate)
}

/// Strongest online model for a local lead's heavy/Lead escalation.
fn strong_online(reg: &nyx_core::model_registry::Registry, ask: &WorkerAsk<'_>) -> Option<String> {
    pick_online(reg, ask, crate::route::attention::Attention::Escalate)
}

fn live_on_device(r: &nyx_core::model_registry::ModelRecord) -> bool {
    use nyx_core::model_registry::{ModelState, SourceKind};
    r.sources.contains(&SourceKind::Local)
        && matches!(r.state, ModelState::Live | ModelState::Degraded)
}

/// The on-device model best at the helper's work: listed and live, fits the
/// surface (a coder for code), calls tools natively, isn't benched, and
/// scores at least [`WORKER_MIN_SKILL`] for code or chat. A model with no
/// known score is never picked. The loaded model wins a tie on score, so a
/// helper swaps nothing in when the model already running can do the work.
fn capable_local(
    reg: &nyx_core::model_registry::Registry,
    profiles: &BTreeMap<String, nyx_core::model_registry::profile::ModelProfile>,
    ask: &WorkerAsk<'_>,
) -> Option<String> {
    use crate::route::local::{is_local, local_capability_rank, native_tool_support};
    use crate::route::local_ladder::{fits_surface, LocalSurface};
    let surface = if ask.code {
        LocalSurface::Code
    } else {
        LocalSurface::Chat
    };
    reg.models
        .iter()
        .filter(|(id, r)| {
            !is_local(id)
                && live_on_device(r)
                && fits_surface(surface, id)
                && !ask.bench.matches_model(id)
                && native_tool_support(profiles.get(id.as_str()), Some(&r.meta))
        })
        .filter_map(|(id, r)| {
            let caps = &r.meta.card.caps;
            let skill = if ask.code { caps.code } else { caps.chat }?;
            (skill >= WORKER_MIN_SKILL).then_some((id, r, skill))
        })
        .max_by(|(a, ra, sa), (b, rb, sb)| {
            sa.cmp(sb)
                .then_with(|| {
                    (ask.loaded == Some(a.as_str())).cmp(&(ask.loaded == Some(b.as_str())))
                })
                .then_with(|| {
                    local_capability_rank(a, profiles.get(a.as_str()), Some(&ra.meta)).cmp(
                        &local_capability_rank(b, profiles.get(b.as_str()), Some(&rb.meta)),
                    )
                })
                .then_with(|| b.cmp(a))
        })
        .map(|(id, _, _)| id.clone())
}
/// Model turns a general helper gets.
pub const GENERAL_TURNS: u32 = 40;
/// How long a foreground explore helper may run before it hands back what it has.
pub const EXPLORE_WALL: Duration = Duration::from_secs(5 * 60);
/// How long a foreground general helper may run before it hands back what it has.
pub const GENERAL_WALL: Duration = Duration::from_secs(15 * 60);

/// Helpers a turn of this size may start. An unsized turn gets a medium share.
pub fn turn_cap(size: Option<TaskSize>) -> u32 {
    match size {
        Some(TaskSize::Tiny) => 0,
        Some(TaskSize::Short) => 1,
        Some(TaskSize::Medium) | None => 4,
        Some(TaskSize::Long) => 10,
    }
}

/// Model turns a helper gets: its kind's cap, or the parent's when lower.
pub fn child_turns(parent_max: u32, explore: bool) -> u32 {
    let cap = if explore {
        EXPLORE_TURNS
    } else {
        GENERAL_TURNS
    };
    if parent_max == 0 {
        cap
    } else {
        parent_max.min(cap)
    }
}

/// How long a foreground helper may run.
pub fn wall(explore: bool) -> Duration {
    if explore {
        EXPLORE_WALL
    } else {
        GENERAL_WALL
    }
}

#[path = "subagent_budget.rs"]
mod budget;
pub(crate) use budget::{budget, Budget, Clock};

/// What the model asked for.
pub struct Ask<'a> {
    /// The root chat (a helper's helper counts against its chat).
    pub session: &'a str,
    pub explore: bool,
    pub background: bool,
    pub worktree: bool,
    /// The model running the parent turn.
    pub lead_model: &'a str,
    /// The helper's prompt: a running sibling with the same one is a duplicate.
    pub objective: &'a str,
    /// A message to one of the person's agents, which the person or an agent
    /// asked for by name rather than the model choosing to split the work.
    pub agent: bool,
    /// The files the helper's work order says it writes. `None` when it has
    /// no order: a prompt helper may write anywhere.
    pub writes: Option<&'a [String]>,
    /// The files the work order reads, which with `writes` make its target.
    pub reads: &'a [String],
    /// The chat routes local only: one writing helper at a time.
    pub local: bool,
    /// The work order continues this finished helper's task.
    pub continues: Option<&'a str>,
}

/// How the ask's writes meet a writing helper already running in the chat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Clash {
    #[default]
    None,
    /// Both name what they write and a file is in both, and they don't both
    /// work in their own worktree.
    Overlap,
    /// One side doesn't say what it writes and both would write in place.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow(&'static str),
    Refuse { rule: &'static str, text: String },
}

/// What the policy reads besides the ask: the turn's size and what already runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    pub size: Option<TaskSize>,
    pub spawned_this_turn: u32,
    pub tokens_this_turn: u64,
    pub running_here: usize,
    /// The tool rounds the router expects the turn to take, when it sized it.
    pub rounds: Option<u32>,
    /// Background helpers that write (in place or in a worktree) running in
    /// this chat. A foreground helper pauses whoever started it, so only
    /// background ones write alongside other work.
    pub writers_running: usize,
    /// How the ask's writes meet those writers'.
    pub clash: Clash,
    pub running_in_app: usize,
    /// A helper with the same objective already runs in this chat.
    pub duplicate_running: bool,
    /// A running helper's work order has the same target as the ask's.
    pub same_target_running: bool,
    /// The task the ask continues finished recently enough to reopen.
    pub warm: bool,
    /// A project chat's review helper, or a helper the person's own message
    /// asked for ([`asks_for_helper`]).
    pub requested: bool,
}

/// The rule that keeps an on-device lead's work inline.
pub const LEAD_ON_DEVICE: &str = "lead-on-device";

const ASK_VERBS: &[&str] = &[
    "use", "using", "utilize", "spawn", "start", "launch", "run", "create", "kick", "spin", "fire",
    "dispatch", "send", "have", "let", "ask", "get", "give", "hand", "delegate", "assign",
    "employ", "deploy", "with", "via", "through", "by", "to", "in", "across", "between", "among",
];
/// Words after `helper` or `agent` that make it a piece of code.
const CODE_NOUNS: &[&str] = &[
    "function",
    "functions",
    "func",
    "fn",
    "method",
    "methods",
    "class",
    "classes",
    "module",
    "modules",
    "file",
    "files",
    "struct",
    "type",
    "types",
    "trait",
    "interface",
    "component",
    "components",
    "macro",
    "library",
    "lib",
    "package",
    "crate",
    "util",
    "utils",
    "object",
    "string",
    "header",
    "id",
    "loop",
    "table",
    "endpoint",
    "config",
    "test",
    "tests",
    "code",
    "impl",
    "api",
    "sdk",
    "framework",
    "directory",
    "folder",
];
/// Words before `agent` that name something other than a helper.
const OTHER_AGENTS: &[&str] = &[
    "user",
    "ssh",
    "gpg",
    "nyx",
    "travel",
    "support",
    "secret",
    "real",
    "estate",
    "free",
    "insurance",
    "build",
    "monitoring",
    "release",
];
const NEGATIONS: &[&str] = &[
    "no", "not", "don't", "dont", "never", "without", "avoid", "skip", "stop", "nor", "neither",
    "instead", "zero",
];

/// Whether the person's own words ask for a helper: "use a subagent to…",
/// "spawn three helpers", "delegate this". A mention that is negated, or
/// that names a piece of code ("use the helper function"), asks for none.
pub fn asks_for_helper(text: &str) -> bool {
    let lower = text.to_lowercase().replace('\u{2019}', "'");
    lower
        .replace(". ", "\n")
        .split(['!', '?', ';', '\n', ','])
        .any(|clause| {
            let mut words: Vec<&str> = Vec::new();
            for raw in clause.split_whitespace() {
                let word = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-');
                let word = word.strip_suffix("'s").unwrap_or(word);
                match word {
                    "sub-agent" => words.push("subagent"),
                    "sub-agents" => words.push("subagents"),
                    "agent" if words.last() == Some(&"sub") => {
                        words.pop();
                        words.push("subagent");
                    }
                    "agents" if words.last() == Some(&"sub") => {
                        words.pop();
                        words.push("subagents");
                    }
                    "" => {}
                    _ => words.push(word),
                }
            }
            words.iter().enumerate().any(|(at, word)| {
                let before = &words[at.saturating_sub(5)..at];
                let prev = before.last().copied().unwrap_or("");
                let next = words.get(at + 1).copied().unwrap_or("");
                if before.iter().any(|w| NEGATIONS.contains(w)) {
                    return false;
                }
                let asked = before.iter().any(|w| ASK_VERBS.contains(w));
                match *word {
                    "subagent" | "subagents" => {
                        !CODE_NOUNS.contains(&next) && (asked || at == 0 || next == "please")
                    }
                    "helper" | "helpers" => {
                        asked
                            && !CODE_NOUNS.contains(&next)
                            && !matches!(prev, "the" | "this" | "that" | "existing" | "my" | "our")
                    }
                    "agent" | "agents" => {
                        asked
                            && !CODE_NOUNS.contains(&next)
                            && !OTHER_AGENTS.contains(&prev)
                            && !matches!(prev, "the" | "this" | "that" | "existing" | "my" | "our")
                    }
                    "delegate" | "delegating" => {
                        at == 0
                            || matches!(prev, "please" | "and" | "then" | "just" | "you" | "can")
                            || matches!(next, "this" | "that" | "it" | "to")
                    }
                    _ => false,
                }
            })
        })
}

/// A quick ask: a tiny turn, or a short one the router expects to take at
/// most [`QUICK_ROUNDS`] tool rounds. Medium and long turns are never quick:
/// every turn that offers tools expects a couple of rounds.
fn quick(facts: &Facts) -> bool {
    match facts.size {
        Some(TaskSize::Tiny) => true,
        Some(TaskSize::Short) => facts.rounds.is_some_and(|rounds| rounds <= QUICK_ROUNDS),
        _ => false,
    }
}

/// Whether a lead on `lead_model` may start helpers at all.
///
/// Online leads always may. On-device leads may escalate Long (heavy)
/// subtasks online when the chat is not local-only. Light asks and
/// local-only chats stay inline, matching [`decide`].
pub fn lead_delegates(lead_model: &str, local_only: bool, long: bool) -> bool {
    if crate::route::local::is_local(lead_model) {
        long && !local_only
    } else {
        true
    }
}

/// The decision itself. Pure, so every rule has a test.
pub fn decide(ask: &Ask<'_>, facts: &Facts) -> Verdict {
    let refuse = |rule: &'static str, text: &str| Verdict::Refuse {
        rule,
        text: text.to_string(),
    };
    // A local lead keeps light work inline, but may escalate a Long (heavy)
    // subtask online when the chat is not local-only (`ask.local`).
    if crate::route::local::is_local(ask.lead_model)
        && !lead_delegates(
            ask.lead_model,
            ask.local,
            facts.size == Some(TaskSize::Long),
        )
    {
        return refuse(
            LEAD_ON_DEVICE,
            "Helpers don't run under an on-device lead model. Do this step yourself.",
        );
    }
    // An agent message isn't the model choosing to split its own work, nor
    // is a review or a helper the person asked for, and a warm continue goes
    // on with work already split, so a small turn doesn't refuse any of
    // them: each gets at least a medium turn's helpers, and a long turn
    // keeps its own cap.
    let exempt = ask.agent || facts.warm || facts.requested;
    let size = if exempt { None } else { facts.size };
    let cap = if exempt {
        turn_cap(facts.size).max(turn_cap(None))
    } else {
        turn_cap(size)
    };
    if !exempt && (cap == 0 || quick(facts)) {
        return refuse(
            "deleg:quick_inline",
            "This is a quick ask. Answer it yourself in this turn instead of starting a helper.",
        );
    }
    if size == Some(TaskSize::Short) && !ask.explore {
        return refuse(
            "short-turn-general",
            "This is a short task. Do it yourself; a short task gets at most one explore helper, \
             for wide reading.",
        );
    }
    if facts.spawned_this_turn >= cap {
        return Verdict::Refuse {
            rule: "turn-cap",
            text: format!(
                "This turn already started {cap} helper{}, its limit. Use their results or do \
                 the rest yourself.",
                if cap == 1 { "" } else { "s" }
            ),
        };
    }
    if facts.duplicate_running {
        return refuse(
            "duplicate",
            "A helper with this same task is already running in this chat. Wait for its \
             result instead of starting another.",
        );
    }
    if !ask.explore && ask.local && facts.writers_running > 0 {
        return refuse(
            "deleg:local_writer",
            "This chat runs on this device only, where one helper writes at a time. Wait for \
             the writing helper to finish, or use an explore helper to read.",
        );
    }
    match if ask.explore {
        Clash::None
    } else {
        facts.clash
    } {
        Clash::Overlap => {
            return refuse(
                "deleg:overlap",
                "A running helper writes some of the same files. Send both changes as one \
                 work order, wait for it to finish, or give both helpers isolation worktree.",
            )
        }
        Clash::Unknown if !ask.worktree => {
            return refuse(
                "one-writer",
                "Another helper may be changing files here, and writes stay one at a time. \
                 Wait for it, use an explore helper to read, or give this helper isolation \
                 worktree.",
            )
        }
        _ => {}
    }
    if facts.warm {
        return Verdict::Allow("deleg:continue");
    }
    if ask.continues.is_some() {
        return Verdict::Allow("deleg:continue_cold");
    }
    if facts.same_target_running {
        return Verdict::Allow("deleg:bundle_hint");
    }
    if crate::route::local::is_local(ask.lead_model) {
        return Verdict::Allow("lead-local-escalate-online");
    }
    Verdict::Allow(match (ask.explore, ask.worktree, ask.background) {
        (true, _, false) => "explore",
        (true, _, true) => "explore-background",
        (false, true, _) => "general-worktree",
        (false, false, false) => "general",
        (false, false, true) => "general-background",
    })
}

struct Running {
    number: u64,
    /// It may write, in the background (in place or in its worktree).
    writer: bool,
    worktree: bool,
    /// What its work order writes, normalized. `None`: it may write anywhere.
    writes: Option<Vec<String>>,
    /// Its work order's writes and reads, normalized and sorted.
    target: Option<Vec<String>>,
    objective: String,
}

/// A path as a work order names it, compared with others: no leading `./`,
/// no trailing `/`, forward slashes. The project root is the empty path.
fn norm_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let mut path = path.as_str();
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    let path = path.trim_end_matches('/');
    if path == "." {
        String::new()
    } else {
        path.to_string()
    }
}

/// Two paths overlap when they are the same or one is a folder holding the other.
fn overlaps(a: &str, b: &str) -> bool {
    let within = |inner: &str, outer: &str| {
        outer.is_empty()
            || inner == outer
            || inner
                .strip_prefix(outer)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    within(a, b) || within(b, a)
}

fn norm_paths(paths: &[String]) -> Vec<String> {
    let mut out: Vec<String> = paths.iter().map(|p| norm_path(p)).collect();
    out.sort();
    out.dedup();
    out
}

/// What the ask's writes mean next to the chat's running writers.
fn clash(ask: &Ask<'_>, running: &[Running], after: &[u64]) -> Clash {
    if ask.explore {
        return Clash::None;
    }
    let mine = ask.writes.map(norm_paths);
    let mut out = Clash::None;
    for run in running
        .iter()
        .filter(|run| run.writer && !after.contains(&run.number))
    {
        match (&mine, &run.writes) {
            (Some(mine), Some(theirs)) => {
                let shared = mine.iter().any(|a| theirs.iter().any(|b| overlaps(a, b)));
                if shared && !(ask.worktree && run.worktree) {
                    return Clash::Overlap;
                }
            }
            _ if !ask.worktree && !run.worktree => out = Clash::Unknown,
            _ => {}
        }
    }
    out
}

/// A work order's target: what it writes and reads, normalized and sorted.
/// `None` without an order or when it names nothing.
fn target_of(ask: &Ask<'_>) -> Option<Vec<String>> {
    let writes = ask.writes?;
    let mut all = norm_paths(writes);
    all.extend(norm_paths(ask.reads));
    all.sort();
    all.dedup();
    (!all.is_empty()).then_some(all)
}

#[derive(Default)]
struct Chat {
    turn: u64,
    spawned: u32,
    tokens: u64,
    running: Vec<Running>,
}

static CHATS: Mutex<BTreeMap<String, Chat>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Chats remembered; a full map keeps only the ones with helpers running.
const CHATS_CAP: usize = 256;

/// A running helper's place in the policy's counts. Dropping it frees the place.
pub struct Ticket {
    session: String,
    turn: u64,
    number: u64,
    note: Option<&'static str>,
    resume: Option<String>,
}

/// What the spawn result tells the model when another running helper has the
/// same target.
pub const BUNDLE_NOTE: &str = "Another running helper has this same target. Coupled asks on one \
     target go faster as one work order: next time, send them together.";

impl Ticket {
    /// This place's number, for a later ask that waits on it.
    pub(crate) fn number(&self) -> u64 {
        self.number
    }

    /// A line for the model to read with the spawn's result.
    pub fn note(&self) -> Option<&'static str> {
        self.note
    }

    /// The compacted context of the finished task this helper continues.
    pub fn take_resume(&mut self) -> Option<String> {
        self.resume.take()
    }

    /// What the helper used, counted against the turn that started it.
    pub fn spent(&self, tokens: u64) {
        let mut chats = CHATS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(chat) = chats.get_mut(&self.session) {
            if chat.turn == self.turn {
                chat.tokens = chat.tokens.saturating_add(tokens);
            }
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut chats = CHATS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(chat) = chats.get_mut(&self.session) {
            chat.running.retain(|run| run.number != self.number);
        }
    }
}

/// Decides the ask against the chat's live counts; on allow, takes a place
/// and returns its ticket. Either way the decision is logged.
pub fn admit(ask: &Ask<'_>) -> Result<Ticket, String> {
    admit_with(ask, false).map_err(|(_, text)| text)
}

/// [`admit`] for an ask that may be [`Facts::requested`]. A refusal comes
/// with its rule id.
pub fn admit_with(ask: &Ask<'_>, requested: bool) -> Result<Ticket, (&'static str, String)> {
    admit_after(ask, requested, &[])
}

/// [`admit_with`] for an ask that starts only once the helpers holding the
/// tickets numbered `after` have ended, so their writes never clash with its.
pub(crate) fn admit_after(
    ask: &Ask<'_>,
    requested: bool,
    after: &[u64],
) -> Result<Ticket, (&'static str, String)> {
    // A lead's turn is the host's own count, with a long turn's share.
    let latest = sized(ask.session);
    let sized = match crate::lead::lead_turn(ask.session) {
        Some(turn) => Some((turn, TaskSize::Long, None)),
        None => latest.map(|seen| (seen.turn, seen.size, Some(seen.rounds))),
    };
    let turn = sized.map_or(0, |(turn, ..)| turn);
    let resume = ask
        .continues
        .and_then(|task| warm_context(ask.session, task));
    let mut chats = CHATS.lock().unwrap_or_else(|e| e.into_inner());
    if chats.len() >= CHATS_CAP && !chats.contains_key(ask.session) {
        chats.retain(|_, chat| !chat.running.is_empty());
    }
    let running_in_app = chats.values().map(|chat| chat.running.len()).sum();
    let chat = chats.entry(ask.session.to_string()).or_default();
    if chat.turn != turn {
        chat.turn = turn;
        chat.spawned = 0;
        chat.tokens = 0;
    }
    let target = target_of(ask);
    let facts = Facts {
        size: sized.map(|(_, size, _)| size),
        rounds: sized.and_then(|(.., rounds)| rounds),
        spawned_this_turn: chat.spawned,
        tokens_this_turn: chat.tokens,
        running_here: chat.running.len(),
        writers_running: chat
            .running
            .iter()
            .filter(|run| run.writer && !after.contains(&run.number))
            .count(),
        clash: clash(ask, &chat.running, after),
        running_in_app,
        duplicate_running: chat
            .running
            .iter()
            .any(|run| run.objective == objective_key(ask.objective)),
        same_target_running: target.is_some()
            && chat
                .running
                .iter()
                .any(|run| run.target == target && !after.contains(&run.number)),
        warm: resume.is_some(),
        requested,
    };
    let verdict = decide(ask, &facts);
    log(ask, &facts, &verdict);
    match verdict {
        Verdict::Refuse { rule, text } => Err((rule, text)),
        Verdict::Allow(rule) => {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            chat.spawned += 1;
            chat.running.push(Running {
                number,
                writer: ask.background && !ask.explore,
                worktree: ask.worktree,
                writes: ask.writes.map(norm_paths),
                target,
                objective: objective_key(ask.objective),
            });
            Ok(Ticket {
                session: ask.session.to_string(),
                turn,
                number,
                note: (rule == "deleg:bundle_hint").then_some(BUNDLE_NOTE),
                resume,
            })
        }
    }
}

/// A finished helper's work, kept so a later work order can `continue` it.
struct Warm {
    /// The chat's turn when the helper finished.
    ordinal: u64,
    /// Its messages, compacted.
    digest: String,
}

static WARM: Mutex<BTreeMap<(String, String), Warm>> = Mutex::new(BTreeMap::new());

/// The chat's turn count from the router, 0 before it sized one.
fn ordinal(session: &str) -> u64 {
    sized(session).map_or(0, |seen| seen.ordinal)
}

/// Keeps finished helper `task`'s messages, compacted, for a `continue` in
/// `session` this turn or the next [`WARM_TURNS`]. `earlier` is the
/// compacted work it itself continued, which stays in front.
pub fn keep_warm(session: &str, task: &str, earlier: Option<&str>, own: &[crate::InputItem]) {
    let mut digest = crate::compact::fallback_digest(own);
    if let Some(earlier) = earlier.filter(|e| !e.trim().is_empty()) {
        digest = format!("{earlier}\n{digest}");
    }
    let max = crate::compact::FALLBACK_DIGEST_MAX_CHARS;
    if digest.chars().count() > max {
        let skip = digest.chars().count() - max;
        digest = digest.chars().skip(skip).collect();
    }
    if digest.trim().is_empty() {
        return;
    }
    let now = ordinal(session);
    let mut warm = WARM.lock().unwrap_or_else(|e| e.into_inner());
    warm.retain(|(chat, _), kept| ordinal(chat) <= kept.ordinal + WARM_TURNS);
    if warm.len() >= WARM_CAP {
        if let Some(oldest) = warm
            .iter()
            .min_by_key(|(_, kept)| kept.ordinal)
            .map(|(key, _)| key.clone())
        {
            warm.remove(&oldest);
        }
    }
    warm.insert(
        (session.to_string(), task.to_string()),
        Warm {
            ordinal: now,
            digest,
        },
    );
}

/// The compacted messages of finished helper `task` in `session`, while it
/// is still warm.
pub fn warm_context(session: &str, task: &str) -> Option<String> {
    let now = ordinal(session);
    let warm = WARM.lock().unwrap_or_else(|e| e.into_inner());
    warm.get(&(session.to_string(), task.trim().to_string()))
        .filter(|kept| now <= kept.ordinal + WARM_TURNS)
        .map(|kept| kept.digest.clone())
}

/// An objective with case and spacing folded, so a re-worded copy of a
/// running helper's prompt still counts as the same.
fn objective_key(text: &str) -> String {
    text.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// What the router saw of the chat's latest turn.
fn sized(session: &str) -> Option<crate::route::sizing::TurnSize> {
    let latest = crate::route::sizing::latest(session);
    #[cfg(test)]
    if let Some(size) = PINNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
    {
        return Some(crate::route::sizing::TurnSize {
            size: *size,
            rounds: u32::MAX,
            ..latest.unwrap_or(crate::route::sizing::TurnSize {
                turn: 0,
                size: *size,
                rounds: u32::MAX,
                ordinal: 0,
            })
        });
    }
    latest
}

/// Tests that drive helpers with short made-up prompts pin their chat's size.
#[cfg(test)]
static PINNED: Mutex<BTreeMap<String, TaskSize>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
pub fn pin_size(session: &str, size: TaskSize) {
    PINNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(session.to_string(), size);
}

/// The spawn log keeps about this much before it starts over.
const LOG_BYTES: u64 = 512 * 1024;

/// Appends one line to `<config>/subagents/spawns.jsonl`: the rule, what was
/// asked and the counts. No prompt text. Never fails the spawn.
fn log(ask: &Ask<'_>, facts: &Facts, verdict: &Verdict) {
    // This crate's tests drive made-up chats: only a pinned scratch config logs.
    if cfg!(test) && !crate::perm::config_pinned() {
        return;
    }
    let (allowed, rule) = match verdict {
        Verdict::Allow(rule) => (true, *rule),
        Verdict::Refuse { rule, .. } => (false, *rule),
    };
    let line = serde_json::json!({
        "ts_ms": nyx_core::now_ms(),
        "session": ask.session,
        "allowed": allowed,
        "rule": rule,
        "explore": ask.explore,
        "background": ask.background,
        "worktree": ask.worktree,
        "size": facts.size.map(|size| format!("{size:?}").to_ascii_lowercase()),
        "spawned_this_turn": facts.spawned_this_turn,
        "tokens_this_turn": facts.tokens_this_turn,
        "running_here": facts.running_here,
        "running_in_app": facts.running_in_app,
        "rounds": facts.rounds,
        "continue": ask.continues.is_some(),
        "requested": facts.requested,
    });
    let _ = append(&crate::perm::config_dir().join("subagents"), &line);
}

/// Appends the helper's model and the rule that picked it to the spawn log.
pub fn log_worker(session: &str, pick: &WorkerPick) {
    if cfg!(test) && !crate::perm::config_pinned() {
        return;
    }
    let line = serde_json::json!({
        "ts_ms": nyx_core::now_ms(),
        "session": session,
        "worker_model": pick.model,
        "worker_rule": pick.rule,
    });
    let _ = append(&crate::perm::config_dir().join("subagents"), &line);
}

fn append(dir: &Path, line: &serde_json::Value) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("spawns.jsonl");
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > LOG_BYTES) {
        let _ = std::fs::rename(&path, dir.join("spawns.old.jsonl"));
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{line}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(explore: bool) -> Ask<'static> {
        Ask {
            session: "chat",
            explore,
            background: false,
            worktree: false,
            lead_model: "grok-4.7",
            objective: "read the router",
            agent: false,
            writes: None,
            reads: &[],
            local: false,
            continues: None,
        }
    }

    fn facts(size: TaskSize) -> Facts {
        Facts {
            size: Some(size),
            ..Facts::default()
        }
    }

    fn rule(verdict: Verdict) -> &'static str {
        match verdict {
            Verdict::Allow(rule) | Verdict::Refuse { rule, .. } => rule,
        }
    }

    #[test]
    fn small_and_short_turns_mostly_do_the_work_themselves() {
        assert_eq!(
            rule(decide(&ask(true), &facts(TaskSize::Tiny))),
            "deleg:quick_inline"
        );
        assert_eq!(
            rule(decide(&ask(false), &facts(TaskSize::Short))),
            "short-turn-general"
        );
        assert_eq!(rule(decide(&ask(true), &facts(TaskSize::Short))), "explore");
        let one_done = Facts {
            spawned_this_turn: 1,
            ..facts(TaskSize::Short)
        };
        assert_eq!(rule(decide(&ask(true), &one_done)), "turn-cap");
    }

    #[test]
    fn an_agent_message_is_not_held_to_the_turns_size() {
        let agent = Ask {
            agent: true,
            ..ask(false)
        };
        for size in [TaskSize::Tiny, TaskSize::Short, TaskSize::Long] {
            assert_eq!(rule(decide(&agent, &facts(size))), "general", "{size:?}");
        }
        let four_sent = Facts {
            spawned_this_turn: 4,
            ..facts(TaskSize::Tiny)
        };
        assert_eq!(rule(decide(&agent, &four_sent)), "turn-cap");
        let long_four = Facts {
            spawned_this_turn: 4,
            ..facts(TaskSize::Long)
        };
        assert_eq!(rule(decide(&agent, &long_four)), "general");
        let long_ten = Facts {
            spawned_this_turn: 10,
            ..facts(TaskSize::Long)
        };
        assert_eq!(rule(decide(&agent, &long_ten)), "turn-cap");
        let local = Ask {
            lead_model: "local:gemma-26b",
            ..agent
        };
        // A Long ask under a local lead escalates online; light sizes stay inline.
        assert_eq!(
            rule(decide(&local, &facts(TaskSize::Long))),
            "lead-local-escalate-online"
        );
        assert_eq!(
            rule(decide(&local, &facts(TaskSize::Tiny))),
            "lead-on-device"
        );
    }

    #[test]
    fn an_on_device_lead_keeps_light_work_inline_and_escalates_long_online() {
        let local = Ask {
            lead_model: "local:gemma-26b",
            ..ask(true)
        };
        assert_eq!(
            rule(decide(&local, &facts(TaskSize::Medium))),
            "lead-on-device"
        );
        assert_eq!(
            rule(decide(&local, &facts(TaskSize::Long))),
            "lead-local-escalate-online"
        );
        let local_only = Ask {
            lead_model: "local:gemma-26b",
            local: true,
            ..ask(true)
        };
        assert_eq!(
            rule(decide(&local_only, &facts(TaskSize::Long))),
            "lead-on-device"
        );
    }

    #[test]
    fn a_local_lead_delegates_only_when_online_and_the_ask_is_long() {
        assert!(lead_delegates("grok-4.7", false, false));
        assert!(lead_delegates("grok-4.7", true, false));
        assert!(lead_delegates("local:gemma-26b", false, true));
        assert!(!lead_delegates("local:gemma-26b", true, true));
        assert!(!lead_delegates("local:gemma-26b", false, false));
        assert!(!lead_delegates("local:gemma-26b", true, false));
    }

    #[test]
    fn running_helpers_and_their_tokens_are_not_capped() {
        let busy = Facts {
            running_here: 12,
            running_in_app: 40,
            tokens_this_turn: 5_000_000,
            spawned_this_turn: 4,
            ..facts(TaskSize::Long)
        };
        assert_eq!(rule(decide(&ask(true), &busy)), "explore");
    }

    #[test]
    fn the_per_turn_spawn_count_still_stops_the_eleventh() {
        let ten = Facts {
            spawned_this_turn: 10,
            ..facts(TaskSize::Long)
        };
        assert_eq!(rule(decide(&ask(true), &ten)), "turn-cap");
        let medium = Facts {
            spawned_this_turn: 4,
            ..facts(TaskSize::Medium)
        };
        assert_eq!(rule(decide(&ask(true), &medium)), "turn-cap");
    }

    #[test]
    fn writes_stay_one_at_a_time_unless_isolated() {
        let writing = Facts {
            running_here: 1,
            writers_running: 1,
            clash: Clash::Unknown,
            ..facts(TaskSize::Long)
        };
        assert_eq!(rule(decide(&ask(false), &writing)), "one-writer");
        assert_eq!(rule(decide(&ask(true), &writing)), "explore");
        let isolated = Ask {
            worktree: true,
            ..ask(false)
        };
        assert_eq!(rule(decide(&isolated, &writing)), "general-worktree");
    }

    #[test]
    fn an_unsized_turn_gets_a_medium_share() {
        assert_eq!(turn_cap(None), 4);
        assert_eq!(rule(decide(&ask(false), &Facts::default())), "general");
        // A foreground writer doesn't block its own foreground helper.
        let session = "policy-nested-test";
        crate::route::sizing::note_latest(session, 5, TaskSize::Medium, 10);
        let nested = Ask {
            session,
            ..ask(false)
        };
        let outer = admit(&nested).expect("outer helper");
        let inner = Ask {
            objective: "check one file",
            ..nested
        };
        assert!(admit(&inner).is_ok());
        drop(outer);
    }

    #[test]
    fn helper_turns_and_time_follow_their_kind() {
        assert_eq!(child_turns(0, true), 20);
        assert_eq!(child_turns(0, false), 40);
        assert_eq!(child_turns(12, false), 12);
        assert_eq!(child_turns(90, true), 20);
        assert_eq!(wall(true), Duration::from_secs(300));
        assert_eq!(wall(false), Duration::from_secs(900));
    }

    #[test]
    fn admit_counts_running_helpers_and_frees_them_on_drop() {
        let session = "policy-admit-test";
        crate::route::sizing::note_latest(session, 77, TaskSize::Long, 10);
        let general = Ask {
            session,
            background: true,
            ..ask(false)
        };
        let first = admit(&general).expect("first writer runs");
        let same_task = Ask {
            session,
            objective: "  Read the   ROUTER ",
            ..ask(true)
        };
        assert_eq!(
            admit(&same_task).err().as_deref(),
            Some(
                "A helper with this same task is already running in this chat. Wait for its \
                 result instead of starting another."
            )
        );
        let other_writer = Ask {
            objective: "fix the other bug",
            ..general
        };
        assert_eq!(
            admit(&other_writer).err().as_deref(),
            Some(
                "Another helper may be changing files here, and writes stay one at a time. Wait \
                 for it, use an explore helper to read, or give this helper isolation worktree."
            )
        );
        first.spent(399_999);
        drop(first);
        let second = admit(&general).expect("the writer finished");
        second.spent(1);
        drop(second);
        // Tokens spent are not capped: the next helper still starts.
        assert!(admit(&general).is_ok());
        // A new turn starts its own count.
        crate::route::sizing::note_latest(session, 78, TaskSize::Long, 10);
        assert!(admit(&general).is_ok());
    }

    #[test]
    fn a_lead_turn_starts_helpers_on_a_small_message() {
        use crate::lead::set_lead_session;
        let session = "policy-lead-small-test";
        crate::route::sizing::note_latest(session, 5, TaskSize::Tiny, 2);
        let general = Ask {
            session,
            ..ask(false)
        };
        let small =
            "This is a quick ask. Answer it yourself in this turn instead of starting a helper.";
        assert_eq!(admit(&general).err().as_deref(), Some(small));
        set_lead_session(session, true);
        drop(admit(&general).expect("a lead turn delegates"));
        set_lead_session(session, true);
        drop(admit(&general).expect("the next lead turn delegates too"));
        // A turn the host did not mark gets the router's size again.
        set_lead_session(session, false);
        assert_eq!(admit(&general).err().as_deref(), Some(small));
    }

    #[test]
    fn a_second_equal_message_gets_a_fresh_lead_allowance() {
        use crate::lead::set_lead_session;
        let session = "policy-lead-again-test";
        crate::route::sizing::note_latest(session, 5, TaskSize::Tiny, 2);
        set_lead_session(session, true);
        let objectives: Vec<String> = (0..11).map(|n| format!("read part {n}")).collect();
        for objective in &objectives[..10] {
            let explore = Ask {
                session,
                objective,
                ..ask(true)
            };
            drop(admit(&explore).expect("within the lead turn's ten"));
        }
        let eleventh = Ask {
            session,
            objective: &objectives[10],
            ..ask(true)
        };
        assert_eq!(
            admit(&eleventh).err().as_deref(),
            Some(
                "This turn already started 10 helpers, its limit. Use their results or do the \
                 rest yourself."
            )
        );
        // The same message again: the router's turn is unchanged, the host's is new.
        set_lead_session(session, true);
        assert!(admit(&eleventh).is_ok());
        set_lead_session(session, false);
    }

    /// A lead turn that reads first and then works its rows is one turn:
    /// its explore helpers and its working helpers share one count.
    #[test]
    fn a_reading_lead_turn_keeps_one_helper_count() {
        use crate::lead::set_lead_session;
        let session = "policy-lead-approve-test";
        set_lead_session(session, true);
        for n in 0..10 {
            let objective = format!("read part {n}");
            let explore = Ask {
                session,
                objective: &objective,
                ..ask(true)
            };
            drop(admit(&explore).expect("within the lead turn's ten"));
        }
        assert_eq!(
            admit(&Ask {
                session,
                ..ask(false)
            })
            .err()
            .as_deref(),
            Some(
                "This turn already started 10 helpers, its limit. Use their results or do the \
                 rest yourself."
            )
        );
        set_lead_session(session, false);
    }

    #[test]
    fn an_on_device_lead_session_escalates_long_online() {
        use crate::lead::set_lead_session;
        let session = "policy-lead-local-test";
        set_lead_session(session, true);
        // A lead session is sized Long, so a local lead may escalate online.
        let local = Ask {
            session,
            lead_model: "local:gemma-26b",
            ..ask(true)
        };
        let ticket = admit(&local).expect("Long local lead escalates online");
        drop(ticket);
        // Local-only still refuses.
        let local_only = Ask {
            session,
            lead_model: "local:gemma-26b",
            local: true,
            ..ask(true)
        };
        assert_eq!(
            admit(&local_only).err().as_deref(),
            Some("Helpers don't run under an on-device lead model. Do this step yourself.")
        );
        set_lead_session(session, false);
    }

    #[test]
    fn explore_policy_enforces_readonly_and_resolves_small_or_main_model() {
        let cfg =
            std::env::temp_dir().join(format!("grokhub-explore-policy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cfg);
        std::fs::create_dir_all(&cfg).unwrap();

        assert!(enforce_explore_readonly("write").is_err());
        assert!(enforce_explore_readonly("search_replace").is_err());
        assert!(enforce_explore_readonly("run_terminal_command").is_err());
        assert!(enforce_explore_readonly("read_file").is_ok());
        assert!(enforce_explore_readonly("grep").is_ok());
        assert!(enforce_explore_readonly("repo_map").is_ok());
        assert!(enforce_explore_readonly("code_explore").is_ok());
        assert!(enforce_explore_readonly("lsp").is_ok());

        let set = explore_tool_set();
        assert!(!set.allows("write"));
        assert!(!set.allows("search_replace"));
        assert!(!set.allows("run_terminal_command"));
        assert!(set.allows("read_file"));
        assert!(set.allows("grep"));
        assert!(set.allows("repo_map"));
        assert!(set.allows("code_explore"));
        assert!(set.allows("lsp"));

        assert_eq!(explore_model_for(&cfg, "grok-4.7"), "grok-4.7");
        nyx_core::app_json::patch(
            &cfg,
            &[(EXPLORE_MODEL_KEY, serde_json::json!("grok-4-fast"))],
        )
        .unwrap();
        assert_eq!(explore_model_for(&cfg, "grok-4.7"), "grok-4-fast");

        let _ = std::fs::remove_dir_all(&cfg);
    }

    mod worker {
        use super::super::*;
        use nyx_core::model_registry::{ModelMeta, ModelRecord, ModelState, Registry, SourceKind};

        const CASCADE: &str = "nvidia-nemotron-labs-cascade-3-30b";
        const CASCADE_A3B: &str = "nvidia-nemotron-labs-cascade-3-30b-a3b";

        fn local(id: &str, code: Option<u8>, tools: Option<bool>) -> (String, ModelRecord) {
            let mut meta = ModelMeta::bare(id);
            meta.tool_calling = tools;
            meta.card.caps.code = code;
            meta.card.caps.chat = code;
            let rec = ModelRecord {
                meta,
                sources: vec![SourceKind::Local],
                state: ModelState::Live,
                ..ModelRecord::default()
            };
            (id.to_string(), rec)
        }

        fn reg(rows: Vec<(String, ModelRecord)>) -> Registry {
            let mut reg = Registry::default();
            reg.models.extend(rows);
            let (id, mut rec) = local("grok-4.7", Some(95), Some(true));
            rec.sources = vec![SourceKind::XaiApi];
            reg.models.insert(id, rec);
            reg
        }

        static NO_BENCH: std::sync::LazyLock<crate::route::user_bench::UserBench> =
            std::sync::LazyLock::new(Default::default);

        fn ask(dynamic: bool, local_only: bool) -> WorkerAsk<'static> {
            WorkerAsk {
                parent: "grok-4.7",
                explore: false,
                code: true,
                dynamic,
                device_ready: true,
                local_only,
                loaded: None,
                bench: &NO_BENCH,
                rung: None,
            }
        }

        fn online(id: &str) -> (String, ModelRecord) {
            let (id, mut rec) = local(id, Some(80), Some(true));
            rec.sources = vec![SourceKind::XaiApi];
            (id, rec)
        }

        fn order(size: &str, tier: &str) -> crate::work_order::WorkOrder {
            crate::work_order::parse(&serde_json::json!({
                "goal": "g",
                "target": {"reads": ["a"]},
                "acceptance": [{"kind": "file", "path": "a"}],
                "report": {"format": "plain"},
                "size": size,
                "tier": tier,
            }))
            .unwrap()
        }

        fn cfg(tag: &str) -> std::path::PathBuf {
            let d = std::env::temp_dir().join(format!("nyx-worker-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            d
        }

        #[test]
        fn dynamic_on_picks_the_best_capable_local_model() {
            let r = reg(vec![
                local("devstral-small2", Some(70), Some(true)),
                local(CASCADE, Some(88), Some(true)),
                local(CASCADE_A3B, Some(95), Some(false)),
                local("muse-glimmer-30b", Some(95), Some(true)),
            ]);
            let p = worker_model(&cfg("ac1"), &ask(true, false), &r, &BTreeMap::new());
            assert_eq!(p.model, CASCADE);
            assert_eq!(p.rule, "worker:capable_local");
            // A capable model already loaded wins a tie, so nothing swaps in.
            let r = reg(vec![
                local(CASCADE, Some(88), Some(true)),
                local("devstral-small2-24b", Some(88), Some(true)),
            ]);
            let mut warm = ask(true, false);
            warm.loaded = Some("devstral-small2-24b");
            let p = worker_model(&cfg("ac1b"), &warm, &r, &BTreeMap::new());
            assert_eq!(p.model, "devstral-small2-24b");
            // An on-device lead keeps light helpers on its own model.
            let mut on_device = ask(true, false);
            on_device.parent = "devstral-small2-24b";
            let p = worker_model(&cfg("ac1c"), &on_device, &r, &BTreeMap::new());
            assert_eq!(
                (p.model.as_str(), p.rule),
                ("devstral-small2-24b", "worker:parent")
            );
            // A heavy (Lead/strong) subtask under a local lead escalates to the
            // strong online model, not the cheap lane.
            let r = reg(vec![
                local("devstral-small2-24b", Some(88), Some(true)),
                online("grok-4-fast"),
            ]);
            let mut heavy = ask(true, false);
            heavy.parent = "devstral-small2-24b";
            heavy.rung = Some(Rung::Lead);
            let p = worker_model(&cfg("ac1d"), &heavy, &r, &BTreeMap::new());
            assert_eq!(
                (p.model.as_str(), p.rule),
                ("grok-4.7", "worker:online_escalate")
            );
            assert_ne!(p.model, "grok-4-fast");
            // Local-only keeps the heavy step on the lead's own model.
            heavy.local_only = true;
            let p = worker_model(&cfg("ac1e"), &heavy, &r, &BTreeMap::new());
            assert_eq!(
                (p.model.as_str(), p.rule),
                ("devstral-small2-24b", "worker:strong")
            );
        }

        #[test]
        fn dynamic_off_keeps_the_parent_and_honors_worker_model() {
            let dir = cfg("ac2");
            let r = reg(vec![local(CASCADE, Some(88), Some(true))]);
            let p = worker_model(&dir, &ask(false, false), &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:parent"));
            nyx_core::app_json::patch(
                &dir,
                &[(WORKER_MODEL_KEY, serde_json::json!("grok-4-fast"))],
            )
            .unwrap();
            let p = worker_model(&dir, &ask(false, false), &r, &BTreeMap::new());
            assert_eq!(
                (p.model.as_str(), p.rule),
                ("grok-4-fast", "worker:setting")
            );
        }

        #[test]
        fn no_capable_local_model_falls_back_to_the_parent() {
            let r = reg(vec![
                local("devstral-small2", Some(40), Some(true)),
                local("devstral", None, Some(true)),
                local(CASCADE_A3B, Some(90), Some(false)),
                local("muse-glimmer-30b", Some(90), Some(true)),
            ]);
            let p = worker_model(&cfg("ac3"), &ask(true, false), &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:parent"));
            let r = reg(vec![local(CASCADE, Some(88), Some(true))]);
            let mut paused = ask(true, false);
            paused.device_ready = false;
            let p = worker_model(&cfg("ac3b"), &paused, &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:parent"));
            let mut bench = crate::route::user_bench::UserBench::default();
            bench.bench("local".into(), "the local model".into(), 1);
            let mut benched = ask(true, false);
            benched.bench = &bench;
            let p = worker_model(&cfg("ac3c"), &benched, &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:parent"));
        }

        #[test]
        fn a_setting_that_cant_run_now_is_skipped() {
            let dir = cfg("unrunnable");
            nyx_core::app_json::patch(&dir, &[(WORKER_MODEL_KEY, serde_json::json!(CASCADE))])
                .unwrap();
            let r = reg(vec![local(CASCADE, Some(88), Some(true))]);
            let mut paused = ask(false, false);
            paused.device_ready = false;
            let p = worker_model(&dir, &paused, &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:parent"));
            let p = worker_model(&dir, &ask(false, false), &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), (CASCADE, "worker:setting"));
            // A catalog model that isn't downloaded has no live row, so it's skipped.
            nyx_core::app_json::patch(
                &dir,
                &[(
                    WORKER_MODEL_KEY,
                    serde_json::json!("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"),
                )],
            )
            .unwrap();
            let p = worker_model(&dir, &ask(false, false), &r, &BTreeMap::new());
            assert_eq!(p.rule, "worker:parent");
        }

        #[test]
        fn local_only_never_picks_an_online_worker() {
            let dir = cfg("ac4");
            nyx_core::app_json::patch(
                &dir,
                &[
                    (WORKER_MODEL_KEY, serde_json::json!("grok-4-fast")),
                    (EXPLORE_MODEL_KEY, serde_json::json!("grok-4-fast")),
                ],
            )
            .unwrap();
            let r = reg(vec![local(CASCADE, Some(88), Some(true))]);
            let mut a = ask(true, true);
            a.explore = true;
            let p = worker_model(&dir, &a, &r, &BTreeMap::new());
            assert_eq!(p.model, CASCADE);
            assert!(crate::route::local::is_local_model(&r, &p.model));
            let p = worker_model(&dir, &ask(true, false), &r, &BTreeMap::new());
            assert_eq!(p.model, "grok-4-fast");
        }

        #[test]
        fn an_order_starts_on_its_rung_and_climbs_one_at_a_time() {
            let start = |size, tier| Rung::start(&order(size, tier));
            assert_eq!(start("small", "inherit"), Rung::Worker);
            assert_eq!(start("medium", "inherit"), Rung::Worker);
            assert_eq!(start("large", "inherit"), Rung::WorkerHigh);
            assert_eq!(start("large", "worker"), Rung::Worker);
            assert_eq!(start("small", "strong"), Rung::Lead);
            assert_eq!(Rung::Worker.next(), Some(Rung::WorkerHigh));
            assert_eq!(Rung::WorkerHigh.next(), Some(Rung::Lead));
            assert_eq!(Rung::Lead.next(), None);
            assert_eq!(
                [Rung::Worker, Rung::WorkerHigh, Rung::Lead].map(Rung::number),
                [1, 2, RUNGS]
            );
            let menu = |m: &[&str]| m.iter().map(|e| e.to_string()).collect::<Vec<_>>();
            let full = menu(&["low", "medium", "high", "xhigh", "max"]);
            assert_eq!(effort_up(Some("low"), &full), Some("medium"));
            assert_eq!(effort_up(Some("high"), &full), Some("xhigh"));
            assert_eq!(effort_up(Some("max"), &full), Some("max"));
            assert_eq!(effort_up(None, &full), Some("high"));
            assert_eq!(effort_up(Some("turbo"), &full), Some("high"));
            let low_high = menu(&["low", "high"]);
            assert_eq!(effort_up(Some("low"), &low_high), Some("high"));
            assert_eq!(effort_up(Some("high"), &low_high), Some("high"));
            assert_eq!(effort_up(None, &menu(&["low", "medium"])), Some("medium"));
            assert_eq!(effort_up(Some("low"), &[]), None);
        }

        #[test]
        fn dynamic_on_runs_an_order_on_the_cheap_lane_not_the_lead() {
            let r = reg(vec![online("grok-4-fast")]);
            let mut small = ask(true, false);
            small.rung = Some(Rung::Worker);
            small.device_ready = false;
            let p = worker_model(&cfg("cheap"), &small, &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4-fast", "worker:cheap"));
            // A plain-prompt helper keeps the lead's model, as before.
            let mut plain = ask(true, false);
            plain.device_ready = false;
            let p = worker_model(&cfg("cheap-plain"), &plain, &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:parent"));
        }

        #[test]
        fn tier_strong_runs_on_the_lead_over_every_other_pick() {
            let dir = cfg("strong");
            nyx_core::app_json::patch(
                &dir,
                &[(WORKER_MODEL_KEY, serde_json::json!("grok-4-fast"))],
            )
            .unwrap();
            let r = reg(vec![
                online("grok-4-fast"),
                local(CASCADE, Some(88), Some(true)),
            ]);
            let mut strong = ask(true, false);
            strong.rung = Some(Rung::Lead);
            let p = worker_model(&dir, &strong, &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:strong"));
        }

        #[test]
        fn local_only_never_picks_a_cheap_online_worker() {
            let r = reg(vec![online("grok-4-fast")]);
            let mut small = ask(true, true);
            small.rung = Some(Rung::Worker);
            small.device_ready = false;
            let p = worker_model(&cfg("cheap-local"), &small, &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:parent"));
            small.device_ready = true;
            let r = reg(vec![
                online("grok-4-fast"),
                local(CASCADE, Some(88), Some(true)),
            ]);
            let p = worker_model(&cfg("cheap-local-b"), &small, &r, &BTreeMap::new());
            assert_eq!(
                (p.model.as_str(), p.rule),
                (CASCADE, "worker:capable_local")
            );
        }

        #[test]
        fn dynamic_off_runs_an_order_on_the_lead_or_the_worker_setting() {
            let dir = cfg("ac6");
            let r = reg(vec![online("grok-4-fast")]);
            let mut small = ask(false, false);
            small.rung = Some(Rung::Worker);
            let p = worker_model(&dir, &small, &r, &BTreeMap::new());
            assert_eq!((p.model.as_str(), p.rule), ("grok-4.7", "worker:parent"));
            nyx_core::app_json::patch(
                &dir,
                &[(WORKER_MODEL_KEY, serde_json::json!("grok-4-fast"))],
            )
            .unwrap();
            let p = worker_model(&dir, &small, &r, &BTreeMap::new());
            assert_eq!(
                (p.model.as_str(), p.rule),
                ("grok-4-fast", "worker:setting")
            );
        }
    }

    fn writer<'a>(session: &'a str, objective: &'a str, writes: &'a [String]) -> Ask<'a> {
        Ask {
            session,
            objective,
            background: true,
            writes: Some(writes),
            ..ask(false)
        }
    }

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn a_quick_ask_is_answered_inline_not_delegated() {
        let quick = Facts {
            rounds: Some(1),
            ..facts(TaskSize::Short)
        };
        assert_eq!(
            decide(&ask(true), &quick),
            Verdict::Refuse {
                rule: "deleg:quick_inline",
                text: "This is a quick ask. Answer it yourself in this turn instead of starting \
                       a helper."
                    .into(),
            }
        );
        let two = Facts {
            rounds: Some(2),
            ..facts(TaskSize::Short)
        };
        assert_eq!(rule(decide(&ask(true), &two)), "deleg:quick_inline");
        let three = Facts {
            rounds: Some(3),
            ..facts(TaskSize::Short)
        };
        assert_eq!(rule(decide(&ask(true), &three)), "explore");
        // Every turn that offers tools expects a couple of rounds, so the
        // estimate alone never makes a medium turn quick.
        let medium = Facts {
            rounds: Some(2),
            ..facts(TaskSize::Medium)
        };
        assert_eq!(rule(decide(&ask(false), &medium)), "general");
        let agent = Ask {
            agent: true,
            ..ask(false)
        };
        assert_eq!(rule(decide(&agent, &two)), "general");
        let warm = Facts { warm: true, ..two };
        let resumed = Ask {
            continues: Some("agent-7"),
            ..ask(false)
        };
        assert_eq!(rule(decide(&resumed, &warm)), "deleg:continue");
    }

    #[test]
    fn a_one_round_ask_that_tries_to_spawn_gets_told_to_answer_inline() {
        let session = "policy-quick-admit-test";
        crate::route::sizing::note_latest(session, 31, TaskSize::Short, 1);
        let explore = Ask {
            session,
            ..ask(true)
        };
        assert_eq!(
            admit(&explore).err().as_deref(),
            Some("This is a quick ask. Answer it yourself in this turn instead of starting a helper.")
        );
        // The same turn's later call expecting more rounds lifts it.
        crate::route::sizing::note_latest(session, 31, TaskSize::Short, 4);
        drop(admit(&explore).expect("no longer quick"));
    }

    #[test]
    fn writers_on_the_same_file_need_worktrees_to_run_together() {
        let overlap = Some(
            "A running helper writes some of the same files. Send both changes as one work \
             order, wait for it to finish, or give both helpers isolation worktree.",
        );
        let session = "policy-overlap-test";
        crate::route::sizing::note_latest(session, 40, TaskSize::Long, 10);
        let lib = paths(&["src/lib.rs"]);
        let lib_again = paths(&["./src/lib.rs"]);
        let folder = paths(&["src/"]);
        let main = paths(&["src/main.rs"]);
        let first = admit(&writer(session, "fix the parser", &lib)).expect("first writer");
        assert_eq!(
            admit(&writer(session, "rename the parser", &lib_again))
                .err()
                .as_deref(),
            overlap
        );
        assert_eq!(
            admit(&writer(session, "move the module", &folder))
                .err()
                .as_deref(),
            overlap
        );
        let half = Ask {
            worktree: true,
            ..writer(session, "rename in a tree", &lib)
        };
        assert_eq!(
            admit(&half).err().as_deref(),
            overlap,
            "both need worktrees"
        );
        let apart = admit(&writer(session, "fix main", &main)).expect("other files run alongside");
        drop((first, apart));

        let session = "policy-overlap-tree-test";
        crate::route::sizing::note_latest(session, 41, TaskSize::Long, 10);
        let tree = |objective| Ask {
            worktree: true,
            ..writer(session, objective, &lib)
        };
        let a = admit(&tree("fix the parser")).expect("first tree");
        let b = admit(&tree("rename the parser")).expect("both in worktrees run together");
        drop((a, b));
    }

    #[test]
    fn a_chat_runs_a_fifth_helper_and_local_only_one_writer() {
        let session = "policy-cap-test";
        crate::route::sizing::note_latest(session, 50, TaskSize::Long, 10);
        let objectives: Vec<String> = (0..5).map(|n| format!("read part {n}")).collect();
        let reader = |objective| Ask {
            session,
            objective,
            background: true,
            ..ask(true)
        };
        let five: Vec<Ticket> = objectives
            .iter()
            .map(|o| admit(&reader(o)).expect("no running cap"))
            .collect();
        assert_eq!(five.len(), 5);
        drop(five);

        let session = "policy-local-writer-test";
        crate::route::sizing::note_latest(session, 51, TaskSize::Long, 10);
        let a = paths(&["src/a.rs"]);
        let b = paths(&["src/b.rs"]);
        let local = |objective, writes| Ask {
            local: true,
            ..writer(session, objective, writes)
        };
        let first = admit(&local("fix a", &a)).expect("first local writer");
        assert_eq!(
            admit(&local("fix b", &b)).err().as_deref(),
            Some(
                "This chat runs on this device only, where one helper writes at a time. Wait \
                 for the writing helper to finish, or use an explore helper to read."
            )
        );
        let read = Ask {
            session,
            local: true,
            ..ask(true)
        };
        drop(admit(&read).expect("reading still runs beside it"));
        drop(first);
        drop(admit(&local("fix b", &b)).expect("the writer finished"));
    }

    #[test]
    fn coupled_orders_on_one_target_get_a_bundle_hint() {
        let session = "policy-bundle-test";
        crate::route::sizing::note_latest(session, 60, TaskSize::Long, 10);
        let none: [String; 0] = [];
        let reads = paths(&["docs/router.md", "src/route.rs"]);
        let order = |objective| Ask {
            session,
            objective,
            background: true,
            writes: Some(&none),
            reads: &reads,
            ..ask(false)
        };
        let first = admit(&order("explain the router")).expect("first");
        assert_eq!(first.note(), None);
        let second = admit(&order("list the router's rules")).expect("a hint, not a refusal");
        assert_eq!(second.note(), Some(BUNDLE_NOTE));
        drop((first, second));
    }

    fn said(role: &str, text: &str) -> crate::InputItem {
        crate::InputItem::Message {
            role: role.into(),
            content: vec![crate::ContentPart::InputText(text.into())],
        }
    }

    #[test]
    fn a_finished_task_stays_warm_for_two_more_turns() {
        let session = "policy-warm-test";
        crate::route::sizing::note_latest(session, 70, TaskSize::Tiny, 2);
        keep_warm(
            session,
            "agent-41",
            None,
            &[
                said("user", "map the parser"),
                said("assistant", "parser-map-3318"),
            ],
        );
        let resumed = Ask {
            session,
            continues: Some("agent-41"),
            ..ask(false)
        };
        let mut ticket = admit(&resumed).expect("a warm continue runs on a quick turn");
        let resume = ticket.take_resume().expect("its earlier work");
        assert_eq!(resume, "User: map the parser\nAssistant: parser-map-3318");
        drop(ticket);
        crate::route::sizing::note_latest(session, 71, TaskSize::Tiny, 2);
        crate::route::sizing::note_latest(session, 72, TaskSize::Tiny, 2);
        assert!(warm_context(session, "agent-41").is_some(), "two turns on");
        crate::route::sizing::note_latest(session, 73, TaskSize::Tiny, 2);
        assert_eq!(warm_context(session, "agent-41"), None);
        assert_eq!(
            admit(&resumed).err().as_deref(),
            Some("This is a quick ask. Answer it yourself in this turn instead of starting a helper."),
            "a cold continue is a fresh helper"
        );
        assert_eq!(warm_context("another-chat", "agent-41"), None);
    }

    #[test]
    fn every_decision_is_logged_with_its_rule() {
        let cfg = std::env::temp_dir().join(format!("nyx-policy-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cfg);
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let session = "policy-log-test";
        crate::route::sizing::note_latest(session, 80, TaskSize::Long, 10);
        let lib = paths(&["src/lib.rs"]);
        let first = admit(&writer(session, "fix the parser", &lib)).expect("first");
        assert!(admit(&writer(session, "rename the parser", &lib)).is_err());
        crate::route::sizing::note_latest(session, 81, TaskSize::Short, 1);
        assert!(admit(&Ask {
            session,
            ..ask(true)
        })
        .is_err());
        drop(first);
        let log = std::fs::read_to_string(cfg.join("subagents/spawns.jsonl")).unwrap();
        let rules: Vec<(bool, String)> = log
            .lines()
            .map(|line| {
                let v: serde_json::Value = serde_json::from_str(line).unwrap();
                (
                    v["allowed"].as_bool().unwrap(),
                    v["rule"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            rules,
            [
                (true, "general-background".to_string()),
                (false, "deleg:overlap".to_string()),
                (false, "deleg:quick_inline".to_string()),
            ]
        );
        let _ = std::fs::remove_dir_all(&cfg);
    }
}
