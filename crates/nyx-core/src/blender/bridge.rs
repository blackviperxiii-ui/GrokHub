//! The live bridge: the add-on in `addons/blender/nyx_agent_bridge/`, and the
//! app's end of its loopback socket.
//!
//! The add-on listens only after the person presses Start in Blender. It then
//! writes a session file beside Blender's own settings, with the port and a
//! new secret in it. Finding that file is how the app finds the bridge.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;
use serde_json::{json, Value};

use super::headless::{Failure, JobDir};
use super::{Blender, Support};
use crate::paths::plain_path;
use crate::proc_util::{capture_cancellable, command, CaptureOutcome};

macro_rules! addon_file {
    ($name:literal) => {
        (
            $name,
            include_str!(concat!(
                "../../../../addons/blender/nyx_agent_bridge/",
                $name
            )),
        )
    };
}

/// The add-on's files. Its tests stay in the repo.
pub const ADDON: [(&str, &str); 6] = [
    addon_file!("blender_manifest.toml"),
    addon_file!("__init__.py"),
    addon_file!("live.py"),
    addon_file!("scene.py"),
    addon_file!("server.py"),
    addon_file!("status.py"),
];
const SESSION_FILE: &str = "nyx_agent_bridge_session.json";
/// What the add-on last wrote about itself (`status.py`).
const STATUS_FILE: &str = "nyx_agent_bridge_status.json";

const INSTALL_WAIT: Duration = Duration::from_secs(120);
const CONNECT_WAIT: Duration = Duration::from_millis(500);
const HELLO_WAIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(100);
const MAX_ANSWER: usize = 4 * 1024 * 1024;

// --- Installing ---

/// The add-on as the zip Blender installs.
pub fn package() -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in ADDON {
        zip.start_file(name, options).map_err(|e| e.to_string())?;
        zip.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    let done = zip.finish().map_err(|e| e.to_string())?;
    Ok(done.into_inner())
}

/// No `--factory-startup` here: it would keep Blender from saving that the
/// add-on is on.
pub fn install_arguments(zip: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--command", "extension", "install-file"]
        .map(OsString::from)
        .to_vec();
    args.push(plain_path(zip).into());
    args.extend(["--repo", "user_default", "--enable"].map(OsString::from));
    args
}

/// Put the add-on in the person's Blender and turn it on. The bridge itself
/// stays off until they start it there.
pub fn install(
    config_dir: &Path,
    blender: &Blender,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), Failure> {
    if blender.version.support() == Support::TooOld {
        return Err(Failure::TooOld(blender.version.to_string()));
    }
    let job = JobDir::new(config_dir)?;
    let zip = job.path().join("nyx_agent_bridge.zip");
    package()
        .and_then(|bytes| std::fs::write(&zip, bytes).map_err(|e| e.to_string()))
        .map_err(|e| Failure::NotStarted(format!("couldn't pack the add-on: {e}")))?;
    let mut cmd = command(plain_path(&blender.program));
    cmd.args(install_arguments(&zip));
    match capture_cancellable(&mut cmd, INSTALL_WAIT, 1024 * 1024, cancelled) {
        CaptureOutcome::Completed(ended) if ended.success => Ok(()),
        CaptureOutcome::Completed(ended) => Err(Failure::Failed {
            code: ended.code,
            detail: super::headless::last_words(&ended),
        }),
        CaptureOutcome::Cancelled => Err(Failure::Cancelled),
        CaptureOutcome::TimedOut => Err(Failure::TimedOut(INSTALL_WAIT)),
        CaptureOutcome::SpawnFailed(why) => Err(Failure::NotStarted(why)),
    }
}

// --- Finding ---

/// Where each Blender version keeps its settings: `<folder>/5.2/config`.
pub fn settings_dirs(blender: Option<&Blender>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(base) = dirs::config_dir() {
        roots.push(if cfg!(windows) {
            base.join("Blender Foundation").join("Blender")
        } else if cfg!(target_os = "macos") {
            base.join("Blender")
        } else {
            base.join("blender")
        });
    }
    if let Some(home) = crate::user_home() {
        roots.push(home.join(".var/app/org.blender.Blender/config/blender"));
    }
    let mut found: Vec<PathBuf> = roots.iter().flat_map(|root| versions_in(root)).collect();
    // A portable copy keeps them beside the program.
    let beside = blender.and_then(|b| Some(b.program.parent()?.join("portable/config")));
    found.extend(beside.filter(|dir| dir.is_dir()));
    found
}

fn versions_in(root: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("config"))
        .filter(|dir| dir.is_dir())
        .collect()
}

/// Whether the add-on last said that Cleave is installed.
pub fn cleave_installed(dirs: &[PathBuf]) -> bool {
    dirs.iter()
        .filter_map(|dir| std::fs::read(dir.join(STATUS_FILE)).ok())
        .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .any(|status| status["cleaveInstalled"] == true)
}

#[derive(Deserialize)]
struct Session {
    port: u16,
    token: String,
}

/// A bridge that answered.
#[derive(Clone)]
pub struct Live {
    port: u16,
    token: String,
    /// The version of the Blender it runs in.
    pub blender: String,
    /// Whether the person lets it run scripts.
    pub scripts: bool,
}

/// The bridge that is on now, the newest one first. A session file left by a
/// crash is passed over, since nothing answers to it.
pub fn live(dirs: &[PathBuf]) -> Option<Live> {
    let mut sessions: Vec<(SystemTime, Session)> = dirs
        .iter()
        .filter_map(|dir| {
            let path = dir.join(SESSION_FILE);
            let at = path.metadata().and_then(|meta| meta.modified()).ok()?;
            Some((at, serde_json::from_slice(&std::fs::read(path).ok()?).ok()?))
        })
        .collect();
    sessions.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    sessions.into_iter().find_map(|(_, session)| {
        let ask = json!({ "op": "hello" });
        let hello = send(session.port, &session.token, ask, HELLO_WAIT, &|| false).ok()?;
        (hello["ok"] == true).then(|| Live {
            port: session.port,
            token: session.token,
            blender: hello["blender"].as_str().unwrap_or_default().to_string(),
            scripts: hello["scripts"] == true,
        })
    })
}

// --- Asking ---

/// How a script in the open Blender ended.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveRun {
    pub exit_code: i32,
    /// Whether Edit > Undo takes it back.
    pub undo: bool,
    pub output: String,
}

impl Live {
    /// The scene the person has open.
    pub fn inspect(&self, wait: Duration, cancelled: &dyn Fn() -> bool) -> Result<Value, String> {
        self.ask(json!({ "op": "inspect" }), wait, cancelled)
    }

    /// Run a script in the scene the person has open. The add-on refuses it
    /// unless the person lets the bridge run scripts.
    pub fn run_script(
        &self,
        script: &str,
        args: &[String],
        wait: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<LiveRun, String> {
        let ask = json!({ "op": "run", "script": script, "args": args });
        let answer = self.ask(ask, wait, cancelled)?;
        serde_json::from_value(answer).map_err(|_| UNREADABLE.to_string())
    }

    fn ask(
        &self,
        mut ask: Value,
        wait: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, String> {
        ask["wait"] = json!(wait.as_secs_f64());
        // A little longer than the add-on waits, so its own answer comes first.
        let longest = wait + HELLO_WAIT;
        let answer = send(self.port, &self.token, ask, longest, cancelled)?;
        if answer["ok"] == true {
            return Ok(answer);
        }
        Err(answer["error"].as_str().unwrap_or(UNREADABLE).to_string())
    }
}

const UNREADABLE: &str = "Blender's bridge gave an answer Nyx can't read.";

/// One request, one answer, on this computer only.
fn send(
    port: u16,
    token: &str,
    mut ask: Value,
    wait: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, String> {
    let lost = |e: std::io::Error| format!("The connection to Blender's bridge broke: {e}");
    ask["token"] = json!(token);
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&at, CONNECT_WAIT).map_err(lost)?;
    stream.set_write_timeout(Some(HELLO_WAIT)).map_err(lost)?;
    stream.set_read_timeout(Some(POLL)).map_err(lost)?;
    stream
        .write_all(format!("{ask}\n").as_bytes())
        .map_err(lost)?;
    let until = Instant::now() + wait;
    let mut answer = Vec::new();
    let mut chunk = [0; 16 * 1024];
    while !answer.contains(&b'\n') {
        if cancelled() {
            return Err("Stopped waiting. A script that already began in Blender runs on.".into());
        }
        if Instant::now() >= until {
            return Err("Blender's bridge didn't answer in time.".into());
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err("Blender's bridge closed the connection.".into()),
            Ok(n) => answer.extend_from_slice(&chunk[..n]),
            Err(e) if is_wait(&e) => {}
            Err(e) => return Err(lost(e)),
        }
        if answer.len() > MAX_ANSWER {
            return Err(UNREADABLE.into());
        }
    }
    serde_json::from_slice(&answer).map_err(|_| UNREADABLE.to_string())
}

fn is_wait(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
    matches!(e.kind(), Interrupted | TimedOut | WouldBlock)
}
