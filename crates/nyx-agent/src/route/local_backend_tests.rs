use super::*;
use nyx_core::local_picker::CpuSimd;
use nyx_core::local_profile::{CpuInfo, Gpu, GpuVendor, PowerInfo, Thermal};

fn rtx() -> LocalProfile {
    LocalProfile {
        os: "linux",
        arch: "x86_64",
        gpus: vec![Gpu {
            vendor: GpuVendor::Nvidia,
            name: "NVIDIA GeForce RTX 4070".into(),
            vram_mb: 12_282,
            free_vram_mb: Some(11_500),
            integrated: false,
            unified: false,
            driver: "580.95.05".into(),
            device_id: None,
            gfx: None,
        }],
        cpu: CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
        ram_mb: 32_768,
        free_ram_mb: Some(24_000),
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: nyx_core::local_profile::DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

fn temp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("gh-backend-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn the_key_names_the_card_driver_engine_build_and_backend() {
    assert_eq!(
        key(&rtx(), Some(12963), Backend::Cuda),
        "NVIDIA GeForce RTX 4070|580.95.05|b12963|CUDA"
    );
    assert_eq!(
        key(&rtx(), None, Backend::Vulkan),
        "NVIDIA GeForce RTX 4070|580.95.05|b-|Vulkan"
    );
}

#[test]
fn a_new_driver_or_engine_build_is_a_new_key() {
    let mut newer = rtx();
    newer.gpus[0].driver = "581.10".into();
    assert_ne!(
        key(&rtx(), Some(12963), Backend::Cuda),
        key(&newer, Some(12963), Backend::Cuda)
    );
    assert_ne!(
        key(&rtx(), Some(12963), Backend::Cuda),
        key(&rtx(), Some(13000), Backend::Cuda)
    );
}

#[test]
fn a_failed_backend_is_remembered_and_forgotten_after_two_weeks() {
    let dir = temp("expire");
    let k = key(&rtx(), Some(12963), Backend::Cuda);
    assert!(!failed(&dir, &k, 1_000));
    mark_failed(&dir, &k, "the CUDA GPU backend failed", 1_000).unwrap();
    assert!(failed(&dir, &k, 1_000 + EXPIRES_MS - 1));
    assert!(!failed(&dir, &k, 1_000 + EXPIRES_MS));
    assert!(!failed(
        &dir,
        &key(&rtx(), Some(12963), Backend::Vulkan),
        1_001
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn marking_again_keeps_other_backends_and_drops_expired_ones() {
    let dir = temp("merge");
    let cuda = key(&rtx(), Some(1), Backend::Cuda);
    let vk = key(&rtx(), Some(1), Backend::Vulkan);
    mark_failed(&dir, &cuda, "old", 0).unwrap();
    mark_failed(&dir, &vk, "new", EXPIRES_MS + 5).unwrap();
    let all = load(&dir);
    assert_eq!(all.keys().cloned().collect::<Vec<_>>(), vec![vk]);
    assert_eq!(all.values().next().unwrap().why, "new");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_gpu_decoding_under_half_the_cpu_estimate_fails_the_speed_test() {
    assert_eq!(
        too_slow_for_a_gpu(Backend::Vulkan, 9.9, 20).as_deref(),
        Some("Vulkan measured 9.9 tok/s, under half the CPU's 20")
    );
    assert_eq!(too_slow_for_a_gpu(Backend::Vulkan, 10.0, 20), None);
    assert_eq!(too_slow_for_a_gpu(Backend::Cuda, 80.0, 20), None);
}

#[test]
fn the_cpu_and_an_unknown_cpu_estimate_never_fail_the_speed_test() {
    assert_eq!(too_slow_for_a_gpu(Backend::Cpu, 0.5, 20), None);
    assert_eq!(too_slow_for_a_gpu(Backend::Vulkan, 0.5, 0), None);
}
