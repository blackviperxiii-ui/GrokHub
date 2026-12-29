//! Settings → AI models → OpenRouter: what the section shows, and what its
//! buttons do. The page gets where the connection stands and what's left of
//! the day, never the key, a code or a verifier.

use std::path::Path;

use nyx_agent::route::providers::openrouter::{self, KeyFrom, Link};
use nyx_agent::route::{host, live, providers, quota};
use nyx_core::model_registry::quota::OpenRouterState;
use nyx_core::model_registry::Route;
use serde::Serialize;

use crate::ai_models::{self, AiModelsView};

/// An account read older than this is read again when the section opens.
const STALE_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Connection {
    Disconnected,
    /// A key is saved, and openrouter.ai isn't allowed.
    NotAllowed,
    Connected,
    /// OpenRouter refused the key, or the keyring lost it.
    Reconnect,
    /// The keychain can't be read, so nothing is known about the key.
    KeychainOff,
}

/// What stops free models right now on a connection that is fine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Pause {
    RateLimited,
    DailyCap,
    NoCredit,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRouterView {
    pub connection: Connection,
    pub pause: Option<Pause>,
    /// Offline only is on: nothing is asked of OpenRouter.
    pub offline: bool,
    /// "Free — automatic": Auto picks only free models there.
    pub free_only: bool,
    pub free_limit: Option<u64>,
    pub free_remaining: Option<u64>,
    /// Free models Auto knows of. 0 just after connecting, while the list loads.
    pub free_models: usize,
    /// The account was never read, or long enough ago to read again.
    pub stale: bool,
    /// Which of OpenRouter's providers may see chats: "", "zdr" or "allow".
    pub data_policy: String,
    pub keys_page: String,
    /// Why nothing could be saved, in this computer's own words.
    pub keychain_help: String,
}

pub fn view(config_dir: &Path, now_ms: u64) -> OpenRouterView {
    let account = quota::standing(config_dir, now_ms).openrouter;
    let connection = match openrouter::link(config_dir) {
        Link::Off => Connection::Disconnected,
        Link::KeychainOff => Connection::KeychainOff,
        Link::KeyGone => Connection::Reconnect,
        Link::NotAllowed => Connection::NotAllowed,
        Link::On if account.refused => Connection::Reconnect,
        Link::On => Connection::Connected,
    };
    let connected = connection == Connection::Connected;
    let pause = if !connected {
        None
    } else if account.state == OpenRouterState::Negative {
        Some(Pause::NoCredit)
    } else if account.free_daily_remaining == Some(0) {
        Some(Pause::DailyCap)
    } else if account.limited_until_ms > now_ms {
        Some(Pause::RateLimited)
    } else {
        None
    };
    let free_models = if connected {
        let (registry, _) = live::snapshot(config_dir);
        registry
            .models
            .values()
            .filter(|m| m.route() == Route::OpenRouterFree && m.state.routable())
            .count()
    } else {
        0
    };
    OpenRouterView {
        connection,
        pause,
        offline: nyx_core::offline::enabled(),
        free_only: account.free_only,
        free_limit: account.free_daily_limit,
        free_remaining: account.free_daily_remaining,
        free_models,
        stale: connected && now_ms.saturating_sub(account.checked_at_ms) >= STALE_MS,
        data_policy: host::read(config_dir).routing.data,
        keys_page: openrouter::KEYS_PAGE.into(),
        keychain_help: openrouter::KEYCHAIN_OFF.into(),
    }
}

/// Another cloud AI already answers, so connecting OpenRouter doesn't narrow
/// Auto to free models.
pub fn other_ai(config_dir: &Path) -> bool {
    crate::oauth::signed_in(&crate::oauth::Keychain).is_some()
        || crate::credential::has_key()
        || nyx_agent::chatgpt_plan::usable(config_dir, providers::CALL_DATA)
        || providers::usable(config_dir, providers::CALL_DATA)
            .iter()
            .any(|id| id != openrouter::ID)
}

/// Save a new key and turn OpenRouter on, then have Auto load its models now
/// rather than at the next look.
pub fn connect(
    config_dir: &Path,
    key: &str,
    from: KeyFrom,
    other_ai: bool,
    stop: &dyn Fn() -> bool,
) -> Result<AiModelsView, String> {
    openrouter::connect(config_dir, key, from, other_ai, stop, nyx_core::now_ms())?;
    crate::router_upkeep::nudge();
    Ok(ai_models::view(config_dir, "OpenRouter is connected."))
}

/// Stops a sign-in that waits too, so it can't connect again on its own.
pub fn disconnect(config_dir: &Path) -> Result<AiModelsView, String> {
    crate::openrouter_sign_in::stop();
    openrouter::disconnect(config_dir)?;
    crate::router_upkeep::nudge();
    Ok(ai_models::view(config_dir, "OpenRouter is disconnected."))
}

/// Ask OpenRouter how the account stands. An error it answers with is on the
/// view (a refused key, a pause); no answer at all is returned.
pub fn check(config_dir: &Path) -> Result<AiModelsView, String> {
    if let Some(p) = providers::provider(config_dir, openrouter::ID) {
        match quota::check_openrouter(config_dir, &p, nyx_core::now_ms()) {
            Err(openrouter::AccountError::Failed(why)) => return Err(why),
            Ok(()) | Err(_) => {}
        }
    }
    Ok(ai_models::view(config_dir, ""))
}

pub fn set_free_only(config_dir: &Path, on: bool) -> Result<AiModelsView, String> {
    openrouter::set_free_only(config_dir, on)?;
    Ok(ai_models::view(config_dir, ""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::harness::{use_key_store_for, MemoryKeyStore};
    use nyx_agent::route::providers::{use_vault_for, MemoryVault};
    use nyx_core::model_registry::quota::{OpenRouterQuota, QuotaLedger};
    use nyx_core::model_registry::store::save_quota;
    use std::sync::Arc;

    /// 2026-11-07 12:00 UTC.
    const NOON: u64 = 1_794_052_800_000;

    #[test]
    fn the_section_tells_every_state_apart() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-openrouter-account-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.as_path();
        use_key_store_for(dir, Arc::new(MemoryKeyStore::new()));
        use_vault_for(dir, Arc::new(MemoryVault::default()));
        let now = |quota: OpenRouterQuota| {
            let ledger = QuotaLedger {
                openrouter: quota,
                ..QuotaLedger::default()
            };
            save_quota(dir, &ledger).unwrap();
            let v = view(dir, NOON);
            (v.connection, v.pause)
        };
        let account = || OpenRouterQuota {
            state: OpenRouterState::FreeOnly,
            free_daily_remaining: Some(4),
            checked_at_ms: NOON,
            ..OpenRouterQuota::default()
        };
        assert_eq!(now(account()), (Connection::Disconnected, None));
        ai_models::add(dir, providers::OPENROUTER_BASE, "sk-abcdefghijklmnopqrstuv").unwrap();
        assert_eq!(now(account()), (Connection::NotAllowed, None));
        ai_models::allow(dir, openrouter::ID).unwrap();
        assert_eq!(now(account()), (Connection::Connected, None));
        assert!(!view(dir, NOON + STALE_MS - 1).stale);
        assert!(view(dir, NOON + STALE_MS).stale);

        let mut a = account();
        a.limited_until_ms = NOON + 1;
        assert_eq!(
            now(a.clone()),
            (Connection::Connected, Some(Pause::RateLimited))
        );
        a.free_daily_remaining = Some(0);
        assert_eq!(
            now(a.clone()),
            (Connection::Connected, Some(Pause::DailyCap))
        );
        a.state = OpenRouterState::Negative;
        assert_eq!(
            now(a.clone()),
            (Connection::Connected, Some(Pause::NoCredit))
        );
        a.refused = true;
        assert_eq!(now(a), (Connection::Reconnect, None));

        set_free_only(dir, true).unwrap();
        assert!(view(dir, NOON).free_only);
        let _offline = nyx_core::offline::force_for_thread(true);
        assert!(view(dir, NOON).offline);
        let _ = std::fs::remove_dir_all(dir);
    }
}
