//! Prints the launch the auto-tuner picks for fixed machines and models, so a
//! tuning change can show its before and after as literal values. Offline and
//! deterministic: no engine, no GPU, no network. `--out FILE` also writes it.
//!
//! Each row is the pure planner (`local_autoconfig::autoconfig`) for one
//! machine, one model and the governor's Normal state, with the backend
//! `choose_backend` picks when the engine ships every backend.

use nyx_agent::route::local_autoconfig::{autoconfig, GovState, LaunchArgs, Overrides};
use nyx_core::gguf::GgufMeta;
use nyx_core::local_picker::CpuSimd;
use nyx_core::local_profile::{
    choose_backend, Backend, CpuInfo, DiskKind, Gpu, GpuVendor, LocalProfile, PowerInfo, Thermal,
    BACKEND_ORDER,
};

fn gpu(vendor: GpuVendor, name: &str, vram_mb: u64, integrated: bool, unified: bool) -> Gpu {
    Gpu {
        vendor,
        name: name.into(),
        vram_mb,
        free_vram_mb: Some(vram_mb.saturating_sub(500)),
        integrated,
        unified,
        driver: "580.95.05".into(),
        device_id: None,
        gfx: None,
    }
}

fn machine(
    os: &'static str,
    arch: &'static str,
    gpus: Vec<Gpu>,
    ram_mb: u64,
    free_ram_mb: u64,
    cpu: CpuInfo,
) -> LocalProfile {
    LocalProfile {
        os,
        arch,
        gpus,
        cpu,
        ram_mb,
        free_ram_mb: Some(free_ram_mb),
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 200_000,
        disk_kind: DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

fn targets() -> Vec<(&'static str, LocalProfile)> {
    vec![
        (
            "cpu-only 2016 laptop (2C/4T, 8 GB)",
            machine(
                "windows",
                "x86_64",
                vec![],
                8_192,
                4_500,
                CpuInfo::new(4, 2, 0, CpuSimd::Avx2),
            ),
        ),
        (
            "cpu-only desktop (4C/4T, 16 GB)",
            machine(
                "linux",
                "x86_64",
                vec![],
                16_384,
                11_000,
                CpuInfo::new(4, 4, 0, CpuSimd::Avx2),
            ),
        ),
        (
            "integrated GPU laptop (8C/16T, 16 GB)",
            machine(
                "windows",
                "x86_64",
                vec![gpu(GpuVendor::Intel, "Intel Arc Graphics", 0, true, false)],
                16_384,
                10_000,
                CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
            ),
        ),
        (
            "NVIDIA RTX 4070 laptop (12 GB, 32 GB RAM)",
            machine(
                "linux",
                "x86_64",
                vec![gpu(
                    GpuVendor::Nvidia,
                    "NVIDIA GeForce RTX 4070",
                    12_282,
                    false,
                    false,
                )],
                32_768,
                24_000,
                CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
            ),
        ),
        (
            "AMD RX 7800 XT desktop (16 GB, 32 GB RAM)",
            machine(
                "linux",
                "x86_64",
                vec![gpu(
                    GpuVendor::Amd,
                    "AMD Radeon RX 7800 XT",
                    16_304,
                    false,
                    false,
                )],
                32_768,
                24_000,
                CpuInfo::new(24, 12, 0, CpuSimd::Avx2),
            ),
        ),
        (
            "Apple M2 (16 GB unified)",
            machine(
                "macos",
                "aarch64",
                vec![gpu(
                    GpuVendor::Apple,
                    "Apple M-series GPU",
                    11_468,
                    false,
                    true,
                )],
                16_384,
                9_000,
                CpuInfo::new(8, 8, 4, CpuSimd::Neon),
            ),
        ),
    ]
}

fn dense(name: &'static str, blocks: u32, kv_heads: u32, file_mb: u64) -> (&'static str, GgufMeta) {
    (
        name,
        GgufMeta {
            arch: "gemma4".into(),
            block_count: blocks,
            context_length: 131_072,
            embedding_length: 3_840,
            head_count: 16,
            head_count_kv: kv_heads,
            key_length: 256,
            value_length: 256,
            file_mb,
            ..GgufMeta::default()
        },
    )
}

fn models() -> Vec<(&'static str, GgufMeta)> {
    let moe = GgufMeta {
        context_length: 262_144,
        expert_count: 128,
        ..dense("26B-A4B-shaped MoE, 16 GB file", 30, 8, 16_018).1
    };
    vec![
        dense("2B-shaped dense, 3 GB file", 26, 2, 3_000),
        dense("12B-shaped dense, 7 GB file", 48, 8, 7_039),
        ("26B-A4B-shaped MoE, 16 GB file", moe),
    ]
}

fn row(machine: &str, model: &str, p: &LocalProfile, meta: &GgufMeta) -> String {
    let backend: Backend = choose_backend(p, &BACKEND_ORDER, &|_| true);
    let a: LaunchArgs = autoconfig(
        p,
        meta,
        backend,
        GovState::Normal,
        &Overrides::default(),
        None,
    );
    format!(
        "| {machine} | {model} | {backend:?} | {:?} | {}/{} | {} | {:?} | {} | {} | {} | {} |\n",
        a.placement,
        a.ngl,
        a.all_layers,
        a.ctx,
        a.kv,
        a.threads,
        a.threads_batch.map_or("-".into(), |n| n.to_string()),
        a.run.slots.parallel.map_or("-".into(), |n| n.to_string()),
        a.load_mode().value().unwrap_or("auto"),
    )
}

fn main() {
    let mut table = String::from(
        "| machine | model | backend | placement | ngl | ctx | kv | threads | threads-batch | slots | load mode |\n|---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    for (mname, p) in targets() {
        for (model, meta) in models() {
            table.push_str(&row(mname, model, &p, &meta));
        }
    }
    print!("{table}");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--out") {
        let Some(path) = args.get(i + 1) else {
            eprintln!("--out needs a file path");
            std::process::exit(1);
        };
        if let Err(err) = std::fs::write(path, &table) {
            eprintln!("could not write {path}: {err}");
            std::process::exit(1);
        }
    }
}
