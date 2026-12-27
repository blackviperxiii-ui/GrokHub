//! Personal tab saved locations IPC commands.

use tauri::State;

use nyx_core::personal_locations::LocationHit;

use crate::{off_main, personal_locations, pulse_weather, ShellState};

#[tauri::command]
pub(crate) async fn get_personal_locations(
    state: State<'_, ShellState>,
) -> Result<personal_locations::LocationsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || personal_locations::view(&dir)).await
}

#[tauri::command]
pub(crate) async fn search_personal_locations(
    state: State<'_, ShellState>,
    query: String,
) -> Result<Vec<LocationHit>, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let net = pulse_weather::LiveWeatherNet::new(&dir);
        personal_locations::search(&dir, &query, &net)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn add_personal_location(
    state: State<'_, ShellState>,
    hit: LocationHit,
    label: String,
) -> Result<personal_locations::LocationsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || personal_locations::add(&dir, hit, &label)).await?
}

#[tauri::command]
pub(crate) async fn set_active_personal_location(
    state: State<'_, ShellState>,
    id: String,
) -> Result<personal_locations::LocationsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || personal_locations::set_active(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn remove_personal_location(
    state: State<'_, ShellState>,
    id: String,
) -> Result<personal_locations::LocationsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || personal_locations::remove(&dir, &id)).await?
}
