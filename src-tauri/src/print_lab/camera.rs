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

pub(super) fn decode_jpeg(jpeg: &str) -> Result<(Vec<u8>, u32, u32), String> {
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
    Ok((bytes, width, height))
}

pub(super) fn validate(jpeg: &str) -> Result<(usize, u32, u32), String> {
    let (bytes, width, height) = decode_jpeg(jpeg)?;
    Ok((bytes.len(), width, height))
}

/// A printer's name as a safe file-name stem: letters, digits, spaces and
/// dashes, capped at 48 characters, falling back to `"camera"`.
pub(super) fn snapshot_file_stem(printer: &str) -> String {
    let mut stem = String::new();
    for c in printer.chars() {
        let c = if c.is_alphanumeric() || c == '-' {
            c
        } else {
            ' '
        };
        if c == ' ' && (stem.is_empty() || stem.ends_with(' ')) {
            continue;
        }
        stem.push(c);
        if stem.chars().count() >= 48 {
            break;
        }
    }
    let stem = stem.trim_end();
    if stem.is_empty() {
        "camera".into()
    } else {
        stem.to_string()
    }
}

/// Snapshot JPEG file name stamped with the local date and time:
/// `K2 Plus-20261229-141530.jpg`.
pub(super) fn snapshot_file_name(printer: &str, now_ms: u64, offset_min: i32) -> String {
    let stem = snapshot_file_stem(printer);
    let local = (now_ms as i64 + i64::from(offset_min) * 60_000).max(0) as u64;
    // "2026-12-29T14:15:30Z"
    let at = nyx_core::oauth::unix_ms_to_rfc3339(local);
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    let day = digits(at.get(..10).unwrap_or(""));
    let time = digits(at.get(11..19).unwrap_or(""));
    format!("{stem}-{day}-{time}.jpg")
}

/// Validate and save a snapshot JPEG into the Print Lab folder without
/// overwriting any earlier file.
pub(super) fn save_file(
    config_dir: &Path,
    name: &str,
    jpeg: &str,
    now_ms: u64,
    offset_min: i32,
) -> Result<PathBuf, String> {
    let (bytes, _, _) = decode_jpeg(jpeg)?;
    let dir = super::models_folder(config_dir)?;
    let file_name = snapshot_file_name(name, now_ms, offset_min);
    nyx_core::user_files::write_new_file(&dir, &file_name, &bytes).map_err(|e| {
        format!(
            "Couldn't save the snapshot: {}.",
            nyx_core::user_files::plain_io_error(&e)
        )
    })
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

/// Save a captured camera frame as a JPEG inside the Print Lab folder and
/// return a reveal token so the UI can offer "Show in folder".
#[tauri::command]
pub(crate) async fn print_lab_camera_save_snapshot(
    state: State<'_, ShellState>,
    name: String,
    jpeg: String,
    clock: Option<crate::automations::Clock>,
) -> Result<crate::export::Saved, String> {
    require_print_lab()?;
    crate::capabilities::needs(cfg!(desktop), "Saving a camera snapshot")?;
    let dir = state.config_dir.clone();
    let now = nyx_core::now_ms();
    let offset = clock
        .map(|c| c.at(now).utc_offset_min())
        .unwrap_or_else(|| chrono::Local::now().offset().local_minus_utc() / 60);
    let path =
        tauri::async_runtime::spawn_blocking(move || save_file(&dir, &name, &jpeg, now, offset))
            .await
            .map_err(|e| e.to_string())??;
    Ok(crate::export::saved(&state.saves, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("grokhub-camera-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tiny_jpeg_b64() -> (Vec<u8>, String) {
        let img = image::RgbImage::from_pixel(2, 2, image::Rgb([180, 90, 40]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Jpeg).unwrap();
        let bytes = buf.into_inner();
        let b64 = STANDARD.encode(&bytes);
        (bytes, b64)
    }

    #[test]
    fn snapshot_file_name_sanitizes_applies_offset_and_falls_back() {
        // 2026-11-06 20:15:30 UTC; six hours behind is 14:15:30 local.
        let at = 1_793_996_130_000;
        assert_eq!(
            snapshot_file_name("K2 Plus: Lab/1?", at, -360),
            "K2 Plus Lab 1-20261106-141530.jpg"
        );
        assert_eq!(snapshot_file_name("", at, 0), "camera-20261106-201530.jpg");
        assert_eq!(
            snapshot_file_name(".../\\???", at, 0),
            "camera-20261106-201530.jpg"
        );
        let long = "a".repeat(80);
        assert_eq!(snapshot_file_stem(&long).len(), 48);
    }

    #[test]
    fn save_file_writes_jpeg_avoids_overwrite_and_hides_from_model_list() {
        let cfg = temp_dir("save");
        let (bytes, b64) = tiny_jpeg_b64();
        let at = 1_793_996_130_000;

        let first = save_file(&cfg, "K2 Plus", &b64, at, 0).unwrap();
        assert_eq!(
            first.parent().unwrap(),
            cfg.join(crate::print_lab::MODELS_DIR)
        );
        assert_eq!(
            first.file_name().unwrap().to_str().unwrap(),
            "K2 Plus-20261106-201530.jpg"
        );
        assert_eq!(std::fs::read(&first).unwrap(), bytes);

        let second = save_file(&cfg, "K2 Plus", &b64, at, 0).unwrap();
        assert_eq!(
            second.file_name().unwrap().to_str().unwrap(),
            "K2 Plus-20261106-201530-2.jpg"
        );
        assert_eq!(std::fs::read(&second).unwrap(), bytes);
        assert!(first.exists());

        let saves = crate::export::Saves::default();
        let card = crate::export::saved(&saves, first.clone());
        assert_eq!(saves.path(&card.token), Ok(first.clone()));
        assert_eq!(card.folder, crate::print_lab::MODELS_DIR);

        assert!(crate::print_lab::list_models(&cfg).unwrap().is_empty());

        let bad_cfg = temp_dir("save-invalid");
        assert!(save_file(&bad_cfg, "K2 Plus", &STANDARD.encode(b"not-a-jpeg"), at, 0).is_err());
        assert!(!bad_cfg.join(crate::print_lab::MODELS_DIR).exists());

        let _ = std::fs::remove_dir_all(&cfg);
        let _ = std::fs::remove_dir_all(&bad_cfg);
    }
}
