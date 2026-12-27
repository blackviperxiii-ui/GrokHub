//! Moonraker (`:7125`): K2 Plus, rooted K1.

use std::net::IpAddr;

use serde_json::Value;

use super::http::{encode, get};
use super::telemetry::{base_name, num, JobState, Telemetry, Temp};

pub(super) fn answers(ip: IpAddr, port: u16, key: Option<&str>) -> bool {
    get(ip, port, "/server/info", key).is_some_and(|v| {
        v.pointer("/result/klippy_state")
            .is_some_and(Value::is_string)
    })
}

/// The computer's name, to tell apart printers that give no other.
pub(super) fn hostname(ip: IpAddr, port: u16, key: Option<&str>) -> Option<String> {
    let info = get(ip, port, "/printer/info", key)?;
    let name = info.pointer("/result/hostname")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

pub(super) fn status(ip: IpAddr, port: u16, key: Option<&str>) -> Option<Telemetry> {
    parse(&get(
        ip,
        port,
        "/printer/objects/query?webhooks&print_stats&display_status&virtual_sdcard&extruder&heater_bed",
        key,
    )?)
}

fn parse(body: &Value) -> Option<Telemetry> {
    let status = body.pointer("/result/status")?;
    let stats = status.get("print_stats")?;
    let ready = status.pointer("/webhooks/state").and_then(Value::as_str) == Some("ready");
    let job = match stats.get("state").and_then(Value::as_str) {
        _ if !ready => JobState::Error,
        Some("standby") => JobState::Idle,
        Some("printing") => JobState::Printing,
        Some("paused") => JobState::Paused,
        Some("complete") => JobState::Complete,
        Some("cancelled") => JobState::Stopped,
        // Klipper is ready, so this is how the last print ended.
        Some("error") => JobState::Stopped,
        _ => JobState::Unknown,
    };
    let temp = |heater: &str| {
        let h = status.get(heater)?;
        Some(Temp {
            now: num(h.get("temperature")?)? as f32,
            target: num(h.get("target")?)? as f32,
        })
    };
    let layer = |key: &str| {
        stats
            .pointer(&format!("/info/{key}"))
            .and_then(num)
            .map(|n| n as u32)
    };
    let progress = status
        .pointer("/display_status/progress")
        .or_else(|| status.pointer("/virtual_sdcard/progress"))
        .and_then(num);
    Some(Telemetry {
        file: stats
            .get("filename")
            .and_then(Value::as_str)
            .and_then(base_name),
        progress_pct: progress.map(|p| (p * 100.0) as f32),
        layer: layer("current_layer"),
        layers: layer("total_layer"),
        nozzle: temp("extruder"),
        bed: temp("heater_bed"),
        message: stats
            .get("message")
            .or_else(|| status.pointer("/webhooks/state_message").filter(|_| !ready))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string),
        ..Telemetry::new(job)
    })
}

/// What Moonraker read from the sliced file `name`, or `None` when the
/// printer has no such file.
pub(super) fn file(ip: IpAddr, port: u16, key: Option<&str>, name: &str) -> Option<Value> {
    get(
        ip,
        port,
        &format!("/server/files/metadata?filename={}", encode(name)),
        key,
    )?
    .get("result")
    .cloned()
}

/// The folder sliced files are kept in, as the printer itself names it.
pub(super) fn gcode_root(ip: IpAddr, port: u16, key: Option<&str>) -> Option<String> {
    let roots = get(ip, port, "/server/files/roots", key)?;
    let root = roots
        .get("result")?
        .as_array()?
        .iter()
        .find(|r| r.get("name").and_then(Value::as_str) == Some("gcodes"))?;
    let path = root.get("path")?.as_str()?.trim_end_matches('/');
    path.starts_with('/').then(|| path.to_string())
}
