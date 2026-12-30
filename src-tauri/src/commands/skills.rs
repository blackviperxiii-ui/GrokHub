//! Playbook, plugin, and skill management IPC commands.

use tauri::State;

use crate::{
    capabilities, chat_client, off_main, off_main_in_turn, playbook_draft, playbooks, plugins,
    skill_install, skills, workspace, ShellState,
};

#[tauri::command]
pub(crate) async fn get_playbooks(state: State<'_, ShellState>) -> Result<playbooks::Page, String> {
    let dir = state.config_dir.clone();
    off_main(move || playbooks::load(&dir)).await
}

/// Returns the saved playbook's name with the page.
#[tauri::command]
pub(crate) async fn save_playbook(
    state: State<'_, ShellState>,
    text: String,
) -> Result<(String, playbooks::Page), String> {
    let dir = state.config_dir.clone();
    off_main_in_turn(move || {
        let name = playbooks::save(&dir, &text)?;
        Ok((name, playbooks::load(&dir)))
    })
    .await?
}

/// Writes a playbook from a plain description for the editor to open. Nothing
/// is saved: Save still goes through [`save_playbook`]'s checks.
#[tauri::command]
pub(crate) async fn draft_playbook(
    state: State<'_, ShellState>,
    request_id: String,
    description: String,
) -> Result<playbook_draft::Draft, String> {
    let job = playbook_draft::begin(&request_id);
    let dir = state.config_dir.clone();
    off_main(move || {
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        nyx_agent::route::host::sync(&dir);
        let (client, _) = chat_client(&dir)?;
        playbook_draft::draft(&dir, &description, job.cancel(), &client)
    })
    .await?
}

/// Stops the draft `request_id` asked for; its reply is thrown away.
#[tauri::command]
pub(crate) async fn cancel_playbook_draft(request_id: String) {
    playbook_draft::cancel(&request_id);
}

/// Returns the copy's id with the page, so the editor can open it.
#[tauri::command]
pub(crate) async fn duplicate_playbook(
    state: State<'_, ShellState>,
    id: String,
) -> Result<(String, playbooks::Page), String> {
    let dir = state.config_dir.clone();
    off_main_in_turn(move || {
        let copy = playbooks::duplicate(&dir, &id)?;
        Ok((copy, playbooks::load(&dir)))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn reset_playbook(
    state: State<'_, ShellState>,
    id: String,
) -> Result<playbooks::Page, String> {
    let dir = state.config_dir.clone();
    off_main_in_turn(move || {
        playbooks::reset(&dir, &id)?;
        Ok(playbooks::load(&dir))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn get_plugins(state: State<'_, ShellState>) -> Result<plugins::Page, String> {
    capabilities::needs(capabilities::current().plugins, "Plugins")?;
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || plugins::load(&dir, &workspace)).await
}

#[tauri::command]
pub(crate) async fn plugin_act(
    state: State<'_, ShellState>,
    name: String,
    act: plugins::Act,
) -> Result<plugins::Page, String> {
    capabilities::needs(capabilities::current().plugins, "Plugins")?;
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || plugins::act(&dir, &workspace, &name, act)).await
}

#[tauri::command]
pub(crate) async fn install_plugin(
    state: State<'_, ShellState>,
    source: String,
    sha: Option<String>,
) -> Result<plugins::Page, String> {
    capabilities::needs(capabilities::current().plugins, "Plugins")?;
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || plugins::install(&dir, &workspace, &source, sha.as_deref())).await
}

#[tauri::command]
pub(crate) async fn fetch_plugin_market(
    state: State<'_, ShellState>,
    url: String,
) -> Result<plugins::Market, String> {
    capabilities::needs(capabilities::current().plugins, "Plugins")?;
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    off_main(move || plugins::fetch_market(&dir, &workspace, &url)).await
}

#[tauri::command]
pub(crate) async fn get_skills(state: State<'_, ShellState>) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::load(&dir, &workspace, home.as_deref())).await
}

/// Switch a listed skill on or off for chat. Desktop only.
#[tauri::command]
pub(crate) async fn set_skill_on(
    state: State<'_, ShellState>,
    name: String,
    on: bool,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::set_on(&dir, &workspace, home.as_deref(), &name, on)).await?
}

/// Make a cabin skill from a name and what it should do. Desktop only.
#[tauri::command]
pub(crate) async fn create_skill(
    state: State<'_, ShellState>,
    name: String,
    what: String,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::create(&dir, &workspace, home.as_deref(), &name, &what)).await?
}

/// The fields Edit shows for a cabin skill. Desktop only.
#[tauri::command]
pub(crate) async fn get_skill_detail(
    state: State<'_, ShellState>,
    name: String,
) -> Result<skills::Detail, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::detail(&dir, &workspace, home.as_deref(), &name)).await?
}

/// Edit a cabin skill's description, trigger and steps. Desktop only.
#[tauri::command]
pub(crate) async fn edit_skill(
    state: State<'_, ShellState>,
    name: String,
    description: String,
    trigger: String,
    instructions: String,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || {
        skills::edit(
            &dir,
            &workspace,
            home.as_deref(),
            &name,
            &description,
            &trigger,
            &instructions,
        )
    })
    .await?
}

/// The page names the skill; the shell finds its folder itself.
#[tauri::command]
pub(crate) async fn open_skill_folder(
    state: State<'_, ShellState>,
    source: skills::Source,
    name: String,
) -> Result<(), String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || {
        skills::folder(&dir, &workspace, home.as_deref(), source, &name)
            .and_then(|folder| skills::open_folder(&folder))
    })
    .await?
}

/// Skills Hub search across ClawHub, SkillsSH, GitHub, and well-known hosts.
#[tauri::command]
pub(crate) async fn search_skills_hub(query: String) -> Result<Vec<skills::HubHit>, String> {
    off_main(move || skills::hub_search(&query)).await?
}

/// Install a Skills Hub hit into cabin skills (959 scanner + quarantine).
#[tauri::command]
pub(crate) async fn install_skills_hub(
    state: State<'_, ShellState>,
    source: String,
    id: String,
    name: String,
    description: String,
) -> Result<skills::HubInstall, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || {
        skills::hub_install(
            &dir,
            &workspace,
            home.as_deref(),
            &source,
            &id,
            &name,
            &description,
        )
    })
    .await?
}

/// Curated Skills Library catalog and packs (Everyday Life Pack, categories, install state).
#[tauri::command]
pub(crate) async fn get_skill_library(
    state: State<'_, ShellState>,
) -> Result<skills::LibraryPage, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::library(&dir, &workspace, home.as_deref())).await
}

/// Install a single skill from the curated Skills Library through the 959 scanner. Desktop only.
#[tauri::command]
pub(crate) async fn install_library_skill(
    state: State<'_, ShellState>,
    id: String,
) -> Result<skills::LibraryInstall, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::install_library_item(&dir, &workspace, home.as_deref(), &id)).await?
}

/// Install an entire curated skill pack (e.g. Everyday Life Pack). Desktop only.
#[tauri::command]
pub(crate) async fn install_library_pack(
    state: State<'_, ShellState>,
    pack_id: String,
) -> Result<skills::LibraryInstall, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::install_library_pack(&dir, &workspace, home.as_deref(), &pack_id))
        .await?
}

/// Unified Skills & Knowledge Packs store catalog. Desktop only.
#[tauri::command]
pub(crate) async fn get_store_catalog(
    state: State<'_, ShellState>,
) -> Result<skills::StoreCatalogPage, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::store_catalog(&dir, &workspace, home.as_deref())).await
}

/// One-tap install or update of a verified store catalog item. Desktop only.
#[tauri::command]
pub(crate) async fn install_store_item(
    state: State<'_, ShellState>,
    id: String,
) -> Result<skills::StoreActionOutcome, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::store_install_or_update(&dir, &workspace, home.as_deref(), &id))
        .await?
}

/// One-click rollback of a store skill, skill pack, or knowledge pack. Desktop only.
#[tauri::command]
pub(crate) async fn rollback_store_item(
    state: State<'_, ShellState>,
    id: String,
) -> Result<skills::StoreActionOutcome, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || {
        skills::store_rollback(&dir, &workspace, home.as_deref(), &id, || {
            nyx_agent::harness::UndoAsk::from_click()
        })
    })
    .await?
}

/// One-click remove/archive of an installed store item. Desktop only.
#[tauri::command]
pub(crate) async fn remove_store_item(
    state: State<'_, ShellState>,
    id: String,
) -> Result<skills::StoreActionOutcome, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::store_remove(&dir, &workspace, home.as_deref(), &id)).await?
}

/// Preview a `loadout://skill/install?identifier=` target (source + destination).
#[tauri::command]
pub(crate) async fn preview_skill_install(
    state: State<'_, ShellState>,
    identifier: String,
) -> Result<nyx_core::SkillInstallPreview, String> {
    let dir = state.config_dir.clone();
    off_main(move || skills::preview_install(&dir, &identifier)).await?
}

/// Install after the confirm dialog. Runs the skill safety scanner.
#[tauri::command]
pub(crate) async fn confirm_skill_install(
    state: State<'_, ShellState>,
    identifier: String,
) -> Result<skills::LinkInstall, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || {
        let done = skills::confirm_install(&dir, &workspace, home.as_deref(), &identifier)?;
        skill_install::set_pending(None);
        Ok(done)
    })
    .await?
}

/// Pending deep-link offer (cold start may land before the UI listens).
#[tauri::command]
pub(crate) fn take_skill_install_offer() -> Option<nyx_core::SkillInstallPreview> {
    skill_install::take_pending()
}

#[tauri::command]
pub(crate) async fn archive_skill(
    state: State<'_, ShellState>,
    name: String,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::archive(&dir, &workspace, home.as_deref(), &name)).await?
}

#[tauri::command]
pub(crate) async fn remove_chat_skill(
    state: State<'_, ShellState>,
    name: String,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::remove_chat(&dir, &workspace, home.as_deref(), &name)).await?
}

#[tauri::command]
pub(crate) async fn restore_chat_skill(
    state: State<'_, ShellState>,
    name: String,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::restore_chat(&dir, &workspace, home.as_deref(), &name)).await?
}

#[tauri::command]
pub(crate) async fn restore_skill(
    state: State<'_, ShellState>,
    name: String,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::restore(&dir, &workspace, home.as_deref(), &name)).await?
}

#[tauri::command]
pub(crate) async fn set_skill_pinned(
    state: State<'_, ShellState>,
    name: String,
    pinned: bool,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::set_pinned(&dir, &workspace, home.as_deref(), &name, pinned)).await?
}

#[tauri::command]
pub(crate) async fn set_skill_locked(
    state: State<'_, ShellState>,
    name: String,
    locked: bool,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::set_locked(&dir, &workspace, home.as_deref(), &name, locked)).await?
}

#[tauri::command]
pub(crate) async fn set_skill_curator_enabled(
    state: State<'_, ShellState>,
    enabled: bool,
) -> Result<skills::Page, String> {
    let (dir, workspace) = (state.config_dir.clone(), workspace(&state));
    let home = nyx_core::user_home();
    off_main(move || skills::set_curator_enabled(&dir, &workspace, home.as_deref(), enabled))
        .await?
}
