//! Desktop IPC for local Git readiness after connecting GitHub.

use tauri::State;

use crate::{github_readiness, off_main, ShellState};

/// Read-only snapshot of local Git / gh / Windows readiness. Never writes.
#[tauri::command]
pub(crate) async fn get_github_readiness(
    state: State<'_, ShellState>,
) -> Result<github_readiness::Readiness, String> {
    let dir = state.config_dir.clone();
    off_main(move || github_readiness::get(&dir)).await
}

/// Apply only missing local Git settings; used by Check / Fix.
#[tauri::command]
pub(crate) async fn ensure_github_readiness(
    state: State<'_, ShellState>,
) -> Result<github_readiness::Readiness, String> {
    let dir = state.config_dir.clone();
    off_main(move || github_readiness::ensure(&dir)).await
}
