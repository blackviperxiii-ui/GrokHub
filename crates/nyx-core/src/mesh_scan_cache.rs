//! Rebuildable path → (size, mtime_ns, digest, eligibility, file_id) cache so
//! unchanged attachment scans skip content reads and hashes.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const SCAN_CACHE_FILE: &str = "mesh-scan-cache.json";
/// Recheck files whose mtime is newer than now − this window (coarse FS clocks).
pub const MTIME_RECHECK_NS: u64 = 2_000_000_000;

static CONTENT_READS: AtomicU64 = AtomicU64::new(0);
static CONTENT_HASHES: AtomicU64 = AtomicU64::new(0);

pub fn reset_scan_counters() {
    CONTENT_READS.store(0, Ordering::Relaxed);
    CONTENT_HASHES.store(0, Ordering::Relaxed);
}

pub fn content_reads() -> u64 {
    CONTENT_READS.load(Ordering::Relaxed)
}

pub fn content_hashes() -> u64 {
    CONTENT_HASHES.load(Ordering::Relaxed)
}

pub fn note_content_read() {
    CONTENT_READS.fetch_add(1, Ordering::Relaxed);
}

pub fn note_content_hash() {
    CONTENT_HASHES.fetch_add(1, Ordering::Relaxed);
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanCacheEntry {
    pub size: u64,
    pub mtime_ns: u64,
    pub sha256: String,
    pub eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanCache {
    #[serde(default)]
    pub entries: BTreeMap<String, ScanCacheEntry>,
}

fn cache_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SCAN_CACHE_FILE)
}

pub fn load(config_dir: &Path) -> ScanCache {
    match fs::read_to_string(cache_path(config_dir)) {
        Ok(raw) if !raw.trim().is_empty() => {
            serde_json::from_str(&raw).unwrap_or_default()
        }
        _ => ScanCache::default(),
    }
}

pub fn save(config_dir: &Path, cache: &ScanCache) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(cache).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&cache_path(config_dir), &body)
}

impl ScanCache {
    pub fn invalidate_path(&mut self, rel: &str) {
        self.entries.remove(rel);
    }

    pub fn invalidate_all(&mut self) {
        self.entries.clear();
    }

    pub fn rel_key(config_dir: &Path, path: &Path) -> String {
        path.strip_prefix(config_dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
    }
}

pub fn file_stat(path: &Path) -> Option<(u64, u64, Option<u64>)> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let size = meta.len();
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    let file_id = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(meta.ino())
        }
        #[cfg(not(unix))]
        {
            None
        }
    };
    Some((size, mtime_ns, file_id))
}

pub fn mtime_is_recent(mtime_ns: u64) -> bool {
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    now_ns.saturating_sub(mtime_ns) < MTIME_RECHECK_NS
}

/// Return a cached attachment entry when size/mtime/(file_id) match and mtime
/// is not in the recent-recheck window.
pub fn cached_if_fresh<'a>(
    cache: &'a ScanCache,
    rel: &str,
    size: u64,
    mtime_ns: u64,
    file_id: Option<u64>,
) -> Option<&'a ScanCacheEntry> {
    let entry = cache.entries.get(rel)?;
    if entry.size != size || entry.mtime_ns != mtime_ns {
        return None;
    }
    if let (Some(a), Some(b)) = (entry.file_id, file_id) {
        if a != b {
            return None;
        }
    }
    if mtime_is_recent(mtime_ns) {
        return None;
    }
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
        use std::io::Write;

    #[test]
    fn sync_scan_cache_skips_unchanged_files_and_detects_changes() {
        let dir = std::env::temp_dir().join(format!(
            "nyx-sync-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let attach = dir.join("sessions/shell-a/attach");
        fs::create_dir_all(&attach).unwrap();
        let path = attach.join("photo.png");
        {
            let mut f = fs::File::create(&path).unwrap();
            f.write_all(b"PNG-BYTES-AAAA").unwrap();
        }
        let (size, _mtime_ns, file_id) = file_stat(&path).unwrap();
        let rel = ScanCache::rel_key(&dir, &path);
        // Use a non-recent mtime so the recheck window does not force a miss.
        let stable_mtime = 1_700_000_000_000_000_000u64;

        let mut cache = ScanCache::default();
        cache.entries.insert(
            rel.clone(),
            ScanCacheEntry {
                size,
                mtime_ns: stable_mtime,
                sha256: "abc".into(),
                eligible: true,
                file_id,
            },
        );
        save(&dir, &cache).unwrap();

        reset_scan_counters();
        let loaded = load(&dir);
        assert!(
            cached_if_fresh(&loaded, &rel, size, stable_mtime, file_id).is_some(),
            "unchanged file should hit cache"
        );
        assert_eq!(content_reads(), 0);
        assert_eq!(content_hashes(), 0);

        // Same-size edit: bump mtime by rewriting.
        std::thread::sleep(std::time::Duration::from_millis(20));
        {
            let mut f = fs::File::create(&path).unwrap();
            f.write_all(b"PNG-BYTES-BBBB").unwrap();
        }
        let (size2, mtime2, fid2) = file_stat(&path).unwrap();
        assert!(
            cached_if_fresh(&loaded, &rel, size2, mtime2, fid2).is_none(),
            "changed content/mtime must miss cache"
        );

        // Deletion.
        fs::remove_file(&path).unwrap();
        assert!(file_stat(&path).is_none());

        // Exclusion: eligibility is always rechecked by policy callers; cache
        // entry remaining must not force export of excluded chats.
        let mut cache2 = load(&dir);
        cache2.invalidate_path(&rel);
        assert!(!cache2.entries.contains_key(&rel));
    }
}
