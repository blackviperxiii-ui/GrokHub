//! Spike-9 restore points: taken before a fix's first step.
//!
//! Every fix backs up each file its steps touch into the rewind store
//! (`{config_dir}/rewind/repair-<id>/`, see `nyx_core::rewind`), so Undo
//! puts them back byte for byte. On top of that, a system snapshot when one is
//! there: snapper, Timeshift or a btrfs snapshot on Linux (found by binary),
//! a System Restore checkpoint on Windows. The snapshot is a step like any
//! other: it runs through Grok Build under the pill, and its admin prompt is
//! the user's to answer. Undo can't roll a snapshot back for you; it shows the
//! plain steps with the snapshot's name.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::harness::{content_hash, UndoAsk};

use super::fix::elevate;
use super::probes::Os;

/// A system snapshot tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotBackend {
    Snapper,
    Timeshift,
    Btrfs,
    SystemRestore,
}

impl SnapshotBackend {
    pub fn key(self) -> &'static str {
        match self {
            Self::Snapper => "snapper",
            Self::Timeshift => "timeshift",
            Self::Btrfs => "btrfs",
            Self::SystemRestore => "system_restore",
        }
    }
}

/// Snapshot tools on this computer, best first. Windows always has System
/// Restore (it may be switched off; the checkpoint step then fails and the
/// file backup still holds).
pub fn detect_backends(os: Os, has_bin: &dyn Fn(&str) -> bool) -> Vec<SnapshotBackend> {
    match os {
        Os::Windows => vec![SnapshotBackend::SystemRestore],
        // Time Machine has no safe one-shot checkpoint from here; file backup only.
        Os::Mac => Vec::new(),
        Os::Linux => [
            ("snapper", SnapshotBackend::Snapper),
            ("timeshift", SnapshotBackend::Timeshift),
            ("btrfs", SnapshotBackend::Btrfs),
        ]
        .into_iter()
        .filter(|(bin, _)| has_bin(bin))
        .map(|(_, b)| b)
        .collect(),
    }
}

/// What every restore point can say about itself.
pub trait RestorePoint {
    /// `files`, `snapper`, `timeshift`, `btrfs`, `system_restore`.
    fn kind(&self) -> &'static str;
    /// What the restore-point span records.
    fn restore_ref(&self) -> String;
    /// The step that creates it through Grok Build, if it is a system snapshot.
    fn create_step(&self) -> Option<String>;
    /// Plain words for going back to it by hand, if Undo can't do it alone.
    fn undo_guidance(&self) -> Option<String>;
}

/// A system snapshot named `label`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub backend: SnapshotBackend,
    pub label: String,
}

impl RestorePoint for Snapshot {
    fn kind(&self) -> &'static str {
        self.backend.key()
    }

    fn restore_ref(&self) -> String {
        format!("{}:{}", self.backend.key(), self.label)
    }

    fn create_step(&self) -> Option<String> {
        let l = &self.label;
        Some(match self.backend {
            SnapshotBackend::Snapper => {
                elevate(Os::Linux, &format!("snapper create --description {l}"))
            }
            SnapshotBackend::Timeshift => {
                elevate(Os::Linux, &format!("timeshift --create --comments {l}"))
            }
            SnapshotBackend::Btrfs => elevate(
                Os::Linux,
                &format!("btrfs subvolume snapshot -r / /.snapshots/{l}"),
            ),
            SnapshotBackend::SystemRestore => system_restore_step(l),
        })
    }

    fn undo_guidance(&self) -> Option<String> {
        let l = &self.label;
        Some(match self.backend {
            SnapshotBackend::Snapper => format!("I also saved a system snapshot called \"{l}\". To go back to it, open a terminal, run sudo snapper list, find {l}, run sudo snapper rollback with its number, then restart."),
            SnapshotBackend::Timeshift => format!("I also saved a system snapshot called \"{l}\". To go back to it, open Timeshift, pick {l} and choose Restore."),
            SnapshotBackend::Btrfs => format!("I also saved a read-only copy of your system at /.snapshots/{l}. Going back to it means booting from that copy; ask someone you trust if you haven't done it before."),
            SnapshotBackend::SystemRestore => format!("I also made a Windows restore point called \"{l}\". To go back to it, open Start, type \"Create a restore point\", choose System Restore and pick {l}."),
        })
    }
}

/// A Windows restore point behind UAC. The raw script goes to
/// [`crate::elevate::admin_ps`] when the step runs; it never turns System
/// Restore on.
fn system_restore_step(label: &str) -> String {
    elevate(
        Os::Windows,
        &format!(
            "Checkpoint-Computer -Description {label} -RestorePointType MODIFY_SETTINGS -ErrorAction Stop"
        ),
    )
}

/// One backed-up file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupEntry {
    pub original: PathBuf,
    /// The copy's file name in the backup folder; `None` when the file didn't exist.
    pub saved: Option<String>,
    pub hash: String,
}

/// Copies of every file a fix touches, in the rewind store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBackup {
    pub id: String,
    pub dir: PathBuf,
    pub entries: Vec<BackupEntry>,
}

impl RestorePoint for FileBackup {
    fn kind(&self) -> &'static str {
        "files"
    }

    fn restore_ref(&self) -> String {
        format!("files:{}", self.id)
    }

    fn create_step(&self) -> Option<String> {
        None
    }

    fn undo_guidance(&self) -> Option<String> {
        None
    }
}

/// The manifest inside each backup folder.
const MANIFEST: &str = "manifest.json";

fn is_bare_name(raw: &str) -> bool {
    use std::path::Component;

    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw.contains('\0')
        || raw.contains(['/', '\\', ':'])
    {
        return false;
    }
    let mut comps = Path::new(raw).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn is_link(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        return fs::read_link(path).is_ok();
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

fn check_parents_safe(path: &Path) -> Result<(), String> {
    use std::path::Component;

    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };
    let mut cur = PathBuf::new();
    let mut missing = false;
    #[cfg(target_os = "macos")]
    let mut normal_depth = 0usize;
    for comp in parent.components() {
        match comp {
            Component::ParentDir => {
                if missing || !cur.pop() {
                    return Err(format!(
                        "refusing path with parent traversal: {}",
                        path.display()
                    ));
                }
                #[cfg(target_os = "macos")]
                {
                    normal_depth = normal_depth.saturating_sub(1);
                }
                continue;
            }
            Component::CurDir => continue,
            Component::RootDir | Component::Prefix(_) => {
                cur.push(comp);
                continue;
            }
            Component::Normal(_) => {
                cur.push(comp);
            }
        }
        #[cfg(target_os = "macos")]
        {
            normal_depth += 1;
            if normal_depth == 1 && matches!(cur.to_str(), Some("/var" | "/tmp" | "/etc")) {
                continue;
            }
        }
        if missing {
            continue;
        }
        match fs::symlink_metadata(&cur) {
            Ok(meta) if is_link(&cur, &meta) => {
                return Err(format!(
                    "refusing {} through symlinked parent {}",
                    path.display(),
                    cur.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing = true,
            Err(e) => {
                return Err(format!(
                    "couldn't stat parent {} for {}: {e}",
                    cur.display(),
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

fn remove_symlink_only(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        fs::remove_file(path).or_else(|_| fs::remove_dir(path))
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path)
    }
}

/// `{config_dir}/rewind/repair-<id>`: the rewind store's layout
/// (`nyx_core::rewind_dest`), built with `std::path` so Windows paths hold.
pub fn backup_dir(config_dir: &Path, id: &str) -> Result<PathBuf, String> {
    if !is_bare_name(id) {
        return Err(format!("invalid backup id `{id}`"));
    }
    Ok(config_dir.join("rewind").join(format!("repair-{id}")))
}

/// Copy each path into the rewind store. A path that doesn't exist is
/// recorded as missing, so Undo removes what the fix created.
pub fn backup_files(config_dir: &Path, id: &str, paths: &[PathBuf]) -> Result<FileBackup, String> {
    let dir = backup_dir(config_dir, id)?;
    fs::create_dir_all(&dir).map_err(|e| format!("couldn't make the backup folder: {e}"))?;
    let mut entries = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        check_parents_safe(path)?;
        match fs::symlink_metadata(path) {
            Ok(meta) if is_link(path, &meta) => {
                return Err(format!("refusing to back up symlink {}", path.display()));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                entries.push(BackupEntry {
                    original: path.clone(),
                    saved: None,
                    hash: String::new(),
                });
                continue;
            }
            Err(e) => {
                return Err(format!(
                    "couldn't read {} to back it up: {e}",
                    path.display()
                ));
            }
        }
        match fs::read(path) {
            Ok(bytes) => {
                let saved = format!("{i}.bak");
                fs::write(dir.join(&saved), &bytes)
                    .map_err(|e| format!("couldn't back up {}: {e}", path.display()))?;
                entries.push(BackupEntry {
                    original: path.clone(),
                    saved: Some(saved),
                    hash: content_hash(&bytes),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                entries.push(BackupEntry {
                    original: path.clone(),
                    saved: None,
                    hash: String::new(),
                });
            }
            Err(e) => {
                return Err(format!(
                    "couldn't read {} to back it up: {e}",
                    path.display()
                ))
            }
        }
    }
    let backup = FileBackup {
        id: id.into(),
        dir: dir.clone(),
        entries,
    };
    let body = serde_json::to_string_pretty(&backup).map_err(|e| e.to_string())?;
    fs::write(dir.join(MANIFEST), body)
        .map_err(|e| format!("couldn't write the backup list: {e}"))?;
    Ok(backup)
}

/// What Undo did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UndoReport {
    /// Files written back, byte for byte.
    pub restored: Vec<PathBuf>,
    /// Files the fix created, removed again.
    pub removed: Vec<PathBuf>,
    /// Files Undo couldn't touch (usually: they need admin rights), with the copy's path.
    pub failed: Vec<(PathBuf, PathBuf)>,
}

/// Put every backed-up file back. Needs an [`UndoAsk`]: only the user's click
/// or typing undoes a fix.
pub fn restore_files(backup: &FileBackup, _ask: UndoAsk) -> UndoReport {
    let mut report = UndoReport::default();
    for e in &backup.entries {
        if check_parents_safe(&e.original).is_err() {
            let copy = e
                .saved
                .as_deref()
                .filter(|s| is_bare_name(s))
                .map(|s| backup.dir.join(s))
                .unwrap_or_default();
            report.failed.push((e.original.clone(), copy));
            continue;
        }
        match &e.saved {
            Some(saved) => {
                if !is_bare_name(saved) {
                    report.failed.push((e.original.clone(), PathBuf::new()));
                    continue;
                }
                let copy = backup.dir.join(saved);
                let copy_ok =
                    fs::symlink_metadata(&copy).is_ok_and(|m| !is_link(&copy, &m) && m.is_file());
                let target_ok = match fs::symlink_metadata(&e.original) {
                    Ok(m) => !is_link(&e.original, &m),
                    Err(err) => err.kind() == std::io::ErrorKind::NotFound,
                };
                let ok = copy_ok
                    && target_ok
                    && fs::read(&copy)
                        .ok()
                        .filter(|b| content_hash(b) == e.hash)
                        .is_some_and(|b| fs::write(&e.original, b).is_ok());
                if ok {
                    report.restored.push(e.original.clone());
                } else {
                    report.failed.push((e.original.clone(), copy));
                }
            }
            None => match fs::symlink_metadata(&e.original) {
                Ok(meta) if is_link(&e.original, &meta) => match remove_symlink_only(&e.original) {
                    Ok(()) => report.removed.push(e.original.clone()),
                    Err(_) => report.failed.push((e.original.clone(), PathBuf::new())),
                },
                Ok(meta) if meta.is_file() => match fs::remove_file(&e.original) {
                    Ok(()) => report.removed.push(e.original.clone()),
                    Err(_) => report.failed.push((e.original.clone(), PathBuf::new())),
                },
                Ok(_) => report.failed.push((e.original.clone(), PathBuf::new())),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => report.failed.push((e.original.clone(), PathBuf::new())),
            },
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::test_dir;

    #[test]
    fn backup_dir_and_backup_files_reject_traversal_ids() {
        let cfg = test_dir("repair-restore-id-trav");
        let file = cfg.join("a.txt");
        fs::write(&file, b"ok").unwrap();
        for bad in ["../x", "a/b", "a\\b", "/abs", "", "..", ".", "c:foo"] {
            assert!(
                backup_dir(&cfg, bad).is_err(),
                "backup_dir accepted {bad:?}"
            );
            assert!(
                backup_files(&cfg, bad, std::slice::from_ref(&file)).is_err(),
                "backup_files accepted {bad:?}"
            );
        }
        assert!(backup_dir(&cfg, "run-123").is_ok());
    }

    #[test]
    fn restore_files_rejects_non_bare_saved_name() {
        let cfg = test_dir("repair-restore-saved-trav");
        let secret = cfg.join("secret.txt");
        fs::write(&secret, b"do-not-restore").unwrap();
        let target = cfg.join("target.txt");
        let bdir = backup_dir(&cfg, "ok-1").unwrap();
        fs::create_dir_all(&bdir).unwrap();
        for bad in [
            "../secret.txt",
            "sub/0.bak",
            "/etc/passwd",
            "a\\b",
            "..",
            ".",
        ] {
            let backup = FileBackup {
                id: "ok-1".into(),
                dir: bdir.clone(),
                entries: vec![BackupEntry {
                    original: target.clone(),
                    saved: Some(bad.into()),
                    hash: content_hash(b"do-not-restore"),
                }],
            };
            let report = restore_files(&backup, UndoAsk::from_click());
            assert!(report.restored.is_empty(), "bad saved {bad:?} restored");
            assert_eq!(report.failed.len(), 1, "bad saved {bad:?} not in failed");
            assert!(!target.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn restore_files_refuses_symlinked_target_and_symlinked_parent() {
        let cfg = test_dir("repair-restore-symlinks");
        let work = cfg.join("work");
        let outside = cfg.join("outside");
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("victim.txt");
        fs::write(&victim, b"untouched").unwrap();

        // 1. backup_files refuses a symlink target
        let sym = work.join("sym.txt");
        std::os::unix::fs::symlink(&victim, &sym).unwrap();
        assert!(backup_files(&cfg, "sym-bak", std::slice::from_ref(&sym)).is_err());
        fs::remove_file(&sym).unwrap();

        // 2. restore_files refuses a symlinked target (saved: Some)
        let target = work.join("target.txt");
        fs::write(&target, b"orig").unwrap();
        let backup = backup_files(&cfg, "leaf-bak", std::slice::from_ref(&target)).unwrap();
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(&victim, &target).unwrap();
        let report = restore_files(&backup, UndoAsk::from_click());
        assert!(report.restored.is_empty());
        assert_eq!(report.failed.len(), 1);
        assert_eq!(fs::read(&victim).unwrap(), b"untouched");
        fs::remove_file(&target).unwrap();

        // 3. restore_files refuses a symlinked parent folder (saved: Some)
        let sub = work.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let sub_file = sub.join("a.txt");
        fs::write(&sub_file, b"orig-sub").unwrap();
        let sub_backup = backup_files(&cfg, "par-bak", std::slice::from_ref(&sub_file)).unwrap();
        let outside_a = outside.join("a.txt");
        fs::write(&outside_a, b"outside-a").unwrap();
        fs::remove_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        let report = restore_files(&sub_backup, UndoAsk::from_click());
        assert!(report.restored.is_empty());
        assert_eq!(report.failed.len(), 1);
        assert_eq!(fs::read(&outside_a).unwrap(), b"outside-a");
        fs::remove_file(&sub).unwrap();

        // 4. restore_files refuses a symlinked parent folder (saved: None / created)
        let created_sub = sub.join("new.txt");
        let created_backup =
            backup_files(&cfg, "par-new", std::slice::from_ref(&created_sub)).unwrap();
        let outside_new = outside.join("new.txt");
        fs::write(&outside_new, b"keep-outside").unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        let report = restore_files(&created_backup, UndoAsk::from_click());
        assert!(report.removed.is_empty());
        assert_eq!(report.failed.len(), 1);
        assert_eq!(fs::read(&outside_new).unwrap(), b"keep-outside");
    }

    #[cfg(unix)]
    #[test]
    fn restore_files_unlinks_created_dangling_and_live_symlinks_only() {
        let cfg = test_dir("repair-restore-created-links");
        let work = cfg.join("work");
        fs::create_dir_all(&work).unwrap();
        let keep = work.join("keep.txt");
        fs::write(&keep, b"stay").unwrap();

        let dangling = work.join("dangling-link");
        let live = work.join("live-link");
        let backup =
            backup_files(&cfg, "created-links", &[dangling.clone(), live.clone()]).unwrap();
        std::os::unix::fs::symlink(work.join("missing"), &dangling).unwrap();
        std::os::unix::fs::symlink(&keep, &live).unwrap();

        let report = restore_files(&backup, UndoAsk::from_click());
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.removed, vec![dangling.clone(), live.clone()]);
        assert!(fs::symlink_metadata(&dangling).is_err());
        assert!(fs::symlink_metadata(&live).is_err());
        assert_eq!(fs::read(&keep).unwrap(), b"stay");
    }
}
