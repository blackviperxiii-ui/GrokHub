//! Defer shell install/relaunch while Print Lab knows a physical print is
//! active (printing, paused, or heating/preparing). The package stays staged;
//! install runs once the job goes idle, or on the next launch when idle.
//! A manual Restart may still proceed, with an inline warning only — never an
//! approval popup.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::print_lab::{self, TelemetryView};

/// Shown while an update is staged but a known print is still active.
pub const DEFER_NOTE: &str = "Update ready, it will install after your print finishes";

/// Inline warning when the user clicks Install / Restart during a print.
pub const MANUAL_WARN: &str =
    "A print is still running. Installing restarts Nyx; the printer keeps printing on its own.";

const DEFER_FILE: &str = "update-defer-print.json";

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
    any_print_busy_with(config_dir, |name| print_lab::telemetry_view(config_dir, name))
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
    std::fs::write(config_dir.join(DEFER_FILE), body).map_err(|e| e.to_string())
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
        assert_eq!(
            plan_apply(false, false),
            ApplyPlan::Proceed { warn: None }
        );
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
