//! Fleet share join address: pick the real LAN adapter, format Copy text,
//! advertise/discover shares over mDNS, and name join failures clearly.
//!
//! Pure pick/classify helpers take adapter lists so tests assert literals.
//! Live enumeration uses `if-addrs` plus the default-route UDP trick. mDNS
//! publish is only while a share is active.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mdns_sd::{instance_name_unescaped, ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};

use crate::pair::{hub_pair_url, lan_rank};

/// DNS-SD type for an active Fleet share (≤15-byte service label).
pub const SHARE_SERVICE: &str = "_nyx-hub._tcp.local.";

/// Hint when Windows network privacy may be blocking inbound joins.
pub const NETWORK_PRIVACY_HINT: &str =
    "If that computer's network privacy is set to Public, Windows may be blocking the connection.";

/// One local adapter as the picker sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetIface {
    pub name: String,
    pub ip: String,
    pub has_gateway: bool,
}

/// A VPN / overlay address listed under Other networks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherNetwork {
    pub label: String,
    pub address: String,
}

/// Primary join address IP plus optional overlays.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LanPick {
    pub primary_ip: Option<String>,
    pub others: Vec<(String, String)>,
}

/// A nearby share found on the LAN.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NearbyShare {
    pub name: String,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
}

/// Windows (or host) network privacy category for join errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkPrivacy {
    Public,
    Private,
    Unknown,
}

/// Copy payload: address, space, code.
pub fn share_copy_text(address: &str, code: &str) -> String {
    format!("{address} {code}")
}

/// Unreachable join error: always names the tried address; Public adds the hint.
pub fn join_unreachable(address: &str, privacy: NetworkPrivacy) -> String {
    let mut msg =
        format!("Couldn't reach {address}. Check the address shown on the other computer.");
    if privacy == NetworkPrivacy::Public {
        msg.push(' ');
        msg.push_str(NETWORK_PRIVACY_HINT);
    }
    msg
}

/// Skip virtual / Hyper-V / WSL / Docker / Bluetooth adapters.
pub fn is_hidden_adapter(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("vethernet")
        || n.contains("hyper-v")
        || n.contains("hyperv")
        || n.contains("wsl")
        || n.contains("docker")
        || n.starts_with("veth")
        || n.starts_with("br-")
        || n.starts_with("virbr")
        || n.contains("bluetooth")
        || n.starts_with("bth")
        || n.contains("vmware")
        || n.contains("virtualbox")
        || n.contains("vbox")
        || n.starts_with("tap-")
}

/// Tailscale / WireGuard / CGNAT overlay → Other networks.
pub fn is_other_network(name: &str, ip: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    if n.contains("tailscale") {
        return Some("Tailscale");
    }
    if n.contains("cloudflare") || n == "warp" || n.contains("cf-warp") || n.contains("warp ") {
        return Some("Cloudflare WARP");
    }
    if n.contains("wireguard") || n.starts_with("wg") {
        return Some("WireGuard");
    }
    if let Ok(v4) = ip.parse::<Ipv4Addr>() {
        let o = v4.octets();
        // 100.64.0.0/10 carrier-grade NAT / Tailscale
        if o[0] == 100 && (64..=127).contains(&o[1]) {
            return Some("Tailscale");
        }
    }
    if n.starts_with("tun") || n.contains(" vpn") || n.ends_with("vpn") {
        return Some("VPN");
    }
    None
}

/// Pick the real LAN (gateway first) and list overlays under Other networks.
pub fn pick_share_addresses(ifaces: &[NetIface]) -> LanPick {
    let mut primary: Option<(u8, bool, String)> = None; // rank, has_gateway, ip
    let mut others: Vec<(String, String)> = Vec::new();

    for iface in ifaces {
        if is_hidden_adapter(&iface.name) {
            continue;
        }
        let Ok(ip) = iface.ip.parse::<Ipv4Addr>() else {
            continue;
        };
        if ip.is_loopback() || ip.is_unspecified() || ip.is_link_local() || ip.is_multicast() {
            continue;
        }
        if let Some(label) = is_other_network(&iface.name, &iface.ip) {
            if !others.iter().any(|(_, a)| a == &iface.ip) {
                others.push((label.to_string(), iface.ip.clone()));
            }
            continue;
        }
        let Some(rank) = lan_rank(ip) else {
            continue;
        };
        let better = match &primary {
            None => true,
            Some((r, gw, _)) => match (iface.has_gateway, *gw) {
                (true, false) => true,
                (false, true) => false,
                _ => rank < *r,
            },
        };
        if better {
            primary = Some((rank, iface.has_gateway, iface.ip.clone()));
        }
    }

    LanPick {
        primary_ip: primary.map(|(_, _, ip)| ip),
        others,
    }
}

/// Live adapters with the default-route IP marked `has_gateway`.
pub fn live_ifaces() -> Vec<NetIface> {
    let gateway_ip = default_route_ip().map(|ip| ip.to_string());
    read_ifaces(gateway_ip)
}

/// Live adapters inspected passively via OS interface enumeration, with zero
/// UDP socket probes (`default_route_ip` is not called).
pub fn live_ifaces_passive() -> Vec<NetIface> {
    read_ifaces(None)
}

fn read_ifaces(gateway_ip: Option<String>) -> Vec<NetIface> {
    let Ok(list) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in list {
        let IpAddr::V4(v4) = iface.ip() else {
            continue;
        };
        let ip = v4.to_string();
        out.push(NetIface {
            has_gateway: gateway_ip.as_ref() == Some(&ip),
            name: iface.name,
            ip,
        });
    }
    out
}

/// This computer's preferred share LAN IP, if any.
pub fn live_primary_ip() -> Option<String> {
    pick_share_addresses(&live_ifaces()).primary_ip
}

/// Full share view addresses for the Devices page.
pub fn share_addresses(port: u16) -> (String, Vec<OtherNetwork>) {
    let pick = pick_share_addresses(&live_ifaces());
    let primary = hub_pair_url(port, pick.primary_ip.as_deref());
    let others = pick
        .others
        .into_iter()
        .map(|(label, ip)| OtherNetwork {
            label,
            address: hub_pair_url(port, Some(&ip)),
        })
        .collect();
    (primary, others)
}

fn default_route_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// `app.json` opt-in key controlling whether LAN-facing servers bind non-loopback (`0.0.0.0`).
/// Defaults to `false` so a fresh install only binds `127.0.0.1` and never triggers OS firewall prompts.
pub const LAN_ALLOW_KEY: &str = "allowLanListeners";

/// Returns whether non-loopback LAN listener binds are explicitly enabled in `app.json`.
pub fn lan_bind_allowed(config_dir: &std::path::Path) -> bool {
    crate::app_json::bool_or(config_dir, LAN_ALLOW_KEY, false)
}

/// Persists the explicit Settings opt-in for non-loopback LAN listener binds in `app.json`.
pub fn set_lan_bind_allowed(config_dir: &std::path::Path, allow: bool) -> Result<(), String> {
    crate::app_json::patch(
        config_dir,
        &[(LAN_ALLOW_KEY, serde_json::Value::Bool(allow))],
    )
}

/// Returns `Ipv4Addr::LOCALHOST` (`127.0.0.1`) by default, or `Ipv4Addr::UNSPECIFIED` (`0.0.0.0`)
/// only when [`lan_bind_allowed`] is enabled in `config_dir`.
pub fn bind_ip_for(config_dir: &std::path::Path) -> IpAddr {
    if lan_bind_allowed(config_dir) {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }
}

/// Host network privacy for join errors. Windows reads NLM; others are Unknown.
pub fn host_network_privacy() -> NetworkPrivacy {
    #[cfg(windows)]
    {
        windows_privacy::read().unwrap_or(NetworkPrivacy::Unknown)
    }
    #[cfg(not(windows))]
    {
        NetworkPrivacy::Unknown
    }
}

#[cfg(windows)]
mod windows_privacy {
    use super::NetworkPrivacy;
    use windows::Win32::Networking::NetworkListManager::{
        IEnumNetworks, INetwork, INetworkListManager, NetworkListManager,
        NLM_ENUM_NETWORK_CONNECTED, NLM_NETWORK_CATEGORY_PRIVATE, NLM_NETWORK_CATEGORY_PUBLIC,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };

    pub fn read() -> Option<NetworkPrivacy> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let nlm: INetworkListManager =
                CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok()?;
            let enums: IEnumNetworks = nlm.GetNetworks(NLM_ENUM_NETWORK_CONNECTED).ok()?;
            // Prefer Public if any connected network is Public; else Private when any is.
            let mut saw_private = false;
            loop {
                let mut nets: [Option<INetwork>; 1] = [None];
                let mut fetched = 0u32;
                if enums.Next(&mut nets, Some(&mut fetched)).is_err() || fetched == 0 {
                    break;
                }
                let Some(net) = nets[0].take() else {
                    break;
                };
                let cat = net.GetCategory().ok()?;
                if cat == NLM_NETWORK_CATEGORY_PUBLIC {
                    return Some(NetworkPrivacy::Public);
                }
                if cat == NLM_NETWORK_CATEGORY_PRIVATE {
                    saw_private = true;
                }
            }
            if saw_private {
                Some(NetworkPrivacy::Private)
            } else {
                Some(NetworkPrivacy::Unknown)
            }
        }
    }
}

/// Process-wide registration count for tests (and live advertise).
static REG_COUNT: AtomicUsize = AtomicUsize::new(0);

/// How many share advertisements are live in this process.
pub fn registration_count() -> usize {
    REG_COUNT.load(Ordering::SeqCst)
}

struct LiveAdv {
    daemon: ServiceDaemon,
    fullname: String,
}

static LIVE: Mutex<Option<LiveAdv>> = Mutex::new(None);

/// Start advertising this share. Idempotent: replaces any prior registration.
pub fn advertise_share(name: &str, ip: &str, port: u16) -> Result<(), String> {
    advertise_share_with_identity(name, ip, port, None, None)
}

/// Start advertising this share with stable node identity TXT records (`id`, `pk`)
/// so paired peers can re-find this computer by identity across IP changes.
pub fn advertise_share_with_identity(
    name: &str,
    ip: &str,
    port: u16,
    device_id: Option<&str>,
    key_fingerprint: Option<&str>,
) -> Result<(), String> {
    stop_advertise();
    let host = format!("{ip}.local.");
    let instance = sanitize_instance(name);
    let mut props: Vec<(&str, &str)> = vec![("v", "1")];
    if let Some(id) = device_id.map(str::trim).filter(|s| !s.is_empty()) {
        props.push(("id", id));
    }
    if let Some(pk) = key_fingerprint.map(str::trim).filter(|s| !s.is_empty()) {
        props.push(("pk", pk));
    }
    let info = ServiceInfo::new(SHARE_SERVICE, &instance, &host, ip, port, props.as_slice())
        .map_err(|e| e.to_string())?;
    let fullname = info.get_fullname().to_string();
    let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
    daemon.register(info).map_err(|e| e.to_string())?;
    REG_COUNT.fetch_add(1, Ordering::SeqCst);
    *LIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(LiveAdv { daemon, fullname });
    Ok(())
}

/// Mock advertise for tests: bumps the registration count without mDNS.
pub fn mock_advertise() {
    REG_COUNT.fetch_add(1, Ordering::SeqCst);
}

/// Stop advertising. Safe when nothing is registered.
pub fn stop_advertise() {
    let prev = LIVE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(live) = prev {
        let _ = live.daemon.unregister(&live.fullname);
        let _ = live.daemon.shutdown();
        REG_COUNT.fetch_sub(1, Ordering::SeqCst);
    } else if REG_COUNT.load(Ordering::SeqCst) > 0 {
        // mock_advertise path
        REG_COUNT.fetch_sub(1, Ordering::SeqCst);
    }
}

fn sanitize_instance(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "Computer".into()
    } else {
        trimmed.chars().take(63).collect()
    }
}

/// Browse for nearby shares for up to `window`.
pub fn browse_nearby(window: Duration) -> Result<Vec<NearbyShare>, String> {
    let mdns = ServiceDaemon::new().map_err(|e| e.to_string())?;
    let rx = mdns.browse(SHARE_SERVICE).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + window;
    let mut found: Vec<NearbyShare> = Vec::new();
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        let wait = left.min(Duration::from_millis(200));
        match rx.recv_timeout(wait) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let name = instance_name_unescaped(info.get_fullname());
                let port = info.get_port();
                let ip = info
                    .get_addresses_v4()
                    .into_iter()
                    .next()
                    .map(|a| a.to_string());
                if let Some(ip) = ip {
                    let address = hub_pair_url(port, Some(&ip));
                    let props = info.get_properties();
                    let device_id = props
                        .get_property_val_str("id")
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let key_fingerprint = props
                        .get_property_val_str("pk")
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if !found.iter().any(|s| s.address == address) {
                        found.push(NearbyShare {
                            name,
                            address,
                            device_id,
                            key_fingerprint,
                            transport: None,
                        });
                    }
                }
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    let _ = mdns.stop_browse(SHARE_SERVICE);
    let _ = mdns.shutdown();
    Ok(found)
}

/// Build a nearby row from resolved pieces (tests + mock join list).
pub fn nearby_from(name: &str, ip: &str, port: u16) -> NearbyShare {
    NearbyShare {
        name: name.to_string(),
        address: hub_pair_url(port, Some(ip)),
        device_id: None,
        key_fingerprint: None,
        transport: None,
    }
}

/// Build a remote nearby share row (e.g. Tailscale MagicDNS or 100.x Nyx peer).
pub fn nearby_remote(name: &str, address: &str, transport: &str) -> NearbyShare {
    NearbyShare {
        name: name.to_string(),
        address: address.to_string(),
        device_id: None,
        key_fingerprint: None,
        transport: Some(transport.to_string()),
    }
}

/// Build a nearby row carrying identity TXT properties (for resolution tests).
pub fn nearby_with_identity(
    name: &str,
    ip: &str,
    port: u16,
    device_id: Option<&str>,
    key_fingerprint: Option<&str>,
) -> NearbyShare {
    NearbyShare {
        name: name.to_string(),
        address: hub_pair_url(port, Some(ip)),
        device_id: device_id.map(str::to_string),
        key_fingerprint: key_fingerprint.map(str::to_string),
        transport: None,
    }
}

/// Deterministic fingerprint of active non-loopback network adapters so IP or
/// interface changes trigger immediate mDNS re-publish and peer reconnect.
pub fn network_fingerprint(ifaces: &[NetIface]) -> String {
    let mut rows: Vec<String> = ifaces
        .iter()
        .filter(|iface| !is_hidden_adapter(&iface.name))
        .filter(|iface| {
            iface
                .ip
                .parse::<Ipv4Addr>()
                .is_ok_and(|ip| !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local())
        })
        .map(|iface| {
            format!(
                "{}={}:{}",
                iface.name,
                iface.ip,
                u8::from(iface.has_gateway)
            )
        })
        .collect();
    rows.sort();
    rows.dedup();
    rows.join("|")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ethernet_with_gateway_beats_tailscale_and_hides_vethernet() {
        let ifaces = [
            NetIface {
                name: "Ethernet".into(),
                ip: "192.168.1.98".into(),
                has_gateway: true,
            },
            NetIface {
                name: "Tailscale".into(),
                ip: "100.104.28.72".into(),
                has_gateway: false,
            },
            NetIface {
                name: "vEthernet".into(),
                ip: "172.17.0.1".into(),
                has_gateway: false,
            },
        ];
        let pick = pick_share_addresses(&ifaces);
        assert_eq!(pick.primary_ip.as_deref(), Some("192.168.1.98"));
        assert_eq!(
            pick.others,
            vec![("Tailscale".into(), "100.104.28.72".into())]
        );
        assert!(
            !pick.others.iter().any(|(_, ip)| ip == "172.17.0.1"),
            "vEthernet must stay hidden"
        );
    }

    #[test]
    fn cloudflare_warp_adapter_shows_in_other_networks_while_lan_stays_primary() {
        let ifaces = [
            NetIface {
                name: "Wi-Fi".into(),
                ip: "192.168.1.50".into(),
                has_gateway: true,
            },
            NetIface {
                name: "CloudflareWARP".into(),
                ip: "172.16.0.2".into(),
                has_gateway: false,
            },
        ];
        let pick = pick_share_addresses(&ifaces);
        assert_eq!(pick.primary_ip.as_deref(), Some("192.168.1.50"));
        assert_eq!(
            pick.others,
            vec![("Cloudflare WARP".into(), "172.16.0.2".into())]
        );
    }

    #[test]
    fn copy_gives_address_space_code() {
        assert_eq!(
            share_copy_text("https://192.168.1.98:18766", "NLB-ZKU"),
            "https://192.168.1.98:18766 NLB-ZKU"
        );
    }

    #[test]
    fn mock_mdns_share_fills_join_address() {
        let nearby = nearby_from("Beast", "192.168.1.98", 18766);
        assert_eq!(nearby.name, "Beast");
        assert_eq!(nearby.address, "https://192.168.1.98:18766");
    }

    #[test]
    fn failed_join_names_the_tried_address() {
        let err = join_unreachable("192.168.1.20:18766", NetworkPrivacy::Unknown);
        assert!(err.contains("192.168.1.20:18766"), "{err}");
        assert!(!err.contains(NETWORK_PRIVACY_HINT), "{err}");
    }

    #[test]
    fn public_profile_adds_privacy_hint_private_does_not() {
        let public = join_unreachable("192.168.1.20:18766", NetworkPrivacy::Public);
        assert!(public.contains("192.168.1.20:18766"), "{public}");
        assert!(public.contains(NETWORK_PRIVACY_HINT), "{public}");
        let private = join_unreachable("192.168.1.20:18766", NetworkPrivacy::Private);
        assert!(private.contains("192.168.1.20:18766"), "{private}");
        assert!(!private.contains(NETWORK_PRIVACY_HINT), "{private}");
    }

    #[test]
    fn advertising_stops_when_sharing_stops() {
        assert_eq!(registration_count(), 0);
        mock_advertise();
        assert_eq!(registration_count(), 1);
        stop_advertise();
        assert_eq!(registration_count(), 0);
    }

    #[test]
    fn network_fingerprint_changes_on_ip_change_and_ignores_hidden_adapters() {
        let base = [
            NetIface {
                name: "Wi-Fi".into(),
                ip: "192.168.1.50".into(),
                has_gateway: true,
            },
            NetIface {
                name: "vEthernet (WSL)".into(),
                ip: "172.24.0.1".into(),
                has_gateway: false,
            },
        ];
        let moved = [
            NetIface {
                name: "Wi-Fi".into(),
                ip: "10.0.0.42".into(),
                has_gateway: true,
            },
            NetIface {
                name: "Tailscale".into(),
                ip: "100.104.28.72".into(),
                has_gateway: false,
            },
        ];
        assert_eq!(network_fingerprint(&base), "Wi-Fi=192.168.1.50:1");
        assert_eq!(
            network_fingerprint(&moved),
            "Tailscale=100.104.28.72:0|Wi-Fi=10.0.0.42:1"
        );
        assert_ne!(network_fingerprint(&base), network_fingerprint(&moved));
    }

    #[test]
    fn lan_listeners_default_to_loopback_and_toggle_cleanly() {
        let dir = std::env::temp_dir().join(format!("nyx-lan-optin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert!(!lan_bind_allowed(&dir));
        assert_eq!(bind_ip_for(&dir), IpAddr::V4(Ipv4Addr::LOCALHOST));

        set_lan_bind_allowed(&dir, true).unwrap();
        assert!(lan_bind_allowed(&dir));
        assert_eq!(bind_ip_for(&dir), IpAddr::V4(Ipv4Addr::UNSPECIFIED));

        set_lan_bind_allowed(&dir, false).unwrap();
        assert!(!lan_bind_allowed(&dir));
        assert_eq!(bind_ip_for(&dir), IpAddr::V4(Ipv4Addr::LOCALHOST));

        for iface in live_ifaces_passive() {
            assert!(!iface.has_gateway);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
