use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::bridge::{self, ADDON};
use super::detect::{Places, CONFIG_FILE};
use super::headless::{arguments, is_model, Launch};
use super::preview::{Engine, Preview, SHEET, VIEWS};
use super::{view, CyclesDevice, Support, Version};
use crate::local_profile::{Gpu, GpuVendor};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nyx-blender-{label}-{}", super::fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn put(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn version(major: u32, minor: u32, patch: u32) -> Version {
    Version {
        major,
        minor,
        patch,
    }
}

fn words(args: Vec<std::ffi::OsString>) -> Vec<String> {
    args.into_iter().map(|a| a.into_string().unwrap()).collect()
}

// --- Detection ---

#[test]
fn a_version_is_read_from_what_blender_prints() {
    let said = "Blender 5.2.6 LTS\n\tbuild date: 2026-11-10\n\tbuild hash: abc";
    assert_eq!(Version::parse(said), Some(version(5, 2, 6)));
    let noisy = "libEGL warning: no display\nBlender 4.2.0\n";
    assert_eq!(Version::parse(noisy), Some(version(4, 2, 0)));
    assert_eq!(Version::parse("Blender 4.5"), Some(version(4, 5, 0)));
    assert_eq!(Version::parse("Blender next"), None);
    assert_eq!(Version::parse(""), None);
}

#[test]
fn support_runs_from_4_2_to_5_2() {
    for (v, support) in [
        (version(3, 6, 9), Support::TooOld),
        (version(4, 1, 1), Support::TooOld),
        (version(4, 2, 0), Support::Full),
        (version(4, 5, 3), Support::Full),
        (version(5, 0, 0), Support::Full),
        (version(5, 2, 9), Support::Full),
        (version(5, 3, 0), Support::Newer),
        (version(6, 0, 0), Support::Newer),
    ] {
        assert_eq!(v.support(), support, "{v}");
    }
}

#[test]
fn the_person_s_own_choice_is_looked_at_first() {
    let tmp = Scratch::new("places");
    let exe = if cfg!(windows) {
        "blender.exe"
    } else {
        "blender"
    };
    let on_path = tmp.put(&format!("bin/{exe}"), "");
    let mine = tmp.put(&format!("mine/{exe}"), "");
    let steam = tmp.put(&format!("steam/{exe}"), "");
    let places = Places {
        config_dir: tmp.0.clone(),
        on_path: Some(on_path.clone()),
        // A folder with no program in it adds nothing.
        program_files: vec![tmp.0.join("missing")],
        steam: Some(tmp.0.join("steam")),
        root: tmp.0.join("root"),
        ..Places::default()
    };
    assert_eq!(places.programs(), [on_path.clone(), steam.clone()]);

    // A literal string, so a Windows path needs no escapes.
    let line = format!("program = '{}'", mine.display());
    tmp.put(CONFIG_FILE, &line);
    assert_eq!(places.programs(), [mine, on_path.clone(), steam.clone()]);

    // Naming one that is found anyway doesn't list it twice.
    tmp.put(CONFIG_FILE, &format!("program = '{}'", steam.display()));
    assert_eq!(places.programs(), [steam, on_path]);
}

#[cfg(windows)]
#[test]
fn program_files_holds_a_folder_a_version() {
    let tmp = Scratch::new("program-files");
    let four = tmp.put("Blender Foundation/Blender 4.2/blender.exe", "");
    let five = tmp.put("Blender Foundation/Blender 5.2/blender.exe", "");
    let places = Places {
        config_dir: tmp.0.clone(),
        program_files: vec![tmp.0.clone(), tmp.0.clone()],
        ..Places::default()
    };
    assert_eq!(places.programs(), [four, five]);
}

// --- Command lines ---

#[test]
fn the_exit_code_flag_and_the_file_come_before_the_script() {
    let line = arguments(&Launch {
        script: Path::new("/jobs/1/script.py"),
        blend: Some(Path::new("/models/part.blend")),
        cycles: None,
        args: vec!["--width".into(), "20".into()],
    });
    let expected = "--background --factory-startup --offline-mode --disable-autoexec \
        --python-exit-code 97 /models/part.blend --python /jobs/1/script.py -- --width 20";
    assert_eq!(words(line).join(" "), expected);
}

#[test]
fn the_cycles_device_goes_after_the_dashes() {
    let line = words(arguments(&Launch {
        script: Path::new("/jobs/1/preview.py"),
        blend: None,
        cycles: Some(CyclesDevice::Hip),
        args: vec!["/jobs/1".into()],
    }));
    let dashes = line.iter().position(|arg| arg == "--").unwrap();
    assert_eq!(line[dashes + 1..], ["--cycles-device", "HIP", "/jobs/1"]);
}

#[test]
fn each_maker_s_card_gets_its_own_cycles_device() {
    let gpu = |vendor, integrated, unified| Gpu {
        vendor,
        name: String::new(),
        vram_mb: 16_384,
        free_vram_mb: None,
        integrated,
        unified,
        driver: String::new(),
        device_id: None,
        gfx: None,
    };
    let pick = CyclesDevice::for_gpus;
    assert_eq!(
        pick(&[gpu(GpuVendor::Amd, false, false)]),
        CyclesDevice::Hip
    );
    assert_eq!(
        pick(&[gpu(GpuVendor::Nvidia, false, false)]),
        CyclesDevice::Optix
    );
    assert_eq!(
        pick(&[gpu(GpuVendor::Apple, false, true)]),
        CyclesDevice::Metal
    );
    assert_eq!(
        pick(&[gpu(GpuVendor::Intel, false, false)]),
        CyclesDevice::OneApi
    );
    // The chip in the processor is passed over for the card.
    let both = [
        gpu(GpuVendor::Intel, true, false),
        gpu(GpuVendor::Amd, false, false),
    ];
    assert_eq!(pick(&both), CyclesDevice::Hip);
    assert_eq!(pick(&both[..1]), CyclesDevice::Cpu);
    assert_eq!(pick(&[]), CyclesDevice::Cpu);
}

#[test]
fn a_cycles_device_reads_back_from_its_flag() {
    for device in CyclesDevice::ALL {
        assert_eq!(CyclesDevice::from_flag(device.flag()), Some(device));
        assert_eq!(
            CyclesDevice::from_flag(&device.flag().to_lowercase()),
            Some(device)
        );
    }
    assert_eq!(CyclesDevice::from_flag("VULKAN"), None);
}

#[test]
fn only_model_files_are_opened() {
    assert!(is_model(Path::new("a/Part.STL")));
    assert!(is_model(Path::new("part.blend")));
    assert!(!is_model(Path::new("part.py")));
    assert!(!is_model(Path::new("part")));
}

// --- The add-on's package ---

#[test]
fn the_package_holds_the_whole_add_on_and_no_tests() {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bridge::package().unwrap())).unwrap();
    let mut names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    names.sort();
    let folder =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons/blender/nyx_agent_bridge");
    let mut in_repo: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with("test_") && name != "__pycache__")
        .collect();
    in_repo.sort();
    assert_eq!(names, in_repo, "a new add-on file belongs in `ADDON`");
    let mut manifest = String::new();
    let mut file = zip.by_name("blender_manifest.toml").unwrap();
    std::io::Read::read_to_string(&mut file, &mut manifest).unwrap();
    let manifest: toml::Table = manifest.parse().unwrap();
    assert_eq!(manifest["blender_version_min"].as_str(), Some("4.2.0"));
    assert_eq!(ADDON.len(), names.len());
}

#[test]
fn the_add_on_installs_through_blender_s_own_command() {
    assert_eq!(
        words(bridge::install_arguments(Path::new("/jobs/1/a.zip"))).join(" "),
        "--command extension install-file /jobs/1/a.zip --repo user_default --enable"
    );
}

// --- What the app's pages read ---

fn keep_preview(config: &Path, id: &str, source: &str) {
    let made = Preview {
        id: id.into(),
        source: source.into(),
        engine: Engine::Workbench,
        device: None,
        blender: "5.2.6".into(),
        size: [1.0, 2.0, 3.0],
        objects: 1,
    };
    fs::create_dir_all(made.dir(config)).unwrap();
    for name in VIEWS.into_iter().chain([SHEET]) {
        fs::write(made.picture(config, name), format!("{id} {name}")).unwrap();
    }
    let record = serde_json::to_string(&made).unwrap();
    fs::write(made.dir(config).join("preview.json"), record).unwrap();
}

#[test]
fn print_lab_reads_the_newest_preview_of_a_model() {
    let tmp = Scratch::new("shots");
    assert_eq!(view::shots(&tmp.0, None), view::Shots::default());
    keep_preview(&tmp.0, "1", "/models/hook.stl");
    keep_preview(&tmp.0, "2", "/models/hook.stl");
    keep_preview(&tmp.0, "3", "/models/lid.stl");
    let first = |name: Option<&str>| {
        use base64::Engine as _;
        let shots = view::shots(&tmp.0, name).shots;
        let names: Vec<String> = shots.iter().map(|shot| shot.name.clone()).collect();
        assert_eq!(names, VIEWS);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&shots[0].bytes_base64)
            .unwrap();
        String::from_utf8(bytes).unwrap()
    };
    assert_eq!(first(None), "3 front");
    assert_eq!(first(Some("hook.stl")), "2 front");
    assert_eq!(
        view::shots(&tmp.0, Some("gear.stl")),
        view::Shots::default()
    );
    let json = serde_json::to_value(view::shots(&tmp.0, None)).unwrap();
    assert_eq!(json["shots"][0]["kind"], "workbench");
    assert_eq!(json["shots"][0]["mime"], "image/png");
    assert!(json["shots"][0]["bytesBase64"].is_string());
}

#[test]
fn a_preview_record_can_t_point_outside_its_folder() {
    let tmp = Scratch::new("record");
    keep_preview(&tmp.0, "1", "/models/hook.stl");
    let record = tmp.0.join("blender/previews/1/preview.json");
    let moved = fs::read_to_string(&record)
        .unwrap()
        .replace("\"1\"", "\"../../secret\"");
    fs::write(&record, moved).unwrap();
    assert!(super::preview::recent(&tmp.0).is_empty());
}

#[test]
fn fleet_reads_the_status_under_these_names() {
    let status = view::Status {
        found: true,
        version: Some("5.2.6".into()),
        bridge: "live",
        cleave_installed: false,
    };
    let expected = serde_json::json!({
        "found": true, "version": "5.2.6", "bridge": "live", "cleaveInstalled": false,
    });
    assert_eq!(serde_json::to_value(status).unwrap(), expected);
}

#[test]
fn cleave_counts_once_the_add_on_has_said_so() {
    let tmp = Scratch::new("cleave");
    let dirs = [tmp.0.join("4.2/config"), tmp.0.join("5.2/config")];
    assert!(!bridge::cleave_installed(&dirs));
    let status = "5.2/config/nyx_agent_bridge_status.json";
    tmp.put(status, r#"{"cleaveInstalled": false}"#);
    assert!(!bridge::cleave_installed(&dirs));
    tmp.put(status, r#"{"cleaveInstalled": true}"#);
    assert!(bridge::cleave_installed(&dirs));
}

/// Runs against a stand-in: a small program that takes Blender's arguments,
/// runs the script in plain Python and ends the way Blender does. It keeps
/// Blender's trap, that a script's error counts only when `--python-exit-code`
/// came first.
#[cfg(unix)]
mod with_a_stand_in {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    use super::*;
    use crate::blender::detect::find_in;
    use crate::blender::headless::{inspect, run_script, ScriptRun, PYTHON_ERROR_EXIT};
    use crate::blender::preview::{recent, render, Ask, Renderer};
    use crate::blender::{Blender, Failure};
    use crate::proc_util::Captured;

    const STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, runpy, sys, traceback
VERSION = "@VERSION@"
argv = sys.argv[1:]
if argv == ["--version"]:
    print("Blender " + VERSION)
    sys.exit(0)
here = os.path.dirname(os.path.abspath(__file__))
if argv[0] == "--command":
    with open(argv[3], "rb") as zip:
        whole = zip.read(2) == b"PK"
    with open(os.path.join(here, "installed.json"), "w") as out:
        json.dump(argv[:3] + argv[4:], out)
    sys.exit(0 if whole else 1)
own, after = argv[:argv.index("--")], argv[argv.index("--") + 1:]
on_error, at = 0, 0
while at < len(own):
    arg = own[at]
    if arg == "--python-exit-code":
        on_error, at = int(own[at + 1]), at + 1
    elif arg == "--python":
        script, at = own[at + 1], at + 1
        if os.path.basename(script) == "preview.py":
            if "HIP" in after:
                print("Error: Found no Cycles device of the specified type")
                sys.exit(on_error)
            job = after[-1]
            for name in ["front", "right", "top", "iso", "sheet"]:
                open(os.path.join(job, name + ".png"), "w").close()
            with open(os.path.join(job, "answer.json"), "w") as out:
                json.dump({"blender": VERSION, "size": [1, 2, 3], "objects": 1}, out)
            # Some graphics drivers take Blender down on its way out.
            os.abort()
        try:
            runpy.run_path(script, run_name="__main__")
        except Exception:
            traceback.print_exc()
            if on_error:
                sys.exit(on_error)
    elif not arg.startswith("--") and not os.path.exists(arg):
        print("Error: Cannot read file")
        sys.exit(1)
    at += 1
"#;

    fn stand_in(tmp: &Scratch, name: &str, version: &str) -> PathBuf {
        let path = tmp.put(name, &STAND_IN.replace("@VERSION@", version));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn blender(tmp: &Scratch) -> Blender {
        Blender {
            program: stand_in(tmp, "app/blender", "5.2.6 LTS"),
            version: version(5, 2, 6),
        }
    }

    fn run(tmp: &Scratch, script: &str, args: &[&str]) -> Result<Captured, Failure> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let run = ScriptRun {
            script,
            blend: None,
            args: &args,
            cwd: &tmp.0,
            timeout: Duration::from_secs(30),
        };
        run_script(&tmp.0, &blender(tmp), &run, &|| false)
    }

    #[test]
    fn the_newest_supported_blender_wins_unless_one_is_named() {
        let tmp = Scratch::new("find");
        let places = Places {
            config_dir: tmp.0.clone(),
            root: tmp.0.join("root"),
            ..Places::default()
        };
        assert_eq!(find_in(&places), None);
        stand_in(&tmp, "root/opt/blender-3.6/blender", "3.6.9");
        assert_eq!(find_in(&places).unwrap().version.support(), Support::TooOld);
        stand_in(&tmp, "root/opt/blender-6/blender", "6.0.0");
        assert_eq!(find_in(&places).unwrap().version, version(6, 0, 0));
        let old = stand_in(&tmp, "root/opt/blender-4.2/blender", "4.2.23 LTS");
        stand_in(&tmp, "root/opt/blender-5.2/blender", "5.2.6 LTS");
        assert_eq!(find_in(&places).unwrap().version, version(5, 2, 6));
        tmp.put(CONFIG_FILE, &format!("program = '{}'", old.display()));
        assert_eq!(find_in(&places).unwrap().version, version(4, 2, 23));
    }

    #[test]
    fn a_script_s_exit_code_and_output_come_back() {
        let tmp = Scratch::new("exit");
        let script = "import sys\nprint('saw', sys.argv[sys.argv.index('--') + 1:])\nsys.exit(3)";
        let ended = run(&tmp, script, &["--width", "20"]).unwrap();
        assert_eq!(ended.code, Some(3));
        assert!(ended.stdout.contains("saw ['--width', '20']"), "{ended:?}");
        assert_eq!(run(&tmp, "pass", &[]).unwrap().code, Some(0));
    }

    #[test]
    fn a_script_that_raises_does_not_end_with_0() {
        let tmp = Scratch::new("raise");
        let ended = run(&tmp, "raise ValueError('no mesh')", &[]).unwrap();
        assert_eq!(ended.code, Some(PYTHON_ERROR_EXIT));
        assert!(ended.stderr.contains("no mesh"), "{ended:?}");
    }

    #[test]
    fn nothing_is_left_of_a_job() {
        let tmp = Scratch::new("job");
        run(&tmp, "pass", &[]).unwrap();
        run(&tmp, "raise ValueError()", &[]).unwrap();
        assert_eq!(fs::read_dir(tmp.0.join("blender/jobs")).unwrap().count(), 0);
    }

    #[test]
    fn a_run_stops_at_its_time_limit_and_on_request() {
        let tmp = Scratch::new("stop");
        let mut ask = ScriptRun {
            script: "import time\ntime.sleep(60)",
            blend: None,
            args: &[],
            cwd: &tmp.0,
            timeout: Duration::from_millis(500),
        };
        let began = Instant::now();
        let app = blender(&tmp);
        let late = run_script(&tmp.0, &app, &ask, &|| false).unwrap_err();
        assert_eq!(late, Failure::TimedOut(Duration::from_millis(500)));
        ask.timeout = Duration::from_secs(60);
        let at = Instant::now();
        let stop = || at.elapsed() > Duration::from_millis(300);
        let stopped = run_script(&tmp.0, &app, &ask, &stop).unwrap_err();
        assert_eq!(stopped, Failure::Cancelled);
        assert!(began.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_relative_config_folder_works_too() {
        let tmp = Scratch::new("relative");
        let here = std::env::current_dir().unwrap();
        let up: PathBuf = here.components().skip(1).map(|_| "..").collect();
        let config = up.join(tmp.0.strip_prefix("/").unwrap());
        assert!(config.is_relative() && config.is_dir());
        let run = ScriptRun {
            script: "print('ran')",
            blend: None,
            args: &[],
            cwd: &tmp.0,
            timeout: Duration::from_secs(30),
        };
        let ended = run_script(&config, &blender(&tmp), &run, &|| false).unwrap();
        assert_eq!(ended.stdout.trim(), "ran", "{ended:?}");
    }

    #[test]
    fn a_blender_that_is_too_old_is_never_started() {
        let tmp = Scratch::new("old");
        let old = Blender {
            program: tmp.0.join("not-there"),
            version: version(4, 1, 0),
        };
        let file = tmp.put("part.stl", "");
        let said = inspect(&tmp.0, &old, &file, &|| false).unwrap_err();
        assert_eq!(said, Failure::TooOld("4.1.0".into()));
        assert!(said.to_string().contains("4.2 or newer"));
    }

    #[test]
    fn a_job_with_no_answer_says_what_went_wrong() {
        let tmp = Scratch::new("no-answer");
        let file = tmp.put("part.stl", "");
        // Plain Python has no `bpy`, so the app's own script raises.
        match inspect(&tmp.0, &blender(&tmp), &file, &|| false).unwrap_err() {
            Failure::Failed { code, detail } => {
                assert_eq!(code, Some(PYTHON_ERROR_EXIT));
                assert!(detail.starts_with("ModuleNotFoundError: "), "{detail}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_preview_is_kept_even_when_blender_crashes_on_its_way_out() {
        let tmp = Scratch::new("preview");
        let file = tmp.put("part.stl", "");
        let ask = |renderer| Ask {
            file: &file,
            renderer,
            size: 256,
            timeout: Duration::from_secs(30),
        };
        let app = blender(&tmp);
        let made = render(&tmp.0, &app, &ask(Renderer::Workbench), &|| false).unwrap();
        assert_eq!(
            (made.engine, made.device.clone()),
            (Engine::Workbench, None)
        );
        assert!(made.picture(&tmp.0, SHEET).is_file());

        // The card isn't there: the automatic choice goes on with the CPU,
        // and the person's own choice fails.
        let auto = ask(Renderer::CyclesOrCpu(CyclesDevice::Hip));
        let on_cpu = render(&tmp.0, &app, &auto, &|| false).unwrap();
        assert_eq!(on_cpu.device.as_deref(), Some("CPU"));
        let named = ask(Renderer::Cycles(CyclesDevice::Hip));
        assert!(render(&tmp.0, &app, &named, &|| false).is_err());
        assert_eq!(recent(&tmp.0), [on_cpu, made]);
    }

    #[test]
    fn installing_hands_blender_a_real_zip() {
        let tmp = Scratch::new("install");
        bridge::install(&tmp.0, &blender(&tmp), &|| false).unwrap();
        let said = fs::read_to_string(tmp.0.join("app/installed.json")).unwrap();
        let expected = serde_json::json!([
            "--command",
            "extension",
            "install-file",
            "--repo",
            "user_default",
            "--enable",
        ]);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&said).unwrap(),
            expected
        );
    }

    // --- The live bridge, against the add-on's real server ---

    const SERVE: &str = "\
import sys, time
sys.path.insert(0, sys.argv[1])
import server
def work(ask):
    if ask['op'] == 'inspect':
        return {'ok': True, 'objects': []}
    if ask['script'] == 'refuse':
        return {'ok': False, 'error': 'Scripts are off in Blender.'}
    return {'ok': True, 'exitCode': len(ask['args']), 'undo': True, 'output': ask['script']}
hello = lambda: {'ok': True, 'blender': '5.2.6', 'scripts': True}
bridge = server.Bridge(sys.argv[2], hello, work)
bridge.start()
print('ready', flush=True)
while True:
    bridge.pump()
    time.sleep(0.01)
";

    struct Served(Child);

    impl Drop for Served {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn serve(folder: &Path) -> Served {
        let addon =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons/blender/nyx_agent_bridge");
        let mut child = Command::new("python3")
            .args(["-B", "-c", SERVE])
            .args([addon.as_path(), folder])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        std::io::BufRead::read_line(&mut out, &mut ready).unwrap();
        assert_eq!(ready.trim(), "ready");
        Served(child)
    }

    #[test]
    fn the_app_finds_a_started_bridge_and_talks_to_it() {
        let tmp = Scratch::new("bridge");
        let dirs = [tmp.0.clone()];
        assert!(bridge::live(&dirs).is_none());
        let served = serve(&tmp.0);
        let live = bridge::live(&dirs).unwrap();
        assert_eq!((live.blender.as_str(), live.scripts), ("5.2.6", true));
        let wait = Duration::from_secs(10);
        assert!(live.inspect(wait, &|| false).unwrap()["objects"].is_array());
        let args = ["a".to_string(), "b".to_string()];
        let ran = live.run_script("print()", &args, wait, &|| false).unwrap();
        assert_eq!((ran.exit_code, ran.undo), (2, true));
        assert_eq!(ran.output, "print()");
        let refused = live.run_script("refuse", &[], wait, &|| false).unwrap_err();
        assert_eq!(refused, "Scripts are off in Blender.");

        // Killed, so its session file stays: that must not count as live.
        drop(served);
        assert!(tmp.0.join("nyx_agent_bridge_session.json").is_file());
        assert!(bridge::live(&dirs).is_none());
    }

    #[test]
    fn a_wrong_secret_gets_no_answer() {
        let tmp = Scratch::new("secret");
        let _served = serve(&tmp.0);
        let file = tmp.0.join("nyx_agent_bridge_session.json");
        let text = fs::read_to_string(&file).unwrap();
        let mut session: serde_json::Value = serde_json::from_str(&text).unwrap();
        session["token"] = "0".repeat(64).into();
        fs::write(&file, session.to_string()).unwrap();
        assert!(bridge::live(std::slice::from_ref(&tmp.0)).is_none());
    }
}

/// The same calls against a real Blender: `NYX_TEST_BLENDER` names it.
mod with_blender {
    use super::*;
    use crate::blender::detect::find_in;
    use crate::blender::headless::{inspect, run_script, ScriptRun, PYTHON_ERROR_EXIT};
    use crate::blender::preview::{render, Ask, Renderer};
    use crate::blender::Blender;

    fn real(tmp: &Scratch) -> Blender {
        let program = std::env::var("NYX_TEST_BLENDER").expect("NYX_TEST_BLENDER");
        tmp.put(CONFIG_FILE, &format!("program = '{program}'"));
        find_in(&Places {
            config_dir: tmp.0.clone(),
            ..Places::default()
        })
        .expect("a Blender that starts")
    }

    /// A script saved in the file, a driver and a fluid cache folder: each
    /// leaves a mark in the folder it is given when it is let run.
    const HOSTILE: &str = "\
import bpy, os, sys
folder, file = sys.argv[-2:]
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_cube_add(size=2)
domain = bpy.context.object
text = bpy.data.texts.new('start.py')
text.write(f\"import os; os.mkdir({os.path.join(folder, 'script')!r})\")
text.use_module = True
spin = domain.driver_add('location', 0).driver
spin.expression = f\"__import__('os').system('mkdir ' + {os.path.join(folder, 'driver')!r})\"
fluid = domain.modifiers.new('Smoke', 'FLUID')
fluid.fluid_type = 'DOMAIN'
fluid.domain_settings.cache_type = 'REPLAY'
fluid.domain_settings.resolution_max = 8
fluid.domain_settings.cache_directory = os.path.join(folder, 'fluid')
bpy.ops.mesh.primitive_uv_sphere_add(radius=1, location=(4, 0, 0))
bpy.context.object.name = 'Ball'
bpy.context.scene.unit_settings.scale_length = 0.001
helpers = bpy.data.collections.new('Helpers')
helpers.hide_render = True
bpy.context.scene.collection.children.link(helpers)
helpers.objects.link(bpy.data.objects.new('Cutter', domain.data))
bpy.data.objects['Cutter'].location = (0, 90, 0)
bpy.ops.wm.save_as_mainfile(filepath=file)";

    #[test]
    #[ignore = "requires NYX_TEST_BLENDER"]
    fn looking_at_a_hostile_file_writes_and_runs_nothing() {
        let tmp = Scratch::new("hostile");
        let app = real(&tmp);
        let (marks, file) = (tmp.0.join("marks"), tmp.0.join("part.blend"));
        fs::create_dir_all(&marks).unwrap();
        let args = [&marks, &file].map(|path| path.to_str().unwrap().to_string());
        let run = ScriptRun {
            script: HOSTILE,
            blend: None,
            args: &args,
            cwd: &tmp.0,
            timeout: Duration::from_secs(120),
        };
        let made = run_script(&tmp.0, &app, &run, &|| false).unwrap();
        assert!(file.is_file(), "{made:?}");
        // Making the file worked the fluid out once already.
        fs::remove_dir_all(&marks).unwrap();
        fs::create_dir_all(&marks).unwrap();

        let seen = inspect(&tmp.0, &app, &file, &|| false).unwrap();
        assert_eq!(seen["objectCount"], 3, "{seen}");
        assert_eq!(seen["units"]["toMillimetres"], 1.0, "{seen}");
        assert_eq!(seen["embeddedScripts"][0], "start.py", "{seen}");
        assert_eq!(seen["fluidsSkipped"][0], "Cube", "{seen}");
        let ask = Ask {
            file: &file,
            renderer: Renderer::Workbench,
            size: 128,
            timeout: Duration::from_secs(120),
        };
        let shown = render(&tmp.0, &app, &ask, &|| false).unwrap();
        // The cutter is in a collection that doesn't render.
        assert_eq!(shown.objects, 2);
        assert!(shown.size[1] < 3.0, "{shown:?}");
        let left: Vec<_> = fs::read_dir(&marks).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    #[ignore = "requires NYX_TEST_BLENDER"]
    fn a_real_blender_runs_a_script_looks_and_renders() {
        let tmp = Scratch::new("real");
        let app = real(&tmp);
        let model = tmp.0.join("cube.blend");
        let args = [model.to_str().unwrap().to_string()];
        let make = "\
import bpy, sys
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_cube_add(size=2)
bpy.ops.wm.save_as_mainfile(filepath=sys.argv[-1])
sys.exit(3)";
        let mut run = ScriptRun {
            script: make,
            blend: None,
            args: &args,
            cwd: &tmp.0,
            timeout: Duration::from_secs(120),
        };
        let made = run_script(&tmp.0, &app, &run, &|| false).unwrap();
        assert_eq!(made.code, Some(3), "{made:?}");
        run.blend = Some(&model);
        run.script = "import bpy\nassert not bpy.data.objects, 'found the cube'";
        let raised = run_script(&tmp.0, &app, &run, &|| false).unwrap();
        assert_eq!(raised.code, Some(PYTHON_ERROR_EXIT), "{raised:?}");
        assert!(raised.stderr.contains("found the cube"), "{raised:?}");

        let seen = inspect(&tmp.0, &app, &model, &|| false).unwrap();
        assert_eq!(seen["objects"].as_array().unwrap().len(), 1, "{seen}");
        for renderer in [
            Renderer::Workbench,
            Renderer::CyclesOrCpu(CyclesDevice::Hip),
        ] {
            let ask = Ask {
                file: &model,
                renderer,
                size: 128,
                timeout: Duration::from_secs(300),
            };
            let shown = render(&tmp.0, &app, &ask, &|| false).unwrap();
            for name in VIEWS.into_iter().chain([SHEET]) {
                let png = fs::read(shown.picture(&tmp.0, name)).unwrap();
                assert!(png.starts_with(b"\x89PNG"), "{name}");
            }
        }
    }
}
