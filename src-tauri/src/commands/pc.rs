//! Screenshot offer, PC helpers, files, Home Assistant, and printer IPC commands.

use tauri::{AppHandle, Manager, State};

#[cfg(desktop)]
use crate::pc_files_run;
use crate::{
    attach, composer_ghost, home_assistant, home_matter, hub_mode, model_client, model_mods,
    off_main, pc_files, pc_helpers, screenshot_offer, stage_paths, thread_otbr, ShellState,
};

/// The composer's screenshot offer: one look at the watched folders, off
/// the main thread. Nothing is listed while Screenshot explain is off.
#[tauri::command]
pub(crate) async fn get_screenshot_offer(
    state: State<'_, ShellState>,
) -> Result<screenshot_offer::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let dirs = screenshot_offer::this_pc_dirs();
        screenshot_offer::check(&dir, &dirs, nyx_core::now_ms())
    })
    .await
}

/// Settings → Behavior → Screenshot explain.
#[tauri::command]
pub(crate) async fn set_screenshot_explain(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<screenshot_offer::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || screenshot_offer::set_enabled(&dir, on, nyx_core::now_ms())).await?
}

/// The screenshot chip's Not now.
#[tauri::command]
pub(crate) async fn dismiss_screenshot_offer(
    state: State<'_, ShellState>,
) -> Result<screenshot_offer::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || screenshot_offer::dismiss(&dir)).await
}

/// The screenshot chip's Explain: the offered picture is read and attached
/// off the main thread. Nothing is sent.
#[tauri::command]
pub(crate) async fn explain_screenshot_offer(
    app: AppHandle,
    conversation_id: String,
) -> Result<attach::Outcome, String> {
    off_main(move || {
        let state = app.state::<ShellState>();
        let dir = state.config_dir.clone();
        let mods = model_mods(&state);
        screenshot_offer::explain(&dir, nyx_core::now_ms(), |path| {
            stage_paths(
                &state.trays,
                &dir,
                &mods,
                &conversation_id,
                std::iter::once(path.to_path_buf()),
            )
            .pop()
            .unwrap_or(attach::Outcome {
                staged: None,
                error: Some(screenshot_offer::GONE.into()),
            })
        })
    })
    .await?
}

/// Settings → Your PC → PC helpers: the wellbeing and focus switches.
#[tauri::command]
pub(crate) async fn get_pc_helpers(
    state: State<'_, ShellState>,
) -> Result<pc_helpers::PcHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_helpers::read(&dir)).await
}

/// Sentence autocomplete: a short continuation for the composer draft.
#[tauri::command]
pub(crate) async fn composer_ghost_suggest(
    state: State<'_, ShellState>,
    draft: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let (client, _) = model_client()?;
        let model = nyx_agent::DEFAULT_MODEL.to_string();
        composer_ghost::suggest(&dir, &draft, &client, &model)
    })
    .await?
}

/// Turn one PC helper switch on or off (`focusHelp`, `windDown`, `rhythm`,
/// `rhythmGames`).
#[tauri::command]
pub(crate) async fn set_pc_helper(
    state: State<'_, ShellState>,
    key: String,
    on: bool,
) -> Result<pc_helpers::PcHelpers, String> {
    let dir = state.config_dir.clone();
    let key_for_clear = key.clone();
    let page = off_main(move || pc_helpers::set_switch(&dir, &key, on)).await?;
    #[cfg(desktop)]
    if key_for_clear == "focusHelp" && !on {
        state
            .focus_help
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    page
}

/// Wind-down's idle time, one of the offered choices.
#[tauri::command]
pub(crate) async fn set_pc_auto_sleep(
    state: State<'_, ShellState>,
    minutes: u32,
) -> Result<pc_helpers::PcHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_helpers::set_auto_sleep(&dir, minutes)).await?
}

/// Forget the learned daily rhythm.
#[tauri::command]
pub(crate) async fn forget_pc_rhythm(
    state: State<'_, ShellState>,
) -> Result<pc_helpers::PcHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_helpers::forget_rhythm(&dir)).await?
}

/// Settings → Your PC → PC helpers, files, system and printers.
#[tauri::command]
pub(crate) async fn get_pc_files(
    state: State<'_, ShellState>,
) -> Result<pc_files::FilesHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files::read(&dir)).await
}

/// Settings → Your PC → PC helpers → Home Assistant (consent, URL; token never returned).
#[tauri::command]
pub(crate) async fn get_home_assistant(
    state: State<'_, ShellState>,
) -> Result<home_assistant::HomeAssistantView, String> {
    let dir = state.config_dir.clone();
    off_main(move || home_assistant::view(&dir)).await
}

/// Flip consent and optionally set the Home Assistant base URL.
#[tauri::command]
pub(crate) async fn set_home_assistant(
    state: State<'_, ShellState>,
    enabled: bool,
    base_url: Option<String>,
) -> Result<home_assistant::HomeAssistantView, String> {
    let dir = state.config_dir.clone();
    off_main(move || home_assistant::set_config(&dir, enabled, base_url)).await?
}

/// Save or clear the Home Assistant long-lived access token (keychain).
#[tauri::command]
pub(crate) async fn set_home_assistant_token(
    state: State<'_, ShellState>,
    token: String,
) -> Result<home_assistant::HomeAssistantView, String> {
    let dir = state.config_dir.clone();
    off_main(move || home_assistant::set_token(&dir, token)).await?
}

/// Probe Home Assistant `/api/` with the saved URL and token.
#[tauri::command]
pub(crate) async fn test_home_assistant(state: State<'_, ShellState>) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || home_assistant::test_connection(&dir)).await?
}

/// Passive read-only Matter / Thread LAN browse for the Add a device panel.
#[tauri::command]
pub(crate) async fn get_home_matter(
    state: State<'_, ShellState>,
) -> Result<home_matter::HomeMatterView, String> {
    let dir = state.config_dir.clone();
    off_main(move || home_matter::scan_view_in(&dir)).await
}

/// Join / commission a Matter device with an 11-digit pairing code.
#[tauri::command]
pub(crate) async fn commission_home_matter(
    state: State<'_, ShellState>,
    code: String,
) -> Result<home_matter::CommissionResult, String> {
    let dir = state.config_dir.clone();
    off_main(move || home_matter::commission(&dir, &code)).await
}

/// Normalize an 11-digit Matter pairing code (no commission).
#[tauri::command]
pub(crate) async fn check_matter_pairing_code(code: String) -> Result<String, String> {
    off_main(move || home_matter::check_pairing_code(&code)).await?
}

/// Settings → Your PC → PC helpers → Hub mode (detect + notice + service).
#[tauri::command]
pub(crate) async fn get_hub_mode(
    state: State<'_, ShellState>,
) -> Result<hub_mode::HubModeView, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_mode::view(&dir)).await
}

/// Flip hub mode on or off.
#[tauri::command]
pub(crate) async fn set_hub_mode(
    state: State<'_, ShellState>,
    enabled: bool,
) -> Result<hub_mode::HubModeView, String> {
    let dir = state.config_dir.clone();
    off_main(move || hub_mode::set_enabled(&dir, enabled)).await?
}

/// Install or remove the login service offered from hub mode.
#[tauri::command]
pub(crate) async fn set_hub_mode_service(on: bool) -> Result<bool, String> {
    off_main(move || hub_mode::set_service(on)).await?
}

/// Detect USB Thread RCP radios and per-OS OTBR status.
#[tauri::command]
pub(crate) async fn get_thread_otbr(
    state: State<'_, ShellState>,
) -> Result<thread_otbr::OtbrView, String> {
    let dir = state.config_dir.clone();
    off_main(move || thread_otbr::view(&dir)).await
}

/// Start or install Thread OTBR for the current OS when no border router exists.
#[tauri::command]
pub(crate) async fn enable_thread_otbr(
    state: State<'_, ShellState>,
    device_path: Option<String>,
    infra_if: Option<String>,
) -> Result<thread_otbr::OtbrView, String> {
    let dir = state.config_dir.clone();
    off_main(move || thread_otbr::enable(&dir, device_path.as_deref(), infra_if.as_deref())).await?
}

/// Read the optional Matter bridge settings, exposed choices, and QR pairing code.
#[tauri::command]
pub(crate) async fn get_matter_bridge(
    state: State<'_, ShellState>,
) -> Result<home_matter::MatterBridgeView, String> {
    let dir = state.config_dir.clone();
    off_main(move || home_matter::bridge_view(&dir)).await
}

/// Enable/disable the optional Matter bridge or update which devices it exposes.
#[tauri::command]
pub(crate) async fn set_matter_bridge(
    state: State<'_, ShellState>,
    enabled: bool,
    exposed_ids: Option<Vec<String>>,
) -> Result<home_matter::MatterBridgeView, String> {
    let dir = state.config_dir.clone();
    off_main(move || home_matter::set_bridge(&dir, enabled, exposed_ids)).await?
}

/// Turn one of those switches on or off (`downloadsTidy`, `modelDrop`,
/// `backupNudge`, `resumeCode`, `netLog`, `printAlerts`, `printCamera`).
#[tauri::command]
pub(crate) async fn set_pc_files_switch(
    state: State<'_, ShellState>,
    key: String,
    on: bool,
) -> Result<pc_files::FilesHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files::set_switch(&dir, &key, on)).await?
}

/// Save the code folders or the important folders.
#[tauri::command]
pub(crate) async fn set_pc_folders(
    state: State<'_, ShellState>,
    key: String,
    folders: Vec<String>,
) -> Result<pc_files::FilesHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files::set_folders(&dir, &key, &folders)).await?
}

/// Where "Move to models" puts a model; empty means the default.
#[tauri::command]
pub(crate) async fn set_pc_models_folder(
    state: State<'_, ShellState>,
    folder: String,
) -> Result<pc_files::FilesHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files::set_models_folder(&dir, &folder)).await?
}

/// Save a LAN printer after asking its address what it is.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn add_pc_printer(
    state: State<'_, ShellState>,
    endpoint: String,
    api_key: Option<String>,
) -> Result<pc_files::FilesHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let printer = pc_files_run::identify_printer(&endpoint, api_key.as_deref())?;
        pc_files::save_printer(&dir, printer)
    })
    .await?
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PcDiscoveredPrinter {
    name: String,
    kind: String,
    endpoint: String,
}

/// Browse local mDNS read-only for Moonraker and OctoPrint 3D printers.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn find_pc_printers() -> Result<Vec<PcDiscoveredPrinter>, String> {
    off_main(|| {
        nyx_core::print_alerts::discover_lan_printers(
            nyx_core::print_alerts::DEFAULT_PRINTER_SCAN_WINDOW,
        )
        .map(|list| {
            list.into_iter()
                .map(|p| PcDiscoveredPrinter {
                    name: p.name,
                    kind: p.kind.label().to_string(),
                    endpoint: p.endpoint,
                })
                .collect()
        })
    })
    .await?
}

#[tauri::command]
pub(crate) async fn remove_pc_printer(
    state: State<'_, ShellState>,
    key: String,
) -> Result<pc_files::FilesHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files::remove_printer(&dir, &key)).await?
}

#[tauri::command]
pub(crate) async fn set_pc_printer_on(
    state: State<'_, ShellState>,
    key: String,
    on: bool,
) -> Result<pc_files::FilesHelpers, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files::set_printer_enabled(&dir, &key, on)).await?
}

/// What could go from Downloads. Nothing is moved.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn pc_tidy_review() -> Result<Vec<pc_files_run::TidyRow>, String> {
    off_main(pc_files_run::tidy_review).await
}

/// Move the ticked suggestions to the Trash; the page asks for approval first.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn pc_tidy_trash(names: Vec<String>) -> Result<pc_files_run::TidyDone, String> {
    off_main(move || pc_files_run::tidy_trash(&names)).await?
}

/// Where the person left off in the code folders they picked.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn pc_resume_rows(
    state: State<'_, ShellState>,
) -> Result<Vec<pc_files_run::ResumeRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files_run::resume_rows(&dir)).await
}

/// Time a download and log it; returns Mbit/s.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn pc_speed_test(state: State<'_, ShellState>) -> Result<f64, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files_run::speed_test(&dir)).await?
}

/// Save the internet log as a CSV; returns where it went.
#[tauri::command]
pub(crate) async fn pc_net_csv(state: State<'_, ShellState>) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_files::export_net_csv(&dir, nyx_core::now_ms())).await?
}
