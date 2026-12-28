//! Recently deleted: list, restore and purge what [`super::library::delete_model`]
//! moved into the trash folder.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use tauri::State;

use super::library::{
    check_name, file_below, model_file, move_new, split_parent, BAD_PATH, LIBRARY_LOCK, TRASH_DIR,
};
use super::{format_of, models_folder, require_print_lab, ModelFile};
use crate::ShellState;

const GONE: &str = "That model isn't in Recently deleted anymore.";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashedModel {
    /// Path relative to the trash folder, with forward slashes.
    pub id: String,
    /// The library name it goes back to when that name is free.
    pub name: String,
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// When it was deleted, in milliseconds since the Unix epoch.
    pub deleted_at: u64,
}

/// The deletion time in a `<ms>-<n>` folder name. Anything else isn't ours to touch.
fn deleted_at(folder: &str) -> Option<u64> {
    let (ms, n) = folder.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(ms) || !digits(n) {
        return None;
    }
    ms.parse().ok()
}

/// The trash folder, or `None` when nothing has been deleted yet.
fn trash_root(config_dir: &Path) -> Result<Option<PathBuf>, String> {
    let root = config_dir.join(TRASH_DIR);
    match fs::symlink_metadata(&root) {
        Ok(meta) if meta.is_dir() => Ok(Some(root)),
        Ok(_) => Err("The Print Lab trash folder isn't allowed.".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(e)),
    }
}

fn unreadable(e: std::io::Error) -> String {
    format!("Recently deleted can't be read: {e}")
}

/// Split an identifier into its library name and the file it stands for.
fn trashed_file<'a>(root: &Path, id: &'a str) -> Result<(&'a str, PathBuf), String> {
    let (folder, name) = id.split_once('/').ok_or(BAD_PATH)?;
    deleted_at(folder).ok_or(BAD_PATH)?;
    check_name(name)?;
    Ok((name, file_below(root.to_path_buf(), id, GONE)?))
}

/// Remove `dir` and its parents below `root` while they are empty.
pub(super) fn remove_empty_dirs(dir: &Path, root: &Path) {
    let mut dir = dir;
    while dir != root && dir.starts_with(root) && fs::remove_dir(dir).is_ok() {
        let Some(parent) = dir.parent() else { return };
        dir = parent;
    }
}

/// Deleted models, newest first.
pub fn list_trash(config_dir: &Path) -> Result<Vec<TrashedModel>, String> {
    let _guard = LIBRARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(root) = trash_root(config_dir)? else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for entry in fs::read_dir(&root).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let folder = entry.file_name();
        let Some((folder, deleted_at)) = folder.to_str().and_then(|f| Some((f, deleted_at(f)?)))
        else {
            continue;
        };
        if !entry.file_type().map_err(unreadable)?.is_dir() {
            continue;
        }
        let mut pending = vec![(entry.path(), String::new())];
        while let Some((dir, prefix)) = pending.pop() {
            for entry in fs::read_dir(&dir).map_err(unreadable)? {
                let entry = entry.map_err(unreadable)?;
                let kind = entry.file_type().map_err(unreadable)?;
                let file_name = entry.file_name();
                let Some(file_name) = file_name.to_str() else {
                    continue;
                };
                let name = format!("{prefix}{file_name}");
                let path = entry.path();
                if kind.is_dir() {
                    pending.push((path, format!("{name}/")));
                } else if kind.is_file() && check_name(&name).is_ok() {
                    if let Some(format) = format_of(&path) {
                        found.push(TrashedModel {
                            id: format!("{folder}/{name}"),
                            format: format.to_string(),
                            size: entry.metadata().ok().map(|m| m.len()),
                            name,
                            deleted_at,
                        });
                    }
                }
            }
        }
    }
    found.sort_by(|a, b| {
        b.deleted_at
            .cmp(&a.deleted_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(found)
}

/// Move a deleted model back to the library, numbering it if the name is taken.
pub fn restore_model(config_dir: &Path, id: &str) -> Result<ModelFile, String> {
    let _guard = LIBRARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = trash_root(config_dir)?.ok_or(GONE)?;
    let (name, source) = trashed_file(&root, id)?;
    let format = format_of(&source).ok_or(BAD_PATH)?;
    let (folder, file_name) = match name.rsplit_once('/') {
        Some((folder, file_name)) => (Some(folder), file_name),
        None => (None, name),
    };

    // The split folder may be gone by now. Rebuild it without following links.
    let mut dir = models_folder(config_dir)?;
    for part in folder.into_iter().flat_map(|f| f.split('/')) {
        dir.push(part);
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("Couldn't restore the model: {e}")),
        }
        if !fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
            return Err(BAD_PATH.into());
        }
    }

    let (stem, ext) = file_name.rsplit_once('.').ok_or(BAD_PATH)?;
    for n in 1..=10_000 {
        let candidate = if n == 1 {
            file_name.to_string()
        } else {
            format!("{stem} ({n}).{ext}")
        };
        let dest = dir.join(&candidate);
        match fs::symlink_metadata(&dest) {
            Ok(_) => continue,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Couldn't restore the model: {e}")),
        }
        move_new(&source, &dest, "restore")?;
        remove_empty_dirs(source.parent().unwrap_or(&root), &root);
        let restored = match folder {
            Some(folder) => format!("{folder}/{candidate}"),
            None => candidate,
        };
        let parent = split_parent(&restored);
        return Ok(model_file(restored, format, &dest, parent));
    }
    Err("Too many models have that name. Rename one and try again.".into())
}

/// Delete one confirmed model from the trash for good.
pub fn purge_model(config_dir: &Path, id: &str, confirmed: bool) -> Result<(), String> {
    if !confirmed {
        return Err("Confirm before deleting this model forever.".into());
    }
    let _guard = LIBRARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = trash_root(config_dir)?.ok_or(GONE)?;
    let (_, path) = trashed_file(&root, id)?;
    fs::remove_file(&path).map_err(|e| format!("Couldn't delete the model: {e}"))?;
    remove_empty_dirs(path.parent().unwrap_or(&root), &root);
    Ok(())
}

#[tauri::command]
pub(crate) async fn print_lab_trash(
    state: State<'_, ShellState>,
) -> Result<Vec<TrashedModel>, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || list_trash(&dir))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_restore_model(
    state: State<'_, ShellState>,
    id: String,
) -> Result<ModelFile, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || restore_model(&dir, &id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_purge_model(
    state: State<'_, ShellState>,
    id: String,
    confirmed: bool,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || purge_model(&dir, &id, confirmed))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::super::library::{delete_model, tests::Temp};
    use super::super::list_models;
    use super::*;

    fn names(t: &Temp) -> Vec<String> {
        let models = list_models(&t.0).unwrap();
        models.into_iter().map(|m| m.name).collect()
    }

    fn trash_folders(t: &Temp) -> usize {
        fs::read_dir(t.0.join("print-lab-trash")).unwrap().count()
    }

    #[test]
    fn lists_deleted_models_newest_first_with_their_library_names() {
        let t = Temp::new();
        assert_eq!(list_trash(&t.0).unwrap(), vec![]);
        for (path, bytes) in [
            // The layout before split parts kept their path.
            ("1000-7/old.STL", &b"older"[..]),
            ("3000-1/splits/bar/deep/part.obj", b"part"),
            // None of these came from the app.
            ("3000-1/notes.txt", b"notes"),
            ("3000-1/other/file.stl", b"other"),
            ("my-backup/keep.stl", b"mine"),
            ("+5-1/keep.stl", b"mine"),
            ("loose.stl", b"mine"),
        ] {
            let path = t.0.join("print-lab-trash").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let item = |id: &str, name: &str, format: &str, size, deleted_at| TrashedModel {
            id: id.into(),
            name: name.into(),
            format: format.into(),
            size: Some(size),
            deleted_at,
        };
        assert_eq!(
            list_trash(&t.0).unwrap(),
            vec![
                item(
                    "3000-1/splits/bar/deep/part.obj",
                    "splits/bar/deep/part.obj",
                    "obj",
                    4,
                    3000
                ),
                item("1000-7/old.STL", "old.STL", "stl", 5, 1000),
            ]
        );
    }

    #[test]
    fn restores_a_model_and_a_split_part_to_where_they_were() {
        let t = Temp::new();
        t.put("bar.stl", b"parent");
        t.put("splits/bar/deep/part.obj", b"part");
        delete_model(&t.0, "bar.stl", true).unwrap();
        delete_model(&t.0, "splits/bar/deep/part.obj", true).unwrap();
        fs::remove_dir_all(t.0.join("print-lab/splits")).unwrap();
        assert!(names(&t).is_empty());

        for item in list_trash(&t.0).unwrap() {
            assert!(item.deleted_at > 1_700_000_000_000);
            let restored = restore_model(&t.0, &item.id).unwrap();
            assert_eq!(restored.name, item.name);
            assert_eq!(restored.size, item.size);
        }
        assert_eq!(names(&t), ["bar.stl", "splits/bar/deep/part.obj"]);
        let part = &list_models(&t.0).unwrap()[1];
        assert_eq!(part.split_of.as_deref(), Some("bar"));
        assert_eq!(fs::read(t.0.join("print-lab/bar.stl")).unwrap(), b"parent");
        assert_eq!(list_trash(&t.0).unwrap(), vec![]);
        assert_eq!(trash_folders(&t), 0);
    }

    #[test]
    fn restoring_a_taken_name_keeps_both_models() {
        let t = Temp::new();
        for bytes in [&b"first"[..], b"second"] {
            t.put("part.v2.stl", bytes);
            delete_model(&t.0, "part.v2.stl", true).unwrap();
        }
        t.put("part.v2.stl", b"current");
        let deleted = list_trash(&t.0).unwrap();
        assert_eq!(deleted.len(), 2);
        let restored: Vec<_> = deleted
            .iter()
            .map(|item| restore_model(&t.0, &item.id).unwrap().name)
            .collect();
        assert_eq!(restored, ["part.v2 (2).stl", "part.v2 (3).stl"]);
        let read = |name: &str| fs::read(t.0.join("print-lab").join(name)).unwrap();
        assert_eq!(read("part.v2.stl"), b"current");
        let mut both = [read("part.v2 (2).stl"), read("part.v2 (3).stl")];
        both.sort();
        assert_eq!(both, [b"first".to_vec(), b"second".to_vec()]);
        // A second click on a row that has already been restored.
        assert_eq!(restore_model(&t.0, &deleted[0].id).unwrap_err(), GONE);
    }

    #[test]
    fn purge_needs_confirmation_and_removes_only_that_model() {
        let t = Temp::new();
        t.put("a.stl", b"a");
        t.put("b.stl", b"b");
        delete_model(&t.0, "a.stl", true).unwrap();
        delete_model(&t.0, "b.stl", true).unwrap();
        let deleted = list_trash(&t.0).unwrap();
        let a = deleted.iter().find(|item| item.name == "a.stl").unwrap();
        let folder = a.id.split('/').next().unwrap();
        let mine = t.0.join("print-lab-trash").join(folder).join("notes.txt");
        fs::write(&mine, b"mine").unwrap();

        assert!(purge_model(&t.0, &a.id, false).is_err());
        assert_eq!(list_trash(&t.0).unwrap().len(), 2);
        purge_model(&t.0, &a.id, true).unwrap();
        let left: Vec<_> = list_trash(&t.0).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "b.stl");
        assert_eq!(fs::read(&mine).unwrap(), b"mine");
        assert_eq!(purge_model(&t.0, &a.id, true).unwrap_err(), GONE);
        purge_model(&t.0, &left[0].id, true).unwrap();
        assert_eq!(trash_folders(&t), 1);
    }

    #[test]
    fn restore_and_purge_reject_paths_outside_the_trash() {
        let t = Temp::new();
        let model = t.put("part.stl", b"keep");
        fs::create_dir_all(t.0.join("print-lab-trash/1000-1")).unwrap();
        fs::create_dir_all(t.0.join("print-lab-trash/mine")).unwrap();
        fs::write(t.0.join("print-lab-trash/mine/keep.stl"), b"mine").unwrap();
        for bad in [
            "",
            "part.stl",
            "1000-1",
            "1000-1/",
            "../print-lab/part.stl",
            "1000-1/../../print-lab/part.stl",
            "1000-1/splits/../../../print-lab/part.stl",
            "1000-1\\..\\..\\print-lab\\part.stl",
            "/1000-1/part.stl",
            "1000-1/C:\\part.stl",
            "mine/keep.stl",
        ] {
            assert!(restore_model(&t.0, bad).is_err(), "{bad}");
            assert!(purge_model(&t.0, bad, true).is_err(), "{bad}");
        }
        assert_eq!(fs::read(&model).unwrap(), b"keep");
        assert_eq!(names(&t), ["part.stl"]);
        assert!(t.0.join("print-lab-trash/mine/keep.stl").exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_listed_followed_or_written_through() {
        use std::os::unix::fs::symlink;
        let t = Temp::new();
        let outside = t.0.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.stl"), b"outside").unwrap();
        let trash = t.0.join("print-lab-trash");
        fs::create_dir_all(trash.join("1000-1")).unwrap();
        symlink(outside.join("secret.stl"), trash.join("1000-1/link.stl")).unwrap();
        symlink(&outside, trash.join("2000-1")).unwrap();
        assert_eq!(list_trash(&t.0).unwrap(), vec![]);
        for id in ["1000-1/link.stl", "2000-1/secret.stl"] {
            assert!(restore_model(&t.0, id).is_err(), "{id}");
            assert!(purge_model(&t.0, id, true).is_err(), "{id}");
        }
        assert_eq!(fs::read(outside.join("secret.stl")).unwrap(), b"outside");

        t.put("splits/bar/part.stl", b"part");
        delete_model(&t.0, "splits/bar/part.stl", true).unwrap();
        fs::remove_dir(t.0.join("print-lab/splits/bar")).unwrap();
        symlink(&outside, t.0.join("print-lab/splits/bar")).unwrap();
        let id = list_trash(&t.0).unwrap()[0].id.clone();
        assert!(restore_model(&t.0, &id).is_err());
        assert!(!outside.join("part.stl").exists());
        assert_eq!(list_trash(&t.0).unwrap().len(), 1);
    }
}
