//! Shared cross-surface dedup ledger for suggestions and offers.
//!
//! Tracks live topics shown on any surface (Pulse routine offers, Home chips,
//! proactive outreach, goal follow-ups) and dismissed topics so the same
//! suggestion does not appear twice and a dismissal on one surface suppresses
//! it everywhere. Pure Rust, local JSON file.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ideas::{same_topic_words, topic_words};
use crate::text_quality::dedup_key;

pub const FILE_NAME: &str = "surface-dedup.json";
pub const DEFAULT_LIVE_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
pub const DEFAULT_DISMISS_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
pub const SURFACE_HOME: &str = "home";
pub const SURFACE_CHIPS: &str = "chips";
pub const SURFACE_PROACTIVE: &str = "proactive";
pub const SURFACE_PULSE_IDEA: &str = "pulse_idea";
pub const SURFACE_WORKBOARD_AUTO: &str = "workboard_auto";
const ENTRY_CAP: usize = 256;

/// Canonical surface priority (lower rank wins: Home > chips > proactive >
/// Pulse Ideas > automatic Workboard suggestions).
pub fn surface_rank(surface: &str) -> u8 {
    match surface.trim() {
        SURFACE_HOME | "home_needs_attention" | "home_follow_up" => 1,
        SURFACE_CHIPS | "quick_chips" => 2,
        SURFACE_PROACTIVE | "proactive_outreach" => 3,
        SURFACE_PULSE_IDEA | "pulse_ask_offer" => 4,
        SURFACE_WORKBOARD_AUTO => 5,
        _ => 6,
    }
}

/// True when two free-text topic strings refer to the same canonical topic.
pub fn matches_text(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    matches_topic(
        &dedup_key(a),
        &topic_words(a),
        &dedup_key(b),
        &topic_words(b),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceEntry {
    pub dedup_key: String,
    #[serde(default)]
    pub topic_words: Vec<String>,
    pub surface: String,
    pub at_ms: u64,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DismissedEntry {
    pub dedup_key: String,
    #[serde(default)]
    pub topic_words: Vec<String>,
    pub dismissed_at_ms: u64,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceDedupLedger {
    #[serde(default)]
    pub live: Vec<SurfaceEntry>,
    #[serde(default)]
    pub dismissed: Vec<DismissedEntry>,
}

fn matches_topic(key: &str, words: &[String], other_key: &str, other_words: &[String]) -> bool {
    if !key.is_empty() && !other_key.is_empty() && key == other_key {
        return true;
    }
    same_topic_words(words, other_words)
}

impl SurfaceDedupLedger {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let raw = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::pulse_writer::write_atomic(path, &raw)
    }

    pub fn prune(&mut self, now_ms: u64) {
        self.live.retain(|e| e.expires_ms > now_ms);
        self.dismissed.retain(|e| e.expires_ms > now_ms);
        if self.live.len() > ENTRY_CAP {
            let drop = self.live.len() - ENTRY_CAP;
            self.live.drain(0..drop);
        }
        if self.dismissed.len() > ENTRY_CAP {
            let drop = self.dismissed.len() - ENTRY_CAP;
            self.dismissed.drain(0..drop);
        }
    }

    pub fn note_live(&mut self, surface: &str, text: &str, now_ms: u64, ttl_ms: u64) {
        let trimmed = text.trim();
        let surface = surface.trim();
        if trimmed.is_empty() || surface.is_empty() {
            return;
        }
        let key = dedup_key(trimmed);
        let words = topic_words(trimmed);
        let expires_ms = now_ms.saturating_add(ttl_ms);
        if let Some(existing) = self
            .live
            .iter_mut()
            .find(|e| e.surface == surface && e.dedup_key == key)
        {
            existing.topic_words = words;
            existing.at_ms = now_ms;
            existing.expires_ms = existing.expires_ms.max(expires_ms);
        } else {
            self.live.push(SurfaceEntry {
                dedup_key: key,
                topic_words: words,
                surface: surface.to_string(),
                at_ms: now_ms,
                expires_ms,
            });
        }
        self.prune(now_ms);
    }

    pub fn note_dismissed(&mut self, text: &str, now_ms: u64, ttl_ms: u64) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = dedup_key(trimmed);
        let words = topic_words(trimmed);
        let expires_ms = now_ms.saturating_add(ttl_ms);
        self.live
            .retain(|e| !matches_topic(&key, &words, &e.dedup_key, &e.topic_words));
        if let Some(existing) = self.dismissed.iter_mut().find(|e| e.dedup_key == key) {
            existing.topic_words = words;
            existing.dismissed_at_ms = now_ms;
            existing.expires_ms = existing.expires_ms.max(expires_ms);
        } else {
            self.dismissed.push(DismissedEntry {
                dedup_key: key,
                topic_words: words,
                dismissed_at_ms: now_ms,
                expires_ms,
            });
        }
        self.prune(now_ms);
    }

    pub fn is_live_elsewhere(&self, text: &str, exclude_surface: &str, now_ms: u64) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let key = dedup_key(trimmed);
        let words = topic_words(trimmed);
        self.live.iter().any(|e| {
            e.expires_ms > now_ms
                && e.surface != exclude_surface
                && matches_topic(&key, &words, &e.dedup_key, &e.topic_words)
        })
    }

    pub fn is_dismissed(&self, text: &str, now_ms: u64) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let key = dedup_key(trimmed);
        let words = topic_words(trimmed);
        self.dismissed.iter().any(|e| {
            e.expires_ms > now_ms && matches_topic(&key, &words, &e.dedup_key, &e.topic_words)
        })
    }

    /// True when `text` is dismissed anywhere OR already live on a different
    /// surface with equal or higher priority (`surface_rank`).
    pub fn is_blocked_for(&self, surface: &str, text: &str, now_ms: u64) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.is_dismissed(trimmed, now_ms) {
            return true;
        }
        let my_rank = surface_rank(surface);
        let key = dedup_key(trimmed);
        let words = topic_words(trimmed);
        self.live.iter().any(|e| {
            e.expires_ms > now_ms
                && e.surface != surface
                && surface_rank(&e.surface) <= my_rank
                && matches_topic(&key, &words, &e.dedup_key, &e.topic_words)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_elsewhere_blocks_matching_topics_and_expires() {
        let mut ledger = SurfaceDedupLedger::default();
        let now = 1_000_000u64;
        ledger.note_live(
            "home_follow_up",
            "Check greenhouse humidity readings",
            now,
            DEFAULT_LIVE_TTL_MS,
        );
        assert!(ledger.is_live_elsewhere(
            "check the greenhouse humidity readings",
            "pulse_ask_offer",
            now + 100
        ));
        assert!(!ledger.is_live_elsewhere(
            "check the greenhouse humidity readings",
            "home_follow_up",
            now + 100
        ));
        assert!(!ledger.is_live_elsewhere(
            "summarize open pull requests",
            "pulse_ask_offer",
            now + 100
        ));
        assert!(!ledger.is_live_elsewhere(
            "check the greenhouse humidity readings",
            "pulse_ask_offer",
            now + DEFAULT_LIVE_TTL_MS + 1
        ));
    }

    #[test]
    fn dismiss_clears_live_and_suppresses_until_ttl_expires() {
        let mut ledger = SurfaceDedupLedger::default();
        let now = 1_000_000u64;
        ledger.note_live(
            "pulse_ask_offer",
            "check patch notes",
            now,
            DEFAULT_LIVE_TTL_MS,
        );
        ledger.note_dismissed("check patch notes", now, DEFAULT_DISMISS_TTL_MS);
        assert!(!ledger.is_live_elsewhere("check patch notes", "other", now + 1));
        assert!(ledger.is_dismissed("check patch notes", now + 1));
        assert!(ledger.is_dismissed("check patch notes update", now + DEFAULT_DISMISS_TTL_MS - 1));
        assert!(!ledger.is_dismissed("check patch notes", now + DEFAULT_DISMISS_TTL_MS + 1));
    }

    #[test]
    fn surface_priority_blocks_lower_surfaces_and_dismiss_blocks_all() {
        let mut ledger = SurfaceDedupLedger::default();
        let now = 1_000_000u64;
        assert!(surface_rank(SURFACE_HOME) < surface_rank(SURFACE_CHIPS));
        assert!(surface_rank(SURFACE_CHIPS) < surface_rank(SURFACE_PROACTIVE));
        assert!(surface_rank(SURFACE_PROACTIVE) < surface_rank(SURFACE_PULSE_IDEA));
        assert!(surface_rank(SURFACE_PULSE_IDEA) < surface_rank(SURFACE_WORKBOARD_AUTO));

        ledger.note_live(
            SURFACE_CHIPS,
            "Review PR #3555 camera reconnect fixes",
            now,
            DEFAULT_LIVE_TTL_MS,
        );
        assert!(ledger.is_blocked_for(
            SURFACE_PROACTIVE,
            "review pr 3555 camera reconnect fixes",
            now + 10
        ));
        assert!(ledger.is_blocked_for(
            SURFACE_PULSE_IDEA,
            "review pr 3555 camera reconnect fixes",
            now + 10
        ));
        assert!(!ledger.is_blocked_for(
            SURFACE_HOME,
            "review pr 3555 camera reconnect fixes",
            now + 10
        ));
        assert!(!ledger.is_blocked_for(
            SURFACE_CHIPS,
            "review pr 3555 camera reconnect fixes",
            now + 10
        ));
        assert!(matches_text(
            "Review PR #3555 camera reconnect fixes",
            "review pr 3555 camera reconnect fixes"
        ));

        ledger.note_dismissed(
            "Review PR #3555 camera reconnect fixes",
            now + 20,
            DEFAULT_DISMISS_TTL_MS,
        );
        assert!(ledger.is_blocked_for(
            SURFACE_HOME,
            "review pr 3555 camera reconnect fixes",
            now + 30
        ));
        assert!(ledger.is_blocked_for(
            SURFACE_PROACTIVE,
            "review pr 3555 camera reconnect fixes",
            now + 30
        ));
    }

    #[test]
    fn load_and_save_round_trip() {
        let dir = std::env::temp_dir().join(format!("nyx-surface-dedup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);

        let mut ledger = SurfaceDedupLedger::default();
        let now = 5_000_000u64;
        ledger.note_live("home", "draft standup summary", now, DEFAULT_LIVE_TTL_MS);
        ledger.note_dismissed("check weather alerts", now, DEFAULT_DISMISS_TTL_MS);
        ledger.save(&path).unwrap();

        let loaded = SurfaceDedupLedger::load(&path);
        assert_eq!(loaded, ledger);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
