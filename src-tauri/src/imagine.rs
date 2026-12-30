//! The Imagine page: images, and short videos when chosen, from a prompt.
//!
//! Generation runs the chat's own media tool (`nyx_agent::run_media_tool`):
//! the same request builders, EgressGuard and download caps, so this page adds
//! no HTTP client of its own. It signs the way the cabin did: Imagine's own
//! sign-in first (`nyx_agent::imagine_keychain`, the cabin's "Use a code",
//! kept in the same keychain account), then chat's (Sign in with Grok, else
//! the API key). A missing bearer for stills falls through to the on-device
//! picture model when that kit is installed; otherwise the page asks to sign in.
//!
//! Results land in `{config}/imagine/` and are pinned to the cabin's wall file
//! (`{config}/imagine-wall.json`), which is the page's gallery. The wall keeps
//! its own copy of each file in `{config}/imagine-wall/` (a hard link when the
//! disk allows), as the cabin does, so evicting a wall row never deletes the
//! original.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use nyx_agent::imagine_keychain::{self as own, Keychain};
use nyx_agent::xai_keychain::{Poll, SignIn, SignedIn, Started};
use nyx_agent::ImagineApi;
use nyx_core::{ImagineWall, WallGif, WallSeed};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// What the page says when the key is missing or Imagine refuses it.
pub const NEED_SIGNIN: &str = "Sign in to Imagine first.";
/// Imagine's own sign-in can no longer be renewed, and chat has none to lend.
pub const SIGN_IN_ENDED: &str = "Your Imagine sign-in ended. Sign out, then sign in again.";
/// xAI refused Imagine's own sign-in, and chat has none to lend.
pub const OWN_REFUSED: &str =
    "xAI didn't let this Grok sign-in use Imagine. Add an xAI API key in Settings → Account.";
pub const WALL_FILE: &str = "imagine-wall.json";
/// The aspect chips, square first (the default).
pub const ASPECTS: &[&str] = &["1:1", "2:3", "3:2", "9:16", "16:9"];
/// The count chips go 1 to this. Videos are always one.
pub const MAX_COUNT: u32 = 4;
pub const BUSY: &str = "Imagine is already making something. Stop it or wait for it.";
pub const STOPPED: &str = "Stopped.";
/// A wall file bigger than this is not the cabin's: it is left alone.
const WALL_CAP: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    #[default]
    Image,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub prompt: String,
    pub aspect: String,
    pub count: u32,
    pub kind: Kind,
}

/// One gallery tile; its file is read with [`image`] by `name`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tile {
    pub id: String,
    pub name: String,
    pub title: String,
    pub prompt: String,
    pub created_ms: u64,
    pub video: bool,
    pub tall: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// Newest first.
    pub tiles: Vec<Tile>,
    /// A Grok sign-in or a key is there to make something with.
    pub ready: bool,
    /// Imagine's own sign-in, when there is one ([`with_account`]).
    pub account: Option<SignedIn>,
    /// This computer can show a sign-in code ([`with_account`]).
    pub can_sign_in: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Made {
    pub page: Page,
    pub made: usize,
    /// Empty, or which results could not be saved.
    pub note: String,
}

pub fn media_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("imagine")
}

pub fn wall_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("imagine-wall")
}

fn wall_path(config_dir: &Path) -> PathBuf {
    config_dir.join(WALL_FILE)
}

fn key() -> Result<String, String> {
    crate::credential::load_key().map_err(|err| {
        if err == nyx_core::XAI_NEED_SIGNIN {
            NEED_SIGNIN.to_string()
        } else {
            err
        }
    })
}

/// The bearer chat would send: a live Grok sign-in first, else the API key.
/// The loopback test bearer never goes to xAI.
pub fn shared_bearer() -> Result<String, String> {
    if crate::credential::test_responses_url().is_some() {
        return Err(NEED_SIGNIN.into());
    }
    match crate::oauth::bearer(&crate::oauth::Keychain) {
        Ok(Some(bearer)) => Ok(bearer),
        Ok(None) => key(),
        Err(ended) => key().map_err(|_| ended),
    }
}

/// The bearer for a Make, in the cabin's order: Imagine's own sign-in, then
/// chat's ([`shared_bearer`]). `true` when it is Imagine's own.
pub fn bearer() -> Result<(String, bool), String> {
    if crate::credential::test_responses_url().is_some() {
        return Err(NEED_SIGNIN.into());
    }
    pick_bearer(own::bearer(&Keychain), shared_bearer)
}

fn pick_bearer(
    own: Result<Option<String>, String>,
    shared: impl FnOnce() -> Result<String, String>,
) -> Result<(String, bool), String> {
    match own {
        Ok(Some(bearer)) => Ok((bearer, true)),
        Ok(None) => shared().map(|b| (b, false)),
        Err(ended) => shared().map(|b| (b, false)).map_err(|_| {
            if ended == nyx_core::IMAGINE_SIGN_IN_AGAIN {
                SIGN_IN_ENDED.to_string()
            } else {
                ended
            }
        }),
    }
}

/// When xAI refuses Imagine's own sign-in, the Make runs once more with
/// chat's bearer, as the cabin fell back to Settings → Account and the key.
pub fn retry_refused(
    own: bool,
    first: Result<Made, String>,
    shared: impl FnOnce() -> Result<String, String>,
    make: impl FnOnce(&str) -> Result<Made, String>,
) -> Result<Made, String> {
    match first {
        Err(err) if own && err == NEED_SIGNIN => lend(shared).and_then(|bearer| make(&bearer)),
        done => done,
    }
}

/// Chat's bearer once xAI refused Imagine's own; with none to lend, says why.
fn lend(shared: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    shared().map_err(|_| OWN_REFUSED.to_string())
}

/// Chat's picture and video tools sign the way a Make here does:
/// Imagine's own sign-in, then chat's. Nothing is read until one runs, and
/// one refused by xAI is sent once more with chat's bearer.
pub struct ChatImagine;

impl nyx_agent::ImagineSource for ChatImagine {
    fn ready(&self) -> bool {
        ready()
    }

    fn bearer(&self) -> Result<(String, bool), String> {
        bearer()
    }

    fn shared(&self) -> Result<String, String> {
        lend(shared_bearer)
    }
}

/// Something can make a picture: a Grok / Imagine sign-in or key, or the
/// on-device picture model. Reads the keychain only; no refresh goes out.
pub fn ready() -> bool {
    crate::credential::test_responses_url().is_none()
        && (own::signed_in(&Keychain).is_some()
            || crate::oauth::signed_in(&crate::oauth::Keychain).is_some()
            || crate::credential::load_key().is_ok()
            || nyx_agent::route::local_image::can_draw_here())
}

/// Imagine's own sign-in in progress. The device code stays here.
static FLOW: SignIn = SignIn::new();

/// The page with Imagine's own account and whether a code can be shown here.
pub fn with_account(mut page: Page) -> Page {
    page.account = own::signed_in(&Keychain);
    page.can_sign_in = crate::capabilities::current().grok_sign_in;
    page
}

/// Imagine's sign-in, step one: the code and xAI's page to type it at.
pub fn start_sign_in() -> Result<Started, String> {
    own::start(&FLOW)
}

/// Step two, asked every few seconds by the page.
pub fn poll_sign_in() -> Result<Poll, String> {
    own::poll(&FLOW, &Keychain)
}

/// Signs out of Imagine only; chat's sign-in and the key stay.
pub fn sign_out() -> Result<(), String> {
    own::sign_out(&FLOW, &Keychain)
}

/// Holds the wall file between its read and its write in this process; the
/// cabin writes it whole through a rename, so a reload just before each write
/// keeps its rows.
static STORE: Mutex<()> = Mutex::new(());

fn read_wall(config_dir: &Path) -> Result<ImagineWall, String> {
    let path = wall_path(config_dir);
    match std::fs::metadata(&path) {
        Err(_) => return Ok(ImagineWall::default()),
        Ok(meta) if meta.len() > WALL_CAP => {
            return Err(format!("{WALL_FILE} is too big to read."));
        }
        Ok(_) => {}
    }
    let raw = std::fs::read_to_string(&path).map_err(|e| format!("{WALL_FILE}: {e}"))?;
    if raw.trim().is_empty() {
        return Ok(ImagineWall::default());
    }
    let mut wall: ImagineWall =
        serde_json::from_str(&raw).map_err(|e| format!("{WALL_FILE}: {e}"))?;
    nyx_core::wall_mark_legacy_saved(&mut wall.gifs);
    Ok(wall)
}

fn write_wall(config_dir: &Path, wall: &ImagineWall) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let raw = serde_json::to_string_pretty(wall).map_err(|e| e.to_string())?;
    let tmp = config_dir.join(format!("{WALL_FILE}.shell-{}.tmp", std::process::id()));
    std::fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, wall_path(config_dir)).map_err(|e| e.to_string())
}

/// The file name of `path` when it sits right inside one of the page's two
/// folders, the only places [`image`] reads from.
fn served_name(config_dir: &Path, path: &str) -> Option<String> {
    let path = Path::new(path.trim());
    let parent = path.parent()?;
    let name = path.file_name()?.to_str()?.to_string();
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let canon_path = path.canonicalize().ok()?;
    let inside = [wall_dir(config_dir), media_dir(config_dir)]
        .iter()
        .any(|dir| {
            same_dir(parent, dir)
                && dir
                    .canonicalize()
                    .ok()
                    .is_some_and(|canon_dir| canon_path.parent() == Some(canon_dir.as_path()))
        });
    inside.then_some(name)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn tiles(config_dir: &Path, wall: &ImagineWall) -> Vec<Tile> {
    let mut gifs: Vec<&WallGif> = wall.gifs.iter().collect();
    gifs.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then(b.id.cmp(&a.id)));
    gifs.into_iter()
        .filter_map(|g| {
            let name = served_name(config_dir, &g.path_a)?;
            Some(Tile {
                id: g.id.clone(),
                video: nyx_core::imagine_is_video_path(&name),
                name,
                title: g.title.clone(),
                prompt: g.prompt.clone(),
                created_ms: g.created_ms,
                tall: g.tall,
            })
        })
        .collect()
}

/// The gallery: the wall's rows whose files are still there.
pub fn load(config_dir: &Path, ready: bool) -> Result<Page, String> {
    let wall = read_wall(config_dir)?;
    Ok(Page {
        tiles: tiles(config_dir, &wall),
        ready,
        account: None,
        can_sign_in: false,
    })
}

fn friendly(err: &str) -> String {
    let err = err.trim();
    // Chat's both-ways setup line and on-device kit messages stay as written.
    if err == nyx_agent::route::local_image::NO_SOURCE
        || err == nyx_agent::route::local_image::NOT_SET_UP
        || err == nyx_agent::route::local_image::NEEDS_GUARD
        || err == nyx_agent::route::local_image::PAUSED
    {
        err.to_string()
    } else if err == nyx_core::XAI_NEED_SIGNIN
        || err.starts_with("HTTP 401")
        || err.starts_with("HTTP 403")
    {
        NEED_SIGNIN.into()
    } else if err == "cancelled" {
        STOPPED.into()
    } else {
        err.to_string()
    }
}

fn tool_args(req: &Request) -> Result<(&'static str, serde_json::Value), String> {
    let prompt = req.prompt.trim();
    if prompt.is_empty() {
        return Err("Say what to make first.".into());
    }
    let aspect = req.aspect.trim();
    if !ASPECTS.contains(&aspect) {
        return Err(format!("Pick an aspect: {}.", ASPECTS.join(", ")));
    }
    Ok(match req.kind {
        Kind::Video => (
            "video_generate",
            json!({"prompt": prompt, "aspect_ratio": aspect}),
        ),
        Kind::Image => {
            if !(1..=MAX_COUNT).contains(&req.count) {
                return Err(format!("Make 1 to {MAX_COUNT} at a time."));
            }
            (
                "image_generate",
                json!({"prompt": prompt, "n": req.count, "aspect_ratio": aspect}),
            )
        }
    })
}

/// Runs one Imagine request through the media tool and pins what it saved.
/// `stop` is the page's Stop; a video poll checks it as chat's does.
pub fn generate(
    config_dir: &Path,
    req: &Request,
    api: &dyn ImagineApi,
    stop: &dyn Fn() -> bool,
    now_ms: u64,
) -> Result<Made, String> {
    let (tool, args) = tool_args(req)?;
    let dir = media_dir(config_dir);
    let out = nyx_agent::run_media_tool(tool, &args, api, stop, &dir);
    if out.failed {
        return Err(friendly(&out.text));
    }
    let mut saved = Vec::new();
    let mut lost = 0;
    for line in out.text.lines() {
        if let Some(path) = line.strip_prefix("IMAGINE: ").map(str::trim) {
            if Path::new(path).starts_with(&dir) {
                saved.push(path.to_string());
            }
        } else if line.starts_with("(not saved: ") {
            lost += 1;
        }
    }
    if saved.is_empty() {
        return Err(if lost > 0 {
            "Imagine made it, but it could not be saved here.".into()
        } else {
            "Imagine sent nothing back.".into()
        });
    }
    pin(
        config_dir,
        &saved,
        req.prompt.trim(),
        req.aspect.trim(),
        now_ms,
    )?;
    let note = if lost > 0 {
        format!("{lost} of {} could not be saved.", saved.len() + lost)
    } else {
        String::new()
    };
    Ok(Made {
        page: load(config_dir, true)?,
        made: saved.len(),
        note,
    })
}

/// A Make from the page: Grok Imagine when signed in, else the on-device
/// picture model for stills when that kit is installed (same fallthrough as
/// chat). Videos still need a sign-in.
pub fn make(
    config_dir: &Path,
    req: &Request,
    stop: &dyn Fn() -> bool,
    now_ms: u64,
) -> Result<Made, String> {
    make_signed(config_dir, req, stop, now_ms, bearer())
}

/// [`make`] with the bearer already looked up, so a test never reads the
/// host's keychain.
fn make_signed(
    config_dir: &Path,
    req: &Request,
    stop: &dyn Fn() -> bool,
    now_ms: u64,
    signed: Result<(String, bool), String>,
) -> Result<Made, String> {
    let run = |bearer: &str| {
        let api = nyx_agent::imagine_client(bearer);
        generate(config_dir, req, api.as_ref(), stop, now_ms)
    };
    match signed {
        Ok((bearer, own)) => retry_refused(own, run(&bearer), shared_bearer, run),
        // Signed out: stills may draw here. `run_media_tool` falls through to
        // the picture model; with neither source it names both ways.
        Err(_) if req.kind == Kind::Image => run(""),
        Err(err) => Err(err),
    }
}

/// Imagine's signed-in client for one Creative Moments cloud picture.
#[cfg(desktop)]
pub(crate) fn creative_client() -> Result<Box<dyn ImagineApi>, String> {
    let (bearer, _) = bearer()?;
    Ok(nyx_agent::imagine_client(&bearer))
}

/// One cloud picture for Creative Moments, saved unchecked into a private
/// staging folder. It is sent once: a retry would spend more.
#[cfg(desktop)]
pub(crate) fn creative_cloud(
    api: &dyn ImagineApi,
    prompt: &str,
    stop: &dyn Fn() -> bool,
    staging: &Path,
) -> Result<PathBuf, String> {
    nyx_agent::creative_cloud_image(prompt, api, stop, staging)
}

/// Hard link where the disk allows (no second copy), else a copy.
fn wall_copy(from: &Path, to: &Path) -> bool {
    std::fs::hard_link(from, to).is_ok() || std::fs::copy(from, to).is_ok()
}

/// Adds one wall row per saved file, reloading the wall first, and drops the
/// oldest past the wall's size with their wall copies.
fn pin(
    config_dir: &Path,
    saved: &[String],
    prompt: &str,
    aspect: &str,
    now_ms: u64,
) -> Result<(), String> {
    let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut wall = read_wall(config_dir)?;
    let wdir = wall_dir(config_dir);
    std::fs::create_dir_all(&wdir).map_err(|e| e.to_string())?;
    let mut at = now_ms;
    for path in saved {
        if wall.gifs.iter().any(|g| g.path_a == *path) {
            continue;
        }
        // Ids are `gen-<ms>`: a batch, or a cabin pin in the same ms, steps on.
        while wall.gifs.iter().any(|g| g.id == format!("gen-{at:x}")) {
            at += 1;
        }
        let mut gif = nyx_core::wall_gif_from_generation(path, prompt, at, aspect);
        let ext = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png");
        let dest = wdir.join(format!("{}_a.{ext}", gif.id));
        if wall_copy(Path::new(path), &dest) {
            gif.path_a = dest.display().to_string();
            gif.path_b = gif.path_a.clone();
        }
        wall.gifs.push(gif);
        at += 1;
    }
    keep(config_dir, wall, now_ms)
}

/// Writes the wall with `last_ms` at `now_ms`, dropping the oldest past the
/// wall's size along with their wall copies. Called under [`STORE`].
fn keep(config_dir: &Path, mut wall: ImagineWall, now_ms: u64) -> Result<(), String> {
    let wdir = wall_dir(config_dir);
    let (kept, evicted) =
        nyx_core::wall_evict(std::mem::take(&mut wall.gifs), nyx_core::WALL_GIF_MAX);
    wall.gifs = kept;
    wall.last_ms = now_ms;
    write_wall(config_dir, &wall)?;
    for old in &evicted {
        drop_wall_copies(&wdir, old);
    }
    Ok(())
}

/// Deletes a row's files that sit in the wall folder. A file elsewhere (the
/// original in `media/` or a chat) is never touched.
fn drop_wall_copies(wdir: &Path, gif: &WallGif) {
    for file in [&gif.path_a, &gif.path_b] {
        let file = Path::new(file);
        if file.parent().is_some_and(|p| same_dir(p, wdir)) {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Library → Creations: takes one row off with its wall copy. The original
/// stays where it was made. Removing a row that is already gone is a no-op.
pub fn remove_creation(config_dir: &Path, id: &str) -> Result<Page, String> {
    {
        let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        let mut wall = read_wall(config_dir)?;
        if let Some(at) = wall.gifs.iter().position(|g| g.id == id) {
            let gone = wall.gifs.remove(at);
            write_wall(config_dir, &wall)?;
            drop_wall_copies(&wall_dir(config_dir), &gone);
        }
    }
    load(config_dir, ready())
}

/// The living wall's last paint (or Make) and the titles on it now.
pub fn wall_state(config_dir: &Path) -> Result<(u64, Vec<String>), String> {
    let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let wall = read_wall(config_dir)?;
    Ok((
        wall.last_ms,
        wall.gifs.into_iter().map(|g| g.title).collect(),
    ))
}

/// Pins a living wall cover, as [`pin`] pins a Make.
pub fn pin_cover(config_dir: &Path, gif: WallGif, now_ms: u64) -> Result<(), String> {
    let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut wall = read_wall(config_dir)?;
    wall.gifs.retain(|g| g.id != gif.id);
    wall.gifs.push(gif);
    keep(config_dir, wall, now_ms)
}

/// Moves the wall's last paint to `last_ms` and changes nothing else: a
/// failed cover tries again sooner than the full interval.
pub fn hold_wall(config_dir: &Path, last_ms: u64) -> Result<(), String> {
    let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut wall = read_wall(config_dir)?;
    wall.last_ms = last_ms;
    write_wall(config_dir, &wall)
}

/// Paints one living wall cover from a seed: two low-quality 1k stills, the
/// second a breath later, saved straight into the wall folder as
/// `{id}_a` and `{id}_b`. When the second call fails the cover keeps one
/// frame. Nothing is pinned here.
pub fn paint_cover(
    config_dir: &Path,
    api: &dyn ImagineApi,
    stop: &dyn Fn() -> bool,
    seed: &WallSeed,
    id: &str,
    now_ms: u64,
) -> Result<WallGif, String> {
    let wdir = wall_dir(config_dir);
    let aspect = if seed.tall { "2:3" } else { "16:9" };
    let frame = |prompt: &str, which: &str| -> Result<String, String> {
        let args = json!({
            "prompt": prompt,
            "n": 1,
            "aspect_ratio": aspect,
            "resolution": "1k",
            "quality": "low",
        });
        let out = nyx_agent::run_media_tool("image_generate", &args, api, stop, &wdir);
        if out.failed {
            return Err(friendly(&out.text));
        }
        let saved = out
            .text
            .lines()
            .filter_map(|line| line.strip_prefix("IMAGINE: ").map(str::trim))
            .find(|path| Path::new(path).starts_with(&wdir))
            .ok_or("Imagine sent nothing back.")?;
        let ext = Path::new(saved)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png");
        let dest = wdir.join(format!("{id}_{which}.{ext}"));
        std::fs::rename(saved, &dest).map_err(|e| e.to_string())?;
        Ok(dest.display().to_string())
    };
    let path_a = frame(seed.prompt, "a")?;
    let path_b = match frame(seed.prompt_b, "b") {
        Ok(path) => path,
        // Stop between the stills is a stop, not a one-frame cover.
        Err(_) if stop() => {
            let _ = std::fs::remove_file(&path_a);
            return Err(STOPPED.into());
        }
        Err(_) => path_a.clone(),
    };
    Ok(WallGif {
        id: id.to_string(),
        title: seed.title.to_string(),
        prompt: seed.prompt.to_string(),
        created_ms: now_ms,
        path_a,
        path_b,
        tall: seed.tall,
        saved: false,
    })
}

fn mime(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

/// Longest edge of a Library Creations / Artifacts thumbnail, in pixels.
pub const THUMB_MAX_PX: u32 = 256;
const THUMB_JPEG_QUALITY: u8 = 82;
const THUMB_DECODE_MAX_PX: u32 = 16_384;
const THUMB_DECODE_MAX_ALLOC: u64 = 256 * 1024 * 1024;
const THUMB_PASSTHROUGH_BYTES: u64 = 128 * 1024;

static THUMB_DECODE: Mutex<()> = Mutex::new(());
static THUMB_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn thumbs_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("thumbs")
}

fn resolve_image_file(
    config_dir: &Path,
    name: &str,
    only_pictures: bool,
) -> Result<(PathBuf, &'static str), String> {
    const NOT_OURS: &str = "Not an Imagine file.";
    let bare = !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':', '\0'])
        && !name.contains("..");
    if !bare {
        return Err(NOT_OURS.into());
    }
    let mime = if only_pictures {
        picture_mime(name)
    } else {
        mime(name)
    }
    .ok_or(NOT_OURS)?;
    let path = [wall_dir(config_dir), media_dir(config_dir)]
        .into_iter()
        .find_map(|dir| {
            let candidate = dir.join(name);
            let meta = std::fs::symlink_metadata(&candidate).ok()?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return None;
            }
            let canon_dir = dir.canonicalize().ok()?;
            let canon_file = candidate.canonicalize().ok()?;
            (canon_file.parent() == Some(canon_dir.as_path())).then_some(canon_file)
        })
        .ok_or_else(|| "That file is gone.".to_string())?;
    Ok((path, mime))
}

/// A gallery file as a data URL, by its bare name. A name with a path in it
/// is refused before anything is read.
pub fn image(config_dir: &Path, name: &str) -> Result<String, String> {
    let (path, mime) = resolve_image_file(config_dir, name, false)?;
    data_url(&path, mime)
}

/// A cached ~256 px thumbnail of a gallery picture as a data URL, by its bare name.
pub fn image_thumb(config_dir: &Path, name: &str) -> Result<String, String> {
    let (path, mime) = resolve_image_file(config_dir, name, true)?;
    thumb_data_url(config_dir, &path, mime)
}

fn encode_data_url(mime: &str, bytes: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// `path` as a data URL, up to the media file cap.
fn data_url(path: &Path, mime: &str) -> Result<String, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|_| "That file is gone.".to_string())?;
    let mut bytes = Vec::new();
    file.take(nyx_core::MEDIA_FILE_CAP.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "That file is gone.".to_string())?;
    if bytes.len() as u64 > nyx_core::MEDIA_FILE_CAP {
        return Err("That file is too big to show.".into());
    }
    Ok(encode_data_url(mime, &bytes))
}

fn thumb_cache_key(rel: &str, len: u64, mtime_nanos: u128) -> String {
    let mut h: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    let prime: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u128::from(b);
            h = h.wrapping_mul(prime);
        }
        h ^= 0xff;
        h = h.wrapping_mul(prime);
    };
    mix(rel.as_bytes());
    mix(&len.to_le_bytes());
    mix(&mtime_nanos.to_le_bytes());
    format!("{h:032x}")
}

fn write_thumb_cache(path: &Path, bytes: &[u8]) {
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let seq = THUMB_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(
        "{}.{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("thumb"),
        std::process::id(),
        seq
    ));
    if std::fs::write(&tmp, bytes).is_err() || std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Returns a cached ~256 px thumbnail data URL for `file`, generating and
/// storing it under `thumbs/` on cache miss.
fn thumb_data_url(config_dir: &Path, file: &Path, mime: &str) -> Result<String, String> {
    use image::{ImageDecoder as _, ImageEncoder as _};

    let (ext, out_mime) = match mime {
        "image/jpeg" => ("jpg", "image/jpeg"),
        "image/png" => ("png", "image/png"),
        // WebP/GIF decoders are not enabled in this build; return original bounded by MEDIA_FILE_CAP.
        _ => return data_url(file, mime),
    };
    let meta = std::fs::metadata(file).map_err(|e| e.to_string())?;
    let len = meta.len();
    if len > nyx_core::MEDIA_FILE_CAP {
        return Err("That file is too big to show.".into());
    }
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0u128, |d| d.as_nanos());
    let rel_key = match (config_dir.canonicalize(), file.canonicalize()) {
        (Ok(croot), Ok(cfile)) => cfile
            .strip_prefix(&croot)
            .unwrap_or(&cfile)
            .to_string_lossy()
            .into_owned(),
        _ => file
            .strip_prefix(config_dir)
            .unwrap_or(file)
            .to_string_lossy()
            .into_owned(),
    };
    let key = thumb_cache_key(&rel_key, len, mtime_nanos);
    let cached = thumbs_dir(config_dir).join(format!("{key}.{ext}"));
    if let Ok(bytes) = std::fs::read(&cached) {
        if !bytes.is_empty() {
            return Ok(encode_data_url(out_mime, &bytes));
        }
    }

    let opened = std::fs::File::open(file).map_err(|_| "That picture is gone.".to_string())?;
    let mut reader = image::ImageReader::new(std::io::BufReader::new(opened))
        .with_guessed_format()
        .map_err(|_| "That picture couldn't be read.".to_string())?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    ) {
        if len <= THUMB_PASSTHROUGH_BYTES {
            return data_url(file, mime);
        }
        return Err("That picture couldn't be read.".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(THUMB_DECODE_MAX_PX);
    limits.max_image_height = Some(THUMB_DECODE_MAX_PX);
    limits.max_alloc = Some(THUMB_DECODE_MAX_ALLOC);
    reader.limits(limits);

    let _one = THUMB_DECODE.lock().unwrap_or_else(|e| e.into_inner());
    let mut decoder = match reader.into_decoder() {
        Ok(d) => d,
        Err(_) if len <= THUMB_PASSTHROUGH_BYTES => {
            drop(_one);
            return data_url(file, mime);
        }
        Err(_) => return Err("That picture couldn't be read.".into()),
    };
    if decoder.total_bytes() > THUMB_DECODE_MAX_ALLOC {
        return Err("That picture is too big to thumbnail.".into());
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let icc = decoder.icc_profile().ok().flatten();
    let img = match image::DynamicImage::from_decoder(decoder) {
        Ok(img) => img,
        Err(_) if len <= THUMB_PASSTHROUGH_BYTES => {
            drop(_one);
            return data_url(file, mime);
        }
        Err(_) => return Err("That picture couldn't be read.".into()),
    };

    if img.width().max(img.height()) <= THUMB_MAX_PX
        && orientation == image::metadata::Orientation::NoTransforms
        && len <= THUMB_PASSTHROUGH_BYTES
    {
        drop(img);
        drop(_one);
        let bytes = std::fs::read(file).map_err(|_| "That picture is gone.".to_string())?;
        write_thumb_cache(&cached, &bytes);
        return Ok(encode_data_url(out_mime, &bytes));
    }

    let mut thumb = if img.width().max(img.height()) > THUMB_MAX_PX {
        img.thumbnail(THUMB_MAX_PX, THUMB_MAX_PX)
    } else {
        img
    };
    drop(_one);
    if orientation != image::metadata::Orientation::NoTransforms {
        thumb.apply_orientation(orientation);
    }

    let mut out = Vec::new();
    let written = if out_mime == "image/jpeg" {
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, THUMB_JPEG_QUALITY);
        if let Some(icc) = icc {
            let _ = encoder.set_icc_profile(icc);
        }
        thumb.to_rgb8().write_with_encoder(encoder)
    } else {
        let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
        if let Some(icc) = icc {
            let _ = encoder.set_icc_profile(icc);
        }
        thumb.write_with_encoder(encoder)
    };
    written.map_err(|e| format!("Could not encode thumbnail: {e}"))?;
    write_thumb_cache(&cached, &out);
    Ok(encode_data_url(out_mime, &out))
}

/// The image type of a file name, or `None` for a video or anything else.
pub fn picture_mime(name: &str) -> Option<&'static str> {
    mime(name).filter(|m| m.starts_with("image/"))
}

/// The video type of a file name, or `None` for an image or anything else.
pub fn video_mime(name: &str) -> Option<&'static str> {
    mime(name).filter(|m| m.starts_with("video/"))
}

/// Canonicalizes `path` and ensures it sits inside one of this app's media
/// folders (`media/`, `imagine/`, `imagine-wall/`, or `sessions/<id>/media/`).
/// Returns `(canonical_path, mime, owning_chat_id)`.
fn resolve_app_media(
    config_dir: &Path,
    path: &str,
    not_ours: &str,
    gone: &str,
) -> Result<(PathBuf, &'static str, Option<String>), String> {
    let mime = mime(path).ok_or_else(|| not_ours.to_string())?;
    let file = std::fs::canonicalize(path).map_err(|_| gone.to_string())?;
    let root = std::fs::canonicalize(config_dir).map_err(|_| not_ours.to_string())?;
    let rel = file.strip_prefix(&root).map_err(|_| not_ours.to_string())?;
    let parts: Vec<_> = rel.components().map(|c| c.as_os_str()).collect();
    let chat = match parts.as_slice() {
        [dir, _] if *dir == "media" || *dir == "imagine" || *dir == "imagine-wall" => None,
        [sessions, id, media, _] if *sessions == "sessions" && *media == "media" => {
            Some(id.to_str().ok_or_else(|| not_ours.to_string())?.to_string())
        }
        _ => return Err(not_ours.to_string()),
    };
    if !file.is_file() {
        return Err(not_ours.to_string());
    }
    Ok((file, mime, chat))
}

/// A picture or video a chat's tool made, as a data URL. Only files inside
/// this app's media folders are read, after links are followed.
pub fn chat_media(
    config_dir: &Path,
    path: &str,
    may_read: &dyn Fn(Option<&str>) -> bool,
) -> Result<String, String> {
    const NOT_OURS: &str = "Not media this app made.";
    let (file, mime, chat) = resolve_app_media(config_dir, path, NOT_OURS, "That media is gone.")?;
    if !may_read(chat.as_deref()) {
        return Err(NOT_OURS.into());
    }
    data_url(&file, mime)
}

/// Saves a chat-generated image or video into the Library Creations wall
/// (`imagine-wall.json` + `imagine-wall/`). Returns the saved [`Tile`].
pub fn save_to_library(
    config_dir: &Path,
    path: &str,
    prompt: &str,
    now_ms: u64,
) -> Result<Tile, String> {
    save_to_library_with(config_dir, path, prompt, now_ms, &|_| true)
}

/// [`save_to_library`] with a chat-ownership check for remote browser callers.
pub fn save_to_library_with(
    config_dir: &Path,
    path: &str,
    prompt: &str,
    now_ms: u64,
    may_read: &dyn Fn(Option<&str>) -> bool,
) -> Result<Tile, String> {
    const NOT_OURS: &str = "Not media this app made.";
    let (file, _, chat) = resolve_app_media(config_dir, path, NOT_OURS, "That media is gone.")?;
    if !may_read(chat.as_deref()) {
        return Err(NOT_OURS.into());
    }
    let saved_path = file.display().to_string();
    let label = prompt.trim();
    let label = if label.is_empty() {
        "Chat creation"
    } else {
        label
    };
    pin(config_dir, &[saved_path], label, "1:1", now_ms)?;
    let page = load(config_dir, ready())?;
    page.tiles
        .into_iter()
        .next()
        .ok_or_else(|| "Could not save to Library.".to_string())
}

fn resolve_chat_picture(
    config_dir: &Path,
    path: &str,
    may_read: &dyn Fn(Option<&str>) -> bool,
) -> Result<(PathBuf, &'static str), String> {
    const NOT_OURS: &str = "Not a picture this app made.";
    let mime = picture_mime(path).ok_or(NOT_OURS)?;
    let file = std::fs::canonicalize(path).map_err(|_| "That picture is gone.".to_string())?;
    let root = std::fs::canonicalize(config_dir).map_err(|_| NOT_OURS.to_string())?;
    let rel = file.strip_prefix(&root).map_err(|_| NOT_OURS.to_string())?;
    let parts: Vec<_> = rel.components().map(|c| c.as_os_str()).collect();
    let chat = match parts.as_slice() {
        [media, _] if *media == "media" => None,
        [sessions, id, media, _] if *sessions == "sessions" && *media == "media" => {
            Some(id.to_str().ok_or(NOT_OURS)?)
        }
        _ => return Err(NOT_OURS.into()),
    };
    if !may_read(chat) || !file.is_file() {
        return Err(NOT_OURS.into());
    }
    Ok((file, mime))
}

/// A picture a chat's tool made, as a data URL. Only a picture file inside
/// `{config}/media/` or a chat's `{config}/sessions/<id>/media/` is read,
/// after links are followed, so a tool result can't point the chat at
/// another file on this computer. `may_read` gets the chat id of a
/// `sessions/<id>/media/` file, or `None` for `media/`, and can refuse it.
pub fn chat_picture(
    config_dir: &Path,
    path: &str,
    may_read: &dyn Fn(Option<&str>) -> bool,
) -> Result<String, String> {
    let (file, mime) = resolve_chat_picture(config_dir, path, may_read)?;
    data_url(&file, mime)
}

/// A cached ~256 px thumbnail of a picture a chat's tool made, as a data URL.
/// Enforces the exact same folder and chat-ownership checks as [`chat_picture`].
pub fn chat_picture_thumb(
    config_dir: &Path,
    path: &str,
    may_read: &dyn Fn(Option<&str>) -> bool,
) -> Result<String, String> {
    let (file, mime) = resolve_chat_picture(config_dir, path, may_read)?;
    thumb_data_url(config_dir, &file, mime)
}

/// The run in flight, so Stop reaches it. One at a time.
static RUN: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

pub struct Running(Arc<AtomicBool>);

impl Running {
    pub fn stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
        if run.as_ref().is_some_and(|flag| Arc::ptr_eq(flag, &self.0)) {
            *run = None;
        }
    }
}

pub fn start() -> Result<Running, String> {
    let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    if run.is_some() {
        return Err(BUSY.into());
    }
    let flag = Arc::new(AtomicBool::new(false));
    *run = Some(Arc::clone(&flag));
    Ok(Running(flag))
}

/// Stop: the run in flight ends at its next check. `false` when none runs.
pub fn cancel() -> bool {
    match RUN.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(flag) => {
            flag.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::sync::atomic::AtomicUsize;

    const NOW: u64 = 1_800_000_000_000;

    struct Dirs {
        config: PathBuf,
        _guard: nyx_agent::perm::ConfigGuard,
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.config);
        }
    }

    fn dirs(name: &str) -> Dirs {
        let config = std::env::temp_dir().join(format!(
            "grokhub-shell-imagine-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&config);
        std::fs::create_dir_all(&config).expect("cfg");
        let guard = nyx_agent::perm::ConfigGuard::set(&config);
        Dirs {
            config,
            _guard: guard,
        }
    }

    fn png() -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(64, 7);
        bytes
    }

    /// Imagine with no network: `n` results per image call, a video that is
    /// done at once unless `pending`, and an optional error for every post.
    #[derive(Default)]
    struct FakeImagine {
        posts: Mutex<Vec<(String, Value)>>,
        downloads: AtomicUsize,
        pending: bool,
        fail: Option<&'static str>,
    }

    impl ImagineApi for FakeImagine {
        fn post_json(&self, path: &str, body: &Value) -> Result<Value, String> {
            self.posts
                .lock()
                .unwrap()
                .push((path.to_string(), body.clone()));
            if let Some(err) = self.fail {
                return Err(err.into());
            }
            if path.starts_with("videos/") {
                return Ok(json!({"request_id": "req-1"}));
            }
            let n = body["n"].as_u64().unwrap_or(1);
            let data: Vec<Value> = (0..n)
                .map(|i| json!({"url": format!("https://imgen.x.ai/r{i}.png")}))
                .collect();
            Ok(json!({ "data": data }))
        }

        fn get_json(&self, _path: &str) -> Result<Value, String> {
            if self.pending {
                Ok(json!({"status": "pending"}))
            } else {
                Ok(json!({"status": "done", "video": {"url": "https://vidgen.x.ai/v.mp4"}}))
            }
        }

        fn download(&self, url: &str) -> Result<Vec<u8>, String> {
            self.downloads.fetch_add(1, Ordering::Relaxed);
            if url.ends_with(".mp4") {
                let mut bytes = b"\0\0\0\x18ftypmp42".to_vec();
                bytes.resize(64, 0);
                return Ok(bytes);
            }
            Ok(png())
        }
    }

    fn req(prompt: &str, count: u32, kind: Kind) -> Request {
        Request {
            prompt: prompt.into(),
            aspect: "1:1".into(),
            count,
            kind,
        }
    }

    fn files(dir: &Path) -> usize {
        std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
    }

    #[test]
    fn a_prompt_saves_n_files_and_n_wall_rows() {
        let d = dirs("make");
        let api = FakeImagine::default();
        let made = generate(
            &d.config,
            &req("a snowy cabin", 3, Kind::Image),
            &api,
            &|| false,
            NOW,
        )
        .expect("made");
        assert_eq!(made.made, 3);
        assert_eq!(made.note, "");
        assert!(made.page.ready);
        assert_eq!(files(&media_dir(&d.config)), 3);
        assert_eq!(files(&wall_dir(&d.config)), 3);

        let posts = api.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0, "images/generations");
        assert_eq!(posts[0].1["n"], 3);
        assert_eq!(posts[0].1["prompt"], "a snowy cabin");
        assert_eq!(posts[0].1["aspect_ratio"], "1:1");
        assert_eq!(api.downloads.load(Ordering::Relaxed), 3);

        let wall = read_wall(&d.config).expect("wall");
        assert_eq!(wall.gifs.len(), 3);
        assert_eq!(wall.last_ms, NOW);
        let ids: Vec<&str> = wall.gifs.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(
            ids,
            ["gen-1a3185c5000", "gen-1a3185c5001", "gen-1a3185c5002"]
        );
        assert!(wall.gifs.iter().all(|g| g.title == "a snowy cabin"
            && g.prompt == "a snowy cabin"
            && !g.tall
            && g.path_a == g.path_b));

        let names: Vec<&str> = made.page.tiles.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "gen-1a3185c5002_a.png",
                "gen-1a3185c5001_a.png",
                "gen-1a3185c5000_a.png"
            ]
        );
        assert!(made.page.tiles.iter().all(|t| !t.video));
        let url = image(&d.config, "gen-1a3185c5000_a.png").expect("image");
        assert!(
            url.starts_with("data:image/png;base64,iVBORw0KGgo"),
            "{url}"
        );
    }

    #[test]
    fn a_video_is_one_mp4_tile() {
        let d = dirs("video");
        let api = FakeImagine::default();
        let mut ask = req("waves at night", 4, Kind::Video);
        ask.aspect = "9:16".into();
        let made = generate(&d.config, &ask, &api, &|| false, NOW).expect("made");
        assert_eq!(made.made, 1);
        assert_eq!(api.posts.lock().unwrap()[0].0, "videos/generations");
        let tile = &made.page.tiles[0];
        assert_eq!(tile.name, "gen-1a3185c5000_a.mp4");
        assert!(tile.video);
        assert!(tile.tall);
        assert!(image(&d.config, &tile.name)
            .unwrap()
            .starts_with("data:video/mp4;base64,"));
    }

    #[test]
    fn a_cabin_written_wall_loads() {
        let d = dirs("cabin");
        let wdir = wall_dir(&d.config);
        std::fs::create_dir_all(&wdir).unwrap();
        std::fs::write(wdir.join("gen-9_a.png"), png()).unwrap();
        let a = wdir.join("gen-9_a.png").display().to_string();
        let raw = json!({
            "lastMs": 9,
            "gifs": [
                {"id": "gen-9", "title": "ember night", "prompt": "embers in a stove",
                 "createdMs": 9, "pathA": a, "pathB": a, "tall": true},
                {"id": "gen-8", "title": "elsewhere", "prompt": "x", "createdMs": 8,
                 "pathA": "/home/user/Pictures/x.png", "pathB": "/home/user/Pictures/x.png",
                 "tall": false}
            ]
        });
        std::fs::write(d.config.join(WALL_FILE), raw.to_string()).unwrap();
        let page = load(&d.config, false).expect("page");
        assert_eq!(
            page,
            Page {
                tiles: vec![Tile {
                    id: "gen-9".into(),
                    name: "gen-9_a.png".into(),
                    title: "ember night".into(),
                    prompt: "embers in a stove".into(),
                    created_ms: 9,
                    video: false,
                    tall: true,
                }],
                ready: false,
                account: None,
                can_sign_in: false,
            }
        );

        // A new pin keeps the cabin's rows.
        let api = FakeImagine::default();
        generate(
            &d.config,
            &req("frost", 1, Kind::Image),
            &api,
            &|| false,
            NOW,
        )
        .unwrap();
        let ids: Vec<String> = read_wall(&d.config)
            .unwrap()
            .gifs
            .into_iter()
            .map(|g| g.id)
            .collect();
        assert_eq!(ids, ["gen-8", "gen-9", "gen-1a3185c5000"]);
    }

    #[test]
    fn a_wall_cover_is_two_low_1k_stills_in_the_wall_folder() {
        let d = dirs("cover");
        let api = FakeImagine::default();
        let tall = nyx_core::WALL_SEEDS.iter().find(|s| s.tall).unwrap();
        let gif = paint_cover(&d.config, &api, &|| false, tall, "abc", NOW).unwrap();
        let posts = api.posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        for ((path, body), prompt) in posts.iter().zip([tall.prompt, tall.prompt_b]) {
            assert_eq!(path, "images/generations");
            assert_eq!(body["prompt"], json!(prompt));
            assert_eq!(body["n"], json!(1));
            assert_eq!(body["resolution"], json!("1k"));
            assert_eq!(body["quality"], json!("low"));
            assert_eq!(body["aspect_ratio"], json!("2:3"));
        }
        let wdir = wall_dir(&d.config);
        assert_eq!(gif.path_a, wdir.join("abc_a.png").display().to_string());
        assert_eq!(gif.path_b, wdir.join("abc_b.png").display().to_string());
        assert_eq!(files(&wdir), 2);
        assert_eq!(
            (
                gif.id.as_str(),
                gif.title.as_str(),
                gif.prompt.as_str(),
                gif.created_ms,
                gif.tall
            ),
            ("abc", tall.title, tall.prompt, NOW, true)
        );
        drop(posts);

        let wide = nyx_core::WALL_SEEDS.iter().find(|s| !s.tall).unwrap();
        let api = FakeImagine::default();
        paint_cover(&d.config, &api, &|| false, wide, "def", NOW).unwrap();
        assert_eq!(
            api.posts.lock().unwrap()[0].1["aspect_ratio"],
            json!("16:9")
        );
    }

    /// The second still fails after the first lands.
    struct SecondFails(FakeImagine);

    impl ImagineApi for SecondFails {
        fn post_json(&self, path: &str, body: &Value) -> Result<Value, String> {
            if !self.0.posts.lock().unwrap().is_empty() {
                return Err("HTTP 500".into());
            }
            self.0.post_json(path, body)
        }
        fn get_json(&self, path: &str) -> Result<Value, String> {
            self.0.get_json(path)
        }
        fn download(&self, url: &str) -> Result<Vec<u8>, String> {
            self.0.download(url)
        }
    }

    #[test]
    fn a_cover_keeps_one_frame_when_the_second_fails_and_none_when_the_first_does() {
        let d = dirs("cover-half");
        let seed = &nyx_core::WALL_SEEDS[0];
        let gif = paint_cover(
            &d.config,
            &SecondFails(FakeImagine::default()),
            &|| false,
            seed,
            "abc",
            NOW,
        )
        .unwrap();
        assert_eq!(gif.path_b, gif.path_a);
        assert_eq!(files(&wall_dir(&d.config)), 1);

        let api = FakeImagine {
            fail: Some("HTTP 500"),
            ..Default::default()
        };
        assert!(paint_cover(&d.config, &api, &|| false, seed, "def", NOW).is_err());
        assert_eq!(api.posts.lock().unwrap().len(), 1);
        assert_eq!(files(&wall_dir(&d.config)), 1);
        // Pinning and the wall file are the look's job, not the paint's.
        assert!(!d.config.join(WALL_FILE).exists());
    }

    #[test]
    fn stop_after_the_first_still_paints_no_cover_and_keeps_no_frame() {
        let d = dirs("cover-stopped");
        let seed = &nyx_core::WALL_SEEDS[0];
        let api = FakeImagine::default();
        // Stop lands once the first still has gone out.
        let stop = || !api.posts.lock().unwrap().is_empty();
        let err = paint_cover(&d.config, &api, &stop, seed, "abc", NOW).unwrap_err();
        assert_eq!(err, "Stopped.");
        assert_eq!(api.posts.lock().unwrap().len(), 1);
        assert_eq!(files(&wall_dir(&d.config)), 0);
    }

    fn wall_cover(wdir: &Path, i: u64) -> WallGif {
        let file = wdir.join(format!("c{i}_a.png"));
        std::fs::write(&file, png()).unwrap();
        let path = file.display().to_string();
        let seed = &nyx_core::WALL_SEEDS[i as usize % nyx_core::WALL_SEEDS.len()];
        WallGif {
            id: format!("c{i}"),
            title: seed.title.into(),
            prompt: seed.prompt.into(),
            created_ms: i + 1,
            path_a: path.clone(),
            path_b: path,
            tall: false,
            saved: false,
        }
    }

    #[test]
    fn a_saved_creation_outlives_the_cover_rotation_until_removed() {
        let d = dirs("evict");
        let wdir = wall_dir(&d.config);
        std::fs::create_dir_all(&wdir).unwrap();
        let mut wall = ImagineWall::default();
        for i in 0..nyx_core::WALL_GIF_MAX as u64 {
            wall.gifs.push(wall_cover(&wdir, i));
        }
        write_wall(&d.config, &wall).unwrap();

        // A Make on a full wall pushes no cover out.
        let api = FakeImagine::default();
        generate(&d.config, &req("new", 1, Kind::Image), &api, &|| false, NOW).unwrap();
        let wall = read_wall(&d.config).unwrap();
        assert_eq!(wall.gifs.len(), 21);
        let mine = wall.gifs.iter().find(|g| g.saved).unwrap().clone();
        assert_eq!(mine.title, "new");
        assert!(wdir.join("c0_a.png").exists());

        // Five more covers: the five oldest covers leave, the Make stays.
        for i in 0..5u64 {
            let mut gif = wall_cover(&wdir, 100 + i);
            gif.created_ms = NOW + 1 + i;
            pin_cover(&d.config, gif, NOW + 1 + i).unwrap();
        }
        let wall = read_wall(&d.config).unwrap();
        assert_eq!(wall.gifs.len(), 21);
        assert_eq!(wall.gifs.iter().filter(|g| !g.saved).count(), 20);
        assert!(wall.gifs.iter().any(|g| g.id == mine.id));
        assert!(Path::new(&mine.path_a).exists());
        assert!(!wdir.join("c4_a.png").exists());
        assert!(wdir.join("c5_a.png").exists());
        let page = load(&d.config, true).unwrap();
        assert!(page.tiles.iter().any(|t| t.id == mine.id));

        // The user can still take it off: its wall copy goes, the original stays.
        let page = remove_creation(&d.config, &mine.id).unwrap();
        assert!(page.tiles.iter().all(|t| t.id != mine.id));
        assert_eq!(page.tiles.len(), 20);
        assert!(!Path::new(&mine.path_a).exists());
        assert_eq!(files(&media_dir(&d.config)), 1);
        // Again: nothing left to take, nothing breaks.
        assert_eq!(
            remove_creation(&d.config, &mine.id).unwrap().tiles.len(),
            20
        );
    }

    #[test]
    fn offline_only_refuses_before_anything_is_sent() {
        let d = dirs("offline");
        let _on = nyx_core::offline::force_for_thread(true);
        let api = FakeImagine::default();
        let err = generate(
            &d.config,
            &req("a cabin", 1, Kind::Image),
            &api,
            &|| false,
            NOW,
        )
        .unwrap_err();
        assert_eq!(err, *nyx_core::offline::OFFLINE_MSG);
        assert!(api.posts.lock().unwrap().is_empty());
        assert_eq!(files(&media_dir(&d.config)), 0);
        assert!(!d.config.join(WALL_FILE).exists());
    }

    #[test]
    fn a_missing_or_refused_key_asks_to_sign_in() {
        let d = dirs("signin");
        let blocked = nyx_agent::imagine_client("  ");
        let err = generate(
            &d.config,
            &req("a cabin", 1, Kind::Image),
            blocked.as_ref(),
            &|| false,
            NOW,
        )
        .unwrap_err();
        // Signed out and no picture model: name both ways to set one up.
        assert_eq!(err, nyx_agent::route::local_image::NO_SOURCE);
        let refused = FakeImagine {
            fail: Some("HTTP 403 {\"error\":\"scope\"}"),
            ..Default::default()
        };
        let err = generate(
            &d.config,
            &req("a cabin", 1, Kind::Image),
            &refused,
            &|| false,
            NOW,
        )
        .unwrap_err();
        assert_eq!(err, "Sign in to Imagine first.");
        let moderated = FakeImagine {
            fail: Some("image blocked by moderation"),
            ..Default::default()
        };
        let err = generate(
            &d.config,
            &req("x", 1, Kind::Image),
            &moderated,
            &|| false,
            NOW,
        )
        .unwrap_err();
        assert_eq!(err, "image blocked by moderation");
    }

    #[test]
    fn make_without_a_bearer_names_both_ways_when_nothing_can_draw() {
        let d = dirs("make-none");
        let signed_out = || Err(NEED_SIGNIN.to_string());
        let still = req("a cabin", 1, Kind::Image);
        let err = make_signed(&d.config, &still, &|| false, NOW, signed_out()).unwrap_err();
        assert_eq!(err, nyx_agent::route::local_image::NO_SOURCE);
        let video = req("a cabin", 1, Kind::Video);
        let err = make_signed(&d.config, &video, &|| false, NOW, signed_out()).unwrap_err();
        assert_eq!(err, NEED_SIGNIN);
    }

    fn made(n: usize) -> Made {
        Made {
            page: Page {
                tiles: Vec::new(),
                ready: true,
                account: None,
                can_sign_in: false,
            },
            made: n,
            note: String::new(),
        }
    }

    #[test]
    fn imagine_own_sign_in_signs_first_then_chat_as_the_cabin_did() {
        let never = || -> Result<String, String> { panic!("chat's bearer is not asked") };
        assert_eq!(
            pick_bearer(Ok(Some("own".into())), never),
            Ok(("own".to_string(), true))
        );
        assert_eq!(
            pick_bearer(Ok(None), || Ok("chat".into())),
            Ok(("chat".to_string(), false))
        );
        assert_eq!(
            pick_bearer(Err(nyx_core::IMAGINE_SIGN_IN_AGAIN.into()), || Ok(
                "key".into()
            )),
            Ok(("key".to_string(), false))
        );
        assert_eq!(
            pick_bearer(Err(nyx_core::IMAGINE_SIGN_IN_AGAIN.into()), || Err(
                NEED_SIGNIN.into()
            )),
            Err("Your Imagine sign-in ended. Sign out, then sign in again.".to_string())
        );
        assert_eq!(
            pick_bearer(Ok(None), || Err(NEED_SIGNIN.into())),
            Err("Sign in to Imagine first.".to_string())
        );
    }

    #[test]
    fn a_refused_own_sign_in_tries_chat_once_and_says_why_when_there_is_none() {
        let again = retry_refused(
            true,
            Err(NEED_SIGNIN.into()),
            || Ok("chat".into()),
            |b| {
                assert_eq!(b, "chat");
                Ok(made(2))
            },
        );
        assert_eq!(again.map(|m| m.made), Ok(2));
        let none = retry_refused(
            true,
            Err(NEED_SIGNIN.into()),
            || Err(NEED_SIGNIN.into()),
            |_| panic!("no second call without a bearer"),
        );
        assert_eq!(
            none.map(|m| m.made),
            Err("xAI didn't let this Grok sign-in use Imagine. Add an xAI API key in Settings → Account.".to_string())
        );
        // Chat's own refusal, or any other error, is not retried.
        let chat = retry_refused(
            false,
            Err(NEED_SIGNIN.into()),
            || panic!("not asked"),
            |_| panic!("not made"),
        );
        assert_eq!(chat.map(|m| m.made), Err(NEED_SIGNIN.to_string()));
        let other = retry_refused(
            true,
            Err("image blocked by moderation".into()),
            || panic!("not asked"),
            |_| panic!("not made"),
        );
        assert_eq!(
            other.map(|m| m.made),
            Err("image blocked by moderation".to_string())
        );
    }

    #[test]
    fn bad_asks_are_refused_before_the_call() {
        let d = dirs("bad");
        let api = FakeImagine::default();
        let mut ask = req("  ", 1, Kind::Image);
        assert_eq!(
            generate(&d.config, &ask, &api, &|| false, NOW).unwrap_err(),
            "Say what to make first."
        );
        ask.prompt = "a cabin".into();
        ask.count = 5;
        assert_eq!(
            generate(&d.config, &ask, &api, &|| false, NOW).unwrap_err(),
            "Make 1 to 4 at a time."
        );
        ask.count = 1;
        ask.aspect = "7:3".into();
        assert_eq!(
            generate(&d.config, &ask, &api, &|| false, NOW).unwrap_err(),
            "Pick an aspect: 1:1, 2:3, 3:2, 9:16, 16:9."
        );
        assert!(api.posts.lock().unwrap().is_empty());
    }

    #[test]
    fn stop_ends_a_video_poll() {
        let d = dirs("stop");
        let api = FakeImagine {
            pending: true,
            ..Default::default()
        };
        let stop_at = std::time::Instant::now() + std::time::Duration::from_millis(300);
        let err = generate(
            &d.config,
            &req("waves", 1, Kind::Video),
            &api,
            &|| std::time::Instant::now() >= stop_at,
            NOW,
        )
        .unwrap_err();
        assert_eq!(err, "Stopped.");
        assert!(!d.config.join(WALL_FILE).exists());
    }

    #[test]
    fn one_run_at_a_time_and_cancel_reaches_it() {
        assert!(!cancel());
        let run = start().expect("first");
        assert_eq!(start().err().as_deref(), Some(BUSY));
        assert!(!run.stopped());
        assert!(cancel());
        assert!(run.stopped());
        drop(run);
        assert!(!cancel());
        let again = start().expect("free again");
        assert!(!again.stopped());
    }

    #[test]
    fn imagine_image_refuses_names_with_paths() {
        let d = dirs("names");
        std::fs::create_dir_all(media_dir(&d.config)).unwrap();
        std::fs::write(d.config.join("secret.png"), png()).unwrap();
        for name in [
            "../secret.png",
            "imagine/../secret.png",
            "a/b.png",
            "a\\b.png",
            "C:secret.png",
            ".secret.png",
            "",
            "notes.txt",
        ] {
            assert_eq!(
                image(&d.config, name).unwrap_err(),
                "Not an Imagine file.",
                "{name}"
            );
        }
        assert_eq!(
            image(&d.config, "gone.png").unwrap_err(),
            "That file is gone."
        );
    }

    fn chat_picture_any(config: &Path, path: &str) -> Result<String, String> {
        chat_picture(config, path, &|_| true)
    }

    #[test]
    fn a_chat_picture_is_read_only_from_the_media_folders() {
        let d = dirs("chat-picture");
        let chat_media = d.config.join("sessions").join("chat-1").join("media");
        let local_media = d.config.join("media");
        std::fs::create_dir_all(&chat_media).unwrap();
        std::fs::create_dir_all(&local_media).unwrap();
        std::fs::create_dir_all(d.config.join("sessions").join("chat-1")).unwrap();
        let made = chat_media.join("image-1-local.png");
        std::fs::write(&made, png()).unwrap();
        std::fs::write(local_media.join("image-2-local.jpg"), png()).unwrap();
        std::fs::write(d.config.join("secret.png"), png()).unwrap();
        std::fs::write(
            d.config.join("sessions").join("chat-1").join("chat.png"),
            png(),
        )
        .unwrap();
        std::fs::write(chat_media.join("clip.mp4"), b"mp4").unwrap();

        let url = chat_picture_any(&d.config, &made.display().to_string()).unwrap();
        assert_eq!(url, "data:image/png;base64,iVBORw0KGgoHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBw==");
        let jpg = local_media.join("image-2-local.jpg");
        assert!(chat_picture_any(&d.config, &jpg.display().to_string())
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));

        let sneaky = chat_media
            .join("..")
            .join("..")
            .join("..")
            .join("secret.png");
        for path in [
            d.config.join("secret.png"),
            sneaky,
            d.config.join("sessions").join("chat-1").join("chat.png"),
            chat_media.join("clip.mp4"),
        ] {
            assert_eq!(
                chat_picture_any(&d.config, &path.display().to_string()).unwrap_err(),
                "Not a picture this app made.",
                "{}",
                path.display()
            );
        }
        assert_eq!(
            chat_picture_any(
                &d.config,
                &chat_media.join("gone.png").display().to_string()
            )
            .unwrap_err(),
            "That picture is gone."
        );
    }

    #[test]
    fn a_browser_reads_only_the_pictures_of_its_own_chats() {
        let d = dirs("chat-picture-own");
        for id in ["mine", "theirs"] {
            let media = d.config.join("sessions").join(id).join("media");
            std::fs::create_dir_all(&media).unwrap();
            std::fs::write(media.join("a.png"), png()).unwrap();
        }
        std::fs::create_dir_all(d.config.join("media")).unwrap();
        std::fs::write(d.config.join("media").join("b.png"), png()).unwrap();
        let asked = std::sync::Mutex::new(Vec::new());
        let browser = |chat: Option<&str>| {
            asked.lock().unwrap().push(chat.map(str::to_string));
            chat == Some("mine")
        };
        let read = |rel: &[&str]| {
            let path = rel.iter().fold(d.config.clone(), |p, part| p.join(part));
            chat_picture(&d.config, &path.display().to_string(), &browser)
        };
        assert!(read(&["sessions", "mine", "media", "a.png"])
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert_eq!(
            read(&["sessions", "theirs", "media", "a.png"]).unwrap_err(),
            "Not a picture this app made."
        );
        assert_eq!(
            read(&["media", "b.png"]).unwrap_err(),
            "Not a picture this app made."
        );
        assert_eq!(
            *asked.lock().unwrap(),
            vec![Some("mine".to_string()), Some("theirs".to_string()), None]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_media_folder_to_another_file_is_refused() {
        let d = dirs("chat-picture-link");
        let media = d.config.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let outside = std::env::temp_dir().join(format!(
            "grokhub-shell-outside-{}-{}.png",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::write(&outside, png()).unwrap();
        let link = media.join("image-3-local.png");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert_eq!(
            chat_picture_any(&d.config, &link.display().to_string()).unwrap_err(),
            "Not a picture this app made."
        );
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn chat_media_serves_video_and_save_to_library_pins_into_wall() {
        let d = dirs("chat-media-lib");
        let media = d.config.join("sessions").join("chat-9").join("media");
        std::fs::create_dir_all(&media).unwrap();
        let img = media.join("image-1.png");
        let vid = media.join("video-2.mp4");
        std::fs::write(&img, png()).unwrap();
        let mut mp4 = b"\x00\x00\x00\x18ftypmp42".to_vec();
        mp4.resize(48, 0);
        std::fs::write(&vid, &mp4).unwrap();
        let outside = d.config.join("secret.mp4");
        std::fs::write(&outside, &mp4).unwrap();

        let vid_url = chat_media(&d.config, &vid.display().to_string(), &|_| true).unwrap();
        assert!(vid_url.starts_with("data:video/mp4;base64,"), "{vid_url}");
        assert_eq!(
            chat_media(&d.config, &outside.display().to_string(), &|_| true).unwrap_err(),
            "Not media this app made."
        );

        let saved_img =
            save_to_library(&d.config, &img.display().to_string(), "neon fox", NOW).unwrap();
        assert!(!saved_img.video);
        assert_eq!(saved_img.prompt, "neon fox");
        let saved_vid = save_to_library(
            &d.config,
            &vid.display().to_string(),
            "ocean waves",
            NOW + 10,
        )
        .unwrap();
        assert!(saved_vid.video);
        assert_eq!(saved_vid.prompt, "ocean waves");

        let page = load(&d.config, true).unwrap();
        assert_eq!(page.tiles.len(), 2);
        assert!(page
            .tiles
            .iter()
            .any(|t| t.prompt == "neon fox" && !t.video));
        assert!(page
            .tiles
            .iter()
            .any(|t| t.prompt == "ocean waves" && t.video));
    }

    fn real_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        });
        let mut out = Vec::new();
        img.write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))
            .unwrap();
        out
    }

    fn real_jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 96])
        });
        let mut out = Vec::new();
        img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut out, 90,
        ))
        .unwrap();
        out
    }

    fn decode_data_url(url: &str, prefix: &str) -> image::DynamicImage {
        use base64::Engine as _;
        let b64 = url.strip_prefix(prefix).unwrap_or_else(|| {
            panic!(
                "expected prefix {prefix}, got {}",
                &url[..url.len().min(40)]
            )
        });
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        image::load_from_memory(&raw).unwrap()
    }

    #[test]
    fn image_and_chat_picture_thumbs_resize_to_256px_cache_and_enforce_scope() {
        let d = dirs("thumbs");
        let wdir = wall_dir(&d.config);
        let chat_media = d.config.join("sessions").join("chat-1").join("media");
        std::fs::create_dir_all(&wdir).unwrap();
        std::fs::create_dir_all(&chat_media).unwrap();

        let wall_png = real_png(1024, 512);
        let wall_file = wdir.join("gen-1_a.png");
        std::fs::write(&wall_file, &wall_png).unwrap();

        let chat_jpg = real_jpeg(800, 600);
        let chat_file = chat_media.join("photo.jpg");
        std::fs::write(&chat_file, &chat_jpg).unwrap();

        let wall_thumb_url = image_thumb(&d.config, "gen-1_a.png").unwrap();
        let wall_thumb = decode_data_url(&wall_thumb_url, "data:image/png;base64,");
        assert_eq!((wall_thumb.width(), wall_thumb.height()), (256, 128));

        let chat_thumb_url =
            chat_picture_thumb(&d.config, &chat_file.display().to_string(), &|_| true).unwrap();
        let chat_thumb = decode_data_url(&chat_thumb_url, "data:image/jpeg;base64,");
        assert_eq!((chat_thumb.width(), chat_thumb.height()), (256, 192));

        // Cache files exist in thumbs/ and shrink payloads substantially.
        let cached_files: Vec<_> = std::fs::read_dir(thumbs_dir(&d.config))
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(cached_files.len(), 2);
        assert!(wall_thumb_url.len() < image(&d.config, "gen-1_a.png").unwrap().len());
        assert!(
            chat_thumb_url.len()
                < chat_picture(&d.config, &chat_file.display().to_string(), &|_| true)
                    .unwrap()
                    .len()
        );

        // Cache hit returns identical data URL even without re-decoding.
        assert_eq!(
            image_thumb(&d.config, "gen-1_a.png").unwrap(),
            wall_thumb_url
        );
        assert_eq!(
            chat_picture_thumb(&d.config, &chat_file.display().to_string(), &|_| true).unwrap(),
            chat_thumb_url
        );

        // Security checks match image() and chat_picture().
        assert_eq!(
            image_thumb(&d.config, "../secret.png").unwrap_err(),
            "Not an Imagine file."
        );
        assert_eq!(
            chat_picture_thumb(&d.config, &chat_file.display().to_string(), &|_| false)
                .unwrap_err(),
            "Not a picture this app made."
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_refused() {
        let d = dirs("sym-escape");
        let outside = d.config.join("outside.png");
        std::fs::write(&outside, png()).unwrap();
        let wall = wall_dir(&d.config);
        std::fs::create_dir_all(&wall).unwrap();
        let link = wall.join("evil.png");
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        assert!(served_name(&d.config, &link.display().to_string()).is_none());
        assert!(image(&d.config, "evil.png").is_err());
    }
}
