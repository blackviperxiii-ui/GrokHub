//! Mods 2 of 2: a mod's files, install, update and uninstall, the same as
//! the cabin's Mods page (`mods_ui/{install,drawer}.rs`). Every write waits
//! for a click on the sheet that lists each file to add, replace, delete or
//! restore. Downloads, hashing and unpacking run off the main thread, and the
//! game must be closed both when the plan is made and right before the first
//! write. The core does every write ([`nyx_core::mods::install`]); the
//! anti-cheat rules judge each plan before the sheet shows it. Desktop only
//! (`capabilities::mods`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

use nyx_agent::mods_net::ModsNet;
use nyx_core::game_profile::Profile;
use nyx_core::mods::anticheat::Screen;
use nyx_core::mods::install::{
    self as engine, Installer, Layout, Manifest, ModInfo, Plan, Removal,
};
use nyx_core::mods::modrinth::Instance;
use nyx_core::mods::rail::{installed_mods, ModGame};
use nyx_core::mods::{
    archive, managers, Download, Entry, ModClient, ModFile, ModSummary, Request, Source,
    SourceError,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::{capabilities, mods, ShellState};

/// Progress lines for the one install at a time ("Downloading x.zip…").
pub const JOB_EVENT: &str = "mods://job";

/// The page now waits for a browser download, so the drawer and the chat's
/// Install card both offer "I downloaded it".
pub const PICKUP_EVENT: &str = "mods://pickup";

/// How many files the drawer lists, newest first as the source sends them.
pub const FILES_SHOWN: usize = 6;

/// Why the game can't be written now ("Close Skyrim first."), asked again
/// right before the first write.
pub type Running = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// What waits for the user's click.
#[derive(Clone)]
pub enum Sheet {
    Install {
        plan: Plan,
        update: bool,
        note: Option<String>,
        running: Running,
        staging: PathBuf,
    },
    Remove {
        game: String,
        key: String,
        name: String,
        removal: Removal,
        warn: Option<String>,
        running: Running,
    },
}

/// One titled list on the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SheetList {
    pub title: String,
    pub rows: Vec<String>,
}

/// The sheet as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetView {
    pub token: u64,
    pub title: String,
    pub primary: String,
    /// "Into <folder>" for an install.
    pub into: Option<String>,
    pub lists: Vec<SheetList>,
    /// Amber lines: offline only, no published hash, game updated since.
    pub notes: Vec<String>,
}

impl Sheet {
    pub fn view(&self, token: u64) -> SheetView {
        fn list(title: &str, rows: Vec<String>) -> Option<SheetList> {
            (!rows.is_empty()).then(|| SheetList {
                title: format!("{title} ({})", rows.len()),
                rows,
            })
        }
        match self {
            Sheet::Install {
                plan, update, note, ..
            } => {
                let verb = if *update { "Update" } else { "Install" };
                let primary = match (*update, plan.offline_only.is_some()) {
                    (true, _) => "Update",
                    (false, true) => "Install for offline play",
                    (false, false) => "Install",
                };
                let mut lists = Vec::new();
                if *update {
                    lists.push(SheetList {
                        title: "The installed version comes out first".into(),
                        rows: Vec::new(),
                    });
                }
                lists.extend(list("Adds", plan.adds().map(|f| f.to.clone()).collect()));
                lists.extend(list(
                    "Replaces (backed up first)",
                    plan.replaces().map(|f| f.to.clone()).collect(),
                ));
                lists.extend(list(
                    "Turns on in the game's plugin list",
                    engine::plugins_to_enable(plan),
                ));
                let left_off = engine::plugins_left_off(plan).then(|| {
                    "This mod's plugins won't be turned on, because the game has no plugin list folder yet. Start the game once, then install the mod again or turn its plugins on in the game.".to_string()
                });
                SheetView {
                    token,
                    title: format!("{verb} {} {}?", plan.name, plan.version),
                    primary: primary.into(),
                    into: Some(format!("Into {}", plan.root.display())),
                    lists,
                    notes: plan
                        .offline_only
                        .iter()
                        .chain(note)
                        .chain(&left_off)
                        .cloned()
                        .collect(),
                }
            }
            Sheet::Remove {
                name,
                removal,
                warn,
                ..
            } => SheetView {
                token,
                title: format!("Uninstall {name}?"),
                primary: "Uninstall".into(),
                into: None,
                lists: [
                    list("Deletes", removal.deletes.clone()),
                    list("Puts back", removal.restores.clone()),
                    list("Keeps (you changed these since)", removal.kept.clone()),
                ]
                .into_iter()
                .flatten()
                .collect(),
                notes: warn.iter().cloned().collect(),
            },
        }
    }
}

/// A browser download the page waits to find in Downloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pickup {
    /// The game it is for: a Nexus or Thunderstore id means a different
    /// mod in another game.
    pub game: String,
    pub key: String,
    pub file_name: String,
    pub size: u64,
    pub since: SystemTime,
}

impl Pickup {
    pub fn is_for(&self, game: &str, key: &str) -> bool {
        self.game == game && self.key == key
    }
}

#[derive(Default)]
struct Work {
    /// The sheet waiting for a click, by token. One at a time.
    sheet: Option<(u64, Sheet)>,
    /// Set while a plan or a write runs.
    busy: bool,
    next: u64,
    pickup: Option<Pickup>,
    recovered: bool,
    /// The mod the chat asked to set up, waiting on the Mods page, by its
    /// ask number. One at a time: a newer ask replaces it.
    requested: Option<(u64, Requested)>,
    asks: u64,
}

fn work() -> std::sync::MutexGuard<'static, Work> {
    static WORK: OnceLock<Mutex<Work>> = OnceLock::new();
    WORK.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// A mod the chat asked to set up. Nothing is fetched or written for it:
/// the Mods page shows an Install card, and the user's click there starts
/// the same plan and sheet as the drawer's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requested {
    pub game: ModGame,
    pub source: Source,
    pub m: ModSummary,
    pub f: ModFile,
}

impl Requested {
    pub fn key(&self) -> String {
        mod_key(self.source, &self.m.id)
    }
}

/// Put the chat's ask on the Mods page, in place of any earlier one.
/// Returns its number, which Dismiss names.
pub fn request(r: Requested) -> u64 {
    let mut w = work();
    w.asks += 1;
    let n = w.asks;
    w.requested = Some((n, r));
    n
}

pub fn requested() -> Option<(u64, Requested)> {
    work().requested.clone()
}

/// Dismiss: only the ask the page showed, never a newer one, even for the
/// same mod.
pub fn drop_request(ask: u64) {
    let mut w = work();
    if w.requested.as_ref().is_some_and(|(n, _)| *n == ask) {
        w.requested = None;
    }
}

/// The mod's key in the records: `source:id`.
pub fn mod_key(source: Source, id: &str) -> String {
    format!("{}:{id}", source.id())
}

/// Split a recorded `source:id` key back into its source and mod id.
pub fn split_mod_key(key: &str) -> Option<(Source, &str)> {
    let (src, id) = key.split_once(':')?;
    if id.is_empty() {
        return None;
    }
    Some((Source::from_id(src)?, id))
}

fn staging_for(config: &Path, key: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let slug: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    nyx_core::mods::cache::mods_dir(config)
        .join("staging")
        .join(format!("{slug}-{n}"))
}

/// Roll back an install or uninstall a crash cut short, once per run.
/// Returns what it put right.
pub fn recover_once(config: &Path) -> Vec<String> {
    let active = {
        let mut w = work();
        if w.recovered {
            return Vec::new();
        }
        w.recovered = true;
        w.busy || w.sheet.is_some()
    };
    let lines = engine::recover(config);
    if !active {
        let _ = std::fs::remove_dir_all(nyx_core::mods::cache::mods_dir(config).join("staging"));
    }
    lines
}

// ------------------------------------------------------------ the target

/// Where a game's mods go on this PC.
#[derive(Clone)]
pub struct Target {
    pub layout: Layout,
    pub game_dir: PathBuf,
    pub root: PathBuf,
    pub build: Option<String>,
    pub running: Running,
}

/// Every process's name and command line, the same no-handle reads the
/// game guard uses.
fn processes_now() -> Vec<(String, String)> {
    #[cfg(target_os = "linux")]
    {
        nyx_desktop::game_guard::processes().unwrap_or_default()
    }
    #[cfg(windows)]
    {
        nyx_desktop::game_guard::process_names()
            .unwrap_or_default()
            .into_iter()
            .map(|(_, name)| (name, String::new()))
            .collect()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Vec::new()
    }
}

fn service_names() -> Vec<String> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        nyx_desktop::game_guard::service_names()
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        Vec::new()
    }
}

/// The game's exe names, lowercase, from its folder and one level down.
pub fn game_exes(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut scan = |d: &Path| {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if n.ends_with(".exe") {
                out.push(n);
            }
        }
    };
    scan(dir);
    for sub in ["bin", "bin/x64", "x64"] {
        scan(&dir.join(sub));
    }
    out
}

/// Why a game's mods can't be written now: the game is running.
pub fn running_line(
    procs: &[(String, String)],
    name: &str,
    app_id: Option<u32>,
    game_dir: &Path,
    wow: bool,
) -> Option<String> {
    let close = || Some(format!("Close {name} first."));
    if wow {
        return nyx_core::battlenet::wow_running(procs).and(close());
    }
    if let Some(id) = app_id {
        #[cfg(windows)]
        if nyx_desktop::game_guard::steam_running_app() == Some(id) {
            return close();
        }
        if nyx_core::game_companion::running_from_cmdlines(procs) == Some(id) {
            return close();
        }
    }
    let dir = game_dir.to_string_lossy().to_ascii_lowercase();
    let exes = game_exes(game_dir);
    let hit = procs.iter().any(|(n, cmdline)| {
        let n = n.to_ascii_lowercase();
        (!cmdline.is_empty() && cmdline.to_ascii_lowercase().contains(&dir))
            || exes
                .iter()
                .any(|e| *e == n || (n.len() >= 15 && e.starts_with(&n)))
    });
    // Minecraft runs as Java, named only by its launcher.
    let minecraft = app_id.is_none()
        && procs.iter().any(|(n, c)| {
            let n = n.to_ascii_lowercase();
            n.starts_with("minecraft") || c.contains(".minecraft")
        });
    (hit || minecraft).then(|| format!("Close {name} first."))
}

fn app_data() -> (Option<PathBuf>, Option<PathBuf>) {
    let roaming = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| nyx_core::user_home().map(|h| h.join(".config")));
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    (roaming, local)
}

/// The game's own folder on this PC.
pub fn game_dir(game: &ModGame, steam_root: Option<&Path>) -> Option<PathBuf> {
    let entry = game.entry;
    match (entry.steam_app_id, steam_root) {
        (Some(id), Some(root)) => nyx_core::steam::install_dir(root, id),
        _ if entry.id == "wow" => game.installs.iter().find_map(|i| {
            nyx_core::battlenet::wow_flavors(i)
                .first()
                .map(|f| f.dir(i))
        }),
        _ if entry.id == "minecraft" => nyx_core::mods::rail::minecraft_dir(),
        _ => None,
    }
    .filter(|d| d.is_dir())
}

/// Where `layout` puts mods under the game's folder.
pub fn root_of(layout: Layout, game_dir: &Path) -> PathBuf {
    if layout == Layout::Data {
        game_dir.join("Data")
    } else {
        game_dir.to_path_buf()
    }
}

/// Why the app won't install for a game at all, before any folder is read.
pub fn layout_for(entry: &Entry) -> Result<Layout, String> {
    let app = nyx_core::brand::product_name();
    let layout =
        engine::layout(entry.id).ok_or(format!("{app} doesn't install mods for this game yet."))?;
    match layout {
        Layout::Steam => Err("Steam installs Workshop items: subscribe in Steam.".into()),
        Layout::Manager(why) => Err(why.into()),
        _ => Ok(layout),
    }
}

/// Where this game's mods go, or why the app won't install here.
pub fn target(game: &ModGame) -> Result<Target, String> {
    let entry = game.entry;
    let layout = layout_for(entry)?;
    let steam_root = entry
        .steam_app_id
        .and_then(|_| nyx_core::steam::detect_root());
    let wow = entry.id == "wow";
    let game_dir = game_dir(game, steam_root.as_deref()).ok_or_else(|| {
        format!(
            "{} couldn't find {}'s folder on this PC.",
            nyx_core::brand::product_name(),
            entry.name
        )
    })?;
    let (roaming, local) = app_data();
    let places = managers::Places {
        game_dir: Some(&game_dir),
        appdata: roaming.as_deref(),
        local_appdata: local.as_deref(),
    };
    if let Some(m) = managers::managing(entry.id, places) {
        return Err(format!(
            "{m} looks after {} on this PC, so install its mods there.",
            entry.name
        ));
    }
    let build = match (entry.steam_app_id, steam_root.as_deref()) {
        (Some(id), Some(r)) => nyx_core::steam::build_id(r, id),
        _ => None,
    };
    let (name, app_id, dir) = (entry.name.to_string(), entry.steam_app_id, game_dir.clone());
    Ok(Target {
        layout,
        root: root_of(layout, &game_dir),
        game_dir,
        build,
        running: Arc::new(move || running_line(&processes_now(), &name, app_id, &dir, wow)),
    })
}

// ------------------------------------------------------------ the drawer

/// What a file's row offers, given what is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Offer {
    Install,
    Update {
        was: String,
    },
    Installed,
    Browser {
        url: String,
    },
    Steam {
        url: String,
    },
    /// The app won't write this game; the drawer's line says why.
    Blocked,
}

/// The cabin's `drawer::offer`.
pub fn offer(f: &ModFile, key: &str, installed: &[Manifest], blocked: bool) -> Offer {
    if let Download::Steam(id) = f.download {
        return Offer::Steam {
            url: nyx_core::mods::workshop::item_url(&id.to_string()),
        };
    }
    if blocked {
        return Offer::Blocked;
    }
    let version = file_version(f);
    match installed.iter().find(|i| i.mod_key == key) {
        Some(i) if i.version == version => Offer::Installed,
        // An update comes the same way the file does: a browser download
        // goes through the pickup again, only for the mod's main file.
        Some(i) => match &f.download {
            Download::Browser(url) if f.primary => Offer::Browser { url: url.clone() },
            _ => Offer::Update {
                was: i.version.clone(),
            },
        },
        None => match &f.download {
            Download::Browser(url) => Offer::Browser { url: url.clone() },
            _ => Offer::Install,
        },
    }
}

fn file_version(f: &ModFile) -> String {
    if f.version.is_empty() {
        f.name.clone()
    } else {
        f.version.clone()
    }
}

/// "4.2 MB" or "880 KB".
pub fn size_label(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{} KB", bytes.div_ceil(1_000))
    }
}

/// What getting a file would take, in a few words.
pub fn file_line(f: &ModFile) -> String {
    let mut parts = Vec::new();
    if !f.version.is_empty() {
        parts.push(f.version.clone());
    }
    if f.size > 0 {
        parts.push(size_label(f.size));
    }
    match f.download {
        Download::Direct(_) => {}
        Download::Browser(_) => parts.push("download on the site".into()),
        Download::Steam(_) => parts.push("subscribe in Steam".into()),
    }
    parts.join(" · ")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRow {
    pub id: String,
    pub name: String,
    pub line: String,
    pub offer: Offer,
    /// "I downloaded it" shows: the page is waiting for this browser download.
    pub waiting: bool,
}

/// The open mod's drawer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawerView {
    pub files: Vec<FileRow>,
    /// Why the app won't install for this game, shown above the files.
    pub blocked: Option<String>,
    /// Ids of the mods the main file needs.
    pub needs: Vec<String>,
    pub about: String,
    /// Author from the source detail when the caller didn't already have it.
    pub author: Option<String>,
    /// Web page URL from the source detail when the caller didn't already have it.
    pub page_url: Option<String>,
    /// The source failed, Offline only is on, or no file fits this Minecraft.
    pub note: Option<String>,
}

/// The files offered for a mod.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offered {
    pub files: Vec<ModFile>,
    /// The loader and game versions of each file, in the same order.
    pub fits: Vec<String>,
    /// Why no file is offered, when none runs in this Minecraft.
    pub none_fit: Option<String>,
}

impl Offered {
    pub fn fits_of(&self, id: &str) -> Option<&str> {
        let at = self.files.iter().position(|f| f.id == id)?;
        self.fits
            .get(at)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }
}

/// The Minecraft folder whose loader and version narrow the files.
pub fn minecraft_dir(game: &str) -> Option<PathBuf> {
    (game == "minecraft")
        .then(nyx_core::mods::rail::minecraft_dir)
        .flatten()
}

/// A mod's files. With a Minecraft folder, each says what it runs on and
/// only those that folder's instance runs are kept.
pub fn offered(
    client: &ModClient,
    (game, source, id): (&str, Source, &str),
    minecraft: Option<&Path>,
    now_ms: u64,
) -> Result<Offered, SourceError> {
    let Some(dir) = minecraft.filter(|_| game == "minecraft") else {
        return Ok(Offered {
            files: client.files(game, source, id, now_ms)?.value,
            ..Offered::default()
        });
    };
    let instance = Instance::detect(dir);
    let builds = client.builds(game, source, id, instance.as_ref(), now_ms)?;
    let none_fit = instance
        .filter(|_| builds.is_empty())
        .map(|i| format!("This mod has no file for {}.", i.label()));
    Ok(Offered {
        fits: builds.iter().map(|b| b.fits()).collect(),
        files: builds.into_iter().map(|b| b.file).collect(),
        none_fit,
    })
}

/// Add what each file runs on to its row.
pub fn label_rows(rows: &mut [FileRow], offered: &Offered) {
    for row in rows {
        if let Some(fits) = offered.fits_of(&row.id) {
            row.line = if row.line.is_empty() {
                fits.to_string()
            } else {
                format!("{} · {fits}", row.line)
            };
        }
    }
}

/// The drawer's rows from the source's files and what is installed.
pub fn drawer_rows(
    files: &[ModFile],
    (game, key): (&str, &str),
    installed: &[Manifest],
    blocked: bool,
    pickup: Option<&Pickup>,
) -> (Vec<FileRow>, Vec<String>) {
    let rows = files
        .iter()
        .take(FILES_SHOWN)
        .map(|f| FileRow {
            id: f.id.clone(),
            name: if f.name.is_empty() {
                f.shown_name("Download").to_string()
            } else {
                f.name.clone()
            },
            line: file_line(f),
            offer: offer(f, key, installed, blocked),
            waiting: pickup.is_some_and(|p| p.is_for(game, key) && p.file_name == f.file_name),
        })
        .collect();
    let needs = files
        .iter()
        .find(|f| f.primary)
        .or(files.first())
        .map(|f| f.deps.clone())
        .unwrap_or_default();
    (rows, needs)
}

/// The chat's ask as the Mods page's Install card shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestedView {
    /// The ask's number: Dismiss drops this ask and no newer one.
    pub ask: u64,
    pub key: String,
    pub game: String,
    pub source: &'static str,
    pub source_label: &'static str,
    /// "Install Sodium for Minecraft?"
    pub title: String,
    /// "sodium-0.6.0.jar · 0.6.0 · 1.0 MB · from Modrinth · asked for in chat"
    pub line: String,
    /// The game's risk line, as the drawer's game header gives it.
    pub risk: String,
    /// Why the app won't install for this game.
    pub blocked: Option<String>,
    #[serde(rename = "mod")]
    pub m: mods::ModRow,
    pub file: FileRow,
}

/// The card for the chat's ask, given what is installed and why the game
/// can't be written, if it can't.
pub fn requested_view(
    (ask, r): (u64, &Requested),
    installed: &[Manifest],
    blocked: Option<String>,
    pickup: Option<&Pickup>,
) -> RequestedView {
    let key = r.key();
    let (mut rows, _) = drawer_rows(
        std::slice::from_ref(&r.f),
        (r.game.entry.id, &key),
        installed,
        blocked.is_some(),
        pickup,
    );
    let line = [r.f.shown_name(&r.m.name).to_string(), file_line(&r.f)]
        .into_iter()
        .chain([
            format!("from {}", r.source.label()),
            "asked for in chat".to_string(),
        ])
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    RequestedView {
        ask,
        game: r.game.entry.id.to_string(),
        source: r.source.id(),
        source_label: r.source.label(),
        title: format!("Install {} for {}?", r.m.name, r.game.entry.name),
        line,
        risk: r.game.entry.risk.to_string(),
        blocked,
        m: mods::mod_row(&r.m),
        file: rows.remove(0),
        key,
    }
}

// ------------------------------------------------------------ the plan

/// Download (or take the browser's copy), check, unpack, place, plan and
/// screen. The plan then waits on the sheet.
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    config: &Path,
    t: &Target,
    entry: &Entry,
    profile: &Profile,
    source: Source,
    (id, name): (&str, &str),
    f: &ModFile,
    file: &Path,
    staging: &Path,
) -> Result<Sheet, String> {
    let checked = archive::verify(file, f.hash.as_ref())?;
    let unpacked = staging.join("files");
    let staged = archive::stage(file, &f.file_name, &unpacked).map_err(|e| e.line())?;
    let folder = if t.layout == Layout::BepInEx {
        id
    } else {
        name
    };
    let placed = engine::place(t.layout, &staged, folder)?;
    let pack = id.to_ascii_lowercase().contains("bepinexpack");
    if t.layout == Layout::BepInEx && !pack && !t.game_dir.join("BepInEx").is_dir() {
        return Err("This mod needs BepInEx. Install BepInExPack for this game first.".into());
    }
    let key = mod_key(source, id);
    let info = ModInfo {
        key: key.clone(),
        name: name.to_string(),
        version: file_version(f),
        build: t.build.clone(),
    };
    let mut plan = engine::plan(config, entry.id, &t.root, &unpacked, &placed, &info)?;
    match nyx_core::mods::anticheat::screen(&plan, entry, profile) {
        Screen::Clear => {}
        Screen::OfflineOnly(note) => plan.offline_only = Some(note),
        Screen::Refused(why) => return Err(why),
    }
    let update = engine::installed(config, Some(entry.id))
        .iter()
        .any(|i| i.mod_key == key);
    Ok(Sheet::Install {
        plan,
        update,
        note: (!checked).then(|| {
            format!(
                "{} publishes no hash {} can check for this file.",
                source.label(),
                nyx_core::brand::product_name()
            )
        }),
        running: t.running.clone(),
        staging: staging.to_path_buf(),
    })
}

/// Park a sheet for the click; returns what the page shows.
pub fn park(sheet: Sheet) -> SheetView {
    let mut w = work();
    w.next += 1;
    let token = w.next;
    let view = sheet.view(token);
    let keep = match &sheet {
        Sheet::Install { staging, .. } => Some(staging.clone()),
        Sheet::Remove { .. } => None,
    };
    if let Some((_, Sheet::Install { staging, .. })) = w.sheet.replace((token, sheet)) {
        if keep.as_deref() != Some(staging.as_path()) {
            let _ = std::fs::remove_dir_all(staging);
        }
    }
    view
}

/// Run the parked sheet's write, after its button was clicked. The line
/// says what happened.
pub fn confirm(config: &Path, token: u64) -> Result<String, String> {
    let sheet = {
        let mut w = work();
        if w.busy {
            return Err("Another mod operation is still running.".into());
        }
        match w.sheet.take() {
            Some((t, s)) if t == token => {
                w.busy = true;
                s
            }
            other => {
                w.sheet = other;
                return Err("That sheet is gone. Start again.".into());
            }
        }
    };
    struct BusyGuard;
    impl Drop for BusyGuard {
        fn drop(&mut self) {
            work().busy = false;
        }
    }
    let _busy_guard = BusyGuard;
    match sheet {
        Sheet::Install {
            plan,
            update,
            running,
            staging,
            ..
        } => {
            let check = || running();
            let inst = Installer::new(config, &check);
            let now = nyx_core::now_ms();
            let done = if update {
                inst.update(&plan, now).map(|(_, m)| m)
            } else {
                inst.apply(&plan, now)
            };
            let _ = std::fs::remove_dir_all(&staging);
            done.map(|m| {
                format!(
                    "{} {} is in. Uninstall puts every file back.",
                    m.name, m.version
                )
            })
        }
        Sheet::Remove {
            game,
            key,
            name,
            running,
            ..
        } => {
            let check = || running();
            let r = Installer::new(config, &check).uninstall(&game, &key)?;
            Ok(if r.kept.is_empty() {
                format!("{name} is out; the folder is as it was.")
            } else {
                format!(
                    "{name} is out. Kept {} you changed since: {}.",
                    if r.kept.len() == 1 {
                        "one file"
                    } else {
                        "files"
                    },
                    r.kept.join(", ")
                )
            })
        }
    }
}

/// Close the sheet without writing.
pub fn cancel(token: u64) {
    let mut w = work();
    if w.sheet.as_ref().is_some_and(|(t, _)| *t == token) {
        if let Some((_, Sheet::Install { staging, .. })) = w.sheet.take() {
            let _ = std::fs::remove_dir_all(staging);
        }
    }
}

/// The uninstall sheet for an installed mod.
pub fn remove_sheet(
    config: &Path,
    game: &str,
    key: &str,
    build: Option<&str>,
    running: Running,
) -> Result<Sheet, String> {
    let m = engine::installed(config, Some(game))
        .into_iter()
        .find(|m| m.mod_key == key)
        .ok_or_else(|| {
            format!(
                "That mod isn't installed by {}.",
                nyx_core::brand::product_name()
            )
        })?;
    let idle = || None;
    let (removal, warn) = Installer::new(config, &idle).preview(game, key, build)?;
    Ok(Sheet::Remove {
        game: game.to_string(),
        key: key.to_string(),
        name: m.name,
        removal,
        warn,
        running,
    })
}

/// What "I downloaded it" says when the file isn't there.
pub fn missing_download(p: &Pickup, f: Option<&ModFile>, mod_name: &str) -> String {
    let name = f.map_or("", |f| f.name.as_str());
    let fallback = if mod_name.trim().is_empty() {
        "The download"
    } else {
        mod_name
    };
    format!(
        "{} isn't in Downloads yet. Let the download finish, then try again.",
        nyx_core::mods::source::shown_name(&p.file_name, name, fallback)
    )
}

/// The browser download for `p` in `downloads`, if it is there.
pub fn find_download(downloads: &Path, p: &Pickup) -> Option<PathBuf> {
    nyx_core::mods::pickup::find(downloads, &p.file_name, p.size, p.since)
}

// ------------------------------------------------------------ installed

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OursRow {
    pub key: String,
    pub source: Option<&'static str>,
    pub source_label: Option<&'static str>,
    pub mod_id: Option<String>,
    pub name: String,
    pub version: String,
    pub offline_only: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherRow {
    pub name: String,
    pub detail: String,
    pub link: Option<String>,
}

/// The Installed tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledView {
    pub ours: Vec<OursRow>,
    pub others: Vec<OtherRow>,
    /// An install or uninstall a crash cut short, put right on first open.
    pub recovered: Option<String>,
}

/// Ours, and what the game has that the app didn't put there (an addon
/// folder a mod of ours made is listed once, as ours).
pub fn installed_view(ours: Vec<Manifest>, others: Vec<OtherRow>) -> InstalledView {
    let others = others
        .into_iter()
        .filter(|r| {
            !ours
                .iter()
                .any(|m| m.dirs.iter().any(|d| d.ends_with(&format!("/{}", r.name))))
        })
        .collect();
    InstalledView {
        ours: ours
            .into_iter()
            .map(|m| {
                let parsed = split_mod_key(&m.mod_key);
                OursRow {
                    source: parsed.map(|(s, _)| s.id()),
                    source_label: parsed.map(|(s, _)| s.label()),
                    mod_id: parsed.map(|(_, id)| id.to_string()),
                    key: m.mod_key,
                    name: m.name,
                    version: m.version,
                    offline_only: m.offline_only,
                }
            })
            .collect(),
        others,
        recovered: None,
    }
}

// ------------------------------------------------------------ commands

fn game_of(game: &str) -> Result<ModGame, String> {
    let rail = mods::rail_now(nyx_core::now_ms());
    rail.games
        .iter()
        .find(|g| g.entry.id == game)
        .cloned()
        .ok_or_else(|| format!("{} doesn't mod that game.", nyx_core::brand::product_name()))
}

fn file_of(
    config: &Path,
    game: &str,
    source: Source,
    id: &str,
    file: &str,
) -> Result<ModFile, String> {
    let got = offered(
        &mods::client(config),
        (game, source, id),
        minecraft_dir(game).as_deref(),
        nyx_core::now_ms(),
    )
    .map_err(|e| e.line())?;
    got.files
        .into_iter()
        .find(|f| f.id == file)
        .ok_or_else(|| "That file isn't on the mod's list any more.".into())
}

/// Take the one-job flag for this mod's plan. Starting it answers the
/// chat's ask for the same mod in the same game, so its card goes.
pub fn begin_plan(game: &str, key: &str) -> Result<(), String> {
    let mut w = work();
    if w.busy {
        return Err("Another install is getting ready. Wait for it first.".into());
    }
    w.busy = true;
    if w.requested
        .as_ref()
        .is_some_and(|(_, r)| r.game.entry.id == game && r.key() == key)
    {
        w.requested = None;
    }
    Ok(())
}

pub fn end_plan() {
    work().busy = false;
}

/// Plan an install with the busy flag held; frees staging on failure.
fn plan_job(
    app: &AppHandle,
    config: &Path,
    game: &ModGame,
    source: Source,
    mod_ref: (&str, &str),
    f: &ModFile,
    from: Option<PathBuf>,
) -> Result<SheetView, String> {
    begin_plan(game.entry.id, &mod_key(source, mod_ref.0))?;
    struct PlanGuard;
    impl Drop for PlanGuard {
        fn drop(&mut self) {
            end_plan();
        }
    }
    let _plan_guard = PlanGuard;
    let say = |line: String| {
        let _ = app.emit(JOB_EVENT, line);
    };
    say(format!("Getting {} ready…", mod_ref.1));
    let staging = staging_for(config, &mod_key(source, mod_ref.0));
    let run = || -> Result<Sheet, String> {
        let t = target(game)?;
        if let Some(why) = (t.running)() {
            return Err(why);
        }
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        let file = match from {
            Some(p) => p,
            None => {
                let Download::Direct(url) = &f.download else {
                    return Err("This file downloads on the site.".into());
                };
                say(format!("Downloading {}…", f.shown_name(mod_ref.1)));
                let dest = staging.join("download");
                let req = Request::get(source, url.clone())
                    .header("User-Agent", &nyx_core::mods::modrinth::user_agent());
                ModsNet::new(config.to_path_buf(), true)
                    .download(&req, &dest)
                    .map_err(|e| e.line())?;
                dest
            }
        };
        say("Checking the download…".into());
        let profile = nyx_core::game_profile::profile(
            game.entry.protection,
            Some(&t.game_dir),
            &service_names(),
        );
        prepare(
            config, &t, game.entry, &profile, source, mod_ref, f, &file, &staging,
        )
    };
    let out = run();
    drop(_plan_guard);
    match out {
        Ok(sheet) => Ok(park(sheet)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            Err(e)
        }
    }
}

fn source_of(source: &str) -> Result<Source, String> {
    Source::from_id(source).ok_or_else(|| format!("No source {source}."))
}

/// The open mod's drawer: its files with what each offers, what the main
/// file needs, and the description.
#[tauri::command]
pub(crate) async fn mods_files(
    state: State<'_, ShellState>,
    game: String,
    source: String,
    id: String,
    summary: String,
) -> Result<DrawerView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (g, src) = mods::game_source(&mods::rail_now(nyx_core::now_ms()), &game, &source)?;
        if nyx_core::offline::enabled() {
            return Ok(DrawerView {
                files: Vec::new(),
                blocked: None,
                needs: Vec::new(),
                about: summary,
                author: None,
                page_url: None,
                note: Some("Offline only is on.".into()),
            });
        }
        let client = mods::client(&dir);
        let now = nyx_core::now_ms();
        let detail = client.detail(&game, src, &id, now);
        let files = offered(
            &client,
            (&game, src, &id),
            minecraft_dir(&game).as_deref(),
            now,
        );
        let note = match (&detail, &files) {
            (Err(e), _) | (_, Err(e)) => Some(e.line()),
            _ => None,
        };
        let files = files.unwrap_or_default();
        let detail_val = detail.ok().map(|d| d.value);
        let author = detail_val
            .as_ref()
            .map(|d| d.summary.author.trim().to_string())
            .filter(|t| !t.is_empty());
        let page_url = detail_val
            .as_ref()
            .map(|d| mods::web_page(d.summary.page_url.trim()))
            .filter(|t| !t.is_empty());
        let about = detail_val
            .map(|d| d.description)
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(summary);
        // In the note, which takes the place of the "lists no files" line.
        let note = note.or_else(|| files.none_fit.clone());
        let blocked = target(&g).err();
        let key = mod_key(src, &id);
        let installed = engine::installed(&dir, Some(&game));
        let pickup = work().pickup.clone();
        let (mut rows, needs) = drawer_rows(
            &files.files,
            (&game, &key),
            &installed,
            blocked.is_some(),
            pickup.as_ref(),
        );
        label_rows(&mut rows, &files);
        Ok(DrawerView {
            files: rows,
            blocked,
            needs,
            about,
            author,
            page_url,
            note,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Install or Update on a file with a direct link: download, check, unpack
/// and plan. The sheet then waits for its button.
#[tauri::command]
pub(crate) async fn mods_plan_install(
    app: AppHandle,
    state: State<'_, ShellState>,
    game: String,
    source: String,
    id: String,
    name: String,
    file: String,
) -> Result<SheetView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let src = source_of(&source)?;
        let g = game_of(&game)?;
        let f = file_of(&dir, &game, src, &id, &file)?;
        plan_job(&app, &dir, &g, src, (&id, &name), &f, None)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// "Download on <site>": remember the file, so "I downloaded it" can take
/// it from Downloads. Opening the page is the page's own link.
#[tauri::command]
pub(crate) async fn mods_wait_for_browser(
    app: AppHandle,
    state: State<'_, ShellState>,
    game: String,
    source: String,
    id: String,
    file: String,
) -> Result<(), String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let src = source_of(&source)?;
        let f = file_of(&dir, &game, src, &id, &file)?;
        work().pickup = Some(Pickup {
            game,
            key: mod_key(src, &id),
            file_name: f.file_name,
            size: f.size,
            since: SystemTime::now() - std::time::Duration::from_secs(5),
        });
        let _ = app.emit(PICKUP_EVENT, ());
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// "I downloaded it": take the browser's copy from Downloads and plan, or
/// say it isn't there yet.
#[tauri::command]
pub(crate) async fn mods_pickup_download(
    app: AppHandle,
    state: State<'_, ShellState>,
    game: String,
    source: String,
    id: String,
    name: String,
    file: String,
) -> Result<SheetView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let src = source_of(&source)?;
        let key = mod_key(src, &id);
        let p = work()
            .pickup
            .clone()
            .filter(|p| p.is_for(&game, &key))
            .ok_or("Download it on the site first.")?;
        let found = nyx_core::mods::pickup::downloads_folder()
            .and_then(|d| find_download(&d, &p))
            .ok_or_else(|| {
                let f = p
                    .file_name
                    .contains('/')
                    .then(|| file_of(&dir, &game, src, &id, &file).ok())
                    .flatten();
                missing_download(&p, f.as_ref(), &name)
            })?;
        let g = game_of(&game)?;
        let f = file_of(&dir, &game, src, &id, &file)?;
        let sheet = plan_job(&app, &dir, &g, src, (&id, &name), &f, Some(found))?;
        if work()
            .pickup
            .as_ref()
            .is_some_and(|cur| cur.is_for(&game, &key))
        {
            work().pickup = None;
        }
        Ok(sheet)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Uninstall on an installed mod: what it would delete and put back.
#[tauri::command]
pub(crate) async fn mods_plan_uninstall(
    state: State<'_, ShellState>,
    game: String,
    key: String,
) -> Result<SheetView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let g = game_of(&game)?;
        let t = target(&g).ok();
        let running: Running = t
            .as_ref()
            .map(|t| t.running.clone())
            .unwrap_or_else(|| Arc::new(|| None));
        let build = t.and_then(|t| t.build);
        remove_sheet(&dir, &game, &key, build.as_deref(), running).map(park)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The sheet's primary button: write. The line says what happened.
#[tauri::command]
pub(crate) async fn mods_confirm(
    state: State<'_, ShellState>,
    token: u64,
) -> Result<String, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || confirm(&dir, token))
        .await
        .map_err(|e| e.to_string())?
}

/// The sheet's Cancel.
#[tauri::command]
pub(crate) fn mods_cancel(token: u64) -> Result<(), String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    cancel(token);
    Ok(())
}

/// The Install card for the mod the chat asked to set up, if there is one.
#[tauri::command]
pub(crate) async fn mods_requested(
    state: State<'_, ShellState>,
) -> Result<Option<RequestedView>, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some((ask, r)) = requested() else {
            return Ok(None);
        };
        let blocked = target(&r.game).err();
        let installed = engine::installed(&dir, Some(r.game.entry.id));
        let pickup = work().pickup.clone();
        Ok(Some(requested_view(
            (ask, &r),
            &installed,
            blocked,
            pickup.as_ref(),
        )))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The Install card's Dismiss.
#[tauri::command]
pub(crate) fn mods_drop_request(ask: u64) -> Result<(), String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    drop_request(ask);
    Ok(())
}

/// The Installed tab for one game.
#[tauri::command]
pub(crate) async fn mods_installed(
    state: State<'_, ShellState>,
    game: String,
) -> Result<InstalledView, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let recovered = recover_once(&dir);
        let g = game_of(&game)?;
        let others = installed_mods(&g, nyx_core::steam::detect_root().as_deref())
            .into_iter()
            .map(|r| OtherRow {
                name: r.name,
                detail: r.detail,
                link: r.link,
            })
            .collect();
        let mut view = installed_view(engine::installed(&dir, Some(&game)), others);
        view.recovered = (!recovered.is_empty()).then(|| recovered.join(" "));
        Ok(view)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
#[path = "mods_install_tests.rs"]
mod tests;
