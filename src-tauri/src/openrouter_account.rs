//! Settings → AI models → OpenRouter: what the section shows, and what its
//! buttons do. The page gets where the connection stands and what's left of
//! the day, never the key, a code or a verifier.

use std::path::Path;

use nyx_agent::route::providers::openrouter::{self, KeyFrom, Link};
use nyx_agent::route::{host, live, local, providers, quota};
use nyx_core::model_registry::free_budget;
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

/// The free requests of the day and the minute, as this app counts them for
/// every window. Read-only: OpenRouter sets the limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreeRequests {
    pub used: u64,
    pub limit: u64,
    /// OpenRouter itself has said both numbers today.
    pub known: bool,
    /// Kept for the person's own messages.
    pub reserve: u64,
    /// Unix ms: 00:00 UTC, when the day starts over.
    pub reset_at: u64,
    pub minute_used: usize,
    pub per_minute: usize,
    /// Unix ms: OpenRouter asked everyone to wait until then (0 = no).
    pub paused_until: u64,
    pub pause: Option<Pause>,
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
    /// How today's free requests stand. `None` until OpenRouter is connected.
    pub today: Option<FreeRequests>,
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
    let today = free_budget::load(config_dir).snapshot(now_ms);
    let pause = if !connected {
        None
    } else if account.state == OpenRouterState::Negative {
        Some(Pause::NoCredit)
    } else if account.free_daily_remaining == Some(0) {
        Some(Pause::DailyCap)
    } else if account.limited_until_ms > now_ms || today.paused_until_ms > 0 {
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
        today: connected.then_some(FreeRequests {
            used: today.used,
            limit: today.limit,
            known: today.known,
            reserve: today.reserve,
            reset_at: today.reset_at_ms,
            minute_used: today.minute_used,
            per_minute: free_budget::PER_MINUTE,
            paused_until: today.paused_until_ms,
            pause,
        }),
        free_models,
        stale: connected && now_ms.saturating_sub(account.checked_at_ms) >= STALE_MS,
        data_policy: host::read(config_dir).routing.data,
        keys_page: openrouter::KEYS_PAGE.into(),
        keychain_help: openrouter::KEYCHAIN_OFF.into(),
    }
}

/// Today's free requests for the composer, while a free OpenRouter model
/// answers `chat`: its last reply came from one or waits for one, or it has no
/// reply yet and nothing else is set up to give it.
pub fn free_requests(config_dir: &Path, chat: &str, now_ms: u64) -> Option<FreeRequests> {
    let v = view(config_dir, now_ms);
    let today = v.today.filter(|_| !v.offline)?;
    live::answers_free(chat)
        .unwrap_or_else(|| {
            v.free_only && !other_ai(config_dir) && !local::on_device_installed_ready()
        })
        .then_some(today)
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
/// view (a refused key, a pause); no answer at all is returned. An account that
/// owed credit gets one more try with the person's next message.
pub fn check(config_dir: &Path) -> Result<AiModelsView, String> {
    if let Some(p) = providers::provider(config_dir, openrouter::ID) {
        let read = quota::retry_credit(config_dir, &p, nyx_core::now_ms());
        if let Err(openrouter::AccountError::Failed(why)) = read {
            return Err(why);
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
    const FREE: &str = "openrouter/vendor/alpha:free";

    /// The page knows a stopped turn by its line, so both sides hold the same.
    #[test]
    fn the_page_knows_every_line_a_stopped_turn_ends_with() {
        use nyx_core::model_registry::free_budget::FreeStop;
        let page = include_str!("../../ui/src/features/openrouter-free/stop.ts");
        for stop in [
            FreeStop::DailyCap { until_ms: 0 },
            FreeStop::NoCredit,
            FreeStop::Busy { until_ms: 0 },
        ] {
            assert!(
                page.contains(&format!("\"{}\"", stop.message())),
                "{stop:?}"
            );
        }
    }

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

        // Today's requests show once connected, whoever counted them.
        save_quota(dir, &QuotaLedger::default()).unwrap();
        free_budget::change(dir, |b| {
            assert!(b.begin_sync(true, NOON));
            let day = free_budget::DayRead {
                used: 36,
                limit: 50,
                remaining: 14,
            };
            b.end_sync(Some(day), NOON);
            let lane = free_budget::Lane::Interactive;
            assert_eq!(b.admit(1, lane, NOON), free_budget::Verdict::Go);
        });
        let today = FreeRequests {
            used: 37,
            limit: 50,
            known: true,
            reserve: 10,
            reset_at: 1_794_096_000_000,
            minute_used: 1,
            per_minute: 20,
            paused_until: 0,
            pause: None,
        };
        assert_eq!(view(dir, NOON).today, Some(today.clone()));
        live::note_answered("chat-free", FREE);
        live::note_answered("chat-paid", "openrouter/vendor/reasoner");
        assert_eq!(free_requests(dir, "chat-free", NOON), Some(today));
        assert_eq!(free_requests(dir, "chat-paid", NOON), None);
        let pause = free_budget::Fault::Platform {
            reset_at_ms: Some(NOON + 9_000),
            retry_after_ms: None,
        };
        free_budget::change(dir, |b| b.note(pause, NOON, 250));
        let v = view(dir, NOON);
        assert_eq!(v.pause, Some(Pause::RateLimited));
        assert_eq!(v.today.unwrap().paused_until, NOON + 9_250);

        set_free_only(dir, true).unwrap();
        assert!(view(dir, NOON).free_only);
        let _offline = nyx_core::offline::force_for_thread(true);
        assert!(view(dir, NOON).offline);
        assert_eq!(free_requests(dir, "chat-free", NOON), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
