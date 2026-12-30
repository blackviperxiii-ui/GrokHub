use super::*;
use nyx_core::gguf::GgufMeta;
use nyx_core::local_picker::CpuSimd;
use nyx_core::local_profile::{CpuInfo, DiskKind, Gpu, GpuVendor, PowerInfo, Thermal};

const HELP: &str = include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");
const E2B: &str = "gemma-4-e2b-it-abliterated-q4_k";

fn pc(os: &'static str) -> LocalProfile {
    LocalProfile {
        os,
        arch: "x86_64",
        gpus: vec![Gpu {
            vendor: GpuVendor::Nvidia,
            name: "test GPU".into(),
            vram_mb: 16_384,
            free_vram_mb: Some(16_000),
            integrated: false,
            unified: false,
            driver: String::new(),
            device_id: None,
            gfx: None,
        }],
        cpu: CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
        ram_mb: 32_768,
        free_ram_mb: Some(24_000),
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: DiskKind::Nvme,
        ram_speed_mhz: None,
    }
}

#[test]
fn reads_kv_and_fit_support_from_the_engine_help() {
    assert_eq!(
        support_from_help(HELP),
        EngineSupport {
            q8_kv: true,
            fit: true
        }
    );
    let old = "-ctk,  --cache-type-k TYPE   KV cache data type for K (default: f16)\n";
    assert_eq!(
        support_from_help(old),
        EngineSupport {
            q8_kv: false,
            fit: false
        }
    );
}

#[test]
fn the_cached_plan_survives_a_restart_and_resets_on_new_hardware() {
    let dir = crate::harness::test_dir("hardware-profiler");
    let path = dir.join(tier::CACHE_FILE);
    let p = pc("linux");
    let engine = EngineSupport::default();
    let first = load_or_build(&path, &p, &[Backend::Cuda, Backend::Cpu], engine);
    assert_eq!(first.tier, tier::HardwareTier::Tier2);
    let bench = MicroBench {
        model_id: E2B.into(),
        prefill_tok_s: 2_000.0,
        decode_tok_s: 60.0,
    };
    let measured = tier::plan(
        &p,
        &[Backend::Cuda, Backend::Cpu],
        local_models(),
        engine,
        Some(bench.clone()),
        Some(first.headroom_mb),
    );
    tier::save_cached(&path, &measured).unwrap();

    let mut busier = p.clone();
    busier.gpus[0].free_vram_mb = Some(2_000);
    let again = load_or_build(&path, &busier, &[Backend::Cuda, Backend::Cpu], engine);
    assert_eq!(again, measured);

    busier.gpus[0].vram_mb = 8_192;
    let moved = load_or_build(&path, &busier, &[Backend::Cuda, Backend::Cpu], engine);
    assert_eq!(moved.tier, tier::HardwareTier::Tier1);
    assert_eq!(moved.bench, None);
    assert_eq!(tier::load_cached(&path, &busier), Some(moved));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_bench_engine_fits_unless_fitting_was_turned_off() {
    let meta = GgufMeta {
        arch: "gemma4".into(),
        block_count: 32,
        context_length: 131_072,
        embedding_length: 2_560,
        head_count: 8,
        head_count_kv: 4,
        key_length: 256,
        value_length: 256,
        file_mb: 3_000,
        ..GgufMeta::default()
    };
    let args = autoconfig::autoconfig(
        &pc("linux"),
        &meta,
        Backend::Cuda,
        autoconfig::GovState::Normal,
        &autoconfig::Overrides::default(),
        None,
    );
    let on = fitted(args.clone(), true);
    assert_eq!(on.to_args()[..2], ["--fit", "on"]);
    assert_eq!(on.fallback_offload, Some((33, None)));
    assert_eq!(fitted(args.clone(), false).to_args()[..2], ["-ngl", "33"]);
    let mut off = args;
    off.run.fit_off = true;
    assert_eq!(fitted(off, true).to_args()[..2], ["-ngl", "33"]);
}

#[test]
fn timing_averages_runs_and_yields_to_a_reply() {
    let mut n = 0.0;
    let speed = time_for(Duration::from_secs(60), &|| false, &mut || {
        n += 2.0;
        Ok(local_bench::FirstLoadSpeed {
            decode_tok_s: n,
            prefill_tok_s: Some(n * 10.0),
        })
    })
    .unwrap();
    assert_eq!(speed.decode_tok_s, 9.0);
    assert_eq!(speed.prefill_tok_s, Some(90.0));
    assert!(time_for(Duration::from_secs(60), &|| true, &mut || Ok(speed)).is_err());
}

#[test]
fn hardware_change_resets_persisted_tuned_thresholds() {
    let dir = crate::harness::test_dir("hardware-profiler-thresholds");
    let path = dir.join(tier::CACHE_FILE);
    let thresholds_path = path.with_file_name("route_thresholds.json");
    let p = pc("linux");
    let engine = EngineSupport::default();
    let first = load_or_build(&path, &p, &[Backend::Cuda, Backend::Cpu], engine);
    let mut tuned = nyx_core::route_telemetry::TunedThresholds::for_plan(&first);
    tuned.by_class.insert("chat:default".to_string(), 65);
    nyx_core::route_telemetry::save_thresholds(&thresholds_path, &tuned).unwrap();

    let mut moved_hw = p.clone();
    moved_hw.gpus[0].vram_mb = 8_192;
    let moved = load_or_build(&path, &moved_hw, &[Backend::Cuda, Backend::Cpu], engine);
    let after = nyx_core::route_telemetry::load_thresholds(&thresholds_path, &moved);
    assert!(after.by_class.is_empty());
    assert_eq!(after.effective("chat:default"), moved.escalation);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn request_reprobe_allows_replacing_the_cached_micro_bench() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = crate::harness::test_dir("hardware-profiler-reprobe");
    let p = pc("linux");
    start(&dir, &p);
    let initial = MicroBench {
        model_id: E2B.into(),
        prefill_tok_s: 2_000.0,
        decode_tok_s: 60.0,
    };
    record(&dir, initial.clone());
    assert_eq!(current().unwrap().bench, Some(initial.clone()));

    let ignored = MicroBench {
        model_id: E2B.into(),
        prefill_tok_s: 500.0,
        decode_tok_s: 20.0,
    };
    record(&dir, ignored.clone());
    assert_eq!(current().unwrap().bench, Some(initial));

    request_reprobe();
    record(&dir, ignored.clone());
    assert_eq!(current().unwrap().bench, Some(ignored));
    let _ = std::fs::remove_dir_all(dir);
}
