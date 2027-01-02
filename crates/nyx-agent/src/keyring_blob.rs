//! Split a large keyring secret across numbered entries so Windows Credential
//! Manager's 2560-byte UTF-16LE blob limit does not reject Grok OAuth JSON.
//!
//! Layout under one service:
//! - `account` — legacy / small single-entry secret
//! - `account#n` — chunk count (decimal) when the value is split
//! - `account.0` … `account.{n-1}` — UTF-16-sized chunks
//!
//! Reads prefer a non-empty single entry, then the chunk layout. Writes that
//! fit the platform limit stay as one entry and clear any leftover chunks;
//! larger values replace the single entry with chunks.

use std::collections::HashMap;
use std::sync::Arc;

/// Windows Credential Manager `CRED_MAX_CREDENTIAL_BLOB_SIZE` is 2560 **bytes**.
/// Passwords are stored as UTF-16LE (2 bytes per unit), so the usable limit is
/// 1280 UTF-16 units. `keyring` still reports the byte cap as "2560 chars".
pub const PLATFORM_UTF16_LIMIT: usize = 1280;

/// Max UTF-16 units per chunk (headroom under [`PLATFORM_UTF16_LIMIT`]).
pub const CHUNK_UTF16_MAX: usize = 1200;

/// Maximum number of chunk entries supported by reads, writes and cleanup.
const MAX_CHUNKS: usize = 64;

/// One named keyring slot under a fixed service. The OS backend uses
/// `keyring`; tests use an in-memory map.
pub trait Backend {
    fn get(&self, account: &str) -> Result<Option<String>, String>;
    fn set(&self, account: &str, value: &str) -> Result<(), String>;
    fn delete(&self, account: &str) -> Result<(), String>;

    /// Legacy service backend to migrate from on read when an entry exists under
    /// an earlier internal name (`GrokHub` / `GrokHub provider keys`), and to clear
    /// on delete so deleted secrets cannot resurrect from the old service.
    fn legacy_backend(&self) -> Option<Box<dyn Backend + '_>> {
        None
    }
}

/// Legacy keychain service name preserved for verified read-through migration
/// when reading entries stored under a renamed service.
pub fn legacy_service_for(service: &str) -> Option<&'static str> {
    if service == nyx_core::brand::NEW_INTERNAL_ID {
        Some(nyx_core::brand::LEGACY_INTERNAL_ID)
    } else if service == nyx_core::brand::NEW_KEY_SERVICE_PROVIDERS {
        Some(nyx_core::brand::LEGACY_KEY_SERVICE_PROVIDERS)
    } else {
        None
    }
}

/// System keychain entries for `service`, with caller-chosen error wording.
pub struct OsBackend {
    service: &'static str,
    map_err: fn(keyring::Error) -> String,
}

impl OsBackend {
    pub const fn new(service: &'static str, map_err: fn(keyring::Error) -> String) -> Self {
        Self { service, map_err }
    }

    #[cfg(not(target_os = "android"))]
    fn entry(&self, account: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(self.service, account).map_err(self.map_err)
    }

    #[cfg(target_os = "android")]
    fn entry(&self, account: &str) -> Result<keyring_core::Entry, String> {
        // keyring's `v1` facade rejects Android; seal in the OS keystore via
        // keyring-core after [`ensure_android_store`].
        ensure_android_store()?;
        keyring_core::Entry::new(self.service, account).map_err(self.map_err)
    }
}

impl Backend for OsBackend {
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        match self.entry(account)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err((self.map_err)(err)),
        }
    }

    fn set(&self, account: &str, value: &str) -> Result<(), String> {
        self.entry(account)?
            .set_password(value)
            .map_err(self.map_err)
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err((self.map_err)(err)),
        }
    }

    fn legacy_backend(&self) -> Option<Box<dyn Backend + '_>> {
        legacy_service_for(self.service)
            .map(|legacy| Box::new(Self::new(legacy, self.map_err)) as Box<dyn Backend>)
    }
}

/// Install Android's SharedPreferences + Keystore store as the keyring-core
/// default. Tauri Mobile initializes `ndk-context` before setup; call this
/// once before the first credential read. No-op on other targets.
#[cfg(target_os = "android")]
pub fn ensure_android_store() -> Result<(), String> {
    use std::sync::OnceLock;
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        let store = android_native_keyring_store::Store::new()
            .map_err(|e| format!("android keyring store: {e}"))?;
        keyring_core::set_default_store(store);
        Ok(())
    })
    .clone()
}

/// Desktop / iOS: the OS store is chosen by keyring's `v1` feature.
#[cfg(not(target_os = "android"))]
pub fn ensure_android_store() -> Result<(), String> {
    Ok(())
}

/// Every keychain service this app, or a build from before the rename, saves
/// credentials under.
const APP_SERVICES: [&str; 4] = [
    nyx_core::brand::NEW_INTERNAL_ID,
    nyx_core::brand::LEGACY_INTERNAL_ID,
    nyx_core::brand::NEW_KEY_SERVICE_PROVIDERS,
    nyx_core::brand::LEGACY_KEY_SERVICE_PROVIDERS,
];

/// Delete every credential this app saved in the OS keychain, whatever its
/// account name. Returns how many entries went.
#[cfg(not(target_os = "android"))]
pub fn wipe_app_credentials() -> Result<usize, String> {
    if let Err(err) = keyring::Entry::store_status() {
        return Err(format!("keychain unavailable: {err}"));
    }
    let store = keyring_core::get_default_store().ok_or("keychain unavailable")?;
    wipe_services(&store, &APP_SERVICES)
}

/// Delete every entry stored under exactly one of `services`.
#[cfg(any(test, not(target_os = "android")))]
fn wipe_services(
    store: &Arc<keyring_core::CredentialStore>,
    services: &[&str],
) -> Result<usize, String> {
    let mut removed = 0;
    let mut failed = None;
    for service in services {
        // Credential Manager only searches by a pattern over "<user>.<service>".
        #[cfg(windows)]
        let pattern = format!(r"\.{service}$");
        #[cfg(windows)]
        let spec = HashMap::from([("pattern", pattern.as_str())]);
        #[cfg(not(windows))]
        let spec = HashMap::from([("service", *service)]);
        let entries = match keyring_core::Entry::search_in_store(store, &spec) {
            Ok(entries) => entries,
            Err(keyring_core::Error::NoEntry) => continue,
            Err(err) => {
                failed = Some(err.to_string());
                continue;
            }
        };
        for entry in entries {
            // Some stores match loosely; only an exact service is ours.
            if !entry
                .get_specifiers()
                .is_some_and(|(found, _)| found == *service)
            {
                continue;
            }
            match entry.delete_credential() {
                Ok(()) => removed += 1,
                Err(keyring_core::Error::NoEntry) => {}
                Err(err) => failed = Some(err.to_string()),
            }
        }
    }
    match failed {
        Some(err) => Err(format!("some keychain entries stayed: {err}")),
        None => Ok(removed),
    }
}

fn count_account(base: &str) -> String {
    format!("{base}#n")
}

fn chunk_account(base: &str, index: usize) -> String {
    format!("{base}.{index}")
}

/// UTF-16 code units in `s` (same measure keyring uses on Windows).
pub fn utf16_units(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Split `s` so each piece is at most `max` UTF-16 units. Empty input yields
/// one empty chunk.
pub fn split_utf16(s: &str, max: usize) -> Vec<String> {
    assert!(max > 0, "chunk max must be positive");
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut units = 0usize;
    for ch in s.chars() {
        let u = ch.len_utf16();
        if units + u > max && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            units = 0;
        }
        // A single scalar larger than `max` still goes in its own chunk; the
        // platform would refuse it either way.
        current.push(ch);
        units += u;
    }
    if chunks.is_empty() || !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Delete `base.from` … leftover higher indexes. Leaves the count entry alone.
fn clear_chunk_tail(backend: &dyn Backend, base: &str, from: usize) -> Result<(), String> {
    // Bound the scan so a corrupt count cannot loop forever.
    for i in from..MAX_CHUNKS {
        let name = chunk_account(base, i);
        match backend.get(&name)? {
            Some(_) => backend.delete(&name)?,
            None if i > from => break,
            None => {}
        }
    }
    Ok(())
}

fn clear_chunks(backend: &dyn Backend, base: &str) -> Result<(), String> {
    clear_chunk_tail(backend, base, 0)?;
    backend.delete(&count_account(base))?;
    Ok(())
}

fn get_raw(backend: &dyn Backend, account: &str) -> Result<Option<String>, String> {
    if let Some(v) = backend.get(account)? {
        if !v.trim().is_empty() {
            return Ok(Some(v));
        }
    }
    let Some(raw) = backend.get(&count_account(account))? else {
        return Ok(None);
    };
    let n: usize = match raw.trim().parse() {
        Ok(0) | Err(_) => return Ok(None),
        Ok(n) => n,
    };
    if n > MAX_CHUNKS {
        return Err(format!(
            "The system keychain entry has too many chunks ({n})."
        ));
    }
    let mut out = String::new();
    for i in 0..n {
        let chunk = backend
            .get(&chunk_account(account, i))?
            .ok_or_else(|| format!("The system keychain entry is missing chunk {i}."))?;
        out.push_str(&chunk);
    }
    if out.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

fn delete_raw(backend: &dyn Backend, account: &str) -> Result<(), String> {
    backend.delete(account)?;
    clear_chunks(backend, account)?;
    Ok(())
}

/// Read `account` from `new`, falling back to `legacy`. When found only in
/// `legacy`, copy to `new` and read back to verify before returning, keeping the
/// legacy entry intact unless write + read-back verification succeeds.
pub fn get_with_migration(
    new: &dyn Backend,
    legacy: &dyn Backend,
    account: &str,
) -> Result<Option<String>, String> {
    if let Some(v) = get_raw(new, account)? {
        return Ok(Some(v));
    }
    let Some(old_val) = get_raw(legacy, account)? else {
        return Ok(None);
    };
    if set(new, account, &old_val).is_ok() {
        if let Ok(Some(verified)) = get_raw(new, account) {
            if verified == old_val {
                let _ = delete_raw(legacy, account);
            }
        }
    }
    Ok(Some(old_val))
}

/// Remove `account` from both `new` and `legacy` stores so a deleted secret
/// never resurrects from the legacy service.
pub fn delete_with_migration(
    new: &dyn Backend,
    legacy: &dyn Backend,
    account: &str,
) -> Result<(), String> {
    let first = delete_raw(new, account);
    let second = delete_raw(legacy, account);
    first.and(second)
}

/// Read the full secret for `account`, migrating automatically from `legacy_backend`
/// when configured. A legacy single entry wins over chunks.
pub fn get(backend: &dyn Backend, account: &str) -> Result<Option<String>, String> {
    if let Some(legacy) = backend.legacy_backend() {
        return get_with_migration(backend, &*legacy, account);
    }
    get_raw(backend, account)
}

/// Store `value` under `account`, splitting when it exceeds the platform limit.
pub fn set(backend: &dyn Backend, account: &str, value: &str) -> Result<(), String> {
    if utf16_units(value) <= PLATFORM_UTF16_LIMIT {
        backend.set(account, value)?;
        clear_chunks(backend, account)?;
        return Ok(());
    }
    let chunks = split_utf16(value, CHUNK_UTF16_MAX);
    if chunks.len() > MAX_CHUNKS {
        return Err(format!(
            "The system keychain entry has too many chunks ({}).",
            chunks.len()
        ));
    }
    for (i, chunk) in chunks.iter().enumerate() {
        backend.set(&chunk_account(account, i), chunk)?;
    }
    backend.set(&count_account(account), &chunks.len().to_string())?;
    // Drop a stale single entry so readers do not prefer an old short blob.
    backend.delete(account)?;
    clear_chunk_tail(backend, account, chunks.len())?;
    Ok(())
}

/// Remove the single entry and every chunk for `account` (and any legacy
/// service entry paired with `backend`).
pub fn delete(backend: &dyn Backend, account: &str) -> Result<(), String> {
    if let Some(legacy) = backend.legacy_backend() {
        return delete_with_migration(backend, &*legacy, account);
    }
    delete_raw(backend, account)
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
    fn a_small_secret_stays_as_one_entry() {
        let store = Mem::default();
        set(&store, "shell-xai-oauth", "short-token").unwrap();
        assert_eq!(
            store.get("shell-xai-oauth").unwrap().as_deref(),
            Some("short-token")
        );
        assert!(store.get("shell-xai-oauth#n").unwrap().is_none());
        assert_eq!(
            get(&store, "shell-xai-oauth").unwrap().as_deref(),
            Some("short-token")
        );
    }

    /// Literal round-trip through the store API used by Android Keystore
    /// sealing (`ensure_android_store` → `keyring_blob::{set,get}`).
    #[test]
    fn store_api_round_trips_a_literal_secret() {
        let store = Mem::default();
        let secret = "sk-abcdefghijklmnopqrstuv";
        set(&store, "shell-console-key", secret).unwrap();
        assert_eq!(
            get(&store, "shell-console-key").unwrap().as_deref(),
            Some("sk-abcdefghijklmnopqrstuv")
        );
        delete(&store, "shell-console-key").unwrap();
        assert!(get(&store, "shell-console-key").unwrap().is_none());
    }

    #[test]
    fn the_uninstall_wipe_removes_every_app_credential_and_nothing_else() {
        let store: Arc<keyring_core::CredentialStore> = keyring_core::mock::Store::new().unwrap();
        let entry = |service: &str, user: &str| {
            keyring_core::Entry::new_in_store(&store, service, user).unwrap()
        };
        let ours = [
            ("NyxAgent provider keys", "openrouter"),
            ("NyxAgent", "chatgpt-plan"),
            ("NyxAgent", "fleet-sync-root:x"),
            ("NyxAgent", "shell-xai-oauth.0"),
            ("GrokHub", "xai-oauth"),
            ("GrokHub provider keys", "openrouter"),
        ];
        let theirs = [("my-app", "openrouter"), ("NyxAgentFan", "chatgpt-plan")];
        for (service, user) in ours.iter().chain(&theirs) {
            entry(service, user)
                .set_password("sk-abcdefghijklmnopqrstuv")
                .unwrap();
        }

        assert_eq!(wipe_services(&store, &APP_SERVICES), Ok(6));

        let left: Vec<(&str, &str)> = ours
            .iter()
            .chain(&theirs)
            .copied()
            .filter(|(service, user)| entry(service, user).get_password().is_ok())
            .collect();
        assert_eq!(
            left,
            [("my-app", "openrouter"), ("NyxAgentFan", "chatgpt-plan")]
        );
        assert_eq!(wipe_services(&store, &APP_SERVICES), Ok(0));
    }

    #[test]
    fn ensure_android_store_is_a_noop_off_android() {
        assert_eq!(ensure_android_store(), Ok(()));
    }

    #[test]
    fn a_secret_over_the_windows_limit_round_trips_in_chunks() {
        let store = Mem::default();
        // ASCII: one char == one UTF-16 unit. Past 1280 so a single entry would fail.
        let secret: String = (0..PLATFORM_UTF16_LIMIT + 80)
            .map(|i| char::from(b'A' + (i % 26) as u8))
            .collect();
        assert!(utf16_units(&secret) > PLATFORM_UTF16_LIMIT);
        assert!(
            utf16_units(&secret) * 2 > 2560,
            "must exceed the 2560-byte blob cap"
        );
        set(&store, "shell-xai-oauth", &secret).unwrap();
        assert!(store.get("shell-xai-oauth").unwrap().is_none());
        let n: usize = store
            .get("shell-xai-oauth#n")
            .unwrap()
            .expect("count")
            .parse()
            .unwrap();
        assert!(n >= 2, "expected split, got {n} chunks");
        for i in 0..n {
            let chunk = store
                .get(&format!("shell-xai-oauth.{i}"))
                .unwrap()
                .expect("chunk");
            assert!(utf16_units(&chunk) <= CHUNK_UTF16_MAX);
        }
        assert!((get(&store, "shell-xai-oauth").unwrap().as_deref()) == (Some(secret.as_str())));
    }

    #[test]
    fn chunk_cap_rejects_before_writing_and_preserves_existing_secrets() {
        let store = Mem::default();
        let limit = MAX_CHUNKS * CHUNK_UTF16_MAX;
        let too_large = "z".repeat(limit + 1);
        for existing in ["small".to_string(), "x".repeat(limit)] {
            set(&store, "account", &existing).unwrap();
            let before = store.0.lock().unwrap().clone();
            assert!(set(&store, "account", &too_large).is_err());
            assert_eq!(*store.0.lock().unwrap(), before);
            assert_eq!(get(&store, "account").unwrap(), Some(existing));
        }
        assert_eq!(store.get("account#n").unwrap().as_deref(), Some("64"));
        delete(&store, "account").unwrap();
        assert!(store.0.lock().unwrap().is_empty());
        assert!(set(&store, "account", &too_large).is_err());
        assert!(store.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_legacy_single_entry_is_still_readable() {
        let store = Mem::default();
        store
            .set("shell-xai-oauth", r#"{"access_token":"at-legacy"}"#)
            .unwrap();
        assert_eq!(
            get(&store, "shell-xai-oauth").unwrap().as_deref(),
            Some(r#"{"access_token":"at-legacy"}"#)
        );
    }

    #[test]
    fn delete_clears_both_layouts() {
        let store = Mem::default();
        let secret: String = "x".repeat(PLATFORM_UTF16_LIMIT + 10);
        set(&store, "xai-oauth", &secret).unwrap();
        delete(&store, "xai-oauth").unwrap();
        assert!(get(&store, "xai-oauth").unwrap().is_none());
        assert!(store.0.lock().unwrap().is_empty());

        store.set("xai-oauth", "alone").unwrap();
        delete(&store, "xai-oauth").unwrap();
        assert!(get(&store, "xai-oauth").unwrap().is_none());
    }

    #[test]
    fn shrinking_below_the_limit_collapses_back_to_one_entry() {
        let store = Mem::default();
        let big: String = "b".repeat(PLATFORM_UTF16_LIMIT + 40);
        set(&store, "shell-xai-oauth", &big).unwrap();
        set(&store, "shell-xai-oauth", "now-small").unwrap();
        assert_eq!(
            store.get("shell-xai-oauth").unwrap().as_deref(),
            Some("now-small")
        );
        assert!(store.get("shell-xai-oauth#n").unwrap().is_none());
        assert!(store.get("shell-xai-oauth.0").unwrap().is_none());
        assert_eq!(
            get(&store, "shell-xai-oauth").unwrap().as_deref(),
            Some("now-small")
        );
    }

    #[test]
    fn split_utf16_keeps_each_chunk_under_the_cap() {
        let s: String = "é".repeat(100); // BMP, one UTF-16 unit each
        let parts = split_utf16(&s, 30);
        assert!(parts.len() >= 4);
        for p in &parts {
            assert!(utf16_units(p) <= 30);
        }
        assert_eq!(parts.concat(), s);
    }

    /// Each OS-backed store's account name round-trips a >2560-unit secret
    /// through the same chunking path those writers now call.
    #[test]
    fn every_store_account_round_trips_a_long_secret() {
        let store = Mem::default();
        let secret: String = "L".repeat(PLATFORM_UTF16_LIMIT + 100);
        let accounts = [
            "shell-xai-oauth",
            "xai-oauth",
            "shell-console-key",
            "code-secret:repo:DEPLOY_TOKEN",
            "fleet-identity-key",
            "fleet-peer-token:d-desk",
            "fleet-cf-access:d-desk",
            "hub-join-token",
            "desktop-portal-restore",
            "learned-tier-key",
            "provider-openrouter",
            "gw2-api-key",
            "destiny2-api-key",
        ];
        for account in accounts {
            set(&store, account, &secret).unwrap();
            assert!((get(&store, account).unwrap().as_deref()) == (Some(secret.as_str())));
            delete(&store, account).unwrap();
            assert!(
                get(&store, account).unwrap().is_none(),
                "keychain entry was not deleted"
            );
        }
    }

    /// Live Windows Credential Manager: a chunked write must survive a real
    /// round-trip on CI's windows-latest runner.
    #[cfg(windows)]
    #[test]
    fn windows_credential_manager_round_trips_a_chunked_secret() {
        fn map_err(err: keyring::Error) -> String {
            err.to_string()
        }
        let account = format!(
            "grokhub-keyring-blob-ci-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        );
        let backend = OsBackend::new(nyx_core::brand::INTERNAL_ID, map_err);
        let secret: String = "W".repeat(PLATFORM_UTF16_LIMIT + 120);
        set(&backend, &account, &secret).expect("Windows Credential Manager set");
        let got = get(&backend, &account).expect("get");
        assert!((got.as_deref()) == (Some(secret.as_str())));
        delete(&backend, &account).expect("delete");
        assert!(get(&backend, &account).expect("get after delete").is_none());
    }

    #[test]
    fn legacy_service_mapping_covers_both_services() {
        assert_eq!(legacy_service_for("NyxAgent"), Some("GrokHub"));
        assert_eq!(
            legacy_service_for("NyxAgent provider keys"),
            Some("GrokHub provider keys")
        );
        assert_eq!(legacy_service_for("GrokHub"), None);
    }

    #[test]
    fn get_with_migration_copies_verifies_and_spares_legacy_until_verified() {
        let legacy = Mem::default();
        let new = Mem::default();
        set(&legacy, "provider-openrouter", "sk-legacy-123").unwrap();

        // Read migrates old entry to new service, verifies read-back, then clears legacy.
        assert_eq!(
            get_with_migration(&new, &legacy, "provider-openrouter")
                .unwrap()
                .as_deref(),
            Some("sk-legacy-123")
        );
        assert_eq!(
            get(&new, "provider-openrouter").unwrap().as_deref(),
            Some("sk-legacy-123")
        );
        assert!(get(&legacy, "provider-openrouter").unwrap().is_none());

        // Chunked long secret under legacy service also migrates intact.
        let long_secret: String = "K".repeat(PLATFORM_UTF16_LIMIT + 90);
        set(&legacy, "shell-xai-oauth", &long_secret).unwrap();
        assert_eq!(
            get_with_migration(&new, &legacy, "shell-xai-oauth")
                .unwrap()
                .as_deref(),
            Some(long_secret.as_str())
        );
        assert_eq!(
            get(&new, "shell-xai-oauth").unwrap().as_deref(),
            Some(long_secret.as_str())
        );
        assert!(get(&legacy, "shell-xai-oauth").unwrap().is_none());

        // If writing new fails, legacy stays intact and the secret is still returned.
        struct FailingNew;
        impl Backend for FailingNew {
            fn get(&self, _account: &str) -> Result<Option<String>, String> {
                Ok(None)
            }
            fn set(&self, _account: &str, _value: &str) -> Result<(), String> {
                Err("locked keychain".into())
            }
            fn delete(&self, _account: &str) -> Result<(), String> {
                Ok(())
            }
        }
        set(&legacy, "shell-console-key", "console-old").unwrap();
        assert_eq!(
            get_with_migration(&FailingNew, &legacy, "shell-console-key")
                .unwrap()
                .as_deref(),
            Some("console-old")
        );
        assert_eq!(
            get(&legacy, "shell-console-key").unwrap().as_deref(),
            Some("console-old"),
            "legacy entry must never be deleted when new store write fails"
        );

        // When both exist, new wins and delete clears both stores.
        set(&new, "shell-console-key", "console-new").unwrap();
        assert_eq!(
            get_with_migration(&new, &legacy, "shell-console-key")
                .unwrap()
                .as_deref(),
            Some("console-new")
        );
        delete_with_migration(&new, &legacy, "shell-console-key").unwrap();
        assert!(get_with_migration(&new, &legacy, "shell-console-key")
            .unwrap()
            .is_none());
        assert!(get(&legacy, "shell-console-key").unwrap().is_none());
    }
}
