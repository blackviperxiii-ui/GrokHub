//! Marlin over USB serial: Ender-3 V3 SE and older Ender and CR printers.
//!
//! One line goes out, and Marlin answers with any report and then `ok`.
//! Nothing is sent twice: a line whose `ok` never came may still have run.

use std::path::Path;
use std::time::{Duration, Instant};

use super::control::ControlError;
use super::router::{Bucket, Fingerprint};
use super::serial::{self, Port};
use super::telemetry::{JobState, Telemetry, Temp};

/// How long a report line may take. A board that resets on open needs a few
/// seconds before it answers.
const REPLY: Duration = Duration::from_secs(8);
const MAX_REPLY: usize = 64 * 1024;

/// Send one line and collect what comes back up to `ok`.
fn ask(port: &mut dyn Port, line: &str, wait: Duration) -> Result<String, ControlError> {
    if line.chars().any(char::is_control) {
        return Err(ControlError::not_sent("a command must be one line"));
    }
    port.write_all(format!("{line}\n").as_bytes())
        .and_then(|()| port.flush())
        .map_err(|_| ControlError::unknown("the USB port closed"))?;
    let until = Instant::now() + wait;
    let mut got = String::new();
    let mut buf = [0u8; 512];
    while Instant::now() < until && got.len() < MAX_REPLY {
        match port.read(&mut buf) {
            Ok(0) => std::thread::sleep(Duration::from_millis(5)),
            Ok(n) => got.push_str(&String::from_utf8_lossy(&buf[..n])),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return Err(ControlError::unknown("the USB port closed")),
        }
        // Whole lines only: `ok` may arrive split.
        let whole = got.rfind('\n').map_or("", |end| &got[..end]);
        for reply in whole.lines().map(str::trim) {
            if reply.starts_with("Error:") {
                return Err(ControlError::refused(reply.to_string()));
            }
            if reply == "ok" || reply.starts_with("ok ") {
                return Ok(whole.to_string());
            }
        }
    }
    Err(ControlError::unknown("the printer did not confirm it"))
}

pub(super) fn fingerprint(path: &Path) -> Result<Fingerprint, String> {
    let mut port = serial::open(path).map_err(|e| e.to_string())?;
    fingerprint_on(&mut port)
}

/// `M115` names the firmware. Only Marlin counts.
pub(super) fn fingerprint_on(port: &mut dyn Port) -> Result<Fingerprint, String> {
    let reply = ask(port, "M115", REPLY).map_err(|e| e.why().to_string())?;
    let firmware = field(&reply, "FIRMWARE_NAME:").unwrap_or_default();
    if !firmware.to_ascii_lowercase().contains("marlin") {
        return Err("it is not running Marlin".into());
    }
    Ok(Fingerprint {
        bucket: Bucket::Marlin,
        creality_ws: false,
        mac: None,
        model: field(&reply, "MACHINE_TYPE:"),
    })
}

/// The value after `key` in an `M115` line, up to the next `KEY:`.
fn field(reply: &str, key: &str) -> Option<String> {
    let rest = reply.split(key).nth(1)?.lines().next()?;
    let words: Vec<&str> = rest
        .split_whitespace()
        .take_while(|w| {
            let name = w.split(':').next().unwrap_or("");
            !(w.contains(':')
                && name.len() > 2
                && name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
        })
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

pub(super) fn status(path: &Path) -> Result<Telemetry, String> {
    let mut port = serial::open(path).map_err(|e| e.to_string())?;
    status_on(&mut port)
}

/// `M105` for temperatures and `M27` for a print from the SD card.
pub(super) fn status_on(port: &mut dyn Port) -> Result<Telemetry, String> {
    let temps = ask(port, "M105", REPLY).map_err(|e| e.why().to_string())?;
    let sd = ask(port, "M27", REPLY).map_err(|e| e.why().to_string())?;
    let bytes = sd
        .split("SD printing byte ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| {
            let (at, all) = s.split_once('/')?;
            Some((at.parse::<f64>().ok()?, all.parse::<f64>().ok()?))
        });
    // Marlin reports a paused SD print as "Not SD printing" too, so only
    // that exact answer with cold targets reads as idle.
    let temp = |mark: &str| temp(&temps, mark);
    let (nozzle, bed) = (temp("T:"), temp("B:"));
    let hot = [nozzle, bed].iter().flatten().any(|t| t.target > 0.0);
    let state = match bytes {
        Some((at, all)) if at < all => JobState::Printing,
        Some(_) => JobState::Complete,
        None if sd.contains("Not SD printing") && !hot => JobState::Idle,
        None => JobState::Unknown,
    };
    Ok(Telemetry {
        progress_pct: bytes
            .filter(|(_, all)| *all > 0.0)
            .map(|(at, all)| (at / all * 100.0) as f32),
        nozzle,
        bed,
        ..Telemetry::new(state)
    })
}

/// `T:201.3 /210.0` after `mark`.
fn temp(reply: &str, mark: &str) -> Option<Temp> {
    let mut words = reply
        .split_whitespace()
        .skip_while(|w| !w.starts_with(mark));
    let now = words.next()?.strip_prefix(mark)?.parse().ok()?;
    let target = words.next()?.strip_prefix('/')?.parse().ok()?;
    Some(Temp { now, target })
}

/// Start `file` from the SD card. Marlin answers `ok` to a file it can't
/// open too, so only its own "File selected" leads to a start.
/// `stop` calls it off up to the start itself.
pub(super) fn start(
    path: &Path,
    file: &str,
    wait: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<(), ControlError> {
    let mut port = serial::open(path).map_err(|e| ControlError::not_sent(e.to_string()))?;
    start_on(&mut port, file, wait, stop)
}

pub(super) fn start_on(
    port: &mut dyn Port,
    file: &str,
    wait: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<(), ControlError> {
    let missing = || ControlError::refused(format!("{file} did not open on the SD card"));
    ask(port, "M115", REPLY).map_err(|e| ControlError::not_sent(e.why()))?;
    let opened = ask(port, &format!("M23 {file}"), wait).map_err(|_| missing())?;
    if !opened.contains("File selected") {
        return Err(missing());
    }
    if stop() {
        return Err(ControlError::not_sent("it was stopped first"));
    }
    ask(port, "M24", wait).map(drop).map_err(maybe_ran)
}

/// A line that was written may have run in part before Marlin's error.
fn maybe_ran(e: ControlError) -> ControlError {
    match e {
        ControlError::Refused(why) => ControlError::Unknown(why),
        other => other,
    }
}

/// Run `lines` in order, each once. Ends at the first that is not confirmed,
/// or when `stop` says so.
pub(super) fn run(
    path: &Path,
    lines: &[&str],
    wait: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<(), ControlError> {
    let mut port = serial::open(path).map_err(|e| ControlError::not_sent(e.to_string()))?;
    run_on(&mut port, lines, wait, stop)
}

pub(super) fn run_on(
    port: &mut dyn Port,
    lines: &[&str],
    wait: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<(), ControlError> {
    // A board that just reset drops what it hears first.
    ask(port, "M115", REPLY).map_err(|e| ControlError::not_sent(e.why()))?;
    for (nth, line) in lines.iter().enumerate() {
        match (stop(), nth) {
            (true, 0) => return Err(ControlError::not_sent("it was stopped first")),
            (true, _) => return Err(ControlError::unknown("it was stopped part way")),
            _ => ask(port, line, wait).map(drop).map_err(maybe_ran)?,
        }
    }
    Ok(())
}
