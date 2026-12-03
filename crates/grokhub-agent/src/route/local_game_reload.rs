//! The guarded reload after a game: when a game has finished loading, bring
//! back the lightest on-device model for what the user last did, if there is
//! room and they used a local model in the last hour. Pure decisions plus a
//! small tracker; [`local_sampler`](super::local_sampler) feeds it and
//! [`local_sidecar`](super::local_sidecar) loads what it picks.
//!
//! The unload side is the governor's: a game, a fullscreen app or a deny-list
//! app puts the level at Unload at the first sample, and the sidecar is cut
//! that tick, requests in flight included.
//!
//! **Game finished loading** is read from the machine, not a timer: the
//! game has been up for [`STABLE_MS`], and over that window the free RAM and
//! VRAM each moved by less than [`RAM_DRIFT_MB`] and [`VRAM_DRIFT_MB`] and the
//! GPU's busy share (when a reader gives one) by less than [`GPU_DRIFT_PCT`]
//! points. A game still pulling assets in keeps moving memory, so it never
//! settles; with no memory reading it never settles either.
//!
//! **Nothing loads** while the game is loading, when the setting that
//! detects games is off, when no local model was used within
//! [`RECENT_USE_MS`], when the lightest model for the mode doesn't fit with
//! headroom, or when none is on disk. Chat brings back the lightest model
//! that isn't a coding one; Code the lightest coding one. It loads on the
//! CPU like every game-time model (see `local_scale::Mode::Gaming`).

use std::path::PathBuf;

use grokhub_core::local_setup::LocalModel;

use super::local_scale::{self, Room};
use super::local_sidecar::SidecarHolder;
use super::local_swap;

/// The game must have been up this long, with steady readings, to count as
/// finished loading.
pub const STABLE_MS: u64 = 30_000;
/// And be seen at least this many times in that window.
pub const MIN_SAMPLES: usize = 3;
/// Free RAM may move by less than this over the window.
pub const RAM_DRIFT_MB: u64 = 512;
/// Free VRAM may move by less than this over the window.
pub const VRAM_DRIFT_MB: u64 = 256;
/// The GPU's busy share may move by less than this many points.
pub const GPU_DRIFT_PCT: u8 = 30;
/// A local model used longer ago than this is not brought back.
pub const RECENT_USE_MS: u64 = 3_600_000;
/// Free VRAM the game must still have: below it the game is squeezed and
/// spilling into RAM that the model would take.
pub const VRAM_HEADROOM_MB: u64 = 1_024;

/// One look at the machine while a game may be running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub at_ms: u64,
    pub game: bool,
    pub free_vram_mb: Option<u64>,
    pub free_ram_mb: Option<u64>,
    pub gpu_pct: Option<u8>,
}

/// Where the game is in loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    NoGame,
    Loading,
    Settled,
}

/// Samples of the current game, to tell when it stopped loading.
#[derive(Debug, Default)]
pub struct Tracker {
    since_ms: Option<u64>,
    window: Vec<Sample>,
}

fn spread(values: impl Iterator<Item = u64>) -> u64 {
    let (lo, hi) = values.fold((u64::MAX, 0), |(lo, hi), v| (lo.min(v), hi.max(v)));
    hi.saturating_sub(lo.min(hi))
}

impl Tracker {
    pub fn observe(&mut self, s: Sample) -> Phase {
        if !s.game {
            *self = Self::default();
            return Phase::NoGame;
        }
        let since = *self.since_ms.get_or_insert(s.at_ms);
        self.window.push(s);
        self.window.retain(|w| w.at_ms + STABLE_MS >= s.at_ms);
        if s.at_ms.saturating_sub(since) < STABLE_MS || self.window.len() < MIN_SAMPLES {
            return Phase::Loading;
        }
        if self.steady() {
            Phase::Settled
        } else {
            Phase::Loading
        }
    }

    fn steady(&self) -> bool {
        let w = &self.window;
        if w.iter().any(|s| s.free_ram_mb.is_none()) {
            return false;
        }
        if spread(w.iter().filter_map(|s| s.free_ram_mb)) >= RAM_DRIFT_MB {
            return false;
        }
        if w.iter().any(|s| s.free_vram_mb.is_some())
            && (w.iter().any(|s| s.free_vram_mb.is_none())
                || spread(w.iter().filter_map(|s| s.free_vram_mb)) >= VRAM_DRIFT_MB)
        {
            return false;
        }
        if w.iter().any(|s| s.gpu_pct.is_some()) {
            if w.iter().any(|s| s.gpu_pct.is_none()) {
                return false;
            }
            let drift = spread(w.iter().filter_map(|s| s.gpu_pct).map(u64::from));
            if drift >= u64::from(GPU_DRIFT_PCT) {
                return false;
            }
        }
        true
    }
}

/// Why nothing loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Game detection or unloading for games is off.
    Off,
    NoGame,
    StillLoading,
    AlreadyLoaded,
    NoRecentUse,
    NoRoom,
    NoModel,
}

impl Hold {
    /// The health-log line.
    pub fn words(self) -> &'static str {
        match self {
            Hold::Off => "game handling is off",
            Hold::NoGame => "no game is running",
            Hold::StillLoading => "the game is still loading",
            Hold::AlreadyLoaded => "a model is already loaded",
            Hold::NoRecentUse => "no local model was used in the last hour",
            Hold::NoRoom => "not enough free memory beside the game",
            Hold::NoModel => "no model on disk for what was last used",
        }
    }
}

/// What to do once the game's loading is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Load { model: PathBuf, mode: SidecarHolder },
    Hold(Hold),
}

/// Everything [`decide`] reads.
pub struct Facts<'a> {
    /// Game handling is on (the games setting and unloading for them).
    pub enabled: bool,
    pub phase: Phase,
    pub now_ms: u64,
    /// The surface and time of the user's last local-model request.
    pub last_use: Option<(SidecarHolder, u64)>,
    pub loaded: bool,
    pub room: Option<Room>,
    pub on_disk: &'a [(&'static LocalModel, PathBuf)],
}

fn right_job(m: &LocalModel, mode: SidecarHolder) -> bool {
    let coding = local_swap::coding_ok_for(m, true);
    coding == (mode == SidecarHolder::Code)
}

/// `m` fits in what the game leaves: RAM for the model with headroom, and
/// the game not squeezed for VRAM.
pub fn fits_beside_game(m: &LocalModel, room: &Room) -> bool {
    let ram_ok =
        m.run_mb + local_scale::HEADROOM_MB <= room.free_ram_mb * local_scale::RAM_SHARE_PCT / 100;
    ram_ok && room.free_vram_mb.is_none_or(|v| v >= VRAM_HEADROOM_MB)
}

/// The lightest model on disk for `mode` that fits `room`; the second value
/// says whether any model for the mode is on disk at all.
pub fn lightest_for(
    mode: SidecarHolder,
    on_disk: &[(&'static LocalModel, PathBuf)],
    room: &Room,
) -> (Option<PathBuf>, bool) {
    let mut any = false;
    let pick = on_disk
        .iter()
        .filter(|(m, _)| right_job(m, mode))
        .inspect(|_| any = true)
        .filter(|(m, _)| fits_beside_game(m, room))
        .min_by(|(a, _), (b, _)| a.run_mb.cmp(&b.run_mb).then(a.id.cmp(b.id)))
        .map(|(_, p)| p.clone());
    (pick, any)
}

pub fn decide(f: &Facts<'_>) -> Decision {
    let hold = |h| Decision::Hold(h);
    if !f.enabled {
        return hold(Hold::Off);
    }
    match f.phase {
        Phase::NoGame => return hold(Hold::NoGame),
        Phase::Loading => return hold(Hold::StillLoading),
        Phase::Settled => {}
    }
    if f.loaded {
        return hold(Hold::AlreadyLoaded);
    }
    let Some(mode) = f
        .last_use
        .filter(|(_, at)| f.now_ms.saturating_sub(*at) <= RECENT_USE_MS)
        .map(|(mode, _)| mode)
    else {
        return hold(Hold::NoRecentUse);
    };
    let Some(room) = f.room else {
        return hold(Hold::NoRoom);
    };
    match lightest_for(mode, f.on_disk, &room) {
        (Some(model), _) => Decision::Load { model, mode },
        (None, true) => hold(Hold::NoRoom),
        (None, false) => hold(Hold::NoModel),
    }
}

/// The notice for a model brought back.
pub fn loaded_notice(mode: SidecarHolder, name: &str) -> String {
    let what = match mode {
        SidecarHolder::Chat => "chat",
        SidecarHolder::Code => "coding",
    };
    format!("Your game has finished loading, so a light {what} model ({name}) is back beside it.")
}

/// The notice for the unload a game causes.
pub const UNLOAD_NOTICE: &str =
    "A game started, so the on-device model was unloaded to give it the memory and the GPU.";

#[cfg(test)]
#[path = "local_game_reload_tests.rs"]
mod tests;
