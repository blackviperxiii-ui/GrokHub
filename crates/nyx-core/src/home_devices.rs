//! Smart-home device registry types and the physical-access `exposes` table.
//!
//! Pure types only. Live Home Assistant or Matter control stays elsewhere.
//! `exposes(kind, action)` is the single source of truth for which pairs are
//! PhysicalAccess: unlocking a lock, opening a garage/gate/door/unknown cover,
//! and disarming an alarm. Locking, closing, and arming are free (secure the
//! home). Everything else is free.

use std::fmt;
use std::str::FromStr;

/// Backend that owns the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Backend {
    /// Home Assistant entity.
    Ha,
    /// Matter fabric endpoint.
    Matter,
}

impl Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Ha => "ha",
            Backend::Matter => "matter",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ha" => Some(Backend::Ha),
            "matter" => Some(Backend::Matter),
            _ => None,
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Stable device id: `<backend>:<id>` (id may contain further colons).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceId {
    pub backend: Backend,
    pub id: String,
}

impl DeviceId {
    pub fn new(backend: Backend, id: impl Into<String>) -> Self {
        Self {
            backend,
            id: id.into(),
        }
    }

    /// Parse `ha:light.kitchen` or `matter:<fabric>:<node>:1`.
    /// A bare id with no backend prefix is an error.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let Some((backend, id)) = raw.split_once(':') else {
            return Err(format!(
                "device id needs a backend prefix, like ha:light.kitchen (got {raw:?})"
            ));
        };
        if backend.is_empty() || id.is_empty() {
            return Err(format!(
                "device id needs a non-empty backend and id (got {raw:?})"
            ));
        }
        let backend = Backend::parse(backend)
            .ok_or_else(|| format!("unknown device backend {backend:?}; expected ha or matter"))?;
        Ok(Self {
            backend,
            id: id.to_string(),
        })
    }
}

impl FromStr for DeviceId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.backend.as_str(), self.id)
    }
}

/// Cover subtype. Unknown fails closed for open (PhysicalAccess).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoverKind {
    Garage,
    Gate,
    Door,
    Blind,
    Shade,
    Curtain,
    Awning,
    Shutter,
    Window,
    Damper,
    Unknown,
}

impl CoverKind {
    /// Opening this cover kind is PhysicalAccess.
    pub fn exposes_open(self) -> bool {
        matches!(
            self,
            CoverKind::Garage | CoverKind::Gate | CoverKind::Door | CoverKind::Unknown
        )
    }

    /// Map a Home Assistant `device_class` (or similar label) to a cover kind.
    pub fn from_device_class(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "garage" | "garage_door" => CoverKind::Garage,
            "gate" => CoverKind::Gate,
            "door" => CoverKind::Door,
            "blind" | "blinds" => CoverKind::Blind,
            "shade" | "shades" => CoverKind::Shade,
            "curtain" | "curtains" => CoverKind::Curtain,
            "awning" => CoverKind::Awning,
            "shutter" | "shutters" => CoverKind::Shutter,
            "window" => CoverKind::Window,
            "damper" => CoverKind::Damper,
            _ => CoverKind::Unknown,
        }
    }
}

/// Infer [`DeviceKind`] from an entity id domain and optional device_class.
pub fn kind_from_entity(entity_id: &str, device_class: Option<&str>) -> DeviceKind {
    let domain = entity_id.split_once('.').map(|(d, _)| d).unwrap_or("");
    let class = device_class.map(str::trim).filter(|s| !s.is_empty());
    if matches!(class, Some("outlet" | "plug")) {
        return DeviceKind::Plug;
    }
    match domain {
        "light" => DeviceKind::Light,
        "switch" | "input_boolean" => DeviceKind::Switch,
        "lock" => DeviceKind::Lock,
        "alarm_control_panel" => DeviceKind::Alarm,
        "cover" => DeviceKind::Cover(
            class
                .map(CoverKind::from_device_class)
                .unwrap_or(CoverKind::Unknown),
        ),
        "climate" => DeviceKind::Thermostat,
        "scene" => DeviceKind::Scene,
        "sensor" | "binary_sensor" => DeviceKind::Sensor,
        _ => DeviceKind::Other,
    }
}

/// Device kind used by the registry and by `exposes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    Light,
    Plug,
    Switch,
    Lock,
    Alarm,
    Cover(CoverKind),
    Thermostat,
    Scene,
    Sensor,
    Other,
}

/// Alarm arm mode (matches Home Assistant / tool args).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArmMode {
    Home,
    Away,
    Night,
    Vacation,
    CustomBypass,
}

/// Named home action. `exposes` keys off this, not raw HA service strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    SetPower { on: bool },
    SetLevel { level: u8 },
    SetColor,
    SetTemperature,
    Lock,
    Unlock,
    CloseCover,
    OpenCover { position: Option<u8> },
    Arm { mode: ArmMode },
    Disarm,
    RunScene,
}

/// One row in the device registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: DeviceId,
    pub kind: DeviceKind,
    pub name: String,
    pub room: Option<String>,
}

/// True when `kind` + `action` is PhysicalAccess: unlock, open a garage/gate/
/// door/unknown cover, or disarm. Lock, close, and arm are free. Everything
/// else is free.
pub fn exposes(kind: DeviceKind, action: Action) -> bool {
    match (kind, action) {
        (DeviceKind::Lock, Action::Unlock) => true,
        (DeviceKind::Alarm, Action::Disarm) => true,
        (DeviceKind::Cover(cover), Action::OpenCover { .. }) => cover.exposes_open(),
        _ => false,
    }
}

/// Parsed Matter endpoint from a device id's `id` part (`<fabric>:<node>:<endpoint>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MatterEndpoint {
    pub fabric_id: String,
    pub node_id: String,
    pub endpoint: u32,
}

impl MatterEndpoint {
    /// Parse `fab:node:1` (the id after the `matter:` backend prefix).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let mut parts: Vec<&str> = raw.split(':').collect();
        if parts.len() < 2 {
            return Err(format!(
                "matter device id needs fabric:node:endpoint (got {raw:?})"
            ));
        }
        let endpoint_raw = if parts.len() >= 3 {
            parts.pop().ok_or_else(|| {
                format!("matter device id needs fabric:node:endpoint (got {raw:?})")
            })?
        } else {
            "1"
        };
        let node_id = parts
            .pop()
            .ok_or_else(|| format!("matter device id needs fabric:node:endpoint (got {raw:?})"))?
            .to_string();
        let fabric_id = parts.join(":");
        if fabric_id.is_empty() || node_id.is_empty() {
            return Err(format!(
                "matter device id needs non-empty fabric and node (got {raw:?})"
            ));
        }
        let endpoint: u32 = endpoint_raw
            .parse()
            .map_err(|_| format!("matter endpoint must be a number (got {endpoint_raw:?})"))?;
        Ok(Self {
            fabric_id,
            node_id,
            endpoint,
        })
    }
}

/// Cluster + command for a Matter invoke (args filled by the caller when needed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatterInvoke {
    pub cluster: &'static str,
    pub command: &'static str,
}

/// Map a named home action to a Matter cluster command.
///
/// Door Lock: every command other than `LockDoor` is unlock-class at the tools
/// layer (PhysicalAccess). Unknown cover kinds stay hard via [`exposes`].
pub fn matter_invoke(action: Action) -> Result<MatterInvoke, String> {
    Ok(match action {
        Action::SetPower { on: true } => MatterInvoke {
            cluster: "OnOff",
            command: "On",
        },
        Action::SetPower { on: false } => MatterInvoke {
            cluster: "OnOff",
            command: "Off",
        },
        Action::SetLevel { .. } => MatterInvoke {
            cluster: "LevelControl",
            command: "MoveToLevel",
        },
        Action::SetColor => MatterInvoke {
            cluster: "ColorControl",
            command: "MoveToHueAndSaturation",
        },
        Action::SetTemperature => MatterInvoke {
            cluster: "Thermostat",
            command: "SetpointRaiseLower",
        },
        Action::Lock => MatterInvoke {
            cluster: "DoorLock",
            command: "LockDoor",
        },
        Action::Unlock => MatterInvoke {
            cluster: "DoorLock",
            command: "UnlockDoor",
        },
        Action::OpenCover { .. } => MatterInvoke {
            cluster: "WindowCovering",
            command: "UpOrOpen",
        },
        Action::CloseCover => MatterInvoke {
            cluster: "WindowCovering",
            command: "DownOrClose",
        },
        Action::Arm { .. } => MatterInvoke {
            cluster: "ArmDisarm",
            command: "Arm",
        },
        Action::Disarm => MatterInvoke {
            cluster: "ArmDisarm",
            command: "Disarm",
        },
        Action::RunScene => {
            return Err("Matter scenes are not wired yet".into());
        }
    })
}

/// Message key when AddNOC fails because the device has no free fabric slot.
pub const FABRIC_SLOTS_FULL: &str = "fabric_slots_full";

/// Plain text for [`FABRIC_SLOTS_FULL`].
pub const FABRIC_SLOTS_FULL_MESSAGE: &str =
    "This device's fabric table is full, so Nyx Agent cannot join. Remove an unused Matter fabric on the device (Apple Home, Google Home, or another app), then try again.";

/// Map a commission / AddNOC failure to a stable message key, if known.
pub fn commission_error_key(code: &str, message: &str) -> Option<&'static str> {
    let code = code.trim();
    let message_l = message.to_ascii_lowercase();
    if code == FABRIC_SLOTS_FULL
        || message_l.contains("fabric_slots_full")
        || message_l.contains("table full")
        || message_l.contains("no space for fabric")
        || message_l.contains("fabric table")
        || message_l.contains("max fabrics")
        || (message_l.contains("addnoc") && message_l.contains("full"))
    {
        Some(FABRIC_SLOTS_FULL)
    } else {
        None
    }
}

/// Normalize an 11-digit Matter manual pairing code. Strips spaces and dashes.
/// Returns the digit string, or an error when the length is not 11.
pub fn normalize_pairing_code(raw: &str) -> Result<String, String> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 11 {
        Ok(digits)
    } else {
        Err(format!(
            "pairing code must be 11 digits (got {} digit{})",
            digits.len(),
            if digits.len() == 1 { "" } else { "s" }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Literal `== true` / `== false` match Order 0.14 acceptance; clippy
    // would rewrite them away.
    #[test]
    #[allow(clippy::bool_assert_comparison)]
    fn acceptance_exposes_cover_garage_open() {
        assert_eq!(
            exposes(
                DeviceKind::Cover(CoverKind::Garage),
                Action::OpenCover { position: None }
            ),
            true
        );
    }

    #[test]
    #[allow(clippy::bool_assert_comparison)]
    fn acceptance_exposes_cover_blind_open_position() {
        assert_eq!(
            exposes(
                DeviceKind::Cover(CoverKind::Blind),
                Action::OpenCover { position: Some(50) }
            ),
            false
        );
    }

    #[test]
    #[allow(clippy::bool_assert_comparison)]
    fn acceptance_exposes_cover_unknown_open() {
        assert_eq!(
            exposes(
                DeviceKind::Cover(CoverKind::Unknown),
                Action::OpenCover { position: None }
            ),
            true
        );
    }

    #[test]
    #[allow(clippy::bool_assert_comparison)]
    fn acceptance_exposes_lock_lock_and_unlock() {
        assert_eq!(exposes(DeviceKind::Lock, Action::Lock), false);
        assert_eq!(exposes(DeviceKind::Lock, Action::Unlock), true);
    }

    #[test]
    #[allow(clippy::bool_assert_comparison)]
    fn acceptance_exposes_alarm_arm_and_disarm() {
        assert_eq!(
            exposes(
                DeviceKind::Alarm,
                Action::Arm {
                    mode: ArmMode::Away
                }
            ),
            false
        );
        assert_eq!(exposes(DeviceKind::Alarm, Action::Disarm), true);
    }

    #[test]
    fn acceptance_device_id_parse() {
        let id = DeviceId::parse("ha:light.kitchen").unwrap();
        assert_eq!(id.backend.as_str(), "ha");
        assert_eq!(id.id, "light.kitchen");
        assert!(DeviceId::parse("light.kitchen").is_err());
    }

    #[test]
    fn device_id_matter_keeps_colons_in_id() {
        let id = DeviceId::parse("matter:fab:node:1").unwrap();
        assert_eq!(id.backend, Backend::Matter);
        assert_eq!(id.id, "fab:node:1");
        assert_eq!(id.to_string(), "matter:fab:node:1");
    }

    #[test]
    fn acceptance_pairing_code_normalize_and_refuse() {
        assert_eq!(
            normalize_pairing_code("3497-011-2332").unwrap(),
            "34970112332"
        );
        assert!(normalize_pairing_code("1234").is_err());
    }

    #[test]
    fn acceptance_addnoc_table_full_maps_to_fabric_slots_full() {
        assert_eq!(
            commission_error_key("fabric_slots_full", "anything"),
            Some(FABRIC_SLOTS_FULL)
        );
        assert_eq!(
            commission_error_key("error", "AddNOC failed: table full"),
            Some(FABRIC_SLOTS_FULL)
        );
        assert_eq!(commission_error_key("pase_failed", "bad code"), None);
    }

    #[test]
    fn matter_endpoint_and_unlock_invoke() {
        let ep = MatterEndpoint::parse("fab:1:1").unwrap();
        assert_eq!(ep.fabric_id, "fab");
        assert_eq!(ep.node_id, "1");
        assert_eq!(ep.endpoint, 1);
        let inv = matter_invoke(Action::Unlock).unwrap();
        assert_eq!(inv.cluster, "DoorLock");
        assert_eq!(inv.command, "UnlockDoor");
    }

    #[test]
    fn exposes_table_pins_every_pair() {
        // PhysicalAccess (true).
        let hard = [
            (DeviceKind::Lock, Action::Unlock),
            (
                DeviceKind::Cover(CoverKind::Garage),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Garage),
                Action::OpenCover {
                    position: Some(100),
                },
            ),
            (
                DeviceKind::Cover(CoverKind::Gate),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Door),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Unknown),
                Action::OpenCover { position: None },
            ),
            (DeviceKind::Alarm, Action::Disarm),
        ];
        for (kind, action) in hard {
            assert!(
                exposes(kind, action),
                "expected exposes({kind:?}, {action:?}) == true"
            );
        }

        // Free: locking, closing, arming, soft covers, other kinds.
        let free = [
            (DeviceKind::Lock, Action::Lock),
            (
                DeviceKind::Alarm,
                Action::Arm {
                    mode: ArmMode::Home,
                },
            ),
            (
                DeviceKind::Alarm,
                Action::Arm {
                    mode: ArmMode::Away,
                },
            ),
            (
                DeviceKind::Alarm,
                Action::Arm {
                    mode: ArmMode::Night,
                },
            ),
            (
                DeviceKind::Alarm,
                Action::Arm {
                    mode: ArmMode::Vacation,
                },
            ),
            (
                DeviceKind::Alarm,
                Action::Arm {
                    mode: ArmMode::CustomBypass,
                },
            ),
            (DeviceKind::Cover(CoverKind::Garage), Action::CloseCover),
            (DeviceKind::Cover(CoverKind::Gate), Action::CloseCover),
            (DeviceKind::Cover(CoverKind::Door), Action::CloseCover),
            (DeviceKind::Cover(CoverKind::Unknown), Action::CloseCover),
            (
                DeviceKind::Cover(CoverKind::Blind),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Blind),
                Action::OpenCover { position: Some(50) },
            ),
            (DeviceKind::Cover(CoverKind::Blind), Action::CloseCover),
            (
                DeviceKind::Cover(CoverKind::Shade),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Curtain),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Awning),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Shutter),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Window),
                Action::OpenCover { position: None },
            ),
            (
                DeviceKind::Cover(CoverKind::Damper),
                Action::OpenCover { position: None },
            ),
            (DeviceKind::Light, Action::SetPower { on: true }),
            (DeviceKind::Light, Action::SetLevel { level: 40 }),
            (DeviceKind::Light, Action::SetColor),
            (DeviceKind::Plug, Action::SetPower { on: false }),
            (DeviceKind::Switch, Action::SetPower { on: true }),
            (DeviceKind::Thermostat, Action::SetTemperature),
            (DeviceKind::Scene, Action::RunScene),
            (DeviceKind::Sensor, Action::SetPower { on: true }),
            (DeviceKind::Other, Action::Unlock),
            (DeviceKind::Light, Action::Unlock),
            (DeviceKind::Light, Action::Disarm),
            (DeviceKind::Lock, Action::Disarm),
            (DeviceKind::Alarm, Action::Unlock),
        ];
        for (kind, action) in free {
            assert!(
                !exposes(kind, action),
                "expected exposes({kind:?}, {action:?}) == false"
            );
        }
    }
}
