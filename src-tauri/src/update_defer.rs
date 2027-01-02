//! Defer shell install/relaunch while Print Lab knows a physical print is
//! active (printing, paused, or heating/preparing). The package stays staged;
//! install runs once the job goes idle, or on the next launch when idle.
//! A manual Restart may still proceed, with an inline warning only — never an
//! approval popup.

use std::future::Future;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::print_lab::{self, TelemetryView};

/// Shown while an update is staged but a known print is still active.
pub const DEFER_NOTE: &str = "Update ready, it will install after your print finishes";

/// Inline warning when the user clicks Install / Restart during a print.
pub const MANUAL_WARN: &str =
    "A print is still running. Installing restarts Nyx; the printer keeps printing on its own.";

const DEFER_FILE: &str = "update-defer-print.json";

/// How often a waiting update looks at the printers.
pub const POLL_EVERY: Duration = Duration::from_secs(60);
/// How long after a failed fetch or install the next try waits.
pub const RETRY_AFTER: Duration = crate::shell_update::CHECK_EVERY;

/// Wakes [`watch`] when an update is deferred.
static SAVED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Persisted intent to install after the active print ends (or on next launch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeferredUpdate {
    pub version: String,
}

/// What to do with a staged update given print activity and whether the user
/// forced Install / Restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyPlan {
    /// Install and relaunch now.
    Proceed { warn: Option<&'static str> },
    /// Keep the package staged; do not install yet.
    Defer { note: &'static str },
}

/// Decide whether a staged update may install right now.
pub fn plan_apply(print_busy: bool, force: bool) -> ApplyPlan {
    match (print_busy, force) {
        (true, false) => ApplyPlan::Defer { note: DEFER_NOTE },
        (true, true) => ApplyPlan::Proceed {
            warn: Some(MANUAL_WARN),
        },
        (false, _) => ApplyPlan::Proceed { warn: None },
    }
}

/// After a deferred install: proceed only once every known job is idle.
#[cfg(test)]
pub fn plan_when_print_settles(deferred: bool, print_busy: bool) -> ApplyPlan {
    if !deferred {
        return ApplyPlan::Defer { note: DEFER_NOTE };
    }
    plan_apply(print_busy, false)
}

/// True when a telemetry state label is an active physical job.
pub fn state_is_busy(state: Option<&str>) -> bool {
    state
        .map(nyx_core::print3d::plate_queue::ObservedJobState::from_label)
        .is_some_and(|s| s.is_busy())
}

/// Whether any LAN printer Print Lab knows about is printing, paused, or
/// heating. USB printers are skipped: background telemetry never opens them.
pub fn any_print_busy(config_dir: &Path) -> bool {
    any_print_busy_with(config_dir, |name| {
        print_lab::telemetry_view(config_dir, name)
    })
}

/// Same as [`any_print_busy`], with an injectable telemetry reader for tests.
pub fn any_print_busy_with(
    config_dir: &Path,
    telem: impl Fn(&str) -> Result<TelemetryView, String>,
) -> bool {
    let Ok(fleet) = print_lab::fleet_view(config_dir) else {
        return false;
    };
    fleet.printers.iter().any(|card| {
        if !card.lan {
            return false;
        }
        match telem(&card.name) {
            Ok(view) => state_is_busy(view.state.as_deref()),
            Err(_) => false,
        }
    })
}

pub fn load_deferred(config_dir: &Path) -> Option<DeferredUpdate> {
    let raw = std::fs::read_to_string(config_dir.join(DEFER_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_deferred(config_dir: &Path, version: &str) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(&DeferredUpdate {
        version: version.to_string(),
    })
    .map_err(|e| e.to_string())?;
    std::fs::write(config_dir.join(DEFER_FILE), body).map_err(|e| e.to_string())?;
    SAVED.notify_one();
    Ok(())
}

pub fn clear_deferred(config_dir: &Path) {
    let _ = std::fs::remove_file(config_dir.join(DEFER_FILE));
}

/// Mark deferred when auto-install must wait, or clear when install proceeds.
pub fn record_plan(config_dir: &Path, version: &str, plan: &ApplyPlan) {
    match plan {
        ApplyPlan::Defer { .. } => {
            let _ = save_deferred(config_dir, version);
        }
        ApplyPlan::Proceed { .. } => clear_deferred(config_dir),
    }
}

/// A package was just staged: defer it while a print runs. One fetched again
/// for its deferral keeps it until the install that follows.
pub fn record_staged(
    config_dir: &Path,
    version: &str,
    busy: bool,
    refetched: bool,
) -> Option<&'static str> {
    if busy || !refetched {
        record_plan(config_dir, version, &plan_apply(busy, false));
    }
    busy.then_some(DEFER_NOTE)
}

/// Drop the deferral when a release check shows it can no longer install:
/// nothing is offered, or another release is and the deferred one isn't staged.
/// True when it was dropped.
pub fn forget_stale(config_dir: &Path, offered: Option<&str>, staged: Option<&str>) -> bool {
    let Some(deferred) = load_deferred(config_dir) else {
        return false;
    };
    let version = deferred.version.as_str();
    let stale = match offered {
        None => true,
        Some(offered) => offered != version && staged != Some(version),
    };
    if stale {
        clear_deferred(config_dir);
    }
    stale
}

/// What [`watch`] needs from the updater and the printers.
pub trait Host {
    fn sleep(&self, wait: Duration) -> impl Future<Output = ()> + Send;
    fn print_busy(&self) -> impl Future<Output = bool> + Send;
    fn downloading(&self) -> bool;
    /// The version staged in this process.
    fn staged(&self) -> Option<String>;
    /// The version the channel's newest release offers.
    fn check(&self) -> impl Future<Output = Result<Option<String>, String>> + Send;
    /// Stage `version`, and no other.
    fn download(&self, version: &str) -> impl Future<Output = Result<(), String>> + Send;
    fn install(&self, version: &str) -> impl Future<Output = Result<(), String>> + Send;
}

/// One look at a deferred update. While its package is staged this reads
/// only the printers; a release check runs only to fetch it again after a
/// relaunch.
pub async fn tick(config_dir: &Path, host: &impl Host) -> Result<(), String> {
    let Some(DeferredUpdate { version }) = load_deferred(config_dir) else {
        return Ok(());
    };
    if host.downloading() || host.print_busy().await {
        return Ok(());
    }
    if host.staged().is_none() {
        let offered = host.check().await?;
        if forget_stale(config_dir, offered.as_deref(), None) {
            return Ok(());
        }
        host.download(&version).await?;
    }
    // The user may have switched channels or installed it meanwhile.
    if load_deferred(config_dir).is_none_or(|d| d.version != version) {
        return Ok(());
    }
    match host.staged() {
        Some(staged) if staged == version => host.install(&version).await,
        Some(_) => {
            clear_deferred(config_dir);
            Ok(())
        }
        None => Ok(()),
    }
}

/// Look at the deferred update every [`POLL_EVERY`] until none is left.
pub async fn settle(config_dir: &Path, host: &impl Host, first: Duration) {
    let mut wait = first;
    while load_deferred(config_dir).is_some() {
        host.sleep(wait).await;
        wait = match tick(config_dir, host).await {
            Ok(()) => POLL_EVERY,
            Err(e) => {
                eprintln!("deferred update install: {e}");
                RETRY_AFTER
            }
        };
    }
}

/// Wait for deferrals for as long as the app runs. One left from an earlier
/// run gets its first look after `at_launch`.
pub async fn watch(config_dir: &Path, host: &impl Host, at_launch: Duration) {
    settle(config_dir, host, at_launch).await;
    loop {
        SAVED.notified().await;
        settle(config_dir, host, POLL_EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::creality::{Fleet, FleetPrinter, Link, Ports};
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "update-defer-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn idle_view(name: &str) -> TelemetryView {
        TelemetryView {
            name: name.into(),
            reachable: true,
            error: None,
            model: Some("F008".into()),
            bucket: Some("Moonraker".into()),
            state: Some("idle".into()),
            file: None,
            progress_pct: None,
            eta_secs: None,
            layer: None,
            layers: None,
            nozzle: None,
            bed: None,
            chamber: None,
            thumbnail: None,
            slots: Vec::new(),
            k2_plus: true,
            calibration_default: true,
            message: None,
            exclude_object: None,
            light: None,
            fans: None,
            speed_pct: None,
            flow_pct: None,
            capabilities: None,
            box_status: None,
            boxes: Vec::new(),
            sampled_at_ms: None,
        }
    }

    fn printing_view(name: &str) -> TelemetryView {
        let mut v = idle_view(name);
        v.state = Some("printing".into());
        v.file = Some("starfish fidget-sliced.gcode".into());
        v.progress_pct = Some(21.0);
        v.eta_secs = Some(8 * 3600);
        v
    }

    fn preparing_view(name: &str) -> TelemetryView {
        let mut v = idle_view(name);
        v.state = Some("getting ready".into());
        v
    }

    #[test]
    fn auto_apply_defers_while_a_print_is_active_and_proceeds_once_idle() {
        assert_eq!(
            plan_apply(true, false),
            ApplyPlan::Defer { note: DEFER_NOTE }
        );
        assert_eq!(
            plan_when_print_settles(true, true),
            ApplyPlan::Defer { note: DEFER_NOTE }
        );
        assert_eq!(
            plan_when_print_settles(true, false),
            ApplyPlan::Proceed { warn: None }
        );
        assert_eq!(plan_apply(false, false), ApplyPlan::Proceed { warn: None });
    }

    #[test]
    fn manual_install_warns_but_still_proceeds_during_a_print() {
        assert_eq!(
            plan_apply(true, true),
            ApplyPlan::Proceed {
                warn: Some(MANUAL_WARN)
            }
        );
    }

    #[test]
    fn heating_paused_and_printing_labels_count_as_busy() {
        assert!(state_is_busy(Some("printing")));
        assert!(state_is_busy(Some("paused")));
        assert!(state_is_busy(Some("getting ready")));
        assert!(!state_is_busy(Some("idle")));
        assert!(!state_is_busy(Some("finished")));
        assert!(!state_is_busy(None));
    }

    #[test]
    fn deferred_marker_round_trips_and_clears_on_proceed() {
        let dir = temp_dir("marker");
        save_deferred(&dir, "3.19.0").unwrap();
        assert_eq!(
            load_deferred(&dir).as_ref().map(|d| d.version.as_str()),
            Some("3.19.0")
        );
        record_plan(&dir, "3.19.0", &ApplyPlan::Proceed { warn: None });
        assert!(load_deferred(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Default)]
    struct World {
        clock: u64,
        print_ends: u64,
        staged: Option<String>,
        offered: Option<String>,
        check_fails: bool,
        checks: u32,
        downloads: Vec<String>,
        installs: Vec<(u64, String)>,
        sleeps: Vec<u64>,
    }

    struct Fake(std::sync::Mutex<World>, PathBuf);

    impl Fake {
        fn new(dir: &Path) -> Self {
            Self(Default::default(), dir.to_path_buf())
        }

        fn w(&self) -> std::sync::MutexGuard<'_, World> {
            self.0.lock().unwrap()
        }
    }

    impl Host for Fake {
        async fn sleep(&self, wait: Duration) {
            let mut w = self.w();
            w.clock += wait.as_secs();
            w.sleeps.push(wait.as_secs());
            assert!(w.sleeps.len() < 20, "the wait never ended");
        }
        async fn print_busy(&self) -> bool {
            let w = self.w();
            w.clock < w.print_ends
        }
        fn downloading(&self) -> bool {
            false
        }
        fn staged(&self) -> Option<String> {
            self.w().staged.clone()
        }
        async fn check(&self) -> Result<Option<String>, String> {
            let mut w = self.w();
            w.checks += 1;
            if std::mem::take(&mut w.check_fails) {
                return Err("couldn't reach GitHub".into());
            }
            Ok(w.offered.clone())
        }
        async fn download(&self, version: &str) -> Result<(), String> {
            record_staged(&self.1, version, self.print_busy().await, true);
            let mut w = self.w();
            w.downloads.push(version.into());
            w.staged = Some(version.into());
            Ok(())
        }
        async fn install(&self, version: &str) -> Result<(), String> {
            record_plan(&self.1, version, &plan_apply(false, false));
            let mut w = self.w();
            let at = w.clock;
            w.installs.push((at, version.into()));
            w.staged = None;
            Ok(())
        }
    }

    fn run(dir: &Path, host: &Fake) {
        tauri::async_runtime::block_on(settle(dir, host, POLL_EVERY));
    }

    #[test]
    fn a_staged_update_installs_once_soon_after_the_print_with_no_release_check() {
        let dir = temp_dir("settle");
        assert_eq!(record_staged(&dir, "3.19.0", true, false), Some(DEFER_NOTE));
        let host = Fake::new(&dir);
        host.w().print_ends = 200;
        host.w().staged = Some("3.19.0".into());
        host.w().offered = Some("3.20.0".into());
        run(&dir, &host);
        let w = host.w();
        assert_eq!(w.installs, vec![(240, "3.19.0".to_string())]);
        assert_eq!(w.checks, 0);
        assert_eq!(w.sleeps, vec![60, 60, 60, 60]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn after_a_relaunch_only_the_deferred_version_is_fetched_and_installed() {
        let dir = temp_dir("relaunch");
        save_deferred(&dir, "3.19.0").unwrap();
        let host = Fake::new(&dir);
        host.w().print_ends = 100;
        host.w().offered = Some("3.19.0".into());
        host.w().check_fails = true;
        run(&dir, &host);
        let w = host.w();
        assert_eq!(w.sleeps, vec![60, 60, 7200]);
        assert_eq!(w.checks, 2);
        assert_eq!(w.downloads, vec!["3.19.0".to_string()]);
        assert_eq!(w.installs, vec![(7320, "3.19.0".to_string())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deferral_for_a_release_no_longer_offered_is_dropped() {
        let dir = temp_dir("stale");
        for (staged, offered) in [
            (None, None),
            (None, Some("3.20.0")),
            (Some("3.20.0"), Some("3.20.0")),
        ] {
            save_deferred(&dir, "3.19.0").unwrap();
            let host = Fake::new(&dir);
            host.w().staged = staged.map(String::from);
            host.w().offered = offered.map(String::from);
            run(&dir, &host);
            assert_eq!(load_deferred(&dir), None);
            let w = host.w();
            assert!(w.installs.is_empty() && w.downloads.is_empty());
        }
        // A newer release doesn't cancel the one already staged.
        save_deferred(&dir, "3.19.0").unwrap();
        assert!(!forget_stale(&dir, Some("3.20.0"), Some("3.19.0")));
        assert!(forget_stale(&dir, None, Some("3.19.0")));
        assert_eq!(load_deferred(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_channels_drops_the_deferral() {
        use nyx_core::Channel;
        let dir = temp_dir("channel");
        crate::shell_update::set_channel(&dir, Channel::Beta).unwrap();
        save_deferred(&dir, "3.19.0-beta.4").unwrap();
        crate::shell_update::set_channel(&dir, Channel::Beta).unwrap();
        assert_eq!(
            load_deferred(&dir).map(|d| d.version).as_deref(),
            Some("3.19.0-beta.4")
        );
        crate::shell_update::set_channel(&dir, Channel::Stable).unwrap();
        assert!(!dir.join(DEFER_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn busy_check_uses_fleet_telemetry_fakes_and_ignores_unreachable() {
        let dir = temp_dir("fleet-busy");
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "F008".into(),
            link: Link::Lan {
                ip: "192.168.1.178".parse().unwrap(),
                ports: Ports::default(),
            },
            key: None,
        });
        fleet.save(&dir).unwrap();

        let busy = any_print_busy_with(&dir, |_| Ok(printing_view("F008")));
        assert!(busy);

        let heating = any_print_busy_with(&dir, |_| Ok(preparing_view("F008")));
        assert!(heating);

        let idle = any_print_busy_with(&dir, |_| Ok(idle_view("F008")));
        assert!(!idle);

        // Active → deferred, then idle → proceed.
        let plan_busy = plan_apply(busy, false);
        record_plan(&dir, "3.19.0", &plan_busy);
        assert!(load_deferred(&dir).is_some());
        let plan_idle = plan_when_print_settles(load_deferred(&dir).is_some(), idle);
        assert_eq!(plan_idle, ApplyPlan::Proceed { warn: None });
        record_plan(&dir, "3.19.0", &plan_idle);
        assert!(load_deferred(&dir).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
