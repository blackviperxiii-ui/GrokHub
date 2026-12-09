//! Matter fabric credentials: small keys in the OS keychain, larger state sealed.
//!
//! Account: `matter-fabric-<fabric_id>`. Sealed files: `{config}/home/fabric/*.sealed`.
//! Key bytes never land in `app.json`, spans, or plain files.

use crate::harness::{open_with, private_write, read_key, seal_with, write_key};
use crate::keyring_blob::{self, Backend};
use nyx_core::brand::INTERNAL_ID;
use std::fs;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Keychain account for one fabric's small key material.
pub fn fabric_account(fabric_id: &str) -> String {
    format!("matter-fabric-{fabric_id}")
}

/// `{config}/home/fabric`.
pub fn fabric_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("home").join("fabric")
}

fn seal_aad(name: &str) -> String {
    format!("grokhub-matter-fabric:v1:{name}")
}

fn safe_name(name: &str) -> Result<String, String> {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        return Err("fabric state name is empty".into());
    }
    if cleaned.len() > 120 {
        return Err("fabric state name is too long".into());
    }
    Ok(cleaned)
}

fn state_path(config_dir: &Path, name: &str) -> Result<PathBuf, String> {
    Ok(fabric_dir(config_dir).join(format!("{}.sealed", safe_name(name)?)))
}

fn map_keyring_err(err: keyring::Error) -> String {
    format!("Matter fabric keychain: {err}")
}

/// OS keychain backend for Matter fabric keys.
pub fn os_backend() -> keyring_blob::OsBackend {
    keyring_blob::OsBackend::new(INTERNAL_ID, map_keyring_err)
}

/// Store one fabric's small key blob in the keychain. Overwrites.
pub fn put_fabric_key(
    backend: &dyn Backend,
    fabric_id: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let account = fabric_account(fabric_id);
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
    keyring_blob::set(backend, &account, &b64)
}

/// Read one fabric's small key blob. `None` when missing.
pub fn get_fabric_key(
    backend: &dyn Backend,
    fabric_id: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    let account = fabric_account(fabric_id);
    match keyring_blob::get(backend, &account)? {
        None => Ok(None),
        Some(b64) => {
            let raw = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.trim())
                .map_err(|e| format!("Matter fabric key decode: {e}"))?;
            Ok(Some(Zeroizing::new(raw)))
        }
    }
}

/// Delete one fabric's keychain entry.
pub fn delete_fabric_key(backend: &dyn Backend, fabric_id: &str) -> Result<(), String> {
    keyring_blob::delete(backend, &fabric_account(fabric_id))
}

/// Seal larger sidecar state under `{config}/home/fabric/<name>.sealed`.
pub fn put_sealed_state(config_dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = state_path(config_dir, name)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let key = write_key(config_dir).map_err(|l| l.message())?;
    let sealed = seal_with(&key, &seal_aad(name), bytes)?;
    private_write(&path, sealed.as_bytes())
}

/// Open sealed sidecar state. Fails closed when the keyring key is gone.
pub fn get_sealed_state(config_dir: &Path, name: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let path = state_path(config_dir, name)?;
    let sealed = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    match read_key(config_dir, true) {
        Some(Ok(Some(key))) => open_with(&key, &seal_aad(name), sealed.trim())
            .ok_or_else(|| "Matter fabric sealed state could not be opened".into()),
        Some(Ok(None)) => Err("Matter fabric key is missing from the keychain".into()),
        Some(Err(why)) => Err(why.message()),
        None => Err("Matter fabric keychain is unavailable".into()),
    }
}

/// Classify a sidecar storage key: fabric small-key vs sealed state file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageKey {
    /// Keychain blob for one fabric.
    FabricKey { fabric_id: String },
    /// Sealed file under `home/fabric/`.
    State { name: String },
}

/// Parse sidecar storage keys.
///
/// - `fabric:<id>:root` / `fabric:<id>:key` → keychain
/// - anything else → sealed state (safe name)
pub fn classify_key(key: &str) -> StorageKey {
    let parts: Vec<&str> = key.split('/').collect();
    // matter.js contexts look like `fabrics/<id>/...` or `credentials/...`.
    if let Some(("fabric", fabric_id, kind)) = parts
        .first()
        .copied()
        .zip(parts.get(1).copied())
        .zip(parts.get(2).copied())
        .map(|((a, b), c)| (a, b, c))
    {
        if matches!(kind, "root" | "rootKey" | "key" | "ipk" | "noc") && !fabric_id.is_empty() {
            return StorageKey::FabricKey {
                fabric_id: fabric_id.to_string(),
            };
        }
    }
    if let Some(rest) = key.strip_prefix("fabric:") {
        let mut bits = rest.splitn(2, ':');
        if let (Some(id), Some(kind)) = (bits.next(), bits.next()) {
            if matches!(kind, "root" | "rootKey" | "key" | "ipk" | "noc") && !id.is_empty() {
                return StorageKey::FabricKey {
                    fabric_id: id.to_string(),
                };
            }
        }
    }
    StorageKey::State {
        name: key.replace('/', "_"),
    }
}

/// Apply a sidecar `storage.set` against keychain + sealed files.
pub fn storage_set(
    config_dir: &Path,
    backend: &dyn Backend,
    key: &str,
    value_b64: &str,
) -> Result<(), String> {
    let raw = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, value_b64)
        .map_err(|e| format!("Matter storage value: {e}"))?;
    match classify_key(key) {
        StorageKey::FabricKey { fabric_id } => put_fabric_key(backend, &fabric_id, &raw),
        StorageKey::State { name } => put_sealed_state(config_dir, &name, &raw),
    }
}

/// Apply a sidecar `storage.get`.
pub fn storage_get(
    config_dir: &Path,
    backend: &dyn Backend,
    key: &str,
) -> Result<Option<String>, String> {
    match classify_key(key) {
        StorageKey::FabricKey { fabric_id } => match get_fabric_key(backend, &fabric_id)? {
            Some(bytes) => Ok(Some(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                bytes.as_slice(),
            ))),
            None => Ok(None),
        },
        StorageKey::State { name } => match get_sealed_state(config_dir, &name) {
            Ok(bytes) => Ok(Some(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                bytes.as_slice(),
            ))),
            Err(_) => Ok(None),
        },
    }
}

/// Apply a sidecar `storage.delete`.
pub fn storage_delete(
    config_dir: &Path,
    backend: &dyn Backend,
    key: &str,
) -> Result<(), String> {
    match classify_key(key) {
        StorageKey::FabricKey { fabric_id } => delete_fabric_key(backend, &fabric_id),
        StorageKey::State { name } => {
            let path = state_path(config_dir, &name)?;
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }
}

/// True when any file under `home/fabric/` contains `needle` as raw bytes.
pub fn fabric_dir_contains(config_dir: &Path, needle: &[u8]) -> bool {
    let dir = fabric_dir(config_dir);
    let Ok(rd) = fs::read_dir(&dir) else {
        return false;
    };
    for ent in rd.flatten() {
        let Ok(bytes) = fs::read(ent.path()) else {
            continue;
        };
        if bytes.windows(needle.len()).any(|w| w == needle) {
            return true;
        }
    }
    false
}

/// In-memory keychain for Matter store tests.
#[cfg(test)]
#[derive(Default)]
pub struct MemBackend(std::sync::Mutex<std::collections::HashMap<String, String>>);

#[cfg(test)]
impl Backend for MemBackend {
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(account).cloned())
    }
    fn set(&self, account: &str, value: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .insert(account.to_string(), value.to_string());
        Ok(())
    }
    fn delete(&self, account: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(account);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{forget_key_store_for, use_key_store_for, MemoryKeyStore};
    use std::sync::Arc;

    fn dir(label: &str) -> (PathBuf, Arc<MemoryKeyStore>, MemBackend) {
        let p = crate::harness::test_dir(&format!("matter-store-{label}"));
        let store = Arc::new(MemoryKeyStore::new());
        use_key_store_for(&p, store.clone());
        (p, store, MemBackend::default())
    }

    #[test]
    fn fake_commission_keeps_root_key_out_of_fabric_files() {
        let (config, _ks, backend) = dir("root-key");
        let root_key = b"matter-root-key-BYTES-do-not-leak-to-disk";
        // Small key → keychain.
        put_fabric_key(&backend, "ABCD1234", root_key).unwrap();
        // Larger state → sealed file (must not contain root key plaintext).
        put_sealed_state(&config, "peer-cache", b"opaque-peer-state-v1").unwrap();

        assert!(
            !fabric_dir_contains(&config, root_key),
            "root key bytes must not appear under home/fabric/"
        );
        let round = get_fabric_key(&backend, "ABCD1234")
            .unwrap()
            .expect("keychain has root key");
        assert_eq!(&round[..], root_key);

        let state = get_sealed_state(&config, "peer-cache").unwrap();
        assert_eq!(&state[..], b"opaque-peer-state-v1");
    }

    #[test]
    fn sealed_state_round_trip_and_fails_without_keyring() {
        let (config, ks, _backend) = dir("sealed-rt");
        let payload = b"fabric-state-secret-bytes";
        put_sealed_state(&config, "noc-chain", payload).unwrap();
        let got = get_sealed_state(&config, "noc-chain").unwrap();
        assert_eq!(&got[..], payload);

        // Remove the keyring key: open fails, no plaintext fallback.
        ks.forget();
        crate::harness::recheck_keyring(&config);
        let err = get_sealed_state(&config, "noc-chain").expect_err("must fail closed");
        assert!(
            err.contains("missing")
                || err.contains("could not be opened")
                || err.contains("keychain")
                || err.contains("private memory"),
            "unexpected err: {err}"
        );
        // File still exists but is sealed ciphertext, not plaintext.
        assert!(!fabric_dir_contains(&config, payload));
        forget_key_store_for(&config);
    }

    #[test]
    fn classify_fabric_keys() {
        assert_eq!(
            classify_key("fabric/AABB/rootKey"),
            StorageKey::FabricKey {
                fabric_id: "AABB".into()
            }
        );
        assert_eq!(
            classify_key("fabric:AABB:ipk"),
            StorageKey::FabricKey {
                fabric_id: "AABB".into()
            }
        );
        assert!(matches!(
            classify_key("nodes/peer1/endpoints"),
            StorageKey::State { .. }
        ));
    }
}
