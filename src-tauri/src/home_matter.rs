//! Matter home: LAN scan summary, multi-admin commission, and chat MatterOps host.
//!
//! No required setup. The host registers at startup; the sidecar starts on
//! first use. Setup stays hidden while no controller can run. Pairing codes
//! are normalized before commission.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(not(test))]
use nyx_agent::matter::BridgeDeviceSpec;
use nyx_agent::matter::BridgeStatus;
use nyx_agent::matter::{self, Client, Launch, MatterError};
use nyx_agent::{
    clear_home_matter_host, commission_pairing_code, known_home_assistant_devices,
    list_matter_devices, register_matter_device, set_home_matter_host, MatterCommissionError,
    MatterOps,
};
use nyx_core::home_devices::{kind_from_entity, normalize_pairing_code, CoverKind, DeviceKind};
use nyx_core::home_lan::{self, LanScan};
use nyx_core::hub_mode;
use nyx_core::matter_bridge::{
    self, bridge_qr_svg, offered_by_default, MatterBridgeSettings, BRIDGE_CERTIFICATION_STATUS,
};
use nyx_core::matter_sidecar::{self, install_dir};
use serde::Serialize;
use serde_json::Value;

/// What the Home / PC helpers Matter panel shows from a passive scan.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HomeMatterView {
    /// Whether a Matter controller can run here; the panel hides otherwise.
    pub available: bool,
    /// Distinct compressed fabric ids seen on `_matter._tcp`.
    pub fabrics: Vec<String>,
    /// Count of `_matterc._udp` commissionable ads.
    pub commissionable: usize,
    /// Border router vendor + network name lines.
    pub border_routers: Vec<String>,
    /// Suggested default path: `join` when a fabric exists, else `primary`.
    pub default_path: String,
    pub note: String,
}

impl Default for HomeMatterView {
    fn default() -> Self {
        Self {
            available: false,
            fabrics: Vec::new(),
            commissionable: 0,
            border_routers: Vec::new(),
            default_path: "primary".into(),
            note: String::new(),
        }
    }
}

/// Result of joining / commissioning with a pairing code.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommissionResult {
    pub ok: bool,
    pub node_id: String,
    pub device_id: String,
    pub message_key: String,
    pub message: String,
}

/// Live sidecar-backed MatterOps for chat tools.
struct LiveMatter {
    config_dir: PathBuf,
    client: Mutex<Option<Client>>,
}

impl LiveMatter {
    fn new(config_dir: PathBuf) -> Self {
        Self {
            config_dir,
            client: Mutex::new(None),
        }
    }

    fn client_mut(&self) -> Result<std::sync::MutexGuard<'_, Option<Client>>, String> {
        let mut guard = self
            .client
            .lock()
            .map_err(|_| "Matter controller lock poisoned".to_string())?;
        if guard.is_none() {
            let launch = launch_for(&self.config_dir)?;
            let backend = Box::new(matter::store::os_backend());
            let client = Client::spawn(&launch, &self.config_dir, backend)
                .map_err(|e| format!("Couldn't start the Matter controller: {e}"))?;
            *guard = Some(client);
        }
        Ok(guard)
    }
}

const NOT_RUNNING: &str = "The Matter controller isn't running.";

impl MatterOps for LiveMatter {
    fn invoke(
        &self,
        node: &str,
        endpoint: u32,
        cluster: &str,
        command: &str,
        args: &Value,
    ) -> Result<String, String> {
        let mut guard = self.client_mut()?;
        let client = guard.as_mut().ok_or(NOT_RUNNING)?;
        client
            .invoke(node, endpoint, cluster, command, args.clone())
            .map(|v| v.to_string())
            .map_err(|e: MatterError| e.to_string())
    }

    fn read(&self, node: &str, endpoint: u32, cluster: &str, attr: &str) -> Result<Value, String> {
        let mut guard = self.client_mut()?;
        let client = guard.as_mut().ok_or(NOT_RUNNING)?;
        client
            .read(node, endpoint, cluster, attr)
            .map_err(|e: MatterError| e.to_string())
    }

    fn commission(&self, code: &str) -> Result<String, MatterCommissionError> {
        let mut guard = self.client_mut().map_err(|message| MatterCommissionError {
            code: "error".into(),
            message,
        })?;
        let client = guard.as_mut().ok_or_else(|| MatterCommissionError {
            code: "error".into(),
            message: NOT_RUNNING.into(),
        })?;
        client.commission(code).map_err(|e| MatterCommissionError {
            code: e.code,
            message: e.message,
        })
    }
}

fn source_tree() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn launch_for(config_dir: &Path) -> Result<Launch, String> {
    launch_from(
        config_dir,
        matter_sidecar::manifest_for_host().as_ref(),
        &source_tree(),
    )
}

/// Whether a controller can start. The shell has no downloader, so a pinned
/// manifest alone is not enough.
pub(crate) fn controller_available(config_dir: &Path) -> bool {
    launch_for(config_dir).is_ok()
}

fn launch_from(
    config_dir: &Path,
    manifest: Option<&matter_sidecar::Manifest>,
    repo: &Path,
) -> Result<Launch, String> {
    // Prefer a sealed install; otherwise the in-repo TypeScript sidecar under Node.
    if let Some(entry) = manifest.and_then(|m| matter::ensure::installed_entry(config_dir, m)) {
        return Ok(Launch {
            program: entry,
            args: Vec::new(),
            env: vec![("MATTER_PARENT_STORAGE".into(), "1".into())],
            dir: Some(install_dir(config_dir)),
        });
    }
    let sidecar = repo.join("sidecars/matter-controller");
    if sidecar.join("src/main.ts").is_file() && sidecar.join("node_modules").is_dir() {
        let mut launch = Launch::virtual_node(repo);
        launch
            .env
            .push(("MATTER_PARENT_STORAGE".into(), "1".into()));
        // Real commission uses the LAN, not the virtual OnOff.
        launch.env.retain(|(k, _)| k != "MATTER_VIRTUAL");
        Ok(launch)
    } else {
        Err("The Matter controller isn't available on this PC.".into())
    }
}

/// Build the panel view from a LAN scan (or a caller-supplied scan in tests).
pub fn view_from_scan(scan: &LanScan) -> HomeMatterView {
    let fabrics = hub_mode::fabric_ids(scan);
    let border_routers: Vec<String> = scan
        .thread_networks
        .iter()
        .flat_map(|net| {
            net.border_routers.iter().map(|br| {
                let vendor = if br.vendor.is_empty() {
                    "Border router"
                } else {
                    br.vendor.as_str()
                };
                if br.network_name.is_empty() {
                    vendor.to_string()
                } else {
                    format!("{vendor} · {}", br.network_name)
                }
            })
        })
        .collect();
    HomeMatterView {
        available: false,
        fabrics,
        commissionable: scan.commissionable.len(),
        border_routers,
        default_path: hub_mode::default_offer(scan).into(),
        note: String::new(),
    }
}

/// Scan using the shell config dir. Skips the scan when no controller can run.
pub fn scan_view_in(config_dir: &Path) -> HomeMatterView {
    scan_view_with(controller_available(config_dir), || {
        home_lan::scan(home_lan::DEFAULT_SCAN_WINDOW)
    })
}

fn scan_view_with(
    available: bool,
    scan: impl FnOnce() -> Result<LanScan, String>,
) -> HomeMatterView {
    if !available {
        return HomeMatterView::default();
    }
    let view = match scan() {
        Ok(scan) => view_from_scan(&scan),
        Err(e) => HomeMatterView {
            note: format!("Couldn't check your home network: {e}"),
            ..HomeMatterView::default()
        },
    };
    HomeMatterView { available, ..view }
}

/// Normalize a pairing code and commission onto Nyx Agent's fabric.
pub fn commission(_config_dir: &Path, raw_code: &str) -> CommissionResult {
    match commission_pairing_code(raw_code) {
        Ok(node_id) => {
            // Fabric id is filled later by operational discovery; use local for now.
            let fabric = "local";
            let device_id = format!("matter:{fabric}:{node_id}:1");
            register_matter_device(&device_id, DeviceKind::Other, "Matter device");
            CommissionResult {
                ok: true,
                node_id,
                device_id,
                message_key: String::new(),
                message: "Device added.".into(),
            }
        }
        Err(err) => {
            let key = err.message_key().unwrap_or("").to_string();
            CommissionResult {
                ok: false,
                node_id: String::new(),
                device_id: String::new(),
                message_key: key,
                message: err.user_message(),
            }
        }
    }
}

/// Validate a pairing code without commissioning (UI live check).
pub fn check_pairing_code(raw: &str) -> Result<String, String> {
    normalize_pairing_code(raw)
}

/// Register the live Matter host for chat tools. Safe to call more than once.
pub fn register(config_dir: PathBuf) {
    set_home_matter_host(Arc::new(LiveMatter::new(config_dir)));
}

/// Clear the chat Matter host (tests / shutdown).
pub fn unregister() {
    clear_home_matter_host();
}

/// One device candidate that can be exposed through the optional Matter bridge.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDeviceChoice {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub offered_by_default: bool,
    pub exposed: bool,
}

/// Settings → Your PC → PC helpers → Hub mode → Optional Matter bridge view.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MatterBridgeView {
    /// Whether a Matter controller can run here; the panel hides otherwise.
    pub available: bool,
    pub enabled: bool,
    pub running: bool,
    pub certification_notice: String,
    pub qr_payload: String,
    pub qr_svg: String,
    pub manual_pairing_code: String,
    pub devices: Vec<BridgeDeviceChoice>,
    pub note: String,
}

static BRIDGE_HOST: Mutex<Option<(Client, BridgeStatus)>> = Mutex::new(None);

/// Stop the Matter bridge sidecar if running so it does not outlive the shell.
pub fn stop_bridge() {
    let host = BRIDGE_HOST.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((mut client, _)) = host {
        let _ = client.bridge_stop();
    }
}

pub fn load_bridge_settings(config_dir: &Path) -> MatterBridgeSettings {
    nyx_core::app_json::read(config_dir)
        .ok()
        .and_then(|m| m.get(matter_bridge::SETTINGS_KEY).cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn save_bridge_settings(config_dir: &Path, settings: &MatterBridgeSettings) -> Result<(), String> {
    if settings.is_default() {
        nyx_core::app_json::edit(config_dir, |map| {
            map.remove(matter_bridge::SETTINGS_KEY);
        })
    } else {
        let value = serde_json::to_value(settings).map_err(|e| e.to_string())?;
        nyx_core::app_json::patch(config_dir, &[(matter_bridge::SETTINGS_KEY, value)])
    }
}

fn kind_slug(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Light => "light",
        DeviceKind::Plug => "plug",
        DeviceKind::Switch => "switch",
        DeviceKind::Lock => "lock",
        DeviceKind::Alarm => "alarm",
        DeviceKind::Cover(CoverKind::Garage) => "cover_garage",
        DeviceKind::Cover(CoverKind::Gate) => "cover_gate",
        DeviceKind::Cover(CoverKind::Door) => "cover_door",
        DeviceKind::Cover(CoverKind::Blind) => "cover_blind",
        DeviceKind::Cover(_) => "cover",
        DeviceKind::Thermostat => "thermostat",
        DeviceKind::Scene => "scene",
        DeviceKind::Sensor => "sensor",
        DeviceKind::Other => "other",
    }
}

fn available_bridge_devices() -> Vec<(String, DeviceKind, String)> {
    let mut out = Vec::new();
    for (entity_id, kind) in known_home_assistant_devices() {
        let resolved = if matches!(kind, DeviceKind::Other) {
            kind_from_entity(&entity_id, None)
        } else {
            kind
        };
        out.push((format!("ha:{entity_id}"), resolved, entity_id));
    }
    for (id, kind, name) in list_matter_devices() {
        out.push((id, kind, name));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

/// Build a [`MatterBridgeView`] from explicit inputs (testable without live sidecar).
pub fn bridge_view_from_parts(
    settings: &MatterBridgeSettings,
    devices: &[(String, DeviceKind, String)],
    status: &BridgeStatus,
    note: String,
) -> MatterBridgeView {
    let use_defaults = settings.exposed_ids.is_empty();
    let choices: Vec<BridgeDeviceChoice> = devices
        .iter()
        .map(|(id, kind, name)| {
            let default_ok = offered_by_default(*kind);
            let exposed = if use_defaults {
                default_ok
            } else {
                settings.exposed_ids.iter().any(|x| x == id)
            };
            BridgeDeviceChoice {
                id: id.clone(),
                name: name.clone(),
                kind: kind_slug(*kind).into(),
                offered_by_default: default_ok,
                exposed,
            }
        })
        .collect();

    let qr_svg = if status.qr_pairing_code.is_empty() {
        String::new()
    } else {
        bridge_qr_svg(&status.qr_pairing_code).unwrap_or_default()
    };

    MatterBridgeView {
        available: false,
        enabled: settings.enabled,
        running: status.running,
        certification_notice: BRIDGE_CERTIFICATION_STATUS.into(),
        qr_payload: status.qr_pairing_code.clone(),
        qr_svg,
        manual_pairing_code: status.manual_pairing_code.clone(),
        devices: choices,
        note,
    }
}

/// Read Matter bridge settings and live QR/status.
pub fn bridge_view(config_dir: &Path) -> MatterBridgeView {
    let settings = load_bridge_settings(config_dir);
    let devices = available_bridge_devices();
    let status = BRIDGE_HOST
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|(_, st)| st.clone()))
        .unwrap_or_default();
    MatterBridgeView {
        available: controller_available(config_dir),
        ..bridge_view_from_parts(&settings, &devices, &status, String::new())
    }
}

/// Turn the Matter bridge on/off or update which devices are exposed.
pub fn set_bridge(
    config_dir: &Path,
    enabled: bool,
    exposed_ids: Option<Vec<String>>,
) -> Result<MatterBridgeView, String> {
    let mut settings = load_bridge_settings(config_dir);
    settings.enabled = enabled;
    if let Some(ids) = exposed_ids {
        settings.exposed_ids = ids;
    }
    save_bridge_settings(config_dir, &settings)?;

    let devices = available_bridge_devices();
    #[cfg_attr(test, allow(unused_mut))]
    let mut note = String::new();
    #[cfg_attr(test, allow(unused_mut))]
    let mut status = BridgeStatus::default();

    #[cfg(not(test))]
    {
        let mut guard = BRIDGE_HOST
            .lock()
            .map_err(|_| "Matter bridge lock poisoned".to_string())?;
        if enabled {
            let view_for_pick = bridge_view_from_parts(&settings, &devices, &status, String::new());
            let specs: Vec<BridgeDeviceSpec> = view_for_pick
                .devices
                .into_iter()
                .filter(|d| d.exposed)
                .map(|d| BridgeDeviceSpec {
                    id: d.id,
                    name: d.name,
                    kind: d.kind,
                })
                .collect();
            if guard.is_none() {
                match launch_for(config_dir) {
                    Ok(launch) => {
                        let backend = Box::new(matter::store::os_backend());
                        match Client::spawn(&launch, config_dir, backend) {
                            Ok(client) => *guard = Some((client, BridgeStatus::default())),
                            Err(e) => note = format!("Couldn't start the Matter bridge: {e}"),
                        }
                    }
                    Err(e) => note = e,
                }
            }
            if let Some((client, stored)) = guard.as_mut() {
                match client.bridge_start(&specs, None, None) {
                    Ok(st) => {
                        *stored = st.clone();
                        status = st;
                    }
                    Err(e) => note = format!("Couldn't start the Matter bridge: {e}"),
                }
            }
        } else if let Some((mut client, _)) = guard.take() {
            let _ = client.bridge_stop();
        }
    }

    Ok(MatterBridgeView {
        available: controller_available(config_dir),
        ..bridge_view_from_parts(&settings, &devices, &status, note)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::home_devices::FABRIC_SLOTS_FULL;
    use nyx_core::home_lan::{BorderRouter, CommissionableDevice, MatterNode, ThreadNetwork};

    #[test]
    fn view_prefers_join_when_fabric_present() {
        let scan = LanScan {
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
            thread_networks: vec![ThreadNetwork {
                xp: "xp".into(),
                network_name: "Home".into(),
                border_routers: vec![BorderRouter {
                    vendor: "Apple Inc.".into(),
                    network_name: "Home".into(),
                    xp: "xp".into(),
                    omr_prefix: None,
                    host: "br.local.".into(),
                    fullname: "br._meshcop._udp.local.".into(),
                }],
            }],
        };
        let view = view_from_scan(&scan);
        assert_eq!(view.default_path, "join");
        assert_eq!(view.fabrics, vec!["AABB".to_string()]);
        assert_eq!(view.commissionable, 1);
        assert_eq!(view.border_routers, vec!["Apple Inc. · Home".to_string()]);
    }

    #[test]
    fn view_primary_when_no_fabric() {
        let view = view_from_scan(&LanScan::default());
        assert_eq!(view.default_path, "primary");
        assert!(view.fabrics.is_empty());
    }

    #[test]
    fn fabric_slots_full_key_constant() {
        assert_eq!(FABRIC_SLOTS_FULL, "fabric_slots_full");
    }

    #[test]
    fn bridge_off_by_default_and_excludes_lock_garage_alarm() {
        let dir = std::env::temp_dir().join(format!("grokhub-bridge-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let initial = bridge_view(&dir);
        assert!(!initial.enabled);
        assert!(initial.certification_notice.contains("Uncertified"));

        let devs = vec![
            (
                "ha:light.kitchen".into(),
                DeviceKind::Light,
                "Kitchen".into(),
            ),
            (
                "ha:lock.front".into(),
                DeviceKind::Lock,
                "Front Lock".into(),
            ),
            (
                "ha:cover.garage".into(),
                DeviceKind::Cover(CoverKind::Garage),
                "Garage".into(),
            ),
            (
                "ha:cover.blind".into(),
                DeviceKind::Cover(CoverKind::Blind),
                "Blind".into(),
            ),
            (
                "ha:alarm_control_panel.house".into(),
                DeviceKind::Alarm,
                "Alarm".into(),
            ),
        ];
        let v = bridge_view_from_parts(
            &MatterBridgeSettings::default(),
            &devs,
            &BridgeStatus {
                running: true,
                qr_pairing_code: "MT:-24J0AFN00KA0648G00".into(),
                manual_pairing_code: "34970112332".into(),
                endpoints: 2,
            },
            String::new(),
        );
        let exposed_ids: Vec<&str> = v
            .devices
            .iter()
            .filter(|d| d.exposed)
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(exposed_ids, vec!["ha:light.kitchen", "ha:cover.blind"]);
        assert!(v.qr_svg.contains("<svg"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setup_is_hidden_until_a_controller_can_run() {
        let root =
            std::env::temp_dir().join(format!("grokhub-matter-avail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (config, repo) = (root.join("config"), root.join("repo"));
        std::fs::create_dir_all(&config).unwrap();
        let mut manifest = matter_sidecar::manifest_for_key("linux-x86_64").unwrap();
        manifest.asset.size = 1;
        manifest.asset.sha256 = format!("{:064}", 1);
        let can_run = || launch_from(&config, Some(&manifest), &repo).is_ok();

        // Placeholder manifest and no source tree.
        let view = scan_view_with(can_run(), || panic!("no scan without a controller"));
        assert!(!view.available);
        assert_eq!(view.note, "");

        // A source tree without its dependencies can't run either.
        let sidecar = repo.join("sidecars").join("matter-controller");
        std::fs::create_dir_all(sidecar.join("src")).unwrap();
        std::fs::write(sidecar.join("src").join("main.ts"), "").unwrap();
        assert!(!can_run());
        std::fs::create_dir_all(sidecar.join("node_modules")).unwrap();
        let view = scan_view_with(can_run(), || Ok(LanScan::default()));
        assert!(view.available);
        assert_eq!(view.default_path, "primary");

        // A sealed install works without the source tree.
        std::fs::remove_dir_all(&repo).unwrap();
        let dir = install_dir(&config);
        matter_sidecar::seal_install(&dir, &manifest.asset.sha256, &manifest.version).unwrap();
        std::fs::write(dir.join("matter-controller"), "").unwrap();
        let launch = launch_from(&config, Some(&manifest), &repo).unwrap();
        assert_eq!(launch.program, dir.join("matter-controller"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
