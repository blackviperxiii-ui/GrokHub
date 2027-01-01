//! Start light, work up: the policy that decides how much on-device model a
//! turn gets from what the turn is and what the machine has free right now.
//!
//! Every piece here is pure except the per-turn log ([`begin_turn`]) and the
//! decision log ([`log_decision`]):
//!
//! - [`classify`] sorts a turn into a [`TaskClass`] from cheap rules (route
//!   class, length, cues in the words); a turn the rules can't place is
//!   flagged `ambiguous`.
//! - [`pressure`] turns the live room into a [`Pressure`] level.
//! - [`tier_for`] is the (class x pressure) -> [`Tier`] matrix. Light is the
//!   lightest model on disk, Standard is the Settings pick, Heavy is the
//!   Performance step-up `local_swap` already makes while the machine is free.
//! - [`grace_secs`] is how long a warm model above Light stays for lighter
//!   turns before the next casual turn swaps back down.
//! - [`Decision`] is one local line in `{config}/local/routing.jsonl`: the
//!   class, what was free, the model chosen and why. It never holds the
//!   user's words.
//!
//! `local_swap::target` applies the Light tier as [`super::local_swap::StandIn::StartLight`];
//! every other tier is the existing pick/Performance logic, so a turn that
//! needs more never gets less than before.

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

use super::local_scale::{self, Room, Scale};

/// What a turn is, from cheap rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskClass {
    /// A greeting, thanks, an acknowledgement, small talk.
    Casual,
    /// One short factual question.
    QuickQa,
    /// Summarize, rewrite, shorten, translate.
    Summarize,
    /// Code, debugging, a repository task.
    Coding,
    /// A desktop or tool-driven task.
    Agentic,
    /// Plans, design, math and logic, a long paste.
    HardReasoning,
    /// No cue matched: an ordinary message of some length.
    General,
}

impl TaskClass {
    pub const fn label(self) -> &'static str {
        match self {
            TaskClass::Casual => "casual",
            TaskClass::QuickQa => "quick_qa",
            TaskClass::Summarize => "summarize",
            TaskClass::Coding => "coding",
            TaskClass::Agentic => "agentic",
            TaskClass::HardReasoning => "hard_reasoning",
            TaskClass::General => "general",
        }
    }
}

/// How much model a turn gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// The lightest model on disk.
    Light,
    /// The Settings pick.
    Standard,
    /// A model bigger than the pick, while the machine is free.
    Heavy,
}

impl Tier {
    pub const fn label(self) -> &'static str {
        match self {
            Tier::Light => "light",
            Tier::Standard => "standard",
            Tier::Heavy => "heavy",
        }
    }

    /// One step up; a starved machine never goes past Standard.
    fn step_up(self, pressure: Pressure) -> Tier {
        let cap = if pressure == Pressure::Starved {
            Tier::Standard
        } else {
            Tier::Heavy
        };
        let up = match self {
            Tier::Light => Tier::Standard,
            Tier::Standard | Tier::Heavy => Tier::Heavy,
        };
        up.min(cap)
    }
}

/// How much of the machine other work is using.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressure {
    /// On AC, the CPU mostly idle, plenty of memory free.
    Idle,
    Normal,
    /// The CPU is busy, memory is getting short, or the machine saves power.
    Busy,
    /// A game runs, memory is nearly gone, or the CPU is pinned.
    Starved,
}

impl Pressure {
    pub const fn label(self) -> &'static str {
        match self {
            Pressure::Idle => "idle",
            Pressure::Normal => "normal",
            Pressure::Busy => "busy",
            Pressure::Starved => "starved",
        }
    }
}

/// CPU share in use, across all cores, at or over which the machine is Busy.
pub const BUSY_CPU_PCT: u8 = 60;
/// CPU share at or over which the machine is Starved.
pub const STARVED_CPU_PCT: u8 = 90;
/// Memory a model could use ([`local_scale::usable_mb`]) under which the
/// machine is Busy.
pub const BUSY_FREE_MB: u64 = 6_144;
/// Memory a model could use under which the machine is Starved.
pub const STARVED_FREE_MB: u64 = 3_072;
/// A local reply ended this recently means the CPU reading is mostly the
/// model's own work, not another app's.
pub const OWN_CPU_QUIET_MS: u64 = 6_000;

/// What [`pressure`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Load {
    pub room: Option<Room>,
    /// A game or another busy GPU app (the governor's own call).
    pub gaming: bool,
    /// The governor throttles: battery, heat, power saver, low memory.
    pub saving: bool,
    /// The local model answered a moment ago, so the CPU reading includes it.
    pub own_cpu: bool,
}

impl Load {
    pub fn from_scale(scale: &Scale, own_cpu: bool) -> Self {
        Load {
            room: scale.room,
            gaming: scale.gaming,
            saving: scale.saving,
            own_cpu,
        }
    }
}

/// The pressure level of `load`. With no room reading it is Normal, never a
/// guess toward either end.
pub fn pressure(load: &Load) -> Pressure {
    let cpu = load
        .room
        .as_ref()
        .and_then(|r| r.cpu_busy_pct)
        .filter(|_| !load.own_cpu);
    let usable = load.room.as_ref().map(|r| local_scale::usable_mb(r, 0));
    if load.gaming
        || cpu.is_some_and(|c| c >= STARVED_CPU_PCT)
        || usable.is_some_and(|u| u < STARVED_FREE_MB)
    {
        return Pressure::Starved;
    }
    let battery = load.room.as_ref().is_some_and(|r| r.on_battery);
    if load.saving
        || battery
        || cpu.is_some_and(|c| c >= BUSY_CPU_PCT)
        || usable.is_some_and(|u| u < BUSY_FREE_MB)
    {
        return Pressure::Busy;
    }
    if cpu.is_some_and(|c| c <= local_scale::CPU_FREE_PCT) {
        return Pressure::Idle;
    }
    Pressure::Normal
}

/// The tier each class gets at each pressure level. Casual talk, a quick
/// question, and ordinary general chat are Light everywhere so a resident
/// light model is not swapped just because the class flipped. Summaries are
/// Standard until the machine is Busy; work that needs a capable model keeps
/// the pick through Busy, steps up only while the machine is Idle, and drops
/// to Light only when Starved.
pub fn tier_for(class: TaskClass, pressure: Pressure) -> Tier {
    use Pressure::{Busy, Idle, Normal, Starved};
    use TaskClass::{Agentic, Casual, Coding, General, HardReasoning, QuickQa, Summarize};
    match (class, pressure) {
        (Casual | QuickQa | General, _) => Tier::Light,
        (_, Starved) => Tier::Light,
        (Summarize, Busy) => Tier::Light,
        (Summarize, Idle | Normal) => Tier::Standard,
        (Coding | Agentic | HardReasoning, Idle) => Tier::Heavy,
        (Coding | Agentic | HardReasoning, Normal | Busy) => Tier::Standard,
    }
}

/// What the classifier reads from a turn.
#[derive(Debug, Clone, Copy)]
pub struct Turn<'a> {
    /// The route class (`chat:quick`, `code:multi-file`, ...).
    pub class: &'a str,
    pub text: &'a str,
    /// Prompt size, in tokens, with the history.
    pub ctx_tokens: u64,
    /// A coding session or project chat drives this turn.
    pub coding: bool,
    /// The message carries a picture.
    pub picture: bool,
    /// Earlier user messages, oldest first (for action go-aheads).
    pub prior_user: &'a [&'a str],
}

/// [`classify`]'s answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classified {
    pub class: TaskClass,
    /// The rules couldn't place the turn: a cheap triage may look at it.
    pub ambiguous: bool,
}

/// Most words in a message the rules still call small talk.
const CASUAL_MAX_WORDS: usize = 8;
/// A message this long the rules can't place is worth a cheap look.
const AMBIGUOUS_MIN_CHARS: usize = 100;

const CODE_CUES: &[&str] = &[
    "```",
    "stack trace",
    "traceback",
    "compile error",
    "failed to compile",
    "doesn't compile",
    "refactor",
    "unit test",
    "regex",
    "git commit",
    "git push",
    "git rebase",
    "git merge",
    "bug in",
    "segfault",
    "exception in",
    "uncaught",
    "error:",
    "cargo ",
    "npm ",
    "pip install",
];

/// Structural coding evidence only: a fence, a stack/compiler failure, or a
/// code file path. Everyday phrases that [`super::ask`] scores as Debug do
/// not count — those alone must not trigger a coding-strength model swap.
const STRUCTURAL_CODE_CUES: &[&str] = &[
    "```",
    "stack trace",
    "traceback",
    "compile error",
    "failed to compile",
    "doesn't compile",
    "segfault",
    "exception in",
    "uncaught",
    "error:",
];

/// Extensions that mark a code file path in the turn text.
const CODE_PATH_EXTS: &[&str] = &[
    ".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".go", ".java", ".kt", ".c", ".cc", ".cpp", ".h",
    ".hpp", ".cs", ".rb", ".php", ".swift", ".m", ".mm", ".scala", ".toml", ".cmake",
];
const SUMMARY_CUES: &[&str] = &[
    "summarize",
    "summarise",
    "tl;dr",
    "tldr",
    "summary of",
    "shorten",
    "rewrite",
    "rephrase",
    "proofread",
    "translate",
    "paraphrase",
];
const REASON_CUES: &[&str] = &[
    "step by step",
    "prove ",
    "derive ",
    "plan for",
    "design a",
    "design the",
    "architecture",
    "trade-off",
    "tradeoff",
    "pros and cons",
    "compare and contrast",
    "analyze",
    "analyse",
    "optimi",
    "explain how",
];
const GREETINGS: &[&str] = &[
    "hi",
    "hello",
    "hey",
    "yo",
    "sup",
    "thanks",
    "thank you",
    "thx",
    "ok",
    "okay",
    "cool",
    "nice",
    "great",
    "good morning",
    "good night",
    "good evening",
    "bye",
    "goodbye",
    "lol",
    "haha",
    "got it",
    "sounds good",
    "perfect",
    "awesome",
    "how are you",
    "whats up",
    "what's up",
];
const QUESTION_WORDS: &[&str] = &[
    "what",
    "who",
    "when",
    "where",
    "which",
    "how many",
    "how much",
    "define",
    "is ",
    "are ",
    "does ",
    "do ",
    "capital of",
];

fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

fn contains_any(lower: &str, cues: &[&str]) -> bool {
    cues.iter().any(|c| lower.contains(c))
}

/// True when the turn carries structural coding evidence: a coding session,
/// a fenced code block, a stack/compiler failure cue, or a code file path.
/// A [`TaskKind::Code`] that came only from everyday Debug phrasing is not
/// structural.
pub fn structural_coding_evidence(text: &str, coding_session: bool) -> bool {
    if coding_session {
        return true;
    }
    if text.contains("```") {
        return true;
    }
    let lower = text.to_lowercase();
    if contains_any(&lower, STRUCTURAL_CODE_CUES) {
        return true;
    }
    has_code_file_path(text)
}

/// A path-like token that ends in a known code extension (e.g. `src/main.rs`).
fn has_code_file_path(text: &str) -> bool {
    text.split_whitespace().any(|tok| {
        let bare = tok.trim_matches(|c: char| {
            !c.is_alphanumeric() && !matches!(c, '.' | '/' | '\\' | '_' | '-')
        });
        let lower = bare.to_lowercase();
        CODE_PATH_EXTS
            .iter()
            .any(|ext| lower.ends_with(ext) && lower.len() > ext.len())
    })
}

fn is_small_talk(lower: &str) -> bool {
    let bare: String = lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '\'')
        .collect();
    let bare = bare.trim();
    words(bare) <= CASUAL_MAX_WORDS
        && GREETINGS
            .iter()
            .any(|g| bare == *g || bare.starts_with(&format!("{g} ")))
}

/// Sort a turn by cheap rules; no model reads it.
pub fn classify(t: &Turn<'_>) -> Classified {
    let class = super::policy::class_row(t.class).map_or(t.class.trim(), |r| r.class);
    let lower = t.text.to_lowercase();
    let sure = |class| Classified {
        class,
        ambiguous: false,
    };
    let priors = t.prior_user;
    if let Some(intent) = super::action_intent::classify(t.text, priors) {
        return sure(match intent.kind {
            super::action_intent::ActionKind::Agentic => TaskClass::Agentic,
            super::action_intent::ActionKind::Coding => TaskClass::Coding,
        });
    }
    if t.coding
        || class.starts_with("code:")
        || class == "debug"
        || class == "repair:diagnose"
        || (!t.text.is_empty() && contains_any(&lower, CODE_CUES))
    {
        return sure(TaskClass::Coding);
    }
    if class.starts_with("desktop:") && class != "desktop:soft" {
        return sure(TaskClass::Agentic);
    }
    if t.ctx_tokens > local_scale::HARD_TOKENS
        || matches!(class, "chat:reason" | "plan" | "design" | "prepare:hard")
        || contains_any(&lower, REASON_CUES)
    {
        return sure(TaskClass::HardReasoning);
    }
    if t.picture {
        return Classified {
            class: TaskClass::General,
            ambiguous: true,
        };
    }
    if contains_any(&lower, SUMMARY_CUES) {
        return sure(TaskClass::Summarize);
    }
    let chars = t.text.trim().chars().count();
    if class == "desktop:soft"
        || is_small_talk(&lower)
        || message_kind(t.text) == MessageKind::Closing
    {
        return sure(TaskClass::Casual);
    }
    if class == "chat:quick" {
        return sure(TaskClass::QuickQa);
    }
    let asks =
        lower.trim_end().ends_with('?') || QUESTION_WORDS.iter().any(|q| lower.starts_with(q));
    // Length alone never promotes a conversational turn to General: a long
    // statement or question with no structural code / reason / summary /
    // agentic cue stays Casual or QuickQa so its tier stays Light.
    if asks {
        return Classified {
            class: TaskClass::QuickQa,
            ambiguous: chars >= AMBIGUOUS_MIN_CHARS,
        };
    }
    Classified {
        class: TaskClass::Casual,
        ambiguous: chars >= AMBIGUOUS_MIN_CHARS,
    }
}

/// What a user message is doing in the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// Asks for an answer: a follow-up is likely.
    Question,
    /// A question nobody expects an answer to.
    Rhetorical,
    /// Thanks, goodbye, "that's all": the conversation is ending.
    Closing,
    Statement,
}

const CLOSINGS: &[&str] = &[
    "thanks",
    "thank you",
    "thx",
    "cheers",
    "bye",
    "goodbye",
    "good night",
    "that's all",
    "thats all",
    "never mind",
    "nevermind",
    "got it, thanks",
    "all good",
    "that's it",
    "that works",
    "perfect, thanks",
];
const RHETORICAL: &[&str] = &[
    "who cares",
    "why not",
    "what's the point",
    "whats the point",
    "isn't it",
    "isnt it",
    "right?",
    "you know?",
    "how hard can it be",
    "who knew",
    "what could go wrong",
    "am i right",
];
const ASK_STARTS: &[&str] = &[
    "who", "what", "when", "where", "why", "how", "which", "can", "could", "would", "should", "is",
    "are", "do", "does", "did", "will",
];

/// The kind of a user message, by its words alone.
pub fn message_kind(text: &str) -> MessageKind {
    let lower = text.trim().to_lowercase();
    if lower.is_empty() {
        return MessageKind::Statement;
    }
    let bare: String = lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || *c == '\'' || *c == ',')
        .collect();
    if words(&bare) <= 6 && !lower.contains('?') && CLOSINGS.iter().any(|c| bare.contains(c)) {
        return MessageKind::Closing;
    }
    if RHETORICAL.iter().any(|r| lower.contains(r)) {
        return MessageKind::Rhetorical;
    }
    let first = lower.split_whitespace().next().unwrap_or("");
    let first = first.trim_matches(|c: char| !c.is_alphanumeric());
    if lower.contains('?') || ASK_STARTS.contains(&first) {
        return MessageKind::Question;
    }
    MessageKind::Statement
}

/// Base seconds a model above Light stays warm after a turn that was an
/// ordinary statement.
pub const GRACE_BASE_SECS: u64 = 120;
/// After a question: the answer usually draws a follow-up.
pub const GRACE_QUESTION_SECS: u64 = 240;
/// After a rhetorical question: no follow-up is expected.
pub const GRACE_RHETORICAL_SECS: u64 = 60;
/// After a closing: the conversation is done.
pub const GRACE_CLOSING_SECS: u64 = 20;
/// This many turns inside [`ACTIVE_WINDOW_MS`] means the chat is moving.
pub const ACTIVE_TURNS: usize = 3;
pub const ACTIVE_WINDOW_MS: u64 = 5 * 60 * 1_000;

/// How long a warm model above Light stays for lighter turns: by the kind of
/// message that came last, longer while the chat is moving, halved while the
/// machine is Busy and none at all when it is Starved.
pub fn grace_secs(last: MessageKind, recent_turns: usize, pressure: Pressure) -> u64 {
    let base = match last {
        MessageKind::Question => GRACE_QUESTION_SECS,
        MessageKind::Rhetorical => GRACE_RHETORICAL_SECS,
        MessageKind::Closing => GRACE_CLOSING_SECS,
        MessageKind::Statement => GRACE_BASE_SECS,
    };
    let active = if recent_turns >= ACTIVE_TURNS {
        base * 3 / 2
    } else {
        base
    };
    match pressure {
        Pressure::Starved => 0,
        Pressure::Busy => active / 2,
        Pressure::Idle | Pressure::Normal => active,
    }
}

/// Quiet hours (Behavior's window) are on and the conversation has sat idle
/// past the active-chat window ([`super::local_perf::IDLE_UNLOAD_SECS`]):
/// unload the model entirely, whatever its size. Nothing loads it again until
/// the next request, which starts light as usual. A kept-loaded model, a
/// request in flight, or idle time inside the active-chat window leaves it be.
pub fn quiet_unload_due(quiet: bool, kept_loaded: bool, in_flight: usize, idle_secs: u64) -> bool {
    quiet && !kept_loaded && in_flight == 0 && idle_secs >= super::local_perf::IDLE_UNLOAD_SECS
}

/// How long a model above Light may sit idle after a turn's last reply before
/// the timer steps back down: the turn's grace window, none once the machine
/// is Starved, halved once it turned Busy since the turn began.
pub fn swap_back_after(start: &Start, live: Pressure) -> u64 {
    match (live, start.pressure) {
        (Pressure::Starved, _) => 0,
        (Pressure::Busy, Pressure::Idle | Pressure::Normal) => start.grace_secs / 2,
        _ => start.grace_secs,
    }
}

/// What the router decided to start a turn with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    pub class: TaskClass,
    pub tier: Tier,
    pub pressure: Pressure,
    /// A retry, a "that's wrong" or a weak last answer raised the tier a step.
    pub escalated: bool,
    /// The step came from the last answer falling short (see [`weak_answer`]).
    pub weak: bool,
    /// The turn the rules could not place on their own.
    pub ambiguous: bool,
    /// A time-capped triage placed the turn (see `local_triage`).
    pub triaged: bool,
    /// How long a model above Light stays for this turn (see [`grace_secs`]).
    pub grace_secs: u64,
    /// This turn's number in the process, for the log.
    pub turn: u64,
    /// Structural coding evidence on this turn (fence, code path, stack /
    /// compile failure, or an active coding session). When false, a
    /// [`TaskKind::Code`] that came only from everyday Debug phrasing must
    /// not pick [`super::local_swap::StandIn::BestFor`] coding.
    pub structural_coding: bool,
}

/// The tier for a classified turn at `pressure`, one step up on a retry or
/// when the last answer was weak.
pub fn start_for(
    c: Classified,
    pressure: Pressure,
    retry: bool,
    weak: bool,
    grace_secs: u64,
    turn: u64,
) -> Start {
    let base = tier_for(c.class, pressure);
    let tier = if retry || weak {
        base.step_up(pressure)
    } else {
        base
    };
    Start {
        class: c.class,
        tier,
        pressure,
        escalated: tier != base,
        weak: weak && !retry && tier != base,
        ambiguous: c.ambiguous,
        triaged: false,
        grace_secs,
        turn,
        structural_coding: c.class == TaskClass::Coding,
    }
}

/// Whether an ambiguous turn is worth a time-capped triage: a person's new
/// message, text only, on a machine with room (never busy or starved).
pub fn triage_wanted(c: Classified, pressure: Pressure, new_turn: bool, picture: bool) -> bool {
    new_turn && c.ambiguous && !picture && matches!(pressure, Pressure::Idle | Pressure::Normal)
}

/// The classifier's result with triage's answer applied. No answer (late,
/// failed or unusable) is the classifier's result unchanged. The turn stays
/// flagged ambiguous for the log.
pub fn after_triage(c: Classified, answer: Option<TaskClass>) -> Classified {
    match answer {
        Some(class) if c.ambiguous => Classified { class, ..c },
        _ => c,
    }
}

/// How long after a weak answer the next turn still starts a tier up.
pub const WEAK_WINDOW_MS: u64 = 10 * 60 * 1_000;

/// A reply's parts that [`weak_answer`] reads.
#[derive(Debug, Clone, Copy)]
pub struct Reply<'a> {
    pub text: &'a str,
    pub has_calls: bool,
    pub out_of_budget: bool,
}

/// A reply that cut off with nothing, said nothing, refused, promised a tool
/// it never called, was a few characters for a long ask, or repeated itself.
/// A polite hedge ("I'm not sure…") is a real answer, not a failure. A turn
/// that called a tool is a step, not an answer. Rules only: no model reads it.
pub fn weak_answer(user_text: &str, r: &Reply<'_>) -> bool {
    if r.has_calls {
        return false;
    }
    if super::action_intent::is_zero_tool_promise(r.text) {
        return true;
    }
    let t = r.text.trim();
    if r.out_of_budget || t.is_empty() || nyx_core::local_refusal::is_refusal(t) {
        return true;
    }
    let len = t.chars().count();
    if len < 12 && user_text.trim().chars().count() >= 120 {
        return true;
    }
    let sentences: Vec<&str> = t
        .split(['.', '!', '?', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let mut unique = sentences.clone();
    unique.sort_unstable();
    unique.dedup();
    sentences.len() >= 4 && unique.len() * 4 <= sentences.len()
}

/// Task classes that need a capable model (and usually tools): a light start
/// that refuses or calls no tool steps up at once instead of waiting for
/// stall recovery.
pub fn is_task_class(class: TaskClass) -> bool {
    matches!(
        class,
        TaskClass::Coding | TaskClass::Agentic | TaskClass::HardReasoning
    )
}

/// When a Light-tier task-class turn's reply refuses or makes no tool call,
/// the stronger tier for the rest of this turn. `None` when the start stays.
pub fn early_step_up(start: Start, r: &Reply<'_>) -> Option<Start> {
    if start.tier != Tier::Light || !is_task_class(start.class) {
        return None;
    }
    let refused = nyx_core::local_refusal::is_refusal(r.text.trim());
    if r.has_calls && !refused {
        return None;
    }
    let tier = start.tier.step_up(start.pressure);
    (tier != start.tier).then_some(Start {
        tier,
        escalated: true,
        weak: true,
        ..start
    })
}

/// Remember how the answer to the turn in progress went: a weak final answer
/// lifts the next turn, and a Light-tier task-class miss (refusal or no tool
/// call) steps the rest of this turn up at once.
pub fn note_reply(now_ms: u64, user_text: &str, r: &Reply<'_>) {
    let weak = weak_answer(user_text, r);
    let mut log = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    log.weak_at = weak.then_some(now_ms);
    if let Some(start) = log.last_start {
        if let Some(up) = early_step_up(start, r) {
            log.last_start = Some(up);
        }
    }
}

const RETRY_CUES: &[&str] = &[
    "try again",
    "that's wrong",
    "thats wrong",
    "that is wrong",
    "not what i asked",
    "no, i meant",
    "wrong answer",
    "that's not right",
    "thats not right",
    "doesn't work",
    "didn't work",
    "you misunderstood",
    "redo",
];

/// The message pushes back on the last answer.
pub fn retry_cue(text: &str) -> bool {
    let lower = text.to_lowercase();
    RETRY_CUES.iter().any(|c| lower.contains(c))
}

/// How many recent turns the log keeps for the activity read.
const TURN_LOG: usize = 8;

#[derive(Default)]
struct TurnLog {
    turn: u64,
    at_ms: VecDeque<u64>,
    last_kind: Option<MessageKind>,
    last_fp: Option<u64>,
    last_logged: Option<(u64, String)>,
    last_start: Option<Start>,
    weak_at: Option<u64>,
}

static TURNS: Mutex<TurnLog> = Mutex::new(TurnLog {
    turn: 0,
    at_ms: VecDeque::new(),
    last_kind: None,
    last_fp: None,
    last_logged: None,
    last_start: None,
    weak_at: None,
});

fn fingerprint(text: &str) -> u64 {
    text.split_whitespace()
        .flat_map(|w| w.to_lowercase().into_bytes())
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
}

/// What [`begin_turn`] learned about the conversation so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnInfo {
    pub turn: u64,
    /// The kind of the message before this one.
    pub last_kind: MessageKind,
    /// Turns in the last [`ACTIVE_WINDOW_MS`], this one not counted.
    pub recent_turns: usize,
    /// This message repeats the last one or pushes back on its answer.
    pub retry: bool,
    /// The last answer fell short (see [`weak_answer`]) a short while ago.
    pub weak: bool,
}

fn read_turn(log: &TurnLog, now_ms: u64, text: &str) -> TurnInfo {
    let recent = log
        .at_ms
        .iter()
        .filter(|at| now_ms.saturating_sub(**at) <= ACTIVE_WINDOW_MS)
        .count();
    TurnInfo {
        turn: log.turn + 1,
        last_kind: log.last_kind.unwrap_or(MessageKind::Statement),
        recent_turns: recent,
        retry: retry_cue(text)
            || (!text.trim().is_empty() && log.last_fp == Some(fingerprint(text))),
        weak: log
            .weak_at
            .is_some_and(|at| now_ms.saturating_sub(at) <= WEAK_WINDOW_MS),
    }
}

/// What came before a message that is not a person's own turn (a helper's
/// step), without counting it as one.
pub fn peek_turn(now_ms: u64, text: &str) -> TurnInfo {
    let log = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    TurnInfo {
        turn: log.turn,
        ..read_turn(&log, now_ms, text)
    }
}

/// Record a new user turn and say what came before it.
pub fn begin_turn(now_ms: u64, text: &str) -> TurnInfo {
    let mut log = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    let fp = fingerprint(text);
    let info = read_turn(&log, now_ms, text);
    log.weak_at = None;
    log.turn = info.turn;
    log.at_ms.push_back(now_ms);
    while log.at_ms.len() > TURN_LOG {
        log.at_ms.pop_front();
    }
    log.last_kind = Some(message_kind(text));
    log.last_fp = Some(fp);
    info
}

/// Tests that read or write the process-wide turn log take this first.
#[cfg(test)]
pub(super) static TURN_TESTS: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(super) fn reset_turns() {
    *TURNS.lock().unwrap_or_else(|e| e.into_inner()) = TurnLog::default();
}

/// Keep `start` as the turn's: the tool steps that follow it run on it.
pub fn remember(start: Start) {
    TURNS.lock().unwrap_or_else(|e| e.into_inner()).last_start = Some(start);
}

/// The start of the turn in progress, for a step that follows a tool result
/// (the same turn, so the same model: a swap between two steps would cost a
/// load for nothing).
pub fn continuing() -> Option<Start> {
    TURNS.lock().unwrap_or_else(|e| e.into_inner()).last_start
}

thread_local! {
    static START: Cell<Option<Start>> = const { Cell::new(None) };
}

/// Sets this thread's [`Start`] until dropped, for the load the turn makes.
pub struct StartGuard(Option<Start>);

impl StartGuard {
    pub fn set(start: Option<Start>) -> Self {
        StartGuard(START.with(|s| s.replace(start)))
    }
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        START.with(|s| s.set(self.0));
    }
}

/// The start of the turn this thread is loading for.
pub fn current() -> Option<Start> {
    START.with(Cell::get)
}

/// Where decisions are logged (`{config}/local`).
pub const LOG_FILE: &str = "routing.jsonl";
/// Lines older than this are dropped on the next write.
pub const LOG_KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

/// Structured fields written when a local model is loaded or swapped.
/// Optional on ordinary per-turn lines; always set on dedicated swap lines.
/// Never holds raw user text — conversation is a hash only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapFields<'a> {
    pub conversation_hash: Option<&'a str>,
    pub turn_index: Option<u32>,
    pub from_model: Option<&'a str>,
    pub to_model: Option<&'a str>,
    /// [`super::sticky::SwapTrigger::code`], `"cold_start"`, or `"none"`.
    pub trigger: &'a str,
    /// Short machine evidence (`structural`, `sustained:2`, `ctx:…`, …).
    pub evidence: &'a str,
}

/// One routing decision. It holds no words of the user's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision<'a> {
    pub at_ms: u64,
    pub start: Start,
    /// The catalog id (or file name) of the model that answers.
    pub model: &'a str,
    /// Why, in the words of the running-model row.
    pub reason: &'a str,
    pub free_mb: Option<u64>,
    pub cpu_pct: Option<u8>,
    pub on_battery: bool,
    /// Present when this line records a load or swap.
    pub swap: Option<SwapFields<'a>>,
}

impl Decision<'_> {
    pub fn line(&self) -> String {
        let mut v = serde_json::json!({
            "at": self.at_ms,
            "class": self.start.class.label(),
            "pressure": self.start.pressure.label(),
            "tier": self.start.tier.label(),
            "free_mb": self.free_mb,
            "cpu_pct": self.cpu_pct,
            "battery": self.on_battery,
            "model": self.model,
            "reason": self.reason,
            "escalated": self.start.escalated,
            "weak": self.start.weak,
            "ambiguous": self.start.ambiguous,
            "triaged": self.start.triaged,
        });
        if let (Some(swap), Some(obj)) = (&self.swap, v.as_object_mut()) {
            if let Some(h) = swap.conversation_hash {
                obj.insert("conversation_hash".into(), serde_json::json!(h));
            }
            if let Some(t) = swap.turn_index {
                obj.insert("turn_index".into(), serde_json::json!(t));
            }
            if let Some(from) = swap.from_model {
                obj.insert("from_model".into(), serde_json::json!(from));
            }
            if let Some(to) = swap.to_model {
                obj.insert("to_model".into(), serde_json::json!(to));
            }
            obj.insert("trigger".into(), serde_json::json!(swap.trigger));
            obj.insert("evidence".into(), serde_json::json!(swap.evidence));
        }
        v.to_string()
    }
}

/// Pending swap context from [`super::sticky::evaluate_residency`] for this thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSwap {
    pub conversation_hash: Option<String>,
    pub turn_index: u32,
    pub from_model: Option<String>,
    pub to_model: String,
    pub trigger: String,
    pub evidence: String,
}

thread_local! {
    static PENDING_SWAP: std::cell::RefCell<Option<PendingSwap>> =
        const { std::cell::RefCell::new(None) };
}

/// Remember the latest residency decision's swap context for routing.jsonl.
pub fn set_pending_swap(pending: PendingSwap) {
    PENDING_SWAP.with(|c| *c.borrow_mut() = Some(pending));
}

/// Clear any pending swap context (tests).
pub fn clear_pending_swap() {
    PENDING_SWAP.with(|c| *c.borrow_mut() = None);
}

/// Peek the pending swap context without clearing it.
pub fn pending_swap() -> Option<PendingSwap> {
    PENDING_SWAP.with(|c| c.borrow().clone())
}

/// Take and clear the pending swap context.
pub fn take_pending_swap() -> Option<PendingSwap> {
    PENDING_SWAP.with(|c| c.borrow_mut().take())
}

/// Hash of a conversation id for the routing log (never raw text).
/// Empty ids yield `None`.
pub fn conversation_hash(conversation_id: &str) -> Option<String> {
    let id = conversation_id.trim();
    if id.is_empty() {
        return None;
    }
    Some(nyx_core::learn::playbook_log::hash_run_id(id))
}

/// Append a decision to `{dir}/routing.jsonl` unless the same model was
/// already logged for the same turn, dropping lines older than
/// [`LOG_KEEP_MS`]. A write that fails is dropped: routing never waits on it.
pub fn log_decision(dir: &Path, d: &Decision<'_>) {
    {
        let mut log = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let key = (d.start.turn, d.model.to_string());
        if log.last_logged.as_ref() == Some(&key) {
            return;
        }
        log.last_logged = Some(key);
    }
    let _ = append_line(dir, d.at_ms, &d.line());
}

/// Append a structured swap / unload line (deferred tick or Quiet Hours).
/// Bypasses the per-turn model dedupe so a deferred load is never dropped.
/// A write that fails is dropped: routing never waits on it.
pub fn log_swap(
    dir: &Path,
    at_ms: u64,
    from_model: Option<&str>,
    to_model: Option<&str>,
    trigger: &str,
    evidence: &str,
    conversation_hash: Option<&str>,
    turn_index: Option<u32>,
) {
    let mut v = serde_json::Map::new();
    v.insert("at".into(), serde_json::json!(at_ms));
    if let Some(h) = conversation_hash {
        v.insert("conversation_hash".into(), serde_json::json!(h));
    }
    if let Some(t) = turn_index {
        v.insert("turn_index".into(), serde_json::json!(t));
    }
    if let Some(from) = from_model {
        v.insert("from_model".into(), serde_json::json!(from));
    }
    if let Some(to) = to_model {
        v.insert("to_model".into(), serde_json::json!(to));
        v.insert("model".into(), serde_json::json!(to));
    }
    v.insert("trigger".into(), serde_json::json!(trigger));
    v.insert("evidence".into(), serde_json::json!(evidence));
    let line = serde_json::Value::Object(v).to_string();
    let _ = append_line(dir, at_ms, &line);
}

fn append_line(dir: &Path, now_ms: u64, line: &str) -> std::io::Result<()> {
    let path = dir.join(LOG_FILE);
    let since = now_ms.saturating_sub(LOG_KEEP_MS);
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut out: String = old
        .lines()
        .filter(|l| {
            serde_json::from_str::<serde_json::Value>(l)
                .ok()
                .and_then(|v| v.get("at").and_then(serde_json::Value::as_u64))
                .is_some_and(|at| at >= since)
        })
        .map(|l| format!("{l}\n"))
        .collect();
    out.push_str(line);
    out.push('\n');
    std::fs::create_dir_all(dir)?;
    std::fs::write(path, out)
}

#[cfg(test)]
#[path = "light_start_tests.rs"]
mod tests;
