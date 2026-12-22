//! Capture after KWin ScreenShot2: spectacle, then the Screenshot portal
//! (wlroots: grim, then the portal). The backend that worked last goes first;
//! when it fails the others are tried, each up to [`CAPTURE_PASSES`] times in
//! all, before the shot fails with one note naming every backend's error.
//! Once KWin answers `NoAuthorized` it is not asked again this session.
//! Route tests use fakes and never launch spectacle or a portal.

use std::path::{Path, PathBuf};

use nyx_core::desktop_mcp::{
    capture_failed_note, capture_route_label, capture_route_order, crop_rgba, monitor_crop_rect,
    monitor_index, spectacle_argv, spectacle_help_supports_screen, union_monitor,
    wlroots_capture_order, CaptureRouteId, CapturedShot, MonitorGeom, ShotGeom,
    CAPTURE_FAILED_HEAD, CAPTURE_PASSES,
};

pub(crate) trait ShotRoute: Send {
    fn capture(&mut self, monitor: &str, monitors: &[MonitorGeom]) -> Result<CapturedShot, String>;
}

pub(crate) struct ShotChain {
    routes: Vec<(CaptureRouteId, Box<dyn ShotRoute>)>,
    active: Option<CaptureRouteId>,
    /// KWin said `NoAuthorized`: skip ScreenShot2 for the rest of the session.
    kwin_refused: bool,
    /// The running binary, named in the fix when KWin refuses.
    exe: PathBuf,
}

/// KWin's ScreenShot2 refusal (the `.desktop` match failed).
fn kwin_refusal(err: &str) -> bool {
    err.contains("NoAuthorized")
}

/// The `.desktop` KWin reads for `exe`. KWin grants ScreenShot2 to the entry
/// whose absolute `Exec` is the calling binary, so the entry is named after
/// it: `nyx-agent.desktop` for the desktop app (what `scripts/install.sh`
/// and the PKGBUILDs write), `nyx-hub.desktop` for a hub run as an MCP
/// server. It lives in `<prefix>/share/applications` for a `<prefix>/bin`
/// install. A binary run from anywhere else (a build folder) gets its own
/// `<name>-dev.desktop` in the user's applications dir, so the fix never
/// rewrites the entry `install.sh` wrote for the installed copy.
fn desktop_entry_for(exe: &Path, home: Option<&Path>) -> PathBuf {
    let name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("nyx-agent");
    let prefix = exe
        .parent()
        .filter(|dir| dir.file_name().is_some_and(|name| name == "bin"))
        .and_then(Path::parent);
    let dev = format!("{name}-dev.desktop");
    match (prefix, home) {
        (Some(prefix), _) => prefix
            .join("share/applications")
            .join(format!("{name}.desktop")),
        (None, Some(home)) => home.join(".local/share/applications").join(dev),
        (None, None) => PathBuf::from("~/.local/share/applications").join(dev),
    }
}

/// One plain error with the exact fix, when KWin refused and the other routes failed too.
/// `exists` says whether `desktop` is already there: an installed entry only
/// needs the two lines checked, a missing one is spelled out whole, since KDE
/// ignores a file without its `[Desktop Entry]` group, `Type` and `Name`.
fn kwin_refused_message(exe: &Path, desktop: &Path, exists: bool) -> String {
    let product = nyx_core::brand::product_name();
    let (desktop, exe) = (desktop.display(), exe.display());
    let fix = if exists {
        format!(
            "make {desktop} contain the line X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2 \
             and an absolute Exec={exe}"
        )
    } else {
        format!(
            "create {desktop} with these lines: [Desktop Entry], Type=Application, Name={product}, \
             NoDisplay=true, Exec={exe}, X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2"
        )
    };
    format!(
        "{CAPTURE_FAILED_HEAD} KDE refused the screenshot (KWin ScreenShot2: NoAuthorized), and Spectacle and the \
         Screenshot portal did not work either. {product} will not ask KWin again this session. \
         To fix it, {fix}, run kbuildsycoca6, then restart {product}. Do not take another screenshot until then."
    )
}

impl ShotChain {
    pub(crate) fn live() -> Self {
        let routes: Vec<(CaptureRouteId, Box<dyn ShotRoute>)> = vec![
            (CaptureRouteId::ScreenShot2, Box::new(KwinRoute)),
            (CaptureRouteId::Spectacle, Box::new(SpectacleRoute)),
            (CaptureRouteId::PortalScreenshot, Box::new(PortalShotRoute)),
        ];
        debug_assert_eq!(
            routes.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            capture_route_order()
        );
        let exe = std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .unwrap_or_else(|_| PathBuf::from("/usr/bin/grokhub-shell"));
        Self {
            routes,
            active: None,
            kwin_refused: false,
            exe,
        }
    }

    /// wlroots: grim, then the Screenshot portal.
    pub(crate) fn wlroots(grim: Box<dyn ShotRoute>) -> Self {
        let routes: Vec<(CaptureRouteId, Box<dyn ShotRoute>)> = vec![
            (CaptureRouteId::Grim, grim),
            (CaptureRouteId::PortalScreenshot, Box::new(PortalShotRoute)),
        ];
        debug_assert_eq!(
            routes.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            wlroots_capture_order()
        );
        Self {
            routes,
            active: None,
            kwin_refused: false,
            exe: PathBuf::from("grokhub-shell"),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_routes(routes: Vec<(CaptureRouteId, Box<dyn ShotRoute>)>) -> Self {
        Self {
            routes,
            active: None,
            kwin_refused: false,
            // A prefix that never exists, so the fix always reads "create".
            exe: PathBuf::from("/nonexistent-loadout-test/bin/grokhub-shell"),
        }
    }

    #[cfg(test)]
    pub(crate) fn label(&self) -> Option<&'static str> {
        self.active.map(capture_route_label)
    }

    pub(crate) fn capture(
        &mut self,
        monitor: &str,
        monitors: &[MonitorGeom],
    ) -> Result<CapturedShot, String> {
        let mut tries = vec![0usize; self.routes.len()];
        let mut failures: Vec<(CaptureRouteId, String)> = Vec::new();
        for pass in 0..=CAPTURE_PASSES {
            for ((id, route), tried) in self.routes.iter_mut().zip(tries.iter_mut()) {
                let id = *id;
                // Pass 0 is the backend that worked last; then every backend
                // in order until each has had its tries.
                let turn = if pass == 0 {
                    self.active == Some(id)
                } else {
                    *tried < pass
                };
                if !turn || (id == CaptureRouteId::ScreenShot2 && self.kwin_refused) {
                    continue;
                }
                *tried += 1;
                match route.capture(monitor, monitors) {
                    Ok(shot) => {
                        if self.active != Some(id) {
                            self.active = Some(id);
                            super::publish_capture_backend(capture_route_label(id));
                        }
                        return Ok(shot);
                    }
                    Err(err) => {
                        if id == CaptureRouteId::ScreenShot2 && kwin_refusal(&err) {
                            self.kwin_refused = true;
                        }
                        match failures.iter_mut().find(|(seen, _)| *seen == id) {
                            Some(slot) => slot.1 = err,
                            None => failures.push((id, err)),
                        }
                    }
                }
            }
        }
        self.active = None;
        if self.kwin_refused {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let desktop = desktop_entry_for(&self.exe, home.as_deref());
            return Err(kwin_refused_message(&self.exe, &desktop, desktop.exists()));
        }
        failures.sort_by_key(|(id, _)| self.routes.iter().position(|(r, _)| r == id));
        Err(capture_failed_note(&failures))
    }
}

struct KwinRoute;

impl ShotRoute for KwinRoute {
    fn capture(&mut self, monitor: &str, monitors: &[MonitorGeom]) -> Result<CapturedShot, String> {
        if monitor != "all" {
            let mon = monitors
                .iter()
                .find(|item| item.id == monitor || item.name == monitor)
                .cloned()
                .ok_or_else(|| format!("No monitor \"{monitor}\"."))?;
            let (rgba, meta) = super::kwin_shot::capture(Some(&mon.name))?;
            return shot_from(
                &mon.id,
                mon.x,
                mon.y,
                meta.scale,
                meta.width,
                meta.height,
                &rgba,
            );
        }
        let (rgba, meta) = super::kwin_shot::capture(None)?;
        let origin = union_monitor(monitors);
        let (x, y) = match &origin {
            Some(geom) => (geom.x, geom.y),
            None => (0, 0),
        };
        shot_from("all", x, y, meta.scale, meta.width, meta.height, &rgba)
    }
}

struct SpectacleRoute;

impl ShotRoute for SpectacleRoute {
    fn capture(&mut self, monitor: &str, monitors: &[MonitorGeom]) -> Result<CapturedShot, String> {
        static SHOT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dest = {
            let mut chosen = None;
            for _ in 0..16 {
                let seq = SHOT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let candidate = std::env::temp_dir().join(format!(
                    "grokhub-spectacle-{}-{}-{seq}.png",
                    std::process::id(),
                    nyx_core::now_ms()
                ));
                let mut opts = std::fs::OpenOptions::new();
                opts.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                match opts.open(&candidate) {
                    Ok(_) => {
                        chosen = Some(candidate);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(format!("spectacle temp file: {e}")),
                }
            }
            chosen.ok_or_else(|| "spectacle temp file collision".to_string())?
        };
        let dest_text = dest.display().to_string();
        let help = command_text("spectacle", &["--help".into()]);
        let screen = if spectacle_help_supports_screen(&help) && monitor != "all" {
            monitor_index(monitors, monitor)
        } else {
            None
        };
        let argv = spectacle_argv(&dest_text, screen);
        let run = run_bin("spectacle", &argv[1..], 8000);
        let loaded = run.and_then(|_| {
            image::open(&dest)
                .map(|img| img.to_rgba8())
                .map_err(|err| format!("spectacle image: {err}"))
        });
        let _ = std::fs::remove_file(&dest);
        let image = loaded?;
        let (width, height) = image.dimensions();
        let rgba = image.into_raw();
        if screen.is_some() {
            let mon = monitors
                .iter()
                .find(|item| item.id == monitor || item.name == monitor)
                .cloned()
                .ok_or_else(|| format!("No monitor \"{monitor}\"."))?;
            return shot_from(
                &mon.id,
                mon.x,
                mon.y,
                mon.scale_factor,
                width,
                height,
                &rgba,
            );
        }
        let desktop =
            union_monitor(monitors).ok_or_else(|| "No monitors for spectacle.".to_string())?;
        if monitor == "all" {
            return shot_from(
                "all",
                desktop.x,
                desktop.y,
                desktop.scale_factor,
                width,
                height,
                &rgba,
            );
        }
        let mon = monitors
            .iter()
            .find(|item| item.id == monitor || item.name == monitor)
            .cloned()
            .ok_or_else(|| format!("No monitor \"{monitor}\"."))?;
        let (x, y, w, h) = monitor_crop_rect(&desktop, width, height, &mon)?;
        let cropped = crop_rgba(&rgba, width, height, x, y, w, h)?;
        shot_from(&mon.id, mon.x, mon.y, mon.scale_factor, w, h, &cropped)
    }
}

struct PortalShotRoute;

impl ShotRoute for PortalShotRoute {
    fn capture(&mut self, monitor: &str, monitors: &[MonitorGeom]) -> Result<CapturedShot, String> {
        let uri = portal_screenshot_uri()?;
        let path = file_uri_path(&uri)?;
        let image = image::open(&path)
            .map(|img| img.to_rgba8())
            .map_err(|err| format!("portal screenshot: {err}"))?;
        let _ = std::fs::remove_file(&path);
        let (width, height) = image.dimensions();
        let rgba = image.into_raw();
        let desktop = union_monitor(monitors).unwrap_or(ShotGeom {
            id: "all".into(),
            x: 0,
            y: 0,
            physical_w: width,
            physical_h: height,
            scale_factor: 1.0,
            image_w: width,
            image_h: height,
        });
        if monitor == "all" || monitors.is_empty() {
            return shot_from(
                "all",
                desktop.x,
                desktop.y,
                desktop.scale_factor,
                width,
                height,
                &rgba,
            );
        }
        let mon = monitors
            .iter()
            .find(|item| item.id == monitor || item.name == monitor)
            .cloned()
            .ok_or_else(|| format!("No monitor \"{monitor}\"."))?;
        let (x, y, w, h) = monitor_crop_rect(&desktop, width, height, &mon)?;
        let cropped = crop_rgba(&rgba, width, height, x, y, w, h)?;
        shot_from(&mon.id, mon.x, mon.y, mon.scale_factor, w, h, &cropped)
    }
}

fn portal_screenshot_uri() -> Result<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(|err| format!("portal screenshot: {err}"))?;
    rt.block_on(async {
        let shot = ashpd::desktop::screenshot::Screenshot::request()
            .interactive(false)
            .send()
            .await
            .map_err(|err| format!("portal screenshot: {err}"))?;
        let shot = shot
            .response()
            .map_err(|err| format!("portal screenshot: {err}"))?;
        Ok(shot.uri().to_string())
    })
}

fn file_uri_path(uri: &str) -> Result<std::path::PathBuf, String> {
    let rest = uri
        .strip_prefix("file://")
        .ok_or_else(|| format!("Screenshot URI is not a local file ({uri})."))?;
    let mut out = Vec::with_capacity(rest.len());
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    // Escapes are UTF-8 bytes, not Latin-1 chars: jos%C3%A9 is josé.
    let out = String::from_utf8(out)
        .map_err(|_| format!("Screenshot URI is not valid UTF-8 ({uri})."))?;
    Ok(std::path::PathBuf::from(out))
}

fn shot_from(
    id: &str,
    x: i32,
    y: i32,
    scale: f64,
    w: u32,
    h: u32,
    rgba: &[u8],
) -> Result<CapturedShot, String> {
    let (bytes, mime, iw, ih) = super::encode_rgba(rgba, w, h)?;
    Ok(CapturedShot {
        bytes,
        mime,
        geom: ShotGeom {
            id: id.into(),
            x,
            y,
            physical_w: w,
            physical_h: h,
            scale_factor: scale,
            image_w: iw,
            image_h: ih,
        },
    })
}

fn command_text(bin: &str, args: &[String]) -> String {
    match run_bin(bin, args, 3000) {
        Ok(out) => {
            String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr)
        }
        Err(err) => err,
    }
}

fn run_bin(bin: &str, args: &[String], ms: u64) -> Result<std::process::Output, String> {
    let out = crate::run_bin_raw(bin, args, ms).map_err(|err| match err {
        crate::RunBinErr::Spawn(msg) => msg,
        crate::RunBinErr::Timeout => format!("{bin} timed out."),
    })?;
    if out.status.success() {
        Ok(out)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().next().unwrap_or("").trim();
        if line.is_empty() {
            Err(format!("{bin} failed"))
        } else {
            Err(format!("{bin}: {line}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_path_decodes_utf8_escapes() {
        let path =
            file_uri_path("file:///home/jos%C3%A9/Im%C3%A1genes/Screenshot%20x.png").unwrap();
        assert_eq!(
            path,
            std::path::PathBuf::from("/home/josé/Imágenes/Screenshot x.png")
        );
    }

    struct Script {
        name: &'static str,
        fail: bool,
        log: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
    }

    struct Refuse {
        log: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
    }

    impl ShotRoute for Refuse {
        fn capture(
            &mut self,
            _monitor: &str,
            _monitors: &[MonitorGeom],
        ) -> Result<CapturedShot, String> {
            self.log
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push("kwin");
            Err("ScreenShot2: org.kde.KWin.ScreenShot2.Error.NoAuthorized: The process is not authorized to take a screenshot".into())
        }
    }

    impl ShotRoute for Script {
        fn capture(
            &mut self,
            _monitor: &str,
            _monitors: &[MonitorGeom],
        ) -> Result<CapturedShot, String> {
            self.log
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(self.name);
            if self.fail {
                Err(format!("{} failed", self.name))
            } else {
                Ok(CapturedShot {
                    bytes: vec![1],
                    mime: "image/png".into(),
                    geom: ShotGeom {
                        id: self.name.into(),
                        x: 0,
                        y: 0,
                        physical_w: 2,
                        physical_h: 2,
                        scale_factor: 1.0,
                        image_w: 2,
                        image_h: 2,
                    },
                })
            }
        }
    }

    #[test]
    fn capture_fallback_order_when_each_route_fails() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut chain = ShotChain::from_routes(vec![
            (
                CaptureRouteId::ScreenShot2,
                Box::new(Script {
                    name: "kwin",
                    fail: true,
                    log: log.clone(),
                }),
            ),
            (
                CaptureRouteId::Spectacle,
                Box::new(Script {
                    name: "spectacle",
                    fail: true,
                    log: log.clone(),
                }),
            ),
            (
                CaptureRouteId::PortalScreenshot,
                Box::new(Script {
                    name: "portal",
                    fail: false,
                    log: log.clone(),
                }),
            ),
        ]);
        let shot = chain.capture("all", &[]).unwrap();
        assert_eq!(shot.geom.id, "portal");
        assert_eq!(chain.label(), Some("portal Screenshot"));
        let seen = log.lock().unwrap_or_else(|err| err.into_inner()).clone();
        assert_eq!(seen, vec!["kwin", "spectacle", "portal"]);
        chain.capture("all", &[]).unwrap();
        let seen = log.lock().unwrap_or_else(|err| err.into_inner()).clone();
        assert_eq!(seen, vec!["kwin", "spectacle", "portal", "portal"]);
    }

    #[test]
    fn kwin_refused_once_is_not_asked_again_and_the_error_names_the_fix() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut chain = ShotChain::from_routes(vec![
            (
                CaptureRouteId::ScreenShot2,
                Box::new(Refuse { log: log.clone() }),
            ),
            (
                CaptureRouteId::Spectacle,
                Box::new(Script {
                    name: "spectacle",
                    fail: true,
                    log: log.clone(),
                }),
            ),
            (
                CaptureRouteId::PortalScreenshot,
                Box::new(Script {
                    name: "portal",
                    fail: true,
                    log: log.clone(),
                }),
            ),
        ]);
        let first = chain.capture("all", &[]).unwrap_err();
        let want = "Can't capture the screen: KDE refused the screenshot (KWin ScreenShot2: NoAuthorized), and Spectacle and the \
                    Screenshot portal did not work either. Nyx Agent will not ask KWin again this session. \
                    To fix it, create /nonexistent-loadout-test/share/applications/grokhub-shell.desktop \
                    with these lines: [Desktop Entry], Type=Application, Name=Nyx Agent, NoDisplay=true, \
                    Exec=/nonexistent-loadout-test/bin/grokhub-shell, \
                    X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2, run kbuildsycoca6, then \
                    restart Nyx Agent. Do not take another screenshot until then.";
        assert_eq!(first, want);
        let seen = log.lock().unwrap_or_else(|err| err.into_inner()).clone();
        assert_eq!(
            seen,
            vec!["kwin", "spectacle", "portal", "spectacle", "portal"],
            "two rounds, KWin asked once"
        );
        let second = chain.capture("all", &[]).unwrap_err();
        assert_eq!(second, want);
        let seen = log.lock().unwrap_or_else(|err| err.into_inner()).clone();
        assert_eq!(seen[5..], ["spectacle", "portal", "spectacle", "portal"]);
        assert_eq!(chain.label(), None);
    }

    #[test]
    fn kwin_refused_then_portal_still_captures_without_asking_kwin() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut chain = ShotChain::from_routes(vec![
            (
                CaptureRouteId::ScreenShot2,
                Box::new(Refuse { log: log.clone() }),
            ),
            (
                CaptureRouteId::Spectacle,
                Box::new(Script {
                    name: "spectacle",
                    fail: true,
                    log: log.clone(),
                }),
            ),
            (
                CaptureRouteId::PortalScreenshot,
                Box::new(Script {
                    name: "portal",
                    fail: false,
                    log: log.clone(),
                }),
            ),
        ]);
        assert_eq!(chain.capture("all", &[]).unwrap().geom.id, "portal");
        assert_eq!(chain.label(), Some("portal Screenshot"));
        let seen = log.lock().unwrap_or_else(|err| err.into_inner()).clone();
        assert_eq!(seen, vec!["kwin", "spectacle", "portal"]);
    }

    /// Works for its first `ok` shots, then fails.
    struct Flaky {
        name: &'static str,
        ok: usize,
        log: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
    }

    impl ShotRoute for Flaky {
        fn capture(
            &mut self,
            monitor: &str,
            monitors: &[MonitorGeom],
        ) -> Result<CapturedShot, String> {
            if self.ok == 0 {
                self.log
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .push(self.name);
                return Err(format!("{} timed out", self.name));
            }
            self.ok -= 1;
            Script {
                name: self.name,
                fail: false,
                log: self.log.clone(),
            }
            .capture(monitor, monitors)
        }
    }

    #[test]
    fn a_backend_that_stops_working_falls_back_and_the_new_one_is_remembered() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut chain = ShotChain::from_routes(vec![
            (
                CaptureRouteId::ScreenShot2,
                Box::new(Flaky {
                    name: "kwin",
                    ok: 1,
                    log: log.clone(),
                }),
            ),
            (
                CaptureRouteId::Spectacle,
                Box::new(Script {
                    name: "spectacle",
                    fail: true,
                    log: log.clone(),
                }),
            ),
            (
                CaptureRouteId::PortalScreenshot,
                Box::new(Script {
                    name: "portal",
                    fail: false,
                    log: log.clone(),
                }),
            ),
        ]);
        assert_eq!(chain.capture("all", &[]).unwrap().geom.id, "kwin");
        assert_eq!(chain.label(), Some("KWin ScreenShot2"));
        // KWin fails now: the same call goes on to the portal, with no error.
        assert_eq!(chain.capture("all", &[]).unwrap().geom.id, "portal");
        assert_eq!(chain.label(), Some("portal Screenshot"));
        chain.capture("all", &[]).unwrap();
        let seen = log.lock().unwrap_or_else(|err| err.into_inner()).clone();
        assert_eq!(
            seen,
            vec!["kwin", "kwin", "spectacle", "portal", "portal"],
            "the failed one is not asked twice in a row"
        );
    }

    #[test]
    fn every_backend_failing_twice_gives_one_error_naming_each() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut chain = ShotChain::from_routes(vec![
            (
                CaptureRouteId::Grim,
                Box::new(Script {
                    name: "grim",
                    fail: true,
                    log: log.clone(),
                }),
            ),
            (
                CaptureRouteId::PortalScreenshot,
                Box::new(Flaky {
                    name: "portal",
                    ok: 0,
                    log: log.clone(),
                }),
            ),
        ]);
        assert_eq!(
            chain.capture("all", &[]).unwrap_err(),
            "Can't capture the screen: grim: grim failed; portal Screenshot: portal timed out."
        );
        let seen = log.lock().unwrap_or_else(|err| err.into_inner()).clone();
        assert_eq!(seen, vec!["grim", "portal", "grim", "portal"]);
        assert_eq!(chain.label(), None);
    }

    #[test]
    fn an_installed_entry_only_needs_its_two_lines_checked() {
        assert_eq!(
            kwin_refused_message(
                Path::new("/usr/bin/nyx-agent"),
                Path::new("/usr/share/applications/nyx-agent.desktop"),
                true
            ),
            "Can't capture the screen: KDE refused the screenshot (KWin ScreenShot2: NoAuthorized), and Spectacle and the \
             Screenshot portal did not work either. Nyx Agent will not ask KWin again this session. \
             To fix it, make /usr/share/applications/nyx-agent.desktop contain the line \
             X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2 and an absolute \
             Exec=/usr/bin/nyx-agent, run kbuildsycoca6, then restart Nyx Agent. Do not take \
             another screenshot until then."
        );
    }

    #[test]
    fn desktop_entry_follows_the_install_prefix() {
        let home = Path::new("/home/user");
        assert_eq!(
            desktop_entry_for(Path::new("/usr/bin/nyx-agent"), Some(home)),
            PathBuf::from("/usr/share/applications/nyx-agent.desktop")
        );
        assert_eq!(
            desktop_entry_for(Path::new("/home/user/.local/bin/nyx-agent"), Some(home)),
            PathBuf::from("/home/user/.local/share/applications/nyx-agent.desktop")
        );
        assert_eq!(
            desktop_entry_for(
                Path::new("/home/user/NyxAgent/src-tauri/target/release/nyx-agent"),
                Some(home)
            ),
            PathBuf::from("/home/user/.local/share/applications/nyx-agent-dev.desktop")
        );
        assert_eq!(
            desktop_entry_for(Path::new("/opt/x/nyx-agent"), None),
            PathBuf::from("~/.local/share/applications/nyx-agent-dev.desktop")
        );
        assert_eq!(
            desktop_entry_for(Path::new("/home/user/.local/bin/nyx-hub"), Some(home)),
            PathBuf::from("/home/user/.local/share/applications/nyx-hub.desktop")
        );
    }
}
