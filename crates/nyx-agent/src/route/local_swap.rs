//! Hot-swap between the chat models on disk, and the learned idle timer.
//!
//! The Settings pick is the home model. Another downloaded chat model runs
//! instead only for a reason the running-model rows can say: the battery is
//! low, a game is running, the machine saves power or memory, less memory is
//! free than the pick needs, the pick ran out of memory at start, or the
//! computer is free and the task is hard ([`super::local_scale`]). A model in
//! use is never swapped: a request in flight keeps its model, and the swap
//! waits for the next request with nothing in flight. A step up to a bigger
//! model never makes a reply wait: the reply starts on the model that runs,
//! and the bigger one loads once the chat goes quiet. Only one model runs at
//! a time, because two models on one memory bus lose more than a third of
//! their speed. The one exception is [`super::local_pair`]'s worker, a small
//! model for helper steps that loads beside this one and takes turns with it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use nyx_core::local_facts::ToolStanding;
use nyx_core::local_setup::{self, LocalModel};
use nyx_core::local_skills::{self, TaskKind};

use super::light_start::{Start, Tier};
use super::local_autoconfig::{FreeNow, GovState, PairRefusal, Pool};
use super::local_scale::{self, ChatTier, Need, Room, Scale, Source, SpeedQuality};
use super::local_task::Marks;

/// When set, a `needs: deep-tools` heavy skill is running without a
/// LocalAnyway override: never silently stand in a weaker model.
struct RefLatch(AtomicUsize);

impl RefLatch {
    const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }

    fn set(&self, on: bool) {
        if on {
            let _ = self
                .0
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| Some(v.max(1)));
        } else {
            self.0.store(0, Ordering::SeqCst);
        }
    }

    fn get(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }

    fn arm(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn release(&self) {
        let _ = self.0.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
            Some(v.saturating_sub(1))
        });
    }
}

// When set (project chat local-only), only `use_case = coding` models may run
// or stand in — never Hermes / general chat. Thread-local so concurrent
// requests and governor background ticks never cross-contaminate.
thread_local! {
    static CODING_ONLY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static NON_CODING_ONLY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static KEEP_PICK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn latch_set(slot: &'static std::thread::LocalKey<std::cell::Cell<usize>>, on: bool) {
    slot.with(|c| {
        if on {
            c.set(c.get().max(1));
        } else {
            c.set(0);
        }
    });
}

fn latch_get(slot: &'static std::thread::LocalKey<std::cell::Cell<usize>>) -> bool {
    slot.with(|c| c.get() > 0)
}

fn latch_arm(slot: &'static std::thread::LocalKey<std::cell::Cell<usize>>) {
    slot.with(|c| c.set(c.get().saturating_add(1)));
}

fn latch_release(slot: &'static std::thread::LocalKey<std::cell::Cell<usize>>) {
    slot.with(|c| c.set(c.get().saturating_sub(1)));
}

/// When set, a `needs: deep-tools` heavy skill is running without a
/// same-capability sibling on disk; swap down on capacity (`StandIn::Tight`)
/// and fail-closed on OOM (`StandIn::OutOfMemory`) are refused so the task
/// routes cleanly instead of running a weaker model.
static HEAVY_NO_DOWNGRADE: RefLatch = RefLatch::new();

/// Pin or clear the heavy-skill no-silent-downgrade latch for this process.
pub fn set_heavy_no_downgrade(on: bool) {
    HEAVY_NO_DOWNGRADE.set(on);
}

/// True while a heavy skill must not fall back to a capacity stand-in.
pub fn heavy_no_downgrade() -> bool {
    HEAVY_NO_DOWNGRADE.get()
}

/// Clears this guard's hold on [`heavy_no_downgrade`] when dropped.
pub struct HeavyNoDowngradeGuard(bool);

impl HeavyNoDowngradeGuard {
    pub fn arm(on: bool) -> Self {
        if on {
            HEAVY_NO_DOWNGRADE.arm();
        }
        Self(on)
    }
}

impl Drop for HeavyNoDowngradeGuard {
    fn drop(&mut self) {
        if self.0 {
            HEAVY_NO_DOWNGRADE.release();
        }
    }
}

/// Pin or clear the project-chat coding-only latch for this thread.
pub fn set_coding_only(on: bool) {
    latch_set(&CODING_ONLY, on);
}

/// True while Code local-only must stay on coding-tagged models.
pub fn coding_only() -> bool {
    latch_get(&CODING_ONLY)
}

/// Clears this guard's hold on [`coding_only`] when dropped.
pub struct CodingOnlyGuard(bool);

impl CodingOnlyGuard {
    pub fn arm(on: bool) -> Self {
        if on {
            latch_arm(&CODING_ONLY);
        }
        Self(on)
    }
}

impl Drop for CodingOnlyGuard {
    fn drop(&mut self) {
        if self.0 {
            latch_release(&CODING_ONLY);
        }
    }
}

/// Pin or clear the Chat non-coding-only latch for this thread.
pub fn set_non_coding_only(on: bool) {
    latch_set(&NON_CODING_ONLY, on);
}

/// True while normal Chat must stay on non-coding local models only.
pub fn non_coding_only() -> bool {
    latch_get(&NON_CODING_ONLY)
}

/// Whether a chat's load must stay off coding models: the router didn't pick
/// one for this turn, none is pinned, and a general chat model is installed to
/// run instead.
pub(super) fn chat_avoids_coders(config_dir: &Path, requested: &str) -> bool {
    !super::local::is_coding_local_id(requested)
        && !super::local_sidecar::home_forced(config_dir)
        && (super::local_sidecar::on_disk(config_dir)
            .iter()
            .any(|(m, _)| local_setup::use_case(m.id) != local_setup::UseCase::Coding)
            || super::local_sidecar::resolve_paths(config_dir)
                .is_none_or(|p| !super::local_autoconfig::is_coding_model(&p.model)))
}

/// Clears this guard's hold on [`non_coding_only`] when dropped.
pub struct NonCodingOnlyGuard(bool);

impl NonCodingOnlyGuard {
    pub fn arm(on: bool) -> Self {
        if on {
            latch_arm(&NON_CODING_ONLY);
        }
        Self(on)
    }
}

impl Drop for NonCodingOnlyGuard {
    fn drop(&mut self) {
        if self.0 {
            latch_release(&NON_CODING_ONLY);
        }
    }
}

/// When armed, a light chat stays on the loaded home pick. Live routing no
/// longer arms this: start-light may step a heavy home down to the small
/// warm model. Tests still cover the latch.
pub fn keep_pick() -> bool {
    latch_get(&KEEP_PICK)
}

/// Holds [`keep_pick`] for the turn; cleared when dropped.
pub struct KeepPickGuard(bool);

impl KeepPickGuard {
    pub fn arm(on: bool) -> Self {
        if on {
            latch_arm(&KEEP_PICK);
        }
        Self(on)
    }
}

impl Drop for KeepPickGuard {
    fn drop(&mut self) {
        if self.0 {
            latch_release(&KEEP_PICK);
        }
    }
}

/// True when `m` is permitted under `only_coding` (or under `non_coding_only()`
/// when `only_coding` is false).
///
/// Note the semantics: when `non_coding_only()` is active and `only_coding` is
/// `false`, this returns `true` for non-coding models (`!is_coding`) and
/// `false` for coding models.
pub(super) fn coding_ok_for(m: &LocalModel, only_coding: bool) -> bool {
    let is_coding = local_setup::use_case(m.id) == local_setup::UseCase::Coding;
    if only_coding {
        is_coding
    } else if non_coding_only() {
        !is_coding
    } else {
        true
    }
}

/// True when this catalog row is permitted under the active surface latch.
fn coding_ok(m: &LocalModel) -> bool {
    coding_ok_for(m, coding_only())
}

/// True when a model file path is permitted under the active surface latch.
pub(crate) fn path_allowed(file: &Path) -> bool {
    if let Some(m) = catalog_for(file) {
        return coding_ok(m);
    }
    let is_coding = super::local_autoconfig::is_coding_model(file);
    if coding_only() {
        is_coding
    } else if non_coding_only() {
        !is_coding
    } else {
        true
    }
}

/// Why a model other than the Settings pick runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandIn {
    /// The battery is low, so the smallest model on disk runs.
    LowBattery,
    /// The Settings pick ran out of memory at start.
    OutOfMemory,
    /// A game runs: the lightest model on disk.
    Gaming,
    /// The machine saves power or memory, and the task is light.
    Lighter,
    /// Less memory is free than the pick needs right now.
    Tight,
    /// The computer is free and the task is hard: a bigger model.
    Performance,
    /// Dynamic is on and another model on disk is clearly better at this
    /// kind of task.
    BestFor(TaskKind),
    /// A chat asked for a tier in words, or is set to one: the fastest
    /// model that fits for Speed, the biggest for Performance.
    Asked(SpeedQuality, Source),
    /// A chat's newest message carries a picture, and the pick can't load
    /// its vision projector here: a model that can runs ([`vision_plan`]).
    Vision,
    /// The turn is casual or a quick question: the router starts on a light
    /// model and works up only when a turn needs more.
    StartLight,
}

/// The word a tier goes by in the chat and in Settings.
pub fn tier_word(tier: SpeedQuality) -> &'static str {
    match tier {
        SpeedQuality::Speed => "Speed",
        SpeedQuality::Balanced => "Balance",
        SpeedQuality::Quality => "Performance",
    }
}

impl StandIn {
    /// True when this stand-in is a weaker model than the Settings pick
    /// (memory, power, battery, or a game), so a `needs: deep-tools` heavy
    /// skill must confirm instead of running on it silently.
    pub fn is_capacity_downgrade(self) -> bool {
        matches!(
            self,
            StandIn::Tight
                | StandIn::OutOfMemory
                | StandIn::Lighter
                | StandIn::LowBattery
                | StandIn::Gaming
        )
    }

    /// Why this model runs, as a clause the running-model row in Settings
    /// uses (`Running {reason}.`). The chat badge (Order 0.104) shows only
    /// the model name; this reason stays on the Settings row.
    pub fn reason(self) -> String {
        let why = match self {
            StandIn::LowBattery => "a smaller model while the battery is low",
            StandIn::OutOfMemory => "a smaller model because your pick ran out of memory",
            StandIn::Gaming => "the lightest model while a game runs",
            StandIn::Lighter => "a smaller model for light tasks while the computer saves power",
            StandIn::Tight => "a smaller model because less memory is free than your pick needs",
            StandIn::Performance => {
                "a bigger model than your pick for hard tasks while the computer is free"
            }
            StandIn::BestFor(kind) => {
                return format!("a model that's stronger at {} than your pick", kind.words());
            }
            StandIn::Asked(tier, source) => {
                let how = if tier == SpeedQuality::Quality {
                    "a bigger model than your pick"
                } else {
                    "a faster model than your pick"
                };
                let why = match source {
                    Source::Words => "a chat asked for",
                    Source::Pin => "a chat is set to",
                };
                return format!("{how} because {why} {}", tier_word(tier));
            }
            StandIn::Vision => "a model that can see the picture your pick can't",
            StandIn::StartLight => "a light model for a quick turn",
        };
        why.to_string()
    }

    /// The running-model row that says why.
    pub fn line(self) -> String {
        let then = match self {
            StandIn::LowBattery => "Your pick comes back once it charges.",
            StandIn::OutOfMemory => "It tries your pick again after the next unload.",
            StandIn::Gaming => "Your pick comes back after the game.",
            StandIn::Lighter => "Hard tasks get your pick.",
            StandIn::Tight => "Your pick comes back when there's room.",
            StandIn::Performance => "It steps back down when the computer gets busy.",
            StandIn::BestFor(_) => "Turn off Dynamic to always use your pick.",
            StandIn::Asked(..) => "Other chats get your pick again.",
            StandIn::Vision => "Your pick comes back once the chat is quiet.",
            StandIn::StartLight => "A turn that needs more gets your pick.",
        };
        format!("Running {}. {then}", self.reason())
    }
}

/// A model must beat the pick (and what runs) by this many points on the
/// task's score before it swaps in: a load costs time, so the gain has to
/// be worth it.
pub const BEST_MARGIN: u8 = 8;

/// The least time between two swaps of a running model, so a battery reading
/// that flips back and forth doesn't reload the model each time.
pub const SWAP_COOLDOWN_SECS: u64 = 120;

/// A swap's lead on the task's score grows by one point for each second the
/// new model is expected to take to load ([`Now::load_ms_per_gb`]): a big
/// file has to be clearly better to be worth the wait.
pub const LOAD_MS_PER_POINT: u64 = 1_000;

/// What the idle timer needs to know to step a warm model back down.
pub struct SwapBack<'a> {
    pub running: &'a Path,
    pub on_disk: &'a [(&'static LocalModel, PathBuf)],
    pub refused: &'a [PathBuf],
    pub dynamic: bool,
    pub forced: bool,
    pub kept_loaded: bool,
    pub in_flight: usize,
    pub secs_since_swap: u64,
    /// Whole seconds since the last reply finished.
    pub secs_since_use: u64,
    /// The grace window (see `light_start::swap_back_after`).
    pub grace_secs: u64,
}

/// The lightest model on disk, once the running one is heavier than it and
/// has sat idle past its grace window; `None` while the window runs, while a
/// reply is in flight, inside the swap cooldown, or when Settings or a
/// forced model fixed the pick.
pub fn swap_back(s: &SwapBack<'_>) -> Option<PathBuf> {
    if !s.dynamic
        || s.forced
        || s.kept_loaded
        || s.in_flight > 0
        || s.secs_since_swap < SWAP_COOLDOWN_SECS
        || s.secs_since_use < s.grace_secs
    {
        return None;
    }
    let running = catalog_for(s.running)?;
    let (light, path) = s
        .on_disk
        .iter()
        .filter(|(m, p)| coding_ok(m) && !s.refused.contains(p))
        .min_by_key(|(m, _)| m.run_mb)?;
    (light.run_mb < running.run_mb).then(|| path.clone())
}

/// What the next load does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Use what runs (or start the home model when nothing does).
    Keep,
    /// Stop what runs, if anything, and start `model`.
    Load {
        model: PathBuf,
        stand_in: Option<StandIn>,
    },
    /// A bigger model fits: this request keeps what runs, and `model` loads
    /// once the chat is quiet.
    Later {
        model: PathBuf,
        stand_in: Option<StandIn>,
    },
}

/// What [`plan`] looks at.
#[derive(Debug, Clone, Copy)]
pub struct Now<'a> {
    /// The Settings pick's file.
    pub home: &'a Path,
    /// What runs, and why when it isn't the pick.
    pub loaded: Option<(&'a Path, Option<StandIn>)>,
    /// The chat models on disk, with their files.
    pub on_disk: &'a [(&'static LocalModel, PathBuf)],
    /// What runs loaded a drafter file beside it.
    pub loaded_paired: bool,
    /// Models a start refused since the last unload, still holding (see
    /// [`Refusals::holding`]): they aren't tried again yet, so a request
    /// never reloads into the same refusal.
    pub refused: &'a [PathBuf],
    pub low_battery: bool,
    /// "Keep the model loaded" is on: the pick stays, whatever happens.
    pub kept_loaded: bool,
    /// A model file was forced (`GROKHUB_LOCAL_MODEL`): nothing swaps.
    pub forced: bool,
    pub in_flight: usize,
    /// Of [`Now::in_flight`], the app's own background requests (a
    /// classify, a summary): a chat's ask doesn't wait out their turn.
    pub background_in_flight: usize,
    pub secs_since_swap: u64,
    /// What this request's task needs.
    pub need: Need,
    /// The governor and the room the machine has.
    pub scale: Scale,
    /// The kind of task this request is, when it's a reply someone reads.
    pub task: Option<TaskKind>,
    /// Dynamic is on: the best model on disk per task. Off, the pick answers
    /// everything and only a game, a low battery or too little memory swaps.
    pub dynamic: bool,
    /// What the router learned about each model's misses per task.
    pub marks: &'a Marks,
    /// The tier this chat asked for this turn, in words or by its setting.
    /// It loads now, past the cooldown and the wait for a quiet chat; only a
    /// reply in flight, Keep loaded, a forced file, a low battery and a game
    /// still win.
    pub chat: Option<ChatTier>,
    /// An explicit per-turn pick (e.g. from `local_ladder` via `LocalSource`):
    /// hot-swaps immediately past swap cooldown and quiet-chat deferral while
    /// still enforcing hardware, refusal, and surface constraints.
    pub explicit_pick: bool,
    /// What the router decided to start this turn with (see
    /// [`super::light_start`]); `None` for work that isn't a reply someone
    /// reads.
    pub start: Option<Start>,
    /// Seconds since the local model last answered anything.
    pub secs_since_use: u64,
    /// The last load this computer measured, ms per GB of model file
    /// ([`super::switch_cost::local_load_rate`]). `None` before any load:
    /// a swap then only has to beat [`BEST_MARGIN`].
    pub load_ms_per_gb: Option<u64>,
    /// The hardware tier's model ([`super::hardware_profiler`]): automatic
    /// step-ups go no bigger than it.
    pub tier_model: Option<&'static LocalModel>,
    /// The installed llama.cpp build, for the tool-call bugs it still has
    /// ([`tool_standing`]). `None` when unknown: every open bug counts.
    pub engine_build: Option<u32>,
    /// Per-conversation residency lock: keep the resident model; ignore
    /// light_start step-ups, leaving_light, best_for and Performance unless
    /// a hard override (failure / context / hardware / user pick) applies.
    pub residency_lock: bool,
}

/// Why a refused model isn't tried again yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Its start ran out of memory: held until the next unload.
    UntilUnload,
    /// The launch refused its pair: held until the next unload, a change in
    /// the governor state, or more room in the pool the pair needed.
    Pair(PairRefusal),
}

/// Models a start refused before what runs loaded. They live on the running
/// server, so the next unload drops them all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refusals {
    pub models: Vec<(PathBuf, Hold)>,
    /// When the server holding them was up (ms), so an older room reading
    /// never judges them.
    pub since_ms: u64,
}

/// What a [`Hold`] is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoldNow {
    pub state: GovState,
    /// Free memory now, with the running model's own use added back: what a
    /// fresh start would see. `None` without a reading since the server was up.
    pub free: Option<FreeNow>,
}

/// The hold still keeps the model out. A pair is released when the governor
/// state changed, or when the pool it was sized from has
/// [`local_scale::HEADROOM_MB`] more free than at the refusal. Only that
/// pool counts: more RAM never releases a pair that needed VRAM.
pub fn held(hold: &Hold, now: &HoldNow) -> bool {
    let Hold::Pair(r) = hold else {
        return true;
    };
    if r.state != now.state {
        return false;
    }
    let free = now.free.unwrap_or_default();
    let now_mb = match r.pool {
        Pool::Vram => free.vram_free_mb,
        Pool::Ram => free.ram_free_mb,
    };
    !matches!((r.free_mb, now_mb), (Some(at), Some(n)) if n >= at + local_scale::HEADROOM_MB)
}

impl Refusals {
    /// The refused models still held (see [`held`]).
    pub fn holding(&self, now: &HoldNow) -> Vec<PathBuf> {
        self.models
            .iter()
            .filter(|(_, h)| held(h, now))
            .map(|(p, _)| p.clone())
            .collect()
    }
}

/// MB `m` needs alone: a drafter that doesn't fit beside it stays off at
/// launch, so it never makes the planner pick a smaller model.
fn need(m: &LocalModel) -> u64 {
    nyx_core::local_draft::pair_mb(m, false)
}

/// `m` fits once `resident` MB are freed, with `headroom` to spare.
fn fits(m: &LocalModel, room: &Room, resident: u64, headroom: u64) -> bool {
    local_scale::fits(need(m), room, resident, headroom)
}

/// `m`'s rough speed once `resident` MB are freed.
fn speed(m: &LocalModel, room: &Room, resident: u64) -> u32 {
    local_scale::est_tok_s(m, need(m), room, resident)
}

/// `m` would split slowly between the GPU and the CPU once `resident` MB are freed.
fn slow_split(m: &LocalModel, room: &Room, resident: u64) -> bool {
    local_scale::slow_split(m, need(m), room, resident)
}

/// What runs still fits, sized by what it really loaded.
fn still_fits(n: &Now<'_>, running: &LocalModel, room: &Room) -> bool {
    let mb = nyx_core::local_draft::pair_mb(running, n.loaded_paired);
    local_scale::fits(mb, room, mb, local_scale::HEADROOM_MB)
}

/// Resolve a residency model id / path to an eligible on-disk path (or `n.home`).
fn resolve_model_on_disk(n: &Now<'_>, target_id: &str) -> Option<PathBuf> {
    let raw = target_id.trim();
    if raw.is_empty() {
        return None;
    }
    let bare = raw.strip_prefix(super::local::LOCAL_PREFIX).unwrap_or(raw);
    if let Some((_, p)) = n.on_disk.iter().find(|(m, p)| {
        !n.refused.contains(p)
            && coding_ok(m)
            && (m.id == bare
                || *p == Path::new(raw)
                || p.file_name().and_then(|f| f.to_str()) == Some(bare))
    }) {
        return Some(p.clone());
    }
    let home_path = n.home.to_path_buf();
    if !n.refused.contains(&home_path)
        && catalog_for(n.home).is_some_and(|m| m.id == bare && coding_ok(m))
    {
        return Some(home_path);
    }
    None
}

/// Recorded drop-back base model path when this turn returns from a complex step-up.
fn drop_back_target_path(n: &Now<'_>) -> Option<PathBuf> {
    let target_id = super::sticky::residency_drop_back_target()?;
    resolve_model_on_disk(n, &target_id)
}

/// Recorded resident model path when holding or cold-reloading the same resident.
fn residency_target_path(n: &Now<'_>) -> Option<PathBuf> {
    let target_id = super::sticky::residency_target()?;
    resolve_model_on_disk(n, &target_id)
}

/// True when a residency lock may be broken by a hard override this turn.
///
/// RealFailure / ContextOverflow / HardwareContention / UserPick and the
/// specialist triggers (ComplexTask, or VisionRequired when `allow_vision` is
/// true inside [`vision_plan`]) may break the lock. Ordinary [`plan`] passes
/// `allow_vision = false` so a declined vision swap never reloads a larger
/// blind home. Drop-back is handled distinctly via [`drop_back_target_path`].
fn residency_override_for(n: &Now<'_>, allow_vision: bool) -> bool {
    if !n.residency_lock {
        return true;
    }
    // Forced Settings home file = UserPick.
    if n.forced {
        return true;
    }
    // Explicit pick only when the requested home differs from what's loaded
    // (naming the resident after Router::choose is not a UserPick).
    if n.explicit_pick {
        let differs = match n.loaded {
            Some((running, _)) => running != n.home,
            None => true,
        };
        if differs {
            return true;
        }
    }
    if n.low_battery || n.scale.gaming {
        return true;
    }
    if super::sticky::residency_drop_back_target().is_some() {
        return true;
    }
    if let Some(trigger) = super::sticky::residency_lock_override() {
        if trigger.overrides_lock()
            && (allow_vision || trigger != super::sticky::SwapTrigger::VisionRequired)
        {
            return true;
        }
    }
    // Model no longer fits → hardware contention.
    if let (Some((running, _)), Some(room)) = (n.loaded, n.scale.room) {
        if let Some(m) = catalog_for(running) {
            if !still_fits(n, m, &room) {
                return true;
            }
        }
    }
    false
}

fn residency_override(n: &Now<'_>) -> bool {
    residency_override_for(n, false)
}

/// Specialist residency override currently armed for this thread, if any.
fn specialist_override() -> Option<super::sticky::SwapTrigger> {
    super::sticky::residency_lock_override().filter(|t| t.is_specialist())
}

fn is_coding_override() -> bool {
    matches!(
        specialist_override(),
        Some(super::sticky::SwapTrigger::CodingIntent)
    )
}

/// The model the next load should run.
pub fn plan(n: Now<'_>) -> Plan {
    // Background work rides on what is loaded; it never swaps a model.
    if n.need == Need::Background && n.loaded.is_some() {
        return Plan::Keep;
    }
    if keep_pick() && n.loaded == Some((n.home, None)) {
        return Plan::Keep;
    }
    // Residency lock: hold the resident model through casual/general turns.
    if n.residency_lock && n.loaded.is_some() && !residency_override(&n) {
        return Plan::Keep;
    }
    let complex_override = matches!(
        specialist_override(),
        Some(super::sticky::SwapTrigger::ComplexTask)
    );
    let coding_override = is_coding_override();
    let drop_back = super::sticky::residency_drop_back_target().is_some();
    let (target, stand_in) = target(&n);
    let Some((running, why)) = n.loaded else {
        return Plan::Load {
            model: target,
            stand_in,
        };
    };
    let running_forbidden = !n.forced && !path_allowed(running);
    let forced_mismatch = n.forced && running != target;
    let settled = running == target
        // The stand-in for a pick that ran out of memory stays until the next
        // unload, so a request doesn't retry a start that just failed. So
        // does what runs for a model a start refused, even where this
        // planner thought it fits. Never keep a model forbidden by the active
        // surface constraint (`coding_only` / `non_coding_only`), or when a
        // forced pick targets a different model.
        || (!forced_mismatch && !running_forbidden && why == Some(StandIn::OutOfMemory) && stand_in.is_none())
        || n.refused.contains(&target)
        || (!forced_mismatch
            && !running_forbidden
            && !complex_override
            && !coding_override
            && !drop_back
            && stays_big(&n, running, why, stand_in));
    // A chat's ask is the person's own word: it skips the cooldown, the wait
    // for a quiet chat and the app's own background requests, but never
    // swaps a model mid-reply. Entering or leaving the 18+ specialist, an
    // explicit ladder pick, a forced pick switch, a complex-task or prose
    // coding override or drop-back, or replacing a surface-forbidden running
    // model swaps right away too.
    let asked = n.chat.is_some();
    let leaving_adult =
        why == Some(StandIn::BestFor(TaskKind::Adult)) && n.task != Some(TaskKind::Adult);
    let entering_adult = stand_in == Some(StandIn::BestFor(TaskKind::Adult))
        && why != Some(StandIn::BestFor(TaskKind::Adult));
    let adult_boundary = leaving_adult || entering_adult;
    // A turn that needs more than Light — including an early step-up after a
    // light model refused or called no tool on a task-class turn — leaves the
    // light stand-in at once, without the swap cooldown. A Casual ↔ QuickQa
    // ↔ General flip alone never counts: those classes stay on the resident
    // light model unless a warranted trigger (structural coding, agentic /
    // hard reasoning, hardware, forced pick) already chose another stand-in.
    // Residency lock blocks the leaving_light immediate-swap bypass.
    let leaving_light = !n.residency_lock
        && why == Some(StandIn::StartLight)
        && stand_in != Some(StandIn::StartLight)
        && n.start.is_some_and(|s| {
            s.tier > Tier::Light
                && !matches!(
                    s.class,
                    super::light_start::TaskClass::Casual
                        | super::light_start::TaskClass::QuickQa
                        | super::light_start::TaskClass::General
                )
        });
    let leaving_held = leaves_held(&n, running, &target);
    // Casual hangout keeps a warm reasoner; do not force an immediate
    // leave-reasoner swap mid-chat (thinking stays off on light chat).
    let immediate_swap = asked
        || adult_boundary
        || n.explicit_pick
        || running_forbidden
        || leaving_light
        || leaving_held
        || forced_mismatch
        || complex_override
        || coding_override
        || drop_back;
    let busy = if asked
        || n.explicit_pick
        || running_forbidden
        || forced_mismatch
        || complex_override
        || coding_override
        || drop_back
    {
        replies_in_flight(&n)
    } else {
        n.in_flight
    };
    if settled || busy > 0 || (!immediate_swap && n.secs_since_swap < SWAP_COOLDOWN_SECS) {
        return Plan::Keep;
    }
    if immediate_swap {
        return Plan::Load {
            model: target,
            stand_in,
        };
    }
    let bigger = match (catalog_for(&target), catalog_for(running)) {
        (Some(t), Some(r)) => t.run_mb > r.run_mb,
        _ => false,
    };
    // A model picked for the task waits for the chat to go quiet too, so the
    // reply in hand never sits through a reload (the caller loads it now
    // when the file is already in memory).
    if bigger || matches!(stand_in, Some(StandIn::BestFor(_))) {
        return Plan::Later {
            model: target,
            stand_in,
        };
    }
    Plan::Load {
        model: target,
        stand_in,
    }
}

/// The requests in flight that are replies someone reads.
fn replies_in_flight(n: &Now<'_>) -> usize {
    n.in_flight.saturating_sub(n.background_in_flight)
}

/// A bigger model loaded for hard work stays for lighter asks in between
/// while the computer is still free and it still fits: swapping down and
/// back up would cost two loads.
fn stays_big(
    n: &Now<'_>,
    running: &Path,
    why: Option<StandIn>,
    target_why: Option<StandIn>,
) -> bool {
    if n.chat.is_some() || n.explicit_pick || target_why.is_some() || n.scale.gaming {
        return false;
    }
    let standing = |p| catalog_for(p).map(|m| tool_standing(n, m));
    if standing(running) < standing(n.home) {
        return false;
    }
    if let Some(StandIn::BestFor(prev)) = why {
        // An 18+ specialist never lingers once the turn is no longer explicit,
        // and any task specialist yields when a different non-chat task arrives
        // (such as coding when `home` itself is the coding pick).
        if prev == TaskKind::Adult || matches!(n.task, Some(k) if k != TaskKind::Chat && k != prev)
        {
            return false;
        }
        // A warm reasoner stays for everyday chat too: mid-hangout swaps break
        // engagement, and light chat turns thinking off so small talk does
        // not pay "Thought for Ns".
        // A model picked for the last task stays for everyday chat in
        // between, while it still fits: back and forth would cost two loads.
        let (Some(m), Some(home)) = (catalog_for(running), catalog_for(n.home)) else {
            return false;
        };
        if !coding_ok(m) {
            return false;
        }
        return n.dynamic
            && match n.scale.room {
                Some(room) if m.run_mb > home.run_mb => {
                    !n.scale.saving
                        && local_scale::performance_ready(&room)
                        && still_fits(n, m, &room)
                }
                Some(room) => still_fits(n, m, &room),
                None => m.run_mb <= home.run_mb,
            };
    }
    if why != Some(StandIn::Performance) {
        return false;
    }
    let (Some(room), Some(m)) = (n.scale.room, catalog_for(running)) else {
        return false;
    };
    if !coding_ok(m) {
        return false;
    }
    !n.scale.gaming
        && !n.scale.saving
        && local_scale::performance_ready(&room)
        && still_fits(n, m, &room)
}

/// The smallest chat model on disk lighter than `home`: what a game, a low
/// battery or a light ask runs on.
fn smallest_below(
    home: &LocalModel,
    on_disk: &[(&'static LocalModel, PathBuf)],
    refused: &[PathBuf],
) -> Option<PathBuf> {
    on_disk
        .iter()
        .filter(|(m, p)| m.run_mb < home.run_mb && coding_ok(m) && !refused.contains(p))
        .min_by_key(|(m, _)| m.run_mb)
        .map(|(_, p)| p.clone())
}

/// What a game swaps `home` for: the smallest model on disk below it that
/// its profile marks gaming-safe, else the smallest below it.
fn gaming_below_unrefused(
    home: &LocalModel,
    on_disk: &[(&'static LocalModel, PathBuf)],
    refused: &[PathBuf],
) -> Option<PathBuf> {
    on_disk
        .iter()
        .filter(|(m, p)| {
            m.run_mb < home.run_mb && m.profile.gaming_safe && coding_ok(m) && !refused.contains(p)
        })
        .min_by_key(|(m, _)| m.run_mb)
        .map(|(_, p)| p.clone())
        .or_else(|| smallest_below(home, on_disk, refused))
}

#[cfg(test)]
fn gaming_below(home: &LocalModel, on_disk: &[(&'static LocalModel, PathBuf)]) -> Option<PathBuf> {
    gaming_below_unrefused(home, on_disk, &[])
}

/// The model a game would swap `home` for, if one is on disk.
pub fn gaming_model(home: &Path, on_disk: &[(&'static LocalModel, PathBuf)]) -> Option<PathBuf> {
    gaming_below_unrefused(catalog_for(home)?, on_disk, &[])
}

/// Choose a surface-eligible replacement when `home` is rejected by
/// `coding_only()` or `non_coding_only()`. Routes every candidate through
/// `fits()`, `n.refused`, `n.low_battery`, `n.scale.gaming`, `chat_target`,
/// `best_for`, `Performance`, and `saving` rather than bypassing hardware or
/// safety gates.
fn surface_fallback_target(n: &Now<'_>, home_path: PathBuf) -> (PathBuf, Option<StandIn>) {
    let surface_stand_in = if coding_only() {
        StandIn::BestFor(TaskKind::Code)
    } else {
        StandIn::BestFor(TaskKind::Chat)
    };
    let resident = n
        .loaded
        .and_then(|(p, _)| catalog_for(p))
        .map_or(0, |m| nyx_core::local_draft::pair_mb(m, n.loaded_paired));
    let eligible: Vec<(&'static LocalModel, PathBuf)> = n
        .on_disk
        .iter()
        .filter(|(m, p)| {
            coding_ok(m)
                && !n.refused.contains(p)
                && n.scale.room.is_none_or(|room| fits(m, &room, resident, 0))
        })
        .cloned()
        .collect();
    if eligible.is_empty() {
        return (home_path, Some(StandIn::Tight));
    }
    if n.low_battery {
        if let Some((_, p)) = eligible.iter().min_by_key(|(m, _)| m.run_mb) {
            return (p.clone(), Some(StandIn::LowBattery));
        }
    }
    if n.scale.gaming {
        if let Some((_, p)) = eligible
            .iter()
            .filter(|(m, _)| m.profile.gaming_safe)
            .min_by_key(|(m, _)| m.run_mb)
            .or_else(|| eligible.iter().min_by_key(|(m, _)| m.run_mb))
        {
            return (p.clone(), Some(StandIn::Gaming));
        }
    }
    if n.kept_loaded {
        if let Some((running, _)) = n.loaded {
            if eligible.iter().any(|(_, p)| p == running) {
                return (running.to_path_buf(), Some(surface_stand_in));
            }
        }
        let (_, p) = eligible
            .iter()
            .max_by_key(|(m, _)| m.run_mb)
            .expect("non-empty eligible");
        return (p.clone(), Some(surface_stand_in));
    }
    let (eff_home, eff_path) = eligible
        .iter()
        .max_by_key(|(m, _)| m.run_mb)
        .expect("non-empty eligible")
        .clone();
    if let Some((tier, source)) = n.chat {
        if let Some((p, why)) = chat_target(n, eff_home, tier, source, resident, coding_only()) {
            return (p, why.or(Some(surface_stand_in)));
        }
    } else if n.dynamic {
        if let Some(kind) = n.task {
            if let Some((p, why)) = best_for(n, eff_home, kind, resident) {
                return (p, why.or(Some(surface_stand_in)));
            }
        }
    }
    if n.chat.is_none() && n.scale.saving && n.dynamic {
        let lighter = match n.need {
            Need::Hard => None,
            Need::Light | Need::Background => eligible
                .iter()
                .min_by_key(|(m, _)| m.run_mb)
                .filter(|(_, p)| *p != eff_path)
                .map(|(_, p)| p.clone()),
            Need::Normal => eligible
                .iter()
                .filter(|(m, _)| m.run_mb * 2 <= eff_home.run_mb)
                .max_by_key(|(m, _)| m.run_mb)
                .map(|(_, p)| p.clone()),
        };
        if let Some(p) = lighter {
            return (p, Some(StandIn::Lighter));
        }
    }
    (eff_path, Some(surface_stand_in))
}

/// The model this request should run on, and why when it isn't the pick.
fn target(n: &Now<'_>) -> (PathBuf, Option<StandIn>) {
    target_with(n, false)
}

fn target_with(n: &Now<'_>, allow_vision: bool) -> (PathBuf, Option<StandIn>) {
    let home_path = n.home.to_path_buf();
    if n.forced {
        return (home_path, None);
    }
    // Residency lock: no light_start step-ups, best_for, or Performance.
    if n.residency_lock && !residency_override_for(n, allow_vision) {
        if let Some((running, why)) = n.loaded {
            return (running.to_path_buf(), why);
        }
        if let Some(target_path) = residency_target_path(n) {
            let why = (target_path != home_path).then_some(StandIn::StartLight);
            return (target_path, why);
        }
        return (home_path, None);
    }
    // An 18+ or refusal-prone turn goes by what the job needs, not by the
    // pick: a home that is not in the dedicated uncensored catalog subset
    // hands it to the best dedicated model on disk, even with Keep loaded
    // or Dynamic off. With none dedicated, any abliterated build is the
    // fallback. With none on disk the route says so first
    // (`super::adult::no_local_notice`).
    if n.task == Some(TaskKind::Adult) && (!dedicated_uncensored(n.home) || !path_allowed(n.home)) {
        if let Some(p) = best_uncensored(n) {
            return (p, Some(StandIn::BestFor(TaskKind::Adult)));
        }
    }
    let surface_restricted = coding_only() || non_coding_only();
    let home_cat = catalog_for(n.home);
    let home_allowed = match home_cat {
        Some(h) => coding_ok(h),
        None => !surface_restricted || path_allowed(n.home),
    };
    // Enforce coding_only() and non_coding_only() BEFORE the kept_loaded
    // early return so surface boundaries never leak a disallowed pick.
    if !home_allowed {
        return surface_fallback_target(n, home_path);
    }
    if n.kept_loaded {
        return (home_path, None);
    }
    let Some(home) = home_cat else {
        return (home_path, None);
    };
    let smallest = || smallest_below(home, n.on_disk, n.refused);
    if n.low_battery {
        if let Some(p) = smallest() {
            return (p, Some(StandIn::LowBattery));
        }
    }
    if n.scale.gaming {
        return gaming_below_unrefused(home, n.on_disk, n.refused)
            .map_or((home_path, None), |p| (p, Some(StandIn::Gaming)));
    }
    // Distinct drop-back action after a complex step-up settles: return to the
    // recorded base model before any specialist/best_for/start_light selection.
    if n.chat.is_none() {
        if let Some(base_path) = drop_back_target_path(n) {
            let why = (base_path != home_path).then_some(StandIn::StartLight);
            return (base_path, why);
        }
    }
    // From here a code task only moves to models whose tool calls hold up;
    // the step-down for a pick that doesn't fit may still use any of them.
    let everything = n.on_disk;
    let kept = code_candidates(n, home);
    let narrowed = Now {
        on_disk: kept.as_deref().unwrap_or(everything),
        ..*n
    };
    let n = &narrowed;
    let smallest = || smallest_below(home, n.on_disk, n.refused);
    // Stopping what runs frees its drafter too, when it loaded one.
    let resident = n
        .loaded
        .and_then(|(p, _)| catalog_for(p))
        .map_or(0, |m| nyx_core::local_draft::pair_mb(m, n.loaded_paired));
    // A chat's tier replaces the automatic pick (the task's best model, a
    // step up for hard work, a lighter one while saving power); only the
    // walk down for a pick that doesn't fit is left after it.
    let auto = n.chat.is_none();
    if let Some((tier, source)) = n.chat {
        if let Some(p) = chat_target(n, home, tier, source, resident, coding_only()) {
            return p;
        }
    } else if n.dynamic {
        // CodingIntent residency override: step up to the best capable coding
        // model installed on disk (catalog skill + fit + speed, honoring
        // code_candidates tool-standing rules), or stay on resident if none.
        if is_coding_override() {
            return coding_specialist_target(n, home, resident);
        }
        if let Some(kind) = n.task {
            if let Some(p) = best_for(n, home, kind, resident) {
                return p;
            }
        }
        // ComplexTask residency override: step up to the strongest fitting
        // installed model by catalog skill + measured speed/fit (no hardcodes).
        if matches!(
            specialist_override(),
            Some(super::sticky::SwapTrigger::ComplexTask)
        ) {
            if let Some(p) = best_for(n, home, TaskKind::Reason, resident) {
                return p;
            }
            if let Some(room) = n.scale.room {
                if local_scale::performance_ready(&room) {
                    let bigger = n
                        .on_disk
                        .iter()
                        .filter(|(m, p)| {
                            m.run_mb > home.run_mb && coding_ok(m) && !n.refused.contains(p)
                        })
                        .filter(|(m, _)| within_tier(n, m))
                        .filter(|(m, _)| fits(m, &room, resident, local_scale::HEADROOM_MB))
                        .filter(|(m, _)| {
                            speed(m, &room, resident) >= local_scale::PERFORMANCE_FLOOR_TOK_S
                        })
                        .max_by(|(a, _), (b, _)| {
                            task_score(n, a, TaskKind::Reason)
                                .cmp(&task_score(n, b, TaskKind::Reason))
                                .then(b.run_mb.cmp(&a.run_mb))
                        });
                    if let Some((_, p)) = bigger {
                        return (p.clone(), Some(StandIn::Performance));
                    }
                }
            }
        }
    }
    if auto && n.dynamic {
        // Specialist overrides never fall through to StartLight during their
        // own selection path, but a declined vision swap (allow_vision = false)
        // preserves StartLight instead of reloading a larger blind home.
        let skip_start_light = matches!(
            specialist_override(),
            Some(
                super::sticky::SwapTrigger::ComplexTask | super::sticky::SwapTrigger::CodingIntent
            )
        ) || (allow_vision
            && matches!(
                specialist_override(),
                Some(super::sticky::SwapTrigger::VisionRequired)
            ));
        if !skip_start_light {
            if let Some(p) = start_light(n, home, &smallest) {
                return (p, Some(StandIn::StartLight));
            }
        }
    }
    if let Some(room) = n.scale.room {
        if auto
            && n.dynamic
            && n.need == Need::Hard
            && !n.scale.saving
            && local_scale::performance_ready(&room)
        {
            let bigger = n
                .on_disk
                .iter()
                .filter(|(m, p)| m.run_mb > home.run_mb && coding_ok(m) && !n.refused.contains(p))
                .filter(|(m, _)| within_tier(n, m))
                .filter(|(m, _)| fits(m, &room, resident, local_scale::HEADROOM_MB))
                .filter(|(m, _)| speed(m, &room, resident) >= local_scale::PERFORMANCE_FLOOR_TOK_S)
                .max_by_key(|(m, _)| m.run_mb);
            if let Some((_, p)) = bigger {
                return (p.clone(), Some(StandIn::Performance));
            }
        }
        // A pick that doesn't fit with its drafter gives way to the largest
        // smaller model that fits with its own (or alone, without one).
        // Under Dynamic, so does a pick that would split slowly between the
        // GPU and the CPU: the step-down stays on the GPU too. A pinned pick
        // (Dynamic off) keeps its split and gets a warning instead.
        // A heavy skill without LocalAnyway never takes that silent step-down.
        // Code local-only only steps to another coding-tagged model.
        let fits_home = fits(home, &room, resident, 0);
        let slow = auto && n.dynamic && slow_split(home, &room, resident);
        if !fits_home || (slow && !heavy_no_downgrade()) {
            if heavy_no_downgrade() {
                return (home_path, Some(StandIn::Tight));
            }
            let fitting = everything
                .iter()
                .filter(|(m, p)| m.run_mb < home.run_mb && coding_ok(m) && !n.refused.contains(p))
                .filter(|(m, _)| fits(m, &room, resident, 0))
                .filter(|(m, _)| !slow || !slow_split(m, &room, resident))
                .max_by_key(|(m, _)| (tool_standing(n, m), m.run_mb));
            if let Some((_, p)) = fitting {
                return (p.clone(), Some(StandIn::Tight));
            }
            if coding_only() && !fits_home {
                return (home_path, Some(StandIn::Tight));
            }
        }
    }
    if auto && n.scale.saving && n.dynamic {
        let lighter = match n.need {
            Need::Hard => None,
            Need::Light | Need::Background => smallest(),
            Need::Normal => n
                .on_disk
                .iter()
                .filter(|(m, p)| {
                    m.run_mb * 2 <= home.run_mb && coding_ok(m) && !n.refused.contains(p)
                })
                .max_by_key(|(m, _)| m.run_mb)
                .map(|(_, p)| p.clone()),
        };
        if let Some(p) = lighter {
            return (p, Some(StandIn::Lighter));
        }
    }
    (home_path, None)
}

/// True when a catalog row is fine for casual / Light-start chat: not a
/// Reasoning variant (those add thinking latency and flap VRAM).
fn casual_ok(m: &LocalModel) -> bool {
    // Leave Reasoning variants; coding specialists stay eligible for warm
    // reuse. Cold picks prefer Chat-surface via pick_fastest_casual.
    coding_ok(m) && !super::local_ladder::is_reasoning_local(m.id)
}

/// Fastest casual-capable model on disk at or below `home` (by catalog
/// speed, then lighter). Used by Light-start so a cold casual turn starts
/// on the everyday chat model.
fn fastest_casual_below(
    home: &LocalModel,
    on_disk: &[(&'static LocalModel, PathBuf)],
    refused: &[PathBuf],
) -> Option<PathBuf> {
    let ids: Vec<&str> = on_disk
        .iter()
        .filter(|(m, p)| {
            (m.run_mb <= home.run_mb || m.id == home.id) && casual_ok(m) && !refused.contains(p)
        })
        .map(|(m, _)| m.id)
        .collect();
    let pick = super::local_ladder::pick_fastest_casual(&ids)?;
    on_disk
        .iter()
        .find(|(m, _)| m.id == pick)
        .map(|(_, p)| p.clone())
}

/// The model a Light-tier turn runs on: a model already warm and lighter
/// than the pick, else the pick itself while it is still inside its grace
/// window (a swap down and back up would cost two loads), else the lightest
/// model on disk. `None` for any other tier, so the pick and the
/// Performance step-up decide as before.
///
/// Casual / quick-QA Light turns never keep a warm Reasoning model through
/// grace: they step to the fastest capable everyday chat model instead.
fn start_light(
    n: &Now<'_>,
    home: &LocalModel,
    smallest: &dyn Fn() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let start = n.start.filter(|s| s.tier == Tier::Light)?;
    let casual_turn = matches!(
        start.class,
        super::light_start::TaskClass::Casual | super::light_start::TaskClass::QuickQa
    );
    let casual_pick = || {
        if casual_turn {
            fastest_casual_below(home, n.on_disk, n.refused).or_else(smallest)
        } else {
            smallest()
        }
    };
    if let Some((running, _)) = n.loaded {
        let running_m = catalog_for(running);
        let running_reasoner =
            running_m.is_some_and(|m| super::local_ladder::is_reasoning_local(m.id));
        // Casual stickiness: keep a warm chat-capable model, including a
        // reasoner already answering hangout turns. Light chat disables
        // thinking so small talk does not pay "Thought for Ns".
        if casual_turn
            && running_m.is_some_and(|m| {
                coding_ok(m)
                    && super::local_ladder::can_chat(m.id)
                    && !n.refused.contains(&running.to_path_buf())
            })
        {
            return Some(running.to_path_buf());
        }
        let lighter_warm = running_m.is_some_and(|m| {
            m.run_mb < home.run_mb
                && coding_ok(m)
                && (!casual_turn || casual_ok(m) || running_reasoner)
                && !n.refused.contains(&running.to_path_buf())
                && tool_standing(n, m) >= tool_standing(n, home)
        });
        if lighter_warm {
            return Some(running.to_path_buf());
        }
        // Casual stickiness: keep the warm model when it already is the
        // fastest casual target (near-tie / session affinity).
        if casual_turn {
            if let Some(target) = casual_pick() {
                if running == target.as_path() {
                    return Some(running.to_path_buf());
                }
            }
        }
        if n.secs_since_use < start.grace_secs {
            return None;
        }
    } else if casual_turn && home_is_reasoner(home) {
        // Cold start: home is a reasoner and nothing is warm — pick everyday chat.
        return casual_pick();
    }
    casual_pick()
}

fn home_is_reasoner(home: &LocalModel) -> bool {
    super::local_ladder::is_reasoning_local(home.id)
}

/// The model a chat's tier runs on, when it isn't the walk's to decide:
/// - Speed: the fastest model at or below the pick that fits with its
///   drafter (on a tie, the lighter one). The pick itself means no stand-in.
/// - Performance: the biggest model above the pick that fits with its
///   drafter and headroom and still runs at
///   [`local_scale::PERFORMANCE_FLOOR_TOK_S`], on battery or a busy CPU too.
///   It needs a room reading.
/// - Balance: none, so the pick runs (or the walk steps down).
fn chat_target(
    n: &Now<'_>,
    home: &LocalModel,
    tier: SpeedQuality,
    source: Source,
    resident: u64,
    only_coding: bool,
) -> Option<(PathBuf, Option<StandIn>)> {
    let room = n.scale.room;
    let (m, p) = match tier {
        SpeedQuality::Balanced => return None,
        SpeedQuality::Speed => {
            let rate = |m: &LocalModel| match &room {
                Some(r) => speed(m, r, resident),
                None => m.tok_s.cpu,
            };
            n.on_disk
                .iter()
                .filter(|(m, p)| {
                    m.run_mb <= home.run_mb
                        && coding_ok_for(m, only_coding)
                        && !n.refused.contains(p)
                })
                .filter(|(m, _)| room.is_none_or(|r| fits(m, &r, resident, 0)))
                .max_by(|(a, _), (b, _)| rate(a).cmp(&rate(b)).then(b.run_mb.cmp(&a.run_mb)))?
        }
        // A low battery still wins over a Performance ask: nothing bigger
        // loads, even with no smaller model to stand in.
        SpeedQuality::Quality if n.low_battery => return None,
        SpeedQuality::Quality => {
            let room = room?;
            n.on_disk
                .iter()
                .filter(|(m, p)| {
                    m.run_mb > home.run_mb
                        && coding_ok_for(m, only_coding)
                        && !n.refused.contains(p)
                })
                .filter(|(m, _)| fits(m, &room, resident, local_scale::HEADROOM_MB))
                .filter(|(m, _)| speed(m, &room, resident) >= local_scale::PERFORMANCE_FLOOR_TOK_S)
                .max_by_key(|(m, _)| m.run_mb)?
        }
    };
    let why = (m.id != home.id).then_some(StandIn::Asked(tier, source));
    Some((p.clone(), why))
}

/// Chat and reasoning models past the tier's model stay out of automatic
/// step-ups; specialist models have their own sizes.
fn within_tier(n: &Now<'_>, m: &LocalModel) -> bool {
    let Some(tier) = n.tier_model else {
        return true;
    };
    m.run_mb <= tier.run_mb
        || !matches!(
            local_setup::use_case(m.id),
            local_setup::UseCase::GeneralChat | local_setup::UseCase::Reasoning
        )
}

/// MB `m` needs with its vision projector beside it, from the catalog.
fn vision_mb(m: &LocalModel) -> u64 {
    let projector = m
        .projector
        .and_then(local_setup::model_by_id)
        .map_or(0, |v| v.run_mb);
    need(m) + projector
}

/// What a picture loads: the chat's newest message carries a picture the
/// running launch can't see, so the model [`plan`] aims at loads with its
/// vision projector when it can (`seeing` holds the ids of the models on
/// disk whose projector this engine loads), else the biggest smaller one
/// that can and fits with its drafter and projector. `None` loads nothing
/// for the picture: it is read as a note, and [`plan`] decides as usual.
///
/// A reply in flight keeps its model. Keep loaded and a forced file keep
/// the pick, which may load its own projector. A low battery or a game
/// chose the model: only that one may load one. Models a start refused
/// aren't tried. A picture loads now, past the cooldown and the wait for a
/// quiet chat, like an ask; the pick comes back once the chat is quiet.
pub fn vision_plan(n: &Now<'_>, seeing: &[&'static str]) -> Option<Plan> {
    // The optional vision helper describes the picture for a blind actor, so
    // a picture does not load a seeing model while the helper is on.
    if super::local_vision::helper_enabled() {
        return None;
    }
    vision_plan_with(n, seeing, coding_only())
}

/// [`vision_plan`] where a model the catalog doesn't list may load its own
/// projector when the turn aims at it and `added_sees` says it has one.
pub fn vision_plan_added(
    n: &Now<'_>,
    seeing: &[&'static str],
    added_sees: &dyn Fn(&Path) -> bool,
) -> Option<Plan> {
    if super::local_vision::helper_enabled() {
        return None;
    }
    let target = if n.kept_loaded || n.forced {
        n.home.to_path_buf()
    } else {
        target_with(n, true).0
    };
    let added = (catalog_for(&target).is_none() && added_sees(&target)).then_some(target);
    vision_plan_for(n, seeing, coding_only(), added.as_deref())
}

fn vision_plan_with(n: &Now<'_>, seeing: &[&'static str], only_coding: bool) -> Option<Plan> {
    vision_plan_for(n, seeing, only_coding, None)
}

fn vision_plan_for(
    n: &Now<'_>,
    seeing: &[&'static str],
    only_coding: bool,
    added: Option<&Path>,
) -> Option<Plan> {
    if n.in_flight > 0 && n.loaded.is_some() {
        return None;
    }
    // Residency lock blocks vision swaps unless VisionRequired (or another
    // hard override) is armed for this turn.
    if n.residency_lock && !residency_override_for(n, true) {
        return None;
    }
    let sees =
        |p: &Path| added == Some(p) || catalog_for(p).is_some_and(|m| seeing.contains(&m.id));
    let load = |model: PathBuf, stand_in: Option<StandIn>| Some(Plan::Load { model, stand_in });
    if n.kept_loaded || n.forced {
        return if sees(n.home) {
            load(n.home.to_path_buf(), None)
        } else {
            None
        };
    }
    let (target, why) = target_with(n, true);
    let free_to_load = |p: &Path| !n.refused.iter().any(|r| r == p);
    if n.low_battery || n.scale.gaming {
        return if sees(&target) && free_to_load(&target) {
            load(target, why)
        } else {
            None
        };
    }
    if added == Some(target.as_path()) && free_to_load(&target) {
        return load(target, why);
    }
    let t = catalog_for(&target)?;
    // Stopping what runs frees its drafter too, when it loaded one.
    let resident = n
        .loaded
        .and_then(|(p, _)| catalog_for(p))
        .map_or(0, |m| nyx_core::local_draft::pair_mb(m, n.loaded_paired));
    let fits = |m: &LocalModel| {
        n.scale
            .room
            .is_none_or(|room| local_scale::fits(vision_mb(m), &room, resident, 0))
    };
    if sees(&target) && free_to_load(&target) && fits(t) {
        return load(target, why);
    }
    // Best vision-capable installed model by catalog capability + fit + speed
    // (lighter preferred on a score tie). No hardcoded model ids.
    let (m, p) = n
        .on_disk
        .iter()
        .filter(|(m, p)| seeing.contains(&m.id) && free_to_load(p) && coding_ok_for(m, only_coding))
        .filter(|(m, _)| fits(m))
        .max_by(|(a, _), (b, _)| {
            let room = n.scale.room.as_ref();
            let sa = room.map_or(0, |r| speed(a, r, resident));
            let sb = room.map_or(0, |r| speed(b, r, resident));
            sa.cmp(&sb)
                .then(a.run_mb.cmp(&b.run_mb))
                .then(b.id.cmp(a.id))
        })?;
    let home = catalog_for(n.home).map(|h| h.id);
    load(p.clone(), (home != Some(m.id)).then_some(StandIn::Vision))
}

/// The model [`plan`] aims this request at, whether or not it loads now:
/// what an ask's [`AskOutcome::Got`] means runs.
pub fn target_model(n: &Now<'_>) -> PathBuf {
    target(n).0
}

/// Why a chat's ask didn't get its tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// No faster (Speed) or bigger (Performance) model fits right now, or the
    /// pick doesn't (Balance).
    NoRoom,
    /// Another chat's reply was running on the model, so it stayed. A
    /// chat's setting loads with its next reply; words asked only this one.
    Busy(Source),
    /// The battery is low: Performance loads nothing bigger.
    LowBattery,
    /// Keep loaded is on: the pick stays.
    KeptLoaded,
    /// A model file was forced (`GROKHUB_LOCAL_MODEL`): nothing swaps.
    Forced,
}

/// What came of a chat's ask, for the line under its reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskOutcome {
    /// The plan aims at the tier's model ([`target_model`]). The launch may
    /// still step it down: the line checks what runs ([`super::local_live::settle`]).
    Got(SpeedQuality, Source),
    Refused(SpeedQuality, Refused),
}

/// What [`plan`] does with this request's ask, if it made one. `None` when
/// it made none, or when a low battery, a game or too little memory chose
/// the model: their own line says why.
pub fn ask_outcome(n: &Now<'_>) -> Option<AskOutcome> {
    let (tier, source) = n.chat?;
    // The turn stays on the loaded pick (see `plan`): no tier line claims a switch.
    if keep_pick() && n.loaded == Some((n.home, None)) {
        return None;
    }
    if n.forced {
        return Some(AskOutcome::Refused(tier, Refused::Forced));
    }
    if n.kept_loaded {
        return Some(AskOutcome::Refused(tier, Refused::KeptLoaded));
    }
    let (target, why) = target(n);
    if let Some((running, _)) = n.loaded {
        if running != target && replies_in_flight(n) > 0 {
            return Some(AskOutcome::Refused(tier, Refused::Busy(source)));
        }
    }
    if n.refused.contains(&target) {
        return Some(AskOutcome::Refused(tier, Refused::NoRoom));
    }
    match (tier, why) {
        (_, Some(StandIn::Asked(..))) | (SpeedQuality::Balanced, None) => {
            Some(AskOutcome::Got(tier, source))
        }
        (SpeedQuality::Quality, None) if n.low_battery => {
            Some(AskOutcome::Refused(tier, Refused::LowBattery))
        }
        (_, None) => Some(AskOutcome::Refused(tier, Refused::NoRoom)),
        _ => None,
    }
}

/// How far `m`'s tool calls can be trusted for this request on this engine
/// (`nyx_core::local_facts`). Only code tasks lean on them, so any other
/// task sees every model as clear.
fn tool_standing(n: &Now<'_>, m: &LocalModel) -> ToolStanding {
    if n.task != Some(TaskKind::Code) && !is_coding_override() {
        return ToolStanding::Clear;
    }
    local_setup::facts(m.id).map_or(ToolStanding::Clear, |f| f.tool_standing(n.engine_build))
}

/// Best capable installed coding model for a same-turn [`SwapTrigger::CodingIntent`]
/// override. Uses catalog coding skill, hardware fit/speed, and `code_candidates`
/// tool-standing rules (no hardcoded model ids). Stays on the resident model
/// when no better fitting coding model is installed.
fn coding_specialist_target(
    n: &Now<'_>,
    home: &LocalModel,
    resident: u64,
) -> (PathBuf, Option<StandIn>) {
    let base = n.loaded.and_then(|(p, _)| catalog_for(p)).unwrap_or(home);
    let base_score = task_score(n, base, TaskKind::Code);
    let base_standing = tool_standing(n, base);
    let min_standing = base_standing.max(ToolStanding::NotDefault);
    let steps_up = |m: &LocalModel| {
        tool_standing(n, m) > base_standing
            && (base_standing == ToolStanding::Held
                || task_score(n, m, TaskKind::Code) >= base_score)
    };
    let room = n.scale.room.as_ref();
    let best = n
        .on_disk
        .iter()
        .filter(|(m, p)| {
            tool_standing(n, m) >= min_standing && coding_ok(m) && !n.refused.contains(p)
        })
        .filter(|(m, _)| may_run(n, home, m, room, resident))
        .max_by(|(a, _), (b, _)| {
            steps_up(a)
                .cmp(&steps_up(b))
                .then_with(|| {
                    if steps_up(a) {
                        tool_standing(n, a).cmp(&tool_standing(n, b))
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then(task_score(n, a, TaskKind::Code).cmp(&task_score(n, b, TaskKind::Code)))
                .then_with(|| match room {
                    Some(r) => speed(a, r, resident).cmp(&speed(b, r, resident)),
                    None => std::cmp::Ordering::Equal,
                })
                .then(b.run_mb.cmp(&a.run_mb))
        });
    if let Some((best_m, best_path)) = best {
        if let Some((running, running_why)) = n.loaded {
            if catalog_for(running).is_some_and(|r| r.id == best_m.id) {
                return (running.to_path_buf(), running_why);
            }
        }
        let swap = n
            .loaded
            .is_some_and(|(running, _)| running != best_path.as_path());
        let wait = if swap { load_points(n, best_m) } else { 0 };
        if steps_up(best_m)
            || task_score(n, best_m, TaskKind::Code)
                >= base_score.saturating_add(BEST_MARGIN).saturating_add(wait)
        {
            let why = (best_m.id != home.id).then_some(StandIn::BestFor(TaskKind::Code));
            return (best_path.clone(), why);
        }
    }
    if let Some((running, why)) = n.loaded {
        (running.to_path_buf(), why)
    } else {
        (n.home.to_path_buf(), None)
    }
}

/// The models a code task may move to from `home`: never one whose tool calls
/// are held, nor one that stands below `home`.
fn code_candidates(n: &Now<'_>, home: &LocalModel) -> Option<Vec<(&'static LocalModel, PathBuf)>> {
    let floor = tool_standing(n, home).max(ToolStanding::NotDefault);
    let ok = |m: &LocalModel| tool_standing(n, m) >= floor;
    if n.on_disk.iter().all(|(m, _)| ok(m)) {
        return None;
    }
    Some(n.on_disk.iter().filter(|(m, _)| ok(m)).cloned().collect())
}

/// What runs has held tool calls and a code task can leave it for `target`.
fn leaves_held(n: &Now<'_>, running: &Path, target: &Path) -> bool {
    let standing = |p| catalog_for(p).map(|m| tool_standing(n, m));
    standing(running) == Some(ToolStanding::Held) && standing(target) > standing(running)
}

/// `m`'s score for `kind`, less what the router learned about its misses.
fn task_score(n: &Now<'_>, m: &LocalModel, kind: TaskKind) -> u8 {
    local_skills::skill(m, kind).saturating_sub(n.marks.penalty(m.id, kind))
}

/// `m` can run now: a model bigger than the pick only while the computer is
/// free and it fits with room to spare at a usable speed; any other one
/// while it fits.
fn may_run(
    n: &Now<'_>,
    home: &LocalModel,
    m: &LocalModel,
    room: Option<&Room>,
    resident: u64,
) -> bool {
    match room {
        Some(room) if m.run_mb > home.run_mb => {
            !n.scale.saving
                && within_tier(n, m)
                && local_scale::performance_ready(room)
                && fits(m, room, resident, local_scale::HEADROOM_MB)
                && speed(m, room, resident) >= local_scale::PERFORMANCE_FLOOR_TOK_S
        }
        Some(room) => fits(m, room, resident, 0) && !slow_split(m, room, resident),
        None => m.run_mb <= home.run_mb,
    }
}

/// True when a casual / quick_qa / general light_start class may still take
/// a coding-strength BestFor: only with structural coding evidence or an active
/// [`SwapTrigger::CodingIntent`] override. A TaskKind::Code that came only from
/// ask::read Debug phrasing does not.
fn code_best_for_ok(n: &Now<'_>) -> bool {
    if is_coding_override() {
        return true;
    }
    match n.start {
        Some(s)
            if matches!(
                s.class,
                super::light_start::TaskClass::Casual
                    | super::light_start::TaskClass::QuickQa
                    | super::light_start::TaskClass::General
            ) =>
        {
            s.structural_coding
        }
        _ => true,
    }
}

/// The model on disk best at `kind`, when it beats the pick by
/// [`BEST_MARGIN`]. Everyday chat stays on the pick. What runs stays when
/// it is within the margin of the best, so a run of similar asks doesn't
/// reload.
///
/// A code task moves without the margin off a pick whose tool calls have an
/// engine bug: off a held one to any model, off one that is only not the
/// default to a model that codes at least as well.
///
/// On a Casual / QuickQa / General turn without structural coding evidence,
/// [`TaskKind::Code`] never returns [`StandIn::BestFor`]: ask::read Debug
/// phrasing alone must not unload a resident light model.
fn best_for(
    n: &Now<'_>,
    home: &LocalModel,
    kind: TaskKind,
    resident: u64,
) -> Option<(PathBuf, Option<StandIn>)> {
    if kind == TaskKind::Chat {
        return None;
    }
    if kind == TaskKind::Code && !code_best_for_ok(n) {
        return None;
    }
    let room = n.scale.room.as_ref();
    let home_score = task_score(n, home, kind);
    let home_standing = tool_standing(n, home);
    let steps_up = |m: &LocalModel| {
        tool_standing(n, m) > home_standing
            && (home_standing == ToolStanding::Held || task_score(n, m, kind) >= home_score)
    };
    let (best, best_path) = n
        .on_disk
        .iter()
        .filter(|(m, p)| m.id != home.id && coding_ok(m) && !n.refused.contains(p))
        .filter(|(m, _)| may_run(n, home, m, room, resident))
        .max_by(|(a, _), (b, _)| {
            steps_up(a)
                .cmp(&steps_up(b))
                .then_with(|| {
                    if steps_up(a) {
                        tool_standing(n, a).cmp(&tool_standing(n, b))
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then(task_score(n, a, kind).cmp(&task_score(n, b, kind)))
                // On a tie, the lighter one: it loads and runs faster.
                .then(b.run_mb.cmp(&a.run_mb))
        })?;
    let best_score = task_score(n, best, kind);
    let swap = n
        .loaded
        .is_some_and(|(running, _)| running != best_path.as_path());
    let wait = if swap { load_points(n, best) } else { 0 };
    if !steps_up(best) && best_score < home_score.saturating_add(BEST_MARGIN).saturating_add(wait) {
        return None;
    }
    if let Some((running, why)) = n.loaded {
        if matches!(why, None | Some(StandIn::BestFor(_))) {
            if let Some(r) = catalog_for(running) {
                if tool_standing(n, r) >= tool_standing(n, best)
                    && task_score(n, r, kind).saturating_add(BEST_MARGIN) > best_score
                {
                    let why = (r.id != home.id).then_some(StandIn::BestFor(kind));
                    return Some((running.to_path_buf(), why));
                }
            }
        }
    }
    Some((best_path.clone(), Some(StandIn::BestFor(kind))))
}

/// The points a swap to `m` has to add to its lead: one per second of its
/// estimated load ([`LOAD_MS_PER_POINT`]).
fn load_points(n: &Now<'_>, m: &LocalModel) -> u8 {
    n.load_ms_per_gb.map_or(0, |rate| {
        let secs = super::switch_cost::est_load_ms(m.download_mb, rate) / LOAD_MS_PER_POINT;
        u8::try_from(secs).unwrap_or(u8::MAX)
    })
}

/// The model to start when `failed` ran out of memory: the largest chat model
/// on disk that needs less memory.
pub fn out_of_memory_stand_in(
    failed: &Path,
    on_disk: &[(&'static LocalModel, PathBuf)],
) -> Option<PathBuf> {
    let failed = catalog_for(failed)?;
    on_disk
        .iter()
        .filter(|(m, _)| m.run_mb < failed.run_mb && coding_ok(m))
        .max_by_key(|(m, _)| m.run_mb)
        .map(|(_, p)| p.clone())
}

/// The running-model row's mode: Gaming while a game holds the GPU, the
/// tier a chat asked for while its model runs, Performance while a bigger
/// model runs for hard work, Fixed while Dynamic is off, else Balanced.
pub fn mode(stand_in: Option<StandIn>, scale: &Scale, dynamic: bool) -> local_scale::Mode {
    if scale.gaming || stand_in == Some(StandIn::Gaming) {
        local_scale::Mode::Gaming
    } else if let Some(StandIn::Asked(tier, _)) = stand_in {
        match tier {
            SpeedQuality::Speed => local_scale::Mode::Speed,
            SpeedQuality::Quality => local_scale::Mode::Performance,
            SpeedQuality::Balanced => local_scale::Mode::Balanced,
        }
    } else if !dynamic {
        local_scale::Mode::Fixed
    } else if stand_in == Some(StandIn::Performance) {
        local_scale::Mode::Performance
    } else {
        local_scale::Mode::Balanced
    }
}

/// `file` is an uncensored build, by the one rule the picker and every 18+
/// path share ([`local_setup::file_is_uncensored`]): a catalog row's
/// `abliterated` record, or a third-party file name with an uncensored mark.
/// A plain build (say a stock Hermes 4 from LM Studio) is not, and never takes
/// an 18+ turn.
pub fn uncensored(file: &Path) -> bool {
    file.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(local_setup::file_is_uncensored)
}

/// Catalog row tagged for the dedicated uncensored route, or a third-party
/// file whose name carries an uncensored mark.
pub fn dedicated_uncensored(file: &Path) -> bool {
    match catalog_for(file) {
        Some(m) => m.uncensored,
        None => uncensored(file),
    }
}

/// The uncensored chat model on disk best at 18+ chat: one that fits the
/// room now when the room is known, else any; on a tie the lighter one.
fn best_uncensored(n: &Now<'_>) -> Option<PathBuf> {
    // Starting it frees what runs now.
    let resident = n
        .loaded
        .and_then(|(p, _)| catalog_for(p))
        .map_or(0, |m| nyx_core::local_draft::pair_mb(m, n.loaded_paired));
    let fits_now = |m: &LocalModel| {
        n.scale
            .room
            .as_ref()
            .is_none_or(|room| fits(m, room, resident, 0))
    };
    let pick = |dedicated_only: bool, only_fitting: bool| {
        n.on_disk
            .iter()
            .filter(|(m, p)| {
                let ok = if dedicated_only {
                    m.uncensored
                } else {
                    m.uncensored()
                };
                ok && coding_ok(m) && !n.refused.contains(p)
            })
            .filter(|(m, _)| !only_fitting || fits_now(m))
            .max_by(|(a, _), (b, _)| {
                a.uncensored
                    .cmp(&b.uncensored)
                    .then(
                        local_skills::skill(a, TaskKind::Adult)
                            .cmp(&local_skills::skill(b, TaskKind::Adult)),
                    )
                    .then(b.run_mb.cmp(&a.run_mb))
            })
            .map(|(_, p)| p.clone())
    };
    pick(true, true)
        .or_else(|| pick(false, true))
        .or_else(|| {
            n.loaded
                .map(|(path, _)| path)
                .filter(|path| uncensored(path))
                .map(Path::to_path_buf)
        })
        .or_else(|| pick(true, false))
        .or_else(|| pick(false, false))
}

/// An 18+ turn has an uncensored chat model to run on: the pick is one, or
/// one is on disk.
pub fn uncensored_ready(home: &Path, on_disk: &[(&'static LocalModel, PathBuf)]) -> bool {
    uncensored(home) || on_disk.iter().any(|(m, p)| m.uncensored() && p.is_file())
}

pub fn catalog_for(file: &Path) -> Option<&'static LocalModel> {
    let name = file.file_name()?.to_str()?;
    local_setup::local_models()
        .iter()
        .find(|m| m.matches_entry_file(name))
}

/// The chat models downloaded into `dirs`, with their files.
pub fn on_disk(dirs: &[PathBuf]) -> Vec<(&'static LocalModel, PathBuf)> {
    local_setup::local_models()
        .iter()
        .filter(|m| m.is_chat())
        .filter_map(|m| {
            dirs.iter()
                .find(|d| nyx_core::model_download::complete(d, m))
                .map(|d| (m, nyx_core::model_download::final_path(d, m)))
        })
        .collect()
}

/// Add user-added `.gguf` paths that match a catalog chat model, so Auto can
/// score them for a task beside downloads. Paths that are already on `disk`
/// (same catalog id or same path) are left alone.
pub fn with_own(
    mut disk: Vec<(&'static LocalModel, PathBuf)>,
    own: &[PathBuf],
) -> Vec<(&'static LocalModel, PathBuf)> {
    for path in own {
        let Some(m) = catalog_for(path) else {
            continue;
        };
        if !m.is_chat() {
            continue;
        }
        if !m.shards.is_empty()
            && !m
                .shards
                .iter()
                .all(|s| path.parent().is_some_and(|d| d.join(s.file).is_file()))
        {
            continue;
        }
        if disk.iter().any(|(c, p)| c.id == m.id || p == path) {
            continue;
        }
        disk.push((m, path.clone()));
    }
    disk
}

/// A reload within this long of an idle unload means the timer was too short.
pub const RELOAD_SOON_SECS: u64 = 60;
/// A reload this long after an idle unload means the timer can come down.
pub const RELOAD_LATE_SECS: u64 = 2 * 60 * 60;
/// The longest a learned timer grows to.
pub const LEARNED_MAX_SECS: u64 = 60 * 60;

/// The idle timer after a reload `gap_secs` after the last idle unload: it
/// doubles when the model came back within a minute and halves when it came
/// back hours later, never below `base` (the default) or above an hour.
pub fn learn(current: u64, base: u64, gap_secs: u64) -> u64 {
    let next = if gap_secs < RELOAD_SOON_SECS {
        current.saturating_mul(2)
    } else if gap_secs > RELOAD_LATE_SECS {
        current / 2
    } else {
        current
    };
    next.clamp(base, LEARNED_MAX_SECS.max(base))
}

const LEARNED_FILE: &str = "local_unload.json";

/// The learned idle timer for `model`, else `base`.
pub fn learned_secs(config_dir: &Path, model: &Path, base: u64) -> u64 {
    key(model)
        .and_then(|k| read_learned(config_dir).get(&k)?.as_u64())
        .map_or(base, |s| s.clamp(base, LEARNED_MAX_SECS.max(base)))
}

/// Store the learned idle timer for `model`.
pub fn save_learned(config_dir: &Path, model: &Path, secs: u64) -> Result<(), String> {
    let k = key(model).ok_or("the model file has no name")?;
    let mut v = read_learned(config_dir);
    v.insert(k, secs.into());
    let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    std::fs::write(config_dir.join(LEARNED_FILE), format!("{text}\n")).map_err(|e| e.to_string())
}

fn key(model: &Path) -> Option<String> {
    model.file_name()?.to_str().map(str::to_owned)
}

fn read_learned(config_dir: &Path) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(config_dir.join(LEARNED_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "local_swap_tests.rs"]
mod tests;
