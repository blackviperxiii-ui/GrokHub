//! Tauri desktop commands for remote Fleet links (Tailscale, Cloudflare Zero
//! Trust WARP private networking, and optional hub-only Cloudflare Tunnel).
//!
//! Uses bounded `proc_util` CLI probes (2 s timeout) so neither Tailscale nor
//! Cloudflare tools block the UI thread or require elevated permissions.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nyx_core::fleet_lan::live_ifaces_passive;
use nyx_core::fleet_remote::{
    build_remote_fleet_view, load_remote_settings, normalize_tunnel_hostname,
    parse_cloudflared_version, parse_tailscale_status, parse_warp_status, save_remote_settings,
    CloudflaredStatus, RemoteFleetView, TailscaleClientStatus, WarpClientStatus,
};
use nyx_core::DEFAULT_PORT;
use tauri::State;

use crate::{hub_join, hub_share, off_main, ShellState};

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_CAP: u64 = 512 * 1024;

fn run_probe(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = nyx_core::proc_util::command(program);
    cmd.args(args);
    nyx_core::proc_util::hide_windows_console(&mut cmd);
    nyx_core::proc_util::output_within(&mut cmd, PROBE_TIMEOUT, PROBE_CAP)
}

pub fn detect_tailscale() -> TailscaleClientStatus {
    let raw = run_probe("tailscale", &["status", "--json"]);
    parse_tailscale_status(raw.as_deref())
}

pub fn detect_warp() -> WarpClientStatus {
    let raw = run_probe("warp-cli", &["status"]);
    parse_warp_status(raw.as_deref(), &live_ifaces_passive())
}

pub fn detect_cloudflared() -> CloudflaredStatus {
    let raw = run_probe("cloudflared", &["--version"]);
    parse_cloudflared_version(raw.as_deref())
}

pub fn current_view(config_dir: &Path, hub_port: u16) -> RemoteFleetView {
    let settings = load_remote_settings(config_dir);
    let ts = detect_tailscale();
    let warp = detect_warp();
    let cf = detect_cloudflared();
    build_remote_fleet_view(
        &settings,
        nyx_core::offline::enabled(),
        ts,
        warp,
        cf,
        hub_port,
    )
}

pub fn toggle_away_from_home(
    config_dir: &Path,
    hub_port: u16,
    on: bool,
) -> Result<RemoteFleetView, String> {
    let mut settings = load_remote_settings(config_dir);
    settings.away_from_home = on;
    save_remote_settings(config_dir, &settings)?;
    hub_join::notify_wake();
    Ok(current_view(config_dir, hub_port))
}

pub fn configure_cloudflare_tunnel(
    config_dir: &Path,
    hub_port: u16,
    enabled: bool,
    hostname: Option<String>,
) -> Result<RemoteFleetView, String> {
    let mut settings = load_remote_settings(config_dir);
    let cleaned = match hostname.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(normalize_tunnel_hostname(raw)?),
        None => None,
    };
    if enabled && cleaned.is_none() {
        return Err("Enter your Cloudflare Tunnel hostname before turning publishing on.".into());
    }
    settings.tunnel_enabled = enabled;
    settings.tunnel_hostname = cleaned;
    save_remote_settings(config_dir, &settings)?;
    Ok(current_view(config_dir, hub_port))
}

#[tauri::command]
pub(crate) async fn get_remote_fleet_status(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<RemoteFleetView, String> {
    let dir = state.config_dir.clone();
    let port = share.view().port;
    let port = if port == 0 { DEFAULT_PORT } else { port };
    off_main(move || current_view(&dir, port)).await
}

#[tauri::command]
pub(crate) async fn set_away_from_home(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
    on: bool,
) -> Result<RemoteFleetView, String> {
    let dir = state.config_dir.clone();
    let port = share.view().port;
    let port = if port == 0 { DEFAULT_PORT } else { port };
    off_main(move || toggle_away_from_home(&dir, port, on)).await?
}

#[tauri::command]
pub(crate) async fn set_cloudflare_tunnel(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
    enabled: bool,
    hostname: Option<String>,
) -> Result<RemoteFleetView, String> {
    let dir = state.config_dir.clone();
    let port = share.view().port;
    let port = if port == 0 { DEFAULT_PORT } else { port };
    off_main(move || configure_cloudflare_tunnel(&dir, port, enabled, hostname)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_and_tunnel_config_persist_cleanly_without_opening_ports() {
        let dir = std::env::temp_dir().join(format!("nyx-tauri-remote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let initial = current_view(&dir, 18766);
        assert!(!initial.away_from_home);
        assert!(!initial.tunnel_enabled);

        let after_on = toggle_away_from_home(&dir, 18766, true).unwrap();
        assert!(after_on.away_from_home);

        // Enabling without hostname refuses cleanly.
        assert!(configure_cloudflare_tunnel(&dir, 18766, true, None).is_err());

        // Temporary trycloudflare.com URLs are refused.
        assert!(configure_cloudflare_tunnel(
            &dir,
            18766,
            true,
            Some("https://demo.trycloudflare.com".into()),
        )
        .is_err());

        let with_tunnel =
            configure_cloudflare_tunnel(&dir, 18766, true, Some("hub.example.com".into()))
                .unwrap();
        assert!(with_tunnel.tunnel_enabled);
        assert_eq!(
            with_tunnel.tunnel_hostname.as_deref(),
            Some("https://hub.example.com")
        );
        assert!(with_tunnel
            .hub_ingress_preview
            .as_deref()
            .unwrap()
            .contains("http://127.0.0.1:18766"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
