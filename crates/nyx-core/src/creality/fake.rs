//! Loopback stand-ins for printers. Every test here talks to one of these on
//! a port the system picked, never to a real printer.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Map, Value};
use tungstenite::Message;

use super::{Link, Ports, Target};

/// Nothing listens here on loopback, so a connect is refused at once.
const CLOSED: u16 = 1;

/// What the fake heard, in order: `POST /path body` or `set {...}`.
type Log = Arc<Mutex<Vec<(Instant, String)>>>;
type Shared = Arc<Mutex<Map<String, Value>>>;

/// Behavior of [`Fake::camera`] for token-handling tests.
#[derive(Clone, Copy)]
pub(super) enum CameraTokenMode {
    NotRequired,
    RequireStateToken,
    AlwaysReject,
    RejectEchoingToken,
    Non400TokenError,
}

pub(super) struct Fake {
    pub ports: Ports,
    log: Log,
    /// The stock printer's status fields, `boxsInfo`, `retGcodeFileInfo2`
    /// and `historyList` included.
    pub state: Shared,
}

impl Fake {
    pub fn new() -> Self {
        Self {
            ports: Ports {
                web: CLOSED,
                moonraker: CLOSED,
                stock: CLOSED,
                halot: CLOSED,
                octoprint: CLOSED,
            },
            log: Log::default(),
            state: Shared::default(),
        }
    }

    pub fn target(&self) -> Target {
        Target {
            link: Link::Lan {
                ip: Ipv4Addr::LOCALHOST.into(),
                ports: self.ports,
            },
            key: None,
        }
    }

    pub fn heard(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|h| h.1.clone())
            .collect()
    }

    /// When the first thing holding `what` was heard.
    pub fn when(&self, what: &str) -> Instant {
        let log = self.log.lock().unwrap();
        log.iter()
            .find(|h| h.1.contains(what))
            .unwrap_or_else(|| panic!("never heard {what}: {log:?}"))
            .0
    }

    pub fn count(&self, what: &str) -> usize {
        self.heard().iter().filter(|h| h.contains(what)).count()
    }

    /// Serve HTTP. `answer` gets `GET /path` and the body; `None` is a 404,
    /// and a status of 0 hangs up without a word.
    pub fn http(
        &self,
        answer: impl Fn(&str, &str) -> Option<(u16, Value)> + Send + 'static,
    ) -> u16 {
        self.http_for(None, answer)
    }

    /// [`Self::http`] that answers 401 to a request without `key`.
    pub fn http_for(
        &self,
        key: Option<&'static str>,
        answer: impl Fn(&str, &str) -> Option<(u16, Value)> + Send + 'static,
    ) -> u16 {
        let log = Arc::clone(&self.log);
        listen(move |stream| {
            let Some((line, body, sent)) = request(&stream) else {
                return;
            };
            if !line.starts_with("GET") {
                note(&log, format!("{line} {body}"));
            }
            let (code, reply) = match key {
                Some(key) if sent != key => (401, json!({})),
                _ => answer(&line, &body).unwrap_or((404, json!({}))),
            };
            if code == 0 {
                return;
            }
            let reply = reply.to_string();
            let _ = write!(
                &stream,
                "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        })
    }

    /// Serve stock Creality OS from [`Self::state`]. `react` is what a `set`
    /// does to the printer; false makes it hang up instead.
    pub fn stock(
        &self,
        react: impl Fn(&Value, &mut Map<String, Value>) -> bool + Send + Sync + 'static,
    ) -> u16 {
        let (log, state, react) = (
            Arc::clone(&self.log),
            Arc::clone(&self.state),
            Arc::new(react),
        );
        listen(move |stream| {
            let (log, state, react) = (Arc::clone(&log), Arc::clone(&state), Arc::clone(&react));
            std::thread::spawn(move || {
                let Ok(mut ws) = tungstenite::accept(stream) else {
                    return;
                };
                let _ = ws.send(Message::text(r#"{"ModeCode":"heart_beat"}"#));
                while let Ok(got) = ws.read() {
                    let Message::Text(text) = got else { continue };
                    let Ok(ask) = serde_json::from_str::<Value>(text.as_str()) else {
                        note(&log, format!("said {text}"));
                        continue;
                    };
                    let params = &ask["params"];
                    let mut now = state.lock().unwrap();
                    let mut frame = now.clone();
                    if ask["method"] == "set" {
                        note(&log, format!("set {params}"));
                        if !react(params, &mut now) {
                            return;
                        }
                        frame = now.clone();
                    }
                    for only_asked in [
                        "boxsInfo",
                        "retGcodeFileInfo2",
                        "historyList",
                        "totalJob",
                        "token",
                    ] {
                        frame.remove(only_asked);
                    }
                    if params.get("getToken").is_some() {
                        note(&log, "get getToken".into());
                        frame = only(&now, "token");
                    } else if params.get("boxsInfo").is_some() {
                        frame = only(&now, "boxsInfo");
                    } else if params.get("reqHistory").is_some() {
                        // K1 firmware answers the whole ask, or nothing.
                        if params.get("reqGcodeFile").is_none() {
                            continue;
                        }
                        frame = only(&now, "retGcodeFileInfo2");
                        for key in ["historyList", "totalJob", "totalUsageTime"] {
                            frame.extend(now.get(key).map(|v| (key.to_string(), v.clone())));
                        }
                        frame.extend(
                            now.get("totalUsageMaterial")
                                .map(|v| ("totalUsageMaterial".to_string(), v.clone())),
                        );
                    } else if params.get("reqGcodeFile").is_some() {
                        frame = only(&now, "retGcodeFileInfo2");
                    }
                    drop(now);
                    // A real printer sends its status in parts.
                    if let Some(name) = frame.remove("printFileName") {
                        let rest = only(&frame, "state");
                        let _ = ws.send(Message::text(Value::Object(frame).to_string()));
                        frame = rest;
                        frame.insert("printFileName".into(), name);
                    }
                    let _ = ws.send(Message::text(Value::Object(frame).to_string()));
                }
            });
        })
    }

    /// Serve the K2 chamber camera signaling endpoint (`POST /call/webrtc_local`).
    /// Logs only whether a token field was present, never its value.
    pub fn camera(&self, mode: CameraTokenMode, answer_sdp: &'static str) -> u16 {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;

        let (log, state) = (Arc::clone(&self.log), Arc::clone(&self.state));
        listen(move |stream| {
            let Some((line, body, _)) = request(&stream) else {
                return;
            };
            if line != "POST /call/webrtc_local" {
                let _ = write!(
                    &stream,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                return;
            }
            let offer = STANDARD
                .decode(body.trim())
                .ok()
                .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
            let sent_token = offer
                .as_ref()
                .and_then(|v| v.get("token"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            note(
                &log,
                if sent_token.is_some() {
                    "POST /call/webrtc_local token=present".into()
                } else {
                    "POST /call/webrtc_local token=none".into()
                },
            );
            let answer_body = || {
                STANDARD.encode(
                    serde_json::to_vec(&json!({"type": "answer", "sdp": answer_sdp})).unwrap(),
                )
            };
            let (status, reply) = match mode {
                CameraTokenMode::NotRequired => ("200 OK", answer_body()),
                CameraTokenMode::RequireStateToken => {
                    let now = state.lock().unwrap();
                    let expected = now
                        .get("cameraToken")
                        .or_else(|| now.get("token"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    if expected.is_some() && sent_token == expected {
                        ("200 OK", answer_body())
                    } else {
                        ("400 Bad Request", "token error".to_string())
                    }
                }
                CameraTokenMode::AlwaysReject => ("400 Bad Request", "token error".to_string()),
                CameraTokenMode::RejectEchoingToken => (
                    "400 Bad Request",
                    format!("token error: {}", sent_token.unwrap_or("missing")),
                ),
                CameraTokenMode::Non400TokenError => {
                    let now = state.lock().unwrap();
                    let expected = now
                        .get("cameraToken")
                        .or_else(|| now.get("token"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    if expected.is_some() && sent_token == expected {
                        ("200 OK", answer_body())
                    } else {
                        ("401 Unauthorized", "token error".to_string())
                    }
                }
            };
            let _ = write!(
                &stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        })
    }

    /// Serve a Halot's command channel from [`Self::state`].
    pub fn halot(&self) -> u16 {
        let (log, state) = (Arc::clone(&self.log), Arc::clone(&self.state));
        listen(move |stream| {
            let Ok(mut ws) = tungstenite::accept(stream) else {
                return;
            };
            let mut incoming = Vec::new();
            let mut expect = 0usize;
            let mut key = String::new();
            let mut name;
            loop {
                let got = match ws.read() {
                    Ok(got) => got,
                    Err(_) => break,
                };
                match got {
                    Message::Text(text) => {
                        let ask: Value = serde_json::from_str(text.as_str()).unwrap();
                        let cmd = ask["cmd"].as_str().unwrap_or("").to_string();
                        if cmd == "VERSION_CHECK" {
                            let _ = ws.send(Message::text(r#"{"version":"1"}"#));
                            continue;
                        }
                        if cmd == "START_FILE" {
                            note(
                                &log,
                                format!("cmd START_FILE key {}", ask["key"].as_str().unwrap_or("")),
                            );
                            let now = state.lock().unwrap().clone();
                            if now.get("busy") == Some(&json!(true)) {
                                let _ = ws.send(Message::text(
                                    json!({"cmd":"START_FILE","errorcode":1,"compress":false})
                                        .to_string(),
                                ));
                                continue;
                            }
                            if let Some(want) = now.get("token").and_then(Value::as_str) {
                                if ask.get("token").and_then(Value::as_str) != Some(want) {
                                    let _ = ws.send(Message::text(
                                        json!({"printStatus":"TOKEN_ERROR"}).to_string(),
                                    ));
                                    continue;
                                }
                            }
                            key = ask["key"].as_str().unwrap_or("").to_string();
                            name = ask["filename"].as_str().unwrap_or("").to_string();
                            expect = ask["size"]
                                .as_str()
                                .and_then(|s| s.parse().ok())
                                .or_else(|| ask["size"].as_u64().map(|n| n as usize))
                                .unwrap_or(0);
                            let offset = now
                                .get("offset")
                                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
                                .unwrap_or(0) as usize;
                            incoming = vec![0; offset.min(expect)];
                            let compress = now.get("compress") != Some(&json!(false));
                            let _ = ws.send(Message::text(
                                json!({
                                    "cmd": "START_FILE",
                                    "compress": compress,
                                    "errorcode": 0,
                                    "offset": offset.to_string(),
                                    "size": expect.to_string(),
                                    "filename": name,
                                    "key": key,
                                })
                                .to_string(),
                            ));
                            continue;
                        }
                        if cmd == "CANCEL_FILE" {
                            note(&log, "cmd CANCEL_FILE".into());
                            incoming.clear();
                            let _ = ws.send(Message::text(
                                json!({"cmd":"CANCEL_FILE","errorcode":0}).to_string(),
                            ));
                            continue;
                        }
                        let mut reply = state.lock().unwrap().clone();
                        if cmd == "GET_PRINT_STATUS" {
                            if let Some(want) = reply.get("token").and_then(Value::as_str) {
                                if ask.get("token").and_then(Value::as_str) != Some(want) {
                                    reply.insert("printStatus".into(), json!("TOKEN_ERROR"));
                                }
                            }
                        } else {
                            note(&log, format!("cmd {cmd}"));
                            if cmd == "START_PRINT"
                                && state.lock().unwrap().get("silent") == Some(&json!(true))
                            {
                                continue;
                            }
                            if cmd != "START_PRINT" {
                                reply =
                                    Map::from_iter([("status".to_string(), json!(cmd.clone()))]);
                            } else {
                                reply = Map::from_iter([
                                    ("status".to_string(), json!("PRINT_PROCESSING")),
                                    (
                                        "filename".to_string(),
                                        ask.get("filename").cloned().unwrap_or(json!("")),
                                    ),
                                ]);
                            }
                        }
                        reply.insert("cmd".into(), json!(cmd));
                        let _ = ws.send(Message::text(Value::Object(reply).to_string()));
                    }
                    Message::Binary(data) => {
                        let compress = state.lock().unwrap().get("compress") != Some(&json!(false));
                        let chunk = if compress {
                            qunpack(&data)
                        } else {
                            data.to_vec()
                        };
                        incoming.extend_from_slice(&chunk);
                        note(&log, format!("chunk {}", incoming.len()));
                        if state.lock().unwrap().get("fail_chunk") == Some(&json!(true)) {
                            let _ = ws.send(Message::text(
                                json!({"cmd":"START_DATA","errorcode":2}).to_string(),
                            ));
                            continue;
                        }
                        let _ = ws.send(Message::text(
                            json!({
                                "cmd": "START_DATA",
                                "errorcode": 0,
                                "received": incoming.len().to_string(),
                                "size": expect.to_string(),
                                "key": key,
                            })
                            .to_string(),
                        ));
                        if incoming.len() >= expect && expect > 0 {
                            let check = state
                                .lock()
                                .unwrap()
                                .get("checkstate")
                                .and_then(Value::as_i64)
                                .unwrap_or(1);
                            let _ = ws.send(Message::text(
                                json!({"cmd":"CHECK_DATA","checkstate": check, "key": key})
                                    .to_string(),
                            ));
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        })
    }

    /// A port that is open and says nothing a printer would.
    pub fn stranger(&self) -> u16 {
        listen(drop)
    }
}

fn qunpack(data: &[u8]) -> Vec<u8> {
    use std::io::Read;
    if data.len() < 4 {
        return Vec::new();
    }
    let mut z = flate2::read::ZlibDecoder::new(&data[4..]);
    let mut out = Vec::new();
    let _ = z.read_to_end(&mut out);
    out
}

fn only(state: &Map<String, Value>, key: &str) -> Map<String, Value> {
    let value = state.get(key).cloned().unwrap_or(Value::Null);
    Map::from_iter([(key.to_string(), value)])
}

fn note(log: &Log, what: String) {
    log.lock().unwrap().push((Instant::now(), what));
}

fn listen(serve: impl Fn(TcpStream) + Send + 'static) -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || listener.incoming().flatten().for_each(serve));
    port
}

/// One request: `METHOD /path`, its body and its API key.
fn request(stream: &TcpStream) -> Option<(String, String, String)> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let line = line.rsplit_once(" HTTP/")?.0.to_string();
    let mut length = 0;
    let mut key = String::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim().to_ascii_lowercase();
        if header.is_empty() {
            break;
        }
        if let Some(n) = header.strip_prefix("content-length:") {
            length = n.trim().parse().ok()?;
        }
        if let Some(k) = header.strip_prefix("x-api-key:") {
            key = k.trim().to_string();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some((line, String::from_utf8_lossy(&body).into_owned(), key))
}

/// A USB printer that answers each line from a script.
pub(super) struct Script {
    pub answer: fn(&str) -> &'static str,
    pub heard: Vec<String>,
    out: VecDeque<u8>,
}

impl Script {
    pub fn new(answer: fn(&str) -> &'static str) -> Self {
        Self {
            answer,
            heard: Vec::new(),
            out: VecDeque::new(),
        }
    }
}

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.out.read(buf)
    }
}

impl Write for Script {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let line = String::from_utf8_lossy(buf).trim().to_string();
        self.out.extend((self.answer)(&line).bytes());
        self.heard.push(line);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
