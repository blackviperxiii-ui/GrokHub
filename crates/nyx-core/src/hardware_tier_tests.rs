use super::*;
use crate::local_profile::{CpuInfo, DiskKind, PowerInfo, Thermal};
use crate::local_setup::{local_models, Budgets, TokS};

fn cpu(simd: CpuSimd) -> CpuInfo {
    CpuInfo::new(16, 8, 0, simd)
}

fn gpu(vendor: GpuVendor, gb: u64) -> Gpu {
    Gpu {
        vendor,
        name: format!("{vendor:?} test GPU"),
        vram_mb: gb * GB - 100,
        free_vram_mb: None,
        integrated: false,
        unified: false,
        driver: String::new(),
        device_id: None,
        gfx: None,
    }
}

fn machine(os: &'static str, ram_gb: u64, gpus: Vec<Gpu>) -> LocalProfile {
    LocalProfile {
        os,
        arch: "x86_64",
        gpus,
        cpu: cpu(CpuSimd::Avx2),
        ram_mb: ram_gb * GB,
        free_ram_mb: None,
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: DiskKind::Nvme,
        ram_speed_mhz: None,
    }
}

fn mac(ram_gb: u64) -> LocalProfile {
    let g = Gpu {
        vram_mb: ram_gb * GB * 70 / 100,
        unified: true,
        ..gpu(GpuVendor::Apple, 1)
    };
    LocalProfile {
        arch: "aarch64",
        cpu: cpu(CpuSimd::Neon),
        ..machine("macos", ram_gb, vec![g])
    }
}

fn igpu(vendor: GpuVendor) -> Gpu {
    Gpu {
        integrated: true,
        ..gpu(vendor, 1)
    }
}

fn model(id: &'static str, run_mb: u64, moe: bool) -> LocalModel {
    let base = *local_models().iter().find(|m| m.is_chat()).unwrap();
    LocalModel {
        id,
        name: id,
        file: id,
        repo: "Qwen/fixture",
        abliterated: None,
        badges: if moe { &["tools", "moe"] } else { &["tools"] },
        ctx_default: 8_192,
        run_mb,
        mem_mb: None,
        needs_avx2: false,
        optional: false,
        offered: true,
        min_budget: Budgets {
            gpu: Some(2_048),
            unified: Some(2_048),
            cpu: Some(2_048),
        },
        tok_s: TokS {
            gpu: 40,
            unified: 30,
            cpu: 10,
        },
        shards: &[],
        ..base
    }
}

fn catalog() -> Vec<LocalModel> {
    vec![
        model("fixture-2b", 1_800, false),
        model("fixture-4b", 2_800, false),
        model("fixture-8b", 5_000, false),
        model("fixture-12b", 6_800, false),
        model("fixture-20b-a3b", 10_000, true),
        model("fixture-27b-a4b", 12_000, true),
        model("fixture-35b-a3b", 20_000, true),
        model("fixture-40b-a5b", 19_000, true),
        model("fixture-80b-a3b", 45_000, true),
    ]
}

fn plan_of(p: &LocalProfile) -> HardwarePlan {
    plan(p, &[], &catalog(), EngineSupport::default(), None, None)
}

fn check(p: &LocalProfile, backend: &str, tier: HardwareTier, model: &str, ctx: u32, bar: u8) {
    let got = plan_of(p);
    assert_eq!(got.backend, backend, "{p:?}");
    assert_eq!(got.tier, tier, "{p:?}");
    assert_eq!(got.model_id.as_deref(), Some(model), "{p:?}");
    assert_eq!(got.kv_flags(), ["-ctk", "q8_0", "-ctv", "q8_0"]);
    assert_eq!(got.ctx_ceiling, ctx, "{p:?}");
    assert_eq!(got.escalation, bar);
    assert!(got.fit);
    assert_eq!(got, plan_of(p));
}

#[test]
fn windows_fixtures_cover_every_tier() {
    use HardwareTier::*;
    check(
        &machine("windows", 16, vec![igpu(GpuVendor::Intel)]),
        "CPU",
        Tier0,
        "fixture-4b",
        8_192,
        35,
    );
    check(
        &machine("windows", 16, vec![gpu(GpuVendor::Nvidia, 8)]),
        "CUDA",
        Tier1,
        "fixture-8b",
        32_768,
        55,
    );
    check(
        &machine("windows", 32, vec![gpu(GpuVendor::Amd, 16)]),
        "ROCm",
        Tier2,
        "fixture-35b-a3b",
        131_072,
        75,
    );
    check(
        &machine("windows", 64, vec![gpu(GpuVendor::Nvidia, 24)]),
        "CUDA",
        Tier3,
        "fixture-80b-a3b",
        65_536,
        85,
    );
}

#[test]
fn linux_fixtures_cover_every_tier() {
    use HardwareTier::*;
    check(
        &machine("linux", 8, vec![]),
        "CPU",
        Tier0,
        "fixture-4b",
        8_192,
        35,
    );
    check(
        &machine("linux", 16, vec![gpu(GpuVendor::Intel, 8)]),
        "Vulkan",
        Tier1,
        "fixture-12b",
        16_384,
        55,
    );
    check(
        &machine("linux", 16, vec![gpu(GpuVendor::Amd, 16)]),
        "ROCm",
        Tier2,
        "fixture-27b-a4b",
        131_072,
        75,
    );
    check(
        &machine("linux", 64, vec![gpu(GpuVendor::Nvidia, 48)]),
        "CUDA",
        Tier3,
        "fixture-80b-a3b",
        65_536,
        85,
    );
}

#[test]
fn apple_silicon_fixtures_cover_every_tier() {
    use HardwareTier::*;
    let mut intel_mac = machine("macos", 16, vec![]);
    intel_mac.cpu = cpu(CpuSimd::Avx2);
    check(&intel_mac, "CPU", Tier0, "fixture-4b", 8_192, 35);
    check(&mac(16), "Metal", Tier1, "fixture-12b", 32_768, 55);
    check(&mac(24), "Metal", Tier2, "fixture-27b-a4b", 131_072, 75);
    check(&mac(64), "Metal", Tier3, "fixture-80b-a3b", 65_536, 85);
}

#[test]
fn detection_picks_the_most_vram_the_engine_can_drive() {
    let mixed = machine(
        "linux",
        64,
        vec![
            gpu(GpuVendor::Intel, 24),
            gpu(GpuVendor::Amd, 16),
            gpu(GpuVendor::Nvidia, 8),
        ],
    );
    let picked = |engine: &[Backend]| {
        let d = detect(&mixed, engine);
        (d.backend, d.installed_mb)
    };
    // The 24 GB Intel card, unless the engine can only drive a smaller one.
    assert_eq!(picked(&[]), (Backend::Vulkan, 24_476));
    assert_eq!(
        picked(&[Backend::Rocm, Backend::Cuda]),
        (Backend::Rocm, 16_284)
    );
    assert_eq!(picked(&[Backend::Cuda]), (Backend::Cuda, 8_092));
    assert_eq!(
        detect(&mixed, &[Backend::Sycl, Backend::Cpu]).backend,
        Backend::Sycl
    );
    assert_eq!(detect(&mixed, &[Backend::Cpu]).backend, Backend::Cpu);
    let amd = machine("windows", 16, vec![gpu(GpuVendor::Amd, 8)]);
    assert_eq!(
        detect(&amd, &[Backend::Vulkan, Backend::Cpu]).backend,
        Backend::Vulkan
    );
    let mut with_metal = mac(32);
    with_metal.gpus.push(gpu(GpuVendor::Nvidia, 8));
    assert_eq!(detect(&with_metal, &[]).backend, Backend::Metal);
}

#[test]
fn a_bigger_card_beats_a_small_nvidia_one_and_ties_keep_the_vendor_order() {
    let host = |cards: Vec<Gpu>| detect(&machine("linux", 32, cards), &[]);
    let small = gpu(GpuVendor::Nvidia, 4);
    let amd = host(vec![small.clone(), gpu(GpuVendor::Amd, 16)]);
    assert_eq!((amd.backend, amd.installed_mb), (Backend::Rocm, 16_284));
    let intel = host(vec![small, gpu(GpuVendor::Intel, 16)]);
    assert_eq!(
        (intel.backend, intel.installed_mb),
        (Backend::Vulkan, 16_284)
    );
    // Two cards of one vendor count together.
    let pair = host(vec![
        gpu(GpuVendor::Amd, 16),
        gpu(GpuVendor::Nvidia, 12),
        gpu(GpuVendor::Nvidia, 12),
    ]);
    assert_eq!((pair.backend, pair.installed_mb), (Backend::Cuda, 24_376));
    let tie = |a, b| host(vec![gpu(a, 16), gpu(b, 16)]).backend;
    assert_eq!(tie(GpuVendor::Amd, GpuVendor::Nvidia), Backend::Cuda);
    assert_eq!(tie(GpuVendor::Intel, GpuVendor::Amd), Backend::Rocm);
}

fn apu(vendor: GpuVendor) -> Gpu {
    Gpu {
        integrated: true,
        unified: true,
        free_vram_mb: Some(400),
        ..gpu(vendor, 1)
    }
}

#[test]
fn a_unified_apu_off_the_mac_never_gets_metal_and_keeps_its_tier() {
    use Backend::*;
    for os in ["linux", "windows"] {
        for (vendor, engine, backend) in [
            (GpuVendor::Amd, vec![], Rocm),
            (GpuVendor::Amd, vec![Vulkan, Cpu], Vulkan),
            (GpuVendor::Intel, vec![], Vulkan),
            (GpuVendor::Intel, vec![Sycl, Cpu], Sycl),
            (GpuVendor::Other, vec![], Vulkan),
        ] {
            let p = machine(os, 64, vec![apu(vendor)]);
            let d = detect(&p, &engine);
            assert_eq!(
                (d.backend, d.pool, d.installed_mb, d.free_mb),
                (backend, Pool::Unified, 65_536, None),
                "{os} {vendor:?} {engine:?}"
            );
            assert_eq!(classify(&d), HardwareTier::Tier3);
        }
    }
}

#[test]
fn a_unified_apu_needs_16_gb_and_a_gpu_engine_and_yields_to_a_card() {
    let of = |ram_mb, gpus, engine: &[Backend]| {
        let p = LocalProfile {
            ram_mb,
            ..machine("linux", 1, gpus)
        };
        let d = detect(&p, engine);
        (d.backend, d.pool)
    };
    let amd = || vec![apu(GpuVendor::Amd)];
    // A 16 GB PC reports a little less than its label.
    assert_eq!(of(15_400, amd(), &[]), (Backend::Rocm, Pool::Unified));
    assert_eq!(of(12_288, amd(), &[]), (Backend::Cpu, Pool::System));
    assert_eq!(
        of(65_536, amd(), &[Backend::Cpu]),
        (Backend::Cpu, Pool::System)
    );
    let with_card = vec![apu(GpuVendor::Amd), gpu(GpuVendor::Nvidia, 16)];
    assert_eq!(of(65_536, with_card, &[]), (Backend::Cuda, Pool::Vram));
}

#[test]
fn tier_edges_tolerate_under_reported_memory() {
    let vram = |mb: u64| {
        classify(&Detected {
            backend: Backend::Cuda,
            pool: Pool::Vram,
            installed_mb: mb,
            free_mb: None,
        })
    };
    assert_eq!(vram(3_072), HardwareTier::Tier0);
    assert_eq!(vram(4_000), HardwareTier::Tier1);
    assert_eq!(vram(10_240), HardwareTier::Tier1);
    assert_eq!(vram(12_000), HardwareTier::Tier2);
    assert_eq!(vram(20_480), HardwareTier::Tier2);
    assert_eq!(vram(24_100), HardwareTier::Tier3);
    assert_eq!(plan_of(&mac(8)).tier, HardwareTier::Tier1);
    assert_eq!(plan_of(&mac(18)).tier, HardwareTier::Tier2);
    assert_eq!(plan_of(&mac(32)).tier, HardwareTier::Tier3);
    assert_eq!(
        plan_of(&machine("linux", 128, vec![])).tier,
        HardwareTier::Tier0
    );
}

#[test]
fn headroom_shrinks_the_model_but_keeps_the_tier() {
    let mut card = gpu(GpuVendor::Nvidia, 24);
    card.free_vram_mb = Some(6_000);
    let p = machine("linux", 8, vec![card]);
    let got = plan_of(&p);
    assert_eq!(got.tier, HardwareTier::Tier3);
    assert_eq!(got.headroom_mb, 3_952);
    assert_eq!(got.model_id.as_deref(), Some("fixture-4b"));
}

#[test]
fn kv_falls_back_when_the_engine_lacks_q8() {
    let p = machine("linux", 32, vec![gpu(GpuVendor::Nvidia, 16)]);
    let got = plan(
        &p,
        &[],
        &catalog(),
        EngineSupport {
            q8_kv: false,
            fit: false,
        },
        None,
        None,
    );
    assert_eq!(got.kv_flags(), ["-ctk", "f16", "-ctv", "f16"]);
    assert!(!got.fit);
}

#[test]
fn a_slow_bench_steps_down_the_model_and_context() {
    let p = machine("linux", 32, vec![gpu(GpuVendor::Nvidia, 16)]);
    let bench = MicroBench {
        model_id: "fixture-2b".into(),
        prefill_tok_s: 200.0,
        decode_tok_s: 4.0,
    };
    let mut models = catalog();
    models[1].tok_s.gpu = 100;
    let got = plan(
        &p,
        &[],
        &models,
        EngineSupport::default(),
        Some(bench),
        None,
    );
    assert_eq!(got.tier, HardwareTier::Tier2);
    assert_eq!(got.model_id.as_deref(), Some("fixture-4b"));
    assert_eq!(got.ctx_ceiling, 32_768);
}

#[test]
fn escalation_bar_is_inclusive() {
    let got = plan_of(&machine("windows", 16, vec![]));
    assert!(!got.escalates(0.34));
    assert!(got.escalates(0.35));
}

#[test]
fn the_shipped_catalog_gets_a_chat_model_per_tier() {
    let cases = [
        (
            machine("linux", 16, vec![]),
            "gemma-4-e4b-it-abliterated-q4_k",
        ),
        (
            machine("windows", 8, vec![]),
            "gemma-4-e2b-it-abliterated-q4_k",
        ),
        (
            machine("linux", 32, vec![gpu(GpuVendor::Nvidia, 8)]),
            "gemma-4-e4b-it-abliterated-q4_k",
        ),
        (
            machine("linux", 32, vec![gpu(GpuVendor::Nvidia, 16)]),
            "gemma-4-26b-a4b-it-abliterated-q4_k",
        ),
        (mac(64), "gemma-4-26b-a4b-it-abliterated-q4_k"),
    ];
    for (p, id) in cases {
        let got = plan(
            &p,
            &[],
            local_models(),
            EngineSupport::default(),
            None,
            None,
        );
        assert_eq!(got.model_id.as_deref(), Some(id), "{p:?}");
    }
}

#[test]
fn the_cache_only_serves_the_same_hardware() {
    let path = crate::test_support::shell::tmp_path("hardware-tier", "plan.json");
    let p = machine("linux", 32, vec![gpu(GpuVendor::Amd, 16)]);
    let saved = plan_of(&p);
    save_cached(&path, &saved).unwrap();
    let mut busy = p.clone();
    busy.free_ram_mb = Some(1_000);
    busy.gpus[0].free_vram_mb = Some(500);
    assert_eq!(load_cached(&path, &busy), Some(saved));
    let changed = machine("linux", 32, vec![gpu(GpuVendor::Amd, 24)]);
    assert_eq!(load_cached(&path, &changed), None);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn a_roomy_tier_3_machine_goes_past_128k() {
    let p = machine("linux", 128, vec![gpu(GpuVendor::Nvidia, 96)]);
    assert_eq!(plan_of(&p).ctx_ceiling, 262_144);
}
