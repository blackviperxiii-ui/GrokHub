//! Fit planner acceptance: fake 16 GB MoE+4B, dense 31B refuse, 8 GB role split.

use std::path::PathBuf;

use nyx_core::gguf::GgufMeta;
use nyx_core::local_pair_bench::{self as pb, Decision};

use super::*;

fn moe_a3b() -> GgufMeta {
    GgufMeta {
        arch: "qwen35moe".into(),
        block_count: 40,
        context_length: 262_144,
        embedding_length: 2_048,
        head_count: 16,
        head_count_kv: 2,
        key_length: 256,
        value_length: 256,
        expert_count: 128,
        // ~10 GB experts inside a ~12.6 GB file (dense ~2.6 GB).
        expert_bytes: 10_000 * 1_024 * 1_024,
        file_mb: 12_633,
        full_attention_interval: 4,
        ..GgufMeta::default()
    }
}

fn hybrid_4b() -> GgufMeta {
    GgufMeta {
        arch: "qwen35".into(),
        block_count: 36,
        context_length: 131_072,
        embedding_length: 2_560,
        head_count: 20,
        head_count_kv: 4,
        key_length: 128,
        value_length: 128,
        expert_count: 0,
        file_mb: 2_450,
        full_attention_interval: 4,
        ..GgufMeta::default()
    }
}

fn dense_31b() -> GgufMeta {
    GgufMeta {
        arch: "llama".into(),
        block_count: 60,
        context_length: 131_072,
        embedding_length: 8_192,
        head_count: 64,
        head_count_kv: 8,
        key_length: 128,
        value_length: 128,
        expert_count: 0,
        file_mb: 17_821,
        ..GgufMeta::default()
    }
}

fn worker(id: &str, meta: GgufMeta) -> WorkerCand {
    WorkerCand {
        id: id.into(),
        file: PathBuf::from(format!("/home/user/models/{id}.gguf")),
        meta,
    }
}

#[test]
fn prefers_q8_worker_over_q4_when_both_fit() {
    let orch = moe_a3b();
    let q4 = {
        let mut m = hybrid_4b();
        m.file_mb = 2_450;
        worker("qwen-4b-Q4_K_M", m)
    };
    let q8 = {
        let mut m = hybrid_4b();
        // Larger file, still under a 16 GB pair budget with MoE offload.
        m.file_mb = 3_800;
        WorkerCand {
            id: "qwen-4b-Q8_0".into(),
            file: PathBuf::from("/home/user/models/qwen-4b-Q8_0.gguf"),
            meta: m,
        }
    };
    let plan = plan(
        &orch,
        "moe-a3b.gguf",
        16_384,
        &[q4, q8],
        16_384,
        48_000,
        "cuda:16gb",
        &|_| None,
    )
    .expect("both quants should fit");
    assert_eq!(plan.worker.id, "qwen-4b-Q8_0");
}

#[test]
fn ac1_fake_16gb_moe_a3b_plus_4b_picks_pair_with_expert_offload() {
    let orch = moe_a3b();
    let workers = [worker("qwen-4b-hybrid", hybrid_4b())];
    let plan = plan(
        &orch,
        "moe-a3b.gguf",
        16_384,
        &workers,
        16_384,
        48_000,
        "cuda:16gb",
        &|_| None,
    )
    .expect("16 GB MoE+4B should fit with expert offload");
    assert!(
        plan.orch_n_cpu_moe.is_some(),
        "expected expert offload, got {:?}",
        plan.orch_n_cpu_moe
    );
    assert_eq!(plan.worker.id, "qwen-4b-hybrid");
    assert!(
        matches!(plan.decision, Decision::NeedsTest | Decision::On),
        "{:?}",
        plan.decision
    );
    assert!(
        plan.orch_gpu_mb + plan.worker_gpu_mb + plan.margin_mb <= 16_384,
        "orch {} + worker {} + margin {} > 16384",
        plan.orch_gpu_mb,
        plan.worker_gpu_mb,
        plan.margin_mb
    );
    assert!(plan.reason.contains("expert") || plan.orch_n_cpu_moe.is_some());
}

#[test]
fn ac1_dense_31b_refuses_dense_spill_and_role_splits() {
    let orch = dense_31b();
    let workers = [worker("qwen-4b-hybrid", hybrid_4b())];
    let err = plan(
        &orch,
        "dense-31b.gguf",
        16_384,
        &workers,
        16_384,
        48_000,
        "cuda:16gb",
        &|_| None,
    )
    .expect_err("dense 31B must not spill layers for a pair");
    assert!(
        matches!(err, Decision::RoleSplit(_)),
        "{err:?}"
    );
    let line = decision_line(err, None);
    assert!(
        line.contains("role split") || line.contains("dense"),
        "{line}"
    );
}

#[test]
fn ac2_fake_8gb_picks_role_split() {
    let orch = moe_a3b();
    let workers = [worker("qwen-4b-hybrid", hybrid_4b())];
    let err = plan(
        &orch,
        "moe-a3b.gguf",
        8_192,
        &workers,
        8_192,
        16_000,
        "cuda:8gb",
        &|_| None,
    )
    .expect_err("8 GB should role-split");
    assert!(matches!(err, Decision::RoleSplit(_)), "{err:?}");
}

#[test]
fn ac3_negative_verdict_skips_worker_so_pair_stays_off() {
    let orch = moe_a3b();
    let workers = [worker("qwen-4b-hybrid", hybrid_4b())];
    let key = pb::verdict_key("cuda:16gb", "moe-a3b.gguf", "qwen-4b-hybrid.gguf");
    let err = plan(
        &orch,
        "moe-a3b.gguf",
        16_384,
        &workers,
        16_384,
        48_000,
        "cuda:16gb",
        &|k| (k == key).then_some(false),
    )
    .expect_err("negative verdict disables the only worker");
    assert!(matches!(err, Decision::RoleSplit(_)), "{err:?}");
}

#[test]
fn prefer_hybrid_4b_over_larger_dense_worker() {
    let big = GgufMeta {
        file_mb: 7_000,
        block_count: 48,
        embedding_length: 3_840,
        full_attention_interval: 0,
        ..hybrid_4b()
    };
    let workers = [
        worker("dense-12b", big),
        worker("qwen-4b-hybrid", hybrid_4b()),
    ];
    let plan = plan(
        &moe_a3b(),
        "moe-a3b.gguf",
        16_384,
        &workers,
        16_384,
        48_000,
        "cuda:16gb",
        &|_| None,
    )
    .expect("pair");
    assert_eq!(plan.worker.id, "qwen-4b-hybrid");
}

#[test]
fn dense_spill_detects_partial_ngl() {
    let m = dense_31b();
    let mut launch = orch_launch(&m, 8_192, KvType::Q8, None);
    assert!(!dense_spill(&m, &launch));
    launch.ngl = launch.all_layers / 2;
    assert!(dense_spill(&m, &launch));
}
