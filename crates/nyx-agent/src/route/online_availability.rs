//! Fast, cached online provider availability for routing decisions.
//!
//! Routing reads cached state only — never blocks a turn on a network probe.
//! Local config changes (`add_provider_as`, `remove_provider`, registry mtime)
//! invalidate the cache immediately without restarting. OS offline signals
//! mark all online providers unavailable immediately. Mid-turn online failures
//! record exponential backoff per provider so failing endpoints are skipped
//! briefly and retried later in the background.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use nyx_core::model_registry::quota::OpenRouterState;
use nyx_core::model_registry::Credential;

/// Initial failure backoff duration (30 seconds).
pub const BASE_BACKOFF_MS: u64 = 30_000;
/// Maximum failure backoff duration (30 minutes).
pub const MAX_BACKOFF_MS: u64 = 1_800_000;

/// Billing class of a configured online provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderTier {
    Free,
    Paid,
    FreeAndPaid,
}

impl ProviderTier {
    pub fn offers_free(self) -> bool {
        matches!(self, Self::Free | Self::FreeAndPaid)
    }

    pub fn offers_paid(self) -> bool {
        matches!(self, Self::Paid | Self::FreeAndPaid)
    }
}

/// Last known runtime health of a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HealthStatus {
    #[default]
    Unknown,
    Healthy,
    Degraded,
    BackedOff,
}

/// Cached availability entry for one configured provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAvailability {
    pub id: String,
    pub configured: bool,
    pub tier: ProviderTier,
    pub health: HealthStatus,
    pub consecutive_failures: u32,
    pub backoff_until_ms: u64,
    pub last_checked_ms: u64,
}

impl ProviderAvailability {
    pub fn is_available(&self, now_ms: u64) -> bool {
        self.configured && self.backoff_until_ms <= now_ms
    }

    /// Whether this provider can accept a request at `now_ms` without waiting.
    pub fn ready_at(&self, now_ms: u64) -> bool {
        self.is_available(now_ms)
    }

    /// True when this provider can serve a free / free-tier model.
    pub fn free(&self) -> bool {
        self.tier.offers_free()
    }

    /// True when the provider is not currently in failure backoff.
    pub fn healthy(&self) -> bool {
        !matches!(self.health, HealthStatus::BackedOff)
    }
}

/// Point-in-time snapshot of all configured online providers for a config dir.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnlineAvailability {
    pub providers: BTreeMap<String, ProviderAvailability>,
    pub offline: bool,
    pub updated_at_ms: u64,
}

impl OnlineAvailability {
    pub fn any_configured(&self) -> bool {
        self.providers.values().any(|p| p.configured)
    }

    /// True when at least one online provider is configured and the OS is online.
    pub fn has_connected(&self) -> bool {
        !self.offline && self.any_configured()
    }

    pub fn any_available(&self, now_ms: u64) -> bool {
        !self.offline && self.providers.values().any(|p| p.is_available(now_ms))
    }

    pub fn any_free_available(&self, now_ms: u64) -> bool {
        !self.offline
            && self
                .providers
                .values()
                .any(|p| p.tier.offers_free() && p.is_available(now_ms))
    }

    pub fn any_paid_available(&self, now_ms: u64) -> bool {
        !self.offline
            && self
                .providers
                .values()
                .any(|p| p.tier.offers_paid() && p.is_available(now_ms))
    }

    pub fn provider_available(&self, id: &str, now_ms: u64) -> bool {
        !self.offline
            && self
                .providers
                .get(&normalize_provider(id))
                .is_some_and(|p| p.is_available(now_ms))
    }

    /// Best available online provider at `now_ms`. Prefers free providers
    /// (e.g. OpenRouter free) before paid when both are connected and ready.
    pub fn best_candidate(&self, now_ms: u64) -> Option<&ProviderAvailability> {
        if self.offline {
            return None;
        }
        self.providers
            .values()
            .filter(|p| p.ready_at(now_ms))
            .max_by_key(|p| (p.free(), p.healthy()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    providers: Option<(SystemTime, u64)>,
    registry: Option<(SystemTime, u64)>,
}

#[derive(Debug, Clone)]
struct CachedState {
    stamp: Stamp,
    availability: OnlineAvailability,
    dirty: bool,
}

static CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn current_stamp(config_dir: &Path) -> Stamp {
    Stamp {
        providers: file_stamp(&config_dir.join("models").join("providers.json")),
        registry: file_stamp(&config_dir.join("models").join("registry.json")),
    }
}

fn is_offline() -> bool {
    matches!(
        super::connectivity::state(),
        super::connectivity::NetState::Offline
    ) || nyx_core::offline::enabled()
}

/// Normalize a model id (`openrouter/foo/bar`, `grok-4.7`) or provider id to its cache key.
pub fn normalize_provider(provider_or_model: &str) -> String {
    let trimmed = provider_or_model.trim();
    if let Some((provider, _)) = trimmed.split_once('/') {
        return provider.to_ascii_lowercase();
    }
    let low = trimmed.to_ascii_lowercase();
    if low == "xai" || low.starts_with("grok-") {
        "xai".to_string()
    } else {
        low
    }
}

fn backoff_duration_ms(consecutive_failures: u32) -> u64 {
    let shift = consecutive_failures.saturating_sub(1).min(6);
    BASE_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_BACKOFF_MS)
}

fn build_from_local_config(
    config_dir: &Path,
    now_ms: u64,
    prev: Option<&BTreeMap<String, ProviderAvailability>>,
) -> OnlineAvailability {
    let mut providers = BTreeMap::new();
    let keep_health = |id: &str, tier: ProviderTier| -> ProviderAvailability {
        match prev.and_then(|m| m.get(id)) {
            Some(old) => ProviderAvailability {
                id: id.to_string(),
                configured: true,
                tier,
                health: old.health,
                consecutive_failures: old.consecutive_failures,
                backoff_until_ms: old.backoff_until_ms,
                last_checked_ms: old.last_checked_ms,
            },
            None => ProviderAvailability {
                id: id.to_string(),
                configured: true,
                tier,
                health: HealthStatus::Unknown,
                consecutive_failures: 0,
                backoff_until_ms: 0,
                last_checked_ms: now_ms,
            },
        }
    };

    let (reg, _) = super::live::snapshot(config_dir);
    if reg.entitlement.credential != Credential::None {
        providers.insert("xai".to_string(), keep_health("xai", ProviderTier::Paid));
    }

    let data = super::providers::call_data(false);
    if crate::chatgpt_plan::usable(config_dir, data) {
        providers.insert(
            "chatgpt_plan".to_string(),
            keep_health("chatgpt_plan", ProviderTier::Paid),
        );
    }

    let openrouter_quota = super::quota::standing(config_dir, now_ms).openrouter;
    for id in super::providers::usable(config_dir, data) {
        let tier = if id == super::providers::openrouter::ID {
            let free_only = super::providers::openrouter::free_only(config_dir)
                || matches!(openrouter_quota.state, OpenRouterState::FreeOnly);
            if free_only {
                ProviderTier::Free
            } else {
                ProviderTier::FreeAndPaid
            }
        } else {
            ProviderTier::Paid
        };
        providers.insert(id.clone(), keep_health(&id, tier));
    }

    OnlineAvailability {
        providers,
        offline: is_offline(),
        updated_at_ms: now_ms,
    }
}

/// Instant, non-blocking snapshot of cached online provider availability.
/// Rebuilds only from local config files when missing, dirty, or changed on disk.
pub fn snapshot(config_dir: &Path, now_ms: u64) -> OnlineAvailability {
    let stamp = current_stamp(config_dir);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let needs_rebuild = match cache.get(config_dir) {
        None => true,
        Some(entry) => entry.dirty || entry.stamp != stamp,
    };
    if needs_rebuild {
        let prev = cache.get(config_dir).map(|e| &e.availability.providers);
        let built = build_from_local_config(config_dir, now_ms, prev);
        cache.insert(
            config_dir.to_path_buf(),
            CachedState {
                stamp,
                availability: built.clone(),
                dirty: false,
            },
        );
        return built;
    }
    let entry = cache.get_mut(config_dir).expect("checked above");
    entry.availability.offline = is_offline();
    entry.availability.clone()
}

/// Best available online provider right now from cached state (no network probe).
pub fn best_candidate(config_dir: &Path, now_ms: u64) -> Option<ProviderAvailability> {
    snapshot(config_dir, now_ms).best_candidate(now_ms).cloned()
}

/// Mark `config_dir`'s cached availability dirty so the next `snapshot()`
/// re-reads local config immediately (e.g., after adding/removing a provider).
pub fn invalidate(config_dir: &Path) {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.get_mut(config_dir) {
        entry.dirty = true;
    }
}

/// Record a failed online request for `provider_or_model` with exponential backoff.
pub fn note_failure(config_dir: &Path, provider_or_model: &str, now_ms: u64) {
    if super::local::is_local(provider_or_model) {
        return;
    }
    // A refused Grok 5 beta call says nothing about the other xAI models.
    if nyx_core::model_registry::grok5::is_grok5(provider_or_model)
        && nyx_core::model_registry::grok5::state(&super::live::snapshot(config_dir).0)
            == Some(nyx_core::model_registry::ModelState::NotInPlan)
    {
        return;
    }
    let key = normalize_provider(provider_or_model);
    if key.is_empty() {
        return;
    }
    // Ensure cache exists before applying backoff so metadata stays intact.
    let _ = snapshot(config_dir, now_ms);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.get_mut(config_dir) {
        let slot = entry
            .availability
            .providers
            .entry(key.clone())
            .or_insert_with(|| ProviderAvailability {
                id: key,
                configured: false,
                tier: ProviderTier::Paid,
                health: HealthStatus::Unknown,
                consecutive_failures: 0,
                backoff_until_ms: 0,
                last_checked_ms: now_ms,
            });
        slot.consecutive_failures = slot.consecutive_failures.saturating_add(1);
        slot.health = HealthStatus::BackedOff;
        slot.backoff_until_ms =
            now_ms.saturating_add(backoff_duration_ms(slot.consecutive_failures));
        slot.last_checked_ms = now_ms;
    }
}

/// Record a successful online request for `provider_or_model`, clearing backoff.
pub fn note_success(config_dir: &Path, provider_or_model: &str, now_ms: u64) {
    if super::local::is_local(provider_or_model) {
        return;
    }
    let key = normalize_provider(provider_or_model);
    if key.is_empty() {
        return;
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.get_mut(config_dir) {
        if let Some(slot) = entry.availability.providers.get_mut(&key) {
            slot.consecutive_failures = 0;
            slot.backoff_until_ms = 0;
            slot.health = HealthStatus::Healthy;
            slot.last_checked_ms = now_ms;
        }
    }
}

#[cfg(test)]
pub fn clear_for_tests(config_dir: &Path) {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.remove(config_dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::connectivity::ForceOffline;
    use nyx_core::model_registry::store::save_registry;
    use nyx_core::model_registry::{Credential, Registry};

    #[test]
    fn no_providers_configured_reports_unavailable_without_network() {
        let dir = crate::harness::test_dir("oa-none");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let snap = snapshot(&dir, 1_000);
        assert!(!snap.any_configured());
        assert!(!snap.has_connected());
        assert!(!snap.any_available(1_000));
        assert!(!snap.any_free_available(1_000));
        assert!(!snap.any_paid_available(1_000));
        assert!(snap.best_candidate(1_000).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn offline_signal_immediately_marks_configured_providers_unavailable() {
        let dir = crate::harness::test_dir("oa-offline");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::Plan;
        save_registry(&dir, &reg).unwrap();
        invalidate(&dir);

        let online = snapshot(&dir, 1_000);
        assert!(online.any_configured());
        assert!(online.has_connected());
        assert!(online.any_available(1_000));
        assert!(online.any_paid_available(1_000));

        {
            let _off = ForceOffline::on();
            let off = snapshot(&dir, 1_000);
            assert!(off.offline);
            assert!(!off.has_connected());
            assert!(!off.any_available(1_000));
            assert!(!off.any_paid_available(1_000));
            assert!(off.best_candidate(1_000).is_none());
        }

        let back = snapshot(&dir, 1_001);
        assert!(!back.offline);
        assert!(back.any_available(1_001));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exponential_backoff_grows_and_success_clears_it() {
        let dir = crate::harness::test_dir("oa-backoff");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::Plan;
        save_registry(&dir, &reg).unwrap();
        invalidate(&dir);

        note_failure(&dir, "grok-4.7", 1_000);
        let s1 = snapshot(&dir, 1_000);
        assert!(!s1.provider_available("xai", 1_000));
        assert_eq!(s1.providers["xai"].backoff_until_ms, 31_000);
        assert!(s1.provider_available("xai", 31_000));

        note_failure(&dir, "grok-4.7", 31_000);
        let s2 = snapshot(&dir, 31_000);
        assert_eq!(s2.providers["xai"].consecutive_failures, 2);
        assert_eq!(s2.providers["xai"].backoff_until_ms, 91_000);

        note_success(&dir, "grok-4.7", 32_000);
        let s3 = snapshot(&dir, 32_000);
        assert_eq!(s3.providers["xai"].consecutive_failures, 0);
        assert_eq!(s3.providers["xai"].health, HealthStatus::Healthy);
        assert!(s3.provider_available("xai", 32_000));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn invalidate_updates_availability_without_restart() {
        let dir = crate::harness::test_dir("oa-runtime-add");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let before = snapshot(&dir, 1_000);
        assert!(!before.any_available(1_000));

        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        save_registry(&dir, &reg).unwrap();
        invalidate(&dir);

        let after = snapshot(&dir, 1_001);
        assert!(after.any_available(1_001));
        assert!(after.provider_available("xai", 1_001));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn best_candidate_prefers_free_before_paid_and_respects_backoff() {
        let avail = OnlineAvailability {
            offline: false,
            updated_at_ms: 1_000,
            providers: BTreeMap::from([
                (
                    "xai".into(),
                    ProviderAvailability {
                        id: "xai".into(),
                        configured: true,
                        tier: ProviderTier::Paid,
                        health: HealthStatus::Healthy,
                        backoff_until_ms: 0,
                        consecutive_failures: 0,
                        last_checked_ms: 1_000,
                    },
                ),
                (
                    "openrouter".into(),
                    ProviderAvailability {
                        id: "openrouter".into(),
                        configured: true,
                        tier: ProviderTier::Free,
                        health: HealthStatus::Healthy,
                        backoff_until_ms: 0,
                        consecutive_failures: 0,
                        last_checked_ms: 1_000,
                    },
                ),
            ]),
        };
        assert_eq!(avail.best_candidate(1_000).unwrap().id, "openrouter");

        let mut backed_off = avail;
        backed_off
            .providers
            .get_mut("openrouter")
            .unwrap()
            .backoff_until_ms = 60_000;
        backed_off.providers.get_mut("openrouter").unwrap().health = HealthStatus::BackedOff;
        assert_eq!(backed_off.best_candidate(1_000).unwrap().id, "xai");
        assert_eq!(backed_off.best_candidate(60_000).unwrap().id, "openrouter");
    }
}
