//! Install, check and remove the app's own copy of a slicer engine.
//!
//! Each install unpacks into a folder of its own and is started once.
//! `current.json`, written last, names the folder in use, so a download,
//! unpack or start that fails leaves the engine that worked before in place.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model_download::{Control, Progress};
use crate::proc_util::{capture_cancellable, capture_within, command, CaptureOutcome, Captured};
use crate::runtime_download::{self as rd, ArchiveFormat, Fetch, Outcome};

use super::detect::{detect, find_program, Host, FLATPAK_USER_BIN};
use super::jobs::{End, Step};
use super::release::{self, Target};
use super::{engine, engines_dir, orca_mark, remember_check, Engine, EngineId, Os, ORCA_SLICER};

const CURRENT: &str = "current.json";
const OUTPUT_CAP: u64 = 256 * 1024;
/// An AppImage without FUSE unpacks itself before it answers.
const CHECK_TIMEOUT: Duration = Duration::from_secs(90);
/// Setup programs, disk images and Flatpak downloads.
const UNPACK_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const FLATHUB: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";

/// Whether the program started when asked for its help text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub ok: bool,
    pub version: Option<String>,
    /// Why it didn't start, in the program's own words where it gave any.
    pub detail: Option<String>,
}

/// The app's own copy of an engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// The release it came from; `None` from Flathub, which updates itself.
    pub tag: Option<String>,
    pub program: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Current {
    tag: Option<String>,
    /// The folder beside this file; `None` for a Flatpak.
    build: Option<String>,
    program: PathBuf,
}

fn dir(config: &Path, engine: &Engine) -> PathBuf {
    engines_dir(config).join(engine.name.replace(' ', "").to_ascii_lowercase())
}

fn read_current(config: &Path, id: EngineId) -> Option<Current> {
    let text = fs::read(dir(config, engine(id)).join(CURRENT)).ok()?;
    serde_json::from_slice(&text).ok()
}

pub fn managed(config: &Path, host: &Host, id: EngineId) -> Option<Mark> {
    if id == EngineId::OrcaSlicer {
        if let Some(mark) = orca_mark(config) {
            return Some(mark);
        }
    }
    let current = read_current(config, id)?;
    let program = match &current.build {
        Some(build) => dir(config, engine(id)).join(build).join(&current.program),
        None => host
            .home
            .as_ref()?
            .join(FLATPAK_USER_BIN)
            .join(&current.program),
    };
    program.is_file().then_some(Mark {
        tag: current.tag,
        program,
    })
}

/// What an install needs from outside: the release list, the file, and the
/// start check.
pub struct Ports<'a> {
    pub release: &'a dyn Fn(&str) -> Result<String, String>,
    pub fetch: &'a dyn Fetch,
    pub check: &'a dyn Fn(EngineId, &Path) -> Health,
    pub webkit_41: bool,
}

/// Download the maker's release and put it in use. Also how an update runs.
pub fn install(
    config: &Path,
    host: &Host,
    id: EngineId,
    ports: &Ports,
    ctl: &Control,
    on: &dyn Fn(Step),
) -> End {
    let engine = engine(id);
    let run = if host.os == Os::Linux && engine.linux_flatpak_only {
        install_flatpak(config, host, engine, ports, ctl, on)
    } else if let Some(key) = orca_key(id, host) {
        install_orca(config, host, key, ports, ctl, on)
    } else {
        install_release(config, host, engine, ports, ctl, on)
    };
    run.err().unwrap_or(End::Done)
}

fn failed(e: impl std::fmt::Display) -> End {
    End::Failed(e.to_string())
}

fn go_on(ctl: &Control) -> Result<(), End> {
    if ctl.cancelled() {
        return Err(End::Cancelled);
    }
    Ok(())
}

fn install_release(
    config: &Path,
    host: &Host,
    engine: &Engine,
    ports: &Ports,
    ctl: &Control,
    on: &dyn Fn(Step),
) -> Result<(), End> {
    on(Step::Resolving);
    let json = (ports.release)(&release::api_url(engine)).map_err(End::Failed)?;
    let target = Target {
        os: host.os,
        arm: host.arm,
        webkit_41: ports.webkit_41,
    };
    let asset = release::pick(engine, &json, target).map_err(End::Failed)?;
    go_on(ctl)?;

    let home = dir(config, engine);
    fs::create_dir_all(&home).map_err(failed)?;
    let old = read_current(config, engine.id).and_then(|c| c.build);
    drop_builds(&home, old.as_deref());
    let part = rd::fetch_asset(&home, &asset, ports.fetch, ctl, &mut |p| {
        on(download_step(p))
    })
    .map_err(|o| download_end(engine, o))?;
    go_on(ctl)?;

    on(Step::Unpacking);
    let build = format!("{}-{}", engine.version(), crate::now_ms());
    let into = home.join(&build);
    let placed = fs::create_dir_all(&into)
        .map_err(|e| e.to_string())
        .and_then(|()| unpack(engine, host, &asset.format, &part, &into));
    let _ = fs::remove_file(&part);
    let ready = placed.and_then(|program| {
        on(Step::Checking);
        let health = (ports.check)(engine.id, &program);
        started(engine, &health)?;
        let current = Current {
            tag: Some(engine.tag.to_string()),
            build: Some(build.clone()),
            program: program
                .strip_prefix(&into)
                .map_err(|e| e.to_string())?
                .to_path_buf(),
        };
        write_current(&home, &current)?;
        remember_check(config, host.os, engine.id, &program, health);
        Ok(())
    });
    if let Err(why) = ready {
        let _ = fs::remove_dir_all(&into);
        // A setup program may keep to its own folder; that copy is found there.
        if asset.format == "exe" && detect(engine, host).is_some() {
            return Ok(());
        }
        return Err(End::Failed(why));
    }
    drop_builds(&home, Some(&build));
    Ok(())
}

fn started(engine: &Engine, health: &Health) -> Result<(), String> {
    if health.ok {
        return Ok(());
    }
    let why = health.detail.as_deref().unwrap_or("it gave no reason");
    Err(format!("{} didn't start: {why}", engine.name))
}

/// Check a program that is already in place, and keep the answer for Settings.
fn check_in_place(
    config: &Path,
    host: &Host,
    engine: &Engine,
    ports: &Ports,
    program: &Path,
) -> Result<(), End> {
    let health = (ports.check)(engine.id, program);
    let started = started(engine, &health);
    remember_check(config, host.os, engine.id, program, health);
    started.map_err(End::Failed)
}

fn write_current(home: &Path, current: &Current) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(current).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&home.join(CURRENT), &bytes)
}

/// Delete every build folder but `keep`. One still running on Windows stays
/// until the next install.
fn drop_builds(home: &Path, keep: Option<&str>) {
    for entry in fs::read_dir(home).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() && Some(entry.file_name().to_string_lossy().as_ref()) != keep {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn download_step(p: Progress) -> Step {
    match p {
        Progress::Bytes { done, total } => Step::Downloading { done, total },
        Progress::Verifying => Step::Verifying,
    }
}

fn download_end(engine: &Engine, outcome: Outcome) -> End {
    match outcome {
        Outcome::Cancelled => End::Cancelled,
        Outcome::Failed(why) => End::Failed(why),
        Outcome::BadChecksum => End::Failed(format!(
            "The {} download didn't match the maker's checksum, so it was deleted. Try again.",
            engine.name
        )),
        Outcome::Done { .. } | Outcome::Paused { .. } => {
            End::Failed(format!("The {} download stopped.", engine.name))
        }
    }
}

/// OrcaSlicer builds are pinned by size and checksum where one exists, and
/// stay in the folder the Slicer tab runs them from.
fn orca_key(id: EngineId, host: &Host) -> Option<&'static str> {
    if id != EngineId::OrcaSlicer {
        return None;
    }
    match (host.os, host.arm) {
        (Os::Linux, false) => Some("linux-x86_64"),
        (Os::Linux, true) => Some("linux-aarch64"),
        (Os::Windows, false) => Some("windows-x86_64"),
        (Os::Windows, true) => Some("windows-aarch64"),
        (Os::Macos, _) => None,
    }
}

fn install_orca(
    config: &Path,
    host: &Host,
    key: &str,
    ports: &Ports,
    ctl: &Control,
    on: &dyn Fn(Step),
) -> Result<(), End> {
    let engine = engine(EngineId::OrcaSlicer);
    let program = ORCA_SLICER
        .download(config, key, ports.fetch, ctl, &mut |p| on(download_step(p)))
        .map_err(|o| download_end(engine, o))?;
    on(Step::Checking);
    check_in_place(config, host, engine, ports, &program)
}

fn install_flatpak(
    config: &Path,
    host: &Host,
    engine: &Engine,
    ports: &Ports,
    ctl: &Control,
    on: &dyn Fn(Step),
) -> Result<(), End> {
    crate::offline::refuse().map_err(End::Failed)?;
    let id = engine
        .flatpak
        .ok_or_else(|| failed("No Flatpak is known."))?;
    let flatpak = flatpak_program(host).ok_or_else(|| {
        End::Failed(format!(
            "The makers of {} publish it for Linux through Flathub, which needs Flatpak. \
             Install Flatpak, then try again.",
            engine.name
        ))
    })?;
    on(Step::Downloading {
        done: 0,
        total: None,
    });
    for args in [
        &[
            "remote-add",
            "--user",
            "--if-not-exists",
            "flathub",
            FLATHUB,
        ][..],
        &["install", "--user", "--noninteractive", "-y", "flathub", id],
    ] {
        let mut cmd = command(&flatpak);
        cmd.args(args);
        match capture_cancellable(&mut cmd, UNPACK_TIMEOUT, OUTPUT_CAP, || ctl.cancelled()) {
            CaptureOutcome::Completed(out) if out.success => {}
            CaptureOutcome::Completed(out) => return Err(End::Failed(reason(&out))),
            CaptureOutcome::Cancelled => return Err(End::Cancelled),
            CaptureOutcome::TimedOut => return Err(failed("Flatpak took too long.")),
            CaptureOutcome::SpawnFailed(why) => return Err(End::Failed(why)),
        }
    }
    let home = dir(config, engine);
    fs::create_dir_all(&home).map_err(failed)?;
    let current = Current {
        tag: None,
        build: None,
        program: id.into(),
    };
    write_current(&home, &current).map_err(End::Failed)?;
    on(Step::Checking);
    let program = managed(config, host, engine.id)
        .ok_or_else(|| failed("Flatpak finished, but the program isn't there."))?
        .program;
    check_in_place(config, host, engine, ports, &program)
}

fn flatpak_program(host: &Host) -> Option<PathBuf> {
    host.path
        .iter()
        .map(|d| d.join("flatpak"))
        .find(|p| p.is_file())
}

/// Put the maker's file into `into` and return the engine's program there.
fn unpack(
    engine: &Engine,
    host: &Host,
    format: &str,
    file: &Path,
    into: &Path,
) -> Result<PathBuf, String> {
    match format {
        "appimage" => {
            let app = into.join(format!("{}.AppImage", engine.name.replace(' ', "")));
            fs::copy(file, &app).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&app, fs::Permissions::from_mode(0o755))
                    .map_err(|e| e.to_string())?;
            }
            if engine.appimage.is_some() {
                return Ok(app);
            }
            // The engine is one file inside a larger app.
            finish(command(&app).arg("--appimage-extract").current_dir(into))?;
            let _ = fs::remove_file(&app);
        }
        "zip" => rd::extract_archive(file, ArchiveFormat::Zip, into)?,
        "dmg" => copy_from_disk_image(engine, file, into)?,
        "msi" => {
            let file = with_extension(file, "msi")?;
            let args = format!(
                "/a \"{}\" /qn TARGETDIR=\"{}\"",
                file.display(),
                into.display()
            );
            let ran = run_setup(Path::new("msiexec.exe"), &args, false);
            let _ = fs::remove_file(file);
            ran?;
        }
        "exe" => {
            let file = with_extension(file, "exe")?;
            // The folder comes last and unquoted, as NSIS setup programs expect.
            let ran = run_setup(&file, &format!("/S /D={}", into.display()), true);
            let _ = fs::remove_file(file);
            ran?;
        }
        other => return Err(format!("{other} files can't be unpacked.")),
    }
    find_program(into, engine.programs(host.os), 8)
        .ok_or_else(|| format!("{} isn't in the maker's download.", engine.name))
}

fn finish(cmd: &mut Command) -> Result<(), String> {
    match capture_within(cmd, UNPACK_TIMEOUT, OUTPUT_CAP) {
        Some(out) if out.success => Ok(()),
        Some(out) => Err(reason(&out)),
        None => Err("Unpacking didn't finish.".into()),
    }
}

fn with_extension(file: &Path, ext: &str) -> Result<PathBuf, String> {
    let to = file.with_extension(ext);
    fs::rename(file, &to).map_err(|e| e.to_string())?;
    Ok(to)
}

/// Run a Windows setup program to its end. `admin` shows Windows' own
/// permission prompt. Paths go through the environment, never the script.
fn run_setup(program: &Path, args: &str, admin: bool) -> Result<(), String> {
    let verb = if admin { " -Verb RunAs" } else { "" };
    let script = format!(
        "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath $env:NYX_SETUP \
         -ArgumentList $env:NYX_SETUP_ARGS -Wait -PassThru{verb}; exit $p.ExitCode"
    );
    finish(
        command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .env("NYX_SETUP", program)
            .env("NYX_SETUP_ARGS", args),
    )
}

fn copy_from_disk_image(engine: &Engine, image: &Path, into: &Path) -> Result<(), String> {
    let mount = into.with_extension("mount");
    fs::create_dir_all(&mount).map_err(|e| e.to_string())?;
    let copied = finish(
        command("/usr/bin/hdiutil")
            .args([
                "attach",
                "-nobrowse",
                "-readonly",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(&mount)
            .arg(image),
    )
    .and_then(|()| {
        let program = find_program(&mount, engine.programs(Os::Macos), 8)
            .ok_or_else(|| format!("{} isn't in the maker's download.", engine.name))?;
        let app = program
            .ancestors()
            .filter(|p| p.extension().is_some_and(|e| e == "app"))
            .last()
            .ok_or("There is no app in the maker's download.")?;
        let name = app.file_name().ok_or("That app has no name.")?;
        finish(command("/usr/bin/ditto").arg(app).arg(into.join(name)))
    });
    let _ = finish(
        command("/usr/bin/hdiutil")
            .args(["detach", "-force"])
            .arg(&mount),
    );
    let _ = fs::remove_dir(&mount);
    copied
}

/// Remove the app's own copy. Slicers found elsewhere are never touched.
pub fn remove(config: &Path, host: &Host, id: EngineId) -> Result<(), String> {
    let engine = engine(id);
    if id == EngineId::OrcaSlicer && orca_mark(config).is_some() {
        return discard(engine, &ORCA_SLICER.dir(config));
    }
    let Some(current) = read_current(config, id) else {
        return Ok(());
    };
    let home = dir(config, engine);
    match &current.build {
        None => {
            let flatpak =
                flatpak_program(host).ok_or("Flatpak isn't on this computer any more.")?;
            let id = engine.flatpak.ok_or("No Flatpak is known.")?;
            if managed(config, host, engine.id).is_some() {
                finish(command(flatpak).args([
                    "uninstall",
                    "--user",
                    "--noninteractive",
                    "-y",
                    id,
                ]))?;
            }
        }
        // A setup program also added shortcuts and an entry in Windows' app list.
        Some(build) => {
            let uninstaller = home.join(build).join("Uninstall.exe");
            if host.os == Os::Windows && uninstaller.is_file() {
                let args = format!("/S _?={}", home.join(build).display());
                run_setup(&uninstaller, &args, true)?;
            }
        }
    }
    discard(engine, &home)
}

/// Rename, then delete: a program that is still running on Windows blocks the
/// rename, so it is never left half deleted.
fn discard(engine: &Engine, dir: &Path) -> Result<(), String> {
    let gone = dir.with_extension("removed");
    let _ = fs::remove_dir_all(&gone);
    fs::rename(dir, &gone).map_err(|e| {
        format!(
            "Couldn't remove {}. Close it and try again. ({e})",
            engine.name
        )
    })?;
    let _ = fs::remove_dir_all(&gone);
    Ok(())
}

/// Start the program with its help option and read the version it reports.
pub fn check(id: EngineId, program: &Path) -> Health {
    let engine = engine(id);
    let mut cmd = command(program);
    cmd.arg(engine.help);
    if let Some(dir) = program.parent() {
        cmd.current_dir(dir);
        // CuraEngine's libraries sit beside it once it is out of its AppImage.
        if id == EngineId::CuraEngine && dir.ancestors().any(|d| d.ends_with("squashfs-root")) {
            cmd.env("LD_LIBRARY_PATH", dir);
        }
    }
    if is_appimage(program) && !can_mount_appimages() {
        cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1");
    }
    match capture_within(&mut cmd, CHECK_TIMEOUT, OUTPUT_CAP) {
        Some(out) => read_check(engine, &out),
        None => Health {
            ok: false,
            version: None,
            detail: Some("it couldn't be run, or didn't answer in time".into()),
        },
    }
}

pub(super) fn read_check(engine: &Engine, out: &Captured) -> Health {
    let text = format!("{}\n{}", out.stdout, out.stderr);
    let ok = out.success || text.to_ascii_lowercase().contains("usage:");
    let word = engine.programs(Os::Macos)[0].to_ascii_lowercase();
    Health {
        ok,
        version: text
            .lines()
            .filter(|l| {
                let l = l.to_ascii_lowercase();
                l.contains(&word) || l.contains("version")
            })
            .find_map(parse_version),
        detail: (!ok).then(|| reason(out)),
    }
}

fn reason(out: &Captured) -> String {
    let line = |s: &str| {
        s.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(String::from)
    };
    line(&out.stderr)
        .or_else(|| line(&out.stdout))
        .map(|l| l.chars().take(300).collect())
        .unwrap_or_else(|| match out.code {
            Some(code) => format!("it stopped with code {code}"),
            None => "it was stopped by the system".into(),
        })
}

/// AppImages carry `AI` at byte 8.
fn is_appimage(path: &Path) -> bool {
    let mut head = [0u8; 10];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok_and(|()| &head[8..] == b"AI")
}

fn can_mount_appimages() -> bool {
    Path::new("/dev/fuse").exists() && rd::system_lib_found("libfuse.so.2")
}

/// The first dotted number: `PrusaSlicer-2.9.8+linux` is `2.9.8`.
pub(super) fn parse_version(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .map(|p| p.trim_matches('.'))
        .find(|p| p.contains('.') && !p.contains(".."))
        .map(String::from)
}
