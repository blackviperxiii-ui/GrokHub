//! The shell's Pulse Feed writer. On the system cadence, and once right after
//! the feed prompt is saved, it fetches the free sources, asks the model for
//! one post whose cites must be pages fetched this run, caches the post's
//! images locally, and adds the post to the same `updates.json` the page
//! reads. The taste summary is rebuilt before the post call when the person
//! loved, discussed, passed on a post or chatted since the last rebuild and
//! there is something new to write about. Every model call spends one of the
//! day's calls, counted on the person's own day.
//!
//! The same clock runs the idea writer (`nyx_core::pulse_ideas`) after a
//! feed run, at most once every six hours: Muse-style ideas from the
//! person's open journal questions, interest topics, recent chats and feed
//! posts.

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nyx_agent::harness as hx;
use nyx_agent::{CancelToken, ContentPart, InputItem, ModelClient, ResponsesRequest};
use nyx_core::http;
use nyx_core::pulse::{self as pc};
use nyx_core::pulse_ideas::{self as pi, IdeasState};
use nyx_core::pulse_sources::{self as ps, CacheEntry, Fetched, SourceReq};
use nyx_core::pulse_writer::{self as pw, TasteKind, WriterState};

/// Cached post images, named by `pc::image_cache_name`.
pub const IMAGES_DIR: &str = "pulse-images";
const TICK: Duration = Duration::from_secs(60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const REDIRECTS_MAX: usize = 4;
const PAGE_CAP: u64 = 2 * 1024 * 1024;
const SOURCE_CAP: u64 = 4 * 1024 * 1024;
/// Longest side a cached image keeps; larger JPEG and PNG files are resized.
const THUMB_MAX_PX: u32 = 1280;
const THUMB_JPEG_QUALITY: u8 = 82;
/// Decode limits for a downloaded image: wider or taller files, or ones that
/// need more memory than this to decode, are refused.
const DECODE_MAX_PX: u32 = 8192;
const DECODE_MAX_ALLOC: u64 = 128 * 1024 * 1024;
/// The image cache is cleaned at most this often.
const PRUNE_EVERY_MS: u64 = 24 * 3_600_000;
/// Digests are checked this often, with or without a model client.
const DIGESTS_EVERY_MS: u64 = 15 * 60_000;
/// Most images [`fill_images`] downloads in one tick.
const FILL_PER_TICK: usize = 6;
/// Only cards posted this recently get their images downloaded later.
const FILL_WINDOW_MS: u64 = 24 * 3_600_000;

/// Points the writer's network at a local mock (the shell smoke test). Only a
/// plain-http loopback URL is accepted, so it can never move real traffic.
pub const NET_ENV: &str = "GROKHUB_SHELL_PULSE_NET";

pub const NOTHING_TO_READ: &str =
    "Nothing to look into yet. Add an interest in Settings → Pulse → Interests.";
pub const BUDGET_USED: &str = "Today's post budget is used. The feed picks up tomorrow.";

/// One read-change-write of the writer state at a time.
static STATE: Mutex<()> = Mutex::new(());
/// One read-change-write of the idea state at a time.
static IDEAS: Mutex<()> = Mutex::new(());
/// Serializes local source-cache writes, never network or model work.
static SOURCE_CACHE: Mutex<()> = Mutex::new(());
/// One run at a time.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Wakes the clock early (a saved prompt or explicit feedback owes a check).
static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// Last debounced wake timestamp (ms) so bursts collapse into one wake.
static LAST_WAKE_MS: AtomicU64 = AtomicU64::new(0);
const WAKE_DEBOUNCE_MS: u64 = 5_000;
/// When this process last cleaned the image cache (0: not yet).
static LAST_PRUNE_MS: AtomicU64 = AtomicU64::new(0);
/// When this process last checked the digests (0: not yet).
static LAST_DIGESTS_MS: AtomicU64 = AtomicU64::new(0);
/// Makes each image temp file name unique within this process.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
/// Held while [`fit_image`] decodes, so at most one full-size image is live.
static DECODE: Mutex<()> = Mutex::new(());

fn state_lock() -> MutexGuard<'static, ()> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn state_path(config_dir: &Path) -> PathBuf {
    config_dir.join(pw::STATE_FILE)
}

/// Change click-owned source state against the latest cache.
pub(crate) fn update_source_cache<T>(
    path: &Path,
    update: impl FnOnce(&mut ps::SourceCache) -> (T, bool),
) -> Result<T, String> {
    let _lock = SOURCE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let mut cache = ps::load_cache(path);
    let (result, changed) = update(&mut cache);
    if changed {
        ps::save_cache(path, &cache)?;
    }
    Ok(result)
}

/// A scan owns fetch/run/budget state, not feedback written while it waited
/// for the network or writer. Publish just its fields under the same lock.
fn save_scan_cache(path: &Path, mut scanned: ps::SourceCache) -> Result<(), String> {
    update_source_cache(path, |latest| {
        std::mem::swap(&mut scanned.source_bias, &mut latest.source_bias);
        std::mem::swap(&mut scanned.places, &mut latest.places);
        std::mem::swap(&mut scanned.related, &mut latest.related);
        *latest = scanned;
        ((), true)
    })
}

pub fn images_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(IMAGES_DIR)
}

/// Save a downloaded image into the cache under `pc::image_cache_name(url)`.
/// Only a whole JPEG, PNG or WebP (`pc::image_is_whole`) of at most
/// `pc::IMAGE_MAX_BYTES` is kept. A JPEG or PNG must decode within the
/// decode limits, and one longer than
/// [`THUMB_MAX_PX`] on a side is stored resized; WebP (which this build can't
/// decode) and smaller images keep their original bytes. The file appears
/// through a temp file and a rename, so a reader never sees half of it.
pub(crate) fn store_image(config_dir: &Path, url: &str, bytes: &[u8]) -> bool {
    let Some(mime) = pc::image_mime(bytes) else {
        return false;
    };
    if bytes.len() > pc::IMAGE_MAX_BYTES || !pc::image_is_whole(bytes) {
        return false;
    }
    let kept = match mime {
        "image/jpeg" => fit_image(bytes, image::ImageFormat::Jpeg),
        "image/png" => fit_image(bytes, image::ImageFormat::Png),
        _ => Some(Cow::Borrowed(bytes)),
    };
    let Some(kept) = kept else {
        return false;
    };
    let dir = images_dir(config_dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let name = pc::image_cache_name(url);
    let tmp = dir.join(format!(
        "{name}.{}-{}.tmp",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::write(&tmp, &kept).is_err() || std::fs::rename(&tmp, dir.join(&name)).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

/// Decode a JPEG or PNG within the limits. `None` when it doesn't decode or
/// its pixels would need more than [`DECODE_MAX_ALLOC`]; the original bytes
/// when it already fits; otherwise the upright image shrunk to fit
/// [`THUMB_MAX_PX`] and encoded in its own format with its colour profile.
/// One decode runs at a time, so the Pulse tick and the printer poll never
/// hold two full-size images at once.
fn fit_image(bytes: &[u8], format: image::ImageFormat) -> Option<Cow<'_, [u8]>> {
    use image::{ImageDecoder as _, ImageEncoder as _};
    let _one = DECODE.lock().unwrap_or_else(|e| e.into_inner());
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(DECODE_MAX_PX);
    limits.max_image_height = Some(DECODE_MAX_PX);
    limits.max_alloc = Some(DECODE_MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    // The JPEG decoder checks only the side limits, so the pixel budget is
    // checked here, before anything is allocated.
    if decoder.total_bytes() > DECODE_MAX_ALLOC {
        return None;
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let icc = decoder.icc_profile().ok().flatten();
    let img = image::DynamicImage::from_decoder(decoder).ok()?;
    if img.width().max(img.height()) <= THUMB_MAX_PX {
        return Some(Cow::Borrowed(bytes));
    }
    // Shrink first, then turn: the fit box is square, so the result is the
    // same, and only the small image is copied. `thumbnail` averages areas
    // without a full-size float buffer.
    let mut img = img.thumbnail(THUMB_MAX_PX, THUMB_MAX_PX);
    img.apply_orientation(orientation);
    let mut out = Vec::new();
    let written = if format == image::ImageFormat::Jpeg {
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, THUMB_JPEG_QUALITY);
        if let Some(icc) = icc {
            encoder.set_icc_profile(icc).ok()?;
        }
        img.to_rgb8().write_with_encoder(encoder)
    } else {
        let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
        if let Some(icc) = icc {
            encoder.set_icc_profile(icc).ok()?;
        }
        img.write_with_encoder(encoder)
    };
    written.ok().map(|()| Cow::Owned(out))
}

/// Delete cache files no card references any more (see `pc::prune_plan`).
/// A store that is missing, blank or can't be read deletes nothing. Returns
/// how many went.
pub(crate) fn prune_images(config_dir: &Path, now_ms: u64) -> usize {
    let Ok(cards) = crate::pulse::stored_cards(config_dir) else {
        return 0;
    };
    // A referenced URL keeps its file and its failure marker.
    let keep: HashSet<String> = cards
        .iter()
        .flat_map(|card| card.pulse.image_urls.iter())
        .flat_map(|url| [pc::image_cache_name(url), pc::image_miss_name(url)])
        .collect();
    let dir = images_dir(config_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let files: Vec<pc::CachedFile> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|m| m.is_file())?;
            let since_epoch = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            Some(pc::CachedFile {
                name: entry.file_name().into_string().ok()?,
                modified_ms: u64::try_from(since_epoch.as_millis()).ok()?,
            })
        })
        .collect();
    pc::prune_plan(&files, &keep, now_ms)
        .into_iter()
        // A file another program holds open stays until the next prune.
        .filter(|name| std::fs::remove_file(dir.join(name)).is_ok())
        .count()
}

/// Read, change and write the writer state under its lock.
pub fn with_state<T>(
    config_dir: &Path,
    f: impl FnOnce(&mut WriterState) -> T,
) -> Result<T, String> {
    let _lock = state_lock();
    let path = state_path(config_dir);
    let mut state = pw::load_state(&path);
    let out = f(&mut state);
    pw::save_state(&path, &state)?;
    Ok(out)
}

/// A removed Like must not survive in the model's prior taste summary.
pub(crate) fn retract_love(config_dir: &Path, title: &str, now_ms: u64) -> Result<(), String> {
    // Match the same whitespace normalization and character cap used
    // when the event was stored. Invalidate the old note even if the
    // corresponding event has already aged out of the bounded list.
    let title: String = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(pw::TASTE_EVENT_CHARS)
        .collect();
    with_state(config_dir, |state| {
        match std::fs::remove_file(config_dir.join(pw::TASTE_FILE)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        state
            .taste_events
            .retain(|event| !(event.kind == TasteKind::Love && event.text == title));
        state.taste_event_ms = now_ms
            .max(state.taste_event_ms)
            .max(state.taste_built_ms.saturating_add(1));
        Ok(())
    })?
}

/// Undo Less must not leave the writer's "less of this" note in place.
pub(crate) fn retract_less(config_dir: &Path, title: &str, now_ms: u64) -> Result<(), String> {
    let title: String = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(pw::TASTE_EVENT_CHARS)
        .collect();
    with_state(config_dir, |state| {
        match std::fs::remove_file(config_dir.join(pw::TASTE_FILE)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        if let Some(at) = state
            .taste_events
            .iter()
            .rposition(|event| event.kind == TasteKind::Less && event.text == title)
        {
            state.taste_events.remove(at);
        }
        state.taste_event_ms = now_ms
            .max(state.taste_event_ms)
            .max(state.taste_built_ms.saturating_add(1));
        Ok(())
    })?
}

pub fn state(config_dir: &Path) -> WriterState {
    let _lock = state_lock();
    pw::load_state(&state_path(config_dir))
}

/// Read, change and write the idea writer's state under its lock.
pub fn with_ideas_state<T>(
    config_dir: &Path,
    f: impl FnOnce(&mut IdeasState) -> T,
) -> Result<T, String> {
    let _lock = IDEAS.lock().unwrap_or_else(|e| e.into_inner());
    let path = config_dir.join(pi::STATE_FILE);
    let mut state = pi::load_state(&path);
    let out = f(&mut state);
    pi::save_state(&path, &state)?;
    Ok(out)
}

/// The page's local clock, so quiet hours land on the person's own night.
pub fn note_clock(config_dir: &Path, hour: u32, minute: u32, now_ms: u64) -> Result<(), String> {
    let offset = pw::utc_offset_min(hour, minute, now_ms);
    note_offset_min(config_dir, offset)
}

/// Exact UTC offset in minutes from the window/scheduler. Newest value wins
/// over a stale persisted Pulse offset; learning and ask-offers share it.
pub fn note_offset_min(config_dir: &Path, offset_min: i32) -> Result<(), String> {
    let offset = offset_min.clamp(-840, 840);
    nyx_core::learn::hub::set_utc_offset_min(offset);
    with_state(config_dir, |s| s.utc_offset_min = Some(offset))
}

fn is_clean_chat_signal(text: &str) -> bool {
    pc::clean_pulse_text(text, false).is_some() || pc::clean_pulse_topic(text).is_some()
}

/// Sync "From memory" Pulse topics from clean, non-noise AMR contextual cards
/// (`learned`, `continue_learning`, `why_saved`, `category`), pruning any
/// legacy noisy `Memory` / `Chats` topics and excluding `is_raw_chat_noise_node`.
pub(crate) fn sync_memory_interests(config_dir: &Path, now_ms: u64) -> pc::PulseMemoryContext {
    let store = nyx_core::amr::AmrStore::at(config_dir.join("amr"));
    let memory = pc::PulseMemoryContext::from_store(&store, now_ms);
    let _ = crate::interests::update(config_dir, |profile| {
        use nyx_core::interests::InterestSource;
        let before = profile.topics.len();
        profile.topics.retain(|t| {
            t.pinned
                || t.source == InterestSource::Explicit
                || !matches!(t.source, InterestSource::Memory | InterestSource::Chats)
                || pc::clean_pulse_topic(&t.topic).is_some()
        });
        let mut changed = profile.topics.len() != before;
        for topic in &memory.focus_topics {
            if profile.add(topic, InterestSource::Memory, now_ms) {
                changed = true;
            }
        }
        changed
    });
    memory
}

/// Something the person said in a chat: taste summary + interest evidence.
/// Raw chat banter, QA prompts, and shell commands are filtered out.
pub fn note_chat_in(config_dir: &Path, chat_id: &str, text: &str, now_ms: u64) {
    if !is_clean_chat_signal(text) {
        return;
    }
    let _ = with_state(config_dir, |s| s.note_taste(TasteKind::Chat, text, now_ms));
    let _ = crate::interests::observe_chat(config_dir, chat_id, text, now_ms);
}

/// Something the person said in the main chat: taste, never engagement.
/// Raw chat banter, QA prompts, and shell commands are filtered out.
pub fn note_chat(config_dir: &Path, text: &str, now_ms: u64) {
    if !is_clean_chat_signal(text) {
        return;
    }
    let _ = with_state(config_dir, |s| s.note_taste(TasteKind::Chat, text, now_ms));
}

/// Ask the clock to run now instead of at its next tick.
pub fn wake() {
    let (flag, cv) = &WAKE;
    *flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
    cv.notify_all();
}

/// Request a cooldown-gated refresh on explicit interest edits or Likes,
/// debouncing back-to-back wake signals within [`WAKE_DEBOUNCE_MS`].
pub fn wake_debounced(config_dir: &Path, now_ms: u64) {
    let _ = with_state(config_dir, |s| s.request_refresh(now_ms));
    let prev = LAST_WAKE_MS.load(Ordering::Relaxed);
    if prev == 0 || now_ms.saturating_sub(prev) >= WAKE_DEBOUNCE_MS {
        LAST_WAKE_MS.store(now_ms, Ordering::Relaxed);
        wake();
    }
}

/// Download the remote images of recent cards that don't have them cached
/// yet: release radar, wishlist and achievement capsules, daily drop
/// thumbnails, and any other card that names an `image_urls` entry.
///
/// - Nothing at all while Offline only is on.
/// - Live cards from the last [`FILL_WINDOW_MS`], newest first, and at most
///   [`FILL_PER_TICK`] downloads. Only public http(s) URLs; a printer
///   snapshot on the local network is never asked.
/// - Every download goes through `net` (the guarded [`LiveNet`]) and is kept
///   only through [`store_image`].
/// - A failure leaves a `.miss` marker (`pc::ImageMiss`), so a URL that
///   answered for good is never asked again and a passing failure is retried
///   at most twice, later. Cards are never edited.
///
/// The store lock is held only while the cards are read. Returns how many
/// downloads it asked for.
pub(crate) fn fill_images(config_dir: &Path, net: &dyn Net, now_ms: u64) -> usize {
    if nyx_core::offline::enabled() {
        return 0;
    }
    let Ok(mut cards) = crate::pulse::cards(config_dir) else {
        return 0;
    };
    cards.retain(|c| {
        c.status != nyx_core::UpdateStatus::Dismissed
            && now_ms.saturating_sub(c.created_at) <= FILL_WINDOW_MS
    });
    cards.sort_by_key(|c| std::cmp::Reverse(c.created_at));
    let dir = images_dir(config_dir);
    let mut seen = HashSet::new();
    let mut asked = 0;
    for url in cards.iter().flat_map(|c| c.pulse.image_urls.iter()) {
        if asked >= FILL_PER_TICK {
            break;
        }
        if !seen.insert(url.as_str())
            || !nyx_core::public_http_url(url)
            || dir.join(pc::image_cache_name(url)).is_file()
        {
            continue;
        }
        let marker = dir.join(pc::image_miss_name(url));
        let prev = std::fs::read_to_string(&marker)
            .ok()
            .map(|text| pc::ImageMiss::parse(&text));
        if prev.is_some_and(|miss| !miss.due(now_ms)) {
            continue;
        }
        asked += 1;
        let gone = match net.image(url) {
            Ok(bytes) if pc::image_bytes_ok(&bytes) && store_image(config_dir, url, &bytes) => {
                let _ = std::fs::remove_file(&marker);
                continue;
            }
            // Not an image, a tracking pixel, too big, or it won't decode.
            Ok(_) | Err(FetchErr::Gone(_)) => true,
            Err(FetchErr::Later(_)) => false,
        };
        let miss = pc::ImageMiss::after_failure(prev, gone, now_ms);
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(&marker, miss.render());
        }
    }
    asked
}

/// Why a fetch failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchErr {
    /// Asking again gets the same answer: an HTTP 4xx, an address that
    /// isn't public, a redirect with no target, or too many redirects.
    Gone(String),
    /// Worth asking again later: the network, a timeout, a server error, a
    /// rate limit, or the egress guard.
    Later(String),
}

impl From<FetchErr> for String {
    fn from(err: FetchErr) -> Self {
        match err {
            FetchErr::Gone(why) | FetchErr::Later(why) => why,
        }
    }
}

impl From<http::Error> for FetchErr {
    fn from(err: http::Error) -> Self {
        match err {
            http::Error::Status { code, .. }
                if (400..500).contains(&code) && code != 408 && code != 429 =>
            {
                Self::Gone(format!("HTTP {code}"))
            }
            http::Error::Status { code, .. } => Self::Later(format!("HTTP {code}")),
            http::Error::Transport { .. } => Self::Later("network error".into()),
        }
    }
}

/// The network a run uses. The live one fetches public pages only.
pub trait Net {
    fn source(&self, req: &SourceReq, have: Option<&CacheEntry>) -> Fetched;
    fn page(&self, url: &str) -> Result<String, String>;
    fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Posted(String),
    Nothing(String),
}

/// One writer run. The run counts even when it posts nothing, so a failing
/// source never retries on every tick.
pub fn run_once(
    config_dir: &Path,
    model: &str,
    client: &dyn ModelClient,
    net: &dyn Net,
    now_ms: u64,
) -> Result<Outcome, String> {
    run_once_with_games(config_dir, model, client, net, &[], now_ms)
}

fn run_once_with_games(
    config_dir: &Path,
    model: &str,
    client: &dyn ModelClient,
    net: &dyn Net,
    games: &[String],
    now_ms: u64,
) -> Result<Outcome, String> {
    let state = with_state(config_dir, |s| {
        s.take_queued();
        s.last_run_ms = now_ms;
        s.clone()
    })?;
    let outcome = write_post(config_dir, model, client, net, &state, games, now_ms);
    let note = match &outcome {
        Ok(Outcome::Posted(_)) => "Posted a new story.".to_string(),
        Ok(Outcome::Nothing(why)) => why.clone(),
        Err(err) => format!("The last post failed: {err}"),
    };
    with_state(config_dir, |s| s.note = note)?;
    outcome
}

/// The Steam games that feed Pulse and were played, most recent first.
fn played_games(config_dir: &Path, steam_root: Option<&Path>) -> Vec<String> {
    let Some(root) = steam_root else {
        return Vec::new();
    };
    let games = nyx_core::steam::read_library(root);
    let prefs = nyx_core::steam::load_prefs(config_dir);
    nyx_core::steam::played_names(&games, &prefs, 8)
}

/// One idea run behind its six-hour gate. With nothing personal to go on
/// there is no call and the gate stays open; once asked, the run counts even
/// when it posts nothing. More like this is spent once a reply comes back.
/// Returns how many ideas posted.
pub fn run_ideas(
    config_dir: &Path,
    model: &str,
    client: &dyn ModelClient,
    now_ms: u64,
) -> Result<usize, String> {
    run_ideas_with_steam(
        config_dir,
        model,
        client,
        nyx_core::steam::detect_root().as_deref(),
        now_ms,
    )
}

pub(crate) fn run_ideas_with_steam(
    config_dir: &Path,
    model: &str,
    client: &dyn ModelClient,
    steam_root: Option<&Path>,
    now_ms: u64,
) -> Result<usize, String> {
    let ideas = with_ideas_state(config_dir, |s| s.clone())?;
    if !ideas.due(now_ms) {
        return Ok(0);
    }
    let cards = crate::pulse::cards(config_dir)?;
    let goals: Vec<String> = crate::journal::load(config_dir)
        .map(|page| page.active.into_iter().map(|q| q.question).collect())
        .unwrap_or_default();
    let memory = sync_memory_interests(config_dir, now_ms);
    let profile = nyx_core::interests::load(&config_dir.join(nyx_core::interests::FILE_NAME));
    let chats: Vec<String> = state(config_dir)
        .taste_events
        .into_iter()
        .rev()
        .filter(|e| e.kind == TasteKind::Chat && is_clean_chat_signal(&e.text))
        .map(|e| e.text)
        .collect();
    let posts = pw::recent_titles(&cards);
    let existing: Vec<String> = cards
        .iter()
        .filter(|c| c.kind == nyx_core::UpdateKind::Idea)
        .map(|c| c.title.clone())
        .collect();
    let games = played_games(config_dir, steam_root);
    let pc = pi::pc_lines(&cards);
    let Some(messages) = pi::idea_messages(&pi::IdeaInput {
        games: &games,
        pc: &pc,
        goals: &goals,
        topics: &profile.prompt_section(),
        memory_context: &memory.learned_insights,
        continue_learning: &memory.continue_learning,
        chats: &chats,
        posts: &posts,
        more_like: &ideas.more_like,
        turned_down: &ideas.turned_down,
        existing: &existing,
    }) else {
        return Ok(0);
    };
    with_ideas_state(config_dir, |s| s.last_run_ms = now_ms)?;
    let reply = ask(client, model, &messages)?;
    with_ideas_state(config_dir, |s| s.more_like.clear())?;
    let dedup = nyx_core::surface_dedup::SurfaceDedupLedger::load(
        &config_dir.join(nyx_core::surface_dedup::FILE_NAME),
    );
    let home_titles: Vec<String> = crate::home_center::read_snapshot(config_dir)
        .map(|snap| {
            snap.payload
                .needs_attention
                .items
                .into_iter()
                .map(|i| i.title)
                .filter(|t| !t.trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    let written: Vec<pi::MuseIdea> =
        pi::parse_ideas_with_sources(&reply, &existing, &ideas.turned_down, &chats)
            .into_iter()
            .filter(|idea| {
                !dedup.is_blocked_for(
                    nyx_core::surface_dedup::SURFACE_PULSE_IDEA,
                    &idea.title,
                    now_ms,
                ) && !home_titles
                    .iter()
                    .any(|t| nyx_core::surface_dedup::matches_text(t, &idea.title))
            })
            .collect();
    crate::pulse::add_ideas(config_dir, &written, now_ms)
}

/// The current taste note, rebuilt first when new taste events landed.
/// The taste note, rebuilt first when it is stale. The rebuild is a model
/// call, so it spends one of `day`'s calls; with none left the current note
/// stays.
fn taste_summary(
    config_dir: &Path,
    model: &str,
    client: &dyn ModelClient,
    state: &WriterState,
    cache: &mut ps::SourceCache,
    day: u64,
    now_ms: u64,
) -> String {
    let path = config_dir.join(pw::TASTE_FILE);
    let read_note = || std::fs::read_to_string(&path).unwrap_or_default();
    let current = read_note();
    if !state.taste_stale() {
        return current;
    }
    let clean_events: Vec<pw::TasteEvent> = state
        .taste_events
        .iter()
        .filter(|e| e.kind != TasteKind::Chat || is_clean_chat_signal(&e.text))
        .cloned()
        .collect();
    let Some(messages) = pw::taste_messages(&current, &clean_events) else {
        return current;
    };
    if !cache.take_call_on(day) {
        return current;
    }
    let Some(note) = ask(client, model, &messages)
        .ok()
        .and_then(|r| pw::parse_taste(&r))
    else {
        return read_note();
    };
    // Unlike can invalidate the previous note while its rebuild is in
    // flight. Don't restore a stale draft after that event was removed.
    let published = with_state(config_dir, |live| {
        if live.taste_events != state.taste_events
            || live.taste_event_ms != state.taste_event_ms
            || pw::write_atomic(&path, &note).is_err()
        {
            return false;
        }
        live.taste_built_ms = now_ms.max(state.taste_event_ms);
        true
    });
    if matches!(published, Ok(true)) {
        note
    } else {
        read_note()
    }
}

/// Starter packs with no listed source yet, plus packs that still have only
/// their lead source, so exploration does not dry up after the first seed.
fn unfollowed_starter_areas(settings: &ps::SourceSettings) -> Vec<String> {
    nyx_core::pulse_starter::PACKS
        .iter()
        .filter(|pack| {
            let followed = pack
                .sources
                .iter()
                .filter(|(kind, entry)| settings_follows(settings, *kind, entry))
                .count();
            followed <= 1
        })
        .map(|pack| pack.id.to_string())
        .collect()
}

fn settings_follows(settings: &ps::SourceSettings, kind: ps::SourceKind, entry: &str) -> bool {
    let list = match kind {
        ps::SourceKind::Reddit => &settings.subreddits,
        ps::SourceKind::GithubReleases => &settings.repos,
        ps::SourceKind::YouTube => &settings.channels,
        ps::SourceKind::Rss => &settings.feeds,
        ps::SourceKind::HackerNews | ps::SourceKind::WebSearch => return false,
    };
    list.iter().any(|have| have.eq_ignore_ascii_case(entry))
}

fn recent_area_counts(cards: &[nyx_core::UpdateCard], now_ms: u64) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for card in cards {
        if !pc::pulse_visible(card, now_ms) {
            continue;
        }
        if now_ms >= card.created_at.saturating_add(pc::TODAY_WINDOW_MS) {
            continue;
        }
        let area = pc::pulse_area(card);
        if let Some((_, n)) = counts.iter_mut().find(|(id, _)| id == &area) {
            *n += 1;
        } else {
            counts.push((area, 1));
        }
    }
    counts
        .into_iter()
        .map(|(area, n)| format!("- {area}: {n}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The source lists and per-kind switches in `app.json` (`pulseSources`),
/// or every source on when it has none. Only `pulse_auto` changes them.
pub(crate) fn source_settings(config_dir: &Path) -> ps::SourceSettings {
    std::fs::read_to_string(config_dir.join("app.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.get("pulseSources").cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn permits_related(related: &ps::Related, muted: &impl Fn(&str) -> bool) -> bool {
    !muted(&related.query) && related.topic.as_deref().is_none_or(|topic| !muted(topic))
}

/// Claim independently eligible queries. An already-scheduled URL serves
/// the same search; keep its established attribution, or fill an empty one.
fn take_related_requests(
    cache: &mut ps::SourceCache,
    settings: &ps::SourceSettings,
    scheduled: &mut Vec<SourceReq>,
    now_ms: u64,
    muted: &impl Fn(&str) -> bool,
) -> bool {
    let before = cache.related.len();
    cache.related.retain(|related| {
        if muted(&related.query) {
            return true;
        }
        // Prefer an allowed anchor over an anonymous contribution.
        let mut allowed = related
            .topics()
            .filter(|topic| topic.is_none_or(|text| !muted(text)));
        let Some(first) = allowed.next() else {
            return true;
        };
        let topic = first.or_else(|| allowed.flatten().next());
        let planned = ps::Related::untracked(related.query.clone(), topic.map(str::to_string));
        let requests = ps::related_requests(settings, std::slice::from_ref(&planned), now_ms);
        let dispatched = !requests.is_empty();
        for request in requests {
            if let Some(existing) = scheduled.iter_mut().find(|item| item.url == request.url) {
                if existing.topic.is_none() {
                    existing.topic = request.topic;
                }
            } else {
                scheduled.push(request);
            }
        }
        !dispatched
    });
    cache.related.len() != before
}

fn write_post(
    config_dir: &Path,
    model: &str,
    client: &dyn ModelClient,
    net: &dyn Net,
    state: &WriterState,
    games: &[String],
    now_ms: u64,
) -> Result<Outcome, String> {
    crate::interests::sync_periodic(config_dir, games, now_ms)?;
    let memory = sync_memory_interests(config_dir, now_ms);
    let profile = nyx_core::interests::load(&config_dir.join(nyx_core::interests::FILE_NAME));
    let cache_path = config_dir.join(ps::CACHE_FILE);
    let mut cache = ps::load_cache(&cache_path);
    // The post still goes out on the lists as they are.
    if let Err(why) = crate::pulse_auto::run(config_dir, &profile, &cache.source_bias) {
        eprintln!("pulse: sources and feed box not updated: {why}");
    }
    let taste_store = nyx_core::card_taste::load(config_dir);
    let reactions_store =
        nyx_core::reactions::load(&config_dir.join(nyx_core::reactions::FILE_NAME));
    let signals = nyx_core::card_taste::PulseSignals::from_stores(
        &profile,
        &taste_store,
        &cache.source_bias,
        &reactions_store,
        now_ms,
    );
    let mut topics =
        ps::merge_context_topics(&signals.search_topics(&profile.search_topics()), &memory);
    topics.retain(|topic| !signals.topic_is_muted(topic));
    let settings = source_settings(config_dir);
    let mut reqs = ps::requests_for(&settings, &topics, cache.runs, now_ms);
    let taste_hint = std::fs::read_to_string(config_dir.join(pw::TASTE_FILE)).unwrap_or_default();
    for req in ps::fresh_requests(&settings, &topics, &taste_hint, games, now_ms) {
        if !reqs.iter().any(|existing| existing.url == req.url) {
            reqs.push(req);
        }
    }
    let muted = |text: &str| signals.topic_is_muted(text);
    let mut probes = profile.probe_queries(nyx_core::interests::PROBE_MAX);
    probes.retain(|related| permits_related(related, &muted));
    for req in ps::related_requests(&settings, &probes, now_ms) {
        if !reqs.iter().any(|existing| existing.url == req.url) {
            reqs.push(req);
        }
    }
    // Includes searches from taste and game context, not only topic rotation.
    reqs.retain(|req| req.topic.as_deref().is_none_or(|topic| !muted(topic)));
    let day = ps::local_day(now_ms, state.utc_offset_min);
    if cache.calls_on(day) >= ps::SUMMARY_CALLS_PER_DAY {
        return Ok(Outcome::Nothing(BUDGET_USED.into()));
    }
    // Clicks after this claim belong to the next scan, even when they
    // repeat a query this scan just took.
    update_source_cache(&cache_path, |latest| {
        let changed = take_related_requests(latest, &settings, &mut reqs, now_ms, &muted);
        ((), changed)
    })?;
    if reqs.is_empty() {
        return Ok(Outcome::Nothing(NOTHING_TO_READ.into()));
    }
    let got = ps::gather(&reqs, &mut cache, now_ms, &mut |req, have| {
        net.source(req, have)
    });
    cache.last_run_ms = now_ms;
    // Every check moves the topic rotation on, posted or not, so the same
    // searches never repeat run after run.
    cache.runs = cache.runs.saturating_add(1);
    let ranked = ps::rank_with(
        &got.items,
        &profile,
        &cache.source_bias,
        &cache.source_posts,
        now_ms,
    );
    let cards = crate::pulse::cards(config_dir)?;
    let posted_urls: Vec<String> = cards.iter().flat_map(|c| c.citations.clone()).collect();
    let posted_titles: Vec<String> = cards.iter().map(|c| c.title.clone()).collect();
    let mut shown_areas: Vec<String> = cards
        .iter()
        .filter(|c| {
            pc::pulse_visible(c, now_ms)
                && now_ms < c.created_at.saturating_add(pc::TODAY_WINDOW_MS)
        })
        .map(pc::pulse_area)
        .collect();
    shown_areas.sort();
    shown_areas.dedup();
    let explore_areas = unfollowed_starter_areas(&settings);
    let picks = ps::pick_new_mixed(
        &ranked,
        &cache,
        &posted_urls,
        &posted_titles,
        &shown_areas,
        &explore_areas,
    );
    if picks.is_empty() {
        save_scan_cache(&cache_path, cache)?;
        return Ok(Outcome::Nothing(nyx_core::update_feed::HONEST_EMPTY.into()));
    }
    let mut taste = taste_summary(config_dir, model, client, state, &mut cache, day, now_ms);
    let liked = signals.writer_line();
    if !liked.is_empty() {
        taste = format!("{}\n{liked}", taste.trim()).trim().to_string();
    }
    if !cache.take_call_on(day) {
        save_scan_cache(&cache_path, cache)?;
        return Ok(Outcome::Nothing(BUDGET_USED.into()));
    }
    let mut research = pw::research_from(&picks);
    let pages = read_pages(net, &mut research);
    let recent = pw::recent_titles(&cards);
    let mut topics_section = profile.prompt_section();
    let mem_section = memory.prompt_section();
    if !mem_section.is_empty() {
        if !topics_section.is_empty() {
            topics_section.push_str("\n\n");
        }
        topics_section.push_str(&mem_section);
    }
    let recent_areas = recent_area_counts(&cards, now_ms);
    if !recent_areas.is_empty() {
        if !topics_section.is_empty() {
            topics_section.push_str("\n\n");
        }
        topics_section.push_str("Areas posted in the last day:\n");
        topics_section.push_str(&recent_areas);
    }
    let messages = pw::writer_messages(&pw::WriterInput {
        prompt: state.prompt_or_default(),
        taste: &taste,
        topics: &topics_section,
        recent_titles: &recent,
        research: &research,
    });
    let reply = match ask(client, model, &messages) {
        Ok(reply) => reply,
        Err(err) => {
            save_scan_cache(&cache_path, cache)?;
            return Err(err);
        }
    };
    let written = match pw::parse_written(&reply, &research, &recent) {
        Ok(written) => written,
        Err(why) => {
            if why == pw::SKIPPED {
                // Model explicitly skipped these items: don't repeat them.
                ps::mark_seen(&mut cache, &picks);
            }
            save_scan_cache(&cache_path, cache)?;
            return Ok(Outcome::Nothing(why));
        }
    };
    let mut card = pw::post_card(&written, &research, now_ms, state.utc_offset_min);
    card.pulse.image_urls = cache_gallery(config_dir, net, &written.cites, &research, &pages);
    let id = card.id.clone();
    crate::pulse::add_post(config_dir, card)?;
    let used: Vec<ps::Ranked> = picks
        .into_iter()
        .filter(|p| {
            written
                .cites
                .iter()
                .any(|c| ps::canonical_url(c) == ps::canonical_url(&p.item.url))
        })
        .collect();
    ps::mark_seen(&mut cache, &used);
    cache.mark_source_posts(&used);
    save_scan_cache(&cache_path, cache)?;
    Ok(Outcome::Posted(id))
}

/// One page read before writing: its URL and the gallery images it names.
/// A read that failed is kept with no images, so it is not asked again.
type PageRead = (String, Vec<String>);

/// Read the top [`pw::PAGE_READS`] items' own pages and discussion comments
/// before writing, so the writer has full article text and community context.
fn read_pages(net: &dyn Net, research: &mut [pw::Research]) -> Vec<PageRead> {
    if nyx_core::offline::enabled() {
        return Vec::new();
    }
    let mut read = Vec::new();
    for item in research.iter_mut().take(pw::PAGE_READS) {
        let url = item.url.clone();
        let gallery = match net.page(&url) {
            Ok(html) => {
                pw::add_page(item, &pc::page_context(&html, pw::PAGE_TEXT_CHARS));
                pc::gallery_images(&html, &url)
            }
            Err(_) => Vec::new(),
        };
        if let Some(comment_url) = item.discussion_url.clone() {
            let is_hn = comment_url.starts_with("https://hn.algolia.com/");
            let req = SourceReq {
                kind: if is_hn {
                    ps::SourceKind::HackerNews
                } else {
                    ps::SourceKind::Reddit
                },
                url: comment_url,
                name: item.source.clone(),
                topic: None,
            };
            if let Fetched::Body { body, .. } = net.source(&req, None) {
                let comments = if is_hn {
                    ps::extract_hn_comments(&body, 5)
                } else {
                    ps::extract_reddit_comments(&body, 5)
                };
                pw::add_comments(item, &comments);
            }
        }
        read.push((url, gallery));
    }
    read
}

/// A post's images, downloaded once into the local cache: first the cited
/// items' own feed images (a video thumbnail, a feed's media, a Reddit
/// preview), then the first cited page's gallery, without repeats and at
/// most `pc::GALLERY_MAX`. A page read before writing is not read again; a
/// first cite outside those pages is read here. Returns the image URLs that
/// are cached; the page shows those files and never loads the image from its
/// site.
fn cache_gallery(
    config_dir: &Path,
    net: &dyn Net,
    cites: &[String],
    research: &[pw::Research],
    pages: &[PageRead],
) -> Vec<String> {
    let Some(page_url) = cites.first() else {
        return Vec::new();
    };
    let mut wanted: Vec<String> = cites
        .iter()
        .flat_map(|cite| {
            research
                .iter()
                .filter(|r| ps::canonical_url(&r.url) == ps::canonical_url(cite))
                .flat_map(|r| r.images.iter().cloned())
        })
        .collect();
    match pages
        .iter()
        .find(|(url, _)| ps::canonical_url(url) == ps::canonical_url(page_url))
    {
        Some((_, gallery)) => wanted.extend(gallery.iter().cloned()),
        None if nyx_core::offline::enabled() => {}
        None => {
            if let Ok(html) = net.page(page_url) {
                wanted.extend(pc::gallery_images(&html, page_url));
            }
        }
    }
    let mut seen = HashSet::new();
    wanted.retain(|url| seen.insert(url.clone()));
    let dir = images_dir(config_dir);
    let mut kept = Vec::new();
    for url in wanted {
        if kept.len() >= pc::GALLERY_MAX {
            break;
        }
        let file = dir.join(pc::image_cache_name(&url));
        if file.is_file() {
            // Fresh again, so a prune before the post lands keeps it.
            let _ = std::fs::File::options()
                .write(true)
                .open(&file)
                .and_then(|f| f.set_modified(SystemTime::now()));
        } else {
            let Ok(bytes) = net.image(&url) else {
                continue;
            };
            // The minimum size skips tracking pixels and spacers.
            if !pc::image_bytes_ok(&bytes) || !store_image(config_dir, &url, &bytes) {
                continue;
            }
        }
        kept.push(url);
    }
    kept
}

/// Feed synthesis model call at `"medium"` effort, no tools or hosted search.
fn ask(
    client: &dyn ModelClient,
    model: &str,
    messages: &[(String, String)],
) -> Result<String, String> {
    ask_with_effort(client, model, "pulse-writer", "medium", messages)
}

/// [`ask`] under another conversation id, for other background writers.
pub(crate) fn ask_as(
    client: &dyn ModelClient,
    model: &str,
    conversation_id: &str,
    messages: &[(String, String)],
) -> Result<String, String> {
    ask_with_effort(
        client,
        model,
        conversation_id,
        nyx_core::BACKGROUND_EFFORT,
        messages,
    )
}

fn ask_with_effort(
    client: &dyn ModelClient,
    model: &str,
    conversation_id: &str,
    effort: &str,
    messages: &[(String, String)],
) -> Result<String, String> {
    let req = ResponsesRequest {
        text_format: None,
        model: model.to_string(),
        effort: Some(effort.to_string()),
        input: messages
            .iter()
            .map(|(role, text)| InputItem::Message {
                role: role.clone(),
                content: vec![ContentPart::InputText(text.clone())],
            })
            .collect(),
        conversation_id: conversation_id.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: Some(Duration::from_secs(120)),
    };
    let out = client
        .stream(&req, &CancelToken::new(), &mut |_| {})
        .map_err(|e| e.to_string())?;
    let text = out.text.trim().to_string();
    if text.is_empty() {
        return Err("the model sent an empty reply".into());
    }
    Ok(text)
}

/// The background clock: checks every minute (or when woken) and runs the
/// writer when it is due. The writer skips without a sign-in; digests run
/// either way. Nothing runs with Pulse off.
pub fn start(
    config_dir: PathBuf,
    client: impl Fn() -> Result<(Box<dyn ModelClient>, String), String> + Send + 'static,
) {
    std::thread::spawn(move || {
        let mut just_opened = true;
        loop {
            tick(&config_dir, &client, just_opened, nyx_core::now_ms());
            just_opened = false;
            let (flag, cv) = &WAKE;
            let woke = flag.lock().unwrap_or_else(|e| e.into_inner());
            let (mut woke, _) = cv
                .wait_timeout_while(woke, TICK, |w| !*w)
                .unwrap_or_else(|e| e.into_inner());
            *woke = false;
        }
    });
}

fn tick(
    config_dir: &Path,
    client: &impl Fn() -> Result<(Box<dyn ModelClient>, String), String>,
    just_opened: bool,
    now: u64,
) {
    if !crate::capabilities::current().pulse {
        return;
    }
    if now.saturating_sub(LAST_PRUNE_MS.load(Ordering::Relaxed)) >= PRUNE_EVERY_MS {
        LAST_PRUNE_MS.store(now, Ordering::Relaxed);
        prune_images(config_dir, now);
    }
    post_recovered(config_dir, now);
    fill_images(config_dir, net().as_ref(), now);
    let state = state(config_dir);
    let quiet = quiet_now(config_dir, &state, now);
    crate::pulse_weather::tick(config_dir, now, just_opened, quiet);
    #[cfg(desktop)]
    crate::pulse_models::discovery::tick(config_dir, now, quiet);
    let writer = if pw::writer_due(&state, now, just_opened, quiet) {
        client().ok()
    } else {
        None
    };
    let last = LAST_DIGESTS_MS.load(Ordering::Relaxed);
    let digests = writer.is_some()
        || ((last > now || ps::check_due(last, now, DIGESTS_EVERY_MS, just_opened))
            && crate::pulse_digests::ready(config_dir, now));
    if !digests {
        return;
    }
    one_run(|| {
        if let Some((client, model)) = writer {
            let games = played_games(config_dir, nyx_core::steam::detect_root().as_deref());
            let _ = run_once_with_games(
                config_dir,
                &model,
                client.as_ref(),
                net().as_ref(),
                &games,
                now,
            );
            let _ = run_ideas(config_dir, &model, client.as_ref(), now);
        }
        LAST_DIGESTS_MS.store(now, Ordering::Relaxed);
        let _ = crate::pulse_digests::run_due(config_dir, now);
    });
    post_recovered(config_dir, now);
}

/// One card per store in `config_dir` that would not load and was moved
/// aside. Notes for files elsewhere, or for a copy already gone (a scratch
/// folder), are dropped. A note the feed can't take yet waits for the next
/// tick.
fn post_recovered(config_dir: &Path, now_ms: u64) {
    for r in nyx_core::recovered::drain() {
        if !r.path.starts_with(config_dir) || !r.aside.exists() {
            continue;
        }
        let card = nyx_core::recovered_card(&r, now_ms);
        if crate::pulse::add_post(config_dir, card).is_err() {
            nyx_core::recovered::note(&r.path, &r.aside, r.restored);
        }
    }
}

/// Runs `run` unless a run is already going. The flag clears even when `run`
/// panics, so one bad pass never stops every later tick.
fn one_run(run: impl FnOnce()) {
    let Some(_running) = crate::local_engine::Busy::claim(&RUNNING) else {
        return;
    };
    run();
}

/// Quiet hours as saved in Settings → Behavior, on the person's clock. No
/// quiet hours saved, or no clock reported yet, means not quiet.
fn quiet_now(config_dir: &Path, state: &WriterState, now_ms: u64) -> bool {
    let behavior = crate::settings::load(config_dir).behavior;
    if behavior.quiet_start.is_empty() || behavior.quiet_end.is_empty() {
        return false;
    }
    state.utc_offset_min.is_some_and(|offset| {
        nyx_core::quiet_hours_active(
            &pw::local_hm(now_ms, offset),
            &behavior.quiet_start,
            &behavior.quiet_end,
        )
    })
}

/// The live network, or the loopback mock when [`NET_ENV`] names one.
pub(crate) fn net() -> Box<dyn Net> {
    match nyx_core::brand::env_var_compat("NYX_SHELL_PULSE_NET", NET_ENV)
        .and_then(|raw| LoopbackNet::new(&raw))
    {
        Some(mock) => Box::new(mock),
        None => Box::new(LiveNet),
    }
}

/// Every fetch goes to `{base}/pulse/{source|page|image}?url=…` on a
/// loopback server instead of the internet.
pub struct LoopbackNet {
    base: String,
}

impl LoopbackNet {
    pub fn new(raw: &str) -> Option<Self> {
        let base = raw.trim().trim_end_matches('/');
        let host = base.strip_prefix("http://")?.split(['/', ':']).next()?;
        matches!(host, "127.0.0.1" | "localhost").then(|| Self {
            base: base.to_string(),
        })
    }

    fn get(&self, kind: &str, url: &str) -> Result<Vec<u8>, FetchErr> {
        let at = format!("{}/pulse/{kind}?url={}", self.base, ps::query_value(url));
        let resp = http::agent(http::Opts {
            overall: Some(FETCH_TIMEOUT),
            ..Default::default()
        })
        .get(&at)
        .call()?;
        let mut buf = Vec::new();
        resp.into_reader()
            .take(SOURCE_CAP)
            .read_to_end(&mut buf)
            .map_err(|e| FetchErr::Later(e.to_string()))?;
        Ok(buf)
    }
}

impl Net for LoopbackNet {
    fn source(&self, req: &SourceReq, _have: Option<&CacheEntry>) -> Fetched {
        match self.get("source", &req.url) {
            Ok(body) => Fetched::Body {
                body: String::from_utf8_lossy(&body).into_owned(),
                etag: None,
                last_modified: None,
            },
            Err(why) => Fetched::Failed(why.into()),
        }
    }

    fn page(&self, url: &str) -> Result<String, String> {
        self.get("page", url)
            .map(|body| String::from_utf8_lossy(&body).into_owned())
            .map_err(String::from)
    }

    fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
        self.get("image", url)
    }
}

/// One fetched body: status, bytes, ETag and Last-Modified.
struct Got {
    status: u16,
    body: Vec<u8>,
    etag: Option<String>,
    last_modified: Option<String>,
}

/// Whether a page answer is a web page worth reading: a 2xx status and, when
/// the site names one, an HTML content type. An image, a PDF or an error
/// page is not, so its bytes are never read as an article.
fn page_answer_ok(status: u16, content_type: Option<&str>) -> Result<(), String> {
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    match content_type.map(|t| {
        t.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    }) {
        Some(t) if !t.is_empty() && t != "text/html" && t != "application/xhtml+xml" => {
            Err("not a web page".into())
        }
        _ => Ok(()),
    }
}

/// Public pages over plain HTTP(S): every hop is checked as a public URL and
/// dialed through the public-only resolver, and the egress policy sees it.
pub struct LiveNet;

impl LiveNet {
    fn agent() -> http::Agent {
        http::agent(http::Opts {
            redirects: 0,
            overall: Some(FETCH_TIMEOUT),
            public_only: true,
            ..Default::default()
        })
    }

    /// `html_only` refuses a page answer that is not a web page before its
    /// body is read ([`page_answer_ok`]).
    fn get(
        url: &str,
        accept: &str,
        data: &[hx::DataClass],
        have: Option<&CacheEntry>,
        cap: u64,
        html_only: bool,
    ) -> Result<Got, FetchErr> {
        let mut url = url.to_string();
        for hop in 0..=REDIRECTS_MAX {
            if !nyx_core::public_http_url(&url) {
                return Err(FetchErr::Gone("not a public address".into()));
            }
            if nyx_core::pulse_print3d::outbound_only(&url) {
                return Err(FetchErr::Gone(
                    "this site is only available as an outbound search link".into(),
                ));
            }
            hx::guard_quiet(
                &nyx_agent::perm::config_dir(),
                &hx::EgressReq::new(&url, data),
            )
            .map_err(FetchErr::Later)?;
            let mut call = Self::agent()
                .get(&url)
                .header("user-agent", nyx_agent::USER_AGENT)
                .header("accept", accept);
            if hop == 0 {
                if let Some(entry) = have {
                    if let Some(etag) = entry.etag.as_deref() {
                        call = call.header("if-none-match", etag);
                    }
                    if let Some(when) = entry.last_modified.as_deref() {
                        call = call.header("if-modified-since", when);
                    }
                }
            }
            let resp = call.call()?;
            let status = resp.status();
            if (300..400).contains(&status) && status != 304 {
                match resp.header("location") {
                    Some(loc) => {
                        url = redirect_target(&url, loc);
                        continue;
                    }
                    None => return Err(FetchErr::Gone(format!("HTTP {status}"))),
                }
            }
            if html_only {
                page_answer_ok(status, resp.header("content-type")).map_err(FetchErr::Gone)?;
            }
            let etag = resp.header("etag").map(str::to_string);
            let modified = resp.header("last-modified").map(str::to_string);
            let mut buf = Vec::new();
            resp.into_reader()
                .take(cap)
                .read_to_end(&mut buf)
                .map_err(|_| FetchErr::Later("timed out or dropped".into()))?;
            return Ok(Got {
                status,
                body: buf,
                etag,
                last_modified: modified,
            });
        }
        Err(FetchErr::Gone("too many redirects".into()))
    }
}

/// A redirect's `Location` read against the URL that sent it, as a browser
/// does (RFC 3986): absolute, protocol-relative (`//host/path`), from the
/// host (`/path`), a new query, or beside the sender (`v2/feed.xml`). Every
/// hop is checked again before it is fetched.
fn redirect_target(from: &str, location: &str) -> String {
    if location.starts_with("https://") || location.starts_with("http://") {
        return location.to_string();
    }
    let (scheme, rest) = from.split_once("://").unwrap_or(("https", from));
    if let Some(elsewhere) = location.strip_prefix("//") {
        return format!("{scheme}://{elsewhere}");
    }
    let (host, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let path = match tail.split(['?', '#']).next() {
        Some(p) if !p.is_empty() => p,
        _ => "/",
    };
    if location.starts_with('?') {
        return format!("{scheme}://{host}{path}{location}");
    }
    let joined = if location.starts_with('/') {
        location.to_string()
    } else {
        format!("{}{location}", &path[..=path.rfind('/').unwrap_or(0)])
    };
    format!("{scheme}://{host}{}", without_dot_segments(&joined))
}

/// `/a/./b/../c?x` → `/a/c?x`: the dot segments of a joined redirect path.
fn without_dot_segments(target: &str) -> String {
    let (path, after) = target.split_at(target.find(['?', '#']).unwrap_or(target.len()));
    let mut kept: Vec<&str> = Vec::new();
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    for (i, part) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        match *part {
            "." => {
                if last {
                    kept.push("");
                }
            }
            ".." => {
                kept.pop();
                if last {
                    kept.push("");
                }
            }
            other => kept.push(other),
        }
    }
    format!("/{}{after}", kept.join("/"))
}

impl Net for LiveNet {
    fn source(&self, req: &SourceReq, have: Option<&CacheEntry>) -> Fetched {
        // A topic search carries the person's topic, so it goes as chat text.
        let data: &[hx::DataClass] = if req.topic.is_some() {
            &[hx::DataClass::Chat]
        } else {
            &[]
        };
        let accept = "application/json, application/atom+xml, application/rss+xml, application/xml;q=0.9, text/html;q=0.8, */*;q=0.5";
        match Self::get(&req.url, accept, data, have, SOURCE_CAP, false) {
            Ok(got) if got.status == 304 => Fetched::NotModified,
            Ok(got) => Fetched::Body {
                body: String::from_utf8_lossy(&got.body).into_owned(),
                etag: got.etag,
                last_modified: got.last_modified,
            },
            Err(why) => Fetched::Failed(why.into()),
        }
    }

    fn page(&self, url: &str) -> Result<String, String> {
        let got = Self::get(url, "text/html", &[], None, PAGE_CAP, true)?;
        Ok(String::from_utf8_lossy(&got.body).into_owned())
    }

    fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
        let cap = pc::IMAGE_MAX_BYTES as u64 + 1;
        Ok(Self::get(
            url,
            "image/webp,image/png,image/jpeg",
            &[],
            None,
            cap,
            false,
        )?
        .body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::{ClientError, StreamEvent, TurnOutput};
    use std::sync::Mutex as StdMutex;

    #[test]
    fn a_panicking_run_never_stops_later_ticks() {
        let panicked = std::panic::catch_unwind(|| one_run(|| panic!("a bad pass")));
        assert!(panicked.is_err());
        assert!(!RUNNING.load(std::sync::atomic::Ordering::SeqCst));
        let mut ran = false;
        one_run(|| ran = true);
        assert!(ran, "the next tick runs");
        assert!(!RUNNING.load(std::sync::atomic::Ordering::SeqCst));
    }

    const NOW: u64 = 1_800_000_000_000;
    /// Wednesday 2026-11-11 08:00 UTC.
    const WED_8AM: u64 = 1_794_384_000_000;

    fn no_client() -> Result<(Box<dyn ModelClient>, String), String> {
        Err("Sign in to Grok.".into())
    }

    fn briefs(config: &Path) -> Vec<nyx_core::UpdateCard> {
        crate::pulse::cards(config)
            .expect("cards")
            .into_iter()
            .filter(|c| c.source_id.starts_with("day-brief:"))
            .collect()
    }

    #[test]
    fn digests_post_without_a_model_client() {
        let d = dirs("no-client");
        note_offset_min(&d.config, 0).expect("clock");
        let mut seed = nyx_core::automation_done_card(
            "backup:weekly",
            "Weekly backup finished",
            "Saved 12 GB.",
            WED_8AM - 60_000,
        );
        seed.source_id = "backup:weekly".into();
        store(&d.config, &[seed]);

        tick(&d.config, &no_client, true, WED_8AM);
        let posted = briefs(&d.config);
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0].title, "Start my day");
        let details = posted[0].details.clone().unwrap_or_default();
        assert!(details.contains("Weekly backup finished"), "{details}");
        assert_eq!(state(&d.config).last_run_ms, 0, "the writer stays due");
    }

    #[test]
    fn digests_keep_their_own_clock_and_quiet_hours() {
        let d = dirs("digest-clock");
        note_offset_min(&d.config, 0).expect("clock");
        std::fs::write(
            d.config.join(crate::settings::FILE),
            r#"{"behavior":{"quietStart":"01:00","quietEnd":"06:00"}}"#,
        )
        .expect("shell.json");
        tick(&d.config, &no_client, true, WED_8AM - 5 * 3_600_000);
        assert!(crate::pulse::cards(&d.config).expect("cards").is_empty());

        // Another app holds the lease: the check waits for the next tick.
        let lease = nyx_core::scheduler_lease::SchedulerLease {
            owner: nyx_core::scheduler_lease::LeaseOwner::Cabin,
            pid: 1,
            beat_ms: WED_8AM - 60_000,
        };
        nyx_core::scheduler_lease::write_lease(&d.config, &lease).expect("lease");
        tick(&d.config, &no_client, false, WED_8AM - 60_000);
        assert!(briefs(&d.config).is_empty());
        std::fs::remove_file(nyx_core::scheduler_lease::lease_path(&d.config)).expect("lease");

        // The writer ran a minute ago, so only the digest clock is due.
        with_state(&d.config, |s| s.last_run_ms = WED_8AM - 60_000).expect("state");
        tick(&d.config, &no_client, false, WED_8AM);
        assert_eq!(briefs(&d.config).len(), 1);

        let forget = || {
            store(&d.config, &[]);
            std::fs::remove_file(d.config.join(nyx_core::day_brief::FILE_NAME)).expect("day");
        };
        forget();
        tick(&d.config, &no_client, false, WED_8AM + 60_000);
        assert!(briefs(&d.config).is_empty(), "not due a minute later");
        tick(&d.config, &no_client, false, WED_8AM + 15 * 60_000);
        assert_eq!(briefs(&d.config).len(), 1);
    }

    #[test]
    fn a_set_aside_file_gets_one_card() {
        let d = dirs("recovered");
        note_offset_min(&d.config, 0).expect("clock");
        let hub = d.config.join("hub-state.json");
        std::fs::write(&hub, "{not json").expect("hub state");
        assert!(nyx_core::load_hub_state(&hub).is_none());
        let aside = std::fs::read_dir(&d.config)
            .expect("dir")
            .flatten()
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().contains("hub-state.json.corrupt-"))
            .expect("kept copy");
        let other = dirs("recovered-elsewhere");
        let elsewhere = other.config.join("app.json");
        std::fs::write(&elsewhere, "{not json").expect("other file");
        nyx_core::recovered::quarantine(&elsewhere, nyx_core::recovered::RESTORED_DEFAULTS)
            .expect("moved");
        let scratch = d.config.join("amr-trial-1").join("note.md");
        nyx_core::recovered::note(&scratch, &scratch, nyx_core::recovered::LEFT_OUT);

        tick(&d.config, &no_client, true, WED_8AM);
        tick(&d.config, &no_client, false, WED_8AM + 60_000);
        let page = crate::pulse::load(&d.config, None, WED_8AM + 60_000).expect("page");
        let shown: Vec<_> = page
            .feed
            .iter()
            .filter(|p| p.title.ends_with("was unreadable"))
            .collect();
        assert_eq!(shown.len(), 1, "{:?}", page.feed);
        assert_eq!(shown[0].title, "Hub pairing file was unreadable");
        assert_eq!(shown[0].source, "Recovered file");
        assert_eq!(
            shown[0].summary,
            format!(
                "Restored defaults, kept a copy at {}.",
                nyx_core::recovered::home_short(&aside)
            )
        );
    }

    /// Replies in order; records each request's text.
    struct Script {
        replies: StdMutex<Vec<String>>,
        seen: StdMutex<Vec<String>>,
    }

    impl Script {
        fn new(replies: &[&str]) -> Self {
            Self {
                replies: StdMutex::new(replies.iter().rev().map(|r| r.to_string()).collect()),
                seen: StdMutex::new(Vec::new()),
            }
        }
    }

    impl ModelClient for Script {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            _sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            assert!(req.tools.is_empty() && !req.hosted_search);
            let text: String = req.input.iter().map(nyx_agent::message_text).collect();
            self.seen.lock().unwrap().push(text);
            let reply = self
                .replies
                .lock()
                .unwrap()
                .pop()
                .expect("a scripted reply");
            Ok(TurnOutput {
                text: reply,
                ..Default::default()
            })
        }
    }

    const HN: &str = r#"{"hits":[{"title":"Rust 1.99 ships async closures","url":"https://blog.rust-lang.org/2026/10/20/Rust-1.99.html","points":420,"created_at_i":1799990000,"objectID":"1"}]}"#;

    /// An RGB JPEG drawn by `px`.
    fn jpeg(w: u32, h: u32, quality: u8, px: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(px(x, y)));
        let mut out = Vec::new();
        img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut out, quality,
        ))
        .expect("jpeg");
        out
    }

    /// The page's hero image: a real 256×256 JPEG of noise, well over
    /// `pc::IMAGE_MIN_BYTES` and small enough to be cached as is.
    static FIXTURE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
        let noise = |x: u32, y: u32, c: u32| {
            let mut v = (x * 7919 + y * 104_729 + c * 1_299_709) ^ 0x9E37_79B9;
            v ^= v << 13;
            v ^= v >> 17;
            v ^= v << 5;
            v.to_le_bytes()[0]
        };
        jpeg(256, 256, 90, |x, y| {
            [noise(x, y, 0), noise(x, y, 1), noise(x, y, 2)]
        })
    });

    struct FakeNet;

    impl Net for FakeNet {
        fn source(&self, req: &SourceReq, _have: Option<&CacheEntry>) -> Fetched {
            if req.url.contains("hn.algolia.com") {
                Fetched::Body {
                    body: HN.into(),
                    etag: None,
                    last_modified: None,
                }
            } else {
                Fetched::Failed("offline".into())
            }
        }

        fn page(&self, _url: &str) -> Result<String, String> {
            Ok(r#"<meta property="og:image" content="https://blog.rust-lang.org/hero.jpg"><img src="/logo.png" width="900">"#.into())
        }

        fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
            assert_eq!(url, "https://blog.rust-lang.org/hero.jpg");
            Ok(FIXTURE.clone())
        }
    }

    struct Dirs {
        config: PathBuf,
        _guard: nyx_agent::perm::ConfigGuard,
    }

    fn dirs(name: &str) -> Dirs {
        let config = std::env::temp_dir().join(format!(
            "grokhub-shell-feed-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&config);
        std::fs::create_dir_all(&config).expect("cfg");
        let guard = nyx_agent::perm::ConfigGuard::set(&config);
        let mut profile = nyx_core::interests::InterestProfile::default();
        profile.add("rust", nyx_core::interests::InterestSource::Explicit, NOW);
        std::fs::write(
            config.join(nyx_core::interests::FILE_NAME),
            serde_json::to_string(&profile).expect("json"),
        )
        .expect("interests");
        Dirs {
            config,
            _guard: guard,
        }
    }

    const POST: &str = r#"{"title":"Async closures are stable in Rust 1.99","snippet":"Rust 1.99 makes [async closures stable](https://blog.rust-lang.org/2026/10/20/Rust-1.99.html), per [a rumor](https://made-up.example/x).","icon":"🦀","why":"You follow Rust."}"#;

    #[test]
    fn related_claims_only_scheduled_queries_and_uses_both_mute_fields() {
        let mut cache = ps::SourceCache::default();
        cache.queue_related("paper storage", Some("muted topic"));
        cache.queue_related("muted topic weekly", None);
        cache.queue_related("greenhouse design", Some("gardening"));
        cache.queue_related("bread starter", None);
        let mut requests = Vec::new();
        let muted = |text: &str| text.contains("muted topic");
        let mut settings = ps::SourceSettings {
            hacker_news: false,
            reddit: false,
            web_search: false,
            ..Default::default()
        };
        assert!(!take_related_requests(
            &mut cache,
            &settings,
            &mut requests,
            NOW,
            &muted
        ));
        assert_eq!(cache.related.len(), 4);
        settings.hacker_news = true;
        assert!(take_related_requests(
            &mut cache,
            &settings,
            &mut requests,
            NOW,
            &muted
        ));
        assert_eq!(requests.len(), 2);
        assert_eq!(
            cache
                .related
                .iter()
                .map(|r| r.query.as_str())
                .collect::<Vec<_>>(),
            ["paper storage", "muted topic weekly"]
        );
    }

    #[test]
    fn scheduled_duplicate_fulfills_the_queue_without_another_fetch() {
        let settings = ps::SourceSettings {
            hacker_news: true,
            reddit: false,
            web_search: false,
            ..Default::default()
        };
        let mut cache = ps::SourceCache::default();
        cache.queue_related_for_card("card-a", "forecast notes", Some("muted"));
        cache.queue_related_for_card("card-b", "forecast notes", Some("public transit"));
        let existing = ps::Related::untracked("forecast notes".into(), None);
        let mut planned = ps::related_requests(&settings, &[existing], NOW);
        assert_eq!(planned.len(), 1);

        assert!(take_related_requests(
            &mut cache,
            &settings,
            &mut planned,
            NOW,
            &|text| text == "muted"
        ));
        assert!(cache.related.is_empty());
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].topic.as_deref(), Some("public transit"));

        cache.queue_related_for_card("card-b", "forecast notes", Some("new anchor"));
        assert!(take_related_requests(
            &mut cache,
            &settings,
            &mut planned,
            NOW,
            &|_| false
        ));
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].topic.as_deref(), Some("public transit"));
        assert!(cache.related.is_empty());
    }

    #[test]
    fn unlike_invalidates_the_taste_note_and_defeats_a_stale_rebuild() {
        let d = dirs("retract-taste");
        let title = "An   older favorite";
        let mut before = with_state(&d.config, |s| {
            s.note_taste(TasteKind::Love, title, NOW - 2);
            s.note_taste(TasteKind::Discuss, "Rust release notes", NOW - 1);
            s.taste_built_ms = NOW;
            s.clone()
        })
        .unwrap();
        let path = d.config.join(pw::TASTE_FILE);
        std::fs::write(&path, "The old favorite still appears in the summary.").unwrap();

        retract_love(&d.config, title, NOW + 1).unwrap();
        assert!(!path.exists());
        let after = state(&d.config);
        assert!(after.taste_stale());
        assert_eq!(after.taste_events.len(), 1);
        assert_eq!(after.taste_events[0].kind, TasteKind::Discuss);

        // A scan that took its input before Unlike may finish after it.
        before.taste_built_ms = 0;
        let old_client = Script::new(&["The old favorite still appears in the summary."]);
        let mut cache = ps::SourceCache::default();
        assert!(taste_summary(
            &d.config,
            "grok-test",
            &old_client,
            &before,
            &mut cache,
            1,
            NOW + 2
        )
        .is_empty());
        assert_eq!(old_client.seen.lock().unwrap().len(), 1);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&d.config);
    }

    #[test]
    fn feedback_recorded_during_fetch_survives_the_writer_cache_save() {
        struct FeedbackDuringFetch {
            path: PathBuf,
            wrote_feedback: AtomicBool,
        }

        impl Net for FeedbackDuringFetch {
            fn source(&self, req: &SourceReq, have: Option<&CacheEntry>) -> Fetched {
                if !self.wrote_feedback.swap(true, Ordering::SeqCst) {
                    update_source_cache(&self.path, |cache| {
                        cache.nudge_source("Rust Blog", -1);
                        cache.queue_related("Rust async closures", Some("rust"));
                        cache.note_place(ps::SourceKind::Reddit, "rust");
                        ((), true)
                    })
                    .expect("click can save while the scan is fetching");
                }
                FakeNet.source(req, have)
            }

            fn page(&self, url: &str) -> Result<String, String> {
                FakeNet.page(url)
            }

            fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
                FakeNet.image(url)
            }
        }

        let d = dirs("feedback-during-fetch");
        let net = FeedbackDuringFetch {
            path: d.config.join(ps::CACHE_FILE),
            wrote_feedback: AtomicBool::new(false),
        };
        update_source_cache(&net.path, |cache| {
            cache.nudge_source("Rust Blog", 2);
            ((), true)
        })
        .unwrap();
        let outcome = run_once(&d.config, "grok-test", &Script::new(&[POST]), &net, NOW).unwrap();
        assert!(matches!(outcome, Outcome::Posted(_)));
        let after = ps::load_cache(&net.path);
        assert_eq!(after.source_bias.get("Rust Blog"), Some(&1));
        assert_eq!(after.related.len(), 1);
        assert_eq!(after.related[0].query, "Rust async closures");
        assert_eq!(after.places.len(), 1);
        assert_eq!(after.places[0].hits, 1);
        assert_eq!(after.runs, 1);
        assert_eq!(after.summary_calls, 1);
        assert!(!after.seen.is_empty());
        let _ = std::fs::remove_dir_all(&d.config);
    }

    #[test]
    fn a_run_writes_one_post_with_checked_cites_and_a_cached_image() {
        let d = dirs("post");
        with_state(&d.config, |s| {
            s.save_prompt("Only Rust news, please.");
            s.note_taste(TasteKind::Love, "Rust 1.98 notes", NOW - 1);
        })
        .expect("state");
        let client = Script::new(&["They love Rust release notes.", POST]);
        let out = run_once(&d.config, "grok-test", &client, &FakeNet, NOW).expect("run");
        let Outcome::Posted(id) = out else {
            panic!("{out:?}");
        };

        let seen = client.seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "taste rebuild, then the post");
        assert!(
            seen[0].contains("- Loved a post: Rust 1.98 notes"),
            "{}",
            seen[0]
        );
        assert!(seen[1].contains("Only Rust news, please."), "{}", seen[1]);
        assert!(
            seen[1].contains("They love Rust release notes."),
            "{}",
            seen[1]
        );
        assert!(
            seen[1].contains("https://blog.rust-lang.org/2026/10/20/Rust-1.99.html"),
            "{}",
            seen[1]
        );

        let cards = crate::pulse::cards(&d.config).expect("cards");
        let card = cards.iter().find(|c| c.id == id).expect("posted");
        assert_eq!(card.title, "Async closures are stable in Rust 1.99");
        assert_eq!(
            card.body.as_deref(),
            Some("Rust 1.99 makes [async closures stable](https://blog.rust-lang.org/2026/10/20/Rust-1.99.html), per a rumor.")
        );
        assert_eq!(
            card.citations,
            vec!["https://blog.rust-lang.org/2026/10/20/Rust-1.99.html".to_string()]
        );
        assert_eq!(card.pulse.icon.as_deref(), Some("🦀"));
        assert_eq!(card.why.as_deref(), Some("You follow Rust."));
        assert_eq!(
            card.pulse.image_urls,
            vec!["https://blog.rust-lang.org/hero.jpg".to_string()]
        );
        let cached =
            images_dir(&d.config).join(pc::image_cache_name("https://blog.rust-lang.org/hero.jpg"));
        assert_eq!(
            std::fs::metadata(&cached).expect("cached").len(),
            FIXTURE.len() as u64
        );

        let s = state(&d.config);
        assert!(!s.queued, "the saved prompt's post is paid");
        assert_eq!(s.last_run_ms, NOW);
        assert_eq!(s.taste_built_ms, NOW);
        assert!(!s.taste_stale());
        assert_eq!(s.note, "Posted a new story.");
        assert_eq!(
            std::fs::read_to_string(d.config.join(pw::TASTE_FILE)).unwrap(),
            "They love Rust release notes."
        );

        // The same story is never posted twice: next run has nothing new.
        let again = Script::new(&[]);
        assert_eq!(
            run_once(&d.config, "grok-test", &again, &FakeNet, NOW + 3_600_000),
            Ok(Outcome::Nothing(nyx_core::update_feed::HONEST_EMPTY.into()))
        );
        assert!(again.seen.lock().unwrap().is_empty(), "no model call");
        let cache = ps::load_cache(&d.config.join(ps::CACHE_FILE));
        // Both checks move the topic rotation on; only the two model calls
        // of the first run spent today's budget.
        assert_eq!(cache.runs, 2);
        assert_eq!(cache.calls_on(ps::local_day(NOW, None)), 2);
    }

    #[test]
    fn a_new_love_with_nothing_new_to_read_makes_no_taste_call() {
        let d = dirs("taste-gate");
        let client = Script::new(&[POST]);
        run_once(&d.config, "grok-test", &client, &FakeNet, NOW).expect("post");
        assert_eq!(
            client.seen.lock().unwrap().len(),
            1,
            "no taste yet: post only"
        );
        with_state(&d.config, |s| {
            s.note_taste(TasteKind::Love, "Async closures", NOW + 1);
        })
        .expect("love");
        let again = Script::new(&[]);
        assert_eq!(
            run_once(&d.config, "grok-test", &again, &FakeNet, NOW + 3_600_000),
            Ok(Outcome::Nothing(nyx_core::update_feed::HONEST_EMPTY.into()))
        );
        assert!(again.seen.lock().unwrap().is_empty(), "no model call");
        assert!(
            state(&d.config).taste_stale(),
            "the love waits for the next post"
        );
    }

    #[test]
    fn a_used_day_budget_spends_no_fetch_and_the_next_local_day_runs() {
        let d = dirs("budget");
        with_state(&d.config, |s| s.utc_offset_min = Some(-600)).expect("clock");
        let day = ps::local_day(NOW, Some(-600));
        let mut cache = ps::SourceCache::default();
        for _ in 0..ps::SUMMARY_CALLS_PER_DAY {
            assert!(cache.take_call_on(day));
        }
        ps::save_cache(&d.config.join(ps::CACHE_FILE), &cache).expect("cache");
        let net = Recording::default();
        assert_eq!(
            run_once(&d.config, "grok-test", &Script::new(&[]), &net, NOW),
            Ok(Outcome::Nothing(BUDGET_USED.into()))
        );
        assert!(net.0.lock().unwrap().is_empty(), "no fetch on a spent day");
        // NOW is 22:00 the day before at UTC-10; two hours later is a new day there.
        let client = Script::new(&[POST]);
        let next = NOW + 2 * 3_600_000;
        assert_ne!(ps::local_day(next, Some(-600)), day);
        assert!(matches!(
            run_once(&d.config, "grok-test", &client, &FakeNet, next),
            Ok(Outcome::Posted(_))
        ));
    }

    #[test]
    fn quiet_hours_come_from_behavior_settings() {
        let d = dirs("quiet");
        let mut st = WriterState {
            utc_offset_min: Some(0),
            ..WriterState::default()
        };
        let at = |h: u64| NOW - NOW % 86_400_000 + h * 3_600_000;
        // Nothing saved: never quiet, even at 23:00.
        assert!(!quiet_now(&d.config, &st, at(23)));
        std::fs::write(
            d.config.join(crate::settings::FILE),
            r#"{"behavior":{"quietStart":"01:00","quietEnd":"06:00"}}"#,
        )
        .expect("shell.json");
        assert!(quiet_now(&d.config, &st, at(3)));
        assert!(!quiet_now(&d.config, &st, at(23)));
        st.utc_offset_min = None;
        assert!(!quiet_now(&d.config, &st, at(3)), "no clock yet: not quiet");
    }

    #[test]
    fn the_first_run_seeds_interests_from_memory() {
        let d = dirs("seed");
        std::fs::remove_file(d.config.join(nyx_core::interests::FILE_NAME)).expect("rm");
        std::fs::create_dir_all(d.config.join("memory")).expect("memory");
        std::fs::write(d.config.join("memory").join("USER.md"), "Interests: Rust\n").expect("user");
        let client = Script::new(&[POST]);
        assert!(matches!(
            run_once(&d.config, "grok-test", &client, &FakeNet, NOW),
            Ok(Outcome::Posted(_))
        ));
        let profile = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert!(profile.seeded);
        assert_eq!(profile.search_topics(), vec!["Rust".to_string()]);
        // Removed topics never come back: the seed runs once.
        assert_eq!(crate::interests::seed_once(&d.config, NOW + 1), Ok(0));
    }

    /// FakeNet that writes down every source URL it was asked for.
    #[derive(Default)]
    struct Recording(Mutex<Vec<String>>);

    impl Net for Recording {
        fn source(&self, req: &SourceReq, have: Option<&CacheEntry>) -> Fetched {
            self.0.lock().unwrap().push(req.url.clone());
            FakeNet.source(req, have)
        }

        fn page(&self, url: &str) -> Result<String, String> {
            FakeNet.page(url)
        }

        fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
            FakeNet.image(url)
        }
    }

    #[test]
    fn a_run_asks_only_the_sources_left_on_in_settings() {
        let d = dirs("sources");
        std::fs::write(
            d.config.join("app.json"),
            r#"{"pulseSources":{"webSearch":false,"reddit":false,"youtube":false}}"#,
        )
        .expect("app.json");
        with_state(&d.config, |s| {
            s.note_taste(TasteKind::Love, "Rust 1.98 notes", NOW - 1);
        })
        .expect("state");
        let client = Script::new(&["They love Rust release notes.", POST]);
        let net = Recording::default();
        run_once(&d.config, "grok-test", &client, &net, NOW).expect("run");
        let urls = net.0.lock().unwrap().clone();
        assert!(
            urls.iter().any(|u| u.contains("hn.algolia.com")),
            "{urls:?}"
        );
        assert!(
            !urls.iter().any(|u| u.contains("duckduckgo")
                || u.contains("reddit.com")
                || u.contains("youtube")),
            "a source turned off was asked: {urls:?}"
        );
    }

    /// Five Rust stories on Hacker News, most points first.
    const HN5: &str = r#"{"hits":[
{"title":"Rust 1.99 ships async closures","url":"https://one.example/rust","points":500,"num_comments":50,"created_at_i":1799990000,"objectID":"1"},
{"title":"Rust in the Linux kernel grows","url":"https://two.example/rust","points":400,"num_comments":40,"created_at_i":1799990000,"objectID":"2"},
{"title":"A Rust game engine reaches 1.0","url":"https://three.example/rust","points":300,"num_comments":30,"created_at_i":1799990000,"objectID":"3"},
{"title":"Rust compile times halved in nightly","url":"https://four.example/rust","points":200,"num_comments":20,"created_at_i":1799990000,"objectID":"4"},
{"title":"Embedded Rust on a tiny chip","url":"https://five.example/rust","points":100,"num_comments":10,"created_at_i":1799990000,"objectID":"5"}]}"#;

    /// Three Rust threads on Reddit, each in its own subreddit.
    const REDDIT3: &str = r#"{"data":{"children":[
{"data":{"title":"Rust 2027 edition plans are out","url":"https://six.example/rust","permalink":"/r/rust/comments/6/","subreddit":"rust","score":900,"created_utc":1799990000}},
{"data":{"title":"Why our team moved to Rust","url":"https://seven.example/rust","permalink":"/r/programming/comments/7/","subreddit":"programming","score":800,"created_utc":1799990000}},
{"data":{"title":"Rust for game servers","url":"https://eight.example/rust","permalink":"/r/gamedev/comments/8/","subreddit":"gamedev","score":700,"created_utc":1799990000}}]}}"#;

    /// A net with five picks (two from Hacker News, three from Reddit) whose
    /// pages log each read. A page answers
    /// with its own article text and hero image, or fails when `fail` is set.
    #[derive(Default)]
    struct PageLog {
        pages: Mutex<Vec<String>>,
        images: Mutex<Vec<String>>,
        fail: bool,
    }

    impl Net for PageLog {
        fn source(&self, req: &SourceReq, _have: Option<&CacheEntry>) -> Fetched {
            let body = if req.url.contains("hn.algolia.com") {
                HN5
            } else if req.url.contains("reddit.com") {
                REDDIT3
            } else {
                ""
            };
            if !body.is_empty() {
                Fetched::Body {
                    body: body.into(),
                    etag: None,
                    last_modified: None,
                }
            } else {
                Fetched::Failed("offline".into())
            }
        }

        fn page(&self, url: &str) -> Result<String, String> {
            self.pages.lock().unwrap().push(url.to_string());
            if self.fail {
                return Err("HTTP 403".into());
            }
            let host = url.split('/').nth(2).unwrap_or("");
            Ok(format!(
                r#"<meta property="og:image" content="https://{host}/hero.jpg"><meta name="author" content="Ada"><article><p>The article on {host} explains the whole story in plain words for readers.</p></article>"#
            ))
        }

        fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
            self.images.lock().unwrap().push(url.to_string());
            Ok(FIXTURE.clone())
        }
    }

    fn citing(url: &str) -> String {
        format!(
            r#"{{"title":"A Rust story worth a look","snippet":"Read [the story]({url}).","details":["The article explains the whole story."],"icon":"🦀","why":"You follow Rust."}}"#
        )
    }

    #[test]
    fn a_run_reads_up_to_page_reads_before_writing() {
        let d = dirs("two-pages");
        let reply = citing("https://four.example/rust");
        let client = Script::new(&[&reply]);
        let net = PageLog::default();
        let Outcome::Posted(id) =
            run_once(&d.config, "grok-test", &client, &net, NOW).expect("run")
        else {
            panic!("no post");
        };
        let pages = net.pages.lock().unwrap().clone();
        assert_eq!(pages.len(), pw::PAGE_READS, "{pages:?}");
        assert!(pages.contains(&"https://four.example/rust".to_string()));
        assert!(pages.contains(&"https://one.example/rust".to_string()));
        assert!(
            !pages.contains(&"https://six.example/rust".to_string()),
            "top PAGE_READS read before writing, outside one waits for gallery: {pages:?}"
        );
        let seen = client.seen.lock().unwrap();
        assert!(
            seen[0].contains("The article on four.example explains the whole story"),
            "{}",
            seen[0]
        );
        assert!(seen[0].contains("The article on one.example explains"));
        assert!(seen[0].contains("https://six.example/rust"));
        assert!(!seen[0].contains("six.example explains"));
        let cards = crate::pulse::cards(&d.config).expect("cards");
        let card = cards.iter().find(|c| c.id == id).expect("posted");
        assert_eq!(
            card.pulse.image_urls,
            vec!["https://four.example/hero.jpg".to_string()]
        );
        assert_eq!(
            nyx_core::card_report::report_more(card).as_deref(),
            Some("- The article explains the whole story.\n\n200 points, 20 comments on Hacker News. · By Ada · Published Jan 15, 2027")
        );
    }

    #[test]
    fn a_cite_outside_the_read_pages_is_read_once_for_its_gallery() {
        let d = dirs("cite-outside");
        let reply = citing("https://six.example/rust");
        let client = Script::new(&[&reply]);
        let net = PageLog::default();
        let Outcome::Posted(id) =
            run_once(&d.config, "grok-test", &client, &net, NOW).expect("run")
        else {
            panic!("no post");
        };
        let pages = net.pages.lock().unwrap().clone();
        assert_eq!(pages.len(), pw::PAGE_READS + 1, "{pages:?}");
        assert_eq!(
            pages.last().map(String::as_str),
            Some("https://six.example/rust")
        );
        let cards = crate::pulse::cards(&d.config).expect("cards");
        let card = cards.iter().find(|c| c.id == id).expect("posted");
        assert_eq!(
            card.pulse.image_urls,
            vec!["https://six.example/hero.jpg".to_string()]
        );
        // Its page was read only for the gallery, after writing, so its
        // author never became a fact.
        assert_eq!(
            nyx_core::card_report::report_more(card).as_deref(),
            Some("- The article explains the whole story.\n\nScore 900 on r/rust · Published Jan 15, 2027")
        );
    }

    #[test]
    fn a_run_whose_page_reads_fail_still_posts_from_the_feed() {
        let d = dirs("pages-fail");
        let reply = citing("https://four.example/rust");
        let client = Script::new(&[&reply]);
        let net = PageLog {
            fail: true,
            ..Default::default()
        };
        let Outcome::Posted(id) =
            run_once(&d.config, "grok-test", &client, &net, NOW).expect("run")
        else {
            panic!("no post");
        };
        assert_eq!(
            net.pages.lock().unwrap().len(),
            pw::PAGE_READS,
            "a failed page is not asked again"
        );
        let seen = client.seen.lock().unwrap();
        assert!(seen[0].contains("200 points, 20 comments on Hacker News."));
        let cards = crate::pulse::cards(&d.config).expect("cards");
        let card = cards.iter().find(|c| c.id == id).expect("posted");
        assert_eq!(card.pulse.image_urls, Vec::<String>::new());
        assert_eq!(
            card.body.as_deref(),
            Some("Read [the story](https://four.example/rust).")
        );
    }

    #[test]
    fn a_run_reads_no_page_while_offline_only_is_on() {
        let d = dirs("pages-offline");
        let reply = citing("https://four.example/rust");
        let client = Script::new(&[&reply]);
        let net = PageLog::default();
        let _off = nyx_core::offline::force_for_thread(true);
        run_once(&d.config, "grok-test", &client, &net, NOW).expect("run");
        assert_eq!(*net.pages.lock().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_page_answer_must_be_a_web_page() {
        assert_eq!(
            page_answer_ok(200, Some("text/html; charset=utf-8")),
            Ok(())
        );
        assert_eq!(page_answer_ok(200, Some("application/xhtml+xml")), Ok(()));
        assert_eq!(page_answer_ok(200, None), Ok(()));
        assert_eq!(
            page_answer_ok(200, Some("image/jpeg")),
            Err("not a web page".to_string())
        );
        assert_eq!(
            page_answer_ok(200, Some("application/pdf")),
            Err("not a web page".to_string())
        );
        assert_eq!(
            page_answer_ok(404, Some("text/html")),
            Err("HTTP 404".to_string())
        );
        assert_eq!(page_answer_ok(503, None), Err("HTTP 503".to_string()));
    }

    #[test]
    fn a_post_citing_only_invented_pages_is_dropped() {
        let d = dirs("invented");
        let client = Script::new(&[
            r#"{"title":"Rust news","snippet":"See [here](https://made-up.example/x).","icon":"🦀","why":"You follow Rust."}"#,
        ]);
        assert_eq!(
            run_once(&d.config, "grok-test", &client, &FakeNet, NOW),
            Ok(Outcome::Nothing(pw::NO_SOURCE.into()))
        );
        assert!(crate::pulse::cards(&d.config).expect("cards").is_empty());
        assert_eq!(state(&d.config).note, pw::NO_SOURCE);
    }

    struct CountNet(std::sync::Mutex<Vec<String>>);

    impl Net for CountNet {
        fn source(&self, req: &SourceReq, _have: Option<&CacheEntry>) -> Fetched {
            self.0.lock().unwrap().push(req.url.clone());
            Fetched::Failed("offline".into())
        }

        fn page(&self, _url: &str) -> Result<String, String> {
            Err("offline".into())
        }

        fn image(&self, _url: &str) -> Result<Vec<u8>, FetchErr> {
            Err(FetchErr::Later("offline".into()))
        }
    }

    #[test]
    fn no_interests_still_reads_the_starter_sources_and_makes_no_model_call() {
        let d = dirs("empty");
        std::fs::remove_file(d.config.join(nyx_core::interests::FILE_NAME)).expect("rm");
        let client = Script::new(&[]);
        let net = CountNet(Default::default());
        assert_eq!(
            run_once(&d.config, "grok-test", &client, &net, NOW),
            Ok(Outcome::Nothing(nyx_core::update_feed::HONEST_EMPTY.into()))
        );
        let urls = net.0.lock().unwrap().clone();
        assert!(
            urls.len() >= 16,
            "a fresh install reads a spread of starter feeds: {urls:?}"
        );
        assert!(client.seen.lock().unwrap().is_empty(), "no model call");
    }

    const IDEAS: &str = r#"[{"title":"Rust 1.99 upgrade plan","description":"I can check which of your crates need changes for Rust 1.99.","emoji":"🦀","category":"productivity","action":"check my crates for Rust 1.99 upgrade work"},{"title":"Cheap flights","description":"Here are flights.","emoji":"✈️","category":"shopping","action":"find cheap flights"}]"#;

    #[test]
    fn the_idea_run_posts_written_ideas_once_per_six_hours() {
        let d = dirs("ideas");
        with_state(&d.config, |s| {
            s.note_taste(
                TasteKind::Chat,
                "help me move my crates to Rust 1.99",
                NOW - 5,
            )
        })
        .expect("state");
        with_ideas_state(&d.config, |s| s.note_more_like("Rust release notes"))
            .expect("ideas state");
        let client = Script::new(&[IDEAS]);
        assert_eq!(run_ideas(&d.config, "grok-test", &client, NOW), Ok(1));
        let seen = client.seen.lock().unwrap().join("\n");
        assert!(
            seen.contains("You suggest ideas for one person's Pulse"),
            "{seen}"
        );
        assert!(
            seen.contains("- help me move my crates to Rust 1.99"),
            "{seen}"
        );
        assert!(
            seen.contains("More like this:\n- Rust release notes"),
            "{seen}"
        );
        assert!(
            with_ideas_state(&d.config, |s| s.more_like.clone())
                .expect("state")
                .is_empty(),
            "More like this is spent"
        );

        let page = crate::pulse::load(&d.config, None, NOW).expect("page");
        let ideas: Vec<(&str, &str, &str)> = page
            .ideas
            .iter()
            .flat_map(|g| {
                g.ideas
                    .iter()
                    .map(move |i| (g.label.as_str(), i.title.as_str(), i.icon.as_str()))
            })
            .collect();
        assert_eq!(
            ideas,
            vec![("", "Rust 1.99 upgrade plan", "🦀")],
            "the one with no \"I can\" line is dropped"
        );

        let client = Script::new(&[]);
        assert_eq!(
            run_ideas(&d.config, "grok-test", &client, NOW + pi::EVERY_MS - 1),
            Ok(0),
            "no call inside six hours"
        );
        let page = crate::pulse::load(&d.config, None, NOW + pc::IDEA_TTL_MS).expect("page");
        assert!(page.ideas.is_empty(), "retired after two weeks: {page:?}");
        assert!(
            crate::pulse::cards(&d.config).expect("cards").is_empty(),
            "and gone from the store"
        );
    }

    #[test]
    fn an_idea_run_with_nothing_personal_makes_no_call_and_keeps_the_gate_open() {
        let d = dirs("ideas-empty");
        std::fs::remove_file(d.config.join(nyx_core::interests::FILE_NAME)).expect("rm");
        let client = Script::new(&[]);
        assert_eq!(
            run_ideas_with_steam(&d.config, "grok-test", &client, None, NOW),
            Ok(0)
        );
        assert_eq!(
            with_ideas_state(&d.config, |s| s.last_run_ms).expect("state"),
            0,
            "the first real run is not held back six hours"
        );
    }

    #[test]
    fn the_mock_network_is_loopback_only() {
        assert!(LoopbackNet::new("http://127.0.0.1:4711").is_some());
        assert_eq!(
            LoopbackNet::new("http://localhost:9/").map(|n| n.base),
            Some("http://localhost:9".to_string())
        );
        assert!(LoopbackNet::new("https://127.0.0.1:4711").is_none());
        assert!(LoopbackNet::new("http://example.com").is_none());
        assert!(LoopbackNet::new("http://127.0.0.1.example.com").is_none());
    }

    #[test]
    fn redirects_stay_on_the_same_host() {
        assert_eq!(
            redirect_target("https://a.example.com/x/y", "/z"),
            "https://a.example.com/z"
        );
        assert_eq!(
            redirect_target("https://a.example.com/x", "z"),
            "https://a.example.com/z"
        );
        assert_eq!(
            redirect_target("https://a.example.com/x", "https://b.example.com/"),
            "https://b.example.com/"
        );
    }

    #[test]
    fn redirects_resolve_like_a_browser() {
        let from = "https://example.com/blog/rss.xml";
        assert_eq!(
            redirect_target(from, "//cdn.example.com/feed.xml"),
            "https://cdn.example.com/feed.xml"
        );
        assert_eq!(
            redirect_target(from, "v2/feed.xml"),
            "https://example.com/blog/v2/feed.xml"
        );
        assert_eq!(
            redirect_target(from, "../atom.xml?x=1"),
            "https://example.com/atom.xml?x=1"
        );
        assert_eq!(
            redirect_target(from, "./v2/../feed.xml"),
            "https://example.com/blog/feed.xml"
        );
        assert_eq!(
            redirect_target(from, "?page=2"),
            "https://example.com/blog/rss.xml?page=2"
        );
        assert_eq!(
            redirect_target("https://example.com?a=1", "feed.xml"),
            "https://example.com/feed.xml"
        );
        assert_eq!(
            redirect_target("http://example.com/a/b/", "../../../c"),
            "http://example.com/c"
        );
        assert_eq!(
            redirect_target("https://example.com/a/b", "/x/./y/.."),
            "https://example.com/x/"
        );
    }

    const HERO: &str = "https://example.com/hero.jpg";

    fn decoded_size(bytes: &[u8]) -> (u32, u32) {
        let img = image::load_from_memory(bytes).expect("decodes");
        (img.width(), img.height())
    }

    #[test]
    fn store_image_shrinks_a_large_jpeg() {
        let d = dirs("store-large");
        let big = jpeg(2560, 1440, 90, |x, y| [(x / 10) as u8, (y / 6) as u8, 128]);
        assert!(store_image(&d.config, HERO, &big));
        let stored =
            std::fs::read(images_dir(&d.config).join(pc::image_cache_name(HERO))).expect("stored");
        assert_eq!(decoded_size(&stored), (1280, 720));
        assert_eq!(pc::image_mime(&stored), Some("image/jpeg"));
    }

    #[test]
    fn store_image_keeps_a_small_jpeg_byte_for_byte() {
        let d = dirs("store-small");
        let small = jpeg(480, 320, 90, |x, y| [(x / 2) as u8, (y / 2) as u8, 64]);
        assert!(store_image(&d.config, HERO, &small));
        let stored =
            std::fs::read(images_dir(&d.config).join(pc::image_cache_name(HERO))).expect("stored");
        assert_eq!(stored, small);
    }

    #[test]
    fn store_image_refuses_a_jpeg_with_a_broken_header() {
        let d = dirs("store-broken");
        let dir = images_dir(&d.config);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut broken = vec![0xFF, 0xD8, 0xFF, 0xE0];
        broken.resize(4 + 16 * 1024, 7);
        broken.extend_from_slice(&[0xFF, 0xD9]);
        assert!(
            pc::image_is_whole(&broken),
            "only the decoder can refuse it"
        );
        assert!(!store_image(&d.config, HERO, &broken));
        assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
    }

    #[test]
    fn store_image_refuses_a_jpeg_cut_off_mid_download() {
        let d = dirs("store-cut");
        let dir = images_dir(&d.config);
        std::fs::create_dir_all(&dir).expect("dir");
        let big = jpeg(2560, 1440, 90, |x, y| [(x / 10) as u8, (y / 6) as u8, 128]);
        let small = jpeg(480, 320, 90, |x, y| [(x / 2) as u8, (y / 2) as u8, 64]);
        assert!(!store_image(&d.config, HERO, &big[..big.len() / 2]));
        assert!(!store_image(&d.config, HERO, &small[..small.len() / 2]));
        assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
    }

    /// A small JPEG whose header claims `w`×`h`: a decompression bomb.
    fn jpeg_claiming(w: u16, h: u16) -> Vec<u8> {
        let mut bytes = jpeg(64, 64, 90, |_, _| [90, 90, 90]);
        let sof = bytes
            .windows(2)
            .position(|m| m == [0xFF, 0xC0])
            .expect("baseline frame header");
        bytes[sof + 5..sof + 7].copy_from_slice(&h.to_be_bytes());
        bytes[sof + 7..sof + 9].copy_from_slice(&w.to_be_bytes());
        bytes
    }

    #[test]
    fn store_image_refuses_a_jpeg_too_big_to_decode() {
        let d = dirs("store-bomb");
        let dir = images_dir(&d.config);
        std::fs::create_dir_all(&dir).expect("dir");
        // 8192 x 6000 x 3 bytes is 140.6 MiB, over the 128 MiB budget, though
        // each side is within DECODE_MAX_PX.
        let bomb = jpeg_claiming(8192, 6000);
        assert_eq!(decoded_header(&bomb), (8192, 6000));
        assert!(!store_image(&d.config, HERO, &bomb));
        assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 0);
    }

    fn decoded_header(bytes: &[u8]) -> (u32, u32) {
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg)
            .into_dimensions()
            .expect("header")
    }

    #[test]
    fn store_image_keeps_the_colour_profile_of_a_resized_jpeg() {
        use image::{ImageDecoder as _, ImageEncoder as _};
        let d = dirs("store-icc");
        let profile: Vec<u8> = (0..=255u8).cycle().take(600).collect();
        let img = image::RgbImage::from_fn(2560, 1440, |x, y| {
            image::Rgb([(x / 10) as u8, (y / 6) as u8, 128])
        });
        let mut src = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut src, 90);
        encoder.set_icc_profile(profile.clone()).expect("icc");
        img.write_with_encoder(encoder).expect("jpeg");

        assert!(store_image(&d.config, HERO, &src));
        let stored =
            std::fs::read(images_dir(&d.config).join(pc::image_cache_name(HERO))).expect("stored");
        assert_eq!(decoded_size(&stored), (1280, 720));
        let mut decoder =
            image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(&stored)).expect("jpeg");
        assert_eq!(decoder.icc_profile().expect("read"), Some(profile));
    }

    #[test]
    fn store_image_refuses_a_too_wide_png() {
        let d = dirs("store-wide");
        let img = image::RgbImage::from_pixel(9000, 10, image::Rgb([200, 30, 30]));
        let mut png = Vec::new();
        img.write_with_encoder(image::codecs::png::PngEncoder::new(&mut png))
            .expect("png");
        assert_eq!(pc::image_mime(&png), Some("image/png"));
        assert!(!store_image(
            &d.config,
            "https://example.com/wide.png",
            &png
        ));
        assert!(!images_dir(&d.config)
            .join(pc::image_cache_name("https://example.com/wide.png"))
            .exists());
    }

    #[test]
    fn prune_images_keeps_everything_when_the_store_is_damaged() {
        let d = dirs("prune-damaged");
        let dir = images_dir(&d.config);
        std::fs::create_dir_all(&dir).expect("dir");
        let stray = dir.join("0123456789abcdef.jpg");
        std::fs::write(&stray, &*FIXTURE).expect("img");
        let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&stray)
            .and_then(|f| f.set_modified(two_hours_ago))
            .expect("mtime");
        let now = nyx_core::now_ms();

        assert!(!d.config.join("updates.json").exists());
        assert_eq!(prune_images(&d.config, now), 0);
        assert!(stray.is_file(), "a missing store deletes nothing");

        std::fs::write(d.config.join("updates.json"), " \n").expect("store");
        assert_eq!(prune_images(&d.config, now), 0);
        assert!(stray.is_file(), "a blank store deletes nothing");

        std::fs::write(d.config.join("updates.json"), "{").expect("store");
        assert_eq!(prune_images(&d.config, now), 0);
        assert!(stray.is_file(), "a damaged store deletes nothing");

        // The same file goes once the store reads and no card names it.
        std::fs::write(d.config.join("updates.json"), "[]").expect("store");
        assert_eq!(prune_images(&d.config, now), 1);
        assert!(!stray.exists());
    }

    const YT: &str = r#"<feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/" xmlns="http://www.w3.org/2005/Atom">
 <title>Rust Tours</title>
 <entry><title>Rust 1.99 in ten minutes</title>
  <link rel="alternate" href="https://www.youtube.com/watch?v=abc"/>
  <published>2027-01-15T06:00:00+00:00</published>
  <media:group><media:title>Rust 1.99</media:title>
   <media:thumbnail url="https://i.ytimg.com/vi/abc/hqdefault.jpg" width="480" height="360"/>
   <media:description>A quick tour of Rust 1.99.</media:description></media:group>
 </entry></feed>"#;

    /// One YouTube channel and the page FakeNet serves; records image asks.
    #[derive(Default)]
    struct VideoNet(Mutex<Vec<String>>);

    impl Net for VideoNet {
        fn source(&self, req: &SourceReq, _have: Option<&CacheEntry>) -> Fetched {
            if req.url.contains("youtube.com/feeds") {
                Fetched::Body {
                    body: YT.into(),
                    etag: None,
                    last_modified: None,
                }
            } else {
                Fetched::Failed("offline".into())
            }
        }

        fn page(&self, url: &str) -> Result<String, String> {
            FakeNet.page(url)
        }

        fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
            self.0.lock().unwrap().push(url.to_string());
            Ok(FIXTURE.clone())
        }
    }

    #[test]
    fn a_written_video_post_caches_its_thumbnail_then_the_page_image() {
        let d = dirs("video");
        std::fs::write(
            d.config.join("app.json"),
            r#"{"pulseSources":{"hackerNews":false,"webSearch":false,"reddit":false,"github":false,"rss":false,"channels":["UCabc"]}}"#,
        )
        .expect("app.json");
        let client = Script::new(&[
            r#"{"title":"Rust 1.99 in ten minutes","snippet":"A [quick tour](https://www.youtube.com/watch?v=abc) of Rust 1.99.","icon":"🦀","why":"You follow Rust."}"#,
        ]);
        let net = VideoNet::default();
        let out = run_once(&d.config, "grok-test", &client, &net, NOW).expect("run");
        let Outcome::Posted(id) = out else {
            panic!("{out:?}");
        };
        let cards = crate::pulse::cards(&d.config).expect("cards");
        let card = cards.iter().find(|c| c.id == id).expect("posted");
        assert_eq!(
            card.pulse.image_urls,
            vec![
                "https://i.ytimg.com/vi/abc/hqdefault.jpg".to_string(),
                "https://blog.rust-lang.org/hero.jpg".to_string()
            ]
        );
        assert_eq!(
            *net.0.lock().unwrap(),
            vec![
                "https://i.ytimg.com/vi/abc/hqdefault.jpg".to_string(),
                "https://blog.rust-lang.org/hero.jpg".to_string()
            ]
        );
        let page = crate::pulse::load(&d.config, None, NOW).expect("page");
        assert_eq!(
            page.feed[0].images,
            vec![
                pc::image_cache_name("https://i.ytimg.com/vi/abc/hqdefault.jpg"),
                pc::image_cache_name("https://blog.rust-lang.org/hero.jpg")
            ]
        );
    }

    const CAPSULE_620: &str = "https://cdn.akamai.steamstatic.com/steam/apps/620/header.jpg";

    /// A release radar post for `app_id`, posted at `at`.
    fn capsule_card(app_id: u32, at: u64) -> nyx_core::UpdateCard {
        let reminder = nyx_core::release_radar::Reminder {
            name: format!("Game {app_id}"),
            date_ms: at,
        };
        nyx_core::release_radar::out_today_card(app_id, &reminder, at)
    }

    fn store(config: &Path, cards: &[nyx_core::UpdateCard]) {
        std::fs::write(
            config.join("updates.json"),
            serde_json::to_string(cards).expect("json"),
        )
        .expect("updates.json");
    }

    /// Answers every image ask with `answer` (the fixture JPEG by default)
    /// and writes the ask down.
    #[derive(Default)]
    struct Images {
        asked: Mutex<Vec<String>>,
        answer: Mutex<Option<Result<Vec<u8>, FetchErr>>>,
    }

    impl Images {
        fn answering(answer: Result<Vec<u8>, FetchErr>) -> Self {
            Self {
                asked: Mutex::new(Vec::new()),
                answer: Mutex::new(Some(answer)),
            }
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl Net for Images {
        fn source(&self, _req: &SourceReq, _have: Option<&CacheEntry>) -> Fetched {
            Fetched::Failed("no sources here".into())
        }

        fn page(&self, _url: &str) -> Result<String, String> {
            Err("no pages here".into())
        }

        fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
            self.asked.lock().unwrap().push(url.to_string());
            self.answer
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| Ok(FIXTURE.clone()))
        }
    }

    fn marker(config: &Path, url: &str) -> Option<String> {
        std::fs::read_to_string(images_dir(config).join(pc::image_miss_name(url))).ok()
    }

    #[test]
    fn fill_images_caches_a_release_radar_capsule() {
        let d = dirs("fill-capsule");
        store(&d.config, &[capsule_card(620, NOW - 3_600_000)]);
        let net = Images::default();
        assert_eq!(fill_images(&d.config, &net, NOW), 1);
        assert_eq!(net.asked(), vec![CAPSULE_620.to_string()]);
        let page = crate::pulse::load(&d.config, None, NOW).expect("page");
        assert_eq!(page.feed[0].images, vec![pc::image_cache_name(CAPSULE_620)]);
        // Cached: the next tick asks nothing.
        assert_eq!(fill_images(&d.config, &net, NOW + 60_000), 0);
        assert_eq!(net.asked().len(), 1);
    }

    #[test]
    fn fill_images_never_asks_again_for_a_url_that_answers_html() {
        let d = dirs("fill-html");
        store(&d.config, &[capsule_card(620, NOW - 3_600_000)]);
        let mut html = b"<!doctype html><title>Not found</title>".to_vec();
        html.resize(pc::IMAGE_MIN_BYTES * 2, b' ');
        let net = Images::answering(Ok(html));
        assert_eq!(fill_images(&d.config, &net, NOW), 1);
        assert_eq!(marker(&d.config, CAPSULE_620).as_deref(), Some("gone\n"));
        assert_eq!(fill_images(&d.config, &net, NOW + 3_600_000), 0);
        assert_eq!(net.asked(), vec![CAPSULE_620.to_string()]);
        // The card itself is never edited, and it shows no image.
        let cards = crate::pulse::cards(&d.config).expect("cards");
        assert_eq!(cards[0].pulse.image_urls, vec![CAPSULE_620.to_string()]);
        let page = crate::pulse::load(&d.config, None, NOW).expect("page");
        assert_eq!(page.feed[0].images, Vec::<String>::new());
    }

    #[test]
    fn fill_images_never_asks_again_after_a_404_or_a_tracking_pixel() {
        let d = dirs("fill-404");
        store(&d.config, &[capsule_card(620, NOW - 3_600_000)]);
        let net = Images::answering(Err(FetchErr::Gone("HTTP 404".into())));
        assert_eq!(fill_images(&d.config, &net, NOW), 1);
        assert_eq!(fill_images(&d.config, &net, NOW + 3_600_000), 0);
        assert_eq!(marker(&d.config, CAPSULE_620).as_deref(), Some("gone\n"));

        let d = dirs("fill-pixel");
        store(&d.config, &[capsule_card(620, NOW - 3_600_000)]);
        // A whole 1×1 JPEG: an image, but far under the size floor.
        let pixel = jpeg(1, 1, 90, |_, _| [0, 0, 0]);
        let net = Images::answering(Ok(pixel));
        assert_eq!(fill_images(&d.config, &net, NOW), 1);
        assert_eq!(marker(&d.config, CAPSULE_620).as_deref(), Some("gone\n"));
        assert!(!images_dir(&d.config)
            .join(pc::image_cache_name(CAPSULE_620))
            .exists());
    }

    #[test]
    fn fill_images_keeps_a_url_on_network_error_and_retries_it_twice_later() {
        let d = dirs("fill-later");
        store(&d.config, &[capsule_card(620, NOW - 3_600_000)]);
        let net = Images::answering(Err(FetchErr::Later("network error".into())));
        let min = 60_000;
        assert_eq!(fill_images(&d.config, &net, NOW), 1);
        assert_eq!(
            marker(&d.config, CAPSULE_620).as_deref(),
            Some("later 1 1800000900000\n")
        );
        assert_eq!(fill_images(&d.config, &net, NOW + min), 0, "waits 15 min");
        assert_eq!(fill_images(&d.config, &net, NOW + 15 * min), 1);
        assert_eq!(fill_images(&d.config, &net, NOW + 44 * min), 0, "then 30");
        assert_eq!(fill_images(&d.config, &net, NOW + 45 * min), 1);
        assert_eq!(marker(&d.config, CAPSULE_620).as_deref(), Some("gone\n"));
        assert_eq!(fill_images(&d.config, &net, NOW + 600 * min), 0);
        assert_eq!(net.asked().len(), 3);
        let cards = crate::pulse::cards(&d.config).expect("cards");
        assert_eq!(cards[0].pulse.image_urls.len(), 1);
    }

    #[test]
    fn a_retry_that_works_caches_the_image_and_clears_its_marker() {
        let d = dirs("fill-recover");
        store(&d.config, &[capsule_card(620, NOW - 3_600_000)]);
        let net = Images::answering(Err(FetchErr::Later("HTTP 503".into())));
        assert_eq!(fill_images(&d.config, &net, NOW), 1);
        *net.answer.lock().unwrap() = None;
        assert_eq!(fill_images(&d.config, &net, NOW + 15 * 60_000), 1);
        assert_eq!(marker(&d.config, CAPSULE_620), None);
        assert!(images_dir(&d.config)
            .join(pc::image_cache_name(CAPSULE_620))
            .is_file());
    }

    #[test]
    fn fill_images_stops_at_six_per_tick_newest_first() {
        let d = dirs("fill-six");
        let cards: Vec<_> = (1..=8)
            .map(|app| capsule_card(app, NOW - 3_600_000 + u64::from(app)))
            .collect();
        store(&d.config, &cards);
        let net = Images::default();
        let capsule =
            |app: u32| format!("https://cdn.akamai.steamstatic.com/steam/apps/{app}/header.jpg");
        assert_eq!(fill_images(&d.config, &net, NOW), 6);
        assert_eq!(net.asked(), (3..=8).rev().map(capsule).collect::<Vec<_>>());
        assert_eq!(fill_images(&d.config, &net, NOW + 60_000), 2);
        assert_eq!(net.asked()[6..], [capsule(2), capsule(1)]);
    }

    #[test]
    fn fill_images_never_asks_a_lan_url_an_old_card_or_a_dismissed_one() {
        let d = dirs("fill-lan");
        let mut printer = capsule_card(1, NOW - 60_000);
        printer.pulse.image_urls = vec![
            "http://192.168.1.20/webcam/?action=snapshot".into(),
            "http://localhost:8080/snap.jpg".into(),
            "model-thumb:benchy.stl:1".into(),
        ];
        let old = capsule_card(2, NOW - FILL_WINDOW_MS - 1);
        let mut dismissed = capsule_card(3, NOW - 60_000);
        dismissed.status = nyx_core::UpdateStatus::Dismissed;
        store(&d.config, &[printer, old, dismissed]);
        let net = Images::default();
        assert_eq!(fill_images(&d.config, &net, NOW), 0);
        assert_eq!(net.asked(), Vec::<String>::new());
        assert!(!images_dir(&d.config).exists(), "no marker either");
    }

    #[test]
    fn fill_images_does_nothing_offline() {
        let d = dirs("fill-offline");
        store(&d.config, &[capsule_card(620, NOW - 3_600_000)]);
        let net = Images::default();
        {
            let _off = nyx_core::offline::force_for_thread(true);
            assert_eq!(fill_images(&d.config, &net, NOW), 0);
        }
        assert_eq!(net.asked(), Vec::<String>::new());
        assert_eq!(marker(&d.config, CAPSULE_620), None);
        assert_eq!(
            fill_images(&d.config, &net, NOW),
            1,
            "and runs once it's off"
        );
    }

    #[test]
    fn prune_images_keeps_the_marker_of_a_url_a_card_still_names() {
        let d = dirs("prune-miss");
        store(&d.config, &[capsule_card(620, NOW - 3_600_000)]);
        let dir = images_dir(&d.config);
        std::fs::create_dir_all(&dir).expect("dir");
        let named = dir.join(pc::image_miss_name(CAPSULE_620));
        let stray = dir.join(pc::image_miss_name("https://img.test/gone.jpg"));
        let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
        for path in [&named, &stray] {
            std::fs::write(path, "gone\n").expect("marker");
            std::fs::File::options()
                .write(true)
                .open(path)
                .and_then(|f| f.set_modified(two_hours_ago))
                .expect("mtime");
        }
        assert_eq!(prune_images(&d.config, nyx_core::now_ms()), 1);
        assert!(named.is_file());
        assert!(!stray.exists());
    }

    #[test]
    fn a_4xx_is_gone_and_a_5xx_or_rate_limit_is_later() {
        let status = |code| http::Error::Status {
            code,
            body: String::new(),
            retry_after: None,
            message: format!("status code {code}"),
        };
        assert_eq!(
            FetchErr::from(status(404)),
            FetchErr::Gone("HTTP 404".into())
        );
        assert_eq!(
            FetchErr::from(status(410)),
            FetchErr::Gone("HTTP 410".into())
        );
        assert_eq!(
            FetchErr::from(status(429)),
            FetchErr::Later("HTTP 429".into())
        );
        assert_eq!(
            FetchErr::from(status(408)),
            FetchErr::Later("HTTP 408".into())
        );
        assert_eq!(
            FetchErr::from(status(503)),
            FetchErr::Later("HTTP 503".into())
        );
        let transport = http::Error::Transport {
            kind: http::TransportKind::Connect,
            message: "refused".into(),
        };
        assert_eq!(
            FetchErr::from(transport),
            FetchErr::Later("network error".into())
        );
        assert_eq!(
            LiveNet.image("http://192.168.1.20/webcam/?action=snapshot"),
            Err(FetchErr::Gone("not a public address".into()))
        );
    }

    #[test]
    fn note_chat_in_promotes_repeated_topics_and_probes_run() {
        let d = dirs("chat-promote-probes");
        let mut profile = nyx_core::interests::InterestProfile {
            seeded: true,
            last_sync_ms: NOW,
            ..Default::default()
        };
        profile.add("Rust", nyx_core::interests::InterestSource::Explicit, NOW);
        profile.graph.edges.push(nyx_core::interests::InterestEdge {
            from: "Rust".into(),
            to: "async closures".into(),
            kind: nyx_core::interests::EdgeKind::Related,
            weight: nyx_core::interests::EDGE_WEIGHT_PROBE,
            chat_ids: vec!["seed-1".into(), "seed-2".into()],
            closed: false,
            last_seen_ms: NOW,
        });
        nyx_core::interests::save(&d.config.join(nyx_core::interests::FILE_NAME), &profile)
            .expect("interests");

        note_chat_in(&d.config, "chat-1", "Home espresso", NOW);
        note_chat_in(&d.config, "chat-2", "Home espresso", NOW + 1);
        let promoted = nyx_core::interests::load(&d.config.join(nyx_core::interests::FILE_NAME));
        assert!(
            promoted.find("Home espresso").is_some(),
            "repeated chats promote into interests.json"
        );

        let rec = Recording::default();
        let client = Script::new(&["Interested in home espresso.", POST]);
        assert!(matches!(
            run_once(&d.config, "grok-test", &client, &rec, NOW),
            Ok(Outcome::Posted(_))
        ));
        let asked = rec.0.lock().unwrap();
        assert!(
            asked
                .iter()
                .any(|u| u.contains("async") && u.contains("closures")),
            "expected probe query URL in {asked:?}"
        );

        wake_debounced(&d.config, NOW + 10);
        let st = state(&d.config);
        assert_eq!(st.refresh_requested_ms, Some(NOW + 10));
        assert!(!pw::writer_due(&st, NOW + 10, false, false));
        assert!(!pw::writer_due(
            &st,
            NOW + pw::REFRESH_COOLDOWN_MS,
            false,
            true
        ));
        assert!(pw::writer_due(
            &st,
            NOW + pw::REFRESH_COOLDOWN_MS,
            false,
            false
        ));
    }

    #[test]
    fn comments_flow_into_research_and_unreadable_reply_preserves_picks() {
        struct CommentNet;
        impl Net for CommentNet {
            fn source(&self, req: &SourceReq, _have: Option<&CacheEntry>) -> Fetched {
                let body = if req.url.contains("/api/v1/items/") {
                    r#"{"children":[{"author":"alice","text":"<p>Latency dropped by 35% after switching to io_uring workers.</p>"}]}"#
                } else if req.url.contains(".json?limit=5") {
                    r#"[{},{"data":{"children":[{"kind":"t1","data":{"author":"dev","score":42,"body":"Compile throughput scaled cleanly across 16 cores."}}]}}]"#
                } else {
                    ""
                };
                if !body.is_empty() {
                    return Fetched::Body {
                        body: body.into(),
                        etag: None,
                        last_modified: None,
                    };
                }
                FakeNet.source(req, None)
            }
            fn page(&self, url: &str) -> Result<String, String> {
                FakeNet.page(url)
            }
            fn image(&self, url: &str) -> Result<Vec<u8>, FetchErr> {
                FakeNet.image(url)
            }
        }

        let d = dirs("comments-unreadable");
        let bad_client = Script::new(&["not valid json"]);
        let res = run_once(&d.config, "grok-test", &bad_client, &CommentNet, NOW).expect("run");
        assert_eq!(res, Outcome::Nothing(pw::UNREADABLE.into()));
        let seen_msg = &bad_client.seen.lock().unwrap()[0];
        assert!(
            seen_msg.contains("Latency dropped by 35%"),
            "HN comment should reach research prompt: {seen_msg}"
        );
        assert!(
            ps::load_cache(&d.config.join(ps::CACHE_FILE))
                .seen
                .is_empty(),
            "parse_written failure must not burn picks in seen cache"
        );
    }

    #[test]
    fn noisy_chats_are_blocked_while_contextual_cards_seed_from_memory_and_ideas() {
        use nyx_core::amr::{remember_context, AmrStore, ContextCard, NodeType};
        use nyx_core::interests::{self, InterestProfile, InterestSource};

        let d = dirs("contextual-memory-pulse");
        // Seed legacy polluted From-memory / From-chats topics in interests.json.
        let mut profile = InterestProfile::default();
        profile.add("QA check", InterestSource::Memory, NOW);
        profile.add("lol", InterestSource::Chats, NOW);
        interests::save(&d.config.join(interests::FILE_NAME), &profile).expect("save interests");

        // Raw chat noise must not enter taste_events or interests evidence.
        note_chat_in(
            &d.config,
            "chat-qa",
            "QA check: reply with just the word ok.",
            NOW,
        );
        note_chat_in(
            &d.config,
            "chat-cmd",
            "Run the shell command ls -la",
            NOW + 1,
        );
        note_chat(&d.config, "lol", NOW + 2);
        assert!(state(&d.config).taste_events.is_empty());

        // Write a clean contextual card AND an on-disk raw chat noise card into AMR.
        let store = AmrStore::at(d.config.join("amr"));
        remember_context(
            &store,
            &ContextCard {
                summary: "Follows tokio async runtime releases for Rust services".into(),
                why_saved: "Maintains async Rust microservices".into(),
                learned: "Prefers tokio and Rust async patterns".into(),
                continue_learning: "Track Rust 1.99 async closures ergonomics".into(),
                category: "work".into(),
                source: "reflect:context".into(),
                tags: vec!["context".into(), "tokio".into()],
                confidence: 0.9,
                node_type: Some(NodeType::Preference),
                ..Default::default()
            },
            NOW,
        )
        .expect("remember context");

        std::fs::create_dir_all(d.config.join("amr/nodes")).expect("mkdir");
        std::fs::write(
            d.config.join("amr/nodes/legacy-qa.md"),
            "---\nid: legacy-qa\ntype: fact\ncreated: 2026-11-11T08:00:00Z\nupdated: 2026-11-11T08:00:00Z\nsource: chat:qa#1\nconfidence: 0.9\n---\nQA check: reply with just the word ok.\n",
        )
        .expect("write noise");

        let client = Script::new(&[IDEAS]);
        assert_eq!(run_ideas(&d.config, "grok-test", &client, NOW), Ok(1));

        let synced = interests::load(&d.config.join(interests::FILE_NAME));
        assert!(
            synced.find("tokio").is_some(),
            "clean contextual topic added"
        );
        assert!(
            synced.find("QA check").is_none(),
            "noisy memory topic pruned"
        );
        assert!(synced.find("lol").is_none(), "noisy chat topic pruned");

        let seen = client.seen.lock().unwrap().join("\n");
        assert!(
            seen.contains("Prefers tokio and Rust async patterns"),
            "{seen}"
        );
        assert!(
            seen.contains("Track Rust 1.99 async closures ergonomics"),
            "{seen}"
        );
        assert!(!seen.contains("QA check"), "{seen}");
        assert!(!seen.contains("shell command"), "{seen}");
        assert!(!seen.contains("lol"), "{seen}");
    }
}
