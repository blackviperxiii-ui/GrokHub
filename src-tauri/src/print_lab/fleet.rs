//! Read-only LAN discovery and fleet Add/Remove commands for Print Lab.

use std::collections::HashSet;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Mutex;

use nyx_core::creality::{
    discover, probe_leads, Discovered, Fleet, FleetPrinter, Link, Ports, MAX_DISCOVERED,
    SCAN_WINDOW,
};
use nyx_core::print_alerts::is_lan_ip;
use serde::Serialize;
use tauri::State;

use super::{fleet_view, require_print_lab, FleetView};
use crate::ShellState;

static FLEET_LOCK: Mutex<()> = Mutex::new(());
const MAX_NAME_LEN: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredPrinterView {
    pub name: String,
    pub ip: String,
    pub model: Option<String>,
    pub bucket: Option<String>,
    pub already_saved: bool,
}

fn validate_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Give the printer a name.".into());
    }
    if trimmed.chars().count() > MAX_NAME_LEN || trimmed.chars().any(char::is_control) {
        return Err("Choose a shorter printer name without control characters.".into());
    }
    Ok(trimmed.to_string())
}

fn parse_lan_ip(address: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = address
        .trim()
        .parse()
        .map_err(|_| "Give the printer's IP address, like 192.168.1.40.".to_string())?;
    if !is_lan_ip(&ip) {
        return Err("Only printers on this network can be added.".into());
    }
    Ok(ip)
}

fn saved_ips(config_dir: &Path) -> Result<HashSet<IpAddr>, String> {
    let fleet = Fleet::load(config_dir)?;
    Ok(fleet
        .known(config_dir)
        .into_iter()
        .filter_map(|(_, target)| match target.link {
            Link::Lan { ip, .. } => Some(ip),
            Link::Usb { .. } => None,
        })
        .collect())
}

fn mark_saved(leads: Vec<Discovered>, saved: &HashSet<IpAddr>) -> Vec<DiscoveredPrinterView> {
    leads
        .into_iter()
        .map(|lead| DiscoveredPrinterView {
            already_saved: saved.contains(&lead.ip),
            name: lead.name,
            ip: lead.ip.to_string(),
            model: lead.model,
            bucket: lead.bucket,
        })
        .collect()
}

pub fn add_printer(config_dir: &Path, name: &str, address: &str) -> Result<FleetView, String> {
    let name = validate_name(name)?;
    let ip = parse_lan_ip(address)?;
    let _guard = FLEET_LOCK
        .lock()
        .map_err(|_| "Couldn't update the printer list.".to_string())?;
    let mut fleet = Fleet::load(config_dir)?;
    fleet.put(FleetPrinter {
        name,
        link: Link::Lan {
            ip,
            ports: Ports::default(),
        },
        key: None,
    });
    fleet.save(config_dir)?;
    fleet_view(config_dir)
}

pub fn remove_printer(config_dir: &Path, name: &str) -> Result<FleetView, String> {
    let target = name.trim();
    if target.is_empty() {
        return Err("Pick a printer to remove.".into());
    }
    let _guard = FLEET_LOCK
        .lock()
        .map_err(|_| "Couldn't update the printer list.".to_string())?;
    if !Fleet::remove_known(config_dir, target)? {
        return Err("That printer isn't in the saved fleet.".into());
    }
    fleet_view(config_dir)
}

pub fn discover_printers(config_dir: &Path) -> Result<Vec<DiscoveredPrinterView>, String> {
    let found = discover(SCAN_WINDOW)?;
    let probed = probe_leads(found, Ports::default(), MAX_DISCOVERED);
    let saved = saved_ips(config_dir)?;
    Ok(mark_saved(probed, &saved))
}

#[tauri::command]
pub(crate) async fn print_lab_add_printer(
    state: State<'_, ShellState>,
    name: String,
    address: String,
) -> Result<FleetView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || add_printer(&dir, &name, &address))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_remove_printer(
    state: State<'_, ShellState>,
    name: String,
) -> Result<FleetView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || remove_printer(&dir, &name))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_discover_printers(
    state: State<'_, ShellState>,
) -> Result<Vec<DiscoveredPrinterView>, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || discover_printers(&dir))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::print_alerts::{self, PrintAlertsLedger, PrinterKind, SavedPrinter};
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "print-lab-fleet-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn add_printer_saves_lan_ip_updates_case_insensitively_and_rejects_bad_inputs() {
        let dir = temp_dir("add");
        assert!(add_printer(&dir, "", "192.168.1.40").is_err());
        assert!(add_printer(&dir, "K2", "not-an-ip").is_err());
        assert!(add_printer(&dir, "K2", "8.8.8.8").is_err());

        let first = add_printer(&dir, "K2 Plus", "192.168.1.40").unwrap();
        assert_eq!(first.printers.len(), 1);
        assert_eq!(first.printers[0].name, "K2 Plus");
        assert_eq!(first.printers[0].link, "192.168.1.40");

        let updated = add_printer(&dir, "k2 plus", "192.168.1.45").unwrap();
        assert_eq!(updated.printers.len(), 1);
        assert_eq!(updated.printers[0].link, "192.168.1.45");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_printer_deletes_fleet_and_print_alert_entries() {
        let dir = temp_dir("remove");
        add_printer(&dir, "Workshop K2", "192.168.1.40").unwrap();
        let mut ledger = PrintAlertsLedger::default();
        ledger.printers.insert(
            "bench".into(),
            SavedPrinter {
                endpoint: "192.168.1.60:7125".into(),
                kind: PrinterKind::Moonraker,
                name: "Bench K1".into(),
                enabled: true,
                api_key: None,
            },
        );
        std::fs::write(
            dir.join(print_alerts::LEDGER_FILE),
            serde_json::to_vec_pretty(&ledger).unwrap(),
        )
        .unwrap();

        let after_first = remove_printer(&dir, "workshop k2").unwrap();
        assert_eq!(after_first.printers.len(), 1);
        assert_eq!(after_first.printers[0].name, "Bench K1");

        let after_second = remove_printer(&dir, "bench k1").unwrap();
        assert!(after_second.printers.is_empty());
        assert!(remove_printer(&dir, "missing").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_saved_flags_matching_lan_ips() {
        let saved: HashSet<IpAddr> = ["192.168.1.40".parse().unwrap()].into_iter().collect();
        let leads = vec![
            Discovered {
                name: "Creality-K2".into(),
                ip: "192.168.1.40".parse().unwrap(),
                model: Some("K2 Plus".into()),
                bucket: Some("Moonraker".into()),
            },
            Discovered {
                name: "Creality-K1".into(),
                ip: "192.168.1.41".parse().unwrap(),
                model: None,
                bucket: Some("Creality OS".into()),
            },
        ];
        let marked = mark_saved(leads, &saved);
        assert!(marked[0].already_saved);
        assert!(!marked[1].already_saved);
        assert_eq!(marked[0].model.as_deref(), Some("K2 Plus"));
    }
}
