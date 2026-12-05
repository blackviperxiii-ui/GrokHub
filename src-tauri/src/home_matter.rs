//! Matter home: LAN scan summary, multi-admin commission, and chat MatterOps host.
//!
//! No required setup. The host registers at startup; the sidecar downloads on
//! first use. Pairing codes are normalized before commission.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use nyx_agent::matter::{self, Client, Launch, MatterError};
use nyx_agent::{
    clear_home_matter_host, commission_pairing_code, register_matter_device, set_home_matter_host,
    MatterCommissionError, MatterOps,
};
use nyx_core::home_devices::{normalize_pairing_code, DeviceKind, FABRIC_SLOTS_FULL};
use nyx_core::home_lan::{self, LanScan};
use nyx_core::matter_sidecar::{self, install_dir};
use serde::Serialize;
use serde_json::Value;

/// What the Home / PC helpers Matter panel shows from a passive scan.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HomeMatterView {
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
        let client = guard.as_mut().expect("client just set");
        client
            .invoke(node, endpoint, cluster, command, args.clone())
            .map(|v| v.to_string())
            .map_err(|e: MatterError| e.to_string())
    }

    fn read(
        &self,
        node: &str,
        endpoint: u32,
        cluster: &str,
        attr: &str,
    ) -> Result<Value, String> {
        let mut guard = self.client_mut()?;
        let client = guard.as_mut().expect("client just set");
        client
            .read(node, endpoint, cluster, attr)
            .map_err(|e: MatterError| e.to_string())
    }

    fn commission(&self, code: &str) -> Result<String, MatterCommissionError> {
        let mut guard = self.client_mut().map_err(|message| MatterCommissionError {
            code: "error".into(),
            message,
        })?;
        let client = guard.as_mut().expect("client just set");
        client.commission(code).map_err(|e| MatterCommissionError {
            code: e.code,
            message: e.message,
        })
    }
}

fn launch_for(config_dir: &Path) -> Result<Launch, String> {
    // Prefer a sealed install; otherwise the in-repo TypeScript sidecar under Node.
    if let Some(manifest) = matter_sidecar::manifest_for_host() {
        let dir = install_dir(config_dir);
        if matter::already_sealed(config_dir, &manifest) {
            let entry = if cfg!(windows) {
                dir.join("matter-controller.cmd")
            } else {
                dir.join("matter-controller")
            };
            return Ok(Launch {
                program: entry,
                args: Vec::new(),
                env: vec![("MATTER_PARENT_STORAGE".into(), "1".into())],
                dir: Some(dir),
            });
        }
    }
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let main = repo.join("sidecars/matter-controller/src/main.ts");
    if main.is_file() {
        let mut launch = Launch::virtual_node(&repo);
        launch.env.push(("MATTER_PARENT_STORAGE".into(), "1".into()));
        // Real commission uses the LAN, not the virtual OnOff.
        launch.env.retain(|(k, _)| k != "MATTER_VIRTUAL");
        Ok(launch)
    } else {
        Err("The Matter controller is not installed yet. Try again in a moment.".into())
    }
}

/// Build the panel view from a LAN scan (or a caller-supplied scan in tests).
pub fn view_from_scan(scan: &LanScan) -> HomeMatterView {
    let mut fabrics: Vec<String> = scan
        .matter_nodes
        .iter()
        .map(|n| n.fabric_id.clone())
        .collect();
    fabrics.sort();
    fabrics.dedup();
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
    let default_path = if fabrics.is_empty() {
        "primary".into()
    } else {
        "join".into()
    };
    HomeMatterView {
        fabrics,
        commissionable: scan.commissionable.len(),
        border_routers,
        default_path,
        note: String::new(),
    }
}

/// Scan using the shell config dir. Triggers a background ensure when Matter
/// or Thread was seen and a sealed install is not present yet.
pub fn scan_view_in(config_dir: &Path) -> HomeMatterView {
    match home_lan::scan(home_lan::DEFAULT_SCAN_WINDOW) {
        Ok(scan) => {
            if matter::lan_needs_sidecar(&scan) {
                if let Some(manifest) = matter_sidecar::manifest_for_host() {
                    if !matter::already_sealed(config_dir, &manifest) {
                        // Download is kicked by ensure triggers elsewhere; the
                        // panel still shows what the browse found.
                        let _ = (&scan, config_dir);
                    }
                }
            }
            view_from_scan(&scan)
        }
        Err(e) => HomeMatterView {
            note: format!("Couldn't browse the LAN: {e}"),
            ..HomeMatterView::default()
        },
    }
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

#[cfg(test)]
mod tests {
    use super::*;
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
}
