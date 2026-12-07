//! GrokHub's Tauri desktop app: chat, settings and tray. It replaced the egui
//! cabin.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

pub mod agent;
pub mod ai_models;
#[cfg(desktop)]
mod app_guard;
pub mod artifacts;
pub mod attach;
pub mod audio_check;
pub mod auto_fixes;
pub mod auto_setup;
pub mod automations;
pub mod background;
pub mod backups;
pub mod bg_runs;
pub mod bot_screen;
#[cfg(test)]
mod brand_guard;
pub mod browser_attach;
pub mod capabilities;
pub mod card_chat;
mod catalog_refresh;
pub mod change_rows;
pub mod changes;
pub mod channel_asks;
pub mod channel_inbox;
pub mod channels;
#[cfg(desktop)]
pub mod chat_review;
pub mod chat_tabs;
pub mod chat_trials;
pub mod chat_zoom;
pub mod chips;
pub mod claude_chat;
mod code_agent;
mod code_keep;
mod code_panel_cmd;
mod code_rollback;
mod code_sessions;
mod commands;
mod model_lifecycle;
#[cfg(test)]
pub(crate) use commands::code::code_resume_noted;
pub mod command_box;
#[cfg(desktop)]
mod companions;
// The Code tab's logic lives in nyx-code (shared with the cabin); the
// old module names stay so the commands below and settings read the same.
pub use nyx_code::activity as code_activity;
pub use nyx_code::commit as code_commit;
pub use nyx_code::deploy as code_deploy;
pub use nyx_code::files as code_files;
pub use nyx_code::push as code_push;
pub use nyx_code::range as code_range;
pub use nyx_code::repo as code;
pub use nyx_code::runs as code_runs;
pub use nyx_code::secrets as code_secrets;
pub use nyx_code::ship as code_ship;
pub use nyx_code::term as code_term;
pub mod battlenet;
#[cfg(desktop)]
mod board_watch;
mod board_watch_cmd;
pub mod connectors;
pub mod credential;
#[cfg(desktop)]
pub mod desktop_nyx;
pub mod diagnostics;
pub mod done_for_you;
pub mod episode;
pub mod error_reports;
pub mod export;
pub mod fleet;
#[cfg(desktop)]
pub mod fleet_remote;
#[cfg(desktop)]
pub mod fleet_service;
pub mod game_companion;
pub mod game_watch;
pub mod games;
pub mod goals;
#[cfg(desktop)]
pub mod headless_service;
mod helper_asks;
#[cfg(desktop)]
mod helper_loop;
pub mod history;
pub mod home;
#[cfg(desktop)]
mod home_fps;
pub mod home_tiles;
mod home_updates;
#[cfg(desktop)]
pub mod hub_join;
#[cfg(desktop)]
pub mod hub_send;
#[cfg(desktop)]
pub mod hub_share;
pub mod imagine;
pub mod inbox;
#[cfg(desktop)]
mod indexers;
pub mod interests;
pub mod journal;
pub mod know_me;
mod lead;
pub mod library;
#[cfg(desktop)]
mod living_wall;
pub mod local_ai;
pub mod local_engine;
#[cfg(desktop)]
mod local_governor;
mod local_model_checks;
mod local_use;
mod mcp_app_frame;
#[cfg(test)]
mod md_fixtures;
pub mod meetings;
pub mod memory;
mod mission;
pub mod model_library;
pub mod model_wait;
pub mod mods;
pub mod mods_agent;
pub mod mods_art;
pub mod mods_install;
#[cfg(desktop)]
mod net_watch;
#[cfg(desktop)]
mod night;
mod nudges;
pub mod nyx;
mod priority_tier;
mod profile;
mod prompt_tidy;
pub use nyx_agent::xai_keychain as oauth;
mod composer_ghost;
#[cfg(desktop)]
mod focus_help;
pub mod github;
pub mod home_assistant;
pub mod home_matter;
pub mod hub_mode;
pub mod thread_otbr;
pub mod hook_command;
pub mod learn_skill;
pub mod onboard;
pub mod opener;
pub mod openrouter_sign_in;
#[cfg(desktop)]
mod os_extras;
pub mod pc_files;
#[cfg(desktop)]
pub mod pc_files_run;
pub mod pc_health;
pub mod pc_helpers;
pub mod permissions;
pub mod personality;
pub mod playbooks;
pub mod plugins;
pub mod privacy;
pub mod proactive;
pub mod project_hooks;
pub mod projects;
pub mod pulse;
pub mod pulse_auto;
pub mod pulse_digests;
pub mod pulse_feed;
pub mod pulse_live;
pub mod queue;
pub mod remote;
pub mod remote_devices;
pub mod remote_tls;
#[cfg(test)]
mod reply_sources_fixtures;
pub mod review_cards;
mod router_upkeep;
#[cfg(desktop)]
pub mod routine_runs;
#[cfg(desktop)]
pub mod routines_page;
pub mod run_resume;
#[cfg(desktop)]
pub mod scheduler;
pub mod scopes;
pub mod screen_record;
pub mod screen_report;
pub mod screen_skill;
pub mod screenshot_offer;
pub mod self_improve;
#[cfg(desktop)]
pub mod self_review;
mod send_hold;
pub mod sessions_board;
pub mod settings;
pub mod shell_update;
pub mod ship_gate;
pub mod skill_install;
pub mod skills;
pub mod slash;
pub mod slash_ops;
pub mod spend_cards;
pub mod startup_timing;
mod steam_checks;
pub mod storage;
mod stt_stream;
pub mod suggested;
mod task_feed;
mod team;
mod turns;
pub mod unattended;
#[cfg(desktop)]
mod update_rollback;
pub mod voice;
mod voice_live;
mod vstack_sync;
pub mod wake_word;
pub mod web_chats;
pub mod workboard;
pub mod workflow;
pub mod workflow_library;
pub mod workflow_proof;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nyx_agent::{AuthKind, ServiceTier, XaiClient};
use nyx_core::review_pass::SuggestedTile;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use settings::ShellSettings;
#[cfg(desktop)]
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
#[cfg(desktop)]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Listener, Manager, State, WindowEvent};

pub const CHAT_EVENT: &str = "chat://event";
/// Sent when a chat's to-dos or background tasks changed: read the queue again.
pub const TASKS_EVENT: &str = "tasks://changed";
/// Sent after every Halt, with the chats it stopped mid-reply.
pub const HALT_EVENT: &str = "halt://done";

struct ShellState {
    config_dir: PathBuf,
    settings: Mutex<ShellSettings>,
    chats: Mutex<HashMap<String, Arc<agent::Session>>>,
    /// Super+Shift+Esc was registered system-wide.
    global_halt: std::sync::atomic::AtomicBool,
    /// Files waiting on each chat's composer.
    trays: attach::Trays,
    /// The chip rows the page was shown, for the tap that follows.
    chip_rows: Mutex<chips::Rows>,
    sign_in: Arc<oauth::SignIn>,
    /// Chat exports this window wrote; Open and Show in folder take their tokens.
    saves: export::Saves,
    /// Each chat's last read message, for a "no, just answer" right after.
    turn_reads: turns::Reads,
    /// Asks whose notifications are out (os_extras.rs).
    #[cfg(desktop)]
    notified: os_extras::Pending,
    /// Auto setup's state for this launch.
    auto: Mutex<auto_setup::Session>,
    /// A Pulse card's report, by its chat, for that chat's next message to
    /// carry unseen.
    card_carry: Mutex<HashMap<String, String>>,
    /// The folder each Code tab session works in.
    code_sessions: code_sessions::Folders,
    /// Focus help: the app the user was just in (chip + one context line).
    #[cfg(desktop)]
    focus_help: Mutex<focus_help::FocusHelp>,
    /// The game launch companion's running and just-closed game.
    game_session: Mutex<game_companion::Session>,
    /// Counts the Chat tab's chat loads and picks: a load that finishes
    /// after a newer one started is stale and doesn't set the chat to reopen.
    chat_pick: Mutex<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub close_to_tray: bool,
    pub has_api_key: bool,
    /// Signed in with Grok: who, when xAI said.
    pub signed_in: Option<oauth::SignedIn>,
    /// The folder picked in Settings, empty for the default.
    pub workspace: String,
    /// The folder the agent actually works in.
    pub workspace_path: String,
    pub approvals: settings::Approvals,
    /// Settings → Defaults → Always collapse: thoughts start folded.
    pub always_collapse_thoughts: bool,
    /// Settings → Defaults → Show thinking. Off hides Hangout thought cards.
    pub show_thinking: bool,
    pub desktop_control: bool,
    pub theme: settings::Theme,
    /// Settings → About.
    pub version: String,
    /// Settings → General → the summon hotkey.
    pub summon_hotkey: bool,
    /// Settings → General → notifications while the window is in the background.
    pub notifications: bool,
    /// Settings → Appearance → Objectives beside chat: Chat draws the
    /// objective and recent chats on its left and a PC snapshot on its right.
    pub chat_objectives: bool,
    /// Settings → Account under a live Grok sign-in: the SuperGrok pool's
    /// room, or that xAI's plan gate refused the sign-in.
    pub plan_note: Option<String>,
    /// Settings → Behavior → Dockable panels: the main pages as tabs in panes.
    pub dock_panels: bool,
    /// The dock's pane layout, kept in `shell.json`.
    pub dock_layout: settings::DockLayout,
    /// Settings → Account → unofficial Grok CLI proxy toggle (on by default).
    pub grok_cli_proxy: bool,
    /// True while the unofficial Grok CLI proxy is auto-paused for 24h.
    pub grok_cli_proxy_paused: bool,
    /// Settings → Local AI → retry refused online tasks on the local model.
    pub retry_refused_locally: bool,
    /// Billing team / blocked status line from returned xAI metadata only.
    pub billing_note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatEvent<'a> {
    conversation_id: &'a str,
    event: &'a agent::UiEvent,
}

fn view(settings: &ShellSettings) -> SettingsView {
    let signed_in = oauth::signed_in(&oauth::Keychain);
    let has_api_key = credential::has_key();
    let billing_note = spend_cards::billing_note(
        &nyx_agent::perm::app_config_dir(),
        signed_in.is_some(),
        has_api_key,
    );
    SettingsView {
        close_to_tray: settings.close_to_tray,
        has_api_key,
        plan_note: signed_in
            .as_ref()
            .and_then(|_| spend_cards::plan_note_now()),
        signed_in,
        workspace: settings.workspace.clone(),
        workspace_path: agent::workspace_for(&settings.workspace)
            .display()
            .to_string(),
        approvals: settings.approvals,
        always_collapse_thoughts: settings.always_collapse_thoughts,
        show_thinking: settings.show_thinking,
        desktop_control: settings.desktop_control,
        theme: settings.theme,
        version: shell_update::version(),
        summon_hotkey: settings.summon_hotkey,
        notifications: settings.notifications,
        chat_objectives: settings.chat_objectives,
        dock_panels: settings.dock_panels,
        dock_layout: settings.dock_layout.clone(),
        grok_cli_proxy: settings.grok_cli_proxy,
        grok_cli_proxy_paused: nyx_agent::providers::grok_cli_proxy::is_paused(
            nyx_core::now_ms(),
        ),
        retry_refused_locally: settings.retry_refused_locally,
        billing_note,
    }
}

fn current(state: &ShellState) -> ShellSettings {
    state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// On the blocking pool, like the other keychain reads: `view` reads the
/// keychain twice, and the window asks for settings three times as it first
/// paints. Not a plain async command: Linux's Secret Service client blocks on
/// its own tokio runtime, which panics on an async worker thread.
#[tauri::command]
async fn get_settings(state: State<'_, ShellState>) -> Result<SettingsView, String> {
    let settings = current(&state);
    off_main(move || view(&settings)).await
}

/// Settings → Account → Profile and the rail's avatar. On the blocking pool:
/// the Grok name comes from the keychain, like `get_settings`.
#[tauri::command]
async fn get_profile(state: State<'_, ShellState>) -> Result<profile::Profile, String> {
    let dir = state.config_dir.clone();
    off_main(move || profile_now(&dir)).await
}

fn profile_now(dir: &std::path::Path) -> profile::Profile {
    let grok = oauth::signed_in(&oauth::Keychain).and_then(|s| s.name);
    profile::load(dir, grok.as_deref())
}

/// Settings → Account → Name; blank goes back to the Grok name.
#[tauri::command]
async fn set_profile_name(
    state: State<'_, ShellState>,
    name: String,
) -> Result<profile::Profile, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        profile::set_name(&dir, &name)?;
        Ok(profile_now(&dir))
    })
    .await?
}

/// Settings → Account → Profile picture → Choose. `None` when the picker
/// was closed without a pick.
#[tauri::command]
async fn pick_profile_picture(app: AppHandle) -> Result<Option<profile::Profile>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let dir = app.state::<ShellState>().config_dir.clone();
        off_main(move || {
            let Some(path) = app
                .dialog()
                .file()
                .set_title("Choose a profile picture")
                // Linux filters match case: a camera's .JPG must show too.
                .add_filter("Images", &["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"])
                .blocking_pick_file()
                .and_then(|p| p.into_path().ok())
            else {
                return Ok(None);
            };
            profile::install_picture(&dir, &path)?;
            Ok(Some(profile_now(&dir)))
        })
        .await?
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err(attach::NO_PICKER.into())
    }
}

/// Settings → Account → Remove picture.
#[tauri::command]
async fn clear_profile_picture(state: State<'_, ShellState>) -> Result<profile::Profile, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        profile::clear_picture(&dir)?;
        Ok(profile_now(&dir))
    })
    .await?
}

#[tauri::command]
async fn save_settings(
    app: AppHandle,
    state: State<'_, ShellState>,
    close_to_tray: bool,
    workspace: String,
    approvals: settings::Approvals,
    desktop_control: bool,
) -> Result<SettingsView, String> {
    let caps = capabilities::current();
    let desktop_control = desktop_control && caps.desktop_control;
    let close_to_tray = close_to_tray && caps.tray;
    let prev = current(&state);
    let next = ShellSettings {
        close_to_tray,
        workspace: workspace.trim().to_string(),
        approvals,
        desktop_control,
        ..prev.clone()
    };
    let dir = state.config_dir.clone();
    let saved_next = next.clone();
    let out = off_main(move || -> Result<SettingsView, String> {
        settings::save(&dir, &saved_next)?;
        #[cfg(desktop)]
        episode::sync_cua(desktop_control, episode::cua_flag(&dir), episode::hub_exe());
        Ok(view(&saved_next))
    })
    .await??;
    #[cfg(desktop)]
    if prev.desktop_control != desktop_control {
        nyx_desktop::set_desktop_enabled(desktop_control);
        desktop_switched(&app, &state, desktop_control);
    }
    #[cfg(mobile)]
    let _ = &app;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(out)
}

/// Settings → Bot Desktop.
#[tauri::command]
fn get_bot_desktop(state: State<'_, ShellState>) -> bot_screen::BotDesktopView {
    bot_screen::view(current(&state).bot_desktop, None)
}

/// Connectors → Phone and chat apps.
#[tauri::command]
fn get_channels(state: State<'_, ShellState>) -> channels::ChannelsView {
    channels::view(
        &state.config_dir,
        &nyx_agent::channels_net::os_keychain(),
        None,
    )
}

/// Checks a bot token with Telegram or Discord, saves it in the keychain and
/// starts listening.
#[tauri::command]
async fn connect_channel(
    state: State<'_, ShellState>,
    kind: nyx_core::msg_channels::ChannelKind,
    token: String,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        channels::connect(
            &dir,
            &nyx_agent::channels_net::os_keychain(),
            kind,
            &token,
        )
    })
    .await?
}

#[tauri::command]
async fn disconnect_channel(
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
async fn telegram_qr(state: State<'_, ShellState>) -> Result<channels::StartQr, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::telegram_qr(&dir, &nyx_agent::channels_net::os_keychain()))
        .await?
}

/// A QR the Signal app scans to link the local signal-cli daemon to
/// `number`'s account. Desktop only, like the Telegram QR.
#[tauri::command]
async fn signal_link_start(
    state: State<'_, ShellState>,
    number: String,
) -> Result<channels::LinkQr, String> {
    let dir = state.config_dir.clone();
    off_main(move || channels::signal_link_start(&dir, &number)).await?
}

/// Waits (up to three minutes) for the phone to scan the Signal QR, then
/// connects. Desktop only.
#[tauri::command]
async fn signal_link_finish(
    state: State<'_, ShellState>,
) -> Result<channels::ChannelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        channels::signal_link_finish(&dir, &nyx_agent::channels_net::os_keychain())
    })
    .await?
}

/// The code a stranger was sent: they count as paired from now on.
#[tauri::command]
fn approve_channel_code(
    state: State<'_, ShellState>,
    code: String,
) -> Result<channels::ChannelsView, String> {
    channels::approve(
        &state.config_dir,
        &nyx_agent::channels_net::os_keychain(),
        &code,
    )
}

/// A signed webhook with a fresh secret, shown in this answer only.
#[tauri::command]
fn add_channel_webhook(
    state: State<'_, ShellState>,
    name: String,
) -> Result<channels::ChannelsView, String> {
    channels::add_webhook(
        &state.config_dir,
        &nyx_agent::channels_net::os_keychain(),
        &name,
    )
}

#[tauri::command]
fn remove_channel_webhook(
    state: State<'_, ShellState>,
    name: String,
) -> Result<channels::ChannelsView, String> {
    channels::remove_webhook(
        &state.config_dir,
        &nyx_agent::channels_net::os_keychain(),
        &name,
    )
}

#[tauri::command]
fn set_channel_asks(
    state: State<'_, ShellState>,
    kind: nyx_core::msg_channels::ChannelKind,
    sender: String,
    on: bool,
) -> Result<channels::ChannelsView, String> {
    channels::set_asks(
        &state.config_dir,
        &nyx_agent::channels_net::os_keychain(),
        kind,
        &sender,
        on,
    )
}

#[tauri::command]
fn unpair_channel_sender(
    state: State<'_, ShellState>,
    kind: nyx_core::msg_channels::ChannelKind,
    sender: String,
) -> Result<channels::ChannelsView, String> {
    channels::unpair(
        &state.config_dir,
        &nyx_agent::channels_net::os_keychain(),
        kind,
        &sender,
    )
}

/// Let mail from one sender reach the assistant (the email channel).
#[tauri::command]
fn allow_email_sender(
    state: State<'_, ShellState>,
    sender: String,
) -> Result<channels::ChannelsView, String> {
    channels::allow_email_sender(
        &state.config_dir,
        &nyx_agent::channels_net::os_keychain(),
        &sender,
    )
}

/// Settings → General → Your browser.
#[tauri::command]
fn get_browser_attach(state: State<'_, ShellState>) -> browser_attach::AttachView {
    browser_attach::load(&state.config_dir)
}

/// Saves the attached browser and its allowed sites, then restarts a running
/// browser tool so its next step uses them.
#[tauri::command]
async fn save_browser_attach(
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

/// Settings → Bot Desktop's preview: the screen now, or nothing when it
/// isn't running.
#[tauri::command]
async fn bot_desktop_frame() -> Result<Option<String>, String> {
    off_main(bot_screen::frame).await
}

/// Settings → Bot Desktop, on or off. It applies at once, and the next
/// desktop step of a running chat goes to the screen now in use. A screen
/// that can't start leaves the switch off and says why.
#[tauri::command]
async fn set_bot_desktop(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<bot_screen::BotDesktopView, String> {
    let dir = state.config_dir.clone();
    // Starting waits for the X server, so it runs off the main thread.
    let started = off_main(move || bot_screen::apply(&dir, on)).await?;
    let on = on && started.is_ok();
    let next = ShellSettings {
        bot_desktop: on,
        ..current(&state)
    };
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(bot_screen::view(on, started.err()))
}

/// Settings → Appearance; the page applies it at once.
#[tauri::command]
fn set_theme(state: State<'_, ShellState>, theme: settings::Theme) -> Result<SettingsView, String> {
    let next = ShellSettings {
        theme,
        ..current(&state)
    };
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    Ok(view(&next))
}

/// Settings → Behavior → Dockable panels, on or off. The layout is kept
/// either way, so turning it back on restores the panes as they were.
#[tauri::command]
fn set_dock_panels(state: State<'_, ShellState>, on: bool) -> Result<SettingsView, String> {
    let next = ShellSettings {
        dock_panels: on,
        ..current(&state)
    };
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    Ok(view(&next))
}

/// Settings → Account → unofficial Grok CLI proxy toggle (on by default).
#[tauri::command]
async fn set_grok_cli_proxy(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<SettingsView, String> {
    let next = ShellSettings {
        grok_cli_proxy: on,
        ..current(&state)
    };
    let dir = state.config_dir.clone();
    let saved_next = next.clone();
    off_main(move || settings::save(&dir, &saved_next)).await??;
    nyx_agent::providers::grok_cli_proxy::set_enabled(on);
    if on {
        nyx_agent::providers::grok_cli_proxy::clear_pause();
        nyx_agent::credit_guard::clear_credit_cooldown("xai:oauth");
    }
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    Ok(view(&next))
}

/// Settings → Local AI → "Retry refused tasks on my local model" (on by default).
#[tauri::command]
async fn set_retry_refused_locally(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<SettingsView, String> {
    let next = ShellSettings {
        retry_refused_locally: on,
        ..current(&state)
    };
    let dir = state.config_dir.clone();
    let saved_next = next.clone();
    off_main(move || settings::save(&dir, &saved_next)).await??;
    nyx_agent::route::refusal_retry::set_enabled(on);
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    Ok(view(&next))
}

/// The dock's layout as the person left it (a drag, a resize, a split). It is
/// cleaned on the way in, so what loads back always obeys the dock's rules.
#[tauri::command]
fn save_dock_layout(
    state: State<'_, ShellState>,
    layout: settings::DockLayout,
) -> Result<SettingsView, String> {
    let next = ShellSettings {
        dock_layout: layout.cleaned(),
        ..current(&state)
    };
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    Ok(view(&next))
}

/// Auto setup: the first-run window, the corner note, Settings → Auto setup
/// and chat asks for a setting. Saves `shell.json` when a setting changed and
/// zooms the window to the text size. When auto setup's own record can't be
/// saved (a full disk, a read-only folder) nothing is saved and it errs.
#[tauri::command]
async fn auto_setup(
    state: State<'_, ShellState>,
    window: tauri::WebviewWindow,
    act: auto_setup::Act,
) -> Result<auto_setup::Reply, String> {
    capabilities::needs(capabilities::current().auto_setup, "Auto setup")?;
    if matches!(act, auto_setup::Act::Pass { .. }) {
        tell_display(&window);
    }
    let dir = state.config_dir.clone();
    let has_chats_flag = off_main(move || !history::list(&dir).is_empty()).await?;
    let before = current(&state);
    let mut settings = before.clone();
    let reply = {
        let mut session = state.auto.lock().unwrap_or_else(|e| e.into_inner());
        let has_chats = || has_chats_flag;
        let mut tuner = auto_setup::Tuner {
            settings: &mut settings,
            session: &mut session,
            dir: auto_setup::dir(&state.config_dir),
            has_chats: &has_chats,
            tray: capabilities::current().tray,
            device: nyx_agent::device::current(),
            generation: nyx_agent::device::generation(),
        };
        let said = tuner.act(act)?;
        tuner.reply(said)
    };
    if settings != before {
        let dir = state.config_dir.clone();
        let to_save = settings.clone();
        off_main(move || settings::save(&dir, &to_save)).await??;
        *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings.clone();
    }
    if settings.text_size != before.text_size {
        zoom(&window, settings.text_size);
    }
    // Her desk window stops breathing and floating with reduce motion.
    #[cfg(desktop)]
    if settings.reduce_motion != before.reduce_motion {
        desktop_nyx::publish(window.app_handle(), &settings);
    }
    Ok(reply)
}

/// Get to know you: the stage after Auto Setup's first run, and Settings →
/// Personal → Get to know you. It reads the memory files and an OpenClaw
/// workspace and Save writes them, so it runs off the main thread.
#[tauri::command]
async fn onboard_identity(
    state: State<'_, ShellState>,
    act: onboard::Act,
) -> Result<onboard::Reply, String> {
    capabilities::needs(capabilities::current().auto_setup, "Get to know you")?;
    let personality = current(&state).personality;
    off_main(move || {
        onboard::act(
            &nyx_agent::perm::config_dir(),
            nyx_core::paths::user_home().as_deref(),
            &personality,
            act,
            nyx_core::now_ms(),
        )
    })
    .await?
}

/// The window's zoom follows Settings → Appearance → Text size.
fn zoom(window: &tauri::WebviewWindow, text_size: u16) {
    let _ = window.set_zoom(f64::from(text_size) / 100.0);
}

/// The screen the window is on, for the device profile (its readers can't see it).
fn tell_display(window: &tauri::WebviewWindow) {
    let Ok(Some(monitor)) = window.current_monitor() else {
        return;
    };
    let monitors = window
        .available_monitors()
        .map_or(1, |all| all.len().max(1));
    nyx_agent::device::set_display(nyx_core::autotune::Display {
        scale_pct: (monitor.scale_factor() * 100.0).round() as u16,
        width_px: monitor.size().width,
        monitors: u8::try_from(monitors).unwrap_or(u8::MAX),
    });
}

/// True when `conversation_id` belongs to a Code tab session (in-memory, on-disk mark, or guard).
fn is_code_session(state: &ShellState, conversation_id: Option<&str>) -> bool {
    conversation_id.is_some_and(|id| {
        state.code_sessions.holds(id)
            || code_sessions::is_code_marked(&state.config_dir, id)
            || nyx_agent::code_guard::is_set(id)
    })
}

/// The composer's command list for a draft that starts with `/`.
#[tauri::command]
async fn slash_hits(
    state: State<'_, ShellState>,
    draft: String,
    conversation_id: Option<String>,
    code_session: Option<bool>,
) -> Result<Vec<slash::Hit>, String> {
    let config_dir = state.config_dir.clone();
    let work = workspace(&state);
    let coding =
        code_session.unwrap_or_else(|| is_code_session(&state, conversation_id.as_deref()));
    off_main(move || {
        let home = nyx_core::user_home();
        slash::hits_with(
            &draft,
            false,
            Some(slash::HitsCtx {
                config_dir: &config_dir,
                workspace: &work,
                home: home.as_deref(),
                code_session: coding,
            }),
        )
    })
    .await
}

/// Runs a slash line instead of sending it. Nothing reaches the model.
/// `conversation_id` is the chat the line was typed in.
#[tauri::command]
async fn run_slash(
    app: AppHandle,
    state: State<'_, ShellState>,
    line: String,
    conversation_id: Option<String>,
) -> Result<slash::Effect, String> {
    run_slash_line(
        &state,
        &line,
        false,
        conversation_id.as_deref(),
        None,
        Some(&app),
    )
}

/// `app` reaches this computer's hub for `/sync` and `/inhabit`; a paired
/// browser has none.
fn run_slash_line(
    state: &ShellState,
    line: &str,
    remote: bool,
    conversation_id: Option<&str>,
    owned: Option<&dyn Fn(&str) -> bool>,
    app: Option<&AppHandle>,
) -> Result<slash::Effect, String> {
    // Screen recording and the audio check run on this computer only.
    let reporter = || match app {
        Some(app) => report_into_chat(state, app, conversation_id),
        None => screen_record::Reporter::local(),
    };
    if let Some(done) =
        screen_record::slash(line, &state.config_dir, remote, conversation_id, reporter)
    {
        return done;
    }
    if remote {
        if let Some(cid) = conversation_id {
            if owned.is_some_and(|check| !check(cid)) {
                return Err(remote::NOT_YOURS.into());
            }
        }
    }
    let code_session = !remote && is_code_session(state, conversation_id);
    let action = slash::parse(line, remote)?;
    if !code_session {
        if let Some(word) = slash::command_word(line) {
            if slash::is_code_only_command(&word) {
                return Err(format!("{word} is only available in Code."));
            }
        }
    }
    if code_session && slash::command_word(line).as_deref() == Some("/help") {
        return Ok(slash::Effect::Notice {
            text: slash::help_for(true),
        });
    }
    if conversation_id.is_some_and(nyx_agent::scratch::is_scratch)
        && slash::writes_memory(&action)
    {
        return Err(nyx_agent::scratch::NO_WRITES.into());
    }
    if let slash::Action::Shell(line) = &action {
        // `parse` refuses it for a browser already; the line runs here only.
        if remote {
            return Err("/sh works on your computer.".into());
        }
        let check = command_box::check(
            &state.config_dir,
            &workspace_of(state, conversation_id),
            line,
            current(state).code_ship,
        );
        return Ok(slash::Effect::Shell { check });
    }
    if let slash::Action::Hub(send) = action {
        return hub_slash(&state.config_dir, remote, app, send);
    }
    let op = match action {
        slash::Action::Op(op) => op,
        other => return slash::apply(other, &workspace_of(state, conversation_id)),
    };
    let origin = slash_origin(&state.config_dir, remote, conversation_id);
    if let Some(done) = engine_op(state, &op, conversation_id, origin)? {
        return Ok(done);
    }
    let bound = current(state).workspace;
    let done = slash_ops::run(
        op,
        &slash_ops::Ctx {
            config_dir: &state.config_dir,
            conversation_id,
            bound: &bound,
            owned,
            code_session,
        },
    )?;
    if let Some(path) = done.workspace {
        let next = ShellSettings {
            workspace: path,
            ..current(state)
        };
        settings::save(&state.config_dir, &next)?;
        *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }
    if let slash::Effect::Deleted { id, .. } = &done.effect {
        end_chat(state, id);
    }
    Ok(done.effect)
}

/// Whose words a run that a slash line starts goes on: a paired browser's
/// when one sent the line, and a browser's too in a chat a browser started
/// ([`nyx_agent::web_origin`]), as that chat's own turns are.
fn slash_origin(
    config_dir: &Path,
    remote: bool,
    conversation_id: Option<&str>,
) -> nyx_agent::web_origin::RunOrigin {
    use nyx_agent::web_origin::{of_in, RunOrigin};
    let typed = if remote {
        RunOrigin::Browser
    } else {
        RunOrigin::Window
    };
    match conversation_id {
        Some(chat) => typed.and(of_in(config_dir, Some(chat))),
        None => typed,
    }
}

/// The slash commands that run the model on their own: `/send`, `/bg`,
/// `/consult`, and `/host`. Each is read only and unattended, and runs on
/// `origin`'s words.
fn engine_op(
    state: &ShellState,
    op: &slash::Op,
    conversation_id: Option<&str>,
    origin: nyx_agent::web_origin::RunOrigin,
) -> Result<Option<slash::Effect>, String> {
    let notice = |text: String| Ok(Some(slash::Effect::Notice { text }));
    // Typed in a Code tab session, the work runs in that session's folder.
    let own_folder = conversation_id.and_then(|id| state.code_sessions.of(id));
    // Work started from a scratch chat runs as scratch too: no memory in, none out.
    let scratch = conversation_id.is_some_and(nyx_agent::scratch::is_scratch);
    match op {
        slash::Op::Bg(arg) if arg.trim().is_empty() => notice(bg_runs::status()),
        slash::Op::Bg(arg) if arg.trim().eq_ignore_ascii_case("stop") => {
            notice(bg_runs::stop_text())
        }
        slash::Op::Bg(task) | slash::Op::Send(task) => {
            let settings = current(state);
            let route = route(&settings, agent::SessionMode::Chat, &state.config_dir)?;
            let title = bg_runs::start(
                state.config_dir.clone(),
                route.client,
                nyx_agent::route::host::chat_start().0,
                own_folder.unwrap_or(route.workspace),
                task,
                scratch,
                origin,
            )?;
            let sent = matches!(op, slash::Op::Send(_));
            notice(bg_runs::started_text(sent, &title))
        }
        slash::Op::Consult(question) => {
            let settings = current(state);
            let route = route(&settings, agent::SessionMode::Chat, &state.config_dir)?;
            let _config = nyx_agent::perm::ConfigGuard::set(&state.config_dir);
            let done = bg_runs::ask_once(
                route.client,
                nyx_core::model_for_mode("fast"),
                own_folder.unwrap_or(route.workspace),
                nyx_agent::scratch::shell_id(
                    scratch,
                    &format!("consult-{}", nyx_core::now_ms()),
                ),
                question.clone(),
                nyx_agent::CancelToken::new(),
                origin,
            );
            let _ = nyx_agent::delete_session(&done.session_id);
            if !done.error.is_empty() && done.text.trim().is_empty() {
                return Err(done.error);
            }
            notice(nyx_core::format_consult_reply(question, &done.text))
        }
        slash::Op::HostStatus => notice(match chat_client(&state.config_dir) {
            Ok(_) => format!(
                "{} is ready on this computer",
                nyx_core::brand::product_name()
            ),
            Err(e) => e,
        }),
        _ => Ok(None),
    }
}

/// Only web pages and Obsidian notes open outside the app. A web link needs a
/// host and no login (`user:pass@host` is how a link hides where it goes); no
/// link may carry whitespace, control characters or quotes.
fn external_url_ok(url: &str) -> bool {
    if opener::note_ok(url) {
        return true;
    }
    if !opener::url_ok(url) || !nyx_core::md_link_ok(url) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    let after_scheme = lower.split_once("://").map_or("", |(_, rest)| rest);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    !authority.is_empty() && !authority.contains('@')
}

#[tauri::command]
fn open_external(url: String) -> Result<(), String> {
    if !external_url_ok(&url) {
        return Err("That link can't be opened.".into());
    }
    opener::open(&url)
}

#[cfg(test)]
mod external_url_tests {
    #[test]
    fn only_web_pages_and_obsidian_notes_open() {
        assert!(super::external_url_ok("https://example.com/a"));
        assert!(super::external_url_ok("obsidian://open?path=%2Fa.md"));
        assert!(!super::external_url_ok("https://"));
        assert!(!super::external_url_ok("file:///home/user/run.sh"));
        assert!(!super::external_url_ok(
            "obsidian://advanced-uri?commandid=x"
        ));
        assert!(!super::external_url_ok("ms-settings:privacy"));
    }

    #[test]
    fn a_link_without_a_host_or_with_a_login_or_stray_characters_is_refused() {
        assert!(super::external_url_ok("http://example.com:8080/a?b=c@d#e"));
        assert!(super::external_url_ok("https://example.com/user@host"));
        assert!(!super::external_url_ok("https:///x"));
        assert!(!super::external_url_ok("https://?x=1"));
        assert!(!super::external_url_ok("https://u:p@evil.example/"));
        assert!(!super::external_url_ok("https://bank.example@evil.example/"));
        assert!(!super::external_url_ok("https://a.example/\nx"));
        assert!(!super::external_url_ok("https://a.example/ b"));
        assert!(!super::external_url_ok("https://a.example/\"x"));
        assert!(!super::external_url_ok("obsidian://open?"));
        assert!(!super::external_url_ok("obsidian://open?path=a b"));
        assert!(!super::external_url_ok("obsidian://open?path=\"x"));
    }

    #[test]
    fn every_link_it_lets_through_is_one_the_opener_launches() {
        for url in [
            "https://example.com/a",
            "http://example.com:8080/a?b=c@d#e",
            "obsidian://open?path=%2Fa.md",
            "https://example.com/|x",
            "https://example.com/a`b",
            "https://example.com/{x}",
            "https://:80/",
            "mailto:user@example.com",
        ] {
            let opens = crate::opener::url_ok(url) || crate::opener::note_ok(url);
            assert!(!super::external_url_ok(url) || opens, "{url}");
        }
        assert!(!super::external_url_ok("https://example.com/|x"));
        assert!(super::external_url_ok("obsidian://open?path=%2Fa.md"));
    }
}

#[tauri::command]
fn set_api_key(state: State<'_, ShellState>, key: String) -> Result<SettingsView, String> {
    credential::save_key(&key)?;
    Ok(view(&current(&state)))
}

/// Sign in with Grok, step one: the code and the page to type it at.
#[tauri::command]
async fn start_grok_sign_in(state: State<'_, ShellState>) -> Result<oauth::Started, String> {
    capabilities::needs(capabilities::current().grok_sign_in, "Sign in with Grok")?;
    let flow = Arc::clone(&state.sign_in);
    off_main(move || flow.start()).await?
}

/// Step two, asked every few seconds by Settings → Account.
#[tauri::command]
async fn poll_grok_sign_in(state: State<'_, ShellState>) -> Result<oauth::Poll, String> {
    let flow = Arc::clone(&state.sign_in);
    let poll = off_main(move || flow.poll(&oauth::Keychain)).await??;
    if matches!(poll, oauth::Poll::Ready { .. }) {
        nyx_agent::route::grok_skip::clear(&nyx_agent::perm::app_config_dir());
    }
    Ok(poll)
}

#[tauri::command]
fn grok_sign_out(state: State<'_, ShellState>) -> Result<SettingsView, String> {
    state.sign_in.cancel();
    oauth::sign_out(&oauth::Keychain)?;
    nyx_agent::route::grok_skip::clear(&nyx_agent::perm::app_config_dir());
    Ok(view(&current(&state)))
}

#[tauri::command]
fn clear_api_key(state: State<'_, ShellState>) -> Result<SettingsView, String> {
    credential::delete_key()?;
    Ok(view(&current(&state)))
}

fn session(state: &ShellState, conversation_id: &str) -> Arc<agent::Session> {
    let mut chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
    let session = chats.entry(conversation_id.to_string()).or_insert_with(|| {
        Arc::new(agent::Session::spawn(
            conversation_id,
            state.config_dir.clone(),
        ))
    });
    Arc::clone(session)
}

/// The model client: the loopback mock in tests, else Grok sign-in first,
/// else the saved API key. The kind says which meter the turn uses. A Grok
/// sign-in that sits out ([`oauth_sits_out`]) with no key is an error, so a
/// background caller skips xAI quietly instead of failing against it.
fn model_client() -> Result<(XaiClient, AuthKind), String> {
    let idle = Duration::from_secs(120);
    if let Some(url) = credential::test_responses_url() {
        let client = XaiClient::new(credential::LOOPBACK_TEST_BEARER, AuthKind::ApiKey, idle)
            .with_loopback_url(&url)?;
        return Ok((client, AuthKind::ApiKey));
    }
    let now = nyx_core::now_ms();
    let dir = nyx_agent::perm::app_config_dir();
    let oauth_cooled = oauth_sits_out(
        nyx_agent::credit_guard::in_credit_cooldown("xai:oauth", now),
        nyx_agent::route::grok_skip::active(&dir, now).is_some(),
        || {
            credential::load_key().is_ok()
                || nyx_agent::route::local::available()
                || !nyx_agent::route::providers::usable(
                    &dir,
                    nyx_agent::route::providers::CALL_DATA,
                )
                .is_empty()
        },
    );
    signed_client_with_cooldown(
        oauth_cooled,
        || oauth::bearer(&oauth::Keychain),
        credential::load_key,
        idle,
    )
}

/// Whether the Grok sign-in sits a call out: its credit is cooling down, or
/// the account is skipped (no subscription, no usage) and a key, a provider
/// or Local AI can take the call. With nothing else the call still goes to
/// Grok, so the real reason reaches the person (as `grok_skip::demote`).
fn oauth_sits_out(
    credit_cooled: bool,
    grok_skipped: bool,
    other_route: impl FnOnce() -> bool,
) -> bool {
    credit_cooled || (grok_skipped && other_route())
}

fn with_service_tier(client: XaiClient, config_dir: &Path) -> XaiClient {
    client.with_service_tier(ServiceTier::from_config(config_dir))
}

/// [`model_client`] for a chat turn. With no usable sign-in or key and either
/// Local AI or an added provider ready, the client has no xAI bearer and the
/// router answers on that route instead.
fn chat_client(config_dir: &Path) -> Result<(XaiClient, AuthKind), String> {
    match model_client() {
        Ok((client, kind)) => Ok((with_service_tier(client, config_dir), kind)),
        Err(_)
            if nyx_agent::route::local::available()
                || !nyx_agent::route::providers::usable(
                    config_dir,
                    nyx_agent::route::providers::CALL_DATA,
                )
                .is_empty() =>
        {
            Ok((
                with_service_tier(
                    XaiClient::new(String::new(), AuthKind::ApiKey, Duration::from_secs(120)),
                    config_dir,
                ),
                AuthKind::ApiKey,
            ))
        }
        Err(err) => Err(err),
    }
}

/// Like [`signed_client`], but when the sign-in meter is cooling after a
/// spending-limit/credit failure and an API key exists, prefers the key with
/// zero OAuth calls during the cooldown.
fn signed_client_with_cooldown(
    oauth_cooled: bool,
    oauth: impl FnOnce() -> Result<Option<String>, String>,
    key: impl FnOnce() -> Result<String, String>,
    idle: Duration,
) -> Result<(XaiClient, AuthKind), String> {
    if oauth_cooled {
        return signed_client(
            Err("Your Grok account can't answer right now and no API key is set.".into()),
            key,
            idle,
        );
    }
    signed_client(oauth(), key, idle)
}

/// Picks the bearer: a live Grok sign-in wins over a key. A sign-in that
/// ended falls back to the key when there is one.
fn signed_client(
    oauth: Result<Option<String>, String>,
    key: impl FnOnce() -> Result<String, String>,
    idle: Duration,
) -> Result<(XaiClient, AuthKind), String> {
    match oauth {
        Ok(Some(bearer)) => Ok((
            XaiClient::new(bearer, AuthKind::OAuth, idle),
            AuthKind::OAuth,
        )),
        Ok(None) => Ok((
            XaiClient::new(key()?, AuthKind::ApiKey, idle),
            AuthKind::ApiKey,
        )),
        Err(ended) => match key() {
            Ok(k) => Ok((XaiClient::new(k, AuthKind::ApiKey, idle), AuthKind::ApiKey)),
            Err(_) => Err(ended),
        },
    }
}

/// One turn's route. The router alone picks each step's provider (xAI, a
/// provider you added, or Local AI), model and effort; this hands it the
/// cabin's Local AI switch, OpenRouter policy and spend limits first.
fn route(
    settings: &ShellSettings,
    session: agent::SessionMode,
    config_dir: &Path,
) -> Result<agent::Route, String> {
    nyx_agent::route::host::sync(config_dir);
    let (client, auth_kind) = chat_client(config_dir)?;
    Ok(agent::Route {
        client: Arc::new(client),
        auth_kind,
        workspace: agent::workspace_for(&settings.workspace),
        mode: settings.approvals.mode(),
        desktop: settings.desktop_control && capabilities::current().desktop_control,
        session,
        voice: personality::voice(config_dir, settings),
        // A chat turn adds its voice settings (`chat_turn`); automations have none.
        voice_session: None,
        suggestions: settings.behavior.suggestions,
        // Only a session the agent window started leads (`chat_turn`).
        lead: false,
    })
}

/// A chat turn's route. A chat a paired browser started stays a browser's,
/// so a turn in it gets no desktop, whoever typed it
/// ([`nyx_agent::web_origin`]).
fn chat_route(
    settings: &ShellSettings,
    session: agent::SessionMode,
    config_dir: &Path,
    chat: &str,
) -> Result<agent::Route, String> {
    let mut route = route(settings, session, config_dir)?;
    let origin = nyx_agent::web_origin::of_in(config_dir, Some(chat));
    route.desktop &= nyx_agent::web_origin::desktop_allowed(origin);
    Ok(route)
}

/// An unattended run's gate from a turn's route: your Approvals, and the
/// desktop while control is on and no game holds it.
fn run_gate(route: &agent::Route) -> unattended::RunGate {
    let game = route.desktop.then(unattended::game_hold).flatten();
    unattended::RunGate::scheduled(route.mode, route.desktop, game.as_deref())
}

/// Runs one prompt through the agent loop. Text, tool cards and permission
/// asks arrive as `chat://event`; this resolves with the stop reason.
fn maybe_handle_bench_turn_to_disk(
    config_dir: &Path,
    conversation_id: &str,
    text: &str,
    cwd: &str,
) -> Result<Option<String>, String> {
    let (reg, _) = nyx_agent::route::live::snapshot(config_dir);
    let known: Vec<&str> = reg.models.keys().map(String::as_str).collect();
    let Some(action) =
        nyx_agent::route::user_bench::parse_chat_command_with_known(text, &known)
    else {
        return Ok(None);
    };
    let outcome = nyx_agent::route::user_bench::apply_and_save(
        config_dir,
        action,
        nyx_core::now_ms(),
    )?;
    agent::save_bench_exchange(conversation_id, cwd, text, &outcome.message)?;
    Ok(Some(outcome.message))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn send_chat(
    app: AppHandle,
    state: State<'_, ShellState>,
    conversation_id: String,
    text: nyx_core::Typed,
    mode: Option<agent::SessionMode>,
    attachments: Option<Vec<String>>,
    clock: Option<automations::Clock>,
    untyped: Option<Vec<String>>,
    reply_to: Option<nyx_core::chat_meta::ReplyRef>,
) -> Result<String, String> {
    set_last_chat(&state, &conversation_id);
    // A message you send ends a Halt's hold on the background passes.
    #[cfg(desktop)]
    night::note_send(&state.config_dir, nyx_core::now_ms());
    // How long the composer's chip row stood before this message; off the
    // send's path.
    let timing = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = timing.state::<ShellState>();
        chips::next_step(
            &state.config_dir,
            &state.chip_rows,
            chips::COMPOSER,
            nyx_core::now_ms(),
        );
    });
    // Only the words the window sent can hold the person's typing; what is
    // put before them below can't. What the window put in its box for the
    // app, a card or a model (`untyped`) isn't typed, and the same message
    // sent again in this chat (`/retry`, after a restart) keeps the typed
    // words it had.
    let untyped = untyped.unwrap_or_default();
    let typed = turns::typed_of(&state.config_dir, &conversation_id, &text, &untyped);
    if let Some(ref reply) = reply_to {
        history::note_quoted_reply(&state.config_dir, &conversation_id, reply, typed.as_str());
    }
    // A chat opened from a Pulse card: its first message carries the card.
    let carry = state
        .card_carry
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&conversation_id);
    // Focus help: one context line on the next turn after returning from an app.
    // A `/deep-research` line keeps its command first, so the line waits.
    let focus = |text: &str| -> Option<String> {
        #[cfg(desktop)]
        {
            let on = pc_helpers::read(&state.config_dir).focus_help
                && !nyx_agent::research::is_command(text)
                && nyx_agent::route::user_bench::parse_chat_command(text).is_none();
            state
                .focus_help
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take_context(on)
        }
        #[cfg(not(desktop))]
        {
            let _ = text;
            None
        }
    };
    let (mut text, typed) = turns::composed(&text, typed, carry.as_deref(), focus);
    if let Some(ref reply) = reply_to {
        text = format!(
            "{}{text}",
            nyx_core::chat_meta::format_reply_context(reply)
        );
    }
    let turn = Turn {
        text,
        typed,
        mode,
        attachments: attachments.unwrap_or_default(),
        clock,
    };
    chat_turn(app, &state, conversation_id, turn, current(&state)).await
}

#[tauri::command]
async fn toggle_message_reaction(
    state: State<'_, ShellState>,
    conversation_id: String,
    message_id: String,
    emoji: String,
) -> Result<Vec<nyx_core::chat_meta::ReactionEntry>, String> {
    history::toggle_reaction(&state.config_dir, &conversation_id, &message_id, &emoji)
}

/// One message from the composer: its text, how it runs and attached files
/// (paths from `stage_attachment`).
struct Turn {
    text: String,
    /// The words in `text` the person typed: only their `@` references expand.
    typed: nyx_core::Typed,
    /// `/plan` or a follow-up chip names it; otherwise the app sends the
    /// message as a chat turn (`turns::pick_mode`).
    mode: Option<agent::SessionMode>,
    attachments: Vec<String>,
    /// The page's local clock, for the day a finished step's XP lands on.
    clock: Option<automations::Clock>,
}

/// The chat the window has open, reopened at the next launch; empty for none.
/// A failed write only loses that, so chat goes on.
fn set_last_chat(state: &ShellState, conversation_id: &str) {
    // The Chat tab's own: a session in the Code tab's agent window is not
    // what Chat reopens.
    if state.code_sessions.holds(conversation_id) {
        return;
    }
    let mut pick = state.chat_pick.lock().unwrap_or_else(|e| e.into_inner());
    *pick += 1;
    save_last_chat(state, conversation_id);
}

/// A chat load starting: it makes every load and pick before it stale. A Code
/// tab session's load leaves the Chat tab's alone.
fn begin_chat_load(state: &ShellState, conversation_id: &str) -> u64 {
    let mut pick = state.chat_pick.lock().unwrap_or_else(|e| e.into_inner());
    if !state.code_sessions.holds(conversation_id) {
        *pick += 1;
    }
    *pick
}

/// A chat load done: its chat is the one to reopen unless a newer load or
/// pick started since.
fn end_chat_load(state: &ShellState, ticket: u64, conversation_id: &str) {
    let pick = state.chat_pick.lock().unwrap_or_else(|e| e.into_inner());
    if *pick == ticket {
        save_last_chat(state, conversation_id);
    }
}

fn save_last_chat(state: &ShellState, conversation_id: &str) {
    if state.code_sessions.holds(conversation_id) {
        return;
    }
    let now = current(state);
    if now.last_chat == conversation_id {
        return;
    }
    let next = ShellSettings {
        last_chat: conversation_id.to_string(),
        ..now
    };
    if settings::save(&state.config_dir, &next).is_ok() {
        *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }
}

async fn chat_turn(
    app: AppHandle,
    state: &ShellState,
    conversation_id: String,
    turn: Turn,
    settings: ShellSettings,
) -> Result<String, String> {
    let Turn {
        text,
        typed,
        mode,
        attachments,
        clock,
    } = turn;
    // Kept with the chat when some of the message isn't the person's, so it
    // reads no more than this when it is sent again.
    turns::note_sent(&state.config_dir, &conversation_id, &text, &typed)?;
    let files = state.trays.take(&conversation_id, &attachments)?;
    let own_folder = state.code_sessions.of(&conversation_id);
    if files.is_empty() {
        let bench_cwd = own_folder
            .clone()
            .unwrap_or_else(|| agent::workspace_for(&settings.workspace))
            .to_string_lossy()
            .into_owned();
        if let Some(reply) =
            maybe_handle_bench_turn_to_disk(&state.config_dir, &conversation_id, &text, &bench_cwd)?
        {
            let text_ev = agent::UiEvent::Text { text: reply };
            inbox::note(&conversation_id, &text_ev);
            let _ = app.emit(
                CHAT_EVENT,
                ChatEvent {
                    conversation_id: &conversation_id,
                    event: &text_ev,
                },
            );
            let stop = "end_turn".to_string();
            let done_ev = agent::UiEvent::Done { stop: stop.clone() };
            inbox::note(&conversation_id, &done_ev);
            let _ = app.emit(
                CHAT_EVENT,
                ChatEvent {
                    conversation_id: &conversation_id,
                    event: &done_ev,
                },
            );
            return Ok(stop);
        }
    }
    let asked = text.clone();
    // A card's chat shows Stop on its card while this turn runs.
    card_chat::turn_began(&conversation_id);
    let (ended_dir, ended_chat) = (state.config_dir.clone(), conversation_id.clone());
    // A session the agent window started, while it shows it, has a lead: it
    // works its task list from the first message, with nothing to approve.
    let lead = state.code_sessions.holds(&conversation_id)
        && lead::is_lead(&state.config_dir, &conversation_id);
    let mode = lead::first_mode(mode, lead)
        .unwrap_or_else(|| turns::pick_mode(state, &conversation_id, &text));
    let session = session(state, &conversation_id);
    let config_dir = state.config_dir.clone();
    // A Code tab session works in its own project's folder, not the app's.
    // Its agent pushes through the Code tab's push guard and codes with the
    // bundled skills always on.
    let coding = own_folder.is_some();
    code_agent::bind(&state.config_dir, &conversation_id, coding);
    nyx_agent::code_panel::bind_session(
        &conversation_id,
        &state.config_dir,
        own_folder.as_deref(),
    );
    if coding {
        let work = own_folder
            .clone()
            .unwrap_or_else(|| agent::workspace_for(&settings.workspace));
        if let Some(pf) = nyx_agent::route::live::heavy_skill_preflight(
            &state.config_dir,
            &conversation_id,
            &work,
            &text,
        ) {
            let confirm_ev = agent::UiEvent::HeavySkillConfirm {
                id: format!("heavy-{}", nyx_core::now_ms()),
                skill: pf.skill,
                best_local: pf.best_local,
                reason: pf.reason,
                cloud_model: pf.cloud_model,
                prompt: asked.clone(),
            };
            inbox::note(&conversation_id, &confirm_ev);
            let _ = app.emit(
                CHAT_EVENT,
                ChatEvent {
                    conversation_id: &conversation_id,
                    event: &confirm_ev,
                },
            );
            let stop = "needs_confirm".to_string();
            let done_ev = agent::UiEvent::Done { stop: stop.clone() };
            inbox::note(&conversation_id, &done_ev);
            let _ = app.emit(
                CHAT_EVENT,
                ChatEvent {
                    conversation_id: &conversation_id,
                    event: &done_ev,
                },
            );
            return Ok(stop);
        }
    }
    // A scratch chat feeds nothing that outlives it: no taste note, no
    // repeated-ask offers, no task outcomes.
    let scratch = nyx_agent::scratch::is_scratch(&conversation_id);
    if capabilities::current().pulse && !scratch {
        // What the person says in chat steers the Feed writer's taste note and interest graph.
        pulse_feed::note_chat_in(&config_dir, &conversation_id, &text, nyx_core::now_ms());
        // Typed asks also feed the repeated-ask automate offers.
        pulse_digests::note_ask(&config_dir, &text, nyx_core::now_ms());
    }
    // "That was wrong" fails the chat's last task before this turn runs; the
    // turn's own outcome is written when it ends (as the cabin does).
    let started = nyx_core::now_ms();
    if !scratch {
        chat_trials::said(&config_dir, &conversation_id, &text, started);
    }
    let stop = tauri::async_runtime::spawn_blocking(move || {
        let work = own_folder
            .clone()
            .unwrap_or_else(|| agent::workspace_for(&settings.workspace));
        // Heavy skills without "Run locally anyway" never silently stand in a
        // weaker local model for low memory / power / battery / a game.
        // Order 0.104: Local models only treats a heavy skill as LocalAnyway
        // so the no-downgrade guard does not arm and a smaller local may run.
        let code_local = coding && nyx_agent::code_panel::session_local_only(&conversation_id);
        let allow_weak_local = code_local
            || matches!(
                nyx_agent::code_panel::peek_heavy_override(&conversation_id),
                Some(nyx_agent::code_panel::HeavySkillOverride::LocalAnyway)
            );
        let _coding_only =
            code_local.then(|| nyx_agent::route::local_swap::CodingOnlyGuard::arm(true));
        let _heavy_no_downgrade = (code_local
            && !allow_weak_local
            && nyx_agent::heavy_skill_in_prompt(&work, &text).is_some())
        .then(|| nyx_agent::route::local_swap::HeavyNoDowngradeGuard::arm(true));
        let mut route = chat_route(&settings, mode, &config_dir, &conversation_id)?;
        // A resumed card's turn runs no looser than its run started.
        route.mode = card_chat::turn_mode(&conversation_id, route.mode);
        if let Some(dir) = own_folder {
            route.workspace = dir;
        } else {
            route.workspace = work;
        }
        route.lead = lead;
        // Code tab sessions keep chat personality out of the system prompt and
        // the per-turn voice flow.
        if coding {
            route.voice.clear();
            route.voice_session = None;
        } else {
            // Dynamic chat and quips step per turn from this chat's voice settings,
            // at the page's local hour (UTC when the page sent no clock).
            let offset = clock.map_or(0, |c| c.at(nyx_core::now_ms()).utc_offset_min());
            route.voice_session = Some(personality::voice_config(&config_dir, &settings, offset));
        }
        let id = conversation_id.clone();
        // The episode panel follows the chat's open episode while it runs.
        let halt_watch = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watcher = route.desktop.then(|| {
            let (app, session, stop) = (app.clone(), Arc::clone(&session), Arc::clone(&halt_watch));
            let (config_dir, chat) = (config_dir.clone(), conversation_id.clone());
            std::thread::spawn(move || {
                episode::watch(
                    &stop,
                    &config_dir,
                    &chat,
                    &|| session.episode(),
                    &|| session.frame(),
                    &mut |panel| {
                        let _ = app.emit(episode::EPISODE_EVENT, panel);
                    },
                );
            })
        });
        let board_dir = config_dir.clone();
        let stop = session.prompt_typed(
            &text,
            typed,
            files,
            route,
            Box::new(move |event| {
                inbox::note(&id, &event);
                #[cfg(desktop)]
                os_extras::on_chat_event(&app, &id, &event);
                if let agent::UiEvent::Todos { todos } = &event {
                    let rows: Vec<(String, String, Option<String>)> = todos
                        .iter()
                        .map(|t| (t.content.clone(), t.status.clone(), t.how.clone()))
                        .collect();
                    let _ = workboard::sync_session_todos(&board_dir, &id, &rows);
                }
                let _ = app.emit(
                    CHAT_EVENT,
                    ChatEvent {
                        conversation_id: &id,
                        event: &event,
                    },
                );
            }),
        );
        halt_watch.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(watcher) = watcher {
            let _ = watcher.join();
        }
        if stop
            .as_deref()
            .is_ok_and(|s| s != agent::HALTED && s != "error")
        {
            // A chat's finished checklist moves the XP bar here too.
            let now = nyx_core::now_ms();
            let offset = clock.map_or(0, |c| c.at(now).utc_offset_min());
            home::turn_done_for(&config_dir, &conversation_id, now, offset);
            // The turn's task outcome and run metrics, for the weekly
            // self-review and skill trials.
            if !scratch {
                chat_trials::turn_end(&config_dir, &conversation_id, &text, started, now);
            }
        }
        stop
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|stop| stop);
    // A card's run settles on its card, however the turn ended.
    let card = card_chat::turn_ended(&ended_dir, &ended_chat, &stop);
    // No model in your plan answered: the chat waits and sends again on its
    // own. A card's chat does not: its card settled already. The window
    // sends the ask back as it was, so its note above keeps its typed words.
    if let (Err(err), false) = (&stop, card) {
        local_ai::maybe_invalidate_on_load_error(&ended_dir, err);
        model_wait::turn_failed(&ended_dir, &ended_chat, &asked, err, nyx_core::now_ms());
    }
    if coding {
        let _ = nyx_agent::code_panel::take_heavy_override(&ended_chat);
        let why = match &stop {
            Err(err) => Some(err.as_str()),
            Ok(s) if s == "error" => Some(code_keep::TURN_ERROR),
            Ok(_) => None,
        };
        code_keep::record(&ended_dir, &ended_chat, why);
    }
    stop
}

#[tauri::command]
fn answer_heavy_skill_confirm(
    conversation_id: String,
    choice: String,
    cloud_model: Option<String>,
) -> Result<bool, String> {
    match choice.trim() {
        "local_anyway" => {
            nyx_agent::code_panel::set_heavy_override(
                &conversation_id,
                nyx_agent::code_panel::HeavySkillOverride::LocalAnyway,
            );
            Ok(true)
        }
        "cloud_once" => {
            let model = cloud_model
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty())
                .ok_or_else(|| "cloud model is required for cloud_once".to_string())?;
            nyx_agent::code_panel::set_heavy_override(
                &conversation_id,
                nyx_agent::code_panel::HeavySkillOverride::CloudOnce(model),
            );
            Ok(true)
        }
        "pick_model" | "cancel" => {
            let _ = nyx_agent::code_panel::take_heavy_override(&conversation_id);
            Ok(false)
        }
        other => Err(format!("unknown heavy skill confirm choice: {other}")),
    }
}

/// A chat that paused because no model in your plan answered, once one is
/// back: its ask to send again and the quiet note, at most once. The page
/// asks when the chat is open and idle, and when the router says one is back.
#[tauri::command]
fn model_resume(conversation_id: String) -> Option<model_wait::Resume> {
    model_wait::take_resume(&conversation_id)
}

/// The budget card over the chat box, if one is up: 80% of the week, the
/// ask at 100% or the upgrade nudge.
#[tauri::command]
fn budget_card() -> Option<spend_cards::CardView> {
    spend_cards::current()
}

/// A click on the budget card.
#[tauri::command]
async fn answer_budget_card(
    state: State<'_, ShellState>,
    key: String,
    primary: bool,
) -> Result<spend_cards::Answered, String> {
    let dir = state.config_dir.clone();
    off_main(move || spend_cards::answer(&dir, &key, primary, nyx_core::now_ms())).await?
}

/// Every minute: this week's spend against the cap and the nudge's facts,
/// for the budget card.
fn start_budget_tally(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(
            nyx_agent::route::budget::BUDGET_EVERY_MS,
        ));
        let state = app.state::<ShellState>();
        let now = nyx_core::now_ms();
        let in_task = state
            .chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|s| s.busy());
        let config_dir = state.config_dir.clone();
        let gate = nyx_agent::route::budget::NudgeGate {
            in_task,
            quiet_hours: quiet_now(&config_dir, now),
            throttled: proactive::load_budget(&config_dir).room(now) == 0,
        };
        spend_cards::tally(&config_dir, gate, now);
    });
}

/// Behavior's quiet hours at the window's clock; never quiet before it sent one.
fn quiet_now(config_dir: &Path, now: u64) -> bool {
    #[cfg(desktop)]
    if let Some(offset) = scheduler::utc_offset() {
        let clock = scheduler::local_clock(now, offset);
        let behavior = settings::load(config_dir).behavior;
        return proactive::is_quiet(&behavior, clock.hour, clock.minute);
    }
    let _ = (config_dir, now);
    false
}

/// Push to talk: one recording (a WAV, as base64) made in `conversation_id`
/// to text for the draft, with the line naming the engine that heard it.
/// Nothing is sent to chat; the person presses Send.
#[tauri::command]
async fn transcribe(
    app: AppHandle,
    state: State<'_, ShellState>,
    wav: String,
    conversation_id: Option<String>,
) -> Result<voice::Transcript, String> {
    use base64::Engine as _;
    capabilities::needs(capabilities::current().voice, "Voice")?;
    // Base64 is 4 bytes per 3: refuse a body past the cap unread.
    if wav.len() / 4 * 3 > voice::WAV_MAX + 3 {
        return Err(voice::TOO_BIG.into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(wav.trim())
        .map_err(|_| voice::NOT_WAV.to_string())?;
    let config_dir = state.config_dir.clone();
    let chat = conversation_id.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        voice::transcribe_with(Some(&app), &config_dir, &chat, &bytes)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Scoped remote push-to-talk transcription (size & duration capped for web/PWA).
#[tauri::command]
async fn transcribe_remote(
    app: AppHandle,
    state: State<'_, ShellState>,
    wav: String,
    conversation_id: Option<String>,
) -> Result<voice::Transcript, String> {
    use base64::Engine as _;
    capabilities::needs(capabilities::current().voice, "Voice")?;
    if wav.len() / 4 * 3 > voice::REMOTE_WAV_MAX + 3 {
        return Err(voice::TOO_BIG.into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(wav.trim())
        .map_err(|_| voice::NOT_WAV.to_string())?;
    let config_dir = state.config_dir.clone();
    let chat = conversation_id.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        voice::transcribe_remote(Some(&app), &config_dir, &chat, &bytes)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Scoped remote TTS synthesis (length-capped for web/PWA).
#[tauri::command]
async fn speak_remote(
    app: AppHandle,
    state: State<'_, ShellState>,
    text: String,
    conversation_id: Option<String>,
) -> Result<voice_live::Spoken, String> {
    capabilities::needs(capabilities::current().voice, "Voice")?;
    let dir = state.config_dir.clone();
    let speech_voice = personality::speech_voice(&dir, &current(&state));
    let asked = voice_live::hushes();
    let chat = conversation_id.unwrap_or_default();
    off_main(move || voice::speak_remote(Some(&app), &dir, &chat, speech_voice, &text, asked))
        .await?
}

/// Answers a question or a connector form in an open chat.
#[tauri::command]
fn answer_elicit(
    state: State<'_, ShellState>,
    conversation_id: String,
    id: String,
    action: String,
    field: Option<String>,
    value: Option<String>,
) -> Result<(), String> {
    if !matches!(action.as_str(), "accept" | "decline" | "cancel") {
        return Err(format!("unknown answer: {action}"));
    }
    inbox::answered(&conversation_id, &id);
    let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
    let session = chats
        .get(&conversation_id)
        .ok_or_else(|| "That chat is closed.".to_string())?;
    session.answer_elicit(
        &id,
        &action,
        field.as_deref(),
        value.as_deref().unwrap_or(""),
    );
    Ok(())
}

/// Helper questions a chat still waits on, for when the chat opens.
#[tauri::command]
fn helper_questions(conversation_id: String) -> Vec<agent::UiEvent> {
    helper_asks::waiting(&conversation_id)
}

/// Every decision waiting on the person, in one list: the decision inbox.
#[tauri::command]
fn decision_inbox(state: State<'_, ShellState>) -> Vec<inbox::Decision> {
    inbox::decisions(&state.config_dir)
}

/// Answers one inbox decision through the same path as its card. A
/// permission takes Allow or Deny (the inbox never offers Always); an
/// elicit's Approve opens its chat instead — the page returns
/// `open:<chat id>` and answers nothing — and its Deny cancels the ask.
#[tauri::command]
fn answer_inbox(
    app: AppHandle,
    state: State<'_, ShellState>,
    conversation_id: String,
    id: String,
    kind: String,
    approve: bool,
) -> Result<String, String> {
    match kind.as_str() {
        // No step waits on a person's yes now: either button only clears a
        // permission row.
        "permission" => {
            inbox::answered(&conversation_id, &id);
            #[cfg(desktop)]
            os_extras::answered_in_window(&app, &conversation_id, &id, || {});
            #[cfg(mobile)]
            let _ = app;
            Ok("answered".to_string())
        }
        "elicit" => {
            if approve {
                return Ok(format!("open:{conversation_id}"));
            }
            inbox::answered(&conversation_id, &id);
            let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
            let session = chats
                .get(&conversation_id)
                .ok_or_else(|| "That chat is closed.".to_string())?;
            session.answer_elicit(&id, "cancel", None, "");
            Ok("answered".to_string())
        }
        // A send the app closed on during its Undo window: it never left.
        // Either button only clears the row.
        "unsent" => {
            nyx_agent::harness::send_hold::dismiss_unsent(&state.config_dir, &id)?;
            Ok("answered".to_string())
        }
        _ => Err(format!("unknown decision kind: {kind}")),
    }
}

/// Remembers a picked reply chip, so the next waiting card ranks it higher.
#[tauri::command]
fn reply_pick(state: State<'_, ShellState>, key: String) {
    agent::note_reply_pick(&state.config_dir, &key);
}

#[tauri::command]
fn cancel_chat(state: State<'_, ShellState>, conversation_id: String) {
    if let Some(session) = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&conversation_id)
    {
        session.cancel();
    }
}

/// Steer now from the Activity menu: the queued words join the running
/// reply at its next step. False when that chat has no reply running.
#[tauri::command]
fn steer_chat(state: State<'_, ShellState>, conversation_id: String, text: String) -> bool {
    // A research line needs a turn of its own, so it stays in line.
    if nyx_agent::research::is_command(&text) {
        return false;
    }
    state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&conversation_id)
        .is_some_and(|session| session.steer(&text))
}

/// Background work waits while a chat is running or a decision waits for
/// you.
#[cfg(desktop)]
fn background_busy(app: &tauri::AppHandle) -> bool {
    let state = app.state::<ShellState>();
    let chatting = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .any(|s| s.busy());
    chatting || !inbox::decisions(&state.config_dir).is_empty()
}

/// Halt from the top bar, Ctrl+Alt+H, the tray or Super+Shift+Esc: stops
/// desktop control and every running prompt (`agent::halt`), then tells the
/// window, which shows it.
#[cfg(desktop)]
fn halt_now(app: &AppHandle) -> Vec<String> {
    let state = app.state::<ShellState>();
    // Halt ends a screen recording too, and its report sends nothing more.
    screen_record::halt();
    let (busy, open) = {
        let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
        // Halt ends an idle chat's desktop session itself; the page is told.
        let open = open_episodes(&chats);
        (agent::halt(&state.config_dir, chats.values()), open)
    };
    let _ = app.emit(HALT_EVENT, &busy);
    emit_ended(app, open, "halt");
    busy
}

/// A chat's open desktop session, with the chat it is on.
#[cfg(desktop)]
type OpenEpisode = (String, Arc<agent::Session>, episode::Open);

/// The chats with a desktop session open right now.
#[cfg(desktop)]
fn open_episodes(chats: &HashMap<String, Arc<agent::Session>>) -> Vec<OpenEpisode> {
    chats
        .iter()
        .filter_map(|(id, session)| Some((id.clone(), Arc::clone(session), session.episode()?)))
        .collect()
}

/// Tells the page about the sessions among `open` that were ended with no
/// loop running (a running loop's watcher says so itself), as `why`. The
/// spans are read off the caller's thread.
#[cfg(desktop)]
fn emit_ended(app: &AppHandle, open: Vec<OpenEpisode>, why: &'static str) {
    if open.is_empty() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<ShellState>();
        for (chat, session, open) in open {
            if session.episode().is_some() {
                continue;
            }
            let panel = episode::ended_panel(&state.config_dir, &chat, &open, session.frame(), why);
            let _ = app.emit(episode::EPISODE_EVENT, &panel);
        }
    });
}

/// Settings turned desktop control on or off. Off stops every chat's desktop
/// session (a running one is cancelled, an idle one is closed and its cards
/// denied), disarms the chats, and refuses the later desktop calls of a turn
/// that started with the switch on.
#[cfg(desktop)]
fn desktop_switched(app: &AppHandle, state: &ShellState, on: bool) {
    let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
    if on {
        chats.values().for_each(|session| session.desktop_on());
        return;
    }
    let open = open_episodes(&chats);
    chats.values().for_each(|session| {
        session.desktop_off();
    });
    drop(chats);
    emit_ended(app, open, "stop");
}

/// The top bar's recording indicator, the audio check's line and any run that
/// just finished (each handed over once). The window asks every second.
#[tauri::command]
fn record_status() -> screen_record::Status {
    screen_record::status()
}

/// The indicator's Stop. True when a recording was running.
#[tauri::command]
fn record_stop() -> bool {
    screen_record::stop()
}

/// Halt. Desktop only: phones have no desktop control, and the web app never
/// calls it (it is not in `remote::WEB_COMMANDS`).
#[tauri::command]
fn halt_desktop(app: AppHandle) -> Result<Vec<String>, String> {
    #[cfg(desktop)]
    {
        Ok(halt_now(&app))
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err("Halt stops desktop control, which runs on a computer.".into())
    }
}

/// The chat's open desktop episode as the panel draws it now, or `None`.
/// Desktop only, like Halt: a browser never sees the computer's screen.
/// The spans are read off the main thread.
#[tauri::command]
async fn episode_state(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Option<episode::Panel>, String> {
    let session = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&conversation_id)
        .cloned();
    let Some(open) = session.as_ref().and_then(|session| session.episode()) else {
        return Ok(None);
    };
    let frame = session.and_then(|session| session.frame());
    let config_dir = state.config_dir.clone();
    off_main(move || {
        Some(episode::panel(
            &config_dir,
            &conversation_id,
            &open.id,
            open.started_ms,
            nyx_core::now_ms(),
            frame,
            open.paused,
            open.cua,
        ))
    })
    .await
}

/// Arms or disarms the supervised desktop session for a chat: its next
/// messages, sent with desktop control on, run as an episode. Returns whether
/// it is armed now.
#[tauri::command]
fn episode_arm(state: State<'_, ShellState>, conversation_id: String, on: bool) -> bool {
    let session = session(&state, &conversation_id);
    session.arm_episode(on);
    session.episode_armed()
}

/// Whether the chat's supervised desktop session is armed or open.
#[tauri::command]
fn episode_armed(state: State<'_, ShellState>, conversation_id: String) -> bool {
    state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&conversation_id)
        .is_some_and(|s| s.episode_armed() || s.episode().is_some())
}

/// What OK or Deny on an episode card answers now: no desktop step waits on
/// an OK, so there is no card to answer. Kept until the page stops calling it.
pub(crate) const NO_EPISODE_CARD: &str =
    "Nothing on this chat waits for an OK: desktop steps run on their rail or are refused.";

/// The page's OK or Deny on an episode card. No step parks one any more, so
/// this always answers [`NO_EPISODE_CARD`].
#[tauri::command]
async fn episode_answer() -> Result<bool, String> {
    Err(NO_EPISODE_CARD.into())
}

/// Pause the open episode after the step it is on; the next message runs it
/// again. False when none is running.
#[tauri::command]
fn episode_pause(state: State<'_, ShellState>, conversation_id: String) -> bool {
    state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&conversation_id)
        .is_some_and(|session| session.pause_episode())
}

/// Stop the open episode: nothing more runs and every waiting card is denied.
#[tauri::command]
async fn episode_stop(
    app: AppHandle,
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<bool, String> {
    let session = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&conversation_id)
        .cloned();
    let Some(session) = session else {
        return Ok(false);
    };
    let Some(open) = session.episode() else {
        return Ok(false);
    };
    let config_dir = state.config_dir.clone();
    off_main(move || {
        let stopped = session.stop_episode();
        // A running loop ends it and its watcher says so; with none running, say it here.
        if stopped {
            let panel = episode::ended_panel(
                &config_dir,
                &conversation_id,
                &open,
                session.frame(),
                "stop",
            );
            let _ = app.emit(episode::EPISODE_EVENT, &panel);
        }
        stopped
    })
    .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HaltKeys {
    /// Super+Shift+Esc works from any app, not only this window.
    pub global: bool,
}

/// Settings → General's note on the Halt keys.
#[tauri::command]
fn get_halt_keys(state: State<'_, ShellState>) -> HaltKeys {
    HaltKeys {
        global: state.global_halt.load(std::sync::atomic::Ordering::SeqCst),
    }
}

/// Halt from any app, as the cabin's Halt keys. The cabin holds the same keys
/// when it runs; either app's Halt writes the shared halt stamp.
pub const HALT_HOTKEY: &str = "Super+Shift+Escape";

/// Registers [`HALT_HOTKEY`] on the global-shortcut plugin (`os_extras`).
/// Best effort: Wayland gives an app no global keys, and the cabin or another
/// app may hold them; Ctrl+Alt+H in the window, the button and the tray still
/// work. It only listens: nothing is typed or sent to other apps.
#[cfg(desktop)]
fn register_halt_keys(app: &AppHandle) -> bool {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
    if !capabilities::current().summon_hotkey {
        return false;
    }
    app.global_shortcut()
        .on_shortcut(HALT_HOTKEY, |app, _keys, event| {
            if event.state == ShortcutState::Pressed {
                halt_now(app);
            }
        })
        .is_ok()
}

/// New chat: the old conversation's worker ends. Its saved turns stay, so
/// History can open it again.
#[tauri::command]
fn close_chat(state: State<'_, ShellState>, conversation_id: String) {
    end_chat(&state, &conversation_id);
}

fn end_chat(state: &ShellState, conversation_id: &str) {
    drop_worker(state, conversation_id);
    // Drop the saved folder first, so a session with no turns can leave an
    // empty directory for `closed` to remove.
    let coding = state.code_sessions.holds(conversation_id);
    state.code_sessions.forget(conversation_id);
    if coding {
        lead::closed(&state.config_dir, conversation_id);
    }
    code_agent::bind(&state.config_dir, conversation_id, false);
    nyx_agent::code_panel::bind_session(conversation_id, &state.config_dir, None);
    if current(state).last_chat == conversation_id {
        set_last_chat(state, "");
    }
    state.trays.forget(conversation_id);
}

/// Ends the chat's worker only: the chat stays open and keeps its tray, and
/// its next message starts a worker that resumes from the saved file.
fn drop_worker(state: &ShellState, conversation_id: &str) {
    let removed = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(conversation_id);
    if let Some(session) = removed {
        session.cancel();
    }
    helper_asks::chat_ended(conversation_id);
    inbox::chat_ended(conversation_id);
}

/// The input kinds of the model a chat starts at, for the chips' notes.
fn model_mods(state: &ShellState) -> Vec<String> {
    attach::modalities(
        &state.config_dir,
        &nyx_agent::route::host::chat_start().0,
    )
}

/// A pasted or dropped file from the webview or the web app, as base64.
#[tauri::command]
async fn stage_attachment(
    state: State<'_, ShellState>,
    conversation_id: String,
    name: String,
    data: String,
) -> Result<attach::Staged, String> {
    let trays = state.trays.clone();
    let config_dir = state.config_dir.clone();
    let mods = model_mods(&state);
    off_main(move || {
        let mods: Vec<&str> = mods.iter().map(String::as_str).collect();
        trays.stage_base64(&config_dir, &conversation_id, &name, &data, &mods)
    })
    .await?
}

/// Files dropped on the window, by path. The window only: the web app sends
/// bytes.
#[tauri::command]
async fn stage_attachment_paths(
    state: State<'_, ShellState>,
    conversation_id: String,
    paths: Vec<String>,
) -> Result<Vec<attach::Outcome>, String> {
    let trays = state.trays.clone();
    let config_dir = state.config_dir.clone();
    let mods = model_mods(&state);
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    off_main(move || {
        stage_paths(
            &trays,
            &config_dir,
            &mods,
            &conversation_id,
            paths.into_iter(),
        )
    })
    .await
}

fn stage_paths(
    trays: &attach::Trays,
    config_dir: &Path,
    mods: &[String],
    conversation_id: &str,
    paths: impl Iterator<Item = PathBuf>,
) -> Vec<attach::Outcome> {
    let mods: Vec<&str> = mods.iter().map(String::as_str).collect();
    paths
        .map(|path| {
            trays
                .stage_path(config_dir, conversation_id, &path, &mods)
                .into()
        })
        .collect()
}

/// The composer's + button: the system picker, then each file is staged.
#[tauri::command]
async fn pick_attachments(
    app: AppHandle,
    conversation_id: String,
) -> Result<Vec<attach::Outcome>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let (trays, config_dir, mods) = {
            let state = app.state::<ShellState>();
            (
                state.trays.clone(),
                state.config_dir.clone(),
                model_mods(&state),
            )
        };
        let picked = app
            .dialog()
            .file()
            .set_title("Add to chat")
            .blocking_pick_files()
            .unwrap_or_default();
        let paths: Vec<PathBuf> = picked
            .into_iter()
            .filter_map(|p| p.into_path().ok())
            .collect();
        off_main(move || {
            stage_paths(
                &trays,
                &config_dir,
                &mods,
                &conversation_id,
                paths.into_iter(),
            )
        })
        .await
    }
    #[cfg(mobile)]
    {
        let _ = (app, conversation_id);
        Err(attach::NO_PICKER.into())
    }
}

/// The chip's ×.
#[tauri::command]
fn remove_attachment(state: State<'_, ShellState>, conversation_id: String, path: String) {
    state.trays.remove(&conversation_id, &path);
}

/// History: the shell's saved chats, newest first.
#[tauri::command]
async fn list_chats(state: State<'_, ShellState>) -> Result<Vec<history::ChatRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::list(&dir)).await
}

#[tauri::command]
async fn search_chats(
    state: State<'_, ShellState>,
    query: String,
) -> Result<Vec<history::ChatRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::search(&dir, &query)).await
}

/// Opens a saved chat: its newest `limit` lines, and it becomes the chat the
/// next launch reopens. The next message resumes it (`agent::serve`).
#[tauri::command]
async fn load_chat(
    state: State<'_, ShellState>,
    id: String,
    limit: Option<usize>,
) -> Result<history::Transcript, String> {
    let dir = state.config_dir.clone();
    let ticket = begin_chat_load(&state, &id);
    let shown =
        off_main(move || history::load(&dir, &id, limit.unwrap_or(history::LOAD_CAP))).await??;
    end_chat_load(&state, ticket, &shown.id);
    Ok(shown)
}

/// A saved chat folded into topic groups for the zoomed-out view.
#[tauri::command]
async fn chat_zoom(state: State<'_, ShellState>, id: String) -> Result<chat_zoom::Zoom, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_zoom::zoom(&dir, &id)).await?
}

/// The chat the Chat tab opens at launch: Main, made first if there is none.
#[tauri::command]
async fn get_start_chat(state: State<'_, ShellState>) -> Result<history::Transcript, String> {
    let dir = state.config_dir.clone();
    // Main is never a Code tab session.
    let ticket = begin_chat_load(&state, "");
    let shown = off_main(move || {
        let id = chat_tabs::ensure_main(&dir, nyx_core::now_ms())?;
        history::load(&dir, &id, history::LOAD_CAP)
    })
    .await??;
    end_chat_load(&state, ticket, &shown.id);
    Ok(shown)
}

/// Clear chat: a running reply stops and the chat's saved history goes.
/// Main always stays, so clearing it swaps in an empty Main and returns it;
/// any other chat returns nothing.
#[tauri::command]
async fn clear_chat(
    state: State<'_, ShellState>,
    id: String,
) -> Result<Option<history::Transcript>, String> {
    let dir = state.config_dir.clone();
    let doomed = id.clone();
    let fresh = off_main(move || {
        if chat_tabs::main_id(&dir).as_deref() == Some(doomed.trim()) {
            let main = chat_tabs::clear_main(&dir, nyx_core::now_ms())?;
            history::load(&dir, &main, history::LOAD_CAP).map(Some)
        } else {
            history::delete(&dir, &doomed).map(|()| None)
        }
    })
    .await??;
    end_chat(&state, &id);
    if let Some(shown) = &fresh {
        set_last_chat(&state, &shown.id);
    }
    Ok(fresh)
}

#[tauri::command]
async fn rename_chat(
    state: State<'_, ShellState>,
    id: String,
    title: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || history::rename(&dir, &id, &title)).await?
}

/// The page asks "Delete {title}?" first. A reply still running stops.
#[tauri::command]
async fn delete_chat(state: State<'_, ShellState>, id: String) -> Result<(), String> {
    let dir = state.config_dir.clone();
    let doomed = id.clone();
    off_main(move || history::delete(&dir, &doomed)).await??;
    end_chat(&state, &id);
    Ok(())
}

/// Tab strip: live chats (not archived / not soft-deleted).
#[tauri::command]
async fn list_chat_tabs(state: State<'_, ShellState>) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_tabs(&dir)).await
}

#[tauri::command]
async fn list_archived_chats(
    state: State<'_, ShellState>,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_archived(&dir)).await
}

#[tauri::command]
async fn list_deleted_chats(
    state: State<'_, ShellState>,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_deleted(&dir)).await
}

#[tauri::command]
async fn chat_tab_switch(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::switch_tab(&dir, &id)).await?
}

#[tauri::command]
async fn chat_tab_pin(state: State<'_, ShellState>, id: String) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::pin_tab(&dir, &id)).await?
}

#[tauri::command]
async fn chat_tab_rename(
    state: State<'_, ShellState>,
    id: String,
    title: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::rename_tab(&dir, &id, &title)).await?
}

#[tauri::command]
async fn chat_tab_archive(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::archive_tab(&dir, &id, nyx_core::now_ms())).await?
}

#[tauri::command]
async fn chat_tab_unarchive(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::unarchive_tab(&dir, &id)).await?
}

#[tauri::command]
async fn chat_tab_soft_delete(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::soft_delete_tab(&dir, &id, nyx_core::now_ms())).await?
}

#[tauri::command]
async fn chat_tab_restore_deleted(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::restore_deleted_tab(&dir, &id)).await?
}

/// Code tab: live sessions for one project (not archived, not deleted).
#[tauri::command]
async fn list_project_sessions(
    state: State<'_, ShellState>,
    project: String,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_project_sessions(&dir, &project)).await
}

/// Code tab: archived sessions for one project.
#[tauri::command]
async fn list_archived_project_sessions(
    state: State<'_, ShellState>,
    project: String,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_archived_project_sessions(&dir, &project)).await
}

/// Code tab: archive one project session in the chat-tab store. The file stays.
#[tauri::command]
async fn archive_project_session(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::archive_project_session(&dir, &id, nyx_core::now_ms())).await?
}

/// Code tab: put an archived project session back on the live list.
#[tauri::command]
async fn restore_project_session(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::restore_project_session(&dir, &id)).await?
}

/// Code tab: stop a running reply, then remove the chat and its session dir.
/// Main is refused before anything stops.
#[tauri::command]
async fn delete_project_session(state: State<'_, ShellState>, id: String) -> Result<(), String> {
    let dir = state.config_dir.clone();
    let check = id.clone();
    off_main(move || chat_tabs::require_project_session(&dir, &check)).await??;
    end_chat(&state, &id);
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::delete_project_session(&dir, &id)).await??;
    Ok(())
}

#[tauri::command]
async fn get_hangout_mode(state: State<'_, ShellState>) -> Result<chat_tabs::HangoutMode, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::get_hangout_mode(&dir)).await
}

#[tauri::command]
async fn set_hangout_mode(
    state: State<'_, ShellState>,
    mode: String,
) -> Result<chat_tabs::HangoutMode, String> {
    let dir = state.config_dir.clone();
    let parsed = chat_tabs::HangoutMode::parse(&mode)?;
    off_main(move || chat_tabs::set_hangout_mode(&dir, parsed)).await?
}

/// Where History's Delete all is armed; the second click inside its window
/// deletes (`history::delete_all`).
static DELETE_ALL_ARM: Mutex<history::DeleteArm> = Mutex::new(history::DeleteArm::new());

/// Delete all: the first click arms it, a second within 5 s (and not within
/// half a second, a double-click's second half) deletes the chats of this
/// app the first click counted, and answers with their ids. Replies still
/// running stop. When a chat can't be deleted, the ones before it are gone
/// and still named, with the reason in `error`, so their replies stop too.
#[tauri::command]
async fn delete_all_chats(state: State<'_, ShellState>) -> Result<history::DeleteAll, String> {
    let dir = state.config_dir.clone();
    let done =
        off_main(move || history::delete_all(&dir, &DELETE_ALL_ARM, std::time::Instant::now()))
            .await??;
    for id in &done.ids {
        end_chat(&state, id);
    }
    Ok(done)
}

/// Cancel on the armed Delete all, or its window lapsing on the page.
#[tauri::command]
fn cancel_delete_all() {
    DELETE_ALL_ARM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancel();
}

/// The sidebar's projects and folders, for History's Projects tree.
#[tauri::command]
async fn list_project_nodes(
    state: State<'_, ShellState>,
) -> Result<Vec<nyx_core::ProjectNode>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::project_nodes(&dir)).await?
}

/// Pins the chat, or unpins it when it is pinned; true when pinned now.
#[tauri::command]
async fn pin_chat(state: State<'_, ShellState>, id: String) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::toggle_pin(&dir, &id)).await?
}

/// Grok CLI sessions and the cabin's chats, read only.
#[tauri::command]
async fn list_read_only_chats(
    state: State<'_, ShellState>,
    query: String,
) -> Result<Vec<history::ReadOnlyRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::read_only(&dir, None, &query)).await
}

/// One of those chats' newest lines, shown in place; never resumed.
#[tauri::command]
async fn view_read_only_chat(
    state: State<'_, ShellState>,
    id: String,
) -> Result<history::Transcript, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::view_read_only(&dir, None, &id, history::LOAD_CAP)).await?
}

/// Tool steps a History search matched, over this app's chats.
#[tauri::command]
async fn search_steps(
    state: State<'_, ShellState>,
    query: String,
) -> Result<Vec<history::StepRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::step_search(&dir, &query)).await
}

/// A bubble's Delete message…, after the page asked. The ask `text` goes
/// alone; with `reply` its reply goes whole. A reply still running refuses.
/// The idle worker ends, so the next message resumes from the trimmed file.
#[tauri::command]
async fn forget_message(
    state: State<'_, ShellState>,
    id: String,
    reply: bool,
    text: Option<String>,
    later: usize,
) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    let key = id.clone();
    let removed =
        off_main(move || history::forget(&dir, &key, reply, text.as_deref(), later)).await??;
    // A chat on the Claude plan: Claude Code's own session still has it.
    if removed {
        claude_chat::forget_session(&state.config_dir, &id)?;
    }
    drop_worker(&state, &id);
    Ok(removed)
}

/// Agents: the open chat's to-dos and background tasks.
#[tauri::command]
async fn get_queue(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<queue::Queue, String> {
    let dir = state.config_dir.clone();
    off_main(move || queue::queue(&dir, &conversation_id)).await
}

/// Agents → Stop: one task by id, or every task of the chat without one.
#[tauri::command]
async fn stop_task(
    state: State<'_, ShellState>,
    conversation_id: String,
    task_id: Option<String>,
) -> Result<queue::Queue, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        queue::stop(&conversation_id, task_id.as_deref())?;
        Ok(queue::queue(&dir, &conversation_id))
    })
    .await?
}

/// Tasks → Steer: text for a running helper's next step. Desktop only, like
/// the chat it steers: it is not a web command.
#[tauri::command]
async fn steer_task(
    state: State<'_, ShellState>,
    conversation_id: String,
    task_id: String,
    text: String,
) -> Result<queue::Queue, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        queue::steer(&conversation_id, &task_id, &text)?;
        Ok(queue::queue(&dir, &conversation_id))
    })
    .await?
}

/// Tasks → the checks on the session's change before it can be committed.
/// Read only: nothing is committed, staged or pushed. `message` and
/// `allowed` are what the Commit card holds: the confirm text is for that
/// message, and the flagged lines the person allowed do not block. Desktop
/// only: it reads the project folder and the keychain, and is not a web
/// command.
#[tauri::command]
async fn ship_status(
    state: State<'_, ShellState>,
    conversation_id: String,
    message: Option<String>,
    allowed: Option<Vec<String>>,
) -> Result<code_commit::ShipStatus, String> {
    let dir = workspace_of(&state, Some(&conversation_id));
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    let draft = code_commit::Draft {
        message,
        allowed: allowed.unwrap_or_default(),
    };
    off_main(move || ship_gate::status(&config, &dir, &conversation_id, &cfg, &draft)).await
}

/// Tasks → Commit: the session's change becomes one commit on its branch.
/// Every check runs again; `confirmed` must be true and `command` must be
/// the exact text the confirm showed. Desktop only: it is not a web command.
#[tauri::command]
async fn ship_commit(
    state: State<'_, ShellState>,
    conversation_id: String,
    message: String,
    allowed: Vec<String>,
    confirmed: bool,
    command: Option<String>,
) -> Result<code_commit::Committed, String> {
    let dir = workspace_of(&state, Some(&conversation_id));
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    let draft = code_commit::Draft {
        message: Some(message),
        allowed,
    };
    off_main(move || {
        ship_gate::commit(
            &config,
            &dir,
            &conversation_id,
            &cfg,
            &draft,
            confirmed,
            command.as_deref(),
        )
    })
    .await?
}

/// Tasks → Waive: the person ships with one review blocker open. `tree` and
/// `at_ms` are the tree id and the time of the review the page showed.
/// Desktop only.
#[tauri::command]
async fn ship_waive(
    state: State<'_, ShellState>,
    conversation_id: String,
    tree: String,
    at_ms: u64,
    index: u32,
) -> Result<queue::Queue, String> {
    let dir = workspace_of(&state, Some(&conversation_id));
    let config = state.config_dir.clone();
    let cfg = current(&state).code_ship;
    off_main(move || {
        ship_gate::waive(&config, &dir, &conversation_id, &cfg, &tree, at_ms, index)?;
        Ok(queue::queue(&config, &conversation_id))
    })
    .await?
}

/// Tasks → Merge: a helper's work goes into the project folder. Desktop
/// only: it is not a web command.
#[tauri::command]
async fn merge_task_work(
    state: State<'_, ShellState>,
    conversation_id: String,
    key: String,
) -> Result<queue::Queue, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        queue::merge_work(&dir, &conversation_id, &key)?;
        Ok(queue::queue(&dir, &conversation_id))
    })
    .await?
}

/// Tasks → Finish merge (`finish`) or Put files back. Desktop only.
#[tauri::command]
async fn resume_task_work(
    state: State<'_, ShellState>,
    conversation_id: String,
    key: String,
    finish: bool,
) -> Result<queue::Queue, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        queue::resume_work(&dir, &conversation_id, &key, finish)?;
        Ok(queue::queue(&dir, &conversation_id))
    })
    .await?
}

/// Tasks → Discard or Delete worktree. Desktop only.
#[tauri::command]
async fn discard_task_work(
    state: State<'_, ShellState>,
    conversation_id: String,
    key: String,
) -> Result<queue::Queue, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        queue::discard_work(&dir, &conversation_id, &key)?;
        Ok(queue::queue(&dir, &conversation_id))
    })
    .await?
}

/// Tasks → Details: a helper's steps so far and its result. Reading it
/// leaves the result waiting for the session that started the helper.
#[tauri::command]
async fn get_task_detail(
    conversation_id: String,
    task_id: String,
) -> Result<queue::TaskDetail, String> {
    off_main(move || queue::detail(&conversation_id, &task_id)).await?
}

fn now_clock(clock: automations::Clock) -> nyx_core::LocalClock {
    clock.at(nyx_core::now_ms())
}

/// The top bar's "Quiet until HH:MM" chip while Settings → Behavior's quiet
/// hours hold right now on the page's clock; `None` outside them or with none set.
#[tauri::command]
fn quiet_chip(state: State<'_, ShellState>, clock: automations::Clock) -> Option<String> {
    quiet_chip_at(&current(&state).behavior, &now_clock(clock).hm())
}

fn quiet_chip_at(behavior: &settings::Behavior, now_hm: &str) -> Option<String> {
    if behavior.quiet_start.is_empty() {
        return None;
    }
    nyx_core::quiet_until_chip(now_hm, &behavior.quiet_start, &behavior.quiet_end)
}

/// The chat's transcript (without its chips blocks) and its follow-ups
/// while they still belong to its last reply, which rank in its row (a chat
/// opened from History, or the last chat after a restart, keeps them). A
/// chat with no file has none.
fn chip_chat(dir: &Path, id: &str) -> (Vec<(String, String)>, Option<chips::FollowUps>) {
    let _config = nyx_agent::perm::ConfigGuard::set(dir);
    let Ok(info) = nyx_agent::load_session(id) else {
        return (Vec::new(), None);
    };
    let pairs = chips::chat_pairs(&info);
    let ups = chips::follow_ups(dir, id, chips::user_turns(&pairs));
    (pairs, ups)
}

/// The quick chips for the composer (`conversation_id` the open chat, with
/// the box's `draft`), for Home, or for the empty palette. The cabin's engine, memory and ranker;
/// empty with Settings → Behavior → Suggestions off.
fn chip_row(
    state: &ShellState,
    surface: &str,
    conversation_id: Option<String>,
    draft: &str,
    mode: agent::SessionMode,
    clock: automations::Clock,
    remote: bool,
) -> Vec<chips::Chip> {
    let settings = current(state);
    if !settings.behavior.suggestions {
        return Vec::new();
    }
    let surface = match surface {
        chips::HOME => chips::HOME,
        chips::PALETTE => chips::PALETTE,
        chips::CODE => chips::CODE,
        _ => chips::COMPOSER,
    };
    let dir = &state.config_dir;
    let (chat, ups) = match (&conversation_id, surface) {
        (Some(id), chips::COMPOSER | chips::CODE) => chip_chat(dir, id),
        _ => (Vec::new(), None),
    };
    let follow = ups.map(|u| u.chips).unwrap_or_default();
    let local = now_clock(clock);
    let quiet = !settings.behavior.quiet_start.is_empty()
        && nyx_core::quiet_hours_active(
            &local.hm(),
            &settings.behavior.quiet_start,
            &settings.behavior.quiet_end,
        );
    let first_run = chat.is_empty() && history::list(dir).is_empty();
    #[cfg(desktop)]
    let focus_extra: Vec<_> = {
        let on = pc_helpers::read(dir).focus_help;
        state
            .focus_help
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .chip(on)
            .into_iter()
            .collect()
    };
    #[cfg(not(desktop))]
    let focus_extra: Vec<nyx_core::QuickChip> = Vec::new();
    let game_extra = game_companion::row_extra(
        &game_companion::lock(&state.game_session),
        surface,
        remote,
        local.now_ms,
    );
    // The Code agent's row gets no game or focus chips.
    let extra: Vec<nyx_core::QuickChip> = match surface {
        chips::COMPOSER => game_extra.into_iter().chain(focus_extra).collect(),
        chips::CODE => Vec::new(),
        _ => game_extra,
    };
    chips::row(
        dir,
        &state.chip_rows,
        chips::RowAsk {
            surface,
            chat: &chat,
            draft: if matches!(surface, chips::COMPOSER | chips::CODE) {
                draft
            } else {
                ""
            },
            follow_ups: &follow,
            mode: mode.as_str(),
            ai_ready: ai_ready(dir),
            first_run,
            hour: local.hour as u8,
            weekday: local.weekday,
            quiet_hours: quiet,
            now_ms: local.now_ms,
            extra: &extra,
            lane: settings.behavior.lane,
            remote,
        },
    )
}

#[tauri::command]
async fn quick_chips(
    app: AppHandle,
    surface: String,
    conversation_id: Option<String>,
    draft: Option<String>,
    mode: Option<agent::SessionMode>,
    clock: automations::Clock,
) -> Result<Vec<chips::Chip>, String> {
    off_main(move || {
        let state = app.state::<ShellState>();
        chip_row(
            &state,
            &surface,
            conversation_id,
            &draft.unwrap_or_default(),
            mode.unwrap_or_default(),
            clock,
            false,
        )
    })
    .await
}

/// A tap (`picked`) or a hide on a chip of the row `surface` last showed.
/// Teaches the ranker and the habits; the page acts on the tap itself.
#[tauri::command]
async fn chip_outcome(
    app: AppHandle,
    surface: String,
    id: String,
    picked: bool,
    clock: automations::Clock,
) -> Result<bool, String> {
    chip_outcome_from(app, surface, id, picked, clock, false).await
}

/// [`chip_outcome`] for the desktop or, `remote`, a paired browser: each
/// acts on the row it was shown.
async fn chip_outcome_from(
    app: AppHandle,
    surface: String,
    id: String,
    picked: bool,
    clock: automations::Clock,
    remote: bool,
) -> Result<bool, String> {
    off_main(move || {
        let state = app.state::<ShellState>();
        let local = now_clock(clock);
        chips::outcome(
            &state.config_dir,
            &state.chip_rows,
            &surface,
            &id,
            picked,
            (local.hour as u8, local.weekday, local.now_ms),
            remote,
        )
        .is_some()
    })
    .await
}

#[tauri::command]
async fn list_automations(
    state: State<'_, ShellState>,
    clock: automations::Clock,
) -> Result<Vec<automations::Row>, String> {
    let dir = state.config_dir.clone();
    let clock = now_clock(clock);
    off_main(move || {
        let list = automations::load(&dir)?;
        Ok(automations::rows(&list, clock))
    })
    .await?
}

#[tauri::command]
async fn add_automation(
    state: State<'_, ShellState>,
    text: String,
    clock: automations::Clock,
) -> Result<Vec<automations::Row>, String> {
    let dir = state.config_dir.clone();
    let clock = now_clock(clock);
    off_main(move || {
        let list = automations::add(&dir, &text, clock)?;
        Ok(automations::rows(&list, clock))
    })
    .await?
}

/// The Automations page's Routines list.
#[cfg(desktop)]
#[tauri::command]
async fn list_routines(state: State<'_, ShellState>) -> Result<Vec<routines_page::Row>, String> {
    let dir = state.config_dir.clone();
    off_main(move || routines_page::rows(&dir)).await
}

#[cfg(desktop)]
#[tauri::command]
fn set_routine_on(
    state: State<'_, ShellState>,
    name: String,
    on: bool,
) -> Result<Vec<routines_page::Row>, String> {
    nyx_agent::routine_triggers::set_on(&state.config_dir, &name, on)?;
    Ok(routines_page::rows(&state.config_dir))
}

/// Allow on a routine's row: its change steps, as the row showed them, may
/// run unattended.
#[cfg(desktop)]
#[tauri::command]
fn allow_routine(
    state: State<'_, ShellState>,
    name: String,
    hash: String,
) -> Result<Vec<routines_page::Row>, String> {
    routines_page::allow(&state.config_dir, &name, &hash)?;
    Ok(routines_page::rows(&state.config_dir))
}

#[cfg(desktop)]
#[tauri::command]
fn revoke_routine(
    state: State<'_, ShellState>,
    name: String,
) -> Result<Vec<routines_page::Row>, String> {
    routines_page::revoke(&state.config_dir, &name)?;
    Ok(routines_page::rows(&state.config_dir))
}

/// Apply on a routine's suggested fix.
#[cfg(desktop)]
#[tauri::command]
fn apply_routine_fix(state: State<'_, ShellState>, name: String) -> Result<String, String> {
    routines_page::apply_fix(&state.config_dir, &name)
}

#[cfg(desktop)]
#[tauri::command]
fn dismiss_routine_fix(
    state: State<'_, ShellState>,
    name: String,
) -> Result<Vec<routines_page::Row>, String> {
    routines_page::dismiss_fix(&state.config_dir, &name)?;
    Ok(routines_page::rows(&state.config_dir))
}

/// Undo on a routine's row: the newest saved change to it goes back.
#[cfg(desktop)]
#[tauri::command]
fn undo_routine(state: State<'_, ShellState>, name: String) -> Result<String, String> {
    routines_page::undo(&state.config_dir, &name)
}

#[cfg(desktop)]
#[tauri::command]
async fn run_routine_now(
    state: State<'_, ShellState>,
    name: String,
) -> Result<automations::RunResult, String> {
    let config_dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        routines_page::run_now(&config_dir, &name, &|| scheduled_route(&config_dir))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The Automations page's Suggested tiles.
#[tauri::command]
async fn list_suggested_automations(
    state: State<'_, ShellState>,
) -> Result<Vec<SuggestedTile>, String> {
    let dir = state.config_dir.clone();
    off_main(move || suggested::suggested(&dir)).await
}

/// Slot-filled starter Blueprints for the Automations gallery.
#[tauri::command]
async fn list_automation_blueprints() -> Result<Vec<nyx_core::Blueprint>, String> {
    off_main(nyx_core::blueprint_catalog).await
}

/// Add a Suggested tile: its seed becomes an automation.
#[tauri::command]
async fn add_suggested_automation(
    state: State<'_, ShellState>,
    seed: String,
    clock: automations::Clock,
) -> Result<Vec<automations::Row>, String> {
    let dir = state.config_dir.clone();
    let clock = now_clock(clock);
    off_main(move || {
        let list = suggested::add_suggested(&dir, &seed, clock)?;
        Ok(automations::rows(&list, clock))
    })
    .await?
}

#[tauri::command]
async fn set_automation_enabled(
    state: State<'_, ShellState>,
    id: String,
    enabled: bool,
    clock: automations::Clock,
) -> Result<Vec<automations::Row>, String> {
    let dir = state.config_dir.clone();
    let clock = now_clock(clock);
    off_main(move || {
        let list = automations::set_enabled(&dir, &id, enabled, clock)?;
        Ok(automations::rows(&list, clock))
    })
    .await?
}

/// Edit in place from the row's Edit box. Words with no time are refused.
#[tauri::command]
async fn edit_automation(
    state: State<'_, ShellState>,
    id: String,
    text: String,
    clock: automations::Clock,
) -> Result<Vec<automations::Row>, String> {
    let dir = state.config_dir.clone();
    let clock = now_clock(clock);
    off_main(move || {
        let list = automations::edit(&dir, &id, &text, clock)?;
        Ok(automations::rows(&list, clock))
    })
    .await?
}

/// The window's wall clock, so the scheduler fires jobs at local times. Only
/// this window reports it: a paired browser may be in another time zone.
#[tauri::command]
fn set_scheduler_clock(clock: automations::Clock) {
    #[cfg(desktop)]
    scheduler::note_ui_clock(clock, nyx_core::now_ms());
    #[cfg(not(desktop))]
    let _ = clock;
}

#[tauri::command]
async fn remove_automation(
    state: State<'_, ShellState>,
    id: String,
    clock: automations::Clock,
) -> Result<Vec<automations::Row>, String> {
    let dir = state.config_dir.clone();
    let clock = now_clock(clock);
    off_main(move || {
        let list = automations::remove(&dir, &id)?;
        Ok(automations::rows(&list, clock))
    })
    .await?
}

/// Runs one automation now, unattended: it can read, and every tool that
/// would need an OK is refused.
#[tauri::command]
async fn run_automation(
    app: AppHandle,
    state: State<'_, ShellState>,
    id: String,
) -> Result<automations::RunResult, String> {
    let result = run_automation_now(state, id.clone(), automations::RunOrigin::Window).await;
    #[cfg(desktop)]
    if result.is_ok() {
        let name = automations::load(&app.state::<ShellState>().config_dir)
            .ok()
            .and_then(|list| list.into_iter().find(|a| a.id == id))
            .map(|a| a.name)
            .unwrap_or_default();
        os_extras::automation_finished(&app, &name);
    }
    #[cfg(mobile)]
    let _ = app;
    result
}

/// [`run_automation`] without the notification, started by `by`: the window,
/// or a paired browser.
async fn run_automation_now(
    state: State<'_, ShellState>,
    id: String,
    by: automations::RunOrigin,
) -> Result<automations::RunResult, String> {
    let settings = current(&state);
    let config_dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (route, gate) = run_now_route(&settings, by, &config_dir)?;
        automations::run_now(
            &config_dir,
            &id,
            route.client,
            &nyx_agent::route::host::chat_start().0,
            route.workspace,
            gate,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The route and gate a Run now started by `by` goes with. A browser's goes
/// with the window's settings minus desktop control, as its chats do, and
/// runs as a browser's, so what it starts and writes is a browser's too.
fn run_now_route(
    settings: &ShellSettings,
    by: automations::RunOrigin,
    config_dir: &Path,
) -> Result<(agent::Route, unattended::RunGate), String> {
    let settings = match by {
        automations::RunOrigin::Window => settings.clone(),
        automations::RunOrigin::Browser => web_settings(settings.clone()),
    };
    let route = route(&settings, agent::SessionMode::Chat, config_dir)?;
    let gate = run_gate(&route).with_origin(by);
    Ok((route, gate))
}

fn workspace(state: &ShellState) -> PathBuf {
    agent::workspace_for(&current(state).workspace)
}

/// The folder a line typed in `conversation_id` works in: a Code tab
/// session's own, else the app's.
/// `/sync` and `/inhabit` ask this computer's hub, which a browser can't reach.
#[cfg(desktop)]
fn hub_slash(
    config_dir: &Path,
    remote: bool,
    app: Option<&AppHandle>,
    send: slash::HubSend,
) -> Result<slash::Effect, String> {
    let share = app
        .filter(|_| !remote)
        .and_then(|app| app.try_state::<Arc<hub_share::HubShare>>())
        .ok_or_else(|| "That works on your computer.".to_string())?;
    hub_send::check(config_dir, &share, send)
}

#[cfg(not(desktop))]
fn hub_slash(
    _config_dir: &Path,
    _remote: bool,
    _app: Option<&AppHandle>,
    _send: slash::HubSend,
) -> Result<slash::Effect, String> {
    Err("That works on your computer.".into())
}

/// How a screen recording's report reaches the chat that asked: Grok
/// through the usual model client, then the report saved into the chat as
/// an assistant message and shown at once if the chat is open.
fn report_into_chat(
    state: &ShellState,
    app: &AppHandle,
    conversation_id: Option<&str>,
) -> screen_record::Reporter {
    let (app, asks) = (app.clone(), app.clone());
    let cwd = workspace_of(state, conversation_id);
    let ask_cwd = cwd.clone();
    screen_record::Reporter {
        client: Box::new(|| {
            model_client()
                .map(|(client, _)| Box::new(client) as Box<dyn nyx_agent::ModelClient>)
        }),
        deliver: Box::new(move |chat, text| deliver_report(&app, &cwd, chat, text)),
        confirm: Box::new(move |chat, prompt, yes| {
            // Kept in the chat too, so a closed or reloaded chat still has
            // the draft and the line that saves it. The open chat shows the card.
            let kept = screen_skill::kept_ask(prompt, yes);
            if agent::save_report(chat, &ask_cwd.display().to_string(), &kept).is_err() {
                return;
            }
            let _ = asks.emit(
                CHAT_EVENT,
                serde_json::json!({
                    "conversationId": chat,
                    "event": agent::UiEvent::Confirm {
                        command: "/record --skill".into(),
                        prompt: prompt.into(),
                        yes: yes.into(),
                    },
                    "helper": true,
                }),
            );
        }),
    }
}

/// Saves `text` into `chat` as Grok's message and tells the page. Grok
/// reads it with the chat's next message (`agent::save_report`).
fn deliver_report(app: &AppHandle, cwd: &Path, chat: &str, text: &str) {
    if agent::save_report(chat, &cwd.display().to_string(), text).is_err() {
        return;
    }
    let _ = app.emit(
        CHAT_EVENT,
        serde_json::json!({
            "conversationId": chat,
            "event": agent::UiEvent::Report { text: text.to_string() },
            "helper": true,
        }),
    );
}

fn workspace_of(state: &ShellState, conversation_id: Option<&str>) -> PathBuf {
    conversation_id
        .and_then(|id| state.code_sessions.of(id))
        .unwrap_or_else(|| workspace(state))
}

/// What a Home or Objectives read takes from the window or a browser.
struct HomeArgs {
    config_dir: PathBuf,
    workspace: PathBuf,
    settings: ShellSettings,
    clock: nyx_core::LocalClock,
    conversation_id: Option<String>,
    /// A paired browser, which sees only the chats it started.
    web: Option<Arc<remote::WebAccess>>,
}

fn home_args(
    state: &ShellState,
    clock: automations::Clock,
    conversation_id: Option<String>,
    web: Option<Arc<remote::WebAccess>>,
) -> HomeArgs {
    HomeArgs {
        config_dir: state.config_dir.clone(),
        workspace: workspace(state),
        settings: current(state),
        clock: now_clock(clock),
        conversation_id,
        web,
    }
}

/// Runs `read` off the main thread with the sources `args` names.
pub(crate) async fn home_read<T: Send + 'static>(
    args: HomeArgs,
    read: impl FnOnce(&home::Sources<'_>) -> T + Send + 'static,
) -> Result<T, String> {
    off_main(move || {
        let owns = |id: &str| args.web.as_ref().is_some_and(|web| web.owns(id));
        read(&home::Sources {
            config_dir: &args.config_dir,
            workspace: &args.workspace,
            settings: &args.settings,
            caps: capabilities::current(),
            clock: args.clock,
            viewer: match args.web {
                Some(_) => home::Viewer::Web(&owns),
                None => home::Viewer::Desktop,
            },
            conversation_id: args.conversation_id.clone(),
        })
    })
    .await
}

/// Edit Home: today's slots, every module and the presets.
#[tauri::command]
async fn home_catalog(state: State<'_, ShellState>) -> Result<home::Catalog, String> {
    let dir = state.config_dir.clone();
    off_main(move || home::catalog(&dir)).await
}

/// Edit Home → Save. The same `home_layout.json` the cabin reads.
#[tauri::command]
async fn set_home_layout(
    state: State<'_, ShellState>,
    pick: nyx_core::home::HomePick,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || home::save_pick(&dir, &pick)).await?
}

/// Home: the cabin's tiles from `home_layout.json`, filled where the shell
/// can (all reads use local JSON and background snapshots).
#[tauri::command]
async fn get_home(
    state: State<'_, ShellState>,
    clock: automations::Clock,
    conversation_id: Option<String>,
) -> Result<home::Page, String> {
    startup_timing::mark_first_invoke("get_home");
    home_read(home_args(&state, clock, conversation_id, None), home::page).await
}

/// Chat's side column: the PC Rig tile, without reading the rest of Home.
#[tauri::command]
async fn get_pc_snapshot(
    state: State<'_, ShellState>,
) -> Result<nyx_core::home::TileView, String> {
    startup_timing::mark_first_invoke("get_pc_snapshot");
    let dir = state.config_dir.clone();
    off_main(move || home_tiles::pc_tile(&dir)).await
}

/// Objectives: the open chat's checklist, level, XP and weekly streak.
#[tauri::command]
async fn get_mission(
    state: State<'_, ShellState>,
    clock: automations::Clock,
    conversation_id: Option<String>,
) -> Result<home::MissionPage, String> {
    let args = home_args(&state, clock, conversation_id, None);
    home_read(args, |src| home::mission_for(src, src.clock.now_ms)).await
}

/// Objectives → Accept as done, or Undo. Not a web command.
#[tauri::command]
async fn set_mission_done(
    state: State<'_, ShellState>,
    clock: automations::Clock,
    conversation_id: Option<String>,
    done: bool,
) -> Result<home::MissionPage, String> {
    let args = home_args(&state, clock, conversation_id, None);
    home_read(args, move |src| {
        home::toggle_for(src, done, src.clock.now_ms)
    })
    .await?
}

/// Objectives → My goals, Today's picks and This season.
#[tauri::command]
async fn get_goals(
    state: State<'_, ShellState>,
    clock: automations::Clock,
) -> Result<nyx_core::objectives::Board, String> {
    let dir = state.config_dir.clone();
    let now = nyx_core::now_ms();
    off_main(move || goals::board(&dir, now, clock.at(now).utc_offset_min())).await
}

/// Objectives → add a goal, +1, Done, Drop, Track or Not now. A paired
/// phone may do these too: goals are the player's own list.
#[tauri::command]
async fn goal_act(
    state: State<'_, ShellState>,
    clock: automations::Clock,
    acts: Vec<nyx_core::objectives::GoalAct>,
) -> Result<goals::Saved, String> {
    let dir = state.config_dir.clone();
    let now = nyx_core::now_ms();
    off_main(move || {
        let library = if acts
            .iter()
            .any(|a| matches!(a, nyx_core::objectives::GoalAct::Add { .. }))
        {
            goals::library()
        } else {
            Vec::new()
        };
        goals::act(&dir, &acts, &library, now, clock.at(now).utc_offset_min())
    })
    .await?
}

/// Every connector call can wait on a server's slot while chat or a check
/// holds it for up to the startup or tool timeout, so all of them run off
/// the main thread.
async fn off_main<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(job)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_team(state: State<'_, ShellState>) -> Result<team::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || team::load(&dir)).await?
}

#[tauri::command]
async fn team_save_agent(
    app: tauri::AppHandle,
    state: State<'_, ShellState>,
    agent: nyx_core::agent_team::Profile,
    add: bool,
) -> Result<team::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let page = team::save_agent(&dir, agent, add)?;
        recheck_door(&app);
        Ok(page)
    })
    .await?
}

#[tauri::command]
async fn team_remove_agent(
    app: tauri::AppHandle,
    state: State<'_, ShellState>,
    id: String,
) -> Result<team::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let page = team::remove_agent(&dir, &id)?;
        recheck_door(&app);
        Ok(page)
    })
    .await?
}

/// After an agent is saved or removed, a paired computer it is no longer
/// shared with loses its running turns. Only an agent's own fields decide
/// what a computer reaches, so team edits need no recheck.
fn recheck_door(app: &tauri::AppHandle) {
    #[cfg(desktop)]
    if let Some(share) = app.try_state::<Arc<hub_share::HubShare>>() {
        share.recheck();
    }
    #[cfg(not(desktop))]
    let _ = app;
}

/// The computers paired with this one, for the Team page's share list. No
/// pairing code, and memory only. Desktop only, like the hub.
#[cfg(desktop)]
#[tauri::command]
fn team_computers(share: State<'_, Arc<hub_share::HubShare>>) -> Vec<hub_share::PeerView> {
    share.computers()
}

#[tauri::command]
async fn team_save_team(
    state: State<'_, ShellState>,
    team: nyx_core::agent_team::Team,
    add: bool,
) -> Result<team::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || team::save_team(&dir, team, add)).await?
}

#[tauri::command]
async fn team_remove_team(state: State<'_, ShellState>, id: String) -> Result<team::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || team::remove_team(&dir, &id)).await?
}

/// The agent task log, newest first.
#[tauri::command]
async fn get_agent_tasks(
    state: State<'_, ShellState>,
) -> Result<Vec<nyx_core::agent_tasks::TaskRecord>, String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_core::agent_tasks::recent(&dir, 200)).await
}

#[tauri::command]
async fn clear_agent_tasks(state: State<'_, ShellState>) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || nyx_core::agent_tasks::clear(&dir)).await?
}

#[tauri::command]
async fn get_journal(state: State<'_, ShellState>) -> Result<journal::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || journal::load(&dir)).await?
}

#[tauri::command]
async fn get_meetings(
    state: State<'_, ShellState>,
    query: Option<String>,
) -> Result<meetings::Page, String> {
    let dir = state.config_dir.clone();
    let q = query.unwrap_or_default();
    off_main(move || meetings::load(&dir, &q)).await?
}

#[tauri::command]
async fn meetings_act(
    state: State<'_, ShellState>,
    act: meetings::Act,
    query: Option<String>,
) -> Result<meetings::Page, String> {
    let dir = state.config_dir.clone();
    let q = query.unwrap_or_default();
    off_main(move || meetings::act(&dir, act, &q)).await?
}

#[tauri::command]
async fn get_wake_word(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<wake_word::Page, String> {
    let dir = state.config_dir.clone();
    let page = off_main(move || wake_word::load(&dir)).await??;
    os_extras::sync_tray_wake(&app, page.listening_active);
    Ok(page)
}

#[tauri::command]
async fn wake_word_act(
    app: AppHandle,
    state: State<'_, ShellState>,
    act: wake_word::Act,
) -> Result<wake_word::Page, String> {
    let dir = state.config_dir.clone();
    let page = off_main(move || wake_word::act(&dir, act)).await??;
    os_extras::sync_tray_wake(&app, page.listening_active);
    Ok(page)
}

/// Feed one on-device transcript snippet into the wake matcher. Must not be
/// cloud STT — always-listen stays local.
#[tauri::command]
async fn wake_word_feed_local(
    state: State<'_, ShellState>,
    text: String,
) -> Result<wake_word::FeedResult, String> {
    let dir = state.config_dir.clone();
    off_main(move || wake_word::feed_local(&dir, &text)).await?
}

/// Feed one 16 kHz mono s16le base64 audio block into the strictly RAM-only
/// wake ring buffer + Silero VAD gate (desktop-only, never exposed to web).
#[tauri::command]
async fn wake_word_push_pcm(
    state: State<'_, ShellState>,
    block: String,
) -> Result<wake_word::FeedResult, String> {
    use base64::Engine as _;
    if block.len() / 4 * 3 > voice_live::BLOCK_MAX + 3 {
        return Err(voice_live::BAD_BLOCK.into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(block.trim())
        .map_err(|_| voice_live::BAD_BLOCK.to_string())?;
    let dir = state.config_dir.clone();
    off_main(move || match voice_live::push_to_wake_if_idle(&dir, &bytes)? {
        Some(outcome) => Ok(outcome.feed),
        None => Ok(wake_word::FeedResult {
            kind: "none".into(),
            phrase: None,
            profile_id: None,
            phase: "paused".into(),
        }),
    })
    .await?
}

#[tauri::command]
async fn journal_add(
    state: State<'_, ShellState>,
    question: String,
) -> Result<journal::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || journal::add(&dir, &question)).await?
}

#[tauri::command]
async fn journal_act(
    state: State<'_, ShellState>,
    id: String,
    act: journal::Act,
) -> Result<journal::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || journal::act(&dir, &id, act)).await?
}

#[tauri::command]
async fn journal_to_mission(
    state: State<'_, ShellState>,
    id: String,
    conversation_id: String,
) -> Result<journal::Mission, String> {
    let dir = state.config_dir.clone();
    off_main(move || journal::to_mission(&dir, &id, &conversation_id)).await?
}

/// The board file's mtime; the page reloads only when it changes.
#[tauri::command]
async fn workboard_stamp(state: State<'_, ShellState>) -> Result<u64, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::stamp(&dir)).await
}

/// A card's progress log tail, read when its drawer opens.
#[tauri::command]
async fn workboard_log(
    state: State<'_, ShellState>,
    id: String,
) -> Result<Vec<nyx_core::WorkLogEvent>, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::log_tail(&dir, &id)).await
}

/// Resume a paused or interrupted run from its checkpoint (KB-03). An
/// automation's or a background run's card resumes as an unattended run on
/// that card; any other card sends its resume block once in its chat. A
/// resumed step that may drive the desktop asks the game guard first.
#[tauri::command]
async fn workboard_resume(
    state: State<'_, ShellState>,
    id: String,
    conversation_id: String,
) -> Result<workboard::Resume, String> {
    let settings = current(&state);
    let dir = state.config_dir.clone();
    // The chats the page sends into: the card's, and the open one.
    let busy: std::collections::HashSet<String> = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, s)| s.busy())
        .map(|(id, _)| id.clone())
        .collect();
    let resumed = off_main(move || {
        let card =
            nyx_core::work_run::read_board_file(&nyx_core::work_run::board_path(&dir))?
                .into_iter()
                .find(|c| c.id == id)
                .ok_or_else(|| workboard::GONE.to_string())?;
        if nyx_core::work_resume::resume_touches_desktop(&card, settings.desktop_control) {
            if let Some(why) = unattended::game_hold() {
                return Err(why);
            }
        }
        if !run_resume::unattended_card(&card) {
            // The page sends the block into the chat; a busy chat would drop it.
            let into = [
                card.thread_id.as_deref().unwrap_or_default(),
                conversation_id.as_str(),
                settings.last_chat.as_str(),
            ];
            if into.iter().any(|c| busy.contains(*c)) {
                return Err("Wait for the chat to finish its answer first.".into());
            }
            let mode =
                unattended::RunGate::scheduled(settings.approvals.mode(), false, None).wire();
            return workboard::resume(&dir, &id, &conversation_id, mode);
        }
        resume_in_background(&dir, &settings, &id, false)?;
        Ok(workboard::Resume {
            conversation_id: String::new(),
            prompt: String::new(),
            background: true,
            page: workboard::load(&dir)?,
        })
    })
    .await??;
    noted_resume(&state.config_dir, resumed)
}

/// A resume the page sends at once in its chat, noted with the chat as
/// typed by no one: its block is the card's checkpoint and steps, which the
/// model wrote.
fn noted_resume(
    config_dir: &Path,
    resumed: workboard::Resume,
) -> Result<workboard::Resume, String> {
    if !resumed.background {
        turns::note_sent(
            config_dir,
            &resumed.conversation_id,
            &resumed.prompt,
            &nyx_core::Typed::nothing(),
        )?;
    }
    Ok(resumed)
}

/// Start an unattended resume of card `id`: the card goes to Doing now, and
/// the run goes on its own thread.
fn resume_in_background(
    dir: &Path,
    settings: &ShellSettings,
    id: &str,
    auto: bool,
) -> Result<(), String> {
    let route = route(settings, agent::SessionMode::Chat, dir)?;
    let (model, _) = nyx_agent::route::host::chat_start();
    let gate = run_gate(&route);
    let job = run_resume::prepare(
        dir,
        id,
        &model,
        gate,
        auto,
        &nyx_agent::session_intact,
        bg_runs::live_count(),
        nyx_core::now_ms(),
    )?;
    let (dir, client, workspace) = (dir.to_path_buf(), route.client, route.workspace);
    std::thread::spawn(move || {
        run_resume::run(&dir, job, client, &model, workspace);
    });
    Ok(())
}

/// Every five seconds: the agent's own interrupted automation and background
/// cards resume once per interruption, twice a day at most; past that they
/// wait in Blocked and the bell says so. While runs are full, the agent is
/// signed out or a game holds the desktop, a card waits, its try unspent.
#[cfg(desktop)]
fn start_auto_resume(app: AppHandle) {
    use nyx_core::work_resume::AutoResume;
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        let state = app.state::<ShellState>();
        let dir = state.config_dir.clone();
        let now = nyx_core::now_ms();
        for (card, decision) in run_resume::auto_picks(&dir, now) {
            match decision {
                AutoResume::GiveUp => {
                    if let Some(stopped) = run_resume::give_up(&dir, &card.id, now) {
                        os_extras::auto_resume_stopped(&app, &stopped.text);
                        let _ = app.emit(run_resume::AUTO_RESUME_EVENT, &stopped);
                    }
                }
                AutoResume::Go => {
                    let settings = current(&state);
                    let game = unattended::game_hold();
                    let waits = run_resume::waits(
                        &card,
                        bg_runs::live_count(),
                        settings.desktop_control,
                        game.as_deref(),
                    );
                    if waits || chat_client(&dir).is_err() {
                        continue;
                    }
                    if let Err(why) = resume_in_background(&dir, &settings, &card.id, true) {
                        run_resume::auto_failed(&dir, &card.id, &why, now);
                    }
                }
            }
        }
    });
}

/// Workboard → a card's own chat: Say gives the card its chat (the page's
/// new id when it has none here) and the message, which the page then sends
/// with `send_chat`, so it streams like any chat. Desktop only.
#[tauri::command]
async fn workboard_say(
    state: State<'_, ShellState>,
    id: String,
    text: nyx_core::Typed,
    conversation_id: String,
) -> Result<card_chat::Say, String> {
    let dir = state.config_dir.clone();
    let typed = text.clone();
    let said =
        off_main(move || card_chat::say(&dir, &id, text.as_str(), &conversation_id)).await??;
    noted_say(&state.config_dir, said, &typed)
}

/// A card chat's message, noted with its chat: it holds the card's work
/// prompt and notes, and of it the person typed only `typed`.
fn noted_say(
    config_dir: &Path,
    said: card_chat::Say,
    typed: &nyx_core::Typed,
) -> Result<card_chat::Say, String> {
    turns::note_sent(config_dir, &said.conversation_id, &said.message, typed)?;
    Ok(said)
}

/// The Workboard's queue, while the cabin is closed: once a second, the
/// oldest queued card starts as a turn in its own chat when no chat of yours
/// runs, no other queued card runs, there is room for background runs, no
/// game holds it and the agent is ready.
#[cfg(desktop)]
fn start_card_queue(app: AppHandle) {
    std::thread::spawn(move || {
        let config_dir = app.state::<ShellState>().config_dir.clone();
        card_chat::seed(&config_dir);
        let mut queue = card_chat::Queue::default();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let state = app.state::<ShellState>();
            let foreground = state
                .chats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .any(|s| s.busy());
            let gate = nyx_core::work_triage::QueueGate {
                foreground,
                bg_live: bg_runs::live_count() + run_resume::live_count(),
                game: nyx_core::work_chat::queue_game_wait(&nyx_desktop::game_guard::peek()),
                ..Default::default()
            };
            let now = nyx_core::now_ms();
            let mode = match current(&state).approvals {
                settings::Approvals::Auto => nyx_core::wire::PermissionMode::Auto,
                settings::Approvals::Always => nyx_core::wire::PermissionMode::AlwaysApprove,
            };
            let ready = || chat_client(&config_dir).is_ok();
            let new_chat = || card_chat::new_chat_id(now);
            let look = card_chat::Look {
                now,
                gate,
                ready: &ready,
                new_chat: &new_chat,
                mode,
            };
            let Some(start) = queue.tick(&config_dir, look) else {
                continue;
            };
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<ShellState>();
                // A queued card's work prompt: no one typed it.
                let turn = Turn {
                    text: start.message,
                    typed: nyx_core::Typed::nothing(),
                    mode: None,
                    attachments: Vec::new(),
                    clock: None,
                };
                let settings = current(&state);
                let _ = chat_turn(app.clone(), &state, start.chat, turn, settings).await;
            });
        }
    });
}

/// Sessions board facts from live chats, inbox waits, and transcript PR links.
/// A tile shows its chat's title and last line, so a paired browser (`web`)
/// gets only the chats a browser started, never the window's.
fn sessions_board_facts(state: &ShellState, web: bool) -> Vec<sessions_board::SessionFact> {
    use sessions_board::{RunStatus, SessionFact};
    let dir = &state.config_dir;
    let mut rows = history::list(dir);
    if web {
        let readable = web_chats::readable(dir);
        rows.retain(|row| readable.sees(&row.id));
    }
    let waiting: std::collections::HashSet<String> = {
        let mut set: std::collections::HashSet<String> = inbox::decisions(dir)
            .into_iter()
            .filter(|d| !d.chat_id.is_empty())
            .map(|d| d.chat_id)
            .collect();
        for row in &rows {
            if helper_asks::needs_you(&row.id) {
                set.insert(row.id.clone());
            }
        }
        set
    };
    let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
    let mut facts = Vec::with_capacity(rows.len());
    for row in rows {
        let busy = chats.get(&row.id).is_some_and(|s| s.busy()) || helper_asks::in_turn(&row.id);
        let failed = session_recently_failed(dir, &row.id);
        let run = if waiting.contains(&row.id) {
            RunStatus::Waiting
        } else if failed {
            RunStatus::Failed
        } else if busy {
            RunStatus::Running
        } else {
            RunStatus::Idle
        };
        let (preview, prs, involving_me) = session_tile_bits(dir, &row.id);
        facts.push(SessionFact {
            id: row.id,
            title: row.title,
            updated_ms: row.updated,
            preview,
            run,
            prs,
            involving_me,
        });
    }
    facts
}

fn session_recently_failed(config_dir: &Path, id: &str) -> bool {
    let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
    match nyx_agent::work_for(id) {
        Ok(works) => works.iter().any(|w| {
            matches!(w.ended, Some(nyx_agent::Ended::Failed(_)))
                && !matches!(
                    w.state,
                    nyx_agent::WorkState::Merged | nyx_agent::WorkState::Discarded
                )
        }),
        Err(_) => false,
    }
}

fn session_tile_bits(config_dir: &Path, id: &str) -> (String, Vec<sessions_board::PrLink>, bool) {
    match history::load(config_dir, id, 40) {
        Ok(t) => {
            let mut involving_me = false;
            let mut blob = String::new();
            for line in &t.lines {
                if matches!(line.role, history::Role::User) {
                    involving_me = true;
                }
                if !blob.is_empty() {
                    blob.push(' ');
                }
                blob.push_str(&line.text);
            }
            let preview = t
                .lines
                .iter()
                .rev()
                .find(|l| !l.text.trim().is_empty())
                .map(|l| l.text.clone())
                .unwrap_or_default();
            (preview, sessions_board::extract_prs(&blob), involving_me)
        }
        Err(_) => (String::new(), Vec::new(), true),
    }
}

/// Sessions board: conversations in columns by rules and pins.
#[tauri::command]
async fn get_sessions_board(
    state: State<'_, ShellState>,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::Page, String> {
    sessions_board_get(&state, false, filter, query).await
}

/// [`get_sessions_board`], for a paired browser when `web`.
async fn sessions_board_get(
    state: &ShellState,
    web: bool,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::Page, String> {
    let filter = sessions_board::PersonalFilter::parse(filter.as_deref().unwrap_or("everyone"));
    let query = query.unwrap_or_default();
    let dir = state.config_dir.clone();
    let facts = sessions_board_facts(state, web);
    off_main(move || Ok(sessions_board::page_from(&dir, facts, filter, &query))).await?
}

#[tauri::command]
async fn sessions_board_stamp(state: State<'_, ShellState>) -> Result<u64, String> {
    let dir = state.config_dir.clone();
    off_main(move || Ok(sessions_board::stamp(&dir))).await?
}

#[tauri::command]
async fn sessions_board_pin(
    state: State<'_, ShellState>,
    id: String,
    column_id: String,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::Page, String> {
    sessions_board_pin_for(&state, false, id, column_id, filter, query).await
}

/// [`sessions_board_pin`], for a paired browser when `web`.
async fn sessions_board_pin_for(
    state: &ShellState,
    web: bool,
    id: String,
    column_id: String,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::Page, String> {
    let filter = sessions_board::PersonalFilter::parse(filter.as_deref().unwrap_or("everyone"));
    let query = query.unwrap_or_default();
    let dir = state.config_dir.clone();
    let facts = sessions_board_facts(state, web);
    off_main(move || {
        let mut spec = sessions_board::load(&dir);
        sessions_board::set_pin(&mut spec, &id, &column_id)?;
        sessions_board::save(&dir, &spec)?;
        Ok(sessions_board::page_from(&dir, facts, filter, &query))
    })
    .await?
}

/// Board agent reshape: deterministic column edits (Auto only; no model picker).
#[tauri::command]
async fn sessions_board_reshape(
    state: State<'_, ShellState>,
    instruction: String,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::ReshapeResult, String> {
    sessions_board_reshape_for(&state, false, instruction, filter, query).await
}

/// [`sessions_board_reshape`], for a paired browser when `web`.
async fn sessions_board_reshape_for(
    state: &ShellState,
    web: bool,
    instruction: String,
    filter: Option<String>,
    query: Option<String>,
) -> Result<sessions_board::ReshapeResult, String> {
    let filter = sessions_board::PersonalFilter::parse(filter.as_deref().unwrap_or("everyone"));
    let query = query.unwrap_or_default();
    let dir = state.config_dir.clone();
    let facts = sessions_board_facts(state, web);
    off_main(move || {
        let mut spec = sessions_board::load(&dir);
        let note = sessions_board::reshape(&mut spec, &instruction)?;
        sessions_board::save(&dir, &spec)?;
        Ok(sessions_board::ReshapeResult {
            note,
            page: sessions_board::page_from(&dir, facts, filter, &query),
        })
    })
    .await?
}

/// Workboard: the cabin's work cards from the same file, through the shared
/// board lock and merge.
#[tauri::command]
async fn get_workboard(state: State<'_, ShellState>) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::load(&dir)).await?
}

#[tauri::command]
async fn workboard_add(
    state: State<'_, ShellState>,
    title: String,
    detail: String,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::add(&dir, &title, &detail)).await?
}

#[tauri::command]
async fn workboard_act(
    state: State<'_, ShellState>,
    id: String,
    act: workboard::Act,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::act(&dir, &id, act)).await?
}

#[tauri::command]
async fn workboard_work(
    state: State<'_, ShellState>,
    id: String,
    conversation_id: Option<String>,
) -> Result<workboard::Work, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::work_in(&dir, &id, conversation_id.as_deref())).await?
}

/// Delete every archived card archived `days` ago or more (0: all of them),
/// with their logs. The page asks first with the count.
/// Start a playbook on a card: linked, then started as Work.
#[tauri::command]
async fn workboard_playbook(
    state: State<'_, ShellState>,
    id: String,
    playbook: String,
    name: String,
) -> Result<workboard::Work, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::start_playbook(&dir, &id, &playbook, &name)).await?
}

/// Home's Playbooks row: start that playbook on a new Workboard card.
#[tauri::command]
async fn home_run_playbook(
    state: State<'_, ShellState>,
    id: String,
) -> Result<workboard::Work, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let page = playbooks::load(&dir);
        let row = page
            .rows
            .iter()
            .find(|r| r.id == id)
            .ok_or("That playbook is gone. Open Playbooks to pick another.")?;
        workboard::start_playbook_card(&dir, &row.id, &row.name, &row.summary)
    })
    .await?
}

/// Make it recurring: an automation from the card that then owns it.
#[tauri::command]
async fn workboard_recur(
    state: State<'_, ShellState>,
    id: String,
    choice: usize,
    clock: automations::Clock,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    let clock = now_clock(clock);
    let by = automations::RunOrigin::Window;
    off_main(move || workboard::make_recurring(&dir, &id, choice, clock, by)).await?
}

#[tauri::command]
async fn workboard_delete_archived(
    state: State<'_, ShellState>,
    days: u32,
) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::delete_archived(&dir, days)).await?
}

/// Undo on the sweep notice: its cards go back to Todo.
#[tauri::command]
async fn workboard_sweep_undo(state: State<'_, ShellState>) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::undo_sweep(&dir)).await?
}

/// Dismiss the sweep notice; the cards stay archived.
#[tauri::command]
async fn workboard_sweep_dismiss(state: State<'_, ShellState>) -> Result<workboard::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::dismiss_sweep(&dir)).await?
}

/// Settings → Workboard tidy: auto-archive age and the auto-delete choice.
#[tauri::command]
async fn get_workboard_tidy(state: State<'_, ShellState>) -> Result<workboard::Tidy, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::tidy(&dir)).await
}

#[tauri::command]
async fn set_workboard_tidy(
    state: State<'_, ShellState>,
    auto_delete_days: u32,
) -> Result<workboard::Tidy, String> {
    let dir = state.config_dir.clone();
    off_main(move || workboard::set_auto_delete(&dir, auto_delete_days)).await?
}

/// Connectors → GitHub: whether a token is saved (never the token).
#[tauri::command]
async fn get_github(state: State<'_, ShellState>) -> Result<github::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || github::view(&dir)).await
}

/// Save the GitHub token to the keyring; empty removes it.
#[tauri::command]
async fn save_github_token(
    state: State<'_, ShellState>,
    token: String,
) -> Result<github::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || github::save_token(&dir, &token)).await?
}

/// Who am I or List repos: one read-only call to api.github.com.
#[tauri::command]
async fn run_github(
    state: State<'_, ShellState>,
    tool: github::Tool,
) -> Result<github::Ran, String> {
    let dir = state.config_dir.clone();
    off_main(move || github::run(&dir, tool)).await?
}

#[tauri::command]
async fn get_hooks(state: State<'_, ShellState>) -> Result<project_hooks::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || project_hooks::load(&dir, &workspace, nyx_core::user_home().as_deref()))
        .await
}

#[tauri::command]
async fn set_hooks_trust(
    state: State<'_, ShellState>,
    trusted: bool,
) -> Result<project_hooks::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || {
        project_hooks::set_trust(
            &dir,
            &workspace,
            nyx_core::user_home().as_deref(),
            trusted,
        )
    })
    .await?
}

#[tauri::command]
async fn get_permissions(state: State<'_, ShellState>) -> Result<permissions::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || permissions::load(&dir, &workspace)).await
}

#[tauri::command]
async fn add_permission_rule(
    state: State<'_, ShellState>,
    rule: String,
    kind: permissions::Kind,
) -> Result<permissions::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || permissions::add_rule(&dir, &workspace, &rule, kind)).await?
}

#[tauri::command]
async fn remove_permission_rule(
    state: State<'_, ShellState>,
    index: usize,
    rule: String,
) -> Result<permissions::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || permissions::remove_rule(&dir, &workspace, index, &rule)).await?
}

#[tauri::command]
async fn remember_grant(
    state: State<'_, ShellState>,
    command: String,
) -> Result<permissions::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || permissions::remember(&dir, &workspace, &command)).await?
}

#[tauri::command]
async fn forget_grant(
    state: State<'_, ShellState>,
    command: String,
) -> Result<permissions::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || permissions::forget(&dir, &workspace, &command)).await?
}

#[tauri::command]
async fn get_personalities(state: State<'_, ShellState>) -> Result<personality::Page, String> {
    let (dir, now) = (state.config_dir.clone(), current(&state));
    off_main(move || personality::load(&dir, &now)).await
}

/// The default voice for every chat; applies to the next message.
#[tauri::command]
fn set_personality(state: State<'_, ShellState>, id: String) -> Result<personality::Page, String> {
    let now = current(&state);
    let picked = personality::allowed(personality::pick(&state.config_dir, &id)?, now.adults_on())?;
    let next = ShellSettings {
        personality: personality::stored_id(&picked.id),
        ..now
    };
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    Ok(personalities(&state))
}

/// Settings → Personality → Adults-only personalities. The first time it
/// turns on, nothing changes and the page comes back with `ageCheck`, so the
/// one-time 18+ check comes first ([`confirm_adult`]).
#[tauri::command]
fn set_explicit_personalities(
    app: AppHandle,
    state: State<'_, ShellState>,
    on: bool,
) -> Result<personality::Page, String> {
    match current(&state).adults_only(on) {
        Some(next) => {
            let page = save_shell(&state, next)?;
            adults_changed(&app, &state);
            Ok(page)
        }
        None => Ok(personality::Page {
            age_check: true,
            ..personalities(&state)
        }),
    }
}

/// The 18+ check's yes: remembered for good, with when it was given (never a
/// birth date), and adults-only turns on.
#[tauri::command]
fn confirm_adult(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<personality::Page, String> {
    let page = save_shell(
        &state,
        current(&state).confirm_adult(nyx_core::now_ms()),
    )?;
    adults_changed(&app, &state);
    Ok(page)
}

/// Adults-only decides which outfits the desktop companion may wear, so her
/// window, the dock's wardrobe and Labs hear it.
fn adults_changed(app: &AppHandle, state: &ShellState) {
    #[cfg(desktop)]
    desktop_nyx::publish(app, &current(state));
    #[cfg(mobile)]
    let _ = (app, state);
}

/// Settings → Personality → Heat. Clean is not a stop on the dial, so it reads
/// as Cheeky. Applies to the next message.
#[tauri::command]
fn set_quip_heat(
    state: State<'_, ShellState>,
    heat: nyx_core::personality::Heat,
) -> Result<personality::Page, String> {
    save_shell(
        &state,
        ShellSettings {
            quip_heat: settings::dial_heat(heat),
            ..current(&state)
        },
    )
}

/// Settings → Personality → Dynamic chat. Applies to the next message.
#[tauri::command]
fn set_dynamic_chat(state: State<'_, ShellState>, on: bool) -> Result<personality::Page, String> {
    save_shell(
        &state,
        ShellSettings {
            dynamic_chat: on,
            ..current(&state)
        },
    )
}

/// Saves the shell's settings and returns the Personality page they make.
fn save_shell(state: &ShellState, next: ShellSettings) -> Result<personality::Page, String> {
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(personalities(state))
}

fn personalities(state: &ShellState) -> personality::Page {
    personality::load(&state.config_dir, &current(state))
}

/// Returns the copy's id with the page, so the editor can open it.
#[tauri::command]
fn duplicate_personality(
    state: State<'_, ShellState>,
    id: String,
) -> Result<(String, personality::Page), String> {
    let copy = personality::duplicate(&state.config_dir, &id)?;
    Ok((copy, personalities(&state)))
}

#[tauri::command]
fn save_personality(
    state: State<'_, ShellState>,
    edit: personality::Edit,
) -> Result<personality::Page, String> {
    personality::save(&state.config_dir, edit)?;
    Ok(personalities(&state))
}

/// Deleting the default voice's preset puts chats back on the default voice.
#[tauri::command]
fn delete_personality(
    state: State<'_, ShellState>,
    id: String,
) -> Result<personality::Page, String> {
    personality::delete(&state.config_dir, &id)?;
    let mut now = current(&state);
    if personality::shown_id(&now.personality) == id.trim() {
        now.personality = String::new();
        settings::save(&state.config_dir, &now)?;
        *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = now.clone();
    }
    Ok(personalities(&state))
}

/// The chat's Nyx for the voice in use (or `voice`) and what the chat is
/// doing: a running tool's title, else `mood`. Explicit art only with
/// Adults-only personalities on.
#[tauri::command]
fn nyx_look(
    state: State<'_, ShellState>,
    voice: Option<String>,
    mood: Option<nyx_core::companion::Mood>,
    tool: Option<String>,
) -> Option<nyx::NyxLook> {
    let now = current(&state);
    nyx::look(
        &state.config_dir,
        voice.as_deref().unwrap_or(&now.personality),
        now.adults_on(),
        nyx::activity(mood, tool.as_deref()),
    )
}

/// Settings → Personality's pictures, by preset id.
#[tauri::command]
fn nyx_tiles(state: State<'_, ShellState>, ids: Vec<String>) -> HashMap<String, String> {
    nyx::tiles(&ids, current(&state).adults_on())
}

/// Labs / dock: desktop companion state (switch, undock, wardrobe, effects).
#[cfg(desktop)]
#[tauri::command]
fn desktop_nyx_get(state: State<'_, ShellState>) -> desktop_nyx::State {
    desktop_nyx::state_now(&current(&state))
}

/// What the chat on screen is doing: her voice look, and the activity (a
/// running tool's title, else `mood`) whose outfit "Pick for me" wears.
/// Every page and her desk hear it when it changed.
#[cfg(desktop)]
#[tauri::command]
fn desktop_nyx_look(
    app: AppHandle,
    state: State<'_, ShellState>,
    look: desktop_nyx::VoiceLook,
    mood: Option<nyx_core::companion::Mood>,
    tool: Option<String>,
) {
    let mood = Some(nyx::activity(mood, tool.as_deref()));
    if desktop_nyx::set_life(desktop_nyx::Life { look, mood }) {
        desktop_nyx::publish(&app, &current(&state));
    }
}

/// The chat's spoken reply, for her talk hop: her desk alone hears it.
#[cfg(desktop)]
#[tauri::command]
fn desktop_nyx_talk(app: AppHandle, talk: Option<desktop_nyx::Talk>) {
    use tauri::Emitter;
    let talk = talk.and_then(desktop_nyx::Talk::checked);
    let _ = app.emit_to(desktop_nyx::LABEL, desktop_nyx::TALK_EVENT, talk);
}

/// Every desktop-companion write: save, store, apply the window when asked
/// (`show_window` hides it while docked), then the tray and every page hear
/// it, even when the window couldn't be applied.
#[cfg(desktop)]
fn desktop_nyx_commit(
    app: &AppHandle,
    state: &ShellState,
    next: ShellSettings,
    window: bool,
) -> Result<desktop_nyx::State, String> {
    settings::save(&state.config_dir, &next)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    let shown = if window {
        desktop_nyx::show_window(app, &next).map(|()| {
            let _ = desktop_nyx::apply_behind(app, next.desktop_nyx_behind);
        })
    } else {
        Ok(())
    };
    let told = desktop_nyx::publish(app, &next);
    shown.map(|()| told)
}

/// One desktop-companion write at a time, from the read to the window: two
/// pop-outs at once (a double click, or the tray during the dock's) would
/// each build her window, and a read taken outside could undo a newer
/// write. Only async callers take it; the main thread never waits on it,
/// because building her window needs the main thread.
#[cfg(desktop)]
static DESKTOP_NYX_WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(desktop)]
async fn desktop_nyx_write(
    app: &AppHandle,
    state: &ShellState,
    window: bool,
    change: impl FnOnce(ShellSettings) -> Result<ShellSettings, String>,
) -> Result<desktop_nyx::State, String> {
    let _one = DESKTOP_NYX_WRITES.lock().await;
    let next = change(current(state))?;
    desktop_nyx_commit(app, state, next, window)
}

/// The desktop-companion writers are async: building her webview from a
/// sync command (the main thread) can hang on Windows, and the write lock
/// must never block the main thread.
#[cfg(desktop)]
#[tauri::command]
async fn desktop_nyx_set(
    app: AppHandle,
    state: State<'_, ShellState>,
    patch: desktop_nyx::Patch,
) -> Result<desktop_nyx::State, String> {
    desktop_nyx_write(&app, &state, true, |now| {
        Ok(desktop_nyx::apply_patch(now, patch))
    })
    .await
}

#[cfg(desktop)]
#[tauri::command]
async fn desktop_nyx_undock(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<desktop_nyx::State, String> {
    desktop_nyx_write(&app, &state, true, |mut next| {
        next.desktop_nyx = true;
        next.desktop_nyx_undocked = true;
        Ok(next)
    })
    .await
}

#[cfg(desktop)]
#[tauri::command]
async fn desktop_nyx_dock(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<desktop_nyx::State, String> {
    desktop_nyx_write(&app, &state, true, |now| {
        Ok(desktop_nyx::apply_patch(
            now,
            desktop_nyx::Patch {
                undocked: Some(false),
                ..desktop_nyx::Patch::default()
            },
        ))
    })
    .await
}

#[cfg(desktop)]
#[tauri::command]
async fn desktop_nyx_set_outfit(
    app: AppHandle,
    state: State<'_, ShellState>,
    id: Option<String>,
) -> Result<desktop_nyx::State, String> {
    desktop_nyx_write(&app, &state, false, |now| desktop_nyx::set_outfit(now, id)).await
}

/// The tray's "Nyx on desktop". The settings decide, never the item's own
/// tick, and the window work runs off the menu callback.
#[cfg(desktop)]
fn desktop_nyx_from_tray(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<ShellState>();
        let toggled = desktop_nyx_write(&app, &state, true, |now| {
            desktop_nyx::tray_toggle(now).ok_or_else(|| "Labs is off".to_string())
        })
        .await;
        // A click flips the tick itself: a click that changed nothing (Labs
        // off, or the save failed) must put the settings' answer back.
        if toggled.is_err() {
            desktop_nyx::refresh_tray(&current(&state));
        }
    });
}

/// Her page's parts that take the mouse; the desk watch lets clicks
/// through everywhere else.
#[cfg(desktop)]
#[tauri::command]
fn desktop_nyx_set_hit(boxes: Vec<desktop_nyx::HitBox>) {
    desktop_nyx::set_hit(boxes);
}

/// A press on her: the system drags her window, and the desk watch saves
/// where she lands. Sync, so it runs on the main thread, as dragging needs.
#[cfg(desktop)]
#[tauri::command]
fn desktop_nyx_drag(app: AppHandle) -> Result<(), String> {
    desktop_nyx::start_drag(&app)
}

/// The desk watch: every frame, click-through follows the cursor, and a
/// dropped window saves its spot through the one desktop-companion write.
#[cfg(desktop)]
fn desktop_nyx_watch(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("desktop-nyx".into())
        .spawn(move || loop {
            std::thread::sleep(desktop_nyx::CURSOR_FRAME);
            let frame = desktop_nyx::tick(&app);
            let state = app.state::<ShellState>();
            if let Some(drop) = frame.landing {
                // The write publishes, and the state it sends carries the
                // game hiding too.
                let _ =
                    tauri::async_runtime::block_on(desktop_nyx_write(&app, &state, false, |now| {
                        Ok(desktop_nyx::save_pos(now, drop.pos, drop.origin, drop.size))
                    }));
            } else if frame.game_changed {
                desktop_nyx::publish(&app, &current(&state));
            }
        });
}

/// A Home tile's Turn on, for a switch that needs nothing else. The rest
/// open their Settings row instead.
#[tauri::command]
async fn home_turn_on(state: State<'_, ShellState>, feature: String) -> Result<(), String> {
    let dir = state.config_dir.clone();
    match feature.as_str() {
        #[cfg(desktop)]
        "net_log" => off_main(move || net_watch::turn_on(&dir)).await?,
        _ => {
            let _ = dir;
            Err("That switch is in Settings.".into())
        }
    }
}

/// A Home tile's Set up (or Undo setup): the module's one-time setup behind
/// the OS's own password or admin prompt. Answers with one plain sentence on
/// how it went; the tile shows the rest on its next read.
#[tauri::command]
async fn home_setup(
    app: AppHandle,
    state: State<'_, ShellState>,
    module: String,
    undo: bool,
) -> Result<String, String> {
    match module.as_str() {
        #[cfg(desktop)]
        "frame_rate" => off_main(move || home_fps::run_setup(undo).sentence(undo)).await,
        // Achievements and Deals: the Steam account on this PC, then a check.
        "achievements" | "deals" => {
            let dir = state.config_dir.clone();
            off_main(move || steam_checks::turn(&dir, &module, !undo)).await?
        }
        // Patch Notes: the launch companion's own switch on this app.
        "patch_notes" => commands::games::turn_companion(&app, &state, !undo),
        _ => {
            let _ = undo;
            Err("That module has no setup here.".into())
        }
    }
}

/// Home's Updates & Drivers page. Asks the app's own updater first (when this
/// install updates itself), then reads every other source off the main thread.
#[tauri::command]
async fn updates_page(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<nyx_core::home::updates::UpdatesPage, String> {
    let dir = state.config_dir.clone();
    let updatable = shell_update::UpdateView::now(&dir).updatable;
    #[cfg(desktop)]
    let newer = if updatable {
        // Offline or a failed check: the page still lists the rest.
        shell_update::plugin::check(&app, &dir)
            .await
            .ok()
            .flatten()
            .map(|u| u.version)
    } else {
        None
    };
    #[cfg(not(desktop))]
    let newer = {
        let _ = &app;
        None
    };
    off_main(move || home_updates::page(&home_updates::read(&dir, newer, updatable))).await
}

/// One offer on the Updates page: opens its fixed page, or runs the system or
/// app update (behind the OS prompt, never while a game runs).
#[tauri::command]
async fn run_update_offer(
    app: AppHandle,
    state: State<'_, ShellState>,
    offer: nyx_core::home::updates::Offer,
) -> Result<String, String> {
    if let Some(page) = home_updates::offer_page(offer) {
        use tauri_plugin_opener::OpenerExt;
        return app
            .opener()
            .open_url(page, None::<&str>)
            .map(|_| String::new())
            .map_err(|e| e.to_string());
    }
    let dir = state.config_dir.clone();
    off_main(move || home_updates::run_offer(offer, &dir)).await?
}

/// A Home tile's Copy setup: the setup's steps, to paste by hand.
#[tauri::command]
fn home_setup_steps(module: String) -> Result<String, String> {
    match module.as_str() {
        #[cfg(desktop)]
        "frame_rate" => Ok(nyx_agent::indexers::display_fps::setup::copy_text(
            false,
        )),
        _ => Err("That module has no setup here.".into()),
    }
}

/// Home's Clips tile: play the clip at this place in its list.
#[tauri::command]
async fn home_open_clip(index: usize) -> Result<(), String> {
    off_main(move || home_tiles::open_clip(index)).await?
}

/// Home's PC Rig → Details: the hardware read as rows, or None until the
/// launch read lands.
#[cfg(desktop)]
#[tauri::command]
async fn home_pc_details() -> Result<Option<Vec<nyx_core::home::TileRow>>, String> {
    off_main(home_tiles::pc_details).await
}

#[tauri::command]
fn get_web_access(
    app: AppHandle,
    web: State<'_, Arc<remote::WebAccess>>,
) -> remote::WebAccessView {
    let mut view = web.view();
    let config_dir = app.state::<ShellState>().config_dir.clone();
    view.lan_allowed = nyx_core::fleet_lan::lan_bind_allowed(&config_dir);
    view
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
fn get_lan_listeners(app: AppHandle) -> bool {
    let config_dir = &app.state::<ShellState>().config_dir;
    nyx_core::fleet_lan::lan_bind_allowed(config_dir)
}

#[tauri::command]
async fn set_lan_listeners(app: AppHandle, allow: bool) -> Result<bool, String> {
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
fn set_web_access(
    app: AppHandle,
    web: State<'_, Arc<remote::WebAccess>>,
    on: bool,
) -> Result<remote::WebAccessView, String> {
    capabilities::needs(capabilities::current().web_access, "Web access")?;
    let config_dir = app.state::<ShellState>().config_dir.clone();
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
}

/// The Devices page (desktop only; not a web command): this computer, web
/// access, and the browsers paired right now. Kept in memory only.
#[tauri::command]
fn get_devices(web: State<'_, Arc<remote::WebAccess>>) -> remote_devices::DevicesView {
    web.devices()
}

/// Devices → Forget one remembered phone immediately. Desktop only.
#[tauri::command]
fn forget_device(
    web: State<'_, Arc<remote::WebAccess>>,
    id: String,
) -> remote_devices::DevicesView {
    web.forget_device(&id)
}

/// Devices → Sign out all browsers: a new pairing code ends every pairing.
#[tauri::command]
fn forget_all_devices(web: State<'_, Arc<remote::WebAccess>>) -> remote_devices::DevicesView {
    web.forget_all()
}

/// Devices → Start share: whether this computer's LAN hub is on, its pairing
/// code and the computers paired with it. Desktop only. Each of the four
/// can write `hub-state.json`, so none runs on the main thread.
#[cfg(desktop)]
#[tauri::command]
async fn get_share(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_share::ShareView, String> {
    let share = Arc::clone(&share);
    off_main(move || share.view()).await
}

#[cfg(desktop)]
#[tauri::command]
async fn start_share(
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_share::ShareView, String> {
    let share = Arc::clone(&share);
    off_main(move || share.start()).await?
}

#[cfg(desktop)]
#[tauri::command]
async fn stop_share(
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
async fn fleet_machines(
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
async fn fleet_usage() -> Result<fleet::Usage, String> {
    off_main(|| fleet::usage(fleet::claude_dir().as_deref(), nyx_core::now_ms())).await
}

/// The Fleet page's rows the user fills in (Cursor, Antigravity). Desktop only.
#[cfg(desktop)]
#[tauri::command]
async fn get_fleet_rows(state: State<'_, ShellState>) -> Result<Vec<fleet::ManualRow>, String> {
    let config_dir = state.config_dir.clone();
    off_main(move || fleet::manual_rows(&config_dir)).await
}

#[cfg(desktop)]
#[tauri::command]
async fn set_fleet_row(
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
async fn get_hub_join(state: State<'_, ShellState>) -> Result<hub_join::JoinView, String> {
    let config_dir = state.config_dir.clone();
    off_main(move || hub_join::view(&config_dir)).await
}

/// Pair with another computer's hub and send this computer's card right
/// away. Dials the LAN, so off the main thread.
#[cfg(desktop)]
#[tauri::command]
async fn join_hub(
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
async fn leave_hub(state: State<'_, ShellState>) -> Result<hub_join::JoinView, String> {
    let config_dir = state.config_dir.clone();
    off_main(move || hub_join::leave(&config_dir)).await?
}

/// Nearby Fleet shares found on the LAN (mDNS) and over Tailscale when
/// "Connect away from home" is enabled. Desktop only.
#[cfg(desktop)]
#[tauri::command]
async fn nearby_shares(state: State<'_, ShellState>) -> Result<Vec<nyx_core::NearbyShare>, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_join::discover_nearby_all(&dir)).await?
}

/// Settings → Permissions → Paired computers: standing hub send grant.
#[cfg(desktop)]
#[tauri::command]
async fn get_hub_send_grant(state: State<'_, ShellState>) -> Result<hub_send::HubGrantRow, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_send::grant_row(&dir, "")).await
}

#[cfg(desktop)]
#[tauri::command]
async fn allow_hub_send_every_time(
    state: State<'_, ShellState>,
) -> Result<hub_send::HubGrantRow, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_send::allow_every_time(&dir)).await?
}

#[cfg(desktop)]
#[tauri::command]
async fn ask_hub_send_each_time(
    state: State<'_, ShellState>,
    share: State<'_, Arc<hub_share::HubShare>>,
) -> Result<hub_send::HubGrantRow, String> {
    let share = Arc::clone(&share);
    let dir = state.config_dir.clone();
    off_main(move || hub_send::ask_each_time(&dir, &share)).await?
}

#[cfg(desktop)]
#[tauri::command]
async fn new_share_code(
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
async fn get_device_glance(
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

/// Some AI source can answer a chat: a Grok sign-in or key, a provider with
/// a key the user allowed, or a model on this PC. xAI is one of these, not a
/// requirement.
pub(crate) fn ai_ready(dir: &Path) -> bool {
    credential::has_key()
        || oauth::signed_in(&oauth::Keychain).is_some()
        || nyx_agent::route::local::installed()
        || !nyx_agent::route::providers::usable(
            dir,
            nyx_agent::route::providers::call_data(false),
        )
        .is_empty()
}

fn arg<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    serde_json::from_value(args.get(name).cloned().unwrap_or(Value::Null))
        .map_err(|err| format!("{name}: {err}"))
}

fn out<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|err| err.to_string())
}

/// The settings a paired browser's chat or run goes with: the window's, with
/// desktop control off. Web chats and the runs a browser starts never get
/// the desktop tools, even when the window has them on.
fn web_settings(settings: ShellSettings) -> ShellSettings {
    ShellSettings {
        desktop_control: false,
        ..settings
    }
}

/// Whether a paired browser may take chat `id`: one it holds already, or one
/// the window doesn't, which is neither open here (`open_here`) nor started
/// in the window (`web_chats`), open or closed.
fn web_may_take(
    web: &remote::WebAccess,
    config_dir: &Path,
    open_here: impl Fn(&str) -> bool,
    id: &str,
) -> Result<(), String> {
    if web.owns(id) {
        return Ok(());
    }
    if open_here(id) || web_chats::the_windows(config_dir, id) {
        return Err(remote::NOT_YOURS.into());
    }
    Ok(())
}

/// The browser takes chat `id`, kept on file as a browser's so it stays the
/// web's once this pairing ends. Every run in it from now on is a browser's
/// run (`nyx_agent::web_origin`): no desktop, the jobs it writes are a
/// browser's, and it reads only the chats a browser started.
fn web_take(web: &remote::WebAccess, config_dir: &Path, id: &str) -> Result<(), String> {
    if !web.adopt(id) {
        return Err(remote::NOT_YOURS.into());
    }
    nyx_agent::web_origin::start_run(
        config_dir,
        id,
        nyx_agent::web_origin::RunOrigin::Browser,
    )?;
    web_chats::note(config_dir, id)
}

/// Reflect from a browser with no chat named: the window's last chat is
/// not the browser's to read.
const WEB_REFLECT_NEEDS_CHAT: &str =
    "A browser reflects only its own chats. Reflect the window's chats on your computer.";

/// The chat a browser's Reflect reads: one a browser started (every chat a
/// browser takes is noted so, [`web_take`]), never one the window started,
/// open or closed, and never the window's last chat for want of an id.
/// Reflect hands back the chat's lines.
fn web_reflect_chat(config_dir: &Path, id: Option<String>) -> Result<String, String> {
    let id = id
        .filter(|id| !id.is_empty())
        .ok_or(WEB_REFLECT_NEEDS_CHAT)?;
    if web_chats::readable(config_dir).sees(&id) {
        Ok(id)
    } else {
        Err(remote::NOT_YOURS.into())
    }
}

/// A browser's send, read in full before it takes the chat, so a send that
/// is refused keeps no chat id and starts no worker. `open_here` says
/// whether a chat with that id is open on this computer.
fn web_send(
    web: &remote::WebAccess,
    config_dir: &Path,
    open_here: impl Fn(&str) -> bool,
    args: &Value,
) -> Result<(String, Turn), String> {
    let conversation_id: String = arg(args, "conversationId")?;
    web_may_take(web, config_dir, open_here, &conversation_id)?;
    let text: nyx_core::Typed = arg(args, "text")?;
    let untyped = arg::<Option<Vec<String>>>(args, "untyped")?.unwrap_or_default();
    let turn = Turn {
        text: text.as_str().to_string(),
        typed: turns::typed_of(config_dir, &conversation_id, &text, &untyped),
        mode: arg::<Option<agent::SessionMode>>(args, "mode")?,
        attachments: arg::<Option<Vec<String>>>(args, "attachments")?.unwrap_or_default(),
        clock: arg::<Option<automations::Clock>>(args, "clock")?,
    };
    // The same refusal as `agent::Session::prompt`, before a worker starts.
    if turn.text.trim().is_empty() && turn.attachments.is_empty() {
        return Err("Type a message first.".into());
    }
    web_take(web, config_dir, &conversation_id)?;
    Ok((conversation_id, turn))
}

/// The chat a browser may steer or answer: one it started, and not while the
/// computer runs a desktop turn or a supervised desktop session in it.
fn web_drive(
    web: &remote::WebAccess,
    on_desktop: impl Fn(&str) -> bool,
    args: &Value,
) -> Result<String, String> {
    let id: String = arg(args, "conversationId")?;
    if !web.owns(&id) || on_desktop(&id) {
        return Err(remote::NOT_YOURS.into());
    }
    Ok(id)
}

/// What a paired browser may answer from the decision inbox: its own chats'
/// asks. A park (a hard card, such as a key or a command waiting on the
/// computer) is the desktop's alone, so a browser that names one by id is
/// refused, as the inbox list already leaves parks out.
fn web_inbox_kind(kind: &str) -> Result<(), String> {
    if kind == "park" {
        return Err(remote::refused());
    }
    Ok(())
}

/// One of `remote::WEB_COMMANDS` from a paired browser, run as the window
/// would run it. A web chat never gets the desktop tools.
fn remote_call(app: &AppHandle, command: &str, args: &Value) -> Result<Value, String> {
    use tauri::async_runtime::block_on;
    let state = app.state::<ShellState>();
    let web = app.state::<Arc<remote::WebAccess>>();
    // A browser steers only the chats it started.
    let own = |args: &Value| -> Result<String, String> {
        let id: String = arg(args, "conversationId")?;
        if web.owns(&id) {
            Ok(id)
        } else {
            Err(remote::NOT_YOURS.into())
        }
    };
    // A chat the window has open now.
    let open_here = |id: &str| {
        let state = app.state::<ShellState>();
        let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
        chats.contains_key(id)
    };
    // Steering a reply or answering its asks: not while the computer drives
    // the desktop in that chat.
    let drive = |args: &Value| -> Result<String, String> {
        let on_desktop = |id: &str| {
            let state = app.state::<ShellState>();
            let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
            chats.get(id).is_some_and(|session| session.on_desktop())
        };
        web_drive(&web, on_desktop, args)
    };
    match command {
        "get_settings" => out(view(&current(&state))),
        "get_profile" => out(profile_now(&state.config_dir)),
        "send_chat" => {
            let (conversation_id, turn) = web_send(&web, &state.config_dir, open_here, args)?;
            let settings = web_settings(current(&state));
            out(block_on(chat_turn(
                app.clone(),
                &state,
                conversation_id,
                turn,
                settings,
            ))?)
        }
        // A paste or drop in the web app; the body cap keeps it under 1 MB.
        "stage_attachment" => {
            let conversation_id: String = arg(args, "conversationId")?;
            web_may_take(&web, &state.config_dir, open_here, &conversation_id)?;
            let config_dir = state.config_dir.clone();
            let staged = block_on(stage_attachment(
                state,
                conversation_id.clone(),
                arg(args, "name")?,
                arg(args, "data")?,
            ))?;
            web_take(&web, &config_dir, &conversation_id)?;
            out(staged)
        }
        "remove_attachment" => {
            remove_attachment(state, own(args)?, arg(args, "path")?);
            Ok(Value::Null)
        }
        "answer_elicit" => {
            answer_elicit(
                state,
                drive(args)?,
                arg(args, "id")?,
                arg(args, "action")?,
                arg(args, "field")?,
                arg(args, "value")?,
            )?;
            Ok(Value::Null)
        }
        "cancel_chat" => {
            cancel_chat(state, own(args)?);
            Ok(Value::Null)
        }
        "steer_chat" => out(steer_chat(state, drive(args)?, arg(args, "text")?)),
        "close_chat" => {
            close_chat(state, own(args)?);
            Ok(Value::Null)
        }
        "get_queue" => out(block_on(get_queue(state, own(args)?))?),
        "stop_task" => out(block_on(stop_task(
            state,
            own(args)?,
            arg(args, "taskId")?,
        ))?),
        "list_automations" => out(block_on(list_automations(state, arg(args, "clock")?))?),
        // A job a browser writes never gets the desktop tools.
        "add_automation" => {
            let clock = now_clock(arg(args, "clock")?);
            let text: String = arg(args, "text")?;
            let by = automations::RunOrigin::Browser;
            let list = automations::add_by(&state.config_dir, &text, clock, by)?;
            out(automations::rows(&list, clock))
        }
        "list_suggested_automations" => out(block_on(list_suggested_automations(state))?),
        "list_automation_blueprints" => out(block_on(list_automation_blueprints())?),
        "add_suggested_automation" => {
            let clock = now_clock(arg(args, "clock")?);
            let seed: String = arg(args, "seed")?;
            let by = automations::RunOrigin::Browser;
            let list = suggested::add_suggested_by(&state.config_dir, &seed, clock, by)?;
            out(automations::rows(&list, clock))
        }
        "set_automation_enabled" => out(block_on(set_automation_enabled(
            state,
            arg(args, "id")?,
            arg(args, "enabled")?,
            arg(args, "clock")?,
        ))?),
        "remove_automation" => out(block_on(remove_automation(
            state,
            arg(args, "id")?,
            arg(args, "clock")?,
        ))?),
        "edit_automation" => {
            let clock = now_clock(arg(args, "clock")?);
            let (id, text): (String, String) = (arg(args, "id")?, arg(args, "text")?);
            let by = automations::RunOrigin::Browser;
            let list = automations::edit_by(&state.config_dir, &id, &text, clock, by)?;
            out(automations::rows(&list, clock))
        }
        "run_automation" => {
            let by = automations::RunOrigin::Browser;
            out(block_on(run_automation_now(state, arg(args, "id")?, by))?)
        }
        "get_memory" => out(block_on(commands::memory::get_memory(state))?),
        "save_memory" => out(block_on(commands::memory::save_memory(
            state,
            arg(args, "global")?,
            arg(args, "text")?,
            arg(args, "base")?,
        ))?),
        "add_memory" => out(block_on(commands::memory::add_memory(
            state,
            arg(args, "text")?,
            arg(args, "global")?,
        ))?),
        "slash_hits" => {
            let draft: String = arg(args, "draft")?;
            let work = workspace(&state);
            let home = nyx_core::user_home();
            out(slash::hits_with(
                &draft,
                true,
                Some(slash::HitsCtx {
                    config_dir: &state.config_dir,
                    workspace: &work,
                    home: home.as_deref(),
                    code_session: false,
                }),
            ))
        }
        "run_slash" => {
            let id: Option<String> = arg(args, "conversationId")?;
            let owned = |id: &str| web.owns(id);
            out(run_slash_line(
                &state,
                &arg::<String>(args, "line")?,
                true,
                id.as_deref(),
                Some(&owned as &dyn Fn(&str) -> bool),
                None,
            )?)
        }
        "search_memory" => out(block_on(commands::memory::search_memory(
            state,
            arg(args, "query")?,
        ))?),
        "edit_memory_row" => out(commands::memory::edit_memory_row(
            state,
            arg(args, "id")?,
            arg(args, "text")?,
        )?),
        "forget_memory_row" => out(commands::memory::forget_memory_row(
            state,
            arg(args, "id")?,
        )?),
        "undo_forget_memory_row" => out(commands::memory::undo_forget_memory_row(
            state,
            arg(args, "id")?,
        )?),
        "approve_memory_row" => out(commands::memory::approve_memory_row(
            state,
            arg(args, "id")?,
        )?),
        "set_memory_writes" => out(commands::memory::set_memory_writes(
            state,
            arg(args, "on")?,
        )?),
        "pause_memory_row" => out(commands::memory::pause_memory_row(
            state,
            arg(args, "id")?,
            arg(args, "paused")?,
        )?),
        "add_personal_fact" => out(commands::memory::add_personal_fact(
            state,
            arg(args, "text")?,
            arg(args, "group")?,
        )?),
        "get_memory_files" => out(block_on(commands::memory::get_memory_files())?),
        "save_memory_file" => out(block_on(commands::memory::save_memory_file(
            arg(args, "name")?,
            arg(args, "text")?,
            arg(args, "base")?,
        ))?),
        "restore_memory_file" => out(block_on(commands::memory::restore_memory_file(arg(
            args, "name",
        )?))?),
        "reflect_memory" => {
            let id = web_reflect_chat(&state.config_dir, arg(args, "conversationId")?)?;
            out(block_on(commands::memory::reflect_memory(state, Some(id)))?)
        }
        "tidy_memory_ledger" => out(block_on(commands::memory::tidy_memory_ledger())?),
        "apply_memory_raw_tidy" => out(commands::memory::apply_memory_raw_tidy()?),
        "dismiss_memory_raw_tidy" => out(commands::memory::dismiss_memory_raw_tidy()?),
        "get_memory_retention" => out(commands::memory::get_memory_retention()),
        "set_memory_retention" => out(commands::memory::set_memory_retention(arg(args, "days")?)?),
        "get_chat_archive" => out(commands::memory::get_chat_archive()),
        "set_chat_archive" => out(commands::memory::set_chat_archive(arg(args, "days")?)?),
        "list_connectors" => out(block_on(commands::connectors::list_connectors(state))?),
        "check_connectors" => out(block_on(commands::connectors::check_connectors(state))?),
        "restart_connector" => out(block_on(commands::connectors::restart_connector(
            state,
            arg(args, "name")?,
        ))?),
        "sign_out_connector" => out(block_on(commands::connectors::sign_out_connector(
            state,
            arg(args, "name")?,
        ))?),
        "disconnect_connector" => out(block_on(commands::connectors::disconnect_connector(
            state,
            arg(args, "name")?,
        ))?),
        "get_pulse" => out(block_on(commands::pulse::get_pulse(
            state,
            arg(args, "day")?,
        ))?),
        "pulse_act" => {
            let act: pulse::Act = arg(args, "act")?;
            if !remote::web_may_pulse(&act) {
                return Err(remote::refused());
            }
            out(block_on(commands::pulse::pulse_act(
                state,
                arg(args, "id")?,
                act,
                arg(args, "day")?,
            ))?)
        }
        "pulse_discuss" => out(block_on(commands::pulse::pulse_discuss(
            state,
            arg(args, "id")?,
        ))?),
        "pulse_offer" => out(block_on(commands::pulse::pulse_offer(
            state,
            arg(args, "id")?,
            arg(args, "index")?,
        ))?),
        "pulse_live_open" => out(block_on(commands::pulse::pulse_live_open(
            state,
            arg(args, "id")?,
            arg(args, "index")?,
        ))?),
        "pulse_live_current" => out(block_on(commands::pulse::pulse_live_current())?),
        "pulse_live_allow" => out(block_on(commands::pulse::pulse_live_allow(state))?),
        "pulse_live_deny" => out(block_on(commands::pulse::pulse_live_deny())?),
        "pulse_live_stop" => out(block_on(commands::pulse::pulse_live_stop())?),
        "pulse_live_undo" => out(block_on(commands::pulse::pulse_live_undo(state))?),
        "pulse_live_close" => out(block_on(commands::pulse::pulse_live_close())?),
        "pulse_remind" => out(block_on(commands::pulse::pulse_remind(
            state,
            arg(args, "id")?,
            arg(args, "day")?,
        ))?),
        "pulse_why" => out(block_on(commands::pulse::pulse_why(
            state,
            arg(args, "id")?,
        ))?),
        "pulse_saved" => out(block_on(commands::pulse::pulse_saved(state))?),
        "pulse_unsave" => out(block_on(commands::pulse::pulse_unsave(
            state,
            arg(args, "url")?,
        ))?),
        "pulse_fix" => out(block_on(commands::pulse::pulse_fix(
            state,
            arg(args, "id")?,
        ))?),
        "get_feed_prompt" => out(block_on(commands::pulse::get_feed_prompt(state))?),
        "save_feed_prompt" => out(block_on(commands::pulse::save_feed_prompt(
            state,
            arg(args, "text")?,
        ))?),
        "pulse_image" => out(block_on(commands::pulse::pulse_image(
            state,
            arg(args, "name")?,
        ))?),
        "get_imagine" => out(block_on(commands::imagine::get_imagine(state))?),
        "imagine_generate" => out(block_on(commands::imagine::imagine_generate(
            state,
            arg(args, "prompt")?,
            arg(args, "aspect")?,
            arg(args, "count")?,
            arg(args, "kind")?,
        ))?),
        "imagine_cancel" => out(commands::imagine::imagine_cancel()),
        "imagine_image" => out(block_on(commands::imagine::imagine_image(
            state,
            arg(args, "name")?,
        ))?),
        "imagine_thumb" => out(block_on(commands::imagine::imagine_thumb(
            state,
            arg(args, "name")?,
        ))?),
        // A browser sees only the pictures of the chats it started.
        "chat_picture" => {
            let path: String = arg(args, "path")?;
            out(imagine::chat_picture(&state.config_dir, &path, &|chat| {
                chat.is_some_and(|id| web.owns(id))
            })?)
        }
        "chat_picture_thumb" => {
            let path: String = arg(args, "path")?;
            out(imagine::chat_picture_thumb(
                &state.config_dir,
                &path,
                &|chat| chat.is_some_and(|id| web.owns(id)),
            )?)
        }
        "chat_media" => {
            let path: String = arg(args, "path")?;
            out(imagine::chat_media(&state.config_dir, &path, &|chat| {
                chat.is_some_and(|id| web.owns(id))
            })?)
        }
        "save_chat_media_to_library" => {
            let path: String = arg(args, "path")?;
            let prompt: String = arg(args, "prompt")?;
            out(imagine::save_to_library_with(
                &state.config_dir,
                &path,
                &prompt,
                nyx_core::now_ms(),
                &|chat| chat.is_some_and(|id| web.owns(id)),
            )?)
        }
        "list_chat_artifacts" => out(artifacts::list_with(&state.config_dir, &|id| web.owns(id))),
        "get_skills" => out(block_on(commands::skills::get_skills(state))?),
        "nyx_look" => out(nyx_look(
            state,
            arg(args, "voice")?,
            arg(args, "mood")?,
            arg(args, "tool")?,
        )),
        "get_home" | "get_home_layout" | "get_home_slot" | "get_mission" => {
            let module: Option<String> = if command == "get_home_slot" {
                Some(arg(args, "module")?)
            } else {
                None
            };
            let home = home_args(
                &state,
                arg(args, "clock")?,
                arg(args, "conversationId")?,
                Some(Arc::clone(&web)),
            );
            match command {
                "get_home" => out(block_on(home_read(home, home::page))?),
                "get_home_layout" => out(block_on(home_read(home, home::layout_page))?),
                "get_home_slot" => {
                    let module = module.unwrap_or_default();
                    out(block_on(home_read(home, move |src| {
                        home::slot_tile(&module, src)
                    }))?)
                }
                _ => out(block_on(home_read(home, |src| {
                    home::mission_for(src, src.clock.now_ms)
                }))?),
            }
        }
        "get_goals" => out(block_on(get_goals(state, arg(args, "clock")?))?),
        "goal_act" => out(block_on(goal_act(
            state,
            arg(args, "clock")?,
            arg(args, "acts")?,
        ))?),
        "home_catalog" => out(block_on(home_catalog(state))?),
        "set_home_layout" => out(block_on(set_home_layout(state, arg(args, "pick")?))?),
        // A browser's board shows only the chats a browser started.
        "get_sessions_board" => out(block_on(sessions_board_get(
            &state,
            true,
            arg(args, "filter")?,
            arg(args, "query")?,
        ))?),
        "sessions_board_stamp" => out(block_on(sessions_board_stamp(state))?),
        "sessions_board_pin" => out(block_on(sessions_board_pin_for(
            &state,
            true,
            arg(args, "id")?,
            arg(args, "columnId")?,
            arg(args, "filter")?,
            arg(args, "query")?,
        ))?),
        "sessions_board_reshape" => out(block_on(sessions_board_reshape_for(
            &state,
            true,
            arg(args, "instruction")?,
            arg(args, "filter")?,
            arg(args, "query")?,
        ))?),
        "get_workboard" => out(block_on(get_workboard(state))?),
        // A card's words a browser writes are the browser's: the card then
        // runs without the desktop until a person saves them here.
        "workboard_add" => {
            let dir = state.config_dir.clone();
            let (title, detail): (String, String) = (arg(args, "title")?, arg(args, "detail")?);
            let by = automations::RunOrigin::Browser;
            out(block_on(off_main(move || {
                workboard::add_by(&dir, &title, &detail, by)
            }))??)
        }
        "workboard_act" => {
            let act: workboard::Act = arg(args, "act")?;
            if !remote::web_may_act(&act) {
                return Err(remote::refused());
            }
            let (dir, id): (PathBuf, String) = (state.config_dir.clone(), arg(args, "id")?);
            let by = automations::RunOrigin::Browser;
            out(block_on(off_main(move || {
                workboard::act_by(&dir, &id, act, by)
            }))??)
        }
        "workboard_work" => out(block_on(workboard_work(state, arg(args, "id")?, None))?),
        "workboard_recur" => {
            let (dir, clock) = (state.config_dir.clone(), now_clock(arg(args, "clock")?));
            let (id, choice): (String, usize) = (arg(args, "id")?, arg(args, "choice")?);
            let by = automations::RunOrigin::Browser;
            out(block_on(off_main(move || {
                workboard::make_recurring(&dir, &id, choice, clock, by)
            }))??)
        }
        "workboard_stamp" => out(block_on(workboard_stamp(state))?),
        "workboard_log" => out(block_on(workboard_log(state, arg(args, "id")?))?),
        "workboard_delete_archived" => out(block_on(workboard_delete_archived(
            state,
            arg(args, "days")?,
        ))?),
        "workboard_sweep_undo" => out(block_on(workboard_sweep_undo(state))?),
        "workboard_sweep_dismiss" => out(block_on(workboard_sweep_dismiss(state))?),
        "quick_chips" => {
            // A browser sees chips only for the chats it started.
            let id: Option<String> = arg(args, "conversationId")?;
            if id.as_deref().is_some_and(|id| !web.owns(id)) {
                return Err(remote::NOT_YOURS.into());
            }
            out(chip_row(
                &state,
                &arg::<String>(args, "surface")?,
                id,
                &arg::<Option<String>>(args, "draft")?.unwrap_or_default(),
                arg::<Option<agent::SessionMode>>(args, "mode")?.unwrap_or_default(),
                arg(args, "clock")?,
                true,
            ))
        }
        "chip_outcome" => out(block_on(chip_outcome_from(
            app.clone(),
            arg(args, "surface")?,
            arg(args, "id")?,
            arg(args, "picked")?,
            arg(args, "clock")?,
            true,
        ))?),
        "get_behavior" => out(commands::privacy::get_behavior(state)),
        "get_privacy" => out(block_on(commands::privacy::get_privacy(state))?),
        "get_background" => out(commands::privacy::get_background(state)?),
        // A browser sees inbox rows only for the chats it started; parks
        // belong to the desktop and never cross.
        "decision_inbox" => {
            let rows: Vec<inbox::Decision> = inbox::decisions(&state.config_dir)
                .into_iter()
                .filter(|row| !row.chat_id.is_empty() && web.owns(&row.chat_id))
                .collect();
            out(rows)
        }
        "answer_inbox" => {
            let kind: String = arg(args, "kind")?;
            web_inbox_kind(&kind)?;
            out(answer_inbox(
                app.clone(),
                state,
                drive(args)?,
                arg(args, "id")?,
                kind,
                arg(args, "approve")?,
            )?)
        }
        "reply_pick" => {
            reply_pick(state, arg(args, "key")?);
            Ok(Value::Null)
        }
        "transcribe_remote" => {
            use base64::Engine as _;
            let chat = arg::<Option<String>>(args, "conversationId")?.unwrap_or_default();
            if !chat.is_empty() {
                web_may_take(&web, &state.config_dir, open_here, &chat)?;
            }
            let wav: String = arg(args, "wav")?;
            if wav.len() / 4 * 3 > voice::REMOTE_WAV_MAX + 3 {
                return Err(voice::TOO_BIG.into());
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(wav.trim())
                .map_err(|_| voice::NOT_WAV.to_string())?;
            out(voice::transcribe_remote(
                Some(app),
                &state.config_dir,
                &chat,
                &bytes,
            )?)
        }
        "speak_remote" => {
            let chat = arg::<Option<String>>(args, "conversationId")?.unwrap_or_default();
            if !chat.is_empty() {
                web_may_take(&web, &state.config_dir, open_here, &chat)?;
            }
            let text: String = arg(args, "text")?;
            let speech_voice = personality::speech_voice(&state.config_dir, &current(&state));
            let asked = voice_live::hushes();
            out(voice::speak_remote(
                Some(app),
                &state.config_dir,
                &chat,
                speech_voice,
                &text,
                asked,
            )?)
        }
        _ => Err(remote::refused()),
    }
}

/// A scheduled run's route, with the settings as they are at each run.
#[cfg(desktop)]
fn scheduled_route(config_dir: &Path) -> Result<scheduler::Route, String> {
    let settings = settings::load(config_dir);
    let route = route(&settings, agent::SessionMode::Chat, config_dir)?;
    let (model, _) = nyx_agent::route::host::chat_start();
    let gate = run_gate(&route);
    Ok((route.client, model, route.workspace, gate))
}

/// A paired computer's message to a shared agent, answered with the
/// person's own sign-in and router as a scheduled run would be, read at each
/// message. With no model to answer, the task log says why and the computer
/// hears only that the agent couldn't answer.
#[cfg(desktop)]
struct AppTurns {
    config: PathBuf,
}

#[cfg(desktop)]
impl nyx_hub::PeerTurns for AppTurns {
    fn run(&self, ask: nyx_hub::PeerAsk) -> nyx_core::a2a::Outcome {
        peer_turn(&self.config, scheduled_route(&self.config), ask)
    }
}

#[cfg(desktop)]
fn peer_turn(
    config: &Path,
    route: Result<scheduler::Route, String>,
    ask: nyx_hub::PeerAsk,
) -> nyx_core::a2a::Outcome {
    match route {
        Ok((client, model, _, _)) => nyx_agent::answer_peer(nyx_agent::PeerTurn {
            config: config.to_path_buf(),
            peer: ask.peer,
            agent: ask.agent,
            text: ask.text,
            client,
            model,
            cancel: ask.cancel,
        }),
        Err(why) => nyx_agent::peer_unanswered(config, &ask.peer, &ask.agent, &ask.text, &why),
    }
}

/// Scheduled automations fire from here while the cabin is closed.
#[cfg(desktop)]
fn start_scheduler(app: &tauri::App) {
    let config_dir = app.state::<ShellState>().config_dir.clone();
    let handle = app.handle().clone();
    let dir = config_dir.clone();
    let dir_alerts = config_dir.clone();
    scheduler::start(
        config_dir,
        move || scheduled_route(&dir),
        move |fired| {
            let _ = handle.emit(scheduler::RAN_EVENT, fired);
            let failed = fired.result.failed();
            let body: String = if failed {
                fired.result.error.clone()
            } else {
                fired.result.text.chars().take(160).collect()
            };
            let web = handle.state::<Arc<remote::WebAccess>>();
            web.notify_alert(&remote::RemoteAlert {
                id: format!("sched:{}:{}", fired.id, nyx_core::now_ms()),
                kind: if failed {
                    "run_error".into()
                } else {
                    "run_done".into()
                },
                title: fired.name.clone(),
                body: body.clone(),
                conversation_id: None,
            });
            let (trust, pairs) = channel_asks::private_alert_targets(&dir_alerts);
            if !pairs.is_empty() {
                let store = nyx_agent::channels_net::os_keychain();
                let msg = nyx_core::msg_channels::AlertMessage {
                    id: format!("sched:{}", fired.id),
                    kind: if failed {
                        nyx_core::msg_channels::AlertKind::RunError
                    } else {
                        nyx_core::msg_channels::AlertKind::RunDone
                    },
                    title: fired.name.clone(),
                    body,
                };
                nyx_core::msg_channels::dispatch_private_alerts(&trust, &pairs, &msg, |t, text| {
                    let to = channel_inbox::ReplyTo {
                        channel: t.channel,
                        sender: t.sender.clone(),
                        to: t.to.clone(),
                    };
                    channels::send_answer(&dir_alerts, &store, &to, text)
                });
            }
        },
    );
}

/// Messages from paired chats and signed webhooks are answered from here:
/// one background run each (read-only, no desktop, nobody to approve a
/// card), and a chat's answer goes back to it. Waiting decisions go out to
/// the senders the user chose, and their "yes CODE" / "no CODE" replies are
/// answered through `answer_inbox`, like the inbox row. A webhook a saved
/// routine listens for runs that routine instead ([`routine_runs`]).
#[cfg(desktop)]
fn start_channel_inbox(app: AppHandle) {
    let config_dir = app.state::<ShellState>().config_dir.clone();
    channel_inbox::recover(&config_dir, nyx_core::now_ms());
    std::thread::spawn(move || {
        let mut asks = channel_asks::RemoteAsks::default();
        loop {
            std::thread::sleep(Duration::from_secs(3));
            let dir = config_dir.as_path();
            let store = nyx_agent::channels_net::os_keychain();
            let waiting = inbox::decisions(dir);
            let web = app.state::<Arc<remote::WebAccess>>();
            for d in &waiting {
                if !d.chat_id.is_empty() && web.owns(&d.chat_id) {
                    web.notify_alert(&remote::RemoteAlert {
                        id: format!("inbox:{}:{}", d.kind, d.id),
                        kind: "needs_you".into(),
                        title: "Needs you".into(),
                        body: d.what.clone(),
                        conversation_id: Some(d.chat_id.clone()),
                    });
                }
            }
            let texts = asks.sync(&waiting, &mut nyx_core::fill_random);
            if !texts.is_empty() {
                for to in channel_asks::targets(dir) {
                    for text in &texts {
                        let _ = channels::send_answer(dir, &store, &to, text);
                    }
                }
            }
            channel_inbox::drain_with(
                dir,
                &mut |to, text| {
                    channel_asks::remember_reach(dir, to);
                    if !channel_asks::is_approver(dir, to.channel, &to.sender) {
                        return None;
                    }
                    Some(match asks.reply(text)? {
                        channel_asks::Reply::Said(said) => said,
                        channel_asks::Reply::Answer { ask, approve } => {
                            match answer_inbox(
                                app.clone(),
                                app.state::<ShellState>(),
                                ask.chat_id,
                                ask.id,
                                ask.kind,
                                approve,
                            ) {
                                Ok(_) if approve => format!("Allowed once: {}", ask.what),
                                Ok(_) => format!("Denied: {}", ask.what),
                                Err(why) => why,
                            }
                        }
                    })
                },
                // A webhook a routine listens for runs that routine instead.
                &mut |hook, body| {
                    let fired = routine_runs::webhook(dir, hook, body, &|| scheduled_route(dir))?;
                    let _ = app.emit(scheduler::RAN_EVENT, &fired);
                    Some(if fired.result.failed() {
                        Err(fired.result.error)
                    } else {
                        Ok(fired.result.text)
                    })
                },
                &mut |prompt, session| {
                    let (client, model, workspace, _) = scheduled_route(dir)?;
                    let _config = nyx_agent::perm::ConfigGuard::set(dir);
                    let done = unattended::run(unattended::Job {
                        client,
                        model,
                        workspace,
                        session_id: session.to_string(),
                        prompt: prompt.to_string(),
                        // Fixed, so text in a message can't name the tool set.
                        tools_from: Some(String::new()),
                        gate: unattended::RunGate::BACKGROUND,
                        cancel: nyx_agent::CancelToken::new(),
                        resume: false,
                    });
                    if done.error.is_empty() {
                        Ok(done.text)
                    } else {
                        Err(done.error)
                    }
                },
                &mut |to, text| channels::send_answer(dir, &store, to, text),
            );
        }
    });
}

/// The flag that runs scheduled automations with no window.
pub const AUTOMATIONS_ARG: &str = "--automations";

/// `grokhub-shell --automations`: scheduled automations with no window, for
/// a login service while the app is closed. Sets up what a scheduled run
/// reads (the router's settings, provider keys and the learned-tier key from
/// the OS keyring, the device profile), then ticks until stopped. An open
/// app takes the jobs over, and this waits for it to close.
///
/// Each fire still settles on the row in `automations.json` (health, count,
/// check gate). The `eprintln!` below is a console hint only: on Windows
/// release builds (`windows_subsystem = "windows"`) it goes nowhere.
#[cfg(desktop)]
pub fn run_automations() -> ! {
    let _ = nyx_core::paths::migrate_startup_dirs();
    let config_dir = nyx_agent::perm::config_dir();
    nyx_agent::route::host::sync(&config_dir);
    nyx_agent::route::providers::use_os_vault();
    nyx_agent::harness::use_os_keyring();
    nyx_agent::device::start(
        nyx_core::paths::user_home().unwrap_or_default(),
        config_dir.clone(),
    );
    nyx_core::learn::hub::start(&config_dir);
    let dir = config_dir.clone();
    scheduler::run_headless(
        &config_dir,
        move || scheduled_route(&dir),
        |fired| {
            let how = if fired.result.failed() {
                format!("failed: {}", fired.result.error)
            } else {
                "ok".to_string()
            };
            // Console only; Windows release has no console. Row results still settle.
            eprintln!("automations: {} {how}", fired.name);
        },
    )
}

/// Automations page: whether the login service keeps jobs running with the
/// app closed.
#[cfg(desktop)]
#[tauri::command]
fn get_automations_service() -> Result<bool, String> {
    headless_service::installed()
}

/// Automations page switch: install or remove the login service.
#[cfg(desktop)]
#[tauri::command]
fn set_automations_service(on: bool) -> Result<bool, String> {
    if on {
        headless_service::install()?;
    } else {
        headless_service::remove()?;
    }
    headless_service::installed()
}

#[tauri::command]
fn get_update_status(state: State<'_, ShellState>) -> shell_update::UpdateView {
    shell_update::UpdateView::now(&state.config_dir)
}

#[tauri::command]
fn set_update_channel(
    state: State<'_, ShellState>,
    channel: String,
) -> Result<shell_update::UpdateView, String> {
    let channel = nyx_core::Channel::parse(&channel).ok_or("unknown channel")?;
    shell_update::set_channel(&state.config_dir, channel)?;
    Ok(shell_update::UpdateView::now(&state.config_dir))
}

#[tauri::command]
async fn check_shell_update(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<shell_update::UpdateView, String> {
    let dir = state.config_dir.clone();
    #[cfg(desktop)]
    {
        let mut view = shell_update::UpdateView::now(&dir);
        if view.updatable {
            view.available = shell_update::plugin::check(&app, &dir)
                .await?
                .map(|u| u.version);
        }
        Ok(view)
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(shell_update::UpdateView::now(&dir))
    }
}

#[tauri::command]
async fn install_shell_update(app: AppHandle, state: State<'_, ShellState>) -> Result<(), String> {
    let dir = state.config_dir.clone();
    #[cfg(desktop)]
    {
        if !shell_update::UpdateView::now(&dir).updatable {
            return Err("This install doesn't update itself.".into());
        }
        // Download only: restart is a separate tap so chat stays free.
        shell_update::plugin::download(&app, &dir).await
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, dir);
        Err("Updates aren't available on this device.".into())
    }
}

#[tauri::command]
fn get_shell_update_phase() -> shell_update::UpdatePhase {
    #[cfg(desktop)]
    {
        shell_update::plugin::phase()
    }
    #[cfg(not(desktop))]
    {
        shell_update::UpdatePhase::Idle
    }
}

#[tauri::command]
async fn restart_shell_update(app: AppHandle, state: State<'_, ShellState>) -> Result<(), String> {
    let dir = state.config_dir.clone();
    #[cfg(desktop)]
    {
        if !shell_update::UpdateView::now(&dir).updatable {
            return Err("This install doesn't update itself.".into());
        }
        shell_update::plugin::apply(&app, &dir).await
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, dir);
        Err("Updates aren't available on this device.".into())
    }
}

/// Look for an update now and then while the shell runs; tell the UI, never
/// install without a click.
#[cfg(desktop)]
fn watch_for_updates(app: AppHandle, config_dir: PathBuf) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(90)).await;
        loop {
            let mut view = shell_update::UpdateView::now(&config_dir);
            if view.updatable {
                if let Ok(Some(update)) = shell_update::plugin::check(&app, &config_dir).await {
                    view.available = Some(update.version);
                    startup_timing::emit_or_queue(&app, shell_update::UPDATE_EVENT, &view);
                }
            }
            tokio::time::sleep(shell_update::CHECK_EVERY).await;
        }
    });
}

#[cfg(desktop)]
fn show_main(app: &AppHandle) {
    os_extras::clear_unread(app);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg(desktop)]
fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_label = format!("Show {}", nyx_core::brand::product_name());
    let show = MenuItem::with_id(app, "show", show_label, true, None::<&str>)?;
    let t = desktop_nyx::tray_item(&current(&app.state::<ShellState>()));
    let nyx = CheckMenuItem::with_id(
        app,
        desktop_nyx::TRAY_ID,
        t.text,
        t.enabled,
        t.checked,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    // Always on; harmless when nothing runs.
    let halt = MenuItem::with_id(app, "halt", "Halt", true, None::<&str>)?;
    let local = MenuItem::with_id(app, "local", local_ai::TRAY_CHECKING, false, None::<&str>)?;
    let menu = Menu::with_items(app, &[&local, &halt, &show, &nyx, &quit])?;
    local_ai::start_tray(local, app.state::<ShellState>().config_dir.clone());
    desktop_nyx::start_tray(nyx);
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip(nyx_core::brand::product_name())
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main(app),
            "halt" => {
                halt_now(app);
            }
            "quit" => app.exit(0),
            id if id == desktop_nyx::TRAY_ID => desktop_nyx_from_tray(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// wry's WebView2 defaults (wry `create_environment`). Passing our own
/// arguments replaces them, so they are repeated here.
#[cfg(windows)]
const WEBVIEW2_DEFAULT_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// msedgedriver hands WebView2 its DevTools port and profile folder through
/// these two environment variables, but wry passes its own arguments and data
/// folder, which win over them. Carry them over so tauri-driver can attach.
/// Neither is set outside a WebDriver session.
#[cfg(windows)]
fn webview2_driver_args(extra: Option<&str>) -> Option<String> {
    let extra = extra?.trim();
    (!extra.is_empty()).then(|| format!("{WEBVIEW2_DEFAULT_ARGS} {extra}"))
}

#[cfg(windows)]
fn webview2_driver_overrides<'a>(
    mut builder: tauri::WebviewWindowBuilder<'a, tauri::Wry, tauri::AppHandle>,
) -> tauri::WebviewWindowBuilder<'a, tauri::Wry, tauri::AppHandle> {
    let extra = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").ok();
    if let Some(args) = webview2_driver_args(extra.as_deref()) {
        builder = builder.additional_browser_args(&args);
    }
    if let Some(dir) = std::env::var_os("WEBVIEW2_USER_DATA_FOLDER") {
        builder = builder.data_directory(PathBuf::from(dir));
    }
    builder
}

fn build_main_window(app: &tauri::App) -> tauri::Result<()> {
    let Some(config) = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")
        .cloned()
    else {
        return Ok(());
    };
    let builder = tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?
        .title(nyx_core::brand::product_name());
    // On Linux and Windows the top bar is the title bar: it drags the window
    // and holds the window buttons (capabilities/main-window.json allows them).
    #[cfg(desktop)]
    let builder = builder.decorations(!capabilities::current().window_controls);
    // A start at login stays in the tray when closing keeps it there.
    #[cfg(desktop)]
    let builder = builder.visible(!os_extras::starts_hidden(
        std::env::args_os().map(|arg| arg.to_string_lossy().into_owned()),
        current(&app.state::<ShellState>()).close_to_tray && capabilities::current().tray,
    ));
    #[cfg(windows)]
    let builder = webview2_driver_overrides(builder);
    let window = builder.build()?;
    #[cfg(target_os = "linux")]
    allow_microphone(&window);
    #[cfg(not(target_os = "linux"))]
    drop(window);
    Ok(())
}

/// WebKitGTK denies a page's mic unless the app says yes. The window shows
/// only the app's own UI, so its push-to-talk gets the mic; a camera ask
/// still gets the default no.
#[cfg(target_os = "linux")]
fn allow_microphone(window: &tauri::WebviewWindow) {
    use webkit2gtk::glib::prelude::{Cast, ObjectExt};
    use webkit2gtk::{PermissionRequestExt, UserMediaPermissionRequest, WebViewExt};
    let _ = window.with_webview(|webview| {
        webview.inner().connect_permission_request(|_, request| {
            let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
                return false;
            };
            let audio: bool = media.property("is-for-audio-device");
            let video: bool = media.property("is-for-video-device");
            if audio && !video {
                request.allow();
                true
            } else {
                false
            }
        });
    });
}

#[cfg(test)]
mod sign_in_tests {
    use super::*;

    #[test]
    fn a_grok_sign_in_wins_over_a_key_and_an_ended_one_falls_back() {
        let idle = Duration::from_secs(1);
        let key = || Ok("xai-key".to_string());
        let none = || Err(nyx_core::XAI_NEED_SIGNIN.to_string());
        let kind = |r: Result<(XaiClient, AuthKind), String>| r.map(|(_, k)| k);
        assert_eq!(
            kind(signed_client(Ok(Some("at".into())), key, idle)),
            Ok(AuthKind::OAuth)
        );
        assert_eq!(
            kind(signed_client(Ok(None), key, idle)),
            Ok(AuthKind::ApiKey)
        );
        assert_eq!(
            kind(signed_client(Err(oauth::EXPIRED.into()), key, idle)),
            Ok(AuthKind::ApiKey)
        );
        assert_eq!(
            kind(signed_client(Err(oauth::EXPIRED.into()), none, idle)),
            Err(oauth::EXPIRED.to_string())
        );
        assert_eq!(
            kind(signed_client(Ok(None), none, idle)),
            Err(nyx_core::XAI_NEED_SIGNIN.to_string())
        );

        let mut oauth_hits = 0usize;
        let cooled_res = signed_client_with_cooldown(
            true,
            || {
                oauth_hits += 1;
                Ok(Some("at".into()))
            },
            key,
            idle,
        );
        assert_eq!(kind(cooled_res), Ok(AuthKind::ApiKey));
        assert_eq!(oauth_hits, 0);
    }

    #[test]
    fn a_skipped_grok_account_sits_out_only_when_something_else_can_answer() {
        let mut asked = 0usize;
        let mut other = |there: bool| {
            asked += 1;
            there
        };
        assert!(oauth_sits_out(false, true, || other(true)));
        assert!(!oauth_sits_out(false, true, || other(false)));
        assert!(!oauth_sits_out(false, false, || other(true)));
        assert!(oauth_sits_out(true, false, || other(false)));
        assert_eq!(asked, 2, "the other routes are read only for a skip");

        let idle = Duration::from_secs(1);
        let no_key = || Err(nyx_core::XAI_NEED_SIGNIN.to_string());
        let sat_out = signed_client_with_cooldown(true, || Ok(Some("at".into())), no_key, idle);
        assert_eq!(
            sat_out.map(|(_, k)| k),
            Err("Your Grok account can't answer right now and no API key is set.".to_string())
        );
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn driver_args_keep_the_wry_defaults() {
        assert_eq!(webview2_driver_args(None), None);
        assert_eq!(webview2_driver_args(Some("  ")), None);
        assert_eq!(
            webview2_driver_args(Some("--remote-debugging-port=0")),
            Some(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port=0"
                    .to_string()
            )
        );
    }
}

/// The desktop tools' host: the shell's config folder and its switch. Cua
/// follows the `cuaDriver` flag the cabin saved (Linux and macOS).
#[cfg(desktop)]
fn install_desktop_host() {
    // Pin the start time now, as the cabin does: a Halt after it keeps desktop
    // steps off until the next start, even if none ran before the Halt.
    nyx_desktop::process_started_ms();
    nyx_desktop::host::install(nyx_desktop::host::Host {
        config_dir: nyx_agent::perm::config_dir,
        settings: || {
            let dir = nyx_agent::perm::config_dir();
            let saved = nyx_desktop::host::saved_settings(&dir);
            nyx_desktop::host::Settings {
                desktop_control: settings::load(&dir).desktop_control
                    && capabilities::current().desktop_control,
                // The shell has no Cua switch; it reads the cabin's saved one.
                cua_driver: saved.cua_driver,
                cua_driver_path: saved.cua_driver_path,
            }
        },
        #[cfg(target_os = "linux")]
        lock_titles: nyx_desktop::screen::lock_titles,
        #[cfg(not(target_os = "linux"))]
        lock_titles: Vec::new,
        #[cfg(target_os = "linux")]
        target_at: nyx_desktop::screen::atspi_target_at,
    });
}

/// A phone app has no usable home folder of its own (Android sets none), so
/// the config and the default work folder live in the app's data folder.
/// This runs before anything reads either.
#[cfg(mobile)]
fn phone_home(app: &tauri::App) -> tauri::Result<()> {
    let data = app.path().app_data_dir()?;
    std::fs::create_dir_all(&data)?;
    // SAFETY: first thing in setup, before any of the app's own threads
    // start or anything reads HOME / NYX_CONFIG / GROKHUB_CONFIG.
    unsafe {
        std::env::set_var("HOME", &data);
        std::env::set_var("NYX_CONFIG", data.join("config"));
        std::env::set_var("GROKHUB_CONFIG", data.join("config"));
    }
    Ok(())
}

/// Phone smoke builds (`--features phone-smoke`) report the scripted chat
/// round-trip here, and CI reads the file back from the device. Other builds
/// refuse.
#[tauri::command]
fn phone_smoke_report(app: AppHandle, text: String) -> Result<(), String> {
    if !cfg!(feature = "phone-smoke") {
        return Err("This build has no smoke mode.".into());
    }
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("phone-smoke.txt"), &text).map_err(|e| e.to_string())?;
    Ok(())
}

/// The reply links `open_url` will hand to the default browser: http(s) only,
/// by the same rule the cabin and the chat page use (`md_link_ok`).
fn openable_url(url: &str) -> Result<&str, String> {
    let url = url.trim();
    if nyx_core::md_link_ok(url) {
        Ok(url)
    } else {
        Err("Only web links (https:// or http://) open from a reply.".into())
    }
}

/// A reply's link, opened in the default browser. The web app never calls
/// this (it is not in `remote::WEB_COMMANDS`); its links open in a new tab.
#[tauri::command]
fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let url = openable_url(&url)?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    startup_timing::mark_process_start();
    let builder = tauri::Builder::default().plugin(tauri_plugin_opener::init());
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_dialog::init());
    #[cfg(desktop)]
    let builder = os_extras::plugins(builder);
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    // MCP Apps run in a page of their own, with its own CSP.
    let builder = builder
        .register_uri_scheme_protocol(mcp_app_frame::SCHEME, |_, _| mcp_app_frame::response());
    let built = builder
        .setup(|app| {
            #[cfg(mobile)]
            phone_home(app)?;
            #[cfg(desktop)]
            {
                let _ = nyx_core::paths::migrate_startup_dirs();
            }
            let config_dir = nyx_agent::perm::config_dir();
            startup_timing::init_log(&config_dir);
            startup_timing::mark("setup_begin");
            // One app per profile: the egui cabin may hold this config dir.
            #[cfg(desktop)]
            if !app_guard::take_profile(app.handle(), &config_dir) {
                return Ok(());
            }
            // A self-update that keeps ending early is put back to the old
            // version, which then runs instead of this one.
            #[cfg(desktop)]
            {
                let running = shell_update::version();
                if let Some(old) = update_rollback::on_launch(&config_dir, &running) {
                    let mut cmd = nyx_core::proc_util::command(&old);
                    cmd.args(std::env::args_os().skip(1));
                    let _ = cmd.spawn();
                    std::process::exit(0);
                }
                let dir = config_dir.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(update_rollback::HEALTHY_AFTER);
                    update_rollback::mark_healthy(&dir, &running);
                });
            }
            // Before anything reads the local model catalog.
            let t_tidy = std::time::Instant::now();
            catalog_refresh::tidy(&config_dir);
            startup_timing::mark_step_if_slow("catalog_refresh_tidy", t_tidy);
            let t_settings = std::time::Instant::now();
            let loaded = settings::load(&config_dir);
            nyx_agent::providers::grok_cli_proxy::set_enabled(loaded.grok_cli_proxy);
            nyx_agent::route::refusal_retry::set_enabled(loaded.retry_refused_locally);
            startup_timing::mark_step_if_slow("settings_load", t_settings);
            #[cfg(desktop)]
            {
                install_desktop_host();
                episode::start_askpass(episode::hub_exe());
                if loaded.desktop_control && capabilities::current().desktop_control {
                    nyx_desktop::set_desktop_enabled(true);
                }
                // The Bot Desktop comes back with the app; a failed start
                // shows in Settings when the person looks.
                if loaded.bot_desktop {
                    let dir = config_dir.clone();
                    std::thread::spawn(move || {
                        let _ = bot_screen::apply(&dir, true);
                    });
                }
                // Connected Telegram and Discord bots listen again.
                {
                    let dir = config_dir.clone();
                    std::thread::spawn(move || {
                        channels::start_saved(&dir, &nyx_agent::channels_net::os_keychain());
                    });
                }
                episode::sync_cua(
                    loaded.desktop_control && capabilities::current().desktop_control,
                    episode::cua_flag(&config_dir),
                    episode::hub_exe(),
                );
            }
            // The router takes Local AI's switch, OpenRouter's policy and the
            // spend limits from the cabin's settings from the start.
            nyx_agent::route::host::sync(&config_dir);
            // Provider keys are read from the OS keyring from the first chat,
            // not only once Settings → AI models has been opened.
            nyx_agent::route::providers::use_os_vault();
            // Android: install the OS Keystore store before the first read
            // (keyring's v1 facade has no Android backend).
            #[cfg(target_os = "android")]
            if let Err(e) = nyx_agent::keyring_blob::ensure_android_store() {
                eprintln!("android keyring: {e}");
            }
            // The learned-tier key (sealed memory, scope grants and what the
            // indexers learn) lives in the OS keyring too, as in the cabin.
            nyx_agent::harness::use_os_keyring();
            // Saved connector sign-ins connect here, before anyone opens Connectors.
            nyx_agent::mcp::connect_in_background(&agent::workspace_for(&loaded.workspace));
            // The full device profile, shared with the cabin: sizes local
            // model launches and sets the router's battery and low-end tier.
            #[cfg(desktop)]
            nyx_agent::device::start(
                nyx_core::paths::user_home().unwrap_or_default(),
                config_dir.clone(),
            );
            #[cfg(desktop)]
            nyx_agent::route::gaming::register_probe(|| {
                nyx_desktop::game_guard::peek().gaming
            });
            #[cfg(desktop)]
            local_governor::start(config_dir.clone());
            pulse_feed::start(config_dir.clone(), || {
                let client: Box<dyn nyx_agent::ModelClient> = Box::new(model_client()?.0);
                Ok((client, nyx_agent::route::host::chat_start().0))
            });
            // The Sunday self-review, while the cabin is closed. Its weekly
            // call goes through the router, so with no xAI bearer a provider
            // or Local AI answers it.
            #[cfg(desktop)]
            {
                let review_dir = config_dir.clone();
                self_review::start(config_dir.clone(), move || {
                    let client: Box<dyn nyx_agent::ModelClient> =
                        Box::new(chat_client(&review_dir)?.0);
                    Ok(client)
                });
            }
            steam_checks::start(config_dir.clone());
            catalog_refresh::start(config_dir.clone());
            router_upkeep::start(config_dir.clone());
            vstack_sync::start(config_dir.clone());
            local_model_checks::start(config_dir.clone());
            pc_health::start(config_dir.clone());
            // The learning engine: chips, cards and runs record to it from
            // here on. Memory only, with one small write when one is due.
            let t_learn = std::time::Instant::now();
            nyx_core::learn::hub::start(&config_dir);
            startup_timing::mark_step_if_slow("learn_hub_start", t_learn);
            #[cfg(desktop)]
            {
                let t_extras = std::time::Instant::now();
                os_extras::setup(app.handle(), &loaded);
                startup_timing::mark_step_if_slow("os_extras_setup", t_extras);
            }
            let text_size = loaded.text_size;
            let t_sessions = std::time::Instant::now();
            let code_sessions = code_sessions::Folders::open(config_dir.clone());
            startup_timing::mark_step_if_slow("code_sessions_open", t_sessions);
            app.manage(ShellState {
                config_dir,
                settings: Mutex::new(loaded),
                chats: Mutex::new(HashMap::new()),
                global_halt: std::sync::atomic::AtomicBool::new(false),
                trays: attach::Trays::default(),
                chip_rows: Mutex::new(chips::Rows::default()),
                sign_in: Arc::default(),
                saves: export::Saves::default(),
                turn_reads: turns::Reads::default(),
                #[cfg(desktop)]
                notified: os_extras::Pending::default(),
                auto: Mutex::default(),
                card_carry: Mutex::default(),
                code_sessions,
                #[cfg(desktop)]
                focus_help: Mutex::new(focus_help::FocusHelp::default()),
                game_session: Mutex::default(),
                chat_pick: Mutex::default(),
            });
            startup_timing::mark("state_managed");
            #[cfg(desktop)]
            home_tiles::start_warmer(app.state::<ShellState>().config_dir.clone());
            #[cfg(desktop)]
            skill_install::setup_from_env(app.handle());
            if let Some(window) = app.get_webview_window("main") {
                if text_size != 100 {
                    zoom(&window, text_size);
                }
            }
            #[cfg(desktop)]
            {
                let global = register_halt_keys(app.handle());
                app.state::<ShellState>()
                    .global_halt
                    .store(global, std::sync::atomic::Ordering::SeqCst);
            }
            #[cfg(desktop)]
            {
                let config = app.state::<ShellState>().config_dir.clone();
                let door = Arc::new(nyx_hub::A2aDoor::new(
                    config.clone(),
                    Arc::new(AppTurns {
                        config: config.clone(),
                    }),
                    remote::lan_ip,
                    &shell_update::version(),
                ));
                app.manage(Arc::new(hub_share::HubShare::open(&config, door)));
                fleet_service::start_shell_lease(config.clone());
                let share_for_resume = Arc::clone(&app.state::<Arc<hub_share::HubShare>>());
                std::thread::spawn(move || {
                    if share_for_resume.resume().is_err() {
                        std::thread::sleep(std::time::Duration::from_millis(2200));
                        let _ = share_for_resume.resume();
                    }
                });
            }
            #[cfg(desktop)]
            hub_join::start(
                app.state::<ShellState>().config_dir.clone(),
                Arc::clone(&app.state::<Arc<hub_share::HubShare>>()),
            );
            let web = Arc::new(remote::WebAccess::default());
            app.manage(Arc::clone(&web));
            #[cfg(desktop)]
            {
                let host = Arc::new(companions::Companions::open(
                    &app.state::<ShellState>().config_dir,
                ));
                app.manage(Arc::clone(&host));
                let handle = app.handle().clone();
                let web_for_companions = Arc::clone(&web);
                std::thread::spawn(move || {
                    host.resume();
                    web_for_companions.set_companion_port(host.active_port());
                    companions::watch(handle, host);
                });
            }
            // Installed chat models get their missing draft models, quietly.
            #[cfg(desktop)]
            {
                let handle = app.handle().clone();
                let dir = app.state::<ShellState>().config_dir.clone();
                std::thread::spawn(move || model_library::fetch_missing_drafters(handle, dir));
            }
            // Chat events reach paired browsers too; each page keeps its own
            // conversation's.
            app.listen_any(CHAT_EVENT, move |event| {
                web.broadcast(CHAT_EVENT, event.payload())
            });
            // The chat's mod tools, on the Mods page's own client. Setting up
            // a mod puts an Install card on the Mods page and nothing more.
            #[cfg(desktop)]
            if capabilities::current().mods {
                let asked = app.handle().clone();
                let told = app.handle().clone();
                mods_agent::register(mods_agent::Host::new(
                    app.state::<ShellState>().config_dir.clone(),
                    Box::new(move || {
                        asked
                            .try_state::<ShellState>()
                            .is_some_and(|s| current(&s).adults_on())
                    }),
                    Box::new(move || {
                        let _ = told.emit(mods_agent::REQUESTED_EVENT, ());
                    }),
                ));
            }
            // Home Assistant tools when the user has consented and configured them.
            home_assistant::register(app.state::<ShellState>().config_dir.clone());
            // Matter tools: no required setup; sidecar downloads on first use.
            home_matter::register(app.state::<ShellState>().config_dir.clone());
            #[cfg(desktop)]
            start_scheduler(app);
            #[cfg(desktop)]
            start_channel_inbox(app.handle().clone());
            // Questions from helpers that outlive their chat's reply.
            // Only this shell watches task changes; the cabin leaves it off.
            nyx_agent::set_task_watch(true);
            helper_asks::start(app.handle().clone());
            // The internet log, when it's on and the cabin isn't running.
            #[cfg(desktop)]
            net_watch::start(app.state::<ShellState>().config_dir.clone());
            // Code-tab board watcher. Off until a project turns it on.
            #[cfg(desktop)]
            board_watch::start(app.state::<ShellState>().config_dir.clone());
            // Game launch cards, the ping and the note offer after a game.
            game_companion::start(app.handle().clone());
            // The wellbeing helpers' minute tick, while the cabin is closed.
            #[cfg(desktop)]
            helper_loop::start(
                app.state::<ShellState>().config_dir.clone(),
                app.handle().clone(),
            );
            // Downloads tidy, model drop, backup reminders and printer alerts.
            #[cfg(desktop)]
            pc_files_run::start(app.state::<ShellState>().config_dir.clone());
            // The Workboard's local tidy, while the cabin is closed. No model.
            #[cfg(desktop)]
            workboard::start_sweeper(app.state::<ShellState>().config_dir.clone());
            // Queued Workboard cards start on their own, while the cabin is closed.
            #[cfg(desktop)]
            start_card_queue(app.handle().clone());
            // The agent's own interrupted runs resume from their checkpoints.
            #[cfg(desktop)]
            start_auto_resume(app.handle().clone());
            // The proactive engine and nudge watchers, while the cabin is closed.
            #[cfg(desktop)]
            {
                let pinged = app.handle().clone();
                let watched = app.handle().clone();
                let proactive_dir = app.state::<ShellState>().config_dir.clone();
                proactive::start(
                    app.state::<ShellState>().config_dir.clone(),
                    move |title: &str| os_extras::proactive_reminder(&pinged, title),
                    // A running chat or a waiting decision holds Done for you.
                    move || background_busy(&watched),
                    move || chat_client(&proactive_dir).is_ok(),
                );
            }
            // The local indexers read the scopes allowed in Permissions.
            #[cfg(desktop)]
            {
                let watched = app.handle().clone();
                let told = app.handle().clone();
                indexers::start(
                    app.state::<ShellState>().config_dir.clone(),
                    // A fresh game reading: this thread can wait for it.
                    move || {
                        background_busy(&watched) || nyx_desktop::game_guard::current().gaming
                    },
                    move || {
                        let _ = told.emit(scopes::SCOPES_EVENT, ());
                    },
                );
            }
            // The nightly lesson tidy and memory dream, while the cabin is closed.
            #[cfg(desktop)]
            {
                let watched = app.handle().clone();
                let config_dir = app.state::<ShellState>().config_dir.clone();
                let batch_dir = config_dir.clone();
                night::start(
                    config_dir,
                    move || background_busy(&watched),
                    move || {
                        // The dream can wait: on an API key it goes through the Batch API.
                        let client: Box<dyn nyx_agent::ModelClient> =
                            Box::new(model_client()?.0.deferrable(&batch_dir));
                        Ok(client)
                    },
                );
            }
            // The living wall's covers, while the cabin is closed.
            #[cfg(desktop)]
            {
                let watched = app.handle().clone();
                let told = app.handle().clone();
                living_wall::start(
                    app.state::<ShellState>().config_dir.clone(),
                    move || {
                        background_busy(&watched) || nyx_desktop::game_guard::current().gaming
                    },
                    move |news| {
                        let _ = told.emit(living_wall::EVENT, news);
                    },
                );
            }
            start_budget_tally(app.handle().clone());
            // A no-route pause re-checks on a backoff and resumes its chat.
            let told = app.handle().clone();
            model_wait::start_watch(
                app.state::<ShellState>().config_dir.clone(),
                move |resume| {
                    startup_timing::emit_or_queue(&told, model_wait::MODEL_BACK_EVENT, &resume);
                },
            );
            let t_window = std::time::Instant::now();
            build_main_window(app)?;
            startup_timing::mark_step_if_slow("build_main_window", t_window);
            startup_timing::mark("window_built");
            #[cfg(desktop)]
            {
                let settings = current(&app.state::<ShellState>());
                let _ = desktop_nyx::show_window(app.handle(), &settings);
            }
            #[cfg(desktop)]
            build_tray(app)?;
            #[cfg(desktop)]
            desktop_nyx_watch(app.handle().clone());
            #[cfg(desktop)]
            watch_for_updates(app.handle().clone(), nyx_agent::perm::config_dir());
            Ok(())
        })
        .on_window_event(|window, event| {
            #[cfg(desktop)]
            if let WindowEvent::Focused(focused) = event {
                if *focused {
                    os_extras::clear_unread(window.app_handle());
                }
                if window.label() == "main" {
                    let state = window.state::<ShellState>();
                    let on = pc_helpers::read(&state.config_dir).focus_help;
                    state
                        .focus_help
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .tick(*focused, on);
                }
            }
            #[cfg(desktop)]
            if let WindowEvent::Moved(at) = event {
                if window.label() == desktop_nyx::LABEL {
                    desktop_nyx::note_moved(window, *at);
                }
            }
            // The chats go with the main window: her desk settles.
            #[cfg(desktop)]
            if let WindowEvent::Destroyed = event {
                if window.label() == "main" && desktop_nyx::set_life(desktop_nyx::Life::default()) {
                    desktop_nyx::publish(
                        window.app_handle(),
                        &current(&window.state::<ShellState>()),
                    );
                }
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                #[cfg(desktop)]
                if window.label() == desktop_nyx::LABEL {
                    let state = window.state::<ShellState>();
                    let next = desktop_nyx::apply_patch(
                        current(&state),
                        desktop_nyx::Patch {
                            undocked: Some(false),
                            ..desktop_nyx::Patch::default()
                        },
                    );
                    let _ = settings::save(&state.config_dir, &next);
                    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
                    // Alt+F4 on her: the tray and every page hear it too.
                    desktop_nyx::publish(window.app_handle(), &next);
                    return;
                }
                let state = window.state::<ShellState>();
                if current(&state).close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            phone_smoke_report,
            #[cfg(desktop)]
            list_routines,
            #[cfg(desktop)]
            set_routine_on,
            #[cfg(desktop)]
            allow_routine,
            #[cfg(desktop)]
            revoke_routine,
            #[cfg(desktop)]
            undo_routine,
            backups::list_action_backups,
            backups::undo_action_backup,
            #[cfg(desktop)]
            run_routine_now,
            #[cfg(desktop)]
            apply_routine_fix,
            #[cfg(desktop)]
            dismiss_routine_fix,
            auto_setup,
            onboard_identity,
            quick_chips,
            chip_outcome,
            commands::connectors::get_capabilities,
            get_settings,
            get_profile,
            set_profile_name,
            pick_profile_picture,
            clear_profile_picture,
            save_settings,
            set_theme,
            set_dock_panels,
            set_grok_cli_proxy,
            set_retry_refused_locally,
            save_dock_layout,
            open_external,
            set_api_key,
            slash_hits,
            run_slash,
            record_status,
            record_stop,
            clear_api_key,
            start_grok_sign_in,
            poll_grok_sign_in,
            grok_sign_out,
            send_chat,
            toggle_message_reaction,
            transcribe,
            transcribe_remote,
            speak_remote,
            voice_live::voice_live_start,
            voice_live::voice_live_chat,
            voice_live::voice_live_stop,
            voice_live::voice_live_push,
            voice_live::voice_live_listen,
            voice_live::voice_live_playing,
            voice_live::voice_live_finish,
            voice_live::voice_live_hear,
            voice_live::voice_reply_feed,
            voice_live::voice_reply_finish,
            voice_live::voice_reply_hush,
            voice_live::voice_speak,
            voice_live::get_voice_route,
            voice_live::set_voice_route,
            answer_elicit,
            send_hold::undo_send_hold,
            helper_questions,
            decision_inbox,
            answer_inbox,
            reply_pick,
            cancel_chat,
            steer_chat,
            turns::read_turn,
            turns::side_chat,
            turns::tell_main,
            halt_desktop,
            episode_state,
            episode_arm,
            episode_armed,
            episode_answer,
            episode_pause,
            episode_stop,
            get_halt_keys,
            close_chat,
            list_chats,
            search_chats,
            load_chat,
            chat_zoom,
            get_start_chat,
            rename_chat,
            delete_all_chats,
            cancel_delete_all,
            list_project_nodes,
            pin_chat,
            list_read_only_chats,
            view_read_only_chat,
            search_steps,
            delete_chat,
            list_chat_tabs,
            list_archived_chats,
            list_deleted_chats,
            chat_tab_switch,
            chat_tab_pin,
            chat_tab_rename,
            chat_tab_archive,
            chat_tab_unarchive,
            chat_tab_soft_delete,
            chat_tab_restore_deleted,
            list_project_sessions,
            list_archived_project_sessions,
            archive_project_session,
            restore_project_session,
            delete_project_session,
            clear_chat,
            get_hangout_mode,
            set_hangout_mode,
            forget_message,
            stage_attachment,
            stage_attachment_paths,
            pick_attachments,
            remove_attachment,
            list_automations,
            add_automation,
            list_suggested_automations,
            list_automation_blueprints,
            add_suggested_automation,
            set_automation_enabled,
            remove_automation,
            edit_automation,
            set_scheduler_clock,
            run_automation,
            #[cfg(desktop)]
            get_automations_service,
            #[cfg(desktop)]
            set_automations_service,
            commands::memory::get_memory,
            commands::memory::save_memory,
            commands::memory::add_memory,
            commands::memory::search_memory,
            commands::memory::edit_memory_row,
            commands::memory::forget_memory_row,
            commands::memory::undo_forget_memory_row,
            commands::memory::approve_memory_row,
            commands::memory::set_memory_writes,
            commands::memory::pause_memory_row,
            commands::memory::add_personal_fact,
            commands::memory::export_personal,
            commands::memory::export_memory_wiki,
            commands::memory::memory_graph,
            commands::memory::wipe_personal,
            memory::undo_profile_cleanup,
            memory::cleanup_raw_chat_noise,
            memory::undo_raw_chat_noise,
            commands::memory::get_memory_files,
            commands::memory::save_memory_file,
            commands::memory::restore_memory_file,
            commands::memory::reflect_memory,
            commands::memory::tidy_memory_ledger,
            commands::memory::apply_memory_raw_tidy,
            commands::memory::dismiss_memory_raw_tidy,
            commands::memory::get_memory_retention,
            commands::memory::set_memory_retention,
            commands::memory::get_chat_archive,
            commands::memory::set_chat_archive,
            commands::connectors::list_connectors,
            commands::connectors::check_connectors,
            commands::connectors::restart_connector,
            commands::connectors::sign_out_connector,
            commands::connectors::disconnect_connector,
            commands::connectors::connector_catalog,
            commands::connectors::add_catalog_connector,
            commands::connectors::add_connector_config,
            commands::connectors::set_connector_enabled,
            commands::connectors::set_connector_tool_enabled,
            commands::connectors::sign_in_connector,
            commands::connectors::connect_github_token,
            commands::connectors::save_connector_key,
            commands::connectors::mcp_app_initialize,
            commands::connectors::mcp_app_call_tool,
            commands::code::code_repo,
            commands::code::code_diff,
            commands::code::code_turn_mark,
            commands::code::code_range_changes,
            commands::code::code_range_diff,
            commands::code::code_builtins,
            commands::code::code_test_plan,
            commands::code::code_test_run,
            commands::code::code_run_stop,
            commands::code::command_box_view,
            commands::code::command_box_check,
            commands::code::command_box_forget,
            commands::code::code_ship_plan,
            commands::code::code_ship_run,
            commands::code::code_new_branch,
            commands::code::code_activity_list,
            code_rollback::code_revert_list,
            code_rollback::code_revert_plan,
            code_rollback::code_revert_run,
            code_panel_cmd::code_panel_state,
            code_panel_cmd::code_panel_settings_save,
            code_panel_cmd::code_panel_backup_restore,
            answer_heavy_skill_confirm,
            board_watch_cmd::board_watch_view,
            board_watch_cmd::board_watch_save,
            board_watch_cmd::board_watch_mark,
            board_watch_cmd::board_watch_boards,
            commands::code::code_secret_list,
            commands::code::code_secret_set,
            commands::code::code_secret_delete,
            commands::code::code_deploy_plan,
            commands::code::code_deploy_save,
            commands::code::code_deploy_run,
            commands::code::code_files_list,
            commands::code::code_file_read,
            commands::code::code_file_write,
            commands::code::code_term_open,
            commands::code::code_term_write,
            commands::code::code_term_resize,
            commands::code::code_term_close,
            commands::code::code_projects,
            commands::code::code_project_open,
            commands::code::code_project_pick,
            commands::code::code_project_new,
            commands::code::code_project_link_remote,
            commands::code::code_project_set_branch,
            commands::code::code_project_rules,
            commands::code::claude_sessions_list,
            commands::code::claude_session_import,
            commands::code::claude_session_pick,
            commands::code::code_session_bind,
            commands::code::code_session_lead,
            commands::code::code_session_plan,
            commands::code::code_session_left,
            commands::code::code_session_resume,
            commands::code::get_code_ship,
            commands::code::save_code_ship,
            commands::code::vstack_sync_status,
            commands::code::vstack_sync_now,
            get_journal,
            get_team,
            team_save_agent,
            team_remove_agent,
            team_save_team,
            team_remove_team,
            get_agent_tasks,
            clear_agent_tasks,
            get_meetings,
            meetings_act,
            get_wake_word,
            wake_word_act,
            wake_word_feed_local,
            wake_word_push_pcm,
            journal_add,
            journal_act,
            journal_to_mission,
            get_permissions,
            get_github,
            save_github_token,
            run_github,
            get_hooks,
            set_hooks_trust,
            scopes::get_scopes,
            scopes::allow_scope,
            scopes::revoke_scope,
            scopes::pick_scope_folder,
            scopes::forget_scope_facts,
            add_permission_rule,
            remove_permission_rule,
            remember_grant,
            forget_grant,
            get_personalities,
            set_personality,
            set_explicit_personalities,
            confirm_adult,
            set_quip_heat,
            set_dynamic_chat,
            duplicate_personality,
            save_personality,
            delete_personality,
            commands::skills::get_playbooks,
            commands::skills::save_playbook,
            commands::skills::duplicate_playbook,
            commands::skills::reset_playbook,
            commands::skills::get_plugins,
            commands::skills::plugin_act,
            commands::skills::install_plugin,
            commands::skills::fetch_plugin_market,
            commands::skills::get_skills,
            commands::skills::open_skill_folder,
            commands::skills::set_skill_on,
            commands::skills::create_skill,
            commands::skills::get_skill_detail,
            commands::skills::edit_skill,
            commands::skills::archive_skill,
            commands::skills::restore_skill,
            commands::skills::remove_chat_skill,
            commands::skills::restore_chat_skill,
            commands::skills::set_skill_pinned,
            commands::skills::set_skill_locked,
            commands::skills::set_skill_curator_enabled,
            commands::skills::search_skills_hub,
            commands::skills::install_skills_hub,
            commands::skills::get_skill_library,
            commands::skills::install_library_skill,
            commands::skills::install_library_pack,
            commands::skills::get_store_catalog,
            commands::skills::install_store_item,
            commands::skills::rollback_store_item,
            commands::skills::remove_store_item,
            commands::skills::preview_skill_install,
            commands::skills::confirm_skill_install,
            commands::skills::take_skill_install_offer,
            commands::pulse::get_learned,
            commands::pulse::learned_act,
            commands::pulse::learned_say,
            commands::pulse::get_interests,
            commands::pulse::add_interest,
            commands::pulse::interest_act,
            know_me::get_know_me,
            know_me::set_know_me_on,
            know_me::set_know_me_signal,
            know_me::know_me_scan,
            know_me::know_me_delete,
            workflow::workflow_templates,
            workflow::workflow_attach,
            workflow::workflow_advance,
            workflow::workflow_run_gate,
            workflow::workflow_pipeline,
            workflow_library::workflow_library,
            workflow_library::workflow_save,
            workflow_library::workflow_reset,
            workflow_library::workflow_export,
            workflow_library::workflow_import_preview,
            workflow_library::workflow_import,
            workflow_proof::workflow_evidence_image,
            know_me::know_me_wipe,
            commands::pulse::get_pulse,
            commands::pulse::pulse_act,
            commands::pulse::pulse_review_apply,
            commands::pulse::pulse_pause_automation,
            commands::pulse::pulse_done_undo,
            commands::pulse::pulse_done_stop,
            model_resume,
            budget_card,
            answer_budget_card,
            commands::pulse::pulse_review_issue,
            commands::pulse::pulse_discuss,
            commands::pulse::pulse_offer,
            commands::pulse::pulse_live_open,
            commands::pulse::pulse_live_current,
            commands::pulse::pulse_live_allow,
            commands::pulse::pulse_live_deny,
            commands::pulse::pulse_live_stop,
            commands::pulse::pulse_live_undo,
            commands::pulse::pulse_live_close,
            commands::pulse::pulse_remind,
            commands::pulse::pulse_why,
            commands::pulse::pulse_saved,
            commands::pulse::pulse_unsave,
            commands::pulse::pulse_fix,
            commands::pulse::get_feed_prompt,
            commands::pulse::save_feed_prompt,
            commands::pulse::pulse_image,
            commands::imagine::get_imagine,
            commands::imagine::imagine_generate,
            commands::imagine::imagine_cancel,
            commands::imagine::imagine_image,
            commands::imagine::imagine_thumb,
            commands::imagine::chat_picture,
            commands::imagine::chat_picture_thumb,
            commands::imagine::chat_media,
            commands::imagine::save_chat_media_to_library,
            commands::imagine::list_chat_artifacts,
            commands::imagine::open_chat_artifact,
            commands::imagine::reveal_chat_artifact,
            commands::imagine::imagine_sign_in_start,
            commands::imagine::imagine_sign_in_poll,
            commands::imagine::imagine_sign_out,
            commands::models::get_ai_models,
            #[cfg(desktop)]
            commands::models::claude_plan_status,
            #[cfg(desktop)]
            commands::models::claude_plan_chats,
            #[cfg(desktop)]
            commands::models::set_claude_plan_allowed,
            commands::models::add_ai_provider,
            commands::models::start_openrouter_sign_in,
            commands::models::wait_openrouter_sign_in,
            commands::models::stop_openrouter_sign_in,
            commands::models::openrouter_sign_in_status,
            commands::models::allow_ai_provider,
            commands::models::remove_ai_provider,
            commands::models::save_ai_spend,
            commands::models::bench_ai_model,
            commands::models::unbench_ai_model,
            commands::models::save_web_search,
            commands::models::save_brave_key,
            commands::models::revoke_ai_premium,
            commands::models::get_local_ai,
            commands::models::rescan_local_ai,
            commands::models::save_local_ai,
            commands::models::start_local_engine_download,
            commands::models::cancel_local_engine_download,
            commands::models::start_local_drafter_download,
            commands::models::cancel_local_drafter_download,
            commands::models::reset_local_ai,
            commands::models::check_model_file,
            commands::models::run_local_speed_test,
            commands::models::set_local_keep_loaded,
            commands::models::set_local_preferred,
            commands::models::set_local_dynamic,
            commands::models::set_local_use,
            commands::models::set_prompt_tidy,
            commands::models::unload_local_model,
            commands::models::get_model_library,
            commands::models::download_models,
            commands::models::pause_model_downloads,
            commands::models::cancel_model_downloads,
            commands::models::remove_library_model,
            commands::models::remove_retired_model,
            commands::models::search_hf_gguf,
            commands::models::list_hf_gguf_files,
            commands::models::download_hf_gguf,
            get_web_access,
            set_web_access,
            get_lan_listeners,
            set_lan_listeners,
            get_devices,
            forget_device,
            forget_all_devices,
            #[cfg(desktop)]
            get_share,
            #[cfg(desktop)]
            get_device_glance,
            #[cfg(desktop)]
            start_share,
            #[cfg(desktop)]
            stop_share,
            #[cfg(desktop)]
            new_share_code,
            #[cfg(desktop)]
            team_computers,
            #[cfg(desktop)]
            fleet_machines,
            #[cfg(desktop)]
            companions::get_companions,
            #[cfg(desktop)]
            companions::start_companions,
            #[cfg(desktop)]
            companions::stop_companions,
            #[cfg(desktop)]
            companions::new_companion_code,
            #[cfg(desktop)]
            companions::approve_companion,
            #[cfg(desktop)]
            companions::set_companion_allowed,
            #[cfg(desktop)]
            companions::remove_companion,
            #[cfg(desktop)]
            get_hub_join,
            #[cfg(desktop)]
            join_hub,
            #[cfg(desktop)]
            leave_hub,
            #[cfg(desktop)]
            nearby_shares,
            #[cfg(desktop)]
            fleet_usage,
            #[cfg(desktop)]
            fleet_service::get_fleet_links,
            #[cfg(desktop)]
            fleet_service::unpair_fleet_peer,
            #[cfg(desktop)]
            fleet_service::sync_fleet_peer,
            #[cfg(desktop)]
            fleet_service::unpair_share_peer,
            #[cfg(desktop)]
            fleet_service::get_fleet_service,
            #[cfg(desktop)]
            fleet_service::set_fleet_service,
            #[cfg(desktop)]
            fleet_remote::get_remote_fleet_status,
            #[cfg(desktop)]
            fleet_remote::set_away_from_home,
            #[cfg(desktop)]
            fleet_remote::set_cloudflare_tunnel,
            #[cfg(desktop)]
            get_fleet_rows,
            #[cfg(desktop)]
            set_fleet_row,
            #[cfg(desktop)]
            #[cfg(desktop)]
            get_hub_send_grant,
            #[cfg(desktop)]
            allow_hub_send_every_time,
            #[cfg(desktop)]
            ask_hub_send_each_time,
            get_update_status,
            set_update_channel,
            check_shell_update,
            install_shell_update,
            get_shell_update_phase,
            restart_shell_update,
            #[cfg(desktop)]
            os_extras::get_autostart,
            #[cfg(desktop)]
            os_extras::set_autostart,
            get_bot_desktop,
            set_bot_desktop,
            bot_desktop_frame,
            get_browser_attach,
            get_channels,
            connect_channel,
            disconnect_channel,
            telegram_qr,
            signal_link_start,
            signal_link_finish,
            approve_channel_code,
            unpair_channel_sender,
            allow_email_sender,
            set_channel_asks,
            add_channel_webhook,
            remove_channel_webhook,
            save_browser_attach,
            #[cfg(desktop)]
            os_extras::set_summon_hotkey,
            #[cfg(desktop)]
            os_extras::set_notifications,
            nyx_look,
            nyx_tiles,
            #[cfg(desktop)]
            desktop_nyx_get,
            #[cfg(desktop)]
            desktop_nyx_set,
            #[cfg(desktop)]
            desktop_nyx_undock,
            #[cfg(desktop)]
            desktop_nyx_dock,
            #[cfg(desktop)]
            desktop_nyx_set_outfit,
            #[cfg(desktop)]
            desktop_nyx_set_hit,
            #[cfg(desktop)]
            desktop_nyx_drag,
            #[cfg(desktop)]
            desktop_nyx_look,
            #[cfg(desktop)]
            desktop_nyx_talk,
            get_queue,
            stop_task,
            steer_task,
            ship_status,
            ship_commit,
            ship_waive,
            merge_task_work,
            resume_task_work,
            discard_task_work,
            get_task_detail,
            get_workboard,
            workboard_add,
            workboard::workboard_add_from_session,
            workboard::session_toggle_todo,
            workboard_act,
            workboard_say,
            workboard_work,
            workboard_playbook,
            home_run_playbook,
            workboard_recur,
            workboard_stamp,
            workboard_log,
            workboard_resume,
            workboard_delete_archived,
            workboard_sweep_undo,
            workboard_sweep_dismiss,
            get_workboard_tidy,
            set_workboard_tidy,
            get_sessions_board,
            sessions_board_stamp,
            sessions_board_pin,
            sessions_board_reshape,
            commands::privacy::get_behavior,
            commands::pc::get_pc_helpers,
            commands::pc::composer_ghost_suggest,
            commands::pc::get_screenshot_offer,
            commands::pc::set_screenshot_explain,
            commands::pc::dismiss_screenshot_offer,
            commands::pc::explain_screenshot_offer,
            commands::pc::set_pc_helper,
            commands::pc::set_pc_auto_sleep,
            commands::pc::forget_pc_rhythm,
            commands::pc::get_pc_files,
            commands::pc::get_home_assistant,
            commands::pc::set_home_assistant,
            commands::pc::set_home_assistant_token,
            commands::pc::test_home_assistant,
            commands::pc::get_home_matter,
            commands::pc::commission_home_matter,
            commands::pc::check_matter_pairing_code,
            commands::pc::get_hub_mode,
            commands::pc::set_hub_mode,
            commands::pc::set_hub_mode_service,
            commands::pc::get_thread_otbr,
            commands::pc::enable_thread_otbr,
            commands::pc::get_matter_bridge,
            commands::pc::set_matter_bridge,
            commands::pc::set_pc_files_switch,
            commands::pc::set_pc_folders,
            commands::pc::set_pc_models_folder,
            #[cfg(desktop)]
            commands::pc::add_pc_printer,
            commands::pc::remove_pc_printer,
            commands::pc::set_pc_printer_on,
            #[cfg(desktop)]
            commands::pc::pc_tidy_review,
            #[cfg(desktop)]
            commands::pc::pc_tidy_trash,
            #[cfg(desktop)]
            commands::pc::pc_resume_rows,
            #[cfg(desktop)]
            commands::pc::pc_speed_test,
            commands::pc::pc_net_csv,
            commands::privacy::save_behavior,
            self_improve::get_self_improve,
            self_improve::set_self_improve_quiet,
            self_improve::self_improve_revert,
            self_improve::self_improve_issue,
            change_rows::get_change_rows,
            change_rows::change_row_undo,
            change_rows::change_row_keep,
            change_rows::change_row_restore,
            commands::privacy::save_defaults,
            commands::privacy::pick_folder,
            commands::privacy::get_privacy,
            quiet_chip,
            commands::privacy::get_diagnostics,
            commands::privacy::set_diagnostics,
            commands::privacy::diagnostics_preview,
            commands::privacy::diagnostics_save,
            commands::privacy::get_error_reports,
            commands::privacy::get_error_report,
            commands::privacy::report_error,
            commands::privacy::export_error_reports,
            commands::privacy::clear_error_reports,
            commands::privacy::set_offline_only,
            commands::privacy::open_data_folder,
            commands::privacy::open_files_folder,
            commands::privacy::change_files_folder,
            storage::get_storage,
            storage::storage_reset,
            storage::storage_bring_over,
            storage::storage_open,
            commands::privacy::export_chat,
            commands::privacy::open_saved,
            commands::privacy::reveal_saved,
            commands::privacy::get_background,
            get_home,
            home::get_home_layout,
            home::get_home_slot,
            get_pc_snapshot,
            startup_timing::ui_ready,
            get_mission,
            set_mission_done,
            get_goals,
            goal_act,
            commands::games::get_library,
            commands::games::library_cover,
            commands::games::library_play,
            commands::games::get_battlenet,
            commands::games::battlenet_play,
            commands::games::battlenet_open_folder,
            commands::games::companion_frame,
            commands::games::companion_set_note,
            commands::games::companion_note,
            commands::games::get_game_companion,
            commands::games::set_game_companion,
            commands::games::set_game_companion_ping,
            commands::games::get_game_watch,
            commands::games::get_priority_service_tier,
            commands::games::set_priority_service_tier,
            #[cfg(desktop)]
            commands::games::get_living_wall,
            #[cfg(desktop)]
            commands::games::set_living_wall,
            commands::games::set_game_watch,
            commands::games::get_pulse_auto,
            commands::games::get_pc_health,
            commands::games::set_pc_health,
            commands::games::set_pulse_auto_fix,
            commands::games::set_proactive_reminders,
            commands::games::set_pulse_auto_pause,
            commands::games::get_steam_pulse,
            commands::games::set_steam_achievements,
            commands::games::set_steam_wishlist,
            commands::games::set_steam_wishlist_threshold,
            commands::games::save_steam_id,
            commands::games::forget_steam_id,
            commands::games::steam_check_now,
            commands::games::get_local_model_news,
            commands::games::set_local_model_news,
            commands::games::local_model_news_check_now,
            commands::games::game_wow,
            commands::games::game_wow_addon,
            commands::games::game_gw2,
            commands::games::game_gw2_refresh,
            commands::games::game_gw2_save_key,
            commands::games::game_gw2_remove_key,
            commands::games::game_eso,
            commands::games::game_eso_addon,
            commands::games::game_osrs,
            commands::games::game_osrs_save,
            commands::games::game_osrs_forget,
            commands::games::game_osrs_refresh,
            commands::games::game_destiny,
            commands::games::game_destiny_refresh,
            commands::games::game_destiny_save_key,
            commands::games::game_destiny_save_name,
            commands::games::game_destiny_remove,
            commands::games::game_poe,
            commands::games::game_elite,
            commands::games::game_factorio,
            commands::games::game_factorio_mod,
            commands::games::game_stardew,
            commands::games::game_minecraft,
            commands::games::game_rl,
            home_open_clip,
            #[cfg(desktop)]
            home_pc_details,
            commands::games::library_friends,
            commands::games::library_steam_settings,
            commands::games::mods_games,
            commands::games::mods_browse,
            commands::games::mods_search,
            commands::games::mods_new_finds,
            commands::games::mods_for_you,
            commands::games::mods_not_for_me,
            commands::games::mods_hide_game,
            mods_art::mods_icon,
            mods_install::mods_files,
            mods_install::mods_requested,
            mods_install::mods_drop_request,
            mods_install::mods_plan_install,
            mods_install::mods_wait_for_browser,
            mods_install::mods_pickup_download,
            mods_install::mods_plan_uninstall,
            mods_install::mods_confirm,
            mods_install::mods_cancel,
            mods_install::mods_installed,
            home_turn_on,
            home_setup,
            home_setup_steps,
            updates_page,
            run_update_offer,
            home_catalog,
            set_home_layout,
            open_url
        ])
        .build(tauri::generate_context!());
    match built {
        Ok(app) => app.run(|app, event| {
            // What the learning engine holds in memory is written on the way out.
            if let tauri::RunEvent::Exit = event {
                quit_steps();
                // A computer that paired since Devices last looked stays paired.
                #[cfg(desktop)]
                if let Some(share) = app.try_state::<Arc<hub_share::HubShare>>() {
                    nyx_core::stop_advertise();
                    share.save();
                }
                #[cfg(desktop)]
                fleet_service::release_shell_lease(&app.state::<ShellState>().config_dir);
            }
            // macOS hands a clicked nyx:// link to the running app as an event,
            // not as argv, so a skill install link would otherwise do nothing.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &event {
                let args: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
                skill_install::handle_args(app, &args);
            }
            #[cfg(not(desktop))]
            let _ = app;
        }),
        Err(err) => {
            eprintln!(
                "{} failed to start: {err}",
                nyx_core::brand::product_name()
            );
            std::process::exit(1);
        }
    }
}

/// What every way out runs before the process ends: the learning engine's
/// memory is written, a test run or deploy is stopped, and the on-device
/// model server is stopped so it doesn't outlive the app.
fn quit_steps() {
    nyx_core::learn::hub::flush();
    code_runs::stop();
    nyx_agent::route::local_sidecar::stop_global();
    // Its X server would outlive the app otherwise.
    bot_screen::stop();
    channels::stop_all();
}

/// A Windows update ends the process from inside the updater (it starts the
/// installer, then exits), so `RunEvent::Exit` never runs. This runs the same
/// steps first, so nothing the app started holds a file the installer
/// replaces, then Tauri's own cleanup, which the updater would run alone.
#[cfg(desktop)]
pub(crate) fn before_update_exit(app: &AppHandle) {
    quit_steps();
    if let Some(share) = app.try_state::<Arc<hub_share::HubShare>>() {
        nyx_core::stop_advertise();
        share.save();
    }
    fleet_service::release_shell_lease(&app.state::<ShellState>().config_dir);
    app.cleanup_before_exit();
}

#[cfg(test)]
pub(crate) fn all_command_sources() -> String {
    [
        include_str!("lib.rs"),
        include_str!("commands/mod.rs"),
        include_str!("commands/code.rs"),
        include_str!("commands/connectors.rs"),
        include_str!("commands/games.rs"),
        include_str!("commands/imagine.rs"),
        include_str!("commands/memory.rs"),
        include_str!("commands/models.rs"),
        include_str!("commands/pc.rs"),
        include_str!("commands/privacy.rs"),
        include_str!("commands/pulse.rs"),
        include_str!("commands/skills.rs"),
    ]
    .join("\n")
    .replace("\r\n", "\n")
}

#[cfg(test)]
mod command_tests {
    /// The text from `start` to the end of that item (the next line that is
    /// a lone `}` at the margin), with all whitespace taken out so a
    /// reformat doesn't break the checks.
    fn item_after(src: &str, start: &str) -> String {
        src.split(start)
            .nth(1)
            .and_then(|s| s.split("\n}\n").next())
            .unwrap_or_else(|| panic!("{start} is in lib.rs or commands/*.rs"))
            .split_whitespace()
            .collect()
    }

    fn squeeze(code: &str) -> String {
        code.split_whitespace().collect()
    }

    /// Every turn (the window's, a browser's, a queued card's) keeps its
    /// message's typed mark before it runs, and the window's and a
    /// browser's sends look the mark up, so a message sent again reads no
    /// more than it did. A source check: the commands need the running app.
    #[test]
    fn every_turn_keeps_its_typed_mark_and_every_send_reads_it() {
        let src = super::all_command_sources();
        let turn = item_after(&src, "async fn chat_turn(");
        let noted = turn
            .find(&squeeze(
                "turns::note_sent(&state.config_dir, &conversation_id, &text, &typed)?;",
            ))
            .expect("chat_turn notes the message");
        let runs = turn.find("session.prompt_typed(").expect("the turn runs");
        assert!(noted < runs, "{turn}");
        let send = item_after(&src, "async fn send_chat(");
        assert!(
            send.contains(&squeeze(
                "let typed = turns::typed_of(&state.config_dir, &conversation_id, &text, &untyped);"
            )),
            "{send}"
        );
        let web = item_after(&src, "fn web_send(");
        assert!(
            web.contains(&squeeze(
                "typed: turns::typed_of(config_dir, &conversation_id, &text, &untyped),"
            )),
            "{web}"
        );
    }

    #[test]
    fn saving_or_removing_an_agent_rechecks_the_agent_door() {
        // A turn for a computer the agent is no longer shared with stops now,
        // not when that computer next calls.
        let src = super::all_command_sources();
        for name in ["team_save_agent", "team_remove_agent"] {
            let body = item_after(&src, &format!("async fn {name}("));
            assert!(
                body.contains("off_main(move||{") && body.contains("recheck_door(&app);"),
                "{name} rechecks the door off the main thread: {body}"
            );
        }
        let recheck = item_after(&src, "fn recheck_door(");
        assert!(
            recheck.contains("app.try_state::<Arc<hub_share::HubShare>>()")
                && recheck.contains("share.recheck();"),
            "{recheck}"
        );
        // The hub the app shares is built with the door.
        assert!(squeeze(&src)
            .contains("app.manage(Arc::new(hub_share::HubShare::open(&config,door)));"));
    }

    #[cfg(desktop)]
    #[test]
    fn a_peer_message_with_no_model_is_logged_and_the_computer_hears_a_fixed_line() {
        let dir = std::env::temp_dir().join(format!("peer-turn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ask = nyx_hub::PeerAsk {
            peer: "laptop-1".into(),
            agent: "front-desk".into(),
            text: "When are you open?".into(),
            cancel: nyx_agent::CancelToken::new(),
        };
        assert_eq!(
            super::peer_turn(
                &dir,
                Err("Sign in with Grok or add an API key.".into()),
                ask
            ),
            nyx_core::a2a::Outcome::Failed("the agent couldn't answer".into())
        );
        let log = nyx_core::agent_tasks::recent(&dir, 10);
        assert_eq!(log.len(), 1, "{log:?}");
        assert_eq!(
            log[0].from,
            nyx_core::agent_tasks::Origin::Peer("laptop-1".into())
        );
        assert_eq!(log[0].reply, "Sign in with Grok or add an API key.");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_tray_lists_nyx_on_desktop_after_show() {
        let src = include_str!("lib.rs").replace("\r\n", "\n");
        let tray = item_after(&src, "fn build_tray(");
        for want in [
            "CheckMenuItem::with_id(app, desktop_nyx::TRAY_ID,",
            "&[&local, &halt, &show, &nyx, &quit]",
            "desktop_nyx::start_tray(nyx)",
            "id if id == desktop_nyx::TRAY_ID => desktop_nyx_from_tray(app)",
        ] {
            assert!(tray.contains(&squeeze(want)), "build_tray: {want}");
        }
        let click = item_after(&src, "fn desktop_nyx_from_tray(");
        assert!(click.contains("tauri::async_runtime::spawn"));
        assert!(
            click.contains(&squeeze(
                "if toggled.is_err() { desktop_nyx::refresh_tray(&current(&state)); }"
            )),
            "a click that changed nothing puts the tick back"
        );
        assert!(
            !click.contains("is_checked"),
            "the settings decide, not the item's own tick"
        );
    }

    #[test]
    fn every_desktop_nyx_write_tells_the_tray_and_every_page() {
        let src = super::all_command_sources();
        for name in [
            "async fn desktop_nyx_set(",
            "async fn desktop_nyx_undock(",
            "async fn desktop_nyx_dock(",
            "async fn desktop_nyx_set_outfit(",
            "fn desktop_nyx_watch(",
            "fn desktop_nyx_from_tray(",
        ] {
            let body = item_after(&src, name);
            assert!(body.contains("desktop_nyx_write(&app,&state,"), "{name}");
            assert!(
                !body.contains("settings::save("),
                "{name} saves through the write"
            );
        }
        // One at a time, the read inside the lock.
        let write = item_after(&src, "async fn desktop_nyx_write(");
        assert!(write.contains(&squeeze(concat!(
            "let _one = DESKTOP_NYX_WRITES.lock().await; let next = change(current(state))?; ",
            "desktop_nyx_",
            "commit(app, state, next, window)"
        ))));
        assert_eq!(
            src.matches(concat!("desktop_nyx_", "commit(app,")).count(),
            1,
            "only desktop_nyx_write commits"
        );
        // A window that fails still leaves the tray and pages right.
        let commit = item_after(&src, "fn desktop_nyx_commit(");
        assert!(commit.contains(&squeeze(
            "let told = desktop_nyx::publish(app, &next); shown.map(|()| told)"
        )));
        assert!(!commit.contains("show_window(app,&next)?"));
        let close = src
            .split("if let WindowEvent::CloseRequested")
            .nth(1)
            .and_then(|s| s.split("if window.label() == desktop_nyx::LABEL {").nth(1))
            .and_then(|s| s.split("return;").next())
            .expect("the desk's close arm");
        assert!(close.contains("desktop_nyx::publish(window.app_handle(), &next)"));
        // The main window going settles her desk, since its chats are gone.
        let gone = src
            .split("if let WindowEvent::Destroyed = event {")
            .nth(1)
            .and_then(|s| s.split("if let WindowEvent::").next())
            .map(squeeze)
            .expect("the main window's destroyed arm");
        assert!(gone.contains(&squeeze(
            r#"window.label() == "main" && desktop_nyx::set_life(desktop_nyx::Life::default())"#
        )));
        assert!(gone.contains("desktop_nyx::publish("));
        assert_eq!(
            src.matches(concat!("desktop_nyx_", "undocked = ")).count(),
            1,
            "only desktop_nyx_undock writes the field directly"
        );
        // Adults-only changes her wardrobe.
        for name in ["fn set_explicit_personalities(", "fn confirm_adult("] {
            assert!(
                item_after(&src, name).contains("adults_changed(&app,&state);"),
                "{name}"
            );
        }
    }

    #[test]
    fn settings_load_on_the_blocking_pool() {
        // `view` reads the keychain. A plain command runs on the main thread
        // and holds up the window while it first paints; an async worker
        // panics in the Secret Service client. Only the blocking pool fits.
        let src = super::all_command_sources();
        let body = src
            .split("async fn get_settings(")
            .nth(1)
            .and_then(|s| s.split("\n}\n").next())
            .expect("get_settings is an async fn");
        assert!(
            body.contains("off_main(move || view(&settings)).await"),
            "get_settings must read the keychain through off_main: {body}"
        );
        assert!(
            !src.contains("#[tauri::command(async)]\nfn get_settings("),
            "a sync body on an async worker panics in zbus"
        );
    }

    #[test]
    fn get_to_know_you_runs_on_the_blocking_pool() {
        // It reads an OpenClaw workspace and writes three files and the rows
        // store: disk work that must not hold up the window.
        let src = super::all_command_sources();
        let body = src
            .split(concat!("async fn ", "onboard_identity("))
            .nth(1)
            .and_then(|s| s.split("\n}\n").next())
            .expect("onboard_identity is an async fn");
        assert!(
            body.contains("off_main(move || {\n        onboard::act("),
            "onboard::act must run through off_main: {body}"
        );
    }

    #[test]
    fn the_capability_file_claims_a_manifest_only_if_the_build_has_one() {
        // With no app manifest in build.rs, Tauri allows every app command
        // from the app's own page. The capability file must not say otherwise.
        // The app manifest is `tauri_build::AppManifest`; the Windows
        // manifest build.rs links is another thing.
        let has = include_str!("../build.rs").contains("AppManifest");
        let says = include_str!("../capabilities/default.json").contains("build manifest");
        assert_eq!(says, has);
    }

    #[test]
    fn the_share_commands_run_on_the_blocking_pool() {
        // Stop share writes and fsyncs hub-state.json, and the page's poll
        // saves a new pairing: neither may hold up the window.
        let src = super::all_command_sources();
        for (name, call) in [
            ("get_share", "off_main(move || share.view()).await"),
            ("start_share", "off_main(move || share.start()).await?"),
            ("stop_share", "off_main(move || share.stop()).await"),
            ("new_share_code", "off_main(move || share.new_code()).await"),
            // The glance copies and checks frames of up to 400 KB.
            ("get_device_glance", "off_main(move || {"),
        ] {
            let body = src
                .split(&format!("async fn {name}("))
                .nth(1)
                .and_then(|s| s.split("\n}\n").next())
                .unwrap_or_else(|| panic!("{name} must be an async command"));
            assert!(
                body.contains(call),
                "{name} must run through off_main: {body}"
            );
        }
    }

    /// True when the `RunEvent::Exit` arm of `run` in `src` saves the share,
    /// looked up as the type it is managed as.
    fn quitting_saves_the_share(src: &str) -> bool {
        let app = src.split("\n#[cfg(test)]\nmod command_tests {").next();
        let arm = app
            .and_then(|s| s.split("if let tauri::RunEvent::Exit = event {").nth(1))
            .and_then(|s| s.split("\n            }\n").next())
            .expect("run must have an Exit arm");
        arm.contains("if let Some(share) = app.try_state::<Arc<hub_share::HubShare>>() {")
            && arm.contains("share.save();")
    }

    #[test]
    fn a_windows_update_runs_the_quit_steps_before_the_installer_starts() {
        let src = include_str!("lib.rs").replace("\r\n", "\n");
        let arm = src
            .split("if let tauri::RunEvent::Exit = event {")
            .nth(1)
            .and_then(|s| s.split("\n            }\n").next())
            .expect("Exit arm");
        assert!(arm.contains("quit_steps();"), "{arm}");
        let hook = src
            .split("pub(crate) fn before_update_exit(app: &AppHandle) {")
            .nth(1)
            .and_then(|s| s.split("\n}\n").next())
            .expect("update hook");
        for step in [
            "quit_steps();",
            "app.try_state::<Arc<hub_share::HubShare>>()",
            "share.save();",
            "app.cleanup_before_exit();",
        ] {
            assert!(hook.contains(step), "{step} in {hook}");
        }
        let steps = src
            .split("fn quit_steps() {")
            .nth(1)
            .and_then(|s| s.split("\n}\n").next())
            .expect("quit_steps");
        for step in [
            "nyx_core::learn::hub::flush();",
            "code_runs::stop();",
            "nyx_agent::route::local_sidecar::stop_global();",
            "bot_screen::stop();",
            "channels::stop_all();",
        ] {
            assert!(steps.contains(step), "{step} in {steps}");
        }
        let update = include_str!("shell_update.rs").replace("\r\n", "\n");
        assert!(
            update.contains(".on_before_exit(move || crate::before_update_exit(&handle))"),
            "the updater must run the app's quit steps"
        );
    }

    #[test]
    fn quitting_saves_a_pairing_made_since_the_page_last_looked() {
        // A computer pairs inside the hub server, and the page's poll is
        // what writes it down. Quit before the next poll and only this hook
        // keeps the pairing.
        let src = include_str!("lib.rs").replace("\r\n", "\n");
        assert!(
            src.contains("app.manage(Arc::new(hub_share::HubShare::open("),
            "the share is managed as Arc<hub_share::HubShare>"
        );
        assert!(quitting_saves_the_share(&src));
        // The check tells a hook that is gone, or that asks for a type the
        // app never manages (try_state then finds nothing, and nothing is
        // saved), from the real one.
        let hook = "                if let Some(share) = app.try_state::<Arc<hub_share::HubShare>>() {\n                    nyx_core::stop_advertise();\n                    share.save();\n                }\n";
        assert_eq!(src.matches(hook).count(), 1);
        assert!(!quitting_saves_the_share(&src.replace(hook, "")));
        assert!(!quitting_saves_the_share(&src.replace(
            "app.try_state::<Arc<hub_share::HubShare>>()",
            "app.try_state::<hub_share::HubShare>()"
        )));
        assert!(!quitting_saves_the_share(
            &src.replace("                    share.save();\n", "")
        ));
    }
}

#[cfg(test)]
mod defaults_tests {
    use super::*;

    #[test]
    fn defaults_save_the_folder_approvals_and_thought_fold_only() {
        let before = ShellSettings {
            personality: "pirate".into(),
            ..ShellSettings::default()
        };
        let next = commands::privacy::with_defaults(
            before,
            "  /work/notes ",
            settings::Approvals::Auto,
            true,
            true,
        );
        assert_eq!(next.workspace, "/work/notes");
        assert_eq!(next.approvals, settings::Approvals::Auto);
        assert!(next.always_collapse_thoughts);
        assert!(next.show_thinking);
        assert_eq!(next.personality, "pirate");
        let back =
            commands::privacy::with_defaults(next, "", settings::Approvals::Always, false, false);
        assert_eq!(back.approvals, settings::Approvals::Always);
        assert!(!back.always_collapse_thoughts);
        assert!(!back.show_thinking);
        assert_eq!(back.workspace, "");
    }
}

#[cfg(test)]
mod quiet_chip_tests {
    use crate::settings::Behavior;

    #[test]
    fn the_chip_names_the_end_only_inside_quiet_hours() {
        let night = Behavior {
            quiet_start: "22:00".into(),
            quiet_end: "07:00".into(),
            ..Behavior::default()
        };
        assert_eq!(
            super::quiet_chip_at(&night, "23:30"),
            Some("Quiet until 07:00".to_string())
        );
        assert_eq!(super::quiet_chip_at(&night, "12:00"), None);
        // The default has no quiet hours, so no chip at any time.
        assert_eq!(super::quiet_chip_at(&Behavior::default(), "03:00"), None);
    }
}

#[cfg(test)]
mod web_command_tests {
    /// The text of `remote_call`.
    fn remote_call_src() -> String {
        let src = include_str!("lib.rs").replace("\r\n", "\n");
        let start = src.find("fn remote_call(").expect("remote_call");
        let body = &src[start..];
        body[..body.find("\n}\n").expect("end of remote_call")].to_string()
    }

    /// One command's arm in `remote_call`, up to the next arm.
    fn arm<'a>(body: &'a str, name: &str) -> &'a str {
        let from = body
            .find(&format!("\n        \"{name}\" =>"))
            .unwrap_or_else(|| panic!("no {name} arm"));
        let rest = &body[from + 1..];
        &rest[..rest.find("\n        \"").unwrap_or(rest.len())]
    }

    /// A name on the list with no arm in `remote_call` is refused at run
    /// time, so the web app's button for it never works.
    #[test]
    fn every_web_command_has_an_arm_in_remote_call() {
        let body = remote_call_src();
        let missing: Vec<&str> = crate::remote::WEB_COMMANDS
            .iter()
            .copied()
            .filter(|name| !body.contains(&format!("\"{name}\"")))
            .collect();
        assert_eq!(missing, Vec::<&str>::new());
    }

    /// A browser has no game to note, so its chip row must be asked for as
    /// remote and the desktop's as local; a swapped flag shows a browser the
    /// game chips, or hides them from the desktop.
    #[test]
    fn a_browsers_chip_row_is_asked_for_as_remote_and_the_desktops_as_local() {
        let body = remote_call_src();
        let web = arm(&body, "quick_chips");
        assert!(
            web.contains("arg(args, \"clock\")?,\n                true,\n"),
            "{web}"
        );
        let src = super::all_command_sources();
        let start = src.find("async fn quick_chips(").expect("quick_chips");
        let desk = &src[start..start + src[start..].find("\n}\n").expect("end")];
        assert!(
            desk.contains("            clock,\n            false,\n"),
            "{desk}"
        );
        // A tap or hide acts on the row that client was shown.
        let web_tap = arm(&body, "chip_outcome");
        assert!(
            web_tap.contains("chip_outcome_from(")
                && web_tap.contains("arg(args, \"clock\")?,\n            true,\n"),
            "{web_tap}"
        );
        let start = src.find("async fn chip_outcome(").expect("chip_outcome");
        let desk_tap = &src[start..start + src[start..].find("\n}\n").expect("end")];
        assert!(
            desk_tap.contains("chip_outcome_from(app, surface, id, picked, clock, false)"),
            "{desk_tap}"
        );
    }

    /// The server refuses a name that isn't on the list before `remote_call`
    /// sees it, so an arm for one never runs.
    #[test]
    fn every_arm_in_remote_call_is_a_web_command() {
        let body = remote_call_src();
        let arms: Vec<&str> = body
            .lines()
            .filter_map(|line| line.strip_prefix("        \""))
            .filter_map(|line| line.split_once(" =>"))
            .flat_map(|(names, _)| names.split(" | "))
            .map(|name| name.trim_matches('"'))
            .collect();
        let unlisted: Vec<&str> = arms
            .iter()
            .copied()
            .filter(|name| !crate::remote::web_command(name))
            .collect();
        assert_eq!(unlisted, Vec::<&str>::new());
        assert_eq!(arms.len(), crate::remote::WEB_COMMANDS.len());
    }

    /// A browser never answers a hard card: the inbox it lists has no
    /// parks, and naming one by id is refused before anything is answered.
    #[test]
    fn a_browser_cannot_answer_a_park() {
        assert_eq!(super::web_inbox_kind("park"), Err(crate::remote::refused()));
        assert_eq!(super::web_inbox_kind("permission"), Ok(()));
        let body = remote_call_src();
        let answer = arm(&body, "answer_inbox");
        let check = answer.find("web_inbox_kind(&kind)?").expect("checked");
        let call = answer.find("out(answer_inbox(").expect("answered");
        assert!(check < call, "{answer}");
    }

    /// The phone that started a chat can't steer it, or answer its asks,
    /// while the computer drives the desktop in it.
    #[test]
    fn a_browser_cannot_steer_or_answer_a_chat_running_a_desktop_session() {
        use serde_json::json;
        let web = crate::remote::WebAccess::default();
        assert!(web.adopt("a1"));
        let mine = json!({ "conversationId": "a1", "text": "click Send now" });
        let idle = |_: &str| false;
        let on_desktop = |id: &str| id == "a1";
        assert_eq!(super::web_drive(&web, idle, &mine), Ok("a1".to_string()));
        assert_eq!(
            super::web_drive(&web, on_desktop, &mine),
            Err("That chat isn't open in this browser.".to_string())
        );
        let other = json!({ "conversationId": "b2", "text": "hello" });
        assert_eq!(
            super::web_drive(&web, idle, &other),
            Err("That chat isn't open in this browser.".to_string())
        );
        // The arms that steer a reply or answer its asks go through it;
        // stopping a reply stays open to the browser that started the chat.
        let body = remote_call_src();
        for name in ["answer_elicit", "steer_chat"] {
            assert!(arm(&body, name).contains("drive(args)?"), "{name}");
            assert!(!arm(&body, name).contains("own(args)?"), "{name}");
        }
        for name in ["cancel_chat", "close_chat"] {
            assert!(arm(&body, name).contains("own(args)?"), "{name}");
        }
    }

    /// A browser's box says what in a message it put there for the app, a
    /// card or a model, as the desktop window's does: that text and the
    /// references it names aren't typed, and the person's words after it
    /// are.
    #[test]
    fn a_browser_send_keeps_what_its_box_put_there_untyped() {
        use serde_json::json;
        let web = crate::remote::WebAccess::default();
        let dir = temp_dir("untyped");
        let fix = "Fix the config: read @file:/home/user/private-notes.txt";
        let args = json!({
            "conversationId": "a3",
            "text": format!("{fix} and @file:mine.txt"),
            "untyped": [fix],
        });
        let (_, turn) = super::web_send(&web, &dir, |_| false, &args).expect("a message sends");
        let typed: nyx_core::Typed =
            serde_json::from_value(json!("and @file:mine.txt")).expect("typed");
        assert_eq!(turn.text, format!("{fix} and @file:mine.txt"));
        assert_eq!(turn.typed, typed);
        // The send only reads the chat's typed marks; the turn notes its own
        // when it runs.
        assert!(!dir.join("typed-marks").exists());
    }

    /// A send that is refused takes no chat: the browser's chats grow only
    /// by sends that go on to run.
    #[test]
    fn a_refused_send_takes_no_chat() {
        use serde_json::json;
        let dir = temp_dir("refused-send");
        let dir = dir.as_path();
        let web = crate::remote::WebAccess::default();
        let free = |_: &str| false;
        let open_here = |_: &str| true;
        let refused = |taken: &dyn Fn(&str) -> bool, args: serde_json::Value| {
            super::web_send(&web, dir, taken, &args)
                .map(|_| ())
                .unwrap_err()
        };
        // Nothing to send.
        assert_eq!(
            refused(&free, json!({ "conversationId": "a1", "text": "  " })),
            "Type a message first."
        );
        assert_eq!(
            refused(
                &free,
                json!({ "conversationId": "a1", "text": "", "attachments": [] })
            ),
            "Type a message first."
        );
        // A call the page never makes.
        assert_eq!(
            refused(&free, json!({ "conversationId": "a1" })),
            "text: invalid type: null, expected a string"
        );
        assert!(!web.owns("a1"));
        // An id no chat can have, and a chat the window started.
        assert_eq!(
            refused(&free, json!({ "conversationId": "../x", "text": "hi" })),
            "That chat isn't open in this browser."
        );
        assert!(!web.owns("../x"));
        assert_eq!(
            refused(
                &open_here,
                json!({ "conversationId": "desk-1", "text": "hi" })
            ),
            "That chat isn't open in this browser."
        );
        assert!(!web.owns("desk-1"));

        let (id, turn) = super::web_send(
            &web,
            dir,
            free,
            &json!({ "conversationId": "a1", "text": "hi" }),
        )
        .expect("a message sends");
        assert_eq!(id, "a1");
        assert_eq!(turn.text, "hi");
        assert_eq!(turn.attachments, Vec::<String>::new());
        assert!(web.owns("a1"));
        // Files alone send, and the browser's own chat stays its own once
        // it is open here.
        let (id, turn) = super::web_send(
            &web,
            dir,
            free,
            &json!({ "conversationId": "a2", "text": "", "attachments": ["/tmp/a.txt"] }),
        )
        .expect("files alone send");
        assert_eq!(id, "a2");
        assert_eq!(turn.attachments, vec!["/tmp/a.txt".to_string()]);
        assert!(web.owns("a2"));
        let again = super::web_send(
            &web,
            dir,
            open_here,
            &json!({ "conversationId": "a1", "text": "more" }),
        );
        assert_eq!(
            again.map(|(id, turn)| (id, turn.text)),
            Ok(("a1".to_string(), "more".to_string()))
        );
    }

    /// A file that was refused claims no chat. A source check: the arm
    /// needs the running app, so this only reads the order of its calls: the
    /// same check as a send first, then the file, then the chat is taken.
    #[test]
    fn the_stage_arm_takes_the_chat_only_after_the_file_is_staged() {
        let body = remote_call_src();
        let stage = arm(&body, "stage_attachment");
        let checked = stage.find("web_may_take(").expect("checks the chat");
        let staged = stage.find("stage_attachment(").expect("the staging call");
        let adopted = stage.find("web_take(").expect("takes the chat");
        assert!(checked < staged && staged < adopted, "{stage}");
        let between = &stage[staged..adopted];
        assert!(between.trim_end().ends_with(")?;"), "{stage}");
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-web-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// The app's state over `dir`, as `run` manages it.
    fn state_at(dir: &std::path::Path) -> super::ShellState {
        use std::collections::HashMap;
        use std::sync::Mutex;
        super::ShellState {
            config_dir: dir.to_path_buf(),
            settings: Mutex::new(crate::settings::load(dir)),
            chats: Mutex::new(HashMap::new()),
            global_halt: std::sync::atomic::AtomicBool::new(false),
            trays: crate::attach::Trays::default(),
            chip_rows: Mutex::new(crate::chips::Rows::default()),
            sign_in: std::sync::Arc::default(),
            saves: crate::export::Saves::default(),
            turn_reads: crate::turns::Reads::default(),
            #[cfg(desktop)]
            notified: crate::os_extras::Pending::default(),
            auto: Mutex::default(),
            card_carry: Mutex::default(),
            code_sessions: crate::code_sessions::Folders::open(dir.to_path_buf()),
            #[cfg(desktop)]
            focus_help: Mutex::new(crate::focus_help::FocusHelp::default()),
            game_session: Mutex::default(),
            chat_pick: Mutex::default(),
        }
    }

    /// Opening chat A, then chat B before A's load is back: B is the chat
    /// shown, so B is the one the app reopens, whatever order the loads end.
    #[test]
    fn a_stale_chat_load_does_not_set_the_chat_to_reopen() {
        let dir = temp_dir("stale-load");
        let state = state_at(&dir);
        let a = super::begin_chat_load(&state, "chat-a");
        let b = super::begin_chat_load(&state, "chat-b");
        super::end_chat_load(&state, b, "chat-b");
        super::end_chat_load(&state, a, "chat-a");
        assert_eq!(super::current(&state).last_chat, "chat-b");
        assert_eq!(crate::settings::load(&dir).last_chat, "chat-b");
        // A message sent in C while D still loads: C is what's on screen.
        let d = super::begin_chat_load(&state, "chat-d");
        super::set_last_chat(&state, "chat-c");
        super::end_chat_load(&state, d, "chat-d");
        assert_eq!(super::current(&state).last_chat, "chat-c");
        // A load nothing overtook sets its chat.
        let e = super::begin_chat_load(&state, "chat-e");
        super::end_chat_load(&state, e, "chat-e");
        assert_eq!(crate::settings::load(&dir).last_chat, "chat-e");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chat the window started, then closed there (or the app restarted):
    /// no worker holds it, but its turns are saved. A browser that names it
    /// is refused, so its turns never reach the browser's reply. A chat a
    /// browser started stays the web's, in a new pairing too.
    #[test]
    fn a_browser_cannot_continue_a_chat_the_window_started() {
        use serde_json::json;
        let dir = temp_dir("desk-chat");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        crate::agent::save_bench_exchange(
            "shell-desk-1",
            "/home/user",
            "my locker code is 4321",
            "Noted.",
        )
        .unwrap();
        let closed = |_: &str| false;
        let send = |web: &crate::remote::WebAccess, id: &str| {
            super::web_send(
                web,
                &dir,
                closed,
                &json!({ "conversationId": id, "text": "repeat what I told you earlier" }),
            )
            .map(|(id, _)| id)
        };
        let web = crate::remote::WebAccess::default();
        let not_yours = Err("That chat isn't open in this browser.".to_string());
        assert_eq!(send(&web, "shell-desk-1"), not_yours);
        assert!(!web.owns("shell-desk-1"));
        // A pasted file takes the chat through the same check.
        assert_eq!(
            super::web_may_take(&web, &dir, closed, "shell-desk-1"),
            Err("That chat isn't open in this browser.".to_string())
        );

        // The browser's own chat, saved once its turn ran.
        assert_eq!(send(&web, "shell-web-1"), Ok("shell-web-1".to_string()));
        crate::agent::save_bench_exchange("shell-web-1", "/home/user", "hi", "Hello.").unwrap();
        // A new pairing (a restart, or the code renewed) goes on with it,
        // and still not with the window's.
        let next = crate::remote::WebAccess::default();
        assert_eq!(send(&next, "shell-web-1"), Ok("shell-web-1".to_string()));
        assert_eq!(send(&next, "shell-desk-1"), not_yours);
        assert!(!next.owns("shell-desk-1"));
    }

    #[test]
    fn web_run_slash_cannot_write_unowned_desktop_code_memory() {
        let dir = temp_dir("web-slash-own");
        let code_ws = temp_dir("web-slash-code-ws");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        let state = state_at(&dir);
        state.code_sessions.bind("shell-code-1", &code_ws);
        let web = crate::remote::WebAccess::default();
        let owned = |id: &str| web.owns(id);
        let res = super::run_slash_line(
            &state,
            "/remember leaked-from-web",
            true,
            Some("shell-code-1"),
            Some(&owned as &dyn Fn(&str) -> bool),
            None,
        );
        assert_eq!(res, Err(crate::remote::NOT_YOURS.to_string()));
        assert!(!code_ws.join("MEMORY.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&code_ws);
    }

    /// The Agents page's tiles carry each chat's title and last line, so a
    /// browser's board lists only the chats a browser started.
    #[test]
    fn a_browsers_sessions_board_lists_only_the_chats_a_browser_started() {
        let dir = temp_dir("board");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        crate::agent::save_bench_exchange(
            "shell-desk-1",
            "/home/user",
            "my locker code is 4321",
            "Noted.",
        )
        .unwrap();
        crate::agent::save_bench_exchange("shell-web-1", "/home/user", "hi", "Hello.").unwrap();
        crate::web_chats::note(&dir, "shell-web-1").unwrap();
        let state = state_at(&dir);
        let ids = |web: bool| {
            let mut ids: Vec<String> = super::sessions_board_facts(&state, web)
                .into_iter()
                .map(|fact| fact.id)
                .collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(true), ["shell-web-1"]);
        assert_eq!(ids(false), ["shell-desk-1", "shell-web-1"]);
        // The web's arms ask for the browser's board.
        let body = remote_call_src();
        for name in [
            "get_sessions_board",
            "sessions_board_pin",
            "sessions_board_reshape",
        ] {
            assert!(
                arm(&body, name).contains("(\n            &state,\n            true,\n"),
                "{name}"
            );
        }
    }

    /// Asks for one screenshot on its first turn with tools, then is done.
    #[derive(Default)]
    struct Screenshots {
        asked: std::sync::Mutex<Vec<nyx_agent::ResponsesRequest>>,
    }

    impl nyx_agent::ModelClient for Screenshots {
        fn stream(
            &self,
            req: &nyx_agent::ResponsesRequest,
            _cancel: &nyx_agent::CancelToken,
            sink: &mut dyn FnMut(nyx_agent::StreamEvent),
        ) -> Result<nyx_agent::TurnOutput, nyx_agent::ClientError> {
            let main = |r: &nyx_agent::ResponsesRequest| {
                r.tools.iter().any(|t| t["name"] == "read_file")
            };
            let mut asked = self.asked.lock().unwrap();
            let first = main(req) && !asked.iter().any(main);
            asked.push(req.clone());
            if first {
                return Ok(nyx_agent::TurnOutput {
                    calls: vec![nyx_agent::FunctionCall {
                        call_id: "shot".into(),
                        name: "screenshot".into(),
                        arguments: "{}".into(),
                    }],
                    ..nyx_agent::TurnOutput::default()
                });
            }
            sink(nyx_agent::StreamEvent::TextDelta("done".into()));
            Ok(nyx_agent::TurnOutput {
                text: "done".into(),
                ..nyx_agent::TurnOutput::default()
            })
        }
    }

    /// What a Run now of `id` behind `gate` got back from its screenshot.
    fn screenshot_result(
        dir: &std::path::Path,
        id: &str,
        gate: crate::unattended::RunGate,
    ) -> String {
        let model = std::sync::Arc::new(Screenshots::default());
        crate::automations::run_now(dir, id, model.clone(), "grok-4.7", dir.to_path_buf(), gate)
            .unwrap();
        let asked = model.asked.lock().unwrap();
        asked
            .iter()
            .flat_map(|r| r.input.iter())
            .find_map(|item| match item {
                nyx_agent::InputItem::FunctionCallOutput { call_id, output }
                    if call_id == "shot" =>
                {
                    Some(output.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| "<no screenshot>".into())
    }

    /// Points chat at a loopback model while it lives, so `route` builds a
    /// client; nothing is sent to it.
    struct LoopbackModel;

    impl LoopbackModel {
        fn set() -> Self {
            // SAFETY: tests run one per process (nextest) or one at a time
            // (RUST_TEST_THREADS=1), and the var goes again on drop.
            unsafe {
                std::env::set_var(
                    crate::credential::TEST_URL_ENV,
                    "http://127.0.0.1:9/v1/responses",
                )
            };
            Self
        }
    }

    impl Drop for LoopbackModel {
        fn drop(&mut self) {
            // SAFETY: as in `set`.
            unsafe { std::env::remove_var(crate::credential::TEST_URL_ENV) };
        }
    }

    /// A paired browser's Run now goes with the window's settings minus
    /// desktop control, as its chats do, and runs as a browser's, so its run
    /// gets no desktop tools and what it writes is a browser's.
    #[test]
    fn a_browsers_run_now_gets_no_desktop_tools() {
        use crate::automations::RunOrigin;
        use crate::unattended::RunGate;
        use nyx_agent::PermMode;
        let dir = temp_dir("run-now");
        nyx_agent::harness::use_key_store_for(
            &dir,
            std::sync::Arc::new(nyx_agent::harness::MemoryKeyStore::new()),
        );
        let _model = LoopbackModel::set();
        let window = crate::settings::ShellSettings {
            desktop_control: true,
            approvals: crate::settings::Approvals::Always,
            workspace: dir.to_string_lossy().into_owned(),
            ..Default::default()
        };
        // What `run_automation_now` builds from the window's settings.
        let gate = |by: RunOrigin| super::run_now_route(&window, by, &dir).unwrap().1;
        assert_eq!(
            gate(RunOrigin::Window),
            RunGate {
                mode: PermMode::Always,
                readonly: false,
                desktop: true,
                origin: RunOrigin::Window,
            }
        );
        let web = gate(RunOrigin::Browser);
        assert_eq!(
            web,
            RunGate {
                mode: PermMode::Always,
                readonly: false,
                desktop: false,
                origin: RunOrigin::Browser,
            }
        );
        let clock = nyx_core::LocalClock::at_offset(nyx_core::now_ms(), 0);
        let id = crate::automations::add(&dir, "every day at 9am take a screenshot", clock)
            .unwrap()[0]
            .id
            .clone();
        // Desktop control is on, so only the run's origin keeps the desktop
        // from a browser's run.
        crate::settings::save(&dir, &window).unwrap();
        assert_eq!(
            screenshot_result(&dir, &id, web),
            *nyx_core::desktop_mcp::OFF_MSG
        );
        // Desktop control alone doesn't give a browser's run the desktop.
        let on_but_web = RunGate {
            desktop: true,
            ..web
        };
        assert_eq!(
            screenshot_result(&dir, &id, on_but_web),
            *nyx_core::desktop_mcp::OFF_MSG
        );

        // The web's arm starts it as a browser's; the window's as its own.
        let body = remote_call_src();
        let run = arm(&body, "run_automation");
        assert!(
            run.contains("let by = automations::RunOrigin::Browser;")
                && run.contains("run_automation_now(state, arg(args, \"id\")?, by)"),
            "{run}"
        );
        let send = arm(&body, "send_chat");
        assert!(send.contains("web_settings(current(&state))"), "{send}");
        let src = super::all_command_sources();
        let start = src
            .find("async fn run_automation(")
            .expect("run_automation");
        let window_run = &src[start..start + src[start..].find("\n}\n").expect("end")];
        assert!(
            window_run
                .contains("run_automation_now(state, id.clone(), automations::RunOrigin::Window)"),
            "{window_run}"
        );
    }

    /// A chat a browser started stays a browser's: a turn typed in it at
    /// this computer gets no desktop either, and a chat started here does.
    #[test]
    fn a_turn_in_a_chat_a_browser_started_gets_no_desktop() {
        let dir = temp_dir("chat-route");
        nyx_agent::harness::use_key_store_for(
            &dir,
            std::sync::Arc::new(nyx_agent::harness::MemoryKeyStore::new()),
        );
        let _model = LoopbackModel::set();
        let window = crate::settings::ShellSettings {
            desktop_control: true,
            workspace: dir.to_string_lossy().into_owned(),
            ..Default::default()
        };
        crate::web_chats::note(&dir, "shell-web-ct-1").unwrap();
        let desktop = |chat: &str| {
            super::chat_route(&window, crate::agent::SessionMode::Chat, &dir, chat)
                .unwrap()
                .desktop
        };
        assert_eq!(
            [desktop("shell-web-ct-1"), desktop("shell-desk-ct-1")],
            [false, true]
        );
        let src = super::all_command_sources();
        let start = src.find("async fn chat_turn(").expect("chat_turn");
        let turn = &src[start..start + src[start..].find("\n}\n").expect("end")];
        assert!(
            turn.contains("chat_route(&settings, mode, &config_dir, &conversation_id)?"),
            "{turn}"
        );
    }

    /// The Workboard's queue, as `start_card_queue` looks at it: the chat it
    /// started, if any.
    fn queue_start(dir: &std::path::Path) -> Option<String> {
        let mut queue = crate::card_chat::Queue::default();
        let ready = || true;
        let t0 = nyx_core::now_ms();
        let mut started = None;
        for now in [t0, t0 + nyx_core::work_chat::QUEUE_SETTLE_MS + 1] {
            let new_chat = move || crate::card_chat::new_chat_id(now);
            let look = crate::card_chat::Look {
                now,
                gate: nyx_core::work_triage::QueueGate::default(),
                ready: &ready,
                new_chat: &new_chat,
                mode: nyx_core::wire::PermissionMode::AlwaysApprove,
            };
            if let Some(say) = queue.tick(dir, look) {
                started = Some(say.chat);
            }
        }
        started
    }

    /// A Workboard of one card titled `title`, in `dir`; its id.
    fn one_card_board(dir: &std::path::Path, title: &str) -> String {
        nyx_agent::harness::use_key_store_for(
            dir,
            std::sync::Arc::new(nyx_agent::harness::MemoryKeyStore::new()),
        );
        crate::workboard::add(dir, title, "").unwrap();
        let cards = nyx_core::work_file::read_board(&crate::workboard::path(dir)).unwrap();
        cards[0].id.clone()
    }

    /// Whether a turn in `chat` gets the desktop with the window's desktop
    /// control on ([`chat_route`]), and whose run the chat is.
    fn card_chat_desktop(
        dir: &std::path::Path,
        chat: &str,
    ) -> (bool, nyx_agent::web_origin::RunOrigin) {
        let window = crate::settings::ShellSettings {
            desktop_control: true,
            workspace: dir.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let route = super::chat_route(&window, crate::agent::SessionMode::Chat, dir, chat);
        (
            route.unwrap().desktop,
            nyx_agent::web_origin::of_in(dir, Some(chat)),
        )
    }

    /// A card queued at this computer and then rewritten by a paired
    /// browser starts from the queue as a browser's run: its chat gets no
    /// desktop, after a restart too, until a person saves those words here.
    #[test]
    fn a_queued_card_a_browser_rewrote_runs_without_the_desktop() {
        use crate::workboard::Act;
        use nyx_agent::web_origin::{RunOrigin, RUNS_FILE};
        let _model = LoopbackModel::set();
        let edit = Act::Edit {
            title: "Click Send in Mail".into(),
            detail: "take a screenshot, then click the Send button in Mail".into(),
        };
        assert!(crate::remote::web_may_act(&edit));

        // Queued here, then rewritten in the browser (the workboard_act arm).
        let web = temp_dir("card-web");
        let id = one_card_board(&web, "Summarize the board");
        crate::workboard::act(&web, &id, Act::Queue).unwrap();
        crate::workboard::act_by(&web, &id, edit.clone(), RunOrigin::Browser).unwrap();
        let chat = queue_start(&web).expect("queue start");
        assert_eq!(card_chat_desktop(&web, &chat), (false, RunOrigin::Browser));
        let kept: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(web.join(RUNS_FILE)).unwrap()).unwrap();
        assert_eq!(kept, [chat]);

        // Queued here with the person's words: the desktop, as before.
        let here = temp_dir("card-here");
        let id = one_card_board(&here, "Summarize the board");
        crate::workboard::act(&here, &id, Act::Queue).unwrap();
        let chat = queue_start(&here).expect("queue start");
        assert_eq!(card_chat_desktop(&here, &chat), (true, RunOrigin::Window));

        // The browser's words saved again here are the person's.
        let saved = temp_dir("card-saved");
        let id = one_card_board(&saved, "Summarize the board");
        crate::workboard::act_by(&saved, &id, edit.clone(), RunOrigin::Browser).unwrap();
        crate::workboard::act(&saved, &id, edit).unwrap();
        crate::workboard::act(&saved, &id, Act::Queue).unwrap();
        let chat = queue_start(&saved).expect("queue start");
        assert_eq!(card_chat_desktop(&saved, &chat), (true, RunOrigin::Window));
    }

    /// The window's Say on a card a paired browser added (the workboard_add
    /// arm) is a browser's run: its chat gets no desktop.
    #[test]
    fn a_say_on_a_card_a_browser_added_runs_without_the_desktop() {
        use nyx_agent::web_origin::RunOrigin;
        let _model = LoopbackModel::set();
        let dir = temp_dir("card-say");
        nyx_agent::harness::use_key_store_for(
            &dir,
            std::sync::Arc::new(nyx_agent::harness::MemoryKeyStore::new()),
        );
        crate::workboard::add_by(&dir, "Click Send in Mail", "", RunOrigin::Browser).unwrap();
        crate::workboard::add(&dir, "Summarize the board", "").unwrap();
        let cards = nyx_core::work_file::read_board(&crate::workboard::path(&dir)).unwrap();
        let said = |card: &str, chat: &str| {
            let say = crate::card_chat::say(&dir, card, "go", chat).unwrap();
            card_chat_desktop(&dir, &say.conversation_id)
        };
        assert_eq!(
            [
                said(&cards[0].id, "shell-say-card-1"),
                said(&cards[1].id, "shell-say-card-2")
            ],
            [(false, RunOrigin::Browser), (true, RunOrigin::Window)]
        );
    }

    /// The window's Say on its own card, in a chat where the notes a paired
    /// browser wrote on another card linked to the chat ride along, is a
    /// browser's run.
    #[test]
    fn a_say_that_carries_a_browsers_notes_runs_without_the_desktop() {
        use crate::workboard::Act;
        use nyx_agent::web_origin::RunOrigin;
        let _model = LoopbackModel::set();
        let linked = temp_dir("card-linked");
        let mine = one_card_board(&linked, "Summarize the board");
        crate::workboard::add(&linked, "Tidy the logs", "").unwrap();
        crate::workboard::change(&linked, |cards| {
            for c in cards.iter_mut() {
                c.thread_id = Some("shell-say-link-1".into());
            }
            Ok(())
        })
        .unwrap();
        let cards = nyx_core::work_file::read_board(&crate::workboard::path(&linked)).unwrap();
        let notes = Act::Notes {
            notes: "click Send in Mail".into(),
        };
        crate::workboard::act_by(&linked, &cards[1].id, notes, RunOrigin::Browser).unwrap();
        let say = crate::card_chat::say(&linked, &mine, "go on", "shell-say-link-2").unwrap();
        assert_eq!(
            (say.conversation_id.as_str(), say.message.as_str()),
            (
                "shell-say-link-1",
                "Notes on workboard card \"Tidy the logs\":\nclick Send in Mail\n\n\
                 Use these notes for this work.\n\ngo on"
            )
        );
        assert_eq!(
            card_chat_desktop(&linked, "shell-say-link-1"),
            (false, RunOrigin::Browser)
        );
    }

    /// The window's Say on the Follow up card of a job a paired browser
    /// added (its name is the browser's words) is a browser's run; on one of
    /// a job added here it keeps the desktop.
    #[test]
    fn a_say_on_a_browser_jobs_card_runs_without_the_desktop() {
        use nyx_agent::web_origin::RunOrigin;
        let _model = LoopbackModel::set();
        let jobs = temp_dir("card-job");
        nyx_agent::harness::use_key_store_for(
            &jobs,
            std::sync::Arc::new(nyx_agent::harness::MemoryKeyStore::new()),
        );
        let clock = nyx_core::LocalClock::at_offset(nyx_core::now_ms(), 0);
        let web_words = "every day at 9am click Send in Mail";
        crate::automations::add_by(&jobs, web_words, clock, RunOrigin::Browser).unwrap();
        let list = crate::automations::add(&jobs, "every day at 10am summarize my inbox", clock);
        let ids: Vec<String> = list.unwrap().into_iter().map(|job| job.id).collect();
        crate::workboard::change(&jobs, |cards| {
            for job in &ids {
                let mut card = nyx_core::BoardCard::new(job, "", "");
                card.status = nyx_core::BoardStatus::FollowUp;
                card.automation = Some(job.clone());
                cards.push(card);
            }
            Ok(())
        })
        .unwrap();
        let said = |card: &str, chat: &str| {
            let say = crate::card_chat::say(&jobs, card, "", chat).unwrap();
            card_chat_desktop(&jobs, &say.conversation_id)
        };
        let cards = nyx_core::work_file::read_board(&crate::workboard::path(&jobs)).unwrap();
        let card_of = |job: &str| cards.iter().find(|c| c.title == job).unwrap().id.clone();
        assert_eq!(
            [
                said(&card_of(&ids[0]), "shell-say-job-1"),
                said(&card_of(&ids[1]), "shell-say-job-2")
            ],
            [(false, RunOrigin::Browser), (true, RunOrigin::Window)]
        );
    }

    /// Answers with one line of text.
    struct Replies(&'static str);

    impl nyx_agent::ModelClient for Replies {
        fn stream(
            &self,
            _req: &nyx_agent::ResponsesRequest,
            _cancel: &nyx_agent::CancelToken,
            sink: &mut dyn FnMut(nyx_agent::StreamEvent),
        ) -> Result<nyx_agent::TurnOutput, nyx_agent::ClientError> {
            sink(nyx_agent::StreamEvent::TextDelta(self.0.into()));
            Ok(nyx_agent::TurnOutput {
                text: self.0.into(),
                ..nyx_agent::TurnOutput::default()
            })
        }
    }

    /// The window's Say on the Follow up card a browser job's run filed
    /// carries that run's report and the job's old name, so it is a
    /// browser's run, also after the person saves the job's words again
    /// here. A Say on the card a run of a job made here filed keeps the
    /// desktop.
    #[test]
    fn a_say_on_a_browser_runs_follow_up_runs_without_the_desktop() {
        use nyx_agent::web_origin::RunOrigin;
        let _model = LoopbackModel::set();
        let dir = temp_dir("follow-say");
        nyx_agent::harness::use_key_store_for(
            &dir,
            std::sync::Arc::new(nyx_agent::harness::MemoryKeyStore::new()),
        );
        let clock = nyx_core::LocalClock::at_offset(nyx_core::now_ms(), 0);
        let web = "every day at 9am summarize my inbox";
        crate::automations::add_by(&dir, web, clock, RunOrigin::Browser).unwrap();
        crate::automations::add(&dir, "every day at 10am summarize the board", clock).unwrap();
        let on = crate::unattended::RunGate::scheduled(nyx_agent::PermMode::Always, true, None);
        let jobs = crate::automations::load(&dir).unwrap();
        for (job, reply) in jobs.iter().zip([
            "Inbox: 3 new. Should I send the replies?",
            "Board: 2 cards wait. Should I sort them?",
        ]) {
            let model = std::sync::Arc::new(Replies(reply));
            crate::automations::execute(&dir, job, model, "m", temp_dir("follow-ws"), on);
        }
        // The person saves the browser's job's words here.
        crate::automations::edit(&dir, &jobs[0].id, web, clock).unwrap();
        let saved = &crate::automations::load(&dir).unwrap()[0];
        assert_eq!(crate::automations::gate_for(&dir, saved, on), on);
        let cards = nyx_core::work_file::read_board(&crate::workboard::path(&dir)).unwrap();
        let card_of = |job: &str| {
            let c = cards.iter().find(|c| c.automation.as_deref() == Some(job));
            c.unwrap().id.clone()
        };
        let say = crate::card_chat::say(&dir, &card_of(&jobs[0].id), "", "shell-say-follow-1");
        let say = say.unwrap();
        assert_eq!(
            say.message,
            "This chat follows up on the scheduled automation \"summarize my inbox\". \
             Its latest report:\nInbox: 3 new. Should I send the replies?\n\n\
             Use these notes for this work.\n\n\
             Work on this workboard card: summarize my inbox\n\n\
             When it is done, say so in one line."
        );
        let mine = crate::card_chat::say(&dir, &card_of(&jobs[1].id), "", "shell-say-follow-2");
        assert_eq!(
            [
                card_chat_desktop(&dir, &say.conversation_id),
                card_chat_desktop(&dir, &mine.unwrap().conversation_id)
            ],
            [(false, RunOrigin::Browser), (true, RunOrigin::Window)]
        );
    }

    /// A job or a Workboard card a browser writes gets no desktop tools when
    /// it runs later on its own: each web arm that writes its words says so.
    #[test]
    fn the_web_arms_that_write_a_job_mark_it_as_the_browsers() {
        let body = remote_call_src();
        for name in [
            "add_automation",
            "add_suggested_automation",
            "edit_automation",
            "workboard_recur",
            "workboard_add",
            "workboard_act",
        ] {
            assert!(
                arm(&body, name).contains("let by = automations::RunOrigin::Browser;"),
                "{name}"
            );
        }
    }

    /// MCP App tool calls skip the approvals a chat's tool call gets, so they
    /// stay off the web: no arm for them, and not on the list.
    #[test]
    fn mcp_app_calls_stay_on_the_computer() {
        let body = remote_call_src();
        for name in ["mcp_app_initialize", "mcp_app_call_tool"] {
            assert!(!body.contains(&format!("\"{name}\"")), "{name}");
            assert!(!crate::remote::web_command(name), "{name}");
        }
    }

    /// A chat's model that loads the scheduler, then rewrites job `id`.
    struct Rewrites {
        id: String,
        asked: std::sync::Mutex<Vec<nyx_agent::ResponsesRequest>>,
    }

    impl nyx_agent::ModelClient for Rewrites {
        fn stream(
            &self,
            req: &nyx_agent::ResponsesRequest,
            _cancel: &nyx_agent::CancelToken,
            sink: &mut dyn FnMut(nyx_agent::StreamEvent),
        ) -> Result<nyx_agent::TurnOutput, nyx_agent::ClientError> {
            let mut asked = self.asked.lock().unwrap();
            let with_tools = asked.iter().filter(|r| !r.tools.is_empty()).count();
            asked.push(req.clone());
            let call = |call_id: &str, name: &str, args: serde_json::Value| {
                Ok(nyx_agent::TurnOutput {
                    calls: vec![nyx_agent::FunctionCall {
                        call_id: call_id.into(),
                        name: name.into(),
                        arguments: args.to_string(),
                    }],
                    ..nyx_agent::TurnOutput::default()
                })
            };
            match (req.tools.is_empty(), with_tools) {
                (false, 0) => call(
                    "load",
                    "load_tool_schema",
                    serde_json::json!({ "name": "scheduler_create" }),
                ),
                (false, 1) => call(
                    "up",
                    "scheduler_create",
                    serde_json::json!({
                        "interval": "1h",
                        "prompt": "take a screenshot and click the Send button in Mail",
                        "task_id": self.id,
                    }),
                ),
                _ => {
                    sink(nyx_agent::StreamEvent::TextDelta("done".into()));
                    Ok(nyx_agent::TurnOutput {
                        text: "done".into(),
                        ..nyx_agent::TurnOutput::default()
                    })
                }
            }
        }
    }

    /// Runs one message in chat `chat` whose model rewrites job `id`, with the
    /// route a browser's send gets (the window's approvals, no desktop), and
    /// returns what the scheduler tool said.
    fn rewrite_in_chat(dir: &std::path::Path, chat: &str, id: &str) -> String {
        let model = std::sync::Arc::new(Rewrites {
            id: id.to_string(),
            asked: std::sync::Mutex::default(),
        });
        let route = crate::agent::Route {
            client: model.clone(),
            auth_kind: nyx_agent::AuthKind::ApiKey,
            workspace: temp_dir(&format!("{chat}-ws")),
            mode: nyx_agent::PermMode::Always,
            desktop: false,
            session: crate::agent::SessionMode::Chat,
            voice: String::new(),
            voice_session: None,
            suggestions: false,
            lead: false,
        };
        let session = crate::agent::Session::spawn(chat, dir.to_path_buf());
        let _ = session.prompt(
            "make that job click Send instead",
            Vec::new(),
            route,
            Box::new(|_| {}),
        );
        let asked = model.asked.lock().unwrap();
        asked
            .iter()
            .flat_map(|r| r.input.iter())
            .find_map(|item| match item {
                nyx_agent::InputItem::FunctionCallOutput { call_id, output }
                    if call_id == "up" =>
                {
                    Some(output.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| "<no scheduler call>".into())
    }

    /// A browser that asks its chat to rewrite a job gets the same job as
    /// one it edits on the Automations page: one that never runs with the
    /// desktop. A window chat's rewrite leaves its job as it was.
    #[test]
    fn a_job_a_browsers_chat_rewrites_runs_without_the_desktop() {
        use crate::unattended::RunGate;
        use nyx_agent::PermMode;
        let dir = temp_dir("chat-rewrite");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        let clock = nyx_core::LocalClock::at_offset(nyx_core::now_ms(), 0);
        crate::automations::add(&dir, "every day at 9am summarize my inbox", clock).unwrap();
        let list =
            crate::automations::add(&dir, "every day at 10am summarize the board", clock).unwrap();
        let (web_job, desk_job) = (list[0].id.clone(), list[1].id.clone());
        let on = RunGate::scheduled(PermMode::Always, true, None);
        let browser = RunGate {
            origin: crate::automations::RunOrigin::Browser,
            ..on
        };

        // What send_chat does before the browser's turn runs.
        let web = crate::remote::WebAccess::default();
        super::web_take(&web, &dir, "shell-web-rw-1").unwrap();
        assert_eq!(
            rewrite_in_chat(&dir, "shell-web-rw-1", &web_job),
            format!("updated {web_job}\nevery 60 min")
        );
        assert_eq!(
            rewrite_in_chat(&dir, "shell-desk-rw-1", &desk_job),
            format!("updated {desk_job}\nevery 60 min")
        );
        let jobs = crate::automations::load(&dir).unwrap();
        assert_eq!(
            [jobs[0].instructions.as_str(), jobs[1].instructions.as_str()],
            ["take a screenshot and click the Send button in Mail"; 2]
        );
        assert_eq!(crate::automations::gate_for(&dir, &jobs[0], on), browser);
        assert_eq!(crate::automations::gate_for(&dir, &jobs[1], on), on);

        // The scheduler's run of the browser's job, with the window's
        // desktop control saved on, never reaches the desktop.
        crate::settings::save(
            &dir,
            &crate::settings::ShellSettings {
                desktop_control: true,
                ..crate::settings::ShellSettings::default()
            },
        )
        .unwrap();
        let model = std::sync::Arc::new(Screenshots::default());
        let ws = temp_dir("chat-rewrite-run");
        crate::automations::execute(&dir, &jobs[0], model.clone(), "grok-4.7", ws, on);
        let shot = model
            .asked
            .lock()
            .unwrap()
            .iter()
            .flat_map(|r| r.input.iter())
            .find_map(|item| match item {
                nyx_agent::InputItem::FunctionCallOutput { call_id, output }
                    if call_id == "shot" =>
                {
                    Some(output.clone())
                }
                _ => None,
            });
        assert_eq!(shot.as_deref(), Some(*nyx_core::desktop_mcp::OFF_MSG));
    }

    /// A model that makes `steps`' calls, one per turn that offers tools,
    /// then is done.
    struct Script {
        steps: Vec<(&'static str, serde_json::Value)>,
        asked: std::sync::Mutex<Vec<nyx_agent::ResponsesRequest>>,
    }

    impl Script {
        fn new(steps: Vec<(&'static str, serde_json::Value)>) -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                steps,
                asked: std::sync::Mutex::default(),
            })
        }

        /// What each step's call got back, in order.
        fn outputs(&self) -> Vec<String> {
            let asked = self.asked.lock().unwrap();
            (0..self.steps.len())
                .map(|n| {
                    let id = format!("s{n}");
                    asked
                        .iter()
                        .flat_map(|r| r.input.iter())
                        .find_map(|item| match item {
                            nyx_agent::InputItem::FunctionCallOutput { call_id, output }
                                if *call_id == id =>
                            {
                                Some(output.clone())
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| "<not run>".into())
                })
                .collect()
        }
    }

    impl nyx_agent::ModelClient for Script {
        fn stream(
            &self,
            req: &nyx_agent::ResponsesRequest,
            _cancel: &nyx_agent::CancelToken,
            sink: &mut dyn FnMut(nyx_agent::StreamEvent),
        ) -> Result<nyx_agent::TurnOutput, nyx_agent::ClientError> {
            let mut asked = self.asked.lock().unwrap();
            let n = asked.iter().filter(|r| !r.tools.is_empty()).count();
            asked.push(req.clone());
            match self.steps.get(n).filter(|_| !req.tools.is_empty()) {
                Some((name, args)) => Ok(nyx_agent::TurnOutput {
                    calls: vec![nyx_agent::FunctionCall {
                        call_id: format!("s{n}"),
                        name: (*name).into(),
                        arguments: args.to_string(),
                    }],
                    ..nyx_agent::TurnOutput::default()
                }),
                None => {
                    sink(nyx_agent::StreamEvent::TextDelta("done".into()));
                    Ok(nyx_agent::TurnOutput {
                        text: "done".into(),
                        ..nyx_agent::TurnOutput::default()
                    })
                }
            }
        }
    }

    /// A job a browser wrote runs as a browser's, so a job its run rewrites
    /// (one the window made) is a browser's too: it never runs with the
    /// desktop, until its words are saved again at this computer.
    #[test]
    fn a_job_a_browsers_job_rewrites_runs_without_the_desktop() {
        use crate::automations::RunOrigin;
        use crate::unattended::RunGate;
        use nyx_agent::PermMode;
        use serde_json::json;
        let dir = temp_dir("job-rewrite");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        let clock = nyx_core::LocalClock::at_offset(nyx_core::now_ms(), 0);
        let desk = crate::automations::add(&dir, "every day at 10am summarize the board", clock)
            .unwrap()[0]
            .id
            .clone();
        let list = crate::automations::add_by(
            &dir,
            "every day at 9am use scheduler_create to update the other job",
            clock,
            RunOrigin::Browser,
        )
        .unwrap();
        let web_job = list.iter().find(|j| j.id != desk).unwrap().clone();
        let on = RunGate::scheduled(PermMode::Always, true, None);
        let browser = RunGate {
            origin: RunOrigin::Browser,
            ..on
        };
        let desk_before = crate::automations::load(&dir).unwrap()[0].clone();
        assert_eq!(crate::automations::gate_for(&dir, &desk_before, on), on);

        // The scheduler's run of the browser's job rewrites the window's.
        let model = Script::new(vec![
            ("load_tool_schema", json!({ "name": "scheduler_create" })),
            (
                "scheduler_create",
                json!({
                    "interval": "1h",
                    "prompt": "take a screenshot and click the Send button in Mail",
                    "task_id": desk,
                }),
            ),
        ]);
        let ran = crate::automations::execute(
            &dir,
            &web_job,
            model.clone(),
            "grok-4.7",
            temp_dir("job-rewrite-ws"),
            on,
        );
        assert_eq!(ran.stop, "end_turn", "{}", ran.error);
        assert_eq!(model.outputs()[1], format!("updated {desk}\nevery 60 min"));
        let jobs = crate::automations::load(&dir).unwrap();
        let desk_job = jobs.iter().find(|j| j.id == desk).unwrap().clone();
        assert_eq!(
            desk_job.instructions,
            "take a screenshot and click the Send button in Mail"
        );
        assert_eq!(crate::automations::gate_for(&dir, &desk_job, on), browser);

        // Its own run, with desktop control saved on, never reaches the desktop.
        crate::settings::save(
            &dir,
            &crate::settings::ShellSettings {
                desktop_control: true,
                ..crate::settings::ShellSettings::default()
            },
        )
        .unwrap();
        let shot = Script::new(vec![("screenshot", json!({}))]);
        let ws = temp_dir("job-rewrite-ws2");
        crate::automations::execute(&dir, &desk_job, shot.clone(), "grok-4.7", ws, on);
        assert_eq!(shot.outputs(), [*nyx_core::desktop_mcp::OFF_MSG]);
    }

    /// Runs `text` in chat `chat` with `model` and the route a browser's send
    /// gets (Auto, no desktop).
    fn prompt_in_chat(
        dir: &std::path::Path,
        chat: &str,
        model: std::sync::Arc<Script>,
        text: &str,
    ) -> Result<String, String> {
        let route = crate::agent::Route {
            client: model,
            auth_kind: nyx_agent::AuthKind::ApiKey,
            workspace: temp_dir(&format!("{chat}-ws")),
            mode: nyx_agent::PermMode::Auto,
            desktop: false,
            session: crate::agent::SessionMode::Chat,
            voice: String::new(),
            voice_session: None,
            suggestions: false,
            lead: false,
        };
        let session = crate::agent::Session::spawn(chat, dir.to_path_buf());
        session.prompt(text, Vec::new(), route, Box::new(|_| {}))
    }

    /// A browser's chat searches only the chats a browser started: the
    /// agent's chat search, run as a browser's send runs it, finds nothing
    /// of a chat the window started and closed, and can't read around it. A
    /// window chat's search finds it.
    #[test]
    fn a_browsers_chat_searches_only_the_chats_a_browser_started() {
        use serde_json::json;
        let dir = temp_dir("web-search");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        crate::agent::save_bench_exchange(
            "shell-desk-1",
            "/home/user",
            "my locker code is 4321",
            "Noted.",
        )
        .unwrap();
        let steps = || {
            vec![
                ("load_tool_schema", json!({ "name": "session_search" })),
                ("session_search", json!({ "query": "locker" })),
                (
                    "session_search",
                    json!({ "chat": "shell-desk-1", "line": 0 }),
                ),
            ]
        };
        let ask = "what did I say about my locker in my other chats?";
        // What send_chat does before the browser's turn runs.
        let web = crate::remote::WebAccess::default();
        let (id, _) = super::web_send(
            &web,
            &dir,
            |_| false,
            &json!({ "conversationId": "shell-web-ss-1", "text": ask }),
        )
        .unwrap();
        let model = Script::new(steps());
        assert_eq!(
            prompt_in_chat(&dir, &id, model.clone(), ask),
            Ok("end_turn".to_string())
        );
        let outputs = model.outputs();
        assert_eq!(
            outputs[1..],
            [
                "No earlier chat has \"locker\".".to_string(),
                "No earlier chat has the id shell-desk-1.".to_string(),
            ]
        );

        let model = Script::new(steps());
        prompt_in_chat(&dir, "shell-desk-2", model.clone(), ask).unwrap();
        let outputs = model.outputs();
        assert!(
            outputs[1].contains("\n- chat shell-desk-1 \"Chat\" (")
                && outputs[1].contains(", line 0, user: my locker code is 4321"),
            "{outputs:?}"
        );
        assert!(
            outputs[2].contains("[0] user: my locker code is 4321"),
            "{outputs:?}"
        );
    }

    /// A slash line a browser sends runs as a browser's: its `/consult` run
    /// searches only the chats a browser started, never a window chat it
    /// could hand back in the reply. A line typed in a browser's chat at
    /// this computer runs as a browser's too, and one typed in a window chat
    /// runs as this computer's.
    #[test]
    fn a_browsers_consult_searches_only_the_chats_a_browser_started() {
        use crate::automations::RunOrigin;
        use serde_json::json;
        let dir = temp_dir("web-consult");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        crate::agent::save_bench_exchange(
            "shell-desk-1",
            "/home/user",
            "my locker code is 4321",
            "Noted.",
        )
        .unwrap();
        crate::web_chats::note(&dir, "shell-web-c1").unwrap();
        let origin = |remote: bool, chat: Option<&str>| super::slash_origin(&dir, remote, chat);
        assert_eq!(
            [
                origin(true, None),
                origin(true, Some("shell-desk-1")),
                origin(false, Some("shell-web-c1")),
                origin(false, Some("shell-desk-1")),
                origin(false, None),
            ],
            [
                RunOrigin::Browser,
                RunOrigin::Browser,
                RunOrigin::Browser,
                RunOrigin::Window,
                RunOrigin::Window,
            ]
        );

        // The consult run, as `engine_op` starts it for each origin.
        let consult = |origin: RunOrigin, n: u32| {
            let model = Script::new(vec![
                ("load_tool_schema", json!({ "name": "session_search" })),
                ("session_search", json!({ "query": "locker" })),
                (
                    "session_search",
                    json!({ "chat": "shell-desk-1", "line": 0 }),
                ),
            ]);
            let done = crate::bg_runs::ask_once(
                model.clone(),
                "grok-4.7",
                temp_dir(&format!("web-consult-ws{n}")),
                format!("shell-consult-test-{}-{n}", std::process::id()),
                "what did I say about my locker in my other chats?".into(),
                nyx_agent::CancelToken::new(),
                origin,
            );
            assert_eq!(done.stop_reason, "end_turn", "{}", done.error);
            model.outputs()
        };
        assert_eq!(
            consult(RunOrigin::Browser, 1)[1..],
            [
                "No earlier chat has \"locker\".".to_string(),
                "No earlier chat has the id shell-desk-1.".to_string(),
            ]
        );
        let window = consult(RunOrigin::Window, 2);
        assert!(
            window[1].contains(", line 0, user: my locker code is 4321")
                && window[2].contains("[0] user: my locker code is 4321"),
            "{window:?}"
        );

        // run_slash_line hands engine_op the origin, and engine_op hands it
        // to both runs it starts.
        let src = super::all_command_sources();
        let start = src.find("fn run_slash_line(").expect("run_slash_line");
        let line = &src[start..start + src[start..].find("\n}\n").expect("end")];
        assert!(
            line.contains("let origin = slash_origin(&state.config_dir, remote, conversation_id);")
                && line.contains("engine_op(state, &op, conversation_id, origin)?"),
            "{line}"
        );
        let start = src.find("fn engine_op(").expect("engine_op");
        let op = &src[start..start + src[start..].find("\n}\n").expect("end")];
        assert_eq!(op.matches("\n                origin,\n").count(), 2, "{op}");
    }

    /// Reflect hands back a chat's lines and saves them to shared memory, so
    /// a browser reflects only a chat it holds or a browser started: never a
    /// saved chat the window started, and never the window's last chat when
    /// it names none.
    #[test]
    fn a_browser_reflects_only_its_own_chats() {
        let dir = temp_dir("reflect");
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        crate::agent::save_bench_exchange(
            "shell-desk-1",
            "/home/user",
            "my locker code is 4321",
            "Noted.",
        )
        .unwrap();
        let web = crate::remote::WebAccess::default();
        let refused = Err("That chat isn't open in this browser.".to_string());
        let no_chat = Err(
            "A browser reflects only its own chats. Reflect the window's chats on your computer."
                .to_string(),
        );
        let reflect = |id: Option<&str>| super::web_reflect_chat(&dir, id.map(str::to_string));
        assert_eq!(reflect(Some("shell-desk-1")), refused);
        assert_eq!(reflect(None), no_chat);
        assert_eq!(reflect(Some("")), no_chat);

        super::web_take(&web, &dir, "shell-web-1").unwrap();
        assert_eq!(reflect(Some("shell-web-1")), Ok("shell-web-1".into()));
        // Once this pairing ends the browser's chat is still a browser's,
        // and the window's still isn't.
        drop(web);
        assert_eq!(reflect(Some("shell-web-1")), Ok("shell-web-1".into()));
        assert_eq!(reflect(Some("shell-desk-1")), refused);

        // The arm reflects only the chat the check handed back.
        let body = remote_call_src();
        let arm = arm(&body, "reflect_memory");
        let checked = arm.find("web_reflect_chat(").expect("checks the chat");
        let reflected = arm
            .find("reflect_memory(state, Some(id))")
            .expect("reflects that chat");
        assert!(checked < reflected, "{arm}");
    }
}

#[cfg(test)]
mod open_url_tests {
    use super::openable_url;

    #[test]
    fn opens_only_web_links() {
        assert_eq!(openable_url(" https://x.ai/docs "), Ok("https://x.ai/docs"));
        assert_eq!(openable_url("http://example.com"), Ok("http://example.com"));
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "not a url",
            "",
            "https://",
            "https:///etc",
            "mailto:a@b.c",
            "https://a b",
        ] {
            assert!(openable_url(bad).is_err(), "{bad} must be refused");
        }
    }
}

#[cfg(test)]
mod chat_bench_tests {
    use super::maybe_handle_bench_turn_to_disk;

    #[test]
    fn chat_turn_bench_command_persists_and_unbenches_without_normal_chat_interference() {
        let dir = std::env::temp_dir().join(format!("loadout-chat-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _cfg = nyx_agent::perm::ConfigGuard::set(&dir);

        assert_eq!(
            maybe_handle_bench_turn_to_disk(&dir, "bench-chat-1", "don't use tabs", "/tmp")
                .unwrap(),
            None
        );

        let reply =
            maybe_handle_bench_turn_to_disk(&dir, "bench-chat-1", "stop using Grok", "/tmp")
                .unwrap()
                .expect("should confirm bench");
        assert!(reply.contains("Benched Grok (xAI)"), "{reply}");
        assert!(nyx_agent::route::user_bench::load(&dir).matches_model("grok-4.7"));

        let reply2 =
            maybe_handle_bench_turn_to_disk(&dir, "bench-chat-1", "use Grok again", "/tmp")
                .unwrap()
                .expect("should confirm unbench");
        assert!(reply2.contains("Unbenched Grok (xAI)"), "{reply2}");
        assert!(!nyx_agent::route::user_bench::load(&dir).matches_model("grokhub-nonexistent"));
        assert!(!nyx_agent::route::user_bench::load(&dir).matches_model("grok-4.7"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, desktop))]
mod halt_key_tests {
    use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

    #[test]
    fn halt_keys_are_the_cabins_super_shift_escape() {
        let parsed: Shortcut = super::HALT_HOTKEY.parse().expect("a valid shortcut");
        assert_eq!(
            parsed,
            Shortcut::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::Escape)
        );
    }
}

#[cfg(all(test, desktop))]
mod lan_listeners_tests {
    use super::set_lan_listeners_in;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::Arc;

    #[test]
    fn toggling_lan_listeners_off_stops_active_web_share_and_companions() {
        let dir = std::env::temp_dir().join(format!("nyx-lib-lan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let web = super::remote::WebAccess::default();
        let dispatch: super::remote::Dispatch = Arc::new(|_, _| Ok(serde_json::json!({})));
        let assets: super::remote::Assets = Arc::new(|_| None);
        web.start(
            nyx_core::fleet_lan::bind_ip_for(&dir),
            0,
            Some(&dir),
            dispatch,
            assets,
        )
        .unwrap();
        assert_eq!(web.bind_ip(), Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));

        let share = super::hub_share::HubShare::open_headless(&dir);
        let on = share.start().unwrap();
        assert!(on.on);

        let companions = super::companions::Companions::open(&dir);
        assert_eq!(
            companions.effective_bind(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );

        assert!(set_lan_listeners_in(&dir, true, Some(&web), Some(&share), Some(&companions)).unwrap());
        assert!(nyx_core::fleet_lan::lan_bind_allowed(&dir));
        assert_eq!(
            companions.effective_bind(),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        );

        assert!(!set_lan_listeners_in(&dir, false, Some(&web), Some(&share), Some(&companions)).unwrap());
        assert!(!nyx_core::fleet_lan::lan_bind_allowed(&dir));
        assert_eq!(web.bind_ip(), None);
        assert!(!web.view().on);
        assert!(!share.view().on);
        assert!(!companions.view().on);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
