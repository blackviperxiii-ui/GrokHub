//! Fleet peer persistence, backoff+jitter reconnect scheduling, wake
//! detection, and identity-first multi-path endpoint resolution (LAN mDNS,
//! Tailscale, Cloudflare).
//!
//! Pure scheduling and resolution functions live here so tests assert literal
//! backoff timings, jitter bounds, and identity verification without live
//! sockets or hardware.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fleet::HEARTBEAT_INTERVAL_MS;
use crate::fleet_lan::NearbyShare;
use crate::state::write_private_synced;
use crate::DEFAULT_PORT;

/// Initial reconnect delay after the first failure (1 second).
pub const INITIAL_BACKOFF_MS: u64 = 1_000;
/// Maximum base reconnect delay (60 seconds).
pub const MAX_BACKOFF_MS: u64 = 60_000;
/// Minimum jittered delay so a reconnect loop never busy-spins.
pub const MIN_BACKOFF_MS: u64 = 500;
/// Symmetric jitter percentage around the exponential base delay (±20%).
pub const JITTER_PCT: u64 = 20;
/// Wall-clock jump past `expected_sleep_ms + WAKE_JUMP_THRESHOLD_MS` indicates
/// the OS slept/hibernated and woke up.
pub const WAKE_JUMP_THRESHOLD_MS: u64 = 15_000;

/// Peer registry file (metadata + identity pins only; secrets live in the OS keychain).
pub const PEERS_FILE: &str = "fleet-peers.json";
const PEERS_CAP: u64 = 2 * 1024 * 1024;

/// How often a link on a slower path looks for a faster one.
pub const UPGRADE_CHECK_EVERY_MS: u64 = 60_000;
/// A link stays on a new path at least this long before trying to move up,
/// so a flaky LAN doesn't bounce it back and forth.
pub const TRANSPORT_HOLD_MS: u64 = 120_000;

/// How a fleet link reaches a remote paired peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportPath {
    LanMdns,
    LanDirect,
    Tailscale,
    Cloudflare,
}

impl TransportPath {
    pub fn label(self) -> &'static str {
        match self {
            Self::LanMdns | Self::LanDirect => "LAN",
            Self::Tailscale => "Tailscale",
            Self::Cloudflare => "Cloudflare",
        }
    }

    /// Whether this path uses a public/internet tunnel (blocked under Offline only).
    pub fn is_public_tunnel(self) -> bool {
        matches!(self, Self::Cloudflare)
    }
}

/// Quiet link status for a paired peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkStatus {
    Connected,
    Reconnecting,
    Offline,
}

/// Persisted non-secret record for a paired remote PC (`fleet-peers.json`).
/// Bearer tokens and local private identity keys NEVER appear here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerIdentityRecord {
    pub hub_id: String,
    pub hub_name: String,
    /// Pinned Ed25519 identity public key (hex), if exchanged at pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    /// First 16 hex chars of SHA-256(`public_key`), used for compact mDNS TXT matching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    /// Last working endpoint (`http://host:port` or `https://tunnel.example`).
    pub last_address: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tailscale_addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_dns_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_url: Option<String>,
    /// Reported peer operating system (`"Linux"`, `"macOS"`, `"Windows"`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    pub joined_at: u64,
    /// The other computer joined this one and opened its own hub back to it
    /// (`/v1/fleet/mesh-link`), so this side can start sync too. The bearer
    /// token is derived from the pairing's sync root key, never stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mesh_link: bool,
}

/// One candidate endpoint produced by identity resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCandidate {
    /// Canonical endpoint (`host:port` for plain HTTP LAN/Tailscale or full `https://...` URL).
    pub address: String,
    pub transport: TransportPath,
    /// True when matched by mDNS TXT identity (`id`/`pk`) or Tailscale node identity.
    pub from_identity_match: bool,
}

/// A Tailscale peer parsed from `tailscale status --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscalePeer {
    pub host_name: String,
    pub dns_name: Option<String>,
    pub ips: Vec<String>,
    pub online: bool,
}

/// Deterministic exponential backoff with ±20% jitter, floored at [`MIN_BACKOFF_MS`].
/// `attempt` is the zero-based failure count (0 -> 1s base, 1 -> 2s, ..., capped at 60s).
/// `jitter_byte` is an arbitrary `0..=255` entropy byte (from `getrandom` in live code).
pub fn backoff_with_jitter_ms(attempt: u32, jitter_byte: u8) -> u64 {
    let shift = attempt.min(10);
    let base = INITIAL_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_BACKOFF_MS);
    let span = (base * JITTER_PCT) / 100;
    // Map 0..=255 linearly into [-span, +span].
    let scaled = (i64::from(jitter_byte) * 2) - 255;
    let offset = (span as i64 * scaled) / 255;
    let jittered = (base as i64).saturating_add(offset);
    jittered.max(MIN_BACKOFF_MS as i64) as u64
}

/// True when wall-clock time jumped forward significantly past `expected_sleep_ms`,
/// indicating OS sleep/suspend/hibernation followed by wake.
pub fn detect_wake(prev_wall_ms: u64, now_wall_ms: u64, expected_sleep_ms: u64) -> bool {
    if now_wall_ms <= prev_wall_ms {
        return false;
    }
    let elapsed = now_wall_ms - prev_wall_ms;
    elapsed > expected_sleep_ms.saturating_add(WAKE_JUMP_THRESHOLD_MS)
}

/// Live reconnect state for one paired peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerReconnectState {
    pub hub_id: String,
    pub status: LinkStatus,
    pub attempt: u32,
    pub next_due_ms: u64,
    pub last_ok_ms: Option<u64>,
    pub last_card_sent_ms: Option<u64>,
    pub last_error: Option<String>,
    pub active_address: String,
    pub active_transport: TransportPath,
    /// When the link last moved to a different kind of path. `None` after a
    /// wake or network change, so a faster path is tried at once.
    pub transport_since_ms: Option<u64>,
    pub last_upgrade_check_ms: Option<u64>,
}

impl PeerReconnectState {
    pub fn new(record: &PeerIdentityRecord, now_ms: u64) -> Self {
        let active_transport =
            classify_endpoint(&record.last_address).unwrap_or(TransportPath::LanDirect);
        Self {
            hub_id: record.hub_id.clone(),
            status: LinkStatus::Reconnecting,
            attempt: 0,
            next_due_ms: now_ms,
            last_ok_ms: None,
            last_card_sent_ms: None,
            last_error: None,
            active_address: record.last_address.clone(),
            active_transport,
            transport_since_ms: None,
            last_upgrade_check_ms: None,
        }
    }

    pub fn is_due(&self, now_ms: u64) -> bool {
        now_ms >= self.next_due_ms
    }

    /// True when a connected link on a slower path should try faster ones.
    pub fn upgrade_due(&self, now_ms: u64) -> bool {
        let older = |at: Option<u64>, by: u64| at.is_none_or(|at| now_ms.saturating_sub(at) >= by);
        self.status == LinkStatus::Connected
            && transport_rank(self.active_transport) > 0
            && older(self.transport_since_ms, TRANSPORT_HOLD_MS)
            && older(self.last_upgrade_check_ms, UPGRADE_CHECK_EVERY_MS)
    }

    /// Mark that an upgrade rediscovery just ran (success or not).
    pub fn note_upgrade_check(&mut self, now_ms: u64) {
        self.last_upgrade_check_ms = Some(now_ms);
    }

    /// Record a successful heartbeat/card exchange and schedule the next keepalive.
    pub fn on_success(
        &mut self,
        now_ms: u64,
        address: String,
        transport: TransportPath,
        sent_card: bool,
    ) {
        self.status = LinkStatus::Connected;
        self.attempt = 0;
        self.next_due_ms = now_ms.saturating_add(HEARTBEAT_INTERVAL_MS);
        self.last_ok_ms = Some(now_ms);
        if sent_card {
            self.last_card_sent_ms = Some(now_ms);
        }
        self.last_error = None;
        self.active_address = address;
        if self.transport_since_ms.is_none()
            || transport_rank(transport) != transport_rank(self.active_transport)
        {
            self.transport_since_ms = Some(now_ms);
            self.last_upgrade_check_ms = Some(now_ms);
        }
        self.active_transport = transport;
    }

    /// Record a failed probe/send and schedule exponential backoff with jitter.
    /// Returns the scheduled delay in ms.
    pub fn on_failure(&mut self, now_ms: u64, jitter_byte: u8, error: String) -> u64 {
        let delay = backoff_with_jitter_ms(self.attempt, jitter_byte);
        self.attempt = self.attempt.saturating_add(1);
        self.status = if self.attempt >= 3 {
            LinkStatus::Offline
        } else {
            LinkStatus::Reconnecting
        };
        self.next_due_ms = now_ms.saturating_add(delay);
        self.last_error = Some(error);
        delay
    }

    /// Wake or network change: reset backoff and retry immediately.
    pub fn on_wake_or_network_change(&mut self, now_ms: u64) {
        self.attempt = 0;
        self.next_due_ms = now_ms;
        self.transport_since_ms = None;
        self.last_upgrade_check_ms = None;
        if self.status != LinkStatus::Connected {
            self.status = LinkStatus::Reconnecting;
        }
    }
}

/// Earliest sleep duration until any peer is due, floored at [`MIN_BACKOFF_MS`]
/// when `states` is non-empty so the worker never busy-loops.
pub fn next_wait_ms(states: &[PeerReconnectState], now_ms: u64, fallback_ms: u64) -> u64 {
    let earliest = states
        .iter()
        .map(|s| s.next_due_ms.saturating_sub(now_ms))
        .min();
    match earliest {
        Some(0) => 0,
        Some(ms) => ms.max(MIN_BACKOFF_MS).min(fallback_ms),
        None => fallback_ms,
    }
}

/// Compact fingerprint of an identity public key (first 16 hex chars of SHA-256).
pub fn key_fingerprint(public_key_hex: &str) -> String {
    let digest = crate::companion_nodes::token_hash(public_key_hex.trim());
    digest.chars().take(16).collect()
}

/// Verify that a candidate hub's reported identity matches our pinned peer record.
/// Prevents connecting to a different machine that happens to reuse an old IP.
pub fn verify_hub_identity(
    expected_hub_id: &str,
    expected_public_key: Option<&str>,
    got_hub_id: &str,
    got_public_key: Option<&str>,
) -> Result<(), &'static str> {
    if expected_hub_id.trim().is_empty() || got_hub_id.trim() != expected_hub_id.trim() {
        return Err("Another computer answered at that address (identity mismatch).");
    }
    if let Some(expected_pk) = expected_public_key.map(str::trim).filter(|s| !s.is_empty()) {
        match got_public_key.map(str::trim).filter(|s| !s.is_empty()) {
            Some(got_pk) if crate::pair::ct_eq(expected_pk.as_bytes(), got_pk.as_bytes()) => {}
            Some(_) => {
                return Err("That computer's identity key did not match the paired peer.");
            }
            None => {
                return Err("That computer did not present its pinned identity key.");
            }
        }
    }
    Ok(())
}

/// Parse `tailscale status --json` output into a list of peers.
pub fn parse_tailscale_status_json(raw: &str) -> Vec<TailscalePeer> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(peers) = val.get("Peer").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in peers.values() {
        let host_name = entry
            .get("HostName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let dns_name = entry
            .get("DNSName")
            .and_then(Value::as_str)
            .map(|s| s.trim().trim_end_matches('.').to_string())
            .filter(|s| !s.is_empty());
        let ips = entry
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
        let online = entry
            .get("Online")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(TailscalePeer {
            host_name,
            dns_name,
            ips,
            online,
        });
    }
    out
}

/// True when `ip` is in Tailscale's CGNAT IPv4 range (`100.64.0.0/10`) or
/// Tailscale's IPv6 ULA prefix (`fd7a:115c:a1e0::/48`).
pub fn is_tailscale_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// Private, loopback or link-local, IPv4 or IPv6 (`fc00::/7`, `fe80::/10`).
/// Tailscale's IPv6 range sits inside `fc00::/7`, so ask
/// [`is_tailscale_ip`] first when the two must be told apart.
pub fn is_lan_or_loopback(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// Preference between paths: LAN first, then Tailscale, then the relay.
pub fn transport_rank(path: TransportPath) -> u8 {
    match path {
        TransportPath::LanMdns | TransportPath::LanDirect => 0,
        TransportPath::Tailscale => 1,
        TransportPath::Cloudflare => 2,
    }
}

fn is_tailscale_dns(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    h.ends_with(".ts.net") && !h.contains(' ')
}

fn is_https_tunnel_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    !h.is_empty() && !h.contains(' ') && h.contains('.') && h.parse::<IpAddr>().is_err()
}

/// Classify a stored/entered endpoint without network I/O.
pub fn classify_endpoint(raw: &str) -> Option<TransportPath> {
    validate_peer_endpoint(raw).ok().map(|(_, p)| p)
}

/// Validate a fleet peer endpoint (`host:port` for LAN/Tailscale or `https://...`
/// for Cloudflare / Tailscale HTTPS). Refuses plain-http public IPs/domains.
pub fn validate_peer_endpoint(raw: &str) -> Result<(String, TransportPath), String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Address is empty.".into());
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let parsed = url::Url::parse(trimmed).map_err(|_| "Invalid HTTPS endpoint.".to_string())?;
        let host = parsed.host_str().ok_or("Missing host in HTTPS endpoint.")?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("Credentials in URL are not allowed.".into());
        }
        if let Ok(ip) = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
        {
            if is_tailscale_ip(&ip) {
                let port = parsed.port().unwrap_or(DEFAULT_PORT);
                return Ok((
                    format!("{}:{port}", format_host_ip(ip)),
                    TransportPath::Tailscale,
                ));
            }
            if is_lan_or_loopback(&ip) {
                let port = parsed.port().unwrap_or(DEFAULT_PORT);
                return Ok((
                    format!("{}:{port}", format_host_ip(ip)),
                    TransportPath::LanDirect,
                ));
            }
            return Err("HTTPS endpoints must use a hostname, not a bare IP.".into());
        }
        if is_tailscale_dns(host) {
            let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
            return Ok((
                format!("https://{host}{port_part}"),
                TransportPath::Tailscale,
            ));
        }
        if is_https_tunnel_host(host) {
            let _ = rest;
            let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
            return Ok((
                format!("https://{host}{port_part}"),
                TransportPath::Cloudflare,
            ));
        }
        return Err("Invalid HTTPS tunnel host.".into());
    }

    let text = trimmed.strip_prefix("http://").unwrap_or(trimmed);
    if let Ok(addr) = text.parse::<SocketAddr>() {
        if addr.port() == 0 {
            return Err("That port isn't a number.".into());
        }
        return classify_ip_socket(addr);
    }
    let stripped_v6 = text
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(text);
    if let Ok(ip) = stripped_v6.parse::<IpAddr>() {
        return classify_ip_socket(SocketAddr::new(ip, DEFAULT_PORT));
    }
    let (host, port_str) = if let Some(rest) = text.strip_prefix('[') {
        rest.split_once("]:")
            .ok_or_else(|| "Invalid IPv6 endpoint.".to_string())?
    } else {
        text.rsplit_once(':').map_or((text, ""), |(h, p)| (h, p))
    };
    let port = if port_str.is_empty() {
        DEFAULT_PORT
    } else {
        port_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p != 0)
            .ok_or_else(|| "That port isn't a number.".to_string())?
    };
    if let Ok(ip) = host.parse::<IpAddr>() {
        return classify_ip_socket(SocketAddr::new(ip, port));
    }
    if is_tailscale_dns(host) {
        return Ok((format!("{host}:{port}"), TransportPath::Tailscale));
    }
    Err("Only LAN, Tailscale, or HTTPS Cloudflare tunnel addresses are allowed.".into())
}

fn format_host_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

fn classify_ip_socket(addr: SocketAddr) -> Result<(String, TransportPath), String> {
    if is_tailscale_ip(&addr.ip()) {
        return Ok((addr.to_string(), TransportPath::Tailscale));
    }
    if is_lan_or_loopback(&addr.ip()) {
        return Ok((addr.to_string(), TransportPath::LanDirect));
    }
    Err("Only LAN, Tailscale, or HTTPS Cloudflare tunnel addresses are allowed.".into())
}

/// Convert a validated `ResolvedCandidate.address` into an HTTPS request base URL.
/// Explicit `http://` strings are kept intact so paired callers reject plaintext HTTP.
pub fn candidate_base_url(address: &str) -> String {
    let trimmed = address.trim_end_matches('/');
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    }
}

fn strip_scheme(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .to_string()
}

/// Resolve candidate endpoints for `peer` by identity (NOT just IP), ordered
/// from fastest/local to remote overlay:
/// 1. LAN mDNS hit whose TXT `id` matches `peer.hub_id` (and `pk` matches `peer.key_fingerprint` if pinned)
/// 2. `peer.last_address` (last working address)
/// 3. Additional saved `peer.lan_addresses`
/// 4. Tailscale peers (live `tailscale status --json` IPv4/IPv6/MagicDNS matches + saved `tailscale_addresses`)
/// 5. Cloudflare `https://` tunnel URL
pub fn resolve_candidates(
    peer: &PeerIdentityRecord,
    mdns_hits: &[NearbyShare],
    tailscale_peers: &[TailscalePeer],
) -> Vec<ResolvedCandidate> {
    let mut out: Vec<ResolvedCandidate> = Vec::new();
    let mut push_unique = |raw: &str, force_transport: Option<TransportPath>, by_id: bool| {
        let Ok((norm, inferred)) = validate_peer_endpoint(raw) else {
            return;
        };
        let transport = force_transport.unwrap_or(inferred);
        if !out.iter().any(|c| c.address == norm) {
            out.push(ResolvedCandidate {
                address: norm,
                transport,
                from_identity_match: by_id,
            });
        }
    };

    // 1. LAN mDNS identity match (device_id + pinned key_fingerprint when present).
    for hit in mdns_hits {
        let id_ok = hit.device_id.as_deref() == Some(peer.hub_id.as_str());
        if !id_ok {
            continue;
        }
        let fp_ok = match (&peer.key_fingerprint, &hit.key_fingerprint) {
            (Some(want), Some(got)) => crate::pair::ct_eq(want.as_bytes(), got.as_bytes()),
            (Some(_), None) => false,
            (None, _) => true,
        };
        if fp_ok {
            push_unique(
                &strip_scheme(&hit.address),
                Some(TransportPath::LanMdns),
                true,
            );
        }
    }

    // 2. Last known working address.
    if !peer.last_address.trim().is_empty() {
        push_unique(&peer.last_address, None, false);
    }

    // 3. Other saved LAN addresses.
    for addr in &peer.lan_addresses {
        push_unique(addr, Some(TransportPath::LanDirect), false);
    }

    // 4. Tailscale re-resolution: match by saved MagicDNS name, hub_name, or known Tailscale IPs.
    let saved_port = extract_port(&peer.last_address).unwrap_or(DEFAULT_PORT);
    for ts in tailscale_peers {
        if !ts.online {
            continue;
        }
        let dns_match = peer
            .tailscale_dns_name
            .as_deref()
            .zip(ts.dns_name.as_deref())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        let ip_match = ts.ips.iter().any(|ip| {
            peer.tailscale_addresses
                .iter()
                .any(|saved| saved.starts_with(ip))
                || peer.last_address.starts_with(ip)
        });
        let name_match =
            !peer.hub_name.is_empty() && ts.host_name.eq_ignore_ascii_case(&peer.hub_name);
        if dns_match || ip_match || name_match {
            for ip in &ts.ips {
                if let Ok(IpAddr::V4(v4)) = ip.parse::<IpAddr>() {
                    push_unique(
                        &format!("{v4}:{saved_port}"),
                        Some(TransportPath::Tailscale),
                        dns_match || ip_match,
                    );
                }
            }
            if let Some(dns) = &ts.dns_name {
                push_unique(
                    &format!("{dns}:{saved_port}"),
                    Some(TransportPath::Tailscale),
                    dns_match,
                );
            }
        }
    }
    for addr in &peer.tailscale_addresses {
        push_unique(addr, Some(TransportPath::Tailscale), false);
    }
    if let Some(dns) = &peer.tailscale_dns_name {
        push_unique(
            &format!("{dns}:{saved_port}"),
            Some(TransportPath::Tailscale),
            false,
        );
    }

    // 5. Cloudflare HTTPS tunnel URL.
    if let Some(cf) = &peer.cloudflare_url {
        push_unique(cf, Some(TransportPath::Cloudflare), true);
    }

    // Stable, so each path keeps the order above.
    out.sort_by_key(|c| transport_rank(c.transport));
    out
}

fn extract_port(raw: &str) -> Option<u16> {
    let text = raw
        .trim()
        .trim_start_matches("http://")
        .trim_end_matches('/');
    if text.starts_with("https://") {
        return None;
    }
    text.parse::<SocketAddr>()
        .ok()
        .map(|s| s.port())
        .or_else(|| text.rsplit_once(':').and_then(|(_, p)| p.parse().ok()))
}

static PEERS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static PEERS_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn load_peers_checked(config_dir: &Path) -> Result<Vec<PeerIdentityRecord>, String> {
    let path = config_dir.join(PEERS_FILE);
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    if meta.len() > PEERS_CAP {
        return Err("fleet-peers.json exceeded size cap".into());
    }
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    Ok(serde_json::from_str::<Vec<PeerIdentityRecord>>(&raw)
        .map_err(|e| format!("fleet-peers.json unreadable: {e}"))?
        .into_iter()
        .filter(|p| !p.hub_id.trim().is_empty() && validate_peer_endpoint(&p.last_address).is_ok())
        .collect())
}

/// Load persisted remote hub records from `fleet-peers.json`.
pub fn load_peers(config_dir: &Path) -> Vec<PeerIdentityRecord> {
    load_peers_checked(config_dir).unwrap_or_default()
}

/// Save remote hub records to `fleet-peers.json` atomically with user-only
/// permissions (never contains tokens or keys).
pub fn save_peers(config_dir: &Path, peers: &[PeerIdentityRecord]) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let path = config_dir.join(PEERS_FILE);
    let bytes = serde_json::to_vec_pretty(peers).map_err(|e| e.to_string())?;
    let seq = PEERS_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = config_dir.join(format!(".{}.{}.{seq}.tmp", PEERS_FILE, std::process::id()));
    write_private_synced(&tmp, &bytes).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Upsert a peer record by `hub_id`.
pub fn upsert_peer(
    config_dir: &Path,
    record: PeerIdentityRecord,
) -> Result<Vec<PeerIdentityRecord>, String> {
    let _guard = PEERS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut peers = load_peers_checked(config_dir)?;
    if let Some(existing) = peers.iter_mut().find(|p| p.hub_id == record.hub_id) {
        *existing = record;
    } else {
        peers.push(record);
    }
    save_peers(config_dir, &peers)?;
    Ok(peers)
}

/// Remove a peer record by `hub_id` (only called on explicit unpair).
pub fn remove_peer(config_dir: &Path, hub_id: &str) -> Result<Vec<PeerIdentityRecord>, String> {
    let _guard = PEERS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut peers = load_peers_checked(config_dir)?;
    peers.retain(|p| p.hub_id != hub_id);
    if peers.is_empty() {
        let path = config_dir.join(PEERS_FILE);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    } else {
        save_peers(config_dir, &peers)?;
    }
    Ok(peers)
}

// ---------------------------------------------------------------------------
// Fleet background-service lease (open shell vs headless --fleet-service)
// ---------------------------------------------------------------------------

pub const FLEET_LEASE_FILE: &str = "fleet-lease.json";
pub const FLEET_LEASE_BEAT_MS: u64 = 15_000;
pub const FLEET_LEASE_FRESH_MS: u64 = 45_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FleetLeaseOwner {
    Shell,
    Headless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetLease {
    pub owner: FleetLeaseOwner,
    pub pid: u32,
    pub beat_ms: u64,
}

pub fn fleet_lease_path(config_dir: &Path) -> PathBuf {
    config_dir.join(FLEET_LEASE_FILE)
}

pub fn fleet_lease_fresh(lease: &FleetLease, now_ms: u64) -> bool {
    lease.beat_ms <= now_ms.saturating_add(FLEET_LEASE_FRESH_MS)
        && now_ms.saturating_sub(lease.beat_ms) < FLEET_LEASE_FRESH_MS
}

pub fn read_fleet_lease(config_dir: &Path) -> Option<FleetLease> {
    let path = fleet_lease_path(config_dir);
    if std::fs::metadata(&path).ok()?.len() > 4 * 1024 {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn write_fleet_lease(config_dir: &Path, lease: &FleetLease) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let raw = serde_json::to_string(lease).map_err(|e| e.to_string())?;
    let tmp = config_dir.join(format!("{FLEET_LEASE_FILE}.{}.tmp", lease.pid));
    std::fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, fleet_lease_path(config_dir)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

pub fn clear_fleet_lease_if_owned(config_dir: &Path, owner: FleetLeaseOwner, pid: u32) {
    if let Some(cur) = read_fleet_lease(config_dir) {
        if cur.owner == owner && cur.pid == pid {
            let _ = std::fs::remove_file(fleet_lease_path(config_dir));
        }
    }
}

/// True when the headless `--fleet-service` may own port 18766 and run the
/// reconnect worker (no fresh open Shell owns it).
pub fn headless_fleet_may_run(lease: Option<&FleetLease>, pid: u32, now_ms: u64) -> bool {
    match lease {
        Some(l) if fleet_lease_fresh(l, now_ms) => {
            l.owner == FleetLeaseOwner::Headless && l.pid == pid
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet_lan::nearby_with_identity;

    #[test]
    fn backoff_with_jitter_doubles_caps_and_never_busy_loops() {
        // Attempt 0: 1000ms ± 20% => [800, 1200]
        assert_eq!(backoff_with_jitter_ms(0, 0), 800);
        assert_eq!(backoff_with_jitter_ms(0, 255), 1_200);
        // Attempt 1: 2000ms ± 20% => [1600, 2400]
        assert_eq!(backoff_with_jitter_ms(1, 0), 1_600);
        assert_eq!(backoff_with_jitter_ms(1, 255), 2_400);
        // Attempt 2: 4000ms ± 20% => [3200, 4800]
        assert_eq!(backoff_with_jitter_ms(2, 0), 3_200);
        assert_eq!(backoff_with_jitter_ms(2, 255), 4_800);
        // Attempt 6+: capped base at 60_000ms => [48_000, 72_000]
        assert_eq!(backoff_with_jitter_ms(6, 0), 48_000);
        assert_eq!(backoff_with_jitter_ms(6, 255), 72_000);
        assert_eq!(backoff_with_jitter_ms(30, 0), 48_000);
        // Always >= MIN_BACKOFF_MS (500ms) even at zero.
        assert!(backoff_with_jitter_ms(0, 0) >= MIN_BACKOFF_MS);
    }

    #[test]
    fn wake_detection_triggers_on_clock_jump_and_resets_backoff() {
        assert!(!detect_wake(1_000, 11_000, 10_000));
        assert!(!detect_wake(1_000, 26_000, 10_000));
        assert!(detect_wake(1_000, 26_001, 10_000));
        assert!(!detect_wake(10_000, 5_000, 1_000));

        let record = PeerIdentityRecord {
            hub_id: "d-hub-1".into(),
            hub_name: "Desk".into(),
            public_key: Some("pk-abc".into()),
            key_fingerprint: Some(key_fingerprint("pk-abc")),
            last_address: "192.168.1.20:18766".into(),
            lan_addresses: vec![],
            tailscale_addresses: vec![],
            tailscale_dns_name: None,
            cloudflare_url: None,
            joined_at: 100,
            mesh_link: false,
            os: None,
        };
        let mut st = PeerReconnectState::new(&record, 1_000);
        assert_eq!(st.on_failure(1_000, 0, "down".into()), 800);
        assert_eq!(st.on_failure(1_800, 0, "down".into()), 1_600);
        assert_eq!(st.on_failure(3_400, 0, "down".into()), 3_200);
        assert_eq!(st.status, LinkStatus::Offline);
        assert_eq!(st.attempt, 3);

        st.on_wake_or_network_change(30_000);
        assert_eq!(st.attempt, 0);
        assert_eq!(st.next_due_ms, 30_000);
        assert_eq!(st.status, LinkStatus::Reconnecting);
    }

    #[test]
    fn identity_resolution_prefers_mdns_match_then_last_then_tailscale_then_cloudflare() {
        let pk = "ed25519-pub-desk";
        let fp = key_fingerprint(pk);
        let peer = PeerIdentityRecord {
            hub_id: "d-desk".into(),
            hub_name: "Desk".into(),
            public_key: Some(pk.into()),
            key_fingerprint: Some(fp.clone()),
            last_address: "192.168.1.20:18766".into(),
            lan_addresses: vec!["192.168.1.25:18766".into()],
            tailscale_addresses: vec!["100.100.10.2:18766".into()],
            tailscale_dns_name: Some("desk.tailnet.ts.net".into()),
            cloudflare_url: Some("https://desk.example.com".into()),
            joined_at: 50,
            mesh_link: false,
            os: None,
        };
        let mdns_hits = [
            // Impostor with wrong fingerprint must be ignored!
            nearby_with_identity(
                "Desk",
                "192.168.1.99",
                18766,
                Some("d-desk"),
                Some("wrongfp"),
            ),
            // Genuine desk moved to new LAN IP 192.168.1.77.
            nearby_with_identity("Desk", "192.168.1.77", 18766, Some("d-desk"), Some(&fp)),
        ];
        let ts_json = r#"{
            "Peer": {
                "node1": {
                    "HostName": "Desk",
                    "DNSName": "desk.tailnet.ts.net.",
                    "TailscaleIPs": ["100.101.2.3", "fd7a:115c:a1e0::1"],
                    "Online": true
                }
            }
        }"#;
        let ts_peers = parse_tailscale_status_json(ts_json);
        let candidates = resolve_candidates(&peer, &mdns_hits, &ts_peers);
        let summary: Vec<(&str, TransportPath, bool)> = candidates
            .iter()
            .map(|c| (c.address.as_str(), c.transport, c.from_identity_match))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("192.168.1.77:18766", TransportPath::LanMdns, true),
                ("192.168.1.20:18766", TransportPath::LanDirect, false),
                ("192.168.1.25:18766", TransportPath::LanDirect, false),
                ("100.101.2.3:18766", TransportPath::Tailscale, true),
                ("desk.tailnet.ts.net:18766", TransportPath::Tailscale, true),
                ("100.100.10.2:18766", TransportPath::Tailscale, false),
                ("https://desk.example.com", TransportPath::Cloudflare, true),
            ]
        );
    }

    #[test]
    fn sync_transport_prefers_lan_then_tailscale_then_relay() {
        let peer = PeerIdentityRecord {
            hub_id: "d-desk".into(),
            hub_name: "Desk".into(),
            public_key: None,
            key_fingerprint: None,
            // Last reached over the relay: LAN and Tailscale still go first.
            last_address: "https://desk.example.com".into(),
            lan_addresses: vec!["[fd00::20]:18766".into()],
            tailscale_addresses: vec!["[fd7a:115c:a1e0::5]:18766".into()],
            tailscale_dns_name: None,
            cloudflare_url: Some("https://desk.example.com".into()),
            joined_at: 1,
            mesh_link: false,
            os: None,
        };
        let order: Vec<(String, TransportPath)> = resolve_candidates(&peer, &[], &[])
            .into_iter()
            .map(|c| (c.address, c.transport))
            .collect();
        assert_eq!(
            order,
            vec![
                ("[fd00::20]:18766".to_string(), TransportPath::LanDirect),
                (
                    "[fd7a:115c:a1e0::5]:18766".to_string(),
                    TransportPath::Tailscale
                ),
                (
                    "https://desk.example.com".to_string(),
                    TransportPath::Cloudflare
                ),
            ]
        );
        assert_eq!(
            validate_peer_endpoint("[fe80::1]:18766"),
            Ok(("[fe80::1]:18766".into(), TransportPath::LanDirect))
        );
        assert!(validate_peer_endpoint("[2001:db8::1]:18766").is_err());

        let mut st = PeerReconnectState::new(&peer, 0);
        st.on_success(
            1_000,
            "https://desk.example.com".into(),
            TransportPath::Cloudflare,
            false,
        );
        // Held on the new path, then a faster one is tried once a minute.
        assert!(!st.upgrade_due(1_000 + TRANSPORT_HOLD_MS - 1));
        assert!(st.upgrade_due(1_000 + TRANSPORT_HOLD_MS));
        st.last_upgrade_check_ms = Some(121_000);
        assert!(!st.upgrade_due(121_000 + UPGRADE_CHECK_EVERY_MS - 1));
        assert!(st.upgrade_due(121_000 + UPGRADE_CHECK_EVERY_MS));
        st.on_success(
            200_000,
            "[fd00::20]:18766".into(),
            TransportPath::LanDirect,
            false,
        );
        assert!(!st.upgrade_due(10_000_000));
        // A network change drops the hold.
        st.on_success(
            300_000,
            "[fd7a:115c:a1e0::5]:18766".into(),
            TransportPath::Tailscale,
            false,
        );
        assert!(!st.upgrade_due(300_001));
        st.on_wake_or_network_change(300_002);
        assert!(st.upgrade_due(300_002));
        // A check that finds no faster path still backs off until the next window.
        st.note_upgrade_check(300_002);
        assert!(!st.upgrade_due(300_002 + UPGRADE_CHECK_EVERY_MS - 1));
        assert!(st.upgrade_due(300_002 + UPGRADE_CHECK_EVERY_MS));
    }

    #[test]
    fn identity_verification_rejects_impostor_or_rotated_wrong_key() {
        assert_eq!(
            verify_hub_identity("d-desk", Some("pk-1"), "d-desk", Some("pk-1")),
            Ok(())
        );
        assert!(verify_hub_identity("d-desk", Some("pk-1"), "d-other", Some("pk-1")).is_err());
        assert!(verify_hub_identity("d-desk", Some("pk-1"), "d-desk", Some("pk-evil")).is_err());
        assert!(verify_hub_identity("d-desk", Some("pk-1"), "d-desk", None).is_err());
        assert_eq!(verify_hub_identity("d-desk", None, "d-desk", None), Ok(()));
    }

    #[test]
    fn endpoint_validation_allows_lan_tailscale_and_https_cloudflare_only() {
        assert_eq!(
            validate_peer_endpoint("192.168.1.20:18766"),
            Ok(("192.168.1.20:18766".into(), TransportPath::LanDirect))
        );
        assert_eq!(
            validate_peer_endpoint("100.100.10.2:18766"),
            Ok(("100.100.10.2:18766".into(), TransportPath::Tailscale))
        );
        assert_eq!(
            validate_peer_endpoint("desk.tail123.ts.net"),
            Ok(("desk.tail123.ts.net:18766".into(), TransportPath::Tailscale))
        );
        assert_eq!(
            validate_peer_endpoint("https://fleet.example.com/"),
            Ok((
                "https://fleet.example.com".into(),
                TransportPath::Cloudflare
            ))
        );
        assert_eq!(
            validate_peer_endpoint("https://192.168.1.20:18766"),
            Ok(("192.168.1.20:18766".into(), TransportPath::LanDirect))
        );
        assert_eq!(
            validate_peer_endpoint("https://100.100.10.2:18766"),
            Ok(("100.100.10.2:18766".into(), TransportPath::Tailscale))
        );
        assert_eq!(
            candidate_base_url("192.168.1.20:18766"),
            "https://192.168.1.20:18766"
        );
        assert_eq!(
            candidate_base_url("http://192.168.1.20:18766"),
            "http://192.168.1.20:18766"
        );
        assert!(validate_peer_endpoint("http://8.8.8.8:18766").is_err());
        assert!(validate_peer_endpoint("http://desk.example.com:18766").is_err());
        assert!(validate_peer_endpoint("https://8.8.8.8:443").is_err());
    }

    #[test]
    fn peer_store_roundtrips_without_secrets_and_unpair_removes() {
        let dir = std::env::temp_dir().join(format!("grokhub-peers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rec = PeerIdentityRecord {
            hub_id: "d-desk".into(),
            hub_name: "Desk".into(),
            public_key: Some("pk-desk".into()),
            key_fingerprint: Some(key_fingerprint("pk-desk")),
            last_address: "192.168.1.20:18766".into(),
            lan_addresses: vec![],
            tailscale_addresses: vec![],
            tailscale_dns_name: None,
            cloudflare_url: None,
            joined_at: 123,
            mesh_link: false,
            os: None,
        };
        upsert_peer(&dir, rec.clone()).unwrap();
        let loaded = load_peers(&dir);
        assert_eq!(loaded, vec![rec]);
        assert!(remove_peer(&dir, "d-desk").unwrap().is_empty());
        assert!(!dir.join(PEERS_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fleet_lease_defers_headless_to_live_shell() {
        let shell = FleetLease {
            owner: FleetLeaseOwner::Shell,
            pid: 10,
            beat_ms: 1_000,
        };
        assert!(!headless_fleet_may_run(Some(&shell), 20, 45_999));
        assert!(headless_fleet_may_run(Some(&shell), 20, 46_000));
        let headless = FleetLease {
            owner: FleetLeaseOwner::Headless,
            pid: 20,
            beat_ms: 1_000,
        };
        assert!(headless_fleet_may_run(Some(&headless), 20, 10_000));
        assert!(!headless_fleet_may_run(Some(&headless), 21, 10_000));
    }
}
