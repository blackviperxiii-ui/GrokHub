//! macOS: Metal's working set, ProcessInfo's heat and Low Power Mode,
//! IOKit's power source and accelerator load, and a process denylist.

use nyx_core::local_profile::{PowerInfo, Thermal};

use super::{app_kind, AppKind, Pool, MIB};

/// What the frameworks report, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Metal {
    /// `MTLDevice.recommendedMaxWorkingSetSize`.
    pub recommended: u64,
    /// `MTLDevice.currentAllocatedSize` of this process.
    pub allocated: u64,
    /// System-wide GPU memory in use, from IOAccelerator.
    pub in_use: Option<u64>,
}

/// The unified working set as a pool: Metal's recommended size less what
/// every app's GPU work holds, and never more than RAM has free.
pub(super) fn gpu_pool(m: Metal, ram_free_mb: Option<u64>, own_mb: Option<u64>) -> Option<Pool> {
    let total = m.recommended / MIB;
    let used = m.allocated.max(m.in_use.unwrap_or(0)) / MIB;
    let mut pool = Pool::new(total, used, None)?;
    if let Some(ram) = ram_free_mb {
        pool.free_mb = pool.free_mb.min(ram);
    }
    pool.own_mb = own_mb.map(|o| o.min(total - pool.free_mb));
    Some(pool)
}

/// `ProcessInfo.ThermalState`'s raw value.
pub(super) fn thermal(raw: isize) -> Thermal {
    match raw {
        0 => Thermal::Nominal,
        1 => Thermal::Fair,
        2 => Thermal::Serious,
        3 => Thermal::Critical,
        _ => Thermal::Unknown,
    }
}

/// `IOPSGetProvidingPowerSourceType`, the battery's charge and Low Power Mode.
pub(super) fn power(
    source: Option<&str>,
    charge: Option<(i64, i64)>,
    low_power: bool,
) -> PowerInfo {
    let percent = charge
        .filter(|(_, max)| *max > 0)
        .map(|(now, max)| (now.clamp(0, max) * 100 / max) as u8);
    let on_battery = matches!(source, Some("Battery Power" | "UPS Power"));
    PowerInfo {
        battery: on_battery || percent.is_some(),
        on_ac: !on_battery,
        percent,
        power_saver: low_power,
    }
}

/// Processes beyond the shared list that hold the machine for a game on macOS.
const MAC_GAMES: &[&str] = &["gameportingtool", "gptk"];

/// The model processes, games and heavy apps among running executable paths.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Procs {
    pub ours: Vec<u32>,
    pub game: bool,
    pub heavy: Vec<u32>,
}

pub(super) fn classify(paths: &[(u32, String)], own: Option<u32>) -> Procs {
    let mut out = Procs::default();
    out.ours.extend(own);
    for (pid, path) in paths {
        let lower = path.to_ascii_lowercase();
        match app_kind(path) {
            Some(AppKind::Engine) => {
                if !out.ours.contains(pid) {
                    out.ours.push(*pid);
                }
            }
            Some(AppKind::Game) => out.game = true,
            Some(AppKind::Heavy) => out.heavy.push(*pid),
            None => {
                let epic = lower.contains("/epic games/") && lower.contains(".app/contents/macos/");
                out.game |= epic || MAC_GAMES.contains(&super::app_name(path).as_str());
            }
        }
    }
    out
}

/// The `.app` bundle holding an executable.
pub(super) fn bundle_of(path: &str) -> Option<&str> {
    let at = path.find(".app/Contents/MacOS/")?;
    Some(&path[..at + 4])
}

/// An `Info.plist`, XML or binary, whose app category is a games one. Both
/// forms keep these ASCII names as plain bytes.
pub(super) fn bytes_name_game(plist: &[u8]) -> bool {
    let text = String::from_utf8_lossy(plist);
    const PREFIX: &str = "public.app-category.";
    text.match_indices(PREFIX).any(|(at, _)| {
        let name: String = text[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            .collect();
        nyx_core::local_governor::is_game_category(&name)
    })
}

/// Whether a listed heavy app used more than half a core between two looks,
/// in the same clock ticks as `elapsed`.
pub(super) fn working(before: u64, now: u64, elapsed: u64) -> bool {
    elapsed > 0 && now.saturating_sub(before) * 2 >= elapsed
}

#[cfg(target_os = "macos")]
pub use live::Probe;

#[cfg(target_os = "macos")]
mod live {
    use std::collections::BTreeMap;
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr::{null, null_mut};

    use super::*;
    use crate::device::contention::{external_pct, heavy_at_work, Own, Reading};

    type Id = *mut c_void;

    const UTF8: u32 = 0x0800_0100;
    const SINT64: isize = 4;

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Id;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> Id;
        fn objc_autoreleasePoolPop(pool: Id);
    }

    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "Metal", kind = "framework")]
    unsafe extern "C" {
        fn MTLCreateSystemDefaultDevice() -> Id;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            s: *const c_char,
            enc: u32,
        ) -> *const c_void;
        fn CFStringGetCString(s: *const c_void, buf: *mut c_char, len: isize, enc: u32) -> u8;
        fn CFDictionaryGetValue(d: *const c_void, key: *const c_void) -> *const c_void;
        fn CFNumberGetValue(n: *const c_void, kind: isize, out: *mut c_void) -> u8;
        fn CFArrayGetCount(a: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(a: *const c_void, i: isize) -> *const c_void;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFStringGetTypeID() -> usize;
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> *const c_void;
        fn IOPSCopyPowerSourcesList(blob: *const c_void) -> *const c_void;
        fn IOPSGetPowerSourceDescription(blob: *const c_void, ps: *const c_void) -> *const c_void;
        fn IOPSGetProvidingPowerSourceType(blob: *const c_void) -> *const c_void;
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(port: u32, matching: *mut c_void) -> u32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: *const c_void,
            alloc: *const c_void,
            opts: u32,
        ) -> *const c_void;
    }

    unsafe extern "C" {
        #[link_name = "mach_host_self"]
        fn host_self() -> u32;
        #[link_name = "mach_absolute_time"]
        fn ticks_now() -> u64;
    }

    /// Sends a no-argument message.
    ///
    /// # Safety
    /// `obj` is a live Objective-C object answering `sel` with an `R`.
    unsafe fn send<R>(obj: Id, sel: &CStr) -> R {
        // SAFETY: objc_msgSend takes the receiver, the selector and the
        // caller's signature, which for these getters is just those two.
        unsafe {
            let f: unsafe extern "C" fn(Id, Id) -> R =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            f(obj, sel_registerName(sel.as_ptr()))
        }
    }

    unsafe fn responds(obj: Id, sel: &CStr) -> bool {
        // SAFETY: respondsToSelector: takes one selector and returns BOOL.
        unsafe {
            let f: unsafe extern "C" fn(Id, Id, Id) -> i8 =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            f(
                obj,
                sel_registerName(c"respondsToSelector:".as_ptr()),
                sel_registerName(sel.as_ptr()),
            ) != 0
        }
    }

    /// An owned CoreFoundation object.
    struct Cf(*const c_void);

    impl Cf {
        fn owned(p: *const c_void) -> Option<Self> {
            (!p.is_null()).then_some(Self(p))
        }
        fn string(s: &CStr) -> Option<Self> {
            // SAFETY: a NUL-terminated UTF-8 string.
            Self::owned(unsafe { CFStringCreateWithCString(null(), s.as_ptr(), UTF8) })
        }
    }

    impl Drop for Cf {
        fn drop(&mut self) {
            // SAFETY: this owns one retain.
            unsafe { CFRelease(self.0) }
        }
    }

    fn int(dict: *const c_void, key: &CStr) -> Option<i64> {
        let key = Cf::string(key)?;
        // SAFETY: types are checked before use and the number out is an i64.
        unsafe {
            if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
                return None;
            }
            let v = CFDictionaryGetValue(dict, key.0);
            if v.is_null() || CFGetTypeID(v) != CFNumberGetTypeID() {
                return None;
            }
            let mut out = 0i64;
            (CFNumberGetValue(v, SINT64, (&raw mut out).cast()) != 0).then_some(out)
        }
    }

    fn rust_string(s: *const c_void) -> Option<String> {
        let mut buf = [0u8; 64];
        // SAFETY: the type is checked and `buf` is as long as told.
        unsafe {
            if s.is_null()
                || CFGetTypeID(s) != CFStringGetTypeID()
                || CFStringGetCString(s, buf.as_mut_ptr().cast(), buf.len() as isize, UTF8) == 0
            {
                return None;
            }
        }
        Some(
            CStr::from_bytes_until_nul(&buf)
                .ok()?
                .to_string_lossy()
                .into_owned(),
        )
    }

    fn power_source() -> (Option<String>, Option<(i64, i64)>) {
        // SAFETY: IOKit's power source calls on a live snapshot; each copied
        // object is released once.
        unsafe {
            let Some(blob) = Cf::owned(IOPSCopyPowerSourcesInfo()) else {
                return (None, None);
            };
            let source = rust_string(IOPSGetProvidingPowerSourceType(blob.0));
            let Some(list) = Cf::owned(IOPSCopyPowerSourcesList(blob.0)) else {
                return (source, None);
            };
            let charge = (0..CFArrayGetCount(list.0)).find_map(|i| {
                let ps = IOPSGetPowerSourceDescription(blob.0, CFArrayGetValueAtIndex(list.0, i));
                Some((int(ps, c"Current Capacity")?, int(ps, c"Max Capacity")?))
            });
            (source, charge)
        }
    }

    fn sys_memsize() -> Option<u64> {
        let mut v = 0u64;
        let mut len = size_of::<u64>();
        // SAFETY: hw.memsize is a u64 and `len` says so.
        let ok = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut v).cast(),
                &mut len,
                null_mut(),
                0,
            )
        };
        (ok == 0).then_some(v / MIB)
    }

    /// Memory no app has a hold of: the rest is app, wired and compressed pages.
    fn ram_free_mb(host: u32, total: u64) -> Option<u64> {
        // SAFETY: a zeroed vm_statistics64 filled up to its own count.
        unsafe {
            let mut vm: libc::vm_statistics64 = std::mem::zeroed();
            let mut n = libc::HOST_VM_INFO64_COUNT;
            if libc::host_statistics64(host, libc::HOST_VM_INFO64, (&raw mut vm).cast(), &mut n)
                != 0
            {
                return None;
            }
            let app = vm.internal_page_count.saturating_sub(vm.purgeable_count);
            let pages =
                u64::from(app) + u64::from(vm.wire_count) + u64::from(vm.compressor_page_count);
            Some(total.saturating_sub(pages * libc::vm_page_size as u64 / MIB))
        }
    }

    fn cpu_times(host: u32) -> Option<(u64, u64)> {
        // SAFETY: a zeroed host_cpu_load_info filled up to its own count.
        unsafe {
            let mut info: libc::host_cpu_load_info = std::mem::zeroed();
            let mut n = libc::HOST_CPU_LOAD_INFO_COUNT;
            if libc::host_statistics(
                host,
                libc::HOST_CPU_LOAD_INFO,
                (&raw mut info).cast(),
                &mut n,
            ) != 0
            {
                return None;
            }
            let total = info.cpu_ticks.iter().map(|t| u64::from(*t)).sum();
            Some((
                u64::from(info.cpu_ticks[libc::CPU_STATE_IDLE as usize]),
                total,
            ))
        }
    }

    fn pids() -> Vec<u32> {
        let mut buf = vec![0i32; 4096];
        // SAFETY: `buf` holds the byte length given.
        let n = unsafe { libc::proc_listallpids(buf.as_mut_ptr().cast(), (buf.len() * 4) as i32) };
        buf.truncate(n.max(0) as usize);
        buf.into_iter()
            .filter(|p| *p > 0)
            .map(|p| p as u32)
            .collect()
    }

    fn path_of(pid: u32) -> Option<String> {
        let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: `buf` holds the length given.
        let n =
            unsafe { libc::proc_pidpath(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
        (n > 0).then(|| String::from_utf8_lossy(&buf[..(n as usize).min(buf.len())]).into_owned())
    }

    /// The bundle's `LSApplicationCategoryType` names a game.
    fn game_bundle(bundle: &str) -> bool {
        let info = std::path::Path::new(bundle)
            .join("Contents")
            .join("Info.plist");
        std::fs::read(info).is_ok_and(|bytes| bytes_name_game(&bytes))
    }

    fn rusage(pid: u32) -> Option<libc::rusage_info_v2> {
        // SAFETY: flavor V2 fills a rusage_info_v2 at the address given.
        unsafe {
            let mut info: libc::rusage_info_v2 = std::mem::zeroed();
            (libc::proc_pid_rusage(pid as i32, libc::RUSAGE_INFO_V2, (&raw mut info).cast()) == 0)
                .then_some(info)
        }
    }

    pub struct Probe {
        device: Id,
        process: Id,
        accel: u32,
        host: u32,
        ram_total: Option<u64>,
        paths: BTreeMap<u32, (String, bool)>,
        heavy_cpu: BTreeMap<u32, u64>,
        at: u64,
        cpu: Option<(u64, u64)>,
    }

    impl Default for Probe {
        fn default() -> Self {
            // SAFETY: these return a retained device, the process singleton,
            // and kernel handles that live as long as the probe's thread.
            unsafe {
                let pool = objc_autoreleasePoolPush();
                let class = objc_getClass(c"NSProcessInfo".as_ptr());
                let process = if class.is_null() {
                    null_mut()
                } else {
                    send::<Id>(class, c"processInfo")
                };
                objc_autoreleasePoolPop(pool);
                let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
                Self {
                    device: MTLCreateSystemDefaultDevice(),
                    process,
                    accel: if matching.is_null() {
                        0
                    } else {
                        IOServiceGetMatchingService(0, matching)
                    },
                    host: host_self(),
                    ram_total: sys_memsize(),
                    paths: BTreeMap::new(),
                    heavy_cpu: BTreeMap::new(),
                    at: 0,
                    cpu: None,
                }
            }
        }
    }

    impl Probe {
        fn accelerator(&self) -> (Option<u64>, Option<u8>) {
            if self.accel == 0 {
                return (None, None);
            }
            let Some(key) = Cf::string(c"PerformanceStatistics") else {
                return (None, None);
            };
            // SAFETY: a live service entry and key; the copy is released.
            let Some(stats) =
                Cf::owned(unsafe { IORegistryEntryCreateCFProperty(self.accel, key.0, null(), 0) })
            else {
                return (None, None);
            };
            let used = int(stats.0, c"In use system memory").and_then(|v| u64::try_from(v).ok());
            let pct = int(stats.0, c"Device Utilization %").map(|v| v.clamp(0, 100) as u8);
            (used, pct)
        }

        fn procs(&mut self, own: Own) -> Procs {
            let mut paths = BTreeMap::new();
            for pid in pids() {
                let seen = self.paths.remove(&pid).or_else(|| {
                    let p = path_of(pid)?;
                    let game = bundle_of(&p).is_some_and(game_bundle);
                    Some((p, game))
                });
                if let Some(s) = seen {
                    paths.insert(pid, s);
                }
            }
            let list: Vec<(u32, String)> = paths.iter().map(|(k, v)| (*k, v.0.clone())).collect();
            let bundled_game = paths.values().any(|v| v.1);
            self.paths = paths;
            let mut procs = classify(&list, own.pid);
            procs.game |= bundled_game;
            if let Some(pid) = own.pid {
                let mut kids = [0i32; 16];
                // SAFETY: `kids` holds the byte length given.
                let n =
                    unsafe { libc::proc_listchildpids(pid as i32, kids.as_mut_ptr().cast(), 64) };
                for kid in kids.iter().take(n.max(0) as usize).filter(|k| **k > 0) {
                    if !procs.ours.contains(&(*kid as u32)) {
                        procs.ours.push(*kid as u32);
                    }
                }
            }
            procs
        }

        pub fn read(&mut self, own: Own) -> Reading {
            // SAFETY: every send targets a live object checked for the
            // selector's type, inside an autorelease pool this pops.
            let (recommended, allocated, heat, low_power, unified) = unsafe {
                let pool = objc_autoreleasePoolPush();
                let d = self.device;
                let (rec, alloc, unified) = if d.is_null() {
                    (0, 0, false)
                } else {
                    (
                        send::<u64>(d, c"recommendedMaxWorkingSetSize"),
                        send::<usize>(d, c"currentAllocatedSize") as u64,
                        responds(d, c"hasUnifiedMemory") && send::<i8>(d, c"hasUnifiedMemory") != 0,
                    )
                };
                let p = self.process;
                let (heat, low) = if p.is_null() {
                    (-1, false)
                } else {
                    (
                        send::<isize>(p, c"thermalState"),
                        responds(p, c"isLowPowerModeEnabled")
                            && send::<i8>(p, c"isLowPowerModeEnabled") != 0,
                    )
                };
                objc_autoreleasePoolPop(pool);
                (rec, alloc, heat, low, unified)
            };
            let (in_use, pct) = self.accelerator();
            let gpu_pct = external_pct(pct, None, own);
            let procs = self.procs(own);
            let mine = (!procs.ours.is_empty()).then(|| {
                procs
                    .ours
                    .iter()
                    .filter_map(|p| rusage(*p))
                    .map(|r| r.ri_phys_footprint / MIB)
                    .sum::<u64>()
            });
            // SAFETY: a plain clock read in the ticks rusage uses.
            let at = unsafe { ticks_now() };
            let elapsed = at.saturating_sub(self.at);
            let mut busy_app = false;
            let mut heavy_cpu = BTreeMap::new();
            for pid in &procs.heavy {
                if let Some(r) = rusage(*pid) {
                    let t = r.ri_user_time + r.ri_system_time;
                    busy_app |= self
                        .heavy_cpu
                        .get(pid)
                        .is_some_and(|was| working(*was, t, elapsed));
                    heavy_cpu.insert(*pid, t);
                }
            }
            self.heavy_cpu = heavy_cpu;
            self.at = at;
            let cpu_now = cpu_times(self.host);
            let cpu_pct = match (self.cpu, cpu_now) {
                (Some(a), Some(b)) => crate::device::busy_pct(a, b),
                _ => None,
            };
            self.cpu = cpu_now;
            let ram_free = self.ram_total.and_then(|t| ram_free_mb(self.host, t));
            let metal = Metal {
                recommended,
                allocated,
                in_use,
            };
            let (source, charge) = power_source();
            Reading {
                gpu: gpu_pool(metal, ram_free.filter(|_| unified), mine),
                unified,
                ram: match (self.ram_total, ram_free) {
                    (Some(total), Some(free)) => Pool::new(total, total - free, mine),
                    _ => None,
                },
                gpu_pct,
                fullscreen: false,
                game: procs.game,
                heavy_app: busy_app
                    || heavy_at_work(!procs.heavy.is_empty(), gpu_pct, cpu_pct, own),
                thermal: thermal(heat),
                power: Some(power(source.as_deref(), charge, low_power)),
            }
        }
    }
}
