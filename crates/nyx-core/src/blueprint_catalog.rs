//! Slot-filled starter Blueprints for common script-first automations.
//! Clean-room catalog: each tile is a seed template with 2–3 fillable fields.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// One fillable field on a Blueprint card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlueprintSlot {
    pub key: String,
    pub label: String,
    pub placeholder: String,
    /// Set on a path field, which the seed holds in single quotes: the shell
    /// whose quoting the value needs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_shell: Option<PathShell>,
}

/// The shell a check command runs in ([`crate::run_night_check_command`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PathShell {
    Bash,
    PowerShell,
}

/// A starter tile on the Automations Blueprints gallery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Blueprint {
    pub id: String,
    pub title: String,
    pub body: String,
    /// Seed with `{key}` slots; filling every slot yields words `add` accepts.
    pub seed: String,
    pub slots: Vec<BlueprintSlot>,
}

fn slot(key: &str, label: &str, placeholder: &str) -> BlueprintSlot {
    BlueprintSlot {
        key: key.into(),
        label: label.into(),
        placeholder: placeholder.into(),
        path_shell: None,
    }
}

fn path_slot(key: &str, label: &str, placeholder: &str, shell: PathShell) -> BlueprintSlot {
    BlueprintSlot {
        path_shell: Some(shell),
        ..slot(key, label, placeholder)
    }
}

fn tile(id: &str, title: &str, body: &str, seed: &str, slots: Vec<BlueprintSlot>) -> Blueprint {
    Blueprint {
        id: id.into(),
        title: title.into(),
        body: body.into(),
        seed: seed.into(),
        slots,
    }
}

/// Built-in Blueprints for this computer. Script-first where a check command fits.
pub fn catalog() -> Vec<Blueprint> {
    catalog_for(cfg!(windows), crate::user_home().as_deref())
}

/// Folders under home that often hold git repos.
const REPO_PARENTS: [&str; 10] = [
    "Projects",
    "projects",
    "src",
    "code",
    "dev",
    "repos",
    "git",
    "GitHub",
    "Documents/GitHub",
    "source/repos",
];

/// A git repo on this computer: home itself, or the first one by name in the
/// usual project folders.
fn find_repo(home: &Path) -> Option<PathBuf> {
    let is_repo = |dir: &Path| dir.join(".git").exists();
    if is_repo(home) {
        return Some(home.to_path_buf());
    }
    let work = crate::paths::cabin_work_root(cfg!(windows), home.to_str(), home.to_str());
    std::iter::once(PathBuf::from(work))
        .chain(REPO_PARENTS.iter().map(|p| home.join(p)))
        .find_map(|parent| {
            if is_repo(&parent) {
                return Some(parent);
            }
            std::fs::read_dir(&parent)
                .ok()?
                .flatten()
                .take(200)
                .map(|e| e.path())
                .filter(|p| is_repo(p))
                .min()
        })
}

/// The catalog with commands for the OS's shell and folders that exist under
/// `home`. With no git repo found, the repo field starts empty.
fn catalog_for(windows: bool, home: Option<&Path>) -> Vec<Blueprint> {
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let root = if windows { "C:\\" } else { "/" };
    let (shell, disk, host, folder) = if windows {
        (
            PathShell::PowerShell,
            "(Get-Item -LiteralPath '{path}').PSDrive | Select-Object Name, Used, Free | Format-Table -AutoSize | Out-String",
            "(Get-CimInstance Win32_OperatingSystem).LastBootUpTime",
            "Get-ChildItem -LiteralPath '{folder}' | Sort-Object LastWriteTime -Descending | Select-Object LastWriteTime, Length, Name | Format-Table -AutoSize | Out-String",
        )
    } else {
        (
            PathShell::Bash,
            "df -h '{path}'",
            "uptime",
            "ls -lt '{folder}'",
        )
    };
    let disk_default = match home {
        Some(home) if windows => home.ancestors().last().map_or(root.into(), text),
        _ => root.to_string(),
    };
    let folder_default = home.map_or(root.to_string(), |home| {
        let downloads = home.join("Downloads");
        text(if downloads.is_dir() { &downloads } else { home })
    });
    let repo_default = home.and_then(find_repo).map_or(String::new(), |p| text(&p));
    vec![
        tile(
            "disk-watch",
            "Disk watch",
            "Check free space on a path; wake the model only when output changes.",
            &format!(
                "every day at {{time}} run `{disk}` only when it changes and summarize what filled up"
            ),
            vec![
                path_slot("path", "Path", &disk_default, shell),
                slot("time", "Time", "09:00"),
            ],
        ),
        tile(
            "git-dirty",
            "Git dirty files",
            "Watch a repo for uncommitted changes; report only when something changed.",
            "every day at {time} run `git -C '{repo}' status --porcelain` only when it changes and summarize the dirty files for {focus}",
            vec![
                path_slot("repo", "Repo path", &repo_default, shell),
                slot("time", "Time", "09:00"),
                slot("focus", "Focus", "open pull requests"),
            ],
        ),
        tile(
            "host-pulse",
            "Host pulse",
            "Script-only host check on an interval — no model call.",
            "heartbeat every {mins} min run `{cmd}` without AI",
            vec![
                slot("mins", "Minutes", "60"),
                slot("cmd", "Check command", host),
            ],
        ),
        tile(
            "folder-digest",
            "Folder digest",
            "List a folder on a weekday schedule and summarize what needs attention.",
            &format!(
                "every weekday at {{time}} run `{folder}` and summarize what needs attention for {{topic}}"
            ),
            vec![
                path_slot("folder", "Folder", &folder_default, shell),
                slot("time", "Time", "09:00"),
                slot("topic", "Topic", "stale downloads"),
            ],
        ),
    ]
}

/// `value` as one shell word. A leading `~` stays outside the quotes so the
/// shell still expands it. `quotedPath` in `ui/src/Automations.tsx` does the
/// same.
fn quoted_path(value: &str, shell: PathShell) -> String {
    let in_home = value
        .strip_prefix('~')
        .filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    let rest = in_home.unwrap_or(value);
    match shell {
        PathShell::Bash => {
            let head = if in_home.is_some() { "~" } else { "" };
            format!("{head}'{}'", rest.replace('\'', "'\\''"))
        }
        PathShell::PowerShell => {
            // PowerShell also ends a string at a typographic quote.
            let escaped: String = rest
                .chars()
                .flat_map(|c| {
                    let twice = matches!(c, '\'' | '\u{2018}'..='\u{201b}');
                    std::iter::repeat_n(c, if twice { 2 } else { 1 })
                })
                .collect();
            if in_home.is_some() {
                format!("($HOME + '{escaped}')")
            } else {
                format!("'{escaped}'")
            }
        }
    }
}

/// Replace `{key}` slots. Every slot must be filled with a non-empty value.
pub fn fill(seed: &str, slots: &[(impl AsRef<str>, impl AsRef<str>)]) -> Result<String, String> {
    fill_for(
        seed,
        slots,
        if cfg!(windows) {
            PathShell::PowerShell
        } else {
            PathShell::Bash
        },
    )
}

fn fill_for(
    seed: &str,
    slots: &[(impl AsRef<str>, impl AsRef<str>)],
    shell: PathShell,
) -> Result<String, String> {
    let mut out = seed.to_string();
    for (key, value) in slots {
        let key = key.as_ref().trim();
        let value = value.as_ref().trim();
        if key.is_empty() {
            return Err("A Blueprint field is missing its name.".into());
        }
        if value.is_empty() {
            return Err(format!("Fill in {key} first."));
        }
        // Refuse values that would break the backticked check command.
        if value.contains('`') || value.contains('\n') || value.contains('\0') {
            return Err(format!(
                "The value for {key} cannot include backticks or new lines."
            ));
        }
        let needle = format!("{{{key}}}");
        if !out.contains(&needle) {
            return Err(format!("This Blueprint has no {{{key}}} field."));
        }
        let quoted = format!("'{needle}'");
        if out.contains(&quoted) {
            out = out.replace(&quoted, &quoted_path(value, shell));
        }
        out = out.replace(&needle, value);
    }
    if out.contains('{') && out.contains('}') {
        return Err("Fill in every field first.".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation_check::script_words;

    #[test]
    fn every_blueprint_seed_parses_and_keeps_its_slots() {
        for (windows, tile) in [false, true]
            .into_iter()
            .flat_map(|w| catalog_for(w, None).into_iter().map(move |t| (w, t)))
        {
            assert!(
                (2..=3).contains(&tile.slots.len()),
                "{} should have 2–3 slots",
                tile.id
            );
            let pairs: Vec<(String, String)> = tile
                .slots
                .iter()
                .map(|s| {
                    let value = if s.key == "repo" {
                        "/srv/my-app"
                    } else {
                        &s.placeholder
                    };
                    (s.key.clone(), value.to_string())
                })
                .collect();
            let refs: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let shell = if windows {
                PathShell::PowerShell
            } else {
                PathShell::Bash
            };
            let filled = fill_for(&tile.seed, &refs, shell).expect(&tile.id);
            assert!(
                crate::automation::parse_nl_automation_strict(&filled).is_some(),
                "{} seed must parse: {filled}",
                tile.id
            );
            if tile.seed.contains("run `") {
                let words = script_words(&filled).expect(&tile.id);
                assert!(!words.command.is_empty(), "{}", tile.id);
            }
        }
    }

    #[test]
    fn fill_refuses_empty_or_dangerous_values() {
        assert_eq!(
            fill(
                "every day at {time} run `df -h {path}`",
                &[("time", ""), ("path", "/")]
            ),
            Err("Fill in time first.".into())
        );
        assert_eq!(
            fill(
                "every day at {time} run `df -h {path}`",
                &[("time", "09:00"), ("path", "/tmp`rm")]
            ),
            Err("The value for path cannot include backticks or new lines.".into())
        );
        assert_eq!(
            fill("every day at {time} x", &[("time", "09:00")]),
            Ok("every day at 09:00 x".into())
        );
    }

    #[test]
    fn the_folder_starter_lists_a_folder_with_spaces() {
        let dir = std::env::temp_dir().join(format!("starter folder {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let tile = catalog()
            .into_iter()
            .find(|t| t.id == "folder-digest")
            .unwrap();
        let folder = dir.to_string_lossy().into_owned();
        let filled = fill(
            &tile.seed,
            &[
                ("folder", folder.as_str()),
                ("time", "9"),
                ("topic", "files"),
            ],
        )
        .unwrap();
        let receipt = crate::run_night_check_command(&script_words(&filled).unwrap().command);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            crate::night_check_stdout(&receipt).contains("notes.txt"),
            "{receipt}"
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("starter-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn defaults(tiles: &[Blueprint]) -> Vec<String> {
        tiles
            .iter()
            .flat_map(|t| &t.slots)
            .filter(|s| s.path_shell.is_some())
            .map(|s| s.placeholder.clone())
            .collect()
    }

    #[test]
    fn defaults_name_folders_that_exist() {
        let home = scratch("home");
        let text = |p: &Path| p.to_string_lossy().into_owned();
        assert_eq!(
            defaults(&catalog_for(false, Some(&home))),
            ["/".to_string(), String::new(), text(&home)]
        );
        std::fs::create_dir_all(home.join("Downloads")).unwrap();
        std::fs::create_dir_all(home.join("code/my-app/.git")).unwrap();
        std::fs::create_dir_all(home.join("code/a-plain-folder")).unwrap();
        assert_eq!(
            defaults(&catalog_for(false, Some(&home))),
            [
                "/".to_string(),
                text(&home.join("code").join("my-app")),
                text(&home.join("Downloads")),
            ]
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn default_starters_run_on_this_computer() {
        let home = scratch("run");
        std::fs::write(home.join("notes.txt"), "x").unwrap();
        for tile in catalog_for(cfg!(windows), Some(&home)) {
            if tile.id == "git-dirty" {
                continue;
            }
            let refs: Vec<(&str, &str)> = tile
                .slots
                .iter()
                .map(|s| (s.key.as_str(), s.placeholder.as_str()))
                .collect();
            let filled = fill(&tile.seed, &refs).expect(&tile.id);
            let receipt = crate::run_night_check_command(&script_words(&filled).unwrap().command);
            assert!(!crate::skip_night_check_receipt(&receipt), "{receipt}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn each_shell_gets_its_own_commands_and_quoting() {
        let windows = catalog_for(true, None);
        assert!(windows[0].seed.contains("Get-Item -LiteralPath '{path}'"));
        assert_eq!(
            windows[2].slots[1].placeholder,
            "(Get-CimInstance Win32_OperatingSystem).LastBootUpTime"
        );
        assert!(windows[3]
            .seed
            .contains("Get-ChildItem -LiteralPath '{folder}'"));
        assert_eq!(windows[3].slots[0].path_shell, Some(PathShell::PowerShell));
        assert_eq!(
            fill_for("ls '{p}'", &[("p", "~/it's")], PathShell::Bash),
            Ok(r"ls ~'/it'\''s'".into())
        );
        assert_eq!(
            fill_for("ls '{p}'", &[("p", r"~\it's")], PathShell::PowerShell),
            Ok(r"ls ($HOME + '\it''s')".into())
        );
    }
}
