//! Web access, LAN sharing, device pairing, Fleet machines, and hub join IPC commands.

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager, State};

#[cfg(desktop)]
use crate::{agent, companions, fleet, hub_join, hub_share};
use crate::{
    capabilities, off_main, off_main_in_turn, remote, remote_call, remote_devices, ShellState,
};

#[tauri::command]
pub(crate) async fn get_web_access(
    state: State<'_, ShellState>,
    web: State<'_, Arc<remote::WebAccess>>,
) -> Result<remote::WebAccessView, String> {
    let dir = state.config_dir.clone();
    let web = Arc::clone(&web);
    off_main(move || {
        let mut view = web.view();
        view.lan_allowed = nyx_core::fleet_lan::lan_bind_allowed(&dir);
        view
    })
    .await
}

pub(crate) fn set_lan_listeners_in(
    config_dir: &Path,
    allow: bool,
    web: Option<&remote::WebAccess>,
    #[cfg(desktop)] share: Option<&hub_share::HubShare>,
    #[cfg(desktop)] companions: Option<&companions::Companions>,
) -> Result<bool, String> {
    nyx_core::fleet_lan::set_lan_bind_allowed(config_dir, allow)?;
    if !allow {
        if let Some(web) = web {
            web.stop();
        }
        #[cfg(desktop)]
        if let Some(companions) = companions {
            companions.set_web_origin(None);
            let _ = companions.stop();
        }
        #[cfg(desktop)]
        if let Some(share) = share {
            let _ = share.stop_listener();
        }
    }
    #[cfg(desktop)]
    if allow {
        let rebind_share = || share.map_or(Ok(()), hub_share::HubShare::rebind);
        // Sharing goes first: its listener can move back at once.
        let moved =
            rebind_share().and_then(|()| companions.map_or(Ok(()), companions::Companions::rebind));
        if let Err(e) = moved {
            nyx_core::fleet_lan::set_lan_bind_allowed(config_dir, false)?;
            if let Err(back) = rebind_share() {
                eprintln!("hub: {back}");
            }
            return Err(e);
        }
    }
    Ok(allow)
}

#[tauri::command]
pub(crate) async fn get_lan_listeners(state: State<'_, ShellState>) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_core::fleet_lan::lan_bind_allowed(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_lan_listeners(app: AppHandle, allow: bool) -> Result<bool, String> {
    let config_dir = app.state::<ShellState>().config_dir.clone();
    off_main(move || {
        let web = app.try_state::<Arc<remote::WebAccess>>();
        #[cfg(desktop)]
        let share = app.try_state::<Arc<hub_share::HubShare>>();
        #[cfg(desktop)]
        let companions = app.try_state::<Arc<companions::Companions>>();
        set_lan_listeners_in(
            &config_dir,
            allow,
            web.as_deref().map(Arc::as_ref),
            #[cfg(desktop)]
            share.as_deref().map(Arc::as_ref),
            #[cfg(desktop)]
            companions.as_deref().map(Arc::as_ref),
        )
    })
    .await?
}

/// Settings → Web access. On: serve the web app with a new pairing code
/// (loopback `127.0.0.1` by default, or `0.0.0.0` when `allowLanListeners` is on).
/// Off: every paired browser is dropped.
#[tauri::command]
pub(crate) async fn set_web_access(
    app: AppHandle,
    web: State<'_, Arc<remote::WebAccess>>,
    on: bool,
) -> Result<remote::WebAccessView, String> {
    capabilities::needs(capabilities::current().web_access, "Web access")?;
    let web = Arc::clone(&web);
    let config_dir = app.state::<ShellState>().config_dir.clone();
    off_main(move || {
        if !on {
            web.stop();
            #[cfg(desktop)]
            if let Some(companions) = app.try_state::<Arc<companions::Companions>>() {
                companions.set_web_origin(None);
            }
            let mut view = web.view();
            view.lan_allowed = nyx_core::fleet_lan::lan_bind_allowed(&config_dir);
            return Ok(view);
        }
        let dispatch_app = app.clone();
        let dispatch: remote::Dispatch =
            Arc::new(move |command, args| remote_call(&dispatch_app, command, &args));
        let assets_app = app.clone();
        let assets: remote::Assets = Arc::new(move |path| {
            assets_app
                .asset_resolver()
                .get(path.to_string())
                .map(|asset| (asset.bytes, asset.mime_type))
        });
        let bind = nyx_core::fleet_lan::bind_ip_for(&config_dir);
        let mut view = web.start(bind, remote::PORT, Some(&config_dir), dispatch, assets)?;
        view.lan_allowed = nyx_core::fleet_lan::lan_bind_allowed(&config_dir);
        #[cfg(desktop)]
        if let Some(companions) = app.try_state::<Arc<companions::Companions>>() {
            companions.set_web_origin(web.primary_origin());
            web.set_companion_port(companions.active_port());
        }
        Ok(view)
    })
    .await?
}

/// The Devices page (desktop only; not a web command): this computer, web
/// access, the browsers paired right now and the remembered phones.
#[tauri::command]
pub(crate) async fn get_devices(
    state: State<'_, ShellState>,
    web: State<'_, Arc<remote::WebAccess>>,
) -> Result<remote_devices::DevicesView, String> {
    let web = Arc::clone(&web);
    let dir = state.config_dir.clone();
    off_main(move || {
        web.load_store(&dir);
        web.devices()
    })
    .await
}

/// Devices → Forget one remembered phone immediately. Desktop only.
#[tauri::command]
pub(crate) async fn forget_device(
    state: State<'_, ShellState>,
    web: State<'_, Arc<remote::WebAccess>>,
    id: String,
) -> Result<remote_devices::DevicesView, String> {
    let web = Arc::clone(&web);
    let dir = state.config_dir.clone();
    off_main_in_turn(move || {
        web.load_store(&dir);
        web.forget_device(&id)
    })
    .await
}

/// Devices → Sign out all browsers: a new pairing code ends every pairing.
#[tauri::command]
pub(crate) async fn forget_all_devices(
    state: State<'_, ShellState>,
    web: State<'_, Arc<remote::WebAccess>>,
) -> Result<remote_devices::DevicesView, String> {
    let web = Arc::clone(&web);
    let dir = state.config_dir.clone();
    off_main_in_turn(move || {
        web.load_store(&dir);
        web.forget_all()
    })
    .await
}

/// Devices → Start share: whether this computer's LAN hub is on, its pairing
/// code and the computers paired with it. Desktop only. Each of the four
/// can write `hub-state.json`, so none runs on the main thread.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_share(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_share::ShareView, String> {
    let share = Arc::clone(&share);
    off_main(move || share.view()).await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn start_share(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_share::ShareView, String> {
    let share = Arc::clone(&share);
    off_main(move || share.start()).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn stop_share(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_share::ShareView, String> {
    let share = Arc::clone(&share);
    off_main(move || share.stop()).await
}

/// The Fleet page's machines: this computer, read now, then the last card
/// each paired computer sent to this computer's hub. Reads `/proc`, so off
/// the main thread. Desktop only.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn fleet_machines(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<Vec<fleet::Machine>, String> {
    let share = Arc::clone(&share);
    off_main(move || {
        let now = nyx_core::now_ms();
        let (id, name, held, heartbeats) = share.fleet_with_liveness();
        let local = fleet::local_card_with_compute(&id, &name, share.compute_status(), now);
        fleet::machines_with_liveness(local, held, &heartbeats, now)
    })
    .await
}

/// The Fleet page's subscription rows this computer can read: Claude Code's
/// local transcripts and the last Grok plan room. Reads files, so off the
/// main thread. Desktop only.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn fleet_usage() -> Result<fleet::Usage, String> {
    off_main(|| fleet::usage(fleet::claude_dir().as_deref(), nyx_core::now_ms())).await
}

/// The Fleet page's rows the user fills in (Cursor, Antigravity). Desktop only.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_fleet_rows(
    state: State<'_, ShellState>,
) -> Result<Vec<fleet::ManualRow>, String> {
    let config_dir = state.config_dir.clone();
    off_main(move || fleet::manual_rows(&config_dir)).await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn set_fleet_row(
    state: State<'_, ShellState>,
    row: fleet::ManualRow,
) -> Result<Vec<fleet::ManualRow>, String> {
    let config_dir = state.config_dir.clone();
    off_main(move || fleet::set_manual_row(&config_dir, row, nyx_core::now_ms())).await?
}

/// Devices → Join another computer: the hub this computer sends its machine
/// card to, if any. Desktop only; the browser never reaches these.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_hub_join(
    state: State<'_, ShellState>,
) -> Result<hub_join::JoinView, String> {
    let config_dir = state.config_dir.clone();
    off_main(move || hub_join::view(&config_dir)).await
}

/// Pair with another computer's hub and send this computer's card right
/// away. Dials the LAN, so off the main thread.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn join_hub(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
    address: String,
    code: String,
    cf_access_id: Option<String>,
    cf_access_secret: Option<String>,
) -> Result<hub_join::JoinView, String> {
    let config_dir = state.config_dir.clone();
    let share = Arc::clone(&share);
    off_main(move || {
        let (id, name, _) = share.fleet();
        let cf = cf_access_id
            .as_deref()
            .zip(cf_access_secret.as_deref())
            .filter(|(a, b)| !a.trim().is_empty() && !b.trim().is_empty());
        hub_join::join_with_access(
            &config_dir,
            &address,
            &code,
            cf,
            (&id, &name),
            nyx_core::now_ms(),
        )?;
        hub_join::send_now(&config_dir, &share);
        Ok(hub_join::view(&config_dir))
    })
    .await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn leave_hub(state: State<'_, ShellState>) -> Result<hub_join::JoinView, String> {
    let config_dir = state.config_dir.clone();
    off_main(move || hub_join::leave(&config_dir)).await?
}

/// Nearby Fleet shares found on the LAN (mDNS) and over Tailscale when
/// "Connect away from home" is enabled. Desktop only.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn nearby_shares(
    state: State<'_, ShellState>,
) -> Result<Vec<nyx_core::NearbyShare>, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_join::discover_nearby_all(&dir)).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn new_share_code(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_share::ShareView, String> {
    let share = Arc::clone(&share);
    off_main(move || share.new_code()).await
}

/// The chat's device glance: "Sharing" while this computer's hub is on, or
/// the newest screenshot, from desktop control in any chat or from a paired
/// computer. Memory only; `None` hides it. Desktop only. Copying and
/// checking frames of up to 400 KB runs off the main thread.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_device_glance(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<Option<hub_share::DeviceGlance>, String> {
    let chats: Vec<Arc<agent::Session>> = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    let share = Arc::clone(&share);
    off_main(move || {
        let (sharing, theirs) = share.glance();
        let frames = chats
            .iter()
            .filter_map(|chat| chat.stamped_frame())
            .chain(theirs);
        hub_share::device_glance(sharing, frames)
    })
    .await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_sync_status(
    state: State<'_, ShellState>,
) -> Result<nyx_core::sync_status::SyncStatusSnapshot, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_join::sync_status_snapshot(&dir)).await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn sync_all_fleet_peers(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<nyx_core::sync_status::SyncStatusSnapshot, String> {
    let dir = state.config_dir.clone();
    let local_id = share.fleet().0;
    off_main(move || hub_join::sync_all_now(&dir, &local_id)).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn set_fleet_peer_paused(
    state: State<'_, ShellState>,
    hub_id: String,
    paused: bool,
) -> Result<nyx_core::sync_status::SyncStatusSnapshot, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_join::set_peer_paused(&dir, &hub_id, paused)).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_sync_settings(
    state: State<'_, ShellState>,
) -> Result<nyx_core::sync_settings::SyncSettings, String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_core::sync_settings::load_sync_settings(&dir)).await
}

fn parse_sync_category(raw: &str) -> Result<nyx_core::sync_settings::SyncCategory, String> {
    use nyx_core::sync_settings::SyncCategory;
    match raw.trim() {
        "chats" => Ok(SyncCategory::Chats),
        "attachments" => Ok(SyncCategory::Attachments),
        "memory" => Ok(SyncCategory::Memory),
        "skills" => Ok(SyncCategory::Skills),
        "preferences" => Ok(SyncCategory::Preferences),
        "workboard" => Ok(SyncCategory::Workboard),
        "notifications" => Ok(SyncCategory::Notifications),
        "printLab" | "print_lab" => Ok(SyncCategory::PrintLab),
        "learning" => Ok(SyncCategory::Learning),
        "routines" => Ok(SyncCategory::Routines),
        "savedLocations" | "saved_locations" => Ok(SyncCategory::SavedLocations),
        other => Err(format!("Unknown sync category: {other}")),
    }
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn set_sync_category(
    state: State<'_, ShellState>,
    category: String,
    on: bool,
) -> Result<nyx_core::sync_settings::SyncSettings, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let cat = parse_sync_category(&category)?;
        let next = nyx_core::sync_settings::set_category_enabled(&dir, cat, on)?;
        // Keep Sync 05 mesh-collection gates in lockstep with Devices → What syncs.
        if let Some(mesh_cat) = match cat {
            nyx_core::sync_settings::SyncCategory::Workboard => {
                Some(nyx_core::mesh_collections::SyncCategory::Workboard)
            }
            nyx_core::sync_settings::SyncCategory::Notifications => {
                Some(nyx_core::mesh_collections::SyncCategory::Notices)
            }
            nyx_core::sync_settings::SyncCategory::PrintLab => {
                Some(nyx_core::mesh_collections::SyncCategory::PrintLab)
            }
            nyx_core::sync_settings::SyncCategory::Learning => {
                Some(nyx_core::mesh_collections::SyncCategory::Learning)
            }
            nyx_core::sync_settings::SyncCategory::Routines => {
                Some(nyx_core::mesh_collections::SyncCategory::Routines)
            }
            nyx_core::sync_settings::SyncCategory::Chats => {
                Some(nyx_core::mesh_collections::SyncCategory::ChatOrg)
            }
            _ => None,
        } {
            let _ = nyx_core::mesh_collections::set_category(&dir, mesh_cat, on);
        }
        if on {
            hub_join::notify_wake();
        }
        hub_join::emit_sync_status(&dir, true);
        Ok(next)
    })
    .await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn set_sync_attachment_max_mb(
    state: State<'_, ShellState>,
    mb: u32,
) -> Result<nyx_core::sync_settings::SyncSettings, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let next = nyx_core::sync_settings::set_attachment_max_mb(&dir, mb)?;
        hub_join::emit_sync_status(&dir, true);
        Ok(next)
    })
    .await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn set_sync_auto_download_attachments(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<nyx_core::sync_settings::SyncSettings, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let next = nyx_core::sync_settings::set_auto_download_attachments(&dir, on)?;
        hub_join::emit_sync_status(&dir, true);
        Ok(next)
    })
    .await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_sync_activity(
    state: State<'_, ShellState>,
    filter: String,
    peer_id: Option<String>,
    offset: usize,
    limit: usize,
) -> Result<nyx_core::sync_activity::ActivityPage, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let parsed = nyx_core::sync_activity::ActivityFilter::parse(&filter);
        nyx_core::sync_activity::query_activity(&dir, parsed, peer_id.as_deref(), offset, limit)
    })
    .await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn clear_sync_activity(state: State<'_, ShellState>) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_core::sync_activity::clear_activity(&dir)).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_sync_conflicts(
    state: State<'_, ShellState>,
) -> Result<Vec<nyx_core::hub_sync::SyncConflictCopy>, String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_core::sync_conflicts::list_unresolved_conflicts(&dir)).await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn resolve_sync_conflict(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
    conflict_id: String,
    choice: String,
) -> Result<Vec<nyx_core::hub_sync::SyncConflictCopy>, String> {
    let dir = state.config_dir.clone();
    let local_id = share.fleet().0;
    off_main(move || {
        let parsed = nyx_core::sync_conflicts::ConflictChoice::parse(&choice)
            .ok_or_else(|| format!("Invalid conflict choice: {choice}"))?;
        let store = nyx_core::amr::AmrStore::at(dir.join("amr"));
        let _ = nyx_core::sync_conflicts::resolve_conflict(
            &dir,
            &store,
            &conflict_id,
            parsed,
            &local_id,
            nyx_core::now_ms(),
        )?;
        hub_join::notify_wake();
        hub_join::emit_sync_status(&dir, true);
        Ok(nyx_core::sync_conflicts::list_unresolved_conflicts(&dir))
    })
    .await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_sync_item_history(
    state: State<'_, ShellState>,
    kind: String,
    item_id: String,
) -> Result<Vec<nyx_core::sync_conflicts::VersionHistoryEntry>, String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_core::sync_conflicts::list_version_history(&dir, &kind, &item_id)).await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_share_qr(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_share::ShareQrView, String> {
    let share = Arc::clone(&share);
    off_main(move || share.share_qr()).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn parse_pair_qr(
    raw: String,
) -> Result<nyx_core::pair_verify::PairQrPayload, String> {
    off_main(move || nyx_core::pair_verify::parse_pair_qr_payload(&raw)).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn start_verified_join(
    share: State<'_, Arc<hub_share::HubShare>>,
    address: String,
    code: String,
    cf_access_id: Option<String>,
    cf_access_secret: Option<String>,
    cert_fp: Option<String>,
) -> Result<hub_join::VerifiedJoinView, String> {
    let share = Arc::clone(&share);
    off_main(move || {
        let (id, name, _) = share.fleet();
        let cf = cf_access_id
            .as_deref()
            .zip(cf_access_secret.as_deref())
            .filter(|(a, b)| !a.trim().is_empty() && !b.trim().is_empty());
        hub_join::start_verified_join(&address, &code, cf, cert_fp.as_deref(), (&id, &name))
    })
    .await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn confirm_verified_join(
    state: State<'_, ShellState>,
    session_id: String,
    action: String,
) -> Result<hub_join::VerifiedJoinView, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_join::confirm_verified_join(&dir, &session_id, &action)).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn poll_verified_join(
    state: State<'_, ShellState>,
    session_id: String,
) -> Result<hub_join::VerifiedJoinView, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_join::poll_verified_join(&dir, &session_id)).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_share_pending_pair(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<Option<hub_share::PendingPairView>, String> {
    let share = Arc::clone(&share);
    off_main(move || share.pending_pair_view()).await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn confirm_share_pair(
    share: State<'_, Arc<hub_share::HubShare>>,
    session_id: String,
    accept: bool,
) -> Result<Option<hub_share::PendingPairView>, String> {
    let share = Arc::clone(&share);
    off_main(move || share.confirm_pending_pair(&session_id, accept)).await?
}

#[cfg(test)]
mod tests {
    #![cfg(desktop)]

    use super::*;
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::time::Duration;

    const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fleet-lan-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn free_port() -> u16 {
        TcpListener::bind((LOCAL, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn answers(ip: IpAddr, port: u16) -> bool {
        TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(5)).is_ok()
    }

    fn pair_companion(ip: IpAddr, port: u16, code: &str) -> String {
        let body = format!(r#"{{"code":"{code}","id":"desk","name":"Desk","platform":"linux"}}"#);
        let mut s = TcpStream::connect((ip, port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(
            s,
            "POST /node/v1/pair HTTP/1.0\r\nHost: {ip}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn turning_lan_on_opens_running_listeners_and_keeps_their_codes() {
        // A computer with no network has no other address to try.
        let Some(lan) = crate::remote::lan_ip() else {
            return;
        };
        let dir = temp("on");
        let share = hub_share::HubShare::following_lan_setting(&dir, free_port());
        let companions = companions::Companions::following_lan_setting(&dir, free_port());
        let shared = share.start().unwrap();
        let hosted = companions.start().unwrap();
        assert!(!shared.code.is_empty() && !hosted.code.is_empty());
        assert!(answers(LOCAL, shared.port) && answers(LOCAL, hosted.port));
        assert!(!answers(lan, shared.port) && !answers(lan, hosted.port));

        assert!(set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap());

        assert!(answers(lan, shared.port), "sharing stayed on loopback");
        assert!(answers(lan, hosted.port), "companions stayed on loopback");
        let now = share.view();
        assert_eq!(
            (now.on, now.port, &now.code),
            (true, shared.port, &shared.code)
        );
        assert_eq!(
            share.mesh_endpoint().map(|(port, _)| port),
            Some(shared.port)
        );
        let now = companions.view();
        assert_eq!(
            (now.on, now.port, &now.code),
            (true, hosted.port, &hosted.code)
        );

        // Asking again changes nothing.
        assert!(set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap());
        let out = pair_companion(lan, hosted.port, &hosted.code);
        assert!(out.contains(" 200 "), "{out}");
        let (status, out) = hub_share::HubShare::pair_for_test(shared.port, &shared.code, "Peer");
        assert_eq!(status, 200, "{out}");
        assert_eq!(share.view().peers[0].name, "Peer");

        set_lan_listeners_in(&dir, false, None, Some(&share), Some(&companions)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn turning_lan_on_leaves_stopped_listeners_off() {
        let dir = temp("off");
        let (share_port, host_port) = (free_port(), free_port());
        let share = hub_share::HubShare::following_lan_setting(&dir, share_port);
        let companions = companions::Companions::following_lan_setting(&dir, host_port);
        let lan = crate::remote::lan_ip().unwrap_or(LOCAL);

        set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap();
        assert!(!share.view().on && !companions.view().on);
        assert!(!answers(lan, share_port) && !answers(lan, host_port));

        set_lan_listeners_in(&dir, false, None, Some(&share), Some(&companions)).unwrap();
        share.start().unwrap();
        companions.start().unwrap();
        share.stop();
        companions.stop().unwrap();

        set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap();
        assert!(!share.view().on && !companions.view().on);
        assert!(!answers(lan, share_port) && !answers(lan, host_port));

        assert_eq!(share.start().unwrap().port, share_port);
        assert!(
            answers(lan, share_port),
            "the next start listens on the network"
        );
        share.stop_listener();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Linux refuses `0.0.0.0` while another socket holds the port on one address.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_taken_port_leaves_lan_off_and_both_listeners_running() {
        let Some(lan) = crate::remote::lan_ip() else {
            return;
        };
        let dir = temp("taken");
        let share = hub_share::HubShare::following_lan_setting(&dir, free_port());
        let companions = companions::Companions::following_lan_setting(&dir, free_port());
        let shared = share.start().unwrap();
        let hosted = companions.start().unwrap();
        let taken = TcpListener::bind((lan, hosted.port)).unwrap();

        assert_eq!(
            set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)),
            Err(format!(
                "Companions could not open port {} on this computer's network.",
                hosted.port
            ))
        );
        assert!(!nyx_core::fleet_lan::lan_bind_allowed(&dir));
        assert!(answers(LOCAL, shared.port) && answers(LOCAL, hosted.port));
        assert!(!answers(lan, shared.port));
        assert_eq!(share.view().code, shared.code);
        assert_eq!(companions.view().code, hosted.code);

        drop(taken);
        assert!(set_lan_listeners_in(&dir, true, None, Some(&share), Some(&companions)).unwrap());
        assert!(answers(lan, shared.port) && answers(lan, hosted.port));
        set_lan_listeners_in(&dir, false, None, Some(&share), Some(&companions)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
