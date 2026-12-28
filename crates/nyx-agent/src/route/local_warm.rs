//! How warm a load was: how much of the model file sat in the OS page cache
//! before the server started, and how long the first reply after a load took
//! to read its prompt. Both go into `local_health.jsonl`, so the preloader
//! and the KV snapshots can show what they saved on each device.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

/// Percent of `path` resident in the page cache, or `None` when the file
/// can't be read. Linux and macOS ask the kernel (`mincore` on a map, which
/// reads nothing from disk). Windows has no public call for this, so it
/// times a spread of small reads instead ([`windows`]); those warm about
/// half a megabyte of the file.
pub fn resident_pct(path: &Path) -> Option<u8> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        unix::resident_pct(path)
    }
    #[cfg(windows)]
    {
        windows::resident_pct(path)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = path;
        None
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use std::os::fd::AsRawFd;
    use std::path::Path;

    pub fn resident_pct(path: &Path) -> Option<u8> {
        // SAFETY: sysconf has no preconditions.
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        if page == 0 {
            return None;
        }
        let shards = nyx_core::gguf::existing_shards(path);
        if shards.is_empty() {
            return None;
        }
        let mut total_resident = 0usize;
        let mut total_pages = 0usize;
        for shard in &shards {
            let file = std::fs::File::open(shard).ok()?;
            let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
            if len == 0 {
                continue;
            }
            // SAFETY: a read-only shared map of an open file; the result is
            // checked against MAP_FAILED and unmapped below.
            let addr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if addr == libc::MAP_FAILED {
                return None;
            }
            let pages = len.div_ceil(page);
            let mut vec = vec![0u8; pages];
            // SAFETY: `addr..addr+len` is the mapping made above and `vec` holds
            // one byte per page of it (macOS types the bytes as `c_char`).
            let ok = unsafe { libc::mincore(addr, len, vec.as_mut_ptr().cast()) } == 0;
            // SAFETY: unmaps exactly the mapping made above.
            unsafe { libc::munmap(addr, len) };
            if !ok {
                return None;
            }
            // Bit 0 is "in core" on both (MINCORE_INCORE on macOS).
            total_resident += vec.iter().filter(|b| **b & 1 == 1).count();
            total_pages += pages;
        }
        if total_pages == 0 {
            return None;
        }
        u8::try_from(total_resident * 100 / total_pages).ok()
    }
}

/// Reads this fast came from the cache: a cached 4 KiB read is a copy plus a
/// system call (a few microseconds), while even a fast NVMe drive takes tens
/// of microseconds for a random 4 KiB read that misses.
pub const CACHED_READ_US: u64 = 20;
/// Small reads spread over the file for the Windows estimate.
pub const SAMPLES: u64 = 128;

/// Percent of timed reads that came back at cache speed.
pub fn cached_share(read_us: &[u64]) -> Option<u8> {
    if read_us.is_empty() {
        return None;
    }
    let hits = read_us.iter().filter(|us| **us < CACHED_READ_US).count();
    u8::try_from(hits * 100 / read_us.len()).ok()
}

/// Where the `i`th of [`SAMPLES`] reads lands in a file of `len` bytes:
/// evenly spaced, each on a 4 KiB boundary.
pub fn sample_offset(i: u64, len: u64) -> u64 {
    (len / SAMPLES).saturating_mul(i) & !4095
}

#[cfg(windows)]
mod windows {
    use std::os::windows::fs::{FileExt, OpenOptionsExt};
    use std::path::Path;
    use std::time::Instant;

    /// `FILE_FLAG_RANDOM_ACCESS`: no read-ahead, so each sample reads only
    /// its own 4 KiB and a miss stays a miss.
    const RANDOM_ACCESS: u32 = 0x1000_0000;

    pub fn resident_pct(path: &Path) -> Option<u8> {
        let shards = nyx_core::gguf::existing_shards(path);
        if shards.is_empty() {
            return None;
        }
        let mut opened = Vec::with_capacity(shards.len());
        let mut total_len = 0u64;
        for shard in &shards {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(RANDOM_ACCESS)
                .open(shard)
                .ok()?;
            let len = file.metadata().ok()?.len();
            if len > 0 {
                opened.push((file, len));
                total_len = total_len.saturating_add(len);
            }
        }
        if total_len < 4096 * super::SAMPLES {
            return None;
        }
        let mut buf = [0u8; 4096];
        let mut times = Vec::with_capacity(super::SAMPLES as usize);
        for i in 0..super::SAMPLES {
            let mut target = super::sample_offset(i, total_len);
            let mut hit = None;
            for (file, len) in &opened {
                if target + 4096 <= *len {
                    hit = Some((file, target));
                    break;
                }
                if target < *len {
                    hit = (*len >= 4096).then_some((file, (*len - 4096) & !4095));
                    break;
                }
                target -= *len;
            }
            let (file, off) = hit?;
            let began = Instant::now();
            file.seek_read(&mut buf, off).ok()?;
            times.push(u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX));
        }
        super::cached_share(&times)
    }
}

/// Set when a server finishes loading; the first chat reply after it logs
/// its prompt time and clears it.
static FIRST_PENDING: AtomicBool = AtomicBool::new(false);

/// A server just finished loading: time the next reply.
pub fn note_loaded() {
    FIRST_PENDING.store(true, Ordering::SeqCst);
}

/// The first reply after a load: `(prompt_ms, prompt tokens, tokens reused
/// from cache)`, once per load. Later replies return `None`.
pub fn take_first_reply(reply: &Value) -> Option<(u64, u64, u64)> {
    let t = &reply["timings"];
    let ms = t["prompt_ms"].as_f64()?;
    if !FIRST_PENDING.swap(false, Ordering::SeqCst) {
        return None;
    }
    Some((
        ms.max(0.0).round() as u64,
        t["prompt_n"].as_u64().unwrap_or(0),
        t["cache_n"].as_u64().unwrap_or(0),
    ))
}

/// The `start` line's detail: the file name plus how much of it was cached,
/// and the drafter's file name (`mtp` for heads inside the model) when the
/// launch drafts.
pub fn start_detail(
    name: Option<&str>,
    cached_pct: Option<u8>,
    draft: Option<&super::local_spec::DraftArgs>,
) -> Option<String> {
    let base = match (name, cached_pct) {
        (Some(n), Some(p)) => Some(format!("{n}, {p}% cached in RAM")),
        (Some(n), None) => Some(n.to_string()),
        (None, Some(p)) => Some(format!("{p}% cached in RAM")),
        (None, None) => None,
    };
    let Some(d) = draft else {
        return base;
    };
    let file = d
        .model
        .as_deref()
        .and_then(Path::file_name)
        .map_or_else(|| "mtp".into(), |f| f.to_string_lossy());
    Some(match base {
        Some(b) => format!("{b} draft={file}"),
        None => format!("draft={file}"),
    })
}

/// The `first_reply` line's detail.
pub fn first_reply_detail(prompt_n: u64, cache_n: u64) -> String {
    format!("prompt {prompt_n} tokens, {cache_n} from cache")
}

/// Shader and kernel caches for the engine, each only when the user hasn't
/// set it (`is_set`): a bigger Mesa cache (AMD and Intel on Linux) and the
/// largest CUDA JIT cache, so compiled GPU work survives between loads.
pub fn cache_env(is_set: impl Fn(&str) -> bool) -> Vec<(&'static str, &'static str)> {
    [
        ("MESA_SHADER_CACHE_MAX_SIZE", "8G"),
        ("CUDA_CACHE_MAXSIZE", "4294967296"),
    ]
    .into_iter()
    .filter(|(k, _)| !is_set(k))
    .collect()
}

/// Facts for the load mode choice.
#[derive(Debug, Clone, Copy)]
pub struct LoadFacts {
    /// Every layer goes to the GPU, so RAM keeps nothing of the model.
    pub whole_on_gpu: bool,
    pub mlock: bool,
    pub file_mb: u64,
    pub free_ram_mb: Option<u64>,
    pub cached_pct: Option<u8>,
    /// The engine takes `--load-mode dio`.
    pub engine_dio: bool,
}

/// RAM left free after a load before reading through the cache is skipped.
pub const DIO_SPARE_MB: u64 = 4 * 1024;

/// Load straight from disk (`--load-mode dio`), skipping the page cache: a
/// cold file going wholly to the GPU on a machine short of RAM, where a
/// cached copy would only push other programs out. Anything already cached,
/// partly offloaded, locked, or unknown keeps the engine's default.
pub fn direct_load(f: LoadFacts) -> bool {
    f.engine_dio
        && f.whole_on_gpu
        && !f.mlock
        && f.cached_pct.is_some_and(|p| p < 20)
        && f.free_ram_mb
            .is_some_and(|free| free < f.file_mb.saturating_add(DIO_SPARE_MB))
}

const WARM_BACKENDS_FILE: &str = "warm_backends.json";

static WARM_BACKENDS: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Stable key identifying a `(backend, engine_build)` kernel/shader cache pair.
/// Any engine upgrade or switch to a new GPU backend (e.g. ROCm, Vulkan, SYCL,
/// CUDA, Metal) produces a fresh key so first-load compilation timeouts apply.
pub fn backend_warm_key(
    backend: nyx_core::local_profile::Backend,
    engine_build: Option<u32>,
) -> String {
    let build = engine_build
        .map(|b| format!("b{b}"))
        .unwrap_or_else(|| "unknown".into());
    format!("{}:{build}", backend.label().to_ascii_lowercase())
}

fn warm_backends_path(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join("local").join(WARM_BACKENDS_FILE)
}

fn read_warm_backends(config_dir: &Path) -> std::collections::BTreeSet<String> {
    std::fs::read_to_string(warm_backends_path(config_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// True when `(backend, engine_build)` has not yet completed a healthy load on
/// this machine, meaning shader/kernel caches (such as ROCm Tensile/HIPRTC or
/// Vulkan SPIR-V pipelines) may still need cold compilation.
pub fn is_first_load_backend(
    config_dir: &Path,
    backend: nyx_core::local_profile::Backend,
    engine_build: Option<u32>,
) -> bool {
    let key = backend_warm_key(backend, engine_build);
    let mem_hit = WARM_BACKENDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key);
    if mem_hit {
        return false;
    }
    let disk = read_warm_backends(config_dir);
    if disk.contains(&key) {
        WARM_BACKENDS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key);
        return false;
    }
    true
}

/// Record that `(backend, engine_build)` completed a healthy load so future
/// starts on the same backend and engine build use the warm timeout.
pub fn mark_backend_warm(
    config_dir: &Path,
    backend: nyx_core::local_profile::Backend,
    engine_build: Option<u32>,
) {
    let key = backend_warm_key(backend, engine_build);
    WARM_BACKENDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone());
    let path = warm_backends_path(config_dir);
    let mut disk = read_warm_backends(config_dir);
    if disk.insert(key) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(&disk) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, format!("{text}\n")).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn clear_warm_backends_for_test() {
    WARM_BACKENDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_first_reply_after_a_load_is_timed() {
        let reply = json!({"timings": {"prompt_ms": 412.6, "prompt_n": 2100, "cache_n": 0}});
        let _ = take_first_reply(&reply);
        assert_eq!(take_first_reply(&reply), None, "nothing pending");
        note_loaded();
        assert_eq!(
            take_first_reply(&json!({})),
            None,
            "no timings keeps it pending"
        );
        assert_eq!(take_first_reply(&reply), Some((413, 2100, 0)));
        assert_eq!(take_first_reply(&reply), None, "second reply is not timed");
    }

    #[test]
    fn details_read_plainly() {
        assert_eq!(
            start_detail(Some("m.gguf"), Some(87), None).as_deref(),
            Some("m.gguf, 87% cached in RAM")
        );
        assert_eq!(
            start_detail(Some("m.gguf"), None, None).as_deref(),
            Some("m.gguf")
        );
        assert_eq!(start_detail(None, None, None), None);
        // A drafting launch names its drafter file, or `mtp` for heads
        // inside the model, so the log shows the draft went out.
        let mut heads = super::super::local_spec::DraftArgs {
            kind: nyx_core::local_draft::DraftKind::Mtp,
            model: Some("/home/user/GrokHub/models/drafters/heads-BF16.gguf".into()),
            on_gpu: true,
            flags: Default::default(),
        };
        assert_eq!(
            start_detail(Some("m.gguf"), Some(87), Some(&heads)).as_deref(),
            Some("m.gguf, 87% cached in RAM draft=heads-BF16.gguf")
        );
        heads.model = None;
        assert_eq!(
            start_detail(Some("m.gguf"), None, Some(&heads)).as_deref(),
            Some("m.gguf draft=mtp")
        );
        assert_eq!(
            start_detail(None, None, Some(&heads)).as_deref(),
            Some("draft=mtp")
        );
        assert_eq!(
            first_reply_detail(2100, 40),
            "prompt 2100 tokens, 40 from cache"
        );
    }

    #[test]
    fn caches_the_user_set_are_left_alone() {
        assert_eq!(cache_env(|_| false).len(), 2);
        let only_cuda = cache_env(|k| k == "MESA_SHADER_CACHE_MAX_SIZE");
        assert_eq!(only_cuda, vec![("CUDA_CACHE_MAXSIZE", "4294967296")]);
    }

    #[test]
    fn only_a_cold_whole_gpu_load_on_tight_ram_skips_the_cache() {
        let tight = LoadFacts {
            whole_on_gpu: true,
            mlock: false,
            file_mb: 15_000,
            free_ram_mb: Some(12_000),
            cached_pct: Some(3),
            engine_dio: true,
        };
        assert!(direct_load(tight));
        assert!(!direct_load(LoadFacts {
            free_ram_mb: Some(15_000 + DIO_SPARE_MB),
            ..tight
        }));
        assert!(!direct_load(LoadFacts {
            cached_pct: Some(80),
            ..tight
        }));
        assert!(!direct_load(LoadFacts {
            cached_pct: None,
            ..tight
        }));
        assert!(!direct_load(LoadFacts {
            whole_on_gpu: false,
            ..tight
        }));
        assert!(!direct_load(LoadFacts {
            mlock: true,
            ..tight
        }));
        assert!(!direct_load(LoadFacts {
            engine_dio: false,
            ..tight
        }));
    }

    #[test]
    fn the_windows_estimate_counts_cache_speed_reads() {
        assert_eq!(cached_share(&[]), None);
        assert_eq!(cached_share(&[3, 4, 5, 6]), Some(100));
        assert_eq!(cached_share(&[3, 90, 4, 400]), Some(50));
        assert_eq!(cached_share(&[CACHED_READ_US, 2_000]), Some(0));
        let len = 7 * 1024 * 1024 * 1024 + 123;
        assert_eq!(sample_offset(0, len), 0);
        for i in 0..SAMPLES {
            let at = sample_offset(i, len);
            assert_eq!(at % 4096, 0);
            assert!(at + 4096 <= len);
        }
        assert!(sample_offset(SAMPLES - 1, len) > len / 2);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_file_just_written_reads_as_cached() {
        let dir = std::env::temp_dir().join(format!("gh-local-warm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmp");
        let file = dir.join("m.gguf");
        std::fs::write(&file, vec![7u8; 64 * 1024]).expect("write");
        let pct = resident_pct(&file).expect("the kernel reports residency");
        assert!(pct > 50, "freshly written pages sit in the cache: {pct}%");

        let s1 = dir.join("split-00001-of-00002.gguf");
        let s2 = dir.join("split-00002-of-00002.gguf");
        std::fs::write(&s1, vec![1u8; 8 * 1024]).expect("write s1");
        std::fs::write(&s2, vec![2u8; 64 * 1024]).expect("write s2");
        let split_pct = resident_pct(&s1).expect("split residency across shards");
        assert!(
            split_pct > 50,
            "freshly written split shards sit in the cache: {split_pct}%"
        );

        assert_eq!(resident_pct(&dir.join("missing")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_load_backend_tracks_warmth_per_backend_and_engine_build() {
        use nyx_core::local_profile::Backend;
        clear_warm_backends_for_test();
        let dir = crate::harness::test_dir("warm-backends");
        assert!(is_first_load_backend(&dir, Backend::Rocm, Some(13695)));
        assert!(is_first_load_backend(&dir, Backend::Vulkan, Some(13695)));

        mark_backend_warm(&dir, Backend::Rocm, Some(13695));
        assert!(!is_first_load_backend(&dir, Backend::Rocm, Some(13695)));
        // A different backend or newer engine build still counts as first load.
        assert!(is_first_load_backend(&dir, Backend::Vulkan, Some(13695)));
        assert!(is_first_load_backend(&dir, Backend::Rocm, Some(14000)));

        // Persisted to disk: survives clearing the in-memory set.
        clear_warm_backends_for_test();
        assert!(!is_first_load_backend(&dir, Backend::Rocm, Some(13695)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
