//! What happens on this PC when a catalog update changes or drops a model.
//!
//! **Replace.** A row that came back as a new revision, quantization, file or
//! id replaces the old one. When the old model is installed here, the new one
//! is downloaded into a staging folder next to it and checked (publisher
//! listing against the catalog pin, byte count, SHA-256). Only then does it
//! move in, the installed record follow it and the old files go, so a failed
//! download leaves the old model working. A model the user never installed is
//! never downloaded.
//!
//! **Clean up.** A row dropped without a successor is removed with everything
//! it left (files, shards, parts, partial downloads, cached speed and tuning
//! records, the installed record) once nothing uses it: not what Auto runs or
//! routes to, not pinned and not a loaded session. A pin follows the
//! successor. Files a user added themselves are
//! never in the list, so they are never touched.
//!
//! Adopting a catalog, or starting with a newer built-in one than last time
//! ([`note_catalog`]), only writes the list ([`record`]); [`run`] works it
//! through, every hour, so a download that failed or a model in use is tried
//! again later, also after a restart. Each result is a one-line notice.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::local_setup::{valid_rel_file, LocalModel, ModelKind};
use crate::model_download::{self as md, Control, Fetch, Outcome};

/// The list of models to replace or clean up, under the config folder.
pub const LEDGER_FILE: &str = "local/retired_models.json";
/// The last results, shown in the model library.
pub const NOTICES_FILE: &str = "local/model_notices.json";
/// The catalog this PC last saw, to compare with at the next start.
pub const SEEN_FILE: &str = "local/seen_catalog.json";
const STAGING: &str = ".replacing";
const VERIFIED: &str = ".verified";
const NOTICES_KEPT: usize = 20;

/// Which folder a model lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Folder {
    Models,
    Image,
    Voice,
    Other,
    Drafters,
}

impl Folder {
    pub fn of(kind: ModelKind) -> Self {
        match kind {
            ModelKind::Chat | ModelKind::Big | ModelKind::VisionProjector => Self::Models,
            ModelKind::Drafter => Self::Drafters,
            ModelKind::Image | ModelKind::ImageGuard => Self::Image,
            ModelKind::SpeechToText | ModelKind::TextToSpeech => Self::Voice,
            ModelKind::Embed | ModelKind::Rerank | ModelKind::Ocr | ModelKind::Guard => Self::Other,
        }
    }
}

/// Where models live on this PC: each models folder (the chosen one and the
/// default under the config folder) and the drafters folder.
#[derive(Debug, Clone)]
pub struct Dirs {
    pub models: Vec<PathBuf>,
    pub drafters: PathBuf,
}

impl Dirs {
    /// Every folder `folder` can be in.
    pub fn of(&self, folder: Folder) -> Vec<PathBuf> {
        match folder {
            Folder::Drafters => vec![self.drafters.clone()],
            Folder::Models => self.models.clone(),
            Folder::Image => self.models.iter().map(|d| d.join("image")).collect(),
            Folder::Voice => self.models.iter().map(|d| d.join("voice")).collect(),
            Folder::Other => self.models.iter().map(|d| d.join("other")).collect(),
        }
    }
}

/// One model the catalog no longer lists as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retired {
    pub id: String,
    pub name: String,
    pub folder: Folder,
    /// Every file it downloads, the main file or first shard first.
    pub files: Vec<String>,
    /// The row that took its place; none when it was dropped for good.
    #[serde(default)]
    pub replaced_by: Option<String>,
    /// A failed replacement was already reported once.
    #[serde(default)]
    pub told: bool,
}

/// What [`run`] needs from the app.
pub trait Env {
    fn fetch(&self) -> &dyn Fetch;
    /// The catalog row `id` that will be in use (the saved catalog's, not
    /// the older one this run started with).
    fn lookup(&self, id: &str) -> Option<&'static LocalModel>;
    /// Whether the catalog still lists `file` in `folder` for a live row.
    fn keeps(&self, folder: Folder, file: &str) -> bool;
    /// Whether any of these files is what Auto runs or routes to, or is
    /// loaded in a session.
    fn in_use(&self, files: &[PathBuf]) -> bool;
    /// Make room to swap these files: unload them. False while a request is
    /// still running on them.
    fn release(&self, files: &[PathBuf]) -> bool;
    /// Free space where `dir` is, in MB, when known.
    fn free_mb(&self, dir: &Path) -> Option<u64>;
    /// The verified installed runtime build, not the offered manifest.
    fn engine_build(&self) -> Option<u32> {
        None
    }
    /// Whether downloads are allowed now.
    fn online(&self) -> bool;
}

/// Whether a saved catalog is waiting for the next start. [`run`] should
/// wait too: this process still looks for the files of the catalog it
/// started with.
pub fn waits_for_restart(config_dir: &Path) -> bool {
    crate::catalog_update::saved_models(config_dir)
        .is_some_and(|saved| differs(crate::local_setup::local_models(), saved))
}

fn differs(running: &[LocalModel], saved: &[LocalModel]) -> bool {
    !retire(running, saved).is_empty() || !retire(saved, running).is_empty()
}

/// The rows that will be in use: the saved catalog's when one applies (it
/// takes over at the next start), else the running catalog's.
fn live_rows(config_dir: &Path) -> &'static [LocalModel] {
    crate::catalog_update::saved_models(config_dir).unwrap_or_else(crate::local_setup::local_models)
}

/// The live catalog row `id`, for [`Env::lookup`].
pub fn catalog_lookup(config_dir: &Path, id: &str) -> Option<&'static LocalModel> {
    live_rows(config_dir).iter().find(|m| m.id == id)
}

/// Whether a live catalog row still downloads `file` into `folder`, for
/// [`Env::keeps`].
pub fn catalog_keeps(config_dir: &Path, folder: Folder, file: &str) -> bool {
    live_rows(config_dir)
        .iter()
        .any(|m| Folder::of(m.kind) == folder && files_of(m).iter().any(|f| f == file))
}

pub fn files_of(m: &LocalModel) -> Vec<String> {
    let mut out: Vec<&str> = if m.shards.is_empty() {
        vec![m.file]
    } else {
        m.shards.iter().map(|s| s.file).collect()
    };
    out.extend(m.parts.iter().map(|p| p.file));
    out.into_iter()
        .filter(|f| valid_rel_file(f))
        .map(String::from)
        .collect()
}

fn signature(m: &LocalModel) -> String {
    let shards: Vec<_> = m.shards.iter().map(|s| (s.file, s.sha256)).collect();
    let parts: Vec<_> = m.parts.iter().map(|p| (p.file, p.remote_file)).collect();
    format!(
        "{}|{:?}|{}|{:?}|{}|{}|{shards:?}|{parts:?}",
        m.repo, m.revision, m.file, m.remote_file, m.sha256, m.quant
    )
}

/// What comparing two catalogs needs to know about one row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    id: String,
    name: String,
    kind: String,
    folder: Folder,
    repo: String,
    file: String,
    quant: String,
    files: Vec<String>,
    signature: String,
}

impl Seen {
    fn of(m: &LocalModel) -> Self {
        Self {
            id: m.id.into(),
            name: m.name.into(),
            kind: format!("{:?}", m.kind),
            folder: Folder::of(m.kind),
            repo: m.repo.into(),
            file: m.file.into(),
            quant: m.quant.into(),
            files: files_of(m),
            signature: signature(m),
        }
    }
}

fn seen_rows(rows: &[LocalModel]) -> Vec<Seen> {
    rows.iter().map(Seen::of).collect()
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct SeenCatalog {
    version: u32,
    rows: Vec<Seen>,
}

/// At start: list what changed since the catalog this PC last saw, so a
/// catalog that came with an app update replaces and cleans up too. The
/// first start only remembers. Going back to an older catalog (another
/// update channel, a rolled-back app) retires nothing.
pub fn note_catalog(config_dir: &Path, version: u32, rows: &[LocalModel]) {
    if rows.is_empty() {
        return;
    }
    let path = config_dir.join(SEEN_FILE);
    let before: SeenCatalog = read(&path);
    let now = SeenCatalog {
        version,
        rows: seen_rows(rows),
    };
    if before == now {
        return;
    }
    if !before.rows.is_empty() && version >= before.version {
        record(config_dir, retire_seen(&before.rows, &now.rows));
    }
    write(&path, &now);
}

/// [`adopt`](crate::catalog_update::adopt) listed the changes itself.
pub(crate) fn remember_catalog(config_dir: &Path, version: u32, rows: &[LocalModel]) {
    if !rows.is_empty() {
        let now = SeenCatalog {
            version,
            rows: seen_rows(rows),
        };
        write(&config_dir.join(SEEN_FILE), &now);
    }
}

/// The chat models on the list whose files are all still in one of `dirs`,
/// each with the file to load. They keep working until [`run`] is done with
/// them.
pub fn stand_ins(config_dir: &Path, dirs: &[PathBuf]) -> Vec<(Retired, PathBuf)> {
    pending(config_dir)
        .into_iter()
        .filter(|e| e.folder == Folder::Models)
        .filter(|e| {
            let id = e.replaced_by.as_deref().unwrap_or(&e.id);
            crate::local_setup::model_by_id(id).is_none_or(LocalModel::is_chat)
        })
        .filter(|e| e.files.iter().all(|f| valid_rel_file(f)))
        .filter_map(|e| {
            let first = e.files.first()?;
            let dir = dirs
                .iter()
                .find(|d| e.files.iter().all(|f| d.join(f).is_file()))?;
            let path = dir.join(first);
            Some((e, path))
        })
        .collect()
}

impl Seen {
    fn retired(&self, replaced_by: Option<&str>) -> Retired {
        let m = self;
        Retired {
            id: m.id.clone(),
            name: m.name.clone(),
            folder: m.folder,
            files: m.files.clone(),
            replaced_by: replaced_by.map(String::from),
            told: false,
        }
    }
}

impl Retired {
    #[cfg(test)]
    fn of(m: &LocalModel, replaced_by: Option<&str>) -> Self {
        Seen::of(m).retired(replaced_by)
    }

    /// Whether the pin `pin` (a catalog id, or a path or file name) names
    /// this model in one of `dirs`.
    pub fn pinned_by(&self, pin: &str, dirs: &[PathBuf]) -> bool {
        let pin = pin.trim();
        let bare = pin.strip_prefix("local:").unwrap_or(pin);
        if bare.is_empty() || self.folder != Folder::Models {
            return false;
        }
        if bare == self.id {
            return true;
        }
        let Some(first) = self.files.first() else {
            return false;
        };
        let path = Path::new(bare);
        if path.parent().is_some_and(|d| !d.as_os_str().is_empty()) {
            dirs.iter().any(|d| d.join(first) == path)
        } else {
            path.file_name() == Path::new(first).file_name()
        }
    }
}

/// The new row that takes over from the dropped `old`: a row not in the old
/// catalog, of the same kind, from the same repo, file or name. The same
/// quantization wins, then the same file.
fn successor<'a>(old: &Seen, new: &'a [Seen], old_ids: &BTreeSet<&str>) -> Option<&'a Seen> {
    // Catalog replacements can change both publisher and family. Keep the
    // installed predecessor until its exact successor has downloaded safely.
    if old.id == "qwen3-coder-30b-a3b-q4_k_m"
        && let Some(row) = new
            .iter()
            .find(|n| n.id == "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m" && n.kind == old.kind)
    {
        return Some(row);
    }
    let mut found: Vec<&Seen> = new
        .iter()
        .filter(|n| {
            !old_ids.contains(n.id.as_str())
                && n.kind == old.kind
                && (n.repo == old.repo || n.file == old.file || n.name == old.name)
        })
        .collect();
    found.sort_by_key(|n| (n.quant != old.quant, n.file != old.file));
    found.first().copied()
}

/// Every row of `old` that `new` changed or dropped.
pub fn retire(old: &[LocalModel], new: &[LocalModel]) -> Vec<Retired> {
    retire_seen(&seen_rows(old), &seen_rows(new))
}

fn retire_seen(old: &[Seen], new: &[Seen]) -> Vec<Retired> {
    let old_ids: BTreeSet<&str> = old.iter().map(|m| m.id.as_str()).collect();
    old.iter()
        .filter_map(|o| match new.iter().find(|n| n.id == o.id) {
            Some(n) if n.signature == o.signature => None,
            Some(n) => Some(o.retired(Some(&n.id))),
            None => Some(o.retired(successor(o, new, &old_ids).map(|n| n.id.as_str()))),
        })
        .collect()
}

fn read<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write<T: Serialize>(path: &Path, value: &T) {
    if let Ok(json) = serde_json::to_string_pretty(value) {
        let _ = crate::pulse_writer::write_atomic(path, &json);
    }
}

/// The models still to replace or clean up.
pub fn pending(config_dir: &Path) -> Vec<Retired> {
    read(&config_dir.join(LEDGER_FILE))
}

/// Follow multi-hop `replaced_by` chains inside `list` so intermediate retired
/// hops never strand entries. When `live` is given, only targets present in the
/// live catalog stay `Some`; missing targets or dead-end cycles resolve to
/// `None` so [`run`] falls back to clean-up.
fn resolve_chains(list: &mut [Retired], live: Option<&dyn Fn(&str) -> bool>) {
    let by_id: BTreeMap<String, Option<String>> = list
        .iter()
        .map(|e| (e.id.clone(), e.replaced_by.clone()))
        .collect();
    for e in list.iter_mut() {
        let Some(mut cur) = e.replaced_by.clone() else {
            continue;
        };
        let mut visited = BTreeSet::new();
        visited.insert(e.id.clone());
        let resolved = loop {
            if live.is_some_and(|is_live| is_live(&cur)) {
                break Some(cur);
            }
            match by_id.get(&cur) {
                Some(Some(next)) if next == &cur => {
                    break live.is_none().then_some(cur);
                }
                Some(Some(next)) => {
                    if !visited.insert(next.clone()) {
                        break None;
                    }
                    cur = next.clone();
                }
                Some(None) => break None,
                None => break live.is_none().then_some(cur),
            }
        };
        if resolved != e.replaced_by {
            e.replaced_by = resolved;
            e.told = false;
        }
    }
}

/// Add `entries` to the list; a model already on it is updated.
pub fn record(config_dir: &Path, entries: Vec<Retired>) {
    if entries.is_empty() {
        return;
    }
    let mut all = pending(config_dir);
    for e in entries {
        match all.iter_mut().find(|x| x.id == e.id) {
            Some(x) => *x = e,
            None => all.push(e),
        }
    }
    resolve_chains(&mut all, None);
    write(&config_dir.join(LEDGER_FILE), &all);
}

#[derive(Debug, Serialize, Deserialize)]
struct Notice {
    at_ms: u64,
    text: String,
}

fn push_notices(config_dir: &Path, now_ms: u64, texts: &[String]) {
    if texts.is_empty() {
        return;
    }
    let path = config_dir.join(NOTICES_FILE);
    let mut all: Vec<Notice> = read(&path);
    all.extend(texts.iter().map(|t| Notice {
        at_ms: now_ms,
        text: t.clone(),
    }));
    let skip = all.len().saturating_sub(NOTICES_KEPT);
    all.drain(..skip);
    write(&path, &all);
}

/// Notices from the last `within_ms`, newest first, at most `max`.
pub fn recent_notices(config_dir: &Path, now_ms: u64, within_ms: u64, max: usize) -> Vec<String> {
    let all: Vec<Notice> = read(&config_dir.join(NOTICES_FILE));
    all.into_iter()
        .rev()
        .filter(|n| now_ms.saturating_sub(n.at_ms) <= within_ms)
        .take(max)
        .map(|n| n.text)
        .collect()
}

/// The paths the user registered as their own models.
fn own_paths(config_dir: &Path) -> BTreeSet<PathBuf> {
    let v: serde_json::Value = read(&config_dir.join("local_ai.json"));
    v.get("ownFiles")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|p| p.as_str())
                .map(|p| PathBuf::from(p.trim()))
                .collect()
        })
        .unwrap_or_default()
}

/// The model pinned in Settings, as written there.
fn pinned(config_dir: &Path) -> Option<String> {
    let v = read_object(&config_dir.join("local_ai.json"))?;
    let pin = v.get("preferredModel")?.as_str()?.trim();
    (!pin.is_empty()).then(|| pin.to_string())
}

/// Move a pin on `e` to its successor `new`.
fn carry_pin(config_dir: &Path, dirs: &Dirs, e: &Retired, new: &LocalModel) {
    let Some(pin) = pinned(config_dir) else {
        return;
    };
    if !new.is_chat() || pin == new.id || !e.pinned_by(&pin, &dirs.of(e.folder)) {
        return;
    }
    let path = config_dir.join("local_ai.json");
    if let Some(mut v) = read_object(&path) {
        v["preferredModel"] = new.id.into();
        write(&path, &v);
    }
}

fn part_of(fin: &Path) -> PathBuf {
    let mut s = fin.as_os_str().to_owned();
    s.push(".part");
    s.into()
}

fn staging_dir(dir: &Path, id: &str) -> PathBuf {
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(STAGING).join(safe)
}

/// The installed record in `dir`, even when its file has changed size.
fn recorded(dir: &Path) -> Option<md::Installed> {
    serde_json::from_str(&fs::read_to_string(dir.join(md::INSTALLED_FILE)).ok()?).ok()
}

fn remove_files(dir: &Path, files: &[String], skip: impl Fn(&str, &Path) -> bool) -> bool {
    let mut all_gone = true;
    for rel in files {
        let fin = dir.join(rel);
        if skip(rel, &fin) {
            continue;
        }
        let _ = fs::remove_file(part_of(&fin));
        match fs::remove_file(&fin) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => all_gone = false,
        }
        if let Some(parent) = fin.parent().filter(|p| *p != dir) {
            let _ = fs::remove_dir(parent);
        }
    }
    all_gone
}

fn leftovers(dir: &Path, e: &Retired) -> bool {
    e.files.iter().any(|f| {
        let fin = dir.join(f);
        fin.exists() || part_of(&fin).exists()
    }) || staging_dir(dir, &e.id).exists()
}

/// Drop what the app cached about files and ids that are gone: the installed
/// record, speed and tuning measurements and the install-offer stamp.
fn prune_refs(config_dir: &Path, dir: &Path, id: Option<&str>, files: &[String]) {
    if let Some(rec) = recorded(dir)
        && (id == Some(rec.id.as_str()) || files.contains(&rec.file))
    {
        let _ = fs::remove_file(dir.join(md::INSTALLED_FILE));
    }
    let mut names: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    names.extend(id);
    for base in [config_dir.to_path_buf(), config_dir.join("local")] {
        for name in [
            "autotune.json",
            "draft_bench.json",
            "pair_bench.json",
            "bench_cache_v2.json",
            "bench_cache.json",
            "bench.json",
        ] {
            prune_keys(&base.join(name), &names);
        }
    }
    if let Some(id) = id {
        let path = config_dir.join("local").join("install_offers.json");
        if let Some(mut v) = read_object(&path)
            && let Some(models) = v.get_mut("models").and_then(|m| m.as_object_mut())
            && models.remove(id).is_some()
        {
            write(&path, &v);
        }
    }
}

fn read_object(path: &Path) -> Option<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    v.is_object().then_some(v)
}

/// Remove the entries of a JSON map whose key names one of `names` (keys are
/// `|`- or `:`-joined parts such as `file:bytes|device` or `device|file|drafter`).
fn prune_keys(path: &Path, names: &BTreeSet<&str>) {
    let Some(mut v) = read_object(path) else {
        return;
    };
    let Some(map) = v.as_object_mut() else {
        return;
    };
    let before = map.len();
    map.retain(|k, _| !k.split(['|', ':']).any(|part| names.contains(part)));
    if map.len() != before {
        write(path, &v);
    }
}

enum Step {
    Gone(Option<String>),
    Keep(Option<String>),
}

fn clean_up(config_dir: &Path, dirs: &Dirs, env: &dyn Env, e: &Retired) -> Step {
    let bases: Vec<PathBuf> = dirs
        .of(e.folder)
        .into_iter()
        .filter(|d| leftovers(d, e))
        .collect();
    if bases.is_empty() {
        prune_refs(config_dir, &dirs.of(e.folder)[0], Some(&e.id), &e.files);
        return Step::Gone(None);
    }
    let finals: Vec<PathBuf> = bases
        .iter()
        .flat_map(|d| e.files.iter().map(move |f| d.join(f)))
        .filter(|p| p.exists())
        .collect();
    let kept_pin = !finals.is_empty()
        && pinned(config_dir).is_some_and(|pin| e.pinned_by(&pin, &dirs.of(e.folder)));
    if kept_pin || env.in_use(&finals) {
        return Step::Keep(None);
    }
    let own = own_paths(config_dir);
    let mut clean = true;
    for dir in &bases {
        clean &= remove_files(dir, &e.files, |rel, fin| {
            env.keeps(e.folder, rel) || own.contains(fin)
        });
        let _ = fs::remove_dir_all(staging_dir(dir, &e.id));
        let _ = fs::remove_dir(dir.join(STAGING));
        prune_refs(config_dir, dir, Some(&e.id), &e.files);
    }
    if !clean {
        return Step::Keep(None);
    }
    if !bases.iter().any(|d| !leftovers(d, e)) {
        return Step::Gone(None);
    }
    Step::Gone(Some(format!(
        "Removed {}: it is no longer in the catalog and nothing was using it.",
        e.name
    )))
}

fn failed(e: &Retired, new: &LocalModel, why: &str) -> Step {
    if e.told {
        return Step::Keep(None);
    }
    Step::Keep(Some(format!(
        "Couldn't update {} to {}: {why} The current model still works.",
        e.name, new.name
    )))
}

fn already_live_successor(dir: &Path, e: &Retired, new: &LocalModel) -> bool {
    e.id != new.id && recorded(dir).is_some_and(|rec| rec.id == new.id) && md::complete(dir, new)
}

fn replace(config_dir: &Path, dirs: &Dirs, env: &dyn Env, e: &Retired, new_id: &str) -> Step {
    let Some(new) = env.lookup(new_id) else {
        return clean_up(config_dir, dirs, env, e);
    };
    // Do not download/swap to a newer-engine model until the actual installed
    // engine is known compatible. The manifest pin alone does not prove this.
    if new
        .min_llama_build
        .is_some_and(|need| env.engine_build().is_none_or(|have| have < need))
    {
        return Step::Keep(None);
    }
    let old_bases: Vec<PathBuf> = dirs.of(e.folder);
    let installed: Vec<(usize, &PathBuf)> = old_bases
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            e.files.first().is_some_and(|f| d.join(f).is_file())
                && !already_live_successor(d, e, new)
        })
        .collect();
    if installed.is_empty() {
        carry_pin(config_dir, dirs, e, new);
        let wanted = files_of(new);
        let gone: Vec<String> = e
            .files
            .iter()
            .filter(|f| !wanted.contains(f) && !env.keeps(e.folder, f))
            .cloned()
            .collect();
        for dir in &old_bases {
            remove_files(dir, &gone, |_, _| false);
            let _ = fs::remove_dir_all(staging_dir(dir, &e.id));
        }
        let same_id = e.id == new.id;
        prune_refs(
            config_dir,
            &old_bases[0],
            (!same_id).then_some(&e.id[..]),
            &gone,
        );
        return Step::Gone(None);
    }
    let new_files = files_of(new);
    let own = own_paths(config_dir);
    let mut notice = None;
    for (i, old_dir) in installed {
        let new_bases = dirs.of(Folder::of(new.kind));
        let new_dir = new_bases.get(i).unwrap_or(&new_bases[0]);
        let old_paths: Vec<PathBuf> = e.files.iter().map(|f| old_dir.join(f)).collect();
        let overlaps = e.files.iter().any(|f| new_files.contains(f)) && old_dir == new_dir;
        let have_new = md::complete(new_dir, new) && !overlaps;
        let staged = staging_dir(new_dir, new.id);
        if !have_new {
            if !env.online() {
                return Step::Keep(None);
            }
            let ready = staged.join(VERIFIED).is_file() && md::complete(&staged, new);
            if !ready {
                let need = md::space_needed_mb(&staged, new);
                if env.free_mb(new_dir).is_some_and(|free| free < need) {
                    return failed(
                        e,
                        new,
                        &format!("it needs {need} MB of free disk space for the download."),
                    );
                }
                match md::download(&staged, new, env.fetch(), &Control::default(), &mut |_| {}) {
                    Outcome::Done(_) => {
                        let _ = fs::write(staged.join(VERIFIED), new.id);
                    }
                    Outcome::Failed { why, .. } | Outcome::Unsafe { why, .. } => {
                        return failed(e, new, &why)
                    }
                    Outcome::BadChecksum => {
                        return failed(e, new, "the download didn't match its checksum.")
                    }
                    Outcome::Paused { .. } | Outcome::Cancelled => return Step::Keep(None),
                }
            }
        }
        if !env.release(&old_paths) {
            return Step::Keep(None);
        }
        if !have_new {
            for rel in &new_files {
                let (from, to) = (staged.join(rel), new_dir.join(rel));
                if let Some(parent) = to.parent()
                    && let Err(err) = fs::create_dir_all(parent)
                {
                    return failed(
                        e,
                        new,
                        &format!("couldn't create {}: {err}.", parent.display()),
                    );
                }
                if let Err(err) = fs::rename(&from, &to) {
                    return failed(e, new, &format!("couldn't move it into place: {err}."));
                }
            }
            let _ = fs::remove_dir_all(&staged);
            let _ = fs::remove_dir(new_dir.join(STAGING));
        }
        let follows = recorded(old_dir)
            .is_some_and(|rec| rec.id == e.id || e.files.first() == Some(&rec.file));
        if follows
            && matches!(
                new.kind,
                ModelKind::Chat | ModelKind::Big | ModelKind::Drafter
            )
            && let Err(err) = md::activate(new_dir, new)
        {
            return failed(e, new, &err);
        }
        carry_pin(config_dir, dirs, e, new);
        let gone: Vec<String> = e
            .files
            .iter()
            .filter(|f| !new_files.contains(f) || old_dir != new_dir)
            .cloned()
            .collect();
        remove_files(old_dir, &gone, |rel, fin| {
            (old_dir == new_dir && env.keeps(e.folder, rel)) || own.contains(fin)
        });
        let same_id = e.id == new.id;
        prune_refs(config_dir, old_dir, (!same_id).then_some(&e.id[..]), &gone);
        notice = Some(if e.name == new.name {
            format!(
                "Updated {} to its newer build and removed the old files.",
                e.name
            )
        } else {
            format!(
                "Updated {} to {} and removed the old files.",
                e.name, new.name
            )
        });
    }
    Step::Gone(notice)
}

/// Work through the list: replace installed models with their successors and
/// clean up dropped ones nothing uses. Returns the notices, also kept for the
/// model library. A model that can't be done yet stays on the list.
pub fn run(config_dir: &Path, dirs: &Dirs, env: &dyn Env, now_ms: u64) -> Vec<String> {
    let mut list = pending(config_dir);
    if list.is_empty() {
        return Vec::new();
    }
    let before = list.clone();
    resolve_chains(&mut list, Some(&|id| env.lookup(id).is_some()));
    let mut notices = Vec::new();
    list.retain_mut(|e| {
        let step = match e.replaced_by.clone() {
            Some(id) => replace(config_dir, dirs, env, e, &id),
            None => clean_up(config_dir, dirs, env, e),
        };
        match step {
            Step::Gone(note) => {
                notices.extend(note);
                false
            }
            Step::Keep(note) => {
                e.told |= note.is_some();
                notices.extend(note);
                true
            }
        }
    });
    if list != before {
        write(&config_dir.join(LEDGER_FILE), &list);
    }
    push_notices(config_dir, now_ms, &notices);
    notices
}

#[cfg(test)]
#[path = "model_lifecycle_tests.rs"]
mod tests;
