use super::*;
use crate::route::local_autoconfig::tests as fixtures;
use std::os::unix::fs::PermissionsExt;

const SERVER: &str = r#"#!/usr/bin/env python3
import os, sys, json
from http.server import HTTPServer, BaseHTTPRequestHandler

here = os.path.dirname(os.path.abspath(sys.argv[0]))
vulkan = os.path.exists(os.path.join(here, "libggml-vulkan.so"))
if "--list-devices" in sys.argv:
    print("Available devices:")
    if vulkan:
        print("  Vulkan0: AMD Radeon RX 9070 XT (16384 MiB, 16000 MiB free)")
    sys.exit(0)
if "--port" not in sys.argv:
    print("--fit --device --flash-attn --load-mode --parallel --kv-unified --cache-prompt")
    sys.exit(0)

with open(os.path.join(here, "mode")) as f:
    mode = f.read().strip()
args = sys.argv[1:]
device = args[args.index("--device") + 1] if "--device" in args else "auto"
with open(os.path.join(here, "launches"), "a") as f:
    f.write(device + "\n")

def log(line):
    sys.stderr.write(line + "\n")
    sys.stderr.flush()

if device == "none":
    log("load_tensors:          CPU model buffer size =   100.00 MiB")
elif device.startswith("Vulkan"):
    if mode == "vulkan-cpu":
        log("load_tensors:          CPU model buffer size =   100.00 MiB")
    else:
        log("load_tensors:      Vulkan0 model buffer size =   100.00 MiB")
elif mode == "rocm":
    log("load_tensors:        ROCm0 model buffer size =   100.00 MiB")
elif mode == "death":
    log("ggml_cuda_init: found 1 ROCm devices (Total VRAM: 16368 MiB):")
    sys.exit(1)
elif mode == "cpu":
    log("load_tensors:          CPU model buffer size =   100.00 MiB")
else:
    log("load_backend: failed to load ggml-hip.dll: The specified module could not be found.")
    log("load_tensors:          CPU model buffer size =   100.00 MiB")

class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass
    def do_GET(self):
        data = json.dumps({"status": "ok"}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

HTTPServer(("127.0.0.1", int(args[args.index("--port") + 1])), H).serve_forever()
"#;

struct Fixture {
    dir: PathBuf,
    paths: SidecarPaths,
    profile: nyx_core::local_profile::LocalProfile,
    _live: std::sync::MutexGuard<'static, ()>,
    _slot: std::sync::MutexGuard<'static, ()>,
}

impl Fixture {
    fn new(label: &str, mode: &str, vulkan: bool) -> Self {
        let slot = test_lock();
        let live = fixtures::LIVE_TESTS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = crate::harness::test_dir(label);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(dir.join("local")).unwrap();
        let binary = bin.join("llama-server");
        std::fs::write(&binary, SERVER).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(bin.join("mode"), mode).unwrap();
        std::fs::write(bin.join("libggml-hip.so"), b"").unwrap();
        if vulkan {
            std::fs::write(bin.join("libggml-vulkan.so"), b"").unwrap();
        }
        let model = dir.join("model.gguf");
        std::fs::write(&model, fixtures::tiny_gguf()).unwrap();
        let profile = fixtures::rx_9070_xt_for_sidecar();
        autoconfig::set_profile(profile.clone(), dir.join("local"));
        gpu::clear();
        Self {
            dir,
            paths: SidecarPaths { binary, model },
            profile,
            _live: live,
            _slot: slot,
        }
    }

    fn key(&self, backend: Backend) -> String {
        autoconfig::tune_key(
            &self.paths.model,
            nyx_core::gguf::model_bytes(&self.paths.model),
            &self.profile,
            backend,
        )
    }

    fn start(&self) -> Sidecar {
        let planned = autoconfig::launch_for(&self.paths.binary, &self.paths.model)
            .unwrap()
            .expect("planned launch");
        start_planned(&self.paths, Some(planned)).expect("model starts")
    }

    fn launches(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("bin/launches"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn tuned(&self) -> std::collections::BTreeMap<String, autoconfig::Tuned> {
        autoconfig::load_tuned(&self.dir.join("local"))
    }

    fn failed(&self, backend: Backend) -> Option<String> {
        let dir = self.dir.join("local");
        let build = nyx_core::runtime_download::installed_build(&self.dir);
        super::super::local_backend::load(&dir)
            .get(&super::super::local_backend::key(
                &self.profile,
                build,
                backend,
            ))
            .map(|v| v.why.clone())
    }

    fn seed(&self, backend: Backend) {
        autoconfig::save_tuned(
            &self.dir.join("local"),
            &self.key(backend),
            &autoconfig::Tuned {
                ngl: 2,
                n_cpu_moe: None,
                ctx: 4096,
                kv: autoconfig::KvType::Q8,
                cpu_only: false,
                clean: 0,
                batch: None,
            },
        )
        .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        autoconfig::forget_profile();
        gpu::clear();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn failed_hip_load_on_9070_xt_retries_vulkan_and_tunes_vulkan() {
    let f = Fixture::new("gpu-hip-vulkan", "hip", true);
    f.seed(Backend::Rocm);
    let side = f.start();
    assert_eq!(f.launches(), ["auto", "Vulkan0"]);
    assert_eq!(side.launch.as_ref().unwrap().backend, Backend::Vulkan);
    assert!(side.alive());
    let tuned = f.tuned();
    assert!(!tuned.contains_key(&f.key(Backend::Rocm)), "{tuned:?}");
    let cpu = &tuned[&f.key(Backend::Cpu)];
    assert!(cpu.cpu_only);
    assert_eq!(cpu.ngl, 0);
    let vk = &tuned[&f.key(Backend::Vulkan)];
    assert!(!vk.cpu_only);
    assert!(vk.ngl > 0);
    assert_eq!(
        f.failed(Backend::Rocm).as_deref(),
        Some("ggml-hip.dll: The specified module could not be found.")
    );
    assert_eq!(f.failed(Backend::Vulkan), None);
    let notice = gpu_notice().expect("visible fallback");
    assert_eq!(
        notice.title,
        "Running on Vulkan — GPU backend failed to load"
    );
}

#[test]
fn failed_hip_load_without_vulkan_restarts_on_cpu_and_tells_the_user() {
    let f = Fixture::new("gpu-hip-cpu", "hip", false);
    let side = f.start();
    assert_eq!(f.launches(), ["auto", "none"]);
    let launch = side.launch.as_ref().unwrap();
    assert_eq!(launch.backend, Backend::Cpu);
    assert!(launch.cpu_only);
    let tuned = f.tuned();
    assert_eq!(
        tuned.keys().cloned().collect::<Vec<_>>(),
        vec![f.key(Backend::Cpu)]
    );
    assert!(tuned[&f.key(Backend::Cpu)].cpu_only);
    let notice = gpu_notice().expect("visible fallback");
    assert_eq!(notice.title, "Running on CPU — GPU backend failed to load");
    assert_eq!(
        notice.reason,
        "ggml-hip.dll: The specified module could not be found."
    );
    assert!(notice.get_engine);
    drop(side);

    // The next start plans directly on the CPU and still explains why.
    gpu::clear();
    let next = f.start();
    assert_eq!(next.launch.as_ref().unwrap().backend, Backend::Cpu);
    assert_eq!(f.launches(), ["auto", "none", "none"]);
    assert_eq!(
        gpu_notice().unwrap().title,
        "Running on CPU — GPU backend failed to load"
    );
}

#[test]
fn cpu_weights_on_both_gpu_backends_end_on_an_explicit_cpu_launch() {
    let f = Fixture::new("gpu-both-cpu", "cpu", true);
    std::fs::write(f.dir.join("bin/mode"), "vulkan-cpu").unwrap();
    // The first launch uses ROCm; make it load on the CPU as well.
    let script = SERVER.replace(
        "elif mode == \"cpu\":",
        "elif mode == \"cpu\" or mode == \"vulkan-cpu\":",
    );
    std::fs::write(&f.paths.binary, script).unwrap();
    let side = f.start();
    assert_eq!(f.launches(), ["auto", "Vulkan0", "none"]);
    assert_eq!(side.launch.as_ref().unwrap().backend, Backend::Cpu);
    assert_eq!(
        f.failed(Backend::Rocm).as_deref(),
        Some("the model loaded on the CPU although ROCm was planned")
    );
    assert_eq!(
        f.failed(Backend::Vulkan).as_deref(),
        Some("the model loaded on the CPU although Vulkan was planned")
    );
    assert_eq!(
        f.tuned().keys().cloned().collect::<Vec<_>>(),
        vec![f.key(Backend::Cpu)]
    );
}

#[test]
fn rocm_death_retries_vulkan_before_cpu() {
    let f = Fixture::new("gpu-death-vulkan", "death", true);
    let side = f.start();
    assert_eq!(f.launches().last().map(String::as_str), Some("Vulkan0"));
    assert_eq!(side.launch.as_ref().unwrap().backend, Backend::Vulkan);
    let why = f.failed(Backend::Rocm).expect("ROCm failure recorded");
    assert!(why.contains("the ROCm GPU backend failed"), "{why}");
    assert_eq!(f.failed(Backend::Vulkan), None);
}

#[test]
fn rocm_death_without_vulkan_shows_the_reason_and_get_engine() {
    let f = Fixture::new("gpu-death-cpu", "death", false);
    let side = f.start();
    assert_eq!(f.launches().last().map(String::as_str), Some("none"));
    assert_eq!(side.launch.as_ref().unwrap().backend, Backend::Cpu);
    let notice = gpu_notice().expect("visible fallback");
    assert!(
        notice.reason.contains("the ROCm GPU backend failed"),
        "{notice:?}"
    );
    assert!(notice.get_engine);
    assert!(!f.tuned().contains_key(&f.key(Backend::Rocm)));
    assert!(f.tuned()[&f.key(Backend::Cpu)].cpu_only);
}

#[test]
fn successful_rocm_load_keeps_the_rocm_backend() {
    let f = Fixture::new("gpu-rocm-ok", "rocm", true);
    let side = f.start();
    assert_eq!(f.launches(), ["auto"]);
    assert_eq!(side.launch.as_ref().unwrap().backend, Backend::Rocm);
    assert_eq!(f.failed(Backend::Rocm), None);
    assert_eq!(gpu_notice(), None);
}

#[test]
fn old_cpu_tuning_under_a_gpu_key_moves_to_the_cpu_key() {
    let f = Fixture::new("gpu-old-tuning", "rocm", false);
    let dir = f.dir.join("local");
    let old = autoconfig::Tuned {
        ngl: 0,
        n_cpu_moe: None,
        ctx: 2048,
        kv: autoconfig::KvType::Q8,
        cpu_only: true,
        clean: 0,
        batch: None,
    };
    let raw = std::collections::BTreeMap::from([(f.key(Backend::Rocm), old.clone())]);
    std::fs::write(
        dir.join(autoconfig::AUTOTUNE_FILE),
        serde_json::to_vec(&raw).unwrap(),
    )
    .unwrap();
    let tuned = f.tuned();
    assert_eq!(tuned.len(), 1);
    assert_eq!(tuned[&f.key(Backend::Cpu)], old);
}

#[test]
fn unplanned_launch_keeps_a_working_gpu_when_another_backend_is_missing() {
    let f = Fixture::new("gpu-bare-vulkan", "bare", true);
    let script = SERVER.replace(
        "elif mode == \"cpu\":",
        "elif mode == \"bare\":\n    log(\"load_backend: failed to load ggml-cuda.dll: missing library\")\n    log(\"load_tensors:      Vulkan0 model buffer size =   100.00 MiB\")\nelif mode == \"cpu\":",
    );
    std::fs::write(&f.paths.binary, script).unwrap();
    let side = start_planned(&f.paths, None).expect("model starts");
    assert_eq!(f.launches(), ["auto"]);
    assert_eq!(side.backend_from_log(), Some(Backend::Vulkan));
    assert!(side.alive());
    assert_eq!(gpu_notice(), None);
}

#[test]
fn vulkan_memory_recovery_to_zero_layers_reports_cpu() {
    let f = Fixture::new("gpu-vulkan-oom", "hip", true);
    let script = SERVER.replace(
        "elif device.startswith(\"Vulkan\"):",
        "elif device.startswith(\"Vulkan\") and \"-ngl\" in args and args[args.index(\"-ngl\") + 1] == \"0\":\n    log(\"server is ready\")\nelif device.startswith(\"Vulkan\"):\n    log(\"out of memory\")\n    sys.exit(1)\nelif False:",
    );
    std::fs::write(&f.paths.binary, script).unwrap();
    let mut planned = autoconfig::launch_for(&f.paths.binary, &f.paths.model)
        .unwrap()
        .expect("planned launch");
    planned.0.fit = false;
    planned.0.ngl = 1;
    planned.0.ctx = 4096;
    planned.0.n_cpu_moe = None;
    planned.0.draft = None;
    planned.0.projector = None;
    let side = start_planned(&f.paths, Some(planned)).expect("model starts");
    let l = side.launch.as_ref().unwrap();
    assert_eq!(l.backend, Backend::Vulkan);
    assert_eq!(l.ngl, 0);
    let notice = gpu_notice().expect("visible fallback");
    assert_eq!(notice.title, "Running on CPU — GPU backend failed to load");
    assert!(notice.get_engine);
}

/// Starts a mixture of experts on an engine that runs out of memory until
/// `fits` (a Python test over `ngl` and `moe`) holds, and gives the
/// `(ngl, n_cpu_moe)` of each start.
fn start_moe(f: &Fixture, fits: &str) -> (Result<Sidecar, String>, Vec<String>) {
    let script = SERVER.replace(
        "elif mode == \"rocm\":",
        &format!(
            r#"elif mode == "rocm":
    def after(flag):
        return int(args[args.index(flag) + 1]) if flag in args else 0
    ngl, moe = after("-ngl"), after("--n-cpu-moe")
    with open(os.path.join(here, "tries"), "a") as f:
        f.write("%d/%d\n" % (ngl, moe))
    if not ({fits}):
        log("alloc_tensor_range: failed to allocate ROCm0 buffer of size 2097152000")
        sys.exit(1)"#
        ),
    );
    std::fs::write(&f.paths.binary, script).unwrap();
    let mut planned = autoconfig::launch_for(&f.paths.binary, &f.paths.model)
        .unwrap()
        .expect("planned launch");
    let l = &mut planned.0;
    l.placement = autoconfig::Placement::Split;
    (l.fit, l.ngl, l.all_layers) = (false, 41, 41);
    // 16,000 MB of experts: 400 a layer.
    (l.n_cpu_moe, l.experts_mb) = (Some(20), Some(16_000));
    (l.ctx, l.draft, l.projector) = (8_192, None, None);
    let side = start_planned(&f.paths, Some(planned));
    let tries = std::fs::read_to_string(f.dir.join("bin/tries")).unwrap();
    (side, tries.lines().map(str::to_string).collect())
}

#[test]
fn a_mixture_that_runs_out_of_memory_restarts_with_more_experts_in_ram() {
    let f = Fixture::new("moe-oom-retry", "rocm", false);
    let (side, tries) = start_moe(&f, "moe >= 30");
    let side = side.expect("model starts");
    // The log asked for 2,000 MB: five more layers each time.
    assert_eq!(tries, ["41/20", "41/25", "41/30"]);
    assert_eq!(side.launch.as_ref().unwrap().n_cpu_moe, Some(30));
    let tuned = &f.tuned()[&f.key(Backend::Rocm)];
    assert_eq!((tuned.ngl, tuned.n_cpu_moe), (41, Some(30)));
    // It still runs on the GPU: nothing to tell the user.
    assert_eq!(gpu_notice(), None);
}

#[test]
fn a_mixture_still_out_of_memory_runs_partly_on_the_cpu_and_says_so() {
    let f = Fixture::new("moe-oom-partial", "rocm", false);
    let (side, tries) = start_moe(&f, "ngl <= 20 and moe >= 40");
    let side = side.expect("model starts");
    assert_eq!(tries, ["41/20", "41/25", "41/30", "41/35", "20/40"]);
    let l = side.launch.as_ref().unwrap();
    assert_eq!((l.ngl, l.n_cpu_moe, l.cpu_only), (20, Some(40), false));
    let notice = gpu_notice().expect("visible fallback");
    assert_eq!(
        notice.title,
        "Running partly on the CPU — not enough free GPU memory"
    );
    assert_eq!(
        notice.reason,
        "The model ran out of GPU memory, so 20 of its 41 layers are on the GPU and the rest run on the CPU. Replies will be slower."
    );
    assert!(!notice.get_engine);
    drop(side);

    // The next start uses what was saved: it fits at once, and is as slow.
    gpu::clear();
    let mut planned = autoconfig::launch_for(&f.paths.binary, &f.paths.model)
        .unwrap()
        .expect("planned launch");
    let saved = &f.tuned()[&f.key(Backend::Rocm)];
    let l = &mut planned.0;
    (l.fit, l.placement) = (false, autoconfig::Placement::Split);
    (l.ngl, l.all_layers) = (saved.ngl, 41);
    (l.n_cpu_moe, l.experts_mb) = (saved.n_cpu_moe, Some(16_000));
    start_planned(&f.paths, Some(planned)).expect("model starts again");
    let tries = std::fs::read_to_string(f.dir.join("bin/tries")).unwrap();
    assert_eq!(tries.lines().count(), 6);
    assert_eq!(gpu_notice().expect("still visible").reason, notice.reason);
}

#[test]
fn a_mixture_that_fits_nowhere_stops_after_the_last_try() {
    let f = Fixture::new("moe-oom-gives-up", "rocm", false);
    let (side, tries) = start_moe(&f, "False");
    let Err(err) = side else {
        panic!("no start fits");
    };
    assert!(
        err.starts_with("the local model ran out of memory"),
        "{err}"
    );
    assert_eq!(tries.len(), 5);
    assert_eq!(gpu_notice(), None);
}

#[test]
fn the_cpu_fallback_offers_vulkan_everywhere_but_macos() {
    for os in ["linux", "windows"] {
        assert_eq!(
            gpu::fallback_text(os, false),
            (
                "Running on CPU — GPU backend failed to load",
                "Use Get engine in Settings → Local AI to install the standard engine with Vulkan, or update the graphics driver."
            )
        );
    }
    assert_eq!(
        gpu::fallback_text("macos", false),
        (
            "Running on CPU — GPU backend failed to load",
            "Use Get engine to update the local engine and its Metal backend, or install the latest macOS update."
        )
    );
}
