//! Library, Battle.net, game companion, Steam/game integrations, and Mods IPC commands.

use std::path::Path;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

#[cfg(desktop)]
use crate::living_wall;
use crate::{
    auto_fixes, battlenet, capabilities, current, game_companion, game_watch, games, library,
    local_model_checks, mods, off_main, pc_health, priority_tier, steam_checks, ShellState,
};

#[tauri::command]
pub(crate) async fn get_library() -> Result<library::Page, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(|| library::page(nyx_core::steam::detect_root().as_deref())).await
}

#[tauri::command]
pub(crate) async fn library_cover(
    state: State<'_, ShellState>,
    app_id: u32,
    shape: library::Shape,
) -> Result<Option<String>, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let root = nyx_core::steam::detect_root();
        let net = library::LiveNet {
            config_dir: dir.clone(),
        };
        let now = nyx_core::now_ms() / 1000;
        library::cover(&dir, root.as_deref(), app_id, shape, &net, now)
    })
    .await
}

#[tauri::command]
pub(crate) async fn library_play(app_id: u32) -> Result<String, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || library::play(nyx_core::steam::detect_root().as_deref(), app_id)).await?
}

#[tauri::command]
pub(crate) async fn battlenet_cover(
    state: State<'_, ShellState>,
    product: String,
    shape: library::Shape,
) -> Result<Option<String>, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let root = nyx_core::steam::detect_root();
        let net = battlenet::CoverNet {
            config_dir: dir.clone(),
        };
        let now = nyx_core::now_ms() / 1000;
        battlenet::cover(&dir, root.as_deref(), &product, shape, &net, now)
    })
    .await
}

#[tauri::command]
pub(crate) async fn get_battlenet() -> Result<battlenet::Page, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(battlenet::page).await
}

#[tauri::command]
pub(crate) async fn battlenet_play(product: String) -> Result<String, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || {
        let games = nyx_core::battlenet::detect();
        battlenet::play(&games, &product)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn battlenet_open_folder(product: String) -> Result<String, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || {
        let games = nyx_core::battlenet::detect();
        battlenet::open_folder(&games, &product)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn companion_frame(
    state: State<'_, ShellState>,
    note_id: u32,
    last_played: u64,
    steam_app_id: Option<u32>,
) -> Result<game_companion::Frame, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let news = steam_app_id.and_then(|id| game_companion::steam_news(id, last_played));
        game_companion::frame(&dir, note_id, steam_app_id, news)
    })
    .await
}

/// The note chips come from the game companion (Pulse) as well as the
/// Library's game page, so either one lets a note be read and saved.
fn notes_allowed() -> Result<(), String> {
    let caps = capabilities::current();
    capabilities::needs(caps.library || caps.pulse, "Library")
}

#[tauri::command]
pub(crate) async fn companion_set_note(
    app: AppHandle,
    state: State<'_, ShellState>,
    app_id: u32,
    text: String,
) -> Result<String, String> {
    notes_allowed()?;
    let dir = state.config_dir.clone();
    let saved = off_main(move || game_companion::set_note(&dir, app_id, &text)).await??;
    // A saved note answers the closed game's offer.
    if game_companion::lock(&state.game_session).noted(app_id) {
        let _ = app.emit(game_companion::EVENT, ());
    }
    Ok(saved)
}

/// The note dialog's game name and saved note.
#[tauri::command]
pub(crate) async fn companion_note(
    state: State<'_, ShellState>,
    app_id: u32,
) -> Result<game_companion::NoteFor, String> {
    notes_allowed()?;
    let dir = state.config_dir.clone();
    let session = game_companion::lock(&state.game_session).clone();
    off_main(move || {
        game_companion::note_for(&dir, &session, app_id, || {
            nyx_core::steam::detect_root()
                .map(|r| nyx_core::steam::read_library(&r))
                .unwrap_or_default()
        })
    })
    .await
}

/// Settings → Behavior → Game launch companion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CompanionSwitch {
    on: bool,
    ping: bool,
    /// What the last change did; empty on a read.
    note: String,
}

fn companion_switch(dir: &std::path::Path, note: String) -> CompanionSwitch {
    let s = game_companion::load(dir);
    CompanionSwitch {
        on: s.on,
        ping: s.ping,
        note,
    }
}

#[tauri::command]
pub(crate) async fn get_game_companion(
    state: State<'_, ShellState>,
) -> Result<CompanionSwitch, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        // The old desktop app's switch carries over before the first read.
        let _ = game_companion::migrate_legacy(&dir);
        companion_switch(&dir, String::new())
    })
    .await
}

/// Turns the companion on or off. Off forgets the session at once, so its
/// note chips leave the rows without waiting for the next sample.
pub(crate) fn turn_companion(
    app: &AppHandle,
    state: &ShellState,
    on: bool,
) -> Result<String, String> {
    let note = game_companion::set(&state.config_dir, on)?;
    if !on && game_companion::lock(&state.game_session).clear() {
        let _ = app.emit(game_companion::EVENT, ());
    }
    Ok(note)
}

#[tauri::command]
pub(crate) async fn set_game_companion(
    app: AppHandle,
    state: State<'_, ShellState>,
    on: bool,
) -> Result<CompanionSwitch, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let state = app.state::<ShellState>();
        let note = turn_companion(&app, &state, on)?;
        Ok(companion_switch(&dir, note))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn set_game_companion_ping(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<CompanionSwitch, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let note = game_companion::set_ping(&dir, on)?;
        Ok(companion_switch(&dir, note))
    })
    .await?
}

#[tauri::command]
pub(crate) async fn get_game_watch(
    state: State<'_, ShellState>,
) -> Result<game_watch::GameWatch, String> {
    let dir = state.config_dir.clone();
    off_main(move || game_watch::read(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_game_watch(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<game_watch::GameWatch, String> {
    let dir = state.config_dir.clone();
    off_main(move || game_watch::set(&dir, on, None, nyx_core::game_watch_gsi::GSI_PORT)).await?
}

/// Settings → Account → Priority service tier: off until switched on.
#[tauri::command]
pub(crate) async fn get_priority_service_tier(
    state: State<'_, ShellState>,
) -> Result<priority_tier::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || priority_tier::view(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_priority_service_tier(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<priority_tier::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || priority_tier::set(&dir, on)).await?
}

/// Settings → Behavior → Living wall: off until switched on.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn get_living_wall(
    state: State<'_, ShellState>,
) -> Result<living_wall::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || living_wall::view(&dir)).await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn set_living_wall(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<living_wall::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || living_wall::set(&dir, on)).await?
}

/// Settings → Pulse: PC health while gaming, off until switched on.
#[tauri::command]
pub(crate) async fn get_pc_health(state: State<'_, ShellState>) -> Result<pc_health::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_health::view(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_pc_health(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<pc_health::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || pc_health::set_enabled(&dir, on)).await?
}

/// Settings → Pulse: fixes that run on their own and reminder notifications.
#[tauri::command]
pub(crate) async fn get_pulse_auto(
    state: State<'_, ShellState>,
) -> Result<auto_fixes::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || auto_fixes::view(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_pulse_auto_fix(
    state: State<'_, ShellState>,
    id: String,
    on: bool,
) -> Result<auto_fixes::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || auto_fixes::set_fix(&dir, &id, on)).await?
}

#[tauri::command]
pub(crate) async fn set_pulse_auto_pause(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<auto_fixes::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || auto_fixes::set_pause(&dir, on)).await?
}

#[tauri::command]
pub(crate) async fn set_proactive_reminders(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<auto_fixes::View, String> {
    let dir = state.config_dir.clone();
    off_main(move || auto_fixes::set_reminders(&dir, on)).await?
}

#[tauri::command]
pub(crate) async fn get_steam_pulse(
    state: State<'_, ShellState>,
) -> Result<steam_checks::SteamPulse, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || steam_checks::pulse_status(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_steam_achievements(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<steam_checks::SteamPulse, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || steam_checks::set_achievements(&dir, on)).await?
}

#[tauri::command]
pub(crate) async fn set_steam_wishlist(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<steam_checks::SteamPulse, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || steam_checks::set_wishlist(&dir, on)).await?
}

#[tauri::command]
pub(crate) async fn set_steam_wishlist_threshold(
    state: State<'_, ShellState>,
    threshold: String,
) -> Result<steam_checks::SteamPulse, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || steam_checks::set_threshold(&dir, &threshold)).await?
}

#[tauri::command]
pub(crate) async fn save_steam_id(
    state: State<'_, ShellState>,
    draft: String,
    use_local: bool,
) -> Result<steam_checks::SteamPulse, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || steam_checks::save_id(&dir, &draft, use_local)).await?
}

#[tauri::command]
pub(crate) async fn forget_steam_id(
    state: State<'_, ShellState>,
) -> Result<steam_checks::SteamPulse, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || steam_checks::forget_id(&dir)).await?
}

#[tauri::command]
pub(crate) async fn steam_check_now(
    state: State<'_, ShellState>,
    module: String,
) -> Result<steam_checks::SteamPulse, String> {
    capabilities::needs(capabilities::current().pulse, "Pulse")?;
    let dir = state.config_dir.clone();
    off_main(move || steam_checks::check_now(&dir, &module)).await?
}

#[tauri::command]
pub(crate) async fn get_local_model_news(
    state: State<'_, ShellState>,
) -> Result<local_model_checks::LocalModelNews, String> {
    let caps = capabilities::current();
    capabilities::needs(caps.pulse, "Pulse")?;
    capabilities::needs(caps.local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_model_checks::status(&dir)).await
}

#[tauri::command]
pub(crate) async fn set_local_model_news(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<local_model_checks::LocalModelNews, String> {
    let caps = capabilities::current();
    capabilities::needs(caps.pulse, "Pulse")?;
    capabilities::needs(caps.local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_model_checks::set_on(&dir, on)).await?
}

#[tauri::command]
pub(crate) async fn local_model_news_check_now(
    state: State<'_, ShellState>,
) -> Result<local_model_checks::LocalModelNews, String> {
    let caps = capabilities::current();
    capabilities::needs(caps.pulse, "Pulse")?;
    capabilities::needs(caps.local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_model_checks::check_now(&dir)).await?
}

#[tauri::command]
pub(crate) async fn game_wow(state: State<'_, ShellState>) -> Result<games::WowView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::wow_view(game_watch::is_on(&dir))).await
}

#[tauri::command]
pub(crate) async fn game_wow_addon(
    install: String,
    flavor: String,
    action: String,
) -> Result<games::WowView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || {
        let verified = games::verify_wow_install(Path::new(&install))?;
        games::wow_addon_action(&verified, &flavor, &action)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn game_gw2(state: State<'_, ShellState>) -> Result<games::Gw2View, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::gw2_view(&dir, nyx_core::now_ms())).await
}

#[tauri::command]
pub(crate) async fn game_gw2_refresh(
    state: State<'_, ShellState>,
) -> Result<games::Gw2View, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::gw2_refresh(&dir, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_gw2_save_key(
    state: State<'_, ShellState>,
    key: String,
) -> Result<games::Gw2View, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::gw2_save_key(&dir, &key, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_gw2_remove_key(
    state: State<'_, ShellState>,
) -> Result<games::Gw2View, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::gw2_remove_key(&dir, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_eso() -> Result<games::EsoView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(|| games::eso_view(nyx_core::steam::detect_root().as_deref())).await
}

#[tauri::command]
pub(crate) async fn game_eso_addon(dir: String, install: bool) -> Result<games::EsoView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || {
        let verified = games::verify_eso_dir(Path::new(&dir))?;
        games::eso_addon_action(&verified, install)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn game_osrs(state: State<'_, ShellState>) -> Result<games::OsrsView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::osrs_view(&dir, nyx_core::now_ms())).await
}

#[tauri::command]
pub(crate) async fn game_osrs_save(
    state: State<'_, ShellState>,
    name: String,
    kind: String,
) -> Result<games::OsrsView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::osrs_save(&dir, &name, &kind, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_osrs_forget(
    state: State<'_, ShellState>,
) -> Result<games::OsrsView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::osrs_forget(&dir, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_osrs_refresh(
    state: State<'_, ShellState>,
) -> Result<games::OsrsView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::osrs_refresh(&dir, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_destiny(
    state: State<'_, ShellState>,
) -> Result<games::DestinyView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::destiny_view(&dir, nyx_core::now_ms())).await
}

#[tauri::command]
pub(crate) async fn game_destiny_refresh(
    state: State<'_, ShellState>,
) -> Result<games::DestinyView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::destiny_refresh(&dir, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_destiny_save_key(
    state: State<'_, ShellState>,
    key: String,
) -> Result<games::DestinyView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::destiny_save_key(&dir, &key, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_destiny_save_name(
    state: State<'_, ShellState>,
    name: String,
) -> Result<games::DestinyView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::destiny_save_name(&dir, &name, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_destiny_remove(
    state: State<'_, ShellState>,
) -> Result<games::DestinyView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    let dir = state.config_dir.clone();
    off_main(move || games::destiny_remove(&dir, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn game_poe(app_id: u32) -> Result<games::PoeView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || games::poe_view(app_id)).await
}

#[tauri::command]
pub(crate) async fn game_elite() -> Result<games::EliteView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(games::elite_view).await
}

#[tauri::command]
pub(crate) async fn game_factorio() -> Result<games::FactorioView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(games::factorio_view).await
}

#[tauri::command]
pub(crate) async fn game_factorio_mod(
    dir: String,
    install: bool,
) -> Result<games::FactorioView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || {
        let verified = games::verify_factorio_dir(Path::new(&dir))?;
        games::factorio_mod_action(&verified, install)
    })
    .await?
}

#[tauri::command]
pub(crate) async fn game_stardew() -> Result<games::StardewView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(games::stardew_view).await
}

#[tauri::command]
pub(crate) async fn game_minecraft() -> Result<games::MinecraftView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(games::minecraft_view).await
}

#[tauri::command]
pub(crate) async fn game_rl() -> Result<games::RocketLeagueView, String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(games::rocket_league_view).await
}
/// Home's Squad tile: open Steam's own friends list.
#[tauri::command]
pub(crate) async fn library_friends() -> Result<(), String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || library::open_friends(nyx_core::steam::detect_root().as_deref())).await?
}

/// Home's Clips tile: Steam's Settings, where Game Recording turns on.
#[tauri::command]
pub(crate) async fn library_steam_settings() -> Result<(), String> {
    capabilities::needs(capabilities::current().library, "Library")?;
    off_main(move || library::open_settings(nyx_core::steam::detect_root().as_deref())).await?
}

/// The Mods rail. Starts a discovery sweep and For you's due fetches in the
/// background when they are due and Offline only is off.
#[tauri::command]
pub(crate) async fn mods_games(
    state: State<'_, ShellState>,
    refresh: Option<bool>,
) -> Result<mods::GamesView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    let adult_ok = current(&state).adults_on();
    let force = refresh.unwrap_or(false);
    off_main(move || {
        let now_ms = nyx_core::now_ms();
        let rail = if force {
            mods::rail_refresh(now_ms)
        } else {
            mods::rail_now(now_ms)
        };
        let offline = nyx_core::offline::enabled();
        if !offline {
            let client = mods::client(&dir);
            mods::sweep_if_due(dir.clone(), client.clone(), &rail, now_ms);
            mods::refresh_pools(dir.clone(), client, &rail, now_ms);
        }
        let store = nyx_core::mods::discover::Store::load(&dir);
        let prefs = nyx_core::mods::suggest::Prefs::load(&dir);
        mods::games_view(
            &rail,
            &store,
            &prefs,
            adult_ok,
            offline,
            mods::sweeping(),
            now_ms / 1000,
        )
    })
    .await
}

/// One page of a game's Popular, Trending or Updated list on one source.
#[tauri::command]
pub(crate) async fn mods_browse(
    state: State<'_, ShellState>,
    game: String,
    source: String,
    list: String,
    page: u32,
) -> Result<mods::PageView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    let adult_ok = current(&state).adults_on();
    off_main(move || {
        let now_ms = nyx_core::now_ms();
        let (_, src) = mods::game_source(&mods::rail_now(now_ms), &game, &source)?;
        let mut q = nyx_core::mods::Query::browse(mods::browse_of(&list)?);
        q.page = page;
        let offline = nyx_core::offline::enabled();
        Ok(mods::search(
            &mods::client(&dir),
            &game,
            src,
            &q,
            adult_ok,
            offline,
            now_ms,
        ))
    })
    .await?
}

/// One page of a search for one game on one source.
#[tauri::command]
pub(crate) async fn mods_search(
    state: State<'_, ShellState>,
    game: String,
    source: String,
    text: String,
    page: u32,
) -> Result<mods::PageView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    let adult_ok = current(&state).adults_on();
    off_main(move || {
        let now_ms = nyx_core::now_ms();
        let (_, src) = mods::game_source(&mods::rail_now(now_ms), &game, &source)?;
        let mut q = nyx_core::mods::Query::search(text.trim());
        q.page = page;
        let offline = nyx_core::offline::enabled();
        Ok(mods::search(
            &mods::client(&dir),
            &game,
            src,
            &q,
            adult_ok,
            offline,
            now_ms,
        ))
    })
    .await?
}

/// One page of a game's New finds; opening it marks them seen.
#[tauri::command]
pub(crate) async fn mods_new_finds(
    state: State<'_, ShellState>,
    game: String,
    source: String,
    page: u32,
) -> Result<mods::PageView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    let adult_ok = current(&state).adults_on();
    off_main(move || {
        let now_ms = nyx_core::now_ms();
        let (_, src) = mods::game_source(&mods::rail_now(now_ms), &game, &source)?;
        Ok(mods::new_finds(
            &dir,
            &game,
            src,
            page,
            adult_ok,
            now_ms / 1000,
        ))
    })
    .await?
}

/// The For you cards.
#[tauri::command]
pub(crate) async fn mods_for_you(
    state: State<'_, ShellState>,
) -> Result<Vec<mods::ForYouRow>, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    let adult_ok = current(&state).adults_on();
    off_main(move || {
        let now_ms = nyx_core::now_ms();
        let rail = mods::rail_now(now_ms);
        let root = nyx_core::steam::detect_root();
        let client = mods::client(&dir);
        let picked = mods::for_you(
            &dir,
            &client,
            &rail,
            adult_ok,
            root.as_deref(),
            now_ms / 1000,
        );
        mods::for_you_rows(&rail, &picked)
    })
    .await
}

/// "Not for me" on a For you card: that mod never shows there again.
#[tauri::command]
pub(crate) async fn mods_not_for_me(
    state: State<'_, ShellState>,
    source: String,
    id: String,
) -> Result<(), String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        let src = nyx_core::mods::Source::from_id(&source)
            .ok_or_else(|| format!("No source {source}."))?;
        mods::change_prefs(&dir, |p| {
            p.not_interested
                .insert(nyx_core::mods::suggest::key(src, &id));
        })
    })
    .await?
}

/// Hide or show For you's suggestions for one game.
#[tauri::command]
pub(crate) async fn mods_hide_game(
    state: State<'_, ShellState>,
    game: String,
    hidden: bool,
) -> Result<(), String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    off_main(move || {
        mods::change_prefs(&dir, |p| {
            if hidden {
                p.hidden_games.insert(game);
            } else {
                p.hidden_games.remove(&game);
            }
        })
    })
    .await?
}
