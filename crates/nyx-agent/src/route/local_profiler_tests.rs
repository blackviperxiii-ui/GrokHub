use super::*;
use nyx_core::local_picker::CpuSimd;
use nyx_core::local_profile::{CpuInfo, DiskKind, Gpu, GpuVendor, PowerInfo, Thermal};

fn machine() -> LocalProfile {
    LocalProfile {
        os: "linux",
        arch: "x86_64",
        gpus: vec![Gpu {
            vendor: GpuVendor::Nvidia,
            name: "Test GPU".into(),
            vram_mb: 24_576,
            free_vram_mb: Some(23_000),
            integrated: false,
            unified: false,
            driver: "1.0".into(),
            device_id: None,
            gfx: None,
        }],
        cpu: CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
        ram_mb: 32_768,
        free_ram_mb: Some(24_000),
        ram_speed_mhz: None,
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: DiskKind::Unknown,
    }
}

fn launch(p: &LocalProfile, backend: Backend) -> LaunchArgs {
    let meta = gguf::GgufMeta {
        block_count: 16,
        context_length: 32_768,
        embedding_length: 2_048,
        head_count: 16,
        head_count_kv: 8,
        key_length: 128,
        value_length: 128,
        file_mb: 2_048,
        ..Default::default()
    };
    let mut l = autoconfig::autoconfig(
        p,
        &meta,
        backend,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    l.run.ubatch = None;
    l
}

fn options() -> BTreeSet<String> {
    ["--batch-size", "--ubatch-size", "--threads-batch"]
        .into_iter()
        .map(String::from)
        .collect()
}

fn speed(decode: f64, prefill: f64) -> FirstLoadSpeed {
    FirstLoadSpeed {
        decode_tok_s: decode,
        prefill_tok_s: Some(prefill),
    }
}

fn event(ts_ms: u64, name: &str) -> local_health::Event {
    local_health::Event {
        ts_ms,
        event: name.into(),
        detail: None,
        ms: None,
    }
}

#[test]
fn crashes_count_once_each_within_ten_minutes() {
    let now = 2_000_000;
    let events = [
        event(now - 700_000, "crash"),
        event(now - 500_000, "oom_retry"),
        event(now - 499_000, "gpu_fallback"),
        event(now - 300_000, "start"),
        event(now - 200_000, "crash"),
        event(now - 10_000, "preflight_refused"),
    ];
    assert_eq!(recent_crashes(&events, now), 2);
    assert_eq!(recent_crashes(&[], now), 0);
}

#[test]
fn presets_follow_the_hardware_and_the_users_settings() {
    let p = machine();
    let o = options();
    let none = Overrides::default();
    let env = Envelope {
        options: &o,
        profile: &p,
        overrides: &none,
        capped: false,
        spare_mb: 4_096,
    };
    let gpu = launch(&p, Backend::Cuda);
    assert!(gpu.whole_on_gpu());
    let large = apply(Preset::LargeBatch, &gpu, &env).unwrap();
    assert_eq!((large.batch, large.run.ubatch), (Some(2_048), Some(1_024)));
    assert_eq!(apply(Preset::AllCores, &gpu, &env), None);

    let tight = Envelope {
        spare_mb: 1_500,
        ..env
    };
    assert_eq!(apply(Preset::LargeBatch, &gpu, &tight), None);
    assert_eq!(
        apply(Preset::MediumBatch, &gpu, &tight).unwrap().batch,
        Some(1_024)
    );
    let capped = Envelope {
        capped: true,
        ..env
    };
    assert_eq!(apply(Preset::LargeBatch, &gpu, &capped), None);
    assert_eq!(
        apply(Preset::CompactBatch, &gpu, &capped)
            .unwrap()
            .run
            .ubatch,
        Some(256)
    );

    let cpu = launch(&p, Backend::Cpu);
    assert_eq!(cpu.threads, 6);
    assert_eq!(apply(Preset::AllCores, &cpu, &env).unwrap().threads, 8);
    let pinned = Overrides {
        threads: Some(6),
        ..Default::default()
    };
    let env_pinned = Envelope {
        overrides: &pinned,
        ..env
    };
    assert_eq!(apply(Preset::AllCores, &cpu, &env_pinned), None);

    let mut cal = Calibration {
        device: "Test GPU".into(),
        backend: "CUDA".into(),
        model: "m".into(),
        decode_tok_s: 40.0,
        prefill_tok_s: Some(200.0),
        scale: None,
        at_ms: 0,
    };
    assert_eq!(
        candidates(&gpu, &env, Some(&cal)),
        [Preset::Standard, Preset::LargeBatch, Preset::CompactBatch]
    );
    cal.prefill_tok_s = Some(2_000.0);
    assert_eq!(
        candidates(&gpu, &env, Some(&cal)),
        [
            Preset::Standard,
            Preset::CompactBatch,
            Preset::MediumBatch,
            Preset::LargeBatch
        ]
    );
}

#[test]
fn the_chosen_preset_must_beat_the_default_and_keep_headroom() {
    let l = launch(&machine(), Backend::Cuda);
    let t = |decode, free| Timed {
        launch: l.clone(),
        backend: Backend::Cuda,
        speed: speed(decode, 1_000.0),
        free_vram_mb: Some(free),
    };
    let close = [
        (Preset::Standard, t(40.0, 4_000)),
        (Preset::CompactBatch, t(41.0, 4_000)),
    ];
    assert_eq!(choose(&close), Some(0));
    let good = [
        (Preset::Standard, t(40.0, 4_000)),
        (Preset::LargeBatch, t(80.0, 100)),
        (Preset::CompactBatch, t(50.0, 4_000)),
    ];
    assert_eq!(choose(&good), Some(2));
    assert_eq!(choose(&[]), None);
}

#[test]
fn calibration_fills_once_per_device_and_scales_estimates() {
    let _one = autoconfig::tests::LIVE_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = crate::harness::test_dir("profiler-calibration");
    let _ = std::fs::remove_dir_all(&root);
    let dir = store_dir(&root);
    let p = machine();
    let m = nyx_core::local_setup::local_models()
        .iter()
        .find(|m| {
            m.is_chat()
                && m.run_mb < 8_000
                && m.tok_s.gpu > 0
                && !local_picker::is_partial_offload(&p.picker_profile(None), m)
        })
        .unwrap();
    let model = PathBuf::from(m.file);
    let est = f64::from(m.tok_s.gpu);
    let run = |decode| Measured {
        profile: &p,
        backend: Backend::Cuda,
        placement: Placement::Gpu,
        model: &model,
        speed: speed(decode, 900.0),
    };
    calibrate(&dir, &run(est * 0.75), false).unwrap();
    calibrate(&dir, &run(est * 1.5), false).unwrap();
    let row = calibration(&dir, &p, Backend::Cuda).unwrap();
    assert_eq!(row.scale, Some(0.75));
    assert_eq!(row.device, "Test GPU");

    autoconfig::set_profile(p.clone(), dir.clone());
    let cache = calibrated(&root, BenchCache::new(), Some(Backend::Cuda));
    assert_eq!(cache.speed(&p.picker_profile(None), m), est * 0.75);
    let cpu = calibrated(&root, BenchCache::new(), Some(Backend::Cpu));
    assert_eq!(cpu.speed(&p.picker_profile(None), m), est);
    autoconfig::forget_profile();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn history_keeps_the_newest_timings_and_compares_backends() {
    let dir = crate::harness::test_dir("profiler-history");
    let _ = std::fs::remove_dir_all(&dir);
    let p = machine();
    let model = PathBuf::from("sample.gguf");
    for i in 0..(HISTORY_MAX + 3) {
        let backend = if i % 2 == 0 {
            Backend::Cpu
        } else {
            Backend::Cuda
        };
        let run = Measured {
            profile: &p,
            backend,
            placement: Placement::Gpu,
            model: &model,
            speed: speed(10.0 + i as f64, 500.0),
        };
        record(&dir, run.timing(Source::Bench, None)).unwrap();
    }
    let all = history(&dir);
    assert_eq!(all.len(), HISTORY_MAX);
    assert_eq!(all[0].decode_tok_s, 13.0);
    let rows: Vec<_> = comparison_of(&all, "sample")
        .into_iter()
        .map(|t| (t.backend, t.decode_tok_s))
        .collect();
    assert_eq!(
        rows,
        [("CPU".to_string(), 112.0), ("CUDA".to_string(), 111.0)]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn golden_argv_keeps_only_file_names() {
    let mut l = launch(&machine(), Backend::Cuda);
    l.ple = Some(PathBuf::from("/home/user/models/table.gguf"));
    let argv = golden_argv(&l);
    let at = argv.iter().position(|a| a == "--ple").unwrap();
    assert_eq!(argv[at + 1], "table.gguf");
}

#[cfg(unix)]
mod live {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const HELP: &str =
        include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");

    struct Fake {
        model: PathBuf,
        seen: Vec<Forced>,
        stop_after: usize,
    }

    impl Timer for Fake {
        fn time(&mut self, binary: &Path, forced: Forced) -> Result<Timed, Miss> {
            self.seen.push(forced);
            if self.seen.len() > self.stop_after {
                return Err(Miss::Stopped);
            }
            let _f = Forcing::hold(forced);
            let (launch, _, _) = autoconfig::launch_for(binary, &self.model)
                .unwrap()
                .unwrap();
            let backend = running_backend(&launch);
            let decode = match (forced.preset, backend) {
                (Some(Preset::CompactBatch), _) => 60.0,
                (_, Backend::Cpu) => 8.0,
                (_, Backend::Vulkan) => 30.0,
                _ => 40.0,
            };
            Ok(Timed {
                launch,
                backend,
                speed: speed(decode, 800.0),
                free_vram_mb: None,
            })
        }
    }

    fn setup(name: &str) -> (PathBuf, SidecarPaths, PathBuf) {
        let root = crate::harness::test_dir(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let binary = root.join("bin").join("llama-server");
        std::fs::write(root.join("help.txt"), HELP).unwrap();
        std::fs::write(&binary, "#!/bin/sh\nd=$(dirname \"$0\")\nif [ \"$1\" = \"--help\" ]; then cat \"$d/../help.txt\"; fi\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(root.join("bin").join("libggml-cuda.so"), b"").unwrap();
        std::fs::write(root.join("bin").join("libggml-vulkan.so"), b"").unwrap();
        let model = root.join("sample.gguf");
        std::fs::write(&model, autoconfig::tests::tiny_gguf()).unwrap();
        let dir = store_dir(&root);
        autoconfig::reset_free_probe();
        autoconfig::set_profile(machine(), dir.clone());
        autoconfig::set_overrides(Overrides::default());
        autoconfig::set_state(GovState::Normal);
        (root, SidecarPaths { binary, model }, dir)
    }

    #[test]
    fn tuning_saves_the_fastest_preset_and_launches_use_it() {
        let _one = autoconfig::tests::LIVE_TESTS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (root, paths, dir) = setup("profiler-tune");
        let mut fake = Fake {
            model: paths.model.clone(),
            seen: vec![],
            stop_after: usize::MAX,
        };
        let saved = tune(&paths, &machine(), &mut fake).unwrap();
        assert_eq!(saved.preset, Preset::CompactBatch);
        assert_eq!(saved.decode_tok_s, 60.0);
        assert!(saved.gain_pct > 10.0);
        assert_eq!(history(&dir).len(), saved.trials.len());
        assert!(calibration(&dir, &machine(), Backend::Cuda).is_some());

        let (next, _, _) = autoconfig::launch_for(&paths.binary, &paths.model)
            .unwrap()
            .unwrap();
        assert_eq!(next.run.ubatch, Some(256));
        assert_eq!(next.run.tune, None);
        assert_eq!(golden_argv(&next), saved.golden_argv);
        let golden: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join(GOLDEN_FILE)).unwrap()).unwrap();
        assert_eq!(golden["args"], serde_json::json!(saved.golden_argv));

        autoconfig::set_state(GovState::Throttle);
        let (shared, _, _) = autoconfig::launch_for(&paths.binary, &paths.model)
            .unwrap()
            .unwrap();
        assert_eq!(
            shared.run.ubatch,
            Some(super::super::super::local_flags::SHARED_UBATCH)
        );
        autoconfig::set_state(GovState::Normal);
        autoconfig::forget_profile();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_stopped_tuning_run_keeps_no_preset() {
        let _one = autoconfig::tests::LIVE_TESTS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (root, paths, dir) = setup("profiler-stop");
        let mut fake = Fake {
            model: paths.model.clone(),
            seen: vec![],
            stop_after: 1,
        };
        assert_eq!(
            tune(&paths, &machine(), &mut fake),
            Err(STOPPED.to_string())
        );
        assert!(saved_presets(&dir).is_empty());
        autoconfig::forget_profile();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn comparing_backends_times_each_one_the_engine_carries() {
        let _one = autoconfig::tests::LIVE_TESTS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (root, paths, dir) = setup("profiler-compare");
        let mut fake = Fake {
            model: paths.model.clone(),
            seen: vec![],
            stop_after: usize::MAX,
        };
        compare(&root, &paths, &machine(), &dir, &mut fake).unwrap();
        let rows: Vec<_> = comparison_of(&history(&dir), "sample")
            .into_iter()
            .map(|t| (t.backend, t.decode_tok_s))
            .collect();
        assert_eq!(
            rows,
            [
                ("CUDA".to_string(), 40.0),
                ("Vulkan".to_string(), 30.0),
                ("CPU".to_string(), 8.0)
            ]
        );
        let (next, _, _) = autoconfig::launch_for(&paths.binary, &paths.model)
            .unwrap()
            .unwrap();
        assert_eq!(next.backend, Backend::Cuda);
        autoconfig::forget_profile();
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn one_timing_picks_the_faster_of_two_replies_from_a_server() {
    let fake = local_sidecar::fake_server::FakeServer::start(None);
    let s = fastest(|| {
        local_bench::measure_uncached(&fake.base_url(), &fake.token, false).map_err(Miss::Failed)
    })
    .ok()
    .unwrap();
    assert!(s.decode_tok_s > 0.0 && s.prefill_tok_s.is_some());
    assert_eq!(fake.completion_hits(), 4);
}

#[test]
fn a_one_click_bench_also_joins_the_speed_history() {
    let root = crate::harness::test_dir("profiler-shared-history");
    let _ = std::fs::remove_dir_all(&root);
    let dir = store_dir(&root);
    let p = machine();
    let model = PathBuf::from("sample.gguf");
    let run = Measured {
        profile: &p,
        backend: Backend::Cuda,
        placement: Placement::Gpu,
        model: &model,
        speed: speed(45.0, 900.0),
    };
    record_bench(&root, &dir, run.timing(Source::Bench, None)).unwrap();
    assert_eq!(history(&dir).len(), 1);
    let shared = local_history::load(&root);
    let kept = &shared.models[0];
    assert_eq!(kept.model, "sample");
    assert_eq!(kept.runs[0].source, local_history::Source::SpeedTest);
    assert_eq!(kept.runs[0].backend.as_deref(), Some("CUDA"));
    assert_eq!(kept.runs[0].decode_tps, 45.0);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_unnamed_backend_only_counts_for_the_engines_own_pick() {
    assert_eq!(ran_elsewhere(Backend::Cuda, None, false), None);
    assert_eq!(ran_elsewhere(Backend::Cpu, None, true), None);
    assert_eq!(
        ran_elsewhere(Backend::Vulkan, None, true).as_deref(),
        Some("the model ran on an unknown backend instead of Vulkan")
    );
    assert_eq!(
        ran_elsewhere(Backend::Cuda, Some(Backend::Cpu), false).as_deref(),
        Some("the model ran on CPU instead of CUDA")
    );
}

#[test]
fn a_running_measurement_counts_as_the_models_own_work() {
    let _slot = local_sidecar::test_lock();
    local_sidecar::stop_global();
    assert_eq!(local_sidecar::contention_view(), (None, false));
    let job = JobGuard::start(Mode::Tune).unwrap();
    assert_eq!(local_sidecar::contention_view(), (None, true));
    drop(job);
    assert_eq!(local_sidecar::contention_view(), (None, false));
    let _forcing = Forcing::hold(Forced {
        backend: None,
        preset: Some(Preset::Standard),
    });
    assert!(trial());
    drop(_forcing);
    assert!(!trial());
    let plain = Forcing::hold(Forced::default());
    assert!(measuring());
    drop(plain);
    assert!(!measuring());
}
