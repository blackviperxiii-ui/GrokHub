//! Halot resin printers (`:18188`): status, pause and stop.
//!
//! Every request carries a token made from the password on the printer's
//! screen. This does not work the token out; the person saves it.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::control::ControlError;
use super::stock::JsonSocket;
use super::telemetry::{base_name, num, JobState, Telemetry};

const REPLY: Duration = Duration::from_secs(3);
const STATUS: &str = "GET_PRINT_STATUS";

fn ask(ip: IpAddr, port: u16, token: Option<&str>) -> Result<Map<String, Value>, String> {
    let mut ws = JsonSocket::open(ip, port)?;
    ws.send(&json!({"cmd": STATUS, "token": token.unwrap_or("")}))?;
    ws.next(Instant::now() + REPLY)?
        .ok_or_else(|| "The printer sent no status.".to_string())
}

fn wrong_token(reply: &Map<String, Value>) -> bool {
    reply.values().any(|v| v.as_str() == Some("TOKEN_ERROR"))
}

pub(super) fn answers(ip: IpAddr, port: u16, token: Option<&str>) -> bool {
    ask(ip, port, token).is_ok_and(|r| r.contains_key("printStatus") || wrong_token(&r))
}

pub(super) fn status(ip: IpAddr, port: u16, token: Option<&str>) -> Result<Telemetry, String> {
    let reply = ask(ip, port, token)?;
    if wrong_token(&reply) {
        return Err("This Halot printer wants its access token, or the saved one is wrong.".into());
    }
    Ok(parse(&reply))
}

fn parse(reply: &Map<String, Value>) -> Telemetry {
    let count = |key: &str| reply.get(key).and_then(num).map(|n| n as u32);
    let job = match reply.get("printStatus").and_then(Value::as_str) {
        Some("PRINT_GENERAL") => JobState::Idle,
        Some("PRINT_PROCESSING" | "PRINT_ING" | "PRINTING") => JobState::Printing,
        Some("PRINT_PAUSE") => JobState::Paused,
        Some("PRINT_STOP") => JobState::Stopped,
        Some("PRINT_COMPLETE") => JobState::Complete,
        _ => JobState::Unknown,
    };
    let (layer, layers) = (count("curSliceLayer"), count("sliceLayerCount"));
    Telemetry {
        file: reply
            .get("filename")
            .and_then(Value::as_str)
            .and_then(base_name),
        progress_pct: layer
            .zip(layers)
            .filter(|(_, all)| *all > 0)
            .map(|(at, all)| at as f32 * 100.0 / all as f32),
        eta_secs: reply
            .get("printRemainTime")
            .and_then(num)
            .filter(|s| *s > 0.0)
            .map(|s| s as u64),
        layer,
        layers,
        ..Telemetry::new(job)
    }
}

/// Send `PRINT_PAUSE` or `PRINT_STOP` once. The printer echoes a command it
/// took.
pub(super) fn command(
    ip: IpAddr,
    port: u16,
    token: Option<&str>,
    cmd: &str,
) -> Result<(), ControlError> {
    let mut ws = JsonSocket::open(ip, port).map_err(ControlError::not_sent)?;
    ws.send(&json!({"cmd": cmd, "token": token.unwrap_or("")}))
        .map_err(ControlError::unknown)?;
    match ws.next(Instant::now() + REPLY) {
        Ok(Some(r)) if wrong_token(&r) => Err(ControlError::refused(
            "the printer refused its access token",
        )),
        Ok(Some(r)) if r.get("status").and_then(Value::as_str) == Some(cmd) => Ok(()),
        _ => Err(ControlError::unknown("the printer did not confirm it")),
    }
}
