use super::*;
use std::path::PathBuf;
use Bucket::{Fast as R, Ok as K, Slow as S, TooSlow as TS, WontFit as H};

const ALL: [&str; 3] = ["Gemma 4 26B-A4B", "Gemma 4 E4B", "Gemma 4 E2B"];

fn profile(gpus: &[u64], unified: bool, ram_mb: u64) -> Profile {
    Profile {
        gpus_vram_mb: gpus.to_vec(),
        unified,
        ram_mb,
        free_disk_mb: 500_000,
        simd: CpuSimd::Avx2,
        llama_build: Some(11_602),
        gpu_name: String::new(),
        amd_windows: false,
    }
}

fn gpu(gpus: &[u64], ram_mb: u64) -> Profile {
    profile(gpus, false, ram_mb)
}

fn cpu_only(ram_mb: u64) -> Profile {
    profile(&[], false, ram_mb)
}

fn apple(ram_mb: u64) -> Profile {
    Profile {
        simd: CpuSimd::Neon,
        ..profile(&[], true, ram_mb)
    }
}

/// The catalog rows the picker may choose for you: the Gemma 4 defaults. The
/// other makers' rows are optional, so they never change a pick (pinned by
/// `optional_makers_never_change_the_pick`).
fn defaults() -> &'static [LocalModel] {
    static ROWS: std::sync::LazyLock<Vec<LocalModel>> = std::sync::LazyLock::new(|| {
        local_models()
            .iter()
            .filter(|m| !m.optional)
            .copied()
            .collect()
    });
    &ROWS
}

fn run(p: &Profile) -> Vec<Pick> {
    score(p, defaults(), &BenchCache::new())
}

fn buckets(picks: &[Pick]) -> Vec<Bucket> {
    assert_eq!(
        picks.iter().map(|x| x.model.name).collect::<Vec<_>>(),
        ALL,
        "every model but the drafter, biggest first"
    );
    picks.iter().map(|x| x.bucket).collect()
}

fn pre(picks: &[Pick]) -> Option<&'static str> {
    let on: Vec<_> = picks.iter().filter(|x| x.preselected).collect();
    assert!(on.len() <= 1, "at most one pre-selected model");
    on.first().map(|x| x.model.name)
}

fn why<'a>(picks: &'a [Pick], name: &str) -> &'a str {
    &picks
        .iter()
        .find(|x| x.model.name == name)
        .expect(name)
        .reason
}

#[test]
fn an_avx_only_cpu_with_6_gb_is_cloud_only_with_e2b_may_be_slow() {
    let p = Profile {
        simd: CpuSimd::AvxOnly,
        ..cpu_only(6_144)
    };
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H, H, S]);
    assert_eq!(pre(&picks), None);
    assert_eq!(tier(&p), "T0");
    assert_eq!(
        why(&picks, "Gemma 4 E4B"),
        "Needs AVX2; this CPU has AVX only."
    );
    assert_eq!(
        why(&picks, "Gemma 4 26B-A4B"),
        "Needs AVX2; this CPU has AVX only."
    );
    assert_eq!(
        why(&picks, "Gemma 4 E2B"),
        "Needs 3 GB of spare RAM; this PC has 2 GB, so it may be slow."
    );
}

#[test]
fn an_avx_only_cpu_with_room_tops_out_at_e2b() {
    let p = Profile {
        simd: CpuSimd::AvxOnly,
        ..cpu_only(16_384)
    };
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H, H, K]);
    assert_eq!(pre(&picks), Some("Gemma 4 E2B"));
    assert_eq!(tier(&p), "T1");
}

#[test]
fn a_cpu_without_avx_hides_local_ai() {
    let p = Profile {
        simd: CpuSimd::NoAvx,
        ..cpu_only(32_768)
    };
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H; 3]);
    assert_eq!(pre(&picks), None);
    assert_eq!(tier(&p), "T0");
    assert_eq!(
        why(&picks, "Gemma 4 E2B"),
        "This CPU has no AVX, so local AI is off and Nyx Agent uses the cloud."
    );
}

#[test]
fn an_8_gb_laptop_on_its_igpu_gets_e2b() {
    // Iris Xe / Vega iGPUs share RAM, so the probe leaves them out.
    let p = cpu_only(8_192);
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H, S, K]);
    assert_eq!(pre(&picks), Some("Gemma 4 E2B"));
    assert_eq!(tier(&p), "T1");
    assert_eq!(
        why(&picks, "Gemma 4 E2B"),
        "Fits in 4 GB of spare RAM, about 7 tok/s."
    );
    assert_eq!(
        why(&picks, "Gemma 4 E4B"),
        "Needs 6 GB of spare RAM; this PC has 4 GB, so it may be slow."
    );
    assert_eq!(
        why(&picks, "Gemma 4 26B-A4B"),
        "Needs 17 GB of memory; this PC has 6 GB."
    );
}

#[test]
fn a_16_gb_pc_without_a_gpu_gets_e4b() {
    let p = cpu_only(16_384);
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H, K, K]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    assert_eq!(tier(&p), "T2");
    assert_eq!(
        why(&picks, "Gemma 4 E4B"),
        "Fits in 12 GB of spare RAM, about 5 tok/s."
    );
    assert_eq!(
        why(&picks, "Gemma 4 26B-A4B"),
        "Needs 17 GB of memory; this PC has 14 GB."
    );
}

#[test]
fn a_4_gb_gpu_runs_e2b_and_e4b_needs_partial_offload() {
    // GTX 1050 Ti / RX 560 4 GB with 8 GB RAM.
    let p = gpu(&[4_096], 8_192);
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H, S, R]);
    assert_eq!(pre(&picks), Some("Gemma 4 E2B"));
    assert_eq!(tier(&p), "T1");
    assert_eq!(
        why(&picks, "Gemma 4 E2B"),
        "Fits in 4 GB of GPU memory, about 60 tok/s."
    );
    assert_eq!(
        why(&picks, "Gemma 4 E4B"),
        "Needs 6 GB of GPU memory; this PC has 4 GB, so part of it runs on the CPU and it may be slow."
    );
}

#[test]
fn a_2_gb_gpu_falls_back_to_the_ram_budget() {
    // GTX 950 / GT 1030 2 GB: too small to hold a model, so RAM decides.
    let p = gpu(&[2_048], 8_192);
    assert_eq!(p.budget(), (Memory::System, 4_096));
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H, S, K]);
    assert_eq!(pre(&picks), Some("Gemma 4 E2B"));
    assert_eq!(
        why(&picks, "Gemma 4 E2B"),
        "Fits in 4 GB of spare RAM, about 7 tok/s."
    );
}

#[test]
fn a_6_to_8_gb_gpu_gets_e4b() {
    for vram in [6_144, 8_192] {
        let p = gpu(&[vram], 16_384);
        let picks = run(&p);
        assert_eq!(buckets(&picks), [S, R, R], "{vram}");
        assert_eq!(pre(&picks), Some("Gemma 4 E4B"), "{vram}");
        assert_eq!(tier(&p), "T2");
    }
    let picks = run(&gpu(&[6_144], 16_384));
    assert_eq!(
        why(&picks, "Gemma 4 26B-A4B"),
        "Needs 15 GB of GPU memory; this PC has 6 GB, so part of it runs on the CPU and it may be slow."
    );
}

#[test]
fn an_11_to_12_gb_gpu_gets_e4b() {
    // GTX 1080 Ti 11 GB, RTX 3060 12 GB — 26B needs 15 GB, so E4B is the pick.
    for vram in [11_264, 12_288] {
        let p = gpu(&[vram], 32_768);
        let picks = run(&p);
        assert_eq!(buckets(&picks), [S, R, R], "{vram}");
        assert_eq!(pre(&picks), Some("Gemma 4 E4B"), "{vram}");
        assert_eq!(tier(&p), "T2");
    }
    let picks = run(&gpu(&[12_288], 32_768));
    assert_eq!(
        why(&picks, "Gemma 4 26B-A4B"),
        "Needs 15 GB of GPU memory; this PC has 12 GB, so part of it runs on the CPU and it may be slow."
    );
}

#[test]
fn the_example_amd_16_gb_desktop_is_t3_on_e4b() {
    // RX 9070 XT 16 GB + Radeon iGPU (left out), Ryzen 9 9950X3D, 58 GB RAM.
    let p = gpu(&[16_304], 59_392);
    let picks = run(&p);
    assert_eq!(buckets(&picks), [R, R, R]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    assert_eq!(tier(&p), "T3");
    assert_eq!(
        why(&picks, "Gemma 4 26B-A4B"),
        "Fits in 15.9 GB of GPU memory, about 60 tok/s."
    );
}

/// The catalog with an optional row that needs a newer engine put first, as
/// the biggest model. The shipped catalog has none, but the picker still
/// honours both columns.
fn with_optional_row() -> &'static [LocalModel] {
    let big = crate::local_setup::model_by_id("gemma-4-26b-a4b-it-abliterated-q4_k").expect("26B");
    let optional = LocalModel {
        id: "test-optional-30b",
        name: "Optional 30B",
        run_mb: 17_600,
        min_llama_build: Some(10_353),
        optional: true,
        drafter: None,
        projector: None,
        min_budget: crate::local_setup::Budgets {
            gpu: Some(22_528),
            unified: Some(32_768),
            cpu: None,
        },
        tok_s: crate::local_setup::TokS {
            gpu: 40,
            unified: 30,
            cpu: 3,
        },
        ..*big
    };
    let mut rows = vec![optional];
    rows.extend(defaults().iter().copied());
    rows.leak()
}

#[test]
fn a_24_gb_gpu_gets_the_fast_e4b_and_never_picks_an_optional_model() {
    let p = gpu(&[24_576], 65_536);
    let picks = run(&p);
    assert_eq!(buckets(&picks), [R; 3]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    // Without the cut 31B (T4), the curated 26B-A4B caps the tier at T3.
    assert_eq!(tier(&p), "T3");
    let picks = score(&p, with_optional_row(), &BenchCache::new());
    assert_eq!(picks[0].model.name, "Optional 30B");
    assert_eq!(picks[0].bucket, R);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    assert_eq!(
        why(&picks, "Optional 30B"),
        "Fits in 24 GB of GPU memory, about 40 tok/s. Optional: Nyx Agent never picks it for you."
    );
}

#[test]
fn multi_gpu_sums_the_vram_and_still_caps_at_t3() {
    let p = gpu(&[16_384, 16_384], 65_536);
    assert_eq!(p.budget(), (Memory::Gpu, 32_768));
    let picks = run(&p);
    assert_eq!(buckets(&picks), [R; 3]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    assert_eq!(tier(&p), "T3");
}

#[test]
fn apple_unified_memory_budgets_70_percent_of_ram() {
    let p = apple(8_192);
    assert_eq!(p.budget(), (Memory::Unified, 5_734));
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H, S, R]);
    assert_eq!(pre(&picks), Some("Gemma 4 E2B"));
    assert_eq!(tier(&p), "T1");
    assert_eq!(
        why(&picks, "Gemma 4 E2B"),
        "Fits in 5.6 GB of unified memory, about 35 tok/s."
    );
    assert_eq!(
        why(&picks, "Gemma 4 E4B"),
        "Needs 8 GB of unified memory; this PC has 5.6 GB, so it may be slow."
    );

    let picks = run(&apple(16_384));
    assert_eq!(buckets(&picks), [H, R, R]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    assert_eq!(
        why(&picks, "Gemma 4 26B-A4B"),
        "Needs 17 GB of memory; this PC has 14 GB."
    );

    let picks = run(&apple(32_768));
    assert_eq!(buckets(&picks), [R, R, R]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    assert_eq!(tier(&apple(32_768)), "T3");

    let picks = run(&apple(49_152));
    assert_eq!(buckets(&picks), [R, R, R]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));

    let picks = run(&apple(65_536));
    assert_eq!(buckets(&picks), [R; 3]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    assert_eq!(tier(&apple(65_536)), "T3");
}

#[test]
fn an_intel_mac_with_an_amd_gpu_scores_on_its_vram() {
    assert_eq!(pre(&run(&gpu(&[4_096], 16_384))), Some("Gemma 4 E2B"));
    assert_eq!(pre(&run(&gpu(&[8_192], 16_384))), Some("Gemma 4 E4B"));
}

#[test]
fn a_full_disk_hides_everything_with_the_space_it_needs() {
    let p = Profile {
        free_disk_mb: 4_000,
        ..gpu(&[24_576], 65_536)
    };
    let picks = run(&p);
    assert_eq!(buckets(&picks), [H; 3]);
    assert_eq!(pre(&picks), None);
    assert_eq!(tier(&p), "T0");
    assert_eq!(
        why(&picks, "Gemma 4 E2B"),
        "Needs 5.2 GB of free disk; this PC has 3.9 GB."
    );
}

#[test]
fn an_old_engine_hides_a_row_that_needs_a_newer_one_and_an_unknown_one_does_not() {
    let old = Profile {
        llama_build: Some(10_000),
        ..gpu(&[24_576], 65_536)
    };
    // No shipped row names a minimum build, so an old engine hides nothing.
    assert_eq!(buckets(&run(&old)), [R; 3]);
    let picks = score(&old, with_optional_row(), &BenchCache::new());
    assert_eq!(picks[0].bucket, H);
    assert_eq!(
        why(&picks, "Optional 30B"),
        "Needs llama.cpp b10353 or newer; this engine is b10000."
    );
    let unknown = Profile {
        llama_build: None,
        ..old
    };
    assert_eq!(
        score(&unknown, with_optional_row(), &BenchCache::new())[0].bucket,
        R
    );
    assert_eq!(build_number("b11602"), Some(11_602));
    assert_eq!(build_number("11602"), None);
}

#[test]
fn a_slow_speed_test_demotes_the_default_to_the_next_model() {
    let p = gpu(&[16_384], 32_768);
    let bench: BenchCache = [("gemma-4-26b-a4b-it-abliterated-q4_k".to_string(), 7.5)].into();
    let picks = score(&p, defaults(), &bench);
    assert_eq!(buckets(&picks), [K, R, R]);
    assert_eq!(pre(&picks), Some("Gemma 4 E4B"));
    assert_eq!(
        why(&picks, "Gemma 4 26B-A4B"),
        "Fits in 16 GB of GPU memory, measured 7.5 tok/s."
    );
    let fast: BenchCache = [("gemma-4-26b-a4b-it-abliterated-q4_k".to_string(), 72.0)].into();
    assert_eq!(
        why(&score(&p, defaults(), &fast), "Gemma 4 26B-A4B"),
        "Fits in 16 GB of GPU memory, measured 72.0 tok/s."
    );
}

#[test]
fn the_default_is_speedy_then_capable_and_a_measured_speed_can_change_it() {
    let p = gpu(&[24_576], 65_536);
    // Estimates: E4B is the everyday pick; 26B-A4B stays for step-up.
    assert_eq!(pre(&run(&p)), Some("Gemma 4 E4B"));
    // Measured: a slow E4B can demote to E2B.
    let bench: BenchCache = [("gemma-4-e4b-it-abliterated-q4_k".to_string(), 4.0)].into();
    assert_eq!(pre(&score(&p, defaults(), &bench)), Some("Gemma 4 E2B"));
    // On 12 GB the E4B wins over E2B.
    assert_eq!(pre(&run(&gpu(&[12_288], 4_096))), Some("Gemma 4 E4B"));
}

#[test]
fn budgets_from_2_gb_to_48_gb_map_to_one_default_and_tier() {
    let cases: [(u64, Option<&str>, &str); 9] = [
        (2_048, None, "T0"),
        (3_072, Some("Gemma 4 E2B"), "T1"),
        (6_143, Some("Gemma 4 E2B"), "T1"),
        (6_144, Some("Gemma 4 E4B"), "T2"),
        (10_240, Some("Gemma 4 E4B"), "T2"),
        (15_360, Some("Gemma 4 E4B"), "T3"),
        // 26B-A4B is the biggest non-optional default, so the tier stays T3.
        (20_480, Some("Gemma 4 E4B"), "T3"),
        (24_576, Some("Gemma 4 E4B"), "T3"),
        (49_152, Some("Gemma 4 E4B"), "T3"),
    ];
    for (vram, want, t) in cases {
        // 4 GB of RAM leaves no CPU budget, so only the GPU counts.
        let p = gpu(&[vram], 4_096);
        assert_eq!(pre(&run(&p)), want, "{vram} MB");
        assert_eq!(tier(&p), t, "{vram} MB");
    }
}

#[test]
fn the_catalog_is_huihui_ai_abliterated_gemma_4_all_pinned() {
    let all: Vec<&LocalModel> = crate::local_setup::standard_models().collect();
    assert_eq!(all.len(), 12, "data/local_catalog.toml parses");
    let pinned = crate::runtime_download::manifest_for_key("linux-x86_64").expect("pinned");
    let pinned_build = build_number(&pinned.version).expect("numbered engine");
    // The other makers' rows: optional, pinned, and never claiming an engine
    // newer than they need. Uncensored builds carry heretic/abliterated in the
    // id; Meta's official Muse Glimmer 1.5 is publisher stock without that.
    for m in all.iter().filter(|m| m.optional) {
        let official = crate::local_setup::is_official_build(m);
        if official {
            assert!(m.abliterated.is_none(), "{}", m.id);
            let owner = m.repo.split('/').next().unwrap_or("");
            assert!(
                matches!(
                    owner,
                    "meta-models" | "ggml-org" | "unsloth" | "mistralai" | "Qwen"
                ) || (owner == "bartowski"
                    && matches!(
                        m.id,
                        "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m"
                            | "qwen2.5-coder-7b-instruct-q4_k_m"
                    )),
                "{}",
                m.id
            );
        } else {
            assert!(
                m.id.contains("-heretic-") || m.id.contains("-abliterated-"),
                "{}",
                m.id
            );
            assert!(m.abliterated.is_some(), "{}", m.id);
        }
        assert!(
            m.sha256.len() == 64 && m.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "{}",
            m.id
        );
        assert!(m.download_mb > 0 && m.run_mb > m.download_mb, "{}", m.id);
        assert!(
            m.min_llama_build.is_none_or(|b| b <= pinned_build),
            "{}",
            m.id
        );
    }
    // The defaults the picker chooses from stay the three curated Gemma 4 builds.
    let models: Vec<&LocalModel> = all.into_iter().filter(|m| !m.optional).collect();
    assert_eq!(models.len(), 3);
    assert!(models.iter().all(|m| !m.name.contains("Qwen")));
    assert!(models
        .iter()
        .all(|m| m.sha256.len() == 64 && m.sha256.bytes().all(|b| b.is_ascii_hexdigit())));
    assert!(models.iter().all(|m| m.license == "Apache-2.0"));
    assert!(models.iter().all(|m| m.quant == "Q4_K"));
    // Every row is an abliterated build, by id, repo and file.
    assert!(models.iter().all(|m| m.id.contains("-abliterated-")
        && m.repo.starts_with("huihui-ai/Huihui-gemma-4-")
        && m.repo
            .ends_with("-it-qat-q4_0-unquantized-abliterated-GGUF")
        && m.file
            .ends_with("-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf")));
    assert!(models
        .iter()
        .all(|m| !m.is_drafter && m.min_llama_build.is_none()));
    assert_eq!(
        models
            .iter()
            .map(|m| (m.id, m.download_mb, m.run_mb))
            .collect::<Vec<_>>(),
        [
            ("gemma-4-26b-a4b-it-abliterated-q4_k", 16_018, 17_400),
            ("gemma-4-e4b-it-abliterated-q4_k", 5_057, 5_868),
            ("gemma-4-e2b-it-abliterated-q4_k", 3_258, 3_888),
        ]
    );
    assert_eq!(
        crate::local_setup::model_by_id("gemma-4-26b-a4b-it-abliterated-q4_k").map(|m| m.sha256),
        Some("4b4f9d4b448fca16230f08d50c18a95c81ecfaefede95d3bdfcf1880b4b620f5")
    );
    // Each one's drafter is the MTP heads file from its own repo, pinned.
    for m in &models {
        let d = crate::local_setup::model_by_id(m.drafter.unwrap()).unwrap();
        assert!(
            d.is_drafter && d.id.ends_with("-it-abliterated-mtp"),
            "{}",
            d.id
        );
        assert_eq!((d.repo, d.pairs_with), (m.repo, Some(m.id)));
        assert_eq!(d.remote_name(), "mtp-ggml-model-bf16.gguf");
        assert_ne!(d.file, d.remote_name(), "a name of its own on disk");
        assert!(d.sha256.len() == 64 && d.quant == "BF16" && d.license == "Apache-2.0");
    }
    assert_eq!(
        crate::local_setup::model_by_id("gemma-4-e2b-it-abliterated-mtp").map(|m| m.sha256.len()),
        Some(64)
    );
    // Stock Gemma / old Muse ids find nothing; Muse 1.5 is the curated row.
    for old in [
        "gemma-4-12b-it-q4_k_m",
        "gemma-4-e2b-it-q4_k_m",
        "gemma-4-31b-it-abliterated-q4_k",
        "gemma-4-12b-it-abliterated-q4_k",
        "muse-glimmer-30b-q4_k_m",
        "muse-glimmer-30b-dflash-q4_k_m",
        "muse-glimmer-30b-heretic-q4_k_m",
    ] {
        assert_eq!(crate::local_setup::model_by_id(old), None, "{old}");
    }
    assert!(crate::local_setup::model_by_id("muse-glimmer-1.5-30b-q4_k").is_some());
    assert!(crate::local_setup::model_by_id("muse-glimmer-1.5-30b-dflash").is_some());
    assert!(crate::local_setup::model_by_id("muse-glimmer-1.5-30b-mmproj").is_some());
    assert_eq!(smallest().map(|m| m.name), Some("Gemma 4 E2B"));
    assert_eq!(
        models
            .iter()
            .filter(|m| !m.needs_avx2)
            .map(|m| m.name)
            .collect::<Vec<_>>(),
        ["Gemma 4 E2B"]
    );
}

#[test]
fn optional_makers_never_change_the_pick() {
    let machines = [
        gpu(&[16_384], 32_768),
        gpu(&[24_576], 65_536),
        gpu(&[8_192], 16_384),
        gpu(&[4_096], 16_384),
        gpu(&[16_384, 16_384], 65_536),
        cpu_only(16_384),
        cpu_only(65_536),
        apple(16_384),
        apple(65_536),
    ];
    for p in machines {
        let full = score(&p, local_models(), &BenchCache::new());
        let picked = full.iter().find(|x| x.preselected).map(|x| x.model.id);
        assert_eq!(picked, pre_id(&run(&p)), "{p:?}");
        // An optional row that fits says nothing picks it for you.
        for x in full.iter().filter(|x| x.model.optional && x.bucket == R) {
            assert!(
                x.reason.contains("never picks it for you"),
                "{}",
                x.model.id
            );
        }
    }
}

fn pre_id(picks: &[Pick]) -> Option<&'static str> {
    picks.iter().find(|x| x.preselected).map(|x| x.model.id)
}

#[test]
fn an_added_file_wins_auto_home_when_it_scores_best() {
    // Both are capable (≥ CAPABLE_QUALITY); the added one is much faster.
    let slow = local_models()
        .iter()
        .find(|m| m.id == "qwen4-35b-a3b-uncensored-q4_k_m")
        .expect("big catalog model");
    let fast = local_models()
        .iter()
        .find(|m| m.id == "gemma-4-e4b-it-abliterated-q4_k")
        .expect("fast capable catalog model");
    assert!(crate::local_skills::resolved(fast).quality >= CAPABLE_QUALITY);
    let installed = AutoFile {
        path: PathBuf::from("/models").join(slow.file),
        model: Some(slow),
        bytes: slow.download_mb * 1_024 * 1_024,
        // Force a slow measured decode so the smaller E4B wins on merit.
        measured: Some(10.0),
    };
    let added = AutoFile {
        path: PathBuf::from("/home/user/models").join(fast.file),
        model: Some(fast),
        bytes: fast.download_mb * 1_024 * 1_024,
        measured: None,
    };
    assert_eq!(
        auto_home(&[installed.clone(), added.clone()]),
        Some(added.path.clone()),
        "the faster added file beats the slow download"
    );
    // A third-party file with a measured speed test can win on merit too.
    let tiny = AutoFile {
        path: PathBuf::from("/home/user/models/mine.gguf"),
        model: None,
        bytes: 400 * 1_024 * 1_024,
        measured: Some(120.0),
    };
    assert_eq!(
        auto_home(&[installed, tiny.clone()]),
        Some(tiny.path),
        "a small added file with a strong speed test beats the slow download"
    );
}

#[test]
fn auto_home_keeps_the_only_file_and_prefers_a_capable_fast_one() {
    let e2b = local_models()
        .iter()
        .find(|m| m.id == "gemma-4-e2b-it-abliterated-q4_k")
        .expect("e2b");
    let only = AutoFile {
        path: PathBuf::from("/models").join(e2b.file),
        model: Some(e2b),
        bytes: e2b.download_mb * 1_024 * 1_024,
        measured: None,
    };
    assert_eq!(auto_home(std::slice::from_ref(&only)), Some(only.path));
    assert_eq!(auto_home(&[]), None);
    assert!(
        (own_speed(3_258 * 1_024 * 1_024) - OWN_REF_TOK_S).abs() < 1e-6,
        "the size reference matches the published tiny-model speed"
    );
}

#[test]
fn small_or_corrupt_unknown_gguf_cannot_hijack_auto_home() {
    let chat = local_models()
        .iter()
        .find(|m| m.id == "qwen4-35b-a3b-uncensored-q4_k_m")
        .expect("big catalog model");
    let installed = AutoFile {
        path: PathBuf::from("/models").join(chat.file),
        model: Some(chat),
        bytes: chat.download_mb * 1_024 * 1_024,
        measured: None,
    };
    let embed = AutoFile {
        path: PathBuf::from("/models/nomic-embed.gguf"),
        model: None,
        bytes: 150 * 1_024 * 1_024,
        measured: None,
    };
    let corrupt = AutoFile {
        path: PathBuf::from("/models/broken.gguf"),
        model: None,
        bytes: 0,
        measured: None,
    };
    assert_eq!(
        auto_home(&[installed.clone(), embed, corrupt]),
        Some(installed.path)
    );
}

#[test]
fn big_model_memory_gate_uses_mem_mb_against_ram_plus_vram() {
    use crate::local_setup::{Evidence, ModelKind, ModelShard, ShardPlace};

    let base = local_models()
        .iter()
        .find(|m| m.id == "qwen4-35b-a3b-uncensored-q4_k_m")
        .expect("base big model");

    static SHARDS_40G: [ModelShard; 2] = [
        ModelShard {
            file: "big40-1.gguf",
            sha256: "aa",
            bytes: 16_000 * 1_024 * 1_024,
            place: ShardPlace::Mem,
        },
        ModelShard {
            file: "big40-2.gguf",
            sha256: "bb",
            bytes: 16_000 * 1_024 * 1_024,
            place: ShardPlace::Disk,
        },
    ];
    let big_fits: &'static [LocalModel] = Box::leak(Box::new([LocalModel {
        id: "big-40g",
        name: "Big 40G",
        kind: ModelKind::Big,
        optional: true,
        evidence: Evidence::Published,
        mem_mb: Some(40_000),
        disk_mb: Some(32_000),
        shards: &SHARDS_40G,
        min_llama_build: None,
        run_mb: 40_000,
        download_mb: 32_000,
        drafter: None,
        ..*base
    }]));
    let big_too_large: &'static [LocalModel] = Box::leak(Box::new([LocalModel {
        id: "big-60g",
        name: "Big 60G",
        kind: ModelKind::Big,
        optional: true,
        evidence: Evidence::Published,
        mem_mb: Some(60_000),
        disk_mb: Some(32_000),
        shards: &SHARDS_40G,
        min_llama_build: None,
        run_mb: 60_000,
        download_mb: 32_000,
        drafter: None,
        ..*base
    }]));

    // 12 GB VRAM + 32 GB RAM -> capacity() == 43_008 MiB (42 GB).
    let mut pc = gpu(&[12_288], 32_768);
    pc.llama_build = Some(12_977);
    let picks_fit = score(&pc, big_fits, &BenchCache::new());
    assert_eq!(picks_fit.len(), 1);
    assert_ne!(
        picks_fit[0].bucket, H,
        "40_000 MiB model should not be hidden on 12 GB VRAM + 32 GB RAM: {:?}",
        picks_fit[0]
    );

    let picks_hide = score(&pc, big_too_large, &BenchCache::new());
    assert_eq!(picks_hide.len(), 1);
    assert_eq!(picks_hide[0].bucket, H);
    assert_eq!(
        picks_hide[0].reason,
        "Needs 58.6 GB of memory; this PC has 42 GB."
    );
}

#[test]
fn measured_decode_thresholds_map_to_too_slow_slow_and_fast() {
    let p = gpu(&[16_384], 32_768);
    let model = "gemma-4-26b-a4b-it-abliterated-q4_k";

    let too_slow: BenchCache = [(model.to_string(), 1.9)].into();
    assert_eq!(
        score(&p, defaults(), &too_slow)[0].bucket,
        TS,
        "1.9 tok/s (< 2.0) must be Too slow"
    );

    let slow: BenchCache = [(model.to_string(), 4.2)].into();
    assert_eq!(
        score(&p, defaults(), &slow)[0].bucket,
        S,
        "4.2 tok/s (< 5.0) must be Slow"
    );

    let fast: BenchCache = [(model.to_string(), 30.0)].into();
    assert_eq!(
        score(&p, defaults(), &fast)[0].bucket,
        R,
        "30.0 tok/s (>= 30.0 on GPU) must be Fast"
    );
}

#[test]
fn slow_prefill_caps_bucket_at_ok_and_adds_long_document_note() {
    let p = gpu(&[16_384], 32_768);
    let model = "gemma-4-26b-a4b-it-abliterated-q4_k";
    let mut bench = BenchCache::new();
    bench.insert_measured("gpu:16384", model, None, 25.0, Some(80.0));
    let picks = score(&p, defaults(), &bench);
    assert_eq!(picks[0].bucket, K);
    assert!(
        picks[0]
            .reason
            .contains("Slow with long documents or agent tasks."),
        "reason should note slow prefill: {}",
        picks[0].reason
    );
}

#[test]
fn s6_ac4_big_catalog_rows_gate_memory_honestly() {
    // Qwen4 Uncensored run_mb = 37_376; on 12 GB VRAM + 16 GB RAM (26 GB usable)
    // it is WontFit. On 12+32 (42 GB) it fits.
    let mut pc_16 = gpu(&[12_288], 16_384);
    pc_16.llama_build = Some(12_977);
    let picks_16 = score(&pc_16, local_models(), &BenchCache::new());
    let uncensored_16 = picks_16
        .iter()
        .find(|p| p.model.id == "qwen4-35b-a3b-uncensored-q4_k_m")
        .expect("qwen4 uncensored present");
    assert_eq!(uncensored_16.bucket, H);
    assert_eq!(
        uncensored_16.reason,
        "Needs 36.5 GB of memory; this PC has 26 GB."
    ); // size_label: 37376 → 36.5 GB; capacity 26624 → 26 GB

    let mut pc_32 = gpu(&[12_288], 32_768);
    pc_32.llama_build = Some(12_977);
    let picks_32 = score(&pc_32, local_models(), &BenchCache::new());
    let uncensored = picks_32
        .iter()
        .find(|p| p.model.id == "qwen4-35b-a3b-uncensored-q4_k_m")
        .expect("qwen4 uncensored present");
    assert_ne!(
        uncensored.bucket, H,
        "Uncensored Qwen4 should not be WontFit on 12+32 GB with b13368: {:?}",
        uncensored
    );
    assert!(
        picks_32
            .iter()
            .all(|p| p.model.id != "qwen3.8-flash-next-abliterated-iq4_xs"),
        "Flash-Next must stay out of the scored catalog"
    );
}

#[test]
fn legacy_bench_json_loads_without_deleting_legacy_files() {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-bench-legacy-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let local_dir = dir.join("local");
    std::fs::create_dir_all(&local_dir).unwrap();
    let legacy = local_dir.join("bench_cache.json");
    std::fs::write(&legacy, r#"{"gemma-4-26b-a4b-it-abliterated-q4_k": 14.5}"#).unwrap();

    let loaded = BenchCache::load(&dir);
    assert!(legacy.exists(), "legacy bench file must remain untouched");
    let e = loaded
        .entry("gemma-4-26b-a4b-it-abliterated-q4_k")
        .expect("legacy entry parsed");
    assert_eq!(e.decode_tok_s, 14.5);
    assert_eq!(e.prefill_tok_s, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bench_cache_for_one_machine_never_returns_another_machines_speed() {
    let mut bench = BenchCache::new();
    bench.insert_measured(
        "old-gpu:8192:16384:ssd",
        "qwen",
        Some(9000),
        40.0,
        Some(900.0),
    );
    bench.insert_measured("this-pc:0:8192:ssd", "qwen", Some(8000), 6.0, Some(60.0));
    bench.insert("legacy".into(), 12.0);

    // Without a machine the newest engine build wins, whichever PC it was on.
    assert_eq!(bench.get("qwen"), Some(40.0));

    let here = bench.clone().for_machine("this-pc:0:8192:ssd");
    assert_eq!(here.get("qwen"), Some(6.0));
    assert_eq!(here.get("legacy"), Some(12.0));
    assert_eq!(here.len(), 2);

    let other = bench.for_machine("another-pc:0:4096:hdd");
    assert_eq!(other.get("qwen"), None);
    assert_eq!(other.get("legacy"), Some(12.0));
}

#[test]
fn load_for_reads_only_this_machines_file_entries() {
    let dir = std::env::temp_dir().join(format!("bench-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut bench = BenchCache::new();
    bench.insert_measured("a:0:8192:ssd", "m", None, 11.0, None);
    bench.insert_measured("b:0:8192:ssd", "m", None, 22.0, None);
    bench.save(&dir).unwrap();
    assert_eq!(
        BenchCache::load_for(&dir, "a:0:8192:ssd").get("m"),
        Some(11.0)
    );
    assert_eq!(
        BenchCache::load_for(&dir, "b:0:8192:ssd").get("m"),
        Some(22.0)
    );
    assert_eq!(BenchCache::load_for(&dir, "c:0:8192:ssd").get("m"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

const QWEN4_ROWS: [&str; 1] = ["qwen4-35b-a3b-uncensored-q4_k_m"];

fn qwen4(p: &Profile) -> Vec<(&'static str, Bucket, bool)> {
    score(p, local_models(), &BenchCache::new())
        .into_iter()
        .filter(|x| QWEN4_ROWS.contains(&x.model.id))
        .map(|x| (x.model.id, x.bucket, x.preselected))
        .collect()
}

fn qwen4_ready(p: Profile) -> Profile {
    Profile {
        llama_build: Some(12_969),
        ..p
    }
}

#[test]
fn qwen4_rows_are_hidden_until_the_engine_has_qwen4_moe() {
    let p = Profile {
        llama_build: Some(12_963),
        ..gpu(&[24_576], 65_536)
    };
    for x in score(&p, local_models(), &BenchCache::new())
        .into_iter()
        .filter(|x| x.model.id.starts_with("qwen4-35b-a3b-"))
    {
        assert_eq!(x.bucket, H, "{}", x.model.id);
        assert!(
            x.reason
                .starts_with("Needs llama.cpp b12969 or newer; this engine is b12963."),
            "{}: {}",
            x.model.id,
            x.reason
        );
    }
}

#[test]
fn qwen4_rows_follow_the_hardware_once_the_engine_is_new_enough() {
    // 16 GB of RAM and no GPU: the uncensored build does not fit.
    for (id, bucket, _) in qwen4(&qwen4_ready(cpu_only(16_384))) {
        assert_eq!(bucket, H, "{id}");
    }
    // 48 GB of RAM: the curated uncensored build fits.
    let got = qwen4(&qwen4_ready(cpu_only(49_152)));
    assert_eq!(
        got.iter().map(|(id, b, _)| (*id, *b)).collect::<Vec<_>>(),
        vec![("qwen4-35b-a3b-uncensored-q4_k_m", R)]
    );
    for (id, bucket, _) in qwen4(&qwen4_ready(cpu_only(65_536))) {
        assert_ne!(bucket, H, "{id}");
    }
}

#[test]
fn qwen4_rows_are_never_preselected_for_first_run() {
    for ram in [32_768, 65_536, 131_072] {
        for p in [
            qwen4_ready(cpu_only(ram)),
            qwen4_ready(gpu(&[24_576], ram)),
            Profile {
                simd: CpuSimd::Neon,
                ..qwen4_ready(apple(ram))
            },
        ] {
            for (id, _, preselected) in qwen4(&p) {
                assert!(!preselected, "{id} at {ram} MB");
            }
            assert!(pre(&score(&p, local_models(), &BenchCache::new()))
                .is_none_or(|n| !n.starts_with("Qwen4")),);
        }
    }
}

#[test]
fn the_pinned_engine_runs_qwen4_so_its_rows_show_on_a_big_enough_machine() {
    let pinned = crate::runtime_download::manifest_for_key("linux-x86_64")
        .expect("pinned engine")
        .version;
    assert_eq!(pinned, "b13695");
    let p = Profile {
        llama_build: build_number(&pinned),
        ..cpu_only(65_536)
    };
    let got = qwen4(&p);
    assert_eq!(got.len(), 1);
    for (id, bucket, preselected) in got {
        assert_ne!(bucket, H, "{id}");
        assert!(!preselected, "{id}");
    }
}

#[test]
fn lightning_requires_the_fixed_engine_and_enough_ram() {
    let m = crate::local_setup::model_by_id("nvidia-nemotron3.5-lightning-30b-a3b-q4_0").unwrap();
    let old = Profile {
        llama_build: Some(13_368),
        ..cpu_only(65_536)
    };
    let (bucket, why) = rate(&old, m, None);
    assert_eq!(bucket, H);
    assert!(why.contains("b13560"));
    let new = Profile {
        llama_build: Some(13_560),
        ..old
    };
    assert_ne!(rate(&new, m, None).0, H);
    let small = Profile {
        ram_mb: 8_192,
        ..new
    };
    assert_eq!(rate(&small, m, None).0, H);
}

#[test]
fn curated_chat_and_big_ids_match_the_keep_list() {
    const KEEP: &[&str] = &[
        "qwen3-coder-next-80b-a3b-q4_k_m",
        "qwen3-coder-next-80b-a3b-iq4_xs",
        "qwen3-coder-next-80b-a3b-ud-iq4_xs",
        "qwen4-35b-a3b-uncensored-q4_k_m",
        "nanbeige4.3-33b-iq4_xs",
        "qwen3-coder-30b-a3b-instruct-q4_k_m",
        "nvidia-nemotron3.5-lightning-30b-a3b-q4_0",
        "nanbeige4.3-33b-q4_k_m",
        "hermes-4.3-36b-heretic-i1-iq4_xs",
        "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m",
        "gemma-4-26b-a4b-it-abliterated-q4_k",
        "muse-glimmer-1.5-30b-q4_k",
        "devstral-small2-24b-q4_k_m",
        "qwen2.5-coder-14b-instruct-q4_k_m",
        "nous-hermes4-14b-abliterated-q4_k_m",
        "mistral-ministral3-14b-reasoning-q4_k_m",
        "mistral-ministral3-8b-reasoning-q4_k_m",
        "gemma-4-e4b-it-abliterated-q4_k",
        "qwen2.5-coder-7b-instruct-q4_k_m",
        "gemma-4-e2b-it-abliterated-q4_k",
        "qwen3-4b-q4_k_m",
        "qwen2.5-coder-3b-instruct-q4_k_m",
        "qwen3.6-35b-a3b-cad-ud-q4_k_m",
        "qwen3.6-35b-a3b-cad-ud-iq3_s",
        "qwen3.5-9b-cad-q4_k_m",
        "qwen3-vl-8b-instruct-cad-q4_k_m",
    ];
    let mut got: Vec<&str> = local_models()
        .iter()
        .filter(|m| m.is_chat())
        .map(|m| m.id)
        .collect();
    got.sort_unstable();
    let mut want = KEEP.to_vec();
    want.sort_unstable();
    assert_eq!(got, want);
}

#[test]
fn backend_scoped_bench_cache_never_reuses_legacy_or_other_backend_rows() {
    let mut cache = BenchCache::new();
    let legacy = "RX 9070 XT:16384:65536:ssd";
    let cpu = format!("{legacy}{LOADED_BACKEND_SCOPE}CPU");
    let rocm = format!("{legacy}{LOADED_BACKEND_SCOPE}ROCm");
    cache.insert_measured(legacy, "m", Some(13368), 6.1, None);
    cache.insert("m".into(), 3.0);
    cache.insert_measured(&cpu, "m", Some(13368), 6.1, None);
    assert_eq!(cache.for_machine(&rocm).get("m"), None);
    let mut cache = BenchCache::new();
    cache.insert_measured(legacy, "m", Some(13368), 6.1, None);
    cache.insert("m".into(), 3.0);
    cache.insert_measured(&cpu, "m", Some(13368), 6.1, None);
    assert!(cache.resolve("m", Some(&rocm), Some(13368)).is_none());
    cache.insert_measured(&rocm, "m", Some(13368), 42.0, None);
    cache.prune_unattributed();
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.clone().for_machine(&cpu).get("m"), Some(6.1));
    assert_eq!(cache.for_machine(&rocm).get("m"), Some(42.0));
}

#[test]
fn auto_home_never_picks_a_big_dense_file_that_would_split_with_the_cpu() {
    let mib = 1_024 * 1_024;
    let big = AutoFile {
        path: PathBuf::from("/home/user/models/gemma-4-31b-q4_k.gguf"),
        model: None,
        bytes: 17_821 * mib,
        measured: None,
    };
    let small = AutoFile {
        path: PathBuf::from("/home/user/models/gemma-12b-q4_k.gguf"),
        model: None,
        bytes: 7_000 * mib,
        measured: Some(9.0),
    };
    let rx_9070_xt = gpu(&[16_304], 65_536);
    let both = [big.clone(), small.clone()];
    assert_eq!(
        auto_home(&both),
        Some(big.path.clone()),
        "by size alone it looks fast"
    );
    // On a 16 GB card it splits with the CPU: about 6.2 tok/s.
    assert!((own_speed_on(Some(&rx_9070_xt), big.bytes) - 6.21).abs() < 0.01);
    assert_eq!(auto_home_for(Some(&rx_9070_xt), &both), Some(small.path));
    // Alone it stays home: there's nothing else to load.
    assert_eq!(
        auto_home_for(Some(&rx_9070_xt), std::slice::from_ref(&big)),
        Some(big.path.clone())
    );
    // A 24 GB card holds it, so it's scored by size as before.
    assert!(
        (own_speed_on(Some(&gpu(&[24_576], 65_536)), big.bytes) - own_speed(big.bytes)).abs()
            < 1e-9
    );
}

#[test]
fn auto_home_prefers_the_small_everyday_catalog_model_over_26b() {
    let e4b = crate::local_setup::model_by_id("gemma-4-e4b-it-abliterated-q4_k").expect("E4B");
    let g26 = crate::local_setup::model_by_id("gemma-4-26b-a4b-it-abliterated-q4_k").expect("26B");
    let everyday = AutoFile {
        path: PathBuf::from("/home/user/models").join(e4b.file),
        model: Some(e4b),
        bytes: e4b.download_mb * 1_024 * 1_024,
        measured: None,
    };
    let heavy = AutoFile {
        path: PathBuf::from("/home/user/models").join(g26.file),
        model: Some(g26),
        bytes: g26.download_mb * 1_024 * 1_024,
        measured: None,
    };
    let both = [heavy.clone(), everyday.clone()];
    assert_eq!(auto_home(&both), Some(everyday.path.clone()));
    let rx = gpu(&[16_304], 59_392);
    assert_eq!(auto_home_for(Some(&rx), &both), Some(everyday.path));
}

#[test]
fn current_backend_picker_does_not_borrow_another_engine_build() {
    let machine = format!("exact-engine-v1:4096:123|host{LOADED_BACKEND_SCOPE}CUDA");
    let model = "fixture";
    let mut history = BenchCache::new();
    history.insert_measured(&machine, model, Some(13_369), 100.0, None);
    history.insert_measured(&machine, model, None, 150.0, None);
    assert_eq!(
        history
            .clone()
            .for_verified_engine(&machine, 13_368)
            .get(model),
        None
    );
    history.insert_measured(&machine, model, Some(13_368), 3.0, None);
    assert_eq!(
        history
            .clone()
            .for_verified_engine(&machine, 13_368)
            .get(model),
        Some(3.0)
    );
    let unknown = format!("exact-engine-v1:4096:123|host{LOADED_BACKEND_SCOPE}Unknown");
    history.insert_measured(&unknown, model, Some(13_368), 80.0, None);
    assert!(history.for_verified_engine(&unknown, 13_368).is_empty());
}

#[test]
fn cascade_coding_row_requires_compatible_engine_and_memory() {
    let id = "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m";
    for (build, ram, expected_hidden) in [
        (13_559, 65_536, true),
        (13_560, 16_384, true),
        (13_560, 65_536, false),
    ] {
        let p = Profile {
            llama_build: Some(build),
            ..cpu_only(ram)
        };
        let rows = score(&p, local_models(), &BenchCache::new());
        let item = rows.iter().find(|r| r.model.id == id).unwrap();
        assert_eq!(item.bucket == H, expected_hidden);
        assert!(!item.preselected);
    }
}

#[test]
fn cad_models_check_projector_space_and_never_preselect() {
    let m = crate::local_setup::model_by_id("qwen3.6-35b-a3b-cad-ud-iq3_s").unwrap();
    let proj = crate::local_setup::model_by_id(m.projector.unwrap()).unwrap();
    let p = Profile {
        llama_build: Some(13_695),
        free_disk_mb: disk_needed_mb(m) + crate::local_setup::total_download_mb(proj) - 1,
        ..gpu(&[16_384], 32_768)
    };
    let (bucket, reason) = rate(&p, m, None);
    assert_eq!(bucket, H);
    assert!(reason.contains("free disk"));
    let p = Profile {
        free_disk_mb: p.free_disk_mb + 1,
        ..p
    };
    assert_ne!(rate(&p, m, None).0, H);
    let older = Profile {
        llama_build: Some(13_694),
        ..p.clone()
    };
    assert_eq!(rate(&older, m, None).0, H);
    let picks = score(&p, local_models(), &BenchCache::new());
    assert!(picks
        .iter()
        .filter(|x| crate::local_setup::use_case(x.model.id) == crate::local_setup::UseCase::Cad3d)
        .all(|x| !x.preselected));
}

#[test]
fn min_budget_allows_256_mib_tolerance_only_on_16gb_plus_gpus() {
    assert!(meets_min_budget(Memory::Gpu, 16_304, 16_384));
    assert!(meets_min_budget(Memory::Gpu, 16_128, 16_384));
    assert!(!meets_min_budget(Memory::Gpu, 16_127, 16_384));
    // Sub-16 GB boundaries stay strict.
    assert!(!meets_min_budget(Memory::Gpu, 6_143, 6_144));
    assert!(meets_min_budget(Memory::Gpu, 6_144, 6_144));
    // Unified and system memory stay strict.
    assert!(!meets_min_budget(Memory::Unified, 16_304, 16_384));
    assert!(!meets_min_budget(Memory::System, 16_304, 16_384));

    // Real 16 GB RX 9070 XT reporting 16_304 MiB passes min_budget.gpu = 16_384.
    let p = Profile {
        llama_build: Some(13_695),
        ..gpu(&[16_304], 59_392)
    };
    let devstral = crate::local_setup::model_by_id("devstral-small2-24b-q4_k_m").unwrap();
    let muse = crate::local_setup::model_by_id("muse-glimmer-1.5-30b-q4_k").unwrap();
    assert_eq!(rate(&p, devstral, None).0, R);
    assert_eq!(rate(&p, muse, None).0, R);
}

#[test]
fn partial_offload_flags_spilling_models_honestly_on_16gb_gpu() {
    let p = Profile {
        llama_build: Some(13_695),
        ..gpu(&[16_304], 59_392)
    };
    let picks = score(&p, local_models(), &BenchCache::new());
    let find = |id: &str| picks.iter().find(|x| x.model.id == id).unwrap();

    // Gemma 4 26B-A4B (run_mb 17_400) and Qwen4-35B-A3B (run_mb 37_376) spill experts to RAM.
    assert!(find("gemma-4-26b-a4b-it-abliterated-q4_k").partial_offload);
    assert!(find("qwen4-35b-a3b-uncensored-q4_k_m").partial_offload);
    // Gemma 4 E4B and recalibrated Qwen3.6 UD-IQ3_S (16k ctx) fit inside 16_304 MiB.
    assert!(!find("gemma-4-e4b-it-abliterated-q4_k").partial_offload);
    let qwen36 = find("qwen3.6-35b-a3b-cad-ud-iq3_s");
    assert_eq!(qwen36.model.ctx_default, 16_384);
    assert!(!qwen36.partial_offload);
    assert_eq!(qwen36.bucket, R);
}

#[test]
fn a_calibrated_device_scales_unmeasured_estimates_only() {
    let catalogued =
        crate::local_setup::model_by_id("gemma-4-26b-a4b-it-abliterated-q4_k").unwrap();
    let mut m = *catalogued;
    m.min_llama_build = None;
    m.tok_s.gpu = 20;
    m.optional = false;
    let p = gpu(&[65_536], 65_536);
    assert!(!is_partial_offload(&p, &m));

    let half = BenchCache::new().with_calibration(0.5);
    assert_eq!(half.speed(&p, &m), 10.0);
    assert_eq!(half.estimate(&p, &m, 20), 10);
    let (bucket, why) = rate_calibrated(&p, &m, None, 0.5);
    assert_eq!(bucket, K);
    assert!(why.contains("about 10 tok/s"), "{why}");

    let mut measured = half.clone();
    measured.insert(m.id.to_string(), 17.0);
    assert_eq!(measured.speed(&p, &m), 17.0);
    assert_eq!(
        BenchCache::new().with_calibration(f64::NAN).speed(&p, &m),
        20.0
    );
    // The saved file holds measurements only.
    assert_eq!(serde_json::to_string(&half).unwrap(), "{}");
}
