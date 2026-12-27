//! Four views of a model, rendered with no window, and where they are kept.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::headless::{run_own, CyclesDevice, Failure, JobDir, Own};
use super::{fresh_id, home, Blender};
use crate::paths::plain_path;

/// The pictures of one preview, in the order `preview.py` makes them.
pub const VIEWS: [&str; 4] = ["front", "right", "top", "iso"];
/// The four views on one picture.
pub const SHEET: &str = "sheet";
const RECORD: &str = "preview.json";
/// Older previews go once there are this many.
const KEEP: usize = 20;
const SAMPLES: u32 = 64;

pub const MIN_SIZE: u32 = 128;
pub const MAX_SIZE: u32 = 2048;
pub const DEFAULT_SIZE: u32 = 640;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// Quick and plain: shows the shape.
    Workbench,
    /// Real light: shows the materials, and takes longer.
    Cycles,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Workbench => "workbench",
            Self::Cycles => "cycles",
        }
    }
}

/// What to render with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    Workbench,
    /// On this device, and on no other.
    Cycles(CyclesDevice),
    /// On this device, or on the CPU when Cycles can't find it.
    CyclesOrCpu(CyclesDevice),
}

/// One preview, as `preview.json` beside its pictures holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub id: String,
    pub source: PathBuf,
    pub engine: Engine,
    /// What Cycles rendered on.
    pub device: Option<String>,
    pub blender: String,
    /// The model's width, depth and height, in its own units.
    pub size: [f64; 3],
    pub objects: u32,
}

impl Preview {
    pub fn dir(&self, config_dir: &Path) -> PathBuf {
        previews(config_dir).join(&self.id)
    }

    /// One picture: a name from [`VIEWS`], or [`SHEET`].
    pub fn picture(&self, config_dir: &Path, name: &str) -> PathBuf {
        self.dir(config_dir).join(format!("{name}.png"))
    }
}

/// The part of the answer `preview.py` writes that the app keeps.
#[derive(Deserialize)]
struct Answer {
    blender: String,
    size: [f64; 3],
    objects: u32,
}

fn previews(config_dir: &Path) -> PathBuf {
    home(config_dir).join("previews")
}

#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    pub file: &'a Path,
    pub renderer: Renderer,
    /// The width and height of each view.
    pub size: u32,
    pub timeout: Duration,
}

pub fn render(
    config_dir: &Path,
    blender: &Blender,
    ask: &Ask<'_>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Preview, Failure> {
    let once = |device| render_on(config_dir, blender, ask, device, cancelled);
    match ask.renderer {
        Renderer::Workbench => once(None),
        Renderer::Cycles(device) => once(Some(device)),
        Renderer::CyclesOrCpu(device) => match once(Some(device)) {
            // Cycles' own words when the device `--cycles-device` names isn't here.
            Err(Failure::Failed { detail, .. })
                if device != CyclesDevice::Cpu && detail.contains("no Cycles device") =>
            {
                once(Some(CyclesDevice::Cpu))
            }
            other => other,
        },
    }
}

fn render_on(
    config_dir: &Path,
    blender: &Blender,
    ask: &Ask<'_>,
    device: Option<CyclesDevice>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Preview, Failure> {
    let engine = match device {
        Some(_) => Engine::Cycles,
        None => Engine::Workbench,
    };
    let job = JobDir::new(config_dir)?;
    let request = json!({
        "file": plain_path(ask.file),
        "engine": engine,
        "size": ask.size.clamp(MIN_SIZE, MAX_SIZE),
        "samples": SAMPLES,
    });
    let answer = run_own(
        blender,
        &job,
        Own::Preview(device),
        &request,
        ask.timeout,
        cancelled,
    )?;
    let kept = |e: std::io::Error| Failure::NotStarted(format!("couldn't keep the preview: {e}"));
    let answer: Answer = serde_json::from_value(answer).map_err(|e| kept(e.into()))?;
    let preview = Preview {
        id: fresh_id(),
        source: plain_path(ask.file),
        engine,
        device: device.map(|d| d.flag().to_string()),
        blender: answer.blender,
        size: answer.size,
        objects: answer.objects,
    };
    let dir = preview.dir(config_dir);
    std::fs::create_dir_all(&dir).map_err(kept)?;
    for name in VIEWS.into_iter().chain([SHEET]) {
        let file = format!("{name}.png");
        std::fs::rename(job.path().join(&file), dir.join(&file)).map_err(kept)?;
    }
    // Last, so a folder with a record has all its pictures.
    let record = serde_json::to_vec_pretty(&preview).map_err(|e| kept(e.into()))?;
    std::fs::write(dir.join(RECORD), record).map_err(kept)?;
    for old in folders(config_dir).into_iter().skip(KEEP) {
        let _ = std::fs::remove_dir_all(old);
    }
    Ok(preview)
}

/// The preview folders, newest first.
fn folders(config_dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(previews(config_dir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found.reverse();
    found
}

/// The previews kept, newest first.
pub fn recent(config_dir: &Path) -> Vec<Preview> {
    folders(config_dir)
        .into_iter()
        .filter_map(|dir| {
            let bytes = std::fs::read(dir.join(RECORD)).ok()?;
            let preview: Preview = serde_json::from_slice(&bytes).ok()?;
            // The record names its own folder, so it can't point at another.
            (dir.file_name()? == preview.id.as_str()).then_some(preview)
        })
        .collect()
}
