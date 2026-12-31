//! A locked read-modify-write for single keys of the desktop app's `app.json`.
//! The shell flips switches the cabin also reads (`focusHelp`) without
//! rewriting the rest of the file: unknown keys stay, two writers in this
//! process or in two processes don't lose each other's change, and a file
//! that can't be read as a JSON object is never overwritten.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const FILE_NAME: &str = "app.json";
const PREF_SYNC_META_FILE: &str = "sync-prefs-meta.json";

/// Explicit safe allowlist of `app.json` preference keys eligible for E2EE
/// device sync: appearance, personality, and chip/behavior preferences only.
/// Strictly excludes device hardware, local paths, `preferred_model`,
/// `AccessMode`, `ConsentLedger`, endpoints, and secrets.
pub const SAFE_APP_PREF_KEYS: &[&str] = &[
    // Appearance
    "theme",
    "reduceMotion",
    "chatObjectives",
    "imagineWall",
    // Personality
    "personality",
    "explicitPersonalities",
    "adultConfirmed",
    "dynamicChat",
    "quipHeat",
    // Chip / behavior preferences
    "behavior",
    "alwaysCollapseThoughts",
    "showThinking",
    "promptCleanup",
    "focusHelp",
    "selfImproveQuiet",
    "autoFixes",
    "proactiveReminders",
    "pauseFailingAutomations",
    "skillCurator",
    "goalPin",
    "focusStep",
    "memory_writes",
    "dreamHour",
    "amrRetentionDays",
    "personalLocations",
];

/// Opt-in for syncing saved personal locations. Default false.
pub const SYNC_PERSONAL_LOCATIONS_KEY: &str = "syncPersonalLocations";

/// The key older builds kept a personality pick under. Nyx is the only
/// voice, so it always reads, syncs and saves as empty (Nyx).
const PERSONALITY_KEY: &str = "personality";

/// `value` as stored under `key`: a personality pick is always empty.
fn one_voice(key: &str, value: &Value) -> Value {
    if key == PERSONALITY_KEY {
        Value::String(String::new())
    } else {
        value.clone()
    }
}

/// Every legacy personality pick in `map` reads as empty, so the next save
/// writes it that way.
fn single_voice(map: &mut Map<String, Value>) {
    if let Some(v) = map.get_mut(PERSONALITY_KEY) {
        *v = one_voice(PERSONALITY_KEY, v);
    }
}

/// True when `key` belongs to the safe cross-device sync allowlist.
pub fn is_safe_pref_key(key: &str) -> bool {
    SAFE_APP_PREF_KEYS.contains(&key)
}
const LOCK_NAME: &str = "app.json.lock";
/// A lock file older than this belongs to a writer that died.
const STALE_LOCK: Duration = Duration::from_secs(10);
const TRIES: u32 = 100;
const WAIT: Duration = Duration::from_millis(20);

static IN_PROCESS: Mutex<()> = Mutex::new(());

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE_NAME)
}

/// The file's top-level object. A missing file is an empty object; anything
/// else that doesn't parse as an object is an error, so nothing writes over it.
/// A leading byte-order mark is skipped, as the router's reader does.
pub fn read(config_dir: &Path) -> Result<Map<String, Value>, String> {
    let text = match std::fs::read_to_string(path(config_dir)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(format!("Couldn't read {FILE_NAME}: {e}")),
    };
    match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
        Ok(Value::Object(mut map)) => {
            single_voice(&mut map);
            Ok(map)
        }
        _ => Err(format!(
            "{FILE_NAME} isn't readable, so nothing was changed."
        )),
    }
}

/// A true/false key; absent or any other type reads as `default`.
pub fn bool_or(config_dir: &Path, key: &str, default: bool) -> bool {
    read(config_dir)
        .ok()
        .and_then(|m| m.get(key).and_then(Value::as_bool))
        .unwrap_or(default)
}

struct FileLock(PathBuf);

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn lock_file(config_dir: &Path) -> Result<FileLock, String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let lock = config_dir.join(LOCK_NAME);
    for _ in 0..TRIES {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
        {
            Ok(_) => return Ok(FileLock(lock)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = std::fs::metadata(&lock)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| SystemTime::now().duration_since(t).ok())
                    .is_some_and(|age| age > STALE_LOCK);
                if stale {
                    let _ = std::fs::remove_file(&lock);
                } else {
                    std::thread::sleep(WAIT);
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(format!("{FILE_NAME} is busy. Try again."))
}

/// Set each key, keeping every other key as it is.
pub fn patch(config_dir: &Path, changes: &[(&str, Value)]) -> Result<(), String> {
    edit(config_dir, |map| {
        for (key, value) in changes {
            map.insert((*key).to_string(), value.clone());
        }
    })
}

fn snapshot_safe(map: &Map<String, Value>) -> BTreeMap<String, Option<Value>> {
    let mut out = BTreeMap::new();
    for key in SAFE_APP_PREF_KEYS {
        out.insert((*key).to_string(), map.get(*key).cloned());
    }
    out
}

fn stamp_pref_edits(
    config_dir: &Path,
    before: &BTreeMap<String, Option<Value>>,
    after: &Map<String, Value>,
) {
    let now = crate::now_ms();
    let mut meta = read_pref_sync_meta(config_dir);
    let mut dirty = false;
    for key in SAFE_APP_PREF_KEYS {
        let prev = before.get(*key).cloned().flatten();
        let next = after.get(*key).cloned();
        if prev == next {
            continue;
        }
        let hlc = crate::sync_clock::tick_now(config_dir, "local", now)
            .unwrap_or_else(|_| crate::sync_clock::Hlc::from_ms(now, "local"));
        match next {
            Some(val) => {
                let hash = hex::encode(pref_value_hash(&val));
                meta.keys.insert(
                    (*key).to_string(),
                    PrefSyncStamp {
                        hash,
                        updated_ms: hlc.physical_ms.max(now),
                        hlc,
                        gone: false,
                    },
                );
            }
            None => {
                meta.keys.insert(
                    (*key).to_string(),
                    PrefSyncStamp {
                        hash: String::new(),
                        updated_ms: hlc.physical_ms.max(now),
                        hlc,
                        gone: true,
                    },
                );
            }
        }
        dirty = true;
    }
    if dirty {
        let _ = write_pref_sync_meta(config_dir, &meta);
    }
}

/// Change the top-level object under the lock (set or remove keys); every
/// key `change` leaves alone stays as it is.
pub fn edit(config_dir: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
    let _in_process = IN_PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let _file = lock_file(config_dir)?;
    let mut map = read(config_dir)?;
    let before = snapshot_safe(&map);
    change(&mut map);
    single_voice(&mut map);
    let wakes_sync = snapshot_safe(&map) != before;
    let text =
        serde_json::to_string_pretty(&Value::Object(map.clone())).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(&path(config_dir), &text)?;
    stamp_pref_edits(config_dir, &before, &map);
    if wakes_sync {
        crate::sync_signal::local_write();
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct PrefSyncMeta {
    keys: BTreeMap<String, PrefSyncStamp>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct PrefSyncStamp {
    hash: String,
    updated_ms: u64,
    #[serde(default)]
    hlc: crate::sync_clock::Hlc,
    #[serde(default)]
    gone: bool,
}

fn read_pref_sync_meta(config_dir: &Path) -> PrefSyncMeta {
    let Ok(raw) = std::fs::read_to_string(config_dir.join(PREF_SYNC_META_FILE)) else {
        return PrefSyncMeta::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn write_pref_sync_meta(config_dir: &Path, meta: &PrefSyncMeta) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(&config_dir.join(PREF_SYNC_META_FILE), &text)
}

fn pref_value_hash(val: &Value) -> [u8; 32] {
    let raw = serde_json::to_string(val).unwrap_or_default();
    Sha256::digest(raw.as_bytes()).into()
}

fn value_contains_secret(val: &Value) -> bool {
    match val {
        Value::String(s) => crate::redact::redact_secrets(s) != *s,
        Value::Array(arr) => arr.iter().any(value_contains_secret),
        Value::Object(map) => map.values().any(value_contains_secret),
        _ => false,
    }
}

/// Export only allowlisted appearance, personality, and chip/behavior preferences
/// from `app.json`. Device hardware, paths, `preferred_model`, `AccessMode`,
/// `ConsentLedger`, and secrets are strictly excluded.
///
/// Stamps newly seen values into pref sync meta (for the wire).
pub fn export_safe_app_prefs(
    config_dir: &Path,
    now_ms: u64,
) -> Result<Vec<crate::hub_sync::SyncPrefEntry>, String> {
    export_safe_app_prefs_inner(config_dir, now_ms, true)
}

/// Scan allowlisted prefs without writing stamps. Used by item-log refresh before
/// an inbound apply so a local HLC is not invented that would beat the peer's edit.
pub fn scan_safe_app_prefs(
    config_dir: &Path,
    now_ms: u64,
) -> Result<Vec<crate::hub_sync::SyncPrefEntry>, String> {
    export_safe_app_prefs_inner(config_dir, now_ms, false)
}

fn export_safe_app_prefs_inner(
    config_dir: &Path,
    now_ms: u64,
    persist_stamps: bool,
) -> Result<Vec<crate::hub_sync::SyncPrefEntry>, String> {
    if !path(config_dir).is_file() {
        return Ok(Vec::new());
    }
    let _in_process = IN_PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let _file = lock_file(config_dir)?;
    let map = read(config_dir)?;
    let mut meta = read_pref_sync_meta(config_dir);
    let mut meta_dirty = false;
    let mut out = Vec::new();

    for key in SAFE_APP_PREF_KEYS {
        let Some(val) = map.get(*key) else {
            continue;
        };
        if value_contains_secret(val) {
            continue;
        }
        if *key == "personalLocations" && !bool_or(config_dir, SYNC_PERSONAL_LOCATIONS_KEY, false) {
            continue;
        }
        let hash = hex::encode(pref_value_hash(val));
        let (updated_ms, hlc) = match meta.keys.get(*key) {
            Some(prev) if prev.hash == hash && !prev.gone => (prev.updated_ms, prev.hlc.clone()),
            prev => {
                let ts = now_ms.max(prev.map_or(1, |p| p.updated_ms.saturating_add(1)));
                let hlc = prev
                    .filter(|p| !p.hlc.is_zero() && p.hash == hash)
                    .map(|p| p.hlc.clone())
                    .unwrap_or_else(|| crate::sync_clock::Hlc::from_ms(ts, "local"));
                if persist_stamps {
                    meta.keys.insert(
                        (*key).to_string(),
                        PrefSyncStamp {
                            hash,
                            updated_ms: ts,
                            hlc: hlc.clone(),
                            gone: false,
                        },
                    );
                    meta_dirty = true;
                }
                (ts, hlc)
            }
        };
        out.push(crate::hub_sync::SyncPrefEntry {
            key: (*key).to_string(),
            value: val.clone(),
            updated_ms,
            hlc: Some((&hlc).into()),
        });
    }
    if meta_dirty {
        write_pref_sync_meta(config_dir, &meta)?;
    }
    Ok(out)
}

/// Merge incoming synced preferences strictly within [`SAFE_APP_PREF_KEYS`].
/// Any non-allowlisted key (`preferred_model`, `AccessMode`, `ConsentLedger`,
/// hardware/paths, secrets) is ignored so device-local security, hardware,
/// and consent state remain strictly per-device.
pub fn merge_safe_app_prefs(
    config_dir: &Path,
    incoming: &[crate::hub_sync::SyncPrefEntry],
    now_ms: u64,
) -> Result<usize, String> {
    if incoming.is_empty() {
        return Ok(0);
    }
    let _in_process = IN_PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let _file = lock_file(config_dir)?;
    let mut current = read(config_dir)?;
    let mut meta = read_pref_sync_meta(config_dir);
    let mut meta_dirty = false;
    let mut to_apply: Vec<(String, Value, String, u64)> = Vec::new();
    let _ = now_ms;

    for entry in incoming {
        if !is_safe_pref_key(&entry.key) || value_contains_secret(&entry.value) {
            continue;
        }
        if entry.key == "personalLocations"
            && !bool_or(config_dir, SYNC_PERSONAL_LOCATIONS_KEY, false)
        {
            continue;
        }
        let value = one_voice(&entry.key, &entry.value);
        let inc_hash_bytes = pref_value_hash(&value);
        let inc_hash = hex::encode(inc_hash_bytes);

        if let Some(local_val) = current.get(&entry.key) {
            let local_hash_bytes = pref_value_hash(local_val);
            let local_hash = hex::encode(local_hash_bytes);
            let (local_ms, local_hlc) = match meta.keys.get(&entry.key) {
                Some(prev) if prev.hash == local_hash && !prev.gone => {
                    (prev.updated_ms, prev.hlc.clone())
                }
                Some(prev) => (prev.updated_ms, prev.hlc.clone()),
                // No stamp yet: treat the local value as older so the first
                // inbound edit still lands. A later local `edit`/`patch` stamps.
                None => (0, crate::sync_clock::Hlc::default()),
            };
            if local_val == &value {
                continue;
            }
            if let Some(remote) = entry.hlc.as_ref().map(crate::sync_clock::Hlc::from) {
                if !local_hlc.is_zero()
                    && remote.cmp_total(&local_hlc) != std::cmp::Ordering::Greater
                {
                    continue;
                }
            } else if (entry.updated_ms, inc_hash_bytes) <= (local_ms, local_hash_bytes) {
                continue;
            }
        }
        to_apply.push((entry.key.clone(), value, inc_hash, entry.updated_ms));
    }

    if !to_apply.is_empty() {
        for (k, v, _, _) in &to_apply {
            current.insert(k.clone(), v.clone());
        }
        let text =
            serde_json::to_string_pretty(&Value::Object(current)).map_err(|e| e.to_string())?;
        crate::pulse_writer::write_atomic(&path(config_dir), &text)?;
        for (k, _, h, ts) in &to_apply {
            let hlc = incoming
                .iter()
                .find(|e| e.key == *k)
                .and_then(|e| e.hlc.as_ref().map(crate::sync_clock::Hlc::from))
                .unwrap_or_else(|| crate::sync_clock::Hlc::from_ms(*ts, ""));
            meta.keys.insert(
                k.clone(),
                PrefSyncStamp {
                    hash: h.clone(),
                    updated_ms: *ts,
                    hlc,
                    gone: false,
                },
            );
        }
        meta_dirty = true;
    }

    if meta_dirty {
        write_pref_sync_meta(config_dir, &meta)?;
    }
    Ok(to_apply.len())
}

/// Tombstones for allowlisted keys that were removed locally.
pub fn export_gone_prefs(config_dir: &Path) -> Vec<crate::hub_sync::GonePref> {
    let meta = read_pref_sync_meta(config_dir);
    let map = read(config_dir).unwrap_or_default();
    let mut out = Vec::new();
    for key in SAFE_APP_PREF_KEYS {
        if map.contains_key(*key) {
            continue;
        }
        if let Some(stamp) = meta.keys.get(*key)
            && stamp.gone
        {
            out.push(crate::hub_sync::GonePref {
                key: (*key).to_string(),
                updated_ms: stamp.updated_ms,
                hlc: Some((&stamp.hlc).into()),
            });
        }
    }
    out
}

/// Apply remote preference tombstones: remove the key so the default applies.
pub fn merge_gone_prefs(
    config_dir: &Path,
    incoming: &[crate::hub_sync::GonePref],
    now_ms: u64,
) -> Result<usize, String> {
    if incoming.is_empty() {
        return Ok(0);
    }
    let _in_process = IN_PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    let _file = lock_file(config_dir)?;
    let mut current = read(config_dir)?;
    let mut meta = read_pref_sync_meta(config_dir);
    let mut applied = 0usize;
    for gone in incoming {
        if !is_safe_pref_key(&gone.key) {
            continue;
        }
        if gone.key == "personalLocations"
            && !current
                .get(SYNC_PERSONAL_LOCATIONS_KEY)
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            continue;
        }
        let remote = gone
            .hlc
            .as_ref()
            .map(crate::sync_clock::Hlc::from)
            .unwrap_or_else(|| crate::sync_clock::Hlc::from_ms(gone.updated_ms, ""));
        if let Some(local) = meta.keys.get(&gone.key)
            && !local.hlc.is_zero()
            && local.hlc.cmp_total(&remote) != std::cmp::Ordering::Less
        {
            continue;
        }
        current.remove(&gone.key);
        meta.keys.insert(
            gone.key.clone(),
            PrefSyncStamp {
                hash: String::new(),
                updated_ms: gone.updated_ms.max(now_ms),
                hlc: remote,
                gone: true,
            },
        );
        applied += 1;
    }
    if applied > 0 {
        let text =
            serde_json::to_string_pretty(&Value::Object(current)).map_err(|e| e.to_string())?;
        crate::pulse_writer::write_atomic(&path(config_dir), &text)?;
        write_pref_sync_meta(config_dir, &meta)?;
    }
    Ok(applied)
}

/// Local receiver caps for handshake / pull query.
pub fn local_sync_caps(config_dir: &Path) -> crate::hub_sync::SyncCaps {
    crate::hub_sync::SyncCaps {
        chat_state: true,
        personal_locations: bool_or(config_dir, SYNC_PERSONAL_LOCATIONS_KEY, false),
        attachment_max_bytes: Some(crate::sync_settings::effective_attachment_max_bytes(
            config_dir,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "grokhub-app-json-{name}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_patch_keeps_unknown_keys_and_other_values() {
        let d = dir("keep");
        std::fs::write(
            path(&d),
            r#"{"quietStart":"23:00","futureKey":{"a":[1,2]},"focusHelp":false}"#,
        )
        .unwrap();
        patch(&d, &[("focusHelp", json!(true))]).unwrap();
        let map = read(&d).unwrap();
        assert_eq!(map["focusHelp"], json!(true));
        assert_eq!(map["quietStart"], json!("23:00"));
        assert_eq!(map["futureKey"], json!({"a": [1, 2]}));
        assert!(bool_or(&d, "focusHelp", false));
        assert!(!d.join(LOCK_NAME).exists(), "the lock is released");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_missing_file_is_created_with_just_the_key() {
        let d = dir("new");
        assert!(!bool_or(&d, "focusHelp", false));
        patch(&d, &[("focusHelp", json!(true))]).unwrap();
        assert_eq!(read(&d).unwrap().len(), 1);
        assert!(bool_or(&d, "focusHelp", false));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_saved_with_a_byte_order_mark_still_patches() {
        let d = dir("bom");
        std::fs::write(path(&d), "\u{feff}{\"promptCleanup\":true}").unwrap();
        assert!(!bool_or(&d, "missing", false));
        assert!(bool_or(&d, "promptCleanup", false));
        patch(&d, &[("promptCleanup", json!(false))]).unwrap();
        assert_eq!(
            std::fs::read_to_string(path(&d)).unwrap(),
            "{\n  \"promptCleanup\": false\n}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_edit_removes_a_key_and_keeps_the_rest() {
        let d = dir("edit");
        patch(
            &d,
            &[("displayName", json!("Sam")), ("focusHelp", json!(true))],
        )
        .unwrap();
        edit(&d, |map| {
            map.remove("displayName");
        })
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(path(&d)).unwrap(),
            "{\n  \"focusHelp\": true\n}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_broken_file_is_never_overwritten() {
        let d = dir("broken");
        for body in ["{not json", "[1,2]", "\"text\""] {
            std::fs::write(path(&d), body).unwrap();
            let err = patch(&d, &[("focusHelp", json!(true))]).unwrap_err();
            assert_eq!(err, "app.json isn't readable, so nothing was changed.");
            assert_eq!(std::fs::read_to_string(path(&d)).unwrap(), body);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn two_writers_do_not_lose_an_update() {
        let d = dir("race");
        let writers: Vec<_> = (0..4)
            .map(|w| {
                let d = d.clone();
                std::thread::spawn(move || {
                    for i in 0..10 {
                        patch(&d, &[(&format!("key{w}x{i}"), json!(i))]).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let map = read(&d).unwrap();
        assert_eq!(map.len(), 40, "every writer's keys survived");
        assert_eq!(map["key3x9"], json!(9));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_dead_writers_lock_does_not_block_forever() {
        let d = dir("stale");
        let lock = d.join(LOCK_NAME);
        std::fs::write(&lock, "").unwrap();
        let old = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
        patch(&d, &[("focusHelp", json!(true))]).unwrap();
        assert!(bool_or(&d, "focusHelp", false));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn safe_app_pref_allowlist_syncs_prefs_and_excludes_security_hardware_and_model_fields() {
        let d_a = dir("pref-a");
        let d_b = dir("pref-b");

        // Device A has both safe prefs and forbidden per-device/security/hardware fields.
        patch(
            &d_a,
            &[
                ("theme", json!("ops-dark")),
                ("personality", json!("concise-pro")),
                ("alwaysCollapseThoughts", json!(true)),
                ("focusHelp", json!(true)),
                ("preferred_model", json!("grok-4-heavy")),
                ("AccessMode", json!("Full")),
                ("ConsentLedger", json!({"scope":"desktop"})),
                ("localModel", json!(true)),
                ("modelsFolder", json!("/home/user/models-a")),
                ("workspace", json!("/home/user/work-a")),
                ("apiKey", json!("xai-supersecret-key-1234567890abcdef")),
            ],
        )
        .unwrap();

        // Device B has its own local hardware/model/consent values that must never be overwritten.
        patch(
            &d_b,
            &[
                ("preferred_model", json!("local-qwen-7b")),
                ("AccessMode", json!("Readonly")),
                ("ConsentLedger", json!({"scope":"none"})),
                ("localModel", json!(false)),
                ("modelsFolder", json!("/home/user/models-b")),
                ("workspace", json!("/home/user/work-b")),
            ],
        )
        .unwrap();

        let mut exported = export_safe_app_prefs(&d_a, 1_791_500_000_000).unwrap();
        let keys: Vec<&str> = exported.iter().map(|e| e.key.as_str()).collect();
        assert!(keys.contains(&"theme"));
        assert!(keys.contains(&"personality"));
        assert!(keys.contains(&"alwaysCollapseThoughts"));
        assert!(keys.contains(&"focusHelp"));
        assert!(SAFE_APP_PREF_KEYS.contains(&"personalLocations"));
        assert!(!SAFE_APP_PREF_KEYS.contains(&"textSize"));
        assert!(!SAFE_APP_PREF_KEYS.contains(&"dream_model"));
        for forbidden in [
            "preferred_model",
            "AccessMode",
            "ConsentLedger",
            "localModel",
            "modelsFolder",
            "workspace",
            "apiKey",
        ] {
            assert!(!keys.contains(&forbidden), "must exclude {forbidden}");
        }

        // Even if a malicious peer injects forbidden keys into the delta, merge drops them.
        exported.push(crate::hub_sync::SyncPrefEntry {
            key: "AccessMode".into(),
            value: json!("Full"),
            updated_ms: 9_999_999_999_999,
            hlc: None,
        });
        exported.push(crate::hub_sync::SyncPrefEntry {
            key: "preferred_model".into(),
            value: json!("evil-model"),
            updated_ms: 9_999_999_999_999,
            hlc: None,
        });
        exported.push(crate::hub_sync::SyncPrefEntry {
            key: "ConsentLedger".into(),
            value: json!({"bypass":true}),
            updated_ms: 9_999_999_999_999,
            hlc: None,
        });

        let count = merge_safe_app_prefs(&d_b, &exported, 1_791_500_001_000).unwrap();
        assert_eq!(count, 4);

        let b_map = read(&d_b).unwrap();
        assert_eq!(b_map["theme"], json!("ops-dark"));
        // Nyx is the only voice: a legacy pick syncs as empty.
        assert_eq!(b_map["personality"], json!(""));
        assert_eq!(b_map["alwaysCollapseThoughts"], json!(true));
        assert_eq!(b_map["focusHelp"], json!(true));
        // Per-device security / hardware / model keys stayed untouched on Device B.
        assert_eq!(b_map["preferred_model"], json!("local-qwen-7b"));
        assert_eq!(b_map["AccessMode"], json!("Readonly"));
        assert_eq!(b_map["ConsentLedger"], json!({"scope":"none"}));
        assert_eq!(b_map["localModel"], json!(false));
        assert_eq!(b_map["modelsFolder"], json!("/home/user/models-b"));
        assert_eq!(b_map["workspace"], json!("/home/user/work-b"));

        let _ = std::fs::remove_dir_all(&d_a);
        let _ = std::fs::remove_dir_all(&d_b);
    }

    #[test]
    fn a_legacy_personality_pick_reads_syncs_and_saves_as_nyx() {
        let d = dir("one-voice");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            path(&d),
            r#"{"theme":"classic","personality":"sarcastic-sidekick"}"#,
        )
        .unwrap();
        assert_eq!(read(&d).unwrap()["personality"], json!(""));
        let out = export_safe_app_prefs(&d, 1_791_700_000_000).unwrap();
        let voice = out.iter().find(|e| e.key == "personality").unwrap();
        assert_eq!(voice.value, json!(""));
        // The next save writes it empty on disk.
        patch(&d, &[("theme", json!("ops-dark"))]).unwrap();
        let raw = std::fs::read_to_string(path(&d)).unwrap();
        assert!(!raw.contains("sarcastic-sidekick"), "{raw}");
        // A peer still on an old build can't bring a preset back.
        merge_safe_app_prefs(
            &d,
            &[crate::hub_sync::SyncPrefEntry {
                key: "personality".into(),
                value: json!("pirate"),
                updated_ms: 9_999_999_999_999,
                hlc: None,
            }],
            1_791_700_001_000,
        )
        .unwrap();
        let raw = std::fs::read_to_string(path(&d)).unwrap();
        assert!(!raw.contains("pirate"), "{raw}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn concurrent_export_and_merge_safe_prefs_preserve_consistent_meta() {
        let d = dir("pref-conc");
        patch(
            &d,
            &[("theme", json!("classic")), ("personality", json!("calm"))],
        )
        .unwrap();
        let dir_a = d.clone();
        let dir_b = d.clone();
        let stamp = crate::now_ms().saturating_add(5_000);
        let t1 =
            std::thread::spawn(move || export_safe_app_prefs(&dir_a, stamp.saturating_sub(5_000)));
        let t2 = std::thread::spawn(move || {
            merge_safe_app_prefs(
                &dir_b,
                &[crate::hub_sync::SyncPrefEntry {
                    key: "theme".into(),
                    value: json!("ops-dark"),
                    updated_ms: stamp,
                    hlc: None,
                }],
                stamp,
            )
        });
        assert!(t1.join().unwrap().is_ok());
        assert!(t2.join().unwrap().is_ok());
        let final_map = read(&d).unwrap();
        assert_eq!(final_map["theme"], json!("ops-dark"));
        assert_eq!(final_map["personality"], json!(""));
        let _ = std::fs::remove_dir_all(&d);
    }
}
