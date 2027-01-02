//! Capability records of the local models on this machine: one resolver
//! from any local id to its file, the speeds and tool results measured
//! here, and a short calibration run for models the user added.
//!
//! Lookups read cached files only. Nothing here runs a model during a
//! routing decision.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use nyx_core::local_facts::routing::{self, Domain, Skill, SkillSource, ThinkMode};
use nyx_core::local_facts::ToolStanding;
use nyx_core::local_picker::{BenchCache, BENCH_CACHE_FILE, LOADED_BACKEND_SCOPE};
use nyx_core::local_setup::{self, LocalModel};
use nyx_core::local_skills::record::{self, valid_speed, CapabilityRecord, Measured, Memory};
use nyx_core::local_starter::estimate::{self, Header};
use nyx_core::model_registry::store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::bare_id;
use crate::client::TurnOutput;
use crate::route::{
    local, local_autoconfig, local_bench, local_harmony, local_history, local_http, local_preset,
    local_sidecar, local_swap, local_vision,
};

/// How long the list of installed models stands.
const KEEP_INSTALLED: Duration = Duration::from_secs(30);
/// The soonest an unknown id looks for new files again.
const RESCAN_AFTER: Duration = Duration::from_secs(2);
/// How long measured speeds stand.
const KEEP_SPEEDS: Duration = Duration::from_secs(10);
/// How long a planned context window stands.
const KEEP_WINDOW: Duration = Duration::from_secs(300);
const OUTCOMES_FILE: &str = "local_tool_outcomes.json";
/// Recent tool results kept per model and engine build.
const KEPT_OUTCOMES: usize = 10;
/// Results of one kind that settle a model's standing.
const SETTLING_OUTCOMES: usize = 2;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The config folder lookups read. Unit tests that pin none read nothing,
/// so one test's files never steer another's routing.
fn config() -> Option<PathBuf> {
    if cfg!(test) && !crate::perm::config_pinned() {
        return None;
    }
    Some(crate::perm::app_config_dir())
}

/// A local model and the file it loads from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The catalog id, or the `local:<stem>-<hash>` id of an added file.
    pub id: String,
    pub path: PathBuf,
    pub catalog: Option<&'static LocalModel>,
}

struct Installed {
    model: Resolved,
    /// The id made from the path alone, when `model.id` came from a hash.
    path_id: String,
    /// The name it was found under, which says more than a blob's path.
    name: String,
    header: Option<Arc<Header>>,
}

struct Shelf {
    dir: PathBuf,
    at: Instant,
    stamp: Vec<Option<SystemTime>>,
    models: Vec<Arc<Installed>>,
}

static SHELF: Mutex<Option<Shelf>> = Mutex::new(None);

type HeaderKey = (PathBuf, u64, Option<SystemTime>);
static HEADERS: Mutex<Option<HashMap<HeaderKey, Arc<Header>>>> = Mutex::new(None);

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn shelf_stamp(dir: &Path) -> Vec<Option<SystemTime>> {
    [
        Some(dir.join("models")),
        Some(dir.join("local_ai.json")),
        local_sidecar::user_models_dir_for_fetch(dir),
    ]
    .iter()
    .map(|p| p.as_deref().and_then(modified))
    .collect()
}

fn header_of(path: &Path, vision: bool) -> Option<Arc<Header>> {
    let bytes = std::fs::metadata(path).ok()?.len();
    let key = (path.to_path_buf(), bytes, modified(path));
    let cached = lock(&HEADERS).as_ref().and_then(|m| m.get(&key).cloned());
    let header = match cached {
        Some(h) => h,
        None => {
            let h = Arc::new(estimate::read_header(path).ok()?);
            lock(&HEADERS)
                .get_or_insert_with(HashMap::new)
                .insert(key, Arc::clone(&h));
            h
        }
    };
    if vision && !header.vision {
        let mut h = (*header).clone();
        h.vision = true;
        return Some(Arc::new(h));
    }
    Some(header)
}

fn scan(dir: &Path) -> Vec<Arc<Installed>> {
    let mut out: Vec<Arc<Installed>> = local_sidecar::on_disk(dir)
        .into_iter()
        .filter(|(m, _)| m.is_chat() && !m.is_drafter)
        .map(|(m, path)| {
            Arc::new(Installed {
                path_id: m.id.to_string(),
                name: m.name.to_string(),
                model: Resolved {
                    id: m.id.to_string(),
                    path,
                    catalog: Some(m),
                },
                header: None,
            })
        })
        .collect();
    let own = local_sidecar::own_files(dir);
    for f in local::uncatalogued_files(dir) {
        let vision = f.vision
            || (own.contains(&f.path)
                && nyx_core::local_discover::added_file(&f.path).is_some_and(|a| a.vision));
        out.push(Arc::new(Installed {
            path_id: local::discovered_model_id(&f.path, None),
            name: f.name.strip_suffix(".gguf").unwrap_or(&f.name).to_string(),
            header: header_of(&f.path, vision),
            model: Resolved {
                id: local::discovered_model_id(&f.path, f.sha256.as_deref()),
                path: f.path,
                catalog: None,
            },
        }));
    }
    out
}

fn shelf(dir: &Path, max_age: Duration) -> Vec<Arc<Installed>> {
    let stamp = shelf_stamp(dir);
    let mut slot = lock(&SHELF);
    if let Some(s) = slot.as_ref()
        && s.dir == dir
        && s.stamp == stamp
        && s.at.elapsed() < max_age
    {
        return s.models.clone();
    }
    let models = scan(dir);
    *slot = Some(Shelf {
        dir: dir.to_path_buf(),
        at: Instant::now(),
        stamp,
        models: models.clone(),
    });
    models
}

/// Whether `id` has the shape of an added file's id.
fn looks_added(id: &str) -> bool {
    id.strip_prefix(local::LOCAL_PREFIX)
        .and_then(|b| b.rsplit_once('-'))
        .is_some_and(|(_, h)| h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn find(models: &[Arc<Installed>], id: &str) -> Option<Arc<Installed>> {
    let id = id.trim();
    let bare = bare_id(id);
    let prefixed = format!("{}{bare}", local::LOCAL_PREFIX);
    let by_id = models
        .iter()
        .find(|m| m.model.id == bare || m.model.id == prefixed || m.path_id == prefixed);
    by_id
        .or_else(|| {
            models.iter().find(|m| {
                m.model.path == Path::new(id) || m.model.path.file_name().is_some_and(|n| n == bare)
            })
        })
        .cloned()
}

fn installed(dir: &Path, id: &str) -> Option<Arc<Installed>> {
    find(&shelf(dir, KEEP_INSTALLED), id).or_else(|| {
        if looks_added(id.trim()) {
            find(&shelf(dir, RESCAN_AFTER), id)
        } else {
            None
        }
    })
}

/// The installed model `id` names: a catalog id (with or without
/// `local:`), an added file's id, its path or its file name.
pub fn resolve(config_dir: &Path, id: &str) -> Option<Resolved> {
    installed(config_dir, id).map(|m| m.model.clone())
}

/// The id the model in `path` is routed under.
pub fn id_for_path(config_dir: &Path, path: &Path) -> String {
    if let Some(m) = local_swap::catalog_for(path).filter(|m| m.is_chat()) {
        return m.id.to_string();
    }
    shelf(config_dir, KEEP_INSTALLED)
        .iter()
        .find(|m| m.model.path == path)
        .map_or_else(
            || local::discovered_model_id(path, None),
            |m| m.model.id.clone(),
        )
}

// ---- measured speed ----

struct Speeds {
    dir: PathBuf,
    at: Instant,
    bench: BenchCache,
    history: BTreeMap<String, Measured>,
    /// `gpu:vram:ram:disk` of this machine, once its hardware is read.
    machine: Option<String>,
}

static SPEEDS: Mutex<Option<Arc<Speeds>>> = Mutex::new(None);

fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied()
}

fn summarize(runs: &[local_history::Run]) -> Measured {
    // Only runs on the backend it last ran on.
    let backend = runs.last().and_then(|r| r.backend.as_ref());
    let same = || runs.iter().filter(|r| r.backend.as_ref() == backend);
    Measured {
        decode_tok_s: median(
            same()
                .filter_map(|r| valid_speed(Some(r.decode_tps)))
                .collect(),
        ),
        prefill_tok_s: median(same().filter_map(|r| valid_speed(r.prefill_tps)).collect()),
        load_ms: runs
            .iter()
            .rev()
            .find_map(|r| r.load_ms.filter(|&ms| ms > 0)),
    }
}

fn speeds(dir: &Path) -> Arc<Speeds> {
    let mut slot = lock(&SPEEDS);
    if let Some(s) = slot.as_ref()
        && s.dir == dir
        && s.at.elapsed() < KEEP_SPEEDS
    {
        return Arc::clone(s);
    }
    let any = dir.join(BENCH_CACHE_FILE).exists()
        || dir
            .join(nyx_core::local_picker::LEGACY_BENCH_CACHE_FILE)
            .exists()
        || dir.join(nyx_core::local_picker::LEGACY_BENCH_FILE).exists();
    let bench = if any {
        BenchCache::load(dir)
    } else {
        BenchCache::new()
    };
    let history = if local_history::path(dir).exists() {
        local_history::load(dir)
            .models
            .into_iter()
            .map(|m| (m.model, summarize(&m.runs)))
            .collect()
    } else {
        BTreeMap::new()
    };
    let machine = (!bench.is_empty())
        .then(local_autoconfig::launch_profile)
        .flatten()
        .map(|p| local_bench::machine_key_for_profile(&p));
    let s = Arc::new(Speeds {
        dir: dir.to_path_buf(),
        at: Instant::now(),
        bench,
        history,
        machine,
    });
    *slot = Some(Arc::clone(&s));
    s
}

impl Speeds {
    /// The bench row for `key` on this machine: the current build's first,
    /// then a GPU backend's, then the newest.
    fn bench_for(&self, key: &str, build: Option<u32>) -> Measured {
        let best = self
            .bench
            .entries()
            .filter_map(|(stored, e)| {
                valid_speed(Some(e.decode_tok_s))?;
                let Some(machine) = e.machine.as_deref() else {
                    return (stored == key).then_some(((false, false, 0), e));
                };
                if stored != BenchCache::scoped_key(machine, key, e.engine_build) {
                    return None;
                }
                let hw = match machine.strip_prefix("exact-engine-v1:") {
                    Some(rest) => rest.split_once('|').map_or(rest, |(_, m)| m),
                    None => machine,
                };
                let (hw, backend) = hw.rsplit_once(LOADED_BACKEND_SCOPE).unwrap_or((hw, ""));
                if backend == "Unknown" || self.machine.as_deref().is_some_and(|m| m != hw) {
                    return None;
                }
                let rank = (
                    build.is_some() && e.engine_build == build,
                    !matches!(backend, "" | "CPU"),
                    e.engine_build.unwrap_or(0),
                );
                Some((rank, e))
            })
            .max_by_key(|(rank, _)| *rank);
        best.map_or_else(Measured::default, |(_, e)| Measured {
            decode_tok_s: Some(e.decode_tok_s),
            prefill_tok_s: valid_speed(e.prefill_tok_s),
            load_ms: None,
        })
    }

    fn of(&self, bench_key: &str, history_key: &str, build: Option<u32>) -> Measured {
        let b = self.bench_for(bench_key, build);
        let h = self.history.get(history_key).copied().unwrap_or_default();
        Measured {
            decode_tok_s: b.decode_tok_s.or(h.decode_tok_s),
            prefill_tok_s: b.prefill_tok_s.or(h.prefill_tok_s),
            load_ms: h.load_ms,
        }
    }
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn measured(dir: &Path, id: &str, path: Option<&Path>, build: Option<u32>) -> Measured {
    let bare = bare_id(id);
    let s = speeds(dir);
    let mut m = match (local_setup::model_by_id(bare), path) {
        (Some(c), _) => s.of(c.id, c.name, build),
        (None, Some(p)) => {
            let stem = stem(p);
            s.of(&stem, &stem, build)
        }
        (None, None) => s.of(bare, bare, build),
    };
    if m.decode_tok_s.is_none()
        && let Some(c) = outcomes(dir, bare, build).calibration
    {
        m.decode_tok_s = valid_speed(c.decode_tok_s);
        m.prefill_tok_s = m.prefill_tok_s.or(valid_speed(c.prefill_tok_s));
    }
    m
}

/// The decode speed measured here for `id`, from cached results only.
pub(super) fn cached_speed(id: &str, build: Option<u32>) -> Option<f64> {
    let dir = config()?;
    let bare = bare_id(id);
    let path = if local_setup::model_by_id(bare).is_none() && looks_added(id.trim()) {
        installed(&dir, id).map(|m| m.model.path.clone())
    } else {
        None
    };
    measured(&dir, id, path.as_deref(), build).decode_tok_s
}

/// Forget cached lookups, so the next one reads the files again.
pub fn refresh() {
    *lock(&SHELF) = None;
    *lock(&SPEEDS) = None;
    *lock(&OUTCOMES) = None;
    *lock(&WINDOWS) = None;
}

// ---- tool outcomes ----

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Outcomes {
    /// Recent tool results, oldest first; true when the call worked.
    recent: Vec<bool>,
    calibration: Option<Calibration>,
}

/// What a calibration run found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Calibration {
    pub tool_calls_ok: u8,
    pub tool_calls: u8,
    pub checks_ok: u8,
    pub checks: u8,
    pub decode_tok_s: Option<f64>,
    pub prefill_tok_s: Option<f64>,
}

type OutcomeMap = BTreeMap<String, Outcomes>;
static OUTCOMES: Mutex<Option<(PathBuf, Arc<OutcomeMap>)>> = Mutex::new(None);

fn outcomes_path(dir: &Path) -> PathBuf {
    store::models_dir(dir).join(OUTCOMES_FILE)
}

fn outcome_key(id: &str, build: Option<u32>) -> String {
    let id = bare_id(id);
    match build {
        Some(b) => format!("{id}::b{b}"),
        None => id.to_string(),
    }
}

fn load_outcomes(dir: &Path, slot: &mut Option<(PathBuf, Arc<OutcomeMap>)>) -> Arc<OutcomeMap> {
    if let Some((d, map)) = slot.as_ref()
        && d == dir
    {
        return Arc::clone(map);
    }
    let map: Arc<OutcomeMap> = Arc::new(store::read_json(&outcomes_path(dir)).unwrap_or_default());
    *slot = Some((dir.to_path_buf(), Arc::clone(&map)));
    map
}

fn outcomes(dir: &Path, id: &str, build: Option<u32>) -> Outcomes {
    load_outcomes(dir, &mut lock(&OUTCOMES))
        .get(&outcome_key(id, build))
        .cloned()
        .unwrap_or_default()
}

fn update_outcomes(dir: &Path, id: &str, build: Option<u32>, f: impl FnOnce(&mut Outcomes)) {
    let mut slot = lock(&OUTCOMES);
    let mut map = (*load_outcomes(dir, &mut slot)).clone();
    let before = map
        .get(&outcome_key(id, build))
        .cloned()
        .unwrap_or_default();
    let mut after = before.clone();
    f(&mut after);
    let extra = after.recent.len().saturating_sub(KEPT_OUTCOMES);
    after.recent.drain(..extra);
    if after == before {
        return;
    }
    map.insert(outcome_key(id, build), after);
    let _ = store::write_json(&outcomes_path(dir), &map);
    *slot = Some((dir.to_path_buf(), Arc::new(map)));
}

/// Record whether a tool call by `id` worked on llama.cpp `build`.
pub fn note_tool_outcome(config_dir: &Path, id: &str, build: Option<u32>, ok: bool) {
    update_outcomes(config_dir, id, build, |o| o.recent.push(ok));
}

fn verdict(recent: &[bool]) -> Option<ToolStanding> {
    let count = |want: bool| recent.iter().filter(|&&ok| ok == want).count();
    if count(false) >= SETTLING_OUTCOMES {
        Some(ToolStanding::NotDefault)
    } else if count(true) >= SETTLING_OUTCOMES {
        Some(ToolStanding::Clear)
    } else {
        None
    }
}

fn tool_result(out: &Result<TurnOutput, String>) -> Option<bool> {
    match out {
        Ok(o) => (!o.calls.is_empty() && !o.truncated).then_some(true),
        Err(e) => (e.starts_with(local_harmony::UNREADABLE_TOOL_CALL)
            || local_harmony::is_tool_parse_error(e))
        .then_some(false),
    }
}

/// Learn from a finished turn on an added model. Catalog models keep the
/// standing written for them.
pub(crate) fn note_turn(out: &Result<TurnOutput, String>, cancelled: bool) {
    if cancelled {
        return;
    }
    let Some(ok) = tool_result(out) else { return };
    let Some(path) = local_sidecar::loaded().map(|l| l.model) else {
        return;
    };
    if local_swap::catalog_for(&path).is_some() {
        return;
    }
    let dir = crate::perm::app_config_dir();
    let id = id_for_path(&dir, &path);
    note_tool_outcome(&dir, &id, super::current_engine_build(), ok);
}

fn standing_with(
    id: &str,
    build: Option<u32>,
    recent: &[bool],
    header: Option<&Header>,
) -> ToolStanding {
    if let Some(s) = local_setup::recorded_standing(bare_id(id), build) {
        return s;
    }
    let from_file = header.and_then(|h| estimate::standing(h, build));
    match (verdict(recent), from_file) {
        // A known engine bug holds whatever a few calls showed.
        (_, Some(ToolStanding::Held)) => ToolStanding::Held,
        (Some(s), _) | (None, Some(s)) => s,
        (None, None) => ToolStanding::NotDefault,
    }
}

/// The standing of an id the catalog and the routing facts don't cover.
pub(super) fn measured_standing(id: &str, build: Option<u32>) -> ToolStanding {
    let Some(dir) = config() else {
        return ToolStanding::NotDefault;
    };
    let found = looks_added(id.trim())
        .then(|| installed(&dir, id))
        .flatten();
    let key = found.as_ref().map_or(id, |m| m.model.id.as_str());
    let recent = outcomes(&dir, key, build).recent;
    standing_with(
        key,
        build,
        &recent,
        found.as_ref().and_then(|m| m.header.as_deref()),
    )
}

// ---- records ----

/// The planned window per model file; None inside when it can't fit.
type Windows = HashMap<PathBuf, (Instant, Option<u64>)>;
static WINDOWS: Mutex<Option<Windows>> = Mutex::new(None);

fn planned_window(
    binary: &OnceCell<Option<PathBuf>>,
    dir: &Path,
    path: &Path,
) -> Option<Option<u64>> {
    if let Some((at, w)) = lock(&WINDOWS).as_ref().and_then(|m| m.get(path))
        && at.elapsed() < KEEP_WINDOW
    {
        return Some(*w);
    }
    let binary = binary
        .get_or_init(|| local_sidecar::find_binary(dir))
        .as_deref()?;
    let w = local_autoconfig::planned_window(binary, path)?;
    lock(&WINDOWS)
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), (Instant::now(), w));
    Some(w)
}

fn memory() -> Memory {
    match local_autoconfig::launch_profile() {
        Some(p) if p.gpus.iter().any(|g| g.unified) => Memory::Unified,
        Some(p) if p.gpus.iter().all(|g| g.vram_mb == 0) => Memory::Cpu,
        _ => Memory::Gpu,
    }
}

/// Fold a calibration run into an estimated record.
fn apply_calibration(r: &mut CapabilityRecord, c: &Calibration) {
    if c.tool_calls > 0 {
        let seen = 40 + 50 * u16::from(c.tool_calls_ok.min(c.tool_calls)) / u16::from(c.tool_calls);
        let was = u16::from(r.tool_reliability.score);
        // Two easy calls lift a score only a little.
        let blended = ((was + seen) / 2).min(was + 6);
        r.tool_reliability = Skill {
            score: blended as u8,
            source: SkillSource::Measured,
        };
    }
    // A short check can show a model is weaker than its size suggests. It
    // can't prove one is stronger.
    if c.checks > 0 && c.checks_ok < c.checks {
        let missed = u32::from(c.checks - c.checks_ok);
        let drop = (15 * missed / u32::from(c.checks)) as u8;
        for d in [Domain::Code, Domain::Reasoning] {
            if let Some(s) = r.skills.get_mut(&d) {
                *s = Skill {
                    score: s.score.saturating_sub(drop),
                    source: SkillSource::Measured,
                };
            }
        }
    }
}

struct Here {
    dir: PathBuf,
    build: Option<u32>,
    memory: Memory,
    loaded: Option<(PathBuf, u64)>,
    binary: OnceCell<Option<PathBuf>>,
}

impl Here {
    fn read(dir: &Path) -> Self {
        Here {
            dir: dir.to_path_buf(),
            build: super::current_engine_build(),
            memory: memory(),
            binary: OnceCell::new(),
            loaded: local_sidecar::loaded().and_then(|l| Some((l.model, u64::from(l.launch?.ctx)))),
        }
    }

    fn record(&self, m: &Installed) -> CapabilityRecord {
        let Resolved { id, path, catalog } = &m.model;
        let seen = outcomes(&self.dir, id, self.build);
        let mut r = match catalog {
            Some(c) => {
                let mut r = record::for_catalog(c, self.build, self.memory);
                r.vision = r.vision && local_vision::projector_for(path).is_ok();
                r
            }
            None => {
                let blank = Header {
                    bytes: std::fs::metadata(path).map_or(0, |f| f.len()),
                    ..Header::default()
                };
                let header = m.header.as_deref().unwrap_or(&blank);
                let mut r = record::for_listed(bare_id(id), self.build)
                    .map(|mut r| {
                        r.id = id.clone();
                        r.vision = header.vision;
                        r.max_context = header.context;
                        r.usable_context = header.context;
                        r
                    })
                    .unwrap_or_else(|| estimate::estimate(id, &m.name, header, self.build));
                r.tool_standing = standing_with(id, self.build, &seen.recent, Some(header));
                if let Some(c) = &seen.calibration {
                    apply_calibration(&mut r, c);
                }
                r
            }
        };
        match &self.loaded {
            Some((p, ctx)) if p == path && *ctx > 0 => r.usable_context = *ctx,
            _ => match planned_window(&self.binary, &self.dir, path) {
                Some(Some(ctx)) => r.usable_context = ctx,
                Some(None) => r.usable_context = 0,
                None => {}
            },
        }
        r.max_context = r.max_context.max(r.usable_context);
        r.measured = measured(&self.dir, id, Some(path), self.build);
        r
    }
}

/// The record of every local model installed under `config_dir`.
pub fn installed_records(config_dir: &Path) -> Vec<CapabilityRecord> {
    let models = shelf(config_dir, KEEP_INSTALLED);
    if models.is_empty() {
        return Vec::new();
    }
    let here = Here::read(config_dir);
    models.iter().map(|m| here.record(m)).collect()
}

/// The record of `id`. A catalog model that isn't installed gets its
/// catalog record.
pub fn record_for(config_dir: &Path, id: &str) -> Option<CapabilityRecord> {
    let here = Here::read(config_dir);
    if let Some(m) = installed(config_dir, id) {
        return Some(here.record(&m));
    }
    let bare = bare_id(id);
    let mut r = match local_setup::model_by_id(bare) {
        Some(c) if c.is_chat() && !c.is_drafter => record::for_catalog(c, here.build, here.memory),
        Some(_) => return None,
        None => record::for_listed(bare, here.build)?,
    };
    if r.origin == record::Origin::Listed {
        r.tool_standing = standing_with(
            bare,
            here.build,
            &outcomes(config_dir, bare, here.build).recent,
            None,
        );
    }
    r.measured = measured(config_dir, bare, None, here.build);
    Some(r)
}

/// `id`'s score in `domain` without planning its launch.
pub(super) fn quick_skill(id: &str, domain: Domain) -> Option<u8> {
    let bare = bare_id(id);
    if let Some(c) = local_setup::model_by_id(bare) {
        return Some(record::for_catalog(c, None, Memory::Gpu).skill(domain));
    }
    if let Some(r) = record::for_listed(bare, None) {
        return Some(r.skill(domain));
    }
    if !looks_added(id.trim()) {
        return None;
    }
    let m = installed(&config()?, id)?;
    let header = m.header.as_deref()?;
    Some(estimate::estimate(&m.model.id, &m.name, header, None).skill(domain))
}

/// The score written down for an id outside the catalog.
pub(super) fn listed_skill(id: &str, domain: Domain) -> Option<u8> {
    let bare = bare_id(id);
    if local_setup::model_by_id(bare).is_some() {
        return None;
    }
    let row = routing::current().model(bare)?;
    (!row.skills.is_empty()).then(|| row.skills.get(&domain).map_or(0, |s| s.score))
}

// ---- calibration ----

const TOOL_PROBES: [(&str, &str, i64); 2] = [
    (
        "Use the set_timer tool to start a timer named tea for 5 minutes.",
        "tea",
        5,
    ),
    (
        "Use the set_timer tool to start a timer named oven for 40 minutes.",
        "oven",
        40,
    ),
];
const CHECK_PROBES: [(&str, &str); 2] = [
    ("A shop sells 3 pens for 12 dollars. How many dollars do 7 pens cost? Answer with the number only.", "28"),
    ("What does this Python print? print(sum(x * 2 for x in range(4))) Answer with the number only.", "12"),
];

enum Reply {
    Body(Value),
    /// The server couldn't parse the model's tool call.
    Unparsable,
}

fn tool_call_ok(body: &Value, label: &str, minutes: i64) -> bool {
    let Some(call) = body.pointer("/choices/0/message/tool_calls/0/function") else {
        return false;
    };
    if call.get("name").and_then(Value::as_str) != Some("set_timer") {
        return false;
    }
    let args = match call.get("arguments") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v) => v.clone(),
        None => Value::Null,
    };
    args.get("label")
        .and_then(Value::as_str)
        .is_some_and(|l| l.eq_ignore_ascii_case(label))
        && args.get("minutes").and_then(Value::as_i64) == Some(minutes)
}

fn answer_ok(body: &Value, want: &str) -> bool {
    let text = body
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let text = text.rsplit("</think>").next().unwrap_or(text);
    text.split(|c: char| !c.is_ascii_digit()).any(|n| n == want)
}

/// Run four short probes against the model `id` served at `base_url` and
/// keep the result for its record. Takes seconds: never call it while
/// deciding a route. A server that fails for another reason leaves no
/// result.
pub fn calibrate(
    config_dir: &Path,
    id: &str,
    base_url: &str,
    token: &str,
    routed: bool,
) -> Result<Calibration, String> {
    let base = base_url.trim().trim_end_matches('/');
    if !nyx_core::http::dialed_host(base)
        .as_deref()
        .is_some_and(local_sidecar::is_loopback_host)
    {
        return Err("calibration runs on this computer only".into());
    }
    let url = format!("{base}/v1/chat/completions");
    nyx_core::offline::check_url(&url).map_err(String::from)?;
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(5),
        overall: Some(Duration::from_secs(120)),
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    });
    let thinking = record_for(config_dir, id)
        .map(|r| r.execution.thinking)
        .unwrap_or_default();
    let ask = |prompt: &str, tools: bool| -> Result<Reply, String> {
        let mut body = json!({
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": if thinking.can_turn_off() { 256 } else { 2048 },
            "temperature": 0,
            "stream": false,
        });
        if routed {
            body["model"] = json!(local_preset::SLOT_CHAT);
        }
        match thinking.mode {
            ThinkMode::Switch => {
                if let Some(flag) = &thinking.switch {
                    body["chat_template_kwargs"] = json!({ flag.as_str(): false });
                }
            }
            ThinkMode::Levels => {
                if let Some(low) = thinking.levels.first() {
                    body["chat_template_kwargs"] = json!({ "reasoning_effort": low });
                }
            }
            ThinkMode::None | ThinkMode::Always => {}
        }
        if tools {
            body["tools"] = json!([{"type": "function", "function": {
                "name": "set_timer",
                "description": "Start a named timer.",
                "parameters": {"type": "object", "properties": {
                    "label": {"type": "string"},
                    "minutes": {"type": "integer"}
                }, "required": ["label", "minutes"]}
            }}]);
        }
        let sent = agent
            .post(&url)
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(body);
        match sent {
            Err(nyx_core::http::Error::Status { body, .. })
                if tools && local_harmony::is_tool_parse_error(&body) =>
            {
                Ok(Reply::Unparsable)
            }
            Err(e) => Err(format!("calibration failed: {e}")),
            Ok(resp) => {
                let text = local_http::reject_redirect(resp)?
                    .into_string()
                    .map_err(|e| format!("calibration failed: {e}"))?;
                serde_json::from_str(&text)
                    .map(Reply::Body)
                    .map_err(|e| format!("calibration failed: {e}"))
            }
        }
    };

    let mut c = Calibration::default();
    let mut results = Vec::new();
    let note_speed = |c: &mut Calibration, body: &Value| {
        if let Some(s) = local_bench::parse_llama_timings(&body.to_string()) {
            c.decode_tok_s = Some(
                c.decode_tok_s
                    .map_or(s.decode_tok_s, |d| d.max(s.decode_tok_s)),
            );
            if let Some(p) = s.prefill_tok_s {
                c.prefill_tok_s = Some(c.prefill_tok_s.map_or(p, |d| d.max(p)));
            }
        }
    };
    for (prompt, label, minutes) in TOOL_PROBES {
        let ok = match ask(prompt, true)? {
            Reply::Body(b) => {
                note_speed(&mut c, &b);
                tool_call_ok(&b, label, minutes)
            }
            Reply::Unparsable => false,
        };
        c.tool_calls += 1;
        c.tool_calls_ok += u8::from(ok);
        results.push(ok);
    }
    for (prompt, want) in CHECK_PROBES {
        let Reply::Body(b) = ask(prompt, false)? else {
            continue;
        };
        note_speed(&mut c, &b);
        c.checks += 1;
        c.checks_ok += u8::from(answer_ok(&b, want));
    }
    let key = resolve(config_dir, id).map_or_else(|| id.to_string(), |m| m.id);
    update_outcomes(config_dir, &key, super::current_engine_build(), |o| {
        o.recent.extend(results);
        o.calibration = Some(c.clone());
    });
    Ok(c)
}

#[cfg(test)]
#[path = "records_tests.rs"]
mod tests;
