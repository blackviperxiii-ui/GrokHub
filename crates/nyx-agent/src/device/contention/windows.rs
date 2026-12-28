//! Windows: DXGI's video memory budget, WDDM's PDH counters, NVML, the
//! shell's notification state and `GetSystemPowerStatus`.

use std::collections::BTreeMap;

use nyx_core::local_governor::{gpu_from_pdh, power_from_status, quns_fullscreen};
use nyx_core::local_profile::PowerInfo;

use super::{app_kind, Pool};
use crate::device::windows_vram::{luid_key, room_mb, Segment};

/// `pid_<n>_luid_...` to (pid, the rest).
fn pid_of(instance: &str) -> Option<(u32, &str)> {
    let (pid, rest) = instance.strip_prefix("pid_")?.split_once('_')?;
    Some((pid.parse().ok()?, rest))
}

/// Every discrete adapter's room, with the local model's share from
/// `\GPU Process Memory(*)\Dedicated Usage`.
pub(super) fn gpu_pool(
    segments: &[Segment],
    adapter: &BTreeMap<String, u64>,
    process: &BTreeMap<String, u64>,
    ours: &[u32],
) -> Option<Pool> {
    let (mut total, mut free, mut mine) = (0, 0, None::<u64>);
    for s in segments {
        let key = luid_key(s.luid.0, s.luid.1);
        total += s.total;
        let budget = if s.budget == 0 { s.total } else { s.budget };
        free += room_mb(s.total, budget, s.usage, adapter.get(&key).copied());
        for (name, bytes) in process {
            if let Some((pid, dev)) = pid_of(name) {
                if ours.contains(&pid) && dev == key {
                    *mine.get_or_insert(0) += bytes;
                }
            }
        }
    }
    let total_mb = total / super::MIB;
    let free = free.min(total_mb);
    (total_mb > 0).then_some(Pool {
        total_mb,
        free_mb: free,
        own_mb: mine.map(|m| (m / super::MIB).min(total_mb - free)),
    })
}

/// Other apps' busiest GPU engine, without the local model or this app.
pub(super) fn engine_pct(rows: &[(String, f64)], ours: &[u32], me: u32) -> Option<u8> {
    if rows.is_empty() {
        return None;
    }
    let others: Vec<(String, f64)> = rows
        .iter()
        .filter(|(n, _)| pid_of(n).is_none_or(|(p, _)| p != me && !ours.contains(&p)))
        .cloned()
        .collect();
    Some(gpu_from_pdh(&others, None))
}

/// `SHQueryUserNotificationState` says another app fills the screen. This
/// app's own maximized window reports busy too, and so can the desktop.
pub(super) fn fullscreen(quns: Option<i32>, foreground: Option<(u32, &str)>, me: u32) -> bool {
    quns.is_some_and(quns_fullscreen)
        && foreground
            .is_none_or(|(pid, exe)| pid != me && !exe.eq_ignore_ascii_case("explorer.exe"))
}

/// `SYSTEM_POWER_STATUS` fields.
pub(super) fn power(ac: u8, flag: u8, percent: u8, status: u8) -> PowerInfo {
    let mut p = power_from_status(ac, flag, percent, status == 1);
    p.on_ac |= !p.battery;
    p
}

/// The model processes and whether a listed heavy app runs, by exe name.
pub(super) fn classify(procs: &[(u32, String)], own: Option<u32>) -> (Vec<u32>, bool) {
    let mut ours: Vec<u32> = own.into_iter().collect();
    let mut heavy = false;
    for (pid, exe) in procs {
        match app_kind(exe) {
            Some(super::AppKind::Engine) if !ours.contains(pid) => ours.push(*pid),
            Some(super::AppKind::Heavy) => heavy = true,
            _ => {}
        }
    }
    (ours, heavy)
}

#[cfg(windows)]
pub use live::Probe;

#[cfg(windows)]
mod live {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows_sys::Win32::UI::Shell::SHQueryUserNotificationState;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };

    use super::*;
    use crate::device::contention::{heavy_at_work, nvml, Own, Reading};
    use crate::device::usage::windows_engines::Engines;
    use crate::device::windows_vram::{raw_counters, segments};

    pub struct Probe {
        nvml: Option<nvml::Nvml>,
        engines: Option<Engines>,
        cpu: Option<(u64, u64)>,
    }

    impl Default for Probe {
        fn default() -> Self {
            Self {
                nvml: nvml::Nvml::open(),
                engines: Engines::open(),
                cpu: None,
            }
        }
    }

    /// Exe names by pid; no handle to any process is opened.
    fn processes() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        // SAFETY: a sized entry struct and a snapshot closed before returning.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snap, &mut e) != 0;
            while more {
                let len = e
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(e.szExeFile.len());
                out.push((
                    e.th32ProcessID,
                    String::from_utf16_lossy(&e.szExeFile[..len]),
                ));
                more = Process32NextW(snap, &mut e) != 0;
            }
            CloseHandle(snap);
        }
        out
    }

    fn quns() -> Option<i32> {
        let mut state = 0;
        // SAFETY: one out value.
        (unsafe { SHQueryUserNotificationState(&mut state) } >= 0).then_some(state)
    }

    fn foreground_pid() -> Option<u32> {
        let mut pid = 0;
        // SAFETY: a window handle from the shell and one out value.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        (pid != 0).then_some(pid)
    }

    fn power_now() -> Option<PowerInfo> {
        // SAFETY: a zeroed out struct the call fills in.
        let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
            return None;
        }
        Some(power(
            s.ACLineStatus,
            s.BatteryFlag,
            s.BatteryLifePercent,
            s.SystemStatusFlag,
        ))
    }

    impl Probe {
        pub fn read(&mut self, own: Own) -> Reading {
            let me = std::process::id();
            let procs = processes();
            let (ours, heavy) = classify(&procs, own.pid);
            let adapter = raw_counters("\\GPU Adapter Memory(*)\\Dedicated Usage");
            let process = if ours.is_empty() {
                BTreeMap::new()
            } else {
                raw_counters("\\GPU Process Memory(*)\\Dedicated Usage")
            };
            let mut gpu = gpu_pool(&segments(), &adapter, &process, &ours);
            let mut gpu_pct = self
                .engines
                .as_ref()
                .and_then(Engines::rows)
                .and_then(|rows| engine_pct(&rows, &ours, me));
            let mut heat = super::super::Thermal::Unknown;
            if let Some(n) = self.nvml.as_mut() {
                let (pool, pct, hot) = nvml::summarize(&n.read(), &ours, own);
                gpu = gpu.or(pool);
                gpu_pct = gpu_pct.or(pct);
                heat = heat.max(hot);
            }
            let fg = foreground_pid();
            let foreground = fg.map(|pid| {
                let exe = procs.iter().find(|(p, _)| *p == pid).map_or("", |r| &r.1);
                (pid, exe)
            });
            let cpu_now = crate::device::cpu_times();
            let cpu_pct = match (self.cpu, cpu_now) {
                (Some(a), Some(b)) => crate::device::busy_pct(a, b),
                _ => None,
            };
            self.cpu = cpu_now;
            let ram = match (crate::device::ram_mb(), crate::device::free_ram_now()) {
                (Some(total), Some(free)) => Pool::new(total, total.saturating_sub(free), None),
                _ => None,
            };
            Reading {
                gpu,
                unified: false,
                ram,
                gpu_pct,
                fullscreen: fullscreen(quns(), foreground, me),
                game: false,
                heavy_app: heavy_at_work(heavy, gpu_pct, cpu_pct, own),
                thermal: heat,
                power: power_now(),
            }
        }
    }
}
