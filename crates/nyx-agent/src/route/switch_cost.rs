//! What a model switch costs right now, beyond the history's price.
//!
//! A cloud switch re-sends the chat's history uncached, unless that history
//! is uncached anyway: the provider's prompt cache has gone cold since the
//! chat's last call, or a compaction just rebuilt the prefix. A local swap
//! costs its load time, estimated from the model file's size and the last
//! load this computer measured.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Why a switch costs no cache this call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchFree {
    /// The chat's last call is older than the provider's cache lifetime.
    ColdCache,
    /// A compaction rebuilt the chat's prefix since its last call.
    Compacted,
}

impl SwitchFree {
    /// The route rule that names it.
    pub fn rule(self) -> &'static str {
        match self {
            SwitchFree::ColdCache => "switch:cold",
            SwitchFree::Compacted => "switch:compacted",
        }
    }
}

/// How long a provider keeps a prompt cache with no use, when its replies
/// don't say: 5 minutes, Anthropic's documented default for an `ephemeral`
/// breakpoint. xAI and OpenRouter-routed models publish none, so they take
/// it too.
pub const DEFAULT_CACHE_LIFETIME_MS: u64 = 5 * 60 * 1000;

/// Anthropic's documented 1 hour cache, seen in a reply's usage as
/// `cache_creation.ephemeral_1h_input_tokens`.
pub const ANTHROPIC_LONG_CACHE_MS: u64 = 60 * 60 * 1000;

/// Cache lifetimes the providers' own replies reported, by registry id.
static LIFETIMES: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

/// Each chat's last routed call, unix ms.
static LAST_CALL: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

/// Chats whose prefix a compaction rebuilt and no call has used since.
static COMPACTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Chats kept before the maps start over, as the episode map does.
const CHATS_CAP: usize = 512;

/// A provider reply showed how long `model`'s cache lives.
pub fn note_cache_lifetime(model: &str, ms: u64) {
    let mut m = LIFETIMES.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= CHATS_CAP && !m.contains_key(model) {
        m.clear();
    }
    m.insert(model.to_string(), ms);
}

/// How long `model`'s prompt cache lives with no use.
pub fn cache_lifetime_ms(model: &str) -> u64 {
    LIFETIMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(model)
        .copied()
        .unwrap_or(DEFAULT_CACHE_LIFETIME_MS)
}

/// Stamp `key`'s call at `now_ms` and return how long the chat sat idle
/// before it. `None` for its first call.
pub fn touch(key: &str, now_ms: u64) -> Option<u64> {
    let mut m = LAST_CALL.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= CHATS_CAP && !m.contains_key(key) {
        m.clear();
    }
    m.insert(key.to_string(), now_ms)
        .map(|last| now_ms.saturating_sub(last))
}

/// A compaction just rebuilt `key`'s history.
pub fn note_compacted(key: &str) {
    if key.is_empty() {
        return;
    }
    let mut m = COMPACTED.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= CHATS_CAP && !m.contains(key) {
        m.clear();
    }
    m.insert(key.to_string());
}

/// Whether a compaction rebuilt `key`'s history since its last call,
/// clearing the note: only the first call after it gets the free switch.
pub fn take_compacted(key: &str) -> bool {
    COMPACTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key)
}

/// Why a switch from `model` is free for a chat that sat `idle_ms`, or
/// `None` when it re-sends a warm history.
pub fn switch_free(compacted: bool, model: &str, idle_ms: Option<u64>) -> Option<SwitchFree> {
    if compacted {
        Some(SwitchFree::Compacted)
    } else if idle_ms.is_some_and(|idle| idle > cache_lifetime_ms(model)) {
        Some(SwitchFree::ColdCache)
    } else {
        None
    }
}

/// The last measured local load, in ms per GB of model file. `0` until one.
static LOAD_MS_PER_GB: AtomicU64 = AtomicU64::new(0);

/// A local model file of `file_mb` took `load_ms` to load.
pub fn note_local_load(file_mb: u64, load_ms: u64) {
    if file_mb > 0 && load_ms > 0 {
        LOAD_MS_PER_GB.store(load_ms.saturating_mul(1024) / file_mb, Ordering::SeqCst);
    }
}

/// The last measured load rate, ms per GB, or `None` before any load.
pub fn local_load_rate() -> Option<u64> {
    Some(LOAD_MS_PER_GB.load(Ordering::SeqCst)).filter(|&r| r > 0)
}

/// Estimated load time of a `file_mb` model at `ms_per_gb`.
pub fn est_load_ms(file_mb: u64, ms_per_gb: u64) -> u64 {
    file_mb.saturating_mul(ms_per_gb) / 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_goes_cold_after_its_lifetime_and_a_compaction_frees_one_call() {
        let model = "switch-cost-test/model";
        assert_eq!(cache_lifetime_ms(model), 300_000);
        assert_eq!(switch_free(false, model, Some(300_000)), None);
        assert_eq!(
            switch_free(false, model, Some(300_001)),
            Some(SwitchFree::ColdCache)
        );
        assert_eq!(switch_free(false, model, None), None);
        note_cache_lifetime(model, ANTHROPIC_LONG_CACHE_MS);
        assert_eq!(switch_free(false, model, Some(300_001)), None);
        assert_eq!(
            switch_free(false, model, Some(3_600_001)),
            Some(SwitchFree::ColdCache)
        );

        let key = "switch-cost-test-chat";
        assert_eq!(touch(key, 1_000), None);
        assert_eq!(touch(key, 61_000), Some(60_000));
        note_compacted(key);
        assert!(take_compacted(key));
        assert!(!take_compacted(key));
    }

    #[test]
    fn a_load_estimate_scales_the_last_measured_rate_by_file_size() {
        assert_eq!(est_load_ms(16_384, 500), 8_000);
        assert_eq!(est_load_ms(2_048, 500), 1_000);
    }
}
