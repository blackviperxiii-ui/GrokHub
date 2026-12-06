//! Newer local models without an app update: once a day, save a newer signed
//! `local_catalog.toml` from this channel's newest release
//! (`nyx_core::catalog_update`). Nothing unsigned is used: the catalog
//! and its `SHA256SUMS` are checked against the release key before anything
//! is written, and again every time the app starts. A saved catalog is used
//! from the next start. Every hour it also works through the models that
//! update replaced or dropped (`crate::model_lifecycle`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nyx_agent::harness as hx;
use nyx_core::catalog_update as cu;
use nyx_core::release_verify::{Release, RELEASE_PUBKEY};
use nyx_core::store_catalog as sc;
use nyx_core::Channel;

/// How often the clock wakes; [`cu::due`] says whether a day has passed.
const TICK: Duration = Duration::from_secs(60 * 60);
/// Minimum desktop idle seconds before auto-refreshing `store_catalog.json`.
const STORE_IDLE_MIN_SECS: u64 = 60;
/// GitHub's release download redirects once to its asset host.
const REDIRECTS_MAX: usize = 4;

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Resets [`RUNNING`] on drop so panics never leave catalog refresh wedged.
struct RunningGuard;

impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// The newest release on a channel (`shell_update::find_release` live).
pub(crate) type Find<'a> = &'a dyn Fn(&Path, Channel) -> Result<Release, String>;

/// Look once a day while the app runs, starting two minutes in.
pub fn start(config_dir: PathBuf) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(120));
        loop {
            tick(&config_dir, nyx_core::now_ms());
            std::thread::sleep(TICK);
        }
    });
}

/// One look when a day has passed, one at a time: model catalog when local
/// models run, plus the signed store catalog once per 24h when idle on AC.
pub fn tick(dir: &Path, now: u64) {
    tick_with(|| {
        let find = |dir: &Path, channel: Channel| crate::shell_update::find_release(dir, channel);
        let mut get = |url: &str, cap: u64| download(dir, url, cap);
        if crate::capabilities::current().local_ai {
            match run(dir, now, &find, &mut get) {
                Ok(Some(v)) => {
                    eprintln!("model catalog: saved version {v}, used from the next start")
                }
                Ok(None) => {}
                Err(why) => eprintln!("model catalog: not updated: {why}"),
            }
            for note in crate::model_lifecycle::run(dir, now) {
                eprintln!("model catalog: {note}");
            }
        }
        let on_ac = !nyx_agent::indexers::power::on_battery();
        match run_store(dir, now, on_ac, desktop_idle_secs(), &find, &mut get) {
            Ok(Some(v)) => {
                eprintln!("store catalog: saved version {v}, used from the next start")
            }
            Ok(None) => {}
            Err(why) => eprintln!("store catalog: not updated: {why}"),
        }
    });
}

fn tick_with(work: impl FnOnce()) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let _running = RunningGuard;
    work();
}

fn desktop_idle_secs() -> Option<u64> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        nyx_desktop::signals::idle_secs()
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        None
    }
}

/// [`tick`] with the network passed in. `Ok(Some(v))` when catalog `v` was
/// saved.
pub(crate) fn run(dir: &Path, now: u64, find: Find, get: cu::Get) -> Result<Option<u32>, String> {
    // Offline only: no look, and none counted, so it runs once that's off.
    if !cu::due(dir, now) || nyx_core::offline::refuse().is_err() {
        return Ok(None);
    }
    // Stamped before any request, so a failed look also waits a day.
    cu::stamp(dir, now);
    // A build without the release key uses only its own catalog.
    let Some(pubkey) = RELEASE_PUBKEY else {
        return Ok(None);
    };
    let channel = crate::shell_update::channel(dir);
    let rel = find(dir, channel)?;
    let saved = cu::refresh(pubkey, &rel, dir, channel.as_str(), get)?;
    // Switched channel while it downloaded: that switch's catalog wins.
    if saved.is_some() && crate::shell_update::channel(dir) != channel {
        cu::forget(dir);
        return Ok(None);
    }
    Ok(saved)
}

/// [`run_store_with`] using [`RELEASE_PUBKEY`].
pub(crate) fn run_store(
    dir: &Path,
    now: u64,
    on_ac: bool,
    idle_secs: Option<u64>,
    find: Find,
    get: cu::Get,
) -> Result<Option<u32>, String> {
    let Some(pubkey) = RELEASE_PUBKEY else {
        return Ok(None);
    };
    run_store_with(dir, now, on_ac, idle_secs, pubkey, find, get)
}

/// Refresh the signed `store_catalog.json` once per 24h when on AC power and
/// idle (`idle_secs.is_none_or(|s| s >= STORE_IDLE_MIN_SECS)`).
pub(crate) fn run_store_with(
    dir: &Path,
    now: u64,
    on_ac: bool,
    idle_secs: Option<u64>,
    pubkey: &str,
    find: Find,
    get: cu::Get,
) -> Result<Option<u32>, String> {
    if !on_ac || idle_secs.is_some_and(|s| s < STORE_IDLE_MIN_SECS) {
        return Ok(None);
    }
    if !sc::due(dir, now) || nyx_core::offline::refuse().is_err() {
        return Ok(None);
    }
    sc::stamp(dir, now);
    let channel = crate::shell_update::channel(dir);
    let rel = find(dir, channel)?;
    let saved = sc::refresh(pubkey, &rel, dir, channel.as_str(), get)?;
    if saved.is_some() && crate::shell_update::channel(dir) != channel {
        sc::forget(dir);
        return Ok(None);
    }
    Ok(saved)
}

/// At start, before the catalog is read: drop a saved catalog from another
/// channel, or one that no longer applies (see [`cu::tidy`] and [`sc::tidy`]).
pub fn tidy(dir: &Path) {
    let channel = crate::shell_update::channel(dir);
    if cu::tidy(dir, channel.as_str()) {
        eprintln!("model catalog: the saved one no longer applies, using the built-in one");
    }
    if sc::tidy(dir, channel.as_str()) {
        eprintln!("store catalog: the saved one no longer applies, using the built-in one");
    }
}

/// One release file: HTTPS to GitHub's release hosts only, behind the egress
/// guard on every hop, and no more than `cap` bytes.
fn download(dir: &Path, url: &str, cap: u64) -> Result<Vec<u8>, String> {
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(20),
        overall: Some(Duration::from_secs(60)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    });
    let check = |hop: &str| {
        nyx_core::ssrf::github_download_url_ok(hop, "model catalog download")?;
        hx::guard_quiet(dir, &hx::EgressReq::new(hop, &[]))
    };
    let name = url.rsplit('/').next().unwrap_or(url);
    let resp = nyx_core::http::get_following(
        &agent,
        url,
        &[("user-agent", nyx_agent::USER_AGENT)],
        REDIRECTS_MAX,
        "while downloading the model catalog",
        &check,
    )
    .map_err(|e| format!("{name}: {e}"))?;
    if resp.status() != 200 {
        return Err(format!("{name}: GitHub answered HTTP {}", resp.status()));
    }
    let mut body = Vec::new();
    resp.into_reader()
        .take(cap + 1)
        .read_to_end(&mut body)
        .map_err(|e| format!("{name}: {e}"))?;
    if body.len() as u64 > cap {
        return Err(format!("{name} is larger than expected"));
    }
    Ok(body)
}

#[cfg(test)]
#[path = "catalog_refresh_tests.rs"]
mod tests;
