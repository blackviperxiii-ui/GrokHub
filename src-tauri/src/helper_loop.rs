//! The PC helpers' once-a-minute tick for the shell: the daily rhythm counts a
//! minute while the user is at this window (and, opt-in, when games were last
//! played), and wind-down puts an idle PC to sleep once no agent task or
//! download of this app is running. It runs off the main thread and only
//! while the cabin's scheduler
//! beat is stale (the cabin runs the same helpers when it is open), the same
//! rule as `net_watch`. Nothing is read while both helpers are off.
//!
//! GPU busy comes from `nyx_desktop::signals` (nvidia-smi / AMD sysfs /
//! Windows PDH), with this process left out of the total. A PC that still
//! can't see a game, fullscreen or GPU signal stays blind and the Settings
//! page says so. The one-time set-up card isn't posted here: the page offers
//! the idle times itself.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nyx_core::rhythm;
use nyx_core::scheduler_lease::{read_lease, shell_may_fire};
use nyx_core::wind_down::{self, Busy, Machine, Step};
use tauri::{AppHandle, Manager};

const EVERY: Duration = Duration::from_secs(60);
/// No input for this long and the user isn't at the window.
const ACTIVE_WITHIN_SECS: u64 = 120;

/// What one tick did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Did {
    pub counted_minute: bool,
    pub slept: bool,
}

/// Start the tick thread.
pub fn start(config_dir: PathBuf, app: AppHandle) {
    crate::game_watch::runner::start(config_dir.clone());
    let _ = std::thread::Builder::new()
        .name("pc-helpers".into())
        .spawn(move || {
            let mut played_ms = None;
            loop {
                std::thread::sleep(EVERY);
                let now = nyx_core::now_ms();
                let offset = crate::scheduler::utc_offset().unwrap_or(0);
                let focused = app
                    .webview_windows()
                    .values()
                    .any(|w| w.is_focused().unwrap_or(false));
                let _ = tick(
                    &config_dir,
                    std::process::id(),
                    now,
                    offset,
                    focused,
                    &read_machine,
                    &|| app_busy(chat_busy(&app)),
                    &nyx_desktop::signals::sleep_pc,
                );
                let _ = count_played(&config_dir, now, offset, &mut played_ms, &|| {
                    nyx_core::steam::detect_root()
                        .map(|root| nyx_core::steam::read_library(&root))
                        .unwrap_or_default()
                });
            }
        });
}

/// Whether any open chat is in a turn.
fn chat_busy(app: &AppHandle) -> bool {
    let Some(state) = app.try_state::<crate::ShellState>() else {
        return false;
    };
    let chats = state.chats.lock().unwrap_or_else(|e| e.into_inner());
    chats
        .iter()
        .any(|(id, s)| s.busy() || crate::helper_asks::in_turn(id) || crate::card_chat::running(id))
}

/// This app's own work a sleep would cut off: a chat turn, a background,
/// workboard or scheduled run, or a download.
fn app_busy(chatting: bool) -> Option<Busy> {
    if chatting
        || crate::bg_runs::any_live()
        || crate::run_resume::live_count() > 0
        || !nyx_agent::live_session_ids().is_empty()
    {
        return Some(Busy::Task);
    }
    let updating = matches!(
        crate::shell_update::plugin::phase(),
        crate::shell_update::UpdatePhase::Downloading { .. }
    );
    (updating || crate::model_library::downloading() || crate::local_engine::downloading())
        .then_some(Busy::Download)
}

/// Count each game's new last-played time into the rhythm, when the user
/// opted in. The library is read at once and then once per sitting gap.
fn count_played(
    config_dir: &Path,
    now_ms: u64,
    offset_min: i32,
    last_ms: &mut Option<u64>,
    library: &dyn Fn() -> Vec<nyx_core::steam::SteamGame>,
) -> Result<bool, String> {
    let path = config_dir.join(rhythm::FILE_NAME);
    let r = rhythm::load(&path);
    if !r.on || !r.games_on {
        *last_ms = None;
        return Ok(false);
    }
    if last_ms.is_some_and(|at| now_ms.saturating_sub(at) < rhythm::SITTING_GAP_MS) {
        return Ok(false);
    }
    *last_ms = Some(now_ms);
    let games = library();
    crate::pc_helpers::locked(|| {
        let mut r = rhythm::load(&path);
        let mut counted = false;
        for g in &games {
            counted |= r.note_played(
                &g.app_id.to_string(),
                g.last_played.saturating_mul(1000),
                offset_min,
            );
        }
        if counted {
            rhythm::save(&path, &r)?;
        }
        Ok(counted)
    })
}

/// One fresh reading of this PC, blocking on the OS readers.
pub fn read_machine() -> Machine {
    use nyx_desktop::signals;
    let external_gpu_pct = signals::external_gpu_pct(Some(std::process::id()));
    // Fullscreen is Windows-only in `signals`. When the GPU reader answered,
    // treat a missing fullscreen as clear so Linux can sleep once GPU and
    // game are known; games still block through `game()`.
    let fullscreen = signals::fullscreen().or_else(|| external_gpu_pct.map(|_| false));
    Machine {
        idle_secs: signals::idle_secs(),
        game: signals::game(),
        fullscreen,
        external_gpu_pct,
    }
}

/// One look. `focused` is whether this app's window has focus, and `busy`
/// is this app's own work in flight.
#[allow(clippy::too_many_arguments)]
pub fn tick(
    config_dir: &Path,
    pid: u32,
    now_ms: u64,
    offset_min: i32,
    focused: bool,
    read: &dyn Fn() -> Machine,
    busy: &dyn Fn() -> Option<Busy>,
    sleep: &dyn Fn() -> Result<(), String>,
) -> Result<Did, String> {
    let mut did = Did::default();
    if !shell_may_fire(read_lease(config_dir).as_ref(), pid, now_ms) {
        return Ok(did);
    }
    let rhythm_path = config_dir.join(rhythm::FILE_NAME);
    let rhythm_on = rhythm::load(&rhythm_path).on;
    let wind_on = wind_down::load(config_dir).on;
    if !rhythm_on && !wind_on {
        return Ok(did);
    }
    let machine = read();
    let at_window = focused && machine.idle_secs.is_some_and(|s| s < ACTIVE_WITHIN_SECS);

    if rhythm_on && at_window {
        let clock = crate::scheduler::local_clock(now_ms, offset_min);
        crate::pc_helpers::locked(|| {
            let mut r = rhythm::load(&rhythm_path);
            if !r.note_active(&clock) {
                return Ok(());
            }
            did.counted_minute = true;
            rhythm::save(&rhythm_path, &r)
        })?;
    }

    if wind_on {
        crate::pc_helpers::note_blind(machine.busy() == Some(Busy::Unknown));
        let tracker = wind_down::load(config_dir);
        let held = machine.busy().or_else(busy);
        if let Some(Step::Sleep { .. }) = tracker.decide(now_ms, machine.idle_secs, held) {
            // Read again after the reading, so a switch-off meanwhile wins.
            let mut tracker = wind_down::load(config_dir);
            if tracker.on {
                tracker.slept(now_ms);
                crate::pc_helpers::locked(|| wind_down::save(config_dir, &tracker))?;
                if shell_may_fire(read_lease(config_dir).as_ref(), pid, now_ms) {
                    sleep()?;
                    did.slept = true;
                }
            }
        }
    }
    Ok(did)
}

#[cfg(test)]
#[path = "helper_loop_tests.rs"]
mod tests;
