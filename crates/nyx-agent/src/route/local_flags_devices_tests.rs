use super::*;
#[cfg(unix)]
use crate::route::local_autoconfig as autoconfig;
use crate::route::local_autoconfig::{KvType, Placement};
use crate::route::local_spec::DraftArgs;
use nyx_core::local_draft::{DraftFlags, DraftKind};
#[cfg(unix)]
use nyx_core::local_profile::{CpuInfo, LocalProfile, PowerInfo, Thermal};

const HIP: &str = "Available devices:
  ROCm0: AMD Radeon Graphics (512 MiB, 512 MiB free)
  ROCm1: AMD Radeon RX 9070 XT (16384 MiB, 16128 MiB free)
";
const VK: &str = "Available devices:
  Vulkan0: AMD Radeon(TM) Graphics (512 MiB, 512 MiB free)
  Vulkan1: AMD Radeon RX 9070 XT (16384 MiB, 16128 MiB free)
";
const VK_REVERSED: &str = "Available devices:
  Vulkan0: AMD Radeon RX 9070 XT (16384 MiB, 16128 MiB free)
  Vulkan1: AMD Radeon(TM) Graphics (512 MiB, 512 MiB free)
";

fn gpu(name: &str, vram_mb: u64, integrated: bool) -> Gpu {
    Gpu {
        vendor: GpuVendor::Amd,
        name: name.into(),
        vram_mb,
        free_vram_mb: None,
        integrated,
        unified: false,
        driver: String::new(),
        device_id: None,
        gfx: None,
    }
}

// The hardware probe lists the discrete card first; the engine lists the iGPU first.
fn hybrid_gpus() -> Vec<Gpu> {
    vec![
        gpu("AMD Radeon RX 9070/9070 XT/9070 GRE", 16_384, false),
        gpu("AMD Radeon Graphics", 512, true),
    ]
}

#[cfg(unix)]
fn profile() -> LocalProfile {
    LocalProfile {
        os: "linux",
        arch: "x86_64",
        gpus: hybrid_gpus(),
        cpu: CpuInfo::default(),
        ram_mb: 32_768,
        free_ram_mb: Some(24_000),
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: nyx_core::local_profile::DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

fn launch(backend: Backend, draft: bool) -> LaunchArgs {
    LaunchArgs {
        backend,
        fit: false,
        placement: Placement::Gpu,
        ngl: 32,
        all_layers: 32,
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: None,
        fallback_offload: None,
        ctx: 8192,
        kv: KvType::Q8,
        threads: 8,
        cpu_threads: 8,
        threads_batch: None,
        flash_attn: true,
        load: Default::default(),
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: draft.then(|| {
            Box::new(DraftArgs {
                kind: DraftKind::Simple,
                model: Some(PathBuf::from("/models/draft.gguf")),
                on_gpu: true,
                flags: DraftFlags::default(),
            })
        }),
        cpu_only: false,
        run: Default::default(),
        projector: None,
        batch: None,
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn probe(devices: &str) -> Probe {
    Probe {
        devices: devices.into(),
        ..Probe::default()
    }
}

fn run(
    backend: Backend,
    launch: Option<&LaunchArgs>,
    windows: bool,
    probe: &Probe,
    args: &mut Vec<String>,
    user: &[&str],
) -> DevicePin {
    let gpus = hybrid_gpus();
    let options: BTreeSet<String> = ["--device", "--main-gpu", "--spec-draft-device"]
        .into_iter()
        .map(str::to_string)
        .collect();
    resolve(
        &LaunchContext {
            gpus: &gpus,
            planned: &[],
            launch,
            backend,
            options: &options,
            windows,
        },
        probe,
        args,
        &|k| user.contains(&k),
    )
}

fn env(cmd: &Command) -> Vec<(String, String)> {
    cmd.get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "<removed>".into()),
            )
        })
        .collect()
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn hybrid_hip_launch_uses_engine_order_on_linux_and_windows() {
    let l = launch(Backend::Rocm, false);
    let mut args = strings(&["-m", "/models/chat.gguf"]);
    let pin = run(Backend::Rocm, Some(&l), false, &probe(HIP), &mut args, &[]);
    assert_eq!(
        args,
        strings(&[
            "-m",
            "/models/chat.gguf",
            "--device",
            "ROCm0",
            "--main-gpu",
            "0"
        ])
    );
    let mut cmd = Command::new("llama-server");
    cmd.envs(super::super::hip_visible_env(
        Backend::Rocm,
        &hybrid_gpus(),
        |_| false,
    ));
    pin.apply(&mut cmd);
    assert_eq!(
        env(&cmd),
        pairs(&[("HIP_VISIBLE_DEVICES", "0"), ("ROCR_VISIBLE_DEVICES", "1")])
    );

    let mut args = Vec::new();
    let pin = run(Backend::Rocm, Some(&l), true, &probe(HIP), &mut args, &[]);
    let mut cmd = Command::new("llama-server");
    pin.apply(&mut cmd);
    assert_eq!(
        env(&cmd),
        pairs(&[("HIP_VISIBLE_DEVICES", "1"), ("ROCR_VISIBLE_DEVICES", "1")])
    );
}

#[test]
fn hybrid_hip_falls_back_to_hipinfo_and_matches_memory() {
    let l = launch(Backend::Rocm, false);
    let p = Probe {
        hipinfo: "device#                           0
Name:                             AMD Radeon Graphics
pciBusID:                         120
pciDeviceID:                      0
pciDomainID:                      0
totalGlobalMem:                   0.50 GB
device#                           1
Name:                             AMD Radeon Graphics
pciBusID:                         3
pciDeviceID:                      0
pciDomainID:                      0
totalGlobalMem:                   16.00 GB
"
        .into(),
        pci: vec![
            PciGpu {
                address: "0000:03:00.0".into(),
                vram: 16_384,
                integrated: false,
            },
            PciGpu {
                address: "0000:78:00.0".into(),
                vram: 512,
                integrated: true,
            },
        ],
        ..Probe::default()
    };
    let mut args = Vec::new();
    let pin = run(Backend::Rocm, Some(&l), false, &p, &mut args, &[]);
    assert_eq!(
        pin.env,
        vec![
            ("HIP_VISIBLE_DEVICES", "0".to_string()),
            ("ROCR_VISIBLE_DEVICES", "1".to_string())
        ]
    );
    assert_eq!(args, strings(&["--device", "ROCm0", "--main-gpu", "0"]));

    // No current enumeration: discard the preliminary probe-order pin.
    let mut cmd = Command::new("llama-server");
    cmd.env("HIP_VISIBLE_DEVICES", "0")
        .env("ROCR_VISIBLE_DEVICES", "0");
    let pin = run(
        Backend::Rocm,
        Some(&l),
        false,
        &Probe::default(),
        &mut args,
        &[],
    );
    pin.apply(&mut cmd);
    assert_eq!(
        env(&cmd),
        pairs(&[
            ("HIP_VISIBLE_DEVICES", "<removed>"),
            ("ROCR_VISIBLE_DEVICES", "<removed>")
        ])
    );
    assert!(args.is_empty());
}

#[test]
fn hybrid_hip_preserves_either_user_visibility_setting() {
    let l = launch(Backend::Rocm, false);
    for key in ["HIP_VISIBLE_DEVICES", "ROCR_VISIBLE_DEVICES"] {
        let mut args = strings(&["-m", "/models/chat.gguf"]);
        let pin = run(
            Backend::Rocm,
            Some(&l),
            false,
            &probe(HIP),
            &mut args,
            &[key],
        );
        assert_eq!(pin, DevicePin::default());
        assert_eq!(args, strings(&["-m", "/models/chat.gguf"]));
        assert!(
            super::super::hip_visible_env(Backend::Rocm, &hybrid_gpus(), |k| k == key).is_empty()
        );
    }
}

#[test]
fn hybrid_vulkan_replaces_a_stale_device_and_uses_pci_identity() {
    let mut l = launch(Backend::Vulkan, false);
    l.device = Some("Vulkan1".into());
    let mut args = strings(&["--device", "Vulkan1", "--main-gpu", "1"]);
    let pin = run(
        Backend::Vulkan,
        Some(&l),
        false,
        &probe(VK_REVERSED),
        &mut args,
        &[],
    );
    assert_eq!(args, strings(&["--device", "Vulkan0", "--main-gpu", "0"]));
    assert!(pin.env.is_empty());

    let p = Probe {
        devices: "Available devices:
  Vulkan0: AMD Radeon GPU 0000:78:00.0 (16384 MiB, 16000 MiB free)
  Vulkan1: AMD Radeon GPU 0000:03:00.0 (16384 MiB, 16000 MiB free)
"
        .into(),
        pci: vec![
            PciGpu {
                address: "0000:78:00.0".into(),
                vram: 512,
                integrated: true,
            },
            PciGpu {
                address: "0000:03:00.0".into(),
                vram: 16_384,
                integrated: false,
            },
        ],
        ..Probe::default()
    };
    run(Backend::Vulkan, Some(&l), false, &p, &mut args, &[]);
    assert_eq!(args, strings(&["--device", "Vulkan1", "--main-gpu", "0"]));
}

#[test]
fn hybrid_vulkan_empty_list_sets_visibility_from_vulkaninfo() {
    let l = launch(Backend::Vulkan, false);
    let p = Probe {
        vulkaninfo: "Devices:
========
GPU0:
        deviceType        = PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU
        deviceName        = AMD Radeon Graphics (RADV RAPHAEL_MENDOCINO)
GPU1:
        deviceType        = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU
        deviceName        = AMD Radeon RX 9070 XT (RADV GFX1201)
GPU2:
        deviceType        = PHYSICAL_DEVICE_TYPE_CPU
        deviceName        = llvmpipe (LLVM 19.1.7, 256 bits)
"
        .into(),
        ..Probe::default()
    };
    let mut args = strings(&["--device", "Vulkan7"]);
    let pin = run(Backend::Vulkan, Some(&l), false, &p, &mut args, &[]);
    assert_eq!(pin.env, vec![("GGML_VK_VISIBLE_DEVICES", "1".to_string())]);
    assert_eq!(args, strings(&["--device", "Vulkan0", "--main-gpu", "0"]));

    let pin = run(
        Backend::Vulkan,
        Some(&l),
        false,
        &Probe::default(),
        &mut args,
        &[],
    );
    assert!(pin.env.is_empty());
    assert!(args.is_empty(), "{args:?}");
}

#[test]
fn hybrid_unplanned_fallbacks_pin_only_when_multiple_gpus_are_visible() {
    let mut args = strings(&["-m", "/models/chat.gguf"]);
    let pin = run(Backend::Rocm, None, false, &probe(HIP), &mut args, &[]);
    assert_eq!(
        pin.env,
        vec![
            ("HIP_VISIBLE_DEVICES", "0".to_string()),
            ("ROCR_VISIBLE_DEVICES", "1".to_string())
        ]
    );
    assert_eq!(
        args,
        strings(&[
            "-m",
            "/models/chat.gguf",
            "--device",
            "ROCm0",
            "--main-gpu",
            "0"
        ])
    );

    let mut args = strings(&["-m", "/models/chat.gguf"]);
    run(Backend::Vulkan, None, false, &probe(VK), &mut args, &[]);
    assert_eq!(
        args,
        strings(&[
            "-m",
            "/models/chat.gguf",
            "--device",
            "Vulkan1",
            "--main-gpu",
            "0"
        ])
    );

    for (backend, single) in [
        (
            Backend::Rocm,
            "  ROCm0: AMD Radeon RX 9070 XT (16384 MiB, 16128 MiB free)\n",
        ),
        (
            Backend::Vulkan,
            "  Vulkan0: AMD Radeon RX 9070 XT (16384 MiB, 16128 MiB free)\n",
        ),
    ] {
        let mut args = strings(&["-m", "/models/chat.gguf"]);
        let pin = run(backend, None, false, &probe(single), &mut args, &[]);
        assert!(pin.env.is_empty());
        assert_eq!(args, strings(&["-m", "/models/chat.gguf"]));
    }

    let mut cpu = launch(Backend::Vulkan, false);
    cpu.cpu_only = true;
    let mut args = strings(&["--device", "none"]);
    let pin = run(
        Backend::Vulkan,
        Some(&cpu),
        false,
        &probe(VK),
        &mut args,
        &[],
    );
    assert!(pin.env.is_empty());
    assert_eq!(args, strings(&["--device", "none"]));
}

#[test]
fn hybrid_draft_and_router_children_inherit_discrete_device_pins() {
    let dir = crate::harness::test_dir("hybrid-draft");
    std::fs::create_dir_all(&dir).unwrap();
    for (backend, devices, device) in [
        (Backend::Rocm, HIP, "ROCm0"),
        (Backend::Vulkan, VK, "Vulkan1"),
    ] {
        let mut l = launch(backend, true);
        if backend == Backend::Vulkan {
            l.device = Some("Vulkan9".into());
        }
        let mut args = Vec::new();
        run(backend, Some(&l), false, &probe(devices), &mut args, &[]);
        assert_eq!(
            args,
            strings(&[
                "--device",
                device,
                "--main-gpu",
                "0",
                "--spec-draft-device",
                device
            ])
        );

        let path = dir.join("preset.ini");
        std::fs::write(
            &path,
            "[chat]\nmodel = /models/chat.gguf\nmodel-draft = /models/draft.gguf\ndevice = Vulkan9\n\n[embed]\nmodel = /models/embed.gguf\ndevice = none\n",
        )
        .unwrap();
        let mut args = vec!["--models-preset".into(), path.display().to_string()];
        let pin = run(backend, Some(&l), false, &probe(devices), &mut args, &[]);
        assert_eq!(
            args,
            vec!["--models-preset".to_string(), path.display().to_string()]
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!(
                "[chat]\ndevice = {device}\nmain-gpu = 0\nspec-draft-device = {device}\nmodel = /models/chat.gguf\nmodel-draft = /models/draft.gguf\n\n[embed]\nmodel = /models/embed.gguf\ndevice = none\n"
            )
        );
        let mut cmd = Command::new("llama-server");
        crate::route::local_sidecar::apply_launch_env(&mut cmd, Some(&l), false);
        pin.apply(&mut cmd);
        if backend == Backend::Rocm {
            assert_eq!(
                env(&cmd),
                pairs(&[("HIP_VISIBLE_DEVICES", "0"), ("ROCR_VISIBLE_DEVICES", "1")])
            );
        } else {
            assert!(env(&cmd).is_empty());
        }

        l.draft.as_mut().unwrap().on_gpu = false;
        let mut args = Vec::new();
        run(backend, Some(&l), false, &probe(devices), &mut args, &[]);
        assert_eq!(args, strings(&["--device", device, "--main-gpu", "0"]));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn hybrid_launch_rereads_the_engine_devices_and_saves_stable_identity() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let _one = autoconfig::tests::LIVE_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = crate::harness::test_dir("hybrid-fresh-launch");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let binary = dir.join("llama-server");
    std::fs::write(
        &binary,
        "#!/bin/sh\ncat \"$(dirname \"$0\")/devices.txt\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("devices.txt"), VK).unwrap();

    autoconfig::set_profile(profile(), dir.clone());
    let mut l = launch(Backend::Vulkan, false);
    l.device = Some("Vulkan1".into());
    let options: BTreeSet<String> = ["--device".to_string(), "--main-gpu".to_string()].into();
    let cached = super::super::list_devices_text(&binary);
    assert_eq!(cached.as_ref(), VK);

    let mut args = l.to_args();
    autoconfig::pin_launch(&binary, &mut args, Some(&l), false, &options);
    assert_eq!(arg_value(&args, "--device"), Some("Vulkan1"));

    std::fs::write(dir.join("devices.txt"), VK_REVERSED).unwrap();
    let mut args = l.to_args();
    autoconfig::pin_launch(&binary, &mut args, Some(&l), false, &options);
    assert_eq!(arg_value(&args, "--device"), Some("Vulkan0"));
    assert_eq!(arg_value(&args, "--main-gpu"), Some("0"));

    let mut args = Vec::new();
    autoconfig::pin_launch(&binary, &mut args, None, false, &options);
    assert_eq!(args, strings(&["--device", "Vulkan0", "--main-gpu", "0"]));

    let mut args = strings(&["--device", "none"]);
    autoconfig::pin_launch(&binary, &mut args, None, true, &options);
    assert_eq!(args, strings(&["--device", "none"]));
    autoconfig::forget_profile();

    let drm = dir.join("drm");
    for (card, address, device, bytes) in [
        ("card0", "0000:78:00.0", "0x164e", 536_870_912u64),
        ("card1", "0000:03:00.0", "0x7550", 17_179_869_184u64),
    ] {
        let pci = dir.join("pci").join(address);
        std::fs::create_dir_all(&pci).unwrap();
        std::fs::create_dir_all(drm.join(card)).unwrap();
        std::fs::write(pci.join("vendor"), "0x1002\n").unwrap();
        std::fs::write(pci.join("device"), device).unwrap();
        std::fs::write(pci.join("mem_info_vram_total"), bytes.to_string()).unwrap();
        symlink(&pci, drm.join(card).join("device")).unwrap();
    }
    assert_eq!(
        read_pci(&drm),
        vec![
            PciGpu {
                address: "0000:03:00.0".into(),
                vram: 16_384,
                integrated: false
            },
            PciGpu {
                address: "0000:78:00.0".into(),
                vram: 512,
                integrated: true
            },
        ]
    );

    let mut p = profile();
    let first = stable_device_identity(&p);
    assert!(first.starts_with("AMD Radeon RX 9070/9070 XT/9070 GRE"));
    assert!(!first.contains("Vulkan"));
    p.gpus.reverse();
    assert_eq!(stable_device_identity(&p), first);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn hybrid_sidecar_process_receives_pins_for_planned_fallback_and_router_starts() {
    use std::os::unix::fs::PermissionsExt;

    let _one = autoconfig::tests::LIVE_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = crate::harness::test_dir("hybrid-sidecar-process");
    let _ = std::fs::remove_dir_all(&dir);
    let models = dir.join("models");
    std::fs::create_dir_all(models.join("chat")).unwrap();
    let binary = dir.join("llama-server");
    let model = models.join("chat").join("chat.gguf");
    std::fs::write(&model, autoconfig::tests::tiny_gguf()).unwrap();
    std::fs::write(
        &binary,
        r#"#!/bin/sh
d=$(dirname "$0")
case "$1" in
--help)
  echo '-dev, --device <dev>'
  echo '-mg, --main-gpu INDEX'
  echo '--spec-draft-device <dev>'
  echo '--models-preset PATH'
  exit 0;;
--list-devices)
  cat "$d/devices.txt"
  exit 0;;
esac
{
  echo "HIP=${HIP_VISIBLE_DEVICES-unset}"
  echo "ROCR=${ROCR_VISIBLE_DEVICES-unset}"
  for a in "$@"; do echo "$a"; done
  if [ "$1" = "--models-preset" ]; then cat "$2"; fi
} > "$d/captured.tmp"
mv "$d/captured.tmp" "$d/captured.txt"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    autoconfig::set_profile(profile(), dir.clone());

    let start = |l: Option<&LaunchArgs>, router: bool| -> String {
        let _ = std::fs::remove_file(dir.join("captured.txt"));
        assert!(crate::route::local_sidecar::spawn_and_wait_for_test(
            &binary, &model, l, router
        ));
        std::fs::read_to_string(dir.join("captured.txt")).unwrap()
    };

    std::fs::write(dir.join("devices.txt"), HIP).unwrap();
    let hip = launch(Backend::Rocm, true);
    let out = start(Some(&hip), false);
    assert!(out.starts_with("HIP=0\nROCR=1\n"), "{out}");
    assert!(
        out.contains("--device\nROCm0\n--main-gpu\n0\n--spec-draft-device\nROCm0\n"),
        "{out}"
    );
    let out = start(None, false);
    assert!(out.starts_with("HIP=0\nROCR=1\n"), "{out}");
    assert!(out.contains("--device\nROCm0\n--main-gpu\n0\n"), "{out}");

    std::fs::write(dir.join("devices.txt"), VK).unwrap();
    let mut vk = launch(Backend::Vulkan, true);
    vk.device = Some("Vulkan9".into());
    let out = start(Some(&vk), false);
    assert!(out.starts_with("HIP=unset\nROCR=unset\n"), "{out}");
    assert!(
        out.contains("--device\nVulkan1\n--main-gpu\n0\n--spec-draft-device\nVulkan1\n"),
        "{out}"
    );
    let out = start(None, false);
    assert!(out.contains("--device\nVulkan1\n--main-gpu\n0\n"), "{out}");

    std::fs::create_dir_all(models.join("nomic-embed")).unwrap();
    std::fs::write(models.join("nomic-embed").join("nomic-embed.gguf"), b"GGUF").unwrap();
    std::fs::write(dir.join("devices.txt"), VK_REVERSED).unwrap();
    let out = start(Some(&vk), true);
    assert!(out.contains("--models-preset\n"), "{out}");
    let (chat, embed) = out.split_once("[embed]\n").unwrap();
    assert!(
        chat.contains("device = Vulkan0\nmain-gpu = 0\nspec-draft-device = Vulkan0\n"),
        "{out}"
    );
    assert!(!embed.contains("Vulkan"), "{out}");

    std::fs::write(dir.join("devices.txt"), HIP).unwrap();
    let out = start(Some(&hip), true);
    assert!(out.starts_with("HIP=0\nROCR=1\n"), "{out}");
    assert!(
        out.contains("device = ROCm0\nmain-gpu = 0\nspec-draft-device = ROCm0\n"),
        "{out}"
    );

    autoconfig::forget_profile();
    let _ = std::fs::remove_dir_all(dir);
}

fn card(vendor: GpuVendor, name: &str, vram_mb: u64) -> Gpu {
    Gpu {
        vendor,
        ..gpu(name, vram_mb, false)
    }
}

/// The args and environment of a launch sized for `planned` with `split`.
fn multi(
    backend: Backend,
    gpus: &[Gpu],
    planned: &[Gpu],
    split: Option<Vec<u64>>,
    probe: &Probe,
    user: &[&str],
) -> (Vec<String>, Vec<(&'static str, String)>) {
    let mut l = launch(backend, false);
    l.tensor_split = split;
    let mut args = Vec::new();
    if let Some(s) = &l.tensor_split {
        let s: Vec<String> = s.iter().map(u64::to_string).collect();
        args = strings(&["--split-mode", "layer", "--tensor-split", &s.join(",")]);
    }
    let options = ["--device", "--main-gpu"].map(str::to_string).into();
    let pin = resolve(
        &LaunchContext {
            gpus,
            planned,
            launch: Some(&l),
            backend,
            options: &options,
            windows: false,
        },
        probe,
        &mut args,
        &|k| user.contains(&k),
    );
    (args, pin.env)
}

fn two_nvidia() -> Vec<Gpu> {
    vec![
        card(GpuVendor::Nvidia, "NVIDIA GeForce RTX 3060", 12_288),
        card(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4090", 24_564),
    ]
}

// CUDA lists the fastest card first, `nvidia-smi` goes by slot.
const CUDA_TWO: &str = "Available devices:
  CUDA0: NVIDIA GeForce RTX 4090 (24564 MiB, 24000 MiB free)
  CUDA1: NVIDIA GeForce RTX 3060 (12288 MiB, 12000 MiB free)
";

#[test]
fn a_cuda_split_follows_the_engines_card_order() {
    let g = two_nvidia();
    let split = Some(vec![12_000, 24_000]);
    let (args, env) = multi(Backend::Cuda, &g, &g, split.clone(), &probe(CUDA_TWO), &[]);
    let v = |f: &str| arg_value(&args, f);
    assert_eq!(v("--tensor-split"), Some("24000,12000"), "{args:?}");
    assert_eq!(v("--device"), Some("CUDA0,CUDA1"));
    assert_eq!(v("--main-gpu"), Some("0"));
    assert_eq!(env, []);

    // Without the engine's list the order is unknown, so it divides itself.
    let (args, _) = multi(Backend::Cuda, &g, &g, split.clone(), &probe(""), &[]);
    assert_eq!(args, strings(&[]));

    // The user's own split or device list wins.
    for name in ["LLAMA_ARG_TENSOR_SPLIT", "LLAMA_ARG_DEVICE"] {
        let (args, _) = multi(
            Backend::Cuda,
            &g,
            &g,
            split.clone(),
            &probe(CUDA_TWO),
            &[name],
        );
        assert!(!args.iter().any(|a| a == "--tensor-split"), "{name}");
    }
}

#[test]
fn a_model_kept_on_one_card_is_pinned_to_it() {
    let g = two_nvidia();
    let (args, _) = multi(Backend::Cuda, &g, &g[1..], None, &probe(CUDA_TWO), &[]);
    assert_eq!(args, strings(&["--device", "CUDA0", "--main-gpu", "0"]));
}

#[test]
fn a_vulkan_split_uses_both_cards_and_leaves_the_igpu_out() {
    let g = vec![
        card(GpuVendor::Amd, "AMD Radeon RX 7900 XTX", 24_576),
        card(GpuVendor::Amd, "AMD Radeon RX 7600", 8_192),
        gpu("AMD Radeon Graphics", 512, true),
    ];
    let vk = "Available devices:
  Vulkan0: AMD Radeon(TM) Graphics (512 MiB, 512 MiB free)
  Vulkan1: AMD Radeon RX 7600 (8192 MiB, 8000 MiB free)
  Vulkan2: AMD Radeon RX 7900 XTX (24576 MiB, 24000 MiB free)
";
    let split = Some(vec![24_000, 8_000]);
    let (args, env) = multi(Backend::Vulkan, &g, &g[..2], split, &probe(vk), &[]);
    let v = |f: &str| arg_value(&args, f);
    assert_eq!(v("--device"), Some("Vulkan1,Vulkan2"), "{args:?}");
    assert_eq!(v("--tensor-split"), Some("8000,24000"));
    assert_eq!(v("--main-gpu"), Some("1"));
    assert_eq!(env, []);
}

#[test]
fn vulkan_on_mixed_makers_stays_on_the_planned_card() {
    // Equal memory, so only the maker tells them apart.
    let g = vec![
        card(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4080", 16_384),
        card(GpuVendor::Amd, "AMD Radeon RX 7800 XT", 16_384),
    ];
    let vk = "Available devices:
  Vulkan0: AMD Radeon Pro (16384 MiB, 16000 MiB free)
  Vulkan1: NVIDIA GeForce RTX 4080 (16384 MiB, 16000 MiB free)
";
    let (args, _) = multi(Backend::Vulkan, &g, &g[..1], None, &probe(vk), &[]);
    assert_eq!(arg_value(&args, "--device"), Some("Vulkan1"), "{args:?}");
}

#[test]
fn a_split_card_the_engine_does_not_list_drops_the_split() {
    let g = two_nvidia();
    let one = "Available devices:
  CUDA0: NVIDIA GeForce RTX 4090 (24564 MiB, 24000 MiB free)
";
    let split = Some(vec![12_000, 24_000]);
    let (args, _) = multi(Backend::Cuda, &g, &g, split, &probe(one), &[]);
    assert_eq!(args, strings(&["--device", "CUDA0", "--main-gpu", "0"]));
}

#[test]
fn a_cuda_engine_that_also_has_vulkan_leaves_the_other_makers_card_out() {
    let g = vec![
        card(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4080", 16_384),
        card(GpuVendor::Amd, "AMD Radeon RX 7600", 8_192),
    ];
    let both = "Available devices:
  CUDA0: NVIDIA GeForce RTX 4080 (16384 MiB, 16000 MiB free)
  Vulkan0: NVIDIA GeForce RTX 4080 (16384 MiB, 16000 MiB free)
  Vulkan1: AMD Radeon RX 7600 (8192 MiB, 8000 MiB free)
";
    let (args, _) = multi(Backend::Cuda, &g, &g[..1], None, &probe(both), &[]);
    assert_eq!(args, strings(&["--device", "CUDA0", "--main-gpu", "0"]));
}
