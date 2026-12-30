//! Dedicated video memory, not the HIP/CUDA/Vulkan driver's free-memory
//! estimate (which can include pageable/shared memory under WDDM).
use nyx_core::local_profile::{GpuVendor, LocalProfile};

const MIB: u64 = 1024 * 1024;

#[derive(Debug)]
pub(crate) struct AdapterRoom {
    pub vendor: GpuVendor,
    pub total_mb: u64,
    pub room_mb: u64,
}

/// DXGI's local-segment budget is a process-specific estimate, not a
/// guarantee for a new child. Clamp it further by physical memory less
/// the adapter-wide dedicated usage when the OS counter is available.
pub(crate) fn room_mb(
    total: u64,
    budget: u64,
    caller_usage: u64,
    adapter_usage: Option<u64>,
) -> u64 {
    let physical_free = total.saturating_sub(adapter_usage.unwrap_or(caller_usage));
    budget.saturating_sub(caller_usage).min(physical_free) / MIB
}

/// A fresh constraint may only shrink, never enlarge, a previous free-memory
/// reading. Match adapters by vendor and dedicated size; identical cards get
/// the smallest matching room, so one busy card cannot borrow another's room.
pub(crate) fn constrain(mut p: LocalProfile, rows: &[AdapterRoom]) -> LocalProfile {
    for gpu in p.gpus.iter_mut().filter(|gpu| gpu.discrete()) {
        let cap = rows
            .iter()
            .filter(|row| row.vendor == gpu.vendor && row.total_mb.abs_diff(gpu.vram_mb) <= 256)
            .map(|row| row.room_mb)
            .min();
        // No OS budget and no existing memory reading: do not plan against
        // the entire installed VRAM as if it were free.
        gpu.free_vram_mb = Some(
            cap.or(gpu.free_vram_mb)
                .unwrap_or(0)
                .min(gpu.free_vram_mb.unwrap_or(gpu.vram_mb))
                .min(gpu.vram_mb),
        );
    }
    p
}

#[cfg(windows)]
pub(crate) fn limit_profile(p: LocalProfile) -> LocalProfile {
    if p.os != "windows" || !p.gpus.iter().any(|gpu| gpu.discrete()) {
        return p;
    }
    constrain(p, &windows::read())
}

/// The PDH instance of an adapter's LUID.
pub(crate) fn luid_key(high: u32, low: u32) -> String {
    format!("luid_0x{high:08x}_0x{low:08x}_phys_0")
}

/// One adapter's local segment, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Segment {
    pub luid: (u32, u32),
    pub total: u64,
    /// `QueryVideoMemoryInfo` Budget.
    pub budget: u64,
    /// `QueryVideoMemoryInfo` CurrentUsage of this process.
    pub usage: u64,
}

/// Every hardware adapter's DXGI local segment.
#[cfg(windows)]
pub(crate) fn segments() -> Vec<Segment> {
    windows::segments()
}

/// Raw values of a PDH counter array, keyed by lowercased instance.
#[cfg(windows)]
pub(crate) fn raw_counters(path: &str) -> std::collections::BTreeMap<String, u64> {
    windows::raw_counters(path)
}

/// `(used, total)` MiB of each adapter's dedicated memory, across all processes.
#[cfg(windows)]
pub(crate) fn usage() -> Vec<(u64, u64)> {
    windows::usage()
}

#[cfg(windows)]
mod windows {
    use super::{room_mb, AdapterRoom, GpuVendor, MIB};
    use ::windows::core::Interface;
    use ::windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
        DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    };
    use std::collections::BTreeMap;
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetRawCounterArrayW,
        PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_HQUERY, PDH_MORE_DATA,
        PDH_RAW_COUNTER_ITEM_W,
    };

    /// Adapter-wide dedicated allocations (all processes), keyed by DXGI LUID.
    /// Raw instantaneous counter values are bytes. Missing data stays unknown.
    fn dedicated_usage() -> BTreeMap<String, u64> {
        raw_counters("\\GPU Adapter Memory(*)\\Dedicated Usage\0")
    }

    /// A raw PDH counter array's values, keyed by lowercased instance.
    pub(super) fn raw_counters(path: &str) -> BTreeMap<String, u64> {
        struct Query(PDH_HQUERY);
        impl Drop for Query {
            fn drop(&mut self) {
                // SAFETY: the query was opened successfully and is owned here.
                unsafe { PdhCloseQuery(self.0) };
            }
        }
        let mut rows = BTreeMap::new();
        let path: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        // SAFETY: out pointers target locals; the buffer is aligned for
        // PDH_RAW_COUNTER_ITEM_W, and is live while reading its name pointers.
        unsafe {
            let mut query = std::ptr::null_mut();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return rows;
            }
            let query = Query(query);
            let mut counter = std::ptr::null_mut();
            if PdhAddEnglishCounterW(query.0, path.as_ptr(), 0, &mut counter) != 0
                || PdhCollectQueryData(query.0) != 0
            {
                return rows;
            }
            let (mut bytes, mut count) = (0u32, 0u32);
            if PdhGetRawCounterArrayW(counter, &mut bytes, &mut count, std::ptr::null_mut())
                != PDH_MORE_DATA
                || bytes == 0
            {
                return rows;
            }
            let item_size = std::mem::size_of::<PDH_RAW_COUNTER_ITEM_W>();
            let mut buf =
                Vec::<PDH_RAW_COUNTER_ITEM_W>::with_capacity((bytes as usize).div_ceil(item_size));
            if PdhGetRawCounterArrayW(counter, &mut bytes, &mut count, buf.as_mut_ptr()) != 0
                || count as usize > buf.capacity()
            {
                return rows;
            }
            buf.set_len(count as usize);
            let start = buf.as_ptr().addr();
            let end = start + bytes as usize;
            for item in &buf {
                if !matches!(
                    item.RawValue.CStatus,
                    PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                ) || item.szName.is_null()
                {
                    continue;
                }
                // PDH names live in the returned buffer. Bound the UTF-16
                // scan by its end even if the provider returns malformed data.
                let addr = item.szName.addr();
                if addr < start || addr >= end || addr % std::mem::align_of::<u16>() != 0 {
                    continue;
                }
                let max_units = (end - addr) / std::mem::size_of::<u16>();
                let mut len = 0;
                while len < max_units && *item.szName.add(len) != 0 {
                    len += 1;
                }
                if len == max_units {
                    continue;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                if let Ok(value) = u64::try_from(item.RawValue.FirstValue) {
                    rows.insert(name.to_ascii_lowercase(), value);
                }
            }
        }
        rows
    }

    pub(super) fn usage() -> Vec<(u64, u64)> {
        let usage = dedicated_usage();
        let mut rows = Vec::new();
        // SAFETY: COM interfaces are managed by windows-rs.
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
                return rows;
            };
            for index in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(index) else {
                    break;
                };
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                let total = desc.DedicatedVideoMemory as u64;
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || total < 2048 * MIB {
                    continue;
                }
                let luid = format!(
                    "luid_0x{:08x}_0x{:08x}_phys_0",
                    desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
                );
                if let Some(used) = usage.get(&luid) {
                    rows.push((used / MIB, total / MIB));
                }
            }
        }
        rows
    }

    pub(super) fn segments() -> Vec<super::Segment> {
        let mut rows = Vec::new();
        // SAFETY: as in `read`.
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
                return rows;
            };
            for index in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(index) else {
                    break;
                };
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                let total = desc.DedicatedVideoMemory as u64;
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || total < 2048 * MIB {
                    continue;
                }
                let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() else {
                    continue;
                };
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if adapter3
                    .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
                    .is_err()
                {
                    continue;
                }
                rows.push(super::Segment {
                    luid: (desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart),
                    total,
                    budget: info.Budget,
                    usage: info.CurrentUsage,
                });
            }
        }
        rows
    }

    pub(super) fn read() -> Vec<AdapterRoom> {
        let usage = dedicated_usage();
        let mut rows = Vec::new();
        // SAFETY: COM interfaces are managed by windows-rs; QueryVideoMemoryInfo
        // writes to an initialized local struct. Node zero is the physical
        // adapter's local segment, never system/shared memory.
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
                return rows;
            };
            for index in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(index) else {
                    break;
                };
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                let total = desc.DedicatedVideoMemory as u64;
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || total < 2048 * MIB {
                    continue;
                }
                let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() else {
                    continue;
                };
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if adapter3
                    .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
                    .is_err()
                {
                    continue;
                }
                let luid = format!(
                    "luid_0x{:08x}_0x{:08x}_phys_0",
                    desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
                );
                rows.push(AdapterRoom {
                    vendor: GpuVendor::from_pci_id(&format!("0x{:04x}", desc.VendorId)),
                    total_mb: total / MIB,
                    room_mb: room_mb(
                        total,
                        info.Budget,
                        info.CurrentUsage,
                        usage.get(&luid).copied(),
                    ),
                });
            }
        }
        rows
    }
}
