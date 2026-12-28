//! Live memory and GPU use for the local model's metrics. Each reading is
//! optional: a machine without a reader reports what it can and leaves the
//! rest unknown.

use serde::Serialize;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const PROBE_BUDGET: std::time::Duration = std::time::Duration::from_millis(800);

#[cfg(any(target_os = "linux", target_os = "macos", test))]
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    pub used_mb: u64,
    pub total_mb: u64,
}

impl Memory {
    #[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
    fn new(used_mb: u64, total_mb: u64) -> Option<Self> {
        (total_mb > 0).then_some(Self {
            used_mb: used_mb.min(total_mb),
            total_mb,
        })
    }

    pub fn pct(self) -> f64 {
        self.used_mb as f64 * 100.0 / self.total_mb.max(1) as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GpuReader {
    NvidiaSmi,
    Sysfs,
    RocmSmi,
    Dxgi,
    AppleUnified,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub ram: Option<Memory>,
    pub vram: Option<Memory>,
    pub gpu_pct: Option<u8>,
    pub reader: Option<GpuReader>,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Card {
    vram: Memory,
    pct: Option<u8>,
}

#[cfg(any(target_os = "linux", windows, test))]
fn largest(cards: impl IntoIterator<Item = Card>) -> Option<Card> {
    cards.into_iter().max_by_key(|c| c.vram.total_mb)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn pct(v: f64) -> Option<u8> {
    v.is_finite().then(|| v.clamp(0.0, 100.0).round() as u8)
}

/// Reads usage and remembers which GPU reader answered, so a missing tool is
/// not started again on every sample.
#[derive(Default)]
pub struct Sampler {
    #[cfg(any(target_os = "linux", windows))]
    gpu: Option<GpuReader>,
    #[cfg(any(target_os = "linux", windows))]
    misses: u8,
    #[cfg(target_os = "macos")]
    ram_total: Option<u64>,
    #[cfg(windows)]
    engines: Option<windows_engines::Engines>,
}

impl Sampler {
    pub fn sample(&mut self) -> Usage {
        let ram = self.ram();
        let (reader, card) = match self.gpu(ram) {
            Some((reader, card)) => (Some(reader), Some(card)),
            None => (None, None),
        };
        Usage {
            ram,
            vram: card.map(|c| c.vram),
            gpu_pct: card.and_then(|c| c.pct),
            reader,
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows, test)))]
struct Card {
    vram: Memory,
    pct: Option<u8>,
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl Sampler {
    fn ram(&mut self) -> Option<Memory> {
        None
    }
    fn gpu(&mut self, _ram: Option<Memory>) -> Option<(GpuReader, Card)> {
        None
    }
}

#[cfg(any(target_os = "linux", windows))]
fn os_ram() -> Option<Memory> {
    let total = super::ram_mb()?;
    let free = super::free_ram_now()?;
    Memory::new(total.saturating_sub(free), total)
}

#[cfg(any(target_os = "linux", windows))]
fn nvidia(budget: std::time::Duration) -> Option<Card> {
    let text = super::run_with_budget(
        "nvidia-smi",
        &[
            "--query-gpu=memory.used,memory.total,utilization.gpu",
            "--format=csv,noheader,nounits",
        ],
        budget,
    )?;
    parse_nvidia(&text)
}

/// `memory.used, memory.total, utilization.gpu` rows in MiB.
#[cfg(any(target_os = "linux", windows, test))]
fn parse_nvidia(text: &str) -> Option<Card> {
    largest(text.lines().filter_map(|line| {
        let mut cols = line.split(',').map(str::trim);
        let used = cols.next()?.parse().ok()?;
        let total = cols.next()?.parse().ok()?;
        Some(Card {
            vram: Memory::new(used, total)?,
            pct: cols.next().and_then(|c| c.parse().ok()).and_then(pct),
        })
    }))
}

/// A tool's first start can be slow, so discovery waits longer and tries twice.
#[cfg(any(target_os = "linux", windows))]
const DISCOVERY_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(any(target_os = "linux", windows))]
const DISCOVERY_TRIES: u8 = 2;

#[cfg(any(target_os = "linux", windows))]
impl Sampler {
    fn ram(&mut self) -> Option<Memory> {
        os_ram()
    }

    fn gpu(&mut self, _ram: Option<Memory>) -> Option<(GpuReader, Card)> {
        if let Some(reader) = self.gpu {
            return self.read(reader, PROBE_BUDGET).map(|c| (reader, c));
        }
        if self.misses >= DISCOVERY_TRIES {
            return None;
        }
        let found = Self::READERS
            .iter()
            .find_map(|&reader| self.read(reader, DISCOVERY_BUDGET).map(|c| (reader, c)));
        match found {
            Some((reader, _)) => self.gpu = Some(reader),
            None => self.misses += 1,
        }
        found
    }
}

#[cfg(target_os = "linux")]
impl Sampler {
    const READERS: [GpuReader; 3] = [GpuReader::NvidiaSmi, GpuReader::Sysfs, GpuReader::RocmSmi];

    fn read(&mut self, reader: GpuReader, budget: std::time::Duration) -> Option<Card> {
        match reader {
            GpuReader::NvidiaSmi => nvidia(budget),
            GpuReader::Sysfs => sysfs(std::path::Path::new("/sys/class/drm")),
            GpuReader::RocmSmi => parse_rocm(&super::run_with_budget(
                "rocm-smi",
                &["--showmeminfo", "vram", "--showuse", "--json"],
                budget,
            )?),
            GpuReader::Dxgi | GpuReader::AppleUnified => None,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn sysfs(root: &std::path::Path) -> Option<Card> {
    let num = |p: std::path::PathBuf| std::fs::read_to_string(p).ok()?.trim().parse::<u64>().ok();
    largest(std::fs::read_dir(root).ok()?.flatten().filter_map(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            return None;
        }
        let dev = e.path().join("device");
        let total = num(dev.join("mem_info_vram_total"))?;
        let used = num(dev.join("mem_info_vram_used"))?;
        Some(Card {
            vram: Memory::new(used / MIB, total / MIB)?,
            pct: num(dev.join("gpu_busy_percent")).and_then(|v| pct(v as f64)),
        })
    }))
}

/// `rocm-smi --showmeminfo vram --showuse --json`.
#[cfg(any(target_os = "linux", test))]
fn parse_rocm(text: &str) -> Option<Card> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let num = |card: &serde_json::Value, key: &str| {
        let f = card.get(key)?;
        f.as_f64().or_else(|| f.as_str()?.trim().parse().ok())
    };
    largest(v.as_object()?.values().filter_map(|card| {
        let total = num(card, "VRAM Total Memory (B)")?;
        let used = num(card, "VRAM Total Used Memory (B)")?;
        Some(Card {
            vram: Memory::new(used as u64 / MIB, total as u64 / MIB)?,
            pct: num(card, "GPU use (%)").and_then(pct),
        })
    }))
}

#[cfg(windows)]
impl Sampler {
    const READERS: [GpuReader; 2] = [GpuReader::Dxgi, GpuReader::NvidiaSmi];

    fn read(&mut self, reader: GpuReader, budget: std::time::Duration) -> Option<Card> {
        match reader {
            GpuReader::Dxgi => {
                let mut card = largest(super::windows_vram::usage().into_iter().filter_map(
                    |(used, total)| {
                        Some(Card {
                            vram: Memory::new(used, total)?,
                            pct: None,
                        })
                    },
                ))?;
                if self.engines.is_none() {
                    self.engines = windows_engines::Engines::open();
                }
                card.pct = self.engines.as_ref().and_then(|e| e.sample());
                Some(card)
            }
            GpuReader::NvidiaSmi => nvidia(budget),
            GpuReader::Sysfs | GpuReader::RocmSmi | GpuReader::AppleUnified => None,
        }
    }
}

#[cfg(windows)]
pub(crate) mod windows_engines {
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
        PDH_MORE_DATA,
    };

    /// `\GPU Engine(*)\Utilization Percentage`, kept open between samples
    /// because a rate counter compares against its previous collection.
    pub(crate) struct Engines {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
    }

    // SAFETY: PDH handles are not tied to a thread, and the owning sampler is
    // only reached through a mutex.
    unsafe impl Send for Engines {}

    impl Engines {
        pub(crate) fn open() -> Option<Self> {
            let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage\0"
                .encode_utf16()
                .collect();
            // SAFETY: out-pointers to locals; the query is closed on failure or in Drop.
            unsafe {
                let mut query = std::ptr::null_mut();
                if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                    return None;
                }
                let mut counter = std::ptr::null_mut();
                if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
                PdhCollectQueryData(query);
                Some(Self { query, counter })
            }
        }

        pub(super) fn sample(&self) -> Option<u8> {
            nyx_core::wind_down::external_gpu_from_pdh(&self.rows()?, None)
        }

        /// Every engine instance's utilization since the last collection.
        pub(crate) fn rows(&self) -> Option<Vec<(String, f64)>> {
            // SAFETY: the first call sizes the buffer, the second fills it; every
            // item's name points into that buffer, which outlives the loop.
            unsafe {
                if PdhCollectQueryData(self.query) != 0 {
                    return None;
                }
                let (mut size, mut count) = (0u32, 0u32);
                let sized = PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    std::ptr::null_mut(),
                );
                if sized != PDH_MORE_DATA || size == 0 {
                    return None;
                }
                let item = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                let mut buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> =
                    Vec::with_capacity((size as usize).div_ceil(item));
                if PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    buf.as_mut_ptr(),
                ) != 0
                    || count as usize > buf.capacity()
                {
                    return None;
                }
                buf.set_len(count as usize);
                let rows: Vec<(String, f64)> = buf
                    .iter()
                    .filter_map(|it| {
                        if it.szName.is_null() {
                            return None;
                        }
                        let mut n = 0;
                        while *it.szName.add(n) != 0 {
                            n += 1;
                        }
                        let name =
                            String::from_utf16_lossy(std::slice::from_raw_parts(it.szName, n));
                        Some((name, it.FmtValue.Anonymous.doubleValue))
                    })
                    .collect();
                Some(rows)
            }
        }
    }

    impl Drop for Engines {
        fn drop(&mut self) {
            // SAFETY: the query came from PdhOpenQueryW and is closed once.
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl Sampler {
    fn ram(&mut self) -> Option<Memory> {
        if self.ram_total.is_none() {
            self.ram_total = super::ram_mb();
        }
        let total = self.ram_total?;
        let used = vm_stat_used_mb(&super::run_with_budget("vm_stat", &[], PROBE_BUDGET)?)?;
        Memory::new(used, total)
    }

    fn gpu(&mut self, ram: Option<Memory>) -> Option<(GpuReader, Card)> {
        if !cfg!(target_arch = "aarch64") {
            return None;
        }
        let text = super::run_with_budget(
            "ioreg",
            &["-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"],
            PROBE_BUDGET,
        )?;
        let card = parse_ioreg(&text, ram?.total_mb)?;
        Some((GpuReader::AppleUnified, card))
    }
}

/// Active, wired and compressed pages from `vm_stat`.
#[cfg(any(target_os = "macos", test))]
fn vm_stat_used_mb(text: &str) -> Option<u64> {
    let page: u64 = text
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let pages = |key: &str| -> Option<u64> {
        text.lines()
            .find_map(|l| l.strip_prefix(key))?
            .trim()
            .trim_end_matches('.')
            .parse()
            .ok()
    };
    let used = pages("Pages active:")?
        + pages("Pages wired down:")?
        + pages("Pages occupied by compressor:").unwrap_or(0);
    Some(used.saturating_mul(page) / MIB)
}

/// GPU memory in use and utilization from `ioreg -c IOAccelerator`. Apple
/// Silicon shares system memory, so the pool is the unified share of RAM.
#[cfg(any(target_os = "macos", test))]
fn parse_ioreg(text: &str, ram_mb: u64) -> Option<Card> {
    let field = |key: &str| -> Option<u64> {
        text.split(&format!("\"{key}\"="))
            .skip(1)
            .filter_map(|rest| {
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                digits.parse::<u64>().ok()
            })
            .max()
    };
    let used = field("In use system memory")?;
    let pool = ram_mb * nyx_core::local_picker::UNIFIED_PERCENT / 100;
    Some(Card {
        vram: Memory::new(used / MIB, pool)?,
        pct: field("Device Utilization %").and_then(|v| pct(v as f64)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(used_mb: u64, total_mb: u64) -> Memory {
        Memory { used_mb, total_mb }
    }

    #[test]
    fn nvidia_rows_pick_the_largest_card() {
        assert_eq!(
            parse_nvidia("1000, 4096, 10\n6000, 12288, 87\n"),
            Some(Card {
                vram: mem(6000, 12288),
                pct: Some(87)
            })
        );
        assert_eq!(parse_nvidia("512, 8192, [N/A]").map(|c| c.pct), Some(None));
        assert_eq!(parse_nvidia("No devices were found"), None);
    }

    #[test]
    fn rocm_json_reads_bytes_and_use() {
        let text = r#"{"card0":{"GPU use (%)":"42","VRAM Total Memory (B)":"8589934592","VRAM Total Used Memory (B)":"2147483648"},"system":{"Driver version":"6.0"}}"#;
        assert_eq!(
            parse_rocm(text),
            Some(Card {
                vram: mem(2048, 8192),
                pct: Some(42)
            })
        );
        assert_eq!(parse_rocm("not json"), None);
    }

    #[test]
    fn sysfs_reads_the_card_and_skips_connectors() {
        let root = std::env::temp_dir().join(format!("nyx-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dev = root.join("card0/device");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("mem_info_vram_total"), (8192 * MIB).to_string()).unwrap();
        std::fs::write(dev.join("mem_info_vram_used"), (3072 * MIB).to_string()).unwrap();
        std::fs::write(dev.join("gpu_busy_percent"), "65\n").unwrap();
        let conn = root.join("card0-DP-1/device");
        std::fs::create_dir_all(&conn).unwrap();
        std::fs::write(conn.join("mem_info_vram_total"), (99999 * MIB).to_string()).unwrap();
        std::fs::write(conn.join("mem_info_vram_used"), "0").unwrap();
        assert_eq!(
            sysfs(&root),
            Some(Card {
                vram: mem(3072, 8192),
                pct: Some(65)
            })
        );
        assert_eq!(sysfs(&root.join("missing")), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn macos_readers_report_unified_memory() {
        let vm = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free: 100.\nPages active: 65536.\nPages wired down: 32768.\nPages occupied by compressor: 32768.\n";
        assert_eq!(vm_stat_used_mb(vm), Some(2048));
        let io = r#""PerformanceStatistics" = {"Alloc system memory"=4294967296,"Device Utilization %"=31,"In use system memory"=2147483648}"#;
        assert_eq!(
            parse_ioreg(io, 10_000),
            Some(Card {
                vram: mem(2048, 7000),
                pct: Some(31)
            })
        );
        assert_eq!(parse_ioreg("{}", 10_000), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_machine_reports_its_ram() {
        let usage = Sampler::default().sample();
        let ram = usage.ram.expect("ram");
        assert!(ram.total_mb > 0 && ram.used_mb > 0 && ram.used_mb <= ram.total_mb);
    }
}
