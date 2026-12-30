//! The printers a person saved, in `creality-fleet.json` in the config folder.
//!
//! Printers saved for print alerts are listed too, so one is set up once.

use std::net::SocketAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{Link, Ports, Target};
use crate::print_alerts::{self, PrintAlertsLedger, PrinterKind, SavedPrinter};

pub const FLEET_FILE: &str = "creality-fleet.json";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetPrinter {
    /// What the person calls it, unique in the fleet.
    pub name: String,
    pub link: Link,
    /// A Halot printer's access token. Kept in this private file only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fleet {
    #[serde(default)]
    pub printers: Vec<FleetPrinter>,
}

impl Fleet {
    /// The saved fleet. A missing file is an empty one; a damaged file is an
    /// error, so it is never written over.
    pub fn load(config_dir: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(config_dir.join(FLEET_FILE)) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|_| "The saved printer list can't be read.".to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("The saved printer list can't be read: {e}")),
        }
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::work_file::write_private_atomic(&config_dir.join(FLEET_FILE), &text)
    }

    /// Add a printer, or point a saved name at a new link.
    pub fn put(&mut self, printer: FleetPrinter) {
        self.printers
            .retain(|p| !p.name.eq_ignore_ascii_case(&printer.name));
        self.printers.push(printer);
    }

    /// Remove a saved printer by name, ignoring case.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.printers.len();
        self.printers.retain(|p| !p.name.eq_ignore_ascii_case(name));
        self.printers.len() != before
    }

    /// Remove a printer from `creality-fleet.json` and, when present, the
    /// print-alerts ledger so it disappears from [`Self::known`].
    pub fn remove_known(config_dir: &Path, name: &str) -> Result<bool, String> {
        let target = name.trim();
        let mut fleet = Self::load(config_dir)?;
        let mut removed = fleet.remove(target);
        if removed {
            fleet.save(config_dir)?;
        }
        let ledger_path = config_dir.join(print_alerts::LEDGER_FILE);
        if let Ok(text) = std::fs::read_to_string(&ledger_path) {
            if let Ok(mut ledger) = serde_json::from_str::<PrintAlertsLedger>(&text) {
                let before = ledger.printers.len();
                ledger.printers.retain(|id, saved| {
                    !id.eq_ignore_ascii_case(target)
                        && !saved.name.trim().eq_ignore_ascii_case(target)
                });
                if ledger.printers.len() != before {
                    let bytes = serde_json::to_vec_pretty(&ledger).map_err(|e| e.to_string())?;
                    crate::work_file::write_private_atomic(&ledger_path, &bytes)?;
                    removed = true;
                }
            }
        }
        Ok(removed)
    }

    /// Every printer Nyx knows by name, with what it needs to reach it.
    pub fn known(&self, config_dir: &Path) -> Vec<(String, Target)> {
        let ledger = std::fs::read_to_string(config_dir.join(print_alerts::LEDGER_FILE))
            .ok()
            .and_then(|t| serde_json::from_str::<PrintAlertsLedger>(&t).ok())
            .unwrap_or_default();
        self.with_alert_printers(&ledger)
    }

    /// The [`Self::known`] name of a print alert's printer, so Home can send its
    /// controls directly. `None` unless the name leads to exactly that printer:
    /// a control must never reach a different one.
    pub fn alert_printer(&self, config_dir: &Path, alert_key: &str) -> Option<String> {
        let ledger = std::fs::read_to_string(config_dir.join(print_alerts::LEDGER_FILE))
            .ok()
            .and_then(|t| serde_json::from_str::<PrintAlertsLedger>(&t).ok())?;
        let ip_of = |saved: &SavedPrinter| Some(saved.endpoint.parse::<SocketAddr>().ok()?.ip());
        let alert = ledger.printers.get(alert_key)?;
        let at = alert.endpoint.parse::<SocketAddr>().ok()?;
        // Two servers on one address share one fleet entry.
        if ledger
            .printers
            .values()
            .filter(|p| ip_of(p) == Some(at.ip()))
            .count()
            > 1
        {
            return None;
        }
        let known = self.with_alert_printers(&ledger);
        // The address alone isn't enough: one computer can serve several printers.
        let same = |t: &Target| match &t.link {
            Link::Lan { ip, ports } => {
                let port = match alert.kind {
                    PrinterKind::Moonraker => ports.moonraker,
                    PrinterKind::OctoPrint => ports.octoprint,
                };
                *ip == at.ip() && port == at.port()
            }
            Link::Usb { .. } => false,
        };
        let (name, _) = known.iter().find(|(_, t)| same(t))?;
        // Controls look a printer up by name, and the first match wins.
        let (_, first) = known.iter().find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        same(first).then(|| name.clone())
    }

    fn with_alert_printers(&self, ledger: &PrintAlertsLedger) -> Vec<(String, Target)> {
        let mut all: Vec<(String, Target)> = self
            .printers
            .iter()
            .map(|p| {
                let target = Target {
                    link: p.link.clone(),
                    key: p.key.clone(),
                };
                (p.name.clone(), target)
            })
            .collect();
        for (id, saved) in &ledger.printers {
            let Ok(at) = saved.endpoint.parse::<SocketAddr>() else {
                continue;
            };
            let same_ip = |t: &&mut (String, Target)| matches!(&t.1.link, Link::Lan { ip, .. } if *ip == at.ip());
            if let Some((_, target)) = all.iter_mut().find(same_ip) {
                target.key = target.key.take().or_else(|| saved.api_key.clone());
                continue;
            }
            let mut ports = Ports::default();
            match saved.kind {
                PrinterKind::Moonraker => ports.moonraker = at.port(),
                PrinterKind::OctoPrint => ports.octoprint = at.port(),
            }
            let name = if saved.name.trim().is_empty() {
                id.clone()
            } else {
                saved.name.trim().to_string()
            };
            let link = Link::Lan { ip: at.ip(), ports };
            let key = saved.api_key.clone();
            all.push((name, Target { link, key }));
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan(ip: &str) -> Link {
        Link::Lan {
            ip: ip.parse().unwrap(),
            ports: Ports::default(),
        }
    }

    #[test]
    fn a_saved_fleet_reads_back_and_a_damaged_one_is_an_error() {
        let dir = tempfile_dir("fleet-roundtrip");
        let mut fleet = Fleet::default();
        assert!(Fleet::load(&dir).unwrap().printers.is_empty());
        fleet.put(FleetPrinter {
            name: "Big one".into(),
            link: lan("192.168.1.40"),
            key: None,
        });
        fleet.put(FleetPrinter {
            name: "big ONE".into(),
            link: lan("192.168.1.41"),
            key: Some("fake-token".into()),
        });
        fleet.save(&dir).unwrap();
        let back = Fleet::load(&dir).unwrap();
        assert_eq!(back.printers.len(), 1);
        assert_eq!(back.printers[0].link, lan("192.168.1.41"));
        assert_eq!(back.printers[0].key.as_deref(), Some("fake-token"));

        std::fs::write(dir.join(FLEET_FILE), "{not json").unwrap();
        assert!(Fleet::load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_print_alert_printer_joins_the_fleet_with_its_port_and_key() {
        let mut ledger = PrintAlertsLedger::default();
        ledger.printers.insert(
            "shed".into(),
            SavedPrinter {
                endpoint: "192.168.1.50:8080".into(),
                kind: PrinterKind::OctoPrint,
                name: String::new(),
                enabled: true,
                api_key: Some("fake-key".into()),
            },
        );
        let known = Fleet::default().with_alert_printers(&ledger);
        let (name, target) = &known[0];
        assert_eq!(name, "shed");
        assert_eq!(target.key.as_deref(), Some("fake-key"));
        let Link::Lan { ports, .. } = &target.link else {
            panic!("a network printer");
        };
        assert_eq!(ports.octoprint, 8080);
        assert_eq!(ports.stock, 9999);
        assert!(!format!("{target:?}").contains("fake-key"));
    }

    #[test]
    fn remove_known_clears_fleet_and_print_alert_entries() {
        let dir = tempfile_dir("fleet-remove");
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "K2 Plus".into(),
            link: lan("192.168.1.40"),
            key: None,
        });
        fleet.save(&dir).unwrap();

        let mut ledger = PrintAlertsLedger::default();
        ledger.printers.insert(
            "shop".into(),
            SavedPrinter {
                endpoint: "192.168.1.50:7125".into(),
                kind: PrinterKind::Moonraker,
                name: "Corner K1".into(),
                enabled: true,
                api_key: None,
            },
        );
        std::fs::write(
            dir.join(print_alerts::LEDGER_FILE),
            serde_json::to_vec_pretty(&ledger).unwrap(),
        )
        .unwrap();

        assert!(Fleet::remove_known(&dir, "k2 plus").unwrap());
        assert!(Fleet::load(&dir).unwrap().printers.is_empty());
        assert!(Fleet::remove_known(&dir, "corner k1").unwrap());
        assert!(Fleet::load(&dir).unwrap().known(&dir).is_empty());
        assert!(!Fleet::remove_known(&dir, "missing").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_alert_printer_resolves_only_to_a_name_that_leads_back_to_it() {
        let dir = tempfile_dir("fleet-alert-printer");
        let saved = |endpoint: &str, name: &str| {
            let printer = SavedPrinter {
                endpoint: endpoint.into(),
                kind: PrinterKind::Moonraker,
                name: name.into(),
                enabled: true,
                api_key: None,
            };
            (endpoint.to_string(), printer)
        };
        let ledger = PrintAlertsLedger {
            printers: [
                saved("192.168.1.40:7125", "Alert name"),
                saved("192.168.1.50:7125", "Bench"),
                // Same name as the fleet's printer at another address.
                saved("192.168.1.60:7125", "big one"),
                // Two servers on one computer.
                saved("192.168.1.70:5000", "Left"),
                saved("192.168.1.70:5001", "Right"),
                // Another server on the computer of the fleet's "Rack".
                saved("192.168.1.80:7126", "Rack two"),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        std::fs::write(
            dir.join(print_alerts::LEDGER_FILE),
            serde_json::to_vec(&ledger).unwrap(),
        )
        .unwrap();
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "Big one".into(),
            link: lan("192.168.1.40"),
            key: None,
        });

        fleet.put(FleetPrinter {
            name: "Rack".into(),
            link: lan("192.168.1.80"),
            key: None,
        });

        let name = |key: &str| fleet.alert_printer(&dir, key);
        assert_eq!(name("192.168.1.40:7125").as_deref(), Some("Big one"));
        assert_eq!(name("192.168.1.50:7125").as_deref(), Some("Bench"));
        assert_eq!(name("192.168.1.60:7125"), None);
        assert_eq!(name("192.168.1.70:5000"), None);
        assert_eq!(name("192.168.1.80:7126"), None);
        assert_eq!(name("192.168.1.99:7125"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nyx-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
