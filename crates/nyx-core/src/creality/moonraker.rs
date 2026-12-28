//! Moonraker (`:7125`): K2 Plus, rooted K1.

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde_json::Value;

use super::http::{encode, get};
use super::telemetry::{base_name, num, BoxStatus, ExcludeObject, JobState, Telemetry, Temp};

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
        "/printer/objects/query?webhooks&print_stats&display_status&virtual_sdcard&extruder&heater_bed&heater_generic%20chamber_heater&exclude_object&box",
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
        chamber: temp("heater_generic chamber_heater"),
        message: stats
            .get("message")
            .or_else(|| status.pointer("/webhooks/state_message").filter(|_| !ready))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string),
        exclude_object: parse_exclude_object(status),
        box_status: parse_box_status(status),
        ..Telemetry::new(job)
    })
}

fn non_empty_string(v: &Value) -> Option<String> {
    let s = v.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn string_or_scalar(v: &Value) -> Option<String> {
    if let Some(s) = non_empty_string(v) {
        return Some(s);
    }
    let n = num(v)?;
    if n.fract() == 0.0 && n.abs() < 1e15 {
        Some(format!("{}", n as i64))
    } else {
        Some(n.to_string())
    }
}

fn parse_exclude_object(status: &Value) -> Option<ExcludeObject> {
    let obj = status.get("exclude_object")?.as_object()?;
    let objects: Vec<String> = obj
        .get("objects")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.get("name")
                        .and_then(non_empty_string)
                        .or_else(|| non_empty_string(item))
                })
                .collect()
        })
        .unwrap_or_default();
    let excluded: Vec<String> = obj
        .get("excluded_objects")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(non_empty_string).collect())
        .unwrap_or_default();
    let current = obj.get("current_object").and_then(non_empty_string);
    if objects.is_empty() && excluded.is_empty() && current.is_none() {
        return None;
    }
    Some(ExcludeObject {
        objects,
        excluded,
        current,
    })
}

fn parse_box_status(status: &Value) -> Option<BoxStatus> {
    let box_val = status.get("box")?;
    let obj = box_val.as_object()?;
    let state = obj
        .get("state")
        .or_else(|| obj.get("box_state"))
        .or_else(|| obj.get("status"))
        .and_then(string_or_scalar);
    let active_slot = obj
        .get("active_slot")
        .or_else(|| obj.get("current_slot"))
        .or_else(|| obj.get("loaded_slot"))
        .or_else(|| obj.get("tn"))
        .or_else(|| obj.get("slot"))
        .and_then(string_or_scalar);
    let temp = obj
        .get("temp")
        .or_else(|| obj.get("temperature"))
        .or_else(|| obj.get("box_temp"))
        .and_then(num)
        .map(|n| n as f32);
    let humidity = obj
        .get("humidity")
        .or_else(|| obj.get("dry"))
        .or_else(|| obj.get("box_humidity"))
        .and_then(num)
        .map(|n| n as f32);
    let error = obj
        .get("err")
        .and_then(super::stock::format_error)
        .or_else(|| obj.get("error").and_then(super::stock::format_error))
        .or_else(|| super::stock::format_error(box_val));
    if state.is_none()
        && active_slot.is_none()
        && temp.is_none()
        && humidity.is_none()
        && error.is_none()
    {
        return None;
    }
    Some(BoxStatus {
        state,
        active_slot,
        temp,
        humidity,
        error,
    })
}

/// One named object, as a Moonraker request. An empty name would make Klipper
/// list objects, and extra syntax could add parameters or commands.
pub(super) fn exclude_object_path(name: &str) -> Result<String, super::control::ControlError> {
    let plain = !name.is_empty()
        && name.len() <= 200
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '(' | ')' | ' '));
    if !plain || name.trim() != name {
        return Err(super::control::ControlError::refused(format!(
            "the object name {:?} can't be sent safely. Exclude it at the printer",
            name.chars().take(80).collect::<String>()
        )));
    }
    let script = if name.contains(' ') {
        format!("EXCLUDE_OBJECT NAME=\"{name}\"")
    } else {
        format!("EXCLUDE_OBJECT NAME={name}")
    };
    Ok(format!("/printer/gcode/script?script={}", encode(&script)))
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

/// The jobs Moonraker kept, newest first. `None` when it keeps none.
pub(super) fn history(
    ip: IpAddr,
    port: u16,
    key: Option<&str>,
    limit: usize,
) -> Option<Vec<Value>> {
    get(
        ip,
        port,
        &format!("/server/history/list?limit={limit}&order=desc"),
        key,
    )?
    .pointer("/result/jobs")?
    .as_array()
    .cloned()
}

pub(super) fn past_job(ip: IpAddr, port: u16, key: Option<&str>, id: &str) -> Option<Value> {
    let id = super::http::encode(id);
    get(ip, port, &format!("/server/history/job?uid={id}"), key)?
        .pointer("/result/job")
        .cloned()
}

pub(super) fn totals(ip: IpAddr, port: u16, key: Option<&str>) -> Option<Value> {
    get(ip, port, "/server/history/totals", key)?
        .get("result")
        .cloned()
}

/// Active CFS slot map from Moonraker `result.status.box.map`, when present.
pub(super) fn box_map(
    ip: IpAddr,
    port: u16,
    key: Option<&str>,
) -> Option<BTreeMap<String, String>> {
    let body = get(ip, port, "/printer/objects/query?box", key)?;
    parse_box_map(&body)
}

pub(super) fn parse_box_map(body: &Value) -> Option<BTreeMap<String, String>> {
    let map = body.pointer("/result/status/box/map")?.as_object()?;
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        if let Some(val) = string_or_scalar(v) {
            out.insert(key.to_string(), val);
        }
    }
    Some(out)
}
