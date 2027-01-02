//! Generic tool-call parse-failure retry helpers and tolerant Harmony parser
//! for local `llama-server` responses.
//!
//! `gpt-oss` models speak OpenAI's Harmony channel syntax
//! (`<|channel|>commentary to=functions.<name> <|constrain|>json<|message|>{...}<|call|>`).
//! The model writes it with small deviations: the recipient before the channel or
//! on the `analysis` channel, no `<|constrain|>json`, `<|end|>` instead of
//! `<|call|>`. [`parse_harmony`] reads them all. The retry helpers here serve
//! every family.

use super::local_calls::{find_mark, push_line, Parsed, Written};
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
        || (lower.contains("invalid diff") && lower.contains("tool call"))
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
///
/// `why` says what was wrong with the call, so the model can fix that.
pub(crate) fn retry_body_for_parse_failure(body: &Value, why: Option<&str>) -> Value {
    let mut next = body.clone();
    let nudge = if body.get("tool_choice").and_then(Value::as_str) == Some("required") {
        PARSE_RETRY_PROMPT_REQUIRED
    } else {
        PARSE_RETRY_PROMPT
    };
    let nudge = match why {
        Some(why) => format!("{nudge} The problem: {why}."),
        None => nudge.to_string(),
    };
    if let Some(messages) = next.get_mut("messages").and_then(Value::as_array_mut) {
        let merged = match messages.last_mut() {
            Some(last) if last.get("role").and_then(Value::as_str) == Some("user") => {
                if let Some(content) = last.get("content").and_then(Value::as_str) {
                    let updated = if content.trim().is_empty() {
                        nudge.clone()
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

/// Takes a reply written in Harmony channels apart, or `None` when it has none.
/// `analysis` is thinking, `final` is the answer, and `commentary` is either a
/// call, when it names a recipient, or words for the person.
pub(super) fn parse_harmony(text: &str) -> Option<Parsed> {
    const MESSAGE: &str = "<|message|>";
    const ENDS: [&str; 3] = ["<|call|>", "<|end|>", "<|return|>"];
    let has = |mark| find_mark(text, mark).is_some();
    if !(has("<|channel|>") || has("<|constrain|>") || (has("to=functions.") && has(MESSAGE))) {
        return None;
    }
    let mut framed = false;
    let mut out = Parsed::default();
    let mut rest = text;
    while let Some(at) = rest.find(MESSAGE) {
        framed = true;
        let header = &rest[..at];
        let after = &rest[at + MESSAGE.len()..];
        let end = ENDS
            .iter()
            .chain(&["<|start|>", "<|channel|>"])
            .filter_map(|stop| after.find(stop))
            .min()
            .unwrap_or(after.len());
        let body = after[..end].trim();
        let (before, channel) = header.rsplit_once("<|channel|>").unwrap_or(("", header));
        // Words the model wrote before its first channel.
        let words = before.split("<|").next().unwrap_or("").trim();
        if !words.contains("to=") && words != "assistant" {
            push_line(&mut out.text, words);
        }
        if let Some(name) = recipient(header) {
            out.calls.push(Written::new(name, body));
        } else if channel.trim_start().starts_with("analysis") {
            push_line(&mut out.thought, body);
        } else {
            push_line(&mut out.text, body);
        }
        rest = &after[end..];
        for stop in ENDS {
            rest = rest.strip_prefix(stop).unwrap_or(rest);
        }
    }
    after_frames(rest, &mut out);
    // Words that only name a marker are no frame.
    (framed || !out.calls.is_empty()).then_some(out)
}

/// Reads what follows the last whole message: a header cut short, or words.
pub(super) fn after_frames(rest: &str, out: &mut Parsed) {
    let header = rest.contains("<|") || rest.contains("to=functions.");
    if let Some(name) = recipient(rest).filter(|_| header) {
        out.calls.push(Written {
            arguments: Err("missing: the call is cut off".into()),
            ..Written::new(name, "")
        });
        return;
    }
    let words = rest.split("<|").next().unwrap_or("").trim();
    if words != "assistant" {
        push_line(&mut out.text, words);
    }
}

/// Who a message header (`… to=NAME …`) sends the message to, when that is
/// not a person.
pub(super) fn recipient(header: &str) -> Option<&str> {
    header.match_indices("to=").find_map(|(at, _)| {
        if !(at == 0 || header[..at].ends_with(|c: char| c.is_whitespace() || c == '>')) {
            return None;
        }
        let name = &header[at + "to=".len()..];
        let end = name.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ',' | ';'));
        let name = name[..end.unwrap_or(name.len())].trim_end_matches(':');
        (!matches!(name, "" | "assistant" | "user" | "all")).then_some(name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{FunctionCall, TurnOutput};
    use crate::route::local_calls::{settle_turn, Reader, Settled};

    fn settle(turn: &mut TurnOutput, offered: &[&str]) -> Settled {
        let tools: Vec<Value> = offered.iter().map(|name| json!({"name": name})).collect();
        settle_turn(turn, &tools, Reader::default())
    }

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

        assert_eq!(settle(&mut turn, &offered), Settled::Recovered(1));
        assert_eq!(turn.calls.len(), 1);
        assert!(turn.calls[0].call_id.starts_with("local_call_"));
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

        assert_eq!(settle(&mut turn, &offered), Settled::Recovered(2));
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

        assert_eq!(settle(&mut turn, &offered), Settled::Recovered(1));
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
            settle(&mut malformed, &offered),
            Settled::Malformed(
                "the arguments of read_file are not valid JSON (EOF while parsing a value at line 1 column 15)".into()
            )
        );
        assert!(malformed.calls.is_empty());

        let mut plain = TurnOutput {
            text: "The tests pass.".into(),
            ..TurnOutput::default()
        };
        assert_eq!(settle(&mut plain, &offered), Settled::None);
        assert_eq!(plain.text, "The tests pass.");
    }

    #[test]
    fn analysis_channels_become_the_thought_with_no_tools_and_beside_real_calls() {
        let raw = "<|channel|>analysis<|message|>Greet them.<|end|><|start|>assistant<|channel|>final<|message|>Hello.";
        let mut chat = TurnOutput {
            text: raw.into(),
            ..TurnOutput::default()
        };
        assert_eq!(settle(&mut chat, &[]), Settled::None);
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
        settle(&mut with_call, &["read_file"]);
        assert_eq!(with_call.calls, [real]);
        assert_eq!(
            (with_call.text.as_str(), with_call.reasoning.as_str()),
            ("Hello.", "Greet them.")
        );
    }

    #[test]
    fn a_recipient_before_the_channel_and_a_preamble_are_both_read() {
        let mut turn = TurnOutput {
            text: concat!(
                "<|channel|>analysis<|message|>Two files.<|end|>",
                "<|start|>assistant<|channel|>commentary<|message|>Reading both.<|end|>",
                "<|start|>assistant to=functions.read_file<|channel|>commentary json<|message|>{\"path\":\"a\"}<|call|>",
                "<|start|>assistant to=functions.read_file<|channel|>commentary json<|message|>{\"path\":<|call|>",
            )
            .into(),
            ..TurnOutput::default()
        };
        assert_eq!(settle(&mut turn, &["read_file"]), Settled::Recovered(2));
        assert_eq!(turn.text, "Reading both.");
        assert_eq!(turn.reasoning, "Two files.");
        assert_eq!(turn.calls[0].arguments, r#"{"path":"a"}"#);
        // The one that can't be read still shows up, and fails as a step.
        assert_eq!(turn.calls[1].name, "read_file");
        assert_eq!(turn.calls[1].arguments, r#"{"path":"#);
    }

    #[test]
    fn prose_about_harmony_tokens_is_left_alone() {
        let text = "The <|call|> token ends a call, and `to=functions.x` names it.";
        let mut turn = TurnOutput {
            text: text.into(),
            ..TurnOutput::default()
        };
        assert_eq!(settle(&mut turn, &["read_file"]), Settled::None);
        assert_eq!(turn.text, text);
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
        let retried = retry_body_for_parse_failure(&user_last, None);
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
        let retried_required = retry_body_for_parse_failure(&required, None);
        assert_eq!(
            retried_required["messages"][0]["content"],
            format!("fix the bug\n\n{PARSE_RETRY_PROMPT_REQUIRED}")
        );
        assert!(!PARSE_RETRY_PROMPT_REQUIRED.contains("plain text"));
        let told = retry_body_for_parse_failure(&required, Some("the call is cut off"));
        assert_eq!(
            told["messages"][0]["content"],
            format!(
                "fix the bug\n\n{PARSE_RETRY_PROMPT_REQUIRED} The problem: the call is cut off."
            )
        );

        let tool_last = json!({
            "model": "local",
            "messages": [
                {"role": "user", "content": "fix the bug"},
                {"role": "tool", "tool_call_id": "c1", "content": "ok"}
            ]
        });
        let retried_tool = retry_body_for_parse_failure(&tool_last, None);
        let msgs = retried_tool["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"], PARSE_RETRY_PROMPT);
        assert_eq!(retried_tool["temperature"], json!(0.2));
    }
}
