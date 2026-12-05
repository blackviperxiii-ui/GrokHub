//! Read-only Matter / Thread LAN scan and Thread reachability doctor.
//!
//! The scan browses `_matter._tcp`, `_matterc._udp`, and `_meshcop._udp` with
//! `mdns-sd` for a fixed window. It never registers or publishes. The doctor
//! reports whether each border router's OMR prefix is routed and, on Linux,
//! whether `accept_ra` / `accept_ra_rt_info_max_plen` need fixing. It suggests
//! values only; it never writes sysctls or routes.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, instance_name_unescaped};

/// Default browse window for a live LAN scan.
pub const DEFAULT_SCAN_WINDOW: Duration = Duration::from_secs(3);

const MATTER_TCP: &str = "_matter._tcp.local.";
const MATTERC_UDP: &str = "_matterc._udp.local.";
const MESHCOP_UDP: &str = "_meshcop._udp.local.";

/// Finding: Linux drops Thread RIOs when max plen is below 64.
pub const FINDING_RIO_PLEN_TOO_SMALL: &str = "rio_plen_too_small";
/// Finding: with IPv6 forwarding on, Linux needs `accept_ra=2`.
pub const FINDING_ACCEPT_RA_NEEDS_2: &str = "accept_ra_needs_2";

/// Suggested `accept_ra_rt_info_max_plen` when the current value is too small.
pub const SUGGEST_RIO_PLEN: &str = "64";

/// One Matter operational node from a `_matter._tcp` instance name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterNode {
    /// Compressed fabric id (hex, no `0x`).
    pub fabric_id: String,
    /// Node id.
    pub node_id: u64,
}

/// TXT fields from a `_meshcop._udp` border router advertisement.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MeshcopTxt {
    pub vendor: Option<String>,
    pub network_name: Option<String>,
    pub xp: Option<String>,
    pub omr_prefix: Option<String>,
    pub model: Option<String>,
}

/// One Thread border router seen on the LAN.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BorderRouter {
    pub vendor: String,
    pub network_name: String,
    pub xp: String,
    pub omr_prefix: Option<String>,
    pub host: String,
    pub fullname: String,
}

/// Border routers that share an extended PAN id (`xp`) form one network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadNetwork {
    pub xp: String,
    pub network_name: String,
    pub border_routers: Vec<BorderRouter>,
}

/// A commissionable Matter device (`_matterc._udp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommissionableDevice {
    pub instance: String,
    pub host: String,
    pub fullname: String,
    pub commissioning_mode: Option<String>,
    pub device_name: Option<String>,
}

/// Result of a read-only LAN browse.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LanScan {
    pub matter_nodes: Vec<MatterNode>,
    pub commissionable: Vec<CommissionableDevice>,
    pub thread_networks: Vec<ThreadNetwork>,
}

/// One doctor finding with an optional suggested value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub suggest: Option<String>,
}

/// Linux sysctl snapshot the doctor reads (never writes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinuxSysctls {
    pub accept_ra: i32,
    pub accept_ra_rt_info_max_plen: i32,
    pub forwarding: i32,
}

/// Per-border-router reachability row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BorderRouterReachability {
    pub border_router: BorderRouter,
    pub routed: bool,
}

/// Full Thread reachability report.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DoctorReport {
    pub border_routers: Vec<BorderRouterReachability>,
    pub findings: Vec<Finding>,
}

/// Parse a Matter operational instance: `<CompressedFabricId>-<NodeId>`.
///
/// Accepts a bare instance or a full DNS-SD name
/// (`…._matter._tcp.local.`).
pub fn parse_matter_instance(raw: &str) -> Result<MatterNode, String> {
    let instance = matter_instance_label(raw);
    let (fabric_hex, node_hex) = instance.split_once('-').ok_or_else(|| {
        format!("matter instance needs FabricId-NodeId (got {raw:?})")
    })?;
    if fabric_hex.is_empty() || node_hex.is_empty() {
        return Err(format!(
            "matter instance needs non-empty FabricId and NodeId (got {raw:?})"
        ));
    }
    if !fabric_hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("matter fabric id is not hex: {fabric_hex:?}"));
    }
    if !node_hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("matter node id is not hex: {node_hex:?}"));
    }
    let node_id = u64::from_str_radix(node_hex, 16)
        .map_err(|e| format!("matter node id parse failed: {e}"))?;
    Ok(MatterNode {
        fabric_id: fabric_hex.to_ascii_uppercase(),
        node_id,
    })
}

fn matter_instance_label(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.contains("._") {
        instance_name_unescaped(if raw.ends_with('.') {
            raw
        } else {
            // instance_name_unescaped tolerates missing trailing dot.
            raw
        })
    } else {
        trimmed.to_string()
    }
}

/// Read Meshcop TXT keys (`vn`, `nn`, `xp`, `omr`, `mn`).
pub fn meshcop_from_txt<'a, I>(pairs: I) -> MeshcopTxt
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut out = MeshcopTxt::default();
    for (key, val) in pairs {
        match key.to_ascii_lowercase().as_str() {
            "vn" => out.vendor = Some(val.to_string()),
            "nn" => out.network_name = Some(val.to_string()),
            "xp" => out.xp = Some(val.to_string()),
            "omr" => out.omr_prefix = Some(val.to_string()),
            "mn" => out.model = Some(val.to_string()),
            _ => {}
        }
    }
    out
}

/// Group border routers that share `xp` into one Thread network each.
pub fn group_thread_networks(routers: Vec<BorderRouter>) -> Vec<ThreadNetwork> {
    let mut by_xp: BTreeMap<String, ThreadNetwork> = BTreeMap::new();
    for br in routers {
        let entry = by_xp.entry(br.xp.clone()).or_insert_with(|| ThreadNetwork {
            xp: br.xp.clone(),
            network_name: br.network_name.clone(),
            border_routers: Vec::new(),
        });
        if entry.network_name.is_empty() && !br.network_name.is_empty() {
            entry.network_name = br.network_name.clone();
        }
        entry.border_routers.push(br);
    }
    by_xp.into_values().collect()
}

/// Linux sysctl findings. Suggests fixes; never changes settings.
pub fn linux_sysctl_findings(sys: LinuxSysctls) -> Vec<Finding> {
    let mut findings = Vec::new();
    if sys.accept_ra_rt_info_max_plen < 64 {
        findings.push(Finding {
            code: FINDING_RIO_PLEN_TOO_SMALL.to_string(),
            suggest: Some(SUGGEST_RIO_PLEN.to_string()),
        });
    }
    if sys.forwarding == 1 && sys.accept_ra == 1 {
        findings.push(Finding {
            code: FINDING_ACCEPT_RA_NEEDS_2.to_string(),
            suggest: Some("2".to_string()),
        });
    }
    findings
}

/// Whether `prefix` appears as a learned IPv6 route in OS route-table text.
///
/// Accepts samples from `route print -6` (Windows), `ip -6 route` (Linux),
/// and `netstat -rn -f inet6` (macOS).
pub fn prefix_routed(route_table: &str, prefix: &str) -> bool {
    let want = normalize_prefix(prefix);
    for line in route_table.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('=') {
            continue;
        }
        for token in line.split_whitespace() {
            if normalize_prefix(token) == want {
                return true;
            }
        }
    }
    false
}

fn normalize_prefix(raw: &str) -> String {
    let s = raw.trim().trim_matches(|c| c == ',' || c == ';');
    // Collapse uppercase hex; keep the slash length.
    s.to_ascii_lowercase()
}

/// Build a doctor report from discovered networks, a route-table dump, and
/// optional Linux sysctls.
pub fn diagnose(
    networks: &[ThreadNetwork],
    route_table: &str,
    linux: Option<LinuxSysctls>,
) -> DoctorReport {
    let mut border_routers = Vec::new();
    for net in networks {
        for br in &net.border_routers {
            let routed = br
                .omr_prefix
                .as_deref()
                .map(|p| prefix_routed(route_table, p))
                .unwrap_or(false);
            border_routers.push(BorderRouterReachability {
                border_router: br.clone(),
                routed,
            });
        }
    }
    let findings = linux.map(linux_sysctl_findings).unwrap_or_default();
    DoctorReport {
        border_routers,
        findings,
    }
}

/// Read-only mDNS browse for Matter fabrics, commissionable devices, and
/// Thread border routers. Publishes nothing. Stops after `window`.
pub fn scan(window: Duration) -> Result<LanScan, String> {
    let mdns = ServiceDaemon::new().map_err(|e| e.to_string())?;
    let matter_rx = mdns.browse(MATTER_TCP).map_err(|e| e.to_string())?;
    let matterc_rx = mdns.browse(MATTERC_UDP).map_err(|e| e.to_string())?;
    let meshcop_rx = mdns.browse(MESHCOP_UDP).map_err(|e| e.to_string())?;

    let mut matter_nodes = Vec::new();
    let mut commissionable = Vec::new();
    let mut routers = Vec::new();

    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        let mut progressed = false;
        progressed |= drain_matter(&matter_rx, &mut matter_nodes);
        progressed |= drain_matterc(&matterc_rx, &mut commissionable);
        progressed |= drain_meshcop(&meshcop_rx, &mut routers);
        if !progressed {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    let _ = mdns.stop_browse(MATTER_TCP);
    let _ = mdns.stop_browse(MATTERC_UDP);
    let _ = mdns.stop_browse(MESHCOP_UDP);
    let _ = mdns.shutdown();

    matter_nodes.sort_by(|a, b| (&a.fabric_id, a.node_id).cmp(&(&b.fabric_id, b.node_id)));
    matter_nodes.dedup();

    Ok(LanScan {
        matter_nodes,
        commissionable,
        thread_networks: group_thread_networks(routers),
    })
}

fn drain_matter(
    rx: &mdns_sd::Receiver<ServiceEvent>,
    out: &mut Vec<MatterNode>,
) -> bool {
    let mut any = false;
    while let Ok(event) = rx.try_recv() {
        any = true;
        if let ServiceEvent::ServiceResolved(info) = event {
            if let Ok(node) = parse_matter_instance(info.get_fullname()) {
                out.push(node);
            }
        }
    }
    any
}

fn drain_matterc(
    rx: &mdns_sd::Receiver<ServiceEvent>,
    out: &mut Vec<CommissionableDevice>,
) -> bool {
    let mut any = false;
    while let Ok(event) = rx.try_recv() {
        any = true;
        if let ServiceEvent::ServiceResolved(info) = event {
            out.push(CommissionableDevice {
                instance: instance_name_unescaped(info.get_fullname()),
                host: info.get_hostname().to_string(),
                fullname: info.get_fullname().to_string(),
                commissioning_mode: info.get_property_val_str("CM").map(str::to_string),
                device_name: info.get_property_val_str("DN").map(str::to_string),
            });
        }
    }
    any
}

fn drain_meshcop(
    rx: &mdns_sd::Receiver<ServiceEvent>,
    out: &mut Vec<BorderRouter>,
) -> bool {
    let mut any = false;
    while let Ok(event) = rx.try_recv() {
        any = true;
        if let ServiceEvent::ServiceResolved(info) = event {
            let pairs: Vec<(String, String)> = info
                .get_properties()
                .iter()
                .map(|p| (p.key().to_string(), p.val_str().to_string()))
                .collect();
            let txt = meshcop_from_txt(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            let Some(xp) = txt.xp.filter(|s| !s.is_empty()) else {
                continue;
            };
            out.push(BorderRouter {
                vendor: txt.vendor.unwrap_or_default(),
                network_name: txt.network_name.unwrap_or_default(),
                xp,
                omr_prefix: txt.omr_prefix,
                host: info.get_hostname().to_string(),
                fullname: info.get_fullname().to_string(),
            });
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acceptance_matter_tcp_instance_fabric_and_node() {
        let node = parse_matter_instance("2906C908D115D362-8FC7772401CD0696").unwrap();
        assert_eq!(node.fabric_id, "2906C908D115D362");
        assert_eq!(node.node_id, 0x8FC7772401CD0696);
    }

    #[test]
    fn acceptance_meshcop_txt_vendor_and_network() {
        let txt = meshcop_from_txt([("vn", "Apple Inc."), ("nn", "MyHome")]);
        assert_eq!(txt.vendor.as_deref(), Some("Apple Inc."));
        assert_eq!(txt.network_name.as_deref(), Some("MyHome"));
    }

    #[test]
    fn acceptance_two_brs_same_xp_one_network() {
        let routers = vec![
            BorderRouter {
                vendor: "Apple Inc.".into(),
                network_name: "MyHome".into(),
                xp: "aabbccddeeff0011".into(),
                omr_prefix: Some("fd12:3456::/64".into()),
                host: "homepod.local.".into(),
                fullname: "br1._meshcop._udp.local.".into(),
            },
            BorderRouter {
                vendor: "Apple Inc.".into(),
                network_name: "MyHome".into(),
                xp: "aabbccddeeff0011".into(),
                omr_prefix: Some("fd12:3456::/64".into()),
                host: "apple-tv.local.".into(),
                fullname: "br2._meshcop._udp.local.".into(),
            },
        ];
        let nets = group_thread_networks(routers);
        assert_eq!(nets.len(), 1);
        assert_eq!(nets[0].xp, "aabbccddeeff0011");
        assert_eq!(nets[0].border_routers.len(), 2);
        assert_eq!(nets[0].network_name, "MyHome");
    }

    #[test]
    fn acceptance_rio_plen_too_small() {
        let findings = linux_sysctl_findings(LinuxSysctls {
            accept_ra: 1,
            accept_ra_rt_info_max_plen: 0,
            forwarding: 0,
        });
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].code, "rio_plen_too_small");
        assert_eq!(findings[0].suggest.as_deref(), Some("64"));
    }

    #[test]
    fn acceptance_accept_ra_needs_2() {
        let findings = linux_sysctl_findings(LinuxSysctls {
            accept_ra: 1,
            accept_ra_rt_info_max_plen: 64,
            forwarding: 1,
        });
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].code, "accept_ra_needs_2");
    }

    #[test]
    #[allow(clippy::bool_assert_comparison)]
    fn acceptance_route_print_v6_prefix_routed() {
        let sample = "\
===========================================================================
Interface List
  1...........................Software Loopback Interface 1
===========================================================================
IPv6 Route Table
===========================================================================
Active Routes:
 If Metric Network Destination      Gateway
  1    331 ::1/128                  On-link
 12    256 fd12:3456::/64           fe80::1
 12    256 fe80::/64                On-link
===========================================================================
";
        assert_eq!(prefix_routed(sample, "fd12:3456::/64"), true);
    }

    #[test]
    fn matter_fullname_suffix_still_parses() {
        let node =
            parse_matter_instance("2906C908D115D362-8FC7772401CD0696._matter._tcp.local.")
                .unwrap();
        assert_eq!(node.fabric_id, "2906C908D115D362");
        assert_eq!(node.node_id, 0x8FC7772401CD0696);
    }

    #[test]
    #[allow(clippy::bool_assert_comparison)]
    fn diagnose_marks_omr_routed_from_table() {
        let nets = group_thread_networks(vec![BorderRouter {
            vendor: "OpenThread".into(),
            network_name: "OpenThreadDemo".into(),
            xp: "0011223344556677".into(),
            omr_prefix: Some("fd12:3456::/64".into()),
            host: "otbr.local.".into(),
            fullname: "otbr._meshcop._udp.local.".into(),
        }]);
        let report = diagnose(
            &nets,
            "fd12:3456::/64 via fe80::1 dev eth0 metric 1024\n",
            Some(LinuxSysctls {
                accept_ra: 1,
                accept_ra_rt_info_max_plen: 0,
                forwarding: 1,
            }),
        );
        assert_eq!(report.border_routers.len(), 1);
        assert_eq!(report.border_routers[0].routed, true);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.code == FINDING_RIO_PLEN_TOO_SMALL)
        );
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.code == FINDING_ACCEPT_RA_NEEDS_2)
        );
    }

    #[test]
    fn scan_symbols_exist_and_window_is_fixed() {
        // Compile-time pin: live scan is available; CI does not call it.
        assert_eq!(DEFAULT_SCAN_WINDOW, Duration::from_secs(3));
        let _ = scan as fn(Duration) -> Result<LanScan, String>;
    }
}
