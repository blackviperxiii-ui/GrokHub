//! Settings → Web access (cross-platform Phase 5b). While it's on, the shell
//! serves its own UI and the remote API on the LAN, so a browser on another
//! device can use this computer's GrokHub (`ui/src/transport.ts`). The
//! protocol is in docs/cross-platform/README.md (Phase 5).
//!
//! - Every API call and the event stream need a remembered phone's token or
//!   the pairing code, a fresh
//!   random one each time web access turns on. It's never saved, so quitting
//!   GrokHub or turning web access off ends every pairing made with it. After [`IDLE`]
//!   with no paired browser using it, the code is swapped for a new one and
//!   every short-lived browser has to pair again. A remembered phone keeps
//!   its token, streams, and chats.
//! - Only [`WEB_COMMANDS`] run. The API key, settings, Local AI and desktop
//!   control stay on this computer, and web chats never get the desktop
//!   tools. Pulse works the same as on the desktop; its images come from
//!   this computer's cache, never from the source sites.

use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server};

pub const PORT: u16 = 4620;
pub const PREFIX: &str = "/remote/v1";
pub const NODE_PREFIX: &str = "/node/v1";
pub const KIND: &str = "grokhub-remote";
pub const VERSION: u32 = 1;
const MAX_BODY: usize = 1024 * 1024;
/// Calls handled at once; past this a flood gets a 503.
const MAX_IN_FLIGHT: usize = 32;
/// Companion `/node/v1/next` long-polls allowed at once without starving API calls.
const MAX_NODE_POLLS: usize = 64;
/// Open event streams; one per browser tab is plenty.
const MAX_STREAMS: usize = 8;
const PING: Duration = Duration::from_secs(15);
/// Recent chat frames kept for a tab that reconnects; older ones are a gap.
const REPLAY: usize = 4096;
/// Frames one stream may have waiting: a whole catch-up and some more. A tab
/// that stopped reading fills it and is dropped; it catches up when it reopens.
const STREAM_QUEUE: usize = REPLAY + 64;
/// Sent instead of the missed frames when they are older than [`REPLAY`].
pub const GAP_EVENT: &str = "remote://gap";
/// Private local-first alert emitted on SSE when a Needs-you card opens or a run ends.
pub const ALERT_EVENT: &str = "remote://alert";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAlert {
    pub id: String,
    /// `"needs_you"`, `"run_done"`, or `"run_error"`.
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}
/// How long the pairing code lasts with no paired browser calling, opening a
/// stream or getting a chat event. Keep in step with `WEB_OFF_NOTE` in
/// ui/src/WebAccess.tsx.
pub const IDLE: Duration = Duration::from_secs(30 * 60);

pub fn refused() -> String {
    format!(
        "The web app can't do that. Use {} on your computer.",
        nyx_core::brand::product_name()
    )
}
pub const NOT_YOURS: &str = "That chat isn't open in this browser.";

/// A Workboard change a browser may make. Queue hands the card to the
/// cabin's background runner, which runs unattended and can hold the desktop
/// tools, so like Resume it stays on this computer.
pub fn web_may_act(act: &crate::workboard::Act) -> bool {
    !matches!(act, crate::workboard::Act::Queue)
}

/// A Pulse change a browser may make. Add skill writes a skill on this
/// computer, so like Create skill it stays here.
pub fn web_may_pulse(act: &crate::pulse::Act) -> bool {
    !matches!(act, crate::pulse::Act::AddSkill)
}

/// The web app's commands: chat with approvals, automations, memory,
/// connectors, Pulse, Imagine, the Agents page and the workboard, reading the settings and the skills list, and which Nyx picture shows.
/// Home and Objectives are read only, with only the browser's own chats.
pub const WEB_COMMANDS: &[&str] = &[
    "get_settings",
    "get_profile",
    "send_chat",
    "answer_elicit",
    "cancel_chat",
    "steer_chat",
    "load_held_followups",
    "save_held_followups",
    "load_busy_mode",
    "save_busy_mode",
    "note_task_handoff",
    "load_task_handoff",
    "close_chat",
    // The decision inbox: a browser sees and answers only its own chats' asks.
    "decision_inbox",
    "answer_inbox",
    "agent_inbox",
    "agent_inbox_action",
    "reply_pick",
    // Pasted or dropped files only; the picker and paths stay on the computer.
    "stage_attachment",
    "remove_attachment",
    "list_automations",
    "add_automation",
    "list_suggested_automations",
    "list_automation_blueprints",
    "add_suggested_automation",
    "set_automation_enabled",
    "remove_automation",
    "edit_automation",
    "run_automation",
    "get_memory",
    "save_memory",
    "add_memory",
    "search_memory",
    "edit_memory_row",
    "slash_hits",
    "run_slash",
    "forget_memory_row",
    "undo_forget_memory_row",
    "approve_memory_row",
    "set_memory_writes",
    "pause_memory_row",
    "pin_memory_row",
    "rollback_soul_memory",
    "add_personal_fact",
    "get_memory_files",
    "save_memory_file",
    "restore_memory_file",
    "reflect_memory",
    "tidy_memory_ledger",
    "apply_memory_raw_tidy",
    "dismiss_memory_raw_tidy",
    "get_memory_retention",
    "set_memory_retention",
    "get_chat_archive",
    "set_chat_archive",
    "list_connectors",
    "check_connectors",
    "restart_connector",
    "sign_out_connector",
    "disconnect_connector",
    "get_pulse",
    "pulse_set_variety",
    "pulse_act",
    "pulse_discuss",
    "pulse_offer",
    "pulse_tidy_preview",
    "pulse_tidy_move",
    "pulse_live_open",
    "pulse_live_current",
    "pulse_live_tick",
    "pulse_live_ask",
    "pulse_live_close",
    "pulse_remind",
    "pulse_why",
    "pulse_saved",
    "pulse_unsave",
    "pulse_restore_saved",
    "pulse_fix",
    "get_feed_prompt",
    "save_feed_prompt",
    "pulse_image",
    "get_imagine",
    "imagine_generate",
    "imagine_cancel",
    "imagine_image",
    "imagine_thumb",
    "chat_picture",
    "chat_picture_thumb",
    "chat_media",
    "save_chat_media_to_library",
    "list_chat_artifacts",
    "get_skills",
    "nyx_look",
    "get_queue",
    "stop_task",
    // The Workboard: every change goes through the shared board lock and merge.
    // Resume stays in the desktop shell.
    "get_workboard",
    "workboard_stamp",
    "workboard_log",
    "workboard_add",
    "workboard_act",
    "workboard_work",
    "workboard_recur",
    "workboard_delete_archived",
    "workboard_sweep_undo",
    "workboard_sweep_dismiss",
    "get_sessions_board",
    "sessions_board_stamp",
    "sessions_board_pin",
    "sessions_board_reshape",
    "get_behavior",
    "get_privacy",
    "get_background",
    // Accept as done (`set_mission_done`) stays on the computer; the layout
    // is only which tiles show, so a paired phone may edit it.
    "get_home",
    "get_home_layout",
    "get_home_slot",
    "get_mission",
    // Goals are the player's own list; a paired phone may add and move them.
    "get_goals",
    "goal_act",
    "home_catalog",
    "set_home_layout",
    // Chips read and teach chip memory only; a tap acts on the page.
    "quick_chips",
    "chip_outcome",
    "settle_hidden_chip",
    // Scoped remote voice push-to-talk and bounded TTS reply audio.
    "transcribe_remote",
    "speak_remote",
];

pub fn web_command(name: &str) -> bool {
    WEB_COMMANDS.contains(&name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Hello,
    Events,
    Remember,
    Tts,
    Call(String),
    /// Companion endpoint proxied over loopback to `NodeHost` (`/node/v1/*`, never `/mcp/*`).
    Node(String),
    /// A file of the UI, by its path.
    Page(String),
    /// The page an MCP App runs in.
    AppFrame,
    Wrong(u16),
}

pub fn route(method: &Method, url: &str) -> Route {
    let path = url.split(['?', '#']).next().unwrap_or("/");
    if let Some(rest) = path.strip_prefix(NODE_PREFIX) {
        return match (method, rest) {
            (Method::Options, "/pair" | "/hello" | "/next" | "/reply" | "/event")
            | (Method::Post, "/pair" | "/hello" | "/reply" | "/event")
            | (Method::Get, "/next") => Route::Node(rest.to_string()),
            (_, "/pair" | "/hello" | "/next" | "/reply" | "/event") => Route::Wrong(405),
            _ => Route::Wrong(404),
        };
    }
    if let Some(rest) = path.strip_prefix(PREFIX) {
        return match (method, rest) {
            (Method::Get, "/hello") => Route::Hello,
            (Method::Get, "/events") => Route::Events,
            (Method::Post, "/remember") => Route::Remember,
            (Method::Post, "/tts") => Route::Tts,
            (_, "/hello" | "/events" | "/remember" | "/tts") => Route::Wrong(405),
            (Method::Post, _) => match rest.strip_prefix("/call/") {
                Some(name) if !name.is_empty() => Route::Call(name.to_string()),
                _ => Route::Wrong(404),
            },
            (_, call) if call.starts_with("/call/") => Route::Wrong(405),
            _ => Route::Wrong(404),
        };
    }
    match method {
        Method::Get | Method::Head if path == crate::mcp_app_frame::PATH => Route::AppFrame,
        Method::Get | Method::Head => Route::Page(path.to_string()),
        _ => Route::Wrong(405),
    }
}

/// `Authorization: Bearer <code>`, compared in constant time.
pub fn authorized(header: Option<&str>, code: &str) -> bool {
    let Some(given) = header.and_then(|h| h.strip_prefix("Bearer ")) else {
        return false;
    };
    let (given, code) = (given.trim().as_bytes(), code.as_bytes());
    given.len() == code.len()
        && given
            .iter()
            .zip(code)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// One server-sent event frame, with its id so a reconnecting tab can ask
/// for what came after it (`Last-Event-ID`).
pub fn frame(id: u64, event: &str, payload: &Value) -> String {
    format!(
        "id: {id}\ndata: {}\n\n",
        json!({ "event": event, "payload": payload })
    )
}

/// The pairing link a browser opens: `https` on the LAN, `http` on loopback.
pub fn link(scheme: &str, ip: IpAddr, port: u16, code: &str) -> String {
    format!("{scheme}://{}/#code={code}", SocketAddr::new(ip, port))
}

/// This computer's LAN address: the one its default route leaves from.
/// Connecting a UDP socket sends nothing.
pub fn lan_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebAccessTarget {
    /// Network label, e.g. "LAN" or "Tailscale".
    pub label: String,
    /// Full pairing link with `#code=…`.
    pub url: String,
    /// One-scan QR code SVG (`nyx_core::msg_channels::qr_svg`).
    pub qr_svg: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebAccessView {
    pub on: bool,
    /// Empty while off.
    pub code: String,
    /// Pairing links, the LAN one first.
    pub links: Vec<String>,
    /// SHA-256 of the HTTPS certificate, `AB:CD:…`, to compare with the
    /// browser's. Empty while off.
    pub fingerprint: String,
    /// One-scan QR code SVG for the primary pairing target; empty while off.
    #[serde(default)]
    pub qr_svg: String,
    /// Named pairing targets (LAN first, then Tailscale / other networks).
    #[serde(default)]
    pub targets: Vec<WebAccessTarget>,
    /// Whether non-loopback LAN listeners are enabled in Settings (`allowLanListeners`).
    #[serde(default)]
    pub lan_allowed: bool,
}

const QR_MIN_PX: u32 = 220;

/// Collects reachable LAN and overlay (`fleet_lan::is_other_network()`) IPs
/// with human labels, keeping LAN first and Tailscale before other overlays.
pub fn collect_target_ips(
    default_lan: Option<IpAddr>,
    ifaces: &[nyx_core::fleet_lan::NetIface],
) -> Vec<(String, IpAddr)> {
    let mut out: Vec<(String, IpAddr)> = Vec::new();
    let pick = nyx_core::fleet_lan::pick_share_addresses(ifaces);
    let primary = default_lan.or_else(|| {
        pick.primary_ip
            .as_deref()
            .and_then(|s| s.parse::<IpAddr>().ok())
    });
    if let Some(ip) = primary {
        if !ip.is_unspecified() && !ip.is_loopback() {
            out.push(("LAN".to_string(), ip));
        }
    }
    let mut overlays: Vec<(String, IpAddr)> = Vec::new();
    for iface in ifaces {
        if nyx_core::fleet_lan::is_hidden_adapter(&iface.name) {
            continue;
        }
        let Some(label) = nyx_core::fleet_lan::is_other_network(&iface.name, &iface.ip) else {
            continue;
        };
        let Ok(ip) = iface.ip.parse::<IpAddr>() else {
            continue;
        };
        if ip.is_unspecified() || ip.is_loopback() {
            continue;
        }
        if let IpAddr::V4(v4) = ip {
            if v4.is_link_local() || v4.is_multicast() {
                continue;
            }
        }
        if out.iter().any(|(_, existing)| *existing == ip)
            || overlays.iter().any(|(_, existing)| *existing == ip)
        {
            continue;
        }
        overlays.push((label.to_string(), ip));
    }
    overlays.sort_by_key(|(label, _)| if label == "Tailscale" { 0u8 } else { 1u8 });
    out.extend(overlays);
    out
}

/// Builds pairing targets with one-scan QR SVGs (`qrcode` crate via `qr_svg`).
pub fn build_targets(
    scheme: &str,
    port: u16,
    code: &str,
    default_lan: Option<IpAddr>,
    ifaces: &[nyx_core::fleet_lan::NetIface],
) -> Vec<WebAccessTarget> {
    collect_target_ips(default_lan, ifaces)
        .into_iter()
        .map(|(label, ip)| {
            let url = link(scheme, ip, port, code);
            let qr_svg = nyx_core::msg_channels::qr_svg(&url, QR_MIN_PX).unwrap_or_default();
            WebAccessTarget { label, url, qr_svg }
        })
        .collect()
}

/// Runs a web command (one of [`WEB_COMMANDS`]) with its JSON arguments.
pub type Dispatch = Arc<dyn Fn(&str, Value) -> Result<Value, String> + Send + Sync>;
/// A UI file by path: its bytes and MIME type.
pub type Assets = Arc<dyn Fn(&str) -> Option<(Vec<u8>, String)> + Send + Sync>;

struct Running {
    pairing: Shared,
    /// Bind address for the active listener (`127.0.0.1` by default, `0.0.0.0` with LAN opt-in).
    bind: IpAddr,
    /// The plain server's port: on loopback only when `front` serves the LAN.
    port: u16,
    server: Arc<Server>,
    /// The HTTPS front on the LAN, with its certificate's fingerprint.
    front: Option<(crate::remote_tls::Front, String)>,
    /// Verified Tailscale MagicDNS hostname when Tailscale HTTPS is active.
    tailscale_dns: Option<String>,
}

type Streams = Arc<Mutex<Hub>>;
type Chats = Arc<Mutex<HashSet<String>>>;
type Shared = Arc<Mutex<Pairing>>;

/// The open event streams and the recent frames they were sent, numbered,
/// so a tab whose stream dropped gets what it missed when it reopens.
#[derive(Default)]
struct Hub {
    txs: Vec<SyncSender<String>>,
    /// The last [`REPLAY`] frames, oldest first, by id.
    log: VecDeque<(u64, String)>,
    /// The id of the newest frame; 0 before the first.
    last: u64,
}

impl Hub {
    /// Ends every stream and forgets the frames; ids keep counting.
    fn clear(&mut self) {
        self.txs.clear();
        self.log.clear();
    }

    /// Numbers a frame, keeps it for replay and sends it to every stream. A
    /// stream with no room left is dropped. True when some stream took it.
    fn send(&mut self, event: &str, payload: &Value) -> bool {
        self.last += 1;
        let text = frame(self.last, event, payload);
        if self.log.len() == REPLAY {
            self.log.pop_front();
        }
        self.log.push_back((self.last, text.clone()));
        self.txs.retain(|tx| match tx.try_send(text.clone()) {
            Ok(()) => true,
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                eprintln!("[remote] dropping slow SSE subscriber queue after full buffer");
                false
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
        });
        !self.txs.is_empty()
    }

    /// What a tab that last saw `since` missed: the frames after it, or a
    /// gap frame (carrying the newest id) when some are no longer kept.
    fn missed(&self, since: u64) -> Vec<String> {
        if since == self.last {
            return Vec::new();
        }
        let kept_from = self.log.front().map_or(self.last + 1, |(id, _)| *id);
        if since > self.last || since + 1 < kept_from {
            return vec![frame(self.last, GAP_EVENT, &Value::Null)];
        }
        self.log
            .iter()
            .filter(|(id, _)| *id > since)
            .map(|(_, text)| text.clone())
            .collect()
    }
}

/// The pairing code and when a paired browser last used it.
struct Pairing {
    code: String,
    used: Instant,
    /// The browsers using this code, for the Devices page; a new code starts empty.
    browsers: crate::remote_devices::Browsers,
}

impl Pairing {
    fn new(now: Instant) -> Self {
        Self {
            code: nyx_core::new_token(),
            used: now,
            browsers: Default::default(),
        }
    }

    /// Swaps in a fresh code once this one went unused for [`IDLE`]. True when it did.
    fn renew_if_idle(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.used) < IDLE {
            return false;
        }
        *self = Self::new(now);
        true
    }

    /// Whether `header` carries the live code; a match counts as use.
    fn admit(&mut self, header: Option<&str>, now: Instant) -> bool {
        let ok = authorized(header, &self.code);
        if ok {
            self.used = now;
        }
        ok
    }
}

/// Locks the pairing, first renewing an idle code. With no remembered phone,
/// a renewal also ends every open stream and forgets the browsers' chats, as
/// turning web access off does. A remembered phone keeps those sessions.
fn live<'a>(
    pairing: &'a Shared,
    streams: &Streams,
    chats: &Chats,
    remembered: &Mutex<crate::remote_devices::RememberedStore>,
    now: Instant,
) -> MutexGuard<'a, Pairing> {
    let mut live = pairing.lock().unwrap_or_else(|e| e.into_inner());
    if live.renew_if_idle(now) {
        let phones_active = !remembered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .devices
            .is_empty();
        if !phones_active {
            streams.lock().unwrap_or_else(|e| e.into_inner()).clear();
            chats.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }
    live
}

/// A conversation id as chats have them: 1 to 64 letters, digits, `-` and
/// `_`, the same rule as its folder name (`attach.rs`).
fn chat_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// How many sent alert ids are remembered; the oldest drops first.
const SENT_ALERTS_KEPT: usize = 512;

/// The alert ids already sent, so a repeat goes out once. Bounded: past
/// `SENT_ALERTS_KEPT` only the oldest id is forgotten, never the recent ones.
#[derive(Default)]
struct SentAlerts {
    order: VecDeque<String>,
    seen: HashSet<String>,
}

impl SentAlerts {
    /// True the first time `id` is seen; it is remembered from then on.
    fn first_time(&mut self, id: &str) -> bool {
        if !self.seen.insert(id.to_string()) {
            return false;
        }
        self.order.push_back(id.to_string());
        while self.order.len() > SENT_ALERTS_KEPT {
            if let Some(oldest) = self.order.pop_front() {
                self.seen.remove(&oldest);
            }
        }
        true
    }
}

#[derive(Default)]
pub struct WebAccess {
    running: Mutex<Option<Running>>,
    streams: Streams,
    /// The conversations a browser started. Only their events go out, so a
    /// chat in the window stays in the window.
    chats: Chats,
    /// Running companion host port on loopback, for browser companion proxy calls.
    companion_port: Arc<Mutex<Option<u16>>>,
    /// Persisted revocable phone tokens ("Remember this phone").
    remembered: Arc<Mutex<crate::remote_devices::RememberedStore>>,
    /// Config directory where `web-access/remembered-phones.json` lives.
    store_dir: Mutex<Option<PathBuf>>,
    /// Deduplication set for emitted remote alert ids.
    sent_alerts: Mutex<SentAlerts>,
}

/// This device's Tailscale MagicDNS name, when Tailscale runs. Phones have
/// no Tailscale detection, so Web access there serves its own cert only.
#[cfg(desktop)]
fn tailscale_dns_name() -> Option<String> {
    let ts = crate::fleet_remote::detect_tailscale();
    ts.running.then_some(ts.self_dns_name).flatten()
}

#[cfg(mobile)]
fn tailscale_dns_name() -> Option<String> {
    None
}

impl WebAccess {
    pub fn set_companion_port(&self, port: Option<u16>) {
        *self
            .companion_port
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = port;
    }

    /// Preferred origin for the running Web access listener, suitable for
    /// `NodeHost::set_allowed_origin`.
    /// Effective bind IP for the running Web access listener, if active.
    pub fn bind_ip(&self) -> Option<IpAddr> {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|r| r.bind)
    }

    pub fn primary_origin(&self) -> Option<String> {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let run = running.as_ref()?;
        match &run.front {
            Some((front, _)) => {
                let host = if run.bind.is_loopback() {
                    IpAddr::V4(Ipv4Addr::LOCALHOST)
                } else {
                    lan_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
                };
                Some(format!("https://{}", SocketAddr::new(host, front.port)))
            }
            None => Some(format!(
                "http://{}",
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), run.port)
            )),
        }
    }
    pub fn view(&self) -> WebAccessView {
        let store_lan_allowed = self
            .store_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            .is_some_and(nyx_core::fleet_lan::lan_bind_allowed);
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        match running.as_ref() {
            None => WebAccessView {
                on: false,
                code: String::new(),
                links: Vec::new(),
                fingerprint: String::new(),
                qr_svg: String::new(),
                targets: Vec::new(),
                lan_allowed: store_lan_allowed,
            },
            Some(run) => {
                let code = live(
                    &run.pairing,
                    &self.streams,
                    &self.chats,
                    &self.remembered,
                    Instant::now(),
                )
                .code
                .clone();
                let lan = match &run.front {
                    Some((front, _)) => ("https", front.port),
                    None => ("http", run.port),
                };
                let mut targets = if run.bind.is_loopback() {
                    Vec::new()
                } else {
                    let ifaces = nyx_core::fleet_lan::live_ifaces();
                    build_targets(lan.0, lan.1, &code, lan_ip(), &ifaces)
                };
                if let Some(dns) = &run.tailscale_dns {
                    let ts_url = format!("https://{dns}:{}/#code={code}", lan.1);
                    let ts_qr =
                        nyx_core::msg_channels::qr_svg(&ts_url, QR_MIN_PX).unwrap_or_default();
                    let ts_target = WebAccessTarget {
                        label: "Tailscale".to_string(),
                        url: ts_url,
                        qr_svg: ts_qr,
                    };
                    if let Some(existing) = targets.iter_mut().find(|t| t.label == "Tailscale") {
                        *existing = ts_target;
                    } else {
                        targets.push(ts_target);
                    }
                }
                let mut links: Vec<String> = targets.iter().map(|t| t.url.clone()).collect();
                if let Some((front, _)) = &run.front {
                    if run.bind.is_loopback() {
                        links.push(link(
                            "https",
                            IpAddr::V4(Ipv4Addr::LOCALHOST),
                            front.port,
                            &code,
                        ));
                    }
                }
                links.push(link(
                    "http",
                    IpAddr::V4(Ipv4Addr::LOCALHOST),
                    run.port,
                    &code,
                ));
                let qr_svg = targets
                    .first()
                    .map(|t| t.qr_svg.clone())
                    .or_else(|| {
                        links.first().and_then(|url| {
                            nyx_core::msg_channels::qr_svg(url, QR_MIN_PX)
                                .inspect_err(|err| {
                                    eprintln!("[remote] failed to render pairing QR SVG: {err}");
                                })
                                .ok()
                        })
                    })
                    .unwrap_or_default();
                WebAccessView {
                    on: true,
                    code,
                    links,
                    fingerprint: run
                        .front
                        .as_ref()
                        .map(|(_, print)| print.clone())
                        .unwrap_or_default(),
                    qr_svg,
                    targets,
                    lan_allowed: !run.bind.is_loopback() || store_lan_allowed,
                }
            }
        }
    }

    /// Serves on `bind:port` with a new pairing code. Already on: no change.
    /// With `tls`, the certificate's folder, `bind:port` is HTTPS
    /// (`remote_tls`) and the plain server listens on a loopback port only.
    pub fn start(
        &self,
        bind: IpAddr,
        port: u16,
        tls: Option<&Path>,
        dispatch: Dispatch,
        assets: Assets,
    ) -> Result<WebAccessView, String> {
        let pre_ts_cert = match tls {
            Some(dir) if !bind.is_loopback() => tailscale_dns_name()
                .map(|s| s.trim().trim_end_matches('.').to_string())
                .filter(|s| crate::remote_tls::valid_magic_dns(s))
                .and_then(|dns| {
                    crate::remote_tls::load_or_fetch_tailscale_cert(dir, &dns)
                        .map(|ts_cert| (dns, ts_cert))
                }),
            _ => None,
        };
        {
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if running.is_none() {
                let store_dir = tls.map(Path::to_path_buf);
                // Same lock order as forgetting, so a phone forgotten now stays gone.
                let mut rem = self.remembered.lock().unwrap_or_else(|e| e.into_inner());
                *self.store_dir.lock().unwrap_or_else(|e| e.into_inner()) = store_dir.clone();
                if let Some(dir) = &store_dir {
                    *rem = crate::remote_devices::RememberedStore::load(dir);
                }
                drop(rem);
                let plain = match tls {
                    Some(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
                    None => SocketAddr::new(bind, port),
                };
                let server = Server::http(plain)
                    .map_err(|err| format!("Web access couldn't start on port {port}: {err}"))?;
                let inner = server.server_addr().to_ip().unwrap_or(plain);
                let target_ips: Vec<IpAddr> = if bind.is_loopback() {
                    Vec::new()
                } else {
                    collect_target_ips(lan_ip(), &nyx_core::fleet_lan::live_ifaces())
                        .into_iter()
                        .map(|(_, ip)| ip)
                        .collect()
                };
                let (front, tailscale_dns) = match tls {
                    Some(dir) => {
                        let mut hosts = vec!["localhost".to_string(), "127.0.0.1".to_string()];
                        for ip in &target_ips {
                            let s = ip.to_string();
                            if !hosts.contains(&s) {
                                hosts.push(s);
                            }
                        }
                        let cert = crate::remote_tls::Cert::load_or_make(dir, &hosts)?;
                        let print = cert.fingerprint()?;
                        let ts_cert = if bind.is_loopback() {
                            None
                        } else {
                            pre_ts_cert
                        };
                        let front = crate::remote_tls::serve_sni(
                            SocketAddr::new(bind, port),
                            inner,
                            &cert,
                            ts_cert.as_ref().map(|(dns, c)| (dns.as_str(), c)),
                        )?;
                        let ts_dns = ts_cert.map(|(dns, _)| dns);
                        (Some((front, print)), ts_dns)
                    }
                    None => (None, None),
                };
                let port = inner.port();
                let mut allowed_origins = vec![
                    format!(
                        "http://{}",
                        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
                    ),
                    format!("http://localhost:{port}"),
                ];
                if let Some((front, _)) = &front {
                    for ip in &target_ips {
                        allowed_origins
                            .push(format!("https://{}", SocketAddr::new(*ip, front.port)));
                    }
                    if let Some(dns) = &tailscale_dns {
                        allowed_origins.push(format!("https://{dns}:{}", front.port));
                    }
                    allowed_origins.push(format!("https://127.0.0.1:{}", front.port));
                    allowed_origins.push(format!("https://localhost:{}", front.port));
                }
                let server = Arc::new(server);
                let pairing = Arc::new(Mutex::new(Pairing::new(Instant::now())));
                let job = Job {
                    pairing: Arc::clone(&pairing),
                    streams: Arc::clone(&self.streams),
                    chats: Arc::clone(&self.chats),
                    dispatch,
                    assets,
                    companion_port: Arc::clone(&self.companion_port),
                    allowed_origins: Arc::new(allowed_origins),
                    remembered: Arc::clone(&self.remembered),
                    store_dir,
                };
                let accept = Arc::clone(&server);
                std::thread::spawn(move || accept_loop(&accept, &job));
                let kick = Arc::downgrade(&server);
                std::thread::spawn(move || nudge_pool(&kick, inner));
                *running = Some(Running {
                    pairing,
                    bind,
                    port,
                    server,
                    front,
                    tailscale_dns,
                });
            }
        }
        Ok(self.view())
    }

    /// Stops serving; the code stops working and every event stream ends.
    pub fn stop(&self) {
        let stopped = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(run) = stopped {
            run.server.unblock();
        }
        self.chats.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Emits a scoped `remote://alert` notification on active paired SSE streams.
    /// Returns false if web access is off, already sent, or scoped to an unowned chat.
    pub fn notify_alert(&self, alert: &RemoteAlert) -> bool {
        if self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            return false;
        }
        if let Some(chat) = alert.conversation_id.as_deref() {
            if !chat.is_empty() && !self.owns(chat) {
                return false;
            }
        }
        if !self
            .sent_alerts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .first_time(&alert.id)
        {
            return false;
        }
        let payload = serde_json::to_value(alert).unwrap_or(Value::Null);
        let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        let delivered = streams.send(ALERT_EVENT, &payload);
        drop(streams);
        delivered
    }

    /// Hands an event to every paired browser, and keeps it for a tab that
    /// is reconnecting. Also emits scoped `remote://alert` frames for
    /// Needs-you asks and completed runs on web-owned chats.
    pub fn broadcast(&self, event: &str, payload: &str) {
        let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        let payload: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
        let chat = payload["conversationId"].as_str().unwrap_or_default();
        if !self
            .chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(chat)
        {
            return;
        }
        let delivered = streams.send(event, &payload);
        let seq = streams.last;
        drop(streams);
        // A browser getting its chat's events is using the pairing.
        if delivered {
            if let Some(run) = self
                .running
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                run.pairing.lock().unwrap_or_else(|e| e.into_inner()).used = Instant::now();
            }
        }
        if event == "chat://event" {
            if let Some(alert) = chat_alert_from_event(chat, &payload["event"], seq) {
                let _ = self.notify_alert(&alert);
            }
        }
    }

    /// Reads the remembered phones saved under `dir` once, so they can be
    /// listed and revoked before web access has started.
    pub fn load_store(&self, dir: &Path) {
        let mut rem = self.remembered.lock().unwrap_or_else(|e| e.into_inner());
        let mut store_dir = self.store_dir.lock().unwrap_or_else(|e| e.into_inner());
        if store_dir.is_none() {
            *rem = crate::remote_devices::RememberedStore::load(dir);
            *store_dir = Some(dir.to_path_buf());
        }
    }

    /// The Devices page: this computer, whether web access is on, and the
    /// browsers paired with the live code. Read from memory only.
    pub fn devices(&self) -> crate::remote_devices::DevicesView {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let (on, lan, browsers) = match running.as_ref() {
            None => (false, String::new(), Vec::new()),
            Some(run) => {
                let browsers = live(
                    &run.pairing,
                    &self.streams,
                    &self.chats,
                    &self.remembered,
                    Instant::now(),
                )
                .browsers
                .views();
                let (scheme, port) = match &run.front {
                    Some((front, _)) => ("https", front.port),
                    None => ("http", run.port),
                };
                let lan = if run.bind.is_loopback() {
                    format!(
                        "{scheme}://{}",
                        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
                    )
                } else {
                    lan_ip()
                        .map(|ip| format!("{scheme}://{}", SocketAddr::new(ip, port)))
                        .unwrap_or_default()
                };
                (true, lan, browsers)
            }
        };
        let remembered = self
            .remembered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views();
        crate::remote_devices::DevicesView {
            computer: crate::remote_devices::computer_name(),
            on,
            lan,
            browsers,
            remembered,
        }
    }

    /// Revokes one remembered phone token immediately (`401`), persists the
    /// removal, and drops active streams so the forgotten device disconnects.
    pub fn forget_device(&self, id: &str) -> crate::remote_devices::DevicesView {
        let removed = {
            let mut rem = self.remembered.lock().unwrap_or_else(|e| e.into_inner());
            let removed = rem.forget(id);
            if removed {
                if let Some(dir) = self
                    .store_dir
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_deref()
                {
                    if let Err(err) = rem.save(dir) {
                        eprintln!("remote: failed to save remembered devices after forget: {err}");
                    }
                }
            }
            removed
        };
        if removed {
            self.streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.chats.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        self.devices()
    }

    /// Signs out every browser: a new pairing code, so the old one gets a
    /// 401, clears all remembered phones, ends every event stream, and forgets
    /// browsers' chats. Web access stays on. Off: still clears remembered phones.
    pub fn forget_all(&self) -> crate::remote_devices::DevicesView {
        {
            let mut rem = self.remembered.lock().unwrap_or_else(|e| e.into_inner());
            rem.forget_all();
            if let Some(dir) = self
                .store_dir
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_deref()
            {
                if let Err(err) = rem.save(dir) {
                    eprintln!("remote: failed to save remembered devices after forget_all: {err}");
                }
            }
        }
        if let Some(run) = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            *run.pairing.lock().unwrap_or_else(|e| e.into_inner()) = Pairing::new(Instant::now());
            self.streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.chats.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        self.devices()
    }

    /// A conversation a browser started.
    pub fn owns(&self, conversation_id: &str) -> bool {
        self.chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(conversation_id)
    }

    /// A browser started (or continues) this conversation. False, and not
    /// kept, when the id isn't one a chat can have.
    pub fn adopt(&self, conversation_id: &str) -> bool {
        if !chat_id(conversation_id) {
            return false;
        }
        self.chats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(conversation_id.to_string());
        true
    }
}

struct Job {
    pairing: Shared,
    streams: Streams,
    chats: Chats,
    dispatch: Dispatch,
    assets: Assets,
    companion_port: Arc<Mutex<Option<u16>>>,
    allowed_origins: Arc<Vec<String>>,
    remembered: Arc<Mutex<crate::remote_devices::RememberedStore>>,
    store_dir: Option<PathBuf>,
}

impl Job {
    fn browsers(&self, change: impl FnOnce(&mut crate::remote_devices::Browsers)) {
        change(
            &mut self
                .pairing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .browsers,
        );
    }
}

fn accept_loop(server: &Server, job: &Job) {
    let in_flight = Arc::new(AtomicUsize::new(0));
    let node_polls = Arc::new(AtomicUsize::new(0));
    let busy_503 = Arc::new(AtomicUsize::new(0));
    for req in server.incoming_requests() {
        if in_flight.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
            in_flight.fetch_sub(1, Ordering::SeqCst);
            if busy_503.fetch_add(1, Ordering::SeqCst) < 8 {
                let busy = Arc::clone(&busy_503);
                std::thread::spawn(move || {
                    struct BusyGuard(Arc<AtomicUsize>);
                    impl Drop for BusyGuard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    let _g = BusyGuard(busy);
                    send_json(
                        req,
                        503,
                        &json!({
                            "ok": false,
                            "error": format!("{} is busy. Try again.", nyx_core::brand::product_name())
                        }),
                    );
                });
            } else {
                busy_503.fetch_sub(1, Ordering::SeqCst);
                drop(req);
            }
            continue;
        }
        let slot = Slot(Arc::clone(&in_flight));
        let polls = Arc::clone(&node_polls);
        let job = Job {
            pairing: Arc::clone(&job.pairing),
            streams: Arc::clone(&job.streams),
            chats: Arc::clone(&job.chats),
            dispatch: Arc::clone(&job.dispatch),
            assets: Arc::clone(&job.assets),
            companion_port: Arc::clone(&job.companion_port),
            allowed_origins: Arc::clone(&job.allowed_origins),
            remembered: Arc::clone(&job.remembered),
            store_dir: job.store_dir.clone(),
        };
        std::thread::spawn(move || handle(req, &job, slot, polls));
    }
}

/// How often the server pokes its own worker pool (see `nudge_pool`).
const NUDGE_EVERY: Duration = Duration::from_millis(200);

/// tiny_http 0.12 hands each connection to a worker pool that can miss a
/// wakeup: when two connections land before a woken worker takes its task,
/// the second one waits in the queue until another worker frees up or a new
/// connection arrives. Keep-alive sockets hold workers, so a page's last
/// file could wait for good. An empty connection now and then makes the pool
/// start a worker, which runs anything left in the queue. Ends with the server.
fn nudge_pool(server: &std::sync::Weak<Server>, addr: SocketAddr) {
    let ip = match addr.ip() {
        ip if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        ip => ip,
    };
    let addr = SocketAddr::new(ip, addr.port());
    while server.upgrade().is_some() {
        std::thread::sleep(NUDGE_EVERY);
        let _ = std::net::TcpStream::connect_timeout(&addr, NUDGE_EVERY);
    }
}

/// One call being handled; frees its place when the handler ends, even on a panic.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn handle(mut req: Request, job: &Job, slot: Slot, node_polls: Arc<AtomicUsize>) {
    let auth = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .map(|h| h.value.as_str().to_string());
    let agent = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("User-Agent"))
        .map(|h| h.value.as_str().to_string())
        .unwrap_or_default();
    let now = Instant::now();
    let now_ms = nyx_core::now_ms();
    let (paired_code, remembered_hit) = {
        let mut live = live(&job.pairing, &job.streams, &job.chats, &job.remembered, now);
        let by_code = live.admit(auth.as_deref(), now);
        let by_remembered = if !by_code {
            job.remembered
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .admit(auth.as_deref(), now_ms)
        } else {
            None
        };
        if by_remembered.is_some() {
            live.used = now;
        }
        if by_code || by_remembered.is_some() {
            live.browsers.saw(&agent, now_ms);
        }
        (by_code, by_remembered.is_some())
    };
    let paired = paired_code || remembered_hit;
    match route(req.method(), req.url()) {
        Route::Hello => send_json(req, 200, &json!({ "kind": KIND, "version": VERSION })),
        Route::Events | Route::Remember | Route::Tts if !paired => refuse(req),
        Route::Events => {
            // A stream lasts as long as the tab; it doesn't hold a call's place.
            drop(slot);
            let since = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Last-Event-ID"))
                .and_then(|h| h.value.as_str().trim().parse::<u64>().ok());
            stream(req, &job.streams, since);
        }
        Route::Remember => {
            let mut body = Vec::new();
            let _ = req.as_reader().take(4096).read_to_end(&mut body);
            let custom_agent = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|v| v["name"].as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty());
            if remembered_hit && !paired_code {
                return send_json(req, 200, &json!({ "ok": true, "alreadyRemembered": true }));
            }
            let agent_str = custom_agent.unwrap_or_else(|| agent.clone());
            let mut rem = job.remembered.lock().unwrap_or_else(|e| e.into_inner());
            let (record, token) = rem.remember(&agent_str, now_ms);
            let view = crate::remote_devices::RememberedDeviceView {
                id: record.id,
                name: record.name,
                paired_at: record.paired_at,
                last_used: record.last_used,
            };
            if let Some(dir) = &job.store_dir {
                if let Err(err) = rem.save(dir) {
                    rem.forget(&view.id);
                    return send_json(req, 500, &json!({ "ok": false, "error": err }));
                }
            }
            send_json(
                req,
                200,
                &json!({ "ok": true, "token": token, "device": view }),
            );
        }
        Route::Tts => {
            let mut body = Vec::new();
            let read = req.as_reader().take(16 * 1024 + 1).read_to_end(&mut body);
            if read.is_err() || body.len() > 16 * 1024 {
                return send_json(
                    req,
                    413,
                    &json!({ "ok": false, "error": "That TTS request is too big." }),
                );
            }
            let Ok(args) = serde_json::from_slice::<Value>(&body) else {
                return send_json(req, 400, &json!({ "ok": false, "error": "Bad TTS JSON." }));
            };
            match (job.dispatch)("speak_remote", args) {
                Ok(spoken) => {
                    use base64::Engine as _;
                    let mime = spoken["mime"].as_str().unwrap_or("audio/mpeg");
                    let audio_b64 = spoken["audio"].as_str().unwrap_or_default();
                    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(audio_b64)
                    else {
                        return send_json(
                            req,
                            500,
                            &json!({ "ok": false, "error": "Malformed speech audio." }),
                        );
                    };
                    let mut res = Response::from_data(bytes).with_status_code(200);
                    for (name, value) in [
                        ("Content-Type", mime),
                        ("Cache-Control", "no-store"),
                        ("X-Content-Type-Options", "nosniff"),
                        ("Referrer-Policy", "no-referrer"),
                    ] {
                        if let Some(h) = header(name, value) {
                            res.add_header(h);
                        }
                    }
                    let _ = req.respond(res);
                }
                Err(error) => send_json(req, 400, &json!({ "ok": false, "error": error })),
            }
        }
        Route::Call(_) if !paired => refuse(req),
        Route::Call(command) => {
            let mut body = Vec::new();
            let read = req
                .as_reader()
                .take(MAX_BODY as u64 + 1)
                .read_to_end(&mut body);
            if read.is_err() || body.len() > MAX_BODY {
                return send_json(
                    req,
                    413,
                    &json!({ "ok": false, "error": "That request is too big." }),
                );
            }
            let args = if body.iter().all(u8::is_ascii_whitespace) {
                Ok(json!({}))
            } else {
                serde_json::from_slice::<Value>(&body).map_err(|err| err.to_string())
            };
            let mut reply = match args {
                Err(err) => json!({ "ok": false, "error": format!("Bad arguments: {err}") }),
                Ok(_) if !web_command(&command) => json!({ "ok": false, "error": refused() }),
                Ok(args) => {
                    let chat = (command == "send_chat")
                        .then(|| args["conversationId"].as_str().map(str::to_string))
                        .flatten();
                    if let Some(chat) = &chat {
                        job.browsers(|b| b.chat(&agent, chat, true));
                    }
                    let reply = match (job.dispatch)(&command, args) {
                        Ok(value) => json!({ "ok": true, "value": value }),
                        Err(error) => json!({ "ok": false, "error": error }),
                    };
                    // A chat the desktop kept for itself isn't this browser's.
                    if let Some(chat) = &chat {
                        let kept = job
                            .chats
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .contains(chat);
                        job.browsers(|b| b.chat(&agent, chat, kept));
                    }
                    reply
                }
            };
            // The newest event id once the command ran: the page waits for
            // its stream to reach it, so a chat's events land before the
            // call that ran the chat returns.
            reply["seq"] = json!(job.streams.lock().unwrap_or_else(|e| e.into_inner()).last);
            send_json(req, 200, &reply);
        }
        Route::Page(path) => page(req, &path, &job.assets),
        Route::AppFrame => send(
            req,
            200,
            crate::mcp_app_frame::HTML.as_bytes().to_vec(),
            "text/html; charset=utf-8",
            &[("Content-Security-Policy", crate::mcp_app_frame::CSP)],
        ),
        Route::Node(subpath) => proxy_node(req, job, slot, node_polls, &subpath),
        Route::Wrong(status) => {
            send_json(req, status, &json!({ "ok": false, "error": "Not found." }))
        }
    }
}

const NODE_PROXY_TIMEOUT: Duration = Duration::from_secs(35);

fn forward_node_request(
    port: u16,
    method: &str,
    subpath: &str,
    origin: Option<&str>,
    auth: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
) -> Result<(u16, Vec<u8>, String, Option<String>), String> {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))
        .map_err(|_| "Companions host is unreachable.".to_string())?;
    let _ = stream.set_read_timeout(Some(NODE_PROXY_TIMEOUT));
    let _ = stream.set_write_timeout(Some(NODE_PROXY_TIMEOUT));
    let mut wire = format!(
        "{method} {NODE_PREFIX}{subpath} HTTP/1.0\r\n\
         Host: 127.0.0.1:{port}\r\nConnection: close\r\n"
    );
    if let Some(origin) = origin {
        wire.push_str(&format!("Origin: {origin}\r\n"));
    }
    if let Some(auth) = auth {
        wire.push_str(&format!("Authorization: {auth}\r\n"));
    }
    if let Some(ctype) = content_type {
        wire.push_str(&format!("Content-Type: {ctype}\r\n"));
    }
    wire.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    stream
        .write_all(wire.as_bytes())
        .and_then(|()| stream.write_all(body))
        .map_err(|_| "Couldn't reach companions host.".to_string())?;
    let mut raw = Vec::new();
    let max_resp = MAX_BODY + 8192;
    stream
        .take(max_resp as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "Companions host didn't answer.".to_string())?;
    if raw.len() > max_resp {
        return Err("Companions host reply is too large.".to_string());
    }
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "Malformed reply from companions host.".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let resp_body = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(502);
    let mut ctype = "application/json".to_string();
    let mut allow_origin = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let key = name.trim().to_ascii_lowercase();
        let val = value.trim();
        if key == "content-type" && !val.is_empty() {
            ctype = val.to_string();
        } else if key == "access-control-allow-origin" && !val.is_empty() {
            allow_origin = Some(val.to_string());
        }
    }
    Ok((status, resp_body, ctype, allow_origin))
}

fn has_bearer_token(auth: Option<&str>) -> bool {
    auth.is_some_and(|h| {
        let t = h.trim();
        t.get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("bearer "))
            && !t[7..].trim().is_empty()
    })
}

fn finish_node_send(
    req: Request,
    status: u16,
    body: Vec<u8>,
    content_type: &str,
    extra: &[(&str, &str)],
    slot: &mut Option<Slot>,
    poll_slot: &mut Option<Slot>,
) {
    // Release both slots before writing the response so a client observing the
    // reply (or immediately retrying at MAX_NODE_POLLS) never races the drop.
    slot.take();
    poll_slot.take();
    send(req, status, body, content_type, extra);
}

fn finish_node_json(
    req: Request,
    status: u16,
    body: &Value,
    slot: &mut Option<Slot>,
    poll_slot: &mut Option<Slot>,
) {
    slot.take();
    poll_slot.take();
    send_json(req, status, body);
}

fn proxy_node(
    mut req: Request,
    job: &Job,
    slot: Slot,
    node_polls: Arc<AtomicUsize>,
    subpath: &str,
) {
    let mut slot = Some(slot);
    let mut poll_slot: Option<Slot> = None;
    let origin = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("Origin"))
        .map(|h| h.value.as_str().trim().to_string());
    if let Some(ref origin) = origin {
        if !job.allowed_origins.iter().any(|allowed| allowed == origin) {
            return finish_node_json(
                req,
                403,
                &json!({ "ok": false, "error": "Origin not allowed." }),
                &mut slot,
                &mut poll_slot,
            );
        }
    }
    let port = *job.companion_port.lock().unwrap_or_else(|e| e.into_inner());
    let Some(port) = port else {
        return finish_node_json(
            req,
            503,
            &json!({ "ok": false, "error": "Companions are off on this computer." }),
            &mut slot,
            &mut poll_slot,
        );
    };
    let method = match req.method() {
        Method::Get => "GET",
        Method::Post => "POST",
        Method::Options => "OPTIONS",
        _ => {
            return finish_node_json(
                req,
                405,
                &json!({ "ok": false, "error": "Method not allowed." }),
                &mut slot,
                &mut poll_slot,
            );
        }
    };
    let auth = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .map(|h| h.value.as_str().to_string());
    let content_type = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("Content-Type"))
        .map(|h| h.value.as_str().to_string());
    let mut body = Vec::new();
    let read = req
        .as_reader()
        .take(MAX_BODY as u64 + 1)
        .read_to_end(&mut body);
    if read.is_err() || body.len() > MAX_BODY {
        return finish_node_json(
            req,
            413,
            &json!({ "ok": false, "error": "That request is too big." }),
            &mut slot,
            &mut poll_slot,
        );
    }
    if subpath == "/next" && method == "GET" && has_bearer_token(auth.as_deref()) {
        if node_polls.fetch_add(1, Ordering::SeqCst) >= MAX_NODE_POLLS {
            node_polls.fetch_sub(1, Ordering::SeqCst);
            return finish_node_json(
                req,
                503,
                &json!({ "ok": false, "error": "Too many companion polls." }),
                &mut slot,
                &mut poll_slot,
            );
        }
        // Release the API slot while the authenticated long-poll waits.
        slot.take();
        poll_slot = Some(Slot(node_polls));
    }
    match forward_node_request(
        port,
        method,
        subpath,
        origin.as_deref(),
        auth.as_deref(),
        content_type.as_deref(),
        &body,
    ) {
        Ok((status, resp_body, resp_ctype, allow_origin)) => {
            let mut extra: Vec<(&str, &str)> = Vec::new();
            if let Some(ref orig) = allow_origin {
                extra.push(("Access-Control-Allow-Origin", orig.as_str()));
                extra.push(("Vary", "Origin"));
                if status == 204 {
                    extra.push(("Access-Control-Allow-Methods", "GET, POST, OPTIONS"));
                    extra.push((
                        "Access-Control-Allow-Headers",
                        "Authorization, Content-Type",
                    ));
                }
            }
            finish_node_send(
                req,
                status,
                resp_body,
                &resp_ctype,
                &extra,
                &mut slot,
                &mut poll_slot,
            );
        }
        Err(err) => finish_node_json(
            req,
            502,
            &json!({ "ok": false, "error": err }),
            &mut slot,
            &mut poll_slot,
        ),
    }
}

fn header(name: &str, value: &str) -> Option<Header> {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).ok()
}

fn send(req: Request, status: u16, body: Vec<u8>, content_type: &str, extra: &[(&str, &str)]) {
    let mut res = Response::from_data(body).with_status_code(status);
    let base = [
        ("Content-Type", content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Referrer-Policy", "no-referrer"),
    ];
    for (name, value) in base.iter().chain(extra) {
        if let Some(h) = header(name, value) {
            res.add_header(h);
        }
    }
    let _ = req.respond(res);
}

fn send_json(req: Request, status: u16, body: &Value) {
    send(
        req,
        status,
        body.to_string().into_bytes(),
        "application/json",
        &[],
    );
}

fn chat_alert_from_event(chat: &str, event: &Value, seq: u64) -> Option<RemoteAlert> {
    let kind = event["kind"].as_str()?;
    match kind {
        "permission" => {
            let call_id = event["id"].as_str().unwrap_or_default();
            let title = event["title"].as_str().unwrap_or("Approval needed");
            let action = event["action"].as_str().unwrap_or("");
            Some(RemoteAlert {
                id: format!("perm:{chat}:{call_id}"),
                kind: "needs_you".to_string(),
                title: format!("Needs you: {title}"),
                body: action.to_string(),
                conversation_id: Some(chat.to_string()),
            })
        }
        "elicit" => {
            let call_id = event["id"].as_str().unwrap_or_default();
            let title = event["title"].as_str().unwrap_or("Input needed");
            let message = event["message"].as_str().unwrap_or("");
            Some(RemoteAlert {
                id: format!("elicit:{chat}:{call_id}"),
                kind: "needs_you".to_string(),
                title: format!("Needs you: {title}"),
                body: message.to_string(),
                conversation_id: Some(chat.to_string()),
            })
        }
        "done" => {
            let stop = event["stop"].as_str().unwrap_or("");
            if !nyx_core::work_chat::reply_finished_eligible(
                stop,
                event["worked"].as_bool().unwrap_or(false),
            ) {
                return None;
            }
            Some(RemoteAlert {
                id: format!("done:{chat}:{seq}"),
                kind: "run_done".to_string(),
                title: "Reply finished".to_string(),
                body: "Response is ready.".to_string(),
                conversation_id: Some(chat.to_string()),
            })
        }
        "error" => {
            let msg = event["message"].as_str().unwrap_or("Run failed.");
            Some(RemoteAlert {
                id: format!("err:{chat}:{seq}"),
                kind: "run_error".to_string(),
                title: "Reply failed".to_string(),
                body: msg.to_string(),
                conversation_id: Some(chat.to_string()),
            })
        }
        _ => None,
    }
}

fn refuse(req: Request) {
    send_json(
        req,
        401,
        &json!({ "ok": false, "error": "Pair this browser first." }),
    );
}

/// The page may load only its own files and talk only to this desktop.
/// `media-src data:` plays Imagine's videos, which come as data: URLs; the
/// GitHub origins stream Nyx's card clips from assets-nyx-anim-1.
const PAGE_CSP: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; media-src 'self' data: https://github.com https://objects.githubusercontent.com; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// The UI file a page path names. A path with an empty, `.` or `..` part, a
/// backslash or a drive is no file of the UI and gets the app's page: a dev
/// build reads assets from disk and keeps `..`, which would reach any file.
fn asset_name(path: &str) -> &str {
    let file = path.trim_start_matches('/');
    let odd =
        file.contains(['\\', ':']) || file.split('/').any(|part| matches!(part, "" | "." | ".."));
    if odd {
        "index.html"
    } else {
        file
    }
}

fn page(req: Request, path: &str, assets: &Assets) {
    let file = asset_name(path);
    // An unknown path is the app's own route: the page handles it.
    let found = assets(file).or_else(|| assets("index.html"));
    match found {
        Some((bytes, mime)) => {
            let content_type = if file.ends_with(".webmanifest") {
                "application/manifest+json; charset=utf-8"
            } else {
                &mime
            };
            send(
                req,
                200,
                bytes,
                content_type,
                &[
                    ("Content-Security-Policy", PAGE_CSP),
                    ("X-Frame-Options", "DENY"),
                ],
            );
        }
        None => send_json(
            req,
            404,
            &json!({ "ok": false, "error": "This build has no web app. Build the UI first." }),
        ),
    }
}

/// An event stream. `since` is the `Last-Event-ID` of a tab reconnecting:
/// what it missed goes out first, under the same lock as new frames, so
/// nothing is skipped or sent twice.
fn stream(req: Request, streams: &Streams, since: Option<u64>) {
    let (tx, rx) = mpsc::sync_channel::<String>(STREAM_QUEUE);
    {
        let mut hub = streams.lock().unwrap_or_else(|e| e.into_inner());
        hub.txs
            .retain(|tx| tx.try_send(": ping\n\n".to_string()).is_ok());
        if hub.txs.len() >= MAX_STREAMS {
            drop(hub);
            return send_json(
                req,
                503,
                &json!({ "ok": false, "error": "Too many open tabs." }),
            );
        }
        // A new tab starts from the newest id; a returning one catches up.
        let first = match since {
            Some(id) => hub.missed(id),
            None => vec![format!("id: {}\n\n", hub.last)],
        };
        for text in first {
            let _ = tx.try_send(text);
        }
        hub.txs.push(tx);
    }
    // tiny_http's own chunked writer holds 8 KB before it sends, so the
    // stream writes its chunks itself and flushes each event.
    let mut out = req.into_writer();
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nTransfer-Encoding: chunked\r\n\r\n";
    if out.write_all(head.as_bytes()).is_err() || chunk(&mut out, ": open\n\n").is_err() {
        return;
    }
    loop {
        let Some(text) = next_frame(&rx, PING) else {
            // Web access went off: end the response, so the page knows.
            let _ = out.write_all(b"0\r\n\r\n").and_then(|()| out.flush());
            return;
        };
        if chunk(&mut out, &text).is_err() {
            return;
        }
    }
}

/// What a stream writes next: the frame that came, or a ping once none came
/// for `quiet`. `None` when web access went off.
fn next_frame(rx: &mpsc::Receiver<String>, quiet: Duration) -> Option<String> {
    match rx.recv_timeout(quiet) {
        Ok(text) => Some(text),
        Err(RecvTimeoutError::Timeout) => Some(": ping\n\n".to_string()),
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

fn chunk(out: &mut impl Write, text: &str) -> std::io::Result<()> {
    write!(out, "{:x}\r\n{text}\r\n", text.len())?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpStream;

    #[test]
    fn sent_alerts_forget_only_the_oldest_id_past_the_cap() {
        let mut sent = SentAlerts::default();
        for n in 0..SENT_ALERTS_KEPT {
            assert!(sent.first_time(&format!("alert-{n}")));
        }
        assert!(!sent.first_time("alert-0"), "a repeat is not sent again");
        assert!(!sent.first_time("alert-511"));
        // One past the cap: the oldest id goes, every recent one stays.
        assert!(sent.first_time("alert-512"));
        assert_eq!(sent.order.len(), 512);
        assert_eq!(sent.seen.len(), 512);
        for n in 1..=512 {
            assert!(
                !sent.first_time(&format!("alert-{n}")),
                "alert-{n} was forgotten"
            );
        }
        // alert-0 is new again, and adding it drops alert-1 and nothing else.
        assert!(sent.first_time("alert-0"), "only the oldest was dropped");
        assert!(!sent.first_time("alert-2"));
        assert!(!sent.first_time("alert-512"));
        assert!(sent.first_time("alert-1"), "then the next oldest");
        assert_eq!(sent.order.len(), 512);
        assert_eq!(sent.seen.len(), 512);
    }

    #[test]
    fn routes_the_api_and_leaves_the_rest_to_the_page() {
        assert_eq!(route(&Method::Get, "/remote/v1/hello"), Route::Hello);
        assert_eq!(route(&Method::Get, "/remote/v1/events?x=1"), Route::Events);
        assert_eq!(
            route(&Method::Post, "/remote/v1/call/send_chat"),
            Route::Call("send_chat".into())
        );
        assert_eq!(
            route(&Method::Post, "/remote/v1/code-task"),
            Route::Wrong(404)
        );
        assert_eq!(
            route(&Method::Get, "/remote/v1/code-task"),
            Route::Wrong(404)
        );
        assert_eq!(route(&Method::Post, "/remote/v1/call/"), Route::Wrong(404));
        assert_eq!(
            route(&Method::Get, "/remote/v1/call/send_chat"),
            Route::Wrong(405)
        );
        assert_eq!(route(&Method::Post, "/remote/v1/hello"), Route::Wrong(405));
        assert_eq!(route(&Method::Get, "/remote/v1/nope"), Route::Wrong(404));
        assert_eq!(route(&Method::Get, "/"), Route::Page("/".into()));
        assert_eq!(
            route(&Method::Get, "/assets/index.js?v=2"),
            Route::Page("/assets/index.js".into())
        );
        assert_eq!(route(&Method::Post, "/"), Route::Wrong(405));
    }

    #[test]
    fn a_browser_never_halts_the_computer() {
        for name in [
            "halt_desktop",
            "get_halt_keys",
            "steer_task",
            "memory_graph",
            "telegram_qr",
            "signal_link_start",
            "signal_link_finish",
            "get_channel_pairing_requests",
            "approve_channel_pairing",
            "ignore_channel_pairing",
            "mark_channel_pairing_notified",
        ] {
            assert!(!web_command(name), "{name} must stay on the desktop");
        }
    }

    #[test]
    fn a_browser_never_checks_installs_or_switches_shell_updates() {
        for name in [
            "get_update_status",
            "set_update_channel",
            "check_shell_update",
            "install_shell_update",
            "get_shell_update_phase",
            "restart_shell_update",
            "go_back_shell_update",
        ] {
            assert!(!web_command(name), "{name} must stay on the desktop");
        }
    }

    #[test]
    fn only_the_exact_code_pairs() {
        let code = "0123456789abcdef";
        assert!(authorized(Some("Bearer 0123456789abcdef"), code));
        assert!(!authorized(Some("Bearer 0123456789abcdeF"), code));
        assert!(!authorized(Some("Bearer 0123456789abcde"), code));
        assert!(!authorized(Some("0123456789abcdef"), code));
        assert!(!authorized(Some("Bearer "), code));
        assert!(!authorized(None, code));
    }

    #[test]
    fn an_unused_code_is_swapped_after_idle() {
        let start = Instant::now();
        let minute = Duration::from_secs(60);
        let mut pairing = Pairing::new(start);
        let first = pairing.code.clone();
        let bearer = format!("Bearer {first}");
        assert_eq!(first.len(), 48);

        assert!(!pairing.renew_if_idle(start + 29 * minute));
        assert!(pairing.admit(Some(&bearer), start + 29 * minute));
        // That use restarts the clock: 58 minutes in is only 29 idle.
        assert!(!pairing.renew_if_idle(start + 58 * minute));
        assert!(!pairing.admit(Some("Bearer wrong"), start + 58 * minute));
        // A refused code isn't use, so 59 minutes in is 30 idle.
        assert!(pairing.renew_if_idle(start + 59 * minute));
        assert_ne!(pairing.code, first);
        assert_eq!(pairing.code.len(), 48);
        assert!(!pairing.admit(Some(&bearer), start + 59 * minute));
        let fresh = format!("Bearer {}", pairing.code);
        assert!(pairing.admit(Some(&fresh), start + 59 * minute));
    }

    #[test]
    fn a_renewed_code_ends_streams_and_forgets_web_chats() {
        let start = Instant::now();
        let pairing: Shared = Arc::new(Mutex::new(Pairing::new(start)));
        let streams: Streams = Arc::default();
        let chats: Chats = Arc::default();
        let remembered = Mutex::new(crate::remote_devices::RememberedStore::default());
        let (tx, rx) = mpsc::sync_channel::<String>(1);
        streams.lock().unwrap().txs.push(tx);
        chats.lock().unwrap().insert("web-chat".into());

        let old = live(
            &pairing,
            &streams,
            &chats,
            &remembered,
            start + IDLE - Duration::from_secs(1),
        )
        .code
        .clone();
        assert_eq!(streams.lock().unwrap().txs.len(), 1);
        assert!(chats.lock().unwrap().contains("web-chat"));

        let new = live(&pairing, &streams, &chats, &remembered, start + IDLE)
            .code
            .clone();
        assert_ne!(new, old);
        assert!(streams.lock().unwrap().txs.is_empty());
        assert!(chats.lock().unwrap().is_empty());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn the_web_gets_chat_memory_automations_connectors_and_pulse_only() {
        for name in [
            "send_chat",
            "answer_elicit",
            "get_settings",
            "get_profile",
            "list_automations",
            "add_automation",
            "edit_automation",
            "remove_automation",
            "get_memory",
            "edit_memory_row",
            "forget_memory_row",
            "undo_forget_memory_row",
            "approve_memory_row",
            "set_memory_writes",
            "pause_memory_row",
            "pin_memory_row",
            "rollback_soul_memory",
            "add_personal_fact",
            "list_connectors",
            "get_pulse",
            "pulse_set_variety",
            "pulse_act",
            "pulse_discuss",
            "pulse_offer",
            "pulse_tidy_preview",
            "pulse_tidy_move",
            "pulse_live_open",
            "pulse_live_current",
            "pulse_live_tick",
            "pulse_live_ask",
            "pulse_live_close",
            "pulse_remind",
            "pulse_why",
            "pulse_saved",
            "pulse_unsave",
            "pulse_restore_saved",
            "pulse_fix",
            "get_feed_prompt",
            "save_feed_prompt",
            "pulse_image",
            "get_imagine",
            "imagine_generate",
            "imagine_cancel",
            "imagine_image",
            "imagine_thumb",
            "chat_picture",
            "chat_picture_thumb",
            "get_skills",
            "nyx_look",
            "get_queue",
            "stop_task",
            "get_workboard",
            "workboard_add",
            "workboard_act",
            "workboard_work",
            "get_sessions_board",
            "sessions_board_stamp",
            "sessions_board_pin",
            "sessions_board_reshape",
            "stage_attachment",
            "remove_attachment",
        ] {
            assert!(web_command(name), "{name}");
        }
        for name in [
            // Creations are the computer's gallery, not one chat's: desktop only.
            "remove_creation",
            // The game companion's switches and its note dialog: desktop only.
            "companion_note",
            "get_game_companion",
            "set_game_companion",
            "set_game_companion_ping",
            // Export saves on the computer and Wipe can't be undone: desktop only.
            "export_personal",
            "export_memory_wiki",
            "wipe_personal",
            // Undo of the About you cleanup restores files: desktop only.
            "undo_profile_cleanup",
            "save_settings",
            // The web rail shows the profile; changing it stays on the computer.
            "set_profile_name",
            "pick_profile_picture",
            "clear_profile_picture",
            "set_theme",
            "auto_setup",
            "set_api_key",
            "clear_api_key",
            "get_growth",
            "growth_act",
            "get_learned",
            "learned_act",
            "learned_say",
            "get_interests",
            "add_interest",
            "interest_act",
            "get_know_me",
            "set_know_me_on",
            "set_know_me_signal",
            "know_me_scan",
            "know_me_delete",
            "know_me_wipe",
            "get_journal",
            "journal_add",
            "journal_act",
            "journal_to_board",
            "journal_to_mission",
            // Wake word mic opt-in and on-device feed stay on this computer.
            "get_wake_word",
            "wake_word_act",
            "wake_word_feed_local",
            "get_permissions",
            // The GitHub token is sent with these.
            "get_github",
            "save_github_token",
            "connect_github_token",
            "run_github",
            "get_github_readiness",
            "ensure_github_readiness",
            // Local model suggestions read this PC's hardware and models.
            "get_local_model_news",
            "set_local_model_news",
            "local_model_news_check_now",
            // Trusting a folder lets its hooks run commands here.
            "get_hooks",
            "set_hooks_trust",
            "get_scopes",
            "allow_scope",
            "revoke_scope",
            "pick_scope_folder",
            // The Save dialog writes to this computer's disk.
            "save_media_as",
            "forget_scope_facts",
            "add_permission_rule",
            "remove_permission_rule",
            "remember_grant",
            "forget_grant",
            "get_personalities",
            "set_personality",
            "set_explicit_personalities",
            "confirm_adult",
            "set_quip_heat",
            "set_dynamic_chat",
            "duplicate_personality",
            "save_personality",
            "delete_personality",
            "get_playbooks",
            "save_playbook",
            "draft_playbook",
            "cancel_playbook_draft",
            "duplicate_playbook",
            "reset_playbook",
            "workflow_save",
            "workflow_import",
            "get_plugins",
            "plugin_act",
            "install_plugin",
            "fetch_plugin_market",
            "open_skill_folder",
            "create_skill",
            "get_skill_detail",
            "edit_skill",
            "search_skills_hub",
            "install_skills_hub",
            "get_skill_library",
            "install_library_skill",
            "install_library_pack",
            "get_local_ai",
            "save_local_ai",
            "start_local_engine_download",
            "cancel_local_engine_download",
            "start_local_drafter_download",
            "cancel_local_drafter_download",
            "get_capabilities",
            "get_web_access",
            "set_web_access",
            "phone_smoke_report",
            "stage_attachment_paths",
            "pick_attachments",
            "get_autostart",
            "set_autostart",
            "get_bot_desktop",
            "set_bot_desktop",
            "bot_desktop_frame",
            "get_browser_attach",
            "get_channels",
            "connect_channel",
            "disconnect_channel",
            "approve_channel_code",
            "unpair_channel_sender",
            "allow_email_sender",
            "set_channel_asks",
            "add_channel_webhook",
            "remove_channel_webhook",
            "save_browser_attach",
            "set_summon_hotkey",
            "set_notifications",
            "set_print_critical_alerts",
            "set_alert_chime",
            "set_dnd",
            "set_notify_important",
            "set_notify_replies",
            "set_notify_print_lab",
            "set_notify_automations",
            "set_notify_updates",
            "set_notify_proactive",
            "get_notification_status",
            "nyx_tiles",
            "get_library",
            "library_cover",
            "library_play",
            "get_battlenet",
            "battlenet_cover",
            "battlenet_play",
            "battlenet_open_folder",
            "companion_frame",
            "companion_set_note",
            "game_wow",
            "game_wow_addon",
            "game_gw2",
            "game_gw2_refresh",
            "game_gw2_save_key",
            "game_gw2_remove_key",
            "game_eso",
            "game_eso_addon",
            "game_osrs",
            "game_osrs_save",
            "game_osrs_forget",
            "game_osrs_refresh",
            "game_destiny",
            "game_destiny_refresh",
            "game_destiny_save_key",
            "game_destiny_save_name",
            "game_destiny_remove",
            "game_poe",
            "game_elite",
            "game_factorio",
            "game_factorio_mod",
            "game_stardew",
            "game_minecraft",
            "game_rl",
            "home_open_clip",
            "home_pc_details",
            "get_pc_snapshot",
            "get_living_wall",
            "set_living_wall",
            "get_priority_service_tier",
            "set_priority_service_tier",
            "library_friends",
            "library_steam_settings",
            "mods_games",
            "mods_browse",
            "mods_search",
            "mods_new_finds",
            "mods_for_you",
            "mods_not_for_me",
            "mods_hide_game",
            "mods_files",
            "mods_plan_install",
            "mods_wait_for_browser",
            "mods_pickup_download",
            "mods_plan_uninstall",
            "mods_confirm",
            "mods_cancel",
            "mods_installed",
            "mods_requested",
            "mods_drop_request",
            "home_run_playbook",
            "home_turn_on",
            "home_setup",
            "home_setup_steps",
            "updates_page",
            "run_update_offer",
            "set_mission_done",
            "get_self_improve",
            "set_self_improve_quiet",
            "self_improve_revert",
            "self_improve_issue",
            "get_change_rows",
            "change_row_undo",
            "change_row_keep",
            "change_row_restore",
            "pulse_review_apply",
            "pulse_review_issue",
            // Done for you changes an automation on this computer.
            "pulse_pause_automation",
            "pulse_done_undo",
            "pulse_done_stop",
            "set_pulse_auto_pause",
            // Provider keys and grants stay on the computer.
            "get_ai_models",
            "add_ai_provider",
            "start_openrouter_sign_in",
            "wait_openrouter_sign_in",
            "stop_openrouter_sign_in",
            "openrouter_sign_in_status",
            "start_openrouter_code_sign_in",
            "finish_openrouter_code_sign_in",
            "connect_openrouter_key",
            "disconnect_openrouter",
            "check_openrouter",
            "free_requests",
            "local_model_ready",
            "pick_openrouter_model",
            "refresh_openrouter_models",
            "set_openrouter_retain",
            "chatgpt_plan_status",
            "start_chatgpt_sign_in",
            "wait_chatgpt_sign_in",
            "chatgpt_sign_in_status",
            "stop_chatgpt_sign_in",
            "allow_chatgpt_plan",
            "sign_out_chatgpt_plan",
            "allow_ai_provider",
            "remove_ai_provider",
            "bench_ai_model",
            "unbench_ai_model",
            "save_web_search",
            "save_brave_key",
            "toggle_message_reaction",
            "record_chat_feedback",
        ] {
            assert!(!web_command(name), "{name}");
        }
    }

    /// Every project chat command runs code, pushes, deploys or reads the project
    /// on the computer: none is a web command. The names are read from the
    /// window's own handler list, so a new one is covered the day it is added.
    #[test]
    fn no_code_tab_command_is_a_web_command() {
        let src = include_str!("lib.rs").replace("\r\n", "\n");
        let handlers = src
            .split("generate_handler![")
            .nth(1)
            .and_then(|rest| rest.split("])").next())
            .expect("the handler list in lib.rs");
        let code: Vec<&str> = handlers
            .split(',')
            .map(|name| name.trim().rsplit("::").next().unwrap_or(""))
            .filter(|name| name.starts_with("code_") || name.ends_with("_code_ship"))
            .collect();
        // The list was really read: the commands that run things are in it.
        for name in [
            "code_test_run",
            "code_turn_mark",
            "code_range_changes",
            "code_range_diff",
            "code_range_undo",
            "code_range_keep",
            "code_range_hunk",
            "code_range_undo_all",
            "code_rewind_steps",
            "code_rewind_restore",
            "code_projects",
            "code_ship_run",
            "code_new_branch",
            "code_revert_list",
            "code_revert_plan",
            "code_revert_run",
            "code_conflicts",
            "code_conflict_pick",
            "code_conflict_resolved",
            "code_session_left",
            "code_session_resume",
            "save_code_ship",
        ] {
            assert!(code.contains(&name), "{name} is missing from {code:?}");
        }
        // The retired surfaces cannot be invoked even by a stale renderer.
        for retired in [
            "code_project_open",
            "code_project_pick",
            "code_project_new",
            "code_project_link_remote",
            "code_project_set_branch",
            "code_project_rules",
            "code_repo",
            "code_diff",
            "code_builtins",
            "code_run_stop",
            "claude_sessions_list",
            "claude_session_import",
            "claude_session_pick",
        ] {
            assert!(
                !handlers
                    .split(',')
                    .any(|entry| entry.trim().rsplit("::").next() == Some(retired)),
                "{retired} remains registered"
            );
            assert!(
                !web_command(retired),
                "{retired} unexpectedly exposed over the web"
            );
        }
        let on_the_web: Vec<&str> = code
            .iter()
            .copied()
            .filter(|name| web_command(name))
            .collect();
        assert_eq!(on_the_web, Vec::<&str>::new());
    }

    /// The whole web list, reviewed name by name. A command is off the web
    /// unless it is written here: a name added to [`WEB_COMMANDS`] fails this
    /// test until this list names it too. The window's commands are read from
    /// its own handler list, so a new one is refused the day it is added.
    #[test]
    fn only_the_reviewed_commands_are_on_the_web_list() {
        const REVIEWED: [&str; 125] = [
            "add_automation",
            "add_memory",
            "add_personal_fact",
            "add_suggested_automation",
            "agent_inbox",
            "agent_inbox_action",
            "answer_elicit",
            "answer_inbox",
            "apply_memory_raw_tidy",
            "approve_memory_row",
            "cancel_chat",
            "chat_media",
            "chat_picture",
            "chat_picture_thumb",
            "check_connectors",
            "chip_outcome",
            "close_chat",
            "decision_inbox",
            "disconnect_connector",
            "dismiss_memory_raw_tidy",
            "edit_automation",
            "edit_memory_row",
            "forget_memory_row",
            "get_background",
            "get_behavior",
            "get_chat_archive",
            "get_feed_prompt",
            "get_goals",
            "get_home",
            "get_home_layout",
            "get_home_slot",
            "get_imagine",
            "get_memory",
            "get_memory_files",
            "get_memory_retention",
            "get_mission",
            "get_privacy",
            "get_profile",
            "get_pulse",
            "get_queue",
            "get_sessions_board",
            "get_settings",
            "get_skills",
            "get_workboard",
            "goal_act",
            "home_catalog",
            "imagine_cancel",
            "imagine_generate",
            "imagine_image",
            "imagine_thumb",
            "list_automation_blueprints",
            "list_automations",
            "list_chat_artifacts",
            "list_connectors",
            "list_suggested_automations",
            "load_busy_mode",
            "load_held_followups",
            "load_task_handoff",
            "note_task_handoff",
            "nyx_look",
            "pause_memory_row",
            "pin_memory_row",
            "pulse_act",
            "pulse_discuss",
            "pulse_fix",
            "pulse_image",
            "pulse_live_ask",
            "pulse_live_close",
            "pulse_live_current",
            "pulse_live_open",
            "pulse_live_tick",
            "pulse_offer",
            "pulse_remind",
            "pulse_restore_saved",
            "pulse_saved",
            "pulse_set_variety",
            "pulse_tidy_move",
            "pulse_tidy_preview",
            "pulse_unsave",
            "pulse_why",
            "quick_chips",
            "reflect_memory",
            "remove_attachment",
            "remove_automation",
            "reply_pick",
            "restart_connector",
            "restore_memory_file",
            "rollback_soul_memory",
            "run_automation",
            "run_slash",
            "save_busy_mode",
            "save_chat_media_to_library",
            "save_feed_prompt",
            "save_held_followups",
            "save_memory",
            "save_memory_file",
            "search_memory",
            "send_chat",
            "sessions_board_pin",
            "sessions_board_reshape",
            "sessions_board_stamp",
            "set_automation_enabled",
            "set_chat_archive",
            "set_home_layout",
            "set_memory_retention",
            "set_memory_writes",
            "settle_hidden_chip",
            "sign_out_connector",
            "slash_hits",
            "speak_remote",
            "stage_attachment",
            "steer_chat",
            "stop_task",
            "tidy_memory_ledger",
            "transcribe_remote",
            "undo_forget_memory_row",
            "workboard_act",
            "workboard_add",
            "workboard_delete_archived",
            "workboard_log",
            "workboard_recur",
            "workboard_stamp",
            "workboard_sweep_dismiss",
            "workboard_sweep_undo",
            "workboard_work",
        ];
        let mut listed = WEB_COMMANDS.to_vec();
        listed.sort_unstable();
        assert_eq!(listed, REVIEWED);

        let src = include_str!("lib.rs").replace("\r\n", "\n");
        let handlers: Vec<&str> = src
            .split("generate_handler![")
            .nth(1)
            .and_then(|rest| rest.split("])").next())
            .expect("the handler list in lib.rs")
            .lines()
            .map(|line| line.split("//").next().unwrap_or("").trim())
            .filter(|line| !line.starts_with("#["))
            .flat_map(|line| line.split(','))
            .map(|name| name.trim().rsplit("::").next().unwrap_or(""))
            .filter(|name| !name.is_empty())
            .collect();
        // The list was really read: these run things on the computer.
        for name in [
            "episode_answer",
            "pc_tidy_trash",
            "diagnostics_save",
            "start_share",
            "delete_all_chats",
            "read_turn",
            "ship_commit",
            "ship_waive",
        ] {
            assert!(
                handlers.contains(&name),
                "{name} is missing from the handler list"
            );
        }
        let unreviewed_on_the_web: Vec<&str> = handlers
            .iter()
            .copied()
            .filter(|name| !REVIEWED.contains(name) && web_command(name))
            .collect();
        assert_eq!(unreviewed_on_the_web, Vec::<&str>::new());
        let not_a_command: Vec<&str> = REVIEWED
            .iter()
            .copied()
            .filter(|name| !handlers.contains(name))
            .collect();
        assert_eq!(not_a_command, Vec::<&str>::new());
    }

    #[test]
    fn the_web_has_the_workboard_but_not_resume() {
        for name in [
            "get_workboard",
            "workboard_stamp",
            "workboard_log",
            "workboard_add",
            "workboard_act",
            "workboard_work",
            "workboard_recur",
            "workboard_delete_archived",
            "workboard_sweep_undo",
            "workboard_sweep_dismiss",
            "get_sessions_board",
            "sessions_board_stamp",
            "sessions_board_pin",
            "sessions_board_reshape",
        ] {
            assert!(web_command(name), "{name}");
        }
        assert!(!web_command("workboard_resume"));
        let act = |v: Value| serde_json::from_value::<crate::workboard::Act>(v).unwrap();
        assert!(!web_may_act(&act(json!({"kind": "queue"}))));
        assert!(web_may_act(&act(json!({"kind": "unqueue"}))));
        assert!(web_may_act(&act(json!({"kind": "archive"}))));
        assert!(web_may_act(&act(json!({"kind": "move", "to": "doing"}))));
        let pulse = |v: Value| serde_json::from_value::<crate::pulse::Act>(v).unwrap();
        assert!(!web_may_pulse(&pulse(json!("addSkill"))));
        assert!(web_may_pulse(&pulse(json!("accept"))));
        assert!(web_may_pulse(&pulse(json!("dismiss"))));
        // Playbooks live on the computer, so starting one stays there too.
        assert!(!web_command("workboard_playbook"));
        // The tidy setting stays on the computer, like the rest of Settings.
        assert!(!web_command("set_workboard_tidy"));
    }

    #[test]
    fn the_web_reads_behavior_privacy_and_background_but_changes_none() {
        for name in ["get_behavior", "get_privacy", "get_background"] {
            assert!(web_command(name), "{name}");
        }
        for name in [
            "save_behavior",
            "save_defaults",
            "set_offline_only",
            "open_data_folder",
            "open_files_folder",
            "change_files_folder",
            "pick_folder",
            "get_storage",
            "storage_change",
            "storage_reset",
            "storage_bring_over",
            "storage_open",
        ] {
            assert!(!web_command(name), "{name}");
        }
    }

    #[test]
    fn saving_and_opening_chat_files_stay_on_this_computer() {
        for name in ["export_chat", "open_saved", "reveal_saved"] {
            assert!(!web_command(name), "{name}");
        }
    }

    #[test]
    fn the_web_reads_home_and_objectives_but_never_accepts_a_mission() {
        for name in [
            "get_home",
            "get_home_layout",
            "get_home_slot",
            "get_mission",
            "get_goals",
            "goal_act",
            "home_catalog",
            "set_home_layout",
        ] {
            assert!(web_command(name), "{name}");
        }
        assert!(!web_command("set_mission_done"));
    }

    #[test]
    fn frames_carry_their_id_the_event_name_and_its_payload() {
        assert_eq!(
            frame(
                7,
                "chat://event",
                &json!({ "conversationId": "c1", "event": { "kind": "text", "text": "a\nb" } })
            ),
            "id: 7\ndata: {\"event\":\"chat://event\",\"payload\":{\"conversationId\":\"c1\",\"event\":{\"kind\":\"text\",\"text\":\"a\\nb\"}}}\n\n"
        );
    }

    fn text(n: u64) -> Value {
        json!({ "conversationId": "c1", "event": { "kind": "text", "text": n.to_string() } })
    }

    #[test]
    fn a_reconnecting_tab_gets_exactly_the_frames_it_missed() {
        let mut hub = Hub::default();
        for n in 1..=3 {
            assert!(!hub.send("chat://event", &text(n)), "no stream open yet");
        }
        assert_eq!(hub.last, 3);
        assert_eq!(
            hub.missed(1),
            vec![
                frame(2, "chat://event", &text(2)),
                frame(3, "chat://event", &text(3))
            ]
        );
        assert_eq!(hub.missed(3), Vec::<String>::new());
    }

    #[test]
    fn frames_older_than_the_replay_window_are_a_gap() {
        let mut hub = Hub::default();
        for n in 1..=(REPLAY as u64 + 2) {
            hub.send("chat://event", &text(n));
        }
        let newest = REPLAY as u64 + 2;
        assert_eq!(hub.log.len(), REPLAY);
        // Frames 1 and 2 are gone, so a tab that saw only frame 1 missed one.
        let gap = vec![frame(newest, GAP_EVENT, &Value::Null)];
        assert_eq!(hub.missed(1), gap);
        // A tab that saw frame 2 needs only what is still kept.
        assert_eq!(hub.missed(2).len(), REPLAY);
        assert_eq!(
            hub.missed(newest - 1),
            vec![frame(newest, "chat://event", &text(newest))]
        );
        // An id from before a restart (ahead of this run's count) is a gap too.
        assert_eq!(hub.missed(newest + 5), gap);
        hub.clear();
        assert_eq!(
            hub.missed(newest - 1),
            vec![frame(newest, GAP_EVENT, &Value::Null)]
        );
    }

    #[test]
    fn a_stream_that_stops_reading_is_dropped_when_its_queue_is_full() {
        let mut hub = Hub::default();
        let (tx, _unread) = mpsc::sync_channel::<String>(2);
        hub.txs.push(tx);
        assert!(hub.send("chat://event", &text(1)));
        assert!(hub.send("chat://event", &text(2)));
        assert!(!hub.send("chat://event", &text(3)));
        assert_eq!(hub.txs.len(), 0);
        // The frames are still kept for when the tab reopens its stream.
        assert_eq!(hub.missed(0).len(), 3);
    }

    #[test]
    fn a_quiet_stream_is_pinged_well_inside_the_fronts_idle_limit() {
        let quiet = Duration::from_millis(20);
        let (tx, rx) = mpsc::sync_channel::<String>(1);
        // Nothing came: a ping goes out, so the connection isn't silent.
        assert_eq!(next_frame(&rx, quiet).as_deref(), Some(": ping\n\n"));
        tx.send("data: 1\n\n".to_string()).unwrap();
        assert_eq!(next_frame(&rx, quiet).as_deref(), Some("data: 1\n\n"));
        drop(tx);
        assert_eq!(next_frame(&rx, quiet), None);
        // The HTTPS front closes a connection with nothing sent for its idle
        // limit; three pings fit inside, so one late ping doesn't end a stream.
        assert!(crate::remote_tls::IDLE >= PING * 3);
    }

    #[test]
    fn only_a_short_plain_id_can_be_a_browsers_chat() {
        let access = WebAccess::default();
        let long = "a".repeat(65);
        for bad in ["", long.as_str(), "../x", "c 1", "c\n1", "caf\u{e9}"] {
            assert!(!access.adopt(bad), "{bad:?}");
            assert!(!access.owns(bad), "{bad:?}");
        }
        let longest = "a".repeat(64);
        for good in [
            "c1",
            "shell-mh2k3j4f-ab12cd",
            "pulse-post_1",
            longest.as_str(),
        ] {
            assert!(access.adopt(good), "{good}");
            assert!(access.owns(good), "{good}");
        }
    }

    #[test]
    fn links_carry_the_code_in_the_fragment() {
        assert_eq!(
            link("https", "192.168.1.20".parse().expect("ip"), 4620, "abc"),
            "https://192.168.1.20:4620/#code=abc"
        );
        assert_eq!(
            link("http", "fe80::1".parse().expect("ip"), 4620, "abc"),
            "http://[fe80::1]:4620/#code=abc"
        );
    }

    /// Plain HTTP/1.1 over a socket: (status, headers, body).
    fn http(
        port: u16,
        method: &str,
        path: &str,
        auth: Option<&str>,
        body: &str,
    ) -> (u16, String, String) {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let auth = auth
            .map(|c| format!("Authorization: Bearer {c}\r\n"))
            .unwrap_or_default();
        write!(
            sock,
            "{method} {path} HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("send");
        let mut raw = String::new();
        sock.read_to_string(&mut raw).expect("read");
        let (head, body) = raw.split_once("\r\n\r\n").expect("a response");
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .expect("status");
        (status, head.to_string(), body.to_string())
    }

    fn parse(body: &str) -> Value {
        serde_json::from_str(body).expect("JSON")
    }

    fn serve(access: &WebAccess) -> (u16, String) {
        let dispatch: Dispatch = Arc::new(|command, args| match command {
            "get_settings" => Ok(json!({ "model": "grok-4.7" })),
            "send_chat" => Ok(json!(format!(
                "got {}",
                args["text"].as_str().unwrap_or("")
            ))),
            _ => Err(format!("{command} failed")),
        });
        let assets: Assets = Arc::new(|path| match path {
            "index.html" => Some((b"<html>app</html>".to_vec(), "text/html".into())),
            "assets/app.js" => Some((b"js".to_vec(), "text/javascript".into())),
            // A dev build reads assets from disk and keeps `..` in the path.
            p if p.contains("..") => {
                Some((b"a file outside the app".to_vec(), "text/plain".into()))
            }
            _ => None,
        });
        let view = access
            .start(IpAddr::V4(Ipv4Addr::LOCALHOST), 0, None, dispatch, assets)
            .expect("starts");
        let port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("a localhost link");
        (port, view.code)
    }

    /// One keep-alive GET; whether its status line came back in time.
    fn answered(sock: &mut TcpStream) -> bool {
        write!(
            sock,
            "GET /assets/app.js HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\r\n"
        )
        .expect("send");
        sock.set_read_timeout(Some(Duration::from_secs(1)))
            .expect("timeout");
        let mut line = String::new();
        BufReader::new(sock.try_clone().expect("clone"))
            .read_line(&mut line)
            .is_ok_and(|_| line.starts_with("HTTP/1.1 200"))
    }

    #[test]
    fn a_new_connection_is_answered_while_keep_alive_ones_hold_the_pool() {
        // Three open keep-alive sockets leave the pool one idle worker, and
        // two connections at once used to strand the second one unread.
        for _ in 0..20 {
            let access = WebAccess::default();
            let (port, _) = serve(&access);
            let connect = || TcpStream::connect(("127.0.0.1", port)).expect("connect");
            let mut held: Vec<TcpStream> = (0..3).map(|_| connect()).collect();
            assert!(held.iter_mut().all(answered));
            std::thread::sleep(Duration::from_millis(50));
            let (mut a, mut b) = (connect(), connect());
            assert!(
                answered(&mut a) && answered(&mut b),
                "a page file never came back"
            );
            access.stop();
        }
    }

    /// An MCP App's inline script runs only under a CSP that allows it, so
    /// its frame is a page of its own: that CSP, a forced sandbox (an opaque
    /// origin even when opened on its own), and no network.
    #[test]
    fn serves_the_mcp_app_frame_with_its_own_csp() {
        let access = WebAccess::default();
        let (port, _) = serve(&access);
        let (status, head, body) = http(port, "GET", "/mcp-app-frame", None, "");
        assert_eq!(status, 200, "{head}");
        let csp = "Content-Security-Policy: sandbox allow-scripts; default-src 'none'; \
                   script-src 'unsafe-inline' 'unsafe-eval'; style-src 'unsafe-inline'; \
                   img-src data: blob:; media-src data: blob:; font-src data:; \
                   connect-src 'none'; frame-src 'none'; object-src 'none'; \
                   base-uri 'none'; form-action 'none'";
        assert!(head.contains(csp), "{head}");
        assert!(!head.contains("X-Frame-Options"), "{head}");
        assert!(
            body.contains("ui/notifications/sandbox-proxy-ready"),
            "{body}"
        );
        access.stop();
    }

    #[test]
    fn serves_the_page_and_runs_only_paired_web_commands() {
        let access = WebAccess::default();
        let (port, code) = serve(&access);
        assert_eq!(code.len(), 48);
        assert!(access.view().on);

        let (status, _, body) = http(port, "GET", "/remote/v1/hello", None, "");
        assert_eq!(
            (status, parse(&body)),
            (200, json!({ "kind": "grokhub-remote", "version": 1 }))
        );

        let (status, head, body) = http(port, "GET", "/", None, "");
        assert_eq!((status, body.as_str()), (200, "<html>app</html>"));
        assert!(
            head.contains("Content-Security-Policy: default-src 'self'"),
            "{head}"
        );
        // Imagine's videos are data: URLs; Nyx's card clips stream from GitHub
        // releases. Only media-src allows those origins.
        let expected_media =
            "media-src 'self' data: https://github.com https://objects.githubusercontent.com;";
        assert!(head.contains(expected_media), "{head}");
        // The desktop window's own CSP lives in tauri.conf.json: same rule.
        let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let shell = conf["app"]["security"]["csp"].as_str().unwrap_or("");
        assert!(shell.contains(expected_media), "{shell}");
        assert!(shell.contains("img-src 'self' data:;"), "{shell}");
        // MCP App frames come from the shell's own mcp-app: scheme
        // (http://mcp-app.localhost on Windows), and only frames do.
        assert!(
            shell.ends_with("; frame-src mcp-app: http://mcp-app.localhost"),
            "{shell}"
        );
        assert!(head.contains("X-Frame-Options: DENY"), "{head}");
        let (_, _, body) = http(port, "GET", "/memory", None, "");
        assert_eq!(body, "<html>app</html>");
        for outside in [
            "/../../home/user/.ssh/id_rsa",
            "/assets/../../x",
            "/a\\..\\x",
            "/C:/x",
        ] {
            let (status, _, body) = http(port, "GET", outside, None, "");
            assert_eq!(
                (status, body.as_str()),
                (200, "<html>app</html>"),
                "{outside}"
            );
        }
        let (_, head, body) = http(port, "GET", "/assets/app.js", None, "");
        assert_eq!(body, "js");
        assert!(head.contains("Content-Type: text/javascript"), "{head}");

        let call = "/remote/v1/call/send_chat";
        let args = r#"{"conversationId":"c1","text":"hi"}"#;
        assert_eq!(http(port, "POST", call, None, args).0, 401);
        assert_eq!(http(port, "POST", call, Some("wrong"), args).0, 401);
        let (status, _, body) = http(port, "POST", call, Some(&code), args);
        assert_eq!(
            (status, parse(&body)),
            (200, json!({ "ok": true, "value": "got hi", "seq": 0 }))
        );
        let (_, _, body) = http(
            port,
            "POST",
            "/remote/v1/call/run_automation",
            Some(&code),
            "",
        );
        assert_eq!(
            parse(&body),
            json!({ "ok": false, "error": "run_automation failed", "seq": 0 })
        );
        let key = r#"{"key":"sk-abcdefghijklmnopqrstuv"}"#;
        let (_, _, body) = http(
            port,
            "POST",
            "/remote/v1/call/set_api_key",
            Some(&code),
            key,
        );
        assert_eq!(
            parse(&body),
            json!({ "ok": false, "error": refused(), "seq": 0 })
        );
        let (_, _, body) = http(port, "POST", call, Some(&code), "{not json");
        let error = parse(&body)["error"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(error.starts_with("Bad arguments:"), "{body}");

        access.stop();
        assert!(!access.view().on);
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err() || http_refused(port));
    }

    fn serve_recording(access: &WebAccess) -> (u16, String, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let dispatch: Dispatch = Arc::new(move |command, args| {
            recorded.lock().unwrap().push(command.to_string());
            match command {
                "get_settings" => Ok(json!({ "model": "grok-4.7" })),
                "send_chat" => Ok(json!(format!(
                    "got {}",
                    args["text"].as_str().unwrap_or("")
                ))),
                _ => Err(format!("{command} failed")),
            }
        });
        let assets: Assets = Arc::new(|path| match path {
            "index.html" => Some((b"<html>app</html>".to_vec(), "text/html".into())),
            _ => None,
        });
        let view = access
            .start(IpAddr::V4(Ipv4Addr::LOCALHOST), 0, None, dispatch, assets)
            .expect("starts");
        let port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("a localhost link");
        (port, view.code, seen)
    }

    #[test]
    fn paired_browser_cannot_manage_chat_channels() {
        let access = WebAccess::default();
        let (port, code, dispatched) = serve_recording(&access);
        let commands = [
            ("approve_channel_code", r#"{"code":"123456"}"#),
            (
                "connect_channel",
                r#"{"kind":"telegram","token":"test-bot-token"}"#,
            ),
            ("disconnect_channel", r#"{"kind":"telegram"}"#),
            ("get_channels", "{}"),
            (
                "unpair_channel_sender",
                r#"{"kind":"telegram","sender":"user-1"}"#,
            ),
            (
                "set_channel_asks",
                r#"{"kind":"telegram","sender":"user-1","on":false}"#,
            ),
            ("add_channel_webhook", r#"{"name":"alerts"}"#),
            ("remove_channel_webhook", r#"{"name":"alerts"}"#),
            ("allow_email_sender", r#"{"sender":"user@example.com"}"#),
            ("get_channel_pairing_requests", "{}"),
            ("approve_channel_pairing", r#"{"id":"req-1"}"#),
            ("ignore_channel_pairing", r#"{"id":"req-1"}"#),
            ("mark_channel_pairing_notified", r#"{"ids":["req-1"]}"#),
        ];

        for (command, args) in commands {
            let path = format!("/remote/v1/call/{command}");
            assert_eq!(
                http(port, "POST", &path, None, args).0,
                401,
                "{command} without pairing code"
            );
            let (status, _, body) = http(port, "POST", &path, Some(&code), args);
            assert_eq!(
                (status, parse(&body)),
                (200, json!({ "ok": false, "error": refused(), "seq": 0 })),
                "{command} returned {body}"
            );
        }

        assert!(
            dispatched.lock().unwrap().is_empty(),
            "channel commands must not reach dispatch: {:?}",
            *dispatched.lock().unwrap()
        );

        let (status, _, body) = http(
            port,
            "POST",
            "/remote/v1/call/send_chat",
            Some(&code),
            r#"{"conversationId":"c1","text":"hi"}"#,
        );
        assert_eq!(
            (status, parse(&body)),
            (200, json!({ "ok": true, "value": "got hi", "seq": 0 }))
        );
        assert_eq!(*dispatched.lock().unwrap(), vec!["send_chat".to_string()]);

        access.stop();
    }

    /// After `stop` the socket may linger briefly, but no request is served.
    fn http_refused(port: u16) -> bool {
        let Ok(mut sock) = TcpStream::connect(("127.0.0.1", port)) else {
            return true;
        };
        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = write!(sock, "GET /remote/v1/hello HTTP/1.1\r\nHost: x\r\n\r\n");
        let mut buf = [0u8; 16];
        !matches!(sock.read(&mut buf), Ok(n) if n > 0)
    }

    #[test]
    fn a_paired_stream_gets_broadcast_events_and_ends_on_stop() {
        let access = WebAccess::default();
        let (port, code) = serve(&access);
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let _ = sock.set_read_timeout(Some(Duration::from_secs(10)));
        write!(
            sock,
            "GET /remote/v1/events HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {code}\r\n\r\n"
        )
        .expect("send");
        let mut lines = BufReader::new(sock);
        let mut line = String::new();
        let mut next = |line: &mut String| {
            line.clear();
            lines.read_line(line).expect("a line");
            line.clone()
        };
        assert_eq!(next(&mut line), "HTTP/1.1 200 OK\r\n");
        // Through the headers to the opening comment; the stream is
        // registered by then.
        while next(&mut line) != ": open\n" {}
        // A chat in the window isn't the browser's; only its own go out.
        access.broadcast(
            "chat://event",
            r#"{"conversationId":"window-1","event":{"kind":"text","text":"private"}}"#,
        );
        access.adopt("c1");
        access.broadcast(
            "chat://event",
            r#"{"conversationId":"c1","event":{"kind":"done","stop":"end_turn"}}"#,
        );
        while !next(&mut line).starts_with("data:") {}
        assert_eq!(
            line,
            "data: {\"event\":\"chat://event\",\"payload\":{\"conversationId\":\"c1\",\"event\":{\"kind\":\"done\",\"stop\":\"end_turn\"}}}\n"
        );
        access.stop();
        // The last chunk: a zero length, then the blank line.
        while next(&mut line) != "0\r\n" {}
        assert_eq!(next(&mut line), "\r\n");
    }

    #[test]
    fn a_stream_reopened_with_last_event_id_gets_what_it_missed_first() {
        let access = WebAccess::default();
        let (port, code) = serve(&access);
        access.adopt("c1");
        // The tab saw event 1, then its stream dropped while 2 and 3 went out.
        for n in 1..=3 {
            access.broadcast("chat://event", &text(n).to_string());
        }
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let _ = sock.set_read_timeout(Some(Duration::from_secs(10)));
        write!(
            sock,
            "GET /remote/v1/events HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {code}\r\nLast-Event-ID: 1\r\n\r\n"
        )
        .expect("send");
        let mut lines = BufReader::new(sock);
        let mut seen = Vec::new();
        while seen.len() < 4 {
            let mut line = String::new();
            lines.read_line(&mut line).expect("a line");
            if line.starts_with("id:") || line.starts_with("data:") {
                seen.push(line);
            }
        }
        let want: Vec<String> = [2, 3]
            .into_iter()
            .flat_map(|n| {
                let f = frame(n, "chat://event", &text(n));
                let (id, data) = f.trim_end().split_once('\n').unwrap();
                [format!("{id}\n"), format!("{data}\n")]
            })
            .collect();
        assert_eq!(seen, want);
        // A call's reply names the newest id, so the page can wait for it.
        let (_, _, body) = http(
            port,
            "POST",
            "/remote/v1/call/get_settings",
            Some(&code),
            "",
        );
        assert_eq!(parse(&body)["seq"], json!(3));
        access.stop();
    }

    const FIREFOX_ANDROID: &str =
        "Mozilla/5.0 (Android 14; Mobile; rv:131.0) Gecko/131.0 Firefox/131.0";

    /// A web call from a browser with this User-Agent: (status, body).
    fn call_as(port: u16, command: &str, code: &str, agent: &str, body: &str) -> (u16, Value) {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        write!(
            sock,
            "POST /remote/v1/call/{command} HTTP/1.1\r\nHost: x\r\nUser-Agent: {agent}\r\nAuthorization: Bearer {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("send");
        let mut raw = String::new();
        sock.read_to_string(&mut raw).expect("read");
        let (head, body) = raw.split_once("\r\n\r\n").expect("a response");
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .expect("status");
        (status, parse(body))
    }

    #[test]
    fn a_paired_browser_shows_as_one_device_with_its_chats() {
        let access = WebAccess::default();
        let off = access.devices();
        assert_eq!(
            (off.on, off.lan.as_str(), off.browsers.len()),
            (false, "", 0)
        );
        assert!(!off.computer.is_empty());

        let (port, code) = serve(&access);
        // Wrong codes and the open hello don't pair anything.
        assert_eq!(
            call_as(port, "get_settings", "wrong", FIREFOX_ANDROID, "").0,
            401
        );
        assert!(access.devices().browsers.is_empty());

        let before = nyx_core::now_ms();
        assert_eq!(
            call_as(port, "get_settings", &code, FIREFOX_ANDROID, "").0,
            200
        );
        // A chat the browser started counts; one the window keeps doesn't.
        access.adopt("c1");
        let chat = r#"{"conversationId":"c1","text":"hi"}"#;
        assert_eq!(
            call_as(port, "send_chat", &code, FIREFOX_ANDROID, chat).1,
            json!({ "ok": true, "value": "got hi", "seq": 0 })
        );
        let window = r#"{"conversationId":"window-1","text":"hi"}"#;
        call_as(port, "send_chat", &code, FIREFOX_ANDROID, window);
        let after = nyx_core::now_ms();

        let devices = access.devices();
        assert!(devices.on);
        assert_eq!(devices.browsers.len(), 1, "{devices:?}");
        let browser = &devices.browsers[0];
        assert_eq!(
            (browser.name.as_str(), browser.chats),
            ("Firefox on Android", 1)
        );
        assert!(before <= browser.first_seen && browser.first_seen <= browser.last_call);
        assert!(browser.last_call <= after);
        access.stop();
        assert!(access.devices().browsers.is_empty());
    }

    #[test]
    fn forget_all_changes_the_code_ends_streams_and_the_old_bearer_gets_401() {
        let access = WebAccess::default();
        let (port, code) = serve(&access);
        assert_eq!(
            call_as(port, "get_settings", &code, FIREFOX_ANDROID, "").0,
            200
        );
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let _ = sock.set_read_timeout(Some(Duration::from_secs(10)));
        write!(
            sock,
            "GET /remote/v1/events HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {code}\r\n\r\n"
        )
        .expect("send");
        let mut lines = BufReader::new(sock);
        let mut line = String::new();
        while line != ": open\n" {
            line.clear();
            lines.read_line(&mut line).expect("a line");
        }
        access.adopt("c1");

        let after = access.forget_all();
        assert!(after.on);
        assert!(after.browsers.is_empty());
        let fresh = access.view().code;
        assert_ne!(fresh, code);
        assert_eq!(fresh.len(), 48);
        assert!(!access.owns("c1"));
        // The open stream ends with the last chunk.
        while line != "0\r\n" {
            line.clear();
            lines.read_line(&mut line).expect("a line");
        }
        let (status, body) = call_as(port, "get_settings", &code, FIREFOX_ANDROID, "");
        assert_eq!(
            (status, body),
            (
                401,
                json!({ "ok": false, "error": "Pair this browser first." })
            )
        );
        assert_eq!(
            call_as(port, "get_settings", &fresh, FIREFOX_ANDROID, "").0,
            200
        );
        assert_eq!(access.devices().browsers.len(), 1);
        access.stop();
        // Off, it changes nothing.
        assert!(!access.forget_all().on);
    }

    #[test]
    fn nothing_about_devices_is_written_to_disk() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-devices-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let access = WebAccess::default();
        let view = access
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                Some(&dir),
                Arc::new(|_, _| Ok(Value::Null)),
                Arc::new(|_| None),
            )
            .expect("starts");
        let port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("a localhost link");
        assert_eq!(
            call_as(port, "get_settings", &view.code, FIREFOX_ANDROID, "").0,
            200
        );
        assert_eq!(access.devices().browsers.len(), 1);
        access.forget_all();
        access.stop();

        let mut files: Vec<String> = Vec::new();
        let mut walk = vec![dir.clone()];
        while let Some(at) = walk.pop() {
            for entry in std::fs::read_dir(&at).expect("readable").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk.push(path);
                } else {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    assert!(!text.contains("Firefox"), "{}", path.display());
                    let name = path.strip_prefix(&dir).expect("inside");
                    files.push(name.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        files.sort();
        // Only the certificate the web access already keeps.
        assert_eq!(
            files,
            [
                "web-access/cert.pem",
                "web-access/hosts",
                "web-access/key.pem"
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_devices_page_stays_on_the_desktop() {
        assert!(!web_command("get_devices"));
        assert!(!web_command("forget_all_devices"));
    }

    #[test]
    fn companion_proxy_routes_client_paths_only_and_blocks_mcp() {
        assert_eq!(
            route(&Method::Post, "/node/v1/pair"),
            Route::Node("/pair".into())
        );
        assert_eq!(
            route(&Method::Post, "/node/v1/hello"),
            Route::Node("/hello".into())
        );
        assert_eq!(
            route(&Method::Get, "/node/v1/next"),
            Route::Node("/next".into())
        );
        assert_eq!(
            route(&Method::Post, "/node/v1/reply"),
            Route::Node("/reply".into())
        );
        assert_eq!(
            route(&Method::Post, "/node/v1/event"),
            Route::Node("/event".into())
        );
        assert_eq!(
            route(&Method::Options, "/node/v1/pair"),
            Route::Node("/pair".into())
        );
        assert_eq!(route(&Method::Get, "/node/v1/pair"), Route::Wrong(405));
        assert_eq!(route(&Method::Post, "/node/v1/next"), Route::Wrong(405));
        assert_eq!(
            route(&Method::Post, "/node/v1/mcp/phone"),
            Route::Wrong(404)
        );
        assert_eq!(route(&Method::Get, "/node/v1/health"), Route::Wrong(404));
    }

    #[test]
    fn browser_companion_pairs_and_polls_through_web_access_proxy() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-web-companion-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let node = nyx_hub::node_host::NodeHost::start(
            &dir.join("companions.json"),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            0,
            "local-key-0123456789".to_string(),
            "Desk",
        )
        .expect("node host");

        let access = WebAccess::default();
        let view = access
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                None,
                Arc::new(|_, _| Ok(Value::Null)),
                Arc::new(|_| None),
            )
            .expect("web access");
        let web_port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("port");
        let origin = format!("http://127.0.0.1:{web_port}");
        assert!(node.set_allowed_origin(Some(&origin)));
        access.set_companion_port(Some(node.port()));

        let pair_code = node.open_pairing().code;
        let body = format!(
            r#"{{"code":"{pair_code}","id":"phone-web","name":"Phone","platform":"browser"}}"#
        );
        let (status, paired, _, _) = forward_node_request(
            web_port,
            "POST",
            "/pair",
            Some(&origin),
            None,
            Some("application/json"),
            body.as_bytes(),
        )
        .expect("proxy pair");
        assert_eq!(status, 200);
        let parsed: Value = serde_json::from_slice(&paired).expect("json");
        let token = parsed["token"].as_str().expect("token");

        // Unapproved companion stays pending through the proxy.
        let (status, next_raw, _, _) = forward_node_request(
            web_port,
            "GET",
            "/next",
            Some(&origin),
            Some(&format!("Bearer {token}")),
            None,
            &[],
        )
        .expect("proxy next");
        assert_eq!(status, 200);
        let next_json: Value = serde_json::from_slice(&next_raw).expect("json");
        assert_eq!(next_json["pending"], json!(true));

        // Direct request to /node/v1/mcp/<id> on Web access port returns 404.
        let mut s = TcpStream::connect(("127.0.0.1", web_port)).expect("connect");
        let req = concat!(
            "POST /node/v1/mcp/phone-web HTTP/1.0\r\n",
            "Host: 127.0.0.1\r\nContent-Length: 2\r\n\r\n{}"
        );
        s.write_all(req.as_bytes()).expect("write");
        let mut resp = String::new();
        s.read_to_string(&mut resp).expect("read");
        assert!(
            resp.starts_with("HTTP/1.0 404") || resp.starts_with("HTTP/1.1 404"),
            "{resp}"
        );

        access.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn targets_include_lan_and_tailscale_qr_svgs_and_hide_virtual_adapters() {
        let ifaces = vec![
            nyx_core::fleet_lan::NetIface {
                name: "Ethernet".into(),
                ip: "192.168.1.42".into(),
                has_gateway: true,
            },
            nyx_core::fleet_lan::NetIface {
                name: "Tailscale".into(),
                ip: "100.104.28.72".into(),
                has_gateway: false,
            },
            nyx_core::fleet_lan::NetIface {
                name: "vEthernet (WSL)".into(),
                ip: "172.20.0.1".into(),
                has_gateway: false,
            },
        ];
        let targets = build_targets("https", PORT, "pair-code-123", None, &ifaces);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].label, "LAN");
        assert_eq!(
            targets[0].url,
            "https://192.168.1.42:4620/#code=pair-code-123"
        );
        assert!(targets[0].qr_svg.contains("<svg"), "LAN QR must be SVG");
        assert_eq!(targets[1].label, "Tailscale");
        assert_eq!(
            targets[1].url,
            "https://100.104.28.72:4620/#code=pair-code-123"
        );
        assert!(
            targets[1].qr_svg.contains("<svg"),
            "Tailscale QR must be SVG"
        );
        assert!(!targets.iter().any(|t| t.url.contains("172.20.0.1")));
    }

    #[test]
    fn manifest_webmanifest_is_served_with_manifest_mime_type() {
        let access = WebAccess::default();
        let assets: Assets = Arc::new(|path| {
            (path == "manifest.webmanifest").then(|| {
                (
                    br#"{"name":"Nyx Agent"}"#.to_vec(),
                    "application/octet-stream".into(),
                )
            })
        });
        let view = access
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                None,
                Arc::new(|_, _| Ok(Value::Null)),
                assets,
            )
            .expect("starts");
        let port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("port");
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        write!(
            sock,
            "GET /manifest.webmanifest HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        )
        .expect("write");
        let mut resp = String::new();
        sock.read_to_string(&mut resp).expect("read");
        assert!(
            resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200"),
            "{resp}"
        );
        assert!(
            resp.to_ascii_lowercase()
                .contains("content-type: application/manifest+json; charset=utf-8"),
            "{resp}"
        );
        assert!(resp.contains(r#"{"name":"Nyx Agent"}"#), "{resp}");
        access.stop();
    }

    #[test]
    fn remembered_phone_token_survives_idle_and_restart_scoped_and_revocable() {
        assert!(
            !web_command("forget_device"),
            "forget_device must stay desktop-only"
        );
        assert!(
            !web_command("forget_all_devices"),
            "forget_all_devices must stay desktop-only"
        );
        assert!(
            !web_command("get_devices"),
            "get_devices must stay desktop-only"
        );

        let dir = std::env::temp_dir().join(format!(
            "grokhub-remembered-e2e-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let dispatch: Dispatch = Arc::new(|command, _| match command {
            "get_settings" => Ok(json!({ "model": "grok-4.7" })),
            other => Ok(json!({ "cmd": other })),
        });
        let assets: Assets = Arc::new(|_| None);

        let access = WebAccess::default();
        let view = access
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                Some(&dir),
                Arc::clone(&dispatch),
                Arc::clone(&assets),
            )
            .expect("starts");
        let port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("loopback port");

        // Exchange short-lived code for a persistent remembered phone token.
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        write!(
            sock,
            "POST /remote/v1/remember HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nUser-Agent: {FIREFOX_ANDROID}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            view.code
        )
        .expect("send remember");
        let mut resp = String::new();
        sock.read_to_string(&mut resp).expect("read remember");
        let body: Value =
            serde_json::from_str(resp.split("\r\n\r\n").nth(1).unwrap()).expect("json");
        assert_eq!(body["ok"], json!(true), "{body}");
        let token = body["token"].as_str().expect("token").to_string();
        assert!(token.starts_with("nyxp_"));
        let device_id = body["device"]["id"]
            .as_str()
            .expect("device id")
            .to_string();

        // Simulate 30m+ idle code rotation on the server: short code stops working, remembered token works.
        {
            let guard = access.running.lock().unwrap();
            let run = guard.as_ref().unwrap();
            let mut p = run.pairing.lock().unwrap();
            assert!(p.renew_if_idle(Instant::now() + IDLE + Duration::from_secs(60)));
            assert_ne!(p.code, view.code);
        }
        assert_eq!(
            call_as(port, "get_settings", &view.code, FIREFOX_ANDROID, "").0,
            401
        );
        assert_eq!(
            call_as(port, "get_settings", &token, FIREFOX_ANDROID, "").0,
            200
        );

        // Remembered token is strictly scoped to WEB_COMMANDS.
        let (status, denied) = call_as(port, "halt_desktop", &token, FIREFOX_ANDROID, "");
        assert_eq!(status, 200);
        assert_eq!(denied["ok"], json!(false));
        let (status, denied_forget) = call_as(port, "forget_device", &token, FIREFOX_ANDROID, "");
        assert_eq!(status, 200);
        assert_eq!(denied_forget["ok"], json!(false));

        // Simulate full WebAccess stop & restart on the same dir: remembered token still authenticates.
        access.stop();
        let restarted = WebAccess::default();
        let view2 = restarted
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                Some(&dir),
                dispatch,
                assets,
            )
            .expect("restarts");
        let port2: u16 = view2
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("loopback port 2");
        assert_eq!(restarted.devices().remembered.len(), 1);
        assert_eq!(
            call_as(port2, "get_settings", &token, FIREFOX_ANDROID, "").0,
            200
        );

        // Forget immediately revokes (401) and clears from disk.
        let after = restarted.forget_device(&device_id);
        assert!(after.remembered.is_empty());
        assert_eq!(
            call_as(port2, "get_settings", &token, FIREFOX_ANDROID, "").0,
            401
        );

        restarted.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-{tag}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    /// Web access behind its TLS front, as the app starts it.
    fn serve_tls(access: &WebAccess, dir: &Path) -> WebAccessView {
        access
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                Some(dir),
                Arc::new(|_, _| Ok(Value::Null)),
                Arc::new(|_| None),
            )
            .expect("starts")
    }

    fn link_port(view: &WebAccessView, scheme: &str) -> u16 {
        let prefix = format!("{scheme}://127.0.0.1:");
        view.links
            .iter()
            .find_map(|l| l.strip_prefix(prefix.as_str()))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("a localhost link")
    }

    /// The status of one POST through the TLS front.
    fn post_tls(dir: &Path, port: u16, path: &str, code: &str, body: &str) -> u16 {
        use rustls::pki_types::pem::PemObject;
        let pem = std::fs::read(dir.join(crate::remote_tls::DIR).join("cert.pem")).expect("cert");
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from_pem_slice(&pem).expect("pem"))
            .expect("root");
        // Keep ring provider until workspace switches to aws-lc-rs.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from("127.0.0.1").expect("name");
        let conn = rustls::ClientConnection::new(Arc::new(config), name).expect("client");
        let sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        sock.set_read_timeout(Some(Duration::from_secs(20)))
            .expect("timeout");
        let mut tls = rustls::StreamOwned::new(conn, sock);
        write!(
            tls,
            "POST {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("send");
        let mut raw = Vec::new();
        let _ = tls.read_to_end(&mut raw);
        let raw = String::from_utf8_lossy(&raw);
        raw.split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("no status in {raw:?}"))
    }

    #[test]
    fn a_paired_browser_over_tls_cannot_run_a_code_task() {
        let dir = scratch("code-task-tls");
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let git = |args: &[&str]| {
            let out = nyx_core::proc_util::command("git")
                .args(["-c", "user.name=user", "-c", "user.email=user@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git");
            assert!(out.status.success(), "{out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-b", "develop"]);
        git(&["commit", "--allow-empty", "-m", "seed"]);
        let seed = git(&["rev-parse", "HEAD"]);
        let spec = dir.join("spec.json");
        let order = json!({
            "goal": "Add hello.rs",
            "verify": "exit 0",
            "target": {"writes": ["hello.rs"]},
            "acceptance": [{"kind": "command", "run": "exit 0"}],
            "report": {"format": "plain"}
        });
        std::fs::write(&spec, order.to_string()).expect("spec");
        let body = json!({"repo": repo, "branch": "feat/x", "spec": spec, "localOnly": true});

        let access = WebAccess::default();
        let view = serve_tls(&access, &dir);
        let port = link_port(&view, "https");
        let call = "/remote/v1/call/get_settings";
        assert_eq!(post_tls(&dir, port, call, &view.code, "{}"), 200);
        let status = post_tls(
            &dir,
            port,
            "/remote/v1/code-task",
            &view.code,
            &body.to_string(),
        );
        access.stop();
        assert_eq!(status, 404);
        assert_eq!(git(&["rev-parse", "--abbrev-ref", "HEAD"]), "develop");
        assert_eq!(git(&["rev-parse", "HEAD"]), seed);
        assert!(!repo.join("hello.rs").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two remembered phones saved in `dir`: (id, token) each.
    fn two_phones(dir: &Path) -> [(String, String); 2] {
        let mut store = crate::remote_devices::RememberedStore::default();
        let phones = [1, 2].map(|at| {
            let (record, token) = store.remember(FIREFOX_ANDROID, at);
            (record.id, token)
        });
        store.save(dir).expect("saved");
        phones
    }

    fn phone_ids(dir: &Path) -> Vec<String> {
        crate::remote_devices::RememberedStore::load(dir)
            .views()
            .into_iter()
            .map(|phone| phone.id)
            .collect()
    }

    #[test]
    fn a_remembered_phone_can_be_seen_and_forgotten_before_web_access_starts() {
        let dir = scratch("forget-before-start");
        let [(lost, lost_token), (kept, kept_token)] = two_phones(&dir);

        let access = WebAccess::default();
        access.load_store(&dir);
        let listed = access.devices();
        assert!(!listed.on);
        let ids: Vec<String> = listed.remembered.into_iter().map(|p| p.id).collect();
        assert_eq!(ids, [kept.clone(), lost.clone()]);

        assert_eq!(access.forget_device(&lost).remembered.len(), 1);
        assert_eq!(phone_ids(&dir), [kept]);

        let port = link_port(&serve_tls(&access, &dir), "http");
        access.load_store(&dir);
        assert_eq!(access.devices().remembered.len(), 1);
        assert_eq!(
            call_as(port, "get_settings", &lost_token, FIREFOX_ANDROID, "").0,
            401
        );
        assert_eq!(
            call_as(port, "get_settings", &kept_token, FIREFOX_ANDROID, "").0,
            200
        );
        access.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_remembered_phone_can_be_signed_out_before_web_access_starts() {
        let dir = scratch("forget-all-before-start");
        let phones = two_phones(&dir);

        let access = WebAccess::default();
        access.load_store(&dir);
        assert!(access.forget_all().remembered.is_empty());
        assert_eq!(phone_ids(&dir), Vec::<String>::new());

        let port = link_port(&serve_tls(&access, &dir), "http");
        for (_, token) in &phones {
            assert_eq!(
                call_as(port, "get_settings", token, FIREFOX_ANDROID, "").0,
                401
            );
        }
        access.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembered_phone_keeps_sse_and_chat_ownership_past_idle() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-remembered-idle-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let dispatch: Dispatch = Arc::new(|command, _| match command {
            "get_settings" => Ok(json!({ "model": "grok-4.7" })),
            other => Ok(json!({ "cmd": other })),
        });
        let assets: Assets = Arc::new(|_| None);
        let access = WebAccess::default();
        let view = access
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                Some(&dir),
                dispatch,
                assets,
            )
            .expect("starts");
        let port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("loopback port");

        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        write!(
            sock,
            "POST /remote/v1/remember HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nUser-Agent: {FIREFOX_ANDROID}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            view.code
        )
        .expect("send remember");
        let mut resp = String::new();
        sock.read_to_string(&mut resp).expect("read remember");
        let body: Value =
            serde_json::from_str(resp.split("\r\n\r\n").nth(1).unwrap()).expect("json");
        let token = body["token"].as_str().expect("token").to_string();
        let device_id = body["device"]["id"]
            .as_str()
            .expect("device id")
            .to_string();

        let mut events = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let _ = events.set_read_timeout(Some(Duration::from_secs(10)));
        write!(
            events,
            "GET /remote/v1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nUser-Agent: {FIREFOX_ANDROID}\r\n\r\n"
        )
        .expect("send events");
        let mut lines = BufReader::new(events);
        let mut line = String::new();
        while line != ": open\n" {
            line.clear();
            lines.read_line(&mut line).expect("a line");
        }
        assert!(access.adopt("phone-chat"));
        assert!(access.owns("phone-chat"));

        let used_before = {
            let guard = access.running.lock().unwrap();
            guard.as_ref().unwrap().pairing.lock().unwrap().used
        };
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(
            call_as(port, "get_settings", &token, FIREFOX_ANDROID, "").0,
            200
        );
        let used_after = {
            let guard = access.running.lock().unwrap();
            guard.as_ref().unwrap().pairing.lock().unwrap().used
        };
        assert!(
            used_after > used_before,
            "a remembered phone call must count as pairing use"
        );

        {
            let guard = access.running.lock().unwrap();
            let run = guard.as_ref().unwrap();
            let mut pairing = run.pairing.lock().unwrap();
            pairing.used = Instant::now()
                .checked_sub(IDLE + Duration::from_secs(1))
                .expect("clock");
        }
        let rotated = access.view();
        assert_ne!(rotated.code, view.code);
        assert_eq!(rotated.code.len(), 48);
        assert!(
            access.owns("phone-chat"),
            "idle pairing-code rotation must keep a remembered phone's chats"
        );
        access.broadcast(
            "chat://event",
            r#"{"conversationId":"phone-chat","event":{"kind":"done","stop":"end_turn"}}"#,
        );
        while !line.starts_with("data:") {
            line.clear();
            lines
                .read_line(&mut line)
                .expect("remembered stream still open");
        }
        assert!(
            line.contains("phone-chat"),
            "remembered SSE must still get its chat events: {line}"
        );
        assert_eq!(
            call_as(port, "get_settings", &view.code, FIREFOX_ANDROID, "").0,
            401
        );
        assert_eq!(
            call_as(port, "get_settings", &token, FIREFOX_ANDROID, "").0,
            200
        );

        let after = access.forget_device(&device_id);
        assert!(after.remembered.is_empty());
        assert!(!access.owns("phone-chat"));
        while line != "0\r\n" {
            line.clear();
            lines.read_line(&mut line).expect("forgotten stream ends");
        }
        assert_eq!(
            call_as(port, "get_settings", &token, FIREFOX_ANDROID, "").0,
            401
        );

        access.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_ptt_and_tts_stream_enforce_scoping_and_bounds() {
        assert!(web_command("transcribe_remote"));
        assert!(web_command("speak_remote"));

        let access = WebAccess::default();
        let dispatch: Dispatch = Arc::new(|command, args| match command {
            "transcribe_remote" => {
                let wav = args["wav"].as_str().unwrap_or("");
                if wav.len() / 4 * 3 > crate::voice::REMOTE_WAV_MAX + 3 {
                    Err(crate::voice::TOO_BIG.into())
                } else {
                    Ok(json!({ "words": "hello from phone", "line": null }))
                }
            }
            "speak_remote" => {
                use base64::Engine as _;
                let text = args["text"].as_str().unwrap_or("");
                if text.trim().is_empty() {
                    return Err("Nothing to speak.".into());
                }
                Ok(json!({
                    "mime": "audio/wav",
                    "audio": base64::engine::general_purpose::STANDARD.encode(b"RIFFdemo"),
                    "line": null
                }))
            }
            _ => Err(format!("unexpected {command}")),
        });
        let view = access
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                None,
                dispatch,
                Arc::new(|_| None),
            )
            .expect("starts");
        let port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("port");

        // Unauthenticated /remote/v1/tts is refused (401).
        let unauth_body = r#"{"text":"hi"}"#;
        let mut unauth = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        write!(
            unauth,
            "POST /remote/v1/tts HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{unauth_body}",
            unauth_body.len()
        )
        .unwrap();
        let mut unauth_resp = String::new();
        unauth.read_to_string(&mut unauth_resp).unwrap();
        assert!(unauth_resp.starts_with("HTTP/1.1 401") || unauth_resp.starts_with("HTTP/1.0 401"));

        // Authenticated /remote/v1/tts returns audio bytes cleanly.
        let body = r#"{"text":"hello phone","conversationId":"c-phone"}"#;
        let mut tts = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        write!(
            tts,
            "POST /remote/v1/tts HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            view.code,
            body.len()
        )
        .unwrap();
        let mut raw = Vec::new();
        tts.read_to_end(&mut raw).unwrap();
        let raw_text = String::from_utf8_lossy(&raw);
        assert!(raw_text.contains("HTTP/1.1 200") || raw_text.contains("HTTP/1.0 200"));
        assert!(raw_text
            .to_ascii_lowercase()
            .contains("content-type: audio/wav"));
        assert!(raw_text.ends_with("RIFFdemo"));

        // Scoped transcribe_remote works when paired and rejects oversized WAV payloads.
        let (st_ok, ok_json) = call_as(
            port,
            "transcribe_remote",
            &view.code,
            FIREFOX_ANDROID,
            r#"{"wav":"UklGRg==","conversationId":"c-phone"}"#,
        );
        assert_eq!(st_ok, 200);
        assert_eq!(ok_json["ok"], json!(true));
        assert_eq!(ok_json["value"]["words"], json!("hello from phone"));

        // Exceeding MAX_BODY triggers 413 Request Too Large before dispatch.
        let huge = format!(r#"{{"wav":"{}"}}"#, "A".repeat(MAX_BODY + 64));
        let (st_big, _) = call_as(
            port,
            "transcribe_remote",
            &view.code,
            FIREFOX_ANDROID,
            &huge,
        );
        assert_eq!(st_big, 413);

        access.stop();
    }

    #[test]
    fn remote_reply_finished_requires_work_and_a_finished_turn() {
        for (worked, stop, expected) in [
            (false, "end_turn", false),
            (true, "end_turn", true),
            (true, "halted", false),
            (true, "cancelled", false),
        ] {
            let event = json!({"kind": "done", "stop": stop, "worked": worked});
            assert_eq!(
                chat_alert_from_event("chat-a", &event, 1).is_some(),
                expected
            );
        }
    }

    #[test]
    fn needs_you_and_run_done_emit_scoped_remote_alerts_over_sse() {
        let access = WebAccess::default();
        let view = access
            .start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                0,
                None,
                Arc::new(|_, _| Ok(Value::Null)),
                Arc::new(|_| None),
            )
            .expect("starts");
        let port: u16 = view
            .links
            .last()
            .and_then(|l| l.strip_prefix("http://127.0.0.1:"))
            .and_then(|l| l.split('/').next())
            .and_then(|p| p.parse().ok())
            .expect("port");

        access.adopt("web-chat-1");
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
        write!(
            sock,
            "GET /remote/v1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\n\r\n",
            view.code
        )
        .unwrap();
        let mut lines = BufReader::new(sock);
        let mut line = String::new();
        while line != ": open\n" {
            line.clear();
            lines.read_line(&mut line).expect("sse open");
        }

        // Desktop-only chat event must NOT emit a remote alert.
        access.broadcast(
            "chat://event",
            &json!({
                "conversationId": "desktop-private",
                "event": { "kind": "permission", "id": "p0", "title": "Secret", "action": "ls" }
            })
            .to_string(),
        );
        assert!(!access.notify_alert(&RemoteAlert {
            id: "perm:desktop-private:p0".into(),
            kind: "needs_you".into(),
            title: "Needs you".into(),
            body: "Secret".into(),
            conversation_id: Some("desktop-private".into()),
        }));

        // Web-owned chat Needs-you permission card DOES emit remote://alert.
        access.broadcast(
            "chat://event",
            &json!({
                "conversationId": "web-chat-1",
                "event": { "kind": "permission", "id": "p1", "title": "Run shell", "action": "npm test" }
            })
            .to_string(),
        );
        // Web-owned chat Done emits run_done alert.
        access.broadcast(
            "chat://event",
            &json!({
                "conversationId": "web-chat-1",
                "event": { "kind": "done", "stop": "end_turn", "worked": true }
            })
            .to_string(),
        );

        let mut collected = String::new();
        while !collected.contains("run_done") {
            line.clear();
            lines.read_line(&mut line).expect("sse frame");
            collected.push_str(&line);
        }
        assert!(collected.contains("remote://alert"));
        assert!(collected.contains("needs_you"));
        assert!(collected.contains("Run shell"));
        assert!(collected.contains("run_done"));
        assert!(!collected.contains("desktop-private"));

        access.stop();
    }

    #[test]
    fn loopback_bind_serves_locally_and_stops_cleanly() {
        let dir = std::env::temp_dir().join(format!("nyx-web-loopback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let access = WebAccess::default();
        assert_eq!(access.bind_ip(), None);
        let dispatch: Dispatch = Arc::new(|_, _| Ok(json!({})));
        let assets: Assets = Arc::new(|_| None);
        let view = access
            .start(
                nyx_core::fleet_lan::bind_ip_for(&dir),
                0,
                Some(&dir),
                dispatch,
                assets,
            )
            .expect("start loopback web access");

        assert!(view.on);
        assert!(!view.lan_allowed);
        assert_eq!(access.bind_ip(), Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(
            view.links.iter().all(|l| l.contains("127.0.0.1")),
            "loopback bind must not advertise LAN URLs: {:?}",
            view.links
        );

        access.stop();
        assert_eq!(access.bind_ip(), None);
        assert!(!access.view().on);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_node_job(port: Option<u16>) -> Job {
        Job {
            pairing: Arc::new(Mutex::new(Pairing::new(Instant::now()))),
            streams: Streams::default(),
            chats: Chats::default(),
            dispatch: Arc::new(|_, _| Ok(json!({}))),
            assets: Arc::new(|_| None),
            companion_port: Arc::new(Mutex::new(port)),
            allowed_origins: Arc::new(Vec::new()),
            remembered: Arc::new(Mutex::new(crate::remote_devices::RememberedStore::default())),
            store_dir: None,
        }
    }

    fn read_http_headers(sock: &mut std::net::TcpStream) -> bool {
        let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 512];
        while buf.len() < 16 * 1024 {
            match sock.read(&mut chunk) {
                Ok(0) => return false,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        return true;
                    }
                }
                Err(_) => return false,
            }
        }
        false
    }

    struct NodeProxyHarness {
        server: Arc<Server>,
        server_port: u16,
        upstream_port: u16,
        stop: Arc<std::sync::atomic::AtomicBool>,
        release_tx: Option<mpsc::Sender<()>>,
        arrived_rx: mpsc::Receiver<()>,
        in_flight: Arc<AtomicUsize>,
        node_polls: Arc<AtomicUsize>,
        worker_handle: Option<std::thread::JoinHandle<()>>,
        upstream_handle: Option<std::thread::JoinHandle<()>>,
        handlers: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
    }

    impl NodeProxyHarness {
        fn start(companion_enabled: bool, upstream_behaviors: Vec<bool>) -> Self {
            use std::net::TcpListener;
            let upstream = TcpListener::bind("127.0.0.1:0").expect("bind mock companion");
            let upstream_port = upstream.local_addr().unwrap().port();
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (arrived_tx, arrived_rx) = mpsc::channel::<()>();
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let stop_up = Arc::clone(&stop);
            let upstream_handle = std::thread::spawn(move || {
                for send_ok in upstream_behaviors {
                    let Ok((mut sock, _)) = upstream.accept() else {
                        break;
                    };
                    if stop_up.load(Ordering::SeqCst) {
                        break;
                    }
                    if !read_http_headers(&mut sock) {
                        continue;
                    }
                    let _ = arrived_tx.send(());
                    if send_ok {
                        if release_rx.recv().is_err() || stop_up.load(Ordering::SeqCst) {
                            break;
                        }
                        let _ = sock.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        );
                    }
                    // When send_ok is false, close immediately without replying to trigger 502.
                }
            });

            let server = Arc::new(Server::http("127.0.0.1:0").expect("bind test server"));
            let server_port = server.server_addr().to_ip().unwrap().port();
            let in_flight = Arc::new(AtomicUsize::new(0));
            let node_polls = Arc::new(AtomicUsize::new(0));
            let handlers = Arc::new(Mutex::new(Vec::new()));
            let server_loop = Arc::clone(&server);
            let in_flight_loop = Arc::clone(&in_flight);
            let node_polls_loop = Arc::clone(&node_polls);
            let handlers_loop = Arc::clone(&handlers);
            let stop_srv = Arc::clone(&stop);
            let worker_handle = std::thread::spawn(move || {
                for req in server_loop.incoming_requests() {
                    if stop_srv.load(Ordering::SeqCst) {
                        drop(req);
                        break;
                    }
                    in_flight_loop.fetch_add(1, Ordering::SeqCst);
                    let slot = Slot(Arc::clone(&in_flight_loop));
                    let polls = Arc::clone(&node_polls_loop);
                    let job = test_node_job(companion_enabled.then_some(upstream_port));
                    let h = std::thread::spawn(move || proxy_node(req, &job, slot, polls, "/next"));
                    handlers_loop
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(h);
                }
            });

            Self {
                server,
                server_port,
                upstream_port,
                stop,
                release_tx: Some(release_tx),
                arrived_rx,
                in_flight,
                node_polls,
                worker_handle: Some(worker_handle),
                upstream_handle: Some(upstream_handle),
                handlers,
            }
        }

        fn release(&self) {
            if let Some(tx) = &self.release_tx {
                let _ = tx.send(());
            }
        }
    }

    impl Drop for NodeProxyHarness {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.release_tx.take();
            self.server.unblock();
            let _ = std::net::TcpStream::connect_timeout(
                &SocketAddr::from(([127, 0, 0, 1], self.upstream_port)),
                Duration::from_millis(200),
            );
            if let Some(w) = self.worker_handle.take() {
                let _ = w.join();
            }
            let handles =
                std::mem::take(&mut *self.handlers.lock().unwrap_or_else(|e| e.into_inner()));
            for h in handles {
                let _ = h.join();
            }
            if let Some(u) = self.upstream_handle.take() {
                let _ = u.join();
            }
        }
    }

    #[test]
    fn node_next_slot_handoff_and_cap() {
        let harness = NodeProxyHarness::start(true, vec![true, true]);
        let server_port = harness.server_port;

        // 1. Authenticated GET /next releases in_flight and holds node_polls.
        let auth_client = std::thread::spawn(move || {
            forward_node_request(
                server_port,
                "GET",
                "/next",
                None,
                Some("Bearer dev-token"),
                None,
                &[],
            )
        });
        harness
            .arrived_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);
        assert_eq!(harness.node_polls.load(Ordering::SeqCst), 1);
        harness.release();
        let (status, _, _, _) = auth_client.join().unwrap().unwrap();
        assert_eq!(status, 200);
        assert_eq!(harness.node_polls.load(Ordering::SeqCst), 0);

        // 2. Unauthenticated GET /next keeps in_flight and does not consume node_polls.
        let unauth_client = std::thread::spawn(move || {
            forward_node_request(server_port, "GET", "/next", None, None, None, &[])
        });
        harness
            .arrived_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(harness.node_polls.load(Ordering::SeqCst), 0);
        harness.release();
        let (status, _, _, _) = unauth_client.join().unwrap().unwrap();
        assert_eq!(status, 200);
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);

        // 3. Authenticated GET /next returns 503 when node_polls is at MAX_NODE_POLLS.
        harness.node_polls.store(MAX_NODE_POLLS, Ordering::SeqCst);
        let (status, _, _, _) = forward_node_request(
            server_port,
            "GET",
            "/next",
            None,
            Some("Bearer dev-token"),
            None,
            &[],
        )
        .unwrap();
        assert_eq!(status, 503);
        assert_eq!(harness.node_polls.load(Ordering::SeqCst), MAX_NODE_POLLS);
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn node_next_immediate_followup_reuses_freed_slot_on_success_and_error() {
        // 1. Upstream success (200) frees the final poll slot before replying so
        // an immediate follow-up poll is never rejected with 503.
        let harness = NodeProxyHarness::start(true, vec![true, true, false, true]);
        let server_port = harness.server_port;
        harness
            .node_polls
            .store(MAX_NODE_POLLS - 1, Ordering::SeqCst);

        let first = std::thread::spawn(move || {
            forward_node_request(
                server_port,
                "GET",
                "/next",
                None,
                Some("Bearer dev-token"),
                None,
                &[],
            )
        });
        harness
            .arrived_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(harness.node_polls.load(Ordering::SeqCst), MAX_NODE_POLLS);
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);
        harness.release();
        let (status, _, _, _) = first.join().unwrap().unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            harness.node_polls.load(Ordering::SeqCst),
            MAX_NODE_POLLS - 1
        );
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);

        let followup = std::thread::spawn(move || {
            forward_node_request(
                server_port,
                "GET",
                "/next",
                None,
                Some("Bearer dev-token"),
                None,
                &[],
            )
        });
        harness
            .arrived_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(harness.node_polls.load(Ordering::SeqCst), MAX_NODE_POLLS);
        harness.release();
        let (status, _, _, _) = followup.join().unwrap().unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            harness.node_polls.load(Ordering::SeqCst),
            MAX_NODE_POLLS - 1
        );
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);

        // 2. Upstream error (502) also frees both slots before replying.
        let (status, _, _, _) = forward_node_request(
            server_port,
            "GET",
            "/next",
            None,
            Some("Bearer dev-token"),
            None,
            &[],
        )
        .unwrap();
        assert_eq!(status, 502);
        harness
            .arrived_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            harness.node_polls.load(Ordering::SeqCst),
            MAX_NODE_POLLS - 1
        );
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);

        let after_err = std::thread::spawn(move || {
            forward_node_request(
                server_port,
                "GET",
                "/next",
                None,
                Some("Bearer dev-token"),
                None,
                &[],
            )
        });
        harness
            .arrived_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(harness.node_polls.load(Ordering::SeqCst), MAX_NODE_POLLS);
        harness.release();
        let (status, _, _, _) = after_err.join().unwrap().unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            harness.node_polls.load(Ordering::SeqCst),
            MAX_NODE_POLLS - 1
        );
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);

        // 3. Early error responses (403 disallowed origin, 503 companions off)
        // also release in_flight before replying.
        let (status, _, _, _) = forward_node_request(
            server_port,
            "GET",
            "/next",
            Some("https://evil.example"),
            Some("Bearer dev-token"),
            None,
            &[],
        )
        .unwrap();
        assert_eq!(status, 403);
        assert_eq!(harness.in_flight.load(Ordering::SeqCst), 0);
        drop(harness);

        let off = NodeProxyHarness::start(false, vec![]);
        let (status, _, _, _) = forward_node_request(
            off.server_port,
            "GET",
            "/next",
            None,
            Some("Bearer dev-token"),
            None,
            &[],
        )
        .unwrap();
        assert_eq!(status, 503);
        assert_eq!(off.in_flight.load(Ordering::SeqCst), 0);
    }
}
