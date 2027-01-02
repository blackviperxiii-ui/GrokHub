//! The one engine a running app shares.
//!
//! An app calls [`start`] once with its config folder. From then on any code
//! in the process can [`note`] a signal without holding the engine, and a
//! small thread writes what is due every [`TICK_MS`]. Before `start` (in
//! tests, in tools) `note` does nothing, so the shared logging functions can
//! call it without a switch.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, RwLock};
use std::time::Duration;

use super::decide::{self, Alarm, Area, Decision, Dial, Outcome, Proposal, Situation};
use super::habit;
use super::now::SituationalContext;
use super::view::{self, View};
use super::{Engine, Kind, Signal, Subject};

/// How often the writer thread looks for work. It writes only what
/// [`Engine::tick`] says is due, so most looks do nothing.
pub const TICK_MS: u64 = 15_000;

static HUB: OnceLock<Mutex<Engine>> = OnceLock::new();
/// The user's pause, read from the folder at start and every writer tick.
struct PauseState {
    // Even values admit recording. Both transitions invalidate deferred work.
    generation: AtomicU64,
    writing: Mutex<()>,
}

impl PauseState {
    const fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            writing: Mutex::new(()),
        }
    }

    fn update(&self, on: bool) {
        let before = self.generation.load(Ordering::Acquire);
        if (before & 1 != 0) == on {
            return;
        }
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.generation.load(Ordering::Relaxed);
        if (current & 1 != 0) != on {
            self.generation
                .store(current.wrapping_add(1), Ordering::Release);
        }
    }

    fn recording_generation(&self) -> Option<u64> {
        let generation = self.generation.load(Ordering::Acquire);
        (generation & 1 == 0).then_some(generation)
    }

    fn record_if_current<R>(&self, generation: u64, write: impl FnOnce() -> R) -> Option<R> {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        (self.recording_generation() == Some(generation)).then(write)
    }
}

static PAUSE: PauseState = PauseState::new();

/// A generation in which new learning can be recorded. Deferred evidence
/// must match the generation in which it started, not just today's pause state.
pub fn recording_generation() -> Option<u64> {
    PAUSE.recording_generation()
}

/// Commit bounded learning writes only if pause has not changed while they
/// were queued. The writer must not call back into the learning engine or
/// change the pause setting while this boundary is held.
pub fn record_if_current<R>(generation: u64, write: impl FnOnce() -> R) -> Option<R> {
    PAUSE.record_if_current(generation, write)
}

fn engine() -> Option<MutexGuard<'static, Engine>> {
    HUB.get()
        .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Opens the engine for this process and starts its writer thread. A second
/// call does nothing.
pub fn start(config_dir: &Path) {
    let mut first = false;
    HUB.get_or_init(|| {
        first = true;
        PAUSE.update(super::store::paused(config_dir));
        if !paused() && super::head_start::claim(config_dir) {
            HEAD_START_BEFORE_MS.store(crate::now_ms(), Ordering::Relaxed);
        }
        Mutex::new(Engine::open(config_dir))
    });
    if !first {
        return;
    }
    // Complete any interrupted unified Forget reset before admitting new learning.
    let _ = resume_pending_reset(config_dir, crate::now_ms());
    // Unified local event log adopts legacy context_changes.sqlite once.
    super::events::start(config_dir);
    super::events::observe_context(context());
    if !super::events::started() {
        super::context_log::start(config_dir);
        super::context_log::observe(context());
    }
    // The thread lives as long as the app. If it can't start, signals still
    // reach the beliefs in memory and `flush` still writes them.
    let _ = std::thread::Builder::new()
        .name("learn".into())
        .spawn(|| loop {
            std::thread::sleep(Duration::from_millis(TICK_MS));
            if let Some(mut e) = engine() {
                PAUSE.update(super::store::paused(e.config_dir()));
                e.tick(crate::now_ms());
            }
        });
}

/// Whether [`start`] has run in this process.
pub fn started() -> bool {
    HUB.get().is_some()
}

/// Minutes local time is east of UTC, as the app last told us.
static UTC_OFFSET_MIN: AtomicI32 = AtomicI32::new(0);
/// True once [`set_utc_offset_min`] has run with a real offset (including
/// UTC+0). False only before any offset has been set.
static OFFSET_KNOWN: AtomicBool = AtomicBool::new(false);

/// When this process started the engine for the first time in its folder,
/// while the old logs still wait to be read. 0 otherwise.
static HEAD_START_BEFORE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The app's local clock offset, so habits are counted in local hours. A
/// real UTC+0 is a valid known value; this never silently assumes UTC for a
/// user outside it. The first call also gives a folder new to the engine its
/// head start ([`super::head_start`]), now that old runs can be put in their
/// local hour.
pub fn set_utc_offset_min(offset_min: i32) {
    UTC_OFFSET_MIN.store(offset_min.clamp(-840, 840), Ordering::Relaxed);
    OFFSET_KNOWN.store(true, Ordering::Relaxed);
    // Keep the in-memory context's clock fields in step without waiting for
    // the next shell publish.
    let mut ctx = context();
    ctx.offset_known = true;
    let (weekday, hour) = crate::rhythm::local_slot(crate::now_ms(), utc_offset_min());
    ctx.weekday = weekday;
    ctx.local_hour = hour.min(23) as u8;
    ctx.at_ms = crate::now_ms();
    set_context(ctx);
    let before_ms = HEAD_START_BEFORE_MS.swap(0, Ordering::Relaxed);
    if before_ms > 0 {
        // Off the caller's thread: the cabin calls this while it paints.
        let _ = std::thread::Builder::new()
            .name("learn-head-start".into())
            .spawn(move || head_start(before_ms));
    }
}

/// Minutes east of UTC last reported to the hub.
pub fn utc_offset_min() -> i32 {
    UTC_OFFSET_MIN.load(Ordering::Relaxed)
}

/// Whether a real UTC offset has been set (OS or window).
pub fn offset_known() -> bool {
    OFFSET_KNOWN.load(Ordering::Relaxed)
}

fn head_start(before_ms: u64) {
    let Some(generation) = recording_generation() else {
        return;
    };
    let Some(config_dir) = engine().map(|e| e.config_dir().to_path_buf()) else {
        return;
    };
    let signals = super::head_start::signals(
        &crate::run_metrics::read_run_lines(&config_dir),
        &crate::card_signals::read_signals(&config_dir),
        before_ms,
        local_hour,
    );
    super::head_start::feed(signals, crate::now_ms(), |step| {
        if let Some(mut e) = engine()
            && recording_generation() == Some(generation)
        {
            step(&mut e);
        }
    });
}

/// The local hour of `at_ms`, 0 to 23.
pub fn local_hour(at_ms: u64) -> u32 {
    crate::rhythm::local_slot(at_ms, utc_offset_min()).1
}

/// Local weekday (0 = Sunday) and hour of `at_ms`.
pub fn local_slot(at_ms: u64) -> (u8, u32) {
    crate::rhythm::local_slot(at_ms, utc_offset_min())
}

/// Signed local-day number of `at_ms` (days since the Unix epoch in local
/// time). Used by the decision budget so it resets at local midnight.
pub fn local_day(at_ms: u64) -> i64 {
    let local_min = (at_ms / 60_000) as i64 + i64::from(utc_offset_min());
    local_min.div_euclid(1440)
}

/// The live situational context. One writer publishes immutable copies.
static CONTEXT: RwLock<SituationalContext> = RwLock::new(SituationalContext {
    at_ms: 0,
    local_hour: 0,
    weekday: 0,
    offset_known: false,
    quiet_hours: false,
    gaming: super::now::Tri::Unknown,
    fullscreen: false,
    gpu_busy: super::now::GpuBusy::Unknown,
    on_battery: false,
    contended: false,
    print: super::now::PrintPhase::None,
    local_model: super::now::LocalModel::NotLoaded,
    net: super::now::Net::Online,
    cloud_limited: false,
    turn_busy: false,
    halted: false,
    halt_expires_at_ms: None,
    recent_dismissals: super::now::CountBucket::Zero,
    error_streak: super::now::CountBucket::Zero,
    stalled: false,
});

/// Monotonic seq for [`set_context_at`]; a lower seq never overwrites a higher one.
static CONTEXT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Highest seq that successfully wrote [`CONTEXT`].
static CONTEXT_WRITTEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Next publish sequence number for [`set_context_at`].
pub fn next_context_seq() -> u64 {
    CONTEXT_SEQ.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1
}

/// Publish the live context. Learning-paused still accepts updates so quiet
/// hours and Halt continue to hold automatic actions.
pub fn set_context(ctx: SituationalContext) {
    set_context_at(ctx, next_context_seq());
}

/// Publish the live context only when `seq` is at least as new as the last
/// accepted write. Used by the desktop situational publisher so a stale
/// snapshot cannot clobber a fresher Halt or turn state.
pub fn set_context_at(ctx: SituationalContext, seq: u64) {
    use std::sync::atomic::Ordering;
    let mut slot = match CONTEXT.write() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    // Strictly newer than the last accepted write. Equal seq is a stale twin
    // of an already-applied publish and must not clobber.
    if seq <= CONTEXT_WRITTEN.load(Ordering::Acquire) {
        return;
    }
    *slot = ctx;
    CONTEXT_WRITTEN.fetch_max(seq, Ordering::AcqRel);
    drop(slot);
    // Non-blocking: full queue or DB failure only bumps a drop counter.
    if super::events::started() {
        super::events::observe_context(ctx);
    } else {
        super::context_log::observe(ctx);
    }
}

/// Copy of the live context. Defaults until the shell publishes one.
pub fn context() -> SituationalContext {
    CONTEXT
        .read()
        .map(|g| *g)
        .unwrap_or_else(|e| *e.into_inner())
}

/// Compatibility wrapper: merge a thin [`super::now::Snapshot`] into the
/// single context state. Prefer [`set_context`] in production.
pub fn set_now(now: super::now::Snapshot) {
    let mut ctx = context();
    ctx.quiet_hours = now.quiet;
    ctx.turn_busy = now.busy;
    ctx.halted = now.halted;
    ctx.gaming = if now.gaming {
        super::now::Tri::Yes
    } else {
        super::now::Tri::No
    };
    ctx.on_battery = now.on_battery;
    ctx.at_ms = crate::now_ms();
    set_context(ctx);
}

/// Compatibility wrapper: derive [`super::now::Snapshot`] from the live
/// context. Decision callers should prefer `context().situation()`.
pub fn now() -> super::now::Snapshot {
    context().snapshot()
}

/// Whether the user has learning paused. While it is, nothing is recorded.
pub fn paused() -> bool {
    recording_generation().is_none()
}

/// The user's pause or resume. What was learned before stays as it is.
pub fn set_paused(on: bool) -> Result<(), String> {
    let Some(e) = engine() else {
        return Ok(());
    };
    super::store::set_paused(e.config_dir(), on)?;
    PAUSE.update(on);
    Ok(())
}

/// Records one signal. Memory only; nothing before [`start`] or while
/// learning is paused.
pub fn note(signal: Signal) {
    note_all(std::iter::once(signal));
}

/// Records several signals under one lock. Reject queued events from an
/// earlier generation rather than backfilling them after a pause/resume.
pub fn note_all(signals: impl IntoIterator<Item = Signal>) {
    if let Some(generation) = recording_generation()
        && let Some(mut e) = engine()
        && recording_generation() == Some(generation)
    {
        for s in signals {
            e.record(s);
        }
    }
}

/// Writes everything that waits. Call it when the app exits.
pub fn flush() {
    if let Some(mut e) = engine() {
        e.flush(crate::now_ms());
    }
    let _ = super::events::flush();
    let _ = super::context_log::flush();
}

/// Picks up beliefs synced from another computer into `config_dir`.
pub(crate) fn refresh(config_dir: &Path) {
    if let Some(mut e) = engine()
        && e.config_dir() == config_dir
    {
        e.refresh();
    }
}

/// Reads the engine, e.g. to list the beliefs. `None` before [`start`].
pub fn read<R>(f: impl FnOnce(&Engine) -> R) -> Option<R> {
    engine().map(|e| f(&e))
}

/// What the app learned, as lines. Empty before [`start`].
pub fn view(now_ms: u64) -> View {
    let mut out = read(|e| view::view(e.beliefs(), now_ms)).unwrap_or_default();
    out.paused = paused();
    let state = engine().map(|e| decide::load(e.config_dir()));
    out.trust = view::trust(&state.unwrap_or_default(), context().snapshot(), now_ms);
    out
}

/// The user's "always" on one belief. Saved at once. `false` when the line
/// is a measurement, which can't be pinned.
pub fn pin(key: &Subject) -> bool {
    engine().is_some_and(|mut e| e.pin(key, crate::now_ms()))
}

/// The user's Forget on one belief. Saved at once.
pub fn forget(key: &Subject) {
    if let Some(mut e) = engine() {
        e.forget(key, crate::now_ms());
    }
}

/// The user's "That's wrong" on one belief. Saved at once.
pub fn mark_wrong(key: &Subject) {
    if let Some(mut e) = engine() {
        e.mark_wrong(key, crate::now_ms());
    }
}

/// The user's Forget everything (existing activity-learning control).
pub fn forget_all() -> Result<(), String> {
    match engine() {
        Some(mut e) => e.forget_all(crate::now_ms()),
        None => Ok(()),
    }
}

/// Persisted marker written while a cross-store Forget reset is in flight so
/// an interrupted or partially failed reset finishes on the next startup.
pub const PENDING_RESET_FILE: &str = "pending_reset.json";

/// Summary of a completed unified Forget operation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgetReport {
    pub reset_at_ms: u64,
    pub generation: u64,
    pub cleared_stores: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PendingReset {
    reset_at_ms: u64,
    generation: u64,
    remaining: Vec<String>,
}

type ForgetHook = (&'static str, fn(&Path) -> Result<(), String>);
static FORGET_HOOKS: OnceLock<Mutex<Vec<ForgetHook>>> = OnceLock::new();

fn forget_hooks() -> &'static Mutex<Vec<ForgetHook>> {
    FORGET_HOOKS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Register an external learner's reset hook (e.g. `nyx-agent` routing learners).
/// Duplicate registrations with the same `name` are ignored.
pub fn register_forget_hook(name: &'static str, hook: fn(&Path) -> Result<(), String>) {
    let mut hooks = forget_hooks().lock().unwrap_or_else(|e| e.into_inner());
    if !hooks.iter().any(|(n, _)| *n == name) {
        hooks.push((name, hook));
    }
}

fn pending_reset_path(config_dir: &Path) -> std::path::PathBuf {
    super::store::dir(config_dir).join(PENDING_RESET_FILE)
}

fn save_pending_reset(config_dir: &Path, marker: &PendingReset) -> Result<(), String> {
    let dir = super::store::dir(config_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(marker).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(&pending_reset_path(config_dir), &text)
}

fn bump_generation_for_forget() -> u64 {
    let _writing = PAUSE.writing.lock().unwrap_or_else(|e| e.into_inner());
    let cur = PAUSE.generation.load(Ordering::Relaxed);
    // Advance by 2 to preserve paused/unpaused parity while invalidating all
    // queued/in-flight work from the previous generation.
    let next = cur.wrapping_add(2);
    PAUSE.generation.store(next, Ordering::Release);
    next
}

fn remove_if_exists(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Clear one named store step as part of [`forget_learned_patterns_in`].
fn clear_store_step(step: &str, config_dir: &Path, now_ms: u64) -> Result<(), String> {
    match step {
        "events" => {
            if super::events::owns(config_dir) {
                super::events::forget()
            } else {
                super::events::forget_in(config_dir)
            }
        }
        "context_log" => super::context_log::forget_all(config_dir),
        "learn_engine" => {
            if let Some(mut e) = engine() {
                if e.config_dir() == config_dir {
                    e.forget_learned_keep_pins(now_ms)?;
                    return Ok(());
                }
            }
            let mut beliefs = super::store::load_beliefs(config_dir);
            beliefs.forget_learned_keep_pins(now_ms);
            super::store::forget_all(config_dir, now_ms)?;
            if !beliefs.is_empty() {
                super::store::save_beliefs(config_dir, &beliefs)?;
            }
            decide::with_state(config_dir, decide::State::forget_learned);
            Ok(())
        }
        "calibration" => {
            super::calibration::clear_cache();
            Ok(())
        }
        "autotune" => crate::autotune::store::forget(config_dir),
        "route_telemetry" => crate::route_telemetry::forget_learned(config_dir),
        "route_learners" => {
            let hooks = forget_hooks()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let mut errs = Vec::new();
            for (name, hook) in hooks {
                if let Err(e) = hook(config_dir) {
                    errs.push(format!("{name}: {e}"));
                }
            }
            // Fallback file cleanup in case hooks were not registered in this process.
            let models = config_dir.join("models");
            for file in [
                "route_bandit.json",
                "route_bandit.jsonl",
                "ask_bank.json",
                "attention_feedback.json",
            ] {
                if let Err(e) = remove_if_exists(&models.join(file)) {
                    errs.push(format!("{file}: {e}"));
                }
            }
            if errs.is_empty() {
                Ok(())
            } else {
                Err(errs.join("; "))
            }
        }
        "chips" => crate::chip_store::forget_learned(config_dir),
        "reactions" => crate::reactions::forget_learned(config_dir),
        "card_taste" => crate::card_taste::forget_learned(config_dir),
        "rhythm" => crate::rhythm::forget_learned(config_dir),
        "ask_offers" => crate::ask_offers::forget_learned(config_dir),
        "print_learned" => crate::print_ledger::forget_learned_ratings(config_dir),
        "chat_signals" => crate::chat_signals::forget_all(config_dir),
        other => Err(format!("unknown reset step: {other}")),
    }
}

const ALL_RESET_STEPS: [&str; 14] = [
    "events",
    "context_log",
    "learn_engine",
    "calibration",
    "autotune",
    "route_telemetry",
    "route_learners",
    "chips",
    "reactions",
    "card_taste",
    "rhythm",
    "ask_offers",
    "print_learned",
    "chat_signals",
];

/// Unified "Forget learned patterns" coordinator on the running engine.
pub fn forget_learned_patterns() -> Result<ForgetReport, String> {
    let config_dir = engine()
        .map(|e| e.config_dir().to_path_buf())
        .ok_or_else(|| NOT_STARTED.to_string())?;
    forget_learned_patterns_in(&config_dir, crate::now_ms())
}

/// Unified "Forget learned patterns" coordinator for an explicit `config_dir`.
///
/// Clears all learned stores, bumps the recording/reset generation so stale
/// queued writes are discarded, clears in-memory caches, and checkpoints WALs.
/// Preserves chat history, projects, Workboards, user pins, user settings,
/// quiet hours, mutes/dismissals, printer config, and physical print history.
/// If any step fails, persists `pending_reset.json` so startup finishes it.
pub fn forget_learned_patterns_in(config_dir: &Path, now_ms: u64) -> Result<ForgetReport, String> {
    let generation = bump_generation_for_forget();
    let steps: Vec<String> = ALL_RESET_STEPS.iter().map(|s| (*s).to_string()).collect();
    run_reset_steps(config_dir, now_ms, generation, steps)
}

/// Finish a previously interrupted or partially failed reset if
/// `pending_reset.json` exists.
pub fn resume_pending_reset(
    config_dir: &Path,
    now_ms: u64,
) -> Result<Option<ForgetReport>, String> {
    let marker_path = pending_reset_path(config_dir);
    let Ok(text) = std::fs::read_to_string(&marker_path) else {
        return Ok(None);
    };
    let marker: PendingReset = serde_json::from_str(&text).unwrap_or(PendingReset {
        reset_at_ms: now_ms,
        generation: bump_generation_for_forget(),
        remaining: ALL_RESET_STEPS.iter().map(|s| (*s).to_string()).collect(),
    });
    if marker.remaining.is_empty() {
        let _ = remove_if_exists(&marker_path);
        return Ok(None);
    }
    let report = run_reset_steps(config_dir, now_ms, marker.generation, marker.remaining)?;
    Ok(Some(report))
}

fn run_reset_steps(
    config_dir: &Path,
    now_ms: u64,
    generation: u64,
    steps: Vec<String>,
) -> Result<ForgetReport, String> {
    let marker = PendingReset {
        reset_at_ms: now_ms,
        generation,
        remaining: steps.clone(),
    };
    save_pending_reset(config_dir, &marker)?;

    let mut cleared = Vec::new();
    let mut remaining = Vec::new();
    let mut failures = Vec::new();

    for step in steps {
        match clear_store_step(&step, config_dir, now_ms) {
            Ok(()) => cleared.push(step),
            Err(e) => {
                failures.push(format!("{step}: {e}"));
                remaining.push(step);
            }
        }
    }

    if remaining.is_empty() {
        remove_if_exists(&pending_reset_path(config_dir))?;
        Ok(ForgetReport {
            reset_at_ms: now_ms,
            generation,
            cleared_stores: cleared,
        })
    } else {
        let updated = PendingReset {
            reset_at_ms: now_ms,
            generation,
            remaining,
        };
        let _ = save_pending_reset(config_dir, &updated);
        Err(format!(
            "Could not clear every learned store: {}",
            failures.join("; ")
        ))
    }
}

/// Writes the backup file and returns where it is.
pub fn export() -> Result<std::path::PathBuf, String> {
    match engine() {
        Some(mut e) => e.export(crate::now_ms()),
        None => Err(NOT_STARTED.to_string()),
    }
}

/// Takes the backup file in place of what was learned. Returns the lines
/// that came in.
pub fn import() -> Result<usize, String> {
    match engine() {
        Some(mut e) => e.import(crate::now_ms()),
        None => Err(NOT_STARTED.to_string()),
    }
}

/// Puts back what was held before the last import.
pub fn restore() -> Result<(), String> {
    match engine() {
        Some(mut e) => e.restore(),
        None => Err(NOT_STARTED.to_string()),
    }
}

pub const NOT_STARTED: &str = "Learning isn't running in this app.";

/// The usage counts auto setup reads. All zero before [`start`].
pub fn auto_usage(now_ms: u64) -> crate::autotune::rules::Usage {
    read(|e| super::setup::usage(e.beliefs(), now_ms)).unwrap_or_default()
}

/// Auto setup's plan after the decision engine weighed it
/// ([`super::setup::weigh`]). Unchanged before [`start`].
pub fn weigh_setup(
    plan: crate::autotune::plan::Plan,
    moment: crate::autotune::plan::Moment,
    now_ms: u64,
) -> crate::autotune::plan::Plan {
    let Some(e) = engine() else {
        return plan;
    };
    let situation = context().situation();
    decide::with_state(e.config_dir(), |s| {
        super::setup::weigh(plan, moment, &mut |p| Some(s.decide(p, situation, now_ms)))
    })
}

/// What became of one of auto setup's changes or suggestions, by its rule.
pub fn setup_outcome(rule: &str, outcome: Outcome, now_ms: u64) {
    if let Some(rule) = super::setup::rule(rule) {
        decision_outcome(&rule, outcome, now_ms);
    }
}

/// The user handed one of auto setup's rules back to the app.
pub fn setup_forgive(rule: &str) {
    if let (Some(e), Some(rule)) = (engine(), super::setup::rule(rule)) {
        decide::with_state(e.config_dir(), |s| s.forgive(&rule));
    }
}

/// Weighs what the learners would like to change, the most helpful first.
/// Nothing before [`start`], so nothing acts.
pub fn decide_all(proposals: Vec<Proposal>, now: Situation, now_ms: u64) -> Vec<Decision> {
    let Some(e) = engine() else {
        return Vec::new();
    };
    decide::with_state(e.config_dir(), |s| s.decide_all(proposals, now, now_ms))
}

/// What became of an offer or of a change the app made. The rule's counts
/// take it in, and the beliefs learn from it like any other signal.
pub fn decision_outcome(rule: &Subject, outcome: Outcome, now_ms: u64) -> Option<Alarm> {
    let mut e = engine()?;
    let kind = match outcome {
        Outcome::Accepted | Outcome::Kept => Kind::Accepted,
        Outcome::Declined => Kind::Declined,
        Outcome::Undone => Kind::Undone,
        Outcome::RolledBack => Kind::Failed,
    };
    if !paused() {
        e.record(Signal::new(now_ms, kind, rule.clone()));
    }
    decide::with_state(e.config_dir(), |s| s.outcome(rule, outcome, now_ms))
}

/// How far `area` may go. Act, the default, before [`start`].
pub fn dial(area: Area) -> Dial {
    engine().map_or(Dial::default(), |e| decide::load(e.config_dir()).dial(area))
}

/// Sets how far one area may go.
pub fn set_dial(area: Area, dial: Dial) {
    if let Some(e) = engine() {
        decide::with_state(e.config_dir(), |s| s.set_dial(area, dial));
    }
}

/// The user's yes or no to an offer waiting on the list of decisions. False
/// when nothing is waiting under `rule`, or before [`start`].
pub fn answer(rule: &Subject, yes: bool, now_ms: u64) -> bool {
    let Some(mut e) = engine() else {
        return false;
    };
    let took = decide::with_state(e.config_dir(), |s| s.answer(rule, yes, now_ms));
    if took && !paused() {
        let kind = if yes { Kind::Accepted } else { Kind::Declined };
        e.record(Signal::new(now_ms, kind, rule.clone()));
    }
    took
}

/// The user's "carry on" after too much was undone: the app may act again.
pub fn carry_on() {
    if let Some(e) = engine() {
        decide::with_state(e.config_dir(), |s| s.resume());
    }
}

/// Sets what matters most to the user, first to last.
pub fn set_goals(goals: &[decide::Goal]) {
    if let Some(e) = engine() {
        decide::with_state(e.config_dir(), |s| s.set_goals(goals));
    }
}

/// What the app measured going wrong with itself. Nothing before [`start`].
pub fn faults(now_ms: u64) -> Vec<super::review::Fault> {
    let Some(e) = engine() else {
        return Vec::new();
    };
    let state = decide::load(e.config_dir());
    super::review::faults(e.beliefs(), state.score(), now_ms)
}

/// The dials and the newest decisions, for the cabin's chat.
pub fn decisions_text(now_ms: u64) -> String {
    let state = engine().map(|e| decide::load(e.config_dir()));
    decide::text(&state.unwrap_or_default(), now_ms)
}

/// How each area's offers and changes went in the last four weeks, for the
/// week recap. Empty before [`start`] and while nothing has a score.
pub fn score_lines(now_ms: u64) -> Vec<String> {
    engine().map_or_else(Vec::new, |e| {
        decide::score_lines(&decide::load(e.config_dir()), now_ms)
    })
}

/// The quick chips for what the user usually does around `now_ms`: each due
/// habit goes through the decision engine, and the ones it would offer or
/// act on become chips, at most [`habit::CHIPS_MAX`]. Empty before [`start`].
pub fn habit_chips(
    skills: &[crate::skill::SkillMd],
    now: Situation,
    score: f32,
    now_ms: u64,
) -> Vec<crate::chips::QuickChip> {
    let part = habit::Part::of_hour(local_hour(now_ms));
    let gaming = self::now().gaming;
    let due = read(|e| habit::due(e.beliefs(), part, gaming, now_ms)).unwrap_or_default();
    // A habit whose skill is gone has no chip, so it is not weighed either.
    let shown: Vec<(habit::Habit, crate::chips::QuickChip, Proposal)> = due
        .into_iter()
        .filter_map(|h| {
            let chip = habit::chip(&h, skills, score)?;
            let proposal = h.proposal()?;
            Some((h, chip, proposal))
        })
        .collect();
    let verdicts = if shown.is_empty() {
        Vec::new()
    } else {
        decide_all(
            shown.iter().map(|(_, _, p)| p.clone()).collect(),
            now,
            now_ms,
        )
    };
    let mut chips: Vec<crate::chips::QuickChip> = shown
        .into_iter()
        .filter(|(_, _, p)| {
            verdicts.iter().any(|d| {
                d.rule == p.rule
                    && matches!(d.verdict, decide::Verdict::Act | decide::Verdict::Offer)
            })
        })
        .map(|(_, chip, _)| chip)
        .take(habit::CHIPS_MAX)
        .collect();
    if chips.len() < habit::CHIPS_MAX {
        chips.extend(trial_chip(skills, part, gaming, now, score, now_ms));
    }
    chips
}

/// Whether the habit behind a chip already on the row still counts: the user
/// did not forget it or mark it wrong since.
pub fn habit_stands(chip_id: &str) -> bool {
    let Some(key) = habit::chip_subject(chip_id) else {
        return false;
    };
    read(|e| {
        e.beliefs()
            .get(&key)
            .is_some_and(|b| matches!(b.standing, super::Standing::Live | super::Standing::Pinned))
    })
    .unwrap_or(false)
}

/// Today's experiment, when there is one: a habit the app has seen but is
/// not sure of, shown once as a chip that says it is a try. Nothing while
/// learning is paused.
fn trial_chip(
    skills: &[crate::skill::SkillMd],
    part: habit::Part,
    gaming: bool,
    now: Situation,
    score: f32,
    now_ms: u64,
) -> Option<crate::chips::QuickChip> {
    if paused() {
        return None;
    }
    let e = engine()?;
    let unsure: Vec<(Subject, crate::chips::QuickChip)> =
        habit::unsure(e.beliefs(), part, gaming, now_ms)
            .into_iter()
            .filter_map(|h| Some((h.rule()?, habit::trial_chip(&h, skills, score)?)))
            .collect();
    if unsure.is_empty() {
        return None;
    }
    decide::with_state(e.config_dir(), |s| {
        unsure
            .into_iter()
            .find(|(rule, _)| s.try_once(Area::Chips, rule, now, now_ms))
            .map(|(_, chip)| chip)
    })
}

/// Records hashed contextual habit and active `continue_learning` loop signals
/// from AMR nodes into the shared learning engine. Raw chat noise and sealed
/// nodes are ignored, and each revision of a node counts once. Returns how
/// many beliefs it changed.
pub fn note_context_nodes(nodes: &[crate::amr::Node], now_ms: u64) -> usize {
    let Some(generation) = recording_generation() else {
        return 0;
    };
    let signals = super::sources::context_nodes(nodes, now_ms);
    if signals.is_empty() {
        return 0;
    }
    match engine() {
        Some(mut e) if recording_generation() == Some(generation) => {
            signals.into_iter().filter(|s| e.record(s.clone())).count()
        }
        _ => 0,
    }
}

/// Whether the AMR store at `root` is the running engine's own. False before
/// [`start`], and for a scratch folder or another config folder.
pub fn owns_amr(root: &Path) -> bool {
    let Some(own) = read(|e| e.config_dir().join("amr")) else {
        return false;
    };
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    own == root || real(&own).is_some_and(|own| real(root) == Some(own))
}

/// Extracts eligible contextual habits and active learning loops from the AMR
/// store under `config_dir`, respecting any `Wrong` markings in `beliefs`.
pub fn context_habits_in(
    config_dir: &Path,
    beliefs: Option<&super::Beliefs>,
    now_ms: u64,
) -> Vec<habit::ContextHabit> {
    let store = crate::amr::AmrStore::at(config_dir.join("amr"));
    let (nodes, _) = store.recallable();
    let mut out = habit::extract_context_habits(&nodes, now_ms);
    if let Some(beliefs) = beliefs {
        out.retain(|h| beliefs.allows_context_habit(h));
    }
    out
}

/// Contextual habits and active learning loops from the running engine's AMR
/// store. Empty before [`start`].
pub fn context_habits(now_ms: u64) -> Vec<habit::ContextHabit> {
    read(|e| context_habits_in(e.config_dir(), Some(e.beliefs()), now_ms)).unwrap_or_default()
}

/// Active `continue_learning` loops from the running engine's AMR store,
/// prioritized by confidence and recency. Empty before [`start`].
pub fn active_learning_loops(now_ms: u64, limit: usize) -> Vec<habit::ContextHabit> {
    if limit == 0 {
        return Vec::new();
    }
    context_habits(now_ms)
        .into_iter()
        .filter(habit::ContextHabit::has_active_loop)
        .take(limit)
        .collect()
}

/// Renders a bounded behavioral brief from `config_dir`'s AMR contextual cards,
/// prioritizing active `continue_learning` loops and excluding raw chat noise.
pub fn behavioral_brief_in(
    config_dir: &Path,
    beliefs: Option<&super::Beliefs>,
    now_ms: u64,
    max_chars: usize,
) -> String {
    let store = crate::amr::AmrStore::at(config_dir.join("amr"));
    let (nodes, _) = store.recallable();
    if let Some(beliefs) = beliefs {
        let filtered: Vec<crate::amr::Node> = nodes
            .into_iter()
            .filter(|n| {
                let extracted = habit::extract_context_habits(std::slice::from_ref(n), now_ms);
                !extracted.is_empty() && extracted.iter().all(|h| beliefs.allows_context_habit(h))
            })
            .collect();
        habit::behavioral_brief(&filtered, now_ms, max_chars)
    } else {
        habit::behavioral_brief(&nodes, now_ms, max_chars)
    }
}

/// Renders the behavioral brief from the running engine's AMR contextual cards.
/// Empty before [`start`].
pub fn behavioral_brief(now_ms: u64, max_chars: usize) -> String {
    read(|e| behavioral_brief_in(e.config_dir(), Some(e.beliefs()), now_ms, max_chars))
        .unwrap_or_default()
}

#[cfg(test)]
mod pause_tests {
    use super::*;

    #[test]
    fn a_queued_write_cannot_commit_after_pause_or_resume() {
        let pause = PauseState::new();
        let queued = pause.recording_generation().unwrap();
        pause.update(true);
        assert_eq!(
            pause.record_if_current(queued, || panic!("paused write")),
            None::<()>
        );
        pause.update(false);
        assert_eq!(
            pause.record_if_current(queued, || panic!("stale write")),
            None::<()>
        );
        let current = pause.recording_generation().unwrap();
        assert_eq!(pause.record_if_current(current, || 42), Some(42));
    }
}

#[cfg(test)]
mod context_seq_tests {
    use super::*;

    #[test]
    fn stale_context_seq_cannot_clobber_a_newer_halt() {
        let fresh_seq = next_context_seq();
        let fresh = SituationalContext {
            halted: true,
            ..Default::default()
        };
        set_context_at(fresh, fresh_seq);
        assert!(context().halted);

        let stale = SituationalContext {
            halted: false,
            ..Default::default()
        };
        set_context_at(stale, 1);
        assert!(
            context().halted,
            "a lower seq must not clear a fresher Halt"
        );

        let clear_seq = next_context_seq();
        set_context_at(SituationalContext::default(), clear_seq);
        assert!(!context().halted);
    }
}
