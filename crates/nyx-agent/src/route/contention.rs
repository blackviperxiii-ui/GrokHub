//! The contention watch: every second it reads what other apps do with the
//! machine. Once the machine has been busy for [`TRIP_MS`], routing moves to
//! [`CONTENDED_ONLINE`] and the local model's weights are unloaded. It comes
//! back only after [`COOLDOWN_MS`] of unbroken calm.
//!
//! The router reads the state through [`is_contended`], one atomic load.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use nyx_core::local_governor::Rules;
use nyx_core::local_profile::Thermal;

use super::local_autoconfig::{self as autoconfig, KvType};
use super::local_sidecar::{self, ContendedStop};
use crate::device::contention::{Own, Pool, Probe, Reading};

pub const POLL_MS: u64 = 1_000;
/// How long a busy reading holds before the state trips.
pub const TRIP_MS: u64 = 1_000;
/// Unbroken calm before routing may use the device again.
pub const COOLDOWN_MS: u64 = 45_000;
pub const GPU_BUSY_PCT: u8 = 75;
pub const LOW_BATTERY_PCT: u8 = 25;

/// The state while the machine is busy and the cloud takes the turns.
pub const CONTENDED_ONLINE: State = State::ContendedOnline;
pub const RULE: &str = "auto:contended_online";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle = 0,
    ContendedOnline = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Fullscreen,
    Game,
    Thermal,
    Battery,
    LowPower,
    HeavyApp,
    Gpu,
    Headroom,
}

impl Reason {
    pub fn words(self) -> &'static str {
        match self {
            Self::Fullscreen => "a fullscreen app is in front",
            Self::Game => "a game is running",
            Self::Thermal => "the machine is running hot",
            Self::Battery => "the battery is low",
            Self::LowPower => "low power mode is on",
            Self::HeavyApp => "a slicer or renderer is at work",
            Self::Gpu => "another app is keeping the GPU busy",
            Self::Headroom => "other apps hold the model's memory",
        }
    }
}

/// What the local model and its KV cache take, in MiB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Footprint {
    pub gpu_mb: u64,
    pub ram_mb: u64,
}

/// Room kept free beside the model: 5% of the pool, 256 to 768 MiB.
pub fn margin_mb(total_mb: u64) -> u64 {
    (total_mb / 20).clamp(256, 768)
}

/// The pool can't hold `need_mb` plus the margin once the model's own
/// share is given back.
fn short(pool: Pool, need_mb: u64, resident: bool) -> bool {
    if need_mb == 0 || pool.total_mb == 0 {
        return false;
    }
    // A need the whole pool barely holds was planned loosely; cap it so a
    // quiet machine never reads as busy.
    let need = need_mb.min(pool.total_mb * 9 / 10);
    let mine = match (resident, pool.own_mb) {
        (false, _) => 0,
        (true, Some(own)) if own > 0 => own,
        (true, _) => need,
    };
    let headroom = (pool.free_mb + mine).min(pool.total_mb);
    let margin = margin_mb(pool.total_mb).min(need / 10);
    headroom < need + margin
}

pub fn headroom_short(r: &Reading, f: Footprint, resident: bool) -> bool {
    if f.gpu_mb == 0 {
        return r.ram.is_some_and(|p| short(p, f.ram_mb, resident));
    }
    match r.gpu {
        Some(gpu) if r.unified => short(gpu, f.gpu_mb.max(f.ram_mb), resident),
        Some(gpu) => short(gpu, f.gpu_mb, resident),
        None => r
            .ram
            .is_some_and(|p| short(p, f.gpu_mb + f.ram_mb, resident)),
    }
}

/// The model's side of a judgement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Load {
    pub footprint: Option<Footprint>,
    /// The model holds memory now.
    pub resident: bool,
    /// The model is loading, so its share is in flux.
    pub starting: bool,
}

/// Why this reading counts as busy, worst first.
pub fn judge(r: &Reading, load: Load, rules: &Rules) -> Option<Reason> {
    let games = rules.pause_for_games && rules.unload_for_games;
    if games && r.game {
        return Some(Reason::Game);
    }
    if games && r.fullscreen {
        return Some(Reason::Fullscreen);
    }
    if r.thermal >= Thermal::Serious {
        return Some(Reason::Thermal);
    }
    if let Some(p) = r.power.filter(|p| p.battery) {
        if !p.on_ac && p.percent.is_some_and(|pct| pct < LOW_BATTERY_PCT) {
            return Some(Reason::Battery);
        }
        if p.power_saver && rules.throttle_on_battery {
            return Some(Reason::LowPower);
        }
    }
    if r.heavy_app {
        return Some(Reason::HeavyApp);
    }
    if r.gpu_pct.is_some_and(|pct| pct >= GPU_BUSY_PCT) {
        return Some(Reason::Gpu);
    }
    let f = load.footprint.filter(|_| !load.starting)?;
    headroom_short(r, f, load.resident).then_some(Reason::Headroom)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Tripped(Reason),
    Cleared,
}

/// Fast in, slow out: a busy spell must last [`TRIP_MS`] to trip, and calm
/// must last [`COOLDOWN_MS`] without a break to clear.
#[derive(Debug, Clone, Default)]
pub struct Hysteresis {
    state: State,
    reason: Option<Reason>,
    since: Option<u64>,
}

/// Samples land a little early or late of [`POLL_MS`].
const SLACK_MS: u64 = 100;

impl Hysteresis {
    pub fn state(&self) -> State {
        self.state
    }

    pub fn reason(&self) -> Option<Reason> {
        self.reason
    }

    pub fn observe(&mut self, busy: Option<Reason>, now_ms: u64) -> Option<Change> {
        let want_change = match self.state {
            State::Idle => busy.is_some(),
            State::ContendedOnline => busy.is_none(),
        };
        if let Some(r) = busy.filter(|_| self.state == State::ContendedOnline) {
            self.reason = Some(r);
        }
        if !want_change {
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert(now_ms);
        let wait = match self.state {
            State::Idle => TRIP_MS - SLACK_MS,
            State::ContendedOnline => COOLDOWN_MS,
        };
        if now_ms.saturating_sub(since) < wait {
            return None;
        }
        self.since = None;
        self.reason = busy;
        self.state = match busy {
            Some(_) => State::ContendedOnline,
            None => State::Idle,
        };
        Some(busy.map_or(Change::Cleared, Change::Tripped))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Unload {
    #[default]
    Done,
    Due,
    /// The device was the only route when the trip came.
    Held,
}

/// The watch between samples: the state machine and the unload each trip owes.
#[derive(Debug, Default)]
pub struct Watch {
    pub machine: Hysteresis,
    unload: Unload,
}

impl Watch {
    /// One sample. `local_required`: the device is the only route, so its
    /// model stays. `unload` is asked until it has finished once per trip.
    pub fn step(
        &mut self,
        busy: Option<Reason>,
        now_ms: u64,
        local_required: bool,
        unload: impl FnOnce(Reason) -> ContendedStop,
    ) -> Option<Change> {
        let change = self.machine.observe(busy, now_ms);
        match change {
            Some(Change::Tripped(_)) => self.unload = Unload::Due,
            Some(Change::Cleared) => self.unload = Unload::Done,
            None => {}
        }
        if self.unload == Unload::Held && !local_required {
            self.unload = Unload::Due;
        }
        if self.unload == Unload::Due
            && let Some(reason) = self.machine.reason()
        {
            self.unload = if local_required {
                Unload::Held
            } else {
                match unload(reason) {
                    ContendedStop::Later => Unload::Due,
                    ContendedStop::Unloaded | ContendedStop::NotLoaded => Unload::Done,
                }
            };
        }
        change
    }

    /// Background loads wait while this is on.
    pub fn holds_back(&self, local_required: bool) -> bool {
        self.machine.state() == CONTENDED_ONLINE && !local_required
    }
}

static STATE: AtomicU8 = AtomicU8::new(State::Idle as u8);
static HOLD_BACK: AtomicBool = AtomicBool::new(false);
static GAME: AtomicBool = AtomicBool::new(false);
static REASON: Mutex<Option<Reason>> = Mutex::new(None);
/// Last hardware reading from the 1 s watch. Learners read this instead of
/// starting another poll.
static LAST_READING: Mutex<Option<Reading>> = Mutex::new(None);
/// Optional listener (desktop situational context) after each sample.
static ON_SAMPLE: Mutex<Option<fn()>> = Mutex::new(None);

#[cfg(test)]
thread_local! {
    static TEST_STATE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub fn state() -> State {
    #[cfg(test)]
    if let Some(on) = TEST_STATE.with(std::cell::Cell::get) {
        return if on { CONTENDED_ONLINE } else { State::Idle };
    }
    match STATE.load(Ordering::Relaxed) {
        1 => CONTENDED_ONLINE,
        _ => State::Idle,
    }
}

/// The machine is busy: online turns go to the cloud.
pub fn is_contended() -> bool {
    state() == CONTENDED_ONLINE
}

/// No unprompted local load while the machine is busy and the cloud can answer.
pub fn holds_back() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_STATE.with(std::cell::Cell::get) {
        return on;
    }
    HOLD_BACK.load(Ordering::Relaxed)
}

/// Why the watch tripped, for logs and status.
pub fn reason() -> Option<Reason> {
    *REASON.lock().unwrap_or_else(|e| e.into_inner())
}

/// The shell's own game reading, handed over by the governor's sampler.
pub fn note_game(on: bool) {
    GAME.store(on, Ordering::Relaxed);
}

/// Bucketed-friendly copy of the last watch reading. `None` before the first
/// sample or while local AI is switched off.
pub fn last_reading() -> Option<Reading> {
    LAST_READING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Register a listener called after each sample is published. One slot; the
/// desktop situational builder owns it.
pub fn on_sample(listener: fn()) {
    *ON_SAMPLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
}

#[cfg(test)]
pub struct ForceContendedGuard(Option<bool>);

#[cfg(test)]
impl ForceContendedGuard {
    pub fn set(on: bool) -> Self {
        Self(TEST_STATE.with(|c| c.replace(Some(on))))
    }
}

#[cfg(test)]
impl Drop for ForceContendedGuard {
    fn drop(&mut self) {
        TEST_STATE.with(|c| c.set(self.0));
    }
}

fn publish(w: &Watch, local_required: bool) {
    *REASON.lock().unwrap_or_else(|e| e.into_inner()) = w.machine.reason();
    HOLD_BACK.store(w.holds_back(local_required), Ordering::Relaxed);
    STATE.store(w.machine.state() as u8, Ordering::Relaxed);
}

/// The device is the only way to answer, so its model stays loaded.
fn local_required(config_dir: &Path) -> bool {
    super::local::needed()
        || crate::code_panel::app_wide_local_only(config_dir)
        || local_sidecar::preferred_set(config_dir)
}

fn launch_footprint(loaded: &local_sidecar::Loaded, on_gpu: bool) -> Option<Footprint> {
    let meta = nyx_core::gguf::read_meta(&loaded.model).ok()?;
    if let Some(l) = &loaded.launch {
        let (gpu_mb, ram_mb) = autoconfig::launch_need_mb(&meta, l);
        return Some(Footprint { gpu_mb, ram_mb });
    }
    Some(full_footprint(&meta, on_gpu))
}

fn full_footprint(meta: &nyx_core::gguf::GgufMeta, on_gpu: bool) -> Footprint {
    let all =
        meta.file_mb + autoconfig::kv_mb(meta, 4_096, KvType::Q8) + autoconfig::overhead_mb(4_096);
    if on_gpu {
        Footprint {
            gpu_mb: all,
            ram_mb: 512,
        }
    } else {
        Footprint {
            gpu_mb: 0,
            ram_mb: all,
        }
    }
}

/// Before any launch is seen: the home model whole, only when it fits the
/// pool with room to spare. A larger one would be split, and its split is
/// unknown until it loads.
pub fn cold_footprint(full: Footprint, r: &Reading) -> Option<Footprint> {
    let (pool, need) = if full.gpu_mb > 0 {
        (r.gpu?, full.gpu_mb)
    } else {
        (r.ram?, full.ram_mb)
    };
    (need <= pool.total_mb * 8 / 10).then_some(full)
}

/// Remembers the latest launch's footprint, so the judgement stays the same
/// after that launch is unloaded.
#[derive(Default)]
struct Footprints {
    seen: Option<(u32, PathBuf)>,
    last: Option<Footprint>,
    cold_tried: bool,
}

impl Footprints {
    fn now(&mut self, config_dir: &Path, pid: Option<u32>, r: &Reading) -> Option<Footprint> {
        if let Some(pid) = pid {
            if let Some(l) = local_sidecar::loaded() {
                let fresh = self
                    .seen
                    .as_ref()
                    .is_none_or(|(p, m)| *p != pid || *m != l.model);
                // A stand-in is smaller than home; keep home's measure.
                if fresh && l.stand_in.is_none() {
                    let on_gpu = !l.bare_cpu && r.gpu.is_some();
                    self.last = launch_footprint(&l, on_gpu).or(self.last);
                    self.seen = Some((pid, l.model));
                    self.cold_tried = true;
                }
            }
        } else if !self.cold_tried {
            self.cold_tried = true;
            self.last = local_sidecar::find_model(config_dir)
                .and_then(|m| nyx_core::gguf::read_meta(&m).ok())
                .and_then(|meta| cold_footprint(full_footprint(&meta, r.gpu.is_some()), r));
        }
        self.last
    }
}

fn rules(config_dir: &Path) -> Rules {
    std::fs::read_to_string(config_dir.join("local").join("governor.json"))
        .map(|t| Rules::from_json(&t))
        .unwrap_or_default()
}

/// Start the watch once per process.
pub fn start(config_dir: PathBuf) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("local-contention".into())
        .spawn(move || run(&config_dir));
    if spawned.is_err() {
        STARTED.store(false, Ordering::SeqCst);
    }
}

fn run(config_dir: &Path) {
    let origin = Instant::now();
    let mut probe: Option<Probe> = None;
    let mut watch = Watch::default();
    let mut prints = Footprints::default();
    let mut limits = Rules::default();
    let mut tick = 0u32;
    loop {
        if tick.is_multiple_of(10) {
            let live = super::local::switched_on() && local_sidecar::assets_present(config_dir);
            if !live {
                watch = Watch::default();
                publish(&watch, false);
                probe = None;
                // Still notify situational listeners so Halt expiry, quiet
                // hours, and quota stay current when local models are off or
                // sidecar assets are missing (no hardware sample this tick).
                if let Some(listen) = *ON_SAMPLE.lock().unwrap_or_else(|e| e.into_inner()) {
                    listen();
                }
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            limits = rules(config_dir);
        }
        tick = tick.wrapping_add(1);
        let began = Instant::now();
        let (pid, starting) = local_sidecar::contention_view();
        let own = Own {
            pid,
            busy: starting || (pid.is_some() && local_sidecar::in_flight() > 0),
        };
        let mut r = probe.get_or_insert_with(Probe::default).read(own);
        r.game |= GAME.load(Ordering::Relaxed) || super::gaming::is_active();
        let load = Load {
            footprint: prints.now(config_dir, pid, &r),
            resident: pid.is_some(),
            starting,
        };
        let busy = judge(&r, load, &limits);
        let required = local_required(config_dir);
        let change = watch.step(busy, origin.elapsed().as_millis() as u64, required, |why| {
            // Routing leaves the device before its weights go.
            STATE.store(CONTENDED_ONLINE as u8, Ordering::Relaxed);
            HOLD_BACK.store(true, Ordering::Relaxed);
            local_sidecar::unload_for_contention(why.words())
        });
        publish(&watch, required);
        *LAST_READING.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        if let Some(listen) = *ON_SAMPLE.lock().unwrap_or_else(|e| e.into_inner()) {
            listen();
        }
        match change {
            Some(Change::Tripped(why)) => {
                if !required {
                    super::local_prewarm::cancel();
                }
                super::local_health::log_to(config_dir, "contended", Some(why.words()), None);
            }
            Some(Change::Cleared) => {
                super::local_health::log_to(config_dir, "contended_clear", None, None);
            }
            None => {}
        }
        let poll = Duration::from_millis(POLL_MS);
        std::thread::sleep(poll.saturating_sub(began.elapsed()));
    }
}

#[cfg(test)]
#[path = "contention_tests.rs"]
mod tests;
