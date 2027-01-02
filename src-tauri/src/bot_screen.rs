//! Settings → Bot Desktop: the desktop tools work on a private screen of
//! their own (`nyx_desktop::bot_desktop`), so the user's cursor, keys
//! and windows stay theirs. Linux only, with Xvnc or Xvfb installed. The
//! switch is kept in `shell.json` and the screen starts again at launch.

use std::path::Path;

use serde::Serialize;

/// What Settings shows for the Bot Desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDesktopView {
    /// This computer can run one (Linux).
    pub supported: bool,
    /// The switch.
    pub on: bool,
    /// The screen is up: `:N`.
    pub display: Option<String>,
    /// Why it isn't running though the switch is on, or what to install.
    pub problem: Option<String>,
}

/// The folder for the screen's cookie, preview socket and the file that
/// names it for the Cua child.
#[cfg(desktop)]
pub fn dir(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join(nyx_desktop::BOT_DESKTOP_DIR)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use nyx_desktop::bot_desktop::{self, Server};

    pub fn view(on: bool, problem: Option<String>) -> BotDesktopView {
        let display = bot_desktop::shared().map(|d| d.display_name());
        let problem = problem.or_else(|| {
            Server::installed().is_none().then(|| {
                "Needs Xvnc (tigervnc) or Xvfb: sudo apt-get install tigervnc-standalone-server"
                    .to_string()
            })
        });
        let problem = problem.or_else(|| {
            (on && display.is_none()).then(|| match bot_desktop::shared_error() {
                Some(why) => format!(
                    "Bot Desktop isn't running: {why}. Desktop steps wait until it starts or you turn it off."
                ),
                None => "Bot Desktop isn't running. It starts again with the next desktop step."
                    .to_string(),
            })
        });
        BotDesktopView {
            supported: true,
            on,
            display,
            problem,
        }
    }

    /// Starts or stops the screen. An error says why it couldn't start, and
    /// the screen is then off, as the switch will be.
    pub fn apply(config_dir: &Path, on: bool) -> Result<(), String> {
        if on {
            bot_desktop::start_shared(&dir(config_dir))
                .map(|_| ())
                .inspect_err(|_| {
                    bot_desktop::stop_shared();
                })
        } else {
            bot_desktop::stop_shared();
            Ok(())
        }
    }

    /// Brings back the screen the saved switch has on. It is wanted before
    /// this returns, so no desktop step reaches the user's screen meanwhile,
    /// and it stays wanted when the start fails.
    pub fn resume(config_dir: &Path) {
        let dir = dir(config_dir);
        bot_desktop::want_shared(&dir);
        std::thread::spawn(move || {
            let _ = bot_desktop::wanted_shared();
        });
    }

    /// Follows the saved switch in the background service, which runs
    /// automations while the app is closed. Its screen starts with the first
    /// desktop step and keeps its files apart from the app's.
    #[cfg(desktop)]
    pub fn follow(config_dir: &Path, on: bool) {
        if on {
            bot_desktop::want_shared(&dir(config_dir).join("service"));
        } else {
            bot_desktop::stop_shared();
        }
    }

    /// Stops the service's screen while the app is open. It stays wanted, so
    /// a late step never reaches the user's screen.
    #[cfg(desktop)]
    pub fn release() {
        if let Some(desk) = bot_desktop::shared() {
            desk.stop();
        }
    }

    pub fn stop() {
        bot_desktop::close_shared();
    }

    /// The screen as it is now, scaled for the preview.
    pub fn frame() -> Option<String> {
        let desk = bot_desktop::shared()?;
        let shot = desk.backend().ok()?.screenshot("all").ok()?;
        preview_jpeg(&shot.bytes)
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::*;

    pub fn view(_on: bool, _problem: Option<String>) -> BotDesktopView {
        BotDesktopView {
            supported: false,
            on: false,
            display: None,
            problem: None,
        }
    }

    pub fn apply(_config_dir: &Path, on: bool) -> Result<(), String> {
        if on {
            Err("Bot Desktop runs on Linux only.".into())
        } else {
            Ok(())
        }
    }

    pub fn resume(_config_dir: &Path) {}

    #[cfg(desktop)]
    pub fn follow(_config_dir: &Path, _on: bool) {}

    #[cfg(desktop)]
    pub fn release() {}

    pub fn stop() {}

    pub fn frame() -> Option<String> {
        None
    }
}

pub use imp::{apply, frame, resume, stop, view};
#[cfg(desktop)]
pub use imp::{follow, release};

/// How wide the preview is drawn.
pub const PREVIEW_WIDTH: u32 = 640;

/// `bytes` (any image) as a JPEG data URL at most [`PREVIEW_WIDTH`] wide.
pub fn preview_jpeg(bytes: &[u8]) -> Option<String> {
    use base64::Engine as _;
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width() > PREVIEW_WIDTH {
        img.resize(
            PREVIEW_WIDTH,
            u32::MAX,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70)
        .encode_image(&img.to_rgb8())
        .ok()?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_is_a_jpeg_scaled_to_its_width() {
        let big = image::RgbImage::from_pixel(1280, 800, image::Rgb([200, 30, 30]));
        let mut png = std::io::Cursor::new(Vec::new());
        big.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let url = preview_jpeg(png.get_ref()).expect("a preview");
        let b64 = url
            .strip_prefix("data:image/jpeg;base64,")
            .expect("jpeg url");
        use base64::Engine as _;
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let back = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (640, 400));
        assert_eq!(preview_jpeg(b"not an image"), None);
    }

    #[test]
    fn the_screen_files_live_in_their_own_config_folder() {
        assert_eq!(
            dir(Path::new("/home/user/.config/app")),
            Path::new("/home/user/.config/app/bot-desktop")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_screen_that_failed_at_launch_says_why_and_stays_private() {
        use nyx_agent::DesktopOps;
        let config =
            std::env::temp_dir().join(format!("grokhub-bot-screen-down-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&config);
        std::fs::create_dir_all(&config).unwrap();
        // A file where the folder goes: the screen can't start.
        std::fs::write(dir(&config), "").unwrap();

        resume(&config);
        assert!(nyx_desktop::bot_desktop::wanted_shared().is_err());
        let down = view(true, None);
        assert!(down.on);
        assert_eq!(down.display, None);
        let problem = down.problem.expect("a problem");
        let want = if nyx_desktop::bot_desktop::Server::installed().is_some() {
            "Bot Desktop isn't running: Bot Desktop folder"
        } else {
            "Needs Xvnc"
        };
        assert!(problem.starts_with(want), "{problem}");
        let step =
            nyx_desktop::AppDesktop::new().call("move", &serde_json::json!({"x": 5, "y": 5}));
        assert!(step.failed);
        assert!(
            step.text.contains("Bot Desktop isn't running"),
            "{}",
            step.text
        );

        // The switch itself falls back to off when the screen can't start.
        assert!(apply(&config, true).is_err());
        assert_eq!(
            nyx_desktop::bot_desktop::wanted_shared().map(|d| d.is_some()),
            Ok(false)
        );
        let _ = std::fs::remove_dir_all(&config);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_switch_starts_and_stops_the_screen() {
        if nyx_desktop::bot_desktop::Server::installed().is_none() {
            eprintln!("skipped: no Xvnc or Xvfb");
            return;
        }
        let config =
            std::env::temp_dir().join(format!("grokhub-bot-screen-{}", std::process::id()));
        assert_eq!(view(false, None).display, None);
        apply(&config, true).expect("starts");
        let on = view(true, None);
        assert!(on.supported && on.on && on.problem.is_none());
        let shown = on.display.expect("a display");
        assert!(shown.starts_with(':'), "{shown}");
        assert!(dir(&config).is_dir());
        let shot = frame().expect("a frame while it runs");
        assert!(
            shot.starts_with("data:image/jpeg;base64,"),
            "{}",
            &shot[..40]
        );
        apply(&config, false).unwrap();
        assert_eq!(frame(), None);
        assert_eq!(
            view(false, None),
            BotDesktopView {
                supported: true,
                on: false,
                display: None,
                problem: None,
            }
        );
        let _ = std::fs::remove_dir_all(&config);
    }
}
