use std::fs;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::detect::{detect, Host};
use super::install::{self, Health, Ports};
use super::jobs::{End, JobView, Jobs, Step};
use super::release::{pick, Target};
use super::*;
use crate::model_download::{sha256_hex, Control, Opened};
use crate::proc_util::Captured;
use crate::runtime_download::Fetch;

use EngineId::*;

struct Tmp(PathBuf);

impl Tmp {
    fn new(label: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let d =
            std::env::temp_dir().join(format!("nyx-engines-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Self(d)
    }
    fn file(&self, rel: &str) -> PathBuf {
        let p = self.0.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, rel).unwrap();
        p
    }
    fn host(&self, os: Os) -> Host {
        Host {
            os,
            arm: false,
            home: Some(self.0.join("home")),
            path: vec![self.0.join("bin-path")],
            roots: vec![self.0.join("apps")],
            flatpak: vec![self.0.join("flatpak")],
            tools: Some(self.0.join("tools")),
        }
    }
    fn config(&self) -> PathBuf {
        self.0.join("config")
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn view(config: &Path, host: &Host, id: EngineId) -> EngineView {
    list(config, host).into_iter().find(|v| v.id == id).unwrap()
}

#[test]
fn all_five_engines_are_listed_with_their_licence_and_source() {
    let rows: Vec<_> = ENGINES
        .iter()
        .map(|e| (e.name, e.licence, e.source_url, e.version()))
        .collect();
    let gh = "https://github.com/";
    let row = |name, repo: &str, v: &str| (name, "AGPL-3.0", format!("{gh}{repo}"), v.to_string());
    let want = [
        row("OrcaSlicer", "OrcaSlicer/OrcaSlicer", "2.5.4"),
        row("Creality Print", "CrealityOfficial/CrealityPrint", "8.0.0"),
        row("PrusaSlicer", "prusa3d/PrusaSlicer", "2.9.8"),
        row("Bambu Studio", "bambulab/BambuStudio", "02.09.02.65"),
        row("CuraEngine", "Ultimaker/CuraEngine", "5.14.1"),
    ];
    assert_eq!(rows.len(), 5);
    for (got, want) in rows.iter().zip(&want) {
        assert_eq!((got.0, got.1, got.2.to_string(), got.3.clone()), *want);
    }
}

#[test]
fn creality_print_is_the_default_until_another_engine_is_chosen() {
    assert_eq!(EngineId::default(), CrealityPrint);
    let t = Tmp::new("default");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let defaults = |config: &Path| -> Vec<EngineId> {
        list(config, &host)
            .iter()
            .filter(|v| v.default)
            .map(|v| v.id)
            .collect()
    };
    assert_eq!(defaults(&config), [CrealityPrint]);
    assert_eq!(ENGINES[CrealityPrint as usize].id, CrealityPrint);

    set_default(&config, PrusaSlicer).unwrap();
    assert_eq!(defaults(&config), [PrusaSlicer]);
    assert_eq!(default_engine(&config), PrusaSlicer);

    set_default(&config, OrcaSlicer).unwrap();
    assert_eq!(default_engine(&config), OrcaSlicer);

    fs::write(config.join("slicer-engines.json"), "not json").unwrap();
    assert_eq!(default_engine(&config), CrealityPrint);
}

#[test]
fn an_unasked_orca_or_creality_default_becomes_creality_print() {
    let t = Tmp::new("legacy-default");
    let (config, host) = (t.config(), t.host(Os::Linux));
    fs::create_dir_all(&config).unwrap();
    let file = config.join("slicer-engines.json");
    fs::write(
        &file,
        r#"{"default":"creality-print","custom":{},"checked":{}}"#,
    )
    .unwrap();
    assert_eq!(default_engine(&config), CrealityPrint);

    fs::write(&file, r#"{"default":"orca-slicer"}"#).unwrap();
    assert_eq!(default_engine(&config), CrealityPrint);

    fs::write(&file, r#"{"default":"bambu-studio"}"#).unwrap();
    assert_eq!(default_engine(&config), BambuStudio);
    set_custom_path(&config, &host, OrcaSlicer, "").unwrap();
    assert_eq!(default_engine(&config), BambuStudio);

    set_default(&config, OrcaSlicer).unwrap();
    set_custom_path(&config, &host, CrealityPrint, "").unwrap();
    assert_eq!(default_engine(&config), OrcaSlicer);

    set_default(&config, CrealityPrint).unwrap();
    set_custom_path(&config, &host, OrcaSlicer, "").unwrap();
    assert_eq!(default_engine(&config), CrealityPrint);
}

#[test]
fn a_silent_orca_chosen_migrates_to_creality_print_once() {
    let t = Tmp::new("silent-orca");
    let config = t.config();
    fs::create_dir_all(&config).unwrap();
    let file = config.join("slicer-engines.json");
    // Old builds wrote OrcaSlicer into `chosen` when nobody asked.
    fs::write(
        &file,
        r#"{"chosen":"orca-slicer","custom":{},"checked":{}}"#,
    )
    .unwrap();
    assert_eq!(default_engine(&config), CrealityPrint);
    let saved = fs::read_to_string(&file).unwrap();
    assert!(
        !saved.contains("orca-slicer"),
        "upgrade clears the silent Orca chosen: {saved}"
    );
    assert!(!saved.contains("defaultAsked"));
    assert_eq!(default_engine(&config), CrealityPrint);
}

#[test]
fn an_orca_default_set_after_creality_default_sticks() {
    let t = Tmp::new("asked-orca");
    let config = t.config();
    assert_eq!(default_engine(&config), CrealityPrint);

    set_default(&config, OrcaSlicer).unwrap();
    assert_eq!(default_engine(&config), OrcaSlicer);

    let saved = fs::read_to_string(config.join("slicer-engines.json")).unwrap();
    assert!(
        saved.contains("\"defaultAsked\": true") || saved.contains("\"defaultAsked\":true"),
        "explicit pick is marked so upgrades keep it: {saved}"
    );
    assert!(saved.contains("orca-slicer"));
    assert_eq!(default_engine(&config), OrcaSlicer);
}

#[test]
fn choosing_a_default_keeps_the_custom_path() {
    let t = Tmp::new("keep");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let mine = t.file("mine/slicer");
    set_custom_path(&config, &host, BambuStudio, mine.to_str().unwrap()).unwrap();
    set_default(&config, BambuStudio).unwrap();
    assert_eq!(view(&config, &host, BambuStudio).path, Some(mine));
}

#[test]
fn nothing_is_found_on_an_empty_computer() {
    let t = Tmp::new("empty");
    for os in [Os::Linux, Os::Macos, Os::Windows] {
        for v in list(&t.config(), &t.host(os)) {
            assert_eq!(
                (v.origin, v.path, v.version, v.size),
                (None, None, None, None)
            );
            assert!(!v.update && !v.custom_missing);
        }
    }
}

#[test]
fn finds_each_engine_where_its_installer_puts_it() {
    let cases = [
        (
            Os::Linux,
            CrealityPrint,
            "home/Applications/CrealityPrint-V7.3.3-x86_64-Release.AppImage",
        ),
        (
            Os::Linux,
            CrealityPrint,
            "apps/CrealityPrint/bin/CrealityPrint",
        ),
        (Os::Linux, PrusaSlicer, "bin-path/prusa-slicer"),
        (Os::Linux, PrusaSlicer, "flatpak/com.prusa3d.PrusaSlicer"),
        (Os::Linux, BambuStudio, "flatpak/com.bambulab.BambuStudio"),
        (
            Os::Linux,
            BambuStudio,
            "home/.local/bin/Bambu_Studio_ubuntu-24.04.AppImage",
        ),
        (Os::Linux, CuraEngine, "bin-path/CuraEngine"),
        (
            Os::Linux,
            OrcaSlicer,
            "home/Applications/OrcaSlicer_Linux_V2.5.4.AppImage",
        ),
        (
            Os::Macos,
            CrealityPrint,
            "apps/Creality Print.app/Contents/MacOS/CrealityPrint",
        ),
        (
            Os::Macos,
            PrusaSlicer,
            "apps/Original Prusa Drivers/PrusaSlicer.app/Contents/MacOS/PrusaSlicer",
        ),
        (
            Os::Macos,
            BambuStudio,
            "apps/BambuStudio.app/Contents/MacOS/BambuStudio",
        ),
        (
            Os::Macos,
            CuraEngine,
            "apps/UltiMaker Cura.app/Contents/Frameworks/CuraEngine",
        ),
        (
            Os::Macos,
            OrcaSlicer,
            "apps/OrcaSlicer.app/Contents/MacOS/OrcaSlicer",
        ),
        (
            Os::Windows,
            CrealityPrint,
            "apps/Creality/Creality Print 7.0/CrealityPrint.exe",
        ),
        (
            Os::Windows,
            PrusaSlicer,
            "apps/Prusa3D/PrusaSlicer/prusa-slicer-console.exe",
        ),
        (
            Os::Windows,
            BambuStudio,
            "apps/Bambu Studio/bambu-studio.exe",
        ),
        (
            Os::Windows,
            CuraEngine,
            "apps/UltiMaker Cura 5.14.1/CuraEngine.exe",
        ),
        (Os::Windows, OrcaSlicer, "apps/OrcaSlicer/orca-slicer.exe"),
    ];
    for (os, id, rel) in cases {
        let t = Tmp::new("find");
        let program = t.file(rel);
        let host = t.host(os);
        let found: Vec<_> = list(&t.config(), &host)
            .into_iter()
            .filter(|v| v.origin.is_some())
            .map(|v| (v.id, v.origin, v.path))
            .collect();
        assert_eq!(
            found,
            [(id, Some(Origin::Found), Some(program))],
            "{os:?} {rel}"
        );
    }
}

#[test]
fn the_newest_folder_and_the_console_program_win() {
    let t = Tmp::new("newest");
    t.file("apps/Creality/Creality Print 6.0/CrealityPrint.exe");
    let new = t.file("apps/Creality/Creality Print 7.0/CrealityPrint.exe");
    t.file("apps/Prusa3D/PrusaSlicer/prusa-slicer.exe");
    let console = t.file("apps/Prusa3D/PrusaSlicer/tools/prusa-slicer-console.exe");
    let host = t.host(Os::Windows);
    assert_eq!(detect(engine(CrealityPrint), &host), Some(new));
    assert_eq!(detect(engine(PrusaSlicer), &host), Some(console));
    let v = view(&t.config(), &host, CrealityPrint);
    assert_eq!(v.version.as_deref(), Some("7.0"));
    t.file("apps/Ultimaker Cura 4.13.1/CuraEngine.exe");
    t.file("apps/UltiMaker Cura 5.9.0/CuraEngine.exe");
    let cura = t.file("apps/UltiMaker Cura 5.14.1/CuraEngine.exe");
    assert_eq!(detect(engine(CuraEngine), &host), Some(cura));
}

#[test]
fn a_custom_path_wins_and_a_missing_one_falls_back() {
    let t = Tmp::new("custom");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let found = t.file("bin-path/orca-slicer");
    let mine = t.file("mine/bin/orca-slicer");

    let quoted = format!(" \"{}\" ", mine.display());
    set_custom_path(&config, &host, OrcaSlicer, &quoted).unwrap();
    let v = view(&config, &host, OrcaSlicer);
    assert_eq!(
        (v.origin, v.path),
        (Some(Origin::Custom), Some(mine.clone()))
    );

    fs::remove_file(&mine).unwrap();
    let v = view(&config, &host, OrcaSlicer);
    assert_eq!((v.origin, v.path), (Some(Origin::Found), Some(found)));
    assert_eq!((v.custom_missing, v.custom_path), (true, Some(mine)));

    set_custom_path(&config, &host, OrcaSlicer, "").unwrap();
    let v = view(&config, &host, OrcaSlicer);
    assert_eq!((v.custom_missing, v.custom_path), (false, None));
}

#[test]
fn an_engine_without_a_build_here_points_to_one_that_works() {
    let t = Tmp::new("arm");
    let mut host = t.host(Os::Linux);
    let why = |host: &Host| unavailable(&t.config(), host, EngineId::CrealityPrint);
    assert_eq!(why(&host), None);
    host.arm = true;
    let program = t.file("apps/OrcaSlicer/orca-slicer");
    set_custom_path(
        &t.config(),
        &host,
        EngineId::OrcaSlicer,
        program.to_str().unwrap(),
    )
    .unwrap();
    assert_eq!(
        why(&host).as_deref(),
        Some("Creality Print has no download for this computer. Choose OrcaSlicer under Slicer engines in Settings.")
    );
    let own = t.file("built/CrealityPrint");
    fs::write(&own, b"\0Creality_Print V7.3.3.6465\0").unwrap();
    set_custom_path(
        &t.config(),
        &host,
        EngineId::CrealityPrint,
        own.to_str().unwrap(),
    )
    .unwrap();
    assert_eq!(why(&host), None);
}

#[test]
fn a_custom_folder_is_searched_and_bad_paths_are_refused() {
    let t = Tmp::new("custom-dir");
    let (config, host) = (t.config(), t.host(Os::Macos));
    let program = t.file("x/PrusaSlicer.app/Contents/MacOS/PrusaSlicer");
    let app = t.0.join("x/PrusaSlicer.app");
    set_custom_path(&config, &host, PrusaSlicer, app.to_str().unwrap()).unwrap();
    assert_eq!(view(&config, &host, PrusaSlicer).path, Some(program));

    let set = |path: &str| set_custom_path(&config, &host, CuraEngine, path).unwrap_err();
    assert_eq!(
        set(app.to_str().unwrap()),
        "CuraEngine isn't in that folder."
    );
    assert_eq!(set("CuraEngine"), "Enter the full path to the program.");
    let gone = t.0.join("gone");
    assert_eq!(
        set(gone.to_str().unwrap()),
        "There is no file at that path."
    );
}

fn release_json(repo: &str, tag: &str, names: &[&str]) -> String {
    let assets: Vec<_> = names
        .iter()
        .map(|n| {
            serde_json::json!({
                "name": n, "size": 7, "digest": format!("sha256:{}", "a".repeat(64)),
                "browser_download_url":
                    format!("https://github.com/{repo}/releases/download/{tag}/{n}"),
            })
        })
        .collect();
    serde_json::json!({ "assets": assets }).to_string()
}

fn target(os: Os, arm: bool) -> Target {
    Target {
        os,
        arm,
        webkit_41: true,
    }
}

#[test]
fn picks_the_makers_file_for_each_computer() {
    let e = engine(CrealityPrint);
    let json = release_json(
        e.repo,
        e.tag,
        &[
            "CrealityPrint-8.0.0.7721-macx-universal-Release.dmg",
            "CrealityPrint-8.0.0.7738-macx-universal-Release.dmg",
            "CrealityPrint-V8.0.0.7721-x86_64-Release.AppImage",
            "CrealityPrint-V8.0.0.7738-x86_64-Release.AppImage",
            "CrealityPrint_8.0.0.7721_Release.exe",
            "CrealityPrint_8.0.0.7738_Release.exe",
            "CrealityPrint_8.0.0_pdb.zip",
            "Source.zip",
        ],
    );
    let name = |t| pick(e, &json, t).map(|a| a.archive_file_name());
    let ok = |s: &str| Ok(s.to_string());
    assert_eq!(
        name(target(Os::Linux, false)),
        ok("CrealityPrint-V8.0.0.7738-x86_64-Release.AppImage")
    );
    assert_eq!(
        name(target(Os::Macos, true)),
        ok("CrealityPrint-8.0.0.7738-macx-universal-Release.dmg")
    );
    assert_eq!(
        name(target(Os::Macos, false)),
        ok("CrealityPrint-8.0.0.7738-macx-universal-Release.dmg")
    );
    assert_eq!(
        name(target(Os::Windows, false)),
        ok("CrealityPrint_8.0.0.7738_Release.exe")
    );
    assert_eq!(
        name(target(Os::Windows, true)),
        ok("CrealityPrint_8.0.0.7738_Release.exe")
    );
    assert_eq!(
        name(target(Os::Linux, true)),
        Err("Creality Print 8.0.0 has no download for this computer.".to_string())
    );
}

#[test]
fn an_archive_beats_a_setup_program_and_linux_builds_match_the_libraries() {
    let cura = engine(CuraEngine);
    let json = release_json(
        cura.repo,
        cura.tag,
        &[
            "UltiMaker-Cura-5.14.1-win64-X64.exe",
            "UltiMaker-Cura-5.14.1-win64-X64.msi",
        ],
    );
    let a = pick(cura, &json, target(Os::Windows, false)).unwrap();
    assert_eq!(a.format, "msi");

    let bambu = engine(BambuStudio);
    let json = release_json(
        bambu.repo,
        bambu.tag,
        &[
            "BambuStudio_mac.zip",
            "BambuStudio_ubuntu-22.04.AppImage",
            "BambuStudio_ubuntu-24.04.AppImage",
            "BambuStudio_win.zip",
        ],
    );
    let name = |t| pick(bambu, &json, t).unwrap().archive_file_name();
    let old = Target {
        webkit_41: false,
        ..target(Os::Linux, false)
    };
    assert_eq!(
        name(target(Os::Linux, false)),
        "BambuStudio_ubuntu-24.04.AppImage"
    );
    assert_eq!(name(old), "BambuStudio_ubuntu-22.04.AppImage");
    assert_eq!(name(target(Os::Windows, false)), "BambuStudio_win.zip");
}

#[test]
fn a_file_without_a_checksum_or_from_elsewhere_is_refused() {
    let e = engine(CrealityPrint);
    let json = release_json(e.repo, e.tag, &["CrealityPrint-x86_64.AppImage"]);
    let linux = target(Os::Linux, false);
    assert!(pick(e, &json, linux).is_ok());
    let no_sum = json.replace("sha256:", "md5:");
    assert_eq!(
        pick(e, &no_sum, linux).unwrap_err(),
        "The Creality Print download has no checksum to check it against, so it wasn't installed."
    );
    let elsewhere = json.replace("github.com/Creality", "github.com/someone-else/Creality");
    assert_eq!(
        pick(e, &elsewhere, linux).unwrap_err(),
        "The Creality Print download isn't from the maker's release page, so it wasn't installed."
    );
}

/// Serves one file, and cancels `ctl` once it has been opened when asked to.
struct Served<'a> {
    body: Vec<u8>,
    cancel: Option<&'a Control>,
}

impl Fetch for Served<'_> {
    fn open(&self, _url: &str, offset: u64) -> Result<Opened, String> {
        if let Some(ctl) = self.cancel {
            ctl.cancel();
        }
        let body = self.body[offset as usize..].to_vec();
        Ok((
            Box::new(Cursor::new(body)),
            offset,
            Some(self.body.len() as u64),
        ))
    }
}

fn healthy(_: EngineId, _: &Path) -> Health {
    Health {
        ok: true,
        version: Some("8.0.0".into()),
        detail: None,
    }
}

fn broken(_: EngineId, _: &Path) -> Health {
    Health {
        ok: false,
        version: None,
        detail: Some("libGL.so.1 is missing".into()),
    }
}

fn windows_zip(program: &[u8]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    z.start_file("CrealityPrint/CrealityPrint.exe", opts)
        .unwrap();
    z.write_all(program).unwrap();
    z.start_file("CrealityPrint/resources/a.json", opts)
        .unwrap();
    z.write_all(b"{}").unwrap();
    z.finish().unwrap().into_inner()
}

struct Try<'a> {
    file: &'a str,
    body: Vec<u8>,
    sum: Option<String>,
    check: &'a dyn Fn(EngineId, &Path) -> Health,
    cancel: bool,
}

impl<'a> Try<'a> {
    fn new(file: &'a str, body: Vec<u8>) -> Self {
        Self {
            file,
            body,
            sum: None,
            check: &healthy,
            cancel: false,
        }
    }

    /// Install Creality Print; returns how it ended and the steps it reported.
    fn run(self, config: &Path, host: &Host) -> (End, Vec<&'static str>) {
        let e = engine(CrealityPrint);
        let sum = self.sum.unwrap_or_else(|| sha256_hex(&self.body));
        let json = release_json(e.repo, e.tag, &[self.file]).replace(&"a".repeat(64), &sum);
        let json = json.replace("\"size\":7", &format!("\"size\":{}", self.body.len()));
        let asked = Mutex::new(Vec::new());
        let ctl = Control::default();
        let steps = Mutex::new(Vec::new());
        let end = install::install(
            config,
            host,
            CrealityPrint,
            &Ports {
                release: &|url| {
                    asked.lock().unwrap().push(url.to_string());
                    Ok(json.clone())
                },
                fetch: &Served {
                    body: self.body,
                    cancel: self.cancel.then_some(&ctl),
                },
                check: self.check,
                webkit_41: true,
            },
            &ctl,
            &|s| {
                let name = match s {
                    Step::Resolving => "resolving",
                    Step::Downloading { .. } => "downloading",
                    Step::Verifying => "verifying",
                    Step::Unpacking => "unpacking",
                    Step::Checking => "checking",
                    Step::Removing => "removing",
                };
                let mut steps = steps.lock().unwrap();
                if steps.last() != Some(&name) {
                    steps.push(name);
                }
            },
        );
        assert_eq!(
            asked.into_inner().unwrap(),
            ["https://api.github.com/repos/CrealityOfficial/CrealityPrint/releases/tags/v8.0.0"]
        );
        (end, steps.into_inner().unwrap())
    }
}

#[test]
fn install_unpacks_checks_and_remove_takes_it_away_again() {
    let t = Tmp::new("install");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let (end, steps) = Try::new("CrealityPrint_8.0.0.zip", windows_zip(b"new")).run(&config, &host);
    assert_eq!(end, End::Done);
    assert_eq!(
        steps,
        [
            "resolving",
            "downloading",
            "verifying",
            "unpacking",
            "checking"
        ]
    );

    let v = view(&config, &host, CrealityPrint);
    assert_eq!(v.health, Some(healthy(CrealityPrint, Path::new(""))));
    assert_eq!((v.origin, v.update), (Some(Origin::Managed), false));
    assert_eq!(v.version.as_deref(), Some("8.0.0"));
    // "new" and "{}".
    assert_eq!(v.size, Some(5));
    assert_eq!(fs::read(v.path.unwrap()).unwrap(), b"new");
    let left: Vec<_> = fs::read_dir(config.join("bin/slicers/crealityprint"))
        .unwrap()
        .collect();
    assert_eq!(
        left.len(),
        2,
        "one build and its mark, no download left: {left:?}"
    );

    install::remove(&config, &host, CrealityPrint).unwrap();
    assert_eq!(view(&config, &host, CrealityPrint).origin, None);
    assert!(!config.join("bin/slicers/crealityprint").exists());
    install::remove(&config, &host, CrealityPrint).unwrap();
}

#[test]
fn a_failed_update_keeps_the_copy_that_worked() {
    let t = Tmp::new("rollback");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let zip = "CrealityPrint_8.0.0.zip";
    assert_eq!(
        Try::new(zip, windows_zip(b"old")).run(&config, &host).0,
        End::Done
    );
    let mark = config.join("bin/slicers/crealityprint/current.json");
    let older = fs::read_to_string(&mark)
        .unwrap()
        .replace("\"v8.0.0\"", "\"v7.0.1\"");
    fs::write(&mark, older).unwrap();
    assert!(view(&config, &host, CrealityPrint).update);

    let still_old = || {
        let v = view(&config, &host, CrealityPrint);
        assert_eq!(fs::read(v.path.unwrap()).unwrap(), b"old");
        assert!(v.update);
        let builds = fs::read_dir(mark.parent().unwrap()).unwrap().flatten();
        assert_eq!(builds.filter(|e| e.path().is_dir()).count(), 1);
    };
    let bad_start = Try {
        check: &broken,
        ..Try::new(zip, windows_zip(b"new"))
    };
    let why = "Creality Print didn't start: libGL.so.1 is missing";
    assert_eq!(bad_start.run(&config, &host).0, End::Failed(why.into()));
    still_old();

    let bad_sum = Try {
        sum: Some("b".repeat(64)),
        ..Try::new(zip, windows_zip(b"new"))
    };
    let why = "The Creality Print download didn't match the maker's checksum, so it was deleted. Try again.";
    assert_eq!(bad_sum.run(&config, &host).0, End::Failed(why.into()));
    still_old();

    let cancelled = Try {
        cancel: true,
        ..Try::new(zip, windows_zip(b"new"))
    };
    assert_eq!(cancelled.run(&config, &host).0, End::Cancelled);
    still_old();

    assert_eq!(
        Try::new(zip, windows_zip(b"new")).run(&config, &host).0,
        End::Done
    );
    let v = view(&config, &host, CrealityPrint);
    assert_eq!(fs::read(v.path.unwrap()).unwrap(), b"new");
    assert!(!v.update);
}

#[test]
fn a_download_without_the_program_is_not_installed() {
    let t = Tmp::new("no-program");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    z.start_file("readme.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    let body = z.finish().unwrap().into_inner();
    let (end, _) = Try::new("CrealityPrint_8.0.0.zip", body).run(&config, &host);
    assert_eq!(
        end,
        End::Failed("Creality Print isn't in the maker's download.".into())
    );
    assert_eq!(view(&config, &host, CrealityPrint).origin, None);
}

/// The whole path with a real program: a script stands in for the AppImage and
/// the real start check runs it.
#[cfg(target_os = "linux")]
#[test]
fn an_appimage_is_started_for_real_before_it_counts() {
    let t = Tmp::new("appimage");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let file = "CrealityPrint-V8.0.0-x86_64.AppImage";
    let bad = b"#!/bin/sh\necho 'cannot open libwebkit2gtk' >&2\nexit 127\n".to_vec();
    let (end, _) = Try {
        check: &install::check,
        ..Try::new(file, bad)
    }
    .run(&config, &host);
    assert_eq!(
        end,
        End::Failed("Creality Print didn't start: cannot open libwebkit2gtk".into())
    );
    assert_eq!(view(&config, &host, CrealityPrint).origin, None);

    // Without `--cli` its help needs a screen.
    let good = b"#!/bin/sh\n[ \"$*\" = '--cli --help' ] || exit 9\necho 'CrealityPrint-8.0.0.1234:'\necho 'Usage: crealityprint [ OPTIONS ]'\n".to_vec();
    let size = good.len() as u64;
    let (end, _) = Try {
        check: &install::check,
        ..Try::new(file, good)
    }
    .run(&config, &host);
    assert_eq!(end, End::Done);
    let v = view(&config, &host, CrealityPrint);
    let health = Health {
        ok: true,
        version: Some("8.0.0.1234".into()),
        detail: None,
    };
    assert_eq!((v.health, v.size), (Some(health), Some(size)));
}

const OLD_CREALITY: &str = "Creality Print 7.2.1.5476 can't slice in the background, and Print Lab won't open its window. It needs 7.3.0 or newer. Install Creality Print 8.0.0 or choose OrcaSlicer under Slicer engines in Settings.";

#[test]
fn creality_print_8_is_recognised_from_build_stamp_and_appimage_name() {
    let t = Tmp::new("creality-8");
    let why = |path: &Path| build::refusal(CrealityPrint, path);

    // 8.0 binaries keep a stale "Creality_Print V7.3." fragment and a bare stamp.
    let lone = t.file("mine/CrealityPrint");
    let mut body = Vec::new();
    body.extend_from_slice(b"\0Creality_Print V7.3.\0");
    body.extend_from_slice(b"\0No CLI command was specified\0");
    body.extend_from_slice(b"\0");
    body.extend_from_slice(b"8.0.0.7738\0");
    fs::write(&lone, body).unwrap();
    assert_eq!(why(&lone), None);
    assert_eq!(build::creality_version(&lone).as_deref(), Some("8.0.0.7738"));

    // A truncated "7.3" early in a large file must not stop the scan before
    // the real build stamp a few megabytes later.
    let late = t.file("mine/late/CrealityPrint");
    let mut gap = vec![0u8; 4 * 1024 * 1024 - 8];
    gap.extend_from_slice(b"\0Creality_Print V7.3.\0");
    gap.extend_from_slice(b"\0No CLI command was specified\0");
    gap.resize(gap.len() + 4 * 1024 * 1024, 0);
    gap.extend_from_slice(b"\08.0.0.7738\0");
    fs::write(&late, gap).unwrap();
    assert_eq!(why(&late), None);
    assert_eq!(build::creality_version(&late).as_deref(), Some("8.0.0.7738"));

    let image = t.0.join("CrealityPrint-V8.0.0.7738-x86_64-Release.AppImage");
    fs::write(&image, b"\x7fELF\0\0\0\0AI\x02").unwrap();
    assert_eq!(why(&image), None);
    assert_eq!(build::creality_version(&image).as_deref(), Some("8.0.0.7738"));
}

#[test]
fn a_creality_print_8_folder_shows_the_real_build_not_7_3() {
    let t = Tmp::new("creality-8-folder");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let exe = t.file("apps/Creality/Creality Print 8.0/CrealityPrint.exe");
    let library = exe.with_file_name("CrealityPrint_Slicer.dll");

    // Windows layout: folder says 8.0, the DLL still has the stale V7.3.
    // fragment, and the launcher holds the real build stamp.
    fs::write(
        &library,
        b"\0Creality_Print V7.3.\0\0No CLI command was specified\0",
    )
    .unwrap();
    fs::write(&exe, b"\0MZ\0\08.0.0.7738\0").unwrap();

    let why = unavailable(&config, &host, CrealityPrint);
    assert_eq!(why, None);
    let v = view(&config, &host, CrealityPrint);
    assert_eq!(v.path.as_deref(), Some(exe.as_path()));
    assert_eq!(v.version.as_deref(), Some("8.0.0.7738"));
    assert_eq!(v.refusal, None);
    assert_eq!(build::creality_version(&exe).as_deref(), Some("8.0.0.7738"));
}

#[test]
fn finds_creality_print_8_under_program_files_creality() {
    let t = Tmp::new("creality-8-program-files");
    let host = Host {
        os: Os::Windows,
        arm: false,
        home: Some(t.0.join("home")),
        path: vec![],
        roots: vec![t.0.join("Program Files")],
        flatpak: vec![],
        tools: None,
    };
    let exe = t.file("Program Files/Creality/Creality Print 8.0/CrealityPrint.exe");
    fs::write(&exe, b"\0Creality_Print V8.0.0.7738\0\0No CLI command was specified\0").unwrap();
    assert_eq!(detect(engine(CrealityPrint), &host), Some(exe.clone()));
    assert_eq!(build::refusal(CrealityPrint, &exe), None);
    assert_eq!(
        build::creality_version(&exe).as_deref(),
        Some("8.0.0.7738")
    );
}

#[test]
fn creality_print_is_judged_by_its_files() {
    let t = Tmp::new("creality-files");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let exe = t.file("apps/Creality/Creality Print 7.3/CrealityPrint.exe");
    let library = exe.with_file_name("CrealityPrint_Slicer.dll");
    let why = || unavailable(&config, &host, CrealityPrint);

    // The files win over the folder's name.
    fs::write(&library, b"\0Creality_Print V7.2.1.5476\0").unwrap();
    assert_eq!(why().as_deref(), Some(OLD_CREALITY));
    let v = view(&config, &host, CrealityPrint);
    assert_eq!(v.refusal.as_deref(), Some(OLD_CREALITY));
    assert_eq!(v.version.as_deref(), Some("7.2.1.5476"));

    // A build from source keeps an old number but has the switch.
    fs::write(
        &library,
        b"\0No CLI command was specified\0Creality_Print V7.0.0.0\0",
    )
    .unwrap();
    assert_eq!(why(), None);
    assert_eq!(view(&config, &host, CrealityPrint).refusal, None);

    // Without either, the folder's name says.
    fs::remove_file(&library).unwrap();
    assert_eq!(why(), None);

    let lone = t.file("mine/slicer");
    set_custom_path(&config, &host, CrealityPrint, lone.to_str().unwrap()).unwrap();
    assert_eq!(
        why().as_deref(),
        Some("This copy of Creality Print couldn't be confirmed as 7.3.0 or newer, so Print Lab won't start it. Install Creality Print 8.0.0 or choose OrcaSlicer under Slicer engines in Settings.")
    );

    // A version across two pieces of the file is read whole.
    let mut big = vec![0u8; 4 * 1024 * 1024 - 8];
    big.extend_from_slice(b"\0Creality_Print V7.2.1.5476\0");
    big.resize(big.len() + 4096, 0);
    fs::write(&lone, big).unwrap();
    assert_eq!(why().as_deref(), Some(OLD_CREALITY));
}

#[test]
fn creality_print_packages_are_judged_by_what_they_hold() {
    let t = Tmp::new("creality-packages");
    let why = |path: &Path| build::refusal(CrealityPrint, path);

    let root = t.0.join("unpacked");
    let run = t.file("unpacked/AppRun");
    fs::write(&run, "#!/bin/sh\n").unwrap();
    let inner = t.file("unpacked/bin/CrealityPrint");
    fs::write(&inner, b"\0Creality_Print V7.2.1.5476\0").unwrap();
    assert_eq!(why(&run).as_deref(), Some(OLD_CREALITY));

    let image = t.0.join("CrealityPrint.AppImage");
    fs::write(&image, b"\x7fELF\0\0\0\0AI\x02").unwrap();
    fs::rename(&root, t.0.join("squashfs-root")).unwrap();
    assert_eq!(why(&image).as_deref(), Some(OLD_CREALITY));

    let appimage = |rel: &str| {
        let p = t.file(rel);
        fs::write(&p, b"\x7fELF\0\0\0\0AI\x02").unwrap();
        p
    };
    let old = appimage("downloads/CrealityPrint-V7.2.1.5476-x86_64-Release.AppImage");
    assert_eq!(why(&old).as_deref(), Some(OLD_CREALITY));
    let ours = appimage("config/bin/slicers/crealityprint/7.3.3-1/CrealityPrint.AppImage");
    assert_eq!(why(&ours), None);

    let launcher = t.file("flatpak/exports/bin/com.creality.CrealityPrint");
    let files =
        t.file("flatpak/app/com.creality.CrealityPrint/current/active/files/bin/CrealityPrint");
    fs::write(&files, b"\0Creality_Print V7.3.0.6149\0").unwrap();
    assert_eq!(why(&launcher), None);
}

/// On Windows the start check asks for something other than help, which would
/// open a console window.
#[cfg(target_os = "linux")]
#[test]
fn the_windows_start_check_never_asks_for_help() {
    let t = Tmp::new("windows-check");
    let check = |id, path: &Path| install::check_on(Os::Windows, id, path);
    let ok = |version: Option<&str>| Health {
        ok: true,
        version: version.map(String::from),
        detail: None,
    };

    let orca = script(
        &t,
        "orca/orca-slicer.exe",
        "echo \"$*\" > \"$T/args\"\n[ \"$1\" = --info ] && [ \"$2\" = --datadir ] && [ \"$(pwd -P)\" = \"$(cd \"$3\" && pwd -P)\" ] || exit 9\n",
    );
    fs::write(
        orca.with_file_name("OrcaSlicer.dll"),
        b"\0OrcaSlicer G-code Viewer 2.3.0 old\0OrcaSlicer G-code Viewer 2.5.4\0",
    )
    .unwrap();
    assert_eq!(check(OrcaSlicer, &orca), ok(Some("2.5.4")));
    let args = fs::read_to_string(t.0.join("args")).unwrap();
    assert!(args.starts_with("--info --datadir "), "{args}");

    let broken = script(
        &t,
        "broken/orca-slicer.exe",
        "echo 'bad library' >&2\nexit 3\n",
    );
    let health = check(OrcaSlicer, &broken);
    assert_eq!(health.detail.as_deref(), Some("bad library"));
    assert!(!health.ok);

    let creality = script(
        &t,
        "creality/CrealityPrint.exe",
        "# Creality_Print V7.3.3.6461\n[ \"$1\" = --cli ] && [ \"$2\" = --datadir ] && [ $# -eq 3 ] || exit 9\necho 'error: No CLI command was specified' >&2\nexit 254\n",
    );
    assert_eq!(check(CrealityPrint, &creality), ok(Some("7.3.3.6461")));
    assert_eq!(check(OrcaSlicer, &creality), ok(Some("7.3.3.6461")));

    let silent = script(
        &t,
        "silent/CrealityPrint.exe",
        "# Creality_Print V7.3.3.6461\nexit 0\n",
    );
    assert!(!check(CrealityPrint, &silent).ok);

    let old = script(
        &t,
        "old/CrealityPrint.exe",
        "# Creality_Print V7.2.1.5476\ntouch \"$T/started\"\n",
    );
    for os in [Os::Windows, Os::Linux, Os::Macos] {
        let health = install::check_on(os, CrealityPrint, &old);
        assert_eq!(
            (health.ok, health.detail.as_deref()),
            (false, Some(OLD_CREALITY))
        );
    }
    assert!(!t.0.join("started").exists());

    let prusa = script(
        &t,
        "prusa/prusa-slicer-console.exe",
        "[ \"$*\" = --help ] || exit 9\necho PrusaSlicer-2.9.8\n",
    );
    assert_eq!(check(PrusaSlicer, &prusa), ok(Some("2.9.8")));
}

/// CuraEngine is one file inside Cura's AppImage.
#[cfg(target_os = "linux")]
#[test]
fn cura_engine_is_taken_out_of_the_cura_appimage() {
    let t = Tmp::new("cura");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let e = engine(CuraEngine);
    let file = "UltiMaker-Cura-5.14.1-linux-X64.AppImage";
    let body = b"#!/bin/sh\n[ \"$1\" = --appimage-extract ] || exit 9\nmkdir -p squashfs-root\nprintf '#!/bin/sh\\n[ \"$1\" = help ] || exit 9\\nprintf \"Cura_SteamEngine version 5.14.1\"\\n' > squashfs-root/CuraEngine\nchmod +x squashfs-root/CuraEngine\n".to_vec();
    let json = release_json(e.repo, e.tag, &[file]).replace(&"a".repeat(64), &sha256_hex(&body));
    let ports = Ports {
        release: &|_| Ok(json.clone()),
        fetch: &Served { body, cancel: None },
        check: &install::check,
        webkit_41: true,
    };
    let end = install::install(
        &config,
        &host,
        CuraEngine,
        &ports,
        &Control::default(),
        &|_| {},
    );
    assert_eq!(end, End::Done);
    let program = view(&config, &host, CuraEngine).path.unwrap();
    assert!(program.ends_with("squashfs-root/CuraEngine"), "{program:?}");
    assert_eq!(
        install::check(CuraEngine, &program).version.as_deref(),
        Some("5.14.1")
    );
}

/// Linux gets PrusaSlicer from Flathub. A script stands in for `flatpak`.
#[cfg(target_os = "linux")]
#[test]
fn prusaslicer_comes_from_flathub_on_linux() {
    use std::os::unix::fs::PermissionsExt;
    let t = Tmp::new("flatpak");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let ports = Ports {
        release: &|_| panic!("Flathub needs no GitHub release"),
        fetch: &Served {
            body: vec![],
            cancel: None,
        },
        check: &install::check,
        webkit_41: true,
    };
    let run = || {
        install::install(
            &config,
            &host,
            PrusaSlicer,
            &ports,
            &Control::default(),
            &|_| {},
        )
    };
    let End::Failed(why) = run() else {
        panic!("no Flatpak here")
    };
    assert!(why.ends_with("Install Flatpak, then try again."), "{why}");

    let bin = host
        .home
        .as_ref()
        .unwrap()
        .join(".local/share/flatpak/exports/bin");
    let app = bin.join("com.prusa3d.PrusaSlicer");
    let script = format!(
        "#!/bin/sh\ncase $1 in\ninstall) mkdir -p '{0}'; printf '#!/bin/sh\\necho PrusaSlicer-2.9.8+flatpak\\n' > '{1}'; chmod +x '{1}';;\nuninstall) rm '{1}';;\nesac\n",
        bin.display(),
        app.display()
    );
    let flatpak = t.file("bin-path/flatpak");
    fs::write(&flatpak, script).unwrap();
    fs::set_permissions(&flatpak, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run(), End::Done);
    let v = view(&config, &host, PrusaSlicer);
    assert_eq!(
        (v.origin, v.path),
        (Some(Origin::Managed), Some(app.clone()))
    );
    assert_eq!((v.offered_version, v.update), (None, false));
    install::remove(&config, &host, PrusaSlicer).unwrap();
    assert!(!app.exists());
    assert_eq!(view(&config, &host, PrusaSlicer).origin, None);
}

#[test]
fn the_slicer_tabs_orcaslicer_is_the_managed_one() {
    let t = Tmp::new("orca");
    let (config, host) = (t.config(), t.host(Os::current().unwrap()));
    let program = super::super::slicer::cli_path(&config);
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::write(&program, "x").unwrap();
    fs::write(config.join("bin/orcaslicer/version.txt"), "v2.4.0").unwrap();
    let v = view(&config, &host, OrcaSlicer);
    assert_eq!((v.origin, v.path), (Some(Origin::Managed), Some(program)));
    assert_eq!((v.version.as_deref(), v.update), (Some("2.4.0"), true));
    install::remove(&config, &host, OrcaSlicer).unwrap();
    assert!(!config.join("bin/orcaslicer").exists());
}

#[test]
fn a_check_is_kept_until_the_program_changes() {
    let t = Tmp::new("checked");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let program = t.file("bin-path/orca-slicer");
    let runs = AtomicUsize::new(0);
    let check = |_: EngineId, p: &Path| {
        runs.fetch_add(1, Ordering::SeqCst);
        healthy(OrcaSlicer, p)
    };
    let look = |again| check_found(&config, &host, None, again, &check).unwrap();
    assert_eq!(view(&config, &host, OrcaSlicer).health, None);
    look(false);
    assert_eq!(
        view(&config, &host, OrcaSlicer).health,
        Some(healthy(OrcaSlicer, &program))
    );
    look(false);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    look(true);
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    fs::write(&program, "a different build").unwrap();
    assert_eq!(view(&config, &host, OrcaSlicer).health, None);
}

#[test]
fn the_start_check_reads_what_each_slicer_prints() {
    let read = |id, success, stdout: &str, stderr: &str| {
        let out = Captured {
            success,
            code: Some(if success { 0 } else { 1 }),
            stdout: stdout.into(),
            stderr: stderr.into(),
        };
        let h = install::read_check(engine(id), &out);
        (h.ok, h.version, h.detail)
    };
    let v = |s: &str| Some(s.to_string());
    let prusa = "PrusaSlicer-2.9.8+linux-x64 based on Slic3r\nUsage: prusa-slicer [ INPUT ]";
    assert_eq!(read(PrusaSlicer, true, prusa, ""), (true, v("2.9.8"), None));
    let bambu = "BambuStudio-02.09.02.65:\nUsage: bambu-studio [ OPTIONS ]";
    assert_eq!(
        read(BambuStudio, true, bambu, ""),
        (true, v("02.09.02.65"), None)
    );
    // A Windows program without a console prints nothing.
    assert_eq!(read(CrealityPrint, true, "", ""), (true, None, None));
    assert_eq!(
        read(
            OrcaSlicer,
            false,
            "",
            "\nerror while loading libGL.so.1\nmore"
        ),
        (false, None, v("error while loading libGL.so.1"))
    );
    assert_eq!(
        read(OrcaSlicer, false, "", ""),
        (false, None, v("it stopped with code 1"))
    );
}

#[test]
fn a_job_moves_forward_and_disappears_when_done() {
    let jobs = Arc::new(Jobs::default());
    assert_eq!(jobs.view(CrealityPrint), None);
    let ticket = jobs.begin_install(CrealityPrint).unwrap();
    let running = |step, can_cancel| Some(JobView::Running { step, can_cancel });
    assert_eq!(jobs.view(CrealityPrint), running(Step::Resolving, true));

    let half = Step::Downloading {
        done: 5,
        total: Some(10),
    };
    ticket.step(half.clone());
    assert_eq!(jobs.view(CrealityPrint), running(half.clone(), true));
    ticket.step(Step::Unpacking);
    ticket.step(half);
    assert_eq!(jobs.view(CrealityPrint), running(Step::Unpacking, false));

    assert_eq!(
        jobs.begin_remove(CrealityPrint).err().as_deref(),
        Some("Creality Print is already being changed.")
    );
    let other = jobs.begin_remove(PrusaSlicer).unwrap();
    assert_eq!(jobs.view(PrusaSlicer), running(Step::Removing, false));
    other.end(End::Done);
    ticket.end(End::Done);
    assert_eq!(
        (jobs.view(CrealityPrint), jobs.view(PrusaSlicer)),
        (None, None)
    );
}

#[test]
fn cancel_works_only_while_downloading() {
    let jobs = Arc::new(Jobs::default());
    assert!(!jobs.cancel(OrcaSlicer));
    let ticket = jobs.begin_install(OrcaSlicer).unwrap();
    assert!(jobs.cancel(OrcaSlicer));
    assert!(ticket.ctl.cancelled());
    let view = jobs.view(OrcaSlicer);
    assert_eq!(
        view,
        Some(JobView::Running {
            step: Step::Resolving,
            can_cancel: false
        })
    );
    ticket.end(End::Cancelled);
    assert_eq!(jobs.view(OrcaSlicer), None);

    let ticket = jobs.begin_install(OrcaSlicer).unwrap();
    ticket.step(Step::Checking);
    assert!(!jobs.cancel(OrcaSlicer));
    assert!(!ticket.ctl.cancelled());
}

#[test]
fn a_failure_stays_until_the_next_try_even_after_a_crash() {
    let jobs = Arc::new(Jobs::default());
    let failed = |m: &str| Some(JobView::Failed { message: m.into() });
    jobs.begin_install(BambuStudio)
        .unwrap()
        .end(End::Failed("no space".into()));
    assert_eq!(jobs.view(BambuStudio), failed("no space"));
    drop(jobs.begin_install(BambuStudio).unwrap());
    assert_eq!(
        jobs.view(BambuStudio),
        failed("That stopped unexpectedly. Try again.")
    );
    jobs.begin_install(BambuStudio).unwrap().end(End::Done);
    assert_eq!(jobs.view(BambuStudio), None);
}

#[test]
fn settings_gets_the_job_as_flat_camel_case() {
    let step = Step::Downloading {
        done: 5,
        total: None,
    };
    let json = serde_json::to_value(JobView::Running {
        step,
        can_cancel: true,
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "state": "running", "step": "downloading", "done": 5, "total": null, "canCancel": true
        })
    );
}

#[test]
fn installing_replaces_a_custom_path_that_did_not_work() {
    let t = Tmp::new("over-custom");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let mine = t.file("mine/CrealityPrint.exe");
    set_custom_path(&config, &host, CrealityPrint, mine.to_str().unwrap()).unwrap();
    let (end, _) = Try::new("CrealityPrint_8.0.0.zip", windows_zip(b"new")).run(&config, &host);
    assert_eq!(end, End::Done);
    let v = view(&config, &host, CrealityPrint);
    assert_eq!((v.origin, v.custom_path), (Some(Origin::Managed), None));
    assert!(mine.is_file());
}

#[test]
fn a_path_chosen_while_an_install_runs_is_kept() {
    let t = Tmp::new("custom-during");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let mine = t.file("mine/CrealityPrint.exe");
    let choose = |_: EngineId, _: &Path| {
        set_custom_path(&config, &host, CrealityPrint, mine.to_str().unwrap()).unwrap();
        healthy(CrealityPrint, &mine)
    };
    let mut again = Try::new("CrealityPrint_8.0.0.zip", windows_zip(b"new"));
    again.check = &choose;
    assert_eq!(again.run(&config, &host).0, End::Done);
    let v = view(&config, &host, CrealityPrint);
    assert_eq!(
        (v.origin, v.custom_path),
        (Some(Origin::Custom), Some(mine.clone()))
    );
}

/// Write a script that stands in for a system tool. It runs in the test's own
/// folder (`$T`) and only ever moves files named here.
#[cfg(target_os = "linux")]
fn script(t: &Tmp, rel: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = t.file(rel);
    fs::write(
        &p,
        format!("#!/bin/sh\nset -eu\nT='{}'\n{body}", t.0.display()),
    )
    .unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// PowerShell running Creality's setup program, which always uses its own
/// folder, or that folder's uninstaller.
#[cfg(target_os = "linux")]
fn fake_setup(t: &Tmp, version: &str) {
    let body = r#"
home="$T/apps/Creality/Creality Print 7.0"
echo "$NYX_SETUP_ARGS" >> "$T/calls"
case "$NYX_SETUP" in
  *Uninstall.exe) mv "$home/CrealityPrint.exe" "$T/uninstalled.exe" ;;
  *) mkdir -p "$home"; printf VERSION > "$home/CrealityPrint.exe"; touch "$home/Uninstall.exe" ;;
esac
"#;
    script(t, "tools/powershell.exe", &body.replace("VERSION", version));
}

#[cfg(target_os = "linux")]
#[test]
fn a_windows_setup_program_installs_updates_and_uninstalls_in_its_own_folder() {
    let t = Tmp::new("setup");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let home = t.0.join("apps/Creality/Creality Print 7.0");
    let program = home.join("CrealityPrint.exe");
    let run = || {
        Try::new("CrealityPrint_8.0.0.exe", b"setup".to_vec())
            .run(&config, &host)
            .0
    };
    fake_setup(&t, "old");
    assert_eq!(run(), End::Done);
    let v = view(&config, &host, CrealityPrint);
    assert_eq!(
        (v.origin, v.path),
        (Some(Origin::Managed), Some(program.clone()))
    );

    fake_setup(&t, "new");
    assert_eq!(run(), End::Done);
    assert_eq!(fs::read(&program).unwrap(), b"new");
    assert_eq!(
        view(&config, &host, CrealityPrint).origin,
        Some(Origin::Managed)
    );

    // The user's own newer copy beside it is never the one removed.
    let own = t.file("apps/Creality/Creality Print 8.0/CrealityPrint.exe");
    assert_eq!(run(), End::Done);
    install::remove(&config, &host, CrealityPrint).unwrap();
    let v = view(&config, &host, CrealityPrint);
    assert_eq!((v.origin, v.path), (Some(Origin::Found), Some(own)));
    let calls = fs::read_to_string(t.0.join("calls")).unwrap();
    assert_eq!(calls, format!("/S\n/S\n/S\n/S _?={}\n", home.display()));
}

#[cfg(target_os = "linux")]
#[test]
fn a_declined_setup_is_an_error_and_a_copy_from_before_stays_the_users() {
    let t = Tmp::new("declined");
    let (config, host) = (t.config(), t.host(Os::Windows));
    let program = t.file("apps/Creality/Creality Print 7.0/CrealityPrint.exe");
    let run = || {
        Try::new("CrealityPrint_8.0.0.exe", b"setup".to_vec())
            .run(&config, &host)
            .0
    };
    let declined = "The operation was canceled by the user.";
    script(
        &t,
        "tools/powershell.exe",
        &format!("echo '{declined}' >&2; exit 1\n"),
    );
    assert_eq!(run(), End::Failed(declined.into()));

    fake_setup(&t, "repaired");
    assert_eq!(run(), End::Done);
    assert_eq!(
        view(&config, &host, CrealityPrint).origin,
        Some(Origin::Found)
    );
    install::remove(&config, &host, CrealityPrint).unwrap();
    assert_eq!(fs::read(&program).unwrap(), b"repaired");
}

/// Cura's disk image asks for its licence to be accepted, so attaching it
/// fails until it has been converted.
#[cfg(target_os = "linux")]
#[test]
fn a_mac_disk_image_with_a_licence_prompt_still_installs() {
    let t = Tmp::new("dmg");
    let (config, host) = (t.config(), t.host(Os::Macos));
    let hdiutil = r#"
app="UltiMaker Cura.app"
case "$1" in
  attach)
    case "$7" in *.cdr) ;; *) echo 'attach canceled' >&2; exit 1 ;; esac
    mkdir -p "$6/$app/Contents/Frameworks"
    echo engine > "$6/$app/Contents/Frameworks/CuraEngine" ;;
  convert) [ ! -e "$5" ]; cp "$6" "$5" ;;
  detach) mv "$3/$app" "$T/detached.app" ;;
esac
"#;
    script(&t, "tools/hdiutil", hdiutil);
    script(&t, "tools/ditto", "cp -R \"$1\" \"$2\"\n");
    let e = engine(CuraEngine);
    let body = b"image".to_vec();
    let json = release_json(e.repo, e.tag, &["UltiMaker-Cura-5.14.1-macos-X64.dmg"])
        .replace(&"a".repeat(64), &sha256_hex(&body));
    let ports = Ports {
        release: &|_| Ok(json.clone()),
        fetch: &Served { body, cancel: None },
        check: &healthy,
        webkit_41: false,
    };
    let end = install::install(
        &config,
        &host,
        CuraEngine,
        &ports,
        &Control::default(),
        &|_| {},
    );
    assert_eq!(end, End::Done);
    let program = view(&config, &host, CuraEngine).path.unwrap();
    assert!(program.ends_with("UltiMaker Cura.app/Contents/Frameworks/CuraEngine"));
    let left = fs::read_dir(config.join("bin/slicers/curaengine"))
        .unwrap()
        .count();
    assert_eq!(left, 2, "the app and its mark; no mount or image left");
}

#[cfg(target_os = "linux")]
#[test]
fn remove_never_uninstalls_a_flatpak_that_was_there_before() {
    let t = Tmp::new("own-flatpak");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let launcher = "home/.local/share/flatpak/exports/bin/com.prusa3d.PrusaSlicer";
    let app = script(&t, launcher, "echo PrusaSlicer-2.9.8\n");
    script(&t, "bin-path/flatpak", "echo \"$1\" >> \"$T/calls\"\n");
    let ports = Ports {
        release: &|_| panic!("Flathub needs no GitHub release"),
        fetch: &Served {
            body: vec![],
            cancel: None,
        },
        check: &install::check,
        webkit_41: true,
    };
    let end = install::install(
        &config,
        &host,
        PrusaSlicer,
        &ports,
        &Control::default(),
        &|_| {},
    );
    assert_eq!(end, End::Done);
    install::remove(&config, &host, PrusaSlicer).unwrap();
    assert!(app.is_file());
    let calls = fs::read_to_string(t.0.join("calls")).unwrap();
    assert_eq!(calls, "remote-add\ninstall\n");
}

/// OrcaSlicer's downloads are pinned, so the new build is put in the trial
/// folder by hand: only one that starts replaces the working copy.
#[cfg(target_os = "linux")]
#[test]
fn a_bad_orcaslicer_update_keeps_the_one_the_slicer_tab_runs() {
    let t = Tmp::new("orca-update");
    let (config, host) = (t.config(), t.host(Os::Linux));
    let put = |root: &Path, version: &str, body: &str| {
        let program = super::super::slicer::cli_path(root);
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, body).unwrap();
        fs::write(program.with_file_name("version.txt"), version).unwrap();
        program
    };
    let live = put(&config, "v2.4.0", "old");
    let trial = config.join("bin/slicers/orcaslicer/trial");
    let run = |check: &dyn Fn(EngineId, &Path) -> Health| {
        put(&trial, "v2.5.4", "new");
        let ports = Ports {
            release: &|_| panic!("OrcaSlicer's builds are pinned"),
            fetch: &Served {
                body: vec![],
                cancel: None,
            },
            check,
            webkit_41: true,
        };
        install::install(
            &config,
            &host,
            OrcaSlicer,
            &ports,
            &Control::default(),
            &|_| {},
        )
    };
    let why = "OrcaSlicer didn't start: libGL.so.1 is missing";
    assert_eq!(run(&broken), End::Failed(why.into()));
    assert_eq!(fs::read(&live).unwrap(), b"old");
    assert!(view(&config, &host, OrcaSlicer).update);

    let slicing = super::keep_in_place(OrcaSlicer);
    let why = "OrcaSlicer is slicing a model. Let it finish, then try again.";
    assert_eq!(run(&healthy), End::Failed(why.into()));
    assert_eq!(fs::read(&live).unwrap(), b"old");
    drop(slicing);

    assert_eq!(run(&healthy), End::Done);
    assert_eq!(fs::read(&live).unwrap(), b"new");
    assert!(!view(&config, &host, OrcaSlicer).update);
    assert!(!trial.exists() && !config.join("bin/orcaslicer.old").exists());
}

#[test]
fn only_a_failure_can_be_dismissed() {
    let jobs = Arc::new(Jobs::default());
    let ticket = jobs.begin_install(CrealityPrint).unwrap();
    jobs.dismiss(CrealityPrint);
    assert!(jobs.view(CrealityPrint).is_some());
    ticket.end(End::Failed("no space".into()));
    jobs.dismiss(CrealityPrint);
    assert_eq!(jobs.view(CrealityPrint), None);
}
