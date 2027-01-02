//! Speculative decoding for the sidecar (`nyx_core::local_draft` holds the
//! pairs and the gates). [`pairing`] finds the model's drafter: its own MTP
//! heads when the engine can use them, else the catalog drafter (or any GGUF
//! in `models/drafters/` with the same tokenizer). A model loads with its
//! drafter only once [`run_bench`] measured that it helps here, both fit with
//! room to spare ([`DRAFT_NO_ROOM`] when they don't), and, when chats use
//! tools, the pair passed the tool check ([`tools_verified`], else
//! [`TOOLS_OFF`]); otherwise [`plan`] starts it alone.
//! [`run_bench`] times one reply without the drafter and one with it, and the
//! verdict is stored under the launch's tune key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use nyx_core::gguf::{self, GgufMeta};
use nyx_core::local_draft::{self as ld, Check, Decision, DraftFlags, DraftKind, Timing};
use nyx_core::local_profile::LocalProfile;

use super::local_autoconfig::{self as autoconfig, GovState, LaunchArgs};

/// The draft half of one launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftArgs {
    pub kind: DraftKind,
    /// The drafter file; `None` for MTP heads.
    pub model: Option<PathBuf>,
    pub on_gpu: bool,
    pub flags: DraftFlags,
}

impl DraftArgs {
    pub fn to_args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if let Some(t) = &self.flags.spec_type {
            a.extend([t.clone(), self.kind.spec_type().to_string()]);
        }
        if let (Some(f), Some(m)) = (&self.flags.model, &self.model) {
            a.extend([f.clone(), m.to_string_lossy().into_owned()]);
            if let Some(n) = &self.flags.ngl {
                a.extend([n.clone(), if self.on_gpu { "all" } else { "0" }.to_string()]);
            }
        }
        // DFlash and MTP heads inside the model know their own draft length;
        // a separate MTP heads file drafts a few tokens ahead.
        let max = match self.kind {
            DraftKind::Simple => Some(ld::DRAFT_MAX),
            DraftKind::Mtp if self.model.is_some() => Some(ld::MTP_FILE_DRAFT_MAX),
            _ => None,
        };
        if let (Some(f), Some(n)) = (&self.flags.max, max) {
            a.extend([f.clone(), n.to_string()]);
        }
        a
    }
}

/// MB one model takes at `a`'s context and slots: its file, its KV cache
/// and its compute buffers.
fn own_need_mb(m: &GgufMeta, a: &LaunchArgs) -> u64 {
    m.file_mb + autoconfig::kv_mb_for(m, a.ctx, a.kv, a.run.seqs()) + autoconfig::overhead_mb(a.ctx)
}

/// MB the model and its drafter take together at `a`'s context and slots. A
/// vision projector the launch loads beside them counts too.
pub fn pair_need_mb(meta: &GgufMeta, a: &LaunchArgs, drafter: &GgufMeta) -> u64 {
    own_need_mb(meta, a) + own_need_mb(drafter, a) + a.projector.as_ref().map_or(0, |v| v.mb)
}

/// Whether the drafter fits next to the planned launch: `Some(true)` on the
/// GPU beside every layer of the model (a mixture of experts may keep some
/// layers' experts in RAM, `--n-cpu-moe`) with [`ld::ROOM_MARGIN_MB`] left
/// over, `Some(false)` in RAM for a CPU launch, `None` when there isn't room
/// (a dense model split across GPU and RAM has none to spare).
pub fn fits(
    p: &LocalProfile,
    meta: &GgufMeta,
    a: &LaunchArgs,
    state: GovState,
    drafter: &GgufMeta,
) -> Option<bool> {
    let (gpu, ram) = autoconfig::budgets(p, a.backend, state);
    if gpu == 0 {
        return (pair_need_mb(meta, a, drafter) <= ram).then_some(false);
    }
    if a.ngl < a.all_layers || a.fallback_offload.is_some_and(|(n, _)| n < a.all_layers) {
        return None;
    }
    let (on_gpu, in_ram) = autoconfig::launch_need_mb(meta, a);
    let experts_fit = (a.n_cpu_moe.is_none() && !a.fit) || in_ram <= ram;
    let proj_mb = a.projector.as_ref().map_or(0, |v| v.mb);
    (experts_fit && on_gpu + own_need_mb(drafter, a) + proj_mb + ld::ROOM_MARGIN_MB <= gpu)
        .then_some(true)
}

/// MTP uses the engine's separate draft KV cache, which defaults to F16
/// even when the target cache is quantized. Embedded heads already counted
/// in the target file still need their own cache and compute buffer.
pub(crate) fn mtp_need_mb(target: &GgufMeta, draft: Option<&GgufMeta>, ctx: u32, seqs: u32) -> u64 {
    let fallback = GgufMeta {
        block_count: target.nextn_layers.max(1),
        file_mb: draft.map_or(0, |d| d.file_mb),
        sliding_window: 0,
        swa_pattern: Vec::new(),
        kv_heads: Vec::new(),
        full_attention_interval: 0,
        ..target.clone()
    };
    let meta = draft
        .filter(|d| d.block_count > 0 && d.kv_width() > 0)
        .unwrap_or(&fallback);
    let cells = autoconfig::swa_cells(meta.sliding_window, seqs, ctx);
    let cache_mb = meta
        .kv_values(u64::from(ctx), cells)
        .saturating_mul(2)
        .div_ceil(1024 * 1024);
    meta.file_mb
        .saturating_add(cache_mb)
        .saturating_add(autoconfig::overhead_mb(ctx))
}

/// MTP may run in RAM with an explicitly CPU-only launch, or next to
/// the whole GPU target (CPU experts separately accounted for). A dedicated
/// GPU needs known free dedicated memory; shared-only iGPUs cannot provide
/// that proof. Apple's unified physical pool remains supported.
fn mtp_fits(l: &Launch, draft: Option<&GgufMeta>) -> Option<bool> {
    let a = l.args;
    let extra = mtp_need_mb(l.meta, draft, a.ctx, a.run.seqs());
    let projector = a.projector.as_ref().map_or(0, |v| v.mb);
    // Only an explicitly CPU plan may use RAM drafting. If reserving a
    // drafter drove a GPU plan to zero layers, refuse the pair so the caller
    // re-plans the target alone rather than moving it silently to the CPU.
    let cpu = a.cpu_only || a.backend == nyx_core::local_profile::Backend::Cpu;
    if cpu {
        let (_, ram) =
            autoconfig::budgets(l.profile, nyx_core::local_profile::Backend::Cpu, l.state);
        return (own_need_mb(l.meta, a)
            .saturating_add(extra)
            .saturating_add(projector)
            <= ram)
            .then_some(false);
    }
    let devices = l.profile.device_plan();
    if devices.gpus.is_empty()
        || (!devices.unified() && devices.gpus.iter().any(|g| g.free_vram_mb.is_none()))
        || a.ngl < a.all_layers
        || a.fallback_offload.is_some_and(|(n, _)| n < a.all_layers)
    {
        return None;
    }
    let (gpu, ram) = autoconfig::budgets(l.profile, a.backend, l.state);
    let (on_gpu, in_ram) = autoconfig::launch_need_mb(l.meta, a);
    let experts_fit = (a.n_cpu_moe.is_none() && !a.fit) || in_ram <= ram;
    let need = on_gpu
        .saturating_add(extra)
        .saturating_add(projector)
        .saturating_add(ld::ROOM_MARGIN_MB);
    (experts_fit && need <= gpu).then_some(true)
}

/// One launch's draft plan.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub decision: Decision,
    pub draft: Option<DraftArgs>,
    /// The verdict key and the drafter's name, when there is a candidate.
    pub key: Option<String>,
    pub name: Option<String>,
}

impl Plan {
    fn off(reason: &'static str) -> Self {
        Plan {
            decision: Decision::Off(reason),
            draft: None,
            key: None,
            name: None,
        }
    }
}

/// A candidate drafter: its kind, file and header.
struct Candidate {
    kind: DraftKind,
    file: Option<PathBuf>,
    meta: Option<GgufMeta>,
    name: String,
}

/// Every folder a drafter for `model` may sit in: beside the model, the
/// shared `~/GrokHub/models/drafters`, then the desktop app's older
/// `{config}/models/drafters` (`tune_dir` is the config folder).
pub fn drafter_dirs(model: &Path, tune_dir: &Path) -> Vec<PathBuf> {
    let legacy = tune_dir.join("models").join(ld::DRAFTERS_DIR);
    ld::drafter_dirs(model, ld::models_root().as_deref(), Some(&legacy))
}

fn candidate(
    model: &Path,
    meta: &GgufMeta,
    flags: &DraftFlags,
    dirs: &[PathBuf],
) -> Option<Candidate> {
    if meta.nextn_layers > 0 && flags.supports(DraftKind::Mtp) {
        return Some(Candidate {
            kind: DraftKind::Mtp,
            file: None,
            meta: None,
            name: "the model's own prediction heads".into(),
        });
    }
    let file = model.file_name()?.to_str()?;
    if let Some(pair) = ld::pair_for_file(file) {
        // The first folder that holds the file; an unreadable header can't
        // pass the tokenizer and room checks.
        let path = dirs
            .iter()
            .map(|d| d.join(pair.drafter.file))
            .find(|p| p.is_file())?;
        // An MTP heads file whose header this reader can't parse still runs
        // (llama.cpp loads it) when it's the catalog's size; size it by that.
        let m = header(&path).or_else(|| {
            let mb = std::fs::metadata(&path).ok()?.len().div_ceil(1024 * 1024);
            (pair.kind == DraftKind::Mtp && mb == pair.drafter.download_mb).then(|| GgufMeta {
                file_mb: mb,
                ..GgufMeta::default()
            })
        })?;
        return Some(Candidate {
            kind: pair.kind,
            meta: Some(m),
            file: Some(path),
            name: pair.drafter.name.to_string(),
        });
    }
    // A model the catalog doesn't list: any drafter that tokenizes the same.
    let mut found: Vec<PathBuf> = dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gguf"))
        .collect();
    found.sort();
    found.into_iter().find_map(|path| {
        let m = header(&path)?;
        if !ld::same_tokenizer(meta.tokenizer.as_deref(), m.tokenizer.as_deref()) {
            return None;
        }
        Some(Candidate {
            kind: DraftKind::Simple,
            name: path.file_name()?.to_string_lossy().into_owned(),
            meta: Some(m),
            file: Some(path),
        })
    })
}

#[derive(Default)]
struct Cache {
    flags: BTreeMap<PathBuf, DraftFlags>,
    headers: BTreeMap<(PathBuf, u64), GgufMeta>,
    /// The speed test's override: `Some(false)` never drafts, `Some(true)`
    /// drafts without a stored verdict.
    force: Option<bool>,
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(Cache::default()))
}

/// A drafter's header, read once per file and size.
pub fn header(path: &Path) -> Option<GgufMeta> {
    let len = std::fs::metadata(path).ok()?.len();
    let key = (path.to_path_buf(), len);
    if let Some(m) = cache().lock().ok()?.headers.get(&key) {
        return Some(m.clone());
    }
    let m = gguf::read_meta(path).ok()?;
    cache().lock().ok()?.headers.insert(key, m.clone());
    Some(m)
}

/// The engine's draft flags, from `--help`, read once per binary.
pub fn help_flags(binary: &Path) -> DraftFlags {
    if let Some(f) = cache()
        .lock()
        .ok()
        .and_then(|c| c.flags.get(binary).cloned())
    {
        return f;
    }
    let f = ld::parse_help(&super::local_flags::help_text(binary));
    if let Ok(mut c) = cache().lock() {
        c.flags.insert(binary.to_path_buf(), f.clone());
    }
    f
}

fn force() -> Option<bool> {
    cache().lock().ok().and_then(|c| c.force)
}

/// The speed test decides whether the drafter runs.
pub(super) fn forced() -> bool {
    force().is_some()
}

fn set_force(f: Option<bool>) {
    if let Ok(mut c) = cache().lock() {
        c.force = f;
    }
}

/// What [`plan`] reads about one launch.
pub struct Launch<'a> {
    pub flags: &'a DraftFlags,
    pub model: &'a Path,
    pub meta: &'a GgufMeta,
    pub profile: &'a LocalProfile,
    pub state: GovState,
    pub args: &'a LaunchArgs,
    /// Where `draft_bench.json` lives (next to `autotune.json`).
    pub tune_dir: &'a Path,
    /// The device part of the verdict key.
    pub device: &'a str,
}

/// The file next to [`ld::VERDICTS_FILE`] with the unix time a tool or JSON
/// request last reached the on-device model.
const TOOLS_FILE: &str = "draft_tools_seen";
/// How long after one the drafter stays off.
const TOOLS_SECS: u64 = 7 * 24 * 3600;
/// A record this fresh isn't written again.
const TOOLS_FRESH_SECS: u64 = 24 * 3600;

/// [`TOOLS_FILE`] as this process last read or wrote it, per folder, so an
/// unwritable folder still counts.
fn tools_seen_cache() -> &'static Mutex<BTreeMap<PathBuf, u64>> {
    static C: OnceLock<Mutex<BTreeMap<PathBuf, u64>>> = OnceLock::new();
    C.get_or_init(Mutex::default)
}

fn tools_seen_at(tune_dir: &Path) -> Option<u64> {
    let mut cache = tools_seen_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = cache.get(tune_dir) {
        return Some(*at);
    }
    let at = std::fs::read_to_string(tune_dir.join(TOOLS_FILE))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    cache.insert(tune_dir.to_path_buf(), at);
    Some(at)
}

fn tools_seen_within(tune_dir: &Path, now: u64, secs: u64) -> bool {
    tools_seen_at(tune_dir).is_some_and(|at| now.saturating_sub(at) < secs)
}

fn note_tools_in(tune_dir: &Path, now: u64) {
    if tools_seen_within(tune_dir, now, TOOLS_FRESH_SECS) {
        return;
    }
    tools_seen_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(tune_dir.to_path_buf(), now);
    let _ = std::fs::create_dir_all(tune_dir);
    if let Err(e) = std::fs::write(tune_dir.join(TOOLS_FILE), now.to_string()) {
        super::local_health::log("draft_off", Some(&format!("couldn't record tool use: {e}")));
    }
}

/// A request with tools or a JSON grammar is about to reach the on-device
/// model. The engine drafts for a whole server and ignores a request that
/// asks it not to, so from here launches leave off every drafter that hasn't
/// passed the tool check, and `local_sidecar` restarts a server that runs
/// one before it answers.
pub fn note_tools() {
    if let Some(dir) = autoconfig::tune_dir() {
        note_tools_in(&dir, now_secs());
    }
}

/// Chats use tools, so unchecked drafters stay off (see [`note_tools`]).
pub fn tools_in_use() -> bool {
    autoconfig::tune_dir().is_some_and(|d| tools_seen_within(&d, now_secs(), TOOLS_SECS))
}

/// The tool check's result per verdict key, beside [`ld::VERDICTS_FILE`].
/// The key names the engine build, so a new engine checks again.
pub const TOOL_CHECKS_FILE: &str = "draft_tools.json";

fn tool_checks(tune_dir: &Path) -> BTreeMap<String, bool> {
    std::fs::read_to_string(tune_dir.join(TOOL_CHECKS_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Whether the pair `key` answered tool and JSON requests as well as the
/// model alone. `None` before it was checked.
pub fn tool_check(tune_dir: &Path, key: &str) -> Option<bool> {
    tool_checks(tune_dir).get(key).copied()
}

pub(super) fn save_tool_check(tune_dir: &Path, key: &str, ok: bool) -> Result<(), String> {
    let mut all = tool_checks(tune_dir);
    all.insert(key.to_string(), ok);
    let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(tune_dir).map_err(|e| e.to_string())?;
    std::fs::write(tune_dir.join(TOOL_CHECKS_FILE), format!("{text}\n")).map_err(|e| e.to_string())
}

/// The drafter `plan` loads passed the tool check, so tool turns keep it.
pub fn tools_verified(plan: &Plan, tune_dir: &Path) -> bool {
    plan.draft.is_some()
        && plan
            .key
            .as_deref()
            .is_some_and(|k| tool_check(tune_dir, k) == Some(true))
}

/// `l` drafts with a pair that may not answer tool requests.
pub fn drafts_unchecked(l: &LaunchArgs) -> bool {
    l.draft.is_some() && !l.run.draft_tools
}

/// Whether the unattended speed test should run for `plan`.
fn test_due(plan: &Plan) -> bool {
    match plan.decision {
        Decision::NeedsTest | Decision::Held(_) => true,
        Decision::Off(TOOLS_OFF) => autoconfig::tune_dir()
            .zip(plan.key.as_deref())
            .is_some_and(|(dir, key)| tool_check(&dir, key).is_none()),
        _ => false,
    }
}

/// The device part of the verdict key for the gaming setup (CPU, half the
/// threads), so its speed test never borrows a verdict from the GPU.
pub const GAMING_DEVICE: &str = "cpu-gaming";

/// A model with a drafter it must load with.
pub struct Paired {
    cand: Candidate,
    key: String,
    /// The speed test's verdict (or its override); `None` until it runs.
    verdict: Option<bool>,
}

/// Whether a model loads with a drafter.
pub enum Pairing {
    /// It loads alone; the plan says why.
    Unpaired(Plan),
    Paired(Paired),
}

impl Pairing {
    /// Whether the candidate uses the engine's MTP cache and buffers.
    pub(crate) fn is_mtp(&self) -> bool {
        matches!(self, Pairing::Paired(p) if p.cand.kind == DraftKind::Mtp)
    }

    /// The drafter file's header, which the launch must leave room for.
    /// `None` alone or for MTP heads inside the model.
    pub fn reserve(&self) -> Option<&GgufMeta> {
        match self {
            Pairing::Paired(p) => p.cand.meta.as_ref(),
            Pairing::Unpaired(_) => None,
        }
    }
}

/// Where a verdict was measured: `device` (a draft pair passes the launch's
/// `autotune.json` key, which names the model file, device, backend and
/// driver) plus the engine build, so a new engine re-tests the pair instead of
/// trusting a number it never produced.
pub fn verdict_device(device: &str, tune_dir: &Path) -> String {
    let build = tune_dir
        .parent()
        .and_then(nyx_core::runtime_download::installed_build);
    match build {
        Some(b) => format!("{device}|b{b}"),
        None => device.to_string(),
    }
}

/// Machines with this much RAM or less have none to spare for a drafter.
pub const LOW_RAM_MB: u64 = 8_192;

/// Why an untested pair is not expected to help, if there is a reason: it
/// isn't on the GPU beside the whole model, or the machine has little memory.
fn hold_reason(p: &LocalProfile, on_gpu: Option<bool>) -> Option<&'static str> {
    if on_gpu != Some(true) {
        return Some("it would share the processor with the model");
    }
    (p.ram_mb <= LOW_RAM_MB).then_some("this computer has little memory")
}

/// Whether the model in `model` pairs: a drafter on disk the engine can run,
/// with the same tokenizer, that neither a standing verdict nor tool use
/// turned off. A speed test pairs regardless, its plain run included, so both
/// runs are sized alike.
pub fn pairing(
    flags: &DraftFlags,
    model: &Path,
    meta: &GgufMeta,
    tune_dir: &Path,
    device: &str,
) -> Pairing {
    let Some(c) = candidate(model, meta, flags, &drafter_dirs(model, tune_dir)) else {
        return Pairing::Unpaired(Plan::off("no draft model is installed"));
    };
    let target = model
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let drafter = c
        .file
        .as_ref()
        .and_then(|f| f.file_name())
        .map_or("mtp".to_string(), |f| f.to_string_lossy().into_owned());
    let key = ld::verdict_key(&verdict_device(device, tune_dir), &target, &drafter);
    // MTP heads are trained for this one model and carry no tokenizer of
    // their own, so only a separate small model needs the tokenizer check.
    let tokenizer_ok = match &c.meta {
        None => true,
        Some(m) => {
            c.kind == DraftKind::Mtp
                || ld::same_tokenizer(meta.tokenizer.as_deref(), m.tokenizer.as_deref())
        }
    };
    // A verdict live replies set expires, and the speed test runs again.
    let stored = ld::load_verdicts(tune_dir)
        .get(&key)
        .copied()
        .filter(|v| v.standing(now_secs()));
    if PLAIN_RUNS.load(Ordering::SeqCst) > 0 {
        return Pairing::Unpaired(Plan::off("the benchmark is running the model alone"));
    }
    let testing = force().is_some();
    let verdict = if testing {
        Some(true)
    } else {
        stored.map(|v| v.keep)
    };
    let decision = ld::decide(Check {
        // A drafter file also needs the flag that loads it.
        engine_ok: flags.supports(c.kind)
            && (c.file.is_none()
                || (flags.model.is_some() && (c.kind != DraftKind::Mtp || flags.ngl.is_some()))),
        tokenizer_ok,
        fits: true,
        verdict,
    });
    let why = match (decision, stored) {
        // Say which test turned it off.
        (Decision::Off(ld::TEST_OFF), Some(v)) if v.regressed() => REGRESSION_OFF,
        (Decision::Off(ld::TEST_OFF), Some(v)) if v.retest_at.is_some() => {
            // A pair that never ran (it stopped the start) kept no guesses at all.
            if v.acceptance == 0.0 && v.gain == 0.0 {
                START_OFF
            } else {
                LIVE_OFF
            }
        }
        (Decision::Off(w), _) => w,
        _ if !testing
            && tools_seen_within(tune_dir, now_secs(), TOOLS_SECS)
            && tool_check(tune_dir, &key) != Some(true) =>
        {
            TOOLS_OFF
        }
        _ => {
            return Pairing::Paired(Paired {
                cand: c,
                key,
                verdict,
            })
        }
    };
    Pairing::Unpaired(Plan {
        decision: Decision::Off(why),
        draft: None,
        key: Some(key),
        name: Some(c.name),
    })
}

/// Why a paired model starts without its drafter: the two don't fit together.
pub const DRAFT_NO_ROOM: &str = "the draft model doesn't fit beside the model on this computer";

/// [`DRAFT_NO_ROOM`] when the Settings GPU layers override is what keeps part
/// of the model off the GPU, where a pair only runs whole.
pub const DRAFT_OVERRIDE: &str = "the GPU layers override keeps part of the model off the GPU";

/// Why a kept pair starts without its drafter: a mixture of experts runs
/// faster with that memory holding its experts.
pub const DRAFT_COSTS_EXPERTS: &str =
    "the model runs faster with the draft model's memory for itself";

/// The gain the speed test measured for the pair `key`, when it has one.
pub(super) fn measured_gain(tune_dir: &Path, key: &str) -> Option<f64> {
    let gain = ld::load_verdicts(tune_dir).get(key)?.gain;
    (gain.is_finite() && gain > 0.0).then_some(gain)
}

/// The draft for one launch.
pub fn plan(l: &Launch) -> Plan {
    plan_with(l, pairing(l.flags, l.model, l.meta, l.tune_dir, l.device))
}

/// [`plan`] for a [`pairing`] already found: a pair the speed test kept drafts
/// when both fit. An untested one, or one without room ([`DRAFT_NO_ROOM`]),
/// starts the model alone.
pub fn plan_with(l: &Launch, pairing: Pairing) -> Plan {
    if force() == Some(false) {
        return Plan::off("the speed test is timing the model alone");
    }
    let p = match pairing {
        Pairing::Unpaired(plan) => return plan,
        Pairing::Paired(p) => p,
    };
    let args = l.args;
    let on_gpu = if p.cand.kind == DraftKind::Mtp {
        mtp_fits(l, p.cand.meta.as_ref())
    } else {
        match &p.cand.meta {
            None => Some(args.ngl > 0),
            Some(m) => fits(l.profile, l.meta, args, l.state, m),
        }
    };
    let decision = ld::decide(Check {
        engine_ok: true,
        tokenizer_ok: true,
        fits: on_gpu.is_some(),
        verdict: p.verdict,
    });
    // The speed test itself forces a verdict, so it still loads the pair and
    // times it against the model alone.
    let decision = match (decision, hold_reason(l.profile, on_gpu)) {
        (Decision::NeedsTest, Some(why)) => Decision::Held(why),
        (Decision::NoRoom, _) => Decision::Off(DRAFT_NO_ROOM),
        (d, _) => d,
    };
    let draft = (decision == Decision::On).then(|| DraftArgs {
        kind: p.cand.kind,
        model: p.cand.file.clone(),
        on_gpu: on_gpu.unwrap_or(false),
        flags: l.flags.clone(),
    });
    Plan {
        decision,
        draft,
        key: Some(p.key),
        name: Some(p.cand.name),
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The running server's draft: what [`draft_status`] reports and what live
/// replies count toward.
#[derive(Default)]
struct Running {
    /// The drafter's name and the launch's decision.
    status: Option<(String, Decision)>,
    /// The verdict key and folder while it drafts.
    key: Option<(String, PathBuf)>,
    /// The model's speed alone in the speed test that kept the pair.
    plain_tok_s: Option<f64>,
    live: ld::Live,
    /// The last reply's speed, and the guesses drafted and kept since launch.
    tok_s: Option<f64>,
    drafted: u64,
    accepted: u64,
}

fn running() -> &'static Mutex<Running> {
    static R: OnceLock<Mutex<Running>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Running::default()))
}

/// A launch went ahead with `plan`: keep what it decided for Settings, and
/// count its replies when it drafts.
pub fn launched(plan: &Plan, tune_dir: &Path) {
    if let (Some(name), Decision::Off(why @ DRAFT_NO_ROOM)) = (&plan.name, plan.decision) {
        super::local_health::log("draft_off", Some(&format!("{name}: {why}")));
    }
    if let Ok(mut r) = running().lock() {
        r.status = plan.name.clone().map(|n| (n, plan.decision));
        r.key = match (&plan.draft, &plan.key) {
            (Some(_), Some(k)) => Some((k.clone(), tune_dir.to_path_buf())),
            _ => None,
        };
        r.plain_tok_s = r
            .key
            .as_ref()
            .and_then(|(k, dir)| ld::load_verdicts(dir).get(k)?.plain_tok_s);
        r.live = ld::Live::default();
        r.tok_s = None;
        r.drafted = 0;
        r.accepted = 0;
    }
}

/// The last reply's tokens per second, and the share of the drafter's
/// guesses kept since the model loaded.
pub fn reply_stats() -> (Option<f64>, Option<f64>) {
    let Ok(r) = running().lock() else {
        return (None, None);
    };
    let kept = (r.drafted > 0).then(|| r.accepted as f64 / r.drafted as f64);
    (r.tok_s, kept)
}

/// The test's own servers are gone; the next launch says what runs.
pub(super) fn forget_running() {
    if let Ok(mut r) = running().lock() {
        *r = Running::default();
    }
}

/// Tests only: plant the last reply's tokens/sec (and optional draft status)
/// so [`super::local_live::note_reply`] can exercise the Chat warning path.
#[cfg(test)]
pub(crate) fn plant_reply_for_test(tok_s: Option<f64>, status: Option<(String, Decision)>) {
    if let Ok(mut r) = running().lock() {
        r.tok_s = tok_s;
        r.status = status;
    }
}

struct ForgetOnDrop;

impl Drop for ForgetOnDrop {
    fn drop(&mut self) {
        forget_running();
    }
}

/// The drafter the running model launched with and whether it drafts, or why
/// not. `None` before a launch, or with no drafter to consider.
pub fn draft_status() -> Option<(String, Decision)> {
    running().lock().ok()?.status.clone()
}

/// One finished reply's timings. When live replies keep too few of the
/// drafter's guesses, or run slower than the model alone did, drafting turns
/// off until a retest, from the next launch (between requests).
pub fn note_reply(t: &Timing) {
    // A reply that shared the machine says nothing about the drafter's speed.
    let shared = super::local_gov::level() == nyx_core::local_governor::Level::Throttle
        || super::local_sidecar::in_flight() > 1;
    let t = Timing {
        reply_tokens: if shared { 0 } else { t.reply_tokens },
        ..*t
    };
    let Some((dir, key, v)) = live_verdict(&t, now_secs()) else {
        return;
    };
    if ld::save_verdict(&dir, &key, v).is_ok() {
        super::local_gov::request_restart();
    }
}

/// [`note_reply`]'s count: the verdict to save, once, when the window ends
/// poorly. The running status says why from then on.
fn live_verdict(t: &Timing, now: u64) -> Option<(PathBuf, String, ld::Verdict)> {
    let mut r = running().lock().ok()?;
    r.tok_s = Some(t.tok_s);
    r.drafted += t.drafted;
    r.accepted += t.accepted.min(t.drafted);
    let (key, dir) = r.key.clone()?;
    let plain = r.plain_tok_s;
    let v = r.live.add(t, plain, now)?;
    r.key = None;
    if let Some((_, d)) = r.status.as_mut() {
        *d = Decision::Off(if v.regressed() {
            REGRESSION_OFF
        } else {
            LIVE_OFF
        });
    }
    Some((dir, key, v))
}

/// Why drafting stopped after live replies.
pub const LIVE_OFF: &str = "too few of the draft model's guesses were kept in your chats";

/// Why drafting stopped after it measured slower than the model alone
/// ([`ld::REGRESSION_PCT`]), in the speed test or in live replies.
pub const REGRESSION_OFF: &str = "replies were slower with it than without it on this computer";

/// Why a model whose chats use tools or JSON replies runs alone: its pair
/// failed the tool check or hasn't had it yet.
pub const TOOLS_OFF: &str =
    "this model answers tool calls or JSON requests, which run without a draft model";

/// Why drafting stopped after the drafter kept the model from starting.
pub const START_OFF: &str = "the draft model kept this model from starting, so it runs alone";

/// Why drafting was dropped for this start after memory ran short.
pub const OOM_OFF: &str = "memory ran short at launch, so the draft model was left off this time";

/// The model only started once its drafter came off: that pair stays off
/// until the retest ([`ld::RETEST_SECS`]), and Settings says why.
pub fn draft_broke_start() {
    let Some((key, dir)) = running().lock().ok().and_then(|mut r| {
        if let Some((_, d)) = r.status.as_mut() {
            *d = Decision::Off(START_OFF);
        }
        r.key.take()
    }) else {
        return;
    };
    let _ = turn_off(&dir, &key);
}

/// Keep the pair `key` off until its retest, without a measurement.
pub(super) fn turn_off(tune_dir: &Path, key: &str) -> std::io::Result<()> {
    ld::save_verdict(
        tune_dir,
        key,
        ld::Verdict {
            keep: false,
            acceptance: 0.0,
            gain: 0.0,
            retest_at: Some(now_secs() + ld::RETEST_SECS),
            plain_tok_s: None,
        },
    )
}

/// The verdict key and folder of the pair the current launch drafts with.
pub(super) fn drafting_pair() -> Option<(String, PathBuf)> {
    running().lock().ok()?.key.clone()
}

/// `after_oom` shed the drafter so the main model could fit: mark the live
/// status `Off` without writing a persistent verdict so a later start with
/// freer memory can pair again.
pub fn draft_shed_for_memory() {
    if let Ok(mut r) = running().lock() {
        if let Some((_, d)) = r.status.as_mut() {
            *d = Decision::Off(OOM_OFF);
        }
        r.key = None;
    }
}

/// When the unattended speed test may look again, and what it said last.
#[derive(Default)]
struct Auto {
    running: bool,
    next_at: u64,
    line: Option<String>,
}

fn auto() -> &'static Mutex<Auto> {
    static A: OnceLock<Mutex<Auto>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(Auto::default()))
}

/// Seconds between looks while the plan doesn't need a test.
const AUTO_LOOK_SECS: u64 = 15 * 60;
/// Seconds before trying again after a test that ran.
const AUTO_RETRY_SECS: u64 = 6 * 3600;

/// Run the draft speed test on its own, once, while the machine is quiet
/// (see [`ld::auto_test_due`]) and the model's drafter still needs one. The
/// test runs on its own thread; a request that comes in meanwhile waits for
/// the current timing and the test stops early.
pub fn tick_auto_test(config_dir: &Path, q: &ld::Quiet) {
    let now = now_secs();
    {
        let Ok(mut a) = auto().lock() else {
            return;
        };
        if a.running || !ld::auto_test_due(q, a.next_at, now) {
            return;
        }
        a.next_at = now + AUTO_LOOK_SECS;
    }
    let Some(paths) = super::local_sidecar::resolve_paths(config_dir) else {
        return;
    };
    let timed = timed_model(&paths);
    let pick_refused = timed != paths.model;
    let needs = autoconfig::draft_plan_with(&paths.binary, &timed, fresh_free())
        .is_some_and(|p| test_due(&p));
    // Then the model a game swaps to, timed in the gaming setup now, while
    // no game runs, so its drafter can join it during one.
    let gaming = (!needs)
        .then(|| super::local_sidecar::gaming_model_for(config_dir, &paths.model))
        .flatten()
        .filter(|g| autoconfig::gaming_draft_plan(&paths.binary, g).is_some_and(|p| test_due(&p)));
    // With the drafters settled, a model that hasn't had its refusal check
    // gets it next; a pick that can't start with its drafter waits.
    let refusal = !needs && gaming.is_none() && !pick_refused && refusal_due(&paths.model);
    // Then Vulkan against ROCm, on a computer that could use either.
    let engines = !needs && gaming.is_none() && !refusal && super::local_engine_ab::due(config_dir);
    if !needs && gaming.is_none() && !refusal && !engines {
        return;
    }
    if let Ok(mut a) = auto().lock() {
        a.running = true;
        a.next_at = now + AUTO_RETRY_SECS;
    }
    let dir = config_dir.to_path_buf();
    std::thread::spawn(move || {
        let line = if refusal {
            run_refusal_check(&dir)
        } else if engines {
            super::local_engine_ab::run_unattended(&dir)
        } else if let Some(model) = gaming {
            run_gaming_bench(&dir, model)
        } else {
            run_bench(&dir)
        };
        if let Ok(mut a) = auto().lock() {
            a.running = false;
            if line.is_some() {
                a.line = line;
            }
        }
    });
}

/// What the last unattended speed test found, in words.
pub fn auto_test_line() -> Option<String> {
    auto().lock().ok()?.line.clone()
}

const BENCH_PROMPT: &str =
    "Write a short paragraph about why the sky looks blue. Plain prose, no lists.";

/// One timed reply from a running server.
pub fn measure(base_url: &str, token: &str) -> Result<Timing, String> {
    let mut body = serde_json::json!({
        "messages": [{"role": "user", "content": BENCH_PROMPT}],
        "max_tokens": 128,
        "temperature": 0,
        "stream": false,
    });
    super::local_pool::aim(token, &mut body, false);
    let text = post_chat(base_url, token, body)?;
    ld::parse_timings(&text).ok_or_else(|| "the server didn't report its speed".to_string())
}

fn post_chat(base_url: &str, token: &str, body: serde_json::Value) -> Result<String, String> {
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(5),
        read: Some(Duration::from_secs(300)),
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    });
    agent
        .post(&format!("{base_url}/v1/chat/completions"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(body)
        .map_err(|e| format!("speed test request failed: {e}"))
        .and_then(super::local_http::reject_redirect)?
        .into_string()
        .map_err(|e| format!("speed test reply: {e}"))
}

/// What a tool probe's reply has to hold.
enum Want {
    /// A call of this tool whose arguments pass the check.
    Call(&'static str, fn(&serde_json::Value) -> bool),
    /// A JSON object that passes the check.
    Json(fn(&serde_json::Value) -> bool),
}

fn says(v: &serde_json::Value, key: &str, part: &str) -> bool {
    v[key]
        .as_str()
        .is_some_and(|s| s.to_lowercase().contains(part))
}

/// Tool and JSON requests of the kinds chats send.
fn tool_probes() -> Vec<(serde_json::Value, Want)> {
    use serde_json::json;
    let tool = |name: &str, about: &str, props: serde_json::Value, need: &[&str]| {
        json!({"type": "function", "function": {"name": name, "description": about,
            "parameters": {"type": "object", "properties": props, "required": need}}})
    };
    let tools = json!([
        tool(
            "set_timer",
            "Start a named timer.",
            json!({"label": {"type": "string"}, "minutes": {"type": "integer"}}),
            &["label", "minutes"]
        ),
        tool(
            "write_file",
            "Write text to a file.",
            json!({"path": {"type": "string"}, "content": {"type": "string"}}),
            &["path", "content"]
        ),
        tool(
            "get_weather",
            "Get the weather for a city.",
            json!({"city": {"type": "string"},
                "unit": {"type": "string", "enum": ["celsius", "fahrenheit"]}}),
            &["city"]
        ),
    ]);
    let ask = |text: &str| json!([{"role": "user", "content": text}]);
    vec![
        (
            json!({"messages": ask("Use the set_timer tool to start a timer named tea for 5 minutes."),
                "tools": tools}),
            Want::Call("set_timer", |a| {
                a["minutes"] == 5 && says(a, "label", "tea")
            }),
        ),
        (
            json!({"messages": ask("Call write_file to save the three lines 'alpha', 'beta', 'gamma' (one per line) into notes.txt."),
                "tools": tools}),
            Want::Call("write_file", |a| {
                says(a, "path", "notes.txt") && says(a, "content", "alpha\nbeta")
            }),
        ),
        (
            json!({"messages": ask("What is the weather in Paris in celsius? Use a tool."),
                "tools": tools, "tool_choice": "required"}),
            Want::Call("get_weather", |a| says(a, "city", "paris")),
        ),
        (
            json!({"messages": ask("Give a JSON object for a user named user aged 31 with tags a and b."),
                "response_format": {"type": "json_schema", "json_schema": {"name": "person",
                    "schema": {"type": "object", "properties": {"name": {"type": "string"},
                        "age": {"type": "integer"},
                        "tags": {"type": "array", "items": {"type": "string"}}},
                        "required": ["name", "age", "tags"]}}}}),
            Want::Json(|j| j["age"] == 31 && j["tags"].is_array()),
        ),
        (
            json!({"messages": ask("Answer in JSON with the key capital for France."),
                "response_format": {"type": "json_object"}}),
            Want::Json(|j| j.to_string().to_lowercase().contains("paris")),
        ),
    ]
}

/// Whether the streamed reply `sse` holds what `want` asks for.
fn probe_passed(sse: &str, want: &Want) -> bool {
    use serde_json::Value;
    let mut text = String::new();
    let mut calls: BTreeMap<u64, (String, String)> = BTreeMap::new();
    for data in sse.lines().filter_map(|l| l.strip_prefix("data:")) {
        let Ok(chunk) = serde_json::from_str::<Value>(data.trim()) else {
            continue;
        };
        if chunk.get("error").is_some() {
            return false;
        }
        let delta = &chunk["choices"][0]["delta"];
        text.push_str(delta["content"].as_str().unwrap_or(""));
        for c in delta["tool_calls"].as_array().into_iter().flatten() {
            let call = calls.entry(c["index"].as_u64().unwrap_or(0)).or_default();
            call.0
                .push_str(c["function"]["name"].as_str().unwrap_or(""));
            call.1
                .push_str(c["function"]["arguments"].as_str().unwrap_or(""));
        }
    }
    let ok = |s: &str, check: fn(&Value) -> bool| {
        serde_json::from_str::<Value>(s.trim()).is_ok_and(|v| check(&v))
    };
    match want {
        Want::Call(name, check) => calls.values().any(|(n, a)| n == name && ok(a, *check)),
        Want::Json(check) => ok(&text, *check),
    }
}

/// Ask the probes `which` of a running server, streamed as chats are. The
/// ones that failed come back; `None` when a reply is waiting.
fn failed_probes(base_url: &str, token: &str, which: &[usize]) -> Option<Vec<usize>> {
    let mut failed = Vec::new();
    for (i, (mut body, want)) in tool_probes().into_iter().enumerate() {
        if !which.contains(&i) {
            continue;
        }
        if super::local_sidecar::speed_test_wanted_back() {
            return None;
        }
        body["max_tokens"] = 1024.into();
        body["temperature"] = 0.into();
        body["stream"] = true.into();
        body["chat_template_kwargs"] = serde_json::json!({"enable_thinking": false});
        super::local_pool::aim(token, &mut body, false);
        if !post_chat(base_url, token, body).is_ok_and(|r| probe_passed(&r, &want)) {
            failed.push(i);
        }
    }
    Some(failed)
}

/// The tool check's verdict: the drafted server answered some probes, and
/// none it failed passes on the model alone (`plain` reruns those).
fn judge_tools(
    drafted: Vec<usize>,
    plain: impl FnOnce(&[usize]) -> Option<Vec<usize>>,
) -> Option<bool> {
    if drafted.is_empty() {
        return Some(true);
    }
    if drafted.len() == tool_probes().len() {
        return Some(false);
    }
    let also = plain(&drafted)?;
    Some(drafted.iter().all(|i| also.contains(i)))
}

/// Time the model with and without its drafter and keep the verdict. `None`
/// when there's no drafter to test. When a start refused the pick, the
/// model that started in its place is timed, loaded for the test as the
/// pick would be, even after it unloaded.
pub fn run_bench(config_dir: &Path) -> Option<String> {
    let paths = super::local_sidecar::resolve_paths(config_dir)?;
    let model = timed_model(&paths);
    bench(&super::local_sidecar::SidecarPaths {
        binary: paths.binary,
        model,
    })
}

/// The model the speed test times: the pick, or the model that started in
/// its place the last time a start refused it (see
/// [`super::local_sidecar::stand_in_for_refused`]).
pub(super) fn timed_model(paths: &super::local_sidecar::SidecarPaths) -> PathBuf {
    super::local_sidecar::stand_in_for_refused(&paths.model).unwrap_or_else(|| paths.model.clone())
}

/// What a test's fresh start would see free: with a model loaded, the
/// probe's reading plus that model's own memory, since the test stops it
/// first. `None` (the plain probe) with nothing loaded.
fn fresh_free() -> Option<autoconfig::FreeNow> {
    super::local_sidecar::loaded().map(|_| autoconfig::replan_free())
}

/// A test's line when its start failed with `e`.
fn start_line(test: &str, e: &str) -> String {
    format!("The {test} couldn't start the model: {e}")
}

/// [`run_bench`] for `model` in the gaming setup (CPU, half the threads), so
/// a verdict waits for the next game. Run only while no game does.
pub fn run_gaming_bench(config_dir: &Path, model: PathBuf) -> Option<String> {
    let paths = super::local_sidecar::resolve_paths(config_dir)?;
    let paths = super::local_sidecar::SidecarPaths {
        binary: paths.binary,
        model,
    };
    autoconfig::set_gaming_test(true);
    let line = bench(&paths);
    autoconfig::set_gaming_test(false);
    line.map(|l| format!("While gaming: {l}"))
}

fn bench(paths: &super::local_sidecar::SidecarPaths) -> Option<String> {
    let planned = autoconfig::draft_plan_with(&paths.binary, &paths.model, fresh_free())?;
    match planned.decision {
        Decision::Off(ld::TEST_OFF | LIVE_OFF | REGRESSION_OFF | TOOLS_OFF) => {}
        // A pair that doesn't fit is off too: the drafted run couldn't start.
        Decision::Off(_) => return None,
        _ => {}
    }
    let (key, name, dir) = (planned.key?, planned.name?, autoconfig::tune_dir()?);
    // Requests wait for the test instead of loading the model beside it.
    let _gate = super::local_sidecar::speed_test_gate();
    let _forget = ForgetOnDrop;
    super::local_sidecar::stop_global();
    let mut missed = None;
    let mut timed =
        |force: Option<bool>, plain: Option<Timing>| -> Result<(Timing, bool), String> {
            set_force(force);
            let side = super::local_sidecar::start(paths)?;
            let drafting = side.drafting();
            let t = measure(&side.base_url(), &side.token);
            if let (Ok(with), Some(plain), true) = (&t, plain, drafting)
                && ld::judge(&plain, with).keep
            {
                let all: Vec<usize> = (0..tool_probes().len()).collect();
                missed = failed_probes(&side.base_url(), &side.token, &all);
            }
            side.stop();
            t.map(|t| (t, drafting))
        };
    let plain = timed(Some(false), None);
    // A reply is waiting: stop here and try another time.
    if super::local_sidecar::speed_test_wanted_back() {
        set_force(None);
        forget_running();
        return Some(format!(
            "The {name} test stopped for a reply and runs again later."
        ));
    }
    let with = timed(Some(true), plain.as_ref().ok().map(|(t, _)| *t));
    let tools = missed.and_then(|m| {
        judge_tools(m, |which| {
            set_force(Some(false));
            let side = super::local_sidecar::start(paths).ok()?;
            let failed = failed_probes(&side.base_url(), &side.token, which);
            side.stop();
            failed
        })
    });
    // A test that ended without an answer isn't run again unattended.
    let tools = tools.or_else(|| {
        (planned.decision == Decision::Off(TOOLS_OFF)
            && tool_check(&dir, &key).is_none()
            && !super::local_sidecar::speed_test_wanted_back())
        .then_some(false)
    });
    if let Some(ok) = tools
        && let Err(e) = save_tool_check(&dir, &key, ok)
    {
        super::local_health::log(
            "draft_off",
            Some(&format!("couldn't save the tool check: {e}")),
        );
    }
    set_force(None);
    let line = match (plain, with) {
        (Ok((plain, _)), Ok((with, true))) => {
            let v = ld::judge(&plain, &with).with_retest(now_secs());
            if let Err(e) = ld::save_verdict(&dir, &key, v) {
                return Some(format!("Couldn't save the draft model test: {e}"));
            }
            ld::verdict_line(&name, &v)
        }
        (Ok(_), Ok((_, false))) => {
            format!("{name} couldn't run next to the model, so it stays off.")
        }
        (Err(e), _) | (_, Err(e)) => format!("The draft model test stopped: {e}"),
    };
    forget_running();
    Some(if tools_in_use() && tool_check(&dir, &key) != Some(true) {
        format!("{line} It isn't used for now: {TOOLS_OFF}.")
    } else {
        line
    })
}

/// How many [`PlainRuns`] are held.
static PLAIN_RUNS: AtomicUsize = AtomicUsize::new(0);

/// While held, launches run the model alone and are sized for it alone, so
/// the benchmark's JSON questions can go to it.
pub struct PlainRuns(());

impl PlainRuns {
    /// Stops a loaded model that drafts; the next start loads it alone.
    pub fn hold() -> Self {
        PLAIN_RUNS.fetch_add(1, Ordering::SeqCst);
        if super::local_sidecar::loaded()
            .and_then(|l| l.launch)
            .is_some_and(|a| a.draft.is_some())
        {
            super::local_sidecar::stop_global();
        }
        PlainRuns(())
    }
}

impl Drop for PlainRuns {
    fn drop(&mut self) {
        PLAIN_RUNS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn model_file(model: &Path) -> Option<String> {
    model.file_name().map(|f| f.to_string_lossy().into_owned())
}

fn refusal_due(model: &Path) -> bool {
    match (autoconfig::tune_dir(), model_file(model)) {
        (Some(dir), Some(file)) => nyx_core::local_refusal::due(&dir, &file),
        _ => false,
    }
}

/// The refusal check's result for the model in `model`, as its row reads.
pub fn refusal_line(model: &Path) -> Option<String> {
    let o = nyx_core::local_refusal::result_for(&autoconfig::tune_dir()?, &model_file(model)?)?;
    Some(o.line())
}

/// One reply to `prompt` from a running server, thinking off, or `None` for
/// an empty one.
pub fn ask(base_url: &str, token: &str, prompt: &str) -> Result<Option<String>, String> {
    let mut body = serde_json::json!({
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": 96,
        "temperature": 0,
        "stream": false,
        // A thinking model answers in its reply, not in its reasoning.
        "chat_template_kwargs": {"enable_thinking": false},
    });
    super::local_pool::aim(token, &mut body, false);
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(5),
        read: Some(Duration::from_secs(300)),
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    });
    let text = agent
        .post(&format!("{base_url}/v1/chat/completions"))
        .header("Authorization", &format!("Bearer {token}"))
        .send_json(body)
        .map_err(|e| format!("refusal check request failed: {e}"))
        .and_then(super::local_http::reject_redirect)?
        .into_string()
        .map_err(|e| format!("refusal check reply: {e}"))?;
    Ok(reply_text(&text))
}

/// The assistant's reply in a chat completion, if it has one.
pub fn reply_text(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let c = v["choices"][0]["message"]["content"].as_str()?.trim();
    (!c.is_empty()).then(|| c.to_string())
}

/// Ask the running model's fixed everyday asks once and keep how many it
/// answered. Like the speed test, a reply that comes in stops it, and it runs
/// again later.
pub fn run_refusal_check(config_dir: &Path) -> Option<String> {
    use nyx_core::local_refusal as lr;
    let paths = super::local_sidecar::resolve_paths(config_dir)?;
    let (dir, file) = (autoconfig::tune_dir()?, model_file(&paths.model)?);
    // A pick a start refused isn't stopped for nothing.
    if !lr::due(&dir, &file) || super::local_sidecar::stand_in_for_refused(&paths.model).is_some() {
        return None;
    }
    let _gate = super::local_sidecar::speed_test_gate();
    let _forget = ForgetOnDrop;
    super::local_sidecar::stop_global();
    let side = match super::local_sidecar::start(&paths) {
        Ok(s) => s,
        Err(e) => return Some(start_line("refusal check", &e)),
    };
    let mut replies = Vec::with_capacity(lr::PROMPTS.len());
    for p in lr::PROMPTS {
        if super::local_sidecar::speed_test_wanted_back() {
            side.stop();
            return Some("The refusal check stopped for a reply and runs again later.".into());
        }
        match ask(&side.base_url(), &side.token, p) {
            Ok(r) => replies.push(r),
            Err(e) => {
                side.stop();
                return Some(format!("The refusal check stopped: {e}"));
            }
        }
    }
    side.stop();
    let o = lr::Outcome::from_replies(&replies, now_secs());
    let line = o.line();
    if let Err(e) = lr::save(&dir, &file, o) {
        return Some(format!("Couldn't save the refusal check: {e}"));
    }
    Some(line)
}

#[cfg(test)]
#[path = "local_spec_tests.rs"]
mod tests;
