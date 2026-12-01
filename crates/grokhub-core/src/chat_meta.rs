//! Reply references and emoji reaction metadata shared between the agent store
//! and the desktop shell.

use serde::{Deserialize, Serialize};

/// Quick-picker emoji reactions shown on hover/long-press in chat and code views.
pub const QUICK_REACTIONS: &[&str] = &["🔥", "❤️", "👍", "😂", "🤔", "👎", "😡"];

const REPLY_PREFIX: &str = "<!--reply:";
const REPLY_SUFFIX: &str = "-->";

/// Reference to the message being replied to (quoted inline and passed to the agent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyRef {
    pub id: String,
    pub role: String,
    pub text: String,
}

/// Persisted emoji reaction on a chat or code message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionEntry {
    pub message_id: String,
    pub emoji: String,
    pub ts_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
}

/// Format a quoted reply context prefix so the agent prompt explicitly sees
/// the replied-to message id and text, while UI replay strips the prefix via
/// [`parse_reply_context`].
pub fn format_reply_context(reply: &ReplyRef) -> String {
    let meta = serde_json::to_string(reply).unwrap_or_else(|_| "{}".to_string());
    let safe_meta = meta.replace("-->", "--\\u003e");
    let snippet: String = reply
        .text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(280)
        .collect();
    format!(
        "{REPLY_PREFIX}{safe_meta}{REPLY_SUFFIX}\n[Replying to message {}: \"{snippet}\"]\n",
        reply.id
    )
}

/// Extract a leading reply context block created by [`format_reply_context`],
/// returning `(Some(ReplyRef), remaining_user_text)` or `(None, raw)`.
pub fn parse_reply_context(raw: &str) -> (Option<ReplyRef>, &str) {
    let Some(rest) = raw.strip_prefix(REPLY_PREFIX) else {
        return (None, raw);
    };
    let Some(end_meta) = rest.find(REPLY_SUFFIX) else {
        return (None, raw);
    };
    let meta_json = &rest[..end_meta];
    let Ok(reply) = serde_json::from_str::<ReplyRef>(meta_json) else {
        return (None, raw);
    };
    let after_meta = &rest[end_meta + REPLY_SUFFIX.len()..];
    let after_newline = after_meta
        .strip_prefix("\r\n")
        .or_else(|| after_meta.strip_prefix('\n'))
        .unwrap_or(after_meta);
    let expected_bracket = format!("[Replying to message {}:", reply.id);
    if let Some(after_line) = after_newline.strip_prefix(&expected_bracket) {
        if let Some((line_end, tail)) = after_line.split_once('\n') {
            if line_end.trim_end_matches('\r').ends_with(']') {
                return (Some(reply), tail);
            }
        }
    }
    (Some(reply), after_newline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_context_round_trips_with_id_and_text_for_agent() {
        let r = ReplyRef {
            id: "m-1".into(),
            role: "assistant".into(),
            text: "Use a worktree off beta".into(),
        };
        let prompt = format!("{}{}", format_reply_context(&r), "sounds good, do that");
        assert!(prompt.contains("m-1"), "{prompt}");
        assert!(prompt.contains("Use a worktree off beta"), "{prompt}");
        let (parsed, clean) = parse_reply_context(&prompt);
        assert_eq!(parsed, Some(r));
        assert_eq!(clean, "sounds good, do that");
    }

    #[test]
    fn parse_reply_context_strips_crlf_headers() {
        let raw = "<!--reply:{\"id\":\"m-2\",\"role\":\"assistant\",\"text\":\"hi\"}-->\r\n[Replying to message m-2: \"hi\"]\r\nfollow up";
        let (parsed, tail) = parse_reply_context(raw);
        assert_eq!(
            parsed,
            Some(ReplyRef {
                id: "m-2".into(),
                role: "assistant".into(),
                text: "hi".into(),
            })
        );
        assert_eq!(tail, "follow up");
    }

    #[test]
    fn quick_reactions_match_spec_order() {
        assert_eq!(QUICK_REACTIONS, ["🔥", "❤️", "👍", "😂", "🤔", "👎", "😡"]);
    }
}
