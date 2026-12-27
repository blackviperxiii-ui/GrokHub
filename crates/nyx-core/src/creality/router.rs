//! The live-port router: which protocol answers on this link right now.
//!
//! The order is Moonraker (`:7125`: K2 Plus, rooted K1), stock Creality OS
//! (`:9999`: K1, K2, Hi, V3 KE, CR-10 SE), Halot (`:18188`), then OctoPrint
//! and USB serial Marlin (Ender-3 V3 SE, older Ender and CR). A port counts
//! only when it answers in its own protocol; an open port alone does not.
//! Nothing here is cached: every connect probes again.

use std::fmt;

use serde::Serialize;

use super::{halot, http, marlin, moonraker, octoprint, stock, Link, Target};

/// The protocol a printer is spoken to in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Bucket {
    Moonraker,
    /// Stock Creality OS, over its WebSocket.
    CrealityOs,
    /// A Halot resin printer: status, LAN upload, start, pause and stop.
    Halot,
    OctoPrint,
    /// Marlin over USB serial.
    Marlin,
}

impl Bucket {
    pub fn label(self) -> &'static str {
        match self {
            Self::Moonraker => "Moonraker",
            Self::CrealityOs => "Creality OS",
            Self::Halot => "Halot",
            Self::OctoPrint => "OctoPrint",
            Self::Marlin => "Marlin over USB",
        }
    }
}

/// What a printer proved to be when it was last probed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fingerprint {
    pub bucket: Bucket,
    /// The Creality WebSocket answers too. A K2 Plus speaks Moonraker for
    /// files and this for the CFS.
    pub creality_ws: bool,
    /// The network card's address from `GET /info`, when it gave one.
    pub mac: Option<String>,
    /// What the printer calls itself, to show a person. Never a protocol hint.
    pub model: Option<String>,
}

impl Fingerprint {
    /// Whether a later probe found the same printer speaking the same way.
    /// Two printers can trade a DHCP address, and an update can move one
    /// from stock to Moonraker.
    pub fn same_printer(&self, later: &Self) -> bool {
        self.bucket == later.bucket
            && self.creality_ws == later.creality_ws
            && self.mac == later.mac
            && self.model == later.model
    }
}

/// Why nothing was recognized. No command goes to such a printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError {
    /// The address is not on this network.
    NotLan,
    /// No port answered in a protocol this knows.
    Unrecognized,
    /// The USB port did not open or did not answer like Marlin.
    Usb(String),
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotLan => f.write_str("Only printers on this network can be used."),
            Self::Unrecognized => f.write_str(
                "No printer answered there in a protocol Nyx knows. Check that it is on and on this network.",
            ),
            Self::Usb(why) => write!(f, "The USB port did not answer like a printer: {why}"),
        }
    }
}

/// Fingerprint the printer on `target`'s link.
pub fn probe(target: &Target) -> Result<Fingerprint, ProbeError> {
    let (ip, ports) = match &target.link {
        Link::Usb { path } => {
            return marlin::fingerprint(path).map_err(ProbeError::Usb);
        }
        Link::Lan { ip, ports } => (*ip, *ports),
    };
    if !crate::print_alerts::is_lan_ip(&ip) {
        return Err(ProbeError::NotLan);
    }
    let info = http::info(ip, ports.web);
    let found = |bucket, creality_ws, model: Option<String>| Fingerprint {
        bucket,
        creality_ws,
        mac: info.mac.clone(),
        model: info.model.clone().or(model),
    };
    let key = target.key.as_deref();
    if moonraker::answers(ip, ports.moonraker, key) {
        let ws = stock::Session::open(ip, ports.stock).ok();
        let model = ws.as_ref().and_then(stock::Session::model).or_else(|| {
            moonraker::hostname(ip, ports.moonraker, key).filter(|_| info.mac.is_none())
        });
        return Ok(found(Bucket::Moonraker, ws.is_some(), model));
    }
    if let Ok(ws) = stock::Session::open(ip, ports.stock) {
        return Ok(found(Bucket::CrealityOs, true, ws.model()));
    }
    if halot::answers(ip, ports.halot, key) {
        return Ok(found(Bucket::Halot, false, None));
    }
    if octoprint::answers(ip, ports.octoprint, key) {
        return Ok(found(Bucket::OctoPrint, false, None));
    }
    Err(ProbeError::Unrecognized)
}
