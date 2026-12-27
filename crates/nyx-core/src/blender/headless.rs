//! Run Blender with no window: one script, one exit code.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{fresh_id, home, Blender, Support};
use crate::local_profile::{Gpu, GpuVendor};
use crate::paths::plain_path;
use crate::proc_util::{capture_cancellable, command, CaptureOutcome, Captured};

/// What Blender exits with when a script raises. Without `--python-exit-code`
/// it prints the error and exits 0.
pub const PYTHON_ERROR_EXIT: i32 = 97;
const OUTPUT_CAP: u64 = 4 * 1024 * 1024;
/// A job folder this old was left by a crash.
const STALE_JOB: Duration = Duration::from_secs(24 * 60 * 60);

const SCENE: &str = include_str!("../../../../addons/blender/nyx_agent_bridge/scene.py");
const INSPECT: &str = include_str!("../../../../addons/blender/headless/inspect.py");
const PREVIEW: &str = include_str!("../../../../addons/blender/headless/preview.py");

/// The files Blender opens for `inspect` and `preview`.
pub const MODEL_KINDS: [&str; 7] = ["blend", "stl", "obj", "ply", "glb", "gltf", "fbx"];

pub fn is_model(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| MODEL_KINDS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// What Cycles renders on, as `--cycles-device` spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CyclesDevice {
    Cpu,
    /// AMD.
    Hip,
    /// NVIDIA.
    Optix,
    Cuda,
    /// Apple.
    Metal,
    /// Intel.
    OneApi,
}

impl CyclesDevice {
    pub const ALL: [Self; 6] = [
        Self::Cpu,
        Self::Hip,
        Self::Optix,
        Self::Cuda,
        Self::Metal,
        Self::OneApi,
    ];

    pub fn flag(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Hip => "HIP",
            Self::Optix => "OPTIX",
            Self::Cuda => "CUDA",
            Self::Metal => "METAL",
            Self::OneApi => "ONEAPI",
        }
    }

    pub fn from_flag(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|device| device.flag().eq_ignore_ascii_case(name))
    }

    /// The right one for this computer's graphics cards.
    pub fn for_gpus(gpus: &[Gpu]) -> Self {
        let card = gpus.iter().find(|gpu| gpu.discrete() || gpu.unified);
        match card.map(|gpu| gpu.vendor) {
            Some(GpuVendor::Amd) => Self::Hip,
            Some(GpuVendor::Nvidia) => Self::Optix,
            Some(GpuVendor::Apple) => Self::Metal,
            Some(GpuVendor::Intel) => Self::OneApi,
            Some(GpuVendor::Other) | None => Self::Cpu,
        }
    }
}

/// One command line.
#[derive(Debug, Clone)]
pub struct Launch<'a> {
    pub script: &'a Path,
    /// A `.blend` to open first.
    pub blend: Option<&'a Path>,
    pub cycles: Option<CyclesDevice>,
    /// What the script finds in `sys.argv` after `--`.
    pub args: Vec<OsString>,
}

/// Blender reads its arguments in order, so the order here matters: the exit
/// code only counts for scripts named after it, and the file must be open
/// before the script runs.
pub fn arguments(launch: &Launch<'_>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--background",
        // None of the person's add-ons or startup file.
        "--factory-startup",
        "--offline-mode",
        // Scripts and drivers saved in a .blend stay off.
        "--disable-autoexec",
        "--python-exit-code",
    ]
    .map(OsString::from)
    .to_vec();
    args.push(PYTHON_ERROR_EXIT.to_string().into());
    args.extend(launch.blend.map(|file| plain_path(file).into()));
    args.push("--python".into());
    args.push(plain_path(launch.script).into());
    args.push("--".into());
    if let Some(device) = launch.cycles {
        args.push("--cycles-device".into());
        args.push(device.flag().into());
    }
    args.extend(launch.args.iter().cloned());
    args
}

/// Why a run gave no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Older than 4.2.
    TooOld(String),
    Cancelled,
    TimedOut(Duration),
    /// It didn't start, or its job folder couldn't be made.
    NotStarted(String),
    /// It ran and gave no answer. `code` is `None` when it crashed.
    Failed {
        code: Option<i32>,
        detail: String,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooOld(version) => write!(
                f,
                "Blender {version} is too old for this. Nyx needs 4.2 or newer."
            ),
            Self::Cancelled => write!(f, "Blender was stopped."),
            Self::TimedOut(after) => {
                write!(
                    f,
                    "Blender took longer than {} s and was stopped.",
                    after.as_secs()
                )
            }
            Self::NotStarted(why) => write!(f, "Blender didn't start: {why}"),
            Self::Failed {
                code: Some(code),
                detail,
            } => write!(f, "Blender stopped with exit code {code}: {detail}"),
            Self::Failed { code: None, detail } => write!(f, "Blender crashed: {detail}"),
        }
    }
}

impl std::error::Error for Failure {}

/// A folder for one run, gone when the run is over. It is in the config
/// folder because a Flatpak Blender has a `/tmp` of its own.
pub(super) struct JobDir(PathBuf);

impl JobDir {
    pub(super) fn new(config_dir: &Path) -> Result<Self, Failure> {
        let jobs = home(config_dir).join("jobs");
        sweep(&jobs);
        let dir = jobs.join(fresh_id());
        std::fs::create_dir_all(&dir)
            .map_err(|e| Failure::NotStarted(format!("couldn't make {}: {e}", dir.display())))?;
        // Blender starts in another folder, where a relative path means
        // something else.
        std::path::absolute(&dir)
            .map(Self)
            .map_err(|e| Failure::NotStarted(format!("couldn't find {}: {e}", dir.display())))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    pub(super) fn put(&self, name: &str, text: &str) -> Result<PathBuf, Failure> {
        let path = self.0.join(name);
        std::fs::write(&path, text)
            .map_err(|e| Failure::NotStarted(format!("couldn't write {}: {e}", path.display())))?;
        Ok(path)
    }
}

impl Drop for JobDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Take away what crashed runs left behind.
fn sweep(jobs: &Path) {
    for entry in std::fs::read_dir(jobs).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > STALE_JOB));
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn launch(
    blender: &Blender,
    launch: &Launch<'_>,
    cwd: &Path,
    own_settings: Option<&Path>,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Captured, Failure> {
    if blender.version.support() == Support::TooOld {
        return Err(Failure::TooOld(blender.version.to_string()));
    }
    let mut cmd = command(plain_path(&blender.program));
    cmd.args(arguments(launch)).current_dir(plain_path(cwd));
    if let Some(dir) = own_settings {
        cmd.env("BLENDER_USER_RESOURCES", plain_path(dir));
    }
    match capture_cancellable(&mut cmd, timeout, OUTPUT_CAP, cancelled) {
        CaptureOutcome::Completed(captured) => Ok(captured),
        CaptureOutcome::Cancelled => Err(Failure::Cancelled),
        CaptureOutcome::TimedOut => Err(Failure::TimedOut(timeout)),
        CaptureOutcome::SpawnFailed(why) => Err(Failure::NotStarted(why)),
    }
}

/// A script the caller wrote, and how to run it.
#[derive(Debug, Clone, Copy)]
pub struct ScriptRun<'a> {
    pub script: &'a str,
    /// A `.blend` to open first.
    pub blend: Option<&'a Path>,
    pub args: &'a [String],
    /// The folder the script starts in.
    pub cwd: &'a Path,
    pub timeout: Duration,
}

/// Run a script and return how it ended, whatever its exit code.
pub fn run_script(
    config_dir: &Path,
    blender: &Blender,
    run: &ScriptRun<'_>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Captured, Failure> {
    let job = JobDir::new(config_dir)?;
    let script = job.put("script.py", run.script)?;
    let line = Launch {
        script: &script,
        blend: run.blend,
        cycles: None,
        args: run.args.iter().map(OsString::from).collect(),
    };
    launch(blender, &line, run.cwd, None, run.timeout, cancelled)
}

/// One of the app's own scripts. Each reads `ask.json` in its job folder and
/// writes `answer.json` as its last act.
#[derive(Debug, Clone, Copy)]
pub(super) enum Own {
    Inspect,
    Preview(Option<CyclesDevice>),
}

/// Run one of the app's own scripts with nothing of the person's setup: an
/// empty settings folder keeps their startup scripts out too.
pub(super) fn run_own(
    blender: &Blender,
    job: &JobDir,
    own: Own,
    ask: &Value,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, Failure> {
    let (name, text, cycles) = match own {
        Own::Inspect => ("inspect.py", INSPECT, None),
        Own::Preview(cycles) => ("preview.py", PREVIEW, cycles),
    };
    job.put("scene.py", SCENE)?;
    job.put("ask.json", &ask.to_string())?;
    let script = job.put(name, text)?;
    let line = Launch {
        script: &script,
        blend: None,
        cycles,
        args: vec![plain_path(job.path()).into()],
    };
    let settings = job.path().join("settings");
    let ended = launch(
        blender,
        &line,
        job.path(),
        Some(&settings),
        timeout,
        cancelled,
    )?;
    // The answer is written last, so a whole one stands even when Blender
    // then crashes on its way out, as some graphics drivers make it do.
    std::fs::read(job.path().join("answer.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| Failure::Failed {
            code: ended.code,
            detail: last_words(&ended),
        })
}

/// The line that says what went wrong: Python's last error line, else the
/// end of what Blender printed.
pub(super) fn last_words(ended: &Captured) -> String {
    let lines = || {
        ended
            .stderr
            .lines()
            .chain(ended.stdout.lines())
            .map(str::trim)
            .filter(|line| !line.is_empty())
    };
    let raised = lines().rfind(|line| {
        line.split_once(": ").is_some_and(|(kind, _)| {
            kind.ends_with("Error") && kind != "Error" && !kind.contains(' ')
        })
    });
    let line = raised
        .or_else(|| lines().rfind(|line| line.starts_with("Error: ")))
        .or_else(|| lines().next_back())
        .unwrap_or("it printed nothing");
    line.chars().take(400).collect()
}

const INSPECT_WAIT: Duration = Duration::from_secs(120);

/// What is in a model file: its objects, sizes, materials and whether each
/// shape is closed. Saves nothing and runs nothing the file holds.
pub fn inspect(
    config_dir: &Path,
    blender: &Blender,
    file: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, Failure> {
    let job = JobDir::new(config_dir)?;
    let ask = serde_json::json!({ "file": plain_path(file) });
    run_own(blender, &job, Own::Inspect, &ask, INSPECT_WAIT, cancelled)
}
