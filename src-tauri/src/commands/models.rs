//! AI provider, OpenRouter sign-in, Local AI, and model library IPC commands.

use tauri::{AppHandle, State};

#[cfg(desktop)]
use crate::claude_chat;
use crate::{
    ai_models, capabilities, chatgpt_sign_in, local_ai, local_engine, local_use, model_library,
    off_main, opener, openrouter_account, openrouter_sign_in, prompt_tidy, ShellState,
};

#[tauri::command]
pub(crate) async fn get_ai_models(
    state: State<'_, ShellState>,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || ai_models::view(&dir, "")).await
}

/// Settings → AI models → Claude (your plan): whether Claude Code is on this
/// computer and how it's signed in. Only the sign-in kind is read, never a
/// credential. Desktop only; the browser never reaches it.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn claude_plan_status() -> Result<nyx_agent::claude_plan::ClaudePlan, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    off_main(nyx_agent::claude_plan::detect).await
}

/// Settings' Allow for chats on the Claude plan, and which chats use it.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn claude_plan_chats(
    state: State<'_, ShellState>,
) -> Result<claude_chat::ClaudeChats, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || claude_chat::read(&dir)).await
}

/// Settings' Allow (or revoke) for chats on the Claude plan.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn set_claude_plan_allowed(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<claude_chat::ClaudeChats, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || claude_chat::set_allowed(&dir, on)).await?
}

/// Saves a new provider (still off) and its key to the keyring.
#[tauri::command]
pub(crate) async fn add_ai_provider(
    state: State<'_, ShellState>,
    base_url: String,
    key: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || ai_models::add(&dir, &base_url, &key)).await?
}

/// Opens OpenRouter's sign-in page in the browser, or hands back the link of
/// the one that waits. `wait_openrouter_sign_in` ends with it connected.
#[tauri::command]
pub(crate) async fn start_openrouter_sign_in(
    state: State<'_, ShellState>,
) -> Result<openrouter_sign_in::SignInStarted, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        openrouter_sign_in::start(&dir, opener::open, openrouter_account::other_ai(&dir))
    })
    .await?
}

/// Waits for the browser sign-in to end: the page with OpenRouter connected,
/// or why it isn't.
#[tauri::command]
pub(crate) async fn wait_openrouter_sign_in() -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    off_main(openrouter_sign_in::wait).await?
}

/// A browser sign-in a page that just loaded picks up: one that waits.
#[tauri::command]
pub(crate) async fn openrouter_sign_in_status() -> Result<openrouter_sign_in::SignInStatus, String>
{
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    off_main(openrouter_sign_in::status).await
}

/// Stops a browser sign-in that waits: its port closes and nothing is saved.
#[tauri::command]
pub(crate) async fn stop_openrouter_sign_in() -> Result<(), String> {
    off_main(openrouter_sign_in::stop).await
}

/// Opens OpenRouter's page that shows a code to paste, for a browser that
/// can't come back to this computer.
#[tauri::command]
pub(crate) async fn start_openrouter_code_sign_in(
    state: State<'_, ShellState>,
) -> Result<openrouter_sign_in::SignInStarted, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_sign_in::start_code(&dir, opener::open)).await?
}

/// Trades the pasted code in and connects OpenRouter.
#[tauri::command]
pub(crate) async fn finish_openrouter_code_sign_in(
    state: State<'_, ShellState>,
    code: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        openrouter_sign_in::finish_code(&dir, &code, openrouter_account::other_ai(&dir))
    })
    .await?
}

/// Connects OpenRouter with a key the person has, once OpenRouter knows it.
#[tauri::command]
pub(crate) async fn connect_openrouter_key(
    state: State<'_, ShellState>,
    key: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_sign_in::paste_key(&dir, &key, openrouter_account::other_ai(&dir)))
        .await?
}

/// Removes OpenRouter's key and grant and what was read about the account.
#[tauri::command]
pub(crate) async fn disconnect_openrouter(
    state: State<'_, ShellState>,
) -> Result<ai_models::AiModelsView, String> {
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::disconnect(&dir)).await?
}

/// Reads the OpenRouter account again. Asks nothing of a model.
#[tauri::command]
pub(crate) async fn check_openrouter(
    state: State<'_, ShellState>,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::check(&dir)).await?
}

/// Today's free OpenRouter requests, for the composer of a chat one answers.
#[tauri::command]
pub(crate) async fn free_requests(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Option<openrouter_account::FreeRequests>, String> {
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::free_requests(&dir, &conversation_id, nyx_core::now_ms()))
        .await
}

/// Whether this computer's own model could take a message now.
#[tauri::command]
pub(crate) async fn local_model_ready() -> Result<bool, String> {
    off_main(nyx_agent::route::local::on_device_installed_ready).await
}

/// Picks Auto ("auto"), "Free — automatic" ("free") or one OpenRouter model.
#[tauri::command]
pub(crate) async fn pick_openrouter_model(
    state: State<'_, ShellState>,
    choice: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::pick(&dir, &choice)).await?
}

/// Reads OpenRouter's list of free models; `due` only when it is old. Asks
/// nothing of a model.
#[tauri::command]
pub(crate) async fn refresh_openrouter_models(
    state: State<'_, ShellState>,
    due: bool,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::refresh_models(&dir, due)).await?
}

/// Whether free models that keep prompts, but don't train on them, may answer.
#[tauri::command]
pub(crate) async fn set_openrouter_retain(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::set_retain(&dir, on)).await?
}

/// Whether Auto may answer with free cloud models to save cost.
#[tauri::command]
pub(crate) async fn set_free_cloud(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::set_free_cloud(&dir, on)).await?
}

/// Keep free models' answers to repeated tasks, or stop.
#[tauri::command]
pub(crate) async fn set_reuse_saved_answers(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::set_reuse_answers(&dir, on)).await?
}

/// Drop the answers kept for repeated tasks.
#[tauri::command]
pub(crate) async fn clear_saved_answers(
    state: State<'_, ShellState>,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::clear_saved_answers(&dir)).await?
}

/// Whether to ask about free cloud models, which happens once per person.
#[tauri::command]
pub(crate) async fn ask_free_cloud(
    state: State<'_, ShellState>,
) -> Result<openrouter_account::FreeCloudAsk, String> {
    let dir = state.config_dir.clone();
    off_main(move || openrouter_account::ask_free_cloud(&dir)).await?
}

/// ChatGPT plan status: signed in or not, whether OpenAI is allowed, models.
#[tauri::command]
pub(crate) async fn chatgpt_plan_status(
    state: State<'_, ShellState>,
) -> Result<nyx_agent::chatgpt_plan::PlanStatus, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || nyx_agent::chatgpt_plan::status(&dir)).await
}

/// Opens the ChatGPT sign-in page, or hands back the link of the one that waits.
#[tauri::command]
pub(crate) async fn start_chatgpt_sign_in(
    state: State<'_, ShellState>,
) -> Result<chatgpt_sign_in::SignInStarted, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || chatgpt_sign_in::start(&dir, opener::open)).await?
}

/// Waits for the ChatGPT browser sign-in to end.
#[tauri::command]
pub(crate) async fn wait_chatgpt_sign_in() -> Result<nyx_agent::chatgpt_plan::PlanStatus, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    off_main(chatgpt_sign_in::wait).await?
}

#[tauri::command]
pub(crate) async fn chatgpt_sign_in_status() -> Result<chatgpt_sign_in::SignInStatus, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    off_main(chatgpt_sign_in::status).await
}

#[tauri::command]
pub(crate) async fn stop_chatgpt_sign_in() -> Result<(), String> {
    off_main(chatgpt_sign_in::stop).await
}

/// Allow OpenAI so plan chats can leave this computer. The click is the user's.
#[tauri::command]
pub(crate) async fn allow_chatgpt_plan(
    state: State<'_, ShellState>,
) -> Result<nyx_agent::chatgpt_plan::PlanStatus, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        nyx_agent::chatgpt_plan::allow(&dir, nyx_agent::harness::UserClick::from_click())?;
        Ok(nyx_agent::chatgpt_plan::status(&dir))
    })
    .await?
}

/// Revokes the refresh token and clears the keyring session.
#[tauri::command]
pub(crate) async fn sign_out_chatgpt_plan(
    state: State<'_, ShellState>,
) -> Result<nyx_agent::chatgpt_plan::PlanStatus, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        nyx_agent::chatgpt_plan::sign_out(&dir)?;
        Ok(nyx_agent::chatgpt_plan::status(&dir))
    })
    .await?
}

/// Allows a provider's destination so Auto can use its models.
#[tauri::command]
pub(crate) async fn allow_ai_provider(
    state: State<'_, ShellState>,
    id: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || ai_models::allow(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn remove_ai_provider(
    state: State<'_, ShellState>,
    id: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || ai_models::remove_provider(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn bench_ai_model(
    state: State<'_, ShellState>,
    target: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || ai_models::bench_model(&dir, &target)).await?
}

#[tauri::command]
pub(crate) async fn unbench_ai_model(
    state: State<'_, ShellState>,
    id: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || ai_models::unbench_model(&dir, &id)).await?
}

/// Settings → AI models → Web search: the backend, SearXNG URL, and optional OpenRouter opt-in.
#[tauri::command]
pub(crate) async fn save_web_search(
    state: State<'_, ShellState>,
    backend: String,
    searxng_url: String,
    openrouter_web_search: Option<bool>,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        ai_models::save_web_search_with(&dir, &backend, &searxng_url, openrouter_web_search)
    })
    .await?
}

/// Settings → AI models → Web search: the Brave Search key, to the keyring.
#[tauri::command]
pub(crate) async fn save_brave_key(
    state: State<'_, ShellState>,
    key: String,
) -> Result<ai_models::AiModelsView, String> {
    capabilities::needs(capabilities::current().local_ai, "AI models")?;
    let dir = state.config_dir.clone();
    off_main(move || ai_models::save_brave_key(&dir, &key)).await?
}

#[tauri::command]
pub(crate) async fn get_local_ai(
    state: State<'_, ShellState>,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::refreshed(&dir)).await
}

#[tauri::command]
pub(crate) async fn rescan_local_ai(
    state: State<'_, ShellState>,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::rescan(&dir)).await
}

#[tauri::command]
pub(crate) async fn save_local_ai(
    state: State<'_, ShellState>,
    config: local_ai::LocalAiConfig,
    reload: Option<bool>,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        if reload == Some(true) {
            local_ai::save_and_reload(&dir, config)
        } else {
            local_ai::save_view(&dir, config)
        }
    })
    .await?
}

#[tauri::command]
pub(crate) async fn reset_local_ai(
    state: State<'_, ShellState>,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::reset(&dir)).await?
}

#[tauri::command]
pub(crate) async fn check_model_file(
    state: State<'_, ShellState>,
    path: String,
) -> Result<local_ai::FileRow, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::check_file(&dir, &path)).await?
}

#[tauri::command]
pub(crate) async fn set_local_dynamic(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::set_dynamic(&dir, on)).await?
}

/// Settings → Local AI → Include a dedicated local coding model.
#[tauri::command]
pub(crate) async fn set_local_coding(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<model_library::LibraryView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || model_library::set_coding(&dir, on)).await?
}

/// Settings → Local AI → Use Local AI on this computer.
#[tauri::command]
pub(crate) async fn set_local_use(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        local_use::set(&dir, on)?;
        Ok(local_ai::refreshed(&dir))
    })
    .await?
}

/// Settings → Local AI → Tidy typos on this computer.
#[tauri::command]
pub(crate) async fn set_prompt_tidy(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        prompt_tidy::set(&dir, on)?;
        Ok(local_ai::refreshed(&dir))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn set_local_keep_loaded(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::set_keep_loaded(&dir, on)).await
}

/// Settings → Local AI → model selector (empty = Auto).
#[tauri::command]
pub(crate) async fn set_local_preferred(
    state: State<'_, ShellState>,
    preferred: String,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::set_preferred(&dir, &preferred)).await?
}

#[tauri::command]
pub(crate) async fn apply_memory_fix(
    state: State<'_, ShellState>,
    fix: nyx_agent::route::local_oom::MemoryFix,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::apply_memory_fix(&dir, fix)).await?
}

#[tauri::command]
pub(crate) async fn unload_local_model(
    state: State<'_, ShellState>,
) -> Result<local_ai::LocalAiView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::unload_now(&dir)).await
}

#[tauri::command]
pub(crate) async fn get_model_library(
    state: State<'_, ShellState>,
) -> Result<model_library::LibraryView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || model_library::view(&dir)).await
}

#[tauri::command]
pub(crate) async fn download_models(
    app: AppHandle,
    state: State<'_, ShellState>,
    ids: Vec<String>,
) -> Result<model_library::LibraryView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || model_library::download(app, dir, ids)).await?
}

#[tauri::command]
pub(crate) fn pause_model_downloads() -> Result<(), String> {
    model_library::pause()
}

#[tauri::command]
pub(crate) fn cancel_model_downloads() -> Result<(), String> {
    model_library::cancel()
}

#[tauri::command]
pub(crate) async fn remove_library_model(
    state: State<'_, ShellState>,
    id: String,
) -> Result<model_library::LibraryView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || model_library::remove(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn remove_retired_model(
    state: State<'_, ShellState>,
    file: String,
) -> Result<model_library::LibraryView, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || model_library::remove_retired(&dir, &file)).await?
}

#[tauri::command]
pub(crate) async fn search_hf_gguf(
    query: String,
    limit: Option<usize>,
) -> Result<Vec<model_library::HfHit>, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    off_main(move || model_library::search_hf(&query, limit.unwrap_or(20))).await?
}

#[tauri::command]
pub(crate) async fn list_hf_gguf_files(
    state: State<'_, ShellState>,
    repo: String,
) -> Result<Vec<model_library::HfFileRow>, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || model_library::hf_files(&dir, &repo)).await?
}

#[tauri::command]
pub(crate) async fn download_hf_gguf(
    app: AppHandle,
    state: State<'_, ShellState>,
    repo: String,
    path: String,
) -> Result<String, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || model_library::download_hf(&app, &dir, &repo, &path)).await?
}

#[tauri::command]
pub(crate) async fn run_local_speed_test(state: State<'_, ShellState>) -> Result<String, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::speed_test(&dir)).await?
}

#[tauri::command]
pub(crate) async fn compare_local_engines(state: State<'_, ShellState>) -> Result<String, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_ai::compare_engines(&dir)).await?
}

#[tauri::command]
pub(crate) async fn start_local_engine_download(
    app: AppHandle,
    state: State<'_, ShellState>,
    standard: Option<bool>,
) -> Result<local_engine::EngineInfo, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_engine::start_engine(app, dir, standard == Some(true))).await?
}

#[tauri::command]
pub(crate) fn cancel_local_engine_download() -> Result<(), String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    local_engine::cancel_engine()
}

#[tauri::command]
pub(crate) async fn start_local_drafter_download(
    app: AppHandle,
    state: State<'_, ShellState>,
    target_id: String,
) -> Result<Option<local_engine::DraftOffer>, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_engine::start_drafter(app, dir, target_id)).await?
}

#[tauri::command]
pub(crate) fn cancel_local_drafter_download() -> Result<(), String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    local_engine::cancel_drafter()
}
