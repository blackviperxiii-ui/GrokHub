//! OctoPrint in front of a USB printer.

use std::net::IpAddr;

use serde_json::Value;

use super::http::get;
use super::telemetry::{num, JobState, Telemetry, Temp};

pub(super) fn answers(ip: IpAddr, port: u16, key: Option<&str>) -> bool {
    get(ip, port, "/api/version", key).is_some_and(|v| {
        v.get("text")
            .and_then(Value::as_str)
            .is_some_and(|t| t.contains("OctoPrint"))
    })
}

pub(super) fn status(ip: IpAddr, port: u16, key: Option<&str>) -> Option<Telemetry> {
    let Some(printer) = get(ip, port, "/api/printer?exclude=sd", key) else {
        // OctoPrint refuses `/api/printer` after a fault; `/api/job` still says why.
        return faulted(&get(ip, port, "/api/job", key)?);
    };
    let job = get(ip, port, "/api/job", key).unwrap_or_default();
    parse(&printer, &job)
}

/// The fault an `/api/job` answer reports, when it reports one.
fn faulted(job: &Value) -> Option<Telemetry> {
    use crate::print_alerts::{parse_octoprint_job, PrintState};
    let status = parse_octoprint_job(&job.to_string())?;
    let fault = matches!(status.state, PrintState::Error | PrintState::Filament);
    (fault && !status.cancelled).then(|| Telemetry {
        file: status.filename,
        progress_pct: status.progress_pct,
        message: status.message,
        ..Telemetry::new(JobState::Error)
    })
}

fn parse(printer: &Value, job: &Value) -> Option<Telemetry> {
    let flags = printer.pointer("/state/flags")?;
    let on = |flag: &str| flags.get(flag).and_then(Value::as_bool) == Some(true);
    let done = job.pointer("/progress/completion").and_then(num);
    let state = if on("error") || on("closedOrError") {
        JobState::Error
    } else if on("pausing") || on("cancelling") || on("resuming") || on("finishing") {
        JobState::Preparing
    } else if on("paused") {
        JobState::Paused
    } else if on("printing") {
        JobState::Printing
    } else if on("ready") {
        if done >= Some(100.0) {
            JobState::Complete
        } else {
            JobState::Idle
        }
    } else {
        JobState::Unknown
    };
    let temp = |tool: &str| {
        let t = printer.pointer(&format!("/temperature/{tool}"))?;
        Some(Temp {
            now: num(t.get("actual")?)? as f32,
            target: t.get("target").and_then(num).unwrap_or(0.0) as f32,
        })
    };
    Some(Telemetry {
        file: job
            .pointer("/job/file/name")
            .and_then(Value::as_str)
            .map(str::to_string),
        progress_pct: done.map(|p| p as f32),
        eta_secs: job
            .pointer("/progress/printTimeLeft")
            .and_then(num)
            .map(|s| s as u64),
        nozzle: temp("tool0"),
        bed: temp("bed"),
        ..Telemetry::new(state)
    })
}

/// OctoPrint's record of the sliced file `name`, when it has one.
pub(super) fn file(ip: IpAddr, port: u16, key: Option<&str>, name: &str) -> Option<Value> {
    get(
        ip,
        port,
        &format!("/api/files/local/{}", super::http::encode(name)),
        key,
    )
}
