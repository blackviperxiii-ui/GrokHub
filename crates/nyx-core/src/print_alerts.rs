//! Command Centre card 60: opt-in LAN 3D printer alerts (Moonraker/Klipper
//! and OctoPrint). Pure parsers, transition detect, Pulse card shape, and
//! approval-gated control rules. The cabin discovers, polls, and posts;
//! credentials and host IPs live only in the user's config dir.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mdns_sd::{instance_name_unescaped, ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};

use crate::creality::{Bucket, JobState, Snapshot};
use crate::pulse::PulseMeta;
use crate::update_feed::{suggestion_card, UpdateCard};

#[path = "print_alerts/vision.rs"]
pub mod vision;

/// How often the cabin should poll when enabled.
pub const POLL_EVERY_MS: u64 = 15_000;
/// No repeat alert for the same printer + kind within this window.
pub const ALERT_COOLDOWN_MS: u64 = 5 * 60 * 1000;
/// Discovery probe timeout budget (cabin enforces per-request).
pub const DISCOVER_TIMEOUT_MS: u64 = 800;

pub const SOURCE_PREFIX: &str = "printalert:";
pub const LEDGER_FILE: &str = "print-alerts.json";
/// Tool name for a printer's pause/cancel/resume.
pub const CONTROL_TOOL: &str = "printer_control";

/// Settings → Pulse. Off by default; camera snapshots are a second opt-in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintAlertsSettings {
    #[serde(default)]
    pub enabled: bool,
    /// Fetch a camera frame when the printer exposes one and an alert fires.
    #[serde(default)]
    pub camera: bool,
}

impl PrintAlertsSettings {
    pub fn is_default(&self) -> bool {
        !self.enabled && !self.camera
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrinterKind {
    Moonraker,
    OctoPrint,
}

impl PrinterKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Moonraker => "Moonraker",
            Self::OctoPrint => "OctoPrint",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrintState {
    Idle,
    Printing,
    Paused,
    Complete,
    Error,
    Filament,
}

impl PrintState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Printing => "printing",
            Self::Paused => "paused",
            Self::Complete => "finished",
            Self::Error => "failed",
            Self::Filament => "out of filament",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Finished,
    Failed,
    Paused,
    Filament,
}

impl AlertKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::Failed => "failed",
            Self::Paused => "paused",
            Self::Filament => "filament",
        }
    }

    pub fn title(self, printer: &str) -> String {
        let name = printer.trim();
        let name = if name.is_empty() { "Printer" } else { name };
        match self {
            Self::Finished => format!("{name} finished a print"),
            Self::Failed => format!("{name} print failed"),
            Self::Paused => format!("{name} print paused"),
            Self::Filament => format!("{name} needs filament"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    Pause,
    Cancel,
    Resume,
}

impl ControlKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Cancel => "cancel",
            Self::Resume => "resume",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pause => "Pause print",
            Self::Cancel => "Cancel print",
            Self::Resume => "Resume print",
        }
    }

    /// Pause/cancel/resume always count as a step that needs care.
    pub fn requires_approval(self) -> bool {
        true
    }
}

/// One polled status sample (no host or credentials — those stay in the cabin).
#[derive(Debug, Clone, PartialEq)]
pub struct PrinterStatus {
    pub name: String,
    pub kind: PrinterKind,
    pub state: PrintState,
    pub progress_pct: Option<f32>,
    pub eta_secs: Option<u64>,
    pub filename: Option<String>,
    pub message: Option<String>,
    /// Relative or absolute webcam snapshot path when the API exposes one.
    pub camera_path: Option<String>,
    /// The printer reports that the print was cancelled. It still reads as
    /// `PrintState::Error`, so a caller that must not treat a cancel as a
    /// failure checks this.
    pub cancelled: bool,
}

impl PrinterStatus {
    pub fn progress_line(&self) -> String {
        let mut parts = Vec::new();
        if let Some(p) = self.progress_pct {
            parts.push(format!("{:.0}%", p.clamp(0.0, 100.0)));
        }
        if let Some(eta) = self.eta_secs {
            parts.push(format!("ETA {}", format_eta(eta)));
        }
        if let Some(f) = self
            .filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(f.to_string());
        }
        if parts.is_empty() {
            self.state.label().into()
        } else {
            parts.join(" · ")
        }
    }
}

fn format_eta(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h{}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// Card meta so the cabin can run pause/cancel through the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintAlertMeta {
    pub printer_key: String,
    pub alert: String,
    pub printer_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintAlertsLedger {
    #[serde(default)]
    pub last_poll_ms: u64,
    /// Last seen [`PrintState`] label per printer key.
    #[serde(default)]
    pub last_state: BTreeMap<String, String>,
    /// Last alert post time per `printer_key:alert_kind`.
    #[serde(default)]
    pub last_alert_ms: BTreeMap<String, u64>,
    /// User-saved printers (host:port only; no credentials). Keys are stable ids.
    #[serde(default)]
    pub printers: BTreeMap<String, SavedPrinter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedPrinter {
    /// `host:port` — never committed; lives only under the user's config dir.
    pub endpoint: String,
    pub kind: PrinterKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    /// Optional API key for OctoPrint (local config only; never logged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlertResult {
    pub kind: AlertKind,
    pub printer_key: String,
    pub status: PrinterStatus,
    pub camera_enabled: bool,
}

pub fn is_print_alert_card(card: &UpdateCard) -> bool {
    card.source_id.starts_with(SOURCE_PREFIX)
}

pub fn alert_source_id(printer_key: &str, kind: AlertKind) -> String {
    format!("{SOURCE_PREFIX}{}:{}", printer_key.trim(), kind.key())
}

pub fn dedupe_key(printer_key: &str, kind: AlertKind) -> String {
    format!("{}:{}", printer_key.trim(), kind.key())
}

/// Ports commonly used by Moonraker (7125 / Creality) and OctoPrint (80/5000).
pub fn discover_ports() -> &'static [u16] {
    &[7125, 4408, 80, 5000]
}

/// Identify a printer API from a successful HTTP body (path-relative).
pub fn identify_api(path: &str, body: &str) -> Option<PrinterKind> {
    let path = path.to_ascii_lowercase();
    let body_l = body.to_ascii_lowercase();
    let looks_moonraker = path.contains("printer/info")
        || path.contains("server/info")
        || body_l.contains("\"klipper_path\"")
        || body_l.contains("\"moonraker\"")
        || (body_l.contains("\"result\"") && body_l.contains("\"state\""));
    if looks_moonraker
        && (body_l.contains("\"klippy_state\"")
            || body_l.contains("moonraker")
            || path.contains("/printer/")
            || path.contains("/server/"))
    {
        return Some(PrinterKind::Moonraker);
    }
    if path.contains("/api/version")
        || path.contains("/api/job")
        || (body_l.contains("\"api\"")
            && body_l.contains("\"server\"")
            && body_l.contains("octoprint"))
        || (body_l.contains("\"job\"")
            && body_l.contains("\"progress\"")
            && body_l.contains("\"state\""))
    {
        return Some(PrinterKind::OctoPrint);
    }
    if body_l.contains("octoprint") {
        return Some(PrinterKind::OctoPrint);
    }
    if body_l.contains("moonraker") || body_l.contains("klipper") {
        return Some(PrinterKind::Moonraker);
    }
    None
}

fn filament_hint(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("filament")
        || t.contains("runout")
        || t.contains("out of filament")
        || t.contains("filament_sensor")
}

fn moonraker_state(raw: &str, message: &str) -> PrintState {
    let s = raw.trim().to_ascii_lowercase();
    if filament_hint(message) || filament_hint(&s) {
        return PrintState::Filament;
    }
    match s.as_str() {
        "printing" => PrintState::Printing,
        "paused" | "pausing" => PrintState::Paused,
        "complete" | "completed" | "done" => PrintState::Complete,
        "error" | "cancelled" | "canceled" | "klippy_shutdown" => PrintState::Error,
        "standby" | "ready" | "" => PrintState::Idle,
        _ if s.contains("error") || s.contains("cancel") => PrintState::Error,
        _ if s.contains("pause") => PrintState::Paused,
        _ if s.contains("print") => PrintState::Printing,
        _ => PrintState::Idle,
    }
}

/// Parse a Moonraker `/printer/objects/query` (or flattened print_stats) JSON body.
pub fn parse_moonraker_status(body: &str) -> Option<PrinterStatus> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let status = v.get("result").and_then(|r| r.get("status")).unwrap_or(&v);
    let stats = status
        .get("print_stats")
        .or_else(|| status.get("printStats"))?;
    let state_raw = stats.get("state").and_then(|s| s.as_str()).unwrap_or("");
    let filename = stats
        .get("filename")
        .and_then(|s| s.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let message = stats
        .get("message")
        .and_then(|s| s.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty());
    let msg = message.as_deref().unwrap_or("");
    let state = moonraker_state(state_raw, msg);

    let progress = status
        .get("display_status")
        .and_then(|d| d.get("progress"))
        .and_then(|p| p.as_f64())
        .or_else(|| {
            status
                .get("virtual_sdcard")
                .and_then(|d| d.get("progress"))
                .and_then(|p| p.as_f64())
        })
        .map(|p| {
            // Moonraker progress is 0.0..=1.0.
            if p <= 1.0 {
                (p as f32) * 100.0
            } else {
                p as f32
            }
        });

    let print_duration = stats.get("print_duration").and_then(|d| d.as_f64());
    let total_duration = stats.get("total_duration").and_then(|d| d.as_f64());
    let eta_secs = match (progress, print_duration) {
        (Some(pct), Some(done)) if pct > 0.5 && pct < 100.0 => {
            let remaining = done * ((100.0 - pct) as f64) / (pct as f64);
            Some(remaining.max(0.0) as u64)
        }
        _ => total_duration
            .zip(print_duration)
            .map(|(t, d)| (t - d).max(0.0) as u64)
            .filter(|&s| s > 0),
    };

    let name = v
        .get("result")
        .and_then(|r| r.get("hostname"))
        .and_then(|h| h.as_str())
        .or_else(|| status.get("hostname").and_then(|h| h.as_str()))
        .unwrap_or("Moonraker printer")
        .trim()
        .to_string();

    Some(PrinterStatus {
        name: if name.is_empty() {
            "Moonraker printer".into()
        } else {
            name
        },
        kind: PrinterKind::Moonraker,
        state,
        progress_pct: progress,
        eta_secs,
        filename,
        message,
        // Filled from the printer's own webcam list when a camera is wanted.
        camera_path: None,
        cancelled: state_raw.to_ascii_lowercase().contains("cancel"),
    })
}

/// Where to ask the printer for its webcams: Moonraker's list, or
/// OctoPrint's settings.
pub fn webcam_query_path(kind: PrinterKind) -> &'static str {
    match kind {
        PrinterKind::Moonraker => "/server/webcams/list",
        PrinterKind::OctoPrint => "/api/settings",
    }
}

/// The snapshot path the printer reports, relative to its own base URL.
/// `None` when it reports no enabled webcam, or only ones on another host.
/// A loopback URL (OctoPi's `http://127.0.0.1:8080/?action=snapshot`) maps
/// to the `/webcam/` proxy on the same host.
pub fn parse_webcam_path(kind: PrinterKind, body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    match kind {
        PrinterKind::Moonraker => v
            .pointer("/result/webcams")?
            .as_array()?
            .iter()
            .filter(|w| w.get("enabled").and_then(|e| e.as_bool()) != Some(false))
            .find_map(|w| local_snapshot_path(w.get("snapshot_url")?.as_str()?)),
        PrinterKind::OctoPrint => {
            let cam = v.get("webcam")?;
            if cam.get("webcamEnabled").and_then(|e| e.as_bool()) == Some(false) {
                return None;
            }
            local_snapshot_path(cam.get("snapshotUrl")?.as_str()?)
        }
    }
}

/// A snapshot URL as a path on the printer's own host, or `None` for any
/// other host. `webcam/?action=snapshot` is relative to the host root.
fn local_snapshot_path(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() || url.starts_with("//") {
        return None;
    }
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        if url.contains("://") {
            return None;
        }
        return Some(format!("/{}", url.trim_start_matches('/')));
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    if authority.contains('@') {
        return None;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split_once(']')?.0,
        None => authority.split(':').next().unwrap_or(""),
    };
    let loopback = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    loopback.then(|| format!("/webcam/{}", path.trim_start_matches('/')))
}

/// Parse an OctoPrint `/api/job` JSON body. OctoPrint sends `state` as text
/// and any fault in `error`; the `{text, flags}` object of `/api/printer` is
/// read too.
pub fn parse_octoprint_job(body: &str) -> Option<PrinterStatus> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let state_obj = v.get("state")?;
    let plain = state_obj.as_str();
    let flags = state_obj.get("flags");
    let text = plain
        .or_else(|| state_obj.get("text").and_then(|t| t.as_str()))
        .unwrap_or("")
        .to_string();
    let said = plain.unwrap_or("").trim().to_ascii_lowercase();
    let fault = v
        .get("error")
        .or_else(|| state_obj.get("error"))
        .and_then(|e| e.as_str())
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_string);
    // Sending a file to the SD card is no print.
    let to_sd = said.contains("send") && said.contains("to sd");
    let cancelled = said.contains("cancel");
    let printing = flags
        .and_then(|f| f.get("printing"))
        .and_then(|b| b.as_bool())
        .unwrap_or_else(|| {
            !to_sd
                && ["printing", "starting", "resuming", "finishing"]
                    .iter()
                    .any(|s| said.starts_with(s))
        });
    let paused = flags
        .and_then(|f| f.get("paused"))
        .and_then(|b| b.as_bool())
        .unwrap_or_else(|| said.starts_with("paus"));
    let error = flags
        .and_then(|f| f.get("error"))
        .and_then(|b| b.as_bool())
        .unwrap_or(false)
        || text.to_ascii_lowercase().contains("error")
        || cancelled;
    // A fault left over from before says nothing about a printer that is back.
    let fault = fault.filter(|_| error || plain.is_none());
    let operational = flags
        .and_then(|f| f.get("operational"))
        .and_then(|b| b.as_bool())
        .unwrap_or(false);

    let progress = v
        .get("progress")
        .and_then(|p| p.get("completion"))
        .and_then(|c| c.as_f64())
        .map(|c| c as f32);
    let print_time_left = v
        .get("progress")
        .and_then(|p| p.get("printTimeLeft"))
        .and_then(|t| t.as_u64());
    let filename = v
        .get("job")
        .and_then(|j| j.get("file"))
        .and_then(|f| f.get("name").or_else(|| f.get("display")))
        .and_then(|n| n.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let state = if filament_hint(&text) || fault.as_deref().is_some_and(filament_hint) {
        PrintState::Filament
    } else if error {
        PrintState::Error
    } else if paused {
        PrintState::Paused
    } else if printing {
        PrintState::Printing
    } else if progress.is_some_and(|p| (p - 100.0).abs() < 0.5)
        || text.eq_ignore_ascii_case("operational")
            && !printing
            && progress.is_some_and(|p| p > 99.0)
    {
        PrintState::Complete
    } else if operational || text.to_ascii_lowercase().contains("operational") {
        // Job just finished: completion ~100 and not printing.
        if progress.is_some_and(|p| p >= 99.5) {
            PrintState::Complete
        } else {
            PrintState::Idle
        }
    } else {
        PrintState::Idle
    };

    Some(PrinterStatus {
        name: "OctoPrint".into(),
        kind: PrinterKind::OctoPrint,
        state,
        progress_pct: progress,
        eta_secs: print_time_left,
        filename,
        message: fault.or_else(|| {
            let shown = plain.is_none() || error;
            (shown && !text.is_empty()).then_some(text)
        }),
        camera_path: None,
        cancelled,
    })
}

/// A Print Lab printer's status in alert terms. `None` while it is between
/// states: the caller keeps the last one, so a print that winds down through
/// [`JobState::Preparing`] still finishes.
pub fn fleet_status(name: &str, snap: &Snapshot) -> Option<PrinterStatus> {
    let t = &snap.telemetry;
    let message = t
        .message
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string);
    let said = message.as_deref().unwrap_or("");
    let lower = said.to_ascii_lowercase();
    // Other CFS faults name filament too, but a new spool won't fix them.
    let runout = if lower.starts_with("cfs ") {
        lower.contains("runout")
    } else {
        filament_hint(said)
    };
    let or_runout = |state| if runout { PrintState::Filament } else { state };
    let mut cancelled = false;
    let state = match t.state {
        JobState::Preparing | JobState::Unknown => return None,
        // A spool tag that can't be read doesn't stop a print.
        JobState::Error if said.contains("RFID") => return None,
        JobState::Idle => PrintState::Idle,
        JobState::Printing => PrintState::Printing,
        JobState::Paused => or_runout(PrintState::Paused),
        JobState::Complete => PrintState::Complete,
        // Klipper explains a print it ended on an error; a cancel has no words.
        JobState::Stopped if message.is_some() => or_runout(PrintState::Error),
        JobState::Stopped => {
            cancelled = true;
            PrintState::Error
        }
        JobState::Error => or_runout(PrintState::Error),
    };
    Some(PrinterStatus {
        name: name.to_string(),
        // Only Pulse cards show the kind, and fleet alerts post none.
        kind: match snap.fingerprint.bucket {
            Bucket::OctoPrint => PrinterKind::OctoPrint,
            _ => PrinterKind::Moonraker,
        },
        state,
        progress_pct: t.progress_pct,
        eta_secs: t.eta_secs.filter(|_| state != PrintState::Complete),
        filename: t.file.clone(),
        message: message.filter(|_| state != PrintState::Complete),
        camera_path: None,
        cancelled,
    })
}

/// How long a pause sent from this app explains the next paused reading.
const OWN_PAUSE_FOR: Duration = Duration::from_secs(120);
static OWN_PAUSES: Mutex<BTreeMap<IpAddr, Instant>> = Mutex::new(BTreeMap::new());

/// The person asked this app to pause the printer at `ip`.
pub(crate) fn note_own_pause(ip: IpAddr) {
    OWN_PAUSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ip, Instant::now());
}

/// Whether a pause just seen at `ip` is the one the person asked for. Answers
/// yes once per pause.
pub fn took_own_pause(ip: IpAddr) -> bool {
    OWN_PAUSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&ip)
        .is_some_and(|at| at.elapsed() < OWN_PAUSE_FOR)
}

/// Detect a user-visible alert from a previous → current state transition.
pub fn detect_alert(prev: Option<PrintState>, curr: PrintState) -> Option<AlertKind> {
    match (prev, curr) {
        // First sample while already finished/failed: no alert (missed mid-print).
        (None, _) => None,
        (Some(PrintState::Printing), PrintState::Complete) => Some(AlertKind::Finished),
        (Some(PrintState::Paused), PrintState::Complete) => Some(AlertKind::Finished),
        (Some(PrintState::Printing), PrintState::Error) => Some(AlertKind::Failed),
        (Some(PrintState::Paused), PrintState::Error) => Some(AlertKind::Failed),
        (Some(PrintState::Printing), PrintState::Paused) => Some(AlertKind::Paused),
        (Some(PrintState::Printing), PrintState::Filament)
        | (Some(PrintState::Paused), PrintState::Filament) => Some(AlertKind::Filament),
        (Some(PrintState::Filament), PrintState::Filament) => None,
        _ => None,
    }
}

pub fn controls_for(state: PrintState) -> Vec<ControlKind> {
    match state {
        PrintState::Printing => vec![ControlKind::Pause, ControlKind::Cancel],
        PrintState::Paused | PrintState::Filament => {
            vec![ControlKind::Resume, ControlKind::Cancel]
        }
        PrintState::Error => vec![ControlKind::Cancel],
        PrintState::Idle | PrintState::Complete => Vec::new(),
    }
}

/// Moonraker / OctoPrint HTTP path + method for a control (no host).
pub fn control_request(
    kind: PrinterKind,
    control: ControlKind,
) -> (&'static str, &'static str, &'static str) {
    match (kind, control) {
        (PrinterKind::Moonraker, ControlKind::Pause) => ("POST", "/printer/print/pause", ""),
        (PrinterKind::Moonraker, ControlKind::Cancel) => ("POST", "/printer/print/cancel", ""),
        (PrinterKind::Moonraker, ControlKind::Resume) => ("POST", "/printer/print/resume", ""),
        (PrinterKind::OctoPrint, ControlKind::Pause) => (
            "POST",
            "/api/job",
            r#"{"command":"pause","action":"pause"}"#,
        ),
        (PrinterKind::OctoPrint, ControlKind::Cancel) => {
            ("POST", "/api/job", r#"{"command":"cancel"}"#)
        }
        (PrinterKind::OctoPrint, ControlKind::Resume) => (
            "POST",
            "/api/job",
            r#"{"command":"pause","action":"resume"}"#,
        ),
    }
}

pub fn may_alert(
    ledger: &PrintAlertsLedger,
    printer_key: &str,
    kind: AlertKind,
    now_ms: u64,
) -> bool {
    let key = dedupe_key(printer_key, kind);
    !ledger
        .last_alert_ms
        .get(&key)
        .is_some_and(|t| now_ms.saturating_sub(*t) < ALERT_COOLDOWN_MS)
}

pub fn record_alert(
    ledger: &mut PrintAlertsLedger,
    printer_key: &str,
    kind: AlertKind,
    now_ms: u64,
) {
    ledger
        .last_alert_ms
        .insert(dedupe_key(printer_key, kind), now_ms);
}

pub fn record_state(ledger: &mut PrintAlertsLedger, printer_key: &str, state: PrintState) {
    ledger
        .last_state
        .insert(printer_key.to_string(), state.label().into());
}

pub fn last_state(ledger: &PrintAlertsLedger, printer_key: &str) -> Option<PrintState> {
    let raw = ledger.last_state.get(printer_key)?;
    match raw.as_str() {
        "idle" => Some(PrintState::Idle),
        "printing" => Some(PrintState::Printing),
        "paused" => Some(PrintState::Paused),
        "finished" => Some(PrintState::Complete),
        "failed" => Some(PrintState::Error),
        "out of filament" => Some(PrintState::Filament),
        _ => None,
    }
}

/// One poll of a printer: update ledger and optionally produce an alert.
pub fn observe(
    settings: &PrintAlertsSettings,
    ledger: &mut PrintAlertsLedger,
    printer_key: &str,
    status: &PrinterStatus,
    now_ms: u64,
) -> Option<AlertResult> {
    if !settings.enabled {
        return None;
    }
    let prev = last_state(ledger, printer_key);
    let alert = detect_alert(prev, status.state);
    record_state(ledger, printer_key, status.state);
    let kind = alert?;
    if !may_alert(ledger, printer_key, kind, now_ms) {
        return None;
    }
    record_alert(ledger, printer_key, kind, now_ms);
    Some(AlertResult {
        kind,
        printer_key: printer_key.to_string(),
        status: status.clone(),
        camera_enabled: settings.camera,
    })
}

pub fn alert_card(result: &AlertResult, now_ms: u64) -> UpdateCard {
    let name = if result.status.name.trim().is_empty() {
        "Printer"
    } else {
        result.status.name.trim()
    };
    let source = alert_source_id(&result.printer_key, result.kind);
    let progress = result.status.progress_line();
    let mut body = progress.clone();
    if let Some(msg) = result
        .status
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body = format!("{body}\n{msg}");
    }
    body.push_str("\nPause and cancel run through the agent in chat.");

    let mut card = suggestion_card(&source, &result.kind.title(name), &body, now_ms);
    let controls = controls_for(result.status.state);
    // Primary Run action: first control when any; else none.
    if let Some(c) = controls.first() {
        card.prompt = Some(c.label().into());
    }
    let meta = PrintAlertMeta {
        printer_key: result.printer_key.clone(),
        alert: result.kind.key().into(),
        printer_name: name.into(),
        controls: controls.iter().map(|c| c.key().to_string()).collect(),
        progress: Some(progress.clone()),
    };
    let mut why = format!(
        "LAN printer ({})\nState: {}\n{}",
        result.status.kind.label(),
        result.status.state.label(),
        progress
    );
    if result.camera_enabled {
        why.push_str("\nCamera snapshot: on (when the printer exposes one).");
    }
    card.why = Some(why);
    card.details = Some(format!(
        "{}\n\nControls run through the agent in chat before {product} sends pause/cancel/resume to the printer.",
        body, product = crate::brand::product_name()
    ));
    card.pulse = PulseMeta {
        category: Some("maker".into()),
        because: Some("3D printer on your LAN".into()),
        source_name: Some(name.into()),
        print_alert: Some(meta),
        ..Default::default()
    };
    card
}

/// JSON action string stored on the parked hard card.
pub fn control_action_json(printer_key: &str, control: ControlKind) -> String {
    serde_json::json!({
        "printer": printer_key,
        "control": control.key(),
    })
    .to_string()
}

pub fn parse_control_action(action: &str) -> Option<(String, ControlKind)> {
    let v: serde_json::Value = serde_json::from_str(action).ok()?;
    let printer = v.get("printer")?.as_str()?.trim().to_string();
    if printer.is_empty() {
        return None;
    }
    let control = match v.get("control")?.as_str()? {
        "pause" => ControlKind::Pause,
        "cancel" => ControlKind::Cancel,
        "resume" => ControlKind::Resume,
        _ => return None,
    };
    Some((printer, control))
}

/// mDNS service types checked read-only by "Find printers on my network".
pub const MOONRAKER_MDNS: &str = "_moonraker._tcp.local.";
pub const OCTOPRINT_MDNS: &str = "_octoprint._tcp.local.";
pub const HTTP_MDNS: &str = "_http._tcp.local.";
pub const DEFAULT_PRINTER_SCAN_WINDOW: Duration = Duration::from_secs(2);

/// One 3D printer found via read-only mDNS browsing on the local network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPrinter {
    pub name: String,
    pub kind: PrinterKind,
    pub endpoint: String,
}

/// True only for private, loopback, or IPv4 link-local addresses on this LAN.
pub fn is_lan_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// Match mDNS service types (and HTTP hints) to Moonraker or OctoPrint.
pub fn printer_kind_from_mdns(
    service_type: &str,
    instance_name: &str,
    txt: &[(&str, &str)],
) -> Option<PrinterKind> {
    let ty = service_type
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if ty.starts_with("_moonraker._tcp") {
        return Some(PrinterKind::Moonraker);
    }
    if ty.starts_with("_octoprint._tcp") {
        return Some(PrinterKind::OctoPrint);
    }
    if ty.starts_with("_http._tcp") {
        let lower_name = instance_name.to_ascii_lowercase();
        let has_hint = |needle: &str| {
            lower_name.contains(needle)
                || txt.iter().any(|(k, v)| {
                    k.to_ascii_lowercase().contains(needle)
                        || v.to_ascii_lowercase().contains(needle)
                })
        };
        if has_hint("moonraker")
            || has_hint("mainsail")
            || has_hint("fluidd")
            || has_hint("klipper")
        {
            return Some(PrinterKind::Moonraker);
        }
        if has_hint("octoprint") {
            return Some(PrinterKind::OctoPrint);
        }
    }
    None
}

fn clean_mdns_instance_label(
    instance_name: &str,
    service_type: &str,
    kind: PrinterKind,
    endpoint: &str,
) -> String {
    let trimmed = instance_name.trim().trim_end_matches('.');
    let st = service_type.trim().trim_end_matches('.');
    let without_svc = if !st.is_empty()
        && trimmed
            .to_ascii_lowercase()
            .ends_with(&format!(".{}", st.to_ascii_lowercase()))
    {
        &trimmed[..trimmed.len() - st.len() - 1]
    } else {
        trimmed
    };
    let clean = without_svc.trim();
    if clean.is_empty() {
        format!("{} @ {endpoint}", kind.label())
    } else {
        clean.to_string()
    }
}

/// Pure parser from mDNS service type, instance name, resolved IPs, port, and
/// TXT properties into a LAN-validated printer candidate.
pub fn parse_discovered_printer(
    service_type: &str,
    instance_name: &str,
    ips: &[IpAddr],
    port: u16,
    txt: &[(&str, &str)],
) -> Option<DiscoveredPrinter> {
    if port == 0 {
        return None;
    }
    let kind = printer_kind_from_mdns(service_type, instance_name, txt)?;
    let lan_ip = ips
        .iter()
        .find(|ip| ip.is_ipv4() && is_lan_ip(ip))
        .or_else(|| ips.iter().find(|ip| is_lan_ip(ip)))?;
    let endpoint = match lan_ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    };
    let name = clean_mdns_instance_label(instance_name, service_type, kind, &endpoint);
    Some(DiscoveredPrinter {
        name,
        kind,
        endpoint,
    })
}

/// Read-only mDNS browse for Moonraker and OctoPrint 3D printers on the LAN.
/// Publishes nothing; stops after `window`.
pub fn discover_lan_printers(window: Duration) -> Result<Vec<DiscoveredPrinter>, String> {
    let mdns = ServiceDaemon::new().map_err(|e| e.to_string())?;
    let rxs = [
        (
            MOONRAKER_MDNS,
            mdns.browse(MOONRAKER_MDNS).map_err(|e| e.to_string())?,
        ),
        (
            OCTOPRINT_MDNS,
            mdns.browse(OCTOPRINT_MDNS).map_err(|e| e.to_string())?,
        ),
        (
            HTTP_MDNS,
            mdns.browse(HTTP_MDNS).map_err(|e| e.to_string())?,
        ),
    ];

    let mut found: Vec<DiscoveredPrinter> = Vec::new();
    let deadline = Instant::now() + window;
    while Instant::now() < deadline {
        let mut progressed = false;
        for (svc, rx) in &rxs {
            while let Ok(event) = rx.try_recv() {
                progressed = true;
                if let ServiceEvent::ServiceResolved(info) = event {
                    let instance = instance_name_unescaped(info.get_fullname());
                    let ips: Vec<IpAddr> = info
                        .get_addresses_v4()
                        .into_iter()
                        .map(IpAddr::V4)
                        .collect();
                    let pairs: Vec<(String, String)> = info
                        .get_properties()
                        .iter()
                        .map(|p| (p.key().to_string(), p.val_str().to_string()))
                        .collect();
                    let txt_refs: Vec<(&str, &str)> = pairs
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    if let Some(p) =
                        parse_discovered_printer(svc, &instance, &ips, info.get_port(), &txt_refs)
                    {
                        if !found.iter().any(|existing| existing.endpoint == p.endpoint) {
                            found.push(p);
                        }
                    }
                }
            }
        }
        if !progressed {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    for (svc, _) in rxs {
        let _ = mdns.stop_browse(svc);
    }
    let _ = mdns.shutdown();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOONRAKER_PRINTING: &str = r#"{
      "result": {
        "status": {
          "print_stats": {
            "state": "printing",
            "filename": "bracket.gcode",
            "print_duration": 600.0,
            "total_duration": 3600.0,
            "message": ""
          },
          "display_status": { "progress": 0.42 }
        }
      }
    }"#;

    const MOONRAKER_COMPLETE: &str = r#"{
      "result": {
        "status": {
          "print_stats": {
            "state": "complete",
            "filename": "bracket.gcode",
            "print_duration": 3500.0,
            "total_duration": 3500.0,
            "message": ""
          },
          "display_status": { "progress": 1.0 }
        }
      }
    }"#;

    const MOONRAKER_ERROR: &str = r#"{
      "result": {
        "status": {
          "print_stats": {
            "state": "error",
            "filename": "bracket.gcode",
            "message": "Move exceeds maximum extrusion"
          },
          "display_status": { "progress": 0.55 }
        }
      }
    }"#;

    const MOONRAKER_PAUSED: &str = r#"{
      "result": {
        "status": {
          "print_stats": {
            "state": "paused",
            "filename": "bracket.gcode",
            "message": ""
          },
          "display_status": { "progress": 0.60 }
        }
      }
    }"#;

    const MOONRAKER_FILAMENT: &str = r#"{
      "result": {
        "status": {
          "print_stats": {
            "state": "paused",
            "filename": "bracket.gcode",
            "message": "Filament runout detected"
          },
          "display_status": { "progress": 0.33 }
        }
      }
    }"#;

    const OCTO_PRINTING: &str = r#"{
      "job": { "file": { "name": "benchy.gcode" } },
      "progress": { "completion": 25.5, "printTimeLeft": 4200 },
      "state": {
        "text": "Printing",
        "flags": { "operational": true, "printing": true, "paused": false, "error": false }
      }
    }"#;

    const OCTO_FAILED: &str = r#"{
      "job": { "file": { "name": "benchy.gcode" } },
      "progress": { "completion": 40.0, "printTimeLeft": null },
      "state": {
        "text": "Error",
        "flags": { "operational": false, "printing": false, "paused": false, "error": true }
      }
    }"#;

    fn octo_job(state: &str, done: f64, error: Option<&str>) -> PrinterStatus {
        let body = serde_json::json!({
            "job": {"file": {"name": "cube.gcode", "path": "cube.gcode"}},
            "progress": {"completion": done, "printTime": 600, "printTimeLeft": 300},
            "state": state,
            "error": error,
        });
        parse_octoprint_job(&body.to_string()).expect("parse")
    }

    #[test]
    fn real_octoprint_job_bodies_raise_one_finished_alert() {
        let on = PrintAlertsSettings {
            enabled: true,
            camera: false,
        };
        let mut ledger = PrintAlertsLedger::default();
        let mut seen = Vec::new();
        for (i, (state, done)) in [
            ("Printing", 40.0),
            ("Finishing", 99.8),
            ("Operational", 100.0),
            ("Operational", 100.0),
        ]
        .into_iter()
        .enumerate()
        {
            let status = octo_job(state, done, None);
            seen.extend(observe(
                &on,
                &mut ledger,
                "octo",
                &status,
                1_000_000 + i as u64,
            ));
        }
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].kind, AlertKind::Finished);
        assert_eq!(seen[0].status.filename.as_deref(), Some("cube.gcode"));
        assert_eq!(seen[0].status.message, None);
    }

    #[test]
    fn real_octoprint_states_and_errors_are_read() {
        for (state, want) in [
            ("Printing", PrintState::Printing),
            ("Printing from SD", PrintState::Printing),
            ("Starting", PrintState::Printing),
            ("Starting print from SD", PrintState::Printing),
            ("Resuming", PrintState::Printing),
            ("Pausing", PrintState::Paused),
            ("Paused", PrintState::Paused),
            ("Operational", PrintState::Idle),
            ("Offline", PrintState::Idle),
            ("Sending file to SD", PrintState::Idle),
            ("Starting to send file to SD", PrintState::Idle),
        ] {
            assert_eq!(octo_job(state, 30.0, None).state, want, "{state}");
        }
        let failed = octo_job("Offline after error", 30.0, Some("Thermal runaway"));
        assert_eq!(failed.state, PrintState::Error);
        assert_eq!(failed.message.as_deref(), Some("Thermal runaway"));
        assert!(!failed.cancelled);
        assert_eq!(
            octo_job("Error: Thermal Runaway", 30.0, None).state,
            PrintState::Error
        );
        assert_eq!(
            octo_job("Error", 30.0, Some("Filament runout")).state,
            PrintState::Filament
        );
        let cancelled = octo_job("Cancelling", 30.0, None);
        assert_eq!(cancelled.state, PrintState::Error);
        assert!(cancelled.cancelled);
    }

    fn fleet_read(state: JobState, message: Option<&str>) -> Option<PrinterStatus> {
        let mut telemetry = crate::creality::Telemetry::new(state);
        telemetry.message = message.map(str::to_string);
        telemetry.eta_secs = Some(90);
        let snap = Snapshot {
            fingerprint: crate::creality::Fingerprint {
                bucket: Bucket::CrealityOs,
                creality_ws: true,
                mac: None,
                model: None,
            },
            telemetry,
            cfs: None,
        };
        fleet_status("Shop", &snap)
    }

    #[test]
    fn fleet_states_read_as_alert_states() {
        let read = |state, message| fleet_read(state, message).map(|s| (s.state, s.cancelled));
        assert_eq!(read(JobState::Preparing, None), None);
        assert_eq!(read(JobState::Unknown, None), None);
        assert_eq!(read(JobState::Idle, None), Some((PrintState::Idle, false)));
        assert_eq!(
            read(JobState::Printing, None),
            Some((PrintState::Printing, false))
        );
        assert_eq!(
            read(JobState::Paused, None),
            Some((PrintState::Paused, false))
        );
        assert_eq!(
            read(JobState::Complete, None),
            Some((PrintState::Complete, false))
        );
        assert_eq!(
            read(JobState::Stopped, None),
            Some((PrintState::Error, true))
        );
        assert_eq!(
            read(JobState::Error, Some("printer fault: errcode 500")),
            Some((PrintState::Error, false))
        );
        assert_eq!(
            read(
                JobState::Error,
                Some("CFS filament runout or feed blocked (key 2836)")
            ),
            Some((PrintState::Filament, false))
        );
        assert_eq!(
            read(
                JobState::Error,
                Some("CFS filament cutter fault (key 2835)")
            ),
            Some((PrintState::Error, false))
        );
        assert_eq!(
            read(JobState::Error, Some("CFS RFID tag read error (key 2860)")),
            None
        );
        assert_eq!(fleet_read(JobState::Complete, None).unwrap().eta_secs, None);
        assert_eq!(
            fleet_read(JobState::Paused, None).unwrap().eta_secs,
            Some(90)
        );
    }

    #[test]
    fn moonraker_printing_progress_and_eta() {
        let s = parse_moonraker_status(MOONRAKER_PRINTING).expect("parse");
        assert_eq!(s.state, PrintState::Printing);
        assert_eq!(s.filename.as_deref(), Some("bracket.gcode"));
        assert!((s.progress_pct.unwrap() - 42.0).abs() < 0.1);
        assert!(s.progress_line().contains("42%"));
        assert!(s.progress_line().contains("bracket.gcode"));
    }

    #[test]
    fn moonraker_complete_failed_paused_filament() {
        assert_eq!(
            parse_moonraker_status(MOONRAKER_COMPLETE).unwrap().state,
            PrintState::Complete
        );
        assert_eq!(
            parse_moonraker_status(MOONRAKER_ERROR).unwrap().state,
            PrintState::Error
        );
        assert_eq!(
            parse_moonraker_status(MOONRAKER_PAUSED).unwrap().state,
            PrintState::Paused
        );
        assert_eq!(
            parse_moonraker_status(MOONRAKER_FILAMENT).unwrap().state,
            PrintState::Filament
        );
    }

    #[test]
    fn moonraker_marks_a_cancelled_print_apart_from_an_error() {
        let stats = |state: &str| {
            format!(r#"{{"result":{{"status":{{"print_stats":{{"state":"{state}"}}}}}}}}"#)
        };
        let cancelled = parse_moonraker_status(&stats("cancelled")).unwrap();
        assert_eq!(cancelled.state, PrintState::Error);
        assert!(cancelled.cancelled);
        assert!(
            parse_moonraker_status(&stats("canceled"))
                .unwrap()
                .cancelled
        );
        let error = parse_moonraker_status(MOONRAKER_ERROR).unwrap();
        assert_eq!(error.state, PrintState::Error);
        assert!(!error.cancelled);
        assert!(
            !parse_moonraker_status(MOONRAKER_PRINTING)
                .unwrap()
                .cancelled
        );
    }

    #[test]
    fn webcam_path_only_when_the_printer_reports_one() {
        assert_eq!(
            parse_moonraker_status(MOONRAKER_PRINTING)
                .unwrap()
                .camera_path,
            None
        );
        assert_eq!(
            parse_octoprint_job(OCTO_PRINTING).unwrap().camera_path,
            None
        );
        let mr = r#"{"result":{"webcams":[
            {"name":"off","enabled":false,"snapshot_url":"/off/?action=snapshot"},
            {"name":"cam","enabled":true,"snapshot_url":"/webcam/?action=snapshot"}]}}"#;
        assert_eq!(
            parse_webcam_path(PrinterKind::Moonraker, mr).as_deref(),
            Some("/webcam/?action=snapshot")
        );
        assert_eq!(
            parse_webcam_path(PrinterKind::Moonraker, r#"{"result":{"webcams":[]}}"#),
            None
        );
        let octo = r#"{"webcam":{"webcamEnabled":true,"snapshotUrl":"http://127.0.0.1:8080/?action=snapshot"}}"#;
        assert_eq!(
            parse_webcam_path(PrinterKind::OctoPrint, octo).as_deref(),
            Some("/webcam/?action=snapshot")
        );
        let off = r#"{"webcam":{"webcamEnabled":false,"snapshotUrl":"/webcam/?action=snapshot"}}"#;
        assert_eq!(parse_webcam_path(PrinterKind::OctoPrint, off), None);
        let elsewhere = r#"{"webcam":{"snapshotUrl":"http://203.0.113.9/snap.jpg"}}"#;
        assert_eq!(parse_webcam_path(PrinterKind::OctoPrint, elsewhere), None);
        let scheme_relative = r#"{"webcam":{"snapshotUrl":"//203.0.113.9/snap.jpg"}}"#;
        assert_eq!(
            parse_webcam_path(PrinterKind::OctoPrint, scheme_relative),
            None
        );
        let remote_first = r#"{"result":{"webcams":[
            {"name":"remote","enabled":true,"snapshot_url":"http://203.0.113.9/snap.jpg"},
            {"name":"local","enabled":true,"snapshot_url":"webcam2/?action=snapshot"}]}}"#;
        assert_eq!(
            parse_webcam_path(PrinterKind::Moonraker, remote_first).as_deref(),
            Some("/webcam2/?action=snapshot")
        );
        let v6 = r#"{"webcam":{"snapshotUrl":"http://[::1]:8080/snap.jpg"}}"#;
        assert_eq!(
            parse_webcam_path(PrinterKind::OctoPrint, v6).as_deref(),
            Some("/webcam/snap.jpg")
        );
        let user_info = r#"{"webcam":{"snapshotUrl":"http://127.0.0.1@203.0.113.9/snap.jpg"}}"#;
        assert_eq!(parse_webcam_path(PrinterKind::OctoPrint, user_info), None);
        let other_scheme = r#"{"webcam":{"snapshotUrl":"ftp://127.0.0.1/snap.jpg"}}"#;
        assert_eq!(
            parse_webcam_path(PrinterKind::OctoPrint, other_scheme),
            None
        );
        assert_eq!(
            webcam_query_path(PrinterKind::Moonraker),
            "/server/webcams/list"
        );
        assert_eq!(webcam_query_path(PrinterKind::OctoPrint), "/api/settings");
    }

    #[test]
    fn octoprint_job_parse() {
        let s = parse_octoprint_job(OCTO_PRINTING).expect("parse");
        assert_eq!(s.state, PrintState::Printing);
        assert!((s.progress_pct.unwrap() - 25.5).abs() < 0.01);
        assert_eq!(s.eta_secs, Some(4200));
        assert_eq!(
            parse_octoprint_job(OCTO_FAILED).unwrap().state,
            PrintState::Error
        );
    }

    #[test]
    fn mock_responses_produce_correct_alerts() {
        let mut settings = PrintAlertsSettings {
            enabled: true,
            camera: false,
        };
        let mut ledger = PrintAlertsLedger::default();
        let printing = parse_moonraker_status(MOONRAKER_PRINTING).unwrap();
        assert!(observe(&settings, &mut ledger, "k1", &printing, 1_000).is_none());

        let done = parse_moonraker_status(MOONRAKER_COMPLETE).unwrap();
        let alert = observe(&settings, &mut ledger, "k1", &done, 2_000).expect("finished");
        assert_eq!(alert.kind, AlertKind::Finished);
        let card = alert_card(&alert, 2_000);
        assert!(is_print_alert_card(&card));
        assert!(card.title.contains("finished"));
        assert!(card.body.as_deref().unwrap().contains("100%"));

        // Cooldown: same finish again is suppressed.
        ledger.last_state.insert("k1".into(), "printing".into());
        assert!(observe(&settings, &mut ledger, "k1", &done, 2_500).is_none());

        // Fail path
        let mut ledger2 = PrintAlertsLedger::default();
        let _ = observe(&settings, &mut ledger2, "op", &printing, 1);
        let failed = parse_moonraker_status(MOONRAKER_ERROR).unwrap();
        let fail = observe(&settings, &mut ledger2, "op", &failed, 2).expect("fail");
        assert_eq!(fail.kind, AlertKind::Failed);

        // Pause + filament
        let mut ledger3 = PrintAlertsLedger::default();
        let _ = observe(&settings, &mut ledger3, "p", &printing, 1);
        let paused = parse_moonraker_status(MOONRAKER_PAUSED).unwrap();
        assert_eq!(
            observe(&settings, &mut ledger3, "p", &paused, 2)
                .unwrap()
                .kind,
            AlertKind::Paused
        );
        let mut ledger4 = PrintAlertsLedger::default();
        let _ = observe(&settings, &mut ledger4, "f", &printing, 1);
        let fil = parse_moonraker_status(MOONRAKER_FILAMENT).unwrap();
        assert_eq!(
            observe(&settings, &mut ledger4, "f", &fil, 2).unwrap().kind,
            AlertKind::Filament
        );

        // Disabled: never alerts
        settings.enabled = false;
        let mut ledger5 = PrintAlertsLedger::default();
        let _ = observe(&settings, &mut ledger5, "x", &printing, 1);
        assert!(observe(&settings, &mut ledger5, "x", &done, 2).is_none());

        // OctoPrint fail
        let mut ledger6 = PrintAlertsLedger::default();
        let op = parse_octoprint_job(OCTO_PRINTING).unwrap();
        let _ = observe(
            &PrintAlertsSettings {
                enabled: true,
                camera: true,
            },
            &mut ledger6,
            "octo",
            &op,
            1,
        );
        let bad = parse_octoprint_job(OCTO_FAILED).unwrap();
        let a = observe(
            &PrintAlertsSettings {
                enabled: true,
                camera: true,
            },
            &mut ledger6,
            "octo",
            &bad,
            2,
        )
        .expect("octo fail");
        assert_eq!(a.kind, AlertKind::Failed);
        assert!(a.camera_enabled);
    }

    #[test]
    fn controls_always_require_approval() {
        for c in [ControlKind::Pause, ControlKind::Cancel, ControlKind::Resume] {
            assert!(c.requires_approval(), "{c:?}");
        }
        let printing = controls_for(PrintState::Printing);
        assert_eq!(printing, vec![ControlKind::Pause, ControlKind::Cancel]);
        let (method, path, _) = control_request(PrinterKind::Moonraker, ControlKind::Cancel);
        assert_eq!(method, "POST");
        assert!(path.contains("cancel"));
        let (m2, p2, body) = control_request(PrinterKind::OctoPrint, ControlKind::Pause);
        assert_eq!(m2, "POST");
        assert_eq!(p2, "/api/job");
        assert!(body.contains("pause"));

        let json = control_action_json("k1", ControlKind::Cancel);
        let (key, ctrl) = parse_control_action(&json).unwrap();
        assert_eq!(key, "k1");
        assert_eq!(ctrl, ControlKind::Cancel);
        assert!(parse_control_action(r#"{"printer":"","control":"pause"}"#).is_none());
    }

    #[test]
    fn identify_api_from_fixture_bodies() {
        assert_eq!(
            identify_api("/printer/objects/query", MOONRAKER_PRINTING),
            Some(PrinterKind::Moonraker)
        );
        assert_eq!(
            identify_api("/api/job", OCTO_PRINTING),
            Some(PrinterKind::OctoPrint)
        );
        assert_eq!(identify_api("/health", "ok"), None);
    }

    #[test]
    fn settings_default_omits_and_first_sample_skips_alert() {
        assert!(PrintAlertsSettings::default().is_default());
        assert!(detect_alert(None, PrintState::Complete).is_none());
        assert_eq!(
            detect_alert(Some(PrintState::Printing), PrintState::Complete),
            Some(AlertKind::Finished)
        );
    }

    #[test]
    fn mdns_printer_service_type_parser_extracts_host_port_and_filters_non_lan() {
        let voron = parse_discovered_printer(
            "_moonraker._tcp.local.",
            "Voron 2.4._moonraker._tcp.local.",
            &["192.168.1.50".parse().unwrap()],
            7125,
            &[],
        )
        .unwrap();
        assert_eq!(
            voron,
            DiscoveredPrinter {
                name: "Voron 2.4".into(),
                kind: PrinterKind::Moonraker,
                endpoint: "192.168.1.50:7125".into(),
            }
        );

        let prusa = parse_discovered_printer(
            "_octoprint._tcp.local.",
            "Prusa MK4._octoprint._tcp.local.",
            &["10.0.0.22".parse().unwrap()],
            5000,
            &[],
        )
        .unwrap();
        assert_eq!(
            prusa,
            DiscoveredPrinter {
                name: "Prusa MK4".into(),
                kind: PrinterKind::OctoPrint,
                endpoint: "10.0.0.22:5000".into(),
            }
        );

        let http_mainsail = parse_discovered_printer(
            "_http._tcp.local.",
            "MainsailOS on ender3",
            &["172.16.4.9".parse().unwrap()],
            80,
            &[("path", "/")],
        )
        .unwrap();
        assert_eq!(http_mainsail.kind, PrinterKind::Moonraker);
        assert_eq!(http_mainsail.endpoint, "172.16.4.9:80");

        // Unrelated HTTP service and non-LAN public IP are rejected.
        assert!(parse_discovered_printer(
            "_http._tcp.local.",
            "Home Router Admin",
            &["192.168.1.1".parse().unwrap()],
            80,
            &[],
        )
        .is_none());
        assert!(parse_discovered_printer(
            "_moonraker._tcp.local.",
            "Public Printer",
            &["8.8.8.8".parse().unwrap()],
            7125,
            &[],
        )
        .is_none());
    }
}
