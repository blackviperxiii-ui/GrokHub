//! The flags a mixture of experts bigger than the GPU starts with, on made-up
//! cards of each common size, shared memory and no GPU at all.

use super::*;

/// Qwen3-30B-A3B at Q4_K_M: 48 layers of 350 MB of experts, 897 MB of the
/// rest.
fn qwen_moe() -> GgufMeta {
    GgufMeta {
        arch: "qwen3moe".into(),
        block_count: 48,
        context_length: 262_144,
        embedding_length: 2_048,
        head_count: 32,
        head_count_kv: 4,
        key_length: 128,
        value_length: 128,
        expert_count: 128,
        expert_used_count: 8,
        expert_bytes: 16_800 * 1_024 * 1_024,
        file_mb: 17_697,
        ..GgufMeta::default()
    }
}

fn card(vram_gb: u64, free_mb: u64, vendor: GpuVendor) -> LocalProfile {
    machine(
        vec![gpu(vendor, "Graphics card", vram_gb * 1_024, Some(free_mb))],
        65_536,
        Some(30_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    )
}

fn plan(p: &LocalProfile, m: &GgufMeta, b: Backend, o: &Overrides) -> LaunchArgs {
    autoconfig(p, m, b, GovState::Normal, o, None)
}

/// The launch with its layers placed by us, not by the engine's `--fit on`.
fn explicit(p: &LocalProfile, m: &GgufMeta, b: Backend) -> LaunchArgs {
    let l = plan(p, m, b, &Overrides::default());
    if l.fit {
        fallback_from_fit(&l)
    } else {
        l
    }
}

fn flag(l: &LaunchArgs, name: &str) -> Option<String> {
    let a = l.to_args();
    let at = a.iter().position(|x| x == name)?;
    assert_eq!(a.iter().filter(|x| *x == name).count(), 1, "{name} twice");
    a.get(at + 1).cloned()
}

#[test]
fn qwen_moe_flags_follow_the_free_memory_of_each_card() {
    let one_third = |layer| format!("blk[.]{layer}[.]ffn_(gate|down|gate_up)_exps[.]weight=CPU");
    let two_thirds = |layer| format!("blk[.]{layer}[.]ffn_down_exps[.]weight=CPU");
    // (VRAM GB, free MB, --n-cpu-moe, -ot, context)
    let cases = [
        (6, 5_600, Some("42"), None, "16384"),
        (8, 7_600, Some("37"), Some(one_third(37)), "16384"),
        (12, 11_400, Some("28"), Some(one_third(28)), "16384"),
        // No third of a layer fits in what whole layers leave.
        (16, 15_200, Some("20"), None, "16384"),
        (24, 23_000, Some("2"), Some(two_thirds(2)), "16384"),
        // Everything fits.
        (32, 31_000, None, None, "32768"),
    ];
    for (gb, free, whole, split, ctx) in cases {
        for (vendor, backend) in [
            (GpuVendor::Nvidia, Backend::Cuda),
            (GpuVendor::Amd, Backend::Rocm),
            (GpuVendor::Intel, Backend::Sycl),
        ] {
            let p = card(gb, free, vendor);
            let l = explicit(&p, &qwen_moe(), backend);
            assert_eq!(
                (
                    flag(&l, "-ngl").as_deref(),
                    flag(&l, "--n-cpu-moe").as_deref(),
                    flag(&l, "-ot"),
                    flag(&l, "-c").as_deref(),
                ),
                (Some("49"), whole, split.clone(), Some(ctx)),
                "{gb} GB {vendor:?}"
            );
            // It stays inside the 80% of free memory a launch may plan for.
            let (gpu, ram) = launch_need_mb(&qwen_moe(), &l);
            assert!(gpu <= free * 80 / 100, "{gb} GB: {gpu}");
            assert!(ram <= 24_000, "{gb} GB: {ram}");
        }
    }
}

#[test]
fn no_expert_flags_without_a_gpu_or_beside_the_engines_own_fit() {
    let m = qwen_moe();
    let none = machine(
        vec![],
        32_768,
        Some(26_000),
        CpuInfo::new(8, 4, 0, CpuSimd::Avx2),
    );
    let cpu = plan(&none, &m, Backend::Cpu, &Overrides::default());
    assert_eq!((cpu.ngl, cpu.n_cpu_moe, cpu.expert_part), (0, None, None));
    assert_eq!((flag(&cpu, "-ot"), flag(&cpu, "--n-cpu-moe")), (None, None));

    // Where the engine fits the layers itself, it gets no placement flags.
    let fit = plan(
        &card(8, 7_600, GpuVendor::Nvidia),
        &m,
        Backend::Cuda,
        &Overrides::default(),
    );
    assert!(fit.fit);
    assert_eq!((flag(&fit, "-ot"), flag(&fit, "--n-cpu-moe")), (None, None));

    // A unified pool with room for the whole model splits nothing.
    let unified = LocalProfile {
        os: "macos",
        arch: "aarch64",
        gpus: vec![Gpu {
            unified: true,
            ..gpu(GpuVendor::Apple, "Apple GPU", 36_000, None)
        }],
        ..machine(
            vec![],
            49_152,
            Some(40_000),
            CpuInfo::new(12, 8, 4, CpuSimd::Neon),
        )
    };
    let mac = plan(&unified, &m, Backend::Metal, &Overrides::default());
    assert_eq!(
        (mac.ngl, mac.n_cpu_moe, mac.expert_part, mac.placement),
        (49, None, None, Placement::Gpu)
    );
}

#[test]
fn the_users_own_expert_layers_are_not_split() {
    let o = Overrides {
        n_cpu_moe: Some(40),
        ..Default::default()
    };
    let l = plan(
        &card(8, 7_600, GpuVendor::Nvidia),
        &qwen_moe(),
        Backend::Cuda,
        &o,
    );
    assert_eq!(
        (flag(&l, "--n-cpu-moe").as_deref(), flag(&l, "-ot")),
        (Some("40"), None)
    );
}

#[test]
fn the_split_layer_shares_one_flag_with_the_table_rows() {
    let mut l = explicit(&card(8, 7_600, GpuVendor::Amd), &qwen_moe(), Backend::Rocm);
    l.rocm_table = true;
    assert_eq!(
        flag(&l, "-ot").as_deref(),
        Some("blk[.]37[.]ffn_(gate|down|gate_up)_exps[.]weight=CPU,per_layer_token_embd=CPU")
    );
}

#[test]
fn leading_dense_layers_do_not_count_as_expert_layers() {
    // 5 of 48 layers have no experts, so 43 share the 16,800 MB (390 each).
    // The 3,700 MB or so left for experts hold 9 and a third of the next: 34
    // are in RAM at least in part, which are the engine's first 39.
    let m = GgufMeta {
        first_expert_block: 5,
        ..qwen_moe()
    };
    let l = explicit(&card(8, 7_600, GpuVendor::Nvidia), &m, Backend::Cuda);
    assert_eq!(
        (l.n_cpu_moe, l.expert_part),
        (Some(39), Some(ExpertPart::OneThird))
    );
}

#[test]
fn a_quantized_cache_is_taken_only_when_it_buys_enough_speed() {
    // A model with a large cache (24 KV heads: 4,896 MB at 16K q8).
    let m = GgufMeta {
        head_count_kv: 24,
        ..qwen_moe()
    };
    // On 8 GB that cache leaves no room for the dense layers.
    let small = plan(
        &card(8, 7_600, GpuVendor::Nvidia),
        &m,
        Backend::Cuda,
        &Overrides::default(),
    );
    assert_eq!((small.ctx, small.kv), (16_384, KvType::Q8kQ4v));
    let big = plan(
        &card(16, 15_200, GpuVendor::Nvidia),
        &m,
        Backend::Cuda,
        &Overrides::default(),
    );
    assert_eq!((big.ctx, big.kv), (16_384, KvType::Q8));
    // The user's own choice of cache stands.
    let o = Overrides {
        kv: Some(KvType::Q8),
        ..Default::default()
    };
    let pinned = plan(&card(8, 7_600, GpuVendor::Nvidia), &m, Backend::Cuda, &o);
    assert_eq!(pinned.kv, KvType::Q8);
}

fn oom(mb: u64) -> OomReport {
    OomReport {
        mb: Some(mb),
        host: false,
    }
}

fn next(l: &LaunchArgs, attempt: u8, oom: &OomReport) -> LaunchArgs {
    match after_oom(l, attempt, oom) {
        Retry::Again(l) => *l,
        Retry::SmallerModel => panic!("gave up at attempt {attempt}"),
    }
}

#[test]
fn out_of_memory_moves_experts_then_part_of_the_model_to_the_cpu() {
    let fit = plan(
        &card(16, 13_000, GpuVendor::Nvidia),
        &qwen_moe(),
        Backend::Cuda,
        &Overrides::default(),
    );
    let first = next(&fit, 1, &oom(9_000));
    assert_eq!(
        (first.fit, first.ngl, first.n_cpu_moe, first.expert_part),
        (false, 49, Some(26), Some(ExpertPart::TwoThirds))
    );
    // A 2,000 MB buffer is six layers of 350 MB.
    let second = next(&first, 2, &oom(2_000));
    assert_eq!(
        (second.ngl, second.n_cpu_moe, second.expert_part),
        (49, Some(32), None)
    );
    // The whole weight buffer says nothing about what was missing: a quarter.
    let third = next(&second, 3, &oom(9_000));
    assert_eq!((third.ngl, third.n_cpu_moe), (49, Some(44)));
    // Last, half the layers on the CPU with every expert.
    let last = next(&third, 4, &oom(9_000));
    assert_eq!(
        (last.ngl, last.n_cpu_moe, last.ctx, last.placement),
        (24, Some(48), 8_192, Placement::Split)
    );
    assert!(is_partial_cpu(&last) && !is_partial_cpu(&third));
    assert_eq!(after_oom(&last, 5, &oom(500)), Retry::SmallerModel);
}

#[test]
fn a_short_context_limit_is_not_halved_for_a_small_speedup() {
    // Half of 3,500 MB free: at 8K the dense weights don't all fit, at 4K
    // they do. The whole model fits in RAM either way.
    let p = machine(
        vec![gpu(GpuVendor::Nvidia, "Graphics card", 6_144, Some(3_500))],
        65_536,
        Some(60_000),
        CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
    );
    let l = autoconfig(
        &p,
        &qwen_moe(),
        Backend::Cuda,
        GovState::Throttle,
        &Overrides::default(),
        None,
    );
    assert_eq!(l.ctx, 8_192);
}

#[test]
fn a_retry_moves_experts_that_are_still_on_the_gpu() {
    // 25 of 49 layers aren't on the GPU, so neither are their experts.
    let l = LaunchArgs {
        ngl: 24,
        n_cpu_moe: Some(3),
        expert_part: None,
        ..explicit(
            &card(8, 7_600, GpuVendor::Nvidia),
            &qwen_moe(),
            Backend::Cuda,
        )
    };
    let after = next(&l, 1, &OomReport::default());
    assert_eq!((after.ngl, after.n_cpu_moe), (24, Some(29)));
}

#[test]
fn fewer_gpu_layers_never_bring_the_experts_back() {
    let mut l = explicit(
        &card(8, 7_600, GpuVendor::Nvidia),
        &qwen_moe(),
        Backend::Cuda,
    );
    l.n_cpu_moe = Some(48);
    l.expert_part = None;
    let after = next(&l, 1, &OomReport::default());
    assert_eq!((after.ngl, after.n_cpu_moe), (44, Some(48)));
    let need = |l: &LaunchArgs| launch_need_mb(&qwen_moe(), l).0;
    assert!(need(&after) < need(&l));
}

#[test]
fn a_whole_gpu_mixture_gives_up_experts_before_layers() {
    let l = explicit(
        &card(32, 31_000, GpuVendor::Amd),
        &qwen_moe(),
        Backend::Vulkan,
    );
    let mut l = LaunchArgs { ctx: 16_384, ..l };
    l.batch = Some(512);
    let after = next(&l, 1, &OomReport::default());
    assert_eq!(
        (after.ngl, after.n_cpu_moe, after.placement),
        (49, Some(4), Placement::Split)
    );
}

#[test]
fn a_full_ram_shortens_the_context_instead_of_moving_more_there() {
    let host = OomReport {
        mb: Some(700),
        host: true,
    };
    let l = explicit(
        &card(8, 7_600, GpuVendor::Nvidia),
        &qwen_moe(),
        Backend::Cuda,
    );
    let after = next(&l, 1, &host);
    assert_eq!(
        (after.ctx, after.ngl, after.n_cpu_moe),
        (8_192, 49, Some(38))
    );
    assert_eq!(after_oom(&l, 4, &host), Retry::SmallerModel);
}

#[test]
fn a_recorded_expert_count_drops_the_split_layer() {
    let l = explicit(
        &card(8, 7_600, GpuVendor::Nvidia),
        &qwen_moe(),
        Backend::Cuda,
    );
    let ran = Tuned {
        ngl: 49,
        n_cpu_moe: Some(38),
        ctx: 16_384,
        kv: KvType::Q8,
        cpu_only: false,
        clean: 0,
        batch: None,
    };
    let capped = apply_tuned(l, &ran);
    assert_eq!((capped.n_cpu_moe, capped.expert_part), (Some(38), None));
}

/// A drafter's memory comes out of the experts' room. The speed test can't
/// see that, so its gain has to be worth the experts it pushes into RAM.
#[cfg(unix)]
#[test]
fn a_kept_drafter_stays_off_when_the_experts_need_its_memory_more() {
    use nyx_core::local_draft::{self as ld, Decision, Verdict};
    use std::io::Write;
    let _one = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (root, binary, _) = pair_rig("moe-draft");
    let mut help = std::fs::OpenOptions::new()
        .append(true)
        .open(&binary)
        .unwrap();
    help.write_all(b"printf '%s\\n' '--fit' '-ot, --override-tensor X'\n")
        .unwrap();
    drop(help);
    // The model file is only a header with the size of the real one.
    let model = root.join("my-moe.gguf");
    let mut head = b"GGUF".to_vec();
    head.extend(3u32.to_le_bytes());
    head.extend(0u64.to_le_bytes());
    let ints = [
        ("block_count", 48u32),
        ("context_length", 32_768),
        ("embedding_length", 2_048),
        ("attention.head_count", 16),
        ("attention.head_count_kv", 16),
        ("expert_count", 128),
        ("expert_used_count", 8),
        ("nextn_predict_layers", 1),
    ];
    head.extend((ints.len() as u64 + 1).to_le_bytes());
    let text = |out: &mut Vec<u8>, s: &str| {
        out.extend((s.len() as u64).to_le_bytes());
        out.extend(s.as_bytes());
    };
    text(&mut head, "general.architecture");
    head.extend(8u32.to_le_bytes());
    text(&mut head, "qwen3moe");
    for (k, v) in ints {
        text(&mut head, &format!("qwen3moe.{k}"));
        head.extend(4u32.to_le_bytes());
        head.extend(v.to_le_bytes());
    }
    std::fs::write(&model, head).unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&model)
        .unwrap();
    file.set_len(17_697 * 1_024 * 1_024).unwrap();
    drop(file);

    set_profile(super::card(15_200, 30_000), root.join("local"));
    let dir = root.join("local");
    let key = draft_plan(&binary, &model)
        .and_then(|p| p.key)
        .expect("a pair");
    let launch = |gain: f64| {
        let verdict = Verdict {
            keep: true,
            acceptance: 0.6,
            gain,
            retest_at: None,
            plain_tok_s: None,
        };
        ld::save_verdict(&dir, &key, verdict).unwrap();
        let args = launch_for(&binary, &model).unwrap().expect("planned").0;
        (
            args.draft.is_some(),
            draft_plan(&binary, &model).unwrap().decision,
        )
    };
    assert_eq!(launch(1.6), (true, Decision::On));
    assert_eq!(
        launch(1.02),
        (
            false,
            Decision::Off("the model runs faster with the draft model's memory for itself")
        )
    );
    forget_draft_status();
    forget_profile();
    let _ = std::fs::remove_dir_all(root);
}
