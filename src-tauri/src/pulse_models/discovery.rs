//! Scheduled discovery of printable models based on the user's identified models.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nyx_agent::harness as hx;
use nyx_core::card_taste::PulseSignals;
use nyx_core::http;
use nyx_core::pulse_models::{ModelIndex, DB_FILE};
use nyx_core::pulse_print3d::{self as p3, Fingerprint, Request, Settings};

const POSTS_PER_RUN: usize = 4;
const THUMBNAILS_PER_RUN: usize = 16;
const BODY_CAP: u64 = 4 * 1024 * 1024;
static RUNNING: AtomicBool = AtomicBool::new(false);

pub(super) trait DiscoveryNet {
    fn send(&self, req: &Request) -> Result<String, String>;
    fn image(&self, url: &str) -> Result<Vec<u8>, String>;
}

struct Live {
    config: PathBuf,
}

impl DiscoveryNet for Live {
    fn send(&self, req: &Request) -> Result<String, String> {
        if nyx_core::offline::enabled() {
            return Err("offline".into());
        }
        if !nyx_core::public_http_url(&req.url) || p3::outbound_only(&req.url) {
            return Err("not an allowed discovery address".into());
        }
        // The query can contain an API key; the egress check needs only the host.
        let endpoint = req.url.split('?').next().unwrap_or(&req.url);
        hx::guard_quiet(
            &self.config,
            &hx::EgressReq::new(endpoint, &[hx::DataClass::Chat]),
        )
        // Egress messages may name the URL, which can contain an API key.
        .map_err(|_| "blocked by the network settings".to_string())?;
        let agent = http::agent(http::Opts {
            redirects: 0,
            overall: Some(Duration::from_secs(20)),
            public_only: true,
            ..Default::default()
        });
        let mut call = if req.body.is_some() {
            agent.post(&req.url)
        } else {
            agent.get(&req.url)
        };
        call = call.header("user-agent", nyx_agent::USER_AGENT);
        for (name, value) in &req.headers {
            call = call.header(name, value);
        }
        let resp = match &req.body {
            Some(body) => call.send_json(body),
            None => call.call(),
        }
        .map_err(|e| match e {
            http::Error::Status { code, .. } => format!("HTTP {code}"),
            http::Error::Transport { .. } => "network error".to_string(),
        })?;
        let status = resp.status();
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}"));
        }
        let mut buf = Vec::new();
        resp.into_reader()
            .take(BODY_CAP + 1)
            .read_to_end(&mut buf)
            .map_err(|_| "timed out or dropped".to_string())?;
        if buf.len() as u64 > BODY_CAP {
            return Err("response is too large".into());
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    fn image(&self, url: &str) -> Result<Vec<u8>, String> {
        if p3::outbound_only(url) {
            return Err("outbound-only site".into());
        }
        crate::pulse_feed::Net::image(&crate::pulse_feed::LiveNet, url).map_err(String::from)
    }
}

/// 64-bit difference hash of a JPEG or PNG thumbnail.
pub(super) fn thumbnail_hash(bytes: &[u8]) -> Option<u64> {
    if bytes.len() > nyx_core::pulse::IMAGE_MAX_BYTES {
        return None;
    }
    let format = match nyx_core::pulse::image_mime(bytes)? {
        "image/jpeg" => image::ImageFormat::Jpeg,
        "image/png" => image::ImageFormat::Png,
        _ => return None,
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let rgba = img.to_rgba8();
    let mut gray = image::GrayImage::new(rgba.width(), rgba.height());
    for (dst, src) in gray.pixels_mut().zip(rgba.pixels()) {
        let [r, g, b, a] = src.0.map(u32::from);
        let lum = (299 * r + 587 * g + 114 * b) / 1000;
        dst.0 = [((lum * a + 255 * (255 - a)) / 255) as u8];
    }
    let small = image::imageops::resize(&gray, 9, 8, image::imageops::FilterType::Triangle);
    let mut pixels = [[0u8; 9]; 8];
    for (y, row) in pixels.iter_mut().enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            *p = small.get_pixel(x as u32, y as u32).0[0];
        }
    }
    p3::dhash(&pixels)
}

struct Running;
impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

pub(crate) fn tick(config: &Path, now_ms: u64, quiet: bool) {
    if quiet || nyx_core::offline::enabled() || !super::enabled(config) {
        return;
    }
    // The shell smoke test points Pulse at a local mock.
    if nyx_core::brand::env_var_compat("NYX_SHELL_PULSE_NET", crate::pulse_feed::NET_ENV).is_some()
    {
        return;
    }
    if !p3::State::load(config).due(now_ms)
        || RUNNING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    {
        return;
    }
    let config = config.to_path_buf();
    let guard = Running;
    let spawned = std::thread::Builder::new()
        .name("pulse-print3d".into())
        .spawn(move || {
            let _guard = guard;
            let result = Settings::load(&config).and_then(|settings| {
                run(
                    &config,
                    &settings,
                    now_ms,
                    &Live {
                        config: config.clone(),
                    },
                )
            });
            if let Err(e) = result {
                eprintln!("pulse: 3D discovery: {e}");
            }
        });
    if let Err(e) = spawned {
        eprintln!("pulse: 3D discovery could not start: {e}");
    }
}

fn github_enabled(config: &Path) -> bool {
    crate::pulse_feed::source_settings(config)
        .on(nyx_core::pulse_sources::SourceKind::GithubReleases)
}

/// One discovery run. With no identified model yet, the next tick checks again.
pub(super) fn run(
    config: &Path,
    settings: &Settings,
    now_ms: u64,
    net: &dyn DiscoveryNet,
) -> Result<usize, String> {
    if !settings.enabled || !super::enabled(config) || nyx_core::offline::enabled() {
        return Ok(0);
    }
    let mut state = p3::State::load(config);
    if !state.due(now_ms) {
        return Ok(0);
    }
    let index = ModelIndex::open(&config.join(DB_FILE))?;
    let models = p3::local_models(&index)?;
    super::sync_cards(config, &index, None)?;
    drop(index);
    if models.is_empty() {
        return Ok(0);
    }
    let signals = PulseSignals::load(config, now_ms);
    let queries = p3::queries(&models, &signals);
    state.last_run_ms = now_ms;
    state.save(config)?;
    let (found, errors) = p3::discover(
        &queries,
        settings,
        github_enabled(config),
        state.runs,
        &signals,
        &mut |req| net.send(req),
    );
    state.runs = state.runs.saturating_add(1);
    state.errors = errors;

    let mut seen = state.seen.clone();
    seen.extend(p3::card_fingerprints(&crate::pulse::cards(config)?));
    let mut chosen = Vec::new();
    let mut images: HashMap<String, Vec<u8>> = HashMap::new();
    let mut downloaded = 0;
    for mut item in found {
        if chosen.len() >= POSTS_PER_RUN {
            break;
        }
        let fp = Fingerprint::of(&item);
        if seen.iter().any(|s| s.matches(&fp)) {
            continue;
        }
        if let Some(url) = item.thumbnail.clone() {
            if downloaded < THUMBNAILS_PER_RUN {
                downloaded += 1;
                if let Ok(bytes) = net.image(&url) {
                    item.dhash = thumbnail_hash(&bytes);
                    images.insert(url, bytes);
                }
            }
        }
        let fp = Fingerprint::of(&item);
        if seen.iter().any(|s| s.matches(&fp)) {
            continue;
        }
        seen.push(fp);
        chosen.push(item);
    }

    // Feedback and settings may have changed while the network was busy.
    let current = Settings::load(config)?;
    let signals = PulseSignals::load(config, now_ms.max(nyx_core::now_ms()));
    let mut added = Vec::new();
    if current.enabled && super::enabled(config) {
        for item in &chosen {
            if let Some(url) = &item.thumbnail {
                if let Some(bytes) = images.get(url) {
                    crate::pulse_feed::store_image(config, url, bytes);
                }
            }
        }
        crate::pulse::edit_cards(config, &mut |cards| {
            let mut present = p3::card_fingerprints(cards);
            for item in chosen.drain(..) {
                if !p3::allowed(&item, &current, &signals) {
                    continue;
                }
                let fp = Fingerprint::of(&item);
                if present.iter().any(|p| p.matches(&fp)) {
                    continue;
                }
                let card = p3::discovery_card(&item, now_ms);
                if signals.allows_card(&card)
                    && nyx_core::update_feed::post_update(cards, card)
                {
                    present.push(fp.clone());
                    added.push(fp);
                }
            }
            added.len()
        })?;
    }
    let count = added.len();
    for fp in added {
        state.remember(fp);
    }
    state.save(config)?;
    Ok(count)
}

#[cfg(test)]
mod tests;
