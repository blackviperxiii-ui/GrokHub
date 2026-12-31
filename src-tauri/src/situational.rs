//! Live [`nyx_core::learn::now::SituationalContext`] for the learning hub.
//!
//! One writer merges cached fragments (turns, Halt, printer phase, dismissals)
//! with existing polls (game guard, contention reading, connectivity, local
//! model, quiet hours) and publishes an immutable copy through
//! [`nyx_core::learn::hub::set_context`]. No per-learner polling loop: hooks
//! and the existing contention watch drive updates.
//!
//! Hot-path hooks (chat turn begin/end, printer status) only touch in-memory
//! state. Disk-backed quiet / Halt / quota values are refreshed off that path
//! (startup and the contention sample).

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

/// Injectable memory-only reads for tests and production probes that never
/// touch the filesystem. Disk-backed quiet / Halt / quota live in [`DiskCache`].
#[derive(Clone)]
pub struct Sources {
    pub gaming: fn() -> Tri,
    pub reading: fn() -> Option<CachedReading>,
    pub contended: fn() -> bool,
    pub local_model: fn() -> LocalModel,
    pub net: fn() -> Net,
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

/// Cached values that would otherwise require reading settings / Halt / quota
/// files. Refreshed off the chat and printer hot paths.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct DiskCache {
    quiet: bool,
    halted: bool,
    cloud_limited: bool,
}

#[derive(Default)]
struct Fragments {
    active_turns: u32,
    /// User typing or a decision waiting (shell-side busy without a turn).
    shell_busy: bool,
    error_streak: CountBucket,
    stalled: bool,
    /// Sticky Halt published immediately on [`note_halt`]. Cleared when the
    /// live Halt cache says the hold has ended (expiry or resume), but only
    /// after it has been observed live at least once — so a publish between
    /// latch and stamp write cannot drop Halt early.
    halt_latched: bool,
    /// Live Halt was seen true while latched.
    halt_confirmed: bool,
    /// When a timed Halt hold ends (unix ms). `None` while unconfirmed, after
    /// clear, or when `haltHoldMin` is 0 (until send). Checked in memory on
    /// every publish so expiry does not depend on the contention sample.
    halt_expires_at_ms: Option<u64>,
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
    disk: DiskCache,
    /// Test-only: quiet/halted/cloud come from these fns instead of disk.
    #[cfg(test)]
    test_disk: Option<TestDiskSources>,
    /// Counts disk refresh calls (tests assert hot paths skip this).
    disk_refresh_count: u64,
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) struct TestDiskSources {
    quiet: fn() -> bool,
    halted: fn() -> bool,
    cloud_limited: fn() -> bool,
    /// Timed Halt deadline while `halted` is true; `None` = until send.
    halt_expires_at_ms: fn() -> Option<u64>,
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
        local_model: read_local_model,
        net: read_net,
        offset_min: || {
            scheduler::utc_offset().unwrap_or(chrono::Local::now().offset().local_minus_utc() / 60)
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

fn quiet_hours_from_disk(config_dir: &Path, now_ms: u64) -> bool {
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

fn cloud_limited_from_disk(config_dir: &Path, now_ms: u64) -> bool {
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
    let mut state = State {
        config_dir,
        sources,
        fragments: Fragments {
            printers_configured,
            ..Fragments::default()
        },
        disk: DiskCache::default(),
        #[cfg(test)]
        test_disk: None,
        disk_refresh_count: 0,
    };
    refresh_disk_cache(&mut state);
    *LOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
    nyx_agent::route::contention::on_sample(on_contention_sample);
    publish();
}

/// Test helper: start with fake sources. Replaces production sources.
#[cfg(test)]
pub fn start_with(config_dir: PathBuf, sources: Sources, disk: TestDiskSources) {
    STARTED.store(true, Ordering::SeqCst);
    let mut state = State {
        config_dir,
        sources,
        fragments: Fragments::default(),
        disk: DiskCache::default(),
        test_disk: Some(disk),
        disk_refresh_count: 0,
    };
    refresh_disk_cache(&mut state);
    *LOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
    publish();
}

fn on_contention_sample() {
    // Off the chat/printer hot path: refresh disk-backed caches, then publish.
    refresh_and_publish();
}

/// Refresh quiet / Halt / quota from disk (or test injectors), then publish.
pub fn refresh_and_publish() {
    let mut guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.as_mut() else {
        return;
    };
    refresh_disk_cache(state);
    publish_locked(state);
}

fn refresh_disk_cache(state: &mut State) {
    state.disk_refresh_count = state.disk_refresh_count.saturating_add(1);
    let now_ms = nyx_core::now_ms();
    #[cfg(test)]
    if let Some(disk) = state.test_disk {
        state.disk.quiet = (disk.quiet)();
        state.disk.halted = (disk.halted)();
        state.disk.cloud_limited = (disk.cloud_limited)();
        let expires = if state.disk.halted {
            (disk.halt_expires_at_ms)()
        } else {
            None
        };
        apply_halt_from_cache(&mut state.fragments, state.disk.halted, expires);
        return;
    }
    state.disk.quiet = quiet_hours_from_disk(&state.config_dir, now_ms);
    let (halted, expires) = crate::night::halt_view(&state.config_dir, now_ms);
    state.disk.halted = halted;
    state.disk.cloud_limited = cloud_limited_from_disk(&state.config_dir, now_ms);
    apply_halt_from_cache(&mut state.fragments, halted, expires);
}

/// Apply Halt latch rules from a (cached) live Halt bit and optional deadline.
fn apply_halt_from_cache(
    fragments: &mut Fragments,
    live_halted: bool,
    expires_at_ms: Option<u64>,
) {
    if live_halted {
        fragments.halt_latched = true;
        fragments.halt_confirmed = true;
        fragments.halt_expires_at_ms = expires_at_ms;
    } else if fragments.halt_confirmed {
        // Expiry or resume: live Halt ended after we had confirmed it.
        fragments.halt_latched = false;
        fragments.halt_confirmed = false;
        fragments.halt_expires_at_ms = None;
    }
    // else: latched but not yet confirmed — keep the sticky Halt until the
    // stamp is readable or note_halt_cleared runs.
}

/// Clear a timed Halt hold from memory alone when its deadline has passed.
/// Independent of the contention sample (local models may be off).
fn expire_halt_if_due(fragments: &mut Fragments, disk: &mut DiskCache, now_ms: u64) {
    if !fragments.halt_confirmed {
        return;
    }
    let Some(until) = fragments.halt_expires_at_ms else {
        return;
    };
    if now_ms < until {
        return;
    }
    fragments.halt_latched = false;
    fragments.halt_confirmed = false;
    fragments.halt_expires_at_ms = None;
    disk.halted = false;
}

/// Rebuild and publish the context from in-memory state only.
/// Never reads settings, Halt stamp, or quota files.
pub fn publish() {
    let mut guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.as_mut() else {
        return;
    };
    publish_locked(state);
}

/// Build + hub write while holding [`LOCK`], with a monotonic seq so a stale
/// snapshot cannot clobber a newer one even if set_context races.
fn publish_locked(state: &mut State) {
    let built = build_from_state(state);
    let seq = hub::next_context_seq();
    hub::set_context_at(built, seq);
}

fn build_from_state(state: &mut State) -> SituationalContext {
    let now_ms = nyx_core::now_ms();
    // Timed Halt ends in memory even when the contention watch skips samples
    // (local models off / missing sidecar assets).
    expire_halt_if_due(&mut state.fragments, &mut state.disk, now_ms);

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

    // Halt from the in-memory latch + cached live bit only (no disk here).
    let halted = state.fragments.halt_latched || state.disk.halted;

    let turn_busy = state.fragments.active_turns > 0 || state.fragments.shell_busy;
    let offset = (src.offset_min)();
    let (weekday, hour) = nyx_core::rhythm::local_slot(now_ms, offset);
    let print = if !state.fragments.printers_configured {
        PrintPhase::None
    } else {
        state.fragments.print
    };

    SituationalContext {
        at_ms: now_ms,
        local_hour: hour.min(23) as u8,
        weekday,
        offset_known: (src.offset_known)(),
        quiet_hours: state.disk.quiet,
        gaming: (src.gaming)(),
        fullscreen: reading.is_some_and(|r| r.fullscreen),
        gpu_busy,
        on_battery: reading.is_some_and(|r| r.on_battery),
        contended: (src.contended)(),
        print,
        local_model: (src.local_model)(),
        net: (src.net)(),
        cloud_limited: state.disk.cloud_limited,
        turn_busy,
        halted,
        halt_expires_at_ms: state.fragments.halt_expires_at_ms,
        recent_dismissals: dismissals,
        error_streak: state.fragments.error_streak,
        stalled: state.fragments.stalled,
    }
}

/// Mutate fragments and publish under one lock (no release between).
fn mutate_and_publish(f: impl FnOnce(&mut Fragments, &mut DiskCache)) {
    let mut guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.as_mut() else {
        return;
    };
    f(&mut state.fragments, &mut state.disk);
    publish_locked(state);
}

/// Publish Halt immediately so a decision cannot act on a stale pre-Halt value.
/// Updates the in-memory Halt cache; does not read the stamp file.
pub fn note_halt() {
    mutate_and_publish(|frag, disk| {
        frag.halt_latched = true;
        // Stamp may not be on disk yet; leave halt_confirmed false until a
        // refresh sees live Halt (or clear via note_halt_cleared / expiry).
        disk.halted = true;
    });
}

/// Clear the Halt latch when resume rules say so.
pub fn note_halt_cleared() {
    mutate_and_publish(|frag, disk| {
        frag.halt_latched = false;
        frag.halt_confirmed = false;
        frag.halt_expires_at_ms = None;
        disk.halted = false;
    });
}

/// A turn started. Overlapping turns keep busy until the last ends.
pub fn note_turn_begin() {
    mutate_and_publish(|f, _| {
        f.active_turns = f.active_turns.saturating_add(1);
        f.error_streak = CountBucket::Zero;
        f.stalled = false;
    });
}

/// A turn ended on every exit path (ok, error, cancel, panic).
pub fn note_turn_end() {
    mutate_and_publish(|f, _| {
        f.active_turns = f.active_turns.saturating_sub(1);
        if f.active_turns == 0 {
            f.error_streak = CountBucket::Zero;
            f.stalled = false;
        }
    });
}

/// Update the per-turn error / stall buckets while a turn is active.
pub fn note_turn_errors(streak: u32, stalled: bool) {
    mutate_and_publish(|f, _| {
        f.error_streak = CountBucket::from_count(streak);
        f.stalled = stalled;
    });
}

/// Shell-side busy (typing, decision waiting) without a running turn.
pub fn note_shell_busy(on: bool) {
    let mut guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = guard.as_mut() else {
        return;
    };
    if state.fragments.shell_busy == on {
        return;
    }
    state.fragments.shell_busy = on;
    publish_locked(state);
}

/// Printer phase from an existing telemetry update. No names stored.
pub fn note_print(phase: PrintPhase) {
    mutate_and_publish(|f, _| {
        f.printers_configured = true;
        f.print = phase;
    });
}

/// Several printers: aggregate then publish.
pub fn note_prints(phases: &[PrintPhase]) {
    let aggregated = aggregate_print(phases);
    mutate_and_publish(|f, _| {
        f.printers_configured = !phases.is_empty();
        f.print = if phases.is_empty() {
            PrintPhase::None
        } else {
            aggregated
        };
    });
}

/// No printers configured.
pub fn note_no_printers() {
    note_printers_configured(false);
}

/// Fleet membership changed: keep the last phase when still configured.
pub fn note_printers_configured(configured: bool) {
    mutate_and_publish(|f, _| {
        f.printers_configured = configured;
        if !configured {
            f.print = PrintPhase::None;
        }
    });
}

/// Record a dismissal for the 24 h bucket (in-memory only).
pub fn note_dismissal(at_ms: u64) {
    mutate_and_publish(|f, _| {
        f.dismissals.push_back(at_ms);
        let cut = at_ms.saturating_sub(DAY_MS);
        while f.dismissals.front().is_some_and(|t| *t < cut) {
            f.dismissals.pop_front();
        }
    });
}

/// UTC offset changed (window clock, resume, DST). Newest window wins.
pub fn note_clock(offset_min: i32) {
    hub::set_utc_offset_min(offset_min);
    // Offset is memory/atomic; refresh quiet hours off hot path would need
    // settings — callers that change the clock also hit contention refresh.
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
pub fn disk_refresh_count() -> u64 {
    LOCK.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|s| s.disk_refresh_count)
        .unwrap_or(0)
}

#[cfg(test)]
pub fn test_disk_sources(
    quiet: fn() -> bool,
    halted: fn() -> bool,
    cloud_limited: fn() -> bool,
    halt_expires_at_ms: fn() -> Option<u64>,
) -> TestDiskSources {
    TestDiskSources {
        quiet,
        halted,
        cloud_limited,
        halt_expires_at_ms,
    }
}

/// Test helper: set the in-memory Halt deadline without a disk refresh
/// (simulates local models off / no contention sample).
#[cfg(test)]
pub fn force_halt_expires_at(at_ms: u64) {
    let mut guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = guard.as_mut() {
        state.fragments.halt_expires_at_ms = Some(at_ms);
    }
}

#[cfg(test)]
#[path = "situational_tests.rs"]
mod tests;
