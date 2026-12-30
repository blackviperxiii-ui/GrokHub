//! 3-mode routing dial IPC.

use tauri::State;

use crate::{off_main, route_mode, ShellState};

#[tauri::command]
pub(crate) async fn get_route_mode(
    state: State<'_, ShellState>,
) -> Result<nyx_agent::route::route_mode::RouteModeView, String> {
    let dir = state.config_dir.clone();
    off_main(move || Ok(route_mode::view(&dir))).await?
}

#[tauri::command]
pub(crate) async fn set_route_mode(
    state: State<'_, ShellState>,
    mode: String,
) -> Result<nyx_agent::route::route_mode::RouteModeView, String> {
    let dir = state.config_dir.clone();
    off_main(move || route_mode::set(&dir, &mode)).await?
}

#[tauri::command]
pub(crate) async fn note_route_override(
    state: State<'_, ShellState>,
    conversation_id: String,
    action: String,
) -> Result<nyx_agent::route::route_mode::RouteModeView, String> {
    let dir = state.config_dir.clone();
    off_main(move || route_mode::note_override(&dir, &conversation_id, &action)).await?
}
