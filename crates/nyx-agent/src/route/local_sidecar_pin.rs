//! Where the pinned local model stands on disk, and putting back model files
//! an older safety scan moved to quarantine.
//!
//! Every reader of the pin (the runtime, the chat's offline line, Settings'
//! choices and chip) goes through [`pin_state`], so they never disagree on
//! whether the pinned model is there.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use nyx_core::local_setup::{self, LocalModel};
use nyx_core::model_lifecycle::{self, Retired};
use nyx_core::{gguf_scan, local_discover};

/// What is wrong with one file of the pinned model, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileTrouble {
    Quarantined,
    WrongSize,
    Missing,
}

/// The pinned model's files as they stand on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinState {
    /// Nothing is pinned: Auto picks.
    Auto,
    /// Every file is where it belongs. Holds the file to load.
    Ready(PathBuf),
    /// Some of its files are on disk, but one is not as it should be.
    Broken {
        model: String,
        file: String,
        /// `(n, of)` when the file is shard `n` of a split model.
        shard: Option<(u32, u32)>,
        trouble: FileTrouble,
    },
    /// The pin names nothing on disk.
    Unresolved(String),
}

impl PinState {
    /// Why the pinned model can't load, for the chat and Settings.
    pub fn problem(&self) -> Option<String> {
        match self {
            PinState::Auto | PinState::Ready(_) => None,
            PinState::Unresolved(name) => Some(format!("the pinned model {name} isn't on disk")),
            PinState::Broken {
                model,
                file,
                shard,
                trouble,
            } => {
                let what = match shard {
                    Some((n, of)) => format!("shard {n} of {of} of {model}"),
                    None => format!("{model} ({file})"),
                };
                Some(match trouble {
                    FileTrouble::Quarantined => format!("{what} is in quarantine"),
                    FileTrouble::WrongSize => {
                        format!("{what} isn't the right size, so it's still downloading or damaged")
                    }
                    FileTrouble::Missing => format!("{what} is missing"),
                })
            }
        }
    }

    /// The pinned model's name, when the pin doesn't resolve.
    pub fn broken_name(&self) -> Option<&str> {
        match self {
            PinState::Auto | PinState::Ready(_) => None,
            PinState::Broken { model, .. } => Some(model),
            PinState::Unresolved(name) => Some(name),
        }
    }
}

/// One file a model needs: its path under the model's folder, its exact size
/// when the catalog gives one, and its shard number.
struct Want {
    rel: PathBuf,
    bytes: Option<u64>,
    shard: Option<(u32, u32)>,
}

/// The pinned model: its name, the files it needs and where to look.
struct Pin {
    name: String,
    wants: Vec<Want>,
    dirs: Vec<PathBuf>,
}

fn catalog_wants(m: &LocalModel) -> Vec<Want> {
    let of = u32::try_from(m.shards.len()).unwrap_or(u32::MAX);
    let mut out: Vec<Want> = if m.shards.is_empty() {
        vec![Want {
            rel: m.file.into(),
            bytes: None,
            shard: None,
        }]
    } else {
        m.shards
            .iter()
            .zip(1..)
            .map(|(s, n)| Want {
                rel: s.file.into(),
                bytes: Some(s.bytes),
                shard: Some((n, of)),
            })
            .collect()
    };
    out.extend(m.parts.iter().map(|p| Want {
        rel: p.file.into(),
        bytes: None,
        shard: None,
    }));
    out
}

fn file_wants(entry: &Path) -> Vec<Want> {
    let name = |p: &Path| PathBuf::from(p.file_name().unwrap_or_default());
    match nyx_core::gguf::split_shard_paths(entry) {
        Some(all) => {
            let of = u32::try_from(all.len()).unwrap_or(u32::MAX);
            all.iter()
                .zip(1..)
                .map(|(p, n)| Want {
                    rel: name(p),
                    bytes: None,
                    shard: Some((n, of)),
                })
                .collect()
        }
        None => vec![Want {
            rel: name(entry),
            bytes: None,
            shard: None,
        }],
    }
}

/// The models folders: downloads land here and so does quarantine.
fn model_roots(config_dir: &Path) -> Vec<PathBuf> {
    [
        super::user_models_dir_for(config_dir),
        Some(config_dir.join("models")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn push_parent(dirs: &mut Vec<PathBuf>, path: &Path) {
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty())
        && !dirs.iter().any(|x| x == d)
    {
        dirs.push(d.to_path_buf());
    }
}

/// Models a catalog update replaced or dropped that are still on disk and
/// waiting for [`model_lifecycle::run`].
pub(super) fn stand_ins(config_dir: &Path) -> Vec<(Retired, PathBuf)> {
    let mut all = model_lifecycle::stand_ins(config_dir, &model_roots(config_dir));
    all.retain(|(_, path)| !super::helper_gguf(path) && super::whole_split(path));
    all
}

/// The catalog row a stand-in is scored and listed as, while that row's own
/// files aren't here.
pub(super) fn successor_of(config_dir: &Path, e: &Retired) -> Option<&'static LocalModel> {
    let next = local_setup::model_by_id(e.replaced_by.as_deref()?)?;
    let here = model_roots(config_dir)
        .iter()
        .any(|d| nyx_core::model_download::complete(d, next));
    (next.is_chat() && !here).then_some(next)
}

/// The old files of the pinned model while its replacement is pending, or
/// while a dropped model stays pinned.
fn stand_in_pin(config_dir: &Path, bare: &str) -> Option<Pin> {
    let roots = model_roots(config_dir);
    let (e, path) = stand_ins(config_dir).into_iter().find(|(e, _)| {
        e.pinned_by(bare, &roots)
            || (e.replaced_by.as_deref() == Some(bare) && successor_of(config_dir, e).is_some())
    })?;
    let name = successor_of(config_dir, &e).map_or(e.name, |m| m.name.to_string());
    Some(Pin {
        name,
        wants: file_wants(&path),
        dirs: vec![path.parent()?.to_path_buf()],
    })
}

fn pin_of(config_dir: &Path) -> Option<Pin> {
    let raw = super::preferred_model(config_dir)?;
    let bare = raw
        .strip_prefix(super::super::local::LOCAL_PREFIX)
        .unwrap_or(raw.as_str());
    let pin = listed_pin(config_dir, bare);
    let roots = model_roots(config_dir);
    if matches!(state_of(&pin, &roots), PinState::Ready(_)) {
        return Some(pin);
    }
    Some(stand_in_pin(config_dir, bare).unwrap_or(pin))
}

fn listed_pin(config_dir: &Path, bare: &str) -> Pin {
    let path = Path::new(bare);
    let mut dirs = Vec::new();
    push_parent(&mut dirs, path);
    let named_dir = !dirs.is_empty();
    for d in model_roots(config_dir) {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    for own in super::own_entries(config_dir) {
        push_parent(&mut dirs, &own);
    }
    let catalog = local_setup::model_by_id(bare)
        .or_else(|| super::super::local_swap::catalog_for(path))
        .filter(|m| m.is_chat());
    if let Some(m) = catalog {
        return Pin {
            name: m.name.to_string(),
            wants: catalog_wants(m),
            dirs,
        };
    }
    let name = super::file_label(path);
    let gguf = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
        || local_discover::is_ollama_model(path)
        || (local_discover::ollama_blob_path(path) && !path.exists());
    if !gguf || super::helper_gguf(path) {
        return Pin {
            name,
            wants: Vec::new(),
            dirs: Vec::new(),
        };
    }
    if named_dir {
        dirs.truncate(1);
    }
    Pin {
        name,
        wants: file_wants(path),
        dirs,
    }
}

fn in_quarantine(dir: &Path, roots: &[PathBuf], rel: &Path) -> bool {
    let Some(name) = rel.file_name() else {
        return false;
    };
    std::iter::once(dir)
        .chain(roots.iter().map(PathBuf::as_path))
        .any(|d| d.join("quarantine").join(name).is_file())
}

fn trouble(dir: &Path, roots: &[PathBuf], want: &Want) -> Option<FileTrouble> {
    match fs::metadata(dir.join(&want.rel)) {
        Ok(md) if md.is_file() => match want.bytes {
            Some(b) if md.len() != b => Some(FileTrouble::WrongSize),
            _ => None,
        },
        _ if in_quarantine(dir, roots, &want.rel) => Some(FileTrouble::Quarantined),
        _ => Some(FileTrouble::Missing),
    }
}

fn state_of(pin: &Pin, roots: &[PathBuf]) -> PinState {
    // The folder holding most of the model's files is the one it lives in.
    let mut best: Option<(usize, Vec<Option<FileTrouble>>)> = None;
    for dir in &pin.dirs {
        let found: Vec<Option<FileTrouble>> =
            pin.wants.iter().map(|w| trouble(dir, roots, w)).collect();
        if !pin.wants.is_empty() && found.iter().all(Option::is_none) {
            return PinState::Ready(dir.join(&pin.wants[0].rel));
        }
        let there = found
            .iter()
            .filter(|t| !matches!(t, Some(FileTrouble::Missing)))
            .count();
        if there > 0 && best.as_ref().is_none_or(|(n, _)| there > *n) {
            best = Some((there, found));
        }
    }
    let worst = best.and_then(|(_, found)| {
        pin.wants
            .iter()
            .zip(found)
            .filter_map(|(w, t)| t.map(|t| (w, t)))
            .min_by_key(|(_, t)| *t)
    });
    let Some((want, trouble)) = worst else {
        return PinState::Unresolved(pin.name.clone());
    };
    PinState::Broken {
        model: pin.name.clone(),
        file: want
            .rel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        shard: want.shard,
        trouble,
    }
}

/// Where the Settings pin stands on disk.
pub fn pin_state(config_dir: &Path) -> PinState {
    match pin_of(config_dir) {
        Some(pin) => state_of(&pin, &model_roots(config_dir)),
        None => PinState::Auto,
    }
}

/// The pinned model's file to load. Its files that sit in quarantine and
/// pass today's scan go back first.
pub(super) fn ready_pin(config_dir: &Path) -> Option<PathBuf> {
    let pin = pin_of(config_dir)?;
    let roots = model_roots(config_dir);
    let mut state = state_of(&pin, &roots);
    if let PinState::Broken {
        trouble: FileTrouble::Quarantined,
        ..
    } = state
    {
        let names: Vec<&OsStr> = pin.wants.iter().filter_map(|w| w.rel.file_name()).collect();
        if !restore_where(config_dir, |n| names.contains(&n))
            .back
            .is_empty()
        {
            state = state_of(&pin, &roots);
        }
    }
    match state {
        PinState::Ready(p) => Some(p),
        _ => None,
    }
}

/// What a pass over the quarantine folders did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Restored {
    /// Files that pass today's scan, moved back where they belong.
    pub back: Vec<PathBuf>,
    /// Files that stay in quarantine, and why.
    pub kept: Vec<(PathBuf, String)>,
}

/// Re-scan every quarantined model file with today's scanner and move the
/// ones that pass back: an older scanner blocked files that are fine.
pub fn restore_quarantined(config_dir: &Path) -> Restored {
    let out = restore_where(config_dir, |_| true);
    if !out.back.is_empty() {
        super::clear_paths_cache();
    }
    out
}

fn restore_where(config_dir: &Path, wanted: impl Fn(&OsStr) -> bool) -> Restored {
    let roots = model_roots(config_dir);
    let own = super::own_entries(config_dir);
    let mut out = Restored::default();
    for root in &roots {
        let Ok(entries) = fs::read_dir(root.join("quarantine")) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
            })
            .collect();
        files.sort();
        for q in files {
            let Some(name) = q.file_name().filter(|n| wanted(n)).map(OsStr::to_os_string) else {
                continue;
            };
            match put_back(&q, &name, root, &roots, &own) {
                Ok(dest) => out.back.push(dest),
                Err(why) => out.kept.push((q, why)),
            }
        }
    }
    out
}

/// Files today's scan blocked, so an unchanged file isn't read again.
type ScanFailures = Mutex<Vec<(PathBuf, u64, Option<SystemTime>, String)>>;
static SCAN_FAILED: ScanFailures = Mutex::new(Vec::new());

fn scan(q: &Path) -> Result<(), String> {
    let md = fs::metadata(q).map_err(|e| e.to_string())?;
    let (len, at) = (md.len(), md.modified().ok());
    let mut failed = SCAN_FAILED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((.., why)) = failed
        .iter()
        .find(|(p, l, t, _)| p == q && *l == len && *t == at)
    {
        return Err(why.clone());
    }
    gguf_scan::scan_file(q).map_err(|raw| {
        let why = gguf_scan::friendly_scan_reason(&raw);
        failed.retain(|(p, ..)| p != q);
        failed.push((q.to_path_buf(), len, at, why.clone()));
        why
    })
}

fn put_back(
    q: &Path,
    name: &OsStr,
    root: &Path,
    roots: &[PathBuf],
    own: &[PathBuf],
) -> Result<PathBuf, String> {
    if super::helper_gguf(q) {
        return Err("It isn't a chat model file, so it stays in quarantine.".into());
    }
    scan(q)?;
    let dest = home_for(name, root, roots, own);
    if dest.exists() {
        return Err(format!(
            "It passes today's safety check, but {} is already there.",
            dest.display()
        ));
    }
    fs::rename(q, &dest)
        .map_err(|e| format!("It passes today's safety check but couldn't move back: {e}"))?;
    Ok(dest)
}

/// Where a quarantined file belongs: the added file it was, else the folder
/// that holds its other shards, else the models folder it was moved from.
fn home_for(name: &OsStr, root: &Path, roots: &[PathBuf], own: &[PathBuf]) -> PathBuf {
    if let Some(p) = own
        .iter()
        .find(|p| p.file_name() == Some(name) && !p.exists())
    {
        return p.clone();
    }
    let mut dirs = vec![root.to_path_buf()];
    let parents = own.iter().filter_map(|p| p.parent().map(Path::to_path_buf));
    for d in roots.iter().cloned().chain(parents) {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs.iter()
        .map(|d| d.join(name))
        .find(|p| {
            nyx_core::gguf::split_shard_paths(p)
                .is_some_and(|all| all.iter().any(|s| s != p && s.is_file()))
        })
        .unwrap_or_else(|| root.join(name))
}
