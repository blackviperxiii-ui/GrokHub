//! Cross-platform clipboard image helper.
//!
//! Decodes a JPEG or PNG data URL, re-encodes it as PNG, and places it on the
//! system clipboard using native OS tools on Windows, macOS, and Linux when the
//! webview's async clipboard API is unavailable or refuses image writes.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(windows, target_os = "macos", unix))]
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

const IMAGE_MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIMENSION: u32 = 8192;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Decode a `data:image/jpeg;base64,...` or `data:image/png;base64,...` URL and
/// re-encode the picture as PNG bytes suitable for system clipboards.
pub(crate) fn decode_image_to_png(data_url: &str) -> Result<Vec<u8>, String> {
    let (encoded, format) = if let Some(rest) = data_url.strip_prefix("data:image/jpeg;base64,") {
        (rest, image::ImageFormat::Jpeg)
    } else if let Some(rest) = data_url.strip_prefix("data:image/png;base64,") {
        (rest, image::ImageFormat::Png)
    } else {
        return Err("Only JPEG and PNG pictures can be copied.".into());
    };
    if encoded.len() > IMAGE_MAX_BYTES.div_ceil(3) * 4 {
        return Err("That picture is too large to copy.".into());
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| "That picture couldn't be decoded.".to_string())?;
    if bytes.len() > IMAGE_MAX_BYTES {
        return Err("That picture is too large to copy.".into());
    }
    let img = image::load_from_memory_with_format(&bytes, format)
        .map_err(|_| "That picture isn't valid image data.".to_string())?;
    if img.width() == 0
        || img.height() == 0
        || img.width() > MAX_DIMENSION
        || img.height() > MAX_DIMENSION
    {
        return Err("That picture's dimensions aren't supported.".into());
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| "Couldn't encode the picture for the clipboard.".to_string())?;
    Ok(out.into_inner())
}

struct TempImageFile(PathBuf);

impl TempImageFile {
    fn create(png: &[u8]) -> Result<Self, String> {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "nyx-clipboard-{}-{}-{seq}.png",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::write(&path, png)
            .map_err(|e| format!("Couldn't prepare the picture to copy: {e}"))?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempImageFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
pub(crate) fn linux_clipboard_tools(
    wayland: bool,
) -> &'static [(&'static str, &'static [&'static str])] {
    const WL: (&str, &[&str]) = ("wl-copy", &["--type", "image/png"]);
    const XCLIP: (&str, &[&str]) = (
        "xclip",
        &["-selection", "clipboard", "-t", "image/png", "-i"],
    );
    static WAYLAND_ORDER: [(&str, &[&str]); 2] = [WL, XCLIP];
    static X11_ORDER: [(&str, &[&str]); 2] = [XCLIP, WL];
    if wayland {
        &WAYLAND_ORDER
    } else {
        &X11_ORDER
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn wait_child_within(child: &mut std::process::Child, timeout: Duration) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("clipboard tool exited with {status}")),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("clipboard tool timed out".into());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(format!("clipboard tool failed: {e}")),
        }
    }
}

#[cfg(windows)]
fn write_png_to_clipboard(png: &[u8]) -> Result<(), String> {
    let temp = TempImageFile::create(png)?;
    let script = concat!(
        "Add-Type -AssemblyName System.Windows.Forms; ",
        "Add-Type -AssemblyName System.Drawing; ",
        "$img = [System.Drawing.Image]::FromFile($env:NYX_CLIPBOARD_IMAGE); ",
        "try { [System.Windows.Forms.Clipboard]::SetImage($img) } finally { $img.Dispose() }"
    );
    let mut cmd = nyx_core::proc_util::command("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-NoLogo",
        "-STA",
        "-Command",
        script,
    ])
    .env("NYX_CLIPBOARD_IMAGE", temp.path());
    nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(10), 4096)
        .map(|_| ())
        .ok_or_else(|| "Couldn't copy the picture to the Windows clipboard.".to_string())
}

#[cfg(target_os = "macos")]
fn write_png_to_clipboard(png: &[u8]) -> Result<(), String> {
    let temp = TempImageFile::create(png)?;
    let script = concat!(
        "ObjC.import('AppKit'); ",
        "const env = $.NSProcessInfo.processInfo.environment; ",
        "const path = ObjC.unwrap(env.objectForKey('NYX_CLIPBOARD_IMAGE')); ",
        "const img = $.NSImage.alloc.initWithContentsOfFile(path); ",
        "if (!img || img.isNil()) { throw new Error('Image unreadable'); } ",
        "const pb = $.NSPasteboard.generalPasteboard; ",
        "pb.clearContents; ",
        "if (!pb.writeObjects($.NSArray.arrayWithObject(img))) { throw new Error('Pasteboard write failed'); }"
    );
    let mut cmd = nyx_core::proc_util::command("osascript");
    cmd.args(["-l", "JavaScript", "-e", script])
        .env("NYX_CLIPBOARD_IMAGE", temp.path());
    nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(10), 4096)
        .map(|_| ())
        .ok_or_else(|| "Couldn't copy the picture to the macOS clipboard.".to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn write_png_to_clipboard(png: &[u8]) -> Result<(), String> {
    use std::process::Stdio;
    let temp = TempImageFile::create(png)?;
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let mut last_err = String::new();
    for (bin, args) in linux_clipboard_tools(wayland) {
        let file = std::fs::File::open(temp.path())
            .map_err(|e| format!("Couldn't read the picture to copy: {e}"))?;
        let mut cmd = nyx_core::proc_util::command(bin);
        cmd.args(*args)
            .stdin(Stdio::from(file))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => match wait_child_within(&mut child, Duration::from_secs(5)) {
                Ok(()) => return Ok(()),
                Err(e) => last_err = format!("{bin}: {e}"),
            },
            Err(e) => last_err = format!("{bin}: {e}"),
        }
    }
    Err(if last_err.is_empty() {
        "Couldn't copy the picture. Install wl-copy or xclip.".into()
    } else {
        format!("Couldn't copy the picture ({last_err}).")
    })
}

#[cfg(not(any(windows, unix)))]
fn write_png_to_clipboard(_png: &[u8]) -> Result<(), String> {
    Err("Copying pictures isn't supported on this device.".into())
}

/// Put a JPEG or PNG data URL onto the system clipboard.
#[tauri::command]
pub(crate) async fn copy_clipboard_image(data_url: String) -> Result<(), String> {
    crate::capabilities::needs(cfg!(desktop), "Copying a picture")?;
    tauri::async_runtime::spawn_blocking(move || {
        let png = decode_image_to_png(&data_url)?;
        write_png_to_clipboard(&png)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_jpeg_data_url() -> String {
        let img = image::RgbImage::from_pixel(3, 2, image::Rgb([30, 120, 210]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Jpeg).unwrap();
        format!(
            "data:image/jpeg;base64,{}",
            STANDARD.encode(buf.into_inner())
        )
    }

    fn tiny_png_data_url() -> String {
        let img = image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 128, 255]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        format!(
            "data:image/png;base64,{}",
            STANDARD.encode(buf.into_inner())
        )
    }

    #[test]
    fn decode_image_to_png_converts_jpeg_and_png_and_rejects_bad_input() {
        let from_jpeg = decode_image_to_png(&tiny_jpeg_data_url()).unwrap();
        assert!(from_jpeg.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded =
            image::load_from_memory_with_format(&from_jpeg, image::ImageFormat::Png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (3, 2));

        let from_png = decode_image_to_png(&tiny_png_data_url()).unwrap();
        assert!(from_png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded_png =
            image::load_from_memory_with_format(&from_png, image::ImageFormat::Png).unwrap();
        assert_eq!((decoded_png.width(), decoded_png.height()), (4, 2));

        assert!(decode_image_to_png("data:image/gif;base64,R0lGODlh").is_err());
        assert!(decode_image_to_png("not-a-data-url").is_err());
        assert!(decode_image_to_png("data:image/jpeg;base64,%%%").is_err());
        assert!(decode_image_to_png(&format!(
            "data:image/jpeg;base64,{}",
            STANDARD.encode(b"not-a-jpeg")
        ))
        .is_err());

        let too_big = format!(
            "data:image/png;base64,{}",
            "A".repeat(IMAGE_MAX_BYTES.div_ceil(3) * 4 + 4)
        );
        assert!(decode_image_to_png(&too_big).is_err());
    }

    #[test]
    fn linux_clipboard_tools_prioritize_session_display_server() {
        let wayland = linux_clipboard_tools(true);
        assert_eq!(wayland[0].0, "wl-copy");
        assert_eq!(wayland[1].0, "xclip");

        let x11 = linux_clipboard_tools(false);
        assert_eq!(x11[0].0, "xclip");
        assert_eq!(x11[1].0, "wl-copy");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn wait_child_within_handles_success_failure_and_timeout() {
        let mut ok = nyx_core::proc_util::command("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        assert!(wait_child_within(&mut ok, Duration::from_secs(2)).is_ok());

        let mut fail = nyx_core::proc_util::command("sh")
            .args(["-c", "exit 7"])
            .spawn()
            .unwrap();
        let err = wait_child_within(&mut fail, Duration::from_secs(2)).unwrap_err();
        assert!(err.contains("7"), "unexpected error: {err}");

        let mut slow = nyx_core::proc_util::command("sh")
            .args(["-c", "sleep 10"])
            .spawn()
            .unwrap();
        let err = wait_child_within(&mut slow, Duration::from_millis(80)).unwrap_err();
        assert!(err.contains("timed out"), "unexpected error: {err}");
    }
}
