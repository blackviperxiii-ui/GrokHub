//! Fit a chat request into the on-device model's context window.
//!
//! Grok gets the whole prompt: system, every offered tool and the full
//! history. A local model often runs with a 4k to 16k window, so the same
//! request would not fit. [`fit`] shrinks only what it must, in this order,
//! and stops as soon as the request fits with room left for the reply:
//!
//! 1. Tools: keep the core workspace and web tools, `tool_search` (its
//!    index cut to the names) and `load_tool_schema`, so a deferred tool can
//!    still be found and loaded, and any the caller must keep (required fields only).
//!    A chat also keeps the few tools this turn loaded or asks for, with
//!    their arguments and shorter descriptions.
//!    A coding turn also keeps its code navigation, checklist and multi-hunk
//!    edit tools ([`CODING_CORE_TOOLS`]). With the network down the web
//!    tools are not core: they go with the rest ([`WEB_TOOLS`]).
//! 2. System: drop the optional guidance sections, project chat's always-on
//!    skills last. Safety, memory, the cabin rules, the personality and
//!    AGENTS.md stay.
//! 3. Older user turns lose the per-turn cabin notes (the newest keeps them).
//! 4. AGENTS.md: at most a quarter of the window, cut at a line, saying so.
//! 5. History: keep the newest whole turns that fit, and say earlier turns
//!    were left out.
//! 6. Still too big: this turn's own tools go, least needed first, then the
//!    spare core tools go ([`SPARE_TOOLS`], including
//!    `web_fetch` last), then remaining tool schemas shrink to required
//!    fields, then AGENTS.md gives way.
//!
//! The saved chat is never changed; only the request sent to the device is.
//!
//! Trims are sticky per chat: what one turn cut stays cut on the next, and
//! the history boundary only moves forward, in steps that leave a quarter of
//! the room free. The prefix the server cached then stays the same from turn
//! to turn, so it reuses its KV instead of reading the whole prompt again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use super::local_autoconfig::{self as autoconfig, Ceiling, GovState, LaunchArgs};
use super::local_ladder::records;
use super::local_sidecar;
use crate::client::{ContentPart, InputItem, ResponsesRequest};
use crate::compact::estimate_input_tokens;

/// Tools an on-device turn keeps when the full list does not fit.
pub const CORE_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "glob",
    "write",
    "search_replace",
    "run_terminal_command",
    "web_search",
    "web_fetch",
    "get_command_or_subagent_output",
    // Without these a deferred tool (web_fetch, which web_search points at)
    // can't be found or loaded on a small window at all.
    "tool_search",
    "load_tool_schema",
];

/// Core tools that go, in this order, when nothing else is left to cut:
/// the background-output reader, then the finders the shell also covers,
/// then `web_fetch` (still reachable through `tool_search` + `load_tool_schema`).
/// `web_search` stays offered so a talk turn is never told it can search
/// without the tool in the list.
pub const SPARE_TOOLS: &[&str] = &[
    "get_command_or_subagent_output",
    "glob",
    "grep",
    "list_dir",
    "web_fetch",
];

/// Kept beside [`CORE_TOOLS`] on a coding turn: the code graph, diagnostics,
/// the checklist and the edit that takes several hunks in one call. A coding
/// model loses its way without them long before it misses the web.
pub const CODING_CORE_TOOLS: &[&str] = &[
    "repo_map",
    "code_explore",
    "lsp",
    "todo_write",
    "multi_edit",
];

/// Tools that need the network. With it down they are neither core nor
/// spare: a small window has no room for tools that can't answer.
pub const WEB_TOOLS: &[&str] = &["web_search", "web_fetch"];

/// What kind of turn a request is fitted for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Turn {
    coding: bool,
    offline: bool,
}

impl Turn {
    /// `name` stays when the tool list is cut to the core.
    fn core(self, name: &str) -> bool {
        if self.offline && WEB_TOOLS.contains(&name) {
            return false;
        }
        CORE_TOOLS.contains(&name) || (self.coding && CODING_CORE_TOOLS.contains(&name))
    }
}

/// System sections that are guidance, not safety, dropped in this order.
/// Project chat's always-on skills (about 10k tokens) go last, so they stay
/// whenever cutting the small sections is enough.
const OPTIONAL_SECTIONS: &[&str] = &[
    "formatting",
    "tools",
    "skills",
    "work_policy",
    "turn_endings",
    "communication",
    crate::prompt::CODE_SKILLS_SECTION,
];

/// Said in the system message when older turns were folded into the recap.
pub const TRIMMED_NOTE: &str =
    "Earlier turns are summarized above. Use them; don't ask the user to repeat anything.";

/// Room kept for the model's reply: a quarter of the window, 512 to 4096 tokens.
pub fn reply_reserve(n_ctx: u64) -> u64 {
    (n_ctx / 4).clamp(512, 4096)
}

/// Tokens one picture a launch with its vision projector reads takes on the
/// device: Gemma 4 uses up to about this many per picture, more than the
/// cloud estimate ([`crate::tokens::IMAGE_TOKEN_ESTIMATE`]).
pub const LOCAL_IMAGE_TOKENS: u64 = 1_120;

/// [`estimate_input_tokens`] with each picture counted at
/// [`LOCAL_IMAGE_TOKENS`].
fn input_tokens(items: &[crate::client::InputItem]) -> u64 {
    let pictures = items
        .iter()
        .map(|i| match i {
            crate::client::InputItem::Message { content, .. } => content
                .iter()
                .filter(|p| matches!(p, crate::client::ContentPart::InputImage(_)))
                .count() as u64,
            _ => 0,
        })
        .sum::<u64>();
    let extra = LOCAL_IMAGE_TOKENS.saturating_sub(crate::tokens::IMAGE_TOKEN_ESTIMATE);
    estimate_input_tokens(items).saturating_add(pictures.saturating_mul(extra))
}

/// Estimated prompt tokens for a request: messages plus tool schemas.
pub fn request_tokens(req: &ResponsesRequest) -> u64 {
    let tools: u64 = req
        .tools
        .iter()
        .map(|t| serde_json::to_vec(t).map(|b| b.len() as u64).unwrap_or(0))
        .sum();
    input_tokens(&req.input).saturating_add(tools.div_ceil(4))
}

/// What [`fit`] changed, for the route log and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fitted {
    pub tools_cut: bool,
    pub system_cut: bool,
    pub notes_cut: bool,
    pub agents_cut: bool,
    pub turns_dropped: usize,
    /// The newest message alone was longer than the window: its middle went.
    pub newest_clipped: bool,
}

/// What earlier turns of one chat cut, applied again before anything else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Sticky {
    /// The chat's first message after the system ones; another start (a
    /// new or rewound chat) begins clean.
    start: u64,
    /// The largest window these cuts were made for; a bigger one starts clean.
    n_ctx: u64,
    tools: bool,
    /// How many of [`SPARE_TOOLS`], in order, are cut.
    spare: usize,
    /// How many of [`OPTIONAL_SECTIONS`], in order, are cut.
    sections: usize,
    notes: bool,
    /// AGENTS.md's token cap.
    agents: Option<u64>,
    /// Messages after the system ones left out.
    dropped: usize,
}

/// Chats remembered at once; the oldest goes first.
const STICKY_CHATS: usize = 64;

type StickyMap = std::sync::Mutex<std::collections::VecDeque<(String, Sticky)>>;

fn sticky_map() -> &'static StickyMap {
    static M: std::sync::OnceLock<StickyMap> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// A hash of the first message after the system ones.
fn chat_start(input: &[InputItem]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    input
        .iter()
        .find(|item| !matches!(item, InputItem::Message { role, .. } if role == "system"))
        .map(|item| format!("{item:?}"))
        .hash(&mut h);
    h.finish()
}

/// Shrink `req` until it fits `n_ctx` with [`reply_reserve`] left over,
/// starting from what this chat's earlier turns already cut. `is_coding`
/// keeps [`CODING_CORE_TOOLS`] through a tool cut; `is_offline` (the
/// router's cached network state, never a probe) lets [`WEB_TOOLS`] go.
pub fn fit(
    req: &ResponsesRequest,
    n_ctx: u64,
    is_coding: bool,
    is_offline: bool,
) -> (ResponsesRequest, Fitted) {
    fit_keeping(req, n_ctx, &[], is_coding, is_offline)
}

/// [`fit`], keeping `keep` beside [`CORE_TOOLS`] when the tools are cut
/// (`image_generate` when this computer can draw).
pub fn fit_keeping(
    req: &ResponsesRequest,
    n_ctx: u64,
    keep: &[&str],
    is_coding: bool,
    is_offline: bool,
) -> (ResponsesRequest, Fitted) {
    let key = req.conversation_id.as_str();
    let turn = Turn {
        coding: is_coding,
        offline: is_offline,
    };
    let (out, done, next) = fit_from(req, n_ctx, prior_cuts(req, n_ctx), keep, turn);
    if !key.is_empty() {
        let mut m = sticky_map().lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|(k, _)| k != key);
        if m.len() >= STICKY_CHATS {
            m.pop_front();
        }
        m.push_back((key.to_string(), next));
    }
    (out, done)
}

/// Whether [`fit`] would get `req` into `n_ctx` with its newest message whole.
/// It changes neither the request nor what the chat's later turns cut, so the
/// router can ask it before it picks a side.
pub fn would_fit(req: &ResponsesRequest, n_ctx: u64) -> bool {
    let (out, done, _) = fit_from(req, n_ctx, prior_cuts(req, n_ctx), &[], Turn::default());
    !done.newest_clipped && request_tokens(&out) <= n_ctx.saturating_sub(reply_reserve(n_ctx))
}

/// What this chat's earlier turns cut for this window.
fn prior_cuts(req: &ResponsesRequest, n_ctx: u64) -> Sticky {
    let key = req.conversation_id.as_str();
    let start = chat_start(&req.input);
    (!key.is_empty())
        .then(|| {
            let m = sticky_map().lock().unwrap_or_else(|e| e.into_inner());
            m.iter().find(|(k, _)| k == key).map(|(_, s)| s.clone())
        })
        .flatten()
        .filter(|s| s.start == start && n_ctx <= s.n_ctx)
        .unwrap_or(Sticky {
            start,
            n_ctx,
            ..Default::default()
        })
}

fn fit_from(
    req: &ResponsesRequest,
    n_ctx: u64,
    mut s: Sticky,
    keep: &[&str],
    turn: Turn,
) -> (ResponsesRequest, Fitted, Sticky) {
    let budget = n_ctx.saturating_sub(reply_reserve(n_ctx));
    let mut out = req.clone();
    let mut done = Fitted::default();
    let fits = |out: &ResponsesRequest| request_tokens(out) <= budget;
    let mut kept: Vec<String> = Vec::new();
    if s.tools || !fits(&out) {
        let before = out.tools.len();
        // Offline, a web tool this chat disclosed is no extra worth room either.
        let extras = crate::local_harness::disclosure::kept_extras(&req.conversation_id, &|n| {
            turn.core(n) || (turn.offline && WEB_TOOLS.contains(&n))
        });
        // The most needed one always stays for now; the others only while
        // together they leave the history its room.
        let mut spent = 0;
        for e in extras {
            if keep.contains(&e.as_str()) {
                continue;
            }
            let Some(t) = out
                .tools
                .iter_mut()
                .find(|t| t["name"].as_str() == Some(&e))
            else {
                continue;
            };
            brief(t, budget / 16);
            let size = t.to_string().len() as u64 / 4;
            if kept.is_empty() || spent + size <= budget / 8 {
                spent += size;
                kept.push(e);
            }
        }
        out.tools.retain(|t| {
            t["name"]
                .as_str()
                .is_some_and(|n| kept.iter().any(|e| e == n))
                || t["name"]
                    .as_str()
                    .is_some_and(|name| turn.core(name) || keep.contains(&name))
        });
        done.tools_cut = out.tools.len() < before;
        for t in out.tools.iter_mut() {
            names_only_index(t, &[]);
            if t["name"].as_str().is_some_and(|name| keep.contains(&name)) {
                required_only(t);
            }
        }
        s.tools = true;
    }
    for (i, section) in OPTIONAL_SECTIONS.iter().enumerate() {
        if i >= s.sections && fits(&out) {
            break;
        }
        done.system_cut |= strip_system_section(&mut out.input, section);
        s.sections = s.sections.max(i + 1);
    }
    if s.notes || !fits(&out) {
        done.notes_cut = strip_older_notes(&mut out.input);
        s.notes = true;
    }
    // AGENTS.md can be many thousand tokens: give it at most a quarter first.
    if s.agents.is_some() || !fits(&out) {
        let cap = s.agents.map_or(budget / 4, |c| c.min(budget / 4));
        done.agents_cut = cap_agents(&mut out.input, cap);
        s.agents = Some(cap);
    }
    if s.dropped > 0 || !fits(&out) {
        done.turns_dropped = keep_recent_turns(&mut out, budget, s.dropped);
        s.dropped = done.turns_dropped;
    }
    // Only the newest turn is left and it still doesn't fit.
    while !fits(&out)
        && let Some(name) = kept.pop()
    {
        out.tools.retain(|t| t["name"].as_str() != Some(&name));
        done.tools_cut = true;
    }
    // A spare tool the model just loaded by name stays for this turn.
    let loaded = if s.spare > 0 || !fits(&out) {
        crate::local_harness::disclosure::loaded_now(&req.conversation_id)
    } else {
        Vec::new()
    };
    for (i, name) in SPARE_TOOLS.iter().enumerate() {
        if i >= s.spare && fits(&out) {
            break;
        }
        let before = out.tools.len();
        if i >= s.spare || !loaded.iter().any(|n| n == name) {
            out.tools.retain(|t| t["name"].as_str() != Some(name));
        }
        done.tools_cut |= out.tools.len() < before;
        s.spare = s.spare.max(i + 1);
    }
    // Chat file-tool schemas grew past a bare 4k fit by a couple of tokens
    // once SPARE_TOOLS are gone; shrink those schemas the way a kept picture
    // tool already is. Leave `tool_search` / `load_tool_schema` / `web_search`
    // alone so deferred tools stay reachable and talk turns keep the lookup.
    if !fits(&out) {
        const TRIM: &[&str] = &[
            "read_file",
            "write",
            "search_replace",
            "multi_edit",
            "run_terminal_command",
        ];
        for t in out.tools.iter_mut() {
            if t["name"].as_str().is_some_and(|name| TRIM.contains(&name)) {
                required_only(t);
            }
        }
        done.tools_cut = true;
    }
    let over = request_tokens(&out).saturating_sub(budget);
    if over > 0 {
        let agents = agents_tokens(&out.input);
        let cap = agents.saturating_sub(over);
        done.agents_cut |= cap_agents(&mut out.input, cap);
        s.agents = Some(s.agents.map_or(cap, |c| c.min(cap)));
    }
    // One message alone longer than the window (a pasted log): its cabin
    // notes go first (the next turn brings fresh ones), then its middle, so
    // its start and end reach the device instead of a refusal.
    if request_tokens(&out) > budget && drop_newest_notes(&mut out.input) {
        done.notes_cut = true;
    }
    let over = request_tokens(&out).saturating_sub(budget);
    if over > 0 {
        done.newest_clipped = clip_newest_user(&mut out.input, over);
    }
    (out, done, s)
}

/// Where `tool_search`'s description starts its `name — blurb` lines.
const INDEX_AT: &str = "Full deferred index:\n";

/// `tool_search` with its index cut to the tool names: a small window still
/// reaches every deferred tool for a fraction of the tokens.
pub(crate) fn names_only_index(tool: &mut serde_json::Value, also: &[&str]) {
    if tool["name"].as_str() != Some(crate::tools::registry::TOOL_SEARCH) {
        return;
    }
    let Some((_, index)) = tool["description"]
        .as_str()
        .and_then(|d| d.split_once(INDEX_AT))
    else {
        return;
    };
    let names: Vec<&str> = index
        .lines()
        .filter_map(|l| l.split(" — ").next())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .chain(also.iter().copied())
        .collect();
    tool["description"] = format!(
        "Search deferred tools by name or toolset, then load_tool_schema. Deferred tools: {}",
        names.join(", ")
    )
    .into();
}

/// A tool kept beside the core: its first sentence and required fields.
fn required_only(tool: &mut serde_json::Value) {
    if let Some(desc) = tool["description"].as_str() {
        let first = desc.split_once(". ").map_or(desc, |(first, _)| first);
        tool["description"] = format!("{}.", first.trim_end_matches('.')).into();
    }
    let required: Vec<String> = tool["parameters"]["required"]
        .as_array()
        .map(|r| {
            r.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if let Some(props) = tool["parameters"]["properties"].as_object_mut() {
        props.retain(|name, _| required.contains(name));
        for prop in props.values_mut() {
            if let Some(prop) = prop.as_object_mut() {
                prop.remove("description");
            }
        }
    }
}

/// A tool this turn needs: every argument stays, since many tools mark the
/// ones they work with optional. Descriptions shrink to a sentence, and past
/// `max_tokens` the arguments lose theirs.
fn brief(tool: &mut serde_json::Value, max_tokens: u64) {
    if let Some(desc) = tool["description"].as_str() {
        tool["description"] = lead(desc, 240).into();
    }
    if let Some(params) = tool.get_mut("parameters") {
        brief_schema(params, Some(100));
    }
    if tool.to_string().len() as u64 / 4 > max_tokens
        && let Some(params) = tool.get_mut("parameters")
    {
        brief_schema(params, None);
    }
}

fn brief_schema(schema: &mut serde_json::Value, max: Option<usize>) {
    match schema {
        serde_json::Value::Object(fields) => {
            if let Some(desc) = fields.get("description").and_then(|d| d.as_str()) {
                match max {
                    Some(max) => {
                        let short = lead(desc, max);
                        fields.insert("description".into(), short.into());
                    }
                    None => {
                        fields.remove("description");
                    }
                }
            }
            // An argument may itself be called `description`.
            fields.values_mut().for_each(|v| brief_schema(v, max));
        }
        serde_json::Value::Array(all) => all.iter_mut().for_each(|v| brief_schema(v, max)),
        _ => {}
    }
}

/// `desc` whole when it fits in `max` bytes, else its first sentence (with
/// the next when that one is only a label, "Tier 1."), cut at a word.
fn lead(desc: &str, max: usize) -> String {
    let desc = desc.trim();
    if desc.len() <= max {
        return desc.to_string();
    }
    let end = desc
        .match_indices(". ")
        .map(|(at, _)| at + 1)
        .find(|end| *end >= 24)
        .unwrap_or(desc.len());
    let first = &desc[..end];
    if first.len() <= max {
        return first.to_string();
    }
    let mut cut = max;
    while !first.is_char_boundary(cut) {
        cut -= 1;
    }
    let cut = first[..cut].rfind(' ').unwrap_or(cut);
    format!("{}…", first[..cut].trim_end_matches([',', ';', ':', ' ']))
}

/// The newest user message's text, when it has one.
fn newest_user_text(input: &mut [InputItem]) -> Option<&mut String> {
    input.iter_mut().rev().find_map(|item| match item {
        InputItem::Message { role, content } if role == "user" => {
            content.iter_mut().find_map(|c| match c {
                ContentPart::InputText(t) => Some(t),
                _ => None,
            })
        }
        _ => None,
    })
}

/// Drop the cabin-notes wrapper from the newest user message.
fn drop_newest_notes(input: &mut [InputItem]) -> bool {
    let Some(text) = newest_user_text(input) else {
        return false;
    };
    let typed = without_notes(text);
    if typed.len() == text.len() {
        return false;
    }
    *text = typed.to_string();
    true
}

/// Stands in for the middle [`clip_newest_user`] cut.
pub const CLIPPED_NOTE: &str =
    "characters of this message were left out in the middle to fit the on-device model";

/// Cut about `over_tokens` from the middle of the newest user message.
fn clip_newest_user(input: &mut [InputItem], over_tokens: u64) -> bool {
    let Some(text) = newest_user_text(input) else {
        return false;
    };
    // About 4 bytes a token, with room for the note.
    let cut = (over_tokens.saturating_add(64) as usize).saturating_mul(4);
    let len = text.len();
    let keep = len.saturating_sub(cut).max(len.min(512));
    if keep >= len {
        // Nothing to cut from a short message: leave it whole.
        return false;
    }
    let mut head = keep / 2;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = len - (keep - keep / 2);
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    if tail <= head {
        return false;
    }
    let left_out = text[head..tail].chars().count();
    *text = format!(
        "{}\n\n[… {left_out} {CLIPPED_NOTE} …]\n\n{}",
        &text[..head],
        &text[tail..]
    );
    true
}

const AGENTS_OPEN: &str = "<agents>\n";
const AGENTS_CLOSE: &str = "\n</agents>";
const AGENTS_CUT: &str = "\n[The rest of AGENTS.md was left out to fit the on-device model.]";

fn agents_span(text: &str) -> Option<(usize, usize)> {
    let start = text.find(AGENTS_OPEN)? + AGENTS_OPEN.len();
    let len = text[start..].find(AGENTS_CLOSE)?;
    Some((start, start + len))
}

fn agents_tokens(input: &[InputItem]) -> u64 {
    match input.first() {
        Some(InputItem::Message { role, content }) if role == "system" => match content.first() {
            Some(ContentPart::InputText(text)) => {
                agents_span(text).map_or(0, |(a, b)| ((b - a) as u64).div_ceil(4))
            }
            _ => 0,
        },
        _ => 0,
    }
}

/// Cut the system's `<agents>` block to about `max_tokens`, at a line break,
/// saying the rest was left out. True when it cut anything.
fn cap_agents(input: &mut [InputItem], max_tokens: u64) -> bool {
    let Some(InputItem::Message { role, content }) = input.first_mut() else {
        return false;
    };
    if role != "system" {
        return false;
    }
    let Some(ContentPart::InputText(text)) = content.first_mut() else {
        return false;
    };
    let Some((start, end)) = agents_span(text) else {
        return false;
    };
    let max_bytes = (max_tokens as usize).saturating_mul(4);
    if end - start <= max_bytes {
        return false;
    }
    let body = &text[start..end];
    let mut keep = max_bytes.saturating_sub(AGENTS_CUT.len()).min(body.len());
    while !body.is_char_boundary(keep) {
        keep -= 1;
    }
    let keep = body[..keep].rfind('\n').unwrap_or(0);
    let cut = format!("{}{AGENTS_CUT}", &body[..keep]);
    text.replace_range(start..end, cut.trim_start_matches('\n'));
    true
}

/// Tokens of the guidance [`fit`] drops before it touches the chat.
pub fn guidance_tokens(input: &[InputItem]) -> u64 {
    let mut bytes = 0;
    for item in input {
        let InputItem::Message { role, content } = item else {
            break;
        };
        if role != "system" {
            break;
        }
        for part in content {
            let ContentPart::InputText(text) = part else {
                continue;
            };
            for tag in OPTIONAL_SECTIONS {
                let close = format!("</{tag}>");
                bytes += text
                    .find(&format!("<{tag}>\n"))
                    .and_then(|start| text[start..].find(&close))
                    .map_or(0, |len| len + close.len());
            }
        }
    }
    crate::tokens::estimate_token_bytes(bytes as u64)
}

/// Remove `<tag>…</tag>` from the leading system messages. True when found.
fn strip_system_section(input: &mut [InputItem], tag: &str) -> bool {
    let open = format!("<{tag}>\n");
    let close = format!("</{tag}>");
    let mut found = false;
    for item in input.iter_mut() {
        let InputItem::Message { role, content } = item else {
            break;
        };
        if role != "system" {
            break;
        }
        for part in content.iter_mut() {
            let ContentPart::InputText(text) = part else {
                continue;
            };
            let Some(start) = text.find(&open) else {
                continue;
            };
            let Some(len) = text[start..].find(&close) else {
                continue;
            };
            let end = start + len + close.len();
            let head = text[..start].trim_end();
            let tail = text[end..].trim_start();
            *text = match (head.is_empty(), tail.is_empty()) {
                (true, _) => tail.to_string(),
                (_, true) => head.to_string(),
                _ => format!("{head}\n\n{tail}"),
            };
            found = true;
        }
    }
    found
}

/// Older user turns drop their `<cabin-volatile>` notes; the newest keeps its own.
pub(super) fn strip_older_notes(input: &mut [InputItem]) -> bool {
    let Some(last) = input
        .iter()
        .rposition(|item| matches!(item, InputItem::Message { role, .. } if role == "user"))
    else {
        return false;
    };
    let mut changed = false;
    for item in &mut input[..last] {
        let InputItem::Message { role, content } = item else {
            continue;
        };
        if role != "user" {
            continue;
        }
        for part in content.iter_mut() {
            if let ContentPart::InputText(text) = part {
                let visible = without_notes(text);
                if visible.len() != text.len() {
                    *text = visible.to_string();
                    changed = true;
                }
            }
        }
    }
    changed
}

/// The typed words of a stored user turn, without its `<cabin-volatile>` block.
pub(super) fn without_notes(text: &str) -> &str {
    use crate::prefix_cache::{WRAPPER_END, WRAPPER_START};
    text.strip_prefix(WRAPPER_START)
        .and_then(|rest| rest.split_once(WRAPPER_END))
        .map_or(text, |(_, user)| user.strip_prefix("\n\n").unwrap_or(user))
}

fn clip_middle(s: &str, max_bytes: usize) -> String {
    let s = s.trim();
    if s.len() <= max_bytes || max_bytes < 16 {
        return s.chars().take(max_bytes).collect();
    }
    let half = (max_bytes.saturating_sub(5)) / 2;
    let start: String = s
        .chars()
        .scan(0, |acc, ch| {
            *acc += ch.len_utf8();
            (*acc <= half).then_some(ch)
        })
        .collect();
    let end_rev: String = s
        .chars()
        .rev()
        .scan(0, |acc, ch| {
            *acc += ch.len_utf8();
            (*acc <= half).then_some(ch)
        })
        .collect();
    let end: String = end_rev.chars().rev().collect();
    format!("{start} ... {end}")
}

fn compact_arg(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(cmd) = v.get("command").and_then(|x| x.as_str()) {
            return clip_middle(cmd, 80);
        }
        for key in ["path", "target_file", "file_path", "pattern", "query"] {
            if let Some(val) = v.get(key).and_then(|x| x.as_str()) {
                return clip_middle(val, 80);
            }
        }
    }
    clip_middle(trimmed, 80)
}

/// Compact recap of a chat history for desktop episodes (last N turns plus the
/// pinned first goal/card turn), reusing Card A's recap builder.
pub(crate) fn chat_recap(history: &[InputItem]) -> String {
    if history.is_empty() {
        return String::new();
    }
    let first_user_pin = history.iter().find_map(|item| match item {
        InputItem::Message { role, content } if role == "user" => {
            let text = content
                .iter()
                .filter_map(|p| match p {
                    ContentPart::InputText(t) => Some(without_notes(t).trim()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    });
    let recent_start = history.len().saturating_sub(12);
    build_recap(
        &history[recent_start..],
        first_user_pin.as_deref(),
        400,
        recent_start == 0,
    )
}

pub(super) fn build_recap(
    dropped_slice: &[InputItem],
    first_user_pin: Option<&str>,
    max_tokens: u64,
    skip_first_user: bool,
) -> String {
    let max_bytes = (max_tokens as usize).saturating_mul(4);
    let mut lines = vec!["[Conversation recap]".to_string()];

    // Always pin the first user turn (goal + card carry), middle-clipped if large.
    if let Some(pin) = first_user_pin {
        let cleaned = without_notes(pin).trim();
        if !cleaned.is_empty() {
            let pin_budget = (max_bytes / 2).clamp(160, 720);
            lines.push(format!("Goal/Card: {}", clip_middle(cleaned, pin_budget)));
        }
    }

    let mut calls: std::collections::HashMap<&str, (&str, String)> =
        std::collections::HashMap::new();
    for (idx, item) in dropped_slice.iter().enumerate() {
        match item {
            InputItem::Message { role, content } if role == "user" => {
                // Skip duplicating the exact pinned first message if it's already idx 0.
                if skip_first_user && idx == 0 && first_user_pin.is_some() {
                    continue;
                }
                let text = content
                    .iter()
                    .filter_map(|p| match p {
                        ContentPart::InputText(t) => Some(without_notes(t).trim()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                if !text.is_empty() {
                    lines.push(format!("- User: {}", clip_middle(&text, 140)));
                }
            }
            InputItem::Message { role, content } if role == "assistant" => {
                let text = content
                    .iter()
                    .filter_map(|p| match p {
                        ContentPart::InputText(t) => Some(t.trim()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                if !text.is_empty() {
                    let first_line = text.lines().next().unwrap_or(&text);
                    lines.push(format!("- Assistant: {}", clip_middle(first_line, 140)));
                }
            }
            InputItem::FunctionCall {
                call_id,
                name,
                arguments,
            } => {
                calls.insert(call_id.as_str(), (name.as_str(), compact_arg(arguments)));
            }
            InputItem::FunctionCallOutput { call_id, output } => {
                let first_line = output
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                let is_err = first_line.to_ascii_lowercase().contains("error")
                    || first_line.to_ascii_lowercase().contains("failed");
                let status = if is_err { "error" } else { "ok" };
                let label = calls
                    .get(call_id.as_str())
                    .map(|(n, a)| format!("{n}({a})"))
                    .unwrap_or_else(|| "tool".to_string());
                lines.push(format!(
                    "- Tool {label}: {status} — {}",
                    clip_middle(first_line, 160)
                ));
            }
            _ => {}
        }
    }

    let mut out = String::new();
    for line in lines {
        let next_len = if out.is_empty() {
            line.len()
        } else {
            out.len() + 1 + line.len()
        };
        if next_len > max_bytes && !out.is_empty() {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    clip_bytes_at_line(&out, max_bytes).to_string()
}

fn clip_bytes_at_line(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].trim_end()
}

/// Keep the system messages, an extractive recap of older folded turns, and
/// the newest whole turns that fit `budget`. Returns how many messages were folded.
fn keep_recent_turns(req: &mut ResponsesRequest, budget: u64, prior: usize) -> usize {
    let lead = req
        .input
        .iter()
        .take_while(|item| matches!(item, InputItem::Message { role, .. } if role == "system"))
        .count();
    let starts: Vec<usize> = (lead..req.input.len())
        .filter(|&i| matches!(&req.input[i], InputItem::Message { role, .. } if role == "user"))
        .collect();
    let Some(&newest) = starts.last() else {
        return 0;
    };
    let mut head = req.input[..lead].to_vec();
    note_trimmed(&mut head);
    let fixed = request_tokens(&ResponsesRequest {
        input: head.clone(),
        ..req.clone()
    });
    let room = budget.saturating_sub(fixed);
    let recap_cap = (room / 4).clamp(64, 384).min(room.saturating_mul(3) / 5);
    let keep_room = room.saturating_sub(recap_cap);
    let rest = |start: usize| input_tokens(&req.input[start..]);
    let held = Some(lead + prior).filter(|c| prior > 0 && starts.contains(c));
    let from = held.unwrap_or(lead);
    let cut = match held {
        Some(c) if rest(c) <= keep_room => c,
        _ if held.is_none() && rest(lead) <= room => lead,
        _ => starts
            .iter()
            .copied()
            .filter(|&start| start >= from)
            .find(|&start| rest(start) <= keep_room * 3 / 4)
            .or_else(|| {
                starts
                    .iter()
                    .copied()
                    .filter(|&start| start >= from)
                    .find(|&start| rest(start) <= keep_room)
            })
            .unwrap_or(newest),
    };
    if cut == lead {
        return 0;
    }
    let dropped = cut - lead;
    let first_user_pin = starts.first().and_then(|&idx| match &req.input[idx] {
        InputItem::Message { content, .. } => content.iter().find_map(|p| match p {
            ContentPart::InputText(t) => Some(t.as_str()),
            _ => None,
        }),
        _ => None,
    });
    // Reserve at least 200 tokens (up to 25% of room, capped at 384) so the recap
    // survives on tight 4k windows; subsequent SPARE_TOOLS / agents cuts rebalance.
    let recap_tokens = (room / 4).clamp(200, 384);
    let recap = build_recap(&req.input[lead..cut], first_user_pin, recap_tokens, true);
    if !recap.is_empty() {
        head.push(InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(recap)],
        });
    }
    head.extend(req.input[cut..].iter().cloned());
    req.input = head;
    dropped
}

pub(super) fn note_trimmed(head: &mut Vec<InputItem>) {
    if let Some(InputItem::Message { content, .. }) = head.last_mut() {
        if let Some(ContentPart::InputText(text)) = content.first_mut() {
            text.push_str("\n\n");
            text.push_str(TRIMMED_NOTE);
            return;
        }
    }
    head.push(InputItem::Message {
        role: "system".into(),
        content: vec![ContentPart::InputText(TRIMMED_NOTE.into())],
    });
}

/// Whether an installed model can read pictures here.
#[derive(Debug, Clone, PartialEq)]
pub enum Vision {
    /// It runs with its projector now.
    Loaded,
    /// Its projector is installed and a launch with it fits.
    Installed {
        projector: PathBuf,
        /// The context that launch gets.
        ctx: u64,
    },
    /// No projector to load, or no room for it; the reason in words.
    Unavailable(String),
}

impl Vision {
    pub fn sees(&self) -> bool {
        !matches!(self, Vision::Unavailable(_))
    }
}

/// What one installed local model launches with, for the router to decide
/// on before anything starts.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchFacts {
    /// The catalog id, or the `local:<stem>-<hash>` id of an added file.
    pub id: String,
    pub path: PathBuf,
    /// The context and placement it runs with now or would launch with.
    /// `None` when it can't fit this computer.
    pub ceiling: Option<Ceiling>,
    pub vision: Vision,
    pub loaded: bool,
}

/// Share of a context, in percent, that content needed at once may fill.
pub const CEILING_FILL_PCT: u64 = 85;

impl LaunchFacts {
    /// The launchable context; 0 when the model can't fit.
    pub fn context(&self) -> u64 {
        self.ceiling.map_or(0, |c| c.ctx)
    }

    /// Whether `tokens` the task must see at once fit this model's context.
    pub fn holds(&self, tokens: u64) -> bool {
        self.context() > 0 && tokens.saturating_mul(100) <= self.context() * CEILING_FILL_PCT
    }

    /// Seconds `uncached` prompt tokens take at the measured prefill speed.
    pub fn prefill_secs(&self, uncached: u64) -> Option<f64> {
        let speed = self.ceiling?.prefill_tok_s?;
        Some(uncached as f64 / speed)
    }
}

/// How long planned facts are reused while nothing they depend on changes.
const KEEP_FACTS: Duration = Duration::from_secs(60);

#[derive(PartialEq)]
struct FactsKey {
    dir: PathBuf,
    binary: PathBuf,
    state: GovState,
    tier: Option<u32>,
    loaded: Option<(PathBuf, u32, bool)>,
    stamps: Vec<Option<SystemTime>>,
}

type FactsCache = Option<(FactsKey, Instant, BTreeMap<PathBuf, LaunchFacts>)>;
static FACTS: Mutex<FactsCache> = Mutex::new(None);

/// Forget planned facts, so the next lookup plans again.
pub fn forget_launch_facts() {
    *FACTS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

struct Planner {
    dir: PathBuf,
    binary: PathBuf,
    tune: PathBuf,
    loaded: Option<(PathBuf, LaunchArgs)>,
}

impl Planner {
    fn new(dir: &Path) -> Option<Self> {
        let tune = autoconfig::tune_dir()?;
        let binary = local_sidecar::find_binary(dir)?;
        let loaded = local_sidecar::loaded().and_then(|l| Some((l.model, l.launch?)));
        let stamp = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let key = FactsKey {
            dir: dir.to_path_buf(),
            binary: binary.clone(),
            state: autoconfig::state(),
            tier: super::hardware_profiler::ctx_ceiling(),
            loaded: loaded
                .as_ref()
                .map(|(m, l)| (m.clone(), l.ctx, l.projector.is_some())),
            stamps: vec![
                stamp(dir.join("models")),
                stamp(dir.join(nyx_core::local_picker::BENCH_CACHE_FILE)),
                stamp(tune.clone()),
                stamp(tune.join(super::local_vision::REFUSED_FILE)),
            ],
        };
        let mut cache = FACTS.lock().unwrap_or_else(|e| e.into_inner());
        if !cache
            .as_ref()
            .is_some_and(|(k, at, _)| *k == key && at.elapsed() < KEEP_FACTS)
        {
            *cache = Some((key, Instant::now(), BTreeMap::new()));
        }
        Some(Planner {
            dir: dir.to_path_buf(),
            binary,
            tune,
            loaded,
        })
    }

    fn facts(&self, path: &Path) -> Option<LaunchFacts> {
        let hit = FACTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|(_, _, all)| all.get(path).cloned());
        if let Some(hit) = hit {
            return Some(hit);
        }
        let running = self
            .loaded
            .as_ref()
            .filter(|(m, _)| m == path)
            .map(|(_, l)| l);
        let ceiling = match running {
            Some(l) => Some(autoconfig::ceiling_of(&self.tune, path, l)),
            None => autoconfig::launch_ceiling(&self.binary, path)?,
        };
        let vision = if running.is_some_and(|l| l.projector.is_some()) {
            Vision::Loaded
        } else {
            match autoconfig::projector_args(&self.binary, path) {
                Err(e) => Vision::Unavailable(e.to_string()),
                Ok(v) => match autoconfig::vision_ceiling(&self.binary, path) {
                    Some(c) => Vision::Installed {
                        projector: v.file,
                        ctx: c.ctx,
                    },
                    None => Vision::Unavailable(autoconfig::PROJECTOR_NO_ROOM.into()),
                },
            }
        };
        let facts = LaunchFacts {
            id: records::id_for_path(&self.dir, path),
            path: path.to_path_buf(),
            ceiling,
            vision,
            loaded: running.is_some(),
        };
        if let Some((_, _, all)) = FACTS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            all.insert(path.to_path_buf(), facts.clone());
        }
        Some(facts)
    }
}

/// What the installed model `id` launches with. `None` when it isn't
/// installed, the hardware isn't read yet or its header can't be read.
pub fn launch_facts(config_dir: &Path, id: &str) -> Option<LaunchFacts> {
    let model = records::resolve(config_dir, id)?;
    Planner::new(config_dir)?.facts(&model.path)
}

/// [`launch_facts`] for every installed chat model.
pub fn installed_launch_facts(config_dir: &Path) -> Vec<LaunchFacts> {
    let Some(planner) = Planner::new(config_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = local_sidecar::on_disk(config_dir)
        .into_iter()
        .filter(|(m, _)| m.is_chat() && !m.is_drafter)
        .map(|(_, p)| p)
        .collect();
    paths.extend(
        super::local::uncatalogued_files(config_dir)
            .into_iter()
            .map(|f| f.path),
    );
    paths.iter().filter_map(|p| planner.facts(p)).collect()
}

/// The largest context any installed model can launch with; 0 with none.
pub fn largest_context(config_dir: &Path) -> u64 {
    installed_launch_facts(config_dir)
        .iter()
        .map(LaunchFacts::context)
        .max()
        .unwrap_or(0)
}

/// The installed models that can read pictures, the loaded one first.
pub fn vision_models(config_dir: &Path) -> Vec<LaunchFacts> {
    let mut all = installed_launch_facts(config_dir);
    all.retain(|f| f.vision.sees());
    all.sort_by_key(|f| !f.loaded);
    all
}

#[cfg(test)]
#[path = "local_fit_tests.rs"]
mod tests;

#[cfg(test)]
mod w3_tests {
    use super::*;

    #[test]
    fn chat_recap_keeps_recent_user_turn_when_history_exceeds_twelve() {
        let mut history = Vec::new();
        for i in 0..7 {
            history.push(InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText(format!("user-turn-{i}"))],
            });
            history.push(InputItem::Message {
                role: "assistant".into(),
                content: vec![ContentPart::InputText(format!("assistant-turn-{i}"))],
            });
        }
        let recap = chat_recap(&history);
        assert!(recap.contains("Goal/Card: user-turn-0"), "{recap}");
        assert!(recap.contains("- User: user-turn-1"), "{recap}");
    }
}
