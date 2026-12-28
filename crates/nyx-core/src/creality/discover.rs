//! Finding printers on this network with mDNS. Nothing is published, and an
//! address found here is only a lead: [`super::probe`] says what is there.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::Serialize;

use super::{probe, Link, Ports, Target};
use crate::print_alerts::{discover_lan_printers, is_lan_ip};

/// Long enough for a printer on Wi-Fi to answer twice.
pub const SCAN_WINDOW: Duration = Duration::from_secs(3);
/// Cap how many discovered leads are probed in one pass.
pub const MAX_DISCOVERED: usize = 8;
/// Asks every device for the service types it offers.
const EVERY_TYPE: &str = "_services._dns-sd._udp.local.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub name: String,
    pub ip: IpAddr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovered {
    pub name: String,
    pub ip: IpAddr,
    pub model: Option<String>,
    pub bucket: Option<String>,
}

/// Read-only probe of up to `max` discovered leads in parallel. Unrecognized
/// leads remain listed with `model` and `bucket` set to `None`.
pub fn probe_leads(mut found: Vec<Found>, ports: Ports, max: usize) -> Vec<Discovered> {
    found.truncate(max);
    std::thread::scope(|s| {
        let jobs: Vec<_> = found
            .into_iter()
            .map(|lead| {
                s.spawn(move || {
                    let target = Target {
                        link: Link::Lan { ip: lead.ip, ports },
                        key: None,
                    };
                    let (model, bucket) = match probe(&target) {
                        Ok(fp) => (fp.model, Some(fp.bucket.label().to_string())),
                        Err(_) => (None, None),
                    };
                    Discovered {
                        name: lead.name,
                        ip: lead.ip,
                        model,
                        bucket,
                    }
                })
            })
            .collect();
        jobs.into_iter().filter_map(|job| job.join().ok()).collect()
    })
}

/// Whether an mDNS service type is a Creality printer's. Each one makes up
/// its own, like `_Creality-1A2B3C._udp.local.`.
fn creality_service(ty: &str) -> bool {
    ty.to_ascii_lowercase().starts_with("_creality")
}

/// Look for Creality, Moonraker and OctoPrint printers for `window`.
pub fn discover(window: Duration) -> Result<Vec<Found>, String> {
    let known = std::thread::scope(|s| {
        let known = s.spawn(|| discover_lan_printers(window).unwrap_or_default());
        (discover_creality(window), known.join().unwrap_or_default())
    });
    let mut found = known.0?;
    for p in known.1 {
        let ip = p
            .endpoint
            .parse()
            .map(|a: std::net::SocketAddr| a.ip())
            .ok();
        if let Some(ip) = ip.filter(|ip| !found.iter().any(|f| f.ip == *ip)) {
            found.push(Found { name: p.name, ip });
        }
    }
    Ok(found)
}

fn discover_creality(window: Duration) -> Result<Vec<Found>, String> {
    let mdns = ServiceDaemon::new().map_err(|e| e.to_string())?;
    let every = mdns.browse(EVERY_TYPE).map_err(|e| e.to_string())?;
    let mut asked = BTreeSet::new();
    let mut answers = Vec::new();
    let mut found: Vec<Found> = Vec::new();
    let until = Instant::now() + window;
    while Instant::now() < until {
        while let Ok(event) = every.try_recv() {
            let ServiceEvent::ServiceFound(_, ty) = event else {
                continue;
            };
            if creality_service(&ty) && asked.insert(ty.clone()) {
                answers.extend(mdns.browse(&ty));
            }
        }
        for rx in &answers {
            while let Ok(event) = rx.try_recv() {
                let ServiceEvent::ServiceResolved(info) = event else {
                    continue;
                };
                let ip = info
                    .get_addresses_v4()
                    .into_iter()
                    .map(IpAddr::V4)
                    .find(is_lan_ip);
                let Some(ip) = ip.filter(|ip| !found.iter().any(|f| f.ip == *ip)) else {
                    continue;
                };
                let name = info.get_fullname().split('.').next().unwrap_or("");
                found.push(Found {
                    name: name.to_string(),
                    ip,
                });
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = mdns.shutdown();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::creality_service;

    #[test]
    fn each_printer_s_own_service_type_is_recognized() {
        assert!(creality_service("_Creality-1A2B3C4D5E6F._udp.local."));
        assert!(creality_service("_creality._tcp.local."));
        assert!(!creality_service("_http._tcp.local."));
        assert!(!creality_service("_not-creality._tcp.local."));
    }
}
