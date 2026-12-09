//! Optional Matter bridge configuration, default exposure filter, and QR rendering.
//!
//! Off by default. Locks, garage/gate/door/unknown covers, and alarms are not
//! offered by default. Commands arriving through the bridge from Apple Home or
//! Google Home represent the user acting in another app and bypass the agent
//! physical-security gate.

use serde::{Deserialize, Serialize};

use crate::home_devices::{Device, DeviceKind};
use crate::msg_channels::qr_svg;

/// `app.json` key for the Matter bridge settings object.
pub const SETTINGS_KEY: &str = "matterBridge";

/// Plain certification status shown on the bridge panel and in the PR body.
pub const BRIDGE_CERTIFICATION_STATUS: &str = "Uncertified: Nyx Agent's Matter bridge runs on matter.js without CSA product certification. Apple Home or Google Home may show an uncertified-accessory warning or refuse to add it.";

/// Settings → Your PC → PC helpers → Matter bridge. Off by default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterBridgeSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub exposed_ids: Vec<String>,
}

impl MatterBridgeSettings {
    pub fn is_default(&self) -> bool {
        !self.enabled && self.exposed_ids.is_empty()
    }
}

/// True when `kind` is offered by default for Matter bridging.
///
/// Locks, garage/gate/door/unknown covers, and alarms are NOT offered by
/// default so Nyx Agent does not silently bridge physical-access devices across
/// ecosystems.
pub fn offered_by_default(kind: DeviceKind) -> bool {
    match kind {
        DeviceKind::Light
        | DeviceKind::Plug
        | DeviceKind::Switch
        | DeviceKind::Thermostat
        | DeviceKind::Sensor => true,
        DeviceKind::Cover(c) => !c.exposes_open(),
        DeviceKind::Lock | DeviceKind::Alarm | DeviceKind::Scene | DeviceKind::Other => false,
    }
}

/// Filter `kinds` to the subset offered by default.
pub fn default_exposed_kinds(kinds: &[DeviceKind]) -> Vec<DeviceKind> {
    kinds
        .iter()
        .copied()
        .filter(|&k| offered_by_default(k))
        .collect()
}

/// Default device ids offered for bridging from a device list.
pub fn default_exposed_device_ids(devices: &[Device]) -> Vec<String> {
    devices
        .iter()
        .filter(|d| offered_by_default(d.kind))
        .map(|d| d.id.to_string())
        .collect()
}

/// Render a Matter QR payload (`MT:...`) as a dark-on-white SVG.
pub fn bridge_qr_svg(qr_payload: &str) -> Result<String, String> {
    let trimmed = qr_payload.trim();
    if trimmed.is_empty() {
        return Err("Bridge QR pairing payload is empty.".into());
    }
    qr_svg(trimmed, 220)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home_devices::CoverKind;

    #[test]
    fn acceptance_default_exposed_set_excludes_lock_garage_alarm() {
        let kinds = [
            DeviceKind::Light,
            DeviceKind::Lock,
            DeviceKind::Cover(CoverKind::Garage),
            DeviceKind::Cover(CoverKind::Blind),
            DeviceKind::Alarm,
        ];
        assert_eq!(
            default_exposed_kinds(&kinds),
            vec![DeviceKind::Light, DeviceKind::Cover(CoverKind::Blind)]
        );
        assert!(!offered_by_default(DeviceKind::Cover(CoverKind::Gate)));
        assert!(!offered_by_default(DeviceKind::Cover(CoverKind::Door)));
        assert!(!offered_by_default(DeviceKind::Cover(CoverKind::Unknown)));
    }

    #[test]
    fn bridge_is_off_by_default() {
        let s = MatterBridgeSettings::default();
        assert!(!s.enabled);
        assert!(s.is_default());
    }

    #[test]
    fn qr_svg_renders_matter_payload() {
        let svg = bridge_qr_svg("MT:Y.K90-Q000KA0648G00").unwrap();
        assert!(svg.contains("<svg"));
    }
}
