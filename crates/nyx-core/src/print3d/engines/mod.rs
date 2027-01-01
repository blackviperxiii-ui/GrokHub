//! The slicer engines Print Lab can use, and which one is the default.
//!
//! Every engine here is AGPL-3.0. None is linked into or shipped with the app:
//! [`install`] downloads the maker's own release on request, and engines only
//! ever run as separate programs.
//!
//! - [`detect`] finds an engine that is already on the computer.
//! - [`release`] picks the maker's file for this computer.
//! - [`install`] unpacks, checks and removes the app's own copy.
//! - [`launch`] starts an engine the way its package needs.
//! - [`build`] reads a program's files before it is started.
//! - [`jobs`] tracks one install or remove per engine.

pub(in crate::print3d) mod build;
pub mod detect;
pub mod install;
pub mod jobs;
pub(super) mod launch;
pub mod release;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use detect::Host;
use install::{Health, Mark};

use super::slicer::{ORCA_SLICER, ORCA_VERSION};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum EngineId {
    OrcaSlicer,
    #[default]
    CrealityPrint,
    PrusaSlicer,
    BambuStudio,
    CuraEngine,
}

/// Keeps Creality Print off the desktop. Without it the program drops its
/// other arguments and opens its window.
pub(in crate::print3d) const CREALITY_CLI: &str = "--cli";

/// The switch every start of an engine begins with, for help and for slicing.
/// A Creality Print program is kept headless whichever engine it was chosen for.
fn headless_switch(id: EngineId, program: &Path) -> Option<&'static str> {
    let named_creality = program
        .to_string_lossy()
        .rsplit(['/', '\\'])
        .next()
        .is_some_and(|file| {
            let file = file.to_ascii_lowercase();
            file.starts_with("crealityprint")
                || file.starts_with("creality-print")
                || file.starts_with("creality print")
        });
    match id {
        EngineId::CrealityPrint => Some(CREALITY_CLI),
        EngineId::OrcaSlicer
        | EngineId::PrusaSlicer
        | EngineId::BambuStudio
        | EngineId::CuraEngine => named_creality.then_some(CREALITY_CLI),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Macos,
    Windows,
}

impl Os {
    pub fn current() -> Option<Self> {
        match std::env::consts::OS {
            "linux" => Some(Self::Linux),
            "macos" => Some(Self::Macos),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }
}

pub struct Engine {
    pub id: EngineId,
    pub name: &'static str,
    pub licence: &'static str,
    pub source_url: &'static str,
    /// The GitHub repository whose releases carry the maker's builds.
    pub repo: &'static str,
    /// The release this version of the app installs.
    pub tag: &'static str,
    linux: &'static [&'static str],
    macos: &'static [&'static str],
    windows: &'static [&'static str],
    /// Starts of the folder or app names it installs under, letters and digits only.
    folders: &'static [&'static str],
    /// Start of its AppImage file name, letters and digits only.
    appimage: Option<&'static str>,
    flatpak: Option<&'static str>,
    /// The maker ships Linux builds only through Flathub.
    linux_flatpak_only: bool,
    linux_arm: bool,
    /// Asks for the help text, which also proves the program starts.
    help: &'static [&'static str],
}

impl Engine {
    pub fn programs(&self, os: Os) -> &'static [&'static str] {
        match os {
            Os::Linux => self.linux,
            Os::Macos => self.macos,
            Os::Windows => self.windows,
        }
    }

    /// The pinned release number without the maker's tag prefix.
    pub fn version(&self) -> String {
        install::parse_version(self.tag).unwrap_or_else(|| self.tag.to_string())
    }

    /// The maker has a build for this kind of computer.
    pub fn has_build(&self, os: Os, arm: bool) -> bool {
        os != Os::Linux || !arm || self.linux_arm
    }
}

/// Every engine in [`EngineId`] order. The default engine is Creality Print.
pub const ENGINES: &[Engine] = &[
    Engine {
        id: EngineId::OrcaSlicer,
        name: "OrcaSlicer",
        licence: "AGPL-3.0",
        source_url: "https://github.com/OrcaSlicer/OrcaSlicer",
        repo: "OrcaSlicer/OrcaSlicer",
        tag: ORCA_VERSION,
        linux: &["orca-slicer", "OrcaSlicer", "orcaslicer"],
        macos: &["OrcaSlicer"],
        windows: &["orca-slicer.exe"],
        folders: &["orcaslicer"],
        appimage: Some("orcaslicer"),
        flatpak: Some("com.orcaslicer.OrcaSlicer"),
        linux_flatpak_only: false,
        linux_arm: true,
        help: &["--help"],
    },
    Engine {
        id: EngineId::CrealityPrint,
        name: "Creality Print",
        licence: "AGPL-3.0",
        source_url: "https://github.com/CrealityOfficial/CrealityPrint",
        repo: "CrealityOfficial/CrealityPrint",
        tag: "v8.0.0",
        linux: &["CrealityPrint", "crealityprint", "creality-print"],
        macos: &["CrealityPrint", "Creality Print"],
        windows: &["CrealityPrint.exe"],
        folders: &["creality"],
        appimage: Some("crealityprint"),
        flatpak: None,
        linux_flatpak_only: false,
        linux_arm: false,
        help: &[CREALITY_CLI, "--help"],
    },
    Engine {
        id: EngineId::PrusaSlicer,
        name: "PrusaSlicer",
        licence: "AGPL-3.0",
        source_url: "https://github.com/prusa3d/PrusaSlicer",
        repo: "prusa3d/PrusaSlicer",
        tag: "version_2.9.8",
        linux: &["prusa-slicer", "PrusaSlicer", "prusaslicer"],
        macos: &["PrusaSlicer"],
        windows: &["prusa-slicer-console.exe", "prusa-slicer.exe"],
        folders: &["prusa", "originalprusa"],
        appimage: Some("prusaslicer"),
        flatpak: Some("com.prusa3d.PrusaSlicer"),
        linux_flatpak_only: true,
        linux_arm: true,
        help: &["--help"],
    },
    Engine {
        id: EngineId::BambuStudio,
        name: "Bambu Studio",
        licence: "AGPL-3.0",
        source_url: "https://github.com/bambulab/BambuStudio",
        repo: "bambulab/BambuStudio",
        tag: "v02.09.02.65",
        linux: &["bambu-studio", "BambuStudio", "bambustudio"],
        macos: &["BambuStudio"],
        windows: &["bambu-studio.exe"],
        folders: &["bambustudio", "bambulab"],
        appimage: Some("bambustudio"),
        flatpak: Some("com.bambulab.BambuStudio"),
        linux_flatpak_only: false,
        linux_arm: false,
        help: &["--help"],
    },
    Engine {
        id: EngineId::CuraEngine,
        name: "CuraEngine",
        licence: "AGPL-3.0",
        source_url: "https://github.com/Ultimaker/CuraEngine",
        // The engine has no builds of its own; it comes inside UltiMaker Cura.
        repo: "Ultimaker/Cura",
        tag: "5.14.1",
        linux: &["CuraEngine", "curaengine"],
        macos: &["CuraEngine"],
        windows: &["CuraEngine.exe"],
        folders: &["ultimakercura", "cura"],
        appimage: None,
        flatpak: None,
        linux_flatpak_only: false,
        linux_arm: false,
        help: &["help"],
    },
];

const _: () = {
    let mut i = 0;
    while i < ENGINES.len() {
        assert!(
            ENGINES[i].id as usize == i,
            "ENGINES follows EngineId's order"
        );
        i += 1;
    }
};

pub fn engine(id: EngineId) -> &'static Engine {
    &ENGINES[id as usize]
}

/// Held by every slice, so the files it runs aren't replaced or removed.
static IN_USE: [RwLock<()>; ENGINES.len()] = [const { RwLock::new(()) }; ENGINES.len()];

/// Keep an engine's files in place until the guard is dropped.
pub fn keep_in_place(id: EngineId) -> RwLockReadGuard<'static, ()> {
    IN_USE[id as usize]
        .read()
        .unwrap_or_else(|e| e.into_inner())
}

/// Permission to replace or remove an engine's files; an error while a slice
/// needs them.
fn change_files(id: EngineId) -> Result<RwLockWriteGuard<'static, ()>, String> {
    match IN_USE[id as usize].try_write() {
        Ok(guard) => Ok(guard),
        Err(TryLockError::Poisoned(e)) => Ok(e.into_inner()),
        Err(TryLockError::WouldBlock) => Err(format!(
            "{} is slicing a model. Let it finish, then try again.",
            engine(id).name
        )),
    }
}

const SETTINGS_FILE: &str = "slicer-engines.json";
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    /// The engine the person chose; `None` follows [`EngineId::default`].
    #[serde(skip_serializing_if = "Option::is_none")]
    chosen: Option<EngineId>,
    /// What older files always wrote, Creality Print even when nobody chose it.
    #[serde(rename = "default", skip_serializing)]
    legacy: Option<EngineId>,
    /// Set when the person picks a default after Creality Print became the
    /// out-of-the-box engine. A saved OrcaSlicer without this was the old
    /// silent rewrite and is cleared on upgrade.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    default_asked: bool,
    custom: BTreeMap<EngineId, PathBuf>,
    checked: BTreeMap<EngineId, Checked>,
}

impl Settings {
    fn choice(&self) -> Option<EngineId> {
        match self.chosen {
            // Old builds rewrote unasked Creality Print defaults to OrcaSlicer
            // as `chosen`. Those are not real picks until `default_asked`.
            Some(EngineId::OrcaSlicer) if !self.default_asked => None,
            Some(id) => Some(id),
            None => {
                // Older files wrote "default" without "chosen". An unasked Orca
                // or Creality entry follows today's default (Creality Print).
                // Any other engine left in "default" was a real choice and is kept.
                self.legacy
                    .filter(|id| !matches!(id, EngineId::OrcaSlicer | EngineId::CrealityPrint))
            }
        }
    }

    fn engine(&self) -> EngineId {
        self.choice().unwrap_or_default()
    }

    /// Drop a silent OrcaSlicer `chosen` left by the old migration.
    fn migrate_silent_orca(&mut self) -> bool {
        if self.chosen == Some(EngineId::OrcaSlicer) && !self.default_asked {
            self.chosen = None;
            true
        } else {
            false
        }
    }
}

/// The last start check, kept until the program's path or file changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Checked {
    path: PathBuf,
    stamp: (u64, u64),
    size: Option<u64>,
    health: Health,
}

impl Checked {
    fn new(path: &Path, os: Os, health: Health) -> Option<Self> {
        Some(Self {
            stamp: stamp(path)?,
            size: detect::install_root(path, os).map(|root| detect::size(&root)),
            path: path.to_path_buf(),
            health,
        })
    }
}

fn read_settings_file(config: &Path) -> Settings {
    std::fs::read(config.join(SETTINGS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_settings_file(config: &Path, settings: &Settings) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&config.join(SETTINGS_FILE), &bytes)
}

/// Load settings, clearing a silent OrcaSlicer default once on upgrade.
fn read_settings(config: &Path) -> Settings {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = read_settings_file(config);
    if settings.migrate_silent_orca() {
        let _ = write_settings_file(config, &settings);
    }
    settings
}

fn edit_settings(config: &Path, edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = read_settings_file(config);
    let _ = settings.migrate_silent_orca();
    settings.chosen = settings.choice();
    edit(&mut settings);
    write_settings_file(config, &settings)
}

pub fn default_engine(config: &Path) -> EngineId {
    read_settings(config).engine()
}

pub fn set_default(config: &Path, id: EngineId) -> Result<(), String> {
    edit_settings(config, |s| {
        s.chosen = Some(id);
        s.default_asked = true;
    })
}

fn custom_path(config: &Path, id: EngineId) -> Option<PathBuf> {
    read_settings(config).custom.remove(&id)
}

/// Use the program at `path` for an engine, or go back to looking for it when
/// `path` is empty. A folder or a Mac app is searched for the program.
pub fn set_custom_path(config: &Path, host: &Host, id: EngineId, path: &str) -> Result<(), String> {
    let path = path.trim().trim_matches('"');
    if path.is_empty() {
        return edit_settings(config, |s| {
            s.custom.remove(&id);
        });
    }
    let engine = engine(id);
    let given = match (path.strip_prefix("~/"), &host.home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    };
    if !given.is_absolute() {
        return Err("Enter the full path to the program.".into());
    }
    let program = if given.is_dir() {
        detect::find_program(&given, engine.programs(host.os), 6)
            .ok_or_else(|| format!("{} isn't in that folder.", engine.name))?
    } else if given.is_file() {
        given
    } else {
        return Err("There is no file at that path.".into());
    };
    edit_settings(config, |s| {
        s.custom.insert(id, program);
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    /// The path the user typed.
    Custom,
    /// The app's own copy.
    Managed,
    /// Already on the computer.
    Found,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub path: PathBuf,
    pub origin: Origin,
}

/// The program an engine runs from: the user's path, then the app's own copy,
/// then one already on the computer.
pub fn resolve(config: &Path, host: &Host, id: EngineId) -> Option<Resolved> {
    resolve_with(config, host, id, &read_settings(config))
}

fn resolve_with(config: &Path, host: &Host, id: EngineId, set: &Settings) -> Option<Resolved> {
    let custom = set.custom.get(&id).filter(|p| p.is_file()).cloned();
    let at = |origin| move |path| Resolved { path, origin };
    custom
        .map(at(Origin::Custom))
        .or_else(|| install::managed(config, host, id).map(|m| at(Origin::Managed)(m.program)))
        .or_else(|| detect::detect(engine(id), host).map(at(Origin::Found)))
}

/// Why an engine can't slice here, and what to slice with instead. `None` when
/// a usable copy is here, or it can be downloaded for this computer.
pub fn unavailable(config: &Path, host: &Host, id: EngineId) -> Option<String> {
    let missing = engine(id);
    if let Some(found) = resolve(config, host, id) {
        return build::refusal(id, &found.path);
    }
    if missing.has_build(host.os, host.arm) {
        return None;
    }
    let other = ENGINES
        .iter()
        .find(|e| {
            resolve(config, host, e.id).is_some_and(|f| build::refusal(e.id, &f.path).is_none())
        })
        .or_else(|| ENGINES.iter().find(|e| e.has_build(host.os, host.arm)))?;
    Some(format!(
        "{} has no download for this computer. Choose {} under Slicer engines in Settings.",
        missing.name, other.name
    ))
}

/// One engine as Settings shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineView {
    pub id: EngineId,
    pub name: &'static str,
    pub licence: &'static str,
    pub source_url: &'static str,
    pub default: bool,
    /// The version Install and Update bring; `None` where Flathub decides.
    pub offered_version: Option<String>,
    pub can_install: bool,
    pub origin: Option<Origin>,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub size: Option<u64>,
    /// `None` until the program has been started once to check it.
    pub health: Option<Health>,
    /// Why this copy is never started.
    pub refusal: Option<String>,
    /// The app's own copy is an older release than the one offered.
    pub update: bool,
    pub custom_path: Option<PathBuf>,
    /// The user's path no longer leads to a file.
    pub custom_missing: bool,
}

pub fn list(config: &Path, host: &Host) -> Vec<EngineView> {
    let set = read_settings(config);
    ENGINES
        .iter()
        .map(|e| {
            let found = resolve_with(config, host, e.id, &set);
            let managed = found
                .as_ref()
                .filter(|f| f.origin == Origin::Managed)
                .and_then(|_| install::managed(config, host, e.id));
            let checked = found
                .as_ref()
                .and_then(|f| current_check(&set, e.id, &f.path));
            let tag = managed.as_ref().and_then(|m| m.tag.as_deref());
            let refusal = found.as_ref().and_then(|f| build::refusal(e.id, &f.path));
            let inside = found
                .as_ref()
                .filter(|f| headless_switch(e.id, &f.path).is_some())
                .and_then(|f| build::creality_version(&f.path));
            // Files beat a stale start-check (8.0 used to cache "7.3" from a
            // truncated Creality_Print V7.3. fragment). Take the higher.
            let version = build::higher_version(
                checked.and_then(|c| c.health.version.clone()),
                inside,
            )
            .or_else(|| tag.and_then(install::parse_version))
            .or_else(|| {
                found
                    .as_ref()
                    .and_then(|f| detect::version_in_path(&f.path))
            });
            let custom_path = set.custom.get(&e.id).cloned();
            EngineView {
                id: e.id,
                name: e.name,
                licence: e.licence,
                source_url: e.source_url,
                default: set.engine() == e.id,
                offered_version: (host.os != Os::Linux || !e.linux_flatpak_only)
                    .then(|| e.version()),
                can_install: e.has_build(host.os, host.arm),
                origin: found.as_ref().map(|f| f.origin),
                version,
                size: checked.and_then(|c| c.size),
                health: checked.map(|c| c.health.clone()),
                refusal,
                update: tag.is_some_and(|t| t != e.tag),
                custom_missing: custom_path.as_ref().is_some_and(|p| !p.is_file()),
                custom_path,
                path: found.map(|f| f.path),
            }
        })
        .collect()
}

fn stamp(path: &Path) -> Option<(u64, u64)> {
    let md = std::fs::metadata(path).ok()?;
    let modified = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((modified.as_millis() as u64, md.len()))
}

fn current_check<'a>(set: &'a Settings, id: EngineId, path: &Path) -> Option<&'a Checked> {
    set.checked
        .get(&id)
        .filter(|c| c.path == path && stamp(path) == Some(c.stamp))
}

/// Start each engine that was found and remember whether it ran, its version
/// and its size. With `again` false, one that was checked before is skipped.
pub fn check_found(
    config: &Path,
    host: &Host,
    only: Option<EngineId>,
    again: bool,
    check: &(dyn Fn(EngineId, &Path) -> Health + Sync),
) -> Result<(), String> {
    let set = read_settings(config);
    let due: Vec<_> = ENGINES
        .iter()
        .filter(|e| only.is_none_or(|id| id == e.id))
        .filter_map(|e| Some((e.id, resolve_with(config, host, e.id, &set)?)))
        .filter(|(id, f)| again || current_check(&set, *id, &f.path).is_none())
        .collect();
    let checked: Vec<_> = std::thread::scope(|scope| {
        let runs: Vec<_> = due
            .iter()
            .map(|(id, f)| {
                scope.spawn(move || {
                    let health = check(*id, &f.path);
                    Some((*id, Checked::new(&f.path, host.os, health)?))
                })
            })
            .collect();
        runs.into_iter().filter_map(|r| r.join().ok()?).collect()
    });
    if checked.is_empty() {
        return Ok(());
    }
    edit_settings(config, |s| s.checked.extend(checked))
}

/// Keep the result of a check an install already ran.
fn remember_check(config: &Path, os: Os, id: EngineId, path: &Path, health: Health) {
    if let Some(checked) = Checked::new(path, os, health) {
        let _ = edit_settings(config, |s| {
            s.checked.insert(id, checked);
        });
    }
}

/// The folder all managed engines but OrcaSlicer live in. OrcaSlicer keeps the
/// folder the Slicer tab already runs it from.
fn engines_dir(config: &Path) -> PathBuf {
    crate::runtime_download::bin_dir(config).join("slicers")
}

fn orca_mark(config: &Path) -> Option<Mark> {
    let program = ORCA_SLICER.program_path(config);
    let tag = std::fs::read_to_string(ORCA_SLICER.dir(config).join("version.txt")).ok()?;
    program.is_file().then(|| Mark {
        tag: Some(tag.trim().to_string()),
        program,
    })
}
