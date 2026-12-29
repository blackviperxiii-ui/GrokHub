//! Sizes a request for OpenRouter's free models. Any model of the chain may
//! answer it, so it has to fit the smallest of them, with room left for the
//! answer and for a token count that is off by a little.
//!
//! A long chat is made smaller on this computer first, and only as far as
//! needed, in this order:
//!
//! 1. a file read or a tool result that came again later leaves its older copy;
//! 2. old long outputs keep their beginning and end;
//! 3. they become a short extract;
//! 4. the oldest turns fold into a recap.
//!
//! The system prompt, the message being answered, the newest turns and every
//! tool call with its result stay. All of it happens to the copy that is sent:
//! the saved chat is never changed.

use std::collections::{HashMap, HashSet};

use nyx_core::model_registry::free_roster::{self as roster, FreeRoster, Limits};
use nyx_core::model_registry::provider_model_id;

use super::local_fit::{self, request_tokens};
use super::providers::{always_thinks, openrouter};
use crate::client::{ClientError, ContentPart, InputItem, ResponsesRequest};
use crate::tools::{fence, free_modes};

/// The longest answer asked for in chat, and in code.
const CHAT_OUTPUT: u64 = 4_096;
const CODE_OUTPUT: u64 = 8_192;
/// Added when a model of the chain thinks first whatever it is told: its
/// thoughts come out of the same allowance.
const THINKING_ROOM: u64 = 8_192;
/// Older parts of a chat are shortened from here on. Well under every window:
/// free models are quicker and more to the point with less to read.
const WORKING_TOKENS: u64 = 64_000;
/// The newest tool outputs are the ones being worked with. They stay whole.
const KEEP_OUTPUTS: usize = 6;
/// The newest turns that are never folded while they fit.
const KEEP_TURNS: usize = 3;
/// What an old output is cut to, and from what length on.
const HEAD_BYTES: usize = 2_400;
const TAIL_BYTES: usize = 1_200;
const EXTRACT_FROM_BYTES: usize = 1_600;
const RECAP_TOKENS: u64 = 1_500;

/// What a request may use of the chain that gets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Room {
    /// The most tokens of prompt, tools and pictures.
    pub prompt: u64,
    /// `max_tokens`.
    pub output: u64,
}

impl Room {
    fn of(limits: Limits, class: &str) -> Self {
        let answer = if free_modes::is_coding(class) {
            CODE_OUTPUT
        } else {
            CHAT_OUTPUT
        };
        let thinking = if limits.must_reason { THINKING_ROOM } else { 0 };
        let output = (answer + thinking)
            .min(limits.max_output.unwrap_or(u64::MAX))
            // A tiny window still leaves most of itself for the question.
            .min(limits.context / 4);
        Self {
            // A tenth of what is left covers the tokenizers' differences.
            prompt: (limits.context - output) / 10 * 9,
            output,
        }
    }
}

/// The room `wires` share.
pub(super) fn room(roster: &FreeRoster, wires: &[String], class: &str) -> Room {
    let mut limits = roster::limits(roster, wires);
    limits.must_reason |= wires
        .iter()
        .any(|w| always_thinks(&provider_model_id(openrouter::ID, w)));
    Room::of(limits, class)
}

/// Only the tools the step needs, each described in a sentence.
pub(super) fn slim_tools(req: &mut ResponsesRequest, class: &str) {
    let ask = asked(&req.input);
    let used: Vec<&str> = req
        .input
        .iter()
        .rev()
        .filter_map(|i| match i {
            InputItem::FunctionCall { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .take(12)
        .collect();
    let step = free_modes::Step {
        session: &req.conversation_id,
        class,
        ask: &ask,
        used: &used,
    };
    free_modes::slim(&mut req.tools, &step);
}

/// Make `req` fit the models of `wires`, and take out of `wires` those too
/// small for what the current task really needs. `Err` when none of them can
/// hold it: then nothing is sent.
pub(super) fn fit(
    roster: &FreeRoster,
    wires: &mut Vec<String>,
    req: &mut ResponsesRequest,
    class: &str,
) -> Result<Room, ClientError> {
    let shared = room(roster, wires, class);
    let seen = crate::compact::trim_results(&req.conversation_id);
    shrink(req, WORKING_TOKENS.min(shared.prompt), shared.prompt, &seen);
    if request_tokens(req) <= shared.prompt {
        return Ok(shared);
    }
    let alone = |w: &String| room(roster, std::slice::from_ref(w), class).prompt;
    let widest = wires.iter().map(alone).max().unwrap_or(0);
    if request_tokens(req) > widest {
        // Even the outputs being worked with are too long.
        shorten_outputs(&mut req.input, 0, true);
    }
    let size = request_tokens(req);
    if size > widest {
        return Err(ClientError::Protocol(too_large(&req.input)));
    }
    wires.retain(|w| alone(w) >= size);
    Ok(room(roster, wires, class))
}

/// The local steps, one after the other, until `req` is down to `target`.
/// `most` is what it may never pass.
fn shrink(req: &mut ResponsesRequest, target: u64, most: u64, seen: &HashSet<String>) {
    let big = |req: &ResponsesRequest| request_tokens(req) > target;
    if !big(req) {
        return;
    }
    local_fit::strip_older_notes(&mut req.input);
    drop_copies(&mut req.input, seen);
    if big(req) {
        shorten_outputs(&mut req.input, KEEP_OUTPUTS, false);
    }
    if big(req) {
        extract_outputs(&mut req.input);
    }
    if big(req) {
        fold_turns(req, target, most);
    }
}

/// The tokens `input` still has once the steps that keep every turn are done:
/// what a chat needs a summary for.
pub(crate) fn tokens_after_trim(input: &[InputItem], session: &str) -> u64 {
    let mut copy = input.to_vec();
    local_fit::strip_older_notes(&mut copy);
    drop_copies(&mut copy, &crate::compact::trim_results(session));
    shorten_outputs(&mut copy, KEEP_OUTPUTS, false);
    extract_outputs(&mut copy);
    crate::compact::estimate_input_tokens(&copy)
}

// ---- The steps ----------------------------------------------------------------

/// A read that ran again later, and an output that is word for word in a later
/// one, point to the later one.
fn drop_copies(input: &mut [InputItem], seen: &HashSet<String>) {
    const WORTH_IT: usize = 400;
    crate::compact::drop_repeats(input, true, seen);
    let mut newest: HashMap<String, String> = HashMap::new();
    for item in input.iter_mut().rev() {
        let InputItem::FunctionCallOutput { call_id, output } = item else {
            continue;
        };
        if output.len() < WORTH_IT {
            continue;
        }
        if let Some(later) = newest.get(output) {
            *output = format!("[Same result as the later call {later}. Use that one.]");
        } else {
            newest.insert(output.clone(), call_id.clone());
        }
    }
}

/// The outputs older than the newest `keep`, with the tool each came from.
fn old_outputs(
    input: &mut [InputItem],
    keep: usize,
) -> impl Iterator<Item = (String, &mut String)> {
    let tools: HashMap<String, String> = input
        .iter()
        .filter_map(|i| match i {
            InputItem::FunctionCall { call_id, name, .. } => Some((call_id.clone(), name.clone())),
            _ => None,
        })
        .collect();
    input
        .iter_mut()
        .rev()
        .filter_map(|i| match i {
            InputItem::FunctionCallOutput { call_id, output } => Some((call_id, output)),
            _ => None,
        })
        .skip(keep)
        .map(move |(id, output)| {
            let tool = tools.get(id.as_str()).cloned();
            (tool.unwrap_or_else(|| "tool".into()), output)
        })
}

/// Long outputs keep their beginning and end. `any`: long ones of the current
/// step too, which keep four times as much.
fn shorten_outputs(input: &mut [InputItem], keep: usize, any: bool) {
    let times = if any { 4 } else { 1 };
    let (head, tail) = (HEAD_BYTES * times, TAIL_BYTES * times);
    for (tool, output) in old_outputs(input, keep) {
        if output.len() <= (head + tail) * 5 / 4 {
            continue;
        }
        let text = fence::display_text(output);
        let (start, end) = ends(&text, head, tail);
        let left = text.len() - start.len() - end.len();
        let short = format!(
            "{start}\n\n[… {left} bytes left out here to keep this short. Run {tool} again for the rest …]\n\n{end}"
        );
        *output = crate::compact::keep_fenced(output, &tool, short);
    }
}

/// The first `head` and the last `tail` bytes of `text`, at whole characters.
fn ends(text: &str, head: usize, tail: usize) -> (&str, &str) {
    let mut a = head.min(text.len());
    while !text.is_char_boundary(a) {
        a -= 1;
    }
    let mut b = text.len().saturating_sub(tail).max(a);
    while !text.is_char_boundary(b) {
        b += 1;
    }
    (&text[..a], &text[b..])
}

/// Old outputs become a few lines: errors, the first ones and the last ones.
fn extract_outputs(input: &mut [InputItem]) {
    for (tool, output) in old_outputs(input, KEEP_OUTPUTS) {
        if output.len() < EXTRACT_FROM_BYTES {
            continue;
        }
        let short = crate::compact::extractive_tool_output_summary(output);
        if short.len() < output.len() {
            *output = crate::compact::keep_fenced(output, &tool, short);
        }
    }
}

/// Where each of the person's turns starts. A note the app added is no turn.
fn turn_starts(input: &[InputItem]) -> Vec<usize> {
    let typed = |i: &InputItem| {
        matches!(i, InputItem::Message { role, .. } if role == "user")
            && !crate::compact::is_app_note(i)
    };
    (0..input.len()).filter(|i| typed(&input[*i])).collect()
}

/// Fold the oldest turns into a recap until the rest is down to `target`. The
/// newest [`KEEP_TURNS`] stay as long as `most` allows, the last one always.
fn fold_turns(req: &mut ResponsesRequest, target: u64, most: u64) {
    let starts = turn_starts(&req.input);
    let lead = req
        .input
        .iter()
        .take_while(|i| matches!(i, InputItem::Message { role, .. } if role == "system"))
        .count();
    let Some(&last) = starts.last() else {
        return;
    };
    let head = ResponsesRequest {
        input: req.input[..lead].to_vec(),
        ..req.clone()
    };
    let fixed = request_tokens(&head) + RECAP_TOKENS;
    let from = |at: usize| fixed + crate::compact::estimate_input_tokens(&req.input[at..]);
    let recent = starts[starts.len().saturating_sub(KEEP_TURNS)];
    let cut = starts
        .iter()
        .copied()
        .find(|&at| from(at) <= target || (at >= recent && from(at) <= most))
        .unwrap_or(last);
    if cut <= lead {
        return;
    }
    let old = &req.input[lead..cut];
    let first = starts.first().and_then(|&at| match &req.input[at] {
        InputItem::Message { content, .. } => content.iter().find_map(|c| match c {
            ContentPart::InputText(t) => Some(t.as_str()),
            ContentPart::InputImage(_) => None,
        }),
        _ => None,
    });
    let mut recap = local_fit::build_recap(old, first, RECAP_TOKENS, true);
    if crate::run::holds_outside_text(old) {
        recap = fence::fence("recap", &recap);
    }
    let mut input = head.input;
    local_fit::note_trimmed(&mut input);
    input.push(InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText(recap)],
    });
    input.extend_from_slice(&req.input[cut..]);
    req.input = input;
}

// ---- The message being answered -------------------------------------------------

/// How the app puts a file into a message.
const FILE_MARK: &str = "### file:";

fn newest_turn(input: &[InputItem]) -> &[InputItem] {
    turn_starts(input).last().map_or(&[], |at| &input[*at..])
}

fn words(item: &InputItem) -> String {
    match item {
        InputItem::Message { content, .. } => content
            .iter()
            .filter_map(|c| match c {
                ContentPart::InputText(t) => Some(local_fit::without_notes(t)),
                ContentPart::InputImage(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// What the person asks for now. A short answer ("yes, do it") goes with the
/// message before it.
fn asked(input: &[InputItem]) -> String {
    const SHORT: usize = 40;
    let starts = turn_starts(input);
    let mut turns = starts.iter().rev().map(|at| words(&input[*at]));
    let now = turns.next().unwrap_or_default();
    if now.trim().len() > SHORT {
        return now;
    }
    match turns.next() {
        Some(before) => format!("{before}\n{now}"),
        None => now,
    }
}

/// Why nothing was sent, naming what is too long.
fn too_large(input: &[InputItem]) -> String {
    let turn = newest_turn(input);
    let text = turn.first().map(words).unwrap_or_default();
    let mut parts = text.split(FILE_MARK);
    let typed = parts.next().unwrap_or("").len();
    let file = parts
        .map(|p| {
            let (name, body) = p.split_once('\n').unwrap_or((p, ""));
            (body.len(), name.trim().to_string())
        })
        .max();
    let pictures = turn
        .iter()
        .filter_map(|i| match i {
            InputItem::Message { content, .. } => Some(content),
            _ => None,
        })
        .flatten()
        .filter(|c| matches!(c, ContentPart::InputImage(_)))
        .count() as u64;
    let picture_bytes = crate::tokens::estimate_image_tokens(pictures) as usize * 4;
    let what = match file {
        Some((len, name)) if len >= typed && len >= picture_bytes => {
            return format!(
                "“{name}” is too large for the free models, so nothing was sent. Attach a smaller part of it, or pick another model."
            );
        }
        _ if picture_bytes > typed => "The attached pictures are",
        _ => "This message is",
    };
    format!("{what} too large for the free models, so nothing was sent. Make it shorter, or pick another model.")
}

#[cfg(test)]
#[path = "free_fit_tests.rs"]
mod tests;
