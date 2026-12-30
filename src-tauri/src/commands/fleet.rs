//! Web access, LAN sharing, device pairing, Fleet machines, and hub join IPC commands.

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager, State};

#[cfg(desktop)]
use crate::{agent, companions, fleet, hub_join, hub_send, hub_share};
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
/// access, and the browsers paired right now. Kept in memory only.
#[tauri::command]
pub(crate) async fn get_devices(
    web: State<'_, Arc<remote::WebAccess>>,
) -> Result<remote_devices::DevicesView, String> {
    let web = Arc::clone(&web);
    off_main(move || web.devices()).await
}

/// Devices → Forget one remembered phone immediately. Desktop only.
#[tauri::command]
pub(crate) async fn forget_device(
    web: State<'_, Arc<remote::WebAccess>>,
    id: String,
) -> Result<remote_devices::DevicesView, String> {
    let web = Arc::clone(&web);
    off_main_in_turn(move || web.forget_device(&id)).await
}

/// Devices → Sign out all browsers: a new pairing code ends every pairing.
#[tauri::command]
pub(crate) async fn forget_all_devices(
    web: State<'_, Arc<remote::WebAccess>>,
) -> Result<remote_devices::DevicesView, String> {
    let web = Arc::clone(&web);
    off_main_in_turn(move || web.forget_all()).await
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

/// Settings → Permissions → Paired computers: standing hub send grant.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_hub_send_grant(
    state: State<'_, ShellState>,
) -> Result<hub_send::HubGrantRow, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_send::grant_row(&dir, "")).await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn allow_hub_send_every_time(
    state: State<'_, ShellState>,
) -> Result<hub_send::HubGrantRow, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_send::allow_every_time(&dir)).await?
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn ask_hub_send_each_time(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_send::HubGrantRow, String> {
    let share = Arc::clone(&share);
    let dir = state.config_dir.clone();
    off_main(move || hub_send::ask_each_time(&dir, &share)).await?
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
