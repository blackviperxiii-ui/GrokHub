//! The desktop tools (screenshots, pointer, keys, windows) behind the hard
//! gate, shared by the cabin and the Tauri shell. Also the headless
//! `grokhub --mcp-desktop` stdio server: stdout is JSON-RPC only, logs go to
//! stderr. The hosting app installs a [`host::Host`] first.

mod apps;
#[cfg(target_os = "linux")]
pub mod bot_desktop;
#[cfg(target_os = "linux")]
mod broker;
#[cfg(target_os = "linux")]
mod capture;
#[cfg(target_os = "linux")]
mod fallback;
pub mod foreground;
pub mod game_guard;
mod harness_gate;
pub mod host;
mod keys;
#[cfg(target_os = "linux")]
mod kwin_shot;
#[cfg(any(unix, test))]
mod outputs;
#[cfg(any(unix, test))]
mod pixels;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
pub mod screen;
pub mod signals;
#[cfg(windows)]
mod uia;
#[cfg(target_os = "linux")]
mod uinput_dev;
#[cfg(unix)]
mod wayland;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
mod x11;

use std::io::Write;
use std::sync::{mpsc, Mutex};

use nyx_core::desktop_mcp::{stamp_halts, CallGate, DesktopBackend, DesktopServer};

const LINE_CAP: usize = 1 << 20;
const PNG_JPEG_AT: usize = 1_400_000;

pub fn run_stdio() -> i32 {
    #[cfg(windows)]
    windows::enable_per_monitor_dpi();
    let started = process_started_ms();
    let mut server = DesktopServer::new(env!("CARGO_PKG_VERSION"), LiveBackend::new());
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    loop {
        let line = match read_line_capped(&mut reader, LINE_CAP) {
            Ok(None) => break,
            Ok(Some(line)) => line,
            Err(msg) => {
                eprintln!("desktop-mcp: {msg}");
                emit(&nyx_core::desktop_mcp::rpc_parse_error());
                continue;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let gate = CallGate {
            enabled: crate::host::settings().desktop_control,
            halted: read_halt_stamp().is_some_and(|ms| stamp_halts(ms, started)),
        };
        // Path A: the cabin pre-check runs before every desktop tool, on every OS.
        let dir = crate::host::config_dir();
        let mut halted = || read_halt_stamp().is_some_and(|ms| stamp_halts(ms, started));
        let outcome = harness_gate::handle_desk_line(&mut server, &line, gate, &dir, &mut halted);
        if let Some(reply) = outcome.reply {
            emit(&reply);
        }
        if outcome.exit {
            break;
        }
    }
    0
}

/// Spike-2a: `grokhub --mcp-cua`. The cabin's gate proxy in front of
/// `cua-driver serve` plus `cua-driver mcp` (Linux/macOS, `cuaDriver` flag).
/// Every call goes through `harness::decide` before it is forwarded; both
/// start on the first call that may use them, so with the flag or the switch
/// off none starts.
pub fn run_cua_stdio() -> i32 {
    use nyx_agent::harness as hx;
    let started = process_started_ms();
    let dir = crate::host::config_dir();
    let child_dir = dir.clone();
    let mut proxy: hx::CuaProxy<hx::StdioChild> =
        hx::CuaProxy::new(Box::new(move || start_cua_child(&child_dir)));
    // The child works where the desktop tools do: on the Bot Desktop while
    // it runs. When it starts or stops, the next call gets a new child there.
    let mut on = bot_screen_env(&dir);
    let stdin = std::io::stdin();
    let mut reader = stdin.lock();
    loop {
        let line = match read_line_capped(&mut reader, LINE_CAP) {
            Ok(None) => break,
            Ok(Some(line)) => line,
            Err(msg) => {
                eprintln!("cua-mcp: {msg}");
                emit(&nyx_core::desktop_mcp::rpc_parse_error());
                continue;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let now = bot_screen_env(&dir);
        if now != on {
            proxy.restart();
            on = now;
        }
        if let Some(why) = bot_screen_down(&dir, &on) {
            proxy.restart();
            if let Some(call) = harness_gate::parse_call(&line) {
                emit(&harness_gate::refusal_reply(&call.id, why));
                continue;
            }
        }
        let cfg = crate::host::settings();
        let mut halted = || read_halt_stamp().is_some_and(|ms| stamp_halts(ms, started));
        let gate = hx::CuaGate {
            enabled: cfg.desktop_control,
            flag: cfg.cua_driver,
            halted: halted(),
        };
        if let Some(reply) = cua_line(
            &mut proxy,
            &line,
            gate,
            game_guard::current,
            &dir,
            &mut halted,
        ) {
            emit(&reply);
        }
    }
    0
}

/// One Cua stdin line. A halt (which kills a running child) and the switch
/// or flag being off are handled first; then, since the Cua driver is
/// desktop control end to end, a call that would reach the child waits
/// while the user is gaming or an anti-cheat runs.
fn cua_line<C: nyx_agent::harness::CuaChild>(
    proxy: &mut nyx_agent::harness::CuaProxy<C>,
    line: &str,
    gate: nyx_agent::harness::CuaGate,
    guard: impl FnOnce() -> game_guard::GameGuard,
    dir: &std::path::Path,
    halted: &mut dyn FnMut() -> bool,
) -> Option<String> {
    if gate.halted {
        proxy.halt();
    }
    if gate.enabled
        && gate.flag
        && !proxy.is_halted()
        && let Some(reply) = guard_refusal_line(line, guard())
    {
        return Some(reply);
    }
    proxy.handle_line(line, gate, dir, halted)
}

/// The refusal for a `tools/call` line the game guard holds, or `None` for
/// any other line or a clear guard.
fn guard_refusal_line(line: &str, guard: game_guard::GameGuard) -> Option<String> {
    let call = harness_gate::parse_call(line)?;
    let msg = guard.blocks(game_guard::Guarded::DesktopControl)?;
    Some(harness_gate::refusal_reply(&call.id, &msg))
}

/// Linux and macOS only, the pinned release only, from `cuaDriverPath` or PATH.
fn start_cua_child(dir: &std::path::Path) -> Result<nyx_agent::harness::StdioChild, String> {
    use nyx_agent::harness as hx;
    hx::cua_platform(std::env::consts::OS, std::env::consts::ARCH)?;
    let bin = hx::find_cua_driver(&crate::host::settings().cua_driver_path)
        .ok_or_else(|| hx::CUA_MISSING_MSG.to_string())?;
    hx::verify_cua_driver(&bin)?;
    let env = bot_screen_env(dir);
    if let Some(why) = bot_screen_down(dir, &env) {
        return Err(why.into());
    }
    hx::spawn_cua_child(&bin, dir, &env)
}

/// Why a program with `env` must not start: Settings has the Bot Desktop on
/// and `env` would put it on the user's screen.
fn bot_screen_down(
    config_dir: &std::path::Path,
    env: &[(&'static str, Option<String>)],
) -> Option<&'static str> {
    if !cfg!(target_os = "linux") || !env.is_empty() {
        return None;
    }
    let saved = std::fs::read_to_string(config_dir.join("shell.json")).ok()?;
    let saved: serde_json::Value = serde_json::from_str(&saved).ok()?;
    (saved["botDesktop"] == true).then_some(
        "The Bot Desktop isn't running, so nothing was done. Turn it off and on again in Settings.",
    )
}

/// The shared Bot Desktop's folder under the config folder.
pub const BOT_DESKTOP_DIR: &str = "bot-desktop";

/// The environment that puts a program on the app's Bot Desktop while it
/// runs (another process started it); empty keeps the user's screen.
fn bot_screen_env(config_dir: &std::path::Path) -> Vec<(&'static str, Option<String>)> {
    #[cfg(target_os = "linux")]
    {
        bot_desktop::current_env(&config_dir.join(BOT_DESKTOP_DIR)).unwrap_or_default()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = config_dir;
        Vec::new()
    }
}

/// The Cua proxy is registered only while desktop control and the `cuaDriver`
/// flag are both on (and only where Cua runs: Linux and macOS).
pub fn cua_wanted(desktop_control: bool, cua_flag: bool) -> bool {
    nyx_agent::harness::ComputerUseBackend::selected(cua_flag, desktop_control)
        == nyx_agent::harness::ComputerUseBackend::CuaDriver
}

fn emit(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

pub use nyx_core::desktop_mcp::read_line_capped;

pub fn encode_rgba(rgba: &[u8], w: u32, h: u32) -> Result<(Vec<u8>, String, u32, u32), String> {
    if w == 0 || h == 0 {
        return Err("empty screenshot".into());
    }
    if rgba.len() < (w as usize) * (h as usize) * 4 {
        return Err("screenshot buffer does not match its size".into());
    }
    let (nw, nh) = nyx_core::desktop_mcp::fit_downscale(w, h);
    let owned = if nw == w && nh == h {
        rgba[..(w as usize) * (h as usize) * 4].to_vec()
    } else {
        let img = image::RgbaImage::from_raw(w, h, rgba.to_vec())
            .ok_or_else(|| "screenshot buffer does not match its size".to_string())?;
        image::imageops::resize(&img, nw, nh, image::imageops::FilterType::CatmullRom).into_raw()
    };
    let mut png = Vec::new();
    {
        let enc = image::codecs::png::PngEncoder::new(&mut png);
        image::ImageEncoder::write_image(enc, &owned, nw, nh, image::ExtendedColorType::Rgba8)
            .map_err(|e| format!("png: {e}"))?;
    }
    if png.len() > PNG_JPEG_AT {
        let img = image::RgbaImage::from_raw(nw, nh, owned).ok_or_else(|| "rgba".to_string())?;
        let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
        let mut jpeg = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85);
        image::ImageEncoder::write_image(enc, rgb.as_raw(), nw, nh, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("jpeg: {e}"))?;
        return Ok((jpeg, "image/jpeg".into(), nw, nh));
    }
    Ok((png, "image/png".into(), nw, nh))
}

/// A chat's Stop: desktop control and that chat's run stop.
const HALT_STAMP: &str = nyx_core::desktop_mcp::HALT_STAMP_FILE;
/// Halt everything (tray, hotkey, quit): background runs and loops stop too.
const HALT_ALL_STAMP: &str = "halt-all.stamp";

fn write_stamp(name: &str) {
    let path = crate::host::config_dir().join(name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, nyx_core::now_ms().to_string());
}

fn read_stamp(name: &str) -> Option<u64> {
    let path = crate::host::config_dir().join(name);
    let text = std::fs::read_to_string(path).ok()?;
    text.trim().parse().ok()
}

pub fn write_halt_stamp() {
    write_stamp(HALT_STAMP);
}

pub fn read_halt_stamp() -> Option<u64> {
    read_stamp(HALT_STAMP)
}

/// Halt everything. A chat's Stop doesn't write this, so a background run
/// or loop that reads only it keeps going when one chat is stopped. It
/// writes the desktop stamp too, so desktop control stops as well.
pub fn write_halt_all_stamp() {
    write_stamp(HALT_STAMP);
    write_stamp(HALT_ALL_STAMP);
}

pub fn read_halt_all_stamp() -> Option<u64> {
    read_stamp(HALT_ALL_STAMP)
}

/// A program on PATH or in the usual install places.
pub fn resolve_bin(name: &str) -> Option<std::path::PathBuf> {
    nyx_core::resolve_bin_in(
        name,
        std::env::var("PATH").ok().as_deref(),
        nyx_core::user_home().as_ref().and_then(|p| p.to_str()),
    )
}

#[cfg(unix)]
pub(crate) enum RunBinErr {
    Spawn(String),
    Timeout,
}

#[cfg(unix)]
pub(crate) fn run_bin_raw(
    bin: &str,
    args: &[String],
    ms: u64,
) -> Result<std::process::Output, RunBinErr> {
    let program = resolve_bin(bin).unwrap_or_else(|| std::path::PathBuf::from(bin));
    let mut child = nyx_core::proc_util::command(program)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| RunBinErr::Spawn(format!("{bin}: {err}")))?;
    let stdout = child.stdout.take().map(|mut pipe| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
            let _ = tx.send(buf);
        });
        rx
    });
    let stderr = child.stderr.take().map(|mut pipe| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut pipe, &mut buf);
            let _ = tx.send(buf);
        });
        rx
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(RunBinErr::Timeout);
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(RunBinErr::Spawn(format!("{bin}: {err}")));
            }
        }
    }?;
    let wait = std::time::Duration::from_millis(500);
    let stdout = stdout
        .and_then(|rx| rx.recv_timeout(wait).ok())
        .unwrap_or_default();
    let stderr = stderr
        .and_then(|rx| rx.recv_timeout(wait).ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Move files to the trash (Linux) or the Recycle Bin (Windows). Refuses
/// on Windows when a path's Recycle Bin is missing or turned off, where it
/// would delete for good. Forward-slash Windows paths (`C:/...`) are
/// normalized to backslashes before `SHFileOperationW`.
pub fn trash_paths(paths: &[std::path::PathBuf]) -> Result<(), String> {
    let normalized: Vec<std::path::PathBuf> =
        paths.iter().map(|p| apps::win_trash_path(p)).collect();
    trash_guarded(&normalized, apps::no_recycle_bin, apps::trash)
}

const NO_BIN_MSG: &str = "That drive's Recycle Bin is missing or turned off, so nothing was moved.";

fn trash_guarded(
    paths: &[std::path::PathBuf],
    no_bin: impl Fn(&std::path::Path) -> bool,
    trash: impl FnOnce(&[std::path::PathBuf]) -> Result<(), String>,
) -> Result<(), String> {
    if paths.iter().any(|p| no_bin(p)) {
        return Err(NO_BIN_MSG.into());
    }
    trash(paths)
}

pub fn which(name: &str) -> bool {
    resolve_bin(name).is_some()
}

static PROCESS_STARTED_MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

pub fn process_started_ms() -> u64 {
    *PROCESS_STARTED_MS.get_or_init(nyx_core::now_ms)
}

#[cfg(target_os = "linux")]
static INPUT_BACKEND: Mutex<Option<String>> = Mutex::new(None);
#[cfg(target_os = "linux")]
static CAPTURE_BACKEND: Mutex<Option<String>> = Mutex::new(None);

#[cfg(target_os = "linux")]
pub(crate) fn publish_input_backend(label: &str) {
    *INPUT_BACKEND.lock().unwrap_or_else(|err| err.into_inner()) = Some(label.to_string());
}

#[cfg(target_os = "linux")]
pub(crate) fn publish_capture_backend(label: &str) {
    *CAPTURE_BACKEND
        .lock()
        .unwrap_or_else(|err| err.into_inner()) = Some(label.to_string());
}

/// The Settings note under the desktop switch: the input and capture
/// routes, plus a game guard line while something is paused or an always-on
/// anti-cheat is installed. Never blocks.
pub fn desktop_panel_lines() -> String {
    let routes = nyx_core::desktop_mcp::desktop_control_status(
        &active_input_label(),
        &active_capture_label(),
    );
    match game_guard::peek().panel_note() {
        Some(line) => format!("{routes}\n{line}"),
        None => routes,
    }
}

fn active_input_label() -> String {
    #[cfg(target_os = "linux")]
    if let Some(label) = INPUT_BACKEND
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
    {
        return label;
    }
    predict_input_label()
}

fn active_capture_label() -> String {
    #[cfg(target_os = "linux")]
    if let Some(label) = CAPTURE_BACKEND
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
    {
        return label;
    }
    predict_capture_label()
}

fn predict_input_label() -> String {
    #[cfg(windows)]
    {
        "Windows".into()
    }
    #[cfg(unix)]
    {
        match session_stack().input {
            nyx_core::desktop_mcp::DesktopInputKind::Portal => {
                "RemoteDesktop portal (libei)".into()
            }
            nyx_core::desktop_mcp::DesktopInputKind::Ydotool => "ydotool (imprecise)".into(),
            nyx_core::desktop_mcp::DesktopInputKind::X11rb => "X11".into(),
            nyx_core::desktop_mcp::DesktopInputKind::None => "unavailable".into(),
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        "unavailable".into()
    }
}

fn predict_capture_label() -> String {
    #[cfg(windows)]
    {
        "Windows".into()
    }
    #[cfg(unix)]
    {
        match session_stack().capture {
            nyx_core::desktop_mcp::DesktopCaptureKind::ScreenShot2 => "KWin ScreenShot2".into(),
            nyx_core::desktop_mcp::DesktopCaptureKind::Grim => "grim".into(),
            nyx_core::desktop_mcp::DesktopCaptureKind::X11rb => "X11".into(),
            nyx_core::desktop_mcp::DesktopCaptureKind::None => "unavailable".into(),
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        "unavailable".into()
    }
}

#[cfg(unix)]
fn session_stack() -> nyx_core::desktop_mcp::DesktopStack {
    let env = nyx_core::desktop_mcp::DesktopSessionEnv {
        wayland_display: std::env::var("WAYLAND_DISPLAY").ok(),
        session_type: std::env::var("XDG_SESSION_TYPE").ok(),
        current_desktop: std::env::var("XDG_CURRENT_DESKTOP").ok(),
        display: std::env::var("DISPLAY").ok(),
    };
    nyx_core::desktop_mcp::select_desktop_stack(
        &env,
        &nyx_core::desktop_mcp::DesktopProbes { kwin: false },
    )
}

static TEST_RX: Mutex<Option<mpsc::Receiver<String>>> = Mutex::new(None);

pub fn request_desktop_test(enabled: bool) -> String {
    if !enabled {
        set_desktop_enabled(false);
        return (*nyx_core::desktop_mcp::OFF_MSG).to_string();
    }
    let halted = read_halt_stamp().is_some_and(|ms| stamp_halts(ms, process_started_ms()));
    match desktop_test_hold(halted, game_guard::current) {
        Some(TestHold::Halted) => {
            note_halt();
            return (*nyx_core::desktop_mcp::HALT_MSG).to_string();
        }
        Some(TestHold::Guard(msg)) => return msg,
        None => {}
    }
    #[cfg(all(target_os = "linux", not(test)))]
    {
        spawn_desktop_probe()
    }
    #[cfg(not(all(target_os = "linux", not(test))))]
    {
        "Desktop test did not open a session.".into()
    }
}

/// Why the desktop test does not run.
#[derive(Debug, PartialEq, Eq)]
enum TestHold {
    Halted,
    /// The game guard's message.
    Guard(String),
}

/// A halt is checked first, so a Test after Halt is noted as a halt even
/// while gaming; then the game guard, since the test moves the pointer on
/// every monitor.
fn desktop_test_hold(
    halted: bool,
    guard: impl FnOnce() -> game_guard::GameGuard,
) -> Option<TestHold> {
    if halted {
        return Some(TestHold::Halted);
    }
    guard()
        .blocks(game_guard::Guarded::DesktopControl)
        .map(TestHold::Guard)
}

#[cfg(all(target_os = "linux", not(test)))]
fn spawn_desktop_probe() -> String {
    if let Err(err) = broker::ensure_started() {
        return err;
    }
    let (tx, rx) = mpsc::channel();
    if let Ok(mut slot) = TEST_RX.lock() {
        *slot = Some(rx);
    }
    std::thread::spawn(move || {
        let msg = match broker::run_probe() {
            Ok(report) => report,
            Err(err) => err,
        };
        let _ = tx.send(msg);
    });
    "Testing each monitor...".into()
}

pub fn take_desktop_test_status() -> Option<String> {
    let mut guard = TEST_RX.lock().ok()?;
    let rx = guard.as_mut()?;
    match rx.try_recv() {
        Ok(msg) => {
            *guard = None;
            Some(msg)
        }
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => {
            *guard = None;
            None
        }
    }
}

pub fn set_desktop_enabled(on: bool) {
    #[cfg(all(target_os = "linux", not(test)))]
    broker::set_enabled(on);
    #[cfg(not(all(target_os = "linux", not(test))))]
    let _ = on;
}

pub fn note_halt() {
    #[cfg(all(target_os = "linux", not(test)))]
    broker::note_halt();
}

struct LiveBackend {
    inner: Option<Box<dyn DesktopBackend>>,
    error: Option<String>,
    tried: bool,
    /// Set when the tools drive the Bot Desktop instead of the user's screen.
    #[cfg(target_os = "linux")]
    bot: Option<std::sync::Arc<bot_desktop::BotDesktop>>,
}

/// What the window tools say on the Bot Desktop, which has no window list.
#[cfg(target_os = "linux")]
const BOT_NO_WINDOWS: &str =
    "The Bot Desktop has no window list yet; take a screenshot to see what is open.";

impl LiveBackend {
    fn new() -> Self {
        Self {
            inner: None,
            error: None,
            tried: false,
            #[cfg(target_os = "linux")]
            bot: None,
        }
    }

    /// Whether the tools drive the Bot Desktop.
    fn on_bot(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.bot.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn connect(&self) -> Result<Box<dyn DesktopBackend>, String> {
        #[cfg(target_os = "linux")]
        if let Some(bot) = &self.bot {
            return bot.backend().map(|b| b as Box<dyn DesktopBackend>);
        }
        connect_backend()
    }

    fn ensure(&mut self) -> Result<&mut dyn DesktopBackend, String> {
        if self.inner.is_none() && !self.tried {
            self.tried = true;
            match self.connect() {
                Ok(backend) => self.inner = Some(backend),
                Err(e) => {
                    eprintln!("desktop-mcp: {e}");
                    self.error = Some(e);
                }
            }
        }
        if let Some(backend) = self.inner.as_mut() {
            return Ok(backend.as_mut());
        }
        Err(self
            .error
            .clone()
            .unwrap_or_else(|| "No desktop backend.".into()))
    }
}

impl DesktopBackend for LiveBackend {
    fn list_monitors(&mut self) -> Result<Vec<nyx_core::desktop_mcp::MonitorGeom>, String> {
        self.ensure()?.list_monitors()
    }
    fn screenshot(&mut self, monitor: &str) -> Result<nyx_core::desktop_mcp::CapturedShot, String> {
        self.ensure()?.screenshot(monitor)
    }
    fn move_abs(&mut self, x: i32, y: i32) -> Result<(), String> {
        self.ensure()?.move_abs(x, y)
    }
    fn button(
        &mut self,
        button: nyx_core::desktop_mcp::MouseButton,
        down: bool,
    ) -> Result<(), String> {
        self.ensure()?.button(button, down)
    }
    fn scroll(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        self.ensure()?.scroll(dx, dy)
    }
    fn type_text(&mut self, text: &str) -> Result<(), String> {
        self.ensure()?.type_text(text)
    }
    fn key_combo(&mut self, combo: &nyx_core::desktop_mcp::KeyCombo) -> Result<(), String> {
        self.ensure()?.key_combo(combo)
    }
    fn is_locked(&mut self) -> bool {
        self.ensure().map(|b| b.is_locked()).unwrap_or(false)
    }
    fn pace(&mut self) {
        if let Ok(b) = self.ensure() {
            b.pace();
        }
    }
    fn release_input(&mut self) {
        if let Some(backend) = self.inner.as_mut() {
            backend.release_input();
        }
    }
    fn suspend_input(&mut self) {
        if let Some(backend) = self.inner.as_mut() {
            backend.suspend_input();
        }
    }
    fn move_abs_on(
        &mut self,
        geom: &nyx_core::desktop_mcp::ShotGeom,
        x: i32,
        y: i32,
    ) -> Result<(), String> {
        self.ensure()?.move_abs_on(geom, x, y)
    }
    fn status_note(&mut self) -> Option<String> {
        self.ensure().ok().and_then(|backend| backend.status_note())
    }
    // Open, focus, list, and trash go straight to the OS, not the input
    // backend, so they work on every session the input route supports.
    fn open_app(&mut self, app: &str) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if let Some(bot) = &self.bot {
            return bot.launch(app);
        }
        apps::open_app(app)
    }
    fn focus_window(&mut self, title: &str) -> Result<String, String> {
        #[cfg(target_os = "linux")]
        if self.on_bot() {
            return Err(BOT_NO_WINDOWS.into());
        }
        apps::focus_window(title)
    }
    fn list_windows(&mut self) -> Result<nyx_core::desktop_mcp::DesktopWindows, String> {
        #[cfg(target_os = "linux")]
        if self.on_bot() {
            return Err(BOT_NO_WINDOWS.into());
        }
        // Reading every window's title sends each app (the game too) a message.
        if let Some(msg) = game_guard::current().blocks(game_guard::Guarded::WindowCheck) {
            return Err(msg);
        }
        apps::list_windows()
    }
    fn window_geometry(
        &mut self,
        title: &str,
    ) -> Result<nyx_core::desktop_mcp::WindowGeom, String> {
        #[cfg(target_os = "linux")]
        if self.on_bot() {
            return Err(BOT_NO_WINDOWS.into());
        }
        apps::window_geometry(title)
    }
    fn set_window_geometry(
        &mut self,
        title: &str,
        geom: &nyx_core::desktop_mcp::WindowGeom,
    ) -> Result<String, String> {
        #[cfg(target_os = "linux")]
        if self.on_bot() {
            return Err(BOT_NO_WINDOWS.into());
        }
        apps::set_window_geometry(title, geom)
    }
    fn trash(&mut self, paths: &[std::path::PathBuf]) -> Result<(), String> {
        trash_paths(paths)
    }
    // Spike-2b: AT-SPI on Linux, UI Automation on Windows. Both capped at 300 ms.
    #[cfg(target_os = "linux")]
    fn target_at(&mut self, x: i32, y: i32) -> Option<nyx_core::desktop_mcp::ClickTarget> {
        // AT-SPI reads the user's session, not the Bot Desktop.
        if self.on_bot() {
            return None;
        }
        crate::host::target_at(x, y)
    }
    #[cfg(windows)]
    fn target_at(&mut self, x: i32, y: i32) -> Option<nyx_core::desktop_mcp::ClickTarget> {
        crate::uia::target_at(x, y)
    }
    #[cfg(target_os = "linux")]
    fn list_controls(&mut self) -> Result<Vec<nyx_core::desktop_mcp::ScreenControl>, String> {
        if self.on_bot() {
            return Err(nyx_core::desktop_mcp::CONTROLS_UNAVAILABLE.into());
        }
        crate::screen::atspi_controls()
    }
    #[cfg(windows)]
    fn list_controls(&mut self) -> Result<Vec<nyx_core::desktop_mcp::ScreenControl>, String> {
        crate::uia::list_controls()
    }
    fn game_guard(&mut self) -> game_guard::GameGuard {
        // The Bot Desktop is its own screen: nothing there reaches a game.
        if self.on_bot() {
            return game_guard::GameGuard::default();
        }
        game_guard::current()
    }
    fn window_print(&mut self) -> Option<nyx_core::desktop_mcp::WindowPrint> {
        #[cfg(target_os = "linux")]
        if self.on_bot() {
            return None;
        }
        if game_guard::current()
            .blocks(game_guard::Guarded::WindowCheck)
            .is_some()
        {
            return None;
        }
        apps::window_print().ok()
    }
    fn live_thumb(&mut self, monitor: &str) -> Option<nyx_core::desktop_mcp::Thumb> {
        let shot = self.screenshot(monitor).ok()?;
        thumb_from_encoded(&shot.bytes)
    }
}

fn thumb_from_encoded(bytes: &[u8]) -> Option<nyx_core::desktop_mcp::Thumb> {
    let img = image::load_from_memory(bytes).ok()?;
    let gray = img.to_luma8();
    nyx_core::desktop_mcp::thumb_from_gray(gray.as_raw(), gray.width(), gray.height())
}

pub struct NativeDesktop {
    inner: Mutex<DesktopServer<LiveBackend>>,
}

impl NativeDesktop {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(DesktopServer::new(
                env!("CARGO_PKG_VERSION"),
                LiveBackend::new(),
            )),
        }
    }
}

#[cfg(target_os = "linux")]
impl NativeDesktop {
    /// The same tools, driving `desk` instead of the user's screen: the
    /// pointer, keys and screenshots stay on the Bot Desktop, apps open
    /// there, and a fullscreen game doesn't pause them.
    pub fn on_bot_desktop(desk: std::sync::Arc<bot_desktop::BotDesktop>) -> Self {
        let mut backend = LiveBackend::new();
        backend.bot = Some(desk);
        Self {
            inner: Mutex::new(DesktopServer::new(env!("CARGO_PKG_VERSION"), backend)),
        }
    }
}

/// The desktop tools the app's chats get: the user's screen, or the shared
/// Bot Desktop while it is wanted ([`bot_desktop::start_shared`]). Each call
/// checks, so switching the Bot Desktop on or off takes effect at the next
/// step of a running chat. A wanted screen that can't start fails the step.
pub struct AppDesktop {
    user: NativeDesktop,
    #[cfg(target_os = "linux")]
    bot: std::cell::RefCell<Option<BotTools>>,
}

#[cfg(target_os = "linux")]
type BotTools = (
    std::sync::Arc<bot_desktop::BotDesktop>,
    std::rc::Rc<NativeDesktop>,
);

impl AppDesktop {
    pub fn new() -> Self {
        Self {
            user: NativeDesktop::new(),
            #[cfg(target_os = "linux")]
            bot: std::cell::RefCell::new(None),
        }
    }

    /// The tools with `backend` standing in for the user's screen.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn with_user(backend: Box<dyn DesktopBackend>) -> Self {
        let app = Self::new();
        {
            let mut server = app.user.inner.lock().unwrap();
            server.backend_mut().inner = Some(backend);
            server.backend_mut().tried = true;
        }
        app
    }

    /// Runs `f` on the tools for the screen in use now.
    fn with<T>(&self, f: impl FnOnce(&NativeDesktop) -> T) -> Result<T, String> {
        #[cfg(target_os = "linux")]
        if let Some(tools) = self.bot_tools()? {
            return Ok(f(&tools));
        }
        Ok(f(&self.user))
    }

    /// The Bot Desktop's tools, built once per screen it starts.
    #[cfg(target_os = "linux")]
    fn bot_tools(&self) -> Result<Option<std::rc::Rc<NativeDesktop>>, String> {
        let desk = bot_desktop::wanted_shared();
        let mut slot = self.bot.borrow_mut();
        let desk = match desk {
            Ok(Some(desk)) => desk,
            Ok(None) => {
                *slot = None;
                return Ok(None);
            }
            Err(e) => {
                *slot = None;
                return Err(format!(
                    "The Bot Desktop isn't running ({e}), so nothing was done. Turn it off in Settings to use your own screen."
                ));
            }
        };
        if let Some((built_for, tools)) = slot.as_ref()
            && std::sync::Arc::ptr_eq(built_for, &desk)
        {
            return Ok(Some(tools.clone()));
        }
        let tools = std::rc::Rc::new(NativeDesktop::on_bot_desktop(desk.clone()));
        *slot = Some((desk, tools.clone()));
        Ok(Some(tools))
    }
}

impl Default for AppDesktop {
    fn default() -> Self {
        Self::new()
    }
}

impl nyx_agent::DesktopOps for AppDesktop {
    fn halted(&self) -> bool {
        // Halt is one stamp for every screen.
        self.user.halted()
    }

    fn locked(&self) -> bool {
        self.with(|tools| tools.locked()).unwrap_or(false)
    }

    fn call(&self, name: &str, args: &serde_json::Value) -> nyx_agent::ToolOutput {
        self.with(|tools| tools.call(name, args))
            .unwrap_or_else(nyx_agent::ToolOutput::err)
    }

    fn hint(&self, name: &str, args: &serde_json::Value) -> serde_json::Value {
        self.with(|tools| tools.hint(name, args))
            .unwrap_or_else(|_| args.clone())
    }
}

impl Default for NativeDesktop {
    fn default() -> Self {
        Self::new()
    }
}

impl nyx_agent::DesktopOps for NativeDesktop {
    fn halted(&self) -> bool {
        read_halt_stamp().is_some_and(|ms| stamp_halts(ms, process_started_ms()))
    }

    fn locked(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .backend_mut()
            .is_locked()
    }

    fn call(&self, name: &str, args: &serde_json::Value) -> nyx_agent::ToolOutput {
        let mut server = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        match server.invoke(name, args) {
            Ok(body) => mcp_tool_output(body),
            Err(err) => nyx_agent::ToolOutput::err(err),
        }
    }

    fn hint(&self, name: &str, args: &serde_json::Value) -> serde_json::Value {
        let mut hinted = args.clone();
        let mut server = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        // A held call reads no window or control first; `call` refuses it.
        if server.guard_refusal(name).is_some() {
            return hinted;
        }
        harness_gate::add_hints(&mut server, name, &mut hinted);
        hinted
    }
}

fn mcp_tool_output(body: serde_json::Value) -> nyx_agent::ToolOutput {
    let failed = body
        .get("isError")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let mut text = String::new();
    let mut image = None;
    if let Some(parts) = body.get("content").and_then(|value| value.as_array()) {
        for part in parts {
            match part.get("type").and_then(|value| value.as_str()) {
                Some("text") => {
                    if let Some(line) = part.get("text").and_then(|value| value.as_str()) {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(line);
                    }
                }
                Some("image") => {
                    let data = part
                        .get("data")
                        .and_then(|value| value.as_str())
                        .unwrap_or("");
                    let mime = part
                        .get("mimeType")
                        .and_then(|value| value.as_str())
                        .unwrap_or("image/png");
                    if !data.is_empty() {
                        image = Some(format!("data:{mime};base64,{data}"));
                    }
                }
                _ => {}
            }
        }
    }
    nyx_agent::ToolOutput {
        text,
        image_data_url: image,
        failed,
        mcp_app: None,
        ..Default::default()
    }
}

/// Full-screen stills for "Record my screen", one per call, as `(bytes, mime)`.
/// Connects to the desktop backend on the first call and keeps it.
pub fn screen_grabber() -> impl FnMut() -> Result<(Vec<u8>, String), String> {
    let mut backend: Option<Box<dyn DesktopBackend>> = None;
    move || {
        if let Some(msg) = game_guard::current().blocks(game_guard::Guarded::ScreenRecording) {
            return Err(msg);
        }
        if backend.is_none() {
            backend = Some(connect_backend()?);
        }
        let shot = backend
            .as_mut()
            .ok_or_else(|| "no desktop backend".to_string())?
            .screenshot("all")?;
        Ok((shot.bytes, shot.mime))
    }
}

fn connect_backend() -> Result<Box<dyn DesktopBackend>, String> {
    #[cfg(windows)]
    {
        Ok(Box::new(windows::WindowsBackend::new()))
    }
    #[cfg(unix)]
    {
        let wayland = std::env::var("WAYLAND_DISPLAY").ok();
        let session = std::env::var("XDG_SESSION_TYPE").ok();
        if nyx_core::session_is_wayland(wayland.as_deref(), session.as_deref()) {
            #[cfg(target_os = "linux")]
            {
                return broker::connect_or_own();
            }
            #[cfg(not(target_os = "linux"))]
            {
                return Ok(Box::new(wayland::WaylandBackend::new()));
            }
        }
        if std::env::var_os("DISPLAY").is_some() {
            return x11::X11Backend::connect().map(|b| Box::new(b) as Box<dyn DesktopBackend>);
        }
        Err(
            "No display. Log into an X11 session, or a Wayland session with grim and ydotool."
                .into(),
        )
    }
    #[cfg(not(any(windows, unix)))]
    {
        Err("Desktop control is not available on this system.".into())
    }
}

/// COMPUTER_CMD hands on a [`DesktopBackend`]: click, double-click, move,
/// type, key and scroll. `None` for the ops that read the screen instead
/// (act, wait_for, tabs, cursor, move to a monitor). Nothing is sent while
/// `guard` holds desktop control.
#[cfg(any(windows, test))]
pub(crate) fn drive_hands<B: DesktopBackend>(
    b: &mut B,
    op: &nyx_core::recipe::ComputerOp,
    guard: game_guard::GameGuard,
) -> Option<Result<String, String>> {
    use nyx_core::desktop_mcp::{parse_key_combo, MouseButton};
    use nyx_core::recipe::ComputerOp;
    if let Some(msg) = guard.blocks(game_guard::Guarded::DesktopControl) {
        return Some(Err(msg));
    }
    fn click<B: DesktopBackend>(b: &mut B, x: i32, y: i32, times: u8) -> Result<(), String> {
        b.move_abs(x, y)?;
        for _ in 0..times {
            b.button(MouseButton::Left, true)?;
            b.button(MouseButton::Left, false)?;
        }
        Ok(())
    }
    Some(match op {
        ComputerOp::Click { x, y } => click(b, *x, *y, 1).map(|()| format!("clicked {x},{y}")),
        ComputerOp::DoubleClick { x, y } => {
            click(b, *x, *y, 2).map(|()| format!("double-clicked {x},{y}"))
        }
        ComputerOp::Move { x, y } => b.move_abs(*x, *y).map(|()| format!("moved {x},{y}")),
        ComputerOp::Type { text } => b
            .type_text(text)
            .map(|()| format!("typed {} chars", text.chars().count())),
        ComputerOp::Key { name } => parse_key_combo(name)
            .and_then(|c| b.key_combo(&c))
            .map(|()| format!("key {name}")),
        // COMPUTER_CMD scroll: a positive count is up, as a wheel notch is.
        ComputerOp::Scroll { dy } => b.scroll(0, *dy).map(|()| format!("scrolled {dy}")),
        ComputerOp::Act { .. }
        | ComputerOp::WaitFor { .. }
        | ComputerOp::Tab { .. }
        | ComputerOp::Cursor
        | ComputerOp::MoveMonitor { .. } => return None,
    })
}

/// Windows Eyes: the primary monitor through xcap, the grabber the desktop
/// tools' screenshot uses, since the Linux capture tools are not there.
#[cfg(windows)]
pub fn windows_primary_frame() -> Result<image::RgbaImage, String> {
    let monitors = xcap::Monitor::all().map_err(|e| e.to_string())?;
    let primary = monitors
        .iter()
        .position(|m| m.is_primary().unwrap_or(false))
        .unwrap_or(0);
    let mon = monitors.get(primary).ok_or("no monitor")?;
    mon.capture_image().map_err(|e| e.to_string())
}

/// Windows COMPUTER_CMD hands: SendInput through the desktop tools' own
/// backend, since xdotool and ydotool are Linux tools.
#[cfg(windows)]
pub fn windows_hands(op: &nyx_core::recipe::ComputerOp) -> Option<Result<String, String>> {
    drive_hands(
        &mut windows::WindowsBackend::new(),
        op,
        game_guard::current(),
    )
}

#[cfg(test)]
pub(crate) fn test_root(label: &str) -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("grokhub-{label}-{}-{n}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Cua child's screen comes from the config folder: the user's own
    /// while no Bot Desktop runs, and the Bot Desktop's while one does.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_cua_child_follows_the_bot_desktop() {
        let config = test_root("cua-screen");
        assert_eq!(bot_screen_env(&config), Vec::new());
        if resolve_bin("Xvfb").is_none() {
            eprintln!("skipped: no Xvfb");
            return;
        }
        let desk = bot_desktop::start_shared(&config.join(BOT_DESKTOP_DIR)).expect("starts");
        assert_eq!(
            bot_screen_env(&config),
            vec![
                ("DISPLAY", Some(desk.display_name())),
                ("XAUTHORITY", Some(desk.xauthority().display().to_string())),
                ("WAYLAND_DISPLAY", None),
                ("XDG_SESSION_TYPE", Some("x11".to_string())),
            ]
        );
        drop(desk);
        assert!(bot_desktop::stop_shared());
        assert_eq!(bot_screen_env(&config), Vec::new());
        let _ = std::fs::remove_dir_all(&config);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_cua_child_stays_off_the_users_screen_while_the_bot_desktop_is_down() {
        let config = test_root("cua-down");
        std::fs::create_dir_all(&config).unwrap();
        assert_eq!(bot_screen_down(&config, &[]), None);
        std::fs::write(config.join("shell.json"), r#"{"botDesktop":false}"#).unwrap();
        assert_eq!(bot_screen_down(&config, &[]), None);
        std::fs::write(config.join("shell.json"), r#"{"botDesktop":true}"#).unwrap();
        assert_eq!(
            bot_screen_down(&config, &bot_screen_env(&config)),
            Some("The Bot Desktop isn't running, so nothing was done. Turn it off and on again in Settings.")
        );
        assert_eq!(
            bot_screen_down(&config, &[("DISPLAY", Some(":90".into()))]),
            None
        );
        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn a_volume_without_a_usable_recycle_bin_moves_nothing() {
        let paths = vec![
            std::path::PathBuf::from(r"C:\Users\user\Downloads\a.zip"),
            std::path::PathBuf::from(r"D:\Downloads\b.iso"),
        ];
        let mut called = false;
        let got = trash_guarded(
            &paths,
            |p| p.to_string_lossy().starts_with('D'),
            |_| {
                called = true;
                Ok(())
            },
        );
        assert_eq!(got, Err(NO_BIN_MSG.to_string()));
        assert!(!called, "nothing reaches the Recycle Bin call");
        let mut moved = Vec::new();
        let got = trash_guarded(
            &paths,
            |_| false,
            |p| {
                moved = p.to_vec();
                Ok(())
            },
        );
        assert_eq!(got, Ok(()));
        assert_eq!(moved, paths);
    }

    #[test]
    fn cua_proxy_is_wanted_only_with_the_flag_and_the_switch_on_linux() {
        assert!(
            !cua_wanted(true, false),
            "flag off (the default): Grok Build only"
        );
        assert!(!cua_wanted(false, true), "switch off: not registered");
        assert!(!cua_wanted(false, false));
        assert_eq!(cua_wanted(true, true), cfg!(target_os = "linux"));
    }

    #[test]
    fn desktop_mcp_png_encode_and_jpeg_api() {
        let rgba = vec![
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let (bytes, mime, w, h) = encode_rgba(&rgba, 2, 2).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!((w, h), (2, 2));
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let rgb = vec![0u8; 8 * 8 * 3];
        let mut jpeg = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85);
        image::ImageEncoder::write_image(enc, &rgb, 8, 8, image::ExtendedColorType::Rgb8).unwrap();
        assert!(jpeg.len() > 10);
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn desktop_mcp_halt_stamp_round_trip() {
        let root = test_root("desktop-mcp-halt");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let _pin = nyx_agent::perm::ConfigGuard::set(&root);
        assert!(read_halt_stamp().is_none());
        write_halt_stamp();
        let ms = read_halt_stamp().expect("stamp");
        assert!(stamp_halts(ms, ms.saturating_sub(1)));
        assert!(!stamp_halts(ms, ms));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_xdotool_on_wayland() {
        let wayland = include_str!("wayland.rs");
        let portal = include_str!("portal.rs");
        assert!(
            !wayland.contains("xdotool"),
            "wayland input must not name the xwayland tool"
        );
        assert!(
            !portal.contains("xdotool"),
            "portal input must not name the xwayland tool"
        );
    }

    #[test]
    fn udev_rule_tags_uaccess() {
        let text = include_str!("../../../packaging/udev/60-grokhub-uinput.rules");
        assert!(text.contains("KERNEL==\"uinput\""));
        assert!(text.contains("GROUP=\"input\""));
        assert!(text.contains("MODE=\"0660\""));
        assert!(text.contains("TAG+=\"uaccess\""));
        assert!(text.contains("OPTIONS+=\"static_node=uinput\""));
        assert!(
            !text.contains("0666") && !text.contains("0777"),
            "uinput must never be world-writable"
        );
        assert_eq!(
            text.lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
                .count(),
            1,
            "one uinput rule only"
        );
    }

    #[test]
    fn desktop_entry_allows_kwin_screenshot2() {
        let text = include_str!("../../../packaging/nyx-agent.desktop");
        assert!(text.lines().any(|line| line == "Version=1.5"));
        assert!(text.lines().any(|line| line == "Name=Nyx Agent"));
        assert!(text.lines().any(|line| line == "Exec=nyx-agent %u"));
        assert!(text
            .lines()
            .any(|line| line == "MimeType=x-scheme-handler/nyx;x-scheme-handler/loadout;"));
        assert!(text
            .lines()
            .any(|line| line == "X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2"));
    }
    const CLEAR: game_guard::GameGuard = game_guard::GameGuard {
        anticheat: None,
        gaming: false,
        idle_anticheat: None,
    };

    /// Records what COMPUTER_CMD hands sent to the backend.
    #[derive(Default)]
    struct Hands {
        sent: Vec<String>,
    }

    impl DesktopBackend for Hands {
        fn list_monitors(&mut self) -> Result<Vec<nyx_core::desktop_mcp::MonitorGeom>, String> {
            Ok(vec![])
        }
        fn screenshot(
            &mut self,
            _monitor: &str,
        ) -> Result<nyx_core::desktop_mcp::CapturedShot, String> {
            Err("no screen".into())
        }
        fn move_abs(&mut self, x: i32, y: i32) -> Result<(), String> {
            self.sent.push(format!("move {x} {y}"));
            Ok(())
        }
        fn button(
            &mut self,
            b: nyx_core::desktop_mcp::MouseButton,
            down: bool,
        ) -> Result<(), String> {
            self.sent
                .push(format!("{b:?} {}", if down { "down" } else { "up" }));
            Ok(())
        }
        fn scroll(&mut self, dx: i32, dy: i32) -> Result<(), String> {
            self.sent.push(format!("scroll {dx} {dy}"));
            Ok(())
        }
        fn type_text(&mut self, text: &str) -> Result<(), String> {
            self.sent.push(format!("type {text}"));
            Ok(())
        }
        fn key_combo(&mut self, c: &nyx_core::desktop_mcp::KeyCombo) -> Result<(), String> {
            self.sent.push(format!("key ctrl={} {:?}", c.ctrl, c.key));
            Ok(())
        }
        fn is_locked(&mut self) -> bool {
            false
        }
    }

    #[test]
    fn computer_cmd_hands_drive_the_desktop_backend() {
        use nyx_core::recipe::ComputerOp;
        let mut b = Hands::default();
        let got = drive_hands(&mut b, &ComputerOp::DoubleClick { x: 40, y: 7 }, CLEAR);
        assert_eq!(got, Some(Ok("double-clicked 40,7".to_string())));
        assert_eq!(
            b.sent,
            ["move 40 7", "Left down", "Left up", "Left down", "Left up"]
        );

        let mut b = Hands::default();
        assert_eq!(
            drive_hands(
                &mut b,
                &ComputerOp::Key {
                    name: "ctrl+l".into()
                },
                CLEAR
            ),
            Some(Ok("key ctrl+l".to_string()))
        );
        assert_eq!(
            drive_hands(
                &mut b,
                &ComputerOp::Type {
                    text: "héllo".into()
                },
                CLEAR
            ),
            Some(Ok("typed 5 chars".to_string()))
        );
        assert_eq!(
            drive_hands(&mut b, &ComputerOp::Scroll { dy: 3 }, CLEAR),
            Some(Ok("scrolled 3".to_string()))
        );
        assert_eq!(
            b.sent,
            ["key ctrl=true Char('l')", "type héllo", "scroll 0 3"]
        );

        let mut b = Hands::default();
        assert!(drive_hands(
            &mut b,
            &ComputerOp::Key {
                name: "nosuchkey".into()
            },
            CLEAR
        )
        .unwrap()
        .is_err());
        assert_eq!(
            drive_hands(&mut b, &ComputerOp::Cursor, CLEAR),
            None,
            "reads stay on the shared path"
        );
        assert!(b.sent.is_empty());
    }

    #[test]
    fn computer_cmd_hands_send_nothing_while_the_game_guard_holds() {
        use nyx_core::recipe::ComputerOp;
        let gaming = game_guard::GameGuard {
            anticheat: None,
            gaming: true,
            idle_anticheat: None,
        };
        let faceit = game_guard::GameGuard {
            anticheat: Some("FACEIT"),
            gaming: true,
            idle_anticheat: None,
        };
        let ops = [
            ComputerOp::Click { x: 1, y: 2 },
            ComputerOp::DoubleClick { x: 1, y: 2 },
            ComputerOp::Move { x: 1, y: 2 },
            ComputerOp::Type { text: "hi".into() },
            ComputerOp::Key {
                name: "ctrl+l".into(),
            },
            ComputerOp::Scroll { dy: 3 },
        ];
        for op in &ops {
            let mut b = Hands::default();
            assert_eq!(
                drive_hands(&mut b, op, gaming),
                Some(Err("Desktop control is paused while you're gaming so the game's anti-cheat doesn't flag this PC.".to_string())),
                "{op:?}"
            );
            assert_eq!(
                drive_hands(&mut b, op, faceit),
                Some(Err("Desktop control is blocked while FACEIT is running so it doesn't flag this PC.".to_string())),
                "{op:?}"
            );
            assert!(b.sent.is_empty(), "{op:?} reached SendInput");
        }
    }

    #[test]
    fn a_held_cua_call_is_refused_and_other_lines_pass() {
        let gaming = game_guard::GameGuard {
            anticheat: None,
            gaming: true,
            idle_anticheat: None,
        };
        let call = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"click","arguments":{"x":1,"y":1}}}"#;
        let reply: serde_json::Value =
            serde_json::from_str(&guard_refusal_line(call, gaming).expect("refused")).unwrap();
        assert_eq!(reply["id"], 4);
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(
            reply["result"]["content"][0]["text"],
            "Desktop control is paused while you're gaming so the game's anti-cheat doesn't flag this PC."
        );
        assert_eq!(
            guard_refusal_line(call, game_guard::GameGuard::default()),
            None
        );
        let list = r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#;
        assert_eq!(guard_refusal_line(list, gaming), None);
    }

    /// A Cua child that answers `tools/list` and counts its requests and kills.
    struct FakeCua {
        requests: std::rc::Rc<std::cell::Cell<usize>>,
        kills: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl nyx_agent::harness::CuaChild for FakeCua {
        fn request(&mut self, _line: &str, id: &serde_json::Value) -> Result<String, String> {
            self.requests.set(self.requests.get() + 1);
            Ok(serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"tools":[]}}).to_string())
        }
        fn notify(&mut self, _line: &str) {}
        fn kill(&mut self) {
            self.kills.set(self.kills.get() + 1);
        }
    }

    fn reply_text(reply: &str) -> String {
        let v: serde_json::Value = serde_json::from_str(reply).unwrap();
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    #[test]
    fn a_halt_or_cua_off_is_handled_before_the_game_guard() {
        use nyx_agent::harness::{CuaGate, CuaProxy};
        use std::cell::Cell;
        use std::rc::Rc;
        let faceit = game_guard::GameGuard {
            anticheat: Some("FACEIT"),
            gaming: true,
            idle_anticheat: None,
        };
        let dir = test_root("cua-guard-order");
        let requests = Rc::new(Cell::new(0));
        let kills = Rc::new(Cell::new(0));
        let (r, k) = (requests.clone(), kills.clone());
        let mut proxy: CuaProxy<FakeCua> = CuaProxy::new(Box::new(move || {
            Ok(FakeCua {
                requests: r.clone(),
                kills: k.clone(),
            })
        }));
        let live = CuaGate {
            enabled: true,
            flag: true,
            halted: false,
        };
        let mut never = || false;
        let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"click","arguments":{"x":1,"y":1}}}"#;
        // A tools/list starts the child.
        assert!(cua_line(&mut proxy, list, live, || faceit, &dir, &mut never).is_some());
        assert_eq!(requests.get(), 1);

        // Live and gaming: the game guard answers, the child is not asked.
        let held = cua_line(&mut proxy, call, live, || faceit, &dir, &mut never).unwrap();
        assert_eq!(
            reply_text(&held),
            "Desktop control is blocked while FACEIT is running so it doesn't flag this PC."
        );
        assert_eq!((requests.get(), kills.get()), (1, 0));

        // The Cua flag off while gaming: the Cua-off answer, not the game's.
        let off = CuaGate {
            flag: false,
            ..live
        };
        let reply = cua_line(&mut proxy, call, off, || faceit, &dir, &mut never).unwrap();
        assert_eq!(reply_text(&reply), *nyx_agent::harness::CUA_OFF_MSG);

        // A halt while gaming kills the running child and says it halted.
        let halted = CuaGate {
            halted: true,
            ..live
        };
        let reply = cua_line(
            &mut proxy,
            call,
            halted,
            || panic!("the guard is not read after a halt"),
            &dir,
            &mut || true,
        )
        .unwrap();
        assert_eq!(reply_text(&reply), *nyx_core::desktop_mcp::HALT_MSG);
        assert_eq!(kills.get(), 1, "the halt killed the Cua child");
        assert!(proxy.is_halted());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_desktop_test_after_halt_is_a_halt_even_while_gaming() {
        let gaming = game_guard::GameGuard {
            anticheat: None,
            gaming: true,
            idle_anticheat: None,
        };
        assert_eq!(
            desktop_test_hold(true, || panic!("the guard is not read after a halt")),
            Some(TestHold::Halted)
        );
        assert_eq!(
            desktop_test_hold(false, || gaming),
            Some(TestHold::Guard(
                "Desktop control is paused while you're gaming so the game's anti-cheat doesn't flag this PC.".into()
            ))
        );
        assert_eq!(
            desktop_test_hold(false, game_guard::GameGuard::default),
            None
        );
    }
}
