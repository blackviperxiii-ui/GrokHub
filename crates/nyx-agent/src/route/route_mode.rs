//! Auto-Route 4 dial over Auto-Route 3's stages.
//!
//! `app.json` `routeMode` is `auto` (default), `always_local`, or `prefer_cloud`.
//! Prefer Cloud writes Auto-Route 3's `route_prefs.json` pin. Retry on Frontier
//! calls `escalate::retry_on_frontier` for the next turn. A one-turn override
//! is also written as a `user_override` line for Auto-Route 6. Always Local,
//! Offline only, and Private never send a turn to a cloud API, including Retry
//! on Frontier. The live path still runs `route/stages.rs`; two local failures
//! hand off through `run/strikes.rs`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use serde::Serialize;
use serde_json::{json, Value};

/// The `app.json` key.
pub const KEY: &str = "routeMode";

/// Where Auto-Route 6 reads one-click overrides.
pub const OVERRIDE_FILE: &str = "local/user_override.jsonl";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteMode {
    Auto,
    AlwaysLocal,
    PreferCloud,
}

impl RouteMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::AlwaysLocal => "always_local",
            Self::PreferCloud => "prefer_cloud",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "always_local" | "always-local" | "alwaysLocal" => Self::AlwaysLocal,
            "prefer_cloud" | "prefer-cloud" | "preferCloud" => Self::PreferCloud,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOverride {
    RetryFrontier,
    KeepLocal,
}

impl TurnOverride {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RetryFrontier => "retry_frontier",
            Self::KeepLocal => "keep_local",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "retry_frontier" | "retryFrontier" => Some(Self::RetryFrontier),
            "keep_local" | "keepLocal" => Some(Self::KeepLocal),
            _ => None,
        }
    }
}

/// What this turn should do to the live gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Steer {
    pub force_local: bool,
    pub prefer_cloud: bool,
    /// One-turn Retry on Frontier or Keep Local, when that is what steered.
    pub override_kind: Option<TurnOverride>,
}

/// Settings and composer view of the dial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteModeView {
    pub mode: RouteMode,
    pub effective: RouteMode,
    pub forced: bool,
    pub forced_why: Option<String>,
    pub cloud_ready: bool,
    /// A paid model can take a retry: more than free cloud models is set up.
    pub frontier_ready: bool,
    pub offline: bool,
    pub resources_free: bool,
}

static PENDING: Mutex<BTreeMap<String, TurnOverride>> = Mutex::new(BTreeMap::new());
static LAST_STEER: Mutex<BTreeMap<String, Steer>> = Mutex::new(BTreeMap::new());
/// Steer held for the rest of this turn so later steps don't drop the override.
static OPEN_TURN: Mutex<BTreeMap<String, Steer>> = Mutex::new(BTreeMap::new());

fn app_json(dir: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(dir.join("app.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Saved mode. Missing or unknown is Auto.
pub fn load(dir: &Path) -> RouteMode {
    app_json(dir)
        .and_then(|v| v.get(KEY).and_then(Value::as_str).map(RouteMode::parse))
        .unwrap_or(RouteMode::Auto)
}

/// Persist the dial. Other `app.json` keys stay. Prefer Cloud also sets
/// Auto-Route 3's pin; Auto and Always Local clear it.
pub fn save(dir: &Path, mode: RouteMode) -> Result<RouteMode, String> {
    nyx_core::app_json::patch(dir, &[(KEY, json!(mode.as_str()))])?;
    super::prefs::set_prefer_cloud(dir, mode == RouteMode::PreferCloud)?;
    Ok(mode)
}

pub fn view(
    dir: &Path,
    cloud_ready: bool,
    frontier_ready: bool,
    offline: bool,
    resources_free: bool,
) -> RouteModeView {
    let mode = load(dir);
    let private = nyx_core::offline::enabled();
    let forced = offline || private;
    let effective = if forced { RouteMode::AlwaysLocal } else { mode };
    let forced_why = if private {
        Some("Private is on, so replies stay on this computer.".into())
    } else if offline {
        Some("You're offline, so replies stay on this computer.".into())
    } else {
        None
    };
    RouteModeView {
        mode,
        effective,
        forced,
        forced_why,
        cloud_ready: cloud_ready && !forced,
        frontier_ready: frontier_ready && !forced,
        offline,
        resources_free: resources_free && !offline,
    }
}

/// Always Local, Private, and offline never send a turn to a cloud API.
pub fn cloud_retry_blocked(dir: &Path) -> bool {
    load(dir) == RouteMode::AlwaysLocal
        || nyx_core::offline::enabled()
        || super::connectivity::state().prefer_local()
}

/// Hold a one-turn override for `conversation_id` and log it for Auto-Route 6.
pub fn note_override(dir: &Path, conversation_id: &str, kind: TurnOverride) -> Result<(), String> {
    if conversation_id.trim().is_empty() {
        return Err("missing conversation".into());
    }
    if kind == TurnOverride::RetryFrontier && cloud_retry_blocked(dir) {
        return Err("Always Local keeps this chat on this computer.".into());
    }
    if let Ok(mut pending) = PENDING.lock() {
        pending.insert(conversation_id.to_string(), kind);
    }
    match kind {
        TurnOverride::RetryFrontier => super::escalate::retry_on_frontier(conversation_id),
        TurnOverride::KeepLocal => {
            // The chat stays local-first after this turn too: nothing its
            // cloud turns left behind pulls the next one back.
            super::escalate::forget(conversation_id);
            super::live::clear_cloud_affinity(conversation_id);
            super::local::note_local_verify_failed(false);
        }
    }
    write_override(dir, conversation_id, kind)?;
    let _ = super::telemetry::record_user_override(dir, conversation_id, kind, nyx_core::now_ms());
    Ok(())
}

fn write_override(dir: &Path, conversation_id: &str, kind: TurnOverride) -> Result<(), String> {
    let path = dir.join(OVERRIDE_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // Auto-Route 6 (#3520) stores `user_override` as `retry_frontier` or
    // `keep_local`. `action` stays for the same values so older readers still work.
    let line = json!({
        "kind": "user_override",
        "user_override": kind.as_str(),
        "action": kind.as_str(),
        "conversation": conversation_id,
        "task_class": "general",
        "prompt_tokens": 0,
        "was_warm": false,
    });
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

fn take_override(conversation_id: &str) -> Option<TurnOverride> {
    PENDING.lock().ok()?.remove(conversation_id)
}

/// The steer [`steer`] last computed for this conversation.
pub fn last_steer(conversation_id: &str) -> Steer {
    LAST_STEER
        .lock()
        .ok()
        .and_then(|map| map.get(conversation_id).copied())
        .unwrap_or_default()
}

fn remember_steer(conversation_id: &str, steer: Steer) {
    if let Ok(mut map) = LAST_STEER.lock() {
        map.insert(conversation_id.to_string(), steer);
    }
}

/// Drop the held steer when the turn's pill is taken.
pub fn end_turn(conversation_id: &str) {
    if let Ok(mut map) = OPEN_TURN.lock() {
        map.remove(conversation_id);
    }
}

/// Apply the saved mode and any one-turn override for this conversation.
pub fn steer(dir: &Path, conversation_id: &str) -> Steer {
    if let Ok(map) = OPEN_TURN.lock() {
        if let Some(held) = map.get(conversation_id).copied() {
            return held;
        }
    }
    let pending = PENDING
        .lock()
        .ok()
        .is_some_and(|map| map.contains_key(conversation_id));
    let steer = steer_now(dir, conversation_id);
    remember_steer(conversation_id, steer);
    if pending {
        if let Ok(mut map) = OPEN_TURN.lock() {
            map.insert(conversation_id.to_string(), steer);
        }
    }
    steer
}

fn steer_now(dir: &Path, conversation_id: &str) -> Steer {
    let offline = nyx_core::offline::enabled() || super::connectivity::state().prefer_local();
    if offline {
        let _ = take_override(conversation_id);
        return Steer {
            force_local: true,
            prefer_cloud: false,
            override_kind: None,
        };
    }
    match take_override(conversation_id) {
        Some(TurnOverride::KeepLocal) => Steer {
            force_local: true,
            prefer_cloud: false,
            override_kind: Some(TurnOverride::KeepLocal),
        },
        Some(TurnOverride::RetryFrontier) if cloud_retry_blocked(dir) => Steer {
            force_local: true,
            prefer_cloud: false,
            override_kind: None,
        },
        Some(TurnOverride::RetryFrontier) => Steer {
            force_local: false,
            prefer_cloud: true,
            override_kind: Some(TurnOverride::RetryFrontier),
        },
        None => match load(dir) {
            RouteMode::AlwaysLocal => Steer {
                force_local: true,
                prefer_cloud: false,
                override_kind: None,
            },
            RouteMode::PreferCloud => Steer {
                force_local: false,
                prefer_cloud: true,
                override_kind: None,
            },
            RouteMode::Auto => Steer::default(),
        },
    }
}

/// Rule ids that explain a reply from this computer, the most telling first.
const LOCAL: &[&str] = &[
    "cost:escalate_free_rate_limit",
    "cost:escalate_free_weak",
    "cost:escalate_free_error",
    "mode:keep_local",
    "cost:privacy_local",
    "mode:always_local",
    "stage0:local_only",
    "privacy:local_only",
    "adult:local_only",
    "adult:voice_local",
    "offline:local",
    "voice:local_only",
    "code:local_only",
    "local:cloud_wanted_unsigned",
    "local:no_keys",
    "cost:strongest_local",
    "cost:local_warm",
    "stage3:cold_load",
    "stage3:fits",
    "stage3:loop_lock",
    "local:fleet_gpu",
    "local:reuse_loaded",
    "size:warm_local",
    "route:light_chat_local",
    "local:coding_first",
    "local:cloud_benched",
    "local:cloud_down",
    "handoff:limit",
    "handoff:credit",
    "handoff:auth",
    "handoff:free_cap",
    "handoff:refused",
    "handoff:stall",
    "handoff:dropped",
    "handoff:outage",
    "handoff:offline",
    "handoff:error",
];

/// Rule ids that explain a reply from the cloud, the most telling first. The
/// last three only say that it went there.
const CLOUD: &[&str] = &[
    "cost:escalate_free_rate_limit",
    "cost:escalate_free_weak",
    "cost:escalate_free_error",
    "mode:retry_frontier",
    "mode:prefer_cloud",
    "stage0:retry_frontier",
    "stage0:prefer_cloud",
    "stage4:repeat_loop",
    "stage4:tool_errors",
    "stage4:edit_misses",
    "stage4:check_failures",
    "stage4:contended",
    "stage4:no_capable_local",
    "stage4:two_strikes",
    "local:escalate_verify",
    "handoff:limit",
    "handoff:credit",
    "handoff:auth",
    "handoff:free_cap",
    "handoff:refused",
    "handoff:stall",
    "handoff:dropped",
    "handoff:outage",
    "handoff:offline",
    "handoff:error",
    "cost:escalate_local_to_free",
    "words:model",
    "openrouter:pick",
    "agent:tier",
    "auto:gaming_online",
    "local:none_installed",
    "local:start_failed",
    "local:busy_code",
    "local:too_big",
    "local:resting",
    "local:step_up",
    "code:connector_online",
    "local:loaded_mismatch_online",
    "stage1:contended",
    "stage2:context",
    "stage2:prefill",
    "stage2:images",
    "local:no_vision",
    "route:research_online",
    "cost:strongest_free",
    "cost:free_local_busy",
    "cost:free_local_limit",
    "cost:free_local_cold",
    "cost:frontier_hard",
    "cost:frontier_free_quota",
    "cost:free_disabled",
    "local:turned_off",
    "stage2:online_kind",
    "stage2:difficulty",
    "stage3:loop_lock",
    "stage3:cold",
    "auto:contended_online",
    "local:escalate_hard",
    "route:code_online",
    "openrouter:free_chain",
    "route:light_chat_online",
    "chat:online_first",
];

/// First matching local or cloud rule id, for the pill tooltip.
pub fn reason_code(rules: &[String], local: bool) -> String {
    let order = if local { LOCAL } else { CLOUD };
    for id in order {
        if rules.iter().any(|r| r == id) {
            return (*id).to_string();
        }
    }
    if local {
        "local:default".into()
    } else {
        "cloud:default".into()
    }
}

/// Extra rule ids the adapter itself adds so the pill can say why.
pub fn mode_rules(steer: Steer) -> Vec<String> {
    let mut rules = Vec::new();
    match steer.override_kind {
        Some(TurnOverride::KeepLocal) => rules.push("mode:keep_local".into()),
        Some(TurnOverride::RetryFrontier) => rules.push("mode:retry_frontier".into()),
        None => {
            if steer.force_local {
                rules.push("mode:always_local".into());
            }
            if steer.prefer_cloud {
                rules.push("mode:prefer_cloud".into());
            }
        }
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "nyx-route-mode-{tag}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("temp dir");
        d
    }

    /// A code with no line of its own would read as a bare "ran on a cloud
    /// model" and hide why.
    #[test]
    fn every_reason_the_router_ranks_has_a_line_in_the_footer() {
        let ui = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../ui/src/features/route-mode/reasons.ts"),
        )
        .expect("reasons.ts");
        for code in LOCAL.iter().chain(CLOUD) {
            assert!(ui.contains(&format!("\"{code}\": \"")), "{code}");
        }
    }

    #[test]
    fn the_cause_outranks_the_line_that_only_names_the_cloud() {
        for cause in [
            "local:loaded_mismatch_online",
            "local:busy_code",
            "local:none_installed",
            "stage2:context",
            "stage3:cold",
        ] {
            let rules = [
                "chat:online_first".to_string(),
                "route:light_chat_online".into(),
                cause.into(),
            ];
            assert_eq!(reason_code(&rules, false), cause);
        }
    }

    #[test]
    fn missing_route_mode_is_auto() {
        let d = dir("missing");
        assert_eq!(load(&d), RouteMode::Auto);
        std::fs::write(d.join("app.json"), r#"{"localModel":true}"#).unwrap();
        assert_eq!(load(&d), RouteMode::Auto);
    }

    #[test]
    fn save_round_trips_and_keeps_other_keys() {
        let d = dir("save");
        std::fs::write(d.join("app.json"), r#"{"localModel":true,"theme":"dark"}"#).unwrap();
        assert_eq!(
            save(&d, RouteMode::AlwaysLocal).unwrap(),
            RouteMode::AlwaysLocal
        );
        assert_eq!(load(&d), RouteMode::AlwaysLocal);
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("app.json")).unwrap()).unwrap();
        assert_eq!(saved["routeMode"], "always_local");
        assert_eq!(saved["localModel"], true);
        assert_eq!(saved["theme"], "dark");
        save(&d, RouteMode::PreferCloud).unwrap();
        assert_eq!(load(&d), RouteMode::PreferCloud);
        assert!(crate::route::prefs::read(&d).prefer_cloud);
        save(&d, RouteMode::Auto).unwrap();
        assert_eq!(load(&d), RouteMode::Auto);
        assert!(!crate::route::prefs::read(&d).prefer_cloud);
    }

    #[test]
    fn always_local_forces_the_device() {
        let d = dir("always");
        save(&d, RouteMode::AlwaysLocal).unwrap();
        let s = steer(&d, "chat-always");
        assert!(s.force_local);
        assert!(!s.prefer_cloud);
    }

    #[test]
    fn prefer_cloud_skips_local_first() {
        let d = dir("cloud");
        save(&d, RouteMode::PreferCloud).unwrap();
        let s = steer(&d, "chat-cloud");
        assert!(!s.force_local);
        assert!(s.prefer_cloud);
    }

    #[test]
    fn retry_frontier_is_refused_while_always_local() {
        let d = dir("retry-blocked");
        save(&d, RouteMode::AlwaysLocal).unwrap();
        let err = note_override(&d, "chat-retry", TurnOverride::RetryFrontier).unwrap_err();
        assert_eq!(err, "Always Local keeps this chat on this computer.");
        let _turn = crate::route::escalate::TurnScope::begin("chat-retry");
        assert_eq!(crate::route::escalate::frontier_turn("chat-retry"), None);
        let first = steer(&d, "chat-retry");
        assert!(first.force_local);
        assert!(!first.prefer_cloud);
        assert!(!d.join(OVERRIDE_FILE).exists());
    }

    #[test]
    fn retry_frontier_is_refused_while_private() {
        let d = dir("retry-private");
        save(&d, RouteMode::Auto).unwrap();
        let _private = nyx_core::offline::force_for_thread(true);
        let err = note_override(&d, "chat-private", TurnOverride::RetryFrontier).unwrap_err();
        assert_eq!(err, "Always Local keeps this chat on this computer.");
        let first = steer(&d, "chat-private");
        assert!(first.force_local);
        assert!(!first.prefer_cloud);
        assert!(!d.join(OVERRIDE_FILE).exists());
    }

    #[test]
    fn retry_frontier_overrides_auto_for_one_turn() {
        let d = dir("retry");
        save(&d, RouteMode::Auto).unwrap();
        note_override(&d, "chat-retry", TurnOverride::RetryFrontier).unwrap();
        let _turn = crate::route::escalate::TurnScope::begin("chat-retry");
        assert_eq!(
            crate::route::escalate::frontier_turn("chat-retry"),
            Some(crate::route::escalate::Frontier::Retry)
        );
        let first = steer(&d, "chat-retry");
        assert!(first.prefer_cloud);
        assert!(!first.force_local);
        let held = steer(&d, "chat-retry");
        assert!(held.prefer_cloud);
        end_turn("chat-retry");
        let second = steer(&d, "chat-retry");
        assert!(!second.prefer_cloud);
        let log = std::fs::read_to_string(d.join(OVERRIDE_FILE)).unwrap();
        assert!(log.contains("\"kind\":\"user_override\""));
        assert!(log.contains("\"user_override\":\"retry_frontier\""));
        assert!(log.contains("\"action\":\"retry_frontier\""));
        assert!(log.contains("\"conversation\":\"chat-retry\""));
        assert!(log.contains("\"task_class\":\"general\""));
    }

    #[test]
    fn keep_local_overrides_prefer_cloud_for_one_turn() {
        let d = dir("keep");
        save(&d, RouteMode::PreferCloud).unwrap();
        note_override(&d, "chat-keep", TurnOverride::KeepLocal).unwrap();
        let first = steer(&d, "chat-keep");
        assert!(first.force_local);
        end_turn("chat-keep");
        let second = steer(&d, "chat-keep");
        assert!(second.prefer_cloud);
        let log = std::fs::read_to_string(d.join(OVERRIDE_FILE)).unwrap();
        assert!(log.contains("\"user_override\":\"keep_local\""));
        assert!(log.contains("\"action\":\"keep_local\""));
    }

    #[test]
    fn reason_code_picks_the_known_rule_and_falls_back() {
        assert_eq!(
            reason_code(&["offline:local".into(), "chat:online_first".into()], true),
            "offline:local"
        );
        assert_eq!(
            reason_code(&["stage3:fits".into(), "size:warm_local".into()], true),
            "stage3:fits"
        );
        assert_eq!(
            reason_code(&["stage0:retry_frontier".into()], false),
            "stage0:retry_frontier"
        );
        assert_eq!(
            reason_code(&["stage4:two_strikes".into()], false),
            "stage4:two_strikes"
        );
        assert_eq!(
            reason_code(&["auto:contended_online".into()], false),
            "auto:contended_online"
        );
        assert_eq!(reason_code(&["unknown:rule".into()], true), "local:default");
        assert_eq!(reason_code(&[], false), "cloud:default");
    }

    #[test]
    fn view_forces_always_local_when_offline() {
        let d = dir("view");
        save(&d, RouteMode::PreferCloud).unwrap();
        let v = view(&d, true, true, true, true);
        assert!(!v.frontier_ready);
        assert_eq!(v.mode, RouteMode::PreferCloud);
        assert_eq!(v.effective, RouteMode::AlwaysLocal);
        assert!(v.forced);
        assert_eq!(
            v.forced_why.as_deref(),
            Some("You're offline, so replies stay on this computer.")
        );
        assert!(!v.cloud_ready);
    }
}
