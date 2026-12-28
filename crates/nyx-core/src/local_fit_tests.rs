use super::*;

const BEAST_9070XT_VRAM_MB: u64 = 16_304;
const BEAST_RAM_MB: u64 = 59_392;

#[test]
fn kv_plan_flags_round_trip_and_shrink_with_lower_precision() {
    assert_eq!(KvQuant::from_flag("F16"), Some(KvQuant::F16));
    assert_eq!(KvQuant::from_flag("q8_0"), Some(KvQuant::Q8_0));
    assert_eq!(KvQuant::from_flag("Q4_0"), Some(KvQuant::Q4_0));
    assert_eq!(KvQuant::from_flag("bogus"), None);
    assert_eq!(KvPlan::from_flags("q8_0", "q4_0"), Some(KvPlan::Q8K_Q4V));

    let preset = preset_by_id("qwen3.8-27b").unwrap();
    let meta = preset.meta_for(&preset.quants[1]);
    let f16 = kv_mb(&meta, 16_384, 1, 512, KvPlan::F16);
    let q8 = kv_mb(&meta, 16_384, 1, 512, KvPlan::Q8_0);
    let q8_q4 = kv_mb(&meta, 16_384, 1, 512, KvPlan::Q8K_Q4V);
    let q4 = kv_mb(&meta, 16_384, 1, 512, KvPlan::Q4_0);

    // 16 full layers x 8 KV heads x 128 hd x 16384 = 268,435,456 elements per K or V.
    assert_eq!(f16, 1_024);
    assert_eq!(q8, 544);
    assert_eq!(q8_q4, 416);
    assert_eq!(q4, 288);
    assert!(f16 > q8 && q8 > q8_q4 && q8_q4 > q4);
}

#[test]
fn rocm_graph_overhead_exceeds_vulkan_on_rx_9070_xt() {
    for id in [
        "qwen4-35b-a3b",
        "qwen3-coder-next",
        "qwen3.8-27b",
        "gemma-4-26b-a4b",
        "gpt-oss-20b",
        "qwen3.6-35b-a3b",
    ] {
        let preset = preset_by_id(id).unwrap();
        let meta = preset.meta_for(&preset.quants[0]);
        let vk = graph_overhead_mb(&meta, 16_384, 512, FitBackend::Vulkan);
        let rocm = graph_overhead_mb(&meta, 16_384, 512, FitBackend::Rocm);
        assert!(
            rocm >= vk + 384,
            "{id}: expected ROCm ({rocm}) >= Vulkan ({vk}) + 384"
        );
    }
}

#[test]
fn beast_golden_fit_matrix_vulkan_and_rocm_closed_form() {
    // (preset_id, quant, vk_total_expected, rocm_total_expected, vk_offload_full)
    let cases = [
        ("qwen4-35b-a3b", "UD-IQ3_S", 15_266, 15_690, true),
        ("qwen4-35b-a3b", "Q4_K_M", 22_366, 22_790, false),
        ("qwen3-coder-next", "UD-IQ3_S", 15_000, 15_424, true),
        ("qwen3-coder-next", "Q4_K_M", 20_700, 21_124, false),
        ("qwen3.8-27b", "IQ3_S", 13_888, 14_272, true),
        ("qwen3.8-27b", "Q4_K_M", 17_188, 17_572, false),
        ("gemma-4-26b-a4b", "IQ3_S", 14_145, 14_569, true),
        ("gemma-4-26b-a4b", "Q4_K", 17_563, 17_987, false),
        ("gpt-oss-20b", "Q4_K_M", 13_186, 13_602, true),
        ("gpt-oss-20b", "Q8_0", 20_786, 21_202, false),
        ("qwen3.6-35b-a3b", "UD-IQ3_S", 13_910, 14_334, true),
        ("qwen3.6-35b-a3b", "UD-Q4_K_M", 21_976, 22_400, false),
    ];

    for (id, quant, vk_exp, rocm_exp, vk_full) in cases {
        let preset = preset_by_id(id).unwrap();
        let q = preset.quants.iter().find(|x| x.quant == quant).unwrap();
        let meta = preset.meta_for(q);

        let vk_req =
            FitRequest::for_rx_9070_xt(FitBackend::Vulkan, TARGET_CTX_16GB, preset.default_kv_plan);
        let rocm_req =
            FitRequest::for_rx_9070_xt(FitBackend::Rocm, TARGET_CTX_16GB, preset.default_kv_plan);
        let vk = estimate_fit(&meta, &vk_req);
        let rocm = estimate_fit(&meta, &rocm_req);

        assert_eq!(
            vk.total_mb,
            vk.weights_mb + vk.kv_mb + vk.graph_mb + vk.projector_mb
        );
        assert_eq!(
            rocm.total_mb,
            rocm.weights_mb + rocm.kv_mb + rocm.graph_mb + rocm.projector_mb
        );
        assert!(
            vk.total_mb.abs_diff(vk_exp) <= 16,
            "{id} {quant} Vulkan total {} drifted from golden {vk_exp}",
            vk.total_mb
        );
        assert!(
            rocm.total_mb.abs_diff(rocm_exp) <= 16,
            "{id} {quant} ROCm total {} drifted from golden {rocm_exp}",
            rocm.total_mb
        );
        assert_eq!(vk.fits_vram, vk_full, "{id} {quant} vk.fits_vram");
        assert_eq!(
            vk.partial_offload, !vk_full,
            "{id} {quant} vk.partial_offload"
        );
        if !vk_full {
            assert!(
                vk.summary.starts_with("Partial offload:"),
                "{id} {quant} must label partial offload honestly: {}",
                vk.summary
            );
            assert!(vk.ram_spill_mb > 0);
            if meta.is_moe() {
                assert!(matches!(
                    vk.offload,
                    OffloadPlan::PartialOffload {
                        cpu_moe_layers,
                        ..
                    } if cpu_moe_layers > 0
                ));
            }
        }
    }
}

#[test]
fn quant_advisor_targets_16k_full_gpu_for_all_refreshed_presets() {
    let expected = [
        ("qwen4-35b-a3b", "UD-IQ3_S"),
        ("qwen3-coder-next", "UD-IQ3_S"),
        ("qwen3.8-27b", "IQ3_S"),
        ("gemma-4-26b-a4b", "IQ3_S"),
        ("gpt-oss-20b", "Q4_K_M"),
        ("qwen3.6-35b-a3b", "UD-IQ3_S"),
    ];
    for (id, want_quant) in expected {
        let preset = preset_by_id(id).unwrap();
        let rec = recommend_quant(
            &preset,
            BEAST_9070XT_VRAM_MB,
            BEAST_RAM_MB,
            FitBackend::Vulkan,
            TARGET_CTX_16GB,
            preset.default_kv_plan,
        )
        .unwrap_or_else(|| panic!("no recommendation for {id}"));
        assert_eq!(rec.quant, want_quant, "{id}");
        assert!(rec.target_ctx >= TARGET_CTX_16GB, "{id}");
        assert_eq!(rec.estimate.offload, OffloadPlan::FullGpu, "{id}");
        assert!(!rec.estimate.partial_offload, "{id}");
    }
}

#[test]
fn fit_backend_converts_from_local_profile_backend() {
    assert_eq!(FitBackend::from(Backend::Vulkan), FitBackend::Vulkan);
    assert_eq!(FitBackend::from(Backend::Rocm), FitBackend::Rocm);
    assert_eq!(FitBackend::from(Backend::Cuda), FitBackend::Cuda);
    assert_eq!(FitBackend::from(Backend::Metal), FitBackend::Metal);
    assert_eq!(FitBackend::from(Backend::Sycl), FitBackend::Sycl);
    assert_eq!(FitBackend::from(Backend::Cpu), FitBackend::Cpu);
}

#[test]
fn wont_fit_when_model_exceeds_vram_plus_ram() {
    let preset = preset_by_id("qwen4-35b-a3b").unwrap();
    let meta = preset.meta_for(preset.quants.last().unwrap());
    let req = FitRequest {
        vram_mb: 8_192,
        ram_mb: 8_192,
        ctx: 16_384,
        seqs: 1,
        ubatch: 512,
        kv_plan: KvPlan::Q8_0,
        backend: FitBackend::Vulkan,
        projector_mb: 0,
        desktop_reserve_mb: 0,
    };
    let est = estimate_fit(&meta, &req);
    assert_eq!(est.offload, OffloadPlan::WontFit);
    assert!(!est.fits_total);
    assert!(!est.partial_offload);
}
