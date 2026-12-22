//! Cached mod thumbnails fetched through [`ModsNet`] as CSP-safe `data:`
//! URLs (`tauri.conf.json` keeps `img-src 'self' data:`).

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

use base64::Engine as _;
use nyx_agent::mods_net::ModsNet;
use nyx_core::mods::cache::icon_path;
use nyx_core::mods::fetch::IMAGE_CAP;

use crate::capabilities;
use crate::{off_main, ShellState};

const MEM_CAP: usize = 256;

#[derive(Default)]
struct MemCache {
    order: VecDeque<String>,
    by_key: HashMap<String, String>,
}

impl MemCache {
    fn get(&self, key: &str) -> Option<String> {
        self.by_key.get(key).cloned()
    }

    fn insert(&mut self, key: String, val: String) {
        if self.by_key.contains_key(&key) {
            return;
        }
        if self.order.len() >= MEM_CAP {
            if let Some(old) = self.order.pop_front() {
                self.by_key.remove(&old);
            }
        }
        self.order.push_back(key.clone());
        self.by_key.insert(key, val);
    }
}

fn mem() -> std::sync::MutexGuard<'static, MemCache> {
    static CACHE: OnceLock<Mutex<MemCache>> = OnceLock::new();
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

/// Encode `bytes` as a `data:` URL when they start with a supported image header.
pub fn data_url(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() as u64 > IMAGE_CAP {
        return None;
    }
    let mime = image_mime(bytes)?;
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn cache_key(config_dir: &Path, url: &str) -> String {
    format!("{}\0{url}", config_dir.display())
}

/// Resolve `url` to a `data:image/...` URL via memory cache, disk cache, or `fetch`.
pub fn icon_data_url(
    config_dir: &Path,
    url: &str,
    fetch: impl FnOnce(&str) -> Result<Vec<u8>, String>,
) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("data:") {
        let (meta, b64) = trimmed.split_once(',')?;
        let lower_meta = meta.to_ascii_lowercase();
        let allowed_meta = matches!(
            lower_meta.as_str(),
            "data:image/png;base64"
                | "data:image/jpeg;base64"
                | "data:image/webp;base64"
                | "data:image/gif;base64"
        );
        if !allowed_meta {
            return None;
        }
        // Reject oversized payloads before base64 decoding.
        let max_b64 = (IMAGE_CAP as usize)
            .saturating_mul(4)
            .div_ceil(3)
            .saturating_add(4);
        if b64.len() > max_b64 {
            return None;
        }
        let decoded = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        return data_url(&decoded);
    }
    let key = cache_key(config_dir, trimmed);
    if let Some(hit) = mem().get(&key) {
        return Some(hit);
    }
    let path = icon_path(config_dir, trimmed);
    if let Ok(bytes) = std::fs::read(&path) {
        if let Some(encoded) = data_url(&bytes) {
            mem().insert(key, encoded.clone());
            return Some(encoded);
        }
    }
    let bytes = fetch(trimmed).ok()?;
    let encoded = data_url(&bytes)?;
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_ok() {
            let _ = std::fs::write(&path, &bytes);
        }
    }
    mem().insert(key, encoded.clone());
    Some(encoded)
}

/// Load a mod thumbnail through [`ModsNet`] + cache, returning `None` on failure.
pub fn load_icon(config_dir: &Path, url: &str) -> Option<String> {
    icon_data_url(config_dir, url, |u| {
        ModsNet::new(config_dir.to_path_buf(), !cfg!(test))
            .fetch_image(u)
            .map_err(|e| e.line())
    })
}

/// Resolve one mod thumbnail URL into a `data:image/...` URL so external CDN
/// hotlink rules and the strict `img-src 'self' data:` CSP are both satisfied.
#[tauri::command]
pub(crate) async fn mods_icon(
    state: tauri::State<'_, ShellState>,
    url: String,
) -> Result<Option<String>, String> {
    capabilities::needs(capabilities::current().mods, "Mods")?;
    let dir = state.config_dir.clone();
    off_main(move || load_icon(&dir, &url)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "loadout-mods-art-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn data_url_detects_supported_formats_and_rejects_html() {
        let png = b"\x89PNG\r\n\x1a\n\x00\x00";
        let jpg = b"\xff\xd8\xff\xe0";
        let webp = b"RIFF\x00\x00\x00\x00WEBPVP8 ";
        assert!(data_url(png).unwrap().starts_with("data:image/png;base64,"));
        assert!(data_url(jpg)
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));
        assert!(data_url(webp)
            .unwrap()
            .starts_with("data:image/webp;base64,"));
        assert_eq!(data_url(b"<html>nope</html>"), None);
        assert_eq!(data_url(b""), None);
    }

    #[test]
    fn icon_data_url_caches_on_disk_and_ignores_blanks_and_failures() {
        let dir = temp_dir("cache");
        let calls = AtomicUsize::new(0);
        let url = "https://staticdelivery.nexusmods.com/mods/1704/images/thumbnails/12604/x.jpg";
        assert_eq!(icon_data_url(&dir, "   ", |_| unreachable!()), None);

        let first = icon_data_url(&dir, url, |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(b"\xff\xd8\xff\xe0thumb".to_vec())
        });
        assert!(first
            .as_deref()
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Second lookup hits cache without invoking fetch again.
        let second = icon_data_url(&dir, url, |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![])
        });
        assert_eq!(second, first);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Fetch errors return None cleanly.
        assert_eq!(
            icon_data_url(&dir, "https://cdn.modrinth.com/data/missing.png", |_| Err(
                "404".into()
            )),
            None
        );
    }

    #[test]
    fn icon_data_url_rejects_svg_and_bad_data_urls() {
        let dir = temp_dir("bad-data");
        assert_eq!(
            icon_data_url(
                &dir,
                "data:image/svg+xml;base64,PHN2Zz48c2NyaXB0Pjwvc2NyaXB0Pjwvc3ZnPg==",
                |_| unreachable!()
            ),
            None
        );
        assert_eq!(
            icon_data_url(&dir, "data:image/png;base64,not-a-png", |_| unreachable!()),
            None
        );
        let ok = icon_data_url(
            &dir,
            "data:image/png;base64,iVBORw0KGgo=",
            |_| unreachable!(),
        );
        assert_eq!(ok.as_deref(), Some("data:image/png;base64,iVBORw0KGgo="));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
