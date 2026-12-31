//! Fast, cached online provider availability for routing decisions.
//!
//! Reads only local config, keyring cache, and connectivity state — never
//! blocks a turn on a network probe. OS offline signals immediately mark all
//! online providers unavailable. Failures record exponential backoff so flaky
//! or offline endpoints fall back cleanly without retrying on every turn.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use nyx_core::model_registry::Credential;
use serde::{Deserialize, Serialize};

use super::connectivity::{self, NetState};
use super::providers;

/// Initial failure backoff duration (30 seconds).
pub const BASE_BACKOFF_MS: u64 = 30_000;
/// Maximum failure backoff duration (10 minutes).
pub const MAX_BACKOFF_MS: u64 = 10 * 60 * 1_000;
/// Maximum exponent applied to [`BASE_BACKOFF_MS`].
const MAX_BACKOFF_SHIFT: u32 = 4;

/// Cached availability for one online provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAvailability {
    pub id: String,
    pub configured: bool,
    pub free: bool,
    pub healthy: bool,
    pub backoff_until_ms: u64,
    pub consecutive_failures: u32,
    pub last_checked_ms: u64,
}

impl ProviderAvailability {
    /// Whether this provider can accept a request at `now_ms` without waiting.
    pub fn ready_at(&self, now_ms: u64) -> bool {
        self.configured && self.healthy && now_ms >= self.backoff_until_ms
    }
}

/// Snapshot of all online providers for a given config directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineAvailability {
    pub offline: bool,
    pub providers: Vec<ProviderAvailability>,
    pub updated_at_ms: u64,
}

impl OnlineAvailability {
    /// True when at least one online provider is configured and connected.
    pub fn has_connected(&self) -> bool {
        !self.offline && self.providers.iter().any(|p| p.configured)
    }

    /// Best available online provider at `now_ms`. Prefers free providers
    /// (e.g. OpenRouter free) before paid when both are connected and healthy.
    pub fn best_candidate(&self, now_ms: u64) -> Option<&ProviderAvailability> {
        if self.offline {
            return None;
        }
        self.providers
            .iter()
            .filter(|p| p.ready_at(now_ms))
            .max_by_key(|p| (p.free, p.healthy))
    }
}

#[derive(Debug, Default)]
struct CachedEntry {
    backoff: HashMap<String, (u32, u64)>,
    last_snapshot: Option<OnlineAvailability>,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, CachedEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedEntry>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn backoff_duration_ms(consecutive_failures: u32) -> u64 {
    let shift = consecutive_failures
        .saturating_sub(1)
        .min(MAX_BACKOFF_SHIFT);
    BASE_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_BACKOFF_MS)
}

/// Read the cached online availability snapshot instantly from local config.
/// Performs zero network probes.
pub fn snapshot(config_dir: &Path, now_ms: u64) -> OnlineAvailability {
    let offline = matches!(connectivity::state(), NetState::Offline);
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(config_dir.to_path_buf()).or_default();

    let mut list = Vec::new();
    if !offline {
        // Built-in xAI credential (plan sign-in or API key).
        let (reg, _) = super::live::snapshot(config_dir);
        if reg.entitlement.credential != Credential::None {
            let (fails, until) = entry.backoff.get("xai").copied().unwrap_or((0, 0));
            list.push(ProviderAvailability {
                id: "xai".into(),
                configured: true,
                free: false,
                healthy: now_ms >= until,
                backoff_until_ms: until,
                consecutive_failures: fails,
                last_checked_ms: now_ms,
            });
        }

        // User-added providers with a key and destination grant (no network calls).
        let usable = providers::usable(config_dir, providers::call_data(false));
        let all_providers = providers::load_providers(config_dir);
        for p in all_providers {
            if !usable.contains(&p.id) {
                continue;
            }
            let (fails, until) = entry.backoff.get(&p.id).copied().unwrap_or((0, 0));
            let is_free = p.free_only;
            list.push(ProviderAvailability {
                id: p.id,
                configured: true,
                free: is_free,
                healthy: now_ms >= until,
                backoff_until_ms: until,
                consecutive_failures: fails,
                last_checked_ms: now_ms,
            });
        }
    }

    let snap = OnlineAvailability {
        offline,
        providers: list,
        updated_at_ms: now_ms,
    };
    entry.last_snapshot = Some(snap.clone());
    snap
}

/// Best available online provider right now from cached state (no network probe).
pub fn best_candidate(config_dir: &Path, now_ms: u64) -> Option<ProviderAvailability> {
    snapshot(config_dir, now_ms).best_candidate(now_ms).cloned()
}

/// Record a provider failure and apply exponential backoff.
pub fn note_failure(config_dir: &Path, provider_id: &str, now_ms: u64) {
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(config_dir.to_path_buf()).or_default();
    let (fails, _) = entry.backoff.get(provider_id).copied().unwrap_or((0, 0));
    let next_fails = fails.saturating_add(1);
    let until = now_ms.saturating_add(backoff_duration_ms(next_fails));
    entry
        .backoff
        .insert(provider_id.to_string(), (next_fails, until));
    entry.last_snapshot = None;
}

/// Clear backoff for a provider after a successful request.
pub fn note_success(config_dir: &Path, provider_id: &str) {
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(config_dir) {
        entry.backoff.remove(provider_id);
        entry.last_snapshot = None;
    }
}

/// Invalidate cached availability after adding/removing a provider or changing network state.
pub fn invalidate(config_dir: &Path) {
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(config_dir) {
        entry.last_snapshot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::connectivity::ForceOffline;

    #[test]
    fn no_providers_configured_returns_none_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let snap = snapshot(dir.path(), 1_000);
        assert!(!snap.has_connected());
        assert!(snap.best_candidate(1_000).is_none());
    }

    #[test]
    fn offline_signal_marks_all_online_unavailable_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let _off = ForceOffline::on();
        let snap = snapshot(dir.path(), 1_000);
        assert!(snap.offline);
        assert!(!snap.has_connected());
        assert!(snap.best_candidate(1_000).is_none());
    }

    #[test]
    fn best_candidate_prefers_free_before_paid_and_respects_backoff() {
        let avail = OnlineAvailability {
            offline: false,
            updated_at_ms: 1_000,
            providers: vec![
                ProviderAvailability {
                    id: "xai".into(),
                    configured: true,
                    free: false,
                    healthy: true,
                    backoff_until_ms: 0,
                    consecutive_failures: 0,
                    last_checked_ms: 1_000,
                },
                ProviderAvailability {
                    id: "openrouter".into(),
                    configured: true,
                    free: true,
                    healthy: true,
                    backoff_until_ms: 0,
                    consecutive_failures: 0,
                    last_checked_ms: 1_000,
                },
            ],
        };
        assert_eq!(avail.best_candidate(1_000).unwrap().id, "openrouter");

        let mut backed_off = avail;
        backed_off.providers[1].backoff_until_ms = 60_000;
        backed_off.providers[1].healthy = false;
        assert_eq!(backed_off.best_candidate(1_000).unwrap().id, "xai");
        assert_eq!(backed_off.best_candidate(60_000).unwrap().id, "xai");
    }

    #[test]
    fn exponential_backoff_grows_and_clears_on_success() {
        let dir = tempfile::tempdir().unwrap();
        note_failure(dir.path(), "openrouter", 1_000);
        {
            let map = cache().lock().unwrap();
            let (fails, until) = map[dir.path()].backoff["openrouter"];
            assert_eq!(fails, 1);
            assert_eq!(until, 1_000 + BASE_BACKOFF_MS);
        }
        note_failure(dir.path(), "openrouter", 2_000);
        {
            let map = cache().lock().unwrap();
            let (fails, until) = map[dir.path()].backoff["openrouter"];
            assert_eq!(fails, 2);
            assert_eq!(until, 2_000 + BASE_BACKOFF_MS * 2);
        }
        note_success(dir.path(), "openrouter");
        let map = cache().lock().unwrap();
        assert!(!map[dir.path()].backoff.contains_key("openrouter"));
    }

    #[test]
    fn runtime_invalidate_clears_cached_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let _ = snapshot(dir.path(), 1_000);
        assert!(cache().lock().unwrap()[dir.path()].last_snapshot.is_some());
        invalidate(dir.path());
        assert!(cache().lock().unwrap()[dir.path()].last_snapshot.is_none());
    }
}
