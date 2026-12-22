//! Remote Fleet transport detection, settings, and hub-only tunnel config
//! for Tailscale, Cloudflare Zero Trust WARP, and Cloudflare Tunnel + Access.
//!
//! Pure parsers and config validators live here so unit tests verify detection,
//! hub-only tunnel ingress generation, Access challenge handling, and default
//! off settings with literal fixtures and zero live CLI/network side effects.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fleet_lan::{is_other_network, NetIface};
use crate::fleet_reconnect::{parse_tailscale_status_json, TailscalePeer};
use crate::state::write_private_synced;

/// Settings filename in `config_dir` (never holds tokens or secrets).
pub const REMOTE_FILE: &str = "fleet-remote.json";

/// Probes in flight at once when scanning a tailnet. Every online peer is
/// probed; this only bounds the threads and sockets one scan holds.
pub const MAX_PARALLEL_PROBES: usize = 8;

/// Official download/setup URLs shown only when neither tool is installed.
pub const TAILSCALE_DOWNLOAD_URL: &str = "https://tailscale.com/download";
pub const CLOUDFLARE_ZERO_TRUST_URL: &str = "https://one.dash.cloudflare.com/";

pub const NO_TOOLS_HINT: &str = "Neither Tailscale nor Cloudflare is installed. Local network sharing keeps working with no setup; to link computers away from home without opening router ports, install Tailscale or Cloudflare WARP/Tunnel with your own free account.";

/// User preferences for remote fleet links. Defaults keep local mDNS only.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFleetSettings {
    /// Optional opt-in toggle ("Connect away from home"). Defaults to `false`.
    #[serde(default)]
    pub away_from_home: bool,
    /// Optional user-owned Cloudflare Tunnel toggle for publishing only this hub.
    #[serde(default)]
    pub tunnel_enabled: bool,
    /// Normalized `https://<host>` on the user's own Cloudflare account (never secrets).
    #[serde(default)]
    pub tunnel_hostname: Option<String>,
}

pub fn remote_settings_path(config_dir: &Path) -> PathBuf {
    config_dir.join(REMOTE_FILE)
}

pub fn load_remote_settings(config_dir: &Path) -> RemoteFleetSettings {
    let Ok(raw) = std::fs::read_to_string(remote_settings_path(config_dir)) else {
        return RemoteFleetSettings::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_remote_settings(
    config_dir: &Path,
    settings: &RemoteFleetSettings,
) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    write_private_synced(&remote_settings_path(config_dir), json.as_bytes())
        .map_err(|e| e.to_string())
}

/// Detected Tailscale client + tailnet peer summary.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleClientStatus {
    pub installed: bool,
    pub running: bool,
    pub self_dns_name: Option<String>,
    pub self_ips: Vec<String>,
    pub online_peers: usize,
    #[serde(skip)]
    pub peers: Vec<TailscalePeer>,
}

/// Parse `tailscale status --json` stdout (`None` when CLI is absent/unreachable).
pub fn parse_tailscale_status(raw: Option<&str>) -> TailscaleClientStatus {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return TailscaleClientStatus::default();
    };
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        // Binary answered with non-JSON status text: installed, not running cleanly.
        return TailscaleClientStatus {
            installed: true,
            ..Default::default()
        };
    };
    let backend = val
        .get("BackendState")
        .and_then(Value::as_str)
        .unwrap_or("");
    let running = backend.eq_ignore_ascii_case("Running");
    let self_node = val.get("Self").unwrap_or(&Value::Null);
    let self_dns_name = self_node
        .get("DNSName")
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty());
    let self_ips = self_node
        .get("TailscaleIPs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let peers = parse_tailscale_status_json(text);
    let online_peers = peers.iter().filter(|p| p.online).count();
    TailscaleClientStatus {
        installed: true,
        running,
        self_dns_name,
        self_ips,
        online_peers,
        peers,
    }
}

/// Build MagicDNS-first + 100.x join-probe candidates for online tailnet peers.
pub fn tailscale_probe_targets(
    peers: &[TailscalePeer],
    port: u16,
) -> Vec<(TailscalePeer, Vec<String>)> {
    let mut out = Vec::new();
    for peer in peers.iter().filter(|p| p.online) {
        let mut addrs = Vec::new();
        if let Some(dns) = peer.dns_name.as_deref().filter(|s| !s.is_empty()) {
            addrs.push(format!("{dns}:{port}"));
        }
        for ip in &peer.ips {
            if let Ok(IpAddr::V4(v4)) = ip.parse::<IpAddr>() {
                let candidate = format!("{v4}:{port}");
                if !addrs.contains(&candidate) {
                    addrs.push(candidate);
                }
            }
        }
        if !addrs.is_empty() {
            out.push((peer.clone(), addrs));
        }
    }
    out
}

/// Run `probe` over every item with at most `width` in flight, keeping the
/// input order in the result. Each worker takes the next unclaimed item, so
/// one slow peer holds one slot, not the whole scan.
pub fn probe_bounded<T, R, F>(items: &[T], width: usize, probe: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..width.clamp(1, items.len().max(1)) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else {
                    break;
                };
                let out = probe(item);
                *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(out);
            });
        }
    });
    slots
        .into_iter()
        .filter_map(|slot| slot.into_inner().unwrap_or_else(|e| e.into_inner()))
        .collect()
}

/// Detected Cloudflare Zero Trust WARP client + private network adapter summary.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarpClientStatus {
    pub installed: bool,
    pub connected: bool,
    pub mode: Option<String>,
    pub organization: Option<String>,
    pub private_ips: Vec<String>,
}

/// Parse `warp-cli` status (JSON or human text) combined with local adapters.
pub fn parse_warp_status(raw: Option<&str>, ifaces: &[NetIface]) -> WarpClientStatus {
    let private_ips: Vec<String> = ifaces
        .iter()
        .filter(|i| is_other_network(&i.name, &i.ip) == Some("Cloudflare WARP"))
        .map(|i| i.ip.clone())
        .collect();
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return WarpClientStatus {
            installed: !private_ips.is_empty(),
            connected: !private_ips.is_empty(),
            mode: (!private_ips.is_empty()).then(|| "Zero Trust private network".into()),
            organization: None,
            private_ips,
        };
    };
    if let Ok(val) = serde_json::from_str::<Value>(text) {
        let status = val
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let connected = status == "connected"
            || val
                .get("connected")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let mode = val
            .get("mode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let organization = val
            .get("organization")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return WarpClientStatus {
            installed: true,
            connected,
            mode,
            organization,
            private_ips,
        };
    }

    let lower = text.to_ascii_lowercase();
    let connected = lower.contains("status update: connected")
        || lower.lines().any(|l| {
            let l = l.trim();
            l == "connected" || l.ends_with(": connected")
        });
    let organization = text.lines().find_map(|line| {
        let trimmed = line.trim();
        let (k, v) = trimmed.split_once(':')?;
        let kl = k.to_ascii_lowercase();
        (kl.contains("organization") || kl.contains("team"))
            .then(|| v.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });
    let mode = text
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            let (k, v) = trimmed.split_once(':')?;
            k.eq_ignore_ascii_case("mode")
                .then(|| v.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            (organization.is_some() || !private_ips.is_empty()).then(|| "Zero Trust".into())
        });

    WarpClientStatus {
        installed: true,
        connected,
        mode,
        organization,
        private_ips,
    }
}

/// Detected `cloudflared` binary status.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflaredStatus {
    pub installed: bool,
    pub version: Option<String>,
}

/// Parse `cloudflared --version` stdout.
pub fn parse_cloudflared_version(raw: Option<&str>) -> CloudflaredStatus {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return CloudflaredStatus::default();
    };
    let line = text.lines().next().unwrap_or(text).trim().to_string();
    CloudflaredStatus {
        installed: true,
        version: Some(line),
    }
}

/// Validate and normalize the user's own Cloudflare Tunnel HTTPS hostname.
/// Rejects bare IPs, plain HTTP, embedded credentials, paths, and temporary
/// unauthenticated `trycloudflare.com` quick-tunnel URLs.
pub fn normalize_tunnel_hostname(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(
            "Enter your Cloudflare Tunnel hostname (for example hub.yourdomain.com).".into(),
        );
    }
    if trimmed.contains(char::is_whitespace) {
        return Err("Tunnel hostname cannot contain spaces.".into());
    }
    if trimmed.starts_with("http://") {
        return Err("Cloudflare Tunnel endpoints must use HTTPS.".into());
    }
    let with_scheme = if trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed =
        url::Url::parse(&with_scheme).map_err(|_| "Invalid tunnel hostname.".to_string())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Credentials in tunnel URL are not allowed.".into());
    }
    if (parsed.path() != "/" && !parsed.path().is_empty())
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("Use only the hostname (no path or query string).".into());
    }
    let host = parsed
        .host_str()
        .ok_or("Missing hostname.")?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.parse::<IpAddr>().is_ok()
        || host == "localhost"
        || host.ends_with(".local")
        || !host.contains('.')
    {
        return Err("Enter a domain hostname from your Cloudflare account.".into());
    }
    if host.ends_with(".trycloudflare.com") || host == "trycloudflare.com" {
        return Err(
            "Use a named tunnel on your own Cloudflare domain behind Cloudflare Access (not a temporary trycloudflare.com URL)."
                .into(),
        );
    }
    let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("https://{host}{port_part}"))
}

/// Generate a strictly hub-only `cloudflared` ingress YAML block.
/// Publishes ONLY `http://127.0.0.1:<hub_port>` and drops all other routes (404).
pub fn cloudflared_hub_ingress_yaml(hostname: &str, hub_port: u16) -> Result<String, String> {
    if hub_port == 0 {
        return Err("Hub port must be non-zero.".into());
    }
    let normalized = normalize_tunnel_hostname(hostname)?;
    let host = normalized
        .trim_start_matches("https://")
        .split(':')
        .next()
        .unwrap_or("");
    Ok(format!(
        "ingress:\n  - hostname: {host}\n    service: http://127.0.0.1:{hub_port}\n  - service: http_status:404\n"
    ))
}

/// True when an HTTP response looks like a Cloudflare Access login gate rather
/// than a hub JSON answer.
pub fn is_cloudflare_access_challenge(status: u16, content_type: Option<&str>, body: &str) -> bool {
    let ct = content_type.unwrap_or("").to_ascii_lowercase();
    let lower = body.to_ascii_lowercase();
    matches!(status, 302 | 401 | 403)
        && (lower.contains("cloudflareaccess.com")
            || lower.contains("cloudflare access")
            || (ct.contains("text/html")
                && (lower.contains("sign in") || lower.contains("cf-access"))))
}

/// Build optional Cloudflare Access service-token HTTP headers when both ID and
/// secret are non-empty. Never logs credential values.
pub fn cloudflare_access_headers(
    client_id: &str,
    client_secret: &str,
) -> Option<[(&'static str, String); 2]> {
    let id = client_id.trim();
    let secret = client_secret.trim();
    if id.is_empty() || secret.is_empty() {
        return None;
    }
    Some([
        ("CF-Access-Client-Id", id.to_string()),
        ("CF-Access-Client-Secret", secret.to_string()),
    ])
}

/// Combined remote fleet status payload for the Devices page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFleetView {
    pub away_from_home: bool,
    pub offline_blocked: bool,
    pub tailscale: TailscaleClientStatus,
    pub cloudflare_warp: WarpClientStatus,
    pub cloudflared: CloudflaredStatus,
    pub tunnel_enabled: bool,
    pub tunnel_hostname: Option<String>,
    pub hub_ingress_preview: Option<String>,
    pub no_tools_hint: Option<String>,
    pub tailscale_url: &'static str,
    pub cloudflare_url: &'static str,
}

pub fn build_remote_fleet_view(
    settings: &RemoteFleetSettings,
    offline_blocked: bool,
    tailscale: TailscaleClientStatus,
    cloudflare_warp: WarpClientStatus,
    cloudflared: CloudflaredStatus,
    hub_port: u16,
) -> RemoteFleetView {
    let any_tool = tailscale.installed || cloudflare_warp.installed || cloudflared.installed;
    let hub_ingress_preview = settings
        .tunnel_hostname
        .as_deref()
        .and_then(|h| cloudflared_hub_ingress_yaml(h, hub_port).ok());
    RemoteFleetView {
        away_from_home: settings.away_from_home,
        offline_blocked,
        tailscale,
        cloudflare_warp,
        cloudflared,
        tunnel_enabled: settings.tunnel_enabled,
        tunnel_hostname: settings.tunnel_hostname.clone(),
        hub_ingress_preview,
        no_tools_hint: (!any_tool).then(|| NO_TOOLS_HINT.to_string()),
        tailscale_url: TAILSCALE_DOWNLOAD_URL,
        cloudflare_url: CLOUDFLARE_ZERO_TRUST_URL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_keeps_local_mdns_only_and_roundtrips_without_secrets() {
        let dir = std::env::temp_dir().join(format!("nyx-remote-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let defaults = load_remote_settings(&dir);
        assert!(!defaults.away_from_home);
        assert!(!defaults.tunnel_enabled);
        assert!(defaults.tunnel_hostname.is_none());

        let updated = RemoteFleetSettings {
            away_from_home: true,
            tunnel_enabled: true,
            tunnel_hostname: Some("https://hub.example.com".into()),
        };
        save_remote_settings(&dir, &updated).unwrap();
        let loaded = load_remote_settings(&dir);
        assert_eq!(loaded, updated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tailscale_status_extracts_running_self_and_probe_targets_with_magicdns_first() {
        let json = r#"{
            "BackendState": "Running",
            "Self": {
                "DNSName": "laptop.tailnet.ts.net.",
                "TailscaleIPs": ["100.64.0.5", "fd7a:115c:a1e0::5"]
            },
            "Peer": {
                "n1": {
                    "HostName": "desk",
                    "DNSName": "desk.tailnet.ts.net.",
                    "TailscaleIPs": ["100.101.2.3", "fd7a:115c:a1e0::3"],
                    "Online": true
                },
                "n2": {
                    "HostName": "asleep",
                    "DNSName": "asleep.tailnet.ts.net.",
                    "TailscaleIPs": ["100.101.2.4"],
                    "Online": false
                },
                "n3": {
                    "HostName": "workstation",
                    "TailscaleIPs": ["100.101.2.9"],
                    "Online": true
                }
            }
        }"#;
        let status = parse_tailscale_status(Some(json));
        assert!(status.installed);
        assert!(status.running);
        assert_eq!(
            status.self_dns_name.as_deref(),
            Some("laptop.tailnet.ts.net")
        );
        assert_eq!(status.online_peers, 2);

        let targets = tailscale_probe_targets(&status.peers, 18766);
        assert_eq!(targets.len(), 2);
        let desk = targets.iter().find(|(p, _)| p.host_name == "desk").unwrap();
        assert_eq!(
            desk.1,
            vec![
                "desk.tailnet.ts.net:18766".to_string(),
                "100.101.2.3:18766".to_string()
            ]
        );
        let ws = targets
            .iter()
            .find(|(p, _)| p.host_name == "workstation")
            .unwrap();
        assert_eq!(ws.1, vec!["100.101.2.9:18766".to_string()]);
    }

    #[test]
    fn warp_status_parses_text_and_json_and_picks_warp_adapter() {
        let ifaces = vec![NetIface {
            name: "CloudflareWARP".into(),
            ip: "172.16.0.2".into(),
            has_gateway: false,
        }];
        let txt = "Status update: Connected\nMode: WarpWithDnsOverHttps\nOrganization: myteam";
        let s1 = parse_warp_status(Some(txt), &ifaces);
        assert!(s1.installed);
        assert!(s1.connected);
        assert_eq!(s1.organization.as_deref(), Some("myteam"));
        assert_eq!(s1.private_ips, vec!["172.16.0.2".to_string()]);

        let json = r#"{"status":"Disconnected","mode":"Zero Trust"}"#;
        let s2 = parse_warp_status(Some(json), &[]);
        assert!(s2.installed);
        assert!(!s2.connected);
        assert_eq!(s2.mode.as_deref(), Some("Zero Trust"));
    }

    #[test]
    fn cloudflared_ingress_only_exposes_hub_endpoint_and_rejects_trycloudflare() {
        assert!(normalize_tunnel_hostname("https://random.trycloudflare.com").is_err());
        assert!(normalize_tunnel_hostname("http://hub.example.com").is_err());
        assert!(normalize_tunnel_hostname("https://192.168.1.5").is_err());
        assert_eq!(
            normalize_tunnel_hostname("hub.example.com/").unwrap(),
            "https://hub.example.com"
        );

        let yaml = cloudflared_hub_ingress_yaml("hub.example.com", 18766).unwrap();
        assert_eq!(
            yaml,
            "ingress:\n  - hostname: hub.example.com\n    service: http://127.0.0.1:18766\n  - service: http_status:404\n"
        );
    }

    #[test]
    fn detects_cloudflare_access_html_wall_and_shows_hint_when_no_tools() {
        assert!(is_cloudflare_access_challenge(
            403,
            Some("text/html; charset=utf-8"),
            "<html><title>Sign in</title><form action='https://team.cloudflareaccess.com'></html>"
        ));
        assert!(!is_cloudflare_access_challenge(
            200,
            Some("application/json"),
            r#"{"ok":true}"#
        ));

        let view = build_remote_fleet_view(
            &RemoteFleetSettings::default(),
            false,
            TailscaleClientStatus::default(),
            WarpClientStatus::default(),
            CloudflaredStatus::default(),
            18766,
        );
        assert!(!view.away_from_home);
        assert_eq!(view.no_tools_hint.as_deref(), Some(NO_TOOLS_HINT));
    }

    #[test]
    fn probe_targets_cover_every_online_peer_and_probes_run_bounded_in_order() {
        let peers: Vec<TailscalePeer> = (0..40)
            .map(|i| TailscalePeer {
                host_name: format!("box{i}"),
                dns_name: Some(format!("box{i}.tail.ts.net")),
                ips: vec![format!("100.64.0.{i}")],
                online: i % 4 != 0,
            })
            .collect();
        let targets = tailscale_probe_targets(&peers, 18766);
        assert_eq!(targets.len(), 30, "every online peer, no fixed cap");

        use std::sync::atomic::{AtomicUsize, Ordering};
        let live = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let out = probe_bounded(&targets, 4, |(peer, _)| {
            let now = live.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(5));
            live.fetch_sub(1, Ordering::SeqCst);
            peer.host_name.clone()
        });
        let expected: Vec<String> = targets.iter().map(|(p, _)| p.host_name.clone()).collect();
        assert_eq!(out, expected);
        let peak = peak.load(Ordering::SeqCst);
        assert!((2..=4).contains(&peak), "peak in flight: {peak}");
        assert!(probe_bounded(&[] as &[u8], 4, |_| 1).is_empty());
    }
}
