//! MCP connector and capability IPC commands.

use tauri::AppHandle;
use tauri::State;

use crate::{
    capabilities, connectors, github_readiness, off_main, opener, workspace, ShellState,
};

#[tauri::command]
pub(crate) async fn list_connectors(
    state: State<'_, ShellState>,
) -> Result<Vec<connectors::Row>, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::list(&workspace)).await
}

#[tauri::command]
pub(crate) async fn check_connectors(
    state: State<'_, ShellState>,
) -> Result<Vec<connectors::Row>, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::check(&workspace)).await
}

#[tauri::command]
pub(crate) async fn restart_connector(
    state: State<'_, ShellState>,
    name: String,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::restart(&workspace, &name)).await
}

#[tauri::command]
pub(crate) async fn sign_out_connector(
    state: State<'_, ShellState>,
    name: String,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::sign_out(&workspace, &name)).await
}

/// The page asks "Disconnect {name}?" first.
#[tauri::command]
pub(crate) async fn disconnect_connector(
    state: State<'_, ShellState>,
    name: String,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::disconnect(&workspace, &name)).await?
}

/// The Add sheet's catalog; `refresh` only from the Refresh click.
#[tauri::command]
pub(crate) async fn connector_catalog(
    state: State<'_, ShellState>,
    refresh: bool,
) -> Result<connectors::CatalogView, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::catalog(&workspace, refresh)).await
}

#[tauri::command]
pub(crate) async fn add_catalog_connector(
    state: State<'_, ShellState>,
    id: String,
    include_tools: Option<Vec<String>>,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::add_catalog(&workspace, &id, include_tools)).await?
}

#[tauri::command]
pub(crate) async fn add_connector_config(
    state: State<'_, ShellState>,
    text: String,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::add_config(&workspace, &text)).await?
}

#[tauri::command]
pub(crate) async fn set_connector_enabled(
    state: State<'_, ShellState>,
    name: String,
    on: bool,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::set_enabled(&workspace, &name, on)).await?
}

#[tauri::command]
pub(crate) async fn set_connector_tool_enabled(
    state: State<'_, ShellState>,
    name: String,
    tool: String,
    on: bool,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::set_tool_enabled(&workspace, &name, &tool, on)).await?
}

/// Opens the server's https sign-in page and waits for the browser to come back.
#[tauri::command]
pub(crate) async fn sign_in_connector(
    app: AppHandle,
    state: State<'_, ShellState>,
    name: String,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    let dir = state.config_dir.clone();
    let changed = off_main({
        let workspace = workspace.clone();
        let name = name.clone();
        move || connectors::sign_in(&workspace, &name, &opener::open)
    })
    .await??;
    let is_github = changed.rows.iter().find(|row| row.name == name).is_some_and(|row| {
        let url = row.detail.rsplit(' ').next().unwrap_or_default();
        nyx_agent::mcp::is_github_server(url)
    });
    if is_github {
        github_readiness::start_auto(app, dir);
    }
    Ok(changed)
}

/// GitHub row on MCPs & Connectors: saves the pasted token in the keyring
/// and connects the row with it. The token is never returned.
#[tauri::command]
pub(crate) async fn connect_github_token(
    app: AppHandle,
    state: State<'_, ShellState>,
    name: String,
    token: String,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    let dir = state.config_dir.clone();
    let changed = off_main({
        let workspace = workspace.clone();
        let name = name.clone();
        let token = token.clone();
        move || connectors::connect_github(&workspace, &name, &token)
    })
    .await??;
    let mine = changed.rows.iter().find(|row| row.name == name);
    let failed = mine.is_some_and(|row| row.status == "error");
    if !failed && crate::github::token_present(&dir) {
        github_readiness::start_auto(app, dir);
    }
    Ok(changed)
}

/// Seals the key in the OS keyring at once; there is no card.
#[tauri::command]
pub(crate) async fn save_connector_key(
    state: State<'_, ShellState>,
    name: String,
    key: String,
) -> Result<connectors::Changed, String> {
    let workspace = workspace(&state);
    off_main(move || connectors::save_key(&workspace, &name, &key)).await?
}

/// Host payload for an MCP App iframe's `ui/initialize`.
#[tauri::command]
pub(crate) fn mcp_app_initialize() -> serde_json::Value {
    nyx_agent::app_host_initialize()
}

/// Proxy an app-visible `tools/call` from an MCP App iframe. Rejects tools
/// that are not app-visible on that server.
#[tauri::command]
pub(crate) async fn mcp_app_call_tool(
    server: String,
    name: String,
    #[allow(non_snake_case)] arguments: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let args = arguments.unwrap_or_else(|| serde_json::json!({}));
    off_main(move || nyx_agent::app_call_tool(&server, &name, &args)).await?
}

/// What this platform runs; the UI hides the rest.
#[tauri::command]
pub(crate) fn get_capabilities() -> capabilities::Capabilities {
    capabilities::current()
}
