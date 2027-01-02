//! Hub mode settings, detect view, and login-service offer.
//!
//! Off by default. Turning it on surfaces the PC-on notice and offers the
//! existing `--automations` login service. Detect defaults to join vs primary
//! from a read-only LAN browse. USB RCP listing is empty until the OTBR card.

use std::path::Path;

#[cfg(not(test))]
use nyx_core::home_lan;
use nyx_core::home_lan::LanScan;
use nyx_core::hub_mode::{self, HubModeSettings, HUB_NOTICE};
use serde::Serialize;

#[cfg(desktop)]
use crate::headless_service;
use crate::home_assistant;
use crate::home_matter;

/// What Settings → PC helpers → Hub mode shows.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HubModeView {
    pub enabled: bool,
    /// False when no Matter controller can run, so no device can be added.
    pub matter_available: bool,
    /// Exact PC-on notice (always present so Settings can keep it).
    pub notice: String,
    /// `"join"` or `"primary"` from the last detect.
    pub default_offer: String,
    pub fabrics: Vec<String>,
    pub commissionable: usize,
    pub border_routers: Vec<String>,
    /// True when a Home Assistant host is saved and enabled.
    pub home_assistant: bool,
    /// USB Thread RCP product strings (empty until OTBR detection lands).
    pub rcp_dongles: Vec<String>,
    /// Whether the existing login service (`--automations`) is installed.
    pub service_installed: bool,
    pub note: String,
}

impl Default for HubModeView {
    fn default() -> Self {
        Self {
            enabled: false,
            matter_available: false,
            notice: HUB_NOTICE.into(),
            default_offer: hub_mode::OFFER_PRIMARY.into(),
            fabrics: Vec::new(),
            commissionable: 0,
            border_routers: Vec::new(),
            home_assistant: false,
            rcp_dongles: Vec::new(),
            service_installed: false,
            note: String::new(),
        }
    }
}

pub fn load_settings(config_dir: &Path) -> HubModeSettings {
    nyx_core::app_json::read(config_dir)
        .ok()
        .and_then(|m| m.get(hub_mode::SETTINGS_KEY).cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn save_settings(config_dir: &Path, settings: &HubModeSettings) -> Result<(), String> {
    if settings.is_default() {
        nyx_core::app_json::edit(config_dir, |map| {
            map.remove(hub_mode::SETTINGS_KEY);
        })
    } else {
        let value = serde_json::to_value(settings).map_err(|e| e.to_string())?;
        nyx_core::app_json::patch(config_dir, &[(hub_mode::SETTINGS_KEY, value)])
    }
}

fn service_installed() -> bool {
    #[cfg(desktop)]
    {
        headless_service::installed().unwrap_or(false)
    }
    #[cfg(not(desktop))]
    {
        false
    }
}

/// USB RCP scan: returns product strings for plugged-in Thread RCP candidates.
pub fn usb_rcp_scan() -> Vec<String> {
    #[cfg(test)]
    {
        Vec::new()
    }
    #[cfg(not(test))]
    {
        nyx_core::thread_otbr::scan_rcp_candidates()
            .into_iter()
            .map(|c| format!("{} ({})", c.product, c.port))
            .collect()
    }
}

fn view_from_parts(
    settings: &HubModeSettings,
    scan: &LanScan,
    ha_on: bool,
    service: bool,
    note: String,
) -> HubModeView {
    let matter = home_matter::view_from_scan(scan);
    HubModeView {
        enabled: settings.enabled,
        matter_available: true,
        notice: HUB_NOTICE.into(),
        default_offer: matter.default_path,
        fabrics: matter.fabrics,
        commissionable: matter.commissionable,
        border_routers: matter.border_routers,
        home_assistant: ha_on,
        rcp_dongles: usb_rcp_scan(),
        service_installed: service,
        note,
    }
}

/// Unit tests stay hermetic: no live mDNS window.
#[cfg(test)]
fn browse_lan() -> (LanScan, String) {
    (LanScan::default(), String::new())
}

#[cfg(not(test))]
fn browse_lan() -> (LanScan, String) {
    match home_lan::scan(home_lan::DEFAULT_SCAN_WINDOW) {
        Ok(scan) => (scan, String::new()),
        Err(e) => (
            LanScan::default(),
            format!("Couldn't check your home network: {e}"),
        ),
    }
}

/// Read settings and run a passive LAN browse for the detect screen.
pub fn view(config_dir: &Path) -> HubModeView {
    let settings = load_settings(config_dir);
    let ha = home_assistant::load_settings(config_dir);
    let ha_on = ha.enabled && !ha.base_url.trim().is_empty();
    let service = service_installed();
    let (scan, note) = browse_lan();
    with_matter(
        view_from_parts(&settings, &scan, ha_on, service, note),
        home_matter::controller_available(config_dir),
    )
}

fn with_matter(view: HubModeView, available: bool) -> HubModeView {
    if available {
        return view;
    }
    HubModeView {
        matter_available: false,
        notice: hub_mode::HUB_NOTICE_NO_MATTER.into(),
        ..view
    }
}

/// Flip hub mode. Does not auto-install the login service; the UI offers it.
pub fn set_enabled(config_dir: &Path, enabled: bool) -> Result<HubModeView, String> {
    let mut settings = load_settings(config_dir);
    settings.enabled = enabled;
    save_settings(config_dir, &settings)?;
    Ok(view(config_dir))
}

/// Install or remove the existing `--automations` login service for hub mode.
pub fn set_service(on: bool) -> Result<bool, String> {
    #[cfg(desktop)]
    {
        if on {
            headless_service::install()?;
        } else {
            headless_service::remove()?;
        }
        headless_service::installed()
    }
    #[cfg(not(desktop))]
    {
        let _ = on;
        Err("Hub mode background service needs the desktop shell.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::home_lan::MatterNode;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp() -> std::path::PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-hub-mode-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn notice_on_view_matches_constant() {
        let v = view_from_parts(
            &HubModeSettings::default(),
            &LanScan::default(),
            false,
            false,
            String::new(),
        );
        assert_eq!(v.notice, HUB_NOTICE);
        assert!(!v.enabled);
        assert_eq!(v.default_offer, "primary");
    }

    #[test]
    fn the_view_says_whether_devices_can_be_added() {
        let parts = || {
            view_from_parts(
                &HubModeSettings { enabled: true },
                &LanScan::default(),
                false,
                false,
                String::new(),
            )
        };
        let shown = with_matter(parts(), true);
        assert!(shown.matter_available);
        assert_eq!(shown.notice, HUB_NOTICE);

        let hidden = with_matter(parts(), false);
        assert!(!hidden.matter_available);
        assert_eq!(
            hidden.notice,
            "Hub mode needs this PC on. If the PC sleeps, shuts down or you sign out, your home automations stop, and so does any Thread border router that this PC runs. Apple Home, Google Home and Home Assistant keep working on their own."
        );
        let json = serde_json::to_value(&hidden).unwrap();
        assert_eq!(json["matterAvailable"], false);
    }

    #[test]
    fn detect_offer_join_when_fabric_present() {
        let scan = LanScan {
            matter_nodes: vec![MatterNode {
                fabric_id: "DEAD".into(),
                node_id: 2,
            }],
            ..LanScan::default()
        };
        let v = view_from_parts(
            &HubModeSettings { enabled: true },
            &scan,
            false,
            false,
            String::new(),
        );
        assert_eq!(v.default_offer, "join");
        assert_eq!(v.fabrics, vec!["DEAD".to_string()]);
    }

    #[test]
    fn set_enabled_persists_and_stays_off_by_default() {
        let path = tmp();
        assert!(!load_settings(&path).enabled);
        set_enabled(&path, true).unwrap();
        assert!(load_settings(&path).enabled);
        set_enabled(&path, false).unwrap();
        assert!(!load_settings(&path).enabled);
        let _ = std::fs::remove_dir_all(&path);
    }
}
