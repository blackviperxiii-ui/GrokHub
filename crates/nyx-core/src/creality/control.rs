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

use std::fmt;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

use super::preflight::{Plan, Receipt};
use super::router::{Bucket, Fingerprint};
use super::telemetry::{JobState, Limits, Snapshot};
use super::{halot, http, marlin, moonraker, snapshot, stock, Link, SlotRef, Target};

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
}

/// Leave to run one [`Action`] once.
#[derive(Debug)]
pub struct ActionPermit {
    target: Target,
    seen: Fingerprint,
    action: Action,
    tap: UserTap,
}

impl ActionPermit {
    /// `seen` is the printer the card named.
    pub fn new(
        target: Target,
        seen: Fingerprint,
        action: Action,
        tap: UserTap,
    ) -> Result<Self, ControlError> {
        tap.check()?;
        Ok(Self {
            target,
            seen,
            action,
            tap,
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
    /// How long the printer may be idle or silent before the watch ends.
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

/// Run one approved action, once.
pub fn act(permit: ActionPermit, pace: Pace) -> Result<Sent, ControlError> {
    let ActionPermit {
        target,
        seen,
        action,
        tap,
    } = permit;
    tap.check()?;
    let now = recheck(&target, &seen)?;
    allowed(&action, &now)?;
    let key = target.key.as_deref();
    let (ip, ports) = match &target.link {
        Link::Usb { path } => {
            let lines = action.gcode();
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            return marlin::run(path, &lines, MARLIN_WAIT).map(|()| Sent { confirmed: true });
        }
        Link::Lan { ip, ports } => (*ip, *ports),
    };
    if now.fingerprint.creality_ws {
        let mut ws = stock::Session::open(ip, ports.stock).map_err(ControlError::not_sent)?;
        return act_stock(&mut ws, &action, pace);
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
            let path = match action {
                Action::Pause => "/printer/print/pause".to_string(),
                Action::Resume => "/printer/print/resume".to_string(),
                Action::Cancel => "/printer/print/cancel".to_string(),
                _ => format!(
                    "/printer/gcode/script?script={}",
                    http::encode(&action.gcode().join("\n"))
                ),
            };
            http::post(ip, ports.moonraker, &path, None, None)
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
    sent.map(|()| Sent { confirmed: true })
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
        Action::Home(_) => state.ready(),
        Action::Gcode(code) => {
            gcode_lines(code)?;
            state.ready()
        }
    };
    if fits {
        Ok(())
    } else {
        no(format!("the printer is {}", state.label()))
    }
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
        let max = limit
            .filter(|l| *l > 0.0)
            .map_or(hottest, |l| l.min(hottest));
        if t.is_some_and(|t| !(0.0..=max).contains(&t)) {
            return Err(ControlError::refused(format!(
                "the {what} takes 0 to {max:.0} °C"
            )));
        }
    }
    Ok(())
}

/// Split raw G-code, turning down what is not a plain numbered command and
/// what would start a print past its checks or replace the firmware.
fn gcode_lines(code: &str) -> Result<Vec<String>, ControlError> {
    // Select, start, resume or run a file; flash firmware.
    const BARRED: [&str; 5] = ["M23", "M24", "M32", "M98", "M997"];
    let mut lines = Vec::new();
    for raw in code.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let word = line.split_whitespace().next().unwrap_or("");
        let (letter, number) = word.split_at(word.chars().next().map_or(0, char::len_utf8));
        let plain = matches!(letter, "G" | "M" | "T")
            && number.parse::<f32>().is_ok()
            && number.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        if !plain || line.len() > 120 || !line.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            return Err(ControlError::refused(format!(
                "{:?} is not a plain G, M or T command",
                line.chars().take(40).collect::<String>()
            )));
        }
        let whole = number
            .split('.')
            .next()
            .unwrap_or("")
            .trim_start_matches('0');
        if BARRED.contains(&format!("{letter}{whole}").as_str()) {
            return Err(ControlError::refused(format!(
                "{word} would start a print or change the firmware without the print checks"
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

impl Action {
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
            // Checked in `allowed` before anything is sent.
            Self::Gcode(code) => gcode_lines(code).unwrap_or_default(),
        }
    }
}

fn act_stock(ws: &mut stock::Session, action: &Action, pace: Pace) -> Result<Sent, ControlError> {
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

/// Start one approved print, once.
pub fn start(permit: StartPermit, pace: Pace) -> Result<Sent, ControlError> {
    permit.check()?;
    let Receipt {
        target,
        fingerprint,
        file,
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
    let (ip, ports) = match &target.link {
        Link::Usb { path } => {
            let select = format!("M23 {file}");
            return marlin::run(path, &[&select, "M24"], MARLIN_WAIT)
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
            start_stock(
                &target,
                Some(json!({"colorMatch": {"path": path, "list": list}})),
                json!({"multiColorPrint": {"gcode": path, "enableSelfTest": self_test.wire()}}),
                pace,
            )
        }
        Plan::Spool { path, self_test } => start_stock(
            &target,
            None,
            json!({"opGcodeFile": format!("printprt:{path}"), "enableSelfTest": self_test.wire()}),
            pace,
        ),
        Plan::Moonraker => done(http::post(
            ip,
            ports.moonraker,
            &format!("/printer/print/start?filename={}", http::encode(&file)),
            None,
            None,
        )),
        Plan::OctoPrint => done(http::post(
            ip,
            ports.octoprint,
            &format!("/api/files/local/{}", http::encode(&file)),
            target.key.as_deref(),
            Some(&json!({"command": "select", "print": true})),
        )),
        Plan::Sd => Err(ControlError::not_sent("that printer is not on USB")),
    }
}

/// The slicer's filament 0 is `T1A`, 3 is `T1D` and 4 is `T2A`.
fn tool_id(tool: u8) -> String {
    format!("T{}{}", tool / 4 + 1, char::from(b'A' + tool % 4))
}

fn start_stock(
    target: &Target,
    color_match: Option<Value>,
    go: Value,
    pace: Pace,
) -> Result<Sent, ControlError> {
    let Link::Lan { ip, ports } = &target.link else {
        return Err(ControlError::not_sent("that printer is not on the network"));
    };
    let mut ws = stock::Session::open(*ip, ports.stock).map_err(ControlError::not_sent)?;
    ws.clear_fault();
    if let Some(color_match) = color_match {
        let lost = |_| ControlError::refused("the connection closed before the print was started");
        ws.set(color_match).map_err(lost)?;
        ws.pump(pace.match_to_start, |s| s.fault().is_some())
            .map_err(|_| lost(ControlError::unknown("")))?;
        if let Some(fault) = ws.fault() {
            return Err(ControlError::refused(format!(
                "the printer turned the spool match down with a {fault}"
            )));
        }
    }
    // Someone may have started a print at the printer meanwhile.
    let state = ws.telemetry().state;
    if matches!(state, JobState::Printing | JobState::Paused) {
        return Err(ControlError::refused(format!(
            "the printer is {}",
            state.label()
        )));
    }
    ws.set(go)?;
    watch_for(&mut ws, pace.confirm, |s| s.telemetry().state.busy())
}

/// The spools a started print should feed from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlotPlan {
    pub file: String,
    pub slots: Vec<SlotRef>,
}

/// The CFS slot a printing job feeds from when it is not one of the slots
/// the job was started with. Read only.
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
    let at = now.cfs.as_ref()?.selected()?.at;
    (!plan.slots.contains(&at)).then_some(at)
}

/// What the watch over a started print saw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum SlotWatch {
    /// The print ended, or was paused or replaced by a person, with no wrong
    /// slot seen.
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
/// tap; it can only pause, and only the print the person started.
pub fn watch_slots(target: &Target, seen: &Fingerprint, plan: &SlotPlan, pace: Pace) -> SlotWatch {
    let mut idle_since = None;
    let mut lost_since = None;
    loop {
        match snapshot(target) {
            Ok(now) if seen.same_printer(&now.fingerprint) => {
                lost_since = None;
                if let Some(at) = slot_fault(&now, plan) {
                    return SlotWatch::Wrong {
                        at,
                        paused: pause_once(target, pace),
                    };
                }
                if now.telemetry.state.busy() {
                    idle_since = None;
                } else if idle_since.get_or_insert_with(Instant::now).elapsed() >= pace.quiet {
                    return SlotWatch::Over;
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
}

fn pause_once(target: &Target, pace: Pace) -> bool {
    let Link::Lan { ip, ports } = &target.link else {
        return false;
    };
    stock::Session::open(*ip, ports.stock)
        .map_err(ControlError::not_sent)
        .and_then(|mut ws| act_stock(&mut ws, &Action::Pause, pace))
        .is_ok_and(|sent| sent.confirmed)
}

/// Put a sliced file on the printer. It starts nothing.
pub fn upload(target: &Target, name: &str, bytes: &[u8]) -> Result<(), ControlError> {
    let plain = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" ._-+()".contains(&b));
    if !plain || name.starts_with('.') || !name.to_ascii_lowercase().ends_with(".gcode") {
        return Err(ControlError::refused(
            "name the file with plain letters, digits, spaces and . _ - + ( ), ending in .gcode",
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
    match now.fingerprint.bucket {
        Bucket::Moonraker => {
            let root = [("root", "gcodes")];
            http::upload(
                *ip,
                ports.moonraker,
                "/server/files/upload",
                None,
                &root,
                name,
                bytes,
            )?;
            // Read back, so a cut-off copy is caught here and not mid-print.
            let size = moonraker::file(*ip, ports.moonraker, name)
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
        Bucket::Halot | Bucket::Marlin => Err(ControlError::refused(
            "files for this printer can't be sent from here",
        )),
    }
}
