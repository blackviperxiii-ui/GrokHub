//! Thread OpenThread Border Router (OTBR) detection and per-OS setup offer.
//!
//! Automatic by a per-OS path:
//! - If a border router already exists on the LAN (`_meshcop._udp`), never
//!   start a second OTBR and explain why (e.g. Apple TV / Google Nest Hub).
//! - Linux: upstream `otbr-agent.service` systemd unit with
//!   `spinel+hdlc+uart://<dev>?uart-baudrate=460800` in `/etc/default/otbr-agent`.
//!   One OS privilege prompt (`pkexec`) if not yet installed; starts automatically.
//! - macOS: same offer through upstream LaunchDaemon (`org.openthread.otbr-agent`)
//!   when ready.
//! - Windows: explain why Windows cannot run a border router (no native port;
//!   Docker Desktop cannot send LAN RAs); lead with existing Google/Apple BR,
//!   and list WSL2 or a cheap Raspberry Pi.
//! - When Thread devices exist and no radio is present, suggest a dongle.

use std::path::Path;
use std::time::Duration;

#[cfg(not(test))]
use nyx_core::home_lan;
use nyx_core::home_lan::LanScan;
#[cfg(target_os = "linux")]
use nyx_core::thread_otbr::OTBR_SYSTEMD_UNIT;
use nyx_core::thread_otbr::{
    self, DongleSuggestion, OtbrDecision, ProbeOutcome, RcpCandidate, TargetOs, OTBR_DEFAULTS_PATH,
    OTBR_LAUNCHD_LABEL, OTBR_LAUNCHD_PLIST_PATH,
};
use serde::Serialize;

use crate::home_matter;

/// One detected USB Thread RCP candidate for Settings UI.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RcpCandidateView {
    pub port: String,
    pub product: String,
    pub vid_pid: String,
    pub probe_result: String,
}

/// Settings → Your PC → PC helpers → Hub mode → Thread border router view.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OtbrView {
    pub os: String,
    pub action: String,
    pub message: String,
    pub options: Vec<String>,
    pub border_routers: Vec<String>,
    pub rcp_candidates: Vec<RcpCandidateView>,
    pub dongle_suggestions: Vec<DongleSuggestion>,
    pub defaults_preview: Option<String>,
    pub unit_installed: bool,
    pub unit_active: bool,
}

fn browse_lan() -> LanScan {
    #[cfg(test)]
    {
        LanScan::default()
    }
    #[cfg(not(test))]
    {
        home_lan::scan(home_lan::DEFAULT_SCAN_WINDOW).unwrap_or_default()
    }
}

fn probe_candidates(candidates: &[RcpCandidate]) -> Vec<RcpCandidateView> {
    candidates
        .iter()
        .map(|c| {
            let outcome = if cfg!(test) {
                ProbeOutcome::Rcp
            } else {
                thread_otbr::probe_serial_port(&c.port, Duration::from_millis(600))
            };
            RcpCandidateView {
                port: c.port.clone(),
                product: c.product.clone(),
                vid_pid: format!("{:04X}:{:04X}", c.vid, c.pid),
                probe_result: match outcome {
                    ProbeOutcome::Rcp => "rcp".into(),
                    ProbeOutcome::NotThread => "not_thread".into(),
                },
            }
        })
        .collect()
}

pub fn linux_unit_installed() -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new("/lib/systemd/system/otbr-agent.service").is_file()
            || Path::new("/usr/lib/systemd/system/otbr-agent.service").is_file()
            || Path::new("/etc/systemd/system/otbr-agent.service").is_file()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

pub fn linux_unit_active() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(out) = nyx_core::proc_util::command("systemctl")
            .args(["is-active", "--quiet", OTBR_SYSTEMD_UNIT])
            .status()
        else {
            return false;
        };
        out.success()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

pub fn macos_launchd_ready() -> bool {
    #[cfg(target_os = "macos")]
    {
        Path::new(OTBR_LAUNCHD_PLIST_PATH).is_file()
            || Path::new("/opt/homebrew/sbin/otbr-agent").is_file()
            || Path::new("/usr/local/sbin/otbr-agent").is_file()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = OTBR_LAUNCHD_PLIST_PATH;
        false
    }
}

/// Build an [`OtbrView`] from explicit inputs (testable without live hardware).
pub fn view_from_parts(
    os: TargetOs,
    scan: &LanScan,
    candidates: &[RcpCandidate],
    has_thread_devices: bool,
    unit_installed: bool,
    unit_active: bool,
    launchd_ready: bool,
    infra_if: &str,
) -> OtbrView {
    let matter = home_matter::view_from_scan(scan);
    let probed = probe_candidates(candidates);
    let decision = thread_otbr::decide_otbr(
        os,
        scan,
        candidates,
        has_thread_devices,
        unit_installed,
        launchd_ready,
        infra_if,
    );

    let (action, message, options, dongle_suggestions, defaults_preview) = match decision {
        OtbrDecision::ExistingBorderRouter { reason, .. } => (
            "existing_border_router".to_string(),
            reason,
            Vec::new(),
            Vec::new(),
            None,
        ),
        OtbrDecision::LinuxInstallAndStart {
            defaults_content,
            unit_installed: installed,
            summary,
            ..
        } => (
            if installed {
                "start_unit"
            } else {
                "install_and_start"
            }
            .to_string(),
            summary,
            Vec::new(),
            Vec::new(),
            Some(defaults_content),
        ),
        OtbrDecision::MacOsLaunchDaemon { summary, .. } => (
            "launch_daemon".to_string(),
            summary,
            Vec::new(),
            Vec::new(),
            None,
        ),
        OtbrDecision::WindowsUnsupported { message, options } => (
            "windows_unsupported".to_string(),
            message,
            options,
            Vec::new(),
            None,
        ),
        OtbrDecision::SuggestDongle {
            message,
            recommendations,
        } => (
            "suggest_dongle".to_string(),
            message,
            Vec::new(),
            recommendations,
            None,
        ),
        OtbrDecision::NoAction => (
            "none".to_string(),
            String::new(),
            Vec::new(),
            Vec::new(),
            None,
        ),
    };

    OtbrView {
        os: os.as_str().to_string(),
        action,
        message,
        options,
        border_routers: matter.border_routers,
        rcp_candidates: probed,
        dongle_suggestions,
        defaults_preview,
        unit_installed,
        unit_active,
    }
}

/// Detect border routers and USB RCP radios for the current host.
pub fn view(_config_dir: &Path) -> OtbrView {
    let scan = browse_lan();
    let candidates = if cfg!(test) {
        Vec::new()
    } else {
        thread_otbr::scan_rcp_candidates()
    };
    let has_thread_devices =
        !scan.commissionable.is_empty() || !nyx_agent::list_matter_devices().is_empty();
    let infra_if = default_infra_interface();
    view_from_parts(
        TargetOs::current(),
        &scan,
        &candidates,
        has_thread_devices,
        linux_unit_installed(),
        linux_unit_active(),
        macos_launchd_ready(),
        &infra_if,
    )
}

fn default_infra_interface() -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name != "lo" && !name.starts_with("wpan") && !name.starts_with("docker") {
                    return name;
                }
            }
        }
    }
    "eth0".to_string()
}

/// Enable / start OTBR for the current OS when no border router exists.
pub fn enable(
    config_dir: &Path,
    device_path: Option<&str>,
    infra_if: Option<&str>,
) -> Result<OtbrView, String> {
    let scan = browse_lan();
    let candidates = if cfg!(test) {
        Vec::new()
    } else {
        thread_otbr::scan_rcp_candidates()
    };
    let iface = infra_if
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(default_infra_interface);

    let decision = thread_otbr::decide_otbr(
        TargetOs::current(),
        &scan,
        &candidates,
        false,
        linux_unit_installed(),
        macos_launchd_ready(),
        &iface,
    );

    match decision {
        OtbrDecision::ExistingBorderRouter { reason, .. } => Err(reason),
        OtbrDecision::WindowsUnsupported { .. } => Ok(view(config_dir)),
        OtbrDecision::LinuxInstallAndStart {
            device_path: detected_port,
            unit_installed,
            ..
        } => {
            let port = device_path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&detected_port);
            run_linux_otbr(port, &iface, unit_installed)?;
            Ok(view(config_dir))
        }
        OtbrDecision::MacOsLaunchDaemon {
            device_path: detected_port,
            launchd_ready,
            ..
        } => {
            if !launchd_ready {
                return Err(
                    "Upstream otbr-agent LaunchDaemon is not installed on this Mac yet.".into(),
                );
            }
            let port = device_path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&detected_port);
            run_macos_otbr(port, &iface)?;
            Ok(view(config_dir))
        }
        OtbrDecision::SuggestDongle { message, .. } => Err(message),
        OtbrDecision::NoAction => Err("No USB Thread RCP dongle detected.".into()),
    }
}

#[cfg(target_os = "linux")]
fn run_linux_otbr(port: &str, iface: &str, unit_installed: bool) -> Result<(), String> {
    let defaults = thread_otbr::generate_defaults_file(port, iface);
    let escaped_defaults = defaults.replace('\'', "'\\''");
    let script = if unit_installed {
        format!(
            "printf '%s' '{escaped_defaults}' > {OTBR_DEFAULTS_PATH} && systemctl enable --now {OTBR_SYSTEMD_UNIT}"
        )
    } else {
        format!(
            "if command -v apt-get >/dev/null 2>&1; then apt-get update && apt-get install -y otbr-agent; fi; \
             printf '%s' '{escaped_defaults}' > {OTBR_DEFAULTS_PATH} && systemctl enable --now {OTBR_SYSTEMD_UNIT}"
        )
    };
    let out = nyx_core::proc_util::command("pkexec")
        .args(["sh", "-c", &script])
        .output()
        .map_err(|e| format!("Couldn't run pkexec to configure {OTBR_SYSTEMD_UNIT}: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("OTBR setup failed: {}", err.trim()));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn run_linux_otbr(_port: &str, _iface: &str, _unit_installed: bool) -> Result<(), String> {
    let _ = OTBR_DEFAULTS_PATH;
    Err("Linux systemd OTBR setup runs only on Linux.".into())
}

#[cfg(target_os = "macos")]
fn run_macos_otbr(_port: &str, _iface: &str) -> Result<(), String> {
    let cmd_str = format!(
        "launchctl bootstrap system {OTBR_LAUNCHD_PLIST_PATH} || launchctl kickstart -k system/{OTBR_LAUNCHD_LABEL}"
    );
    let osa = format!(
        "do shell script \"{}\" with administrator privileges",
        cmd_str.replace('"', "\\\"")
    );
    let out = nyx_core::proc_util::command("osascript")
        .args(["-e", &osa])
        .output()
        .map_err(|e| format!("Couldn't start {OTBR_LAUNCHD_LABEL}: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("OTBR LaunchDaemon failed: {}", err.trim()));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn run_macos_otbr(_port: &str, _iface: &str) -> Result<(), String> {
    let _ = OTBR_LAUNCHD_LABEL;
    Err("macOS LaunchDaemon OTBR setup runs only on macOS.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::home_lan::{BorderRouter, ThreadNetwork};
    use nyx_core::thread_otbr::RcpModel;

    fn sample_rcp() -> Vec<RcpCandidate> {
        vec![RcpCandidate {
            port: "/dev/ttyACM0".into(),
            product: "Home Assistant Connect ZBT-1".into(),
            vid: 0x10C4,
            pid: 0xEA60,
            model: RcpModel::ConnectZbt1,
        }]
    }

    #[test]
    fn existing_border_router_prevents_second_otbr() {
        let scan = LanScan {
            thread_networks: vec![ThreadNetwork {
                xp: "AA".into(),
                network_name: "LivingRoom".into(),
                border_routers: vec![BorderRouter {
                    vendor: "Apple TV".into(),
                    network_name: "LivingRoom".into(),
                    xp: "AA".into(),
                    omr_prefix: None,
                    host: "apple-tv.local.".into(),
                    fullname: "Apple TV._meshcop._udp.local.".into(),
                }],
            }],
            ..LanScan::default()
        };
        let v = view_from_parts(
            TargetOs::Linux,
            &scan,
            &sample_rcp(),
            true,
            false,
            false,
            false,
            "eth0",
        );
        assert_eq!(v.action, "existing_border_router");
        assert!(v.message.contains("Apple TV"));
    }

    #[test]
    fn windows_path_leads_with_existing_br_and_lists_wsl2_and_rpi() {
        let v = view_from_parts(
            TargetOs::Windows,
            &LanScan::default(),
            &sample_rcp(),
            false,
            false,
            false,
            false,
            "",
        );
        assert_eq!(v.action, "windows_unsupported");
        assert!(v
            .message
            .starts_with("Use your existing Google or Apple border router"));
        assert!(v.options.iter().any(|o| o.contains("WSL2")));
        assert!(v.options.iter().any(|o| o.contains("Raspberry Pi")));
    }

    #[test]
    fn linux_path_generates_defaults_with_460800() {
        let v = view_from_parts(
            TargetOs::Linux,
            &LanScan::default(),
            &sample_rcp(),
            false,
            false,
            false,
            false,
            "eth0",
        );
        assert_eq!(v.action, "install_and_start");
        assert!(v
            .defaults_preview
            .as_deref()
            .unwrap()
            .contains("spinel+hdlc+uart:///dev/ttyACM0?uart-baudrate=460800"));
    }
}
