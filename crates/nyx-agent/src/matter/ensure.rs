//! Lazy Matter sidecar ensure: fire on LAN detect or a home action, no prompt.

use nyx_core::home_lan::LanScan;
use nyx_core::matter_sidecar::{
    ENTRY_NAME, Fetch, Manifest, NeedReason, download_and_seal, install_dir, is_sealed,
    manifest_for_host,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Result of ensuring the sidecar is on disk and sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ensured {
    pub entry: PathBuf,
    pub reason: NeedReason,
    pub downloaded: bool,
}

/// Whether a LAN scan should trigger the lazy download (no prompt).
pub fn lan_needs_sidecar(scan: &LanScan) -> bool {
    !scan.matter_nodes.is_empty()
        || !scan.commissionable.is_empty()
        || !scan.thread_networks.is_empty()
}

/// True when the sealed install is already present for the host manifest.
pub fn already_sealed(config_dir: &Path, manifest: &Manifest) -> bool {
    let dir = install_dir(config_dir);
    is_sealed(&dir, &manifest.asset.sha256, &manifest.version)
}

/// The controller entry of a sealed install, when it is on disk.
pub fn installed_entry(config_dir: &Path, manifest: &Manifest) -> Option<PathBuf> {
    if !already_sealed(config_dir, manifest) {
        return None;
    }
    let dir = install_dir(config_dir);
    let preferred = if cfg!(windows) {
        dir.join(format!("{ENTRY_NAME}.cmd"))
    } else {
        dir.join(ENTRY_NAME)
    };
    [preferred, dir.join(ENTRY_NAME)]
        .into_iter()
        .find(|entry| entry.is_file())
}

/// Ensure the Matter sidecar for `reason`. Downloads when missing; never prompts.
pub fn ensure(config_dir: &Path, reason: NeedReason, fetch: &dyn Fetch) -> Result<Ensured, String> {
    let manifest = manifest_for_host()
        .ok_or_else(|| "no Matter sidecar build is pinned for this OS/arch".to_string())?;
    let had = already_sealed(config_dir, &manifest);
    let entry = download_and_seal(config_dir, &manifest, fetch)?;
    Ok(Ensured {
        entry,
        reason,
        downloaded: !had,
    })
}

/// Ensure after a LAN scan when Matter or Thread was seen.
pub fn ensure_after_lan_scan(
    config_dir: &Path,
    scan: &LanScan,
    fetch: &dyn Fetch,
) -> Result<Option<Ensured>, String> {
    if !lan_needs_sidecar(scan) {
        return Ok(None);
    }
    ensure(config_dir, NeedReason::LanMatterOrThread, fetch).map(Some)
}

/// Ensure because the user asked for a home action and no sidecar is present.
pub fn ensure_for_home_action(config_dir: &Path, fetch: &dyn Fetch) -> Result<Ensured, String> {
    ensure(config_dir, NeedReason::HomeAction, fetch)
}

/// Process-wide gate so background ensure does not stack.
static IN_FLIGHT: Mutex<bool> = Mutex::new(false);

/// Start a background ensure if none is running. Errors stay quiet: smart home
/// stays optional until the download finishes.
pub fn kick_background(config_dir: PathBuf, reason: NeedReason, fetch: &'static dyn Fetch) {
    let Ok(mut guard) = IN_FLIGHT.lock() else {
        return;
    };
    if *guard {
        return;
    }
    *guard = true;
    drop(guard);
    std::thread::spawn(move || {
        let _ = ensure(&config_dir, reason, fetch);
        if let Ok(mut g) = IN_FLIGHT.lock() {
            *g = false;
        }
    });
}

/// Download with a caller-supplied manifest (tests and pinned overrides).
pub fn download_with_manifest(
    config_dir: &Path,
    manifest: &Manifest,
    fetch: &dyn Fetch,
) -> Result<PathBuf, String> {
    download_and_seal(config_dir, manifest, fetch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::home_lan::{
        BorderRouter, CommissionableDevice, LanScan, MatterNode, ThreadNetwork,
    };

    #[test]
    fn lan_detect_triggers_when_matter_or_thread_present() {
        let empty = LanScan::default();
        assert!(!lan_needs_sidecar(&empty));

        let matter = LanScan {
            matter_nodes: vec![MatterNode {
                fabric_id: "AABB".into(),
                node_id: 1,
            }],
            ..LanScan::default()
        };
        assert!(lan_needs_sidecar(&matter));

        let commissionable = LanScan {
            commissionable: vec![CommissionableDevice {
                instance: "x".into(),
                host: "h".into(),
                fullname: "f".into(),
                commissioning_mode: None,
                device_name: None,
            }],
            ..LanScan::default()
        };
        assert!(lan_needs_sidecar(&commissionable));

        let thread = LanScan {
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
            ..LanScan::default()
        };
        assert!(lan_needs_sidecar(&thread));
    }

    #[test]
    fn home_action_reason_is_distinct_from_lan() {
        assert_ne!(NeedReason::HomeAction, NeedReason::LanMatterOrThread);
    }

    #[test]
    fn installed_entry_needs_a_seal_and_the_entry() {
        let config = std::env::temp_dir().join(format!("grokhub-ensure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&config);
        let manifest = nyx_core::matter_sidecar::manifest_for_key("linux-x86_64").unwrap();
        assert_eq!(installed_entry(&config, &manifest), None);

        let dir = install_dir(&config);
        nyx_core::matter_sidecar::seal_install(&dir, &manifest.asset.sha256, &manifest.version)
            .unwrap();
        assert_eq!(installed_entry(&config, &manifest), None);

        std::fs::write(dir.join("matter-controller"), "").unwrap();
        assert_eq!(
            installed_entry(&config, &manifest),
            Some(dir.join("matter-controller"))
        );
        let _ = std::fs::remove_dir_all(&config);
    }
}
