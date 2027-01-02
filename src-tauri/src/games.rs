//! Per-game companion screens for the Library slot (cards 712–713).
//!
//! Thin wrappers over `nyx_core::{wow_addon, wow_saved, game_watch_wow,
//! gw2_api, eso_addon, osrs_hiscores, battlenet, destiny_api, game_watch_poe,
//! game_watch_elite, factorio_mod, factorio_state, stardew_saves,
//! game_watch_minecraft, game_watch_rl}`. View models mirror the cabin's
//! wording. A typed API key goes straight into the OS keychain and never
//! appears in a response or cache file.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use nyx_agent::harness as hx;
use nyx_core::battlenet::{self as bnet, BnetGame, WowFlavor};
use nyx_core::brand;
use nyx_core::destiny_api::{
    self as d2, Call, DestinyProfile, FetchError as D2FetchError, SendError as D2SendError,
};
use nyx_core::eso_addon::{self as eso, AddonState as EsoAddonState};
use nyx_core::factorio_mod::{self as fmod, ModState as FactorioModState};
use nyx_core::factorio_state::{self as fstate, FactorioState};
use nyx_core::game_watch_elite as elite;
use nyx_core::game_watch_minecraft as mc;
use nyx_core::game_watch_poe::{self as poe, PoeGame};
use nyx_core::game_watch_rl as rl;
use nyx_core::game_watch_wow as wow_watch;
use nyx_core::gw2_api::{self as gw2, FetchError, GetError, Gw2Account};
use nyx_core::osrs_hiscores::{self as osrs, AccountType, OsrsSaved, OsrsStats};
use nyx_core::stardew_saves as stardew;
use nyx_core::wow_addon::{self as wow_addon, AddonState as WowAddonState};
use nyx_core::wow_saved::{self, WowSaved};
use serde::Serialize;

use crate::credential;

const GW2_KEYRING_ACCOUNT: &str = "gw2-api-key";
const D2_KEYRING_ACCOUNT: &str = "destiny2-api-key";
const GW2_OFFLINE: &str = "Offline only or the network guard held the Guild Wars 2 refresh back.";
const OSRS_OFFLINE: &str = "Offline only or the network guard held the hiscores refresh back.";
const D2_OFFLINE: &str = "Offline only or the network guard held the Destiny 2 refresh back.";
const WATCHER_OFF: &str = "Turn on the game watcher in Settings → Your PC → App & extras to follow boss pulls from WoW's own combat log (type /combatlog in game).";
const WOW_EMPTY_SAVED: &str =
    "Log in, then /reload or log out: WoW saves addon data then, and it shows here.";
const FACTORIO_WARNING: &str = "Any mod moves a save to Factorio's modded achievement track, so Steam achievements stop for saves played with it, and in multiplayer every player needs it. Best for single-player. Factorio asks you to enable it after install.";
const MINECRAFT_LAUNCHER_APP_ID: u32 = 1672970;

// --- WoW -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WowView {
    pub title: String,
    pub running: bool,
    pub caption: String,
    pub logging: Option<String>,
    pub watcher_note: Option<String>,
    pub flavors: Vec<WowFlavorRow>,
    pub install_all: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WowFlavorRow {
    pub install: String,
    pub flavor: String,
    pub label: String,
    pub addon_line: String,
    pub action: Option<String>,
    pub characters: Vec<String>,
    pub events: Vec<String>,
    pub empty_saved: Option<String>,
}

fn wow_addon_line(addon: &WowAddonState) -> String {
    let product = brand::product_name();
    match addon {
        WowAddonState::NotInstalled => format!("{product} addon not installed"),
        WowAddonState::Current { version } => format!("{product} addon {version}"),
        WowAddonState::Outdated { version } => {
            format!("{product} addon {version}, update ready")
        }
        WowAddonState::Foreign => {
            format!("Another addon named {} is installed", wow_addon::FOLDER)
        }
    }
}

/// Only Remove stays as a button: install and update run on their own.
fn wow_addon_button(addon: &WowAddonState) -> Option<&'static str> {
    match addon {
        WowAddonState::Current { .. } => Some("Remove addon"),
        WowAddonState::NotInstalled | WowAddonState::Outdated { .. } | WowAddonState::Foreign => {
            None
        }
    }
}

fn wow_recent_lines(saved: &WowSaved, max: usize) -> Vec<String> {
    saved
        .events
        .iter()
        .rev()
        .filter_map(|e| {
            let who = e.character.split('-').next().unwrap_or("");
            match e.kind.as_str() {
                "kill" => Some(format!("Killed {} ({who})", e.name)),
                "level" => e.level.map(|l| format!("{who} reached level {l}")),
                "achievement" if !e.name.is_empty() => Some(format!("{who} earned {}", e.name)),
                _ => None,
            }
        })
        .take(max)
        .collect()
}

fn wow_flavor_row(install: &Path, flavor: WowFlavor, sync: bool) -> (WowFlavorRow, bool) {
    let dir = flavor.dir(install);
    let changed = sync && wow_addon::sync(install, &dir).unwrap_or(false);
    let addon = wow_addon::state(&dir);
    let saved = wow_saved::read_flavor(&dir);
    let characters: Vec<String> = saved
        .characters
        .iter()
        .take(3)
        .map(wow_saved::character_line)
        .collect();
    let events = wow_recent_lines(&saved, 3);
    let empty_saved = if characters.is_empty() && events.is_empty() {
        Some(WOW_EMPTY_SAVED.to_string())
    } else {
        None
    };
    (
        WowFlavorRow {
            install: install.to_string_lossy().into_owned(),
            flavor: flavor.folder().to_string(),
            label: flavor.label().to_string(),
            addon_line: wow_addon_line(&addon),
            action: wow_addon_button(&addon).map(str::to_string),
            characters,
            events,
            empty_saved,
        },
        changed,
    )
}

fn wow_installs(games: &[BnetGame]) -> Vec<&BnetGame> {
    let mut seen = std::collections::BTreeSet::new();
    games
        .iter()
        .filter(|g| g.is_wow() && seen.insert(g.install.clone()))
        .collect()
}

/// Build the WoW companion view from detected Battle.net installs.
///
/// `running_dir` is the flavor folder currently running, when known.
pub fn wow_view_from(
    games: &[BnetGame],
    game_watch: bool,
    running_dir: Option<&Path>,
    now: SystemTime,
) -> WowView {
    build_wow_view(games, game_watch, running_dir, now, true)
}

/// The WoW view. `sync` installs or updates the addon in every flavor first.
fn build_wow_view(
    games: &[BnetGame],
    game_watch: bool,
    running_dir: Option<&Path>,
    now: SystemTime,
    sync: bool,
) -> WowView {
    let installs = wow_installs(games);
    let mut flavors = Vec::new();
    let mut labels = Vec::new();
    let mut changed = 0usize;
    for g in &installs {
        for f in bnet::wow_flavors(&g.install) {
            labels.push(f.label().to_string());
            let (row, did) = wow_flavor_row(&g.install, f, sync);
            if did {
                changed += 1;
            }
            flavors.push(row);
        }
    }
    let running = running_dir.is_some();
    let logging = if !game_watch {
        None
    } else if let Some(dir) = running_dir {
        let on = wow_watch::logging_since(dir, now - Duration::from_secs(600));
        Some(if on {
            "Combat log on: finished keys and boss pulls post to Pulse.".into()
        } else {
            format!(
                "Combat log off: type /combatlog in game so {} can follow keys and pulls.",
                brand::product_name()
            )
        })
    } else {
        None
    };
    let caption = if labels.is_empty() {
        "Battle.net".into()
    } else {
        let wine = installs.iter().any(|g| g.prefix.is_some());
        let joined = labels.join(", ");
        if wine {
            format!("{joined} · Battle.net in a Wine prefix")
        } else {
            format!("{joined} · Battle.net")
        }
    };
    let note = if changed == 0 {
        String::new()
    } else if changed == 1 {
        format!(
            "Updated the {} addon for WoW. Type /reload in game (restart WoW the first time so it loads).",
            brand::product_name()
        )
    } else {
        format!(
            "Updated the {} addon in {changed} WoW versions. Type /reload in game (restart WoW the first time so it loads).",
            brand::product_name()
        )
    };
    WowView {
        title: "WORLD OF WARCRAFT".into(),
        running,
        caption,
        logging,
        watcher_note: (!game_watch).then(|| WATCHER_OFF.to_string()),
        flavors,
        install_all: None,
        note,
    }
}

/// Live process sample for WoW (Linux `/proc`; empty elsewhere).
fn wow_running_dir(installs: &[&BnetGame]) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let mut procs = Vec::new();
        let Ok(rd) = std::fs::read_dir("/proc") else {
            return None;
        };
        for e in rd.flatten() {
            let pid = e.file_name();
            if !pid.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let base = e.path();
            let comm = std::fs::read_to_string(base.join("comm")).unwrap_or_default();
            let cmdline = std::fs::read(base.join("cmdline"))
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            procs.push((comm.trim().to_string(), cmdline));
        }
        let running = bnet::wow_running(&procs)?;
        installs
            .iter()
            .find_map(|g| bnet::running_flavor_dir(&g.install, running).map(|(_, d)| d))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = installs;
        None
    }
}

/// Live WoW companion read.
pub fn wow_view(game_watch: bool) -> WowView {
    let games = bnet::detect();
    let installs = wow_installs(&games);
    let running = wow_running_dir(&installs);
    wow_view_from(&games, game_watch, running.as_deref(), SystemTime::now())
}

fn parse_flavor(folder: &str) -> Option<WowFlavor> {
    WowFlavor::ALL.into_iter().find(|f| f.folder() == folder)
}

fn check_detected_path(raw: &Path, allowed: &[PathBuf], label: &str) -> Result<PathBuf, String> {
    let want = std::fs::canonicalize(raw)
        .map_err(|_| format!("That {label} folder isn't a detected install."))?;
    allowed
        .iter()
        .find(|p| std::fs::canonicalize(p).is_ok_and(|got| got == want))
        .map(|_| want)
        .ok_or_else(|| format!("That {label} folder isn't a detected install."))
}

pub(crate) fn verify_wow_install(raw: &Path) -> Result<PathBuf, String> {
    let games = bnet::detect();
    let allowed: Vec<PathBuf> = wow_installs(&games)
        .into_iter()
        .map(|g| g.install.clone())
        .collect();
    check_detected_path(raw, &allowed, "WoW")
}

pub(crate) fn verify_eso_dir(raw: &Path) -> Result<PathBuf, String> {
    let allowed = eso::find_server_dirs(nyx_core::steam::detect_root().as_deref());
    check_detected_path(raw, &allowed, "ESO")
}

pub(crate) fn verify_factorio_dir(raw: &Path) -> Result<PathBuf, String> {
    let allowed: Vec<PathBuf> = fmod::this_user_dir().into_iter().collect();
    check_detected_path(raw, &allowed, "Factorio")
}

/// Install, update, remove, or install-all for a WoW flavor.
pub fn wow_addon_action(
    install: &Path,
    flavor_folder: &str,
    action: &str,
) -> Result<WowView, String> {
    wow_addon_action_in(&bnet::detect(), install, flavor_folder, action)
}

fn wow_addon_action_in(
    games: &[BnetGame],
    install: &Path,
    flavor_folder: &str,
    action: &str,
) -> Result<WowView, String> {
    let view = |sync: bool| {
        let running = wow_running_dir(&wow_installs(games));
        build_wow_view(games, true, running.as_deref(), SystemTime::now(), sync)
    };
    match action {
        "install_all" => {
            let results = wow_addon::install_all(install);
            let ok = results.iter().filter(|(_, r)| r.is_ok()).count();
            let mut view = view(true);
            view.note = if ok == 0 {
                results
                    .into_iter()
                    .find_map(|(_, r)| r.err())
                    .unwrap_or_else(|| {
                        format!("Couldn't install the {} addon.", brand::product_name())
                    })
            } else {
                format!(
                    "Updated the {} addon for WoW. Type /reload in game (restart WoW the first time so it loads).",
                    brand::product_name()
                )
            };
            Ok(view)
        }
        "install" | "update" => {
            let flavor = parse_flavor(flavor_folder)
                .ok_or_else(|| "That isn't a WoW version.".to_string())?;
            let dir = flavor.dir(install);
            wow_addon::install(install, &dir)?;
            let mut view = view(true);
            view.note = format!(
                "Updated the {} addon for WoW {}. Type /reload in game (restart WoW the first time so it loads).",
                brand::product_name(),
                flavor.label()
            );
            Ok(view)
        }
        "remove" => {
            let flavor = parse_flavor(flavor_folder)
                .ok_or_else(|| "That isn't a WoW version.".to_string())?;
            let dir = flavor.dir(install);
            wow_addon::remove(&dir)?;
            // No sync here, so this and any earlier removal last until the
            // page is opened again.
            let mut view = view(false);
            view.note = format!(
                "Removed the {} addon from WoW {}. What it saved stays in WoW's WTF folder. Opening this page again puts the addon back.",
                brand::product_name(),
                flavor.label()
            );
            Ok(view)
        }
        _ => Err("That isn't a WoW addon action.".into()),
    }
}

// --- GW2 -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gw2View {
    pub status: String,
    pub has_key: bool,
    pub account_line: Option<String>,
    pub note: String,
    pub key_hint: String,
}

fn gw2_status(acct: Option<&Gw2Account>, has_key: bool, now: u64) -> String {
    match (acct, has_key) {
        (_, false) => {
            "Guild Wars 2: add a read-only API key to read your account through ArenaNet's official API."
                .into()
        }
        (None, true) => "Guild Wars 2: key saved, nothing read yet.".into(),
        (Some(a), true) => {
            let mins = now.saturating_sub(a.fetched_ms) / 60_000;
            let age = match mins {
                0 => "just now".to_string(),
                1 => "a minute ago".to_string(),
                m if m < 120 => format!("{m} minutes ago"),
                m => format!("{} hours ago", m / 60),
            };
            format!("{}: {} Updated {age}.", gw2::NAME, a.account_line())
        }
    }
}

fn gw2_keychain_message(err: keyring::Error) -> String {
    format!("The system keychain is not available: {err}")
}

fn gw2_backend() -> nyx_agent::keyring_blob::OsBackend {
    nyx_agent::keyring_blob::OsBackend::new(credential::SERVICE, gw2_keychain_message)
}

fn gw2_load_key() -> Option<String> {
    if cfg!(test) {
        return TEST_GW2_KEY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
    }
    match nyx_agent::keyring_blob::get(&gw2_backend(), GW2_KEYRING_ACCOUNT) {
        Ok(Some(k)) if !k.trim().is_empty() => Some(k),
        _ => None,
    }
}

fn gw2_store_key(key: Option<&str>) -> Result<(), String> {
    if cfg!(test) {
        *TEST_GW2_KEY.lock().unwrap_or_else(|e| e.into_inner()) =
            key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        return Ok(());
    }
    match key {
        Some(k) => nyx_agent::keyring_blob::set(&gw2_backend(), GW2_KEYRING_ACCOUNT, k.trim())
            .map_err(|e| format!("Couldn't save the Guild Wars 2 key: {e}")),
        None => nyx_agent::keyring_blob::delete(&gw2_backend(), GW2_KEYRING_ACCOUNT)
            .map_err(|e| format!("Couldn't remove the Guild Wars 2 key: {e}")),
    }
}

static TEST_GW2_KEY: Mutex<Option<String>> = Mutex::new(None);

/// Read-only GW2 companion view (key never returned).
pub fn gw2_view(config_dir: &Path, now_ms: u64) -> Gw2View {
    let has_key = gw2_load_key().is_some();
    let account = gw2::load_cache(config_dir);
    Gw2View {
        status: gw2_status(account.as_ref(), has_key, now_ms),
        has_key,
        account_line: account.as_ref().map(|a| a.account_line()),
        note: String::new(),
        key_hint: "Make a key at account.arena.net under Applications with the account, characters, progression and wallet scopes. It stays in your system keychain and only reads.".into(),
    }
}

fn gw2_api_agent() -> nyx_core::http::Agent {
    nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(8),
        overall: Some(Duration::from_secs(20)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    })
}

fn gw2_egress(config_dir: &Path, url: &str) -> Result<(), String> {
    if !url.starts_with(gw2::API_BASE) {
        return Err("Not sent.".into());
    }
    hx::guard_quiet(config_dir, &hx::EgressReq::new(url, &[])).map_err(|_| GW2_OFFLINE.to_string())
}

fn gw2_api_get(config_dir: &Path, url: &str, key: &str) -> Result<String, GetError> {
    if cfg!(test) {
        return Err(GetError::Other("Not sent.".into()));
    }
    gw2_egress(config_dir, url).map_err(GetError::Other)?;
    let resp = gw2_api_agent()
        .get(url)
        .header("authorization", &format!("Bearer {key}"))
        .call()
        .map_err(|e| match e {
            nyx_core::http::Error::Status {
                code, retry_after, ..
            } => GetError::Status {
                code,
                retry_after_s: retry_after.and_then(|r| r.trim().parse().ok()),
            },
            _ => GetError::Other("Couldn't reach ArenaNet's API.".into()),
        })?;
    let mut body = String::new();
    std::io::Read::read_to_string(
        &mut std::io::Read::take(resp.into_reader(), gw2::MAX_BODY),
        &mut body,
    )
    .map_err(|_| GetError::Other("ArenaNet's API answer didn't arrive whole.".into()))?;
    Ok(body)
}

/// Refresh the GW2 account through ArenaNet (egress-guarded).
pub fn gw2_refresh(config_dir: &Path, now_ms: u64) -> Result<Gw2View, String> {
    let Some(key) = gw2_load_key() else {
        let mut v = gw2_view(config_dir, now_ms);
        v.note = "Add a Guild Wars 2 API key first.".into();
        return Ok(v);
    };
    let cfg = config_dir.to_path_buf();
    let got = gw2::fetch_account(&mut |url| gw2_api_get(&cfg, url, &key), now_ms);
    let mut view = gw2_view(config_dir, now_ms);
    match got {
        Ok(acct) => {
            let _ = gw2::save_cache(config_dir, &acct);
            view.note = if acct.missing.is_empty() {
                String::new()
            } else {
                format!(
                    "The key has no {} scope, so that part isn't read.",
                    acct.missing.join(", ")
                )
            };
            view.status = gw2_status(Some(&acct), true, now_ms);
            view.account_line = Some(acct.account_line());
            view.has_key = true;
            Ok(view)
        }
        Err(e) => {
            view.note = match e {
                FetchError::RateLimited { .. } => e.message(),
                FetchError::Other(m) if m.contains("Offline only") || m == "Not sent." => {
                    if m == "Not sent." {
                        "Couldn't refresh Guild Wars 2 just now.".into()
                    } else {
                        m
                    }
                }
                other => other.message(),
            };
            Ok(view)
        }
    }
}

/// Offline-only path used by tests: forces the cabin offline row without dialing.
pub fn gw2_refresh_offline_row(config_dir: &Path, now_ms: u64) -> Gw2View {
    let mut v = gw2_view(config_dir, now_ms);
    v.note = GW2_OFFLINE.into();
    v
}

/// Save a typed GW2 key to the keychain at once, then read the account.
pub fn gw2_save_key(config_dir: &Path, key: &str, now_ms: u64) -> Result<Gw2View, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Type the Guild Wars 2 API key first.".into());
    }
    if !gw2::looks_like_key(key) {
        return Err("That doesn't look like a Guild Wars 2 API key.".into());
    }
    gw2_store_key(Some(key))?;
    let mut view = gw2_refresh(config_dir, now_ms).unwrap_or_else(|_| gw2_view(config_dir, now_ms));
    if view.note.is_empty() {
        view.note = "Key saved. Reading your account...".into();
    }
    Ok(view)
}

/// Remove the GW2 key and cache.
pub fn gw2_remove_key(config_dir: &Path, now_ms: u64) -> Result<Gw2View, String> {
    gw2_store_key(None)?;
    let _ = std::fs::remove_file(gw2::cache_path(config_dir));
    let mut view = gw2_view(config_dir, now_ms);
    view.note = "Key removed.".into();
    Ok(view)
}

// --- ESO -------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GameActionKind {
    Install,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EsoView {
    pub servers: Vec<EsoServerRow>,
    pub character: Option<String>,
    pub note: String,
    pub empty: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EsoServerRow {
    pub dir: String,
    pub label: String,
    pub status: String,
    pub action: Option<String>,
    pub action_kind: Option<GameActionKind>,
}

fn eso_status(state: &EsoAddonState, label: &str) -> String {
    match state {
        EsoAddonState::NotInstalled => format!("ESO addon{label}: not installed."),
        EsoAddonState::Current { version } => {
            format!("ESO addon{label}: installed ({version}).")
        }
        EsoAddonState::Outdated { version } => {
            format!("ESO addon{label}: {version}, an update is ready.")
        }
        EsoAddonState::Foreign => format!(
            "ESO{label}: an addon named {} that {} didn't install is there, so it's left alone.",
            eso::FOLDER,
            brand::product_name()
        ),
    }
}

fn eso_action(state: &EsoAddonState, label: &str) -> (Option<String>, Option<GameActionKind>) {
    match state {
        EsoAddonState::NotInstalled => (
            Some(format!("Install ESO addon{label}")),
            Some(GameActionKind::Install),
        ),
        EsoAddonState::Outdated { .. } => (
            Some(format!("Update ESO addon{label}")),
            Some(GameActionKind::Install),
        ),
        EsoAddonState::Current { .. } => (
            Some(format!("Remove ESO addon{label}")),
            Some(GameActionKind::Remove),
        ),
        EsoAddonState::Foreign => (None, None),
    }
}

/// Build the ESO companion view from server folders.
pub fn eso_view_from(dirs: &[PathBuf]) -> EsoView {
    let many = dirs.len() > 1;
    let mut servers = Vec::new();
    let mut characters = Vec::new();
    for dir in dirs {
        let _ = eso::sync(dir);
        let state = eso::state(dir);
        let label = if many {
            format!(" ({})", eso::server_label(dir))
        } else {
            String::new()
        };
        let (action, action_kind) = eso_action(&state, &label);
        characters.extend(eso::read_characters(dir));
        servers.push(EsoServerRow {
            dir: dir.to_string_lossy().into_owned(),
            label: label.clone(),
            status: eso_status(&state, &label),
            action,
            action_kind,
        });
    }
    characters.sort_by_key(|c| std::cmp::Reverse(c.seen));
    EsoView {
        servers,
        character: characters.first().map(eso::character_line),
        note: String::new(),
        empty: dirs
            .is_empty()
            .then(|| "No Elder Scrolls Online add-on folders found on this computer.".into()),
    }
}

pub fn eso_view(steam_root: Option<&Path>) -> EsoView {
    eso_view_from(&eso::find_server_dirs(steam_root))
}

pub fn eso_addon_action(server_dir: &Path, install: bool) -> Result<EsoView, String> {
    let result = if install {
        eso::install(server_dir)
    } else {
        eso::remove(server_dir)
    };
    let note = match result {
        Ok(()) if install => {
            format!(
                "Installed. Turn on {} in ESO's Add-Ons menu, then it saves when you log out or reload the UI.",
                brand::product_name()
            )
        }
        Ok(()) => "Removed.".into(),
        Err(e) => return Err(e),
    };
    let mut view = eso_view(nyx_core::steam::detect_root().as_deref());
    // Re-scan including this dir if detection missed a fixture path.
    if !view.servers.iter().any(|s| Path::new(&s.dir) == server_dir) {
        let mut dirs: Vec<PathBuf> = view.servers.iter().map(|s| PathBuf::from(&s.dir)).collect();
        dirs.push(server_dir.to_path_buf());
        view = eso_view_from(&dirs);
    }
    view.note = note;
    Ok(view)
}

// --- OSRS ------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsrsView {
    pub status: String,
    pub gains: Option<String>,
    pub has_player: bool,
    pub name: Option<String>,
    pub kind: String,
    pub kinds: Vec<String>,
    pub note: String,
    pub name_hint: String,
}

fn osrs_status(saved: Option<&OsrsSaved>, now: u64) -> String {
    let Some(s) = saved else {
        return "Old School RuneScape: add your display name to read Jagex's official hiscores."
            .into();
    };
    let who = match s.kind {
        AccountType::Normal => s.name.clone(),
        k => format!("{}, {}", s.name, k.label().to_lowercase()),
    };
    match s.latest() {
        None => format!("{} ({who}): nothing read yet.", osrs::NAME),
        Some(l) => {
            let mins = now.saturating_sub(l.fetched_ms) / 60_000;
            let age = match mins {
                0 => "just now".to_string(),
                1 => "a minute ago".to_string(),
                m if m < 120 => format!("{m} minutes ago"),
                m => format!("{} hours ago", m / 60),
            };
            format!("{} ({who}): {} Updated {age}.", osrs::NAME, l.stats_line())
        }
    }
}

fn osrs_kind_label(kind: &str) -> Option<AccountType> {
    AccountType::ALL
        .into_iter()
        .find(|k| k.label().eq_ignore_ascii_case(kind))
}

pub fn osrs_view(config_dir: &Path, now_ms: u64) -> OsrsView {
    let saved = osrs::load(config_dir);
    OsrsView {
        status: osrs_status(saved.as_ref(), now_ms),
        gains: saved.as_ref().and_then(|s| osrs::gains_line(&s.snapshots)),
        has_player: saved.is_some(),
        name: saved.as_ref().map(|s| s.name.clone()),
        kind: saved
            .as_ref()
            .map(|s| s.kind.label().to_string())
            .unwrap_or_else(|| AccountType::Normal.label().to_string()),
        kinds: AccountType::ALL
            .into_iter()
            .map(|k| k.label().to_string())
            .collect(),
        note: String::new(),
        name_hint: "Your display name on Jagex's public hiscores. No password or key.".into(),
    }
}

pub fn osrs_save(
    config_dir: &Path,
    name: &str,
    kind: &str,
    now_ms: u64,
) -> Result<OsrsView, String> {
    if !osrs::valid_name(name) {
        return Err("That isn't a display name Jagex allows.".into());
    }
    let kind = osrs_kind_label(kind).unwrap_or(AccountType::Normal);
    let saved = OsrsSaved {
        name: name.trim().to_string(),
        kind,
        snapshots: Vec::new(),
    };
    osrs::save(config_dir, &saved).map_err(|e| e.to_string())?;
    let mut view = osrs_view(config_dir, now_ms);
    view.note = "Read from the hiscores at most once an hour.".into();
    Ok(view)
}

pub fn osrs_forget(config_dir: &Path, now_ms: u64) -> Result<OsrsView, String> {
    let _ = std::fs::remove_file(osrs::saved_path(config_dir));
    let mut view = osrs_view(config_dir, now_ms);
    view.note = "Player forgotten.".into();
    Ok(view)
}

fn osrs_api_agent() -> nyx_core::http::Agent {
    nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(8),
        overall: Some(Duration::from_secs(20)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    })
}

fn osrs_fetch(config_dir: &Path, name: &str, kind: AccountType) -> Result<OsrsStats, String> {
    let url = osrs::url(name, kind);
    if cfg!(test) || !url.starts_with(osrs::HOST) {
        return Err("Not sent.".into());
    }
    hx::guard_quiet(config_dir, &hx::EgressReq::new(&url, &[]))
        .map_err(|_| OSRS_OFFLINE.to_string())?;
    let resp = osrs_api_agent().get(&url).call().map_err(|e| match e {
        nyx_core::http::Error::Status { code: 404, .. } => format!(
            "Jagex's {} hiscores have no player named {name}. If you changed your name, enter the new one.",
            kind.label().to_lowercase()
        ),
        nyx_core::http::Error::Status { code, .. } => {
            format!(
                "The hiscores answered {code}; {} tries again later.",
                brand::product_name()
            )
        }
        _ => "Couldn't reach Jagex's hiscores.".into(),
    })?;
    let mut text = String::new();
    std::io::Read::read_to_string(
        &mut std::io::Read::take(resp.into_reader(), osrs::MAX_BODY),
        &mut text,
    )
    .map_err(|_| "The hiscores answer didn't arrive whole.".to_string())?;
    osrs::parse(&text, nyx_core::now_ms())
        .ok_or_else(|| "The hiscores sent something unexpected.".into())
}

pub fn osrs_refresh(config_dir: &Path, now_ms: u64) -> Result<OsrsView, String> {
    let Some(mut saved) = osrs::load(config_dir) else {
        let mut v = osrs_view(config_dir, now_ms);
        v.note = "Add your Old School RuneScape name first.".into();
        return Ok(v);
    };
    match osrs_fetch(config_dir, &saved.name, saved.kind) {
        Ok(stats) => {
            saved.push(stats);
            osrs::save(config_dir, &saved).map_err(|e| e.to_string())?;
            Ok(osrs_view(config_dir, now_ms))
        }
        Err(e) => {
            let mut view = osrs_view(config_dir, now_ms);
            view.note = if e == "Not sent." {
                "Couldn't refresh the hiscores just now.".into()
            } else {
                e
            };
            Ok(view)
        }
    }
}

/// Offline-only path used by tests.
pub fn osrs_refresh_offline_row(config_dir: &Path, now_ms: u64) -> OsrsView {
    let mut v = osrs_view(config_dir, now_ms);
    v.note = OSRS_OFFLINE.into();
    v
}

// --- Destiny 2 -------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DestinyView {
    pub status: String,
    pub has_key: bool,
    pub has_name: bool,
    pub bungie_name: Option<String>,
    pub profile_line: Option<String>,
    pub note: String,
    pub how_to: String,
    pub key_hint: String,
    pub name_hint: String,
}

fn destiny_how_to() -> String {
    format!(
        "Register an application at bungie.net/en/Application (OAuth client type: Not applicable), copy its API Key here and add your Bungie Name. Bungie's terms keep a key personal, so {} can't ship one. Only your public profile is read.",
        brand::product_name()
    )
}

fn destiny_status(p: Option<&DestinyProfile>, ready: bool, now: u64) -> String {
    match (p, ready) {
        (_, false) => {
            "Destiny 2: add your own Bungie.net API key and Bungie Name to read your public profile."
                .into()
        }
        (None, true) => "Destiny 2: key and name saved, nothing read yet.".into(),
        (Some(p), true) => {
            let mins = now.saturating_sub(p.fetched_ms) / 60_000;
            let age = match mins {
                0 => "just now".to_string(),
                1 => "a minute ago".to_string(),
                m if m < 120 => format!("{m} minutes ago"),
                m => format!("{} hours ago", m / 60),
            };
            format!(
                "{} ({}): {} Updated {age}.",
                d2::NAME,
                p.bungie_name,
                p.profile_line()
            )
        }
    }
}

fn destiny_keychain_message(err: keyring::Error) -> String {
    format!("The system keychain is not available: {err}")
}

fn destiny_backend() -> nyx_agent::keyring_blob::OsBackend {
    nyx_agent::keyring_blob::OsBackend::new(credential::SERVICE, destiny_keychain_message)
}

fn destiny_load_key() -> Option<String> {
    if cfg!(test) {
        return TEST_D2_KEY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
    }
    match nyx_agent::keyring_blob::get(&destiny_backend(), D2_KEYRING_ACCOUNT) {
        Ok(Some(k)) if !k.trim().is_empty() => Some(k),
        _ => None,
    }
}

fn destiny_store_key(key: Option<&str>) -> Result<(), String> {
    if cfg!(test) {
        *TEST_D2_KEY.lock().unwrap_or_else(|e| e.into_inner()) =
            key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        return Ok(());
    }
    match key {
        Some(k) => nyx_agent::keyring_blob::set(&destiny_backend(), D2_KEYRING_ACCOUNT, k.trim())
            .map_err(|e| format!("Couldn't save the Destiny 2 key: {e}")),
        None => nyx_agent::keyring_blob::delete(&destiny_backend(), D2_KEYRING_ACCOUNT)
            .map_err(|e| format!("Couldn't remove the Destiny 2 key: {e}")),
    }
}

static TEST_D2_KEY: Mutex<Option<String>> = Mutex::new(None);

fn destiny_name_path(config_dir: &Path) -> PathBuf {
    config_dir.join("games").join("destiny2-player.txt")
}

fn destiny_load_name(config_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(destiny_name_path(config_dir)).ok()?;
    d2::parse_bungie_name(&text).map(|_| text.trim().to_owned())
}

fn destiny_store_name(config_dir: &Path, name: Option<&str>) -> Result<(), String> {
    let path = destiny_name_path(config_dir);
    match name {
        Some(n) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(path, n).map_err(|e| e.to_string())
        }
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        },
    }
}

pub fn destiny_view(config_dir: &Path, now_ms: u64) -> DestinyView {
    let has_key = destiny_load_key().is_some();
    let name = destiny_load_name(config_dir);
    let has_name = name.is_some();
    let ready = has_key && has_name;
    let profile = d2::load_cache(config_dir);
    DestinyView {
        status: destiny_status(profile.as_ref(), ready, now_ms),
        has_key,
        has_name,
        bungie_name: name.or_else(|| profile.as_ref().map(|p| p.bungie_name.clone())),
        profile_line: profile.as_ref().map(|p| p.profile_line()),
        note: String::new(),
        how_to: destiny_how_to(),
        key_hint: "From your Bungie.net application page. It stays in your system keychain.".into(),
        name_hint: "Your name with its code, like Guardian#1234.".into(),
    }
}

fn destiny_api_agent() -> nyx_core::http::Agent {
    nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(8),
        overall: Some(Duration::from_secs(20)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    })
}

fn destiny_api_send(config_dir: &Path, call: &Call, key: &str) -> Result<String, D2SendError> {
    if cfg!(test) || !call.url.starts_with(d2::API_BASE) {
        return Err(D2SendError::Other("Not sent.".into()));
    }
    hx::guard_quiet(config_dir, &hx::EgressReq::new(&call.url, &[]))
        .map_err(|_| D2SendError::Other(D2_OFFLINE.into()))?;
    let agent = destiny_api_agent();
    let answer = match &call.body {
        Some(body) => agent
            .post(&call.url)
            .header("x-api-key", key)
            .header("content-type", "application/json")
            .send_string(&body.to_string()),
        None => agent.get(&call.url).header("x-api-key", key).call(),
    };
    let resp = match answer {
        Ok(resp) => resp,
        Err(nyx_core::http::Error::Status {
            code,
            body,
            retry_after,
            ..
        }) => {
            if body.contains("\"ErrorCode\"") {
                return Ok(body);
            }
            return Err(D2SendError::Status {
                code,
                retry_after_s: retry_after.and_then(|r| r.trim().parse().ok()),
            });
        }
        Err(_) => return Err(D2SendError::Other("Couldn't reach Bungie.net.".into())),
    };
    let mut text = String::new();
    std::io::Read::read_to_string(
        &mut std::io::Read::take(resp.into_reader(), d2::MAX_BODY),
        &mut text,
    )
    .map_err(|_| D2SendError::Other("Bungie.net's answer didn't arrive whole.".into()))?;
    Ok(text)
}

pub fn destiny_refresh(config_dir: &Path, now_ms: u64) -> Result<DestinyView, String> {
    let Some(key) = destiny_load_key() else {
        let mut v = destiny_view(config_dir, now_ms);
        v.note = "Add a Bungie.net API key first.".into();
        return Ok(v);
    };
    let Some(name) = destiny_load_name(config_dir) else {
        let mut v = destiny_view(config_dir, now_ms);
        v.note = "Add your Bungie Name first.".into();
        return Ok(v);
    };
    let cfg = config_dir.to_path_buf();
    let got = d2::fetch_profile(
        &mut |call| destiny_api_send(&cfg, call, &key),
        &name,
        now_ms,
    );
    let mut view = destiny_view(config_dir, now_ms);
    match got {
        Ok(p) => {
            let _ = d2::save_cache(config_dir, &p);
            view.note = if p.hidden.is_empty() {
                String::new()
            } else {
                format!(
                    "Bungie.net keeps your {} private, so that part isn't shown. Privacy settings on Bungie.net can change that.",
                    p.hidden.join(", ")
                )
            };
            view.status = destiny_status(Some(&p), true, now_ms);
            view.profile_line = Some(p.profile_line());
            view.bungie_name = Some(p.bungie_name);
            view.has_key = true;
            view.has_name = true;
            Ok(view)
        }
        Err(e) => {
            view.note = match e {
                D2FetchError::Other(m) if m.contains("Offline only") || m == "Not sent." => {
                    if m == "Not sent." {
                        "Couldn't refresh Destiny 2 just now.".into()
                    } else {
                        m
                    }
                }
                other => other.message(),
            };
            Ok(view)
        }
    }
}

pub fn destiny_refresh_offline_row(config_dir: &Path, now_ms: u64) -> DestinyView {
    let mut v = destiny_view(config_dir, now_ms);
    v.note = D2_OFFLINE.into();
    v
}

/// Save a typed Bungie.net key to the keychain at once.
pub fn destiny_save_key(config_dir: &Path, key: &str, now_ms: u64) -> Result<DestinyView, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Type the Bungie.net API key first.".into());
    }
    if !d2::looks_like_key(key) {
        return Err(
            "That doesn't look like a Bungie.net API key: it's 32 letters and numbers on your application page."
                .into(),
        );
    }
    destiny_store_key(Some(key))?;
    let mut view = destiny_view(config_dir, now_ms);
    view.note = "Key saved.".into();
    Ok(view)
}

pub fn destiny_save_name(
    config_dir: &Path,
    name: &str,
    now_ms: u64,
) -> Result<DestinyView, String> {
    let Some((n, code)) = d2::parse_bungie_name(name) else {
        return Err("Enter your Bungie Name with its four-digit code, like Guardian#1234.".into());
    };
    let full = format!("{n}#{code:04}");
    destiny_store_name(config_dir, Some(&full))?;
    let mut view = destiny_view(config_dir, now_ms);
    view.note = "Name saved.".into();
    Ok(view)
}

pub fn destiny_remove(config_dir: &Path, now_ms: u64) -> Result<DestinyView, String> {
    destiny_store_key(None)?;
    destiny_store_name(config_dir, None)?;
    let _ = std::fs::remove_file(d2::cache_path(config_dir));
    let mut view = destiny_view(config_dir, now_ms);
    view.note = "Key and name removed.".into();
    Ok(view)
}

// --- Path of Exile ---------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoeView {
    pub title: String,
    pub app_id: u32,
    pub status: String,
    pub empty: Option<String>,
    pub note: String,
}

pub fn poe_view_from(steam_root: Option<&Path>, app_id: u32) -> PoeView {
    let Some(game) = PoeGame::from_app_id(app_id) else {
        return PoeView {
            title: "Path of Exile".into(),
            app_id,
            status: String::new(),
            empty: Some("That isn't Path of Exile or Path of Exile 2.".into()),
            note: String::new(),
        };
    };
    let title = game.name().to_string();
    let Some(root) = steam_root else {
        return PoeView {
            title,
            app_id,
            status: String::new(),
            empty: Some(format!(
                "Play with the game watcher on: {} is followed from the game's own Client.txt log, and a recap posts to Pulse when it closes.",
                game.name()
            )),
            note: String::new(),
        };
    };
    let Some(install) = poe::find_install(root, game) else {
        return PoeView {
            title,
            app_id,
            status: String::new(),
            empty: Some(format!(
                "{} isn't installed in this Steam library yet.",
                game.name()
            )),
            note: String::new(),
        };
    };
    let mut watcher = poe::PoeWatcher::new(poe::logs_dir(&install), game);
    let _ = watcher.poll(nyx_core::now_ms());
    let session = watcher.session();
    if session.is_empty() {
        PoeView {
            title,
            app_id,
            status: String::new(),
            empty: Some(format!(
                "Play with the game watcher on: {} is followed from the game's own Client.txt log, and a recap posts to Pulse when it closes.",
                game.name()
            )),
            note: String::new(),
        }
    } else {
        PoeView {
            title,
            app_id,
            status: format!("{}: {}", game.name(), session.summary()),
            empty: None,
            note: String::new(),
        }
    }
}

pub fn poe_view(app_id: u32) -> PoeView {
    poe_view_from(nyx_core::steam::detect_root().as_deref(), app_id)
}

// --- Elite Dangerous -------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EliteView {
    pub title: String,
    pub status: String,
    pub empty: Option<String>,
    pub note: String,
}

pub fn elite_view_from(steam_root: Option<&Path>, journal_dir: Option<&Path>) -> EliteView {
    let title = elite::NAME.to_string();
    let dir = journal_dir
        .map(Path::to_path_buf)
        .or_else(|| elite::find_journal(steam_root));
    let Some(dir) = dir else {
        return EliteView {
            title,
            status: String::new(),
            empty: Some(
                "Play with the game watcher on: Elite Dangerous is followed from the Player Journal, and a recap posts to Pulse when it closes."
                    .into(),
            ),
            note: String::new(),
        };
    };
    let mut watcher = elite::EliteWatcher::new(dir);
    let _ = watcher.poll(nyx_core::now_ms());
    let session = watcher.session();
    if session.is_empty() {
        EliteView {
            title,
            status: String::new(),
            empty: Some(
                "Play with the game watcher on: Elite Dangerous is followed from the Player Journal, and a recap posts to Pulse when it closes."
                    .into(),
            ),
            note: String::new(),
        }
    } else {
        EliteView {
            title,
            status: format!("{}: {}", elite::NAME, session.state_line()),
            empty: None,
            note: String::new(),
        }
    }
}

pub fn elite_view() -> EliteView {
    elite_view_from(nyx_core::steam::detect_root().as_deref(), None)
}

// --- Factorio --------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactorioView {
    pub status: String,
    pub warning: Option<String>,
    pub action: Option<String>,
    pub action_kind: Option<GameActionKind>,
    pub note: String,
    pub empty: Option<String>,
    pub user_dir: Option<String>,
}

fn factorio_status(state: &FactorioModState, latest: Option<&FactorioState>) -> String {
    let mut line = match state {
        FactorioModState::NotInstalled => "Factorio mod: not installed.".to_string(),
        FactorioModState::Current { version } => {
            format!("Factorio mod: installed ({version}).")
        }
        FactorioModState::Outdated { version } => {
            format!("Factorio mod: {version}, an update is ready.")
        }
        FactorioModState::Foreign => format!(
            "Factorio: a mod named loadout that {} didn't install is there, so it's left alone.",
            brand::product_name()
        ),
    };
    if let Some(s) = latest.filter(|_| state.installed()) {
        line.push(' ');
        line.push_str(&s.state_line());
    }
    line
}

fn factorio_action(state: &FactorioModState) -> (Option<&'static str>, Option<GameActionKind>) {
    match state {
        FactorioModState::NotInstalled => {
            (Some("Install Factorio mod"), Some(GameActionKind::Install))
        }
        FactorioModState::Outdated { .. } => {
            (Some("Update Factorio mod"), Some(GameActionKind::Install))
        }
        FactorioModState::Current { .. } => {
            (Some("Remove Factorio mod"), Some(GameActionKind::Remove))
        }
        FactorioModState::Foreign => (None, None),
    }
}

pub fn factorio_view_from(user_dir: Option<&Path>) -> FactorioView {
    let Some(dir) = user_dir.filter(|d| d.is_dir()) else {
        return FactorioView {
            status: String::new(),
            warning: None,
            action: None,
            action_kind: None,
            note: String::new(),
            empty: Some(
                "Factorio hasn't written its user folder yet. Launch the game once, then come back."
                    .into(),
            ),
            user_dir: None,
        };
    };
    let mods = fmod::mods_dir(dir);
    let _ = fmod::sync(&mods);
    let state = fmod::state(&mods);
    let latest = fstate::read(dir);
    let (action, action_kind) = factorio_action(&state);
    FactorioView {
        status: factorio_status(&state, latest.as_ref()),
        warning: (!state.installed()).then(|| FACTORIO_WARNING.to_string()),
        action: action.map(str::to_string),
        action_kind,
        note: String::new(),
        empty: None,
        user_dir: Some(dir.to_string_lossy().into_owned()),
    }
}

pub fn factorio_view() -> FactorioView {
    factorio_view_from(fmod::this_user_dir().as_deref())
}

pub fn factorio_mod_action(user_dir: &Path, install: bool) -> Result<FactorioView, String> {
    let mods = fmod::mods_dir(user_dir);
    let result = if install {
        fmod::install(&mods)
    } else {
        fmod::remove(&mods)
    };
    let note = match result {
        Ok(()) if install => {
            format!(
                "Installed. Enable \"{} stats\" in Factorio's Mods menu.",
                brand::product_name()
            )
        }
        Ok(()) => "Removed.".into(),
        Err(e) => return Err(e),
    };
    let mut view = factorio_view_from(Some(user_dir));
    view.note = note;
    Ok(view)
}

// --- Stardew Valley --------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StardewView {
    pub title: String,
    pub status: String,
    pub empty: Option<String>,
    pub note: String,
}

pub fn stardew_view_from(steam_root: Option<&Path>) -> StardewView {
    let title = stardew::NAME.to_string();
    let farms = stardew::find_farms(steam_root);
    match farms.into_iter().next() {
        Some(farm) => StardewView {
            title,
            status: format!("{}: {}", stardew::NAME, farm.farm_line()),
            empty: None,
            note: String::new(),
        },
        None => StardewView {
            title,
            status: String::new(),
            empty: Some(
                "No farm save read yet. Play and quit once with the game watcher on.".into(),
            ),
            note: String::new(),
        },
    }
}

pub fn stardew_view() -> StardewView {
    stardew_view_from(nyx_core::steam::detect_root().as_deref())
}

// --- Minecraft -------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MinecraftView {
    pub title: String,
    pub status: String,
    pub empty: Option<String>,
    pub note: String,
}

pub fn minecraft_view_from(home: Option<&Path>) -> MinecraftView {
    let title = mc::NAME.to_string();
    let Some(home) = home else {
        return MinecraftView {
            title,
            status: String::new(),
            empty: Some(
                "Play with the game watcher on: Minecraft is followed from logs/latest.log (vanilla, Prism, MultiMC), and a recap posts to Pulse when it closes."
                    .into(),
            ),
            note: String::new(),
        };
    };
    let dirs = mc::log_dirs(home);
    if dirs.is_empty() {
        return MinecraftView {
            title,
            status: String::new(),
            empty: Some(
                "No Minecraft log folders found yet. Launch the game once, then come back.".into(),
            ),
            note: String::new(),
        };
    }
    let mut watcher = mc::McWatcher::new(dirs);
    let _ = watcher.poll();
    match watcher.current() {
        Some(session) if !session.is_empty() => MinecraftView {
            title,
            status: format!("{}: {}", mc::NAME, session.summary()),
            empty: None,
            note: String::new(),
        },
        _ => MinecraftView {
            title,
            status: String::new(),
            empty: Some(
                "Play with the game watcher on: Minecraft is followed from logs/latest.log, and a recap posts to Pulse when it closes."
                    .into(),
            ),
            note: String::new(),
        },
    }
}

pub fn minecraft_view() -> MinecraftView {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    minecraft_view_from(home.as_deref())
}

/// Steam launcher id used when Library has no integrations app id.
pub fn minecraft_launcher_app_id() -> u32 {
    MINECRAFT_LAUNCHER_APP_ID
}

// --- Rocket League ---------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RocketLeagueView {
    pub title: String,
    pub status: String,
    pub how_to: bool,
    pub ini_line: String,
    pub note: String,
}

pub fn rocket_league_view_from(port: Option<u16>) -> RocketLeagueView {
    let title = rl::NAME.to_string();
    let port = port.unwrap_or(rl::PORT);
    let mut client = rl::RlClient::default();
    if client.connect(port) {
        client.close();
        RocketLeagueView {
            title,
            status: format!(
                "{}: Stats API is on. Matches post to Pulse when they end.",
                rl::NAME
            ),
            how_to: false,
            ini_line: rl::INI_LINE.to_string(),
            note: String::new(),
        }
    } else {
        RocketLeagueView {
            title,
            status: format!(
                "Rocket League's Stats API is off. To turn it on, set {} under [TAGame.MatchStatsExporter_TA] in TAGame/Config/DefaultStatsAPI.ini in the game's folder, then restart the game. {} doesn't edit the file.",
                rl::INI_LINE,
                brand::product_name()
            ),
            how_to: true,
            ini_line: rl::INI_LINE.to_string(),
            note: String::new(),
        }
    }
}

pub fn rocket_league_view() -> RocketLeagueView {
    rocket_league_view_from(None)
}

#[cfg(test)]
#[path = "games_tests.rs"]
mod tests;
