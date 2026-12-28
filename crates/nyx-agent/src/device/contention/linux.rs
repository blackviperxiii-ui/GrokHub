//! Linux: amdgpu sysfs, DRM `fdinfo` per process, NVML, GameMode and
//! `/sys/class/power_supply`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use nyx_core::local_profile::{power_from_supplies, PowerInfo, PowerSupply, Thermal};

use super::{thermal_from_c, Pool, GPU_CRIT_C, MIB};

/// CPU sensors rarely name a critical point; modern parts hold 95 °C by design.
const CPU_CRIT_C: i32 = 100;

fn num(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|t| t.trim().to_string())
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Sysfs {
    pub total_mb: u64,
    pub used_mb: u64,
    pub busy: Option<u8>,
    pub thermal: Thermal,
}

/// amdgpu's VRAM, busy percent and hwmon temperature over every card.
pub(super) fn drm_sysfs(root: &Path) -> Sysfs {
    let mut out = Sysfs::default();
    let Ok(entries) = fs::read_dir(root) else {
        return out;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = e.path().join("device");
        if let (Some(total), Some(used)) = (
            num(&dev.join("mem_info_vram_total")),
            num(&dev.join("mem_info_vram_used")),
        ) {
            if total >= crate::device::DISCRETE_VRAM_BYTES {
                out.total_mb += total / MIB;
                out.used_mb += used.min(total) / MIB;
                let busy = num(&dev.join("gpu_busy_percent")).map(|b| b.min(100) as u8);
                out.busy = out.busy.max(busy);
            }
        }
        if let Ok(hw) = fs::read_dir(dev.join("hwmon")) {
            for h in hw.flatten() {
                out.thermal = out.thermal.max(sensor(&h.path(), GPU_CRIT_C));
            }
        }
    }
    out
}

fn sensor(chip: &Path, fallback_c: i32) -> Thermal {
    let Some(milli) = num(&chip.join("temp1_input")) else {
        return Thermal::Unknown;
    };
    let crit = num(&chip.join("temp1_crit"))
        .map(|c| (c / 1000) as i32)
        .filter(|c| (70..=125).contains(c))
        .unwrap_or(fallback_c);
    thermal_from_c((milli / 1000) as i32, crit)
}

/// The CPU package's heat from hwmon.
pub(super) fn cpu_thermal(root: &Path) -> Thermal {
    let Ok(entries) = fs::read_dir(root) else {
        return Thermal::Unknown;
    };
    entries
        .flatten()
        .filter(|e| {
            text(&e.path().join("name")).is_some_and(|n| {
                matches!(
                    n.as_str(),
                    "coretemp" | "k10temp" | "zenpower" | "cpu_thermal"
                )
            })
        })
        .map(|e| sensor(&e.path(), CPU_CRIT_C))
        .max()
        .unwrap_or_default()
}

/// The machine's own power supplies; a mouse's or headset's battery
/// (`scope` Device) is left out.
pub(super) fn power(root: &Path, profile: Option<&str>) -> Option<PowerInfo> {
    let entries = fs::read_dir(root).ok()?;
    let supplies: Vec<PowerSupply> = entries
        .flatten()
        .filter(|e| text(&e.path().join("scope")).as_deref() != Some("Device"))
        .filter_map(|e| {
            let p = e.path();
            Some(PowerSupply {
                kind: text(&p.join("type"))?,
                online: num(&p.join("online")).map(|v| v == 1),
                capacity: num(&p.join("capacity")).map(|v| v.min(100) as u8),
                status: text(&p.join("status")),
            })
        })
        .collect();
    Some(power_from_supplies(&supplies, profile))
}

/// One DRM client's counters from `/proc/<pid>/fdinfo/<fd>`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Client {
    pub id: String,
    pub vram: u64,
    /// Nanoseconds each engine ran.
    pub engines: BTreeMap<String, u64>,
}

fn kib(value: &str) -> Option<u64> {
    let mut it = value.split_whitespace();
    let n: u64 = it.next()?.parse().ok()?;
    Some(match it.next() {
        Some("KiB") => n * 1024,
        Some("MiB") => n * MIB,
        Some("GiB") => n * 1024 * MIB,
        _ => n,
    })
}

pub(super) fn parse_fdinfo(info: &str) -> Option<Client> {
    let mut c = Client::default();
    let (mut driver, mut client, mut pdev) = (None, None, "");
    let (mut resident, mut legacy) = (None::<u64>, None::<u64>);
    for line in info.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "drm-driver" => driver = Some(value),
            "drm-client-id" => client = Some(value),
            "drm-pdev" => pdev = value,
            _ => {
                if let Some(region) = key.strip_prefix("drm-resident-") {
                    if region.starts_with("vram") || region.starts_with("local") {
                        resident = Some(resident.unwrap_or(0) + kib(value).unwrap_or(0));
                    }
                } else if let Some(region) = key.strip_prefix("drm-memory-") {
                    if region.starts_with("vram") || region.starts_with("local") {
                        legacy = Some(legacy.unwrap_or(0) + kib(value).unwrap_or(0));
                    }
                } else if let Some(engine) = key.strip_prefix("drm-engine-") {
                    if engine.starts_with("capacity-") {
                        continue;
                    }
                    if let Some(ns) = value
                        .strip_suffix(" ns")
                        .and_then(|v| v.trim().parse().ok())
                    {
                        c.engines.insert(engine.to_string(), ns);
                    }
                }
            }
        }
    }
    c.id = format!("{}:{pdev}:{}", driver?, client?);
    c.vram = resident.or(legacy).unwrap_or(0);
    Some(c)
}

/// DRM clients of every process this user can read, by client id.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Drm {
    /// Client id to (own process, counters).
    pub clients: BTreeMap<String, (bool, Client)>,
}

#[cfg(target_os = "linux")]
pub(super) fn drm_clients(proc_root: &Path, pids: &[u32], ours: &[u32]) -> Drm {
    let mut drm = Drm::default();
    for &pid in pids {
        let dir = proc_root.join(pid.to_string());
        let Ok(fds) = fs::read_dir(dir.join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let is_drm = fs::read_link(fd.path()).is_ok_and(|t| t.starts_with("/dev/dri"));
            if !is_drm {
                continue;
            }
            let Ok(info) = fs::read_to_string(dir.join("fdinfo").join(fd.file_name())) else {
                continue;
            };
            if let Some(c) = parse_fdinfo(&info) {
                let own = ours.contains(&pid);
                drm.clients.entry(c.id.clone()).or_insert((own, c));
            }
        }
    }
    drm
}

impl Drm {
    pub(super) fn own_vram_mb(&self) -> Option<u64> {
        let mut mine = self.clients.values().filter(|(own, _)| *own).peekable();
        mine.peek()?;
        Some(mine.map(|(_, c)| c.vram).sum::<u64>() / MIB)
    }

    /// (other apps', own) busiest engine percent between two looks.
    pub(super) fn engine_pct(&self, before: &Drm, elapsed_ns: u64) -> Option<(u8, u8)> {
        if elapsed_ns == 0 || self.clients.values().all(|(_, c)| c.engines.is_empty()) {
            return None;
        }
        let mut busy: BTreeMap<(bool, &str), u64> = BTreeMap::new();
        for (id, (own, c)) in &self.clients {
            let Some((_, was)) = before.clients.get(id) else {
                continue;
            };
            for (engine, ns) in &c.engines {
                let ran = ns.saturating_sub(was.engines.get(engine).copied().unwrap_or(*ns));
                *busy.entry((*own, engine.as_str())).or_default() += ran;
            }
        }
        let top = |side: bool| {
            let ns = busy
                .iter()
                .filter(|((own, _), _)| *own == side)
                .map(|(_, ns)| *ns)
                .max()
                .unwrap_or(0);
            (ns.saturating_mul(100) / elapsed_ns).min(100) as u8
        };
        Some((top(false), top(true)))
    }
}

/// The sysfs card readings less the local model's own share.
pub(super) fn split(
    sys: Sysfs,
    own_vram_mb: Option<u64>,
    engines: Option<(u8, u8)>,
    own: super::Own,
) -> (Option<Pool>, Option<u8>) {
    let pool = Pool::new(sys.total_mb, sys.used_mb, own_vram_mb);
    let pct = match (sys.busy, engines) {
        (Some(total), Some((others, mine))) => Some(total.saturating_sub(mine).max(others)),
        (None, Some((others, _))) => Some(others),
        (total, None) => super::external_pct(total, None, own),
    };
    (pool, pct)
}

#[cfg(target_os = "linux")]
pub use live::Probe;

#[cfg(target_os = "linux")]
mod live {
    use std::path::Path;
    use std::time::Instant;

    use super::*;
    use crate::device::contention::{
        app_kind, gamemode, heavy_at_work, nvml, AppKind, Own, Reading,
    };

    pub struct Probe {
        nvml: Option<nvml::Nvml>,
        drm: Option<(Instant, Drm)>,
        cpu: Option<(u64, u64)>,
    }

    impl Default for Probe {
        fn default() -> Self {
            Self {
                nvml: nvml::Nvml::open(),
                drm: None,
                cpu: None,
            }
        }
    }

    #[derive(Default)]
    struct Procs {
        pids: Vec<u32>,
        ours: Vec<u32>,
        game: bool,
        heavy: bool,
        gamemode: bool,
    }

    fn procs(root: &Path, own: Own) -> Procs {
        let mut p = Procs::default();
        p.ours.extend(own.pid);
        let Ok(entries) = fs::read_dir(root) else {
            return p;
        };
        for e in entries.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            let dir = e.path();
            let Some(comm) = text(&dir.join("comm")) else {
                continue;
            };
            p.pids.push(pid);
            if comm == "gamemoded" {
                p.gamemode = true;
            }
            let cmdline = if comm == "reaper" || comm == "python3" || comm == "python" {
                fs::read(dir.join("cmdline"))
                    .map(|c| String::from_utf8_lossy(&c).replace('\0', " "))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let runner = nyx_core::local_governor::game_in_processes(&[(comm.clone(), cmdline)]);
            match app_kind(&comm) {
                Some(AppKind::Engine) if !p.ours.contains(&pid) => p.ours.push(pid),
                Some(AppKind::Game) => p.game = true,
                Some(AppKind::Heavy) => p.heavy = true,
                _ => p.game |= runner,
            }
        }
        p
    }

    fn rss_mb(pid: u32) -> Option<u64> {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        nyx_core::local_governor::parse_vmrss_mb(&status)
    }

    impl Probe {
        pub fn read(&mut self, own: Own) -> Reading {
            let root = Path::new("/proc");
            let procs = procs(root, own);
            let sys = drm_sysfs(Path::new("/sys/class/drm"));
            let now = Instant::now();
            let drm = drm_clients(root, &procs.pids, &procs.ours);
            let engines = self.drm.as_ref().and_then(|(at, before)| {
                drm.engine_pct(before, now.duration_since(*at).as_nanos() as u64)
            });
            let (mut gpu, mut gpu_pct) = split(sys, drm.own_vram_mb(), engines, own);
            self.drm = Some((now, drm));
            let mut thermal = sys.thermal.max(cpu_thermal(Path::new("/sys/class/hwmon")));
            if let Some(n) = self.nvml.as_mut() {
                let (pool, pct, heat) = nvml::summarize(&n.read(), &procs.ours, own);
                if pool.is_some() {
                    gpu = pool;
                    gpu_pct = pct;
                }
                thermal = thermal.max(heat);
            }
            let cpu_now = crate::device::cpu_times();
            let cpu_pct = match (self.cpu, cpu_now) {
                (Some(a), Some(b)) => crate::device::busy_pct(a, b),
                _ => None,
            };
            self.cpu = cpu_now;
            let gamemode = procs.gamemode && gamemode::client_count().is_some_and(|n| n > 0);
            let ram = match (crate::device::ram_mb(), crate::device::free_ram_now()) {
                (Some(total), Some(free)) => {
                    let mine = (!procs.ours.is_empty())
                        .then(|| procs.ours.iter().filter_map(|p| rss_mb(*p)).sum());
                    Pool::new(total, total.saturating_sub(free), mine)
                }
                _ => None,
            };
            let profile = text(Path::new("/sys/firmware/acpi/platform_profile"));
            Reading {
                gpu,
                unified: false,
                ram,
                gpu_pct,
                fullscreen: false,
                game: procs.game || gamemode,
                heavy_app: heavy_at_work(procs.heavy, gpu_pct, cpu_pct, own),
                thermal,
                power: power(Path::new("/sys/class/power_supply"), profile.as_deref()),
            }
        }
    }
}
