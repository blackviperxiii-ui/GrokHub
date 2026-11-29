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
//! 2. System: drop the optional guidance sections, the Code tab's always-on
//!    skills last. Safety, memory, the cabin rules, the personality and
//!    AGENTS.md stay.
//! 3. Older user turns lose the per-turn cabin notes (the newest keeps them).
//! 4. AGENTS.md: at most a quarter of the window, cut at a line, saying so.
//! 5. History: keep the newest whole turns that fit, and say earlier turns
//!    were left out.
//! 6. Still too big: the spare core tools go ([`SPARE_TOOLS`]), then
//!    AGENTS.md gives way.
//!
//! The saved chat is never changed; only the request sent to the device is.
//!
//! Trims are sticky per chat: what one turn cut stays cut on the next, and
//! the history boundary only moves forward, in steps that leave a quarter of
//! the room free. The prefix the server cached then stays the same from turn
//! to turn, so it reuses its KV instead of reading the whole prompt again.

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
/// the background-output reader, then the finders the shell also covers.
pub const SPARE_TOOLS: &[&str] = &["get_command_or_subagent_output", "glob", "grep", "list_dir"];

/// System sections that are guidance, not safety, dropped in this order.
/// The Code tab's always-on skills (about 10k tokens) go last, so they stay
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

/// Said in the system message when older turns were left out.
pub const TRIMMED_NOTE: &str = "Earlier turns of this chat were left out to fit the on-device \
model. If you need something from them, ask.";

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
/// starting from what this chat's earlier turns already cut.
pub fn fit(req: &ResponsesRequest, n_ctx: u64) -> (ResponsesRequest, Fitted) {
    fit_keeping(req, n_ctx, &[])
}

/// [`fit`], keeping `keep` beside [`CORE_TOOLS`] when the tools are cut
/// (`image_generate` when this computer can draw).
pub fn fit_keeping(
    req: &ResponsesRequest,
    n_ctx: u64,
    keep: &[&str],
) -> (ResponsesRequest, Fitted) {
    let key = req.conversation_id.as_str();
    let start = chat_start(&req.input);
    let prior = (!key.is_empty())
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
        });
    let (out, done, next) = fit_from(req, n_ctx, prior, keep);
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

fn fit_from(
    req: &ResponsesRequest,
    n_ctx: u64,
    mut s: Sticky,
    keep: &[&str],
) -> (ResponsesRequest, Fitted, Sticky) {
    let budget = n_ctx.saturating_sub(reply_reserve(n_ctx));
    let mut out = req.clone();
    let mut done = Fitted::default();
    let fits = |out: &ResponsesRequest| request_tokens(out) <= budget;
    if s.tools || !fits(&out) {
        let before = out.tools.len();
        out.tools.retain(|t| {
            t["name"]
                .as_str()
                .is_some_and(|name| CORE_TOOLS.contains(&name) || keep.contains(&name))
        });
        done.tools_cut = out.tools.len() < before;
        for t in out.tools.iter_mut() {
            names_only_index(t);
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
    for (i, name) in SPARE_TOOLS.iter().enumerate() {
        if i >= s.spare && fits(&out) {
            break;
        }
        let before = out.tools.len();
        out.tools.retain(|t| t["name"].as_str() != Some(name));
        done.tools_cut |= out.tools.len() < before;
        s.spare = s.spare.max(i + 1);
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
fn names_only_index(tool: &mut serde_json::Value) {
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
fn strip_older_notes(input: &mut [InputItem]) -> bool {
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
fn without_notes(text: &str) -> &str {
    use crate::prefix_cache::{WRAPPER_END, WRAPPER_START};
    text.strip_prefix(WRAPPER_START)
        .and_then(|rest| rest.split_once(WRAPPER_END))
        .map_or(text, |(_, user)| user.strip_prefix("\n\n").unwrap_or(user))
}

/// Keep the system messages and the newest whole turns that fit `budget`.
/// A turn starts at a user message, so a tool result never loses its call.
/// The newest turn always stays. `prior` messages already left out stay
/// out; when more must go, the cut moves to where the rest fills at most
/// three quarters of the room, so the next turns fit without moving it
/// again. Returns how many messages are left out.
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
    let rest = |start: usize| input_tokens(&req.input[start..]);
    // A cut that no longer starts a turn (the chat changed) starts over.
    let held = Some(lead + prior).filter(|c| prior > 0 && starts.contains(c));
    let from = held.unwrap_or(lead);
    let cut = match held {
        Some(c) if rest(c) <= room => c,
        _ if held.is_none() && rest(lead) <= room => lead,
        _ => starts
            .iter()
            .copied()
            .filter(|&start| start >= from)
            .find(|&start| rest(start) <= room * 3 / 4)
            .or_else(|| {
                starts
                    .iter()
                    .copied()
                    .filter(|&start| start >= from)
                    .find(|&start| rest(start) <= room)
            })
            .unwrap_or(newest),
    };
    if cut == lead {
        return 0;
    }
    let dropped = cut - lead;
    head.extend(req.input[cut..].iter().cloned());
    req.input = head;
    dropped
}

fn note_trimmed(head: &mut Vec<InputItem>) {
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

#[cfg(test)]
#[path = "local_fit_tests.rs"]
mod tests;
