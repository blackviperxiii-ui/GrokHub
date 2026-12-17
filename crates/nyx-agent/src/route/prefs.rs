//! Learned online/offline preference for long reasoning turns.
//!
//! Saved in `{config}/route_prefs.json` as `reasoningWhere` (`online` /
//! `offline`) plus `savedAt` (unix ms). A one-shot override per conversation
//! covers "this turn only" answers from the confirm card. Local only, Dynamic
//! OFF and a manual preferred model win over the preference.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

const FILE: &str = "route_prefs.json";

/// Where long reasoning should run when the person has a saved choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningWhere {
    Online,
    Offline,
}

impl ReasoningWhere {
    pub fn as_str(self) -> &'static str {
        match self {
            ReasoningWhere::Online => "online",
            ReasoningWhere::Offline => "offline",
        }
    }

    pub fn rule_id(self) -> &'static str {
        match self {
            ReasoningWhere::Online => "route:pref_online",
            ReasoningWhere::Offline => "route:pref_offline",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "online" => Some(ReasoningWhere::Online),
            "offline" => Some(ReasoningWhere::Offline),
            _ => None,
        }
    }
}

/// Persisted route preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RoutePrefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_where: Option<ReasoningWhere>,
    /// Unix ms when `reasoning_where` was saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<u64>,
}

/// One-run answer from the confirm card (this turn only, or until saved).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningWhereOverride {
    OnlineOnce,
    OfflineOnce,
}

impl ReasoningWhereOverride {
    pub fn where_(self) -> ReasoningWhere {
        match self {
            ReasoningWhereOverride::OnlineOnce => ReasoningWhere::Online,
            ReasoningWhereOverride::OfflineOnce => ReasoningWhere::Offline,
        }
    }
}

static LOCK: Mutex<()> = Mutex::new(());
static OVERRIDES: OnceLock<Mutex<HashMap<String, ReasoningWhereOverride>>> = OnceLock::new();

fn overrides() -> &'static Mutex<HashMap<String, ReasoningWhereOverride>> {
    OVERRIDES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn override_key(conversation_id: &str) -> String {
    conversation_id
        .trim()
        .split('/')
        .next()
        .unwrap_or("")
        .to_string()
}

pub fn set_override(conversation_id: &str, ov: ReasoningWhereOverride) {
    let key = override_key(conversation_id);
    if !key.is_empty() {
        overrides()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, ov);
    }
}

pub fn peek_override(conversation_id: &str) -> Option<ReasoningWhereOverride> {
    let key = override_key(conversation_id);
    overrides()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied()
}

pub fn take_override(conversation_id: &str) -> Option<ReasoningWhereOverride> {
    let key = override_key(conversation_id);
    overrides()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key)
}

fn load(dir: &Path) -> Result<RoutePrefs, String> {
    match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| format!("Couldn't read {FILE}, so it was left as it is: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RoutePrefs::default()),
        Err(e) => Err(format!("Couldn't read {FILE}: {e}")),
    }
}

/// The saved prefs, or empty when the file can't be read.
pub fn read(dir: &Path) -> RoutePrefs {
    load(dir).unwrap_or_default()
}

/// The saved online/offline choice, when present.
pub fn reasoning_where(dir: &Path) -> Option<ReasoningWhere> {
    read(dir).reasoning_where
}

/// Save the online/offline choice with the current time.
pub fn set_reasoning_where(
    dir: &Path,
    where_: ReasoningWhere,
    now_ms: u64,
) -> Result<RoutePrefs, String> {
    let _held = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut prefs = load(dir)?;
    prefs.reasoning_where = Some(where_);
    prefs.saved_at = Some(now_ms);
    write(dir, &prefs)?;
    Ok(prefs)
}

/// Clear the saved online/offline choice.
pub fn clear_reasoning_where(dir: &Path) -> Result<RoutePrefs, String> {
    let _held = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut prefs = load(dir)?;
    prefs.reasoning_where = None;
    prefs.saved_at = None;
    if prefs == RoutePrefs::default() {
        let path = dir.join(FILE);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Couldn't clear {FILE}: {e}")),
        }
        return Ok(RoutePrefs::default());
    }
    write(dir, &prefs)?;
    Ok(prefs)
}

fn write(dir: &Path, prefs: &RoutePrefs) -> Result<(), String> {
    let body = serde_json::to_vec_pretty(prefs).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't save: {e}"))?;
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, body).map_err(|e| format!("Couldn't save: {e}"))?;
    std::fs::rename(&tmp, dir.join(FILE)).map_err(|e| format!("Couldn't save: {e}"))?;
    Ok(())
}

/// Settings' three-way selector, using the same preference store as Chat.
pub fn set_reasoning_where_choice(
    dir: &Path,
    choice: &str,
    now_ms: u64,
) -> Result<RoutePrefs, String> {
    if choice == "ask_once" {
        clear_reasoning_where(dir)
    } else {
        let where_ = ReasoningWhere::parse(choice).ok_or("Choose Ask once, Online or Offline.")?;
        set_reasoning_where(dir, where_, now_ms)
    }
}

/// Local only, Dynamic OFF, or a manual preferred model: preference stays quiet.
/// Keep the UI's explanation and the router's suppression test identical.
pub fn preference_suppressed_reason(config_dir: &Path) -> Option<&'static str> {
    if crate::code_panel::app_wide_local_only(config_dir) {
        Some("Local only is on.")
    } else if !super::local_task::dynamic(config_dir) {
        Some("Dynamic is off.")
    } else if super::local_sidecar::preferred_set(config_dir) {
        Some("A preferred model is selected.")
    } else {
        None
    }
}

pub fn preference_suppressed(config_dir: &Path) -> bool {
    preference_suppressed_reason(config_dir).is_some()
}

/// Effective choice for this turn: one-shot override, else saved, else none.
/// Suppressed when Local only / Dynamic OFF / preferred model wins.
pub fn effective(
    config_dir: &Path,
    conversation_id: &str,
    code_local_only: bool,
) -> Option<ReasoningWhere> {
    if code_local_only || preference_suppressed(config_dir) {
        return None;
    }
    peek_override(conversation_id)
        .map(ReasoningWhereOverride::where_)
        .or_else(|| reasoning_where(config_dir))
}

/// Plan / Design / Math / Debug at high effort or above.
pub fn is_long_reasoning(ask: &super::ask::AskRead) -> bool {
    matches!(
        ask.kind,
        super::ask::AskKind::Plan
            | super::ask::AskKind::Design
            | super::ask::AskKind::Math
            | super::ask::AskKind::Debug
    ) && ask.effort >= super::ask::HIGH
}

/// Preflight payload when both sides are usable and nothing is saved yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReasoningWherePreflight {
    pub prompt: String,
}

/// Show the confirm card when a long reasoning turn has both options and no
/// saved choice (and no override already set for this conversation).
pub fn reasoning_where_preflight(
    config_dir: &Path,
    conversation_id: &str,
    text: &str,
    local_usable: bool,
    online_usable: bool,
    code_local_only: bool,
) -> Option<ReasoningWherePreflight> {
    if text.trim().is_empty() {
        return None;
    }
    if code_local_only || preference_suppressed(config_dir) {
        return None;
    }
    if !local_usable || !online_usable {
        return None;
    }
    if reasoning_where(config_dir).is_some() {
        return None;
    }
    if peek_override(conversation_id).is_some() {
        return None;
    }
    let ask = super::ask::read(text, &super::ask::AskContext::default());
    if !is_long_reasoning(&ask) {
        return None;
    }
    Some(ReasoningWherePreflight {
        prompt: text.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::ask::{AskContext, AskKind};

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-route-prefs-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn store_round_trips_and_clear_removes_file() {
        let dir = scratch("roundtrip");
        assert_eq!(reasoning_where(&dir), None);
        let saved = set_reasoning_where(&dir, ReasoningWhere::Online, 1_700_000_000_000).unwrap();
        assert_eq!(saved.reasoning_where, Some(ReasoningWhere::Online));
        assert_eq!(saved.saved_at, Some(1_700_000_000_000));
        assert_eq!(reasoning_where(&dir), Some(ReasoningWhere::Online));
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["reasoningWhere"], "online");
        assert_eq!(v["savedAt"], 1_700_000_000_000u64);
        clear_reasoning_where(&dir).unwrap();
        assert_eq!(reasoning_where(&dir), None);
        assert!(!dir.join(FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_file_is_not_overwritten_on_set() {
        let dir = scratch("broken");
        std::fs::write(dir.join(FILE), "{not json").unwrap();
        assert_eq!(reasoning_where(&dir), None);
        assert!(set_reasoning_where(&dir, ReasoningWhere::Offline, 1)
            .is_err_and(|e| e.starts_with("Couldn't read route_prefs.json")));
        assert_eq!(
            std::fs::read_to_string(dir.join(FILE)).unwrap(),
            "{not json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn override_is_per_conversation_and_take_clears() {
        let chat = "shell-pref-1";
        assert_eq!(peek_override(chat), None);
        set_override(chat, ReasoningWhereOverride::OfflineOnce);
        assert_eq!(
            peek_override(chat),
            Some(ReasoningWhereOverride::OfflineOnce)
        );
        assert_eq!(
            peek_override(&format!("{chat}/helper")),
            Some(ReasoningWhereOverride::OfflineOnce)
        );
        assert_eq!(
            take_override(chat),
            Some(ReasoningWhereOverride::OfflineOnce)
        );
        assert_eq!(peek_override(chat), None);
    }

    #[test]
    fn long_reasoning_kinds_at_high_effort() {
        let hard = crate::route::ask::read(
            "Debug a deadlock: two async tasks lock a Mutex in src/a.rs and src/b.rs in opposite order under load. It's subtle and only in production. Make sure the fix is lock-free and handles edge cases, then add tests.",
            &AskContext::default(),
        );
        assert_eq!(hard.kind, AskKind::Debug);
        assert!(is_long_reasoning(&hard));
        let easy = crate::route::ask::read("hi there", &AskContext::default());
        assert!(!is_long_reasoning(&easy));
        let proof = crate::route::ask::read(
            "Prove that the square root of 2 is irrational.",
            &AskContext::default(),
        );
        assert_eq!(proof.kind, AskKind::Math);
        assert!(is_long_reasoning(&proof));
    }

    #[test]
    fn preflight_needs_both_sides_and_no_saved_choice() {
        let dir = scratch("preflight");
        let prompt = "Prove that the square root of 2 is irrational.";
        assert!(reasoning_where_preflight(&dir, "c1", prompt, true, true, false).is_some());
        assert!(reasoning_where_preflight(&dir, "c1", prompt, false, true, false).is_none());
        assert!(reasoning_where_preflight(&dir, "c1", prompt, true, false, false).is_none());
        assert!(reasoning_where_preflight(&dir, "c1", prompt, true, true, true).is_none());
        set_reasoning_where(&dir, ReasoningWhere::Offline, 9).unwrap();
        assert!(reasoning_where_preflight(&dir, "c1", prompt, true, true, false).is_none());
        clear_reasoning_where(&dir).unwrap();
        set_override("c1", ReasoningWhereOverride::OnlineOnce);
        assert!(reasoning_where_preflight(&dir, "c1", prompt, true, true, false).is_none());
        let _ = take_override("c1");
        assert!(reasoning_where_preflight(&dir, "c1", "hi", true, true, false).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_prefers_override_then_saved_unless_suppressed() {
        let dir = scratch("effective");
        assert_eq!(effective(&dir, "chat-a", false), None);
        set_reasoning_where(&dir, ReasoningWhere::Online, 3).unwrap();
        assert_eq!(
            effective(&dir, "chat-a", false),
            Some(ReasoningWhere::Online)
        );
        set_override("chat-a", ReasoningWhereOverride::OfflineOnce);
        assert_eq!(
            effective(&dir, "chat-a", false),
            Some(ReasoningWhere::Offline)
        );
        assert_eq!(effective(&dir, "chat-a", true), None);
        let _ = take_override("chat-a");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
