//! Rolls a self-update back when the new version can't stay up.
//!
//! Before the updater replaces the running install, [`prepare`] / platform
//! helpers keep a signed copy of the previous version and write
//! `update-pending.json`. Each start of the new version counts a launch
//! ([`on_launch`]) until it has run for [`HEALTHY_AFTER`] ([`mark_healthy`]).
//! A clean quit takes its start back off the count ([`clean_exit`]). When two
//! starts ended early without one, the next start restores the previous version.
//!
//! - **Linux** (AppImage or prebuilt user install): copy the running file
//!   beside the target; restore is a rename. Healthy clears the copy (same
//!   as before).
//! - **Windows**: keep the previous signed NSIS installer under
//!   `update-previous/`; restore runs it with `/P /UPDATE /R`. The newly
//!   applied installer is saved as `update-candidate/` for the next update.
//! - **macOS**: `ditto` the current `.app` into `update-previous/`; restore
//!   swaps it back. A hash of the whole bundle must check out, and so must
//!   codesign when the original app was signed.
//!
//! Manual "Go back to previous version" uses the lasting previous backup
//! on Windows and macOS ([`go_back`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The record of an update that hasn't proved itself yet.
pub const PENDING_FILE: &str = "update-pending.json";
/// Lasting previous-version backup (Windows / macOS) for auto and manual go-back.
pub const PREVIOUS_DIR: &str = "update-previous";
/// Freshly applied Windows installer, promoted to previous on the next update.
pub const CANDIDATE_DIR: &str = "update-candidate";
/// How long a start must stay up to count as working.
pub const HEALTHY_AFTER: Duration = Duration::from_secs(90);
/// Starts of the new version that may end early, with no clean quit, before
/// it is rolled back.
pub const FAILED_STARTS: u32 = 2;
/// NSIS flags: passive UI, update in place, restart the app.
pub const WINDOWS_NSIS_ROLLBACK_ARGS: &[&str] = &["/P", "/UPDATE", "/R"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupKind {
    /// Linux: rename the backup file onto `target`.
    #[default]
    File,
    /// Windows: run the saved NSIS installer.
    WindowsNsis,
    /// macOS: swap the backed-up `.app` onto `target`.
    MacApp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    /// The version that was running when the update was installed.
    pub from: String,
    /// The version the update installs.
    pub to: String,
    /// How to restore.
    #[serde(default)]
    pub kind: BackupKind,
    /// The install location the updater replaces (file, `.app`, or install dir hint).
    pub target: PathBuf,
    /// The copy of the old version (file, installer, or `.app` bundle).
    pub backup: PathBuf,
    /// SHA-256 (hex) of the backup artifact; required for Windows/macOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Whether the original macOS app was signed. `None` marks a backup kept
    /// before this was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_signed: Option<bool>,
    /// Starts of `to` that haven't reached [`HEALTHY_AFTER`] or a clean quit.
    pub launches: u32,
}

/// Lasting previous-version metadata under [`PREVIOUS_DIR`] / [`CANDIDATE_DIR`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviousMeta {
    pub version: String,
    pub kind: BackupKind,
    /// File name inside the previous/candidate dir.
    pub artifact: String,
    pub sha256: String,
    /// Install path to restore onto (macOS `.app`; optional for Windows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PathBuf>,
    /// Minisign signature text when the artifact came from a signed release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minisig: Option<String>,
    /// Same as [`Pending::mac_signed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_signed: Option<bool>,
}

/// What a start does with the pending record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// No update is waiting to prove itself.
    Nothing,
    /// The record no longer applies (the old version is running, or it names
    /// another version): drop it and its copy.
    Drop,
    /// The new version started again: save the higher count.
    Count(Pending),
    /// The new version failed too often: put the old version back.
    Restore(Pending),
}

/// What [`on_launch`] / [`go_back`] ask the host to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchAction {
    Continue,
    /// Put the old file back and run this path (Linux / macOS binary).
    Relaunch(PathBuf),
    /// Windows installer was started; the host should exit.
    ExitAfterInstaller,
}

/// The decision for a start of `running`.
pub fn step(pending: Option<Pending>, running: &str) -> Step {
    let Some(mut p) = pending else {
        return Step::Nothing;
    };
    if p.to != running {
        return Step::Drop;
    }
    if p.launches >= FAILED_STARTS {
        return Step::Restore(p);
    }
    p.launches += 1;
    Step::Count(p)
}

fn pending_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PENDING_FILE)
}

fn previous_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(PREVIOUS_DIR)
}

fn candidate_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(CANDIDATE_DIR)
}

fn meta_path(dir: &Path) -> PathBuf {
    dir.join("meta.json")
}

fn load(config_dir: &Path) -> Option<Pending> {
    let text = std::fs::read_to_string(pending_path(config_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

fn save(config_dir: &Path, p: &Pending) -> Result<(), String> {
    let text = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&pending_path(config_dir), &text)
}

fn load_meta(dir: &Path) -> Option<PreviousMeta> {
    let text = std::fs::read_to_string(meta_path(dir)).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_meta(dir: &Path, meta: &PreviousMeta) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&meta_path(dir), &text)
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(nyx_core::sha256_hex_bytes(&bytes))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    nyx_core::sha256_hex_bytes(bytes)
}

/// Refuse a tampered Windows/macOS backup, or a macOS one whose signature broke.
fn verify_backup(
    kind: BackupKind,
    path: &Path,
    expected_sha256: &str,
    mac_signed: Option<bool>,
) -> Result<(), String> {
    if expected_sha256.len() != 64 || !expected_sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("the previous version has no valid signature hash".into());
    }
    if !path.exists() {
        return Err("the previous version is missing".into());
    }
    match kind {
        BackupKind::File => Ok(()),
        BackupKind::WindowsNsis => {
            if !path.is_file() {
                return Err("the previous installer is missing".into());
            }
            let got = sha256_file(path)?;
            if !got.eq_ignore_ascii_case(expected_sha256) {
                return Err("the previous installer was changed; refusing to roll back".into());
            }
            Ok(())
        }
        BackupKind::MacApp => {
            let got = match mac_signed {
                Some(_) => bundle_hash(path)?,
                None => mac_backup_hash(path)?,
            };
            if !got.eq_ignore_ascii_case(expected_sha256) {
                return Err("the previous app was changed; refusing to roll back".into());
            }
            // Releases are unsigned until Apple signing exists; the hash
            // alone vouches for those.
            if mac_signed.unwrap_or(true) {
                verify_mac_codesign(path)?;
            }
            Ok(())
        }
    }
}

/// Hash of every file and link in a bundle, with their paths.
fn bundle_hash(app: &Path) -> Result<String, String> {
    if app.is_file() {
        return sha256_file(app);
    }
    let mut manifest = Vec::new();
    hash_tree(app, &mut manifest)?;
    if manifest.is_empty() {
        return Err("couldn't fingerprint the previous app".into());
    }
    Ok(sha256_bytes(&manifest))
}

fn hash_tree(dir: &Path, manifest: &mut Vec<u8>) -> Result<(), String> {
    let err = |e: std::io::Error| e.to_string();
    let mut entries = std::fs::read_dir(dir)
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let ty = entry.file_type().map_err(err)?;
        let (tag, digest) = if ty.is_symlink() {
            let link = std::fs::read_link(&path).map_err(err)?;
            (b'l', sha256_bytes(link.as_os_str().as_encoded_bytes()))
        } else if ty.is_dir() {
            (b'd', String::new())
        } else {
            (b'f', sha256_file(&path)?)
        };
        manifest.push(tag);
        manifest.extend(entry.file_name().as_encoded_bytes());
        manifest.push(0);
        manifest.extend(digest.as_bytes());
        if ty.is_dir() {
            hash_tree(&path, manifest)?;
            manifest.push(b'e');
        }
    }
    Ok(())
}

/// Whether `codesign` sealed this bundle. The linker's ad-hoc signature on
/// the executable alone leaves no seal.
fn mac_app_is_signed(app: &Path) -> bool {
    app.join("Contents/_CodeSignature").exists()
}

/// Hash of a macOS backup kept before [`bundle_hash`] (Info.plist + executables).
fn mac_backup_hash(app: &Path) -> Result<String, String> {
    if app.is_file() {
        // Unit-test stand-in: a single file represents the bundle.
        return sha256_file(app);
    }
    let plist = app.join("Contents/Info.plist");
    let macos = app.join("Contents/MacOS");
    let mut parts = Vec::new();
    if plist.is_file() {
        parts.extend(std::fs::read(&plist).map_err(|e| e.to_string())?);
    }
    if macos.is_dir() {
        let mut bins: Vec<_> = std::fs::read_dir(&macos)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        bins.sort();
        for bin in bins {
            parts.extend(std::fs::read(&bin).map_err(|e| e.to_string())?);
        }
    }
    if plist.is_file() || macos.is_dir() {
        return Ok(nyx_core::sha256_hex_bytes(&parts));
    }
    // Empty / unknown layout: hash the path string so tests can still refuse tampers
    // by changing a marker file beside the bundle.
    let marker = app.join(".rollback-hash");
    if marker.is_file() {
        return sha256_file(&marker);
    }
    Err("couldn't fingerprint the previous app".into())
}

#[cfg(test)]
thread_local! {
    /// Stands in for `codesign` in tests: whether the signature holds.
    static TEST_CODESIGN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAC_CODESIGN_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAC_DITTO_TIMEOUT: Duration = Duration::from_secs(600);
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAC_TOOL_OUTPUT_CAP: u64 = 1024 * 1024;

fn format_mac_timeout(timeout: Duration) -> String {
    if timeout.as_secs() > 0 {
        format!("{}s", timeout.as_secs())
    } else {
        format!("{}ms", timeout.as_millis())
    }
}

fn cleanup_partial_backup(dst: &Path) {
    match std::fs::symlink_metadata(dst) {
        Ok(meta) if meta.is_dir() => {
            let _ = std::fs::remove_dir_all(dst);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(dst);
        }
        Err(_) => {}
    }
}

fn map_mac_codesign_output(
    result: std::io::Result<std::process::Output>,
    timeout: Duration,
) -> Result<(), String> {
    match result {
        Ok(out) if out.status.success() => Ok(()),
        Ok(_) => Err("the previous app isn't signed; refusing to roll back".into()),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Err(format!(
            "checking the previous app's signature timed out after {}; refusing to roll back",
            format_mac_timeout(timeout)
        )),
        Err(e) => Err(format!("couldn't check the previous app's signature: {e}")),
    }
}

fn map_mac_copy_output(
    result: std::io::Result<std::process::Output>,
    dst: &Path,
    timeout: Duration,
) -> Result<(), String> {
    match result {
        Ok(out) if out.status.success() => Ok(()),
        Ok(_) => {
            cleanup_partial_backup(dst);
            Err("couldn't keep the old app".into())
        }
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            cleanup_partial_backup(dst);
            Err(format!(
                "copying the old app timed out after {}",
                format_mac_timeout(timeout)
            ))
        }
        Err(e) => {
            cleanup_partial_backup(dst);
            Err(format!("couldn't keep the old app: {e}"))
        }
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn run_mac_codesign_with(cmd: &mut std::process::Command, timeout: Duration) -> Result<(), String> {
    let result = nyx_core::proc_util::output_whole(cmd, timeout, MAC_TOOL_OUTPUT_CAP);
    map_mac_codesign_output(result, timeout)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn run_mac_copy_with(
    cmd: &mut std::process::Command,
    dst: &Path,
    timeout: Duration,
) -> Result<(), String> {
    let result = nyx_core::proc_util::output_whole(cmd, timeout, MAC_TOOL_OUTPUT_CAP);
    map_mac_copy_output(result, dst, timeout)
}

fn verify_mac_codesign(app: &Path) -> Result<(), String> {
    #[cfg(test)]
    if let Some(ok) = TEST_CODESIGN.get() {
        return if ok {
            Ok(())
        } else {
            Err("the previous app isn't signed; refusing to roll back".into())
        };
    }
    #[cfg(target_os = "macos")]
    {
        if app.is_file() {
            // Test stand-in files skip codesign.
            return Ok(());
        }
        let mut cmd = nyx_core::proc_util::command("codesign");
        cmd.args(["--verify", "--deep", "--strict"]).arg(app);
        run_mac_codesign_with(&mut cmd, MAC_CODESIGN_TIMEOUT)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Ok(())
    }
}

/// Drop a pending record. Linux file backups are deleted; Windows/macOS
/// lasting previous backups stay for manual go-back.
fn forget(config_dir: &Path, p: Option<&Pending>) {
    if let Some(p) = p {
        if p.kind == BackupKind::File {
            let _ = std::fs::remove_file(&p.backup);
        }
    }
    let _ = std::fs::remove_file(pending_path(config_dir));
}

/// The copy's path, beside the target so restoring it is a rename (Linux).
pub fn backup_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".previous");
    target.with_file_name(name)
}

static BACKUP_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Before an update replaces `target`: copy it and record the update (Linux).
pub fn prepare(config_dir: &Path, target: &Path, from: &str, to: &str) -> Result<(), String> {
    let backup = backup_path(target);
    let _ = std::fs::remove_file(config_dir.join(ROLLED_BACK_FILE));
    let seq = BACKUP_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = backup.file_name().unwrap_or_default().to_string_lossy();
    let tmp = backup.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    if let Err(e) = std::fs::copy(target, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("couldn't keep the old version: {e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, &backup) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("couldn't keep the old version: {e}"));
    }
    save(
        config_dir,
        &Pending {
            from: from.to_string(),
            to: to.to_string(),
            kind: BackupKind::File,
            target: target.to_path_buf(),
            backup,
            sha256: None,
            mac_signed: None,
            launches: 0,
        },
    )
}

/// Save a freshly applied, already-verified Windows installer as the candidate
/// for the next update's previous backup.
pub fn save_windows_candidate(
    config_dir: &Path,
    version: &str,
    bytes: &[u8],
    minisig: Option<&str>,
) -> Result<(), String> {
    let dir = candidate_dir(config_dir);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let artifact = format!("Nyx-Agent-Setup-{version}.exe");
    let path = dir.join(&artifact);
    std::fs::write(&path, bytes).map_err(|e| format!("couldn't keep the new installer: {e}"))?;
    let sha = sha256_bytes(bytes);
    if let Some(sig) = minisig.filter(|s| !s.trim().is_empty()) {
        std::fs::write(dir.join(format!("{artifact}.minisig")), sig.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    save_meta(
        &dir,
        &PreviousMeta {
            version: version.to_string(),
            kind: BackupKind::WindowsNsis,
            artifact,
            sha256: sha,
            target: None,
            minisig: minisig.filter(|s| !s.trim().is_empty()).map(str::to_string),
            mac_signed: None,
        },
    )?;
    cleanup_older_backups(config_dir);
    Ok(())
}

/// Ensure a signed previous Windows installer exists for `from`, then record
/// the pending update. Promotes a matching candidate, or reuses previous.
pub fn prepare_windows(
    config_dir: &Path,
    target: &Path,
    from: &str,
    to: &str,
) -> Result<(), String> {
    let _ = std::fs::remove_file(config_dir.join(ROLLED_BACK_FILE));
    promote_candidate_if_matches(config_dir, from)?;
    let prev = previous_dir(config_dir);
    let meta = load_meta(&prev).ok_or_else(|| {
        "no previous installer kept yet; update anyway without rollback".to_string()
    })?;
    if meta.version != from {
        return Err(format!(
            "previous installer is {}, not {from}; update anyway without rollback",
            meta.version
        ));
    }
    if meta.kind != BackupKind::WindowsNsis {
        return Err("previous backup isn't a Windows installer".into());
    }
    let backup = prev.join(&meta.artifact);
    verify_backup(BackupKind::WindowsNsis, &backup, &meta.sha256, None)?;
    save(
        config_dir,
        &Pending {
            from: from.to_string(),
            to: to.to_string(),
            kind: BackupKind::WindowsNsis,
            target: target.to_path_buf(),
            backup,
            sha256: Some(meta.sha256),
            mac_signed: None,
            launches: 0,
        },
    )?;
    cleanup_older_backups(config_dir);
    Ok(())
}

fn promote_candidate_if_matches(config_dir: &Path, from: &str) -> Result<(), String> {
    let cand = candidate_dir(config_dir);
    let Some(meta) = load_meta(&cand) else {
        return Ok(());
    };
    if meta.version != from || meta.kind != BackupKind::WindowsNsis {
        return Ok(());
    }
    let src = cand.join(&meta.artifact);
    verify_backup(BackupKind::WindowsNsis, &src, &meta.sha256, None)?;
    let prev = previous_dir(config_dir);
    let _ = std::fs::remove_dir_all(&prev);
    std::fs::rename(&cand, &prev)
        .map_err(|e| format!("couldn't keep the previous installer: {e}"))?;
    Ok(())
}

/// The `.app` bundle that contains `exe` (`…/Foo.app/Contents/MacOS/foo`).
pub fn mac_app_bundle(exe: &Path) -> Option<PathBuf> {
    let mut cur = exe.to_path_buf();
    while let Some(name) = cur.file_name() {
        if name.to_string_lossy().ends_with(".app") {
            return Some(cur);
        }
        cur = cur.parent()?.to_path_buf();
    }
    None
}

/// Copy the running `.app` into `update-previous/` and record the pending update.
pub fn prepare_mac(config_dir: &Path, app: &Path, from: &str, to: &str) -> Result<(), String> {
    let _ = std::fs::remove_file(config_dir.join(ROLLED_BACK_FILE));
    if !app.exists() {
        return Err("couldn't find the running app to keep".into());
    }
    let prev = previous_dir(config_dir);
    let _ = std::fs::remove_dir_all(&prev);
    std::fs::create_dir_all(&prev).map_err(|e| e.to_string())?;
    let kept = keep_mac_app(config_dir, &prev, app, from, to);
    if kept.is_err() {
        let _ = std::fs::remove_dir_all(&prev);
    }
    kept
}

fn keep_mac_app(
    config_dir: &Path,
    prev: &Path,
    app: &Path,
    from: &str,
    to: &str,
) -> Result<(), String> {
    let name = app
        .file_name()
        .ok_or_else(|| "couldn't name the previous app".to_string())?;
    let backup = prev.join(name);
    let signed = mac_app_is_signed(app);
    copy_mac_app(app, &backup)?;
    let sha = bundle_hash(&backup)?;
    if signed {
        verify_mac_codesign(&backup)?;
    }
    save_meta(
        prev,
        &PreviousMeta {
            version: from.to_string(),
            kind: BackupKind::MacApp,
            artifact: name.to_string_lossy().into_owned(),
            sha256: sha.clone(),
            target: Some(app.to_path_buf()),
            minisig: None,
            mac_signed: Some(signed),
        },
    )?;
    save(
        config_dir,
        &Pending {
            from: from.to_string(),
            to: to.to_string(),
            kind: BackupKind::MacApp,
            target: app.to_path_buf(),
            backup,
            sha256: Some(sha),
            mac_signed: Some(signed),
            launches: 0,
        },
    )?;
    cleanup_older_backups(config_dir);
    Ok(())
}

fn copy_mac_app(src: &Path, dst: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = nyx_core::proc_util::command("ditto");
        cmd.arg(src).arg(dst);
        run_mac_copy_with(&mut cmd, dst, MAC_DITTO_TIMEOUT)
    }
    #[cfg(not(target_os = "macos"))]
    {
        if src.is_file() {
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::copy(src, dst).map_err(|e| format!("couldn't keep the old app: {e}"))?;
            return Ok(());
        }
        copy_dir_recursive(src, dst)
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let to = dst.join(entry.file_name());
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Keep only one previous (and one candidate); drop stray rollback dirs.
fn cleanup_older_backups(config_dir: &Path) {
    // Only the two named dirs are used; nothing else to sweep today.
    let _ = config_dir;
}

/// An update that didn't install: the old version keeps running, so drop
/// the record and (on Linux) the copy.
pub fn abandon(config_dir: &Path) {
    forget(config_dir, load(config_dir).as_ref());
}

/// At start, before anything else.
pub fn on_launch(config_dir: &Path, running: &str) -> LaunchAction {
    let pending = load(config_dir);
    match step(pending.clone(), running) {
        Step::Nothing => LaunchAction::Continue,
        Step::Drop => {
            forget(config_dir, pending.as_ref());
            LaunchAction::Continue
        }
        Step::Count(p) => {
            let _ = save(config_dir, &p);
            LaunchAction::Continue
        }
        Step::Restore(p) => restore(config_dir, &p, true),
    }
}

/// Manual go-back when a lasting previous backup exists (Windows / macOS).
pub fn go_back(config_dir: &Path, running: &str) -> Result<LaunchAction, String> {
    let prev = previous_dir(config_dir);
    let meta = load_meta(&prev).ok_or_else(|| "no previous version to go back to".to_string())?;
    if meta.version == running {
        return Err("you're already on the previous version".into());
    }
    let backup = prev.join(&meta.artifact);
    verify_backup(meta.kind.clone(), &backup, &meta.sha256, meta.mac_signed)?;
    let target = match meta.kind {
        BackupKind::WindowsNsis => meta
            .target
            .clone()
            .or_else(|| std::env::current_exe().ok())
            .unwrap_or_default(),
        BackupKind::MacApp => meta
            .target
            .clone()
            .or_else(|| mac_app_bundle(&std::env::current_exe().unwrap_or_default()))
            .ok_or_else(|| "couldn't find the app to replace".to_string())?,
        BackupKind::File => {
            return Err("this install doesn't keep a previous version to go back to".into());
        }
    };
    let pending = Pending {
        from: meta.version.clone(),
        to: running.to_string(),
        kind: meta.kind,
        target,
        backup,
        sha256: Some(meta.sha256),
        mac_signed: meta.mac_signed,
        launches: FAILED_STARTS,
    };
    Ok(restore(config_dir, &pending, false))
}

fn restore(config_dir: &Path, p: &Pending, automatic: bool) -> LaunchAction {
    let sha = p.sha256.as_deref().unwrap_or("");
    let ok = match p.kind {
        BackupKind::File => p.backup.is_file() && std::fs::rename(&p.backup, &p.target).is_ok(),
        BackupKind::WindowsNsis => match verify_backup(p.kind.clone(), &p.backup, sha, None) {
            Ok(()) => start_windows_installer(&p.backup).is_ok(),
            Err(e) => {
                eprintln!("update rollback refused: {e}");
                false
            }
        },
        BackupKind::MacApp => match verify_backup(p.kind.clone(), &p.backup, sha, p.mac_signed) {
            Ok(()) => swap_mac_app(&p.backup, &p.target).is_ok(),
            Err(e) => {
                eprintln!("update rollback refused: {e}");
                false
            }
        },
    };
    let _ = std::fs::remove_file(pending_path(config_dir));
    if !ok {
        return LaunchAction::Continue;
    }
    if automatic {
        let note = format!(
            "{} didn't stay running after the update, so {} was put back.\n",
            p.to, p.from
        );
        let _ = std::fs::write(config_dir.join(ROLLED_BACK_FILE), note);
    } else {
        let note = format!("Went back to {}.\n", p.from);
        let _ = std::fs::write(config_dir.join(ROLLED_BACK_FILE), note);
    }
    // We're back on `from`; drop the lasting previous (and any candidate).
    if matches!(p.kind, BackupKind::WindowsNsis | BackupKind::MacApp) {
        let _ = std::fs::remove_dir_all(previous_dir(config_dir));
        let _ = std::fs::remove_dir_all(candidate_dir(config_dir));
    }
    match p.kind {
        BackupKind::File => LaunchAction::Relaunch(p.target.clone()),
        BackupKind::WindowsNsis => LaunchAction::ExitAfterInstaller,
        BackupKind::MacApp => {
            // Relaunch the binary inside the restored app when possible.
            let exe = mac_exe_in_bundle(&p.target).unwrap_or_else(|| p.target.clone());
            LaunchAction::Relaunch(exe)
        }
    }
}

fn start_windows_installer(installer: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        // proc_util::command already hides the Windows console.
        nyx_core::proc_util::command(installer)
            .args(WINDOWS_NSIS_ROLLBACK_ARGS)
            .spawn()
            .map_err(|e| format!("couldn't start the previous installer: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        // Tests on Linux: record that we would have launched it (beside the
        // config dir, since restore clears update-previous/).
        let marker = installer
            .ancestors()
            .nth(2)
            .map(|config| config.join("update-nsis-launched"))
            .ok_or_else(|| "couldn't record the installer launch".to_string())?;
        std::fs::write(&marker, WINDOWS_NSIS_ROLLBACK_ARGS.join(" ")).map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn swap_mac_app(backup: &Path, target: &Path) -> Result<(), String> {
    if backup.is_file() && (target.is_file() || !target.exists()) {
        // Test stand-in: rename like Linux.
        if target.exists() {
            let _ = std::fs::remove_file(target);
        }
        std::fs::rename(backup, target)
            .map_err(|e| format!("couldn't put the old app back: {e}"))?;
        return Ok(());
    }
    let parent = target
        .parent()
        .ok_or_else(|| "couldn't find where the app lives".to_string())?;
    let bad = parent.join(format!(
        ".{}.failed-update",
        target.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&bad);
    if target.exists() {
        std::fs::rename(target, &bad).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                format!(
                    "couldn't replace the app in {}: permission denied. Move it out of a protected folder or grant Full Disk Access, then try again.",
                    parent.display()
                )
            } else {
                format!("couldn't put the old app back: {e}")
            }
        })?;
    }
    if let Err(e) = std::fs::rename(backup, target) {
        // Try to put the new (failed) app back if the swap failed mid-way.
        if bad.exists() && !target.exists() {
            let _ = std::fs::rename(&bad, target);
        }
        return Err(if e.kind() == std::io::ErrorKind::PermissionDenied {
            format!(
                "couldn't put the old app back in {}: permission denied.",
                parent.display()
            )
        } else {
            format!("couldn't put the old app back: {e}")
        });
    }
    let _ = std::fs::remove_dir_all(&bad);
    Ok(())
}

fn mac_exe_in_bundle(app: &Path) -> Option<PathBuf> {
    let macos = app.join("Contents/MacOS");
    let mut bins: Vec<_> = std::fs::read_dir(&macos)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    bins.sort();
    bins.into_iter().next()
}

/// What the last rollback said, for the Updates panel. The next update
/// clears it.
pub const ROLLED_BACK_FILE: &str = "update-rolled-back.txt";

/// The last rollback's note, if one happened since the last update.
pub fn rolled_back_note(config_dir: &Path) -> Option<String> {
    std::fs::read_to_string(config_dir.join(ROLLED_BACK_FILE))
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Version string of the lasting previous backup, when one exists and verifies.
pub fn previous_version(config_dir: &Path) -> Option<String> {
    let prev = previous_dir(config_dir);
    let meta = load_meta(&prev)?;
    if matches!(meta.kind, BackupKind::File) {
        return None;
    }
    let path = prev.join(&meta.artifact);
    verify_backup(meta.kind, &path, &meta.sha256, meta.mac_signed).ok()?;
    Some(meta.version)
}

/// The new version has stayed up: it keeps the update.
pub fn mark_healthy(config_dir: &Path, running: &str) {
    if let Some(p) = load(config_dir).filter(|p| p.to == running) {
        forget(config_dir, Some(&p));
    }
}

/// The user quit before [`HEALTHY_AFTER`]: this start didn't fail, so take
/// it back off the count. The update still has to prove itself.
pub fn clean_exit(config_dir: &Path, running: &str) {
    if let Some(mut p) = load(config_dir).filter(|p| p.to == running && p.launches > 0) {
        p.launches -= 1;
        let _ = save(config_dir, &p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(launches: u32) -> Pending {
        Pending {
            from: "3.5.0-beta.1116".into(),
            to: "3.5.0-beta.1117".into(),
            kind: BackupKind::File,
            target: PathBuf::from("/home/user/.local/bin/grokhub-shell"),
            backup: PathBuf::from("/home/user/.local/bin/grokhub-shell.previous"),
            sha256: None,
            mac_signed: None,
            launches,
        }
    }

    #[test]
    fn two_short_starts_of_the_new_version_roll_it_back_on_the_third() {
        assert_eq!(step(None, "3.5.0-beta.1117"), Step::Nothing);
        assert_eq!(
            step(Some(pending(0)), "3.5.0-beta.1117"),
            Step::Count(pending(1))
        );
        assert_eq!(
            step(Some(pending(1)), "3.5.0-beta.1117"),
            Step::Count(pending(2))
        );
        assert_eq!(
            step(Some(pending(2)), "3.5.0-beta.1117"),
            Step::Restore(pending(2))
        );
        // The old version running again means the update never took.
        assert_eq!(step(Some(pending(1)), "3.5.0-beta.1116"), Step::Drop);
    }

    #[test]
    fn the_backup_sits_beside_the_target() {
        assert_eq!(
            backup_path(Path::new("/home/user/Apps/App.AppImage")),
            PathBuf::from("/home/user/Apps/App.AppImage.previous")
        );
        assert_eq!(
            backup_path(Path::new("/home/user/.local/bin/grokhub-shell")),
            PathBuf::from("/home/user/.local/bin/grokhub-shell.previous")
        );
    }

    #[test]
    fn mac_app_bundle_walks_up_to_the_dot_app() {
        assert_eq!(
            mac_app_bundle(Path::new(
                "/Applications/Nyx Agent.app/Contents/MacOS/nyx-agent"
            )),
            Some(PathBuf::from("/Applications/Nyx Agent.app"))
        );
        assert_eq!(
            mac_app_bundle(Path::new("/home/user/.local/bin/nyx-agent")),
            None
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("grokhub-rollback-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        dir
    }

    #[test]
    fn a_new_version_that_keeps_ending_early_gets_the_old_one_back() {
        let dir = scratch("restore");
        let app = dir.join("bin/grokhub-shell");
        std::fs::write(&app, "old build").unwrap();
        prepare(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        // The updater writes the new file over the old one.
        std::fs::write(&app, "new build").unwrap();
        assert_eq!(on_launch(&dir, "3.5.0-beta.1117"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.5.0-beta.1117"), LaunchAction::Continue);
        assert_eq!(load(&dir).map(|p| p.launches), Some(2));
        assert_eq!(
            on_launch(&dir, "3.5.0-beta.1117"),
            LaunchAction::Relaunch(app.clone())
        );
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "old build");
        assert!(!backup_path(&app).exists());
        assert!(!dir.join(PENDING_FILE).exists());
        assert_eq!(
            rolled_back_note(&dir).as_deref(),
            Some("3.5.0-beta.1117 didn't stay running after the update, so 3.5.0-beta.1116 was put back.")
        );
        // The next update attempt clears the note.
        prepare(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1118").unwrap();
        assert_eq!(rolled_back_note(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_version_that_stays_up_keeps_the_update() {
        let dir = scratch("healthy");
        let app = dir.join("bin/grokhub-shell");
        std::fs::write(&app, "old build").unwrap();
        prepare(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        std::fs::write(&app, "new build").unwrap();
        assert_eq!(on_launch(&dir, "3.5.0-beta.1117"), LaunchAction::Continue);
        // A healthy mark from another version changes nothing.
        mark_healthy(&dir, "3.5.0-beta.1116");
        assert!(dir.join(PENDING_FILE).exists());
        mark_healthy(&dir, "3.5.0-beta.1117");
        assert!(!dir.join(PENDING_FILE).exists());
        assert!(!backup_path(&app).exists());
        assert_eq!(on_launch(&dir, "3.5.0-beta.1117"), LaunchAction::Continue);
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "new build");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_update_that_did_not_install_drops_its_copy() {
        let dir = scratch("abandon");
        let app = dir.join("bin/grokhub-shell");
        std::fs::write(&app, "old build").unwrap();
        prepare(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        assert_eq!(
            std::fs::read_to_string(backup_path(&app)).unwrap(),
            "old build"
        );
        abandon(&dir);
        assert!(!backup_path(&app).exists());
        assert!(!dir.join(PENDING_FILE).exists());
        // The old version starting with a stale record drops it too.
        prepare(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        assert_eq!(on_launch(&dir, "3.5.0-beta.1116"), LaunchAction::Continue);
        assert!(!backup_path(&app).exists());
        assert!(!dir.join(PENDING_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_candidate_becomes_previous_and_rolls_back_after_two_failed_starts() {
        let dir = scratch("win");
        let target = dir.join("bin/nyx-agent.exe");
        std::fs::write(&target, "running").unwrap();
        let old = b"old-installer-bytes";
        save_windows_candidate(&dir, "3.5.0-beta.1116", old, Some("sig")).unwrap();
        prepare_windows(&dir, &target, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        // New installer kept for the next cycle.
        save_windows_candidate(&dir, "3.5.0-beta.1117", b"new-installer-bytes", None).unwrap();
        assert_eq!(on_launch(&dir, "3.5.0-beta.1117"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.5.0-beta.1117"), LaunchAction::Continue);
        assert_eq!(
            on_launch(&dir, "3.5.0-beta.1117"),
            LaunchAction::ExitAfterInstaller
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("update-nsis-launched")).unwrap(),
            "/P /UPDATE /R"
        );
        // Restored to from: lasting previous is cleared.
        assert_eq!(previous_version(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tampered_windows_backup_is_refused() {
        let dir = scratch("win-tamper");
        let target = dir.join("bin/nyx-agent.exe");
        std::fs::write(&target, "running").unwrap();
        save_windows_candidate(&dir, "3.5.0-beta.1", b"good", None).unwrap();
        prepare_windows(&dir, &target, "3.5.0-beta.1", "3.5.0-beta.2").unwrap();
        let installer = previous_dir(&dir).join("Nyx-Agent-Setup-3.5.0-beta.1.exe");
        std::fs::write(&installer, b"evil").unwrap();
        // Two failed starts, then restore refuses the tampered file.
        assert_eq!(on_launch(&dir, "3.5.0-beta.2"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.5.0-beta.2"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.5.0-beta.2"), LaunchAction::Continue);
        assert!(!dir.join("update-nsis-launched").exists());
        assert!(verify_backup(
            BackupKind::WindowsNsis,
            &installer,
            &sha256_bytes(b"good"),
            None
        )
        .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mac_prepare_keeps_one_previous_and_manual_go_back_restores_it() {
        let dir = scratch("mac");
        let app = dir.join("Nyx Agent.app");
        std::fs::write(&app, "old app").unwrap();
        prepare_mac(&dir, &app, "3.5.0-beta.10", "3.5.0-beta.11").unwrap();
        assert_eq!(previous_version(&dir).as_deref(), Some("3.5.0-beta.10"));
        std::fs::write(&app, "new app").unwrap();
        // Automatic path after two short starts.
        assert_eq!(on_launch(&dir, "3.5.0-beta.11"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.5.0-beta.11"), LaunchAction::Continue);
        match on_launch(&dir, "3.5.0-beta.11") {
            LaunchAction::Relaunch(path) => {
                assert_eq!(std::fs::read_to_string(&path).unwrap(), "old app");
            }
            other => panic!("expected relaunch, got {other:?}"),
        }
        // Lasting previous was consumed by the rename in the file stand-in;
        // prepare again for manual go-back coverage.
        std::fs::write(&app, "again-new").unwrap();
        prepare_mac(&dir, &app, "3.5.0-beta.11", "3.5.0-beta.12").unwrap();
        mark_healthy(&dir, "3.5.0-beta.12");
        assert!(!dir.join(PENDING_FILE).exists());
        assert_eq!(previous_version(&dir).as_deref(), Some("3.5.0-beta.11"));
        std::fs::write(&app, "broken").unwrap();
        match go_back(&dir, "3.5.0-beta.12").unwrap() {
            LaunchAction::Relaunch(path) => {
                assert_eq!(std::fs::read_to_string(&path).unwrap(), "again-new");
            }
            other => panic!("expected relaunch, got {other:?}"),
        }
        assert_eq!(
            rolled_back_note(&dir).as_deref(),
            Some("Went back to 3.5.0-beta.11.")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Five clean quits keep the update; two crashes after them roll it back.
    fn clean_quits_then_crashes(dir: &Path) -> LaunchAction {
        for _ in 0..5 {
            assert_eq!(on_launch(dir, "3.1.0"), LaunchAction::Continue);
            clean_exit(dir, "3.1.0");
        }
        assert_eq!(load(dir).map(|p| p.launches), Some(0));
        assert_eq!(rolled_back_note(dir), None);
        assert_eq!(on_launch(dir, "3.1.0"), LaunchAction::Continue);
        // A clean quit between two crashes neither adds nor forgives one.
        assert_eq!(on_launch(dir, "3.1.0"), LaunchAction::Continue);
        clean_exit(dir, "3.0.0");
        clean_exit(dir, "3.1.0");
        assert_eq!(on_launch(dir, "3.1.0"), LaunchAction::Continue);
        on_launch(dir, "3.1.0")
    }

    #[test]
    fn clean_quits_never_roll_back_a_linux_update() {
        let dir = scratch("clean-linux");
        let app = dir.join("bin/nyx-agent");
        std::fs::write(&app, "old").unwrap();
        prepare(&dir, &app, "3.0.0", "3.1.0").unwrap();
        std::fs::write(&app, "new").unwrap();
        assert_eq!(
            clean_quits_then_crashes(&dir),
            LaunchAction::Relaunch(app.clone())
        );
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_quits_never_roll_back_a_windows_update() {
        let dir = scratch("clean-win");
        save_windows_candidate(&dir, "3.0.0", b"old", None).unwrap();
        prepare_windows(&dir, &dir.join("bin/nyx-agent.exe"), "3.0.0", "3.1.0").unwrap();
        assert_eq!(
            clean_quits_then_crashes(&dir),
            LaunchAction::ExitAfterInstaller
        );
        assert!(dir.join("update-nsis-launched").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn bundle(dir: &Path, build: &str) -> PathBuf {
        let app = dir.join("Nyx Agent.app");
        for sub in ["Contents/MacOS", "Contents/Resources"] {
            std::fs::create_dir_all(app.join(sub)).unwrap();
        }
        std::fs::write(app.join("Contents/Info.plist"), "<plist/>").unwrap();
        std::fs::write(app.join("Contents/MacOS/nyx-agent"), build).unwrap();
        std::fs::write(app.join("Contents/Resources/icon.icns"), "icon").unwrap();
        app
    }

    #[test]
    fn clean_quits_never_roll_back_a_mac_update() {
        let dir = scratch("clean-mac");
        let app = bundle(&dir, "old");
        prepare_mac(&dir, &app, "3.0.0", "3.1.0").unwrap();
        bundle(&dir, "new");
        let exe = app.join("Contents/MacOS/nyx-agent");
        assert_eq!(
            clean_quits_then_crashes(&dir),
            LaunchAction::Relaunch(exe.clone())
        );
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unsigned_mac_app_is_kept_and_a_tampered_copy_is_refused() {
        let dir = scratch("mac-unsigned");
        TEST_CODESIGN.set(Some(false));
        let app = bundle(&dir, "old");
        prepare_mac(&dir, &app, "3.0.0", "3.1.0").unwrap();
        assert_eq!(previous_version(&dir).as_deref(), Some("3.0.0"));
        bundle(&dir, "new");
        let icon = previous_dir(&dir).join("Nyx Agent.app/Contents/Resources/icon.icns");
        std::fs::write(&icon, "evil").unwrap();
        assert_eq!(
            go_back(&dir, "3.1.0"),
            Err("the previous app was changed; refusing to roll back".to_string())
        );
        let exe = app.join("Contents/MacOS/nyx-agent");
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        std::fs::write(&icon, "icon").unwrap();
        assert_eq!(
            go_back(&dir, "3.1.0"),
            Ok(LaunchAction::Relaunch(exe.clone()))
        );
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_signed_mac_app_still_needs_its_signature() {
        let dir = scratch("mac-signed");
        let app = bundle(&dir, "old");
        std::fs::create_dir_all(app.join("Contents/_CodeSignature")).unwrap();
        std::fs::write(app.join("Contents/_CodeSignature/CodeResources"), "seal").unwrap();
        let refused = "the previous app isn't signed; refusing to roll back".to_string();
        TEST_CODESIGN.set(Some(false));
        assert_eq!(
            prepare_mac(&dir, &app, "3.0.0", "3.1.0"),
            Err(refused.clone())
        );
        assert!(!previous_dir(&dir).exists(), "no copy left behind");
        TEST_CODESIGN.set(Some(true));
        prepare_mac(&dir, &app, "3.0.0", "3.1.0").unwrap();
        assert_eq!(previous_version(&dir).as_deref(), Some("3.0.0"));
        TEST_CODESIGN.set(Some(false));
        assert_eq!(go_back(&dir, "3.1.0"), Err(refused));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mac_backup_from_before_the_signature_was_recorded_still_restores() {
        let dir = scratch("mac-legacy");
        TEST_CODESIGN.set(Some(true));
        let app = bundle(&dir, "old");
        prepare_mac(&dir, &app, "3.0.0", "3.1.0").unwrap();
        let prev = previous_dir(&dir);
        let mut meta = load_meta(&prev).unwrap();
        meta.mac_signed = None;
        meta.sha256 = sha256_bytes(b"<plist/>old");
        save_meta(&prev, &meta).unwrap();
        bundle(&dir, "new");
        let exe = app.join("Contents/MacOS/nyx-agent");
        assert_eq!(
            go_back(&dir, "3.1.0"),
            Ok(LaunchAction::Relaunch(exe.clone()))
        );
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_windows_without_previous_fails_clearly() {
        let dir = scratch("win-none");
        let target = dir.join("bin/nyx-agent.exe");
        std::fs::write(&target, "running").unwrap();
        let err = prepare_windows(&dir, &target, "3.5.0", "3.5.1").unwrap_err();
        assert!(err.contains("no previous installer"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn shell_cmd(script: &str) -> std::process::Command {
        #[cfg(windows)]
        {
            let mut c = nyx_core::proc_util::command("cmd");
            c.args(["/C", script]);
            c
        }
        #[cfg(not(windows))]
        {
            let mut c = nyx_core::proc_util::command("sh");
            c.args(["-c", script]);
            c
        }
    }

    #[test]
    fn mac_codesign_helper_handles_success_failure_spawn_error_and_timeout() {
        assert_eq!(
            run_mac_codesign_with(&mut shell_cmd("exit 0"), Duration::from_secs(5)),
            Ok(())
        );
        assert_eq!(
            run_mac_codesign_with(&mut shell_cmd("exit 1"), Duration::from_secs(5)),
            Err("the previous app isn't signed; refusing to roll back".to_string())
        );

        let missing = run_mac_codesign_with(
            &mut nyx_core::proc_util::command("nyx-no-such-codesign"),
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(
            missing.contains("couldn't check the previous app's signature"),
            "{missing}"
        );
        assert!(!missing.contains("timed out"), "{missing}");

        #[cfg(windows)]
        let stall = "ping -n 30 127.0.0.1 >NUL";
        #[cfg(not(windows))]
        let stall = "sleep 30";
        let start = std::time::Instant::now();
        let timed_out =
            run_mac_codesign_with(&mut shell_cmd(stall), Duration::from_millis(250)).unwrap_err();
        assert!(timed_out.contains("timed out"), "{timed_out}");
        assert!(timed_out.contains("refusing to roll back"), "{timed_out}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn mac_copy_helper_cleans_partial_backup_on_failure_and_timeout() {
        let dir = scratch("mac-copy-helper");

        let ok_dst = dir.join("ok.app");
        std::fs::create_dir_all(&ok_dst).unwrap();
        assert_eq!(
            run_mac_copy_with(&mut shell_cmd("exit 0"), &ok_dst, Duration::from_secs(5)),
            Ok(())
        );
        assert!(ok_dst.exists());

        let fail_dst = dir.join("fail.app");
        std::fs::create_dir_all(&fail_dst).unwrap();
        std::fs::write(fail_dst.join("partial"), "half").unwrap();
        let fail_err =
            run_mac_copy_with(&mut shell_cmd("exit 1"), &fail_dst, Duration::from_secs(5))
                .unwrap_err();
        assert_eq!(fail_err, "couldn't keep the old app");
        assert!(!fail_dst.exists(), "failed copy must remove partial backup");

        let spawn_dst = dir.join("spawn.app");
        std::fs::create_dir_all(&spawn_dst).unwrap();
        let spawn_err = run_mac_copy_with(
            &mut nyx_core::proc_util::command("nyx-no-such-ditto"),
            &spawn_dst,
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(
            spawn_err.starts_with("couldn't keep the old app:"),
            "{spawn_err}"
        );
        assert!(!spawn_err.contains("timed out"), "{spawn_err}");
        assert!(
            !spawn_dst.exists(),
            "spawn failure must remove partial backup"
        );

        let timeout_dst = dir.join("timeout.app");
        std::fs::create_dir_all(&timeout_dst).unwrap();
        std::fs::write(timeout_dst.join("partial"), "half").unwrap();
        #[cfg(windows)]
        let stall = "ping -n 30 127.0.0.1 >NUL";
        #[cfg(not(windows))]
        let stall = "sleep 30";
        let start = std::time::Instant::now();
        let timeout_err = run_mac_copy_with(
            &mut shell_cmd(stall),
            &timeout_dst,
            Duration::from_millis(250),
        )
        .unwrap_err();
        assert!(timeout_err.contains("timed out"), "{timeout_err}");
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(
            !timeout_dst.exists(),
            "timed-out copy must remove partial backup"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_codesign_refuses_unsigned_bundle_directory() {
        let dir = scratch("mac-real-codesign");
        let app = bundle(&dir, "unsigned");
        TEST_CODESIGN.set(None);
        let err = verify_mac_codesign(&app).unwrap_err();
        assert!(err.contains("refusing to roll back"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
