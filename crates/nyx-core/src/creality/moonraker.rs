//! Moonraker (`:7125`): K2 Plus, rooted K1.

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde_json::Value;

use super::control::{fan_percent_to_pwm, stock_fan_gcode, Fan};
use super::http::{encode, get};
use super::telemetry::{
    base_name, num, BoxStatus, ControlCapabilities, ExcludeObject, Fans, JobState, Telemetry, Temp,
};

const BASE_OBJECTS: [&str; 9] = [
    "webhooks",
    "print_stats",
    "display_status",
    "virtual_sdcard",
    "extruder",
    "heater_bed",
    "heater_generic chamber_heater",
    "exclude_object",
    "box",
];

const FALLBACK_FAN_OBJECTS: [&str; 9] = [
    "fan",
    "output_pin fan0",
    "output_pin fan1",
    "output_pin fan2",
    "fan_generic aux",
    "fan_generic auxiliary",
    "fan_generic chamber",
    "fan_generic case",
    "fan_generic exhaust",
];

const PART_GENERIC_NAMES: [&str; 5] = ["part", "part_fan", "model", "model_fan", "fan0"];
const CASE_GENERIC_NAMES: [&str; 9] = [
    "case",
    "case_fan",
    "chamber",
    "chamber_fan",
    "exhaust",
    "exhaust_fan",
    "back_fan",
    "filter",
    "fan1",
];
const AUX_GENERIC_NAMES: [&str; 7] = [
    "aux",
    "aux_fan",
    "auxiliary",
    "auxiliary_fan",
    "side",
    "side_fan",
    "fan2",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MoonrakerFan {
    Standard,
    OutputPin(u8),
    Generic(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct FanTargets {
    pub part: Option<MoonrakerFan>,
    pub aux: Option<MoonrakerFan>,
    pub case: Option<MoonrakerFan>,
}

impl FanTargets {
    fn get(&self, fan: Fan) -> Option<&MoonrakerFan> {
        match fan {
            Fan::Part => self.part.as_ref(),
            Fan::Aux => self.aux.as_ref(),
            Fan::Case => self.case.as_ref(),
        }
    }
}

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

fn is_valid_generic_fan_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn query_path(fan_objects: &[String]) -> String {
    let mut parts: Vec<String> = BASE_OBJECTS.iter().map(|s| encode(s)).collect();
    parts.push(encode("gcode_move"));
    for obj in fan_objects {
        parts.push(encode(obj));
    }
    format!("/printer/objects/query?{}", parts.join("&"))
}

fn discover_fan_objects(ip: IpAddr, port: u16, key: Option<&str>) -> Vec<String> {
    let listed = get(ip, port, "/printer/objects/list", key)
        .and_then(|v| v.pointer("/result/objects")?.as_array().cloned());
    if let Some(objects) = listed {
        let mut found = Vec::new();
        for item in objects {
            let Some(name) = item.as_str() else {
                continue;
            };
            let keep = name == "fan"
                || matches!(
                    name,
                    "output_pin fan0" | "output_pin fan1" | "output_pin fan2"
                )
                || name
                    .strip_prefix("fan_generic ")
                    .is_some_and(is_valid_generic_fan_name);
            if keep {
                found.push(name.to_string());
            }
        }
        return found;
    }
    FALLBACK_FAN_OBJECTS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn query_status(ip: IpAddr, port: u16, key: Option<&str>) -> Option<Value> {
    let fans = discover_fan_objects(ip, port, key);
    get(ip, port, &query_path(&fans), key)
}

pub(super) fn status(ip: IpAddr, port: u16, key: Option<&str>) -> Option<Telemetry> {
    parse(&query_status(ip, port, key)?)
}

pub(super) fn fan_gcode(ip: IpAddr, port: u16, key: Option<&str>, fan: Fan, percent: u8) -> String {
    let target = query_status(ip, port, key)
        .and_then(|body| parse_with_fans(&body))
        .and_then(|(_, targets)| targets.get(fan).cloned());
    fan_gcode_from_target(fan, target.as_ref(), percent)
}

pub(super) fn fan_gcode_from_target(
    fan: Fan,
    target: Option<&MoonrakerFan>,
    percent: u8,
) -> String {
    let pct = percent.min(100);
    match target {
        Some(MoonrakerFan::Standard) => format!("M106 S{}", fan_percent_to_pwm(pct)),
        Some(MoonrakerFan::OutputPin(idx)) => format!("M106 P{idx} S{}", fan_percent_to_pwm(pct)),
        Some(MoonrakerFan::Generic(name)) if is_valid_generic_fan_name(name) => {
            format!(
                "SET_FAN_SPEED FAN={name} SPEED={:.2}",
                f32::from(pct) / 100.0
            )
        }
        _ => stock_fan_gcode(fan, pct),
    }
}

fn frac_to_pct(v: &Value) -> Option<u8> {
    let f = num(v)?;
    (f.is_finite() && (0.0..=1.0).contains(&f)).then(|| (f * 100.0).round() as u8)
}

fn find_generic_fan(
    status: &serde_json::Map<String, Value>,
    names: &[&str],
) -> Option<(u8, MoonrakerFan)> {
    for (key, value) in status {
        let Some(name) = key.strip_prefix("fan_generic ") else {
            continue;
        };
        if !is_valid_generic_fan_name(name) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if names.contains(&lower.as_str()) {
            if let Some(pct) = value.get("speed").and_then(frac_to_pct) {
                return Some((pct, MoonrakerFan::Generic(name.to_string())));
            }
        }
    }
    None
}

fn parse_fans(status: &serde_json::Map<String, Value>) -> (Fans, FanTargets) {
    let output_pin = |idx: u8| -> Option<(u8, MoonrakerFan)> {
        let key = format!("output_pin fan{idx}");
        let pct = status.get(&key)?.get("value").and_then(frac_to_pct)?;
        Some((pct, MoonrakerFan::OutputPin(idx)))
    };
    let standard = status
        .get("fan")
        .and_then(|v| v.get("speed"))
        .and_then(frac_to_pct)
        .map(|pct| (pct, MoonrakerFan::Standard));

    let part = output_pin(0)
        .or(standard)
        .or_else(|| find_generic_fan(status, &PART_GENERIC_NAMES));
    let case = output_pin(1).or_else(|| find_generic_fan(status, &CASE_GENERIC_NAMES));
    let aux = output_pin(2).or_else(|| find_generic_fan(status, &AUX_GENERIC_NAMES));

    let fans = Fans {
        part: part.as_ref().map(|(pct, _)| *pct),
        aux: aux.as_ref().map(|(pct, _)| *pct),
        case: case.as_ref().map(|(pct, _)| *pct),
    };
    let targets = FanTargets {
        part: part.map(|(_, t)| t),
        aux: aux.map(|(_, t)| t),
        case: case.map(|(_, t)| t),
    };
    (fans, targets)
}

#[cfg(test)]
pub(super) fn parse(body: &Value) -> Option<Telemetry> {
    parse_with_fans(body).map(|(telemetry, _)| telemetry)
}

#[cfg(not(test))]
fn parse(body: &Value) -> Option<Telemetry> {
    parse_with_fans(body).map(|(telemetry, _)| telemetry)
}

pub(super) fn parse_with_fans(body: &Value) -> Option<(Telemetry, FanTargets)> {
    let status = body.pointer("/result/status")?;
    let status_map = status.as_object()?;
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
    let speed_pct = status
        .pointer("/gcode_move/speed_factor")
        .and_then(num)
        .filter(|v| *v >= 0.0)
        .map(|f| (f * 100.0).round().min(999.0) as u16);
    let flow_pct = status
        .pointer("/gcode_move/extrude_factor")
        .and_then(num)
        .filter(|v| *v >= 0.0)
        .map(|f| (f * 100.0).round().min(999.0) as u16);
    let (fans, targets) = parse_fans(status_map);
    let capabilities = ControlCapabilities {
        fan_percent: fans.part.is_some() || fans.aux.is_some() || fans.case.is_some(),
        part_fan: fans.part.is_some(),
        aux_fan: fans.aux.is_some(),
        case_fan: fans.case.is_some(),
        speed: speed_pct.is_some(),
        flow: flow_pct.is_some(),
    };
    let telemetry = Telemetry {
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
        fans,
        speed_pct,
        flow_pct,
        capabilities,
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
    };
    Some((telemetry, targets))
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
