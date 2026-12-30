//! What the person sees in chat vs what the model keeps in history.
//!
//! Harness steering (`<cabin-note>`, `<background-notice>`), compaction
//! artifacts (`<harness_ledger>`, `<standing_rules>`, conversation summary),
//! internal `<dangerous_actions>`, and discarded attempt stubs stay
//! model-only. Stall "Blocked after N… Tell the user…" instructions are
//! rewritten to a plain friendly line. Assistant prose never shows raw MCP
//! tool ids (`notion__notion-get-self`); those stay inside collapsed tool rows.

/// Stub left in the model's history when a failed draft is withdrawn.
pub const DISCARDED_ATTEMPT: &str = "(previous attempt discarded)";

/// Plain line shown when a stall ladder ends; never the raw harness instruction.
pub const FRIENDLY_BLOCKED: &str =
    "I hit a wall on that step and couldn't finish. Try a different approach, or ask again with more detail.";

/// Marker unique to the stall ladder's model-facing Blocked instruction.
const BLOCKED_TELL_USER: &str =
    "Tell the user exactly what is blocked and what is needed to continue";

const CABIN_NOTE_OPEN: &str = "<cabin-note>";
const NOTICE_OPEN: &str = "<background-notice>";
const LEDGER_OPEN: &str = "<harness_ledger>";
const STANDING_OPEN: &str = "<standing_rules>";
const DANGEROUS_OPEN: &str = "<dangerous_actions>";
const CONVERSATION_SUMMARY_OPEN: &str = "<conversation_summary>";
const PRIOR_SUMMARY_OPEN: &str = "<prior_conversation_summary>";
/// How a compaction summary (or the digest that stands in for one) opens.
/// Matched as a prefix so shorter saved digests still hide.
const SUMMARY_PREAMBLE: &str = "This session is being continued from a previous conversation";

/// True when `text` is an app note for the model, not something the person typed.
pub fn is_harness_steering_text(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with(CABIN_NOTE_OPEN) || t.starts_with(NOTICE_OPEN)
}

/// True when `text` is a compaction artifact for the model (summary, ledger,
/// standing rules), not something the person typed. Matches only when the
/// message opens with the artifact, so a normal ask that merely mentions a
/// tag name in prose still shows.
pub fn is_compaction_artifact_text(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with(SUMMARY_PREAMBLE)
        || t.starts_with(LEDGER_OPEN)
        || t.starts_with(STANDING_OPEN)
        || t.starts_with(DANGEROUS_OPEN)
        || t.starts_with(CONVERSATION_SUMMARY_OPEN)
        || t.starts_with(PRIOR_SUMMARY_OPEN)
}

/// True when `text` is (or contains) the stall ladder's model-only Blocked line.
pub fn is_blocked_harness_instruction(text: &str) -> bool {
    text.contains(BLOCKED_TELL_USER)
}

/// Replace a leaked Blocked harness instruction with [`FRIENDLY_BLOCKED`].
pub fn scrub_blocked_harness_instruction(text: &str) -> String {
    if !is_blocked_harness_instruction(text) {
        return text.to_string();
    }
    let trimmed = text.trim();
    if trimmed.starts_with("Blocked after") || trimmed.contains("Blocked after stall recovery") {
        return FRIENDLY_BLOCKED.to_string();
    }
    // Embedded in longer prose: drop the harness sentence, keep the rest.
    let mut out = String::new();
    for line in text.lines() {
        if line.contains(BLOCKED_TELL_USER) {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    let out = out.trim().to_string();
    if out.is_empty() {
        FRIENDLY_BLOCKED.to_string()
    } else {
        out
    }
}

/// True when `text` is only the discarded-attempt stub.
pub fn is_discarded_attempt_text(text: &str) -> bool {
    text.trim() == DISCARDED_ATTEMPT
}

/// Drop harness steering and compaction-artifact blocks that leaked into a
/// stored or streamed string. Unclosed internal blocks drop the rest so a
/// partial stream never shows them.
pub fn strip_harness_steering(text: &str) -> String {
    let tags: &[(&str, &str)] = &[
        (CABIN_NOTE_OPEN, "</cabin-note>"),
        (NOTICE_OPEN, "</background-notice>"),
        (LEDGER_OPEN, "</harness_ledger>"),
        (STANDING_OPEN, "</standing_rules>"),
        (DANGEROUS_OPEN, "</dangerous_actions>"),
        (CONVERSATION_SUMMARY_OPEN, "</conversation_summary>"),
        (PRIOR_SUMMARY_OPEN, "</prior_conversation_summary>"),
    ];
    if tags.iter().all(|(open, _)| !text.contains(open)) && !text.contains(SUMMARY_PREAMBLE) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let preamble_at = rest.find(SUMMARY_PREAMBLE);
        let next_tag = tags
            .iter()
            .filter_map(|(open, close)| rest.find(open).map(|at| (at, *close)))
            .min_by_key(|(at, _)| *at);
        enum Cut {
            Preamble(usize),
            Tag(usize, &'static str),
        }
        let cut = match (preamble_at, next_tag) {
            (Some(p), Some((t, _))) if p <= t => Cut::Preamble(p),
            (Some(p), None) => Cut::Preamble(p),
            (_, Some((t, close))) => Cut::Tag(t, close),
            (None, None) => {
                out.push_str(rest);
                break;
            }
        };
        match cut {
            Cut::Preamble(start) => {
                out.push_str(&rest[..start]);
                let after = &rest[start + SUMMARY_PREAMBLE.len()..];
                if let Some(sum_at) = after.find(CONVERSATION_SUMMARY_OPEN) {
                    let from_sum = &after[sum_at..];
                    match from_sum.find("</conversation_summary>") {
                        Some(end) => {
                            rest = from_sum[end + "</conversation_summary>".len()..]
                                .trim_start_matches(['\r', '\n']);
                        }
                        None => break,
                    }
                } else {
                    rest = after.trim_start_matches(['\r', '\n', ' ']);
                }
            }
            Cut::Tag(start, close) => {
                out.push_str(&rest[..start]);
                let after = &rest[start..];
                match after.find(close) {
                    Some(end) => {
                        rest = after[end + close.len()..].trim_start_matches(['\r', '\n']);
                    }
                    None => break,
                }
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
        rest.strip_prefix(&format!("{server}-"))
            .or_else(|| rest.strip_prefix(&format!("{server}_")))
            .unwrap_or(rest)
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
    scrub_visible_assistant_text_for(text, false)
}

/// Like [`scrub_visible_assistant_text`], carrying `requested_writing` so a
/// later pass cannot strip a user-asked draft the first pass kept.
pub fn scrub_visible_assistant_text_for(text: &str, requested_writing: bool) -> String {
    let stripped = strip_harness_steering(text);
    if is_discarded_attempt_text(&stripped) {
        return String::new();
    }
    let scrubbed = scrub_blocked_harness_instruction(&stripped);
    let scrubbed = scrub_assistant_tool_ids(&scrubbed);
    // Untagged reasoning leaks: keep only the clean answer (empty when the
    // whole block was self-talk). Does not rewrite saved session files.
    crate::visible_reply::visible_reply_text_for(&scrubbed, requested_writing)
}

/// True when a transcript line must not be shown, exported, or History-listed.
pub fn hide_from_transcript(role: &str, text: &str) -> bool {
    if text.trim().is_empty() {
        return true;
    }
    if role != "assistant"
        && (is_harness_steering_text(text) || is_compaction_artifact_text(text))
    {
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
        assert!(is_discarded_attempt_text(
            "  (previous attempt discarded)  "
        ));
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
        assert_eq!(plain_tool_words("notion__notion-get-self"), "Get self");
        assert_eq!(
            scrub_assistant_tool_ids(
                "switching to notion__notion-get-self then notion__notion-fetch"
            ),
            "switching to Get self then Fetch"
        );
        assert_eq!(scrub_visible_assistant_text(DISCARDED_ATTEMPT), "");
    }

    #[test]
    fn hide_steering_user_lines() {
        assert!(hide_from_transcript(
            "user",
            "<cabin-note>\nRedirect: the last several steps\n</cabin-note>"
        ));
        assert!(!hide_from_transcript("user", "please continue"));
    }

    #[test]
    fn hide_compaction_artifact_user_lines() {
        let summary = "This session is being continued from a previous conversation that ran out of context. \
             The summary below covers the earlier portion of the conversation.\n\n\
             <conversation_summary>\nFixed the dock.\n</conversation_summary>";
        assert!(is_compaction_artifact_text(summary));
        assert!(hide_from_transcript("user", summary));
        assert!(hide_from_transcript(
            "user",
            "<harness_ledger>\nKept by the app from the tool calls themselves.\nFiles written:\n- /home/user/SPEC.md\n</harness_ledger>"
        ));
        assert!(hide_from_transcript(
            "user",
            "<standing_rules>\nKeep it short.\n<dangerous_actions>\nnone\n</dangerous_actions>\n</standing_rules>"
        ));
        assert!(hide_from_transcript(
            "user",
            "<dangerous_actions>\nnone\n</dangerous_actions>"
        ));
        assert!(hide_from_transcript(
            "user",
            "<prior_conversation_summary>\nEarlier work.\n</prior_conversation_summary>"
        ));
        // A normal ask that only mentions a tag name still shows.
        assert!(!hide_from_transcript(
            "user",
            "what does a <harness_ledger> look like?"
        ));
        assert!(!hide_from_transcript(
            "user",
            "please continue from a previous conversation"
        ));
        assert!(!is_compaction_artifact_text(
            "please continue from a previous conversation"
        ));
    }

    #[test]
    fn strip_removes_leaked_compaction_blocks_from_assistant_text() {
        let raw = "Done.\n<harness_ledger>\nFiles written:\n- a.rs\n</harness_ledger>\n\
                   <standing_rules>\nKeep going.\n</standing_rules>";
        assert_eq!(scrub_visible_assistant_text(raw), "Done.");
        let with_summary = format!(
            "{SUMMARY_PREAMBLE}\n\n<conversation_summary>\nOld turns.\n</conversation_summary>\nOk."
        );
        assert_eq!(scrub_visible_assistant_text(&with_summary), "Ok.");
        assert_eq!(
            scrub_visible_assistant_text(&format!(
                "{SUMMARY_PREAMBLE}\n\n<conversation_summary>\nOld turns.\n</conversation_summary>"
            )),
            ""
        );
        assert_eq!(
            scrub_visible_assistant_text(
                "Ok.\n<dangerous_actions>\nnone\n</dangerous_actions>\nMore."
            ),
            "Ok.\nMore."
        );
        // Unterminated stream: drop from the open tag onward.
        assert_eq!(
            scrub_visible_assistant_text("Hello.\n<standing_rules>\nKeep"),
            "Hello."
        );
    }

    #[test]
    fn blocked_harness_instruction_becomes_friendly_line() {
        let raw = "Blocked after 5 recovery attempts: tool web_search failed twice with `Web search found no source`. Tell the user exactly what is blocked and what is needed to continue.";
        assert!(is_blocked_harness_instruction(raw));
        assert_eq!(scrub_blocked_harness_instruction(raw), FRIENDLY_BLOCKED);
        assert_eq!(scrub_visible_assistant_text(raw), FRIENDLY_BLOCKED);
        assert!(!scrub_visible_assistant_text(raw).contains("Tell the user exactly"));
        assert!(!scrub_visible_assistant_text(raw).contains("Blocked after 5"));
    }
}
