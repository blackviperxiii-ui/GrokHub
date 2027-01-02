//! The signed model catalog. Each release ships `local_catalog.toml` beside
//! its assets, listed in the release's `SHA256SUMS`, which is signed with the
//! release key. An older app saves a newer catalog from the newest release
//! of its channel, so new models reach it without an app update.
//!
//! Nothing unsigned is ever used: the three files are checked when saved and
//! again every time the app starts, and a catalog that doesn't parse whole,
//! or isn't newer than the built-in one, is ignored.

use std::path::{Path, PathBuf};

use crate::local_setup::LocalModel;
use crate::release_verify::{self as rv, Release, ReleaseAsset};

/// The catalog's name in a release and on disk.
pub const FILE: &str = "local_catalog.toml";

/// A catalog this big is not a catalog.
pub const MAX_BYTES: u64 = 1 << 20;

/// How often the app looks for a newer catalog.
pub const CHECK_EVERY_MS: u64 = 24 * 60 * 60 * 1000;
/// The update channel (its receipt word) the saved catalog came from.
const CHANNEL_FILE: &str = "channel";

const STAMP: &str = "checked_ms";

/// `{config}/catalog`: the saved catalog with its sums and signature.
pub fn dir(config_dir: &Path) -> PathBuf {
    config_dir.join("catalog")
}

/// Check a catalog against signed sums with `pubkey`, then parse it. Its
/// version, or why it can't be used.
pub fn check(pubkey: &str, text: &str, sums: &str, sig: &str) -> Result<u32, String> {
    if text.len() as u64 > MAX_BYTES {
        return Err("the catalog is too big".into());
    }
    rv::verify_asset(Some(pubkey), sums, Some(sig), FILE, text.as_bytes())
        .map_err(|r| r.reason())?;
    catalog_version(text)
        .ok_or_else(|| "the catalog doesn't load in this version of the app".into())
}

/// The version of a catalog that loads whole in this app. Parsing keeps its
/// strings for the run, so a text already parsed isn't parsed again: the
/// daily look reads the same saved and downloaded text day after day.
fn catalog_version(text: &str) -> Option<u32> {
    use std::hash::{Hash, Hasher};
    static SEEN: std::sync::Mutex<Vec<(u64, Option<u32>)>> = std::sync::Mutex::new(Vec::new());
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let key = h.finish();
    if let Some(&(_, v)) = SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| *k == key)
    {
        return v;
    }
    let v = crate::local_setup::parse_catalog(text).map(|(v, _)| v);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() >= 8 {
        seen.remove(0);
    }
    seen.push((key, v));
    v
}

/// The models of the saved catalog that applies, parsed once per text (the
/// strings live for the run). This is the catalog the next start uses.
pub fn saved_models(config_dir: &Path) -> Option<&'static [LocalModel]> {
    use std::hash::{Hash, Hasher};
    static PARSED: std::sync::Mutex<Vec<(u64, &'static [LocalModel])>> =
        std::sync::Mutex::new(Vec::new());
    let text = saved(config_dir)?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let key = h.finish();
    let mut parsed = PARSED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, rows)) = parsed.iter().find(|(k, _)| *k == key) {
        return Some(rows);
    }
    let rows: &'static [LocalModel] = Box::leak(
        crate::local_setup::parse_catalog(&text)?
            .1
            .into_boxed_slice(),
    );
    if parsed.len() >= 8 {
        parsed.remove(0);
    }
    parsed.push((key, rows));
    Some(rows)
}

fn read(dir: &Path) -> Option<(String, String, String)> {
    let r = |n: &str| std::fs::read_to_string(dir.join(n)).ok();
    Some((r(FILE)?, r(rv::SUMS_NAME)?, r(rv::SIG_NAME)?))
}

/// The saved catalog's text, when it came from the update channel the
/// receipt names, still verifies with `pubkey` and is newer than `bundled`.
pub fn saved_with(config_dir: &Path, pubkey: &str, bundled: u32) -> Option<String> {
    if !from_this_channel(config_dir) {
        return None;
    }
    let (text, sums, sig) = read(&dir(config_dir))?;
    let v = check(pubkey, &text, &sums, &sig).ok()?;
    (v > bundled).then_some(text)
}

/// Every process that reads the catalog (the app, the hub) agrees on this:
/// a catalog without its channel, or from another channel than the channel
/// receipt's, isn't used. With no receipt, the app's start-up [`tidy`]
/// compares it with the channel the app was built for.
pub(crate) fn channel_matches_receipt(config_dir: &Path, saved_channel: Option<&str>) -> bool {
    let Some(saved) = saved_channel else {
        return false;
    };
    std::fs::read_to_string(config_dir.join(crate::CHANNEL_RECEIPT))
        .ok()
        .filter(|t| !t.trim().is_empty())
        .is_none_or(|t| crate::Channel::from_receipt(&t).as_str() == saved)
}

fn from_this_channel(config_dir: &Path) -> bool {
    channel_matches_receipt(config_dir, saved_channel(config_dir).as_deref())
}

/// [`saved_with`] for the release key and the built-in catalog. Never
/// `None`-to-`Some` without a key: an unsigned build uses only its own.
pub fn saved(config_dir: &Path) -> Option<String> {
    let pubkey = rv::RELEASE_PUBKEY?;
    // The built-in version, read without the saved one (no recursion).
    saved_with(config_dir, pubkey, crate::local_setup::bundled_version())
}

/// The three release assets a signed catalog file needs, when the release has
/// them at this repo's own download addresses.
pub fn assets_for<'a>(rel: &'a Release, file: &str) -> Option<[&'a ReleaseAsset; 3]> {
    let found = [
        rel.asset(file)?,
        rel.asset(rv::SUMS_NAME)?,
        rel.asset(rv::SIG_NAME)?,
    ];
    found
        .iter()
        .all(|a| rv::download_url_ok(&a.url, &a.name))
        .then_some(found)
}

/// The three release assets a catalog update needs, when the release has
/// them at this repo's own download addresses.
pub fn assets(rel: &Release) -> Option<[&ReleaseAsset; 3]> {
    assets_for(rel, FILE)
}

/// Save a downloaded catalog when it verifies and is newer than what this
/// app uses now (`current`). `Ok(Some(v))` once saved; it is used from the
/// next start. Files are written whole beside their final names first. Rows
/// the catalog changed or dropped are listed for
/// [`crate::model_lifecycle::run`] to replace or clean up.
pub fn adopt(
    config_dir: &Path,
    pubkey: &str,
    current: u32,
    channel: &str,
    text: &str,
    sums: &str,
    sig: &str,
) -> Result<Option<u32>, String> {
    let v = check(pubkey, text, sums, sig)?;
    if v <= current {
        return Ok(None);
    }
    let old_models = previous_models(config_dir);
    let new_models = crate::local_setup::parse_catalog(text)
        .map(|(_, m)| m)
        .unwrap_or_default();
    let dir = dir(config_dir);
    save_all(
        &dir,
        [
            (FILE, text),
            (rv::SUMS_NAME, sums),
            (rv::SIG_NAME, sig),
            (CHANNEL_FILE, channel),
        ],
    )
    .inspect_err(|_| {
        // A disk or file-lock failure, not a bad catalog: look again next time.
        let _ = std::fs::remove_file(dir.join(STAMP));
    })?;
    crate::model_lifecycle::record(
        config_dir,
        crate::model_lifecycle::retire(&old_models, &new_models),
    );
    crate::model_lifecycle::remember_catalog(config_dir, v, &new_models);
    Ok(Some(v))
}

fn previous_models(config_dir: &Path) -> Vec<LocalModel> {
    std::fs::read_to_string(dir(config_dir).join(FILE))
        .ok()
        .and_then(|t| crate::local_setup::parse_catalog(&t))
        .map(|(_, m)| m)
        .unwrap_or_else(crate::local_setup::bundled_models)
}

/// Write every file beside its final name as `.part`, then rename them all, so
/// a full disk or I/O error stops the save before any saved file is replaced.
pub(crate) fn save_all_staged(dir: &Path, files: [(&str, &str); 4]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("catalog folder: {e}"))?;
    for (name, body) in files {
        std::fs::write(dir.join(format!("{name}.part")), body)
            .map_err(|e| format!("{name}: {e}"))?;
    }
    for (name, _) in files {
        std::fs::rename(dir.join(format!("{name}.part")), dir.join(name))
            .map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

fn save_all(dir: &Path, files: [(&str, &str); 4]) -> Result<(), String> {
    save_all_staged(dir, files)
}

/// A capped GET, `(url, byte cap) -> body`, that refuses a body over the cap.
pub type Get<'a> = &'a mut dyn FnMut(&str, u64) -> Result<Vec<u8>, String>;

/// `SHA256SUMS` and its signature are a few KB.
pub const TEXT_CAP: u64 = 64 * 1024;

/// Fetch `rel`'s catalog with its signed sums and save it when it verifies
/// and is newer than what this app uses now. `Ok(None)` when the release has
/// no catalog at its own download addresses (nothing is fetched then), or
/// its catalog isn't newer.
pub fn refresh(
    pubkey: &str,
    rel: &Release,
    config_dir: &Path,
    channel: &str,
    get: Get,
) -> Result<Option<u32>, String> {
    // Releases made before the catalog shipped have none: nothing to do.
    let Some([cat, sums, sig]) = assets(rel) else {
        return Ok(None);
    };
    let mut text = |asset: &ReleaseAsset, cap: u64| -> Result<String, String> {
        String::from_utf8(get(&asset.url, cap)?).map_err(|_| format!("{} isn't text", asset.name))
    };
    let sums = text(sums, TEXT_CAP)?;
    let sig = text(sig, TEXT_CAP)?;
    let cat = text(cat, MAX_BYTES)?;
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

/// The catalog version this app runs with now: the saved one when it
/// applies, else the built-in one.
pub fn current_version(config_dir: &Path) -> u32 {
    let bundled = crate::local_setup::bundled_version();
    // The cached parse: this runs on every daily look.
    saved(config_dir)
        .and_then(|t| catalog_version(&t))
        .map_or(bundled, |v| v.max(bundled))
}

pub(crate) fn is_due(dir: &Path, now_ms: u64) -> bool {
    std::fs::read_to_string(dir.join(STAMP))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .is_none_or(|last| last > now_ms || now_ms - last >= CHECK_EVERY_MS)
}

/// Whether a day has passed since the last look. A missing stamp is due, and
/// so is one later than now (the clock was set back).
pub fn due(config_dir: &Path, now_ms: u64) -> bool {
    is_due(&dir(config_dir), now_ms)
}

/// Drop the saved catalog and its stamp, so the built-in one is used from
/// the next start and the next look runs at once. For a change of update
/// channel: a catalog from the old channel's releases mustn't stay.
pub fn forget(config_dir: &Path) {
    let _ = std::fs::remove_dir_all(dir(config_dir));
}

pub(crate) fn saved_channel_in(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(CHANNEL_FILE)).ok()?;
    Some(text.trim().to_string())
}

/// The update channel the saved catalog came from.
pub fn saved_channel(config_dir: &Path) -> Option<String> {
    saved_channel_in(&dir(config_dir))
}

/// Before the catalog is read: [`forget`] a saved one that came from
/// another channel (however the channel changed), or that no longer applies
/// (half saved, changed on disk, or not newer than the built-in one), so the
/// next look runs at once. Then list what the catalog this start uses
/// changed since the last one. `true` when it forgot a saved catalog.
pub fn tidy(config_dir: &Path, channel: &str) -> bool {
    let bundled = crate::local_setup::bundled_version();
    let forgot = if let Some(pubkey) = rv::RELEASE_PUBKEY {
        tidy_with(config_dir, channel, pubkey, bundled)
    } else {
        // A build without the release key never uses a saved catalog.
        let had = dir(config_dir).join(FILE).exists();
        forget(config_dir);
        had
    };
    match saved_models(config_dir) {
        Some(rows) => {
            crate::model_lifecycle::note_catalog(config_dir, current_version(config_dir), rows);
        }
        None => crate::model_lifecycle::note_catalog(
            config_dir,
            bundled,
            &crate::local_setup::bundled_models(),
        ),
    }
    forgot
}

/// [`tidy`] with the key and the built-in version passed in.
pub fn tidy_with(config_dir: &Path, channel: &str, pubkey: &str, bundled: u32) -> bool {
    if !dir(config_dir).join(FILE).exists() {
        return false;
    }
    let stale = saved_channel(config_dir).as_deref() != Some(channel)
        || saved_with(config_dir, pubkey, bundled).is_none();
    if stale {
        forget(config_dir);
    }
    stale
}

pub(crate) fn write_stamp(dir: &Path, now_ms: u64) {
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(dir.join(STAMP), now_ms.to_string());
    }
}

/// Note a look, found or not, so a failure also waits a day.
pub fn stamp(config_dir: &Path, now_ms: u64) {
    write_stamp(&dir(config_dir), now_ms);
}

#[cfg(test)]
#[path = "catalog_update_tests.rs"]
mod tests;
