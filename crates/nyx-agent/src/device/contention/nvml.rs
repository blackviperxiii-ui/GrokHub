//! NVIDIA's management library, loaded only where a driver installed it.

use std::collections::BTreeMap;

use super::{external_pct, thermal_from_c, Own, Pool, GPU_CRIT_C, MIB};
use nyx_core::local_profile::Thermal;

/// One NVIDIA card, in bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Card {
    pub total: u64,
    pub used: u64,
    pub util: Option<u8>,
    pub temp_c: Option<u32>,
    pub slowdown_c: Option<u32>,
    /// Memory each process holds.
    pub procs: BTreeMap<u32, u64>,
    /// SM percent each process used since the last read.
    pub sms: Option<Vec<(u32, u32)>>,
}

/// Every card as one pool, the busiest card's other-app load and the hottest.
pub(super) fn summarize(
    cards: &[Card],
    ours: &[u32],
    own: Own,
) -> (Option<Pool>, Option<u8>, Thermal) {
    let cards: Vec<&Card> = cards.iter().filter(|c| c.total > 0).collect();
    if cards.is_empty() {
        return (None, None, Thermal::Unknown);
    }
    let total: u64 = cards.iter().map(|c| c.total).sum();
    let used: u64 = cards.iter().map(|c| c.used).sum();
    let mut mine = None;
    let mut pct: Option<u8> = None;
    let mut thermal = Thermal::Unknown;
    for c in &cards {
        for (pid, bytes) in &c.procs {
            if ours.contains(pid) {
                *mine.get_or_insert(0) += bytes;
            }
        }
        let own_pct = c.sms.as_ref().and_then(|rows| {
            let sum: u32 = rows
                .iter()
                .filter(|(p, _)| ours.contains(p))
                .map(|r| r.1)
                .sum();
            // A sample window that missed our request can't split the load.
            (!(own.busy && sum == 0)).then(|| sum.min(100) as u8)
        });
        pct = pct.max(external_pct(c.util, own_pct, own));
        if let Some(t) = c.temp_c {
            let crit = c
                .slowdown_c
                .map(|s| s as i32)
                .filter(|s| (70..=120).contains(s))
                .unwrap_or(GPU_CRIT_C);
            thermal = thermal.max(thermal_from_c(t as i32, crit));
        }
    }
    (
        Pool::new(total / MIB, used / MIB, mine.map(|m| m / MIB)),
        pct,
        thermal,
    )
}

#[cfg(any(target_os = "linux", windows))]
pub(super) use ffi::Nvml;

#[cfg(any(target_os = "linux", windows))]
mod ffi {
    use std::ffi::{c_uint, c_void, CStr};
    use std::ptr::null_mut;

    use super::Card;

    type Device = *mut c_void;
    type Ret = c_uint;

    const OK: Ret = 0;
    const SLOWDOWN: c_uint = 1;
    const MAX_PROCS: usize = 64;

    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        total: u64,
        free: u64,
        used: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Util {
        gpu: c_uint,
        memory: c_uint,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct ProcessInfo {
        pid: c_uint,
        used: u64,
        gpu_instance: c_uint,
        compute_instance: c_uint,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Sample {
        pid: c_uint,
        stamp: u64,
        sm: c_uint,
        mem: c_uint,
        enc: c_uint,
        dec: c_uint,
    }

    type Init = unsafe extern "C" fn() -> Ret;
    type Count = unsafe extern "C" fn(*mut c_uint) -> Ret;
    type Handle = unsafe extern "C" fn(c_uint, *mut Device) -> Ret;
    type MemFn = unsafe extern "C" fn(Device, *mut Memory) -> Ret;
    type UtilFn = unsafe extern "C" fn(Device, *mut Util) -> Ret;
    type TempFn = unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> Ret;
    type ProcsFn = unsafe extern "C" fn(Device, *mut c_uint, *mut ProcessInfo) -> Ret;
    type SamplesFn = unsafe extern "C" fn(Device, *mut Sample, *mut c_uint, u64) -> Ret;

    pub(in super::super) struct Nvml {
        devices: Vec<Device>,
        memory: MemFn,
        util: UtilFn,
        temp: TempFn,
        threshold: Option<TempFn>,
        compute: Option<ProcsFn>,
        graphics: Option<ProcsFn>,
        samples: Option<SamplesFn>,
        last_seen: Vec<u64>,
    }

    impl Nvml {
        pub(in super::super) fn open() -> Option<Self> {
            let lib = lib::open()?;
            // SAFETY: each symbol is cast to the C signature NVML documents for
            // it, the library stays loaded for the process, and every out
            // pointer targets a live local.
            unsafe {
                let init: Init = lib::sym(lib, c"nvmlInit_v2")?;
                let count: Count = lib::sym(lib, c"nvmlDeviceGetCount_v2")?;
                let handle: Handle = lib::sym(lib, c"nvmlDeviceGetHandleByIndex_v2")?;
                let memory = lib::sym(lib, c"nvmlDeviceGetMemoryInfo")?;
                let util = lib::sym(lib, c"nvmlDeviceGetUtilizationRates")?;
                let temp = lib::sym(lib, c"nvmlDeviceGetTemperature")?;
                if init() != OK {
                    return None;
                }
                let mut n = 0;
                if count(&mut n) != OK || n == 0 {
                    return None;
                }
                let devices: Vec<Device> = (0..n)
                    .filter_map(|i| {
                        let mut d = null_mut();
                        (handle(i, &mut d) == OK).then_some(d)
                    })
                    .collect();
                Some(Self {
                    last_seen: vec![0; devices.len()],
                    devices,
                    memory,
                    util,
                    temp,
                    threshold: lib::sym(lib, c"nvmlDeviceGetTemperatureThreshold"),
                    compute: lib::sym(lib, c"nvmlDeviceGetComputeRunningProcesses_v3"),
                    graphics: lib::sym(lib, c"nvmlDeviceGetGraphicsRunningProcesses_v3"),
                    samples: lib::sym(lib, c"nvmlDeviceGetProcessUtilization"),
                })
            }
        }

        pub(in super::super) fn read(&mut self) -> Vec<Card> {
            let mut out = Vec::new();
            for (i, &d) in self.devices.iter().enumerate() {
                let mut card = Card::default();
                // SAFETY: `d` came from this library; every buffer has the
                // layout and length its call is given.
                unsafe {
                    let mut m = Memory::default();
                    if (self.memory)(d, &mut m) != OK {
                        continue;
                    }
                    card.total = m.total;
                    card.used = m.used;
                    let mut u = Util::default();
                    if (self.util)(d, &mut u) == OK {
                        card.util = Some(u.gpu.min(100) as u8);
                    }
                    let mut t = 0;
                    if (self.temp)(d, 0, &mut t) == OK {
                        card.temp_c = Some(t);
                    }
                    if let Some(f) = self.threshold {
                        let mut s = 0;
                        if f(d, SLOWDOWN, &mut s) == OK {
                            card.slowdown_c = Some(s);
                        }
                    }
                    for f in [self.compute, self.graphics].into_iter().flatten() {
                        let mut buf = [ProcessInfo::default(); MAX_PROCS];
                        let mut n = MAX_PROCS as c_uint;
                        if f(d, &mut n, buf.as_mut_ptr()) != OK {
                            continue;
                        }
                        for p in buf.iter().take(n as usize) {
                            // Windows' display driver doesn't report per process.
                            if p.used == u64::MAX {
                                continue;
                            }
                            let held = card.procs.entry(p.pid).or_default();
                            *held = (*held).max(p.used);
                        }
                    }
                    if let Some(f) = self.samples {
                        let mut buf = [Sample::default(); MAX_PROCS];
                        let mut n = MAX_PROCS as c_uint;
                        match f(d, buf.as_mut_ptr(), &mut n, self.last_seen[i]) {
                            OK => {
                                let mut rows: Vec<(u32, u32)> = Vec::new();
                                for s in buf.iter().take(n as usize) {
                                    self.last_seen[i] = self.last_seen[i].max(s.stamp);
                                    match rows.iter_mut().find(|r| r.0 == s.pid) {
                                        Some(r) => r.1 = r.1.max(s.sm),
                                        None => rows.push((s.pid, s.sm)),
                                    }
                                }
                                card.sms = Some(rows);
                            }
                            // NOT_FOUND: nothing ran since the last sample.
                            6 => card.sms = Some(Vec::new()),
                            _ => {}
                        }
                    }
                }
                out.push(card);
            }
            out
        }
    }

    mod lib {
        use super::{c_void, CStr};

        #[cfg(target_os = "linux")]
        pub(super) fn open() -> Option<*mut c_void> {
            // SAFETY: a NUL-terminated library name; the handle is never closed.
            let h = unsafe { libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_LAZY) };
            (!h.is_null()).then_some(h)
        }

        #[cfg(target_os = "linux")]
        fn raw(h: *mut c_void, name: &CStr) -> *mut c_void {
            // SAFETY: `h` is a live dlopen handle.
            unsafe { libc::dlsym(h, name.as_ptr()) }
        }

        #[cfg(windows)]
        pub(super) fn open() -> Option<*mut c_void> {
            use windows_sys::Win32::System::LibraryLoader::{
                LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
            };
            let name: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
            // SAFETY: a NUL-terminated name, looked up in System32 only; the
            // module stays loaded for the process.
            let h = unsafe {
                LoadLibraryExW(
                    name.as_ptr(),
                    std::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            };
            (!h.is_null()).then_some(h)
        }

        #[cfg(windows)]
        fn raw(h: *mut c_void, name: &CStr) -> *mut c_void {
            use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
            // SAFETY: `h` is a loaded module and `name` is NUL-terminated.
            unsafe { GetProcAddress(h, name.as_ptr().cast()) }
                .map_or(std::ptr::null_mut(), |f| f as *mut c_void)
        }

        /// # Safety
        /// `F` is the function pointer type `name` has in the library.
        pub(super) unsafe fn sym<F: Copy>(h: *mut c_void, name: &CStr) -> Option<F> {
            assert_eq!(size_of::<F>(), size_of::<*mut c_void>());
            let p = raw(h, name);
            // SAFETY: the caller names the matching function type.
            (!p.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, F>(&p) })
        }
    }
}
