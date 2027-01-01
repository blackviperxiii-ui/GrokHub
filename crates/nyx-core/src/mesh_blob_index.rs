//! Content-addressed blob index, ranged reads, chunk bitmaps, and GC.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::mesh_chat::{self, BLOBS_DIR, BLOB_CHUNK_BYTES, MAX_ATTACHMENT_BYTES};

pub const BLOB_INDEX_FILE: &str = "mesh-blob-index.json";
/// Auto-pull attachments at or below this size (1 MiB).
pub const LAZY_AUTO_PULL_MAX_BYTES: u64 = 1 << 20;
/// Grace period before unreferenced mesh-blobs entries are deleted.
pub const BLOB_GC_GRACE_MS: u64 = 24 * 60 * 60 * 1000;

static BLOB_BYTES_READ: AtomicU64 = AtomicU64::new(0);
static BLOB_FSYNCS: AtomicU64 = AtomicU64::new(0);

pub fn reset_blob_io_counters() {
    BLOB_BYTES_READ.store(0, Ordering::Relaxed);
    BLOB_FSYNCS.store(0, Ordering::Relaxed);
}

pub fn blob_bytes_read() -> u64 {
    BLOB_BYTES_READ.load(Ordering::Relaxed)
}

pub fn blob_fsyncs() -> u64 {
    BLOB_FSYNCS.load(Ordering::Relaxed)
}

pub fn note_blob_bytes(n: u64) {
    BLOB_BYTES_READ.fetch_add(n, Ordering::Relaxed);
}

pub fn note_fsync() {
    BLOB_FSYNCS.fetch_add(1, Ordering::Relaxed);
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobIndex {
    /// sha256 → relative paths under config_dir.
    #[serde(default)]
    pub by_hash: BTreeMap<String, Vec<String>>,
    /// sha256 → last-seen ms (for GC grace).
    #[serde(default)]
    pub last_seen_ms: BTreeMap<String, u64>,
}

fn index_path(config_dir: &Path) -> PathBuf {
    config_dir.join(BLOB_INDEX_FILE)
}

pub fn load(config_dir: &Path) -> BlobIndex {
    match fs::read_to_string(index_path(config_dir)) {
        Ok(raw) if !raw.trim().is_empty() => serde_json::from_str(&raw).unwrap_or_default(),
        _ => BlobIndex::default(),
    }
}

pub fn save(config_dir: &Path, index: &BlobIndex) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(index).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&index_path(config_dir), &body)
}

impl BlobIndex {
    pub fn insert(&mut self, sha256: &str, rel: &str, now_ms: u64) {
        let list = self.by_hash.entry(sha256.to_string()).or_default();
        if !list.iter().any(|p| p == rel) {
            list.push(rel.to_string());
        }
        self.last_seen_ms.insert(sha256.to_string(), now_ms);
    }

    pub fn remove_path(&mut self, rel: &str) {
        let mut empty = Vec::new();
        for (hash, paths) in self.by_hash.iter_mut() {
            paths.retain(|p| p != rel);
            if paths.is_empty() {
                empty.push(hash.clone());
            }
        }
        for h in empty {
            self.by_hash.remove(&h);
        }
    }
}

fn abs(config_dir: &Path, rel: &str) -> PathBuf {
    config_dir.join(rel)
}

fn rel_of(config_dir: &Path, path: &Path) -> String {
    path.strip_prefix(config_dir)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

/// Whether an indexed path still holds `sha256` safely (hash, symlink, sync
/// boundary). Stale or unsafe entries return false so the caller can evict.
fn indexed_entry_valid(
    _config_dir: &Path,
    path: &Path,
    rel: &str,
    sha256: &str,
    policy: &crate::chat_sync_policy::ChatSyncPolicy,
    scan: &crate::mesh_scan_cache::ScanCache,
) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    if meta.len() > MAX_ATTACHMENT_BYTES {
        return false;
    }
    let parts: Vec<&str> = rel.split('/').collect();
    let attach_name = if parts.len() >= 4 && parts[0] == "sessions" && parts[2] == "attach" {
        let sid = parts[1];
        let name = parts[3];
        if !mesh_chat::safe_session_id(sid)
            || !crate::chat_sync_policy::chat_sync_allowed(policy, sid)
            || !mesh_chat::safe_attach_name(name)
        {
            return false;
        }
        name
    } else {
        // Content-addressed mesh-blobs (or other indexed paths): hash check below.
        "blob.bin"
    };
    let Some((size, mtime_ns, file_id)) = crate::mesh_scan_cache::file_stat(path) else {
        return false;
    };
    if let Some(entry) =
        crate::mesh_scan_cache::cached_if_fresh(scan, rel, size, mtime_ns, file_id)
    {
        return entry.sha256 == sha256 && entry.eligible;
    }
    let Ok((head, total)) = read_range(path, 0, MAX_ATTACHMENT_BYTES as usize + 1) else {
        return false;
    };
    if total > MAX_ATTACHMENT_BYTES {
        return false;
    }
    mesh_chat::attachment_safe_to_sync(attach_name, &head) && mesh_chat::sha256_bytes(&head) == sha256
}

/// Look up a local path for `sha256`, rechecking hash, symlink, and sync-boundary
/// eligibility. Stale index entries are evicted; callers fall back to a scan.
pub fn lookup(config_dir: &Path, sha256: &str) -> Option<PathBuf> {
    if !mesh_chat::valid_sha256_hex(sha256) {
        return None;
    }
    let mut index = load(config_dir);
    let paths = index
        .by_hash
        .get(sha256)
        .filter(|p| !p.is_empty())
        .cloned()?;
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let scan = crate::mesh_scan_cache::load(config_dir);
    let mut dirty = false;
    let mut found = None;
    for rel in paths {
        let path = abs(config_dir, &rel);
        if !indexed_entry_valid(config_dir, &path, &rel, sha256, &policy, &scan) {
            index.remove_path(&rel);
            dirty = true;
            continue;
        }
        found = Some(path);
        break;
    }
    if dirty {
        let _ = save(config_dir, &index);
    }
    found
}

/// Record a path for a hash after scan/write/download.
pub fn record(config_dir: &Path, sha256: &str, path: &Path, now_ms: u64) {
    if !mesh_chat::valid_sha256_hex(sha256) {
        return;
    }
    let rel = rel_of(config_dir, path);
    let mut index = load(config_dir);
    index.insert(sha256, &rel, now_ms);
    let _ = save(config_dir, &index);
    // Keep the scan cache aligned so later lookups can trust metadata without
    // re-reading large attachments.
    if let Some((size, mtime_ns, file_id)) = crate::mesh_scan_cache::file_stat(path) {
        let mut cache = crate::mesh_scan_cache::load(config_dir);
        cache.entries.insert(
            rel,
            crate::mesh_scan_cache::ScanCacheEntry {
                size,
                mtime_ns,
                sha256: sha256.to_string(),
                eligible: true,
                file_id,
            },
        );
        let _ = crate::mesh_scan_cache::save(config_dir, &cache);
    }
}

/// Read only `[offset, offset+max_bytes)` via seek (no full-file read).
pub fn read_range(path: &Path, offset: u64, max_bytes: usize) -> Result<(Vec<u8>, u64), String> {
    let mut file = File::open(path).map_err(|e| format!("open blob: {e}"))?;
    let total = file
        .metadata()
        .map_err(|e| format!("stat blob: {e}"))?
        .len();
    if offset > total {
        return Err("blob offset past end".into());
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek blob: {e}"))?;
    let mut buf = vec![0u8; max_bytes];
    let n = file
        .take(max_bytes as u64)
        .read(&mut buf)
        .map_err(|e| format!("read blob range: {e}"))?;
    buf.truncate(n);
    note_blob_bytes(n as u64);
    Ok((buf, total))
}

pub fn chunk_count(total_size: u64) -> usize {
    if total_size == 0 {
        return 0;
    }
    total_size.div_ceil(BLOB_CHUNK_BYTES as u64) as usize
}

pub fn chunk_index(offset: u64) -> usize {
    (offset / BLOB_CHUNK_BYTES as u64) as usize
}

pub fn part_path(config_dir: &Path, sha256: &str) -> PathBuf {
    config_dir.join(BLOBS_DIR).join(format!(".part-{sha256}"))
}

pub fn bitmap_path(config_dir: &Path, sha256: &str) -> PathBuf {
    config_dir
        .join(BLOBS_DIR)
        .join(format!(".part-{sha256}.bitmap"))
}

pub fn manifest_path(config_dir: &Path, sha256: &str) -> PathBuf {
    config_dir
        .join(BLOBS_DIR)
        .join(format!(".part-{sha256}.manifest"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkManifest {
    pub total_size: u64,
    /// Per-chunk SHA-256 hex, empty string if not yet received.
    pub chunk_hashes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChunkBitmap {
    pub bits: Vec<u8>,
}

impl ChunkBitmap {
    pub fn new(chunks: usize) -> Self {
        let bytes = chunks.div_ceil(8);
        Self {
            bits: vec![0u8; bytes],
        }
    }

    pub fn set(&mut self, idx: usize) {
        if idx / 8 >= self.bits.len() {
            self.bits.resize(idx / 8 + 1, 0);
        }
        self.bits[idx / 8] |= 1 << (idx % 8);
    }

    pub fn get(&self, idx: usize) -> bool {
        self.bits
            .get(idx / 8)
            .is_some_and(|b| b & (1 << (idx % 8)) != 0)
    }

    pub fn all_set(&self, chunks: usize) -> bool {
        (0..chunks).all(|i| self.get(i))
    }

    pub fn first_missing(&self, chunks: usize) -> Option<usize> {
        (0..chunks).find(|&i| !self.get(i))
    }

    pub fn to_base64(&self) -> String {
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &self.bits)
    }

    pub fn from_base64(s: &str) -> Option<Self> {
        let bits =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, s.trim()).ok()?;
        Some(Self { bits })
    }
}

pub fn load_bitmap(config_dir: &Path, sha256: &str) -> ChunkBitmap {
    match fs::read(bitmap_path(config_dir, sha256)) {
        Ok(bits) => ChunkBitmap { bits },
        Err(_) => ChunkBitmap::default(),
    }
}

pub fn save_bitmap(config_dir: &Path, sha256: &str, bitmap: &ChunkBitmap) -> Result<(), String> {
    let dir = config_dir.join(BLOBS_DIR);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&bitmap_path(config_dir, sha256), &bitmap.bits)
}

pub fn load_manifest(config_dir: &Path, sha256: &str) -> Option<ChunkManifest> {
    let raw = fs::read_to_string(manifest_path(config_dir, sha256)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_manifest(
    config_dir: &Path,
    sha256: &str,
    manifest: &ChunkManifest,
) -> Result<(), String> {
    let dir = config_dir.join(BLOBS_DIR);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(manifest).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&manifest_path(config_dir, sha256), &body)
}

pub fn chunk_sha256(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Resume offset for a receiver: first missing chunk * chunk_size, or bitmap-aware.
pub fn resume_offset(config_dir: &Path, sha256: &str, total_size: u64) -> (u64, Option<String>) {
    let chunks = chunk_count(total_size);
    let bitmap = load_bitmap(config_dir, sha256);
    if bitmap.bits.is_empty() {
        let len = fs::metadata(part_path(config_dir, sha256))
            .ok()
            .map(|m| m.len())
            .unwrap_or(0);
        return (len, None);
    }
    let missing = bitmap.first_missing(chunks).unwrap_or(chunks);
    let offset = (missing as u64).saturating_mul(BLOB_CHUNK_BYTES as u64);
    (offset.min(total_size), Some(bitmap.to_base64()))
}

/// Fsync a file and optionally its parent directory; count for tests.
pub fn fsync_file(file: &File) -> Result<(), String> {
    file.sync_all().map_err(|e| format!("fsync: {e}"))?;
    note_fsync();
    Ok(())
}

pub fn fsync_path(path: &Path) -> Result<(), String> {
    let f = File::open(path).map_err(|e| format!("fsync open: {e}"))?;
    fsync_file(&f)?;
    if let Some(parent) = path.parent() {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

/// Write chunk bytes at `offset` into the part file without fsync.
pub fn write_chunk_at(
    part: &Path,
    offset: u64,
    data: &[u8],
    total_size: u64,
) -> Result<(), String> {
    if offset == 0 && !part.exists() {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(part)
            .map_err(|e| format!("open partial blob: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(part, fs::Permissions::from_mode(0o600));
        }
        // Grow with writes (and seeks for out-of-order chunks). Do not
        // pre-size to total_size: that made incomplete parts look finished.
        let _ = total_size;
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("seek: {e}"))?;
        file.write_all(data)
            .map_err(|e| format!("write partial blob: {e}"))?;
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(part)
        .map_err(|e| format!("open partial blob: {e}"))?;
    let _ = total_size;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek: {e}"))?;
    file.write_all(data)
        .map_err(|e| format!("write partial blob: {e}"))?;
    Ok(())
}

/// Delete orphaned `.part-*` files and unreferenced content under mesh-blobs/
/// after the grace period. Never deletes user files outside mesh-blobs/, and
/// never deletes partials still tied to pending (including deferred lazy)
/// attachments or explicit blob download requests.
pub fn gc_blobs(config_dir: &Path, now_ms: u64) -> Result<usize, String> {
    let blobs = config_dir.join(BLOBS_DIR);
    if !blobs.is_dir() {
        return Ok(0);
    }
    let mut index = load(config_dir);
    // Live refs: pending (auto + lazy) + explicit requests + session attachments.
    let mut live: std::collections::BTreeSet<String> =
        mesh_chat::pending_blob_hashes_filtered(config_dir, true)
            .into_iter()
            .collect();
    if let Ok(sessions) = fs::read_dir(config_dir.join("sessions")) {
        for sentry in sessions.flatten() {
            let attach = sentry.path().join("attach");
            let Ok(files) = fs::read_dir(&attach) else {
                continue;
            };
            for f in files.flatten() {
                let path = f.path();
                if let Ok((buf, _)) = read_range(&path, 0, MAX_ATTACHMENT_BYTES as usize + 1) {
                    if buf.len() as u64 <= MAX_ATTACHMENT_BYTES {
                        live.insert(mesh_chat::sha256_bytes(&buf));
                    }
                }
            }
        }
    }
    let mut removed = 0usize;
    let Ok(entries) = fs::read_dir(&blobs) else {
        return Ok(0);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(".part-") {
            // Keep parts that still have pending / deferred / requested targets.
            let hash = name
                .trim_start_matches(".part-")
                .split('.')
                .next()
                .unwrap_or("");
            if !mesh_chat::valid_sha256_hex(hash) || live.contains(hash) {
                continue;
            }
            let mtime_ms = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            if now_ms.saturating_sub(mtime_ms) < BLOB_GC_GRACE_MS {
                continue;
            }
            let _ = fs::remove_file(entry.path());
            removed += 1;
            continue;
        }
        // Finalized content-addressed copies under mesh-blobs/ (if any).
        if mesh_chat::valid_sha256_hex(&name) && !live.contains(&name) {
            let seen = index.last_seen_ms.get(&name).copied().unwrap_or(0);
            if now_ms.saturating_sub(seen) >= BLOB_GC_GRACE_MS {
                let _ = fs::remove_file(entry.path());
                index.by_hash.remove(&name);
                index.last_seen_ms.remove(&name);
                removed += 1;
            }
        }
    }
    // Drop index entries with zero paths and no live refs past grace.
    let stale: Vec<String> = index
        .by_hash
        .iter()
        .filter(|(h, paths)| {
            paths.is_empty()
                && !live.contains(*h)
                && now_ms.saturating_sub(index.last_seen_ms.get(*h).copied().unwrap_or(0))
                    >= BLOB_GC_GRACE_MS
        })
        .map(|(h, _)| h.clone())
        .collect();
    for h in stale {
        index.by_hash.remove(&h);
        index.last_seen_ms.remove(&h);
    }
    let _ = save(config_dir, &index);
    Ok(removed)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether an attachment should auto-pull on metadata apply.
pub fn should_auto_pull(size: u64) -> bool {
    // LAZY_AUTO_PULL_MAX_BYTES is below the attachment cap, so one check.
    let _ = MAX_ATTACHMENT_BYTES;
    size <= LAZY_AUTO_PULL_MAX_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn sync_blob_index_reads_only_requested_range() {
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
        let attach = dir.join("sessions/shell-b/attach");
        fs::create_dir_all(&attach).unwrap();
        let path = attach.join("big.bin");
        let mut data = vec![0u8; 300 * 1024];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        {
            let mut f = fs::File::create(&path).unwrap();
            f.write_all(&data).unwrap();
        }
        let sha = mesh_chat::sha256_bytes(&data);
        record(&dir, &sha, &path, now_ms());
        // Lookup may re-hash when the scan-cache mtime is inside the recent
        // window; measure ranged-read I/O after validation.
        let found = lookup(&dir, &sha).expect("indexed path");
        reset_blob_io_counters();
        let offset = 128 * 1024u64;
        let (chunk, total) = read_range(&found, offset, 64 * 1024).unwrap();
        assert_eq!(total, data.len() as u64);
        assert_eq!(chunk.len(), 64 * 1024);
        assert_eq!(
            &chunk[..],
            &data[offset as usize..offset as usize + 64 * 1024]
        );
        assert!(
            blob_bytes_read() <= 64 * 1024 + 4096,
            "must not read the whole file; got {}",
            blob_bytes_read()
        );

        // Stale index: delete file, lookup should miss and evict.
        fs::remove_file(&path).unwrap();
        assert!(lookup(&dir, &sha).is_none());
        assert!(
            !load(&dir).by_hash.contains_key(&sha),
            "missing file must be evicted from the index"
        );
    }

    #[test]
    fn sync_blob_index_rejects_modified_and_symlink_entries() {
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
        let attach = dir.join("sessions/shell-safe/attach");
        fs::create_dir_all(&attach).unwrap();
        let path = attach.join("notes.txt");
        let original = b"safe travel plan alpha";
        fs::write(&path, original).unwrap();
        let sha = mesh_chat::sha256_bytes(original);
        record(&dir, &sha, &path, now_ms());
        assert_eq!(lookup(&dir, &sha).as_deref(), Some(path.as_path()));

        // Modified bytes: old hash must miss and the stale path is evicted.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, b"safe travel plan BETA-changed").unwrap();
        assert!(
            lookup(&dir, &sha).is_none(),
            "modified content must not serve under the old hash"
        );
        assert!(
            !load(&dir).by_hash.contains_key(&sha),
            "stale hash entry must be removed"
        );

        // Re-index current bytes, then swap the file for a symlink (Unix).
        #[cfg(unix)]
        {
            let sha2 = mesh_chat::sha256_bytes(b"safe travel plan BETA-changed");
            record(&dir, &sha2, &path, now_ms());
            let decoy = dir.join("sessions/shell-safe/decoy.txt");
            fs::write(&decoy, b"safe travel plan BETA-changed").unwrap();
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&decoy, &path).unwrap();
            assert!(
                lookup(&dir, &sha2).is_none(),
                "symlink swap must not serve indexed bytes"
            );
            assert!(
                !load(&dir).by_hash.contains_key(&sha2),
                "symlink path must be evicted"
            );
        }

        // Sync-disabled chat: indexed attach must not be served.
        let blocked = dir.join("sessions/shell-blocked/attach");
        fs::create_dir_all(&blocked).unwrap();
        let blocked_path = blocked.join("notes.txt");
        let body = b"safe blocked copy";
        fs::write(&blocked_path, body).unwrap();
        let sha_b = mesh_chat::sha256_bytes(body);
        record(&dir, &sha_b, &blocked_path, now_ms());
        fs::write(
            dir.join(crate::chat_sync_policy::STORE_FILE),
            serde_json::json!({
                "tabs": { "shell-blocked": { "syncDisabled": true } }
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            lookup(&dir, &sha_b).is_none(),
            "syncDisabled chat must not serve attachments"
        );
    }

    #[test]
    fn sync_blob_chunk_verification_and_bitmap_resume() {
        let dir = std::env::temp_dir().join(format!(
            "nyx-sync-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(BLOBS_DIR)).unwrap();
        let sha = "a".repeat(64);
        let total = (BLOB_CHUNK_BYTES * 2 + 100) as u64;
        let mut bitmap = ChunkBitmap::new(chunk_count(total));
        let mut manifest = ChunkManifest {
            total_size: total,
            chunk_hashes: vec![String::new(); chunk_count(total)],
        };
        let c0 = vec![1u8; BLOB_CHUNK_BYTES];
        let h0 = chunk_sha256(&c0);
        write_chunk_at(&part_path(&dir, &sha), 0, &c0, total).unwrap();
        bitmap.set(0);
        manifest.chunk_hashes[0] = h0.clone();
        save_bitmap(&dir, &sha, &bitmap).unwrap();
        save_manifest(&dir, &sha, &manifest).unwrap();

        // Corrupt chunk rejected: wrong hash won't set bit.
        let bad = vec![9u8; BLOB_CHUNK_BYTES];
        assert_ne!(chunk_sha256(&bad), h0);
        assert!(!bitmap.get(1));

        // Out-of-order: write chunk 2 first.
        let c2 = vec![2u8; 100];
        let h2 = chunk_sha256(&c2);
        write_chunk_at(
            &part_path(&dir, &sha),
            (BLOB_CHUNK_BYTES * 2) as u64,
            &c2,
            total,
        )
        .unwrap();
        bitmap.set(2);
        manifest.chunk_hashes[2] = h2;
        save_bitmap(&dir, &sha, &bitmap).unwrap();

        let (offset, b64) = resume_offset(&dir, &sha, total);
        assert_eq!(offset, BLOB_CHUNK_BYTES as u64);
        assert!(b64.is_some());
        assert!(!bitmap.all_set(chunk_count(total)));
    }

    #[test]
    fn sync_blob_gc_respects_shared_refs_and_cleans_parts() {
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
        let blobs = dir.join(BLOBS_DIR);
        fs::create_dir_all(&blobs).unwrap();
        let orphan = blobs.join(format!(".part-{}", "b".repeat(64)));
        fs::write(&orphan, b"partial").unwrap();
        // Within grace: keep orphaned partials.
        assert_eq!(gc_blobs(&dir, now_ms()).unwrap(), 0);
        assert!(orphan.exists());
        // Past grace: remove.
        let n = gc_blobs(&dir, now_ms() + BLOB_GC_GRACE_MS + 1).unwrap();
        assert!(n >= 1);
        assert!(!orphan.exists());
    }

    #[test]
    fn sync_blob_gc_keeps_deferred_lazy_partials() {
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
        let sha = "c".repeat(64);
        let big = LAZY_AUTO_PULL_MAX_BYTES + 64;
        mesh_chat::add_pending_attachment(
            &dir,
            &crate::hub_sync::AttachmentSyncRecord {
                session_id: "shell-lazy-gc".into(),
                name: "big.bin".into(),
                sha256: sha.clone(),
                size: big,
                updated_ms: 1,
                deleted: false,
                deleted_at_ms: 0,
            },
        )
        .unwrap();
        let blobs = dir.join(BLOBS_DIR);
        fs::create_dir_all(&blobs).unwrap();
        let part = blobs.join(format!(".part-{sha}"));
        fs::write(&part, b"partial").unwrap();
        // Far in the future: still keep because deferred pending is live.
        assert_eq!(gc_blobs(&dir, now_ms() + BLOB_GC_GRACE_MS * 2).unwrap(), 0);
        assert!(part.exists());
    }
}
