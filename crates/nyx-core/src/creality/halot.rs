//! Halot resin printers (`:18188`): status, LAN upload, start, pause and stop.
//!
//! Confirmed on Halot One, Sky and R6. Mage and Mage S upload is inferred from
//! the same port and command words. Halot X1 is unverified.
//!
//! Do not send `GET_PRINT_FILE_LIST`, `CMD_DISCOVER` or UDP discovery: no
//! public source records those payloads.
//!
//! On CL-60 / Halot One, `START_FILE` deletes existing `.cxdlp`, `.cxline`
//! and `.bak` files in the transfer directory.
//!
//! Status keeps the firmware spelling `PRINT_STOPING`.
//!
//! A saved key that is 1–8 ASCII is the screen password. Anything else is
//! treated as an already computed token.

use std::io::Write;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use base64::Engine;
use des::cipher::{BlockCipherEncrypt, KeyInit};
use des::Des;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde_json::{json, Map, Value};

use super::control::ControlError;
use super::stock::JsonSocket;
use super::telemetry::{base_name, num, JobState, Telemetry};

const REPLY: Duration = Duration::from_secs(3);
const CHUNK_WAIT: Duration = Duration::from_secs(15);
const CHUNK: usize = 1024 * 1024;
const STATUS: &str = "GET_PRINT_STATUS";
const DES_KEY: &[u8; 8] = b"a85e9d68";
const LONG_TAIL: [u8; 8] = [0xAC, 0x47, 0xB0, 0x02, 0x88, 0x15, 0x6E, 0x5C];

fn tokens(key: Option<&str>) -> Vec<String> {
    let Some(key) = key.filter(|k| !k.is_empty()) else {
        return vec![String::new()];
    };
    if (1..=8).contains(&key.len()) && key.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        let mut out = vec![token(key, false)];
        if key.len() > 4 {
            out.push(token(key, true));
        }
        out
    } else {
        vec![key.to_string()]
    }
}

fn token(password: &str, long: bool) -> String {
    let mut padded = password.as_bytes().to_vec();
    let pad = 8 - (padded.len() % 8);
    padded.extend(std::iter::repeat_n(pad as u8, pad));
    let cipher = Des::new(DES_KEY.into());
    for block in padded.as_chunks_mut::<8>().0 {
        cipher.encrypt_block(block.into());
    }
    let mut raw = padded[..8].to_vec();
    if long {
        raw.extend_from_slice(&LONG_TAIL);
    }
    base64::engine::general_purpose::STANDARD.encode(raw)
}

fn with_token(
    key: Option<&str>,
    mut ask: impl FnMut(&str) -> Result<Map<String, Value>, String>,
) -> Result<Map<String, Value>, String> {
    let mut last = None;
    for token in tokens(key) {
        let reply = ask(&token)?;
        if !wrong_token(&reply) {
            return Ok(reply);
        }
        last = Some(reply);
    }
    last.ok_or_else(|| "The printer sent no status.".to_string())
        .and_then(|r| {
            if wrong_token(&r) {
                Err("This Halot printer wants its access token, or the saved one is wrong.".into())
            } else {
                Ok(r)
            }
        })
}

fn ask_status(ip: IpAddr, port: u16, token: &str) -> Result<Map<String, Value>, String> {
    let mut ws = JsonSocket::open(ip, port)?;
    ws.send(&json!({"cmd": STATUS, "token": token}))?;
    ws.next(Instant::now() + REPLY)?
        .ok_or_else(|| "The printer sent no status.".to_string())
}

fn wrong_token(reply: &Map<String, Value>) -> bool {
    reply.values().any(|v| v.as_str() == Some("TOKEN_ERROR"))
}

pub(super) fn answers(ip: IpAddr, port: u16, token: Option<&str>) -> bool {
    let mut saw_halot = false;
    for candidate in tokens(token) {
        let Ok(reply) = ask_status(ip, port, &candidate) else {
            continue;
        };
        if reply.contains_key("printStatus") || wrong_token(&reply) {
            saw_halot = true;
        }
        if !wrong_token(&reply) && reply.contains_key("printStatus") {
            return true;
        }
    }
    saw_halot
}

pub(super) fn status(ip: IpAddr, port: u16, token: Option<&str>) -> Result<Telemetry, String> {
    let reply = with_token(token, |t| ask_status(ip, port, t))?;
    Ok(parse(&reply))
}

fn parse(reply: &Map<String, Value>) -> Telemetry {
    let count = |key: &str| reply.get(key).and_then(num).map(|n| n as u32);
    let job = match reply.get("printStatus").and_then(Value::as_str) {
        Some("PRINT_GENERAL") => JobState::Idle,
        Some("PRINT_PROCESSING" | "PRINT_ING" | "PRINTING") => JobState::Printing,
        Some("PRINT_PAUSE") => JobState::Paused,
        Some("PRINT_STOP") => JobState::Stopped,
        Some("PRINT_COMPLETE" | "PRINT_END") => JobState::Complete,
        Some("PRINT_STOPING" | "PRINT_COMPLETING") => JobState::Preparing,
        Some("PRINT_FAIL") => JobState::Error,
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
    key: Option<&str>,
    cmd: &str,
) -> Result<(), ControlError> {
    command_with(ip, port, key, cmd, None)
}

pub(super) fn start_print(
    ip: IpAddr,
    port: u16,
    key: Option<&str>,
    filename: &str,
) -> Result<(), ControlError> {
    command_with(ip, port, key, "START_PRINT", Some(filename))
}

fn command_with(
    ip: IpAddr,
    port: u16,
    key: Option<&str>,
    cmd: &str,
    filename: Option<&str>,
) -> Result<(), ControlError> {
    let mut last = ControlError::unknown("the printer did not confirm it");
    for token in tokens(key) {
        let mut body = json!({"cmd": cmd, "token": token});
        if let Some(filename) = filename {
            body["filename"] = json!(filename);
        }
        let mut ws = JsonSocket::open(ip, port).map_err(ControlError::not_sent)?;
        ws.send(&body).map_err(ControlError::unknown)?;
        match ws.next(Instant::now() + REPLY) {
            Ok(Some(r)) if wrong_token(&r) => {
                last = ControlError::refused("the printer refused its access token");
            }
            Ok(Some(r)) if r.get("status").and_then(Value::as_str) == Some(cmd) => return Ok(()),
            Ok(Some(_)) if cmd == "START_PRINT" => return Ok(()),
            _ => return Err(ControlError::unknown("the printer did not confirm it")),
        }
    }
    Err(last)
}

pub(super) fn file_key(bytes: &[u8]) -> Result<String, ControlError> {
    if bytes.len() < 4 {
        return Err(ControlError::refused(
            "a Halot sliced file is at least 4 bytes",
        ));
    }
    let mut tail = [0u8; 4];
    tail.copy_from_slice(&bytes[bytes.len() - 4..]);
    let n = i32::from_le_bytes(tail);
    Ok(if n < 0 {
        format!("-{:x}", n.unsigned_abs())
    } else {
        format!("{n:x}")
    })
}

fn flag(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true") || s == "1",
        Some(other) => num(other) == Some(1.0),
        None => false,
    }
}

fn code(v: Option<&Value>) -> i64 {
    v.and_then(num).map(|n| n as i64).unwrap_or(-1)
}

fn qcompress(chunk: &[u8]) -> Result<Vec<u8>, ControlError> {
    let mut out = (chunk.len() as u32).to_be_bytes().to_vec();
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(chunk)
        .and_then(|_| enc.finish())
        .map(|z| {
            out.extend(z);
            out
        })
        .map_err(|_| ControlError::unknown("the file chunk could not be compressed"))
}

fn abort(ws: &mut JsonSocket, key: &str, name: &str) {
    let _ = ws.send(&json!({"cmd": "CANCEL_FILE", "key": key, "filename": name}));
    ws.close();
}

pub(super) fn resin_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".cxdlp", ".cxdlpv4", ".ctb"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

pub(super) fn validate_file(name: &str, bytes: &[u8]) -> Result<(), ControlError> {
    if !super::control::plain_name(name)
        || !resin_file(name)
        || name.trim() != name
        || name.len() > 100
    {
        return Err(ControlError::refused(
            "choose a .cxdlp, .cxdlpv4 or .ctb file with a name of up to 100 plain letters, digits, spaces and . _ - + ( )",
        ));
    }
    file_key(bytes).map(|_| ())
}

/// Copy a resin file. Starts nothing.
pub(super) fn upload(
    ip: IpAddr,
    port: u16,
    secret: Option<&str>,
    name: &str,
    bytes: &[u8],
) -> Result<(), ControlError> {
    upload_with_progress(ip, port, secret, name, bytes, &mut |_, _| {})
}

/// Copy a resin file, reporting the bytes the printer has acknowledged.
pub(super) fn upload_with_progress(
    ip: IpAddr,
    port: u16,
    secret: Option<&str>,
    name: &str,
    bytes: &[u8],
    progress: &mut dyn FnMut(usize, usize),
) -> Result<(), ControlError> {
    let key = file_key(bytes)?;
    let size = bytes.len().to_string();
    let mut ws = JsonSocket::open(ip, port).map_err(ControlError::not_sent)?;
    ws.send(&json!({"cmd": "VERSION_CHECK"}))
        .map_err(ControlError::not_sent)?;
    let version = ws
        .next(Instant::now() + REPLY)
        .map_err(ControlError::not_sent)?
        .ok_or_else(|| ControlError::not_sent("the printer sent no version"))?;
    if version.get("version").and_then(Value::as_str) != Some("1") {
        return Err(ControlError::refused(
            "the printer is not protocol version 1",
        ));
    }
    let mut start = json!({
        "cmd": "START_FILE",
        "filename": name,
        "key": key,
        "offset": "0",
        "size": size,
    });
    let mut reply = Map::new();
    for candidate in tokens(secret) {
        if !candidate.is_empty() {
            start["token"] = json!(candidate);
        }
        ws.send(&start).map_err(ControlError::unknown)?;
        reply = ws
            .next(Instant::now() + REPLY)
            .map_err(ControlError::unknown)?
            .ok_or_else(|| ControlError::unknown("the printer did not accept the file"))?;
        if !wrong_token(&reply) {
            break;
        }
    }
    if wrong_token(&reply) {
        abort(&mut ws, &key, name);
        return Err(ControlError::refused(
            "the printer refused its access token",
        ));
    }
    if code(reply.get("errorcode")) == 1 {
        abort(&mut ws, &key, name);
        return Err(ControlError::refused(
            "the printer is busy with another transfer",
        ));
    }
    if code(reply.get("errorcode")) != 0 {
        abort(&mut ws, &key, name);
        return Err(ControlError::refused("the printer refused the file"));
    }
    let compress = flag(reply.get("compress"));
    let mut sent = reply
        .get("offset")
        .and_then(num)
        .map(|n| n as usize)
        .unwrap_or(0);
    if sent > bytes.len() {
        abort(&mut ws, &key, name);
        return Err(ControlError::refused(
            "the printer asked to resume past the file",
        ));
    }
    progress(sent, bytes.len());
    while sent < bytes.len() {
        let end = (sent + CHUNK).min(bytes.len());
        let chunk = &bytes[sent..end];
        let frame = if compress {
            qcompress(chunk)?
        } else {
            chunk.to_vec()
        };
        if ws.send_binary(frame).is_err() {
            abort(&mut ws, &key, name);
            return Err(ControlError::unknown(
                "the printer closed during the transfer",
            ));
        }
        match ws.next(Instant::now() + CHUNK_WAIT) {
            Ok(Some(ack))
                if ack.get("cmd").and_then(Value::as_str) == Some("START_DATA")
                    && code(ack.get("errorcode")) == 0 =>
            {
                let received = ack
                    .get("received")
                    .and_then(num)
                    .map(|n| n as usize)
                    .unwrap_or(end);
                if received <= sent {
                    abort(&mut ws, &key, name);
                    return Err(ControlError::unknown("the printer did not take the chunk"));
                }
                sent = received.min(bytes.len());
                progress(sent, bytes.len());
            }
            _ => {
                abort(&mut ws, &key, name);
                return Err(ControlError::unknown(
                    "the printer did not confirm the chunk",
                ));
            }
        }
    }
    match ws.next(Instant::now() + CHUNK_WAIT) {
        Ok(Some(done))
            if done.get("cmd").and_then(Value::as_str) == Some("CHECK_DATA")
                && matches!(code(done.get("checkstate")), 0 | 1) =>
        {
            Ok(())
        }
        _ => {
            abort(&mut ws, &key, name);
            Err(ControlError::unknown("the printer did not check the file"))
        }
    }
}

#[cfg(test)]
mod token_tests {
    use super::{file_key, token};

    #[test]
    fn des_short_and_long_tokens_match_the_public_recipe() {
        assert_eq!(token("1234", false), "lTAPwGi4umM=");
        assert_eq!(token("12345", false), "dh0hxY3ELpI=");
        assert_eq!(token("12345", true), "dh0hxY3ELpKsR7ACiBVuXA==");
        assert_eq!(token("abcdefgh", false), "zJuWk3xTsek=");
        assert_eq!(token("abcdefgh", true), "zJuWk3xTsemsR7ACiBVuXA==");
    }

    #[test]
    fn start_file_key_is_signed_le_hex() {
        assert_eq!(file_key(&[0, 0, 0, 1, 0, 0, 0]).unwrap(), "1");
        assert_eq!(file_key(&[0xff, 0xff, 0xff, 0xff]).unwrap(), "-1");
        assert!(file_key(&[1, 2, 3]).is_err());
    }
}
