//! The fleet's HTTP: one request to a printer on this network, never retried.

use std::io::Read;
use std::net::IpAddr;
use std::time::Duration;

use serde_json::Value;

use super::control::ControlError;
use crate::http::{self, Error, TransportKind};

const CONNECT: Duration = Duration::from_millis(800);
const READ: Duration = Duration::from_secs(5);
/// Moonraker answers a command once it is done, homing and pausing included.
const ACT: Duration = Duration::from_secs(60);
/// A large sliced file over Wi-Fi.
const UPLOAD: Duration = Duration::from_secs(600);
const BODY_CAP: u64 = 4 * 1024 * 1024;

fn agent(overall: Duration) -> http::Agent {
    // No redirects: a redirect could carry the request (and an API key) off
    // this network.
    http::agent(http::Opts {
        connect: CONNECT,
        read: Some(overall),
        overall: Some(overall),
        redirects: 0,
        ..http::Opts::default()
    })
}

fn url(ip: IpAddr, port: u16, path: &str) -> String {
    match ip {
        IpAddr::V4(v4) => format!("http://{v4}:{port}{path}"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}{path}"),
    }
}

/// `path`'s JSON body, or `None` for no answer, a 3xx/4xx/5xx or not JSON.
pub(super) fn get(ip: IpAddr, port: u16, path: &str, key: Option<&str>) -> Option<Value> {
    let mut req = agent(READ).get(&url(ip, port, path));
    if let Some(key) = key {
        req = req.header("X-Api-Key", key);
    }
    let resp = req.call().ok()?;
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    let mut body = String::new();
    resp.into_reader()
        .take(BODY_CAP)
        .read_to_string(&mut body)
        .ok()?;
    serde_json::from_str(&body).ok()
}

/// Copy `path`'s body to `out`, up to `cap` bytes. Returns how many.
pub(super) fn copy(
    ip: IpAddr,
    port: u16,
    path: &str,
    key: Option<&str>,
    cap: u64,
    out: &mut dyn std::io::Write,
) -> Result<u64, String> {
    let mut req = agent(UPLOAD).get(&url(ip, port, path));
    if let Some(key) = key {
        req = req.header("X-Api-Key", key);
    }
    let resp = req
        .call()
        .map_err(|_| "The printer didn't send the file.".to_string())?;
    if !(200..300).contains(&resp.status()) {
        return Err("The printer didn't send the file.".into());
    }
    let copied = std::io::copy(&mut resp.into_reader().take(cap + 1), out)
        .map_err(|e| format!("The file didn't copy: {e}"))?;
    if copied > cap {
        return Err("That file is too large to copy.".into());
    }
    Ok(copied)
}

/// What a printer's `GET /info` says about itself.
#[derive(Default)]
pub(super) struct Info {
    pub mac: Option<String>,
    pub model: Option<String>,
}

pub(super) fn info(ip: IpAddr, port: u16) -> Info {
    let body = get(ip, port, "/info", None).unwrap_or_default();
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Info {
        mac: text("mac").map(|m| m.to_ascii_lowercase()),
        model: text("model"),
    }
}

/// POST once. An answer that never came may still have been acted on.
pub(super) fn post(
    ip: IpAddr,
    port: u16,
    path: &str,
    key: Option<&str>,
    body: Option<&Value>,
) -> Result<(), ControlError> {
    let mut req = agent(ACT).post(&url(ip, port, path));
    if let Some(key) = key {
        req = req.header("X-Api-Key", key);
    }
    let sent = match body {
        Some(body) => req.send_json(body),
        None => req.send_bytes(&[]),
    };
    answered(sent.map(|r| r.status()))
}

/// Send `bytes` as the `file` part of a form, with `fields` beside it.
pub(super) fn upload(
    ip: IpAddr,
    port: u16,
    path: &str,
    key: Option<&str>,
    fields: &[(&str, &str)],
    name: &str,
    bytes: &[u8],
) -> Result<(), ControlError> {
    let mut mark = [0u8; 16];
    getrandom::fill(&mut mark).map_err(|e| ControlError::not_sent(e.to_string()))?;
    let mark = format!("nyx-{}", hex::encode(mark));
    let mut body = Vec::with_capacity(bytes.len() + 1024);
    for (field, value) in fields {
        body.extend_from_slice(
            format!(
                "--{mark}\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{mark}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{mark}--\r\n").as_bytes());
    let mut req = agent(UPLOAD).post(&url(ip, port, path)).header(
        "Content-Type",
        &format!("multipart/form-data; boundary={mark}"),
    );
    if let Some(key) = key {
        req = req.header("X-Api-Key", key);
    }
    answered(req.send_bytes(&body).map(|r| r.status()))
}

fn answered(sent: Result<u16, Error>) -> Result<(), ControlError> {
    match sent {
        Ok(200..=299) => Ok(()),
        Ok(code) => Err(ControlError::refused(format!(
            "the printer answered HTTP {code}"
        ))),
        // Turned away at the door: wrong address, key or state.
        Err(Error::Status { code, .. }) if matches!(code, 401 | 403 | 404 | 409) => Err(
            ControlError::refused(format!("the printer refused it (HTTP {code})")),
        ),
        // Klipper answers an error after the lines before it already ran.
        Err(Error::Status { code, body, .. }) => Err(ControlError::unknown(format!(
            "the printer answered with an error (HTTP {code}): {}",
            body.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(200)
                .collect::<String>()
        ))),
        Err(Error::Transport {
            kind: TransportKind::Dns | TransportKind::Connect,
            ..
        }) => Err(ControlError::not_sent("the printer did not answer")),
        Err(Error::Transport { .. }) => Err(ControlError::unknown(
            "the printer took the request and never answered",
        )),
    }
}

/// `raw` as one path segment or query value.
pub(super) fn encode(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
