//! Imagine media generation and chat artifact IPC commands.

use tauri::State;

use crate::{artifacts, capabilities, imagine, oauth, off_main, ShellState};

/// The Imagine page: the gallery (the cabin's wall) and whether chat can sign a call.
#[tauri::command]
pub(crate) async fn get_imagine(state: State<'_, ShellState>) -> Result<imagine::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || imagine::load(&dir, imagine::ready()).map(imagine::with_account)).await?
}

/// Makes images, or one video, through chat's guarded media tool. Resolves
/// once the results are saved and pinned; Stop ends it early.
#[tauri::command]
pub(crate) async fn imagine_generate(
    state: State<'_, ShellState>,
    prompt: String,
    aspect: String,
    count: u32,
    kind: imagine::Kind,
) -> Result<imagine::Made, String> {
    let dir = state.config_dir.clone();
    let req = imagine::Request {
        prompt,
        aspect,
        count,
        kind,
    };
    off_main(move || {
        let run = imagine::start()?;
        imagine::make(&dir, &req, &|| run.stopped(), nyx_core::now_ms()).map(|mut made| {
            made.page = imagine::with_account(made.page);
            made
        })
    })
    .await?
}

/// Imagine's own Sign in with Grok, step one: the code to type at x.ai.
#[tauri::command]
pub(crate) async fn imagine_sign_in_start() -> Result<oauth::Started, String> {
    capabilities::needs(capabilities::current().grok_sign_in, "Sign in with Grok")?;
    off_main(imagine::start_sign_in).await?
}

/// Step two, asked every few seconds by the Imagine page.
#[tauri::command]
pub(crate) async fn imagine_sign_in_poll() -> Result<oauth::Poll, String> {
    off_main(imagine::poll_sign_in).await?
}

/// Signs out of Imagine only, and hands back the page.
#[tauri::command]
pub(crate) async fn imagine_sign_out(
    state: State<'_, ShellState>,
) -> Result<imagine::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        imagine::sign_out()?;
        imagine::load(&dir, imagine::ready()).map(imagine::with_account)
    })
    .await?
}

#[tauri::command]
pub(crate) fn imagine_cancel() -> bool {
    imagine::cancel()
}

#[tauri::command]
pub(crate) async fn imagine_image(
    state: State<'_, ShellState>,
    name: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || imagine::image(&dir, &name)).await?
}

/// A cached ~256 px thumbnail of a gallery picture, as a data URL.
#[tauri::command]
pub(crate) async fn imagine_thumb(
    state: State<'_, ShellState>,
    name: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || imagine::image_thumb(&dir, &name)).await?
}

/// A picture a chat's tool made, as a data URL for its tool card. Only the
/// app's media folders are read (`imagine::chat_picture`).
#[tauri::command]
pub(crate) async fn chat_picture(
    state: State<'_, ShellState>,
    path: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || imagine::chat_picture(&dir, &path, &|_| true)).await?
}

/// A cached ~256 px thumbnail of a picture a chat's tool made, as a data URL.
#[tauri::command]
pub(crate) async fn chat_picture_thumb(
    state: State<'_, ShellState>,
    path: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || imagine::chat_picture_thumb(&dir, &path, &|_| true)).await?
}

/// A picture or short video a chat's tool made, as a data URL for its tool card.
#[tauri::command]
pub(crate) async fn chat_media(
    state: State<'_, ShellState>,
    path: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || imagine::chat_media(&dir, &path, &|_| true)).await?
}

/// Saves a chat-generated image or video to Library → Creations.
#[tauri::command]
pub(crate) async fn save_chat_media_to_library(
    state: State<'_, ShellState>,
    path: String,
    prompt: String,
) -> Result<imagine::Tile, String> {
    let dir = state.config_dir.clone();
    off_main(move || imagine::save_to_library(&dir, &path, &prompt, nyx_core::now_ms())).await?
}

/// Library → Creations: take one off. Desktop only: the gallery is the
/// computer's, not one chat's.
#[tauri::command]
pub(crate) async fn remove_creation(
    state: State<'_, ShellState>,
    id: String,
) -> Result<imagine::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || imagine::remove_creation(&dir, &id)).await?
}

/// Library → Artifacts: images, videos, files and links from every shell chat.
#[tauri::command]
pub(crate) async fn list_chat_artifacts(
    state: State<'_, ShellState>,
) -> Result<Vec<artifacts::Artifact>, String> {
    let dir = state.config_dir.clone();
    off_main(move || artifacts::list(&dir)).await
}

/// Open a listed artifact (file in its app, or link in the browser).
#[tauri::command]
pub(crate) async fn open_chat_artifact(
    state: State<'_, ShellState>,
    path: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || artifacts::open(&dir, &path)).await?
}

/// Show a listed file in the file manager. Links are refused.
#[tauri::command]
pub(crate) async fn reveal_chat_artifact(
    state: State<'_, ShellState>,
    path: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || artifacts::reveal(&dir, &path)).await?
}

/// Desktop-only bounded preview of a listed chat model artifact.
#[tauri::command]
pub(crate) async fn chat_model_preview(
    state: State<'_, ShellState>,
    path: String,
) -> Result<tauri::ipc::Response, String> {
    capabilities::needs(capabilities::current().print_lab, "3D model preview")?;
    let dir = state.config_dir.clone();
    off_main(move || artifacts::model_preview(&dir, &path))
        .await?
        .map(tauri::ipc::Response::new)
}
