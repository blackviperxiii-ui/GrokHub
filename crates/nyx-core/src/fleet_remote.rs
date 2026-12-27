//! Remote Fleet transport detection, settings, and hub-only tunnel config
//! for Tailscale, Cloudflare Zero Trust WARP, and Cloudflare Tunnel + Access.
//!
//! Pure parsers and config validators live here so unit tests verify detection,
//! hub-only tunnel ingress generation, Access challenge handling, and default
//! off settings with literal fixtures and zero live CLI/network side effects.

use std::ffi::{OsStr, OsString};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fleet_lan::{is_other_network, live_ifaces_passive, NetIface};
use crate::fleet_reconnect::{parse_tailscale_status_json, TailscalePeer};
use crate::proc_util;
use crate::state::write_private_synced;

const TAILSCALE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const TAILSCALE_PROBE_CAP: u64 = 512 * 1024;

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

/// Distinct Tailscale client states the Devices card can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TailscaleLinkState {
    #[default]
    NotInstalled,
    ServiceUnreachable,
    Stopped,
    NeedsLogin,
    Running,
    CheckFailed,
}

/// Detected Tailscale client + tailnet peer summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleClientStatus {
    pub installed: bool,
    pub running: bool,
    #[serde(default)]
    pub state: TailscaleLinkState,
    pub self_dns_name: Option<String>,
    pub self_ips: Vec<String>,
    pub online_peers: usize,
    #[serde(skip)]
    pub peers: Vec<TailscalePeer>,
}

impl Default for TailscaleClientStatus {
    fn default() -> Self {
        Self {
            installed: false,
            running: false,
            state: TailscaleLinkState::NotInstalled,
            self_dns_name: None,
            self_ips: Vec::new(),
            online_peers: 0,
            peers: Vec::new(),
        }
    }
}

fn tailscale_bin_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["tailscale.exe", "tailscale"]
    }
    #[cfg(not(windows))]
    {
        &["tailscale"]
    }
}

fn is_cli_file(path: &Path) -> bool {
    path.is_file()
}

/// OS install locations checked after PATH.
pub fn tailscale_fallback_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        paths.push(PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe"));
        paths.push(PathBuf::from(
            r"C:\Program Files (x86)\Tailscale\tailscale.exe",
        ));
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            paths.push(
                PathBuf::from(program_files)
                    .join("Tailscale")
                    .join("tailscale.exe"),
            );
        }
        if let Some(program_files_x86) = std::env::var_os("ProgramFiles(x86)") {
            paths.push(
                PathBuf::from(program_files_x86)
                    .join("Tailscale")
                    .join("tailscale.exe"),
            );
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            paths.push(PathBuf::from(local).join("Tailscale").join("tailscale.exe"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        paths.push(PathBuf::from(
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ));
        paths.push(PathBuf::from("/opt/homebrew/bin/tailscale"));
        paths.push(PathBuf::from("/usr/local/bin/tailscale"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        paths.push(PathBuf::from("/usr/bin/tailscale"));
        paths.push(PathBuf::from("/usr/local/bin/tailscale"));
    }
    paths
}

/// PATH first, then the given fallback files.
pub fn find_tailscale_cli_from(path_var: Option<&OsStr>, fallbacks: &[PathBuf]) -> Option<PathBuf> {
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for name in tailscale_bin_names() {
                let candidate = dir.join(name);
                if is_cli_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    fallbacks.iter().find(|path| is_cli_file(path)).cloned()
}

/// Shared Tailscale CLI finder used by fleet detection, hub join, and cert fetch.
pub fn find_tailscale_cli() -> Option<PathBuf> {
    let path_var: Option<OsString> = std::env::var_os("PATH");
    find_tailscale_cli_from(path_var.as_deref(), &tailscale_fallback_paths())
}

/// CLI path, or the bare name so a last-chance PATH spawn still runs.
pub fn tailscale_cli_or_name() -> PathBuf {
    find_tailscale_cli().unwrap_or_else(|| PathBuf::from(tailscale_bin_names()[0]))
}

fn tailscale_adapter_present(ifaces: &[NetIface]) -> bool {
    ifaces.iter().any(|iface| {
        let name = iface.name.to_ascii_lowercase();
        name == "tailscale0" || name.contains("tailscale")
    })
}

fn json_object(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .filter(Value::is_object)
        .or_else(|| {
            let start = trimmed.find('{')?;
            let end = trimmed.rfind('}')?;
            (end > start)
                .then(|| serde_json::from_str::<Value>(&trimmed[start..=end]).ok())
                .flatten()
                .filter(Value::is_object)
        })
}

fn fill_from_status_json(text: &str, val: &Value) -> TailscaleClientStatus {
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
    let json_text = serde_json::to_string(val).unwrap_or_else(|_| text.to_string());
    let peers = parse_tailscale_status_json(&json_text);
    let online_peers = peers.iter().filter(|p| p.online).count();
    TailscaleClientStatus {
        installed: true,
        running: false,
        state: TailscaleLinkState::Stopped,
        self_dns_name,
        self_ips,
        online_peers,
        peers,
    }
}

fn state_from_backend(backend: &str) -> TailscaleLinkState {
    if backend.eq_ignore_ascii_case("Running") {
        TailscaleLinkState::Running
    } else if backend.eq_ignore_ascii_case("NeedsLogin")
        || backend.eq_ignore_ascii_case("NeedsMachineAuth")
    {
        TailscaleLinkState::NeedsLogin
    } else if backend.eq_ignore_ascii_case("Stopped") || backend.eq_ignore_ascii_case("NoState") {
        TailscaleLinkState::Stopped
    } else {
        TailscaleLinkState::CheckFailed
    }
}

fn text_has_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

fn installed_status(state: TailscaleLinkState) -> TailscaleClientStatus {
    TailscaleClientStatus {
        installed: true,
        running: state == TailscaleLinkState::Running,
        state,
        ..Default::default()
    }
}

/// Classify a Tailscale probe from CLI presence, adapter proof, timeout, and captured streams.
pub fn classify_tailscale_probe(
    cli_found: bool,
    adapter_present: bool,
    timed_out: bool,
    _success: bool,
    stdout: &str,
    stderr: &str,
) -> TailscaleClientStatus {
    if !cli_found && !adapter_present {
        return TailscaleClientStatus::default();
    }
    if !cli_found || timed_out {
        return installed_status(TailscaleLinkState::CheckFailed);
    }

    if let Some(val) = json_object(stdout).or_else(|| json_object(stderr)) {
        let source = if json_object(stdout).is_some() {
            stdout
        } else {
            stderr
        };
        let backend = val
            .get("BackendState")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut status = fill_from_status_json(source, &val);
        status.state = state_from_backend(backend);
        status.running = status.state == TailscaleLinkState::Running;
        return status;
    }

    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    if text_has_any(
        &combined,
        &[
            "failed to connect to local tailscaled",
            "failed to connect to local tailscale",
            "is the tailscale service running",
            "tailscaled is not running",
            "cannot connect to local tailscaled",
        ],
    ) {
        return installed_status(TailscaleLinkState::ServiceUnreachable);
    }
    if text_has_any(
        &combined,
        &["needslogin", "needs login", "logged out", "not logged in"],
    ) {
        return installed_status(TailscaleLinkState::NeedsLogin);
    }
    if text_has_any(
        &combined,
        &["tailscale is stopped", "backendstate\": \"stopped"],
    ) {
        return installed_status(TailscaleLinkState::Stopped);
    }
    if stdout.trim().is_empty() && stderr.trim().is_empty() {
        return installed_status(TailscaleLinkState::CheckFailed);
    }
    installed_status(TailscaleLinkState::CheckFailed)
}

/// Probe Tailscale using an explicit PATH and fallback list. Tests pass a stub CLI here.
pub fn detect_tailscale_from(
    path_var: Option<&OsStr>,
    fallbacks: &[PathBuf],
    ifaces: &[NetIface],
) -> TailscaleClientStatus {
    let adapter = tailscale_adapter_present(ifaces);
    let Some(cli) = find_tailscale_cli_from(path_var, fallbacks) else {
        return classify_tailscale_probe(false, adapter, false, false, "", "");
    };
    let mut cmd = proc_util::command(&cli);
    cmd.args(["status", "--json"]);
    match proc_util::capture_within(&mut cmd, TAILSCALE_PROBE_TIMEOUT, TAILSCALE_PROBE_CAP) {
        Some(captured) => classify_tailscale_probe(
            true,
            adapter,
            false,
            captured.success,
            &captured.stdout,
            &captured.stderr,
        ),
        None => classify_tailscale_probe(true, adapter, true, false, "", ""),
    }
}

/// Live Tailscale detection: PATH, OS fallbacks, then `tailscale status --json`.
pub fn detect_tailscale() -> TailscaleClientStatus {
    let path_var = std::env::var_os("PATH");
    detect_tailscale_from(
        path_var.as_deref(),
        &tailscale_fallback_paths(),
        &live_ifaces_passive(),
    )
}

/// Parse `tailscale status --json` stdout (`None` when CLI is absent/unreachable).
pub fn parse_tailscale_status(raw: Option<&str>) -> TailscaleClientStatus {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return TailscaleClientStatus::default();
    };
    classify_tailscale_probe(true, false, false, true, text, "")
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
        assert_eq!(status.state, TailscaleLinkState::Running);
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

    fn write_stub(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        }
        path
    }

    #[test]
    fn finder_returns_cli_that_exists_only_at_a_fallback_path() {
        let dir =
            std::env::temp_dir().join(format!("nyx-ts-fallback-{}-{}", std::process::id(), "only"));
        let _ = std::fs::remove_dir_all(&dir);
        let stub = write_stub(&dir, "tailscale", "#!/bin/sh\nexit 0\n");
        let found =
            find_tailscale_cli_from(Some(std::ffi::OsStr::new("")), std::slice::from_ref(&stub));
        assert_eq!(found.as_deref(), Some(stub.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finder_prefers_path_over_fallback_and_returns_none_when_missing() {
        let dir = std::env::temp_dir().join(format!("nyx-ts-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path_dir = dir.join("path");
        let fallback_dir = dir.join("fallback");
        let on_path = write_stub(&path_dir, "tailscale", "#!/bin/sh\nexit 0\n");
        let fallback = write_stub(&fallback_dir, "tailscale", "#!/bin/sh\nexit 0\n");
        let found = find_tailscale_cli_from(Some(path_dir.as_os_str()), &[fallback]);
        assert_eq!(found.as_deref(), Some(on_path.as_path()));
        assert_eq!(
            find_tailscale_cli_from(Some(std::ffi::OsStr::new("")), &[]),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn probe(
        cli_found: bool,
        adapter_present: bool,
        timed_out: bool,
        success: bool,
        stdout: &str,
        stderr: &str,
    ) -> TailscaleClientStatus {
        classify_tailscale_probe(
            cli_found,
            adapter_present,
            timed_out,
            success,
            stdout,
            stderr,
        )
    }

    #[test]
    fn classify_not_installed_when_cli_and_adapter_are_absent() {
        let status = probe(false, false, false, false, "", "");
        assert_eq!(status.state, TailscaleLinkState::NotInstalled);
        assert!(!status.installed);
        assert!(!status.running);
    }

    #[test]
    fn classify_adapter_without_cli_is_installed_check_failed() {
        let status = probe(false, true, false, false, "", "");
        assert_eq!(status.state, TailscaleLinkState::CheckFailed);
        assert!(status.installed);
        assert!(!status.running);
    }

    #[test]
    fn classify_timeout_is_check_failed_not_missing() {
        let status = probe(true, false, true, false, "", "");
        assert_eq!(status.state, TailscaleLinkState::CheckFailed);
        assert!(status.installed);
        assert!(!status.running);
    }

    #[test]
    fn classify_service_unreachable_from_daemon_stderr() {
        let status = probe(
            true,
            false,
            false,
            false,
            "",
            "failed to connect to local tailscaled; it doesn't appear to be running",
        );
        assert_eq!(status.state, TailscaleLinkState::ServiceUnreachable);
        assert!(status.installed);
        assert!(!status.running);
    }

    #[test]
    fn classify_stopped_from_backend_state() {
        let json = r#"{"BackendState":"Stopped","Self":{"DNSName":"","TailscaleIPs":[]}}"#;
        let status = probe(true, false, false, false, json, "");
        assert_eq!(status.state, TailscaleLinkState::Stopped);
        assert!(status.installed);
        assert!(!status.running);
    }

    #[test]
    fn classify_needs_login_from_backend_state() {
        let json = r#"{"BackendState":"NeedsLogin"}"#;
        let status = probe(true, false, false, false, json, "Logged out.");
        assert_eq!(status.state, TailscaleLinkState::NeedsLogin);
        assert!(status.installed);
        assert!(!status.running);
    }

    #[test]
    fn classify_running_keeps_self_name_from_nonzero_json() {
        let json = r#"{
            "BackendState": "Running",
            "Self": {
                "DNSName": "laptop.tailnet.ts.net.",
                "TailscaleIPs": ["100.64.0.5"]
            },
            "Peer": {}
        }"#;
        let status = probe(true, false, false, false, json, "warning: something");
        assert_eq!(status.state, TailscaleLinkState::Running);
        assert!(status.installed);
        assert!(status.running);
        assert_eq!(
            status.self_dns_name.as_deref(),
            Some("laptop.tailnet.ts.net")
        );
    }

    #[test]
    fn detect_uses_cli_found_only_at_fallback_path() {
        let dir = std::env::temp_dir().join(format!("nyx-ts-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let json = r#"{"BackendState":"Running","Self":{"DNSName":"box.tailnet.ts.net.","TailscaleIPs":["100.64.0.9"]},"Peer":{}}"#;
        let stub = if cfg!(windows) {
            let batch = format!("@echo off\r\necho {json}\r\n");
            write_stub(&dir, "tailscale.cmd", &batch)
        } else {
            let script = format!("#!/bin/sh\nprintf '%s\\n' '{json}'\n");
            write_stub(&dir, "tailscale", &script)
        };
        let status = detect_tailscale_from(Some(std::ffi::OsStr::new("")), &[stub], &[]);
        assert_eq!(status.state, TailscaleLinkState::Running);
        assert!(status.running);
        assert_eq!(status.self_dns_name.as_deref(), Some("box.tailnet.ts.net"));
        let _ = std::fs::remove_dir_all(&dir);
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
