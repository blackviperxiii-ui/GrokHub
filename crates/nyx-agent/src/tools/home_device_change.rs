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

/// One Home Assistant entity's last-known state, kept for undo.
pub struct DeviceTarget<'a> {
    pub config_dir: &'a Path,
    pub entity_id: &'a str,
}

impl DeviceTarget<'_> {
    /// Ledger / mirror file stem. Colons (Matter ids) become underscores.
    pub fn safe_id(entity_id: &str) -> Result<String, String> {
        entry_id(&entity_id.replace(':', "_"))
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
        kind_of_public(entity_id).unwrap_or_else(|| {
            nyx_core::home_devices::kind_from_entity(entity_id, None)
        })
    };
    match kind {
        DeviceKind::Lock => state == "unlocked" && exposes(kind, Action::Unlock),
        DeviceKind::Alarm => {
            state == "disarmed" && exposes(kind, Action::Disarm)
        }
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
        let host =
            home_assistant::host_arc().ok_or_else(|| home_assistant::OFF_MSG.to_string())?;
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
    let host = super::home_matter::host_arc()
        .ok_or_else(|| super::home_matter::OFF_MSG.to_string())?;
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

fn restore_snapshot(bytes: &[u8]) -> Result<(), String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let entity_id = v
        .get("entity_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "snapshot missing entity_id".to_string())?;
    let state = v
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let attrs = v.get("attributes").cloned().unwrap_or(json!({}));
    if entity_id.starts_with("matter:") {
        return restore_matter(entity_id, state);
    }
    let host = home_assistant::host_arc().ok_or_else(|| home_assistant::OFF_MSG.to_string())?;
    let domain = entity_id
        .split_once('.')
        .map(|(d, _)| d)
        .unwrap_or("");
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
                if let Some(rgb) = attrs.get("rgb_color") {
                    data.insert("rgb_color".into(), rgb.clone());
                }
                if let Some(k) = attrs.get("color_temp_kelvin") {
                    data.insert("color_temp_kelvin".into(), k.clone());
                }
                let data_ref = if data.is_empty() { None } else { Some(&data) };
                host.call_service(domain, "turn_on", Some(entity_id), data_ref)?;
            }
        }
        "cover" => {
            let kind = kind_of_public(entity_id)
                .unwrap_or(DeviceKind::Cover(CoverKind::Unknown));
            if state.eq_ignore_ascii_case("closed") || state.eq_ignore_ascii_case("closing") {
                host.call_service("cover", "close_cover", Some(entity_id), None)?;
            } else if !exposes(kind, Action::OpenCover { position: None }) {
                // Blind/shade open is free to restore.
                let mut data = Map::new();
                if let Some(pos) = attrs.get("current_position") {
                    data.insert("position".into(), pos.clone());
                }
                let data_ref = if data.is_empty() { None } else { Some(&data) };
                host.call_service("cover", "open_cover", Some(entity_id), data_ref)?;
            } else {
                return Err(
                    "Won't undo that: replaying it would unlock, open a garage or gate, or disarm."
                        .into(),
                );
            }
        }
        "climate" => {
            let mut data = Map::new();
            if let Some(t) = attrs.get("temperature") {
                data.insert("temperature".into(), t.clone());
            }
            if let Some(m) = attrs.get("hvac_mode") {
                data.insert("hvac_mode".into(), m.clone());
            }
            let data_ref = if data.is_empty() { None } else { Some(&data) };
            host.call_service("climate", "set_temperature", Some(entity_id), data_ref)?;
        }
        "scene" => {
            // Scene undo is a snapshot of members; restore each member.
            if let Some(members) = attrs.get("members").and_then(Value::as_array) {
                for m in members {
                    let mb = serde_json::to_vec(m).map_err(|e| e.to_string())?;
                    if snapshot_exposes(&mb) {
                        return Err(
                            "Won't undo that: replaying it would unlock, open a garage or gate, or disarm."
                                .into(),
                        );
                    }
                    restore_snapshot(&mb)?;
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
    let host = super::home_matter::host_arc()
        .ok_or_else(|| super::home_matter::OFF_MSG.to_string())?;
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
