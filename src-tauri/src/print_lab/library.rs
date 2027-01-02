use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use percent_encoding::percent_decode;
use serde::Deserialize;
use tauri::http::HeaderMap;
use tauri::ipc::{InvokeBody, Request};
use tauri::State;

use super::{
    format_of, models_dir, models_folder, require_print_lab, ModelFile, PREVIEW_MAX_BYTES,
};
use crate::ShellState;

pub(super) static LIBRARY_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);
/// Each deleted model sits in its own `<deleted at, ms>-<n>` folder here, under the
/// path it had in the library, so it can go back where it came from.
pub(super) const TRASH_DIR: &str = "print-lab-trash";
pub(super) const BAD_PATH: &str = "That model path isn't allowed.";
/// Carries a dropped file's name, percent-encoded, while its bytes are the body.
const NAME_HEADER: &str = "x-file-name";
const UNSUPPORTED: &str = "Print Lab opens STL, 3MF, OBJ, GLB and G-code files.";

pub(super) fn model_file(
    name: String,
    format: &str,
    path: &Path,
    split_of: Option<String>,
) -> ModelFile {
    let meta = fs::metadata(path).ok();
    ModelFile {
        name,
        format: format.to_string(),
        size: meta.as_ref().map(fs::Metadata::len),
        modified: meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64),
        split_of,
    }
}

pub(super) fn index_splits(root: &Path, files: &mut Vec<ModelFile>) -> Result<(), String> {
    let splits = root.join("splits");
    let mut pending = vec![(splits, "splits".to_string())];
    while let Some((dir, relative)) = pending.pop() {
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => continue,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("The Print Lab splits folder can't be read: {e}")),
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("The Print Lab splits folder can't be read: {e}")),
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                continue;
            };
            let name = format!("{relative}/{file_name}");
            let path = entry.path();
            if kind.is_dir() {
                // Intermediate cuts that older splits left behind.
                if file_name == "_work" && relative != "splits" {
                    continue;
                }
                pending.push((path, name));
            } else if kind.is_file() && relative != "splits" {
                if let Some(format) = format_of(&path) {
                    let parent = name.split('/').nth(1).unwrap_or_default().to_string();
                    files.push(model_file(name, format, &path, Some(parent)));
                }
            }
        }
    }
    Ok(())
}

/// Check the shape of a library identifier: a model, or a part under `splits/<stem>/`.
pub(super) fn check_name(name: &str) -> Result<(), String> {
    let parts: Vec<&str> = name.split('/').collect();
    if name.trim() != name
        || name.contains(['\\', '\0'])
        || parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == "..")
        || Path::new(name)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        || (parts.len() > 1 && (parts[0] != "splits" || parts.len() < 3))
    {
        return Err(BAD_PATH.into());
    }
    if format_of(Path::new(name)).is_none() {
        return Err(UNSUPPORTED.into());
    }
    Ok(())
}

/// Resolve a library identifier without following links below the models folder.
pub(crate) fn library_path(config_dir: &Path, name: &str) -> Result<PathBuf, String> {
    check_name(name)?;
    file_below(
        models_dir(config_dir),
        name,
        "That model isn't in the Print Lab folder.",
    )
}

/// Find a regular file at a checked relative path, refusing links on the way.
pub(super) fn file_below(root: PathBuf, name: &str, missing: &str) -> Result<PathBuf, String> {
    let mut path = root;
    let parts: Vec<&str> = name.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        path.push(part);
        let meta = fs::symlink_metadata(&path).map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                missing.to_string()
            } else {
                format!("Couldn't read the model: {e}")
            }
        })?;
        let last = i + 1 == parts.len();
        if meta.file_type().is_symlink() || (last && !meta.is_file()) || (!last && !meta.is_dir()) {
            return Err(BAD_PATH.into());
        }
    }
    Ok(path)
}

fn bad_char(c: char) -> bool {
    c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
}

fn reserved(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && matches!(base.as_bytes()[3], b'1'..=b'9'))
}

/// The name an imported file gets in the library: its own, changed only as
/// far as [`validate_filename`] needs.
pub(super) fn import_name(name: &str) -> String {
    if validate_filename(name).is_ok() {
        return name.to_string();
    }
    let clean: String = name
        .chars()
        .map(|c| if bad_char(c) { '_' } else { c })
        .collect();
    let (stem, ext) = split_ext(clean.trim());
    let mut stem = stem.trim().to_string();
    if reserved(&stem) {
        let end = stem.find('.').unwrap_or(stem.len());
        stem.insert_str(end, "_model");
    }
    // Leave room for the extension and a " (10000)" suffix.
    let room = 240usize.saturating_sub(ext.len());
    if stem.len() > room {
        stem.truncate(stem.floor_char_boundary(room));
        stem.truncate(stem.trim_end().len());
    }
    if stem.is_empty() {
        stem = "model".into();
    }
    format!("{stem}.{ext}")
}

fn validate_filename(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.trim() != name
        || name.ends_with('.')
        || name.len() > 255
        || name.chars().any(bad_char)
        || !matches!(
            Path::new(name).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
    {
        return Err("Enter a file name without folders or special characters.".into());
    }
    if reserved(name) {
        return Err("That file name is reserved by the system. Choose another name.".into());
    }
    if format_of(Path::new(name)).is_none() {
        return Err(UNSUPPORTED.into());
    }
    Ok(())
}

/// A file name and its extension. A sliced project keeps both halves of
/// `.gcode.3mf`: without the first one it is an unsliced project.
pub(super) fn split_ext(name: &str) -> (&str, &str) {
    const SLICED: &str = ".gcode.3mf";
    let at = name.len().saturating_sub(SLICED.len());
    let at = match name.get(at..) {
        Some(end) if at > 0 && end.eq_ignore_ascii_case(SLICED) => at,
        _ => name.rfind('.').unwrap_or(name.len()),
    };
    (&name[..at], name[at..].trim_start_matches('.'))
}

fn sibling(name: &str, file_name: &str) -> String {
    match name.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{file_name}"),
        None => file_name.to_string(),
    }
}

/// The split folder a part belongs to, from its library identifier.
pub(super) fn split_parent(name: &str) -> Option<String> {
    name.strip_prefix("splits/")
        .and_then(|rest| rest.split_once('/'))
        .map(|(parent, _)| parent.to_string())
}

/// Move a file only when the destination is free. `verb` names the step in errors.
pub(super) fn move_new(source: &Path, dest: &Path, verb: &str) -> Result<(), String> {
    let exists = || "A model with that name already exists. Choose another name.".to_string();
    match fs::hard_link(source, dest) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(exists()),
        Err(_) => {
            // Some filesystems, such as FAT, do not support hard links.
            let mut input =
                fs::File::open(source).map_err(|e| format!("Couldn't read the model: {e}"))?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest)
                .map_err(|e| {
                    if e.kind() == ErrorKind::AlreadyExists {
                        exists()
                    } else {
                        format!("Couldn't {verb} the model: {e}")
                    }
                })?;
            let copied = (|| -> std::io::Result<()> {
                std::io::copy(&mut input, &mut output)?;
                let meta = input.metadata()?;
                output.set_permissions(meta.permissions())?;
                if let Ok(modified) = meta.modified() {
                    output.set_modified(modified)?;
                }
                output.sync_all()
            })();
            if let Err(e) = copied {
                drop(output);
                let _ = fs::remove_file(dest);
                return Err(format!("Couldn't {verb} the model: {e}"));
            }
        }
    }
    if let Err(e) = fs::remove_file(source) {
        let _ = fs::remove_file(dest);
        return Err(format!("Couldn't {verb} the model: {e}"));
    }
    Ok(())
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenamedModel {
    #[serde(flatten)]
    pub model: ModelFile,
    /// Previous and new split folder identifiers, when the split parts moved too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_splits: Option<[String; 2]>,
}

#[cfg(test)]
pub fn rename_model(config_dir: &Path, name: &str, new_name: &str) -> Result<ModelFile, String> {
    rename_with_splits(config_dir, name, new_name).map(|r| r.model)
}

pub fn rename_with_splits(
    config_dir: &Path,
    name: &str,
    new_name: &str,
) -> Result<RenamedModel, String> {
    let _guard = LIBRARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let source = library_path(config_dir, name)?;
    let format = format_of(&source).ok_or(UNSUPPORTED)?;
    let requested = new_name.trim();
    // Check the raw input too, so control characters at the ends are not hidden by trimming.
    if new_name.chars().any(char::is_control) {
        return Err("Enter a file name without folders or special characters.".into());
    }
    if requested.is_empty() {
        return Err("Enter a new name for the model.".into());
    }
    if requested == "." || requested == ".." {
        return Err("Enter a file name without folders or special characters.".into());
    }
    let requested_path = Path::new(requested);
    let file_name = source.file_name().and_then(|n| n.to_str());
    let file_name = file_name.unwrap_or(name).to_string();
    let target = match format_of(requested_path) {
        Some(found) if found == format => {
            let (_, ext) = split_ext(&file_name);
            match split_ext(requested) {
                (stem, given) if given.len() < ext.len() => format!("{stem}.{ext}"),
                _ => requested.to_string(),
            }
        }
        Some(_) => {
            return Err(format!(
                "Keep the .{} extension. Renaming does not convert the model.",
                format
            ));
        }
        None => {
            let (_, ext) = split_ext(&file_name);
            format!("{requested}.{ext}")
        }
    };
    validate_filename(&target)?;
    let renamed = sibling(name, &target);
    let dest = source.with_file_name(&target);

    let old_stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let new_stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("model");
    let splits = models_dir(config_dir).join("splits");
    let old_splits = splits.join(old_stem);
    let new_splits = splits.join(new_stem);
    let mut moved_splits = None;
    if old_stem != new_stem {
        match fs::symlink_metadata(&splits) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
                match fs::symlink_metadata(&old_splits) {
                    Ok(meta) => {
                        if !meta.is_dir() || meta.file_type().is_symlink() {
                            return Err(BAD_PATH.into());
                        }
                        let shared = super::list_models(config_dir)?.iter().any(|m| {
                            m.name != name
                                && Path::new(&m.name).file_stem().and_then(|s| s.to_str())
                                    == Some(old_stem)
                        });
                        if !shared {
                            match fs::symlink_metadata(&new_splits) {
                                Ok(_) => {
                                    let case_only =
                                        old_stem.to_lowercase() == new_stem.to_lowercase();
                                    let exact = fs::read_dir(&splits)
                                        .map_err(|e| e.to_string())?
                                        .filter_map(Result::ok)
                                        .any(|e| e.file_name() == std::ffi::OsStr::new(new_stem));
                                    if !case_only || exact {
                                        return Err(
                                            "A split folder with that name already exists. Choose another name."
                                                .into(),
                                        );
                                    }
                                }
                                Err(e) if e.kind() == ErrorKind::NotFound => {}
                                Err(e) => {
                                    return Err(format!("Couldn't read the split folder: {e}"))
                                }
                            }
                            moved_splits =
                                Some([format!("splits/{old_stem}"), format!("splits/{new_stem}")]);
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("Couldn't read the split folder: {e}")),
                }
            }
            Ok(_) => return Err(BAD_PATH.into()),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Couldn't read the split folder: {e}")),
        }
    }

    if renamed != name {
        let case_only = name.to_lowercase() == renamed.to_lowercase();
        let exact_dest = match fs::read_dir(source.parent().unwrap_or(Path::new(""))) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .any(|e| e.file_name() == std::ffi::OsStr::new(&target)),
            Err(e) => return Err(format!("Couldn't read the models folder: {e}")),
        };
        if case_only && !exact_dest && fs::symlink_metadata(&dest).is_ok() {
            // Case-insensitive filesystem: the destination names the same file.
            fs::rename(&source, &dest).map_err(|e| format!("Couldn't rename the model: {e}"))?;
        } else {
            move_new(&source, &dest, "rename")?;
        }
    }
    let mut renamed = renamed;
    let mut dest = dest;
    if let Some([from, to]) = &moved_splits {
        if let Err(e) = fs::rename(&old_splits, &new_splits) {
            let rollback = if dest
                .file_name()
                .and_then(|n| n.to_str())
                .zip(source.file_name().and_then(|n| n.to_str()))
                .is_some_and(|(a, b)| a != b && a.to_lowercase() == b.to_lowercase())
            {
                fs::rename(&dest, &source).map_err(|e| e.to_string())
            } else {
                move_new(&dest, &source, "rename")
            };
            return Err(match rollback {
                Ok(()) => format!("Couldn't rename the split folder: {e}"),
                Err(back) => format!(
                    "Couldn't rename the split folder: {e}. The model could not be restored: {back}"
                ),
            });
        }
        if let Some(rest) = renamed.strip_prefix(&format!("{from}/")) {
            renamed = format!("{to}/{rest}");
            dest = models_dir(config_dir);
            dest.extend(renamed.split('/'));
        }
    }
    let parent = split_parent(&renamed);
    Ok(RenamedModel {
        model: model_file(renamed, format, &dest, parent),
        moved_splits,
    })
}

/// Move one confirmed model to a recoverable folder beside `print-lab/`.
pub fn delete_model(config_dir: &Path, name: &str, confirmed: bool) -> Result<(), String> {
    if !confirmed {
        return Err("Confirm before deleting this model.".into());
    }
    let _guard = LIBRARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let source = library_path(config_dir, name)?;
    let trash = config_dir.join(TRASH_DIR);
    match fs::create_dir(&trash) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("Couldn't create the Print Lab trash folder: {e}")),
    }
    let meta = fs::symlink_metadata(&trash).map_err(|e| e.to_string())?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("The Print Lab trash folder isn't allowed.".into());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let folder = loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let folder = trash.join(format!("{stamp}-{n}"));
        match fs::create_dir(&folder) {
            Ok(()) => break folder,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Couldn't create the Print Lab trash folder: {e}")),
        }
    };
    let mut dest = folder.clone();
    dest.extend(name.split('/'));
    let parent = dest.parent().unwrap_or(&folder);
    fs::create_dir_all(parent)
        .and_then(|()| fs::rename(&source, &dest))
        .map_err(|e| {
            super::trash::remove_empty_dirs(parent, &trash);
            format!("Couldn't delete the model: {e}")
        })
}

/// The dropped file's bytes and its percent-encoded name header. The bytes are a
/// JSON list only when the webview couldn't use Tauri's own protocol.
fn dropped_file(body: &InvokeBody, headers: &HeaderMap) -> Result<(String, Vec<u8>), String> {
    let name = headers
        .get(NAME_HEADER)
        .and_then(|value| percent_decode(value.as_bytes()).decode_utf8().ok())
        .ok_or("That dropped file has no name.")?
        .into_owned();
    let bytes = match body {
        InvokeBody::Raw(bytes) => bytes.clone(),
        InvokeBody::Json(list) => {
            Vec::<u8>::deserialize(list).map_err(|_| "Couldn't read the dropped model.")?
        }
    };
    Ok((name, bytes))
}

/// Save a dropped file as a new top-level model, numbering it if the name is taken.
pub fn import_dropped(config_dir: &Path, name: &str, bytes: &[u8]) -> Result<ModelFile, String> {
    validate_filename(name)?;
    if bytes.len() as u64 > PREVIEW_MAX_BYTES {
        return Err("That model is over 128 MiB.".into());
    }
    let _guard = LIBRARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = models_folder(config_dir)?;
    let (stem, ext) = split_ext(name);
    let format = format_of(Path::new(name)).ok_or(UNSUPPORTED)?;
    for n in 1..=10_000 {
        let candidate = if n == 1 {
            name.to_string()
        } else {
            format!("{stem} ({n}).{ext}")
        };
        let dest = dir.join(&candidate);
        match OpenOptions::new().write(true).create_new(true).open(&dest) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&dest);
                    return Err(format!("Couldn't save the model: {e}"));
                }
                return Ok(model_file(candidate, format, &dest, None));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Couldn't save the model: {e}")),
        }
    }
    Err("Too many models have that name. Rename the file and try again.".into())
}

/// Save an imported model. Reuse an identical copy and keep any
/// different model that already has the same name.
pub(crate) fn import_reusing(
    config_dir: &Path,
    name: &str,
    bytes: &[u8],
) -> Result<ModelFile, String> {
    validate_filename(name)?;
    if bytes.len() as u64 > PREVIEW_MAX_BYTES {
        return Err("That model is over 128 MiB.".into());
    }
    let _guard = LIBRARY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = models_folder(config_dir)?;
    let (stem, ext) = split_ext(name);
    let format = format_of(Path::new(name)).ok_or(UNSUPPORTED)?;
    for n in 1..=10_000 {
        let candidate = if n == 1 {
            name.to_string()
        } else {
            format!("{stem} ({n}).{ext}")
        };
        let dest = dir.join(&candidate);
        match OpenOptions::new().write(true).create_new(true).open(&dest) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&dest);
                    return Err(format!("Couldn't save the model: {e}"));
                }
                return Ok(model_file(candidate, format, &dest, None));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let same_size = fs::symlink_metadata(&dest)
                    .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64);
                if same_size && fs::read(&dest).is_ok_and(|existing| existing == bytes) {
                    return Ok(model_file(candidate, format, &dest, None));
                }
            }
            Err(e) => return Err(format!("Couldn't save the model: {e}")),
        }
    }
    Err("Too many models have that name. Rename the file and try again.".into())
}

#[tauri::command]
pub(crate) async fn print_lab_import_dropped(
    state: State<'_, ShellState>,
    request: Request<'_>,
) -> Result<ModelFile, String> {
    require_print_lab()?;
    let (name, bytes) = dropped_file(request.body(), request.headers())?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || import_dropped(&dir, &name, &bytes))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_rename_model(
    state: State<'_, ShellState>,
    name: String,
    new_name: String,
) -> Result<RenamedModel, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || rename_with_splits(&dir, &name, &new_name))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_delete_model(
    state: State<'_, ShellState>,
    name: String,
    confirmed: bool,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || delete_model(&dir, &name, confirmed))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::print_lab::{list_models, preview_bytes};

    pub(in crate::print_lab) struct Temp(pub PathBuf);
    impl Temp {
        pub fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "print-lab-library-{}-{}-{n}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(dir.join("print-lab")).unwrap();
            Self(dir)
        }
        pub fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let mut path = self.0.join("print-lab");
            path.extend(name.split('/'));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            path
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn indexes_top_level_and_nested_splits_with_metadata() {
        let t = Temp::new();
        t.put("bar.stl", b"parent");
        t.put("splits/bar/bar_1.STL", b"one");
        t.put("splits/bar/manifold/deep/bar_2.obj", b"second");
        t.put("splits/orphan/part.3mf", b"three");
        t.put("splits/bar/notes.txt", b"notes");
        t.put("other/hidden.stl", b"hidden");
        let listed = list_models(&t.0).unwrap();
        let summary: Vec<_> = listed
            .iter()
            .map(|m| {
                (
                    m.name.as_str(),
                    m.format.as_str(),
                    m.size,
                    m.split_of.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("bar.stl", "stl", Some(6), None),
                ("splits/bar/bar_1.STL", "stl", Some(3), Some("bar")),
                (
                    "splits/bar/manifold/deep/bar_2.obj",
                    "obj",
                    Some(6),
                    Some("bar")
                ),
                ("splits/orphan/part.3mf", "3mf", Some(5), Some("orphan")),
            ]
        );
        assert!(listed.iter().all(|m| m.modified.is_some_and(|v| v > 0)));
        let preview = preview_bytes(&t.0, Some("splits/bar/manifold/deep/bar_2.obj")).unwrap();
        assert_eq!(preview, b"second");
    }

    #[test]
    fn renames_models_and_preserves_split_grouping() {
        let t = Temp::new();
        let original = t.put("bar.stl", b"parent");
        t.put("taken.stl", b"taken");
        let part = t.put("splits/bar/manifold/part.obj", b"part");

        let renamed = rename_model(&t.0, "bar.stl", "beam").unwrap();
        assert_eq!(renamed.name, "beam.stl");
        assert!(!original.exists());
        assert_eq!(fs::read(t.0.join("print-lab/beam.stl")).unwrap(), b"parent");

        assert!(rename_model(&t.0, "beam.stl", "taken.stl").is_err());
        assert!(rename_model(&t.0, "beam.stl", "beam.obj").is_err());
        assert_eq!(fs::read(t.0.join("print-lab/taken.stl")).unwrap(), b"taken");
        assert_eq!(fs::read(t.0.join("print-lab/beam.stl")).unwrap(), b"parent");

        let renamed = rename_model(&t.0, "splits/beam/manifold/part.obj", "left.obj").unwrap();
        assert_eq!(renamed.name, "splits/beam/manifold/left.obj");
        assert_eq!(renamed.split_of.as_deref(), Some("beam"));
        assert!(!part.exists());

        let cased = rename_model(&t.0, "beam.stl", "Beam.stl").unwrap();
        assert_eq!(cased.name, "Beam.stl");
        let names: Vec<_> = list_models(&t.0)
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(
            names,
            ["Beam.stl", "splits/Beam/manifold/left.obj", "taken.stl"]
        );
    }

    #[test]
    fn a_sliced_file_stays_one_when_dropped_twice_or_renamed() {
        let t = Temp::new();
        let drop = |name: &str, bytes: &[u8]| import_dropped(&t.0, name, bytes).unwrap();
        let first = drop("bird.gcode.3mf", b"one");
        let second = drop("bird.gcode.3mf", b"two");
        assert_eq!(
            (first.name.as_str(), second.name.as_str()),
            ("bird.gcode.3mf", "bird (2).gcode.3mf")
        );
        let plain = drop("bird.gcode", b"G28\n");
        assert_eq!(
            (plain.name.as_str(), plain.format.as_str()),
            ("bird.gcode", "gcode")
        );
        for (from, to, name) in [
            ("bird.gcode.3mf", "crow", "crow.gcode.3mf"),
            ("crow.gcode.3mf", "owl.3mf", "owl.gcode.3mf"),
            ("owl.gcode.3mf", "wren.gcode.3mf", "wren.gcode.3mf"),
            ("bird.gcode", "crow", "crow.gcode"),
        ] {
            assert_eq!(rename_model(&t.0, from, to).unwrap().name, name);
        }
        // The trash keeps both halves too when it numbers a restored copy.
        delete_model(&t.0, "wren.gcode.3mf", true).unwrap();
        t.put("wren.gcode.3mf", b"new");
        let trashed = crate::print_lab::trash::list_trash(&t.0).unwrap();
        let restored = crate::print_lab::trash::restore_model(&t.0, &trashed[0].id).unwrap();
        assert_eq!(restored.name, "wren (2).gcode.3mf");
        // An unsliced project does not become a sliced one by its name.
        t.put("plate.3mf", b"project");
        assert_eq!(
            rename_model(&t.0, "plate.3mf", "tray").unwrap().name,
            "tray.3mf"
        );
    }

    #[test]
    fn renaming_parent_moves_its_split_parts_without_overwriting() {
        let t = Temp::new();
        t.put("bar.stl", b"parent");
        let part = t.put("splits/bar/manifold/part.stl", b"part");
        t.put("splits/taken/other.stl", b"other");

        assert!(rename_with_splits(&t.0, "bar.stl", "taken").is_err());
        assert!(part.exists());
        assert_eq!(fs::read(t.0.join("print-lab/bar.stl")).unwrap(), b"parent");

        let renamed = rename_with_splits(&t.0, "bar.stl", "beam").unwrap();
        assert_eq!(renamed.model.name, "beam.stl");
        assert_eq!(
            renamed.moved_splits,
            Some(["splits/bar".to_string(), "splits/beam".to_string()])
        );
        assert!(!part.exists());
        let listed = list_models(&t.0).unwrap();
        let moved = listed
            .iter()
            .find(|m| m.name == "splits/beam/manifold/part.stl")
            .unwrap();
        assert_eq!(moved.split_of.as_deref(), Some("beam"));
        assert_eq!(
            fs::read(t.0.join("print-lab/splits/beam/manifold/part.stl")).unwrap(),
            b"part"
        );
    }

    #[test]
    fn rename_and_delete_reject_traversal_and_delete_requires_confirmation() {
        let t = Temp::new();
        let model = t.put("part.stl", b"keep");
        let other = t.put("other/file.stl", b"other");
        let outside = t.0.join("outside.stl");
        fs::write(&outside, b"outside").unwrap();

        for bad in [
            "",
            "../outside.stl",
            "splits/../part.stl",
            "splits/bar/../../../outside.stl",
            "/outside.stl",
            "..\\outside.stl",
            "C:\\outside.stl",
            "./part.stl",
            "splits//bar/part.stl",
            "other/file.stl",
        ] {
            assert!(rename_model(&t.0, bad, "new.stl").is_err(), "{bad}");
            assert!(delete_model(&t.0, bad, true).is_err(), "{bad}");
        }
        for bad in [
            "",
            "..",
            "../outside",
            "../outside.stl",
            "splits/new.stl",
            "..\\outside.stl",
            "C:outside.stl",
            "CON.stl",
            "bad\n.stl",
        ] {
            assert!(rename_model(&t.0, "part.stl", bad).is_err(), "{bad}");
        }
        assert!(delete_model(&t.0, "part.stl", false).is_err());
        assert_eq!(fs::read(&model).unwrap(), b"keep");
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
        assert_eq!(fs::read(&other).unwrap(), b"other");

        let part = t.put("splits/part/piece.stl", b"piece");
        delete_model(&t.0, "part.stl", true).unwrap();
        assert!(!model.exists());
        assert_eq!(fs::read(&part).unwrap(), b"piece");
        delete_model(&t.0, "splits/part/piece.stl", true).unwrap();
        assert!(!part.exists());
        assert!(list_models(&t.0).unwrap().is_empty());

        let mut recovered: Vec<Vec<u8>> = fs::read_dir(t.0.join(TRASH_DIR))
            .unwrap()
            .map(|entry| {
                let folder = entry.unwrap().path();
                fs::read(folder.join("part.stl"))
                    .or_else(|_| fs::read(folder.join("splits/part/piece.stl")))
                    .unwrap()
            })
            .collect();
        recovered.sort();
        assert_eq!(recovered, vec![b"keep".to_vec(), b"piece".to_vec()]);
    }

    #[test]
    fn dropped_imports_keep_existing_files_and_validate_input() {
        let t = Temp::new();
        t.put("part.stl", b"original");
        let first = import_dropped(&t.0, "part.stl", b"new").unwrap();
        assert_eq!(first.name, "part (2).stl");
        assert_eq!(first.size, Some(3));
        assert_eq!(
            fs::read(t.0.join("print-lab/part.stl")).unwrap(),
            b"original"
        );
        assert_eq!(
            fs::read(t.0.join("print-lab/part (2).stl")).unwrap(),
            b"new"
        );
        assert!(import_dropped(&t.0, "../escape.stl", b"x").is_err());
        assert!(import_dropped(&t.0, "notes.txt", b"x").is_err());
        assert!(!t.0.join("escape.stl").exists());
        assert_eq!(list_models(&t.0).unwrap().len(), 2);
    }

    #[test]
    fn a_dropped_file_arrives_as_raw_bytes_with_its_name_in_a_header() {
        let mut headers = HeaderMap::new();
        let raw = InvokeBody::Raw(vec![0, 1, 2, 255]);
        assert!(dropped_file(&raw, &headers).is_err());
        headers.insert(NAME_HEADER, "gr%C3%BCn%20%26%20part.stl".parse().unwrap());
        let expected = ("grün & part.stl".to_string(), vec![0, 1, 2, 255]);
        assert_eq!(dropped_file(&raw, &headers).unwrap(), expected);
        // What a webview without Tauri's own protocol sends.
        let list = InvokeBody::Json(serde_json::json!([0, 1, 2, 255]));
        assert_eq!(dropped_file(&list, &headers).unwrap(), expected);
        let bad = InvokeBody::Json(serde_json::json!("AAEC"));
        assert!(dropped_file(&bad, &headers).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn split_links_are_not_indexed_or_changed() {
        let t = Temp::new();
        let outside = t.0.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.stl"), b"outside").unwrap();
        fs::create_dir_all(t.0.join("print-lab/splits/bar")).unwrap();
        std::os::unix::fs::symlink(&outside, t.0.join("print-lab/splits/linked")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("secret.stl"),
            t.0.join("print-lab/splits/bar/link.stl"),
        )
        .unwrap();
        assert!(list_models(&t.0).unwrap().is_empty());
        for name in ["splits/linked/secret.stl", "splits/bar/link.stl"] {
            assert!(rename_model(&t.0, name, "new.stl").is_err());
            assert!(delete_model(&t.0, name, true).is_err());
        }
        assert_eq!(fs::read(outside.join("secret.stl")).unwrap(), b"outside");
    }
}
