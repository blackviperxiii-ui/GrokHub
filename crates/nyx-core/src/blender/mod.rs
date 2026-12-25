//! Blender, always as a separate program: find it, run it with no window, and
//! talk to one the person has open.
//!
//! - [`detect`] finds the installed copies and picks one.
//! - [`headless`] runs a script, or one of Nyx's own two (`inspect`,
//!   `preview`), and hands back the exit code or the answer.
//! - [`preview`] renders four views of a model and keeps the pictures.
//! - [`bridge`] packs the add-on in `addons/blender/`, installs it, and asks
//!   an open Blender that runs it.
//! - [`view`] is what the app's Fleet and Print Lab pages read.
//!
//! Blender is GPL, and so are the Python files here that import `bpy`. The app
//! carries those as text and gives them to Blender to run; nothing of Blender
//! is linked in.

pub mod bridge;
pub mod detect;
pub mod headless;
pub mod preview;
pub mod view;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

pub use detect::{find, Blender, Support, Version};
pub use headless::{CyclesDevice, Failure};

/// Everything Nyx keeps for Blender, under the config folder.
fn home(config_dir: &Path) -> PathBuf {
    config_dir.join("blender")
}

/// A folder name no other call uses, that sorts by time.
fn fresh_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{:013}-{}-{n}", crate::now_ms(), std::process::id())
}
