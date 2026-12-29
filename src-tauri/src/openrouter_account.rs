//! Settings → AI models → OpenRouter: what the section shows, and what its
//! buttons do. The page gets where the connection stands and what's left of
//! the day, never the key, a code or a verifier.

use std::path::Path;

use nyx_agent::free_response_cache::{self, SavedAnswers};
use nyx_agent::route::cost_aware;
use nyx_agent::route::free_roster::{self, Listed};
use nyx_agent::route::providers::openrouter::{self, KeyFrom, Link, Selection};
use nyx_agent::route::route_mode::{self, RouteMode};
use nyx_agent::route::{host, live, providers, quota};
use nyx_core::model_registry::free_budget;
use nyx_core::model_registry::quota::{OpenRouterQuota, OpenRouterState};
use nyx_core::model_registry::{split_provider_model, Route};
use serde::Serialize;
use serde_json::json;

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
    /// Only free models may answer, anywhere in the app.
    pub free_only: bool,
    /// The OpenRouter model picked, by OpenRouter's own id.
    pub pick: Option<String>,
    /// The free models, the automatic order first.
    pub roster: Vec<Listed>,
    /// When OpenRouter's list of free models was last read. 0: never.
    pub roster_read_ms: u64,
    pub paid: Vec<PaidModel>,
    /// The account has credit a paid model can use.
    pub paid_ready: bool,
    /// "Use free cloud models to save cost": Auto may pick a free model.
    pub free_cloud: bool,
    /// "Allow free models that retain but don't train on prompts".
    pub retain: bool,
    pub free_limit: Option<u64>,
    pub free_remaining: Option<u64>,
    /// How today's free requests stand. `None` until OpenRouter is connected.
    pub today: Option<FreeRequests>,
    /// Free models the automatic order holds. 0 just after connecting, while
    /// the list loads.
    pub free_models: usize,
    /// The tokens every model of the automatic order can hold. `None` until
    /// the list is read.
    pub free_context: Option<u64>,
    /// Answers kept for tasks that repeat.
    pub saved_answers: SavedAnswers,
    /// The account was never read, or long enough ago to read again.
    pub stale: bool,
    /// Which of OpenRouter's providers may see chats: "", "zdr" or "allow".
    pub data_policy: String,
    pub keys_page: String,
    /// Why nothing could be saved, in this computer's own words.
    pub keychain_help: String,
}

/// A paid OpenRouter model and its list price.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaidModel {
    pub id: String,
    /// USD per million tokens in and out.
    pub price_in: f64,
    pub price_out: f64,
}

/// Paid models with a price for both ways, by id.
fn paid_models(config_dir: &Path) -> Vec<PaidModel> {
    // The registry's prices are cents per 100 million tokens.
    let usd = |cents: u64| cents as f64 / 10_000.0;
    let (registry, _) = live::snapshot(config_dir);
    registry
        .models
        .iter()
        .filter(|(_, m)| m.route() == Route::OpenRouterPaid && m.state.routable())
        .filter_map(|(id, m)| {
            let (_, wire) = split_provider_model(id)?;
            Some(PaidModel {
                id: wire.into(),
                price_in: usd(m.meta.prices.prompt?),
                price_out: usd(m.meta.prices.completion?),
            })
        })
        .collect()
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
    let roster_read_ms = if connected {
        free_roster::read_at(config_dir)
    } else {
        0
    };
    let roster = if connected {
        free_roster::listed(config_dir, now_ms)
    } else {
        Vec::new()
    };
    // The bundled list stands in until OpenRouter's own is read.
    let free_models = if roster_read_ms == 0 {
        0
    } else {
        roster.iter().filter(|m| m.place.is_some()).count()
    };
    let routing = host::read(config_dir).routing;
    let paid_account = OpenRouterQuota {
        free_only: false,
        ..account.clone()
    };
    OpenRouterView {
        connection,
        pause,
        offline: nyx_core::offline::enabled(),
        free_only: account.free_only,
        pick: openrouter::pick(config_dir),
        roster,
        roster_read_ms,
        paid: if connected {
            paid_models(config_dir)
        } else {
            Vec::new()
        },
        paid_ready: connected && paid_account.permits(false),
        free_cloud: cost_aware::enabled(config_dir),
        retain: routing.retain,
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
        free_context: (free_models > 0)
            .then(|| free_roster::window(config_dir))
            .flatten(),
        saved_answers: free_response_cache::view(config_dir),
        stale: connected && now_ms.saturating_sub(account.checked_at_ms) >= STALE_MS,
        data_policy: routing.data,
        keys_page: openrouter::KEYS_PAGE.into(),
        keychain_help: openrouter::KEYCHAIN_OFF.into(),
    }
}

/// Today's free requests for the composer, while the model selector is on a
/// free OpenRouter model, or on Auto and one gave `chat` its last reply.
pub fn free_requests(config_dir: &Path, chat: &str, now_ms: u64) -> Option<FreeRequests> {
    let v = view(config_dir, now_ms);
    let today = v.today.filter(|_| !v.offline)?;
    let picked_paid = v.paid.iter().any(|m| v.pick.as_ref() == Some(&m.id));
    let free = v.free_only || (!picked_paid && live::answers_free(chat).unwrap_or(false));
    (free && route_mode::load(config_dir) != RouteMode::AlwaysLocal).then_some(today)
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
    let first = providers::provider(config_dir, openrouter::ID).is_none();
    openrouter::connect(config_dir, key, from, other_ai, stop, nyx_core::now_ms())?;
    // A new free-only connection starts with the models that keep prompts but
    // don't train on them allowed. A setting that is there already stands.
    if first && openrouter::free_only(config_dir) && !host::routing_saved(config_dir) {
        save_retain(config_dir, true)?;
    }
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

/// The model selector's choice: "auto", "free", or an OpenRouter model id.
pub fn pick(config_dir: &Path, choice: &str) -> Result<AiModelsView, String> {
    let to = match choice {
        "auto" => Selection::Auto,
        "free" => Selection::Free,
        id => {
            let known = free_roster::listed(config_dir, nyx_core::now_ms())
                .iter()
                .any(|m| m.id == id)
                || paid_models(config_dir).iter().any(|m| m.id == id);
            if !known {
                return Err("OpenRouter no longer offers that model. Pick another one.".into());
            }
            Selection::Model(id.into())
        }
    };
    openrouter::select(config_dir, to)?;
    Ok(ai_models::view(config_dir, ""))
}

/// Read the free models again: now, or when `due` only if the list is old.
/// Asks nothing of a model.
pub fn refresh_models(config_dir: &Path, due: bool) -> Result<AiModelsView, String> {
    let now_ms = nyx_core::now_ms();
    if due {
        free_roster::refresh_if_due(config_dir, false, now_ms);
    } else {
        free_roster::refresh(config_dir, now_ms)
            .map_err(|_| "Couldn't read OpenRouter's list. The last one stays in use.")?;
    }
    Ok(ai_models::view(config_dir, ""))
}

fn save_retain(config_dir: &Path, on: bool) -> Result<(), String> {
    let routing = host::read(config_dir).routing;
    let saved = json!({ "data": routing.data, "retain": on });
    nyx_core::app_json::patch(config_dir, &[("providerRouting", saved)])?;
    host::sync(config_dir);
    free_roster::privacy_changed(config_dir);
    Ok(())
}

/// Whether Auto may answer with free cloud models to save cost.
pub fn set_free_cloud(config_dir: &Path, on: bool) -> Result<AiModelsView, String> {
    cost_aware::set_enabled(config_dir, on)?;
    Ok(ai_models::view(config_dir, ""))
}

/// "Reuse saved answers for repeated tasks".
pub fn set_reuse_answers(config_dir: &Path, on: bool) -> Result<AiModelsView, String> {
    free_response_cache::set_enabled(config_dir, on)?;
    Ok(ai_models::view(config_dir, ""))
}

pub fn clear_saved_answers(config_dir: &Path) -> Result<AiModelsView, String> {
    free_response_cache::clear(config_dir)?;
    Ok(ai_models::view(config_dir, ""))
}

/// Whether to ask about free cloud models now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FreeCloudAsk {
    /// OpenRouter isn't connected yet.
    Later,
    Now,
    /// Asked before, or answered in Settings.
    Never,
}

/// Answers `Now` once per person: saying it is what counts as asked, so a
/// dismissed or closed question never comes back.
pub fn ask_free_cloud(config_dir: &Path) -> Result<FreeCloudAsk, String> {
    if cost_aware::asked(config_dir) {
        return Ok(FreeCloudAsk::Never);
    }
    if openrouter::link(config_dir) != Link::On {
        return Ok(FreeCloudAsk::Later);
    }
    cost_aware::note_asked(config_dir)?;
    Ok(FreeCloudAsk::Now)
}

/// "Allow free models that retain but don't train on prompts".
pub fn set_retain(config_dir: &Path, on: bool) -> Result<AiModelsView, String> {
    save_retain(config_dir, on)?;
    Ok(ai_models::view(config_dir, ""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::harness::{use_key_store_for, MemoryKeyStore};
    use nyx_agent::route::providers::{use_vault_for, MemoryVault};
    use nyx_core::model_registry::quota::QuotaLedger;
    use nyx_core::model_registry::store::{save_quota, save_registry};
    use nyx_core::model_registry::{Listing, ModelMeta, Prices, Registry, SourceKind};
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
        assert_eq!(free_requests(dir, "chat-free", NOON), Some(today.clone()));
        assert_eq!(free_requests(dir, "chat-new", NOON), None);
        assert_eq!(free_requests(dir, "chat-paid", NOON), None);
        let pause = free_budget::Fault::Platform {
            reset_at_ms: Some(NOON + 9_000),
            retry_after_ms: None,
        };
        free_budget::change(dir, |b| b.note(pause, NOON, 250));
        let v = view(dir, NOON);
        assert_eq!(v.pause, Some(Pause::RateLimited));
        assert_eq!(v.today.unwrap().paused_until, NOON + 9_250);

        pick(dir, "free").unwrap();
        assert!(view(dir, NOON).free_only);
        let count = |chat: &str| free_requests(dir, chat, NOON).map(|t| t.used);
        assert_eq!(count("chat-new"), Some(37), "Free is picked");
        route_mode::save(dir, RouteMode::AlwaysLocal).unwrap();
        assert_eq!(count("chat-new"), None, "this computer answers");
        route_mode::save(dir, RouteMode::Auto).unwrap();
        let _offline = nyx_core::offline::force_for_thread(true);
        assert!(view(dir, NOON).offline);
        assert_eq!(free_requests(dir, "chat-free", NOON), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A connected account with credit, in a folder of its own.
    fn connected(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-openrouter-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        use_key_store_for(&dir, Arc::new(MemoryKeyStore::new()));
        use_vault_for(&dir, Arc::new(MemoryVault::default()));
        ai_models::add(
            &dir,
            providers::OPENROUTER_BASE,
            "sk-abcdefghijklmnopqrstuv",
        )
        .unwrap();
        ai_models::allow(&dir, openrouter::ID).unwrap();
        let ledger = QuotaLedger {
            openrouter: OpenRouterQuota {
                state: OpenRouterState::Paid,
                checked_at_ms: NOON,
                ..OpenRouterQuota::default()
            },
            ..QuotaLedger::default()
        };
        save_quota(&dir, &ledger).unwrap();
        dir
    }

    #[test]
    fn free_cloud_is_on_until_turned_off_and_stays_off_through_a_reconnect() {
        let dir = connected("free-cloud");
        assert!(view(&dir, NOON).free_cloud);
        set_free_cloud(&dir, false).unwrap();
        assert!(!view(&dir, NOON).free_cloud);
        disconnect(&dir).unwrap();
        assert!(!view(&dir, NOON).free_cloud);
        ai_models::add(
            &dir,
            providers::OPENROUTER_BASE,
            "sk-abcdefghijklmnopqrstuv",
        )
        .unwrap();
        ai_models::allow(&dir, openrouter::ID).unwrap();
        assert!(!view(&dir, NOON).free_cloud);
        set_free_cloud(&dir, true).unwrap();
        assert!(view(&dir, NOON).free_cloud);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_free_cloud_question_waits_for_openrouter_and_comes_once() {
        let dir = connected("free-cloud-ask");
        assert_eq!(ask_free_cloud(&dir), Ok(FreeCloudAsk::Now));
        assert_eq!(ask_free_cloud(&dir), Ok(FreeCloudAsk::Never));
        assert!(view(&dir, NOON).free_cloud, "asking changes nothing");

        let fresh = connected("free-cloud-later");
        disconnect(&fresh).unwrap();
        assert_eq!(ask_free_cloud(&fresh), Ok(FreeCloudAsk::Later));
        // Used in Settings first: there is nothing left to ask.
        set_free_cloud(&fresh, true).unwrap();
        assert_eq!(ask_free_cloud(&fresh), Ok(FreeCloudAsk::Never));
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(fresh);
    }

    #[test]
    fn retry_on_frontier_needs_a_paid_model_not_just_openrouter() {
        let dir = connected("frontier");
        let ready = || crate::route_mode::view(&dir).frontier_ready;
        let account = |state| {
            let mut ledger = QuotaLedger::default();
            ledger.openrouter.state = state;
            ledger.openrouter.checked_at_ms = NOON;
            save_quota(&dir, &ledger).unwrap();
        };
        assert!(ready());
        account(OpenRouterState::FreeOnly);
        assert!(!ready());
        account(OpenRouterState::Paid);
        assert!(ready());
        pick(&dir, "free").unwrap();
        assert!(!ready(), "only free models may answer");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_free_pick_keeps_free_mode_and_a_paid_pick_leaves_it() {
        let dir = connected("pick");
        let picked = |choice: &str| {
            pick(&dir, choice).unwrap();
            let v = view(&dir, NOON);
            (v.free_only, v.pick)
        };
        let priced = ModelMeta {
            id: "openrouter/vendor/reasoner".into(),
            prices: Prices {
                prompt: Some(5_000),
                completion: Some(25_000),
                ..Prices::default()
            },
            ..ModelMeta::default()
        };
        let mut reg = Registry::default();
        let list = Listing::new(SourceKind::OpenAiCompatible, vec![priced]);
        reg.apply_refresh(&[list], &[], 1);
        save_registry(&dir, &reg).unwrap();

        let glm = "z-ai/glm-5.3:free";
        assert_eq!(picked("free"), (true, None));
        assert_eq!(picked(glm), (true, Some(glm.into())));
        let reasoner = PaidModel {
            id: "vendor/reasoner".into(),
            price_in: 0.5,
            price_out: 2.5,
        };
        let v = view(&dir, NOON);
        assert_eq!((v.paid.contains(&reasoner), v.paid_ready), (true, true));
        assert_eq!(
            picked("vendor/reasoner"),
            (false, Some("vendor/reasoner".into()))
        );
        live::note_answered("chat-was-free", FREE);
        assert_eq!(free_requests(&dir, "chat-was-free", NOON), None);
        assert_eq!(picked("auto"), (false, None));

        let refused = pick(&dir, "vendor/never-listed:free").err();
        assert_eq!(
            refused.as_deref(),
            Some("OpenRouter no longer offers that model. Pick another one.")
        );
        assert_eq!(view(&dir, NOON).pick, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_retention_switch_keeps_the_saved_provider_policy() {
        let dir = connected("retain");
        let saved = json!({ "data": "allow" });
        nyx_core::app_json::patch(&dir, &[("providerRouting", saved)]).unwrap();
        for on in [true, false] {
            set_retain(&dir, on).unwrap();
            let v = view(&dir, NOON);
            assert_eq!((v.retain, v.data_policy.as_str()), (on, "allow"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
