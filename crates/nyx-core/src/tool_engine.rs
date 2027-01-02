//! A pinned helper program beside llama.cpp in `{config}/bin/<name>`: the
//! speech engine (sherpa-onnx) and the image engine (stable-diffusion.cpp).
//! Same rules as the llama.cpp download: a pinned size and SHA-256 per OS,
//! a resumable `.part`, a safe extract, and a version mark written last, so
//! a half-finished install never counts.

use std::fs;
use std::path::{Path, PathBuf};

use crate::model_download::{Control, Progress};
use crate::print3d::engines::{detect::Host, install::copy_from_disk_image};
use crate::runtime_download::{self as rd, Fetch, Outcome, PlatformAsset};

/// One build for one platform key (`linux-x86_64`).
pub struct Build {
    pub key: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    /// `tar.bz2`, `zip`, `appimage`, or `dmg` for a Mac disk image.
    pub format: &'static str,
}

pub struct Tool {
    /// The folder under `{config}/bin`.
    pub name: &'static str,
    pub version: &'static str,
    /// The program's path inside the folder, without `.exe`.
    pub program: &'static str,
    /// The archive wraps everything in one top folder (sherpa-onnx) rather
    /// than holding the files flat (stable-diffusion.cpp).
    pub one_top_folder: bool,
    pub builds: &'static [Build],
}

const MARK: &str = "version.txt";
/// A Mac disk image, which only [`Tool`] installs unpack.
pub(crate) const DISK_IMAGE: &str = "dmg";

/// One first-use install at a time, so two callers share one download.
static FIRST_USE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The program a specialty model runs in: the speech engine for a speech
/// model, the picture engine for a picture model. Chat models run in
/// llama.cpp, which has its own setup, so they have none here.
pub fn engine_for(kind: crate::local_setup::ModelKind) -> Option<&'static Tool> {
    use crate::local_setup::ModelKind as K;
    match kind {
        K::SpeechToText | K::TextToSpeech => Some(&crate::voice_engine::SHERPA),
        K::Image => Some(&crate::image_engine::SD_CPP),
        _ => None,
    }
}

/// Whether a model of `kind` has an engine on platform `key`. The picture
/// guard is of no use without the picture engine.
pub fn runs_on(kind: crate::local_setup::ModelKind, key: Option<&str>) -> bool {
    use crate::local_setup::ModelKind as K;
    let tool = match kind {
        K::ImageGuard => Some(&crate::image_engine::SD_CPP),
        other => engine_for(other),
    };
    tool.is_none_or(|t| key.is_some_and(|k| t.builds.iter().any(|b| b.key == k)))
}

/// The engine a model of `kind` needs when it is missing here and can be
/// downloaded.
pub fn missing_engine(
    config_dir: &Path,
    kind: crate::local_setup::ModelKind,
) -> Option<&'static Tool> {
    engine_for(kind).filter(|t| t.host_asset().is_some() && !t.installed(config_dir))
}

/// The managed out-of-process OrcaSlicer CLI helper tool.
pub fn orca_slicer() -> &'static Tool {
    &crate::print3d::slicer::ORCA_SLICER
}

/// The managed out-of-process OpenSCAD CLI helper tool.
pub fn openscad() -> &'static Tool {
    &crate::print3d::cad::OPENSCAD
}

/// The managed out-of-process UVtoolsCmd CLI helper tool.
pub fn uvtools() -> &'static Tool {
    &crate::print3d::uvtools::UVTOOLS
}

impl Tool {
    pub fn asset_for(&self, key: &str) -> Option<PlatformAsset> {
        self.builds
            .iter()
            .find(|b| b.key == key)
            .map(|b| PlatformAsset {
                url: b.url.into(),
                size: b.size,
                sha256: b.sha256.into(),
                format: b.format.into(),
                version: None,
            })
    }

    pub fn dir(&self, config_dir: &Path) -> PathBuf {
        rd::bin_dir(config_dir).join(self.name)
    }

    /// The program inside the folder, with `.exe` on Windows.
    fn program_rel(&self) -> PathBuf {
        let p = PathBuf::from(self.program);
        if cfg!(windows) {
            p.with_extension("exe")
        } else {
            p
        }
    }

    /// The installed program: in the folder, or inside the Mac app there.
    pub fn program_path(&self, config_dir: &Path) -> PathBuf {
        let dir = self.dir(config_dir);
        let program = self.program_rel();
        let direct = dir.join(&program);
        if direct.is_file() {
            return direct;
        }
        in_mac_app(&dir, self.program).unwrap_or(direct)
    }

    /// The pinned build is unpacked and marked with this version.
    pub fn installed(&self, config_dir: &Path) -> bool {
        self.program_path(config_dir).is_file()
            && fs::read_to_string(self.dir(config_dir).join(MARK))
                .is_ok_and(|v| v.trim() == self.version)
    }

    /// Download, check and unpack the build for `key`; a no-op once installed.
    pub fn download(
        &self,
        config_dir: &Path,
        key: &str,
        fetch: &dyn Fetch,
        ctl: &Control,
        on: &mut dyn FnMut(Progress),
    ) -> Result<PathBuf, Outcome> {
        if self.installed(config_dir) {
            return Ok(self.program_path(config_dir));
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(fake) = fake::current() {
            return self.install(config_dir, &fake.asset, &*fake, ctl, on);
        }
        let Some(asset) = self.asset_for(key) else {
            return Err(Outcome::Failed(format!(
                "{} has no build for this computer.",
                self.name
            )));
        };
        self.install(config_dir, &asset, fetch, ctl, on)
    }

    pub(crate) fn install(
        &self,
        config_dir: &Path,
        asset: &PlatformAsset,
        fetch: &dyn Fetch,
        ctl: &Control,
        on: &mut dyn FnMut(Progress),
    ) -> Result<PathBuf, Outcome> {
        self.install_on(config_dir, asset, fetch, ctl, on, Host::current)
    }

    /// The pinned build for this computer, downloaded the first time it is
    /// needed. `label` names the tool in what the person reads.
    pub fn install_on_first_use(
        &self,
        config_dir: &Path,
        label: &str,
        fetch: &dyn Fetch,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<PathBuf, String> {
        let _one = FIRST_USE.lock().unwrap_or_else(|e| e.into_inner());
        if self.installed(config_dir) {
            return Ok(self.program_path(config_dir));
        }
        #[cfg(any(test, feature = "test-support"))]
        let fake = fake::current();
        #[cfg(any(test, feature = "test-support"))]
        let (pinned, fetch): (Option<PlatformAsset>, &dyn Fetch) = match &fake {
            Some(fake) => (Some(fake.asset.clone()), &**fake),
            None => (self.host_asset(), fetch),
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let pinned = self.host_asset();
        let asset = pinned.ok_or_else(|| format!("{label} has no download for this computer."))?;
        crate::offline::refuse()?;
        let ctl = Control::default();
        let mut on = |_| {
            if cancelled() {
                ctl.cancel();
            }
        };
        self.install(config_dir, &asset, fetch, &ctl, &mut on)
            .map_err(|out| match out {
                Outcome::Failed(why) => {
                    format!("Couldn't install {label}. {}.", why.trim_end_matches('.'))
                }
                Outcome::BadChecksum => format!(
                    "The {label} download didn't match its checksum, so it was deleted. Try again."
                ),
                Outcome::Cancelled => format!("The {label} install was cancelled."),
                Outcome::Done { .. } | Outcome::Paused { .. } => {
                    format!("The {label} download stopped.")
                }
            })
    }

    /// The build pinned for this computer.
    pub fn host_asset(&self) -> Option<PlatformAsset> {
        self.asset_for(rd::platform_key()?)
    }

    fn install_on(
        &self,
        config_dir: &Path,
        asset: &PlatformAsset,
        fetch: &dyn Fetch,
        ctl: &Control,
        on: &mut dyn FnMut(Progress),
        host: impl FnOnce() -> Option<Host>,
    ) -> Result<PathBuf, Outcome> {
        let fail = |e: String| Outcome::Failed(format!("Couldn't set up {}: {e}", self.name));
        let bin = rd::bin_dir(config_dir);
        fs::create_dir_all(&bin).map_err(|e| fail(e.to_string()))?;
        let part = rd::fetch_asset(&bin, asset, fetch, ctl, on)?;
        let dest = self.dir(config_dir);
        let staging = dest.with_extension("new");
        let _ = fs::remove_dir_all(&staging);
        if asset.format == DISK_IMAGE {
            let copied = host()
                .ok_or_else(|| "disk images open only on a Mac".to_string())
                .and_then(|host| {
                    copy_from_disk_image(self.name, &[self.program], &host, &part, &staging)
                })
                .and_then(|()| {
                    in_mac_app(&staging, self.program)
                        .map(|_| ())
                        .ok_or_else(|| format!("{} is missing from the disk image", self.program))
                });
            let _ = fs::remove_file(&part);
            if let Err(e) = copied {
                let _ = fs::remove_dir_all(&staging);
                return Err(fail(e));
            }
            // The copy keeps the app's own modes, which its signature covers.
            let _ = fs::remove_dir_all(&dest);
            fs::rename(&staging, &dest).map_err(|e| fail(e.to_string()))?;
            fs::write(dest.join(MARK), self.version).map_err(|e| fail(e.to_string()))?;
            return Ok(self.program_path(config_dir));
        }
        let fmt = asset
            .archive_format()
            .ok_or_else(|| fail("archive".into()))?;
        let program = self.program_rel();
        let root = if fmt == rd::ArchiveFormat::AppImage {
            let target = staging.join(&program);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| fail(e.to_string()))?;
            }
            fs::copy(&part, &target).map_err(|e| fail(e.to_string()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&target, fs::Permissions::from_mode(0o755))
                    .map_err(|e| fail(e.to_string()))?;
            }
            staging.clone()
        } else {
            rd::extract_archive(&part, fmt, &staging).map_err(fail)?;
            if self.one_top_folder {
                only_dir(&staging).ok_or_else(|| fail("unexpected archive layout".into()))?
            } else {
                staging.clone()
            }
        };
        if !root.join(&program).is_file() && in_mac_app(&root, self.program).is_none() {
            let _ = fs::remove_dir_all(&staging);
            return Err(fail(format!(
                "{} is missing from the archive",
                program.display()
            )));
        }
        let _ = fs::remove_dir_all(&dest);
        fs::rename(&root, &dest).map_err(|e| fail(e.to_string()))?;
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_file(&part);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(dir) = self.program_path(config_dir).parent() {
                for e in fs::read_dir(dir).into_iter().flatten().flatten() {
                    let p = e.path();
                    // Programs only: a library keeps its mode.
                    if p.extension().is_none() && p.is_file() {
                        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o755));
                    }
                }
            }
        }
        fs::write(dest.join(MARK), self.version).map_err(|e| fail(e.to_string()))?;
        Ok(self.program_path(config_dir))
    }
}

/// `name` inside the one Mac app in `dir`: `UVtools.app/Contents/MacOS/UVtoolsCmd`.
/// Mac builds spell the name their own way (`OpenSCAD`).
fn in_mac_app(dir: &Path, name: &str) -> Option<PathBuf> {
    let app = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app") && p.is_dir())?;
    fs::read_dir(app.join("Contents").join("MacOS"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
                && p.is_file()
        })
}

fn only_dir(dir: &Path) -> Option<PathBuf> {
    let mut it = fs::read_dir(dir).ok()?.flatten();
    let first = it.next()?.path();
    (it.next().is_none() && first.is_dir()).then_some(first)
}

/// Tests only: a stand-in for the pinned build and its server.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use std::cell::RefCell;
    use std::io::Cursor;
    use std::rc::Rc;

    use super::{Fetch, PlatformAsset};
    use crate::model_download as md;

    pub struct Served {
        pub(super) asset: PlatformAsset,
        body: Vec<u8>,
        urls: RefCell<Vec<String>>,
    }

    impl Fetch for Served {
        fn open(&self, url: &str, _offset: u64) -> Result<md::Opened, String> {
            self.urls.borrow_mut().push(url.to_string());
            let len = self.body.len() as u64;
            Ok((Box::new(Cursor::new(self.body.clone())), 0, Some(len)))
        }
    }

    thread_local! {
        static CURRENT: RefCell<Option<Rc<Served>>> = const { RefCell::new(None) };
    }

    pub(super) fn current() -> Option<Rc<Served>> {
        CURRENT.with(|c| c.borrow().clone())
    }

    /// Downloads and first-use installs on this thread get `program` as a one-file AppImage,
    /// until dropped.
    pub struct Serve(Rc<Served>);

    impl Serve {
        pub fn program(url: &str, program: &[u8]) -> Self {
            let served = Rc::new(Served {
                asset: PlatformAsset {
                    url: url.into(),
                    size: program.len() as u64,
                    sha256: md::sha256_hex(program),
                    format: "appimage".into(),
                    version: None,
                },
                body: program.to_vec(),
                urls: RefCell::default(),
            });
            CURRENT.with(|c| *c.borrow_mut() = Some(served.clone()));
            Self(served)
        }

        /// Every address asked for so far.
        pub fn urls(&self) -> Vec<String> {
            self.0.urls.borrow().clone()
        }
    }

    impl Drop for Serve {
        fn drop(&mut self) {
            CURRENT.with(|c| *c.borrow_mut() = None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_download as md;
    use std::io::{Cursor, Write as _};

    struct Served(Vec<u8>);
    impl Fetch for Served {
        fn open(&self, _url: &str, offset: u64) -> Result<md::Opened, String> {
            let b = self.0[offset as usize..].to_vec();
            Ok((Box::new(Cursor::new(b)), offset, Some(self.0.len() as u64)))
        }
    }

    fn exe(name: &str) -> String {
        if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.into()
        }
    }

    fn tar_bz2(files: &[(String, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, body) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(&mut h, path, *body).unwrap();
        }
        let raw = tar.into_inner().unwrap();
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        bz.write_all(&raw).unwrap();
        bz.finish().unwrap()
    }

    fn zip(files: &[(String, &[u8])]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, body) in files {
            z.start_file(path.as_str(), zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(body).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    fn asset(body: &[u8], format: &str) -> PlatformAsset {
        PlatformAsset {
            url: format!("https://github.com/acme/tool/releases/download/v1/t.{format}"),
            size: body.len() as u64,
            sha256: md::sha256_hex(body),
            format: format.into(),
            version: None,
        }
    }

    fn tmp(label: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("grokhub-tool-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_speech_or_picture_model_has_its_engine_and_a_chat_one_has_none() {
        use crate::local_setup::ModelKind as K;
        let name = |k| engine_for(k).map(|t| t.name);
        assert_eq!(name(K::SpeechToText), Some("sherpa-onnx"));
        assert_eq!(name(K::Image), Some("sd-cpp"));
        for k in [K::Chat, K::Drafter, K::ImageGuard] {
            assert_eq!(name(k), None, "{k:?}");
        }
    }

    #[test]
    fn a_tar_bz2_with_one_top_folder_unpacks_keeping_bin_and_lib() {
        let tool = Tool {
            name: "speech",
            version: "v1",
            program: "bin/speak",
            one_top_folder: true,
            builds: &[],
        };
        let cfg = tmp("bz2");
        let body = tar_bz2(&[
            (format!("speech-v1-x/bin/{}", exe("speak")), b"bin"),
            ("speech-v1-x/lib/libonnxruntime.so".into(), b"lib"),
        ]);
        let a = asset(&body, "tar.bz2");
        let got = tool
            .install(
                &cfg,
                &a,
                &Served(body.clone()),
                &Control::default(),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(got, tool.program_path(&cfg));
        assert!(tool.installed(&cfg));
        assert!(tool.dir(&cfg).join("lib/libonnxruntime.so").is_file());
        assert!(!tool.dir(&cfg).with_extension("new").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&got).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
        // A wrong pin leaves nothing usable.
        let bad = PlatformAsset {
            sha256: "0".repeat(64),
            ..a
        };
        let other = cfg.join("other");
        assert_eq!(
            tool.install(
                &other,
                &bad,
                &Served(body),
                &Control::default(),
                &mut |_| {}
            ),
            Err(Outcome::BadChecksum)
        );
        assert!(!tool.installed(&other));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_flat_zip_unpacks_in_place_and_one_without_the_program_is_refused() {
        let tool = Tool {
            name: "images",
            version: "v2",
            program: "draw",
            one_top_folder: false,
            builds: &[],
        };
        let cfg = tmp("zip");
        let body = zip(&[(exe("draw"), b"bin"), ("libdraw.so".into(), b"lib")]);
        tool.install(
            &cfg,
            &asset(&body, "zip"),
            &Served(body),
            &Control::default(),
            &mut |_| {},
        )
        .unwrap();
        assert!(tool.installed(&cfg));
        assert!(tool.dir(&cfg).join("libdraw.so").is_file());
        let other = cfg.join("other");
        let empty = zip(&[("readme.txt".into(), b"hi")]);
        let out = tool.install(
            &other,
            &asset(&empty, "zip"),
            &Served(empty),
            &Control::default(),
            &mut |_| {},
        );
        assert!(
            matches!(out, Err(Outcome::Failed(ref e)) if e.contains("missing")),
            "{out:?}"
        );
        assert!(!tool.installed(&other));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn an_appimage_installs_executable_and_refuses_bad_checksum() {
        let tool = Tool {
            name: "slicer-test",
            version: "v1.0",
            program: "orca-slicer",
            one_top_folder: true,
            builds: &[],
        };
        let cfg = tmp("appimage");
        let body = b"#!/bin/sh\necho ok\n".to_vec();
        let a = asset(&body, "appimage");
        let got = tool
            .install(
                &cfg,
                &a,
                &Served(body.clone()),
                &Control::default(),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(got, tool.program_path(&cfg));
        assert!(tool.installed(&cfg));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&got).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
        let bad = PlatformAsset {
            sha256: "0".repeat(64),
            ..a
        };
        let other = cfg.join("other");
        assert_eq!(
            tool.install(
                &other,
                &bad,
                &Served(body),
                &Control::default(),
                &mut |_| {}
            ),
            Err(Outcome::BadChecksum)
        );
        assert!(!tool.installed(&other));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[cfg(unix)]
    #[test]
    fn openscad_installs_from_a_mac_disk_image() {
        use crate::print3d::engines::Os;
        use std::os::unix::fs::PermissionsExt;
        let cfg = tmp("dmg");
        let tools = cfg.join("tools");
        fs::create_dir_all(&tools).unwrap();
        for (name, body) in [
            (
                "hdiutil",
                "case \"$1\" in\nattach) mkdir -p \"$6/OpenSCAD.app/Contents/MacOS\"; echo bin > \"$6/OpenSCAD.app/Contents/MacOS/OpenSCAD\";;\ndetach) rm -rf \"$3/OpenSCAD.app\";;\nesac\n",
            ),
            ("ditto", "cp -R \"$1\" \"$2\"\n"),
        ] {
            let path = tools.join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let host = Host {
            os: Os::Macos,
            arm: true,
            home: None,
            path: Vec::new(),
            roots: Vec::new(),
            flatpak: Vec::new(),
            tools: Some(tools),
        };
        let body = b"image".to_vec();
        let got = openscad()
            .install_on(
                &cfg,
                &asset(&body, "dmg"),
                &Served(body),
                &Control::default(),
                &mut |_| {},
                || Some(host),
            )
            .unwrap();
        assert_eq!(
            got,
            cfg.join("bin/openscad/OpenSCAD.app/Contents/MacOS/OpenSCAD")
        );
        assert!(openscad().installed(&cfg));
        assert_eq!(fs::read_dir(cfg.join("bin")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&cfg);
    }

    #[cfg(unix)]
    #[test]
    fn uvtools_installs_from_the_mac_zip_layout() {
        let cfg = tmp("maczip");
        let inside = "UVtools.app/Contents/MacOS/UVtoolsCmd";
        let body = zip(&[(inside.into(), b"bin")]);
        let got = uvtools()
            .install(
                &cfg,
                &asset(&body, "zip"),
                &Served(body),
                &Control::default(),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(got, cfg.join("bin/uvtools").join(inside));
        assert!(crate::print3d::uvtools_installed(&cfg));
        assert_eq!(crate::print3d::find_uvtools(&cfg).unwrap().path, got);
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_first_use_install_downloads_once_and_explains_failures() {
        struct Down;
        impl Fetch for Down {
            fn open(&self, _: &str, _: u64) -> Result<md::Opened, String> {
                Err("no network".into())
            }
        }
        let cfg = tmp("first");
        let tool = Tool {
            name: "first",
            version: "v1",
            program: "run",
            one_top_folder: false,
            builds: &[],
        };
        assert_eq!(
            tool.install_on_first_use(&cfg, "First", &Down, &|| false),
            Err("First has no download for this computer.".into())
        );
        let served = fake::Serve::program("https://github.com/acme/run", b"bin");
        assert_eq!(
            tool.install_on_first_use(&cfg, "First", &Down, &|| true),
            Err("The First install was cancelled.".into())
        );
        for _ in 0..2 {
            let got = tool.install_on_first_use(&cfg, "First", &Down, &|| false);
            assert_eq!(got, Ok(cfg.join("bin/first").join(exe("run"))));
        }
        assert_eq!(served.urls().len(), 2);
        let _ = fs::remove_dir_all(&cfg);
    }
}
