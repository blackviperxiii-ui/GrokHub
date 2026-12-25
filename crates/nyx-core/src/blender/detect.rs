//! Which Blenders are on this computer, and which one to use.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::proc_util::{command, output_within};
use crate::steam;

/// Names a Blender the usual places don't hold, such as an unzipped one:
/// `program = "D:/apps/blender/blender.exe"`.
pub const CONFIG_FILE: &str = "blender.toml";
/// Blender on Steam.
const STEAM_APP: u32 = 365670;
const VERSION_WAIT: Duration = Duration::from_secs(20);

/// The oldest Blender with `--command` and extensions, and the newest series
/// this was written for.
const OLDEST: (u32, u32) = (4, 2);
const NEWEST: (u32, u32) = (5, 2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl Version {
    /// From what `blender --version` prints: `Blender 5.2.6 LTS`, build
    /// lines after it, and at times a driver's own lines before it.
    pub fn parse(text: &str) -> Option<Self> {
        let number = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("Blender "))?
            .split_whitespace()
            .next()?;
        let mut parts = number.split('.').map(|part| part.parse().ok());
        Some(Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next().flatten().unwrap_or(0),
        })
    }

    /// The `4.2` in Blender's folder names.
    pub fn series(self) -> String {
        format!("{}.{}", self.major, self.minor)
    }

    pub fn support(self) -> Support {
        let series = (self.major, self.minor);
        if series < OLDEST {
            Support::TooOld
        } else if series > NEWEST {
            Support::Newer
        } else {
            Support::Full
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Support {
    /// Before 4.2: never run.
    TooOld,
    /// 4.2 to 5.2.
    Full,
    /// After 5.2: run, and say that it is untried.
    Newer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Blender {
    pub program: PathBuf,
    pub version: Version,
}

/// Where to look. The real ones come from [`Places::here`].
#[derive(Debug, Clone, Default)]
pub struct Places {
    pub config_dir: PathBuf,
    /// `blender` on `PATH`.
    pub on_path: Option<PathBuf>,
    pub home: Option<PathBuf>,
    /// The Windows Program Files folders.
    pub program_files: Vec<PathBuf>,
    /// Blender's folder in the Steam library.
    pub steam: Option<PathBuf>,
    /// `/`, so tests can stand in a folder of their own.
    pub root: PathBuf,
}

const EXE: &str = if cfg!(windows) {
    "blender.exe"
} else {
    "blender"
};

impl Places {
    pub fn here(config_dir: &Path) -> Self {
        Self {
            config_dir: config_dir.to_path_buf(),
            on_path: crate::runtime_download::find_on_path(EXE),
            home: crate::user_home(),
            program_files: ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
                .iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from)
                .collect(),
            steam: steam::detect_root().and_then(|root| steam::install_dir(&root, STEAM_APP)),
            root: PathBuf::from("/"),
        }
    }

    /// Every Blender program file there is, the person's own choice first.
    pub fn programs(&self) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = self.chosen().into_iter().collect();
        found.extend(self.on_path.clone());
        for files in &self.program_files {
            found.extend(inside(&files.join("Blender Foundation"), "Blender", EXE));
        }
        if cfg!(windows) {
            found.extend(self.steam.iter().map(|dir| dir.join(EXE)));
        } else {
            let mac = "Contents/MacOS/Blender";
            found.extend(inside(&self.root.join("Applications"), "Blender", mac));
            let flatpak = "flatpak/exports/bin/org.blender.Blender";
            found.push(self.root.join("snap/bin/blender"));
            found.push(self.root.join("var/lib").join(flatpak));
            found.extend(inside(&self.root.join("opt"), "blender", EXE));
            if let Some(home) = &self.home {
                found.extend(inside(&home.join("Applications"), "Blender", mac));
                found.push(home.join(".local/share").join(flatpak));
                // Where people unpack the download from blender.org.
                for dir in ["", "Downloads", "Applications", "apps", ".local/opt"] {
                    found.extend(inside(&home.join(dir), "blender-", EXE));
                }
            }
            if let Some(dir) = &self.steam {
                found.push(dir.join(EXE));
                found.push(dir.join("Blender.app").join(mac));
            }
        }
        let mut seen = Vec::new();
        found.retain(|program| {
            let real = program.canonicalize().unwrap_or_else(|_| program.clone());
            let new = program.is_file() && !seen.contains(&real);
            seen.push(real);
            new
        });
        found
    }

    /// The program [`CONFIG_FILE`] names.
    fn chosen(&self) -> Option<PathBuf> {
        let text = std::fs::read_to_string(self.config_dir.join(CONFIG_FILE)).ok()?;
        let table: toml::Table = text.parse().ok()?;
        let program = PathBuf::from(table.get("program")?.as_str()?.trim());
        program.is_absolute().then_some(program)
    }
}

/// `file` in each folder of `dir` whose name starts with `prefix`.
fn inside(dir: &Path, prefix: &str, file: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .map(|entry| entry.path().join(file))
        .collect();
    found.sort();
    found
}

type Stamp = (PathBuf, Option<SystemTime>);

/// Ask a program for its version. An answer is kept until the file changes,
/// since starting Blender takes a moment. No answer is asked for again.
fn version_of(program: &Path) -> Option<Version> {
    static KNOWN: Mutex<BTreeMap<Stamp, Version>> = Mutex::new(BTreeMap::new());
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let changed = program.metadata().and_then(|m| m.modified()).ok();
    let stamp = (program.to_path_buf(), changed);
    if let Some(version) = known().get(&stamp) {
        return Some(*version);
    }
    let said = output_within(command(program).arg("--version"), VERSION_WAIT, 16 * 1024);
    let version = said.as_deref().and_then(Version::parse)?;
    known().insert(stamp, version);
    Some(version)
}

/// The Blender to use: the person's own choice when it runs, else the newest
/// supported one, else one newer than that. One that is too old comes back
/// only when there is nothing better, so the caller can name it.
pub fn find(config_dir: &Path) -> Option<Blender> {
    find_in(&Places::here(config_dir))
}

pub fn find_in(places: &Places) -> Option<Blender> {
    let chosen = places.chosen();
    places
        .programs()
        .into_iter()
        .filter_map(|program| {
            let version = version_of(&program)?;
            Some(Blender { program, version })
        })
        .max_by_key(|blender| {
            let picked = chosen.as_ref() == Some(&blender.program);
            match blender.version.support() {
                Support::TooOld => (0, picked, blender.version),
                Support::Newer if !picked => (1, false, blender.version),
                Support::Full if !picked => (2, false, blender.version),
                _ => (3, true, blender.version),
            }
        })
}
