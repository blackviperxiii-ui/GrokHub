//! Resolve the discrete GPU immediately before each engine launch. Device
//! indices are only passed to that process; saved records use names and PCI addresses.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use nyx_core::local_profile::{Backend, Gpu, GpuVendor};

use super::super::local_autoconfig::LaunchArgs;
use super::{norm_tokens, parsed_vram_mib};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Device {
    pub id: String,
    pub index: u32,
    pub desc: String,
    pub vram: u64,
    pub pci: Option<String>,
    pub integrated: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PciGpu {
    pub address: String,
    pub vram: u64,
    pub integrated: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Probe {
    pub devices: String,
    pub hipinfo: String,
    pub vulkaninfo: String,
    pub pci: Vec<PciGpu>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DevicePin {
    pub env: Vec<(&'static str, String)>,
    clear_hip: bool,
}

impl DevicePin {
    pub fn apply(&self, cmd: &mut Command) {
        if self.clear_hip {
            // Remove the preliminary automatic pin; user-set variables never
            // reach this branch.
            for key in ["HIP_VISIBLE_DEVICES", "ROCR_VISIBLE_DEVICES"] {
                if cmd.get_envs().any(|(k, v)| k == key && v.is_some()) {
                    cmd.env_remove(key);
                }
            }
        }
        cmd.envs(self.env.iter().map(|(k, v)| (*k, v.as_str())));
    }
}

fn is_pci(s: &str) -> bool {
    let Some((domain, rest)) = s.split_once(':') else {
        return false;
    };
    let Some((bus, rest)) = rest.split_once(':') else {
        return false;
    };
    let Some((dev, func)) = rest.split_once('.') else {
        return false;
    };
    (4..=8).contains(&domain.len())
        && bus.len() == 2
        && dev.len() == 2
        && (1..=2).contains(&func.len())
        && [domain, bus, dev, func]
            .iter()
            .all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn pci_in(s: &str) -> Option<String> {
    s.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | '='))
        .find(|t| is_pci(t))
        .map(str::to_ascii_lowercase)
}

pub(crate) fn parse_devices(output: &str) -> Vec<Device> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Some((id, desc)) = line.trim().split_once(':') else {
            continue;
        };
        let id = id.trim();
        let lower = id.to_ascii_lowercase();
        for prefix in ["vulkan", "rocm", "hip", "cuda"] {
            if let Some(n) = lower.strip_prefix(prefix)
                && !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit())
                && let Ok(index) = n.parse::<u32>()
            {
                let desc = desc.trim();
                out.push(Device {
                    id: id.to_string(),
                    index,
                    desc: desc.to_string(),
                    vram: parsed_vram_mib(desc),
                    pci: pci_in(desc),
                    integrated: None,
                });
                break;
            }
        }
    }
    out
}

fn backend_devices(devices: &[Device], backend: Backend) -> Vec<Device> {
    devices
        .iter()
        .filter(|d| {
            let id = d.id.to_ascii_lowercase();
            match backend {
                Backend::Rocm => id.starts_with("rocm") || id.starts_with("hip"),
                Backend::Vulkan => id.starts_with("vulkan"),
                Backend::Cuda => id.starts_with("cuda"),
                Backend::Metal | Backend::Sycl | Backend::Cpu => false,
            }
        })
        .cloned()
        .collect()
}

/// `hipinfo`: one `device# N` block per HIP device.
pub(crate) fn parse_hipinfo(output: &str) -> Vec<Device> {
    let mut out: Vec<Device> = Vec::new();
    let mut bus: [Option<u32>; 3] = [None; 3];
    fn finish(out: &mut [Device], bus: &mut [Option<u32>; 3]) {
        if let (Some(d), [Some(domain), Some(b), Some(dev)]) = (out.last_mut(), *bus) {
            d.pci = Some(format!("{domain:04x}:{b:02x}:{dev:02x}.0"));
        }
        *bus = [None; 3];
    }
    for line in output.lines() {
        let line = line.trim();
        if let Some(n) = line.strip_prefix("device#") {
            finish(&mut out, &mut bus);
            if let Ok(index) = n.trim().parse::<u32>() {
                out.push(Device {
                    id: format!("ROCm{index}"),
                    index,
                    ..Device::default()
                });
            }
            continue;
        }
        let Some(d) = out.last_mut() else {
            continue;
        };
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "Name" => d.desc = v.to_string(),
            "pciDomainID" => bus[0] = v.parse().ok(),
            "pciBusID" => bus[1] = v.parse().ok(),
            "pciDeviceID" => bus[2] = v.parse().ok(),
            "integrated" => d.integrated = Some(v == "1" || v.eq_ignore_ascii_case("yes")),
            "totalGlobalMem" => {
                let mut parts = v.split_whitespace();
                let n = parts
                    .next()
                    .and_then(|n| n.parse::<f64>().ok())
                    .unwrap_or(0.0);
                d.vram = match parts.next().unwrap_or("") {
                    "GB" | "GiB" => (n * 1024.0).round() as u64,
                    "MB" | "MiB" => n.round() as u64,
                    "KB" | "KiB" => (n / 1024.0).round() as u64,
                    _ => (n / (1024.0 * 1024.0)).round() as u64,
                };
            }
            _ => {}
        }
    }
    finish(&mut out, &mut bus);
    out
}

/// `vulkaninfo --summary`: `GPU<n>` is the raw index `GGML_VK_VISIBLE_DEVICES` takes.
pub(crate) fn parse_vulkaninfo(output: &str) -> Vec<Device> {
    let mut out: Vec<Device> = Vec::new();
    let mut in_gpu = false;
    for line in output.lines() {
        let line = line.trim();
        if let Some(n) = line.strip_prefix("GPU").and_then(|s| s.strip_suffix(':')) {
            if let Ok(index) = n.parse::<u32>() {
                out.push(Device {
                    id: format!("Vulkan{index}"),
                    index,
                    ..Device::default()
                });
                in_gpu = true;
                continue;
            }
        }
        if !in_gpu {
            continue;
        }
        let Some(d) = out.last_mut() else {
            continue;
        };
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "deviceName" => d.desc = v.to_string(),
            "deviceType" => {
                if v.contains("INTEGRATED") {
                    d.integrated = Some(true);
                } else if v.contains("DISCRETE") {
                    d.integrated = Some(false);
                } else if v.contains("CPU") {
                    d.desc = format!("{} llvmpipe", d.desc);
                    d.integrated = Some(true);
                }
            }
            _ => {}
        }
    }
    out
}

/// AMD display devices and their PCI addresses from Linux DRM.
pub(crate) fn read_pci(root: &Path) -> Vec<PciGpu> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(n) = name.strip_prefix("card") else {
            continue;
        };
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let dev = e.path().join("device");
        let read = |f: &str| {
            std::fs::read_to_string(dev.join(f))
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        };
        if GpuVendor::from_pci_id(&read("vendor")) != GpuVendor::Amd {
            continue;
        }
        let Ok(real) = std::fs::canonicalize(&dev) else {
            continue;
        };
        let Some(address) = real
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| is_pci(s))
        else {
            continue;
        };
        let vram = read("mem_info_vram_total").parse::<u64>().unwrap_or(0) / (1024 * 1024);
        let integrated = nyx_core::local_profile::amd_apu_codename(&read("device")).is_some()
            || (vram > 0 && vram < nyx_core::local_profile::APU_CARVEOUT_MAX_MB);
        out.push(PciGpu {
            address: address.to_ascii_lowercase(),
            vram,
            integrated,
        });
    }
    out.sort_by(|a, b| a.address.cmp(&b.address));
    out
}

fn host_pci() -> Vec<PciGpu> {
    if cfg!(target_os = "linux") {
        read_pci(Path::new("/sys/class/drm"))
    } else {
        Vec::new()
    }
}

fn software(d: &Device) -> bool {
    let n = d.desc.to_ascii_lowercase();
    n.contains("llvmpipe") || n.contains("lavapipe") || n.contains("swiftshader")
}

fn integrated_name(desc: &str) -> bool {
    let n = desc.to_ascii_lowercase();
    n.contains("radeon graphics")
        || n.contains("radeon(tm) graphics")
        || n.contains("radeon igpu")
        || n.contains("integrated")
        || [
            "raphael",
            "granite ridge",
            "gfx1036",
            "gfx1103",
            "gfx1150",
            "gfx1151",
            "gfx90c",
        ]
        .iter()
        .any(|s| n.contains(s))
        || n.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| {
            t.len() == 4
                && t.ends_with('m')
                && t.as_bytes()[..3].iter().all(u8::is_ascii_digit)
                && n.contains("radeon")
        })
}

fn close_vram(a: u64, b: u64) -> bool {
    a > 0 && b > 0 && a.abs_diff(b) <= (b / 5).max(256)
}

fn name_matches(desc: &str, gpu: &Gpu) -> bool {
    let g = norm_tokens(&gpu.name);
    let d = norm_tokens(desc);
    if g.is_empty() || d.is_empty() {
        return false;
    }
    let generic = g.iter().all(|t| {
        matches!(
            t.as_str(),
            "amd" | "radeon" | "gpu" | "graphics" | "igpu" | "advanced" | "micro" | "devices"
        )
    });
    if generic {
        return false;
    }
    let models: Vec<&String> = g
        .iter()
        .filter(|t| t.bytes().any(|b| b.is_ascii_digit()))
        .collect();
    if !models.is_empty() {
        return models.iter().any(|t| d.contains(t))
            && (models.iter().all(|t| d.contains(t)) || gpu.name.contains('/'));
    }
    g.iter().all(|t| d.contains(t))
}

/// The engine names another maker than `gpu`'s, so equal memory is no match.
fn other_vendor(d: &Device, gpu: &Gpu) -> bool {
    let named = GpuVendor::from_name(&d.desc);
    named != GpuVendor::Other && gpu.vendor != GpuVendor::Other && named != gpu.vendor
}

/// The engine lists a discrete card the launch wasn't sized for.
fn lists_unplanned(ctx: &LaunchContext<'_>, devices: &[Device], pci: &[PciGpu]) -> bool {
    let cards = devices
        .iter()
        .filter(|d| !software(d) && !is_integrated(d, ctx.gpus, pci))
        .count();
    !ctx.planned.is_empty() && cards > ctx.planned.len()
}

fn is_integrated(d: &Device, gpus: &[Gpu], pci: &[PciGpu]) -> bool {
    if let Some(addr) = &d.pci
        && let Some(p) = pci.iter().find(|p| &p.address == addr)
    {
        return p.integrated;
    }
    if let Some(i) = d.integrated {
        return i;
    }
    if integrated_name(&d.desc) {
        return true;
    }
    gpus.iter()
        .any(|g| g.integrated && name_matches(&d.desc, g))
        && !gpus
            .iter()
            .any(|g| g.discrete() && name_matches(&d.desc, g))
}

/// Match each discrete card to the engine's own enumeration by PCI address,
/// then name, then VRAM. The profile's probe order is never an engine index.
///
/// `planned` are the cards the launch was sized for; empty looks for every
/// discrete one. Each match comes with its place in `planned`.
fn select_discrete(
    gpus: &[Gpu],
    planned: &[Gpu],
    devices: &[Device],
    pci: &[PciGpu],
    amd_only: bool,
) -> Vec<(Device, Option<usize>)> {
    let candidates: Vec<&Device> = devices
        .iter()
        .filter(|d| !software(d) && !is_integrated(d, gpus, pci))
        .collect();
    let pool = if planned.is_empty() { gpus } else { planned };
    let mut wanted: Vec<(usize, &Gpu)> = pool
        .iter()
        .enumerate()
        .filter(|(_, g)| g.discrete() && (!amd_only || g.vendor == GpuVendor::Amd))
        .collect();
    wanted.sort_by_key(|(_, g)| std::cmp::Reverse(g.vram_mb));
    let mut chosen: Vec<(Device, Option<usize>)> = Vec::new();

    for (place, g) in &wanted {
        let free: Vec<&Device> = candidates
            .iter()
            .copied()
            .filter(|d| !chosen.iter().any(|(c, _)| c.id == d.id))
            .filter(|d| !other_vendor(d, g))
            .collect();
        let pci_match = free.iter().copied().find(|d| {
            d.pci.as_ref().is_some_and(|addr| {
                pci.iter().any(|p| {
                    &p.address == addr
                        && !p.integrated
                        && (close_vram(p.vram, g.vram_mb) || name_matches(&d.desc, g))
                })
            }) && (name_matches(&d.desc, g) || close_vram(d.vram, g.vram_mb))
        });
        let named = free
            .iter()
            .copied()
            .filter(|d| name_matches(&d.desc, g))
            .min_by_key(|d| {
                if d.vram > 0 && g.vram_mb > 0 {
                    d.vram.abs_diff(g.vram_mb)
                } else {
                    u64::MAX
                }
            });
        let memory: Vec<&Device> = free
            .iter()
            .copied()
            .filter(|d| close_vram(d.vram, g.vram_mb))
            .collect();
        let by_memory = memory
            .iter()
            .copied()
            .min_by_key(|d| d.vram.abs_diff(g.vram_mb));
        if let Some(d) = pci_match.or(named).or(by_memory) {
            chosen.push((d.clone(), (!planned.is_empty()).then_some(*place)));
        }
    }

    // No hardware profile, or a profile whose names and memory differ from
    // the engine's: use the remaining discrete device with the most memory.
    if chosen.is_empty() && (gpus.is_empty() || !wanted.is_empty()) {
        let mut rest: Vec<Device> = candidates
            .into_iter()
            .filter(|d| {
                !amd_only
                    || matches!(
                        GpuVendor::from_name(&d.desc),
                        GpuVendor::Amd | GpuVendor::Other
                    )
            })
            .cloned()
            .collect();
        rest.sort_by_key(|d| std::cmp::Reverse(d.vram));
        if amd_only && gpus.is_empty() {
            chosen = rest.into_iter().map(|d| (d, None)).collect();
        } else if let Some(d) = rest.into_iter().next() {
            chosen.push((d, None));
        }
    }
    chosen
}

fn hybrid(gpus: &[Gpu], devices: &[Device], pci: &[PciGpu]) -> bool {
    let profile_hybrid = gpus.iter().any(|g| g.integrated) && gpus.iter().any(Gpu::discrete);
    let engine_hybrid = devices
        .iter()
        .any(|d| !software(d) && is_integrated(d, gpus, pci))
        && devices
            .iter()
            .any(|d| !software(d) && !is_integrated(d, gpus, pci));
    profile_hybrid || engine_hybrid
}

/// HIP and ROCR visibility for the selected physical indices.
/// On Linux ROCR filters first, so HIP sees the remaining devices renumbered
/// from zero. Windows uses HIP's original indices.
pub(crate) fn hip_pin_env(indices: &[u32], windows: bool) -> Vec<(&'static str, String)> {
    if indices.is_empty() {
        return Vec::new();
    }
    let join = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let physical = join(indices);
    let hip = if windows {
        physical.clone()
    } else {
        (0..indices.len())
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    vec![
        ("HIP_VISIBLE_DEVICES", hip),
        ("ROCR_VISIBLE_DEVICES", physical),
    ]
}

fn remove_options(args: &mut Vec<String>, names: &[&str]) {
    let mut i = 0;
    while i < args.len() {
        if names.contains(&args[i].as_str()) {
            args.remove(i);
            if i < args.len() {
                args.remove(i);
            }
        } else if names
            .iter()
            .any(|n| args[i].strip_prefix(n).is_some_and(|r| r.starts_with('=')))
        {
            args.remove(i);
        } else {
            i += 1;
        }
    }
}

fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].as_str())
}

/// Update only the router chat child, which also runs its draft model.
/// The embedding child's CPU placement stays as written.
pub(crate) fn rewrite_router_preset(text: &str, pins: &[(&str, String)]) -> String {
    let mut out = String::new();
    let mut chat = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            chat = t == "[chat]";
            if chat {
                out.push_str(line);
                out.push('\n');
                for (k, v) in pins {
                    out.push_str(&format!("{k} = {v}\n"));
                }
                continue;
            }
        } else if chat
            && let Some((k, _)) = t.split_once('=')
            && matches!(
                k.trim(),
                "device"
                    | "dev"
                    | "main-gpu"
                    | "mg"
                    | "spec-draft-device"
                    | "device-draft"
                    | "devd"
            )
        {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn router_chat_is_cpu(text: &str) -> bool {
    let mut chat = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            chat = t == "[chat]";
        } else if chat
            && let Some((k, v)) = t.split_once('=')
            && matches!(k.trim(), "device" | "dev")
            && v.trim() == "none"
        {
            return true;
        }
    }
    false
}

pub(crate) struct LaunchContext<'a> {
    /// Every GPU of the computer.
    pub gpus: &'a [Gpu],
    /// The discrete cards the launch was sized for, in the order of its
    /// `tensor_split`. Empty without one.
    pub planned: &'a [Gpu],
    pub launch: Option<&'a LaunchArgs>,
    pub backend: Backend,
    pub options: &'a BTreeSet<String>,
    pub windows: bool,
}

/// Apply freshly resolved pins to one launch's arguments or router preset.
pub(crate) fn resolve(
    ctx: &LaunchContext<'_>,
    probe: &Probe,
    args: &mut Vec<String>,
    is_set: &dyn Fn(&str) -> bool,
) -> DevicePin {
    let mut pin = DevicePin::default();
    let unplanned = ctx.launch.is_none();
    if ctx.backend == Backend::Cpu
        || ctx.launch.is_some_and(|l| l.cpu_only)
        || arg_value(args, "--device") == Some("none")
    {
        return pin;
    }
    let router = arg_value(args, "--models-preset").map(PathBuf::from);
    let all = parse_devices(&probe.devices);
    let mut devices = backend_devices(&all, ctx.backend);

    let hip_user = is_set("HIP_VISIBLE_DEVICES") || is_set("ROCR_VISIBLE_DEVICES");
    if ctx.backend == Backend::Rocm && hip_user {
        remove_generated_device(args, ctx.launch);
        remove_split(args);
        return pin;
    }
    if is_set("LLAMA_ARG_DEVICE") {
        remove_generated_device(args, ctx.launch);
        remove_split(args);
        return pin;
    }
    if is_set("LLAMA_ARG_TENSOR_SPLIT") {
        remove_split(args);
    }

    let split = ctx.launch.and_then(|l| l.tensor_split.as_deref());
    let mut selected: Vec<(Device, Option<usize>)>;
    match ctx.backend {
        Backend::Rocm => {
            pin.clear_hip = true;
            if devices.is_empty() {
                devices = parse_hipinfo(&probe.hipinfo);
            }
            if unplanned && devices.len() <= 1 {
                pin.clear_hip = false;
                return pin;
            }
            selected = select_discrete(ctx.gpus, ctx.planned, &devices, &probe.pci, true);
            selected.sort_by_key(|(d, _)| d.index);
            let indices: Vec<u32> = selected.iter().map(|(d, _)| d.index).collect();
            pin.env = hip_pin_env(&indices, ctx.windows);
        }
        Backend::Vulkan => {
            let listed_empty = devices.is_empty();
            let fallback = if listed_empty {
                parse_vulkaninfo(&probe.vulkaninfo)
            } else {
                Vec::new()
            };
            let source = if listed_empty { &fallback } else { &devices };
            let is_hybrid = hybrid(ctx.gpus, source, &probe.pci);
            let amd = ctx.gpus.iter().any(|g| g.vendor == GpuVendor::Amd)
                || source
                    .iter()
                    .any(|d| GpuVendor::from_name(&d.desc) == GpuVendor::Amd);
            let wanted = if unplanned {
                source.len() > 1 && amd
            } else {
                is_hybrid || split.is_some() || lists_unplanned(ctx, source, &probe.pci)
            };
            if !wanted {
                if is_hybrid || ctx.launch.is_some_and(|l| l.device.is_some()) {
                    // Nothing current identifies the old index.
                    if listed_empty {
                        clear_device(args, router.as_deref());
                    }
                }
                return pin;
            }
            selected = select_discrete(ctx.gpus, ctx.planned, source, &probe.pci, false);
            if split.is_none() {
                selected.truncate(1);
            }
            selected.sort_by_key(|(d, _)| d.index);
            if listed_empty && !selected.is_empty() {
                if is_set("GGML_VK_VISIBLE_DEVICES") {
                    // The engine did not report how the user's filter renumbered devices.
                    selected.clear();
                } else {
                    let raw: Vec<String> =
                        selected.iter().map(|(d, _)| d.index.to_string()).collect();
                    pin.env.push(("GGML_VK_VISIBLE_DEVICES", raw.join(",")));
                    // With only these devices visible, the engine numbers
                    // them from Vulkan0.
                    for (i, (d, _)) in (0..).zip(selected.iter_mut()) {
                        d.id = format!("Vulkan{i}");
                        d.index = i;
                    }
                }
            }
        }
        Backend::Cuda => {
            // The engine orders cards by speed and `nvidia-smi` by slot, so
            // a split needs the engine's own order.
            if devices.is_empty() {
                remove_split(args);
                return pin;
            }
            // An engine with a second backend also lists another maker's card.
            let other_maker = !ctx.planned.is_empty()
                && all
                    .iter()
                    .any(|d| !software(d) && ctx.planned.iter().all(|g| other_vendor(d, g)));
            if split.is_none() && !other_maker && !lists_unplanned(ctx, &devices, &probe.pci) {
                return pin;
            }
            selected = select_discrete(ctx.gpus, ctx.planned, &devices, &probe.pci, false);
            selected.sort_by_key(|(d, _)| d.index);
        }
        Backend::Metal | Backend::Sycl | Backend::Cpu => return pin,
    }

    match split.and_then(|s| split_for(s, &selected)) {
        Some(weights) => replace_split(args, &weights),
        None => remove_split(args),
    }
    if selected.is_empty() {
        clear_device(args, router.as_deref());
        if router.is_none() {
            remove_options(
                args,
                &[
                    "--main-gpu",
                    "-mg",
                    "--spec-draft-device",
                    "-devd",
                    "--device-draft",
                ],
            );
        }
        return pin;
    }

    // HIP visibility renumbers the selected devices in the order given.
    let main = selected
        .iter()
        .enumerate()
        .max_by_key(|(i, (d, _))| (d.vram, std::cmp::Reverse(*i)))
        .map_or(0, |(i, _)| i);
    let device_ids: Vec<String> = if ctx.backend == Backend::Rocm {
        let prefix = if selected[0].0.id.to_ascii_lowercase().starts_with("hip") {
            "HIP"
        } else {
            "ROCm"
        };
        (0..selected.len())
            .map(|i| format!("{prefix}{i}"))
            .collect()
    } else {
        selected.iter().map(|(d, _)| d.id.clone()).collect()
    };
    let device = device_ids.join(",");

    let mut pins: Vec<(&str, String)> = Vec::new();
    if ctx.options.contains("--device") || ctx.options.contains("-dev") {
        pins.push(("device", device));
    }
    if ctx.options.contains("--main-gpu") && !is_set("LLAMA_ARG_MAIN_GPU") {
        // --main-gpu indexes the devices left after pinning.
        pins.push(("main-gpu", main.to_string()));
    }

    if let Some(path) = router {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if router_chat_is_cpu(&text) {
                return DevicePin {
                    clear_hip: pin.clear_hip,
                    env: Vec::new(),
                };
            }
            let draft_gpu = ctx
                .launch
                .and_then(|l| l.draft.as_ref())
                .is_some_and(|d| d.on_gpu && d.model.is_some());
            if draft_gpu && ctx.options.contains("--spec-draft-device") {
                pins.push(("spec-draft-device", device_ids.join(",")));
            }
            let updated = rewrite_router_preset(&text, &pins);
            if updated != text {
                let tmp = path.with_extension("ini.pin.tmp");
                if std::fs::write(&tmp, updated.as_bytes()).is_err()
                    || std::fs::rename(&tmp, &path).is_err()
                {
                    let _ = std::fs::remove_file(&tmp);
                    // Keep the router from using a stale index if the rewrite failed.
                    let _ = std::fs::write(&path, rewrite_router_preset(&text, &pins));
                }
            }
        }
        return pin;
    }

    remove_options(args, &["--device", "-dev", "--main-gpu", "-mg"]);
    for (k, v) in &pins {
        args.extend([format!("--{k}"), v.clone()]);
    }
    let draft_gpu = ctx
        .launch
        .and_then(|l| l.draft.as_ref())
        .is_some_and(|d| d.on_gpu && d.model.is_some());
    if draft_gpu && ctx.options.contains("--spec-draft-device") {
        remove_options(args, &["--spec-draft-device", "-devd", "--device-draft"]);
        args.extend(["--spec-draft-device".into(), device_ids.join(",")]);
    }
    pin
}

/// The planned `split` in the engine's device order. `None` unless two or
/// more cards share the model and each is one the split was made for; the
/// engine then divides the layers by free memory.
fn split_for(split: &[u64], selected: &[(Device, Option<usize>)]) -> Option<Vec<u64>> {
    if selected.len() < 2 {
        return None;
    }
    selected
        .iter()
        .map(|(_, place)| split.get((*place)?).copied())
        .collect()
}

/// Reorder the split a launch carries. One without it (`--fit on`, or no
/// layers on a GPU) stays without.
fn replace_split(args: &mut [String], weights: &[u64]) {
    if let Some(i) = args.iter().position(|a| a == "--tensor-split")
        && let Some(v) = args.get_mut(i + 1)
    {
        let w: Vec<String> = weights.iter().map(u64::to_string).collect();
        *v = w.join(",");
    }
}

fn remove_split(args: &mut Vec<String>) {
    remove_options(args, &["--split-mode", "--tensor-split"]);
}

fn remove_generated_device(args: &mut Vec<String>, launch: Option<&LaunchArgs>) {
    if launch.is_some_and(|l| l.device.is_some()) {
        let router = arg_value(args, "--models-preset").map(PathBuf::from);
        clear_device(args, router.as_deref());
    }
}

fn clear_device(args: &mut Vec<String>, router: Option<&Path>) {
    if let Some(path) = router {
        if let Ok(text) = std::fs::read_to_string(path)
            && !router_chat_is_cpu(&text)
        {
            let updated = rewrite_router_preset(&text, &[]);
            if updated != text {
                let _ = std::fs::write(path, updated);
            }
        }
    } else if arg_value(args, "--device") != Some("none") {
        remove_options(args, &["--device", "-dev"]);
    }
}

fn capture(cmd: &mut Command, timeout: Duration) -> String {
    match nyx_core::proc_util::capture_within(cmd, timeout, super::PROBE_CAP) {
        Some(o) if o.success => {
            let mut s = o.stdout;
            s.push_str(&o.stderr);
            s
        }
        _ => String::new(),
    }
}

/// Read the engine's devices now, ignoring the planning cache.
pub fn fresh_devices_text(binary: &Path) -> String {
    let mut cmd = nyx_core::proc_util::command(binary);
    cmd.arg("--list-devices");
    crate::route::local_engine_ab::apply_env(&mut cmd, binary);
    capture(&mut cmd, super::PROBE_TIMEOUT)
}

fn hipinfo() -> String {
    let mut programs = vec![PathBuf::from(if cfg!(windows) {
        "hipinfo.exe"
    } else {
        "hipinfo"
    })];
    if let Some(root) = std::env::var_os("HIP_PATH") {
        programs.push(PathBuf::from(root).join("bin").join(if cfg!(windows) {
            "hipinfo.exe"
        } else {
            "hipinfo"
        }));
    }
    if cfg!(target_os = "linux") {
        programs.push(PathBuf::from("/opt/rocm/bin/hipinfo"));
    }
    for (i, p) in programs.iter().enumerate() {
        if i > 0 && !p.is_file() {
            continue;
        }
        let mut cmd = nyx_core::proc_util::command(p);
        let out = capture(&mut cmd, Duration::from_secs(5));
        if !parse_hipinfo(&out).is_empty() {
            return out;
        }
    }
    String::new()
}

fn infer_backend(binary: &Path, devices: &[Device]) -> Backend {
    if devices.iter().any(|d| {
        d.id.to_ascii_lowercase().starts_with("rocm")
            || d.id.to_ascii_lowercase().starts_with("hip")
    }) {
        return Backend::Rocm;
    }
    if devices
        .iter()
        .any(|d| d.id.to_ascii_lowercase().starts_with("vulkan"))
    {
        return Backend::Vulkan;
    }
    if devices
        .iter()
        .any(|d| d.id.to_ascii_lowercase().starts_with("cuda"))
    {
        return Backend::Cuda;
    }
    let files: Vec<String> = binary
        .parent()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|it| {
            it.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let refs: Vec<&str> = files.iter().map(String::as_str).collect();
    let available = nyx_core::local_profile::engine_backends(&refs);
    [Backend::Rocm, Backend::Vulkan]
        .into_iter()
        .find(|b| available.contains(b))
        .unwrap_or(Backend::Cpu)
}

/// Stable identity for saved tuning records: GPU names and PCI addresses.
pub(crate) fn stable_device_identity(p: &nyx_core::local_profile::LocalProfile) -> String {
    let mut parts: Vec<String> = p
        .device_plan()
        .gpus
        .iter()
        .map(|g| g.name.clone())
        .collect();
    if p.gpus.iter().any(|g| g.vendor == GpuVendor::Amd) {
        parts.extend(
            host_pci()
                .into_iter()
                .filter(|d| !d.integrated)
                .map(|d| format!("pci={}", d.address)),
        );
    }
    parts.join("+")
}

pub(crate) fn pin_launch(
    binary: &Path,
    args: &mut Vec<String>,
    launch: Option<&LaunchArgs>,
    bare_cpu: bool,
    options: &BTreeSet<String>,
) -> DevicePin {
    if bare_cpu || launch.is_some_and(|l| l.cpu_only || l.backend == Backend::Cpu) {
        return DevicePin::default();
    }
    let profile = super::super::local_autoconfig::profile();
    let gpus: &[Gpu] = profile.as_ref().map(|p| p.gpus.as_slice()).unwrap_or(&[]);

    // Machines without AMD graphics keep their existing launch behavior,
    // except hybrid systems whose planned Vulkan device must be refreshed.
    let has_amd = gpus.iter().any(|g| g.vendor == GpuVendor::Amd);
    let planned_device = launch.is_some_and(|l| l.device.is_some());
    // Two or more cards: a split needs the engine's order, and a card the
    // launch wasn't sized for has to stay out.
    let many = launch.is_some() && gpus.iter().filter(|g| g.discrete()).count() > 1;
    let planned = match launch {
        Some(_) if many => super::super::local_autoconfig::launch_gpus_now(),
        _ => Vec::new(),
    };
    if !has_amd && !planned_device && !many && (launch.is_some() || profile.is_some()) {
        return DevicePin::default();
    }
    if profile.is_none() && launch.is_none() {
        // An unplanned start before any hardware read: only probe when the
        // engine itself carries a ROCm or Vulkan backend.
        let b = infer_backend(binary, &[]);
        if !matches!(b, Backend::Rocm | Backend::Vulkan) {
            return DevicePin::default();
        }
    }

    let mut probe = Probe {
        devices: fresh_devices_text(binary),
        pci: if has_amd || profile.is_none() {
            host_pci()
        } else {
            Vec::new()
        },
        ..Probe::default()
    };
    let all = parse_devices(&probe.devices);
    let backend = launch
        .map(|l| l.backend)
        .unwrap_or_else(|| infer_backend(binary, &all));
    let user = |k: &str| std::env::var_os(k).is_some();

    if backend == Backend::Rocm
        && backend_devices(&all, Backend::Rocm).is_empty()
        && !user("HIP_VISIBLE_DEVICES")
        && !user("ROCR_VISIBLE_DEVICES")
    {
        probe.hipinfo = hipinfo();
    }
    if backend == Backend::Vulkan
        && backend_devices(&all, Backend::Vulkan).is_empty()
        && (many
            || gpus.is_empty()
            || (gpus.iter().any(|g| g.integrated) && gpus.iter().any(Gpu::discrete)))
    {
        let mut cmd = nyx_core::proc_util::command("vulkaninfo");
        cmd.arg("--summary");
        probe.vulkaninfo = capture(&mut cmd, Duration::from_secs(4));
    }

    resolve(
        &LaunchContext {
            gpus,
            planned: &planned,
            launch,
            backend,
            options,
            windows: cfg!(target_os = "windows"),
        },
        &probe,
        args,
        &user,
    )
}

#[cfg(test)]
#[path = "local_flags_devices_tests.rs"]
mod tests;
