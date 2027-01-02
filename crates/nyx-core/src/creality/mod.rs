//! Creality printer fleet: which local protocol a printer speaks right now,
//! what it reports, and the one path that may move or heat it.
//!
//! - [`router`] fingerprints a printer by the ports that answer, on connect
//!   and on every reconnect. The model a printer (or a person) names is
//!   shown, never used to pick a protocol: an Ender-3 V3 SE and an Ender-3
//!   V3 KE differ by one letter and share no protocol.
//! - [`snapshot`] reads status and the CFS. It never writes.
//! - [`printer_log`] reads the prints it remembers. It never writes.
//! - [`preflight`] turns a snapshot and the sliced job into checks and, when
//!   none fails, a [`Receipt`].
//! - [`start`] and [`act`] are the only ways to heat, move or change a print.
//!   Each takes a permit by value, and a permit is made only from a person's
//!   tap ([`UserTap`]), so one tap runs one command once. [`watch_slots`]
//!   may pause, and only pause, a print that was started this way.
//!
//! Wire facts come from public notes on Creality's LAN protocol (port 9999),
//! Moonraker's documented API and Marlin's G-code reference. Fields the
//! firmware misspells (`humbnail`, `nozzleMaterailStatus`, `PRINT_STOPING`)
//! are read as sent. Halot One, Sky and R6 upload is confirmed; Mage and
//! Mage S upload is inferred; Halot X1 is unverified.

mod cfs;
mod control;
mod discover;
mod fleet;
mod halot;
mod history;
mod http;
mod job;
mod marlin;
mod moonraker;
mod octoprint;
mod preflight;
mod router;
mod serial;
mod stock;
mod telemetry;

use std::net::IpAddr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use cfs::{
    BoxKind, Cfs, MaterialBox, MaterialEdit, Slot, SlotDetails, SlotRef, SlotState, UNMAPPED_MARK,
};
pub use control::{
    act, allowed, fan_percent_matches, fan_percent_to_pwm, modify_material, slot_fault, start,
    stock_fan_gcode, upload, watch_slots, Action, ActionPermit, Axes, ControlDraft, ControlError,
    Fan, MaterialDraft, MaterialPermit, Pace, Sent, SlotPlan, SlotWatch, StartPermit, UserTap,
    FLOW_MAX, FLOW_MIN, SPEED_MAX, SPEED_MIN, TAP_TTL,
};
pub use discover::{discover, probe_leads, Discovered, Found, MAX_DISCOVERED, SCAN_WINDOW};
pub use fleet::{Fleet, FleetPrinter, FLEET_FILE};
pub(crate) use history::past_job;
pub use history::{
    copy_job_file, printer_log, GramsFrom, JobEnd, PastJob, PrinterLog, ToolUse, Totals,
};
pub use http::camera_offer;
pub use job::{JobFacts, ToolNeed, MANUAL_PA_NOTE};
pub use preflight::{
    hides, preflight, suggest_cfs_mapping, Check, Feed, Preflight, PreflightAsk, Receipt, SelfTest,
    SlotSuggestion, Verdict, RECEIPT_TTL,
};
pub use preflight::{
    HalotAction, HalotConfirmation, HalotDraft, HalotFile, HalotOutcome, HALOT_OVERWRITE_WARNING,
};
pub(crate) use router::coded_model;
pub use router::{is_k2_plus, probe, Bucket, Fingerprint, ProbeError};
pub use stock::format_error;
pub use telemetry::{
    snapshot, BoxStatus, ControlCapabilities, ExcludeObject, Fans, JobState, Limits, Snapshot,
    Telemetry, Temp,
};

/// The ports each protocol listens on. Only tests and a port-forwarded
/// printer change them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ports {
    /// Creality OS web server: `GET /info` and `POST /upload/<name>`.
    pub web: u16,
    pub moonraker: u16,
    /// Creality OS WebSocket.
    pub stock: u16,
    /// Halot resin printers' WebSocket.
    pub halot: u16,
    pub octoprint: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            web: 80,
            moonraker: 7125,
            stock: 9999,
            halot: 18188,
            octoprint: 5000,
        }
    }
}

/// How this computer reaches a printer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Link {
    Lan {
        ip: IpAddr,
        #[serde(default)]
        ports: Ports,
    },
    /// A USB serial port, like `/dev/ttyUSB0` or `COM3`. Opening one restarts
    /// some older boards, a running print included, so it is never opened
    /// without a person's say.
    Usb { path: PathBuf },
}

/// One printer to talk to: its link and the key it asks for, if any (an
/// OctoPrint API key, a Halot token). `Debug` leaves the key out.
#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub link: Link,
    pub key: Option<String>,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("link", &self.link)
            .field("key", &self.key.as_ref().map(|_| "set"))
            .finish()
    }
}

#[cfg(test)]
mod cfs_tests;
#[cfg(test)]
mod fake;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod printer_controls_tests;
#[cfg(test)]
mod tests;
