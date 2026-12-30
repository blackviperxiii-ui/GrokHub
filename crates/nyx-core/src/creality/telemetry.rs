//! What a printer reports, in one shape for every protocol.

use serde::Serialize;
use serde_json::Value;

use super::{
    cfs::Cfs, halot, moonraker, octoprint, router::Bucket, stock, Fingerprint, Link, Target,
};

/// A wire number: stock Creality OS sends some as text (`"27.510000"`).
pub(super) fn num(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_bool().map(|b| if b { 1.0 } else { 0.0 }))
        .or_else(|| v.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Idle,
    /// Heating, leveling or calibrating before the first layer, or finishing
    /// a move after a stop.
    Preparing,
    Printing,
    Paused,
    Complete,
    Stopped,
    /// The printer reports a fault.
    Error,
    /// It did not say, or said something new. Treated as not ready.
    Unknown,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Preparing => "getting ready",
            Self::Printing => "printing",
            Self::Paused => "paused",
            Self::Complete => "finished",
            Self::Stopped => "stopped",
            Self::Error => "reporting a fault",
            Self::Unknown => "in a state it didn't explain",
        }
    }

    /// No print is running and nothing is wrong, so one may start.
    pub fn ready(self) -> bool {
        matches!(self, Self::Idle | Self::Complete | Self::Stopped)
    }

    /// A print is on the printer.
    pub fn busy(self) -> bool {
        matches!(self, Self::Preparing | Self::Printing | Self::Paused)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Temp {
    pub now: f32,
    pub target: f32,
}

/// The hottest the printer says each heater may go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Limits {
    pub nozzle: Option<f32>,
    pub bed: Option<f32>,
    pub chamber: Option<f32>,
}

/// Read-only object tracking reported by Moonraker's `exclude_object`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ExcludeObject {
    pub objects: Vec<String>,
    pub excluded: Vec<String>,
    pub current: Option<String>,
}

/// Read-only filament box summary reported by Moonraker's `box` object.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BoxStatus {
    pub state: Option<String>,
    pub active_slot: Option<String>,
    pub temp: Option<f32>,
    pub humidity: Option<f32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Telemetry {
    pub state: JobState,
    /// The job's file name, without its folder.
    pub file: Option<String>,
    pub progress_pct: Option<f32>,
    /// Seconds left as the printer estimates them, never worked out from the
    /// percentage.
    pub eta_secs: Option<u64>,
    pub layer: Option<u32>,
    pub layers: Option<u32>,
    pub nozzle: Option<Temp>,
    pub bed: Option<Temp>,
    pub chamber: Option<Temp>,
    pub limits: Limits,
    pub light: Option<bool>,
    /// The fault or message the printer shows.
    pub message: Option<String>,
    /// Where the printer keeps the job's preview picture.
    pub thumbnail: Option<String>,
    /// The printer's own code for the filament at the nozzle, as sent.
    pub nozzle_material_status: Option<i64>,
    /// Read-only `exclude_object` status from Moonraker.
    pub exclude_object: Option<ExcludeObject>,
    /// Read-only `box` (CFS) status from Moonraker.
    pub box_status: Option<BoxStatus>,
}

impl Telemetry {
    pub(super) fn new(state: JobState) -> Self {
        Self {
            state,
            file: None,
            progress_pct: None,
            eta_secs: None,
            layer: None,
            layers: None,
            nozzle: None,
            bed: None,
            chamber: None,
            limits: Limits::default(),
            light: None,
            message: None,
            thumbnail: None,
            nozzle_material_status: None,
            exclude_object: None,
            box_status: None,
        }
    }

    /// Fill gaps and attach Moonraker-only read models alongside WS `:9999`
    /// telemetry without overwriting values already reported on the socket.
    pub(super) fn merge_moonraker(&mut self, mr: Telemetry) {
        self.exclude_object = mr.exclude_object.or(self.exclude_object.take());
        self.box_status = mr.box_status.or(self.box_status.take());
        self.nozzle = self.nozzle.or(mr.nozzle);
        self.bed = self.bed.or(mr.bed);
        self.chamber = self.chamber.or(mr.chamber);
        self.file = self.file.take().or(mr.file);
        self.progress_pct = self.progress_pct.or(mr.progress_pct);
        self.layer = self.layer.or(mr.layer);
        self.layers = self.layers.or(mr.layers);
        if self.message.is_none() {
            self.message = mr.message;
        }
        if self.state == JobState::Unknown && mr.state != JobState::Unknown {
            self.state = mr.state;
        }
    }
}

impl Telemetry {
    /// Whether what runs `now` is the job this read showed. A job that went
    /// back is the same file started over. A fault that cleared leaves the job
    /// the same one. True when nothing runs now.
    pub(super) fn same_job(&self, now: &Self) -> bool {
        let less = |was: Option<f32>, is: Option<f32>, slack: f32| {
            was.zip(is).is_some_and(|(was, is)| is + slack < was)
        };
        // While a job gets ready the last one's numbers can stay on show.
        let counts = matches!(self.state, JobState::Printing | JobState::Paused);
        let back = counts
            && (less(self.progress_pct, now.progress_pct, 1.0)
                || less(
                    self.layer.map(|l| l as f32),
                    now.layer.map(|l| l as f32),
                    0.0,
                ));
        !now.state.busy() || (!self.state.ready() && self.file == now.file && !back)
    }
}

/// One read of a printer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    pub fingerprint: Fingerprint,
    pub telemetry: Telemetry,
    /// `None` when the printer reports no filament boxes.
    pub cfs: Option<Cfs>,
}

/// Probe the printer and read its status and CFS. Writes nothing.
///
/// A USB printer's port is opened too; see [`Link::Usb`].
pub fn snapshot(target: &Target) -> Result<Snapshot, String> {
    let fingerprint = super::probe(target).map_err(|e| e.to_string())?;
    read(target, fingerprint)
}

/// [`snapshot`] after a probe that just ran.
pub(super) fn read(target: &Target, fingerprint: Fingerprint) -> Result<Snapshot, String> {
    let quiet = || "The printer stopped answering.".to_string();
    let key = target.key.as_deref();
    let (telemetry, cfs) = match &target.link {
        Link::Usb { path } => (super::marlin::status(path)?, None),
        Link::Lan { ip, ports } => match fingerprint.bucket {
            Bucket::Moonraker if fingerprint.creality_ws => {
                let mut ws = stock::Session::open(*ip, ports.stock)?;
                let cfs = ws.cfs();
                let mut tel = ws.telemetry();
                if let Some(mr) = moonraker::status(*ip, ports.moonraker, key) {
                    tel.merge_moonraker(mr);
                }
                (tel, cfs)
            }
            _ if fingerprint.creality_ws => {
                let mut ws = stock::Session::open(*ip, ports.stock)?;
                let cfs = ws.cfs();
                (ws.telemetry(), cfs)
            }
            Bucket::Moonraker => (
                moonraker::status(*ip, ports.moonraker, key).ok_or_else(quiet)?,
                None,
            ),
            Bucket::Halot => (halot::status(*ip, ports.halot, key)?, None),
            Bucket::OctoPrint => (
                octoprint::status(*ip, ports.octoprint, key).ok_or_else(quiet)?,
                None,
            ),
            Bucket::CrealityOs | Bucket::Marlin => return Err(quiet()),
        },
    };
    Ok(Snapshot {
        fingerprint,
        telemetry,
        cfs,
    })
}

/// The last part of a printer path.
pub(super) fn base_name(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}
