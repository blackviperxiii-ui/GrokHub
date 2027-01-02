//! Router R3b: other AI providers you add with your own key (§14.1, §14.4.1,
//! §14.4.5, §14.7). xAI stays first and built in. An OpenAI-compatible
//! service (OpenRouter and the like) or Anthropic is **off until you add a
//! key and allow the destination**:
//!
//! - The key goes into the OS keyring ([`KeyVault`]: Secret Service, Windows
//!   Credential Manager, Keychain) and nowhere else: never `app.json`, a span,
//!   the consent ledger, a log, an egress line or the model's input.
//!   `models/providers.json` holds only the id, kind and base URL.
//! - Every request ([`ProviderSource`]'s model list and [`call_model`]) asks
//!   `harness::decide` ([`Step::Provider`](crate::harness::Step)) through
//!   [`guard_provider`]: it goes only under your destination grant covering
//!   every data class it carries, else the send rail refuses it. Each one that goes writes one egress line (no content).
//! - Its models are cost class `new_provider`: the router takes one only when
//!   the key and the grant exist (the grant covering the request's data, so
//!   sensitive data needs a grant that names it), its listed price is under
//!   your $/M ceiling and it answers in text. It ranks after xAI unless the
//!   routing table ranks it.
//! - Effort maps per provider: xAI `reasoning.effort` (unchanged), Anthropic
//!   `output_config.effort`, OpenAI-compatible `reasoning.effort`. The effort
//!   list, prices and context come from the listing; nothing is filled in.
//!
//! Never Grok Build's credentials and never `~/.grok`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use sha2::{Digest, Sha256};

use nyx_core::model_registry::discover::{
    parse_anthropic_catalog, parse_openai_compatible_catalog, provider_model_id,
    split_provider_model,
};
use nyx_core::model_registry::free_budget::FreeStop;
use nyx_core::model_registry::free_roster::{self as free_list, Need};
use nyx_core::model_registry::probe::DAY_MS;
use nyx_core::model_registry::profile::ModelProfile;
use nyx_core::model_registry::store::{models_dir, read_json, write_json};
use nyx_core::model_registry::{CatalogSource, Listing, ModelMeta, Registry, SourceKind};
use nyx_core::wire::Thought;

use crate::client::{
    map_http_status, AuthKind, ClientError, ContentPart, FunctionCall, InputItem, ResponsesRequest,
    StreamEvent, TurnOutput, Usage, ANTHROPIC_THINKING, GEMINI_SIGNATURE, USER_AGENT,
};
use crate::harness::{
    egress_dest, guard_provider, is_model_host, ConsentLedger, DataClass, EgressReq, GateOutcome,
};
use crate::CancelToken;

use super::free_gate;

pub mod openrouter;

/// `{config}/models/providers.json`: id, kind and base URL only. No key.
pub const PROVIDERS_FILE: &str = "providers.json";
/// Span and park-card tool name for a provider call.
pub const PROVIDER_TOOL: &str = "model.provider";
/// The OS keyring service the keys live under (account = provider id).
pub const KEY_SERVICE: &str = nyx_core::brand::KEY_SERVICE_PROVIDERS;
/// What a provider call carries: chat plus memory, like every native model call.
pub const CALL_DATA: &[DataClass] = &[DataClass::Chat, DataClass::Personal];
/// The same with the step's data marked sensitive.
pub const CALL_DATA_SENSITIVE: &[DataClass] =
    &[DataClass::Chat, DataClass::Personal, DataClass::Sensitive];
/// Anthropic's API version header.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Anthropic requires `max_tokens`; this is used when the listing gives none.
pub const ANTHROPIC_MAX_TOKENS: u64 = 8_192;
/// `max_tokens` for a model whose adaptive thinking is always on (see
/// [`always_thinks`]): its thinking spends from the same allowance, so
/// the answer needs more room than [`ANTHROPIC_MAX_TOKENS`].
pub const ANTHROPIC_THINKING_MAX_TOKENS: u64 = 32_000;

/// A model whose adaptive thinking is always on (Claude 5.6, Fable 5.2):
/// a request that turns thinking off is an API error, so it never asks to.
/// Read from the profile's `thinking_off = false`.
pub fn always_thinks(model: &str) -> bool {
    nyx_core::model_registry::builtin::get(model).is_some_and(|p| p.thinking_off == Some(false))
}

/// The version in a Claude model id: `claude-opus-4-6` is (4, 6) and
/// `claude-3-5-sonnet-20241022` is (3, 5). `None` for any other id.
fn claude_version(model: &str) -> Option<(u64, u64)> {
    let id = model.trim().to_ascii_lowercase();
    let mut parts = id
        .strip_prefix("claude-")?
        .split(['-', '.'])
        .filter(|p| p.len() <= 2)
        .filter_map(|p| p.parse::<u64>().ok());
    Some((parts.next()?, parts.next().unwrap_or(0)))
}

/// Words of a Claude model's thinking. Claude 4 and later only ever give a
/// summary; Claude 3.7, and a model whose id says no version, their own words.
pub(crate) fn claude_thought(model: Option<&str>, text: &str) -> Thought {
    if model.and_then(claude_version) >= Some((4, 0)) {
        Thought::summary(text)
    } else {
        text.into()
    }
}

/// The beta that lets a request say what to do with a thinking block whose
/// earlier turns have since changed.
const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// Anthropic's `thinking` field, asking for the summary the chat shows.
/// Without `display` newer models send their thinking back empty. `None`
/// leaves the field out: the model doesn't think at this effort, or its id
/// doesn't say which form it takes.
///
/// `drop_block`: a chat's system text and old tool results change between
/// calls, and a newer model refuses a thinking block whose earlier turns
/// changed. This has the API drop such a block instead.
fn anthropic_thinking(model: &str, effort: Option<&str>, max_tokens: u64) -> Option<Value> {
    let version = claude_version(model);
    if always_thinks(model)
        || version >= Some((5, 0))
        || (effort.is_some() && version >= Some((4, 6)))
    {
        return Some(json!({
            "type": "adaptive",
            "display": "summarized",
            "block_binding": {"prefix_mismatch_behavior": "drop_block"},
        }));
    }
    if version < Some((3, 7)) {
        return None;
    }
    let budget = match effort? {
        "minimal" | "low" => 2_048,
        "medium" => 8_192,
        _ => 16_384,
    };
    // The budget comes out of `max_tokens` and the answer needs its half.
    // Anthropic takes no budget under 1,024.
    let budget = budget.min(max_tokens / 2);
    (budget >= 1_024).then(|| json!({"type": "enabled", "budget_tokens": budget}))
}

/// Where a provider's sealed item sat in its reply: after how many tool
/// calls, and after the reply's words or before them. The history keeps a
/// reply's sealed items first, then its text, then its calls; this puts each
/// one back where it came from.
struct Sealed {
    after_calls: u64,
    after_text: bool,
    value: Value,
}

/// The sealed items of the reply being rebuilt, and the calls put back so far.
#[derive(Default)]
struct Step {
    sealed: Vec<Sealed>,
    calls: u64,
}

impl Step {
    fn hold(&mut self, item: &Value, value: Value) {
        self.sealed.push(Sealed {
            after_calls: item["after_calls"].as_u64().unwrap_or(0),
            after_text: item["after_text"].as_bool().unwrap_or(false),
            value,
        });
    }

    fn take(&mut self, due: impl Fn(&Sealed) -> bool) -> Vec<Value> {
        let (now, later) = std::mem::take(&mut self.sealed)
            .into_iter()
            .partition(|s| due(s));
        self.sealed = later;
        now.into_iter().map(|s: Sealed| s.value).collect()
    }

    /// What goes in front of the reply's words.
    fn before_text(&mut self) -> Vec<Value> {
        self.take(|s| s.after_calls == 0 && !s.after_text)
    }

    /// What goes in front of the reply's next tool call.
    fn before_call(&mut self) -> Vec<Value> {
        let calls = self.calls;
        self.calls += 1;
        self.take(|s| s.after_calls <= calls)
    }

    /// The reply is over: what is left of it.
    fn end(&mut self) -> Vec<Value> {
        self.calls = 0;
        self.take(|_| true)
    }
}

/// The reasoning item for a block that came after what `out` holds so far.
fn sealed_item(kind: &str, key: &str, value: Value, out: &TurnOutput) -> Option<InputItem> {
    let mut item = json!({
        "type": kind,
        "after_calls": out.calls.len(),
        "after_text": !out.text.is_empty(),
    });
    item[key] = value;
    InputItem::reasoning(&item.to_string(), "")
}

/// A reply or listing larger than this is refused.
const BODY_CAP: u64 = 8 * 1024 * 1024;
/// Provider ids GrokHub keeps for itself.
const RESERVED_IDS: &[&str] = &["xai", "local", "grok_build", "grok", "x"];

/// A key saved in the provider keys' vault that isn't a provider's. Provider
/// keys are saved under the provider's id, so no provider may take one of
/// these accounts: [`parse_base_url`] refuses them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedKey {
    /// Web search through Brave (Settings → AI models → Web search).
    BraveSearch,
    /// The GitHub personal access token (Connectors → GitHub).
    GithubToken,
}

impl NamedKey {
    pub const ALL: [NamedKey; 2] = [NamedKey::BraveSearch, NamedKey::GithubToken];

    /// The keyring account. The GitHub one has a dot, which no provider id
    /// can hold; the Brave one keeps the name older versions saved under.
    pub const fn account(self) -> &'static str {
        match self {
            Self::BraveSearch => "cabin-web-search-brave",
            Self::GithubToken => "connectors.github-pat",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// `/models` and `/chat/completions` (OpenRouter and the like).
    OpenAiCompatible,
    /// `/v1/models` and `/v1/messages`.
    Anthropic,
}

impl ProviderKind {
    pub fn source_kind(self) -> SourceKind {
        match self {
            Self::OpenAiCompatible => SourceKind::OpenAiCompatible,
            Self::Anthropic => SourceKind::Anthropic,
        }
    }

    /// The request field the effort goes in.
    pub fn effort_field(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "reasoning.effort",
            Self::Anthropic => "output_config.effort",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "OpenAI-compatible",
            Self::Anthropic => "Anthropic",
        }
    }
}

/// One provider you added. The key is in the keyring, not here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub kind: ProviderKind,
    /// `https://openrouter.ai/api/v1`, `https://api.anthropic.com`.
    pub base_url: String,
    #[serde(default)]
    pub added_at: u64,
    /// OpenRouter: only free models may answer, anywhere in the app.
    #[serde(default)]
    pub free_only: bool,
    /// The OpenRouter model you picked, by OpenRouter's own id. With
    /// `free_only` it leads the free order; without, chats go to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
}

impl Provider {
    /// The egress destination (host only), what the grant names.
    pub fn dest(&self) -> String {
        egress_dest(&self.base_url)
    }

    /// An OpenAI-compatible provider at openrouter.ai.
    pub fn is_openrouter(&self) -> bool {
        self.kind == ProviderKind::OpenAiCompatible && is_openrouter_host(&self.dest())
    }

    pub(super) fn api_root(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        match self.kind {
            ProviderKind::OpenAiCompatible => base.to_string(),
            ProviderKind::Anthropic if base.ends_with("/v1") => base.to_string(),
            ProviderKind::Anthropic => format!("{base}/v1"),
        }
    }

    pub fn models_url(&self) -> String {
        format!("{}/models", self.api_root())
    }

    /// Base URL for native Gemini `generateContent` (`https://generativelanguage.googleapis.com/v1beta`).
    fn gemini_root(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        let root = base
            .strip_suffix("/openai")
            .unwrap_or(base)
            .trim_end_matches('/');
        if root.ends_with("/v1beta") || root.ends_with("/v1") || root.ends_with("/v1alpha") {
            root.to_string()
        } else {
            format!("{root}/v1beta")
        }
    }

    pub fn call_url(&self) -> String {
        match self.kind {
            ProviderKind::OpenAiCompatible => format!("{}/chat/completions", self.api_root()),
            ProviderKind::Anthropic => format!("{}/messages", self.api_root()),
        }
    }

    /// Route-aware endpoint URL for the resolved [`crate::tools::search_route::SearchRoute`].
    pub fn call_url_for(
        &self,
        route: crate::tools::search_route::SearchRoute,
        wire_model: &str,
        stream: bool,
    ) -> String {
        use crate::tools::search_route::SearchRoute;
        match route {
            SearchRoute::OpenAiNative | SearchRoute::OpenAiLocal => {
                format!("{}/responses", self.api_root())
            }
            SearchRoute::GeminiNative | SearchRoute::GeminiLocal => {
                let call = if stream {
                    "streamGenerateContent?alt=sse"
                } else {
                    "generateContent"
                };
                format!("{}/models/{wire_model}:{call}", self.gemini_root())
            }
            _ => self.call_url(),
        }
    }

    /// The auth headers. Built at send time from the keyring; never logged.
    pub(super) fn headers(&self, key: &str) -> Vec<(String, String)> {
        let mut h = vec![
            ("User-Agent".to_string(), USER_AGENT.to_string()),
            ("Content-Type".into(), "application/json".into()),
        ];
        match self.kind {
            ProviderKind::OpenAiCompatible => {
                h.push(("Authorization".into(), format!("Bearer {key}")))
            }
            ProviderKind::Anthropic => {
                h.push(("x-api-key".into(), key.to_string()));
                h.push(("anthropic-version".into(), ANTHROPIC_VERSION.into()));
            }
        }
        h
    }

    fn headers_for(
        &self,
        key: &str,
        route: crate::tools::search_route::SearchRoute,
        anthropic_betas: &[&str],
    ) -> Vec<(String, String)> {
        use crate::tools::search_route::SearchRoute;
        match route {
            SearchRoute::GeminiNative | SearchRoute::GeminiLocal => vec![
                ("User-Agent".to_string(), USER_AGENT.to_string()),
                ("Content-Type".into(), "application/json".into()),
                ("x-goog-api-key".into(), key.to_string()),
            ],
            _ => {
                let mut h = self.headers(key);
                if !anthropic_betas.is_empty() {
                    h.push(("anthropic-beta".into(), anthropic_betas.join(",")));
                }
                h
            }
        }
    }
}

/// Check a base URL from Settings: https only, a host, not xAI (built in).
/// Returns the trimmed URL, its kind and the provider id (`openrouter`).
pub fn parse_base_url(raw: &str) -> Result<(String, ProviderKind, String), String> {
    let url = raw.trim().trim_end_matches('/');
    let Some(rest) = url.strip_prefix("https://") else {
        return Err("Use an https:// address.".into());
    };
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    if authority.contains('@') || url.contains(char::is_whitespace) {
        return Err("That address isn't a plain https URL.".into());
    }
    // Same public-address rail as Pulse / web_fetch: no loopback, RFC1918,
    // link-local (incl. cloud metadata), or CGNAT literals. Local models use
    // the sidecar path, not a custom provider base URL.
    if !nyx_core::public_http_url(url) {
        return Err("That address isn't a public https URL.".into());
    }
    let host = egress_dest(url);
    if host.is_empty() || !host.contains('.') {
        return Err("That address has no host.".into());
    }
    if is_model_host(&host) {
        return Err("xAI is already built in.".into());
    }
    let kind = if host == "anthropic.com" || host.ends_with(".anthropic.com") {
        ProviderKind::Anthropic
    } else {
        ProviderKind::OpenAiCompatible
    };
    let labels: Vec<&str> = host.split('.').collect();
    let name = labels
        .iter()
        .copied()
        .find(|l| !matches!(*l, "api" | "www" | "gateway"))
        .unwrap_or(labels[0]);
    let id: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_ascii_lowercase();
    if id.is_empty()
        || RESERVED_IDS.contains(&id.as_str())
        || NamedKey::ALL.iter().any(|k| k.account() == id)
    {
        return Err("That provider name is reserved.".into());
    }
    Ok((url.to_string(), kind, id))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ProviderList {
    #[serde(default)]
    providers: Vec<Provider>,
}

pub fn providers_path(config_dir: &Path) -> PathBuf {
    models_dir(config_dir).join(PROVIDERS_FILE)
}

/// The providers you added, oldest first. None on a fresh config.
///
/// A key is saved under the provider's id, and the id comes from the address.
/// A row whose address no longer passes [`parse_base_url`] (plain http, a
/// private host) or no longer gives that id (the file was edited to point at
/// another host) is skipped, so its key is never sent there.
pub fn load_providers(config_dir: &Path) -> Vec<Provider> {
    saved_rows(config_dir)
        .into_iter()
        .filter(|p| parse_base_url(&p.base_url).is_ok_and(|(_, _, id)| id == p.id))
        .collect()
}

/// Every row in the saved file, the ones [`load_providers`] skips too. Adding
/// and removing write this list back, so a skipped row is not erased with its
/// key left behind in the keyring, and it can still be removed.
fn saved_rows(config_dir: &Path) -> Vec<Provider> {
    read_json::<ProviderList>(&providers_path(config_dir))
        .map(|l| l.providers)
        .unwrap_or_default()
}

/// An id an address can give ([`parse_base_url`]): letters, digits and `-`.
/// A hand-written row with any other id is never matched by it, so the id
/// never names a keyring entry or a file.
fn id_shaped(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn save_providers(config_dir: &Path, providers: &[Provider]) -> Result<(), String> {
    write_json(
        &providers_path(config_dir),
        &ProviderList {
            providers: providers.to_vec(),
        },
    )
}

pub fn provider(config_dir: &Path, id: &str) -> Option<Provider> {
    load_providers(config_dir)
        .into_iter()
        .find(|p| p.id == id.trim())
}

/// Playbooks 8: which provider a `provider/model` id goes to, for the pre-send check.
pub fn dest(config_dir: &Path, model: &str) -> nyx_core::adult_guard::Dest {
    use nyx_core::adult_guard::{dest_of, Dest};
    if model.starts_with("chatgpt/") {
        return Dest::OpenAi;
    }
    let Some(p) = split_provider_model(model).and_then(|(pid, _)| provider(config_dir, pid)) else {
        return Dest::Other;
    };
    match p.kind {
        ProviderKind::Anthropic => Dest::Anthropic,
        ProviderKind::OpenAiCompatible => dest_of(&p.base_url),
    }
}

/// Settings → "Add a provider": the key goes into the keyring first; only if
/// that worked is the provider (no key) saved. Adding sends nothing: the
/// destination is allowed separately, on a hard send card.
pub fn add_provider(
    config_dir: &Path,
    base_url: &str,
    key: &str,
    now_ms: u64,
) -> Result<Provider, String> {
    add_provider_as(config_dir, base_url, key, None, now_ms)
}

/// A pasted key: whole, one word.
pub fn check_key(key: &str) -> Result<&str, String> {
    let key = key.trim();
    if key.len() < 8 || key.contains(char::is_whitespace) {
        return Err("Paste the whole key.".into());
    }
    Ok(key)
}

/// What adding says when the key can't go into the keyring.
pub const KEYRING_OFF: &str = "The keyring isn't available, so the key wasn't saved.";
/// What removing says for an id that isn't in the saved list.
pub const NOT_ADDED: &str = "That provider isn't added.";

/// [`add_provider`] with the API shape you picked; `None` detects it from the host.
/// A proxy that speaks Anthropic's API under another host needs the pick.
pub fn add_provider_as(
    config_dir: &Path,
    base_url: &str,
    key: &str,
    kind: Option<ProviderKind>,
    now_ms: u64,
) -> Result<Provider, String> {
    let (url, detected, id) = parse_base_url(base_url)?;
    let kind = kind.unwrap_or(detected);
    let key = check_key(key)?;
    // The keyring library's own message says nothing a person can act on.
    let vault = vault_for(config_dir).ok_or_else(|| KEYRING_OFF.to_string())?;
    vault.set(&id, key).map_err(|_| KEYRING_OFF.to_string())?;
    forget_key_cache(config_dir, &id);
    forget_listing(config_dir, &id);
    let mut all = saved_rows(config_dir);
    let first = !all.iter().any(|x| x.id == id);
    let p = Provider {
        id: id.clone(),
        kind,
        base_url: url,
        added_at: now_ms,
        // A new key for the same provider keeps what you picked.
        free_only: all.iter().any(|x| x.id == id && x.free_only),
        pick: all.iter().find(|x| x.id == id).and_then(|x| x.pick.clone()),
    };
    match all.iter_mut().find(|x| x.id == id) {
        Some(slot) => *slot = p.clone(),
        None => all.push(p.clone()),
    }
    if let Err(why) = save_providers(config_dir, &all) {
        // No row would say this key is there, so nothing could remove it.
        if first {
            let _ = vault.delete(&id);
            forget_key_cache(config_dir, &id);
        }
        return Err(why);
    }
    super::online_availability::invalidate(config_dir);
    Ok(p)
}

/// Remove a provider and its key. Its grant stays in Settings → Permissions until you revoke it.
///
/// Only an id in the saved list is removed, so the caller's text never names a
/// keyring entry or a file. While the keyring can't delete the key the
/// provider stays listed: the row is the only sign a key may still be there.
/// A row [`load_providers`] skips is in the saved list too: it goes with its key.
pub fn remove_provider(config_dir: &Path, id: &str) -> Result<(), String> {
    let mut all = saved_rows(config_dir);
    if !id_shaped(id) || !all.iter().any(|p| p.id == id) {
        return Err(NOT_ADDED.into());
    }
    if let Some(v) = vault_for(config_dir) {
        v.delete(id).map_err(|_| {
            format!("The keyring isn't available, so {id} wasn't removed. Try again when it is.")
        })?;
    }
    forget_key_cache(config_dir, id);
    forget_listing(config_dir, id);
    all.retain(|p| p.id != id);
    let saved = save_providers(config_dir, &all);
    super::online_availability::invalidate(config_dir);
    saved
}

// ---- Getting a key ------------------------------------------------------------

pub const OPENROUTER_BASE: &str = "https://openrouter.ai/api/v1";

fn host_is(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// Where a known provider hands out API keys, from its address. `None` for
/// one GrokHub doesn't know: its dashboard has the key.
pub fn key_page(base_url: &str) -> Option<&'static str> {
    let host = egress_dest(base_url);
    [
        ("openai.com", "https://platform.openai.com/api-keys"),
        (
            "anthropic.com",
            "https://console.anthropic.com/settings/keys",
        ),
        ("openrouter.ai", "https://openrouter.ai/settings/keys"),
        ("groq.com", "https://console.groq.com/keys"),
        ("mistral.ai", "https://console.mistral.ai/api-keys"),
        ("deepseek.com", "https://platform.deepseek.com/api_keys"),
    ]
    .iter()
    .find(|(domain, _)| host_is(&host, domain))
    .map(|(_, page)| *page)
}

// ---- The keyring -----------------------------------------------------------

/// Where provider keys live. `get` = `Ok(None)` when there is no entry.
pub trait KeyVault: Send + Sync {
    fn get(&self, id: &str) -> Result<Option<Zeroizing<String>>, String>;
    fn set(&self, id: &str, key: &str) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}

/// The OS keyring through `keyring` 4: Secret Service, Windows Credential Manager, Keychain.
pub struct OsKeyVault;

fn keyvault_message(err: keyring::Error) -> String {
    err.to_string()
}

fn keyvault_backend() -> crate::keyring_blob::OsBackend {
    crate::keyring_blob::OsBackend::new(KEY_SERVICE, keyvault_message)
}

impl KeyVault for OsKeyVault {
    fn get(&self, id: &str) -> Result<Option<Zeroizing<String>>, String> {
        Ok(crate::keyring_blob::get(&keyvault_backend(), id)?.map(Zeroizing::new))
    }

    fn set(&self, id: &str, key: &str) -> Result<(), String> {
        crate::keyring_blob::set(&keyvault_backend(), id, key)
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        crate::keyring_blob::delete(&keyvault_backend(), id)
    }
}

/// In-memory vault for tests. Never touches the OS.
#[derive(Default)]
pub struct MemoryVault(Mutex<BTreeMap<String, String>>);

impl KeyVault for MemoryVault {
    fn get(&self, id: &str) -> Result<Option<Zeroizing<String>>, String> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .map(Zeroizing::new))
    }

    fn set(&self, id: &str, key: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), key.to_string());
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        Ok(())
    }
}

pub(super) type VaultSlot = Option<Arc<dyn KeyVault>>;
static DEFAULT_VAULT: Mutex<VaultSlot> = Mutex::new(None);
static VAULTS: Mutex<Vec<(PathBuf, Arc<dyn KeyVault>)>> = Mutex::new(Vec::new());
/// Whether a key is there, per (config dir, provider), so routing doesn't ask the keyring every call.
static HAS_KEY: Mutex<BTreeMap<(PathBuf, String), KeyKnown>> = Mutex::new(BTreeMap::new());

/// How long a keyring that could not be read is left alone before it is asked
/// again. Routing asks on every call and the cabin's Settings on every repaint.
pub const KEY_RETRY: Duration = Duration::from_secs(5);

/// What is known about one provider's key.
#[derive(Clone, Copy)]
enum KeyKnown {
    /// The keyring answered: a key is saved, or none is.
    Answered(bool),
    /// No keyring yet, or it could not be read (locked, not started). That is
    /// not an answer, so it is asked again from this moment on.
    AskAgainAt(Instant),
}

/// `grokhub` calls this once at start. Until then (and in tests) there is no
/// vault: no key reads as present and nothing can be saved.
pub fn use_os_vault() {
    // Calling it again keeps the vault and what it already answered.
    if DEFAULT_VAULT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
    {
        return;
    }
    use_default_vault(Some(Arc::new(OsKeyVault)));
}

/// The vault every config dir without one of its own uses. What the vault
/// before it answered is forgotten.
pub(super) fn use_default_vault(vault: VaultSlot) {
    *DEFAULT_VAULT.lock().unwrap_or_else(|e| e.into_inner()) = vault;
    HAS_KEY.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Use `vault` for this config dir only (tests).
pub fn use_vault_for(config_dir: &Path, vault: Arc<dyn KeyVault>) {
    let mut v = VAULTS.lock().unwrap_or_else(|e| e.into_inner());
    v.retain(|(d, _)| d != config_dir);
    v.push((config_dir.to_path_buf(), vault));
    HAS_KEY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(d, _), _| d != config_dir);
}

fn vault_for(config_dir: &Path) -> Option<Arc<dyn KeyVault>> {
    let over = VAULTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(d, _)| d == config_dir)
        .map(|(_, v)| v.clone());
    over.or_else(|| {
        DEFAULT_VAULT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    })
}

/// A key under its own keyring account (not a provider's), such as the Brave
/// Search key. A blank stored value reads as none.
pub fn named_key(config_dir: &Path, key: NamedKey) -> Result<Option<Zeroizing<String>>, String> {
    let vault = vault_for(config_dir).ok_or_else(|| KEYRING_OFF.to_string())?;
    Ok(vault.get(key.account())?.filter(|k| !k.trim().is_empty()))
}

/// Save a key under its own keyring account; empty (after trimming) deletes it.
pub fn set_named_key(config_dir: &Path, key: NamedKey, value: &str) -> Result<(), String> {
    let vault = vault_for(config_dir).ok_or_else(|| KEYRING_OFF.to_string())?;
    let account = key.account();
    let value = value.trim();
    let done = if value.is_empty() {
        vault.delete(account)
    } else {
        vault.set(account, value)
    };
    forget_key_cache(config_dir, account);
    done.map_err(|_| KEYRING_OFF.to_string())
}

fn forget_key_cache(config_dir: &Path, id: &str) {
    HAS_KEY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(config_dir.to_path_buf(), id.to_string()));
}

/// The key the keyring holds for `id`. `Err` when there is no keyring yet or
/// it could not be read, which says nothing about whether a key is saved.
fn read_key(config_dir: &Path, id: &str) -> Result<Option<Zeroizing<String>>, ()> {
    let _lap = crate::timing::lap("route:provider_key_read");
    let found = vault_for(config_dir).ok_or(())?.get(id).map_err(|_| ())?;
    Ok(found.filter(|k| !k.trim().is_empty()))
}

pub(super) fn key(config_dir: &Path, id: &str) -> Option<Zeroizing<String>> {
    read_key(config_dir, id).ok().flatten()
}

/// A key for this provider is in the keyring. Only an answer the keyring gave
/// is remembered for good: with no keyring yet, or one that could not be read
/// (locked, not started), this is `false` for now and the keyring is asked
/// again after [`KEY_RETRY`].
pub fn has_key(config_dir: &Path, id: &str) -> bool {
    has_key_at(config_dir, id, Instant::now())
}

/// [`has_key`] at `now`.
pub(super) fn has_key_at(config_dir: &Path, id: &str, now: Instant) -> bool {
    let slot = (config_dir.to_path_buf(), id.to_string());
    let known = HAS_KEY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&slot)
        .copied();
    match known {
        Some(KeyKnown::Answered(have)) => return have,
        Some(KeyKnown::AskAgainAt(at)) if now < at => return false,
        _ => {}
    }
    let began = Instant::now();
    let known = match read_key(config_dir, id) {
        Ok(found) => KeyKnown::Answered(found.is_some()),
        // A keyring that took long to fail is left alone for longer.
        Err(()) => KeyKnown::AskAgainAt(now + KEY_RETRY.max(began.elapsed() * 10)),
    };
    HAS_KEY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(slot, known);
    matches!(known, KeyKnown::Answered(true))
}

// ---- What the router may use -------------------------------------------------

/// The data classes a call carries.
pub fn call_data(sensitive: bool) -> &'static [DataClass] {
    if sensitive {
        CALL_DATA_SENSITIVE
    } else {
        CALL_DATA
    }
}

/// Provider ids a call carrying `data` may route to right now: a key in the
/// keyring **and** an active destination grant covering every class in
/// `data`. A locked ledger allows none.
pub fn usable(config_dir: &Path, data: &[DataClass]) -> Vec<String> {
    let _lap = crate::timing::lap("route:providers_usable");
    let all = load_providers(config_dir);
    if all.is_empty() {
        return Vec::new();
    }
    let ledger = ConsentLedger::load(config_dir);
    if ledger.locked().is_some() {
        return Vec::new();
    }
    all.into_iter()
        .filter(|p| {
            ledger.destination_grant(&p.dest(), data).is_some() && has_key(config_dir, &p.id)
        })
        .map(|p| p.id)
        .collect()
}

/// How a provider reads in Settings: what's missing before Auto may use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderState {
    /// The key is gone from the keyring.
    NoKey,
    /// Key saved, destination not allowed.
    NotAllowed,
    /// Key and grant: its models can be picked.
    Ready,
}

impl ProviderState {
    pub fn tag(self) -> &'static str {
        match self {
            Self::NoKey => "No key",
            Self::NotAllowed => "Not allowed yet",
            Self::Ready => "Allowed",
        }
    }
}

pub fn provider_state(config_dir: &Path, ledger: &ConsentLedger, p: &Provider) -> ProviderState {
    if !has_key(config_dir, &p.id) {
        ProviderState::NoKey
    } else if ledger.destination_grant(&p.dest(), CALL_DATA).is_none() {
        ProviderState::NotAllowed
    } else {
        ProviderState::Ready
    }
}

// ---- The wire ----------------------------------------------------------------

/// One HTTP answer: status, body (capped) and the reply's headers
/// (names lowercased; the quota ledger reads Anthropic's rate limits
/// from them). Fakes answer with no headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

/// A streaming answer in flight: status and headers up front, the body
/// still arriving on `reader`. The caller reads it as it comes (a
/// server-sent event stream) or, on an error status, reads it whole as
/// the error body.
pub struct HttpStream {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub reader: Box<dyn Read + Send>,
}

/// How provider requests leave. Tests use a counting fake: zero network.
pub trait ProviderTransport: Send + Sync {
    fn get(&self, url: &str, headers: &[(String, String)]) -> Result<HttpReply, String>;
    /// `get` that gives up after `limit`. Fakes that never block can keep
    /// this default.
    fn get_within(
        &self,
        url: &str,
        headers: &[(String, String)],
        limit: Duration,
    ) -> Result<HttpReply, String> {
        let _ = limit;
        self.get(url, headers)
    }
    fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &str,
    ) -> Result<HttpReply, String>;
    /// `post` that gives up after `limit` (the request's `call_timeout`).
    /// Fakes that never block can keep this default.
    fn post_within(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &str,
        limit: Option<Duration>,
    ) -> Result<HttpReply, String> {
        let _ = limit;
        self.post(url, headers, body)
    }
    /// `post` whose body the caller reads as it arrives. The default
    /// waits for the whole reply and hands it over at once, which is
    /// what fakes do; the real wire streams.
    fn post_streamed(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &str,
        limit: Option<Duration>,
    ) -> Result<HttpStream, String> {
        let r = self.post_within(url, headers, body, limit)?;
        Ok(HttpStream {
            status: r.status,
            headers: r.headers,
            reader: Box::new(std::io::Cursor::new(r.body.into_bytes())),
        })
    }
}

/// The real wire. Every call reaches it only after [`guard_provider`].
pub struct UreqTransport;

fn agent() -> nyx_core::http::Agent {
    // No env proxy: HTTP(S)_PROXY would dial the proxy and skip public_only_resolve
    // on the target (same as web_fetch / Pulse). `public_only` never reads it.
    nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(20),
        overall: Some(Duration::from_secs(600)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    })
}

/// A raw answer with its connectivity noted, the way every provider
/// request reports back; the caller decides how much of the body to read.
fn noted(
    r: Result<nyx_core::http::Response, nyx_core::http::Error>,
) -> Result<nyx_core::http::Response, String> {
    match r {
        Ok(resp) if resp.status() < 400 => {
            nyx_core::connectivity::note_global_transport_success(nyx_core::now_ms());
            Ok(resp)
        }
        Ok(resp) => {
            nyx_core::connectivity::note_global_transport_hint(
                nyx_core::connectivity::classify_http_status(resp.status()),
                nyx_core::now_ms(),
            );
            Ok(resp)
        }
        Err(err) => {
            super::connectivity::note_http_transport(&err);
            Err(err.to_string())
        }
    }
}

/// Every request is sent with `any_status`, so a 4xx/5xx comes back as an answer.
fn reply(r: Result<nyx_core::http::Response, nyx_core::http::Error>) -> Result<HttpReply, String> {
    let resp = noted(r)?;
    let status = resp.status();
    let headers = resp.headers();
    let mut body = String::new();
    resp.into_reader()
        .take(BODY_CAP)
        .read_to_string(&mut body)
        .map_err(|e| e.to_string())?;
    Ok(HttpReply {
        status,
        body,
        headers,
    })
}

impl ProviderTransport for UreqTransport {
    fn get(&self, url: &str, headers: &[(String, String)]) -> Result<HttpReply, String> {
        let mut req = agent().get(url).any_status();
        for (k, v) in headers {
            req = req.header(k, v);
        }
        reply(req.call())
    }

    fn get_within(
        &self,
        url: &str,
        headers: &[(String, String)],
        limit: Duration,
    ) -> Result<HttpReply, String> {
        let mut req = agent().get(url).any_status().timeout(limit);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        reply(req.call())
    }

    fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &str,
    ) -> Result<HttpReply, String> {
        self.post_within(url, headers, body, None)
    }

    fn post_within(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &str,
        limit: Option<Duration>,
    ) -> Result<HttpReply, String> {
        let mut req = agent().post(url).any_status();
        if let Some(limit) = limit {
            req = req.timeout(limit);
        }
        for (k, v) in headers {
            req = req.header(k, v);
        }
        reply(req.send_string(body))
    }

    fn post_streamed(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &str,
        limit: Option<Duration>,
    ) -> Result<HttpStream, String> {
        let mut req = agent().post(url).any_status();
        if let Some(limit) = limit {
            req = req.timeout(limit);
        }
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let resp = noted(req.send_string(body))?;
        Ok(HttpStream {
            status: resp.status(),
            headers: resp.headers(),
            reader: resp.into_reader(),
        })
    }
}

/// Test builds never reach the network: with no fake set, every request fails here.
struct NoNetwork;

impl ProviderTransport for NoNetwork {
    fn get(&self, _: &str, _: &[(String, String)]) -> Result<HttpReply, String> {
        Err("no network in tests".into())
    }

    fn post(&self, _: &str, _: &[(String, String)], _: &str) -> Result<HttpReply, String> {
        Err("no network in tests".into())
    }
}

static TRANSPORTS: Mutex<Vec<(PathBuf, Arc<dyn ProviderTransport>)>> = Mutex::new(Vec::new());

/// Use `t` for this config dir only (tests).
pub fn use_transport_for(config_dir: &Path, t: Arc<dyn ProviderTransport>) {
    let mut all = TRANSPORTS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(d, _)| d != config_dir);
    all.push((config_dir.to_path_buf(), t));
}

pub(super) fn transport_for(config_dir: &Path) -> Arc<dyn ProviderTransport> {
    let over = TRANSPORTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(d, _)| d == config_dir)
        .map(|(_, t)| t.clone());
    match over {
        Some(t) => t,
        None if cfg!(test) => Arc::new(NoNetwork),
        None => Arc::new(UreqTransport),
    }
}

// ---- The model list ----------------------------------------------------------

/// A provider's `/models`, read only while its key and a grant for its
/// destination exist. The request carries no user data but still goes through
/// [`guard_provider`] (one egress line), so nothing reaches a provider you
/// haven't allowed. Rows are `<provider>/<model>`, cost class `new_provider`.
pub struct ProviderSource {
    pub config_dir: PathBuf,
    pub provider: Provider,
}

/// Anthropic's cache write, which [`Usage`] has no field for: the tokens
/// written (`usage.cache_creation_input_tokens`, priced by the quota spend
/// ledger) and whether any went to the 1 hour cache
/// (`usage.cache_creation.ephemeral_1h_input_tokens`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct CacheWrite {
    tokens: u64,
    one_hour: bool,
}

impl CacheWrite {
    /// Fold one `usage` object in; a field it lacks keeps what came before.
    fn read(&mut self, u: &Value) {
        if let Some(n) = u["cache_creation_input_tokens"].as_u64() {
            self.tokens = n;
        }
        if let Some(n) = u["cache_creation"]["ephemeral_1h_input_tokens"].as_u64() {
            self.one_hour = n > 0;
        }
    }
}

fn anthropic_cache_write(body: &str) -> CacheWrite {
    let mut w = CacheWrite::default();
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        w.read(&v["usage"]);
    }
    w
}

/// One source per provider you added.
pub fn sources(config_dir: &Path) -> Vec<ProviderSource> {
    load_providers(config_dir)
        .into_iter()
        .map(|provider| ProviderSource {
            config_dir: config_dir.to_path_buf(),
            provider,
        })
        .collect()
}

/// OpenRouter's model list is read at most once a day: the registry refreshes
/// every few hours and on every sign-in or listing change, and the other
/// refreshes reuse the day's list, which sends nothing.
pub const LISTING_MAX_AGE_MS: u64 = DAY_MS;

/// OpenRouter's own effort levels for its unified `reasoning.effort`: every
/// model whose listing names `reasoning` takes them, and OpenRouter maps each
/// onto that model's own setting.
pub const OPENROUTER_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh"];

/// `{config}/models/listing-<provider>.json`: the day's model list (no key, no user data).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ListingCache {
    fetched_ms: u64,
    base_url: String,
    models: Vec<ModelMeta>,
}

fn listing_path(config_dir: &Path, id: &str) -> PathBuf {
    models_dir(config_dir).join(format!("listing-{id}.json"))
}

fn forget_listing(config_dir: &Path, id: &str) {
    let _ = std::fs::remove_file(listing_path(config_dir, id));
}

/// The day's list for `p`, while it is under [`LISTING_MAX_AGE_MS`] old and
/// your grant for the destination still stands.
fn day_listing(config_dir: &Path, p: &Provider, now_ms: u64) -> Option<Vec<ModelMeta>> {
    let c = read_json::<ListingCache>(&listing_path(config_dir, &p.id))?;
    let ledger = ConsentLedger::load(config_dir);
    (c.base_url == p.base_url
        && c.fetched_ms <= now_ms
        && now_ms - c.fetched_ms < LISTING_MAX_AGE_MS
        && ledger.locked().is_none()
        && ledger.destination_grant(&p.dest(), &[]).is_some())
    .then_some(c.models)
}

/// An OpenRouter model whose listing names `reasoning` and no effort list of
/// its own takes OpenRouter's unified levels.
pub fn openrouter_efforts(rows: &mut [ModelMeta]) {
    for m in rows.iter_mut() {
        if m.reasoning == Some(true) && m.efforts.is_none() {
            m.efforts = Some(OPENROUTER_EFFORTS.iter().map(|e| e.to_string()).collect());
        }
    }
}

impl ProviderSource {
    /// [`CatalogSource::fetch`] as of `now_ms`: OpenRouter's list comes from
    /// the day's copy when there is one ([`LISTING_MAX_AGE_MS`]).
    pub fn fetch_at(&self, now_ms: u64) -> Result<Listing, String> {
        let p = &self.provider;
        let key = key(&self.config_dir, &p.id).ok_or_else(|| format!("{}: no key", p.id))?;
        let daily = p.is_openrouter();
        if let Some(rows) = daily
            .then(|| day_listing(&self.config_dir, p, now_ms))
            .flatten()
        {
            return Ok(Listing::new(self.kind(), rows));
        }
        let url = p.models_url();
        if let GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } =
            guard_provider(&self.config_dir, &EgressReq::new(&url, &[]))
        {
            return Err(format!("{}: {reason}", p.id));
        }
        let r = transport_for(&self.config_dir).get(&url, &p.headers(&key))?;
        if !(200..300).contains(&r.status) {
            return Err(format!("{}: HTTP {}", p.id, r.status));
        }
        let rows = if daily {
            keep_listing(&self.config_dir, p, &r.body, now_ms)?
        } else {
            match p.kind {
                ProviderKind::OpenAiCompatible => parse_openai_compatible_catalog(&p.id, &r.body)?,
                ProviderKind::Anthropic => parse_anthropic_catalog(&p.id, &r.body)?,
            }
        };
        Ok(Listing::new(self.kind(), rows))
    }
}

/// OpenRouter's `/models` answer as the day's list, kept for the next read.
pub(super) fn keep_listing(
    config_dir: &Path,
    p: &Provider,
    body: &str,
    now_ms: u64,
) -> Result<Vec<ModelMeta>, String> {
    let mut rows = parse_openai_compatible_catalog(&p.id, body)?;
    openrouter_efforts(&mut rows);
    let _ = write_json(
        &listing_path(config_dir, &p.id),
        &ListingCache {
            fetched_ms: now_ms,
            base_url: p.base_url.clone(),
            models: rows.clone(),
        },
    );
    Ok(rows)
}

impl CatalogSource for ProviderSource {
    fn kind(&self) -> SourceKind {
        self.provider.kind.source_kind()
    }

    fn fetch(&self) -> Result<Listing, String> {
        self.fetch_at(nyx_core::now_ms())
    }
}

// ---- Which provider models Auto picks ----------------------------------------

/// What a step needs from a provider model Auto picks itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickNeed {
    /// An agent lane: the model must take `tools`.
    pub tools: bool,
    /// A reasoning lane: the model must take `reasoning` and an effort.
    pub reasoning: bool,
    pub ctx_tokens: u64,
}

/// Whether a provider model takes a reasoning effort: what its listing's
/// `supported_parameters` say when it lists them, else any model not named
/// non-reasoning; and an effort list it names must hold a real effort.
pub fn takes_reasoning(id: &str, meta: &ModelMeta) -> bool {
    meta.reasoning
        .unwrap_or_else(|| !id.to_ascii_lowercase().contains("non-reasoning"))
        && meta
            .efforts
            .as_ref()
            .is_none_or(|e| e.iter().any(|x| x != "none"))
}

/// A provider model Auto may pick for a step needing `need`: one model, never
/// OpenRouter's own router (`openrouter/auto` and the like picks any model at
/// any price), not dated for retirement, no utility model, answering in text,
/// its listed output price at this prompt's size (a long-context step
/// included) under your ceiling, taking tools and reasoning
/// when the lane needs them, and a window that holds the prompt.
pub fn auto_pickable(id: &str, meta: &ModelMeta, need: &PickNeed) -> bool {
    let wire = split_provider_model(id).map_or(id, |(_, m)| m);
    !is_openrouter_router(wire)
        && !super::is_multi_agent(id)
        && meta.deprecated != Some(true)
        && meta
            .card
            .gone_since
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
        && !super::policy::utility_model(id)
        && meta
            .output_modalities
            .as_ref()
            .is_none_or(|o| o.iter().any(|x| x == "text"))
        && meta.prices.completion_at(need.ctx_tokens).is_some()
        && (!need.tools || meta.tool_calling != Some(false))
        && (!need.reasoning || takes_reasoning(id, meta))
        && meta.context_length.is_none_or(|c| need.ctx_tokens <= c)
}

/// The backup for OpenRouter's `models` list: the next best model on the
/// primary's provider from the same filter ([`auto_pickable`] and the step's
/// fit), ranked as the router ranks. `None` when there is none.
pub fn openrouter_backup(
    reg: &Registry,
    profiles: &BTreeMap<String, ModelProfile>,
    table: &super::table::RoutingTable,
    bench: &super::user_bench::UserBench,
    or_quota: &nyx_core::model_registry::quota::OpenRouterQuota,
    class: &str,
    primary: &str,
    need: &PickNeed,
    fit: super::policy::Fit,
    now_ms: u64,
) -> Option<String> {
    let (pid, _) = split_provider_model(primary)?;
    let pool: Vec<&str> = reg
        .models
        .iter()
        .filter(|(id, r)| {
            id.as_str() != primary
                && split_provider_model(id).is_some_and(|(p, _)| p == pid)
                && super::policy::is_new_provider(reg, id)
                && !r.probation_failed()
                && !bench.matches_model(id)
                && or_quota.permits(is_free_model(id))
                // OpenRouter bills the model that answers: a free pick's
                // backup is free too.
                && (is_free_model(id) || !is_free_model(primary))
                && super::policy::fits_any_cost(reg, profiles, id, fit, now_ms)
                && auto_pickable(id, &r.meta, need)
        })
        .map(|(id, _)| id.as_str())
        .collect();
    super::policy::rank(class, &pool, table, reg, primary, need.ctx_tokens)
        .into_iter()
        .next()
}

// ---- Request bodies ----------------------------------------------------------

fn texts(content: &[ContentPart]) -> String {
    content
        .iter()
        .filter_map(|c| match c {
            ContentPart::InputText(t) => Some(t.as_str()),
            ContentPart::InputImage(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn has_image(content: &[ContentPart]) -> bool {
    content
        .iter()
        .any(|c| matches!(c, ContentPart::InputImage(_)))
}

/// A Responses function tool (`{"type":"function","name",…}`) as its name,
/// description and schema. Hosted tools (web search) don't map and are dropped.
fn function_tool(t: &Value) -> Option<(String, String, Value)> {
    if t["type"].as_str() != Some("function") {
        return None;
    }
    let f = if t.get("function").is_some() {
        &t["function"]
    } else {
        t
    };
    let name = f["name"].as_str()?.to_string();
    let desc = f["description"].as_str().unwrap_or("").to_string();
    let params = f
        .get("parameters")
        .cloned()
        .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
    Some((name, desc, params))
}

/// OpenAI-compatible `/chat/completions`. Effort is `reasoning.effort`.
pub fn openai_body(model: &str, effort: Option<&str>, req: &ResponsesRequest) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    // This model's own reasoning details, waiting for the assistant turn they
    // belong to: OpenRouter wants them back on it so a tool step keeps its working.
    let mut details: Option<Value> = None;
    for item in &req.input {
        let before = messages.len();
        match item {
            InputItem::Message { role, content } => {
                let role = if matches!(role.as_str(), "system" | "developer") {
                    "system"
                } else {
                    role.as_str()
                };
                let content = if has_image(content) {
                    Value::Array(
                        content
                            .iter()
                            .map(|c| match c {
                                ContentPart::InputText(t) => json!({"type": "text", "text": t}),
                                ContentPart::InputImage(u) => {
                                    json!({"type": "image_url", "image_url": {"url": u}})
                                }
                            })
                            .collect(),
                    )
                } else {
                    Value::String(texts(content))
                };
                messages.push(json!({"role": role, "content": content}));
            }
            InputItem::FunctionCall {
                call_id,
                name,
                arguments,
            } => {
                let call = json!({"id": call_id, "type": "function", "function": {"name": name, "arguments": arguments}});
                match messages.last_mut() {
                    Some(m) if m["role"] == "assistant" => {
                        if let Some(calls) = m.get_mut("tool_calls").and_then(Value::as_array_mut) {
                            calls.push(call);
                        } else {
                            m["tool_calls"] = json!([call]);
                        }
                    }
                    _ => messages.push(
                        json!({"role": "assistant", "content": Value::Null, "tool_calls": [call]}),
                    ),
                }
            }
            InputItem::FunctionCallOutput { call_id, output } => {
                messages.push(json!({"role": "tool", "tool_call_id": call_id, "content": output}));
            }
            // xAI's sealed compaction: its plain-text digest stands in, when it has one.
            InputItem::ServerCompaction { digest, .. } => {
                if let Some(text) = crate::compact::fallback_digest_message(digest) {
                    messages.push(json!({"role": "user", "content": text}));
                }
            }
            // xAI's sealed reasoning only xAI can read; a provider's goes back
            // to the model that wrote it.
            InputItem::Reasoning { .. } => {
                if let Some(d) = item.reasoning_details(model) {
                    details = Some(d);
                }
            }
        }
        if let Some(m) = messages[before..]
            .iter_mut()
            .find(|m| m["role"] == "assistant")
        {
            if let Some(d) = details.take() {
                m["reasoning_details"] = d;
            }
        }
    }
    let mut body = json!({"model": model, "stream": false, "messages": messages});
    let tools: Vec<Value> = req
        .tools
        .iter()
        .filter_map(function_tool)
        .map(|(name, description, parameters)| json!({"type": "function", "function": {"name": name, "description": description, "parameters": parameters}}))
        .collect();
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(e) = effort
        .map(str::trim)
        .filter(|e| !e.is_empty() && *e != "none")
    {
        body["reasoning"] = json!({"effort": e});
    }
    body
}

fn anthropic_image(url: &str) -> Value {
    // `data:image/png;base64,…` goes inline; anything else by URL.
    if let Some((head, data)) = url
        .strip_prefix("data:")
        .and_then(|r| r.split_once(";base64,"))
    {
        return json!({"type": "image", "source": {"type": "base64", "media_type": head, "data": data}});
    }
    json!({"type": "image", "source": {"type": "url", "url": url}})
}

/// Push `block` onto the last message when it has `role`, else start one.
fn push_block(messages: &mut Vec<Value>, role: &str, block: Value) {
    match messages.last_mut() {
        Some(m) if m["role"] == role => {
            if let Some(blocks) = m["content"].as_array_mut() {
                blocks.push(block);
            }
        }
        _ => messages.push(json!({"role": role, "content": [block]})),
    }
}

/// Anthropic prompt caching: this mark tells the API to cache the
/// request prefix up to the block that carries it, so a later call that
/// sends the same prefix pays the cached rate for it (the registry's
/// price table carries both rates, and the spend ledger prices reads
/// and writes apart). Marks go on the system text, the last tool and
/// the last message block: between them they cover everything a turn
/// re-sends — its instructions, its tools and the conversation so far —
/// and the message mark moves forward each turn, so each turn reads
/// back what the turns before it wrote.
fn cache_mark(block: &mut Value) {
    block["cache_control"] = json!({"type": "ephemeral"});
}

/// Anthropic `/v1/messages`. Effort is `output_config.effort`.
pub fn anthropic_body(
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    max_output: Option<u64>,
) -> Value {
    let mut system: Vec<String> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    // Anthropic wants every thinking block back, unchanged and in its place:
    // a tool result whose call lost its thinking is an error.
    let mut step = Step::default();
    let put = |messages: &mut Vec<Value>, blocks: Vec<Value>| {
        for block in blocks {
            push_block(messages, "assistant", block);
        }
    };
    for item in &req.input {
        match item {
            InputItem::Message { role, content }
                if matches!(role.as_str(), "system" | "developer") =>
            {
                system.push(texts(content))
            }
            InputItem::Message { role, content } => {
                let role = if role == "assistant" {
                    "assistant"
                } else {
                    "user"
                };
                let sealed = if role == "assistant" {
                    step.before_text()
                } else {
                    step.end()
                };
                put(&mut messages, sealed);
                for c in content {
                    let block = match c {
                        ContentPart::InputText(t) => json!({"type": "text", "text": t}),
                        ContentPart::InputImage(u) => anthropic_image(u),
                    };
                    push_block(&mut messages, role, block);
                }
            }
            InputItem::FunctionCall {
                call_id,
                name,
                arguments,
            } => {
                put(&mut messages, step.before_call());
                let input: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
                push_block(
                    &mut messages,
                    "assistant",
                    json!({"type": "tool_use", "id": anthropic_id(call_id), "name": name, "input": input}),
                );
            }
            InputItem::FunctionCallOutput { call_id, output } => {
                put(&mut messages, step.end());
                push_block(
                    &mut messages,
                    "user",
                    json!({"type": "tool_result", "tool_use_id": anthropic_id(call_id), "content": output}),
                );
            }
            // xAI's sealed compaction: its plain-text digest stands in, when it has one.
            InputItem::ServerCompaction { digest, .. } => {
                if let Some(text) = crate::compact::fallback_digest_message(digest) {
                    push_block(&mut messages, "user", json!({"type": "text", "text": text}));
                }
            }
            // Every Claude model takes another one's blocks and skips those it
            // can't read. Any other provider's reasoning stays behind.
            InputItem::Reasoning { .. } => {
                if let Some((mut v, _)) = item.reasoning_of(ANTHROPIC_THINKING) {
                    let block = v["block"].take();
                    step.hold(&v, block);
                }
            }
        }
    }
    put(&mut messages, step.end());
    // A reply can't end on its thinking (one cut off before it answered).
    for m in messages.iter_mut().filter(|m| m["role"] == "assistant") {
        if let Some(blocks) = m["content"].as_array_mut() {
            while blocks.last().is_some_and(is_thinking_block) {
                blocks.pop();
            }
        }
    }
    messages.retain(|m| m["content"].as_array().is_none_or(|b| !b.is_empty()));
    let thinks = always_thinks(model);
    // Reasoning off on a model that always thinks goes as Low effort,
    // the fastest it allows, never as a request it would refuse.
    let effort = match effort.map(str::trim).filter(|e| !e.is_empty()) {
        Some("none" | "minimal") if thinks => Some("low"),
        Some("none") => None,
        e => e,
    };
    let cap = if thinks || (effort.is_some() && claude_version(model) >= Some((3, 7))) {
        ANTHROPIC_THINKING_MAX_TOKENS
    } else {
        ANTHROPIC_MAX_TOKENS
    };
    let max_tokens = max_output
        .filter(|m| *m > 0)
        .map(|m| m.min(cap))
        .unwrap_or(cap);
    let mut body = json!({"model": model, "max_tokens": max_tokens, "messages": messages});
    if !system.is_empty() {
        // Blocks, not a plain string, so the system text carries a
        // cache mark (see [`cache_mark`]).
        let mut block = json!({"type": "text", "text": system.join("\n\n")});
        cache_mark(&mut block);
        body["system"] = Value::Array(vec![block]);
    }
    let mut tools: Vec<Value> = req
        .tools
        .iter()
        .filter_map(function_tool)
        .map(|(name, description, schema)| json!({"name": name, "description": description, "input_schema": schema}))
        .collect();
    if let Some(last) = tools.last_mut() {
        cache_mark(last);
        body["tools"] = Value::Array(tools);
    }
    if let Some(block) = body["messages"]
        .as_array_mut()
        .and_then(|ms| ms.last_mut())
        .and_then(|m| m["content"].as_array_mut())
        .and_then(|blocks| blocks.last_mut())
    {
        cache_mark(block);
    }
    ask_for_thinking(&mut body, model, effort);
    if let Some(e) = effort.filter(|_| takes_effort(model)) {
        body["output_config"] = json!({"effort": e});
    }
    body
}

/// A call id as Anthropic takes one: letters, digits, `_` and `-` only. Another
/// provider's can hold more.
fn anthropic_id(id: &str) -> String {
    id.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_")
}

/// Whether a Claude model takes `output_config.effort`. Before 4.6 only Opus
/// 4.5 does; the others refuse a request that has it.
fn takes_effort(model: &str) -> bool {
    claude_version(model)
        .is_none_or(|v| v >= (4, 6) || (v == (4, 5) && model.to_ascii_lowercase().contains("opus")))
}

/// Turn thinking on in an Anthropic `body`, in the form its model takes
/// ([`anthropic_thinking`]).
fn ask_for_thinking(body: &mut Value, model: &str, effort: Option<&str>) {
    let max_tokens = body["max_tokens"].as_u64().unwrap_or(0);
    if let Some(thinking) = anthropic_thinking(model, effort, max_tokens) {
        // With a budget, a tool step under way must have opened with thinking:
        // one another model began can't be finished with it on.
        let open_step = body["messages"]
            .as_array()
            .and_then(|ms| match ms.as_slice() {
                [.., asked, results] if results["content"][0]["type"] == "tool_result" => {
                    Some(asked)
                }
                _ => None,
            });
        let adaptive = thinking["type"] == "adaptive";
        if adaptive || open_step.is_none_or(|m| is_thinking_block(&m["content"][0])) {
            body["thinking"] = thinking;
        }
    }
}

/// A `thinking` or `redacted_thinking` content block.
fn is_thinking_block(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking")
    )
}

/// The request body a provider gets for this call (`model` is the provider's own id).
pub fn request_body(
    kind: ProviderKind,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    max_output: Option<u64>,
) -> Value {
    match kind {
        ProviderKind::OpenAiCompatible => openai_body(model, effort, req),
        ProviderKind::Anthropic => anthropic_body(model, effort, req, max_output),
    }
}

/// OpenAI Responses API (`/v1/responses`) request body with native `web_search` enabled.
///
/// `hosted`: OpenAI searches the web itself, in place of the app's `web_search`.
/// `account` is who seals reasoning for this chat ([`InputItem::reasoning_of`]):
/// only the account that sealed an item can read it back.
pub fn openai_responses_body(
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    hosted: bool,
    account: &str,
) -> Value {
    let mut input: Vec<Value> = Vec::new();
    // OpenAI refuses a reasoning item with nothing after it, so each waits for
    // the words or the call it led to.
    let mut sealed: Vec<Value> = Vec::new();
    for item in &req.input {
        match item {
            InputItem::Message { role, content } => {
                if role == "assistant" {
                    input.append(&mut sealed);
                } else {
                    sealed.clear();
                }
                let wire_content = if has_image(content) {
                    Value::Array(
                        content
                            .iter()
                            .map(|c| match c {
                                ContentPart::InputText(t) => {
                                    json!({"type": "input_text", "text": t})
                                }
                                ContentPart::InputImage(u) => {
                                    json!({"type": "input_image", "image_url": u})
                                }
                            })
                            .collect(),
                    )
                } else {
                    Value::String(texts(content))
                };
                input.push(json!({"type": "message", "role": role, "content": wire_content}));
            }
            InputItem::FunctionCall {
                call_id,
                name,
                arguments,
            } => {
                input.append(&mut sealed);
                input.push(json!({
                    "type": "function_call",
                    "call_id": call_id,
                    "name": name,
                    "arguments": arguments,
                }));
            }
            InputItem::FunctionCallOutput { call_id, output } => {
                sealed.clear();
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": output,
                }));
            }
            InputItem::ServerCompaction { digest, .. } => {
                if let Some(text) = crate::compact::fallback_digest_message(digest) {
                    input.push(json!({"type": "message", "role": "user", "content": text}));
                }
            }
            InputItem::Reasoning { .. } => {
                let own = item
                    .reasoning_of("reasoning")
                    .filter(|(_, wrote)| wrote.eq_ignore_ascii_case(account.trim()));
                if let Some((v, _)) = own {
                    // Without its id: an id is looked up on OpenAI's side,
                    // while the sealed content needs nothing kept there.
                    sealed.push(json!({
                        "type": "reasoning",
                        "summary": v["summary"].as_array().cloned().unwrap_or_default(),
                        "encrypted_content": v["encrypted_content"],
                    }));
                }
            }
        }
    }
    let mut tools: Vec<Value> = req
        .tools
        .iter()
        .filter(|t| !(hosted && crate::tools::search_route::is_function_web_search(t)))
        .filter_map(function_tool)
        .map(|(name, description, parameters)| {
            json!({
                "type": "function",
                "name": name,
                "description": description,
                "parameters": parameters,
            })
        })
        .collect();
    if hosted {
        tools.push(json!({"type": "web_search"}));
    }
    let mut body = json!({
        "model": model,
        "stream": false,
        "store": false,
        "input": input,
    });
    if !tools.is_empty() {
        let has_function = tools.iter().any(|t| t["type"] == "function");
        body["tools"] = Value::Array(tools);
        if has_function {
            body["parallel_tool_calls"] = json!(true);
        }
    }
    if let Some(e) = effort
        .map(str::trim)
        .filter(|e| !e.is_empty() && *e != "none")
    {
        body["reasoning"] = json!({"effort": e});
    }
    // Only a reasoning model takes these; any other refuses the request.
    if openai_reasons(model) {
        body["reasoning"]["summary"] = json!("auto");
        body["include"] = json!(["reasoning.encrypted_content"]);
    }
    body
}

/// An OpenAI model that reasons: the o series, and GPT-5 on except its
/// `-chat` models.
fn openai_reasons(model: &str) -> bool {
    let id = model.trim().to_ascii_lowercase();
    let number = |rest: &str| {
        let digits = rest.split(|c: char| !c.is_ascii_digit()).next();
        digits.and_then(|d| d.parse::<u64>().ok())
    };
    let gpt = id.strip_prefix("gpt-").and_then(number);
    let o_series = id.strip_prefix('o').and_then(number);
    (gpt >= Some(5) && !id.contains("-chat")) || o_series.is_some()
}

/// Google Gemini `generateContent` body. `hosted`: Google searches the web
/// itself (`google_search`), in place of the app's `web_search`.
pub fn gemini_body(model: &str, req: &ResponsesRequest, hosted: bool) -> Value {
    // Gemini 3 and later refuse a step whose first call lost its signature.
    // Google's documented stand-in covers a call another model made.
    let signs = gemini_version(model) >= Some((3, 0));
    let mut step = Step::default();
    let mut system: Vec<String> = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    let push_part = |contents: &mut Vec<Value>, role: &str, part: Value| match contents.last_mut() {
        Some(m) if m["role"] == role => {
            if let Some(parts) = m["parts"].as_array_mut() {
                parts.push(part);
            }
        }
        _ => contents.push(json!({"role": role, "parts": [part]})),
    };
    for item in &req.input {
        match item {
            InputItem::Message { role, content }
                if matches!(role.as_str(), "system" | "developer") =>
            {
                let t = texts(content);
                if !t.is_empty() {
                    system.push(t);
                }
            }
            InputItem::Message { role, content } => {
                let gem_role = if role == "assistant" { "model" } else { "user" };
                if role != "assistant" {
                    step.end();
                }
                for c in content {
                    let part = match c {
                        ContentPart::InputText(t) => json!({"text": t}),
                        ContentPart::InputImage(u) => {
                            if let Some((head, data)) = u
                                .strip_prefix("data:")
                                .and_then(|r| r.split_once(";base64,"))
                            {
                                json!({"inlineData": {"mimeType": head, "data": data}})
                            } else {
                                json!({"text": format!("[image: {u}]")})
                            }
                        }
                    };
                    push_part(&mut contents, gem_role, part);
                }
            }
            InputItem::FunctionCall {
                name, arguments, ..
            } => {
                let args: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
                let first = step.calls == 0;
                let signature = step.before_call().pop();
                let mut part = json!({"functionCall": {"name": name, "args": args}});
                if let Some(signature) = signature {
                    part["thoughtSignature"] = signature;
                } else if first && signs {
                    part["thoughtSignature"] = json!(NO_SIGNATURE);
                }
                push_part(&mut contents, "model", part);
            }
            InputItem::FunctionCallOutput {
                call_id, output, ..
            } => {
                step.end();
                let called = req.input.iter().rev().find_map(|i| match i {
                    InputItem::FunctionCall {
                        call_id: c, name, ..
                    } if c == call_id => Some(name),
                    _ => None,
                });
                let name = called.unwrap_or(call_id);
                push_part(
                    &mut contents,
                    "user",
                    json!({"functionResponse": {"name": name, "response": {"output": output}}}),
                );
            }
            InputItem::ServerCompaction { digest, .. } => {
                if let Some(text) = crate::compact::fallback_digest_message(digest) {
                    push_part(&mut contents, "user", json!({"text": text}));
                }
            }
            InputItem::Reasoning { .. } => {
                let own = item
                    .reasoning_of(GEMINI_SIGNATURE)
                    .filter(|(_, wrote)| wrote.eq_ignore_ascii_case(model.trim()));
                if let Some((mut v, _)) = own {
                    let signature = v["thoughtSignature"].take();
                    step.hold(&v, signature);
                }
            }
        }
    }
    let fn_decls: Vec<Value> = req
        .tools
        .iter()
        .filter(|t| !(hosted && crate::tools::search_route::is_function_web_search(t)))
        .filter_map(function_tool)
        .map(|(name, description, parameters)| {
            json!({
                "name": name,
                "description": description,
                // `parameters` takes only a part of JSON Schema.
                "parametersJsonSchema": parameters,
            })
        })
        .collect();
    let mut tools = Vec::new();
    if hosted {
        tools.push(json!({"google_search": {}}));
    }
    if !fn_decls.is_empty() {
        tools.push(json!({"functionDeclarations": fn_decls}));
    }
    let mut body = json!({
        "contents": contents,
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if gemini_thinks(model) {
        body["generationConfig"] = json!({"thinkingConfig": {"includeThoughts": true}});
    }
    if !system.is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": system.join("\n\n")}]});
    }
    body
}

/// What Google takes in place of a call's signature.
const NO_SIGNATURE: &str = "skip_thought_signature_validator";

/// The version in a Gemini id: `gemini-2.5-flash` is (2, 5). `None` when it
/// has none (`gemini-flash-latest`).
fn gemini_version(model: &str) -> Option<(u64, u64)> {
    let id = model.trim().to_ascii_lowercase();
    let mut numbers = id
        .trim_start_matches("models/")
        .strip_prefix("gemini-")?
        .split('-')
        .next()?
        .split('.');
    let major = numbers.next()?.parse().ok()?;
    let minor = numbers.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

/// A Gemini text model that thinks (2.5 on). An older one, or one that draws
/// or speaks, refuses a request for its thoughts.
fn gemini_thinks(model: &str) -> bool {
    let id = model.trim().to_ascii_lowercase();
    id.contains("gemini-")
        && gemini_version(model).is_none_or(|v| v >= (2, 5))
        && !["-image", "-tts", "-audio", "-live"]
            .iter()
            .any(|kind| id.contains(kind))
}

/// True when `dest` documents top-level `parallel_tool_calls: true` on
/// tool-bearing requests (xAI, OpenAI). Anthropic, Gemini, local engines,
/// and unknown endpoints omit it so strict schemas never 400. OpenRouter
/// omits it too: most of its models don't list the field, and under
/// `require_parameters` that leaves no endpoint. Its default is `true`.
pub fn documents_parallel_tool_calls(dest: nyx_core::adult_guard::Dest) -> bool {
    matches!(
        dest,
        nyx_core::adult_guard::Dest::Xai | nyx_core::adult_guard::Dest::OpenAi
    )
}

/// Build the provider body for a resolved [`crate::tools::search_route::SearchRoute`].
/// Returns `(body, anthropic_web_fetch_enabled)`.
pub fn request_body_for(
    route: crate::tools::search_route::SearchRoute,
    kind: ProviderKind,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    max_output: Option<u64>,
    dest: nyx_core::adult_guard::Dest,
) -> (Value, bool) {
    use crate::tools::search_route::{
        is_function_web_fetch, strip_function_web_fetch, strip_function_web_search, SearchRoute,
    };
    let (mut body, has_fetch) = match route {
        SearchRoute::OpenAiNative | SearchRoute::OpenAiLocal => {
            let hosted = route.is_native();
            (
                openai_responses_body(model, effort, req, hosted, model),
                false,
            )
        }
        SearchRoute::GeminiNative | SearchRoute::GeminiLocal => {
            (gemini_body(model, req, route.is_native()), false)
        }
        SearchRoute::AnthropicNative => {
            let has_fetch = dest == nyx_core::adult_guard::Dest::Anthropic
                && req.tools.iter().any(is_function_web_fetch);
            let mut stripped = req.clone();
            strip_function_web_search(&mut stripped.tools);
            if has_fetch {
                strip_function_web_fetch(&mut stripped.tools);
            }
            let mut body = anthropic_body(model, effort, &stripped, max_output);
            let mut tools = body
                .get("tools")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            tools.push(json!({"type": "web_search_20250305", "name": "web_search"}));
            if has_fetch {
                tools.push(json!({"type": "web_fetch_20250910", "name": "web_fetch"}));
            }
            body["tools"] = Value::Array(tools);
            (body, has_fetch)
        }
        SearchRoute::OpenRouterNative => {
            let mut stripped = req.clone();
            strip_function_web_search(&mut stripped.tools);
            let mut body = request_body(kind, model, effort, &stripped, max_output);
            body["plugins"] = json!([{"id": "web"}]);
            (body, false)
        }
        SearchRoute::Disabled => {
            let mut stripped = req.clone();
            strip_function_web_search(&mut stripped.tools);
            strip_function_web_fetch(&mut stripped.tools);
            (
                request_body(kind, model, effort, &stripped, max_output),
                false,
            )
        }
        SearchRoute::LocalChain | SearchRoute::XaiNative { .. } => {
            (request_body(kind, model, effort, req, max_output), false)
        }
    };
    if documents_parallel_tool_calls(dest)
        && body["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|t| t["type"] == "function"))
    {
        body["parallel_tool_calls"] = json!(true);
    }
    (body, has_fetch)
}

// ---- Replies -----------------------------------------------------------------

fn u64_at(v: &Value, path: &[&str]) -> u64 {
    path.iter().fold(v, |v, k| &v[*k]).as_u64().unwrap_or(0)
}

/// The OpenAI-compatible `finish_reason` (and the Responses API's
/// `incomplete_details.reason`) for a reply the host's content filter stopped.
pub const CONTENT_FILTER: &str = "content_filter";

/// A reply the provider's content filter stopped: the model declining, the
/// same error class as Anthropic's `refusal` stop reason.
pub fn content_filter_refusal() -> ClientError {
    ClientError::Refused {
        message: "its content filter stopped the reply".into(),
    }
}

/// A `/chat/completions` answer as a turn. OpenRouter's `usage.cost` (USD)
/// becomes ticks. The reply's `model` is not read: which model or endpoint
/// answered never reaches the chat.
pub fn parse_openai_reply(body: &str) -> Result<TurnOutput, ClientError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| ClientError::Protocol(format!("provider reply: {e}")))?;
    let msg = &v["choices"][0]["message"];
    if msg.is_null() {
        return Err(ClientError::Protocol(
            "provider reply has no message".into(),
        ));
    }
    let calls = msg["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| FunctionCall {
            call_id: c["id"].as_str().unwrap_or("").to_string(),
            name: c["function"]["name"].as_str().unwrap_or("").to_string(),
            arguments: c["function"]["arguments"]
                .as_str()
                .unwrap_or("{}")
                .to_string(),
        })
        .collect();
    let u = &v["usage"];
    let thought = openai_reasoning(msg);
    // Tagged with the model that wrote them once the caller knows it ([`call_model`]).
    let reasoning_items = msg["reasoning_details"]
        .as_array()
        .filter(|d| !d.is_empty())
        .and_then(|d| InputItem::provider_reasoning(&Value::Array(d.clone()), ""))
        .into_iter()
        .collect();
    // Cut off at the output limit: the run loop holds its tool calls, and with
    // no answer text the router reads it as a spent budget (E14).
    let truncated = v["choices"][0]["finish_reason"].as_str() == Some("length");
    if v["choices"][0]["finish_reason"].as_str() == Some(CONTENT_FILTER)
        && super::refusal_retry::content_filter_retries()
    {
        return Err(content_filter_refusal());
    }
    let mut sources: Vec<String> = Vec::new();
    collect_url_annotations(&msg["annotations"], &mut sources);
    collect_citation_urls(&v["citations"], &mut sources);
    Ok(TurnOutput {
        truncated,
        truncate_reason: truncated.then(|| "max_output_tokens".to_string()),
        text: msg["content"].as_str().unwrap_or("").to_string(),
        reasoning: thought.text,
        reasoning_source: thought.source,
        reasoning_items,
        calls,
        sources,
        usage: Usage {
            input_tokens: u64_at(u, &["prompt_tokens"]),
            output_tokens: u64_at(u, &["completion_tokens"]),
            reasoning_tokens: u64_at(u, &["completion_tokens_details", "reasoning_tokens"]),
            cached_tokens: u64_at(u, &["prompt_tokens_details", "cached_tokens"]),
            cost_in_usd_ticks: u["cost"]
                .as_f64()
                .map(|c| (c * 1e10).round() as i64)
                .unwrap_or(0),
        },
        ..TurnOutput::default()
    })
}

/// The thinking on an OpenAI-shaped message or delta. OpenRouter says
/// `reasoning`; llama.cpp (`--reasoning-format deepseek`) and most other hosts
/// say `reasoning_content`; some send only the `reasoning_details` parts.
/// The parts also say whether the words are a summary.
pub(super) fn openai_reasoning(msg: &Value) -> Thought {
    let details = || msg["reasoning_details"].as_array().into_iter().flatten();
    let has = |key: &str| details().any(|d| d[key].as_str().is_some_and(|t| !t.is_empty()));
    let text = ["reasoning", "reasoning_content"]
        .iter()
        .find_map(|k| msg[*k].as_str().filter(|r| !r.is_empty()))
        .map(str::to_string)
        .unwrap_or_else(|| {
            details()
                .filter_map(|d| d["text"].as_str().or_else(|| d["summary"].as_str()))
                .collect()
        });
    if has("summary") && !has("text") {
        Thought::summary(text)
    } else {
        text.into()
    }
}

fn push_unique(list: &mut Vec<String>, item: String) {
    let trimmed = item.trim();
    if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
        list.push(trimmed.to_string());
    }
}

fn collect_url_annotations(annotations: &Value, sources: &mut Vec<String>) {
    for note in annotations.as_array().into_iter().flatten() {
        let typ = note["type"].as_str().unwrap_or("");
        let url = if typ == "url_citation" {
            note["url_citation"]["url"]
                .as_str()
                .or_else(|| note["url"].as_str())
        } else {
            note["url"].as_str()
        };
        if let Some(u) = url {
            push_unique(sources, u.to_string());
        }
    }
}

fn collect_citation_urls(citations: &Value, sources: &mut Vec<String>) {
    for c in citations.as_array().into_iter().flatten() {
        if let Some(u) = c.as_str() {
            push_unique(sources, u.to_string());
        } else if let Some(u) = c["url"].as_str() {
            push_unique(sources, u.to_string());
        }
    }
}

/// Parse an OpenAI `/v1/responses` non-streamed reply into a [`TurnOutput`].
pub fn parse_openai_responses_reply(body: &str) -> Result<TurnOutput, ClientError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| ClientError::Protocol(format!("provider reply: {e}")))?;
    let Some(output) = v["output"].as_array() else {
        return Err(ClientError::Protocol("provider reply has no output".into()));
    };
    let mut out = TurnOutput::default();
    for item in output {
        match item["type"].as_str() {
            Some("reasoning") => {
                let thought = crate::sse::reasoning_item_text(item);
                if !thought.text.is_empty() {
                    if !out.reasoning.is_empty() {
                        out.reasoning.push_str("\n\n");
                    }
                    out.think(&thought);
                }
                // Tagged with its model by the caller ([`tag_reasoning`]).
                out.reasoning_items
                    .extend(InputItem::reasoning(&item.to_string(), ""));
            }
            Some("web_search_call") => {
                out.push_search_source(crate::tools::search_route::SOURCE_OPENAI_SEARCH);
                if item["status"].as_str() == Some("failed") {
                    out.set_native_search_error("OpenAI web_search failed");
                }
            }
            Some("message") => {
                for part in item["content"].as_array().into_iter().flatten() {
                    if let Some(t) = part["text"].as_str() {
                        out.text.push_str(t);
                    }
                    collect_url_annotations(&part["annotations"], &mut out.sources);
                }
            }
            Some("function_call") => {
                let name = item["name"].as_str().unwrap_or("").to_string();
                if !name.is_empty() {
                    let arguments = match &item["arguments"] {
                        Value::String(s) => s.clone(),
                        other if !other.is_null() => other.to_string(),
                        _ => "{}".into(),
                    };
                    out.calls.push(FunctionCall {
                        call_id: item["call_id"]
                            .as_str()
                            .or_else(|| item["id"].as_str())
                            .unwrap_or("")
                            .to_string(),
                        name,
                        arguments,
                    });
                }
            }
            _ => {}
        }
    }
    if out.text.is_empty() {
        if let Some(t) = v["output_text"].as_str() {
            out.text = t.to_string();
        }
    }
    let incomplete = v["status"].as_str() == Some("incomplete");
    let reason = v["incomplete_details"]["reason"].as_str();
    if incomplete
        && reason == Some(CONTENT_FILTER)
        && super::refusal_retry::content_filter_retries()
    {
        return Err(content_filter_refusal());
    }
    if incomplete {
        out.truncated = true;
        out.truncate_reason = reason.map(str::to_string);
    }
    let u = &v["usage"];
    out.usage = Usage {
        input_tokens: u64_at(u, &["input_tokens"]),
        output_tokens: u64_at(u, &["output_tokens"]),
        reasoning_tokens: u64_at(u, &["output_tokens_details", "reasoning_tokens"]),
        cached_tokens: u64_at(u, &["input_tokens_details", "cached_tokens"]),
        ..Usage::default()
    };
    Ok(out)
}

/// Parse a Google Gemini `generateContent` JSON reply into a [`TurnOutput`].
pub fn parse_gemini_reply(body: &str) -> Result<TurnOutput, ClientError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| ClientError::Protocol(format!("provider reply: {e}")))?;
    if v["candidates"][0].is_null() {
        return Err(ClientError::Protocol(
            "provider reply has no candidates".into(),
        ));
    }
    let mut st = GeminiStream::default();
    st.event(&v, &mut |_| {})?;
    Ok(st.out)
}

/// A Gemini reply folded into a turn, whole or chunk by chunk: each chunk has
/// the reply's shape and carries only what is new.
#[derive(Default)]
struct GeminiStream {
    out: TurnOutput,
    /// A `finishReason` came: the stream ended the way it should.
    finished: bool,
    shown: bool,
    error_status: Option<(u16, String)>,
}

impl StreamFold for GeminiStream {
    fn event(&mut self, v: &Value, sink: &mut dyn FnMut(StreamEvent)) -> Result<(), ClientError> {
        if v["error"].is_object() {
            let status = v["error"]["code"]
                .as_u64()
                .and_then(|c| u16::try_from(c).ok())
                .unwrap_or(502);
            self.error_status = Some((status, v.to_string()));
            return Err(error_of(status, &v.to_string(), &[], false));
        }
        let cand = &v["candidates"][0];
        // A blocked question gets a reason and no answer.
        if let (Some(why), true) = (v["promptFeedback"]["blockReason"].as_str(), cand.is_null()) {
            return Err(if super::refusal_retry::content_filter_retries() {
                content_filter_refusal()
            } else {
                ClientError::Protocol(format!("Gemini blocked this message ({why})"))
            });
        }
        let finish = cand["finishReason"].as_str();
        if matches!(finish, Some("SAFETY" | "PROHIBITED_CONTENT" | "RECITATION"))
            && super::refusal_retry::content_filter_retries()
        {
            return Err(content_filter_refusal());
        }
        let out = &mut self.out;
        for part in cand["content"]["parts"].as_array().into_iter().flatten() {
            let text = part["text"].as_str().filter(|t| !t.is_empty());
            if part["thought"].as_bool() == Some(true) {
                if let Some(t) = text {
                    // Gemini only ever gives summaries of its thoughts.
                    let thought = Thought::summary(t);
                    out.think(&thought);
                    sink(StreamEvent::ReasoningDelta(thought));
                }
            } else if let Some(t) = text {
                self.shown = true;
                out.text.push_str(t);
                sink(StreamEvent::TextDelta(t.to_string()));
            } else if let Some(name) = part["functionCall"]["name"]
                .as_str()
                .filter(|n| !n.is_empty())
            {
                // Tagged with its model by the caller ([`tag_reasoning`]).
                let signature = part["thoughtSignature"].clone();
                out.reasoning_items.extend(sealed_item(
                    GEMINI_SIGNATURE,
                    "thoughtSignature",
                    signature,
                    out,
                ));
                let args = &part["functionCall"]["args"];
                out.calls.push(FunctionCall {
                    call_id: crate::client::fresh_call_id("gemini-"),
                    name: name.to_string(),
                    arguments: if args.is_null() {
                        "{}".into()
                    } else {
                        args.to_string()
                    },
                });
            }
        }
        let grounding = &cand["groundingMetadata"];
        let some = |key: &str| grounding[key].as_array().is_some_and(|a| !a.is_empty());
        if some("webSearchQueries") || some("groundingChunks") {
            out.push_search_source(crate::tools::search_route::SOURCE_GOOGLE_SEARCH);
        }
        for chunk in grounding["groundingChunks"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(url) = chunk["web"]["uri"].as_str() {
                push_unique(&mut out.sources, url.to_string());
            }
        }
        self.finished |= finish.is_some();
        if finish == Some("MAX_TOKENS") {
            out.truncated = true;
            out.truncate_reason = Some("max_output_tokens".into());
        }
        // Every chunk repeats the usage so far; the last one is the bill.
        let u = &v["usageMetadata"];
        if u.is_object() {
            out.usage = Usage {
                input_tokens: u64_at(u, &["promptTokenCount"]),
                output_tokens: u64_at(u, &["candidatesTokenCount"]),
                reasoning_tokens: u64_at(u, &["thoughtsTokenCount"]),
                cached_tokens: u64_at(u, &["cachedContentTokenCount"]),
                ..Usage::default()
            };
        }
        Ok(())
    }

    fn shown(&self) -> bool {
        self.shown
    }

    fn error_status(&mut self) -> Option<(u16, String)> {
        self.error_status.take()
    }

    fn end(self: Box<Self>) -> Result<Folded, ClientError> {
        if !self.finished {
            return Err(ClientError::Disconnect);
        }
        Ok(Folded {
            turn: self.out,
            ..Folded::default()
        })
    }
}

/// An Anthropic `stop_reason` folded into the turn, shared by the
/// whole-reply parse and the streamed one so both read a stop the same
/// way. `max_tokens` is a truncation the run loop can carry on from;
/// `refusal` is the model declining — its own error class, never a
/// silent empty answer; `pause_turn` (a server tool paused, the reply
/// is complete as it stands), `end_turn`, `tool_use` and
/// `stop_sequence` are ordinary endings. `category` is the refusal's
/// `stop_details.category` when the reply carries one.
fn note_anthropic_stop(
    out: &mut TurnOutput,
    stop_reason: Option<&str>,
    category: Option<&str>,
) -> Result<(), ClientError> {
    match stop_reason {
        Some("max_tokens") => {
            out.truncated = true;
            out.truncate_reason = Some("max_output_tokens".into());
        }
        Some("refusal") => {
            return Err(ClientError::Refused {
                message: match category {
                    Some(c) if !c.is_empty() => {
                        format!("it gave its safety rules as the reason ({c})")
                    }
                    _ => "it gave its safety rules as the reason".into(),
                },
            });
        }
        _ => {}
    }
    Ok(())
}

/// A `/v1/messages` answer as a turn.
pub fn parse_anthropic_reply(body: &str) -> Result<TurnOutput, ClientError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| ClientError::Protocol(format!("provider reply: {e}")))?;
    let Some(blocks) = v["content"].as_array() else {
        return Err(ClientError::Protocol(
            "provider reply has no content".into(),
        ));
    };
    let mut out = TurnOutput {
        text: String::new(),
        reasoning: String::new(),
        calls: Vec::new(),
        usage: Usage::default(),
        ..Default::default()
    };
    for b in blocks {
        match b["type"].as_str() {
            Some("text") => {
                out.text.push_str(b["text"].as_str().unwrap_or(""));
                collect_citation_urls(&b["citations"], &mut out.sources);
            }
            Some("thinking" | "redacted_thinking") => {
                if let Some(t) = b["thinking"].as_str().filter(|t| !t.is_empty()) {
                    out.think(&claude_thought(v["model"].as_str(), t));
                }
                // Tagged with its model by the caller ([`tag_reasoning`]).
                let item = sealed_item(ANTHROPIC_THINKING, "block", b.clone(), &out);
                out.reasoning_items.extend(item);
            }
            Some("tool_use") => out.calls.push(FunctionCall {
                call_id: b["id"].as_str().unwrap_or("").to_string(),
                name: b["name"].as_str().unwrap_or("").to_string(),
                arguments: b["input"].to_string(),
            }),
            Some("server_tool_use") => match b["name"].as_str() {
                Some("web_search") => {
                    out.push_search_source(crate::tools::search_route::SOURCE_ANTHROPIC_SEARCH)
                }
                Some("web_fetch") => {
                    out.push_search_source(crate::tools::search_route::SOURCE_ANTHROPIC_FETCH)
                }
                _ => {}
            },
            Some("web_search_tool_result") => {
                out.push_search_source(crate::tools::search_route::SOURCE_ANTHROPIC_SEARCH);
                if b["content"]["type"].as_str() == Some("web_search_tool_result_error") {
                    let code = b["content"]["error_code"].as_str().unwrap_or("unavailable");
                    out.set_native_search_error(format!("Anthropic web_search error: {code}"));
                } else {
                    for hit in b["content"].as_array().into_iter().flatten() {
                        if let Some(url) = hit["url"].as_str() {
                            push_unique(&mut out.sources, url.to_string());
                        }
                    }
                }
            }
            Some("web_fetch_tool_result") => {
                out.push_search_source(crate::tools::search_route::SOURCE_ANTHROPIC_FETCH);
                if b["content"]["type"].as_str() == Some("web_fetch_tool_result_error") {
                    let code = b["content"]["error_code"].as_str().unwrap_or("unavailable");
                    out.set_native_search_error(format!("Anthropic web_fetch error: {code}"));
                } else if let Some(url) = b["content"]["url"].as_str() {
                    push_unique(&mut out.sources, url.to_string());
                }
            }
            _ => {}
        }
    }
    note_anthropic_stop(
        &mut out,
        v["stop_reason"].as_str(),
        v["stop_details"]["category"].as_str(),
    )?;
    let u = &v["usage"];
    out.usage = Usage {
        input_tokens: u64_at(u, &["input_tokens"]),
        output_tokens: u64_at(u, &["output_tokens"]),
        cached_tokens: u64_at(u, &["cache_read_input_tokens"]),
        ..Usage::default()
    };
    Ok(out)
}

/// How often a streamed provider call checks for Stop while it waits.
const STREAM_POLL: Duration = Duration::from_millis(250);
/// How long a streamed reply may go quiet before it counts as stalled:
/// the longest silence the native client's own idle clock allows (its
/// xhigh thinking allowance), so a Claude turn thinking in silence is
/// not cut off sooner than a Grok one.
const STREAM_IDLE: Duration = Duration::from_secs(300);

/// One tool call still arriving: its id and name came with the block
/// start, its arguments with the deltas that follow.
#[derive(Default)]
struct StreamTool {
    id: String,
    name: String,
    json: String,
}

/// An Anthropic event stream folded into a turn as it arrives, the way
/// the native client's parser folds xAI's: text and thinking reach the
/// chat delta by delta, tool calls assemble from their pieces, and the
/// usage (cache reads and writes included) and stop reason land on the
/// finished turn.
#[derive(Default)]
struct AnthropicStream {
    out: TurnOutput,
    /// The model that answers, as the stream names it.
    model: Option<String>,
    /// The cache write, which [`Usage`] has no field for.
    cache_write: CacheWrite,
    tools: BTreeMap<usize, StreamTool>,
    /// Thinking blocks still arriving, whole as they must go back.
    thinking: BTreeMap<usize, Value>,
    stop_reason: Option<String>,
    refusal_category: Option<String>,
    /// `message_stop` seen: the stream ended the way it should.
    finished: bool,
    /// Any answer text already reached the chat.
    shown: bool,
}

impl AnthropicStream {
    fn usage(&mut self, u: &Value) {
        if let Some(n) = u["input_tokens"].as_u64() {
            self.out.usage.input_tokens = n;
        }
        if let Some(n) = u["output_tokens"].as_u64() {
            self.out.usage.output_tokens = n;
        }
        if let Some(n) = u["cache_read_input_tokens"].as_u64() {
            self.out.usage.cached_tokens = n;
        }
        self.cache_write.read(u);
    }

    /// Words of thinking for the turn and the chat.
    fn think(&mut self, text: &str, sink: &mut dyn FnMut(StreamEvent)) {
        if !text.is_empty() {
            let thought = claude_thought(self.model.as_deref(), text);
            self.out.think(&thought);
            sink(StreamEvent::ReasoningDelta(thought));
        }
    }

    /// Add a delta to the `key` text of the thinking block it belongs to.
    fn grow_thinking(&mut self, v: &Value, key: &str, more: &str) {
        let at = v["index"].as_u64().unwrap_or(0) as usize;
        if let Some(block) = self.thinking.get_mut(&at) {
            let have = block[key].as_str().unwrap_or("");
            block[key] = json!(format!("{have}{more}"));
        }
    }

    fn event(&mut self, v: &Value, sink: &mut dyn FnMut(StreamEvent)) -> Result<(), ClientError> {
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.model = v["message"]["model"].as_str().map(str::to_string);
                self.usage(&v["message"]["usage"]);
            }
            "content_block_start" => {
                let b = &v["content_block"];
                if is_thinking_block(b) {
                    let at = v["index"].as_u64().unwrap_or(0) as usize;
                    self.thinking.insert(at, b.clone());
                }
                match b["type"].as_str() {
                    // A thinking summary that comes whole on the block's
                    // start, not delta by delta (Claude 5.6 no longer
                    // streams them).
                    Some("thinking") => {
                        let t = b["thinking"].as_str().unwrap_or("");
                        self.think(t, sink);
                    }
                    Some("redacted_thinking") => {
                        sink(StreamEvent::ReasoningDelta(Thought::redacted()))
                    }
                    Some("tool_use") => {
                        let at = v["index"].as_u64().unwrap_or(0) as usize;
                        self.tools.insert(
                            at,
                            StreamTool {
                                id: b["id"].as_str().unwrap_or("").to_string(),
                                name: b["name"].as_str().unwrap_or("").to_string(),
                                json: String::new(),
                            },
                        );
                    }
                    Some("server_tool_use") => match b["name"].as_str() {
                        Some("web_search") => self.out.push_search_source(
                            crate::tools::search_route::SOURCE_ANTHROPIC_SEARCH,
                        ),
                        Some("web_fetch") => self
                            .out
                            .push_search_source(crate::tools::search_route::SOURCE_ANTHROPIC_FETCH),
                        _ => {}
                    },
                    Some("web_search_tool_result") => {
                        self.out.push_search_source(
                            crate::tools::search_route::SOURCE_ANTHROPIC_SEARCH,
                        );
                        if b["content"]["type"].as_str() == Some("web_search_tool_result_error") {
                            let code = b["content"]["error_code"].as_str().unwrap_or("unavailable");
                            self.out.set_native_search_error(format!(
                                "Anthropic web_search error: {code}"
                            ));
                        } else {
                            for hit in b["content"].as_array().into_iter().flatten() {
                                if let Some(url) = hit["url"].as_str() {
                                    push_unique(&mut self.out.sources, url.to_string());
                                }
                            }
                        }
                    }
                    Some("web_fetch_tool_result") => {
                        self.out
                            .push_search_source(crate::tools::search_route::SOURCE_ANTHROPIC_FETCH);
                        if b["content"]["type"].as_str() == Some("web_fetch_tool_result_error") {
                            let code = b["content"]["error_code"].as_str().unwrap_or("unavailable");
                            self.out.set_native_search_error(format!(
                                "Anthropic web_fetch error: {code}"
                            ));
                        } else if let Some(url) = b["content"]["url"].as_str() {
                            push_unique(&mut self.out.sources, url.to_string());
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let d = &v["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        let t = d["text"].as_str().unwrap_or("");
                        if !t.is_empty() {
                            self.shown = true;
                            self.out.text.push_str(t);
                            sink(StreamEvent::TextDelta(t.to_string()));
                        }
                    }
                    "thinking_delta" => {
                        let t = d["thinking"].as_str().unwrap_or("");
                        self.grow_thinking(v, "thinking", t);
                        self.think(t, sink);
                    }
                    "signature_delta" => {
                        self.grow_thinking(v, "signature", d["signature"].as_str().unwrap_or(""))
                    }
                    "input_json_delta" => {
                        let at = v["index"].as_u64().unwrap_or(0) as usize;
                        if let Some(tool) = self.tools.get_mut(&at) {
                            tool.json.push_str(d["partial_json"].as_str().unwrap_or(""));
                        }
                    }
                    "citations_delta" => {
                        if let Some(url) = d["citation"]["url"].as_str() {
                            push_unique(&mut self.out.sources, url.to_string());
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let at = v["index"].as_u64().unwrap_or(0) as usize;
                if let Some(block) = self.thinking.remove(&at) {
                    // Tagged with its model by the caller ([`tag_reasoning`]).
                    let item = sealed_item(ANTHROPIC_THINKING, "block", block, &self.out);
                    self.out.reasoning_items.extend(item);
                }
                if let Some(tool) = self.tools.remove(&at) {
                    self.out.calls.push(FunctionCall {
                        call_id: tool.id,
                        name: tool.name,
                        arguments: if tool.json.is_empty() {
                            "{}".into()
                        } else {
                            tool.json
                        },
                    });
                }
            }
            "message_delta" => {
                if let Some(s) = v["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(s.to_string());
                }
                if let Some(c) = v["delta"]["stop_details"]["category"].as_str() {
                    self.refusal_category = Some(c.to_string());
                }
                self.usage(&v["usage"]);
            }
            "message_stop" => self.finished = true,
            "error" => return Err(anthropic_stream_error(&v["error"])),
            _ => {}
        }
        Ok(())
    }

    /// The finished turn and its cache-write count. A stream that ended
    /// without `message_stop` is a disconnect, like the native parser's.
    fn finish(mut self) -> Result<(TurnOutput, CacheWrite), ClientError> {
        if !self.finished {
            return Err(ClientError::Disconnect);
        }
        note_anthropic_stop(
            &mut self.out,
            self.stop_reason.as_deref(),
            self.refusal_category.as_deref(),
        )?;
        Ok((self.out, self.cache_write))
    }
}

/// An `error` event on the stream, as the client's own error classes:
/// the HTTP layer never saw these, the stream itself carried them.
fn anthropic_stream_error(e: &Value) -> ClientError {
    let message = nyx_core::redact_secrets(e["message"].as_str().unwrap_or("the stream failed"));
    match e["type"].as_str().unwrap_or("") {
        "overloaded_error" => ClientError::Server {
            status: 529,
            message,
            retry_after_secs: None,
        },
        "rate_limit_error" => ClientError::RateLimited {
            retry_after_secs: None,
            message,
        },
        "authentication_error" => ClientError::Auth {
            status: 401,
            message,
        },
        "invalid_request_error" => ClientError::Protocol(message),
        _ => ClientError::Server {
            status: 500,
            message,
            retry_after_secs: None,
        },
    }
}

/// An OpenRouter `/chat/completions` event stream folded into a turn as
/// it arrives: `delta.content` and the reasoning text reach the chat
/// delta by delta, tool calls assemble from their indexed pieces (id and
/// name first, the arguments in fragments), `reasoning_details` merge by
/// their index, and the usage chunk at the end (cost included) lands on
/// the finished turn with the same fields [`parse_openai_reply`] reads.
#[derive(Default)]
struct OpenAiStream {
    out: TurnOutput,
    tools: Vec<StreamTool>,
    /// Where in `tools` the call each `index` now names is.
    slots: BTreeMap<u64, usize>,
    details: BTreeMap<usize, serde_json::Map<String, Value>>,
    finish_reason: Option<String>,
    /// The model the chunks say answered (the pick or its backup).
    model: Option<String>,
    /// The HTTP status an error chunk carried, for the quota ledger.
    error_status: Option<(u16, String)>,
    shown: bool,
    openrouter: bool,
}

impl OpenAiStream {
    /// The call one streamed piece belongs to. Its `index` says, except on
    /// hosts that leave it out or send 0 for every call: there a new id with a
    /// name begins the next call.
    fn tool(&mut self, piece: &Value) -> &mut StreamTool {
        let index = piece["index"].as_u64();
        let id = piece["id"].as_str().unwrap_or("");
        let named = !piece["function"]["name"].as_str().unwrap_or("").is_empty();
        let next = self.tools.len();
        let at = match index {
            Some(i) => self.slots.get(&i).copied(),
            None => next.checked_sub(1),
        };
        let same = at.filter(|&at| {
            let t = &self.tools[at];
            let another = if id.is_empty() {
                index.is_none() && t.id.is_empty()
            } else {
                !t.id.is_empty() && t.id != id
            };
            !(named && !t.name.is_empty() && another)
        });
        let at = same.unwrap_or_else(|| {
            self.tools.push(StreamTool::default());
            next
        });
        if let Some(i) = index {
            self.slots.insert(i, at);
        }
        &mut self.tools[at]
    }

    fn usage(&mut self, u: &Value) {
        self.out.usage = Usage {
            input_tokens: u64_at(u, &["prompt_tokens"]),
            output_tokens: u64_at(u, &["completion_tokens"]),
            reasoning_tokens: u64_at(u, &["completion_tokens_details", "reasoning_tokens"]),
            cached_tokens: u64_at(u, &["prompt_tokens_details", "cached_tokens"]),
            cost_in_usd_ticks: u["cost"]
                .as_f64()
                .map(|c| (c * 1e10).round() as i64)
                .unwrap_or(0),
        };
    }

    /// One `reasoning_details` piece merged into the entry at its index:
    /// the text-like fields grow, anything else (type, format, id, the
    /// signature that comes last) takes the newest value it is given.
    fn detail(&mut self, at: usize, piece: &Value) {
        let Some(piece) = piece.as_object() else {
            return;
        };
        let entry = self.details.entry(at).or_default();
        for (k, v) in piece {
            match (k.as_str(), v, entry.get_mut(k)) {
                ("text" | "summary" | "data", Value::String(more), Some(Value::String(have))) => {
                    have.push_str(more)
                }
                (_, Value::Null, Some(_)) => {}
                _ => {
                    entry.insert(k.clone(), v.clone());
                }
            }
        }
    }

    /// An error chunk: OpenRouter's mid-stream `error` object, whose
    /// `code` is an HTTP status when it is a number.
    fn error(&mut self, e: &Value) -> ClientError {
        let (status, body) = error_with_status(e);
        self.error_status = Some((status, body.clone()));
        error_of(status, &body, &[], self.openrouter)
    }

    fn event(&mut self, v: &Value, sink: &mut dyn FnMut(StreamEvent)) -> Result<(), ClientError> {
        // A host that never says why it stopped still says that it did.
        if v == STREAM_DONE {
            let answered = self.shown || !self.tools.is_empty();
            if answered && self.finish_reason.is_none() {
                self.finish_reason = Some("stop".into());
            }
            return Ok(());
        }
        if v["error"].is_object() {
            return Err(self.error(&v["error"]));
        }
        if let Some(m) = v["model"].as_str().filter(|m| !m.is_empty()) {
            self.model = Some(m.to_string());
        }
        if v["usage"].is_object() {
            self.usage(&v["usage"]);
        }
        let choice = &v["choices"][0];
        let d = &choice["delta"];
        collect_url_annotations(&d["annotations"], &mut self.out.sources);
        collect_url_annotations(&choice["message"]["annotations"], &mut self.out.sources);
        collect_citation_urls(&v["citations"], &mut self.out.sources);
        if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
            self.shown = true;
            self.out.text.push_str(t);
            sink(StreamEvent::TextDelta(t.to_string()));
        }
        let thought = openai_reasoning(d);
        if !thought.text.is_empty() {
            self.out.think(&thought);
            sink(StreamEvent::ReasoningDelta(thought));
        }
        for (n, piece) in d["reasoning_details"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let at = piece["index"].as_u64().map_or(n, |i| i as usize);
            self.detail(at, piece);
        }
        for c in d["tool_calls"].as_array().into_iter().flatten() {
            let tool = self.tool(c);
            if let Some(id) = c["id"].as_str().filter(|id| !id.is_empty()) {
                tool.id = id.to_string();
            }
            if let Some(name) = c["function"]["name"].as_str().filter(|n| !n.is_empty()) {
                if tool.name.is_empty() {
                    tool.name = name.to_string();
                }
            }
            if let Some(args) = c["function"]["arguments"].as_str() {
                tool.json.push_str(args);
            }
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            if f == "error" {
                let why = &choice["error"];
                return Err(if why.is_object() {
                    self.error(why)
                } else {
                    self.error(&json!({"message": "the provider ended the stream with an error"}))
                });
            }
            self.finish_reason = Some(f.to_string());
        }
        Ok(())
    }

    /// The finished turn and the model the chunks named. A stream that
    /// ended without a `finish_reason` is a disconnect, like the native
    /// parser's; one cut at the output limit is a truncation the run
    /// loop can carry on from.
    fn finish(mut self) -> Result<(TurnOutput, Option<String>), ClientError> {
        let Some(reason) = self.finish_reason.take() else {
            return Err(ClientError::Disconnect);
        };
        if reason == "length" {
            self.out.truncated = true;
            self.out.truncate_reason = Some("max_output_tokens".into());
        }
        if reason == CONTENT_FILTER && super::refusal_retry::content_filter_retries() {
            return Err(content_filter_refusal());
        }
        self.out.calls = std::mem::take(&mut self.tools)
            .into_iter()
            .map(|t| FunctionCall {
                call_id: t.id,
                name: t.name,
                arguments: if t.json.is_empty() {
                    "{}".into()
                } else {
                    t.json
                },
            })
            .collect();
        let details: Vec<Value> = std::mem::take(&mut self.details)
            .into_values()
            .map(Value::Object)
            .collect();
        if !details.is_empty() {
            // Tagged with the model that wrote them by the caller.
            self.out.reasoning_items = InputItem::provider_reasoning(&Value::Array(details), "")
                .into_iter()
                .collect();
        }
        Ok((self.out, self.model))
    }
}

impl StreamFold for OpenAiStream {
    fn event(&mut self, v: &Value, sink: &mut dyn FnMut(StreamEvent)) -> Result<(), ClientError> {
        OpenAiStream::event(self, v, sink)
    }
    fn shown(&self) -> bool {
        self.shown
    }
    fn error_status(&mut self) -> Option<(u16, String)> {
        self.error_status.take()
    }
    fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }
    fn end(self: Box<Self>) -> Result<Folded, ClientError> {
        let (turn, model) = self.finish()?;
        Ok(Folded {
            turn,
            model,
            ..Folded::default()
        })
    }
}

/// An OpenAI `/v1/responses` stream: words and thinking reach the chat as they
/// come, and the finished response the last event carries is read the way a
/// whole reply is.
#[derive(Default)]
struct ResponsesStream {
    parser: crate::sse::SseParser,
    /// Finished output items, for a last event that leaves them out.
    items: Vec<Value>,
    response: Option<Value>,
    text: String,
    reasoning: Thought,
}

impl StreamFold for ResponsesStream {
    fn event(&mut self, v: &Value, sink: &mut dyn FnMut(StreamEvent)) -> Result<(), ClientError> {
        use crate::sse::SseEvent;
        match v["type"].as_str() {
            Some("response.output_item.done") => self.items.push(v["item"].clone()),
            Some("response.completed" | "response.incomplete") => {
                self.response = Some(v["response"].clone())
            }
            _ => {}
        }
        for ev in self.parser.value(v) {
            match ev {
                SseEvent::TextDelta(t) => {
                    self.text.push_str(&t);
                    sink(StreamEvent::TextDelta(t));
                }
                SseEvent::ReasoningDelta(t) => {
                    self.reasoning.text.push_str(&t.text);
                    self.reasoning.source = t.source;
                    sink(StreamEvent::ReasoningDelta(t));
                }
                SseEvent::Error(message) => return Err(crate::client::stream_error(message)),
                _ => {}
            }
        }
        Ok(())
    }
    fn shown(&self) -> bool {
        !self.text.is_empty()
    }
    fn end(self: Box<Self>) -> Result<Folded, ClientError> {
        let Some(mut response) = self.response else {
            return Err(ClientError::Disconnect);
        };
        if response["output"].as_array().is_none_or(Vec::is_empty) {
            response["output"] = Value::Array(self.items);
        }
        let mut turn = parse_openai_responses_reply(&response.to_string())?;
        if turn.text.is_empty() {
            turn.text = self.text;
        }
        if turn.reasoning.is_empty() {
            turn.think(&self.reasoning);
        }
        Ok(Folded {
            turn,
            ..Folded::default()
        })
    }
}

/// Reads a streamed body on its own thread, so Stop and the stall clock
/// are checked every [`STREAM_POLL`] even while a read is blocked (the
/// same pattern as the native client's stream reads).
fn stream_pump(
    mut reader: impl Read + Send + 'static,
) -> std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = std::sync::mpsc::sync_channel(16);
    let spawned = std::thread::Builder::new()
        .name("provider-stream-read".into())
        .spawn({
            let tx = tx.clone();
            move || {
                let mut buf = [0u8; 4096];
                loop {
                    let sent = match reader.read(&mut buf) {
                        Ok(0) => {
                            let _ = tx.send(Ok(Vec::new()));
                            break;
                        }
                        Ok(n) => tx.send(Ok(buf[..n].to_vec())),
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            break;
                        }
                    };
                    // The call was dropped (Stop, a stall, an error): stop reading.
                    if sent.is_err() {
                        break;
                    }
                }
            }
        });
    if let Err(e) = spawned {
        let _ = tx.send(Err(e));
    }
    rx
}

/// What ends an OpenAI-shaped stream.
const STREAM_DONE: &str = "[DONE]";

/// Maximum buffered SSE bytes for a single unframed event before aborting.
const MAX_SSE_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Byte index right after the earliest SSE event boundary (`\n\n` or `\r\n\r\n`).
/// No boundary starts before `from`.
fn next_frame_end(buf: &[u8], from: usize) -> Option<usize> {
    (from..buf.len()).find_map(|i| match buf[i] {
        b'\n' if buf.get(i + 1) == Some(&b'\n') => Some(i + 2),
        b'\r' if buf[i..].starts_with(b"\r\n\r\n") => Some(i + 4),
        _ => None,
    })
}

/// The frames complete in `buf` so far, drained: events split on blank
/// lines, and only the `data:` lines carry anything (the JSON names its
/// own type). A frame is whole bytes, so a character a read cut in half
/// is never decoded in pieces.
///
/// The `[DONE]` that ends an OpenAI-shaped stream comes back as [`STREAM_DONE`].
///
/// `scanned` leading bytes of `buf` were searched before and held no
/// boundary, so a long frame is searched once however many reads bring it.
fn stream_frames(buf: &mut Vec<u8>, scanned: usize) -> Vec<Value> {
    let mut out = Vec::new();
    let mut start = 0;
    // A boundary can begin in the last three bytes searched before.
    let mut from = scanned.saturating_sub(3);
    while let Some(len) = next_frame_end(&buf[start..], from) {
        let text = String::from_utf8_lossy(&buf[start..start + len]);
        start += len;
        from = 0;
        let mut data = String::new();
        for line in text.split(['\n', '\r']) {
            if let Some(rest) = line.trim_end().strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(rest.trim_start());
            }
        }
        let data = data.trim();
        if data == STREAM_DONE {
            out.push(json!(STREAM_DONE));
        } else if !data.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(data) {
                out.push(v);
            }
        }
    }
    buf.drain(..start);
    out
}

/// One provider's event stream folded into a turn as its frames arrive.
trait StreamFold {
    fn event(&mut self, v: &Value, sink: &mut dyn FnMut(StreamEvent)) -> Result<(), ClientError>;
    /// Any answer text already reached the chat.
    fn shown(&self) -> bool;
    /// The HTTP status an error on the stream carried, with its body, for the
    /// quota ledger.
    fn error_status(&mut self) -> Option<(u16, String)> {
        None
    }
    /// The model the stream says is answering, when it says.
    fn model(&self) -> Option<&str> {
        None
    }
    /// The finished turn. A stream that ended early is a disconnect.
    fn end(self: Box<Self>) -> Result<Folded, ClientError>;
}

/// What a provider's stream folds into.
#[derive(Default)]
struct Folded {
    turn: TurnOutput,
    /// The model the stream says answered, when it says.
    model: Option<String>,
    cache_write: CacheWrite,
}

impl StreamFold for AnthropicStream {
    fn event(&mut self, v: &Value, sink: &mut dyn FnMut(StreamEvent)) -> Result<(), ClientError> {
        AnthropicStream::event(self, v, sink)
    }
    fn shown(&self) -> bool {
        self.shown
    }
    fn end(self: Box<Self>) -> Result<Folded, ClientError> {
        let (turn, cache_write) = self.finish()?;
        Ok(Folded {
            turn,
            cache_write,
            ..Folded::default()
        })
    }
}

/// A failure once text showed, when it is one a retry would repeat, is
/// the cut-off the turn stops with: the chat already holds part of the
/// answer, so it is never retried and never failed over.
fn cut_off_if_shown(shown: bool, err: ClientError) -> ClientError {
    if shown && err.is_retryable() {
        ClientError::CutOff(err.to_string())
    } else {
        err
    }
}

/// Read one event stream to its end into `st`, feeding `sink` as the
/// answer arrives. Mirrors the native stream's rules: Stop answers at
/// once, a stall is [`ClientError::IdleTimeout`], and a failure after
/// text already showed is [`ClientError::CutOff`]. Whether the stream
/// ended the way it should is the fold's own `end` to say.
///
/// A host that ignored the ask for a stream sends no frames: its whole reply
/// comes back, when that is what the body was.
fn read_stream(
    reader: impl Read + Send + 'static,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
    st: &mut dyn StreamFold,
) -> Result<Option<Value>, ClientError> {
    use std::sync::mpsc::RecvTimeoutError;
    let chunks = stream_pump(reader);
    let mut buf: Vec<u8> = Vec::new();
    // The body as it came, until its first frame.
    let mut whole: Option<Vec<u8>> = Some(Vec::new());
    let mut last = std::time::Instant::now();
    'read: loop {
        if cancel.is_cancelled() {
            return Err(ClientError::Cancelled);
        }
        let chunk = match chunks.recv_timeout(STREAM_POLL) {
            Ok(Ok(chunk)) => chunk,
            Ok(Err(e)) => {
                let msg = e.to_string();
                let lower = msg.to_ascii_lowercase();
                let err = if lower.contains("timed out") || lower.contains("timeout") {
                    ClientError::IdleTimeout
                } else {
                    ClientError::Transport(msg)
                };
                return Err(cut_off_if_shown(st.shown(), err));
            }
            Err(RecvTimeoutError::Timeout) => {
                if last.elapsed() >= STREAM_IDLE {
                    return Err(cut_off_if_shown(st.shown(), ClientError::IdleTimeout));
                }
                continue 'read;
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(cut_off_if_shown(
                    st.shown(),
                    ClientError::Transport("the stream reader stopped".into()),
                ));
            }
        };
        if chunk.is_empty() {
            break 'read;
        }
        // Any bytes count as life, comment frames too: OpenRouter's
        // `: OPENROUTER PROCESSING` keep-alives hold the stall clock off
        // while a slow model thinks before its first token.
        last = std::time::Instant::now();
        if let Some(raw) = whole.as_mut().filter(|w| (w.len() as u64) < BODY_CAP) {
            raw.extend_from_slice(&chunk);
        }
        if buf.len().saturating_add(chunk.len()) > MAX_SSE_FRAME_BYTES {
            return Err(cut_off_if_shown(
                st.shown(),
                ClientError::Protocol("SSE frame exceeded 4 MiB buffer cap".into()),
            ));
        }
        let scanned = buf.len();
        buf.extend_from_slice(&chunk);
        for v in stream_frames(&mut buf, scanned) {
            whole = None;
            if let Err(e) = st.event(&v, sink) {
                return Err(cut_off_if_shown(st.shown(), e));
            }
        }
    }
    // Whatever frame the stream ended on still counts.
    if !buf.is_empty() {
        let scanned = buf.len();
        buf.extend_from_slice(b"\n\n");
        for v in stream_frames(&mut buf, scanned) {
            whole = None;
            if let Err(e) = st.event(&v, sink) {
                return Err(cut_off_if_shown(st.shown(), e));
            }
        }
    }
    if cancel.is_cancelled() {
        return Err(ClientError::Cancelled);
    }
    Ok(whole.and_then(|raw| serde_json::from_slice(&raw).ok()))
}

/// What the chat says when OpenRouter's account settings leave a model with
/// no endpoint. OpenRouter answers HTTP 404 with "guardrail" / "ZDR" / "data
/// policy" in the message; the raw text names its dashboards, not what to do.
pub const POLICY_REFUSED: &str = "OpenRouter has no endpoint for this model under your account's privacy settings (zero data retention or a guardrail excluded it). Change OpenRouter data policy in Settings → AI models, or change your account settings at https://openrouter.ai/settings/privacy and https://openrouter.ai/settings/guardrails.";

/// A provider reply that is a policy refusal from the account's own settings,
/// not a model or network fault: HTTP 404 whose message names a guardrail,
/// zero data retention or the data policy.
pub fn policy_refusal(status: u16, message: &str) -> bool {
    status == 404
        && ["guardrail", "ZDR", "zero data retention", "data policy"]
            .iter()
            .any(|w| message.contains(w))
}

/// What the chat says when OpenRouter has no endpoint left that can take
/// this request and no other model could answer it.
pub const NO_ENDPOINT: &str = "OpenRouter has no available provider that can run this model for this request right now. Try again in a few minutes, or let the app choose another model.";

/// OpenRouter found no endpoint for the model and the fields sent: "No
/// endpoints found ..." or a pointer to its provider-routing guide.
pub fn no_endpoint(status: u16, message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    matches!(status, 400 | 404 | 422 | 502)
        && (lower.contains("no endpoints found")
            || lower.contains("no allowed providers are available")
            || lower.contains("/provider-selection")
            || lower.contains("/provider-routing"))
}

/// Take out of an OpenRouter `body` the optional fields `meta`'s listing
/// says the model doesn't take. Under `require_parameters`, any one of
/// them leaves the call no endpoint.
pub fn fit_openrouter_body(body: &mut Value, meta: &ModelMeta) {
    let Some(fields) = body.as_object_mut() else {
        return;
    };
    fields.remove("parallel_tool_calls");
    if meta.reasoning == Some(false) {
        for field in ["reasoning", "reasoning_effort", "include_reasoning"] {
            fields.remove(field);
        }
    }
    if meta.structured_output == Some(false) {
        for field in ["response_format", "structured_outputs"] {
            fields.remove(field);
        }
    }
}

/// Whether an OpenRouter `body` asks for something a server that doesn't know
/// it would quietly leave out.
fn needs_exact_fields(body: &Value) -> bool {
    [
        "tools",
        "tool_choice",
        "response_format",
        "structured_outputs",
        "reasoning",
    ]
    .iter()
    .any(|f| !body[*f].is_null())
}

/// Fit an OpenRouter `body` to every free model that may answer it: the
/// length they all allow, and no field one of them doesn't take.
fn fit_free_body(config_dir: &Path, body: &mut Value, free: &FreeAsk, class: &str) {
    let roster = free_list::load(config_dir);
    let takes = |field: &str| free_list::all_take(&roster, &free.models, field);
    if takes("max_tokens") != Some(false) {
        body["max_tokens"] = json!(free.max_tokens);
    }
    // The same question gets the same answer, which can then be saved.
    if crate::free_response_cache::is_repeatable(class) && takes("temperature") == Some(true) {
        body["temperature"] = json!(0);
    }
    let Some(fields) = body.as_object_mut() else {
        return;
    };
    // How a model is told to think differs from one to the next. Without a
    // word each thinks its own way, and those that must, do.
    if free.models.len() > 1 {
        fields.remove("reasoning");
    }
    let optional = ["reasoning", "tool_choice", "parallel_tool_calls"];
    fields.retain(|name, _| !optional.contains(&name.as_str()) || takes(name) != Some(false));
}

/// OpenRouter's own free router, a model id like any other.
pub const OPENROUTER_FREE_ROUTER: &str = nyx_core::model_registry::discover::OPENROUTER_FREE_ROUTER;

/// A free tier on OpenRouter: a `:free` variant or its free router. Takes the
/// wire model (`google/x:free`) or the registry id (`openrouter/google/x:free`).
/// The one definition lives in the core registry, where the model card's
/// route classification reads it too.
pub fn is_free_model(id: &str) -> bool {
    nyx_core::model_registry::discover::is_free_model(id)
}

/// One of OpenRouter's routers (`openrouter/free`, `openrouter/auto`, ...)
/// rather than a single model. Wire model or registry id.
pub fn is_openrouter_router(id: &str) -> bool {
    let id = id.trim();
    (id.starts_with("openrouter/") && id.matches('/').count() == 1)
        || id.starts_with("openrouter/openrouter/")
}

/// Settings → AI models → OpenRouter privacy: which of OpenRouter's
/// endpoints may see your data. Sent only to openrouter.ai, in its `provider`
/// request field; a plain OpenAI-compatible host never sees it. The router
/// alone decides the model and its one backup, so no `sort` is sent.
/// An older `app.json` that still holds `sort` or `fallback` loads with them
/// dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Routing {
    /// "" (the default: `provider.data_collection: deny`, no endpoint that
    /// keeps or trains on prompts), "zdr" (that plus `provider.zdr`:
    /// zero-data-retention endpoints only) or "allow"
    /// (`provider.data_collection: allow`).
    pub data: String,
    /// Settings → AI models: free models that keep prompts, but don't train
    /// on them, may answer. Reaches free models only.
    pub retain: bool,
}

impl Routing {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

static ROUTING: Mutex<Option<Routing>> = Mutex::new(None);

/// The cabin sets this on start and whenever Settings changes it.
pub fn set_routing(r: Routing) {
    *ROUTING.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
}

/// The OpenRouter privacy setting as last set.
pub fn routing() -> Routing {
    ROUTING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Add OpenRouter's `provider` field to an OpenAI-compatible body: only
/// endpoints that take every field the request sends (`require_parameters`),
/// and your data policy, deny by default. No `sort`: the router picked the model.
pub fn apply_openrouter_routing(body: &mut Value, r: &Routing) {
    body["provider"]["require_parameters"] = json!(true);
    match r.data.as_str() {
        "allow" => body["provider"]["data_collection"] = json!("allow"),
        "zdr" => {
            body["provider"]["data_collection"] = json!("deny");
            body["provider"]["zdr"] = json!(true);
        }
        _ => body["provider"]["data_collection"] = json!("deny"),
    }
}

/// OpenRouter's `session_id` for a chat: a hash of its conversation id, so
/// one chat's calls stick to the same endpoint (and its warm cache). Never
/// user text. `None` for a call with no conversation.
pub fn openrouter_session_id(conversation_id: &str) -> Option<String> {
    let id = conversation_id.trim();
    if id.is_empty() {
        return None;
    }
    let digest = Sha256::digest(id.as_bytes());
    Some(digest.iter().take(16).map(|b| format!("{b:02x}")).collect())
}

/// The OpenRouter-only fields after [`apply_openrouter_routing`]: the
/// `models` fallback list (`sent`: the pick, then who may stand in for it;
/// left out when nobody may) and the chat's `session_id`. `model` stays the
/// pick.
pub fn apply_openrouter_picks(body: &mut Value, sent: &[String], conversation_id: &str) {
    if sent.len() > 1 {
        body["models"] = json!(sent);
    }
    if let Some(sid) = openrouter_session_id(conversation_id) {
        body["session_id"] = json!(sid);
    }
}

/// `model` (the model a `/chat/completions` reply says answered) when it
/// is one of `sent` (the pick or a stand-in), as `sent` spells it. Read
/// only to give the reply's reasoning back to the model that wrote it;
/// never shown, never kept on the turn.
fn named_in<'a>(model: &str, sent: &'a [String]) -> Option<&'a str> {
    let m = model.trim();
    sent.iter()
        .map(String::as_str)
        .find(|s| s.eq_ignore_ascii_case(m))
}

/// The reasoning items of a turn, tagged with the model that wrote them, so
/// the next request gives them back to that model alone: on OpenRouter the
/// one of `ready.sent` the reply names, or whichever model its free router
/// says it picked.
fn tag_reasoning(turn: &mut TurnOutput, ready: &ReadyCall, answered: Option<&str>) {
    let routed = ready.sent.iter().any(|s| s == OPENROUTER_FREE_ROUTER);
    let wrote = answered
        .filter(|_| ready.openrouter)
        .and_then(|m| named_in(m, &ready.sent).or(routed.then_some(m.trim())))
        .unwrap_or(&ready.wire_model)
        .to_string();
    super::free_roster::note_served(&wrote);
    for item in &mut turn.reasoning_items {
        if let InputItem::Reasoning { model, .. } = item {
            *model = wrote.clone();
        }
    }
}

/// `host` is openrouter.ai or one of its subdomains.
pub fn is_openrouter_host(host: &str) -> bool {
    host_is(host, "openrouter.ai")
}

fn retry_after_header(headers: &[(String, String)]) -> Option<u64> {
    headers.iter().find_map(|(name, value)| {
        name.eq_ignore_ascii_case("retry-after")
            .then(|| value.trim().parse::<u64>().ok())
            .flatten()
    })
}

/// `openrouter`: the reply came from openrouter.ai, whose 404s name the
/// account's privacy settings; any other host keeps its own error.
fn error_of(
    status: u16,
    body: &str,
    headers: &[(String, String)],
    openrouter: bool,
) -> ClientError {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let msg = v["error"]["message"]
        .as_str()
        .or_else(|| v["error"].as_str())
        .or_else(|| v["message"].as_str())
        .unwrap_or("");
    if openrouter && policy_refusal(status, msg) {
        return ClientError::Protocol(POLICY_REFUSED.to_string());
    }
    if openrouter && no_endpoint(status, msg) {
        return ClientError::Protocol(NO_ENDPOINT.to_string());
    }
    let redacted = nyx_core::redact_secrets(msg);
    if status == 400
        && msg
            .to_ascii_lowercase()
            .contains("credit balance is too low")
    {
        return ClientError::PaymentRequired {
            status,
            message: redacted,
        };
    }
    map_http_status(
        status,
        &redacted,
        retry_after_header(headers),
        AuthKind::ApiKey,
    )
}

/// OpenRouter's `error` object as an HTTP status and the body such an answer
/// has. Its `code` is the status when it is one.
fn error_with_status(e: &Value) -> (u16, String) {
    let status = e["code"]
        .as_u64()
        .and_then(|c| u16::try_from(c).ok())
        .filter(|c| (400..600).contains(c))
        .unwrap_or(502);
    (status, json!({ "error": e }).to_string())
}

// ---- The call ----------------------------------------------------------------

/// A provider call with everything decided and allowed: the provider,
/// its key, the request body ready to serialize and the registry
/// snapshot the reply is read against. Built once by [`prepare_call`];
/// [`call_model`] sends it whole and [`stream_model`] streams it.
struct ReadyCall {
    p: Provider,
    wire_model: String,
    key: Zeroizing<String>,
    url: String,
    openrouter: bool,
    search_route: crate::tools::search_route::SearchRoute,
    anthropic_web_fetch: bool,
    /// The models the request names, the pick first.
    sent: Vec<String>,
    /// What the request carries, which the grant has to cover.
    data: Vec<DataClass>,
    reg: Arc<Registry>,
    body: Value,
    call_timeout: Option<Duration>,
}

impl ReadyCall {
    fn headers(&self) -> Vec<(String, String)> {
        let mut betas = Vec::new();
        if self.anthropic_web_fetch {
            betas.push("web-fetch-2025-09-10");
        }
        if self.body["thinking"]["block_binding"].is_object() {
            betas.push(THINKING_BINDING_BETA);
        }
        self.p.headers_for(&self.key, self.search_route, &betas)
    }

    /// A free model on OpenRouter, which every request to must pass the gate for.
    fn free(&self) -> bool {
        self.openrouter && is_free_model(&self.wire_model)
    }

    /// OpenRouter answers HTTP 200 and then fails: the status and the error it
    /// put in the body. (The 200's headers say nothing about the error; its
    /// own are inside it.)
    fn error_inside(&self, body: &str) -> Option<(u16, String)> {
        if !self.openrouter {
            return None;
        }
        let v: Value = serde_json::from_str(body).ok()?;
        [&v["error"], &v["choices"][0]["error"]]
            .into_iter()
            .find(|e| e.is_object())
            .map(error_with_status)
    }

    /// The provider, its key and your grant are still what this was built on.
    fn still_allowed(&self, config_dir: &Path) -> bool {
        let ledger = ConsentLedger::load(config_dir);
        provider(config_dir, &self.p.id).is_some_and(|p| p.base_url == self.p.base_url)
            && key(config_dir, &self.p.id).is_some_and(|k| *k == *self.key)
            && ledger.locked().is_none()
            && ledger
                .destination_grant(&self.p.dest(), &self.data)
                .is_some()
    }

    /// Wait for a free request's turn. Anything else goes at once. After a
    /// wait, a request OpenRouter may no longer have is not sent.
    fn admit(
        &self,
        config_dir: &Path,
        class: &str,
        cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<Option<free_gate::Sent>, ClientError> {
        if !self.free() {
            return Ok(None);
        }
        let sent = free_gate::admit(config_dir, &self.p, class, cancel, sink)?;
        if sent.waited && !self.still_allowed(config_dir) {
            sent.take_back();
            return Err(ClientError::Protocol(
                "OpenRouter's connection changed while this waited, so it was not sent.".into(),
            ));
        }
        Ok(Some(sent))
    }

    /// The error a failed reply is, with what it says about the account noted.
    fn failed(
        &self,
        config_dir: &Path,
        model: &str,
        status: u16,
        body: &str,
        headers: &[(String, String)],
        cancel: &CancelToken,
    ) -> ClientError {
        let limit = self
            .free()
            .then(|| free_gate::failed(config_dir, &self.p, status, body, headers, cancel))
            .flatten();
        // A limit on the free pool lives in its own budget. The ledger's pause
        // and re-read are for the rest.
        if limit.is_none() || limit == Some(ClientError::FreePool(FreeStop::NoCredit)) {
            self.note_error(config_dir, model, status, body, headers);
        }
        limit.unwrap_or_else(|| error_of(status, body, headers, self.openrouter))
    }

    /// An error reply is account news: the quota ledger stamps it, and a key
    /// OpenRouter no longer takes reads "Reconnect needed" in Settings.
    fn note_error(
        &self,
        config_dir: &Path,
        model: &str,
        status: u16,
        body: &str,
        headers: &[(String, String)],
    ) {
        if self.openrouter && status == 401 {
            openrouter::note_refused_key(config_dir, &self.p, &self.key);
        }
        super::quota::note_provider_error(
            config_dir,
            &self.p,
            model,
            status,
            body,
            headers,
            nyx_core::now_ms(),
        );
    }

    /// Whether a refused request is worth sending again: the reply's error
    /// names a field that only shows or keeps thinking, or that asks for a
    /// stream, and the body now goes without it. Every yes takes something
    /// out, so this ends.
    fn drop_refused(&mut self, status: u16, reply: &str) -> bool {
        matches!(status, 400 | 422) && drop_refused_field(&mut self.body, reply)
    }
}

/// Take out of an OpenAI `body` the reasoning another account sealed.
pub(crate) fn drop_sealed_reasoning(body: &mut serde_json::Map<String, Value>) -> bool {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return false;
    };
    let before = input.len();
    input.retain(|i| i["type"] != "reasoning");
    input.len() < before
}

/// Take out of `body` the optional field that `reply`, an error, is about.
fn drop_refused_field(body: &mut Value, reply: &str) -> bool {
    let error = reply.to_ascii_lowercase();
    let Some(fields) = body.as_object_mut() else {
        return false;
    };
    // Thinking blocks Anthropic can no longer match to their chat: the answer
    // goes on without them.
    if error.contains("signature") || error.contains("cannot be modified") {
        let mut dropped = false;
        let messages = fields.get_mut("messages").and_then(Value::as_array_mut);
        for m in messages.into_iter().flatten() {
            if let Some(blocks) = m["content"].as_array_mut() {
                let before = blocks.len();
                blocks.retain(|b| !is_thinking_block(b));
                dropped |= blocks.len() < before;
            }
        }
        // Gemini's sit on the calls, which can't go without one.
        let contents = fields.get_mut("contents").and_then(Value::as_array_mut);
        for part in contents
            .into_iter()
            .flatten()
            .filter_map(|m| m["parts"].as_array_mut())
            .flatten()
        {
            if let Some(signature) = part.get_mut("thoughtSignature") {
                dropped |= *signature != NO_SIGNATURE;
                *signature = json!(NO_SIGNATURE);
            }
        }
        if dropped {
            return true;
        }
    }
    if error.contains("encrypted") && drop_sealed_reasoning(fields) {
        return true;
    }
    // An OpenAI account that isn't verified gets no reasoning summaries.
    if error.contains("summar") {
        let reasoning = fields.get_mut("reasoning").and_then(Value::as_object_mut);
        if reasoning.is_some_and(|r| r.remove("summary").is_some()) {
            return true;
        }
    }
    if error.contains("think") || error.contains("thought") {
        for field in ["thinking", "generationConfig"] {
            if fields.remove(field).is_some() {
                return true;
            }
        }
    }
    // The field itself: a gateway's error often speaks of its "upstream".
    if error
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| matches!(word, "stream" | "streaming" | "stream_options"))
    {
        if fields.remove("stream_options").is_some() {
            return true;
        }
        if fields.get("stream") == Some(&json!(true)) {
            fields.insert("stream".into(), json!(false));
            return true;
        }
    }
    false
}

/// What [`prepare_call`] settled: a turn answered on this computer (a
/// held reply; nothing was sent), or the call ready to go out.
enum Prep {
    Held(Box<TurnOutput>),
    Ready(Box<ReadyCall>),
}

/// Everything a provider call does before the wire: the guards, the
/// grant (one egress line, `span_id` on it; with no grant the send rail
/// refuses and nothing is sent) and the body.
/// `stream` asks the provider for its event stream. `free` names the free
/// models of the request, `model` first ([`in_free_order`]); it names none for
/// any other call.
#[allow(clippy::too_many_arguments)]
fn prepare_call(
    config_dir: &Path,
    class: &str,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    data: &[DataClass],
    span_id: &str,
    cancel: &CancelToken,
    stream: bool,
    native_failed: bool,
    free: &FreeAsk,
) -> Result<Prep, ClientError> {
    use crate::tools::search_route::{
        classify_provider, is_x_query, latest_user_text, openrouter_opt_in, resolve, RouteCtx,
    };
    let (pid, wire_model) = split_provider_model(model)
        .ok_or_else(|| ClientError::Protocol(format!("`{model}` is not a provider model")))?;
    let p = provider(config_dir, pid)
        .ok_or_else(|| ClientError::Protocol(format!("no provider `{pid}`")))?;
    // Playbooks 8, the last line: a caller that skipped the router still never
    // sends a banned ask, or an 18+ chat to a provider that bans adult chat.
    let mut req = std::borrow::Cow::Borrowed(req);
    super::adult::scrub(&mut req.to_mut().input);
    if let Some(held) = super::adult::held_reply(&req.input) {
        return Ok(Prep::Held(Box::new(held)));
    }
    if let Some(held) = super::coaching::held_reply(class, &req.input) {
        return Ok(Prep::Held(Box::new(held)));
    }
    let to = dest(config_dir, model);
    if super::adult::to_local(&req.input, to) {
        return Err(ClientError::Protocol(format!(
            "18+ chats run only on this computer's model, so this chat was not sent to {}",
            nyx_core::adult_guard::dest_name(to)
        )));
    }
    let openrouter = p.is_openrouter();
    let local_only = crate::code_panel::app_wide_local_only(config_dir)
        || crate::code_panel::session_local_only(&req.conversation_id);
    let user_text = latest_user_text(&req.input);
    let provider_kind = classify_provider(to, Some(p.kind), wire_model);
    let search_route = resolve(&RouteCtx {
        provider: provider_kind,
        model: wire_model,
        hosted_allowed: req.hosted_search,
        offline: nyx_core::offline::enabled(),
        local_only,
        chat_only: false,
        lean_coding: false,
        native_failed,
        // OpenRouter's own web search costs credit on a free model too.
        openrouter_opt_in: !is_free_model(wire_model) && openrouter_opt_in(config_dir),
        x_intent: is_x_query(&user_text),
    });
    let shown = super::policy::shows_thinking(class);
    let search_route = if shown && !native_failed {
        with_thoughts(search_route, provider_kind, wire_model)
    } else {
        search_route
    };
    // Nyx stays the assistant persona; the provider model is identified
    // separately so it can be named truthfully when asked.
    super::identity::stamp(&mut req.to_mut().input, model, None, effort);
    let key = key(config_dir, &p.id)
        .ok_or_else(|| ClientError::Protocol(format!("no key for {}: add it in Settings", p.id)))?;
    let url = p.call_url_for(search_route, wire_model, stream);
    let egress = EgressReq {
        span_id,
        ..EgressReq::new(&url, data)
    };
    if let GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } =
        guard_provider(config_dir, &egress)
    {
        return Err(ClientError::Protocol(reason));
    }
    if cancel.is_cancelled() {
        return Err(ClientError::Cancelled);
    }
    let (reg, profiles) = super::live::snapshot(config_dir);
    let max_output = reg.get(model).and_then(|r| r.meta.max_output);
    let (mut body, anthropic_web_fetch) = request_body_for(
        search_route,
        p.kind,
        wire_model,
        effort,
        &req,
        max_output,
        to,
    );
    // A model that reasons but lists no efforts: ask for the thinking the chat shows.
    let meta = reg.get(model).map(|r| &r.meta);
    let reasons = meta.and_then(|m| m.reasoning) == Some(true);
    if openrouter && reasons && effort.is_none() && shown {
        body["reasoning"] = json!({"enabled": true});
    }
    if let Some(meta) = meta.filter(|_| openrouter) {
        fit_openrouter_body(&mut body, meta);
    }
    let mut sent = vec![wire_model.to_string()];
    if !free.models.is_empty() {
        sent = free.models.clone();
        fit_free_body(config_dir, &mut body, free, class);
    } else if openrouter {
        sent.extend(
            call_backup(config_dir, &reg, &profiles, class, model, &body, &req)
                .as_deref()
                .and_then(split_provider_model)
                .map(|(_, m)| m.to_string()),
        );
    }
    if openrouter {
        let mut routing = routing();
        let names: Vec<&str> = sent.iter().map(String::as_str).collect();
        if routing.data.is_empty() && super::free_roster::collects(config_dir, &names) {
            routing.data = "allow".into();
        }
        apply_openrouter_routing(&mut body, &routing);
        if is_free_model(wire_model) && !needs_exact_fields(&body) {
            // Nothing in it that a server could quietly ignore: any free
            // server of the model may take it.
            if let Some(provider) = body["provider"].as_object_mut() {
                provider.remove("require_parameters");
            }
        }
        apply_openrouter_picks(&mut body, &sent, &req.conversation_id);
    }
    // The same for a Claude model, which thinks only when asked to.
    let claude = p.kind == ProviderKind::Anthropic;
    if claude && effort.is_none() && shown && body["thinking"].is_null() {
        // The thinking comes out of the same allowance as the answer.
        if claude_version(wire_model) >= Some((3, 7)) {
            let room = max_output.filter(|m| *m > 0);
            body["max_tokens"] = json!(ANTHROPIC_THINKING_MAX_TOKENS.min(room.unwrap_or(u64::MAX)));
        }
        ask_for_thinking(&mut body, wire_model, Some("low"));
    }
    // Gemini's stream is its own address, with nothing in the body.
    if stream && !url.contains(":streamGenerateContent") {
        body["stream"] = json!(true);
        // The usage chunk (OpenRouter's cost included) comes last, after the
        // finish reason, and only when asked for.
        if url.ends_with("/chat/completions") {
            body["stream_options"] = json!({"include_usage": true});
        }
    }
    crate::harness::replay::note_request(config_dir, &body);
    Ok(Prep::Ready(Box::new(ReadyCall {
        p,
        wire_model: wire_model.to_string(),
        key,
        url,
        openrouter,
        search_route,
        anthropic_web_fetch,
        sent,
        data: data.to_vec(),
        reg,
        body,
        call_timeout: req.call_timeout,
    })))
}

/// The route for a turn whose thoughts the chat shows. OpenAI and Gemini hand
/// thoughts over only on their own API, never on `/chat/completions`, so their
/// models that think are called there even when the app does the searching.
fn with_thoughts(
    route: crate::tools::search_route::SearchRoute,
    provider: crate::tools::search_route::SearchProvider,
    wire_model: &str,
) -> crate::tools::search_route::SearchRoute {
    use crate::tools::search_route::{SearchProvider, SearchRoute};
    match (route, provider) {
        (SearchRoute::LocalChain, SearchProvider::OpenAi) if openai_reasons(wire_model) => {
            SearchRoute::OpenAiLocal
        }
        (SearchRoute::LocalChain, SearchProvider::GoogleGemini) if gemini_thinks(wire_model) => {
            SearchRoute::GeminiLocal
        }
        _ => route,
    }
}

/// Whether a failed call may go again over `/chat/completions`: it used the
/// provider's own API or its hosted search.
fn has_plainer_route(config_dir: &Path, class: &str, model: &str, req: &ResponsesRequest) -> bool {
    use crate::tools::search_route::{classify_provider, SearchRoute};
    let own_api = split_provider_model(model).is_some_and(|(_, wire_model)| {
        let provider = classify_provider(dest(config_dir, model), None, wire_model);
        with_thoughts(SearchRoute::LocalChain, provider, wire_model) != SearchRoute::LocalChain
    });
    req.hosted_search || (own_api && super::policy::shows_thinking(class))
}

fn note_openrouter_source(route: crate::tools::search_route::SearchRoute, turn: &mut TurnOutput) {
    if route == crate::tools::search_route::SearchRoute::OpenRouterNative
        && !turn.sources.is_empty()
    {
        turn.push_search_source(crate::tools::search_route::SOURCE_OPENROUTER_WEB);
    }
}

fn parse_turn_for_route(
    route: crate::tools::search_route::SearchRoute,
    kind: ProviderKind,
    body: &str,
) -> Result<TurnOutput, ClientError> {
    use crate::tools::search_route::SearchRoute;
    let mut turn = match route {
        SearchRoute::OpenAiNative | SearchRoute::OpenAiLocal => parse_openai_responses_reply(body)?,
        SearchRoute::GeminiNative | SearchRoute::GeminiLocal => parse_gemini_reply(body)?,
        _ => match kind {
            ProviderKind::OpenAiCompatible => parse_openai_reply(body)?,
            ProviderKind::Anthropic => parse_anthropic_reply(body)?,
        },
    };
    note_openrouter_source(route, &mut turn);
    Ok(turn)
}

fn native_http_fallback_worthy(err: &ClientError) -> bool {
    crate::tools::search_route::is_native_search_error(err)
        || matches!(
            err,
            ClientError::Protocol(m)
                if m.starts_with("HTTP 400")
                    || m.starts_with("HTTP 404")
                    || m.starts_with("HTTP 422")
        )
}

/// The egress gate for a request sent a second time, on its own line.
fn allow_again(
    config_dir: &Path,
    ready: &ReadyCall,
    data: &[DataClass],
    span_id: &str,
) -> Result<(), ClientError> {
    let egress = EgressReq {
        span_id,
        ..EgressReq::new(&ready.url, data)
    };
    match guard_provider(config_dir, &egress) {
        GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } => {
            Err(ClientError::Protocol(reason))
        }
        _ => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
fn call_model_once(
    config_dir: &Path,
    class: &str,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    data: &[DataClass],
    span_id: &str,
    cancel: &CancelToken,
    native_failed: bool,
    free: &FreeAsk,
) -> Result<(TurnOutput, crate::tools::search_route::SearchRoute), ClientError> {
    let mut ready = match prepare_call(
        config_dir,
        class,
        model,
        effort,
        req,
        data,
        span_id,
        cancel,
        false,
        native_failed,
        free,
    )? {
        Prep::Held(turn) => return Ok((*turn, crate::tools::search_route::SearchRoute::Disabled)),
        Prep::Ready(r) => r,
    };
    let route = ready.search_route;
    let (r, sent) = loop {
        let sent = ready.admit(config_dir, class, cancel, &mut |_| {})?;
        super::free_roster::check_send(config_dir, &ready.url, &ready.body)?;
        let body = ready.body.to_string();
        let r = transport_for(config_dir)
            .post_within(&ready.url, &ready.headers(), &body, ready.call_timeout)
            .map_err(|e| ClientError::Transport(nyx_core::redact_secrets(&e)))?;
        // Cancelled while on the wire (a replaced or timed-out request): drop the reply.
        if cancel.is_cancelled() {
            return Err(ClientError::Cancelled);
        }
        if !ready.drop_refused(r.status, &r.body) {
            break (r, sent);
        }
        allow_again(config_dir, &ready, data, span_id)?;
    };
    if !(200..300).contains(&r.status) {
        // A limit, an empty account or a refused key is account news, not
        // just a failed call: the quota ledger stamps it (an Anthropic
        // bench, an OpenRouter re-read) while the reply is in hand.
        return Err(ready.failed(config_dir, model, r.status, &r.body, &r.headers, cancel));
    }
    if let Some((status, body)) = ready.error_inside(&r.body) {
        return Err(ready.failed(config_dir, model, status, &body, &[], cancel));
    }
    let mut turn = parse_turn_for_route(route, ready.p.kind, &r.body)?;
    if let Some(sent) = sent {
        sent.answered();
    }
    if ready.p.kind == ProviderKind::Anthropic {
        note_anthropic_turn(
            config_dir,
            &ready,
            model,
            &mut turn,
            anthropic_cache_write(&r.body),
            &r.headers,
        );
    }
    // The next request names the model as the provider does ([`openai_body`]):
    // the backup's thinking goes back to the backup.
    let answered: Option<String> = serde_json::from_str::<Value>(&r.body)
        .ok()
        .and_then(|v| v["model"].as_str().map(str::to_string));
    tag_reasoning(&mut turn, &ready, answered.as_deref());
    Ok((turn, route))
}

/// Send one routed call to a provider you added: `model` is its registry id
/// (`<provider>/<model>`), `effort` the router's pick from that model's own
/// list, `class` the call's class (an OpenRouter call's backup is ranked for
/// it). It goes only under your grant (one egress line, `span_id` on it);
/// with no grant the send rail refuses it and nothing is sent.
pub fn call_model(
    config_dir: &Path,
    class: &str,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    data: &[DataClass],
    span_id: &str,
    cancel: &CancelToken,
) -> Result<TurnOutput, ClientError> {
    in_free_order(
        config_dir,
        class,
        model,
        effort,
        req,
        cancel,
        &mut |model, effort, req, free| {
            // A free answer is streamed for a helper too: a slow model that
            // is still writing then doesn't look like one that hangs.
            let sent = if super::free_roster::free_wire(model).is_some() {
                let sink = &mut |_| {};
                stream_model_direct(
                    config_dir, class, model, effort, req, data, span_id, cancel, sink, free,
                )
            } else {
                call_model_direct(
                    config_dir, class, model, effort, req, data, span_id, cancel, free,
                )
            };
            (sent, false)
        },
    )
}

/// The free models one request may name, and the length they all allow. Any
/// other call names none.
#[derive(Default)]
struct FreeAsk {
    models: Vec<String>,
    max_tokens: u64,
    /// Which of them the reply says is answering.
    answering: std::cell::RefCell<Option<String>>,
}

impl FreeAsk {
    fn note_answering(&self, model: Option<&str>) {
        if let Some(m) = model {
            *self.answering.borrow_mut() = Some(m.to_string());
        }
    }

    /// Where in the request's list the model that answered is; the first,
    /// which OpenRouter asks first, when the reply didn't say.
    fn place(&self) -> usize {
        let said = self.answering.borrow();
        said.as_deref()
            .and_then(|m| self.models.iter().position(|w| w == m))
            .unwrap_or(0)
    }
}

/// Sends one call: its outcome, and whether any of the reply already showed.
type SendFn<'a> = &'a mut dyn FnMut(
    &str,
    Option<&str>,
    &ResponsesRequest,
    &FreeAsk,
) -> (Result<TurnOutput, ClientError>, bool);

/// Send a call to `model`, and while only free models may answer, on to the
/// next free model when one is gone, down, or gave no real answer. The request
/// is first made to fit every model that may get it ([`super::free_fit`]).
/// `send` gets the model, its effort, the request and the free models it may
/// name, and says whether any of the answer already showed: then the call ends
/// there. Every model is asked at most once.
#[allow(clippy::too_many_arguments)]
fn in_free_order(
    config_dir: &Path,
    class: &str,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    cancel: &CancelToken,
    send: SendFn<'_>,
) -> Result<TurnOutput, ClientError> {
    use super::free_roster::{self, Skip};
    let routed = free_gate::routed();
    let Some(first) =
        free_roster::free_wire(model).filter(|_| routed.is_some() || free_roster::on(config_dir))
    else {
        return send(model, effort, req, &FreeAsk::default()).0;
    };
    let _step = free_gate::StepScope::enter_if_none();
    let mut req = req.clone();
    super::free_fit::slim_tools(&mut req, class);
    let private = super::private_text::found(&req.input);
    let mut need = free_roster::need_of(&req);
    // What is too long is made to fit below, so length rules nobody out here.
    let any_length = Need {
        ctx_tokens: 0,
        ..need
    };
    let now = nyx_core::now_ms();
    let mut order = free_roster::next(config_dir, &any_length, Some(first), private, now);
    if let Some(r) = &routed {
        // With somebody better to ask, a free model too weak for the step is
        // no backup.
        order.retain(|wire| !r.escape || wire == first || r.able.contains(wire));
    }
    let roster = free_list::load(config_dir);
    if !order.is_empty() {
        super::free_fit::fit(&roster, &mut order, &mut req, class)?;
        need = free_roster::need_of(&req);
    }
    if let Some(r) = &routed {
        need = super::cost_aware::with_room(need);
        order.retain(|wire| super::cost_aware::may_send(wire, &need, r.private || private));
    }
    // One more free model at most when a paid or local one could answer.
    let mut second = routed.as_ref().is_none_or(|r| !r.escape) || order.len() > 1;
    let bounded = routed.is_some_and(|r| r.escape);
    let mut asked_again = false;
    let mut failed = None;
    while !order.is_empty() {
        let mut free = FreeAsk {
            models: free_roster::request_models(config_dir, &order),
            ..FreeAsk::default()
        };
        // Its thinking goes back to the model that wrote it, so a request
        // that carries some names that model alone.
        if req
            .input
            .iter()
            .any(|i| i.reasoning_details(&order[0]).is_some())
        {
            free.models.truncate(1);
        }
        free.max_tokens = super::free_fit::room(&roster, &free.models, class).output;
        let id = provider_model_id(openrouter::ID, &order[0]);
        // The effort was picked for `model` from its own list.
        let effort = effort.filter(|_| order[0] == first);
        let (sent, showed) = send(&id, effort, &req, &free);
        let err = match sent {
            Ok(mut turn) => {
                let whole = repair_calls(&mut turn) && says_something(&turn);
                if whole {
                    crate::free_response_cache::note_free_answer(&turn);
                }
                // Someone better takes a step over itself (`cost_aware::exit`).
                if whole
                    || showed
                    || bounded
                    || order.len() < 2
                    || asked_again
                    || cancel.is_cancelled()
                    || !free_gate::take_retry()
                {
                    return Ok(turn);
                }
                asked_again = true;
                order.remove(free.place());
                continue;
            }
            Err(err) if showed => {
                return Err(free_cut(config_dir, &order[free.place()], err));
            }
            Err(err) => err,
        };
        let Some(skip) = free_roster::skip(&err) else {
            return Err(err);
        };
        let gone: Vec<String> = match skip {
            Skip::One => order.drain(..1).collect(),
            Skip::Answering => vec![order.remove(free.place())],
            Skip::All => order.drain(..free.models.len()).collect(),
        };
        for wire in gone {
            let id = provider_model_id(openrouter::ID, &wire);
            super::live::cool_down_for(config_dir, &id, &err, nyx_core::now_ms());
        }
        let costs = skip == Skip::Answering || matches!(err, ClientError::FreeModelBusy { .. });
        if costs && !free_gate::take_retry() {
            return Err(err);
        }
        if bounded && !std::mem::take(&mut second) {
            return Err(err);
        }
        failed = Some(err);
    }
    Err(failed.unwrap_or_else(|| ClientError::Protocol(free_roster::none_left(&need).into())))
}

/// A free model stopped after part of its answer showed. It rests, so the step
/// goes on with the next one ([`free_gate::take_cut`]).
fn free_cut(config_dir: &Path, wire: &str, err: ClientError) -> ClientError {
    // A stop, a refusal and a limit on every free model end the answer there.
    if matches!(
        err,
        ClientError::Cancelled | ClientError::Refused { .. } | ClientError::FreePool(_)
    ) {
        return err;
    }
    let id = provider_model_id(openrouter::ID, wire);
    super::live::cool_down_for(config_dir, &id, &err, nyx_core::now_ms());
    free_gate::note_cut();
    match err {
        ClientError::CutOff(_) => err,
        other => ClientError::CutOff(other.to_string()),
    }
}

/// Whether a finished turn has words, a call, or was cut at its length: the
/// run loop knows how to go on from that.
fn says_something(turn: &TurnOutput) -> bool {
    turn.truncated || !turn.calls.is_empty() || !turn.text.trim().is_empty()
}

/// Mend the arguments of `turn`'s calls where only one reading is possible.
/// `false` when some still can't be read.
pub(super) fn repair_calls(turn: &mut TurnOutput) -> bool {
    if turn.truncated {
        return true;
    }
    let mut whole = true;
    for call in &mut turn.calls {
        if crate::tools::args_parse(&call.arguments) {
            continue;
        }
        match only_object(&call.arguments) {
            Some(args) => call.arguments = args,
            None => whole = false,
        }
    }
    whole
}

/// The one JSON object in `text`, when nothing around it could be another.
fn only_object(text: &str) -> Option<String> {
    const BRACKETS: [char; 4] = ['{', '}', '[', ']'];
    let start = text.find(BRACKETS)?;
    let mut read = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
    let object = read.next()?.ok().filter(Value::is_object)?;
    let after = &text[start + read.byte_offset()..];
    (!after.contains(BRACKETS)).then(|| object.to_string())
}

#[allow(clippy::too_many_arguments)]
fn call_model_direct(
    config_dir: &Path,
    class: &str,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    data: &[DataClass],
    span_id: &str,
    cancel: &CancelToken,
    free: &FreeAsk,
) -> Result<TurnOutput, ClientError> {
    match call_model_once(
        config_dir, class, model, effort, req, data, span_id, cancel, false, free,
    ) {
        Ok((turn, route))
            if route.is_native()
                && turn.native_search_error().is_some()
                && turn.text.trim().is_empty()
                && turn.calls.is_empty() =>
        {
            call_model_once(
                config_dir, class, model, effort, req, data, span_id, cancel, true, free,
            )
            .map(|(fallback_turn, _)| fallback_turn)
        }
        Ok((turn, _)) => Ok(turn),
        Err(err)
            if native_http_fallback_worthy(&err)
                && has_plainer_route(config_dir, class, model, req) =>
        {
            call_model_once(
                config_dir, class, model, effort, req, data, span_id, cancel, true, free,
            )
            .map(|(fallback_turn, _)| fallback_turn)
        }
        Err(err) => Err(err),
    }
}

/// Hand `turn` to the chat in one piece, its thinking first: a reply that
/// came whole.
fn show_whole(turn: &TurnOutput, sink: &mut dyn FnMut(StreamEvent)) {
    for thought in turn.thoughts() {
        sink(StreamEvent::ReasoningDelta(thought));
    }
    if !turn.text.is_empty() {
        sink(StreamEvent::TextDelta(turn.text.clone()));
    }
}

#[allow(clippy::too_many_arguments)]
fn stream_model_once(
    config_dir: &Path,
    class: &str,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    data: &[DataClass],
    span_id: &str,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
    native_failed: bool,
    free: &FreeAsk,
) -> Result<(TurnOutput, crate::tools::search_route::SearchRoute), ClientError> {
    let mut ready = match prepare_call(
        config_dir,
        class,
        model,
        effort,
        req,
        data,
        span_id,
        cancel,
        true,
        native_failed,
        free,
    )? {
        Prep::Held(turn) => {
            show_whole(&turn, sink);
            return Ok((*turn, crate::tools::search_route::SearchRoute::Disabled));
        }
        Prep::Ready(r) => r,
    };
    let route = ready.search_route;
    // Stop hangs up the socket even before the first byte, so the provider
    // stops generating (and billing) a reply nobody will read.
    let stop = cancel.stop_switch();
    let (mut s, sent) = loop {
        let sent = ready.admit(config_dir, class, cancel, sink)?;
        super::free_roster::check_send(config_dir, &ready.url, &ready.body)?;
        let body = ready.body.to_string();
        let opened = nyx_core::http::with_stop(&stop, || {
            transport_for(config_dir).post_streamed(
                &ready.url,
                &ready.headers(),
                &body,
                ready.call_timeout,
            )
        });
        // Cancelled while the stream opened: drop it unread.
        if cancel.is_cancelled() {
            return Err(ClientError::Cancelled);
        }
        let mut s = opened.map_err(|e| ClientError::Transport(nyx_core::redact_secrets(&e)))?;
        if (200..300).contains(&s.status) {
            break (s, sent);
        }
        // The stream never started: the body is the error, read whole,
        // and the quota ledger stamps it like any failed call.
        let mut text = String::new();
        s.reader
            .by_ref()
            .take(BODY_CAP)
            .read_to_string(&mut text)
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        if ready.drop_refused(s.status, &text) {
            allow_again(config_dir, &ready, data, span_id)?;
            continue;
        }
        return Err(ready.failed(config_dir, model, s.status, &text, &s.headers, cancel));
    };
    let headers = std::mem::take(&mut s.headers);
    let mut st = stream_fold(route, ready.p.kind, ready.openrouter);
    let read = read_stream(s.reader, cancel, sink, st.as_mut());
    free.note_answering(st.model());
    // An error on the stream is account news like any failed call: the quota
    // ledger stamps it with the status it carried.
    let read = match st.error_status() {
        Some((status, body)) if ready.free() => {
            Err(ready.failed(config_dir, model, status, &body, &[], cancel))
                .map_err(|e| cut_off_if_shown(st.shown(), e))
        }
        Some((status, body)) => {
            ready.note_error(config_dir, model, status, &body, &headers);
            read
        }
        None => read,
    };
    let Folded {
        mut turn,
        model: answered,
        cache_write,
    } = match read? {
        // The whole reply came instead of a stream. (A stream of keep-alives
        // alone is not JSON, and ends as a disconnect.)
        Some(v) => {
            let body = v.to_string();
            if let Some((status, body)) = ready.error_inside(&body) {
                return Err(ready.failed(config_dir, model, status, &body, &[], cancel));
            }
            let turn = parse_turn_for_route(route, ready.p.kind, &body)?;
            show_whole(&turn, sink);
            free.note_answering(v["model"].as_str());
            Folded {
                turn,
                model: v["model"].as_str().map(str::to_string),
                cache_write: anthropic_cache_write(&body),
            }
        }
        None => {
            let shown = st.shown();
            st.end().map_err(|e| cut_off_if_shown(shown, e))?
        }
    };
    if let Some(sent) = sent {
        sent.answered();
    }
    note_openrouter_source(route, &mut turn);
    if ready.p.kind == ProviderKind::Anthropic {
        note_anthropic_turn(config_dir, &ready, model, &mut turn, cache_write, &headers);
    }
    tag_reasoning(&mut turn, &ready, answered.as_deref());
    Ok((turn, route))
}

/// The fold for the stream a call on `route` gets back.
fn stream_fold(
    route: crate::tools::search_route::SearchRoute,
    kind: ProviderKind,
    openrouter: bool,
) -> Box<dyn StreamFold> {
    use crate::tools::search_route::SearchRoute;
    match (route, kind) {
        (SearchRoute::OpenAiNative | SearchRoute::OpenAiLocal, _) => {
            Box::new(ResponsesStream::default())
        }
        (SearchRoute::GeminiNative | SearchRoute::GeminiLocal, _) => {
            Box::new(GeminiStream::default())
        }
        (_, ProviderKind::Anthropic) => Box::new(AnthropicStream::default()),
        (_, ProviderKind::OpenAiCompatible) => Box::new(OpenAiStream {
            openrouter,
            ..Default::default()
        }),
    }
}

/// [`call_model`] for the chat's streamed path: the answer and the thinking
/// reach `sink` as they are written, with the native stream's failure rules
/// (a mid-stream failure before anything showed fails over like any provider
/// error; one after text showed is a cut-off the turn stops with). A host
/// that doesn't stream answers whole, and its reply goes out as one delta,
/// as a held reply does.
pub fn stream_model(
    config_dir: &Path,
    class: &str,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    data: &[DataClass],
    span_id: &str,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
) -> Result<TurnOutput, ClientError> {
    in_free_order(
        config_dir,
        class,
        model,
        effort,
        req,
        cancel,
        &mut |model, effort, req, free| {
            let mut showed = false;
            let sent = stream_model_direct(
                config_dir,
                class,
                model,
                effort,
                req,
                data,
                span_id,
                cancel,
                &mut |ev| {
                    showed |= matches!(&ev, StreamEvent::TextDelta(t) if !t.is_empty());
                    sink(ev);
                },
                free,
            );
            (sent, showed)
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn stream_model_direct(
    config_dir: &Path,
    class: &str,
    model: &str,
    effort: Option<&str>,
    req: &ResponsesRequest,
    data: &[DataClass],
    span_id: &str,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
    free: &FreeAsk,
) -> Result<TurnOutput, ClientError> {
    let mut streamed_any = false;
    let first = stream_model_once(
        config_dir,
        class,
        model,
        effort,
        req,
        data,
        span_id,
        cancel,
        &mut |ev| {
            if matches!(&ev, StreamEvent::TextDelta(t) if !t.is_empty()) {
                streamed_any = true;
            }
            sink(ev);
        },
        false,
        free,
    );
    match first {
        Ok((turn, route))
            if !streamed_any
                && route.is_native()
                && turn.native_search_error().is_some()
                && turn.text.trim().is_empty()
                && turn.calls.is_empty() =>
        {
            stream_model_once(
                config_dir, class, model, effort, req, data, span_id, cancel, sink, true, free,
            )
            .map(|(fallback_turn, _)| fallback_turn)
        }
        Ok((turn, _)) => Ok(turn),
        Err(err)
            if !streamed_any
                && native_http_fallback_worthy(&err)
                && has_plainer_route(config_dir, class, model, req) =>
        {
            stream_model_once(
                config_dir, class, model, effort, req, data, span_id, cancel, sink, true, free,
            )
            .map(|(fallback_turn, _)| fallback_turn)
        }
        Err(err) => Err(err),
    }
}

/// Claude's account state rides on its replies, streamed or whole:
/// rate-limit headers and usage for the local spend ledger (quota.rs).
/// The turn is priced at its whole input too, since Anthropic's
/// `input_tokens` leaves out cache reads and writes, which the cost
/// meter and the weekly cap would otherwise read as a cached subset.
fn note_anthropic_turn(
    config_dir: &Path,
    ready: &ReadyCall,
    model: &str,
    turn: &mut TurnOutput,
    write: CacheWrite,
    headers: &[(String, String)],
) {
    let cache_write = write.tokens;
    // A write shows which cache the reply used: Anthropic's 1 hour cache, or
    // its documented 5 minute default for a plain `ephemeral` breakpoint.
    if cache_write > 0 {
        super::switch_cost::note_cache_lifetime(
            model,
            if write.one_hour {
                super::switch_cost::ANTHROPIC_LONG_CACHE_MS
            } else {
                super::switch_cost::DEFAULT_CACHE_LIFETIME_MS
            },
        );
    }
    let prices = ready
        .reg
        .get(model)
        .map(|rec| rec.meta.prices.clone())
        .filter(|p| !p.is_empty());
    let u = &turn.usage;
    if let Some(ticks) = prices.as_ref().and_then(|p| {
        nyx_core::model_registry::quota::anthropic_call_ticks(
            p,
            u.input_tokens,
            u.output_tokens,
            u.cached_tokens,
            cache_write,
        )
    }) {
        turn.usage.cost_in_usd_ticks = ticks;
    }
    super::quota::note_anthropic_reply(
        config_dir,
        prices.as_ref(),
        &turn.usage,
        cache_write,
        headers,
        nyx_core::now_ms(),
    );
}

/// The connection check's data: synthetic chat text, nothing of yours.
const PROBE_DATA: &[DataClass] = &[DataClass::Chat];

/// Ask `model` for one word, for the connection check you started, and say
/// whether it answered with it. It goes out only under a grant that already
/// covers [`PROBE_DATA`] (nothing here parks a card), with no OpenRouter
/// backup, so the answer is the model's own.
pub fn probe_model(config_dir: &Path, model: &str, span_id: &str) -> Result<bool, ClientError> {
    // A model that always thinks gets Low effort and room to think first,
    // or its probe could spend the whole allowance before it answers.
    let thinks = always_thinks(model);
    let effort = thinks.then_some("low");
    let req = ResponsesRequest {
        text_format: None,
        model: model.to_string(),
        effort: effort.map(str::to_string),
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(
                "Reply with the single word: ready".into(),
            )],
        }],
        conversation_id: String::new(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: Some(Duration::from_secs(60)),
    };
    let cancel = CancelToken::new();
    let mut ready = match prepare_call(
        config_dir,
        PROBE_CLASS,
        model,
        effort,
        &req,
        PROBE_DATA,
        span_id,
        &cancel,
        false,
        false,
        &FreeAsk::default(),
    )? {
        // Held back before the wire (a cancel, a spend hold): that says
        // nothing about the model.
        Prep::Held(_) => return Err(ClientError::Protocol("the probe was held".into())),
        Prep::Ready(r) => r,
    };
    // The model's own answer: no backup to stand in for it.
    if let Some(body) = ready.body.as_object_mut() {
        body.remove("models");
        let room = if thinks {
            PROBE_THINKING_MAX_TOKENS
        } else {
            PROBE_MAX_TOKENS
        };
        body.insert("max_tokens".into(), json!(room));
    }
    let streams = ready.free();
    if streams {
        ready.body["stream"] = json!(true);
        ready.body["stream_options"] = json!({"include_usage": true});
    }
    let sent = ready.admit(config_dir, PROBE_CLASS, &cancel, &mut |_| {})?;
    super::free_roster::check_send(config_dir, &ready.url, &ready.body)?;
    let r = transport_for(config_dir)
        .post_within(
            &ready.url,
            &ready.headers(),
            &ready.body.to_string(),
            ready.call_timeout,
        )
        .map_err(|e| ClientError::Transport(nyx_core::redact_secrets(&e)))?;
    if !(200..300).contains(&r.status) {
        return Err(ready.failed(config_dir, model, r.status, &r.body, &r.headers, &cancel));
    }
    if let Some((status, body)) = ready.error_inside(&r.body) {
        return Err(ready.failed(config_dir, model, status, &body, &[], &cancel));
    }
    let turn = if streams && !r.body.trim_start().starts_with('{') {
        let mut st = stream_fold(ready.search_route, ready.p.kind, true);
        let reader = std::io::Cursor::new(r.body.into_bytes());
        let read = read_stream(reader, &cancel, &mut |_| {}, st.as_mut());
        if let Some((status, body)) = st.error_status() {
            return Err(ready.failed(config_dir, model, status, &body, &[], &cancel));
        }
        read?;
        st.end()?.turn
    } else {
        match ready.p.kind {
            ProviderKind::OpenAiCompatible => parse_openai_reply(&r.body),
            ProviderKind::Anthropic => parse_anthropic_reply(&r.body),
        }?
    };
    if let Some(sent) = sent {
        sent.answered();
    }
    Ok(turn.text.to_ascii_lowercase().contains("ready"))
}

/// The class the check's question is sent under.
const PROBE_CLASS: &str = "background:probe";
/// Room for a probe's answer, thinking included.
const PROBE_MAX_TOKENS: u64 = 512;
/// The same for a model that always thinks ([`always_thinks`]).
const PROBE_THINKING_MAX_TOKENS: u64 = 4_096;

/// A live read of `id`'s model listing with its saved key, for the
/// connection check ([`super::check`]): how many models it lists, or the
/// error its answer maps to. Nothing of yours goes out (the same gate the
/// registry's listing passes, with no data), and the daily OpenRouter
/// cache is skipped: this asks the wire now.
pub fn live_listing(config_dir: &Path, id: &str) -> Result<usize, ClientError> {
    let p = provider(config_dir, id)
        .ok_or_else(|| ClientError::Protocol(format!("no provider `{id}`")))?;
    let key = key(config_dir, &p.id).ok_or_else(|| ClientError::Protocol("no key".into()))?;
    let url = p.models_url();
    if let GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } =
        guard_provider(config_dir, &EgressReq::new(&url, &[]))
    {
        return Err(ClientError::Protocol(reason));
    }
    let r = transport_for(config_dir)
        .get(&url, &p.headers(&key))
        .map_err(|e| ClientError::Transport(nyx_core::redact_secrets(&e)))?;
    if !(200..300).contains(&r.status) {
        return Err(error_of(r.status, &r.body, &r.headers, p.is_openrouter()));
    }
    let rows = match p.kind {
        ProviderKind::OpenAiCompatible => parse_openai_compatible_catalog(&p.id, &r.body),
        ProviderKind::Anthropic => parse_anthropic_catalog(&p.id, &r.body),
    }
    .map_err(ClientError::Protocol)?;
    Ok(rows.len())
}

/// The backup for an OpenRouter call of `class` to `model`: it must take what
/// this request sends (`require_parameters`): tools when it carries them,
/// reasoning when `body` asks for it or the lane reasons, images when it has them.
fn call_backup(
    config_dir: &Path,
    reg: &Registry,
    profiles: &BTreeMap<String, ModelProfile>,
    class: &str,
    model: &str,
    body: &Value,
    req: &ResponsesRequest,
) -> Option<String> {
    let reasoning_sent = body.get("reasoning").is_some();
    let ctx_tokens = crate::compact::estimate_input_tokens(&req.input);
    let needs_image = req
        .input
        .iter()
        .any(|i| matches!(i, InputItem::Message { content, .. } if has_image(content)));
    let need = PickNeed {
        tools: !req.tools.is_empty(),
        reasoning: reasoning_sent || super::lane_needs_reasoning(class),
        ctx_tokens,
    };
    let fit = super::policy::Fit {
        needs_image,
        needs_tools: need.tools,
        ctx_tokens,
        grok_build: false,
    };
    let bench = super::user_bench::load(config_dir);
    let quota = super::quota::standing(config_dir, nyx_core::now_ms());
    openrouter_backup(
        reg,
        profiles,
        &super::table::load_table(config_dir),
        &bench,
        &quota.openrouter,
        class,
        model,
        &need,
        fit,
        nyx_core::now_ms(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct DummyFold {
        events: Vec<Value>,
    }

    impl StreamFold for DummyFold {
        fn event(
            &mut self,
            v: &Value,
            _sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<(), ClientError> {
            self.events.push(v.clone());
            Ok(())
        }

        fn shown(&self) -> bool {
            false
        }

        fn end(self: Box<Self>) -> Result<Folded, ClientError> {
            Ok(Folded::default())
        }
    }

    #[test]
    fn stream_frames_splits_earliest_crlf_or_lf_boundary() {
        let mut buf = b"data: {\"n\":1}\r\n\r\ndata: {\"n\":2}\n\n".to_vec();
        let frames = stream_frames(&mut buf, 0);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["n"], 1);
        assert_eq!(frames[1]["n"], 2);
        assert!(buf.is_empty());
    }

    #[test]
    fn an_openai_content_filter_finish_is_a_refusal_even_after_text_showed() {
        let _retry = super::super::refusal_retry::FilterRetries::set(true);
        let refused = ClientError::Refused {
            message: "its content filter stopped the reply".into(),
        };
        let raw = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Sure, here\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let mut st = OpenAiStream::default();
        let mut shown = String::new();
        read_stream(
            Cursor::new(raw.as_bytes().to_vec()),
            &CancelToken::new(),
            &mut |ev| {
                if let StreamEvent::TextDelta(t) = ev {
                    shown.push_str(&t);
                }
            },
            &mut st,
        )
        .unwrap();
        assert_eq!(shown, "Sure, here");
        let was_shown = st.shown;
        let err = st
            .finish()
            .map_err(|e| cut_off_if_shown(was_shown, e))
            .unwrap_err();
        assert_eq!(err, refused);
        let whole = r#"{"choices":[{"message":{"content":""},"finish_reason":"content_filter"}]}"#;
        assert_eq!(parse_openai_reply(whole).unwrap_err(), refused);
        let stop = r#"{"choices":[{"message":{"content":"Hi"},"finish_reason":"stop"}]}"#;
        assert_eq!(parse_openai_reply(stop).unwrap().text, "Hi");
    }

    #[test]
    fn with_no_local_retry_ready_a_content_filter_finish_keeps_the_reply() {
        let _retry = super::super::refusal_retry::FilterRetries::set(false);
        let raw = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Sure, here\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let mut st = OpenAiStream::default();
        read_stream(
            Cursor::new(raw.as_bytes().to_vec()),
            &CancelToken::new(),
            &mut |_| {},
            &mut st,
        )
        .unwrap();
        let (turn, _) = st.finish().expect("the streamed reply stays");
        assert_eq!(turn.text, "Sure, here");
        assert_eq!(
            turn.calls,
            vec![FunctionCall {
                call_id: "c1".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
            }]
        );
        assert!(!turn.truncated);
        let whole =
            r#"{"choices":[{"message":{"content":"Partly"},"finish_reason":"content_filter"}]}"#;
        assert_eq!(parse_openai_reply(whole).unwrap().text, "Partly");
    }

    /// Hands over one byte a read, so every character and event is split.
    struct ByteByByte(Cursor<Vec<u8>>);

    impl Read for ByteByByte {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }

    #[test]
    fn a_free_answer_split_inside_a_character_arrives_whole() {
        let raw = ": OPENROUTER PROCESSING\n\n\
            data: {\"choices\":[{\"delta\":{\"content\":\"Caf\u{e9} \u{1f30a}\"}}]}\n\n\
            : OPENROUTER PROCESSING\n\n\
            data: {\"choices\":[{\"delta\":{\"content\":\" ok\"},\"finish_reason\":\"stop\"}]}\n\n\
            data: [DONE]\n\n";
        let mut st = stream_fold(
            crate::tools::search_route::SearchRoute::Disabled,
            ProviderKind::OpenAiCompatible,
            true,
        );
        let mut shown = Vec::new();
        let read = read_stream(
            ByteByByte(Cursor::new(raw.as_bytes().to_vec())),
            &CancelToken::new(),
            &mut |ev| {
                if let StreamEvent::TextDelta(t) = ev {
                    shown.push(t);
                }
            },
            st.as_mut(),
        );
        assert!(read.unwrap().is_none());
        assert_eq!(shown, ["Caf\u{e9} \u{1f30a}", " ok"]);
        assert_eq!(st.end().unwrap().turn.text, "Caf\u{e9} \u{1f30a} ok");
    }

    #[test]
    fn a_frame_boundary_split_across_reads_still_parses() {
        let raw = "data: {\"n\":1}\r\n\r\ndata: {\"n\":2}\n\n: ping\r\n\r\ndata: {\"n\":3}";
        let mut fold = DummyFold { events: Vec::new() };
        read_stream(
            ByteByByte(Cursor::new(raw.as_bytes().to_vec())),
            &CancelToken::new(),
            &mut |_| {},
            &mut fold,
        )
        .unwrap();
        assert_eq!(
            fold.events,
            [json!({"n": 1}), json!({"n": 2}), json!({"n": 3})]
        );
    }

    #[test]
    fn a_frame_near_the_cap_is_read_in_seconds() {
        let pad = "a".repeat(MAX_SSE_FRAME_BYTES - 1024);
        let raw = format!("data: {{\"pad\":\"{pad}\"}}\n\n");
        let mut fold = DummyFold { events: Vec::new() };
        let started = std::time::Instant::now();
        read_stream(
            Cursor::new(raw.into_bytes()),
            &CancelToken::new(),
            &mut |_| {},
            &mut fold,
        )
        .unwrap();
        let took = started.elapsed();
        assert_eq!(fold.events.len(), 1);
        assert_eq!(
            fold.events[0]["pad"].as_str().map(str::len),
            Some(pad.len())
        );
        assert!(took < Duration::from_secs(15), "{took:?}");
    }

    #[test]
    fn read_stream_rejects_unframed_payload_over_cap() {
        let mut raw = vec![b'a'; MAX_SSE_FRAME_BYTES + 1024];
        raw.extend_from_slice(b"\n\n");
        let cancel = CancelToken::new();
        let mut fold = DummyFold { events: Vec::new() };
        let err = read_stream(Cursor::new(raw), &cancel, &mut |_| {}, &mut fold).unwrap_err();
        assert!(matches!(err, ClientError::Protocol(_)), "{err:?}");
    }

    #[test]
    fn openai_body_merges_assistant_text_and_tool_calls_and_errors_keep_retry_after() {
        let req = ResponsesRequest {
            text_format: None,
            model: "openrouter/vendor/m".into(),
            effort: None,
            input: vec![
                InputItem::Message {
                    role: "assistant".into(),
                    content: vec![ContentPart::InputText("checking".into())],
                },
                InputItem::FunctionCall {
                    call_id: "c1".into(),
                    name: "read_file".into(),
                    arguments: "{}".into(),
                },
            ],
            conversation_id: String::new(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
        };
        let body = openai_body("vendor/m", None, &req);
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["role"], "assistant");
        assert_eq!(msgs[0]["content"], "checking");
        assert_eq!(msgs[0]["tool_calls"].as_array().unwrap().len(), 1);

        let err_429 = error_of(
            429,
            r#"{"error":{"message":"slow down"}}"#,
            &[("Retry-After".into(), "7".into())],
            false,
        );
        assert_eq!(
            err_429,
            ClientError::RateLimited {
                retry_after_secs: Some(7),
                message: "slow down".into()
            }
        );

        let err_credit = error_of(
            400,
            r#"{"error":{"message":"Your credit balance is too low to access the Anthropic API."}}"#,
            &[],
            false,
        );
        assert!(matches!(
            err_credit,
            ClientError::PaymentRequired { status: 400, .. }
        ));
    }

    #[test]
    fn openrouter_backup_respects_bench_quota_and_probation() {
        use nyx_core::model_registry::probation::{Probation, Stage};
        use nyx_core::model_registry::quota::{OpenRouterQuota, OpenRouterState};
        use nyx_core::model_registry::{ModelMeta, ModelRecord, Prices};
        let mut reg = Registry::default();
        let mk = |id: &str| ModelRecord {
            meta: ModelMeta {
                id: id.into(),
                prices: Prices {
                    prompt: Some(1_000),
                    completion: Some(2_000),
                    ..Prices::default()
                },
                tool_calling: Some(true),
                reasoning: Some(true),
                context_length: Some(128_000),
                ..ModelMeta::default()
            },
            sources: vec![nyx_core::model_registry::SourceKind::OpenAiCompatible],
            ..ModelRecord::default()
        };
        reg.models.insert(
            "openrouter/v/primary:free".into(),
            mk("openrouter/v/primary:free"),
        );
        let mut prob_fail = mk("openrouter/v/probfail:free");
        prob_fail.probation = Some(Probation {
            stage: Stage::Failed,
            ..Default::default()
        });
        reg.models
            .insert("openrouter/v/probfail:free".into(), prob_fail);
        reg.models.insert(
            "openrouter/v/benched:free".into(),
            mk("openrouter/v/benched:free"),
        );
        reg.models
            .insert("openrouter/v/paid".into(), mk("openrouter/v/paid"));
        reg.models
            .insert("openrouter/v/ok:free".into(), mk("openrouter/v/ok:free"));

        let mut bench = super::super::user_bench::UserBench::default();
        bench.entries.push(super::super::user_bench::BenchEntry {
            id: "openrouter/v/benched:free".into(),
            label: "openrouter/v/benched:free".into(),
            benched_at_ms: 0,
        });
        let free_only = OpenRouterQuota {
            state: OpenRouterState::FreeOnly,
            free_daily_remaining: Some(10),
            ..Default::default()
        };
        let need = PickNeed {
            tools: true,
            reasoning: true,
            ctx_tokens: 1_000,
        };
        let picked = openrouter_backup(
            &reg,
            &BTreeMap::new(),
            &super::super::table::RoutingTable::default(),
            &bench,
            &free_only,
            "debug",
            "openrouter/v/primary:free",
            &need,
            super::super::policy::Fit {
                needs_tools: true,
                ..Default::default()
            },
            1_000,
        );
        assert_eq!(picked.as_deref(), Some("openrouter/v/ok:free"));
    }

    #[test]
    fn probe_model_fails_fast_without_parking_a_card() {
        let dir = crate::harness::test_dir("or-probe-no-park");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        use_vault_for(&dir, std::sync::Arc::new(MemoryVault::default()));
        let p = add_provider(&dir, "https://api.openai.com/v1", "sk-test-key-1234", 1_000).unwrap();
        let model = format!("{}/gpt-5", p.id);
        let err = probe_model(&dir, &model, "span-1").unwrap_err();
        assert!(matches!(err, ClientError::Protocol(_)), "{err:?}");
        assert!(!dir.join("harness").join("park").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parallel_tool_calls_set_only_for_providers_that_document_it() {
        use crate::tools::search_route::SearchRoute;
        use nyx_core::adult_guard::Dest;

        let req_with_tool = ResponsesRequest {
            model: "m".into(),
            effort: None,
            input: vec![InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("hi".into())],
            }],
            conversation_id: "c1".into(),
            tools: vec![json!({
                "type": "function",
                "name": "read_file",
                "description": "Read a file",
                "parameters": {"type": "object", "properties": {}}
            })],
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        let req_no_tools = ResponsesRequest {
            tools: Vec::new(),
            ..req_with_tool.clone()
        };

        // OpenAI Responses API documents parallel_tool_calls: true when function tools exist.
        let (openai_body, _) = request_body_for(
            SearchRoute::OpenAiNative,
            ProviderKind::OpenAiCompatible,
            "gpt-5.4",
            None,
            &req_with_tool,
            None,
            Dest::OpenAi,
        );
        assert_eq!(openai_body["parallel_tool_calls"], json!(true));
        let (openai_hosted_only, _) = request_body_for(
            SearchRoute::OpenAiNative,
            ProviderKind::OpenAiCompatible,
            "gpt-5.4",
            None,
            &req_no_tools,
            None,
            Dest::OpenAi,
        );
        assert_eq!(openai_hosted_only.get("parallel_tool_calls"), None);

        // OpenRouter models that don't list parallel_tool_calls have no
        // endpoint for a request that sends it.
        let (or_body, _) = request_body_for(
            SearchRoute::OpenRouterNative,
            ProviderKind::OpenAiCompatible,
            "openai/gpt-5.4",
            None,
            &req_with_tool,
            None,
            Dest::OpenRouter,
        );
        assert_eq!(or_body["tools"][0]["function"]["name"], "read_file");
        assert_eq!(or_body.get("parallel_tool_calls"), None);

        // xAI via OpenAI-compatible route also documents parallel_tool_calls: true.
        let (xai_body, _) = request_body_for(
            SearchRoute::LocalChain,
            ProviderKind::OpenAiCompatible,
            "grok-4.7",
            None,
            &req_with_tool,
            None,
            Dest::Xai,
        );
        assert_eq!(xai_body["parallel_tool_calls"], json!(true));

        // Anthropic, Gemini, Local, and unknown endpoints must not send top-level parallel_tool_calls.
        for (route, kind, model, dest) in [
            (
                SearchRoute::AnthropicNative,
                ProviderKind::Anthropic,
                "claude-sonnet-4-6",
                Dest::Anthropic,
            ),
            (
                SearchRoute::GeminiNative,
                ProviderKind::OpenAiCompatible,
                "gemini-2.5-pro",
                Dest::Gemini,
            ),
            (
                SearchRoute::LocalChain,
                ProviderKind::OpenAiCompatible,
                "local",
                Dest::Local,
            ),
            (
                SearchRoute::LocalChain,
                ProviderKind::OpenAiCompatible,
                "custom/model",
                Dest::Other,
            ),
        ] {
            let (body, _) = request_body_for(route, kind, model, None, &req_with_tool, None, dest);
            assert_eq!(
                body.get("parallel_tool_calls"),
                None,
                "unexpected parallel_tool_calls for {dest:?}"
            );
        }
    }
}
