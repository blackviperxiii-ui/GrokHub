//! Thread OpenThread Border Router (OTBR) detection and per-OS setup offer.
//!
//! Automatic by a per-OS path:
//! - If a border router already exists on the LAN (`_meshcop._udp`), never
//!   start a second OTBR and explain why (e.g. Apple TV / Google Nest Hub).
//! - Linux: upstream `otbr-agent.service` systemd unit with
//!   `spinel+hdlc+uart://<dev>?uart-baudrate=460800` in `/etc/default/otbr-agent`.
//!   Started through one OS privilege prompt (`pkexec`). When the unit is
//!   missing, the panel links to the upstream setup guide.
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
use nyx_core::thread_otbr::{
    self, DongleSuggestion, OTBR_DEFAULTS_PATH, OTBR_LAUNCHD_LABEL, OTBR_LAUNCHD_PLIST_PATH,
    OTBR_SYSTEMD_UNIT, OtbrDecision, ProbeOutcome, RcpCandidate, TargetOs,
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
    pub guide_url: Option<String>,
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
        nyx_core::proc_util::output_within(
            nyx_core::proc_util::command("systemctl").args([
                "is-active",
                "--quiet",
                OTBR_SYSTEMD_UNIT,
            ]),
            std::time::Duration::from_secs(5),
            4 * 1024,
        )
        .is_some()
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

    let guide_url = match &decision {
        OtbrDecision::InstallGuide { guide_url, .. } => Some(guide_url.clone()),
        _ => None,
    };
    let (action, message, options, dongle_suggestions, defaults_preview) = match decision {
        OtbrDecision::ExistingBorderRouter { reason, .. } => (
            "existing_border_router".to_string(),
            reason,
            Vec::new(),
            Vec::new(),
            None,
        ),
        OtbrDecision::InstallGuide { summary, .. } => (
            "install_guide".to_string(),
            summary,
            Vec::new(),
            Vec::new(),
            None,
        ),
        OtbrDecision::LinuxStart {
            defaults_content,
            summary,
            ..
        } => (
            "start_unit".to_string(),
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
        guide_url,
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
    if !thread_otbr::valid_infra_if(&iface) {
        return Err("Invalid network interface name.".into());
    }
    if let Some(port) = device_path.map(str::trim).filter(|s| !s.is_empty()) {
        if !thread_otbr::valid_device_path(port) {
            return Err("Invalid Thread radio device path.".into());
        }
    }

    let decision = thread_otbr::decide_otbr(
        TargetOs::current(),
        &scan,
        &candidates,
        false,
        linux_unit_installed(),
        macos_launchd_ready(),
        &iface,
    );
    start_decided(decision, device_path, &iface, run_privileged)?;
    Ok(view(config_dir))
}

/// Carry out `decision`. `run` gets the privileged script and its stdin.
fn start_decided(
    decision: OtbrDecision,
    device_path: Option<&str>,
    iface: &str,
    run: impl FnOnce(&str, &str) -> Result<(), String>,
) -> Result<(), String> {
    match decision {
        OtbrDecision::ExistingBorderRouter { reason, .. } => Err(reason),
        OtbrDecision::InstallGuide { summary, .. } => Err(summary),
        OtbrDecision::WindowsUnsupported { .. } => Ok(()),
        OtbrDecision::LinuxStart {
            device_path: detected_port,
            ..
        } => {
            let port = device_path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&detected_port);
            if !thread_otbr::valid_device_path(port) {
                return Err("Invalid Thread radio device path.".into());
            }
            let defaults = thread_otbr::try_generate_defaults_file(port, iface)?;
            let script = format!(
                "tee {OTBR_DEFAULTS_PATH} >/dev/null && systemctl enable --now {OTBR_SYSTEMD_UNIT}"
            );
            run(&script, &defaults)
        }
        OtbrDecision::MacOsLaunchDaemon {
            device_path: detected_port,
            ..
        } => {
            let port = device_path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&detected_port);
            if !thread_otbr::valid_device_path(port) {
                return Err("Invalid Thread radio device path.".into());
            }
            run_macos_otbr(port, iface)
        }
        OtbrDecision::SuggestDongle { message, .. } => Err(message),
        OtbrDecision::NoAction => Err("No Thread USB adapter plugged in.".into()),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn wait_cmd_within(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    label: &str,
) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(mut err) = child.stderr.take() {
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut buf = Vec::new();
            let _ = (&mut err).take(4096).read_to_end(&mut buf);
            let _ = std::io::copy(&mut err, &mut std::io::sink());
            let _ = tx.send(buf);
        });
    } else {
        let _ = tx.send(Vec::new());
    }
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{label} timed out."));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{label} failed: {e}"));
            }
        }
    };
    if !status.success() {
        let stderr = rx
            .recv_timeout(
                timeout
                    .saturating_sub(start.elapsed())
                    .min(std::time::Duration::from_secs(2)),
            )
            .ok()
            .map(|buf| String::from_utf8_lossy(&buf).into_owned())
            .unwrap_or_default();
        let trimmed = stderr.trim();
        return Err(if trimmed.is_empty() {
            format!("{label} failed.")
        } else {
            format!("{label} failed: {trimmed}")
        });
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn run_privileged(script: &str, defaults: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut child = nyx_core::proc_util::command("pkexec")
        .args(["sh", "-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't run pkexec to configure {OTBR_SYSTEMD_UNIT}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(defaults.as_bytes())
            .map_err(|e| format!("Couldn't write OTBR configuration: {e}"))?;
    }
    wait_cmd_within(child, std::time::Duration::from_secs(120), "OTBR setup")
}

#[cfg(not(target_os = "linux"))]
fn run_privileged(_script: &str, _defaults: &str) -> Result<(), String> {
    Err("Linux systemd OTBR setup runs only on Linux.".into())
}

#[cfg(target_os = "macos")]
fn run_macos_otbr(port: &str, iface: &str) -> Result<(), String> {
    use std::process::Stdio;
    let _ = thread_otbr::try_generate_defaults_file(port, iface)?;
    let cmd_str = format!(
        "launchctl bootstrap system {OTBR_LAUNCHD_PLIST_PATH} || launchctl kickstart -k system/{OTBR_LAUNCHD_LABEL}"
    );
    let osa = format!(
        "do shell script \"{}\" with administrator privileges",
        cmd_str.replace('"', "\\\"")
    );
    let child = nyx_core::proc_util::command("osascript")
        .args(["-e", &osa])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start {OTBR_LAUNCHD_LABEL}: {e}"))?;
    wait_cmd_within(
        child,
        std::time::Duration::from_secs(120),
        "OTBR LaunchDaemon",
    )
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
            true,
            false,
            false,
            "eth0",
        );
        assert_eq!(v.action, "start_unit");
        assert_eq!(v.guide_url, None);
        assert!(v
            .defaults_preview
            .as_deref()
            .unwrap()
            .contains("spinel+hdlc+uart:///dev/ttyACM0?uart-baudrate=460800"));
    }

    #[test]
    fn enable_rejects_injection_in_device_or_iface() {
        let dir = std::env::temp_dir().join(format!("gh-otbr-inj-{}", std::process::id()));
        assert!(enable(&dir, Some("/dev/ttyACM0"), Some("eth0;id")).is_err());
        assert!(enable(&dir, Some("/dev/ttyACM0\" $(id)"), Some("eth0")).is_err());
        assert!(enable(&dir, Some("/dev/../etc/shadow"), Some("eth0")).is_err());
    }

    #[test]
    fn enable_reports_plain_missing_adapter_error() {
        let dir = std::env::temp_dir().join(format!("gh-otbr-none-{}", std::process::id()));
        assert_eq!(
            enable(&dir, None, Some("eth0")),
            Err("No Thread USB adapter plugged in.".to_string())
        );
    }

    fn linux_decision(unit_installed: bool) -> OtbrDecision {
        thread_otbr::decide_otbr(
            TargetOs::Linux,
            &LanScan::default(),
            &sample_rcp(),
            false,
            unit_installed,
            false,
            "eth0",
        )
    }

    #[test]
    fn missing_unit_links_the_guide_and_never_asks_for_privileges() {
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
        assert_eq!(v.action, "install_guide");
        assert_eq!(
            v.guide_url.as_deref(),
            Some("https://openthread.io/guides/border-router/build-native")
        );
        assert_eq!(v.defaults_preview, None);

        let err = start_decided(linux_decision(false), None, "eth0", |script, _| {
            panic!("ran {script}")
        })
        .unwrap_err();
        assert_eq!(
            err,
            "Detected Home Assistant Connect ZBT-1 at /dev/ttyACM0, but otbr-agent.service is not installed on this PC. Install OpenThread Border Router first."
        );
    }

    #[test]
    fn installed_unit_gets_its_defaults_and_starts() {
        let mut ran = Vec::new();
        start_decided(
            linux_decision(true),
            Some("/dev/ttyACM1"),
            "eth0",
            |script, stdin| {
                ran.push((script.to_string(), stdin.to_string()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(ran.len(), 1);
        assert_eq!(
            ran[0].0,
            "tee /etc/default/otbr-agent >/dev/null && systemctl enable --now otbr-agent.service"
        );
        assert!(
            ran[0]
                .1
                .contains("spinel+hdlc+uart:///dev/ttyACM1?uart-baudrate=460800"),
            "{}",
            ran[0].1
        );
    }
}
