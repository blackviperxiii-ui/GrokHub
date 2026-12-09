//! The Nyx Agent addon for World of Warcraft (`addons/wow/NyxAgent/`), built
//! into the app.
//!
//! The addon only listens to Blizzard's public addon events and writes the
//! `NyxAgentDB` saved variable (see its README). The app installs it into each
//! detected flavor's `Interface/AddOns/NyxAgent` on its own (Windows, macOS,
//! and Linux under Proton), quietly replaces an older app-owned copy, migrates
//! legacy `Loadout` / `Nyx Agent` copies written by older versions of this
//! app, and removes only app-owned copies on Remove. A folder that this app
//! didn't write is never touched.
//!
//! WoW marks an addon whose `## Interface:` is older than the client as out
//! of date and won't load it, so the toc written for a flavor carries the
//! interface numbers of the builds Blizzard's `.build.info` lists, on top of
//! the ones in the repo copy.

use std::path::{Path, PathBuf};

use crate::battlenet::WowFlavor;

/// The repo copy, built in.
pub const TOC: &str = include_str!("../../../addons/wow/NyxAgent/NyxAgent.toc");
pub const LUA: &str = include_str!("../../../addons/wow/NyxAgent/NyxAgent.lua");

/// The addon's folder and file names under `Interface/AddOns`.
pub const FOLDER: &str = "NyxAgent";
const TOC_FILE: &str = "NyxAgent.toc";
const LUA_FILE: &str = "NyxAgent.lua";
/// The toc line that marks a copy this app wrote.
const MARK: &str = "## X-Nyx-App:";
const LEGACY_MARK: &str = "## X-Loadout-App:";
const LEGACY_FOLDERS: &[&str] = &["Loadout", "Nyx Agent"];
const LEGACY_TOC_FILE: &str = "Loadout.toc";
const LEGACY_LUA_FILE: &str = "Loadout.lua";

fn toc_field<'a>(toc: &'a str, key: &str) -> Option<&'a str> {
    toc.lines()
        .find_map(|l| l.trim().strip_prefix(key))
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// The version of the addon built into this app.
pub fn bundled_version() -> &'static str {
    toc_field(TOC, "## Version:").unwrap_or("0")
}

fn version_key(v: &str) -> Vec<u64> {
    v.split(['.', '-'])
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

/// `11.2.7.64521` → `110207`: WoW's interface number for a client version.
pub fn interface_for(version: &str) -> Option<u32> {
    let mut parts = version.trim().split('.').map(|p| p.parse::<u32>().ok());
    let (major, minor, patch) = (parts.next()??, parts.next()??, parts.next()??);
    (minor < 100 && patch < 100).then_some(major * 10_000 + minor * 100 + patch)
}

/// The client versions `.build.info` lists. It is a `|`-separated table
/// whose header names each column as `Name!TYPE:size`.
pub fn build_versions(build_info: &str) -> Vec<String> {
    let mut lines = build_info.lines().filter(|l| !l.trim().is_empty());
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let Some(col) = header.split('|').position(|h| {
        h.split('!')
            .next()
            .is_some_and(|n| n.trim().eq_ignore_ascii_case("Version"))
    }) else {
        return Vec::new();
    };
    lines
        .filter_map(|l| l.split('|').nth(col))
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .collect()
}

/// The toc to write for an install: the repo copy with its interface list
/// widened by the install's own builds, newest first.
pub fn toc_for(install: &Path) -> String {
    let info = std::fs::read_to_string(install.join(".build.info")).unwrap_or_default();
    let mut ifaces: Vec<u32> = build_versions(&info)
        .iter()
        .filter_map(|v| interface_for(v))
        .chain(
            toc_field(TOC, "## Interface:")
                .unwrap_or("")
                .split(',')
                .filter_map(|n| n.trim().parse().ok()),
        )
        .collect();
    ifaces.sort_unstable_by(|a, b| b.cmp(a));
    ifaces.dedup();
    let line = format!(
        "## Interface: {}",
        ifaces
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    );
    TOC.lines()
        .map(|l| {
            if l.trim_start().starts_with("## Interface:") {
                line.as_str()
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// `dir/name`, or the child whose name differs from `name` only in case.
/// WoW under Wine sees folder names without case, so an existing
/// `interface/addons` is the folder the game loads from, and writing a
/// second `Interface/AddOns` next to it would hide the addon from the game.
pub(crate) fn child_any_case(dir: &Path, name: &str) -> PathBuf {
    let exact = dir.join(name);
    if exact.exists() {
        return exact;
    }
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .map_or(exact, |e| e.path())
}

fn addons_root(flavor_dir: &Path) -> PathBuf {
    let interface = child_any_case(flavor_dir, "Interface");
    child_any_case(&interface, "AddOns")
}

/// The addon folder in one flavor's game folder.
pub fn addon_dir(flavor_dir: &Path) -> PathBuf {
    child_any_case(&addons_root(flavor_dir), FOLDER)
}

#[derive(Debug, PartialEq, Eq)]
enum DirKind {
    Missing,
    Foreign,
    Owned {
        version: String,
        has_current_toc: bool,
    },
}

fn inspect_dir(dir: &Path) -> DirKind {
    if !dir.exists() {
        return DirKind::Missing;
    }
    for toc_name in [TOC_FILE, LEGACY_TOC_FILE] {
        let Ok(toc) = std::fs::read_to_string(dir.join(toc_name)) else {
            continue;
        };
        let owned = toc_field(&toc, MARK).is_some() || toc_field(&toc, LEGACY_MARK).is_some();
        if owned {
            let version = toc_field(&toc, "## Version:").unwrap_or("0").to_owned();
            let has_current_toc = toc_name == TOC_FILE && toc_field(&toc, MARK).is_some();
            return DirKind::Owned {
                version,
                has_current_toc,
            };
        }
    }
    DirKind::Foreign
}

/// Where the addon stands in one flavor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddonState {
    NotInstalled,
    /// This app's copy, at the version built in (or newer).
    Current {
        version: String,
    },
    /// This app's copy, older than the one built in.
    Outdated {
        version: String,
    },
    /// A `NyxAgent` folder this app didn't write; left alone.
    Foreign,
}

impl AddonState {
    pub fn installed(&self) -> bool {
        matches!(self, Self::Current { .. } | Self::Outdated { .. })
    }
}

pub fn state(flavor_dir: &Path) -> AddonState {
    match inspect_dir(&addon_dir(flavor_dir)) {
        DirKind::Foreign => AddonState::Foreign,
        DirKind::Owned {
            version,
            has_current_toc,
        } => {
            if !has_current_toc || version_key(&version) < version_key(bundled_version()) {
                AddonState::Outdated { version }
            } else {
                AddonState::Current { version }
            }
        }
        DirKind::Missing => {
            let addons = addons_root(flavor_dir);
            for legacy in LEGACY_FOLDERS {
                if let DirKind::Owned { version, .. } =
                    inspect_dir(&child_any_case(&addons, legacy))
                {
                    return AddonState::Outdated { version };
                }
            }
            AddonState::NotInstalled
        }
    }
}

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("nyx-tmp");
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("Couldn't write {}: {e}", path.display()))
}

fn remove_owned_files(dir: &Path, files: &[&str]) -> Result<(), String> {
    for f in files {
        let p = dir.join(f);
        if p.exists() {
            std::fs::remove_file(&p)
                .map_err(|e| format!("Couldn't remove {}: {e}", p.display()))?;
        }
    }
    // Only an empty folder goes; anything else in it stays.
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

/// Install (or update) the built-in addon into one flavor of an install.
pub fn install(install: &Path, flavor_dir: &Path) -> Result<(), String> {
    if inspect_dir(&addon_dir(flavor_dir)) == DirKind::Foreign {
        return Err(format!(
            "{} already holds an addon named {FOLDER} that Nyx Agent didn't install, so it was left alone.",
            addon_dir(flavor_dir).display()
        ));
    }
    if !flavor_dir.is_dir() {
        return Err(format!("{} isn't there.", flavor_dir.display()));
    }
    let dir = addon_dir(flavor_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    write_file(&dir.join(LUA_FILE), LUA)?;
    // The toc goes last: a folder with the mark is a complete copy.
    write_file(&dir.join(TOC_FILE), &toc_for(install))?;
    // Clean up any legacy files/folders owned by earlier versions of this app.
    for old in [LEGACY_TOC_FILE, LEGACY_LUA_FILE] {
        let p = dir.join(old);
        if p.exists() {
            let _ = std::fs::remove_file(&p);
        }
    }
    let addons = addons_root(flavor_dir);
    for legacy in LEGACY_FOLDERS {
        let legacy_dir = child_any_case(&addons, legacy);
        if matches!(inspect_dir(&legacy_dir), DirKind::Owned { .. }) {
            let _ = remove_owned_files(
                &legacy_dir,
                &[TOC_FILE, LUA_FILE, LEGACY_TOC_FILE, LEGACY_LUA_FILE],
            );
        }
    }
    Ok(())
}

/// Remove this app's copy from one flavor. Saved data in `WTF` stays.
pub fn remove(flavor_dir: &Path) -> Result<(), String> {
    let dir = addon_dir(flavor_dir);
    if inspect_dir(&dir) == DirKind::Foreign {
        return Err(format!(
            "{} is an addon Nyx Agent didn't install, so it was left alone.",
            dir.display()
        ));
    }
    if matches!(inspect_dir(&dir), DirKind::Owned { .. }) {
        remove_owned_files(
            &dir,
            &[TOC_FILE, LUA_FILE, LEGACY_TOC_FILE, LEGACY_LUA_FILE],
        )?;
    }
    let addons = addons_root(flavor_dir);
    for legacy in LEGACY_FOLDERS {
        let legacy_dir = child_any_case(&addons, legacy);
        if matches!(inspect_dir(&legacy_dir), DirKind::Owned { .. }) {
            remove_owned_files(
                &legacy_dir,
                &[TOC_FILE, LUA_FILE, LEGACY_TOC_FILE, LEGACY_LUA_FILE],
            )?;
        }
    }
    Ok(())
}

/// Install when missing, or replace an older app-owned copy. `Ok(true)`
/// when the disk changed; Foreign and Current flavors are left alone.
pub fn sync(install_root: &Path, flavor_dir: &Path) -> Result<bool, String> {
    match state(flavor_dir) {
        AddonState::NotInstalled | AddonState::Outdated { .. } => {
            install(install_root, flavor_dir).map(|()| true)
        }
        _ => Ok(false),
    }
}

/// Install or update the addon in every flavor of an install that lacks
/// it or has an older copy. Each flavor's result comes back; a flavor
/// already current, or holding someone else's `Nyx Agent` folder, is left
/// alone and not listed.
pub fn install_all(install_root: &Path) -> Vec<(WowFlavor, Result<(), String>)> {
    states(install_root)
        .into_iter()
        .filter(|(_, s)| matches!(s, AddonState::NotInstalled | AddonState::Outdated { .. }))
        .map(|(f, _)| (f, install(install_root, &f.dir(install_root))))
        .collect()
}

/// Quietly install or update every flavor of every install. Returns how
/// many flavors changed on disk.
pub fn ensure_all(installs: &[&Path]) -> usize {
    let mut n = 0;
    for install in installs {
        for (flavor, _) in states(install) {
            if sync(install, &flavor.dir(install)).unwrap_or(false) {
                n += 1;
            }
        }
    }
    n
}

/// The flavors of an install and each one's addon state.
pub fn states(install: &Path) -> Vec<(WowFlavor, AddonState)> {
    crate::battlenet::wow_flavors(install)
        .into_iter()
        .map(|f| (f, state(&f.dir(install))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "loadout-addon-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const BUILD_INFO: &str =
        "Branch!STRING:0|Active!DEC:1|Build Key!HEX:16|Version!STRING:0|Product!STRING:0\n\
us|1|abc|11.2.7.64521|wow\n\
us|1|def|1.15.8.63829|wow_classic_era\n";

    #[test]
    fn the_built_in_addon_declares_its_saved_variable_and_version() {
        assert_eq!(toc_field(TOC, "## SavedVariables:"), Some("NyxAgentDB"));
        assert_eq!(bundled_version(), "1.4.0");
        assert!(toc_field(TOC, MARK).is_some());
        assert!(LUA.contains("NyxAgentDB"));
        // Read-only: no protected or automation calls.
        for banned in [
            "CastSpell",
            "RunMacro",
            "SendChatMessage",
            "C_ChatInfo.SendAddonMessage",
            "UseAction",
            "SecureActionButton",
            "RunScript",
        ] {
            assert!(!LUA.contains(banned), "addon calls {banned}");
        }
    }

    #[test]
    fn build_info_versions_become_interface_numbers() {
        assert_eq!(
            build_versions(BUILD_INFO),
            vec!["11.2.7.64521", "1.15.8.63829"]
        );
        assert_eq!(interface_for("11.2.7.64521"), Some(110207));
        assert_eq!(interface_for("1.15.8.63829"), Some(11508));
        assert_eq!(interface_for("5.5.1"), Some(50501));
        assert_eq!(interface_for("garbage"), None);
        assert!(build_versions("").is_empty());
        assert!(build_versions("Branch!STRING:0|Product!STRING:0\nus|wow\n").is_empty());
    }

    #[test]
    fn the_written_toc_carries_the_install_builds_newest_first() {
        let root = tmp("toc");
        std::fs::write(
            root.join(".build.info"),
            BUILD_INFO.replace("11.2.7", "12.0.5"),
        )
        .unwrap();
        let toc = toc_for(&root);
        assert!(
            toc.contains("## Interface: 120200, 120107, 120105, 120100, 120007, 120005, 120001, 120000, 110207, 50504, 50503, 50501, 40402, 38002, 30405, 20506, 20505, 16001, 11509, 11508
"),
            "{toc}"
        );
        assert!(toc.contains("## SavedVariables: NyxAgentDB\n"));
        assert!(toc.ends_with("NyxAgent.lua\n"));
    }

    #[test]
    fn install_update_and_remove_touch_only_apps_own_copy() {
        let root = tmp("install");
        std::fs::write(root.join(".build.info"), BUILD_INFO).unwrap();
        let retail = root.join("_retail_");
        std::fs::create_dir_all(retail.join("Interface/AddOns/Details")).unwrap();
        assert_eq!(state(&retail), AddonState::NotInstalled);
        install(&root, &retail).unwrap();
        assert_eq!(
            state(&retail),
            AddonState::Current {
                version: bundled_version().to_owned()
            }
        );
        assert_eq!(
            std::fs::read_to_string(addon_dir(&retail).join("NyxAgent.lua")).unwrap(),
            LUA
        );
        // An older copy is brought up to date; a current one is left.
        let toc = addon_dir(&retail).join("NyxAgent.toc");
        std::fs::write(
            &toc,
            TOC.replace(
                &format!("## Version: {}", bundled_version()),
                "## Version: 0.9.0",
            ),
        )
        .unwrap();
        assert_eq!(
            state(&retail),
            AddonState::Outdated {
                version: "0.9.0".into()
            }
        );
        assert_eq!(sync(&root, &retail), Ok(true));
        assert_eq!(sync(&root, &retail), Ok(false));
        // A user file in the folder survives Remove, and so does the folder.
        std::fs::write(addon_dir(&retail).join("notes.txt"), "mine").unwrap();
        remove(&retail).unwrap();
        assert!(!toc.exists());
        assert!(addon_dir(&retail).join("notes.txt").exists());
        assert!(retail.join("Interface/AddOns/Details").is_dir());
    }

    #[test]
    fn a_nyxagent_folder_this_app_didnt_write_is_left_alone() {
        let root = tmp("foreign");
        let classic = root.join("_classic_");
        let dir = addon_dir(&classic);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("NyxAgent.toc"),
            "## Interface: 11508\n## Title: Someone else's NyxAgent\n",
        )
        .unwrap();
        assert_eq!(state(&classic), AddonState::Foreign);
        assert!(install(&root, &classic).is_err());
        assert!(remove(&classic).is_err());
        assert_eq!(sync(&root, &classic), Ok(false));
        assert_eq!(
            std::fs::read_to_string(dir.join("NyxAgent.toc")).unwrap(),
            "## Interface: 11508\n## Title: Someone else's NyxAgent\n"
        );
    }

    #[test]
    fn legacy_loadout_and_half_renamed_folders_migrate_and_spare_foreign() {
        let root = tmp("legacy-wow");
        std::fs::write(root.join(".build.info"), BUILD_INFO).unwrap();
        let retail = root.join("_retail_");
        let addons = retail.join("Interface/AddOns");
        // App-owned `Loadout` copy from before the rebrand.
        let legacy = addons.join("Loadout");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("Loadout.lua"), "-- old").unwrap();
        std::fs::write(
            legacy.join("Loadout.toc"),
            "## Interface: 110207\n## Version: 1.2.0\n## X-Loadout-App: 1\nLoadout.lua\n",
        )
        .unwrap();
        // Half-renamed `"Nyx Agent"` folder with `Loadout.toc`.
        let half = addons.join("Nyx Agent");
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join("Loadout.lua"), "-- half").unwrap();
        std::fs::write(
            half.join("Loadout.toc"),
            "## Interface: 110207\n## Version: 1.3.0\n## X-Loadout-App: 1\nLoadout.lua\n",
        )
        .unwrap();
        assert_eq!(
            state(&retail),
            AddonState::Outdated {
                version: "1.2.0".into()
            }
        );
        assert_eq!(sync(&root, &retail), Ok(true));
        assert!(matches!(state(&retail), AddonState::Current { .. }));
        assert!(addons.join("NyxAgent/NyxAgent.toc").is_file());
        assert!(!legacy.exists());
        assert!(!half.exists());

        // A foreign `Loadout` folder is never touched by install or remove.
        let classic = root.join("_classic_");
        let foreign_legacy = classic.join("Interface/AddOns/Loadout");
        std::fs::create_dir_all(&foreign_legacy).unwrap();
        std::fs::write(foreign_legacy.join("Loadout.toc"), "## Title: Theirs\n").unwrap();
        assert_eq!(state(&classic), AddonState::NotInstalled);
        install(&root, &classic).unwrap();
        assert!(foreign_legacy.join("Loadout.toc").is_file());
        remove(&classic).unwrap();
        assert!(foreign_legacy.join("Loadout.toc").is_file());
    }

    #[test]
    fn states_lists_each_installed_flavor() {
        let root = tmp("states");
        std::fs::create_dir_all(root.join("_retail_/WTF")).unwrap();
        std::fs::create_dir_all(root.join("_classic_era_/WTF")).unwrap();
        install(&root, &root.join("_classic_era_")).unwrap();
        assert_eq!(
            states(&root),
            vec![
                (WowFlavor::Retail, AddonState::NotInstalled),
                (
                    WowFlavor::ClassicEra,
                    AddonState::Current {
                        version: bundled_version().to_owned()
                    }
                ),
            ]
        );
    }

    #[test]
    fn one_click_installs_into_every_flavor_and_the_toc_loads_on_each() {
        let root = tmp("all");
        for f in ["_retail_", "_classic_", "_anniversary_", "_classic_era_"] {
            std::fs::create_dir_all(root.join(f).join("WTF")).unwrap();
        }
        // Someone else's NyxAgent folder in Classic Era stays as it is.
        let foreign = root.join("_classic_era_/Interface/AddOns/NyxAgent");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("NyxAgent.toc"), "## Interface: 11509\n").unwrap();
        let done = install_all(&root);
        assert_eq!(
            done.iter()
                .map(|(f, r)| (*f, r.is_ok()))
                .collect::<Vec<_>>(),
            vec![
                (WowFlavor::Retail, true),
                (WowFlavor::Classic, true),
                (WowFlavor::Anniversary, true),
            ]
        );
        assert_eq!(state(&root.join("_classic_era_")), AddonState::Foreign);
        // A second click has nothing left to do.
        assert!(install_all(&root).is_empty());
        // The live clients each find their own number in the one toc.
        let ifaces: Vec<u32> = toc_field(TOC, "## Interface:")
            .unwrap()
            .split(',')
            .map(|n| n.trim().parse().unwrap())
            .collect();
        for live in [120200, 120107, 50504, 38002, 20506, 16001, 11509] {
            assert!(ifaces.contains(&live), "{live} missing from {ifaces:?}");
        }
    }

    #[test]
    fn sync_installs_a_missing_copy_and_updates_an_older_one() {
        let root = tmp("ensure");
        std::fs::write(root.join(".build.info"), BUILD_INFO).unwrap();
        let retail = root.join("_retail_");
        std::fs::create_dir_all(retail.join("WTF")).unwrap();
        assert_eq!(state(&retail), AddonState::NotInstalled);
        assert_eq!(sync(&root, &retail), Ok(true));
        assert!(matches!(state(&retail), AddonState::Current { .. }));
        assert_eq!(sync(&root, &retail), Ok(false));
        let toc = addon_dir(&retail).join("NyxAgent.toc");
        std::fs::write(
            &toc,
            TOC.replace(
                &format!("## Version: {}", bundled_version()),
                "## Version: 1.3.0",
            ),
        )
        .unwrap();
        assert_eq!(
            state(&retail),
            AddonState::Outdated {
                version: "1.3.0".into()
            }
        );
        assert_eq!(ensure_all(&[&root]), 1);
        assert!(matches!(state(&retail), AddonState::Current { .. }));
    }

    #[test]
    fn an_addons_folder_in_another_case_is_the_one_used() {
        let root = tmp("case");
        let retail = root.join("_retail_");
        std::fs::create_dir_all(retail.join("interface/Addons/Details")).unwrap();
        install(&root, &retail).unwrap();
        // The names on disk, not `exists()`, which a case-blind file system
        // (Windows, macOS) answers yes for either spelling.
        let names = |dir: &Path| -> Vec<String> {
            let mut n: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            n.sort();
            n
        };
        assert_eq!(names(&retail), vec!["interface"], "no second Interface");
        assert_eq!(names(&retail.join("interface")), vec!["Addons"]);
        assert_eq!(
            names(&retail.join("interface/Addons")),
            vec!["Details", "NyxAgent"]
        );
        assert!(addon_dir(&retail).join("NyxAgent.toc").is_file());
        assert!(state(&retail).installed());
        // With no folder yet, the game's own spelling is used.
        let fresh = root.join("_ptr_");
        std::fs::create_dir_all(&fresh).unwrap();
        assert_eq!(addon_dir(&fresh), fresh.join("Interface/AddOns/NyxAgent"));
    }

    #[test]
    fn the_toc_shows_nyxagent_in_the_addon_menu() {
        assert_eq!(
            toc_field(TOC, "## AddonCompartmentFunc:"),
            Some("NyxAgent_OnAddonCompartmentClick")
        );
        assert!(LUA.contains("function NyxAgent_OnAddonCompartmentClick()"));
        assert!(TOC.starts_with("## Interface:"));
        // Gold and item level read as 0 at logout, so the addon never
        // reads then.
        assert!(!LUA.contains("PLAYER_LOGOUT\")"));
    }
}
