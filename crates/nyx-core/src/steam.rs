//! The user's local Steam library as a Pulse source. Reads only what Steam
//! keeps on disk (`libraryfolders.vdf`, `appmanifest_*.acf`, and each
//! account's `localconfig.vdf` for last played and playtime); no account,
//! key or network call is needed to list games. Each game's public news feed
//! then joins Pulse's source check like any RSS feed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::pulse_sources::{SourceKind, SourceReq};

/// Where the Steam choices live, beside `app.json` in the config folder.
pub const PREFS_FILE: &str = "pulse-steam.json";
/// News feeds asked for on one source check: the most recently played games.
pub const FEEDS_PER_CHECK: usize = 6;
/// Games listed under Settings → Pulse → Steam.
pub const SETTINGS_LIST_MAX: usize = 12;

/// One node of Valve's KeyValues text format: a string or a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Vdf {
    Str(String),
    Block(Vec<(String, Vdf)>),
}

impl Vdf {
    /// A child by key, ignoring case (Steam writes both `apps` and `Apps`).
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Block(items) => items
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            Vdf::Str(_) => None,
        }
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Vdf::Str(s) => Some(s),
            Vdf::Block(_) => None,
        }
    }

    pub fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Block(items) => items,
            Vdf::Str(_) => &[],
        }
    }

    /// Follow a path of keys.
    pub fn at(&self, path: &[&str]) -> Option<&Vdf> {
        path.iter().try_fold(self, |node, key| node.get(key))
    }
}

/// Parse KeyValues text. Quoted and bare tokens, `\\` and `\"` escapes, `//`
/// comments. Unbalanced input returns what was read so far.
pub fn parse_vdf(text: &str) -> Vdf {
    let tokens = tokenize(text);
    let mut pos = 0;
    Vdf::Block(parse_block(&tokens, &mut pos))
}

#[derive(Debug, PartialEq)]
enum Tok {
    Text(String),
    Open,
    Close,
}

fn tokenize(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => out.push(Tok::Open),
            '}' => out.push(Tok::Close),
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(other) => s.push(other),
                            None => break,
                        },
                        other => s.push(other),
                    }
                }
                out.push(Tok::Text(s));
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            c => {
                let mut s = String::from(c);
                while let Some(&n) = chars.peek() {
                    if n.is_whitespace() || n == '{' || n == '}' || n == '"' {
                        break;
                    }
                    s.push(n);
                    chars.next();
                }
                out.push(Tok::Text(s));
            }
        }
    }
    out
}

fn parse_block(tokens: &[Tok], pos: &mut usize) -> Vec<(String, Vdf)> {
    let mut items = Vec::new();
    while *pos < tokens.len() {
        match &tokens[*pos] {
            Tok::Close => {
                *pos += 1;
                return items;
            }
            Tok::Open => {
                // A block with no key: skip into it.
                *pos += 1;
                items.extend(parse_block(tokens, pos));
            }
            Tok::Text(key) => {
                *pos += 1;
                match tokens.get(*pos) {
                    Some(Tok::Text(value)) => {
                        *pos += 1;
                        items.push((key.clone(), Vdf::Str(value.clone())));
                    }
                    Some(Tok::Open) => {
                        *pos += 1;
                        let block = parse_block(tokens, pos);
                        items.push((key.clone(), Vdf::Block(block)));
                    }
                    // A key with no value ends this block. Take its `}` too,
                    // or the parent block ends on it and drops every later
                    // sibling (most games' play stats, in localconfig.vdf).
                    _ => {
                        if matches!(tokens.get(*pos), Some(Tok::Close)) {
                            *pos += 1;
                        }
                        return items;
                    }
                }
            }
        }
    }
    items
}

/// One game from the library.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamGame {
    pub app_id: u32,
    pub name: String,
    /// Unix seconds, 0 when never played or unknown.
    pub last_played: u64,
    /// Minutes played, 0 when unknown.
    pub playtime_min: u64,
}

impl SteamGame {
    /// The game's public news feed (no key needed).
    pub fn news_feed(&self) -> String {
        format!(
            "https://store.steampowered.com/feeds/news/app/{}/",
            self.app_id
        )
    }
}

/// Is this one of the Steam news feeds [`SteamGame::news_feed`] makes?
pub fn is_news_feed(url: &str) -> bool {
    header_image(url).is_some()
}

/// App id from a [`SteamGame::news_feed`] URL.
pub fn app_id_from_news_feed(url: &str) -> Option<u32> {
    url.strip_prefix("https://store.steampowered.com/feeds/news/app/")?
        .trim_end_matches('/')
        .parse()
        .ok()
}

/// The store header art for a Steam news feed's game.
pub fn header_image(feed_url: &str) -> Option<String> {
    let id: u32 = app_id_from_news_feed(feed_url)?;
    Some(format!(
        "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/{id}/header.jpg"
    ))
}

/// Which cover a library tile wants: the tall box art for the grid, or the
/// wide store header for the detail column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoverKind {
    Tall,
    Wide,
}

impl CoverKind {
    /// Steam's file name for this art, in the store CDN and the local cache.
    pub fn file(self) -> &'static str {
        match self {
            CoverKind::Tall => "library_600x900.jpg",
            CoverKind::Wide => "header.jpg",
        }
    }

    /// Every name the Steam client may cache this shape under, best first:
    /// the store names, the 2x tall copy, and the capsule and hero art newer
    /// clients keep when the main file is missing.
    pub fn local_names(self) -> &'static [&'static str] {
        match self {
            CoverKind::Tall => &[
                "library_600x900.jpg",
                "library_600x900_2x.jpg",
                "library_capsule.jpg",
            ],
            CoverKind::Wide => &[
                "header.jpg",
                "capsule_616x353.jpg",
                "library_hero.jpg",
                "capsule_231x87.jpg",
            ],
        }
    }

    /// Store CDN file names for this shape, best first. Tall asks for the 2x
    /// library portrait, then the 1x copy, then the header and capsule when
    /// the portrait 404s. Wide asks for the header, then the capsule.
    pub fn cdn_names(self) -> &'static [&'static str] {
        match self {
            CoverKind::Tall => &[
                "library_600x900_2x.jpg",
                "library_600x900.jpg",
                "header.jpg",
                "capsule_616x353.jpg",
                "library_capsule.jpg",
            ],
            CoverKind::Wide => &[
                "header.jpg",
                "capsule_616x353.jpg",
                "library_hero.jpg",
                "capsule_231x87.jpg",
            ],
        }
    }
}

/// The public store CDN URL for one game's art (no key needed). Newer games
/// also keep hashed copies, but these plain names still answer.
pub fn cover_url(app_id: u32, kind: CoverKind) -> String {
    cover_cdn_url(app_id, kind.file())
}

/// One named file on Steam's public store CDN.
pub fn cover_cdn_url(app_id: u32, file: &str) -> String {
    format!("https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/{app_id}/{file}")
}

/// Every CDN URL for this shape, best first.
pub fn cover_cdn_urls(app_id: u32, kind: CoverKind) -> Vec<String> {
    kind.cdn_names()
        .iter()
        .map(|file| cover_cdn_url(app_id, file))
        .collect()
}

/// Art the Steam client already saved on this PC, in
/// `appcache/librarycache`: the old flat `{id}_library_600x900.jpg` names, or
/// the newer `{id}/library_600x900.jpg`, sometimes one hashed folder deeper.
/// Each name in [`CoverKind::local_names`] is tried in order, in every layout.
pub fn local_cover(root: &Path, app_id: u32, kind: CoverKind) -> Option<PathBuf> {
    let cache = root.join("appcache").join("librarycache");
    let dir = cache.join(app_id.to_string());
    let mut subs: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    subs.sort();
    kind.local_names().iter().find_map(|name| {
        std::iter::once(cache.join(format!("{app_id}_{name}")))
            .chain(std::iter::once(dir.join(name)))
            .chain(subs.iter().map(|d| d.join(name)))
            .find(|p| p.is_file())
    })
}

/// The store's own details for one game. Newer games keep their art under
/// hashed paths that only this answer names.
pub fn store_details_url(app_id: u32) -> String {
    format!("https://store.steampowered.com/api/appdetails?appids={app_id}&filters=basic")
}

/// The header art a store details answer names, best first (`header_image`,
/// then `capsule_image`). Only an https link on Steam's own image hosts is
/// returned, so a strange answer can't send the fetch anywhere else.
pub fn store_art_urls(details: &[u8], app_id: u32) -> Vec<String> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(details) else {
        return Vec::new();
    };
    let data = &v[app_id.to_string()]["data"];
    ["header_image", "capsule_image"]
        .iter()
        .filter_map(|k| data[*k].as_str())
        .filter(|u| steam_image_url(u))
        .map(str::to_string)
        .collect()
}

fn steam_image_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.contains(['@', ':']) && host.ends_with(".steamstatic.com")
}

/// Steam's own runtimes and redistributables are not games.
fn is_tool(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    [
        "proton",
        "steam linux runtime",
        "steamworks common",
        "redistributable",
        "steamvr",
    ]
    .iter()
    .any(|w| low.contains(w))
}

/// The library folders `libraryfolders.vdf` names, the root first.
pub fn library_folders(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    for file in [
        root.join("steamapps").join("libraryfolders.vdf"),
        root.join("config").join("libraryfolders.vdf"),
    ] {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let vdf = parse_vdf(&text);
        let Some(folders) = vdf.get("libraryfolders") else {
            continue;
        };
        for (_, entry) in folders.entries() {
            // New format: a block with "path"; old format: the path itself.
            let path = entry
                .get("path")
                .and_then(Vdf::str)
                .or_else(|| entry.str().filter(|s| s.contains('/') || s.contains('\\')));
            if let Some(path) = path {
                let p = PathBuf::from(path);
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        break;
    }
    out
}

/// Installed games from every library folder's `appmanifest_*.acf`.
pub fn installed_games(root: &Path) -> Vec<SteamGame> {
    let mut games: BTreeMap<u32, SteamGame> = BTreeMap::new();
    for folder in library_folders(root) {
        let Ok(dir) = std::fs::read_dir(folder.join("steamapps")) else {
            continue;
        };
        for entry in dir.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            if let Some(game) = manifest_game(&parse_vdf(&text)) {
                games.entry(game.app_id).or_insert(game);
            }
        }
    }
    games.into_values().collect()
}

/// The `appmanifest_<id>.acf` for one game, from any library folder, and
/// the folder it is in.
fn app_manifest(root: &Path, app_id: u32) -> Option<(PathBuf, Vdf)> {
    library_folders(root).into_iter().find_map(|folder| {
        let text = std::fs::read_to_string(
            folder
                .join("steamapps")
                .join(format!("appmanifest_{app_id}.acf")),
        )
        .ok()?;
        Some((folder, parse_vdf(&text)))
    })
}

/// Where Steam installed one game (`steamapps/common/<installdir>`).
pub fn install_dir(root: &Path, app_id: u32) -> Option<PathBuf> {
    let (folder, vdf) = app_manifest(root, app_id)?;
    let dir = vdf
        .get("AppState")?
        .get("installdir")?
        .str()?
        .trim()
        .to_string();
    if dir.is_empty() || dir.contains(['/', '\\']) || dir == ".." {
        return None;
    }
    Some(folder.join("steamapps").join("common").join(dir))
}

/// The game's current build (`buildid`), which changes with every update.
pub fn build_id(root: &Path, app_id: u32) -> Option<String> {
    let (_, vdf) = app_manifest(root, app_id)?;
    vdf.get("AppState")?
        .get("buildid")?
        .str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// One Workshop item Steam has downloaded for a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkshopItem {
    pub id: u64,
    /// Bytes on disk.
    pub size: u64,
    /// Unix seconds of the item's last update, 0 when unknown.
    pub updated: u64,
}

/// The items one `appworkshop_<appid>.acf` lists as installed, newest first.
pub fn parse_workshop_acf(text: &str) -> Vec<WorkshopItem> {
    let vdf = parse_vdf(text);
    let Some(items) = vdf
        .get("AppWorkshop")
        .and_then(|w| w.get("WorkshopItemsInstalled"))
    else {
        return Vec::new();
    };
    let num = |v: &Vdf, key: &str| {
        v.get(key)
            .and_then(Vdf::str)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    };
    let mut out: Vec<WorkshopItem> = items
        .entries()
        .iter()
        .filter_map(|(id, item)| {
            Some(WorkshopItem {
                id: id.parse().ok()?,
                size: num(item, "size"),
                updated: num(item, "timeupdated"),
            })
        })
        .collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated).then(a.id.cmp(&b.id)));
    out
}

/// Workshop items installed for one game, from every library folder. Only
/// reads Steam's own files.
pub fn workshop_items(root: &Path, app_id: u32) -> Vec<WorkshopItem> {
    let mut out: Vec<WorkshopItem> = Vec::new();
    for folder in library_folders(root) {
        let file = folder
            .join("steamapps")
            .join("workshop")
            .join(format!("appworkshop_{app_id}.acf"));
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for item in parse_workshop_acf(&text) {
            if !out.iter().any(|i| i.id == item.id) {
                out.push(item);
            }
        }
    }
    out
}

/// A game from one parsed `appmanifest_*.acf`.
pub fn manifest_game(vdf: &Vdf) -> Option<SteamGame> {
    let state = vdf.get("AppState")?;
    let app_id = state.get("appid")?.str()?.parse().ok()?;
    let name = state.get("name")?.str()?.trim().to_string();
    if name.is_empty() || is_tool(&name) {
        return None;
    }
    let last_played = state
        .get("LastPlayed")
        .and_then(Vdf::str)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    Some(SteamGame {
        app_id,
        name,
        last_played,
        playtime_min: 0,
    })
}

/// `StateFlags` bits for an update Steam has to fetch or is fetching:
/// UpdateRequired, UpdateRunning, UpdatePaused, UpdateStarted.
const UPDATE_FLAGS: u64 = 2 | 256 | 512 | 1024;

/// Steam marked this installed game as needing (or mid-way through) an update.
pub fn manifest_needs_update(vdf: &Vdf) -> bool {
    vdf.get("AppState")
        .and_then(|s| s.get("StateFlags"))
        .and_then(Vdf::str)
        .and_then(|f| f.trim().parse::<u64>().ok())
        .is_some_and(|f| f & UPDATE_FLAGS != 0)
}

/// Names of installed games Steam says need an update, read from the
/// `appmanifest_*.acf` files Steam keeps (never from the game or its process).
pub fn games_needing_update(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for folder in library_folders(root) {
        let Ok(dir) = std::fs::read_dir(folder.join("steamapps")) else {
            continue;
        };
        for entry in dir.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let vdf = parse_vdf(&text);
            if manifest_needs_update(&vdf) {
                if let Some(g) = manifest_game(&vdf) {
                    if !out.contains(&g.name) {
                        out.push(g.name);
                    }
                }
            }
        }
    }
    out.sort();
    out
}

/// Last played and playtime per app from each account's `localconfig.vdf`.
/// The newest value wins when there are several accounts.
pub fn play_stats(root: &Path) -> BTreeMap<u32, (u64, u64)> {
    let mut out: BTreeMap<u32, (u64, u64)> = BTreeMap::new();
    let Ok(users) = std::fs::read_dir(root.join("userdata")) else {
        return out;
    };
    for user in users.flatten() {
        let file = user.path().join("config").join("localconfig.vdf");
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        merge_stats(&parse_vdf(&text), &mut out);
    }
    out
}

/// Fold one parsed `localconfig.vdf` into `out`.
pub fn merge_stats(vdf: &Vdf, out: &mut BTreeMap<u32, (u64, u64)>) {
    let Some(apps) = vdf.at(&["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"]) else {
        return;
    };
    for (id, app) in apps.entries() {
        let Ok(id) = id.parse::<u32>() else {
            continue;
        };
        let num = |key: &str| {
            app.get(key)
                .and_then(Vdf::str)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
        };
        let (last, minutes) = (num("LastPlayed"), num("Playtime"));
        let slot = out.entry(id).or_default();
        slot.0 = slot.0.max(last);
        slot.1 = slot.1.max(minutes);
    }
}

/// How many friends one parsed `localconfig.vdf` lists. Steam saves each
/// friend under their numeric account id with a `name`; other keys in that
/// block are settings. Only the count is read.
pub fn count_friends(vdf: &Vdf) -> usize {
    vdf.at(&["UserLocalConfigStore", "friends"])
        .map(|f| {
            f.entries()
                .iter()
                .filter(|(k, v)| k.parse::<u64>().is_ok() && v.get("name").is_some())
                .count()
        })
        .unwrap_or(0)
}

/// The most friends any Steam account on this PC has saved, or `None`
/// when there is no Steam account here to read.
pub fn friend_count(root: &Path) -> Option<usize> {
    let users = std::fs::read_dir(root.join("userdata")).ok()?;
    let mut best = None;
    for user in users.flatten() {
        let file = user.path().join("config").join("localconfig.vdf");
        if let Ok(text) = std::fs::read_to_string(&file) {
            let n = count_friends(&parse_vdf(&text));
            best = Some(best.unwrap_or(0).max(n));
        }
    }
    best
}

/// Active games first: most recently played, then most played, then the rest
/// by name. Never-played installs sink to the bottom.
pub fn rank_games(mut games: Vec<SteamGame>) -> Vec<SteamGame> {
    games.sort_by(|a, b| {
        b.last_played
            .cmp(&a.last_played)
            .then(b.playtime_min.cmp(&a.playtime_min))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    games
}

/// The whole library under one Steam root, ranked.
pub fn read_library(root: &Path) -> Vec<SteamGame> {
    let stats = play_stats(root);
    let games = installed_games(root)
        .into_iter()
        .map(|mut g| {
            if let Some((last, minutes)) = stats.get(&g.app_id) {
                g.last_played = g.last_played.max(*last);
                g.playtime_min = *minutes;
            }
            g
        })
        .collect();
    rank_games(games)
}

/// Where Steam usually lives, for a home folder and (on Windows) the
/// Program Files folders.
pub fn candidate_roots(home: Option<&Path>, program_files: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = home {
        out.push(home.join(".steam").join("steam"));
        out.push(home.join(".local").join("share").join("Steam"));
        out.push(
            home.join(".var")
                .join("app")
                .join("com.valvesoftware.Steam")
                .join(".local")
                .join("share")
                .join("Steam"),
        );
        out.push(
            home.join("Library")
                .join("Application Support")
                .join("Steam"),
        );
    }
    for pf in program_files {
        out.push(pf.join("Steam"));
    }
    out
}

/// The first candidate that holds a Steam library.
pub fn find_root(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates
        .iter()
        .find(|root| root.join("steamapps").is_dir())
        .cloned()
}

/// This machine's Steam root, if Steam is installed.
pub fn detect_root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let program_files: Vec<PathBuf> = ["ProgramFiles(x86)", "ProgramFiles"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    find_root(&candidate_roots(home.as_deref(), &program_files))
}

/// The user's choices: on or off, and the games kept out of Pulse.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamPrefs {
    /// `None` until the user picks: on when Steam is found.
    #[serde(default)]
    pub on: Option<bool>,
    #[serde(default)]
    pub muted: Vec<u32>,
}

impl SteamPrefs {
    pub fn enabled(&self) -> bool {
        self.on.unwrap_or(true)
    }

    pub fn is_muted(&self, app_id: u32) -> bool {
        self.muted.contains(&app_id)
    }

    /// Mute or unmute one game.
    pub fn set_muted(&mut self, app_id: u32, muted: bool) {
        self.muted.retain(|id| *id != app_id);
        if muted {
            self.muted.push(app_id);
            self.muted.sort_unstable();
        }
    }
}

pub fn prefs_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PREFS_FILE)
}

pub fn load_prefs(config_dir: &Path) -> SteamPrefs {
    std::fs::read_to_string(prefs_path(config_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_prefs(config_dir: &Path, prefs: &SteamPrefs) -> Result<(), String> {
    let text = serde_json::to_string_pretty(prefs).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&prefs_path(config_dir), text.as_bytes())
}

/// The games that feed Pulse: unmuted, most recently played first.
pub fn feeding<'a>(games: &'a [SteamGame], prefs: &SteamPrefs) -> Vec<&'a SteamGame> {
    if !prefs.enabled() {
        return Vec::new();
    }
    games.iter().filter(|g| !prefs.is_muted(g.app_id)).collect()
}

/// Names of the games that feed Pulse and have been played, most recent
/// first, for idea prompts. Never-played library games are left out.
pub fn played_names(games: &[SteamGame], prefs: &SteamPrefs, max: usize) -> Vec<String> {
    feeding(games, prefs)
        .into_iter()
        .filter(|g| g.last_played > 0)
        .take(max)
        .map(|g| g.name.clone())
        .collect()
}

/// This check's Steam news fetches. Each one carries its game as the topic,
/// so Pulse's interest ranking and feedback apply to it.
pub fn requests(games: &[SteamGame], prefs: &SteamPrefs, max: usize) -> Vec<SourceReq> {
    feeding(games, prefs)
        .into_iter()
        .take(max)
        .map(|g| SourceReq {
            kind: SourceKind::Rss,
            url: g.news_feed(),
            name: format!("{} on Steam", g.name),
            topic: Some(g.name.clone()),
        })
        .collect()
}

/// Is a source post from a muted game? Its source name is "<game> on Steam".
pub fn muted_post(source_name: &str, games: &[SteamGame], prefs: &SteamPrefs) -> bool {
    games
        .iter()
        .filter(|g| prefs.is_muted(g.app_id))
        .any(|g| source_name == format!("{} on Steam", g.name))
}

/// A library game by name, ignoring case and surrounding space.
pub fn find_game<'a>(games: &'a [SteamGame], name: &str) -> Option<&'a SteamGame> {
    let want = name.trim();
    games.iter().find(|g| g.name.eq_ignore_ascii_case(want))
}

/// One line for Settings and the agent: what is feeding Pulse right now.
pub fn status_line(games: &[SteamGame], prefs: &SteamPrefs, found: bool) -> String {
    if !found {
        return "Steam is not installed on this computer.".into();
    }
    if !prefs.enabled() {
        return format!("Steam library: off ({} games found).", games.len());
    }
    let feeding = feeding(games, prefs);
    let muted = games.len() - feeding.len();
    let names: Vec<&str> = feeding
        .iter()
        .take(FEEDS_PER_CHECK)
        .map(|g| g.name.as_str())
        .collect();
    let mut line = match feeding.len() {
        1 => "Steam library: on, 1 game feeds Pulse".to_string(),
        n => format!("Steam library: on, {n} games feed Pulse"),
    };
    if muted > 0 {
        line.push_str(&format!(", {muted} muted"));
    }
    if !names.is_empty() {
        line.push_str(&format!(". Checked first: {}", names.join(", ")));
    }
    line.push('.');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_saved_friends_and_skips_the_friends_settings() {
        let text = r#""UserLocalConfigStore"
        {
            "friends"
            {
                "PersonaName" "me"
                "11111" { "name" "Ally" }
                "22222" { "name" "Bo" "NameHistory" { "0" "Bob" } }
                "33333" { "avatar" "x" }
                "communitypreferences" "x"
            }
        }"#;
        assert_eq!(count_friends(&parse_vdf(text)), 2);
        assert_eq!(count_friends(&parse_vdf("\"a\" {}")), 0);
    }

    #[test]
    fn workshop_acf_lists_installed_items_newest_first() {
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/mods/appworkshop_294100.acf"),
        )
        .unwrap();
        let items = parse_workshop_acf(&text);
        assert_eq!(
            items,
            vec![
                WorkshopItem {
                    id: 818773962,
                    size: 87294118,
                    updated: 1759000000
                },
                WorkshopItem {
                    id: 2009463077,
                    size: 4210112,
                    updated: 1757000000
                },
            ]
        );
        assert!(parse_workshop_acf("\"AppWorkshop\" { }").is_empty());
        let root = temp_root("workshop");
        let dir = root.join("steamapps/workshop");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("appworkshop_294100.acf"), &text).unwrap();
        assert_eq!(workshop_items(&root, 294100).len(), 2);
        assert!(workshop_items(&root, 255710).is_empty());
        std::fs::write(
            root.join("steamapps/appmanifest_294100.acf"),
            "\"AppState\" { \"appid\" \"294100\" \"installdir\" \"RimWorld\" \"buildid\" \"20555\" }",
        )
        .unwrap();
        assert_eq!(
            install_dir(&root, 294100),
            Some(root.join("steamapps/common/RimWorld"))
        );
        assert_eq!(build_id(&root, 294100).as_deref(), Some("20555"));
        assert_eq!(install_dir(&root, 1), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn other_cached_names_count_when_the_main_file_is_missing() {
        let root = std::env::temp_dir().join(format!("gh-steam-alt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = root.join("appcache/librarycache");
        std::fs::create_dir_all(cache.join("50/9f2e")).unwrap();
        std::fs::create_dir_all(cache.join("60")).unwrap();
        std::fs::write(cache.join("50/9f2e/library_capsule.jpg"), b"x").unwrap();
        std::fs::write(cache.join("60/library_hero.jpg"), b"x").unwrap();
        std::fs::write(cache.join("60_capsule_231x87.jpg"), b"x").unwrap();
        assert_eq!(
            local_cover(&root, 50, CoverKind::Tall),
            Some(cache.join("50/9f2e/library_capsule.jpg"))
        );
        // The hero beats the small capsule, wherever each one sits.
        assert_eq!(
            local_cover(&root, 60, CoverKind::Wide),
            Some(cache.join("60/library_hero.jpg"))
        );
        // The main name still wins over a fallback once it is there.
        std::fs::write(cache.join("60/header.jpg"), b"x").unwrap();
        assert_eq!(
            local_cover(&root, 60, CoverKind::Wide),
            Some(cache.join("60/header.jpg"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn store_details_name_hashed_art_only_on_steams_image_hosts() {
        let body = br#"{"1172470":{"success":true,"data":{
            "header_image":"https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1172470/abc123/header.jpg?t=1",
            "capsule_image":"https://cdn.akamai.steamstatic.com/steam/apps/1172470/capsule_231x87.jpg"}}}"#;
        assert_eq!(
            store_art_urls(body, 1172470),
            vec![
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1172470/abc123/header.jpg?t=1".to_string(),
                "https://cdn.akamai.steamstatic.com/steam/apps/1172470/capsule_231x87.jpg".to_string(),
            ]
        );
        let odd = br#"{"5":{"success":true,"data":{
            "header_image":"http://shared.akamai.steamstatic.com/x.jpg",
            "capsule_image":"https://evil.example/steamstatic.com/x.jpg"}}}"#;
        assert!(store_art_urls(odd, 5).is_empty());
        let sneaky =
            br#"{"6":{"data":{"header_image":"https://me@x.steamstatic.com.evil.example/a.jpg"}}}"#;
        assert!(store_art_urls(sneaky, 6).is_empty());
        assert!(store_art_urls(br#"{"7":{"success":false}}"#, 7).is_empty());
        assert!(store_art_urls(b"not json", 7).is_empty());
        assert_eq!(
            store_details_url(7),
            "https://store.steampowered.com/api/appdetails?appids=7&filters=basic"
        );
    }

    #[test]
    fn covers_come_from_the_store_cdn_or_the_local_library_cache() {
        assert_eq!(
            cover_url(570, CoverKind::Tall),
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/library_600x900.jpg"
        );
        assert_eq!(
            cover_url(570, CoverKind::Wide),
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/header.jpg"
        );
        assert_eq!(
            cover_cdn_urls(570, CoverKind::Tall),
            vec![
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/library_600x900_2x.jpg".to_string(),
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/library_600x900.jpg".to_string(),
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/header.jpg".to_string(),
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/capsule_616x353.jpg".to_string(),
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/570/library_capsule.jpg".to_string(),
            ]
        );
        let root = std::env::temp_dir().join(format!("gh-steam-covers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = root.join("appcache/librarycache");
        std::fs::create_dir_all(cache.join("20/0b57cb41")).unwrap();
        std::fs::create_dir_all(cache.join("30")).unwrap();
        std::fs::write(cache.join("10_library_600x900.jpg"), b"x").unwrap();
        std::fs::write(cache.join("20/0b57cb41/library_600x900.jpg"), b"x").unwrap();
        std::fs::write(cache.join("30/header.jpg"), b"x").unwrap();
        assert_eq!(
            local_cover(&root, 10, CoverKind::Tall),
            Some(cache.join("10_library_600x900.jpg"))
        );
        assert_eq!(
            local_cover(&root, 20, CoverKind::Tall),
            Some(cache.join("20/0b57cb41/library_600x900.jpg"))
        );
        assert_eq!(
            local_cover(&root, 30, CoverKind::Wide),
            Some(cache.join("30/header.jpg"))
        );
        assert_eq!(local_cover(&root, 30, CoverKind::Tall), None);
        assert_eq!(local_cover(&root, 40, CoverKind::Wide), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    const LIBRARY_LINUX: &str = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"/home/user/.local/share/Steam"
		"label"		""
		"apps"
		{
			"570"		"123"
		}
	}
	"1"
	{
		"path"		"/home/user/games/SteamLibrary"
		"apps"
		{
			"1091500"		"456"
		}
	}
}
"#;

    const LIBRARY_WINDOWS: &str = r#"
"libraryfolders"
{
	"contentstatsid"		"-1"
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
	}
}
"#;

    #[test]
    fn steam_state_flags_mark_games_with_an_update_waiting() {
        let m = |flags: u32| {
            parse_vdf(&format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\"730\"\n\t\"name\"\t\"Counter-Strike 2\"\n\t\"StateFlags\"\t\"{flags}\"\n}}\n"
            ))
        };
        assert!(!manifest_needs_update(&m(4)), "fully installed");
        assert!(manifest_needs_update(&m(6)), "installed + update required");
        assert!(manifest_needs_update(&m(1026)), "update started");
        assert!(!manifest_needs_update(&parse_vdf("\"AppState\"\n{\n}\n")));
    }

    fn manifest(id: u32, name: &str, last: u64) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"LastPlayed\"\t\t\"{last}\"\n}}\n"
        )
    }

    const LOCALCONFIG: &str = r#"
"UserLocalConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"Apps"
				{
					"570"
					{
						"LastPlayed"		"1700000000"
						"Playtime"		"5400"
					}
					"1091500"
					{
						"LastPlayed"		"1760000000"
						"Playtime"		"900"
					}
				}
			}
		}
	}
}
"#;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("grokhub-steam-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("steamapps")).unwrap();
        dir
    }

    #[test]
    fn parses_linux_and_windows_library_folders() {
        let linux = parse_vdf(LIBRARY_LINUX);
        let paths: Vec<&str> = linux
            .get("libraryfolders")
            .unwrap()
            .entries()
            .iter()
            .filter_map(|(_, e)| e.get("path").and_then(Vdf::str))
            .collect();
        assert_eq!(
            paths,
            [
                "/home/user/.local/share/Steam",
                "/home/user/games/SteamLibrary"
            ]
        );
        let windows = parse_vdf(LIBRARY_WINDOWS);
        assert_eq!(
            windows
                .at(&["libraryfolders", "1", "path"])
                .and_then(Vdf::str),
            Some("D:\\SteamLibrary")
        );
        assert_eq!(
            windows
                .at(&["libraryfolders", "0", "path"])
                .and_then(Vdf::str),
            Some("C:\\Program Files (x86)\\Steam")
        );
    }

    #[test]
    fn a_key_with_no_value_ends_only_its_own_block() {
        // Steam writes `"LastPlayed"` with no value for a game it never
        // launched; the siblings after it must still parse.
        let vdf = parse_vdf(
            "\"UserLocalConfigStore\" { \"Software\" { \"Valve\" { \"Steam\" { \"apps\" { \"570\" { \"LastPlayed\" } \"1091500\" { \"LastPlayed\" \"1700000000\" \"Playtime\" \"90\" } \"620\" { \"Playtime\" \"5\" } } } } } }",
        );
        let path = ["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"];
        let apps = vdf.at(&path).expect("apps block");
        let ids: Vec<&str> = apps.entries().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(ids, ["570", "1091500", "620"]);
        assert_eq!(
            apps.at(&["1091500", "LastPlayed"]).and_then(Vdf::str),
            Some("1700000000")
        );
        let mut stats = BTreeMap::new();
        merge_stats(&vdf, &mut stats);
        assert_eq!(
            stats.into_iter().collect::<Vec<_>>(),
            [(570, (0, 0)), (620, (0, 5)), (1091500, (1_700_000_000, 90))]
        );
        // A key with no value right before the end of input parses too.
        assert_eq!(
            parse_vdf("\"a\" { \"b\" \"1\" \"c\"")
                .at(&["a", "b"])
                .and_then(Vdf::str),
            Some("1")
        );
    }

    #[test]
    fn reads_manifests_and_skips_steam_runtimes() {
        let game = manifest_game(&parse_vdf(&manifest(570, "Dota 2", 1_700_000_000))).unwrap();
        assert_eq!(
            game,
            SteamGame {
                app_id: 570,
                name: "Dota 2".into(),
                last_played: 1_700_000_000,
                playtime_min: 0,
            }
        );
        assert_eq!(
            manifest_game(&parse_vdf(&manifest(1493710, "Proton Experimental", 0))),
            None
        );
        assert_eq!(
            manifest_game(&parse_vdf(&manifest(
                228980,
                "Steamworks Common Redistributables",
                0
            ))),
            None
        );
        assert_eq!(
            manifest_game(&parse_vdf("\"AppState\" { \"name\" \"No id\" }")),
            None
        );
    }

    #[test]
    fn reads_a_library_across_folders_with_play_stats() {
        let root = temp_root("lib");
        let second = root.join("second");
        std::fs::create_dir_all(second.join("steamapps")).unwrap();
        let folders = format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}",
            root.display().to_string().replace('\\', "\\\\"),
            second.display().to_string().replace('\\', "\\\\"),
        );
        std::fs::write(root.join("steamapps/libraryfolders.vdf"), folders).unwrap();
        std::fs::write(
            root.join("steamapps/appmanifest_570.acf"),
            manifest(570, "Dota 2", 0),
        )
        .unwrap();
        std::fs::write(
            root.join("steamapps/appmanifest_620.acf"),
            manifest(620, "Portal 2", 0),
        )
        .unwrap();
        std::fs::write(
            second.join("steamapps/appmanifest_1091500.acf"),
            manifest(1091500, "Cyberpunk 2077", 0),
        )
        .unwrap();
        let cfg = root.join("userdata/12345/config");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("localconfig.vdf"), LOCALCONFIG).unwrap();

        let games = read_library(&root);
        let names: Vec<&str> = games.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Cyberpunk 2077", "Dota 2", "Portal 2"]);
        assert_eq!(
            (games[0].last_played, games[0].playtime_min),
            (1_760_000_000, 900)
        );
        assert_eq!(
            (games[1].last_played, games[1].playtime_min),
            (1_700_000_000, 5400)
        );
        assert_eq!((games[2].last_played, games[2].playtime_min), (0, 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_the_root_only_where_steam_is_installed() {
        let home = std::env::temp_dir().join(format!("grokhub-steam-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let candidates = candidate_roots(Some(&home), &[PathBuf::from("/nowhere")]);
        assert_eq!(candidates[1], home.join(".local/share/Steam"));
        assert_eq!(candidates.last().unwrap(), &PathBuf::from("/nowhere/Steam"));
        assert_eq!(find_root(&candidates), None);
        std::fs::create_dir_all(home.join(".local/share/Steam/steamapps")).unwrap();
        assert_eq!(
            find_root(&candidates),
            Some(home.join(".local/share/Steam"))
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    fn game(id: u32, name: &str, last: u64, minutes: u64) -> SteamGame {
        SteamGame {
            app_id: id,
            name: name.into(),
            last_played: last,
            playtime_min: minutes,
        }
    }

    #[test]
    fn played_names_skip_muted_and_never_played_games() {
        let games = vec![
            game(1, "Helldivers 2", 30, 90),
            game(2, "Muted", 20, 60),
            game(3, "Never", 0, 0),
        ];
        let mut prefs = SteamPrefs::default();
        prefs.set_muted(2, true);
        assert_eq!(played_names(&games, &prefs, 8), vec!["Helldivers 2"]);
    }

    #[test]
    fn recently_played_games_lead_the_requests_and_muted_ones_drop() {
        let games = rank_games(vec![
            game(1, "Old Favorite", 1_600_000_000, 90_000),
            game(2, "Never Played", 0, 0),
            game(3, "Current Main", 1_760_000_000, 300),
            game(4, "Last Week", 1_759_000_000, 50),
        ]);
        let names: Vec<&str> = games.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(
            names,
            ["Current Main", "Last Week", "Old Favorite", "Never Played"]
        );

        let mut prefs = SteamPrefs::default();
        let reqs = requests(&games, &prefs, 2);
        assert_eq!(
            reqs,
            vec![
                SourceReq {
                    kind: SourceKind::Rss,
                    url: "https://store.steampowered.com/feeds/news/app/3/".into(),
                    name: "Current Main on Steam".into(),
                    topic: Some("Current Main".into()),
                },
                SourceReq {
                    kind: SourceKind::Rss,
                    url: "https://store.steampowered.com/feeds/news/app/4/".into(),
                    name: "Last Week on Steam".into(),
                    topic: Some("Last Week".into()),
                },
            ]
        );

        prefs.set_muted(3, true);
        let names: Vec<String> = requests(&games, &prefs, 2)
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, ["Last Week on Steam", "Old Favorite on Steam"]);
        assert!(muted_post("Current Main on Steam", &games, &prefs));
        assert!(!muted_post("Last Week on Steam", &games, &prefs));
        prefs.set_muted(3, false);
        assert!(prefs.muted.is_empty());

        prefs.on = Some(false);
        assert!(requests(&games, &prefs, 6).is_empty());
    }

    #[test]
    fn status_line_names_what_feeds_pulse() {
        let games = vec![
            game(10, "Current Main", 300, 60),
            game(20, "Old Save", 100, 5),
        ];
        let mut prefs = SteamPrefs::default();
        assert_eq!(
            status_line(&games, &prefs, false),
            "Steam is not installed on this computer."
        );
        assert_eq!(
            status_line(&games, &prefs, true),
            "Steam library: on, 2 games feed Pulse. Checked first: Current Main, Old Save."
        );
        prefs.set_muted(20, true);
        assert_eq!(
            status_line(&games, &prefs, true),
            "Steam library: on, 1 game feeds Pulse, 1 muted. Checked first: Current Main."
        );
        prefs.on = Some(false);
        assert_eq!(
            status_line(&games, &prefs, true),
            "Steam library: off (2 games found)."
        );
        assert_eq!(find_game(&games, " old save ").map(|g| g.app_id), Some(20));
        assert_eq!(find_game(&games, "Nope"), None);
    }

    #[test]
    fn steam_news_posts_name_their_game() {
        let req = &requests(
            &[game(10, "Current Main", 300, 60)],
            &SteamPrefs::default(),
            6,
        )[0];
        let rss = r#"<rss><channel><title>Current Main - Steam News</title><item><title>Patch 1.2</title><link>https://store.steampowered.com/news/app/10/view/1</link></item></channel></rss>"#;
        let items = crate::pulse_sources::parse(req, rss);
        assert_eq!(items[0].source_name, "Current Main on Steam");
        assert_eq!(items[0].topic.as_deref(), Some("Current Main"));
        assert_eq!(
            items[0].image.as_deref(),
            Some(
                "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/10/header.jpg"
            )
        );
        assert_eq!(header_image("https://example.com/feed.xml"), None);
    }

    #[test]
    fn prefs_round_trip_and_default_on() {
        let dir = std::env::temp_dir().join(format!("grokhub-steam-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_prefs(&dir), SteamPrefs::default());
        assert!(SteamPrefs::default().enabled());
        let prefs = SteamPrefs {
            on: Some(false),
            muted: vec![570],
        };
        save_prefs(&dir, &prefs).unwrap();
        assert_eq!(load_prefs(&dir), prefs);
        assert_eq!(
            std::fs::read_to_string(dir.join(PREFS_FILE)).unwrap(),
            "{\n  \"on\": false,\n  \"muted\": [\n    570\n  ]\n}"
        );
        assert_eq!(names(&dir), [PREFS_FILE], "no temp file is left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    /// A folder in the way makes the final rename fail.
    #[test]
    fn a_failed_prefs_save_leaves_no_temp_file() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-steam-prefs-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(PREFS_FILE)).unwrap();
        save_prefs(&dir, &SteamPrefs::default()).unwrap_err();
        assert_eq!(names(&dir), [PREFS_FILE]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vdf_handles_comments_escapes_and_bare_tokens() {
        let v = parse_vdf("// header\n\"a\" { \"quote\" \"say \\\"hi\\\"\" bare 12 }");
        assert_eq!(v.at(&["a", "quote"]).and_then(Vdf::str), Some("say \"hi\""));
        assert_eq!(v.at(&["A", "BARE"]).and_then(Vdf::str), Some("12"));
        assert_eq!(parse_vdf("\"x\" {").get("x"), Some(&Vdf::Block(Vec::new())));
    }
}
