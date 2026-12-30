use super::*;
use crate::route::local_flags::{self, devices};
use std::collections::BTreeMap;
use std::process::Command;

const HELP: &str = include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");
const DEVICES: &str = "Available devices:
  ROCm0: AMD Radeon Graphics (512 MiB, 512 MiB free)
  ROCm1: AMD Radeon RX 9070 XT (16304 MiB, 16000 MiB free)
";

fn rx9070(os: &'static str) -> LocalProfile {
    let mut igpu = gpu(GpuVendor::Amd, "AMD Radeon Graphics", 512, Some(512));
    igpu.integrated = true;
    let mut p = machine(
        vec![
            gpu(
                GpuVendor::Amd,
                "AMD Radeon RX 9070 XT",
                16_304,
                Some(16_000),
            ),
            igpu,
        ],
        59 * 1024,
        Some(40_000),
        CpuInfo::new(32, 16, 0, CpuSimd::Avx2),
    );
    p.os = os;
    p
}

fn value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

fn snapshot(p: &LocalProfile, l: &LaunchArgs) -> serde_json::Value {
    let windows = p.os == "windows";
    let options = local_flags::parse_options(HELP);
    let mut args = l.to_args();
    let probe = devices::Probe {
        devices: DEVICES.into(),
        ..Default::default()
    };
    let pin = devices::resolve(
        &devices::LaunchContext {
            gpus: &p.gpus,
            planned: &[],
            launch: Some(l),
            backend: l.backend,
            options: &options,
            windows,
        },
        &probe,
        &mut args,
        &|_| false,
    );
    let mut cmd = Command::new("llama-server");
    cmd.envs(l.run.env());
    cmd.envs(local_flags::hip_visible_env(l.backend, &p.gpus, |_| false));
    cmd.envs(local_flags::rocm_table_env_for(
        windows,
        l.backend,
        l.rocm_table || l.ple.is_some(),
    ));
    pin.apply(&mut cmd);
    if l.runs_on_cpu() {
        local_flags::clear_gpu_env(&mut cmd);
    }
    let env: BTreeMap<String, String> = cmd
        .get_envs()
        .filter_map(|(k, v)| {
            v.map(|v| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
        })
        .collect();
    serde_json::json!({ "args": args, "env": env })
}

fn cases(p: &LocalProfile) -> BTreeMap<String, serde_json::Value> {
    let none = Overrides::default();
    let plan = |m: &GgufMeta, b, s, o: &Overrides| autoconfig(p, m, b, s, o, None);
    let dense = plan(&dense_4b(), Backend::Rocm, GovState::Normal, &none);
    let ramp = plan(&dense_4b(), Backend::Rocm, GovState::RampUp, &none);
    let throttle = plan(&dense_4b(), Backend::Rocm, GovState::Throttle, &none);
    let moe = plan(&moe_26b(), Backend::Rocm, GovState::Normal, &none);
    let manual = plan(
        &moe_26b(),
        Backend::Rocm,
        GovState::Normal,
        &Overrides {
            ngl: Some(31),
            n_cpu_moe: Some(12),
            ..Default::default()
        },
    );
    let mut out = BTreeMap::new();
    out.insert("dense".into(), snapshot(p, &dense));
    out.insert("ramp_up".into(), snapshot(p, &ramp));
    out.insert("throttle".into(), snapshot(p, &throttle));
    out.insert("moe".into(), snapshot(p, &moe));
    out.insert(
        "moe_fit_fallback".into(),
        snapshot(p, &fallback_from_fit(&moe)),
    );
    out.insert("moe_manual".into(), snapshot(p, &manual));
    out.insert("cpu_fallback".into(), snapshot(p, &on_cpu(&ramp)));
    out
}

fn check_golden(os: &'static str, fixture: &str) {
    let p = rx9070(os);
    let actual = serde_json::to_value(cases(&p)).unwrap();
    let expected: serde_json::Value = serde_json::from_str(fixture).unwrap();
    assert_eq!(
        actual,
        expected,
        "{os} launch differs; actual:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[test]
fn gfx1201_16gb_59gb_linux_launch_matches_golden() {
    check_golden(
        "linux",
        include_str!("../../tests/fixtures/launch_gfx1201_linux.json"),
    );
}

#[test]
fn gfx1201_16gb_59gb_windows_launch_matches_golden() {
    check_golden(
        "windows",
        include_str!("../../tests/fixtures/launch_gfx1201_windows.json"),
    );
}

#[test]
fn batch_threads_use_performance_cores_unless_advanced_allows_smt() {
    for os in ["linux", "windows"] {
        let mut p = rx9070(os);
        for cpu in [
            CpuInfo::new(32, 16, 0, CpuSimd::Avx2),
            CpuInfo::new(24, 16, 8, CpuSimd::Avx2),
        ] {
            p.cpu = cpu;
            for state in [GovState::RampUp, GovState::Normal, GovState::Throttle] {
                for threads in [None, Some(32)] {
                    let l = autoconfig(
                        &p,
                        &dense_4b(),
                        Backend::Rocm,
                        state,
                        &Overrides {
                            threads,
                            ..Default::default()
                        },
                        None,
                    );
                    for run in [l.clone(), on_cpu(&l), gaming_launch_in(&l, state, threads)] {
                        let args = run.to_args();
                        let tb = value(&args, "--threads-batch")
                            .or_else(|| value(&args, "--threads"))
                            .unwrap()
                            .parse::<u32>()
                            .unwrap();
                        assert!(tb <= cpu.p_cores, "{os} {state:?}: {tb} > {}", cpu.p_cores);
                    }
                }
            }
        }
        p.cpu = CpuInfo::new(32, 16, 0, CpuSimd::Avx2);
        let smt = autoconfig(
            &p,
            &dense_4b(),
            Backend::Rocm,
            GovState::RampUp,
            &Overrides {
                threads_batch: Some(64),
                ..Default::default()
            },
            None,
        );
        assert_eq!(value(&smt.to_args(), "--threads-batch"), Some("32"));
    }
}

#[test]
fn placement_prefers_fit_then_layers_then_experts() {
    let p = rx9070("linux");
    let m = moe_26b();
    let auto = autoconfig(
        &p,
        &m,
        Backend::Rocm,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    let a = auto.to_args();
    assert_eq!(value(&a, "--fit"), Some("on"));
    assert_eq!(value(&a, "-ngl"), None);
    assert_eq!(value(&a, "--n-cpu-moe"), None);

    let fb = fallback_from_fit(&auto).to_args();
    assert_eq!(value(&fb, "--fit"), Some("off"));
    assert_eq!(value(&fb, "-ngl"), Some("31"));
    assert!(value(&fb, "--n-cpu-moe").is_some());

    let manual = autoconfig(
        &p,
        &m,
        Backend::Rocm,
        GovState::Normal,
        &Overrides {
            n_cpu_moe: Some(99),
            ..Default::default()
        },
        None,
    )
    .to_args();
    assert_eq!(value(&manual, "--fit"), Some("off"));
    assert_eq!(value(&manual, "-ngl"), Some("31"));
    assert_eq!(value(&manual, "--n-cpu-moe"), Some("30"));

    let layers = autoconfig(
        &p,
        &m,
        Backend::Rocm,
        GovState::Normal,
        &Overrides {
            ngl: Some(20),
            n_cpu_moe: Some(5),
            ..Default::default()
        },
        None,
    )
    .to_args();
    assert_eq!(value(&layers, "--fit"), Some("off"));
    assert_eq!(value(&layers, "-ngl"), Some("20"));
    assert_eq!(value(&layers, "--n-cpu-moe"), Some("5"));
}

#[test]
fn batches_shrink_with_free_vram_and_change_the_tuning_key() {
    let mut p = rx9070("linux");
    let model = Path::new("/models/chat.gguf");
    let full = autoconfig(
        &p,
        &dense_4b(),
        Backend::Rocm,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(value(&full.to_args(), "--batch-size"), Some("512"));
    let key = tune_key(model, 10, &p, Backend::Rocm);
    assert_eq!(
        key,
        "chat.gguf:10|AMD Radeon RX 9070 XT|ROCm|580.95.05|b512"
    );

    p.gpus[0].free_vram_mb = Some(3_000);
    let low = autoconfig(
        &p,
        &dense_4b(),
        Backend::Rocm,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    let args = low.to_args();
    assert_eq!(value(&args, "--batch-size"), Some("256"));
    assert_eq!(value(&args, "--ubatch-size"), Some("256"));
    // Free memory changes between launches; the saved memory caps stay.
    assert_eq!(tune_key(model, 10, &p, Backend::Rocm), key);

    p.gpus[0].vram_mb = 3_072;
    assert!(tune_key(model, 10, &p, Backend::Rocm).ends_with("|b256"));
}

#[test]
fn earlier_memory_caps_move_to_the_batch_key() {
    let dir = crate::harness::test_dir("batch-key-migration");
    let _ = std::fs::remove_dir_all(&dir);
    let p = rx9070("linux");
    let model = Path::new("/models/chat.gguf");
    let old = legacy_tune_key(model, 10, &p, Backend::Rocm);
    let key = tune_key(model, 10, &p, Backend::Rocm);
    let t: Tuned = serde_json::from_str(r#"{"ngl":20,"ctx":8192,"kv":"q8"}"#).unwrap();
    save_tuned(&dir, &old, &t).unwrap();
    migrate_tuned(&dir, &old, &key);
    let all = load_tuned(&dir);
    assert!(!all.contains_key(&old));
    assert_eq!(all.get(&key), Some(&t));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cpu_fallback_moves_batch_tuning_keys_to_the_cpu_batch() {
    let dir = crate::harness::test_dir("batch-key-cpu");
    let _ = std::fs::remove_dir_all(&dir);
    let mut p = rx9070("linux");
    p.gpus[0].vram_mb = 3_072;
    let model = Path::new("/models/chat.gguf");
    let gpu = tune_key(model, 10, &p, Backend::Rocm);
    let cpu = tune_key(model, 10, &p, Backend::Cpu);
    assert_eq!(
        gpu,
        "chat.gguf:10|AMD Radeon RX 9070 XT|ROCm|580.95.05|b256"
    );
    assert_eq!(cpu, "chat.gguf:10|cpu|CPU|580.95.05|b512");
    assert_eq!(key_for_backend(&gpu, Backend::Cpu), Some(cpu.clone()));
    let perf = crate::route::local_tune::performance_key(&gpu, "normal");
    assert_eq!(
        key_for_backend(&perf, Backend::Cpu),
        Some(crate::route::local_tune::performance_key(&cpu, "normal"))
    );
    let t: Tuned =
        serde_json::from_str(r#"{"ngl":0,"ctx":8192,"kv":"q8","cpu_only":true}"#).unwrap();
    save_tuned(&dir, &legacy_tune_key(model, 10, &p, Backend::Rocm), &t).unwrap();
    migrate_tuned(&dir, &legacy_tune_key(model, 10, &p, Backend::Cpu), &cpu);
    assert_eq!(load_tuned(&dir).get(&cpu), Some(&t));
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn planned_ramp_up_uses_a_larger_batch_only_after_measurement() {
    use std::os::unix::fs::PermissionsExt;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let root = crate::harness::test_dir("batch-planned");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let binary = root.join("bin").join("llama-server");
    std::fs::write(root.join("help.txt"), HELP).unwrap();
    std::fs::write(
        &binary,
        "#!/bin/sh\nd=$(dirname \"$0\")\nif [ \"$1\" = \"--help\" ]; then cat \"$d/../help.txt\"; fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("bin").join("libggml-hip.so"), b"").unwrap();
    let model = root.join("tiny.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    let dir = root.join("local");
    set_profile(rx9070("linux"), dir.clone());
    set_overrides(Overrides::default());
    set_state(GovState::RampUp);

    let (first, key, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!(first.backend, Backend::Rocm);
    assert_eq!(value(&first.to_args(), "--batch-size"), Some("512"));
    assert_eq!(value(&first.to_args(), "--ubatch-size"), Some("512"));
    assert!(key.ends_with("|b512"), "{key}");
    let tag = first.run.tune.clone().expect("tuned");
    let large = tag
        .cands
        .iter()
        .find(|c| c.ubatch == 1024)
        .copied()
        .expect("large batch candidate");

    let mut records = crate::route::local_tune::load(&dir);
    let mut record = crate::route::local_tune::Record::default();
    record.promoted = Some(large.label());
    records.insert(tag.key.clone(), record);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(crate::route::local_tune::TUNE_FILE),
        serde_json::to_vec(&records).unwrap(),
    )
    .unwrap();

    let (measured, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!(value(&measured.to_args(), "--batch-size"), Some("2048"));
    assert_eq!(value(&measured.to_args(), "--ubatch-size"), Some("1024"));

    let Retry::Again(retry) = after_oom(&measured, 1, &OomReport::default()) else {
        panic!("expected a smaller batch");
    };
    assert_eq!(value(&retry.to_args(), "--batch-size"), Some("512"));
    assert_eq!(value(&retry.to_args(), "--ubatch-size"), Some("512"));
    assert_eq!(retry.ngl, measured.ngl);

    let cpu = on_cpu(&measured);
    assert_eq!(value(&cpu.to_args(), "--batch-size"), Some("512"));
    assert_eq!(value(&cpu.to_args(), "--ubatch-size"), None);

    set_state(GovState::Normal);
    let (normal, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!(value(&normal.to_args(), "--batch-size"), Some("512"));
    assert!(normal
        .run
        .tune
        .as_ref()
        .unwrap()
        .cands
        .iter()
        .all(|c| c.ubatch <= 512));

    let mut low = rx9070("linux");
    low.gpus[0].free_vram_mb = Some(3_000);
    set_profile(low, dir.clone());
    set_state(GovState::RampUp);
    let (low, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!(value(&low.to_args(), "--batch-size"), Some("256"));
    assert_eq!(value(&low.to_args(), "--ubatch-size"), Some("256"));

    set_state(GovState::Normal);
    forget_profile();
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn cpu_sidecar_process_drops_gpu_flags_and_environment() {
    use std::os::unix::fs::PermissionsExt;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = crate::harness::test_dir("cpu-sidecar-flags");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let binary = dir.join("llama-server");
    let model = dir.join("chat.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    std::fs::write(
        &binary,
        r#"#!/bin/sh
d=$(dirname "$0")
case "$1" in
--help)
  echo '-dev, --device <dev>'
  echo '-fit, --fit [on|off]'
  echo '-b, --batch-size N'
  exit 0;;
--list-devices)
  echo '  ROCm0: AMD Radeon RX 9070 XT (16304 MiB, 16000 MiB free)'
  exit 0;;
esac
{
  echo "HIP=${HIP_VISIBLE_DEVICES-unset}"
  echo "ROCR=${ROCR_VISIBLE_DEVICES-unset}"
  echo "VK=${GGML_VK_VISIBLE_DEVICES-unset}"
  for a in "$@"; do echo "$a"; done
} > "$d/captured.tmp"
mv "$d/captured.tmp" "$d/captured.txt"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let p = rx9070("linux");
    set_profile(p.clone(), dir.join("local"));
    let gpu = autoconfig(
        &p,
        &dense_4b(),
        Backend::Rocm,
        GovState::RampUp,
        &Overrides::default(),
        None,
    );
    let mut cpu = on_cpu(&gpu);
    // Leftover GPU settings must not reach the process.
    cpu.device = Some("ROCm0".into());
    cpu.tensor_split = Some(vec![1, 1]);
    cpu.n_cpu_moe = Some(3);
    cpu.run.vk_nodes_per_submit = Some(20);
    assert!(crate::route::local_sidecar::spawn_and_wait_for_test(
        &binary,
        &model,
        Some(&cpu),
        false
    ));
    let out = std::fs::read_to_string(dir.join("captured.txt")).unwrap();
    assert!(
        out.starts_with("HIP=unset\nROCR=unset\nVK=unset\n"),
        "{out}"
    );
    let args: Vec<String> = out.lines().skip(3).map(str::to_string).collect();
    assert_eq!(value(&args, "-ngl"), Some("0"));
    assert_eq!(value(&args, "--device"), Some("none"));
    assert_eq!(value(&args, "--batch-size"), Some("512"));
    for flag in [
        "--tensor-split",
        "--split-mode",
        "--main-gpu",
        "--n-cpu-moe",
    ] {
        assert!(!args.iter().any(|a| a == flag), "{flag}: {out}");
    }

    assert!(crate::route::local_sidecar::spawn_and_wait_for_test(
        &binary, &model, None, false
    ));
    let out = std::fs::read_to_string(dir.join("captured.txt")).unwrap();
    let args: Vec<String> = out.lines().skip(3).map(str::to_string).collect();
    // The 16-layer GGUF plus its output layer, or 0 on a CPU-only default.
    let ngl = value(&args, "-ngl").unwrap();
    assert!(ngl == "17" || ngl == "0", "{out}");

    let perf = crate::route::local_perf::RuntimeDefaults {
        n_gpu_layers: 99,
        ..crate::route::local_perf::current_defaults()
    };
    let unplanned =
        crate::route::local_sidecar::llama_args_with_perf(&model, "127.0.0.1", 18080, &perf);
    assert_eq!(value(&unplanned, "-ngl"), Some("17"));
    let unknown = crate::route::local_sidecar::llama_args_with_perf(
        &dir.join("missing.gguf"),
        "127.0.0.1",
        18080,
        &perf,
    );
    assert_eq!(value(&unknown, "-ngl"), Some("auto"));

    forget_profile();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cpu_command_removes_gpu_environment_and_keeps_other_variables() {
    let mut cmd = Command::new("llama-server");
    cmd.env("HIP_VISIBLE_DEVICES", "1")
        .env("ROCR_VISIBLE_DEVICES", "1")
        .env("HSA_OVERRIDE_GFX_VERSION", "12.0.1")
        .env("GGML_VK_VISIBLE_DEVICES", "1")
        .env("VK_ICD_FILENAMES", "/opt/vulkan.json")
        .env("LLAMA_API_KEY", "test-token");
    let p = rx9070("windows");
    let l = autoconfig(
        &p,
        &dense_4b(),
        Backend::Rocm,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    crate::route::local_sidecar::apply_launch_env(&mut cmd, Some(&on_cpu(&l)), true);
    let set: BTreeMap<String, String> = cmd
        .get_envs()
        .filter_map(|(k, v)| {
            Some((
                k.to_string_lossy().into_owned(),
                v?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    assert_eq!(
        set,
        BTreeMap::from([("LLAMA_API_KEY".to_string(), "test-token".to_string())])
    );
}

#[cfg(target_os = "linux")]
#[test]
fn profiled_presets_launch_with_their_golden_argv() {
    use crate::route::local_profiler::{self as profiler, Preset};
    use std::os::unix::fs::PermissionsExt;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let root = crate::harness::test_dir("profiled-golden");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let binary = root.join("bin").join("llama-server");
    std::fs::write(root.join("help.txt"), HELP).unwrap();
    std::fs::write(
        &binary,
        "#!/bin/sh\nd=$(dirname \"$0\")\nif [ \"$1\" = \"--help\" ]; then cat \"$d/../help.txt\"; fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("bin").join("libggml-cuda.so"), b"").unwrap();
    let model = root.join("tiny.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    let p = machine(
        vec![gpu(GpuVendor::Nvidia, "Test GPU", 24_576, Some(23_000))],
        32 * 1024,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    let dir = root.join("local");
    set_profile(p, dir);
    set_overrides(Overrides::default());
    set_state(GovState::Normal);

    let plan = launch_for(&binary, &model).unwrap().expect("planned");
    let mut actual = BTreeMap::new();
    for preset in [
        Preset::Standard,
        Preset::LargeBatch,
        Preset::MediumBatch,
        Preset::CompactBatch,
    ] {
        profiler::pin_for_test(&plan, preset);
        let (tuned, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
        assert_eq!(tuned.run.tune, None, "{preset:?} was not applied");
        actual.insert(preset.label().to_string(), profiler::golden_argv(&tuned));
    }
    forget_profile();
    let _ = std::fs::remove_dir_all(root);
    let actual = serde_json::to_value(actual).unwrap();
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/launch_profiled_presets.json"
    ))
    .unwrap();
    assert_eq!(
        actual,
        expected,
        "profiled launch differs; actual:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}
