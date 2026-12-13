//! OS keychain storage for Fleet identity keys and per-peer bearer tokens.
//!
//! - The local Ed25519 identity private key (PKCS#8) lives only in the OS
//!   keychain under [`IDENTITY_ACCOUNT`] and is never written to config files
//!   or logged.
//! - Each paired remote hub's bearer token lives in the OS keychain under
//!   `fleet-peer-token:<hub_id>`, migrating automatically from the legacy
//!   single-peer `hub-join-token` slot.

use base64::Engine as _;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use zeroize::Zeroizing;

use crate::keyring_blob::{self, Backend, OsBackend};

/// Keychain account holding this device's PKCS#8 Ed25519 identity keypair.
pub const IDENTITY_ACCOUNT: &str = "fleet-identity-key";
/// Keychain account prefix for per-peer bearer tokens (`fleet-peer-token:<hub_id>`).
pub const PEER_TOKEN_PREFIX: &str = "fleet-peer-token:";
/// Keychain account prefix for per-peer Cloudflare Access service tokens (`fleet-cf-access:<hub_id>`).
pub const CF_ACCESS_PREFIX: &str = "fleet-cf-access:";
/// Keychain account prefix for per-peer pinned TLS certificate SHA-256 fingerprints (`fleet-peer-cert:<hub_id>`).
pub const PEER_CERT_PREFIX: &str = "fleet-peer-cert:";
/// Keychain account prefix for per-peer E2EE sync root keys (`fleet-sync-root:<peer_or_hub_id>`).
pub const SYNC_ROOT_PREFIX: &str = "fleet-sync-root:";
/// Legacy single-hub keychain account migrated on first read.
pub const LEGACY_JOIN_ACCOUNT: &str = "hub-join-token";
/// Legacy single-hub pinned TLS certificate fingerprint keychain account migrated on first read.
pub const LEGACY_JOIN_CERT_ACCOUNT: &str = "hub-join-cert-fingerprint";

/// Public portion of this device's Fleet identity (safe to share and pin).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetIdentity {
    pub public_key_hex: String,
    pub fingerprint: String,
}

fn keychain_message(err: keyring::Error) -> String {
    format!("The system keychain is not available: {err}")
}

/// Default OS keychain backend under the product's service name (with legacy
/// service read-through migration handled by [`keyring_blob`]).
pub fn os_backend() -> OsBackend {
    OsBackend::new(nyx_core::brand::INTERNAL_ID, keychain_message)
}

/// Keychain account name for a paired remote hub's bearer token.
pub fn peer_token_account(hub_id: &str) -> String {
    format!("{PEER_TOKEN_PREFIX}{}", hub_id.trim())
}

/// Keychain account name for optional per-peer Cloudflare Access credentials.
pub fn cf_access_account(hub_id: &str) -> String {
    format!("{CF_ACCESS_PREFIX}{}", hub_id.trim())
}

/// Keychain account name for a paired remote hub's pinned TLS certificate SHA-256 fingerprint.
pub fn peer_cert_account(hub_id: &str) -> String {
    format!("{PEER_CERT_PREFIX}{}", hub_id.trim())
}

/// Keychain account name for a paired peer/hub's 32-byte E2EE sync root key.
pub fn sync_root_account(peer_or_hub_id: &str) -> String {
    format!("{SYNC_ROOT_PREFIX}{}", peer_or_hub_id.trim())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn hex_decode(raw: &str) -> Option<Vec<u8>> {
    let s = raw.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        let byte = u8::from_str_radix(s.get(i..i + 2)?, 16).ok()?;
        out.push(byte);
    }
    Some(out)
}

fn load_or_create_keypair(backend: &dyn Backend) -> Result<Ed25519KeyPair, String> {
    if let Some(encoded) = keyring_blob::get(backend, IDENTITY_ACCOUNT)? {
        let secret = Zeroizing::new(encoded);
        if let Ok(pkcs8) = base64::engine::general_purpose::STANDARD.decode(secret.trim()) {
            let pkcs8 = Zeroizing::new(pkcs8);
            if let Ok(pair) = Ed25519KeyPair::from_pkcs8(&pkcs8) {
                return Ok(pair);
            }
        }
    }
    let rng = SystemRandom::new();
    let doc = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| "Couldn't generate a Fleet identity key.".to_string())?;
    let encoded = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(doc.as_ref()));
    keyring_blob::set(backend, IDENTITY_ACCOUNT, &encoded)
        .map_err(|e| format!("Couldn't store the Fleet identity key in the keychain: {e}"))?;
    Ed25519KeyPair::from_pkcs8(doc.as_ref())
        .map_err(|_| "Couldn't load the generated Fleet identity key.".to_string())
}

/// Load (or generate once) this device's Ed25519 identity keypair in `backend`,
/// returning only its public key and fingerprint.
pub fn ensure_identity(backend: &dyn Backend) -> Result<FleetIdentity, String> {
    let pair = load_or_create_keypair(backend)?;
    let public_key_hex = hex_encode(pair.public_key().as_ref());
    let fingerprint = nyx_core::fleet_reconnect::key_fingerprint(&public_key_hex);
    Ok(FleetIdentity {
        public_key_hex,
        fingerprint,
    })
}

/// Sign `message` with this device's keychain-backed Ed25519 identity key.
pub fn sign_challenge(backend: &dyn Backend, message: &[u8]) -> Result<String, String> {
    let pair = load_or_create_keypair(backend)?;
    Ok(hex_encode(pair.sign(message).as_ref()))
}

/// Verify an Ed25519 signature produced by [`sign_challenge`].
pub fn verify_signature(public_key_hex: &str, message: &[u8], sig_hex: &str) -> bool {
    let Some(pk) = hex_decode(public_key_hex) else {
        return false;
    };
    let Some(sig) = hex_decode(sig_hex) else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, &pk)
        .verify(message, &sig)
        .is_ok()
}

/// Store or delete a paired hub's bearer token in `backend`.
pub fn store_peer_token(
    backend: &dyn Backend,
    hub_id: &str,
    token: Option<&str>,
) -> Result<(), String> {
    let id = hub_id.trim();
    if id.is_empty() {
        return Err("Hub id is missing.".into());
    }
    let account = peer_token_account(id);
    match token {
        Some(tok) => {
            let trimmed = tok.trim();
            if trimmed.is_empty() {
                return Err("Pairing token is empty.".into());
            }
            keyring_blob::set(backend, &account, trimmed)
                .map_err(|e| format!("Couldn't keep the pairing in the system keychain: {e}"))
        }
        None => keyring_blob::delete(backend, &account)
            .map_err(|e| format!("Couldn't remove the pairing from the system keychain: {e}")),
    }
}

/// Load a paired hub's bearer token from `backend`, migrating from the legacy
/// `hub-join-token` slot when found.
pub fn load_peer_token(backend: &dyn Backend, hub_id: &str) -> Result<Option<String>, String> {
    let id = hub_id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    let account = peer_token_account(id);
    if let Some(tok) = keyring_blob::get(backend, &account)? {
        if !tok.trim().is_empty() {
            return Ok(Some(tok));
        }
    }
    if let Some(legacy) = keyring_blob::get(backend, LEGACY_JOIN_ACCOUNT)? {
        if !legacy.trim().is_empty() {
            if keyring_blob::set(backend, &account, &legacy).is_ok()
                && keyring_blob::get(backend, &account)
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(legacy.as_str())
            {
                let _ = keyring_blob::delete(backend, LEGACY_JOIN_ACCOUNT);
            }
            return Ok(Some(legacy));
        }
    }
    Ok(None)
}

/// Save or delete optional Cloudflare Access service token credentials in the
/// OS keychain (never stored in config files or logs).
pub fn store_cf_access_token(
    backend: &dyn Backend,
    hub_id: &str,
    creds: Option<(&str, &str)>,
) -> Result<(), String> {
    let hub_id = hub_id.trim();
    if hub_id.is_empty() {
        return Err("Missing remote computer ID.".into());
    }
    let account = cf_access_account(hub_id);
    let Some((id, secret)) = creds
        .map(|(i, s)| (i.trim(), s.trim()))
        .filter(|(i, s)| !i.is_empty() && !s.is_empty())
    else {
        return keyring_blob::delete(backend, &account);
    };
    let payload =
        Zeroizing::new(serde_json::json!({ "clientId": id, "clientSecret": secret }).to_string());
    keyring_blob::set(backend, &account, &payload)
}

/// Load optional Cloudflare Access service token credentials from OS keychain.
pub fn load_cf_access_token(
    backend: &dyn Backend,
    hub_id: &str,
) -> Result<Option<(String, String)>, String> {
    let hub_id = hub_id.trim();
    if hub_id.is_empty() {
        return Ok(None);
    }
    let account = cf_access_account(hub_id);
    let Some(raw) = keyring_blob::get(backend, &account)? else {
        return Ok(None);
    };
    let secret = Zeroizing::new(raw);
    let Ok(val) = serde_json::from_str::<serde_json::Value>(secret.trim()) else {
        return Ok(None);
    };
    let id = val
        .get("clientId")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let sec = val
        .get("clientSecret")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Ok(id.zip(sec).map(|(i, s)| (i.to_string(), s.to_string())))
}

/// Store or delete a paired hub's pinned TLS certificate SHA-256 fingerprint in `backend`.
pub fn store_peer_cert_fingerprint(
    backend: &dyn Backend,
    hub_id: &str,
    fingerprint: Option<&str>,
) -> Result<(), String> {
    let id = hub_id.trim();
    if id.is_empty() {
        return Err("Hub id is missing.".into());
    }
    let account = peer_cert_account(id);
    match fingerprint {
        Some(fp) => {
            let normalized = nyx_core::http::normalize_cert_fingerprint(fp)
                .ok_or_else(|| "Pinned TLS certificate fingerprint is invalid.".to_string())?;
            keyring_blob::set(backend, &account, &normalized).map_err(|e| {
                format!("Couldn't keep the certificate pin in the system keychain: {e}")
            })
        }
        None => keyring_blob::delete(backend, &account).map_err(|e| {
            format!("Couldn't remove the certificate pin from the system keychain: {e}")
        }),
    }
}

/// Load a paired hub's pinned TLS certificate SHA-256 fingerprint from `backend`,
/// migrating from the legacy `hub-join-cert-fingerprint` slot when found.
pub fn load_peer_cert_fingerprint(
    backend: &dyn Backend,
    hub_id: &str,
) -> Result<Option<String>, String> {
    let id = hub_id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    let account = peer_cert_account(id);
    if let Some(fp) = keyring_blob::get(backend, &account)? {
        if let Some(norm) = nyx_core::http::normalize_cert_fingerprint(&fp) {
            return Ok(Some(norm));
        }
    }
    if let Some(legacy) = keyring_blob::get(backend, LEGACY_JOIN_CERT_ACCOUNT)? {
        if let Some(norm) = nyx_core::http::normalize_cert_fingerprint(&legacy) {
            if keyring_blob::set(backend, &account, &norm).is_ok()
                && keyring_blob::get(backend, &account)
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(norm.as_str())
            {
                let _ = keyring_blob::delete(backend, LEGACY_JOIN_CERT_ACCOUNT);
            }
            return Ok(Some(norm));
        }
    }
    Ok(None)
}

/// Store or delete a paired peer/hub's 32-byte E2EE [`SyncRootKey`] in `backend`.
/// Never touches disk directly; all writes route through `keyring_blob`.
pub fn store_sync_root_key(
    backend: &dyn Backend,
    peer_or_hub_id: &str,
    key: Option<&nyx_core::fleet_sync_crypto::SyncRootKey>,
) -> Result<(), String> {
    let id = peer_or_hub_id.trim();
    if id.is_empty() {
        return Err("Peer id is missing.".into());
    }
    let account = sync_root_account(id);
    match key {
        Some(k) => {
            let encoded = k.to_base64();
            keyring_blob::set(backend, &account, &encoded)
                .map_err(|e| format!("Couldn't keep the sync key in the system keychain: {e}"))
        }
        None => keyring_blob::delete(backend, &account)
            .map_err(|e| format!("Couldn't remove the sync key from the system keychain: {e}")),
    }
}

/// Load a paired peer/hub's 32-byte E2EE [`SyncRootKey`] from `backend`.
pub fn load_sync_root_key(
    backend: &dyn Backend,
    peer_or_hub_id: &str,
) -> Result<Option<nyx_core::fleet_sync_crypto::SyncRootKey>, String> {
    let id = peer_or_hub_id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    let account = sync_root_account(id);
    let Some(raw) = keyring_blob::get(backend, &account)? else {
        return Ok(None);
    };
    let secret = Zeroizing::new(raw);
    if secret.trim().is_empty() {
        return Ok(None);
    }
    nyx_core::fleet_sync_crypto::SyncRootKey::from_base64(&secret)
        .map(Some)
        .map_err(|e| format!("Invalid sync key in the system keychain: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Mem(Mutex<HashMap<String, String>>);

    impl Backend for Mem {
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

    #[test]
    fn identity_key_persists_in_keychain_and_signs_challenges() {
        let store = Mem::default();
        let first = ensure_identity(&store).unwrap();
        assert_eq!(first.public_key_hex.len(), 64);
        assert_eq!(first.fingerprint.len(), 16);

        let second = ensure_identity(&store).unwrap();
        assert_eq!(
            first, second,
            "identity keypair must persist across restarts"
        );

        let stored = store
            .0
            .lock()
            .unwrap()
            .get(IDENTITY_ACCOUNT)
            .cloned()
            .unwrap();
        assert_ne!(stored, first.public_key_hex);

        let sig = sign_challenge(&store, b"fleet-challenge-1").unwrap();
        assert!(verify_signature(
            &first.public_key_hex,
            b"fleet-challenge-1",
            &sig
        ));
        assert!(!verify_signature(&first.public_key_hex, b"tampered", &sig));
    }

    #[test]
    fn peer_token_roundtrips_and_migrates_legacy_slot() {
        let store = Mem::default();
        store.set(LEGACY_JOIN_ACCOUNT, "tok-legacy-secret").unwrap();
        let loaded = load_peer_token(&store, "d-desk").unwrap();
        assert_eq!(loaded.as_deref(), Some("tok-legacy-secret"));
        assert_eq!(
            store.get(&peer_token_account("d-desk")).unwrap().as_deref(),
            Some("tok-legacy-secret")
        );
        assert!(store.get(LEGACY_JOIN_ACCOUNT).unwrap().is_none());

        store_peer_token(&store, "d-desk", Some("tok-rotated")).unwrap();
        assert_eq!(
            load_peer_token(&store, "d-desk").unwrap().as_deref(),
            Some("tok-rotated")
        );

        store_peer_token(&store, "d-desk", None).unwrap();
        assert_eq!(load_peer_token(&store, "d-desk").unwrap(), None);
    }

    #[test]
    fn cloudflare_access_token_roundtrips_in_keychain_and_clears() {
        let store = Mem::default();
        store_cf_access_token(&store, "d-remote", Some(("cid-123.access", "csec-xyz"))).unwrap();
        assert_eq!(
            load_cf_access_token(&store, "d-remote").unwrap(),
            Some(("cid-123.access".into(), "csec-xyz".into()))
        );
        store_cf_access_token(&store, "d-remote", None).unwrap();
        assert_eq!(load_cf_access_token(&store, "d-remote").unwrap(), None);
    }

    #[test]
    fn peer_cert_fingerprint_roundtrips_and_migrates_legacy_slot() {
        let store = Mem::default();
        let fp_a = "AA:".repeat(31) + "AA";
        let fp_b = "bb:".repeat(31) + "bb";
        let fp_b_norm = "BB:".repeat(31) + "BB";
        store.set(LEGACY_JOIN_CERT_ACCOUNT, &fp_a).unwrap();
        let loaded = load_peer_cert_fingerprint(&store, "d-desk").unwrap();
        assert_eq!(loaded.as_deref(), Some(fp_a.as_str()));
        assert_eq!(
            store.get(&peer_cert_account("d-desk")).unwrap().as_deref(),
            Some(fp_a.as_str())
        );
        assert!(store.get(LEGACY_JOIN_CERT_ACCOUNT).unwrap().is_none());

        store_peer_cert_fingerprint(&store, "d-desk", Some(&fp_b)).unwrap();
        assert_eq!(
            load_peer_cert_fingerprint(&store, "d-desk")
                .unwrap()
                .as_deref(),
            Some(fp_b_norm.as_str())
        );
        assert!(store_peer_cert_fingerprint(&store, "d-desk", Some("not-a-fp")).is_err());

        store_peer_cert_fingerprint(&store, "d-desk", None).unwrap();
        assert_eq!(load_peer_cert_fingerprint(&store, "d-desk").unwrap(), None);
    }

    #[test]
    fn sync_root_key_roundtrips_in_keychain_and_deletes_on_revocation() {
        let store = Mem::default();
        let a = nyx_core::fleet_sync_crypto::EphemeralX25519::generate().unwrap();
        let b = nyx_core::fleet_sync_crypto::EphemeralX25519::generate().unwrap();
        let b_pk = b.public_key_bytes();
        let key = a
            .agree(&b_pk, "K7M2QX", "d-laptop", "d-desk", true)
            .unwrap();

        store_sync_root_key(&store, "d-desk", Some(&key)).unwrap();
        let loaded = load_sync_root_key(&store, "d-desk").unwrap().unwrap();
        assert_eq!(loaded.as_bytes(), key.as_bytes());
        assert_eq!(loaded.key_id(), key.key_id());

        store_sync_root_key(&store, "d-desk", None).unwrap();
        assert!(load_sync_root_key(&store, "d-desk").unwrap().is_none());
    }
}
