//! Credit/spending-limit classification, 30-min per-auth cooldown, friendly inline
//! notices, and last-line chat error sanitization so raw JSON never reaches chat.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

/// Cooldown after a provider or auth path returns credit exhaustion / spending limit.
pub const CREDIT_COOLDOWN_MS: u64 = 30 * 60 * 1000;

/// Exact xAI OAuth personal-team spending-limit error code.
pub const SPENDING_LIMIT_CODE: &str = "personal-team-blocked:spending-limit";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedApiError {
    pub code: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreditProvider {
    Xai,
    OpenRouter,
    OpenAi,
    Anthropic,
    Other(String),
}

impl CreditProvider {
    pub fn display_name(&self) -> &str {
        match self {
            Self::Xai => "Grok",
            Self::OpenRouter => "OpenRouter",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Other(name) => name.as_str(),
        }
    }

    pub fn billing_url(&self) -> &str {
        match self {
            Self::Xai => "https://console.x.ai",
            Self::OpenRouter => "https://openrouter.ai/credits",
            Self::OpenAi => "https://platform.openai.com/settings/organization/billing",
            Self::Anthropic => "https://console.anthropic.com/settings/billing",
            Self::Other(_) => "",
        }
    }
}

/// True when `code` denotes an xAI spending-limit block rather than empty wallet credits.
pub fn is_spending_limit_code(code: &str) -> bool {
    let low = code.trim().to_ascii_lowercase();
    low == SPENDING_LIMIT_CODE || low.contains("spending-limit") || low.contains("spending_limit")
}

fn split_wke(text: &str) -> (Option<String>, String) {
    let Some(start) = text.find("[WKE=") else {
        return (None, text.trim().to_string());
    };
    let rest = &text[start + "[WKE=".len()..];
    let Some(end) = rest.find(']') else {
        return (None, text.trim().to_string());
    };
    let code = rest[..end].trim();
    let code = (!code.is_empty()).then(|| code.to_string());
    let before = text[..start].trim();
    let after = rest[end + 1..].trim();
    let cleaned = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => before.to_string(),
        (true, false) => after.to_string(),
        (false, false) => format!("{before} {after}"),
    };
    (code, cleaned)
}

/// Parse flat (`{"code","error":"<string>"}`), nested (`{"error":{"code","message"}}`),
/// or plain HTTP error bodies into `(code, clean_message)` with all secrets redacted and
/// never returning raw `{` JSON syntax.
pub fn parse_error_body(raw: &str) -> ParsedApiError {
    let redacted = nyx_core::redact_secrets(raw);
    let trimmed = redacted.trim();
    let json_slice = strip_http_prefix(trimmed);
    let parsed_val = serde_json::from_str::<Value>(json_slice).ok().or_else(|| {
        let start = json_slice.find('{')?;
        let end = json_slice.rfind('}')?;
        (start < end)
            .then(|| serde_json::from_str::<Value>(&json_slice[start..=end]).ok())
            .flatten()
    });

    if let Some(val) = parsed_val {
        let code = val
            .get("code")
            .and_then(Value::as_str)
            .or_else(|| val.pointer("/error/code").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let raw_message = val
            .pointer("/error/message")
            .and_then(Value::as_str)
            .or_else(|| val.get("error").and_then(Value::as_str))
            .or_else(|| val.get("message").and_then(Value::as_str))
            .or_else(|| val.get("detail").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        let (wke_code, clean_message) = split_wke(raw_message);
        let code = code.or(wke_code);
        let message = if clean_message.is_empty() {
            code.clone()
                .unwrap_or_else(|| "The provider returned an error.".to_string())
        } else {
            clean_message
        };

        return ParsedApiError {
            code,
            message: strip_braces_fallback(&message),
        };
    }

    if json_slice.starts_with('{') {
        return ParsedApiError {
            code: None,
            message: "The provider returned an error. Check Settings or try again.".to_string(),
        };
    }

    let (wke_code, clean_message) = split_wke(json_slice);
    ParsedApiError {
        code: wke_code,
        message: strip_braces_fallback(&clean_message),
    }
}

fn strip_http_prefix(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("HTTP ") {
        if let Some((digits, after)) = rest.split_once(':') {
            if !digits.trim().is_empty() && digits.trim().chars().all(|c| c.is_ascii_digit()) {
                return after.trim();
            }
        }
    }
    trimmed
}

fn strip_braces_fallback(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    if t.starts_with('{') || t.contains("{\"") {
        "The provider returned an error. Check Settings or try again.".to_string()
    } else {
        t.chars().take(500).collect()
    }
}

/// Classify whether `(status, body)` represents exhausted credits or a spending limit.
pub fn credit_exhausted(status: u16, body: &str) -> Option<CreditProvider> {
    let parsed = parse_error_body(body);
    let code_low = parsed
        .code
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let msg_low = parsed.message.to_ascii_lowercase();
    let raw_low = body.to_ascii_lowercase();
    let has_credit_phrase = |s: &str| {
        s.contains("credit balance is too low")
            || s.contains("spending limit")
            || s.contains("used all available credits")
            || s.contains("out of credits")
    };
    let status_eligible = matches!(status, 0 | 400 | 402 | 403 | 429);

    if status != 402
        && !code_low.contains("insufficient_quota")
        && !code_low.contains("spending-limit")
        && !code_low.contains("spending_limit")
        && !is_spending_limit_code(&raw_low)
        && !(status_eligible && (has_credit_phrase(&msg_low) || has_credit_phrase(&raw_low)))
    {
        return None;
    }

    if is_spending_limit_code(&code_low)
        || raw_low.contains(SPENDING_LIMIT_CODE)
        || raw_low.contains("grok")
        || raw_low.contains("xai")
        || raw_low.contains("x.ai")
        || raw_low.contains("supergrok")
        || raw_low.contains("personal-team-blocked")
    {
        return Some(CreditProvider::Xai);
    }

    if raw_low.contains("openrouter") {
        return Some(CreditProvider::OpenRouter);
    }
    if raw_low.contains("anthropic")
        || raw_low.contains("claude")
        || msg_low.contains("credit balance is too low")
        || raw_low.contains("credit balance is too low")
    {
        return Some(CreditProvider::Anthropic);
    }
    if raw_low.contains("openai")
        || code_low.contains("insufficient_quota")
        || msg_low.contains("insufficient_quota")
        || raw_low.contains("insufficient_quota")
    {
        return Some(CreditProvider::OpenAi);
    }

    if status == 402 {
        return Some(CreditProvider::Other("provider".into()));
    }
    None
}

fn cooldowns() -> &'static Mutex<BTreeMap<String, u64>> {
    static MAP: OnceLock<Mutex<BTreeMap<String, u64>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Record credit exhaustion for `provider_key` (e.g. `"xai:oauth"`, `"xai:api_key"`, `"openrouter"`).
pub fn record_credit_exhausted(provider_key: &str, now_ms: u64) {
    let key = provider_key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    let until = now_ms.saturating_add(CREDIT_COOLDOWN_MS);
    let mut map = cooldowns().lock().unwrap_or_else(|e| e.into_inner());
    let slot = map.entry(key).or_insert(0);
    *slot = (*slot).max(until);
}

/// True while `provider_key` is within its 30-minute credit cooldown at `now_ms`.
pub fn in_credit_cooldown(provider_key: &str, now_ms: u64) -> bool {
    let key = provider_key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    cooldowns()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .is_some_and(|until| now_ms < *until)
}

/// Clear cooldown immediately when a quota re-read or billing check shows credit again.
pub fn clear_credit_cooldown(provider_key: &str) {
    let key = provider_key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    cooldowns()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
}

/// Plain-English notice for credit exhaustion or xAI sign-in spending-limit errors.
pub fn friendly_credit_notice(
    provider: &CreditProvider,
    code: Option<&str>,
    is_oauth: bool,
    team_name: Option<&str>,
    fallback_route: Option<&str>,
    gaming: bool,
) -> String {
    let mut out = String::new();
    if let Some(route) = fallback_route.map(str::trim).filter(|r| !r.is_empty()) {
        out.push_str(&format!("Answered with {route} instead. "));
    }

    let is_spending_limit = matches!(provider, CreditProvider::Xai)
        && is_oauth
        && code.is_some_and(is_spending_limit_code);

    if is_spending_limit {
        let team_part = team_name
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| format!(" ({t})"))
            .unwrap_or_default();
        out.push_str(&format!(
            "Your Grok subscription doesn't cover Nyx Agent's API calls. Your personal API team{team_part} has a $0 spending limit. \
             Add API credits or raise the limit at https://console.x.ai, or add an API key in Settings \
             (usage: https://grok.com | SuperGrok: https://grok.com/plans)."
        ));
    } else if matches!(provider, CreditProvider::Xai) {
        out.push_str(
            "Your Grok account is out of credits. Check usage at https://grok.com or upgrade at https://grok.com/plans (or billing at https://console.x.ai).",
        );
    } else {
        let name = provider.display_name();
        let url = provider.billing_url();
        if url.is_empty() {
            out.push_str(&format!("Your {name} account is out of credits."));
        } else {
            out.push_str(&format!(
                "Your {name} account is out of credits. Add credits at {url}."
            ));
        }
    }

    if fallback_route.is_none() {
        if gaming {
            out.push_str(
                " Connect another provider in Settings, or close the game so a local model can answer.",
            );
        } else {
            out.push_str(" Connect another provider in Settings or add credits to continue.");
        }
    }
    out
}

fn is_already_friendly_credit_notice(text: &str) -> bool {
    if text.contains('{') || text.contains("[WKE=") {
        return false;
    }
    text.starts_with("Your Grok subscription doesn't cover")
        || text.starts_with("Answered with ")
        || (text.starts_with("Your ") && text.contains(" account is out of credits."))
}

/// Last-line sanitizer ensuring no raw JSON or `HTTP <n>: {...}` ever reaches chat UI.
pub fn sanitize_chat_error(raw: &str) -> String {
    let redacted = nyx_core::redact_secrets(raw);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        return "Something went wrong. Try again or check Settings.".to_string();
    }
    let after_http = strip_http_prefix(trimmed);
    if is_already_friendly_credit_notice(after_http) {
        return after_http.to_string();
    }
    let looks_like_http_or_json = trimmed.starts_with('{')
        || after_http != trimmed
        || trimmed.contains("{\"")
        || trimmed.contains("personal-team-blocked");

    if !looks_like_http_or_json {
        return trimmed.to_string();
    }

    let status = trimmed
        .strip_prefix("HTTP ")
        .and_then(|r| r.split_once(':'))
        .and_then(|(d, _)| d.trim().parse::<u16>().ok())
        .unwrap_or(0);
    let parsed = parse_error_body(trimmed);
    if let Some(provider) = credit_exhausted(status, trimmed) {
        let is_limit = parsed.code.as_deref().is_some_and(is_spending_limit_code)
            || trimmed.to_ascii_lowercase().contains("spending limit");
        let code = parsed.code.as_deref().or(if is_limit {
            Some(SPENDING_LIMIT_CODE)
        } else {
            None
        });
        return friendly_credit_notice(&provider, code, is_limit, None, None, false);
    }
    parsed.message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_error_body_handles_flat_xai_and_nested_shapes_without_raw_json() {
        let flat = r#"{"code":"personal-team-blocked:spending-limit","error":"You have run out of credits or need a Grok subscription."}"#;
        let parsed = parse_error_body(flat);
        assert_eq!(
            parsed.code.as_deref(),
            Some("personal-team-blocked:spending-limit")
        );
        assert_eq!(
            parsed.message,
            "You have run out of credits or need a Grok subscription."
        );
        assert!(!parsed.message.contains('{'));

        let nested = r#"{"error":{"code":"insufficient_quota","message":"Quota exceeded"}}"#;
        let n = parse_error_body(nested);
        assert_eq!(n.code.as_deref(), Some("insufficient_quota"));
        assert_eq!(n.message, "Quota exceeded");
        assert!(!n.message.contains('{'));
    }

    #[test]
    fn credit_exhausted_classifies_xai_openrouter_openai_and_skips_plain_429() {
        assert_eq!(
            credit_exhausted(
                402,
                r#"{"code":"personal-team-blocked:spending-limit","error":"You have run out of credits or need a Grok subscription"}"#
            ),
            Some(CreditProvider::Xai)
        );
        assert_eq!(
            credit_exhausted(
                402,
                r#"{"error":{"message":"Insufficient credits on OpenRouter"}}"#
            ),
            Some(CreditProvider::OpenRouter)
        );
        assert_eq!(
            credit_exhausted(
                429,
                r#"{"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}}"#
            ),
            Some(CreditProvider::OpenAi)
        );
        assert_eq!(
            credit_exhausted(
                429,
                r#"{"error":{"code":"rate_limit_exceeded","message":"Rate limit reached"}}"#
            ),
            None
        );
    }

    #[test]
    fn spending_limit_oauth_notice_and_fallback_prefix_and_gaming_guidance() {
        let notice = friendly_credit_notice(
            &CreditProvider::Xai,
            Some(SPENDING_LIMIT_CODE),
            true,
            Some("Personal"),
            Some("OpenRouter"),
            false,
        );
        assert!(notice.starts_with("Answered with OpenRouter instead. "));
        assert!(notice.contains("Your Grok subscription doesn't cover Nyx Agent's API calls."));
        assert!(notice.contains("personal API team (Personal) has a $0 spending limit"));
        assert!(notice.contains("https://console.x.ai"));
        assert!(notice.contains("https://grok.com"));
        assert!(!notice.contains('{'));

        let gaming_notice =
            friendly_credit_notice(&CreditProvider::Xai, None, false, None, None, true);
        assert!(gaming_notice.contains("Your Grok account is out of credits."));
        assert!(gaming_notice.contains("close the game so a local model can answer"));
    }

    #[test]
    fn credit_cooldown_skips_during_30m_and_clears_on_expiry_or_quota_recheck() {
        let key = "test:xai:oauth:cooldown";
        clear_credit_cooldown(key);
        let t0 = 1_000_000;
        record_credit_exhausted(key, t0);
        assert!(in_credit_cooldown(key, t0));
        assert!(in_credit_cooldown(key, t0 + CREDIT_COOLDOWN_MS - 1));
        assert!(!in_credit_cooldown(key, t0 + CREDIT_COOLDOWN_MS + 1));

        record_credit_exhausted(key, t0);
        assert!(in_credit_cooldown(key, t0 + 1_000));
        clear_credit_cooldown(key);
        assert!(!in_credit_cooldown(key, t0 + 1_000));
    }

    #[test]
    fn oauth_spending_limit_cooldown_leaves_unblocked_api_key_eligible() {
        let oauth_key = "test:xai:oauth:split";
        let api_key = "test:xai:api_key:split";
        clear_credit_cooldown(oauth_key);
        clear_credit_cooldown(api_key);
        let now = 5_000_000;
        record_credit_exhausted(oauth_key, now);
        assert!(in_credit_cooldown(oauth_key, now + 5_000));
        assert!(!in_credit_cooldown(api_key, now + 5_000));
        clear_credit_cooldown(oauth_key);
    }

    #[test]
    fn sanitize_chat_error_strips_http_status_and_raw_json() {
        let s = sanitize_chat_error(r#"HTTP 500: {"error":"x"}"#);
        assert!(
            !s.contains('{'),
            "sanitized error must not contain raw json"
        );
        assert_eq!(s, "x");

        let s2 = sanitize_chat_error(
            r#"HTTP 402: {"code":"personal-team-blocked:spending-limit","error":"You have run out of credits or need a Grok subscription."}"#,
        );
        assert!(
            !s2.contains('{'),
            "sanitized 402 error must not contain raw json"
        );
        assert!(
            s2.contains("$0 spending limit"),
            "expected spending limit hint"
        );

        assert_eq!(sanitize_chat_error("boom"), "boom");
    }

    #[test]
    fn credit_exhausted_handles_anthropic_400_xai_429_generic_402_and_prefixed_json() {
        assert_eq!(
            credit_exhausted(
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#
            ),
            Some(CreditProvider::Anthropic)
        );
        assert_eq!(
            credit_exhausted(
                429,
                r#"{"error":{"message":"xAI monthly spending limit reached"}}"#
            ),
            Some(CreditProvider::Xai)
        );
        assert_eq!(
            credit_exhausted(402, r#"{"error":{"message":"Payment required"}}"#),
            Some(CreditProvider::Other("provider".into()))
        );
        let prefixed = sanitize_chat_error(
            r#"provider error: {"code":"personal-team-blocked:spending-limit","detail":"xAI team blocked"}"#,
        );
        assert!(!prefixed.contains('{'));
        assert!(prefixed.contains("$0 spending limit"));
        let unknown_json = sanitize_chat_error(r#"upstream failed: {"detail":"bad"}"#);
        assert!(!unknown_json.contains('{'));
    }

    #[test]
    fn sanitize_chat_error_preserves_oauth_spending_limit_notice_from_client_display() {
        let notice = friendly_credit_notice(
            &CreditProvider::Xai,
            Some(SPENDING_LIMIT_CODE),
            true,
            Some("Personal"),
            None,
            false,
        );
        let display = crate::client::ClientError::PaymentRequired {
            status: 402,
            message: notice,
        }
        .to_string();
        let out = sanitize_chat_error(&display);
        assert!(!out.starts_with("HTTP 402:"), "{out}");
        assert!(
            out.contains("Your Grok subscription doesn't cover"),
            "{out}"
        );
        assert!(out.contains("(Personal)"), "{out}");
        assert!(out.contains("$0 spending limit"), "{out}");
        assert!(
            !out.contains("Your Grok account is out of credits."),
            "{out}"
        );
    }

    #[test]
    fn parse_and_sanitize_extract_wke_spending_limit_code() {
        let raw = r#"HTTP 429: {"code":429,"error":"You ran out of credits. [WKE=personal-team-blocked:spending-limit]"}"#;
        let parsed = parse_error_body(raw);
        assert_eq!(
            parsed.code.as_deref(),
            Some("personal-team-blocked:spending-limit")
        );
        assert!(!parsed.message.contains("[WKE="), "{}", parsed.message);

        let sanitized = sanitize_chat_error(raw);
        assert!(sanitized.contains("$0 spending limit"), "{sanitized}");
        assert!(
            !sanitized.contains("Your Grok account is out of credits."),
            "{sanitized}"
        );
    }
}
