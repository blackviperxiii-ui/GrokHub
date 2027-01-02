//! `ChangeKind::Device` target: local state mirrors and undo that refuses
//! replaying unlock / open garage-gate-door / disarm.

use std::fs;
use std::path::{Path, PathBuf};

use nyx_core::home_devices::{exposes, Action, CoverKind, DeviceKind};
use serde_json::{json, Map, Value};

use super::home_assistant::{self, kind_of_public};
use crate::harness::{entry_id, private_write, ChangeKind, ChangeTarget};

/// Folder under the cabin config for one mirror JSON per entity.
pub const HOME_DEVICES_DIR: &str = "home-devices";

/// Nested scene restores allowed under one undo. Deeper member trees refuse.
pub(crate) const SCENE_UNDO_DEPTH_CAP: usize = 8;

/// One Home Assistant entity's last-known state, kept for undo.
pub struct DeviceTarget<'a> {
    pub config_dir: &'a Path,
    pub entity_id: &'a str,
}

impl DeviceTarget<'_> {
    /// Ledger / mirror file stem. Colons (Matter ids) become underscores.
    /// Ids the ledger can't hold (over 64 characters, for one) keep a readable
    /// prefix and end in a hash. The result maps to itself, because undo
    /// rebuilds the target from the ledger id.
    pub fn safe_id(entity_id: &str) -> Result<String, String> {
        let id = entity_id.trim().replace(':', "_");
        let refused = match entry_id(&id) {
            Ok(id) => return Ok(id),
            Err(e) => e,
        };
        if id.is_empty() {
            return Err(refused);
        }
        let hash = nyx_core::skill::sha256_hex_bytes(id.as_bytes());
        let prefix: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .skip_while(|c| *c == '.')
            .take(47)
            .collect();
        entry_id(&format!("{prefix}-{}", &hash[..16]))
            .or_else(|_| entry_id(&format!("device-{}", &hash[..16])))
    }

    pub fn mirror_path(config_dir: &Path, entity_id: &str) -> Result<PathBuf, String> {
        let id = Self::safe_id(entity_id)?;
        Ok(config_dir.join(HOME_DEVICES_DIR).join(format!("{id}.json")))
    }
}

impl ChangeTarget for DeviceTarget<'_> {
    fn kind(&self) -> ChangeKind {
        ChangeKind::Device
    }

    fn id(&self) -> Result<String, String> {
        Self::safe_id(self.entity_id)
    }

    fn file(&self) -> Result<PathBuf, String> {
        Self::mirror_path(self.config_dir, self.entity_id)
    }

    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        let path = self.file()?;
        match fs::read(&path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn put(&self, bytes: Option<&[u8]>) -> Result<(), String> {
        let path = self.file()?;
        match bytes {
            None => {
                if path.exists() {
                    fs::remove_file(&path).map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            Some(b) => {
                if snapshot_exposes(b) {
                    return Err(
                        "Won't undo that: replaying it would unlock, open a garage or gate, or disarm."
                            .into(),
                    );
                }
                restore_snapshot(b)?;
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                }
                private_write(&path, b)
            }
        }
    }

    fn label_of(&self, bytes: &[u8]) -> String {
        serde_json::from_slice::<Value>(bytes)
            .ok()
            .and_then(|v| {
                v.get("entity_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default()
    }
}

/// True when putting these bytes back would unlock, open a garage/gate/door,
/// or disarm.
pub fn snapshot_exposes(bytes: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let entity_id = v
        .get("entity_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let state = v
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if entity_id.is_empty() || state.is_empty() {
        return false;
    }
    let kind = if entity_id.starts_with("matter:") {
        super::home_matter::kind_of_public(entity_id).unwrap_or(DeviceKind::Other)
    } else {
        kind_of_public(entity_id)
            .unwrap_or_else(|| nyx_core::home_devices::kind_from_entity(entity_id, None))
    };
    match kind {
        DeviceKind::Lock => state == "unlocked" && exposes(kind, Action::Unlock),
        DeviceKind::Alarm => state == "disarmed" && exposes(kind, Action::Disarm),
        DeviceKind::Cover(cover) => {
            (state == "open" || state == "opening")
                && exposes(
                    DeviceKind::Cover(cover),
                    Action::OpenCover { position: None },
                )
        }
        _ => false,
    }
}

/// Build a snapshot JSON from a formatted `get_state` body or raw HA JSON.
pub fn snapshot_from_state_text(entity_id: &str, text: &str) -> Result<Vec<u8>, String> {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        if v.get("entity_id").is_some() {
            return serde_json::to_vec_pretty(&v).map_err(|e| e.to_string());
        }
    }
    // Formatted: "entity_id: …\nstate: …\nattributes:\n{…}"
    let mut state = String::new();
    let mut attrs = json!({});
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("state: ") {
            state = rest.trim().to_string();
        }
    }
    if let Some(idx) = text.find("attributes:\n") {
        let raw = text[idx + "attributes:\n".len()..].trim();
        if let Ok(v) = serde_json::from_str::<Value>(raw) {
            attrs = v;
        }
    }
    let snap = json!({
        "entity_id": entity_id,
        "state": state,
        "attributes": attrs,
    });
    serde_json::to_vec_pretty(&snap).map_err(|e| e.to_string())
}

/// Write the host's current state into the mirror file (creates parents).
pub fn sync_mirror(config_dir: &Path, entity_id: &str) -> Result<(), String> {
    let text = if entity_id.starts_with("matter:") {
        sync_matter_state_text(entity_id)?
    } else {
        let host = home_assistant::host_arc().ok_or_else(|| home_assistant::OFF_MSG.to_string())?;
        host.get_state(entity_id)?
    };
    let bytes = snapshot_from_state_text(entity_id, &text)?;
    let path = DeviceTarget::mirror_path(config_dir, entity_id)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    private_write(&path, &bytes)
}

fn sync_matter_state_text(device_id: &str) -> Result<String, String> {
    let host =
        super::home_matter::host_arc().ok_or_else(|| super::home_matter::OFF_MSG.to_string())?;
    let id = device_id.strip_prefix("matter:").unwrap_or(device_id);
    let ep = nyx_core::home_devices::MatterEndpoint::parse(id)?;
    let on = host
        .read(&ep.node_id, ep.endpoint, "OnOff", "onOff")?
        .as_bool()
        .unwrap_or(false);
    Ok(format!(
        "entity_id: {device_id}\nstate: {}\nattributes:\n{{}}",
        if on { "on" } else { "off" }
    ))
}

fn scene_member_bytes(members: &[Value]) -> Result<Vec<Vec<u8>>, String> {
    members
        .iter()
        .map(|m| serde_json::to_vec(m).map_err(|e| e.to_string()))
        .collect()
}

/// Walk every scene member (and nested scenes) before any restore call.
fn refuse_if_scene_members_blocked(members: &[Vec<u8>], depth: usize) -> Result<(), String> {
    if depth >= SCENE_UNDO_DEPTH_CAP {
        return Err("Won't undo that: scene undo is nested too deep.".into());
    }
    for mb in members {
        if snapshot_exposes(mb) {
            return Err(
                "Won't undo that: replaying it would unlock, open a garage or gate, or disarm."
                    .into(),
            );
        }
        let Ok(v) = serde_json::from_slice::<Value>(mb) else {
            continue;
        };
        let entity_id = v.get("entity_id").and_then(Value::as_str).unwrap_or("");
        let domain = entity_id.split_once('.').map(|(d, _)| d).unwrap_or("");
        if domain != "scene" {
            continue;
        }
        if let Some(nested) = v
            .get("attributes")
            .and_then(|a| a.get("members"))
            .and_then(Value::as_array)
        {
            let nested_bytes = scene_member_bytes(nested)?;
            refuse_if_scene_members_blocked(&nested_bytes, depth + 1)?;
        }
    }
    Ok(())
}

const HVAC_MODES: [&str; 7] = [
    "off",
    "heat",
    "cool",
    "heat_cool",
    "auto",
    "dry",
    "fan_only",
];

/// An attribute that is present and not null.
fn attr<'a>(attrs: &'a Value, key: &str) -> Option<&'a Value> {
    attrs.get(key).filter(|v| !v.is_null())
}

/// The one color setting a light was using. Home Assistant fills in
/// `rgb_color` in every mode and refuses more than one color key.
fn restore_color(attrs: &Value) -> Option<(&'static str, &Value)> {
    let key = match attr(attrs, "color_mode").and_then(Value::as_str) {
        Some("color_temp") => "color_temp_kelvin",
        Some("onoff" | "brightness" | "white" | "unknown") => return None,
        Some(_) => "rgb_color",
        None if attr(attrs, "color_temp_kelvin").is_some() => "color_temp_kelvin",
        None => "rgb_color",
    };
    attr(attrs, key).map(|v| (key, v))
}

fn restore_snapshot(bytes: &[u8]) -> Result<(), String> {
    restore_snapshot_at(bytes, 0)
}

fn restore_snapshot_at(bytes: &[u8], depth: usize) -> Result<(), String> {
    if depth > SCENE_UNDO_DEPTH_CAP {
        return Err("Won't undo that: scene undo is nested too deep.".into());
    }
    let v: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let entity_id = v
        .get("entity_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "snapshot missing entity_id".to_string())?;
    let state = v.get("state").and_then(Value::as_str).unwrap_or("").trim();
    let attrs = v.get("attributes").cloned().unwrap_or(json!({}));
    if entity_id.starts_with("matter:") {
        return restore_matter(entity_id, state);
    }
    let host = home_assistant::host_arc().ok_or_else(|| home_assistant::OFF_MSG.to_string())?;
    let domain = entity_id.split_once('.').map(|(d, _)| d).unwrap_or("");
    match domain {
        "light" | "switch" | "input_boolean" | "fan" => {
            if state.eq_ignore_ascii_case("off") {
                host.call_service(domain, "turn_off", Some(entity_id), None)?;
            } else {
                let mut data = Map::new();
                if let Some(pct) = attrs.get("brightness_pct") {
                    data.insert("brightness_pct".into(), pct.clone());
                } else if let Some(b) = attrs.get("brightness").and_then(Value::as_u64) {
                    let pct = ((b as f64) * 100.0 / 255.0).round() as u64;
                    data.insert("brightness_pct".into(), json!(pct.min(100)));
                }
                if let Some((key, value)) = restore_color(&attrs) {
                    data.insert(key.into(), value.clone());
                }
                let data_ref = if data.is_empty() { None } else { Some(&data) };
                host.call_service(domain, "turn_on", Some(entity_id), data_ref)?;
            }
        }
        "cover" => {
            let kind = kind_of_public(entity_id).unwrap_or(DeviceKind::Cover(CoverKind::Unknown));
            if state.eq_ignore_ascii_case("closed") || state.eq_ignore_ascii_case("closing") {
                host.call_service("cover", "close_cover", Some(entity_id), None)?;
            } else if !exposes(kind, Action::OpenCover { position: None }) {
                // Blind/shade open is free to restore.
                if let Some(pos) = attrs.get("current_position") {
                    let mut data = Map::new();
                    data.insert("position".into(), pos.clone());
                    host.call_service("cover", "set_cover_position", Some(entity_id), Some(&data))?;
                } else {
                    host.call_service("cover", "open_cover", Some(entity_id), None)?;
                }
            } else {
                return Err(
                    "Won't undo that: replaying it would unlock, open a garage or gate, or disarm."
                        .into(),
                );
            }
        }
        "climate" => {
            let mut data = Map::new();
            if let Some(t) = attr(&attrs, "temperature") {
                data.insert("temperature".into(), t.clone());
            } else if let (Some(low), Some(high)) = (
                attr(&attrs, "target_temp_low"),
                attr(&attrs, "target_temp_high"),
            ) {
                data.insert("target_temp_low".into(), low.clone());
                data.insert("target_temp_high".into(), high.clone());
            }
            // `set_temperature` refuses a call without a target.
            let service = if data.is_empty() {
                "set_hvac_mode"
            } else {
                "set_temperature"
            };
            // Home Assistant keeps the HVAC mode in `state`.
            let mode = attr(&attrs, "hvac_mode")
                .and_then(Value::as_str)
                .unwrap_or(state);
            if HVAC_MODES.contains(&mode) {
                data.insert("hvac_mode".into(), json!(mode));
            }
            if data.is_empty() {
                return Err(format!(
                    "Don't know how to restore {entity_id} to state {state:?}."
                ));
            }
            host.call_service("climate", service, Some(entity_id), Some(&data))?;
        }
        "scene" => {
            // Scene undo is a snapshot of members; restore each member.
            if let Some(members) = attrs.get("members").and_then(Value::as_array) {
                let member_bytes = scene_member_bytes(members)?;
                refuse_if_scene_members_blocked(&member_bytes, depth)?;
                for mb in &member_bytes {
                    restore_snapshot_at(mb, depth + 1)?;
                }
            }
        }
        _ => {
            return Err(format!(
                "Don't know how to restore {entity_id} to state {state:?}."
            ));
        }
    }
    Ok(())
}

fn restore_matter(device_id: &str, state: &str) -> Result<(), String> {
    let host =
        super::home_matter::host_arc().ok_or_else(|| super::home_matter::OFF_MSG.to_string())?;
    let id = device_id.strip_prefix("matter:").unwrap_or(device_id);
    let ep = nyx_core::home_devices::MatterEndpoint::parse(id)?;
    let on = !state.eq_ignore_ascii_case("off");
    let command = if on { "On" } else { "Off" };
    host.invoke(&ep.node_id, ep.endpoint, "OnOff", command, &json!({}))?;
    Ok(())
}

/// Record a free device change: sync mirror, apply, sync again. No ledger
/// line when the snapshot bytes did not change.
pub fn record_free(
    entity_id: &str,
    reason: &str,
    apply: impl FnOnce() -> Result<String, String>,
) -> Result<(String, bool), String> {
    let config = crate::perm::config_dir();
    sync_mirror(&config, entity_id)?;
    let target = DeviceTarget {
        config_dir: &config,
        entity_id,
    };
    let mut text = String::new();
    let change = crate::harness::record_change(
        &config,
        &target,
        crate::harness::Origin::SelfManage,
        reason,
        || {
            text = apply()?;
            sync_mirror(&config, entity_id)?;
            Ok(())
        },
    )?;
    Ok((text, change.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::home_assistant::{HomeAssistantOps, TestHost};
    use nyx_core::home_devices::{CoverKind, DeviceKind};
    use std::sync::{Arc, Mutex};

    type RecordedCall = (String, Option<Map<String, Value>>);

    struct RecHost {
        calls: Mutex<Vec<RecordedCall>>,
    }

    impl RecHost {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
            })
        }

        fn take(&self) -> Vec<RecordedCall> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl HomeAssistantOps for RecHost {
        fn list_entities(
            &self,
            _domain: Option<&str>,
            _area: Option<&str>,
        ) -> Result<String, String> {
            Ok(String::new())
        }
        fn get_state(&self, entity_id: &str) -> Result<String, String> {
            Ok(format!(
                "entity_id: {entity_id}\nstate: off\nattributes:\n{{}}"
            ))
        }
        fn list_services(&self, _domain: Option<&str>) -> Result<String, String> {
            Ok(String::new())
        }
        fn call_service(
            &self,
            domain: &str,
            service: &str,
            entity_id: Option<&str>,
            data: Option<&Map<String, Value>>,
        ) -> Result<String, String> {
            self.calls.lock().unwrap().push((
                format!("{domain}.{service}:{}", entity_id.unwrap_or("")),
                data.cloned(),
            ));
            Ok("ok".into())
        }
    }

    fn scratch(label: &str) -> (PathBuf, crate::perm::ConfigGuard) {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let guard = crate::perm::ConfigGuard::set(&dir);
        (dir, guard)
    }

    fn put_snap(dir: &Path, entity_id: &str, snap: &Value) -> Result<(), String> {
        let bytes = serde_json::to_vec(snap).unwrap();
        DeviceTarget {
            config_dir: dir,
            entity_id,
        }
        .put(Some(&bytes))
    }

    #[test]
    fn restore_cover_with_current_position_uses_set_cover_position() {
        let (dir, _cfg) = scratch("restore-cover-pos");
        let host = RecHost::new();
        let _g = TestHost::set(host.clone());
        home_assistant::set_kind("cover.blind", DeviceKind::Cover(CoverKind::Blind));

        put_snap(
            &dir,
            "cover.blind",
            &json!({
                "entity_id": "cover.blind",
                "state": "open",
                "attributes": { "current_position": 40 }
            }),
        )
        .unwrap();

        let calls = host.take();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].0, "cover.set_cover_position:cover.blind");
        assert_eq!(
            calls[0]
                .1
                .as_ref()
                .and_then(|d| d.get("position"))
                .and_then(Value::as_u64),
            Some(40)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_cover_without_position_uses_open_cover_with_no_data() {
        let (dir, _cfg) = scratch("restore-cover-none");
        let host = RecHost::new();
        let _g = TestHost::set(host.clone());
        home_assistant::set_kind("cover.blind", DeviceKind::Cover(CoverKind::Blind));

        put_snap(
            &dir,
            "cover.blind",
            &json!({
                "entity_id": "cover.blind",
                "state": "open",
                "attributes": {}
            }),
        )
        .unwrap();

        let calls = host.take();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].0, "cover.open_cover:cover.blind");
        assert!(calls[0].1.is_none(), "{calls:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    fn nested_scenes(depth: usize) -> Value {
        let mut snap = json!({
            "entity_id": "light.leaf",
            "state": "on",
            "attributes": {}
        });
        for i in 0..depth {
            snap = json!({
                "entity_id": format!("scene.n{i}"),
                "state": "scening",
                "attributes": { "members": [snap] }
            });
        }
        snap
    }

    #[test]
    fn scene_undo_rejects_when_nested_past_depth_cap() {
        let (dir, _cfg) = scratch("scene-depth");
        let host = RecHost::new();
        let _g = TestHost::set(host.clone());

        let snap = nested_scenes(SCENE_UNDO_DEPTH_CAP + 1);
        let err = put_snap(&dir, snap["entity_id"].as_str().unwrap(), &snap).unwrap_err();
        assert!(err.contains("too deep"), "{err}");
        assert!(host.take().is_empty(), "{:?}", host.take());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scene_undo_within_depth_cap_restores_the_leaf() {
        let (dir, _cfg) = scratch("scene-depth-ok");
        let host = RecHost::new();
        let _g = TestHost::set(host.clone());

        let snap = nested_scenes(1);
        put_snap(&dir, snap["entity_id"].as_str().unwrap(), &snap).unwrap();
        let calls = host.take();
        assert_eq!(
            calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
            vec!["light.turn_on:light.leaf"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scene_undo_refuses_before_any_member_when_a_later_member_exposes() {
        let (dir, _cfg) = scratch("scene-all-or-nothing");
        let host = RecHost::new();
        let _g = TestHost::set(host.clone());
        home_assistant::set_kind("lock.front", DeviceKind::Lock);

        let snap = json!({
            "entity_id": "scene.movie",
            "state": "scening",
            "attributes": {
                "members": [
                    {
                        "entity_id": "light.kitchen",
                        "state": "on",
                        "attributes": { "brightness_pct": 80 }
                    },
                    {
                        "entity_id": "lock.front",
                        "state": "unlocked",
                        "attributes": {}
                    }
                ]
            }
        });
        let err = put_snap(&dir, "scene.movie", &snap).unwrap_err();
        assert!(err.contains("Won't undo"), "{err}");
        assert!(
            host.take().is_empty(),
            "no member should restore before the refuse, got {:?}",
            host.take()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scene_undo_restores_free_members() {
        let (dir, _cfg) = scratch("scene-free");
        let host = RecHost::new();
        let _g = TestHost::set(host.clone());

        let snap = json!({
            "entity_id": "scene.evening",
            "state": "scening",
            "attributes": {
                "members": [
                    {
                        "entity_id": "light.kitchen",
                        "state": "on",
                        "attributes": { "brightness_pct": 20 }
                    },
                    {
                        "entity_id": "switch.lamp",
                        "state": "off",
                        "attributes": {}
                    }
                ]
            }
        });
        put_snap(&dir, "scene.evening", &snap).unwrap();
        let ids: Vec<String> = host.take().into_iter().map(|c| c.0).collect();
        assert_eq!(
            ids,
            vec![
                "light.turn_on:light.kitchen".to_string(),
                "switch.turn_off:switch.lamp".to_string()
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
