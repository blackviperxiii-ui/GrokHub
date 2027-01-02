//! Hub mode: auto-detect join vs primary, PC-on notice, settings shape.
//!
//! Pure helpers for the Settings hub-mode panel and its literal acceptance
//! tests. Live mDNS browse and the login-service install live in the shell.

use serde::{Deserialize, Serialize};

use crate::home_lan::LanScan;

/// `app.json` key for the nested hub-mode settings object.
pub const SETTINGS_KEY: &str = "hubMode";

/// Exact notice shown when hub mode turns on, and kept in Settings.
pub const HUB_NOTICE: &str = "Hub mode needs this PC on. If the PC sleeps, shuts down or you sign out, your home automations stop, and other apps lose the Matter bridge and the Thread border router that this PC runs. Apple Home, Google Home and Home Assistant keep working on their own.";

/// The same notice while no Matter controller can run, so there is no
/// Matter bridge to lose.
pub const HUB_NOTICE_NO_MATTER: &str = "Hub mode needs this PC on. If the PC sleeps, shuts down or you sign out, your home automations stop, and so does any Thread border router that this PC runs. Apple Home, Google Home and Home Assistant keep working on their own.";

/// Default offer when one or more `_matter._tcp` fabrics were found.
pub const OFFER_JOIN: &str = "join";
/// Default offer when no fabric was found.
pub const OFFER_PRIMARY: &str = "primary";

/// Settings → Your PC → PC helpers → Hub mode. Off by default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubModeSettings {
    /// Explicit user choice to run as the home hub (primary or multi-admin).
    #[serde(default)]
    pub enabled: bool,
}

impl HubModeSettings {
    pub fn is_default(&self) -> bool {
        !self.enabled
    }
}

/// `"join"` when the scan saw at least one `_matter._tcp` fabric, else `"primary"`.
pub fn default_offer(scan: &LanScan) -> &'static str {
    if scan.matter_nodes.is_empty() {
        OFFER_PRIMARY
    } else {
        OFFER_JOIN
    }
}

/// Distinct compressed fabric ids from a scan, sorted.
pub fn fabric_ids(scan: &LanScan) -> Vec<String> {
    let mut fabrics: Vec<String> = scan
        .matter_nodes
        .iter()
        .map(|n| n.fabric_id.clone())
        .collect();
    fabrics.sort();
    fabrics.dedup();
    fabrics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home_lan::{CommissionableDevice, MatterNode};

    #[test]
    fn notice_string_matches_section_7_word_for_word() {
        assert_eq!(
            HUB_NOTICE,
            "Hub mode needs this PC on. If the PC sleeps, shuts down or you sign out, your home automations stop, and other apps lose the Matter bridge and the Thread border router that this PC runs. Apple Home, Google Home and Home Assistant keep working on their own."
        );
    }

    #[test]
    fn fabric_found_defaults_to_join_else_primary() {
        let empty = LanScan::default();
        assert_eq!(default_offer(&empty), "primary");

        let with_fabric = LanScan {
            matter_nodes: vec![MatterNode {
                fabric_id: "AABB".into(),
                node_id: 1,
            }],
            commissionable: vec![CommissionableDevice {
                instance: "x".into(),
                host: "h".into(),
                fullname: "f".into(),
                commissioning_mode: None,
                device_name: None,
            }],
            thread_networks: Vec::new(),
        };
        assert_eq!(default_offer(&with_fabric), "join");
        assert_eq!(fabric_ids(&with_fabric), vec!["AABB".to_string()]);
    }

    #[test]
    fn hub_mode_is_off_by_default() {
        assert!(!HubModeSettings::default().enabled);
        assert!(HubModeSettings::default().is_default());
    }
}
