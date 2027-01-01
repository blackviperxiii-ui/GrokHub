//! Behavior, defaults, privacy, diagnostics, error reports, export, and background IPC commands.

use tauri::{AppHandle, Manager, State};

use crate::{
    automations, background, capabilities, change_settings, credential, current, diagnostics,
    error_reports, export, off_main, off_main_in_turn, privacy, settings, view, SettingsView,
    ShellSettings, ShellState,
};

/// Settings → Behavior: the tray, the composer and the limits on scheduled work.
#[tauri::command]
pub(crate) fn get_behavior(state: State<'_, ShellState>) -> settings::BehaviorView {
    settings::behavior_view(&current(&state))
}

#[tauri::command]
pub(crate) async fn save_behavior(
    app: AppHandle,
    close_to_tray: bool,
    behavior: settings::Behavior,
) -> Result<settings::BehaviorView, String> {
    let behavior = behavior.checked()?;
    let close_to_tray = close_to_tray && capabilities::current().tray;
    off_main_in_turn(move || {
        let next = change_settings(&app.state::<ShellState>(), |now| {
            Ok(ShellSettings {
                close_to_tray,
                behavior,
                ..now
            })
        })?;
        Ok(settings::behavior_view(&next))
    })
    .await?
}

/// Settings → Defaults: the work folder, how chat handles changes, and
/// whether thoughts start folded.
#[tauri::command]
pub(crate) async fn save_defaults(
    app: AppHandle,
    workspace: String,
    approvals: settings::Approvals,
    always_collapse_thoughts: bool,
    show_thinking: bool,
) -> Result<SettingsView, String> {
    off_main_in_turn(move || {
        let state = app.state::<ShellState>();
        let trimmed = workspace.trim();
        // Before the settings lock: a folder on a dead network share can take long.
        if !trimmed.is_empty() && trimmed != current(&state).workspace {
            let path = std::path::Path::new(trimmed);
            if !path.is_absolute() {
                return Err(format!("{trimmed} isn't a full folder path."));
            }
            if !path.is_dir() {
                return Err(format!("{trimmed} isn't a folder on this PC."));
            }
        }
        let next = change_settings(&state, |now| {
            Ok(with_defaults(
                now,
                trimmed,
                approvals,
                always_collapse_thoughts,
                show_thinking,
            ))
        })?;
        Ok(view(&next))
    })
    .await?
}

/// Generic folder picker for Settings inputs. Returns `None` when cancelled.
#[tauri::command]
pub(crate) async fn pick_folder(
    app: AppHandle,
    title: Option<String>,
) -> Result<Option<String>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let heading = title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("Choose a folder")
            .to_string();
        off_main(move || {
            app.dialog()
                .file()
                .set_title(heading)
                .blocking_pick_folder()
                .and_then(|p| p.into_path().ok())
                .map(|p| p.display().to_string())
        })
        .await
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, title);
        Err("Choosing a folder works on your computer.".into())
    }
}

/// The settings with the Defaults form's three answers in place.
pub(crate) fn with_defaults(
    settings: ShellSettings,
    workspace: &str,
    approvals: settings::Approvals,
    always_collapse_thoughts: bool,
    show_thinking: bool,
) -> ShellSettings {
    ShellSettings {
        workspace: workspace.trim().to_string(),
        approvals,
        always_collapse_thoughts,
        show_thinking,
        ..settings
    }
}

/// Settings → Privacy & data. Reads `offline.toml` again and may wait on the
/// keyring, so it runs off the main thread.
#[tauri::command]
pub(crate) async fn get_privacy(state: State<'_, ShellState>) -> Result<privacy::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || privacy::page(&dir, privacy::keyring(&dir), nyx_core::now_ms())).await
}

#[tauri::command]
pub(crate) async fn set_offline_only(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<privacy::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        privacy::set_offline(&dir, on)?;
        Ok(privacy::page(
            &dir,
            privacy::keyring(&dir),
            nyx_core::now_ms(),
        ))
    })
    .await?
}

/// Settings → Labs → Diagnostics mode: the two switches and what a Save holds.
#[tauri::command]
pub(crate) async fn get_diagnostics(
    state: State<'_, ShellState>,
) -> Result<diagnostics::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || diagnostics::page(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_diagnostics(
    state: State<'_, ShellState>,
    mode: bool,
    include_logs: bool,
) -> Result<diagnostics::Page, String> {
    capabilities::needs(capabilities::current().plugins, "Diagnostics")?;
    let dir = state.config_dir.clone();
    off_main_in_turn(move || diagnostics::set(&dir, mode, include_logs)).await?
}
/// Builds the redacted bundle and keeps it for Save; nothing is written yet.
/// `chat` is the one chat whose text goes in (none: no chat text at all).
#[tauri::command]
pub(crate) async fn diagnostics_preview(
    state: State<'_, ShellState>,
    chat: Option<String>,
) -> Result<diagnostics::Preview, String> {
    capabilities::needs(capabilities::current().plugins, "Diagnostics")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        diagnostics::preview(
            &dir,
            env!("CARGO_PKG_VERSION"),
            credential::has_key(),
            chat.as_deref(),
        )
    })
    .await?
}

/// Writes exactly the bundle the preview showed.
#[tauri::command]
pub(crate) async fn diagnostics_save(
    state: State<'_, ShellState>,
) -> Result<diagnostics::Saved, String> {
    capabilities::needs(capabilities::current().plugins, "Diagnostics")?;
    let dir = state.config_dir.clone();
    let mut saved = off_main(move || diagnostics::save(&dir)).await??;
    saved.token = state.saves.keep(std::path::PathBuf::from(&saved.path));
    Ok(saved)
}

/// Settings → Error reports: list grouped by fingerprint.
#[tauri::command]
pub(crate) async fn get_error_reports(
    state: State<'_, ShellState>,
) -> Result<error_reports::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || error_reports::page(&dir)).await
}

#[tauri::command]
pub(crate) async fn get_error_report(
    state: State<'_, ShellState>,
    id: String,
) -> Result<nyx_core::ErrorReport, String> {
    let dir = state.config_dir.clone();
    off_main(move || error_reports::get(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn report_error(
    state: State<'_, ShellState>,
    category: String,
    message: String,
    stack: String,
) -> Result<nyx_core::ErrorReport, String> {
    let dir = state.config_dir.clone();
    off_main_in_turn(move || error_reports::report(&dir, &category, &message, &stack)).await?
}

#[tauri::command]
pub(crate) async fn export_error_reports(
    state: State<'_, ShellState>,
    save: bool,
) -> Result<error_reports::Export, String> {
    let dir = state.config_dir.clone();
    let mut exported = off_main(move || error_reports::export(&dir, save)).await??;
    if save {
        error_reports::attach_reveal_token(&mut exported, &state.saves);
    }
    Ok(exported)
}

#[tauri::command]
pub(crate) async fn clear_error_reports(
    state: State<'_, ShellState>,
) -> Result<error_reports::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || error_reports::clear(&dir)).await?
}

#[tauri::command]
pub(crate) fn open_data_folder(state: State<'_, ShellState>) -> Result<(), String> {
    privacy::open_data_folder(&state.config_dir)
}

#[tauri::command]
pub(crate) fn open_files_folder(state: State<'_, ShellState>) -> Result<(), String> {
    privacy::open_files_folder(&state.config_dir)
}

/// Settings → Privacy & data → Your files → Change…: the system folder
/// picker, then the page again. Nothing changes when the picker is closed.
#[tauri::command]
pub(crate) async fn change_files_folder(app: AppHandle) -> Result<privacy::Page, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let dir = app.state::<ShellState>().config_dir.clone();
        off_main(move || {
            let picked = app
                .dialog()
                .file()
                .set_title("Where should your files go?")
                .blocking_pick_folder()
                .and_then(|p| p.into_path().ok());
            if let Some(folder) = picked {
                privacy::set_files_folder(&dir, &folder)?;
            }
            Ok(privacy::page(
                &dir,
                privacy::keyring(&dir),
                nyx_core::now_ms(),
            ))
        })
        .await?
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err("Changing where your files go works on your computer.".into())
    }
}

/// `/export` and History's Export: the chat as Markdown in your Chats
/// folder. The card that follows opens the file by its token only.
#[tauri::command]
pub(crate) async fn export_chat(
    state: State<'_, ShellState>,
    id: String,
    clock: automations::Clock,
    format: Option<String>,
) -> Result<export::Saved, String> {
    capabilities::needs(cfg!(desktop), "Saving a chat")?;
    let format = nyx_core::ChatExport::parse(format.as_deref().unwrap_or(""))
        .ok_or(nyx_core::EXPORT_FORMATS_HINT)?;
    let dir = state.config_dir.clone();
    let now = nyx_core::now_ms();
    let offset = clock.at(now).utc_offset_min();
    let path =
        off_main(move || export::export_to_chats_as(&dir, &id, now, offset, format)).await??;
    Ok(export::saved(&state.saves, path))
}

#[tauri::command]
pub(crate) fn open_saved(state: State<'_, ShellState>, token: String) -> Result<(), String> {
    export::open(&state.saves, &token)
}

#[tauri::command]
pub(crate) fn reveal_saved(state: State<'_, ShellState>, token: String) -> Result<(), String> {
    export::reveal(&state.saves, &token)
}

/// Settings → Background: who fires automations, and when each runs.
#[tauri::command]
pub(crate) async fn get_background(
    state: State<'_, ShellState>,
) -> Result<background::Page, String> {
    let behavior = current(&state).behavior;
    let dir = state.config_dir.clone();
    off_main(move || {
        let list = automations::load(&dir)?;
        Ok(background::page(&list, &behavior, nyx_core::now_ms()))
    })
    .await?
}
