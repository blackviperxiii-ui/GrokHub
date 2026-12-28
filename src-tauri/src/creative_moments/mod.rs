//! Creative Moments: while the computer is idle, Nyx occasionally makes a
//! picture inspired by recent chats, games or interests and shares it in Chat.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nyx_agent::route::local_creative::{self as local, Engines, Failure, Staging};
use nyx_core::creative_moments::{self as cm, Action, Delivered, Inspiration, Source, State};
use nyx_core::local_governor::{background_image_hold, Signals};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

pub(crate) const EVENT: &str = "creative-moments";
const CHECK_EVERY: Duration = Duration::from_secs(60);

/// Guards the state file. Never held while a picture is being made.
static LOCK: Mutex<()> = Mutex::new(());
/// One background run at a time.
static RUN: Mutex<()> = Mutex::new(());
/// Bumped by every control change, even one that fails to save.
static EPOCH: AtomicU64 = AtomicU64::new(0);

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A missing file is the default (off). A damaged one stops the feature, so
/// it never resets spending or turns the feature on.
fn load(dir: &Path) -> Result<State, String> {
    match std::fs::read(dir.join(cm::FILE_NAME)) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(e.to_string()),
    }
}

fn save(dir: &Path, state: &State) -> Result<(), String> {
    let raw = serde_json::to_string(state).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&dir.join(cm::FILE_NAME), &raw)
}

fn update<T>(dir: &Path, f: impl FnOnce(&mut State) -> Result<T, String>) -> Result<T, String> {
    let _lock = lock();
    let mut state = load(dir)?;
    let out = f(&mut state)?;
    save(dir, &state)?;
    Ok(out)
}

fn act(dir: &Path, action: Action, now: u64) -> Result<(), String> {
    let _lock = lock();
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let mut state = load(dir)?;
    state.apply(action, now);
    save(dir, &state)
}

fn set_caps(dir: &Path, daily: u32, monthly: u32) -> Result<(), String> {
    if daily > 1000 || monthly > 10_000 || daily > monthly {
        return Err("Set a daily limit of at most $10 and a monthly limit of at most $100, with the daily limit no higher than the monthly one.".into());
    }
    let _lock = lock();
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let mut state = load(dir)?;
    state.daily_cap_cents = daily;
    state.monthly_cap_cents = monthly;
    state.revision = state.revision.wrapping_add(1);
    save(dir, &state)
}

fn hidden_chats(dir: &Path) -> Vec<String> {
    crate::chat_tabs::list_deleted(dir)
        .into_iter()
        .chain(crate::chat_tabs::list_archived(dir))
        .map(|t| t.id)
        .collect()
}

fn usable_chat(dir: &Path, id: &str, hidden: &[String]) -> bool {
    id.starts_with(crate::history::PREFIX)
        && !id.starts_with("shell-scratch-")
        && !crate::turns::is_print_lab_chat(id)
        && !hidden.iter().any(|h| h == id)
        && dir.join("sessions").join(format!("{id}.jsonl")).is_file()
}

fn recent_chats(dir: &Path) -> Vec<crate::history::ChatRow> {
    let hidden = hidden_chats(dir);
    let mut rows: Vec<_> = crate::history::list(dir)
        .into_iter()
        .filter(|r| usable_chat(dir, &r.id, &hidden))
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.updated));
    rows
}

fn collect(dir: &Path, now: u64) -> (Vec<Inspiration>, Vec<String>) {
    let mut out = Vec::new();
    let interests = nyx_core::interests::load(&dir.join(nyx_core::interests::FILE_NAME));
    let mut muted: Vec<String> = interests
        .topics
        .iter()
        .filter(|t| t.muted)
        .map(|t| t.topic.clone())
        .collect();
    muted.extend(interests.removed.iter().cloned());
    if nyx_core::learn::store::paused(dir) || nyx_core::learn::hub::paused() {
        return (out, muted);
    }
    let week = 7 * cm::DAY_MS;
    for row in recent_chats(dir).into_iter().take(10) {
        if now.saturating_sub(row.updated) > week {
            continue;
        }
        let Ok(info) = nyx_agent::load_session(&row.id) else {
            continue;
        };
        for line in crate::history::lines(&info)
            .into_iter()
            .rev()
            .filter(|l| l.role == crate::history::Role::User)
            .take(8)
        {
            if nyx_core::redact::redact_secrets(&line.text) != line.text {
                continue;
            }
            out.push(Inspiration {
                source: Source::Chat,
                text: line.text,
                conversation_id: Some(row.id.clone()),
            });
        }
    }
    if let Ok(games) = std::fs::read_dir(dir.join(nyx_core::game_watch_store::DIR)) {
        let mut found = Vec::new();
        for game in games.flatten() {
            let Some(name) = game.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if let Some((at, _)) = nyx_core::game_watch_store::list_matches(dir, &name).first() {
                if now.saturating_sub(*at) <= week {
                    found.push((*at, name));
                }
            }
        }
        found.sort_by_key(|g| std::cmp::Reverse(g.0));
        for (_, name) in found {
            out.push(Inspiration {
                source: Source::Game,
                text: name,
                conversation_id: None,
            });
        }
    }
    for interest in interests.ready_ranked() {
        out.push(Inspiration {
            source: Source::Interest,
            text: interest.topic.clone(),
            conversation_id: None,
        });
    }
    (out, muted)
}

fn power() -> Option<nyx_core::local_profile::PowerInfo> {
    #[cfg(target_os = "macos")]
    {
        let batt = nyx_agent::device::run("pmset", &["-g", "batt"])?;
        if !batt.contains("AC Power") && !batt.contains("Battery Power") {
            return None;
        }
        let settings = nyx_agent::device::run("pmset", &["-g"])?;
        Some(nyx_core::local_governor::parse_pmset_batt(&batt, &settings))
    }
    #[cfg(not(target_os = "macos"))]
    {
        nyx_agent::device::power_quick()
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_gpu_pct(text: &str) -> Option<u8> {
    text.split("\"Device Utilization %\"=")
        .skip(1)
        .filter_map(|rest| {
            let digits: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            digits.parse::<u32>().ok()
        })
        .map(|v| v.min(100) as u8)
        .max()
}

fn gpu_pct() -> Option<u8> {
    #[cfg(target_os = "macos")]
    {
        let text = nyx_agent::device::run(
            "ioreg",
            &["-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"],
        )?;
        macos_gpu_pct(&text)
    }
    #[cfg(not(target_os = "macos"))]
    {
        nyx_desktop::signals::external_gpu_pct(None)
    }
}

fn signals() -> Signals {
    #[cfg(target_os = "linux")]
    let thermal = nyx_agent::device::thermal_now();
    #[cfg(not(target_os = "linux"))]
    let thermal = nyx_core::local_profile::Thermal::Unknown;
    Signals {
        idle_secs: nyx_desktop::signals::idle_secs(),
        power: power(),
        external_gpu_pct: gpu_pct(),
        game: nyx_desktop::signals::game(),
        fullscreen: nyx_desktop::signals::fullscreen(),
        thermal,
        ..Default::default()
    }
}

/// While a picture runs, the GPU is busy with that picture, so only the
/// other conditions are read again.
fn running_hold() -> bool {
    let mut s = Signals {
        idle_secs: nyx_desktop::signals::idle_secs(),
        power: power(),
        external_gpu_pct: Some(0),
        game: nyx_desktop::signals::game(),
        fullscreen: nyx_desktop::signals::fullscreen(),
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    {
        s.thermal = nyx_agent::device::thermal_now();
    }
    background_image_hold(&s).is_some()
}

type CloudClient<'a> = dyn Fn() -> Result<Box<dyn nyx_agent::ImagineApi>, String> + 'a;

struct Context<'a> {
    dir: &'a Path,
    models_dir: Option<PathBuf>,
    offset: i32,
    now: &'a dyn Fn() -> u64,
    busy: &'a dyn Fn() -> bool,
    signals: &'a dyn Fn() -> Signals,
    interrupted: &'a dyn Fn() -> bool,
    cloud: &'a CloudClient<'a>,
    engines: Engines<'a>,
}

fn halted(dir: &Path) -> bool {
    nyx_core::desktop_mcp::read_halt_stamp_in(dir)
        .is_some_and(|at| at > nyx_desktop::process_started_ms())
}

fn quiet(dir: &Path, now: u64, offset: i32) -> bool {
    let clock = crate::scheduler::local_clock(now, offset);
    crate::proactive::is_quiet(
        &crate::settings::load(dir).behavior,
        clock.hour,
        clock.minute,
    )
}

/// One check. Returns the picture shared, if any.
fn tick(cx: &Context<'_>) -> Result<Option<Delivered>, String> {
    let Ok(_run) = RUN.try_lock() else {
        return Ok(None);
    };
    let dir = cx.dir;
    let _config = nyx_agent::perm::ConfigGuard::set(dir);
    let epoch = EPOCH.load(Ordering::SeqCst);
    let state = {
        let _lock = lock();
        load(dir)?
    };
    let now = (cx.now)();
    let day = crate::nudges::local_day(now, cx.offset);
    if state.hold(now, &day).is_some() {
        return Ok(None);
    }
    if (cx.busy)() || halted(dir) || quiet(dir, now, cx.offset) {
        return Ok(None);
    }
    if background_image_hold(&(cx.signals)()).is_some() {
        return Ok(None);
    }
    let Some(models_dir) = cx.models_dir.as_deref() else {
        return Ok(None);
    };
    // Every picture, local or cloud, must pass the on-device safety check.
    let Some(guard) = local::guard(dir, models_dir) else {
        return Ok(None);
    };
    let kit = local::local_kit(dir, models_dir);
    if kit.is_none() && !state.cloud_allowed(&day) {
        return Ok(None);
    }
    let (sources, muted) = collect(dir, now);
    let Some(idea) = cm::choose(&sources, &state.recent_topics, &muted) else {
        return Ok(None);
    };
    let revision = state.revision;

    // Cache the slower OS readings briefly; the user's controls are read on
    // every call.
    let last_os = Cell::new(Instant::now());
    let os_stop = Cell::new(false);
    let stopped = Cell::new(false);
    let stop = || {
        if stopped.get() {
            return true;
        }
        let now = (cx.now)();
        let mut no = EPOCH.load(Ordering::SeqCst) != epoch
            || !load(dir).is_ok_and(|s| s.still_allowed(revision, now))
            || (cx.busy)()
            || halted(dir);
        if !no && last_os.get().elapsed() >= Duration::from_secs(2) {
            last_os.set(Instant::now());
            os_stop.set((cx.interrupted)());
        }
        no |= os_stop.get();
        if no {
            stopped.set(true);
        }
        no
    };
    if stop() || background_image_hold(&(cx.signals)()).is_some() {
        return Ok(None);
    }

    update(dir, |s| {
        if !s.still_allowed(revision, (cx.now)()) {
            return Err("Creative Moments stopped".into());
        }
        s.start_attempt((cx.now)(), &day);
        Ok(())
    })?;

    let staging = Staging::new(&crate::imagine::media_dir(dir))?;
    let local_out = staging.dir.join("picture.png");
    let made = match &kit {
        Some(kit) => local::draw(kit, &idea.prompt, &local_out, &stop, &cx.engines)
            .map(|()| local_out.clone()),
        None => Err(Failure::Unavailable(
            "local picture model is not installed".into(),
        )),
    };
    let picture = match made {
        Ok(p) => p,
        Err(Failure::Unavailable(_)) if !stop() => {
            let day = crate::nudges::local_day((cx.now)(), cx.offset);
            if !load(dir)?.cloud_allowed(&day) {
                return Ok(None);
            }
            // Don't pay for a picture that can't be checked.
            if local::can_check(guard, &cx.engines).is_err() {
                return Ok(None);
            }
            let client = (cx.cloud)()?;
            if !client.ready() || client.signs().is_err() {
                return Ok(None);
            }
            if stop() || background_image_hold(&(cx.signals)()).is_some() {
                return Ok(None);
            }
            let day = crate::nudges::local_day((cx.now)(), cx.offset);
            update(dir, |s| s.reserve_cloud(revision, (cx.now)(), &day))?;
            let cloud_dir = staging.dir.join("cloud");
            let p =
                crate::imagine::creative_cloud(client.as_ref(), &idea.prompt, &stop, &cloud_dir)?;
            if local::check_cloud(models_dir, guard, &p, &stop, &cx.engines).is_err() {
                return Ok(None);
            }
            p
        }
        Err(_) => return Ok(None),
    };
    if stop() || (cx.interrupted)() || quiet(dir, (cx.now)(), cx.offset) {
        return Ok(None);
    }

    // Delivery and the user's controls share this lock: once a snooze or mute
    // returns, no earlier run can share a picture.
    let _lock = lock();
    let mut state = load(dir)?;
    let now = (cx.now)();
    if EPOCH.load(Ordering::SeqCst) != epoch
        || !state.still_allowed(revision, now)
        || (cx.busy)()
        || quiet(dir, now, cx.offset)
    {
        return Ok(None);
    }
    let hidden = hidden_chats(dir);
    let target = match &idea.conversation_id {
        Some(id) => {
            // The chat that inspired it was deleted or archived meanwhile.
            if !usable_chat(dir, id, &hidden) {
                return Ok(None);
            }
            id.clone()
        }
        None => recent_chats(dir)
            .into_iter()
            .next()
            .map(|r| r.id)
            .unwrap_or_default(),
    };
    let (target, created) = if target.is_empty() {
        let id = format!("shell-creative-{now}");
        let settings = crate::settings::load(dir);
        nyx_agent::ensure_background_chat(&id, &settings.workspace, "", "Creative Moments")?;
        (id, true)
    } else {
        (target, false)
    };
    let cleanup_chat = || {
        if created {
            let _ = nyx_agent::delete_session(&target);
        }
    };
    let media = match nyx_agent::session_media_dir(&target) {
        Ok(m) => m,
        Err(e) => {
            cleanup_chat();
            return Err(e);
        }
    };
    let dest = media.join(format!("creative-{now}.png"));
    let moved = std::fs::create_dir_all(&media)
        .and_then(|()| std::fs::rename(&picture, &dest))
        .map_err(|e| e.to_string());
    if let Err(e) = moved {
        cleanup_chat();
        return Err(e);
    }
    let delivered = Delivered {
        conversation_id: target.clone(),
        picture: dest.display().to_string(),
        caption: idea.caption.clone(),
        at_ms: now,
    };
    let saved = nyx_agent::record_background_result(
        &target,
        &format!("creative-moment-{now}"),
        &cm::message(&delivered.caption, &delivered.picture),
    );
    match saved {
        Ok(nyx_agent::BackgroundSave::Saved) => {}
        other => {
            let _ = std::fs::remove_file(&dest);
            cleanup_chat();
            return match other {
                Err(e) => Err(e),
                _ => Ok(None),
            };
        }
    }
    let delivery_day = crate::nudges::local_day(now, cx.offset);
    state.delivered(idea.topic, delivered.clone(), &delivery_day);
    save(dir, &state)?;
    Ok(Some(delivered))
}

pub(crate) fn start(app: AppHandle, chat_busy: fn(&AppHandle) -> bool) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(90));
        loop {
            if let Some(offset) = crate::scheduler::utc_offset() {
                let dir = tauri::Manager::state::<crate::ShellState>(&app)
                    .config_dir
                    .clone();
                let enabled = load(&dir).is_ok_and(|s| s.active(nyx_core::now_ms()));
                let may_fire = nyx_core::scheduler_lease::shell_may_fire(
                    nyx_core::scheduler_lease::read_lease(&dir).as_ref(),
                    std::process::id(),
                    nyx_core::now_ms(),
                );
                if enabled && may_fire {
                    let cx = Context {
                        dir: &dir,
                        models_dir: nyx_core::local_draft::models_root(),
                        offset,
                        now: &nyx_core::now_ms,
                        busy: &|| chat_busy(&app),
                        signals: &signals,
                        interrupted: &running_hold,
                        cloud: &crate::imagine::creative_client,
                        engines: Engines::real(),
                    };
                    match tick(&cx) {
                        Ok(Some(d)) => {
                            let _ = app.emit(EVENT, &d);
                        }
                        Ok(None) => {}
                        Err(e) => eprintln!("creative moments: {e}"),
                    }
                }
            }
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

/// Forget the latest picture's reference when its chat is deleted.
pub(crate) fn chats_deleted(dir: &Path, ids: &[String]) {
    if !dir.join(cm::FILE_NAME).exists() {
        return;
    }
    let _lock = lock();
    if let Ok(mut state) = load(dir) {
        if state
            .latest
            .as_ref()
            .is_some_and(|d| ids.contains(&d.conversation_id))
        {
            state.latest = None;
            if let Err(e) = save(dir, &state) {
                eprintln!("creative moments: {e}");
            }
        }
    }
}

/// Memory wipe stops a run in flight and forgets the shared picture's
/// reference, keeping the user's choices and spending limits.
pub(crate) fn clear(dir: &Path) -> Result<(), String> {
    let _lock = lock();
    EPOCH.fetch_add(1, Ordering::SeqCst);
    if !dir.join(cm::FILE_NAME).exists() {
        return Ok(());
    }
    let mut state = load(dir)?;
    state.latest = None;
    state.recent_topics.clear();
    state.revision = state.revision.wrapping_add(1);
    save(dir, &state)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    enabled: bool,
    cloud: bool,
    snoozed_until: u64,
    daily_cap_cents: u32,
    monthly_cap_cents: u32,
    spent_today_cents: u32,
    spent_month_cents: u32,
    cloud_image_cents: u32,
    latest: Option<Delivered>,
}

fn view(dir: &Path) -> Result<View, String> {
    let _lock = lock();
    let s = load(dir)?;
    let now = nyx_core::now_ms();
    let day = crate::nudges::local_day(now, crate::scheduler::utc_offset().unwrap_or(0));
    Ok(View {
        enabled: s.enabled,
        cloud: s.cloud,
        snoozed_until: if s.snoozed_until > now {
            s.snoozed_until
        } else {
            0
        },
        daily_cap_cents: s.daily_cap_cents,
        monthly_cap_cents: s.monthly_cap_cents,
        spent_today_cents: s.spent_day(&day),
        spent_month_cents: s.spent_month(&day),
        cloud_image_cents: cm::CLOUD_CENTS,
        latest: s.latest,
    })
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn creative_moments(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<View, String> {
    let dir = state.config_dir.clone();
    blocking(move || view(&dir)).await
}

#[tauri::command]
pub(crate) async fn creative_moments_action(
    state: tauri::State<'_, crate::ShellState>,
    action: Action,
) -> Result<View, String> {
    let dir = state.config_dir.clone();
    blocking(move || {
        act(&dir, action, nyx_core::now_ms())?;
        view(&dir)
    })
    .await
}

#[tauri::command]
pub(crate) async fn creative_moments_caps(
    state: tauri::State<'_, crate::ShellState>,
    daily_cents: u32,
    monthly_cents: u32,
) -> Result<View, String> {
    let dir = state.config_dir.clone();
    blocking(move || {
        set_caps(&dir, daily_cents, monthly_cents)?;
        view(&dir)
    })
    .await
}

#[cfg(all(test, unix))]
mod tests;
