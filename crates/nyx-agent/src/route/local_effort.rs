//! Reasoning effort for the on-device model. llama-server's `GET /props`
//! says two things about how the model thinks, and the sidecar reads both
//! once after it starts ([`fetch_thinking`]):
//!
//! - `chat_template_caps.reasoning_effort_levels`: the `reasoning_effort`
//!   values the model's chat template renders differently from its own
//!   default, lowest first (b12017 and newer).
//! - `chat_template`: the template itself. One that reads `enable_thinking`
//!   (or a bare `thinking` flag) turns thinking on and off through
//!   `chat_template_kwargs`, which llama-server takes on every request.
//!
//! A local turn's effort comes from how hard its task is ([`effort_for`]):
//! light chat doesn't think, and each harder level thinks longer. The reply
//! cap holds that thinking and room for the answer, inside the window.
//!
//! An effort, a rung of [`EFFORT_LADDER`], goes out as
//! [`Thinking::plan`] says: `none` and `minimal` turn thinking off where the
//! template has the switch; `low` and up turn it on and send the nearest
//! listed level ([`nearest`]). A template with neither gets nothing, and the
//! model thinks as it always does.
//!
//! The template's default level is never in the list: a template that
//! defaults to `medium` and also renders `low` and `high` lists
//! `["low", "high"]`. So an effort exactly between two listed levels sends
//! no level and the template keeps its default.

use std::time::Duration;

use nyx_core::local_facts::routing::{Domain, ExecutionProfile, Level, Quirk, ThinkMode};
use nyx_core::model_registry::EFFORT_LADDER;
use serde_json::{json, Value};

use super::ladder::rung;

/// How long the one `/props` read may take.
pub const PROPS_TIMEOUT: Duration = Duration::from_secs(2);

/// How the running model's template thinks, from one `/props` read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Thinking {
    /// The `reasoning_effort` levels the template renders, lowest first.
    pub levels: Vec<String>,
    /// The template variable that turns thinking on and off, when it reads one.
    pub switch: Option<&'static str>,
}

/// What one local request sends for its effort.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sent {
    /// `reasoning_effort`: a level the template renders.
    pub effort: Option<String>,
    /// `chat_template_kwargs.{switch}`: thinking on or off.
    pub thinking: Option<(&'static str, bool)>,
}

impl Thinking {
    /// What a turn at effort `want` sends. `None` (or an effort off the
    /// ladder) sends nothing, so the template keeps its own default.
    pub fn plan(&self, want: Option<&str>) -> Sent {
        let Some(want) = want.filter(|w| rung(w).is_some()) else {
            return Sent::default();
        };
        let off = rung(want) <= rung("minimal");
        match self.switch {
            // Thinking off makes a level moot, so none goes with it.
            Some(switch) if off => Sent {
                effort: None,
                thinking: Some((switch, false)),
            },
            Some(switch) => Sent {
                effort: nearest(want, &self.levels),
                thinking: Some((switch, true)),
            },
            // No switch: the lowest listed level is as far down as it goes.
            None => Sent {
                effort: nearest(want, &self.levels),
                thinking: None,
            },
        }
    }
}

impl Sent {
    /// Put the effort on a `/v1/chat/completions` body.
    pub fn apply(&self, body: &mut Value) {
        if let Some(e) = &self.effort {
            body["reasoning_effort"] = json!(e);
        }
        if let Some((switch, on)) = self.thinking {
            body["chat_template_kwargs"] = json!({ switch: on });
        }
    }
}

/// `chat_template_caps.reasoning_effort_levels` of a `/props` reply. Empty
/// when the reply has no list (an older engine) or isn't JSON.
pub fn parse_levels(props_json: &str) -> Vec<String> {
    serde_json::from_str::<Value>(props_json)
        .map(|v| levels_of(&v))
        .unwrap_or_default()
}

fn levels_of(v: &Value) -> Vec<String> {
    v.get("chat_template_caps")
        .and_then(|c| c.get("reasoning_effort_levels"))
        .and_then(Value::as_array)
        .map(|levels| {
            levels
                .iter()
                .filter_map(Value::as_str)
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The thinking switch a chat template reads: `enable_thinking` (Qwen3,
/// GLM and the like), else a bare `thinking` flag tested in a Jinja
/// condition (`if thinking`, `thinking is defined`). Prose that only says
/// "thinking" is no switch.
fn template_switch(template: &str) -> Option<&'static str> {
    let words: Vec<&str> = template
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    if words.contains(&"enable_thinking") {
        return Some("enable_thinking");
    }
    let flag = words.iter().enumerate().any(|(i, w)| {
        *w == "thinking"
            && (i
                .checked_sub(1)
                .is_some_and(|p| matches!(words[p], "if" | "elif" | "not" | "and" | "or"))
                || words.get(i + 1) == Some(&"is"))
    });
    flag.then_some("thinking")
}

/// The levels and the switch of a `/props` reply. Empty when the reply has
/// neither, or isn't JSON.
pub fn parse_thinking(props_json: &str) -> Thinking {
    let Ok(v) = serde_json::from_str::<Value>(props_json) else {
        return Thinking::default();
    };
    Thinking {
        levels: levels_of(&v),
        switch: v
            .get("chat_template")
            .and_then(Value::as_str)
            .and_then(template_switch),
    }
}

/// The level of `levels` to send for the effort `want`: the same level when
/// listed, else the closest one on [`EFFORT_LADDER`]. `None` when `want` or
/// every level is off the ladder, when the list is empty, or when `want` sits
/// exactly between two listed levels (the template's own default).
pub fn nearest(want: &str, levels: &[String]) -> Option<String> {
    let want = rung(want)?;
    let mut best: Option<(usize, usize)> = None;
    let mut tie = false;
    for level in levels {
        let Some(r) = rung(level) else {
            continue;
        };
        let d = r.abs_diff(want);
        match best {
            Some((bd, _)) if d > bd => {}
            Some((bd, br)) if d == bd => {
                if r != br {
                    tie = true;
                }
            }
            _ => {
                best = Some((d, r));
                tie = false;
            }
        }
    }
    let (d, r) = best?;
    if tie && d > 0 {
        return None;
    }
    Some(EFFORT_LADDER[r].to_string())
}

/// Read how the model thinks from a running llama-server on loopback, with
/// its API key (`/props` answers 401 without it). Empty on any failure, so a
/// turn then sends no effort.
pub fn fetch_thinking(host: &str, port: u16, token: &str, timeout: Duration) -> Thinking {
    if !super::local_sidecar::is_loopback_host(host) {
        return Thinking::default();
    }
    let url_host = if host == "::1" { "[::1]" } else { host };
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: timeout,
        read: Some(timeout),
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    });
    let resp = agent
        .get(&format!(
            "http://{url_host}:{port}/props{}",
            if super::local_sidecar::pooled(token) {
                "?model=chat"
            } else {
                ""
            }
        ))
        .header("Authorization", &format!("Bearer {token}"))
        .call();
    match resp {
        Ok(r) if r.status() == 200 => {
            let text = r.into_string().unwrap_or_default();
            if let Ok(props) = serde_json::from_str::<Value>(&text) {
                crate::prompt::local::remember_startup(
                    &format!("http://{url_host}:{port}"),
                    token,
                    props,
                );
            }
            parse_thinking(&text)
        }
        _ => Thinking::default(),
    }
}

// ---- task level ----

/// What a local turn is asked to do, which sets its effort and reply room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Task {
    pub level: Level,
    pub domain: Domain,
}

thread_local! {
    static TASK: std::cell::Cell<Option<Task>> = const { std::cell::Cell::new(None) };
}

/// Hands the task of the turn this thread serves to the on-device request,
/// until dropped. Without one, [`task_for`] reads the turn itself.
pub struct TaskGuard(Option<Task>);

impl TaskGuard {
    pub fn set(task: Task) -> Self {
        TaskGuard(TASK.with(|t| t.replace(Some(task))))
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        TASK.with(|t| t.set(self.0));
    }
}

/// The task of `req`: the one a [`TaskGuard`] handed over, else a reading
/// of the newest ask. Tool steps don't move it, so the prompt stays the same
/// across one turn.
pub fn task_for(req: &crate::client::ResponsesRequest) -> Task {
    if let Some(task) = TASK.with(std::cell::Cell::get) {
        return task;
    }
    use super::light_start::TaskClass;
    use super::{action_intent, ask, local_scale};
    use nyx_core::local_skills::TaskKind;

    let (text, picture) = super::live::last_user_text(&req.input);
    let id = req.conversation_id.as_str();
    let helper = local_scale::helper_turn("", id);
    let mut prior = action_intent::prior_user_from_input(&req.input);
    // An app note after the ask leaves the ask itself among the earlier ones.
    if prior.last() == Some(&text) && !ends_on_ask(&req.input, &text) {
        prior.pop();
    }
    let coding = crate::code_guard::is_set(id) || crate::tools::coding::wants_on_device(id);
    let own = ask::own_words(&text).trim();
    let follows = |t: &str| crate::brain::is_follow_up(t) || ask::asks_redo(t);
    let earlier = follows(own)
        .then(|| prior.iter().rposition(|p| !follows(p)))
        .flatten();
    let mut task = match earlier {
        Some(at) => {
            let mut task = read_task(&prior[at], &prior[..at], picture, coding);
            if ask::asks_redo(own) {
                task.level = up(task.level);
            }
            task
        }
        None => read_task(own, &prior, picture, coding),
    };
    if helper || req.text_format.is_some() {
        task.level = task.level.max(Level::Standard);
    }
    match local_scale::current_need() {
        local_scale::Need::Hard => task.level = task.level.max(Level::Heavy),
        local_scale::Need::Background => task.level = task.level.max(Level::Standard),
        _ => {}
    }
    let start = super::light_start::current();
    match super::local_task::current_kind() {
        Some(TaskKind::Code) if start.is_none_or(|s| s.structural_coding) => {
            task.domain = Domain::Code;
            task.level = task.level.max(Level::Standard);
        }
        Some(TaskKind::Reason) => {
            if task.domain == Domain::Chat {
                task.domain = Domain::Reasoning;
            }
            task.level = task.level.max(Level::Standard);
        }
        Some(TaskKind::Long) => task.level = task.level.max(Level::Standard),
        _ => {}
    }
    if let Some(start) = start {
        if start.triaged
            && matches!(
                start.class,
                TaskClass::Coding | TaskClass::Agentic | TaskClass::HardReasoning
            )
        {
            task.level = task.level.max(Level::Standard);
        }
        if start.escalated && !ask::asks_redo(own) {
            task.level = up(task.level);
        }
    }
    let tier =
        local_scale::current_chat().or_else(|| local_scale::chat_tier(&text, false, helper, None));
    match tier {
        Some((local_scale::SpeedQuality::Quality, _)) => {
            task.level = task.level.max(Level::Heavy);
        }
        Some((local_scale::SpeedQuality::Speed, _)) => task.level = down(task.level),
        _ => {}
    }
    task
}

/// Whether the newest user message is the ask `text`.
fn ends_on_ask(input: &[crate::client::InputItem], text: &str) -> bool {
    use crate::client::{ContentPart, InputItem};
    input
        .iter()
        .rev()
        .find_map(|item| match item {
            InputItem::Message { role, content } if role == "user" => Some(content),
            _ => None,
        })
        .and_then(|c| c.first())
        .is_some_and(|part| {
            matches!(part, ContentPart::InputText(t) if crate::prefix_cache::visible_user_text(t) == text)
        })
}

fn up(level: Level) -> Level {
    match level {
        Level::Light => Level::Standard,
        Level::Standard => Level::Heavy,
        Level::Heavy | Level::Extreme => Level::Extreme,
    }
}

fn down(level: Level) -> Level {
    match level {
        Level::Light | Level::Standard => Level::Light,
        Level::Heavy => Level::Standard,
        Level::Extreme => Level::Heavy,
    }
}

/// Most words in an ask that still reads as light.
const LIGHT_WORDS: usize = 18;
/// An ask this long carries a document.
const DOCUMENT_TOKENS: u64 = 1_500;

// Cue lists are space-separated words.
const WORK_WORDS: &str = "why explain explaining compare comparison difference differences \
    versus vs summarize summarise summary review describe outline draft compose write create \
    build make generate implement design plan organize organise rename convert install \
    configure setup update edit fix delete remove check find calculate compute solve estimate \
    safe caused causes cause tips advice help every each all file files table spreadsheet \
    report essay story letter email emails code script function error bug tests loop percent \
    contract document research decide pros cons steps whether translate rewrite chart graph \
    trend instructions guide walk teach put send save move copy schedule";
const CARE_WORDS: &str = "legal illegal law lawsuit lawyer tax taxes medical medicine \
    medication dose dosage symptom symptoms pain headache fever rash diagnosis pregnant \
    invest investing investment savings loan mortgage debt salary password passwords \
    security encrypt encryption hacked malware virus delete wipe ssh firewall";
const HEAVY_WORDS: &str = "prove proof derive derivation analyze analyse evaluate critique \
    audit refactor migrate migration optimize optimise architecture reconcile tradeoffs \
    trade-offs comprehensive thorough detailed in-depth essay chapter novel screenplay \
    proposal thesis concurrency concurrent distributed entire probability";
const HEAVY_PHRASES: &[&str] = &[
    "step by step",
    "step-by-step",
    "in depth",
    "root cause",
    "expected number",
    "expected value",
    "memory leak",
    "thread safe",
    "rate limit",
];
const WRITE_VERBS: &str = "write draft compose rewrite reword proofread translate";
const WRITE_NOUNS: &str = "essay story poem haiku letter article report chapter speech blog \
    newsletter novel screenplay memoir typos grammar sentence";
const SHORT_WRITING: &str = "haiku joke message note caption tweet slogan translate typos \
    grammar reword shorter";
const CODE_WORDS: &str = "code codebase script function implement refactor regex api compile \
    compiler tests bug debug module python rust javascript typescript sql css html bash \
    docker dockerfile git parser cache middleware concurrency concurrent async repository \
    repo endpoint optimizer database";
const BUILD_VERBS: &str = "implement build create write port add design rewrite";
const MAKE_VERBS: &str = "implement build create write port design rewrite";
const AGENT_WORDS: &str = "organize organise rename install configure download folder folders \
    files inbox calendar remind reminder timer spreadsheet emails meeting laptop computer \
    invoices research audit";
const REASON_WORDS: &str = "prove proof derive calculate compute solve analyze analyse \
    evaluate probability pros cons whether decide";
const STEP_VERBS: &str = "find check compare gather collect build write list add put flag \
    verify explain propose defend argue fix update handle create summarize summarise \
    organize organise convert map identify";

/// The level and domain of one ask, from the readers the router has.
fn read_task(text: &str, prior: &[String], picture: bool, coding: bool) -> Task {
    use super::ask::{self, AskKind};
    use super::light_start::{self, TaskClass};
    use crate::brain::{Care, Intent};
    use nyx_core::local_skills::TaskKind;

    let own = ask::own_words(text).trim();
    if own.is_empty() {
        return Task {
            level: Level::Standard,
            domain: if coding { Domain::Code } else { Domain::Chat },
        };
    }
    let tokens = crate::tokens::estimate_tokens(own);
    let prior_refs = super::action_intent::prior_refs(prior);
    let read = ask::read(
        own,
        &ask::AskContext {
            ctx_tokens: tokens,
            needs_image: picture,
            prior_user: &prior_refs,
            ..Default::default()
        },
    );
    let class = light_start::classify(&light_start::Turn {
        class: ask::CHAT_CLASS,
        text: own,
        ctx_tokens: tokens,
        coding,
        picture,
        prior_user: &prior_refs,
    })
    .class;
    let cost = super::cost_aware::classify(&super::cost_aware::Signals {
        text: own,
        ask: Some(&read),
        class: ask::CHAT_CLASS,
        ctx_tokens: tokens,
        images: u32::from(picture),
        tools: true,
        ..Default::default()
    });
    let brief = crate::brain::classify(
        &crate::brain::BriefInput {
            text: own,
            recent: prior,
            ..Default::default()
        },
        None,
    );
    let kind = super::local_task::kind(ask::CHAT_CLASS, tokens, own);

    // A long paste is judged by its opening and closing lines.
    let lower = if own.len() > 4_000 {
        let head: String = own.chars().take(1_500).collect();
        let tail: Vec<char> = own.chars().rev().take(500).collect();
        format!("{head} {}", tail.into_iter().rev().collect::<String>())
    } else {
        own.to_string()
    }
    .to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '\''))
        .filter(|w| !w.is_empty())
        .collect();
    let count = own.split_whitespace().count();
    let cues = |set: &str| {
        set.split_whitespace()
            .filter(|cue| words.contains(cue))
            .count()
    };
    let has = |set: &str| cues(set) > 0;
    let first = words
        .iter()
        .copied()
        .find(|w| !matches!(*w, "please" | "hey" | "now" | "can" | "could" | "you"))
        .unwrap_or("");
    let opens = |set: &str| set.split_whitespace().any(|w| w == first);
    let numbers = own
        .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ':'))
        .filter(|w| w.chars().any(|c| c.is_ascii_digit()))
        .count();
    let long_piece = words.windows(2).any(|w| {
        let n: u64 = w[0].parse().unwrap_or(0);
        (w[1].starts_with("word") && n >= 800) || (w[1].starts_with("page") && n >= 4)
    });
    let clauses = lower.matches(',').count() + lower.matches(" and ").count();
    let steps = cues(STEP_VERBS);

    let structural = light_start::structural_coding_evidence(own, false);
    let code_cues = cues(CODE_WORDS);
    let writes = opens(WRITE_VERBS);
    let prose = kind == Some(TaskKind::Write) || (writes && has(WRITE_NOUNS));
    let agentic = has(AGENT_WORDS);
    let domain = if coding || structural || kind == Some(TaskKind::Code) {
        Domain::Code
    } else if tokens >= DOCUMENT_TOKENS
        || ask::needs_whole_chat(own)
        || has("document contract")
        || lower.contains("this article")
        || lower.contains("this report")
        || lower.contains("this conversation")
        || lower.contains("everything we")
        || lower.contains("what i said")
    {
        Domain::LongContext
    } else if (prose || has("typos grammar")) && code_cues == 0 {
        Domain::Writing
    } else if (agentic && code_cues == 0 && !writes)
        || brief.domain == "pc-health"
        || (read.kind == AskKind::Research && !writes)
    {
        Domain::Agentic
    } else if code_cues >= 2
        || (code_cues == 1 && opens(BUILD_VERBS))
        || matches!(read.kind, AskKind::CodeSmall | AskKind::CodeMulti)
        || (read.kind == AskKind::Debug && !writes)
        || (class == TaskClass::Coding && code_cues > 0)
    {
        Domain::Code
    } else if writes || has(WRITE_NOUNS) || kind == Some(TaskKind::Write) {
        Domain::Writing
    } else if matches!(read.kind, AskKind::Math | AskKind::Plan | AskKind::Design)
        || has(REASON_WORDS)
        || (numbers >= 2 && !has("timer alarm volume"))
        || (opens("should") && count > 6)
    {
        Domain::Reasoning
    } else if agentic
        || class == TaskClass::Agentic
        || cost
            .classes
            .contains(&super::cost_aware::TaskClass::Agentic)
        || super::action_intent::classify(own, &prior_refs).is_some()
        || (brief.intent == Intent::Task && opens("add open set turn check find create"))
    {
        Domain::Agentic
    } else if read.kind == AskKind::Creative
        || class == TaskClass::Summarize
        || lower.contains("this shorter")
    {
        Domain::Writing
    } else {
        Domain::Chat
    };

    let heavy_cues = cues(HEAVY_WORDS)
        + HEAVY_PHRASES.iter().filter(|p| lower.contains(*p)).count()
        + usize::from(long_piece);
    let careful = has(CARE_WORDS) || read.stakes != ask::Stakes::None;
    let builds = domain == Domain::Code && opens(MAKE_VERBS);
    let several = (steps >= 2 && clauses >= 2 && count >= 10)
        || (steps >= 1 && count >= 14 && has("every all whole entire"));
    let heavy = heavy_cues > 0
        || read.kind == AskKind::CodeMulti
        || (read.kind == AskKind::Design && read.d >= 0.6 && count > 10 && !writes)
        || (read.kind == AskKind::Math && read.effort >= ask::HIGH)
        || (builds && (clauses >= 2 || (clauses == 1 && count >= 14)))
        || (several && matches!(domain, Domain::Agentic | Domain::LongContext))
        || (opens("research") && count >= 8)
        || (careful && clauses >= 1 && count >= 14)
        || (cost.hard && count > 12)
        || (brief.care == Care::Critical && count > 14)
        || tokens > 6_000;

    let how = words.windows(2).any(|w| {
        w[0] == "how"
            && !matches!(
                w[1],
                "many" | "much" | "old" | "tall" | "far" | "are" | "is" | "was" | "big" | "long"
            )
    }) && !lower.contains("how do you say")
        && !lower.contains("how do i say");
    let work = has(WORK_WORDS)
        || how
        || numbers >= 2
        || own.contains(['=', '{', '`'])
        || (lower.contains("should i") && lower.contains(" or "))
        || (lower.contains(" and ") && count > 12)
        || (count > 10 && matches!(brief.intent, Intent::Task | Intent::Repair));
    let short_writing = domain == Domain::Writing
        && has(SHORT_WRITING)
        && !has("story essay report letter chapter")
        && count <= 24;
    let playful = has("joke jokes riddle riddles pun") && count <= 8 && numbers == 0;
    let casual = matches!(
        read.kind,
        AskKind::Greeting | AskKind::QuickFact | AskKind::Chat | AskKind::Creative
    ) || (read.kind == AskKind::Explain && count <= 12);
    let light = !coding
        && !careful
        && !cost.hard
        && !ask::asks_redo(own)
        && (playful
            || short_writing
            || (casual
                && !work
                && count <= LIGHT_WORDS
                && !matches!(
                    domain,
                    Domain::Code | Domain::Reasoning | Domain::LongContext
                )));

    let level = if read.d >= 0.7
        || tokens > 24_000
        || (heavy && heavy_cues >= 2 && count >= 16 && domain != Domain::Writing)
        || (heavy && count >= 22 && clauses >= 3)
    {
        Level::Extreme
    } else if heavy {
        Level::Heavy
    } else if light || (read.kind == AskKind::Greeting && !coding && count <= LIGHT_WORDS) {
        Level::Light
    } else {
        Level::Standard
    };
    Task { level, domain }
}

// ---- effort ----

/// The effort a local turn runs at, and the tokens it may think.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effort {
    /// A rung of [`EFFORT_LADDER`].
    pub rung: &'static str,
    /// Tokens of thinking.
    pub thinking: u64,
    /// The caller named this effort, so it goes out as named.
    pub fixed: bool,
}

impl Effort {
    pub fn off(&self) -> bool {
        rung(self.rung) <= rung("minimal")
    }

    fn at(r: usize, fixed: bool) -> Self {
        let r = r.min(EFFORT_LADDER.len() - 1);
        Effort {
            rung: EFFORT_LADDER[r],
            thinking: match r {
                0 => 64,
                1 => 128,
                2 => 512,
                3 => 1_536,
                4 => 4_096,
                _ => 8_192,
            },
            fixed,
        }
    }
}

/// The effort for a turn at `level`. `named` is an effort the person asked
/// for. `asked` is the request's own: `medium` and none leave the choice to
/// the level, anything lower is a caller saving effort, and anything higher
/// is a floor.
pub fn effort_for(level: Level, asked: Option<&str>, named: Option<&str>) -> Effort {
    if let Some(r) = named.and_then(rung) {
        return Effort::at(r, true);
    }
    let derived = match level {
        Level::Light => 0,
        Level::Standard => 3,
        Level::Heavy => 4,
        Level::Extreme => 5,
    };
    match asked.and_then(rung) {
        Some(r) if r < 3 => Effort::at(r, true),
        Some(r) if r > derived && r > 3 => Effort::at(r, false),
        _ => Effort::at(derived, false),
    }
}

/// The effort the person asked this chat to use for this kind of ask.
pub(crate) fn named_effort(req: &crate::client::ResponsesRequest) -> Option<String> {
    if req.conversation_id.is_empty() || (cfg!(test) && !crate::perm::config_pinned()) {
        return None;
    }
    let asks = super::task_steer::asks(&crate::perm::app_config_dir(), &req.conversation_id);
    if asks.iter().all(|a| a.effort.is_none()) {
        return None;
    }
    let (text, _) = super::live::last_user_text(&req.input);
    let kind = super::ask::read(&text, &super::ask::AskContext::default()).kind;
    super::task_steer::for_kind(&asks, kind).1
}

/// What one request sends for its thinking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Control {
    pub(crate) sent: Sent,
    /// The model thinks on this request.
    pub(crate) thinks: bool,
    /// Nothing says whether the model thinks.
    pub(crate) unknown: bool,
}

fn known_switch(flag: &str) -> Option<&'static str> {
    ["enable_thinking", "thinking"]
        .into_iter()
        .find(|f| *f == flag)
}

/// The level of a family's own list for effort `want`. Between two levels
/// the higher one wins.
fn family_level(want: &str, levels: &[String]) -> Option<String> {
    let want = rung(want)?;
    levels
        .iter()
        .filter_map(|l| rung(l).map(|r| (r, l)))
        .min_by_key(|(r, _)| (r.abs_diff(want), std::cmp::Reverse(*r)))
        .map(|(_, l)| l.clone())
}

/// How `effort` reaches a model. `seen` is what the running server's
/// template offers, when its template was read; it wins over the profile.
pub(crate) fn control(
    effort: Effort,
    profile: Option<&ExecutionProfile>,
    seen: Option<&Thinking>,
    template: Option<&str>,
) -> Control {
    let own = profile.map(|p| &p.thinking);
    let family_levels = own.map(|t| t.levels.as_slice()).unwrap_or_default();
    let read = template
        .filter(|t| !t.trim().is_empty())
        .map(nyx_core::local_starter::estimate::template_thinking);
    let switch = match seen {
        Some(s) => s.switch,
        None => own
            .filter(|t| t.mode == ThinkMode::Switch)
            .and_then(|t| t.switch.as_deref())
            .and_then(known_switch),
    };
    let seen_levels = seen.map(|s| s.levels.as_slice()).unwrap_or_default();
    let conflicts = profile.is_some_and(|p| p.quirks.contains(&Quirk::EffortConflictsWithSwitch));
    let level = if family_levels.is_empty() {
        nearest(effort.rung, seen_levels)
    } else {
        // The engine's list leaves out the template's default, so the
        // family's list is the whole one.
        family_level(effort.rung, family_levels)
    };
    if let Some(switch) = switch {
        let on = !effort.off();
        let level = level.filter(|_| on);
        let alone = conflicts && level.is_some() && own.is_some_and(|t| t.default_on);
        return Control {
            sent: Sent {
                effort: level,
                thinking: (!alone).then_some((switch, on)),
            },
            thinks: on,
            unknown: false,
        };
    }
    let mode = match (own, &read) {
        (Some(t), _) if t.mode != ThinkMode::Switch => Some(t.mode),
        (_, Some(t)) => Some(t.mode),
        (Some(_), None) => Some(ThinkMode::None),
        (None, None) => None,
    };
    let thinks = level.is_some() || matches!(mode, Some(ThinkMode::Always | ThinkMode::Levels));
    // A template that speaks of reasoning in a way not read here may think.
    let mode = mode.filter(|m| {
        own.is_some()
            || *m != ThinkMode::None
            || !template.is_some_and(|t| {
                ["reasoning", "think", "thought"]
                    .iter()
                    .any(|w| t.to_ascii_lowercase().contains(w))
            })
    });
    Control {
        sent: Sent {
            effort: level,
            thinking: None,
        },
        thinks,
        unknown: !thinks && mode.is_none(),
    }
}

// ---- output budget ----

/// Tokens one local reply may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// `max_tokens`: thinking and answer together.
    pub max_tokens: u64,
    /// The part of `max_tokens` thinking may use.
    pub thinking: u64,
}

/// What [`budget`] sizes a reply from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Room {
    pub(crate) task: Task,
    pub(crate) effort: Effort,
    /// The model thinks, so its thinking takes part of the reply.
    pub(crate) thinks: bool,
    /// The turn may write a file or a long tool argument.
    pub(crate) writes: bool,
    /// The reply length the model's card recommends.
    pub(crate) card: Option<u64>,
    pub(crate) window: u64,
    pub(crate) prompt: u64,
    /// Measured decode speed.
    pub(crate) tok_s: Option<f64>,
}

/// Longest thinking a slow machine is given, in seconds of decoding.
const THINK_SECS: f64 = 240.0;
/// Thinking every machine gets, however slow.
const THINK_FLOOR: u64 = 1_024;
/// Thinking a model that can't stop gets on a light turn.
const LIGHT_THINK: u64 = 512;

fn answer_room(task: Task, writes: bool) -> u64 {
    let long = writes
        || matches!(
            task.domain,
            Domain::Code | Domain::Writing | Domain::Agentic | Domain::LongContext
        );
    match (task.level, long) {
        (Level::Light, false) => 2_048,
        (Level::Light, true) | (Level::Standard, false) => 4_096,
        (Level::Standard, true) => 8_192,
        (Level::Heavy, false) => 8_192,
        (Level::Heavy, true) => 12_288,
        (Level::Extreme, _) => 16_384,
    }
}

/// Size a reply from the task, the card and the room left in the window.
/// Thinking sits inside `max_tokens` and leaves at least half for the answer
/// when the window is tight.
pub(crate) fn budget(room: &Room) -> Budget {
    let mut thinking = room.effort.thinking;
    if room.effort.off() && !room.effort.fixed && room.thinks {
        thinking = LIGHT_THINK;
    }
    if let Some(speed) = room.tok_s.filter(|s| s.is_finite() && *s > 0.0) {
        thinking = thinking.min(((speed * THINK_SECS) as u64).max(THINK_FLOOR));
    }
    let answer = answer_room(room.task, room.writes);
    let spent = if room.thinks { thinking } else { 0 };
    let reserve = super::local_fit::reply_reserve(room.window);
    let left = room
        .window
        .saturating_sub(room.prompt)
        .saturating_sub(room.window / 32)
        .max(reserve.min(room.window));
    let card = room.card.filter(|&c| c > 0).unwrap_or(u64::MAX);
    let max_tokens = (spent + answer).min(card).min(left);
    let keep = answer.min(max_tokens / 2);
    Budget {
        max_tokens,
        thinking: thinking.min(max_tokens - keep).max(1),
    }
}

/// `thinking` tokens inside a cap the caller fixed.
pub(crate) fn budget_within(max_tokens: u64, thinking: u64) -> Budget {
    Budget {
        max_tokens,
        thinking: thinking.min(max_tokens / 2).max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    /// The `/props` caps llama-server b12017 returned for a template that
    /// defaults to `medium` and renders `low` and `high` (trimmed to the caps).
    const PROPS_LOW_HIGH: &str = r#"{"chat_template_caps":{"supports_object_arguments":false,"supports_parallel_tool_calls":false,"supports_preserve_reasoning":false,"supports_reasoning_effort":true,"supports_string_content":true,"supports_system_role":true,"supports_tool_calls":false,"supports_tools":false,"supports_typed_content":false,"reasoning_effort_levels":["low","high"]},"total_slots":4}"#;

    #[test]
    fn props_levels_come_from_the_chat_template_caps() {
        assert_eq!(parse_levels(PROPS_LOW_HIGH), ["low", "high"]);
        // A template without effort, an older engine, and a broken reply.
        assert_eq!(
            parse_levels(r#"{"chat_template_caps":{"reasoning_effort_levels":[]}}"#),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_levels(r#"{"chat_template_caps":{"supports_tools":true}}"#),
            Vec::<String>::new()
        );
        assert_eq!(parse_levels("not json"), Vec::<String>::new());
        assert_eq!(
            parse_levels(
                r#"{"chat_template_caps":{"reasoning_effort_levels":["minimal",3," max "]}}"#
            ),
            ["minimal", "max"]
        );
    }

    #[test]
    fn an_effort_goes_out_as_the_nearest_level_the_model_renders() {
        let low_high = levels(&["low", "high"]);
        assert_eq!(nearest("high", &low_high).as_deref(), Some("high"));
        assert_eq!(nearest("xhigh", &low_high).as_deref(), Some("high"));
        assert_eq!(nearest("max", &low_high).as_deref(), Some("high"));
        assert_eq!(nearest("minimal", &low_high).as_deref(), Some("low"));
        assert_eq!(nearest("none", &low_high).as_deref(), Some("low"));
        // Between low and high is the template's own default: send nothing.
        assert_eq!(nearest("medium", &low_high), None);
        let all = levels(&["minimal", "low", "medium", "high", "xhigh", "max"]);
        assert_eq!(nearest("medium", &all).as_deref(), Some("medium"));
        assert_eq!(nearest("none", &all).as_deref(), Some("minimal"));
        let two = levels(&["medium", "high"]);
        assert_eq!(nearest("low", &two).as_deref(), Some("medium"));
        assert_eq!(nearest("xhigh", &two).as_deref(), Some("high"));
        // Case and spaces don't matter; the ladder's own spelling goes out.
        assert_eq!(
            nearest(" XHigh ", &levels(&["High"])).as_deref(),
            Some("high")
        );
        // Duplicate entries of the same rung are not a tie.
        assert_eq!(
            nearest("medium", &levels(&["low", "Low"])).as_deref(),
            Some("low")
        );
    }

    #[test]
    fn no_list_or_an_unknown_effort_sends_nothing() {
        assert_eq!(nearest("high", &[]), None);
        assert_eq!(nearest("high", &levels(&["turbo"])), None);
        assert_eq!(nearest("fast", &levels(&["low", "high"])), None);
    }

    #[test]
    fn levels_are_read_only_from_loopback() {
        assert_eq!(
            fetch_thinking("192.0.2.1", 80, "sk-abcdefghijklmnopqrstuv", PROPS_TIMEOUT),
            Thinking::default()
        );
    }

    /// A Qwen3-style template: `enable_thinking` decides, no effort levels.
    const PROPS_QWEN: &str = r#"{"chat_template":"{%- if enable_thinking is defined and enable_thinking is false %}{{- '<think>\n\n</think>\n\n' }}{%- endif %}","chat_template_caps":{"supports_reasoning_effort":false},"total_slots":1}"#;
    /// A DeepSeek-V3.1-style template: a bare `thinking` flag.
    const PROPS_FLAG: &str = r#"{"chat_template":"{% if not thinking is defined %}{% set thinking = false %}{% endif %}{% if thinking %}<think>{% else %}</think>{% endif %}"}"#;

    #[test]
    fn the_thinking_switch_comes_from_the_chat_template() {
        assert_eq!(
            parse_thinking(PROPS_QWEN),
            Thinking {
                levels: Vec::new(),
                switch: Some("enable_thinking"),
            }
        );
        assert_eq!(parse_thinking(PROPS_FLAG).switch, Some("thinking"));
        assert_eq!(
            parse_thinking(PROPS_LOW_HIGH),
            Thinking {
                levels: levels(&["low", "high"]),
                switch: None,
            }
        );
        // Prose that only says "thinking" is no switch, nor is a longer name.
        assert_eq!(
            parse_thinking(
                r#"{"chat_template":"Show your thinking step by step. {{ thinking_budget }}"}"#
            )
            .switch,
            None
        );
        assert_eq!(parse_thinking("not json"), Thinking::default());
    }

    fn body(sent: &Sent) -> Value {
        let mut b = json!({"model": "local"});
        sent.apply(&mut b);
        b
    }

    #[test]
    fn none_and_minimal_turn_thinking_off_and_low_and_up_turn_it_on() {
        let qwen = parse_thinking(PROPS_QWEN);
        for off in ["none", "minimal"] {
            assert_eq!(
                body(&qwen.plan(Some(off))),
                json!({"model": "local", "chat_template_kwargs": {"enable_thinking": false}})
            );
        }
        for on in ["low", "medium", "high", "xhigh", "max"] {
            assert_eq!(
                body(&qwen.plan(Some(on))),
                json!({"model": "local", "chat_template_kwargs": {"enable_thinking": true}})
            );
        }
        // No effort, or one off the ladder: the template's own default.
        assert_eq!(qwen.plan(None), Sent::default());
        assert_eq!(qwen.plan(Some("fast")), Sent::default());
        assert_eq!(
            body(&parse_thinking(PROPS_FLAG).plan(Some("none"))),
            json!({"model": "local", "chat_template_kwargs": {"thinking": false}})
        );
    }

    #[test]
    fn a_switch_and_levels_together_send_both_on_and_only_the_switch_off() {
        let both = Thinking {
            levels: levels(&["low", "high"]),
            switch: Some("enable_thinking"),
        };
        assert_eq!(
            body(&both.plan(Some("xhigh"))),
            json!({
                "model": "local",
                "reasoning_effort": "high",
                "chat_template_kwargs": {"enable_thinking": true}
            })
        );
        assert_eq!(
            body(&both.plan(Some("minimal"))),
            json!({"model": "local", "chat_template_kwargs": {"enable_thinking": false}})
        );
        // Without a switch, the lowest level is as low as it goes.
        let levels_only = Thinking {
            levels: levels(&["low", "high"]),
            switch: None,
        };
        assert_eq!(
            body(&levels_only.plan(Some("none"))),
            json!({"model": "local", "reasoning_effort": "low"})
        );
        assert_eq!(
            body(&Thinking::default().plan(Some("high"))),
            json!({"model": "local"})
        );
    }
}

#[cfg(test)]
mod task_tests {
    use super::*;

    fn room(level: Level, domain: Domain) -> Room {
        Room {
            task: Task { level, domain },
            effort: effort_for(level, Some("medium"), None),
            thinks: true,
            writes: false,
            card: None,
            window: 131_072,
            prompt: 1_000,
            tok_s: None,
        }
    }

    fn sized(room: &Room) -> (u64, u64) {
        let b = budget(room);
        (b.max_tokens, b.thinking)
    }

    #[test]
    fn each_level_thinks_longer_than_the_one_below() {
        let got: Vec<_> = [Level::Light, Level::Standard, Level::Heavy, Level::Extreme]
            .into_iter()
            .map(|l| {
                let e = effort_for(l, Some("medium"), None);
                (e.rung, e.thinking)
            })
            .collect();
        assert_eq!(
            got,
            [
                ("none", 64),
                ("medium", 1536),
                ("high", 4096),
                ("xhigh", 8192)
            ]
        );
        assert_eq!(effort_for(Level::Heavy, None, None).rung, "high");
    }

    #[test]
    fn a_callers_own_effort_still_counts() {
        assert_eq!(effort_for(Level::Heavy, Some("low"), None).rung, "low");
        assert_eq!(effort_for(Level::Light, Some("high"), None).rung, "high");
        assert_eq!(effort_for(Level::Extreme, Some("high"), None).rung, "xhigh");
        assert_eq!(
            effort_for(Level::Light, Some("medium"), Some("medium")).rung,
            "medium"
        );
    }

    #[test]
    fn the_budget_holds_thinking_and_an_answer() {
        assert_eq!(sized(&room(Level::Standard, Domain::Chat)), (5632, 1536));
        assert_eq!(sized(&room(Level::Heavy, Domain::Code)), (16384, 4096));
        assert_eq!(
            sized(&room(Level::Extreme, Domain::Reasoning)),
            (24576, 8192)
        );
        let light = Room {
            thinks: false,
            ..room(Level::Light, Domain::Chat)
        };
        assert_eq!(sized(&light), (2048, 64));
        assert_eq!(sized(&room(Level::Light, Domain::Chat)), (2560, 512));
    }

    #[test]
    fn the_card_the_window_and_the_speed_bound_the_budget() {
        let heavy = room(Level::Heavy, Domain::Code);
        assert_eq!(
            sized(&Room {
                card: Some(8192),
                ..heavy
            }),
            (8192, 4096)
        );
        assert_eq!(
            sized(&Room {
                window: 8192,
                prompt: 3936,
                ..heavy
            }),
            (4000, 2000)
        );
        assert_eq!(
            sized(&Room {
                window: 8192,
                prompt: 8000,
                ..heavy
            }),
            (2048, 1024)
        );
        assert_eq!(
            sized(&Room {
                tok_s: Some(10.0),
                ..heavy
            }),
            (14688, 2400)
        );
        assert_eq!(
            sized(&Room {
                tok_s: Some(1.0),
                ..heavy
            }),
            (13312, 1024)
        );
        assert_eq!(budget_within(4096, 4096).thinking, 2048);
    }

    #[test]
    fn the_running_template_wins_over_the_profile() {
        let facts = nyx_core::local_facts::routing::current();
        let qwen = facts.profile("qwen3");
        let on = effort_for(Level::Standard, None, None);
        let off = effort_for(Level::Light, None, None);

        let unseen = control(off, qwen, None, None);
        assert_eq!(unseen.sent.thinking, Some(("enable_thinking", false)));
        assert!(!unseen.thinks);

        let plain = Thinking::default();
        let always = control(off, qwen, Some(&plain), Some("<think>"));
        assert_eq!(always.sent, Sent::default());
        assert!(always.thinks);
        let never = control(on, qwen, Some(&plain), Some("{{ messages }}"));
        assert!(!never.thinks && !never.unknown);

        assert!(control(on, None, None, None).unknown);
        assert!(control(on, None, Some(&plain), Some("{{ reasoning }}")).unknown);

        let levels = Thinking {
            levels: vec!["low".into(), "high".into()],
            switch: None,
        };
        let heavy = effort_for(Level::Heavy, None, None);
        assert_eq!(
            control(heavy, None, Some(&levels), None)
                .sent
                .effort
                .as_deref(),
            Some("high")
        );
    }

    #[test]
    fn asks_are_read_for_their_level() {
        for (ask, level, domain) in [
            ("hey there!", Level::Light, Domain::Chat),
            ("What should I have for lunch?", Level::Light, Domain::Chat),
            ("Why do cats purr?", Level::Standard, Domain::Chat),
            (
                "Write a cover letter for a nurse.",
                Level::Standard,
                Domain::Writing,
            ),
            (
                "Write a python function that adds two numbers.",
                Level::Standard,
                Domain::Code,
            ),
            (
                "Organize the files in my downloads folder by type.",
                Level::Standard,
                Domain::Agentic,
            ),
            (
                "Prove that there are infinitely many primes.",
                Level::Heavy,
                Domain::Reasoning,
            ),
            (
                "Analyze the root cause of these outages and propose a migration plan for every service we run today.",
                Level::Extreme,
                Domain::Reasoning,
            ),
        ] {
            assert_eq!(
                read_task(ask, &[], false, false),
                Task { level, domain },
                "{ask}"
            );
        }
        assert_eq!(
            read_task("is it legal to park here?", &[], false, false).level,
            Level::Standard
        );
        assert_eq!(
            read_task("hey there!", &[], false, true),
            Task {
                level: Level::Standard,
                domain: Domain::Code
            }
        );
    }
}
