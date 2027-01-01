//! Concise local-first chat titles and optional single idle local upgrade pass.
//!
//! - [`deterministic_title`] produces an instant, zero-model, privacy-safe title
//!   capped at 52 chars on a clean word boundary (`TitleProvenance::Derived`).
//! - [`sanitize_user_rename`] preserves user-chosen titles verbatim without
//!   filler stripping or Tier B neutering (`TitleProvenance::User`).
//! - [`maybe_spawn_local_upgrade`] runs at most one background JSON call after
//!   turn 1 settles, ONLY when a local model is already loaded and idle. It
//!   never calls a cloud model, never loads a model, disables thinking when
//!   possible, rejects reasoning blocks / preamble / answers / echoes / Tier A
//!   or Tier B text, and rechecks provenance atomically before writing.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use nyx_core::text_quality::{self, Sensitivity};
use serde_json::{json, Value};

use crate::route::local::{self, LocalRuntime};
use crate::session;
use crate::CancelToken;

pub const TITLE_MAX_CHARS: usize = 52;
const TITLE_MIN_WORDS: usize = 2;
const TITLE_MAX_WORDS: usize = 7;

const TITLE_SYSTEM: &str =
    "Write a concise chat title (3-6 words) naming the topic of the user's message. \
Do not answer the message, do not include filler or quotes, and do not explain. \
Reply with only JSON: {\"title\": \"...\"}.";

static TITLE_PASSES: OnceLock<Mutex<HashMap<String, CancelToken>>> = OnceLock::new();
static TITLE_ATTEMPTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn passes() -> &'static Mutex<HashMap<String, CancelToken>> {
    TITLE_PASSES.get_or_init(Default::default)
}

fn attempted() -> &'static Mutex<HashSet<String>> {
    TITLE_ATTEMPTED.get_or_init(Default::default)
}

/// Strip reply context, `<user_query>`, and `<turn-context>` wrappers.
fn strip_wrappers(text: &str) -> String {
    let mut raw = nyx_core::chat_meta::parse_reply_context(text.trim())
        .1
        .trim()
        .to_string();
    loop {
        if let Some(rest) = raw.strip_prefix("<user_query>") {
            if let Some((body, _)) = rest.split_once("</user_query>") {
                raw = nyx_core::chat_meta::parse_reply_context(body.trim())
                    .1
                    .trim()
                    .to_string();
                continue;
            }
        }
        if let Some(start) = raw.find("<turn-context>") {
            if let Some(end_rel) = raw[start..].find("</turn-context>") {
                let end = start + end_rel + "</turn-context>".len();
                let mut next = String::with_capacity(raw.len());
                next.push_str(&raw[..start]);
                next.push(' ');
                next.push_str(&raw[end..]);
                raw = next.trim().to_string();
                continue;
            }
        }
        break;
    }
    raw
}

fn first_non_empty_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
}

fn is_sensitive_or_tier_a(text: &str) -> bool {
    text_quality::contains_tier_a(text)
        || text_quality::classify_sensitivity(text) == Sensitivity::PersonalSensitive
}

/// Instant, deterministic, zero-model title capped at 52 chars.
/// Returns `"Chat"` for empty, greeting-only, Tier A, Tier B, or third-person text.
pub fn deterministic_title(text: &str) -> String {
    let stripped = strip_wrappers(text);
    let line = first_non_empty_line(&stripped);
    if line.is_empty() {
        return "Chat".to_string();
    }
    if is_sensitive_or_tier_a(&stripped)
        || is_sensitive_or_tier_a(line)
        || text_quality::is_third_person_user_narration(line)
    {
        return "Chat".to_string();
    }
    let title = text_quality::concise_title(line, TITLE_MAX_CHARS);
    if title.is_empty()
        || is_sensitive_or_tier_a(&title)
        || text_quality::is_third_person_user_narration(&title)
    {
        "Chat".to_string()
    } else {
        title
    }
}

/// Clean only line breaks, outer whitespace, and length cap on a user rename.
/// Never strips filler prefixes or alters user wording.
pub fn sanitize_user_rename(title: &str) -> String {
    let collapsed = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let capped: String = collapsed.chars().take(80).collect();
    if capped.is_empty() {
        "Chat".to_string()
    } else {
        capped
    }
}

const REASONING_TAGS: &[(&str, &str)] = &[
    ("<think>", "</think>"),
    ("<thinking>", "</thinking>"),
    ("<reasoning>", "</reasoning>"),
    ("<thought>", "</thought>"),
];

fn find_ascii_ci(hay: &str, needle: &str, from: usize) -> Option<usize> {
    let hay_bytes = hay.as_bytes();
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() || from + needle_bytes.len() > hay_bytes.len() {
        return None;
    }
    hay_bytes[from..]
        .windows(needle_bytes.len())
        .position(|w| w.eq_ignore_ascii_case(needle_bytes))
        .map(|rel| from + rel)
}

/// Remove complete reasoning blocks; return `None` if an unterminated opening
/// tag or stray closing tag is present.
fn strip_reasoning_blocks(input: &str) -> Option<String> {
    let mut s = input.to_string();
    loop {
        let mut removed = false;
        for &(open, close) in REASONING_TAGS {
            if let Some(start) = find_ascii_ci(&s, open, 0) {
                let after_open = start + open.len();
                let Some(end) = find_ascii_ci(&s, close, after_open) else {
                    // Unterminated reasoning block: reject completely.
                    return None;
                };
                let after_close = end + close.len();
                let mut next = String::with_capacity(s.len());
                next.push_str(&s[..start]);
                next.push_str(&s[after_close..]);
                s = next;
                removed = true;
                break;
            }
            if find_ascii_ci(&s, close, 0).is_some() {
                // Stray closing tag without matching open tag.
                return None;
            }
        }
        if !removed {
            return Some(s);
        }
    }
}

fn unwrap_single_code_fence(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        if let Some(after_lang) = rest.strip_prefix('\n').or_else(|| {
            let nl = rest.find('\n')?;
            let lang = rest[..nl].trim();
            if lang.eq_ignore_ascii_case("json") {
                Some(&rest[nl + 1..])
            } else {
                None
            }
        }) {
            if let Some(body) = after_lang.strip_suffix("```") {
                return body.trim();
            }
        }
    }
    trimmed
}

fn extract_content_channel(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(choices) = val.get("choices").and_then(Value::as_array) {
            // Full OpenAI-style completion envelope: read ONLY `message.content`
            // and never `reasoning_content` / `reasoning`.
            let content = choices
                .first()
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)?;
            return (!content.trim().is_empty()).then(|| content.to_string());
        }
    }
    Some(trimmed.to_string())
}

fn is_answer_shaped(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "sure",
        "here is",
        "here's",
        "i can",
        "i will",
        "i'll",
        "you can",
        "you should",
        "to fix",
        "try ",
        "yes,",
        "no,",
        "the answer",
        "title:",
        "chat title:",
        "summary:",
    ];
    PREFIXES.iter().any(|p| {
        if let Some(rest) = lower.strip_prefix(p) {
            p.ends_with([' ', ':', ','])
                || rest.is_empty()
                || rest.starts_with(|c: char| !c.is_alphanumeric())
        } else {
            false
        }
    })
}

/// Strictly parse and validate a local model's `{"title": "..."}` reply.
/// Strips complete reasoning blocks, rejects unterminated reasoning, reasoning-
/// only envelopes, prose preamble, invalid JSON, answer-shaped text, Tier A/B
/// content, third-person narration, and verbatim copies of `user_text`.
pub fn parse_local_model_title(raw: &str, user_text: &str) -> Option<String> {
    let stripped_user = strip_wrappers(user_text);
    if is_sensitive_or_tier_a(&stripped_user) {
        return None;
    }
    let content = extract_content_channel(raw)?;
    let without_reasoning = strip_reasoning_blocks(&content)?;
    let cleaned = unwrap_single_code_fence(&without_reasoning);
    if cleaned.is_empty() {
        return None;
    }
    let parsed: Value = serde_json::from_str(cleaned).ok()?;
    let obj = parsed.as_object()?;
    let raw_title = obj.get("title")?.as_str()?;
    let collapsed = raw_title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = collapsed
        .trim_matches(['"', '\'', '`'])
        .trim_end_matches(['.', '!', '?', ':'])
        .trim();
    if title.is_empty() || title.chars().count() > TITLE_MAX_CHARS {
        return None;
    }
    let word_count = title.split_whitespace().count();
    if !(TITLE_MIN_WORDS..=TITLE_MAX_WORDS).contains(&word_count) {
        return None;
    }
    let lower = title.to_ascii_lowercase();
    if !nyx_core::is_plain_text(title)
        || lower.contains("<think")
        || lower.contains("</think")
        || is_sensitive_or_tier_a(title)
        || text_quality::is_third_person_user_narration(title)
        || is_answer_shaped(title)
    {
        return None;
    }
    let norm_user = first_non_empty_line(&stripped_user)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['.', '!', '?', ':'])
        .to_ascii_lowercase();
    if !norm_user.is_empty() && lower == norm_user {
        return None;
    }
    Some(title.to_string())
}

/// Cancel any in-flight idle local title upgrade for session `id`.
pub fn cancel_upgrade(id: &str) {
    if let Some(tok) = passes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id)
    {
        tok.cancel();
    }
}

/// Run one local-model title upgrade pass using the provided already-loaded
/// `LocalRuntime`. Returns `Ok(true)` only if the session title was upgraded.
pub fn upgrade_title_with_runtime(
    id: &str,
    user_text: &str,
    rt: Arc<dyn LocalRuntime>,
    cancel: CancelToken,
) -> Result<bool, String> {
    if cancel.is_cancelled() {
        return Ok(false);
    }
    let stripped = strip_wrappers(user_text);
    if stripped.trim().is_empty()
        || is_sensitive_or_tier_a(&stripped)
        || !session::can_upgrade_title_after_turn_one(id)
    {
        return Ok(false);
    }
    let schema = json!({
        "type": "object",
        "properties": {
            "title": { "type": "string" }
        },
        "required": ["title"],
        "additionalProperties": false
    });
    let prompt_text: String = stripped.chars().take(600).collect();
    let user_prompt = format!("User message:\n{prompt_text}");
    let Ok(raw) = rt.structured_json(TITLE_SYSTEM, &user_prompt, &schema, 48, 0.0, &cancel) else {
        return Ok(false);
    };
    if cancel.is_cancelled() {
        return Ok(false);
    }
    let Some(title) = parse_local_model_title(&raw, user_text) else {
        return Ok(false);
    };
    session::apply_local_model_title(id, &title, &cancel)
}

/// Spawn at most one background title upgrade pass after turn 1 settles, ONLY
/// when a local model is already loaded and idle. Never calls a cloud model and
/// never loads a model.
pub fn maybe_spawn_local_upgrade(id: &str, user_text: &str) {
    let stripped = strip_wrappers(user_text);
    if stripped.trim().is_empty()
        || is_sensitive_or_tier_a(&stripped)
        || !session::can_upgrade_title_after_turn_one(id)
    {
        return;
    }
    let Some(rt) = local::idle_background_runtime() else {
        return;
    };
    {
        let mut seen = attempted().lock().unwrap_or_else(|e| e.into_inner());
        if !seen.insert(id.to_string()) {
            return;
        }
    }
    let cancel = CancelToken::new();
    {
        let mut map = passes().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = map.insert(id.to_string(), cancel.clone()) {
            prev.cancel();
        }
    }
    let session_id = id.to_string();
    let text = user_text.to_string();
    let pinned = crate::perm::pinned_config();
    let spawn = std::thread::Builder::new()
        .name("session-title".into())
        .spawn(move || {
            let _cfg = pinned.map(crate::perm::ConfigGuard::set);
            let _ = upgrade_title_with_runtime(&session_id, &text, rt, cancel);
            passes()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&session_id);
        });
    if spawn.is_err() {
        passes()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }
}

#[cfg(test)]
pub(crate) fn clear_attempted_for_test(id: &str) {
    attempted()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TitleProvenance;

    #[test]
    fn deterministic_title_strips_wrappers_fillers_and_protects_privacy() {
        assert_eq!(
            deterministic_title(
                "Hey Nyx, can you help me figure out why my K2 Plus first layer fused?"
            ),
            "Why my K2 Plus first layer fused"
        );
        assert_eq!(
            deterministic_title("<user_query>\nfix the dock\n</user_query>"),
            "fix the dock"
        );
        assert_eq!(deterministic_title("hey nyx!"), "Chat");
        assert_eq!(
            deterministic_title("Can you help me manage my diabetes insulin schedule?"),
            "Chat"
        );
        assert_eq!(
            deterministic_title("Rotate API token sk-abcdefghijklmnopqrstuv"),
            "Chat"
        );
        assert_eq!(
            deterministic_title("User mentioned feeling overwhelmed at work"),
            "Chat"
        );
        let long = "Hey Nyx, please investigate the camera reconnect timeout while streaming high bitrate video over Wi-Fi";
        let got = deterministic_title(long);
        assert!(got.chars().count() <= TITLE_MAX_CHARS, "{got}");
        assert!(!got.ends_with(" while"), "{got}");
    }

    #[test]
    fn parse_local_model_title_handles_reasoning_json_answers_and_privacy() {
        let user = "Hey Nyx, can you help me figure out why my K2 Plus first layer fused?";
        assert_eq!(
            parse_local_model_title(r#"{"title":"K2 Plus first layer fused"}"#, user),
            Some("K2 Plus first layer fused".into())
        );
        assert_eq!(
            parse_local_model_title(
                "<think>Pick a short noun phrase.</think>\n{\"title\":\"K2 Plus first layer fused\"}",
                user
            ),
            Some("K2 Plus first layer fused".into())
        );
        assert_eq!(
            parse_local_model_title(
                "```json\n{\"title\":\"K2 Plus first layer fused\"}\n```",
                user
            ),
            Some("K2 Plus first layer fused".into())
        );
        // Unterminated reasoning block -> rejected.
        assert_eq!(
            parse_local_model_title("<think>Thinking about {\"title\":\"K2 Plus\"}", user),
            None
        );
        // Reasoning-only OpenAI envelope -> rejected.
        assert_eq!(
            parse_local_model_title(
                r#"{"choices":[{"message":{"content":"","reasoning_content":"{\"title\":\"K2 Plus first layer\"}"}}]}"#,
                user
            ),
            None
        );
        // Preamble / invalid JSON / answer-shaped / single word / verbatim copy -> rejected.
        assert_eq!(
            parse_local_model_title(r#"Sure! {"title":"K2 Plus first layer"}"#, user),
            None
        );
        assert_eq!(parse_local_model_title("not json", user), None);
        assert_eq!(
            parse_local_model_title(r#"{"title":"Sure, here is the fix"}"#, user),
            None
        );
        assert_eq!(
            parse_local_model_title(r#"{"title":"Printer"}"#, user),
            None
        );
        assert_eq!(
            parse_local_model_title(r#"{"title":"K2 Plus first layer"}"#, "K2 Plus first layer"),
            None
        );
        // Tier B user message or model title -> rejected.
        assert_eq!(
            parse_local_model_title(
                r#"{"title":"Therapy schedule notes"}"#,
                "Can we talk about my therapy schedule?"
            ),
            None
        );
        assert_eq!(
            parse_local_model_title(r#"{"title":"Follow up on therapy"}"#, user),
            None
        );
    }

    #[test]
    fn sanitize_user_rename_preserves_exact_wording() {
        assert_eq!(
            sanitize_user_rename("Hey Nyx, my therapy notes"),
            "Hey Nyx, my therapy notes"
        );
        assert_eq!(sanitize_user_rename("   "), "Chat");
    }

    #[test]
    fn title_provenance_ordering_matches_spec() {
        assert!(TitleProvenance::Derived < TitleProvenance::LocalModel);
        assert!(TitleProvenance::LocalModel < TitleProvenance::User);
    }
}
