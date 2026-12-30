//! The window a turn would get if this computer started its model for it.
//!
//! A cold machine is judged by the launch it would make, not by the small
//! default an engine reports before anything is loaded, so the same chat goes
//! the same way whether the model is loaded or not.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Planning reads free memory and the model's header; within this long the
/// answer stands for the next call too.
const KEEP: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Window {
    Tokens(u64),
    /// The hardware or the model file isn't read yet.
    Unknown,
    /// The model can't fit this computer's memory.
    TooBig,
}

impl Window {
    pub(super) fn tokens(self) -> Option<u64> {
        match self {
            Self::Tokens(n) => Some(n),
            Self::Unknown | Self::TooBig => None,
        }
    }
}

type Kept = (PathBuf, Option<String>, Instant, Window);
static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

/// The planned window of the installed model `id`, or of the Settings pick
/// when `id` is `None` or names no file here. It starts nothing.
pub(super) fn window(config_dir: &Path, id: Option<&str>) -> Window {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((dir, for_id, at, window)) = kept.as_ref()
        && dir == config_dir
        && for_id.as_deref() == id
        && at.elapsed() < KEEP
    {
        return *window;
    }
    let window = plan(config_dir, id);
    *kept = Some((
        config_dir.to_path_buf(),
        id.map(str::to_string),
        Instant::now(),
        window,
    ));
    window
}

/// The file a launch would load. One pinned in Settings or by the environment
/// always runs, whatever the router picked.
pub(super) fn file_to_start(forced: bool, home: PathBuf, picked: Option<PathBuf>) -> PathBuf {
    match picked {
        Some(path) if !forced => path,
        _ => home,
    }
}

fn plan(config_dir: &Path, id: Option<&str>) -> Window {
    let Some(paths) = super::local_sidecar::resolve_paths(config_dir) else {
        return Window::Unknown;
    };
    let picked = id.and_then(|id| {
        super::local_sidecar::on_disk(config_dir)
            .into_iter()
            .find(|(m, _)| m.id == id)
            .map(|(_, path)| path)
    });
    let forced = super::local_sidecar::home_forced(config_dir);
    let model = file_to_start(forced, paths.model, picked);
    match super::local_autoconfig::planned_window(&paths.binary, &model) {
        None => Window::Unknown,
        Some(None) => Window::TooBig,
        Some(Some(tokens)) => Window::Tokens(tokens),
    }
}
