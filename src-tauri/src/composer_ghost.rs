//! Sentence autocomplete for the Tauri composer: a short Grok continuation
//! when Behavior → Sentence autocomplete is on.

use std::path::Path;
use std::time::Duration;

use nyx_agent::{CancelToken, ContentPart, InputItem, ModelClient, ResponsesRequest};

const SYSTEM: &str =
    "Complete the user's partial chat message. Reply with only the continuation (no quotes, no preamble). One short line only. Do not repeat text they already typed.";

const MIN_DRAFT_CHARS: usize = 3;

/// One short continuation for `draft`, or empty when the setting is off, the
/// draft is too short / a slash, or there is no sign-in.
pub fn suggest(
    config_dir: &Path,
    draft: &str,
    client: &dyn ModelClient,
    model: &str,
) -> Result<String, String> {
    let behavior = crate::settings::load(config_dir).behavior;
    if !behavior.autocomplete {
        return Ok(String::new());
    }
    let t = draft.trim();
    if t.is_empty() || t.starts_with('/') || t.len() < MIN_DRAFT_CHARS {
        return Ok(String::new());
    }
    let messages = [
        ("system".to_string(), SYSTEM.to_string()),
        ("user".to_string(), format!("Continue this draft:\n{draft}")),
    ];
    let raw = ask(client, model, &messages)?;
    Ok(normalize_suggestion(&raw, draft))
}

fn ask(
    client: &dyn ModelClient,
    model: &str,
    messages: &[(String, String)],
) -> Result<String, String> {
    let req = ResponsesRequest {
        text_format: None,
        model: model.to_string(),
        effort: Some(nyx_core::BACKGROUND_EFFORT.to_string()),
        input: messages
            .iter()
            .map(|(role, text)| InputItem::Message {
                role: role.clone(),
                content: vec![ContentPart::InputText(text.clone())],
            })
            .collect(),
        conversation_id: "composer-ghost".into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: Some(Duration::from_secs(30)),
    };
    let out = client
        .stream(&req, &CancelToken::new(), &mut |_| {})
        .map_err(|e| e.to_string())?;
    Ok(out.text.trim().to_string())
}

pub fn normalize_suggestion(raw: &str, draft: &str) -> String {
    let line = raw
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim();
    if line.is_empty() {
        return String::new();
    }
    let draft_trim = draft.trim_end();
    let continuation = line
        .strip_prefix(draft_trim)
        .map(|tail| tail.trim_start().to_string())
        .unwrap_or_else(|| line.to_string());
    if continuation.is_empty() || repeats_trailing_clause(draft_trim, &continuation) {
        return String::new();
    }
    continuation
}

/// True when `suggestion` only repeats the draft's trailing clause or last words.
fn repeats_trailing_clause(draft: &str, suggestion: &str) -> bool {
    let draft_l = collapse_ws(&draft.to_ascii_lowercase());
    let sug_l = collapse_ws(&suggestion.to_ascii_lowercase());
    if sug_l.is_empty() {
        return true;
    }
    let sug_words: Vec<&str> = sug_l.split_whitespace().collect();
    if sug_words.len() >= 2 && draft_l.ends_with(&sug_l) {
        return true;
    }
    let clause = trailing_clause(draft);
    if clause.split_whitespace().count() >= 3
        && (nyx_core::text_quality::is_echo(suggestion, clause)
            || nyx_core::text_quality::legacy_echoes_source(suggestion, clause))
    {
        return true;
    }
    let draft_words: Vec<&str> = draft_l.split_whitespace().collect();
    if draft_words.len() >= 4 && sug_words.len() >= 4 {
        let tail = draft_words[draft_words.len() - 4..].join(" ");
        let head = sug_words[..4].join(" ");
        if head == tail || sug_l.starts_with(&tail) {
            return true;
        }
    }
    false
}

fn trailing_clause(draft: &str) -> &str {
    let d = draft.trim_end();
    for (i, ch) in d.char_indices().rev() {
        if matches!(ch, ',' | ';' | '.' | '!' | '?' | '\n') {
            let rest = d[i + ch.len_utf8()..].trim();
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    d
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_echo_and_quotes() {
        assert_eq!(normalize_suggestion("\" world\"", "hello"), "world");
        assert_eq!(normalize_suggestion("hello world", "hello"), "world");
        assert_eq!(normalize_suggestion("  world\nmore", "hello"), "world");
        assert_eq!(normalize_suggestion("", "hello"), "");
    }

    #[test]
    fn normalize_rejects_trailing_clause_echo() {
        let draft = "Please start the stream checklist tonight";
        assert_eq!(
            normalize_suggestion("start the stream checklist tonight", draft),
            ""
        );
        let draft2 = "Fix the nozzle, then run bed mesh calibration again";
        assert_eq!(
            normalize_suggestion("run bed mesh calibration again", draft2),
            ""
        );
        assert_eq!(
            normalize_suggestion("with a finer layer height", "Print the bracket"),
            "with a finer layer height"
        );
    }
}
