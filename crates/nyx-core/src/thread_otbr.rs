//! Thread OpenThread Border Router (OTBR) detection, Spinel probe, and per-OS path.
//!
//! Pure protocol and policy helpers live here so every OS path, USB VID:PID
//! filter, Spinel/HDLC parser, and `/etc/default/otbr-agent` generator is
//! unit-tested without real radio hardware.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::home_lan::LanScan;

/// Default UART baudrate for OpenThread RCP dongles (Home Assistant ZBT-1/ZBT-2).
pub const OTBR_DEFAULT_BAUDRATE: u32 = 460_800;

/// Upstream Debian/Ubuntu defaults file read by `otbr-agent.service`.
pub const OTBR_DEFAULTS_PATH: &str = "/etc/default/otbr-agent";

/// Upstream Linux systemd unit name.
pub const OTBR_SYSTEMD_UNIT: &str = "otbr-agent.service";

/// Upstream macOS LaunchDaemon label.
pub const OTBR_LAUNCHD_LABEL: &str = "org.openthread.otbr-agent";

/// Upstream macOS LaunchDaemon plist path.
pub const OTBR_LAUNCHD_PLIST_PATH: &str = "/Library/LaunchDaemons/org.openthread.otbr-agent.plist";

/// Upstream guide for building and installing `otbr-agent`. No stock Linux
/// distribution packages it.
pub const OTBR_GUIDE_URL: &str = "https://openthread.io/guides/border-router/build-native";

// HDLC framing constants (RFC 1662).
const HDLC_FLAG: u8 = 0x7E;
const HDLC_ESCAPE: u8 = 0x7D;
const HDLC_ESCAPE_XOR: u8 = 0x20;
const HDLC_FCS_INIT: u16 = 0xFFFF;
const HDLC_FCS_GOOD: u16 = 0xF0B8;

// Spinel protocol constants (OpenThread `spinel.h`).
const SPINEL_HEADER_FLAG_MASK: u8 = 0xC0;
const SPINEL_HEADER_FLAG_VALUE: u8 = 0x80;
pub const SPINEL_CMD_RESET: u32 = 1;
pub const SPINEL_CMD_PROP_VALUE_GET: u32 = 2;
pub const SPINEL_CMD_PROP_VALUE_IS: u32 = 6;
pub const SPINEL_PROP_PROTOCOL_VERSION: u32 = 1;
pub const SPINEL_PROP_CAPS: u32 = 5;
/// `SPINEL_CAP_RCP_API_VERSION = (SPINEL_CAP_RCP__BEGIN + 0) = 64` in `spinel.h`.
pub const SPINEL_CAP_RCP_API_VERSION: u32 = 64;
pub const SPINEL_PROTOCOL_VERSION_MAJOR: u32 = 4;

/// Supported host OS for OTBR path selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetOs {
    Linux,
    MacOs,
    Windows,
}

impl TargetOs {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::MacOs => "macos",
            Self::Windows => "windows",
        }
    }
}

/// Known Thread RCP dongle families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RcpModel {
    ConnectZbt2,
    ConnectZbt1,
    SkyConnect,
    NordicNrf52840,
}

/// Raw USB serial device descriptor discovered from the OS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsbSerialDevice {
    pub vid: u16,
    pub pid: u16,
    pub product: String,
    pub interface: Option<String>,
    pub port: String,
}

/// A USB serial device that matches a known Thread RCP product pattern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RcpCandidate {
    pub port: String,
    pub product: String,
    pub vid: u16,
    pub pid: u16,
    pub model: RcpModel,
}

/// Result of sending a Spinel probe to a serial port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeOutcome {
    Rcp,
    NotThread,
}

/// Recommended USB Thread dongle when Thread devices exist without a radio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DongleSuggestion {
    pub name: String,
    pub note: String,
}

/// Per-OS OTBR decision produced from LAN scan + USB scan + host checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OtbrDecision {
    /// A border router already exists on the LAN; do not start a second OTBR.
    ExistingBorderRouter {
        vendor: String,
        network_name: String,
        reason: String,
    },
    /// Linux: start the installed `otbr-agent.service`.
    LinuxStart {
        device_path: String,
        defaults_content: String,
        summary: String,
    },
    /// macOS: start the installed upstream LaunchDaemon.
    MacOsLaunchDaemon {
        device_path: String,
        summary: String,
    },
    /// The service is missing; the user installs it from the upstream guide.
    InstallGuide { summary: String, guide_url: String },
    /// Windows: cannot run a native or Docker Desktop OTBR; explain and suggest.
    WindowsUnsupported {
        message: String,
        options: Vec<String>,
    },
    /// Thread devices exist but no radio / border router is present: suggest a dongle.
    SuggestDongle {
        message: String,
        recommendations: Vec<DongleSuggestion>,
    },
    /// No border router needed or no RCP/Thread devices detected.
    NoAction,
}

/// Classify a USB serial device as a Thread RCP candidate.
///
/// `10C4:EA60` is a generic Silicon Labs CP2102N USB-to-UART bridge used by
/// Zigbee and generic serial adapters too, so VID:PID alone is never enough:
/// `"Home Assistant Connect ZBT-1"` is accepted while `"CP2102 USB to UART"`
/// is rejected.
pub fn classify_usb_candidate(dev: &UsbSerialDevice) -> Option<RcpCandidate> {
    let prod_l = dev.product.to_ascii_lowercase();
    let iface_l = dev.interface.as_deref().unwrap_or("").to_ascii_lowercase();

    let model = match (dev.vid, dev.pid) {
        (0x10C4, 0xEA60) => {
            if prod_l.contains("home assistant connect zbt-1") || prod_l.contains("connect zbt-1") {
                Some(RcpModel::ConnectZbt1)
            } else if prod_l.contains("skyconnect") {
                Some(RcpModel::SkyConnect)
            } else {
                None
            }
        }
        (0x303A, 0x4001 | 0x831A) => {
            if prod_l.contains("zbt-2") {
                Some(RcpModel::ConnectZbt2)
            } else {
                None
            }
        }
        (0x1915, 0x521F | 0xCAFE) => {
            if contains_rcp_marker(&iface_l) || contains_rcp_marker(&prod_l) {
                Some(RcpModel::NordicNrf52840)
            } else {
                None
            }
        }
        _ => {
            if contains_rcp_marker(&iface_l)
                && (prod_l.contains("openthread")
                    || prod_l.contains("nrf52840")
                    || prod_l.contains("thread"))
            {
                Some(RcpModel::NordicNrf52840)
            } else {
                None
            }
        }
    }?;

    Some(RcpCandidate {
        port: dev.port.clone(),
        product: dev.product.clone(),
        vid: dev.vid,
        pid: dev.pid,
        model,
    })
}

fn contains_rcp_marker(text_lower: &str) -> bool {
    text_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "rcp")
}

/// True when `dev` passes product/VID:PID filtering as a Thread RCP candidate.
pub fn is_rcp_candidate(dev: &UsbSerialDevice) -> bool {
    classify_usb_candidate(dev).is_some()
}

/// Filter raw USB serial descriptors to Thread RCP candidates.
pub fn filter_rcp_candidates(devices: &[UsbSerialDevice]) -> Vec<RcpCandidate> {
    devices.iter().filter_map(classify_usb_candidate).collect()
}

/// Compute CRC-16/X.25 (HDLC FCS-16, reflected polynomial `0x8408`).
pub fn hdlc_crc16(init: u16, bytes: &[u8]) -> u16 {
    let mut crc = init;
    for &b in bytes {
        crc ^= u16::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0x8408;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// Wrap `payload` in an HDLC frame with CRC-16 FCS and `0x7E` delimiters.
pub fn hdlc_encode(payload: &[u8]) -> Vec<u8> {
    let fcs = hdlc_crc16(HDLC_FCS_INIT, payload) ^ 0xFFFF;
    let fcs_bytes = fcs.to_le_bytes();
    let mut out = Vec::with_capacity(payload.len() + 6);
    out.push(HDLC_FLAG);
    for &b in payload.iter().chain(fcs_bytes.iter()) {
        if b == HDLC_FLAG || b == HDLC_ESCAPE || b == 0x11 || b == 0x13 || b == 0xF8 {
            out.push(HDLC_ESCAPE);
            out.push(b ^ HDLC_ESCAPE_XOR);
        } else {
            out.push(b);
        }
    }
    out.push(HDLC_FLAG);
    out
}

/// Decode all valid HDLC frames from `raw`, rejecting frames with bad FCS.
pub fn hdlc_decode_frames(raw: &[u8]) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut in_frame = false;
    let mut escaped = false;

    for &b in raw {
        if b == HDLC_FLAG {
            if in_frame && buf.len() >= 3 {
                if hdlc_crc16(HDLC_FCS_INIT, &buf) == HDLC_FCS_GOOD {
                    let payload_len = buf.len() - 2;
                    frames.push(buf[..payload_len].to_vec());
                }
            }
            buf.clear();
            in_frame = true;
            escaped = false;
            continue;
        }
        if !in_frame {
            continue;
        }
        if escaped {
            buf.push(b ^ HDLC_ESCAPE_XOR);
            escaped = false;
        } else if b == HDLC_ESCAPE {
            escaped = true;
        } else {
            buf.push(b);
        }
    }
    frames
}

/// Encode a Spinel packed unsigned 21-bit integer.
pub fn encode_uint21(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

/// Decode a Spinel packed unsigned 21-bit integer, returning `(value, rest)`.
pub fn decode_uint21(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let mut value: u32 = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        if idx >= 3 {
            return None;
        }
        value |= u32::from(b & 0x7F) << (7 * idx);
        if b & 0x80 == 0 {
            return Some((value, &bytes[idx + 1..]));
        }
    }
    None
}

/// Build an HDLC-framed Spinel `RESET` frame.
pub fn build_reset_frame(tid: u8) -> Vec<u8> {
    let header = SPINEL_HEADER_FLAG_VALUE | (tid & 0x0F);
    let mut payload = vec![header];
    encode_uint21(SPINEL_CMD_RESET, &mut payload);
    hdlc_encode(&payload)
}

/// Build an HDLC-framed Spinel `PROP_VALUE_GET` frame for `prop`.
pub fn build_prop_get_frame(tid: u8, prop: u32) -> Vec<u8> {
    let header = SPINEL_HEADER_FLAG_VALUE | (tid & 0x0F);
    let mut payload = vec![header];
    encode_uint21(SPINEL_CMD_PROP_VALUE_GET, &mut payload);
    encode_uint21(prop, &mut payload);
    hdlc_encode(&payload)
}

/// Build HDLC-framed Spinel `PROP_VALUE_IS` reply bytes for `PROTOCOL_VERSION` and `CAPS`.
pub fn build_probe_reply_frames(major: u32, minor: u32, caps: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();

    let mut ver = vec![SPINEL_HEADER_FLAG_VALUE | 1];
    encode_uint21(SPINEL_CMD_PROP_VALUE_IS, &mut ver);
    encode_uint21(SPINEL_PROP_PROTOCOL_VERSION, &mut ver);
    encode_uint21(major, &mut ver);
    encode_uint21(minor, &mut ver);
    out.extend_from_slice(&hdlc_encode(&ver));

    let mut cap_pkt = vec![SPINEL_HEADER_FLAG_VALUE | 2];
    encode_uint21(SPINEL_CMD_PROP_VALUE_IS, &mut cap_pkt);
    encode_uint21(SPINEL_PROP_CAPS, &mut cap_pkt);
    for &c in caps {
        encode_uint21(c, &mut cap_pkt);
    }
    out.extend_from_slice(&hdlc_encode(&cap_pkt));

    out
}

/// Classify raw bytes read from a serial port after sending a Spinel probe.
///
/// Accepts the port as [`ProbeOutcome::Rcp`] only when valid HDLC-framed Spinel
/// `PROP_VALUE_IS` responses report `PROTOCOL_VERSION` major `4` and capability
/// `SPINEL_CAP_RCP_API_VERSION` (`64`). Anything without Spinel framing (such as
/// Zigbee EZSP/ASH or plain text) returns [`ProbeOutcome::NotThread`].
pub fn classify_probe_bytes(raw: &[u8]) -> ProbeOutcome {
    let frames = hdlc_decode_frames(raw);
    if frames.is_empty() {
        return ProbeOutcome::NotThread;
    }

    let mut protocol_major: Option<u32> = None;
    let mut has_rcp_cap = false;

    for frame in frames {
        let Some((&header, rest)) = frame.split_first() else {
            continue;
        };
        if (header & SPINEL_HEADER_FLAG_MASK) != SPINEL_HEADER_FLAG_VALUE {
            continue;
        }
        let Some((cmd, rest)) = decode_uint21(rest) else {
            continue;
        };
        if cmd != SPINEL_CMD_PROP_VALUE_IS {
            continue;
        }
        let Some((prop, mut val)) = decode_uint21(rest) else {
            continue;
        };
        match prop {
            SPINEL_PROP_PROTOCOL_VERSION => {
                if let Some((major, _)) = decode_uint21(val) {
                    protocol_major = Some(major);
                }
            }
            SPINEL_PROP_CAPS => {
                while !val.is_empty() {
                    let Some((cap, next)) = decode_uint21(val) else {
                        break;
                    };
                    if cap == SPINEL_CAP_RCP_API_VERSION {
                        has_rcp_cap = true;
                    }
                    val = next;
                }
            }
            _ => {}
        }
    }

    if protocol_major == Some(SPINEL_PROTOCOL_VERSION_MAJOR) && has_rcp_cap {
        ProbeOutcome::Rcp
    } else {
        ProbeOutcome::NotThread
    }
}

/// Build the OpenThread Spinel radio URL (`spinel+hdlc+uart://<path>?uart-baudrate=460800`).
pub fn radio_url(device_path: &str, baudrate: u32) -> String {
    format!("spinel+hdlc+uart://{device_path}?uart-baudrate={baudrate}")
}

/// True when `iface` is a safe network interface name (no shell/config metacharacters).
pub fn valid_infra_if(iface: &str) -> bool {
    let s = iface.trim();
    !s.is_empty()
        && s.len() <= 15
        && !s.starts_with('-')
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// True when `device_path` is a safe `/dev/...` serial device path without traversal or metacharacters.
pub fn valid_device_path(device_path: &str) -> bool {
    let s = device_path.trim();
    let Some(rest) = s.strip_prefix("/dev/") else {
        return false;
    };
    !rest.is_empty()
        && !rest.ends_with('/')
        && !rest.contains("//")
        && rest
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
}

/// Validate `device_path` and `infra_if` and generate `/etc/default/otbr-agent` contents.
pub fn try_generate_defaults_file(device_path: &str, infra_if: &str) -> Result<String, String> {
    let port = device_path.trim();
    if !valid_device_path(port) {
        return Err("Invalid Thread radio device path.".into());
    }
    let infra = if infra_if.trim().is_empty() {
        "eth0"
    } else {
        infra_if.trim()
    };
    if !valid_infra_if(infra) {
        return Err("Invalid network interface name.".into());
    }
    let url = radio_url(port, OTBR_DEFAULT_BAUDRATE);
    Ok(format!(
        "# Generated by Nyx Agent for OpenThread Border Router\nOTBR_AGENT_OPTS=\"-I wpan0 -B {infra} {url} trel://{infra}\"\n"
    ))
}

/// Generate the `/etc/default/otbr-agent` contents for Linux `otbr-agent.service`.
pub fn generate_defaults_file(device_path: &str, infra_if: &str) -> String {
    try_generate_defaults_file(device_path, infra_if).unwrap_or_else(|_| {
        "# Generated by Nyx Agent for OpenThread Border Router (invalid radio or interface)\n"
            .to_string()
    })
}

/// Recommended Thread RCP dongles when Thread devices exist without a radio.
pub fn dongle_suggestions() -> Vec<DongleSuggestion> {
    vec![
        DongleSuggestion {
            name: "Home Assistant Connect ZBT-2".into(),
            note: "First choice: dedicated USB IDs and official Thread adapter firmware.".into(),
        },
        DongleSuggestion {
            name: "Home Assistant Connect ZBT-1 (SkyConnect)".into(),
            note: "Second choice: Silicon Labs EFR32MG21 with official Thread adapter firmware."
                .into(),
        },
        DongleSuggestion {
            name: "Nordic nRF52840 Dongle".into(),
            note:
                "Developer option: requires USB Thread adapter firmware built with -DOT_BOOTLOADER=USB."
                    .into(),
        },
    ]
}

fn existing_border_router_label(scan: &LanScan) -> Option<(String, String, String)> {
    let net = scan.thread_networks.first()?;
    let br = net.border_routers.first()?;
    let vendor_raw = br.vendor.trim();
    let nn = if br.network_name.trim().is_empty() {
        net.network_name.trim().to_string()
    } else {
        br.network_name.trim().to_string()
    };
    let display = if !vendor_raw.is_empty() {
        vendor_raw.to_string()
    } else if !br.host.trim().is_empty() {
        br.host.trim().trim_end_matches('.').to_string()
    } else {
        "existing border router".to_string()
    };
    Some((display, vendor_raw.to_string(), nn))
}

/// Decide the per-OS OTBR action from the LAN scan, detected RCP candidates,
/// and whether Thread devices are present without a radio.
pub fn decide_otbr(
    os: TargetOs,
    scan: &LanScan,
    rcp_candidates: &[RcpCandidate],
    has_thread_devices: bool,
    linux_unit_installed: bool,
    macos_launchd_ready: bool,
    infra_if: &str,
) -> OtbrDecision {
    // Resolved: start OTBR only when no border router exists. A desktop OTBR
    // cannot import Apple or Google Thread credentials.
    if let Some((label, vendor, network_name)) = existing_border_router_label(scan) {
        let net_suffix = if network_name.is_empty() {
            String::new()
        } else {
            format!(" ({network_name})")
        };
        return OtbrDecision::ExistingBorderRouter {
            vendor,
            network_name,
            reason: format!(
                "Thread already works through your {label}{net_suffix}. A desktop OTBR cannot import Apple or Google Thread credentials, so Nyx Agent will not start a second border router."
            ),
        };
    }

    if let Some(rcp) = rcp_candidates.first() {
        return match os {
            TargetOs::Linux if !linux_unit_installed => OtbrDecision::InstallGuide {
                summary: format!(
                    "Detected {} at {}, but {OTBR_SYSTEMD_UNIT} is not installed on this PC. Install OpenThread Border Router first.",
                    rcp.product, rcp.port
                ),
                guide_url: OTBR_GUIDE_URL.into(),
            },
            TargetOs::Linux => OtbrDecision::LinuxStart {
                device_path: rcp.port.clone(),
                defaults_content: generate_defaults_file(&rcp.port, infra_if),
                summary: format!(
                    "Detected {} at {}. Ready to start {OTBR_SYSTEMD_UNIT}.",
                    rcp.product, rcp.port
                ),
            },
            TargetOs::MacOs if !macos_launchd_ready => OtbrDecision::InstallGuide {
                summary: format!(
                    "Detected {} at {}, but the {OTBR_LAUNCHD_LABEL} service is not installed on this Mac. Install OpenThread Border Router first.",
                    rcp.product, rcp.port
                ),
                guide_url: OTBR_GUIDE_URL.into(),
            },
            TargetOs::MacOs => OtbrDecision::MacOsLaunchDaemon {
                device_path: rcp.port.clone(),
                summary: format!(
                    "Detected {} at {}. Ready to offer upstream LaunchDaemon ({OTBR_LAUNCHD_LABEL}).",
                    rcp.product, rcp.port
                ),
            },
            TargetOs::Windows => OtbrDecision::WindowsUnsupported {
                message: "Use your existing Google or Apple border router. Nyx Agent cannot run a Thread border router on Windows because OpenThread Border Router has no native Windows port and Docker Desktop cannot send IPv6 Router Advertisements onto the LAN. If you have no border router yet, use WSL2 (with usbipd-win) or a cheap Raspberry Pi.".into(),
                options: vec![
                    "Use your existing Google or Apple border router (Nest Hub, Apple TV, or HomePod)".into(),
                    "WSL2 with usbipd-win (attach a Thread USB adapter to Linux inside WSL2)".into(),
                    "A cheap Raspberry Pi running OpenThread Border Router or Home Assistant".into(),
                ],
            },
        };
    }

    if has_thread_devices {
        return OtbrDecision::SuggestDongle {
            message: "Thread devices were found, but no Thread border router or Thread USB adapter is plugged in. Plug in a Thread USB adapter (or use an Apple/Google border router).".into(),
            recommendations: dongle_suggestions(),
        };
    }

    OtbrDecision::NoAction
}

/// Encode macOS `IOSSIOSPEED` (`_IOW('T', 2, speed_t)`) so Darwin sets 460800 baud without a `B460800` termios constant.
#[cfg(any(target_os = "macos", test))]
fn macos_iossiospeed(speed_size: usize) -> u64 {
    0x8000_0000 | (((speed_size as u64) & 0x1fff) << 16) | (u64::from(b'T') << 8) | 2
}

/// Probe a live serial port for OpenThread Spinel RCP support.
#[cfg(unix)]
pub fn probe_serial_port(port: &str, timeout: Duration) -> ProbeOutcome {
    use std::ffi::CString;
    use std::time::Instant;

    let Ok(c_path) = CString::new(port) else {
        return ProbeOutcome::NotThread;
    };
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return ProbeOutcome::NotThread;
    }

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }
    let _guard = FdGuard(fd);

    let mut tty: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut tty) } != 0 {
        return ProbeOutcome::NotThread;
    }
    unsafe {
        libc::cfmakeraw(&mut tty);
        #[cfg(target_os = "linux")]
        {
            libc::cfsetispeed(&mut tty, libc::B460800);
            libc::cfsetospeed(&mut tty, libc::B460800);
        }
        #[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
        {
            let baud = libc::speed_t::from(OTBR_DEFAULT_BAUDRATE);
            libc::cfsetispeed(&mut tty, baud);
            libc::cfsetospeed(&mut tty, baud);
        }
        tty.c_cflag |= libc::CLOCAL | libc::CREAD;
        if libc::tcsetattr(fd, libc::TCSANOW, &tty) != 0 {
            return ProbeOutcome::NotThread;
        }
        #[cfg(target_os = "macos")]
        {
            // macOS <sys/termios.h> lacks B460800; IOSSIOSPEED sets arbitrary baud after tcsetattr.
            let iossiospeed =
                macos_iossiospeed(std::mem::size_of::<libc::speed_t>()) as libc::c_ulong;
            let speed = libc::speed_t::from(OTBR_DEFAULT_BAUDRATE);
            if libc::ioctl(fd, iossiospeed, &speed) != 0 {
                return ProbeOutcome::NotThread;
            }
        }
    }

    let mut tx = build_reset_frame(0);
    tx.extend_from_slice(&build_prop_get_frame(1, SPINEL_PROP_PROTOCOL_VERSION));
    tx.extend_from_slice(&build_prop_get_frame(2, SPINEL_PROP_CAPS));

    let mut written = 0usize;
    let write_deadline = Instant::now() + Duration::from_millis(200);
    while written < tx.len() && Instant::now() < write_deadline {
        let rc = unsafe {
            libc::write(
                fd,
                tx[written..].as_ptr().cast::<libc::c_void>(),
                tx.len() - written,
            )
        };
        if rc > 0 {
            written += rc as usize;
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    let mut rx = Vec::new();
    let mut chunk = [0u8; 512];
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let rc = unsafe { libc::read(fd, chunk.as_mut_ptr().cast::<libc::c_void>(), chunk.len()) };
        if rc > 0 {
            rx.extend_from_slice(&chunk[..rc as usize]);
            if classify_probe_bytes(&rx) == ProbeOutcome::Rcp {
                return ProbeOutcome::Rcp;
            }
        } else {
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    classify_probe_bytes(&rx)
}

/// Windows cannot run native OTBR, and raw COM port probing is skipped here.
#[cfg(not(unix))]
pub fn probe_serial_port(_port: &str, _timeout: Duration) -> ProbeOutcome {
    ProbeOutcome::NotThread
}

/// Parse Linux sysfs entries (`/sys/class/tty/*/device`) represented as `(tty_name, vid_hex, pid_hex, product, interface)`.
pub fn parse_linux_usb_entries(
    entries: &[(&str, &str, &str, &str, Option<&str>)],
) -> Vec<UsbSerialDevice> {
    let mut out = Vec::new();
    for &(tty_name, vid_hex, pid_hex, product, iface) in entries {
        let Ok(vid) = u16::from_str_radix(vid_hex.trim().trim_start_matches("0x"), 16) else {
            continue;
        };
        let Ok(pid) = u16::from_str_radix(pid_hex.trim().trim_start_matches("0x"), 16) else {
            continue;
        };
        let port = if tty_name.starts_with("/dev/") {
            tty_name.to_string()
        } else {
            format!("/dev/{tty_name}")
        };
        out.push(UsbSerialDevice {
            vid,
            pid,
            product: product.trim().to_string(),
            interface: iface
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            port,
        });
    }
    out
}

/// Parse macOS `ioreg -p IOUSB -l -w 0` text for USB serial devices with `idVendor`, `idProduct`, `USB Product Name`, and `IODialinDevice`.
pub fn parse_macos_ioreg(text: &str) -> Vec<UsbSerialDevice> {
    let mut out = Vec::new();
    let mut vid: Option<u16> = None;
    let mut pid: Option<u16> = None;
    let mut product = String::new();
    let mut interface: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with("+-o ") {
            if !line.contains("IOUSBHostInterface") && !line.contains("IOSerialBSDClient") {
                vid = None;
                pid = None;
                product.clear();
                interface = None;
            }
            continue;
        }
        if let Some(v) = extract_ioreg_int(line, "\"idVendor\" = ") {
            vid = u16::try_from(v).ok();
        } else if let Some(p) = extract_ioreg_int(line, "\"idProduct\" = ") {
            pid = u16::try_from(p).ok();
        } else if let Some(s) = extract_ioreg_str(line, "\"USB Product Name\" = ") {
            product = s;
        } else if let Some(s) = extract_ioreg_str(line, "\"USB Interface Name\" = ") {
            interface = Some(s);
        } else if let Some(port) = extract_ioreg_str(line, "\"IODialinDevice\" = ") {
            if let (Some(v), Some(p)) = (vid, pid) {
                out.push(UsbSerialDevice {
                    vid: v,
                    pid: p,
                    product: product.clone(),
                    interface: interface.clone(),
                    port,
                });
            }
        }
    }
    out
}

fn extract_ioreg_int(line: &str, prefix: &str) -> Option<u32> {
    let rest = line.strip_prefix(prefix)?;
    rest.trim().parse::<u32>().ok()
}

fn extract_ioreg_str(line: &str, prefix: &str) -> Option<String> {
    let rest = line.strip_prefix(prefix)?.trim();
    Some(rest.trim_matches('"').to_string())
}

/// Parse Windows `pnputil /enum-devices /connected` or `reg` USB serial lines of the form
/// `VID_10C4&PID_EA60\...` + friendly name / port `(COM3)`.
pub fn parse_windows_pnp_lines(text: &str) -> Vec<UsbSerialDevice> {
    let mut out = Vec::new();
    let mut cur_vid: Option<u16> = None;
    let mut cur_pid: Option<u16> = None;
    let mut cur_name: Option<String> = None;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            if let (Some(vid), Some(pid), Some(name)) = (cur_vid, cur_pid, cur_name.take()) {
                let port = extract_com_port(&name).unwrap_or_else(|| "COM?".into());
                let product = strip_com_suffix(&name);
                out.push(UsbSerialDevice {
                    vid,
                    pid,
                    product,
                    interface: None,
                    port,
                });
            }
            cur_vid = None;
            cur_pid = None;
            cur_name = None;
            continue;
        }
        if let Some((v, p)) = extract_vid_pid(line) {
            cur_vid = Some(v);
            cur_pid = Some(p);
        } else if let Some(rest) = line.strip_prefix("Device Description:") {
            cur_name = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("Friendly Name:") {
            cur_name = Some(rest.trim().to_string());
        }
    }
    if let (Some(vid), Some(pid), Some(name)) = (cur_vid, cur_pid, cur_name) {
        let port = extract_com_port(&name).unwrap_or_else(|| "COM?".into());
        let product = strip_com_suffix(&name);
        out.push(UsbSerialDevice {
            vid,
            pid,
            product,
            interface: None,
            port,
        });
    }
    out
}

fn extract_vid_pid(line: &str) -> Option<(u16, u16)> {
    let upper = line.to_ascii_uppercase();
    let vid_idx = upper.find("VID_")?;
    let vid_hex = upper.get(vid_idx + 4..vid_idx + 8)?;
    let pid_idx = upper[vid_idx..].find("PID_")? + vid_idx;
    let pid_hex = upper.get(pid_idx + 4..pid_idx + 8)?;
    let vid = u16::from_str_radix(vid_hex, 16).ok()?;
    let pid = u16::from_str_radix(pid_hex, 16).ok()?;
    Some((vid, pid))
}

fn extract_com_port(name: &str) -> Option<String> {
    let start = name.rfind("(COM")?;
    let end = name[start..].find(')')? + start;
    Some(name[start + 1..end].to_string())
}

fn strip_com_suffix(name: &str) -> String {
    if let Some(idx) = name.rfind("(COM") {
        name[..idx].trim().to_string()
    } else {
        name.trim().to_string()
    }
}

#[cfg(any(target_os = "macos", windows))]
const USB_SCAN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(any(target_os = "macos", windows))]
const USB_SCAN_CAP: u64 = 16 * 1024 * 1024;

/// Scan plugged-in USB serial devices on the current OS (never panics on missing tools/sysfs).
pub fn scan_usb_serial_devices() -> Vec<UsbSerialDevice> {
    #[cfg(target_os = "linux")]
    {
        scan_linux_sysfs()
    }
    #[cfg(target_os = "macos")]
    {
        crate::proc_util::output_within(
            crate::proc_util::command("ioreg").args(["-p", "IOUSB", "-l", "-w", "0"]),
            USB_SCAN_TIMEOUT,
            USB_SCAN_CAP,
        )
        .map(|text| parse_macos_ioreg(&text))
        .unwrap_or_default()
    }
    #[cfg(windows)]
    {
        crate::proc_util::output_within(
            crate::proc_util::command("pnputil").args([
                "/enum-devices",
                "/connected",
                "/class",
                "Ports",
            ]),
            USB_SCAN_TIMEOUT,
            USB_SCAN_CAP,
        )
        .map(|text| parse_windows_pnp_lines(&text))
        .unwrap_or_default()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
fn scan_linux_sysfs() -> Vec<UsbSerialDevice> {
    let Ok(entries) = std::fs::read_dir("/sys/class/tty") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("ttyACM") && !name.starts_with("ttyUSB") {
            continue;
        }
        let dev_path = entry.path().join("device");
        let Ok(canon) = std::fs::canonicalize(&dev_path) else {
            continue;
        };
        let iface = std::fs::read_to_string(canon.join("interface"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let Some(usb_dev) = canon.parent() else {
            continue;
        };
        let Some(vid_s) = std::fs::read_to_string(usb_dev.join("idVendor")).ok() else {
            continue;
        };
        let Some(pid_s) = std::fs::read_to_string(usb_dev.join("idProduct")).ok() else {
            continue;
        };
        let product = std::fs::read_to_string(usb_dev.join("product"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let Ok(vid) = u16::from_str_radix(vid_s.trim(), 16) else {
            continue;
        };
        let Ok(pid) = u16::from_str_radix(pid_s.trim(), 16) else {
            continue;
        };
        out.push(UsbSerialDevice {
            vid,
            pid,
            product,
            interface: iface,
            port: format!("/dev/{name}"),
        });
    }
    out
}

/// Scan the current host for Thread RCP candidates.
pub fn scan_rcp_candidates() -> Vec<RcpCandidate> {
    filter_rcp_candidates(&scan_usb_serial_devices())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home_lan::{BorderRouter, ThreadNetwork};

    #[test]
    fn acceptance_usb_10c4_ea60_product_filter() {
        let zbt1 = UsbSerialDevice {
            vid: 0x10C4,
            pid: 0xEA60,
            product: "Home Assistant Connect ZBT-1".into(),
            interface: None,
            port: "/dev/ttyACM0".into(),
        };
        let cp2102 = UsbSerialDevice {
            vid: 0x10C4,
            pid: 0xEA60,
            product: "CP2102 USB to UART".into(),
            interface: None,
            port: "/dev/ttyUSB0".into(),
        };
        assert!(is_rcp_candidate(&zbt1));
        assert!(!is_rcp_candidate(&cp2102));
    }

    #[test]
    fn acceptance_spinel_probe_rcp_vs_not_thread() {
        let rcp_reply = build_probe_reply_frames(4, 3, &[SPINEL_CAP_RCP_API_VERSION]);
        assert_eq!(classify_probe_bytes(&rcp_reply), ProbeOutcome::Rcp);

        // No spinel framing (e.g. plain ASCII or Zigbee ASH bytes).
        assert_eq!(
            classify_probe_bytes(b"OK\r\nCP2102"),
            ProbeOutcome::NotThread
        );
        assert_eq!(classify_probe_bytes(b""), ProbeOutcome::NotThread);

        // Valid HDLC+Spinel but wrong major version or missing RCP_API_VERSION cap.
        let wrong_ver = build_probe_reply_frames(3, 0, &[SPINEL_CAP_RCP_API_VERSION]);
        assert_eq!(classify_probe_bytes(&wrong_ver), ProbeOutcome::NotThread);
        let no_cap = build_probe_reply_frames(4, 3, &[1, 2]);
        assert_eq!(classify_probe_bytes(&no_cap), ProbeOutcome::NotThread);
    }

    #[test]
    fn acceptance_generated_defaults_file_contains_spinel_460800() {
        let text = generate_defaults_file("/dev/ttyACM0", "eth0");
        assert!(
            text.contains("spinel+hdlc+uart:///dev/ttyACM0?uart-baudrate=460800"),
            "unexpected defaults file:\n{text}"
        );
    }

    #[test]
    fn existing_border_router_blocks_second_otbr_and_names_vendor() {
        let scan = LanScan {
            thread_networks: vec![ThreadNetwork {
                xp: "112233".into(),
                network_name: "HomeThread".into(),
                border_routers: vec![BorderRouter {
                    vendor: "Apple Inc.".into(),
                    network_name: "HomeThread".into(),
                    xp: "112233".into(),
                    omr_prefix: None,
                    host: "apple-tv.local.".into(),
                    fullname: "Apple TV._meshcop._udp.local.".into(),
                }],
            }],
            ..LanScan::default()
        };
        let rcp = vec![RcpCandidate {
            port: "/dev/ttyACM0".into(),
            product: "Home Assistant Connect ZBT-1".into(),
            vid: 0x10C4,
            pid: 0xEA60,
            model: RcpModel::ConnectZbt1,
        }];
        let d = decide_otbr(TargetOs::Linux, &scan, &rcp, true, true, false, "eth0");
        match d {
            OtbrDecision::ExistingBorderRouter { reason, .. } => {
                assert!(reason.contains("Apple"));
                assert!(reason.contains("cannot import"));
            }
            other => panic!("expected ExistingBorderRouter, got {other:?}"),
        }
    }

    #[test]
    fn per_os_otbr_paths_linux_macos_windows_and_dongle_suggestion() {
        let empty = LanScan::default();
        let rcp = vec![RcpCandidate {
            port: "/dev/ttyACM0".into(),
            product: "Home Assistant Connect ZBT-1".into(),
            vid: 0x10C4,
            pid: 0xEA60,
            model: RcpModel::ConnectZbt1,
        }];

        // Linux and macOS: point at the upstream guide while the service is missing.
        for (os, service) in [
            (TargetOs::Linux, "otbr-agent.service"),
            (TargetOs::MacOs, "org.openthread.otbr-agent"),
        ] {
            match decide_otbr(os, &empty, &rcp, false, false, false, "wlan0") {
                OtbrDecision::InstallGuide { summary, guide_url } => {
                    assert!(summary.contains(service), "{summary}");
                    assert!(summary.contains("is not installed"), "{summary}");
                    assert_eq!(
                        guide_url,
                        "https://openthread.io/guides/border-router/build-native"
                    );
                }
                other => panic!("expected the install guide, got {other:?}"),
            }
        }
        let linux_ready = decide_otbr(TargetOs::Linux, &empty, &rcp, false, true, false, "wlan0");
        assert!(matches!(linux_ready, OtbrDecision::LinuxStart { .. }));

        // macOS: LaunchDaemon offer when ready.
        let mac = decide_otbr(TargetOs::MacOs, &empty, &rcp, false, false, true, "en0");
        assert!(matches!(mac, OtbrDecision::MacOsLaunchDaemon { .. }));

        // Windows: leads with existing Google/Apple BR, lists WSL2 and Raspberry Pi.
        let win = decide_otbr(TargetOs::Windows, &empty, &rcp, false, false, false, "");
        match win {
            OtbrDecision::WindowsUnsupported { message, options } => {
                assert!(message.starts_with("Use your existing Google or Apple border router"));
                assert!(message.contains("WSL2"));
                assert!(message.contains("Raspberry Pi"));
                assert_eq!(options.len(), 3);
                assert!(options.iter().any(|o| o.contains("Thread USB adapter")));
                assert!(options.iter().all(|o| !o.contains("RCP")));
            }
            other => panic!("expected WindowsUnsupported, got {other:?}"),
        }

        // Thread devices with no radio -> suggest dongle.
        let suggest = decide_otbr(TargetOs::Linux, &empty, &[], true, false, false, "eth0");
        match suggest {
            OtbrDecision::SuggestDongle {
                message,
                recommendations,
            } => {
                assert!(message.contains("Thread USB adapter"));
                assert!(!message.contains("RCP"));
                assert!(recommendations.iter().any(|d| d.name.contains("ZBT-2")));
                assert!(recommendations.iter().any(|d| d.name.contains("ZBT-1")));
                assert!(recommendations.iter().all(|d| !d.note.contains("RCP")));
            }
            other => panic!("expected SuggestDongle, got {other:?}"),
        }
    }

    #[test]
    fn os_usb_parsers_extract_expected_fields() {
        let linux = parse_linux_usb_entries(&[(
            "ttyACM0",
            "10c4",
            "ea60",
            "Home Assistant Connect ZBT-1",
            None,
        )]);
        assert_eq!(filter_rcp_candidates(&linux).len(), 1);

        let win_sample = "\
Instance ID:                USB\\VID_10C4&PID_EA60\\0001
Device Description:         Home Assistant Connect ZBT-1 (COM5)

Instance ID:                USB\\VID_10C4&PID_EA60\\0002
Device Description:         CP2102 USB to UART Bridge Controller (COM6)
";
        let win_devs = parse_windows_pnp_lines(win_sample);
        assert_eq!(win_devs.len(), 2);
        let win_rcp = filter_rcp_candidates(&win_devs);
        assert_eq!(win_rcp.len(), 1);
        assert_eq!(win_rcp[0].port, "COM5");
    }

    #[test]
    fn default_spinel_baudrate_and_macos_iossiospeed_match_460800() {
        assert_eq!(OTBR_DEFAULT_BAUDRATE, 460_800);
        assert!(generate_defaults_file("/dev/cu.usbmodem1", "en0").contains("uart-baudrate=460800"));
        assert_eq!(macos_iossiospeed(8), 0x8008_5402);
    }

    #[test]
    fn rejects_injection_and_traversal_in_defaults_file() {
        assert!(valid_infra_if("eth0"));
        assert!(valid_infra_if("enp3s0"));
        assert!(!valid_infra_if("eth0\" ; id #"));
        assert!(!valid_infra_if("eth0\nEVIL=1"));
        assert!(!valid_infra_if("-bad"));
        assert!(valid_device_path("/dev/ttyACM0"));
        assert!(!valid_device_path("/dev/../etc/passwd"));
        assert!(!valid_device_path("/dev/ttyACM0\";id;\""));
        assert!(!valid_device_path("/tmp/ttyACM0"));
        assert!(try_generate_defaults_file("/dev/ttyACM0\";id;\"", "eth0").is_err());
        assert!(try_generate_defaults_file("/dev/ttyACM0", "eth0 && id").is_err());
        let safe = generate_defaults_file("/dev/ttyACM0\";id;\"", "eth0");
        assert!(!safe.contains("id;"));
        assert!(!safe.contains("OTBR_AGENT_OPTS"));
    }
}
