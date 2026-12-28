use super::*;
use crate::route::local_autoconfig::tests as fixtures;
use std::os::unix::fs::PermissionsExt;

/// A `llama-server` that says which backend it loaded and how fast it is.
/// `mode` is `ok`, `cpu` (the GPU backend didn't load) or `death`; `speed` is
/// its decode speed. It writes down each start with the override it got, and
/// each timed prompt's `cache_prompt`.
const SERVER: &str = r#"#!/usr/bin/env python3
import os, sys, json
from http.server import HTTPServer, BaseHTTPRequestHandler

here = os.path.dirname(os.path.abspath(sys.argv[0]))
rocm = os.path.exists(os.path.join(here, "libggml-hip.so"))
name = "ROCm0" if rocm else "Vulkan0"
if "--list-devices" in sys.argv:
    print("Available devices:")
    print("  " + name + ": AMD Radeon RX 9070 XT (16384 MiB, 16000 MiB free)")
    sys.exit(0)
if "--port" not in sys.argv:
    print("--fit --device --flash-attn --load-mode --parallel --kv-unified --cache-prompt")
    sys.exit(0)

def read(name):
    with open(os.path.join(here, name)) as f:
        return f.read().strip()
def note(name, line):
    with open(os.path.join(here, name), "a") as f:
        f.write(line + "\n")
def log(line):
    sys.stderr.write(line + "\n")
    sys.stderr.flush()

args = sys.argv[1:]
device = args[args.index("--device") + 1] if "--device" in args else "auto"
note("launches", os.environ.get("HSA_OVERRIDE_GFX_VERSION", "none"))
mode = read("mode")
if mode == "death":
    log("ggml_cuda_init: found 1 ROCm devices (Total VRAM: 16368 MiB):")
    sys.exit(1)
if device == "none" or mode == "cpu":
    log("load_tensors:          CPU model buffer size =   100.00 MiB")
else:
    log("load_tensors:        " + name + " model buffer size =   100.00 MiB")

class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass
    def reply(self, body):
        data = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def do_GET(self):
        self.reply({"status": "ok"})
    def do_POST(self):
        ask = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if ask["max_tokens"] == 32:
            note("timed", str(ask.get("cache_prompt")))
        self.reply({
            "choices": [{"message": {"content": "ok"}}],
            "timings": {"predicted_per_second": float(read("speed")), "prompt_per_second": 1000.0},
        })

HTTPServer(("127.0.0.1", int(args[args.index("--port") + 1])), H).serve_forever()
"#;

/// An AMD computer with ROCm installed and both engines in place.
struct Fixture {
    dir: PathBuf,
    paths: SidecarPaths,
    old_env: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _live: std::sync::MutexGuard<'static, ()>,
    _slot: std::sync::MutexGuard<'static, ()>,
}

impl Fixture {
    fn new(label: &str, vulkan: f64, rocm: f64) -> Self {
        let slot = local_sidecar::test_lock();
        let live = fixtures::LIVE_TESTS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = crate::harness::test_dir(label);
        std::fs::create_dir_all(dir.join("local")).unwrap();
        let libs = dir.join("rocm-libs");
        std::fs::create_dir_all(&libs).unwrap();
        for lib in ["libamdhip64.so.7", "libhipblas.so.3", "librocblas.so.5"] {
            std::fs::write(libs.join(lib), b"").unwrap();
        }
        let kernels = libs.join("rocblas/library");
        std::fs::create_dir_all(&kernels).unwrap();
        std::fs::write(kernels.join("TensileLibrary_lazy_gfx1201.dat"), b"").unwrap();
        let old_env = [
            "LD_LIBRARY_PATH",
            "NYX_LLAMA_SERVER",
            "GROKHUB_LLAMA_SERVER",
        ]
        .map(|k| (k, std::env::var_os(k)))
        .into();
        // SAFETY: tests that touch the environment run one at a time.
        unsafe {
            std::env::set_var("LD_LIBRARY_PATH", &libs);
            std::env::remove_var("NYX_LLAMA_SERVER");
            std::env::remove_var("GROKHUB_LLAMA_SERVER");
        }
        let models = dir.join("models");
        std::fs::create_dir_all(&models).unwrap();
        let model = models.join("model.gguf");
        std::fs::write(&model, fixtures::tiny_gguf()).unwrap();
        let f = Self {
            paths: SidecarPaths {
                binary: rd::server_path(&dir),
                model,
            },
            dir,
            old_env,
            _live: live,
            _slot: slot,
        };
        f.engine(&f.dir, "b13695", None, "libggml-vulkan.so", vulkan);
        f.rocm_engine(rocm);
        let mut profile = fixtures::rx_9070_xt_for_sidecar();
        for g in &mut profile.gpus {
            g.device_id = Some("0x7550".into());
            g.gfx = Some("gfx1201".into());
        }
        autoconfig::set_profile(profile, f.dir.join("local"));
        local_sidecar::clear_gpu_notice();
        local_sidecar::clear_paths_cache();
        REFUSED.lock().unwrap_or_else(|e| e.into_inner()).clear();
        crate::route::local::set_enabled(true);
        f
    }

    fn engine(&self, config: &Path, build: &str, variant: Option<&str>, lib: &str, speed: f64) {
        let bin = rd::bin_dir(config);
        std::fs::create_dir_all(&bin).unwrap();
        let server = rd::server_path(config);
        std::fs::write(&server, SERVER).unwrap();
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(bin.join(lib), b"").unwrap();
        std::fs::write(bin.join("mode"), "ok").unwrap();
        std::fs::write(bin.join("speed"), speed.to_string()).unwrap();
        std::fs::write(
            bin.join("engine.json"),
            serde_json::json!({"version": build, "variant": variant}).to_string(),
        )
        .unwrap();
    }

    fn rocm_engine(&self, speed: f64) {
        let dir = re::rocm_dir(&self.dir);
        self.engine(&dir, "b13468", Some("rocm"), "libggml-hip.so", speed);
    }

    fn rocm(&self, file: &str) -> PathBuf {
        rd::bin_dir(&re::rocm_dir(&self.dir)).join(file)
    }

    fn run(&self) -> Result<String, String> {
        run(&self.dir, &NoNet)
    }

    fn picked(&self) -> PathBuf {
        repick(&self.paths).binary
    }

    fn launches(&self, bin: PathBuf) -> Vec<String> {
        std::fs::read_to_string(bin.join("launches"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        crate::route::local::set_enabled(false);
        autoconfig::forget_profile();
        local_sidecar::clear_gpu_notice();
        local_sidecar::clear_paths_cache();
        for (k, v) in &self.old_env {
            // SAFETY: as in `new`.
            match v {
                Some(v) => unsafe { std::env::set_var(k, v) },
                None => unsafe { std::env::remove_var(k) },
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Every download fails.
struct NoNet;

impl rd::Fetch for NoNet {
    fn open(&self, _: &str, _: u64) -> Result<nyx_core::model_download::Opened, String> {
        Err("no network".into())
    }
}

#[test]
fn a_faster_rocm_is_kept_and_the_next_start_uses_it() {
    let f = Fixture::new("engine-ab-rocm", 40.0, 80.0);
    assert_eq!(f.picked(), rd::server_path(&f.dir), "Vulkan until measured");
    assert_eq!(
        view(&f.dir).unwrap(),
        "Using Vulkan. ROCm hasn't been compared yet."
    );

    let line = "Using ROCm: 80 tokens/s, Vulkan 40 tokens/s.";
    assert_eq!(f.run().as_deref(), Ok(line));
    assert_eq!(view(&f.dir).unwrap(), line);
    // Three timed replies each, all reading the whole prompt.
    for timed in [rd::bin_dir(&f.dir).join("timed"), f.rocm("timed")] {
        assert_eq!(
            std::fs::read_to_string(timed).unwrap(),
            "False\nFalse\nFalse\n"
        );
    }

    assert_eq!(f.picked(), f.rocm("llama-server"));
    let side = local_sidecar::start(&f.paths).expect("starts");
    assert_eq!(side.binary, f.rocm("llama-server"));
    assert_eq!(side.verify_backend(), Some(Backend::Rocm));
}

#[test]
fn a_slower_rocm_is_removed_and_vulkan_stays() {
    let f = Fixture::new("engine-ab-vulkan", 80.0, 60.0);
    assert_eq!(
        f.run().as_deref(),
        Ok("Using Vulkan: 80 tokens/s, ROCm 60 tokens/s.")
    );
    assert!(!re::rocm_dir(&f.dir).exists());
    assert_eq!(f.picked(), rd::server_path(&f.dir));
}

#[test]
fn a_rocm_that_loads_on_the_cpu_loses_without_a_warning() {
    let f = Fixture::new("engine-ab-cpu", 20.0, 90.0);
    std::fs::write(f.rocm("mode"), "cpu").unwrap();
    assert_eq!(
        f.run().as_deref(),
        Ok("Using Vulkan: 20 tokens/s. ROCm didn't work: the model ran on CPU instead of ROCm.")
    );
    assert_eq!(f.picked(), rd::server_path(&f.dir));
    assert_eq!(local_sidecar::gpu_notice(), None);
    // Nor on the next start, which reads the failures it remembers.
    let side = local_sidecar::start(&f.paths).expect("starts");
    assert_eq!(side.verify_backend(), Some(Backend::Vulkan));
    assert_eq!(local_sidecar::gpu_notice(), None);
}

#[test]
fn a_busy_or_switched_off_model_is_never_stopped() {
    let f = Fixture::new("engine-ab-busy", 40.0, 80.0);
    {
        let _reply = local_sidecar::busy();
        assert_eq!(
            f.run().unwrap_err(),
            "The model is busy with a reply. Compare the engines after it."
        );
    }
    crate::route::local::set_enabled(false);
    assert_eq!(f.run().unwrap_err(), "Local AI is off.");
    assert!(f.launches(rd::bin_dir(&f.dir)).is_empty());
    assert_eq!(re::load(&f.dir), None);
}

#[test]
fn only_problems_of_the_engine_itself_count_against_it() {
    assert!(passing("a background picture is using the graphics card"));
    assert!(passing("bind: address already in use"));
    assert!(!passing("the model ran on CPU instead of ROCm."));
    assert!(!passing("llama-server exited with status 1"));
}

#[test]
fn a_win_whose_engine_is_gone_is_compared_again() {
    let f = Fixture::new("engine-ab-gone", 40.0, 80.0);
    set_fetcher(Box::new(|| Box::new(NoNet)));
    f.run().expect("compared");
    assert!(!due(&f.dir));
    std::fs::remove_dir_all(re::rocm_dir(&f.dir)).unwrap();
    assert!(due(&f.dir));
    assert_eq!(view(&f.dir).unwrap(), NOT_COMPARED);
    assert_eq!(f.picked(), rd::server_path(&f.dir));
}

#[test]
fn a_rocm_that_fails_after_it_won_falls_back_to_vulkan() {
    let f = Fixture::new("engine-ab-fallback", 40.0, 80.0);
    f.run().expect("compared");
    std::fs::write(f.rocm("mode"), "death").unwrap();
    let side = local_sidecar::start(&f.paths).expect("the standard engine starts");
    assert_eq!(side.binary, rd::server_path(&f.dir));
    assert_eq!(side.verify_backend(), Some(Backend::Vulkan));
    drop(side);
    // The next start doesn't try it again.
    let before = f.launches(rd::bin_dir(&re::rocm_dir(&f.dir))).len();
    let side = local_sidecar::start(&f.paths).expect("starts");
    assert_eq!(side.binary, rd::server_path(&f.dir));
    assert_eq!(f.launches(rd::bin_dir(&re::rocm_dir(&f.dir))).len(), before);
    assert_eq!(
        view(&f.dir).unwrap(),
        "Using Vulkan: ROCm was faster but failed later."
    );
    drop(side);
    // Comparing again gives it another chance.
    std::fs::write(f.rocm("mode"), "ok").unwrap();
    assert_eq!(
        f.run().as_deref(),
        Ok("Using ROCm: 80 tokens/s, Vulkan 40 tokens/s.")
    );
    assert_eq!(f.picked(), f.rocm("llama-server"));
}

#[test]
fn an_override_from_outside_never_reaches_the_rocm_engine() {
    let mut f = Fixture::new("engine-ab-env", 40.0, 80.0);
    f.old_env
        .push((HSA_OVERRIDE, std::env::var_os(HSA_OVERRIDE)));
    // SAFETY: as in `Fixture::new`.
    unsafe { std::env::set_var(HSA_OVERRIDE, "9.9.9") };
    f.run().expect("compared");
    assert_eq!(f.launches(rd::bin_dir(&f.dir)), ["9.9.9"]);
    assert_eq!(f.launches(rd::bin_dir(&re::rocm_dir(&f.dir))), ["none"]);
}

#[test]
fn a_failed_download_decides_nothing() {
    let f = Fixture::new("engine-ab-download", 40.0, 80.0);
    std::fs::remove_dir_all(re::rocm_dir(&f.dir)).unwrap();
    let e = f.run().unwrap_err();
    assert!(e.starts_with("Couldn't get the ROCm engine: "), "{e}");
    assert_eq!(re::load(&f.dir), None);
    assert!(
        f.launches(rd::bin_dir(&f.dir)).is_empty(),
        "nothing was timed"
    );
}

#[test]
fn an_unattended_comparison_runs_once_per_setup() {
    let f = Fixture::new("engine-ab-due", 40.0, 80.0);
    set_fetcher(Box::new(|| Box::new(NoNet)));
    crate::route::local::set_enabled(false);
    assert!(!due(&f.dir), "Local AI is off");
    crate::route::local::set_enabled(true);
    assert!(due(&f.dir));
    assert_eq!(
        run_unattended(&f.dir).as_deref(),
        Some("Using ROCm: 80 tokens/s, Vulkan 40 tokens/s.")
    );
    assert!(!due(&f.dir));
    // A new standard engine: the old result no longer holds.
    std::fs::write(
        rd::bin_dir(&f.dir).join("engine.json"),
        r#"{"version":"b13800","variant":null}"#,
    )
    .unwrap();
    assert!(due(&f.dir));
    crate::route::local::set_enabled(false);
    assert_eq!(f.picked(), rd::server_path(&f.dir));
}

#[test]
fn the_self_check_names_the_architecture_and_why_rocm_is_off() {
    let f = Fixture::new("engine-ab-facts", 40.0, 80.0);
    let name = &fixtures::rx_9070_xt_for_sidecar().gpus[0].name;
    let gpu = format!("GPU {name}: architecture gfx1201, PCI id 0x7550.");
    assert_eq!(
        facts(&f.dir),
        [
            gpu.clone(),
            "ROCm engine: Using Vulkan. ROCm hasn't been compared yet.".into()
        ]
    );
    let mut p = autoconfig::profile().unwrap();
    p.gpus[0].gfx = Some("gfx906".into());
    autoconfig::set_profile(p, f.dir.join("local"));
    assert_eq!(
        facts(&f.dir)[1],
        "ROCm engine: not used, because the ROCm engine doesn't support gfx906."
    );
    assert_eq!(view(&f.dir), None);
}
