//! What the person sees in chat vs what the model keeps in history.
//!
//! Harness steering (`<cabin-note>`, `<background-notice>`) and discarded
//! attempt stubs stay model-only. Assistant prose never shows raw MCP tool
//! ids (`notion__notion-get-self`); those stay inside collapsed tool rows.

/// Stub left in the model's history when a failed draft is withdrawn.
pub const DISCARDED_ATTEMPT: &str = "(previous attempt discarded)";

const CABIN_NOTE_OPEN: &str = "<cabin-note>";
const NOTICE_OPEN: &str = "<background-notice>";

/// True when `text` is an app note for the model, not something the person typed.
pub fn is_harness_steering_text(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with(CABIN_NOTE_OPEN) || t.starts_with(NOTICE_OPEN)
}

/// True when `text` is only the discarded-attempt stub.
pub fn is_discarded_attempt_text(text: &str) -> bool {
    text.trim() == DISCARDED_ATTEMPT
}

/// Drop harness steering blocks that leaked into a stored or streamed string.
pub fn strip_harness_steering(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let cabin = rest.find(CABIN_NOTE_OPEN);
        let notice = rest.find(NOTICE_OPEN);
        let start = match (cabin, notice) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => {
                out.push_str(rest);
                break;
            }
        };
        out.push_str(&rest[..start]);
        let after_open = &rest[start..];
        let close = if after_open.starts_with(CABIN_NOTE_OPEN) {
            after_open.find("</cabin-note>")
        } else {
            after_open.find("</background-notice>")
        };
        match close {
            Some(end) => {
                let tag_end = if after_open.starts_with(CABIN_NOTE_OPEN) {
                    end + "</cabin-note>".len()
                } else {
                    end + "</background-notice>".len()
                };
                rest = after_open[tag_end..].trim_start_matches(['\r', '\n']);
            }
            None => {
                // Unclosed block: drop the rest so a partial leak never shows.
                break;
            }
        }
    }
    out.trim().to_string()
}

/// A registry / MCP tool id the person should never see in assistant prose.
fn looks_like_tool_id(token: &str) -> bool {
    if token.is_empty() || token.len() > 96 {
        return false;
    }
    if !token.contains('_') {
        return false;
    }
    token
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && token.starts_with(|c: char| c.is_ascii_lowercase())
        && !token.ends_with(['_', '-'])
}

/// `notion__notion-get-self` → `Notion get self` (server prefix dropped when repeated).
pub fn plain_tool_words(id: &str) -> String {
    let id = id.trim().trim_matches('`');
    let body = if let Some((server, rest)) = id.split_once("__") {
        let rest = rest
            .strip_prefix(&format!("{server}-"))
            .or_else(|| rest.strip_prefix(&format!("{server}_")))
            .unwrap_or(rest);
        rest
    } else {
        id
    };
    let words = body.replace(['_', '-'], " ");
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "tool".into(),
    }
}

/// Rewrite raw tool ids in assistant-visible prose to plain words.
pub fn scrub_assistant_tool_ids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_lowercase()) {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'))
            .unwrap_or(tail.len());
        let token = &tail[..end];
        if looks_like_tool_id(token) && token.contains("__") {
            out.push_str(&plain_tool_words(token));
        } else {
            out.push_str(token);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Defense in depth for anything about to show as assistant chat text.
pub fn scrub_visible_assistant_text(text: &str) -> String {
    let stripped = strip_harness_steering(text);
    if is_discarded_attempt_text(&stripped) {
        return String::new();
    }
    scrub_assistant_tool_ids(&stripped)
}

/// True when a transcript line must not be shown, exported, or History-listed.
pub fn hide_from_transcript(role: &str, text: &str) -> bool {
    if text.trim().is_empty() {
        return true;
    }
    if role != "assistant" && is_harness_steering_text(text) {
        return true;
    }
    if role == "assistant" && is_discarded_attempt_text(text) {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cabin_note_and_notice_are_steering() {
        assert!(is_harness_steering_text(
            "<cabin-note>\nRedirect: the last several steps\n</cabin-note>"
        ));
        assert!(is_harness_steering_text(
            "<cabin-note>\nYou refused this ask, but a tool or route for it was offered\nrun_terminal_command\n</cabin-note>"
        ));
        assert!(is_harness_steering_text(
            "<background-notice>\nhelper done\n</background-notice>"
        ));
        assert!(!is_harness_steering_text("hi there"));
        assert!(!is_harness_steering_text("what is a <cabin-note>?"));
    }

    #[test]
    fn discarded_stub_is_hidden() {
        assert!(is_discarded_attempt_text(DISCARDED_ATTEMPT));
        assert!(is_discarded_attempt_text("  (previous attempt discarded)  "));
        assert!(!is_discarded_attempt_text("previous attempt discarded"));
        assert!(hide_from_transcript("assistant", DISCARDED_ATTEMPT));
        assert!(!hide_from_transcript("assistant", "Final answer."));
    }

    #[test]
    fn strip_removes_leaked_cabin_blocks() {
        let raw = "hello\n<cabin-note>\nRedirect: stop\n</cabin-note>\nworld";
        assert_eq!(strip_harness_steering(raw), "hello\nworld");
        assert_eq!(
            strip_harness_steering("<cabin-note>\nonly note\n</cabin-note>"),
            ""
        );
    }

    #[test]
    fn raw_mcp_ids_become_plain_words() {
        assert_eq!(
            plain_tool_words("notion__notion-get-self"),
            "Get self"
        );
        assert_eq!(
            scrub_assistant_tool_ids(
                "switching to notion__notion-get-self then notion__notion-fetch"
            ),
            "switching to Get self then Fetch"
        );
        assert_eq!(
            scrub_visible_assistant_text(DISCARDED_ATTEMPT),
            ""
        );
    }

    #[test]
    fn hide_steering_user_lines() {
        assert!(hide_from_transcript(
            "user",
            "<cabin-note>\nRedirect: the last several steps\n</cabin-note>"
        ));
        assert!(!hide_from_transcript("user", "please continue"));
    }
}
