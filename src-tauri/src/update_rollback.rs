//! Rolls a self-update back when the new version can't stay up.
//!
//! Before the updater replaces the running install, [`prepare_file`],
//! [`prepare_nsis`], or [`prepare_mac_app`] keeps a signed copy of the old
//! version and writes `update-pending.json`. Each start of the new version
//! counts a launch ([`on_launch`]) until it has run for [`HEALTHY_AFTER`]
//! ([`mark_healthy`]). When two starts in a row never got that far, the next
//! start puts the old version back.
//!
//! - **Linux** AppImage / prebuilt user install: copy beside the binary and
//!   rename it back (unchanged).
//! - **Windows**: keep the previous signed NSIS installer under the config
//!   dir; restore runs it with `/P /UPDATE /R`.
//! - **macOS**: `ditto` the current `.app` into the config dir; restore swaps
//!   it back. A codesign check refuses an unsigned or tampered backup.
//!
//! A durable [`Previous`] record powers the Updates page "Go back to previous
//! version" action once the new build has marked itself healthy. Only one
//! previous backup is kept.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The record of an update that hasn't proved itself yet.
pub const PENDING_FILE: &str = "update-pending.json";
/// Durable previous-version backup for manual go-back.
pub const PREVIOUS_FILE: &str = "update-previous.json";
/// Folder under the config dir that holds Windows/macOS backups.
pub const BACKUPS_DIR: &str = "update-backups";
/// How long a start must stay up to count as working.
pub const HEALTHY_AFTER: Duration = Duration::from_secs(90);
/// Starts of the new version that may end early before it is rolled back.
pub const FAILED_STARTS: u32 = 2;
/// What the last rollback said, for the Updates panel.
pub const ROLLED_BACK_FILE: &str = "update-rolled-back.txt";

/// How the backup is stored and restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum BackupKind {
    /// Copy/rename restore (AppImage or prebuilt Linux binary).
    #[default]
    File,
    /// Windows NSIS installer: run with `/P /UPDATE /R`.
    Nsis,
    /// macOS `.app` bundle: swap back with `ditto`.
    MacApp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    /// The version that was running when the update was installed.
    pub from: String,
    /// The version the update installs.
    pub to: String,
    /// Where the old version lives when restored (binary, `.app`, or unused for NSIS).
    pub target: PathBuf,
    /// The copy of the old version (file, installer, or `.app`).
    pub backup: PathBuf,
    /// Starts of `to` that haven't reached [`HEALTHY_AFTER`] yet.
    pub launches: u32,
    /// How to restore. Missing in older pending files means [`BackupKind::File`].
    #[serde(default)]
    pub kind: BackupKind,
    /// SHA-256 of the backup artifact. Required for NSIS and macOS restores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// A previous signed version the user can go back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Previous {
    pub version: String,
    pub path: PathBuf,
    pub kind: BackupKind,
    pub sha256: String,
}

/// What a start does with the pending record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// No update is waiting to prove itself.
    Nothing,
    /// The record no longer applies (the old version is running, or it names
    /// another version): drop it and its copy when the copy isn't the durable
    /// previous backup.
    Drop,
    /// The new version started again: save the higher count.
    Count(Pending),
    /// The new version failed too often: put the old version back.
    Restore(Pending),
}

/// What [`on_launch`] wants the caller to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchAction {
    /// Keep starting this binary.
    Continue,
    /// Spawn `path` (restored AppImage / macOS binary) and exit.
    Relaunch(PathBuf),
    /// The Windows installer was started; just exit.
    ExitAfterRestore,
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

fn previous_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PREVIOUS_FILE)
}

/// Config-dir folder for Windows/macOS rollback artifacts.
pub fn backups_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(BACKUPS_DIR)
}

fn load(config_dir: &Path) -> Option<Pending> {
    let text = std::fs::read_to_string(pending_path(config_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

fn save(config_dir: &Path, p: &Pending) -> Result<(), String> {
    let text = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&pending_path(config_dir), &text)
}

fn save_previous(config_dir: &Path, prev: &Previous) -> Result<(), String> {
    std::fs::create_dir_all(backups_dir(config_dir)).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(prev).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&previous_path(config_dir), &text)
}

/// The durable previous-version backup, when one exists and still verifies.
pub fn previous(config_dir: &Path) -> Option<Previous> {
    let text = std::fs::read_to_string(previous_path(config_dir)).ok()?;
    let prev: Previous = serde_json::from_str(&text).ok()?;
    verify_backup(prev.kind, &prev.path, Some(&prev.sha256))
        .ok()
        .map(|_| prev)
}

/// Version string for the Updates page, when a previous backup is ready.
pub fn previous_version(config_dir: &Path) -> Option<String> {
    previous(config_dir).map(|p| p.version)
}

fn forget_pending(config_dir: &Path) {
    let _ = std::fs::remove_file(pending_path(config_dir));
}

fn remove_path(path: &Path) {
    if path.is_dir() {
        let _ = std::fs::remove_dir_all(path);
    } else {
        let _ = std::fs::remove_file(path);
    }
}

/// Drop a pending record. Keeps the durable [`Previous`] backup when it
/// points at the same path (so a healthy mark still leaves a go-back copy).
fn forget(config_dir: &Path, p: Option<&Pending>, keep_previous_backup: bool) {
    if let Some(p) = p {
        let kept = keep_previous_backup
            && previous(config_dir)
                .map(|prev| prev.path == p.backup)
                .unwrap_or(false);
        if !kept {
            remove_path(&p.backup);
        }
    }
    forget_pending(config_dir);
}

/// SHA-256 hex of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// SHA-256 hex of a file's contents.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("couldn't read backup: {e}"))?;
    Ok(sha256_hex(&bytes))
}

/// Refuse a missing, unsigned, or tampered backup.
pub fn verify_backup(kind: BackupKind, path: &Path, sha256: Option<&str>) -> Result<(), String> {
    match kind {
        BackupKind::File => {
            if !path.is_file() {
                return Err("the previous version is missing".into());
            }
            if let Some(want) = sha256 {
                let got = sha256_file(path)?;
                if got != want {
                    return Err("the previous version was changed and can't be used".into());
                }
            }
            Ok(())
        }
        BackupKind::Nsis => {
            if !path.is_file() {
                return Err("the previous installer is missing".into());
            }
            let want = sha256.ok_or("the previous installer has no signature check")?;
            let got = sha256_file(path)?;
            if got != want {
                return Err("the previous installer was changed and can't be used".into());
            }
            Ok(())
        }
        BackupKind::MacApp => {
            if !path.is_dir() {
                return Err("the previous app backup is missing".into());
            }
            let want = sha256.ok_or("the previous app backup has no signature check")?;
            let got = mac_app_fingerprint(path)?;
            if got != want {
                return Err("the previous app backup was changed and can't be used".into());
            }
            verify_macos_codesign(path)?;
            Ok(())
        }
    }
}

/// Stable fingerprint of a `.app` (main binary hash + Info.plist hash).
pub fn mac_app_fingerprint(app: &Path) -> Result<String, String> {
    let macos = app.join("Contents/MacOS");
    let plist = app.join("Contents/Info.plist");
    if !macos.is_dir() {
        return Err("the previous app backup has no MacOS folder".into());
    }
    let mut entries: Vec<_> = std::fs::read_dir(&macos)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    if entries.is_empty() {
        return Err("the previous app backup has no executable".into());
    }
    let mut hasher = Sha256::new();
    for path in &entries {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        hasher.update(path.file_name().and_then(|n| n.to_str()).unwrap_or(""));
        hasher.update(sha256_hex(&bytes).as_bytes());
    }
    if plist.is_file() {
        let bytes = std::fs::read(&plist).map_err(|e| e.to_string())?;
        hasher.update(b"Info.plist");
        hasher.update(sha256_hex(&bytes).as_bytes());
    }
    Ok(hex::encode(hasher.finalize()))
}

fn verify_macos_codesign(app: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(app)
            .status()
            .map_err(|e| format!("couldn't check the app signature: {e}"))?;
        if !status.success() {
            return Err("the previous app backup isn't signed".into());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Ok(())
    }
}

/// The copy's path, beside the AppImage so restoring it is a rename.
pub fn backup_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".previous");
    target.with_file_name(name)
}

/// Path for a saved NSIS installer under the config dir.
pub fn nsis_backup_path(config_dir: &Path, version: &str) -> PathBuf {
    backups_dir(config_dir).join(format!("Nyx-Agent-Setup-{version}.exe"))
}

/// Path for a saved macOS `.app` under the config dir.
pub fn mac_backup_path(config_dir: &Path) -> PathBuf {
    backups_dir(config_dir).join("Nyx Agent.previous.app")
}

/// The `.app` bundle that contains `exe`, when the path looks like one.
pub fn macos_app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    if macos.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    (app.extension()?.to_str()? == "app").then(|| app.to_path_buf())
}

/// Main executable inside a `.app` (first file under Contents/MacOS).
pub fn macos_app_executable(app: &Path) -> Option<PathBuf> {
    let macos = app.join("Contents/MacOS");
    let mut entries: Vec<_> = std::fs::read_dir(macos)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    entries.into_iter().next()
}

static BACKUP_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn clear_rolled_back_note(config_dir: &Path) {
    let _ = std::fs::remove_file(config_dir.join(ROLLED_BACK_FILE));
}

/// Replace any older durable previous backup with `prev`.
fn replace_previous(config_dir: &Path, prev: Previous) -> Result<(), String> {
    if let Some(old) = previous(config_dir) {
        if old.path != prev.path {
            remove_path(&old.path);
        }
    } else if previous_path(config_dir).exists() {
        let _ = std::fs::remove_file(previous_path(config_dir));
    }
    if let Ok(entries) = std::fs::read_dir(backups_dir(config_dir)) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // Keep the saved-installer sidecar for the next Windows prepare.
            if name == "saved-installer.json" {
                continue;
            }
            if path != prev.path {
                remove_path(&path);
            }
        }
    }
    save_previous(config_dir, &prev)
}

/// Before an update replaces a file target: copy it and record the update.
pub fn prepare_file(config_dir: &Path, target: &Path, from: &str, to: &str) -> Result<(), String> {
    let backup = backup_path(target);
    clear_rolled_back_note(config_dir);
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
    let sha = sha256_file(&backup)?;
    let pending = Pending {
        from: from.to_string(),
        to: to.to_string(),
        target: target.to_path_buf(),
        backup: backup.clone(),
        launches: 0,
        kind: BackupKind::File,
        sha256: Some(sha.clone()),
    };
    save(config_dir, &pending)
}

/// Record a pending Windows rollback that runs `installer` (already verified).
pub fn prepare_nsis(
    config_dir: &Path,
    installer: &Path,
    from: &str,
    to: &str,
    sha256: &str,
) -> Result<(), String> {
    verify_backup(BackupKind::Nsis, installer, Some(sha256))?;
    clear_rolled_back_note(config_dir);
    let dest = nsis_backup_path(config_dir, from);
    std::fs::create_dir_all(backups_dir(config_dir)).map_err(|e| e.to_string())?;
    if installer != dest {
        let tmp = dest.with_extension("exe.tmp");
        std::fs::copy(installer, &tmp)
            .map_err(|e| format!("couldn't keep the old installer: {e}"))?;
        std::fs::rename(&tmp, &dest).map_err(|e| format!("couldn't keep the old installer: {e}"))?;
        let got = sha256_file(&dest)?;
        if got != sha256 {
            remove_path(&dest);
            return Err("the previous installer was changed and can't be used".into());
        }
    }
    let pending = Pending {
        from: from.to_string(),
        to: to.to_string(),
        target: dest.clone(),
        backup: dest.clone(),
        launches: 0,
        kind: BackupKind::Nsis,
        sha256: Some(sha256.to_string()),
    };
    save(config_dir, &pending)
}

/// Save verified NSIS bytes for `version` so the next update can roll back to it.
pub fn store_nsis_bytes(config_dir: &Path, version: &str, bytes: &[u8]) -> Result<Previous, String> {
    if bytes.is_empty() {
        return Err("the installer is empty".into());
    }
    let sha = sha256_hex(bytes);
    let dest = nsis_backup_path(config_dir, version);
    std::fs::create_dir_all(backups_dir(config_dir)).map_err(|e| e.to_string())?;
    let tmp = dest.with_extension("exe.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("couldn't save the installer: {e}"))?;
    std::fs::rename(&tmp, &dest).map_err(|e| format!("couldn't save the installer: {e}"))?;
    let prev = Previous {
        version: version.to_string(),
        path: dest,
        kind: BackupKind::Nsis,
        sha256: sha,
    };
    let meta = backups_dir(config_dir).join("saved-installer.json");
    let text = serde_json::to_string_pretty(&prev).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&meta, &text)?;
    Ok(prev)
}

/// The currently running version's saved NSIS installer, when present.
pub fn saved_nsis_installer(config_dir: &Path, version: &str) -> Option<Previous> {
    let text = std::fs::read_to_string(backups_dir(config_dir).join("saved-installer.json")).ok()?;
    let prev: Previous = serde_json::from_str(&text).ok()?;
    if prev.version != version || prev.kind != BackupKind::Nsis {
        return None;
    }
    verify_backup(BackupKind::Nsis, &prev.path, Some(&prev.sha256))
        .ok()
        .map(|_| prev)
}

/// Copy the running macOS `.app` with `ditto` and record the pending update.
pub fn prepare_mac_app(config_dir: &Path, app: &Path, from: &str, to: &str) -> Result<(), String> {
    if !app.is_dir() {
        return Err("couldn't find the running app to back up".into());
    }
    clear_rolled_back_note(config_dir);
    let dest = mac_backup_path(config_dir);
    std::fs::create_dir_all(backups_dir(config_dir)).map_err(|e| e.to_string())?;
    remove_path(&dest);
    copy_mac_app(app, &dest)?;
    verify_macos_codesign(&dest)?;
    let sha = mac_app_fingerprint(&dest)?;
    let pending = Pending {
        from: from.to_string(),
        to: to.to_string(),
        target: app.to_path_buf(),
        backup: dest.clone(),
        launches: 0,
        kind: BackupKind::MacApp,
        sha256: Some(sha.clone()),
    };
    save(config_dir, &pending)
}

fn copy_mac_app(from: &Path, to: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("ditto")
            .arg(from)
            .arg(to)
            .status()
            .map_err(|e| format!("couldn't keep the old app: {e}"))?;
        if !status.success() {
            remove_path(to);
            return Err("couldn't keep the old app".into());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        copy_dir_recursive(from, to).map_err(|e| format!("couldn't keep the old app: {e}"))
    }
}

#[cfg(not(target_os = "macos"))]
fn copy_dir_recursive(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copy_dir_recursive(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// An update that didn't install: the old version keeps running, so drop
/// the record. The durable previous from an earlier healthy update is kept
/// when it isn't this attempt's brand-new backup.
pub fn abandon(config_dir: &Path) {
    if let Some(p) = load(config_dir) {
        // Keep a durable Previous from an earlier healthy update.
        let keep = previous(config_dir)
            .map(|prev| prev.path == p.backup)
            .unwrap_or(false);
        if !keep {
            remove_path(&p.backup);
        }
    }
    forget_pending(config_dir);
}

/// At start, before anything else.
pub fn on_launch(config_dir: &Path, running: &str) -> LaunchAction {
    let pending = load(config_dir);
    match step(pending.clone(), running) {
        Step::Nothing => LaunchAction::Continue,
        Step::Drop => {
            forget(config_dir, pending.as_ref(), false);
            LaunchAction::Continue
        }
        Step::Count(p) => {
            let _ = save(config_dir, &p);
            LaunchAction::Continue
        }
        Step::Restore(p) => restore(config_dir, &p, /*manual*/ false),
    }
}

/// Manual "Go back to previous version" from the Updates page.
pub fn go_back(config_dir: &Path, running: &str) -> Result<LaunchAction, String> {
    let prev = previous(config_dir).ok_or("there's no previous version to go back to")?;
    if prev.version == running {
        return Err("you're already on the previous version".into());
    }
    verify_backup(prev.kind, &prev.path, Some(&prev.sha256))?;
    let pending = Pending {
        from: prev.version.clone(),
        to: running.to_string(),
        target: match prev.kind {
            BackupKind::File => load(config_dir)
                .filter(|p| p.kind == BackupKind::File)
                .map(|p| p.target)
                .unwrap_or_else(|| {
                    let name = prev
                        .path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("");
                    let name = name.strip_suffix(".previous").unwrap_or(name);
                    prev.path.with_file_name(name)
                }),
            BackupKind::Nsis => prev.path.clone(),
            BackupKind::MacApp => std::env::current_exe()
                .ok()
                .and_then(|exe| macos_app_bundle(&exe))
                .unwrap_or_else(|| prev.path.clone()),
        },
        backup: prev.path.clone(),
        launches: FAILED_STARTS,
        kind: prev.kind,
        sha256: Some(prev.sha256.clone()),
    };
    Ok(restore(config_dir, &pending, /*manual*/ true))
}

fn restore(config_dir: &Path, p: &Pending, manual: bool) -> LaunchAction {
    let verified = verify_backup(p.kind, &p.backup, p.sha256.as_deref()).is_ok();
    if !verified {
        forget_pending(config_dir);
        return LaunchAction::Continue;
    }
    let action = match p.kind {
        BackupKind::File => {
            let ok = p.backup.is_file() && std::fs::rename(&p.backup, &p.target).is_ok();
            if ok {
                LaunchAction::Relaunch(p.target.clone())
            } else {
                LaunchAction::Continue
            }
        }
        BackupKind::Nsis => match run_nsis_installer(&p.backup) {
            Ok(()) => LaunchAction::ExitAfterRestore,
            Err(e) => {
                write_rollback_failed(config_dir, &e);
                LaunchAction::Continue
            }
        },
        BackupKind::MacApp => match restore_mac_app(&p.backup, &p.target) {
            Ok(exe) => LaunchAction::Relaunch(exe),
            Err(e) => {
                write_rollback_failed(config_dir, &e);
                LaunchAction::Continue
            }
        },
    };
    forget_pending(config_dir);
    if matches!(
        action,
        LaunchAction::Relaunch(_) | LaunchAction::ExitAfterRestore
    ) {
        let note = if manual {
            format!("Went back to {}.\n", p.from)
        } else {
            format!(
                "{} didn't stay running after the update, so {} was put back.\n",
                p.to, p.from
            )
        };
        let _ = std::fs::write(config_dir.join(ROLLED_BACK_FILE), note);
        let _ = std::fs::remove_file(previous_path(config_dir));
        if p.kind != BackupKind::Nsis {
            remove_path(&p.backup);
        }
    }
    action
}

fn write_rollback_failed(config_dir: &Path, why: &str) {
    let note = format!("Couldn't go back to the previous version: {why}\n");
    let _ = std::fs::write(config_dir.join(ROLLED_BACK_FILE), note);
}

fn run_nsis_installer(installer: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = std::process::Command::new(installer);
        cmd.args(["/P", "/UPDATE", "/R"]);
        nyx_core::proc_util::hide_windows_console(&mut cmd);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| format!("couldn't start the previous installer: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if !installer.is_file() {
            return Err("the previous installer is missing".into());
        }
        Ok(())
    }
}

fn restore_mac_app(backup: &Path, target: &Path) -> Result<PathBuf, String> {
    if !backup.is_dir() {
        return Err("the previous app backup is missing".into());
    }
    let staging = target.with_extension("app.outgoing");
    remove_path(&staging);
    if target.exists() {
        std::fs::rename(target, &staging).map_err(|e| {
            format!("couldn't move the broken app aside (check permissions): {e}")
        })?;
    }
    if let Err(e) = copy_mac_app(backup, target) {
        let _ = std::fs::rename(&staging, target);
        return Err(e);
    }
    remove_path(&staging);
    verify_macos_codesign(target)?;
    macos_app_executable(target).ok_or_else(|| "the restored app has no executable".into())
}

/// The last rollback's note, if one happened since the last update.
pub fn rolled_back_note(config_dir: &Path) -> Option<String> {
    std::fs::read_to_string(config_dir.join(ROLLED_BACK_FILE))
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// The new version has stayed up: keep the update and the durable previous.
pub fn mark_healthy(config_dir: &Path, running: &str) {
    if let Some(p) = load(config_dir).filter(|p| p.to == running) {
        if let Some(sha) = p.sha256.clone().or_else(|| match p.kind {
            BackupKind::File | BackupKind::Nsis => sha256_file(&p.backup).ok(),
            BackupKind::MacApp => mac_app_fingerprint(&p.backup).ok(),
        }) {
            let _ = replace_previous(
                config_dir,
                Previous {
                    version: p.from.clone(),
                    path: p.backup.clone(),
                    kind: p.kind,
                    sha256: sha,
                },
            );
        }
        forget_pending(config_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(launches: u32) -> Pending {
        Pending {
            from: "3.5.0-beta.1116".into(),
            to: "3.5.0-beta.1117".into(),
            target: PathBuf::from("/home/user/.local/bin/grokhub-shell"),
            backup: PathBuf::from("/home/user/.local/bin/grokhub-shell.previous"),
            launches,
            kind: BackupKind::File,
            sha256: None,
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
    fn macos_app_bundle_walks_up_from_the_binary() {
        let exe = Path::new("/Applications/Nyx Agent.app/Contents/MacOS/nyx-agent");
        assert_eq!(
            macos_app_bundle(exe),
            Some(PathBuf::from("/Applications/Nyx Agent.app"))
        );
        assert_eq!(macos_app_bundle(Path::new("/usr/local/bin/nyx-agent")), None);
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
        prepare_file(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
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
        prepare_file(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1118").unwrap();
        assert_eq!(rolled_back_note(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_version_that_stays_up_keeps_the_update_and_a_go_back_copy() {
        let dir = scratch("healthy");
        let app = dir.join("bin/grokhub-shell");
        std::fs::write(&app, "old build").unwrap();
        prepare_file(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        std::fs::write(&app, "new build").unwrap();
        assert_eq!(on_launch(&dir, "3.5.0-beta.1117"), LaunchAction::Continue);
        mark_healthy(&dir, "3.5.0-beta.1116");
        assert!(dir.join(PENDING_FILE).exists());
        mark_healthy(&dir, "3.5.0-beta.1117");
        assert!(!dir.join(PENDING_FILE).exists());
        assert!(backup_path(&app).exists());
        assert_eq!(previous_version(&dir).as_deref(), Some("3.5.0-beta.1116"));
        assert_eq!(on_launch(&dir, "3.5.0-beta.1117"), LaunchAction::Continue);
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "new build");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_update_that_did_not_install_drops_its_copy() {
        let dir = scratch("abandon");
        let app = dir.join("bin/grokhub-shell");
        std::fs::write(&app, "old build").unwrap();
        prepare_file(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        assert_eq!(
            std::fs::read_to_string(backup_path(&app)).unwrap(),
            "old build"
        );
        abandon(&dir);
        assert!(!backup_path(&app).exists());
        assert!(!dir.join(PENDING_FILE).exists());
        prepare_file(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        assert_eq!(on_launch(&dir, "3.5.0-beta.1116"), LaunchAction::Continue);
        assert!(!backup_path(&app).exists());
        assert!(!dir.join(PENDING_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nsis_prepare_refuses_a_tampered_installer() {
        let dir = scratch("nsis-tamper");
        let installer = dir.join("old-setup.exe");
        std::fs::write(&installer, b"signed-installer").unwrap();
        let sha = sha256_file(&installer).unwrap();
        prepare_nsis(&dir, &installer, "3.18.0", "3.18.1", &sha).unwrap();
        let backup = nsis_backup_path(&dir, "3.18.0");
        std::fs::write(&backup, b"tampered").unwrap();
        assert!(verify_backup(BackupKind::Nsis, &backup, Some(&sha)).is_err());
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert!(!dir.join(PENDING_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nsis_two_failed_starts_run_the_previous_installer() {
        let dir = scratch("nsis-restore");
        let installer = dir.join("old-setup.exe");
        std::fs::write(&installer, b"signed-installer-v1").unwrap();
        let sha = sha256_file(&installer).unwrap();
        prepare_nsis(&dir, &installer, "3.18.0", "3.18.1", &sha).unwrap();
        assert_eq!(previous_version(&dir), None);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::ExitAfterRestore);
        assert!(nsis_backup_path(&dir, "3.18.0").is_file());
        assert_eq!(
            rolled_back_note(&dir).as_deref(),
            Some("3.18.1 didn't stay running after the update, so 3.18.0 was put back.")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_nsis_bytes_keeps_one_saved_installer_for_the_next_update() {
        let dir = scratch("nsis-store");
        let prev = store_nsis_bytes(&dir, "3.18.0", b"installer-bytes").unwrap();
        assert_eq!(prev.version, "3.18.0");
        assert_eq!(
            saved_nsis_installer(&dir, "3.18.0").map(|p| p.sha256),
            Some(prev.sha256.clone())
        );
        assert!(saved_nsis_installer(&dir, "3.17.0").is_none());
        std::fs::write(&prev.path, b"tampered").unwrap();
        assert!(saved_nsis_installer(&dir, "3.18.0").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mac_app_prepare_and_restore_swaps_the_bundle() {
        let dir = scratch("mac-app");
        let app = dir.join("Nyx Agent.app");
        let macos = app.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(macos.join("nyx-agent"), b"old-bin").unwrap();
        std::fs::write(app.join("Contents/Info.plist"), b"<plist/>").unwrap();
        prepare_mac_app(&dir, &app, "3.18.0", "3.18.1").unwrap();
        std::fs::write(macos.join("nyx-agent"), b"new-bin").unwrap();
        assert_eq!(previous_version(&dir), None);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        match on_launch(&dir, "3.18.1") {
            LaunchAction::Relaunch(exe) => {
                assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old-bin");
            }
            other => panic!("expected relaunch, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mac_app_restore_refuses_a_tampered_backup() {
        let dir = scratch("mac-tamper");
        let app = dir.join("Nyx Agent.app");
        let macos = app.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(macos.join("nyx-agent"), b"old-bin").unwrap();
        std::fs::write(app.join("Contents/Info.plist"), b"<plist/>").unwrap();
        prepare_mac_app(&dir, &app, "3.18.0", "3.18.1").unwrap();
        let backup = mac_backup_path(&dir);
        std::fs::write(backup.join("Contents/MacOS/nyx-agent"), b"evil").unwrap();
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert_eq!(on_launch(&dir, "3.18.1"), LaunchAction::Continue);
        assert!(!dir.join(PENDING_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_go_back_uses_the_previous_backup() {
        let dir = scratch("go-back");
        let app = dir.join("bin/grokhub-shell");
        std::fs::write(&app, "old build").unwrap();
        prepare_file(&dir, &app, "3.5.0-beta.1116", "3.5.0-beta.1117").unwrap();
        std::fs::write(&app, "new build").unwrap();
        mark_healthy(&dir, "3.5.0-beta.1117");
        assert_eq!(previous_version(&dir).as_deref(), Some("3.5.0-beta.1116"));
        match go_back(&dir, "3.5.0-beta.1117").unwrap() {
            LaunchAction::Relaunch(path) => {
                assert_eq!(path, app);
                assert_eq!(std::fs::read_to_string(&app).unwrap(), "old build");
            }
            other => panic!("expected relaunch, got {other:?}"),
        }
        assert_eq!(
            rolled_back_note(&dir).as_deref(),
            Some("Went back to 3.5.0-beta.1116.")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_previous_keeps_only_one_backup() {
        let dir = scratch("one-prev");
        let a = dir.join("bin/a");
        let b = dir.join("bin/b");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        prepare_file(&dir, &a, "1.0.0", "1.0.1").unwrap();
        mark_healthy(&dir, "1.0.1");
        assert!(backup_path(&a).is_file());
        prepare_file(&dir, &b, "1.0.1", "1.0.2").unwrap();
        // Pending backup for 1.0.1 exists; durable Previous stays 1.0.0 until healthy.
        assert_eq!(previous_version(&dir).as_deref(), Some("1.0.0"));
        assert!(backup_path(&b).is_file());
        mark_healthy(&dir, "1.0.2");
        assert_eq!(previous_version(&dir).as_deref(), Some("1.0.1"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
