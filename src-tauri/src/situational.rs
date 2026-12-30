//! Live [`nyx_core::learn::now::SituationalContext`] for the learning hub.
//!
//! One writer merges cached fragments (turns, Halt, printer phase, dismissals)
//! with existing polls (game guard, contention reading, connectivity, local
//! model, quiet hours) and publishes an immutable copy through
//! [`nyx_core::learn::hub::set_context`]. No per-learner polling loop: hooks
//! and the existing contention watch drive updates.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use nyx_core::creality::JobState;
use nyx_core::learn::hub;
use nyx_core::learn::now::{
    gpu_busy_from_pct, CountBucket, GpuBusy, LocalModel, Net, PrintPhase, SituationalContext, Tri,
};
use nyx_core::model_registry::store::load_quota;

use crate::proactive;
use crate::scheduler;
use crate::settings;

/// Injectable reads for tests. Production fills these from live caches.
#[derive(Clone)]
pub struct Sources {
    pub gaming: fn() -> Tri,
    pub reading: fn() -> Option<CachedReading>,
    pub contended: fn() -> bool,
    pub quiet: fn(&Path, u64) -> bool,
    pub halted: fn(&Path, u64) -> bool,
    pub local_model: fn() -> LocalModel,
    pub net: fn() -> Net,
    pub cloud_limited: fn(&Path, u64) -> bool,
    pub offset_min: fn() -> i32,
    pub offset_known: fn() -> bool,
}

/// Bucketed-friendly slice of a contention [`nyx_agent::device::contention::Reading`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CachedReading {
    pub fullscreen: bool,
    pub gpu_pct: Option<u8>,
    pub on_battery: bool,
    pub game: bool,
}

#[derive(Default)]
struct Fragments {
    active_turns: u32,
    /// User typing or a decision waiting (shell-side busy without a turn).
    shell_busy: bool,
    error_streak: CountBucket,
    stalled: bool,
    /// Sticky Halt published immediately; cleared only when [`Sources::halted`]
    /// says the hold has ended.
    halt_latched: bool,
    print: PrintPhase,
    /// Printer configured; when false and print is None, stays None.
    printers_configured: bool,
    gpu_busy: GpuBusy,
    /// Dismissal timestamps (unix ms) in the last 24 h.
    dismissals: VecDeque<u64>,
}

struct State {
    config_dir: PathBuf,
    sources: Sources,
    fragments: Fragments,
}

static STARTED: AtomicBool = AtomicBool::new(false);
static LOCK: Mutex<Option<State>> = Mutex::new(None);
/// Generation bumped on Forget / reset so queued work can drop stale updates.
static GENERATION: AtomicU32 = AtomicU32::new(1);

const DAY_MS: u64 = 24 * 60 * 60 * 1_000;

fn production_sources() -> Sources {
    Sources {
        gaming: read_gaming,
        reading: read_cached_reading,
        contended: || nyx_agent::route::contention::is_contended(),
        quiet: quiet_hours,
        halted: |dir, now| crate::night::halted(dir, now),
        local_model: read_local_model,
        net: read_net,
        cloud_limited: read_cloud_limited,
        offset_min: || {
            scheduler::utc_offset().unwrap_or(
                chrono::Local::now().offset().local_minus_utc() / 60,
            )
        },
        offset_known: || hub::offset_known() || scheduler::utc_offset().is_some(),
    }
}

fn read_gaming() -> Tri {
    // The macOS game guard detects nothing yet.
    if cfg!(target_os = "macos") {
        let _ = nyx_agent::route::gaming::is_active();
        return Tri::Unknown;
    }
    if nyx_agent::route::gaming::is_active() {
        Tri::Yes
    } else {
        Tri::No
    }
}

fn read_cached_reading() -> Option<CachedReading> {
    nyx_agent::route::contention::last_reading().map(|r| CachedReading {
        fullscreen: r.fullscreen,
        gpu_pct: r.gpu_pct,
        on_battery: r.power.is_some_and(|p| p.battery && !p.on_ac),
        game: r.game,
    })
}

fn quiet_hours(config_dir: &Path, now_ms: u64) -> bool {
    let offset =
        scheduler::utc_offset().unwrap_or(chrono::Local::now().offset().local_minus_utc() / 60);
    let clock = scheduler::local_clock(now_ms, offset);
    let behavior = settings::load(config_dir).behavior;
    proactive::is_quiet(&behavior, clock.hour, clock.minute)
}

fn read_local_model() -> LocalModel {
    let (pid, starting) = nyx_agent::route::local_sidecar::contention_view();
    if starting {
        return LocalModel::Starting;
    }
    if pid.is_none() {
        return LocalModel::NotLoaded;
    }
    if nyx_agent::route::local_sidecar::in_flight() > 0 {
        LocalModel::Busy
    } else {
        LocalModel::Idle
    }
}

fn read_net() -> Net {
    match nyx_agent::route::connectivity::state() {
        nyx_agent::route::connectivity::NetState::Online => Net::Online,
        nyx_agent::route::connectivity::NetState::Degraded => Net::Degraded,
        nyx_agent::route::connectivity::NetState::Offline => Net::Offline,
    }
}

fn read_cloud_limited(config_dir: &Path, now_ms: u64) -> bool {
    let ledger = load_quota(config_dir);
    ledger.openrouter.limited_until_ms > now_ms || ledger.xai.blocked()
}

/// Map a printer job state into the learning print phase.
pub fn print_phase_from_job(state: JobState) -> PrintPhase {
    match state {
        JobState::Idle | JobState::Stopped => PrintPhase::None,
        JobState::Preparing => PrintPhase::Preparing,
        JobState::Printing => PrintPhase::Printing,
        JobState::Paused => PrintPhase::Paused,
        JobState::Complete => PrintPhase::Done,
        JobState::Error => PrintPhase::Error,
        JobState::Unknown => PrintPhase::Unknown,
    }
}

/// Aggregate several printer phases: any active (Preparing/Printing/Paused)
/// wins; otherwise the most recent non-None phase.
pub fn aggregate_print(phases: &[PrintPhase]) -> PrintPhase {
    if phases.is_empty() {
        return PrintPhase::None;
    }
    for want in [
        PrintPhase::Printing,
        PrintPhase::Preparing,
        PrintPhase::Paused,
    ] {
        if phases.contains(&want) {
            return want;
        }
    }
    phases
        .iter()
        .copied()
        .rev()
        .find(|p| *p != PrintPhase::None)
        .unwrap_or(PrintPhase::None)
}

/// Start the publisher once. Safe to call from tray/headless startup.
/// Seeds the UTC offset from the OS clock before any window mounts.
pub fn start(config_dir: PathBuf) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let os_offset = chrono::Local::now().offset().local_minus_utc() / 60;
    // Known offset from the OS before the window reports; a real UTC+0 is
    // valid. The window's later report wins.
    if !hub::offset_known() {
        hub::set_utc_offset_min(os_offset);
    }
    let sources = production_sources();
    let mut printers_configured = false;
    if let Ok(fleet) = crate::print_lab::fleet_view(&config_dir) {
        printers_configured = !fleet.printers.is_empty();
    }
    *LOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
        config_dir,
        sources,
        fragments: Fragments {
            printers_configured,
            ..Fragments::default()
        },
    });
    nyx_agent::route::contention::on_sample(on_contention_sample);
    publish();
}

/// Test helper: start with fake sources. Replaces production sources.
#[cfg(test)]
pub fn start_with(config_dir: PathBuf, sources: Sources) {
    STARTED.store(true, Ordering::SeqCst);
    *LOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
        config_dir,
        sources,
        fragments: Fragments::default(),
    });
    publish();
}

fn on_contention_sample() {
    publish();
}

/// Rebuild and publish the context. Never blocks the caller on learning I/O.
pub fn publish() {
    let Some(built) = build() else {
        return;
    };
    hub::set_context(built);
}

fn build() -> Option<SituationalContext> {
    let mut guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.as_mut()?;
    let now_ms = nyx_core::now_ms();
    let src = state.sources.clone();
    let reading = (src.reading)();
    let prev_gpu = state.fragments.gpu_busy;
    let gpu_busy = gpu_busy_from_pct(reading.map(|r| r.gpu_pct).unwrap_or(None), prev_gpu);
    state.fragments.gpu_busy = gpu_busy;

    // Prune dismissals older than 24 h.
    let cut = now_ms.saturating_sub(DAY_MS);
    while state
        .fragments
        .dismissals
        .front()
        .is_some_and(|t| *t < cut)
    {
        state.fragments.dismissals.pop_front();
    }
    let dismissals = CountBucket::from_count(state.fragments.dismissals.len() as u32);

    // Latch Halt immediately on note_halt; never clear it from a stale
    // source read alone. Resume clears via note_halt_cleared under the
    // existing send/resume rules.
    let halted_live = (src.halted)(&state.config_dir, now_ms);
    if halted_live {
        state.fragments.halt_latched = true;
    }
    let halted = state.fragments.halt_latched || halted_live;

    let turn_busy = state.fragments.active_turns > 0 || state.fragments.shell_busy;
    let offset = (src.offset_min)();
    let (weekday, hour) = nyx_core::rhythm::local_slot(now_ms, offset);
    let print = if !state.fragments.printers_configured {
        PrintPhase::None
    } else {
        state.fragments.print
    };

    Some(SituationalContext {
        at_ms: now_ms,
        local_hour: hour.min(23) as u8,
        weekday,
        offset_known: (src.offset_known)(),
        quiet_hours: (src.quiet)(&state.config_dir, now_ms),
        gaming: (src.gaming)(),
        fullscreen: reading.is_some_and(|r| r.fullscreen),
        gpu_busy,
        on_battery: reading.is_some_and(|r| r.on_battery),
        contended: (src.contended)(),
        print,
        local_model: (src.local_model)(),
        net: (src.net)(),
        cloud_limited: (src.cloud_limited)(&state.config_dir, now_ms),
        turn_busy,
        halted,
        recent_dismissals: dismissals,
        error_streak: state.fragments.error_streak,
        stalled: state.fragments.stalled,
    })
}

/// Publish Halt immediately so a decision cannot act on a stale pre-Halt value.
pub fn note_halt() {
    with_fragments(|f| f.halt_latched = true);
    publish();
}

/// Clear the Halt latch when resume rules say so (re-checked on publish).
pub fn note_halt_cleared() {
    with_fragments(|f| f.halt_latched = false);
    publish();
}

/// A turn started. Overlapping turns keep busy until the last ends.
pub fn note_turn_begin() {
    with_fragments(|f| {
        f.active_turns = f.active_turns.saturating_add(1);
        f.error_streak = CountBucket::Zero;
        f.stalled = false;
    });
    publish();
}

/// A turn ended on every exit path (ok, error, cancel, panic).
pub fn note_turn_end() {
    with_fragments(|f| {
        f.active_turns = f.active_turns.saturating_sub(1);
        if f.active_turns == 0 {
            f.error_streak = CountBucket::Zero;
            f.stalled = false;
        }
    });
    publish();
}

/// Update the per-turn error / stall buckets while a turn is active.
pub fn note_turn_errors(streak: u32, stalled: bool) {
    with_fragments(|f| {
        f.error_streak = CountBucket::from_count(streak);
        f.stalled = stalled;
    });
    publish();
}

/// Shell-side busy (typing, decision waiting) without a running turn.
pub fn note_shell_busy(on: bool) {
    let mut changed = false;
    with_fragments(|f| {
        if f.shell_busy != on {
            f.shell_busy = on;
            changed = true;
        }
    });
    if changed {
        publish();
    }
}

/// Printer phase from an existing telemetry update. No names stored.
pub fn note_print(phase: PrintPhase) {
    with_fragments(|f| {
        f.printers_configured = true;
        f.print = phase;
    });
    publish();
}

/// Several printers: aggregate then publish.
pub fn note_prints(phases: &[PrintPhase]) {
    let aggregated = aggregate_print(phases);
    with_fragments(|f| {
        f.printers_configured = !phases.is_empty();
        f.print = if phases.is_empty() {
            PrintPhase::None
        } else {
            aggregated
        };
    });
    publish();
}

/// No printers configured.
pub fn note_no_printers() {
    note_printers_configured(false);
}

/// Fleet membership changed: keep the last phase when still configured.
pub fn note_printers_configured(configured: bool) {
    with_fragments(|f| {
        f.printers_configured = configured;
        if !configured {
            f.print = PrintPhase::None;
        }
    });
    publish();
}

/// Record a dismissal for the 24 h bucket (in-memory only).
pub fn note_dismissal(at_ms: u64) {
    with_fragments(|f| {
        f.dismissals.push_back(at_ms);
        let cut = at_ms.saturating_sub(DAY_MS);
        while f.dismissals.front().is_some_and(|t| *t < cut) {
            f.dismissals.pop_front();
        }
    });
    publish();
}

/// UTC offset changed (window clock, resume, DST). Newest window wins.
pub fn note_clock(offset_min: i32) {
    hub::set_utc_offset_min(offset_min);
    publish();
}

/// Bump generation so Forget discard can drop stale queued work (PR 2 hooks).
pub fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Current recording generation (Forget bumps this; PR 2 context log reads it).
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

fn with_fragments(f: impl FnOnce(&mut Fragments)) {
    let mut guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = guard.as_mut() {
        f(&mut state.fragments);
    }
}

/// Whether the publisher has been started in this process.
pub fn started() -> bool {
    STARTED.load(Ordering::Relaxed) && LOCK.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Increment the in-turn error streak (and optional stall bit) from a live signal.
pub fn note_turn_error(stalled: bool) {
    let (streak, already_stalled) = {
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(state) => {
                let next = match state.fragments.error_streak {
                    CountBucket::Zero => 1,
                    CountBucket::One => 2,
                    CountBucket::Few => 4,
                    CountBucket::Many => 5,
                };
                (next, state.fragments.stalled)
            }
            None => (1, false),
        }
    };
    note_turn_errors(streak, already_stalled || stalled);
}

#[cfg(test)]
#[path = "situational_tests.rs"]
mod tests;
