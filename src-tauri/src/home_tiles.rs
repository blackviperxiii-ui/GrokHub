//! Home tiles the shell draws from the shared tile model
//! (`nyx_core::home::TileView`). Every catalog module that has no
//! dedicated tile in `home.rs` gets one here, from data this computer
//! already has: drives, the game guard, the egress log, the internet log,
//! the Steam library, the workboard, the journal and playbooks. A module
//! whose data isn't read yet says what it will show in one sentence and
//! offers one button that helps today.
//!
//! The words are core's (`nyx_core::home::text`), so the desktop app
//! and the shell say the same thing about the same facts. Reads here never
//! touch a game: the guard looks at process names only.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use nyx_core::home::text::{self as tt, NetLink, SendFacts};
use nyx_core::home::tiles;
use nyx_core::home::{
    TileAction, TileRow, TileState, TileText, TileView, Tone, FREE_STORAGE_ASK, HOME_CHIPS,
    TUNE_UP_ASK,
};
use nyx_core::local_profile::Gpu;

use crate::home::{Sources, Viewer};
use crate::{journal, library, local_ai, playbooks, pulse, workboard};

/// Shown on a phone for a tile that reads the PC itself.
fn brand() -> &'static str {
    nyx_core::brand::product_name()
}

pub fn on_pc() -> String {
    format!("Shows on the PC that runs {}", brand())
}
/// Rows a list tile builds; each size shows as many as fit.
const ROWS: usize = 8;
/// GPU and RAM barely change; read them again after this.
const MACHINE_EVERY: Duration = Duration::from_secs(10 * 60);

/// The tile for `module`, or `None` for a module `home.rs` draws itself.
pub fn view(module: &str, src: &Sources<'_>) -> Option<TileView> {
    let now = src.clock.now_ms;
    let pc_only = |build: &dyn Fn() -> TileView| {
        if cfg!(mobile) {
            TileView::unsupported(&on_pc())
        } else {
            build()
        }
    };
    let v = match module {
        "pc_loadout" => pc_tile(src.config_dir),
        "speeds" => speeds_view(&nyx_core::net_log::load(src.config_dir), now),
        "frame_rate" => frame_rate(),
        "storage" => pc_only(&|| match DRIVES_SNAP.get() {
            Some((drives, at_ms)) => with_updated(storage_view(&drives), at_ms),
            None => TileView::warming("Reading drives…"),
        }),
        "updates" => updates_view(
            &crate::shell_update::version(),
            crate::home_updates::last().as_ref(),
        ),
        "game_mode" => pc_only(&|| {
            game_mode_view(
                guard(),
                nyx_agent::route::local::switched_on() && nyx_agent::route::local_gov::paused(),
            )
        }),
        "connection" => connection_view(src.config_dir, now),
        "usage" => usage_view(src.config_dir, now),
        "local_ai" => local_ai_view(
            &local_ai::load(src.config_dir),
            nyx_agent::route::local::installed(),
            crate::local_use::is_on(src.config_dir),
            nyx_agent::route::local::available(),
        ),
        "now_playing"
            if !cfg!(mobile)
                && src.caps.library
                && STEAM_LIBRARY_SNAP
                    .get()
                    .is_some_and(|(page, _)| !page.steam_found)
                && session()
                    .game
                    .is_some_and(|g| g.steam_app.is_none() && g.process.is_some()) =>
        {
            let name = session().game.and_then(|g| g.process).unwrap_or_default();
            TileView::ready(TileText::new(name, "Playing now", Tone::Normal))
                .tag("LIVE")
                .on_tap(TileAction::nav("library"))
        }
        "now_playing" => library_or(src, |games| {
            let running = session().game;
            let steam = running.as_ref().and_then(|g| g.steam_app);
            if let Some(g) = running {
                let listed = steam.is_some_and(|id| games.iter().any(|game| game.app_id == id));
                if !listed {
                    let name = match (g.steam_app, g.process) {
                        (Some(id), _) => Some(format!("Steam app {id}")),
                        (None, process) => process,
                    };
                    if let Some(name) = name {
                        let rows = played(games)
                            .into_iter()
                            .filter(|p| p.last_played > 0)
                            .take(ROWS)
                            .map(|p| TileRow::new(p.name, "", Tone::Normal))
                            .collect();
                        return TileView::ready(TileText::new(name, "Playing now", Tone::Normal))
                            .tag("LIVE")
                            .rows(rows)
                            .on_tap(TileAction::nav("library"));
                    }
                }
            }
            tiles::now_playing_view(&played(games), now, steam)
        }),
        "game_library" => library_or(src, |games| tiles::game_library_view(&played(games))),
        "what_to_play" => library_or(src, |games| {
            tiles::what_to_play_view(
                &played(games),
                now,
                !src.web(),
                Some(WHAT_TO_PLAY_SKIP.load(Ordering::SeqCst)),
            )
        }),
        "workboard" => match workboard::load(src.config_dir) {
            Ok(page) => workboard_view(&page),
            Err(e) => TileView::error(&e),
        },
        "decisions" => {
            let chats: Vec<_> = crate::inbox::decisions(src.config_dir)
                .into_iter()
                .filter(|d| !src.web() || (!d.chat_id.is_empty() && src.viewer.sees(&d.chat_id)))
                .collect();
            match workboard::load(src.config_dir) {
                Ok(page) => with_chat_decisions(decisions_view(&page), &chats),
                Err(e) if chats.is_empty() => TileView::error(&e),
                Err(e) => {
                    let mut v = with_chat_decisions(
                        TileView::ready(TileText::new("0", "", Tone::Quiet)),
                        &chats,
                    );
                    v.text.detail = Some(format!("Workboard: {e}"));
                    v
                }
            }
        }
        "journal" => match journal::load(src.config_dir) {
            Ok(page) => journal_view(&page, &src.viewer),
            Err(e) => TileView::error(&e),
        },
        "playbooks" => playbooks_view(&playbooks::load(src.config_dir)),
        "daily_drop" => match pulse::peek(src.config_dir, now) {
            Ok(page) => daily_drop_view(&page),
            Err(e) => TileView::error(&e),
        },
        "systems_brief" => pc_only(&|| match DRIVES_SNAP.get() {
            Some((drives, at_ms)) => {
                with_updated(tiles::systems_brief_view(&drives, guard()), at_ms)
            }
            None => TileView::warming("Reading drives…"),
        }),
        "coach_tip" => pc_only(&|| match DRIVES_SNAP.get() {
            Some((drives, at_ms)) => with_updated(tiles::coach_tip_view(&drives, guard()), at_ms),
            None => TileView::warming("Reading drives…"),
        }),
        "clips" => pc_only(&|| match CLIPS_SNAP.get() {
            Some((snap, at_ms)) => {
                with_updated(tiles::clips_view(&snap.clips, snap.steam, now), at_ms)
            }
            None => TileView::warming("Checking recent clips…"),
        }),
        "achievements" | "patch_notes" | "deals" => feed(module, src.config_dir, now),
        "session_timer" => pc_only(&|| {
            let s = session();
            match STEAM_LIBRARY_SNAP.get() {
                Some((page, _)) => session_view(&s, &page.games, now),
                None => session_view(&s, &[], now),
            }
        }),
        "hype_line" => tiles::hype_line_view(Some(&crate::home::personality_name()), now),
        "audio_check" => pc_only(&|| match AUDIO_SNAP.get() {
            Some((a, at_ms)) => with_updated(tiles::audio_view(&a), at_ms),
            None => TileView::warming("Checking audio…"),
        }),
        "stream_check" => pc_only(&|| match stream_facts_snapshot(src.config_dir) {
            Some((facts, at_ms)) => with_updated(tiles::stream_view(&facts), at_ms),
            None => TileView::warming("Checking stream gear…"),
        }),
        "squad" => pc_only(&|| match STEAM_FRIENDS_SNAP.get() {
            Some((n, at_ms)) => with_updated(tiles::squad_view(n), at_ms),
            None => TileView::warming("Checking Steam friends…"),
        }),
        "tonight" => match crate::automations::load(src.config_dir) {
            Ok(list) => tiles::tonight_view(&tonight_due(&list), src.clock),
            Err(message) => TileView::error(&message),
        },
        _ => return None,
    };
    Some(v)
}

impl Sources<'_> {
    fn web(&self) -> bool {
        matches!(self.viewer, crate::home::Viewer::Web(_))
    }
}

/// What the game guard sees. Phones run no games beside the app and don't
/// build the desktop crate, so they see none.
#[cfg(desktop)]
fn guard() -> nyx_core::game_guard::GameGuard {
    nyx_desktop::game_guard::peek()
}

#[cfg(mobile)]
fn guard() -> nyx_core::game_guard::GameGuard {
    nyx_core::game_guard::GameGuard::default()
}

#[derive(Clone)]
struct Timed<T> {
    at: Instant,
    updated_ms: u64,
    value: T,
}

struct InFlightGuard<'a>(&'a AtomicBool);
impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct ProbeSlot<T: 'static> {
    name: &'static str,
    ttl: Duration,
    data: Mutex<Option<Timed<T>>>,
    in_flight: AtomicBool,
}

impl<T: Clone + Send + Sync + 'static> ProbeSlot<T> {
    const fn new(name: &'static str, ttl: Duration) -> Self {
        Self {
            name,
            ttl,
            data: Mutex::new(None),
            in_flight: AtomicBool::new(false),
        }
    }

    fn get(&self) -> Option<(T, u64)> {
        let guard = self.data.lock().ok()?;
        guard.as_ref().map(|t| (t.value.clone(), t.updated_ms))
    }

    fn is_due(&self) -> bool {
        let Ok(guard) = self.data.lock() else {
            return false;
        };
        guard.as_ref().is_none_or(|t| t.at.elapsed() >= self.ttl)
    }

    fn swap(&self, value: T) {
        let now_ms = nyx_core::now_ms();
        if let Ok(mut guard) = self.data.lock() {
            *guard = Some(Timed {
                at: Instant::now(),
                updated_ms: now_ms,
                value,
            });
        }
    }

    /// Run `probe` outside any snapshot lock, single-flighted by `in_flight`.
    /// Returns `true` if this call ran `probe`, or `false` if already running.
    fn try_run_sync(&self, probe: impl FnOnce() -> T) -> bool {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let _guard = InFlightGuard(&self.in_flight);
        let t0 = Instant::now();
        let value = probe();
        crate::startup_timing::mark_warmer_probe(self.name, t0.elapsed().as_millis(), false);
        self.swap(value);
        true
    }

    fn refresh_if_due_async(&'static self, probe: impl FnOnce() -> T + Send + 'static) {
        if !self.is_due() {
            return;
        }
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name(format!("warm-{}", self.name))
            .spawn(move || {
                let _guard = InFlightGuard(&self.in_flight);
                let t0 = Instant::now();
                let value = probe();
                crate::startup_timing::mark_warmer_probe(
                    self.name,
                    t0.elapsed().as_millis(),
                    false,
                );
                self.swap(value);
            });
        if spawned.is_err() {
            self.in_flight.store(false, Ordering::Release);
        }
    }

    #[cfg(test)]
    fn clear_for_test(&self) {
        if let Ok(mut guard) = self.data.lock() {
            *guard = None;
        }
        self.in_flight.store(false, Ordering::Release);
    }
}

#[derive(Clone, Default)]
struct ClipsSnapshot {
    steam: bool,
    clips: Vec<nyx_core::clips::Clip>,
}

static MACHINE_SNAP: ProbeSlot<local_ai::Machine> = ProbeSlot::new("machine", MACHINE_EVERY);
static TEMPS_SNAP: ProbeSlot<(Option<i32>, Option<i32>)> =
    ProbeSlot::new("temps", Duration::from_secs(30));
static STARTUP_SNAP: ProbeSlot<Option<Vec<String>>> = ProbeSlot::new("startup", MACHINE_EVERY);
static DRIVES_SNAP: ProbeSlot<Vec<nyx_core::disk::DiskUse>> =
    ProbeSlot::new("drives", Duration::from_secs(60));
static AUDIO_SNAP: ProbeSlot<nyx_core::audio_check::AudioFacts> =
    ProbeSlot::new("audio", Duration::from_secs(60));
static RUNNING_NAMES_SNAP: ProbeSlot<Vec<String>> =
    ProbeSlot::new("running_names", Duration::from_secs(30));
static STEAM_LIBRARY_SNAP: ProbeSlot<library::Page> =
    ProbeSlot::new("steam_library", Duration::from_secs(5 * 60));
static STEAM_FRIENDS_SNAP: ProbeSlot<Option<usize>> =
    ProbeSlot::new("steam_friends", Duration::from_secs(5 * 60));
static CLIPS_SNAP: ProbeSlot<ClipsSnapshot> = ProbeSlot::new("clips", Duration::from_secs(2 * 60));

fn with_updated(mut view: TileView, updated_ms: u64) -> TileView {
    view.updated_ms = Some(updated_ms);
    view
}

/// Start the single background warmer for Home and Chat PC snapshots.
/// Refreshes probes off UI/invoke threads at their cadence, single-flight per probe.
pub fn start_warmer(config_dir: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("home-warmer".into())
        .spawn(move || loop {
            warm_due_probes(&config_dir);
            std::thread::sleep(Duration::from_secs(5));
        });
}

fn warm_due_probes(config_dir: &Path) {
    // Time the game from when it starts, even while Home is closed.
    let _ = sample_session();
    crate::home_updates::warm(config_dir);
    let dir = config_dir.to_path_buf();
    MACHINE_SNAP.refresh_if_due_async(move || local_ai::read_machine(&dir));
    TEMPS_SNAP.refresh_if_due_async(|| {
        (
            nyx_agent::device::cpu_temp_c(),
            nyx_agent::device::gpu_temp_c(),
        )
    });
    STARTUP_SNAP.refresh_if_due_async(|| {
        let home = nyx_core::paths::user_home().unwrap_or_default();
        nyx_agent::device::startup_apps(&home)
    });
    DRIVES_SNAP.refresh_if_due_async(probe_drives);
    AUDIO_SNAP
        .refresh_if_due_async(|| nyx_core::audio_check::read_facts_within(Duration::from_secs(60)));
    RUNNING_NAMES_SNAP.refresh_if_due_async(probe_running_names);
    STEAM_LIBRARY_SNAP
        .refresh_if_due_async(|| library::page(nyx_core::steam::detect_root().as_deref()));
    STEAM_FRIENDS_SNAP.refresh_if_due_async(|| {
        nyx_core::steam::detect_root()
            .as_deref()
            .and_then(nyx_core::steam::friend_count)
    });
    CLIPS_SNAP.refresh_if_due_async(|| {
        let root = nyx_core::steam::detect_root();
        let steam = root.is_some();
        let roots = nyx_core::clips::roots(root.as_deref());
        ClipsSnapshot {
            steam,
            clips: nyx_core::clips::recent(&roots, ROWS),
        }
    });
}

#[cfg(desktop)]
fn probe_running_names() -> Vec<String> {
    nyx_desktop::game_guard::running_names()
}

#[cfg(mobile)]
fn probe_running_names() -> Vec<String> {
    Vec::new()
}

/// Latest Steam library snapshot for `up_next`, without scanning on the read path.
pub fn steam_library_snapshot() -> Option<library::Page> {
    STEAM_LIBRARY_SNAP.get().map(|(page, _)| page)
}

#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn empty_machine_for_test() -> local_ai::Machine {
    local_ai::Machine {
        gpus: Vec::new(),
        reader: local_ai::GpuReader::None,
        unified: false,
        ram_mb: None,
        free_disk_mb: None,
        simd: nyx_core::local_picker::CpuSimd::Avx2,
        llama_build: None,
        disk_kind: nyx_core::local_profile::DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

#[cfg(test)]
pub(crate) fn warm_for_test(m: local_ai::Machine, extras: PcExtras) {
    MACHINE_SNAP.swap(m);
    TEMPS_SNAP.swap((extras.cpu_c, extras.gpu_c));
    STARTUP_SNAP.swap(extras.startup);
}

#[cfg(test)]
pub(crate) fn warm_machine_single_flight_with(probe: impl FnOnce() -> local_ai::Machine) -> bool {
    MACHINE_SNAP.try_run_sync(probe)
}

#[cfg(test)]
pub(crate) fn reset_snapshots_for_test() {
    MACHINE_SNAP.clear_for_test();
    TEMPS_SNAP.clear_for_test();
    STARTUP_SNAP.clear_for_test();
    DRIVES_SNAP.clear_for_test();
    AUDIO_SNAP.clear_for_test();
    RUNNING_NAMES_SNAP.clear_for_test();
    STEAM_LIBRARY_SNAP.clear_for_test();
    STEAM_FRIENDS_SNAP.clear_for_test();
    CLIPS_SNAP.clear_for_test();
}

/// The streaming app, the mic and the internet, for the stream check (reads snapshots).
#[cfg(desktop)]
fn stream_facts_snapshot(config_dir: &Path) -> Option<(tiles::StreamFacts, u64)> {
    let (audio, audio_ms) = AUDIO_SNAP.get()?;
    let (names, names_ms) = RUNNING_NAMES_SNAP.get()?;
    let log = nyx_core::net_log::load(config_dir);
    Some((
        tiles::StreamFacts {
            app: tiles::stream_app(&names),
            audio,
            online: log.on.then(|| !log.down()),
        },
        audio_ms.max(names_ms),
    ))
}

#[cfg(mobile)]
fn stream_facts_snapshot(_config_dir: &Path) -> Option<(tiles::StreamFacts, u64)> {
    Some((tiles::StreamFacts::default(), nyx_core::now_ms()))
}

/// The game running now, by Steam app id or by process name.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RunningGame {
    steam_app: Option<u32>,
    process: Option<String>,
}

type Session = tiles::SessionClock<RunningGame>;

static SESSION: Mutex<Session> = Mutex::new(Session {
    game: None,
    started_ms: None,
});
/// Serializes samples so an older reading never lands after a newer one.
static SESSION_SAMPLE: Mutex<()> = Mutex::new(());

#[cfg(desktop)]
fn read_running_game() -> Option<RunningGame> {
    nyx_desktop::game_guard::running_game().map(|g| RunningGame {
        steam_app: g.steam_app,
        process: g.process,
    })
}

#[cfg(mobile)]
fn read_running_game() -> Option<RunningGame> {
    None
}

fn record_session(game: Option<RunningGame>, now: u64) -> Session {
    let mut s = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    s.note(game, now);
    s.clone()
}

/// Samples the running game. The background warmer calls this every few
/// seconds, whether or not Home is open.
fn sample_session() -> Session {
    let _one = SESSION_SAMPLE.lock().unwrap_or_else(|e| e.into_inner());
    let game = read_running_game();
    record_session(game, nyx_core::now_ms())
}

/// The latest background sample. Reading a tile never probes the OS.
fn session() -> Session {
    SESSION.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn session_view(s: &Session, games: &[library::Game], now: u64) -> TileView {
    let name = s.game.as_ref().and_then(|g| match g.steam_app {
        Some(id) => Some(
            games
                .iter()
                .find(|game| game.app_id == id)
                .map(|game| game.name.clone())
                .unwrap_or_else(|| format!("Steam app {id}")),
        ),
        None => g.process.clone(),
    });
    tiles::session_timer_view(name.as_deref(), s.started_ms, now)
}

static WHAT_TO_PLAY_SKIP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// "Another": the next pick on What To Play.
pub fn reroll_what_to_play() {
    WHAT_TO_PLAY_SKIP.fetch_add(1, Ordering::SeqCst);
}

/// The newest clips and captures on this PC, newest first. Names and times
/// only; no file is opened.
fn recent_clips() -> Vec<nyx_core::clips::Clip> {
    if let Some((snap, _)) = CLIPS_SNAP.get() {
        return snap.clips;
    }
    let roots = nyx_core::clips::roots(nyx_core::steam::detect_root().as_deref());
    nyx_core::clips::recent(&roots, ROWS)
}

/// `(name, next run)` for each automation that is on and scheduled.
fn tonight_due(list: &[nyx_core::automation::Automation]) -> Vec<(String, u64)> {
    list.iter()
        .filter(|a| a.enabled)
        .filter_map(|a| a.next_run.map(|t| (a.name.clone(), t)))
        .collect()
}

/// Opens the clip at `index` in the Clips tile's list with the PC's own
/// player. The list is read again here, so only a place in it travels from
/// the screen, never a path.
pub fn open_clip(index: usize) -> Result<(), String> {
    let clip = recent_clips()
        .into_iter()
        .nth(index)
        .ok_or_else(|| "That clip isn't there any more.".to_string())?;
    crate::skills::open_folder(&clip.path)
}

fn played(games: &[library::Game]) -> Vec<tiles::PlayedGame> {
    games
        .iter()
        .map(|g| tiles::PlayedGame {
            app_id: g.app_id,
            name: g.name.clone(),
            installed: g.installed,
            last_played: g.last_played,
            playtime_min: g.playtime_min,
        })
        .collect()
}

/// Achievements, Deals and Patch Notes: the cards their Pulse source posted
/// on this computer. All three turn on and off right here: Achievements and
/// Deals with the Steam account signed in on this PC, Patch Notes with the
/// game companion's own switch (an old desktop app's switch carries over to
/// it once).
fn feed(module: &str, config_dir: &Path, now: u64) -> TileView {
    let on = match module {
        "achievements" => nyx_core::steam_achievements::load(config_dir).on,
        "deals" => nyx_core::steam_wishlist::load(config_dir).on,
        _ => {
            let _ = crate::game_companion::migrate_legacy(config_dir);
            crate::game_companion::is_on(config_dir)
        }
    };
    let cards = match pulse::cards(config_dir) {
        Ok(cards) => cards,
        Err(e) => return TileView::error(&e),
    };
    let view = tiles::feed_view(module, on, &tiles::feed_items(&cards, module), now);
    let note = crate::steam_checks::note(module);
    feed_turn(module, view, note)
}

/// The feed tile's switch: Turn on in place (with what the last try or check
/// said, for the Steam checks), and Turn off once on.
pub fn feed_turn(module: &str, mut view: TileView, note: Option<String>) -> TileView {
    if let Some(note) = note.filter(|_| matches!(module, "achievements" | "deals")) {
        view.text.detail = Some(note);
    }
    if view.state == TileState::Off {
        view.buttons.clear();
        if module == "patch_notes" {
            view.text.detail =
                Some("Shows what changed since you last played when a game starts".into());
        }
        return view
            .on_tap(TileAction::setup(module, false))
            .primary("Turn on", TileAction::setup(module, false));
    }
    view.button("Turn off", TileAction::setup(module, true))
}

/// Tiles that scan the disk or ask the OS (the Steam library, drives, audio
/// devices) are kept for their refresh time when ready (warming/error states
/// are never cached in `KEPT`).
fn scans_disk(module: &str) -> bool {
    matches!(
        module,
        "game_library" | "clips" | "storage" | "audio_check" | "systems_brief" | "coach_tip"
    )
}

type Kept = Vec<((String, bool), TileView)>;
static KEPT: Mutex<Kept> = Mutex::new(Vec::new());

/// A kept tile still inside its refresh time, for a web or local viewer.
pub fn cached(module: &str, web: bool, now: u64) -> Option<TileView> {
    if !scans_disk(module) {
        return None;
    }
    let secs = nyx_core::home::refresh_secs(module)?;
    let kept = KEPT.lock().ok()?;
    kept.iter()
        .find(|((m, w), _)| m == module && *w == web)
        .map(|(_, v)| v)
        .filter(|v| {
            v.updated_ms
                .is_some_and(|at| now.saturating_sub(at) < secs * 1000)
        })
        .cloned()
}

/// Keep a freshly built disk-scanning tile. Error and warming tiles aren't
/// kept, so the next ask picks up real data as soon as the warmer lands.
pub fn keep(module: &str, web: bool, view: &TileView) {
    if !scans_disk(module)
        || matches!(
            view.state,
            nyx_core::home::TileState::Error | nyx_core::home::TileState::Warming
        )
    {
        return;
    }
    if let Ok(mut kept) = KEPT.lock() {
        kept.retain(|((m, w), _)| !(m == module && *w == web));
        kept.push(((module.to_string(), web), view.clone()));
    }
}

/// The Steam library snapshot, warming until the background scan finishes.
fn library_or(src: &Sources<'_>, build: impl Fn(&[library::Game]) -> TileView) -> TileView {
    if cfg!(mobile) {
        return TileView::unsupported(&on_pc());
    }
    if !src.caps.library {
        return TileView::unsupported("The game library isn't on this computer");
    }
    let Some((page, at_ms)) = STEAM_LIBRARY_SNAP.get() else {
        return TileView::warming("Scanning Steam library…");
    };
    if !page.steam_found {
        return tiles::no_steam_view("Install Steam to see your games here");
    }
    with_updated(build(&page.games), at_ms)
}

fn probe_drives() -> Vec<nyx_core::disk::DiskUse> {
    use nyx_agent::indexers::{paths::PlatformDirs, system_state};
    system_state::local_drives(&system_state::OsProbe, &PlatformDirs::from_env())
}

/// The PC Rig tile on its own, for Chat's side column as well as Home.
/// Never runs OS probes inline: reads snapshots warmed in the background and
/// returns `TileState::Warming` until the first machine snapshot lands.
pub fn pc_tile(_config_dir: &Path) -> TileView {
    if cfg!(mobile) {
        return TileView::unsupported(&on_pc());
    }
    let Some((m, at_ms)) = MACHINE_SNAP.get() else {
        return TileView::warming("Reading this PC…");
    };
    let (cpu_c, gpu_c) = TEMPS_SNAP.get().map(|(t, _)| t).unwrap_or((None, None));
    let startup = STARTUP_SNAP.get().and_then(|(s, _)| s);
    let extras = PcExtras {
        cpu_c,
        gpu_c,
        startup,
    };
    with_updated(pc_view(&m, &extras), at_ms)
}

/// Temperatures and what starts with the PC, for PC Rig.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PcExtras {
    pub cpu_c: Option<i32>,
    pub gpu_c: Option<i32>,
    /// `None` where this OS has no reader.
    pub startup: Option<Vec<String>>,
}

fn temp_row(label: &str, c: i32, hot: f32) -> TileRow {
    let tone = if c as f32 >= hot {
        Tone::Warn
    } else {
        Tone::Normal
    };
    TileRow::new(label, format!("{c}°C"), tone)
}

fn mb_text(mb: u64) -> String {
    if mb >= 1024 {
        format!("{:.0} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}

fn main_gpu(gpus: &[Gpu]) -> Option<&Gpu> {
    gpus.iter()
        .filter(|g| !g.integrated)
        .max_by_key(|g| g.vram_mb)
        .or_else(|| gpus.first())
}

pub fn pc_view(m: &local_ai::Machine, extras: &PcExtras) -> TileView {
    let gpu = main_gpu(&m.gpus);
    let big = gpu.map_or_else(|| "This PC".to_string(), |g| g.name.clone());
    let caption = match (gpu.filter(|g| g.vram_mb > 0), m.ram_mb) {
        (Some(g), Some(ram)) => format!("{} VRAM · {} RAM", mb_text(g.vram_mb), mb_text(ram)),
        (None, Some(ram)) => format!("{} RAM", mb_text(ram)),
        (Some(g), None) => format!("{} VRAM", mb_text(g.vram_mb)),
        (None, None) => "Hardware not read yet".to_string(),
    };
    let mut rows = Vec::new();
    use nyx_core::pc_health::{CPU_HOT_C, GPU_HOT_C};
    if let Some(c) = extras.gpu_c {
        rows.push(temp_row("GPU temp", c, GPU_HOT_C));
    }
    if let Some(c) = extras.cpu_c {
        rows.push(temp_row("CPU temp", c, CPU_HOT_C));
    }
    if let Some(g) = gpu.filter(|g| !g.driver.trim().is_empty()) {
        rows.push(TileRow::new("GPU driver", g.driver.trim(), Tone::Normal));
    }
    if let Some(ram) = m.ram_mb {
        rows.push(TileRow::new("Memory", mb_text(ram), Tone::Normal));
    }
    if let Some(free) = m.free_disk_mb {
        let tone = if free < 20 * 1024 {
            Tone::Warn
        } else {
            Tone::Normal
        };
        rows.push(TileRow::new("Free for models", mb_text(free), tone));
    }
    if let Some(apps) = &extras.startup {
        rows.push(TileRow::new(
            "Startup apps",
            nyx_core::startup_apps::summary(apps),
            Tone::Normal,
        ));
    }
    TileView::ready(TileText::new(big, caption, Tone::Normal))
        .rows(rows)
        .primary("Tune-up", TileAction::ask(TUNE_UP_ASK))
        .button("Details", TileAction::details("pc_loadout"))
        .on_tap(TileAction::details("pc_loadout"))
}

/// PC Rig → Details: the launch hardware read as rows, with free RAM,
/// power and (on Linux) heat read again now, since those go stale. None
/// until the launch read lands. Never runs the slow full read.
#[cfg(desktop)]
pub fn pc_details() -> Option<Vec<TileRow>> {
    use nyx_agent::device;
    let mut p = nyx_agent::route::local_autoconfig::profile()?;
    if let Some(free) = device::free_ram_now() {
        p.free_ram_mb = Some(free);
    }
    if let Some(power) = device::power_quick() {
        p.power = power;
    }
    #[cfg(target_os = "linux")]
    {
        p.thermal = device::thermal_now();
    }
    Some(tt::pc_sheet_rows(&p))
}

pub fn speeds_view(log: &nyx_core::net_log::NetLog, now: u64) -> TileView {
    if !log.on {
        return TileView::off(
            "net_log",
            "Turn on the internet log to see outages and download speed",
        );
    }
    if log.down() {
        return TileView::ready(TileText::new(
            "Offline",
            "Neither public DNS server answered",
            Tone::Alert,
        ))
        .tag("DOWN");
    }
    let week = now.saturating_sub(7 * 86_400_000);
    let drops = log.outages.iter().filter(|o| o.start_ms >= week).count();
    let drops_line = match drops {
        0 => "No drops this week".to_string(),
        1 => "1 drop this week".to_string(),
        n => format!("{n} drops this week"),
    };
    let text = match log.speed.last() {
        Some(s) => TileText::new(
            format!("{:.0} Mbps", s.mbps),
            format!("Down · {}", nyx_core::pulse::ago_label(s.at_ms, now)),
            Tone::Normal,
        )
        .detail(drops_line),
        None => TileText::new(
            "Online",
            "No speed test yet",
            if drops > 0 { Tone::Warn } else { Tone::Normal },
        )
        .detail(drops_line),
    };
    // Connect time to public DNS, measured by the probe once a minute.
    let mut rows: Vec<TileRow> = Vec::new();
    if let Some(ms) = log.ping(now) {
        let slow = ms > nyx_core::net_log::SLOW_MS;
        let tone = if slow { Tone::Warn } else { Tone::Normal };
        rows.push(TileRow::new("Ping", format!("{ms} ms"), tone));
        if let Some(j) = log.jitter() {
            rows.push(TileRow::new("Jitter", format!("{j} ms"), Tone::Normal));
        }
    }
    rows.extend(log.speed.iter().rev().take(ROWS).map(|s| {
        TileRow::new(
            nyx_core::pulse::ago_label(s.at_ms, now),
            format!("{:.0} Mbps", s.mbps),
            Tone::Normal,
        )
    }));
    let at = log.speed.last().map(|s| s.at_ms);
    let mut v = TileView::ready(text).rows(rows);
    v.updated_ms = at;
    v
}

/// Frames on screen, as the OS counts them. Where it can't, the tile says
/// so and points at a safe counter, never a hook into the game.
/// `installed`: the Linux probe is in place, so Undo setup has something
/// to undo.
pub fn frame_rate_view(
    read: Option<tt::FpsRead>,
    windows: bool,
    presenter: Option<&str>,
    installed: bool,
) -> TileView {
    use tt::{FpsRead, FpsSetup};
    let text = tt::frame_rate_text(read, windows, presenter);
    let set_up = TileAction::setup("frame_rate", false);
    let copy = TileAction::copy_setup("frame_rate");
    match read {
        Some(FpsRead::Rate(_)) if installed => TileView::ready(text)
            .tag("LIVE")
            .button("Undo setup", TileAction::setup("frame_rate", true)),
        Some(FpsRead::Rate(_)) => TileView::ready(text).tag("LIVE"),
        Some(FpsRead::Starting) => TileView::ready(text),
        Some(FpsRead::Setup(FpsSetup::SignOut)) => TileView::ready(text),
        Some(FpsRead::Setup(FpsSetup::NoPrompt)) => TileView::ready(text)
            .primary("Copy setup", copy.clone())
            .on_tap(copy),
        Some(FpsRead::NeedsSetup | FpsRead::Setup(_)) => TileView::ready(text)
            .primary("Set up", set_up.clone())
            .button("Copy setup", copy)
            .on_tap(set_up),
        _ => TileView::ready(text).button("Fix my stutter", TileAction::ask(HOME_CHIPS[0])),
    }
}

#[cfg(desktop)]
fn frame_rate() -> TileView {
    let windows = cfg!(windows);
    if !(windows || cfg!(target_os = "linux")) {
        return frame_rate_view(None, false, None, false);
    }
    let (read, presenter) = crate::home_fps::read();
    let installed = nyx_agent::indexers::display_fps::setup::installed();
    frame_rate_view(Some(read), windows, presenter.as_deref(), installed)
}

#[cfg(mobile)]
fn frame_rate() -> TileView {
    TileView::unsupported(&on_pc())
}

pub fn storage_view(drives: &[nyx_core::disk::DiskUse]) -> TileView {
    if drives.iter().all(|d| d.total == 0) {
        return TileView::error("Couldn't read this PC's drives");
    }
    TileView::ready(tt::storage_text(drives, None))
        .rows(tt::storage_rows(drives))
        .primary("Free up storage", TileAction::ask(FREE_STORAGE_ASK))
}

/// The Updates & Drivers tile: what the background warmer or the page last
/// found, or a plain "tap to check" before the first read. Tap and button
/// open the page.
pub fn updates_view(version: &str, last: Option<&nyx_core::home::updates::Sources>) -> TileView {
    use nyx_core::home::updates::{Drivers, Found};
    let open = TileAction::nav("updates");
    let text = match last {
        None => TileText::new(
            format!("{} {version}", brand()),
            "Tap to see what's waiting to update",
            Tone::Normal,
        ),
        Some(s) => {
            let parts = nyx_core::home::updates::waiting_parts(s);
            let mut failed = Vec::new();
            let mut checked = Vec::new();
            for (found, name) in [
                (&s.system, "system"),
                (&s.apps, "apps"),
                (&s.windows, "Windows Update"),
            ] {
                match found {
                    Some(Found::Items { .. }) => checked.push(name),
                    Some(Found::CantCheck { .. }) => failed.push(name),
                    _ => {}
                }
            }
            if s.steam.is_some() {
                checked.insert(0, "Steam");
            }
            if s.drivers.is_some() {
                checked.push("drivers");
            }
            let held = match &s.drivers {
                Some(Drivers::Held { items, .. }) => items.len(),
                _ => 0,
            };
            let mut caption = if parts.is_empty() {
                if checked.is_empty() {
                    "No update sources checked".to_string()
                } else {
                    let list = checked.join(", ");
                    let mut chars = list.chars();
                    let first = chars.next().map(|c| c.to_uppercase().collect::<String>());
                    format!("{}{} checked", first.unwrap_or_default(), chars.as_str())
                }
            } else {
                parts
                    .iter()
                    .map(|(_, label)| label.as_str())
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            if held > 0 {
                caption.push_str(&format!(
                    " · {held} driver update{} held",
                    if held == 1 { "" } else { "s" }
                ));
            }
            if !failed.is_empty() {
                caption.push_str(&format!(" · couldn't check {}", failed.join(", ")));
            }
            let mut big = nyx_core::home::updates::waiting_line(s);
            if parts.is_empty() && (!failed.is_empty() || checked.is_empty()) {
                big = "Check incomplete".into();
            }
            let mut text = TileText::new(
                big,
                caption,
                if parts.is_empty() {
                    Tone::Normal
                } else {
                    Tone::Warn
                },
            );
            text.detail = s
                .gpu_driver
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(|d| format!("GPU driver {d}"));
            text
        }
    };
    TileView::ready(text)
        .button("See updates", open.clone())
        .on_tap(open)
}

/// The main GPU's driver version, from the machine read Home already keeps.
pub fn gpu_driver(config_dir: &Path) -> Option<String> {
    let dir = config_dir.to_path_buf();
    let _ = MACHINE_SNAP.try_run_sync(|| local_ai::read_machine(&dir));
    let (m, _) = MACHINE_SNAP.get()?;
    m.gpus
        .iter()
        .filter(|g| !g.integrated)
        .max_by_key(|g| g.vram_mb)
        .or_else(|| m.gpus.first())
        .map(|g| g.driver.clone())
        .filter(|d| !d.trim().is_empty())
}

pub fn game_mode_view(guard: nyx_core::game_guard::GameGuard, local_paused: bool) -> TileView {
    let on = guard.gaming || guard.anticheat.is_some();
    TileView::ready(tt::game_mode_text(guard, None, local_paused))
        .tag(if on { "ON" } else { "OFF" })
        .button("Library", TileAction::nav("library"))
        .on_tap(TileAction::nav("library"))
}

fn connection_view(config_dir: &Path, now: u64) -> TileView {
    let read = nyx_agent::harness::read_egress_report(config_dir);
    let (sends, top) = match read.locked {
        Some(_) => (None, None),
        None => {
            let (n, top) =
                tt::count_sends(read.lines.iter().map(|l| (l.ts_ms, l.dest.as_str())), now);
            (Some(n), top)
        }
    };
    let facts = SendFacts {
        sends_24h: sends,
        top_dest: top,
        local_ready: nyx_agent::route::local::available(),
    };
    connection_from(
        nyx_agent::route::connectivity::state().link(),
        nyx_agent::route::local::switched_on(),
        &facts,
    )
}

pub fn connection_from(net: NetLink, local_on: bool, facts: &SendFacts) -> TileView {
    TileView::ready(tt::connection_text(net, local_on, facts))
        .button("Privacy", TileAction::settings("privacy"))
        .on_tap(TileAction::settings("privacy"))
}

fn usage_view(config_dir: &Path, now: u64) -> TileView {
    use nyx_agent::route::budget;
    let (reg, _) = nyx_agent::route::live::snapshot(config_dir);
    let week = budget::load_week(config_dir, &reg, now);
    let records = budget::read_records(config_dir);
    let cache = nyx_agent::cache_watch::share_since(
        &records,
        now.saturating_sub(nyx_agent::cache_watch::WINDOW_MS),
    )
    .map(|s| s.pct);
    let share = nyx_agent::route::frontier_usage::week_from_disk(config_dir, now).detail();
    let runs = nyx_core::run_metrics::read_runs(config_dir);
    let cpa = nyx_core::run_metrics::accepted_cost(&runs, now, nyx_core::run_metrics::COST_WEEK_MS)
        .tile_fragment();
    usage_from(
        week.spent_usd,
        cache,
        nyx_agent::cache_watch::FLOOR_PCT,
        share,
        if cpa.is_empty() { None } else { Some(cpa) },
    )
}

pub fn usage_from(
    week_usd: f64,
    cache_pct: Option<u8>,
    floor: u8,
    local_share: Option<String>,
    cost_per_accepted: Option<String>,
) -> TileView {
    let cache = cache_pct.map(|pct| {
        if pct < floor {
            format!("Prompt cache {pct}% (low)")
        } else {
            format!("Prompt cache {pct}%")
        }
    });
    let detail = [local_share, cache, cost_per_accepted]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let detail = if detail.is_empty() {
        None
    } else {
        Some(detail)
    };
    let text = TileText {
        big: format!("${week_usd:.2}"),
        caption: "AI spend this week".into(),
        detail,
        tone: if week_usd > 0.0 {
            Tone::Normal
        } else {
            Tone::Quiet
        },
    };
    TileView::ready(text)
        .button("AI models", TileAction::settings("aiModels"))
        .on_tap(TileAction::settings("aiModels"))
}

/// `on` is the Use Local AI switch; `ready` is the router's view (on, set up
/// and not paused for a game or low power).
pub fn local_ai_view(
    cfg: &local_ai::LocalAiConfig,
    installed: bool,
    on: bool,
    ready: bool,
) -> TileView {
    if !installed {
        return TileView::empty(
            "Set up an on-device model to keep chats going offline",
            "Set up",
            TileAction::settings("localAi"),
        );
    }
    // Auto picks the model; there is no pick of the user's to show.
    let model = "Picked for this PC".to_string();
    let (big, tone) = if !on {
        ("Off", Tone::Quiet)
    } else if ready {
        ("Ready", Tone::Normal)
    } else {
        ("Paused", Tone::Warn)
    };
    let mut text = TileText::new(big, model, tone);
    if on && cfg.pause_for_games {
        text = text.detail("Steps aside while you play");
    }
    TileView::ready(text)
        .button("Local AI", TileAction::settings("localAi"))
        .on_tap(TileAction::settings("localAi"))
}

fn open_cards(
    page: &workboard::Page,
) -> impl Iterator<Item = (&workboard::Column, &workboard::Card)> {
    page.columns
        .iter()
        .filter(|c| c.lane != workboard::Lane::Done)
        .flat_map(|c| c.cards.iter().map(move |card| (c, card)))
}

fn card_tap(card: &workboard::Card) -> TileAction {
    match &card.chat {
        Some(id) => TileAction::OpenChat { id: id.clone() },
        None => TileAction::nav("workboard"),
    }
}

pub fn workboard_view(page: &workboard::Page) -> TileView {
    let open: Vec<_> = open_cards(page).collect();
    let done = page
        .columns
        .iter()
        .filter(|c| c.lane == workboard::Lane::Done)
        .map(|c| c.cards.len())
        .sum::<usize>();
    if open.is_empty() {
        return TileView::empty(
            "No cards on the board. Ask for something and it lands here",
            "Open Workboard",
            TileAction::nav("workboard"),
        );
    }
    let doing = open
        .iter()
        .filter(|(c, _)| c.lane == workboard::Lane::Doing)
        .count();
    let rows = open
        .iter()
        .take(ROWS)
        .map(|(col, card)| {
            let tone = match col.lane {
                workboard::Lane::Blocked => Tone::Warn,
                workboard::Lane::FollowUp if card.fresh => Tone::Warn,
                _ => Tone::Normal,
            };
            TileRow::new(card.title.clone(), col.label.clone(), tone).on_tap(card_tap(card))
        })
        .collect();
    let total = open.len() + done;
    let pct = (done * 100).checked_div(total).unwrap_or(0) as u8;
    TileView::ready(TileText::new(
        format!("{} open", open.len()),
        format!("{doing} in progress · {done} done"),
        Tone::Normal,
    ))
    .rows(rows)
    .progress(pct)
    .button("Open Workboard", TileAction::nav("workboard"))
    .on_tap(TileAction::nav("workboard"))
}

/// What waits on you: blocked cards and follow-up reports you haven't opened.
pub fn decisions_view(page: &workboard::Page) -> TileView {
    let waiting: Vec<_> = open_cards(page)
        .filter(|(col, card)| {
            col.lane == workboard::Lane::Blocked
                || (col.lane == workboard::Lane::FollowUp && card.fresh)
                || card.can_resume
        })
        .collect();
    if waiting.is_empty() {
        return TileView::ready(TileText::new(
            "All clear",
            "Nothing waits on you",
            Tone::Quiet,
        ))
        .on_tap(TileAction::nav("workboard"));
    }
    let rows = waiting
        .iter()
        .take(ROWS)
        .map(|(col, card)| {
            let why = match col.lane {
                workboard::Lane::Blocked => "Blocked",
                workboard::Lane::FollowUp => "New report",
                _ => "Paused",
            };
            TileRow::new(card.title.clone(), why, Tone::Warn).on_tap(card_tap(card))
        })
        .collect();
    let n = waiting.len();
    TileView::ready(TileText::new(
        n.to_string(),
        if n == 1 {
            "waits on you"
        } else {
            "wait on you"
        },
        Tone::Warn,
    ))
    .rows(rows)
    .primary("Review", TileAction::nav("workboard"))
    .on_tap(TileAction::nav("workboard"))
}

/// Puts the chats' pending approvals and questions ahead of the Workboard's
/// decisions; each opens its chat.
pub fn with_chat_decisions(mut board: TileView, chats: &[crate::inbox::Decision]) -> TileView {
    if chats.is_empty() {
        return board;
    }
    let on_board = board.text.big.parse::<usize>().unwrap_or(0);
    let n = on_board + chats.len();
    let mut rows: Vec<TileRow> = chats
        .iter()
        .take(ROWS)
        .map(|d| {
            let row = TileRow::new(
                d.what.clone(),
                if d.kind == "elicit" {
                    "Question"
                } else {
                    "Approval"
                },
                if d.hard { Tone::Alert } else { Tone::Warn },
            );
            if d.chat_id.is_empty() {
                row
            } else {
                row.on_tap(TileAction::OpenChat {
                    id: d.chat_id.clone(),
                })
            }
        })
        .collect();
    rows.append(&mut board.rows);
    rows.truncate(ROWS);
    board.text.big = n.to_string();
    board.text.caption = if n == 1 {
        "waits on you"
    } else {
        "wait on you"
    }
    .into();
    board.text.tone = Tone::Warn;
    board.rows = rows;
    if let Some(first) = chats.iter().find(|d| !d.chat_id.is_empty()) {
        let open = TileAction::OpenChat {
            id: first.chat_id.clone(),
        };
        board.buttons = vec![nyx_core::home::TileButton {
            label: "Review".into(),
            action: open.clone(),
            primary: true,
        }];
        board.tap = Some(open);
    }
    board
}

pub fn journal_view(page: &journal::Page, viewer: &Viewer) -> TileView {
    if page.active.is_empty() {
        return TileView::empty(
            "Note a question or an experiment to keep it in view",
            "Open Journal",
            TileAction::nav("journal"),
        );
    }
    let rows = page
        .active
        .iter()
        .take(ROWS)
        .map(|q| {
            let row = TileRow::new(q.question.clone(), q.status.clone(), Tone::Normal);
            match &q.mission {
                Some(id) if viewer.sees(id) => row.on_tap(TileAction::OpenChat { id: id.clone() }),
                // The web app has no Journal page to fall back to.
                _ if matches!(viewer, Viewer::Web(_)) => row,
                _ => row.on_tap(TileAction::nav("journal")),
            }
        })
        .collect();
    TileView::ready(TileText::new(
        page.active.len().to_string(),
        format!("open · {} decided", page.history.len()),
        Tone::Normal,
    ))
    .rows(rows)
    .button("Open Journal", TileAction::nav("journal"))
    .on_tap(TileAction::nav("journal"))
}

pub fn playbooks_view(page: &playbooks::Page) -> TileView {
    if page.rows.is_empty() {
        if let Some(first) = page.problems.first() {
            return TileView::error(first)
                .rows(
                    page.problems
                        .iter()
                        .skip(1)
                        .take(ROWS)
                        .map(|p| {
                            TileRow::new(p.clone(), "Needs a fix", Tone::Alert)
                                .on_tap(TileAction::settings("playbooks"))
                        })
                        .collect(),
                )
                .button("Playbooks", TileAction::settings("playbooks"));
        }
        return TileView::empty(
            "No playbooks yet",
            "Playbooks",
            TileAction::settings("playbooks"),
        );
    }
    let problems = page.problems.iter().map(|p| {
        TileRow::new(p.clone(), "Needs a fix", Tone::Alert)
            .on_tap(TileAction::settings("playbooks"))
    });
    let ready = page.rows.iter().map(|r| {
        // A tap starts it on a new Workboard card; the chat box gets the
        // ask, and the run's own approvals still apply.
        TileRow::new(r.name.clone(), r.steps.clone(), Tone::Normal)
            .on_tap(TileAction::RunPlaybook { id: r.id.clone() })
    });
    let rows = problems.chain(ready).take(ROWS).collect();
    let caption = match page.problems.len() {
        0 => "ready to run".to_string(),
        1 => "ready · 1 needs a fix".to_string(),
        n => format!("ready · {n} need a fix"),
    };
    let mut text = TileText::new(
        page.rows.len().to_string(),
        caption,
        if page.problems.is_empty() {
            Tone::Normal
        } else {
            Tone::Warn
        },
    );
    if let Some(first) = page.problems.first() {
        text.detail = Some(first.clone());
    }
    TileView::ready(text)
    .rows(rows)
    .button("Playbooks", TileAction::settings("playbooks"))
    .on_tap(TileAction::settings("playbooks"))
}

pub fn daily_drop_view(page: &pulse::Page) -> TileView {
    let Some(idea) = page.ideas.iter().flat_map(|g| g.ideas.iter()).next() else {
        return TileView::empty(
            "Today's pick lands here once Pulse has ideas",
            "Open Pulse",
            TileAction::nav("pulse"),
        );
    };
    let view = TileView::ready(TileText::new(
        idea.title.clone(),
        "Today's pick",
        Tone::Normal,
    ));
    // A skill idea is added from Pulse, not asked about in a chat.
    if idea.skill {
        return view
            .primary("Open Pulse", TileAction::nav("pulse"))
            .on_tap(TileAction::nav("pulse"));
    }
    view.primary(
        "Let's do it",
        TileAction::DraftIdea {
            id: idea.id.clone(),
            text: idea.action.clone(),
        },
    )
        .button("Open Pulse", TileAction::nav("pulse"))
        .on_tap(TileAction::nav("pulse"))
}

#[cfg(test)]
#[path = "home_tiles_tests.rs"]
mod tests;
