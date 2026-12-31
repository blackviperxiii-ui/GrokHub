//! Shared self-healing helpers for mesh sync stores: UUID v4 generation,
//! strict separation of I/O errors from corruption, private quarantine of
//! corrupt files and SQLite bundles, and persistent recovery state surfaced
//! calmly on the Devices page.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// Persistent recovery-state file under `{config_dir}`.
pub const RECOVERY_STATE_FILE: &str = "sync-recovery-state.json";

static RECOVERY_LOCK: Mutex<()> = Mutex::new(());

/// Generate a random RFC 4122 version 4 UUID string (lowercase hyphenated).
pub fn new_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        panic!("getrandom failed — refusing to mint a predictable logId");
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Distinguishes genuine file corruption from transient or permanent I/O errors.
///
/// Callers MUST NEVER quarantine or replace a file on [`StoreReadError::Io`].
#[derive(Debug)]
pub enum StoreReadError {
    /// The file exists and was read, but its contents are empty or invalid JSON.
    Corrupt(String),
    /// A filesystem/OS error (permission denied, transient lock, ENOSPC, etc.).
    Io(io::Error),
}

impl std::fmt::Display for StoreReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupt(msg) => write!(f, "corrupt store: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

/// Read and deserialize a JSON store while treating an existing empty file or
/// invalid JSON as [`StoreReadError::Corrupt`], missing files as `Ok(None)`,
/// and all OS/permission/disk errors as [`StoreReadError::Io`].
pub fn read_json_checked<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, StoreReadError> {
    // Read bytes first so invalid UTF-8 is classified as corruption, not I/O.
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(StoreReadError::Io(err)),
    };
    let raw = match String::from_utf8(bytes) {
        Ok(raw) => raw,
        Err(_) => {
            return Err(StoreReadError::Corrupt(
                "file exists but is not valid UTF-8".into(),
            ));
        }
    };
    if raw.trim().is_empty() {
        return Err(StoreReadError::Corrupt("file exists but is empty".into()));
    }
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw.as_str());
    serde_json::from_str::<T>(trimmed)
        .map(Some)
        .map_err(|err| StoreReadError::Corrupt(err.to_string()))
}

#[cfg(unix)]
fn enforce_private_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn enforce_private_mode(_path: &Path) {}

fn unique_quarantine_suffix(dir: &Path, names: &[String], now_ms: u64) -> String {
    let mut attempt = 0u64;
    loop {
        let suffix = if attempt == 0 {
            format!("{now_ms}")
        } else {
            format!("{now_ms}.{attempt}")
        };
        let collides = names.iter().any(|name| {
            let candidate = dir.join(format!("{name}.corrupt.{suffix}"));
            fs::symlink_metadata(&candidate).is_ok()
        });
        if !collides {
            return suffix;
        }
        attempt = attempt.saturating_add(1);
    }
}

/// Rename `path` to `<name>.corrupt.<timestamp>` (with a unique numeric suffix
/// on collision) in the same directory, keeping private file permissions.
/// Never overwrites an earlier quarantine file. If the rename fails, leaves
/// `path` untouched and returns `Err`.
pub fn quarantine_file(path: &Path, now_ms: u64) -> Result<PathBuf, String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("quarantine path has no parent: {}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("quarantine path has invalid file name: {}", path.display()))?
        .to_string();
    let suffix = unique_quarantine_suffix(dir, std::slice::from_ref(&name), now_ms);
    let dest = dir.join(format!("{name}.corrupt.{suffix}"));
    fs::rename(path, &dest).map_err(|err| format!("quarantine {name}: {err}"))?;
    enforce_private_mode(&dest);
    Ok(dest)
}

/// Quarantine a corrupt SQLite database together with its `-wal` and `-shm`
/// sidecar files under one shared unique `.corrupt.<suffix>`.
///
/// The caller MUST close all SQLite connections to `db_path` before calling.
/// If renaming `db_path` fails, leaves the original untouched and returns `Err`.
pub fn quarantine_sqlite_bundle(db_path: &Path, now_ms: u64) -> Result<PathBuf, String> {
    let dir = db_path
        .parent()
        .ok_or_else(|| format!("sqlite path has no parent: {}", db_path.display()))?;
    let name = db_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("sqlite path has invalid file name: {}", db_path.display()))?
        .to_string();
    let wal_name = format!("{name}-wal");
    let shm_name = format!("{name}-shm");
    let suffix = unique_quarantine_suffix(
        dir,
        &[name.clone(), wal_name.clone(), shm_name.clone()],
        now_ms,
    );

    let dest_db = dir.join(format!("{name}.corrupt.{suffix}"));
    fs::rename(db_path, &dest_db).map_err(|err| format!("quarantine {name}: {err}"))?;
    enforce_private_mode(&dest_db);

    for sidecar in [wal_name, shm_name] {
        let src = dir.join(&sidecar);
        if fs::symlink_metadata(&src).is_ok() {
            let dest = dir.join(format!("{sidecar}.corrupt.{suffix}"));
            if fs::rename(&src, &dest).is_ok() {
                enforce_private_mode(&dest);
            }
        }
    }
    Ok(dest_db)
}

/// Current lifecycle phase of sync store recovery.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecoveryPhase {
    #[default]
    Healthy,
    /// Rebuilding a quarantined store; outbound export of reconstructed data is
    /// held until a healthy peer pull reconciles.
    Recovering,
    /// Fresh/repaired store or index is ready and resyncing with peers.
    Resyncing,
    /// Repeated rebuild failure stopped recovery to prevent a tight loop.
    PausedError,
}

/// Metadata about one quarantined sync store (never contains file contents).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairedStoreRecord {
    pub store_name: String,
    pub quarantined_name: String,
    pub detected_at_ms: u64,
    pub phase: RecoveryPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Persisted recovery summary surfaced by the Devices page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRecoveryStatus {
    #[serde(default)]
    pub phase: RecoveryPhase,
    #[serde(default)]
    pub records: Vec<RepairedStoreRecord>,
    #[serde(default)]
    pub rebuild_failures: u32,
    #[serde(default)]
    pub outbound_paused: bool,
}

fn recovery_path(config_dir: &Path) -> PathBuf {
    config_dir.join(RECOVERY_STATE_FILE)
}

fn load_unlocked(config_dir: &Path) -> SyncRecoveryStatus {
    let path = recovery_path(config_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return SyncRecoveryStatus::default();
    };
    if raw.trim().is_empty() {
        return SyncRecoveryStatus::default();
    }
    serde_json::from_str::<SyncRecoveryStatus>(&raw).unwrap_or_default()
}

fn save_unlocked(config_dir: &Path, status: &SyncRecoveryStatus) {
    let path = recovery_path(config_dir);
    if status.phase == RecoveryPhase::Healthy
        && status.records.is_empty()
        && status.rebuild_failures == 0
        && !status.outbound_paused
    {
        let _ = fs::remove_file(path);
        return;
    }
    if let Ok(body) = serde_json::to_vec_pretty(status) {
        let _ = crate::work_file::write_private_atomic(&path, &body);
    }
}

/// Read the current persisted sync recovery status.
pub fn load_recovery_status(config_dir: &Path) -> SyncRecoveryStatus {
    let _guard = RECOVERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_unlocked(config_dir)
}

/// Record that a corrupt store was quarantined and enter recovery.
/// Never pass quarantined file contents or user data in `detail`.
pub fn record_store_repaired(
    config_dir: &Path,
    store_name: &str,
    quarantined_name: &str,
    now_ms: u64,
    phase: RecoveryPhase,
    detail: Option<String>,
    pause_outbound: bool,
) {
    let _guard = RECOVERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut status = load_unlocked(config_dir);
    status.phase = match (status.phase, phase) {
        (RecoveryPhase::PausedError, _) | (_, RecoveryPhase::PausedError) => {
            RecoveryPhase::PausedError
        }
        (RecoveryPhase::Recovering, _) | (_, RecoveryPhase::Recovering) => {
            RecoveryPhase::Recovering
        }
        (RecoveryPhase::Resyncing, _) | (_, RecoveryPhase::Resyncing) => RecoveryPhase::Resyncing,
        _ => RecoveryPhase::Healthy,
    };
    status.outbound_paused |= pause_outbound;
    status.records.retain(|r| r.store_name != store_name);
    status.records.push(RepairedStoreRecord {
        store_name: store_name.to_string(),
        quarantined_name: quarantined_name.to_string(),
        detected_at_ms: now_ms,
        phase,
        detail,
    });
    if status.records.len() > 24 {
        let drop_count = status.records.len() - 24;
        status.records.drain(..drop_count);
    }
    save_unlocked(config_dir, &status);
}

/// Mark recovery paused with an error after repeated rebuild failures.
pub fn mark_recovery_paused_error(
    config_dir: &Path,
    store_name: &str,
    now_ms: u64,
    detail: String,
) {
    let _guard = RECOVERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut status = load_unlocked(config_dir);
    status.phase = RecoveryPhase::PausedError;
    status.outbound_paused = true;
    status.rebuild_failures = status.rebuild_failures.saturating_add(1);
    if let Some(existing) = status
        .records
        .iter_mut()
        .find(|r| r.store_name == store_name)
    {
        existing.phase = RecoveryPhase::PausedError;
        existing.detected_at_ms = now_ms;
        existing.detail = Some(detail);
    } else {
        status.records.push(RepairedStoreRecord {
            store_name: store_name.to_string(),
            quarantined_name: String::new(),
            detected_at_ms: now_ms,
            phase: RecoveryPhase::PausedError,
            detail: Some(detail),
        });
    }
    save_unlocked(config_dir, &status);
}

/// Clear recovery state once peer reconciliation completes cleanly.
pub fn mark_recovery_settled(config_dir: &Path) {
    let _guard = RECOVERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let status = SyncRecoveryStatus::default();
    save_unlocked(config_dir, &status);
}

/// Whether outbound sync of reconstructed data is paused pending recovery.
pub fn is_outbound_paused(config_dir: &Path) -> bool {
    let _guard = RECOVERY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_unlocked(config_dir).outbound_paused
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-sync-recovery-{tag}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn uuid_v4_has_valid_format_and_uniqueness() {
        let a = new_uuid_v4();
        let b = new_uuid_v4();
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        let parts: Vec<&str> = a.split('-').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0].len(), 8);
        assert_eq!(parts[1].len(), 4);
        assert_eq!(parts[2].len(), 4);
        assert_eq!(parts[3].len(), 4);
        assert_eq!(parts[4].len(), 12);
        assert!(parts[2].starts_with('4'));
        assert!(matches!(
            parts[3].chars().next(),
            Some('8' | '9' | 'a' | 'b')
        ));
    }

    #[test]
    fn quarantine_uses_unique_suffix_and_private_permissions() {
        let dir = tmp("quarantine");
        let f = dir.join("mesh-sync-items.json");
        fs::write(&f, "{bad1").unwrap();
        let q1 = quarantine_file(&f, 1_700_000_000_000).unwrap();
        assert!(q1.ends_with("mesh-sync-items.json.corrupt.1700000000000"));
        assert!(!f.exists());

        fs::write(&f, "{bad2").unwrap();
        let q2 = quarantine_file(&f, 1_700_000_000_000).unwrap();
        assert_ne!(q1, q2);
        assert!(q2.ends_with("mesh-sync-items.json.corrupt.1700000000000.1"));
        assert_eq!(fs::read_to_string(&q1).unwrap(), "{bad1");
        assert_eq!(fs::read_to_string(&q2).unwrap(), "{bad2");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&q1).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_utf8_store_contents_are_corruption_not_io() {
        let dir = tmp("utf8");
        let path = dir.join("broken.json");
        fs::write(&path, [0xff, 0xfe, b'{', b'}']).unwrap();
        match read_json_checked::<serde_json::Value>(&path) {
            Err(StoreReadError::Corrupt(msg)) => {
                assert!(msg.contains("UTF-8"), "{msg}");
            }
            other => panic!("expected Corrupt for invalid UTF-8, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_status_persists_and_settles() {
        let dir = tmp("state");
        assert_eq!(load_recovery_status(&dir).phase, RecoveryPhase::Healthy);
        record_store_repaired(
            &dir,
            "mesh-sync-items.json",
            "mesh-sync-items.json.corrupt.123",
            123,
            RecoveryPhase::Recovering,
            Some("invalid JSON".into()),
            true,
        );
        assert!(is_outbound_paused(&dir));
        let st = load_recovery_status(&dir);
        assert_eq!(st.phase, RecoveryPhase::Recovering);
        assert_eq!(st.records.len(), 1);

        mark_recovery_settled(&dir);
        assert!(!is_outbound_paused(&dir));
        assert_eq!(load_recovery_status(&dir).phase, RecoveryPhase::Healthy);
        assert!(!recovery_path(&dir).exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
