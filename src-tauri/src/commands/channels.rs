//! Channel connectors and attached-browser IPC commands.

use tauri::State;

use crate::{browser_attach, channels, off_main, ShellState};

/// Connectors → Phone and chat apps.
#[tauri::command]
pub(crate) async fn get_channels(
    state: State<'_, ShellState>,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::view(&dir, &nyx_agent::channels_net::os_keychain(), None)).await
}

/// Checks a bot token with Telegram or Discord, saves it in the keychain and
/// starts listening.
#[tauri::command]
pub(crate) async fn connect_channel(
    state: State<'_, ShellState>,
    kind: nyx_core::msg_channels::ChannelKind,
    token: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::connect(&dir, &nyx_agent::channels_net::os_keychain(), kind, &token))
        .await?
}

#[tauri::command]
pub(crate) async fn disconnect_channel(
    state: State<'_, ShellState>,
    kind: nyx_core::msg_channels::ChannelKind,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::disconnect(&dir, &nyx_agent::channels_net::os_keychain(), kind))
        .await?
}

/// A QR that pairs the phone which scans it with the Telegram bot. Desktop
/// only: a browser on the hub never gets a link that pairs a stranger.
#[tauri::command]
pub(crate) async fn telegram_qr(state: State<'_, ShellState>) -> Result<channels::StartQr, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::telegram_qr(&dir, &nyx_agent::channels_net::os_keychain())).await?
}

/// A QR the Signal app scans to link the local signal-cli daemon to
/// `number`'s account. Desktop only, like the Telegram QR.
#[tauri::command]
pub(crate) async fn signal_link_start(
    state: State<'_, ShellState>,
    number: String,
) -> Result<channels::LinkQr, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::signal_link_start(&dir, &number)).await?
}

/// Waits (up to three minutes) for the phone to scan the Signal QR, then
/// connects. Desktop only.
#[tauri::command]
pub(crate) async fn signal_link_finish(
    state: State<'_, ShellState>,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::signal_link_finish(&dir, &nyx_agent::channels_net::os_keychain()))
        .await?
}

/// The code a stranger was sent: they count as paired from now on.
#[tauri::command]
pub(crate) async fn approve_channel_code(
    state: State<'_, ShellState>,
    code: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::approve(&dir, &nyx_agent::channels_net::os_keychain(), &code))
        .await?
}

/// Live pending pairing requests with no pairing codes.
#[tauri::command]
pub(crate) async fn get_channel_pairing_requests(
    state: State<'_, ShellState>,
) -> Result<Vec<crate::channel_pairing::PairingRequest>, String> {
    let dir = state.config_dir.clone();
    off_main(move || Ok(crate::channel_pairing::pending_requests(&dir))).await?
}

/// Pair by the stable request id from a notification or inline Pair button.
#[tauri::command]
pub(crate) async fn approve_channel_pairing(
    state: State<'_, ShellState>,
    id: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        channels::approve_pending(&dir, &nyx_agent::channels_net::os_keychain(), &id)
    })
    .await?
}

/// Ignore a pending pairing request by id.
#[tauri::command]
pub(crate) async fn ignore_channel_pairing(
    state: State<'_, ShellState>,
    id: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        channels::ignore_pending(&dir, &nyx_agent::channels_net::os_keychain(), &id)
    })
    .await?
}

/// Mark request ids notified after the page raised their notices.
#[tauri::command]
pub(crate) async fn mark_channel_pairing_notified(
    state: State<'_, ShellState>,
    ids: Vec<String>,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || crate::channel_pairing::mark_notified(&dir, &ids)).await?
}

/// A signed webhook with a fresh secret, shown in this answer only.
#[tauri::command]
pub(crate) async fn add_channel_webhook(
    state: State<'_, ShellState>,
    name: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::add_webhook(&dir, &nyx_agent::channels_net::os_keychain(), &name))
        .await?
}

#[tauri::command]
pub(crate) async fn remove_channel_webhook(
    state: State<'_, ShellState>,
    name: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::remove_webhook(&dir, &nyx_agent::channels_net::os_keychain(), &name))
        .await?
}

#[tauri::command]
pub(crate) async fn set_channel_asks(
    state: State<'_, ShellState>,
    kind: nyx_core::msg_channels::ChannelKind,
    sender: String,
    on: bool,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        channels::set_asks(
            &dir,
            &nyx_agent::channels_net::os_keychain(),
            kind,
            &sender,
            on,
        )
    })
    .await?
}

#[tauri::command]
pub(crate) async fn unpair_channel_sender(
    state: State<'_, ShellState>,
    kind: nyx_core::msg_channels::ChannelKind,
    sender: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::unpair(&dir, &nyx_agent::channels_net::os_keychain(), kind, &sender))
        .await?
}

/// Let mail from one sender reach the assistant (the email channel).
#[tauri::command]
pub(crate) async fn allow_email_sender(
    state: State<'_, ShellState>,
    sender: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        channels::allow_email_sender(&dir, &nyx_agent::channels_net::os_keychain(), &sender)
    })
    .await?
}

/// Settings → General → Your browser.
#[tauri::command]
pub(crate) async fn get_browser_attach(
    state: State<'_, ShellState>,
) -> Result<browser_attach::AttachView, String> {
    let dir = state.config_dir.clone();
    off_main(move || browser_attach::load(&dir)).await
}

/// Saves the attached browser and its allowed sites, then restarts a running
/// browser tool so its next step uses them.
#[tauri::command]
pub(crate) async fn save_browser_attach(
    state: State<'_, ShellState>,
    endpoint: String,
    sites: Vec<String>,
) -> Result<browser_attach::AttachView, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let saved = browser_attach::save(&dir, &endpoint, &sites)?;
        nyx_agent::mcp::browser_attach_changed();
        Ok(saved)
    })
    .await?
}
