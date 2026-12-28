//! Generic tool-call parse-failure retry helpers and tolerant Harmony parser
//! for local `llama-server` responses.
//!
//! `gpt-oss` models speak OpenAI's Harmony channel syntax
//! (`<|channel|>commentary to=functions.<name> <|constrain|>json<|message|>{...}<|call|>`).
//! When a model emits a minor Harmony deviation (for example putting `to=functions.X`
//! on the `analysis` channel, omitting `<|constrain|>json`, ending with `<|end|>`
//! instead of `<|call|>`, or triggering llama.cpp's PEG parser error), this module
//! either recovers the structured [`FunctionCall`]s tolerantly or signals a
//! single clean retry.

use crate::client::{FunctionCall, TurnOutput};
use serde_json::{json, Value};

/// Retry instruction appended once when a local server fails to parse a tool call.
pub(crate) const PARSE_RETRY_PROMPT: &str = "Your previous tool call could not be parsed. Call one available tool with valid JSON arguments matching its schema, or reply in plain text without raw tool markup.";

/// The nudge when the request makes a tool call mandatory (`tool_choice:
/// "required"`): a plain-text reply would be refused, so it isn't offered.
pub(crate) const PARSE_RETRY_PROMPT_REQUIRED: &str = "Your previous tool call could not be parsed. Call one available tool with valid JSON arguments matching its schema, without raw tool markup.";

/// What the caller reports when the retry also came back as unreadable markup.
pub(crate) const UNREADABLE_TOOL_CALL: &str =
    "the on-device model produced an unreadable tool call";

const MAX_RETRY_TEMPERATURE: f64 = 0.2;

/// Outcome of inspecting a local reply for raw Harmony tool calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HarmonyOutcome {
    /// No Harmony tool-call markup was present (or the turn already had structured calls).
    None,
    /// Recovered `n` valid Harmony tool calls into `turn.calls`.
    Recovered(usize),
    /// Found Harmony tool-call markup, but could not parse any valid offered call.
    Malformed,
}

/// Extract offered tool names from a `ResponsesRequest`'s tool definitions
/// (supports both Responses API `{name}` and Chat Completions `{function: {name}}`).
pub(crate) fn offered_tool_names(tools: &[Value]) -> Vec<&str> {
    tools
        .iter()
        .filter_map(|t| {
            t.get("name")
                .and_then(Value::as_str)
                .or_else(|| t.pointer("/function/name").and_then(Value::as_str))
        })
        .filter(|name| !name.is_empty())
        .collect()
}

/// True when a local HTTP or SSE error message indicates a server-side tool-call
/// or Harmony chat-parser failure worth retrying once.
pub(crate) fn is_tool_parse_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("exceeds the available context size")
        || lower.contains("exceed_context_size")
        || lower.contains("context full")
        || lower.contains("out of memory")
        || lower.contains("connection refused")
    {
        return false;
    }
    if lower.contains("failed to parse input at pos")
        || lower.contains("failed to parse tool call")
        || lower.contains("failed to parse tool_call")
        || lower.contains("parse_tool_call")
        || lower.contains("invalid tool call")
        || lower.contains("malformed tool call")
        || lower.contains("could not parse tool")
        || lower.contains("unable to parse tool")
    {
        return true;
    }
    if lower.contains("failed to parse")
        && (lower.contains("harmony")
            || lower.contains("tool")
            || lower.contains("function")
            || lower.contains("arguments")
            || lower.contains("json")
            || lower.contains("grammar")
            || lower.contains("peg"))
    {
        return true;
    }
    lower.contains("harmony")
        && (lower.contains("parse")
            || lower.contains("channel")
            || lower.contains("invalid")
            || lower.contains("unexpected")
            || lower.contains("malformed"))
}

/// Build a single retry request body after a local tool-call parse failure.
///
/// If the last message is already a `user` string message, appends the nudge
/// inline to preserve strict alternating-role chat templates; otherwise pushes
/// a new `user` message. Also caps `temperature` to [`MAX_RETRY_TEMPERATURE`]
/// so the retry samples more deterministically.
pub(crate) fn retry_body_for_parse_failure(body: &Value) -> Value {
    let mut next = body.clone();
    let nudge = if body.get("tool_choice").and_then(Value::as_str) == Some("required") {
        PARSE_RETRY_PROMPT_REQUIRED
    } else {
        PARSE_RETRY_PROMPT
    };
    if let Some(messages) = next.get_mut("messages").and_then(Value::as_array_mut) {
        let merged = match messages.last_mut() {
            Some(last) if last.get("role").and_then(Value::as_str) == Some("user") => {
                if let Some(content) = last.get("content").and_then(Value::as_str) {
                    let updated = if content.trim().is_empty() {
                        nudge.to_string()
                    } else {
                        format!("{content}\n\n{nudge}")
                    };
                    last["content"] = json!(updated);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if !merged {
            messages.push(json!({
                "role": "user",
                "content": nudge,
            }));
        }
    }
    let temp = next
        .get("temperature")
        .and_then(Value::as_f64)
        .map_or(MAX_RETRY_TEMPERATURE, |t| t.min(MAX_RETRY_TEMPERATURE));
    next["temperature"] = json!(temp);
    next
}

/// Attempt to recover structured tool calls from raw Harmony channel markup in
/// `turn.text` (and, if none found there, `turn.reasoning`). Either way, a
/// reply in Harmony channels keeps only its final words: the analysis channel
/// becomes the turn's thinking.
pub(crate) fn recover_harmony_turn(
    turn: &mut TurnOutput,
    offered_tools: &[&str],
) -> HarmonyOutcome {
    if !turn.calls.is_empty() || offered_tools.is_empty() {
        split_channels(turn, parse_harmony_stream(&turn.text, &[]));
        return HarmonyOutcome::None;
    }

    let text_parsed = parse_harmony_stream(&turn.text, offered_tools);
    if !text_parsed.calls.is_empty() {
        let count = text_parsed.calls.len();
        turn.calls = text_parsed.calls;
        turn.text = text_parsed.final_text;
        if turn.reasoning.trim().is_empty() && !text_parsed.analysis_text.is_empty() {
            turn.reasoning = text_parsed.analysis_text;
        }
        return HarmonyOutcome::Recovered(count);
    }

    let reasoning_parsed = parse_harmony_stream(&turn.reasoning, offered_tools);
    if !reasoning_parsed.calls.is_empty() {
        let count = reasoning_parsed.calls.len();
        turn.calls = reasoning_parsed.calls;
        if !reasoning_parsed.analysis_text.is_empty() {
            turn.reasoning = reasoning_parsed.analysis_text;
        }
        return HarmonyOutcome::Recovered(count);
    }

    if text_parsed.saw_tool_attempt || reasoning_parsed.saw_tool_attempt {
        HarmonyOutcome::Malformed
    } else {
        split_channels(turn, text_parsed);
        HarmonyOutcome::None
    }
}

/// Put a reply written in Harmony channels where it belongs. Text with no
/// channel in it stays as it came; one cut off in its analysis has no words.
fn split_channels(turn: &mut TurnOutput, parsed: ParsedHarmony) {
    if !parsed.final_text.is_empty() {
        turn.text = parsed.final_text;
    } else if !parsed.analysis_text.is_empty() {
        turn.text.clear();
    }
    if turn.reasoning.trim().is_empty() {
        turn.reasoning = parsed.analysis_text;
    }
}

#[derive(Default)]
struct ParsedHarmony {
    calls: Vec<FunctionCall>,
    final_text: String,
    analysis_text: String,
    saw_tool_attempt: bool,
}

fn has_harmony_markers(text: &str) -> bool {
    text.contains("<|channel|>")
        || text.contains("<|message|>")
        || text.contains("<|call|>")
        || text.contains("<|constrain|>")
}

fn parse_harmony_stream(text: &str, offered_tools: &[&str]) -> ParsedHarmony {
    let mut out = ParsedHarmony::default();
    if !has_harmony_markers(text) {
        return out;
    }

    let mut pos = 0usize;
    let mut parsed_any_channel = false;

    while let Some(rel) = text[pos..].find("<|channel|>") {
        parsed_any_channel = true;
        let seg_start = pos + rel + "<|channel|>".len();
        let rest = &text[seg_start..];
        let next_channel = rest.find("<|channel|>").unwrap_or(rest.len());
        let segment = &rest[..next_channel];
        pos = seg_start + next_channel;
        parse_harmony_segment(segment, offered_tools, &mut out);
    }

    // Handle a partial Harmony leak where `<|channel|>` was stripped upstream
    // (e.g. `to=functions.read_file <|constrain|>json<|message|>{...}<|call|>`).
    if !parsed_any_channel && text.contains("<|message|>") {
        parse_harmony_segment(text, offered_tools, &mut out);
    }

    if out.calls.is_empty()
        && (text.contains("<|call|>")
            || text.contains("to=functions.")
            || text.contains("to=tools."))
    {
        out.saw_tool_attempt = true;
    }

    out
}

fn parse_harmony_segment(segment: &str, offered_tools: &[&str], out: &mut ParsedHarmony) {
    let Some(msg_at) = segment.find("<|message|>") else {
        if extract_recipient(segment).is_some() {
            out.saw_tool_attempt = true;
        }
        return;
    };
    let header = segment[..msg_at].trim();
    let after_msg = &segment[msg_at + "<|message|>".len()..];
    let body_end = earliest_harmony_stop(after_msg);
    let body = after_msg[..body_end].trim();

    let channel = header
        .split(|c: char| c.is_whitespace() || c == '<')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    if let Some(recipient) = extract_recipient(header) {
        out.saw_tool_attempt = true;
        if let Some(tool_name) = match_offered_tool(&recipient, offered_tools) {
            if let Some(arguments) = parse_harmony_arguments(body) {
                let id = crate::client::fresh_call_id("harmony_call_");
                out.calls.push(FunctionCall {
                    call_id: id,
                    name: tool_name.to_string(),
                    arguments,
                });
            }
        }
        return;
    }

    if body.is_empty() {
        return;
    }
    if channel == "analysis" {
        if !out.analysis_text.is_empty() {
            out.analysis_text.push('\n');
        }
        out.analysis_text.push_str(body);
    } else if channel == "final" {
        if !out.final_text.is_empty() {
            out.final_text.push('\n');
        }
        out.final_text.push_str(body);
    }
}

fn earliest_harmony_stop(s: &str) -> usize {
    const STOPS: [&str; 5] = [
        "<|call|>",
        "<|end|>",
        "<|return|>",
        "<|start|>",
        "<|channel|>",
    ];
    STOPS
        .iter()
        .filter_map(|tok| s.find(tok))
        .min()
        .unwrap_or(s.len())
}

fn extract_recipient(header: &str) -> Option<String> {
    let bytes = header.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = header[search_from..].find("to=") {
        let start = search_from + rel;
        let boundary_ok =
            start == 0 || bytes[start - 1].is_ascii_whitespace() || bytes[start - 1] == b'>';
        search_from = start + 3;
        if !boundary_ok {
            continue;
        }
        let after = &header[start + 3..];
        let end = after
            .find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == ',' || c == ';')
            .unwrap_or(after.len());
        let raw = after[..end].trim_end_matches(':').trim();
        if !raw.is_empty() {
            return Some(raw.to_string());
        }
    }
    None
}

fn match_offered_tool<'a>(recipient: &str, offered_tools: &[&'a str]) -> Option<&'a str> {
    let stripped = recipient
        .strip_prefix("functions.")
        .or_else(|| recipient.strip_prefix("tools."))
        .or_else(|| recipient.strip_prefix("recipient."))
        .unwrap_or(recipient);
    offered_tools
        .iter()
        .copied()
        .find(|&tool| tool == stripped || tool == recipient)
}

fn parse_harmony_arguments(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Some("{}".to_string());
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return serde_json::to_string(&v).ok();
        }
    }
    let slice = extract_balanced_json_object(trimmed)?;
    let v: Value = serde_json::from_str(slice).ok()?;
    if v.is_object() {
        serde_json::to_string(&v).ok()
    } else {
        None
    }
}

fn extract_balanced_json_object(s: &str) -> Option<&str> {
    let start = s.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;
    for (rel, ch) in s[start..].char_indices() {
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&s[start..start + rel + ch.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_tool_parse_error_matches_llama_server_harmony_and_tool_parse_failures() {
        assert!(is_tool_parse_error(
            r#"local model HTTP 500: {"error":{"code":500,"message":"Failed to parse input at pos 142: unexpected token"}}"#
        ));
        assert!(is_tool_parse_error(
            r#"local model error: {"message":"Failed to parse tool call in harmony format"}"#
        ));
        assert!(is_tool_parse_error(
            "local model HTTP 400: invalid tool call JSON"
        ));
        assert!(is_tool_parse_error(
            "local model error: Harmony channel unexpected token"
        ));

        // Non-parse errors must never trigger a tool-parse retry.
        assert!(!is_tool_parse_error(
            r#"local model HTTP 400: {"error":{"message":"the request exceeds the available context size"}}"#
        ));
        assert!(!is_tool_parse_error(
            "local model HTTP 500: internal server error"
        ));
        assert!(!is_tool_parse_error(
            "local model request failed: connection refused"
        ));
        assert!(!is_tool_parse_error("local model HTTP 500: out of memory"));
        assert!(!is_tool_parse_error("cancelled"));
    }

    #[test]
    fn recover_harmony_turn_parses_standard_and_variant_harmony_tool_calls() {
        let offered = ["read_file", "edit_file"];
        let mut turn = TurnOutput {
            text: concat!(
                "<|channel|>analysis<|message|>Need to inspect src/lib.rs first.<|end|>",
                "<|start|>assistant<|channel|>commentary to=functions.read_file ",
                "<|constrain|>json<|message|>{\"target_file\":\"src/lib.rs\"}<|call|>"
            )
            .into(),
            ..TurnOutput::default()
        };

        assert_eq!(
            recover_harmony_turn(&mut turn, &offered),
            HarmonyOutcome::Recovered(1)
        );
        assert_eq!(turn.calls.len(), 1);
        assert!(turn.calls[0].call_id.starts_with("harmony_call_"));
        assert_eq!(turn.calls[0].name, "read_file");
        assert_eq!(turn.calls[0].arguments, r#"{"target_file":"src/lib.rs"}"#);
        assert_eq!(turn.text, "");
        assert_eq!(turn.reasoning, "Need to inspect src/lib.rs first.");
    }

    #[test]
    fn recover_harmony_turn_handles_analysis_channel_recipient_and_missing_constrain() {
        let offered = ["read_file", "shell"];
        let mut turn = TurnOutput {
            text: concat!(
                "<|channel|>analysis to=functions.read_file<|message|>",
                "{\"target_file\":\"Cargo.toml\"} trailing noise<|end|>",
                "<|start|>assistant<|channel|>commentary to=shell <|message|>",
                "{\"cmd\":\"cargo test\"}"
            )
            .into(),
            ..TurnOutput::default()
        };

        assert_eq!(
            recover_harmony_turn(&mut turn, &offered),
            HarmonyOutcome::Recovered(2)
        );
        assert_eq!(turn.calls.len(), 2);
        assert_eq!(turn.calls[0].name, "read_file");
        assert_eq!(turn.calls[0].arguments, r#"{"target_file":"Cargo.toml"}"#);
        assert_eq!(turn.calls[1].name, "shell");
        assert_eq!(turn.calls[1].arguments, r#"{"cmd":"cargo test"}"#);
    }

    #[test]
    fn recover_harmony_turn_recovers_from_reasoning_channel_when_text_is_empty() {
        let offered = ["read_file"];
        let mut turn = TurnOutput {
            text: String::new(),
            reasoning: concat!(
                "<|channel|>analysis<|message|>Checking file.<|end|>",
                "<|start|>assistant<|channel|>commentary to=functions.read_file ",
                "<|constrain|>json<|message|>{\"target_file\":\"README.md\"}<|call|>"
            )
            .into(),
            ..TurnOutput::default()
        };

        assert_eq!(
            recover_harmony_turn(&mut turn, &offered),
            HarmonyOutcome::Recovered(1)
        );
        assert_eq!(turn.calls.len(), 1);
        assert_eq!(turn.calls[0].name, "read_file");
        assert_eq!(turn.calls[0].arguments, r#"{"target_file":"README.md"}"#);
        assert_eq!(turn.reasoning, "Checking file.");
    }

    #[test]
    fn recover_harmony_turn_flags_malformed_harmony_and_ignores_plain_text() {
        let offered = ["read_file"];
        let mut malformed = TurnOutput {
            text: "<|channel|>commentary to=functions.read_file <|constrain|>json<|message|>{\"target_file\":"
                .into(),
            ..TurnOutput::default()
        };
        assert_eq!(
            recover_harmony_turn(&mut malformed, &offered),
            HarmonyOutcome::Malformed
        );
        assert!(malformed.calls.is_empty());

        let mut plain = TurnOutput {
            text: "The tests pass.".into(),
            ..TurnOutput::default()
        };
        assert_eq!(
            recover_harmony_turn(&mut plain, &offered),
            HarmonyOutcome::None
        );
        assert_eq!(plain.text, "The tests pass.");
    }

    #[test]
    fn analysis_channels_become_the_thought_with_no_tools_and_beside_real_calls() {
        let raw = "<|channel|>analysis<|message|>Greet them.<|end|><|start|>assistant<|channel|>final<|message|>Hello.";
        let mut chat = TurnOutput {
            text: raw.into(),
            ..TurnOutput::default()
        };
        assert_eq!(recover_harmony_turn(&mut chat, &[]), HarmonyOutcome::None);
        assert_eq!(
            (chat.text.as_str(), chat.reasoning.as_str()),
            ("Hello.", "Greet them.")
        );

        let real = FunctionCall {
            call_id: "c1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
        };
        let mut with_call = TurnOutput {
            text: raw.into(),
            calls: vec![real.clone()],
            ..TurnOutput::default()
        };
        recover_harmony_turn(&mut with_call, &["read_file"]);
        assert_eq!(with_call.calls, [real]);
        assert_eq!(
            (with_call.text.as_str(), with_call.reasoning.as_str()),
            ("Hello.", "Greet them.")
        );
    }

    #[test]
    fn retry_body_appends_nudge_without_breaking_alternating_user_roles_and_caps_temp() {
        let user_last = json!({
            "model": "local",
            "temperature": 0.7,
            "messages": [
                {"role": "system", "content": "sys"},
                {"role": "user", "content": "fix the bug"}
            ]
        });
        let retried = retry_body_for_parse_failure(&user_last);
        let msgs = retried["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(
            msgs[1]["content"],
            format!("fix the bug\n\n{PARSE_RETRY_PROMPT}")
        );
        assert_eq!(retried["temperature"], json!(0.2));

        let required = json!({
            "model": "local",
            "tool_choice": "required",
            "messages": [{"role": "user", "content": "fix the bug"}]
        });
        let retried_required = retry_body_for_parse_failure(&required);
        assert_eq!(
            retried_required["messages"][0]["content"],
            format!("fix the bug\n\n{PARSE_RETRY_PROMPT_REQUIRED}")
        );
        assert!(!PARSE_RETRY_PROMPT_REQUIRED.contains("plain text"));

        let tool_last = json!({
            "model": "local",
            "messages": [
                {"role": "user", "content": "fix the bug"},
                {"role": "tool", "tool_call_id": "c1", "content": "ok"}
            ]
        });
        let retried_tool = retry_body_for_parse_failure(&tool_last);
        let msgs = retried_tool["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"], PARSE_RETRY_PROMPT);
        assert_eq!(retried_tool["temperature"], json!(0.2));
    }
}
