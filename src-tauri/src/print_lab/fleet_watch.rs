//! Finished, failed and paused alerts for the printers saved in Print Lab.
//! The PC helpers' background beat drives it, and the "Print Lab alerts"
//! switch in Settings governs it. It only reads printers.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use nyx_core::creality::{snapshot, Fleet, Link, Snapshot, Target};
use nyx_core::print_alerts::{self as pa, PrintAlertsLedger, PrintAlertsSettings, PrintState};

use super::notice::PrintNotice;

/// What each printer was doing at the last look.
#[derive(Default)]
pub(crate) struct FleetWatch {
    seen: PrintAlertsLedger,
}

impl FleetWatch {
    /// One look at every network printer saved in Print Lab.
    pub(crate) fn tick(&mut self, config_dir: &Path, now: u64) -> Vec<PrintNotice> {
        let fleet = Fleet::load(config_dir).unwrap_or_default();
        if fleet.printers.is_empty()
            || super::require_print_lab().is_err()
            || !crate::settings::load(config_dir).notify_print_lab
        {
            self.seen = PrintAlertsLedger::default();
            return Vec::new();
        }
        let watched = watched_elsewhere(config_dir);
        // The first `len` entries are the fleet's own, with any borrowed key.
        let printers: Vec<(IpAddr, String, Target)> = fleet
            .known(config_dir)
            .into_iter()
            .take(fleet.printers.len())
            .filter_map(|(name, target)| match &target.link {
                Link::Lan { ip, .. } if !watched.contains(ip) => Some((*ip, name, target)),
                _ => None,
            })
            .collect();
        self.seen
            .last_state
            .retain(|key, _| printers.iter().any(|(_, name, _)| name == key));

        // Side by side, so printers that are off don't add up their waits.
        let reads: Vec<Option<Snapshot>> = std::thread::scope(|scope| {
            let asks: Vec<_> = printers
                .iter()
                .map(|(_, _, target)| scope.spawn(move || snapshot(target).ok()))
                .collect();
            asks.into_iter().map(|a| a.join().ok().flatten()).collect()
        });

        let on = PrintAlertsSettings {
            enabled: true,
            camera: false,
        };
        let mut notices = Vec::new();
        for ((ip, name, target), read) in printers.iter().zip(reads) {
            let Some(snap) = read else { continue };
            let state = snap.telemetry.state;
            if state.busy() || state.ready() {
                super::ledger::saw(config_dir, name, target, state.busy());
            }
            let Some(status) = pa::fleet_status(name, &snap) else {
                continue;
            };
            // What the person did themselves is noted without using up the
            // cooldown, so a real failure right after still alerts.
            let pausing = status.state == PrintState::Paused
                && pa::last_state(&self.seen, name) == Some(PrintState::Printing);
            if status.cancelled || (pausing && pa::took_own_pause(*ip)) {
                pa::record_state(&mut self.seen, name, status.state);
                continue;
            }
            if let Some(alert) = pa::observe(&on, &mut self.seen, name, &status, now) {
                notices.push(PrintNotice::from_alert(&alert));
            }
        }
        notices
    }
}

/// Addresses the PC helpers' own printer watch already alerts for.
fn watched_elsewhere(config_dir: &Path) -> Vec<IpAddr> {
    if !crate::pc_files::print_switches(config_dir).enabled {
        return Vec::new();
    }
    crate::pc_files::load_ledger(config_dir)
        .printers
        .values()
        .filter(|p| p.enabled)
        .filter_map(|p| Some(p.endpoint.parse::<SocketAddr>().ok()?.ip()))
        .collect()
}
