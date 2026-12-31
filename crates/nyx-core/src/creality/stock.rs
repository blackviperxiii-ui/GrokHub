//! Stock Creality OS over its WebSocket (`:9999`): K1, K2, Hi, V3 KE, CR-10
//! SE, and the CFS side of a K2 Plus.
//!
//! The printer streams partial JSON frames that add up to its state, answers
//! `{"method":"get"}` with more of them, and takes `{"method":"set"}` with no
//! answer of its own. A frame of `{"ModeCode":"heart_beat"}` wants `ok` back.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use super::cfs::Cfs;
use super::control::ControlError;
use super::telemetry::{
    base_name, num, pct_u16, pct_u8, ControlCapabilities, Fans, JobState, Limits, Telemetry, Temp,
};

const CONNECT: Duration = Duration::from_millis(800);
/// How long the first status frame may take after the handshake.
const FIRST_FRAME: Duration = Duration::from_secs(3);
const REPLY: Duration = Duration::from_secs(3);
/// One socket read; the loops above it keep the real deadline.
const TICK: Duration = Duration::from_millis(100);
/// A full file listing is about 1 MB for a thousand files.
const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Keys only a Creality OS status frame carries. Another service on the same
/// port does not count as a printer.
const STATUS_KEYS: [&str; 5] = [
    "nozzleTemp",
    "printProgress",
    "deviceState",
    "printLeftTime",
    "bedTemp0",
];

/// The rest of what tells one job, and an idle printer, from another. It can
/// come in later frames than [`STATUS_KEYS`].
const JOB_KEYS: [&str; 4] = [
    "printFileName",
    "printProgress",
    "targetNozzleTemp",
    "targetBedTemp0",
];
/// How long to wait for [`JOB_KEYS`]. Some firmware leaves one out.
const JOB_FRAMES: Duration = Duration::from_secs(1);

/// A stream whose reads end at `until`, however slowly bytes come: one
/// WebSocket read can take many socket reads.
struct Timed {
    tcp: TcpStream,
    until: Instant,
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.tcp.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

/// A text WebSocket to a printer that hands back JSON objects.
pub(super) struct JsonSocket {
    ws: WebSocket<Timed>,
}

impl JsonSocket {
    pub(super) fn open(ip: IpAddr, port: u16) -> Result<Self, String> {
        let gone = |_| "The printer did not answer.".to_string();
        let addr = SocketAddr::new(ip, port);
        let tcp = TcpStream::connect_timeout(&addr, CONNECT).map_err(gone)?;
        let _ = tcp.set_nodelay(true);
        tcp.set_read_timeout(Some(FIRST_FRAME)).map_err(gone)?;
        tcp.set_write_timeout(Some(REPLY)).map_err(gone)?;
        let stream = Timed {
            tcp,
            until: Instant::now() + FIRST_FRAME,
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME))
            .max_frame_size(Some(MAX_FRAME));
        let (ws, _) =
            tungstenite::client::client_with_config(format!("ws://{addr}/"), stream, Some(config))
                .map_err(|_| "The printer did not open its status channel.".to_string())?;
        ws.get_ref()
            .tcp
            .set_read_timeout(Some(TICK))
            .map_err(gone)?;
        Ok(Self { ws })
    }

    pub(super) fn send(&mut self, body: &Value) -> Result<(), String> {
        self.ws
            .send(Message::text(body.to_string()))
            .map_err(|_| "The printer closed the connection.".to_string())
    }

    pub(super) fn send_binary(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.ws
            .send(Message::binary(bytes))
            .map_err(|_| "The printer closed the connection.".to_string())
    }

    pub(super) fn close(&mut self) {
        let _ = self.ws.close(None);
    }

    /// The next JSON object before `until`, or `None` once it passes.
    pub(super) fn next(&mut self, until: Instant) -> Result<Option<Map<String, Value>>, String> {
        self.ws.get_mut().until = until;
        while Instant::now() < until {
            let text = match self.ws.read() {
                Ok(Message::Text(text)) => text,
                Ok(Message::Close(_)) => return Err("The printer closed the connection.".into()),
                Ok(_) => continue,
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue
                }
                Err(_) => return Err("The printer closed the connection.".into()),
            };
            let Ok(Value::Object(frame)) = serde_json::from_str(text.as_str()) else {
                continue;
            };
            if frame.get("ModeCode").and_then(Value::as_str) == Some("heart_beat") {
                self.ws
                    .send(Message::text("ok"))
                    .map_err(|_| "The printer closed the connection.".to_string())?;
                continue;
            }
            return Ok(Some(frame));
        }
        Ok(None)
    }
}

const MAX_CAMERA_TOKEN_BYTES: usize = 4096;

/// Redacted chamber-camera session token returned by stock Creality OS
/// `{"method":"get","params":{"getToken":1}}`.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct CameraToken(String);

impl CameraToken {
    pub(super) fn new(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_CAMERA_TOKEN_BYTES
            || trimmed.chars().any(char::is_control)
        {
            return None;
        }
        Some(Self(trimmed.to_string()))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for CameraToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CameraToken([redacted])")
    }
}

/// Ask a stock Creality OS WebSocket for its read-only camera token.
pub(super) fn camera_token(ip: IpAddr, port: u16) -> Option<CameraToken> {
    if !crate::print_alerts::is_lan_ip(&ip) {
        return None;
    }
    let mut socket = JsonSocket::open(ip, port).ok()?;
    let sent = socket.send(&json!({"method": "get", "params": {"getToken": 1}}));
    if sent.is_err() {
        socket.close();
        return None;
    }
    let until = Instant::now() + REPLY;
    let mut found = None;
    while Instant::now() < until {
        let Ok(Some(frame)) = socket.next(until) else {
            break;
        };
        if let Some(token) = extract_token(&frame) {
            found = Some(token);
            break;
        }
        if is_empty_token_reply(&frame) {
            break;
        }
    }
    socket.close();
    found
}

fn extract_token(frame: &Map<String, Value>) -> Option<CameraToken> {
    for key in ["token", "retToken", "getToken"] {
        if let Some(token) = frame
            .get(key)
            .and_then(Value::as_str)
            .and_then(CameraToken::new)
        {
            return Some(token);
        }
    }
    for container in ["getToken", "params", "result", "data"] {
        if let Some(token) = frame
            .get(container)
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("token"))
            .and_then(Value::as_str)
            .and_then(CameraToken::new)
        {
            return Some(token);
        }
    }
    None
}

fn is_empty_token_reply(frame: &Map<String, Value>) -> bool {
    ["token", "retToken", "getToken"]
        .iter()
        .any(|key| match frame.get(*key) {
            Some(Value::Null) => true,
            Some(Value::String(s)) => s.trim().is_empty(),
            _ => false,
        })
}

/// What [`Session::history`] heard.
pub(super) struct Remembered {
    pub jobs: Vec<Value>,
    pub files: Vec<Value>,
    /// The fields the running totals come in.
    pub totals: Value,
}

/// One connection, with every field the printer has sent on it so far.
pub(super) struct Session {
    socket: JsonSocket,
    state: Map<String, Value>,
}

impl Session {
    /// Connect and wait for a status frame. An open port that never sends
    /// one is not a Creality printer.
    pub(super) fn open(ip: IpAddr, port: u16) -> Result<Self, String> {
        let mut session = Self {
            socket: JsonSocket::open(ip, port)?,
            state: Map::new(),
        };
        session.refresh()?;
        Ok(session)
    }

    /// Ask for the status again and wait for it.
    pub(super) fn refresh(&mut self) -> Result<(), String> {
        for key in STATUS_KEYS.iter().chain(&JOB_KEYS).chain(&["state"]) {
            self.state.remove(*key);
        }
        self.get("ReqPrinterPara")?;
        let seen = self.pump(FIRST_FRAME, |s| {
            STATUS_KEYS.iter().any(|k| s.state.contains_key(*k)) && s.state.contains_key("state")
        })?;
        if !seen {
            return Err("The printer sent no status.".into());
        }
        self.pump(JOB_FRAMES, |s| {
            JOB_KEYS.iter().all(|k| s.state.contains_key(*k))
        })?;
        Ok(())
    }

    fn get(&mut self, key: &str) -> Result<(), String> {
        self.socket
            .send(&json!({"method": "get", "params": {key: 1}}))
    }

    /// Send a `set`. Once it is on the wire there is no telling whether the
    /// printer acted, so a failure is never "not sent".
    pub(super) fn set(&mut self, params: Value) -> Result<(), ControlError> {
        self.socket
            .send(&json!({"method": "set", "params": params}))
            .map_err(ControlError::unknown)
    }

    /// Take in frames for `wait`, or until `done` says so. True when it did.
    pub(super) fn pump(
        &mut self,
        wait: Duration,
        done: impl Fn(&Self) -> bool,
    ) -> Result<bool, String> {
        let until = Instant::now() + wait;
        loop {
            if done(self) {
                return Ok(true);
            }
            match self.socket.next(until)? {
                Some(frame) => self.state.extend(frame),
                None => return Ok(false),
            }
        }
    }

    /// The CFS as it is now. `None` when the printer has none to report.
    pub(super) fn cfs(&mut self) -> Option<Cfs> {
        self.state.remove("boxsInfo");
        self.get("boxsInfo").ok()?;
        self.pump(REPLY, |s| s.state.contains_key("boxsInfo"))
            .ok()?;
        Cfs::parse(self.state.get("boxsInfo")?)
    }

    /// A field from the frames read so far.
    pub(super) fn field(&self, key: &str) -> Option<&Value> {
        self.state.get(key)
    }

    /// Forget a field, so the next wait answers only for new frames.
    pub(super) fn forget(&mut self, key: &str) {
        self.state.remove(key);
    }

    /// The printer's entry for the sliced file `name`: its full path and what
    /// it knows about the job.
    pub(super) fn file(&mut self, name: &str) -> Option<Value> {
        self.state.remove("retGcodeFileInfo2");
        self.get("reqGcodeFile").ok()?;
        self.pump(REPLY, |s| s.state.contains_key("retGcodeFileInfo2"))
            .ok()?;
        self.state
            .remove("retGcodeFileInfo2")?
            .as_array()?
            .iter()
            .find(|e| {
                e.get("path")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p.starts_with('/') && base_name(p).as_deref() == Some(name))
            })
            .cloned()
    }

    /// The prints it remembers, with the files it has now.
    pub(super) fn history(&mut self) -> Option<Remembered> {
        for key in ["historyList", "retGcodeFileInfo2"] {
            self.forget(key);
        }
        // K1 firmware answers only when all of these are asked for at once.
        self.socket
            .send(&json!({"method": "get", "params": {
                "reqGcodeFile": 1, "reqGcodeList": 1, "reqHistory": 1,
                "reqElapseVideoList": 1, "reqPrintObjects": 1, "reqMaterialBoxsInfo": 1,
            }}))
            .ok()?;
        self.pump(REPLY, |s| {
            s.state.contains_key("historyList") && s.state.contains_key("retGcodeFileInfo2")
        })
        .ok()?;
        for (list, ask) in [
            ("historyList", "reqHistory"),
            ("retGcodeFileInfo2", "reqGcodeFile"),
        ] {
            if self.field(list).is_none() {
                self.get(ask).ok()?;
                self.pump(REPLY, |s| s.state.contains_key(list)).ok()?;
            }
        }
        let mut list = |key: &str| match self.state.remove(key) {
            Some(Value::Array(all)) => Some(all),
            _ => None,
        };
        Some(Remembered {
            jobs: list("historyList")?,
            files: list("retGcodeFileInfo2").unwrap_or_default(),
            totals: Value::Object(std::mem::take(&mut self.state)),
        })
    }

    pub(super) fn model(&self) -> Option<String> {
        let model = self.state.get("model")?.as_str()?.trim();
        (!model.is_empty()).then(|| model.to_string())
    }

    /// The fault code on the last frames, when there is one.
    pub(super) fn fault(&self) -> Option<String> {
        self.state.get("err").and_then(format_error)
    }

    /// Forget an old fault, so [`Self::fault`] answers for what comes next.
    pub(super) fn clear_fault(&mut self) {
        self.state.remove("err");
    }

    pub(super) fn telemetry(&self) -> Telemetry {
        telemetry(&self.state, self.fault())
    }
}

fn raw_fault_value(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty() && trimmed != "0").then(|| trimmed.to_string());
    }
    let n = num(v)?;
    if n == 0.0 {
        return None;
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        Some(format!("{}", n as i64))
    } else {
        Some(n.to_string())
    }
}

fn known_cfs_error(code_or_key: &str) -> Option<&'static str> {
    let upper = code_or_key.trim().to_ascii_uppercase();
    let stripped = upper
        .strip_prefix("FR")
        .or_else(|| upper.strip_prefix("FB"))
        .or_else(|| upper.strip_prefix("CM"))
        .or_else(|| upper.strip_prefix("TR"))
        .unwrap_or(upper.as_str());
    match (upper.as_str(), stripped) {
        ("FR2835", _) | (_, "2835") => Some("CFS filament cutter fault"),
        ("FR2836", _) | (_, "2836") => Some("CFS filament runout or feed blocked"),
        ("FR2843", _) | (_, "2843") => Some("CFS filament slot or feed error"),
        ("FR2849", _) | (_, "2849") => Some("CFS filament tangle or buffer jam"),
        ("FR2850", _) | (_, "2850") => Some("CFS filament retract failed"),
        ("FR2851", _) | (_, "2851") => Some("CFS filament load failed"),
        ("CM2784", _) | (_, "2784") => Some("CFS communication error"),
        ("TR2860", _) | (_, "2860") => Some("CFS RFID tag read error"),
        _ => None,
    }
}

/// Format a printer or CFS error payload (`err` from WS `:9999` or Moonraker
/// `box`). Known CFS codes include a short description; unknown codes fall back
/// to the raw `errcode`/`key` text.
pub fn format_error(err: &Value) -> Option<String> {
    let (errcode, key) = match err {
        Value::Object(map) => (
            map.get("errcode").and_then(raw_fault_value),
            map.get("key").and_then(raw_fault_value),
        ),
        Value::String(_) => (None, raw_fault_value(err)),
        Value::Null | Value::Bool(false) | Value::Array(_) => return None,
        _ => (raw_fault_value(err), None),
    };
    let raw = match (errcode.as_deref(), key.as_deref()) {
        (Some(c), Some(k)) => format!("errcode {c}, key {k}"),
        (Some(c), None) => format!("errcode {c}"),
        (None, Some(k)) => format!("key {k}"),
        (None, None) => return None,
    };
    let desc = key
        .as_deref()
        .and_then(known_cfs_error)
        .or_else(|| errcode.as_deref().and_then(known_cfs_error));
    Some(match desc {
        Some(text) => format!("{text} ({raw})"),
        None => format!("printer fault: {raw}"),
    })
}

/// Read the merged frames. `lightSw` is the light (a `led` key means nothing
/// here), `printLeftTime` is the time left, and `humbnail` and
/// `nozzleMaterailStatus` are spelled the way the firmware sends them.
fn telemetry(state: &Map<String, Value>, fault: Option<String>) -> Telemetry {
    let n = |key: &str| state.get(key).and_then(num);
    let temp = |now: &str, target: &str| {
        Some(Temp {
            now: n(now)? as f32,
            target: n(target).unwrap_or(0.0) as f32,
        })
    };
    let count = |key: &str| n(key).filter(|v| *v > 0.0).map(|v| v as u32);
    let file = state
        .get("printFileName")
        .and_then(Value::as_str)
        .and_then(base_name);
    let progress = n("printProgress").or_else(|| n("dProgress"));
    let left = n("printLeftTime").filter(|s| *s > 0.0);
    let job = if fault.is_some() {
        JobState::Error
    } else if n("withSelfTest").is_some_and(|t| (1.0..100.0).contains(&t)) {
        JobState::Preparing
    } else {
        match (n("state"), &file) {
            // 100 % with time left is still printing: it rounds up early.
            (Some(1.0), Some(_)) if progress >= Some(100.0) && left.is_none() => JobState::Complete,
            (Some(1.0), _) => JobState::Printing,
            (Some(5.0), _) => JobState::Paused,
            (Some(2.0), _) => JobState::Complete,
            (Some(4.0), _) => JobState::Stopped,
            (Some(0.0), None) => JobState::Idle,
            (Some(0.0), Some(_)) if progress >= Some(100.0) => JobState::Complete,
            // A job that starts sets its heaters; a stopped one leaves its name.
            (Some(0.0), Some(_))
                if n("targetNozzleTemp") == Some(0.0) && n("targetBedTemp0") == Some(0.0) =>
            {
                JobState::Idle
            }
            // Between states: starting a job, or finishing a move after a stop.
            (Some(0.0 | 7.0 | 9.0), _) => JobState::Preparing,
            _ => JobState::Unknown,
        }
    };
    let part_pct = state.get("modelFanPct").and_then(pct_u8);
    let case_pct = state.get("caseFanPct").and_then(pct_u8);
    let aux_pct = state.get("auxiliaryFanPct").and_then(pct_u8);
    let speed_pct = state.get("curFeedratePct").and_then(pct_u16);
    let flow_pct = state.get("curFlowratePct").and_then(pct_u16);
    let fan_percent = part_pct.is_some() || case_pct.is_some() || aux_pct.is_some();
    let part = part_pct.or_else(|| n("fan").map(|v| if v != 0.0 { 100 } else { 0 }));
    let aux = aux_pct.or_else(|| n("fanAuxiliary").map(|v| if v != 0.0 { 100 } else { 0 }));
    let case = case_pct.or_else(|| n("fanCase").map(|v| if v != 0.0 { 100 } else { 0 }));
    Telemetry {
        file,
        progress_pct: progress.map(|p| p as f32),
        eta_secs: left.map(|s| s as u64),
        layer: count("layer"),
        layers: count("TotalLayer"),
        nozzle: temp("nozzleTemp", "targetNozzleTemp"),
        bed: temp("bedTemp0", "targetBedTemp0"),
        chamber: temp("boxTemp", "targetBoxTemp"),
        limits: Limits {
            nozzle: n("maxNozzleTemp").map(|t| t as f32),
            bed: n("maxBedTemp").map(|t| t as f32),
            chamber: n("maxBoxTemp").map(|t| t as f32),
        },
        light: n("lightSw").map(|v| v != 0.0),
        fans: Fans { part, aux, case },
        speed_pct,
        flow_pct,
        capabilities: ControlCapabilities {
            fan_percent,
            part_fan: part.is_some(),
            aux_fan: aux.is_some(),
            case_fan: case.is_some(),
            speed: speed_pct.is_some(),
            flow: flow_pct.is_some(),
        },
        message: fault,
        thumbnail: state
            .get("humbnail")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        nozzle_material_status: n("nozzleMaterailStatus").map(|v| v as i64),
        ..Telemetry::new(job)
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;
    use std::net::TcpListener;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn stock_extract_token_shapes() {
        assert_eq!(
            extract_token(&map(json!({"token": "tok-a"})))
                .unwrap()
                .as_str(),
            "tok-a"
        );
        assert_eq!(
            extract_token(&map(json!({"retToken": "  tok-b  "})))
                .unwrap()
                .as_str(),
            "tok-b"
        );
        assert_eq!(
            extract_token(&map(json!({"getToken": "tok-c"})))
                .unwrap()
                .as_str(),
            "tok-c"
        );
        assert_eq!(
            extract_token(&map(json!({"params": {"token": "tok-d"}})))
                .unwrap()
                .as_str(),
            "tok-d"
        );
        assert_eq!(
            extract_token(&map(json!({"getToken": {"token": "tok-e"}})))
                .unwrap()
                .as_str(),
            "tok-e"
        );
        assert_eq!(
            extract_token(&map(json!({"result": {"token": "tok-f"}})))
                .unwrap()
                .as_str(),
            "tok-f"
        );
        assert_eq!(
            extract_token(&map(json!({"data": {"token": "tok-g"}})))
                .unwrap()
                .as_str(),
            "tok-g"
        );
        assert!(extract_token(&map(json!({"getToken": 1}))).is_none());
        assert!(!is_empty_token_reply(&map(json!({"getToken": 1}))));
        assert!(is_empty_token_reply(&map(json!({"token": null}))));
        assert!(is_empty_token_reply(&map(json!({"token": "   "}))));
        assert!(extract_token(&map(json!({"token": ""}))).is_none());
        assert!(extract_token(&map(json!({"token": "bad\ntok"}))).is_none());
        assert!(extract_token(&map(json!({"token": "x".repeat(4097)}))).is_none());
        assert!(!format!("{:?}", CameraToken::new("secret-tok").unwrap()).contains("secret-tok"));

        // Verify camera_token skips unrelated status frames before returning the token.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let Message::Text(req) = ws.read().unwrap() else {
                panic!("expected text getToken request");
            };
            let parsed: Value = serde_json::from_str(req.as_str()).unwrap();
            assert_eq!(parsed, json!({"method": "get", "params": {"getToken": 1}}));
            ws.send(Message::text(r#"{"nozzleTemp":25,"state":0}"#))
                .unwrap();
            ws.send(Message::text(r#"{"ModeCode":"heart_beat"}"#))
                .unwrap();
            ws.send(Message::text(r#"{"retToken":"tok-after-status"}"#))
                .unwrap();
        });
        let found = camera_token("127.0.0.1".parse().unwrap(), port).unwrap();
        server.join().unwrap();
        assert_eq!(found.as_str(), "tok-after-status");
        assert!(camera_token("8.8.8.8".parse().unwrap(), port).is_none());
    }
}
