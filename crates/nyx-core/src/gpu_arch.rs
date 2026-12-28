//! Which GPU architecture (`gfx1100`) an AMD card is, from what the kernel
//! reports or the card's PCI id. ROCm engines carry kernels per architecture,
//! so a build that lacks the card's can't use it. Pure parsers.

/// The kernel's `gfx_target_version` (`110001`) as ROCm names it (`gfx1101`):
/// major, two digits of minor, two digits of stepping, the last in hex.
pub fn gfx_from_target_version(v: u32) -> Option<String> {
    let (major, minor, step) = (v / 10_000, v / 100 % 100, v % 100);
    (major > 0 && minor < 16 && step < 16).then(|| format!("gfx{major}{minor:x}{step:x}"))
}

/// The architecture ships only inside processors, so the device is an iGPU
/// whatever memory the BIOS gave it.
pub fn apu_only(gfx: &str) -> bool {
    matches!(
        gfx,
        "gfx902"
            | "gfx909"
            | "gfx90c"
            | "gfx1013"
            | "gfx1033"
            | "gfx1035"
            | "gfx1036"
            | "gfx1103"
            | "gfx1150"
            | "gfx1151"
            | "gfx1152"
            | "gfx1153"
    )
}

/// One GPU node of `/sys/class/kfd/kfd/topology/nodes/N/properties`: its PCI
/// device id and `gfx_target_version`. CPU nodes have neither.
pub fn kfd_node(properties: &str) -> Option<(u32, u32)> {
    let field = |key: &str| -> Option<u32> {
        properties.lines().find_map(|l| {
            let (k, v) = l.split_once(' ')?;
            (k == key).then(|| v.trim().parse().ok())?
        })
    };
    let device = field("device_id").filter(|d| *d != 0)?;
    let version = field("gfx_target_version").filter(|v| *v != 0)?;
    Some((device, version))
}

/// A PCI device id as sysfs writes it (`0x7550`), for ids written as `0x7550`,
/// `7550`, or inside a Windows hardware id (`PCI\VEN_1002&DEV_7550&…`).
pub fn pci_device_id(text: &str) -> Option<String> {
    let low = text.trim().to_ascii_lowercase();
    let hex = match low.split_once("dev_") {
        Some((_, rest)) => rest.get(..4)?,
        None => low.strip_prefix("0x").unwrap_or(&low),
    };
    let id = u32::from_str_radix(hex, 16).ok()?;
    (id != 0 && id <= 0xffff).then(|| format!("0x{id:04x}"))
}

/// The architecture of a Radeon card by PCI device id, for computers whose
/// kernel doesn't report one. Ids as the amdgpu driver lists them.
pub fn gfx_from_pci_id(device: &str) -> Option<&'static str> {
    let id = u32::from_str_radix(pci_device_id(device)?.trim_start_matches("0x"), 16).ok()?;
    Some(match id {
        0x7310 | 0x7312 | 0x7318..=0x731b | 0x731e | 0x731f => "gfx1010",
        0x7360 | 0x7362 => "gfx1011",
        0x7340 | 0x7341 | 0x7347 | 0x734f => "gfx1012",
        0x73a0..=0x73a3 | 0x73a5 | 0x73a8 | 0x73a9 | 0x73ab..=0x73af | 0x73bf => "gfx1030",
        0x73c0 | 0x73c1 | 0x73c3 | 0x73da..=0x73df => "gfx1031",
        0x73e0..=0x73e3 | 0x73e8..=0x73ef | 0x73ff => "gfx1032",
        0x7420..=0x7424 | 0x743f => "gfx1034",
        0x7448..=0x744c | 0x745e => "gfx1100",
        0x7460 | 0x7461 | 0x7470 | 0x747e => "gfx1101",
        0x7480 | 0x7481 | 0x7483 | 0x7487 | 0x7489 | 0x748b | 0x7499 | 0x749f => "gfx1102",
        0x7590 => "gfx1200",
        0x7550 | 0x7551 => "gfx1201",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_versions_read_as_rocm_names() {
        for (v, name) in [
            (120_001, "gfx1201"),
            (110_000, "gfx1100"),
            (110_501, "gfx1151"),
            (100_306, "gfx1036"),
            (90_010, "gfx90a"),
            (90_402, "gfx942"),
        ] {
            assert_eq!(gfx_from_target_version(v).as_deref(), Some(name));
        }
        assert_eq!(gfx_from_target_version(0), None);
        assert_eq!(gfx_from_target_version(99), None);
    }

    #[test]
    fn a_kfd_gpu_node_gives_its_id_and_version_and_a_cpu_node_nothing() {
        let gpu = "cpu_cores_count 0\nsimd_count 128\ngfx_target_version 120001\nvendor_id 4098\ndevice_id 30032\nlocation_id 768\n";
        assert_eq!(kfd_node(gpu), Some((0x7550, 120_001)));
        let cpu =
            "cpu_cores_count 16\nsimd_count 0\ngfx_target_version 0\nvendor_id 0\ndevice_id 0\n";
        assert_eq!(kfd_node(cpu), None);
        assert_eq!(kfd_node(""), None);
    }

    #[test]
    fn device_ids_read_the_same_from_sysfs_and_windows() {
        for text in [
            "0x7550",
            "0x7550\n",
            "7550",
            r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0",
            r"pci\ven_1002&dev_7550",
        ] {
            assert_eq!(pci_device_id(text).as_deref(), Some("0x7550"), "{text}");
        }
        for text in ["", "0x0000", "ROOT\\BasicDisplay", "PCI\\VEN_1002&DEV_7"] {
            assert_eq!(pci_device_id(text), None, "{text}");
        }
    }

    #[test]
    fn known_cards_map_to_their_architecture() {
        for (id, gfx) in [
            ("0x731f", "gfx1010"),
            ("0x73bf", "gfx1030"),
            ("0x73df", "gfx1031"),
            ("0x73ff", "gfx1032"),
            ("0x743f", "gfx1034"),
            ("0x744c", "gfx1100"),
            ("0x747e", "gfx1101"),
            ("0x7480", "gfx1102"),
            ("0x7590", "gfx1200"),
            ("0x7550", "gfx1201"),
        ] {
            assert_eq!(gfx_from_pci_id(id), Some(gfx), "{id}");
        }
        // A Polaris card and an id from nowhere.
        assert_eq!(gfx_from_pci_id("0x67df"), None);
        assert_eq!(gfx_from_pci_id("0xffff"), None);
    }
}
