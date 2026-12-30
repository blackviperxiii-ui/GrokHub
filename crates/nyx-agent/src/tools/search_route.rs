//! Unified search-routing policy keyed by provider, model capability, permission,
//! offline/local-only mode, OpenRouter opt-in, and query intent.

use serde_json::{json, Value};

use crate::client::{is_grok_model, InputItem};
pub use crate::tools::web_search::is_function_web_search;
use crate::tools::web_search::Settings;

/// Provider family relevant to search capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchProvider {
    Xai,
    Anthropic,
    OpenAi,
    GoogleGemini,
    OpenRouter,
    LocalModel,
    OtherOnline,
}

/// Resolved search mechanism for a single model step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchRoute {
    /// Local-only / offline / chat-only: zero online search calls permitted.
    Disabled,
    /// xAI Responses API (`web_search` and `x_search`).
    XaiNative { prefer_x_search: bool },
    /// Anthropic Messages API (`web_search_20250305`, plus `web_fetch_20250910`).
    AnthropicNative,
    /// OpenAI Responses API (`web_search`).
    OpenAiNative,
    /// OpenAI Responses API, with the app's own `web_search`.
    OpenAiLocal,
    /// Google Gemini native `generateContent` (`google_search` grounding).
    GeminiNative,
    /// Gemini native `generateContent`, with the app's own `web_search`.
    GeminiLocal,
    /// OpenRouter `plugins: [{"id": "web"}]` — opt-in only.
    OpenRouterNative,
    /// Keyless/keyed local multi-source chain (#2769 `web_search` function tool).
    LocalChain,
}

impl SearchRoute {
    /// Whether this route invokes provider-hosted server-side search instead of local `web_search`.
    pub const fn is_native(self) -> bool {
        matches!(
            self,
            Self::XaiNative { .. }
                | Self::AnthropicNative
                | Self::OpenAiNative
                | Self::GeminiNative
                | Self::OpenRouterNative
        )
    }
}

/// Inputs required to resolve a [`SearchRoute`].
#[derive(Debug, Clone, Copy)]
pub struct RouteCtx<'a> {
    pub provider: SearchProvider,
    pub model: &'a str,
    pub hosted_allowed: bool,
    pub offline: bool,
    pub local_only: bool,
    pub chat_only: bool,
    pub lean_coding: bool,
    pub native_failed: bool,
    pub openrouter_opt_in: bool,
    pub x_intent: bool,
}

/// Classify a provider destination + model into a [`SearchProvider`].
pub fn classify_provider(
    dest: nyx_core::adult_guard::Dest,
    provider_kind: Option<crate::route::providers::ProviderKind>,
    model: &str,
) -> SearchProvider {
    use nyx_core::adult_guard::Dest;
    if crate::route::local::is_local(model) || dest == Dest::Local {
        return SearchProvider::LocalModel;
    }
    match dest {
        Dest::Xai => SearchProvider::Xai,
        Dest::Anthropic => SearchProvider::Anthropic,
        Dest::OpenAi => SearchProvider::OpenAi,
        Dest::Gemini => SearchProvider::GoogleGemini,
        Dest::OpenRouter => SearchProvider::OpenRouter,
        Dest::Local => SearchProvider::LocalModel,
        Dest::Other => match provider_kind {
            Some(crate::route::providers::ProviderKind::Anthropic) => SearchProvider::Anthropic,
            Some(crate::route::providers::ProviderKind::OpenAiCompatible) => {
                SearchProvider::OtherOnline
            }
            None if is_grok_model(model) => SearchProvider::Xai,
            None => SearchProvider::OtherOnline,
        },
    }
}

/// Whether `wire_model` can accept native server-side search tools.
pub fn model_supports_native_search(provider: SearchProvider, wire_model: &str) -> bool {
    let lower = wire_model.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    match provider {
        SearchProvider::Xai => is_grok_model(&lower) && !lower.contains("imagine"),
        SearchProvider::Anthropic => lower.contains("claude"),
        SearchProvider::OpenAi => {
            !lower.starts_with("text-embedding")
                && !lower.starts_with("whisper")
                && !lower.starts_with("tts-")
                && !lower.starts_with("dall-e")
                && !lower.starts_with("gpt-image")
                && !lower.contains("-search-preview")
        }
        SearchProvider::GoogleGemini => lower.contains("gemini") && !lower.contains("embedding"),
        SearchProvider::OpenRouter => true,
        SearchProvider::LocalModel | SearchProvider::OtherOnline => false,
    }
}

/// Resolve the single active [`SearchRoute`] for a step.
pub fn resolve(ctx: &RouteCtx<'_>) -> SearchRoute {
    if ctx.offline || ctx.local_only || ctx.chat_only || ctx.provider == SearchProvider::LocalModel
    {
        return SearchRoute::Disabled;
    }
    if ctx.lean_coding {
        return SearchRoute::LocalChain;
    }
    if ctx.native_failed {
        return SearchRoute::LocalChain;
    }
    if !ctx.hosted_allowed || !model_supports_native_search(ctx.provider, ctx.model) {
        return SearchRoute::LocalChain;
    }
    match ctx.provider {
        SearchProvider::Xai => SearchRoute::XaiNative {
            prefer_x_search: ctx.x_intent,
        },
        SearchProvider::Anthropic => SearchRoute::AnthropicNative,
        SearchProvider::OpenAi => SearchRoute::OpenAiNative,
        SearchProvider::GoogleGemini => SearchRoute::GeminiNative,
        SearchProvider::OpenRouter => {
            if ctx.openrouter_opt_in {
                SearchRoute::OpenRouterNative
            } else {
                SearchRoute::LocalChain
            }
        }
        SearchProvider::LocalModel => SearchRoute::Disabled,
        SearchProvider::OtherOnline => SearchRoute::LocalChain,
    }
}

/// Latest user turn text in `input`, used for X/Twitter intent detection.
pub fn latest_user_text(input: &[InputItem]) -> String {
    for item in input.iter().rev() {
        if let InputItem::Message { role, content } = item {
            if role == "user" {
                let mut out = String::new();
                for part in content {
                    if let crate::client::ContentPart::InputText(text) = part {
                        if !out.is_empty() {
                            out.push('\n');
                        }
                        out.push_str(text);
                    }
                }
                return out;
            }
        }
    }
    String::new()
}

/// Detect direct X/Twitter links or questions specifically about X posts, accounts, or trends
/// so Grok invokes `x_search` on the first call.
pub fn is_x_query(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if contains_x_url(&lower) {
        return true;
    }
    const X_PHRASES: &[&str] = &[
        "x.com",
        "twitter.com",
        "t.co/",
        "tweet",
        "tweets",
        "retweet",
        "retweets",
        "x post",
        "x posts",
        "x thread",
        "x threads",
        "x account",
        "x accounts",
        "x handle",
        "x timeline",
        "x trend",
        "x trends",
        "trending on x",
        "trends on x",
        "posted on x",
        "post on x",
        "posts on x",
        "on x today",
        "on x right now",
        "search x ",
        "check x ",
        "from twitter",
        "on twitter",
    ];
    if X_PHRASES.iter().any(|p| lower.contains(p)) {
        return true;
    }
    // "@handle" paired with post/account/trend cues -> X lookup.
    let has_handle = lower.split_whitespace().any(|tok| {
        let trimmed =
            tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '@' && c != '_');
        trimmed.starts_with('@')
            && trimmed.len() >= 2
            && !trimmed.contains('.')
            && trimmed[1..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
    });
    if has_handle {
        const HANDLE_CUES: &[&str] = &[
            "post",
            "posts",
            "posted",
            "said",
            "account",
            "bio",
            "followers",
            "timeline",
            "trend",
            "trending",
            "handle",
            "reply",
            "replies",
            "repost",
            "reposted",
            "quote",
            "thread",
            "on x",
        ];
        if HANDLE_CUES.iter().any(|c| contains_word(&lower, c)) {
            return true;
        }
    }
    false
}

fn contains_x_url(lower: &str) -> bool {
    lower.contains("https://x.com/")
        || lower.contains("http://x.com/")
        || lower.contains("https://www.x.com/")
        || lower.contains("http://www.x.com/")
        || lower.contains("https://twitter.com/")
        || lower.contains("http://twitter.com/")
        || lower.contains("https://www.twitter.com/")
        || lower.contains("http://www.twitter.com/")
        || lower.contains("https://mobile.twitter.com/")
        || lower.contains("https://t.co/")
        || lower.contains("http://t.co/")
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    if needle.contains(' ') {
        return haystack.contains(needle);
    }
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w == needle)
}

/// True when the function schema is cabin `web_fetch`.
pub fn is_function_web_fetch(tool: &Value) -> bool {
    tool.get("type").and_then(Value::as_str) == Some("function")
        && tool
            .get("name")
            .or_else(|| tool.pointer("/function/name"))
            .and_then(Value::as_str)
            == Some("web_fetch")
}

/// Strip local `web_search` function schemas when native search or disabled mode owns the turn.
pub fn strip_function_web_search(tools: &mut Vec<Value>) {
    tools.retain(|t| !is_function_web_search(t));
}

/// Strip local `web_fetch` function schemas when Anthropic server `web_fetch_20250910` takes over.
pub fn strip_function_web_fetch(tools: &mut Vec<Value>) {
    tools.retain(|t| !is_function_web_fetch(t));
}

/// Inject xAI Responses native search tools onto `tools`.
pub fn apply_xai_search_tools(tools: &mut Vec<Value>, prefer_x_search: bool) {
    strip_function_web_search(tools);
    if prefer_x_search {
        // Direct X/Twitter links or X-post/account/trend questions go straight to x_search
        // on the first call without offering web_search or DuckDuckGo.
        tools.push(json!({"type": "x_search"}));
    } else {
        tools.push(json!({"type": "web_search"}));
        tools.push(json!({"type": "x_search"}));
    }
}

/// OpenRouter user opt-in status from config (`false` by default). Its web
/// search is billed whatever the model, so it is off while only free models
/// may answer.
pub fn openrouter_opt_in(config_dir: &std::path::Path) -> bool {
    !crate::route::free_roster::on(config_dir) && Settings::load(config_dir).openrouter_web_search
}

/// Heuristic check for whether a provider HTTP/API error came from a native search tool
/// payload or server search execution failure so the caller can fall back once to local search.
pub fn is_native_search_error(err: &crate::ClientError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    let mentions_search = msg.contains("web_search")
        || msg.contains("x_search")
        || msg.contains("web_fetch")
        || msg.contains("google_search")
        || msg.contains("search tool")
        || msg.contains("plugins")
        || msg.contains("grounding");
    matches!(
        err,
        crate::ClientError::Protocol(_) | crate::ClientError::Server { .. }
    ) && mentions_search
}

/// Native search provider display names for the tool timeline.
pub fn xai_source_label(is_x: bool) -> &'static str {
    if is_x {
        "xAI X Search"
    } else {
        "xAI Web Search"
    }
}

pub const SOURCE_ANTHROPIC_SEARCH: &str = "Anthropic Web Search";
pub const SOURCE_ANTHROPIC_FETCH: &str = "Anthropic Web Fetch";
pub const SOURCE_OPENAI_SEARCH: &str = "OpenAI Web Search";
pub const SOURCE_GOOGLE_SEARCH: &str = "Google Search";
pub const SOURCE_OPENROUTER_WEB: &str = "OpenRouter Web";

#[cfg(test)]
mod tests {
    use super::*;

    fn base_ctx(provider: SearchProvider, model: &str) -> RouteCtx<'_> {
        RouteCtx {
            provider,
            model,
            hosted_allowed: true,
            offline: false,
            local_only: false,
            chat_only: false,
            lean_coding: false,
            native_failed: false,
            openrouter_opt_in: false,
            x_intent: false,
        }
    }

    #[test]
    fn resolves_each_provider_natively_and_openrouter_defaults_to_local_chain() {
        assert_eq!(
            resolve(&base_ctx(SearchProvider::Xai, "grok-4")),
            SearchRoute::XaiNative {
                prefer_x_search: false
            }
        );
        assert_eq!(
            resolve(&RouteCtx {
                x_intent: true,
                ..base_ctx(SearchProvider::Xai, "grok-4")
            }),
            SearchRoute::XaiNative {
                prefer_x_search: true
            }
        );
        assert_eq!(
            resolve(&base_ctx(SearchProvider::Anthropic, "claude-sonnet-4-6")),
            SearchRoute::AnthropicNative
        );
        assert_eq!(
            resolve(&base_ctx(SearchProvider::OpenAi, "gpt-5")),
            SearchRoute::OpenAiNative
        );
        assert_eq!(
            resolve(&base_ctx(SearchProvider::GoogleGemini, "gemini-2.5-flash")),
            SearchRoute::GeminiNative
        );
        assert_eq!(
            resolve(&base_ctx(SearchProvider::OpenRouter, "openai/gpt-5")),
            SearchRoute::LocalChain
        );
        assert_eq!(
            resolve(&RouteCtx {
                openrouter_opt_in: true,
                ..base_ctx(SearchProvider::OpenRouter, "openai/gpt-5")
            }),
            SearchRoute::OpenRouterNative
        );
        assert_eq!(
            resolve(&base_ctx(SearchProvider::OtherOnline, "llama-3.3-70b")),
            SearchRoute::LocalChain
        );
    }

    #[test]
    fn offline_and_local_only_disable_all_online_search() {
        assert_eq!(
            resolve(&RouteCtx {
                offline: true,
                ..base_ctx(SearchProvider::Xai, "grok-4")
            }),
            SearchRoute::Disabled
        );
        assert_eq!(
            resolve(&RouteCtx {
                local_only: true,
                ..base_ctx(SearchProvider::Anthropic, "claude-sonnet-4-6")
            }),
            SearchRoute::Disabled
        );
        assert_eq!(
            resolve(&base_ctx(SearchProvider::LocalModel, "local:qwen3-14b")),
            SearchRoute::Disabled
        );
    }

    #[test]
    fn native_failure_falls_back_once_to_local_chain() {
        assert_eq!(
            resolve(&RouteCtx {
                native_failed: true,
                ..base_ctx(SearchProvider::OpenAi, "gpt-5")
            }),
            SearchRoute::LocalChain
        );
        assert_eq!(
            resolve(&RouteCtx {
                native_failed: true,
                openrouter_opt_in: true,
                ..base_ctx(SearchProvider::OpenRouter, "openai/gpt-5")
            }),
            SearchRoute::LocalChain
        );
    }

    #[test]
    fn x_query_classifier_detects_links_handles_and_avoids_code_false_positives() {
        assert!(is_x_query("Read https://x.com/user/status/1900000000000"));
        assert!(is_x_query("Check https://twitter.com/jack/status/20"));
        assert!(is_x_query("What did @elonmusk post today on X?"));
        assert!(is_x_query("What are the top X trends right now?"));
        assert!(!is_x_query("Fix x = 1 in src/main.rs"));
        assert!(!is_x_query("Mac OS X build fails on x86_64"));
        assert!(!is_x_query("email me at foo@example.com"));
    }

    #[test]
    fn xai_x_intent_sends_only_x_search_with_zero_function_web_search() {
        let mut tools = vec![json!({
            "type": "function",
            "name": "web_search",
            "parameters": {"type": "object"}
        })];
        apply_xai_search_tools(&mut tools, true);
        assert_eq!(tools, vec![json!({"type": "x_search"})]);
    }
}
