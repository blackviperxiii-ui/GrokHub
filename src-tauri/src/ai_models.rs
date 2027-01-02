//! Settings → AI models (cross-platform recode): other AI providers with your
//! own key, web search, and the router's routing table. It reads and writes the
//! same files the cabin does (`providers.json`, the keyring, `consent.jsonl`,
//! `app.json`), so one profile reads the same in both apps. The keyring is
//! installed once when the app starts (`run` in `lib.rs`), so a chat sent before
//! this page is opened finds the saved keys.
//!
//! Adding a provider saves its key to the keyring at once; the key is never
//! returned or logged. A new provider stays off until its Allow button grants
//! its destination. OpenRouter has its own section (`openrouter_account`),
//! where Connect does both.

use std::path::Path;

use nyx_agent::harness::{self as hx, ConsentLedger, UserClick};
use nyx_agent::route::providers::{self, Provider, ProviderState};
use nyx_core::model_registry::cost_class::usd_per_m;
use nyx_core::model_registry::grok5::{self, Access};
use nyx_core::model_registry::{builtin, ModelRecord, ModelState, Prices, Registry, SourceKind};
use serde::Serialize;

use crate::openrouter_account::{self, OpenRouterView};

/// How many rows each class shows in the routing table.
const TABLE_ROWS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRow {
    pub id: String,
    /// "OpenAI-compatible" or "Anthropic".
    pub kind: String,
    pub base_url: String,
    /// The host the grant names.
    pub dest: String,
    /// Only that a key is set. The key itself never leaves the keyring.
    pub has_key: bool,
    /// "No key", "Not allowed yet" or "Allowed".
    pub state: String,
    /// The key is set and the destination is allowed: its models can be picked.
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableRowView {
    pub model: String,
    pub effort: Option<String>,
    /// Share of the class's check items passed, 0 to 1, or none when unscored.
    pub quality: Option<f64>,
    pub est_cost_usd: Option<f64>,
    pub p50_latency_ms: Option<u64>,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassView {
    pub class: String,
    pub rows: Vec<TableRowView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchedRow {
    pub id: String,
    pub label: String,
    pub benched_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelsView {
    pub providers: Vec<ProviderRow>,
    pub benched: Vec<BenchedRow>,
    pub table: Vec<ClassView>,
    /// When the routing table was built (Unix ms), 0 when there is none yet.
    pub table_built_at: u64,
    /// The direct xAI models the router knows.
    pub cloud_models: Vec<CloudModelRow>,
    /// Why grants can't be read or changed right now (a locked ledger), else empty.
    pub locked: String,
    /// Web search for OpenRouter and Local AI chats.
    pub web_search: WebSearchView,
    /// The OpenRouter section.
    pub openrouter: OpenRouterView,
    /// What the last action did, in plain words.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendChoice {
    pub id: String,
    pub label: String,
}

/// The `webSearch` settings in app.json. A Brave key's value is never here,
/// only whether one is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchView {
    pub backend: String,
    pub backends: Vec<BackendChoice>,
    pub searxng_url: String,
    /// Why searches can't use the saved SearXNG URL while SearXNG is picked,
    /// else empty (a URL from an older version was never checked).
    pub searxng_problem: String,
    pub brave_key_set: bool,
    pub openrouter_web_search: bool,
}

fn web_search_view(config_dir: &Path) -> WebSearchView {
    let s = nyx_agent::WebSearchSettings::load(config_dir);
    WebSearchView {
        backend: s.backend.as_str().to_string(),
        backends: nyx_agent::WEB_SEARCH_BACKENDS
            .iter()
            .map(|(b, label)| BackendChoice {
                id: b.as_str().to_string(),
                label: (*label).to_string(),
            })
            .collect(),
        searxng_problem: match s.backend {
            nyx_agent::WebSearchBackend::Searxng if !s.searxng_url.is_empty() => {
                nyx_agent::searxng_url_problem(&s.searxng_url)
                    .unwrap_or("")
                    .to_string()
            }
            _ => String::new(),
        },
        searxng_url: s.searxng_url,
        brave_key_set: nyx_agent::brave_key_present(config_dir),
        openrouter_web_search: s.openrouter_web_search,
    }
}

/// Pick the search backend, SearXNG URL, and optional OpenRouter native search opt-in.
pub fn save_web_search_with(
    config_dir: &Path,
    backend: &str,
    searxng_url: &str,
    openrouter_web_search: Option<bool>,
) -> Result<AiModelsView, String> {
    let backend = nyx_agent::WebSearchBackend::from_id(backend)
        .ok_or("Pick one of the search backends listed.")?;
    let current = nyx_agent::WebSearchSettings::load(config_dir);
    nyx_agent::WebSearchSettings {
        backend,
        searxng_url: searxng_url.trim().to_string(),
        openrouter_web_search: openrouter_web_search.unwrap_or(current.openrouter_web_search),
    }
    .save(config_dir)?;
    Ok(view(config_dir, "Saved."))
}

/// Pick the search backend and SearXNG URL. The next search uses them.
pub fn save_web_search(
    config_dir: &Path,
    backend: &str,
    searxng_url: &str,
) -> Result<AiModelsView, String> {
    save_web_search_with(config_dir, backend, searxng_url, None)
}

/// Save a Brave Search API key to the keyring; empty removes it. The key is
/// never returned or logged.
pub fn save_brave_key(config_dir: &Path, key: &str) -> Result<AiModelsView, String> {
    nyx_agent::seal_brave_key(config_dir, key)?;
    let status = if nyx_agent::brave_key_present(config_dir) {
        "Brave search key saved."
    } else {
        "Brave search key cleared."
    };
    Ok(view(config_dir, status))
}

fn provider_row(config_dir: &Path, ledger: &ConsentLedger, p: &Provider) -> ProviderRow {
    let state = providers::provider_state(config_dir, ledger, p);
    ProviderRow {
        id: p.id.clone(),
        kind: p.kind.label().to_string(),
        base_url: p.base_url.clone(),
        dest: p.dest(),
        has_key: state != ProviderState::NoKey,
        state: state.tag().to_string(),
        ready: state == ProviderState::Ready,
    }
}

fn table_view(config_dir: &Path) -> (Vec<ClassView>, u64) {
    let table = nyx_agent::route::live::table_snapshot(config_dir);
    let classes = table
        .classes
        .iter()
        .map(|(class, t)| ClassView {
            class: class.clone(),
            rows: t
                .ranked
                .iter()
                .take(TABLE_ROWS)
                .map(|r| TableRowView {
                    model: r.model.clone(),
                    effort: r.effort.clone(),
                    quality: r.quality,
                    est_cost_usd: r.est_cost_usd,
                    p50_latency_ms: r.p50_latency_ms,
                    why: r.why.clone(),
                })
                .collect(),
        })
        .collect();
    (classes, table.built_at)
}

/// USD per 1M tokens.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudRates {
    pub input: f64,
    /// None when no cached rate is published.
    pub cached: Option<f64>,
    pub output: f64,
}

/// A model's prices, with the rates every token pays once a prompt reaches
/// `long_threshold` tokens.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudPrices {
    pub rates: CloudRates,
    pub long_rates: Option<CloudRates>,
    pub long_threshold: Option<u64>,
}

/// One direct xAI model in the Cloud models list. Display only.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudModelRow {
    pub id: String,
    pub name: String,
    /// `available`, `unavailable`, `signed_out` or `checking`.
    pub state: &'static str,
    /// Why it can't be used, else empty.
    pub reason: String,
    pub context: Option<u64>,
    pub efforts: Vec<String>,
    pub prices: Option<CloudPrices>,
    /// `account` when the user's xAI listing gave the prices, else `list`.
    pub price_source: &'static str,
    /// A promotional beta price beside the list price.
    pub beta_prices: Option<CloudPrices>,
}

fn cloud_prices(p: &Prices) -> Option<CloudPrices> {
    let rates = |tokens: u64| {
        p.rates_at(tokens)
            .map(|(input, cached, output)| CloudRates {
                input: usd_per_m(input),
                cached: p.cached.map(|_| usd_per_m(cached)),
                output: usd_per_m(output),
            })
    };
    let long_threshold = p
        .long_context_threshold
        .filter(|t| *t > 0 && (p.prompt_long.is_some() || p.completion_long.is_some()));
    Some(CloudPrices {
        rates: rates(0)?,
        long_rates: long_threshold.and_then(rates),
        long_threshold,
    })
}

fn cloud_row(
    id: &str,
    profile: Option<&builtin::Profile>,
    rec: Option<&ModelRecord>,
    access: Access,
) -> CloudModelRow {
    let is_grok5 = id == grok5::ID || rec.is_some_and(|r| grok5::is_row(&r.meta));
    // A row the account no longer lists shows the published figures.
    let listed = rec.filter(|r| {
        matches!(access, Access::Available) || (r.absent_since_ms == 0 && profile.is_none())
    });
    let meta = listed.map(|r| &r.meta);
    let live = listed
        .filter(|r| r.sources.contains(&SourceKind::XaiApi) && !r.meta.prices.is_empty())
        .and_then(|r| cloud_prices(&r.meta.prices));
    let price_source = if live.is_some() { "account" } else { "list" };
    let prices = live
        .or_else(|| meta.and_then(|m| cloud_prices(&m.prices)))
        .or_else(|| profile.and_then(|p| cloud_prices(&p.prices())));
    let efforts = meta
        .and_then(|m| m.efforts.clone())
        .or_else(|| profile.and_then(|p| p.efforts.clone()))
        .unwrap_or_default();
    let name = profile
        .and_then(|p| p.name.clone())
        .unwrap_or_else(|| if is_grok5 { grok5::NAME } else { id }.to_string());
    let (state, reason) = match access {
        Access::Available => ("available", ""),
        Access::Checking => ("checking", ""),
        Access::Unavailable if is_grok5 => ("unavailable", access.reason()),
        Access::Unavailable => ("unavailable", "It isn't available on this account."),
        Access::SignedOut if is_grok5 => ("signed_out", access.reason()),
        Access::SignedOut => ("signed_out", "Sign in with Grok to use it."),
    };
    CloudModelRow {
        id: id.to_string(),
        name,
        state,
        reason: reason.to_string(),
        context: meta
            .and_then(|m| m.context_length)
            .or_else(|| profile.and_then(|p| p.context)),
        efforts: if is_grok5 {
            grok5::menu(&efforts)
        } else {
            efforts
        },
        prices,
        price_source,
        beta_prices: if is_grok5 {
            grok5::beta_prices().as_ref().and_then(cloud_prices)
        } else {
            None
        },
    }
}

/// The direct xAI models the router knows, Grok 5 first. Reads the saved
/// registry only, so it never waits on the network.
fn cloud_models(reg: &Registry, signed_in: bool) -> Vec<CloudModelRow> {
    let usable = |r: &ModelRecord| {
        r.absent_since_ms == 0 && (r.state.routable() || r.state == ModelState::Quarantined)
    };
    let unknown = if !signed_in {
        Some(Access::SignedOut)
    } else if grok5::xai_listed(reg) {
        None
    } else {
        Some(Access::Checking)
    };
    let known: Vec<builtin::Profile> = builtin::all()
        .into_iter()
        .filter(|p| p.provider.as_deref() == Some("xai"))
        .collect();
    let grok5_profile = known.iter().find(|p| p.key == grok5::ID);
    let mut rows = vec![cloud_row(
        grok5::ID,
        grok5_profile,
        grok5::record(reg),
        grok5::access(reg, signed_in),
    )];
    let direct: Vec<(&String, &ModelRecord)> = reg
        .models
        .iter()
        .filter(|(id, r)| {
            !id.contains('/')
                && !grok5::is_row(&r.meta)
                && r.sources
                    .iter()
                    .any(|s| matches!(s, SourceKind::XaiApi | SourceKind::GrokBuild))
        })
        .collect();
    let mut shown: Vec<&str> = Vec::new();
    for p in known.iter().filter(|p| p.key != grok5::ID) {
        let hit = direct
            .iter()
            .filter(|(id, _)| builtin::get(id).is_some_and(|b| b.key == p.key))
            .max_by_key(|(id, r)| (usable(r), **id == p.key));
        shown.extend(
            direct
                .iter()
                .filter(|(id, _)| builtin::get(id).is_some_and(|b| b.key == p.key))
                .map(|(id, _)| id.as_str()),
        );
        let access = unknown.unwrap_or(match hit {
            Some((_, r)) if usable(r) => Access::Available,
            _ => Access::Unavailable,
        });
        if p.gone_since.is_some() && access != Access::Available {
            continue;
        }
        let id = hit.map_or(p.key.as_str(), |(id, _)| id.as_str());
        rows.push(cloud_row(id, Some(p), hit.map(|(_, r)| *r), access));
    }
    if unknown.is_none() {
        for (id, r) in &direct {
            if !shown.contains(&id.as_str()) && usable(r) {
                rows.push(cloud_row(id, None, Some(r), Access::Available));
            }
        }
    }
    rows
}

/// Everything the page shows, read fresh from the cabin's files.
pub fn view(config_dir: &Path, status: &str) -> AiModelsView {
    let ledger = ConsentLedger::load(config_dir);
    let locked = ledger.locked().map(|l| l.message()).unwrap_or_default();
    let rows = providers::load_providers(config_dir)
        .iter()
        .map(|p| provider_row(config_dir, &ledger, p))
        .collect();
    let (table, table_built_at) = table_view(config_dir);
    let benched = nyx_agent::route::user_bench::load(config_dir)
        .entries
        .into_iter()
        .map(|e| BenchedRow {
            id: e.id,
            label: e.label,
            benched_at_ms: e.benched_at_ms,
        })
        .collect();
    AiModelsView {
        providers: rows,
        benched,
        table,
        table_built_at,
        cloud_models: cloud_models(
            &nyx_agent::route::live::snapshot(config_dir).0,
            crate::credential::has_key()
                || crate::oauth::signed_in(&crate::oauth::Keychain).is_some(),
        ),
        locked,
        web_search: web_search_view(config_dir),
        openrouter: openrouter_account::view(config_dir, nyx_core::now_ms()),
        status: status.to_string(),
    }
}

/// Bench a model or provider from Settings or chat by name/id.
pub fn bench_model(config_dir: &Path, target: &str) -> Result<AiModelsView, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Name a model or provider to bench.".into());
    }
    let (reg, _) = nyx_agent::route::live::snapshot(config_dir);
    let known: Vec<&str> = reg.models.keys().map(String::as_str).collect();
    let (id, label) = nyx_agent::route::user_bench::normalize_target(trimmed, &known)
        .unwrap_or_else(|| (trimmed.to_ascii_lowercase(), trimmed.to_string()));
    let outcome = nyx_agent::route::user_bench::apply_and_save(
        config_dir,
        nyx_agent::route::user_bench::BenchAction::Bench { id, label },
        nyx_core::now_ms(),
    )?;
    Ok(view(config_dir, &outcome.message))
}

/// Unbench a benched model or provider so routing can use it again.
pub fn unbench_model(config_dir: &Path, id: &str) -> Result<AiModelsView, String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err("Pick a benched model to unbench.".into());
    }
    let outcome = nyx_agent::route::user_bench::apply_and_save(
        config_dir,
        nyx_agent::route::user_bench::BenchAction::Unbench {
            id: trimmed.to_string(),
            label: trimmed.to_string(),
        },
        nyx_core::now_ms(),
    )?;
    Ok(view(config_dir, &outcome.message))
}

/// Remove a provider and its key. Its destination grant stays in Settings →
/// Permissions until you revoke it there.
pub fn remove_provider(config_dir: &Path, id: &str) -> Result<AiModelsView, String> {
    providers::remove_provider(config_dir, id)?;
    Ok(view(
        config_dir,
        "Provider removed. Its key is gone from the keyring.",
    ))
}

/// What the page says once a provider and its key are saved.
pub fn added_line(id: &str) -> String {
    format!("{id} added, still off. Allow it so Auto can use its models.")
}

/// Save a new provider (still off) and its key to the keyring. A blank or
/// partial key, an address that isn't a public https URL, or no keyring saves
/// nothing and says why. The key is never returned or logged.
pub fn add(config_dir: &Path, base_url: &str, key: &str) -> Result<AiModelsView, String> {
    let p = providers::add_provider(config_dir, base_url, key, nyx_core::now_ms())?;
    Ok(view(config_dir, &added_line(&p.id)))
}

/// Allow a provider's destination so Auto can send it chats and memory. The
/// Allow click is the user's own; it can be revoked in Settings → Permissions.
pub fn allow(config_dir: &Path, provider_id: &str) -> Result<AiModelsView, String> {
    let p = providers::provider(config_dir, provider_id).ok_or("That provider isn't added.")?;
    if !providers::has_key(config_dir, &p.id) {
        return Err("Add its key first.".into());
    }
    hx::grant_destination(
        config_dir,
        &p.dest(),
        providers::CALL_DATA,
        UserClick::from_click(),
    )?;
    Ok(view(
        config_dir,
        "Allowed. Revoke it in Settings → Permissions any time.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::harness::{use_key_store_for, MemoryKeyStore};
    use nyx_agent::route::providers::{use_vault_for, MemoryVault};
    use nyx_core::model_registry::{Listing, ModelMeta};
    use serde_json::{json, Value};
    use std::path::PathBuf;
    use std::sync::Arc;

    const APP_JSON: &str = "app.json";
    const APP_JSON_CAP: u64 = 1024 * 1024;

    fn app_json_path(config_dir: &Path) -> PathBuf {
        config_dir.join(APP_JSON)
    }

    fn read_app_json(config_dir: &Path) -> Value {
        let path = app_json_path(config_dir);
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= APP_JSON_CAP) {
            return json!({});
        }
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}))
    }

    /// A config folder for one test, removed when the test ends.
    struct Dir(PathBuf);

    impl std::ops::Deref for Dir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A config folder with no keyring.
    fn dir_without_keyring(name: &str) -> Dir {
        let root = std::env::temp_dir().join(format!(
            "grokhub-ai-models-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("dir");
        use_key_store_for(&root, Arc::new(MemoryKeyStore::new()));
        Dir(root)
    }

    fn dir(name: &str) -> Dir {
        let root = dir_without_keyring(name);
        use_vault_for(&root, Arc::new(MemoryVault::default()));
        root
    }

    const BASE: &str = "https://openrouter.ai/api/v1";
    const KEY: &str = "test-key-aaaaaaaa";

    #[test]
    fn a_provider_without_a_whole_key_saves_nothing_and_stays_off() {
        let config = dir("nokey");
        for key in ["", "   ", "short", "has a space in it"] {
            let err = add(&config, BASE, key).unwrap_err();
            assert_eq!(err, "Paste the whole key.", "key {key:?}");
        }
        assert!(providers::load_providers(&config).is_empty());
        let v = view(&config, "");
        assert_eq!(v.providers, Vec::<ProviderRow>::new());
        assert!(!providers::has_key(&config, "openrouter"));
    }

    #[test]
    fn a_plain_http_address_is_refused_and_saves_nothing() {
        let config = dir("http");
        let err = add(&config, "http://openrouter.ai/api/v1", KEY).unwrap_err();
        assert_eq!(err, "Use an https:// address.");
        assert!(providers::load_providers(&config).is_empty());
        assert!(!providers::has_key(&config, "openrouter"));
    }

    #[test]
    fn a_key_is_saved_at_once_with_no_card_and_stays_off_until_allowed() {
        let config = dir("approve");
        let v = add(&config, BASE, KEY).expect("saved");
        assert!(providers::has_key(&config, "openrouter"));
        assert!(providers::usable(&config, providers::CALL_DATA).is_empty());
        assert_eq!(
            v.status,
            "openrouter added, still off. Allow it so Auto can use its models."
        );
        assert_eq!(v.providers.len(), 1);
        let row = &v.providers[0];
        assert_eq!(row.id, "openrouter");
        assert_eq!(row.dest, "openrouter.ai");
        assert!(row.has_key);
        assert!(!row.ready);
        assert_eq!(row.state, "Not allowed yet");
        // The page never carries the key.
        let wire = serde_json::to_string(&v).expect("json");
        assert!(!wire.contains(KEY));
    }

    #[test]
    fn adding_the_same_provider_again_replaces_its_key_and_keeps_one_row() {
        let config = dir("deny");
        add(&config, BASE, KEY).expect("saved");
        let v = add(&config, BASE, "test-key-bbbbbbbb").expect("saved again");
        assert_eq!(
            v.status,
            "openrouter added, still off. Allow it so Auto can use its models."
        );
        assert_eq!(v.providers.len(), 1);
        assert_eq!(v.providers[0].id, "openrouter");
        let wire = serde_json::to_string(&v).expect("json");
        assert!(!wire.contains("test-key-bbbbbbbb"));
    }

    #[test]
    fn allow_grants_the_destination_at_once_and_the_provider_is_ready() {
        let config = dir("allow");
        let v = add(&config, BASE, KEY).expect("saved");
        assert_eq!(v.providers[0].state, "Not allowed yet");
        assert!(providers::usable(&config, providers::CALL_DATA).is_empty());

        let v = allow(&config, "openrouter").expect("allowed");
        assert_eq!(
            v.status,
            "Allowed. Revoke it in Settings → Permissions any time."
        );
        assert_eq!(v.providers[0].state, "Allowed");
        assert!(v.providers[0].ready);
        assert_eq!(
            providers::usable(&config, providers::CALL_DATA),
            vec!["openrouter".to_string()]
        );
    }

    #[test]
    fn allowing_needs_an_added_provider_with_a_key() {
        let config = dir("allow-none");
        assert_eq!(
            allow(&config, "openrouter").unwrap_err(),
            "That provider isn't added."
        );
    }

    #[test]
    fn removing_a_provider_drops_its_row_and_key() {
        let config = dir("remove");
        add(&config, BASE, KEY).expect("saved");
        let v = remove_provider(&config, "openrouter").expect("removed");
        assert!(v.providers.is_empty());
        assert!(!providers::has_key(&config, "openrouter"));
    }

    #[test]
    fn legacy_cap_and_price_limit_keys_are_ignored_in_app_json() {
        let config = dir("spend");
        std::fs::write(
            app_json_path(&config),
            r#"{"quietStart":"22:00","legacyCap":25,"legacyCeiling":12}"#,
        )
        .expect("write");
        let synced = nyx_agent::route::host::read(&config);
        assert!(synced.local_model);
        assert!(view(&config, "").locked.is_empty());
    }

    #[test]
    fn bench_and_unbench_round_trip_through_view() {
        let config = dir("bench-view");
        assert!(view(&config, "").benched.is_empty());
        let v = bench_model(&config, "Grok").expect("bench");
        assert_eq!(v.benched.len(), 1);
        assert_eq!(v.benched[0].id, "grok");
        assert_eq!(v.benched[0].label, "Grok (xAI)");
        let v = unbench_model(&config, "grok").expect("unbench");
        assert!(v.benched.is_empty());
    }

    fn listed(config: &Path, ids: &[&str], now: u64) {
        let mut reg = nyx_core::model_registry::store::load_registry(config);
        let rows = ids
            .iter()
            .map(|id| ModelMeta {
                context_length: Some(600_000),
                prices: Prices {
                    prompt: Some(10_000),
                    cached: Some(1_000),
                    completion: Some(30_000),
                    prompt_long: Some(20_000),
                    completion_long: Some(60_000),
                    long_context_threshold: Some(256_000),
                    ..Prices::default()
                },
                efforts: Some(vec!["low".into(), "high".into()]),
                ..ModelMeta::bare(id)
            })
            .collect();
        reg.apply_refresh(&[Listing::new(SourceKind::XaiApi, rows)], &[], now);
        nyx_core::model_registry::store::save_registry(config, &reg).unwrap();
    }

    fn cloud(config: &Path, signed_in: bool) -> Vec<CloudModelRow> {
        cloud_models(&nyx_agent::route::live::snapshot(config).0, signed_in)
    }

    fn rates(input: f64, cached: f64, output: f64) -> CloudRates {
        CloudRates {
            input,
            cached: Some(cached),
            output,
        }
    }

    #[test]
    fn cloud_models_show_grok5_list_and_beta_prices_before_any_listing() {
        let config = dir("cloud-fresh");
        let rows = cloud(&config, false);
        let g5 = &rows[0];
        assert_eq!(
            (g5.id.as_str(), g5.name.as_str()),
            ("grok-5-beta", "Grok 5 (beta)")
        );
        assert_eq!(
            (g5.state, g5.reason.as_str()),
            ("signed_out", "Sign in with Grok to check Grok 5 access.")
        );
        assert_eq!(g5.context, Some(576_000));
        assert_eq!(g5.efforts, ["low", "medium", "high", "max"]);
        assert_eq!(g5.price_source, "list");
        assert_eq!(
            g5.prices,
            Some(CloudPrices {
                rates: rates(2.0, 0.2, 6.0),
                long_rates: Some(rates(4.0, 0.4, 12.0)),
                long_threshold: Some(256_000),
            })
        );
        assert_eq!(
            g5.beta_prices,
            Some(CloudPrices {
                rates: rates(1.0, 0.1, 3.0),
                long_rates: Some(rates(2.0, 0.2, 6.0)),
                long_threshold: Some(256_000),
            })
        );
        let g4 = rows.iter().find(|r| r.id == "grok-4.7").unwrap();
        assert_eq!(g4.prices.as_ref().unwrap().long_threshold, Some(200_000));
        assert_eq!(g4.beta_prices, None);
        assert_eq!(cloud(&config, true)[0].state, "checking");
        let v = serde_json::to_value(view(&config, "")).unwrap();
        assert_eq!(v["cloudModels"][0]["prices"]["longThreshold"], 256_000);
    }

    #[test]
    fn cloud_models_follow_the_accounts_listing() {
        let config = dir("cloud-listed");
        listed(&config, &["grok-4.7", "grok-fixture-9"], 1);
        let rows = cloud(&config, true);
        assert_eq!(
            (rows[0].state, rows[0].reason.as_str()),
            (
                "unavailable",
                "Grok 5 beta isn't available on this account."
            )
        );
        let g4 = rows.iter().find(|r| r.id == "grok-4.7").unwrap();
        assert_eq!((g4.state, g4.price_source), ("available", "account"));
        let g43 = rows.iter().find(|r| r.id == "grok-4.3").unwrap();
        assert_eq!((g43.state, g43.price_source), ("unavailable", "list"));
        assert_eq!(rows.last().unwrap().name, "grok-fixture-9");

        std::thread::sleep(std::time::Duration::from_millis(20));
        listed(&config, &["grok-4.7", "grok-5-beta"], 2);
        let g5 = &cloud(&config, true)[0];
        assert_eq!((g5.state, g5.reason.as_str()), ("available", ""));
        assert_eq!((g5.context, g5.price_source), (Some(600_000), "account"));
        assert_eq!(g5.efforts, ["low", "high"]);
        assert_eq!(g5.prices.as_ref().unwrap().rates, rates(1.0, 0.1, 3.0));
    }

    #[test]
    fn a_fresh_profile_has_an_empty_routing_table() {
        let config = dir("table");
        let v = view(&config, "");
        assert_eq!(v.table_built_at, 0);
        assert!(v.table.is_empty());
    }

    #[test]
    fn a_test_folder_is_removed_when_the_test_ends() {
        let kept = {
            let config = dir("cleanup");
            std::fs::write(config.join("app.json"), "{}").expect("write");
            assert!(config.is_dir());
            config.to_path_buf()
        };
        assert!(!kept.exists());
    }

    const VAULT: &str = "nyx_agent::route::providers::use_os_vault();";
    const LEARNED: &str = "nyx_agent::harness::use_os_keyring();";

    /// Whether `setup` (the body of the app's start) calls the keyring
    /// install as a statement of its own, before the state is managed.
    fn installs_keyring_first(setup: &str) -> bool {
        installs_first(setup, VAULT)
    }

    fn installs_first(setup: &str, call: &str) -> bool {
        let Some(state) = setup.find("app.manage(ShellState") else {
            return false;
        };
        setup[..state].lines().any(|line| line.trim() == call)
    }

    #[test]
    fn the_keyring_is_installed_when_the_app_starts() {
        // A chat sent before Settings → AI models is opened reads the saved keys.
        let src = include_str!("lib.rs").replace("\r\n", "\n");
        let setup = src
            .split("pub fn run() {")
            .nth(1)
            .and_then(|s| s.split(".on_window_event(").next())
            .expect("run setup");
        assert!(installs_keyring_first(setup), "{setup}");
        // Sealed memory, scope grants and the indexers' facts use the
        // learned-tier key; without it they all stay locked.
        assert!(installs_first(setup, LEARNED), "{setup}");
        assert!(!installs_first(
            &format!("    // {LEARNED}\n    app.manage(ShellState::new());\n"),
            LEARNED
        ));
        // The check reads code, not words: a call that is commented out, sits
        // in a string or comes after the state is not an install.
        let call = "nyx_agent::route::providers::use_os_vault();";
        let state = "app.manage(ShellState::new());";
        assert!(installs_keyring_first(&format!(
            "    {call}\n    {state}\n"
        )));
        assert!(!installs_keyring_first(&format!(
            "    // {call}\n    {state}\n"
        )));
        assert!(!installs_keyring_first(&format!(
            "    let note = \"{call}\";\n    {state}\n"
        )));
        assert!(!installs_keyring_first(&format!(
            "    {state}\n    {call}\n"
        )));
        assert!(!installs_keyring_first(&format!("    {call}\n")));
    }

    #[test]
    fn a_key_the_keyring_cannot_take_is_an_error_in_plain_words() {
        // No keyring for this folder, and nothing on the page installs the OS one.
        let config = dir_without_keyring("keyring-off");
        assert_eq!(
            add(&config, BASE, KEY).unwrap_err(),
            "The keyring isn't available, so the key wasn't saved."
        );
        assert!(providers::load_providers(&config).is_empty());
    }

    #[test]
    fn allow_on_a_removed_provider_is_refused_and_grants_nothing() {
        let config = dir("allow-nokey");
        providers::add_provider(&config, BASE, KEY, 1).expect("saved");
        providers::remove_provider(&config, "openrouter").expect("removed");
        assert_eq!(
            allow(&config, "openrouter").unwrap_err(),
            "That provider isn't added."
        );
        assert!(providers::usable(&config, providers::CALL_DATA).is_empty());
    }

    #[test]
    fn allow_grants_only_the_host_the_provider_points_at_now() {
        let config = dir("stale-allow");
        add(&config, "https://router.huggingface.co/v1", KEY).expect("saved");
        // The same id now points at another host.
        providers::add_provider(&config, "https://router.requesty.ai/v1", KEY, 2).expect("moved");
        allow(&config, "router").expect("allowed");
        let ledger = ConsentLedger::load(&config);
        assert!(ledger
            .destination_grant("router.requesty.ai", providers::CALL_DATA)
            .is_some());
        assert!(ledger
            .destination_grant("router.huggingface.co", providers::CALL_DATA)
            .is_none());
        assert_eq!(
            providers::usable(&config, providers::CALL_DATA),
            vec!["router".to_string()]
        );
    }

    #[test]
    fn removing_a_provider_that_was_never_added_says_so() {
        let config = dir("remove-unknown");
        assert_eq!(
            remove_provider(&config, "nope").unwrap_err(),
            "That provider isn't added."
        );
    }

    #[test]
    fn a_fresh_profile_searches_with_duckduckgo() {
        let config = dir("web-fresh");
        let v = view(&config, "");
        assert_eq!(
            v.web_search,
            WebSearchView {
                backend: "duckduckgo".into(),
                backends: vec![
                    BackendChoice {
                        id: "duckduckgo".into(),
                        label: "DuckDuckGo Lite (free, no key)".into(),
                    },
                    BackendChoice {
                        id: "searxng".into(),
                        label: "SearXNG (self-hosted URL)".into(),
                    },
                    BackendChoice {
                        id: "brave".into(),
                        label: "Brave Search (your API key)".into(),
                    },
                ],
                searxng_url: String::new(),
                searxng_problem: String::new(),
                brave_key_set: false,
                openrouter_web_search: false,
            }
        );
    }

    #[test]
    fn a_lan_searxng_url_saves_and_an_old_unusable_one_says_why() {
        let config = dir("web-old-url");
        let v = save_web_search(&config, "searxng", "http://192.168.1.5:8888").unwrap();
        assert_eq!(v.web_search.backend, "searxng");
        assert_eq!(v.web_search.searxng_url, "http://192.168.1.5:8888");
        assert_eq!(v.web_search.searxng_problem, "");
        let v = save_web_search(&config, "searxng", "http://nas:8888").unwrap();
        assert_eq!(v.web_search.searxng_url, "http://nas:8888");
        std::fs::write(
            app_json_path(&config),
            r#"{"webSearch":{"backend":"duckduckgo","searxngUrl":"http://169.254.169.254"}}"#,
        )
        .unwrap();
        assert_eq!(view(&config, "").web_search.searxng_problem, "");
        let v = save_web_search(&config, "searxng", "http://169.254.169.254").unwrap();
        assert_eq!(v.web_search.backend, "searxng");
        assert_eq!(
            v.web_search.searxng_problem,
            "That address can't be a SearXNG server. Use its name or a plain IP address, like http://192.168.1.5:8888."
        );
        assert_eq!(
            save_web_search(&config, "searxng", "http://0.0.0.0:8888").unwrap_err(),
            "That address can't be a SearXNG server. Use its name or a plain IP address, like http://192.168.1.5:8888."
        );
    }

    #[test]
    fn saving_searxng_writes_app_json_without_legacy_spend_keys() {
        let config = dir("web-searx");
        // A literal address avoids depending on the machine's DNS.
        let v = save_web_search(&config, "searxng", "  https://192.168.1.5  ").unwrap();
        assert_eq!(v.status, "Saved.");
        assert_eq!(v.web_search.backend, "searxng");
        assert_eq!(v.web_search.searxng_url, "https://192.168.1.5");
        let app = read_app_json(&config);
        assert_eq!(
            app["webSearch"],
            json!({ "backend": "searxng", "searxngUrl": "https://192.168.1.5" })
        );
        assert!(app.get("legacyCeiling").is_none());
    }

    #[test]
    fn an_unknown_backend_or_bad_url_is_refused_and_nothing_is_written() {
        let config = dir("web-bad");
        assert_eq!(
            save_web_search(&config, "google", "").unwrap_err(),
            "Pick one of the search backends listed."
        );
        assert_eq!(
            save_web_search(&config, "searxng", "ftp://x").unwrap_err(),
            "SearXNG URL must start with http:// or https://."
        );
        assert!(!app_json_path(&config).exists());
    }

    #[test]
    fn a_brave_key_lands_in_the_vault_never_in_app_json_or_the_view() {
        let config = dir("web-brave");
        let fake = "sk-abcdefghijklmnopqrstuv";
        let v = save_brave_key(&config, fake).unwrap();
        assert_eq!(v.status, "Brave search key saved.");
        assert!(v.web_search.brave_key_set);
        assert!(!serde_json::to_string(&v).unwrap().contains(fake));
        assert!(!std::fs::read_to_string(app_json_path(&config))
            .unwrap_or_default()
            .contains(fake));
        let v = save_brave_key(&config, "").unwrap();
        assert_eq!(v.status, "Brave search key cleared.");
        assert!(!v.web_search.brave_key_set);
    }

    #[test]
    fn a_brave_key_without_a_keyring_says_so() {
        let config = dir_without_keyring("web-brave-off");
        assert_eq!(
            save_brave_key(&config, "sk-abcdefghijklmnopqrstuv").unwrap_err(),
            "The keyring isn't available, so the key wasn't saved."
        );
    }

    #[test]
    fn openrouter_web_search_defaults_off_and_toggles_cleanly() {
        let config = dir("web-openrouter-optin");
        assert!(!view(&config, "").web_search.openrouter_web_search);
        let v = save_web_search_with(&config, "duckduckgo", "", Some(true)).unwrap();
        assert!(v.web_search.openrouter_web_search);
        let kept = save_web_search(&config, "duckduckgo", "").unwrap();
        assert!(kept.web_search.openrouter_web_search);
        let off = save_web_search_with(&config, "duckduckgo", "", Some(false)).unwrap();
        assert!(!off.web_search.openrouter_web_search);
    }
}
