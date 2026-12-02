//! `files:<dir>`: what one granted folder may teach about the user. A folder
//! grant is for doing tasks, never for profiling: the walk lists names only,
//! opens no file, and keeps nothing but the game titles it recognizes from
//! install markers ([`game_title`]). No path, file name or document title
//! leaves this module. Symlinks are never followed and every path is checked
//! against the hard excludes before it is listed.

use std::collections::{BTreeSet, VecDeque};
use std::path::Path;

use grokhub_core::amr::{drive_label, files_rollup_line, game_title, Category, RollupFact};

use super::fs::{EntryKind, IndexFs};
use super::index_excluded;

/// Most entries one tick looks at in one folder.
pub const FILES_PER_TICK: usize = 20_000;

/// What one walk saw: counts and recognized game titles, nothing else.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FolderScan {
    /// Game titles found from install markers, sorted.
    pub titles: BTreeSet<String>,
    /// Files seen.
    pub files: usize,
    /// Entries looked at (files and folders), at most [`FILES_PER_TICK`].
    pub seen: usize,
    /// Entries skipped as hard excludes. Their names go nowhere.
    pub excluded: usize,
}

impl FolderScan {
    /// The grant's rollup: one "Has … installed on …" line, or none.
    pub fn rollup(&self, dir: &str) -> Vec<RollupFact> {
        files_rollup_line(&self.titles, &drive_label(dir))
            .map(|line| RollupFact {
                line,
                category: Category::Games,
                aliases: self.titles.iter().cloned().collect(),
            })
            .into_iter()
            .collect()
    }
}

/// Walk `root` breadth first, sorted by name, up to [`FILES_PER_TICK`]
/// entries. Lists directories only; never reads a file.
pub fn index_folder(fs: &dyn IndexFs, root: &Path) -> FolderScan {
    let mut scan = FolderScan::default();
    if index_excluded(&root.display().to_string()) {
        return scan;
    }
    let mut queue = VecDeque::from([root.to_path_buf()]);
    'walk: while let Some(dir) = queue.pop_front() {
        let Ok(entries) = fs.list(&dir) else {
            continue;
        };
        for e in entries {
            if scan.seen >= FILES_PER_TICK {
                break 'walk;
            }
            scan.seen += 1;
            if index_excluded(&e.path.display().to_string()) {
                scan.excluded += 1;
                continue;
            }
            match e.kind {
                EntryKind::Dir => queue.push_back(e.path),
                EntryKind::File => {
                    scan.files += 1;
                    let rel = e.path.strip_prefix(root).unwrap_or(&e.path);
                    let parts: Vec<String> = rel
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect();
                    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
                    if let Some(title) = game_title(&parts) {
                        scan.titles.insert(title);
                    }
                }
                // Symlinks are never followed; sockets and devices are skipped.
                EntryKind::Symlink | EntryKind::Other => {}
            }
        }
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(scan: &[&str]) -> Vec<String> {
        let mut set = BTreeSet::new();
        for path in scan {
            let parts: Vec<&str> = path.split('/').collect();
            if let Some(t) = game_title(&parts) {
                set.insert(t);
            }
        }
        set.into_iter().collect()
    }

    #[test]
    fn rollup_names_games_from_install_markers_and_nothing_else() {
        assert_eq!(
            titles(&[
                "SteamLibrary/steamapps/common/Call of Duty HQ/zone/a.ff",
                "World of Warcraft/Data/data/0001.idx",
                "Epic Games/Launcher/x.dll",
                "Documents/taxes-2025.pdf",
                "Notes/Private Heading.md",
                "steamapps/common/readme.txt",
            ]),
            vec![
                "Call of Duty HQ".to_string(),
                "World of Warcraft".to_string()
            ]
        );
        let scan = FolderScan {
            titles: BTreeSet::from(["Diablo IV".to_string(), "Hearthstone".to_string()]),
            ..FolderScan::default()
        };
        assert_eq!(
            scan.rollup("D:\\Games"),
            vec![RollupFact {
                line: "Has Diablo IV and Hearthstone installed on D:".into(),
                category: Category::Games,
                aliases: vec!["Diablo IV".into(), "Hearthstone".into()],
            }]
        );
        assert_eq!(
            scan.rollup("/srv/fixture"),
            vec![RollupFact {
                line: "Has Diablo IV and Hearthstone installed on this computer".into(),
                category: Category::Games,
                aliases: vec!["Diablo IV".into(), "Hearthstone".into()],
            }]
        );
        assert_eq!(FolderScan::default().rollup("D:\\Games"), Vec::new());
    }
}
