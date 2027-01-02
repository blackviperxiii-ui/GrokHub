//! Settings → Local AI → Download models for the desktop app: the same rows,
//! tabs and Download all as the cabin (`nyx_core::model_library`), with
//! one background worker that downloads the queue a model at a time from
//! Hugging Face and reports progress on [`LIBRARY_EVENT`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use nyx_agent::route::{local_sidecar, local_task};
#[cfg(test)]
use nyx_core::local_picker::BenchCache;
use nyx_core::local_picker::{Bucket, Profile};
use nyx_core::local_setup::{self as ls, LocalModel, ModelKind, ModelTab, DISK_HEADROOM_MB};
use nyx_core::local_skills::{skill, TaskKind};
use nyx_core::model_download::{self as md, Control, Outcome, Progress, Step};
use nyx_core::model_library::{self as lib, Fit, Row, RowError};
use nyx_core::model_lineup as lineup;
use nyx_core::model_offer as offer;
use nyx_core::runtime_download as rd;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::local_engine::{self, Busy, HfFetch, DRAFTER_BUSY};

pub const LIBRARY_EVENT: &str = "model-library";
/// Progress of a download from the Hugging Face browse, as one line.
pub const HF_DOWNLOAD_EVENT: &str = "hf-download";
static HF_BUSY: AtomicBool = AtomicBool::new(false);
const MIB: u64 = 1_024 * 1_024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRow {
    pub id: String,
    pub name: String,
    /// Name, size, fit, job, Uncensored, licence.
    pub line: String,
    /// The catalog job, in the words the row shows (`Coding`, `Video gen`).
    pub use_case: String,
    /// What it is for, and why when the fit isn't clean.
    pub about: String,
    /// `fast`, `ok`, `slow`, `tooSlow`, or `wontFit`.
    pub bucket: &'static str,
    /// `download`, `resume`, `queued`, `downloading`, `downloaded`, `inUse`
    /// or `wontRun`.
    pub state: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueOffer {
    pub ids: Vec<String>,
    pub line: String,
    /// One line per lineup goal when this offer is the best-lineup panel.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// GPU / VRAM / pick reason for the best-lineup panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Free space on the install drive, shown next to Download everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_disk: Option<String>,
    /// Why Download everything is disabled (won't fit on disk).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryTab {
    pub label: &'static str,
    pub rows: Vec<LibraryRow>,
    /// Said when the tab has no models yet.
    pub empty: Option<&'static str>,
    pub all: Option<QueueOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryJob {
    pub id: String,
    pub line: String,
    pub pct: u8,
}

/// The download worker's state, also the event payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStatus {
    pub job: Option<LibraryJob>,
    pub queued: usize,
    pub message: Option<String>,
    /// Why a model's last download stopped, by model id, for under its row.
    pub errors: BTreeMap<String, RowError>,
    /// The worker is running; when it turns false, read the page again.
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryView {
    pub tabs: Vec<LibraryTab>,
    /// The best lineup for this PC, one model per goal for hot-swap: what it
    /// fetches (`ids`, maybe none left) and the line that says so first.
    pub lineup: Option<QueueOffer>,
    /// The lineup's optional coding model.
    pub coding: CodingSlot,
    pub everything: Option<QueueOffer>,
    pub status: LibraryStatus,
    /// Files an older catalog downloaded that no catalog row lists now.
    pub retired: Vec<RetiredFile>,
    /// What the app replaced or removed after a catalog update, newest first.
    pub notices: Vec<String>,
}

/// The lineup's optional coding model: whether the user asked for one, and
/// the one this PC would run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodingSlot {
    pub on: bool,
    pub row: Option<LibraryRow>,
    /// The download size of `row`.
    pub size: Option<String>,
    /// Why no model fills the slot, or why its download can't start now.
    pub note: Option<String>,
}

/// A download from before a catalog row moved to another file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetiredFile {
    pub file: String,
    /// The catalog row that now downloads another file.
    pub replaced_by: String,
    pub mb: u64,
}

/// Files catalog rows used before they moved to public mirrors, with the
/// row that took each one's place. An old file is a different build, so it
/// is listed for removal and never run as the new row.
const RETIRED: &[(&str, &str)] = &[
    (
        // The same weights from the publisher's own repo.
        "qwen2.5-coder-7b-instruct-q4_k_m.gguf",
        "qwen2.5-coder-7b-instruct-q4_k_m",
    ),
    // Cut rows stay listed so leftover files from older catalogs can still
    // be removed. `replaced_by` must be a live catalog id so dir_of resolves.
    (
        "DeepSeek-R1-0528-Qwen3-8B-heretic-Q4_K_M.gguf",
        "gemma-4-e2b-it-abliterated-q4_k",
    ),
    (
        "granite-4.2-8b-heretic-Q4_K_M.gguf",
        "gemma-4-e2b-it-abliterated-q4_k",
    ),
    (
        "Phi-4-mini-instruct-heretic-Q4_K_M.gguf",
        "gemma-4-e2b-it-abliterated-q4_k",
    ),
    (
        "granite-4.2-3b-heretic-Q4_K_M.gguf",
        "gemma-4-e2b-it-abliterated-q4_k",
    ),
    (
        // Old drafter-folder copy of the same filename; point at a live
        // drafter so delete_retired still sweeps the drafts directory.
        "granite-4.2-3b-heretic-Q4_K_M.gguf",
        "qwen3-0.6b-heretic-drafter-q4_k_m",
    ),
];

/// Each retired file on disk, with its path. `dir_of` is the folder a
/// catalog row downloads into.
fn retired_on_disk(dir_of: impl Fn(&LocalModel) -> PathBuf) -> Vec<(RetiredFile, PathBuf)> {
    RETIRED
        .iter()
        .filter_map(|(file, id)| {
            let m = ls::model_by_id(id)?;
            let path = dir_of(m).join(file);
            let bytes = std::fs::metadata(&path)
                .ok()
                .filter(|md| md.is_file())?
                .len();
            let row = RetiredFile {
                file: (*file).to_string(),
                replaced_by: m.name.to_string(),
                mb: bytes.div_ceil(1024 * 1024),
            };
            Some((row, path))
        })
        .collect()
}

/// Retired files on disk to list, once each, leaving out the one in use.
fn retired_rows(dir_of: impl Fn(&LocalModel) -> PathBuf, in_use: Option<&str>) -> Vec<RetiredFile> {
    let mut rows: Vec<RetiredFile> = Vec::new();
    for (row, _) in retired_on_disk(dir_of) {
        if in_use != Some(row.file.as_str()) && !rows.iter().any(|r| r.file == row.file) {
            rows.push(row);
        }
    }
    rows
}

/// Put a coding model in the lineup, or take it out. It downloads and removes
/// nothing by itself.
pub fn set_coding(config_dir: &Path, on: bool) -> Result<LibraryView, String> {
    local_task::set_coding(config_dir, on)?;
    Ok(view(config_dir))
}

/// Delete a retired download. The file the local engine runs stays.
pub fn remove_retired(config_dir: &Path, file: &str) -> Result<LibraryView, String> {
    let in_use = in_use_file(config_dir);
    delete_retired(|m| dir_for(config_dir, m), in_use.as_deref(), file)?;
    Ok(view(config_dir))
}

fn delete_retired(
    dir_of: impl Fn(&LocalModel) -> PathBuf,
    in_use: Option<&str>,
    file: &str,
) -> Result<(), String> {
    if in_use == Some(file) {
        return Err(format!("{file} is the model in use, so it stays."));
    }
    let found: Vec<PathBuf> = retired_on_disk(dir_of)
        .into_iter()
        .filter(|(row, _)| row.file == file)
        .map(|(_, path)| path)
        .collect();
    if found.is_empty() {
        return Err(format!("{file} isn't an older download."));
    }
    for path in found {
        std::fs::remove_file(&path).map_err(|e| format!("Couldn't remove {file}: {e}"))?;
    }
    Ok(())
}

struct Run {
    ctl: Arc<Control>,
    model: &'static LocalModel,
    done: u64,
    total: Option<u64>,
    verifying: bool,
    part: Option<(usize, usize)>,
}

#[derive(Default)]
struct State {
    queue: Vec<&'static LocalModel>,
    run: Option<Run>,
    message: Option<String>,
    /// Each model's last failure until it is downloaded again or finishes.
    errors: BTreeMap<&'static str, RowError>,
    /// Models that failed safety checks and are skipped from lineup/resume.
    unsafe_skipped: BTreeSet<&'static str>,
    worker: bool,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Whether a model download is running.
pub(crate) fn downloading() -> bool {
    HF_BUSY.load(std::sync::atomic::Ordering::SeqCst)
        || state().lock().unwrap_or_else(|e| e.into_inner()).worker
}

/// The folder a catalog model downloads into, shared with the cabin.
pub fn dir_for(config_dir: &Path, m: &LocalModel) -> PathBuf {
    if m.kind == ModelKind::Drafter {
        local_engine::drafters_dir(config_dir)
    } else {
        let models = crate::local_ai::models_dir().unwrap_or_else(|| config_dir.join("models"));
        md::kind_dir(&models, m.kind)
    }
}

fn on_disk(config_dir: &Path, m: &LocalModel) -> bool {
    md::complete(&dir_for(config_dir, m), m)
}

/// When each model, and any model for each task kind, was last offered
/// (ms), so neither is asked about again within [`offer::OFFER_EVERY_MS`].
#[derive(Debug, Default, Serialize, Deserialize)]
struct Offered {
    #[serde(default)]
    models: BTreeMap<String, u64>,
    #[serde(default)]
    kinds: BTreeMap<String, u64>,
}

fn offers_path(config_dir: &Path) -> PathBuf {
    config_dir.join("local").join("install_offers.json")
}

fn read_offers(config_dir: &Path) -> Offered {
    std::fs::read_to_string(offers_path(config_dir))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// A model nothing on this PC fits well is looked for again at most this
/// often per task kind, since reading this PC runs the GPU probes.
const FIT_CHECK_EVERY_MS: u64 = 60 * 60 * 1000;

/// The question and the line its Yes runs, for the chat model not on this
/// PC that would do `kind` clearly better than every chat model here and
/// fits this PC well. Whatever the answer, neither that model nor another
/// one for `kind` is offered again for 30 days; a model already queued or
/// downloading isn't offered. Reads this
/// PC only when the disk leaves one worth offering, so call it off the main
/// thread.
pub fn install_offer(config_dir: &Path, kind: TaskKind, now_ms: u64) -> Option<(String, String)> {
    let here = |m: &LocalModel| on_disk(config_dir, m);
    offer_with(config_dir, kind, now_ms, here, || {
        let m = crate::local_ai::read_machine(config_dir);
        let bench = nyx_agent::route::local_bench::verified_cache(
            config_dir,
            &crate::local_ai::bench_machine_key(&m),
        );
        lib::rows(&m.profile(), &bench, here)
    })
}

/// [`install_offer`] with what's downloaded told by `on_disk` and this PC's
/// rows read by `rows`, only when needed.
fn offer_with(
    config_dir: &Path,
    kind: TaskKind,
    now_ms: u64,
    on_disk: impl Fn(&LocalModel) -> bool,
    rows: impl FnOnce() -> Vec<Row>,
) -> Option<(String, String)> {
    ask_once(
        config_dir,
        kind.key(),
        now_ms,
        || offer::worth_offering(ls::local_models(), kind, on_disk),
        rows,
        |m| offer::prompt(m, kind),
    )
}

/// The task kind key a refused online task's offer is kept under.
const REFUSED_KEY: &str = "refused";

/// The card after an online model refused and no chat model is on this PC
/// to retry on: the best chat model that fits this PC well, under the same
/// once-in-30-days rule as [`install_offer`]. Reads this PC only when an
/// offer is due, so call it off the main thread.
pub fn refusal_install_offer(config_dir: &Path, now_ms: u64) -> Option<(String, String)> {
    let here = |m: &LocalModel| on_disk(config_dir, m);
    refusal_offer_with(config_dir, now_ms, here, || {
        let m = crate::local_ai::read_machine(config_dir);
        let bench = nyx_agent::route::local_bench::verified_cache(
            config_dir,
            &crate::local_ai::bench_machine_key(&m),
        );
        lib::rows(&m.profile(), &bench, here)
    })
}

/// [`refusal_install_offer`] with what's downloaded told by `on_disk` and
/// this PC's rows read by `rows`, only when needed.
fn refusal_offer_with(
    config_dir: &Path,
    now_ms: u64,
    on_disk: impl Fn(&LocalModel) -> bool,
    rows: impl FnOnce() -> Vec<Row>,
) -> Option<(String, String)> {
    let wanted = || {
        let chat = || {
            ls::local_models()
                .iter()
                .filter(|m| m.kind == ModelKind::Chat)
        };
        // Any chat model on disk, a big one included, is one to retry on.
        if ls::local_models()
            .iter()
            .any(|m| matches!(m.kind, ModelKind::Chat | ModelKind::Big) && on_disk(m))
        {
            return Vec::new();
        }
        let mut wanted: Vec<&'static LocalModel> = chat().filter(|m| m.offered).collect();
        wanted.sort_by(|a, b| {
            skill(b, TaskKind::Chat)
                .cmp(&skill(a, TaskKind::Chat))
                .then(a.run_mb.cmp(&b.run_mb))
        });
        wanted
    };
    ask_once(config_dir, REFUSED_KEY, now_ms, wanted, rows, |m| {
        format!(
            "{} can do tasks like this on this computer. Download it? ({})",
            m.name,
            ls::size_label(m.download_mb)
        )
    })
}

/// The shared offer rule: nothing for `key` within 30 days, no model offered
/// within 30 days or already queued, this PC read at most hourly per `key`
/// when nothing fits, and the first of `wanted` that fits well asked once.
fn ask_once(
    config_dir: &Path,
    key: &'static str,
    now_ms: u64,
    wanted: impl FnOnce() -> Vec<&'static LocalModel>,
    rows: impl FnOnce() -> Vec<Row>,
    prompt: impl FnOnce(&LocalModel) -> String,
) -> Option<(String, String)> {
    static CHECKED: Mutex<BTreeMap<(PathBuf, &'static str), u64>> = Mutex::new(BTreeMap::new());
    let mut shown = read_offers(config_dir);
    if !offer::due(&shown.kinds, key, now_ms) {
        return None;
    }
    let pending: Vec<&str> = match state().lock() {
        Ok(s) => s
            .queue
            .iter()
            .map(|m| m.id)
            .chain(s.run.as_ref().map(|r| r.model.id))
            .collect(),
        Err(_) => return None,
    };
    let wanted: Vec<&'static LocalModel> = wanted()
        .into_iter()
        .filter(|m| offer::due(&shown.models, m.id, now_ms) && !pending.contains(&m.id))
        .collect();
    if wanted.is_empty() {
        return None;
    }
    let mut checked = CHECKED.lock().ok()?;
    let check = (config_dir.to_path_buf(), key);
    if checked
        .get(&check)
        .is_some_and(|&at| now_ms >= at && now_ms - at < FIT_CHECK_EVERY_MS)
    {
        return None;
    }
    let Some(m) = offer::first_fitting(&wanted, &rows()) else {
        checked.insert(check, now_ms);
        return None;
    };
    shown.models.insert(m.id.to_string(), now_ms);
    shown.kinds.insert(key.to_string(), now_ms);
    let path = offers_path(config_dir);
    let text = serde_json::to_string_pretty(&shown).ok()?;
    // Asked only once it is kept: an offer that can't be remembered would
    // come back after every reply.
    nyx_core::pulse_writer::write_atomic(&path, &text).ok()?;
    Some((prompt(m), format!("/download {}", m.id)))
}

fn status_of(s: &State) -> LibraryStatus {
    LibraryStatus {
        job: s.run.as_ref().map(|r| LibraryJob {
            id: r.model.id.into(),
            line: if r.verifying {
                format!("Checking {}{}…", r.model.name, md::part_label(r.part))
            } else {
                format!(
                    "Downloading {}{}: {}",
                    r.model.name,
                    md::part_label(r.part),
                    md::progress_line(r.done, r.total)
                )
            },
            pct: md::percent(r.done, r.total),
        }),
        queued: s.queue.len(),
        message: s.message.clone(),
        errors: s
            .errors
            .iter()
            .map(|(id, e)| ((*id).to_string(), e.clone()))
            .collect(),
        running: s.worker,
    }
}

fn offer(q: Vec<&'static LocalModel>) -> Option<QueueOffer> {
    (!q.is_empty()).then(|| QueueOffer {
        line: lib::queue_line(&q),
        ids: q.iter().map(|m| m.id.to_string()).collect(),
        roles: Vec::new(),
        reason: None,
        free_disk: None,
        blocked: None,
    })
}

fn everything_offer(rows: &[Row], free_mb: Option<u64>, skipped: &[&str]) -> Option<QueueOffer> {
    let q = lib::queue_skipping(rows, None, free_mb, skipped);
    let want: Vec<_> = rows
        .iter()
        .filter(|r| !r.on_disk && r.fit != Fit::No)
        .map(|r| r.model)
        .collect();
    if q.is_empty() && want.is_empty() {
        return None;
    }
    let free_disk = free_mb.map(|mb| format!("{} free on the install drive", ls::size_label(mb)));
    if q.is_empty() {
        let need: u64 = want.iter().map(|m| ls::total_download_mb(m)).sum();
        let free = free_mb.unwrap_or(0);
        let short = need.saturating_sub(free.saturating_sub(DISK_HEADROOM_MB));
        return Some(QueueOffer {
            ids: Vec::new(),
            line: lib::queue_line(&want),
            roles: Vec::new(),
            reason: None,
            free_disk,
            blocked: Some(format!(
                "Needs {} more free disk for everything that fits.",
                ls::size_label(short.max(1))
            )),
        });
    }
    Some(QueueOffer {
        line: lib::queue_line(&q),
        ids: q.iter().map(|m| m.id.to_string()).collect(),
        roles: Vec::new(),
        reason: None,
        free_disk,
        blocked: None,
    })
}

fn bucket_name(b: Bucket) -> &'static str {
    match b {
        Bucket::Fast => "fast",
        Bucket::Ok => "ok",
        Bucket::Slow => "slow",
        Bucket::TooSlow => "tooSlow",
        Bucket::WontFit => "wontFit",
    }
}

/// The page from catalog rows: pure, so the tests drive it.
#[cfg(test)]
fn build(
    rows: &[Row],
    p: &Profile,
    free_mb: Option<u64>,
    in_use: Option<&str>,
    partial: impl Fn(&LocalModel) -> bool,
    status: LibraryStatus,
    queued: &[&str],
) -> LibraryView {
    build_with(
        rows,
        p,
        free_mb,
        in_use,
        partial,
        status,
        queued,
        &[],
        false,
    )
}

fn build_with(
    rows: &[Row],
    p: &Profile,
    free_mb: Option<u64>,
    in_use: Option<&str>,
    partial: impl Fn(&LocalModel) -> bool,
    status: LibraryStatus,
    queued: &[&str],
    extra_skipped: &[&str],
    coding: bool,
) -> LibraryView {
    let mut skipped: Vec<&str> = extra_skipped.to_vec();
    for (id, err) in &status.errors {
        if err.not_safe && !skipped.contains(&id.as_str()) {
            skipped.push(id.as_str());
        }
    }
    let busy = status.job.as_ref().map(|j| j.id.clone());
    let row = |r: &Row| {
        let m = r.model;
        let mut about = lib::good_for(m);
        if r.fit != Fit::Yes && !r.why.is_empty() {
            about = format!("{about} {}", r.why);
        }
        let not_safe = skipped.contains(&m.id);
        let state = if busy.as_deref() == Some(m.id) {
            "downloading"
        } else if in_use == Some(m.file) {
            "inUse"
        } else if r.on_disk {
            "downloaded"
        } else if not_safe {
            "notSafe"
        } else if r.bucket == Bucket::WontFit {
            "wontRun"
        } else if queued.contains(&m.id) {
            "queued"
        } else if partial(m) {
            "resume"
        } else {
            "download"
        };
        LibraryRow {
            id: m.id.into(),
            name: m.name.into(),
            line: lib::row_line(r),
            use_case: ls::use_case(m.id).label().into(),
            about,
            bucket: bucket_name(r.bucket),
            state,
        }
    };
    let tabs = ModelTab::ALL
        .into_iter()
        .map(|t| {
            let shown: Vec<LibraryRow> = rows.iter().filter(|r| r.tab() == t).map(row).collect();
            LibraryTab {
                label: t.label(),
                empty: shown.is_empty().then(|| lib::empty_tab_line(t)),
                rows: shown,
                all: offer(lib::queue_skipping(rows, Some(t), free_mb, &skipped)),
            }
        })
        .collect();
    let l = lineup::recommend_skipping(rows, p, free_mb, &skipped, coding);
    let coder = l.slot(lineup::Goal::Coding);
    let coder_row = coder
        .and_then(|s| s.pick)
        .and_then(|m| rows.iter().find(|r| r.model.id == m.id));
    LibraryView {
        tabs,
        lineup: Some(QueueOffer {
            line: lineup::lineup_line(&l),
            ids: l.queue.iter().map(|m| m.id.to_string()).collect(),
            roles: lineup::lineup_roles(&l),
            reason: (!l.reason.is_empty()).then_some(l.reason.clone()),
            free_disk: None,
            blocked: None,
        }),
        coding: CodingSlot {
            on: coding,
            row: coder_row.map(row),
            size: coder_row.map(|r| ls::size_label(ls::total_download_mb(r.model))),
            note: coder.map(|s| s.note.clone()).filter(|n| !n.is_empty()),
        },
        everything: everything_offer(rows, free_mb, &skipped),
        status,
        retired: Vec::new(),
        notices: Vec::new(),
    }
}

fn free_mb(config_dir: &Path) -> Option<u64> {
    let dir = dir_for(config_dir, &ls::local_models()[0]);
    crate::local_ai::free_disk_mb(&crate::local_ai::existing(&dir))
}

/// The model file the engine runs: the pick, or the one it found.
fn in_use_file(config_dir: &Path) -> Option<String> {
    local_sidecar::find_model(config_dir)
        .and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned()))
}

/// The page: reads this PC, so call it off the main thread.
pub fn view(config_dir: &Path) -> LibraryView {
    let machine = crate::local_ai::read_machine(config_dir);
    let bench = nyx_agent::route::local_bench::verified_cache(
        config_dir,
        &crate::local_ai::bench_machine_key(&machine),
    );
    let p = machine.profile();
    let rows = lib::rows(&p, &bench, |m| on_disk(config_dir, m));
    let loaded = in_use_file(config_dir);
    let (status, queued, skipped) = match state().lock() {
        Ok(s) => (
            status_of(&s),
            s.queue.iter().map(|m| m.id).collect(),
            s.unsafe_skipped.iter().copied().collect(),
        ),
        Err(_) => (status_of(&State::default()), Vec::new(), Vec::new()),
    };
    let mut page = build_with(
        &rows,
        &p,
        free_mb(config_dir),
        loaded.as_deref(),
        |m| md::partial_bytes(&dir_for(config_dir, m), m).is_some(),
        status,
        &queued,
        &skipped,
        local_task::coding(config_dir),
    );
    page.retired = retired_rows(|m| dir_for(config_dir, m), loaded.as_deref());
    page.notices = crate::model_lifecycle::notices(config_dir, nyx_core::now_ms());
    page
}

/// The next queued model not on disk yet, taken off the queue.
fn take_next(
    queue: &mut Vec<&'static LocalModel>,
    on_disk: impl Fn(&LocalModel) -> bool,
) -> Option<&'static LocalModel> {
    while !queue.is_empty() {
        let m = queue.remove(0);
        if !on_disk(m) {
            return Some(m);
        }
    }
    None
}

fn emit(app: &AppHandle) {
    if let Ok(s) = state().lock() {
        let _ = app.emit(LIBRARY_EVENT, status_of(&s));
    }
}

/// Queue `ids` behind anything queued and start the worker when idle.
pub fn download(
    app: AppHandle,
    config_dir: PathBuf,
    ids: Vec<String>,
) -> Result<LibraryView, String> {
    let models = ids
        .iter()
        .map(|id| ls::model_by_id(id).ok_or_else(|| format!("{id} isn't in the catalog.")))
        .collect::<Result<Vec<_>, _>>()?;
    // A draft model asked for by name is wanted again, even if turned down.
    for d in models.iter().filter(|m| m.kind == ModelKind::Drafter) {
        set_declined(&config_dir, d, false);
    }
    queue_with_drafters(app, config_dir, models)
}

/// Queue `models`, each chat model with its missing draft model.
fn queue_with_drafters(
    app: AppHandle,
    config_dir: PathBuf,
    models: Vec<&'static LocalModel>,
) -> Result<LibraryView, String> {
    let models = with_drafters(models, |m| missing_drafter(&config_dir, m));
    let start = {
        let mut s = state().lock().map_err(|e| e.to_string())?;
        enqueue(&mut s, models)
    };
    if start {
        let app2 = app.clone();
        let dir = config_dir.clone();
        std::thread::spawn(move || work(&app2, &dir));
    }
    emit(&app);
    Ok(view(&config_dir))
}

/// `models`, each chat model followed by its draft model when that isn't on
/// disk yet (`missing`), so a model drafts from its first reply with no
/// extra click.
fn with_drafters(
    models: Vec<&'static LocalModel>,
    missing: impl Fn(&LocalModel) -> Option<&'static LocalModel>,
) -> Vec<&'static LocalModel> {
    let mut out: Vec<&'static LocalModel> = Vec::new();
    for m in models {
        let d = m.is_chat().then(|| missing(m)).flatten();
        for x in std::iter::once(m).chain(d) {
            if !out.iter().any(|q| q.id == x.id) {
                out.push(x);
            }
        }
    }
    out
}

/// `m`'s catalog draft model when no drafters folder has it yet and the
/// user didn't turn it down.
fn missing_drafter(config_dir: &Path, m: &LocalModel) -> Option<&'static LocalModel> {
    local_engine::draft_offer(config_dir, m.id)
        .and_then(|o| ls::model_by_id(&o.id))
        .filter(|d| !declined(config_dir, d))
}

/// Marks a draft model the user removed, paused or cancelled, so it isn't
/// fetched again on its own. It sits in the drafters folder (`dir`).
fn declined_marker(dir: &Path, d: &LocalModel) -> PathBuf {
    dir.join(format!("{}.declined", d.id))
}

fn declined(config_dir: &Path, d: &LocalModel) -> bool {
    declined_marker(&dir_for(config_dir, d), d).is_file()
}

/// Records (`true`) or clears the user turning `d` down.
pub(crate) fn set_declined(config_dir: &Path, d: &LocalModel, on: bool) {
    mark_declined(&dir_for(config_dir, d), d, on);
}

fn mark_declined(dir: &Path, d: &LocalModel, on: bool) {
    let path = declined_marker(dir, d);
    if on {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(path, b"");
    } else {
        let _ = std::fs::remove_file(path);
    }
}

/// On start: queue the missing draft model of every chat model already on
/// disk, unless the app is offline.
pub fn fetch_missing_drafters(app: AppHandle, config_dir: PathBuf) {
    if nyx_core::offline::enabled() {
        return;
    }
    let models: Vec<&'static LocalModel> = ls::local_models()
        .iter()
        .filter(|m| m.is_chat() && on_disk(&config_dir, m))
        .filter_map(|m| missing_drafter(&config_dir, m))
        .collect();
    if !models.is_empty() {
        let _ = queue_with_drafters(app, config_dir, models);
    }
}

/// Queue `models` behind anything queued; each one's last error goes, since
/// it is being tried again. `true` when the worker has to start.
fn enqueue(s: &mut State, models: Vec<&'static LocalModel>) -> bool {
    for m in models {
        s.errors.remove(m.id);
        s.unsafe_skipped.remove(m.id);
        if !s.queue.iter().any(|q| q.id == m.id)
            && s.run.as_ref().is_none_or(|r| r.model.id != m.id)
        {
            s.queue.push(m);
        }
    }
    s.message = None;
    let start = !s.worker;
    s.worker = true;
    start
}

/// Why one model's download didn't finish.
enum Halt {
    /// The user paused or cancelled it, so the queue stops.
    Stop(String),
    /// It failed: the reason goes on its row and the queue goes on.
    Failed(Box<RowError>),
}

/// Record how `m` ended. A failure stays on that model's row and the rest
/// of the queue still downloads; the user's pause or cancel stops the queue.
fn settle(s: &mut State, m: &'static LocalModel, end: Result<String, Halt>) {
    s.run = None;
    match end {
        Ok(said) => {
            s.errors.remove(m.id);
            s.message = Some(said);
        }
        Err(Halt::Stop(said)) => {
            s.queue.clear();
            s.message = Some(said);
        }
        Err(Halt::Failed(e)) => {
            if e.not_safe {
                s.unsafe_skipped.insert(m.id);
                s.message = Some(format!("{} wasn't safe, so it was skipped.", m.name));
            } else {
                s.message = Some(format!("{} didn't download. Its row says why.", m.name));
            }
            s.errors.insert(m.id, *e);
        }
    }
}

/// The worker's next model. With none left the worker stops in the same
/// lock, so a download clicked just then starts a new worker instead of
/// waiting behind one that is leaving.
fn next_or_stop(
    s: &mut State,
    on_disk: impl Fn(&LocalModel) -> bool,
) -> Option<&'static LocalModel> {
    let next = take_next(&mut s.queue, on_disk);
    if next.is_none() {
        s.worker = false;
    }
    next
}

fn work(app: &AppHandle, config_dir: &Path) {
    loop {
        let next = match state().lock() {
            Ok(mut s) => next_or_stop(&mut s, |m| on_disk(config_dir, m)),
            Err(_) => None,
        };
        let Some(m) = next else { break };
        let end = fetch_one(app, config_dir, m);
        if m.kind == ModelKind::Drafter && matches!(end, Err(Halt::Stop(_))) {
            set_declined(config_dir, m, true);
        }
        if let Ok(mut s) = state().lock() {
            settle(&mut s, m, end);
        }
        emit(app);
    }
    emit(app);
}

fn suggested_alternative_for_pc(
    config_dir: &Path,
    m: &LocalModel,
    extra_skipped: &[&str],
) -> Option<lib::SuggestedAlternative> {
    let machine = crate::local_ai::read_machine(config_dir);
    let bench = nyx_agent::route::local_bench::verified_cache(
        config_dir,
        &crate::local_ai::bench_machine_key(&machine),
    );
    let rows = lib::rows(&machine.profile(), &bench, |x| on_disk(config_dir, x));
    lib::suggested_alternative_for(m, &rows, extra_skipped)
}

/// Download one model: `Ok` with what to say, or how it stopped.
fn fetch_one(app: &AppHandle, config_dir: &Path, m: &'static LocalModel) -> Result<String, Halt> {
    fetch_one_inner(app, config_dir, m, true)
}

fn fetch_one_inner(
    app: &AppHandle,
    config_dir: &Path,
    m: &'static LocalModel,
    allow_swap: bool,
) -> Result<String, Halt> {
    // The draft model offer's own download may hold this file already.
    let mut _busy = if m.kind == ModelKind::Drafter {
        match Busy::claim(&DRAFTER_BUSY) {
            Some(b) => Some(b),
            None => return Ok(format!("{} is already downloading.", m.name)),
        }
    } else {
        None
    };
    let dir = dir_for(config_dir, m);
    // A resumed download only needs room for what is left.
    let need = md::space_needed_mb(&dir, m);
    if let Some(free) = crate::local_ai::free_disk_mb(&crate::local_ai::existing(&dir)) {
        if free < need {
            return Err(Halt::Failed(Box::new(lib::space_error(m, free, need))));
        }
    }
    let ctl = Arc::new(Control::default());
    if let Ok(mut s) = state().lock() {
        s.run = Some(Run {
            ctl: ctl.clone(),
            model: m,
            done: md::partial_bytes(&dir, m).unwrap_or(0),
            total: Some(ls::total_download_mb(m) * MIB),
            verifying: false,
            part: None,
        });
    }
    emit(app);
    let out = md::download(&dir, m, &HfFetch, &ctl, &mut |p| {
        if let Ok(mut s) = state().lock() {
            if let Some(r) = s.run.as_mut() {
                match p {
                    Progress::Bytes { done, total } => {
                        r.done = done;
                        if total.is_some() {
                            r.total = total;
                        }
                        r.verifying = false;
                    }
                    Progress::Verifying => r.verifying = true,
                    Progress::Part { index, count } => r.part = Some((index, count)),
                }
            }
        }
        emit(app);
    });
    // A speech or picture model needs its engine (about 30 MB) beside
    // llama.cpp; its files stay if this stops, and the next try fetches only
    // the engine.
    let out = match (out, nyx_core::tool_engine::engine_for(m.kind)) {
        (Outcome::Done(r), Some(tool)) => match rd::platform_key() {
            Some(key) => match tool.download(
                config_dir,
                key,
                &local_engine::HttpEngineFetch,
                &ctl,
                &mut |_| {},
            ) {
                Ok(_) | Err(rd::Outcome::Done { .. }) => Outcome::Done(r),
                Err(rd::Outcome::Paused { done }) => Outcome::Paused { done },
                Err(rd::Outcome::Cancelled) => Outcome::Cancelled,
                Err(rd::Outcome::BadChecksum) => Outcome::Failed {
                    step: Step::Engine,
                    why: format!(
                        "The engine {} runs on didn't match its published checksum, so it was deleted. Download it again to retry.",
                        m.name
                    ),
                },
                Err(rd::Outcome::Failed(why)) => Outcome::Failed {
                    step: Step::Engine,
                    why,
                },
            },
            None => Outcome::Done(r),
        },
        (out, _) => out,
    };
    if let Some(mut e) = lib::row_error(m, &out) {
        if e.not_safe {
            let skipped: Vec<&'static str> = state()
                .lock()
                .map(|mut s| {
                    s.unsafe_skipped.insert(m.id);
                    s.unsafe_skipped.iter().copied().collect()
                })
                .unwrap_or_else(|_| vec![m.id]);
            // Automatically swap, with no prompt, to a verified official build
            // of the same model if one exists and isn't already skipped.
            if allow_swap
                && let Some(verified) = ls::verified_build_for(m)
                && !skipped.contains(&verified.id)
                && !on_disk(config_dir, verified)
            {
                drop(_busy.take());
                match fetch_one_inner(app, config_dir, verified, false) {
                    Ok(_) => {
                        return Ok(format!(
                            "{} wasn't safe, so {} switched automatically to {}.",
                            m.name,
                            nyx_core::brand::product_name(),
                            verified.name
                        ));
                    }
                    Err(Halt::Stop(msg)) => return Err(Halt::Stop(msg)),
                    Err(Halt::Failed(alt_err)) => {
                        if let Ok(mut s) = state().lock() {
                            if alt_err.not_safe {
                                s.unsafe_skipped.insert(verified.id);
                            }
                            s.errors.insert(verified.id, *alt_err);
                        }
                    }
                }
            }
            let latest_skipped: Vec<&str> = state()
                .lock()
                .map(|s| s.unsafe_skipped.iter().copied().collect())
                .unwrap_or_else(|_| vec![m.id]);
            e.alternative = suggested_alternative_for_pc(config_dir, m, &latest_skipped);
        }
        return Err(Halt::Failed(Box::new(e)));
    }
    match out {
        Outcome::Paused { done } => Err(Halt::Stop(format!(
            "Paused {} at {}. Download it again to pick up where it stopped.",
            m.name,
            md::progress_line(done, Some(ls::total_download_mb(m) * MIB))
        ))),
        Outcome::Cancelled => Err(Halt::Stop(format!("Cancelled the {} download.", m.name))),
        // Done: a failure already returned above.
        _ => {
            if m.kind == ModelKind::Drafter {
                if local_sidecar::in_flight() == 0 {
                    // The next reply loads with it.
                    local_sidecar::stop_global();
                } else {
                    // A reply in flight finishes; the server then relaunches
                    // with the draft model.
                    nyx_agent::route::local_gov::request_restart();
                }
            }
            Ok(format!("Downloaded {}.", m.name))
        }
    }
}

/// Pause the running download; the queue stops and the `.part` stays.
pub fn pause() -> Result<(), String> {
    let s = state().lock().map_err(|e| e.to_string())?;
    if let Some(r) = &s.run {
        r.ctl.pause();
    }
    Ok(())
}

/// Cancel the running download; the queue stops and the `.part` is removed.
pub fn cancel() -> Result<(), String> {
    let s = state().lock().map_err(|e| e.to_string())?;
    if let Some(r) = &s.run {
        r.ctl.cancel();
    }
    Ok(())
}

/// Remove a downloaded model that isn't in use.
pub fn remove(config_dir: &Path, id: &str) -> Result<LibraryView, String> {
    let m = ls::model_by_id(id).ok_or_else(|| format!("{id} isn't in the catalog."))?;
    if in_use_file(config_dir).as_deref() == Some(m.file) {
        return Err(format!("{} is the model in use, so it stays.", m.name));
    }
    if m.kind == ModelKind::Drafter {
        // A running model may hold its draft model open.
        local_sidecar::stop_global();
    }
    md::remove(&dir_for(config_dir, m), m)?;
    if m.kind == ModelKind::Drafter {
        set_declined(config_dir, m, true);
    }
    Ok(view(config_dir))
}

// --- Live Hugging Face GGUF browse (Auto pool only; no runtime picker) ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HfHit {
    pub repo: String,
    pub downloads: u64,
    pub likes: u64,
    pub updated: String,
    pub gated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HfFileRow {
    pub label: String,
    pub paths: Vec<String>,
    pub size: String,
    /// Fits this PC / Fits, may be slow / Won't run well here.
    pub fit: &'static str,
    pub fit_kind: &'static str,
}

const HF_JSON_CAP: u64 = 16 * 1024 * 1024;

fn hf_get_json(url: &str) -> Result<String, String> {
    use std::io::Read;
    use std::time::Duration;
    nyx_core::offline::refuse()?;
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(15),
        read: Some(Duration::from_secs(30)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    });
    let resp = agent
        .get(url)
        .header("user-agent", nyx_agent::USER_AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    if resp.status() >= 400 {
        return Err(format!("Hugging Face returned HTTP {}.", resp.status()));
    }
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(HF_JSON_CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > HF_JSON_CAP {
        return Err("Hugging Face response was too large.".into());
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

fn budget_mb(config_dir: &Path) -> (u64, u64) {
    let p = crate::local_ai::read_machine(config_dir).profile();
    let (mem, usable) = p.budget();
    let ram = match mem {
        nyx_core::local_picker::Memory::Gpu => p.ram_mb.saturating_sub(4_096),
        _ => 0,
    };
    (usable, ram)
}

/// Search Hugging Face for GGUF models (most downloaded first).
pub fn search_hf(query: &str, limit: usize) -> Result<Vec<HfHit>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let body = hf_get_json(&nyx_core::hf_gguf::search_url(q, limit))?;
    Ok(nyx_core::hf_gguf::parse_search(&body)
        .into_iter()
        .map(|h| HfHit {
            repo: h.repo,
            downloads: h.downloads,
            likes: h.likes,
            updated: h.updated,
            gated: h.gated,
        })
        .collect())
}

/// GGUF quants in `repo`, priced for this PC.
pub fn hf_files(config_dir: &Path, repo: &str) -> Result<Vec<HfFileRow>, String> {
    let repo = repo.trim().trim_matches('/');
    if !repo.contains('/') {
        return Err("Pick a Hugging Face repo like owner/name.".into());
    }
    let body = hf_get_json(&nyx_core::hf_gguf::tree_url(repo))?;
    let (vram, ram) = budget_mb(config_dir);
    let groups = nyx_core::hf_gguf::price_groups(&nyx_core::hf_gguf::parse_tree(&body), vram, ram);
    Ok(groups
        .into_iter()
        .map(|g| {
            let fit_kind = match g.fit {
                Fit::Yes => "yes",
                Fit::Tight => "tight",
                Fit::No => "no",
            };
            HfFileRow {
                label: g.label,
                paths: g.paths,
                size: ls::size_label(g.total_bytes / MIB),
                fit: g.fit.label(),
                fit_kind,
            }
        })
        .collect())
}

/// Download a GGUF, with every part of its split series, into the models
/// folder and add it to the Auto pool (`ownFiles`). No runtime model picker.
pub fn download_hf(
    app: &AppHandle,
    config_dir: &Path,
    repo: &str,
    path: &str,
) -> Result<String, String> {
    let Some(_busy) = Busy::claim(&HF_BUSY) else {
        return Err("Another Hugging Face download is still running.".into());
    };
    let dest_dir = crate::local_ai::models_dir().unwrap_or_else(|| config_dir.join("models"));
    let name = md::hf_file_name(path.trim())?.to_string();
    let mut line = HfLine::new(name);
    let mut sent: Option<Instant> = None;
    download_hf_with(config_dir, &dest_dir, repo, path, &HfFetch, &mut |p| {
        let urgent = !matches!(p, Progress::Bytes { .. });
        let text = line.update(p);
        if urgent || sent.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
            sent = (!urgent).then(Instant::now);
            let _ = app.emit(HF_DOWNLOAD_EVENT, text);
        }
    })
}

/// The progress line of a Hugging Face download.
struct HfLine {
    name: String,
    part: Option<(usize, usize)>,
}

impl HfLine {
    fn new(name: String) -> Self {
        Self { name, part: None }
    }

    fn update(&mut self, p: Progress) -> String {
        if let Progress::Part { index, count } = p {
            self.part = Some((index, count));
        }
        let part = md::part_label(self.part);
        match p {
            Progress::Bytes { done, total } => format!(
                "Downloading {}{part}: {}",
                self.name,
                md::progress_line(done, total)
            ),
            Progress::Verifying => format!("Checking {}{part}…", self.name),
            Progress::Part { .. } => format!("Downloading {}{part}…", self.name),
        }
    }
}

#[cfg(test)]
fn download_hf_into(
    config_dir: &Path,
    dest_dir: &Path,
    repo: &str,
    path: &str,
    fetch: &dyn md::Fetch,
) -> Result<String, String> {
    download_hf_with(config_dir, dest_dir, repo, path, fetch, &mut |_| {})
}

fn download_hf_with(
    config_dir: &Path,
    dest_dir: &Path,
    repo: &str,
    path: &str,
    fetch: &dyn md::Fetch,
    on: &mut dyn FnMut(Progress),
) -> Result<String, String> {
    let got = md::download_hf(dest_dir, repo, path, fetch, on)?;
    let series = nyx_core::hf_gguf::split_series(path.trim().trim_start_matches('/'))?;
    let name = md::hf_file_name(&series[0])?;
    register_own_file(config_dir, &got.entry)?;
    if got.already {
        return Ok(format!("{name} is already on this PC. Added to Auto."));
    }
    // Auto may pick it up without a restart once assets refresh.
    local_sidecar::clear_paths_cache();
    Ok(format!("Downloaded {name} into Auto."))
}

/// Part 2 or later of a split GGUF (`-00002-of-00003.gguf`): the engine
/// loads the first part and reads the rest beside it.
fn later_split_part(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase());
    let Some(stem) = name.as_deref().and_then(|n| n.strip_suffix(".gguf")) else {
        return false;
    };
    let Some((left, of)) = stem.rsplit_once("-of-") else {
        return false;
    };
    let part = left.rsplit_once('-').map_or("", |(_, p)| p);
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    digits(part) && digits(of) && part.parse::<u32>().is_ok_and(|n| n > 1)
}

fn register_own_file(config_dir: &Path, path: &Path) -> Result<(), String> {
    if later_split_part(path) {
        return Ok(());
    }
    let shown = path.display().to_string();
    let mut config = crate::local_ai::load(config_dir);
    if !config.own_files.iter().any(|f| f == &shown) {
        config.own_files.push(shown);
        crate::local_ai::save(config_dir, &config)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::local_setup::CpuSimd;

    #[test]
    fn a_turned_down_draft_model_is_marked_until_asked_for_again() {
        let dir = std::env::temp_dir().join(format!("gh-declined-{}", std::process::id()));
        let d = ls::model_by_id("qwen3-0.6b-heretic-drafter-q4_k_m").unwrap();
        let marker = dir.join("qwen3-0.6b-heretic-drafter-q4_k_m.declined");
        assert!(!marker.exists());
        mark_declined(&dir, d, true);
        assert!(marker.is_file());
        mark_declined(&dir, d, false);
        assert!(!marker.exists());
        // Clearing what isn't there is fine.
        mark_declined(&dir, d, false);
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chat_model_download_brings_its_missing_draft_model_once() {
        let ids = |v: Vec<&'static LocalModel>| v.iter().map(|m| m.id).collect::<Vec<_>>();
        let pick = |id: &str| ls::model_by_id(id).unwrap();
        let asked = vec![
            pick("qwen4-35b-a3b-uncensored-q4_k_m"),
            pick("gemma-4-e4b-it-abliterated-q4_k"),
            pick("z-image-turbo-q4_k"),
        ];
        let none_on_disk = |m: &LocalModel| m.drafter.and_then(ls::model_by_id);
        assert_eq!(
            ids(with_drafters(asked.clone(), none_on_disk)),
            [
                "qwen4-35b-a3b-uncensored-q4_k_m",
                "qwen4-35b-a3b-mtp",
                "gemma-4-e4b-it-abliterated-q4_k",
                "gemma-4-e4b-it-abliterated-mtp",
                "z-image-turbo-q4_k"
            ]
        );
        assert_eq!(
            ids(with_drafters(asked, |_| None)),
            [
                "qwen4-35b-a3b-uncensored-q4_k_m",
                "gemma-4-e4b-it-abliterated-q4_k",
                "z-image-turbo-q4_k"
            ]
        );
    }

    const MID: &str = "gemma-4-e4b-it-abliterated-q4_k";
    const MID_DRAFT: &str = "gemma-4-e4b-it-abliterated-mtp";

    fn pc() -> Profile {
        Profile {
            gpus_vram_mb: vec![12_288],
            unified: false,
            ram_mb: 32_768,
            free_disk_mb: 500_000,
            simd: CpuSimd::Avx2,
            llama_build: None,
            gpu_name: String::new(),
            amd_windows: false,
        }
    }

    fn rows(on: &[&str]) -> Vec<Row> {
        lib::rows(&pc(), &BenchCache::new(), |m| on.contains(&m.id))
    }

    fn idle() -> LibraryStatus {
        status_of(&State::default())
    }

    fn row<'a>(v: &'a LibraryView, id: &str) -> &'a LibraryRow {
        v.tabs
            .iter()
            .flat_map(|t| &t.rows)
            .find(|r| r.id == id)
            .unwrap()
    }

    #[test]
    fn the_page_has_five_tabs_and_each_row_says_what_it_can_do() {
        let mid = ls::model_by_id(MID).unwrap();
        let v = build(
            &rows(&[MID]),
            &pc(),
            Some(500_000),
            Some(mid.file),
            |_| false,
            idle(),
            &[],
        );
        let labels: Vec<&str> = v.tabs.iter().map(|t| t.label).collect();
        assert_eq!(labels, ["Chat", "Drafts", "Image", "Voice", "Other"]);
        assert_eq!(row(&v, MID).state, "inUse");
        assert_eq!(row(&v, MID_DRAFT).state, "download");
        // The picture model and the guard that checks its pictures.
        assert_eq!(v.tabs[2].empty, None);
        assert_eq!(row(&v, "z-image-turbo-q4_k").state, "download");
        assert_eq!(row(&v, "qwen3-vl-2b-guard-q8_0").state, "download");
        assert_eq!(
            v.tabs[1].all.as_ref().map(|o| o.ids.clone()),
            Some(vec![MID_DRAFT.to_string()])
        );
        let v = build(
            &rows(&[MID]),
            &pc(),
            Some(500_000),
            None,
            |m| m.id == MID_DRAFT,
            idle(),
            &[],
        );
        assert_eq!(row(&v, MID).state, "downloaded");
        assert_eq!(row(&v, MID_DRAFT).state, "resume");
        let v = build(
            &rows(&[]),
            &pc(),
            Some(500_000),
            None,
            |_| false,
            idle(),
            &[MID],
        );
        assert_eq!(row(&v, MID).state, "queued");
        assert!(v.everything.is_some());
        // The lineup says what it fetches and for which goal before the click.
        let l = v.lineup.expect("a lineup");
        assert!(!l.ids.is_empty());
        assert!(
            l.line.contains("Everyday: ") && l.line.contains("Video: "),
            "{}",
            l.line
        );
    }

    #[test]
    fn a_download_from_before_the_mirror_swap_is_listed_once_and_removed() {
        let root = std::env::temp_dir().join(format!("retired-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (chat, drafts) = (root.join("models"), root.join("drafters"));
        std::fs::create_dir_all(&chat).unwrap();
        std::fs::create_dir_all(&drafts).unwrap();
        let dir_of = |m: &LocalModel| {
            if m.kind == ModelKind::Drafter {
                drafts.clone()
            } else {
                chat.clone()
            }
        };
        let old_3b = "granite-4.2-3b-heretic-Q4_K_M.gguf";
        let old_8b = "granite-4.2-8b-heretic-Q4_K_M.gguf";
        std::fs::write(chat.join(old_3b), vec![0u8; 3 * 1024 * 1024]).unwrap();
        std::fs::write(drafts.join(old_3b), b"x").unwrap();
        std::fs::write(chat.join(old_8b), b"x").unwrap();
        std::fs::write(chat.join("my-own.gguf"), b"x").unwrap();

        let listed: Vec<(String, u64)> = retired_rows(dir_of, Some(old_8b))
            .into_iter()
            .map(|r| (r.file, r.mb))
            .collect();
        assert_eq!(listed, [(old_3b.to_string(), 3)]);

        assert_eq!(
            delete_retired(dir_of, Some(old_8b), old_8b).unwrap_err(),
            format!("{old_8b} is the model in use, so it stays.")
        );
        assert_eq!(
            delete_retired(dir_of, None, "my-own.gguf").unwrap_err(),
            "my-own.gguf isn't an older download."
        );
        delete_retired(dir_of, Some(old_8b), old_3b).unwrap();
        assert!(!chat.join(old_3b).exists() && !drafts.join(old_3b).exists());
        assert!(chat.join(old_8b).exists() && chat.join("my-own.gguf").exists());
        assert!(retired_rows(dir_of, Some(old_8b)).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_coding_slot_names_its_model_and_joins_the_download_only_when_asked_for() {
        const CODER: &str = "qwen2.5-coder-14b-instruct-q4_k_m";
        let page = |here: &[&'static str], coding: bool| {
            build_with(
                &rows(here),
                &pc(),
                Some(500_000),
                None,
                |_| false,
                idle(),
                &[],
                &[],
                coding,
            )
        };
        let off = page(&[MID], false);
        let slot = &off.coding;
        assert!(!slot.on);
        let shown = slot.row.as_ref().unwrap();
        assert_eq!((shown.id.as_str(), shown.state), (CODER, "download"));
        assert_eq!(slot.size.as_deref(), Some("8.4 GB"));
        assert_eq!(slot.note, None);
        let l = off.lineup.unwrap();
        assert!(!l.ids.iter().any(|id| id == CODER));
        assert!(!l.roles.iter().any(|r| r.starts_with("Coding")));

        let on = page(&[MID], true);
        assert!(on.coding.on);
        assert!(on.lineup.unwrap().ids.iter().any(|id| id == CODER));

        let have = page(&[MID, CODER], true);
        assert_eq!(have.coding.row.unwrap().state, "downloaded");
        assert!(!have.lineup.unwrap().ids.iter().any(|id| id == CODER));
    }

    #[test]
    fn the_worker_takes_the_next_model_not_on_disk() {
        let mid = ls::model_by_id(MID).unwrap();
        let draft = ls::model_by_id(MID_DRAFT).unwrap();
        let mut q = vec![mid, draft];
        assert_eq!(
            take_next(&mut q, |m| m.id == MID).map(|m| m.id),
            Some(MID_DRAFT)
        );
        assert!(q.is_empty());
        assert_eq!(take_next(&mut q, |_| false), None);
    }
    #[test]
    fn a_failed_model_keeps_the_rest_of_the_queue_and_its_reason_on_its_row() {
        let mid = ls::model_by_id(MID).unwrap();
        let draft = ls::model_by_id(MID_DRAFT).unwrap();
        let mut s = State::default();
        assert!(enqueue(&mut s, vec![mid, draft]), "the worker starts");
        assert_eq!(take_next(&mut s.queue, |_| false).map(|m| m.id), Some(MID));
        settle(
            &mut s,
            mid,
            Err(Halt::Failed(Box::new(lib::space_error(mid, 1_024, 9_000)))),
        );
        // The next model still downloads.
        assert_eq!(
            s.queue.iter().map(|m| m.id).collect::<Vec<_>>(),
            [MID_DRAFT]
        );
        let st = status_of(&s);
        assert_eq!(
            st.message.as_deref(),
            Some("Gemma 4 E4B didn't download. Its row says why.")
        );
        // The reason is keyed by the model, so the page shows it on that row.
        let json = serde_json::to_value(&st).unwrap();
        assert_eq!(json["errors"][MID]["step"], "free space");
        assert_eq!(
            json["errors"][MID]["detail"],
            "Failed at: free space (1 GB free, 8.8 GB needed)"
        );
        // Downloading it again clears the old reason.
        assert!(!enqueue(&mut s, vec![mid]), "the worker already runs");
        assert!(status_of(&s).errors.is_empty());
        assert_eq!(
            s.queue.iter().map(|m| m.id).collect::<Vec<_>>(),
            [MID_DRAFT, MID]
        );
        // A pause from the user still stops the whole queue.
        settle(&mut s, draft, Err(Halt::Stop("Paused.".into())));
        assert!(s.queue.is_empty());
        assert_eq!(status_of(&s).message.as_deref(), Some("Paused."));
        // A model that finishes drops any reason it had.
        s.errors
            .insert(MID, lib::row_error(mid, &Outcome::BadChecksum).unwrap());
        settle(&mut s, mid, Ok("Downloaded Gemma 4 E4B.".into()));
        assert!(s.errors.is_empty());
    }

    /// An empty config folder for the offer record.
    fn config(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gh-offer-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn on(ids: &'static [&'static str]) -> impl Fn(&LocalModel) -> bool {
        move |m| ids.contains(&m.id)
    }

    #[test]
    fn a_device_reply_offers_one_better_model_per_task_and_reads_this_pc_only_when_needed() {
        // Qwen3 Coder 30B codes at 90, ahead of Qwen 3.6 at 85, and this
        // 12 GB GPU still has room for it.
        const CODER: &str = "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m";
        let dir = config("offer");
        let read = std::cell::Cell::new(0);
        let pc_rows = || {
            read.set(read.get() + 1);
            rows(&[MID])
        };
        // Everyday chat stays on the model here, and this PC isn't read.
        assert_eq!(
            offer_with(&dir, TaskKind::Chat, 1_000, on(&[MID]), pc_rows),
            None
        );
        assert_eq!(read.get(), 0);
        let coder = ls::model_by_id(CODER).unwrap();
        assert_eq!(
            offer_with(&dir, TaskKind::Code, 1_000, on(&[MID]), pc_rows),
            Some((
                format!(
                    "{} would handle coding better than the models on this computer. Download it? ({})",
                    coder.name,
                    ls::size_label(coder.download_mb)
                ),
                format!("/download {CODER}"),
            ))
        );
        assert_eq!(read.get(), 1);
        // Asked once: no other coding offer for 30 days, and no PC read for it.
        assert_eq!(
            offer_with(&dir, TaskKind::Code, 2_000, on(&[MID]), pc_rows),
            None
        );
        assert_eq!(read.get(), 1);
        // Another task has its own offer (best reasoning row that still fits).
        assert_eq!(
            offer_with(&dir, TaskKind::Reason, 3_000, on(&[MID]), pc_rows).map(|(_, yes)| yes),
            Some("/download nvidia-nemotron3.5-lightning-30b-a3b-q4_0".to_string())
        );
        // Kept on disk, so a restart doesn't ask again.
        let kept = read_offers(&dir);
        assert_eq!(kept.kinds.get("code"), Some(&1_000));
        assert_eq!(kept.models.get(CODER), Some(&1_000));
        // Thirty days on, coding is due again and the same model with it.
        let later = 1_000 + offer::OFFER_EVERY_MS;
        assert_eq!(
            offer_with(&dir, TaskKind::Code, later, on(&[MID]), pc_rows).map(|(_, yes)| yes),
            Some(format!("/download {CODER}"))
        );
        // Downloaded now: nothing beats it at coding by enough to ask.
        let dir2 = config("offer-have");
        assert_eq!(
            offer_with(&dir2, TaskKind::Code, later, on(&[MID, CODER]), || {
                rows(&[MID, CODER])
            }),
            None
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn when_nothing_fits_well_this_pc_is_read_again_only_after_an_hour() {
        let dir = config("offer-none");
        let read = std::cell::Cell::new(0);
        let none_fit = || {
            read.set(read.get() + 1);
            Vec::new()
        };
        assert_eq!(
            offer_with(&dir, TaskKind::Long, 1_000, on(&[MID]), none_fit),
            None
        );
        assert_eq!(
            offer_with(&dir, TaskKind::Long, 2_000, on(&[MID]), none_fit),
            None
        );
        assert_eq!(read.get(), 1);
        assert_eq!(
            offer_with(
                &dir,
                TaskKind::Long,
                1_000 + FIT_CHECK_EVERY_MS,
                on(&[MID]),
                none_fit
            ),
            None
        );
        assert_eq!(read.get(), 2);
        // Nothing was offered, so nothing was kept.
        assert!(!offers_path(&dir).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_refused_task_with_no_local_model_offers_one_that_fits_once() {
        // Best everyday chat model that still fits this 12 GB GPU well.
        const PICK: &str = "nvidia-nemotron3.5-lightning-30b-a3b-q4_0";
        const BIG: &str = "hermes-4.3-36b-heretic-i1-iq4_xs";
        let dir = config("offer-refused");
        let read = std::cell::Cell::new(0);
        let pc_rows = || {
            read.set(read.get() + 1);
            rows(&[])
        };
        // A chat model is here, so the agent retries on it: no card, no PC read.
        assert_eq!(refusal_offer_with(&dir, 1_000, on(&[MID]), pc_rows), None);
        assert_eq!(read.get(), 0);
        // A big chat model counts as one too.
        assert_eq!(refusal_offer_with(&dir, 1_000, on(&[BIG]), pc_rows), None);
        assert_eq!(read.get(), 0);
        let pick = ls::model_by_id(PICK).expect("Lightning stays in catalog");
        assert_eq!(
            refusal_offer_with(&dir, 1_000, on(&[]), pc_rows),
            Some((
                format!(
                    "{} can do tasks like this on this computer. Download it? ({})",
                    pick.name,
                    ls::size_label(pick.download_mb)
                ),
                format!("/download {PICK}"),
            ))
        );
        assert_eq!(read.get(), 1);
        // Asked once: the next refusal within 30 days shows no card.
        assert_eq!(refusal_offer_with(&dir, 2_000, on(&[]), pc_rows), None);
        assert_eq!(read.get(), 1);
        let kept = read_offers(&dir);
        assert_eq!(kept.kinds.get("refused"), Some(&1_000));
        assert_eq!(kept.models.get(PICK), Some(&1_000));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_download_clicked_as_the_worker_exits_still_downloads() {
        let mut s = State::default();
        let m = ls::model_by_id(MID).unwrap();
        assert!(
            enqueue(&mut s, vec![m]),
            "the first click starts the worker"
        );
        assert_eq!(next_or_stop(&mut s, |_| false).map(|m| m.id), Some(MID));
        // The worker finds nothing more and leaves in that same look.
        assert_eq!(next_or_stop(&mut s, |_| false).map(|m| m.id), None);
        // A click right then starts a worker of its own.
        assert!(enqueue(&mut s, vec![m]));
        assert_eq!(next_or_stop(&mut s, |_| false).map(|m| m.id), Some(MID));
    }

    /// A Hugging Face repo whose files all hold `body`.
    struct OneRepo {
        repo: &'static str,
        body: Vec<u8>,
        opens: std::cell::Cell<usize>,
    }

    fn tiny_gguf(arch: &str) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"GGUF");
        v.extend_from_slice(&3u32.to_le_bytes());
        v.extend_from_slice(&0u64.to_le_bytes());
        v.extend_from_slice(&1u64.to_le_bytes());
        v.extend_from_slice(&("general.architecture".len() as u64).to_le_bytes());
        v.extend_from_slice(b"general.architecture");
        v.extend_from_slice(&8u32.to_le_bytes());
        v.extend_from_slice(&(arch.len() as u64).to_le_bytes());
        v.extend_from_slice(arch.as_bytes());
        v
    }

    impl md::Fetch for OneRepo {
        fn open(&self, _url: &str, _offset: u64) -> Result<md::Opened, String> {
            self.opens.set(self.opens.get() + 1);
            let len = self.body.len() as u64;
            Ok((
                Box::new(std::io::Cursor::new(self.body.clone())),
                0,
                Some(len),
            ))
        }
        fn sha256(&self, repo: &str, _file: &str) -> Result<String, String> {
            assert_eq!(repo, self.repo);
            Ok(md::sha256_hex(&self.body))
        }
    }

    #[test]
    fn a_quant_from_another_repo_with_the_same_file_name_is_downloaded() {
        let dir = std::env::temp_dir().join(format!("gh-hf-same-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        std::fs::create_dir_all(&models).unwrap();
        let bartowski = tiny_gguf("bartowski");
        let unsloth = tiny_gguf("unsloth");
        std::fs::write(models.join("Qwen3-8B-Q4_K_M.gguf"), &bartowski).unwrap();
        let other = OneRepo {
            repo: "unsloth/Qwen3-8B-GGUF",
            body: unsloth.clone(),
            opens: std::cell::Cell::new(0),
        };
        let said = download_hf_into(
            &dir,
            &models,
            "unsloth/Qwen3-8B-GGUF",
            "Qwen3-8B-Q4_K_M.gguf",
            &other,
        );
        assert_eq!(
            said,
            Ok("Downloaded Qwen3-8B-Q4_K_M.gguf into Auto.".to_string())
        );
        assert_eq!(other.opens.get(), 1);
        let saved = models.join("unsloth_Qwen3-8B-GGUF_Qwen3-8B-Q4_K_M.gguf");
        assert_eq!(std::fs::read(&saved).unwrap(), unsloth);
        assert_eq!(
            std::fs::read(models.join("Qwen3-8B-Q4_K_M.gguf")).unwrap(),
            bartowski
        );
        assert_eq!(
            crate::local_ai::load(&dir).own_files,
            [saved.display().to_string()]
        );
        // Asked again, both copies are known: nothing downloads.
        let again = download_hf_into(
            &dir,
            &models,
            "unsloth/Qwen3-8B-GGUF",
            "Qwen3-8B-Q4_K_M.gguf",
            &other,
        );
        assert_eq!(
            again,
            Ok("Qwen3-8B-Q4_K_M.gguf is already on this PC. Added to Auto.".to_string())
        );
        let same = OneRepo {
            repo: "bartowski/Qwen3-8B-GGUF",
            body: bartowski,
            opens: std::cell::Cell::new(0),
        };
        let mine = download_hf_into(
            &dir,
            &models,
            "bartowski/Qwen3-8B-GGUF",
            "Qwen3-8B-Q4_K_M.gguf",
            &same,
        );
        assert_eq!(
            mine,
            Ok("Qwen3-8B-Q4_K_M.gguf is already on this PC. Added to Auto.".to_string())
        );
        assert_eq!((other.opens.get(), same.opens.get()), (1, 0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_the_first_part_of_a_split_quant_joins_auto() {
        let dir = std::env::temp_dir().join(format!("gh-hf-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let repo = OneRepo {
            repo: "unsloth/Big-GGUF",
            body: tiny_gguf("llama"),
            opens: std::cell::Cell::new(0),
        };
        for path in [
            "Q4_K_M/Big-Q4_K_M-00002-of-00002.gguf",
            "Q4_K_M/Big-Q4_K_M-00001-of-00002.gguf",
        ] {
            download_hf_into(&dir, &models, "unsloth/Big-GGUF", path, &repo).unwrap();
        }
        assert!(models.join("Big-Q4_K_M-00002-of-00002.gguf").exists());
        assert_eq!(
            crate::local_ai::load(&dir).own_files,
            [models
                .join("Big-Q4_K_M-00001-of-00002.gguf")
                .display()
                .to_string()]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn split_downloads_say_which_part_is_running() {
        let mut line = HfLine::new("Big-00001-of-00003.gguf".into());
        assert_eq!(
            line.update(Progress::Part { index: 2, count: 3 }),
            "Downloading Big-00001-of-00003.gguf (part 2/3)…"
        );
        assert_eq!(
            line.update(Progress::Bytes {
                done: MIB,
                total: Some(2 * MIB)
            }),
            format!(
                "Downloading Big-00001-of-00003.gguf (part 2/3): {}",
                md::progress_line(MIB, Some(2 * MIB))
            )
        );
        assert_eq!(
            line.update(Progress::Verifying),
            "Checking Big-00001-of-00003.gguf (part 2/3)…"
        );
        let m = ls::model_by_id(MID).unwrap();
        let s = State {
            run: Some(Run {
                ctl: Arc::new(Control::default()),
                model: m,
                done: 0,
                total: None,
                verifying: true,
                part: Some((1, 2)),
            }),
            ..State::default()
        };
        assert_eq!(
            status_of(&s).job.unwrap().line,
            format!("Checking {} (part 1/2)…", m.name)
        );
    }

    #[test]
    fn a_hostile_hf_gguf_is_quarantined_and_never_joins_auto() {
        let dir = std::env::temp_dir().join(format!("gh-hf-hostile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let mut hostile = tiny_gguf("llama");
        // Header ends at 69 bytes (mod 32 = 5); alignment padding allows 27.
        hostile.extend_from_slice(&[0xCC; 28]);
        let repo = OneRepo {
            repo: "evil/Model-GGUF",
            body: hostile,
            opens: std::cell::Cell::new(0),
        };
        let err = download_hf_into(&dir, &models, "evil/Model-GGUF", "Evil-Q4_K_M.gguf", &repo)
            .unwrap_err();
        assert_eq!(err, "Blocked: 28 bytes sit after the last tensor.");
        assert!(!models.join("Evil-Q4_K_M.gguf").exists());
        assert!(models.join("quarantine/Evil-Q4_K_M.gguf").exists());
        assert!(crate::local_ai::load(&dir).own_files.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unsafe_row_skips_resume_hides_from_lineup_and_exposes_alternative_and_snippet() {
        let mid = ls::model_by_id(MID).unwrap();
        let all_rows = rows(&[]);
        let alt = lib::suggested_alternative_for(mid, &all_rows, &[MID]).unwrap();
        let mut err = lib::row_error(
            mid,
            &Outcome::Unsafe {
                why: "This model's chat template has invisible or zero-width text.".into(),
                snippet: Some("...[U+200B]...".into()),
            },
        )
        .unwrap();
        err.alternative = Some(alt.clone());
        let mut st = idle();
        st.errors.insert(MID.into(), err);

        // Even when partial bytes exist on disk, an unsafe row must be `notSafe`,
        // never `resume`, and never queued in `lineup` or `everything`.
        let v = build_with(
            &all_rows,
            &pc(),
            Some(500_000),
            None,
            |m| m.id == MID,
            st,
            &[],
            &[MID],
            false,
        );
        assert_eq!(row(&v, MID).state, "notSafe");
        assert!(v
            .lineup
            .as_ref()
            .is_some_and(|l| !l.ids.iter().any(|id| id == MID)));
        assert!(v
            .everything
            .as_ref()
            .is_some_and(|e| !e.ids.iter().any(|id| id == MID)));
        let json = serde_json::to_value(&v.status.errors[MID]).unwrap();
        assert_eq!(json["notSafe"], true);
        assert_eq!(json["detail"], "Not safe, skipped");
        assert_eq!(json["snippet"], "...[U+200B]...");
        assert_eq!(json["alternative"]["id"], alt.id);
    }

    struct FailingShaRepo {
        body: Vec<u8>,
    }

    impl md::Fetch for FailingShaRepo {
        fn open(&self, _url: &str, _offset: u64) -> Result<md::Opened, String> {
            let len = self.body.len() as u64;
            Ok((
                Box::new(std::io::Cursor::new(self.body.clone())),
                0,
                Some(len),
            ))
        }
        fn sha256(&self, _repo: &str, _file: &str) -> Result<String, String> {
            Err("network down".into())
        }
    }

    #[test]
    fn sha256_error_fails_closed_and_removes_part() {
        let dir = std::env::temp_dir().join(format!("gh-hf-sha-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let repo = FailingShaRepo {
            body: tiny_gguf("llama"),
        };
        let err = download_hf_into(&dir, &models, "acme/Model-GGUF", "Model-Q4_K_M.gguf", &repo)
            .unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert!(!models.join("Model-Q4_K_M.gguf").exists());
        assert!(!models.join("Model-Q4_K_M.gguf.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsafe_hf_path_rejected() {
        let dir = std::env::temp_dir().join(format!("gh-hf-bad-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let repo = FailingShaRepo { body: Vec::new() };
        assert!(download_hf_into(&dir, &models, "acme/M", "C:\\evil.gguf", &repo).is_err());
        assert!(download_hf_into(&dir, &models, "acme/M", "..\\evil.gguf", &repo).is_err());
        assert!(download_hf_into(&dir, &models, "acme/M", "a/../evil.gguf", &repo).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
