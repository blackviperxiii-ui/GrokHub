//! Find a slicer that is already on the computer. Everything read from the
//! computer comes in through [`Host`], so one test run covers every OS layout.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use super::{install, Engine, Os};

/// Folders deep enough for a vendor folder, a version folder and a Mac app.
const SEARCH_DEPTH: usize = 5;
/// Entries one search reads before it gives up.
const SEARCH_ENTRIES: usize = 20_000;

#[derive(Debug, Clone)]
pub struct Host {
    pub os: Os,
    pub arm: bool,
    pub home: Option<PathBuf>,
    /// `PATH`, absolute folders only.
    pub path: Vec<PathBuf>,
    /// Folders that hold one folder per program (`/opt`, `Program Files`).
    pub roots: Vec<PathBuf>,
    /// Folders that hold Flatpak launchers.
    pub flatpak: Vec<PathBuf>,
    /// Where the system's own tools are (`hdiutil`); `None` lets the system
    /// find them.
    pub tools: Option<PathBuf>,
}

impl Host {
    /// This computer; `None` on a phone or tablet.
    pub fn current() -> Option<Self> {
        let os = Os::current()?;
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let home = var(if os == Os::Windows {
            "USERPROFILE"
        } else {
            "HOME"
        });
        let in_home = |rel: &str| home.as_ref().map(|h| h.join(rel));
        let (roots, flatpak) = match os {
            Os::Linux => (
                vec![Some("/opt".into()), in_home("Applications")],
                vec![
                    in_home(FLATPAK_USER_BIN),
                    Some("/var/lib/flatpak/exports/bin".into()),
                ],
            ),
            Os::Macos => (
                vec![Some("/Applications".into()), in_home("Applications")],
                vec![],
            ),
            Os::Windows => (
                vec![
                    var("ProgramFiles"),
                    var("ProgramFiles(x86)"),
                    var("LOCALAPPDATA").map(|d| d.join("Programs")),
                ],
                vec![],
            ),
        };
        Some(Self {
            os,
            arm: std::env::consts::ARCH == "aarch64",
            path: std::env::var_os("PATH")
                .map(|p| {
                    std::env::split_paths(&p)
                        .filter(|d| d.is_absolute())
                        .collect()
                })
                .unwrap_or_default(),
            roots: roots.into_iter().flatten().collect(),
            flatpak: flatpak.into_iter().flatten().collect(),
            tools: (os == Os::Macos).then(|| "/usr/bin".into()),
            home,
        })
    }

    pub(super) fn tool(&self, name: &str) -> PathBuf {
        self.tools
            .as_ref()
            .map_or_else(|| name.into(), |dir| dir.join(name))
    }
}

pub(super) const FLATPAK_USER_BIN: &str = ".local/share/flatpak/exports/bin";

pub fn detect(engine: &Engine, host: &Host) -> Option<PathBuf> {
    on_path(engine, host)
        .or_else(|| flatpak(engine, host))
        .or_else(|| appimage(engine, host))
        .or_else(|| in_program_folders(engine, host))
}

fn on_path(engine: &Engine, host: &Host) -> Option<PathBuf> {
    engine
        .programs(host.os)
        .iter()
        .flat_map(|name| host.path.iter().map(move |dir| dir.join(name)))
        .find(|p| p.is_file())
}

fn flatpak(engine: &Engine, host: &Host) -> Option<PathBuf> {
    let id = engine.flatpak?;
    host.flatpak
        .iter()
        .map(|d| d.join(id))
        .find(|p| p.is_file())
}

fn appimage(engine: &Engine, host: &Host) -> Option<PathBuf> {
    let (prefix, home) = (engine.appimage?, host.home.as_ref()?);
    if host.os != Os::Linux {
        return None;
    }
    ["Applications", ".local/bin"]
        .iter()
        .flat_map(|dir| newest_first(&home.join(dir)))
        .find(|p| is_appimage_name(p) && plain(p).starts_with(prefix) && p.is_file())
}

pub(super) fn in_program_folders(engine: &Engine, host: &Host) -> Option<PathBuf> {
    host.roots
        .iter()
        .flat_map(|root| newest_first(root))
        .filter(|dir| engine.folders.iter().any(|f| plain(dir).starts_with(f)))
        .find_map(|dir| find_program(&dir, engine.programs(host.os), SEARCH_DEPTH))
}

/// The first of `names` under `dir`, nearest folders first. Links to folders
/// are not followed.
pub fn find_program(dir: &Path, names: &[&str], depth: usize) -> Option<PathBuf> {
    let mut best: Option<(usize, PathBuf)> = None;
    let mut queue = VecDeque::from([(dir.to_path_buf(), 0)]);
    let mut seen = 0;
    while let Some((dir, level)) = queue.pop_front() {
        for path in newest_first(&dir) {
            seen += 1;
            if seen > SEARCH_ENTRIES {
                return best.map(|(_, p)| p);
            }
            let Ok(md) = fs::symlink_metadata(&path) else {
                continue;
            };
            if md.is_dir() {
                if level < depth {
                    queue.push_back((path, level + 1));
                }
                continue;
            }
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let rank = names.iter().position(|n| file.eq_ignore_ascii_case(n));
            if let Some(rank) = rank.filter(|_| path.is_file()) {
                if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                    best = Some((rank, path));
                }
            }
        }
        if best.as_ref().is_some_and(|(rank, _)| *rank == 0) {
            break;
        }
    }
    best.map(|(_, p)| p)
}

/// A folder's entries, highest name first, with numbers compared as numbers:
/// `Cura 5.14` comes before `Cura 5.9`.
fn newest_first(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    all.sort_by_cached_key(|p| std::cmp::Reverse(by_number(p)));
    all
}

/// A name with each number padded to one width, so text order is number order.
fn by_number(path: &Path) -> String {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let mut key = String::new();
    let mut digits = String::new();
    for c in name.chars().chain(['\0']) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            key.push_str(&format!("{digits:0>20}"));
            digits.clear();
        }
        key.push(c);
    }
    key
}

/// A file or folder name in lower case, letters and digits only.
fn plain(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_appimage_name(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("appimage"))
}

/// The version in an AppImage's file name or a versioned program folder.
pub(super) fn version_in_path(path: &Path) -> Option<String> {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    if is_appimage_name(path) {
        return install::parse_version(&name(path)?);
    }
    install::parse_version(&name(path.parent()?)?)
}

/// The version of the program at `path` without starting it, from the mark
/// beside an installed copy or from its name.
pub(in crate::print3d) fn version_on_disk(path: &Path) -> Option<(u32, u32)> {
    let mark = path
        .parent()
        .and_then(|dir| std::fs::read_to_string(dir.join("version.txt")).ok())
        .and_then(|text| install::parse_version(&text));
    let version = mark.or_else(|| version_in_path(path))?;
    let mut numbers = version.split('.').map(|n| n.parse().ok());
    Some((numbers.next()??, numbers.next()??))
}

/// What an engine's files take up is measured from here; `None` when the
/// program sits in a folder it shares with others (`/usr/bin`).
pub(super) fn install_root(program: &Path, os: Os) -> Option<PathBuf> {
    if let Some(app) = program
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
    {
        return Some(app.to_path_buf());
    }
    if let Some(own) = managed_root(program) {
        return Some(own);
    }
    if is_appimage_name(program) {
        return Some(program.to_path_buf());
    }
    match os {
        Os::Windows => program.parent().map(Path::to_path_buf),
        Os::Linux => program
            .ancestors()
            .find(|p| p.parent() == Some(Path::new("/opt")))
            .map(Path::to_path_buf),
        Os::Macos => None,
    }
}

/// `bin/slicers/<engine>/<build>` or `bin/orcaslicer` around a managed program.
pub(super) fn managed_root(program: &Path) -> Option<PathBuf> {
    let named = |p: &Path, name: &str| p.file_name().is_some_and(|n| n == name);
    program
        .ancestors()
        .find(|p| {
            let up = |n| p.ancestors().nth(n);
            up(2).is_some_and(|d| named(d, "slicers")) && up(3).is_some_and(|d| named(d, "bin"))
                || named(p, "orcaslicer") && up(1).is_some_and(|d| named(d, "bin"))
        })
        .map(Path::to_path_buf)
}

pub(super) fn size(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(md) if md.is_dir() => fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| size(&e.path()))
            .sum(),
        Ok(md) if md.is_file() => md.len(),
        _ => 0,
    }
}
