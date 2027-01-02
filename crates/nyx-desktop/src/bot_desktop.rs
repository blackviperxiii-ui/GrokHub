//! Bot Desktop: a private virtual screen on Linux for background GUI work,
//! so the desktop tools never move the user's own cursor, type into their
//! windows, or wait for a fullscreen game to end.
//!
//! [`BotDesktop::start`] runs its own X server: `Xvnc` when it is installed
//! (so the app can preview the screen over a VNC socket) or `Xvfb`. It
//! listens only on a local socket, never TCP, and accepts only clients that
//! hold its random MIT-MAGIC-COOKIE, which lives in a mode-0600 file in the
//! config folder. Programs started on it get `DISPLAY` and `XAUTHORITY` from
//! [`BotDesktop::env`]. The server stops when the handle drops, or at
//! [`BotDesktop::stop`].
//!
//! The app keeps one shared screen ([`start_shared`], [`shared`],
//! [`stop_shared`]); while it is wanted, [`crate::AppDesktop`] sends the
//! desktop tools there and nowhere else. Its folder holds a [`CURRENT`] file
//! naming its display, so a program another process starts (the Cua child)
//! can join it through [`current_env`].

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nyx_core::desktop_mcp::DesktopBackend;
use x11rb::rust_connection::{DefaultStream, RustConnection};

/// Where X servers put their sockets.
pub const SOCKET_DIR: &str = "/tmp/.X11-unix";
/// Where X servers put their lock files.
const LOCK_DIR: &str = "/tmp";
/// Display numbers tried, high enough to stay clear of real sessions.
pub const DISPLAYS: std::ops::RangeInclusive<u32> = 90..=199;
/// Display numbers one start tries when its server stops at start.
const START_TRIES: u32 = 4;
const COOKIE_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";
/// Xauthority's wildcard family: the entry matches any host.
const FAMILY_WILD: u16 = 0xffff;
const READY_WITHIN: Duration = Duration::from_secs(10);
/// The shared screen's size.
pub const SHARED_SIZE: (u32, u32) = (1280, 800);

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    wanted: None,
    desk: None,
    error: None,
    closed: false,
});
/// One start at a time. [`SHARED`] stays free meanwhile, so Settings can read it.
static STARTING: Mutex<()> = Mutex::new(());

struct Shared {
    /// The folder of the screen the user asked for, up or not.
    wanted: Option<PathBuf>,
    desk: Option<Arc<BotDesktop>>,
    /// Why the last start failed.
    error: Option<String>,
    /// The app is quitting: nothing starts again.
    closed: bool,
}

impl Shared {
    fn live(&mut self) -> Option<Arc<BotDesktop>> {
        if let Some(dead) = self.desk.take_if(|desk| !desk.running()) {
            dead.stop();
        }
        self.desk.clone()
    }
}

fn state() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// In the shared screen's folder while it runs: its display number.
pub const CURRENT: &str = "current";

/// The environment for a program on the shared screen whose folder is `dir`
/// ([`crate::BOT_DESKTOP_DIR`] under the config folder), from any process:
/// `None` while no shared screen runs.
pub fn current_env(dir: &Path) -> Option<Vec<(&'static str, Option<String>)>> {
    current_env_in(dir, Path::new(SOCKET_DIR))
}

/// [`current_env`] with the X sockets in `sockets`. The display must be one
/// Bot Desktop uses, with its socket and cookie file still there, so a stale
/// file left by a crash names nothing.
fn current_env_in(dir: &Path, sockets: &Path) -> Option<Vec<(&'static str, Option<String>)>> {
    let n: u32 = std::fs::read_to_string(dir.join(CURRENT))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let auth = dir.join(format!("bot-desktop-{n}.xauth"));
    (DISPLAYS.contains(&n) && sockets.join(format!("X{n}")).exists() && auth.is_file())
        .then(|| screen_env(n, &auth))
}

/// The environment for a program on display `n` with cookie file `auth`.
/// Wayland's variables are cleared so a toolkit can't pick the user's
/// session.
fn screen_env(n: u32, auth: &Path) -> Vec<(&'static str, Option<String>)> {
    vec![
        ("DISPLAY", Some(format!(":{n}"))),
        ("XAUTHORITY", Some(auth.display().to_string())),
        ("WAYLAND_DISPLAY", None),
        ("XDG_SESSION_TYPE", Some("x11".into())),
    ]
}

/// The app's Bot Desktop while it runs.
pub fn shared() -> Option<Arc<BotDesktop>> {
    state().live()
}

/// Why the wanted screen isn't up, when its last start failed.
pub fn shared_error() -> Option<String> {
    state().error.clone()
}

/// Marks the app's Bot Desktop as wanted without starting it. From here on
/// the desktop tools wait for it and never use the user's screen.
pub fn want_shared(dir: &Path) {
    state().wanted = Some(dir.to_path_buf());
}

/// The screen the desktop tools must use: `None` when no Bot Desktop is
/// wanted, else the running one, started once more when it is down. An
/// error means the step must not run anywhere.
pub fn wanted_shared() -> Result<Option<Arc<BotDesktop>>, String> {
    {
        let mut now = state();
        if now.wanted.is_none() {
            return Ok(None);
        }
        if let Some(desk) = now.live() {
            return Ok(Some(desk));
        }
    }
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = {
        let mut now = state();
        let Some(dir) = now.wanted.clone() else {
            return Ok(None);
        };
        if let Some(desk) = now.live() {
            return Ok(Some(desk));
        }
        if now.closed {
            return Err("the app is closing".into());
        }
        dir
    };
    bring_up(&dir).map(Some)
}

/// Starts the app's Bot Desktop, keeping its files under `dir`, or hands back
/// the one already running. It stays wanted even when the start fails.
pub fn start_shared(dir: &Path) -> Result<Arc<BotDesktop>, String> {
    want_shared(dir);
    wanted_shared()?.ok_or_else(|| "Bot Desktop was turned off".to_string())
}

fn bring_up(dir: &Path) -> Result<Arc<BotDesktop>, String> {
    let started = BotDesktop::start(dir, SHARED_SIZE).map(Arc::new);
    let mut now = state();
    if now.wanted.is_none() || now.closed {
        return Err("Bot Desktop was turned off".into());
    }
    match started {
        Ok(desk) => {
            let _ = std::fs::write(dir.join(CURRENT), desk.display.to_string());
            now.desk = Some(desk.clone());
            now.error = None;
            Ok(desk)
        }
        Err(e) => {
            now.error = Some(e.clone());
            Err(e)
        }
    }
}

/// Stops the app's Bot Desktop for good while the app quits. It stays
/// wanted, so a late step fails and starts nothing.
pub fn close_shared() {
    let desk = {
        let mut now = state();
        now.closed = true;
        now.desk.take()
    };
    if let Some(desk) = desk {
        desk.stop();
    }
}

/// Stops the app's Bot Desktop and gives the tools back to the user's
/// screen. True when one was running.
pub fn stop_shared() -> bool {
    let desk = {
        let mut now = state();
        now.wanted = None;
        now.error = None;
        now.desk.take()
    };
    desk.is_some_and(|desk| {
        let was = desk.running();
        desk.stop();
        was
    })
}

/// Which X server runs the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Server {
    /// TigerVNC's X server: the screen can be previewed over `rfb.sock`.
    Xvnc,
    /// A plain virtual framebuffer, with no preview.
    Xvfb,
}

impl Server {
    pub fn program(self) -> &'static str {
        match self {
            Self::Xvnc => "Xvnc",
            Self::Xvfb => "Xvfb",
        }
    }

    /// The installed server, Xvnc first.
    pub fn installed() -> Option<Self> {
        [Self::Xvnc, Self::Xvfb]
            .into_iter()
            .find(|s| crate::resolve_bin(s.program()).is_some())
    }
}

/// The server's command line. Only the local socket listens, only cookie
/// holders get in, and Xvnc's VNC side is a Unix socket with no TCP port.
pub fn server_args(
    server: Server,
    display: u32,
    auth: &Path,
    size: (u32, u32),
    rfb: &Path,
) -> Vec<String> {
    let (w, h) = size;
    let mut args = vec![
        format!(":{display}"),
        "-auth".into(),
        auth.display().to_string(),
        "-nolisten".into(),
        "tcp".into(),
        "-noreset".into(),
    ];
    match server {
        Server::Xvnc => args.extend([
            "-geometry".into(),
            format!("{w}x{h}"),
            "-depth".into(),
            "24".into(),
            "-rfbport".into(),
            "-1".into(),
            "-rfbunixpath".into(),
            rfb.display().to_string(),
            "-rfbunixmode".into(),
            "0600".into(),
            "-SecurityTypes".into(),
            "None".into(),
        ]),
        Server::Xvfb => args.extend(["-screen".into(), "0".into(), format!("{w}x{h}x24")]),
    }
    args
}

/// One Xauthority entry: the wildcard family, `display`'s number, the cookie.
pub fn xauth_entry(display: u32, cookie: &[u8]) -> Vec<u8> {
    fn field(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(bytes);
    }
    let mut out = FAMILY_WILD.to_be_bytes().to_vec();
    field(&mut out, b"");
    field(&mut out, display.to_string().as_bytes());
    field(&mut out, COOKIE_NAME);
    field(&mut out, cookie);
    out
}

/// Display `n`'s lock file, which holds its server's pid.
fn lock_file(n: u32) -> PathBuf {
    Path::new(LOCK_DIR).join(format!(".X{n}-lock"))
}

fn lock_pid(n: u32) -> Option<u32> {
    std::fs::read_to_string(lock_file(n))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The first display number in `range` that no server holds in `socket_dir`
/// (its socket) or `lock_dir` (its lock file).
pub fn free_display(
    socket_dir: &Path,
    lock_dir: &Path,
    range: std::ops::RangeInclusive<u32>,
) -> Option<u32> {
    range.into_iter().find(|n| {
        !socket_dir.join(format!("X{n}")).exists() && !lock_dir.join(format!(".X{n}-lock")).exists()
    })
}

/// A running Bot Desktop.
pub struct BotDesktop {
    child: Mutex<Child>,
    stopped: std::sync::atomic::AtomicBool,
    server: Server,
    display: u32,
    auth: PathBuf,
    rfb: PathBuf,
    cookie: Vec<u8>,
    size: (u32, u32),
}

impl BotDesktop {
    /// Starts a `size` screen with the installed server, keeping its cookie
    /// and VNC socket under `dir`, and waits until it takes connections.
    pub fn start(dir: &Path, size: (u32, u32)) -> Result<Self, String> {
        let server = Server::installed().ok_or(
            "Bot Desktop needs Xvnc (tigervnc) or Xvfb; install one, for example: sudo apt-get install tigervnc-standalone-server",
        )?;
        Self::start_with(server, dir, size)
    }

    /// [`BotDesktop::start`] with a chosen server.
    pub fn start_with(server: Server, dir: &Path, size: (u32, u32)) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("Bot Desktop folder: {e}"))?;
        let program = crate::resolve_bin(server.program())
            .ok_or_else(|| format!("{} isn't installed", server.program()))?;
        let (sockets, locks) = (Path::new(SOCKET_DIR), Path::new(LOCK_DIR));
        let mut tries = 1;
        let mut from = *DISPLAYS.start();
        loop {
            let display = free_display(sockets, locks, from..=*DISPLAYS.end())
                .or_else(|| free_display(sockets, locks, DISPLAYS))
                .ok_or("no free display number for Bot Desktop")?;
            let desk = Self::spawn(server, &program, dir, size, display)?;
            match desk.wait_ready() {
                Ok(()) => return Ok(desk),
                // It stopped at start: most often another X server took the
                // number between the check and the start (it can be gone
                // again by now). Servers that start together all pick the
                // lowest free number, so the next try looks from a random one.
                Err(_) if tries < START_TRIES && !desk.running() => {
                    tries += 1;
                    let r = random_bytes(4)?;
                    let span = DISPLAYS.end() - DISPLAYS.start() + 1;
                    from = DISPLAYS.start() + u32::from_le_bytes([r[0], r[1], r[2], r[3]]) % span;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn spawn(
        server: Server,
        program: &Path,
        dir: &Path,
        size: (u32, u32),
        display: u32,
    ) -> Result<Self, String> {
        let cookie = random_bytes(16)?;
        let auth = dir.join(format!("bot-desktop-{display}.xauth"));
        let rfb = dir.join(format!("bot-desktop-{display}.rfb.sock"));
        write_private(&auth, &xauth_entry(display, &cookie))?;
        let _ = std::fs::remove_file(&rfb);
        let child = nyx_core::proc_util::command(program)
            .args(server_args(server, display, &auth, size, &rfb))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("couldn't start {}: {e}", server.program()))?;
        Ok(Self {
            child: Mutex::new(child),
            stopped: Default::default(),
            server,
            display,
            auth,
            rfb,
            cookie,
            size,
        })
    }

    fn wait_ready(&self) -> Result<(), String> {
        let started = Instant::now();
        loop {
            if self.connect().is_ok() {
                return Ok(());
            }
            let exited = self.child().try_wait();
            if let Ok(Some(status)) = exited {
                return Err(format!(
                    "{} stopped at start ({status})",
                    self.server.program()
                ));
            }
            if started.elapsed() > READY_WITHIN {
                return Err(format!("{} didn't start in time", self.server.program()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn child(&self) -> std::sync::MutexGuard<'_, Child> {
        self.child.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The X server is still up.
    pub fn running(&self) -> bool {
        matches!(self.child().try_wait(), Ok(None))
    }

    /// Stops the X server and removes its cookie and socket files. Programs
    /// on the screen lose their display and end. Safe to call twice.
    pub fn stop(&self) {
        // A later screen may hold the same number and files by now.
        if self.stopped.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let mut child = self.child();
        let pid = child.id();
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
        }
        let _ = child.wait();
        drop(child);
        // A killed server can't remove its lock and socket, and left behind
        // each one would use up a display number. Another server's stay.
        if lock_pid(self.display) == Some(pid) {
            let _ = std::fs::remove_file(Path::new(SOCKET_DIR).join(format!("X{}", self.display)));
            let _ = std::fs::remove_file(lock_file(self.display));
        }
        let _ = std::fs::remove_file(&self.auth);
        let _ = std::fs::remove_file(&self.rfb);
        // The shared screen's file, when it names this one.
        if let Some(current) = self.auth.parent().map(|d| d.join(CURRENT))
            && std::fs::read_to_string(&current).is_ok_and(|n| n.trim() == self.display.to_string())
        {
            let _ = std::fs::remove_file(current);
        }
    }

    pub fn server(&self) -> Server {
        self.server
    }

    /// `:N`, for `DISPLAY`.
    pub fn display_name(&self) -> String {
        format!(":{}", self.display)
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The cookie file, for `XAUTHORITY`.
    pub fn xauthority(&self) -> &Path {
        &self.auth
    }

    /// The VNC socket for the preview (Xvnc only).
    pub fn preview_socket(&self) -> Option<&Path> {
        (self.server == Server::Xvnc).then_some(self.rfb.as_path())
    }

    /// The environment for a program that runs on this screen. Wayland's
    /// variables are cleared so a toolkit can't pick the user's session.
    pub fn env(&self) -> Vec<(&'static str, Option<String>)> {
        screen_env(self.display, &self.auth)
    }

    /// An X connection to this screen, with its cookie.
    pub fn connect(&self) -> Result<(RustConnection, usize), String> {
        let sock = Path::new(SOCKET_DIR).join(format!("X{}", self.display));
        let stream = UnixStream::connect(&sock).map_err(|e| format!("Bot Desktop: {e}"))?;
        let (stream, _) =
            DefaultStream::from_unix_stream(stream).map_err(|e| format!("Bot Desktop: {e}"))?;
        let conn = RustConnection::connect_to_stream_with_auth_info(
            stream,
            0,
            COOKIE_NAME.to_vec(),
            self.cookie.clone(),
        )
        .map_err(|e| format!("Bot Desktop: {e}"))?;
        Ok((conn, 0))
    }

    /// Starts `program` (a name on PATH, no arguments) on this screen.
    pub fn launch(&self, program: &str) -> Result<(), String> {
        if program.is_empty()
            || program.contains(['/', '\\'])
            || program.contains(char::is_whitespace)
        {
            return Err(format!("\"{program}\" isn't a program name"));
        }
        let path = crate::resolve_bin(program).ok_or_else(|| {
            format!("{program} isn't installed, so it can't open on the Bot Desktop")
        })?;
        let mut cmd = nyx_core::proc_util::command(path);
        for (key, value) in self.env() {
            match value {
                Some(v) => cmd.env(key, v),
                None => cmd.env_remove(key),
            };
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("{program}: {e}"))
    }

    /// The desktop backend, driving this screen instead of the user's.
    pub fn backend(&self) -> Result<Box<dyn DesktopBackend + Send>, String> {
        let (conn, screen) = self.connect()?;
        Ok(Box::new(crate::x11::X11Backend::over(conn, screen)))
    }
}

impl Drop for BotDesktop {
    fn drop(&mut self) {
        self.stop();
    }
}

fn random_bytes(n: usize) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("Bot Desktop random bytes: {e}"))?;
    Ok(bytes)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| format!("Bot Desktop cookie file: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_listens_only_locally_and_only_for_the_cookie() {
        let auth = Path::new("/home/user/.config/GrokHub/bot-desktop-90.xauth");
        let rfb = Path::new("/home/user/.config/GrokHub/bot-desktop-90.rfb.sock");
        assert_eq!(
            server_args(Server::Xvfb, 90, auth, (1280, 800), rfb),
            [
                ":90",
                "-auth",
                "/home/user/.config/GrokHub/bot-desktop-90.xauth",
                "-nolisten",
                "tcp",
                "-noreset",
                "-screen",
                "0",
                "1280x800x24",
            ]
        );
        assert_eq!(
            server_args(Server::Xvnc, 91, auth, (1280, 800), rfb)[6..],
            [
                "-geometry",
                "1280x800",
                "-depth",
                "24",
                "-rfbport",
                "-1",
                "-rfbunixpath",
                "/home/user/.config/GrokHub/bot-desktop-90.rfb.sock",
                "-rfbunixmode",
                "0600",
                "-SecurityTypes",
                "None",
            ]
        );
    }

    #[test]
    fn the_cookie_entry_is_the_xauthority_format() {
        let entry = xauth_entry(90, &[0xab; 16]);
        let mut want = vec![0xff, 0xff, 0, 0, 0, 2, b'9', b'0', 0, 18];
        want.extend_from_slice(b"MIT-MAGIC-COOKIE-1");
        want.extend_from_slice(&[0, 16]);
        want.extend_from_slice(&[0xab; 16]);
        assert_eq!(entry, want);
    }

    #[test]
    fn another_process_finds_the_shared_screen_only_while_it_is_there() {
        let dir = std::env::temp_dir().join(format!("grokhub-botdesk-cur-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sock")).unwrap();
        let sockets = dir.join("sock");
        assert_eq!(current_env_in(&dir, &sockets), None, "no file");
        std::fs::write(dir.join(CURRENT), "93\n").unwrap();
        assert_eq!(current_env_in(&dir, &sockets), None, "no socket or cookie");
        std::fs::write(sockets.join("X93"), "").unwrap();
        assert_eq!(current_env_in(&dir, &sockets), None, "no cookie");
        let auth = dir.join("bot-desktop-93.xauth");
        std::fs::write(&auth, "c").unwrap();
        assert_eq!(
            current_env_in(&dir, &sockets),
            Some(vec![
                ("DISPLAY", Some(":93".to_string())),
                ("XAUTHORITY", Some(auth.display().to_string())),
                ("WAYLAND_DISPLAY", None),
                ("XDG_SESSION_TYPE", Some("x11".to_string())),
            ])
        );
        // A display Bot Desktop never uses (the user's own :0) is never named.
        std::fs::write(dir.join(CURRENT), "0").unwrap();
        std::fs::write(sockets.join("X0"), "").unwrap();
        std::fs::write(dir.join("bot-desktop-0.xauth"), "c").unwrap();
        assert_eq!(current_env_in(&dir, &sockets), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A real Xvfb as the shared screen: its folder names it while it runs,
    /// and stopping it takes the name away.
    #[test]
    fn the_shared_screen_names_itself_for_other_processes() {
        if crate::resolve_bin("Xvfb").is_none() {
            eprintln!("skipped: no Xvfb");
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("grokhub-botdesk-shared-{}", std::process::id()));
        let desk = start_shared(&dir).expect("starts");
        let env = current_env(&dir).expect("named while it runs");
        assert_eq!(env[0], ("DISPLAY", Some(desk.display_name())));
        assert_eq!(
            env[1],
            ("XAUTHORITY", Some(desk.xauthority().display().to_string()))
        );
        drop(desk);
        assert!(stop_shared());
        assert!(!dir.join(CURRENT).exists());
        assert_eq!(current_env(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_display_number_in_use_is_skipped() {
        let dir = std::env::temp_dir().join(format!("grokhub-botdesk-free-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sock")).unwrap();
        std::fs::write(dir.join("sock/X90"), "").unwrap();
        std::fs::write(dir.join(".X91-lock"), "").unwrap();
        assert_eq!(free_display(&dir.join("sock"), &dir, 90..=99), Some(92));
        assert_eq!(free_display(&dir.join("sock"), &dir, 90..=91), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Starts a real Xvfb (skipped where none is installed, as on Windows
    /// runners): the backend moves the bot screen's pointer and reads its
    /// pixels, and a client without the cookie is turned away.
    #[test]
    fn the_backend_drives_the_bot_screen_and_strangers_are_refused() {
        if crate::resolve_bin("Xvfb").is_none() {
            eprintln!("skipped: no Xvfb");
            return;
        }
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        let dir = std::env::temp_dir().join(format!("grokhub-botdesk-run-{}", std::process::id()));
        let desk = BotDesktop::start_with(Server::Xvfb, &dir, (640, 480)).expect("starts");
        assert_eq!(desk.preview_socket(), None);
        let mode = std::fs::metadata(desk.xauthority()).unwrap().permissions();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
            0o600
        );

        let mut backend = desk.backend().expect("backend");
        let monitors = backend.list_monitors().expect("monitors");
        assert_eq!(
            monitors
                .iter()
                .map(|m| (m.width, m.height))
                .collect::<Vec<_>>(),
            [(640, 480)]
        );
        backend.move_abs(123, 45).expect("move");
        let (conn, screen) = desk.connect().unwrap();
        let root = conn.setup().roots[screen].root;
        let at = conn.query_pointer(root).unwrap().reply().unwrap();
        assert_eq!((at.root_x, at.root_y), (123, 45));
        let shot = backend.screenshot("all").expect("shot");
        assert_eq!((shot.geom.physical_w, shot.geom.physical_h), (640, 480));
        assert!(!shot.bytes.is_empty());

        // No cookie, no connection.
        let sock = Path::new(SOCKET_DIR).join(format!("X{}", &desk.display_name()[1..]));
        let (stream, _) =
            DefaultStream::from_unix_stream(UnixStream::connect(&sock).unwrap()).unwrap();
        assert!(RustConnection::connect_to_stream(stream, 0).is_err());

        let auth = desk.xauthority().to_path_buf();
        let lock = lock_file(desk.display);
        assert!(lock.exists());
        drop(desk);
        assert!(!auth.exists());
        // A killed server leaves its lock and socket; stop removes them, or
        // every start would use up one more display number.
        assert!(!lock.exists());
        assert!(!sock.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two screens started at the same moment (two processes, or two tests
    /// side by side) both start, each on its own display number.
    #[test]
    fn two_screens_started_at_once_each_get_a_display() {
        if crate::resolve_bin("Xvfb").is_none() {
            eprintln!("skipped: no Xvfb");
            return;
        }
        let gate = Arc::new(std::sync::Barrier::new(2));
        let starts: Vec<_> = (0..2)
            .map(|i| {
                let gate = Arc::clone(&gate);
                std::thread::spawn(move || {
                    let dir = std::env::temp_dir()
                        .join(format!("grokhub-botdesk-twin-{}-{i}", std::process::id()));
                    gate.wait();
                    BotDesktop::start_with(Server::Xvfb, &dir, (320, 240)).map(|d| (d, dir))
                })
            })
            .collect();
        let desks: Vec<_> = starts
            .into_iter()
            .map(|t| t.join().unwrap().expect("starts"))
            .collect();
        assert_ne!(desks[0].0.display_name(), desks[1].0.display_name());
        assert!(desks.iter().all(|(d, _)| d.running()));
        for (desk, dir) in desks {
            drop(desk);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// The native desktop tools, pointed at a real Xvfb Bot Desktop: a
    /// screenshot and a move land there, apps open only by name, and the
    /// window tools say they don't reach it.
    #[test]
    fn the_desktop_tools_run_on_the_bot_desktop() {
        if crate::resolve_bin("Xvfb").is_none() {
            eprintln!("skipped: no Xvfb");
            return;
        }
        use nyx_agent::DesktopOps;
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        let dir =
            std::env::temp_dir().join(format!("grokhub-botdesk-tools-{}", std::process::id()));
        let desk = std::sync::Arc::new(
            BotDesktop::start_with(Server::Xvfb, &dir, (800, 600)).expect("starts"),
        );
        let tools = crate::NativeDesktop::on_bot_desktop(desk.clone());
        let shot = tools.call("screenshot", &serde_json::json!({}));
        assert!(!shot.failed, "{}", shot.text);
        assert!(shot.image_data_url.is_some());
        let moved = tools.call("move", &serde_json::json!({"x": 200, "y": 150}));
        assert!(!moved.failed, "{}", moved.text);
        let (conn, screen) = desk.connect().unwrap();
        let root = conn.setup().roots[screen].root;
        let at = conn.query_pointer(root).unwrap().reply().unwrap();
        assert_eq!((at.root_x, at.root_y), (200, 150));

        let windows = tools.call("focus_window", &serde_json::json!({"title": "Files"}));
        assert!(windows.failed);
        assert!(
            windows
                .text
                .contains("The Bot Desktop has no window list yet"),
            "{}",
            windows.text
        );
        let open = tools.call(
            "open_app",
            &serde_json::json!({"app": "grokhub-no-such-app"}),
        );
        assert!(open.failed);
        assert!(
            open.text.contains(
                "grokhub-no-such-app isn't installed, so it can't open on the Bot Desktop"
            ),
            "{}",
            open.text
        );
        assert_eq!(desk.launch("true"), Ok(()));
        assert_eq!(
            desk.launch("sh -c id"),
            Err("\"sh -c id\" isn't a program name".to_string())
        );
        drop(tools);
        drop(desk);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The app's tools follow the shared Bot Desktop: on, a move lands on
    /// that screen; stopped, the server and its cookie are gone and the next
    /// call goes back to the user's screen.
    #[test]
    fn the_app_tools_follow_the_shared_bot_desktop_on_and_off() {
        if Server::installed().is_none() {
            eprintln!("skipped: no Xvnc or Xvfb");
            return;
        }
        use nyx_agent::DesktopOps;
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        let dir =
            std::env::temp_dir().join(format!("grokhub-botdesk-shared-{}", std::process::id()));
        let app = crate::AppDesktop::new();
        assert!(shared().is_none());
        assert!(!stop_shared());

        let desk = start_shared(&dir).expect("starts");
        assert_eq!(desk.size(), SHARED_SIZE);
        assert!(Arc::ptr_eq(&desk, &start_shared(&dir).unwrap()));
        let moved = app.call("move", &serde_json::json!({"x": 300, "y": 200}));
        assert!(!moved.failed, "{}", moved.text);
        let (conn, screen) = desk.connect().unwrap();
        let root = conn.setup().roots[screen].root;
        let at = conn.query_pointer(root).unwrap().reply().unwrap();
        assert_eq!((at.root_x, at.root_y), (300, 200));
        drop(conn);
        let on_bot = app.call("focus_window", &serde_json::json!({"title": "Files"}));
        assert!(on_bot.failed);
        assert_eq!(on_bot.text, crate::BOT_NO_WINDOWS);

        let auth = desk.xauthority().to_path_buf();
        assert!(stop_shared());
        assert!(!desk.running());
        assert!(!auth.exists());
        assert!(shared().is_none());
        assert!(desk.connect().is_err());
        let after = app.call("focus_window", &serde_json::json!({"title": "Files"}));
        assert_ne!(after.text, crate::BOT_NO_WINDOWS);
        drop(desk);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pointer(desk: &BotDesktop) -> (i16, i16) {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        let (conn, screen) = desk.connect().unwrap();
        let root = conn.setup().roots[screen].root;
        let at = conn.query_pointer(root).unwrap().reply().unwrap();
        (at.root_x, at.root_y)
    }

    fn kill_server(desk: &BotDesktop) {
        let mut child = desk.child();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_dead_shared_screen_restarts_and_never_hands_input_to_the_user() {
        if crate::resolve_bin("Xvfb").is_none() {
            eprintln!("skipped: no Xvfb");
            return;
        }
        use nyx_agent::DesktopOps;
        let root = crate::test_root("botdesk-dead");
        let dir = root.join("shared");
        let user = BotDesktop::start_with(Server::Xvfb, &root.join("user"), (800, 600)).unwrap();
        user.backend().unwrap().move_abs(10, 20).unwrap();
        let app = crate::AppDesktop::with_user(user.backend().unwrap());
        let to = |x: i32, y: i32| app.call("move", &serde_json::json!({"x": x, "y": y}));

        let first = start_shared(&dir).expect("starts");
        assert!(!to(100, 100).failed);
        kill_server(&first);

        let moved = to(300, 200);
        assert_eq!(pointer(&user), (10, 20), "input reached the user's screen");
        assert!(!moved.failed, "{}", moved.text);
        let second = shared().expect("restarted");
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(pointer(&second), (300, 200));
        drop(first);
        assert!(
            current_env(&dir).is_some(),
            "an old handle keeps the new name"
        );

        // The restart fails too: the step fails and the user's screen is left alone.
        kill_server(&second);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "").unwrap();
        let refused = to(400, 300);
        assert!(refused.failed);
        assert!(
            refused.text.contains("Bot Desktop isn't running"),
            "{}",
            refused.text
        );
        assert_eq!(
            app.hint("click", &serde_json::json!({"x": 1, "y": 1})),
            serde_json::json!({"x": 1, "y": 1})
        );
        assert_eq!(pointer(&user), (10, 20));

        assert!(!stop_shared());
        let back = to(50, 60);
        assert!(!back.failed, "{}", back.text);
        assert_eq!(pointer(&user), (50, 60));
        drop(app);
        drop(user);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_screen_wanted_at_launch_is_up_for_the_first_step() {
        if crate::resolve_bin("Xvfb").is_none() {
            eprintln!("skipped: no Xvfb");
            return;
        }
        use nyx_agent::DesktopOps;
        let dir = crate::test_root("botdesk-wanted");
        want_shared(&dir);
        assert!(shared().is_none());
        let app = crate::AppDesktop::new();
        let moved = app.call("move", &serde_json::json!({"x": 120, "y": 80}));
        let desk = shared().expect("started for the first step");
        assert!(!moved.failed, "{}", moved.text);
        assert_eq!(pointer(&desk), (120, 80));
        assert!(stop_shared());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
