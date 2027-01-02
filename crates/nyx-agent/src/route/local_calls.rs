//! Reads what a local model wrote into its reply as text: thinking and tool
//! calls, in the way its family writes them.
//!
//! `llama-server` parses both for the templates it knows. For the rest, and
//! when a model strays from its own format, the markup lands in the reply.
//! [`settle_turn`] moves it where it belongs. A call that can't be read is
//! never dropped: it comes back as [`Settled::Malformed`] with the reason, or,
//! next to calls that can be read, as a call that fails and says why.

use nyx_core::reply_code::{quoted, PAIRS};
use serde_json::{json, Value};

use super::local_harmony::offered_tool_names;
use super::local_scan::{spans, Kind, Span};
use crate::client::{FunctionCall, TurnOutput};
use crate::prompt::local::{CallSyntax, Family};

/// The name of a call whose own name could not be read.
const NO_NAME: &str = "unreadable_tool_call";

/// What looking for tool calls in a local reply came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Settled {
    /// No calls were written as text, or the turn already had its calls.
    None,
    /// This many calls were read out of the text into `turn.calls`.
    Recovered(usize),
    /// The model tried to call a tool and nothing could be run. Says why.
    Malformed(String),
}

/// One tool call read out of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Written {
    /// Blank when the text has no readable name.
    pub(super) name: String,
    /// The arguments as one JSON object, or why they aren't one.
    pub(super) arguments: Result<String, String>,
    /// The arguments as the model wrote them.
    pub(super) raw: String,
}

impl Written {
    pub(super) fn new(name: &str, raw: &str) -> Self {
        Self {
            name: name.trim().to_string(),
            arguments: json_arguments(raw),
            raw: raw.trim().to_string(),
        }
    }

    pub(super) fn broken(why: &str, raw: &str) -> Self {
        Self {
            name: String::new(),
            arguments: Err(why.to_string()),
            raw: raw.trim().to_string(),
        }
    }
}

/// A reply taken apart.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Parsed {
    pub(super) calls: Vec<Written>,
    /// The words for the person, without the markup.
    pub(super) text: String,
    pub(super) thought: String,
}

/// How to read this turn's reply.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Reader {
    /// The family, when the template or the model name showed it.
    pub(crate) family: Option<Family>,
    /// The request asked for one JSON object, so JSON that can't be read is a
    /// broken call and not an answer.
    pub(crate) json_only: bool,
}

/// Moves inline thinking into `turn.reasoning` and written tool calls into
/// `turn.calls`, and leaves only the words in `turn.text`.
pub(crate) fn settle_turn(turn: &mut TurnOutput, tools: &[Value], reader: Reader) -> Settled {
    settle_with(turn, tools, reader, false)
}

/// [`settle_turn`], mending calls whose JSON or tool name is slightly off.
pub(crate) fn settle_mending(turn: &mut TurnOutput, tools: &[Value], reader: Reader) -> Settled {
    settle_with(turn, tools, reader, true)
}

/// Whether `mark` stands in `text` outside code.
pub(crate) fn marks(text: &str, mark: &str) -> bool {
    find_mark(text, mark).is_some()
}

fn mended(calls: Vec<Written>, offered: &[&str]) -> Vec<Written> {
    use crate::local_harness::repair;
    let mut out = Vec::with_capacity(calls.len());
    for mut call in calls {
        if call.name.is_empty() {
            let found: Option<Vec<Written>> = repair::mend_calls(&call.raw).and_then(|found| {
                found
                    .into_iter()
                    .map(|(name, args)| {
                        Some(Written::new(repair::mend_name(&name, offered)?, &args))
                    })
                    .collect()
            });
            match found {
                Some(found) => out.extend(found),
                None => out.push(call),
            }
            continue;
        }
        if offered_name(&call.name, offered).is_none()
            && let Some(name) = repair::mend_name(&call.name, offered)
        {
            call.name = name.to_string();
        }
        if call
            .arguments
            .as_ref()
            .is_err_and(|e| e.starts_with("not "))
            && let Some(fields) = repair::mend_arguments(&call.raw)
        {
            call.arguments = Ok(Value::Object(fields).to_string());
        }
        out.push(call);
    }
    out
}

fn settle_with(turn: &mut TurnOutput, tools: &[Value], reader: Reader, mend: bool) -> Settled {
    let offered = offered_tool_names(tools);
    let mut parsed = parse_reply(&turn.text, reader, &offered);
    if turn.calls.is_empty() && !offered.is_empty() && !reader.json_only {
        let other = if !runs(&parsed.calls, &offered) {
            parse_other(&turn.text, reader, &offered)
        } else if super::local_scan::left_wrapper(&parsed.text) {
            Some(parse_in(
                &turn.text,
                Family::other_syntaxes(),
                reader,
                &offered,
            ))
            .filter(|other| other.calls == parsed.calls)
        } else {
            None
        };
        if let Some(other) = other {
            parsed = other;
        }
    }
    if !turn.calls.is_empty() || offered.is_empty() {
        let unnamed = turn.calls.iter().filter(|c| c.name.trim().is_empty());
        if unnamed.count() == turn.calls.len() && !turn.calls.is_empty() {
            return Settled::Malformed("the call has no tool name".into());
        }
        for call in &mut turn.calls {
            if call.name.trim().is_empty() {
                call.name = NO_NAME.into();
            }
        }
        // With no tools on offer, a reply that is only a call stays as it came.
        let only_call = !parsed.calls.is_empty()
            && parsed.text.is_empty()
            && parsed.thought.is_empty()
            && turn.calls.is_empty();
        if !only_call {
            turn.text = parsed.text;
        }
        add_thought(turn, &parsed.thought);
        return Settled::None;
    }
    if mend {
        parsed.calls = mended(parsed.calls, &offered);
    }
    let settled = take_calls(&parsed.calls, tools);
    if let Ok(Some(calls)) = settled {
        let count = calls.len();
        turn.calls = calls;
        turn.text = parsed.text;
        add_thought(turn, &parsed.thought);
        return Settled::Recovered(count);
    }
    // Some models write the call before they close their thinking. A call in the
    // reply that can't run is the one the model meant, so it is not replaced.
    if parsed.text.is_empty() && settled == Ok(None) {
        let inside = if turn.reasoning.trim().is_empty() {
            &parsed.thought
        } else {
            &turn.reasoning
        };
        let mut within = parse_reply(inside, reader, &offered);
        if !reader.json_only
            && !runs(&within.calls, &offered)
            && let Some(other) = parse_other(inside, reader, &offered)
        {
            within = other;
        }
        match take_calls(&within.calls, tools) {
            Ok(Some(calls)) => {
                let count = calls.len();
                turn.calls = calls;
                turn.text = String::new();
                turn.reasoning = [within.thought, within.text]
                    .iter()
                    .filter(|part| !part.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n\n");
                return Settled::Recovered(count);
            }
            Err(why) => return Settled::Malformed(why),
            Ok(None) => {}
        }
    }
    if let Err(why) = settled {
        return Settled::Malformed(why);
    }
    turn.text = parsed.text;
    add_thought(turn, &parsed.thought);
    Settled::None
}

fn add_thought(turn: &mut TurnOutput, thought: &str) {
    if thought.is_empty() || turn.reasoning.contains(thought) {
        return;
    }
    if !turn.reasoning.trim().is_empty() {
        turn.reasoning.push_str("\n\n");
    }
    turn.reasoning.push_str(thought);
}

/// The calls to run, `None` when there are none, or why none of them can run.
/// One that can't run beside others that can goes along as it was written, so
/// it shows as a failed step.
fn take_calls(written: &[Written], tools: &[Value]) -> Result<Option<Vec<FunctionCall>>, String> {
    let offered = offered_tool_names(tools);
    let mut calls = Vec::new();
    let mut runs = 0;
    let mut why = None;
    for call in written {
        let name = offered_name(&call.name, &offered);
        let (name, arguments) = match (name, &call.arguments) {
            (Some(name), Ok(arguments)) => {
                runs += 1;
                (name, typed_arguments(arguments, &call.raw, name, tools))
            }
            (name, arguments) => {
                why.get_or_insert_with(|| match (name, arguments) {
                    (Some(name), Err(e)) => format!("the arguments of {name} are {e}"),
                    (None, Err(e)) if call.name.is_empty() => e.clone(),
                    _ => format!("there is no tool named {}", call.name),
                });
                let name = name.unwrap_or(match call.name.as_str() {
                    "" => NO_NAME,
                    name => name,
                });
                (name, call.raw.clone())
            }
        };
        calls.push(FunctionCall {
            call_id: crate::client::fresh_call_id("local_call_"),
            name: name.to_string(),
            arguments,
        });
    }
    match why {
        Some(why) if runs == 0 => Err(why),
        _ => Ok((runs > 0).then_some(calls)),
    }
}

/// The offered tool a written name means. Families prefix it their own way.
pub(super) fn offered_name<'a>(name: &str, offered: &[&'a str]) -> Option<&'a str> {
    let bare = ["functions.", "tools.", "recipient."]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
    offered
        .iter()
        .copied()
        .find(|&tool| tool == bare || tool == name)
}

/// Text formats write every scalar as text. This turns one back into the
/// number or boolean the tool's schema asks for.
fn typed_arguments(arguments: &str, raw: &str, name: &str, tools: &[Value]) -> String {
    let schema = tools
        .iter()
        .map(|tool| tool.get("function").unwrap_or(tool))
        .find(|tool| tool["name"] == name)
        .map(|tool| &tool["parameters"]["properties"]);
    let (Some(schema), Ok(Value::Object(mut fields))) = (schema, serde_json::from_str(arguments))
    else {
        return arguments.to_string();
    };
    let mut changed = false;
    for (key, value) in &mut fields {
        let wants = |kind: &str| {
            let asked = &schema[key.as_str()]["type"];
            asked == kind
                || asked
                    .as_array()
                    .is_some_and(|a| a.iter().any(|t| t == kind))
        };
        if wants("string") {
            // Text that looks like a list or an object is still text.
            if (value.is_array() && !wants("array")) || (value.is_object() && !wants("object")) {
                let written = super::local_scan::xml_value(raw, key)
                    .map_or_else(|| value.to_string(), str::to_string);
                *value = Value::String(written);
                changed = true;
            }
            continue;
        }
        let Some(text) = value.as_str() else {
            continue;
        };
        let Ok(typed) = serde_json::from_str::<Value>(text.trim()) else {
            continue;
        };
        let fits = match &typed {
            Value::Bool(_) => wants("boolean"),
            Value::Number(n) => wants("number") || (wants("integer") && !n.is_f64()),
            Value::Null => wants("null"),
            _ => false,
        };
        if fits {
            *value = typed;
            changed = true;
        }
    }
    if changed {
        Value::Object(fields).to_string()
    } else {
        arguments.to_string()
    }
}

/// Splits a whole local reply into its thinking and its words. Unlike the live
/// fold, it also reads a closer whose opener was in the prompt: templates
/// open the thinking for the model, so the reply starts inside it.
fn split_reply(text: &str) -> (String, String) {
    let mut thoughts: Vec<String> = Vec::new();
    let mut rest = text.trim().to_string();
    loop {
        let opened = match orphan_closer(&rest) {
            Some(open) => format!("{open}{rest}"),
            None => rest.clone(),
        };
        let (thought, body) = nyx_core::split_thought(&opened);
        // Each pass takes markup out, so the text shrinks until none is left.
        if thought.is_empty() && body.len() >= rest.len() {
            return (thoughts.join("\n\n"), rest);
        }
        if !thought.is_empty() {
            thoughts.push(thought);
        }
        rest = body;
    }
}

/// The opener a closer in `text` is missing, when there is one.
fn orphan_closer(text: &str) -> Option<&'static str> {
    PAIRS.iter().find_map(|&(open, close)| {
        let closers = text
            .match_indices(close)
            .filter(|(at, _)| !quoted(text, *at, close));
        (closers.count() > text.matches(open).count()).then_some(open)
    })
}

/// Stands for a [`Span`] while the thinking is split out, so that nothing in
/// the span is taken for the edge of a thought. Unicode never assigns it.
const HOLD: char = '\u{FDD0}';

/// `text` with the spans `hidden` picks swapped for their number.
fn hold(text: &str, spans: &[Span], hidden: impl Fn(&Span) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (number, span) in spans.iter().enumerate().filter(|(_, span)| hidden(span)) {
        out.push_str(&text[from..span.at]);
        out.push_str(&format!("{HOLD}{number}{HOLD}"));
        from = span.end;
    }
    out.push_str(&text[from..]);
    out
}

/// The words of `held`, and the spans among them in their places.
fn pieces<'a>(
    held: &'a str,
    spans: &'a [Span],
) -> impl Iterator<Item = Result<&'a str, &'a Span>> + 'a {
    held.split(HOLD).enumerate().map(|(at, piece)| {
        let number = (at % 2 == 1).then(|| piece.parse::<usize>().ok()).flatten();
        number.and_then(|n| spans.get(n)).map_or(Ok(piece), Err)
    })
}

/// `held` with the text of its spans back in place, as the model wrote it.
fn release(held: &str, text: &str, spans: &[Span]) -> String {
    pieces(held, spans)
        .map(|piece| piece.unwrap_or_else(|span| &text[span.at..span.end]))
        .collect()
}

/// Splits a reply that is one JSON object after the thinking, or at the end of
/// thinking that never closed.
pub(crate) fn split_json_reply(text: &str) -> (String, String) {
    let text = &text.replace(HOLD, "");
    let spans = spans(text, &[], &[]);
    let (mut thought, mut body) = split_reply(&hold(text, &spans, |_| true));
    let ends = |span: &Span| text[span.end..].trim().is_empty();
    if let (true, Some(last)) = (body.is_empty(), spans.iter().rposition(ends)) {
        let answer = format!("{HOLD}{last}{HOLD}");
        if let Some(rest) = thought.strip_suffix(&answer) {
            thought = rest.trim_end().to_string();
            body = answer;
        }
    }
    (
        release(&thought, text, &spans),
        release(&body, text, &spans),
    )
}

fn runs(calls: &[Written], offered: &[&str]) -> bool {
    calls
        .iter()
        .any(|call| call.arguments.is_ok() && offered_name(&call.name, offered).is_some())
}

fn parse_reply(text: &str, reader: Reader, offered: &[&str]) -> Parsed {
    parse_in(text, Family::call_syntaxes(reader.family), reader, offered)
}

/// The calls of a reply whose family syntax found none, read in every other
/// syntax. `None` unless that finds a call that can run.
fn parse_other(text: &str, reader: Reader, offered: &[&str]) -> Option<Parsed> {
    let all = Family::other_syntaxes();
    let mut other = parse_in(text, all, reader, offered);
    if runs(&other.calls, offered) {
        return Some(other);
    }
    // A frame of one family around the calls of another.
    let inner: Vec<CallSyntax> = all
        .iter()
        .copied()
        .filter(|s| !matches!(s, CallSyntax::Harmony | CallSyntax::Muse))
        .collect();
    if other.calls.is_empty() {
        // Reading the words again is safe only when a frame held them.
        let held = text.replace(HOLD, "");
        let found = spans(&held, all, offered);
        let outside = hold(&held, &found, |span| matches!(span.kind, Kind::Calls(_)));
        if find_mark(&outside, "<|message|>").is_none()
            || (super::local_harmony::parse_harmony(&outside).is_none()
                && parse_muse(&outside).is_none())
        {
            return None;
        }
        let within = parse_in(&other.text, &inner, reader, offered);
        if !runs(&within.calls, offered) {
            return None;
        }
        push_line(&mut other.thought, &within.thought);
        other.calls = within.calls;
        other.text = within.text;
        return Some(other);
    }
    let mut framed = Parsed {
        calls: Vec::new(),
        text: other.text,
        thought: other.thought,
    };
    for call in &other.calls {
        let within = parse_in(&call.raw, &inner, reader, offered);
        if runs(&within.calls, offered) {
            framed.calls.extend(within.calls);
        } else {
            framed.calls.push(call.clone());
        }
    }
    runs(&framed.calls, offered).then_some(framed)
}

fn parse_in(text: &str, syntaxes: &[CallSyntax], reader: Reader, offered: &[&str]) -> Parsed {
    let text = &text.replace(HOLD, "");
    let spans = spans(text, syntaxes, offered);
    // These two frame the whole reply, thinking and words included. A frame
    // inside the arguments of another family's call is not one.
    let outside = hold(text, &spans, |span| matches!(span.kind, Kind::Calls(_)));
    for syntax in syntaxes {
        let parse = match syntax {
            CallSyntax::Harmony => super::local_harmony::parse_harmony,
            CallSyntax::Muse => parse_muse,
            _ => continue,
        };
        if parse(&outside).is_some() {
            if let Some(parsed) = parse(text) {
                return parsed;
            }
        }
    }
    let (mut thought, body) = split_reply(&hold(text, &spans, |_| true));
    let mut calls = unclosed_calls(&mut thought, &body, text, &spans);
    let thought = release(&thought, text, &spans).trim().to_string();
    let mixed = syntaxes.contains(&CallSyntax::Mixed)
        && !Family::call_syntaxes(reader.family).contains(&CallSyntax::Json);
    if reader.json_only || syntaxes.contains(&CallSyntax::Json) {
        let shaped = !mixed
            || pieces(&body, &spans).all(|piece| match piece {
                Err(Span {
                    kind: Kind::Json(value),
                    ..
                }) => shaped_like_call(value),
                _ => true,
            });
        if let Some(calls) = shaped
            .then(|| json_reply(&body, &spans, reader.json_only, offered))
            .flatten()
        {
            return Parsed {
                calls,
                thought,
                ..Parsed::default()
            };
        }
    }
    let mut words = String::new();
    for piece in pieces(&body, &spans) {
        match piece {
            Ok(piece) => words.push_str(piece),
            Err(span) => match &span.kind {
                Kind::Calls(written) => calls.extend(written.iter().cloned()),
                Kind::Json(_) => words.push_str(&text[span.at..span.end]),
            },
        }
    }
    let words = words.trim();
    let object = words.strip_prefix('{').map(str::trim_start);
    if reader.json_only
        && calls.is_empty()
        && object.is_some_and(|f| f.starts_with("\"name\"") || f.starts_with("\"calls\""))
    {
        let why = match json_arguments(words) {
            Err(why) => format!("the call is {why}"),
            Ok(_) => "the call has no tool name".into(),
        };
        calls.push(Written::broken(&why, words));
    }
    Parsed {
        calls,
        text: words.to_string(),
        thought,
    }
}

/// Takes the calls a reply ends with out of a `thought` that never closed: the
/// model went on to its call without the closer.
fn unclosed_calls(thought: &mut String, body: &str, text: &str, spans: &[Span]) -> Vec<Written> {
    let is_call = |span: &Span| matches!(span.kind, Kind::Calls(_));
    let ends = spans
        .last()
        .is_some_and(|span| text[span.end..].trim().is_empty());
    if !ends || pieces(body, spans).any(|piece| piece.is_err_and(is_call)) {
        return Vec::new();
    }
    let mut calls = Vec::new();
    for (number, span) in spans.iter().enumerate().rev() {
        let Kind::Calls(written) = &span.kind else {
            break;
        };
        let Some(rest) = thought
            .trim_end()
            .strip_suffix(&format!("{HOLD}{number}{HOLD}"))
        else {
            break;
        };
        *thought = rest.trim_end().to_string();
        calls.splice(0..0, written.iter().cloned());
    }
    calls
}

/// Llama 3, and any request that asked for one JSON object: the reply is JSON
/// calls and nothing else. Nothing marks them, so unless `only` JSON could
/// come, each must name an offered tool. Otherwise it is the answer.
fn json_reply(body: &str, spans: &[Span], only: bool, offered: &[&str]) -> Option<Vec<Written>> {
    let mut body = body.trim();
    for end in ["<|eom_id|>", "<|eot_id|>"] {
        body = body.strip_suffix(end).unwrap_or(body).trim();
    }
    let mut calls = Vec::new();
    for piece in pieces(body, spans) {
        match piece {
            Ok(words) if words.chars().all(|c| c == ';' || c.is_whitespace()) => {}
            Err(Span {
                kind: Kind::Json(value),
                ..
            }) => calls.push(json_call(value)?),
            _ => return None,
        }
    }
    let known = |call: &Written| offered_name(&call.name, offered).is_some();
    (!calls.is_empty() && (only || calls.iter().all(known))).then_some(calls)
}

/// Whether unmarked JSON holds a tool name, its arguments and nothing else.
fn shaped_like_call(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        (fields.contains_key("arguments") || fields.contains_key("parameters"))
            && fields.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "name" | "arguments" | "parameters" | "id" | "type"
                )
            })
    })
}

/// `raw` as one JSON object: the arguments of a call. Text after the object is
/// noise a model adds.
pub(super) fn json_arguments(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok("{}".into());
    }
    let start = raw.find(['{', '"']).unwrap_or(0);
    let mut values = serde_json::Deserializer::from_str(&raw[start..]).into_iter::<Value>();
    match values.next() {
        Some(Ok(Value::Object(fields))) => Ok(Value::Object(fields).to_string()),
        // Some models put the object in a string of JSON.
        Some(Ok(Value::String(inner))) if inner.trim_start().starts_with('{') => {
            json_arguments(&inner)
        }
        Some(Ok(_)) => Err("not a JSON object".into()),
        Some(Err(e)) => Err(format!("not valid JSON ({e})")),
        None => Err("not valid JSON".into()),
    }
}

/// `{"name": …, "arguments": …}`, as Hermes, Qwen3, Llama and Mistral write it.
pub(super) fn json_call(item: &Value) -> Option<Written> {
    let name = item["name"].as_str().filter(|name| !name.is_empty())?;
    let arguments = item.get("arguments").or_else(|| item.get("parameters"));
    let raw = match arguments {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(arguments) => arguments.to_string(),
    };
    Some(Written::new(name, &raw))
}

/// Where `mark` first stands outside code. In a code block or between
/// backticks it is an example, and showing one must never run a tool.
pub(super) fn find_mark(text: &str, mark: &str) -> Option<usize> {
    text.match_indices(mark)
        .map(|(at, _)| at)
        .find(|&at| !in_code(text, at))
}

fn in_code(text: &str, at: usize) -> bool {
    let (before, after) = text.split_at(at);
    let (above, line) = before.rsplit_once('\n').unwrap_or(("", before));
    let fences = above
        .lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count();
    let closed = after.lines().next().unwrap_or("").contains('`');
    fences % 2 == 1 || (line.matches('`').count() % 2 == 1 && closed)
}

/// Muse Glimmer: `<|start|>assistant to=WHO<|message|>…<|eom|>`. `self` is
/// thinking, `user` and `commentary` are words, and any other name is a tool.
fn parse_muse(text: &str) -> Option<Parsed> {
    const MESSAGE: &str = "<|message|>";
    let has = |mark| find_mark(text, mark).is_some();
    if has("<|channel|>") || !(has("<atem:") || (has("to=") && has(MESSAGE))) {
        return None;
    }
    let mut out = Parsed::default();
    let mut rest = text;
    if !text.contains(MESSAGE) {
        let at = find_mark(text, "<atem:")?;
        out.calls = atem_calls(&text[at..]);
        out.text = text[..at].trim().to_string();
        return (!out.calls.is_empty()).then_some(out);
    }
    while let Some(at) = rest.find(MESSAGE) {
        let to = super::local_harmony::recipient(&rest[..at]).unwrap_or("user");
        let after = &rest[at + MESSAGE.len()..];
        let end = ["<|eom|>", "<|eot|>", "<|start|>"]
            .iter()
            .filter_map(|stop| after.find(stop))
            .min()
            .unwrap_or(after.len());
        let body = after[..end].trim();
        match to {
            "self" => push_line(&mut out.thought, body),
            "user" | "commentary" => push_line(&mut out.text, body),
            name => {
                let calls = atem_calls(body);
                if calls.is_empty() {
                    out.calls.push(Written::new(name, body));
                }
                out.calls.extend(calls);
            }
        }
        rest = &after[end..];
        for stop in ["<|eom|>", "<|eot|>"] {
            rest = rest.strip_prefix(stop).unwrap_or(rest);
        }
    }
    super::local_harmony::after_frames(rest, &mut out);
    Some(out)
}

pub(super) fn push_line(to: &mut String, line: &str) {
    if !to.is_empty() && !line.is_empty() {
        to.push('\n');
    }
    to.push_str(line);
}

pub(super) fn atem_calls(text: &str) -> Vec<Written> {
    let mut calls = Vec::new();
    for part in text.split("<atem:invoke name=\"").skip(1) {
        let (name, body) = part.split_once("\">").unwrap_or(("", part));
        let name = xml_text(name);
        let Some((body, _)) = body.split_once("</atem:invoke>") else {
            calls.push(Written {
                arguments: Err("cut off: </atem:invoke> is missing".into()),
                ..Written::new(&name, body)
            });
            continue;
        };
        let mut fields = serde_json::Map::new();
        let mut open = false;
        for field in body.split("<atem:parameter name=\"").skip(1) {
            let field = field
                .split_once("\">")
                .and_then(|(key, rest)| Some((key, rest.rsplit_once("</atem:parameter>")?.0)));
            let Some((key, value)) = field else {
                open = true;
                break;
            };
            // Lists and objects are JSON. Everything else is the text itself.
            let nested = value.trim_start().starts_with(['{', '[']);
            let value = nested
                .then(|| serde_json::from_str(value).ok())
                .flatten()
                .unwrap_or_else(|| json!(value));
            fields.insert(xml_text(key), value);
        }
        calls.push(Written {
            arguments: if open {
                Err("cut off: </atem:parameter> is missing".into())
            } else {
                Ok(Value::Object(fields).to_string())
            },
            ..Written::new(&name, body)
        });
    }
    calls
}

fn xml_text(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Vec<Value> {
        vec![
            json!({"type": "function", "name": "read_file", "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "limit": {"type": "integer"},
                    "raw": {"type": "boolean"}
                }
            }}),
            json!({"type": "function", "function": {"name": "todo_write", "parameters": {
                "type": "object",
                "properties": {"items": {"type": "array"}}
            }}}),
        ]
    }

    fn settle(family: Family, text: &str) -> (Settled, TurnOutput) {
        let mut turn = TurnOutput {
            text: text.into(),
            ..TurnOutput::default()
        };
        let reader = Reader {
            family: Some(family),
            json_only: false,
        };
        let settled = settle_turn(&mut turn, &tools(), reader);
        (settled, turn)
    }

    /// One whole reply per family, as its own chat template lays it out:
    /// thinking, words, then a call.
    const REPLIES: [(Family, &str); 8] = [
        (
            Family::Harmony,
            "<|channel|>analysis<|message|>Look first.<|end|><|start|>assistant<|channel|>commentary<|message|>Reading it.<|end|><|start|>assistant to=functions.read_file<|channel|>commentary json<|message|>{\"path\":\"a.rs\",\"limit\":5}<|call|>",
        ),
        (
            Family::Muse,
            " to=self<|message|>Look first.<|eom|><|start|>assistant to=commentary<|message|>Reading it.<|eom|><|start|>assistant to=read_file<|message|><atem:function_calls>\n<atem:invoke name=\"read_file\">\n<atem:parameter name=\"path\">a.rs</atem:parameter>\n<atem:parameter name=\"limit\">5</atem:parameter>\n</atem:invoke>\n</atem:function_calls><|eom|>",
        ),
        (
            Family::Gemma4,
            "<|channel>thought\nLook first.\n<channel|>Reading it.<|tool_call>call:read_file{limit:5,path:<|\"|>a.rs<|\"|>}<tool_call|>",
        ),
        (
            Family::Gemma,
            "<think>Look first.</think>Reading it.<start_function_call>call:read_file{limit:5,path:<escape>a.rs<escape>}<end_function_call>",
        ),
        (
            Family::Qwen,
            "<think>\nLook first.\n</think>\n\nReading it.\n\n<tool_call>\n<function=read_file>\n<parameter=path>\na.rs\n</parameter>\n<parameter=limit>\n5\n</parameter>\n</function>\n</tool_call>",
        ),
        // Hermes and Qwen3 write JSON in the same tag.
        (
            Family::Qwen,
            "<think>\nLook first.\n</think>\nReading it.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\", \"limit\": 5}}\n</tool_call>",
        ),
        (
            Family::Mistral,
            "[THINK]Look first.[/THINK]Reading it.[TOOL_CALLS]read_file[ARGS]{\"path\": \"a.rs\", \"limit\": 5}</s>",
        ),
        (
            Family::Mistral,
            "[THINK]Look first.[/THINK]Reading it.[TOOL_CALLS][{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\", \"limit\": 5}, \"id\": \"abc\"}]",
        ),
    ];

    #[test]
    fn every_family_reply_splits_into_thinking_words_and_a_call() {
        for (family, text) in REPLIES {
            let known = Some(family);
            // The same reply reads the same when nothing says whose it is.
            for reader in [known, None] {
                let mut turn = TurnOutput {
                    text: text.into(),
                    ..TurnOutput::default()
                };
                let reader = Reader {
                    family: reader,
                    json_only: false,
                };
                let settled = settle_turn(&mut turn, &tools(), reader);
                assert_eq!(settled, Settled::Recovered(1), "{text}");
                assert_eq!(turn.reasoning, "Look first.", "{text}");
                assert_eq!(turn.text, "Reading it.", "{text}");
                assert_eq!(turn.calls[0].name, "read_file");
                assert_eq!(
                    turn.calls[0].arguments, r#"{"limit":5,"path":"a.rs"}"#,
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn llama_writes_its_call_as_the_whole_reply() {
        let call = r#"{"name": "read_file", "parameters": {"path": "a.rs"}}"#;
        for text in [call.to_string(), format!("<|python_tag|>{call}<|eom_id|>")] {
            let (settled, turn) = settle(Family::Llama, &text);
            assert_eq!(settled, Settled::Recovered(1), "{text}");
            assert_eq!(turn.calls[0].arguments, r#"{"path":"a.rs"}"#);
            assert_eq!(turn.text, "");
        }
        // JSON the person asked for is the answer.
        let answer = r#"{"name": "Ada", "parameters": {}}"#;
        let (settled, turn) = settle(Family::Llama, answer);
        assert_eq!((settled, turn.text.as_str()), (Settled::None, answer));
    }

    #[test]
    fn a_call_cut_short_says_why_in_every_family() {
        for (family, text, why) in [
            (
                Family::Harmony,
                "<|channel|>commentary to=functions.read_file<|message|>{\"path\":",
                "the arguments of read_file are not valid JSON (EOF while parsing a value at line 1 column 8)",
            ),
            (
                Family::Muse,
                " to=read_file<|message|><atem:function_calls>\n<atem:invoke name=\"read_file\">\n<atem:parameter name=\"path\">a.",
                "the arguments of read_file are cut off: </atem:invoke> is missing",
            ),
            (
                Family::Gemma4,
                "<|tool_call>call:read_file{path:<|\"|>a.",
                "the arguments of read_file are cut off or misplaced: the end of a text value was expected at character 25",
            ),
            (
                Family::Qwen,
                "<tool_call>\n<function=read_file>\n<parameter=path>\na.",
                "the <tool_call> block is cut off or its parameters are not closed",
            ),
            (
                Family::Qwen,
                "<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \n</tool_call>",
                "the <tool_call> block is not valid JSON (EOF while parsing a value at line 1 column 43)",
            ),
            (
                Family::Mistral,
                "[TOOL_CALLS]read_file[ARGS]{\"path\": \"a.",
                "the arguments of read_file are not valid JSON (EOF while parsing a string at line 1 column 12)",
            ),
            (
                Family::Llama,
                "<|python_tag|>{\"name\": \"read_file\", \"parameters\": {",
                "the call is not valid JSON (EOF while parsing an object at line 1 column 37)",
            ),
            (
                Family::Gemma4,
                "<|tool_call>call:open_door{}<tool_call|>",
                "there is no tool named open_door",
            ),
        ] {
            let (settled, turn) = settle(family, text);
            assert_eq!(settled, Settled::Malformed(why.into()), "{text}");
            assert_eq!(turn.calls, []);
        }
    }

    #[test]
    fn a_broken_call_beside_a_good_one_stays_as_a_failing_call() {
        let (settled, turn) = settle(
            Family::Gemma4,
            "<|tool_call>call:read_file{path:<|\"|>a.rs<|\"|>}<tool_call|><|tool_call>call:read_file{path}<tool_call|>",
        );
        assert_eq!(settled, Settled::Recovered(2));
        assert_eq!(turn.calls[0].arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(turn.calls[1].name, "read_file");
        assert_eq!(turn.calls[1].arguments, "call:read_file{path}");
    }

    #[test]
    fn gemma_arguments_keep_lists_objects_and_punctuation() {
        let (settled, turn) = settle(
            Family::Gemma4,
            "<|tool_call>call:todo_write{items:[{done:true,note:<|\"|>a, b: {c}\n\"d\"<|\"|>,rank:-1.5},{done:false,note:null}]}<tool_call|>",
        );
        assert_eq!(settled, Settled::Recovered(1));
        let arguments: Value = serde_json::from_str(&turn.calls[0].arguments).unwrap();
        assert_eq!(
            arguments,
            json!({"items": [
                {"done": true, "note": "a, b: {c}\n\"d\"", "rank": -1.5},
                {"done": false, "note": null}
            ]})
        );
    }

    #[test]
    fn deep_gemma_nesting_is_an_error_and_not_a_crash() {
        let text = format!("<|tool_call>call:read_file{{path:{}", "[".repeat(100_000));
        assert_eq!(
            settle(Family::Gemma4, &text).0,
            Settled::Malformed("the arguments of read_file are nested too deep".into())
        );
    }

    #[test]
    fn text_values_take_the_type_the_schema_asks_for() {
        let (_, turn) = settle(
            Family::Qwen,
            "<function=read_file><parameter=path>42</parameter><parameter=limit>7</parameter><parameter=raw>true</parameter></function>",
        );
        assert_eq!(
            turn.calls[0].arguments,
            r#"{"limit":7,"path":"42","raw":true}"#
        );
    }

    #[test]
    fn a_call_written_inside_the_thinking_still_runs() {
        let mut turn = TurnOutput {
            reasoning: "I should read it.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\"}}\n</tool_call>".into(),
            ..TurnOutput::default()
        };
        let settled = settle_turn(&mut turn, &tools(), Reader::default());
        assert_eq!(settled, Settled::Recovered(1));
        assert_eq!(turn.calls[0].name, "read_file");
        assert_eq!(turn.reasoning, "I should read it.");
        assert_eq!(turn.text, "");
    }

    #[test]
    fn calls_shown_in_a_code_block_are_not_run() {
        let text = "Write it like this:\n```\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {}}\n</tool_call>\n```";
        let (settled, turn) = settle(Family::Qwen, text);
        assert_eq!((settled, turn.text.as_str()), (Settled::None, text));
    }

    #[test]
    fn a_native_call_with_no_name_is_reported() {
        let call = |name: &str| FunctionCall {
            call_id: "c".into(),
            name: name.into(),
            arguments: "{\"path\":\"a.rs\"}".into(),
        };
        let mut lone = TurnOutput {
            calls: vec![call("")],
            ..TurnOutput::default()
        };
        assert_eq!(
            settle_turn(&mut lone, &tools(), Reader::default()),
            Settled::Malformed("the call has no tool name".into())
        );
        let mut beside = TurnOutput {
            calls: vec![call("read_file"), call("")],
            ..TurnOutput::default()
        };
        assert_eq!(
            settle_turn(&mut beside, &tools(), Reader::default()),
            Settled::None
        );
        assert_eq!(beside.calls[1].name, "unreadable_tool_call");
    }

    #[test]
    fn a_reply_that_starts_inside_its_thinking_is_split() {
        for (text, thought, body) in [
            ("plan it\n</think>\n\nDone.", "plan it", "Done."),
            ("plan it</think>Done.", "plan it", "Done."),
            ("plan it<channel|>Done.", "plan it", "Done."),
            ("plan it[/THINK]Done.", "plan it", "Done."),
            (
                "one <think>two</think> three</think>Done.",
                "one two three",
                "Done.",
            ),
            ("<think>one</think>two</think>Done.", "one\n\ntwo", "Done."),
            ("</think>Done.", "", "Done."),
            ("<think>never closed", "never closed", ""),
            ("Close it with `</think>`.", "", "Close it with `</think>`."),
            (
                "The user said \"hi\"</think>Done.",
                "The user said \"hi\"",
                "Done.",
            ),
        ] {
            assert_eq!(
                split_reply(text),
                (thought.to_string(), body.to_string()),
                "{text}"
            );
        }
    }

    #[test]
    fn a_reply_about_the_markup_is_shown_and_runs_nothing() {
        let gemma = r#"call:read_file{path:<|"|>a.rs<|"|>}<tool_call|>"#;
        for (family, text) in [
            (
                Family::Gemma4,
                format!("It writes:\n```\n<|tool_call>{gemma}\n```\nThat reads a file."),
            ),
            (
                Family::Gemma4,
                format!("It writes `<|tool_call>{gemma}` to read a file."),
            ),
            (
                Family::Qwen,
                format!("It writes `{}` to read a file.", reads("a.rs")),
            ),
            (
                Family::Qwen,
                "It writes `<function=read_file><parameter=path>a.rs</parameter></function>`.".into(),
            ),
            (
                Family::Mistral,
                "It writes:\n```\n[TOOL_CALLS]read_file[ARGS]{\"path\":\"a.rs\"}\n```".into(),
            ),
            (
                Family::Harmony,
                "Use `<|channel|>` to select a channel.".into(),
            ),
            (
                Family::Harmony,
                "Use <|channel|> to select a channel.".into(),
            ),
            (
                Family::Harmony,
                "It writes `<|channel|>commentary to=functions.read_file<|message|>{}<|call|>` to read a file.".into(),
            ),
            (
                Family::Muse,
                "Calls start with `<atem:invoke name=\"read_file\">` and end later.".into(),
            ),
            (Family::Muse, "The <atem: prefix marks a call.".into()),
        ] {
            let (settled, turn) = settle(family, &text);
            assert_eq!(settled, Settled::None, "{text}");
            assert_eq!(turn.text, text);
            assert_eq!(turn.calls, []);
        }
    }

    /// Editing a prompt template puts thinking tags in the file's own text.
    #[test]
    fn thinking_tags_inside_an_argument_reach_the_tool() {
        let kept = r#"{"path":"<think>keep me</think>"}"#;
        for (family, call) in [
            (
                Family::Gemma4,
                r#"<|tool_call>call:read_file{path:<|"|><think>keep me</think><|"|>}<tool_call|>"#,
            ),
            (
                Family::Qwen,
                "<tool_call>\n<function=read_file>\n<parameter=path>\n<think>keep me</think>\n</parameter>\n</function>\n</tool_call>",
            ),
            (
                Family::Qwen,
                r#"<tool_call>{"name":"read_file","arguments":{"path":"<think>keep me</think>"}}</tool_call>"#,
            ),
            (
                Family::Mistral,
                r#"[TOOL_CALLS]read_file[ARGS]{"path":"<think>keep me</think>"}"#,
            ),
            (
                Family::Llama,
                r#"{"name":"read_file","parameters":{"path":"<think>keep me</think>"}}"#,
            ),
        ] {
            for (before, after, thought) in [
                ("", "", ""),
                ("<think>Look first.</think>", "", "Look first."),
                ("Look first.</think>", "", "Look first."),
                ("<think>Look first.", "", "Look first."),
                ("<think>Look first.", "</think>", "Look first."),
            ] {
                let text = format!("{before}{call}{after}");
                let (settled, turn) = settle(family, &text);
                if family == Family::Llama && before == "<think>Look first." {
                    // Nothing marks this JSON as a call, and it stands among
                    // the words of a thought, so it is only thought about.
                    assert_eq!(settled, Settled::None, "{text}");
                    assert_eq!(turn.calls, [], "{text}");
                    continue;
                }
                assert_eq!(settled, Settled::Recovered(1), "{text}");
                assert_eq!(turn.calls[0].arguments, kept, "{text}");
                assert_eq!(turn.reasoning, thought, "{text}");
                assert_eq!(turn.text, "", "{text}");
            }
        }
    }

    /// `<tool_call>` for `path`, as Qwen writes it.
    fn reads(path: &str) -> String {
        format!(r#"<tool_call>{{"name":"read_file","arguments":{{"path":"{path}"}}}}</tool_call>"#)
    }

    fn paths(turn: &TurnOutput) -> Vec<String> {
        let path = |call: &FunctionCall| {
            let arguments: Value = serde_json::from_str(&call.arguments).unwrap();
            arguments["path"].as_str().unwrap().to_string()
        };
        turn.calls.iter().map(path).collect()
    }

    #[test]
    fn a_call_that_was_only_thought_about_does_not_run() {
        let (a, b, c) = (reads("a"), reads("b"), reads("c"));
        for (text, run, words) in [
            (format!("<think>Not {a}, use `B`</think>{b}"), vec!["b"], ""),
            (
                format!("<think>Not {a}: \"no\"</think>Done."),
                vec![],
                "Done.",
            ),
            (
                format!("<think>Not {a}.</think>{}", reads("<think>b")),
                vec!["<think>b"],
                "",
            ),
            (
                format!("{a}<think>maybe {c} no</think>{b}"),
                vec!["a", "b"],
                "",
            ),
            (format!("{a}<think>hidden</think>Done."), vec!["a"], "Done."),
            (
                format!("<think>I could write <tool_call>{{\"name\": hm</think>{b}"),
                vec!["b"],
                "",
            ),
            (format!("<think>```\nfoo</think>{b}"), vec!["b"], ""),
            (
                format!("<think>it `s</think>{}", reads("`b`")),
                vec!["`b`"],
                "",
            ),
        ] {
            let (_, turn) = settle(Family::Qwen, &text);
            assert_eq!(paths(&turn), run, "{text}");
            assert_eq!(turn.text, words, "{text}");
        }
    }

    #[test]
    fn a_rejected_call_does_not_stand_in_for_one_that_cannot_run() {
        let no = r#"[TOOL_CALLS]read_file[ARGS]{"path":"no"}"#;
        for (call, why) in [
            (
                r#"[TOOL_CALLS]read_file[ARGS]{"path": "a"#,
                "the arguments of read_file are not valid JSON (EOF while parsing a string at line 1 column 11)",
            ),
            (
                "[TOOL_CALLS]open_door[ARGS]{}",
                "there is no tool named open_door",
            ),
        ] {
            let text = format!("[THINK]Not {no}, too risky.[/THINK]{call}");
            let (settled, turn) = settle(Family::Mistral, &text);
            assert_eq!(settled, Settled::Malformed(why.into()), "{text}");
            assert_eq!(turn.calls, []);
            // The same with the thinking already split out by the server.
            let mut turn = TurnOutput {
                text: call.into(),
                reasoning: format!("Not {no}, too risky."),
                ..TurnOutput::default()
            };
            let settled = settle_turn(&mut turn, &tools(), Reader::default());
            assert_eq!(settled, Settled::Malformed(why.into()), "{call}");
        }
    }

    #[test]
    fn a_format_named_in_the_thinking_does_not_swallow_the_call() {
        let call = "<tool_call>\n<function=read_file>\n<parameter=path>\na\n</parameter>\n</function>\n</tool_call>";
        for thought in [
            "Format is <function=write_file> then <parameter=path> for the path.",
            "<tool_call>\n<function=write_file>\n<parameter=path>\nb",
            "<tool_call>\n<function=write_file>\n<parameter=path>\nb\n</parameter>\nWait.",
        ] {
            for call in [call, &reads("a")] {
                let text = format!("<think>\n{thought}\n</think>\n\n{call}");
                let (settled, turn) = settle(Family::Qwen, &text);
                assert_eq!(settled, Settled::Recovered(1), "{text}");
                assert_eq!(turn.calls[0].name, "read_file", "{text}");
                assert_eq!(paths(&turn), ["a"], "{text}");
                assert_eq!(turn.reasoning, thought, "{text}");
            }
        }
    }

    #[test]
    fn a_code_block_in_the_thinking_ends_with_it() {
        let fenced = r#"<|tool_call>call:read_file{path:<|"|>a\n```\nb\n```\n<|"|>}<tool_call|>"#
            .replace("\\n", "\n");
        for thought in ["1. ```bash\n   ls\n   ```\n2. Go.", "Draft:\n```bash\nls"] {
            let text = format!("<|channel>thought\n{thought}\n<channel|>{fenced}");
            let (_, turn) = settle(Family::Gemma4, &text);
            assert_eq!(paths(&turn), ["a\n```\nb\n```\n"], "{text}");
        }
        let text = format!(
            "<think>\nDraft:\n```bash\nls\n</think>\nExample:\n```\n{}\n```",
            reads("a")
        );
        let (settled, turn) = settle(Family::Qwen, &text);
        assert_eq!(settled, Settled::None);
        assert_eq!(turn.text, format!("Example:\n```\n{}\n```", reads("a")));
    }

    #[test]
    fn an_example_in_any_code_block_is_not_run() {
        let call = reads("a");
        for text in [
            format!("- ```xml\n  {call}\n  ```"),
            format!("> ```\n> {call}\n> ```"),
            format!("~~~\n{call}\n~~~"),
            format!("````markdown\n```xml\n{call}\n```\n{call}\n````"),
            format!("Example: ```xml\n{call}\n```\nThat is all."),
            format!("```xml\nIt ends with `</think>`.\n{call}\n```"),
            format!("\u{4f7f}\u{7528}`{call}`\u{6765}"),
            format!("the tag`{call}`"),
            format!("`\n{call}\n`"),
            format!("<think>Show it.</think>```\nIt ends with </think>\n{call}\n```"),
        ] {
            let (settled, turn) = settle(Family::Qwen, &text);
            assert_eq!(settled, Settled::None, "{text}");
            assert_eq!(turn.calls, [], "{text}");
        }
    }

    #[test]
    fn a_call_after_a_code_block_runs_and_one_inside_does_not() {
        let (a, b) = (reads("a"), reads("b"));
        for shown in [
            format!("```markdown\n# T\n```bash\nls\n```\n{b}\n```\nSaving it."),
            "```bash\nls\n``` Now I read.".into(),
            "```bash\nls\n```: that lists.".into(),
            "``` bash\nls\n```\n```py\nx\n```".into(),
        ] {
            let (settled, turn) = settle(Family::Qwen, &format!("{shown}\n{a}"));
            assert_eq!(settled, Settled::Recovered(1), "{shown}");
            assert_eq!(paths(&turn), ["a"], "{shown}");
            assert_eq!(turn.text, shown);
        }
    }

    #[test]
    fn a_call_in_another_familys_shape_is_read_or_reported() {
        let json = r#"{"name":"read_file","arguments":{"path":"a"}}"#;
        for (family, text) in [
            (Family::Mistral, format!("[TOOL_CALLS]{json}")),
            (Family::Gemma4, format!("<|tool_call>{json}<tool_call|>")),
            (Family::Qwen, format!("<tool_call>{json}}}\n</tool_call>")),
        ] {
            let (settled, turn) = settle(family, &text);
            assert_eq!(settled, Settled::Recovered(1), "{text}");
            assert_eq!(paths(&turn), ["a"], "{text}");
            assert_eq!(turn.text, "", "{text}");
        }
        let two = format!("[TOOL_CALLS]{json}\n{json}");
        assert_eq!(settle(Family::Mistral, &two).0, Settled::Recovered(2));
        for (family, text) in [
            (Family::Mistral, "[TOOL_CALLS]read_file(path=\"a\")"),
            (
                Family::Mistral,
                "[TOOL_CALLS]read_file\n```json\n{\"path\":\"a\"}\n```",
            ),
            (
                Family::Gemma4,
                "<|tool_call>read_file(path=\"a\")<tool_call|>",
            ),
        ] {
            let (settled, _) = settle(family, text);
            assert!(matches!(settled, Settled::Malformed(_)), "{text}");
        }
    }

    #[test]
    fn a_call_after_thinking_that_never_closed_runs() {
        let text = format!(
            "Reading it.\n<think>hm, not {}. So:\n{}",
            reads("b"),
            reads("a")
        );
        let (settled, turn) = settle(Family::Qwen, &text);
        assert_eq!(settled, Settled::Recovered(1));
        assert_eq!(paths(&turn), ["a"]);
        assert_eq!(turn.text, "Reading it.");
        assert_eq!(turn.reasoning, format!("hm, not {}. So:", reads("b")));
    }

    #[test]
    fn a_lone_thinking_tag_in_an_argument_does_not_lose_the_call() {
        let kept = r#"{"path":"x</think>y"}"#;
        for (family, text) in [
            (Family::Qwen, reads("x</think>y")),
            (
                Family::Gemma4,
                r#"<|tool_call>call:read_file{path:<|"|>x</think>y<|"|>}<tool_call|>"#.into(),
            ),
            (
                Family::Mistral,
                r#"[TOOL_CALLS]read_file[ARGS]{"path":"x</think>y"}"#.into(),
            ),
            (
                Family::Llama,
                r#"{"name":"read_file","parameters":{"path":"x</think>y"}}"#.into(),
            ),
        ] {
            let (settled, turn) = settle(family, &text);
            assert_eq!(settled, Settled::Recovered(1), "{text}");
            assert_eq!(turn.calls[0].arguments, kept, "{text}");
            assert_eq!(turn.reasoning, "", "{text}");
        }
        let reply = r#"{"reply":"Close it with </think> then talk."}"#;
        assert_eq!(split_json_reply(reply), (String::new(), reply.into()));
    }

    #[test]
    fn mistral_calls_end_where_their_json_does() {
        let call = r#"[TOOL_CALLS]read_file[ARGS]{"path":"a"}"#;
        let example = format!("\n```\n{call}\n```");
        let (_, turn) = settle(Family::Mistral, &format!("{call}{example}"));
        assert_eq!(paths(&turn), ["a"]);
        assert_eq!(turn.text, example.trim());
        let inside = r#"[TOOL_CALLS]read_file[ARGS]{"path":"[TOOL_CALLS]read_file{}"}"#;
        let (_, turn) = settle(Family::Mistral, inside);
        assert_eq!(paths(&turn), ["[TOOL_CALLS]read_file{}"]);
        let (_, turn) = settle(Family::Mistral, &format!("{call}{call}"));
        assert_eq!(paths(&turn), ["a", "a"]);
    }

    #[test]
    fn words_about_a_marker_stay_with_and_without_tools() {
        for (family, text) in [
            (
                Family::Mistral,
                "The [TOOL_CALLS] token starts a list. More words.",
            ),
            (Family::Gemma4, "The <|tool_call> token opens a call. {x}"),
            (Family::Qwen, "The <tool_call> tag wraps a call."),
            (Family::Qwen, "Inside <tool_call> read_file goes as JSON."),
        ] {
            for tools in [tools(), vec![]] {
                let mut turn = TurnOutput {
                    text: text.into(),
                    ..TurnOutput::default()
                };
                let reader = Reader {
                    family: Some(family),
                    json_only: false,
                };
                assert_eq!(settle_turn(&mut turn, &tools, reader), Settled::None);
                assert_eq!(turn.text, text);
            }
        }
    }

    #[test]
    fn a_frame_inside_an_argument_is_not_the_replys_frame() {
        let path = "<|channel|>analysis<|message|>x<|end|>";
        let mut turn = TurnOutput {
            text: reads(path),
            ..TurnOutput::default()
        };
        let settled = settle_turn(&mut turn, &tools(), Reader::default());
        assert_eq!(settled, Settled::Recovered(1));
        assert_eq!(paths(&turn), [path]);
    }

    #[test]
    fn words_after_the_last_frame_are_kept() {
        for (family, text) in [
            (
                Family::Harmony,
                "<|channel|>analysis<|message|>x<|end|>Done, to=5.",
            ),
            (
                Family::Muse,
                "<|start|>assistant to=self<|message|>x<|eom|>Done, to=5.",
            ),
        ] {
            let (settled, turn) = settle(family, text);
            assert_eq!(settled, Settled::None, "{text}");
            assert_eq!(turn.reasoning, "x", "{text}");
            assert_eq!(turn.text, "Done, to=5.", "{text}");
        }
    }

    #[test]
    fn a_json_reply_keeps_the_tags_in_its_values() {
        let json = r#"{"name":"read_file","arguments":{"path":"<think>keep me</think>"}}"#;
        assert_eq!(
            split_json_reply(&format!("<think>Maybe {{\"name\":1}}?</think>{json}")),
            ("Maybe {\"name\":1}?".into(), json.into())
        );
        assert_eq!(split_json_reply(json), (String::new(), json.into()));
        // The model can go on to its answer without closing the thinking.
        let reply = r#"{"reply":"Hello"}"#;
        assert_eq!(
            split_json_reply(&format!("<think>Answer now.\n{reply}")),
            ("Answer now.".into(), reply.into())
        );
        // Thinking that closed keeps what it only considered.
        for thought in [
            r#"Consider {"name":"read_file","arguments":{"path":"a.rs"}}"#,
            r#"Maybe {"reply":"Hello"}"#,
        ] {
            assert_eq!(
                split_json_reply(&format!("<think>{thought}</think>")),
                (thought.into(), String::new())
            );
            assert_eq!(
                split_json_reply(&format!("<think>{thought}</think>\n")),
                (thought.into(), String::new())
            );
        }
    }

    #[test]
    fn a_call_after_an_example_still_runs() {
        let call = |path: &str| {
            format!(r#"<|tool_call>call:read_file{{path:<|"|>{path}<|"|>}}<tool_call|>"#)
        };
        let text = format!(
            "Like this:\n```\n{}\n```\n{}",
            call("example.rs"),
            call("a.rs")
        );
        let (settled, turn) = settle(Family::Gemma4, &text);
        assert_eq!(settled, Settled::Recovered(1));
        assert_eq!(turn.calls[0].arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(
            turn.text,
            format!("Like this:\n```\n{}\n```", call("example.rs"))
        );
    }

    #[test]
    fn a_json_only_reply_that_is_cut_off_is_a_broken_call() {
        let reader = Reader {
            family: Some(Family::Gemma),
            json_only: true,
        };
        let mut turn = TurnOutput {
            text: "{ \"name\": \"read_file\", \"arguments\": {\"path\"".into(),
            ..TurnOutput::default()
        };
        assert_eq!(
            settle_turn(&mut turn, &tools(), reader),
            Settled::Malformed(
                "the call is not valid JSON (EOF while parsing an object at line 1 column 43)"
                    .into()
            )
        );
    }

    #[test]
    fn a_call_that_mixes_families_is_recovered() {
        let xml = "<function=read_file>\n<parameter=path>\na\n</parameter>\n</function>";
        let gemma = r#"call:read_file{path:<|"|>a<|"|>}"#;
        let atem = r#"<atem:function_calls><atem:invoke name="read_file"><atem:parameter name="path">a</atem:parameter></atem:invoke></atem:function_calls>"#;
        for (family, text) in [
            (Family::Qwen, format!("<tool_call>\n{gemma}\n</tool_call>")),
            (Family::Qwen, format!("<tool_call>{atem}</tool_call>")),
            (
                Family::Qwen,
                r#"<tool_call>[TOOL_CALLS]read_file[ARGS]{"path":"a"}</tool_call>"#.to_string(),
            ),
            (Family::Gemma4, format!("<|tool_call>{xml}<tool_call|>")),
            (Family::Gemma4, format!("{gemma}<tool_call|>")),
            (Family::Mistral, format!("[TOOL_CALLS]{xml}")),
            (Family::Llama, format!("<|python_tag|>{xml}<|eom_id|>")),
            (
                Family::Harmony,
                format!("<|channel|>final<|message|>{xml}<|return|>"),
            ),
            (
                Family::Harmony,
                format!("<|channel|>commentary to=functions.read_file<|message|>{xml}<|call|>"),
            ),
            (
                Family::Qwen,
                r#"{"name":"read_file","arguments":{"path":"a"}}"#.into(),
            ),
        ] {
            let (settled, turn) = settle(family, &text);
            assert_eq!(settled, Settled::Recovered(1), "{text}");
            assert_eq!(paths(&turn), ["a"], "{text}");
            assert_eq!(turn.text, "", "{text}");
        }
        // An answer that only shares a tool's name, or shows a call, stays.
        for text in [
            r#"{"name":"read_file","description":"reads","parameters":{}}"#,
            "Use recall:read_file{path:<|\"|>a<|\"|>} here.",
            "```\n[TOOL_CALLS]read_file[ARGS]{}\n```",
        ] {
            let (settled, turn) = settle(Family::Qwen, text);
            assert_eq!((settled, turn.text.as_str()), (Settled::None, text));
        }
    }

    #[test]
    fn xml_calls_keep_text_that_looks_like_json() {
        let (_, turn) = settle(
            Family::QwenXml,
            "<tool_call>\n<function=read_file>\n<parameter=path>\n[1,\n  2]\n</parameter>\n</function>\n</tool_call>\n<tool_call>\n<function=todo_write>\n</function>\n</tool_call>",
        );
        assert_eq!(turn.calls[0].arguments, r#"{"path":"[1,\n  2]"}"#);
        assert_eq!(turn.calls[1].arguments, "{}");
    }
}
