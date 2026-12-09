//! Signed unified Skills & Knowledge Packs store catalog (`store_catalog.json`).
//!
//! Mirrors [`crate::catalog_update`]: each release ships `store_catalog.json`
//! beside its assets, listed in `SHA256SUMS` and signed with the release key
//! (`SHA256SUMS.minisig`). Nothing unsigned or unlicensed is ever adopted:
//! signatures, SHA-256 checksums, whole-catalog JSON structure, and the
//! redistributable SPDX license allowlist are verified fail-closed before saving
//! and again on every read.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::catalog_update::{self as cu, Get};
use crate::release_verify::{self as rv, Release, ReleaseAsset};
use crate::skill::{is_allowed_spdx_license, sha256_hex_bytes, verify_sha256_hex};
use crate::skill_pack::{
    library_pack_by_id, library_skills, render_library_skill_md, LIBRARY_PACK_LICENSE,
};

/// File name in releases and on disk under `{config}/store_catalog/`.
pub const STORE_CATALOG_FILE: &str = "store_catalog.json";
/// Hard byte cap for `store_catalog.json` (1 MiB).
pub const STORE_CATALOG_MAX_BYTES: u64 = 1 << 20;
/// Store catalog refresh cadence (24 hours, matching `catalog_update::CHECK_EVERY_MS`).
pub const STORE_CHECK_EVERY_MS: u64 = cu::CHECK_EVERY_MS;
/// Directory under `{config_dir}` holding the saved store catalog + sigs.
pub const STORE_CATALOG_DIR: &str = "store_catalog";
const CHANNEL_FILE: &str = "channel";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreEntryKind {
    Skill,
    SkillPack,
    KnowledgePack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreCatalogEntry {
    pub id: String,
    pub kind: StoreEntryKind,
    pub name: String,
    pub description: String,
    pub version: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub license: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub min_tier: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreCatalog {
    pub schema_version: u32,
    pub version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub published_at: String,
    pub entries: Vec<StoreCatalogEntry>,
}

/// `{config}/store_catalog`: saved catalog, `SHA256SUMS`, `SHA256SUMS.minisig`,
/// channel marker, and 24h check stamp.
pub fn dir(config_dir: &Path) -> PathBuf {
    config_dir.join(STORE_CATALOG_DIR)
}

/// Built-in baseline version for the unified store catalog.
pub fn bundled_version() -> u32 {
    1
}

/// Built-in baseline store catalog covering the bundled Skills Library pack.
pub fn bundled_store_catalog() -> StoreCatalog {
    let mut entries = Vec::new();
    if let Some(pack) = library_pack_by_id("everyday-life") {
        let mut hasher = Sha256::new();
        let mut total_bytes = 0u64;
        let mut members = Vec::new();
        for skill in library_skills()
            .iter()
            .filter(|s| s.pack.eq_ignore_ascii_case(pack.id))
        {
            let rendered = render_library_skill_md(skill);
            total_bytes = total_bytes.saturating_add(rendered.len() as u64);
            hasher.update(skill.id.as_bytes());
            hasher.update(b"\n");
            hasher.update(rendered.as_bytes());
            members.push(skill.id.to_string());
        }
        entries.push(StoreCatalogEntry {
            id: pack.id.to_string(),
            kind: StoreEntryKind::SkillPack,
            name: pack.name.to_string(),
            description: pack.description.to_string(),
            version: "1.0.0".to_string(),
            sha256: hex::encode(hasher.finalize()),
            size_bytes: total_bytes.max(1),
            license: LIBRARY_PACK_LICENSE.to_string(),
            author: "Nyx Agent".to_string(),
            min_tier: "T0".to_string(),
            category: pack.category.to_string(),
            tags: vec!["bundled".into(), "everyday-life".into()],
            source_url: String::new(),
            skills: members,
        });
    }
    StoreCatalog {
        schema_version: 1,
        version: bundled_version(),
        published_at: String::new(),
        entries,
    }
}

fn valid_entry_id(id: &str) -> bool {
    let s = id.trim();
    !s.is_empty()
        && s.len() <= 96
        && !s.contains(['/', '\\', ':', '\0'])
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn valid_sha256_hex(hex_str: &str) -> bool {
    let s = hex_str.trim();
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses and validates an entire `store_catalog.json` document fail-closed.
/// Rejects malformed JSON, unsupported schema versions, duplicate or unsafe IDs,
/// zero sizes, missing/invalid SHA-256 digests, non-HTTPS/private URLs, or any
/// missing/disallowed SPDX license.
pub fn parse_and_validate_store_catalog(text: &str) -> Result<StoreCatalog, String> {
    if text.len() as u64 > STORE_CATALOG_MAX_BYTES {
        return Err("store catalog exceeds size cap".into());
    }
    let catalog: StoreCatalog =
        serde_json::from_str(text).map_err(|e| format!("store catalog JSON: {e}"))?;
    if catalog.schema_version != 1 {
        return Err(format!(
            "unsupported store catalog schemaVersion {}",
            catalog.schema_version
        ));
    }
    if catalog.version == 0 {
        return Err("store catalog version must be >= 1".into());
    }

    let mut seen_ids = BTreeSet::new();
    for entry in &catalog.entries {
        if !valid_entry_id(&entry.id) {
            return Err(format!("invalid store catalog entry id `{}`", entry.id));
        }
        let norm_id = entry.id.trim().to_ascii_lowercase();
        if !seen_ids.insert(norm_id) {
            return Err(format!("duplicate store catalog entry id `{}`", entry.id));
        }
        if entry.name.trim().is_empty() || entry.version.trim().is_empty() {
            return Err(format!(
                "store catalog entry `{}` missing name or version",
                entry.id
            ));
        }
        if entry.size_bytes == 0 {
            return Err(format!(
                "store catalog entry `{}` must have sizeBytes > 0",
                entry.id
            ));
        }
        if !valid_sha256_hex(&entry.sha256) {
            return Err(format!(
                "store catalog entry `{}` missing valid 64-hex sha256",
                entry.id
            ));
        }
        if !is_allowed_spdx_license(&entry.license) {
            return Err(format!(
                "store catalog entry `{}` license `{}` is missing or not in the SPDX allowlist",
                entry.id, entry.license
            ));
        }
        if entry.kind == StoreEntryKind::SkillPack && entry.skills.is_empty() {
            return Err(format!(
                "store catalog skill_pack `{}` must list member skills",
                entry.id
            ));
        }
        if !entry.source_url.trim().is_empty() {
            let url = entry.source_url.trim();
            if !url.to_ascii_lowercase().starts_with("https://") || !crate::public_http_url(url) {
                return Err(format!(
                    "store catalog entry `{}` sourceUrl must be a public https:// URL",
                    entry.id
                ));
            }
        }
    }
    Ok(catalog)
}

/// Verifies downloaded artifact metadata (SPDX license, exact byte length, and
/// constant-time SHA-256 hex digest) without buffering the payload in RAM.
pub fn verify_entry_digest_and_size(
    entry: &StoreCatalogEntry,
    actual_bytes: u64,
    actual_sha256_hex: &str,
) -> Result<String, String> {
    if !is_allowed_spdx_license(&entry.license) {
        return Err(format!(
            "store entry `{}` license `{}` is not in the SPDX allowlist",
            entry.id, entry.license
        ));
    }
    if actual_bytes != entry.size_bytes {
        return Err(format!(
            "store entry `{}` size mismatch (expected {}, got {actual_bytes})",
            entry.id, entry.size_bytes
        ));
    }
    let want = entry.sha256.trim().to_ascii_lowercase();
    if want.len() != 64 || !want.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected SHA-256 digest must be 64 hex characters".into());
    }
    let got = actual_sha256_hex.trim().to_ascii_lowercase();
    if !crate::ct_eq_bytes(got.as_bytes(), want.as_bytes()) {
        return Err(format!(
            "store entry `{}` sha256 mismatch (expected {want}, got {got})",
            entry.id
        ));
    }
    Ok(got)
}

/// Stream `reader` into `dest` in 64 KiB chunks while enforcing `cap` bytes and
/// computing SHA-256 without buffering the full payload in RAM.
pub fn stream_reader_to_file(
    reader: &mut dyn std::io::Read,
    dest: &Path,
    cap: u64,
) -> Result<(u64, String), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Failed creating staging dir: {e}"))?;
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dest)
        .map_err(|e| format!("Failed opening download file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(out);
                let _ = std::fs::remove_file(dest);
                return Err(format!("Failed reading store item: {e}"));
            }
        };
        total = total.saturating_add(n as u64);
        if total > cap {
            drop(out);
            let _ = std::fs::remove_file(dest);
            return Err("Store download exceeded the maximum allowed size.".into());
        }
        hasher.update(&buf[..n]);
        if let Err(e) = out.write_all(&buf[..n]) {
            drop(out);
            let _ = std::fs::remove_file(dest);
            return Err(format!("Failed writing store item: {e}"));
        }
    }
    if let Err(e) = out.sync_all() {
        drop(out);
        let _ = std::fs::remove_file(dest);
        return Err(format!("Failed syncing downloaded store item: {e}"));
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Verifies downloaded artifact bytes against a validated [`StoreCatalogEntry`]:
/// checks SPDX license allowlist, exact byte length, and constant-time SHA-256.
pub fn verify_entry_payload(entry: &StoreCatalogEntry, bytes: &[u8]) -> Result<String, String> {
    if !is_allowed_spdx_license(&entry.license) {
        return Err(format!(
            "store entry `{}` license `{}` is not in the SPDX allowlist",
            entry.id, entry.license
        ));
    }
    if bytes.len() as u64 != entry.size_bytes {
        return Err(format!(
            "store entry `{}` size mismatch (expected {}, got {})",
            entry.id,
            entry.size_bytes,
            bytes.len()
        ));
    }
    verify_sha256_hex(bytes, &entry.sha256)
}

/// Verifies `store_catalog.json` against `SHA256SUMS` and `SHA256SUMS.minisig`
/// with `pubkey`, then parses and validates every entry fail-closed.
pub fn check(pubkey: &str, text: &str, sums: &str, sig: &str) -> Result<StoreCatalog, String> {
    if text.len() as u64 > STORE_CATALOG_MAX_BYTES {
        return Err("store catalog is too big".into());
    }
    rv::verify_asset(
        Some(pubkey),
        sums,
        Some(sig),
        STORE_CATALOG_FILE,
        text.as_bytes(),
    )
    .map_err(|r| r.reason())?;
    parse_and_validate_store_catalog(text)
}

fn read(dir: &Path) -> Option<(String, String, String)> {
    let r = |n: &str| std::fs::read_to_string(dir.join(n)).ok();
    Some((r(STORE_CATALOG_FILE)?, r(rv::SUMS_NAME)?, r(rv::SIG_NAME)?))
}

fn from_this_channel(config_dir: &Path) -> bool {
    cu::channel_matches_receipt(config_dir, saved_channel(config_dir).as_deref())
}

/// Saved verified store catalog when channel receipt matches, signature +
/// SPDX validation pass, and `catalog.version > bundled`.
pub fn saved_with(config_dir: &Path, pubkey: &str, bundled: u32) -> Option<StoreCatalog> {
    if !from_this_channel(config_dir) {
        return None;
    }
    let (text, sums, sig) = read(&dir(config_dir))?;
    let cat = check(pubkey, &text, &sums, &sig).ok()?;
    (cat.version > bundled).then_some(cat)
}

/// [`saved_with`] with [`rv::RELEASE_PUBKEY`] and [`bundled_version`].
pub fn saved(config_dir: &Path) -> Option<StoreCatalog> {
    let pubkey = rv::RELEASE_PUBKEY?;
    saved_with(config_dir, pubkey, bundled_version())
}

/// Active store catalog: verified saved catalog if newer than bundled, else
/// [`bundled_store_catalog`].
pub fn current(config_dir: &Path) -> StoreCatalog {
    saved(config_dir).unwrap_or_else(bundled_store_catalog)
}

/// Version of the active store catalog.
pub fn current_version(config_dir: &Path) -> u32 {
    saved(config_dir)
        .map(|c| c.version.max(bundled_version()))
        .unwrap_or_else(bundled_version)
}

/// The three release assets for `store_catalog.json` when hosted at this
/// repository's release URLs.
pub fn assets(rel: &Release) -> Option<[&ReleaseAsset; 3]> {
    cu::assets_for(rel, STORE_CATALOG_FILE)
}

/// Validates and atomically saves a newer signed `store_catalog.json` via
/// `.part` staging before rename. Returns `Ok(Some(version))` when adopted,
/// `Ok(None)` when not newer than `current`.
pub fn adopt(
    config_dir: &Path,
    pubkey: &str,
    current: u32,
    channel: &str,
    text: &str,
    sums: &str,
    sig: &str,
) -> Result<Option<u32>, String> {
    let cat = check(pubkey, text, sums, sig)?;
    if cat.version <= current {
        return Ok(None);
    }
    let folder = dir(config_dir);
    cu::save_all_staged(
        &folder,
        [
            (STORE_CATALOG_FILE, text),
            (rv::SUMS_NAME, sums),
            (rv::SIG_NAME, sig),
            (CHANNEL_FILE, channel),
        ],
    )
    .inspect_err(|_| {
        let _ = std::fs::remove_file(folder.join("checked_ms"));
    })?;
    Ok(Some(cat.version))
}

/// Fetches `rel`'s signed `store_catalog.json` assets and adopts if valid and
/// newer than `current_version(config_dir)`.
pub fn refresh(
    pubkey: &str,
    rel: &Release,
    config_dir: &Path,
    channel: &str,
    get: Get,
) -> Result<Option<u32>, String> {
    let Some([cat, sums, sig]) = assets(rel) else {
        return Ok(None);
    };
    let mut text = |asset: &ReleaseAsset, cap: u64| -> Result<String, String> {
        String::from_utf8(get(&asset.url, cap)?).map_err(|_| format!("{} isn't text", asset.name))
    };
    let sums = text(sums, cu::TEXT_CAP)?;
    let sig = text(sig, cu::TEXT_CAP)?;
    let cat = text(cat, STORE_CATALOG_MAX_BYTES)?;
    adopt(
        config_dir,
        pubkey,
        current_version(config_dir),
        channel,
        &cat,
        &sums,
        &sig,
    )
}

pub fn due(config_dir: &Path, now_ms: u64) -> bool {
    cu::is_due(&dir(config_dir), now_ms)
}

pub fn stamp(config_dir: &Path, now_ms: u64) {
    cu::write_stamp(&dir(config_dir), now_ms);
}

pub fn forget(config_dir: &Path) {
    let _ = std::fs::remove_dir_all(dir(config_dir));
}

pub fn saved_channel(config_dir: &Path) -> Option<String> {
    cu::saved_channel_in(&dir(config_dir))
}

pub fn tidy(config_dir: &Path, channel: &str) -> bool {
    let Some(pubkey) = rv::RELEASE_PUBKEY else {
        let had = dir(config_dir).join(STORE_CATALOG_FILE).exists();
        forget(config_dir);
        return had;
    };
    tidy_with(config_dir, channel, pubkey, bundled_version())
}

pub fn tidy_with(config_dir: &Path, channel: &str, pubkey: &str, bundled: u32) -> bool {
    if !dir(config_dir).join(STORE_CATALOG_FILE).exists() {
        return false;
    }
    let stale = saved_channel(config_dir).as_deref() != Some(channel)
        || saved_with(config_dir, pubkey, bundled).is_none();
    if stale {
        forget(config_dir);
    }
    stale
}

/// Computes `sha256` hex for any catalog entry bytes (convenience wrapper).
pub fn catalog_sha256_hex(bytes: &[u8]) -> String {
    sha256_hex_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUB: &str = include_str!("../data/test_store_catalog/test.pub");
    const TEXT: &str = include_str!("../data/test_store_catalog/store_catalog.json");
    const SUMS: &str = include_str!("../data/test_store_catalog/SHA256SUMS");
    const SIG: &str = include_str!("../data/test_store_catalog/SHA256SUMS.minisig");

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "store-catalog-{name}-{}-{}",
            std::process::id(),
            crate::new_token()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn bundled_store_catalog_validates_with_allowed_spdx_license() {
        let cat = bundled_store_catalog();
        assert_eq!(cat.version, bundled_version());
        assert!(!cat.entries.is_empty());
        let json = serde_json::to_string(&cat).unwrap();
        let parsed = parse_and_validate_store_catalog(&json).expect("bundled catalog valid");
        assert_eq!(parsed.entries[0].id, "everyday-life");
        assert_eq!(parsed.entries[0].kind, StoreEntryKind::SkillPack);
        assert!(is_allowed_spdx_license(&parsed.entries[0].license));
    }

    #[test]
    fn signed_store_catalog_verifies_and_fails_closed_on_bad_sig_hash_or_license() {
        let cat = check(PUB, TEXT, SUMS, SIG).expect("valid signed catalog");
        assert_eq!(cat.version, 99);
        assert_eq!(cat.entries.len(), 3);
        assert_eq!(cat.entries[0].kind, StoreEntryKind::Skill);
        assert_eq!(cat.entries[1].kind, StoreEntryKind::SkillPack);
        assert_eq!(cat.entries[2].kind, StoreEntryKind::KnowledgePack);

        // Tampered catalog fails checksum check.
        let edited = TEXT.replace("Tidy Notes", "Tampered Notes");
        assert!(check(PUB, &edited, SUMS, SIG).is_err());

        // Wrong signing key fails closed.
        let other_key = rv::RELEASE_PUBKEY.unwrap();
        assert!(check(other_key, TEXT, SUMS, SIG).is_err());

        // Missing or forged signature fails closed.
        assert!(check(PUB, TEXT, SUMS, "").is_err());
        assert!(check(PUB, TEXT, SUMS, "untrusted comment: forged\nAAAA\n").is_err());

        // Disallowed or missing SPDX license fails closed even if parsed directly.
        for bad_lic in ["Proprietary", "GPL-3.0-only", "NOASSERTION", ""] {
            let bad_json = TEXT.replace(
                "\"license\": \"MIT\"",
                &format!("\"license\": \"{bad_lic}\""),
            );
            let err = parse_and_validate_store_catalog(&bad_json).unwrap_err();
            assert!(err.contains("SPDX allowlist"), "bad_lic={bad_lic}: {err}");
        }

        // Private/non-HTTPS sourceUrl fails closed.
        let bad_url = TEXT.replace(
            "https://github.com/blackviperxiii-ui/GrokHub/releases/download/v9.9.9/tidy-notes.md",
            "http://127.0.0.1/tidy-notes.md",
        );
        assert!(parse_and_validate_store_catalog(&bad_url).is_err());
    }

    #[test]
    fn adopt_refresh_and_tidy_use_atomic_part_swap_and_channel_isolation() {
        let cfg = temp("adopt");
        assert_eq!(saved_with(&cfg, PUB, 1), None);
        assert_eq!(
            adopt(&cfg, PUB, 99, "beta", TEXT, SUMS, SIG),
            Ok(None),
            "not newer"
        );
        assert!(!dir(&cfg).join(STORE_CATALOG_FILE).exists());

        assert_eq!(adopt(&cfg, PUB, 1, "beta", TEXT, SUMS, SIG), Ok(Some(99)));
        let loaded = saved_with(&cfg, PUB, 1).expect("saved catalog");
        assert_eq!(loaded.version, 99);

        // Tampering on disk fails verification and returns None.
        std::fs::write(
            dir(&cfg).join(STORE_CATALOG_FILE),
            TEXT.replace("Tidy Notes", "Evil Notes"),
        )
        .unwrap();
        assert_eq!(saved_with(&cfg, PUB, 1), None);
        assert!(tidy_with(&cfg, "beta", PUB, 1));
        assert!(!dir(&cfg).join(STORE_CATALOG_FILE).exists());

        // Channel switch invalidates old catalog.
        assert_eq!(adopt(&cfg, PUB, 1, "beta", TEXT, SUMS, SIG), Ok(Some(99)));
        assert!(tidy_with(&cfg, "stable", PUB, 1));
        assert!(!dir(&cfg).join(STORE_CATALOG_FILE).exists());

        // Payload verification enforces exact size and SHA-256.
        let payload = b"clean store entry payload";
        let entry = StoreCatalogEntry {
            id: "demo".into(),
            kind: StoreEntryKind::Skill,
            name: "Demo".into(),
            description: "Demo".into(),
            version: "1.0.0".into(),
            sha256: catalog_sha256_hex(payload),
            size_bytes: payload.len() as u64,
            license: "MIT".into(),
            author: String::new(),
            min_tier: String::new(),
            category: String::new(),
            tags: Vec::new(),
            source_url: String::new(),
            skills: Vec::new(),
        };
        assert!(verify_entry_payload(&entry, payload).is_ok());
        assert!(verify_entry_payload(&entry, b"tampered entry payload!!").is_err());
        assert!(verify_entry_payload(&entry, b"short").is_err());

        let _ = std::fs::remove_dir_all(&cfg);
    }
}
