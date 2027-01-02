//! The shell's local nudge watchers (parity with the cabin's
//! `nudge_watchers_ui.rs`). Small watchers post one Pulse suggestion when
//! something worth acting on happens: a game patch, a newer GPU driver, low
//! disk, a crash spike, pending OS updates, a new controller or printer.
//! Metadata only; nothing installs or deletes without the normal approval.
//!
//! The rules and the ledger are the cabin's (`nyx_core::nudge_watchers`,
//! `nudge-watchers.json`), so a nudge fires once across both apps. Which
//! watchers are on lives in the cabin's `app.json` (`nudgeWatchers`); every
//! one is off until you turn it on. Settings → Pulse has one switch for the
//! watchers this computer can run, and the crash check switch there turns
//! the crash watcher on with it.
//! Like the scheduler, it posts only while the cabin's beat is stale.

use std::path::{Path, PathBuf};

use nyx_core::know_me::load_tags;
use nyx_core::nudge_watchers::{
    self as nw, CacheFolder, CrashCount, DiskSnap, GpuDriverSnap, NudgeLedger,
    NudgeWatcherSettings, OsUpdateSnap, PeripheralEvent, SteamNewsHit, TickInput, WatcherId,
    WatcherSnapshot, TICK_EVERY_MS,
};
use nyx_core::pulse_sources as ps;
use nyx_core::scheduler_lease::{read_lease, shell_may_fire};
use nyx_core::steam;
use nyx_core::UpdateCard;

/// A settings file is small JSON; anything bigger is not one.
const SETTINGS_CAP: u64 = 4 * 1024 * 1024;
const LEDGER_CAP: u64 = 256 * 1024;

fn ledger_path(config_dir: &Path) -> PathBuf {
    config_dir.join(nw::LEDGER_FILE)
}

pub fn load_ledger(config_dir: &Path) -> NudgeLedger {
    let path = ledger_path(config_dir);
    if std::fs::metadata(&path).map_or(true, |m| m.len() > LEDGER_CAP) {
        return NudgeLedger::default();
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_ledger(config_dir: &Path, ledger: &NudgeLedger) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(ledger).map_err(|e| e.to_string())?;
    let tmp = config_dir.join(format!("{}.{}.tmp", nw::LEDGER_FILE, std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, ledger_path(config_dir)).map_err(|e| e.to_string())
}

const SETTINGS_KEY: &str = "nudgeWatchers";
/// The watcher's own Steam news, apart from the Pulse writer's cache, which
/// drops every feed that writer doesn't read.
const STEAM_CACHE: &str = "nudge-steam-news.json";
const STEAM_GAMES: usize = 5;
const STEAM_EVERY_MS: u64 = nw::HOUR_MS;
/// Waiting updates and connected devices stay as they are for days, so each
/// of those watchers speaks at most once a week.
const STEADY_REST_MS: u64 = 7 * nw::DAY_MS;

/// Which watchers are on, from `app.json`. A missing or broken file is all
/// off. The crash check switch needs crash cards, so it turns that watcher on.
pub fn settings(config_dir: &Path) -> NudgeWatcherSettings {
    let mut on = saved(config_dir);
    on.crash_spike |= crashes_watched()
        && crate::auto_fixes::fixes(config_dir).is_on(nyx_core::auto_fix::FixType::CrashCheck);
    on
}

/// This computer can count crashes and look into them.
pub fn crashes_watched() -> bool {
    cfg!(any(target_os = "linux", windows))
}

/// The watchers the one switch in Settings covers: those with something to
/// read on this computer. Nothing offers a GPU driver, so that one is left out.
fn offered() -> Vec<WatcherId> {
    if !cfg!(desktop) {
        return Vec::new();
    }
    let mut ids = vec![WatcherId::DiskLow, WatcherId::SteamPatch];
    if cfg!(target_os = "linux") {
        if nyx_agent::repair::on_path("apt") {
            ids.push(WatcherId::OsUpdates);
        }
        ids.push(WatcherId::Peripheral);
    }
    ids
}

/// The one switch in Settings: whether any watcher it covers is on, and what
/// they watch. `None` where none can run.
pub fn switch(config_dir: &Path) -> Option<(bool, String)> {
    let ids = offered();
    let words: Vec<&str> = ids
        .iter()
        .filter_map(|id| match id {
            WatcherId::DiskLow => Some("low disk space"),
            WatcherId::SteamPatch => Some("news for your Steam games"),
            WatcherId::OsUpdates => Some("waiting OS updates"),
            WatcherId::Peripheral => Some("connected controllers and printers"),
            WatcherId::GpuDriver | WatcherId::CrashSpike => None,
        })
        .collect();
    let (last, rest) = words.split_last()?;
    let on = saved(config_dir);
    let what = if rest.is_empty() {
        last.to_string()
    } else {
        format!("{} and {last}", rest.join(", "))
    };
    Some((ids.iter().any(|id| on.on(*id)), what))
}

/// Turn every watcher the switch covers on or off. The limits stay as saved.
pub fn set_switch(config_dir: &Path, on: bool) -> Result<(), String> {
    let ids = offered();
    if ids.is_empty() {
        return Err("Watchers aren't available on this computer.".into());
    }
    let mut all = saved(config_dir);
    for id in ids {
        all.set_on(id, on);
    }
    let value = serde_json::to_value(&all).map_err(|e| e.to_string())?;
    nyx_core::app_json::patch(config_dir, &[(SETTINGS_KEY, value)])
}

fn saved(config_dir: &Path) -> NudgeWatcherSettings {
    let path = config_dir.join("app.json");
    if std::fs::metadata(&path).map_or(true, |m| m.len() > SETTINGS_CAP) {
        return NudgeWatcherSettings::default();
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get(SETTINGS_KEY).cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn any_on(settings: &NudgeWatcherSettings) -> bool {
    nw::WatcherId::ALL.iter().any(|id| settings.on(*id))
}

/// `YYYY-MM-DD` on the window's clock, the day string the cabin writes, so the
/// daily cap carries across both apps.
pub fn local_day(now_ms: u64, offset_min: i32) -> String {
    let minutes = (now_ms / 60_000) as i64 + i64::from(offset_min);
    let z = minutes.div_euclid(1440) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// A watcher's command may run this long. One that hangs is stopped, so the
/// proactive thread it runs on keeps looking.
#[cfg(any(target_os = "linux", windows))]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// The most a watcher keeps of what its command printed.
#[cfg(any(target_os = "linux", windows))]
const PROBE_CAP: u64 = 4 * 1024 * 1024;

/// What `cmd` printed, or `None` when it is missing, failed or ran past
/// `timeout`. The shared bounded runner does the waiting and the stop.
#[cfg(any(target_os = "linux", windows))]
fn probe(cmd: &str, args: &[&str], timeout: std::time::Duration) -> Option<String> {
    let mut command = nyx_core::proc_util::command(cmd);
    command.args(args);
    nyx_core::proc_util::output_within(&mut command, timeout, PROBE_CAP)
}

fn dir_size_cap(path: &Path, cap_entries: usize) -> u64 {
    let mut total = 0u64;
    let Ok(read) = std::fs::read_dir(path) else {
        return 0;
    };
    for ent in read.flatten().take(cap_entries) {
        total += ent.metadata().map(|m| m.len()).unwrap_or(0);
        if ent.path().is_dir() {
            if let Ok(sub) = std::fs::read_dir(ent.path()) {
                for f in sub.flatten().take(32) {
                    total += f.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
    }
    total
}

fn cache_folders(home: &Path) -> Vec<CacheFolder> {
    let candidates = [
        (".cache", home.join(".cache")),
        (".steam", home.join(".steam")),
        ("Steam", home.join(".local/share/Steam")),
    ];
    let mut out: Vec<CacheFolder> = candidates
        .into_iter()
        .filter(|(_, path)| path.is_dir())
        .map(|(name, path)| CacheFolder {
            name: name.into(),
            bytes: dir_size_cap(&path, 48),
        })
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.bytes));
    out.truncate(5);
    out
}

#[cfg(target_os = "linux")]
fn os_updates() -> OsUpdateSnap {
    let pending = probe("apt", &["list", "--upgradable"], PROBE_TIMEOUT)
        .map(|s| {
            s.lines()
                .skip(1)
                .filter_map(|l| l.split('/').next())
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .take(12)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    OsUpdateSnap {
        pending,
        failed: Vec::new(),
    }
}

#[cfg(not(target_os = "linux"))]
fn os_updates() -> OsUpdateSnap {
    OsUpdateSnap::default()
}

#[cfg(target_os = "linux")]
fn crash_counts() -> Vec<CrashCount> {
    // The newest 500 error lines of the day: only that many are counted.
    let out = probe(
        "journalctl",
        &[
            "--since",
            "24 hours ago",
            "-p",
            "err",
            "-n",
            "500",
            "-o",
            "json",
            "-q",
            "--no-pager",
        ],
        PROBE_TIMEOUT,
    );
    let mut counts: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for line in out.iter().flat_map(|t| t.lines().take(500)) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let app = v
            .get("SYSLOG_IDENTIFIER")
            .or_else(|| v.get("_COMM"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim();
        if app.is_empty() || app.eq_ignore_ascii_case("grokhub") {
            continue;
        }
        let message = v.get("MESSAGE").and_then(|x| x.as_str()).unwrap_or("");
        if nw::is_log_noise(app, message) {
            continue;
        }
        *counts.entry(app.to_string()).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|(app, count)| CrashCount { app, count })
        .collect()
}

/// The program of each application crash in the last day, one per line.
#[cfg(windows)]
const CRASH_SCRIPT: &str = "foreach ($e in @(Get-WinEvent -FilterHashtable @{LogName='Application'; ProviderName='Application Error'; Id=1000; StartTime=(Get-Date).AddHours(-24)} -MaxEvents 500 -ErrorAction SilentlyContinue)) { $e.Properties[0].Value }; exit 0";

#[cfg(windows)]
fn crash_counts() -> Vec<CrashCount> {
    let out = probe(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", CRASH_SCRIPT],
        PROBE_TIMEOUT,
    );
    count_programs(out.as_deref().unwrap_or(""))
}

/// Crashes per program from one program name per line.
#[cfg(any(windows, test))]
fn count_programs(out: &str) -> Vec<CrashCount> {
    let mut counts: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for app in out.lines().take(500).map(str::trim) {
        if !app.is_empty() {
            *counts.entry(app.to_string()).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .map(|(app, count)| CrashCount { app, count })
        .collect()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn crash_counts() -> Vec<CrashCount> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn peripherals() -> Vec<PeripheralEvent> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/dev/input") {
        let pad = entries
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("js"));
        if pad {
            out.push(PeripheralEvent::Controller {
                name: "Game controller".into(),
                last_game: None,
            });
        }
    }
    if Path::new("/dev/usb/lp0").exists() || Path::new("/dev/usb/lp1").exists() {
        out.push(PeripheralEvent::Printer {
            name: "USB printer".into(),
        });
    }
    out
}

#[cfg(not(target_os = "linux"))]
fn peripherals() -> Vec<PeripheralEvent> {
    Vec::new()
}

/// The newest cached post of each Steam game (metadata only). The cache is
/// keyed by feed; a post's own link is its article. One post per game,
/// because the watcher compares a single id with the one it saw last.
fn steam_news(config_dir: &Path) -> Vec<SteamNewsHit> {
    let mut entries = ps::load_cache(&config_dir.join(ps::CACHE_FILE)).entries;
    entries.extend(ps::load_cache(&config_dir.join(STEAM_CACHE)).entries);
    let mut out = Vec::new();
    for (feed, entry) in &entries {
        let Some(app_id) = steam::app_id_from_news_feed(feed) else {
            continue;
        };
        // Reversed, so the first of two posts with one time wins.
        let Some(item) = entry.items.iter().rev().max_by_key(|i| i.published_ms) else {
            continue;
        };
        let game = item.source_name.trim();
        out.push(SteamNewsHit {
            app_id,
            game: game.strip_suffix(" on Steam").unwrap_or(game).to_string(),
            headline: item.title.clone(),
            gid: format!("{}:{}", item.published_ms, item.title),
            url: item.url.clone(),
        });
    }
    out.truncate(8);
    out
}

/// Read the public news of the games played most recently, at most once an
/// hour. Steam turned off for Pulse, or a muted game, is not read.
fn refresh_steam_news(
    config_dir: &Path,
    games: impl FnOnce() -> Vec<steam::SteamGame>,
    now_ms: u64,
    fetch: &mut dyn FnMut(&ps::SourceReq, Option<&ps::CacheEntry>) -> ps::Fetched,
) {
    let path = config_dir.join(STEAM_CACHE);
    let mut cache = ps::load_cache(&path);
    let prefs = steam::load_prefs(config_dir);
    cache.entries.retain(|feed, _| {
        prefs.enabled() && steam::app_id_from_news_feed(feed).is_some_and(|id| !prefs.is_muted(id))
    });
    if now_ms.saturating_sub(cache.last_run_ms) >= STEAM_EVERY_MS {
        cache.last_run_ms = now_ms;
        let mut reqs = steam::requests(&games(), &prefs, STEAM_GAMES);
        for req in &mut reqs {
            // The feed's address carries only the game's id.
            req.topic = None;
        }
        cache
            .entries
            .retain(|feed, _| reqs.iter().any(|req| req.url == *feed));
        let mut failed = false;
        ps::gather(&reqs, &mut cache, now_ms, &mut |req, have| {
            // Offline: the other feeds would each wait out the same timeout.
            if failed {
                return ps::Fetched::Failed("skipped".into());
            }
            let got = fetch(req, have);
            failed = matches!(got, ps::Fetched::Failed(_));
            got
        });
    }
    if let Err(e) = ps::save_cache(&path, &cache) {
        eprintln!("nudges: {e}");
    }
}

/// Leave out what a watcher for a lasting state said within the week.
fn rest_steady(snap: &mut WatcherSnapshot, ledger: &NudgeLedger, now_ms: u64) {
    let recent = |prefix: &str| {
        ledger
            .last_posted
            .iter()
            .any(|(key, at)| key.starts_with(prefix) && now_ms.saturating_sub(*at) < STEADY_REST_MS)
    };
    if recent("os:") {
        snap.os_updates = None;
    }
    if recent("periph:") {
        snap.peripherals.clear();
    }
}

/// The driver a feed fetch offered, from `nudge-gpu-offer.json`: its version
/// and where to get it. Missing, broken or incomplete is no offer.
fn gpu_offer(config_dir: &Path) -> Option<(String, String)> {
    let path = config_dir.join("nudge-gpu-offer.json");
    if std::fs::metadata(&path).map_or(true, |m| m.len() > LEDGER_CAP) {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    let v = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let offered = v.get("version")?.as_str()?.trim().to_string();
    let url = v.get("url")?.as_str()?.trim().to_string();
    (!offered.is_empty() && !url.is_empty()).then_some((offered, url))
}

/// The main GPU's name and installed driver, from the hardware probes
/// (nvidia-smi, vulkaninfo).
fn main_gpu(home: &Path) -> Option<(String, String)> {
    let profile = nyx_agent::device::read_profile(home);
    let gpu = profile.main_gpu()?;
    let installed = gpu.driver.trim();
    (!installed.is_empty()).then(|| (gpu.name.clone(), installed.to_string()))
}

/// The offer is read first: without one there is no nudge to make, so the
/// hardware is not probed.
fn gpu_driver(
    config_dir: &Path,
    installed: impl FnOnce() -> Option<(String, String)>,
) -> Option<GpuDriverSnap> {
    let (offered, download_url) = gpu_offer(config_dir)?;
    let (gpu_name, installed) = installed()?;
    Some(GpuDriverSnap {
        gpu_name,
        installed,
        offered,
        download_url,
    })
}

/// What the watchers look at, read from this machine. Only the watchers that
/// are on are read, so an off one costs nothing.
pub fn snapshot(config_dir: &Path, settings: &NudgeWatcherSettings) -> WatcherSnapshot {
    let home = nyx_core::paths::user_home().unwrap_or_default();
    let mut snap = WatcherSnapshot::default();
    if settings.steam_patch {
        snap.steam_news = steam_news(config_dir);
    }
    if settings.gpu_driver {
        snap.gpu = gpu_driver(config_dir, || main_gpu(&home));
    }
    if settings.disk_low {
        snap.disk = crate::local_ai::free_disk_mb(&home).map(|mb| DiskSnap {
            free_bytes: mb * 1024 * 1024,
            cache_folders: cache_folders(&home),
        });
    }
    if settings.crash_spike {
        snap.crashes = crash_counts();
    }
    if settings.os_updates {
        snap.os_updates = Some(os_updates());
    }
    if settings.peripheral {
        snap.peripherals = peripherals();
    }
    snap
}

/// Runs the watchers on `snap` and posts what they find. Split from
/// [`tick`] so a test can hand it a fixed snapshot. The ledger is saved first,
/// so a nudge that was claimed never fires twice even if a post fails.
pub fn tick_with(
    config_dir: &Path,
    settings: &NudgeWatcherSettings,
    snap: &WatcherSnapshot,
    today: &str,
    now_ms: u64,
) -> Result<Vec<UpdateCard>, String> {
    let mut ledger = load_ledger(config_dir);
    let know_me = load_tags(config_dir);
    let out = nw::tick(TickInput {
        settings,
        ledger: &mut ledger,
        snapshot: snap,
        know_me: &know_me,
        today,
        now_ms,
    });
    save_ledger(config_dir, &ledger)?;
    let mut posted = Vec::new();
    for card in out.cards {
        match crate::pulse::add_post(config_dir, card.clone()) {
            Ok(true) => posted.push(card),
            Ok(false) => {}
            // Cards already on the page still go back, so their looks run.
            Err(e) if posted.is_empty() => return Err(e),
            Err(e) => {
                eprintln!("nudges: {e}");
                break;
            }
        }
    }
    Ok(posted)
}

/// One look: nothing while the cabin holds the lease, nothing before the
/// ledger's 15 minutes are up, nothing when every watcher is off.
pub fn tick(
    config_dir: &Path,
    pid: u32,
    now_ms: u64,
    offset_min: i32,
) -> Result<Vec<UpdateCard>, String> {
    if !shell_may_fire(read_lease(config_dir).as_ref(), pid, now_ms) {
        return Ok(Vec::new());
    }
    let ledger = load_ledger(config_dir);
    if now_ms.saturating_sub(ledger.last_tick_ms) < TICK_EVERY_MS {
        return Ok(Vec::new());
    }
    let settings = settings(config_dir);
    let today = local_day(now_ms, offset_min);
    if !any_on(&settings) {
        let mut ledger = ledger;
        ledger.last_tick_ms = now_ms;
        save_ledger(config_dir, &ledger)?;
        return Ok(Vec::new());
    }
    if settings.steam_patch {
        let net = crate::pulse_feed::net();
        refresh_steam_news(
            config_dir,
            || {
                steam::detect_root()
                    .map(|root| steam::read_library(&root))
                    .unwrap_or_default()
            },
            now_ms,
            &mut |req, have| net.source(req, have),
        );
    }
    let mut snap = snapshot(config_dir, &settings);
    rest_steady(&mut snap, &ledger, now_ms);
    tick_with(config_dir, &settings, &snap, &today, now_ms)
}

/// A nudge card was dismissed in Pulse: that watcher and key rest for a week.
pub fn dismissed(config_dir: &Path, card: &UpdateCard) {
    if let Some(meta) = &card.pulse.nudge_watcher {
        let mut ledger = load_ledger(config_dir);
        nw::dismiss_snooze(&mut ledger, meta, nyx_core::now_ms());
        let _ = save_ledger(config_dir, &ledger);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::scheduler_lease::{write_lease, LeaseOwner, SchedulerLease};

    const NOW: u64 = 1_800_000_000_000;
    const MIN: u64 = 60_000;
    const PID: u32 = 4242;
    const GIB: u64 = 1024 * 1024 * 1024;

    /// A test's scratch folder, removed when the test ends, pass or fail.
    struct Scratch(PathBuf);

    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-nudges-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Scratch(dir)
    }

    fn disk_on() -> NudgeWatcherSettings {
        NudgeWatcherSettings {
            disk_low: true,
            ..NudgeWatcherSettings::default()
        }
    }

    fn low_disk() -> WatcherSnapshot {
        WatcherSnapshot {
            disk: Some(DiskSnap {
                free_bytes: 4 * GIB,
                cache_folders: vec![CacheFolder {
                    name: ".cache".into(),
                    bytes: 3 * GIB,
                }],
            }),
            ..WatcherSnapshot::default()
        }
    }

    #[test]
    fn the_watchers_you_turned_on_in_the_cabin_are_read_from_app_json() {
        let dir = temp_dir("settings");
        assert_eq!(settings(&dir), NudgeWatcherSettings::default());
        std::fs::write(
            dir.join("app.json"),
            r#"{"theme":"dark","nudgeWatchers":{"diskLow":true,"dailyMax":2}}"#,
        )
        .expect("write");
        let s = settings(&dir);
        assert!(s.disk_low && !s.gpu_driver && !s.steam_patch);
        assert_eq!(s.daily_max, 2);
        assert_eq!(s.disk_threshold_bytes, 15 * GIB);
        assert!(any_on(&s));
        std::fs::write(dir.join("app.json"), "{ nope").expect("write");
        assert!(!any_on(&settings(&dir)), "a broken file is all off");
    }

    #[test]
    fn the_day_string_matches_the_cabins_date_format() {
        // 2027-01-15 08:00 UTC.
        assert_eq!(local_day(NOW, 0), "2027-01-15");
        assert_eq!(local_day(NOW, -600), "2027-01-14");
        assert_eq!(local_day(NOW, 960 - 120), "2027-01-15");
        assert_eq!(local_day(NOW + 16 * 60 * MIN, 0), "2027-01-16");
        assert_eq!(local_day(0, 0), "1970-01-01");
        // 2028-02-29 12:00 UTC, a leap day.
        assert_eq!(local_day(1_835_438_400_000, 0), "2028-02-29");
    }

    #[test]
    fn low_disk_posts_one_nudge_and_never_a_second() {
        let dir = temp_dir("once");
        let first = tick_with(&dir, &disk_on(), &low_disk(), "2027-01-15", NOW).expect("one");
        assert_eq!(first.len(), 1);
        assert!(nw::is_nudge_watcher_card(&first[0]));
        let again =
            tick_with(&dir, &disk_on(), &low_disk(), "2027-01-15", NOW + 20 * MIN).expect("two");
        assert!(again.is_empty(), "the cooldown holds it");
        assert_eq!(crate::pulse::cards(&dir).expect("cards").len(), 1);
        let ledger = load_ledger(&dir);
        assert_eq!(ledger.posted_today, 1);
        assert_eq!(ledger.day, "2027-01-15");
    }

    #[test]
    fn a_nudge_the_cabin_posted_is_not_posted_again_here() {
        let dir = temp_dir("shared");
        // The cabin ticked first and wrote the shared ledger and the card.
        let cabin =
            tick_with(&dir, &disk_on(), &low_disk(), "2027-01-15", NOW - 20 * MIN).expect("cabin");
        assert_eq!(cabin.len(), 1);
        let shell = tick(&dir, PID, NOW, 0).expect("shell");
        assert!(shell.is_empty());
        assert_eq!(crate::pulse::cards(&dir).expect("cards").len(), 1);
    }

    #[test]
    fn the_daily_cap_holds_across_ticks() {
        let dir = temp_dir("cap");
        let settings = NudgeWatcherSettings {
            disk_low: true,
            os_updates: true,
            daily_max: 1,
            ..NudgeWatcherSettings::default()
        };
        let snap = WatcherSnapshot {
            os_updates: Some(OsUpdateSnap {
                pending: vec!["linux-image".into()],
                failed: vec!["libfoo".into()],
            }),
            ..low_disk()
        };
        let posted = tick_with(&dir, &settings, &snap, "2027-01-15", NOW).expect("tick");
        assert_eq!(posted.len(), 1, "one a day, whatever fired");
        let next_day =
            tick_with(&dir, &settings, &snap, "2027-01-16", NOW + 24 * 60 * MIN).expect("next day");
        assert_eq!(next_day.len(), 1);
    }

    #[test]
    fn the_cabin_holding_the_lease_means_no_look_at_all() {
        let dir = temp_dir("lease");
        std::fs::write(
            dir.join("app.json"),
            r#"{"nudgeWatchers":{"diskLow":true}}"#,
        )
        .expect("write");
        write_lease(
            &dir,
            &SchedulerLease {
                owner: LeaseOwner::Cabin,
                pid: 9,
                beat_ms: NOW - MIN,
            },
        )
        .expect("lease");
        assert!(tick(&dir, PID, NOW, 0).expect("tick").is_empty());
        assert_eq!(load_ledger(&dir), NudgeLedger::default(), "untouched");
    }

    #[test]
    fn all_off_looks_at_nothing_and_waits_fifteen_minutes() {
        let dir = temp_dir("off");
        assert!(tick(&dir, PID, NOW, 0).expect("tick").is_empty());
        assert_eq!(load_ledger(&dir).last_tick_ms, NOW);
        // Turned on a minute later: the ledger's 15 minutes are not up yet.
        std::fs::write(
            dir.join("app.json"),
            r#"{"nudgeWatchers":{"diskLow":true}}"#,
        )
        .expect("write");
        assert!(tick(&dir, PID, NOW + MIN, 0).expect("tick").is_empty());
        assert_eq!(load_ledger(&dir).last_tick_ms, NOW);
    }

    #[test]
    fn dismissing_a_nudge_snoozes_that_watcher_for_a_week() {
        let dir = temp_dir("dismiss");
        let card = tick_with(&dir, &disk_on(), &low_disk(), "2027-01-15", NOW)
            .expect("tick")
            .remove(0);
        let meta = card.pulse.nudge_watcher.clone().expect("meta");
        dismissed(&dir, &card);
        let after = load_ledger(&dir);
        let until = after.snoozed_until.get(&meta.dedupe_key).copied();
        assert!(
            until.is_some_and(|u| u >= nw::DISMISS_SNOOZE_MS),
            "snoozed a week from now: {until:?}"
        );
        // A card that is not a nudge changes nothing.
        let plain = nyx_core::idea_card("idea-src", "A post", "Some detail", NOW);
        dismissed(&dir, &plain);
        assert_eq!(load_ledger(&dir), after);
        assert_eq!(meta.watcher, nw::WatcherId::DiskLow.key());
    }

    #[test]
    fn every_way_of_removing_a_nudge_in_pulse_rests_its_watcher_for_a_week() {
        use crate::pulse::Act;
        for act in [Act::Dismiss, Act::Delete, Act::Ignore] {
            let dir = temp_dir("pulse-act");
            let _config = nyx_agent::perm::ConfigGuard::set(dir.to_path_buf());
            let card = tick_with(&dir, &disk_on(), &low_disk(), "2027-01-15", NOW)
                .expect("tick")
                .remove(0);
            let key = card.pulse.nudge_watcher.clone().expect("meta").dedupe_key;
            let day = crate::pulse::Day {
                date: "2027-01-15".into(),
                hour: 8,
                minute: 1,
            };
            let clicked = nyx_core::now_ms();
            crate::pulse::act(&dir, &card.id, act, &day, NOW + MIN).expect("act");
            let until = load_ledger(&dir).snoozed_until.get(&key).copied();
            assert!(
                until.is_some_and(|u| u >= clicked + nw::DISMISS_SNOOZE_MS),
                "{act:?}: {until:?}"
            );
        }
    }

    #[test]
    fn steam_news_is_found_by_its_feed_and_only_the_newest_post_counts() {
        let dir = temp_dir("steam");
        let item = |title: &str, at: u64| ps::SourceItem {
            title: title.into(),
            url: format!("https://store.steampowered.com/news/app/570/view/{at}"),
            kind: ps::SourceKind::Rss,
            source_name: "Dota 2 on Steam".into(),
            published_ms: at,
            summary: String::new(),
            image: None,
            topic: Some("Dota 2".into()),
            engagement: 0,
            discussion_url: None,
        };
        let save = |items: Vec<ps::SourceItem>| {
            let mut cache = ps::SourceCache::default();
            let entry = |items| ps::CacheEntry {
                fetched_ms: NOW,
                items,
                ..Default::default()
            };
            cache.entries.insert(
                "https://store.steampowered.com/feeds/news/app/570/".into(),
                entry(items),
            );
            cache.entries.insert(
                "https://example.com/feed".into(),
                entry(vec![item("Other", 9)]),
            );
            ps::save_cache(&dir.join(ps::CACHE_FILE), &cache).expect("cache");
        };
        let on = NudgeWatcherSettings {
            steam_patch: true,
            ..NudgeWatcherSettings::default()
        };
        save(vec![item("Patch 1", 1), item("Patch 2", 2)]);
        let snap = snapshot(&dir, &on);
        assert_eq!(
            snap.steam_news,
            vec![SteamNewsHit {
                app_id: 570,
                game: "Dota 2".into(),
                headline: "Patch 2".into(),
                gid: "2:Patch 2".into(),
                url: "https://store.steampowered.com/news/app/570/view/2".into(),
            }]
        );
        let first = tick_with(&dir, &on, &snap, "2027-01-15", NOW).expect("seed");
        assert!(first.is_empty());
        save(vec![item("Patch 3", 3), item("Patch 2", 2)]);
        let posted = tick_with(
            &dir,
            &on,
            &snapshot(&dir, &on),
            "2027-01-15",
            NOW + 20 * MIN,
        )
        .expect("tick");
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0].title, "Dota 2 has an update");
        assert_eq!(posted[0].body.as_deref(), Some("Patch 3"));
    }

    #[test]
    fn steam_news_is_read_hourly_and_respects_muted_games() {
        let dir = temp_dir("steam-fetch");
        let game = |app_id, name: &str| steam::SteamGame {
            app_id,
            name: name.into(),
            last_played: 100,
            playtime_min: 60,
        };
        let games = || vec![game(570, "Dota 2"), game(620, "Portal 2")];
        let mut prefs = steam::SteamPrefs::default();
        prefs.set_muted(620, true);
        steam::save_prefs(&dir, &prefs).expect("prefs");
        let mut asked = Vec::new();
        let mut fetch = |req: &ps::SourceReq, _: Option<&ps::CacheEntry>| {
            asked.push((req.url.clone(), req.topic.clone()));
            ps::Fetched::Body {
                body: r#"<rss version="2.0"><channel><title>Feed</title>
<item><title>Patch 7.40</title><link>https://store.steampowered.com/news/app/570/view/7</link>
<pubDate>Sun, 11 Oct 2026 06:00:00 GMT</pubDate></item></channel></rss>"#
                    .into(),
                etag: None,
                last_modified: None,
            }
        };
        refresh_steam_news(&dir, games, NOW, &mut fetch);
        refresh_steam_news(&dir, games, NOW + 20 * MIN, &mut fetch);
        let hits = steam_news(&dir);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            (
                hits[0].app_id,
                hits[0].game.as_str(),
                hits[0].headline.as_str()
            ),
            (570, "Dota 2", "Patch 7.40")
        );
        prefs.set_muted(570, true);
        steam::save_prefs(&dir, &prefs).expect("prefs");
        refresh_steam_news(&dir, games, NOW + 40 * MIN, &mut fetch);
        assert_eq!(steam_news(&dir), Vec::new());
        assert_eq!(
            asked,
            vec![(
                "https://store.steampowered.com/feeds/news/app/570/".to_string(),
                None
            )]
        );
    }

    #[test]
    fn lasting_states_rest_a_week_after_their_nudge() {
        let snap = WatcherSnapshot {
            os_updates: Some(OsUpdateSnap {
                pending: vec!["linux-image".into()],
                failed: Vec::new(),
            }),
            peripherals: vec![PeripheralEvent::Controller {
                name: "Game controller".into(),
                last_game: None,
            }],
            ..low_disk()
        };
        let mut ledger = NudgeLedger::default();
        ledger.last_posted.insert("os:pending:3".into(), NOW);
        ledger
            .last_posted
            .insert("periph:ctrl:game controller".into(), NOW);
        ledger.last_posted.insert("disk:home".into(), NOW);
        let mut soon = snap.clone();
        rest_steady(&mut soon, &ledger, NOW + 2 * nw::DAY_MS);
        assert_eq!(soon, low_disk());
        let mut later = snap.clone();
        rest_steady(&mut later, &ledger, NOW + 7 * nw::DAY_MS);
        assert_eq!(later, snap);
    }

    #[test]
    fn crash_lines_are_counted_per_program() {
        let count = |app: &str, count| CrashCount {
            app: app.into(),
            count,
        };
        assert_eq!(
            count_programs("game.exe\r\neditor.exe\r\n\r\ngame.exe\r\n"),
            vec![count("editor.exe", 1), count("game.exe", 2)]
        );
    }

    #[test]
    fn without_a_driver_offer_the_gpu_is_not_probed() {
        let dir = temp_dir("gpu");
        let probed = std::cell::Cell::new(0);
        let installed = || {
            probed.set(probed.get() + 1);
            Some(("Test GPU".to_string(), "550.1".to_string()))
        };
        assert_eq!(gpu_offer(&dir), None);
        assert_eq!(gpu_driver(&dir, installed), None);
        std::fs::write(
            dir.join("nudge-gpu-offer.json"),
            r#"{"version":"551.2","url":""}"#,
        )
        .expect("write");
        assert_eq!(gpu_driver(&dir, installed), None, "an offer with no link");
        assert_eq!(probed.get(), 0, "no offer, so no hardware probe");

        std::fs::write(
            dir.join("nudge-gpu-offer.json"),
            r#"{"version":" 551.2 ","url":"https://example.com/driver"}"#,
        )
        .expect("write");
        assert_eq!(
            gpu_driver(&dir, installed),
            Some(GpuDriverSnap {
                gpu_name: "Test GPU".into(),
                installed: "550.1".into(),
                offered: "551.2".into(),
                download_url: "https://example.com/driver".into(),
            })
        );
        assert_eq!(probed.get(), 1);
        assert_eq!(gpu_driver(&dir, || None), None, "no GPU to offer it for");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_watcher_command_that_hangs_is_stopped_at_its_deadline() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        assert_eq!(probe("sleep", &["5"], Duration::from_millis(200)), None);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(
            probe("echo", &["ok"], Duration::from_secs(10)).as_deref(),
            Some("ok\n")
        );
    }
}
