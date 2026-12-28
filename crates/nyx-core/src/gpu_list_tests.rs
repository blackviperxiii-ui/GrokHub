use super::*;

fn gpu(vendor: GpuVendor, name: &str, vram_mb: u64) -> Gpu {
    Gpu {
        vendor,
        name: name.into(),
        vram_mb,
        free_vram_mb: None,
        integrated: false,
        unified: false,
        driver: String::new(),
        device_id: None,
        gfx: None,
    }
}

fn nvidia(name: &str, vram_mb: u64) -> Gpu {
    gpu(GpuVendor::Nvidia, name, vram_mb)
}

fn amd(name: &str, vram_mb: u64) -> Gpu {
    gpu(GpuVendor::Amd, name, vram_mb)
}

fn igpu(vendor: GpuVendor, name: &str) -> Gpu {
    Gpu {
        integrated: true,
        ..gpu(vendor, name, 0)
    }
}

fn with_id(g: Gpu, id: &str) -> Gpu {
    Gpu {
        device_id: Some(id.into()),
        ..g
    }
}

fn list(gpus: &[Gpu]) -> Vec<(&str, u64)> {
    gpus.iter().map(|g| (g.name.as_str(), g.vram_mb)).collect()
}

#[test]
fn an_nvidia_and_an_amd_card_are_both_listed_once() {
    let smi = vec![nvidia("NVIDIA GeForce RTX 4070", 12_282)];
    let platform = vec![amd("AMD Radeon RX 7800 XT", 16_384)];
    let vulkan = vec![
        nvidia("NVIDIA GeForce RTX 4070", 0),
        amd("AMD Radeon RX 7800 XT (RADV NAVI32)", 0),
    ];
    assert_eq!(
        list(&merge_gpus(vec![smi, platform, vulkan])),
        [
            ("NVIDIA GeForce RTX 4070", 12_282),
            ("AMD Radeon RX 7800 XT", 16_384)
        ]
    );
}

#[test]
fn the_same_pci_id_under_another_name_is_one_card_and_fills_in_the_gaps() {
    let first = vec![with_id(amd("AMD Radeon Graphics", 0), "744c")];
    let mut later = with_id(amd("Navi 31 [Radeon RX 7900 XTX]", 24_576), "744c");
    later.free_vram_mb = Some(24_000);
    later.gfx = Some("gfx1100".into());
    let merged = merge_gpus(vec![first, vec![later]]);
    assert_eq!(list(&merged), [("AMD Radeon Graphics", 24_576)]);
    assert_eq!(merged[0].free_vram_mb, Some(24_000));
    assert_eq!(merged[0].gfx.as_deref(), Some("gfx1100"));
}

#[test]
fn two_cards_of_the_same_model_stay_two() {
    let smi = vec![nvidia("RTX 3090", 24_576), nvidia("RTX 3090", 24_576)];
    let registry = vec![
        nvidia("RTX 3090", 24_576),
        nvidia("RTX 3090", 24_576),
        // A driver entry left behind by a card that was taken out.
        nvidia("GTX 1080", 8_192),
    ];
    assert_eq!(
        list(&merge_gpus(vec![smi, registry])),
        [("RTX 3090", 24_576), ("RTX 3090", 24_576)]
    );
}

#[test]
fn a_laptop_lists_its_igpu_and_its_card_but_no_virtual_display() {
    let smi = vec![nvidia("NVIDIA GeForce RTX 4060 Laptop GPU", 8_188)];
    let registry = vec![
        igpu(GpuVendor::Intel, "Intel(R) UHD Graphics"),
        nvidia("NVIDIA GeForce RTX 4060 Laptop GPU", 8_188),
        igpu(GpuVendor::Other, "Remote Display Adapter"),
    ];
    let vulkan = vec![gpu(GpuVendor::Other, "llvmpipe", 0)];
    let merged = merge_gpus(vec![smi, registry, vulkan]);
    assert_eq!(
        list(&merged),
        [
            ("NVIDIA GeForce RTX 4060 Laptop GPU", 8_188),
            ("Intel(R) UHD Graphics", 0)
        ]
    );
    assert_eq!(list(&plan_discrete(&merged)).len(), 1);
}

#[test]
fn an_amd_igpu_and_an_amd_card_are_two_gpus() {
    let platform = vec![igpu(GpuVendor::Amd, "AMD Radeon(TM) Graphics")];
    let vulkan = vec![
        igpu(GpuVendor::Amd, "AMD Radeon Graphics (RADV RAPHAEL)"),
        amd("AMD Radeon RX 7600", 0),
    ];
    assert_eq!(
        list(&merge_gpus(vec![vec![], platform, vulkan])),
        [("AMD Radeon(TM) Graphics", 0), ("AMD Radeon RX 7600", 0)]
    );
}

#[test]
fn machines_without_a_discrete_card_keep_their_one_reading() {
    assert_eq!(merge_gpus(vec![vec![], vec![], vec![]]), []);
    let apple = Gpu {
        unified: true,
        ..gpu(GpuVendor::Apple, "Apple M3", 24_576)
    };
    let merged = merge_gpus(vec![vec![], vec![apple.clone()]]);
    assert_eq!(merged, [apple]);
    assert_eq!(plan_discrete(&merged), []);
}

#[test]
fn a_card_the_os_read_without_memory_becomes_the_discrete_one_vulkan_saw() {
    let platform = vec![igpu(GpuVendor::Intel, "Intel Arc A770")];
    let vulkan = vec![gpu(GpuVendor::Intel, "Intel(R) Arc(TM) A770", 0)];
    let merged = merge_gpus(vec![platform, vulkan]);
    assert_eq!(merged.len(), 1);
    assert!(merged[0].discrete());
}

#[test]
fn a_model_is_planned_on_the_vendor_with_the_most_memory() {
    let gpus = [
        amd("RX 7600", 8_192),
        nvidia("RTX 3060", 12_288),
        amd("RX 7600", 8_192),
        igpu(GpuVendor::Intel, "Intel UHD"),
    ];
    assert_eq!(
        list(&plan_discrete(&gpus)),
        [("RX 7600", 8_192), ("RX 7600", 8_192)]
    );
}

#[test]
fn an_engine_plans_only_on_the_cards_it_can_drive() {
    let gpus = vec![nvidia("RTX 3060", 12_288), amd("RX 7900 XTX", 24_576)];
    let left = |backends: &[Backend]| for_engine(gpus.clone(), backends);
    assert_eq!(
        list(&left(&[Backend::Cuda, Backend::Cpu])),
        [("RTX 3060", 12_288)]
    );
    assert_eq!(
        list(&left(&[Backend::Rocm, Backend::Cpu])),
        [("RX 7900 XTX", 24_576)]
    );
    assert_eq!(left(&[Backend::Vulkan]).len(), 2);
    assert_eq!(left(&[Backend::Cpu]).len(), 2);
}

#[test]
fn one_gpu_keeps_the_biggest_card_and_the_igpu() {
    let gpus = vec![
        nvidia("RTX 3060", 12_288),
        nvidia("RTX 4090", 24_576),
        nvidia("RTX 4090", 24_576),
        amd("RX 7600", 8_192),
        igpu(GpuVendor::Intel, "Intel UHD"),
    ];
    assert_eq!(
        list(&one_discrete(gpus)),
        [("RTX 4090", 24_576), ("Intel UHD", 0)]
    );
}

#[test]
fn free_memory_counts_only_the_planned_cards() {
    let rows = [(24_564, 20_000), (12_288, 11_000), (24_564, 5_000)];
    // The fuller of two equal cards counts, so a plan never overestimates.
    assert_eq!(free_on(&[nvidia("RTX 4090", 24_576)], &rows), Some(5_000));
    assert_eq!(
        free_on(
            &[nvidia("RTX 4090", 24_576), nvidia("RTX 3060", 12_288)],
            &rows
        ),
        Some(16_000)
    );
    assert_eq!(free_on(&[], &rows), Some(36_000));
    assert_eq!(free_on(&[nvidia("RTX 4090", 24_576)], &[]), None);
}

#[test]
fn free_memory_is_shared_by_what_each_card_has_free() {
    let plan = [nvidia("RTX 4090", 24_000), nvidia("RTX 3060", 12_000)];
    // A game holds half of the big card.
    let live = free_per_card(&plan, &[(12_000, 12_000), (24_000, 12_000)]);
    assert_eq!(live, Some(vec![12_000, 12_000]));
    assert_eq!(share_free(&plan, 24_000, live.as_deref()), [12_000, 12_000]);
    // 6,000 MB more comes back when the running model stops.
    assert_eq!(share_free(&plan, 30_000, live.as_deref()), [16_000, 12_000]);
    // A plan told to use less scales both down.
    assert_eq!(share_free(&plan, 12_000, live.as_deref()), [6_000, 6_000]);
    // Without readings it goes by size.
    assert_eq!(share_free(&plan, 24_000, None), [16_000, 8_000]);
    // One card without a reading: no split by readings.
    assert_eq!(free_per_card(&plan, &[(24_000, 12_000)]), None);
    assert_eq!(share_free(&[], 24_000, None), Vec::<u64>::new());
}

#[test]
fn a_busy_twin_keeps_the_pair_to_its_own_free_memory() {
    let plan = [nvidia("RTX 3090", 24_000), nvidia("RTX 3090", 24_000)];
    assert_eq!(
        share_free(&plan, 30_000, Some(&[24_000, 6_000])),
        [6_000, 6_000]
    );
}
