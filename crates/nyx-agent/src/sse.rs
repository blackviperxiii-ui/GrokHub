//! Incremental parser for the xAI `/v1/responses` server-sent event stream.

use std::collections::HashSet;

use nyx_core::wire::Thought;
use serde_json::Value;

use crate::client::HostedUsage;
use crate::{ClientError, FunctionCall, Usage};

/// Most bytes kept while waiting for the blank line that ends a frame.
const MAX_SSE_BUFFER_BYTES: usize = 16 * 1024 * 1024;

/// The [`SseEvent::Error`] text when a frame passes [`MAX_SSE_BUFFER_BYTES`].
pub(crate) const FRAME_TOO_LARGE: &str = "Stream frame exceeded maximum size";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseEvent {
    TextDelta(String),
    ReasoningDelta(Thought),
    FunctionCall(FunctionCall),
    /// An xAI `reasoning` output item with `encrypted_content`, or a hosted
    /// search call ([`crate::client::is_hosted_call`]), as JSON text.
    ReasoningItem(String),
    /// Pages a reply message cites (`url_citation` annotations), in order.
    Sources(Vec<String>),
    /// What hosted search ran, from the final usage. Sent only when it ran.
    Hosted(HostedUsage),
    /// Stream finished. `incomplete` is set for `response.incomplete` or a
    /// final response with `status: "incomplete"` (output-token cut-off).
    Completed {
        usage: Usage,
        incomplete: bool,
        incomplete_reason: Option<String>,
    },
    Error(String),
}

pub struct SseParser {
    buf: String,
    /// Bytes at the front of `buf` already searched for a frame end.
    scanned: usize,
    completed: bool,
    errored: bool,
    seen: HashSet<String>,
    /// Reasoning text so far, per stream kind. A provider that sends the same thought as
    /// both raw reasoning and a summary would otherwise show it twice, back to back.
    reasoning: Vec<(String, String)>,
}

impl SseParser {
    pub fn new() -> Self {
        Self {
            buf: String::new(),
            scanned: 0,
            completed: false,
            errored: false,
            seen: HashSet::new(),
            reasoning: Vec::new(),
        }
    }

    pub fn push(&mut self, chunk: &str) -> Vec<SseEvent> {
        let mut buf = std::mem::take(&mut self.buf);
        buf.push_str(chunk);
        let mut out = Vec::new();
        let mut consumed = 0;
        let mut from = self.scanned;
        let scanned = loop {
            match split_frame(&buf, from) {
                Ok((end, next)) => {
                    out.extend(self.parse_frame(&buf[consumed..end]));
                    consumed = next;
                    from = next;
                }
                Err(resume) => break resume,
            }
        };
        buf.drain(..consumed);
        self.scanned = scanned - consumed;
        self.buf = buf;
        if self.buf.len() > MAX_SSE_BUFFER_BYTES {
            self.buf = String::new();
            self.scanned = 0;
            // The turn is already decided: this is only socket noise.
            if !self.completed {
                self.errored = true;
                out.push(SseEvent::Error(FRAME_TOO_LARGE.into()));
            }
        }
        out
    }

    /// A terminal event (`response.completed` / `incomplete`) already decided
    /// the turn. Later socket noise must not fail it.
    pub fn is_complete(&self) -> bool {
        self.completed
    }

    /// Whether a reasoning delta is new, not a repeat of what another reasoning kind
    /// already sent.
    fn new_reasoning(&mut self, kind: &str, delta: &str) -> bool {
        let at = match self.reasoning.iter().position(|(k, _)| k == kind) {
            Some(at) => at,
            None => {
                self.reasoning.push((kind.to_string(), String::new()));
                self.reasoning.len() - 1
            }
        };
        // Without its spaces: a summary's parts get blank lines between them
        // that the raw reasoning doesn't have.
        let words = delta.chars().filter(|c| !c.is_whitespace());
        self.reasoning[at].1.extend(words);
        let mine = &self.reasoning[at].1;
        !self.reasoning.iter().enumerate().any(|(i, (_, text))| {
            // A space right where both kinds stand is part of the words.
            let ahead = !delta.trim().is_empty() || text.len() > mine.len();
            i != at && ahead && text.starts_with(mine.as_str())
        })
    }

    /// A stream that ends without `response.completed` or an error event is a disconnect.
    pub fn finish(&mut self) -> Result<Vec<SseEvent>, ClientError> {
        let mut out = Vec::new();
        if !self.buf.trim().is_empty() {
            let rest = std::mem::take(&mut self.buf);
            self.scanned = 0;
            out.extend(self.parse_frame(&rest));
        }
        if self.completed || self.errored {
            Ok(out)
        } else {
            Err(ClientError::Disconnect)
        }
    }

    fn parse_frame(&mut self, frame: &str) -> Vec<SseEvent> {
        if self.completed {
            return Vec::new();
        }
        let mut data = String::new();
        let mut rest = frame;
        while let Some((line, next)) = next_line(rest) {
            rest = next;
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(payload) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(payload.trim_start());
            }
        }
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return Vec::new();
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Vec::new();
        };
        self.value(&v)
    }

    /// One event's JSON, for a caller that split the frames itself.
    pub(crate) fn value(&mut self, v: &Value) -> Vec<SseEvent> {
        if self.completed {
            return Vec::new();
        }
        let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if kind == "response.output_text.delta" {
            return text_delta(v).into_iter().map(SseEvent::TextDelta).collect();
        }
        if is_reasoning_delta(kind) {
            return text_delta(v)
                .into_iter()
                .filter(|delta| self.new_reasoning(kind, delta))
                .map(|text| SseEvent::ReasoningDelta(reasoning_delta(kind, text)))
                .collect();
        }
        // The next part of a summary: its words must not run into the last part's.
        if kind == "response.reasoning_summary_part.added" {
            let kind = "response.reasoning_summary_text.delta";
            let begun = |(k, words): &(String, String)| k == kind && !words.is_empty();
            if !self.reasoning.iter().any(begun) {
                return Vec::new();
            }
            let fresh = self.new_reasoning(kind, "\n\n");
            return fresh
                .then(|| SseEvent::ReasoningDelta(Thought::summary("\n\n")))
                .into_iter()
                .collect();
        }
        if kind == "response.output_item.done" {
            return self.take_item(v.get("item").unwrap_or(v));
        }
        if kind == "response.completed" || kind == "response.incomplete" {
            self.completed = true;
            let mut out = Vec::new();
            if let Some(output) = v
                .get("response")
                .and_then(|r| r.get("output"))
                .or(v.get("output"))
            {
                if let Some(items) = output.as_array() {
                    for item in items {
                        out.extend(self.take_item(item));
                    }
                }
            }
            note_served_model(v);
            note_service_tier(v);
            let hosted = parse_hosted_usage(v);
            if !hosted.is_empty() {
                out.push(SseEvent::Hosted(hosted));
            }
            let (incomplete, incomplete_reason) = incomplete_of(kind, v);
            out.push(SseEvent::Completed {
                usage: parse_usage_value(v),
                incomplete,
                incomplete_reason,
            });
            return out;
        }
        if kind == "error" || kind == "response.failed" || kind == "response.error" {
            if self.completed {
                return Vec::new();
            }
            self.errored = true;
            return vec![SseEvent::Error(error_message(v))];
        }
        Vec::new()
    }

    /// What a finished output item adds. In a stream that sent no reasoning
    /// deltas, a reasoning item's words come here, ahead of the item itself.
    fn take_item(&mut self, item: &Value) -> Vec<SseEvent> {
        let mut out = Vec::new();
        if item.get("type").and_then(Value::as_str) == Some("reasoning") {
            let thought = reasoning_item_text(item);
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(&thought.text);
            let first = self.seen.insert(format!("reasoning_text:{id}"));
            if first && !thought.text.is_empty() && self.reasoning.is_empty() {
                out.push(SseEvent::ReasoningDelta(thought));
            }
        }
        out.extend(self.sealed_item(item));
        out
    }

    /// A function call, a sealed reasoning item or a hosted search call, each
    /// once: `response.completed` repeats what `response.output_item.done`
    /// already sent. A message gives the pages it cites.
    fn sealed_item(&mut self, item: &Value) -> Option<SseEvent> {
        if crate::client::is_server_tool_output(item) {
            let raw = serde_json::to_string(item).ok()?;
            let id = item
                .get("tool_call_id")
                .or(item.get("call_id"))
                .or(item.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            return self
                .seen
                .insert(format!("server_tool_output:{id}"))
                .then_some(SseEvent::ReasoningItem(raw));
        }
        let typ = item.get("type").and_then(Value::as_str);
        if typ == Some("message") {
            let urls = cited_urls(item);
            return (!urls.is_empty()).then_some(SseEvent::Sources(urls));
        }
        if crate::client::is_hosted_call(item) {
            let raw = serde_json::to_string(item).ok()?;
            let id = item
                .get("id")
                .or(item.get("call_id"))
                .or(item.get("tool_call_id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            return self
                .seen
                .insert(format!("hosted:{id}"))
                .then_some(SseEvent::ReasoningItem(raw));
        }
        if typ == Some("reasoning") {
            let raw = serde_json::to_string(item).ok()?;
            crate::client::InputItem::reasoning(&raw, "")?;
            let key = item
                .get("id")
                .and_then(Value::as_str)
                .map(|id| format!("reasoning:{id}"))
                .unwrap_or_else(|| raw.clone());
            return self
                .seen
                .insert(key)
                .then_some(SseEvent::ReasoningItem(raw));
        }
        self.take_call(item)
    }

    fn take_call(&mut self, item: &Value) -> Option<SseEvent> {
        let call = parse_call(item)?;
        if !call.call_id.is_empty() && !self.seen.insert(call.call_id.clone()) {
            return None;
        }
        Some(SseEvent::FunctionCall(call))
    }
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

/// Where the frame that starts at or before `from` ends: the end of its text and
/// the start of the next frame. Without one, `Err` is where to scan again once
/// more bytes arrive: the last line ending, which a later one can complete
/// (`\r` then `\n`), or the end of `buf`.
fn split_frame(buf: &str, from: usize) -> Result<(usize, usize), usize> {
    let bytes = buf.as_bytes();
    let mut i = from;
    // Start of the line ending that `i` stands right after.
    let mut prev_eol: Option<usize> = None;
    while i < bytes.len() {
        let n = match (bytes[i], bytes.get(i + 1).copied()) {
            (b'\r', Some(b'\n')) => 2,
            (b'\n', _) | (b'\r', _) => 1,
            _ => {
                prev_eol = None;
                i += 1;
                continue;
            }
        };
        if prev_eol.is_some() {
            return Ok((i, i + n));
        }
        prev_eol = Some(i);
        i += n;
    }
    Err(prev_eol.unwrap_or(i))
}

/// One SSE line, treating `\r\n`, `\n`, and `\r` as the same ending.
fn next_line(s: &str) -> Option<(&str, &str)> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let n = match (bytes[i], bytes.get(i + 1).copied()) {
            (b'\r', Some(b'\n')) => 2,
            (b'\n', _) | (b'\r', _) => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        return Some((&s[..i], &s[i + n..]));
    }
    Some((s, ""))
}

fn text_delta(v: &Value) -> Option<String> {
    v.get("delta")
        .and_then(|d| d.as_str())
        .or_else(|| v.get("text").and_then(|d| d.as_str()))
        .map(str::to_string)
}

/// The readable words of a Responses `reasoning` item: its summary parts, or
/// the reasoning itself when there is no summary.
pub(crate) fn reasoning_item_text(item: &Value) -> Thought {
    let words = |key: &str| {
        let parts = item.get(key).and_then(Value::as_array);
        let texts = parts
            .into_iter()
            .flatten()
            .filter_map(|p| p["text"].as_str());
        texts.collect::<Vec<_>>().join("\n\n")
    };
    let summary = words("summary");
    if summary.is_empty() {
        words("content").into()
    } else {
        Thought::summary(summary)
    }
}

/// A delta's words, marked when its event says they are a summary.
fn reasoning_delta(kind: &str, text: String) -> Thought {
    if kind.starts_with("response.reasoning_summary") {
        Thought::summary(text)
    } else {
        text.into()
    }
}

fn is_reasoning_delta(kind: &str) -> bool {
    matches!(
        kind,
        "response.reasoning_summary_text.delta"
            | "response.reasoning.delta"
            | "response.reasoning_text.delta"
            | "response.reasoning_summary.delta"
    )
}

fn parse_call(item: &Value) -> Option<FunctionCall> {
    let typ = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
    if typ != "function_call" {
        return None;
    }
    let name = item
        .get("name")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    if name.is_empty() {
        return None;
    }
    let call_id = item
        .get("call_id")
        .or(item.get("id"))
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    let arguments = match item.get("arguments") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => "{}".into(),
    };
    Some(FunctionCall {
        call_id,
        name,
        arguments,
    })
}

thread_local! {
    static SERVED_MODEL: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static SERVICE_TIER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Router R0 passive health: the `response.model` of the last completed stream
/// on this thread, so the shadow log can spot a redirect. Ids only.
fn note_served_model(v: &Value) {
    let model = v
        .get("response")
        .and_then(|r| r.get("model"))
        .and_then(|m| m.as_str())
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    SERVED_MODEL.with(|s| *s.borrow_mut() = model);
}

/// Take (and clear) the model the last completed stream on this thread said it was.
pub fn take_served_model() -> Option<String> {
    SERVED_MODEL.with(|s| s.borrow_mut().take())
}

fn note_service_tier(v: &Value) {
    let tier = v
        .get("response")
        .and_then(|r| r.get("service_tier"))
        .and_then(|t| t.as_str())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    SERVICE_TIER.with(|s| *s.borrow_mut() = tier);
}

/// Take (and clear) `response.service_tier` from the last completed stream.
pub fn take_service_tier() -> Option<String> {
    SERVICE_TIER.with(|s| s.borrow_mut().take())
}

/// The `url_citation` URLs on a message's `output_text` parts, once each.
fn cited_urls(item: &Value) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    let parts = item.get("content").and_then(Value::as_array);
    for part in parts.into_iter().flatten() {
        let notes = part.get("annotations").and_then(Value::as_array);
        for note in notes.into_iter().flatten() {
            if note.get("type").and_then(Value::as_str) != Some("url_citation") {
                continue;
            }
            let Some(url) = note.get("url").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if !url.is_empty() && !urls.iter().any(|u| u == url) {
                urls.push(url.to_string());
            }
        }
    }
    urls
}

/// `usage.server_side_tool_usage_details`: successful hosted search, as billed.
pub(crate) fn parse_hosted_usage(v: &Value) -> HostedUsage {
    let details = v
        .get("response")
        .and_then(|r| r.get("usage"))
        .or(v.get("usage"))
        .and_then(|u| u.get("server_side_tool_usage_details"));
    let n = |key: &str| {
        details
            .and_then(|d| d.get(key))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    HostedUsage {
        web_search_calls: n("web_search_calls"),
        x_posts_fetched: n("x_posts_fetched"),
        x_users_fetched: n("x_users_fetched"),
    }
}

pub(crate) fn parse_usage_value(v: &Value) -> Usage {
    let body = v
        .get("response")
        .and_then(|r| r.get("usage"))
        .or(v.get("usage"))
        .unwrap_or(v);
    let reasoning = body
        .get("output_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(|n| n.as_u64())
        .or_else(|| body.get("reasoning_tokens").and_then(|n| n.as_u64()))
        .unwrap_or(0);
    let cost = i64_field(body, "cost_in_usd_ticks")
        .or_else(|| {
            v.get("metadata")
                .and_then(|m| i64_field(m, "cost_in_usd_ticks"))
        })
        .or_else(|| i64_field(v, "cost_in_usd_ticks"))
        .unwrap_or(0);
    Usage {
        input_tokens: body
            .get("input_tokens")
            .and_then(|n| n.as_u64())
            .unwrap_or(0),
        output_tokens: body
            .get("output_tokens")
            .and_then(|n| n.as_u64())
            .unwrap_or(0),
        reasoning_tokens: reasoning,
        cost_in_usd_ticks: cost,
        cached_tokens: body
            .get("input_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(|n| n.as_u64())
            .unwrap_or(0),
    }
}

fn i64_field(v: &Value, key: &str) -> Option<i64> {
    let n = v.get(key)?;
    n.as_i64()
        .or_else(|| n.as_u64().map(|u| u as i64))
        .or_else(|| n.as_f64().map(|f| f as i64))
}

fn error_message(v: &Value) -> String {
    let nested = v
        .get("error")
        .or_else(|| v.get("response").and_then(|r| r.get("error")));
    nested
        .and_then(|e| e.get("message").and_then(|m| m.as_str()))
        .or_else(|| v.get("message").and_then(|m| m.as_str()))
        .unwrap_or("model stream error")
        .to_string()
}

/// `response.incomplete` always counts; `response.completed` only when the
/// body says `status: "incomplete"`. Reason comes from `incomplete_details`.
fn incomplete_of(kind: &str, v: &Value) -> (bool, Option<String>) {
    let response = v.get("response").unwrap_or(v);
    let status_incomplete = response
        .get("status")
        .and_then(|s| s.as_str())
        .is_some_and(|s| s == "incomplete");
    let incomplete = kind == "response.incomplete" || status_incomplete;
    if !incomplete {
        return (false, None);
    }
    let reason = response
        .get("incomplete_details")
        .and_then(|d| d.get("reason"))
        .and_then(|r| r.as_str())
        .map(str::to_string)
        .filter(|r| !r.is_empty());
    (true, reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::wire::ThoughtSource;

    fn frame(json: &str) -> String {
        format!("data: {json}\n\n")
    }

    /// OpenAI and llama.cpp both speak this API: summary parts keep a gap
    /// between them, raw reasoning streams the same way, and an item whose
    /// words never streamed still shows them, once.
    #[test]
    fn reasoning_reaches_the_chat_from_deltas_or_else_from_the_finished_item() {
        let deltas = |sse: &str| {
            let mut p = SseParser::new();
            let evs = p.push(sse);
            evs.into_iter()
                .filter_map(|e| match e {
                    SseEvent::ReasoningDelta(t) => Some((t.text, t.source)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let summary = |text: &str| (text.to_string(), Some(ThoughtSource::Summary));
        assert_eq!(
            deltas(concat!(
                "data: {\"type\":\"response.reasoning_summary_part.added\",\"summary_index\":0}\n\n",
                "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"Plan\"}\n\n",
                "data: {\"type\":\"response.reasoning_summary_part.added\",\"summary_index\":1}\n\n",
                "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"Act\"}\n\n",
                "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Plan\"},{\"type\":\"summary_text\",\"text\":\"Act\"}]}}\n\n",
            )),
            [summary("Plan"), summary("\n\n"), summary("Act")]
        );
        // llama.cpp's Responses endpoint sends the raw reasoning and no summary.
        assert_eq!(
            deltas(concat!(
                "data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"Look \"}\n\n",
                "data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"first\"}\n\n",
            )),
            [("Look ".to_string(), None), ("first".to_string(), None)]
        );
        let item = r#"{"type":"reasoning","id":"rs_1","encrypted_content":"abc","summary":[{"type":"summary_text","text":"Plan"},{"type":"summary_text","text":"Act"}]}"#;
        let whole = format!(
            "data: {{\"type\":\"response.output_item.done\",\"item\":{item}}}\n\ndata: {{\"type\":\"response.completed\",\"response\":{{\"output\":[{item}]}}}}\n\n"
        );
        assert_eq!(deltas(&whole), [summary("Plan\n\nAct")]);
    }

    #[test]
    fn a_thought_sent_as_both_reasoning_and_summary_shows_once() {
        let mut p = SseParser::new();
        let line = "The findings card is posted.";
        let mut got = p.push(&frame(&format!(
            r#"{{"type":"response.reasoning_text.delta","delta":"{line}"}}"#
        )));
        got.extend(p.push(&frame(&format!(
            r#"{{"type":"response.reasoning_summary_text.delta","delta":"{line}"}}"#
        ))));
        got.extend(p.push(&frame(
            r#"{"type":"response.reasoning_text.delta","delta":" Next."}"#,
        )));
        assert_eq!(
            got,
            vec![
                SseEvent::ReasoningDelta(line.into()),
                SseEvent::ReasoningDelta(" Next.".into()),
            ]
        );
        // A summary in parts has blank lines the raw reasoning doesn't.
        let mut p = SseParser::new();
        let mut shown = String::new();
        for event in [
            r#"{"type":"response.reasoning_text.delta","delta":"Plan. Act."}"#,
            r#"{"type":"response.reasoning_summary_part.added","summary_index":0}"#,
            r#"{"type":"response.reasoning_summary_text.delta","delta":"Plan."}"#,
            r#"{"type":"response.reasoning_summary_part.added","summary_index":1}"#,
            r#"{"type":"response.reasoning_summary_text.delta","delta":"Act."}"#,
        ] {
            for ev in p.push(&frame(event)) {
                if let SseEvent::ReasoningDelta(Thought { text: t, .. }) = ev {
                    shown.push_str(&t);
                }
            }
        }
        assert_eq!(shown, "Plan. Act.");
    }

    #[test]
    fn sse_text_reasoning_tool_usage_error_and_disconnect() {
        let mut p = SseParser::new();
        let text = p.push(&frame(
            r#"{"type":"response.output_text.delta","delta":"Hello"}"#,
        ));
        assert_eq!(text, vec![SseEvent::TextDelta("Hello".into())]);

        let thought = p.push(&frame(
            r#"{"type":"response.reasoning_summary_text.delta","delta":"hmm"}"#,
        ));
        assert_eq!(
            thought,
            vec![SseEvent::ReasoningDelta(Thought::summary("hmm"))]
        );
        let thought2 = p.push(&frame(
            r#"{"type":"response.reasoning.delta","delta":" more"}"#,
        ));
        assert_eq!(thought2, vec![SseEvent::ReasoningDelta(" more".into())]);

        let call = p.push(&frame(
            r#"{"type":"response.output_item.done","item":{"type":"function_call","call_id":"c1","name":"read_file","arguments":"{\"target_file\":\"a.rs\"}"}}"#,
        ));
        assert_eq!(
            call,
            vec![SseEvent::FunctionCall(FunctionCall {
                call_id: "c1".into(),
                name: "read_file".into(),
                arguments: "{\"target_file\":\"a.rs\"}".into(),
            })]
        );

        let done = p.push(&frame(
            r#"{"type":"response.completed","response":{"usage":{"input_tokens":10,"output_tokens":4,"output_tokens_details":{"reasoning_tokens":2},"cost_in_usd_ticks":100},"output":[{"type":"function_call","call_id":"c1","name":"read_file","arguments":"{}"}]}}"#,
        ));
        assert!(matches!(
            &done[0],
            SseEvent::Completed { usage: u, incomplete: false, incomplete_reason: None }
                if u.input_tokens == 10 && u.output_tokens == 4 && u.reasoning_tokens == 2 && u.cost_in_usd_ticks == 100
        ));
        p.finish().unwrap();

        let mut err_p = SseParser::new();
        let err = err_p.push(&frame(r#"{"type":"error","error":{"message":"boom"}}"#));
        assert_eq!(err, vec![SseEvent::Error("boom".into())]);
        err_p.finish().unwrap();

        let mut drop_p = SseParser::new();
        let _ = drop_p.push("data: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}\n\n");
        assert!(matches!(drop_p.finish(), Err(ClientError::Disconnect)));
    }

    #[test]
    fn sse_incomplete_marks_truncated_and_keeps_calls() {
        let mut p = SseParser::new();
        let ev = p.push(&frame(
            r#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":3,"output_tokens":9},"output":[{"type":"function_call","call_id":"w1","name":"write","arguments":"{\"path\":\"a.rs\",\"contents\":\"partial\"}"}]}}"#,
        ));
        assert_eq!(
            ev[0],
            SseEvent::FunctionCall(FunctionCall {
                call_id: "w1".into(),
                name: "write".into(),
                arguments: "{\"path\":\"a.rs\",\"contents\":\"partial\"}".into(),
            })
        );
        assert_eq!(
            ev[1],
            SseEvent::Completed {
                usage: Usage {
                    input_tokens: 3,
                    output_tokens: 9,
                    ..Usage::default()
                },
                incomplete: true,
                incomplete_reason: Some("max_output_tokens".into()),
            }
        );
        p.finish().unwrap();
    }

    #[test]
    fn sse_completed_with_incomplete_status_is_truncated() {
        let mut p = SseParser::new();
        let ev = p.push(&frame(
            r#"{"type":"response.completed","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":1,"output_tokens":2},"output":[]}}"#,
        ));
        assert_eq!(
            ev,
            vec![SseEvent::Completed {
                usage: Usage {
                    input_tokens: 1,
                    output_tokens: 2,
                    ..Usage::default()
                },
                incomplete: true,
                incomplete_reason: Some("max_output_tokens".into()),
            }]
        );
        p.finish().unwrap();
    }

    #[test]
    fn sse_frames_split_across_chunks() {
        let mut p = SseParser::new();
        assert!(p
            .push("data: {\"type\":\"response.output_text.delta\",\"del")
            .is_empty());
        let ev = p.push("ta\":\"ab\"}\n\n");
        assert_eq!(ev, vec![SseEvent::TextDelta("ab".into())]);
    }

    /// grok-4.x sends its sealed reasoning as an output item; it comes back once,
    /// whole, even when `response.completed` repeats it.
    #[test]
    fn a_sealed_reasoning_item_is_kept_once() {
        let mut p = SseParser::new();
        let item = r#"{"id":"rs_1","summary":[],"type":"reasoning","status":"completed","encrypted_content":"gAAAA=="}"#;
        let ev = p.push(&frame(&format!(
            r#"{{"type":"response.output_item.done","item":{item}}}"#
        )));
        assert_eq!(
            ev,
            vec![SseEvent::ReasoningItem(
                r#"{"encrypted_content":"gAAAA==","id":"rs_1","status":"completed","summary":[],"type":"reasoning"}"#
                    .into()
            )]
        );
        let done = p.push(&frame(&format!(
            r#"{{"type":"response.completed","response":{{"usage":{{"input_tokens":1,"output_tokens":1}},"output":[{item}]}}}}"#
        )));
        assert_eq!(done.len(), 1, "{done:?}");
        assert!(matches!(done[0], SseEvent::Completed { .. }));
        p.finish().unwrap();
    }

    #[test]
    fn hosted_search_calls_sources_and_billed_counts_come_through_once() {
        let mut p = SseParser::new();
        let web = r#"{"id":"ws_1","type":"web_search_call","status":"completed","action":{"type":"search","query":"grok"}}"#;
        let x = r#"{"call_id":"xs_9","type":"custom_tool_call","name":"x_keyword_search","input":"{}","status":"completed"}"#;
        let msg = r#"{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"output_text","text":"See [[1]](https://x.ai/a) and [[2]](https://x.ai/b) [[1]](https://x.ai/a)","annotations":[{"type":"url_citation","url":"https://x.ai/a","start_index":4,"end_index":24,"title":"1"},{"type":"url_citation","url":"https://x.ai/b","start_index":29,"end_index":49,"title":"2"},{"type":"url_citation","url":"https://x.ai/a","start_index":50,"end_index":70,"title":"1"},{"type":"file_citation","file_id":"f"}]}]}"#;
        let mut events = Vec::new();
        for item in [web, x, msg] {
            events.extend(p.push(&frame(&format!(
                r#"{{"type":"response.output_item.done","item":{item}}}"#
            ))));
        }
        let raw =
            |s: &str| serde_json::to_string(&serde_json::from_str::<Value>(s).unwrap()).unwrap();
        assert_eq!(
            events,
            vec![
                SseEvent::ReasoningItem(raw(web)),
                SseEvent::ReasoningItem(raw(x)),
                SseEvent::Sources(vec!["https://x.ai/a".into(), "https://x.ai/b".into()]),
            ]
        );
        // The final reply repeats the items: the calls aren't sent twice.
        let done = p.push(&frame(&format!(
            r#"{{"type":"response.completed","response":{{"usage":{{"input_tokens":1,"output_tokens":1,"server_side_tool_usage_details":{{"web_search_calls":2,"x_posts_fetched":7,"x_users_fetched":1}}}},"output":[{web},{x}]}}}}"#
        )));
        assert_eq!(
            done[0],
            SseEvent::Hosted(HostedUsage {
                web_search_calls: 2,
                x_posts_fetched: 7,
                x_users_fetched: 1,
            })
        );
        assert!(matches!(done[1], SseEvent::Completed { .. }));
        assert_eq!(done.len(), 2, "{done:?}");
        p.finish().unwrap();
    }

    #[test]
    fn a_reply_with_no_hosted_search_sends_no_hosted_event() {
        let mut p = SseParser::new();
        let done = p.push(&frame(
            r#"{"type":"response.completed","response":{"usage":{"input_tokens":1,"server_side_tool_usage_details":{"web_search_calls":0}},"output":[]}}"#,
        ));
        assert_eq!(done.len(), 1, "{done:?}");
        assert!(matches!(done[0], SseEvent::Completed { .. }));
    }

    #[test]
    fn completed_response_records_service_tier() {
        let _ = take_service_tier();
        let mut p = SseParser::new();
        let _ = p.push(&frame(
            r#"{"type":"response.completed","response":{"service_tier":"priority","usage":{"input_tokens":1},"output":[]}}"#,
        ));
        assert_eq!(take_service_tier().as_deref(), Some("priority"));
        assert!(take_service_tier().is_none());
        let mut p = SseParser::new();
        let _ = p.push(&frame(
            r#"{"type":"response.completed","response":{"usage":{"input_tokens":1},"output":[]}}"#,
        ));
        assert!(take_service_tier().is_none());
    }

    #[test]
    fn server_image_generation_call_and_tool_output_keep_tool_call_id_once() {
        let mut p = SseParser::new();
        let img_call = r#"{"id":"ig_1","type":"image_generation_call","status":"completed","result":"https://cdn.example/gen.png"}"#;
        let tool_out = r#"{"type":"message","role":"tool","tool_call_id":"ig_1","content":[{"type":"output_text","text":"image ready"}]}"#;
        let mut events = Vec::new();
        for item in [img_call, tool_out] {
            events.extend(p.push(&frame(&format!(
                r#"{{"type":"response.output_item.done","item":{item}}}"#
            ))));
        }
        let raw =
            |s: &str| serde_json::to_string(&serde_json::from_str::<Value>(s).unwrap()).unwrap();
        assert_eq!(
            events,
            vec![
                SseEvent::ReasoningItem(raw(img_call)),
                SseEvent::ReasoningItem(raw(tool_out)),
            ]
        );
        // Repeated items inside response.completed are deduplicated.
        let done = p.push(&frame(&format!(
            r#"{{"type":"response.completed","response":{{"usage":{{"input_tokens":1,"output_tokens":1}},"output":[{img_call},{tool_out}]}}}}"#
        )));
        assert_eq!(done.len(), 1);
        assert!(matches!(done[0], SseEvent::Completed { .. }));
        p.finish().unwrap();
    }

    fn delta(text: &str) -> String {
        format!(r#"{{"type":"response.output_text.delta","delta":"{text}"}}"#)
    }

    #[test]
    fn a_thousand_frames_in_one_chunk_all_come_out_in_order() {
        let chunk: String = (0..1000).map(|n| frame(&delta(&format!("w{n}")))).collect();
        let mut p = SseParser::new();
        let mut ev = p.push(&(chunk + "data: {\"type\":\"response.output_text.delta\","));
        assert_eq!(ev.len(), 1000);
        assert_eq!(ev[0], SseEvent::TextDelta("w0".into()));
        assert_eq!(ev[999], SseEvent::TextDelta("w999".into()));
        // The unfinished frame at the end waits for its rest.
        ev = p.push("\"delta\":\"tail\"}\n\n");
        assert_eq!(ev, vec![SseEvent::TextDelta("tail".into())]);
        assert!(p.buf.is_empty());
    }

    /// Every line ending frames the same way wherever the reads fall, also
    /// between the `\r` and the `\n` of one ending.
    #[test]
    fn line_endings_frame_the_same_at_every_split() {
        let want = vec![
            SseEvent::TextDelta("é1".into()),
            SseEvent::TextDelta("2".into()),
        ];
        for eol in ["\n", "\r\n", "\r"] {
            let (a, b) = (delta("é1"), delta("2"));
            let sse = format!("event: x{eol}data: {a}{eol}{eol}data: {b}{eol}{eol}");
            for at in (0..=sse.len()).filter(|at| sse.is_char_boundary(*at)) {
                let mut p = SseParser::new();
                let mut ev = p.push(&sse[..at]);
                ev.extend(p.push(&sse[at..]));
                assert_eq!(ev, want, "{eol:?} split at {at}");
            }
            let mut p = SseParser::new();
            let ev: Vec<_> = sse
                .chars()
                .flat_map(|c| p.push(c.encode_utf8(&mut [0; 4])))
                .collect();
            assert_eq!(ev, want, "{eol:?} one character at a time");
        }
    }

    /// Fed in socket-sized reads, so searching the whole buffer again on each
    /// read would show as a very slow test.
    #[test]
    fn a_frame_that_never_ends_fails_the_stream_and_frees_the_buffer() {
        let read = "a".repeat(4096);
        let mut p = SseParser::new();
        for _ in 0..4096 {
            assert!(p.push(&read).is_empty());
        }
        assert_eq!(p.buf.len(), 16 * 1024 * 1024, "the cap itself is allowed");
        assert_eq!(
            p.push("a"),
            vec![SseEvent::Error("Stream frame exceeded maximum size".into())]
        );
        assert_eq!(p.buf.capacity(), 0);
        assert_eq!(p.finish().unwrap(), Vec::new());
    }

    #[test]
    fn endless_bytes_after_the_final_event_do_not_fail_the_turn() {
        let mut p = SseParser::new();
        let done = p.push(&frame(
            r#"{"type":"response.completed","response":{"usage":{"input_tokens":1,"output_tokens":1},"output":[]}}"#,
        ));
        assert!(matches!(done[..], [SseEvent::Completed { .. }]));
        assert!(p.push(&"a".repeat(16 * 1024 * 1024 + 1)).is_empty());
        assert_eq!(p.buf.capacity(), 0);
        p.finish().unwrap();
    }
}
