//! The governor's sample step, shared by every shell: one [`Sampler`] per
//! app turns each reading of the machine into a level
//! ([`local_governor`](nyx_core::local_governor)), hands changes to
//! [`local_gov`](super::local_gov), and runs the sidecar's ticks (a game
//! cutting a GPU server, restarts, scaling, keep-warm, idle unload, the
//! unattended draft speed test). A shell supplies only its readers.
//!
//! [`start`] runs it on its own thread with the readers every desktop has
//! here: power, heat and free memory from [`crate::device`], and the
//! shell's game reader, read every sample so a game frees the GPU within one.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nyx_core::local_governor::{self as g, Governor, Level, Memory, Rules, Signals, Want};
use nyx_core::local_profile::Thermal;

use super::local_game_reload::{self as reload, Decision, Facts, Hold, Phase, Sample, Tracker};
use super::{local, local_autoconfig, local_gov, local_scale, local_sidecar, local_spec};

/// Slow signals (power, heat, memory, the app lists) are read every this many samples.
pub const SLOW_EVERY: u32 = 5;

/// Reads how busy the GPU is with other apps' work (a percent), where this
/// PC can tell. Set once by a shell that has a reader.
type GpuProbe = Arc<dyn Fn() -> Option<u8> + Send + Sync>;

static GPU_PROBE: Mutex<Option<GpuProbe>> = Mutex::new(None);

/// A shell's GPU busy reader, read while a game runs to tell when it has
/// finished loading.
pub fn set_gpu_probe(probe: GpuProbe) {
    *GPU_PROBE.lock().unwrap_or_else(|e| e.into_inner()) = Some(probe);
}

/// Reads whether Behavior's quiet hours are on at the window's clock.
type QuietProbe = Arc<dyn Fn() -> bool + Send + Sync>;

static QUIET_PROBE: Mutex<Option<QuietProbe>> = Mutex::new(None);

/// A shell's quiet-hours reader, read on the slow tick.
pub fn set_quiet_probe(probe: QuietProbe) {
    *QUIET_PROBE.lock().unwrap_or_else(|e| e.into_inner()) = Some(probe);
}

/// Reads the seconds since the last keyboard or mouse input, where this PC
/// can tell.
type IdleProbe = Arc<dyn Fn() -> Option<u64> + Send + Sync>;

static IDLE_PROBE: Mutex<Option<IdleProbe>> = Mutex::new(None);

/// A shell's idle reader, read on the slow tick.
pub fn set_idle_probe(probe: IdleProbe) {
    *IDLE_PROBE.lock().unwrap_or_else(|e| e.into_inner()) = Some(probe);
}

fn idle_secs() -> Option<u64> {
    let probe = IDLE_PROBE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    probe.and_then(|p| p())
}

fn quiet_hours_now() -> bool {
    let probe = QUIET_PROBE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    probe.is_some_and(|p| p())
}

fn gpu_pct() -> Option<u8> {
    let probe = GPU_PROBE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    probe.and_then(|p| p())
}

/// The governor and its rules, between samples.
#[derive(Default)]
pub struct Sampler {
    gov: Governor,
    rules: Rules,
    tick: u32,
    game: GameRun,
    /// What the last slow tick told the unattended tests.
    #[cfg(test)]
    last_quiet: nyx_core::local_draft::Quiet,
}

/// One game's course for the guarded reload.
#[derive(Default)]
struct GameRun {
    tracker: Tracker,
    phase: Option<Phase>,
    /// A light model was started beside this game: the governor holds at
    /// Throttle instead of Unload until the game ends.
    co_run: bool,
    /// One reload per game; a failed start is not retried every sample.
    attempted: bool,
    last_hold: Option<Hold>,
}

impl Sampler {
    pub fn new() -> Self {
        Self::default()
    }

    /// This sample reads the slow signals too.
    pub fn slow(&self) -> bool {
        self.tick.is_multiple_of(SLOW_EVERY)
    }

    /// The level these signals call for now, applied when it changes. A
    /// known game steps down at its first sample.
    pub fn observe(&mut self, s: &Signals, now_ms: u64) -> Option<Want> {
        let want = g::target(s, &self.rules).map(|w| self.beside_game(w));
        let allowed_fg = s.foreground.as_deref().is_some_and(|app| {
            self.rules
                .allow
                .iter()
                .any(|a| a.trim().eq_ignore_ascii_case(app))
        });
        let fullscreen_or_game = s.game == Some(true)
            || (s.fullscreen == Some(true) && !allowed_fg && self.rules.pause_for_games);
        if let Some(level) = self.gov.observe_want(want, now_ms) {
            local_gov::apply(level, want.map_or("normal use", |w| w.reason));
        } else if let Some(w) = want {
            if w.level == self.gov.level && w.reason != local_gov::reason() {
                local_gov::apply(self.gov.level, w.reason);
            }
        } else if self.gov.level == Level::Normal && local_gov::reason() != "normal use" {
            local_gov::apply(Level::Normal, "normal use");
        }
        super::fleet_compute::set_sample_paused_for_game(
            fullscreen_or_game
                || (self.gov.level == Level::Unload && g::game_reason(local_gov::reason())),
        );
        want
    }

    /// While a light model runs beside the game the governor holds at
    /// Throttle: the same reason, so launches stay on the CPU.
    fn beside_game(&self, w: Want) -> Want {
        if self.game.co_run && w.level == Level::Unload && g::game_reason(w.reason) {
            Want {
                level: Level::Throttle,
                reason: w.reason,
            }
        } else {
            w
        }
    }

    /// Local AI is off or not installed: forget any pause so switching on
    /// starts normally, and keep the idle rule running (a speed test can
    /// load the model while the switch is off).
    pub fn idle(&mut self) {
        if self.gov.level != Level::Normal {
            self.gov = Governor::new();
            local_gov::apply(Level::Normal, "normal use");
        }
        super::fleet_compute::set_sample_paused_for_game(false);
        self.game = GameRun::default();
        let _ = local_sidecar::take_co_run_failed();
        local_sidecar::tick_idle_unload();
    }

    /// One sample: `s` from the shell's readers, `room` from the slow tick
    /// (`None` keeps the last). Reloads the rules from `governor.json` on
    /// the slow tick.
    pub fn step(&mut self, config_dir: &Path, s: &Signals, room: Option<local_scale::Room>) {
        self.step_at(config_dir, s, room, now_ms());
    }

    /// [`Self::step`] at an explicit monotonic/unix `now` timestamp in ms.
    pub fn step_at(
        &mut self,
        config_dir: &Path,
        s: &Signals,
        room: Option<local_scale::Room>,
        now: u64,
    ) {
        let slow = self.slow();
        if slow {
            self.rules = std::fs::read_to_string(config_dir.join("local").join("governor.json"))
                .map(|t| Rules::from_json(&t))
                .unwrap_or_default();
        }
        self.tick = self.tick.wrapping_add(1);
        let want = self.observe(s, now);
        // Sharing the GPU with a game: when it takes much more VRAM than was
        // free with the model loaded, relaunch into what is left. What this
        // sample sees decides, so battery or heat alone never restarts it.
        if slow
            && local_gov::level() == Level::Throttle
            && want
                .is_some_and(|w| w.level == Level::Throttle && local_scale::gaming_reason(w.reason))
            && local_autoconfig::vram_dropped_since_launch()
        {
            local_gov::request_restart();
        }
        local_sidecar::tick_governor();
        if let Some(room) = room {
            local_scale::set_room(room, now);
        }
        if !super::contention::holds_back() {
            self.tick_game_reload(config_dir, s, room, slow, now);
        }
        if slow {
            local_sidecar::set_quiet_hours(quiet_hours_now());
        }
        local_sidecar::tick_scale(config_dir);
        local_sidecar::tick_swap_back(config_dir);
        local_sidecar::tick_quiet_unload();
        local_sidecar::tick_keep_warm(config_dir, local::warm_wanted());
        local_sidecar::tick_idle_unload();
        if slow {
            local_sidecar::tick_prewarm(config_dir);
            let q = quiet(s, want.is_none_or(|w| w.level >= Level::Normal));
            #[cfg(test)]
            {
                self.last_quiet = q;
            }
            local_spec::tick_auto_test(config_dir, &q);
            super::hardware_profiler::tick(config_dir, &q);
        }
    }
}

impl Sampler {
    /// The guarded reload: read how the game's loading is going from the slow
    /// readings, and once it has settled, bring back the lightest model for
    /// what the user last did (see `local_game_reload`).
    fn tick_game_reload(
        &mut self,
        config_dir: &Path,
        s: &Signals,
        room: Option<local_scale::Room>,
        slow: bool,
        now: u64,
    ) {
        if s.game != Some(true) {
            if self.game.phase.is_some() {
                self.game = GameRun::default();
                let _ = local_sidecar::take_co_run_failed();
            }
            return;
        }
        if self.game.co_run && local_sidecar::take_co_run_failed() {
            self.game.co_run = false;
            self.revert_from_co_run(s, now);
        }
        if !slow {
            return;
        }
        let phase = self.game.tracker.observe(Sample {
            at_ms: now,
            game: true,
            free_vram_mb: room.and_then(|r| r.free_vram_mb),
            free_ram_mb: room.map(|r| r.free_ram_mb),
            gpu_pct: gpu_pct(),
        });
        self.game.phase = Some(phase);
        if self.game.co_run || self.game.attempted {
            return;
        }
        let on_disk = local_sidecar::reload_candidates(config_dir);
        let decision = reload::decide(&Facts {
            enabled: self.rules.pause_for_games && self.rules.unload_for_games,
            phase,
            now_ms: now,
            last_use: local_sidecar::last_local_use(),
            loaded: local_sidecar::is_loaded_or_loading(),
            room,
            on_disk: &on_disk,
        });
        match decision {
            Decision::Load { model, mode } => {
                self.game.attempted = true;
                self.game.co_run = true;
                self.gov.force(Level::Throttle, now);
                local_gov::apply(Level::Throttle, local_gov::reason());
                let started = local_sidecar::reload_beside_game(config_dir, model, mode);
                self.finish_co_run_start(started, s, now);
            }
            Decision::Hold(hold) => {
                if self.game.last_hold != Some(hold) {
                    self.game.last_hold = Some(hold);
                    crate::route::local_health::log_to(
                        config_dir,
                        "game_reload_held",
                        Some(hold.words()),
                        None,
                    );
                }
            }
        }
    }

    fn finish_co_run_start(&mut self, started: bool, s: &Signals, now: u64) {
        if !started {
            self.game.co_run = false;
            self.revert_from_co_run(s, now);
        }
    }

    fn revert_from_co_run(&mut self, s: &Signals, now: u64) {
        let want = g::target(s, &self.rules);
        let level = want.map_or(Level::Unload, |w| w.level);
        let reason = want.map_or(local_gov::reason(), |w| w.reason);
        self.gov.force(level, now);
        local_gov::apply(level, reason);
    }
}

/// What the unattended draft speed test reads from one sample: `calm` when
/// the governor wants nothing slowed. The model kept warm by default may be
/// stopped for a test; one that covers for the cloud may not.
pub fn quiet(s: &Signals, calm: bool) -> nyx_core::local_draft::Quiet {
    nyx_core::local_draft::Quiet {
        calm: calm
            && local_gov::level() >= Level::Normal
            && !super::contention::holds_back()
            && !super::local_resident::held(),
        on_battery: s.power.as_ref().is_some_and(|p| p.battery && !p.on_ac),
        game: s.game == Some(true) || s.fullscreen == Some(true),
        user_idle_secs: s.idle_secs,
        model_idle_secs: local_sidecar::secs_since_request(),
        in_flight: local_sidecar::in_flight(),
        warm_wanted: local::needed(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The signals [`start`]'s readers give: `game` every sample, the rest
/// (power, heat, idle time, free RAM against `total_mb`) as last read on the
/// slow tick.
pub fn signals(
    game: Option<bool>,
    slow: &SlowRead,
    total_mb: Option<u64>,
    needed: bool,
) -> Signals {
    Signals {
        game,
        idle_secs: slow.idle_secs,
        power: slow.power,
        thermal: slow.thermal,
        memory: match (slow.free_ram_mb, total_mb) {
            (Some(avail_mb), Some(total_mb)) => Some(Memory { avail_mb, total_mb }),
            _ => None,
        },
        needed,
        ..Signals::default()
    }
}

/// The slow tick's readings for [`signals`].
#[derive(Debug, Clone, Default)]
pub struct SlowRead {
    pub power: Option<nyx_core::local_profile::PowerInfo>,
    pub thermal: Thermal,
    pub free_ram_mb: Option<u64>,
    pub idle_secs: Option<u64>,
}

fn read_slow() -> SlowRead {
    #[cfg(target_os = "linux")]
    let thermal = crate::device::thermal_now();
    #[cfg(not(target_os = "linux"))]
    let thermal = Thermal::Unknown;
    SlowRead {
        power: crate::device::power_quick(),
        thermal,
        free_ram_mb: crate::device::free_ram_now(),
        idle_secs: idle_secs(),
    }
}

/// Run the sampler on its own thread, once per process. `game` is the
/// shell's game reader (`None` where it can't tell).
pub fn start(config_dir: PathBuf, game: impl Fn() -> Option<bool> + Send + 'static) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    super::contention::start(config_dir.clone());
    let spawned = std::thread::Builder::new()
        .name("local-governor".into())
        .spawn(move || {
            local_gov::set_log_dir(config_dir.join("local"));
            // Every launch plans against the memory free right now.
            local_autoconfig::set_free_probe(std::sync::Arc::new(|| local_autoconfig::FreeNow {
                vram_free_mb: crate::device::free_vram_now(&local_autoconfig::launch_gpus_now()),
                ram_free_mb: crate::device::free_ram_now(),
            }));
            local_autoconfig::set_card_probe(std::sync::Arc::new(crate::device::free_vram_each));
            run(&config_dir, &game)
        });
    if spawned.is_err() {
        STARTED.store(false, Ordering::SeqCst);
    }
}

/// Free dedicated VRAM the Windows budget left on the cards a model runs on,
/// when it read any. It already counts what the loaded model holds.
fn os_room_mb(p: Option<&nyx_core::local_profile::LocalProfile>) -> Option<u64> {
    let p = p.filter(|p| p.os == "windows")?;
    let mb: u64 = p
        .device_plan()
        .gpus
        .iter()
        .filter(|g| g.discrete())
        .filter_map(|g| g.free_vram_mb)
        .sum();
    (mb > 0).then_some(mb)
}

/// Free VRAM for the swap planner: the live reading, capped on Windows at
/// what one process keeps in dedicated memory. Where nothing reads free VRAM
/// (AMD on Windows), that dedicated share less the model loaded now
/// (`loaded_mb`), so a split shows before it loads. Without a profile or a
/// dedicated GPU, the raw reading.
pub(crate) fn room_vram_mb(
    profile: Option<nyx_core::local_profile::LocalProfile>,
    now: Option<u64>,
    loaded_mb: u64,
) -> Option<u64> {
    let Some(p) = profile else {
        return now;
    };
    let free_now = local_autoconfig::FreeNow {
        vram_free_mb: now,
        ram_free_mb: None,
    };
    let room = local_autoconfig::with_free_now(p, free_now).gpu_room_mb();
    match (room, now) {
        (0, _) => now,
        (room, Some(_)) => Some(room),
        (room, None) => Some(room.saturating_sub(loaded_mb)),
    }
}

/// Size of the model file loaded now, in MiB.
fn loaded_file_mb() -> u64 {
    local_sidecar::loaded()
        .and_then(|l| std::fs::metadata(&l.model).ok())
        .map_or(0, |m| m.len() / (1_024 * 1_024))
}

fn run(config_dir: &Path, game: &dyn Fn() -> Option<bool>) {
    let mut sampler = Sampler::new();
    let mut slow = SlowRead::default();
    let total_mb = crate::device::ram_mb();
    loop {
        if !(local::switched_on() && local_sidecar::assets_present(config_dir)) {
            sampler.idle();
            super::contention::note_game(false);
            std::thread::sleep(Duration::from_secs(10));
            continue;
        }
        let room = sampler.slow().then(|| {
            slow = read_slow();
            let profile = local_autoconfig::launch_profile();
            // Windows: the OS's dedicated budget for one process (DXGI),
            // which AMD cards there have in place of a driver reading.
            #[cfg(windows)]
            let profile = profile.map(crate::device::windows_vram::limit_profile);
            let plan = profile.as_ref().map(|p| p.device_plan().gpus);
            let now = crate::device::free_vram_now(&plan.unwrap_or_default())
                .or_else(|| os_room_mb(profile.as_ref()));
            slow.free_ram_mb.map(|free_ram_mb| local_scale::Room {
                free_vram_mb: room_vram_mb(profile, now, loaded_file_mb()),
                free_ram_mb,
                cpu_busy_pct: crate::device::cpu_busy_pct(),
                on_battery: slow.power.as_ref().is_some_and(|p| p.battery && !p.on_ac),
                // The GPU shares RAM (Apple silicon), from the hardware read.
                unified: local_autoconfig::profile()
                    .is_some_and(|p| p.gpus.iter().any(|g| g.unified)),
            })
        });
        let game_on = game();
        super::contention::note_game(game_on == Some(true));
        let s = signals(game_on, &slow, total_mb, local::needed());
        sampler.step(config_dir, &s, room.flatten());
        std::thread::sleep(Duration::from_millis(g::interval_ms(s.power.as_ref())));
    }
}

#[cfg(test)]
#[path = "local_sampler_tests.rs"]
mod tests;
