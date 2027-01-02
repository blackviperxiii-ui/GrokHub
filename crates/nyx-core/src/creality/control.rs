//! Commands to a printer. This is the only file that sends one.
//!
//! Every command takes a permit by value. A permit is made from a tap
//! ([`UserTap`]) on a card that named the command, holds the printer the card
//! was about, and is gone once used, so nothing here can run twice on one
//! tap. The printer is probed and read again right before each command, and
//! the command is refused when the printer is another one, or is doing
//! something else, than the card said.
//!
//! Nothing is retried. A command whose answer never came is
//! [`ControlError::Unknown`]: it may have run.

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

use super::preflight::{find_file, Plan, Receipt};
use super::router::{Bucket, Fingerprint};
use super::telemetry::{JobState, Limits, Snapshot, Telemetry};
use super::{cfs, halot, http, marlin, moonraker, snapshot, stock, Link, Slot, SlotRef, Target};

/// How long a card may wait for its tap. Past it the printer may no longer be
/// as the card described it.
pub const TAP_TTL: Duration = Duration::from_secs(300);
/// Highest targets when the printer names no limits of its own: nozzle, bed,
/// chamber.
const HOTTEST: (f32, f32, f32) = (350.0, 120.0, 80.0);
const MAX_JOG_MM: f32 = 50.0;
const MAX_GCODE_LINES: usize = 20;
/// A USB printer answers a homing line only once it has homed.
const MARLIN_WAIT: Duration = Duration::from_secs(120);

/// Why a command did not go through, by whether it may have run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    /// Nothing reached the printer.
    NotSent(String),
    /// Turned down, here or by the printer. It did not run.
    Refused(String),
    /// It left here and no answer came. It may have run.
    Unknown(String),
}

impl ControlError {
    pub(super) fn not_sent(why: impl Into<String>) -> Self {
        Self::NotSent(why.into())
    }
    pub(super) fn refused(why: impl Into<String>) -> Self {
        Self::Refused(why.into())
    }
    pub(super) fn unknown(why: impl Into<String>) -> Self {
        Self::Unknown(why.into())
    }
    pub(super) fn why(&self) -> &str {
        let (Self::NotSent(why) | Self::Refused(why) | Self::Unknown(why)) = self;
        why
    }
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSent(why) => write!(f, "Nothing was sent to the printer: {why}"),
            Self::Refused(why) => write!(f, "It did not run: {why}"),
            Self::Unknown(why) => write!(
                f,
                "It may have run, so look at the printer before doing anything else: {why}"
            ),
        }
    }
}

/// A person's tap on a card that named one command for one printer.
///
/// Only the code that shows the card makes one. It is not `Clone`: one tap
/// makes one permit.
#[derive(Debug)]
pub struct UserTap {
    shown: Instant,
}

impl UserTap {
    /// The tap on a card that was put up at `shown`.
    pub fn on_card(shown: Instant) -> Self {
        Self { shown }
    }

    fn check(&self) -> Result<(), ControlError> {
        if self.shown.elapsed() > TAP_TTL {
            return Err(ControlError::refused(
                "the approval is too old. Ask again with the printer as it is now",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Axes {
    All,
    Xy,
    Z,
}

/// Safe bounds for print speed and flow multipliers (percent).
pub const SPEED_MIN: u16 = 10;
pub const SPEED_MAX: u16 = 200;
pub const FLOW_MIN: u16 = 10;
pub const FLOW_MAX: u16 = 200;

/// Controllable enclosure/cooling fan channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fan {
    Part,
    Aux,
    Case,
}

impl Fan {
    pub fn label(self) -> &'static str {
        match self {
            Self::Part => "part",
            Self::Aux => "auxiliary",
            Self::Case => "chamber",
        }
    }
}

/// Convert a 0–100% fan duty cycle into a 0–255 PWM byte, rounded to nearest.
pub fn fan_percent_to_pwm(percent: u8) -> u8 {
    let p = u16::from(percent.min(100));
    ((p * 255 + 50) / 100) as u8
}

/// Stock Creality OS `:9999` `gcodeCmd` for setting a fan's percentage.
/// Part/model = `P0`, case/chamber = `P1`, auxiliary = `P2`.
pub fn stock_fan_gcode(fan: Fan, percent: u8) -> String {
    let idx = match fan {
        Fan::Part => 0,
        Fan::Case => 1,
        Fan::Aux => 2,
    };
    format!("M106 P{idx} S{}", fan_percent_to_pwm(percent))
}

/// Compare fan readback against requested percent, allowing 1% rounding slack
/// for 0–255 PWM conversion while requiring exact 0 for off.
pub fn fan_percent_matches(actual: u8, expected: u8) -> bool {
    if expected == 0 {
        actual == 0
    } else {
        actual.abs_diff(expected) <= 1
    }
}

/// A command that is not the start of a print.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Action {
    Pause,
    Resume,
    Cancel,
    /// Heater targets in °C; 0 turns one off, `None` leaves it.
    Temps {
        nozzle: Option<f32>,
        bed: Option<f32>,
        chamber: Option<f32>,
    },
    Home(Axes),
    /// Move from where the head is, in millimeters.
    Jog {
        x: f32,
        y: f32,
        z: f32,
    },
    /// Raw G-code, one command a line.
    Gcode(String),
    /// The Creality printer's light (`lightSw`).
    Light(bool),
    /// Fan duty cycle (0–100%, or 0/100 on toggle-only printers).
    Fan {
        fan: Fan,
        percent: u8,
    },
    /// Print speed multiplier in percent (`M220 S<pct>`).
    Speed {
        percent: u16,
    },
    /// Extrusion flow multiplier in percent (`M221 S<pct>`).
    Flow {
        percent: u16,
    },
    /// Skip one named object of the current print, through Moonraker.
    ExcludeObject(String),
}

/// Leave to run one [`Action`] once.
#[derive(Debug)]
pub struct ActionPermit {
    target: Target,
    seen: Snapshot,
    action: Action,
    tap: UserTap,
    /// A card on the Printers tab also requires the printer state it showed.
    desktop: bool,
}

impl ActionPermit {
    /// `seen` is the printer and the job the card showed.
    pub fn new(
        target: Target,
        seen: Snapshot,
        action: Action,
        tap: UserTap,
    ) -> Result<Self, ControlError> {
        tap.check()?;
        Ok(Self {
            target,
            seen,
            action,
            tap,
            desktop: false,
        })
    }
}

/// Leave to start one print once.
#[derive(Debug)]
pub struct StartPermit {
    receipt: Receipt,
    tap: UserTap,
}

impl StartPermit {
    /// The card must have come after the checks it lists.
    pub fn new(receipt: Receipt, tap: UserTap) -> Result<Self, ControlError> {
        let permit = Self { receipt, tap };
        permit.check()?;
        Ok(permit)
    }

    fn check(&self) -> Result<(), ControlError> {
        self.tap.check()?;
        if self.receipt.expired() || self.tap.shown < self.receipt.issued {
            return Err(ControlError::refused(
                "the checks are out of date. Run them again",
            ));
        }
        Ok(())
    }
}

/// The waits around a start and its watch. Tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// Between `colorMatch` and `multiColorPrint`: the printer needs it to
    /// take the match in.
    pub match_to_start: Duration,
    /// How long to look for a sign that a command took.
    pub confirm: Duration,
    /// Between looks while a print runs.
    pub poll: Duration,
    /// How long the printer may take to begin, or be silent, before the
    /// watch ends.
    pub quiet: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            match_to_start: Duration::from_millis(1500),
            confirm: Duration::from_secs(10),
            poll: Duration::from_secs(10),
            quiet: Duration::from_secs(120),
        }
    }
}

/// What came of a command that was sent and not refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Sent {
    /// The printer was seen doing it. When false, look at the printer; never
    /// send it again to find out.
    pub confirmed: bool,
}

/// Read the printer again and make sure it is the one the card named.
fn recheck(target: &Target, seen: &Fingerprint) -> Result<Snapshot, ControlError> {
    let now = snapshot(target).map_err(ControlError::not_sent)?;
    if !seen.same_printer(&now.fingerprint) {
        return Err(ControlError::refused(
            "the printer that answered is not the one that was approved",
        ));
    }
    Ok(now)
}

/// What was approved for one print never reaches another.
fn same_job(seen: &Telemetry, now: &Telemetry) -> Result<(), ControlError> {
    if !seen.same_job(now) {
        return Err(ControlError::refused(
            "another print started since the card was up",
        ));
    }
    Ok(())
}

/// The person pressed Stop after the tap and before the command went out.
fn halted(stop: &dyn Fn() -> bool) -> Result<(), ControlError> {
    if stop() {
        return Err(ControlError::not_sent("it was stopped first"));
    }
    Ok(())
}

/// Run one approved action, once. `stop` calls it off up to the moment it is
/// sent.
pub fn act(
    permit: ActionPermit,
    pace: Pace,
    stop: &dyn Fn() -> bool,
) -> Result<Sent, ControlError> {
    let ActionPermit {
        target,
        seen,
        action,
        tap,
        desktop,
    } = permit;
    tap.check()?;
    let now = recheck(&target, &seen.fingerprint)?;
    same_job(&seen.telemetry, &now.telemetry)?;
    if desktop {
        desktop_unchanged(&action, &seen.telemetry, &now.telemetry)?;
    }
    allowed(&action, &now)?;
    halted(stop)?;
    if desktop {
        tap.check()?;
    }
    let key = target.key.as_deref();
    if let Action::ExcludeObject(name) = &action {
        let Link::Lan { ip, ports } = &target.link else {
            return Err(ControlError::refused(
                "objects are excluded through Moonraker",
            ));
        };
        let path = moonraker::exclude_object_path(name)?;
        let mr = moonraker::status(*ip, ports.moonraker, key)
            .ok_or_else(|| ControlError::not_sent("Moonraker didn't report the print"))?;
        same_job(&seen.telemetry, &mr)?;
        if mr.file != seen.telemetry.file {
            return Err(ControlError::refused(
                "Moonraker reports a different print. Check the printer and ask again",
            ));
        }
        let fresh = Snapshot {
            fingerprint: now.fingerprint.clone(),
            telemetry: mr,
            cfs: None,
        };
        allowed(&action, &fresh)?;
        halted(stop)?;
        tap.check()?;
        http::post(*ip, ports.moonraker, &path, key, None)?;
        // Read back once; never send the exclusion again to find out.
        let confirmed = moonraker::status(*ip, ports.moonraker, key).is_some_and(|t| {
            t.file == seen.telemetry.file
                && t.exclude_object.is_some_and(|objects| {
                    objects
                        .excluded
                        .iter()
                        .any(|excluded| excluded.to_uppercase() == name.to_uppercase())
                })
        });
        return Ok(Sent { confirmed });
    }
    // A failed move must not leave the printer reading later moves as
    // relative ones.
    let jog = matches!(action, Action::Jog { .. });
    let (ip, ports) = match &target.link {
        Link::Usb { path } => {
            let lines = action.gcode();
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            let ran = marlin::run(path, &lines, MARLIN_WAIT, stop);
            let after: &[&str] = match action {
                Action::Jog { .. } => &["G90"],
                // The heaters go off even when the stop was not confirmed.
                Action::Cancel => &["M104 S0", "M140 S0"],
                _ => &[],
            };
            if ran.is_err() && !after.is_empty() {
                let _ = marlin::run(path, after, MARLIN_WAIT, &|| false);
            }
            return ran.map(|()| Sent { confirmed: true });
        }
        Link::Lan { ip, ports } => (*ip, *ports),
    };
    if matches!(action, Action::Pause) {
        crate::print_alerts::note_own_pause(ip);
    }
    if now.fingerprint.creality_ws {
        let mut ws = stock::Session::open(ip, ports.stock).map_err(ControlError::not_sent)?;
        same_job(&seen.telemetry, &ws.telemetry())?;
        let mut latest = ws.telemetry();
        latest.merge_moonraker(now.telemetry.clone());
        if desktop {
            desktop_unchanged(&action, &seen.telemetry, &latest)?;
            let fresh = Snapshot {
                fingerprint: now.fingerprint.clone(),
                telemetry: latest.clone(),
                cfs: None,
            };
            allowed(&action, &fresh)?;
            tap.check()?;
        }
        let fan_percent = latest.capabilities.fan_percent;
        halted(stop)?;
        let mut sent = act_stock(&mut ws, &action, fan_percent, pace);
        if let Ok(ref mut outcome) = sent {
            if !outcome.confirmed
                && now.fingerprint.bucket == Bucket::Moonraker
                && matches!(
                    action,
                    Action::Fan { .. } | Action::Speed { .. } | Action::Flow { .. }
                )
            {
                outcome.confirmed = moonraker::status(ip, ports.moonraker, key)
                    .is_some_and(|t| telemetry_confirms(&action, &t, fan_percent));
            }
        }
        if jog && sent.is_err() {
            if let Ok(mut ws) = stock::Session::open(ip, ports.stock) {
                let _ = ws.set(json!({"gcodeCmd": "G90"}));
            }
        }
        return sent;
    }
    let sent = match now.fingerprint.bucket {
        Bucket::Halot => halot::command(
            ip,
            ports.halot,
            key,
            if action == Action::Pause {
                "PRINT_PAUSE"
            } else {
                "PRINT_STOP"
            },
        ),
        Bucket::Moonraker => {
            let path = match &action {
                Action::Pause => "/printer/print/pause".to_string(),
                Action::Resume => "/printer/print/resume".to_string(),
                Action::Cancel => "/printer/print/cancel".to_string(),
                Action::Temps {
                    nozzle,
                    bed,
                    chamber: Some(chamber),
                } if desktop => {
                    let mut lines = Action::Temps {
                        nozzle: *nozzle,
                        bed: *bed,
                        chamber: None,
                    }
                    .gcode();
                    lines.push(format!(
                        "SET_HEATER_TEMPERATURE HEATER=chamber_heater TARGET={chamber:.0}"
                    ));
                    format!(
                        "/printer/gcode/script?script={}",
                        http::encode(&lines.join("\n"))
                    )
                }
                Action::Fan { fan, percent } => format!(
                    "/printer/gcode/script?script={}",
                    http::encode(&moonraker::fan_gcode(
                        ip,
                        ports.moonraker,
                        key,
                        *fan,
                        *percent
                    ))
                ),
                _ => format!(
                    "/printer/gcode/script?script={}",
                    http::encode(&action.gcode().join("\n"))
                ),
            };
            let sent = http::post(ip, ports.moonraker, &path, key, None);
            if jog && sent.is_err() {
                let back = "/printer/gcode/script?script=G90";
                let _ = http::post(ip, ports.moonraker, back, key, None);
            }
            if sent.is_ok()
                && matches!(
                    action,
                    Action::Fan { .. } | Action::Speed { .. } | Action::Flow { .. }
                )
            {
                let confirmed = moonraker::status(ip, ports.moonraker, key)
                    .is_some_and(|t| telemetry_confirms(&action, &t, true));
                return Ok(Sent { confirmed });
            }
            sent
        }
        Bucket::OctoPrint => {
            let (path, body) = match action {
                Action::Pause => ("/api/job", json!({"command": "pause", "action": "pause"})),
                Action::Resume => ("/api/job", json!({"command": "pause", "action": "resume"})),
                Action::Cancel => ("/api/job", json!({"command": "cancel"})),
                _ => ("/api/printer/command", json!({"commands": action.gcode()})),
            };
            http::post(ip, ports.octoprint, path, key, Some(&body))
        }
        Bucket::CrealityOs | Bucket::Marlin => {
            Err(ControlError::not_sent("the printer stopped answering"))
        }
    };
    // OctoPrint answers once it has queued a command, not once it ran.
    let confirmed = now.fingerprint.bucket != Bucket::OctoPrint;
    sent.map(|()| Sent { confirmed })
}

/// Whether `action` makes sense on the printer as `now` shows it. [`act`]
/// asks this again on its own fresh read.
pub fn allowed(action: &Action, now: &Snapshot) -> Result<(), ControlError> {
    let state = now.telemetry.state;
    let bucket = now.fingerprint.bucket;
    let no = |why: String| Err(ControlError::refused(why));
    if bucket == Bucket::Halot && !matches!(action, Action::Pause | Action::Cancel) {
        return no("a Halot printer takes only pause and stop from here".into());
    }
    let fits = match action {
        // A Halot's pause also resumes, so it goes only to a running print.
        Action::Pause if bucket == Bucket::Halot => state == JobState::Printing,
        Action::Pause => matches!(state, JobState::Printing | JobState::Preparing),
        // Marlin does not say whether a print is paused, and there the same
        // command starts whatever file was last picked.
        Action::Resume if bucket == Bucket::Marlin => {
            return no("resume it at the printer".into());
        }
        Action::Resume => state == JobState::Paused,
        // Stopping must stay open when the printer is in trouble.
        Action::Cancel => !state.ready(),
        Action::Temps {
            nozzle,
            bed,
            chamber,
        } => {
            temps_fit([*nozzle, *bed, *chamber], now.telemetry.limits)?;
            let cooling = [nozzle, bed, chamber]
                .into_iter()
                .flatten()
                .all(|t| *t == 0.0);
            cooling || state.ready() || state.busy()
        }
        Action::Jog { x, y, z } => {
            let far = [x, y, z]
                .into_iter()
                .any(|mm| !mm.is_finite() || mm.abs() > MAX_JOG_MM);
            if far || [*x, *y, *z] == [0.0; 3] {
                return no(format!("a move is up to {MAX_JOG_MM:.0} mm on an axis"));
            }
            state.ready()
        }
        Action::Light(_) => {
            if !now.fingerprint.creality_ws {
                return no("this printer has no Creality connection for its light".into());
            }
            if now.telemetry.light.is_none() {
                return no("the printer didn't report its light".into());
            }
            true
        }
        Action::Fan { fan, percent } => {
            if *percent > 100 {
                return no("fan speed takes 0 to 100%".into());
            }
            if !now.telemetry.capabilities.has_fan(*fan) {
                return no(format!("this printer didn't report a {} fan", fan.label()));
            }
            if !now.telemetry.capabilities.fan_percent && !matches!(*percent, 0 | 100) {
                return no("this printer only supports turning this fan on or off".into());
            }
            *percent == 0 || state.ready() || state.busy()
        }
        Action::Speed { percent } => {
            if !(SPEED_MIN..=SPEED_MAX).contains(percent) {
                return no(format!("print speed takes {SPEED_MIN} to {SPEED_MAX}%"));
            }
            if !now.telemetry.capabilities.speed {
                return no("this printer didn't report print speed".into());
            }
            state.ready() || state.busy()
        }
        Action::Flow { percent } => {
            if !(FLOW_MIN..=FLOW_MAX).contains(percent) {
                return no(format!("flow takes {FLOW_MIN} to {FLOW_MAX}%"));
            }
            if !now.telemetry.capabilities.flow {
                return no("this printer didn't report flow".into());
            }
            state.ready() || state.busy()
        }
        Action::ExcludeObject(name) => {
            if bucket != Bucket::Moonraker {
                return no("objects are excluded through Moonraker on this printer".into());
            }
            moonraker::exclude_object_path(name)?;
            let objects =
                now.telemetry.exclude_object.as_ref().ok_or_else(|| {
                    ControlError::refused("the printer didn't report any objects")
                })?;
            let same = |other: &String| other.to_uppercase() == name.to_uppercase();
            if !objects.objects.contains(name) {
                return no(format!("the current print has no object named {name}"));
            }
            if objects.excluded.iter().any(same) {
                return no(format!("{name} is already excluded"));
            }
            let remaining = objects
                .objects
                .iter()
                .filter(|object| {
                    !objects
                        .excluded
                        .iter()
                        .any(|excluded| excluded.to_uppercase() == object.to_uppercase())
                })
                .count();
            if remaining <= 1 {
                return no(
                    "this is the last object in the print. Cancel the print to stop it".into(),
                );
            }
            matches!(state, JobState::Printing | JobState::Paused)
        }
        Action::Home(_) => state.ready(),
        Action::Gcode(code) => {
            gcode_lines(code, now.telemetry.limits)?;
            state.ready()
        }
    };
    if fits {
        Ok(())
    } else {
        no(format!("the printer is {}", state.label()))
    }
}

fn cap(limit: Option<f32>, hottest: f32) -> f32 {
    limit
        .filter(|l| *l > 0.0)
        .map_or(hottest, |l| l.min(hottest))
}

fn temps_fit(asked: [Option<f32>; 3], limits: Limits) -> Result<(), ControlError> {
    if asked.iter().all(Option::is_none) {
        return Err(ControlError::refused("no temperature was given"));
    }
    let caps = [
        ("nozzle", limits.nozzle, HOTTEST.0),
        ("bed", limits.bed, HOTTEST.1),
        ("chamber", limits.chamber, HOTTEST.2),
    ];
    for (t, (what, limit, hottest)) in asked.into_iter().zip(caps) {
        let max = cap(limit, hottest);
        if t.is_some_and(|t| !(0.0..=max).contains(&t)) {
            return Err(ControlError::refused(format!(
                "the {what} takes 0 to {max:.0} °C"
            )));
        }
    }
    Ok(())
}

/// Split raw G-code, turning down what is not a plain numbered command, what
/// would start a print past its checks or replace the firmware, and a heater
/// target past its limit.
fn gcode_lines(code: &str, limits: Limits) -> Result<Vec<String>, ControlError> {
    // A list of what may go out, because firmware keeps adding codes that
    // run files, drive pins or store other commands.
    let known = |letter: &str, code: u32| match letter {
        "G" => matches!(code, 0..=4 | 10..=12 | 21 | 27..=30 | 34 | 90..=92),
        // Motors, extrusion mode, heaters, fans, reports, limits, speed,
        // sound, waits, leveling and saved settings.
        "M" => matches!(
            code,
            17 | 18 | 20 | 73 | 82..=84 | 104..=107 | 109 | 114 | 115 | 117 | 119 | 140 | 141
                | 190 | 191 | 201 | 203..=205 | 211 | 220 | 221 | 290 | 300 | 303 | 400 | 412
                | 420 | 500 | 501 | 503 | 851 | 900
        ),
        _ => code <= 255,
    };
    let mut lines = Vec::new();
    for raw in code.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let word = line.split_whitespace().next().unwrap_or("");
        let (letter, number) = word.split_at(word.chars().next().map_or(0, char::len_utf8));
        let plain = matches!(letter, "G" | "M" | "T")
            && (1..=4).contains(&number.len())
            && number.bytes().all(|b| b.is_ascii_digit());
        if !plain || line.len() > 120 || !line.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            return Err(ControlError::refused(format!(
                "{:?} is not a plain G, M or T command",
                line.chars().take(40).collect::<String>()
            )));
        }
        let code: u32 = number.parse().unwrap_or(u32::MAX);
        if !known(letter, code) {
            return Err(ControlError::refused(format!(
                "{word} is not one of the commands Nyx sends. Run it at the printer"
            )));
        }
        let max = match (letter, code) {
            ("M", 104 | 109 | 303) => Some(cap(limits.nozzle, HOTTEST.0)),
            ("M", 140 | 190) => Some(cap(limits.bed, HOTTEST.1)),
            ("M", 141 | 191) => Some(cap(limits.chamber, HOTTEST.2)),
            _ => None,
        };
        // A heater line is letters with plain numbers, and every number is
        // held to the cap, whatever letter it follows.
        let fits = |max: f32| {
            line[word.len()..].split_whitespace().all(|part| {
                let number = part.trim_start_matches(|c: char| c.is_ascii_uppercase());
                part.len() == number.len() + 1
                    && number.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    && number.parse::<f32>().is_ok_and(|n| n <= max)
            })
        };
        if max.is_some_and(|max| !fits(max)) {
            return Err(ControlError::refused(format!(
                "{line} is hotter than the printer allows, or not a plain temperature"
            )));
        }
        lines.push(line.to_string());
    }
    if lines.is_empty() || lines.len() > MAX_GCODE_LINES {
        return Err(ControlError::refused(format!(
            "send 1 to {MAX_GCODE_LINES} lines of G-code"
        )));
    }
    Ok(lines)
}

/// G-code without its comments and blank lines.
fn bare_lines(code: &str) -> Vec<String> {
    code.lines()
        .map(|l| l.split(';').next().unwrap_or("").trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

impl Action {
    /// Raw G-code, kept to the lines that go out, so a card shows exactly
    /// those.
    pub fn raw(code: &str) -> Self {
        Self::Gcode(bare_lines(code).join("\n"))
    }

    /// The lines for a printer that takes G-code. Pause and cancel are
    /// Marlin's SD card commands.
    fn gcode(&self) -> Vec<String> {
        let one = |s: &str| vec![s.to_string()];
        match self {
            Self::Pause => one("M25"),
            Self::Resume => one("M24"),
            // Marlin leaves the heaters on after an aborted print.
            Self::Cancel => ["M524", "M104 S0", "M140 S0"].map(String::from).to_vec(),
            Self::Temps {
                nozzle,
                bed,
                chamber,
            } => [("M104", nozzle), ("M140", bed), ("M141", chamber)]
                .into_iter()
                .filter_map(|(m, t)| t.map(|t| format!("{m} S{t:.0}")))
                .collect(),
            Self::Home(Axes::All) => one("G28"),
            Self::Home(Axes::Xy) => one("G28 X Y"),
            Self::Home(Axes::Z) => one("G28 Z"),
            Self::Jog { x, y, z } => {
                let speed = if *z == 0.0 { 3000 } else { 600 };
                let mut line = "G1".to_string();
                for (axis, mm) in [('X', x), ('Y', y), ('Z', z)] {
                    if *mm != 0.0 {
                        line.push_str(&format!(" {axis}{mm:.2}"));
                    }
                }
                vec!["G91".into(), format!("{line} F{speed}"), "G90".into()]
            }
            // `allowed` turned down anything that is not one plain command a
            // line, before anything is sent.
            Self::Gcode(code) => bare_lines(code),
            Self::Fan { fan, percent } => one(&stock_fan_gcode(*fan, *percent)),
            Self::Speed { percent } => one(&format!("M220 S{percent}")),
            Self::Flow { percent } => one(&format!("M221 S{percent}")),
            // Sent over their own connections in `act`.
            Self::Light(_) | Self::ExcludeObject(_) => Vec::new(),
        }
    }
}

fn telemetry_confirms(action: &Action, t: &Telemetry, fan_percent: bool) -> bool {
    match action {
        Action::Fan { fan, percent } => {
            if fan_percent {
                t.fans
                    .get(*fan)
                    .is_some_and(|actual| fan_percent_matches(actual, *percent))
            } else {
                t.fans
                    .get(*fan)
                    .is_some_and(|actual| (actual > 0) == (*percent > 0))
            }
        }
        Action::Speed { percent } => t.speed_pct == Some(*percent),
        Action::Flow { percent } => t.flow_pct == Some(*percent),
        _ => false,
    }
}

fn act_stock(
    ws: &mut stock::Session,
    action: &Action,
    fan_percent: bool,
    pace: Pace,
) -> Result<Sent, ControlError> {
    let sets: Vec<Value> = match action {
        Action::Pause => vec![json!({"pause": 1})],
        Action::Resume => vec![json!({"pause": 0})],
        Action::Cancel => vec![json!({"stop": 1})],
        Action::Temps {
            nozzle,
            bed,
            chamber,
        } => {
            let whole = |t: &f32| t.round() as i64;
            let mut sets = Vec::new();
            sets.extend(
                nozzle
                    .iter()
                    .map(|t| json!({"nozzleTempControl": whole(t)})),
            );
            sets.extend(
                bed.iter()
                    .map(|t| json!({"bedTempControl": {"num": 0, "val": whole(t)}})),
            );
            sets.extend(chamber.iter().map(|t| json!({"boxTempControl": whole(t)})));
            sets
        }
        Action::Home(axes) => match axes {
            Axes::All => vec![json!({"autohome": "X Y"}), json!({"autohome": "Z"})],
            Axes::Xy => vec![json!({"autohome": "X Y"})],
            Axes::Z => vec![json!({"autohome": "Z"})],
        },
        Action::Light(on) => vec![json!({"lightSw": u8::from(*on)})],
        Action::Fan { fan, percent } => {
            if fan_percent {
                vec![json!({"gcodeCmd": stock_fan_gcode(*fan, *percent)})]
            } else {
                let on = u8::from(*percent > 0);
                let key = match fan {
                    Fan::Part => "fan",
                    Fan::Aux => "fanAuxiliary",
                    Fan::Case => "fanCase",
                };
                vec![json!({key: on})]
            }
        }
        Action::Speed { percent } => vec![json!({"gcodeCmd": format!("M220 S{percent}")})],
        Action::Flow { percent } => vec![json!({"gcodeCmd": format!("M221 S{percent}")})],
        Action::ExcludeObject(_) => {
            return Err(ControlError::not_sent(
                "objects are excluded through Moonraker",
            ))
        }
        Action::Jog { .. } | Action::Gcode(_) => action
            .gcode()
            .into_iter()
            .map(|line| json!({"gcodeCmd": line}))
            .collect(),
    };
    ws.clear_fault();
    for set in sets {
        ws.set(set)?;
    }
    let took = |s: &stock::Session| {
        let t = s.telemetry();
        let at = |have: Option<super::Temp>, want: &Option<f32>| {
            want.is_none_or(|w| have.is_some_and(|h| (h.target - w.round()).abs() < 0.5))
        };
        match action {
            Action::Pause => t.state == JobState::Paused,
            Action::Resume => t.state == JobState::Printing,
            Action::Cancel => t.state.ready(),
            Action::Temps {
                nozzle,
                bed,
                chamber,
            } => at(t.nozzle, nozzle) && at(t.bed, bed) && at(t.chamber, chamber),
            Action::Light(on) => t.light == Some(*on),
            Action::Fan { .. } | Action::Speed { .. } | Action::Flow { .. } => {
                telemetry_confirms(action, &t, fan_percent)
            }
            // Nothing in the status says a move ran.
            _ => false,
        }
    };
    watch_for(ws, pace.confirm, took)
}

/// Look for the sign that a command took, or a fault right after it.
fn watch_for(
    ws: &mut stock::Session,
    wait: Duration,
    took: impl Fn(&stock::Session) -> bool,
) -> Result<Sent, ControlError> {
    let seen = ws.pump(wait, |s| s.fault().is_some() || took(s));
    if let Some(fault) = ws.fault() {
        return Err(ControlError::unknown(format!(
            "the printer then reported a {fault}"
        )));
    }
    Ok(Sent {
        confirmed: seen == Ok(true),
    })
}

/// Start one approved print, once. `stop` calls it off up to the moment the
/// start is sent.
pub fn start(
    permit: StartPermit,
    pace: Pace,
    stop: &dyn Fn() -> bool,
) -> Result<Sent, ControlError> {
    permit.check()?;
    let Receipt {
        target,
        fingerprint,
        file,
        record,
        plan,
        ..
    } = permit.receipt;
    let now = recheck(&target, &fingerprint)?;
    if !now.telemetry.state.ready() {
        return Err(ControlError::refused(format!(
            "the printer is {}",
            now.telemetry.state.label()
        )));
    }
    let there = find_file(&target, &fingerprint, &file).map_err(ControlError::not_sent)?;
    if there.is_none_or(|f| f.record != record) {
        return Err(ControlError::refused(
            "the file on the printer changed since the checks. Run them again",
        ));
    }
    halted(stop)?;
    let (ip, ports) = match &target.link {
        Link::Usb { path } => {
            return marlin::start(path, &file, MARLIN_WAIT, stop)
                .map(|()| Sent { confirmed: true });
        }
        Link::Lan { ip, ports } => (*ip, *ports),
    };
    let done = |sent: Result<(), ControlError>| sent.map(|()| Sent { confirmed: true });
    match plan {
        Plan::Cfs {
            path,
            slots,
            self_test,
        } => {
            let same = slots.iter().all(|(_, was)| {
                now.cfs
                    .as_ref()
                    .and_then(|c| c.slot(was.at))
                    .is_some_and(|is| {
                        (is.state, &is.material, &is.color)
                            == (was.state, &was.material, &was.color)
                    })
            });
            if !same || slots.is_empty() {
                return Err(ControlError::refused(
                    "a spool in the CFS changed since the checks. Run them again",
                ));
            }
            let list: Vec<Value> = slots
                .iter()
                .map(|(tool, slot)| {
                    json!({
                        "id": tool_id(*tool),
                        "type": slot.material,
                        "color": slot.color.as_deref().unwrap_or("#ffffff"),
                        "boxId": slot.at.box_id,
                        "materialId": slot.at.slot_id,
                    })
                })
                .collect();
            let expected_refs: Vec<(u8, SlotRef)> =
                slots.iter().map(|(tool, slot)| (*tool, slot.at)).collect();
            start_stock(
                &target,
                Before::Match {
                    set: json!({"colorMatch": {"path": path, "list": list}}),
                    expected: &expected_refs,
                    // Only Moonraker can say what the printer made of it.
                    read_back: fingerprint.bucket == Bucket::Moonraker,
                },
                json!({"multiColorPrint": {"gcode": path, "enableSelfTest": self_test.wire()}}),
                pace,
                stop,
            )
        }
        Plan::Spool { path, self_test } => start_stock(
            &target,
            Before::SelfTest(json!({"enableSelfTest": self_test.wire()})),
            json!({"opGcodeFile": format!("printprt:{path}"), "enableSelfTest": self_test.wire()}),
            pace,
            stop,
        ),
        Plan::Moonraker => done(http::post(
            ip,
            ports.moonraker,
            &format!("/printer/print/start?filename={}", http::encode(&file)),
            target.key.as_deref(),
            None,
        )),
        Plan::OctoPrint => http::post(
            ip,
            ports.octoprint,
            &format!("/api/files/local/{}", http::encode(&file)),
            target.key.as_deref(),
            Some(&json!({"command": "select", "print": true})),
        )
        .map(|()| Sent { confirmed: false }),
        Plan::Halot => done(halot::start_print(
            ip,
            ports.halot,
            target.key.as_deref(),
            &file,
        )),
        Plan::Sd => Err(ControlError::not_sent("that printer is not on USB")),
    }
}

/// The slicer's filament 0 is `T1A`, 3 is `T1D` and 4 is `T2A`.
fn tool_id(tool: u8) -> String {
    format!("T{}{}", tool / 4 + 1, char::from(b'A' + tool % 4))
}

/// Check that Moonraker `box.map` reflects every requested `(tool, SlotRef)`
/// from `:9999` `colorMatch`. Accepts either `T1A` or `A1` style slot values
/// and `T1A`, `T0`, or `0` style tool keys (case-insensitive).
pub(crate) fn verify_box_map(
    expected: &[(u8, SlotRef)],
    actual: &BTreeMap<String, String>,
) -> Result<(), String> {
    let find = |tool: u8| -> Option<&str> {
        let candidates = [tool_id(tool), format!("T{tool}"), tool.to_string()];
        actual.iter().find_map(|(k, v)| {
            candidates
                .iter()
                .any(|c| k.eq_ignore_ascii_case(c))
                .then_some(v.as_str())
        })
    };
    for (tool, slot_ref) in expected {
        let want_t = slot_ref.t_code();
        let want_label = slot_ref.label();
        let found = find(*tool);
        let ok = found.is_some_and(|val| {
            val.eq_ignore_ascii_case(&want_t) || val.eq_ignore_ascii_case(&want_label)
        });
        if !ok {
            return Err(format!(
                "Moonraker box.map did not match filament {} to {want_label} (got {}). Nothing was started",
                u16::from(*tool) + 1,
                found.filter(|v| !v.trim().is_empty()).unwrap_or(cfs::UNMAPPED_MARK)
            ));
        }
    }
    Ok(())
}

/// What the printer has to know before the command that starts a print.
enum Before<'a> {
    /// The printer keeps the last self-test choice, so it is set every time.
    SelfTest(Value),
    /// Which slot feeds each filament, and whether to check it was taken.
    Match {
        set: Value,
        expected: &'a [(u8, SlotRef)],
        read_back: bool,
    },
}

fn start_stock(
    target: &Target,
    before: Before<'_>,
    go: Value,
    pace: Pace,
    stop: &dyn Fn() -> bool,
) -> Result<Sent, ControlError> {
    let Link::Lan { ip, ports } = &target.link else {
        return Err(ControlError::not_sent("that printer is not on the network"));
    };
    let mut ws = stock::Session::open(*ip, ports.stock).map_err(ControlError::not_sent)?;
    ws.clear_fault();
    let lost = |_| ControlError::refused("the connection closed before the print was started");
    match before {
        Before::SelfTest(set) => ws.set(set).map_err(lost)?,
        Before::Match {
            set,
            expected,
            read_back,
        } => {
            ws.set(set).map_err(lost)?;
            ws.pump(pace.match_to_start, |s| s.fault().is_some())
                .map_err(|_| lost(ControlError::unknown("")))?;
            if let Some(fault) = ws.fault() {
                return Err(ControlError::refused(format!(
                    "the printer turned the spool match down with a {fault}"
                )));
            }
            if read_back {
                let actual = moonraker::box_map(*ip, ports.moonraker, target.key.as_deref())
                    .ok_or_else(|| {
                        ControlError::refused(
                            "the printer didn't say which CFS slots it matched. Nothing was started",
                        )
                    })?;
                verify_box_map(expected, &actual).map_err(ControlError::refused)?;
            }
        }
    }
    // Someone may have started a print at the printer meanwhile.
    let state = ws.telemetry().state;
    if !state.ready() {
        return Err(ControlError::refused(format!(
            "the printer is {}",
            state.label()
        )));
    }
    halted(stop)?;
    ws.set(go)?;
    watch_for(&mut ws, pace.confirm, |s| s.telemetry().state.busy())
}

/// The spools a started print should feed from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SlotPlan {
    pub file: String,
    pub slots: Vec<Slot>,
}

/// The CFS slot a printing job feeds from when it is not one of the slots
/// the job was started with. Read only. A slot with the same material and
/// color is fine: the printer moves to one when a spool runs out.
///
/// It says so only from the first layer on: while the printer gets ready it
/// may load and purge through other slots.
pub fn slot_fault(now: &Snapshot, plan: &SlotPlan) -> Option<SlotRef> {
    let t = &now.telemetry;
    if t.state != JobState::Printing
        || t.layer.unwrap_or(0) < 1
        || t.file.as_deref() != Some(&plan.file)
        || plan.slots.is_empty()
    {
        return None;
    }
    let from = now.cfs.as_ref()?.selected()?;
    let planned = plan
        .slots
        .iter()
        .any(|s| s.at == from.at || (s.material == from.material && s.color == from.color));
    (!planned).then_some(from.at)
}

/// What the watch over a started print saw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum SlotWatch {
    /// The print ended or another took its place, with no wrong slot seen.
    Over,
    /// It fed from the wrong slot, and the watch sent one pause.
    Wrong {
        at: SlotRef,
        /// The printer was seen pausing. When false, a person has to look.
        paused: bool,
    },
    /// The printer stopped answering.
    Lost,
}

/// Look after a started CFS print until it ends: a wrong slot pauses it once,
/// never cancels it. This is the only command that goes out without its own
/// tap; it can only pause, and only the print the person started. `over`
/// ends the watch from outside, once a newer print is started.
pub fn watch_slots(
    target: &Target,
    seen: &Fingerprint,
    plan: &SlotPlan,
    pace: Pace,
    over: &dyn Fn() -> bool,
) -> SlotWatch {
    let began = Instant::now();
    let mut lost_since = None;
    let mut ran = false;
    // The layer this print is on. The last print's layer can stay on show
    // while this one gets ready, so it counts only once it was seen to move.
    let mut layer: Option<u32> = None;
    let mut moved = false;
    while !over() {
        match snapshot(target) {
            Ok(now) if seen.same_printer(&now.fingerprint) => {
                lost_since = None;
                let state = now.telemetry.state;
                let at_layer = now.telemetry.layer.unwrap_or(0);
                let back = state == JobState::Printing && layer.is_some_and(|l| at_layer < l);
                // Ready again, or back on an earlier layer: that print is
                // over, and the next one was not approved with these spools.
                if (state.ready() && (ran || began.elapsed() >= pace.quiet)) || (back && moved) {
                    return SlotWatch::Over;
                }
                ran |= state.busy();
                if state == JobState::Printing {
                    moved |= at_layer == 0 || layer.is_some_and(|l| at_layer != l);
                    layer = Some(at_layer);
                }
                let wrong = slot_fault(&now, plan).filter(|_| moved && !over());
                // `None` when the print ended meanwhile: the next look says so.
                let paused = wrong.and_then(|at| Some((at, pause_once(target, &now, plan, pace)?)));
                if let Some((at, paused)) = paused {
                    return SlotWatch::Wrong { at, paused };
                }
            }
            _ => {
                if lost_since.get_or_insert_with(Instant::now).elapsed() >= pace.quiet {
                    return SlotWatch::Lost;
                }
            }
        }
        std::thread::sleep(pace.poll);
    }
    SlotWatch::Over
}

/// Send one pause, and say whether the printer was seen pausing. `None`, with
/// nothing sent, when a second look doesn't show the print of `seen` feeding
/// from a wrong slot: the status and the CFS come one after the other, so one
/// look can show two prints.
fn pause_once(target: &Target, seen: &Snapshot, plan: &SlotPlan, pace: Pace) -> Option<bool> {
    let Link::Lan { ip, ports } = &target.link else {
        return Some(false);
    };
    let Ok(mut ws) = stock::Session::open(*ip, ports.stock) else {
        return Some(false);
    };
    let cfs = ws.cfs();
    if ws.refresh().is_err() {
        return Some(false);
    }
    let now = Snapshot {
        fingerprint: seen.fingerprint.clone(),
        telemetry: ws.telemetry(),
        cfs,
    };
    if !seen.telemetry.same_job(&now.telemetry) {
        return None;
    }
    slot_fault(&now, plan)?;
    Some(act_stock(&mut ws, &Action::Pause, false, pace).is_ok_and(|sent| sent.confirmed))
}

/// A file name that means the same in a path, a form and a G-code line.
pub(super) fn plain_name(name: &str) -> bool {
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" ._-+()".contains(&b))
        && !name.starts_with('.')
}

/// Put a sliced file on the printer. It starts nothing.
pub fn upload(target: &Target, name: &str, bytes: &[u8]) -> Result<(), ControlError> {
    let lower = name.to_ascii_lowercase();
    let gcode = lower.ends_with(".gcode");
    let resin = halot::resin_file(name);
    if !plain_name(name) || !(gcode || resin) {
        return Err(ControlError::refused(
            "name the file with plain letters, digits, spaces and . _ - + ( ), ending in .gcode, .cxdlp, .cxdlpv4 or .ctb",
        ));
    }
    let now = snapshot(target).map_err(ControlError::not_sent)?;
    let printing = now.telemetry.file.as_deref();
    if !now.telemetry.state.ready() && printing.is_none_or(|f| f == name) {
        return Err(ControlError::refused(
            "the printer may be printing that file now",
        ));
    }
    let key = target.key.as_deref();
    let Link::Lan { ip, ports } = &target.link else {
        return Err(ControlError::refused(
            "a USB printer takes files on its SD card",
        ));
    };
    if now.fingerprint.bucket == Bucket::Halot {
        if !resin {
            return Err(ControlError::refused(
                "a Halot printer takes a .cxdlp, .cxdlpv4 or .ctb file",
            ));
        }
    } else if !gcode {
        return Err(ControlError::refused("this printer takes a .gcode file"));
    }
    match now.fingerprint.bucket {
        Bucket::Moonraker => {
            let root = [("root", "gcodes")];
            http::upload(
                *ip,
                ports.moonraker,
                "/server/files/upload",
                key,
                &root,
                name,
                bytes,
            )?;
            // Read back, so a cut-off copy is caught here and not mid-print.
            let size = moonraker::file(*ip, ports.moonraker, key, name)
                .and_then(|m| m.get("size").and_then(Value::as_u64));
            match size {
                Some(size) if size != bytes.len() as u64 => Err(ControlError::refused(
                    "the copy on the printer is not whole. Upload it again",
                )),
                _ => Ok(()),
            }
        }
        Bucket::CrealityOs => {
            let path = format!("/upload/{}", http::encode(name));
            http::upload(*ip, ports.web, &path, None, &[], name, bytes)
        }
        Bucket::OctoPrint => http::upload(
            *ip,
            ports.octoprint,
            "/api/files/local",
            key,
            &[],
            name,
            bytes,
        ),
        Bucket::Halot => halot::upload(*ip, ports.halot, key, name, bytes),
        Bucket::Marlin => Err(ControlError::refused(
            "files for this printer can't be sent from here",
        )),
    }
}

/// A checked edit waiting for the user's approval. Preparing it writes nothing.
#[derive(Debug)]
pub struct MaterialDraft {
    target: Target,
    seen: Snapshot,
    at: SlotRef,
    before: Slot,
    edit: super::MaterialEdit,
    shown: Instant,
}

impl MaterialDraft {
    pub fn prepare(
        target: Target,
        at: SlotRef,
        edit: super::MaterialEdit,
    ) -> Result<Self, ControlError> {
        let edit = edit.validated().map_err(ControlError::refused)?;
        if matches!(target.link, Link::Usb { .. }) {
            return Err(ControlError::refused(
                "CFS spools are edited over the printer's network connection",
            ));
        }
        let seen = snapshot(&target).map_err(ControlError::not_sent)?;
        if !seen.fingerprint.creality_ws {
            return Err(ControlError::refused(
                "this printer has no Creality connection for the CFS",
            ));
        }
        material_ready(&seen)?;
        let cfs = seen
            .cfs
            .as_ref()
            .ok_or_else(|| ControlError::refused("the printer didn't report a CFS"))?;
        let before = super::cfs::editable_slot(cfs, at)
            .map_err(ControlError::refused)?
            .clone();
        material_temps(&edit, seen.telemetry.limits)?;
        Ok(Self {
            target,
            seen,
            at,
            before,
            edit,
            shown: Instant::now(),
        })
    }

    pub fn before(&self) -> &Slot {
        &self.before
    }

    pub fn edit(&self) -> &super::MaterialEdit {
        &self.edit
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn expired(&self) -> bool {
        self.shown.elapsed() > TAP_TTL
    }

    /// One tap on the card that showed this draft makes one permit.
    pub fn approve(self) -> Result<MaterialPermit, ControlError> {
        let tap = UserTap::on_card(self.shown);
        tap.check()?;
        Ok(MaterialPermit { draft: self, tap })
    }
}

/// Leave to write one CFS spool once.
#[derive(Debug)]
pub struct MaterialPermit {
    draft: MaterialDraft,
    tap: UserTap,
}

fn rfid_read_fault(message: Option<&str>) -> bool {
    message.is_some_and(|m| {
        let upper = m.to_ascii_uppercase();
        upper.contains("2843") || upper.contains("2860")
    })
}

fn material_ready(now: &Snapshot) -> Result<(), ControlError> {
    let t = &now.telemetry;
    if t.state.ready() {
        return Ok(());
    }
    // An RFID read error is one reason to enter a spool by hand. The write
    // checks the raw printer state again on its own connection.
    if t.state == JobState::Error && rfid_read_fault(t.message.as_deref()) {
        return Ok(());
    }
    Err(ControlError::refused(format!(
        "the printer is {}. Edit CFS spools when it is idle",
        t.state.label()
    )))
}

fn material_temps(edit: &super::MaterialEdit, limits: Limits) -> Result<(), ControlError> {
    let max = cap(limits.nozzle, HOTTEST.0);
    if edit.max_temp > f64::from(max) {
        return Err(ControlError::refused(format!(
            "the nozzle takes up to {max:.0} °C"
        )));
    }
    Ok(())
}

fn material_session_ready(ws: &stock::Session) -> Result<(), ControlError> {
    let n = |key: &str| ws.field(key).and_then(super::telemetry::num);
    let t = ws.telemetry();
    if !t.state.ready() {
        let fault = ws.fault();
        let idle_with_read_error = t.state == JobState::Error
            && rfid_read_fault(fault.as_deref())
            && matches!(n("state"), Some(0.0 | 2.0 | 4.0));
        if !idle_with_read_error {
            return Err(ControlError::refused(format!(
                "the printer is {}. Edit CFS spools when it is idle",
                t.state.label()
            )));
        }
    }
    if ws.field("deviceState").is_some() && n("deviceState") != Some(0.0) {
        return Err(ControlError::refused(
            "the printer is busy. Edit CFS spools when it is idle",
        ));
    }
    if ws.field("feedState").is_some() && !matches!(n("feedState"), Some(0.0 | 3.0 | 14.0)) {
        return Err(ControlError::refused(
            "filament is moving. Edit the spool when it stops",
        ));
    }
    Ok(())
}

/// Write one approved non-RFID spool over `:9999`, once.
pub fn modify_material(permit: MaterialPermit, confirm: Duration) -> Result<Sent, ControlError> {
    let MaterialPermit { draft, tap } = permit;
    let MaterialDraft {
        target,
        seen,
        at,
        before,
        edit,
        ..
    } = draft;
    tap.check()?;
    let now = recheck(&target, &seen.fingerprint)?;
    same_job(&seen.telemetry, &now.telemetry)?;
    material_ready(&now)?;
    let Link::Lan { ip, ports } = &target.link else {
        return Err(ControlError::refused("the printer is not on the network"));
    };
    let mut ws = stock::Session::open(*ip, ports.stock).map_err(ControlError::not_sent)?;
    let cfs = ws
        .cfs()
        .ok_or_else(|| ControlError::not_sent("the printer didn't report its CFS"))?;
    same_job(&seen.telemetry, &ws.telemetry())?;
    material_session_ready(&ws)?;
    let current = super::cfs::editable_slot(&cfs, at).map_err(ControlError::refused)?;
    if !super::cfs::same_spool(&before, current) {
        return Err(ControlError::refused(
            "the spool changed since the card was up. Check it and edit it again",
        ));
    }
    material_temps(&edit, ws.telemetry().limits)?;

    let n = |v: &Value, key: &str| v.get(key).and_then(super::telemetry::num);
    let unit = ws
        .field("boxsInfo")
        .and_then(|b| b.get("materialBoxs"))
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|b| n(b, "id") == Some(at.box_id as f64)))
        .ok_or_else(|| ControlError::not_sent("the printer didn't report that CFS unit"))?;
    let raw = unit
        .get("materials")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|m| n(m, "id") == Some(at.slot_id as f64)))
        .ok_or_else(|| ControlError::not_sent("the printer didn't report that CFS slot"))?;

    let mut payload = json!({
        "boxId": at.box_id,
        "id": at.slot_id,
        "vendor": edit.vendor,
        "type": edit.material,
        "name": edit.name,
        "color": edit.wire_color(),
        // The firmware reads these as text and needs a decimal point.
        "minTemp": edit.min_temp + 0.00000001,
        "maxTemp": edit.max_temp + 0.00000001,
        "editStatus": 1,
    });
    // Keep the material library entry only while the filament is the same one.
    if current.material.eq_ignore_ascii_case(&edit.material)
        && current.name == edit.name
        && raw.get("vendor").and_then(Value::as_str).map(str::trim) == Some(edit.vendor.as_str())
    {
        if let Some(id) = raw
            .get("rfid")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty() && *id != "0")
        {
            payload["rfid"] = json!(id);
        }
    }
    if current.material.eq_ignore_ascii_case(&edit.material) {
        if let Some(pressure) = n(raw, "pressure").filter(|p| (0.0..=1.0).contains(p)) {
            payload["pressure"] = json!(pressure);
        }
    } else {
        // A different material must not keep the previous material's library id.
        payload["rfid"] = json!("0");
        payload["pressure"] = json!(0.04);
    }
    if n(unit, "type") == Some(2.0) {
        payload["boxType"] = json!(2);
    }

    tap.check()?;
    ws.forget("modifyMaterial");
    ws.forget("boxsInfo");
    let old_fault = ws.fault();
    ws.clear_fault();
    ws.set(json!({"modifyMaterial": payload}))?;

    let waited = ws.pump(confirm, |s| {
        s.field("modifyMaterial").is_some()
            || s.fault().is_some_and(|f| Some(&f) != old_fault.as_ref())
            || s.field("boxsInfo")
                .and_then(super::Cfs::parse)
                .and_then(|c| c.slot(at).cloned())
                .is_some_and(|s| edit.matches(&s))
    });
    if let Some(code) = ws.field("modifyMaterial") {
        match super::telemetry::num(code) {
            Some(0.0) => {}
            Some(code) => {
                return Err(ControlError::refused(format!(
                    "the printer turned the spool edit down (code {code})"
                )))
            }
            None => {
                return Err(ControlError::unknown(format!(
                    "the printer answered the spool edit with {code}"
                )))
            }
        }
    }
    if let Some(fault) = ws.fault().filter(|f| Some(f) != old_fault.as_ref()) {
        return Err(ControlError::unknown(format!(
            "the printer then reported a {fault}"
        )));
    }
    if waited.is_err() {
        return Err(ControlError::unknown(
            "the connection closed after the spool edit was sent",
        ));
    }
    // Read back once; never send the edit again to find out.
    let pushed = ws
        .field("boxsInfo")
        .and_then(super::Cfs::parse)
        .and_then(|c| c.slot(at).cloned())
        .is_some_and(|s| edit.matches(&s));
    let confirmed = pushed
        || ws
            .cfs()
            .and_then(|c| c.slot(at).cloned())
            .is_some_and(|s| edit.matches(&s));
    Ok(Sent { confirmed })
}

/// The Printers tab's card showed this state. A change means asking again.
fn desktop_unchanged(
    action: &Action,
    seen: &Telemetry,
    now: &Telemetry,
) -> Result<(), ControlError> {
    // The light doesn't depend on what the print is doing.
    if let Action::Light(_) = action {
        if now.light.is_some() && now.light != seen.light {
            return Err(ControlError::refused(
                "the light changed since the card was up. Check the printer and ask again",
            ));
        }
        return Ok(());
    }
    if seen.state != now.state || (seen.state.busy() && seen.file != now.file) {
        return Err(ControlError::refused(format!(
            "the printer changed since the card was up (now {}). Check it and ask again",
            now.state.label()
        )));
    }
    Ok(())
}

/// A control from the Printers tab, waiting for one approval. Preparing it
/// writes nothing.
#[derive(Debug)]
pub struct ControlDraft {
    target: Target,
    seen: Snapshot,
    action: Action,
    shown: Instant,
}

impl ControlDraft {
    /// `shown_state` and `shown_file` are what the Printers tab displayed.
    pub fn prepare(
        target: Target,
        action: Action,
        shown_state: &str,
        shown_file: Option<&str>,
    ) -> Result<Self, ControlError> {
        if matches!(target.link, Link::Usb { .. }) {
            return Err(ControlError::refused(
                "the Printers tab controls printers over the network",
            ));
        }
        let action = match action {
            Action::Temps {
                nozzle,
                bed,
                chamber,
            } => Action::Temps {
                nozzle: nozzle.map(f32::round),
                bed: bed.map(f32::round),
                chamber: chamber.map(f32::round),
            },
            Action::Jog { .. } | Action::Gcode(_) => {
                return Err(ControlError::refused(
                    "that control isn't available on the Printers tab",
                ))
            }
            other => other,
        };
        let seen = snapshot(&target).map_err(ControlError::not_sent)?;
        let t = &seen.telemetry;
        if t.state.label() != shown_state
            || ((t.state.busy()
                || !matches!(
                    action,
                    Action::Light(_)
                        | Action::Fan { .. }
                        | Action::Speed { .. }
                        | Action::Flow { .. }
                ))
                && t.file.as_deref() != shown_file)
        {
            return Err(ControlError::refused(
                "the printer changed since it was shown. Check it and ask again",
            ));
        }
        allowed(&action, &seen)?;
        match &action {
            Action::Temps {
                nozzle,
                bed,
                chamber,
            } => {
                for (what, asked, have) in [
                    ("nozzle", nozzle, t.nozzle),
                    ("bed", bed, t.bed),
                    ("chamber", chamber, t.chamber),
                ] {
                    if asked.is_some() && have.is_none() {
                        return Err(ControlError::refused(format!(
                            "the printer didn't report a {what} heater"
                        )));
                    }
                }
            }
            Action::Light(on) if t.light == Some(*on) => {
                return Err(ControlError::refused(format!(
                    "the light is already {}",
                    if *on { "on" } else { "off" }
                )))
            }
            _ => {}
        }
        Ok(Self {
            target,
            seen,
            action,
            shown: Instant::now(),
        })
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn seen(&self) -> &Snapshot {
        &self.seen
    }

    pub fn action(&self) -> &Action {
        &self.action
    }

    pub fn expired(&self) -> bool {
        self.shown.elapsed() > TAP_TTL
    }

    /// One tap on the card that showed this draft makes one permit.
    pub fn approve(self) -> Result<ActionPermit, ControlError> {
        let tap = UserTap::on_card(self.shown);
        let mut permit = ActionPermit::new(self.target, self.seen, self.action, tap)?;
        permit.desktop = true;
        Ok(permit)
    }
}
