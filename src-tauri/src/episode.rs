//! Desktop episodes in the Tauri app (parity with the cabin's Spike-3b).
//!
//! While Settings → Let Grok control the desktop is on, a message opens an
//! episode on its chat: the engine's observe, act, verify kernel
//! (`nyx_agent::episode`) runs the steps, every step goes through the
//! same hard gate, and a hard-class step (delete, send, money, credentials)
//! runs on its rail, runs behind an auto-backup, or is refused with a plain
//! reason. Nothing waits on an OK. This file is the shell's side: the panel's
//! snapshot read from the episode's spans, the last screenshot kept in memory
//! for its thumbnail, and the Cua driver switch. No new executor lives here.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nyx_agent::episode as ep;
use nyx_agent::harness as hx;
use nyx_agent::{DesktopOps, ToolOutput};
use serde::Serialize;

/// The page's channel for the episode panel.
pub const EPISODE_EVENT: &str = "episode://event";
/// How often the watcher re-reads the spans.
pub const WATCH_EVERY: Duration = Duration::from_millis(300);
/// The newest steps the panel lists.
pub const STEP_ROWS: usize = 50;
/// A screenshot past this many bytes of data URL is not sent to the page.
pub const FRAME_CAP: usize = 2_000_000;

/// The turn stop reasons that end an episode (the engine's `Done` words).
pub fn ends(stop: &str) -> bool {
    matches!(
        stop,
        "episode_verified" | "halted" | "cancelled" | "episode_idle" | "episode_unconfirmed"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRow {
    pub n: u32,
    pub tool: String,
    pub decision: String,
    pub result: String,
    pub goal_step: String,
}

/// A card on the panel. No step posts one any more; the type keeps the
/// page's shape until the page drops `parks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParkRow {
    pub id: String,
    pub tool: String,
    pub action: String,
    pub class: String,
}

/// What the panel draws: one episode on one chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Panel {
    pub conversation_id: String,
    pub episode_id: String,
    /// "Desktop session · 12 steps · 4 min".
    pub header: String,
    pub steps: Vec<StepRow>,
    /// Always empty: no step waits on an OK.
    pub parks: Vec<ParkRow>,
    /// The latest screenshot as a data URL; `None` when there is none or the
    /// screen may show a secret.
    pub frame: Option<String>,
    /// "running", "paused" or "ended".
    pub state: String,
    /// How it ended (`EpisodeEnd::as_str`), once it has.
    pub ended: Option<String>,
    /// Steps run through the Cua driver's gate instead of the built-in tools.
    pub cua: bool,
    /// The picture is the one the page already has, so it is not sent again.
    pub frame_same: bool,
    /// Always false: no allowed step waits for a reply to take it. Kept for
    /// the page's shape.
    pub resume: bool,
}

/// A step of an episode, as the header counts it: a tool call the gate
/// decided (not a reply, a check, a ladder rung, or an episode marker).
pub fn is_step(s: &hx::Span, id: &str) -> bool {
    s.episode == id
        && !matches!(
            s.tool.as_str(),
            hx::REPLY_TOOL | hx::VERIFY_TOOL | hx::RECOVERY_TOOL | ep::EPISODE_TOOL
        )
        && matches!(s.decision.as_str(), "allow" | "deny")
}

fn one_line(text: &str, cap: usize) -> String {
    nyx_core::redact_secrets(text)
        .replace('\n', " ")
        .chars()
        .take(cap)
        .collect()
}

/// What the panel has read of one episode's spans. A re-read parses only the
/// whole lines appended since (as the cabin's step count does), so a long
/// chat's span file is not parsed again three times a second, and a torn or
/// bad line is skipped instead of blanking the list.
#[derive(Debug, Default)]
pub struct Cursor {
    chat: String,
    id: String,
    /// Bytes of the span file read so far: the end of its last whole line.
    at: u64,
    rows: Vec<StepRow>,
    ended: Option<String>,
}

impl Cursor {
    /// Reads what was appended to the chat's span file since the last call.
    fn read(&mut self, config_dir: &Path, chat: &str, id: &str) {
        use std::io::{Read, Seek, SeekFrom};
        if self.chat != chat || self.id != id {
            *self = Self {
                chat: chat.to_string(),
                id: id.to_string(),
                ..Self::default()
            };
        }
        let Ok(mut file) = std::fs::File::open(hx::span_path(config_dir, chat)) else {
            return;
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.at {
            // A shorter file is another file: read it from the start.
            self.at = 0;
            self.rows.clear();
            self.ended = None;
        }
        let mut buf = Vec::new();
        if file.seek(SeekFrom::Start(self.at)).is_err() || file.read_to_end(&mut buf).is_err() {
            return;
        }
        // A last line still being written waits for its newline.
        let whole = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        self.at += whole as u64;
        for line in String::from_utf8_lossy(&buf[..whole]).lines() {
            if let Ok(span) = serde_json::from_str::<hx::Span>(line.trim()) {
                if span.episode == self.id {
                    self.note(span);
                }
            }
        }
    }

    fn note(&mut self, s: hx::Span) {
        if s.tool == ep::EPISODE_TOOL {
            // The newest begin or end marker says whether it is over.
            match s.decision.as_str() {
                "begin" => self.ended = None,
                "end" => self.ended = Some(s.result),
                _ => {}
            }
            return;
        }
        if !is_step(&s, &self.id) {
            return;
        }
        self.rows.push(StepRow {
            n: self.rows.len() as u32 + 1,
            tool: s.tool,
            decision: s.decision,
            result: one_line(&s.result, ep::STEP_RESULT_CAP),
            goal_step: one_line(&s.goal_step, 60),
        });
    }

    /// The panel for episode `id` on chat `chat` as it stands now.
    pub fn panel(
        &mut self,
        config_dir: &Path,
        chat: &str,
        id: &str,
        started_ms: u64,
        now_ms: u64,
        frame: Option<String>,
        paused: bool,
        cua: bool,
    ) -> Panel {
        self.read(config_dir, chat, id);
        let skip = self.rows.len().saturating_sub(STEP_ROWS);
        let steps = self.rows[skip..].to_vec();
        // An end marker wins: the shell may have last seen it paused.
        let state = match (&self.ended, paused) {
            (Some(_), _) => "ended",
            (None, true) => "paused",
            (None, false) => "running",
        };
        Panel {
            conversation_id: chat.to_string(),
            episode_id: id.to_string(),
            header: ep::episode_header(
                self.rows.len() as u32,
                Duration::from_millis(now_ms.saturating_sub(started_ms)),
            ),
            steps,
            parks: Vec::new(),
            frame,
            state: state.into(),
            ended: self.ended.clone(),
            cua,
            frame_same: false,
            resume: false,
        }
    }
}

/// The panel for episode `id` on chat `chat`, read from disk in one go.
pub fn panel(
    config_dir: &Path,
    chat: &str,
    id: &str,
    started_ms: u64,
    now_ms: u64,
    frame: Option<String>,
    paused: bool,
    cua: bool,
) -> Panel {
    Cursor::default().panel(config_dir, chat, id, started_ms, now_ms, frame, paused, cua)
}

/// The panel of an episode that was ended with no loop running (Stop, Halt,
/// or the desktop switch going off): ended as `why` unless its spans say how.
pub fn ended_panel(
    config_dir: &Path,
    chat: &str,
    open: &Open,
    frame: Option<String>,
    why: &str,
) -> Panel {
    let mut panel = panel(
        config_dir,
        chat,
        &open.id,
        open.started_ms,
        nyx_core::now_ms(),
        frame,
        false,
        open.cua,
    );
    if panel.ended.is_none() {
        panel.ended = Some(why.into());
    }
    panel.state = "ended".into();
    panel
}

/// The desktop behind the live Settings switch. The gate reads the switch
/// once per message; this refuses every later call of a running turn once
/// the switch goes off, and reads nothing off the screen for it.
pub struct Switched {
    pub inner: Box<dyn DesktopOps>,
    pub on: Arc<AtomicBool>,
}

impl DesktopOps for Switched {
    fn halted(&self) -> bool {
        self.inner.halted()
    }

    fn locked(&self) -> bool {
        self.inner.locked()
    }

    fn call(&self, name: &str, args: &serde_json::Value) -> ToolOutput {
        if !self.on.load(Ordering::SeqCst) {
            return ToolOutput::err(*nyx_core::desktop_mcp::OFF_MSG);
        }
        self.inner.call(name, args)
    }

    fn hint(&self, name: &str, args: &serde_json::Value) -> serde_json::Value {
        if !self.on.load(Ordering::SeqCst) {
            return args.clone();
        }
        self.inner.hint(name, args)
    }

    /// A look needs no desktop control, so it passes with the switch off.
    fn look(&self, args: &serde_json::Value) -> ToolOutput {
        self.inner.look(args)
    }
}

/// The latest screenshot and when it was taken (Unix ms), held in memory
/// only: never written to a span or the chat's saved turns.
#[derive(Clone, Default)]
pub struct FrameSlot(Arc<Mutex<Option<(String, u64)>>>);

impl FrameSlot {
    pub fn get(&self) -> Option<String> {
        self.stamped().map(|(frame, _)| frame)
    }

    /// The frame with the time it was set, so the chat's device glance can
    /// pick the newest across chats.
    pub fn stamped(&self) -> Option<(String, u64)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set(&self, frame: Option<String>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = frame.map(|f| (f, nyx_core::now_ms()));
    }
}

/// The desktop the engine drives, with its screenshots copied into the slot.
/// A locked screen or an oversized picture clears the slot instead.
pub struct FrameTap {
    pub inner: Box<dyn DesktopOps>,
    pub slot: FrameSlot,
}

impl DesktopOps for FrameTap {
    fn halted(&self) -> bool {
        self.inner.halted()
    }

    fn locked(&self) -> bool {
        self.inner.locked()
    }

    fn call(&self, name: &str, args: &serde_json::Value) -> ToolOutput {
        let out = self.inner.call(name, args);
        if name == "screenshot" && !out.failed {
            let keep = out
                .image_data_url
                .clone()
                .filter(|url| url.len() <= FRAME_CAP && !self.inner.locked());
            self.slot.set(keep);
        }
        out
    }

    fn hint(&self, name: &str, args: &serde_json::Value) -> serde_json::Value {
        self.inner.hint(name, args)
    }

    /// A look stays out of the episode panel's frame: it belongs to the chat.
    fn look(&self, args: &serde_json::Value) -> ToolOutput {
        self.inner.look(args)
    }
}

/// One open episode on a chat, as the shell tracks it.
#[derive(Debug, Clone)]
pub struct Open {
    pub id: String,
    pub started_ms: u64,
    pub turn: u32,
    pub paused: bool,
    pub cua: bool,
}

/// Everything the page draws but the header, whose minutes move on their own.
fn same_but_header(a: &Panel, b: &Panel) -> bool {
    (
        &a.conversation_id,
        &a.episode_id,
        &a.steps,
        &a.parks,
        &a.frame,
        &a.state,
        &a.ended,
        a.cua,
    ) == (
        &b.conversation_id,
        &b.episode_id,
        &b.steps,
        &b.parks,
        &b.frame,
        &b.state,
        &b.ended,
        b.cua,
    )
}

/// Re-reads the panel until `stop` is set, calling `emit` whenever it
/// changed, and once more at the end (with `ended` when the chat's episode
/// closed meanwhile). `current` is the chat's open episode. Only the spans
/// appended since the last look are parsed, and a picture goes to the page
/// once: a panel that changed around the same picture says `frame_same`.
pub fn watch(
    stop: &AtomicBool,
    config_dir: &Path,
    chat: &str,
    current: &dyn Fn() -> Option<Open>,
    frame: &dyn Fn() -> Option<String>,
    emit: &mut dyn FnMut(&Panel),
) {
    let mut last: Option<(Open, Panel)> = None;
    let mut cursor = Cursor::default();
    loop {
        let done = stop.load(Ordering::SeqCst);
        let open = current();
        let seen = open
            .clone()
            .or_else(|| last.as_ref().map(|(o, _)| o.clone()));
        if let Some(seen) = seen {
            let mut p = cursor.panel(
                config_dir,
                chat,
                &seen.id,
                seen.started_ms,
                nyx_core::now_ms(),
                frame(),
                seen.paused,
                seen.cua,
            );
            if open.is_none() && p.ended.is_none() {
                p.state = "ended".into();
                p.ended = Some("stop".into());
            }
            let before = last.as_ref().map(|(_, l)| l);
            if !before.is_some_and(|l| same_but_header(l, &p)) {
                if p.frame.is_some() && before.is_some_and(|l| l.frame == p.frame) {
                    let frame = p.frame.take();
                    p.frame_same = true;
                    emit(&p);
                    p.frame = frame;
                    p.frame_same = false;
                } else {
                    emit(&p);
                }
            }
            last = Some((seen, p));
        }
        if done {
            return;
        }
        std::thread::sleep(WATCH_EVERY);
    }
}

/// Where the bundled `nyx-hub` (or legacy `grokhub-hub`) can be, best first,
/// for an app at `me`: next to the app (Windows, macOS, a plain folder), then
/// `../lib/nyx-agent/` (and legacy `../lib/loadout/` on Linux).
pub fn hub_candidates(me: &Path, windows: bool) -> Vec<PathBuf> {
    let (primary, legacy) = if windows {
        ("nyx-hub.exe", "grokhub-hub.exe")
    } else {
        ("nyx-hub", "grokhub-hub")
    };
    let Some(dir) = me.parent() else {
        return Vec::new();
    };
    let mut found = vec![dir.join(primary)];
    if !windows {
        found.push(dir.join("../lib/nyx-agent").join(primary));
    }
    found.push(dir.join(legacy));
    if !windows {
        found.push(dir.join("../lib/loadout").join(legacy));
    }
    found
}

/// The `grokhub-hub` binary that serves `--mcp-cua` and `--askpass`.
pub fn hub_exe() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    hub_candidates(&me, cfg!(windows))
        .into_iter()
        .find(|p| p.is_file())
}

/// `nyx-agent node …`: run the companion command in the bundled hub, which
/// release installs keep off PATH, and return its exit code. `program` is
/// how this app was started, so the hub's next steps name the same command.
/// `node run` lasts until the person stops it, so there is no time limit.
pub fn run_node(hub: Option<PathBuf>, program: &str, args: &[String]) -> Result<i32, String> {
    let hub = hub.ok_or(
        "nyx-agent node needs nyx-hub, which is missing from this install. Reinstall the app.",
    )?;
    let status = nyx_core::proc_util::command(&hub)
        .arg("node")
        .args(args)
        .env("NYX_NODE_PROGRAM", program)
        .spawn()
        .and_then(|mut child| child.wait())
        .map_err(|e| format!("Couldn't run {}: {e}", hub.display()))?;
    // No code: a signal ended it.
    Ok(status.code().unwrap_or(1))
}

/// `sudo` in agent commands asks once per session through the OS dialog: the
/// askpass server starts with the bundled `grokhub-hub` as the helper the
/// script runs. Linux only; elsewhere, or without the binary, nothing starts.
/// Returns whether the server started.
#[cfg(desktop)]
pub fn start_askpass(hub: Option<PathBuf>) -> bool {
    match hub {
        Some(exe) if cfg!(target_os = "linux") => nyx_agent::sudo_pass::install(exe).is_ok(),
        _ => false,
    }
}

/// Registers (or removes) the Cua gate as the engine's native MCP server:
/// only where Cua runs (Linux and macOS), with desktop control and `cuaDriver` both on, and only when
/// the hub binary is there. Returns whether it is registered.
pub fn sync_cua(desktop_control: bool, cua_flag: bool, hub: Option<PathBuf>) -> bool {
    let wanted = nyx_agent::harness::ComputerUseBackend::selected(cua_flag, desktop_control)
        == nyx_agent::harness::ComputerUseBackend::CuaDriver;
    let exe = hub.filter(|_| wanted);
    let on = exe.is_some();
    nyx_agent::mcp::set_cabin_cua(exe);
    on
}

/// Whether this chat's steps run through the Cua gate right now.
pub fn cua_in_use(config_dir: &Path) -> bool {
    nyx_agent::harness::cua_platform(std::env::consts::OS, std::env::consts::ARCH).is_ok()
        && cua_flag(config_dir)
        && hub_exe().is_some()
}

/// The end of an episode no loop is running: its marker span.
pub fn write_end(config_dir: &Path, chat: &str, id: &str, why: &str) {
    let mut span = hx::Span::deny(chat, ep::EPISODE_TOOL, "{}", why, "soft");
    span.decision = "end".into();
    let _ = hx::append_span(config_dir, &span.in_episode(id).on_path("E"));
}

/// The Cua flag from the cabin's saved `app.json` (the shell has no switch
/// of its own for it), so both apps read one setting.
pub fn cua_flag(config_dir: &Path) -> bool {
    std::fs::read_to_string(config_dir.join("app.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.get("cuaDriver").and_then(|b| b.as_bool()))
        == Some(true)
}

#[cfg(test)]
#[path = "episode_tests.rs"]
mod tests;
