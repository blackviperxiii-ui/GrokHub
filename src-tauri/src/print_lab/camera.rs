//! K2 Plus chamber camera signaling and the latest snapshot's metadata.

use std::collections::HashMap;
use std::io::Cursor;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use nyx_core::creality::{Fleet, Link, Target};
use serde::Serialize;
use tauri::State;

use super::{now_ms, require_print_lab};
use crate::ShellState;

const JPEG_MAX: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotInfo {
    pub mime_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub captured_at_ms: u64,
}

struct Saved {
    ip: IpAddr,
    info: SnapshotInfo,
}

static SNAPSHOTS: LazyLock<Mutex<HashMap<(PathBuf, String), Saved>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn printer(dir: &Path, name: &str) -> Result<(String, Target, IpAddr), String> {
    let (found, target) = Fleet::load(dir)?
        .known(dir)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .ok_or("That printer isn't in the saved fleet.")?;
    let ip = match &target.link {
        Link::Lan { ip, .. } => *ip,
        Link::Usb { .. } => return Err("The chamber camera needs a network printer.".into()),
    };
    Ok((found, target, ip))
}

pub(super) fn latest(dir: &Path, name: &str, target: &Target) -> Option<SnapshotInfo> {
    let Link::Lan { ip, .. } = &target.link else {
        return None;
    };
    SNAPSHOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(dir.to_path_buf(), name.to_ascii_lowercase()))
        .filter(|saved| saved.ip == *ip)
        .map(|saved| saved.info.clone())
}

pub(super) fn save(dir: &Path, name: &str, jpeg: &str) -> Result<SnapshotInfo, String> {
    let (found, _, ip) = printer(dir, name)?;
    let (bytes, width, height) = validate(jpeg)?;
    let info = SnapshotInfo {
        mime_type: "image/jpeg",
        width,
        height,
        bytes,
        captured_at_ms: now_ms().unwrap_or(0),
    };
    SNAPSHOTS.lock().unwrap_or_else(|e| e.into_inner()).insert(
        (dir.to_path_buf(), found.to_ascii_lowercase()),
        Saved {
            ip,
            info: info.clone(),
        },
    );
    Ok(info)
}

pub(super) fn validate(jpeg: &str) -> Result<(usize, u32, u32), String> {
    let invalid = || "The camera snapshot isn't a valid JPEG.".to_string();
    if jpeg.len() > JPEG_MAX.div_ceil(3) * 4 {
        return Err("The camera snapshot is too large.".into());
    }
    let bytes = STANDARD.decode(jpeg).map_err(|_| invalid())?;
    if bytes.len() > JPEG_MAX {
        return Err("The camera snapshot is too large.".into());
    }
    if !bytes.starts_with(&[0xff, 0xd8, 0xff]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return Err(invalid());
    }
    let (width, height) =
        image::ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Jpeg)
            .into_dimensions()
            .map_err(|_| invalid())?;
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err(invalid());
    }
    Ok((bytes.len(), width, height))
}

#[tauri::command]
pub(crate) async fn print_lab_camera_offer(
    state: State<'_, ShellState>,
    name: String,
    offer: String,
) -> Result<String, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (_, target, _) = printer(&dir, &name)?;
        nyx_core::creality::camera_offer(&target, &offer)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Record a captured frame's metadata for this printer's Print Lab context.
#[tauri::command]
pub(crate) async fn print_lab_camera_snapshot(
    state: State<'_, ShellState>,
    name: String,
    jpeg: String,
) -> Result<SnapshotInfo, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || save(&dir, &name, &jpeg))
        .await
        .map_err(|e| e.to_string())?
}
