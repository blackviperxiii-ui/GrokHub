use super::*;
use crate::local_picker::{own_speed, BenchCache, Bucket, CpuSimd, Profile};
use crate::local_setup::{local_models, Evidence, LocalModel, ModelKind};
use std::path::PathBuf;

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

fn chat_catalog() -> &'static [LocalModel] {
    static ROWS: std::sync::LazyLock<Vec<LocalModel>> = std::sync::LazyLock::new(|| {
        local_models()
            .iter()
            .filter(|m| m.is_chat())
            .copied()
            .collect()
    });
    &ROWS
}

fn chat_ids() -> Vec<&'static str> {
    let mut ids: Vec<_> = chat_catalog().iter().map(|m| m.id).collect();
    ids.sort_unstable();
    ids
}

#[test]
fn mocked_machines_emit_one_hw_fit_per_catalog_chat_model() {
    let machines = [gpu(&[12_288], 32_768), cpu_only(8_192), apple(16_384)];
    let expected = chat_ids();
    for p in &machines {
        let rows = fits(p, chat_catalog(), &BenchCache::new(), &[]);
        assert_eq!(
            rows.len(),
            expected.len(),
            "one HwFit per catalog chat model"
        );
        let got: Vec<_> = rows.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(got, expected, "ordered by id");
    }
}

#[test]
fn fifty_gb_model_on_8_gb_cpu_is_wont_fit_and_not_runnable() {
    let base = local_models()
        .iter()
        .find(|m| m.is_chat() && !m.optional)
        .expect("chat default");
    let huge: &'static [LocalModel] = Box::leak(Box::new([LocalModel {
        id: "huge-50g",
        name: "Huge 50G",
        kind: ModelKind::Big,
        optional: true,
        evidence: Evidence::Published,
        mem_mb: Some(50_000),
        run_mb: 50_000,
        download_mb: 40_000,
        drafter: None,
        min_llama_build: None,
        shards: &[],
        ..*base
    }]));
    let rows = fits(&cpu_only(8_192), huge, &BenchCache::new(), &[]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "huge-50g");
    assert_eq!(rows[0].bucket, Bucket::WontFit);
    assert!(!runnable(&rows[0]));
}

#[test]
fn est_tok_s_uses_catalog_rate_for_memory_kind_and_bench_replaces_it() {
    let p = gpu(&[12_288], 32_768);
    let model = chat_catalog()
        .iter()
        .find(|m| !m.optional)
        .expect("default chat");
    let empty = fits(&p, chat_catalog(), &BenchCache::new(), &[]);
    let row = empty.iter().find(|f| f.id == model.id).expect("row");
    assert!(
        (row.est_tok_s - f64::from(model.tok_s.gpu)).abs() < 1e-9,
        "GPU machine uses catalog gpu tok/s: got {} want {}",
        row.est_tok_s,
        model.tok_s.gpu
    );

    let measured = 42.5;
    let bench: BenchCache = [(model.id.to_string(), measured)].into();
    let with_bench = fits(&p, chat_catalog(), &bench, &[]);
    let row = with_bench.iter().find(|f| f.id == model.id).expect("row");
    assert!(
        (row.est_tok_s - measured).abs() < 1e-9,
        "measured bench replaces estimate: got {}",
        row.est_tok_s
    );

    let apple_p = apple(16_384);
    let apple_rows = fits(&apple_p, chat_catalog(), &BenchCache::new(), &[]);
    let row = apple_rows.iter().find(|f| f.id == model.id).expect("row");
    assert!(
        (row.est_tok_s - f64::from(model.tok_s.unified)).abs() < 1e-9,
        "unified machine uses catalog unified tok/s"
    );

    let cpu_p = cpu_only(32_768);
    let cpu_rows = fits(&cpu_p, chat_catalog(), &BenchCache::new(), &[]);
    let row = cpu_rows.iter().find(|f| f.id == model.id).expect("row");
    assert!(
        (row.est_tok_s - f64::from(model.tok_s.cpu)).abs() < 1e-9,
        "CPU machine uses catalog cpu tok/s"
    );
}

#[test]
fn own_gguf_without_catalog_uses_own_speed_and_bigger_is_never_faster() {
    let small = AutoFile {
        path: PathBuf::from("/models/small.gguf"),
        model: None,
        bytes: 2_000 * 1_024 * 1_024,
        measured: None,
    };
    let big = AutoFile {
        path: PathBuf::from("/models/big.gguf"),
        model: None,
        bytes: 20_000 * 1_024 * 1_024,
        measured: None,
    };
    let p = gpu(&[12_288], 32_768);
    let empty: &'static [LocalModel] = &[];
    let rows = fits(&p, empty, &BenchCache::new(), &[small.clone(), big.clone()]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "/models/big.gguf");
    assert_eq!(rows[1].id, "/models/small.gguf");
    assert!(
        (rows[1].est_tok_s - own_speed(small.bytes)).abs() < 1e-9,
        "small uses own_speed"
    );
    // 20,000 MB on a 12,288 MB GPU splits with the CPU: about 2.19 tok/s, Slow.
    assert!(
        (rows[0].est_tok_s - 2.186).abs() < 0.001,
        "big splits: {}",
        rows[0].est_tok_s
    );
    assert_eq!(rows[0].bucket, Bucket::Slow);
    assert!(
        rows[0].est_tok_s < rows[1].est_tok_s,
        "bigger file never estimates faster: big={} small={}",
        rows[0].est_tok_s,
        rows[1].est_tok_s
    );

    let measured = 11.0;
    let with_meas = AutoFile {
        measured: Some(measured),
        ..small
    };
    let rows = fits(&p, empty, &BenchCache::new(), &[with_meas]);
    assert_eq!(rows.len(), 1);
    assert!((rows[0].est_tok_s - measured).abs() < 1e-9);
}

#[test]
fn same_inputs_are_identical_and_ordered_by_id() {
    let p = gpu(&[12_288], 32_768);
    let own = [AutoFile {
        path: PathBuf::from("/z.gguf"),
        model: None,
        bytes: 3_000 * 1_024 * 1_024,
        measured: None,
    }];
    let a = fits(&p, chat_catalog(), &BenchCache::new(), &own);
    let b = fits(&p, chat_catalog(), &BenchCache::new(), &own);
    assert_eq!(a, b);
    let ids: Vec<_> = a.iter().map(|f| f.id.clone()).collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted);
}

#[test]
fn runnable_is_fast_ok_slow_only() {
    for (bucket, want) in [
        (Bucket::Fast, true),
        (Bucket::Ok, true),
        (Bucket::Slow, true),
        (Bucket::TooSlow, false),
        (Bucket::WontFit, false),
    ] {
        let fit = HwFit {
            id: "x".into(),
            bucket,
            est_tok_s: 1.0,
            reason: String::new(),
        };
        assert_eq!(runnable(&fit), want, "{bucket:?}");
    }
}
