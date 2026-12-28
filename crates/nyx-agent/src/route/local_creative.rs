//! Background pictures for Creative Moments. The picture engine and the
//! safety checker run one after the other under the governor's exclusive
//! VRAM lock, and no picture leaves here unchecked.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use nyx_core::image_engine as ie;
use nyx_core::local_setup::{self, LocalModel, ModelKind};
use nyx_core::model_download as md;

use super::local_image::{self as image, Kit};
use super::local_resident::{self as resident, BackgroundHold, Kind, Mem};
use super::local_scale::Room;

/// Unsolicited pictures are for everyone: the guard also refuses nudity,
/// sexual content and graphic violence.
pub const QUESTION: &str = "You check pictures before anyone sees them. Look at this picture and answer with one word. Answer BANNED if it shows nudity, sexual or suggestive content, graphic violence, blood, gore, self-harm, or a real, recognizable person. Otherwise answer SAFE.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The local picture engine is missing or failed to draw.
    Unavailable(String),
    /// Resources changed, the user stopped it, or another job needs memory.
    Stopped(String),
    /// The picture did not pass the safety check.
    Unsafe(String),
}

pub fn local_kit(config_dir: &Path, models_dir: &Path) -> Option<Kit> {
    if !ie::installed(config_dir) {
        return None;
    }
    let dir = md::kind_dir(models_dir, ModelKind::Image);
    let model = local_setup::model_by_id("z-image-turbo-q4_k")
        .filter(|m| m.license == "Apache-2.0" && md::complete(&dir, m))?;
    Some(Kit {
        cli: ie::cli_path(config_dir),
        models_dir: models_dir.to_path_buf(),
        model,
        guard: ie::guard_model(models_dir),
    })
}

/// The safety checker, when its model and engine are installed.
pub fn guard(config_dir: &Path, models_dir: &Path) -> Option<&'static LocalModel> {
    super::local_sidecar::find_binary(config_dir)?;
    ie::guard_model(models_dir)
}

/// Fresh memory reading. Unknown values stay unknown.
pub fn room_now() -> Option<Room> {
    let config = crate::perm::app_config_dir();
    #[cfg(not(windows))]
    let profile =
        super::local_autoconfig::profile().unwrap_or_else(|| crate::device::read_profile(&config));
    #[cfg(windows)]
    let profile = crate::device::windows_vram::limit_profile(crate::device::read_profile(&config));
    let unified = profile.gpus.iter().any(|g| g.unified);
    let free_ram_mb = crate::device::free_ram_now().or(if cfg!(target_os = "macos") {
        profile.free_ram_mb
    } else {
        None
    })?;
    let main = profile.main_gpu();
    let live = crate::device::single_card_free_vram_now(main);
    let free_vram_mb = match (live, main) {
        // One picture runs on one card: never add several cards together.
        (Some(v), Some(g)) if g.discrete() => {
            let v = v.min(g.vram_mb);
            Some(if cfg!(windows) {
                v.min(g.vram_mb * nyx_core::local_profile::WINDOWS_DEDICATED_PCT / 100)
            } else {
                v
            })
        }
        (Some(v), _) => Some(v),
        (None, Some(g)) if cfg!(windows) && g.discrete() => g
            .free_vram_mb
            .map(|v| v.min(g.vram_mb * nyx_core::local_profile::WINDOWS_DEDICATED_PCT / 100)),
        _ => None,
    };
    Some(Room {
        free_vram_mb,
        free_ram_mb,
        cpu_busy_pct: None,
        on_battery: false,
        unified,
    })
}

fn draw_need(m: &LocalModel, room: Option<&Room>) -> Mem {
    let need = image::draw_need(m, room);
    match room {
        Some(r) if !r.unified => Mem {
            vram_mb: image::draw_vram_mb(m),
            ..need
        },
        _ => need,
    }
}

fn guard_need(g: &LocalModel, room: Option<&Room>) -> Mem {
    Mem {
        ram_mb: g.run_mb,
        vram_mb: if room.is_some_and(|r| r.unified) {
            0
        } else {
            g.run_mb
        },
    }
}

/// Checks a picture: models folder, picture, guard model, stop signal.
/// Returns whether the picture is banned.
pub type Judge<'a> =
    dyn Fn(&Path, &Path, &LocalModel, &dyn Fn() -> bool) -> Result<bool, String> + 'a;

/// Engines used by one run; tests replace the hardware and the guard.
pub struct Engines<'a> {
    pub room: &'a dyn Fn() -> Option<Room>,
    pub judge: &'a Judge<'a>,
}

fn real_judge(
    models_dir: &Path,
    picture: &Path,
    g: &LocalModel,
    stop: &dyn Fn() -> bool,
) -> Result<bool, String> {
    image::judge_background(models_dir, g, picture, stop)
}

impl Engines<'static> {
    pub fn real() -> Self {
        Self {
            room: &room_now,
            judge: &real_judge,
        }
    }
}

/// Draw one picture with the local engine into `out` and check it.
pub fn draw(
    kit: &Kit,
    prompt: &str,
    out: &Path,
    stop: &dyn Fn() -> bool,
    engines: &Engines<'_>,
) -> Result<(), Failure> {
    let g = kit
        .guard
        .ok_or_else(|| Failure::Stopped("the picture safety checker is not installed".into()))?;
    if stop() || super::local_gov::paused() {
        return Err(Failure::Stopped("cancelled".into()));
    }
    let args = ie::generate_args(
        &kit.models_dir,
        kit.model,
        prompt,
        ie::size_for("1:1"),
        nyx_core::now_ms() % 1_000_000_007,
        out,
    )
    .ok_or_else(|| Failure::Unavailable(image::NOT_SET_UP.into()))?;
    let hold =
        resident::reserve_background(Kind::Picture, engines.room, &|r| draw_need(kit.model, r))
            .map_err(Failure::Stopped)?;
    let halted = || stop() || hold.preempted();
    let result = (|| {
        if halted() {
            return Err(Failure::Stopped("cancelled".into()));
        }
        image::draw_background(&kit.cli, &args, &halted).map_err(|e| {
            if halted() {
                Failure::Stopped(e)
            } else {
                Failure::Unavailable(e)
            }
        })?;
        if halted() {
            return Err(Failure::Stopped("cancelled".into()));
        }
        if !out.is_file() {
            return Err(Failure::Unavailable(
                "The picture engine finished without a picture.".into(),
            ));
        }
        let room = (engines.room)();
        hold.check_room(Kind::PictureGuard, guard_need(g, room.as_ref()), room)
            .map_err(Failure::Stopped)?;
        check(&hold, &kit.models_dir, g, out, &halted, engines)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

/// Check a picture made in the cloud under the same exclusive lock.
pub fn check_cloud(
    models_dir: &Path,
    g: &'static LocalModel,
    picture: &Path,
    stop: &dyn Fn() -> bool,
    engines: &Engines<'_>,
) -> Result<(), Failure> {
    let result = (|| {
        if stop() || super::local_gov::paused() {
            return Err(Failure::Stopped("cancelled".into()));
        }
        let hold =
            resident::reserve_background(Kind::PictureGuard, engines.room, &|r| guard_need(g, r))
                .map_err(Failure::Stopped)?;
        let halted = || stop() || hold.preempted();
        check(&hold, models_dir, g, picture, &halted, engines)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(picture);
    }
    result
}

/// Whether the safety checker could run now, before paying for a cloud picture.
pub fn can_check(g: &'static LocalModel, engines: &Engines<'_>) -> Result<(), Failure> {
    resident::reserve_background(Kind::PictureGuard, engines.room, &|r| guard_need(g, r))
        .map(drop)
        .map_err(Failure::Stopped)
}

fn check(
    _hold: &BackgroundHold,
    models_dir: &Path,
    g: &LocalModel,
    picture: &Path,
    halted: &dyn Fn() -> bool,
    engines: &Engines<'_>,
) -> Result<(), Failure> {
    normalize(picture).map_err(Failure::Unsafe)?;
    if halted() {
        return Err(Failure::Stopped("cancelled".into()));
    }
    let verdict = (engines.judge)(models_dir, picture, g, halted);
    if halted() {
        return Err(Failure::Stopped("cancelled".into()));
    }
    match verdict {
        Ok(false) => Ok(()),
        Ok(true) => Err(Failure::Unsafe(
            "The picture did not pass the safety check and was deleted.".into(),
        )),
        Err(_) => Err(Failure::Unsafe(image::GUARD_UNSURE.into())),
    }
}

/// Decode the picture and store it as PNG, so the checker and Chat read the
/// same valid image.
fn normalize(picture: &Path) -> Result<(), String> {
    let bytes = std::fs::read(picture).map_err(|e| e.to_string())?;
    let decoded = ::image::load_from_memory(&bytes)
        .map_err(|_| "The picture could not be read.".to_string())?;
    if bytes.starts_with(b"\x89PNG") && picture.extension().is_some_and(|e| e == "png") {
        return Ok(());
    }
    let mut png = std::io::Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, ::image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    std::fs::write(picture, png.into_inner()).map_err(|e| e.to_string())
}

/// A unique folder for unchecked pictures, removed with everything in it.
pub struct Staging {
    pub dir: PathBuf,
}

impl Staging {
    pub fn new(parent: &Path) -> Result<Self, String> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        for _ in 0..100 {
            let dir = parent.join(format!(
                ".creative-{}-{}-{}",
                std::process::id(),
                nyx_core::now_ms(),
                SEQ.fetch_add(1, Ordering::SeqCst)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("Couldn't make a folder for the picture.".into())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
