use super::*;

const HELP: &str = "\
----- common params -----

-h,    --help, --usage                  print usage and exit
-t,    --threads N                      number of threads to use during generation (default: -1)
--prio N                                set process/thread priority : low(-1), normal(0), medium(1),
                                        high(2), realtime(3) (default: 0)
--poll <0...100>                        use polling level to wait for work (0 - no polling, default: 50)
-ub,   --ubatch-size N                  physical maximum batch size (default: 512)
-np,   --parallel N                     number of parallel sequences to decode (default: 1)
";

#[test]
fn the_engines_options_are_the_names_that_lead_each_help_line() {
    let o = parse_options(HELP);
    for want in [
        "-h",
        "--help",
        "--usage",
        "-t",
        "--threads",
        "--prio",
        "--poll",
        "-ub",
        "--ubatch-size",
        "-np",
        "--parallel",
    ] {
        assert!(o.contains(want), "missing {want}");
    }
    assert!(!o.contains("-1"));
    assert!(!o.contains("-----"));
    assert_eq!(o.len(), 11);
}

#[test]
fn a_model_sharing_the_gpu_sleeps_runs_low_and_submits_short_batches() {
    let o = parse_options(HELP);
    let f = shared(&o, Backend::Vulkan, true);
    assert_eq!(
        f,
        RunFlags {
            family: Vec::new(),
            draft_tools: false,
            grown: false,
            fit_off: false,
            poll: Some(0),
            prio: Some(-1),
            ubatch: Some(128),
            vk_nodes_per_submit: Some(20),
            low_priority: true,
            numa: None,
            slots: Slots::default(),
            tune: None,
        }
    );
    assert_eq!(
        f.to_args(),
        ["--poll", "0", "--prio", "-1", "--ubatch-size", "128"]
    );
    assert_eq!(
        f.env(),
        vec![("GGML_VK_MAX_NODES_PER_SUBMIT", "20".to_string())]
    );
    // On the CPU the batch size stays and there is no Vulkan queue.
    let cpu = shared(&o, Backend::Cpu, false);
    assert_eq!(cpu.ubatch, None);
    assert_eq!(cpu.vk_nodes_per_submit, None);
    assert_eq!(cpu.to_args(), ["--poll", "0", "--prio", "-1"]);
    // CUDA keeps the batch cap but has no Vulkan variable.
    assert_eq!(shared(&o, Backend::Cuda, true).env(), vec![]);
}

#[test]
fn a_build_without_a_flag_never_gets_it() {
    let old = parse_options("-t, --threads N   threads\n");
    let f = shared(&old, Backend::Vulkan, true);
    assert_eq!(f.to_args(), Vec::<String>::new());
    assert_eq!(
        f.vk_nodes_per_submit,
        Some(20),
        "an env var is safe on any build"
    );
}

/// The pinned engine's own `--help` (b13368 / llama.cpp v1.2.0), and older pins.
const PINNED_HELP: &str =
    include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13368.txt");
const B12963_HELP: &str =
    include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b12963.txt");
const B12017_HELP: &str =
    include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b12017.txt");

#[test]
fn the_pinned_engine_knows_every_slot_and_cache_flag() {
    for help in [PINNED_HELP, B12963_HELP, B12017_HELP] {
        the_engine_knows_every_slot_and_cache_flag(help);
    }
}

fn the_engine_knows_every_slot_and_cache_flag(help: &str) {
    let o = parse_options(help);
    for want in [
        "--parallel",
        "--kv-unified",
        "--no-kv-unified",
        "--cache-reuse",
        "--cache-ram",
        "--slot-prompt-similarity",
        "--poll",
        "--prio",
        "--ubatch-size",
    ] {
        assert!(o.contains(want), "missing {want}");
    }
}

#[test]
fn slots_follow_the_state_and_context_with_one_on_the_cpu_or_a_short_context() {
    assert_eq!(slot_count(GovState::RampUp, 65_536, false), 4);
    assert_eq!(slot_count(GovState::RampUp, 16_384, false), 2);
    assert_eq!(slot_count(GovState::Normal, 65_536, false), 2);
    assert_eq!(slot_count(GovState::Throttle, 65_536, false), 1);
    assert_eq!(slot_count(GovState::RampUp, 8_192, false), 1);
    assert_eq!(slot_count(GovState::RampUp, 65_536, true), 1);
}

#[test]
fn more_than_one_slot_shares_one_kv_pool_and_the_prompt_cache_is_reused() {
    let o = parse_options(PINNED_HELP);
    let mut f = RunFlags {
        slots: slots(&o, 2, 5_000),
        ..Default::default()
    };
    assert_eq!(
        f.to_args(),
        [
            "--parallel",
            "2",
            "--kv-unified",
            "--cache-reuse",
            "256",
            "--cache-ram",
            "5000",
            "--no-cache-idle-slots",
            "--slot-prompt-similarity",
            "0.5"
        ]
    );
    assert_eq!(f.seqs(), 2);
    f.slots = slots(&o, 1, 0);
    assert_eq!(
        f.to_args(),
        [
            "--parallel",
            "1",
            "--no-kv-unified",
            "--cache-reuse",
            "256",
            "--cache-ram",
            "0",
            "--slot-prompt-similarity",
            "0.5"
        ]
    );
    // A build without the flags gets none of them, and one sequence.
    let old = RunFlags {
        slots: slots(&parse_options(HELP), 4, 5_000),
        ..Default::default()
    };
    assert_eq!(old.to_args(), ["--parallel", "4"]);
    let none = RunFlags {
        slots: slots(&parse_options("-t, --threads N\n"), 4, 5_000),
        ..Default::default()
    };
    assert_eq!(none.to_args(), Vec::<String>::new());
    assert_eq!(none.seqs(), 1);
}

fn amd(name: &str, integrated: bool) -> Gpu {
    Gpu {
        vendor: GpuVendor::Amd,
        name: name.into(),
        vram_mb: if integrated { 0 } else { 16_384 },
        free_vram_mb: None,
        integrated,
        unified: false,
        driver: String::new(),
        device_id: None,
        gfx: None,
    }
}

#[test]
fn a_rocm_launch_pins_hip_to_the_discrete_amd_gpus() {
    // iGPU first (HIP 0), then the discrete card (HIP 1).
    let with_igpu = [
        amd("AMD Radeon Graphics", true),
        amd("AMD Radeon RX 9070 XT", false),
    ];
    assert_eq!(hip_discrete_devices(&with_igpu).as_deref(), Some("1"));
    assert_eq!(
        hip_visible_env(Backend::Rocm, &with_igpu, |_| false),
        vec![
            (
                "HIP_VISIBLE_DEVICES",
                if cfg!(target_os = "windows") {
                    "1"
                } else {
                    "0"
                }
                .to_string()
            ),
            ("ROCR_VISIBLE_DEVICES", "1".to_string())
        ]
    );
    // Two discrete cards keep both, comma-joined in probe order.
    let dual = [
        amd("AMD Radeon RX 7900 XTX", false),
        amd("AMD Radeon RX 9070 XT", false),
    ];
    assert_eq!(hip_discrete_devices(&dual).as_deref(), Some("0,1"));
    assert_eq!(
        hip_visible_env(Backend::Rocm, &dual, |_| false),
        vec![
            ("HIP_VISIBLE_DEVICES", "0,1".to_string()),
            ("ROCR_VISIBLE_DEVICES", "0,1".to_string())
        ]
    );
    // iGPU alone: nothing to pin.
    let igpu = [amd("AMD Radeon Graphics", true)];
    assert_eq!(hip_discrete_devices(&igpu), None);
    assert_eq!(hip_visible_env(Backend::Rocm, &igpu, |_| false), vec![]);
}

#[test]
fn a_user_set_hip_visible_devices_is_left_alone_and_vulkan_is_untouched() {
    let with_igpu = [
        amd("AMD Radeon Graphics", true),
        amd("AMD Radeon RX 9070 XT", false),
    ];
    assert_eq!(
        hip_visible_env(Backend::Rocm, &with_igpu, |k| k == "HIP_VISIBLE_DEVICES"),
        vec![],
        "the user's own value wins"
    );
    assert_eq!(
        hip_visible_env(Backend::Vulkan, &with_igpu, |_| false),
        vec![],
        "Vulkan never gets HIP_VISIBLE_DEVICES"
    );
    assert_eq!(
        hip_visible_env(Backend::Cuda, &with_igpu, |_| false),
        vec![]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_low_priority_child_runs_at_nice_ten() {
    let mut child = Command::new("sleep").arg("30").spawn().unwrap();
    lower_priority(child.id());
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.id())).unwrap();
    let after_name = &stat[stat.rfind(')').unwrap() + 2..];
    // Fields after the name: state is field 3, nice is field 19.
    let nice: i32 = after_name.split(' ').nth(16).unwrap().parse().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(nice, 10);
}

#[test]
fn help_text_does_not_cache_missing_binary_as_empty() {
    let dir = crate::harness::test_dir("flags-nocache");
    let missing = dir.join("missing-llama.exe");
    let _ = std::fs::remove_file(&missing);
    assert!(help_text(&missing).is_empty());

    #[cfg(windows)]
    let bin = dir.join("fake-llama.cmd");
    #[cfg(not(windows))]
    let bin = dir.join("fake-llama.sh");
    let _ = std::fs::remove_file(&bin);
    #[cfg(windows)]
    std::fs::write(&bin, "@echo off\r\nexit /b 1\r\n").unwrap();
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&bin, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(help_text(&bin).is_empty());

    #[cfg(windows)]
    std::fs::write(&bin, "@echo --parallel\r\n").unwrap();
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(&bin, "#!/bin/sh\necho --parallel\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(engine_options(&bin).contains("--parallel"));
}

#[test]
fn rocm_table_env_only_sets_vars_on_windows_rocm_table_rows() {
    assert_eq!(
        rocm_table_env_for(true, Backend::Rocm, true),
        vec![
            ("GGML_CUDA_NO_PINNED", "1".to_string()),
            ("LLAMA_MMAP_RANDOM", "1".to_string()),
        ]
    );
    assert!(rocm_table_env_for(false, Backend::Rocm, true).is_empty());
    assert!(rocm_table_env_for(true, Backend::Vulkan, true).is_empty());
    assert!(rocm_table_env_for(true, Backend::Rocm, false).is_empty());
}

#[test]
fn vulkan_dgpu_device_selects_dgpu_only_when_igpu_also_present() {
    let list_out = "\
Available devices:
  Vulkan0: AMD Radeon(TM) Graphics (512 MiB, 512 MiB free)
  Vulkan1: AMD Radeon RX 9070 XT (16384 MiB, 16128 MiB free)
";
    let dgpu_only = [amd("AMD Radeon RX 9070 XT", false)];
    assert_eq!(vulkan_dgpu_device(&dgpu_only, list_out), None);

    let both = [
        amd("AMD Radeon(TM) Graphics", true),
        amd("AMD Radeon RX 9070 XT", false),
    ];
    assert_eq!(
        vulkan_dgpu_device(&both, list_out).as_deref(),
        Some("Vulkan1")
    );

    let intel_nvidia_out = "\
Available devices:
  Vulkan0: NVIDIA GeForce RTX 4090 (24564 MiB, 24000 MiB free)
  Vulkan1: Intel(R) UHD Graphics 770 (16000 MiB, 15000 MiB free)
";
    let intel_nvidia = [
        Gpu {
            vendor: GpuVendor::Intel,
            name: "Intel(R) UHD Graphics 770".into(),
            vram_mb: 0,
            free_vram_mb: None,
            integrated: true,
            unified: false,
            driver: String::new(),
            device_id: None,
            gfx: None,
        },
        Gpu {
            vendor: GpuVendor::Nvidia,
            name: "NVIDIA GeForce RTX 4090".into(),
            vram_mb: 24_564,
            free_vram_mb: None,
            integrated: false,
            unified: false,
            driver: "560.94".into(),
            device_id: None,
            gfx: None,
        },
    ];
    assert_eq!(
        vulkan_dgpu_device(&intel_nvidia, intel_nvidia_out).as_deref(),
        Some("Vulkan0")
    );
}
