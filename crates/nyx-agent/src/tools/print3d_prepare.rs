//! Print Lab preparation tools. Tier 0 reads; tier 1 writes new copies.
//! Nothing here talks to a printer. Physical actions are tier 2 and stay in
//! the parent module behind the person's tap.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use nyx_core::creality::ToolNeed;
use nyx_core::print3d::engines::{self, detect::Host, EngineId};
use nyx_core::print3d::estimates::PlateEstimate;
use nyx_core::print3d::pipeline::{self, JobModel, SettingRepair, SliceJob};
use nyx_core::print3d::plate::{PlateMatrix, Scratch};
use nyx_core::print3d::{
    mesh_worker, safety, session, MeshWorkerClient, ProfileRegistry, ResolvedProfiles,
    SliceProgress, SliceRequest, WorkerLaunch,
};
use serde::Serialize;
use serde_json::{json, Value};

use super::schema;
use crate::tools::{ToolCtx, ToolOutput};

pub const MODELS: &str = "print_lab_models";
pub const INSPECT: &str = "print3d_inspect";
pub const REPAIR: &str = "print3d_repair";
pub const PROFILES: &str = "print3d_profiles";
pub const SLICE: &str = "print3d_slice";

const TIMEOUT: Duration = Duration::from_secs(120);
const MAX_FILE: u64 = 1024 * 1024 * 1024;

/// A new file a preparation tool saved in the Print Lab library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputWritten {
    pub tool: String,
    pub source: String,
    pub name: String,
    pub prediction_s: Option<u64>,
}

type Observer = Arc<dyn Fn(&OutputWritten) + Send + Sync>;
type SlicerInstaller =
    Arc<dyn Fn(&Path, EngineId, &dyn Fn() -> bool) -> Result<(), String> + Send + Sync>;

static OBSERVER: Mutex<Option<Observer>> = Mutex::new(None);
static INSTALLER: Mutex<Option<SlicerInstaller>> = Mutex::new(None);

#[cfg(test)]
thread_local! {
    static SCOPED_OBSERVER: std::cell::RefCell<Option<Observer>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) struct OutputObserverGuard {
    prev: Option<Observer>,
}

#[cfg(test)]
impl OutputObserverGuard {
    pub(super) fn set(observer: Observer) -> Self {
        let prev = SCOPED_OBSERVER.with(|slot| slot.borrow_mut().replace(observer));
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for OutputObserverGuard {
    fn drop(&mut self) {
        SCOPED_OBSERVER.with(|slot| *slot.borrow_mut() = self.prev.take());
    }
}

/// Registers the desktop's listener for files these tools save.
pub fn set_output_observer(observer: Observer) {
    *OBSERVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(observer);
}

/// Registers the desktop's installer for slicer engines.
pub fn set_slicer_installer(installer: SlicerInstaller) {
    *INSTALLER.lock().unwrap_or_else(|e| e.into_inner()) = Some(installer);
}

type Stamp = (u64, Option<SystemTime>);

/// The version of each file the desktop was last told of, so two tools that
/// run at once don't both announce it.
static TOLD: Mutex<BTreeMap<PathBuf, Stamp>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
pub(super) fn forget_told(root: &Path) {
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    told.retain(|path, _| !path.starts_with(root));
}

/// The library the desktop shows, also inside a helper's turn.
fn shown_library() -> PathBuf {
    library(&crate::perm::app_config_dir())
}

fn stamp(meta: &fs::Metadata) -> Stamp {
    (meta.len(), meta.modified().ok())
}

fn record_and_notify(root: &Path, event: &OutputWritten, observer_override: Option<&Observer>) {
    let path = root.join(&event.name);
    if let Ok(meta) = fs::metadata(&path) {
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        told.insert(path, stamp(&meta));
    }
    #[cfg(test)]
    {
        tests::record(event);
        let scoped = observer_override
            .cloned()
            .or_else(|| SCOPED_OBSERVER.with(|slot| slot.borrow().clone()));
        if let Some(observer) = scoped {
            observer(event);
        }
    }
    #[cfg(not(test))]
    let _ = observer_override;
    let observer = OBSERVER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(observer) = observer {
        observer(event);
    }
}

fn notify(root: &Path, event: &OutputWritten) {
    record_and_notify(root, event, None);
}

/// The sliced files in the library before a tool or a background task runs, to
/// tell the desktop about one it writes there: a script, a slicer, a download.
/// It keeps its folder, because a task ends on another thread.
pub(crate) struct SlicedFiles {
    state: Option<(PathBuf, BTreeMap<String, Stamp>)>,
    #[cfg(test)]
    observer: Option<Observer>,
}

impl SlicedFiles {
    pub(crate) fn before(tool: &str) -> Self {
        // These say what they saved themselves.
        let state = (!matches!(tool, REPAIR | SLICE)).then(|| {
            let root = shown_library();
            let files = Self::list(&root);
            (root, files)
        });
        Self {
            state,
            #[cfg(test)]
            observer: SCOPED_OBSERVER.with(|slot| slot.borrow().clone()),
        }
    }

    fn list(root: &Path) -> BTreeMap<String, Stamp> {
        let entries = fs::read_dir(root).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let lower = name.to_ascii_lowercase();
                if !lower.ends_with(".gcode") && !lower.ends_with(".gcode.3mf") {
                    return None;
                }
                let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
                Some((name, stamp(&meta)))
            })
            .collect()
    }

    pub(crate) fn announce(self, tool: &str) {
        let Some((root, before)) = self.state else {
            return;
        };
        #[cfg(test)]
        let scoped = self.observer.as_ref();
        #[cfg(not(test))]
        let scoped: Option<&Observer> = None;
        for (name, seen) in Self::list(&root) {
            let told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
            let known = told.get(&root.join(&name)) == Some(&seen);
            drop(told);
            if !known && before.get(&name) != Some(&seen) {
                record_and_notify(
                    &root,
                    &OutputWritten {
                        tool: tool.into(),
                        source: name.clone(),
                        name,
                        prediction_s: None,
                    },
                    scoped,
                );
            }
        }
    }
}

/// 0 reads, 1 writes copies, 2 acts on a printer and needs the person's tap.
pub fn tier(name: &str) -> Option<u8> {
    match name {
        MODELS
        | INSPECT
        | PROFILES
        | super::PRINTERS
        | super::STATUS
        | super::PREFLIGHT
        | super::ledger::READ
        | super::ledger::HISTORY => Some(0),
        REPAIR | SLICE | super::ledger::WRITE | super::tune::TUNE => Some(1),
        other if super::PHYSICAL.contains(&other) => Some(2),
        _ => None,
    }
}

fn format_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    ["stl", "3mf", "obj", "glb"]
        .into_iter()
        .find(|allowed| *allowed == ext)
}

fn library(config: &Path) -> PathBuf {
    config.join("print-lab")
}

fn check_root(root: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(true),
        Ok(_) => Err("The Print Lab models folder isn't allowed.".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("The Print Lab models folder can't be read: {e}")),
    }
}

#[derive(Debug, Clone, Serialize)]
struct Model {
    name: String,
    format: &'static str,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    split_of: Option<String>,
}

fn list(config: &Path) -> Result<Vec<Model>, String> {
    let root = library(config);
    if !check_root(&root)? {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let mut pending = vec![(root.clone(), String::new())];
    let splits = root.join("splits");
    match fs::symlink_metadata(&splits) {
        Ok(meta) if meta.is_dir() => pending.push((splits, "splits".into())),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(format!("The Print Lab splits folder can't be read: {e}")),
    }
    while let Some((dir, relative)) = pending.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("The Print Lab models folder can't be read: {e}")),
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                continue;
            };
            let name = if relative.is_empty() {
                file_name.to_string()
            } else {
                format!("{relative}/{file_name}")
            };
            if kind.is_dir() && !relative.is_empty() {
                // Intermediate cuts that older splits left behind.
                if file_name == "_work" && relative != "splits" {
                    continue;
                }
                pending.push((entry.path(), name));
            } else if kind.is_file() && relative != "splits" {
                if let Some(format) = format_of(&entry.path()) {
                    let size = entry.metadata().map_err(|e| e.to_string())?.len();
                    let split_of = (!relative.is_empty())
                        .then(|| name.split('/').nth(1).unwrap_or_default().to_string());
                    files.push(Model {
                        name,
                        format,
                        size,
                        split_of,
                    });
                }
            }
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

/// A library identifier, never a path outside Print Lab and never a link.
pub(super) fn resolve_model(config: &Path, raw: &str) -> Result<(String, PathBuf), String> {
    let root = library(config);
    let bad = || {
        format!(
            "{raw:?} isn't a Print Lab model name. Use a name from {MODELS}, such as part.stl or splits/part/part_1.stl."
        )
    };
    let mut name = raw.to_string();
    if Path::new(raw).is_absolute() {
        let relative = Path::new(raw).strip_prefix(&root).map_err(|_| bad())?;
        let parts: Option<Vec<&str>> = relative
            .components()
            .map(|c| match c {
                Component::Normal(p) => p.to_str(),
                _ => None,
            })
            .collect();
        name = parts.ok_or_else(bad)?.join("/");
    } else if let Some(rest) = raw.strip_prefix("print-lab/") {
        name = rest.to_string();
    }
    let parts: Vec<&str> = name.split('/').collect();
    if name.trim() != name
        || name.contains(['\\', '\0', ':'])
        || parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == "..")
        || Path::new(&name)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        || (parts.len() > 1 && (parts[0] != "splits" || parts.len() < 3))
    {
        return Err(bad());
    }
    if format_of(Path::new(&name)).is_none() {
        return Err("Print Lab opens STL, 3MF, OBJ and GLB files.".into());
    }
    if !check_root(&root)? {
        return Err(format!(
            "{name} isn't in Print Lab. List models with {MODELS}."
        ));
    }
    let mut path = root;
    for (i, part) in parts.iter().enumerate() {
        path.push(part);
        let meta = fs::symlink_metadata(&path).map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                format!("{name} isn't in Print Lab. List models with {MODELS}.")
            } else {
                format!("Couldn't read {name}: {e}")
            }
        })?;
        let last = i + 1 == parts.len();
        if meta.file_type().is_symlink() || (last && !meta.is_file()) || (!last && !meta.is_dir()) {
            return Err(bad());
        }
        if last && meta.len() > MAX_FILE {
            return Err(format!("{name} is larger than 1 GiB."));
        }
    }
    Ok((name, path))
}

fn allowed_args(name: &str) -> &'static [&'static str] {
    match name {
        MODELS => &["filter", "offset"],
        INSPECT => &["model", "machine", "overhang_deg"],
        REPAIR => &["model", "machine", "format"],
        PROFILES => &["machine", "process", "filaments", "filter", "list_machines"],
        SLICE => &[
            "model",
            "additional_models",
            "model_filaments",
            "machine",
            "process",
            "filaments",
            "plate",
            "arrange",
            "orient",
        ],
        _ => &[],
    }
}

fn validate(name: &str, args: &Value) -> Result<(), String> {
    let object = args
        .as_object()
        .ok_or_else(|| "arguments must be a JSON object".to_string())?;
    let allowed = allowed_args(name);
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!(
                "{name} doesn't take `{key}`. It only prepares files and can't heat, move, start or cancel a print."
            ));
        }
    }
    Ok(())
}

fn text<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s)),
        Some(_) => Err(format!("{key} must be a non-empty string.")),
    }
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    text(args, key)?.ok_or_else(|| format!("{key} is required."))
}

fn flag(args: &Value, key: &str) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("{key} must be true or false.")),
    }
}

fn string_list<'a>(args: &'a Value, key: &str) -> Result<Vec<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() <= 16 => items
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| format!("{key} must be a list of names."))
            })
            .collect(),
        Some(_) => Err(format!("{key} must be a list of at most 16 names.")),
    }
}

fn whole(args: &Value, key: &str) -> Result<u64, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(0),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| format!("{key} must be a whole number, 0 or more.")),
    }
}

/// Exact machine name, or a printer model whose 0.4 mm nozzle is preferred.
/// Without one, the printer on the Slicer tab.
fn machine_name(config: &Path, profiles: &ProfileRegistry, args: &Value) -> Result<String, String> {
    let Some(wanted) = text(args, "machine")? else {
        return Ok(session::machine_in_use(config, profiles));
    };
    if let Some(found) = profiles.machines().find(|m| *m == wanted) {
        return Ok(found.into());
    }
    if let Some(found) = profiles.machines().find(|m| m.eq_ignore_ascii_case(wanted)) {
        return Ok(found.into());
    }
    let model = profiles.models().find(|m| {
        m.eq_ignore_ascii_case(wanted) || m.eq_ignore_ascii_case(&format!("Creality {wanted}"))
    });
    if let Some(model) = model {
        let variants: Vec<&str> = profiles.machine_variants(model).collect();
        if let Some(found) = variants
            .iter()
            .find(|v| v.ends_with(" 0.4 nozzle"))
            .or_else(|| variants.first())
        {
            return Ok((*found).into());
        }
    }
    Err(format!(
        "Unknown printer or nozzle: {wanted}. Call {PROFILES} with list_machines."
    ))
}

/// The build volume of the printer the call names, or of the one in use.
fn volume(config: &Path, args: &Value) -> Result<[f64; 3], String> {
    let profiles = ProfileRegistry::load(config)?;
    let machine = machine_name(config, &profiles, args)?;
    profiles
        .build_volume(&machine)
        .map(|v| v.size)
        .ok_or_else(|| format!("No build volume is known for {machine}."))
}

struct Selection {
    machine: String,
    resolved: ResolvedProfiles,
}

fn select(config: &Path, profiles: &ProfileRegistry, args: &Value) -> Result<Selection, String> {
    let machine = machine_name(config, profiles, args)?;
    let (process, filament) = profiles.starting_presets(&machine);
    let process = text(args, "process")?.or(process);
    let mut filaments = string_list(args, "filaments")?;
    if filaments.is_empty() {
        filaments.extend(filament);
    }
    let mut resolved = profiles.resolve(&machine, process, &filaments)?;
    safety::correct_presets(&mut resolved);
    Ok(Selection { machine, resolved })
}

fn stopped(ctx: &ToolCtx<'_>) -> Result<(), String> {
    check_stop(ctx.stop)
}

fn check_stop(stop: &dyn Fn() -> bool) -> Result<(), String> {
    if stop() {
        Err("Stopped. Nothing was saved.".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    static TEST_WORKER: std::cell::RefCell<Option<WorkerLaunch>> =
        const { std::cell::RefCell::new(None) };
}

fn worker(
    stop: &dyn Fn() -> bool,
    config: &Path,
    install: bool,
) -> Result<MeshWorkerClient, String> {
    #[cfg(test)]
    let forced = TEST_WORKER.with(|slot| slot.borrow().clone());
    #[cfg(not(test))]
    let forced: Option<WorkerLaunch> = None;
    let launch = match forced.or_else(|| mesh_worker::launch_without_download(config)) {
        Some(launch) => launch,
        None if install => {
            static INSTALL: Mutex<()> = Mutex::new(());
            let _guard = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
            let fetch = crate::tools::cad::worker_fetch(config);
            mesh_worker::ensure_installed(config, &fetch, &mut |_| {})?;
            check_stop(stop)?;
            mesh_worker::launch_without_download(config)
                .ok_or_else(|| mesh_worker::MISSING.to_string())?
        }
        None => {
            return Err(format!(
                "{}. Inspection only reads, so it doesn't install anything. Install the mesh repair tool in Print Lab, or use {REPAIR} to install it and repair a copy.",
                mesh_worker::MISSING
            ))
        }
    };
    MeshWorkerClient::spawn(&launch, Duration::from_secs(30)).map_err(|e| e.to_string())
}

/// A private folder inside the library, so publishing a finished file is a
/// same-filesystem operation. Hidden folders are not listed as models.
struct Staging(PathBuf);

impl Staging {
    fn new(config: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = library(config);
        if !check_root(&root)? {
            return Err("The Print Lab models folder doesn't exist.".into());
        }
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(
                ".prepare-{}-{}-{n}",
                std::process::id(),
                nyx_core::now_ms()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Couldn't create a working folder: {e}")),
            }
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn snapshot(source: &Path, dir: &Path, index: usize) -> Result<PathBuf, String> {
    let dir = dir.join(format!("input-{index}"));
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let ext = format_of(source).ok_or("Unsupported model format.")?;
    let copy = dir.join(format!("model.{ext}"));
    fs::copy(source, &copy).map_err(|e| format!("Couldn't copy the model: {e}"))?;
    Ok(copy)
}

fn stem(name: &str) -> String {
    let path = Path::new(name);
    let mut stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model")
        .to_string();
    if stem.to_ascii_lowercase().ends_with(".gcode") {
        stem.truncate(stem.len() - ".gcode".len());
    }
    let mut out = String::new();
    for c in stem.chars() {
        let c = if c.is_control()
            || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            '_'
        } else {
            c
        };
        if out.len() + c.len_utf8() > 100 {
            break;
        }
        out.push(c);
    }
    let out = out.trim().trim_start_matches('.').to_string();
    if out.is_empty() {
        "model".into()
    } else {
        out
    }
}

/// Publish a finished file under a new top-level name. Never replaces a file.
fn publish(
    stop: &dyn Fn() -> bool,
    config: &Path,
    staged: &Path,
    source: &str,
    suffix: &str,
    extension: &str,
) -> Result<String, String> {
    check_stop(stop)?;
    let meta = fs::symlink_metadata(staged)
        .map_err(|_| "The tool didn't write an output file. Nothing was saved.".to_string())?;
    if !meta.is_file() || meta.len() == 0 {
        return Err("The tool wrote an invalid output file. Nothing was saved.".into());
    }
    let root = library(config);
    if !check_root(&root)? {
        return Err("The Print Lab models folder doesn't exist.".into());
    }
    let base = format!("{}-{suffix}", stem(source));
    for n in 1..=10_000 {
        let name = if n == 1 {
            format!("{base}.{extension}")
        } else {
            format!("{base}-{n}.{extension}")
        };
        let dest = root.join(&name);
        match fs::hard_link(staged, &dest) {
            Ok(()) => return Ok(name),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => {
                // Filesystems without hard links, such as FAT.
                let mut input = fs::File::open(staged).map_err(|e| e.to_string())?;
                match OpenOptions::new().write(true).create_new(true).open(&dest) {
                    Ok(mut output) => {
                        if let Err(e) =
                            std::io::copy(&mut input, &mut output).and_then(|_| output.sync_all())
                        {
                            drop(output);
                            let _ = fs::remove_file(&dest);
                            return Err(format!("Couldn't save {name}: {e}"));
                        }
                        return Ok(name);
                    }
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(format!("Couldn't save {name}: {e}")),
                }
            }
        }
    }
    Err("Too many copies have that name. Rename some of them in Print Lab.".into())
}

fn models(config: &Path, args: &Value) -> Result<Value, String> {
    let filter = text(args, "filter")?.unwrap_or("").to_lowercase();
    let offset = usize::try_from(whole(args, "offset")?).unwrap_or(usize::MAX);
    let all: Vec<Model> = list(config)?
        .into_iter()
        .filter(|m| filter.is_empty() || m.name.to_lowercase().contains(&filter))
        .collect();
    let mut page = Vec::new();
    let mut chars = 0;
    for model in all.iter().skip(offset).take(100) {
        chars += model.name.len() + 100;
        if chars > 14_000 && !page.is_empty() {
            break;
        }
        page.push(model.clone());
    }
    let next = offset.saturating_add(page.len());
    Ok(json!({
        "total": all.len(),
        "models": page,
        "next_offset": (next < all.len()).then_some(next),
    }))
}

fn inspect(ctx: &ToolCtx<'_>, config: &Path, args: &Value) -> Result<Value, String> {
    let name = required(args, "model")?;
    let overhang = match args.get("overhang_deg") {
        None | Some(Value::Null) => 45.0,
        Some(v) => v
            .as_f64()
            .filter(|d| d.is_finite() && (0.0..=90.0).contains(d))
            .ok_or("overhang_deg must be between 0 and 90.")?,
    };
    let build = volume(config, args)?;
    inspect_library_model(config, name, build, overhang, ctx.stop)
}

/// Local Print Lab and agent inspection share the same confined, read-only path.
pub fn inspect_library_model(
    config: &Path,
    model: &str,
    build: [f64; 3],
    overhang: f64,
    stop: &dyn Fn() -> bool,
) -> Result<Value, String> {
    validate_build_volume(build)?;
    check_stop(stop)?;
    let (name, path) = resolve_model(config, model)?;
    let scratch = Scratch::new()?;
    let input = snapshot(&path, &scratch.0, 0)?;
    check_stop(stop)?;
    let mut client = worker(stop, config, false)?;
    let result = (|| {
        let metrics = client
            .inspect(&input, build, overhang, TIMEOUT, stop)
            .map_err(|e| e.to_string())?;
        let check = client
            .check(&input, build, overhang, TIMEOUT, stop)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "model": name,
            "build_volume_mm": build,
            "inspection": metrics,
            "ok": check.ok,
            "checks": check.checks,
        }))
    })();
    client.shutdown();
    result
}

fn repair(ctx: &ToolCtx<'_>, config: &Path, args: &Value) -> Result<Value, String> {
    let name = required(args, "model")?;
    let format = text(args, "format")?.unwrap_or("stl");
    if !matches!(format, "stl" | "3mf" | "obj") {
        return Err("format must be stl, 3mf or obj.".into());
    }
    let build = volume(config, args)?;
    let result = repair_library_model(config, name, build, format, ctx.stop, true, None)?;
    if let (Some(source), Some(saved)) = (result["source"].as_str(), result["saved"].as_str()) {
        notify(
            &library(config),
            &OutputWritten {
                tool: REPAIR.into(),
                source: source.into(),
                name: saved.into(),
                prediction_s: None,
            },
        );
    }
    Ok(result)
}

fn validate_build_volume(build: [f64; 3]) -> Result<(), String> {
    if build.iter().all(|d| d.is_finite() && *d > 0.0) {
        Ok(())
    } else {
        Err("Printer build volume must have three positive finite dimensions.".into())
    }
}

/// Repair a snapshot and publish a uniquely named, watertight copy. The caller
/// owns any install/progress UI; only the agent wrapper notifies its observer.
pub fn repair_library_model(
    config: &Path,
    model: &str,
    build: [f64; 3],
    format: &str,
    stop: &dyn Fn() -> bool,
    install: bool,
    max_output_bytes: Option<u64>,
) -> Result<Value, String> {
    validate_build_volume(build)?;
    if !matches!(format, "stl" | "3mf" | "obj") {
        return Err("format must be stl, 3mf or obj.".into());
    }
    let (name, path) = resolve_model(config, model)?;
    let staging = Staging::new(config)?;
    let input = snapshot(&path, &staging.0, 0)?;
    let output = staging.0.join(format!("repaired.{format}"));
    check_stop(stop)?;
    let mut client = worker(stop, config, install)?;
    let result = (|| {
        let before = client
            .inspect(&input, build, 45.0, TIMEOUT, stop)
            .map_err(|e| e.to_string())?;
        let after = client
            .repair_for_volume(&input, &output, build, TIMEOUT, stop)
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((before, after))
    })();
    client.shutdown();
    let (before, after) = result?;
    if !after.repaired || !after.is_watertight {
        return Err("The repaired mesh isn't watertight. Nothing was saved.".into());
    }
    if let Some(limit) = max_output_bytes {
        let bytes = fs::symlink_metadata(&output)
            .map_err(|_| "The tool didn't write an output file. Nothing was saved.")?
            .len();
        if bytes > limit {
            return Err("The repaired STL is too large for the viewport. Nothing was saved; the original is unchanged.".into());
        }
    }
    let saved = publish(stop, config, &output, &name, "repaired", format)?;
    let mut after = json!(after);
    after["output_path"] = json!(library(config).join(&saved));
    let mut out = json!({
        "source": name,
        "saved": saved,
        "output_path": library(config).join(&saved),
        "original_unchanged": true,
        "build_volume_mm": build,
        "before": before,
        "after": after,
    });
    if format_of(&path) == Some("3mf") {
        out["note"] = json!("Repair merges the mesh into one object and doesn't keep paint or separate parts. The original 3MF still has them.");
    }
    Ok(out)
}

fn profiles(config: &Path, args: &Value) -> Result<Value, String> {
    let catalog = ProfileRegistry::load(config)?;
    let filter = text(args, "filter")?.unwrap_or("").to_lowercase();
    let matches = |s: &&str| filter.is_empty() || s.to_lowercase().contains(&filter);
    if flag(args, "list_machines")?.unwrap_or(false) {
        let machines: Vec<&str> = catalog.machines().filter(matches).collect();
        return Ok(
            json!({ "machines": machines, "default_machine": session::machine_in_use(config, &catalog) }),
        );
    }
    let machine = machine_name(config, &catalog, args)?;
    let processes: Vec<&str> = catalog
        .compatible_processes(&machine)
        .filter(matches)
        .collect();
    let filaments: Vec<&str> = catalog
        .compatible_filaments(&machine)
        .filter(matches)
        .collect();
    let explicit = args.get("process").is_some_and(|v| !v.is_null())
        || args.get("filaments").is_some_and(|v| !v.is_null());
    let selected = match select(config, &catalog, args) {
        Ok(s) => s.resolved.summary(),
        Err(e) if explicit => return Err(e),
        Err(e) => json!({ "unavailable": e }),
    };
    let model = catalog
        .models()
        .find(|m| catalog.machine_variants(m).any(|v| v == machine))
        .unwrap_or_default();
    let variants: Vec<&str> = catalog.machine_variants(model).collect();
    let engine = engines::default_engine(config);
    let program = Host::current().and_then(|host| engines::resolve(config, &host, engine));
    Ok(json!({
        "machine": machine,
        "printer_model": model,
        "nozzle_variants": variants,
        "selected": selected,
        "processes": processes,
        "filaments": filaments,
        "slicer": engines::engine(engine).name,
        "slicer_installed": program.is_some(),
    }))
}

/// The engine chosen in Settings and its program, installed first when the
/// computer doesn't have it.
fn slicer_program(
    config: &Path,
    host: &Host,
    stop: &dyn Fn() -> bool,
) -> Result<(EngineId, PathBuf), String> {
    let id = engines::default_engine(config);
    let find = || engines::resolve(config, host, id).map(|found| (id, found.path));
    if let Some(why) = engines::unavailable(config, host, id) {
        return Err(why);
    }
    if let Some(found) = find() {
        return Ok(found);
    }
    let name = engines::engine(id).name;
    let installer = INSTALLER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or_else(|| {
            format!("{name} isn't installed. Install it under Slicer engines in Settings, then slice again.")
        })?;
    installer(config, id, stop)?;
    check_stop(stop)?;
    find().ok_or_else(|| format!("{name} still isn't installed. Nothing was sliced."))
}

/// One slice of saved library models.
pub struct LibrarySlice<'a> {
    pub engine: EngineId,
    /// The engine's program.
    pub program: &'a Path,
    /// Each model with the filament it prints with, from 1. `None` keeps what
    /// the file says, or the first filament.
    pub models: Vec<(&'a str, Option<usize>)>,
    /// Where each model stands on the bed, in the same order. Empty leaves
    /// placing to the slicer.
    pub transforms: Vec<PlateMatrix>,
    pub profiles: &'a ResolvedProfiles,
    /// `0` slices all plates; `1..` slices a single plate.
    pub plate: u32,
    /// `None` arranges, unless a single 3MF already has a placement.
    pub arrange: Option<bool>,
    pub orient: bool,
    pub timeout: Duration,
}

/// What a slice saved, and what the slicer expects printing it to take.
#[derive(Debug, Clone)]
pub struct SliceReport {
    /// The slicer's name.
    pub engine: &'static str,
    pub sources: Vec<String>,
    pub saved: String,
    /// The saved file, G-code inside.
    pub path: PathBuf,
    pub prediction_s: Option<f64>,
    pub total_grams: Option<f32>,
    /// What the filament costs, in the currency of the presets' prices.
    pub cost: Option<f64>,
    /// Totals per filament over all plates.
    pub filaments: Vec<FilamentTotal>,
    pub plates: Vec<PlateEstimate>,
    /// Slicer-compatibility adjustments applied to profiles or working 3MF copies.
    pub repairs: Vec<SettingRepair>,
    /// Inline summary of `repairs`, if any.
    pub repair_note: Option<String>,
}

/// Readable slice failure together with any raw slicer stdout/stderr.
#[derive(Debug, Clone)]
pub struct SliceProblem {
    pub message: String,
    pub details: Option<String>,
}

impl From<String> for SliceProblem {
    fn from(message: String) -> Self {
        Self {
            message,
            details: None,
        }
    }
}

impl From<&str> for SliceProblem {
    fn from(message: &str) -> Self {
        Self {
            message: message.into(),
            details: None,
        }
    }
}

/// One filament's use over all plates.
#[derive(Debug, Clone, Serialize)]
pub struct FilamentTotal {
    #[serde(flatten)]
    pub need: ToolNeed,
    pub length_mm: Option<f64>,
}

/// `None` when a part is unknown, or there are none.
fn total(parts: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    parts.reduce(|sum, next| Some(sum? + next?)).flatten()
}

fn filament_totals(plates: &[PlateEstimate]) -> Vec<FilamentTotal> {
    let mut totals: std::collections::BTreeMap<u8, FilamentTotal> = Default::default();
    for plate in plates {
        for need in &plate.filaments {
            let length_mm = plate.lengths_mm.get(&need.tool).copied();
            totals
                .entry(need.tool)
                .and_modify(|sum| {
                    sum.need.grams = sum.need.grams.zip(need.grams).map(|(a, b)| a + b);
                    sum.length_mm = sum.length_mm.zip(length_mm).map(|(a, b)| a + b);
                })
                .or_insert_with(|| FilamentTotal {
                    need: need.clone(),
                    length_mm,
                });
        }
    }
    totals.into_values().collect()
}

fn sources<'a>(
    config: &Path,
    models: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<(String, PathBuf)>, String> {
    let sources = models
        .into_iter()
        .map(|m| resolve_model(config, m))
        .collect::<Result<Vec<_>, _>>()?;
    for (name, path) in &sources {
        if format_of(path) == Some("glb") {
            return Err(format!(
                "{name} is a GLB file, which slicers don't take. Use {REPAIR} to save a copy as STL or 3MF first."
            ));
        }
    }
    Ok(sources)
}

/// Slice copies of library models and save the result as a new library file.
pub fn slice_library_models(
    config: &Path,
    slice: &LibrarySlice<'_>,
    stop: &dyn Fn() -> bool,
    on: &mut dyn FnMut(SliceProgress),
) -> Result<SliceReport, SliceProblem> {
    let _in_use = engines::keep_in_place(slice.engine);
    let engine = engines::engine(slice.engine).name;
    // An update may have replaced it since it was looked up.
    if !slice.program.is_file() {
        return Err(format!("{engine} just changed. Slice again.").into());
    }
    if !slice.transforms.is_empty() && slice.transforms.len() != slice.models.len() {
        return Err("Give each model on the plate its own place.".into());
    }
    let sources = sources(config, slice.models.iter().map(|(name, _)| *name))?;
    let source = &sources.first().ok_or("Pick a model to slice.")?.0;

    // The engine works on copies in the temporary folder: a library folder
    // name could hold a semicolon, which engines take for the next file.
    let scratch = Scratch::new()?;
    let staging = Staging::new(config)?;
    let mut models = Vec::new();
    for (i, ((_, path), (_, filament))) in sources.iter().zip(&slice.models).enumerate() {
        models.push(JobModel {
            path: snapshot(path, &scratch.0, i)?,
            filament: *filament,
            transform: slice.transforms.get(i).copied(),
        });
    }
    check_stop(stop)?;
    let job = SliceJob {
        models,
        profiles: slice.profiles,
        plate: slice.plate,
        arrange: slice.arrange,
        orient: slice.orient,
        timeout: slice.timeout,
    };
    let output = staging.0.join("sliced.gcode.3mf");
    let outcome = pipeline::slice_detailed(
        slice.engine,
        slice.program,
        &job,
        &scratch.0,
        &output,
        stop,
        on,
    )
    .map_err(|failure| SliceProblem {
        message: failure.readable(engine),
        details: failure.raw_output,
    })?;
    let plates = outcome.plates;
    let prediction_s = total(plates.iter().map(|p| p.prediction_s));
    let filaments = filament_totals(&plates);
    let grams = |f: &FilamentTotal| f.need.grams.map(f64::from);
    let saved = publish(stop, config, &output, source, "sliced", "gcode.3mf")?;
    notify(
        &library(config),
        &OutputWritten {
            tool: SLICE.into(),
            source: source.clone(),
            name: saved.clone(),
            prediction_s: prediction_s.map(|s| s.round() as u64),
        },
    );
    Ok(SliceReport {
        engine,
        sources: sources.into_iter().map(|(name, _)| name).collect(),
        path: library(config).join(&saved),
        saved,
        prediction_s,
        total_grams: total(filaments.iter().map(grams)).map(|g| g as f32),
        cost: total(plates.iter().map(|p| p.cost)),
        filaments,
        plates,
        repairs: outcome.repairs,
        repair_note: outcome.repair_note,
    })
}

/// A filament number for each model, or `None` for all when not given.
fn model_filaments(args: &Value, models: usize) -> Result<Vec<Option<usize>>, String> {
    let numbers = match args.get("model_filaments") {
        None | Some(Value::Null) => return Ok(vec![None; models]),
        Some(Value::Array(numbers)) if numbers.len() == models => numbers,
        Some(_) => {
            return Err(format!(
                "model_filaments must be a list with one filament number for each of the {models} models."
            ))
        }
    };
    numbers
        .iter()
        .map(|n| match n.as_u64().and_then(|n| usize::try_from(n).ok()) {
            Some(n) if n > 0 => Ok(Some(n)),
            _ => Err("Filament numbers in model_filaments start at 1.".into()),
        })
        .collect()
}

fn slice(ctx: &ToolCtx<'_>, config: &Path, args: &Value) -> Result<Value, String> {
    let mut models = vec![required(args, "model")?];
    models.extend(string_list(args, "additional_models")?);
    // Refuse a bad name or setting before a possible slicer download.
    sources(config, models.iter().copied())?;
    let filaments = model_filaments(args, models.len())?;
    let plate = u32::try_from(whole(args, "plate")?).map_err(|_| "plate is too large.")?;
    let arrange = flag(args, "arrange")?;
    let orient = flag(args, "orient")?.unwrap_or(false);
    let catalog = ProfileRegistry::load(config)?;
    // With no presets named, it is the setup on the Slicer tab that slices.
    let named = ["machine", "process", "filaments"]
        .iter()
        .any(|key| args.get(key).is_some_and(|v| !v.is_null()));
    let selection = if named {
        let selection = select(config, &catalog, args)?;
        let job = safety::Job {
            preset: &selection.resolved,
            profiles: &selection.resolved,
            filaments: &[],
            capabilities: &catalog.capabilities(&selection.machine)?,
            analysis: None,
        };
        safety::refuse(&job.check())?;
        selection
    } else {
        let (resolved, state) = session::with(config, |session, registry| session.ready(registry))?;
        Selection {
            machine: state.selection.machine,
            resolved,
        }
    };
    stopped(ctx)?;
    let host = Host::current().ok_or("Slicers run on a computer.")?;
    let (engine, program) = slicer_program(config, &host, ctx.stop)?;
    let job = LibrarySlice {
        engine,
        program: &program,
        models: models.into_iter().zip(filaments).collect(),
        transforms: Vec::new(),
        profiles: &selection.resolved,
        plate,
        arrange,
        orient,
        timeout: SliceRequest::default().timeout,
    };
    let report =
        slice_library_models(config, &job, ctx.stop, &mut |_| {}).map_err(
            |problem| match problem.details {
                Some(details) if !problem.message.contains(&details) => {
                    format!("{}\n\nDetails:\n{details}", problem.message)
                }
                _ => problem.message,
            },
        )?;
    let mut out = json!({
        "sources": report.sources,
        "output_path": report.path,
        "saved": report.saved,
        "original_unchanged": true,
        "slicer": report.engine,
        "machine": selection.machine,
        "profiles": selection.resolved.summary(),
        "prediction_s": report.prediction_s,
        "total_grams": report.total_grams,
        "cost": report.cost,
        "filaments": report.filaments,
        "plates": report.plates,
        "printing_started": false,
    });
    if let Some(note) = report.repair_note {
        out["repair_note"] = json!(note);
    }
    if !report.repairs.is_empty() {
        out["repairs"] = json!(report.repairs);
    }
    Ok(out)
}

pub fn run(ctx: &ToolCtx<'_>, name: &str, args: &Value) -> ToolOutput {
    let done = (|| {
        validate(name, args)?;
        stopped(ctx)?;
        match tier(name) {
            Some(0) => {}
            Some(1) => {
                if ctx
                    .session
                    .is_some_and(crate::tools::registry::session_is_readonly)
                {
                    return Err(crate::gate::readonly_refusal(name));
                }
            }
            _ => return Err(format!("unknown preparation tool `{name}`")),
        }
        let config = crate::perm::app_config_dir();
        let value = match name {
            MODELS => models(&config, args),
            INSPECT => inspect(ctx, &config, args),
            REPAIR => repair(ctx, &config, args),
            PROFILES => profiles(&config, args),
            SLICE => slice(ctx, &config, args),
            other => Err(format!("unknown preparation tool `{other}`")),
        }?;
        let body = serde_json::to_string(&value).map_err(|e| e.to_string())?;
        let body = format!("Tier {}: {body}", tier(name).unwrap_or(0));
        // File names and slicer messages come from files the person imported.
        Ok(if name == PROFILES {
            body
        } else {
            crate::tools::fence::fence_workspace(&body)
        })
    })();
    match done {
        Ok(text) => ToolOutput::ok(text),
        Err(why) => ToolOutput::err(why),
    }
}

fn model_arg() -> Value {
    json!({"type": "string", "description": "A model name from print_lab_models, such as part.stl or splits/part/part_1.stl."})
}

fn machine_arg() -> Value {
    json!({"type": "string", "description": "Printer and nozzle preset from print3d_profiles. Default: the printer on the Slicer tab."})
}

fn filaments_arg() -> Value {
    json!({"type": "array", "items": {"type": "string"}, "maxItems": 16, "description": "Compatible filament preset names, in filament order."})
}

pub fn models_schema() -> Value {
    schema(
        MODELS,
        "Tier 0, read-only. List the models in Print Lab, including split parts under splits/.",
        json!({
            "filter": {"type": "string", "description": "Only names containing this text."},
            "offset": {"type": "integer", "minimum": 0, "description": "Skip this many models; use next_offset from the previous page."}
        }),
        &[],
    )
}

pub fn inspect_schema() -> Value {
    schema(
        INSPECT,
        "Tier 0, read-only. Inspect a Print Lab model and check that it is watertight, fits the printer's build volume and whether it needs supports.",
        json!({
            "model": model_arg(),
            "machine": machine_arg(),
            "overhang_deg": {"type": "number", "minimum": 0, "maximum": 90, "description": "Overhang threshold in degrees. Default 45."}
        }),
        &["model"],
    )
}

pub fn repair_schema() -> Value {
    schema(
        REPAIR,
        "Tier 1. Repair a Print Lab model and save the result as a new copy in Print Lab. The original stays unchanged. Print Lab shows the new copy.",
        json!({
            "model": model_arg(),
            "machine": machine_arg(),
            "format": {"type": "string", "enum": ["stl", "3mf", "obj"], "description": "Format of the repaired copy. Default stl."}
        }),
        &["model"],
    )
}

pub fn profiles_schema() -> Value {
    schema(
        PROFILES,
        "Tier 0, read-only. List compatible printer, nozzle, process and filament presets, and check a selection.",
        json!({
            "machine": machine_arg(),
            "process": {"type": "string", "description": "A process preset to check."},
            "filaments": filaments_arg(),
            "filter": {"type": "string", "description": "Only presets containing this text, such as PLA or PETG."},
            "list_machines": {"type": "boolean", "description": "List all available printer and nozzle presets."}
        }),
        &[],
    )
}

pub fn slice_schema() -> Value {
    schema(
        SLICE,
        "Tier 1. Slice Print Lab models into a new .gcode.3mf copy with the slicer chosen in Settings (OrcaSlicer unless changed). Returns estimated time, layers per plate, filament grams and length per tool, filament cost in the presets' currency, and the saved path. The original stays unchanged. Without machine, process and filaments it uses the Slicer tab's setup with every setting changed there or with print3d_tune. This never uploads, starts or changes a print.",
        json!({
            "model": model_arg(),
            "additional_models": {"type": "array", "items": {"type": "string"}, "maxItems": 16, "description": "More Print Lab models to slice on the same plate."},
            "model_filaments": {"type": "array", "items": {"type": "integer", "minimum": 1}, "maxItems": 17, "description": "The filament each model prints with, as a number from 1 into `filaments`: first `model`, then `additional_models`. Default: the filament the file asks for, or the first."},
            "machine": machine_arg(),
            "process": {"type": "string", "description": "Compatible process preset. Default: the printer's 0.20 mm standard one."},
            "filaments": filaments_arg(),
            "plate": {"type": "integer", "minimum": 0, "description": "0 slices all plates (default); 1 or more slices one plate."},
            "arrange": {"type": "boolean", "description": "Arrange models on the bed. Default: keep the placement of a single 3MF, arrange other files."},
            "orient": {"type": "boolean", "description": "Automatically orient the models before slicing."}
        }),
        &["model"],
    )
}

#[cfg(test)]
#[path = "print3d_prepare_tests.rs"]
mod tests;
