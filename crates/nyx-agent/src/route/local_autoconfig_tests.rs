use super::*;
use nyx_core::local_picker::CpuSimd;
use nyx_core::local_profile::{CpuInfo, Gpu, GpuVendor, PowerInfo, Thermal};

fn gpu(vendor: GpuVendor, name: &str, vram_mb: u64, free: Option<u64>) -> Gpu {
    Gpu {
        vendor,
        name: name.into(),
        vram_mb,
        free_vram_mb: free,
        integrated: false,
        unified: false,
        driver: "580.95.05".into(),
        device_id: None,
        gfx: None,
    }
}

fn machine(gpus: Vec<Gpu>, ram_mb: u64, free_ram_mb: Option<u64>, cpu: CpuInfo) -> LocalProfile {
    LocalProfile {
        os: "linux",
        arch: "x86_64",
        gpus,
        cpu,
        ram_mb,
        free_ram_mb,
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: nyx_core::local_profile::DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

fn rtx_4070_laptop() -> LocalProfile {
    machine(
        vec![gpu(
            GpuVendor::Nvidia,
            "NVIDIA GeForce RTX 4070",
            12_282,
            Some(11_500),
        )],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    )
}

/// Gemma-4-12B-shaped: 48 layers, 8 KV heads of 256.
fn dense_12b() -> GgufMeta {
    GgufMeta {
        arch: "gemma4".into(),
        block_count: 48,
        context_length: 131_072,
        embedding_length: 3_840,
        head_count: 16,
        head_count_kv: 8,
        key_length: 256,
        value_length: 256,
        expert_count: 0,
        expert_bytes: 0,
        file_mb: 7_039,
        tokenizer: None,
        nextn_layers: 0,
        sliding_window: 0,
        swa_pattern: vec![],
        kv_heads: vec![],
        key_length_swa: 0,
        value_length_swa: 0,
        full_attention_interval: 0,
        ..GgufMeta::default()
    }
}

fn dense_4b() -> GgufMeta {
    GgufMeta {
        block_count: 36,
        head_count_kv: 4,
        file_mb: 5_088,
        ..dense_12b()
    }
}

fn moe_26b() -> GgufMeta {
    GgufMeta {
        block_count: 30,
        context_length: 262_144,
        expert_count: 128,
        file_mb: 16_018,
        ..dense_12b()
    }
}

fn dense_31b() -> GgufMeta {
    GgufMeta {
        block_count: 60,
        context_length: 262_144,
        head_count_kv: 16,
        file_mb: 17_821,
        ..dense_12b()
    }
}

fn amd_16gb_desktop() -> LocalProfile {
    machine(
        vec![gpu(GpuVendor::Amd, "AMD Radeon GPU", 16_304, None)],
        59_392,
        Some(40_000),
        CpuInfo::new(32, 16, 0, CpuSimd::Avx2),
    )
}

#[test]
fn kv_cache_size_follows_layers_heads_and_type() {
    assert_eq!(kv_mb(&dense_12b(), 16_384, KvType::Q8), 3_264);
    assert_eq!(kv_mb(&dense_12b(), 8_192, KvType::Q4), 864);
    // q8 K + q4 V averages the two sides: (1088 + 576) / 2 = 832 B/1k.
    assert_eq!(kv_mb(&dense_12b(), 8_192, KvType::Q8kQ4v), 1_248);
    assert_eq!(kv_mb(&dense_31b(), 32_768, KvType::Q8), 16_320);
}

/// [`dense_12b`] with Gemma-style sliding windows: five of every six layers
/// see only the last 1,024 tokens.
fn swa_12b() -> GgufMeta {
    GgufMeta {
        sliding_window: 1_024,
        swa_pattern: nyx_core::gguf::every_nth_full(6, 48),
        ..dense_12b()
    }
}

#[test]
fn sliding_window_layers_cost_their_window_and_each_extra_slot_one_more() {
    // 40 window layers at 1,536 cells and 8 full layers at 32k, against
    // 6,528 MB with every layer at the full context.
    assert_eq!(kv_mb(&swa_12b(), 32_768, KvType::Q8), 1_343);
    assert_eq!(kv_mb(&dense_12b(), 32_768, KvType::Q8), 6_528);
    // Four slots in one pool: 4 x 1,024 + 512 window cells.
    assert_eq!(kv_mb_for(&swa_12b(), 32_768, KvType::Q8, 4), 1_853);
    // Full layers don't grow with slots.
    assert_eq!(kv_mb_for(&dense_12b(), 32_768, KvType::Q8, 4), 6_528);
    assert_eq!(swa_cells(1_024, 1, 32_768), 1_536);
    assert_eq!(swa_cells(1_000, 1, 32_768), 1_536);
    assert_eq!(swa_cells(1_024, 4, 32_768), 4_608);
    assert_eq!(swa_cells(1_024, 1, 1_024), 1_024);
    assert_eq!(swa_cells(0, 2, 8_192), 512);
}

#[test]
fn a_sliding_window_12b_on_a_12_gb_gpu_gets_twice_the_context_at_q8_and_two_slots() {
    let a = autoconfig(
        &rtx_4070_laptop(),
        &swa_12b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(
        (a.ngl, a.ctx, a.kv, a.run.seqs()),
        (49, 16_384, KvType::Q8, 2)
    );
    assert_eq!(a.run.slots.kv_unified, Some(true));
    // The same card with every layer at the full context stops at 8k.
    let dense = autoconfig(
        &rtx_4070_laptop(),
        &dense_12b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!((dense.ctx, dense.run.seqs()), (8_192, 1));
}

#[test]
fn a_12_gb_gpu_keeps_the_whole_12b_on_the_gpu_with_q8k_q4v() {
    let a = autoconfig(
        &rtx_4070_laptop(),
        &dense_12b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(
        a,
        LaunchArgs {
            backend: Backend::Cuda,
            fit: false,
            placement: Placement::Gpu,
            ngl: 49,
            all_layers: 49,
            n_cpu_moe: None,
            expert_part: None,
            experts_mb: None,
            fallback_offload: None,
            ctx: 8_192,
            kv: KvType::Q8kQ4v,
            threads: 4,
            cpu_threads: 6,
            threads_batch: None,
            flash_attn: true,
            load: LoadMode::Auto,
            ple: None,
            rocm_table: false,
            device: None,
            tensor_split: None,
            draft: None,
            cpu_only: false,
            run: run_with_slots(1),
            projector: None,
            batch: Some(512),
        }
    );
    assert_eq!(
        a.to_args().join(" "),
        "-ngl 49 -c 8192 --threads 4 --cache-type-k q8_0 --cache-type-v q4_0 --flash-attn on --batch-size 512 --parallel 1 --no-kv-unified --cache-prompt"
    );
}

#[test]
fn throttle_halves_the_budget_and_offloads_part_of_the_layers() {
    let a = autoconfig(
        &rtx_4070_laptop(),
        &dense_12b(),
        Backend::Cuda,
        GovState::Throttle,
        &Overrides::default(),
        None,
    );
    assert_eq!((a.ngl, a.ctx, a.kv, a.threads), (24, 8_192, KvType::Q8, 2));
}

#[test]
fn a_cpu_only_launch_uses_every_core_up_to_four_and_most_of_the_rest() {
    let threads = |phys: u32, state| {
        let p = machine(
            vec![],
            16_384,
            None,
            CpuInfo::new(phys * 2, phys, 0, CpuSimd::Avx2),
        );
        autoconfig(
            &p,
            &dense_4b(),
            Backend::Cpu,
            state,
            &Overrides::default(),
            None,
        )
        .threads
    };
    let normal: Vec<u32> = [2, 4, 8, 16]
        .iter()
        .map(|&c| threads(c, GovState::Normal))
        .collect();
    assert_eq!(normal, [2, 4, 6, 12]);
    let throttle: Vec<u32> = [2, 4, 8, 16]
        .iter()
        .map(|&c| threads(c, GovState::Throttle))
        .collect();
    assert_eq!(throttle, [1, 2, 3, 6]);
    assert_eq!(threads(8, GovState::RampUp), 8);
}

#[test]
fn a_gpu_launch_keeps_half_the_cores() {
    let threads = |state| {
        autoconfig(
            &rtx_4070_laptop(),
            &dense_4b(),
            Backend::Cuda,
            state,
            &Overrides::default(),
            None,
        )
        .threads
    };
    assert_eq!(threads(GovState::Normal), 4);
    assert_eq!(threads(GovState::Throttle), 2);
    assert_eq!(launch_threads(1, GovState::Normal, false), 1);
}

#[test]
fn cpu_only_runs_no_gpu_layers_and_keeps_context_short() {
    let p = machine(vec![], 16_384, None, CpuInfo::new(8, 4, 0, CpuSimd::Avx2));
    let a = autoconfig(
        &p,
        &dense_4b(),
        Backend::Cpu,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(
        (a.ngl, a.ctx, a.kv, a.threads, a.flash_attn, a.load),
        (0, 8_192, KvType::Q8, 4, true, LoadMode::Auto)
    );
    // A q8_0 V cache needs flash attention on, or llama-server won't load.
    assert!(a.to_args().windows(2).any(|w| w == ["--flash-attn", "on"]));
}

#[test]
fn moe_on_a_16_gb_gpu_keeps_every_layer_and_moves_experts_to_ram() {
    let p = amd_16gb_desktop();
    let a = autoconfig(
        &p,
        &moe_26b(),
        Backend::Rocm,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert!(a.fit);
    assert_eq!(a.placement, Placement::Split);
    assert_eq!(
        (
            a.ngl,
            a.n_cpu_moe,
            a.fallback_offload,
            a.ctx,
            a.kv,
            a.threads
        ),
        (31, None, Some((31, Some(14))), 16_384, KvType::Q8, 8)
    );
    assert_eq!(
        a.to_args().join(" "),
        "--fit on -c 16384 --threads 8 --cache-type-k q8_0 --cache-type-v q8_0 --flash-attn on --batch-size 512 --load-mode mmap+mlock --parallel 2 --kv-unified --cache-prompt"
    );
    let fb = fallback_from_fit(&a);
    assert_eq!(
        (fb.fit, fb.placement, fb.ngl, fb.n_cpu_moe),
        (false, Placement::Split, 31, Some(14))
    );
    // Idle: 90% of memory, every P-core for generation and prompt batches.
    let r = autoconfig(
        &p,
        &moe_26b(),
        Backend::Rocm,
        GovState::RampUp,
        &Overrides::default(),
        None,
    );
    assert!(r.fit);
    assert_eq!(
        (r.fallback_offload, r.threads, r.threads_batch),
        (Some((31, Some(10))), 16, Some(16))
    );
}

#[test]
fn apple_unified_memory_offloads_every_layer_when_it_fits() {
    let mac = LocalProfile {
        os: "macos",
        arch: "aarch64",
        gpus: vec![Gpu {
            unified: true,
            ..gpu(GpuVendor::Apple, "Apple M3 Pro", 22_937, None)
        }],
        ..machine(
            vec![],
            32_768,
            Some(20_000),
            CpuInfo::new(12, 12, 6, CpuSimd::Neon),
        )
    };
    let a = autoconfig(
        &mac,
        &moe_26b(),
        Backend::Metal,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(
        (a.ngl, a.n_cpu_moe, a.ctx, a.kv, a.threads),
        (31, None, 8_192, KvType::Q8, 3)
    );
}

#[test]
fn two_gpus_split_the_31b_by_vram() {
    let p = machine(
        vec![
            gpu(GpuVendor::Nvidia, "RTX 4090", 24_576, None),
            gpu(GpuVendor::Nvidia, "RTX 4090", 24_576, None),
        ],
        131_072,
        Some(100_000),
        CpuInfo::new(32, 16, 0, CpuSimd::Avx2),
    );
    let a = autoconfig(
        &p,
        &dense_31b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!((a.ngl, a.ctx, a.kv), (61, 32_768, KvType::Q8));
    let args = a.to_args().join(" ");
    assert!(
        args.contains("--split-mode layer --tensor-split 24576,24576"),
        "{args}"
    );
}

fn mixed_cards() -> LocalProfile {
    machine(
        vec![
            gpu(GpuVendor::Nvidia, "RTX 4090", 24_576, Some(24_000)),
            gpu(GpuVendor::Nvidia, "RTX 3060", 12_288, Some(12_000)),
        ],
        131_072,
        Some(100_000),
        CpuInfo::new(32, 16, 0, CpuSimd::Avx2),
    )
}

#[test]
fn uneven_gpus_split_by_their_free_vram() {
    let a = autoconfig(
        &mixed_cards(),
        &dense_31b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(a.tensor_split, Some(vec![24_000, 12_000]));
    let args = a.to_args().join(" ");
    assert!(
        args.contains("--split-mode layer --tensor-split 24000,12000"),
        "{args}"
    );
    // The engine's own fit refuses to run with a split set.
    let fit = LaunchArgs { fit: true, ..a };
    let args = fit.to_args().join(" ");
    assert!(args.contains("--fit on"), "{args}");
    assert!(!args.contains("--tensor-split"), "{args}");
    assert!(!args.contains("--split-mode"), "{args}");
}

#[test]
fn a_game_on_one_card_shrinks_only_that_cards_share() {
    let free = FreeNow {
        vram_free_mb: Some(24_000),
        ram_free_mb: None,
    };
    let split = |cards: Option<&[u64]>| {
        with_free_cards(mixed_cards(), free, cards)
            .device_plan()
            .tensor_split
    };
    assert_eq!(split(Some(&[12_000, 12_000])), Some(vec![12_000, 12_000]));
    assert_eq!(split(None), Some(vec![16_000, 8_000]));
}

#[test]
fn an_exhausted_card_takes_no_layers_at_launch() {
    let free = FreeNow {
        vram_free_mb: Some(12_000),
        ram_free_mb: None,
    };
    let p = with_free_cards(mixed_cards(), free, Some(&[0, 12_000]));
    let a = autoconfig(
        &p,
        &dense_31b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(a.tensor_split, Some(vec![0, 12_000]));
    let args = LaunchArgs { fit: false, ..a }.to_args().join(" ");
    assert!(args.contains("--tensor-split 0,12000"), "{args}");
}

#[test]
fn a_launch_plans_on_the_cards_its_engine_can_drive() {
    let dir = std::env::temp_dir().join(format!("gh-usable-gpus-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("llama-server");
    std::fs::write(&bin, b"").unwrap();
    std::fs::write(dir.join("libggml-cuda.so"), b"").unwrap();
    let names = |gpus: Vec<Gpu>| gpus.into_iter().map(|g| g.name).collect::<Vec<_>>();
    // A CUDA engine beside a bigger AMD card.
    let hybrid = vec![
        gpu(GpuVendor::Nvidia, "RTX 3060", 12_288, None),
        gpu(GpuVendor::Amd, "Radeon RX 7900 XTX", 24_576, None),
    ];
    assert_eq!(
        names(usable_gpus(hybrid.clone(), Some(&bin), false)),
        ["RTX 3060"]
    );
    std::fs::write(dir.join("libggml-vulkan.so"), b"").unwrap();
    assert_eq!(
        names(usable_gpus(hybrid, Some(&bin), false)),
        ["RTX 3060", "Radeon RX 7900 XTX"]
    );
    // Splitting turned off keeps the biggest card and no split.
    let mut p = mixed_cards();
    p.gpus = usable_gpus(p.gpus, Some(&bin), true);
    assert_eq!(p.gpus.len(), 1);
    let plan = p.device_plan();
    assert_eq!(plan.gpus[0].name, "RTX 4090");
    assert_eq!(plan.tensor_split, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn overrides_are_clamped_to_the_model_and_the_cpu() {
    let a = autoconfig(
        &rtx_4070_laptop(),
        &dense_12b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides {
            ngl: Some(200),
            ctx: Some(4_096),
            threads: Some(99),
            kv: None,
            threads_batch: None,
            n_cpu_moe: None,
            one_gpu: false,
            numa: None,
        },
        None,
    );
    assert_eq!((a.ngl, a.ctx, a.kv, a.threads), (49, 4_096, KvType::Q8, 16));
}

#[test]
fn a_drafter_is_reserved_before_the_context_is_sized() {
    // 12,640 MB free: 10,112 MB to plan for, 9,600 of it for a pair.
    let p = machine(
        vec![gpu(
            GpuVendor::Nvidia,
            "NVIDIA GeForce RTX 4080",
            16_384,
            Some(12_640),
        )],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    let meta = dense_12b();
    // The 12B's MTP heads file: one layer, 822 MB.
    let heads = GgufMeta {
        block_count: 1,
        file_mb: 822,
        ..dense_12b()
    };
    let plan = |reserve: Option<&GgufMeta>| {
        autoconfig(
            &p,
            &meta,
            Backend::Cuda,
            GovState::Normal,
            &Overrides::default(),
            reserve,
        )
    };
    let alone = plan(None);
    let paired = plan(Some(&heads));
    // The context shrinks so the pair stays whole on the GPU.
    assert_eq!((alone.ngl, alone.ctx, alone.kv), (49, 8_192, KvType::Q8));
    assert_eq!(
        (paired.ngl, paired.ctx, paired.kv),
        (49, 4_096, KvType::Q8kQ4v)
    );
    assert_eq!(
        local_spec::fits(&p, &meta, &alone, GovState::Normal, &heads),
        None
    );
    assert_eq!(
        local_spec::fits(&p, &meta, &paired, GovState::Normal, &heads),
        Some(true)
    );
    // An E2B-sized draft model can't fit beside the whole 12B on this card at
    // any context: the plan can't keep the pair, so the model starts alone.
    let e2b = GgufMeta {
        block_count: 35,
        embedding_length: 1_536,
        head_count: 8,
        head_count_kv: 1,
        file_mb: 3_100,
        ..dense_12b()
    };
    let split = plan(Some(&e2b));
    assert_eq!((split.ngl, split.ctx), (11, 16_384));
    assert_eq!(
        local_spec::fits(&p, &meta, &split, GovState::Normal, &e2b),
        None
    );
}

#[test]
fn out_of_memory_backs_off_three_times_then_asks_for_a_smaller_model() {
    let a = LaunchArgs {
        ctx: PARTIAL_CTX_CAP,
        ..autoconfig(
            &rtx_4070_laptop(),
            &dense_12b(),
            Backend::Cuda,
            GovState::Normal,
            &Overrides::default(),
            None,
        )
    };
    let mut ngls = Vec::new();
    let mut cur = a.clone();
    for attempt in 1..=3 {
        match after_oom(&cur, attempt, &OomReport::default()) {
            Retry::Again(next) => {
                ngls.push(next.ngl);
                cur = *next;
            }
            Retry::SmallerModel => panic!("gave up at attempt {attempt}"),
        }
    }
    assert_eq!(ngls, [44, 39, 35]);
    assert_eq!(
        after_oom(&cur, 4, &OomReport::default()),
        Retry::SmallerModel
    );
    let cpu = LaunchArgs {
        ngl: 0,
        ctx: 4_096,
        kv: KvType::Q4,
        ..cur.clone()
    };
    assert_eq!(
        after_oom(&cpu, 1, &OomReport::default()),
        Retry::SmallerModel
    );
    // A CPU launch with a larger context shrinks context and KV first before giving up.
    let cpu_big_ctx = LaunchArgs {
        ngl: 0,
        ctx: 32_768,
        kv: KvType::Q8,
        ..cur
    };
    let Retry::Again(shrunk_cpu) = after_oom(&cpu_big_ctx, 1, &OomReport::default()) else {
        panic!("expected context shrink before SmallerModel");
    };
    // OOM ladder steps Q8 → q8K+q4V before full q4/q4.
    assert_eq!((shrunk_cpu.ctx, shrunk_cpu.kv), (16_384, KvType::Q8kQ4v));

    // A launch with a drafter sheds the drafter on attempt 1 so the main model
    // can fit without dropping down to a smaller model prematurely.
    let drafted = LaunchArgs {
        draft: Some(Box::new(DraftArgs {
            kind: nyx_core::local_draft::DraftKind::Simple,
            model: Some(PathBuf::from("drafters/e2b.gguf")),
            on_gpu: true,
            flags: Default::default(),
        })),
        ..a.clone()
    };
    let Retry::Again(shed) = after_oom(&drafted, 1, &OomReport::default()) else {
        panic!("expected drafter shed on first OOM");
    };
    assert!(shed.draft.is_none());
    assert_eq!(shed.ngl, drafted.ngl);
    // The GPU crashed: the pair moves to the CPU together.
    let cpu = on_cpu(&drafted);
    assert_eq!((cpu.ngl, cpu.cpu_only), (0, true));
    assert_eq!(
        cpu.draft.map(|d| (d.model, d.on_gpu)),
        Some((Some(PathBuf::from("drafters/e2b.gguf")), false))
    );

    let moe = autoconfig(
        &amd_16gb_desktop(),
        &moe_26b(),
        Backend::Rocm,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    // First OOM drops `--fit on` to the computed fallback (31, Some(14)),
    // second OOM steps MoE offload to (31, Some(17)).
    let step1 = match after_oom(&moe, 1, &OomReport::default()) {
        Retry::Again(next) => {
            assert!(!next.fit);
            assert_eq!((next.ngl, next.n_cpu_moe), (31, Some(14)));
            *next
        }
        Retry::SmallerModel => panic!("MoE gave up on fit fallback"),
    };
    match after_oom(&step1, 2, &OomReport::default()) {
        Retry::Again(next) => assert_eq!((next.ngl, next.n_cpu_moe), (31, Some(17))),
        Retry::SmallerModel => panic!("MoE gave up"),
    }

    assert!(oom_in_log("ggml_backend_cuda_buffer_type_alloc_buffer: allocating 9000 MiB on device 0: cudaMalloc failed: out of memory"));
    assert!(oom_in_log("ggml_vulkan: Device memory allocation of size 1 failed. vk::Device::allocateMemory: ErrorOutOfDeviceMemory"));
    assert!(!oom_in_log(
        "main: server is listening on http://127.0.0.1:8080"
    ));

    assert_eq!(
        next_smaller("gemma-4-26b-a4b-it-abliterated-q4_k").map(|m| m.name),
        Some("Gemma 4 E4B")
    );
    assert_eq!(next_smaller("gemma-4-31b-it-abliterated-q4_k"), None);
    assert_eq!(next_smaller("gemma-4-e2b-it-abliterated-q4_k"), None);
    assert_eq!(
        catalog_model_for(Path::new(
            "/m/Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf"
        ))
        .map(|m| m.id),
        Some("gemma-4-e4b-it-abliterated-q4_k")
    );
    // A stock Gemma 4 file from the older catalog runs as an unknown model.
    assert_eq!(
        catalog_model_for(Path::new("/m/gemma-4-E4B-it-Q4_K_M.gguf")),
        None
    );
    assert_eq!(next_smaller("gemma-4-31b-it-q4_k_m"), None);
}

#[test]
fn autotune_records_cap_the_next_plan_per_model_device_and_driver() {
    let dir = std::env::temp_dir().join(format!("grokhub-autotune-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let p = rtx_4070_laptop();
    let key = tune_key(
        Path::new("/m/gemma-4-12B-it-Q4_K_M.gguf"),
        7_381_382_944,
        &p,
        Backend::Cuda,
    );
    assert_eq!(
        key,
        "gemma-4-12B-it-Q4_K_M.gguf:7381382944|NVIDIA GeForce RTX 4070|CUDA|580.95.05|b512"
    );
    assert_eq!(
        tune_key(Path::new("/m/x.gguf"), 1, &p, Backend::Cpu),
        "x.gguf:1|cpu|CPU|580.95.05|b512"
    );
    assert!(load_tuned(&dir).is_empty());
    let t = Tuned {
        ngl: 39,
        n_cpu_moe: None,
        ctx: 8_192,
        kv: KvType::Q4,
        cpu_only: false,
        clean: 0,
        batch: None,
    };
    save_tuned(&dir, &key, &t).unwrap();
    assert_eq!(load_tuned(&dir).get(&key), Some(&t));
    let fresh = autoconfig(
        &p,
        &dense_12b(),
        Backend::Cuda,
        GovState::RampUp,
        &Overrides::default(),
        None,
    );
    let capped = apply_tuned(fresh.clone(), &t);
    assert_eq!((capped.ngl, capped.ctx, capped.kv), (39, 8_192, KvType::Q4));
    assert_eq!(capped.threads, fresh.threads);
    let _ = std::fs::remove_dir_all(dir);
}

pub(crate) fn tiny_gguf() -> Vec<u8> {
    let mut kv = Vec::new();
    let mut put_key = |k: &str, t: u32| {
        kv.extend((k.len() as u64).to_le_bytes());
        kv.extend(k.as_bytes());
        kv.extend(t.to_le_bytes());
    };
    put_key("general.architecture", 8);
    kv.extend(5u64.to_le_bytes());
    kv.extend(b"llama");
    for (k, v) in [
        ("llama.block_count", 16u32),
        ("llama.context_length", 8_192),
        ("llama.embedding_length", 2_048),
        ("llama.attention.head_count", 32),
        ("llama.attention.head_count_kv", 8),
    ] {
        kv.extend((k.len() as u64).to_le_bytes());
        kv.extend(k.as_bytes());
        kv.extend(4u32.to_le_bytes());
        kv.extend(v.to_le_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(6u64.to_le_bytes());
    out.extend(kv);
    out
}

#[test]
fn launch_for_reads_the_header_the_engine_and_the_stored_profile() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("grokhub-launch-for-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let binary = root.join("bin").join("llama-server");
    std::fs::write(&binary, b"").unwrap();
    std::fs::write(root.join("bin").join("libggml-cuda.so"), b"").unwrap();
    let model = root.join("tiny.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();

    assert_eq!(
        launch_for(&binary, &model),
        Ok(None),
        "no hardware read yet"
    );
    set_profile(rtx_4070_laptop(), root.join("local"));
    let (args, key, dir) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!(args.backend, Backend::Cuda);
    assert_eq!((args.ngl, args.ctx, args.kv), (17, 8_192, KvType::Q8));
    assert!(key.starts_with("tiny.gguf:"), "{key}");
    assert_eq!(dir, root.join("local"));
    // A file that isn't GGUF falls back to the one-shot defaults.
    std::fs::write(&model, b"not gguf").unwrap();
    assert_eq!(launch_for(&binary, &model), Ok(None));
    let _ = std::fs::remove_dir_all(root);
}

/// The window a cold computer is judged by is the one its model then loads
/// with, on every kind of machine.
#[test]
fn a_cold_window_is_the_one_the_launch_gets_on_every_machine() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("grokhub-cold-window-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let binary = root.join("bin").join("llama-server");
    std::fs::write(&binary, b"").unwrap();
    let model = root.join("tiny.gguf");
    // The tiny model, trained for 32,768 tokens.
    let mut gguf = tiny_gguf();
    let key = b"llama.context_length";
    let at = gguf.windows(key.len()).position(|w| w == key).unwrap() + key.len() + 4;
    gguf[at..at + 4].copy_from_slice(&32_768u32.to_le_bytes());
    std::fs::write(&model, gguf).unwrap();
    assert_eq!(
        planned_window(&binary, &model),
        None,
        "no hardware read yet"
    );

    let cpu = || CpuInfo::new(8, 4, 0, CpuSimd::Avx2);
    let nvidia = |mb| vec![gpu(GpuVendor::Nvidia, "NVIDIA", mb, Some(mb - 500))];
    let mac = vec![Gpu {
        unified: true,
        ..gpu(GpuVendor::Apple, "Apple M3 Pro", 22_937, None)
    }];
    for (name, engine, p) in [
        (
            "cpu only",
            None,
            machine(vec![], 16_384, Some(10_000), cpu()),
        ),
        (
            "low vram",
            Some("libggml-cuda.so"),
            machine(nvidia(4_096), 16_384, Some(10_000), cpu()),
        ),
        (
            "high vram",
            Some("libggml-cuda.so"),
            machine(nvidia(24_576), 65_536, Some(50_000), cpu()),
        ),
        (
            "unified",
            Some("libggml-metal.so"),
            machine(mac, 32_768, Some(24_000), cpu()),
        ),
    ] {
        let engine = engine.map(|f| root.join("bin").join(f));
        if let Some(f) = &engine {
            std::fs::write(f, b"").unwrap();
        }
        set_profile(p, root.join("local"));
        let cold = planned_window(&binary, &model);
        let (args, ..) = launch_for(&binary, &model).unwrap().expect("planned");
        assert_eq!(cold, Some(Some(u64::from(args.ctx))), "{name}");
        assert!(
            args.ctx > 4_096 && args.ctx <= 32_768,
            "{name}: {}",
            args.ctx
        );
        if let Some(f) = &engine {
            std::fs::remove_file(f).unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_igpu_only_machine_offloads_into_shared_ram_on_vulkan() {
    let igpu = Gpu {
        integrated: true,
        ..gpu(GpuVendor::Intel, "Intel iGPU", 0, None)
    };
    let p = machine(
        vec![igpu],
        32_768,
        Some(24_000),
        CpuInfo::new(12, 6, 0, CpuSimd::Avx2),
    );
    assert_eq!(
        budgets(&p, Backend::Vulkan, GovState::Normal),
        (9_600, 9_600)
    );
    assert_eq!(budgets(&p, Backend::Cpu, GovState::Normal), (0, 19_200));
    let a = autoconfig(
        &p,
        &dense_4b(),
        Backend::Vulkan,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(a.ngl, 37, "every layer fits in the iGPU's half");
    // No GPU at all on a GPU backend still runs on the CPU.
    let bare = machine(
        vec![],
        32_768,
        Some(24_000),
        CpuInfo::new(12, 6, 0, CpuSimd::Avx2),
    );
    assert_eq!(
        budgets(&bare, Backend::Vulkan, GovState::Normal),
        (0, 19_200)
    );
}

#[test]
fn a_remembered_cpu_fallback_keeps_the_next_start_off_the_gpu() {
    let dir = std::env::temp_dir().join(format!("gh-tune-cpu-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let gpu = autoconfig(
        &rtx_4070_laptop(),
        &dense_12b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert!(gpu.ngl > 0 && !gpu.cpu_only);
    let t = Tuned {
        ngl: 0,
        n_cpu_moe: None,
        ctx: gpu.ctx,
        kv: gpu.kv,
        cpu_only: true,
        clean: 0,
        batch: None,
    };
    save_tuned(&dir, "k", &t).unwrap();
    let next = apply_tuned(gpu, load_tuned(&dir).get("k").unwrap());
    assert!(next.cpu_only);
    assert_eq!((next.ngl, next.backend), (0, Backend::Cpu));
    // Records written before this field read as GPU launches.
    let old: Tuned = serde_json::from_str(r#"{"ngl":39,"ctx":8192,"kv":"q4"}"#).unwrap();
    assert!(!old.cpu_only);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_launch_is_sized_to_the_memory_a_game_leaves_free_and_grows_back_after() {
    let p = rtx_4070_laptop();
    // Nothing read: the profile stands.
    assert_eq!(with_free_now(p.clone(), FreeNow::default()), p);
    // A game holds most of the card: the plan sees 3 GB free, not the 11.5 GB
    // the setup probe saw, and RAM follows the live read too.
    let game = with_free_now(
        p.clone(),
        FreeNow {
            vram_free_mb: Some(3_000),
            ram_free_mb: Some(10_000),
        },
    );
    assert_eq!(game.gpus[0].free_vram_mb, Some(3_000));
    assert_eq!(game.free_ram_mb, Some(10_000));
    let (gpu_before, _) = budgets(&p, Backend::Cuda, GovState::Throttle);
    let (gpu_game, ram_game) = budgets(&game, Backend::Cuda, GovState::Throttle);
    assert_eq!((gpu_before, gpu_game, ram_game), (5_750, 1_500, 5_000));
    // Fewer layers on the GPU and a short context, instead of an OOM start.
    let full = autoconfig(
        &p,
        &dense_12b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    let shared = autoconfig(
        &game,
        &dense_12b(),
        Backend::Cuda,
        GovState::Throttle,
        &Overrides::default(),
        None,
    );
    assert_eq!(full.ngl, full.all_layers);
    assert!(shared.ngl < shared.all_layers, "{shared:?}");
    assert!(shared.ctx <= 8_192 && shared.ctx >= 4_096, "{shared:?}");
    // The game took much more than the launch planned for: relaunch; a small
    // wobble does not.
    assert!(vram_dropped(11_500, 3_000));
    assert!(!vram_dropped(11_500, 9_000));
    assert!(!vram_dropped(0, 0));
    // Two cards share the live read in proportion to their size.
    let two = machine(
        vec![
            gpu(GpuVendor::Nvidia, "A", 24_000, Some(20_000)),
            gpu(GpuVendor::Nvidia, "B", 12_000, Some(10_000)),
        ],
        65_536,
        Some(40_000),
        CpuInfo::new(32, 16, 0, CpuSimd::Avx2),
    );
    let two = with_free_now(
        two,
        FreeNow {
            vram_free_mb: Some(9_000),
            ram_free_mb: None,
        },
    );
    assert_eq!(
        (
            two.gpus[0].free_vram_mb,
            two.gpus[1].free_vram_mb,
            two.free_ram_mb
        ),
        (Some(6_000), Some(3_000), Some(40_000))
    );
}

#[test]
fn the_vram_baseline_is_taken_with_our_model_loaded_so_loading_it_never_reads_as_a_game() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static FREE: AtomicU64 = AtomicU64::new(0);
    set_free_probe(Arc::new(|| FreeNow {
        vram_free_mb: Some(FREE.load(Ordering::SeqCst)),
        ram_free_mb: None,
    }));
    // 7.5 GB free before launch; planning never sets the baseline.
    FREE.store(7_500, Ordering::SeqCst);
    if let Ok(mut l) = live().lock() {
        l.launch_free_vram_mb = None;
    }
    assert!(
        !vram_dropped_since_launch(),
        "no baseline before the model is resident"
    );
    // The model took 3.3 GB: that is the baseline, not a drop.
    FREE.store(4_200, Ordering::SeqCst);
    mark_resident();
    assert!(!vram_dropped_since_launch());
    FREE.store(3_500, Ordering::SeqCst);
    assert!(!vram_dropped_since_launch(), "a small dip stays");
    // A game took most of what was left.
    FREE.store(1_200, Ordering::SeqCst);
    assert!(vram_dropped_since_launch());
    // A new launch starts: the old model's baseline no longer counts.
    clear_resident();
    assert!(!vram_dropped_since_launch());
    reset_free_probe();
}

fn whole_gpu_12b() -> LaunchArgs {
    LaunchArgs {
        backend: Backend::Vulkan,
        fit: false,
        placement: Placement::Gpu,
        ngl: 49,
        all_layers: 49,
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: None,
        fallback_offload: None,
        ctx: 16_384,
        kv: KvType::Q8,
        threads: 8,
        cpu_threads: 8,
        threads_batch: Some(16),
        flash_attn: true,
        load: Default::default(),
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: None,
        cpu_only: false,
        run: Default::default(),
        projector: None,
        batch: None,
    }
}

#[test]
fn a_whole_gpu_launch_that_only_changes_threads_is_the_same_launch() {
    let running = whole_gpu_12b();
    assert!(same_launch(&running, &running.clone()));
    let fewer_threads = LaunchArgs {
        threads: 4,
        threads_batch: None,
        ..whole_gpu_12b()
    };
    assert!(same_launch(&running, &fewer_threads));
    let shorter = LaunchArgs {
        ctx: 8_192,
        ..whole_gpu_12b()
    };
    assert!(!same_launch(&running, &shorter));
    // Part of it on the CPU: threads do the work there, so they matter.
    let partial = LaunchArgs {
        ngl: 30,
        placement: Placement::Split,
        ..whole_gpu_12b()
    };
    let partial_fewer = LaunchArgs {
        threads: 4,
        ..partial.clone()
    };
    assert!(!same_launch(&partial, &partial_fewer));
}

#[test]
fn a_launch_that_only_changes_how_the_file_is_read_is_the_same_launch() {
    let locked = LaunchArgs {
        load: LoadMode::Locked,
        ..whole_gpu_12b()
    };
    assert!(same_launch(&whole_gpu_12b(), &locked));
    let mut spread = whole_gpu_12b();
    spread.run.numa = Some(Numa::Distribute);
    assert!(!same_launch(&whole_gpu_12b(), &spread));
}

/// The load flags `a` starts the engine with.
fn load_flags(a: &LaunchArgs) -> String {
    let args = a.to_args();
    let at = args.iter().position(|x| x == "--load-mode");
    at.map_or(String::new(), |i| args[i..i + 2].join(" "))
}

#[test]
fn load_flags_follow_the_os_the_backend_and_the_room_in_ram() {
    let cpu = || CpuInfo::new(16, 8, 0, CpuSimd::Avx2);
    let card = |vendor| vec![gpu(vendor, "GPU", 16_384, Some(15_500))];
    let flags = |os, gpus, backend, meta: &GgufMeta, (ram, free)| {
        let p = LocalProfile {
            os,
            ..machine(gpus, ram, Some(free), cpu())
        };
        let state = GovState::Normal;
        load_flags(&autoconfig(
            &p,
            meta,
            backend,
            state,
            &Overrides::default(),
            None,
        ))
    };
    let (small, big) = (dense_4b(), moe_26b());
    let desk = (65_536, 50_000);
    let nv = || card(GpuVendor::Nvidia);
    let amd = || card(GpuVendor::Amd);
    let arc = || card(GpuVendor::Intel);
    // Wholly on the GPU.
    assert_eq!(
        flags("windows", nv(), Backend::Cuda, &small, desk),
        "--load-mode none"
    );
    assert_eq!(
        flags("windows", arc(), Backend::Vulkan, &small, desk),
        "--load-mode none"
    );
    assert_eq!(flags("linux", nv(), Backend::Cuda, &small, desk), "");
    assert_eq!(flags("linux", arc(), Backend::Sycl, &small, desk), "");
    assert_eq!(flags("linux", amd(), Backend::Vulkan, &small, desk), "");
    assert_eq!(
        flags("linux", amd(), Backend::Rocm, &small, desk),
        "--load-mode none"
    );
    // Experts in RAM, with room to lock them and without.
    for os in ["windows", "linux"] {
        let locked = "--load-mode mmap+mlock";
        assert_eq!(flags(os, nv(), Backend::Cuda, &big, desk), locked, "{os}");
        assert_eq!(
            flags(os, nv(), Backend::Cuda, &big, (16_384, 12_000)),
            "",
            "{os}"
        );
        // The CPU alone, down to a laptop the model doesn't fit.
        assert_eq!(
            flags(os, vec![], Backend::Cpu, &small, desk),
            locked,
            "{os}"
        );
        assert_eq!(
            flags(os, vec![], Backend::Cpu, &small, (8_192, 6_000)),
            "",
            "{os}"
        );
        let paged = flags(os, vec![], Backend::Cpu, &small, (8_192, 2_000));
        assert_eq!(paged, "--load-mode mmap", "{os}");
    }
    // Apple Silicon runs from the mapped file in the memory it shares.
    let mac = |ram: u64| {
        vec![Gpu {
            unified: true,
            ..gpu(GpuVendor::Apple, "Apple GPU", ram * 7 / 10, None)
        }]
    };
    assert_eq!(
        flags("macos", mac(65_536), Backend::Metal, &small, desk),
        "--load-mode mmap+mlock"
    );
    assert_eq!(
        flags(
            "macos",
            mac(16_384),
            Backend::Metal,
            &small,
            (16_384, 9_000)
        ),
        ""
    );
}

#[test]
fn a_launch_cut_back_after_planning_maps_its_weights_again() {
    let unmapped = LaunchArgs {
        load: LoadMode::NoMmap,
        ..whole_gpu_12b()
    };
    assert_eq!(load_flags(&unmapped), "--load-mode none");
    let split = LaunchArgs {
        ngl: 30,
        placement: Placement::Split,
        ..unmapped.clone()
    };
    assert_eq!(load_flags(&split), "");
    assert_eq!(load_flags(&on_cpu(&unmapped)), "");
    let locked = LaunchArgs {
        load: LoadMode::Locked,
        ..split
    };
    assert_eq!(load_flags(&locked), "--load-mode mmap+mlock");
    assert_eq!(load_flags(&on_cpu(&locked)), "");
    let Retry::Again(next) = after_oom(&locked, 1, &OomReport::default()) else {
        panic!("a first out-of-memory failure tries again");
    };
    assert_eq!(load_flags(&next), "");
}

#[test]
fn numa_reaches_the_engine_and_survives_a_move_to_the_cpu() {
    let mut a = whole_gpu_12b();
    a.run.numa = Some(Numa::Isolate);
    let has = |l: &LaunchArgs| l.to_args().windows(2).any(|w| w == ["--numa", "isolate"]);
    assert!(has(&a));
    assert!(has(&on_cpu(&a)));
}

#[test]
fn a_launch_needs_its_gpu_weights_kv_and_buffers_on_the_gpu_and_the_rest_in_ram() {
    assert_eq!(
        launch_need_mb(&dense_12b(), &whole_gpu_12b()),
        (10_943, 512)
    );
    let moe = LaunchArgs {
        ngl: 31,
        all_layers: 31,
        n_cpu_moe: Some(10),
        placement: Placement::Split,
        ctx: 8_192,
        ..whole_gpu_12b()
    };
    assert_eq!(launch_need_mb(&moe_26b(), &moe), (13_342, 4_784));
    let cpu = on_cpu(&whole_gpu_12b());
    assert_eq!(launch_need_mb(&dense_12b(), &cpu), (0, 10_943));
}

#[test]
fn a_second_server_fits_beside_only_with_a_margin_and_a_known_reading() {
    let free = |vram: Option<u64>, ram: Option<u64>| FreeNow {
        vram_free_mb: vram,
        ram_free_mb: ram,
    };
    assert!(fits_beside(free(Some(12_100), Some(3_000)), (11_000, 512)));
    assert!(!fits_beside(free(Some(12_099), Some(3_000)), (11_000, 512)));
    assert!(!fits_beside(free(None, Some(3_000)), (11_000, 512)));
    assert!(!fits_beside(free(Some(20_000), Some(2_600)), (11_000, 512)));
    assert!(fits_beside(free(None, Some(14_100)), (0, 10_943)));
    assert!(!fits_beside(free(None, Some(14_000)), (0, 10_943)));
}

#[test]
fn the_running_models_own_memory_is_added_back_for_a_fresh_plan() {
    let before = FreeNow {
        vram_free_mb: Some(8_000),
        ram_free_mb: Some(30_000),
    };
    let resident = FreeNow {
        vram_free_mb: Some(4_000),
        ram_free_mb: Some(29_000),
    };
    let own = taken(before, resident);
    assert_eq!(
        own,
        FreeNow {
            vram_free_mb: Some(4_000),
            ram_free_mb: Some(1_000),
        }
    );
    let now = FreeNow {
        vram_free_mb: Some(3_000),
        ram_free_mb: None,
    };
    assert_eq!(
        with_own(now, own),
        FreeNow {
            vram_free_mb: Some(7_000),
            ram_free_mb: None,
        }
    );
    assert_eq!(taken(FreeNow::default(), resident), FreeNow::default());
}

/// Tests that set the global profile run one at a time.
pub(crate) static LIVE_TESTS: Mutex<()> = Mutex::new(());

#[cfg(unix)]
#[test]
fn a_model_kept_up_under_throttle_gets_the_sharing_flags_its_engine_knows() {
    use std::os::unix::fs::PermissionsExt;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("grokhub-throttle-flags-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let binary = root.join("bin").join("llama-server");
    std::fs::write(
        &binary,
        "#!/bin/sh\necho '--prio N   priority'\necho '--poll <0...100>   polling'\necho '-ub,   --ubatch-size N   ubatch'\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("bin").join("libggml-cuda.so"), b"").unwrap();
    let model = root.join("tiny.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    set_profile(rtx_4070_laptop(), root.join("local"));
    set_state(GovState::Normal);
    let (normal, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    // Normal is tuned (one slot at 8k, no drafter); Throttle never is.
    let tag = normal.run.tune.clone().expect("tuned");
    assert_eq!(tag.arm.label(), "np1-plain-ub512");
    assert_eq!(
        normal.run,
        super::super::local_flags::RunFlags {
            ubatch: Some(512),
            tune: Some(tag),
            ..Default::default()
        }
    );
    set_state(GovState::Throttle);
    let (shared, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    set_state(GovState::Normal);
    assert_eq!(shared.run.poll, Some(0));
    assert_eq!(shared.run.prio, Some(-1));
    assert_eq!(shared.run.ubatch, Some(128));
    assert_eq!(shared.run.vk_nodes_per_submit, None, "CUDA, not Vulkan");
    assert!(shared.run.low_priority);
    assert_eq!(shared.run.tune, None);
    let args = shared.to_args();
    assert!(args.windows(2).any(|w| w == ["--poll", "0"]));
    assert!(args.windows(2).any(|w| w == ["--prio", "-1"]));
    assert!(args.windows(2).any(|w| w == ["--ubatch-size", "128"]));
    // Later tests start with no hardware read.
    if let Ok(mut l) = live().lock() {
        l.profile = None;
        l.tune_dir = None;
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_out_of_memory_cap_grows_back_a_step_after_two_clean_starts() {
    let dir = crate::harness::test_dir("autotune-grow");
    let capped = Tuned {
        ngl: 30,
        n_cpu_moe: Some(12),
        ctx: 16_384,
        kv: KvType::Q8,
        cpu_only: false,
        clean: 0,
        batch: None,
    };
    save_tuned(&dir, "k", &capped).unwrap();
    clean_start(&dir, "k", 31).unwrap();
    assert_eq!(load_tuned(&dir).get("k").map(|t| t.clean), Some(1));
    clean_start(&dir, "k", 31).unwrap();
    assert_eq!(
        load_tuned(&dir).get("k"),
        Some(&Tuned {
            ngl: 31,
            n_cpu_moe: Some(9),
            ctx: 32_768,
            kv: KvType::Q8,
            cpu_only: false,
            clean: 0,
            batch: None,
        })
    );
    // Once nothing is capped any more, the record goes.
    let near = Tuned {
        ngl: 31,
        n_cpu_moe: None,
        ctx: 65_536,
        kv: KvType::Q8,
        cpu_only: false,
        clean: 1,
        batch: None,
    };
    save_tuned(&dir, "k", &near).unwrap();
    clean_start(&dir, "k", 31).unwrap();
    assert_eq!(load_tuned(&dir).get("k"), None);
    // A GPU crash record stays: a clean CPU start says nothing about the GPU.
    let crashed = Tuned {
        cpu_only: true,
        ..capped
    };
    save_tuned(&dir, "c", &crashed).unwrap();
    clean_start(&dir, "c", 31).unwrap();
    clean_start(&dir, "c", 31).unwrap();
    assert_eq!(load_tuned(&dir).get("c"), Some(&crashed));
}

/// The E4B's file and its catalog MTP heads, as they sit on disk (for the
/// unix-only pair rig).
#[cfg(unix)]
const G12B_FILE: &str = "Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf";
#[cfg(unix)]
const G12B_MTP: &str = "Huihui-gemma-4-E4B-it-abliterated-MTP-BF16.gguf";

/// An NVIDIA card with `free_vram_mb` free and `free_ram_mb` of RAM free.
#[cfg(unix)]
fn card(free_vram_mb: u64, free_ram_mb: u64) -> LocalProfile {
    machine(
        vec![gpu(
            GpuVendor::Nvidia,
            "NVIDIA GeForce RTX",
            8_192,
            Some(free_vram_mb),
        )],
        32_768,
        Some(free_ram_mb),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    )
}

/// A folder with an engine that lists the draft flags, the 12B (a tiny
/// header) and its MTP heads in `drafters/`.
#[cfg(unix)]
fn pair_rig(label: &str) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("grokhub-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(root.join("drafters")).unwrap();
    let binary = root.join("bin").join("llama-server");
    std::fs::write(
        &binary,
        "#!/bin/sh\ncat <<'EOF'\n--spec-draft-n-max N   number of tokens to draft\n--spec-draft-ngl, -ngld, --gpu-layers-draft, --n-gpu-layers-draft N\n--spec-draft-model, -md, --model-draft FNAME\n--spec-type none,draft-simple,draft-eagle3,draft-mtp,draft-dflash\nEOF\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("bin").join("libggml-cuda.so"), b"").unwrap();
    let model = root.join(G12B_FILE);
    std::fs::write(&model, tiny_gguf()).unwrap();
    std::fs::write(root.join("drafters").join(G12B_MTP), tiny_gguf()).unwrap();
    (root, binary, model)
}

/// Settings reads no drafter until a launch says what runs.
#[cfg(unix)]
fn forget_draft_status() {
    local_spec::launched(
        &local_spec::Plan {
            decision: nyx_core::local_draft::Decision::NeedsTest,
            draft: None,
            key: None,
            name: None,
        },
        Path::new("/home/user"),
    );
}

#[cfg(unix)]
#[test]
fn a_pair_that_does_not_fit_starts_the_model_alone_and_one_that_does_loads_its_drafter() {
    use nyx_core::local_draft::Decision;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (root, binary, model) = pair_rig("pair-launch");
    let heads = root.join("drafters").join(G12B_MTP);
    let before = local_spec::Plan {
        decision: Decision::On,
        draft: None,
        key: None,
        name: Some("what ran before".into()),
    };
    local_spec::launched(&before, &root);
    // 1,000 MB of VRAM free plans for 800: the pair needs 1,160 at the
    // shortest context, so the model starts alone, sized without room for
    // the drafter, and Settings says why.
    set_profile(card(1_000, 24_000), root.join("local"));
    set_free_probe(Arc::new(|| FreeNow {
        vram_free_mb: Some(1_000),
        ram_free_mb: Some(24_000),
    }));
    let (alone, _, _) = launch_for(&binary, &model)
        .unwrap()
        .expect("the model plans alone");
    assert_eq!(
        (
            alone.ngl,
            alone.all_layers,
            alone.ctx,
            alone.kv,
            alone.draft
        ),
        (17, 17, 8_192, KvType::Q8, None)
    );
    let no_room = (
        "Gemma 4 E4B draft model".to_string(),
        Decision::Off("the draft model doesn't fit beside the model on this computer"),
    );
    assert_eq!(local_spec::draft_status(), Some(no_room.clone()));
    // Without a VRAM reading the model still starts, alone.
    set_free_probe(Arc::new(|| FreeNow {
        vram_free_mb: None,
        ram_free_mb: Some(24_000),
    }));
    let (blind, _, _) = launch_for(&binary, &model)
        .unwrap()
        .expect("the model plans alone");
    assert_eq!(blind.draft, None);
    // A resident pair whose own 1,400 MB of VRAM leaves 1,000 free reads
    // as no room against the probe alone, and fits once its own memory is
    // added back, as a fresh start of it (or a speed test) would see.
    let probe = |vram: u64| {
        set_free_probe(Arc::new(move || FreeNow {
            vram_free_mb: Some(vram),
            ram_free_mb: Some(24_000),
        }));
    };
    probe(2_400);
    clear_resident();
    probe(1_000);
    mark_resident();
    assert_eq!(
        draft_plan(&binary, &model).map(|p| p.decision),
        Some(no_room.1)
    );
    assert_eq!(
        draft_plan_with(&binary, &model, Some(replan_free())).map(|p| p.decision),
        Some(Decision::NeedsTest)
    );
    reset_free_probe();
    // A governor restart replans the model alone too, never refused.
    let (replanned, _, _) = replan_for(&binary, &model).expect("replanned");
    assert_eq!(replanned.draft, None);
    // The old 1,250 MiB budget counted the draft KV as quantized. Actual
    // F16 draft KV makes the pair exceed even the shortest q4 plan.
    set_profile(card(1_563, 24_000), root.join("local"));
    let (short, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert!(short.draft.is_none());
    // 1,700 MiB free gives 1,360: the pair fits at 4,096 tokens, but not with
    // 512 MB left over, so the drafter stays off.
    set_profile(card(1_700, 24_000), root.join("local"));
    let (tight, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!((tight.ctx, tight.draft), (8_192, None));
    assert_eq!(local_spec::draft_status(), Some(no_room.clone()));
    // 2,340 MiB free gives 1,872: room for the pair and the 512 MB. Untested,
    // the model has it to itself.
    set_profile(card(2_340, 24_000), root.join("local"));
    let (untested, key, dir) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!((untested.ctx, untested.draft), (8_192, None));
    assert_eq!(
        local_spec::draft_status(),
        Some(("Gemma 4 E4B draft model".to_string(), Decision::NeedsTest))
    );
    // Its speed test kept it: the genuine F16-reserved pair fits at 4,096
    // tokens but not 8,192, so the target shrinks before drafting.
    let verdict = |keep| {
        nyx_core::local_draft::save_verdict(
            &dir,
            &nyx_core::local_draft::verdict_key(
                &local_spec::verdict_device(&key, &dir),
                G12B_FILE,
                G12B_MTP,
            ),
            nyx_core::local_draft::Verdict {
                keep,
                acceptance: 0.6,
                gain: if keep { 1.3 } else { 0.9 },
                retest_at: None,
                plain_tok_s: None,
            },
        )
        .unwrap();
    };
    verdict(true);
    let (args, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!(
        (args.ngl, args.all_layers, args.ctx, args.kv),
        (17, 17, 4_096, KvType::Q8)
    );
    let draft = args.draft.clone().expect("the pair loads together");
    assert_eq!(
        (draft.kind, draft.model.as_deref(), draft.on_gpu),
        (
            nyx_core::local_draft::DraftKind::Mtp,
            Some(heads.as_path()),
            true
        )
    );
    assert_eq!(
        local_spec::draft_status(),
        Some(("Gemma 4 E4B draft model".to_string(), Decision::On))
    );
    // An older out-of-memory record capped the layers: a pair ignores the
    // cap (it would refuse it on every launch) but keeps the context cap.
    let capped = Tuned {
        ngl: 10,
        n_cpu_moe: None,
        ctx: 4_096,
        kv: KvType::Q8,
        cpu_only: false,
        clean: 0,
        batch: None,
    };
    save_tuned(&dir, &key, &capped).unwrap();
    let (paired, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!((paired.ngl, paired.ctx), (17, 4_096));
    // The Settings GPU layers override splits the model, so the drafter
    // stays off and Settings names the override as why.
    set_overrides(Overrides {
        ngl: Some(10),
        ..Overrides::default()
    });
    let (split, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!((split.ngl, split.draft), (10, None));
    assert_eq!(
        local_spec::draft_status(),
        Some((
            "Gemma 4 E4B draft model".to_string(),
            Decision::Off("the GPU layers override keeps part of the model off the GPU")
        ))
    );
    set_overrides(Overrides::default());
    // In the gaming setup the pair moves to RAM. Untested there, the model
    // keeps the whole 1,360 MiB budget; once kept, the budget leaves room at
    // 4,096 tokens after reserving the F16 draft KV.
    std::fs::remove_file(dir.join(AUTOTUNE_FILE)).unwrap();
    set_profile(card(6_000, 1_700), root.join("local"));
    let (gpu, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!((gpu.ctx, gpu.kv), (8_192, KvType::Q8));
    set_gaming_test(true);
    let gaming = launch_for(&binary, &model);
    set_gaming_test(false);
    let (gaming, _, _) = gaming.unwrap().expect("planned");
    assert_eq!(
        (gaming.ngl, gaming.cpu_only, gaming.ctx, gaming.kv),
        (0, true, 8_192, KvType::Q8)
    );
    assert_eq!(gaming.draft, None, "untested heads wait during a game");
    nyx_core::local_draft::save_verdict(
        &dir,
        &nyx_core::local_draft::verdict_key(
            &local_spec::verdict_device(local_spec::GAMING_DEVICE, &dir),
            G12B_FILE,
            G12B_MTP,
        ),
        nyx_core::local_draft::Verdict {
            keep: true,
            acceptance: 0.6,
            gain: 1.3,
            retest_at: None,
            plain_tok_s: None,
        },
    )
    .unwrap();
    set_gaming_test(true);
    let gaming = launch_for(&binary, &model);
    set_gaming_test(false);
    let (gaming, _, _) = gaming.unwrap().expect("planned");
    assert_eq!(gaming.ctx, 4_096, "the context makes room for the heads");
    assert_eq!(gaming.draft.map(|d| d.on_gpu), Some(false));
    // A standing verdict against the heads: the model loads alone.
    verdict(false);
    let (alone, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!((alone.ctx, alone.draft), (8_192, None));
    forget_draft_status();
    if let Ok(mut l) = live().lock() {
        l.profile = None;
        l.tune_dir = None;
    }
    let _ = std::fs::remove_dir_all(root);
}

/// The speed test kept the pair of `model` in this launch's profile.
#[cfg(unix)]
fn keep_pair(binary: &Path, model: &Path) {
    let key = draft_plan(binary, model)
        .and_then(|p| p.key)
        .expect("a pair");
    let keep = nyx_core::local_draft::Verdict {
        keep: true,
        acceptance: 0.6,
        gain: 1.3,
        retest_at: None,
        plain_tok_s: None,
    };
    nyx_core::local_draft::save_verdict(&tune_dir().unwrap(), &key, keep).unwrap();
}

#[cfg(unix)]
#[test]
fn a_vram_short_pair_sends_no_draft_flags_to_the_engine() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (root, binary, model) = pair_rig("pair-argv");
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&binary)
        .unwrap()
        .write_all(b"printf '%s\\n' --fit\n")
        .unwrap();
    let argv = |vram: u64| {
        set_profile(card(vram, 24_000), root.join("local"));
        set_free_probe(Arc::new(move || FreeNow {
            vram_free_mb: Some(vram),
            ram_free_mb: Some(24_000),
        }));
        let (args, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
        super::super::local_sidecar::llama_args_with_launch(&model, "127.0.0.1", 8_080, &args)
    };
    let heads = root.join("drafters").join(G12B_MTP);
    let heads = heads.to_string_lossy();
    // Untested, the pair has room but the model starts alone.
    let untested = argv(2_340);
    assert!(!untested.iter().any(|a| *a == heads), "{untested:?}");
    keep_pair(&binary, &model);
    // Kept by its speed test: the heads go out with their draft flags.
    let paired = argv(2_340);
    assert!(paired.windows(2).any(|w| w == ["--fit", "off"]));
    assert!(
        paired
            .windows(2)
            .any(|w| w[0] == "--spec-draft-model" && w[1] == heads),
        "{paired:?}"
    );
    // 1,000 MB free is short for the pair: the model starts with no draft
    // flag and no drafter file.
    let short = argv(1_000);
    for flag in [
        "--spec-type",
        "--spec-draft-model",
        "--spec-draft-ngl",
        "--spec-draft-n-max",
    ] {
        assert!(!short.iter().any(|a| a == flag), "{flag} in {short:?}");
    }
    assert!(!short.iter().any(|a| *a == heads), "{short:?}");
    forget_draft_status();
    reset_free_probe();
    if let Ok(mut l) = live().lock() {
        l.profile = None;
        l.tune_dir = None;
    }
    let _ = std::fs::remove_dir_all(root);
}

fn projector(off_gpu_flag: bool) -> Option<Box<ProjectorArgs>> {
    Some(Box::new(ProjectorArgs {
        file: PathBuf::from("/home/user/models/mmproj.gguf"),
        mb: 1_083,
        off_gpu_flag,
    }))
}

#[test]
fn a_projector_loads_with_mmproj_and_stays_off_the_gpu_with_the_model() {
    let gpu = LaunchArgs {
        projector: projector(true),
        ..whole_gpu_12b()
    };
    let a = gpu.to_args();
    let at = a.iter().position(|x| x == "--mmproj").expect("--mmproj");
    assert_eq!(a[at + 1], "/home/user/models/mmproj.gguf");
    assert!(!a.contains(&"--no-mmproj-offload".to_string()), "{a:?}");
    // On the CPU the picture encoder would still start the GPU backend.
    let cpu = on_cpu(&gpu).to_args();
    assert!(cpu.contains(&"--no-mmproj-offload".to_string()), "{cpu:?}");
    assert!(cpu.contains(&"--mmproj".to_string()));
    let no_layers = LaunchArgs {
        ngl: 0,
        ..gpu.clone()
    }
    .to_args();
    assert!(no_layers.contains(&"--no-mmproj-offload".to_string()));
    // An engine without the flag never gets it.
    let older = LaunchArgs {
        projector: projector(false),
        ..on_cpu(&gpu)
    };
    assert!(!older.to_args().contains(&"--no-mmproj-offload".to_string()));
    assert!(!whole_gpu_12b().to_args().contains(&"--mmproj".to_string()));
}

#[test]
fn a_projector_takes_its_file_and_a_seventh_more() {
    assert_eq!(projector_mb(986_833_408), 1_083);
    assert_eq!(projector_mb(175_115_776), 193);
    assert_eq!(projector_mb(0), 0);
    // The catalog's projector rows say the same.
    for m in local_setup::local_models()
        .iter()
        .filter(|m| m.kind == local_setup::ModelKind::VisionProjector)
    {
        assert_eq!(
            projector_mb(m.download_mb * 1024 * 1024),
            m.run_mb,
            "{}",
            m.id
        );
    }
}

#[test]
fn a_projector_comes_out_of_the_room_before_the_layers_and_the_context() {
    // A 12 GB card with 12,000 MB free: 9,600 MB to plan for.
    let p = machine(
        vec![gpu(
            GpuVendor::Nvidia,
            "NVIDIA GeForce RTX 3060",
            12_288,
            Some(12_000),
        )],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    let meta = dense_12b();
    let heads = GgufMeta {
        block_count: 1,
        file_mb: 822,
        ..dense_12b()
    };
    let plan = |drafter: Option<&GgufMeta>, projector_mb: u64| {
        autoconfig_beside(
            &p,
            &meta,
            Backend::Cuda,
            GovState::Normal,
            &Overrides::default(),
            Beside {
                drafter,
                projector_mb,
                coding: false,
                ..Default::default()
            },
        )
    };
    // Alone the 12B keeps 8k whole on the GPU. A 1,311 MB projector leaves
    // no whole-GPU room at 8k, so, like any model alone, it keeps its
    // context and moves layers to RAM instead.
    let alone = plan(None, 0);
    assert_eq!((alone.ngl, alone.ctx), (49, 8_192));
    let plain = autoconfig(
        &p,
        &meta,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(alone, plain);
    let seeing = plan(None, 1_311);
    assert_eq!(
        (seeing.ngl, seeing.ctx, seeing.kv),
        (30, 16_384, KvType::Q8)
    );
    // With its drafter too there is no whole-GPU room left, so the drafter's
    // check finds no room for the pair once the projector is counted in it.
    let pair = plan(Some(&heads), 1_311);
    let with = LaunchArgs {
        projector: Some(Box::new(ProjectorArgs {
            file: PathBuf::from("/home/user/models/mmproj.gguf"),
            mb: 1_311,
            off_gpu_flag: true,
        })),
        ..pair.clone()
    };
    assert_eq!(
        local_spec::fits(&p, &meta, &with, GovState::Normal, &heads),
        None
    );
    assert_eq!(
        local_spec::pair_need_mb(&meta, &with, &heads),
        local_spec::pair_need_mb(&meta, &pair, &heads) + 1_311
    );
}

#[cfg(unix)]
#[test]
fn a_warm_relaunch_never_starts_a_projector_beside_the_running_server() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("grokhub-warm-vision-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let model = root.join("tiny.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    set_free_probe(Arc::new(|| FreeNow {
        vram_free_mb: Some(64_000),
        ram_free_mb: Some(64_000),
    }));
    let next = whole_gpu_12b();
    assert!(warm_fits(&model, &next));
    let seeing = LaunchArgs {
        projector: projector(true),
        ..next
    };
    assert!(!warm_fits(&model, &seeing));
    reset_free_probe();
    let _ = std::fs::remove_dir_all(root);
}

/// [`pair_rig`] with an engine that also lists the projector flags, and the
/// 12B's projector (`mb` MiB, sparse) beside the model.
#[cfg(unix)]
fn vision_rig(label: &str, mb: u64) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let (root, binary, model) = pair_rig(label);
    std::fs::write(
        &binary,
        "#!/bin/sh\ncat <<'EOF'\n--spec-draft-n-max N   number of tokens to draft\n--spec-draft-ngl, -ngld, --gpu-layers-draft, --n-gpu-layers-draft N\n--spec-draft-model, -md, --model-draft FNAME\n--spec-type none,draft-simple,draft-eagle3,draft-mtp,draft-dflash\n-mm,   --mmproj FILE                    path to a multimodal projector file\n--mmproj-offload, --no-mmproj-offload   whether to enable GPU offloading for multimodal projector\nEOF\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let file = root.join("mmproj-Huihui-gemma-4-E4B-it-abliterated-BF16.gguf");
    std::fs::File::create(&file)
        .unwrap()
        .set_len(mb * 1024 * 1024)
        .unwrap();
    super::super::local_vision::trust_projector(&file);
    (root, binary, model, file)
}

#[cfg(unix)]
#[test]
fn a_vision_launch_counts_its_projector_and_drops_a_drafter_that_does_not_fit() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (root, binary, model, file) = vision_rig("vision-launch", 200);
    let free = |vram: u64, ram: u64| {
        set_free_probe(Arc::new(move || FreeNow {
            vram_free_mb: Some(vram),
            ram_free_mb: Some(ram),
        }));
    };
    let probe = |vram: u64| free(vram, 24_000);
    // 2,340 MB free plans for 1,872: the F16-reserved pair fits at the
    // shortest context with 512 MB to spare, and the pair with a 230 MB projector doesn't, so the
    // vision launch keeps its projector and starts without the drafter.
    set_profile(card(2_340, 24_000), root.join("local"));
    probe(2_340);
    keep_pair(&binary, &model);
    let (alone, _, _) = launch_for(&binary, &model)
        .unwrap()
        .expect("the pair plans");
    assert!(alone.draft.is_some() && alone.projector.is_none());
    let (seeing, _, _) = vision_launch_with(&binary, &model, None)
        .unwrap()
        .expect("the model plans with its projector");
    assert_eq!(
        (seeing.ctx, seeing.draft, seeing.projector.map(|v| v.mb)),
        (8_192, None, Some(230))
    );
    assert_eq!(vision_fit(&binary, &model, None), Ok(()));
    // Too little memory for even the model and its projector: the launch
    // is refused, and the check a picture turn makes before it stops
    // anything says where it was sized, for its own hold.
    free(400, 200);
    assert_eq!(
        vision_launch_with(&binary, &model, None),
        Err(PROJECTOR_NO_ROOM.to_string())
    );
    assert_eq!(
        vision_fit(&binary, &model, None),
        Err(VisionRefusal::Room(PairRefusal {
            pool: Pool::Vram,
            free_mb: Some(400),
            state: GovState::Normal,
            on_gpu: true,
        }))
    );
    probe(4_000);
    assert_eq!(vision_fit(&binary, &model, None), Ok(()));
    let (seeing, _, _) = vision_launch_with(&binary, &model, None)
        .unwrap()
        .expect("planned");
    assert_eq!(
        seeing.projector.as_deref(),
        Some(&ProjectorArgs {
            file: file.clone(),
            mb: 230,
            off_gpu_flag: true,
        })
    );
    assert!(seeing.draft.is_some(), "the drafter stays with its model");
    // An engine that refused this projector with this model is not asked again.
    super::super::local_vision::note_refused(&binary, &model);
    assert_eq!(
        vision_launch_with(&binary, &model, None),
        Err("this local engine couldn't load this model's vision projector".to_string())
    );
    assert_eq!(vision_view(&binary, &[]), Vec::<&str>::new());
    assert_eq!(
        vision_fit(&binary, &model, None),
        Err(VisionRefusal::Projector(ProjectorRefusal::EngineRefused))
    );
    std::fs::remove_file(
        root.join("local")
            .join(super::super::local_vision::REFUSED_FILE),
    )
    .unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(
        vision_launch_with(&binary, &model, None),
        Err("this model's vision projector (mmproj-Huihui-gemma-4-E4B-it-abliterated-BF16.gguf) isn't on disk; download it to read pictures".to_string())
    );
    reset_free_probe();
    forget_profile();
    forget_draft_status();
    let _ = std::fs::remove_dir_all(root);
}

fn gpu_16gb_profile() -> LocalProfile {
    machine(
        vec![gpu(
            GpuVendor::Nvidia,
            "NVIDIA GeForce RTX 4060 Ti 16GB",
            16_384,
            Some(16_384),
        )],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    )
}

fn coding_36l(file_mb: u64) -> GgufMeta {
    GgufMeta {
        arch: "qwen3moe".into(),
        block_count: 36,
        context_length: 131_072,
        embedding_length: 2_048,
        head_count: 16,
        head_count_kv: 4,
        key_length: 128,
        value_length: 128,
        expert_count: 128,
        expert_bytes: 0,
        file_mb,
        tokenizer: None,
        nextn_layers: 0,
        sliding_window: 0,
        swa_pattern: vec![],
        kv_heads: vec![],
        key_length_swa: 0,
        value_length_swa: 0,
        full_attention_interval: 0,
        ..GgufMeta::default()
    }
}

#[test]
fn coding_model_on_16gb_normal_reaches_64k_with_q4_kv_and_flash_attn() {
    let p = gpu_16gb_profile();
    let m = coding_36l(10_500);
    let o = Overrides::default();

    let non_coding = autoconfig(&p, &m, Backend::Cuda, GovState::Normal, &o, None);
    assert_eq!(
        (non_coding.ngl, non_coding.ctx, non_coding.kv),
        (37, 32_768, KvType::Q8)
    );

    let coding = autoconfig_coding(&p, &m, Backend::Cuda, GovState::Normal, &o, None);
    assert_eq!(coding.ngl, 37);
    assert_eq!(coding.ctx, 65_536);
    assert_eq!(coding.kv, KvType::Q4);
    assert!(coding.flash_attn);

    let (gpu_budget, _) = budgets(&p, Backend::Cuda, GovState::Normal);
    let seqs = coding.run.seqs();
    assert!(need_mb(&m, coding.ctx, coding.kv, seqs) <= gpu_budget);

    let flags = coding.to_args();
    for pair in [
        ["-c", "65536"],
        ["--cache-type-k", "q4_0"],
        ["--cache-type-v", "q4_0"],
        ["--flash-attn", "on"],
    ] {
        assert!(
            flags.windows(2).any(|w| w == pair),
            "missing {:?} in {flags:?}",
            pair
        );
    }
}

#[test]
fn coding_model_on_16gb_keeps_q8_when_64k_fits_in_q8() {
    let p = gpu_16gb_profile();
    let m = coding_36l(9_500);
    let a = autoconfig_coding(
        &p,
        &m,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!((a.ngl, a.ctx, a.kv), (37, 65_536, KvType::Q8));
}

#[test]
fn coding_model_drops_to_single_slot_to_fit_64k_on_16gb() {
    let p = gpu_16gb_profile();
    let m = GgufMeta {
        file_mb: 10_750,
        ..swa_12b()
    };
    let a = autoconfig_coding(
        &p,
        &m,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!((a.ngl, a.ctx, a.kv), (49, 65_536, KvType::Q4));
    assert_eq!(a.run.seqs(), 1);
}

#[test]
fn coding_model_respects_throttle_and_manual_overrides() {
    let p = gpu_16gb_profile();
    let m = coding_36l(9_500);

    let throttled = autoconfig_coding(
        &p,
        &m,
        Backend::Cuda,
        GovState::Throttle,
        &Overrides::default(),
        None,
    );
    assert_eq!(throttled.ctx, 8_192);

    let manual = Overrides {
        ctx: Some(16_384),
        kv: Some(KvType::Q8),
        ..Overrides::default()
    };
    let pinned = autoconfig_coding(&p, &m, Backend::Cuda, GovState::Normal, &manual, None);
    assert_eq!((pinned.ctx, pinned.kv), (16_384, KvType::Q8));
}

#[test]
fn is_coding_model_matches_catalog_coding_models() {
    assert!(is_coding_model(Path::new(
        "Nemotron-Labs-Cascade-3-30B-A3B-Q4_K_M.gguf"
    )));
    assert!(is_coding_model(Path::new(
        "Devstral-Small-2-24B-Instruct-2512-Q4_K_M.gguf"
    )));
    // Cut coding / non-coding filenames stay unrecognized.
    assert!(!is_coding_model(Path::new(
        "gpt-oss-20b-heretic-ara-v3.MXFP4_MOE.gguf"
    )));
    assert!(!is_coding_model(Path::new(
        "Qwen2.5-Coder-7B-Instruct-heretic.Q4_K_M.gguf"
    )));
    assert!(!is_coding_model(Path::new(
        "Qwen3.5-9B-Ultra-Uncensored-Heretic-Q4_K_M.gguf"
    )));
}

#[test]
fn apply_tuned_preserves_n_cpu_moe_when_ngl_is_at_least_tuned() {
    let mut args = autoconfig(
        &rtx_4070_laptop(),
        &dense_12b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    args.n_cpu_moe = None;
    let tuned = Tuned {
        ngl: args.ngl,
        n_cpu_moe: Some(12),
        ctx: args.ctx,
        kv: args.kv,
        cpu_only: false,
        clean: 0,
        batch: None,
    };
    let out = apply_tuned(args.clone(), &tuned);
    assert_eq!(out.n_cpu_moe, Some(12));

    let fewer_layers = Tuned {
        ngl: args.ngl + 4,
        ..tuned
    };
    assert_eq!(apply_tuned(args, &fewer_layers).n_cpu_moe, None);
}

#[test]
fn s4_ac1_fit_on_for_big_catalog_and_fallback_drops_fit_to_explicit_offload() {
    let p = gpu_16gb_profile();
    let m = coding_36l(24_000);
    let mut big = *nyx_core::local_setup::local_models()
        .iter()
        .find(|row| row.is_chat())
        .unwrap();
    big.kind = nyx_core::local_setup::ModelKind::Big;
    big.fit = true;
    big.file = "qwen3moe";
    let mut args = autoconfig_beside(
        &p,
        &m,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        Beside {
            catalog: Some(&big),
            ..Default::default()
        },
    );
    assert!(args.fit);
    assert_eq!(args.placement, Placement::Split);
    assert_eq!(args.ngl, 37);
    assert_eq!(args.n_cpu_moe, None);
    assert!(args.fallback_offload.is_some());

    let flags = args.to_args();
    assert!(flags.windows(2).any(|w| w == ["--fit", "on"]));
    assert!(!flags.iter().any(|f| f == "-ngl" || f == "--n-cpu-moe"));

    // Whole-on-GPU checks must treat fit+Split as split, not whole-on-GPU.
    assert!(!args.whole_on_gpu());
    args.experts_mb = Some(19_200);
    // Uses fallback_offload's (fb_ngl=37, fb_moe=23) share: 19,200 * 23 / 37 = 11,935 MiB.
    assert_eq!(
        crate::route::local_resident::ram_share(m.file_mb, Some(&args), false, false),
        11_935
    );
    assert_eq!(
        crate::route::local_live::place_of(Some(&args), false),
        crate::route::local_live::Place::Split {
            on_gpu: 37,
            all: 37,
        }
    );

    let fb = fallback_from_fit(&args);
    assert!(!fb.fit);
    assert_eq!(fb.placement, Placement::Split);
    let fb_flags = fb.to_args();
    assert!(fb_flags.windows(2).any(|w| w == ["--fit", "off"]));
    assert!(fb_flags.windows(2).any(|w| w == ["-ngl", "37"]));
    assert!(fb_flags.iter().any(|f| f == "--n-cpu-moe"));
}

#[test]
fn s4_ac2_measured_expert_bytes_beat_80pct_heuristic_for_large_moe() {
    // 48 layers, 1,200 MiB/layer experts (57,600 MiB) + 3,000 MiB dense = 60,600 MiB.
    // On a 15,360 MiB GPU (Normal 80% = 12,288 MiB), the old 80% heuristic saw
    // 12,120 MiB dense and failed the dense check; measured expert_bytes sees
    // 3,000 MiB dense and gives explicit --n-cpu-moe offload.
    let p = machine(
        vec![gpu(
            GpuVendor::Nvidia,
            "NVIDIA GeForce RTX 4080",
            15_360,
            Some(15_360),
        )],
        98_304,
        Some(80_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    let m = GgufMeta {
        arch: "qwen3moe".into(),
        block_count: 48,
        context_length: 131_072,
        embedding_length: 4_096,
        head_count: 32,
        head_count_kv: 4,
        key_length: 128,
        value_length: 128,
        expert_count: 128,
        expert_bytes: 57_600 * 1_024 * 1_024,
        file_mb: 60_600,
        tokenizer: None,
        nextn_layers: 0,
        sliding_window: 0,
        swa_pattern: vec![],
        kv_heads: vec![],
        key_length_swa: 0,
        value_length_swa: 0,
        full_attention_interval: 0,
        ..GgufMeta::default()
    };
    let a = autoconfig(
        &p,
        &m,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert!(a.fit);
    assert_eq!(a.experts_mb, Some(57_600));
    // Budget 12,288 MiB - (KV 816 MiB @ 16K Q8, 2 slots + overhead 640 MiB) = 10,832 MiB room.
    // 10,832 - 3,000 dense = 7,832 MiB / 1,200 MiB/layer = 6 layers on GPU -> 42 in RAM.
    assert_eq!(a.fallback_offload, Some((49, Some(42))));
    let fb = fallback_from_fit(&a);
    assert_eq!((fb.ngl, fb.n_cpu_moe), (49, Some(42)));
}

#[test]
fn s4_ac3_disk_shard_emits_lazy_mmap_ple_and_never_mlock() {
    let mut a = whole_gpu_12b();
    a.load = LoadMode::Locked;
    let ple = nyx_core::test_support::shell::tmp_path("big-ple", "big-ple.gguf");
    a.ple = Some(ple.clone());
    let flags = a.to_args();
    assert_eq!(
        flags,
        vec![
            "-ngl",
            "49",
            "-c",
            "16384",
            "--threads",
            "8",
            "--cache-type-k",
            "q8_0",
            "--cache-type-v",
            "q8_0",
            "--flash-attn",
            "on",
            "--threads-batch",
            "16",
            "--load-mode",
            "mmap",
            "--lazy-mode",
            "on",
            "--ple",
            ple.display().to_string().as_str(),
            "--cache-prompt",
        ]
    );
    assert!(!flags.iter().any(|f| f == "mmap+mlock"));
}

#[cfg(unix)]
#[test]
fn s4_ac5_planned_as_pins_vulkan_dgpu_only_when_igpu_also_present() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gh-ac5-vk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("local")).unwrap();
    let bin = dir.join("llama-server");
    let model = dir.join("model.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    std::fs::write(dir.join("libggml-vulkan.so"), b"").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(
            &bin,
            "#!/bin/sh\nif [ \"$1\" = \"--list-devices\" ]; then\n  printf 'Available devices:\\n  Vulkan0: AMD Radeon(TM) Graphics (512 MiB, 512 MiB free)\\n  Vulkan1: AMD Radeon RX 9070 XT (16384 MiB, 16000 MiB free)\\n'\nelse\n  printf '%s\\n' --fit --device --flash-attn --load-mode --parallel --kv-unified --cache-prompt\nfi\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let both = machine(
        vec![
            Gpu {
                integrated: true,
                ..gpu(GpuVendor::Amd, "AMD Radeon(TM) Graphics", 512, Some(512))
            },
            gpu(
                GpuVendor::Amd,
                "AMD Radeon RX 9070 XT",
                16_384,
                Some(16_000),
            ),
        ],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    set_profile(both, dir.join("local"));
    let pinned = planned_as(&bin, &model, None, false, None).expect("plans");
    assert_eq!(pinned.args.backend, Backend::Vulkan);
    assert_eq!(pinned.args.device.as_deref(), Some("Vulkan1"));
    assert!(pinned
        .args
        .to_args()
        .windows(2)
        .any(|w| w == ["--device", "Vulkan1"]));

    let dgpu_only = machine(
        vec![gpu(
            GpuVendor::Amd,
            "AMD Radeon RX 9070 XT",
            16_384,
            Some(16_000),
        )],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    set_profile(dgpu_only, dir.join("local"));
    let unpinned = planned_as(&bin, &model, None, false, None).expect("plans");
    assert_eq!(unpinned.args.backend, Backend::Vulkan);
    assert_eq!(unpinned.args.device, None);
    assert!(!unpinned.args.to_args().iter().any(|f| f == "--device"));

    forget_profile();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_failed_backend_is_skipped_on_the_next_launch_until_it_expires() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gh-backend-skip-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("local")).unwrap();
    let bin = dir.join("llama-server");
    std::fs::write(&bin, b"").unwrap();
    std::fs::write(dir.join("libggml-vulkan.so"), b"").unwrap();
    std::fs::write(dir.join("libggml-cuda.so"), b"").unwrap();
    let p = rtx_4070_laptop();
    set_profile(p.clone(), dir.join("local"));

    assert_eq!(backend_for(&p, &bin), Backend::Cuda);
    note_backend_failed(&p, Backend::Cuda, "the CUDA GPU backend failed");
    assert_eq!(backend_for(&p, &bin), Backend::Vulkan);
    note_backend_failed(
        &p,
        Backend::Vulkan,
        "Vulkan measured 3.0 tok/s, under half the CPU's 20",
    );
    assert_eq!(backend_for(&p, &bin), Backend::Cpu);

    let verdicts = super::super::local_backend::load(&dir.join("local"));
    assert_eq!(verdicts.len(), 2);
    let mut newer_driver = p.clone();
    newer_driver.gpus[0].driver = "581.10".into();
    assert_eq!(backend_for(&newer_driver, &bin), Backend::Cuda);

    note_backend_failed(&p, Backend::Cpu, "never stored");
    assert_eq!(
        super::super::local_backend::load(&dir.join("local")).len(),
        2
    );

    forget_profile();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_whole_gpu_run_far_slower_than_the_cpu_marks_its_backend_failed() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gh-backend-slow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("local")).unwrap();
    set_profile(rtx_4070_laptop(), dir.join("local"));
    let m = local_setup::local_models()
        .iter()
        .find(|m| !m.file.is_empty() && m.tok_s.cpu >= 4)
        .expect("a catalog model with a CPU estimate");
    let model = std::path::PathBuf::from(m.file);
    let mut l = autoconfig(
        &rtx_4070_laptop(),
        &dense_4b(),
        Backend::Vulkan,
        GovState::default(),
        &Overrides::default(),
        None,
    );
    l.placement = Placement::Gpu;
    note_started(&l);

    let fast = f64::from(m.tok_s.cpu);
    assert_eq!(note_slow_gpu(&model, fast), None);
    let slow = fast / 2.0 - 0.1;
    assert!(note_slow_gpu(&model, slow).is_some_and(|w| w.starts_with("Vulkan measured")));
    assert_eq!(
        super::super::local_backend::load(&dir.join("local")).len(),
        1
    );

    l.placement = Placement::Split;
    note_started(&l);
    assert_eq!(note_slow_gpu(&model, 0.1), None);

    forget_profile();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_model_bigger_than_the_computers_whole_memory_is_too_big() {
    let small = machine(
        vec![],
        8_192,
        Some(6_000),
        CpuInfo::new(8, 4, 0, CpuSimd::Avx2),
    );
    let huge = GgufMeta {
        file_mb: 40_000,
        ..dense_12b()
    };
    // 40,000 MB file + 4,096-token q4 KV + 512 + 32 MB of buffers.
    let (need, have) = too_big_for_machine(&small, &huge, false).expect("too big");
    assert_eq!(have, 8_192);
    assert_eq!(need, 40_000 + kv_mb_for(&huge, 4_096, KvType::Q4, 1) + 544);
    assert_eq!(
        no_fit_message((need, have)),
        format!(
            "this model is too big for this computer: it needs about {} GB and this computer has 8 GB of memory; pick a smaller model",
            (need + 512) / 1_024
        )
    );
    assert_eq!(
        no_fit_message((8_193, 8_191)),
        "this model is too big for this computer: it needs about 9 GB and this computer has 8 GB of memory; pick a smaller model"
    );
    assert_eq!(
        no_fit_message((9_200, 7_950)),
        "this model is too big for this computer: it needs about 9 GB and this computer has 8 GB of memory; pick a smaller model"
    );
}

#[test]
fn the_gpu_and_the_ram_add_up_but_a_unified_pool_counts_once() {
    let model = GgufMeta {
        file_mb: 30_000,
        ..dense_12b()
    };
    // A discrete card adds its VRAM to the RAM; an APU's shared pool is
    // counted once, so halving it leaves too little.
    assert_eq!(too_big_for_machine(&rtx_4070_laptop(), &model, false), None);
    let mut apu = machine(
        vec![Gpu {
            unified: true,
            ..gpu(GpuVendor::Amd, "AMD Radeon 890M", 32_768, None)
        }],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    assert_eq!(too_big_for_machine(&apu, &model, false), None);
    apu.ram_mb = 16_384;
    apu.gpus[0].vram_mb = 16_384;
    let (_, have) = too_big_for_machine(&apu, &model, false).expect("too big");
    assert_eq!(have, 16_384);
}

#[test]
fn oversized_moe_and_ple_models_are_rejected_on_small_ram_while_fitting_bigger_machines() {
    let small = machine(
        vec![],
        8_192,
        Some(6_000),
        CpuInfo::new(8, 4, 0, CpuSimd::Avx2),
    );
    let mid = machine(
        vec![],
        24_576,
        Some(20_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    let huge_ple = GgufMeta {
        file_mb: 40_000,
        ..dense_12b()
    };
    assert!(
        too_big_for_machine(&small, &huge_ple, true).is_some(),
        "40 GB PLE model still needs ~20 GB of resident weights and cannot fit in 8 GB"
    );
    assert_eq!(too_big_for_machine(&mid, &huge_ple, true), None);

    let moe = GgufMeta {
        file_mb: 40_000,
        expert_count: 128,
        expert_bytes: 30_000 << 20,
        ..dense_12b()
    };
    assert!(
        too_big_for_machine(&small, &moe, false).is_some(),
        "40 GB MoE with 10 GB dense trunk + active experts + KV exceeds 8 GB"
    );
    assert_eq!(too_big_for_machine(&mid, &moe, false), None);
}

#[test]
fn a_launch_that_cannot_fit_is_refused_instead_of_started_at_4096_q4() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("grokhub-too-big-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let binary = root.join("bin").join("llama-server");
    std::fs::write(&binary, b"").unwrap();
    let model = root.join("tiny.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    let tiny = machine(vec![], 256, Some(200), CpuInfo::new(4, 4, 0, CpuSimd::Avx2));
    set_profile(tiny, root.join("local"));
    let err = launch_for(&binary, &model).expect_err("refused");
    assert!(
        err.starts_with("this model is too big for this computer: it needs about "),
        "{err}"
    );
    assert!(
        err.ends_with("and this computer has 0 GB of memory; pick a smaller model"),
        "{err}"
    );
    forget_profile();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_cpu_retry_after_a_gpu_crash_takes_the_cpu_plans_threads_not_the_gpus() {
    let p = rtx_4070_laptop();
    let gpu = autoconfig(
        &p,
        &dense_12b(),
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(
        (gpu.threads, gpu.cpu_threads),
        (4, 6),
        "8 cores feed the GPU with 4 and run the CPU with 6"
    );
    let retry = on_cpu(&gpu);
    assert_eq!((retry.cpu_only, retry.threads), (true, 6));
    let planned_cpu = autoconfig(
        &p,
        &dense_12b(),
        Backend::Cpu,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(planned_cpu.threads, retry.threads);
    let gaming = gaming_launch(&gpu);
    assert_eq!(
        gaming.threads, 3,
        "half of the CPU plan's 6, not of the GPU's 4"
    );
    let set = Overrides {
        threads: Some(5),
        ..Overrides::default()
    };
    let pinned = autoconfig(
        &p,
        &dense_12b(),
        Backend::Cuda,
        GovState::Normal,
        &set,
        None,
    );
    assert_eq!(on_cpu(&pinned).threads, 5, "a threads setting still wins");
}

#[test]
fn gaming_launch_under_throttle_does_not_halve_cpu_threads_twice() {
    let desktop_16p = machine(
        vec![gpu(GpuVendor::Nvidia, "RTX 4080", 16_384, Some(15_000))],
        65_536,
        Some(56_000),
        CpuInfo::new(32, 16, 0, CpuSimd::Avx2),
    );
    let throttled = autoconfig(
        &desktop_16p,
        &dense_12b(),
        Backend::Cuda,
        GovState::Throttle,
        &Overrides::default(),
        None,
    );
    assert_eq!(
        throttled.cpu_threads, 6,
        "16 P-cores reserve 4 -> 12 normal -> 6 under GovState::Throttle"
    );
    let gaming = gaming_launch_in(&throttled, GovState::Throttle, None);
    assert_eq!(
        (gaming.cpu_only, gaming.threads),
        (true, 6),
        "gaming_launch_in must not halve 6 down to 3 a second time"
    );
    let pinned = gaming_launch_in(&throttled, GovState::Throttle, Some(10));
    assert_eq!(pinned.threads, 10);
}

#[test]
fn split_gguf_metadata_only_first_shard_sizes_total_bytes_and_disables_mlock() {
    let dir = std::env::temp_dir().join(format!("grokhub-split-ac-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let s1 = dir.join("Qwen4-35B-A3B-Q8_0-00001-of-00002.gguf");
    let s2 = dir.join("Qwen4-35B-A3B-Q8_0-00002-of-00002.gguf");
    std::fs::write(&s1, tiny_gguf()).unwrap();
    std::fs::File::create(&s2)
        .unwrap()
        .set_len(20_000 * 1_024 * 1_024)
        .unwrap();

    let meta = gguf::read_meta(&s1).unwrap();
    assert_eq!(meta.file_mb, 20_000);
    let p = machine(
        vec![gpu(GpuVendor::Nvidia, "RTX 4090", 24_576, Some(22_000))],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    let args = autoconfig(
        &p,
        &meta,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_ne!(
        args.load,
        LoadMode::Locked,
        "24 GB free RAM < 2 * 20 GB split GGUF must never enable mlock"
    );
    let key_a = tune_key(&s1, gguf::model_bytes(&s1), &p, Backend::Cuda);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&s2)
        .unwrap()
        .set_len(21_000 * 1_024 * 1_024)
        .unwrap();
    let key_b = tune_key(&s1, gguf::model_bytes(&s1), &p, Backend::Cuda);
    assert_ne!(
        key_a, key_b,
        "changing shard 2 size must invalidate tune_key"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hybrid_attention_picks_longer_ctx_or_fewer_cpu_experts_on_16gb_gpu() {
    let p = amd_16gb_desktop();
    let full = GgufMeta {
        arch: "qwen35moe".into(),
        block_count: 40,
        context_length: 262_144,
        embedding_length: 2_048,
        head_count: 16,
        head_count_kv: 2,
        key_length: 256,
        value_length: 256,
        expert_count: 128,
        expert_bytes: 10_000 * 1_024 * 1_024,
        file_mb: 12_633,
        full_attention_interval: 0,
        ..dense_12b()
    };
    let hybrid = GgufMeta {
        full_attention_interval: 4,
        ..full.clone()
    };
    assert_eq!(kv_mb(&hybrid, 32_768, KvType::Q8), 340);
    assert_eq!(kv_mb(&hybrid, 32_768, KvType::Q4), 180);
    assert_eq!(kv_mb(&full, 32_768, KvType::Q8), 1_360);

    let hybrid_plan = autoconfig(
        &p,
        &hybrid,
        Backend::Vulkan,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    let full_plan = autoconfig(
        &p,
        &full,
        Backend::Vulkan,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    let hybrid_cpu = hybrid_plan.n_cpu_moe.unwrap_or(0);
    let full_cpu = full_plan.n_cpu_moe.unwrap_or(0);
    assert!(
        hybrid_plan.ctx > full_plan.ctx || hybrid_cpu < full_cpu,
        "expected hybrid plan ({:?}, ctx={}, cpu_moe={}) to improve over full-attn ({:?}, ctx={}, cpu_moe={})",
        hybrid_plan.kv,
        hybrid_plan.ctx,
        hybrid_cpu,
        full_plan.kv,
        full_plan.ctx,
        full_cpu
    );
}

#[test]
fn autoconfig_floors_context_to_prompt_floor_when_gguf_metadata_omits_or_exceeds_it() {
    let ample = machine(
        vec![gpu(
            GpuVendor::Nvidia,
            "NVIDIA GeForce RTX 4090",
            24_576,
            Some(23_500),
        )],
        65_536,
        Some(48_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    let missing_ctx = GgufMeta {
        context_length: 0,
        ..dense_12b()
    };
    let plan_missing = autoconfig(
        &ample,
        &missing_ctx,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert!(
        plan_missing.ctx >= PROMPT_FLOOR_CTX,
        "missing GGUF context_length should floor to at least {PROMPT_FLOOR_CTX}, got {}",
        plan_missing.ctx
    );

    let big_ctx = GgufMeta {
        context_length: 32_768,
        ..dense_12b()
    };
    let plan_big = autoconfig(
        &ample,
        &big_ctx,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert!(
        plan_big.ctx >= PROMPT_FLOOR_CTX && plan_big.ctx <= 32_768,
        "32K GGUF on ample VRAM should pick at least {PROMPT_FLOOR_CTX}, got {}",
        plan_big.ctx
    );
}

#[test]
fn to_args_emits_independent_k_and_v_cache_types_for_q8k_q4v() {
    let a = LaunchArgs {
        kv: KvType::Q8kQ4v,
        flash_attn: true,
        ..autoconfig(
            &rtx_4070_laptop(),
            &dense_12b(),
            Backend::Cuda,
            GovState::Normal,
            &Overrides::default(),
            None,
        )
    };
    let flags = a.to_args();
    for pair in [
        ["--cache-type-k", "q8_0"],
        ["--cache-type-v", "q4_0"],
        ["--flash-attn", "on"],
    ] {
        assert!(
            flags.windows(2).any(|w| w == pair),
            "missing {:?} in {flags:?}",
            pair
        );
    }
    assert_eq!(KvType::Q8kQ4v.label(), "q8 keys, q4 values");
}

#[test]
fn pick_ctx_prefers_q8k_q4v_over_q4_when_hybrid_reaches_the_floor() {
    // On the 12 GB laptop card, full q8 cannot hold the 8K floor for the
    // dense 12B while q8K+q4V and q4/q4 both can; the planner must keep
    // hybrid instead of falling to full q4 for a longer context.
    let p = rtx_4070_laptop();
    let m = dense_12b();
    let a = autoconfig(
        &p,
        &m,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    let (gpu_budget, _) = budgets(&p, Backend::Cuda, GovState::Normal);
    let floor = Q8_FLOOR_CTX.min(m.context_length.max(4_096));
    let slots = |ctx: u32| crate::route::local_flags::slot_count(GovState::Normal, ctx, false);
    let q8_at_floor = need_mb(&m, floor, KvType::Q8, slots(floor)) <= gpu_budget;
    let hybrid_at_floor = need_mb(&m, floor, KvType::Q8kQ4v, slots(floor)) <= gpu_budget;
    let q4_at_floor = need_mb(&m, floor, KvType::Q4, slots(floor)) <= gpu_budget;
    assert!(
        !q8_at_floor && hybrid_at_floor && q4_at_floor,
        "fixture: q8={q8_at_floor} hybrid={hybrid_at_floor} q4={q4_at_floor} budget={gpu_budget}"
    );
    assert_eq!((a.ctx, a.kv), (floor, KvType::Q8kQ4v));
    assert!(a.flash_attn);
}

#[test]
fn oom_ladder_steps_through_q8k_q4v_before_full_q4() {
    let base = LaunchArgs {
        ngl: 0,
        ctx: 32_768,
        kv: KvType::Q8,
        ..autoconfig(
            &rtx_4070_laptop(),
            &dense_12b(),
            Backend::Cuda,
            GovState::Normal,
            &Overrides::default(),
            None,
        )
    };
    let Retry::Again(step1) = after_oom(&base, 1, &OomReport::default()) else {
        panic!("expected rung step from q8");
    };
    assert_eq!((step1.ctx, step1.kv), (16_384, KvType::Q8kQ4v));

    let Retry::Again(step2) = after_oom(&step1, 2, &OomReport::default()) else {
        panic!("expected rung step from q8k_q4v");
    };
    assert_eq!((step2.ctx, step2.kv), (8_192, KvType::Q4));

    let big = LaunchArgs {
        ctx: 65_536,
        kv: KvType::Q8,
        ngl: 49,
        ..base.clone()
    };
    let Retry::Again(cut) = after_oom(&big, 1, &OomReport::default()) else {
        panic!("expected large-ctx OOM shrink");
    };
    assert_eq!((cut.ctx, cut.kv), (32_768, KvType::Q8kQ4v));
}

#[test]
fn windows_dedicated_budget_limits_explicit_fit_for_dense_and_moe() {
    use crate::device::windows_vram::{constrain, room_mb, AdapterRoom};
    let mib = 1024 * 1024;
    // The driver reports essentially the full 16 GiB despite other apps
    // consuming ~2 GiB. The OS process budget is only 13.4 GiB.
    let mut p = amd_16gb_desktop();
    p.os = "windows";
    p.gpus[0].vram_mb = 16_384;
    p.gpus[0].free_vram_mb = Some(16_140);
    let row = |used: u64| AdapterRoom {
        vendor: GpuVendor::Amd,
        total_mb: 16_384,
        room_mb: room_mb(16_384 * mib, 13_400 * mib, 0, Some(used * mib)),
    };
    let idle = constrain(p.clone(), &[row(2100)]);
    assert_eq!(idle.gpus[0].free_vram_mb, Some(13_400));
    let busy = constrain(p.clone(), &[row(7000)]);
    let mut low = p.clone();
    low.gpus[0].free_vram_mb = Some(4000);
    assert_eq!(
        constrain(low, &[row(2100)]).gpus[0].free_vram_mb,
        Some(4000)
    );
    let mut unknown = p.clone();
    unknown.gpus[0].free_vram_mb = None;
    assert_eq!(constrain(unknown, &[]).gpus[0].free_vram_mb, Some(0));
    assert_eq!(busy.gpus[0].free_vram_mb, Some(9384));
    assert_eq!(room_mb(16_384 * mib, 13_400 * mib, 200 * mib, None), 13_200);
    assert_eq!(
        room_mb(16_384 * mib, 100 * mib, 200 * mib, Some(20_000 * mib)),
        0
    );
    let mut big = *nyx_core::local_setup::local_models()
        .iter()
        .find(|r| r.is_chat())
        .unwrap();
    big.fit = true;
    let plan = |p: &LocalProfile, meta: &GgufMeta| {
        autoconfig_beside(
            p,
            meta,
            Backend::Rocm,
            GovState::Normal,
            &Overrides {
                ctx: Some(4096),
                ..Default::default()
            },
            Beside {
                catalog: Some(&big),
                ..Default::default()
            },
        )
    };
    let dense = GgufMeta {
        file_mb: 13_350,
        ..dense_12b()
    };
    let moe = coding_36l(24_000);
    let a = plan(&idle, &dense);
    let b = plan(&busy, &dense);
    assert!(!a.fit && !b.fit);
    assert!(a.ngl < a.all_layers && b.ngl < a.ngl);
    assert!(launch_need_mb(&dense, &a).0 <= budgets(&idle, Backend::Rocm, GovState::Normal).0);
    assert!(launch_need_mb(&dense, &b).0 <= budgets(&busy, Backend::Rocm, GovState::Normal).0);
    assert!(a
        .to_args()
        .windows(2)
        .any(|w| w == ["-ngl", &a.ngl.to_string()]));
    let a = plan(&idle, &moe);
    let b = plan(&busy, &moe);
    assert!(!a.fit && !b.fit);
    assert!(b.ngl < a.ngl || b.n_cpu_moe.unwrap_or(0) > a.n_cpu_moe.unwrap_or(0));
    assert!(launch_need_mb(&moe, &a).0 <= budgets(&idle, Backend::Rocm, GovState::Normal).0);
    assert!(launch_need_mb(&moe, &b).0 <= budgets(&busy, Backend::Rocm, GovState::Normal).0);
    let mut linux = idle;
    linux.os = "linux";
    assert!(plan(&linux, &moe).fit, "non-Windows fit path is unchanged");
}

#[test]
fn windows_dedicated_budget_does_not_borrow_from_another_adapter() {
    use crate::device::windows_vram::{constrain, AdapterRoom};
    let mut p = amd_16gb_desktop();
    p.os = "windows";
    p.gpus[0].vram_mb = 16_384;
    p.gpus[0].free_vram_mb = Some(14_000);
    p.gpus
        .push(gpu(GpuVendor::Amd, "Second AMD GPU", 16_384, None));
    let rows = [
        AdapterRoom {
            vendor: GpuVendor::Amd,
            total_mb: 16_384,
            room_mb: 12_000,
        },
        AdapterRoom {
            vendor: GpuVendor::Amd,
            total_mb: 16_384,
            room_mb: 0,
        },
        AdapterRoom {
            vendor: GpuVendor::Intel,
            total_mb: 16_384,
            room_mb: 16_384,
        },
    ];
    let constrained = constrain(p, &rows);
    assert!(constrained.gpus.iter().all(|g| g.free_vram_mb == Some(0)));
    let a = autoconfig(
        &constrained,
        &dense_12b(),
        Backend::Rocm,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    assert_eq!(a.ngl, 0);
    assert!(!a.fit);
}

#[test]
#[cfg(unix)]
fn windows_dedicated_budget_disables_engine_fit_at_launch() {
    use std::os::unix::fs::PermissionsExt;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    reset_free_probe();
    let root = crate::harness::test_dir("nyx-dedicated-fit");
    let binary = root.join("llama-server");
    std::fs::write(&binary, "#!/bin/sh\nprintf '%s\\n' --fit --parallel\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("libggml-cuda.so"), b"").unwrap();
    let model = root.join("tiny.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    let mut p = rtx_4070_laptop();
    p.os = "windows";
    p.gpus[0].free_vram_mb = Some(9000);
    set_profile(p, root.join("local"));
    set_state(GovState::Normal);
    let (args, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    let argv = args.to_args();
    assert!(argv.windows(2).any(|w| w == ["--fit", "off"]));
    assert!(argv.iter().any(|w| w == "-ngl"));
    assert!(!argv.windows(2).any(|w| w == ["--fit", "on"]));
    // Older engines that do not advertise fit must not receive it.
    std::fs::write(&binary, "#!/bin/sh\nprintf '%s\\n' --parallel\n").unwrap();
    let (args, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert!(!args.to_args().iter().any(|w| w == "--fit"));
    forget_profile();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn windows_cards_without_a_free_reading_split_by_their_vram() {
    let split = |free: [Option<u64>; 2]| {
        let mut p = mixed_cards();
        p.os = "windows";
        for (g, free) in p.gpus.iter_mut().zip(free) {
            g.free_vram_mb = free;
        }
        let a = autoconfig(
            &p,
            &dense_12b(),
            Backend::Cuda,
            GovState::Normal,
            // The user's own layer count sends a split even with no room.
            &Overrides {
                ngl: Some(49),
                ..Default::default()
            },
            None,
        );
        let args = a.to_args();
        let at = args.iter().position(|x| x == "--tensor-split");
        at.map(|i| args[i + 1].clone())
    };
    assert_eq!(split([None, None]).as_deref(), Some("24576,12288"));
    assert_eq!(split([Some(20_000), None]).as_deref(), Some("20000,12288"));
    assert_eq!(split([Some(0), Some(0)]).as_deref(), Some("24576,12288"));
    // A full card beside a free one still takes no layers.
    assert_eq!(split([Some(0), Some(12_000)]).as_deref(), Some("0,12000"));
}

#[test]
fn the_rocm_table_override_follows_the_profiles_os_not_the_hosts() {
    let plan = |os, backend, ple: Option<PathBuf>| {
        let p = LocalProfile {
            os,
            ..amd_16gb_desktop()
        };
        let beside = Beside {
            ple,
            ..Default::default()
        };
        let o = Overrides::default();
        let a = autoconfig_beside(&p, &dense_4b(), backend, GovState::Normal, &o, beside);
        let sent = a.to_args().iter().any(|x| x == "per_layer_token_embd=CPU");
        (a.rocm_table, sent)
    };
    let ple = || Some(PathBuf::from("ple.gguf"));
    assert_eq!(plan("windows", Backend::Rocm, ple()), (true, true));
    assert_eq!(plan("linux", Backend::Rocm, ple()), (false, false));
    assert_eq!(plan("windows", Backend::Vulkan, ple()), (false, false));
    assert_eq!(plan("windows", Backend::Rocm, None), (false, false));
}

#[test]
fn a_gpu_that_shares_ram_counts_its_layers_against_the_free_ram() {
    let load = |vendor, backend, (integrated, unified), free_ram_mb| {
        let p = machine(
            vec![Gpu {
                integrated,
                unified,
                ..gpu(vendor, "Shared-memory GPU", 16_384, None)
            }],
            65_536,
            Some(free_ram_mb),
            CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
        );
        // Half of a 12B's layers on the GPU, the rest on the CPU.
        let o = Overrides {
            ngl: Some(24),
            ctx: Some(4_096),
            ..Default::default()
        };
        let a = autoconfig(&p, &dense_12b(), backend, GovState::Normal, &o, None);
        assert_eq!((a.ngl, a.placement), (24, Placement::Split));
        a.load
    };
    let (unified, igpu, card) = ((false, true), (true, false), (false, false));
    for (vendor, backend) in [
        (GpuVendor::Amd, Backend::Vulkan),
        (GpuVendor::Amd, Backend::Rocm),
        (GpuVendor::Intel, Backend::Sycl),
    ] {
        for shared in [unified, igpu] {
            // The CPU's half fits 6 GB, both halves together don't.
            assert_eq!(load(vendor, backend, shared, 6_000), LoadMode::Mmap);
            assert_eq!(load(vendor, backend, shared, 20_000), LoadMode::Auto);
            assert_eq!(load(vendor, backend, shared, 50_000), LoadMode::Locked);
        }
        // A card with its own memory leaves that RAM alone.
        assert_eq!(load(vendor, backend, card, 6_000), LoadMode::Auto);
    }
}

#[cfg(unix)]
#[test]
fn a_vulkan_split_keeps_every_card_when_the_engine_has_another_gpu_backend() {
    use std::os::unix::fs::PermissionsExt;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    reset_free_probe();
    let root = crate::harness::test_dir("nyx-vulkan-split");
    let bin = root.join("llama-server");
    std::fs::write(
        &bin,
        "#!/bin/sh\nif [ \"$1\" = \"--list-devices\" ]; then\n  printf 'Available devices:\\n  Vulkan0: Test Radeon A (16384 MiB, 16000 MiB free)\\n  Vulkan1: Test Radeon B (8192 MiB, 8000 MiB free)\\n'\nelse\n  printf '%s\\n' --device --tensor-split --split-mode --parallel\nfi\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    // CUDA can't drive these cards, so the launch plans on Vulkan.
    std::fs::write(root.join("libggml-vulkan.so"), b"").unwrap();
    std::fs::write(root.join("libggml-cuda.so"), b"").unwrap();
    let model = root.join("tiny.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    let radeon = |name: &str, mb, free| gpu(GpuVendor::Amd, name, mb, Some(free));
    let plan = |gpus: Vec<Gpu>| {
        let cpu = CpuInfo::new(16, 8, 0, CpuSimd::Avx2);
        set_profile(machine(gpus, 32_768, Some(24_000), cpu), root.join("local"));
        set_state(GovState::Normal);
        let a = planned_as(&bin, &model, None, false, None)
            .expect("plans")
            .args;
        assert_eq!(a.backend, Backend::Vulkan);
        a
    };

    let two = plan(vec![
        radeon("Test Radeon A", 16_384, 16_000),
        radeon("Test Radeon B", 8_192, 8_000),
    ]);
    assert_eq!(two.tensor_split, Some(vec![16_000, 8_000]));
    assert_eq!(two.device, None);
    // What the engine starts with: both cards, in its own order.
    let mut argv = two.to_args();
    let options = ["--device", "--tensor-split", "--split-mode"]
        .map(String::from)
        .into();
    pin_launch(&bin, &mut argv, Some(&two), false, &options);
    let argv = argv.join(" ");
    assert!(argv.contains("--device Vulkan0,Vulkan1"), "{argv}");
    assert!(argv.contains("--tensor-split 16000,8000"), "{argv}");

    // One card is still pinned, so the engine leaves the other backend alone.
    let one = plan(vec![radeon("Test Radeon A", 16_384, 16_000)]);
    assert_eq!(one.tensor_split, None);
    assert_eq!(one.device.as_deref(), Some("Vulkan0"));

    forget_profile();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn only_the_expected_loaded_backend_and_exact_arm_supply_timing() {
    use crate::route::local_tune::{self as tune, Arm, Tag};
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = crate::harness::test_dir("actual-backend-tune");
    let model = dir.join("model.gguf");
    std::fs::write(&model, tiny_gguf()).unwrap();
    let p = amd_16gb_desktop();
    set_profile(p.clone(), dir.clone());
    let mut launch = autoconfig(
        &p,
        &dense_12b(),
        Backend::Rocm,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    let arm = Arm {
        slots: 1,
        draft: false,
        ubatch: 512,
    };
    let predicted = tune_key(&model, gguf::model_bytes(&model), &p, Backend::Rocm);
    launch.run.tune = Some(Box::new(Tag {
        key: tune::performance_key(&predicted, "Normal"),
        routed: false,
        arm,
        base: arm,
        cands: vec![arm],
    }));
    launch.run.slots.parallel = Some(1);
    assert_eq!(
        observed_tune_tag(&launch, Backend::Rocm, false)
            .unwrap()
            .arm,
        arm
    );
    assert_eq!(
        observed_tune_tag(&launch, Backend::Cpu, false).unwrap().key,
        format!(
            "workload-launch-v4|model.gguf:{}|cpu|CPU|{}|b512|Normal",
            gguf::model_bytes(&model),
            p.gpus[0].driver
        )
    );
    assert!(observed_tune_tag(&launch, Backend::Rocm, true).is_none());
    launch.run.ubatch = Some(256);
    assert!(observed_tune_tag(&launch, Backend::Rocm, false).is_none());
    forget_profile();
}

#[test]
fn a_dense_split_under_five_tok_s_is_logged_and_a_fast_or_full_gpu_run_is_not() {
    let model = std::path::Path::new("/home/user/models/gemma-4-31b-q4_k.gguf");
    assert_eq!(
        slow_split_reason(true, model, 2.04).as_deref(),
        Some("gemma-4-31b-q4_k.gguf is split between the GPU and the CPU and decoded 2.0 tok/s")
    );
    assert_eq!(slow_split_reason(true, model, 6.1), None);
    assert_eq!(slow_split_reason(false, model, 2.0), None);
}

#[cfg(test)]
#[path = "local_launch_golden_tests.rs"]
mod launch_golden_tests;

#[cfg(unix)]
pub(crate) fn rx_9070_xt_for_sidecar() -> LocalProfile {
    machine(
        vec![gpu(
            GpuVendor::Amd,
            "AMD Radeon RX 9070 XT",
            16_384,
            Some(16_000),
        )],
        32_768,
        Some(24_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    )
}

/// The prompt cache's cap for the launch this machine would get, as planned
/// for `state`.
fn cache_mb(p: &LocalProfile, meta: &GgufMeta, backend: Backend, state: GovState) -> u64 {
    let l = autoconfig(p, meta, backend, state, &Overrides::default(), None);
    prompt_cache_mb(p, meta, &l, state, 0)
}

#[test]
fn the_prompt_cache_takes_half_the_ram_the_launch_leaves_on_any_machine() {
    let cpu = |ram, free| machine(vec![], ram, free, CpuInfo::new(8, 4, 0, CpuSimd::Avx2));
    let on = |p: &LocalProfile, state| cache_mb(p, &dense_4b(), Backend::Cpu, state);

    // A laptop with nothing left over turns the cache off.
    assert_eq!(on(&cpu(8_192, Some(3_000)), GovState::Normal), 0);
    // More free RAM, more cache, with no ceiling.
    let small = on(&cpu(16_384, Some(12_000)), GovState::Normal);
    let mid = on(&cpu(65_536, Some(48_000)), GovState::Normal);
    let big = on(&cpu(262_144, Some(240_000)), GovState::Normal);
    assert!((256..5_000).contains(&small), "{small}");
    assert!(mid > small && big > 80_000, "{small} {mid} {big}");
    // The cache and the launch together stay inside what the state allows.
    for (free, state, pct) in [
        (12_000, GovState::Normal, 80),
        (48_000, GovState::Throttle, 50),
        (240_000, GovState::RampUp, 90),
    ] {
        let p = cpu(262_144, Some(free));
        let l = autoconfig(
            &p,
            &dense_4b(),
            Backend::Cpu,
            state,
            &Overrides::default(),
            None,
        );
        let need = launch_need_mb(&dense_4b(), &l).1;
        let cache = prompt_cache_mb(&p, &dense_4b(), &l, state, 0);
        assert_eq!(cache, (free * pct / 100 - need) / 2, "{free}");
    }
    // Free RAM unknown: installed RAM minus the OS reserve stands in.
    assert_eq!(
        on(&cpu(32_768, None), GovState::Normal),
        on(
            &cpu(32_768, Some(32_768 - RAM_RESERVE_MB)),
            GovState::Normal
        )
    );
}

#[test]
fn weights_in_a_cards_own_memory_leave_ram_to_the_prompt_cache_and_shared_memory_does_not() {
    let card = rtx_4070_laptop();
    let whole = whole_gpu_12b();
    // 24,000 free * 80%, minus the 512 MB a whole-GPU launch keeps in RAM.
    assert_eq!(
        prompt_cache_mb(&card, &dense_12b(), &whole, GovState::Normal, 0),
        (19_200 - 512) / 2
    );
    // The same launch on unified memory pays for its weights and KV there.
    let mac = LocalProfile {
        gpus: vec![Gpu {
            unified: true,
            ..gpu(GpuVendor::Apple, "Apple M3 Pro", 22_937, None)
        }],
        ..card.clone()
    };
    let (gpu_mb, ram_mb) = launch_need_mb(&dense_12b(), &whole);
    assert_eq!(
        prompt_cache_mb(&mac, &dense_12b(), &whole, GovState::Normal, 1_000),
        (19_200 - gpu_mb - ram_mb - 1_000) / 2
    );
    // So does an integrated GPU.
    let igpu = LocalProfile {
        gpus: vec![Gpu {
            integrated: true,
            ..gpu(GpuVendor::Intel, "Intel Iris Xe", 0, None)
        }],
        ..card
    };
    assert_eq!(
        prompt_cache_mb(&igpu, &dense_12b(), &whole, GovState::Normal, 0),
        (19_200 - gpu_mb - ram_mb) / 2
    );
}

#[test]
fn free_ram_moving_the_prompt_cache_cap_does_not_relaunch_the_model() {
    let mut running = whole_gpu_12b();
    running.run.slots.cache_ram_mb = Some(9_000);
    let mut next = running.clone();
    next.run.slots.cache_ram_mb = Some(4_000);
    assert!(same_launch(&running, &next));
    next.ctx /= 2;
    assert!(!same_launch(&running, &next));
    // The CPU fallback after a GPU crash gives the cache's RAM to the weights.
    assert_eq!(on_cpu(&running).run.slots.cache_ram_mb, Some(0));
}

#[path = "local_moe_launch_tests.rs"]
mod moe_launch_tests;

#[cfg(unix)]
#[test]
fn a_vision_launch_refuses_another_models_projector() {
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (root, binary, model, file) = vision_rig("vision-mismatch", 200);
    set_profile(card(8_000, 24_000), root.join("local"));
    set_free_probe(Arc::new(|| FreeNow {
        vram_free_mb: Some(8_000),
        ram_free_mb: Some(24_000),
    }));
    assert!(vision_launch_with(&binary, &model, None).is_ok());
    // The file is swapped for one of another size.
    std::fs::write(&file, b"another model's projector").unwrap();
    let mismatch = ProjectorRefusal::Mismatch("mmproj-Huihui-gemma-4-E4B-it-abliterated-BF16.gguf");
    assert_eq!(
        vision_launch_with(&binary, &model, None),
        Err(mismatch.to_string())
    );
    assert_eq!(
        vision_fit(&binary, &model, None),
        Err(VisionRefusal::Projector(mismatch)),
        "the running model isn't stopped for it"
    );
    // The model itself still starts, without a projector.
    let (alone, _, _) = launch_for(&binary, &model).unwrap().expect("planned");
    assert_eq!(alone.projector, None);
    reset_free_probe();
    forget_profile();
    forget_draft_status();
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn a_projector_goes_on_the_gpu_only_where_gpu_memory_holds_it() {
    use std::os::unix::fs::PermissionsExt;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    // A 1,000 MB file takes 1,150 MB loaded.
    let (root, binary, model, _) = vision_rig("vision-tiers", 1_000);
    let older = root.join("bin").join("older").join("llama-server");
    std::fs::create_dir_all(older.parent().unwrap()).unwrap();
    std::fs::write(
        &older,
        "#!/bin/sh\ncat <<'EOF'\n--mmproj FILE   path to a multimodal projector file\nEOF\n",
    )
    .unwrap();
    std::fs::set_permissions(&older, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(older.with_file_name("libggml-cuda.so"), b"").unwrap();
    let plan = |engine: &Path, vram: u64| {
        set_profile(card(vram, 24_000), root.join("local"));
        set_free_probe(Arc::new(move || FreeNow {
            vram_free_mb: Some(vram),
            ram_free_mb: Some(24_000),
        }));
        vision_launch_with(engine, &model, None).map(|p| {
            let args = p.expect("planned").0.to_args();
            let has = |f: &str| args.iter().any(|a| a == f);
            (has("--mmproj"), has("--no-mmproj-offload"))
        })
    };
    // 1,000 MB of VRAM free plans for 800: the projector stays in RAM with
    // the model, and an engine that can't keep it there refuses.
    assert_eq!(plan(&binary, 1_000), Ok((true, true)));
    assert_eq!(plan(&older, 1_000), Err(PROJECTOR_NO_ROOM.to_string()));
    for vram in [4_000, 6_000, 8_000, 12_000, 16_000, 24_000] {
        assert_eq!(plan(&binary, vram), Ok((true, false)), "{vram} MB free");
        assert_eq!(plan(&older, vram), Ok((true, false)), "{vram} MB free");
    }
    reset_free_probe();
    forget_profile();
    forget_draft_status();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_hardware_tiers_context_ceiling_bounds_the_launch() {
    let mut big = machine(
        vec![gpu(GpuVendor::Nvidia, "test GPU", 49_152, Some(48_000))],
        131_072,
        Some(100_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    big.os = "linux";
    let launch = |tier_ctx, o: &Overrides| {
        autoconfig_beside(
            &big,
            &dense_4b(),
            Backend::Cuda,
            GovState::Normal,
            o,
            Beside {
                tier_ctx,
                ..Default::default()
            },
        )
    };
    let plain = Overrides::default();
    assert_eq!(launch(None, &plain).ctx, 32_768);
    assert_eq!(launch(Some(131_072), &plain).ctx, 131_072);
    assert_eq!(launch(Some(4_096), &plain).ctx, 4_096);
    let args = launch(Some(65_536), &plain).to_args().join(" ");
    assert!(
        args.contains("--cache-type-k q8_0 --cache-type-v q8_0"),
        "{args}"
    );
    let user = Overrides {
        ctx: Some(16_384),
        ..Overrides::default()
    };
    assert_eq!(launch(Some(8_192), &user).ctx, 16_384);
}

#[path = "local_ceiling_tests.rs"]
mod ceiling;
