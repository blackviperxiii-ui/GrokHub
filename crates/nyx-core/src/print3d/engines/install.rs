//! Install, check and remove the app's own copy of a slicer engine.
//!
//! Each install unpacks into a folder of its own and is started once.
//! `current.json`, written last, names the folder in use, so a download,
//! unpack or start that fails leaves the engine that worked before in place.
//!
//! A Windows setup program and Flatpak choose their own folder. Those count as
//! the app's own only when they weren't on the computer before.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model_download::{Control, Progress};
use crate::proc_util::{capture_cancellable, capture_within, command, CaptureOutcome, Captured};
use crate::runtime_download::{self as rd, ArchiveFormat, Fetch, Outcome};

use super::super::plate::Scratch;
use super::build;
use super::detect::{find_program, in_program_folders, Host, FLATPAK_USER_BIN};
use super::jobs::{End, Step};
use super::launch;
use super::release::{self, Target};
use super::{
    change_files, engine, engines_dir, headless_switch, orca_mark, remember_check, Engine,
    EngineId, Os, ORCA_SLICER,
};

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
    /// The release it came from; `None` from Flathub, which has only its newest.
    pub tag: Option<String>,
    pub program: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Current {
    tag: Option<String>,
    place: Place,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Place {
    /// `program` inside the folder `build` beside this file.
    Folder {
        build: String,
        program: PathBuf,
    },
    /// Where the maker's setup program put it.
    Setup {
        program: PathBuf,
    },
    Flatpak {
        id: String,
    },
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
    let program = match current.place {
        Place::Folder { build, program } => dir(config, engine(id)).join(build).join(program),
        Place::Setup { program } => program,
        Place::Flatpak { id } => flatpak_launcher(host, &id)?,
    };
    program.is_file().then_some(Mark {
        tag: current.tag,
        program,
    })
}

fn flatpak_launcher(host: &Host, id: &str) -> Option<PathBuf> {
    Some(host.home.as_ref()?.join(FLATPAK_USER_BIN).join(id))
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
    let custom = super::custom_path(config, id);
    let run = if host.os == Os::Linux && engine.linux_flatpak_only {
        install_flatpak(config, host, engine, ports, ctl, on)
    } else if let Some(key) = orca_key(id, host) {
        install_orca(config, host, key, ports, ctl, on)
    } else {
        install_release(config, host, engine, ports, ctl, on)
    };
    match run {
        // The copy just installed is the one to use, not a path that didn't
        // work. One chosen while it was installing stays.
        Ok(()) if custom.is_some() && custom == super::custom_path(config, id) => {
            match super::set_custom_path(config, host, id, "") {
                Ok(()) => End::Done,
                Err(why) => End::Failed(why),
            }
        }
        Ok(()) => End::Done,
        Err(end) => end,
    }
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
    let old = read_current(config, engine.id).and_then(|c| match c.place {
        Place::Folder { build, .. } => Some(build),
        _ => None,
    });
    if let Ok(_free) = change_files(engine.id) {
        drop_builds(&home, old.as_deref());
    }
    let part = rd::fetch_asset(&home, &asset, ports.fetch, ctl, &mut |p| {
        on(download_step(p))
    })
    .map_err(|o| download_end(engine, o))?;
    go_on(ctl)?;

    on(Step::Unpacking);
    if asset.format == "exe" {
        return install_setup(config, host, engine, ports, &part, on);
    }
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
            place: Place::Folder {
                build: build.clone(),
                program: program
                    .strip_prefix(&into)
                    .map_err(|e| e.to_string())?
                    .to_path_buf(),
            },
        };
        write_current(&home, &current)?;
        remember_check(config, host.os, engine.id, &program, health);
        Ok(())
    });
    if let Err(why) = ready {
        let _ = fs::remove_dir_all(&into);
        return Err(End::Failed(why));
    }
    // A slice that still runs the old build keeps it; the next install drops it.
    if let Ok(_free) = change_files(engine.id) {
        drop_builds(&home, Some(&build));
    }
    Ok(())
}

/// Run the maker's Windows setup program. It keeps to the folder an earlier
/// copy was registered in, so it is left to choose, and updates that in place.
fn install_setup(
    config: &Path,
    host: &Host,
    engine: &Engine,
    ports: &Ports,
    part: &Path,
    on: &dyn Fn(Step),
) -> Result<(), End> {
    let ours = managed(config, host, engine.id).map(|m| m.program);
    let had = in_program_folders(engine, host).is_some();
    let _free = change_files(engine.id).map_err(End::Failed)?;
    let setup = with_extension(part, "exe").map_err(End::Failed)?;
    let ran = run_setup(host, &setup, "/S", true);
    let _ = fs::remove_file(setup);
    ran.map_err(End::Failed)?;
    // An update stays where it was, whatever else the user installed since.
    let kept = ours.clone().filter(|p| p.is_file());
    let program = kept
        .or_else(|| in_program_folders(engine, host))
        .ok_or_else(|| {
            End::Failed(format!(
                "The {} setup finished, but the program isn't in the usual folders. \
             Choose it under \"Use a copy you already have\".",
                engine.name
            ))
        })?;
    if ours.is_some() || !had {
        let current = Current {
            tag: Some(engine.tag.to_string()),
            place: Place::Setup {
                program: program.clone(),
            },
        };
        write_current(&dir(config, engine), &current).map_err(End::Failed)?;
    }
    on(Step::Checking);
    check_in_place(config, host, engine, ports, &program)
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
        Progress::Part { .. } => Step::Downloading {
            done: 0,
            total: None,
        },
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
    if ORCA_SLICER.installed(config) {
        on(Step::Checking);
        let program = ORCA_SLICER.program_path(config);
        return check_in_place(config, host, engine, ports, &program);
    }
    // Asked before the download too, so it isn't wasted.
    drop(change_files(engine.id).map_err(End::Failed)?);
    // Unpacked and started elsewhere first, so a bad release never replaces
    // the copy the Slicer tab runs.
    let trial = dir(config, engine).join("trial");
    let program = ORCA_SLICER
        .download(&trial, key, ports.fetch, ctl, &mut |p| on(download_step(p)))
        .map_err(|o| download_end(engine, o))?;
    on(Step::Checking);
    let health = (ports.check)(engine.id, &program);
    let placed = started(engine, &health)
        .and_then(|()| change_files(engine.id))
        .and_then(|_free| replace(engine, &ORCA_SLICER.dir(&trial), &ORCA_SLICER.dir(config)));
    let _ = fs::remove_dir_all(&trial);
    placed.map_err(End::Failed)?;
    let program = ORCA_SLICER.program_path(config);
    remember_check(config, host.os, engine.id, &program, health);
    Ok(())
}

/// Move `new` to `live`, and put the old `live` back if that fails.
fn replace(engine: &Engine, new: &Path, live: &Path) -> Result<(), String> {
    let old = live.with_extension("old");
    let _ = fs::remove_dir_all(&old);
    let had = live.exists();
    if had {
        fs::rename(live, &old).map_err(|e| in_use(engine, "replace", &e))?;
    } else if let Some(parent) = live.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if let Err(e) = fs::rename(new, live) {
        if had {
            let _ = fs::rename(&old, live);
        }
        return Err(in_use(engine, "replace", &e));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

fn in_use(engine: &Engine, what: &str, e: &std::io::Error) -> String {
    let name = engine.name;
    format!("Couldn't {what} {name}. Close it, let any slice finish, and try again. ({e})")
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
    let launcher = flatpak_launcher(host, id).ok_or_else(|| failed("No home folder is set."))?;
    let ours = read_current(config, engine.id).is_some() || !launcher.is_file();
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
        &[
            "install",
            "--user",
            "--or-update",
            "--noninteractive",
            "-y",
            "flathub",
            id,
        ],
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
    if !launcher.is_file() {
        return Err(failed("Flatpak finished, but the program isn't there."));
    }
    if ours {
        let place = Place::Flatpak { id: id.into() };
        write_current(&dir(config, engine), &Current { tag: None, place }).map_err(End::Failed)?;
    }
    on(Step::Checking);
    check_in_place(config, host, engine, ports, &launcher)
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
        "dmg" => copy_from_disk_image(engine.name, engine.programs(Os::Macos), host, file, into)?,
        "msi" => {
            let file = with_extension(file, "msi")?;
            let args = format!(
                "/a \"{}\" /qn TARGETDIR=\"{}\"",
                file.display(),
                into.display()
            );
            let ran = run_setup(host, Path::new("msiexec.exe"), &args, false);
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
fn run_setup(host: &Host, program: &Path, args: &str, admin: bool) -> Result<(), String> {
    let verb = if admin { " -Verb RunAs" } else { "" };
    let script = format!(
        "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath $env:NYX_SETUP \
         -ArgumentList $env:NYX_SETUP_ARGS -Wait -PassThru{verb}; exit $p.ExitCode"
    );
    finish(
        command(host.tool("powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .env("NYX_SETUP", program)
            .env("NYX_SETUP_ARGS", args),
    )
}

/// Copy the app that holds one of `programs` out of a Mac disk image.
pub(crate) fn copy_from_disk_image(
    label: &str,
    programs: &[&str],
    host: &Host,
    image: &Path,
    into: &Path,
) -> Result<(), String> {
    // Inside this install's own folder, so one that was cut short leaves
    // nothing the next one trips over.
    let mount = into.join("mount");
    fs::create_dir_all(&mount).map_err(|e| e.to_string())?;
    let hdiutil = || command(host.tool("hdiutil"));
    let attach = |image: &Path| {
        finish(
            hdiutil()
                .args(["attach", "-nobrowse", "-readonly", "-noautoopen"])
                .arg("-mountpoint")
                .arg(&mount)
                .arg(image),
        )
    };
    // An image with a licence prompt waits for an answer; a plain copy of it
    // has no prompt.
    let plain = into.join("plain.cdr");
    let copied = attach(image)
        .or_else(|_| {
            finish(
                hdiutil()
                    .args(["convert", "-format", "UDTO", "-o"])
                    .arg(&plain)
                    .arg(image),
            )?;
            attach(&plain)
        })
        .and_then(|()| {
            let program = find_program(&mount, programs, 8)
                .ok_or_else(|| format!("{label} isn't in the maker's download."))?;
            let app = program
                .ancestors()
                .filter(|p| p.extension().is_some_and(|e| e == "app"))
                .last()
                .ok_or("There is no app in the maker's download.")?;
            let name = app.file_name().ok_or("That app has no name.")?;
            finish(command(host.tool("ditto")).arg(app).arg(into.join(name)))
        });
    let _ = finish(hdiutil().args(["detach", "-force"]).arg(&mount));
    let _ = fs::remove_file(&plain);
    let _ = fs::remove_dir(&mount);
    copied
}

/// Remove the app's own copy. Slicers found elsewhere are never touched.
pub fn remove(config: &Path, host: &Host, id: EngineId) -> Result<(), String> {
    let engine = engine(id);
    let _free = change_files(id)?;
    if id == EngineId::OrcaSlicer && orca_mark(config).is_some() {
        return discard(engine, &ORCA_SLICER.dir(config));
    }
    let Some(current) = read_current(config, id) else {
        return Ok(());
    };
    let home = dir(config, engine);
    match &current.place {
        Place::Folder { .. } => {}
        Place::Flatpak { id } if managed(config, host, engine.id).is_some() => {
            let flatpak =
                flatpak_program(host).ok_or("Flatpak isn't on this computer any more.")?;
            finish(command(flatpak).args(["uninstall", "--user", "--noninteractive", "-y", id]))?;
        }
        Place::Setup { program } if program.is_file() => {
            let folder = program.parent().ok_or("That program has no folder.")?;
            let uninstaller = folder.join("Uninstall.exe");
            if !uninstaller.is_file() {
                return Err(format!(
                    "{} has no uninstaller. Remove it in Windows Settings, under Apps.",
                    engine.name
                ));
            }
            // `_?=` keeps it in this process, so it is done when this returns.
            run_setup(
                host,
                &uninstaller,
                &format!("/S _?={}", folder.display()),
                true,
            )?;
        }
        Place::Flatpak { .. } | Place::Setup { .. } => {}
    }
    discard(engine, &home)
}

/// Rename, then delete: a program that is still running on Windows blocks the
/// rename, so it is never left half deleted.
fn discard(engine: &Engine, dir: &Path) -> Result<(), String> {
    let gone = dir.with_extension("removed");
    let _ = fs::remove_dir_all(&gone);
    fs::rename(dir, &gone).map_err(|e| in_use(engine, "remove", &e))?;
    let _ = fs::remove_dir_all(&gone);
    Ok(())
}

/// Start the program with its help option and read the version it reports.
pub fn check(id: EngineId, program: &Path) -> Health {
    check_on(Os::current().unwrap_or(Os::Linux), id, program)
}

pub(super) fn check_on(os: Os, id: EngineId, program: &Path) -> Health {
    let engine = engine(id);
    let creality = headless_switch(id, program).is_some();
    // Some leave a log in the folder they start in.
    let folder = Scratch::new().ok();
    let quiet = match (os, id) {
        (Os::Windows, _) if creality => Quiet::Creality,
        (Os::Windows, EngineId::OrcaSlicer) => Quiet::Orca,
        _ => Quiet::No,
    };
    let mut args: Vec<OsString> = match quiet {
        Quiet::No => engine.help.iter().map(OsString::from).collect(),
        Quiet::Orca => vec!["--info".into()],
        Quiet::Creality => vec![],
    };
    if let (true, Some(folder)) = (quiet != Quiet::No, &folder) {
        args.extend(["--datadir".into(), folder.0.clone().into()]);
    }
    let failed = |why: String| Health {
        ok: false,
        version: None,
        detail: Some(why),
    };
    let mut cmd = match launch::command_for(id, program, None, &args) {
        Ok(cmd) => cmd,
        Err(why) => return failed(why),
    };
    if let (None, Some(folder)) = (cmd.get_current_dir(), &folder) {
        cmd.current_dir(&folder.0);
    }
    let Some(out) = capture_within(&mut cmd, CHECK_TIMEOUT, OUTPUT_CAP) else {
        return failed("it couldn't be run, or didn't answer in time".into());
    };
    let mut health = match quiet {
        Quiet::No => read_check(engine, &out),
        Quiet::Creality if out.stderr.contains(CREALITY_ANSWER) => Health {
            ok: true,
            version: build::creality_version(program),
            detail: None,
        },
        Quiet::Orca if out.success => Health {
            ok: true,
            version: build::orca_version(program),
            detail: None,
        },
        Quiet::Orca | Quiet::Creality => failed(reason(&out)),
    };
    if creality && health.ok && health.version.is_none() {
        health.version = build::creality_version(program);
    }
    health
}

/// The start check that doesn't ask for help. On Windows OrcaSlicer and
/// Creality Print open a console window of their own to print their help, and
/// send it there instead of to the pipe.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Quiet {
    No,
    /// `--info` is an action of every release, so no window opens.
    Orca,
    /// `--cli` alone is refused in words.
    Creality,
}

const CREALITY_ANSWER: &str = "No CLI command was specified";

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

/// The first dotted number: `PrusaSlicer-2.9.8+linux` is `2.9.8`.
pub(crate) fn parse_version(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .map(|p| p.trim_matches('.'))
        .find(|p| p.contains('.') && !p.contains(".."))
        .map(String::from)
}
