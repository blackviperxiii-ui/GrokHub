//! Pictures in a local chat (local router, step 7).
//!
//! A `llama-server` started without `--mmproj` refuses any request that
//! carries an `image_url` part, and pictures stay in the chat's history, so
//! every later local turn of that chat failed the same way. A launch that
//! carries its vision projector reads them; for any other, each picture is
//! swapped for [`BLIND_NOTE`]: the turn is answered without the picture
//! instead of failing.
//!
//! The projector is the catalog's `projector` row for the chat model, its
//! file beside the model's, at the row's pinned size and SHA-256
//! ([`verify_projector`]): another model's projector is refused, never
//! loaded. A model the user added takes the projector beside it that names
//! it ([`added_projector`]). It loads only for a chat whose newest message
//! carries a picture ([`PictureGuard`]); an engine that refused it with a
//! model keeps a lasting record ([`note_refused`]), so it isn't tried again
//! until the engine changes.
//!
//! A launch that reads pictures gets them as PNG or JPEG: [`prepare_images`]
//! transcodes WebP and other formats first, since `llama-server`'s
//! `stb_image` decoder fails on them without a word.
//!
//! `{config}/vision_helper.toml` `enabled = true` is off by default. When it
//! is on and the acting launch cannot see pictures, each picture is sent as
//! a `background:vision` describe call and the actor gets that short text
//! instead of [`BLIND_NOTE`]. A local launch that already sees pictures
//! describes on this computer; otherwise the describe goes online only when
//! the same rules as [`reads_online`] allow it and the egress guard lets the
//! call leave. A refused or failed describe falls back to [`BLIND_NOTE`].

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use nyx_core::local_setup::{LocalModel, ModelKind};
use nyx_core::model_registry::profile::ModelProfile;
use nyx_core::model_registry::Registry;

use crate::client::{
    CancelToken, ContentPart, InputItem, ModelClient, ResponsesRequest, DEFAULT_MODEL,
};

use super::RouteInput;

/// Optional describe of pictures a blind local actor cannot see.
pub const HELPER_CONFIG: &str = "vision_helper.toml";
/// Class named on the helper's describe call.
pub const HELPER_CLASS: &str = "background:vision";
/// How much of a helper description the actor is given.
pub const DESC_CAP: usize = 400;

type ClientPtr = *const (dyn ModelClient + 'static);
type Describer = fn(&str) -> Option<String>;

/// What stands in for a picture the running model can't see.
pub const BLIND_NOTE: &str =
    "[A picture was attached here. The model on this computer can't see pictures, so it wasn't read.]";

/// The router's rule when [`reads_online`] took the device out of the pick.
pub const NO_VISION_RULE: &str = "local:no_vision";

/// A picture the device can't see goes to an online model that can, when
/// the turn may leave this computer: never an 18+ turn, a voice set to
/// Local only, sensitive data without your grant, or offline. Online, only
/// background steps reach the device through the router (a chat is never in
/// [`super::local::LOCAL_CLASSES`]), so a chat picture already goes online
/// by the image fit in [`super::policy::fits`]. A step rides on the model
/// loaded now (background work never swaps one), so the device keeps a
/// picture when that launch carries its projector
/// ([`super::local::LocalGate::sees_pictures`]).
pub fn reads_online(input: &RouteInput<'_>) -> bool {
    input.needs_image
        && !input.local.sees_pictures
        && !input.adult
        && !matches!(
            input.voice_reply,
            Some(super::voice_route::ReplyPref::LocalOnly)
        )
        && !(input.local.sensitive && !input.local.cloud_grant)
        && !input.local.offline
        && !input.local.offline_switch
}

/// `id` is listed as reading pictures. A model whose input kinds are
/// unknown may not, so it never stands in for the device on a picture:
/// the chat would say an online model read a picture nothing read.
pub fn reads_pictures(reg: &Registry, profiles: &BTreeMap<String, ModelProfile>, id: &str) -> bool {
    profiles
        .get(id)
        .and_then(|p| p.metadata.input_modalities.as_ref())
        .or(reg.get(id).and_then(|r| r.meta.input_modalities.as_ref()))
        .is_some_and(|m| m.iter().any(|x| x == "image"))
}

/// Where this thread's request stands with a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picture {
    None,
    /// The person's newest message carries one.
    Wanted,
    /// ...and the turn already waited for the requests on a server that
    /// can't see it ([`note_waited`]).
    Waited,
}

thread_local! {
    static PICTURE: Cell<Picture> = const { Cell::new(Picture::None) };
}

/// Marks this thread's request as carrying a picture in the person's newest
/// message, for the swap planner, until dropped.
pub struct PictureGuard(Picture);

impl PictureGuard {
    pub fn set(on: bool) -> Self {
        let p = if on { Picture::Wanted } else { Picture::None };
        PictureGuard(PICTURE.with(|c| c.replace(p)))
    }
}

impl Drop for PictureGuard {
    fn drop(&mut self) {
        PICTURE.with(|c| c.set(self.0));
    }
}

/// This thread's request wants its newest picture read ([`PictureGuard`]).
pub fn wants_picture() -> bool {
    PICTURE.with(Cell::get) != Picture::None
}

/// The picture turn waited, as long as it may, for the requests on the
/// running server (background helpers hold it right after a person's
/// message): the swap goes ahead past them now.
pub fn note_waited() {
    PICTURE.with(|c| {
        if c.get() == Picture::Wanted {
            c.set(Picture::Waited);
        }
    });
}

/// [`note_waited`] ran for this thread's picture turn.
pub fn waited() -> bool {
    PICTURE.with(Cell::get) == Picture::Waited
}

/// Why a chat model has no vision projector to load. A picture launch is
/// refused with this instead of loading a projector made for another model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectorRefusal {
    /// The catalog pairs no projector with this model.
    NotPaired,
    /// Its projector (this file) isn't beside the model.
    Missing(&'static str),
    /// The file has the projector's name but isn't the pinned one: another
    /// model's projector, or a damaged download.
    Mismatch(&'static str),
    /// The projector couldn't be read to check it.
    Unreadable(&'static str),
    /// This engine doesn't list `--mmproj`.
    EngineTooOld,
    /// This engine refused the projector with this model before ([`refused`]).
    EngineRefused,
}

impl std::fmt::Display for ProjectorRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPaired => write!(f, "this model has no vision projector, so it can't read pictures"),
            Self::Missing(file) => write!(
                f,
                "this model's vision projector ({file}) isn't on disk; download it to read pictures"
            ),
            Self::Mismatch(file) => write!(
                f,
                "the vision projector {file} isn't the one made for this model; delete it and download it again"
            ),
            Self::Unreadable(file) => write!(f, "the vision projector {file} couldn't be read"),
            Self::EngineTooOld => write!(f, "this local engine is too old to load a vision projector"),
            Self::EngineRefused => write!(f, "this local engine couldn't load this model's vision projector"),
        }
    }
}

/// A projector file as it was when its SHA-256 was checked, and whether it
/// matched. A changed file is checked again.
type Checked = (u64, Option<std::time::SystemTime>, bool);
static CHECKED: Mutex<BTreeMap<PathBuf, Checked>> = Mutex::new(BTreeMap::new());

fn stamp(path: &Path) -> Option<(u64, Option<std::time::SystemTime>)> {
    let md = std::fs::metadata(path).ok()?;
    md.is_file().then(|| (md.len(), md.modified().ok()))
}

/// The kept SHA-256 verdict on `path`, when the file hasn't changed since.
fn checked(path: &Path, (len, modified): (u64, Option<std::time::SystemTime>)) -> Option<bool> {
    let all = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    all.get(path)
        .filter(|(l, m, _)| (*l, *m) == (len, modified))
        .map(|(_, _, ok)| *ok)
}

fn keep_checked(path: &Path, (len, modified): (u64, Option<std::time::SystemTime>), ok: bool) {
    CHECKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf(), (len, modified, ok));
}

/// Tests: count a stand-in projector file as the pinned one.
#[cfg(test)]
pub(crate) fn trust_projector(path: &Path) {
    keep_checked(path, stamp(path).expect("projector file"), true);
}

/// The catalog's projector row for the chat model in `model`, when the two
/// rows name each other.
fn projector_row(model: &Path) -> Option<&'static LocalModel> {
    let row = super::local_autoconfig::catalog_model_for(model)?;
    nyx_core::local_setup::model_by_id(row.projector?)
        .filter(|v| v.kind == ModelKind::VisionProjector && v.pairs_with == Some(row.id))
}

/// The projector paired with the chat model in `model`: the catalog's file
/// beside the model's (projectors download to the models folder), at its
/// pinned size. Cheap enough for the planner; [`verify_projector`] also
/// checks the hash, and a file that failed it is refused here from then on.
pub fn projector_for(model: &Path) -> Result<PathBuf, ProjectorRefusal> {
    if is_added(model) {
        return added_projector(model).ok_or(ProjectorRefusal::NotPaired);
    }
    let v = projector_row(model).ok_or(ProjectorRefusal::NotPaired)?;
    let path = model.with_file_name(v.file);
    check_size(&path, v)?;
    Ok(path)
}

fn is_added(model: &Path) -> bool {
    super::local_autoconfig::catalog_model_for(model).is_none()
}

/// `name` in lower-case letters and digits, without `.gguf`.
fn squash(name: &str) -> String {
    name.to_ascii_lowercase()
        .trim_end_matches(".gguf")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

/// The model a projector file names; empty when it names none.
fn named_by(file: &str) -> String {
    let squashed = squash(file).replace("mmproj", "");
    let base = ["bf16", "f16", "fp16", "f32", "q80"]
        .iter()
        .find_map(|q| squashed.strip_suffix(q))
        .unwrap_or(&squashed);
    if base == "model" {
        String::new()
    } else {
        base.to_string()
    }
}

/// The projector beside a model the user added. One that names the model
/// wins. One that names no model counts in a folder of that model's own,
/// as LM Studio keeps them, and never in a folder shared by several. The
/// file has to be a sound projector GGUF.
fn added_projector(model: &Path) -> Option<PathBuf> {
    let name = model.file_name()?.to_str()?;
    if !name.to_ascii_lowercase().ends_with(".gguf") || !model.is_file() {
        return None;
    }
    let dir = model.parent()?;
    let mut projectors = Vec::new();
    let mut models = Vec::new();
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        let low = file.to_ascii_lowercase();
        if !low.ends_with(".gguf") {
            continue;
        }
        if low.contains("mmproj") {
            projectors.push((file, e.path()));
        } else {
            models.push(squash(&file));
        }
    }
    if projectors.is_empty() {
        return None;
    }
    let me = squash(name);
    let own_folder = || {
        let studio = dir
            .components()
            .any(|c| matches!(c.as_os_str().to_str(), Some(".lmstudio" | "lm-studio")));
        let folder = dir.file_name().map(|n| squash(&n.to_string_lossy()));
        let shared = folder
            .as_deref()
            .is_none_or(|f| matches!(f, "models" | "downloads" | "gguf" | "llm" | "llms"));
        // Several quantizations of one model share most of their name.
        let stem: String = me.chars().take(me.len().min(12)).collect();
        studio || (!shared && models.iter().all(|m| m.starts_with(&stem)))
    };
    projectors.sort();
    let mut named: Vec<(usize, PathBuf)> = projectors
        .into_iter()
        .filter_map(|(file, path)| {
            let base = named_by(&file);
            if base.is_empty() {
                own_folder().then_some((0, path))
            } else {
                me.starts_with(&base).then_some((base.len(), path))
            }
        })
        .collect();
    named.sort_by_key(|(len, _)| std::cmp::Reverse(*len));
    named
        .into_iter()
        .map(|(_, p)| p)
        .find(|p| sound_projector(p))
}

/// `path` is a whole projector GGUF that passes the safety scan. Read once
/// per file version.
fn sound_projector(path: &Path) -> bool {
    use nyx_core::gguf::{parse_header_scan, GgufExpect};
    let Some(at) = stamp(path) else {
        return false;
    };
    if let Some(ok) = checked(path, at) {
        return ok;
    }
    let ok = std::fs::File::open(path).is_ok_and(|f| {
        parse_header_scan(&mut std::io::BufReader::new(f), false, GgufExpect::Weights)
            .is_ok_and(|h| h.arch == "clip")
    }) && nyx_core::gguf_scan::scan_file_for(path, GgufExpect::Weights).is_ok();
    keep_checked(path, at, ok);
    ok
}

fn check_size(path: &Path, v: &LocalModel) -> Result<(), ProjectorRefusal> {
    let at = stamp(path).ok_or(ProjectorRefusal::Missing(v.file))?;
    match checked(path, at) {
        Some(true) => Ok(()),
        None if v.bytes.is_none_or(|b| b == at.0) => Ok(()),
        None => Err(mismatched(path, at, v)),
        Some(false) => Err(ProjectorRefusal::Mismatch(v.file)),
    }
}

/// [`projector_for`], with the file's SHA-256 checked against the catalog's
/// pin. The hash is read once per file per run, before anything loaded is
/// stopped for the picture.
pub fn verify_projector(model: &Path) -> Result<PathBuf, ProjectorRefusal> {
    if is_added(model) {
        return added_projector(model).ok_or(ProjectorRefusal::NotPaired);
    }
    let v = projector_row(model).ok_or(ProjectorRefusal::NotPaired)?;
    let path = model.with_file_name(v.file);
    verify_file(&path, v)?;
    Ok(path)
}

fn verify_file(path: &Path, v: &LocalModel) -> Result<(), ProjectorRefusal> {
    check_size(path, v)?;
    let at = stamp(path).ok_or(ProjectorRefusal::Missing(v.file))?;
    if checked(path, at) == Some(true) {
        return Ok(());
    }
    let sha = nyx_core::model_download::sha256_file(path)
        .map_err(|_| ProjectorRefusal::Unreadable(v.file))?;
    if !sha.eq_ignore_ascii_case(v.sha256) {
        return Err(mismatched(path, at, v));
    }
    keep_checked(path, at, true);
    Ok(())
}

/// Remember that `path` isn't the pinned projector, and log it this once.
fn mismatched(
    path: &Path,
    at: (u64, Option<std::time::SystemTime>),
    v: &LocalModel,
) -> ProjectorRefusal {
    keep_checked(path, at, false);
    let why = ProjectorRefusal::Mismatch(v.file);
    super::local_health::log("vision_off", Some(&why.to_string()));
    why
}

/// Where the lasting record of projectors an engine refused lives, in the
/// folder beside `autotune.json`.
pub const REFUSED_FILE: &str = "vision_refused.json";

/// The record's key: the model file and the engine build (its size), so a
/// new engine tries again.
fn refused_key(binary: &Path, model: &Path) -> Option<String> {
    let engine = std::fs::metadata(binary).ok()?.len();
    let file = model.file_name()?.to_str()?;
    Some(format!("{file}|engine:{engine}"))
}

fn read_refused(dir: &Path) -> BTreeMap<String, bool> {
    std::fs::read_to_string(dir.join(REFUSED_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The engine in `binary` refused `model`'s projector (see [`note_refused`]).
pub fn refused(binary: &Path, model: &Path) -> bool {
    super::local_autoconfig::tune_dir().is_some_and(|d| refused_in(&d, binary, model))
}

pub fn refused_in(dir: &Path, binary: &Path, model: &Path) -> bool {
    refused_key(binary, model).is_some_and(|k| read_refused(dir).contains_key(&k))
}

/// A start with `model`'s projector failed and the same launch without it
/// ran: this engine won't load the projector with that model (beside its
/// drafter, when it has one). Vision skips the model until the engine
/// changes.
pub fn note_refused(binary: &Path, model: &Path) {
    if let Some(dir) = super::local_autoconfig::tune_dir() {
        let _ = note_refused_in(&dir, binary, model);
    }
}

pub fn note_refused_in(dir: &Path, binary: &Path, model: &Path) -> Result<(), String> {
    let key = refused_key(binary, model).ok_or("the engine or model file is missing")?;
    let mut all = read_refused(dir);
    all.insert(key, true);
    let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(REFUSED_FILE), format!("{text}\n")).map_err(|e| e.to_string())
}

/// Summary of preparing images for a local `llama-server` turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VisionOutcome {
    /// Images kept in the request for `--mmproj` vision.
    pub kept: usize,
    /// Images transcoded or normalized to PNG/JPEG before `llama-server`.
    pub transcoded: usize,
    /// Images replaced with [`BLIND_NOTE`] (no `--mmproj`, or undecodable format).
    pub stripped: usize,
}

/// Whether `{config}/vision_helper.toml` turns the helper on. Missing or
/// unreadable is off.
pub fn helper_enabled() -> bool {
    helper_enabled_in(&crate::perm::config_dir())
}

pub fn helper_enabled_in(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join(HELPER_CONFIG))
        .map(|text| {
            crate::config_file::parse(HELPER_CONFIG, &text, &["enabled"]).flag("enabled", false)
        })
        .unwrap_or(false)
}

/// Prepare every image in `input` for `llama-server`.
///
/// - When `has_vision` is `false` and the helper is off, strips all images to
///   [`BLIND_NOTE`].
/// - When `has_vision` is `false` and the helper is on, replaces each picture
///   with a short description, or [`BLIND_NOTE`] when the describe cannot run.
/// - When `has_vision` is `true`, keeps PNG/JPEG images and transcodes WebP or
///   other non-PNG/JPEG data URLs to PNG so `llama.cpp`'s `stb_image` never
///   fails silently. Any image that cannot be decoded falls back to
///   [`BLIND_NOTE`].
pub fn prepare_images(input: &mut [InputItem], has_vision: bool) -> VisionOutcome {
    if !has_vision {
        if helper_enabled() {
            return describe_blind(input);
        }
        return VisionOutcome {
            kept: 0,
            transcoded: 0,
            stripped: strip_images(input),
        };
    }
    let mut out = VisionOutcome::default();
    for item in input {
        let InputItem::Message { content, .. } = item else {
            continue;
        };
        for part in content.iter_mut() {
            if let ContentPart::InputImage(url) = part {
                match transcode_image_data_url(url) {
                    Ok(normalized) => {
                        if normalized != *url {
                            *url = normalized;
                            out.transcoded += 1;
                        }
                        out.kept += 1;
                    }
                    Err(_) => {
                        *part = ContentPart::InputText(BLIND_NOTE.into());
                        out.stripped += 1;
                    }
                }
            }
        }
    }
    out
}

/// Normalize a `data:image/...;base64,...` URL so `llama-server` (`stb_image`)
/// always receives valid PNG or JPEG bytes. WebP and other non-PNG/JPEG
/// formats are transcoded to PNG.
pub fn transcode_image_data_url(url: &str) -> Result<String, String> {
    let Some(rest) = url.strip_prefix("data:") else {
        return Ok(url.to_string());
    };
    let Some((header, b64)) = rest.split_once(',') else {
        return Err("malformed data URL".into());
    };
    if !header.ends_with(";base64") {
        return Err("non-base64 data URL".into());
    }
    let mime = header
        .trim_end_matches(";base64")
        .trim()
        .to_ascii_lowercase();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| format!("invalid base64 image: {e}"))?;

    if is_png(&bytes) {
        if mime == "image/png" {
            return Ok(url.to_string());
        }
        return Ok(format!("data:image/png;base64,{}", b64.trim()));
    }
    if is_jpeg(&bytes) {
        if mime == "image/jpeg" || mime == "image/jpg" {
            return Ok(url.to_string());
        }
        return Ok(format!("data:image/jpeg;base64,{}", b64.trim()));
    }

    // WebP or any other non-PNG/JPEG format: decode and re-encode as PNG.
    let png_bytes = decode_to_png(&bytes)?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    Ok(format!("data:image/png;base64,{encoded}"))
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
}

fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF]
}

pub fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn decode_to_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if let Ok(img) = image::load_from_memory(bytes) {
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png)
            .map_err(|e| format!("encode png: {e}"))?;
        return Ok(buf.into_inner());
    }
    if is_webp(bytes) {
        return transcode_webp_via_tool(bytes);
    }
    Err("unsupported image format for local vision".into())
}

const TRANSCODE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

fn run_webp_transcoder(
    program: &str,
    args: &[&str],
    bytes: &[u8],
    timeout: std::time::Duration,
) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    use std::process::Stdio;

    let mut cmd = nyx_core::proc_util::command(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    nyx_core::proc_util::hide_windows_console(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let writer = child.stdin.take().map(|mut stdin| {
        let payload = bytes.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        })
    });
    let reader = child.stdout.take().map(|mut stdout| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        })
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    if let Some(w) = writer {
        let _ = w.join();
    }
    let stdout = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    status.filter(|s| s.success()).map(|_| stdout)
}

fn transcode_webp_via_tool(bytes: &[u8]) -> Result<Vec<u8>, String> {
    // Try ffmpeg first (stdin -> stdout PNG, zero temp files).
    if let Some(out) = run_webp_transcoder(
        "ffmpeg",
        &[
            "-v",
            "error",
            "-f",
            "webp_pipe",
            "-i",
            "pipe:0",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ],
        bytes,
        TRANSCODE_TIMEOUT,
    ) && is_png(&out)
    {
        return Ok(out);
    }

    // Fallback: python3 + Pillow if installed (stdin -> stdout PNG).
    const PY_WEBP_TO_PNG: &str = "import io,sys;from PIL import Image;im=Image.open(io.BytesIO(sys.stdin.buffer.read()));b=io.BytesIO();im.save(b,'PNG');sys.stdout.buffer.write(b.getvalue())";
    for py in ["python3", "python"] {
        if let Some(out) = run_webp_transcoder(
            py,
            &["-I", "-B", "-c", PY_WEBP_TO_PNG],
            bytes,
            TRANSCODE_TIMEOUT,
        ) && is_png(&out)
        {
            return Ok(out);
        }
    }

    Err("no WebP-to-PNG decoder available".into())
}

/// Turn every picture in `input` into [`BLIND_NOTE`]. Returns how many it
/// replaced.
pub fn strip_images(input: &mut [InputItem]) -> usize {
    let mut n = 0;
    for item in input {
        let InputItem::Message { content, .. } = item else {
            continue;
        };
        for part in content.iter_mut() {
            if matches!(part, ContentPart::InputImage(_)) {
                *part = ContentPart::InputText(BLIND_NOTE.into());
                n += 1;
            }
        }
    }
    n
}

/// Replace each picture with a helper description, or [`BLIND_NOTE`] when
/// the describe cannot run. `stripped` counts the fallbacks.
fn describe_blind(input: &mut [InputItem]) -> VisionOutcome {
    let mut out = VisionOutcome::default();
    let adult = super::adult::explicit(input) || super::adult::voice_on(input);
    for item in input.iter_mut() {
        let InputItem::Message { content, .. } = item else {
            continue;
        };
        for part in content.iter_mut() {
            let ContentPart::InputImage(url) = part else {
                continue;
            };
            match describe_picture(url, adult) {
                Some(text) => {
                    *part = ContentPart::InputText(text);
                }
                None => {
                    *part = ContentPart::InputText(BLIND_NOTE.into());
                    out.stripped += 1;
                }
            }
        }
    }
    out
}

fn describe_picture(url: &str, adult: bool) -> Option<String> {
    if IN_HELPER.with(Cell::get) {
        return None;
    }
    if let Some(text) = TEST_DESCRIBER.with(|slot| slot.borrow().as_ref().and_then(|f| f(url))) {
        return clip_description(&text);
    }
    IN_HELPER.with(|c| c.set(true));
    let text = describe_local(url).or_else(|| describe_online(url, adult));
    IN_HELPER.with(|c| c.set(false));
    text.and_then(|t| clip_description(&t))
}

fn clip_description(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body: String = trimmed.chars().take(DESC_CAP).collect();
    Some(format!("Picture: {body}"))
}

fn describe_local(url: &str) -> Option<String> {
    let rt = super::local::runtime()?;
    describe_with_local(rt.as_ref(), describe_input(url))
}

fn describe_with_local(
    rt: &dyn super::local::LocalRuntime,
    input: Vec<InputItem>,
) -> Option<String> {
    if !rt.sees_pictures() {
        return None;
    }
    let cancel = helper_cancel();
    let req = ResponsesRequest {
        model: "local".into(),
        effort: Some("low".into()),
        input,
        conversation_id: HELPER_CLASS.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    rt.chat_tools(&req, &cancel).ok().map(|out| out.text)
}

fn describe_online(url: &str, adult: bool) -> Option<String> {
    describe_online_input(describe_input(url), adult)
}

fn describe_online_input(input: Vec<InputItem>, adult: bool) -> Option<String> {
    if !online_describe_allowed(adult) {
        return None;
    }
    let data = [crate::harness::DataClass::Chat];
    crate::harness::guard_quiet(
        &crate::perm::app_config_dir(),
        &crate::harness::EgressReq::new(crate::client::RESPONSES_URL, &data),
    )
    .ok()?;
    let cancel = helper_cancel();
    let req = ResponsesRequest {
        model: DEFAULT_MODEL.into(),
        effort: Some("low".into()),
        input,
        conversation_id: HELPER_CLASS.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    HELPER_CLIENT.with(|slot| {
        let ptr = (*slot.borrow())?;
        // SAFETY: `HelperScope` stores this pointer only while `stream_routed`
        // holds the client, and drops the scope before that borrow ends.
        let client = unsafe { &*ptr };
        client
            .stream(&req, &cancel, &mut |_| {})
            .ok()
            .map(|out| out.text)
    })
}

fn describe_input(url: &str) -> Vec<InputItem> {
    picture_input(
        url,
        "Describe this picture for a model that cannot see it. Name the visible controls, the text, and where they sit. Keep it short.",
    )
}

fn picture_input(url: &str, prompt: &str) -> Vec<InputItem> {
    vec![InputItem::Message {
        role: "user".into(),
        content: vec![
            ContentPart::InputText(prompt.to_string()),
            ContentPart::InputImage(url.to_string()),
        ],
    }]
}

/// Whether an installed local model can read pictures. Does not start a model.
fn local_model_vision_installed() -> bool {
    if !super::local::available() {
        return false;
    }
    if super::local_sidecar::loaded().is_some_and(|l| {
        l.launch.as_ref().is_some_and(|a| a.projector.is_some()) || projector_for(&l.model).is_ok()
    }) {
        return true;
    }
    let dir = crate::perm::app_config_dir();
    let Some(paths) = super::local_sidecar::resolve_paths(&dir) else {
        return false;
    };
    let loads =
        |model: &Path| super::local_autoconfig::projector_args(&paths.binary, model).is_ok();
    loads(&paths.model)
        || super::local_sidecar::on_disk(&dir)
            .iter()
            .any(|(_, model)| loads(model))
}

/// Whether model tagging has a configured vision model. Does not start a model
/// or contact an online service.
pub fn model_vision_available(config_dir: &Path) -> bool {
    local_model_vision_installed() || helper_enabled_in(config_dir)
}

/// Tag a rendered 3D model through `background:vision`: the local llama.cpp
/// vision model first, then the online helper only when the user enabled it.
/// `Ok(None)` means no vision model is available right now.
pub fn tag_model(
    config_dir: &Path,
    png: &[u8],
    prompt: &str,
    online: &dyn Fn() -> Option<Box<dyn ModelClient>>,
) -> Result<Option<nyx_core::pulse_models::visual::VisualTags>, String> {
    let url = nyx_core::pulse_models::visual::data_url(png);
    let local = || {
        if !local_model_vision_installed() {
            return None;
        }
        if super::local_sidecar::in_flight() > 0 || super::local_sidecar::code_holds_sidecar() {
            return None;
        }
        let _picture = PictureGuard::set(true);
        let rt = super::local::runtime()?;
        describe_with_local(rt.as_ref(), picture_input(&url, prompt))
    };
    let remote = || {
        if !helper_enabled_in(config_dir) || nyx_core::offline::enabled() {
            return None;
        }
        // A busy local model should be retried later rather than sending the
        // picture online.
        if local_model_vision_installed()
            && (super::local_sidecar::in_flight() > 0 || super::local_sidecar::code_holds_sidecar())
        {
            return None;
        }
        let client = online()?;
        let cancel = CancelToken::default();
        let _scope = HelperScope::bind(client.as_ref(), &cancel);
        describe_online_input(picture_input(&url, prompt), false)
    };
    tag_with(local, remote)
}

fn tag_with(
    local: impl FnOnce() -> Option<String>,
    remote: impl FnOnce() -> Option<String>,
) -> Result<Option<nyx_core::pulse_models::visual::VisualTags>, String> {
    use nyx_core::pulse_models::visual::VisualTags;
    let mut error = None;
    if let Some(reply) = local() {
        match VisualTags::parse(&reply) {
            Ok(tags) => return Ok(Some(tags)),
            Err(e) => error = Some(e),
        }
    }
    if let Some(reply) = remote() {
        return VisualTags::parse(&reply).map(Some);
    }
    match error {
        Some(e) => Err(e),
        None => Ok(None),
    }
}

/// Same gates as [`reads_online`]: never an 18+ turn, Local only, sensitive
/// data without a grant, or offline.
fn online_describe_allowed(adult: bool) -> bool {
    if adult {
        return false;
    }
    if matches!(
        super::voice_route::active_reply_pref(&crate::perm::app_config_dir()),
        Some(super::voice_route::ReplyPref::LocalOnly)
    ) {
        return false;
    }
    let (sensitive, cloud_grant) = HELPER_PRIVACY.with(Cell::get);
    if sensitive && !cloud_grant {
        return false;
    }
    if nyx_core::offline::enabled() {
        return false;
    }
    super::connectivity::sync_from_core();
    if super::connectivity::state().prefer_local() {
        return false;
    }
    HELPER_CLIENT.with(|slot| slot.borrow().is_some())
}

fn helper_cancel() -> CancelToken {
    HELPER_CANCEL.with(|slot| slot.borrow().clone().unwrap_or_default())
}

thread_local! {
    static IN_HELPER: Cell<bool> = const { Cell::new(false) };
    static HELPER_CLIENT: RefCell<Option<ClientPtr>> = const { RefCell::new(None) };
    static HELPER_CANCEL: RefCell<Option<CancelToken>> = const { RefCell::new(None) };
    static HELPER_PRIVACY: Cell<(bool, bool)> = const { Cell::new((false, false)) };
    static TEST_DESCRIBER: RefCell<Option<Describer>> = const { RefCell::new(None) };
}

/// Holds the turn's model client so a blind local actor can ask it to
/// describe a picture. Dropped before the client borrow ends.
pub struct HelperScope {
    prev_client: Option<ClientPtr>,
    prev_cancel: Option<CancelToken>,
    prev_privacy: (bool, bool),
}

impl HelperScope {
    pub fn bind(client: &dyn ModelClient, cancel: &CancelToken) -> Self {
        // SAFETY: Drop clears the pointer before `client` goes away, and the
        // helper only reads it on this thread while the scope is live.
        let ptr = unsafe {
            std::mem::transmute::<*const dyn ModelClient, ClientPtr>(
                client as *const dyn ModelClient,
            )
        };
        let prev_client = HELPER_CLIENT.with(|slot| slot.replace(Some(ptr)));
        let prev_cancel = HELPER_CANCEL.with(|slot| slot.replace(Some(cancel.clone())));
        let prev_privacy = HELPER_PRIVACY.with(Cell::get);
        Self {
            prev_client,
            prev_cancel,
            prev_privacy,
        }
    }

    /// Sensitive data and the cloud grant for this turn, from the router.
    pub fn note_privacy(sensitive: bool, cloud_grant: bool) {
        HELPER_PRIVACY.with(|c| c.set((sensitive, cloud_grant)));
    }
}

impl Drop for HelperScope {
    fn drop(&mut self) {
        HELPER_CLIENT.with(|slot| *slot.borrow_mut() = self.prev_client);
        HELPER_CANCEL.with(|slot| *slot.borrow_mut() = self.prev_cancel.take());
        HELPER_PRIVACY.with(|c| c.set(self.prev_privacy));
    }
}

/// Test hook: a describe that does not call a model.
#[cfg(test)]
pub fn set_test_describer(f: Option<Describer>) {
    TEST_DESCRIBER.with(|slot| *slot.borrow_mut() = f);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ResponsesRequest;

    fn user(parts: Vec<ContentPart>) -> InputItem {
        InputItem::Message {
            role: "user".into(),
            content: parts,
        }
    }

    fn img() -> ContentPart {
        ContentPart::InputImage("data:image/png;base64,YQ==".into())
    }

    #[test]
    fn only_the_pinned_projector_of_this_model_is_loaded() {
        let dir = crate::harness::test_dir("projector-pin");
        let e4b = nyx_core::local_setup::model_by_id("gemma-4-e4b-it-abliterated-q4_k").unwrap();
        let model = dir.join(e4b.file);
        const FILE: &str = "mmproj-Huihui-gemma-4-E4B-it-abliterated-BF16.gguf";
        let place = |mb: u64| {
            let f = std::fs::File::create(dir.join(FILE)).unwrap();
            f.set_len(mb).unwrap();
        };
        assert_eq!(
            projector_for(&model),
            Err(ProjectorRefusal::Missing(FILE)),
            "nothing on disk"
        );
        // The E2B's projector, saved under the E4B's name.
        place(986_833_408);
        assert_eq!(projector_for(&model), Err(ProjectorRefusal::Mismatch(FILE)));
        assert_eq!(
            projector_for(&model).unwrap_err().to_string(),
            "the vision projector mmproj-Huihui-gemma-4-E4B-it-abliterated-BF16.gguf isn't the one made for this model; delete it and download it again"
        );
        // Its own size passes the quick check, and a replaced file is read again.
        place(991_552_000);
        assert_eq!(projector_for(&model), Ok(dir.join(FILE)));
        // A model the catalog pairs with nothing has none, whatever is beside it.
        assert_eq!(
            projector_for(&dir.join("browsed-vlm-Q4_K_M.gguf")),
            Err(ProjectorRefusal::NotPaired)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_projector_of_the_right_size_and_the_wrong_hash_is_refused_for_good() {
        let dir = crate::harness::test_dir("projector-hash");
        let row = LocalModel {
            bytes: Some(9),
            // sha256("projector")
            sha256: "0f12166cd5d87ffdea9fac1f51ec96cb283f95e1e6b6dc35e14e15f2bad2ff69",
            ..*nyx_core::local_setup::model_by_id("gemma-4-e4b-it-abliterated-mmproj").unwrap()
        };
        let good = dir.join("good.gguf");
        std::fs::write(&good, b"projector").unwrap();
        assert_eq!(verify_file(&good, &row), Ok(()));
        let bad = dir.join("bad.gguf");
        std::fs::write(&bad, b"imposter!").unwrap();
        assert_eq!(check_size(&bad, &row), Ok(()), "the size alone looks right");
        let refused = Err(ProjectorRefusal::Mismatch(row.file));
        assert_eq!(verify_file(&bad, &row), refused);
        assert_eq!(check_size(&bad, &row), refused, "the planner skips it now");
        // Downloading it again clears the verdict.
        std::fs::remove_file(&bad).unwrap();
        assert_eq!(
            check_size(&bad, &row),
            Err(ProjectorRefusal::Missing(row.file))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_picture_becomes_the_note_and_text_stays() {
        let mut input = vec![
            user(vec![ContentPart::InputText("what is this?".into()), img()]),
            InputItem::FunctionCallOutput {
                call_id: "c1".into(),
                output: "done".into(),
            },
            user(vec![
                ContentPart::InputText("image from screenshot".into()),
                img(),
            ]),
        ];
        assert_eq!(strip_images(&mut input), 2);
        assert_eq!(
            input[0],
            user(vec![
                ContentPart::InputText("what is this?".into()),
                ContentPart::InputText(BLIND_NOTE.into()),
            ])
        );
        assert_eq!(
            input[2],
            user(vec![
                ContentPart::InputText("image from screenshot".into()),
                ContentPart::InputText(BLIND_NOTE.into()),
            ])
        );
        assert_eq!(strip_images(&mut input), 0);
    }

    #[test]
    fn a_stripped_request_posts_no_image_url() {
        let mut req = ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: vec![user(vec![ContentPart::InputText("hi".into()), img()])],
            conversation_id: "c".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        strip_images(&mut req.input);
        let body = super::super::providers::openai_body("local", None, &req);
        assert_eq!(
            body["messages"][0]["content"],
            serde_json::json!(format!("hi\n{BLIND_NOTE}"))
        );
        assert!(!body.to_string().contains("image_url"));
    }

    fn real_png_data_url() -> String {
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        let mut buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(buf.into_inner());
        format!("data:image/png;base64,{b64}")
    }

    #[test]
    fn vision_keeps_valid_png_and_relabels_mismatched_mime() {
        let png_url = real_png_data_url();
        let mislabeled = png_url.replacen("image/png", "image/webp", 1);
        let mut input = vec![user(vec![
            ContentPart::InputText("describe".into()),
            ContentPart::InputImage(png_url.clone()),
            ContentPart::InputImage(mislabeled),
        ])];
        let out = prepare_images(&mut input, true);
        assert_eq!(
            out,
            VisionOutcome {
                kept: 2,
                transcoded: 1,
                stripped: 0,
            }
        );
        let InputItem::Message { content, .. } = &input[0] else {
            panic!("expected message");
        };
        assert_eq!(content[1], ContentPart::InputImage(png_url.clone()));
        assert_eq!(content[2], ContentPart::InputImage(png_url));
    }

    #[test]
    fn vision_falls_back_to_blind_note_on_corrupt_image() {
        let bad = "data:image/webp;base64,bm90LWEtdmFsaWQtaW1hZ2U=";
        let mut input = vec![user(vec![ContentPart::InputImage(bad.into())])];
        let out = prepare_images(&mut input, true);
        assert_eq!(
            out,
            VisionOutcome {
                kept: 0,
                transcoded: 0,
                stripped: 1,
            }
        );
        assert_eq!(
            input[0],
            user(vec![ContentPart::InputText(BLIND_NOTE.into())])
        );
    }

    #[test]
    fn detects_webp_magic_header() {
        assert!(is_webp(b"RIFF\x12\x00\x00\x00WEBPVP8 "));
        assert!(!is_webp(b"\x89PNG\r\n\x1a\n0000"));
    }

    #[test]
    fn run_webp_transcoder_returns_none_when_binary_is_missing() {
        assert_eq!(
            run_webp_transcoder(
                "__grokhub_missing_webp_bin__",
                &[],
                b"RIFF\x12\x00\x00\x00WEBPVP8 ",
                std::time::Duration::from_millis(50)
            ),
            None
        );
    }

    fn fake_describe(_url: &str) -> Option<String> {
        Some("a Settings window with a Wi-Fi toggle that is On".into())
    }

    fn write_helper(dir: &std::path::Path, on: bool) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(HELPER_CONFIG),
            format!("enabled = {}\n", if on { "true" } else { "false" }),
        )
        .unwrap();
    }

    #[test]
    fn helper_off_keeps_the_blind_note() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-vision-helper-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_helper(&dir, false);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        set_test_describer(Some(fake_describe));
        let mut input = vec![user(vec![
            ContentPart::InputText("image from screenshot".into()),
            img(),
        ])];
        let out = prepare_images(&mut input, false);
        set_test_describer(None);
        assert_eq!(out.stripped, 1);
        assert_eq!(
            input[0],
            user(vec![
                ContentPart::InputText("image from screenshot".into()),
                ContentPart::InputText(BLIND_NOTE.into()),
            ])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_on_gives_a_description_instead_of_the_blind_note() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-vision-helper-on-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_helper(&dir, true);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        set_test_describer(Some(fake_describe));
        let mut input = vec![user(vec![
            ContentPart::InputText("image from screenshot".into()),
            img(),
        ])];
        let out = prepare_images(&mut input, false);
        set_test_describer(None);
        assert_eq!(out.stripped, 0);
        let InputItem::Message { content, .. } = &input[0] else {
            panic!("expected message");
        };
        let ContentPart::InputText(text) = &content[1] else {
            panic!("expected description");
        };
        assert!(text.starts_with("Picture: "), "{text}");
        assert!(text.contains("Wi-Fi toggle"), "{text}");
        assert!(!text.contains(BLIND_NOTE), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_on_falls_back_to_the_blind_note_when_describe_fails() {
        fn no_describe(_url: &str) -> Option<String> {
            None
        }
        let dir =
            std::env::temp_dir().join(format!("grokhub-vision-helper-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_helper(&dir, true);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        set_test_describer(Some(no_describe));
        let mut input = vec![user(vec![img()])];
        let out = prepare_images(&mut input, false);
        set_test_describer(None);
        assert_eq!(out.stripped, 1);
        assert_eq!(
            input[0],
            user(vec![ContentPart::InputText(BLIND_NOTE.into())])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_on_refuses_online_vision_when_offline() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-vision-helper-offline-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        write_helper(&dir, true);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _offline = nyx_core::offline::force_for_thread(true);
        set_test_describer(None);
        let mut input = vec![user(vec![img()])];
        let out = prepare_images(&mut input, false);
        assert_eq!(out.stripped, 1);
        assert_eq!(
            input[0],
            user(vec![ContentPart::InputText(BLIND_NOTE.into())])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_tagging_prefers_local_vision_and_uses_fallback_only_when_needed() {
        let local = r#"{"subject":"dragon","style":"organic","purpose":"decorative","print_technology":"resin","tags":["miniature"]}"#;
        let online = r#"{"subject":"hook","style":"simple","purpose":"functional","print_technology":"fdm","tags":["wall"]}"#;
        let got = tag_with(
            || Some(local.into()),
            || panic!("local result needs no fallback"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(got.subject, "dragon");
        let got = tag_with(|| None, || Some(online.into())).unwrap().unwrap();
        assert_eq!(got.subject, "hook");
        let got = tag_with(|| Some("unreadable".into()), || Some(online.into()))
            .unwrap()
            .unwrap();
        assert_eq!(got.subject, "hook");
        assert_eq!(tag_with(|| None, || None).unwrap(), None);
        assert!(tag_with(|| Some("unreadable".into()), || None).is_err());
    }

    #[test]
    fn model_tagging_without_a_vision_model_sends_nothing_online() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-model-vision-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let result = tag_model(&dir, b"image", "identify", &|| {
            panic!("online vision is disabled")
        });
        assert_eq!(result.unwrap(), None);
        assert!(!model_vision_available(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helper_missing_file_stays_off() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-vision-helper-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!helper_enabled_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
