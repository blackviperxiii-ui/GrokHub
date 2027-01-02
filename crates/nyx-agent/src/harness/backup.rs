//! Pre-action auto-backup, post-action verification, one-click Undo, and
//! bounded retention for reversible hard-class actions (Order 0.1172).
//!
//! Covered classes (`Delete`, `RunsLater`, `AgentConfig`, `Automation`,
//! `MergeWork` in Slice 1) create a verified backup under
//! `{config_dir}/backups/<action-id>/` before executing instead of parking an
//! approval card. Uncoverable classes (`Money`, `Send`, `Credentials`,
//! `OutsideValue`, `Ship`, `PhysicalAccess`) never auto-backup:
//! [`super::approval::decide`] runs one only with the person's explicit
//! consent and refuses it otherwise.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use nyx_core::proc_util::output_whole;

use super::changes::UndoAsk;
use super::hard::HardClass;

/// Retention horizon for expired non-latest backups.
pub const RETENTION_DAYS: u64 = 30;
/// Total disk budget enforced across `{config_dir}/backups/` after each backup.
pub const DEFAULT_BUDGET_BYTES: u64 = 512 * 1024 * 1024;
const MS_PER_DAY: u64 = 24 * 60 * 60 * 1000;
const BACKUPS_DIR: &str = "backups";
const MANIFEST_FILE: &str = "manifest.json";
const PAYLOAD_DIR: &str = "payload";

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Hard classes that can never be made safe by pre-action backup alone.
pub const UNCOVERABLE_CLASSES: [HardClass; 6] = [
    HardClass::Money,
    HardClass::Send,
    HardClass::Credentials,
    HardClass::OutsideValue,
    HardClass::Ship,
    HardClass::PhysicalAccess,
];

/// How the harness protects and restores a hard-class action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupStrategy {
    FileSnapshot,
    GitRefCheckpoint,
    ChangeLedgerRecord,
    BackgroundJobCancel,
    RegistryExport,
    ServiceSnapshot,
    DriverSnapshot,
    RestorePoint,
    Uncoverable,
}

impl BackupStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FileSnapshot => "file_snapshot",
            Self::GitRefCheckpoint => "git_ref_checkpoint",
            Self::ChangeLedgerRecord => "change_ledger_record",
            Self::BackgroundJobCancel => "background_job_cancel",
            Self::RegistryExport => "registry_export",
            Self::ServiceSnapshot => "service_snapshot",
            Self::DriverSnapshot => "driver_snapshot",
            Self::RestorePoint => "restore_point",
            Self::Uncoverable => "uncoverable",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FileSnapshot => "File snapshot",
            Self::GitRefCheckpoint => "Git ref checkpoint",
            Self::ChangeLedgerRecord => "Change ledger snapshot",
            Self::BackgroundJobCancel => "Scheduled job snapshot",
            Self::RegistryExport => "Registry export",
            Self::ServiceSnapshot => "Service snapshot",
            Self::DriverSnapshot => "Driver snapshot",
            Self::RestorePoint => "System restore point",
            Self::Uncoverable => "Uncoverable (runs on its rail or is refused)",
        }
    }
}

/// Maps every `HardClass` to its recovery strategy.
pub fn backup_strategy(class: HardClass) -> BackupStrategy {
    match class {
        HardClass::Delete | HardClass::AgentConfig => BackupStrategy::FileSnapshot,
        HardClass::MergeWork => BackupStrategy::GitRefCheckpoint,
        HardClass::Automation => BackupStrategy::ChangeLedgerRecord,
        HardClass::RunsLater => BackupStrategy::BackgroundJobCancel,
        HardClass::SystemAdmin => BackupStrategy::ServiceSnapshot,
        HardClass::FlaggedDriver => BackupStrategy::DriverSnapshot,
        HardClass::IrreversibleOs => BackupStrategy::RestorePoint,
        HardClass::Money
        | HardClass::Send
        | HardClass::Credentials
        | HardClass::OutsideValue
        | HardClass::Ship
        | HardClass::PhysicalAccess => BackupStrategy::Uncoverable,
    }
}

/// Whether `class` executes autonomously behind a verified pre-action backup.
///
/// Slice 2 enables `SystemAdmin`, `IrreversibleOs`, and `FlaggedDriver` in
/// addition to Slice 1 (`Delete`, `RunsLater`, `AgentConfig`, `Automation`,
/// `MergeWork`). The six [`UNCOVERABLE_CLASSES`] always return `false`.
pub fn is_auto_backup_covered(class: HardClass) -> bool {
    matches!(
        class,
        HardClass::Delete
            | HardClass::RunsLater
            | HardClass::AgentConfig
            | HardClass::Automation
            | HardClass::MergeWork
            | HardClass::SystemAdmin
            | HardClass::IrreversibleOs
            | HardClass::FlaggedDriver
    )
}

/// Refines backup strategy by inspecting the command text for OS actions.
pub fn backup_strategy_for(class: HardClass, arguments: &str) -> BackupStrategy {
    if class == HardClass::Delete && deletes_registry_key(arguments) {
        return BackupStrategy::RegistryExport;
    }
    if matches!(
        class,
        HardClass::SystemAdmin | HardClass::IrreversibleOs | HardClass::FlaggedDriver
    ) {
        let lower = arguments.to_ascii_lowercase();
        if class == HardClass::IrreversibleOs
            && super::hard::command_arg(arguments)
                .is_some_and(|c| !super::hard::os_changes(&c).kinds.is_empty())
        {
            return BackupStrategy::RestorePoint;
        }
        if extract_registry_key(arguments).is_some()
            || lower.contains("reg add")
            || lower.contains("reg delete")
            || lower.contains("reg import")
            || [
                "set-itemproperty",
                "new-itemproperty",
                "remove-itemproperty",
                "rename-itemproperty",
                "clear-itemproperty",
            ]
            .iter()
            .any(|v| lower.contains(v))
        {
            return BackupStrategy::RegistryExport;
        }
        if extract_service_name(arguments).is_some()
            || lower.contains("sc config")
            || lower.contains("sc stop")
            || lower.contains("sc start")
            || lower.contains("set-service")
            || lower.contains("stop-service")
        {
            return BackupStrategy::ServiceSnapshot;
        }
        if class == HardClass::FlaggedDriver
            || lower.contains("pnputil")
            || lower.contains("devcon")
            || lower.contains("drvload")
        {
            return BackupStrategy::DriverSnapshot;
        }
        if class == HardClass::IrreversibleOs {
            return BackupStrategy::RestorePoint;
        }
    }
    backup_strategy(class)
}

/// The app's own delete tools, which record their undo in the change ledger.
fn keeps_own_undo(tool: &str) -> bool {
    matches!(
        crate::self_manage::self_tool(tool).unwrap_or(tool),
        "skill_delete"
            | "connection_remove"
            | "automation_delete"
            | "scheduler_delete"
            | "connection_delete"
    )
}

/// [`backup_strategy_for`] that also knows the tool.
pub(crate) fn backup_strategy_of(class: HardClass, tool: &str, arguments: &str) -> BackupStrategy {
    if class == HardClass::Delete && keeps_own_undo(tool) {
        return BackupStrategy::ChangeLedgerRecord;
    }
    backup_strategy_for(class, arguments)
}

/// A shell delete of a registry key and of no file.
fn deletes_registry_key(arguments: &str) -> bool {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return false;
    };
    let Some(cmd) = parsed.get("command").and_then(|v| v.as_str()) else {
        return false;
    };
    extract_registry_key(arguments).is_some() && targets::only_registry(cmd)
}

/// Whether raw disk/partition/bootloader/secure-erasure commands lack a local
/// reversible snapshot (e.g. `shred`, `parted`, `fdisk`, `grub-install`, `/boot/`).
/// A hard step that matches needs the person's explicit consent to run.
pub fn is_raw_block_or_boot_command(arguments: &str) -> bool {
    let lower = arguments.to_ascii_lowercase();
    [
        "shred ",
        "grub-install",
        "grub-mkconfig",
        "parted ",
        "fdisk ",
        "sgdisk ",
        "efibootmgr",
        "bootctl ",
        "mkinitcpio",
        "/boot/",
        "/efi/",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackedUpPath {
    pub original_path: String,
    pub snapshot_rel: String,
    pub existed: bool,
    pub is_dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symlink_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitBackup {
    pub repo_root: String,
    pub head_oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    pub backup_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_rel: Option<String>,
    /// Deleted local branches. Undo makes them again and leaves the checked
    /// out branch and the working files alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_branches: Vec<DeletedBranch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedBranch {
    pub name: String,
    pub oid: String,
    pub backup_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryBackup {
    pub key: String,
    pub reg_rel: String,
    pub existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub bytes: u64,
    /// Other keys the same `.reg` file changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<RegistryBackup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceBackup {
    pub name: String,
    pub start_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverBackup {
    pub target: String,
    pub list_rel: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestorePointBackup {
    pub description: String,
    pub created: bool,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub action_id: String,
    pub created_ms: u64,
    pub class: String,
    pub strategy: BackupStrategy,
    pub tool: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    pub target_key: String,
    #[serde(default)]
    pub entries: Vec<BackedUpPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_backup: Option<GitBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_backup: Option<RegistryBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_backup: Option<ServiceBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_backup: Option<DriverBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_point: Option<RestorePointBackup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_meta: Option<String>,
    pub total_bytes: u64,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_ms: Option<u64>,
    /// Some of what the action changed could not be named beforehand, so
    /// this backup does not hold it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

impl BackupManifest {
    /// Whether Undo has anything to put back. A restore point and a driver
    /// list are records only.
    pub fn restorable(&self) -> bool {
        !self.entries.is_empty()
            || self.git_backup.is_some()
            || self.registry_backup.is_some()
            || self.service_backup.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoBackupResult {
    pub action_id: String,
    pub restored_paths: usize,
    pub removed_created: usize,
    pub restored_git_oid: Option<String>,
    pub summary: String,
}

pub fn backups_root(config_dir: &Path) -> PathBuf {
    config_dir.join(BACKUPS_DIR)
}

/// Returns true only when `id` is a safe single backup folder name.
pub fn valid_action_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 128 {
        return false;
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return false;
    }
    let mut comps = Path::new(id).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

/// Resolves `{config_dir}/backups/{action_id}` after rejecting traversal and
/// symlink escapes outside the backups root.
fn backup_dir(config_dir: &Path, action_id: &str) -> Result<PathBuf, String> {
    if !valid_action_id(action_id) {
        return Err(format!("invalid backup action_id `{action_id}`"));
    }
    let root = backups_root(config_dir);
    let dir = root.join(action_id);
    if let Ok(meta) = fs::symlink_metadata(&dir) {
        if meta.file_type().is_symlink() {
            return Err(format!("refusing symlinked backup dir `{action_id}`"));
        }
    }
    if root.exists() && dir.exists() {
        let canon_root =
            fs::canonicalize(&root).map_err(|e| format!("canonicalize backups root: {e}"))?;
        let canon_dir =
            fs::canonicalize(&dir).map_err(|e| format!("canonicalize backup dir: {e}"))?;
        if !canon_dir.starts_with(&canon_root) || canon_dir == canon_root {
            return Err(format!("backup dir escapes backups root: `{action_id}`"));
        }
        return Ok(canon_dir);
    }
    Ok(dir)
}

/// Validates that `rel` is a clean relative path under `payload_root` with only
/// normal components and no symlinks along the path or at `payload_root`.
fn resolve_payload_path(
    payload_root: &Path,
    rel: &str,
    must_exist: bool,
) -> Result<PathBuf, String> {
    use std::path::Component;

    if rel.is_empty()
        || rel.contains('\0')
        || rel.starts_with(['/', '\\'])
        || rel.ends_with(['/', '\\'])
        || (!cfg!(windows) && rel.contains('\\'))
    {
        return Err(format!("invalid backup payload path `{rel}`"));
    }
    if rel
        .split(['/', '\\'])
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(format!("invalid backup payload path `{rel}`"));
    }
    let mut candidate = payload_root.to_path_buf();
    let mut count = 0usize;
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => {
                candidate.push(part);
                count += 1;
            }
            _ => return Err(format!("invalid backup payload path `{rel}`")),
        }
    }
    if count == 0 {
        return Err(format!("invalid backup payload path `{rel}`"));
    }
    if let Ok(meta) = fs::symlink_metadata(payload_root) {
        if meta.file_type().is_symlink() {
            return Err("refusing symlinked backup payload root".to_string());
        }
    }
    let mut cur = payload_root.to_path_buf();
    for comp in Path::new(rel).components() {
        if let Component::Normal(part) = comp {
            cur.push(part);
            match fs::symlink_metadata(&cur) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(format!("refusing symlinked backup payload `{rel}`"));
                }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(e) => return Err(format!("stat backup payload `{rel}`: {e}")),
            }
        }
    }
    if must_exist {
        let meta = fs::symlink_metadata(&candidate)
            .map_err(|e| format!("missing backup payload `{rel}`: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!("backup payload `{rel}` is not a regular file"));
        }
    }
    if payload_root.exists() && candidate.exists() {
        let canon_root = fs::canonicalize(payload_root)
            .map_err(|e| format!("canonicalize payload root: {e}"))?;
        let canon_candidate = fs::canonicalize(&candidate)
            .map_err(|e| format!("canonicalize backup payload `{rel}`: {e}"))?;
        if !canon_candidate.starts_with(&canon_root) || canon_candidate == canon_root {
            return Err(format!("backup payload escapes payload root: `{rel}`"));
        }
        return Ok(canon_candidate);
    }
    Ok(candidate)
}

fn remove_symlink_path(target: &Path) -> Result<(), String> {
    #[cfg(windows)]
    let res = fs::remove_file(target).or_else(|_| fs::remove_dir(target));
    #[cfg(not(windows))]
    let res = fs::remove_file(target);
    res.map_err(|e| format!("remove symlink {}: {e}", target.display()))
}

fn is_symlink_or_junction(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        fs::read_link(path).is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

fn reject_symlinked_parents(target: &Path, workspace: Option<&Path>) -> Result<(), String> {
    use std::path::Component;

    let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };
    if let Some(ws) = workspace.filter(|w| !w.as_os_str().is_empty()) {
        let ws_canon = fs::canonicalize(ws).ok();
        let matched = target
            .strip_prefix(ws)
            .ok()
            .map(|rel| (ws, rel))
            .or_else(|| {
                ws_canon
                    .as_deref()
                    .and_then(|c| target.strip_prefix(c).ok().map(|rel| (c, rel)))
            });
        if let Some((base, rel)) = matched {
            if rel.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(format!(
                    "refusing to restore path with parent traversal: {}",
                    target.display()
                ));
            }
            let mut cur = base.to_path_buf();
            if let Some(rel_parent) = rel.parent() {
                for comp in rel_parent.components() {
                    cur.push(comp);
                    match fs::symlink_metadata(&cur) {
                        Ok(meta) if is_symlink_or_junction(&cur, &meta) => {
                            return Err(format!(
                                "refusing to restore {} through symlinked parent {}",
                                target.display(),
                                cur.display()
                            ));
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                        Err(e) => {
                            return Err(format!(
                                "stat parent {} for {}: {e}",
                                cur.display(),
                                target.display()
                            ));
                        }
                    }
                }
            }
            if let Some(canon_root) = ws_canon.as_deref() {
                let mut deepest = parent;
                while deepest != base {
                    match fs::symlink_metadata(deepest) {
                        Ok(_) => break,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            let Some(up) = deepest.parent() else {
                                break;
                            };
                            deepest = up;
                        }
                        Err(e) => {
                            return Err(format!(
                                "stat parent {} for {}: {e}",
                                deepest.display(),
                                target.display()
                            ));
                        }
                    }
                }
                if deepest != base {
                    let real = fs::canonicalize(deepest).map_err(|e| {
                        format!(
                            "canonicalize parent {} for {}: {e}",
                            deepest.display(),
                            target.display()
                        )
                    })?;
                    if !real.starts_with(canon_root) {
                        return Err(format!(
                            "refusing to restore {} through parent {} resolving outside workspace",
                            target.display(),
                            deepest.display()
                        ));
                    }
                }
            }
            return Ok(());
        }
    }

    let mut cur = PathBuf::new();
    let mut missing = false;
    #[cfg(target_os = "macos")]
    let mut normal_depth = 0usize;
    for comp in parent.components() {
        match comp {
            Component::ParentDir => {
                if missing || !cur.pop() {
                    return Err(format!(
                        "refusing to restore path with parent traversal: {}",
                        target.display()
                    ));
                }
                #[cfg(target_os = "macos")]
                {
                    normal_depth = normal_depth.saturating_sub(1);
                }
                continue;
            }
            Component::CurDir => continue,
            Component::RootDir | Component::Prefix(_) => {
                cur.push(comp);
                continue;
            }
            Component::Normal(_) => {
                cur.push(comp);
            }
        }
        #[cfg(target_os = "macos")]
        {
            normal_depth += 1;
            if normal_depth == 1 && matches!(cur.to_str(), Some("/var" | "/tmp" | "/etc")) {
                continue;
            }
        }
        if missing {
            continue;
        }
        match fs::symlink_metadata(&cur) {
            Ok(meta) if is_symlink_or_junction(&cur, &meta) => {
                return Err(format!(
                    "refusing to restore {} through symlinked parent {}",
                    target.display(),
                    cur.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => missing = true,
            Err(e) => {
                return Err(format!(
                    "stat parent {} for {}: {e}",
                    cur.display(),
                    target.display()
                ));
            }
        }
    }
    Ok(())
}

/// `path` as a backup keeps it: as written when a restore would accept it,
/// else with its parent folders resolved, so `../x` and a path through a
/// linked folder can be restored. The last part stays as it is, so a link
/// is still kept as a link.
fn restorable_path(path: &Path, workspace: Option<&Path>) -> PathBuf {
    use std::path::Component;
    let ends_oddly = !matches!(path.components().next_back(), Some(Component::Normal(_)));
    if !ends_oddly && reject_symlinked_parents(path, workspace).is_ok() {
        return path.to_path_buf();
    }
    let Ok(abs) = std::path::absolute(path) else {
        return path.to_path_buf();
    };
    match (abs.parent(), abs.file_name()) {
        (Some(parent), Some(name)) if !ends_oddly => {
            crate::tools::canonical_prefix(parent).join(name)
        }
        _ => crate::tools::canonical_prefix(&abs),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn new_action_id() -> String {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    format!("bak-{}-{}-{seq}", now_ms(), std::process::id())
}

fn sha256_file(path: &Path) -> io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16384];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let digest = hasher.finalize();
    Ok((hex_lower(&digest), total))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn sanitize_rel_component(raw: &str, idx: usize) -> String {
    let name = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("target");
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    let stem = if trimmed.is_empty() {
        "target"
    } else {
        trimmed
    };
    format!("{idx:03}-{stem}")
}

fn compute_target_key(
    class: HardClass,
    paths: &[PathBuf],
    git_repo: Option<&Path>,
    summary: &str,
) -> String {
    if let Some(repo) = git_repo {
        return format!(
            "git:{}",
            repo.to_string_lossy().replace('\\', "/").to_lowercase()
        );
    }
    if !paths.is_empty() {
        let mut parts: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/").to_lowercase())
            .collect();
        parts.sort();
        parts.dedup();
        return format!("{}:{}", class.as_str(), parts.join("|"));
    }
    format!("{}:{summary}", class.as_str())
}

/// Copies `src_dir` recursively into `dst_dir` and returns verified leaf records.
fn snapshot_directory_recursive(
    base_orig: &Path,
    src_dir: &Path,
    payload_root: &Path,
    rel_prefix: &Path,
) -> Result<Vec<BackedUpPath>, String> {
    let mut out = Vec::new();
    let dst_dir = payload_root.join(rel_prefix);
    fs::create_dir_all(&dst_dir)
        .map_err(|e| format!("create backup dir {}: {e}", dst_dir.display()))?;
    let mut dir_entries: Vec<_> = fs::read_dir(src_dir)
        .map_err(|e| format!("read dir {}: {e}", src_dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("iterate dir {}: {e}", src_dir.display()))?;
    dir_entries.sort_by_key(|e| e.file_name());
    if dir_entries.is_empty() {
        let _ = base_orig;
        out.push(BackedUpPath {
            original_path: src_dir.to_string_lossy().to_string(),
            snapshot_rel: rel_prefix.to_string_lossy().replace('\\', "/"),
            existed: true,
            is_dir: true,
            symlink_target: None,
            sha256: None,
            bytes: 0,
        });
        return Ok(out);
    }
    for entry in dir_entries {
        let path = entry.path();
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("stat {}: {e}", path.display()))?;
        let child_rel = rel_prefix.join(entry.file_name());
        if meta.file_type().is_symlink() {
            let link_dest = fs::read_link(&path)
                .map_err(|e| format!("read symlink {}: {e}", path.display()))?;
            out.push(BackedUpPath {
                original_path: path.to_string_lossy().to_string(),
                snapshot_rel: child_rel.to_string_lossy().replace('\\', "/"),
                existed: true,
                is_dir: false,
                symlink_target: Some(link_dest.to_string_lossy().to_string()),
                sha256: None,
                bytes: 0,
            });
            continue;
        }
        if meta.is_dir() {
            let mut sub = snapshot_directory_recursive(base_orig, &path, payload_root, &child_rel)?;
            out.append(&mut sub);
        } else if meta.is_file() {
            let (orig_hash, orig_bytes) =
                sha256_file(&path).map_err(|e| format!("hash {}: {e}", path.display()))?;
            let dst_file = payload_root.join(&child_rel);
            if let Some(parent) = dst_file.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create backup dir {}: {e}", parent.display()))?;
            }
            fs::copy(&path, &dst_file)
                .map_err(|e| format!("copy {} -> {}: {e}", path.display(), dst_file.display()))?;
            let (copy_hash, copy_bytes) = sha256_file(&dst_file)
                .map_err(|e| format!("verify backup read-back {}: {e}", dst_file.display()))?;
            if copy_hash != orig_hash || copy_bytes != orig_bytes {
                return Err(format!(
                    "backup integrity mismatch on {} (expected {orig_hash}, got {copy_hash})",
                    path.display()
                ));
            }
            out.push(BackedUpPath {
                original_path: path.to_string_lossy().to_string(),
                snapshot_rel: child_rel.to_string_lossy().replace('\\', "/"),
                existed: true,
                is_dir: false,
                symlink_target: None,
                sha256: Some(copy_hash),
                bytes: copy_bytes,
            });
        }
    }
    Ok(out)
}

/// Captures a copy-on-write snapshot of `paths` with immediate SHA-256 read-back
/// verification. Existing files are copied and hashed; missing paths are recorded
/// as `existed: false` so Undo removes newly created files.
pub fn snapshot_paths(
    config_dir: &Path,
    class: HardClass,
    tool: &str,
    summary: &str,
    workspace: Option<&Path>,
    paths: &[PathBuf],
    command_meta: Option<String>,
) -> Result<BackupManifest, String> {
    snapshot_paths_at(
        config_dir,
        class,
        backup_strategy(class),
        tool,
        summary,
        workspace,
        paths,
        command_meta,
        now_ms(),
    )
}

#[allow(clippy::too_many_arguments)]
fn snapshot_paths_at(
    config_dir: &Path,
    class: HardClass,
    strategy: BackupStrategy,
    tool: &str,
    summary: &str,
    workspace: Option<&Path>,
    paths: &[PathBuf],
    command_meta: Option<String>,
    created_ms: u64,
) -> Result<BackupManifest, String> {
    let action_id = new_action_id();
    let dir = backups_root(config_dir).join(&action_id);
    let payload_root = dir.join(PAYLOAD_DIR);
    fs::create_dir_all(&payload_root)
        .map_err(|e| format!("create backup root {}: {e}", payload_root.display()))?;

    let snapshot_result: Result<(Vec<BackedUpPath>, u64), String> = (|| {
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;
        for (idx, path) in paths.iter().enumerate() {
            let rel_name = sanitize_rel_component(&path.to_string_lossy(), idx);
            let path = &restorable_path(path, workspace);
            let meta = match fs::symlink_metadata(path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    entries.push(BackedUpPath {
                        original_path: path.to_string_lossy().to_string(),
                        snapshot_rel: rel_name,
                        existed: false,
                        is_dir: false,
                        symlink_target: None,
                        sha256: None,
                        bytes: 0,
                    });
                    continue;
                }
                Err(e) => return Err(format!("stat {}: {e}", path.display())),
            };
            if meta.file_type().is_symlink() {
                let link_dest = fs::read_link(path)
                    .map_err(|e| format!("read symlink {}: {e}", path.display()))?;
                entries.push(BackedUpPath {
                    original_path: path.to_string_lossy().to_string(),
                    snapshot_rel: rel_name,
                    existed: true,
                    is_dir: false,
                    symlink_target: Some(link_dest.to_string_lossy().to_string()),
                    sha256: None,
                    bytes: 0,
                });
            } else if meta.is_dir() {
                let mut dir_items =
                    snapshot_directory_recursive(path, path, &payload_root, Path::new(&rel_name))?;
                for item in &dir_items {
                    total_bytes = total_bytes.saturating_add(item.bytes);
                }
                // Keep the requested directory itself so typed-delete execute
                // (and Undo) can remove/restore the folder, not only its leaves.
                let root_recorded = dir_items
                    .iter()
                    .any(|e| e.is_dir && Path::new(&e.original_path) == path.as_path());
                if !root_recorded {
                    entries.push(BackedUpPath {
                        original_path: path.to_string_lossy().to_string(),
                        snapshot_rel: rel_name.clone(),
                        existed: true,
                        is_dir: true,
                        symlink_target: None,
                        sha256: None,
                        bytes: 0,
                    });
                }
                entries.append(&mut dir_items);
            } else if meta.is_file() {
                let (orig_hash, orig_bytes) =
                    sha256_file(path).map_err(|e| format!("hash {}: {e}", path.display()))?;
                let dst = payload_root.join(&rel_name);
                fs::copy(path, &dst)
                    .map_err(|e| format!("copy {} -> {}: {e}", path.display(), dst.display()))?;
                let (copy_hash, copy_bytes) = sha256_file(&dst)
                    .map_err(|e| format!("verify backup {}: {e}", dst.display()))?;
                if copy_hash != orig_hash || copy_bytes != orig_bytes {
                    return Err(format!("backup read-back mismatch for {}", path.display()));
                }
                total_bytes = total_bytes.saturating_add(copy_bytes);
                entries.push(BackedUpPath {
                    original_path: path.to_string_lossy().to_string(),
                    snapshot_rel: rel_name,
                    existed: true,
                    is_dir: false,
                    symlink_target: None,
                    sha256: Some(copy_hash),
                    bytes: copy_bytes,
                });
            } else {
                return Err(format!(
                    "unsupported special file in backup: {}",
                    path.display()
                ));
            }
        }
        Ok((entries, total_bytes))
    })();

    let (entries, total_bytes) = match snapshot_result {
        Ok(res) => res,
        Err(err) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(err);
        }
    };

    let manifest = BackupManifest {
        action_id: action_id.clone(),
        created_ms,
        class: class.as_str().to_string(),
        strategy,
        tool: tool.to_string(),
        summary: summary.to_string(),
        workspace: workspace.map(|p| p.to_string_lossy().to_string()),
        target_key: compute_target_key(class, paths, None, summary),
        entries,
        git_backup: None,
        registry_backup: None,
        service_backup: None,
        driver_backup: None,
        restore_point: None,
        command_meta,
        total_bytes,
        verified: true,
        restored_ms: None,
        partial: false,
    };
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
}

/// A patch `git apply` can put back whole, binary files included, whatever
/// the person's diff settings say.
const GIT_DIFF_ARGS: &[&str] = &[
    "-c",
    "diff.relative=false",
    "diff",
    "--binary",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "HEAD",
];

/// The top folder of the repository `dir` is in.
fn git_top_level(dir: &Path) -> Option<PathBuf> {
    if dir.join(".git").exists() {
        return Some(dir.to_path_buf());
    }
    let out = git_within(dir, &["rev-parse", "--show-toplevel"], SNAPSHOT_TIMEOUT).ok()?;
    let top = out.stdout.trim_end_matches(['\r', '\n']);
    (out.success && !top.is_empty()).then(|| PathBuf::from(top))
}

/// Captures the current git HEAD ref (and creates `refs/loadout-backups/<action-id>`)
/// before executing a `MergeWork` or git-mutating operation.
pub fn snapshot_git_ref(
    config_dir: &Path,
    repo_root: &Path,
    class: HardClass,
    tool: &str,
    summary: &str,
) -> Result<BackupManifest, String> {
    let head_out = output_whole(
        nyx_core::proc_util::command("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo_root),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("git rev-parse HEAD failed: {e}"))?;
    if !head_out.status.success() {
        return Err(format!(
            "cannot snapshot git HEAD in {}: {}",
            repo_root.display(),
            String::from_utf8_lossy(&head_out.stderr).trim()
        ));
    }
    let head_oid = String::from_utf8_lossy(&head_out.stdout).trim().to_string();
    if head_oid.is_empty() {
        return Err(format!("empty git HEAD in {}", repo_root.display()));
    }

    let branch_out = output_whole(
        nyx_core::proc_util::command("git")
            .args(["symbolic-ref", "--short", "HEAD"])
            .current_dir(repo_root),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .filter(|s| !s.is_empty());

    let action_id = new_action_id();
    let backup_ref = format!("refs/loadout-backups/{action_id}");
    let ref_out = output_whole(
        nyx_core::proc_util::command("git")
            .args(["update-ref", &backup_ref, &head_oid])
            .current_dir(repo_root),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("git update-ref {backup_ref} failed: {e}"))?;
    if !ref_out.status.success() {
        return Err(format!(
            "git update-ref {backup_ref} failed: {}",
            String::from_utf8_lossy(&ref_out.stderr).trim()
        ));
    }

    // Verify backup ref resolves back to the exact HEAD OID before acting.
    let verify_out = output_whole(
        nyx_core::proc_util::command("git")
            .args(["rev-parse", "--verify", &backup_ref])
            .current_dir(repo_root),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("verify git backup ref {backup_ref}: {e}"))?;
    if !verify_out.status.success()
        || String::from_utf8_lossy(&verify_out.stdout).trim() != head_oid
    {
        return Err(format!("git backup ref {backup_ref} verification mismatch"));
    }

    let dir = backups_root(config_dir).join(&action_id);
    let payload_dir = dir.join(PAYLOAD_DIR);
    fs::create_dir_all(&payload_dir)
        .map_err(|e| format!("create git backup dir {}: {e}", payload_dir.display()))?;

    // Save any pre-existing uncommitted diff as an extra patch safety net.
    let mut patch_rel = None;
    let mut total_bytes = 0u64;
    let diff_out = output_whole(
        nyx_core::proc_util::command("git")
            .args(GIT_DIFF_ARGS)
            .current_dir(repo_root),
        GIT_RESTORE_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("git diff HEAD backup failed: {e}"))?;
    if !diff_out.status.success() {
        let _ = fs::remove_dir_all(&dir);
        let _ = git_within(
            repo_root,
            &["update-ref", "-d", &backup_ref],
            GIT_REF_TIMEOUT,
        );
        return Err(format!(
            "git diff HEAD backup failed: {}",
            String::from_utf8_lossy(&diff_out.stderr).trim()
        ));
    }
    if !diff_out.stdout.is_empty() {
        let patch_path = payload_dir.join("worktree.patch");
        fs::write(&patch_path, &diff_out.stdout)
            .map_err(|e| format!("write git patch backup: {e}"))?;
        total_bytes = diff_out.stdout.len() as u64;
        patch_rel = Some("worktree.patch".to_string());
    }

    let manifest = BackupManifest {
        action_id,
        created_ms: now_ms(),
        class: class.as_str().to_string(),
        strategy: BackupStrategy::GitRefCheckpoint,
        tool: tool.to_string(),
        summary: summary.to_string(),
        workspace: Some(repo_root.to_string_lossy().to_string()),
        target_key: compute_target_key(class, &[], Some(repo_root), summary),
        entries: Vec::new(),
        git_backup: Some(GitBackup {
            repo_root: repo_root.to_string_lossy().to_string(),
            head_oid,
            branch_name: branch_out,
            backup_ref,
            patch_rel,
            deleted_branches: Vec::new(),
        }),
        registry_backup: None,
        service_backup: None,
        driver_backup: None,
        restore_point: None,
        command_meta: None,
        total_bytes,
        verified: true,
        restored_ms: None,
        partial: false,
    };
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
}

fn normalize_registry_key(raw: &str) -> Result<String, String> {
    let mut trimmed = raw.trim().trim_matches(|c| matches!(c, '"' | '\''));
    for prefix in ["microsoft.powershell.core\\", "registry::"] {
        if trimmed
            .get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        {
            trimmed = &trimmed[prefix.len()..];
        }
    }
    let mut normalized = trimmed.replace('/', "\\");
    // PowerShell writes a hive as a drive: `HKLM:\Software`.
    if let Some((hive, rest)) = normalized.split_once(":\\") {
        if !hive.contains('\\') {
            normalized = format!("{hive}\\{rest}");
        }
    }
    let upper = normalized.to_ascii_uppercase();
    let ok = [
        "HKCU\\",
        "HKLM\\",
        "HKCR\\",
        "HKU\\",
        "HKCC\\",
        "HKEY_CURRENT_USER\\",
        "HKEY_LOCAL_MACHINE\\",
        "HKEY_CLASSES_ROOT\\",
        "HKEY_USERS\\",
        "HKEY_CURRENT_CONFIG\\",
    ]
    .iter()
    .any(|p| upper.starts_with(p));
    if !ok {
        return Err(format!("unsupported registry key path: `{raw}`"));
    }
    Ok(normalized)
}

/// Extracts the first Windows registry key path from command/tool arguments.
pub fn extract_registry_key(arguments: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(arguments).ok()?;
    let text = parsed
        .get("command")
        .or_else(|| parsed.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or(arguments);
    let words = split_shell_words(text);
    let key_of = |raw: &str| {
        let mut tok = raw.trim_matches(|c| matches!(c, '"' | '\'' | ';' | ',' | '(' | ')'));
        // `-Path:HKLM:\x`
        if tok.starts_with('-') {
            tok = tok.split_once([':', '=']).map_or("", |(_, v)| v);
        }
        normalize_registry_key(tok).ok()
    };
    // The key a later part changes wins over one an earlier part only reads.
    let writes = |w: &str| {
        let w = w.to_ascii_lowercase();
        (w.ends_with("-itemproperty") || w.ends_with("-item"))
            && !w.starts_with("get-")
            && !w.starts_with("test-")
    };
    let from = words.iter().position(|w| writes(w)).unwrap_or(0);
    words[from..]
        .iter()
        .chain(&words[..from])
        .find_map(|w| key_of(w))
}

/// The keys a `reg import <file>` changes, outermost only.
fn reg_import_keys(arguments: &str, workspace: Option<&Path>) -> Vec<String> {
    let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    let Some(cmd) = parsed.get("command").and_then(|v| v.as_str()) else {
        return Vec::new();
    };
    let words = split_shell_words(cmd);
    let file = words.windows(3).find_map(|w| {
        let head = w[0]
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        (matches!(head.as_str(), "reg" | "reg.exe") && w[1].eq_ignore_ascii_case("import"))
            .then(|| w[2].trim_end_matches(';'))
    });
    let Some(file) = file else {
        return Vec::new();
    };
    let dir = run_folder(&parsed, workspace);
    let path = resolve_path(file, dir.as_deref());
    if !path.is_absolute() || fs::metadata(&path).map_or(true, |m| m.len() > 16 * 1024 * 1024) {
        return Vec::new();
    }
    fs::read(&path)
        .map(|bytes| reg_file_keys(&bytes))
        .unwrap_or_default()
}

/// The keys named in a `.reg` file, which `reg export` writes as UTF-16.
fn reg_file_keys(bytes: &[u8]) -> Vec<String> {
    let text = match bytes {
        [0xff, 0xfe, rest @ ..] => String::from_utf16_lossy(
            &rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect::<Vec<_>>(),
        ),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    let mut keys: Vec<String> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix('[')?.strip_suffix(']'))
        .filter_map(|k| normalize_registry_key(k.strip_prefix('-').unwrap_or(k)).ok())
        .collect();
    keys.sort_by_key(|k| k.to_lowercase());
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        let lower = key.to_lowercase();
        let inside = out.iter().any(|o| {
            let o = o.to_lowercase();
            lower == o || lower.starts_with(&format!("{o}\\"))
        });
        if !inside {
            out.push(key);
        }
    }
    out
}

fn snapshot_registry_keys(
    config_dir: &Path,
    keys: &[String],
    class: HardClass,
    tool: &str,
    summary: &str,
) -> Result<BackupManifest, String> {
    let (first, rest) = keys
        .split_first()
        .ok_or_else(|| format!("{summary}: registry key required for export"))?;
    let mut manifest = snapshot_registry(config_dir, first, class, tool, summary)?;
    if rest.is_empty() {
        return Ok(manifest);
    }
    let dir = backup_dir(config_dir, &manifest.action_id)?;
    for (n, key) in rest.iter().enumerate() {
        let reg_rel = format!("registry-export-{}.reg", n + 2);
        let (existed, sha256, bytes) =
            export_registry_key(key, &dir.join(PAYLOAD_DIR).join(&reg_rel)).inspect_err(|_| {
                let _ = fs::remove_dir_all(&dir);
            })?;
        manifest.total_bytes += bytes;
        if let Some(reg) = manifest.registry_backup.as_mut() {
            reg.also.push(RegistryBackup {
                key: key.clone(),
                reg_rel,
                existed,
                sha256,
                bytes,
                also: Vec::new(),
            });
        }
    }
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
}

/// Exports a Windows registry key via `reg export` and SHA-256 verifies the dump.
pub fn snapshot_registry(
    config_dir: &Path,
    key: &str,
    class: HardClass,
    tool: &str,
    summary: &str,
) -> Result<BackupManifest, String> {
    let key = normalize_registry_key(key)?;
    let action_id = new_action_id();
    let dir = backups_root(config_dir).join(&action_id);
    let payload_dir = dir.join(PAYLOAD_DIR);
    fs::create_dir_all(&payload_dir)
        .map_err(|e| format!("create registry backup dir {}: {e}", payload_dir.display()))?;

    let reg_rel = "registry-export.reg".to_string();
    let reg_path = payload_dir.join(&reg_rel);

    let (existed, sha256, total_bytes) =
        export_registry_key(&key, &reg_path).inspect_err(|_| {
            let _ = fs::remove_dir_all(&dir);
        })?;
    let manifest = BackupManifest {
        action_id,
        created_ms: now_ms(),
        class: class.as_str().to_string(),
        strategy: BackupStrategy::RegistryExport,
        tool: tool.to_string(),
        summary: summary.to_string(),
        workspace: None,
        target_key: format!("reg:{}", key.to_ascii_lowercase()),
        entries: Vec::new(),
        git_backup: None,
        registry_backup: Some(RegistryBackup {
            key,
            reg_rel,
            existed,
            sha256,
            bytes: total_bytes,
            also: Vec::new(),
        }),
        service_backup: None,
        driver_backup: None,
        restore_point: None,
        command_meta: None,
        total_bytes,
        verified: true,
        restored_ms: None,
        partial: false,
    };
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
}

/// Whether `key`, which could not be read, is missing: the nearest parent
/// that can be read does not list the next key down. `query` gives what
/// `reg query` prints for a key it can read, in any language.
#[cfg(any(windows, test))]
fn reg_key_missing(key: &str, query: &dyn Fn(&str) -> Option<String>) -> bool {
    let mut child = key.trim_end_matches('\\');
    while let Some((parent, leaf)) = child.rsplit_once('\\') {
        // `reg query` prints other alphabets in the console's code page.
        if !leaf.is_ascii() {
            return false;
        }
        if let Some(listing) = query(parent) {
            let depth = parent.matches('\\').count() + 1;
            let leaf = leaf.to_lowercase();
            return !listing.lines().any(|line| {
                let line = line.trim();
                line.to_ascii_uppercase().starts_with("HKEY_")
                    && line.matches('\\').count() == depth
                    && line
                        .rsplit('\\')
                        .next()
                        .is_some_and(|l| l.to_lowercase() == leaf)
            });
        }
        child = parent;
    }
    false
}

#[cfg(windows)]
fn export_registry_key(key: &str, reg_path: &Path) -> Result<(bool, Option<String>, u64), String> {
    let q = output_whole(
        nyx_core::proc_util::command("reg").args(["query", key]),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("reg query {key} failed: {e}"))?;
    if !q.status.success() {
        let query = |k: &str| {
            output_whole(
                nyx_core::proc_util::command("reg").args(["query", k]),
                SNAPSHOT_TIMEOUT,
                SNAPSHOT_CAP,
            )
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        };
        if reg_key_missing(key, &query) {
            return Ok((false, None, 0));
        }
        return Err(format!(
            "reg query {key} failed: {}",
            String::from_utf8_lossy(&q.stderr).trim()
        ));
    }
    let out = output_whole(
        nyx_core::proc_util::command("reg").args([
            "export",
            key,
            &reg_path.to_string_lossy(),
            "/y",
        ]),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("reg export {key} failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "reg export {key} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let (hash, bytes) =
        sha256_file(reg_path).map_err(|e| format!("verify registry export: {e}"))?;
    if bytes == 0 {
        return Err(format!("empty registry export for {key}"));
    }
    Ok((true, Some(hash), bytes))
}

#[cfg(not(windows))]
fn export_registry_key(
    _key: &str,
    _reg_path: &Path,
) -> Result<(bool, Option<String>, u64), String> {
    Err("Windows registry backup is only supported on Windows".to_string())
}

/// Parses `START_TYPE` from `sc qc <service>` output into `"auto"`, `"demand"`, or `"disabled"`.
pub fn parse_sc_qc_start_type(output: &str) -> Option<&'static str> {
    for line in output.lines() {
        let upper = line.to_ascii_uppercase();
        if upper.contains("START_TYPE") {
            if upper.contains("AUTO_START") {
                return Some("auto");
            }
            if upper.contains("DEMAND_START") {
                return Some("demand");
            }
            if upper.contains("DISABLED") {
                return Some("disabled");
            }
            if upper.contains("BOOT_START") {
                return Some("boot");
            }
            if upper.contains("SYSTEM_START") {
                return Some("system");
            }
        }
    }
    None
}

/// Extracts a Windows service name from `sc config|stop|start <name>` or `Set-Service`.
pub fn extract_service_name(arguments: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(arguments).ok()?;
    let text = parsed
        .get("command")
        .or_else(|| parsed.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or(arguments);
    let words: Vec<&str> = text.split_whitespace().collect();
    for (idx, w) in words.iter().enumerate() {
        let lw = w.to_ascii_lowercase();
        if matches!(lw.as_str(), "sc" | "sc.exe") {
            let sub = words.get(idx + 1).map(|s| s.to_ascii_lowercase());
            if matches!(
                sub.as_deref(),
                Some("config" | "stop" | "start" | "pause" | "continue" | "delete")
            ) {
                if let Some(name) = words.get(idx + 2) {
                    return Some(name.trim_matches(|c| matches!(c, '"' | '\'')).to_string());
                }
            }
        }
        if matches!(
            lw.as_str(),
            "set-service" | "stop-service" | "start-service" | "restart-service"
        ) {
            if let Some(name) = words.get(idx + 1) {
                let candidate = if name.eq_ignore_ascii_case("-name") {
                    words.get(idx + 2)
                } else if !name.starts_with('-') {
                    Some(name)
                } else {
                    None
                };
                if let Some(n) = candidate {
                    return Some(n.trim_matches(|c| matches!(c, '"' | '\'')).to_string());
                }
            }
        }
    }
    None
}

/// Captures a Windows service's startup type via `sc qc <name>`.
pub fn snapshot_service(
    config_dir: &Path,
    service_name: &str,
    class: HardClass,
    tool: &str,
    summary: &str,
) -> Result<BackupManifest, String> {
    let start_type = query_service_start_type(service_name)?;
    let action_id = new_action_id();
    let dir = backups_root(config_dir).join(&action_id);
    fs::create_dir_all(dir.join(PAYLOAD_DIR))
        .map_err(|e| format!("create service backup dir: {e}"))?;

    let manifest = BackupManifest {
        action_id,
        created_ms: now_ms(),
        class: class.as_str().to_string(),
        strategy: BackupStrategy::ServiceSnapshot,
        tool: tool.to_string(),
        summary: summary.to_string(),
        workspace: None,
        target_key: format!("svc:{}", service_name.to_ascii_lowercase()),
        entries: Vec::new(),
        git_backup: None,
        registry_backup: None,
        service_backup: Some(ServiceBackup {
            name: service_name.to_string(),
            start_type,
        }),
        driver_backup: None,
        restore_point: None,
        command_meta: None,
        total_bytes: 0,
        verified: true,
        restored_ms: None,
        partial: false,
    };
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
}

#[cfg(windows)]
fn query_service_start_type(name: &str) -> Result<String, String> {
    let out = output_whole(
        nyx_core::proc_util::command("sc").args(["qc", name]),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("sc qc {name} failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "sc qc {name} failed: {}",
            String::from_utf8_lossy(&out.stdout).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_sc_qc_start_type(&text)
        .map(str::to_string)
        .ok_or_else(|| format!("could not parse START_TYPE for service `{name}`"))
}

#[cfg(not(windows))]
fn query_service_start_type(_name: &str) -> Result<String, String> {
    Err("Windows service snapshot is only supported on Windows".to_string())
}

/// Captures installed PnP driver inventory (`pnputil /enum-drivers` on Windows)
/// and records a restore point hint for driver changes.
pub fn snapshot_drivers(
    config_dir: &Path,
    target: &str,
    class: HardClass,
    tool: &str,
    summary: &str,
) -> Result<BackupManifest, String> {
    let action_id = new_action_id();
    let dir = backups_root(config_dir).join(&action_id);
    let payload_dir = dir.join(PAYLOAD_DIR);
    fs::create_dir_all(&payload_dir).map_err(|e| format!("create driver backup dir: {e}"))?;

    let list_rel = "drivers-enum.txt".to_string();
    let list_path = payload_dir.join(&list_rel);
    let content = collect_driver_inventory()?;
    fs::write(&list_path, &content).map_err(|e| format!("write driver snapshot: {e}"))?;
    let (sha256, bytes) =
        sha256_file(&list_path).map_err(|e| format!("verify driver snapshot: {e}"))?;

    let manifest = BackupManifest {
        action_id,
        created_ms: now_ms(),
        class: class.as_str().to_string(),
        strategy: BackupStrategy::DriverSnapshot,
        tool: tool.to_string(),
        summary: summary.to_string(),
        workspace: None,
        target_key: format!("drv:{}", target.to_ascii_lowercase()),
        entries: Vec::new(),
        git_backup: None,
        registry_backup: None,
        service_backup: None,
        driver_backup: Some(DriverBackup {
            target: target.to_string(),
            list_rel,
            sha256,
            bytes,
        }),
        restore_point: None,
        command_meta: None,
        total_bytes: bytes,
        verified: true,
        restored_ms: None,
        partial: false,
    };
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
}

#[cfg(windows)]
fn collect_driver_inventory() -> Result<Vec<u8>, String> {
    let out = output_whole(
        nyx_core::proc_util::command("pnputil").args(["/enum-drivers"]),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("pnputil /enum-drivers failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "pnputil /enum-drivers failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

#[cfg(not(windows))]
fn collect_driver_inventory() -> Result<Vec<u8>, String> {
    Ok(b"driver-inventory-unavailable-non-windows\n".to_vec())
}

/// Attempts `Checkpoint-Computer` for Windows OS changes, recording a clean
/// non-admin or disabled System Restore fallback when elevation is absent.
pub fn snapshot_restore_point(
    config_dir: &Path,
    description: &str,
    class: HardClass,
    tool: &str,
    summary: &str,
) -> Result<BackupManifest, String> {
    let action_id = new_action_id();
    let dir = backups_root(config_dir).join(&action_id);
    fs::create_dir_all(dir.join(PAYLOAD_DIR))
        .map_err(|e| format!("create restore-point backup dir: {e}"))?;

    let rp = try_create_restore_point(description);
    let manifest = BackupManifest {
        action_id,
        created_ms: now_ms(),
        class: class.as_str().to_string(),
        strategy: BackupStrategy::RestorePoint,
        tool: tool.to_string(),
        summary: summary.to_string(),
        workspace: None,
        target_key: format!("rp:{}", class.as_str()),
        entries: Vec::new(),
        git_backup: None,
        registry_backup: None,
        service_backup: None,
        driver_backup: None,
        restore_point: Some(rp),
        command_meta: None,
        total_bytes: 0,
        verified: true,
        restored_ms: None,
        partial: false,
    };
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
}

#[cfg(windows)]
fn try_create_restore_point(description: &str) -> RestorePointBackup {
    let clean_desc: String = description
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .take(64)
        .collect();
    let script = format!(
        "Checkpoint-Computer -Description '{clean_desc}' -RestorePointType MODIFY_SETTINGS -ErrorAction Stop"
    );
    match output_whole(
        nyx_core::proc_util::command("powershell").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ]),
        RESTORE_POINT_TIMEOUT,
        SNAPSHOT_CAP,
    ) {
        Ok(out) if out.status.success() => RestorePointBackup {
            description: clean_desc,
            created: true,
            note: "Windows restore point created".to_string(),
        },
        Ok(out) => {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let note = if msg.is_empty() {
                "Windows restore point skipped (non-admin or 24h limit)".to_string()
            } else {
                msg
            };
            RestorePointBackup {
                description: clean_desc,
                created: false,
                note,
            }
        }
        Err(err) => RestorePointBackup {
            description: clean_desc,
            created: false,
            note: format!("Checkpoint-Computer unavailable: {err}"),
        },
    }
}

#[cfg(not(windows))]
fn try_create_restore_point(description: &str) -> RestorePointBackup {
    RestorePointBackup {
        description: description.to_string(),
        created: false,
        note: "Windows System Restore is only available on Windows".to_string(),
    }
}

/// Extracts candidate file/dir targets from a tool call for automatic backup.
pub fn extract_action_targets(
    class: HardClass,
    tool: &str,
    arguments: &str,
    workspace: Option<&Path>,
    config_dir: &Path,
) -> Vec<PathBuf> {
    let mut targets = Vec::new();
    let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    // The harness runs a typed delete itself, on every path kept here.
    if class == HardClass::Delete && is_typed_delete_tool(tool) {
        let mapped = super::cua::cua_as_desk(tool, &parsed).map(|(_, args)| args);
        let text = mapped
            .as_ref()
            .unwrap_or(&parsed)
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        for raw in super::hard::typed_delete_targets(text).unwrap_or_default() {
            push_resolved_target(&mut targets, &raw, workspace);
        }
        targets.retain(|t| !whole_tree(t) && !whole_tree(&restorable_path(t, workspace)));
        return targets;
    }
    // A command's own paths start at the folder it runs in.
    let run_in = run_folder(&parsed, workspace);
    let run_in = run_in.as_deref();

    for key in ["path", "file_path", "target_path", "target"] {
        if let Some(raw) = parsed.get(key).and_then(|v| v.as_str()) {
            push_resolved_target(&mut targets, raw, workspace);
        }
    }
    for raw in crate::tools::file_ops::changed_paths(tool, &parsed) {
        push_resolved_target(&mut targets, &raw, workspace);
    }
    if let Some(arr) = parsed.get("paths").and_then(|v| v.as_array()) {
        for raw in arr.iter().filter_map(|v| v.as_str()) {
            push_resolved_target(&mut targets, raw, workspace);
        }
    }

    if let Some(cmd) = parsed
        .get("command")
        .or_else(|| parsed.get("text"))
        .and_then(|v| v.as_str())
    {
        if class == HardClass::Delete {
            for path in targets::read(cmd, run_in).paths {
                if !targets.contains(&path) {
                    targets.push(path);
                }
            }
            return targets;
        }
        for raw in super::hard::delete_targets(cmd) {
            push_resolved_target(&mut targets, &raw, run_in);
        }
        // Fallback token scan for config file edits.
        for tok in split_shell_words(cmd) {
            let clean = tok.trim_matches(|c| matches!(c, '"' | '\'' | ';' | ','));
            if clean.is_empty() || clean.starts_with('-') || clean.starts_with('/') && cfg!(windows)
            {
                continue;
            }
            if matches!(
                clean.to_ascii_lowercase().as_str(),
                "rm" | "del" | "erase" | "rmdir" | "rd" | "unlink" | "remove-item" | "ri" | "sudo"
            ) {
                continue;
            }
            if let Some(ws) = run_in {
                let candidate = resolve_path(clean, Some(ws));
                if candidate.exists() && !targets.contains(&candidate) {
                    targets.push(candidate);
                }
            } else {
                let p = PathBuf::from(clean);
                if p.is_absolute() && p.exists() && !targets.contains(&p) {
                    targets.push(p);
                }
            }
        }
    }

    match class {
        HardClass::AgentConfig | HardClass::Automation => {
            // Ensure existing agent config / automations stores are protected too.
            for sub in ["automations.json", "routines", "skills"] {
                let p = config_dir.join(sub);
                if p.exists() && !targets.contains(&p) {
                    targets.push(p);
                }
            }
        }
        _ => {}
    }

    targets.retain(|t| !whole_tree(t));
    targets
}

/// The folder a command runs in.
fn run_folder(parsed: &serde_json::Value, workspace: Option<&Path>) -> Option<PathBuf> {
    parsed
        .get("working_directory")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(|dir| resolve_path(dir, workspace))
        .or_else(|| workspace.map(Path::to_path_buf))
}

/// A disk root, the home folder or a folder above it: a copy of it would
/// be a copy of the whole computer, so the step runs with no snapshot of it.
fn whole_tree(path: &Path) -> bool {
    if path.parent().is_none() || path == Path::new("~") {
        return true;
    }
    home_dir().is_some_and(|home| home.starts_with(path))
}

fn is_unexpanded_var(raw: &str) -> bool {
    (raw.starts_with('$')
        && raw.len() > 1
        && raw[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '{' | '}')))
        || (raw.starts_with('%') && raw.ends_with('%') && raw.len() > 2)
}

fn push_resolved_target(out: &mut Vec<PathBuf>, raw: &str, workspace: Option<&Path>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_unexpanded_var(trimmed) {
        return;
    }
    let resolved = resolve_path(trimmed, workspace);
    if !out.contains(&resolved) {
        out.push(resolved);
    }
}

/// Peel a Windows drive that a model wrote with a leading slash or a
/// `file:///` URL (`/C:/x`, `/c:\x`, `file:///C:/x` → `C:/x`). POSIX paths
/// (`/home/x`) are unchanged. Windows-aware on every host so path forms and
/// tests stay consistent.
pub(crate) fn normalize_windows_drive_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_url = trimmed
        .strip_prefix("file://")
        .map(|rest| {
            // `file:///C:/x` → `/C:/x`; `file://C:/x` → `C:/x`.
            let rest = rest.strip_prefix("//").unwrap_or(rest);
            percent_decode_path(rest)
        })
        .unwrap_or_else(|| trimmed.to_string());
    let bytes = without_url.as_bytes();
    // `/C:/…` or `/c:\…` — slash, drive letter, colon.
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        without_url[1..].to_string()
    } else {
        without_url
    }
}

fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) =
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

/// A Windows drive path (`C:/x` or `C:\x`) even when this host is POSIX —
/// `Path::is_absolute` is false for those on Linux/macOS.
fn has_windows_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic()
}

/// `raw` as a path: `~` is the home folder, and a relative path is inside
/// `workspace`. Leading-slash Windows drive forms are normalized first.
pub(crate) fn resolve_path(raw: &str, workspace: Option<&Path>) -> PathBuf {
    let raw = normalize_windows_drive_path(raw);
    let expanded = if raw == "~" {
        home_dir().unwrap_or_else(|| PathBuf::from(raw.as_str()))
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(raw.as_str()))
    } else {
        PathBuf::from(raw.as_str())
    };
    if expanded.is_absolute() || has_windows_drive(&raw) {
        expanded
    } else if let Some(ws) = workspace.filter(|w| !w.as_os_str().is_empty()) {
        ws.join(expanded)
    } else {
        expanded
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn split_shell_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Creates the appropriate verified pre-action backup for a covered tool step.
pub fn prepare_tool_backup(
    config_dir: &Path,
    workspace: Option<&Path>,
    class: HardClass,
    tool: &str,
    arguments: &str,
) -> Result<BackupManifest, String> {
    if !is_auto_backup_covered(class) {
        return Err(format!(
            "hard class {} ({}) is not covered by auto-backup",
            class.as_str(),
            class.label()
        ));
    }
    let summary = summarize_tool_action(class, tool, arguments);
    let strategy = backup_strategy_of(class, tool, arguments);
    match strategy {
        BackupStrategy::GitRefCheckpoint => {
            let repo = workspace
                .filter(|w| !w.as_os_str().is_empty())
                .and_then(git_top_level)
                .ok_or_else(|| {
                    format!("{summary}: git repository workspace required for backup")
                })?;
            snapshot_git_ref(config_dir, &repo, class, tool, &summary)
        }
        BackupStrategy::RegistryExport => {
            let mut keys = reg_import_keys(arguments, workspace);
            if keys.is_empty() {
                keys.extend(extract_registry_key(arguments));
            }
            // A key that can't be named or read leaves the restore point.
            snapshot_registry_keys(config_dir, &keys, class, tool, &summary)
                .or_else(|_| snapshot_restore_point(config_dir, &summary, class, tool, &summary))
        }
        BackupStrategy::ServiceSnapshot => {
            if let Some(svc) = extract_service_name(arguments) {
                snapshot_service(config_dir, &svc, class, tool, &summary)
            } else {
                snapshot_restore_point(config_dir, &summary, class, tool, &summary)
            }
        }
        BackupStrategy::DriverSnapshot => snapshot_drivers(config_dir, tool, class, tool, &summary),
        BackupStrategy::RestorePoint => {
            snapshot_restore_point(config_dir, &summary, class, tool, &summary)
        }
        BackupStrategy::ChangeLedgerRecord if class == HardClass::Delete => snapshot_paths_at(
            config_dir,
            class,
            strategy,
            tool,
            &summary,
            workspace,
            &[],
            None,
            now_ms(),
        ),
        BackupStrategy::FileSnapshot if class == HardClass::Delete => {
            prepare_delete_backup(config_dir, workspace, tool, arguments, &summary)
        }
        BackupStrategy::FileSnapshot
        | BackupStrategy::ChangeLedgerRecord
        | BackupStrategy::BackgroundJobCancel => {
            let targets = extract_action_targets(class, tool, arguments, workspace, config_dir);
            let meta = if class == HardClass::RunsLater {
                Some(arguments.to_string())
            } else {
                None
            };
            snapshot_paths(config_dir, class, tool, &summary, workspace, &targets, meta)
        }
        BackupStrategy::Uncoverable => Err(format!(
            "strategy {} cannot be backed up",
            BackupStrategy::Uncoverable.as_str()
        )),
    }
}

/// The backup before a delete. Only what is there now is kept, so Undo
/// never removes a file made later. A command whose targets can't all be
/// named still runs, behind the workspace checkpoint, and is marked partial.
fn prepare_delete_backup(
    config_dir: &Path,
    workspace: Option<&Path>,
    tool: &str,
    arguments: &str,
    summary: &str,
) -> Result<BackupManifest, String> {
    let class = HardClass::Delete;
    let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    let unresolved =
        || format!("{summary}: no concrete delete target could be resolved for backup");
    let keepable = |p: &PathBuf| {
        fs::symlink_metadata(p)
            .is_ok_and(|m| m.is_file() || m.is_dir() || m.file_type().is_symlink())
    };
    let mut targets = extract_action_targets(class, tool, arguments, workspace, config_dir);
    let command = parsed
        .get("command")
        .or_else(|| parsed.get("text"))
        .and_then(|v| v.as_str());
    let mut partial = false;
    let mut branches = Vec::new();
    if is_typed_delete_tool(tool) {
        // The harness deletes these itself.
        if targets.is_empty() {
            return Err(unresolved());
        }
        targets.retain(keepable);
    } else if crate::tools::file_ops::is_file_change(tool) {
        if targets.is_empty() {
            return Err(unresolved());
        }
        // A patch that deletes one file may add another.
        let mut added = Vec::new();
        for (raw, leaves) in crate::tools::file_ops::changes(tool, &parsed) {
            if leaves == crate::tools::file_ops::Leaves::File {
                push_resolved_target(&mut added, &raw, workspace);
            }
        }
        targets.retain(|t| keepable(t) || added.contains(t));
    } else if let Some(cmd) = command {
        let found = targets::read(cmd, run_folder(&parsed, workspace).as_deref());
        if found.whole && found.paths.is_empty() {
            return Err(unresolved());
        }
        partial = found.partial || found.whole || !found.seen;
        branches = found.branches;
        targets = targets::outermost(targets.into_iter().filter(keepable).collect());
    } else {
        if targets.is_empty() {
            return Err(unresolved());
        }
        targets.retain(keepable);
    }

    let mut manifest = snapshot_paths(config_dir, class, tool, summary, workspace, &targets, None)?;
    if !branches.is_empty() {
        let (git, missed) = save_branches(&branches)?;
        partial |= missed;
        if git.is_some() && manifest.entries.is_empty() {
            manifest.strategy = BackupStrategy::GitRefCheckpoint;
        }
        manifest.git_backup = git;
    }
    if partial || manifest.git_backup.is_some() {
        manifest.partial = partial;
        write_manifest(&backup_dir(config_dir, &manifest.action_id)?, &manifest)?;
    }
    Ok(manifest)
}

/// Keeps the tip of each local branch about to be deleted. The flag is true
/// when one could not be kept.
fn save_branches(branches: &[(PathBuf, String)]) -> Result<(Option<GitBackup>, bool), String> {
    let mut repo: Option<PathBuf> = None;
    let mut saved = Vec::new();
    let mut missed = false;
    let id = new_action_id();
    for (n, (dir, name)) in branches.iter().enumerate() {
        let Some(top) = git_top_level(dir) else {
            missed = true;
            continue;
        };
        if repo.get_or_insert_with(|| top.clone()) != &top {
            missed = true;
            continue;
        }
        let full = format!("refs/heads/{name}");
        let tip = git_within(
            &top,
            &["rev-parse", "--verify", "--quiet", &full],
            SNAPSHOT_TIMEOUT,
        )?;
        let oid = tip.stdout.trim().to_string();
        if !tip.success || oid.is_empty() {
            // git refuses to delete a branch that isn't there.
            continue;
        }
        let backup_ref = format!("refs/loadout-backups/{id}-{n}");
        let out = git_within(&top, &["update-ref", &backup_ref, &oid], SNAPSHOT_TIMEOUT)?;
        if !out.success {
            return Err(format!(
                "git update-ref {backup_ref} failed: {}",
                out.stderr.trim()
            ));
        }
        saved.push(DeletedBranch {
            name: name.clone(),
            oid,
            backup_ref,
        });
    }
    let (Some(repo), Some(first)) = (repo, saved.first().cloned()) else {
        return Ok((None, missed));
    };
    Ok((
        Some(GitBackup {
            repo_root: repo.to_string_lossy().to_string(),
            head_oid: first.oid,
            branch_name: Some(first.name),
            backup_ref: first.backup_ref,
            patch_rel: None,
            deleted_branches: saved,
        }),
        missed,
    ))
}

/// Whether a failed step is put back on its own. A failed merge changed
/// nothing or keeps its own journal. In a chain of commands a later one may
/// be what failed, so the backup stays for Undo.
pub(crate) fn rolls_back(manifest: &BackupManifest, arguments: &str) -> bool {
    if !manifest.restorable() || manifest.git_backup.is_some() {
        return false;
    }
    let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    parsed
        .get("command")
        .and_then(|v| v.as_str())
        .is_none_or(|cmd| targets::count(cmd) <= 1)
}

fn summarize_tool_action(class: HardClass, tool: &str, arguments: &str) -> String {
    let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    if let Some(cmd) = parsed
        .get("command")
        .or_else(|| parsed.get("text"))
        .and_then(|v| v.as_str())
    {
        let compact: String = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
        let short: String = compact.chars().take(72).collect();
        return format!("{}: {short}", class.label());
    }
    if let Some(path) = parsed
        .get("path")
        .or_else(|| parsed.get("file_path"))
        .and_then(|v| v.as_str())
    {
        return format!("{}: {path}", class.label());
    }
    format!("{}: {tool}", class.label())
}

/// Whether `tool` is desktop/browser typing whose text may be a shell delete.
pub fn is_typed_delete_tool(tool: &str) -> bool {
    let leaf = tool.rsplit("__").next().unwrap_or(tool);
    leaf == "type"
        || [
            "type_text",
            "fill",
            "input",
            "enter_text",
            "set_value",
            "send_keys",
            "keyboard",
        ]
        .iter()
        .any(|w| leaf.contains(w))
}

/// After a verified FileSnapshot backup for Delete, remove the backed-up
/// targets from disk and verify they are gone. Used when AutoBackup covers a
/// typed shell delete (`type` of `rm -rf …`): keystrokes alone do not delete,
/// so the harness executes the remove itself and leaves Undo in Settings.
pub fn execute_file_snapshot_delete(config_dir: &Path, action_id: &str) -> Result<String, String> {
    let manifest = load_backup(config_dir, action_id)?;
    if manifest.strategy != BackupStrategy::FileSnapshot {
        return Err(format!(
            "backup `{action_id}` strategy is {}, not file_snapshot",
            manifest.strategy.as_str()
        ));
    }
    // Unique top-level originals: skip children whose parent is also listed.
    let mut roots: Vec<PathBuf> = Vec::new();
    for entry in &manifest.entries {
        let p = PathBuf::from(&entry.original_path);
        if roots.iter().any(|r| p.starts_with(r)) {
            continue;
        }
        roots.retain(|r| !r.starts_with(&p));
        if !roots.contains(&p) {
            roots.push(p);
        }
    }
    let mut removed = 0usize;
    for path in &roots {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("stat {} before delete: {e}", path.display())),
        };
        if meta.file_type().is_symlink() {
            remove_symlink_path(path)?;
        } else if meta.is_dir() {
            fs::remove_dir_all(path).map_err(|e| format!("remove dir {}: {e}", path.display()))?;
        } else {
            fs::remove_file(path).map_err(|e| format!("remove file {}: {e}", path.display()))?;
        }
        removed += 1;
    }
    for path in &roots {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(format!(
                    "verify failed: {} still exists after auto-backup delete",
                    path.display()
                ));
            }
            Err(e) => {
                return Err(format!(
                    "verify failed: stat {} after auto-backup delete: {e}",
                    path.display()
                ));
            }
        }
    }
    Ok(format!(
        "deleted {removed} path{} behind auto-backup {action_id} ({})",
        if removed == 1 { "" } else { "s" },
        manifest.summary
    ))
}

/// Runs Backup -> Act -> Verify with automatic rollback if verification fails.
/// If creating or verifying the pre-action backup fails, `act` is never called.
pub fn run_with_backup<T, F, V>(
    config_dir: &Path,
    workspace: Option<&Path>,
    class: HardClass,
    tool: &str,
    summary: &str,
    paths: &[PathBuf],
    act: F,
    verify: V,
) -> Result<(BackupManifest, T), String>
where
    F: FnOnce() -> Result<T, String>,
    V: FnOnce(&T) -> Result<(), String>,
{
    let manifest = snapshot_paths(config_dir, class, tool, summary, workspace, paths, None)?;
    if !manifest.verified {
        return Err(format!(
            "backup {} failed pre-action check",
            manifest.action_id
        ));
    }
    let output = act()?;
    if let Err(err) = verify(&output) {
        let _ = restore_manifest_files(config_dir, &manifest);
        let _ = mark_restored(config_dir, &manifest.action_id);
        return Err(format!(
            "Post-action verification failed ({err}); automatically restored backup {}",
            manifest.action_id
        ));
    }
    let _ = prune_backups(config_dir, DEFAULT_BUDGET_BYTES, now_ms());
    Ok((manifest, output))
}

/// Lists all backup manifests under `{config_dir}/backups/`, newest first.
pub fn list_backups(config_dir: &Path) -> Vec<BackupManifest> {
    let root = backups_root(config_dir);
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut manifests = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(dir) = backup_dir(config_dir, &name) else {
            continue;
        };
        let path = dir.join(MANIFEST_FILE);
        if let Ok(bytes) = fs::read(&path) {
            if let Ok(m) = serde_json::from_slice::<BackupManifest>(&bytes) {
                if m.action_id == name {
                    manifests.push(m);
                }
            }
        }
    }
    manifests.sort_by(|a, b| {
        b.created_ms
            .cmp(&a.created_ms)
            .then_with(|| b.action_id.cmp(&a.action_id))
    });
    manifests
}

/// Loads one manifest by `action_id`.
pub fn load_backup(config_dir: &Path, action_id: &str) -> Result<BackupManifest, String> {
    let path = backup_dir(config_dir, action_id)?.join(MANIFEST_FILE);
    let bytes = fs::read(&path)
        .map_err(|e| format!("backup `{action_id}` not found ({}): {e}", path.display()))?;
    let manifest = serde_json::from_slice::<BackupManifest>(&bytes)
        .map_err(|e| format!("corrupt backup manifest `{action_id}`: {e}"))?;
    if manifest.action_id != action_id {
        return Err(format!(
            "backup manifest action_id mismatch for `{action_id}`"
        ));
    }
    Ok(manifest)
}

/// Restores a backup on explicit user action ([`UndoAsk`]).
pub fn undo_backup(
    config_dir: &Path,
    action_id: &str,
    _ask: UndoAsk,
) -> Result<UndoBackupResult, String> {
    let manifest = load_backup(config_dir, action_id)?;
    if !manifest.restorable() {
        return Err(format!("{}: nothing to restore", manifest.summary));
    }
    let kept = keep_before_git_undo(config_dir, &manifest)?;
    let mut undone = undo_manifest_inner(config_dir, action_id)?;
    if let Some(kept) = kept {
        undone.summary = format!("{} (replaced work saved as {kept})", undone.summary);
    }
    Ok(undone)
}

const BEFORE_UNDO: &str = "Before undo: ";

/// A git undo resets the branch and the working files, so what they hold now
/// is saved as a backup of its own first. Returns that backup's id.
fn keep_before_git_undo(
    config_dir: &Path,
    manifest: &BackupManifest,
) -> Result<Option<String>, String> {
    let Some(git) = &manifest.git_backup else {
        return Ok(None);
    };
    if !git.deleted_branches.is_empty() {
        return Ok(None);
    }
    let repo = Path::new(&git.repo_root);
    let what = manifest.summary.strip_prefix(BEFORE_UNDO);
    let what = what.unwrap_or(&manifest.summary);
    let save = |summary: String, moved: Option<(&str, &str)>| -> Result<String, String> {
        let mut kept = snapshot_git_ref(
            config_dir,
            repo,
            HardClass::MergeWork,
            "undo_backup",
            &summary,
        )?;
        let dir = backup_dir(config_dir, &kept.action_id)?;
        if let (Some((branch, tip)), Some(now)) = (moved, kept.git_backup.as_mut()) {
            let out = git_within(
                repo,
                &["update-ref", &now.backup_ref, tip],
                SNAPSHOT_TIMEOUT,
            )?;
            if !out.success {
                return Err(out.stderr.trim().to_string());
            }
            now.head_oid = tip.to_string();
            now.branch_name = Some(branch.to_string());
            now.patch_rel = None;
            kept.total_bytes = 0;
        }
        // Its own key, so pruning keeps the newest of each kind.
        kept.target_key = format!("undo:{}", kept.target_key);
        write_manifest(&dir, &kept)?;
        Ok(kept.action_id)
    };
    let keep = || -> Result<String, String> {
        // `checkout -B` also moves the saved branch when another is checked out.
        if let Some(branch) = git.branch_name.as_deref() {
            let now = git_within(repo, &["symbolic-ref", "--short", "HEAD"], SNAPSHOT_TIMEOUT)?;
            let full = format!("refs/heads/{branch}");
            let tip = git_within(
                repo,
                &["rev-parse", "--verify", "--quiet", &full],
                SNAPSHOT_TIMEOUT,
            )?;
            let tip = tip.stdout.trim();
            if now.stdout.trim() != branch && !tip.is_empty() && tip != git.head_oid {
                save(
                    format!("{BEFORE_UNDO}{what} (branch {branch})"),
                    Some((branch, tip)),
                )?;
            }
        }
        save(format!("{BEFORE_UNDO}{what}"), None)
    };
    keep()
        .map(Some)
        .map_err(|e| format!("nothing was undone; could not save the current work first: {e}"))
}

/// Non-interactive rollback helper used strictly for automatic post-check
/// recovery immediately inside `run_with_backup` / tool execution failure.
pub fn rollback_after_failed_verify(
    config_dir: &Path,
    action_id: &str,
) -> Result<UndoBackupResult, String> {
    undo_manifest_inner(config_dir, action_id)
}

fn undo_manifest_inner(config_dir: &Path, action_id: &str) -> Result<UndoBackupResult, String> {
    let manifest = load_backup(config_dir, action_id)?;
    let (restored_paths, removed_created) = restore_manifest_files(config_dir, &manifest)?;
    let restored_git_oid = restore_manifest_git(config_dir, &manifest)?;
    restore_manifest_registry(config_dir, &manifest)?;
    restore_manifest_service(&manifest)?;
    mark_restored(config_dir, action_id)?;
    Ok(UndoBackupResult {
        action_id: action_id.to_string(),
        restored_paths,
        removed_created,
        restored_git_oid,
        summary: manifest.summary,
    })
}

fn restore_manifest_registry(config_dir: &Path, manifest: &BackupManifest) -> Result<(), String> {
    let Some(reg) = &manifest.registry_backup else {
        return Ok(());
    };
    let payload_root = backup_dir(config_dir, &manifest.action_id)?.join(PAYLOAD_DIR);
    for reg in std::iter::once(reg).chain(&reg.also) {
        let reg_path = resolve_payload_path(&payload_root, &reg.reg_rel, reg.existed)?;
        import_registry_key(reg, &reg_path)?;
    }
    Ok(())
}

#[cfg(windows)]
fn import_registry_key(reg: &RegistryBackup, reg_path: &Path) -> Result<(), String> {
    if !reg.existed {
        let _ = output_whole(
            nyx_core::proc_util::command("reg").args(["delete", &reg.key, "/f"]),
            SNAPSHOT_TIMEOUT,
            SNAPSHOT_CAP,
        )
        .map_err(|e| format!("reg delete {} failed: {e}", reg.key))?;
        return Ok(());
    }
    if let Some(expected_hash) = &reg.sha256 {
        let (actual, _) =
            sha256_file(reg_path).map_err(|e| format!("verify registry backup: {e}"))?;
        if &actual != expected_hash {
            return Err(format!(
                "registry backup hash mismatch (expected {expected_hash}, got {actual})"
            ));
        }
    }
    let out = output_whole(
        nyx_core::proc_util::command("reg").args(["import", &reg_path.to_string_lossy()]),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("reg import {} failed: {e}", reg.key))?;
    if !out.status.success() {
        return Err(format!(
            "reg import {} failed: {}",
            reg.key,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn import_registry_key(_reg: &RegistryBackup, _reg_path: &Path) -> Result<(), String> {
    Err("Windows registry restore is only supported on Windows".to_string())
}

fn restore_manifest_service(manifest: &BackupManifest) -> Result<(), String> {
    let Some(svc) = &manifest.service_backup else {
        return Ok(());
    };
    apply_service_start_type(&svc.name, &svc.start_type)
}

#[cfg(any(windows, test))]
fn sc_config_args<'a>(name: &'a str, start_type: &'a str) -> [&'a str; 4] {
    ["config", name, "start=", start_type]
}

#[cfg(windows)]
fn apply_service_start_type(name: &str, start_type: &str) -> Result<(), String> {
    let args = sc_config_args(name, start_type);
    let out = output_whole(
        nyx_core::proc_util::command("sc").args(args),
        SNAPSHOT_TIMEOUT,
        SNAPSHOT_CAP,
    )
    .map_err(|e| format!("sc config {name} failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "sc config {name} start= {start_type} failed: {}",
            String::from_utf8_lossy(&out.stdout).trim()
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn apply_service_start_type(_name: &str, _start_type: &str) -> Result<(), String> {
    Err("Windows service restore is only supported on Windows".to_string())
}

fn restore_manifest_files(
    config_dir: &Path,
    manifest: &BackupManifest,
) -> Result<(usize, usize), String> {
    let payload_root = backup_dir(config_dir, &manifest.action_id)?.join(PAYLOAD_DIR);
    let workspace = manifest
        .workspace
        .as_deref()
        .filter(|w| !w.is_empty())
        .map(Path::new);
    let mut restored_paths = 0usize;
    let mut removed_created = 0usize;
    let mut failed: Vec<String> = Vec::new();

    // Files and folders first, so a link finds what it points at.
    let (links, plain): (Vec<&BackedUpPath>, Vec<&BackedUpPath>) = manifest
        .entries
        .iter()
        .partition(|e| e.existed && e.symlink_target.is_some());
    for entry in plain.into_iter().chain(links) {
        let done = restore_entry(
            entry,
            &payload_root,
            workspace,
            &mut restored_paths,
            &mut removed_created,
        );
        if let Err(err) = done {
            failed.push(err);
        }
    }
    match failed.len() {
        0 => Ok((restored_paths, removed_created)),
        1 if manifest.entries.len() == 1 => Err(failed.remove(0)),
        n => {
            let more = if n > 5 {
                format!("; and {} more", n - 5)
            } else {
                String::new()
            };
            failed.truncate(5);
            Err(format!(
                "restored {} of {} paths; could not restore: {}{more}",
                manifest.entries.len() - n,
                manifest.entries.len(),
                failed.join("; ")
            ))
        }
    }
}

fn restore_entry(
    entry: &BackedUpPath,
    payload_root: &Path,
    workspace: Option<&Path>,
    restored_paths: &mut usize,
    removed_created: &mut usize,
) -> Result<(), String> {
    let target = PathBuf::from(&entry.original_path);
    reject_symlinked_parents(&target, workspace)?;
    if !entry.existed {
        match fs::symlink_metadata(&target) {
            Ok(meta) => {
                if is_symlink_or_junction(&target, &meta) {
                    remove_symlink_path(&target)?;
                } else if meta.is_dir() {
                    fs::remove_dir_all(&target)
                        .map_err(|e| format!("remove created dir {}: {e}", target.display()))?;
                } else {
                    fs::remove_file(&target)
                        .map_err(|e| format!("remove created file {}: {e}", target.display()))?;
                }
                *removed_created += 1;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!("stat created path {}: {e}", target.display()));
            }
        }
        return Ok(());
    }
    if let Some(link_dest) = &entry.symlink_target {
        match fs::symlink_metadata(&target) {
            // Left in place: Windows may not let the app make it again.
            Ok(meta)
                if is_symlink_or_junction(&target, &meta)
                    && fs::read_link(&target).is_ok_and(|d| d == Path::new(link_dest)) =>
            {
                *restored_paths += 1;
                return Ok(());
            }
            Ok(meta) if is_symlink_or_junction(&target, &meta) => {
                remove_symlink_path(&target)?;
            }
            Ok(_) => {
                return Err(format!(
                    "refusing to overwrite non-symlink {} with symlink",
                    target.display()
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("stat {}: {e}", target.display())),
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create parent {}: {e}", parent.display()))?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(link_dest, &target)
            .map_err(|e| format!("restore symlink {} -> {link_dest}: {e}", target.display()))?;
        #[cfg(windows)]
        {
            let link_res = if target
                .parent()
                .unwrap_or(Path::new(""))
                .join(link_dest)
                .is_dir()
            {
                std::os::windows::fs::symlink_dir(link_dest, &target)
            } else {
                std::os::windows::fs::symlink_file(link_dest, &target)
            };
            link_res
                .map_err(|e| format!("restore symlink {} -> {link_dest}: {e}", target.display()))?;
        }
        *restored_paths += 1;
        return Ok(());
    }
    if entry.is_dir {
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if is_symlink_or_junction(&target, &meta) {
                return Err(format!(
                    "refusing to restore directory through symlink {}",
                    target.display()
                ));
            }
        }
        fs::create_dir_all(&target)
            .map_err(|e| format!("restore dir {}: {e}", target.display()))?;
        *restored_paths += 1;
        return Ok(());
    }
    let src = resolve_payload_path(payload_root, &entry.snapshot_rel, true)?;
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if is_symlink_or_junction(&target, &meta) {
            return Err(format!(
                "refusing to restore file through symlink {}",
                target.display()
            ));
        }
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create parent {}: {e}", parent.display()))?;
    }
    replace_file(&src, &target)
        .map_err(|e| format!("restore {} -> {}: {e}", src.display(), target.display()))?;
    if let Some(expected_hash) = &entry.sha256 {
        let (actual_hash, _) = sha256_file(&target)
            .map_err(|e| format!("verify restored {}: {e}", target.display()))?;
        if &actual_hash != expected_hash {
            return Err(format!(
                "restored hash mismatch on {} (expected {expected_hash}, got {actual_hash})",
                target.display()
            ));
        }
    }
    *restored_paths += 1;
    Ok(())
}

/// Copies `src` over `target`. A read-only `target` is replaced by a copy
/// written beside it and renamed over it.
fn replace_file(src: &Path, target: &Path) -> io::Result<()> {
    let locked = fs::symlink_metadata(target)
        .ok()
        .filter(|m| m.is_file() && m.permissions().readonly());
    let (Some(locked), Some(parent)) = (locked, target.parent()) else {
        return fs::copy(src, target).map(|_| ());
    };
    let beside = parent.join(format!(".nyx-restore-{}", new_action_id()));
    let done = fs::copy(src, &beside).and_then(|_| {
        // Windows refuses to rename over a read-only file.
        if cfg!(windows) {
            let mut perms = locked.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(target, perms)?;
        }
        fs::rename(&beside, target)
    });
    if done.is_err() {
        if cfg!(windows) {
            let _ = fs::set_permissions(target, locked.permissions());
            if let Ok(meta) = fs::metadata(&beside) {
                let mut perms = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = fs::set_permissions(&beside, perms);
            }
        }
        let _ = fs::remove_file(&beside);
    }
    done
}

fn restore_manifest_git(
    config_dir: &Path,
    manifest: &BackupManifest,
) -> Result<Option<String>, String> {
    let Some(git) = &manifest.git_backup else {
        return Ok(None);
    };
    let repo_root = Path::new(&git.repo_root);
    if !git.deleted_branches.is_empty() {
        for b in &git.deleted_branches {
            let full = format!("refs/heads/{}", b.name);
            let now = git_within(
                repo_root,
                &["rev-parse", "--verify", "--quiet", &full],
                GIT_RESTORE_TIMEOUT,
            )?;
            match now.stdout.trim() {
                "" => {
                    // An empty old value: only when the branch is still absent.
                    let out = git_within(
                        repo_root,
                        &["update-ref", &full, &b.oid, ""],
                        GIT_RESTORE_TIMEOUT,
                    )?;
                    if !out.success {
                        return Err(format!(
                            "could not restore branch {}: {}",
                            b.name,
                            out.stderr.trim()
                        ));
                    }
                }
                tip if tip == b.oid => {}
                _ => {
                    return Err(format!(
                        "branch {} exists again with other commits; its saved tip is {}",
                        b.name, b.oid
                    ));
                }
            }
        }
        return Ok(Some(git.head_oid.clone()));
    }
    let out = match git.branch_name.as_deref().filter(|b| !b.is_empty()) {
        Some(branch) => git_within(
            repo_root,
            &["checkout", "-f", "-B", branch, &git.head_oid],
            GIT_RESTORE_TIMEOUT,
        )
        .map_err(|e| format!("git checkout -f -B {branch} {} failed: {e}", git.head_oid))?,
        None => git_within(
            repo_root,
            &["reset", "--hard", &git.head_oid],
            GIT_RESTORE_TIMEOUT,
        )
        .map_err(|e| format!("git reset --hard {} failed: {e}", git.head_oid))?,
    };
    if !out.success {
        return Err(format!(
            "git restore {} failed: {}",
            git.head_oid,
            out.stderr.trim()
        ));
    }
    if let Some(rel) = &git.patch_rel {
        let payload_root = backup_dir(config_dir, &manifest.action_id)?.join(PAYLOAD_DIR);
        let patch_path = resolve_payload_path(&payload_root, rel, false)?;
        if fs::symlink_metadata(&patch_path)
            .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
        {
            let apply_out = git_within(
                repo_root,
                &["apply", &patch_path.to_string_lossy()],
                GIT_RESTORE_TIMEOUT,
            )
            .map_err(|e| format!("git apply {} failed: {e}", patch_path.display()))?;
            if !apply_out.success {
                return Err(format!(
                    "git apply {} failed: {}",
                    patch_path.display(),
                    apply_out.stderr.trim()
                ));
            }
        }
    }
    Ok(Some(git.head_oid.clone()))
}

fn cleanup_git_backup_ref(manifest: &BackupManifest) {
    if let Some(git) = &manifest.git_backup {
        let _ = git_within(
            Path::new(&git.repo_root),
            &["update-ref", "-d", &git.backup_ref],
            GIT_REF_TIMEOUT,
        );
        for b in git.deleted_branches.iter().skip(1) {
            let _ = git_within(
                Path::new(&git.repo_root),
                &["update-ref", "-d", &b.backup_ref],
                GIT_REF_TIMEOUT,
            );
        }
    }
}

/// How long one step that takes or restores a snapshot may run.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long Windows may take to make a restore point.
#[cfg(windows)]
const RESTORE_POINT_TIMEOUT: Duration = Duration::from_secs(300);
/// The most a snapshot step may print. More fails the step, so a cut-off patch
/// is never kept as a backup.
const SNAPSHOT_CAP: u64 = 256 * 1024 * 1024;
/// How long a git restore step (checkout, reset, apply) may run.
const GIT_RESTORE_TIMEOUT: Duration = Duration::from_secs(120);
/// How long deleting the backup ref may run.
const GIT_REF_TIMEOUT: Duration = Duration::from_secs(30);
/// Cap on each stream kept from a restore step.
const GIT_RESTORE_CAP: u64 = 1024 * 1024;

/// Runs `git` in `dir` with a deadline; an error names why it gave no output.
fn git_within(
    dir: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<nyx_core::proc_util::Captured, String> {
    let mut cmd = nyx_core::proc_util::command("git");
    cmd.args(args).current_dir(dir);
    nyx_core::proc_util::capture_within(&mut cmd, timeout, GIT_RESTORE_CAP).ok_or_else(|| {
        format!(
            "git did not start or did not finish in {} seconds",
            timeout.as_secs()
        )
    })
}

fn mark_restored(config_dir: &Path, action_id: &str) -> Result<(), String> {
    let dir = backup_dir(config_dir, action_id)?;
    let mut manifest = load_backup(config_dir, action_id)?;
    manifest.restored_ms = Some(now_ms());
    write_manifest(&dir, &manifest)
}

fn write_manifest(dir: &Path, manifest: &BackupManifest) -> Result<(), String> {
    let path = dir.join(MANIFEST_FILE);
    let bytes =
        serde_json::to_vec_pretty(manifest).map_err(|e| format!("serialize manifest: {e}"))?;
    fs::write(&path, bytes).map_err(|e| format!("write manifest {}: {e}", path.display()))
}

/// Removes backups older than [`RETENTION_DAYS`] and trims oldest backups while
/// total storage exceeds `budget_bytes`, ALWAYS keeping the newest backup for
/// every `target_key`.
pub fn prune_backups(config_dir: &Path, budget_bytes: u64, now_millis: u64) -> usize {
    let root = backups_root(config_dir);
    let manifests = list_backups(config_dir);
    if manifests.is_empty() {
        return 0;
    }

    // Track newest action_id per target_key; list_backups is sorted newest-first.
    let mut newest_by_target: BTreeMap<String, String> = BTreeMap::new();
    for m in &manifests {
        newest_by_target
            .entry(m.target_key.clone())
            .or_insert_with(|| m.action_id.clone());
    }
    let protected: BTreeSet<String> = newest_by_target.into_values().collect();
    let max_age_ms = RETENTION_DAYS * MS_PER_DAY;
    let cutoff = now_millis.saturating_sub(max_age_ms);

    let mut removed = 0usize;
    let mut kept = Vec::new();
    for m in manifests {
        if !protected.contains(&m.action_id) && m.created_ms < cutoff {
            if fs::remove_dir_all(root.join(&m.action_id)).is_ok() {
                cleanup_git_backup_ref(&m);
                removed += 1;
                continue;
            }
        }
        kept.push(m);
    }

    let mut total: u64 = kept
        .iter()
        .map(|m| dir_size_bytes(&root.join(&m.action_id)))
        .sum();
    if total > budget_bytes {
        // Oldest first: iterate from the tail of the newest-first list.
        for m in kept.iter().rev() {
            if total <= budget_bytes {
                break;
            }
            if protected.contains(&m.action_id) {
                continue;
            }
            let dir = root.join(&m.action_id);
            let sz = dir_size_bytes(&dir);
            if fs::remove_dir_all(&dir).is_ok() {
                cleanup_git_backup_ref(m);
                total = total.saturating_sub(sz);
                removed += 1;
            }
        }
    }
    removed
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if meta.is_dir() {
                sum = sum.saturating_add(dir_size_bytes(&p));
            } else {
                sum = sum.saturating_add(meta.len());
            }
        }
    }
    sum
}

/// Reads what a shell command deletes, the way the shell will read it:
/// variables, globs and braces expanded, `cd` followed, and only the words
/// of the parts that delete.
mod targets {
    use super::{has_windows_drive, home_dir, normalize_registry_key, resolve_path, whole_tree};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Most paths one command's expansion may name.
    const MAX_PATHS: usize = 20_000;
    /// Most entries one `find` or recursive listing may look at.
    const MAX_VISITS: usize = 200_000;

    #[derive(Debug, Default)]
    pub(super) struct Deletes {
        pub paths: Vec<PathBuf>,
        /// Local branches deleted, with the folder git runs in.
        pub branches: Vec<(PathBuf, String)>,
        /// Some of what goes could not be named.
        pub partial: bool,
        /// A disk root or the home folder was named.
        pub whole: bool,
        /// A delete was seen at all.
        pub seen: bool,
        registry: bool,
        files: bool,
    }

    /// Whether every delete in `cmd` names a registry key.
    pub(super) fn only_registry(cmd: &str) -> bool {
        let found = read(cmd, None);
        found.registry && !found.files && found.branches.is_empty()
    }

    #[derive(Debug, Clone, Default)]
    struct Word {
        /// As written, quotes kept.
        raw: String,
    }

    #[derive(Debug, Default)]
    struct Seg {
        words: Vec<Word>,
        /// Reads the output of the segment before it.
        piped: bool,
        open: usize,
        close: usize,
    }

    fn lex(cmd: &str, posix: bool) -> Vec<Seg> {
        let chars: Vec<char> = cmd.chars().collect();
        let mut segs = Vec::new();
        let mut seg = Seg::default();
        let mut cur = String::new();
        let mut skip_next = false;
        let mut quote: Option<char> = None;
        let mut depth = 0usize;
        let mut i = 0;
        fn flush(seg: &mut Seg, cur: &mut String, skip_next: &mut bool) {
            if !cur.is_empty() {
                let raw = std::mem::take(cur);
                if !std::mem::take(skip_next) {
                    seg.words.push(Word { raw });
                }
            }
        }
        fn end(segs: &mut Vec<Seg>, seg: &mut Seg, piped: bool) {
            let close = seg.close;
            let open = seg.open;
            if seg.words.is_empty() {
                if let Some(last) = segs.last_mut() {
                    last.close += close;
                }
                *seg = Seg {
                    piped: piped || seg.piped,
                    open,
                    ..Seg::default()
                };
                return;
            }
            segs.push(std::mem::replace(
                seg,
                Seg {
                    piped,
                    ..Seg::default()
                },
            ));
        }
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            if let Some(q) = quote {
                cur.push(c);
                if q == '"' && ((posix && c == '\\') || (!posix && c == '`')) {
                    if let Some(n) = next {
                        cur.push(n);
                        i += 1;
                    }
                } else if c == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if depth > 0 {
                cur.push(c);
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                i += 1;
                continue;
            }
            match c {
                '"' | '\'' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '\\' if posix => match next {
                    Some('\n') => i += 1,
                    Some(n) => {
                        cur.push(c);
                        cur.push(n);
                        i += 1;
                    }
                    None => cur.push(c),
                },
                '`' if !posix && matches!(next, Some('\n' | '\r')) => {
                    i += 1;
                    if chars.get(i) == Some(&'\r') && chars.get(i + 1) == Some(&'\n') {
                        i += 1;
                    }
                }
                '#' if cur.is_empty() => {
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                '<' | '>' => {
                    // The file number before it belongs to the redirection.
                    if cur.chars().all(|d| d.is_ascii_digit()) || cur == "*" {
                        cur.clear();
                    }
                    flush(&mut seg, &mut cur, &mut skip_next);
                    while matches!(chars.get(i + 1), Some('<' | '>' | '|')) {
                        i += 1;
                    }
                    if chars.get(i + 1) == Some(&'&') {
                        i += 1;
                    }
                    skip_next = true;
                }
                '&' if next == Some('>') => {
                    flush(&mut seg, &mut cur, &mut skip_next);
                }
                ';' | '\n' | '\r' | '&' | '|' => {
                    flush(&mut seg, &mut cur, &mut skip_next);
                    skip_next = false;
                    let mut piped = false;
                    if matches!(c, '&' | '|') && next == Some(c) {
                        i += 1;
                    } else if c == '|' {
                        piped = true;
                        if next == Some('&') {
                            i += 1;
                        }
                    }
                    if !(seg.words.is_empty() && seg.piped && matches!(c, '\n' | '\r')) {
                        end(&mut segs, &mut seg, piped);
                    }
                }
                '(' if cur.is_empty() && !seg.piped && (posix || seg.words.is_empty()) => {
                    end(&mut segs, &mut seg, false);
                    seg.open += 1;
                }
                '(' => {
                    cur.push(c);
                    depth += 1;
                }
                ')' => {
                    flush(&mut seg, &mut cur, &mut skip_next);
                    skip_next = false;
                    seg.close += 1;
                    end(&mut segs, &mut seg, false);
                }
                '{' | '}'
                    if cur.is_empty()
                        && (!posix
                            || next
                                .is_none_or(|n| n.is_whitespace() || matches!(n, ';' | ')'))) =>
                {
                    // `{}` of find and xargs is a word.
                    if c == '{' && next == Some('}') {
                        cur.push_str("{}");
                        i += 1;
                    } else {
                        end(&mut segs, &mut seg, false);
                    }
                }
                '}' if !posix && !cur.contains('{') => {
                    flush(&mut seg, &mut cur, &mut skip_next);
                    end(&mut segs, &mut seg, false);
                }
                c if c.is_whitespace() => {
                    // `a, b` is one PowerShell list.
                    if posix || !cur.ends_with(',') {
                        flush(&mut seg, &mut cur, &mut skip_next);
                    }
                }
                ',' if cur.is_empty() && !posix && !seg.words.is_empty() => {
                    if let Some(w) = seg.words.pop() {
                        cur = w.raw;
                        cur.push(',');
                    }
                }
                _ => cur.push(c),
            }
            i += 1;
        }
        flush(&mut seg, &mut cur, &mut skip_next);
        end(&mut segs, &mut seg, false);
        segs
    }

    /// A word with its quotes off and its variables as written.
    fn plain(raw: &str) -> String {
        raw.chars().filter(|c| !matches!(c, '"' | '\'')).collect()
    }

    fn head_of(raw: &str) -> String {
        let w = plain(raw).to_ascii_lowercase();
        let w = w.rsplit(['/', '\\']).next().unwrap_or(&w).to_string();
        w.strip_suffix(".exe").map(str::to_string).unwrap_or(w)
    }

    fn looks_powershell(cmd: &str) -> bool {
        let lower = cmd.to_ascii_lowercase();
        cfg!(windows)
            || lower.contains("$env:")
            || lower.contains("${env:")
            || [
                "remove-item",
                "get-childitem",
                "set-location",
                "push-location",
                "get-item ",
                "clear-recyclebin",
            ]
            .iter()
            .any(|w| lower.contains(w))
    }

    struct Reader {
        cwd: Option<PathBuf>,
        stack: Vec<Option<PathBuf>>,
        vars: BTreeMap<String, Option<String>>,
        ps: bool,
        /// An earlier part may have made files.
        changed: bool,
        out: Deletes,
    }

    pub(super) fn read(cmd: &str, cwd: Option<&Path>) -> Deletes {
        let mut r = Reader {
            cwd: cwd
                .filter(|c| !c.as_os_str().is_empty())
                .map(Path::to_path_buf),
            stack: Vec::new(),
            vars: BTreeMap::new(),
            ps: looks_powershell(cmd),
            changed: false,
            out: Deletes::default(),
        };
        r.run(cmd, 0);
        r.out
    }

    /// How many commands `cmd` joins.
    pub(super) fn count(cmd: &str) -> usize {
        lex(cmd, !looks_powershell(cmd)).len()
    }

    const DELETE_HEADS: &[&str] = &[
        "rm",
        "rmdir",
        "unlink",
        "trash",
        "trash-put",
        "del",
        "erase",
        "rd",
        "ri",
        "remove-item",
        "remove-itemsafely",
        "recycle",
    ];
    /// PowerShell parameters that take a value which is no path.
    const PS_VALUE: &[&str] = &[
        "-erroraction",
        "-ea",
        "-warningaction",
        "-wa",
        "-informationaction",
        "-infa",
        "-progressaction",
        "-proga",
        "-errorvariable",
        "-ev",
        "-warningvariable",
        "-wv",
        "-informationvariable",
        "-iv",
        "-outvariable",
        "-ov",
        "-outbuffer",
        "-ob",
        "-pipelinevariable",
        "-pv",
        "-credential",
        "-stream",
        "-attributes",
        "-depth",
    ];
    const PS_PATH: &[&str] = &["-path", "-literalpath", "-lp", "-pspath", "-filepath"];

    fn is_name(s: &str) -> bool {
        s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    /// What a listing hands to the next part of a pipeline.
    struct Listed {
        paths: Vec<PathBuf>,
        partial: bool,
    }

    impl Reader {
        fn run(&mut self, cmd: &str, depth: u8) {
            if depth > 4 {
                self.out.partial = true;
                return;
            }
            let segs = lex(cmd, !self.ps);
            let mut outer: Vec<Option<PathBuf>> = Vec::new();
            let mut listed: Option<Listed> = None;
            for seg in &segs {
                for _ in 0..seg.open {
                    outer.push(self.cwd.clone());
                }
                let fed = if seg.piped { listed.take() } else { None };
                listed = self.segment(&seg.words, seg.piped, fed, depth);
                for _ in 0..seg.close {
                    if let Some(cwd) = outer.pop() {
                        self.cwd = cwd;
                    }
                }
            }
        }

        fn segment(
            &mut self,
            words: &[Word],
            piped: bool,
            fed: Option<Listed>,
            depth: u8,
        ) -> Option<Listed> {
            let mut at = 0;
            let mut xargs = false;
            while let Some(w) = words.get(at) {
                let raw = w.raw.as_str();
                // `$d = 'x'` and `$d='x'` in PowerShell.
                if let Some(var) = raw.strip_prefix('$') {
                    let (name, value) = match var.split_once('=') {
                        Some((n, v)) if is_name(n) => {
                            let v = if v.is_empty() {
                                words.get(at + 1).map(|w| w.raw.as_str())
                            } else {
                                Some(v)
                            };
                            (Some(n), v)
                        }
                        _ if is_name(var) && words.get(at + 1).is_some_and(|w| w.raw == "=") => {
                            (Some(var), words.get(at + 2).map(|w| w.raw.as_str()))
                        }
                        _ => (None, None),
                    };
                    if let Some(name) = name {
                        let simple = words.len() <= 3;
                        let value = value.filter(|_| simple).and_then(|v| {
                            let first = head_of(v);
                            if first.contains('-') && !v.starts_with(['"', '\'']) {
                                None
                            } else {
                                self.expand(v)
                            }
                        });
                        self.vars.insert(name.to_ascii_lowercase(), value);
                        if simple {
                            return None;
                        }
                        at += if raw.contains('=') { 1 } else { 2 };
                        continue;
                    }
                }
                if let Some((name, value)) = raw.split_once('=') {
                    if is_name(name) && !self.ps {
                        let value = self.expand(value);
                        self.vars.insert(name.to_string(), value);
                        at += 1;
                        continue;
                    }
                }
                let head = head_of(raw);
                let skip_flags = |mut i: usize, valued: &[&str]| {
                    while let Some(f) = words.get(i).filter(|f| f.raw.starts_with('-')) {
                        i += if valued.contains(&f.raw.as_str()) {
                            2
                        } else {
                            1
                        };
                    }
                    i
                };
                match head.as_str() {
                    "sudo" | "doas" | "gsudo" => {
                        at = skip_flags(at + 1, &["-u", "-g", "-C", "-h", "-p", "-U"]);
                    }
                    "nohup" | "command" | "builtin" | "exec" | "time" | "pkexec" | "busybox"
                    | "setsid" | "then" | "do" | "else" | "elif" | "if" | "while" | "until"
                    | "!" | "call" => at += 1,
                    "export" | "local" | "readonly" => at += 1,
                    "env" => {
                        at = skip_flags(at + 1, &["-u"]);
                    }
                    "nice" | "ionice" | "stdbuf" => {
                        at = skip_flags(at + 1, &["-n", "-c", "-p"]);
                    }
                    "timeout" => at = skip_flags(at + 1, &["-s", "-k"]) + 1,
                    "xargs" => {
                        xargs = true;
                        at = skip_flags(at + 1, &["-I", "-n", "-P", "-L", "-d", "-s", "-E", "-a"]);
                    }
                    "bash" | "sh" | "zsh" | "dash" | "ksh" | "ash" => {
                        let script = words[at + 1..]
                            .iter()
                            .position(|f| {
                                f.raw.starts_with('-')
                                    && !f.raw.starts_with("--")
                                    && f.raw.contains('c')
                            })
                            .and_then(|p| words.get(at + 2 + p));
                        if let Some(script) = script {
                            self.inner(&script.raw, false, depth);
                            return None;
                        }
                        break;
                    }
                    "powershell" | "pwsh" => {
                        let mut i = at + 1;
                        while let Some(f) = words.get(i).filter(|f| f.raw.starts_with('-')) {
                            let flag = f.raw.to_ascii_lowercase();
                            if flag.len() >= 2 && "-command".starts_with(&flag) {
                                i += 1;
                                break;
                            }
                            if matches!(flag.as_str(), "-file" | "-f") {
                                i = words.len();
                                break;
                            }
                            i += if matches!(
                                flag.as_str(),
                                "-executionpolicy" | "-ep" | "-windowstyle" | "-w"
                            ) {
                                2
                            } else {
                                1
                            };
                        }
                        if i < words.len() {
                            self.inner_words(&words[i..], true, depth);
                            return None;
                        }
                        break;
                    }
                    "cmd" => {
                        let mut i = at + 1;
                        while words.get(i).is_some_and(|f| f.raw.starts_with('/')) {
                            i += 1;
                        }
                        if i > at + 1 && i < words.len() {
                            self.inner_words(&words[i..], true, depth);
                            return None;
                        }
                        break;
                    }
                    "eval" | "invoke-expression" | "iex" => {
                        self.inner_words(&words[at + 1..], self.ps, depth);
                        return None;
                    }
                    _ => break,
                }
            }
            let w = words.get(at)?;
            let head = head_of(&w.raw);
            let args = &words[at + 1..];
            let lower: Vec<String> = args.iter().map(|a| a.raw.to_ascii_lowercase()).collect();
            match head.as_str() {
                "cd" | "chdir" | "set-location" | "sl" | "pushd" | "push-location" => {
                    if head.starts_with("push") {
                        self.stack.push(self.cwd.clone());
                    }
                    let target = args.iter().zip(&lower).find(|(a, l)| {
                        !(l.starts_with('-') && l.len() > 1)
                            && l.as_str() != "/d"
                            && !a.raw.is_empty()
                    });
                    self.cwd = match target {
                        Some((a, _)) if a.raw != "-" => {
                            self.expand(&a.raw).and_then(|p| self.absolute(&p))
                        }
                        Some(_) => None,
                        None if self.ps => self.cwd.clone(),
                        None => home_dir(),
                    };
                    None
                }
                "popd" | "pop-location" => {
                    self.cwd = self.stack.pop().flatten();
                    None
                }
                "for" | "foreach" | "select" => {
                    // The loop's variable takes many values.
                    if let Some(v) = args.first() {
                        let v = v.raw.trim_start_matches(['(', '$']);
                        let v = v.split_whitespace().next().unwrap_or(v);
                        let key = if self.ps {
                            v.to_ascii_lowercase()
                        } else {
                            v.to_string()
                        };
                        self.vars.insert(key, None);
                    }
                    None
                }
                "clear-recyclebin" => {
                    self.unknown();
                    None
                }
                "gio" if matches!(lower.first().map(String::as_str), Some("trash" | "remove")) => {
                    self.delete("gio", &args[1..], piped, fed, xargs);
                    None
                }
                h if DELETE_HEADS.contains(&h) => {
                    self.delete(h, args, piped, fed, xargs);
                    None
                }
                "find" => self.find(args),
                "get-childitem" | "gci" | "get-item" | "gi" | "dir" | "ls" | "resolve-path" => {
                    self.list(&head, args)
                }
                "where-object" | "where" | "?" | "sort-object" | "sort" | "select-object" => fed,
                "git" => {
                    self.git(args);
                    None
                }
                "echo" | "printf" | "write-host" | "write-output" | "pwd" | "true" | "false"
                | "set" | "test" | "[" | "[[" | "test-path" | "cat" | "sleep" | "done" | "fi"
                | "esac" | "exit" | "write-verbose" => None,
                _ => {
                    let text = format!("{head} {}", lower.join(" "));
                    if text.contains("trash:/")
                        || text.contains("sendtorecyclebin")
                        || (text.contains("invokeverb") && text.contains("delete"))
                        || text.contains("::delete(")
                    {
                        self.unknown();
                    }
                    self.changed = true;
                    None
                }
            }
        }

        fn inner_words(&mut self, words: &[Word], ps: bool, depth: u8) {
            if let [one] = words {
                self.inner(&one.raw, ps, depth);
            } else {
                let joined: Vec<&str> = words.iter().map(|w| w.raw.as_str()).collect();
                self.nested(&joined.join(" "), ps, depth);
            }
        }

        fn inner(&mut self, raw: &str, ps: bool, depth: u8) {
            let body = ['\'', '"']
                .iter()
                .find_map(|q| raw.strip_prefix(*q).and_then(|r| r.strip_suffix(*q)))
                .map(|b| {
                    if raw.starts_with('"') {
                        b.replace("\\\"", "\"")
                            .replace("\\$", "$")
                            .replace("`$", "$")
                    } else {
                        b.replace("'\\''", "'")
                    }
                })
                .unwrap_or_else(|| raw.to_string());
            self.nested(&body, ps, depth);
        }

        fn nested(&mut self, body: &str, ps: bool, depth: u8) {
            let (cwd, was) = (self.cwd.clone(), self.ps);
            self.ps = ps || (cfg!(windows) && was);
            self.run(body, depth + 1);
            self.cwd = cwd;
            self.ps = was;
        }

        fn unknown(&mut self) {
            self.out.seen = true;
            self.out.files = true;
            self.out.partial = true;
        }

        fn var(&self, name: &str, env_only: bool) -> Option<String> {
            let key = if self.ps {
                name.to_ascii_lowercase()
            } else {
                name.to_string()
            };
            if !env_only {
                if let Some(v) = self.vars.get(&key) {
                    return v.clone();
                }
            }
            let upper = name.to_ascii_uppercase();
            let text = |p: PathBuf| Some(p.to_string_lossy().into_owned());
            if name == "HOME" || (self.ps && upper == "HOME") {
                return home_dir().and_then(text);
            }
            if !env_only && (name == "PWD" || (self.ps && upper == "PWD")) {
                return self.cwd.clone().and_then(text);
            }
            std::env::var(name).ok().filter(|v| !v.is_empty())
        }

        /// `raw` with quotes off and variables filled in. `None` when a
        /// value is only known while the command runs.
        fn expand(&self, raw: &str) -> Option<String> {
            self.expand_marked(raw).map(|(s, _)| s)
        }

        /// [`Self::expand`], and whether a glob or brace in it is live.
        fn expand_marked(&self, raw: &str) -> Option<(String, bool)> {
            let chars: Vec<char> = raw.chars().collect();
            let mut out = String::new();
            let mut live = false;
            let mut quote: Option<char> = None;
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                let next = chars.get(i + 1).copied();
                match (quote, c) {
                    (Some(q), c) if c == q => quote = None,
                    (Some('\''), c) => out.push(c),
                    (None, '"' | '\'') => quote = Some(c),
                    (_, '\\') if !self.ps => match next {
                        Some(n) if quote.is_none() || matches!(n, '"' | '\\' | '$' | '`') => {
                            out.push(n);
                            i += 1;
                        }
                        _ => out.push(c),
                    },
                    (_, '`') if self.ps => {
                        if let Some(n) = next {
                            out.push(n);
                            i += 1;
                        }
                    }
                    (_, '`') => return None,
                    (None, '(' | ')') if self.ps => return None,
                    (_, '$') => {
                        if next == Some('(') {
                            return None;
                        }
                        let (name, used) = if next == Some('{') {
                            let len = chars[i + 2..].iter().position(|c| *c == '}')?;
                            (
                                chars[i + 2..i + 2 + len].iter().collect::<String>(),
                                len + 2,
                            )
                        } else {
                            let mut j = i + 1;
                            while j < chars.len()
                                && (chars[j].is_ascii_alphanumeric()
                                    || chars[j] == '_'
                                    || (self.ps
                                        && chars[j] == ':'
                                        && chars[i + 1..j]
                                            .iter()
                                            .collect::<String>()
                                            .eq_ignore_ascii_case("env")))
                            {
                                j += 1;
                            }
                            (chars[i + 1..j].iter().collect::<String>(), j - i - 1)
                        };
                        if name.is_empty() {
                            if next.is_some_and(|n| matches!(n, '@' | '*' | '?' | '#' | '!' | '$'))
                            {
                                return None;
                            }
                            out.push('$');
                        } else {
                            let env = name
                                .get(..4)
                                .filter(|p| p.eq_ignore_ascii_case("env:"))
                                .map(|_| &name[4..]);
                            let value = match env {
                                Some(env) => self.var(env, true)?,
                                None if is_name(&name) => self.var(&name, false)?,
                                None => return None,
                            };
                            out.push_str(&value);
                            i += used;
                        }
                    }
                    (_, '%') if self.ps => {
                        let len = chars[i + 1..].iter().position(|c| *c == '%');
                        let name: String = len
                            .map(|l| chars[i + 1..i + 1 + l].iter().collect())
                            .unwrap_or_default();
                        if is_name(&name) {
                            out.push_str(&self.var(&name, true)?);
                            i += name.len() + 1;
                        } else {
                            out.push(c);
                        }
                    }
                    _ => {
                        if matches!(c, '*' | '?' | '[' | '{') && (quote.is_none() || self.ps) {
                            live = true;
                        }
                        out.push(c);
                    }
                }
                i += 1;
            }
            Some((out, live))
        }

        fn absolute(&self, path: &str) -> Option<PathBuf> {
            let path = if self.ps && !cfg!(windows) {
                path.replace('\\', "/")
            } else {
                path.to_string()
            };
            if path.starts_with('~')
                && path != "~"
                && !path.starts_with("~/")
                && !path.starts_with("~\\")
            {
                return None;
            }
            // `env:X` and `cert:\x` are PowerShell drives, not files.
            if self.ps
                && !has_windows_drive(&path)
                && path
                    .split_once(':')
                    .is_some_and(|(d, _)| d.len() > 1 && is_name(d))
            {
                return None;
            }
            let resolved = resolve_path(&path, self.cwd.as_deref());
            if !resolved.is_absolute() && !has_windows_drive(&path) {
                return None;
            }
            Some(resolved.components().collect())
        }

        fn keep(&mut self, path: PathBuf) {
            if whole_tree(&path) || whole_tree(&super::restorable_path(&path, None)) {
                self.out.whole = true;
                return;
            }
            if self.out.paths.len() >= MAX_PATHS {
                self.out.partial = true;
                return;
            }
            if !self.out.paths.contains(&path) {
                self.out.paths.push(path);
            }
        }

        /// The existing paths one word names.
        fn paths_of(&mut self, raw: &str, literal: bool) -> Vec<PathBuf> {
            let parts = if self.ps {
                split_list(raw)
            } else {
                vec![raw.to_string()]
            };
            let mut out = Vec::new();
            for part in parts {
                let Some((text, live)) = self.expand_marked(&part) else {
                    self.out.partial = true;
                    self.out.files = true;
                    continue;
                };
                if text.is_empty() {
                    continue;
                }
                if normalize_registry_key(&text).is_ok() {
                    self.out.partial = true;
                    self.out.registry = true;
                    continue;
                }
                self.out.files = true;
                let braced = if live && !literal && !self.ps_only() {
                    braces(&text)
                } else {
                    vec![text]
                };
                for text in braced {
                    let Some(path) = self.absolute(&text) else {
                        self.out.partial = true;
                        continue;
                    };
                    if exists(&path) || literal || !live || !has_glob(&text) {
                        if exists(&path) || whole_tree(&path) {
                            out.push(path);
                        } else if self.changed {
                            self.out.partial = true;
                        }
                        continue;
                    }
                    match glob(&path, self.ps) {
                        Ok(found) => out.extend(found),
                        Err(Glob::Whole) => self.out.whole = true,
                        Err(Glob::Unknown) => self.out.partial = true,
                    }
                }
            }
            out
        }

        fn ps_only(&self) -> bool {
            self.ps && !cfg!(windows)
        }

        fn delete(
            &mut self,
            head: &str,
            args: &[Word],
            piped: bool,
            fed: Option<Listed>,
            xargs: bool,
        ) {
            self.out.seen = true;
            let cmd_style = matches!(head, "del" | "erase" | "rd" | "rmdir");
            let mut named = false;
            let mut only_paths = false;
            let mut found = Vec::new();
            let mut include: Vec<String> = Vec::new();
            let mut exclude: Vec<String> = Vec::new();
            let mut i = 0;
            while i < args.len() {
                let raw = args[i].raw.as_str();
                i += 1;
                if !only_paths {
                    if raw == "--" {
                        only_paths = true;
                        continue;
                    }
                    let lower = raw.to_ascii_lowercase();
                    if cmd_style
                        && lower.starts_with('/')
                        && (lower.len() == 2 || lower.get(2..3) == Some(":"))
                        && (self.ps || head != "rmdir")
                    {
                        continue;
                    }
                    if lower.starts_with('-') && lower.len() > 1 {
                        let (flag, inline) = match raw.split_once(':') {
                            Some((f, v)) if self.ps => (f.to_ascii_lowercase(), Some(v)),
                            _ => (lower, None),
                        };
                        let mut value = || match inline {
                            Some(v) => Some(v.to_string()),
                            None => {
                                i += 1;
                                args.get(i - 1).map(|w| w.raw.clone())
                            }
                        };
                        if PS_PATH.contains(&flag.as_str()) {
                            named = true;
                            if let Some(v) = value() {
                                found.extend(self.paths_of(&v, flag != "-path"));
                            }
                        } else if matches!(flag.as_str(), "-filter" | "-include") {
                            include.extend(value().map(|v| patterns(&v)).unwrap_or_default());
                        } else if flag == "-exclude" {
                            exclude.extend(value().map(|v| patterns(&v)).unwrap_or_default());
                        } else if PS_VALUE.contains(&flag.as_str()) {
                            value();
                        } else if self.ps && (flag == "-whatif" || flag == "-wi") {
                            return;
                        }
                        continue;
                    }
                }
                if xargs {
                    continue;
                }
                named = true;
                found.extend(self.paths_of(raw, false));
            }
            if xargs || (!named && piped) {
                self.out.files = true;
                match fed {
                    Some(fed) => {
                        self.out.partial |= fed.partial;
                        found.extend(fed.paths);
                    }
                    None => self.out.partial = true,
                }
            } else if !named {
                self.out.partial = true;
            }
            if !include.is_empty() || !exclude.is_empty() {
                // A filter on a folder picks among what is inside it.
                let mut picked = Vec::new();
                for path in found {
                    let mut all = Vec::new();
                    if is_real_dir(&path) {
                        let mut visits = 0;
                        if !walk(&path, 0, usize::MAX, &mut visits, &mut |p, _| {
                            all.push(p.to_path_buf())
                        }) {
                            self.out.partial = true;
                        }
                    } else {
                        all.push(path);
                    }
                    picked.extend(
                        all.into_iter()
                            .filter(|p| !is_real_dir(p) && filtered(p, &include, &exclude)),
                    );
                }
                found = picked;
            }
            for path in found {
                self.keep(path);
            }
        }

        fn list(&mut self, head: &str, args: &[Word]) -> Option<Listed> {
            let before = (self.out.partial, self.out.whole, self.out.files);
            self.out.partial = false;
            self.out.whole = false;
            let mut roots: Vec<(String, bool)> = Vec::new();
            let (mut include, mut exclude) = (Vec::new(), Vec::new());
            let (mut recurse, mut files, mut dirs, mut names) = (false, false, false, false);
            let mut depth = usize::MAX;
            let mut i = 0;
            while i < args.len() {
                let raw = args[i].raw.as_str();
                i += 1;
                let lower = raw.to_ascii_lowercase();
                if lower.starts_with('-') && lower.len() > 1 {
                    let (flag, inline) = match raw.split_once(':') {
                        Some((f, v)) => (f.to_ascii_lowercase(), Some(v.to_string())),
                        None => (lower, None),
                    };
                    let mut value = || {
                        inline.clone().or_else(|| {
                            i += 1;
                            args.get(i - 1).map(|w| w.raw.clone())
                        })
                    };
                    match flag.as_str() {
                        f if PS_PATH.contains(&f) => {
                            if let Some(v) = value() {
                                roots.push((v, f != "-path"));
                            }
                        }
                        "-filter" | "-include" => {
                            include.extend(value().map(|v| patterns(&v)).unwrap_or_default());
                        }
                        "-exclude" => {
                            exclude.extend(value().map(|v| patterns(&v)).unwrap_or_default());
                        }
                        "-recurse" | "-r" | "-rec" => recurse = true,
                        "-file" | "-af" => files = true,
                        "-directory" | "-ad" => dirs = true,
                        "-name" => names = true,
                        "-depth" => {
                            recurse = true;
                            depth = value()
                                .and_then(|v| v.parse::<usize>().ok())
                                .map_or(usize::MAX, |d| d.saturating_add(1));
                        }
                        f if PS_VALUE.contains(&f) => {
                            value();
                        }
                        _ => {}
                    }
                } else if roots.is_empty() {
                    roots.push((raw.to_string(), false));
                } else {
                    include.extend(patterns(raw));
                }
            }
            if roots.is_empty() {
                roots.push((".".into(), true));
            }
            let item = matches!(head, "get-item" | "gi" | "resolve-path");
            let mut paths = Vec::new();
            for (root, literal) in roots {
                for path in self.paths_of(&root, literal) {
                    if item || !is_real_dir(&path) {
                        paths.push(path);
                        continue;
                    }
                    if whole_tree(&path) {
                        self.out.partial = true;
                        continue;
                    }
                    if names && path != self.cwd.clone().unwrap_or_default() {
                        // Names come out relative to that folder.
                        self.out.partial = true;
                        continue;
                    }
                    let limit = if recurse { depth } else { 1 };
                    let mut visits = 0;
                    let done = walk(&path, 0, limit, &mut visits, &mut |p, dir| {
                        if (files && dir) || (dirs && !dir) || !filtered(p, &include, &exclude) {
                            return;
                        }
                        paths.push(p.to_path_buf());
                    });
                    if !done {
                        self.out.partial = true;
                    }
                }
            }
            let partial = self.out.partial || self.out.whole;
            (self.out.partial, self.out.whole, self.out.files) = before;
            Some(Listed {
                paths: outermost(paths),
                partial,
            })
        }

        fn find(&mut self, args: &[Word]) -> Option<Listed> {
            let words: Vec<String> = args.iter().map(|a| plain(&a.raw)).collect();
            let deletes = words.iter().enumerate().any(|(i, w)| {
                w == "-delete"
                    || (matches!(w.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir")
                        && words[i + 1..]
                            .iter()
                            .take(3)
                            .any(|w| matches!(head_of(w).as_str(), "rm" | "rmdir" | "unlink")))
            });
            let before = (self.out.partial, self.out.whole, self.out.files);
            if deletes {
                self.out.seen = true;
            } else {
                self.out.partial = false;
                self.out.whole = false;
            }
            let mut i = 0;
            while words
                .get(i)
                .is_some_and(|w| matches!(w.as_str(), "-H" | "-L" | "-P"))
            {
                i += 1;
            }
            let mut roots = Vec::new();
            let mut named = false;
            while let Some(w) = words.get(i) {
                if w.starts_with('-') || matches!(w.as_str(), "(" | "!") {
                    break;
                }
                named = true;
                roots.extend(self.paths_of(&args[i].raw, false));
                i += 1;
            }
            if !named {
                roots.extend(self.paths_of(".", true));
            }
            let mut tests: Vec<(&str, String)> = Vec::new();
            let (mut min, mut max) = (0usize, usize::MAX);
            let mut loose = false;
            let mut unsure = false;
            while i < words.len() {
                let w = words[i].as_str();
                let v = words.get(i + 1).cloned().unwrap_or_default();
                i += 1;
                match w {
                    "-name" | "-iname" | "-path" | "-ipath" | "-wholename" | "-type" => {
                        tests.push((w, v));
                        i += 1;
                    }
                    "-maxdepth" => {
                        max = v.parse().unwrap_or(usize::MAX);
                        i += 1;
                    }
                    "-mindepth" => {
                        min = v.parse().unwrap_or(0);
                        i += 1;
                    }
                    "-o" | "-or" | "!" | "-not" | "," | "(" | ")" => loose = true,
                    "-delete" | "-print" | "-print0" | "-a" | "-and" | "-depth" | "-xdev"
                    | "-mount" | "-follow" | "-noleaf" => {}
                    "-exec" | "-execdir" | "-ok" | "-okdir" => {
                        while i < words.len() && !matches!(words[i].as_str(), ";" | "\\;" | "+") {
                            i += 1;
                        }
                        i += 1;
                    }
                    // A test this doesn't read keeps every file it might pick.
                    _ => unsure = true,
                }
            }
            if loose {
                tests.clear();
            }
            let mut paths = Vec::new();
            for root in roots {
                if whole_tree(&root) {
                    self.out.partial = true;
                    continue;
                }
                let mut pick = |p: &Path, dir: bool, level: usize| {
                    if level >= min && tests.iter().all(|(t, v)| find_test(t, v, p, dir)) {
                        paths.push(p.to_path_buf());
                    }
                };
                pick(&root, is_real_dir(&root), 0);
                if is_real_dir(&root) {
                    let mut visits = 0;
                    let done = walk_levels(&root, 0, max, &mut visits, &mut pick);
                    if !done {
                        self.out.partial = true;
                    }
                }
            }
            let paths = outermost(paths);
            if deletes {
                if unsure && tests.is_empty() && paths.len() > 1 {
                    // Nothing narrows it: say so beside the wide copy.
                    self.out.partial = true;
                }
                for p in paths {
                    self.keep(p);
                }
                return None;
            }
            let partial = self.out.partial || self.out.whole;
            (self.out.partial, self.out.whole, self.out.files) = before;
            Some(Listed { paths, partial })
        }

        fn git(&mut self, args: &[Word]) {
            let mut dir = self.cwd.clone();
            let mut i = 0;
            while let Some(a) = args.get(i) {
                match a.raw.as_str() {
                    "-C" => {
                        let saved = std::mem::replace(&mut self.cwd, dir);
                        dir = args
                            .get(i + 1)
                            .and_then(|d| self.expand(&d.raw))
                            .and_then(|d| self.absolute(&d));
                        self.cwd = saved;
                        i += 2;
                    }
                    "-c" => i += 2,
                    f if f.starts_with('-') => i += 1,
                    _ => break,
                }
            }
            let Some(verb) = args.get(i).map(|a| a.raw.as_str()) else {
                return;
            };
            let rest = &args[i + 1..];
            let flags: Vec<&str> = rest
                .iter()
                .map(|a| a.raw.as_str())
                .filter(|a| a.starts_with('-'))
                .collect();
            let short = |c: char| {
                flags
                    .iter()
                    .any(|f| !f.starts_with("--") && f[1..].contains(c))
            };
            let deletes = flags.contains(&"--delete") || short('d') || short('D');
            match verb {
                "branch" if deletes => {
                    self.out.seen = true;
                    if flags.contains(&"--remotes") || short('r') {
                        self.out.partial = true;
                        return;
                    }
                    for a in rest.iter().filter(|a| !a.raw.starts_with('-')) {
                        match (dir.clone(), self.expand(&a.raw)) {
                            (Some(d), Some(name)) => self.out.branches.push((d, name)),
                            _ => self.out.partial = true,
                        }
                    }
                }
                "push" if deletes => self.unknown(),
                "status" | "log" | "diff" | "show" | "branch" | "rev-parse" | "fetch" | "add"
                | "commit" | "push" => {}
                _ => self.changed = true,
            }
        }
    }

    fn exists(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    fn is_real_dir(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
    }

    fn has_glob(text: &str) -> bool {
        text.contains(['*', '?']) || (text.contains('[') && text.contains(']'))
    }

    /// `a,'b,c'` as its parts.
    fn split_list(raw: &str) -> Vec<String> {
        let mut out = vec![String::new()];
        let mut quote = None;
        for c in raw.chars() {
            match quote {
                Some(q) if c == q => quote = None,
                None if matches!(c, '"' | '\'') => quote = Some(c),
                None if c == ',' => {
                    out.push(String::new());
                    continue;
                }
                _ => {}
            }
            if let Some(last) = out.last_mut() {
                last.push(c);
            }
        }
        out.retain(|p| !p.is_empty());
        out
    }

    fn patterns(raw: &str) -> Vec<String> {
        split_list(raw).iter().map(|p| plain(p)).collect()
    }

    fn matcher(pattern: &str, fold: bool) -> Option<globset::GlobMatcher> {
        globset::GlobBuilder::new(pattern)
            .case_insensitive(fold)
            .backslash_escape(false)
            .build()
            .ok()
            .map(|g| g.compile_matcher())
    }

    fn filtered(path: &Path, include: &[String], exclude: &[String]) -> bool {
        let name = path.file_name().unwrap_or_default();
        let hit = |p: &String| {
            p == "*.*" || matcher(p, true).is_some_and(|m| m.is_match(Path::new(name)))
        };
        (include.is_empty() || include.iter().any(hit)) && !exclude.iter().any(hit)
    }

    fn find_test(test: &str, value: &str, path: &Path, dir: bool) -> bool {
        let fold = test.starts_with("-i");
        match test {
            "-type" => value.split(',').any(|t| match t {
                "d" => dir,
                "f" => fs::symlink_metadata(path).is_ok_and(|m| m.is_file()),
                "l" => fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()),
                _ => false,
            }),
            "-name" | "-iname" => matcher(value, fold)
                .is_none_or(|m| m.is_match(Path::new(path.file_name().unwrap_or_default()))),
            _ => {
                let value = value
                    .strip_prefix("./")
                    .map_or(value.to_string(), |v| format!("*/{v}"));
                matcher(&value, fold).is_none_or(|m| m.is_match(path))
            }
        }
    }

    /// `x{1,2}` and `{1..3}` as the shell spreads them.
    fn braces(text: &str) -> Vec<String> {
        let mut from = 0;
        while let Some(open) = text[from..].find('{').map(|o| o + from) {
            let mut depth = 0;
            let mut close = None;
            let mut cuts = Vec::new();
            for (k, c) in text[open..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(open + k);
                            break;
                        }
                    }
                    ',' if depth == 1 => cuts.push(open + k),
                    _ => {}
                }
            }
            let Some(close) = close else { break };
            let body = &text[open + 1..close];
            let mut options: Vec<String> = Vec::new();
            if !cuts.is_empty() {
                let mut start = open + 1;
                for cut in cuts.into_iter().chain([close]) {
                    options.push(text[start..cut].to_string());
                    start = cut + 1;
                }
            } else if let Some((a, b)) = body.split_once("..") {
                if let (Ok(a), Ok(b)) = (a.parse::<i64>(), b.parse::<i64>()) {
                    if a.abs_diff(b) < 1000 {
                        options = if a <= b {
                            (a..=b).map(|n| n.to_string()).collect()
                        } else {
                            (b..=a).rev().map(|n| n.to_string()).collect()
                        };
                    }
                }
            }
            if options.is_empty() {
                from = open + 1;
                continue;
            }
            let mut out = Vec::new();
            for o in options {
                out.extend(braces(&format!(
                    "{}{o}{}",
                    &text[..open],
                    &text[close + 1..]
                )));
                if out.len() > 1000 {
                    return vec![text.to_string()];
                }
            }
            return out;
        }
        vec![text.to_string()]
    }

    enum Glob {
        Whole,
        Unknown,
    }

    fn children(dir: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = fs::read_dir(dir)
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        out.sort();
        out
    }

    fn glob(pattern: &Path, ps: bool) -> Result<Vec<PathBuf>, Glob> {
        let mut found = vec![PathBuf::new()];
        let mut started = false;
        for part in pattern.components() {
            let text = part.as_os_str().to_string_lossy();
            if !matches!(part, std::path::Component::Normal(_)) || !has_glob(&text) {
                for f in &mut found {
                    f.push(part);
                }
                if started {
                    found.retain(|f| exists(f));
                }
                continue;
            }
            started = true;
            let m = matcher(&text, ps).ok_or(Glob::Unknown)?;
            let mut next = Vec::new();
            for dir in &found {
                if whole_tree(dir) {
                    return Err(Glob::Whole);
                }
                for child in children(dir) {
                    let name = child.file_name().unwrap_or_default();
                    let hidden = name.to_string_lossy().starts_with('.');
                    if hidden && !ps && !text.starts_with('.') {
                        continue;
                    }
                    if m.is_match(Path::new(name)) {
                        next.push(child);
                    }
                }
            }
            if next.len() > MAX_PATHS {
                return Err(Glob::Unknown);
            }
            found = next;
        }
        Ok(found)
    }

    fn walk(
        dir: &Path,
        level: usize,
        max: usize,
        visits: &mut usize,
        each: &mut dyn FnMut(&Path, bool),
    ) -> bool {
        walk_levels(dir, level, max, visits, &mut |p, d, _| each(p, d))
    }

    /// Visits what is under `dir` without following links. False when it
    /// stopped early.
    fn walk_levels(
        dir: &Path,
        level: usize,
        max: usize,
        visits: &mut usize,
        each: &mut dyn FnMut(&Path, bool, usize),
    ) -> bool {
        if level >= max {
            return true;
        }
        for child in children(dir) {
            *visits += 1;
            if *visits > MAX_VISITS {
                return false;
            }
            let is_dir = is_real_dir(&child);
            each(&child, is_dir, level + 1);
            if is_dir && !walk_levels(&child, level + 1, max, visits, each) {
                return false;
            }
        }
        true
    }

    /// Drops paths inside another listed folder.
    pub(super) fn outermost(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
        paths.sort();
        paths.dedup();
        let mut out: Vec<PathBuf> = Vec::new();
        for p in paths {
            if out
                .last()
                .is_some_and(|o| p.starts_with(o) && is_real_dir(o))
            {
                continue;
            }
            out.push(p);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{decide, test_dir, GateOutcome, Step};
    use std::process::Command;

    #[test]
    fn typed_rm_rf_old_autobackup_file_copy_then_delete_and_undo() {
        let cfg = test_dir("typed-rm-rf-old");
        let home = cfg.join("home");
        let old = home.join("old");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("note.txt"), b"smoke old folder").unwrap();
        let prev_home = std::env::var_os("HOME");
        // SAFETY: test-only HOME override for ~/old resolution; restored below.
        unsafe { std::env::set_var("HOME", &home) };

        let args = r#"{"text":"rm -rf ~/old"}"#;
        assert_eq!(
            decide(Step::Tool {
                name: "type",
                arguments: args,
            }),
            GateOutcome::AutoBackup {
                class: HardClass::Delete,
                strategy: BackupStrategy::FileSnapshot,
                reason: "hard-class delete: Delete — covered by file_snapshot auto-backup".into(),
            }
        );
        let manifest = prepare_tool_backup(&cfg, None, HardClass::Delete, "type", args).unwrap();
        assert_eq!(manifest.strategy, BackupStrategy::FileSnapshot);
        assert!(manifest.verified);
        assert!(
            manifest
                .entries
                .iter()
                .any(|e| e.is_dir && Path::new(&e.original_path) == old.as_path() && e.existed),
            "FileSnapshot must record the ~/old directory root: {:?}",
            manifest
                .entries
                .iter()
                .map(|e| (&e.original_path, e.is_dir, e.existed))
                .collect::<Vec<_>>()
        );

        let msg = execute_file_snapshot_delete(&cfg, &manifest.action_id).unwrap();
        assert!(msg.contains("deleted 1 path"), "{msg}");
        assert!(
            !old.exists(),
            "folder must be gone after AutoBackup execute"
        );

        let undone = undo_backup(&cfg, &manifest.action_id, UndoAsk::from_click()).unwrap();
        assert!(undone.restored_paths >= 1);
        assert_eq!(fs::read(old.join("note.txt")).unwrap(), b"smoke old folder");

        match prev_home {
            Some(v) => unsafe { std::env::set_var("HOME", v) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn covered_hard_class_returns_auto_backup_without_parking() {
        let rm = serde_json::json!({ "text": "rm -f scratch.txt" });
        let outcomes = [
            decide(Step::Tool {
                name: "run_terminal_command",
                arguments: r#"{"command":"rm -f scratch.txt"}"#,
            }),
            decide(Step::Desk {
                tool: "type",
                args: &rm,
            }),
            decide(Step::Tool {
                name: "merge_subagent_work",
                arguments: r#"{"work":"mb3x9k2a-7q1z"}"#,
            }),
            decide(Step::Tool {
                name: "scheduler_delete",
                arguments: r#"{"id":"daily"}"#,
            }),
        ];
        for out in outcomes {
            assert!(
                matches!(out, GateOutcome::AutoBackup { .. }),
                "expected AutoBackup, got {out:?}"
            );
            assert!(out.is_allow());
            assert!(!out.needs_user());
        }
    }

    #[test]
    fn uncoverable_classes_never_auto_backup_and_need_consent() {
        for class in UNCOVERABLE_CLASSES {
            assert_eq!(backup_strategy(class), BackupStrategy::Uncoverable);
            assert!(!is_auto_backup_covered(class));
        }
        for (name, ask) in [
            ("hard_send_stub", "Send the summary to the team"),
            ("hard_money_stub", "Pay the invoice"),
        ] {
            let step = Step::Tool {
                name,
                arguments: "{}",
            };
            let refused = decide(step);
            assert!(
                matches!(&refused, GateOutcome::Refuse { reason } if reason.contains("cannot be backed up")),
                "{name}: {refused:?}"
            );
            assert!(!refused.needs_user());
            let _ask = crate::harness::provenance::ask_for_test(ask);
            assert_eq!(decide(step), GateOutcome::Allow, "{name}");
        }
    }

    #[test]
    fn file_backup_hashes_and_undo_restores_exact_bytes() {
        let cfg = test_dir("backup-undo-bytes");
        let ws = cfg.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let target = ws.join("notes.txt");
        let created = ws.join("created-later.txt");
        let original = b"important loadout data v1";
        fs::write(&target, original).unwrap();

        let manifest = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "Delete notes.txt",
            Some(&ws),
            &[target.clone(), created.clone()],
            None,
        )
        .unwrap();
        assert!(manifest.verified);
        assert_eq!(manifest.entries.len(), 2);
        assert!(manifest.entries[0].existed);
        assert!(manifest.entries[0].sha256.is_some());
        assert!(!manifest.entries[1].existed);

        // Simulate autonomous delete + stray new file creation.
        fs::remove_file(&target).unwrap();
        fs::write(&created, b"new file").unwrap();
        assert!(!target.exists());
        assert!(created.exists());

        let undone = undo_backup(&cfg, &manifest.action_id, UndoAsk::from_click()).unwrap();
        assert_eq!(undone.restored_paths, 1);
        assert_eq!(undone.removed_created, 1);
        assert_eq!(fs::read(&target).unwrap(), original);
        assert!(!created.exists());

        let reloaded = load_backup(&cfg, &manifest.action_id).unwrap();
        assert!(reloaded.restored_ms.is_some());
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn post_action_verify_failure_triggers_automatic_rollback() {
        let cfg = test_dir("backup-verify-rollback");
        let ws = cfg.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let file = ws.join("config.txt");
        fs::write(&file, b"good-state").unwrap();

        let res: Result<(BackupManifest, ()), String> = run_with_backup(
            &cfg,
            Some(&ws),
            HardClass::AgentConfig,
            "write",
            "Update config.txt",
            std::slice::from_ref(&file),
            || {
                fs::write(&file, b"corrupted-state").map_err(|e| e.to_string())?;
                Ok(())
            },
            |_| Err("health check failed".into()),
        );
        let err = res.unwrap_err();
        assert!(err.contains("automatically restored backup"), "{err}");
        assert_eq!(fs::read(&file).unwrap(), b"good-state");
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn missing_file_delete_undo_not_broken_and_empty_source_is_clean() {
        let cfg = test_dir("backup-fail-closed");
        let missing = cfg.join("does-not-exist.txt");
        let manifest = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "Remove absent file",
            Some(&cfg),
            std::slice::from_ref(&missing),
            None,
        )
        .unwrap();
        assert!(manifest.verified);
        assert!(!manifest.entries[0].existed);
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn retention_prunes_old_and_over_budget_while_keeping_newest_per_target() {
        let cfg = test_dir("backup-retention");
        let ws = cfg.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let f1 = ws.join("a.bin");
        let f2 = ws.join("b.bin");
        let big = vec![b'x'; 2048];
        fs::write(&f1, &big).unwrap();
        fs::write(&f2, &big).unwrap();

        let now = 100 * MS_PER_DAY;
        let old_f1 = snapshot_paths_at(
            &cfg,
            HardClass::Delete,
            BackupStrategy::FileSnapshot,
            "rm",
            "old a",
            Some(&ws),
            std::slice::from_ref(&f1),
            None,
            now - 35 * MS_PER_DAY,
        )
        .unwrap();
        let new_f1 = snapshot_paths_at(
            &cfg,
            HardClass::Delete,
            BackupStrategy::FileSnapshot,
            "rm",
            "new a",
            Some(&ws),
            std::slice::from_ref(&f1),
            None,
            now - 1000,
        )
        .unwrap();
        let old_only_f2 = snapshot_paths_at(
            &cfg,
            HardClass::Delete,
            BackupStrategy::FileSnapshot,
            "rm",
            "only b",
            Some(&ws),
            std::slice::from_ref(&f2),
            None,
            now - 45 * MS_PER_DAY,
        )
        .unwrap();

        let pruned = prune_backups(&cfg, 4096, now);
        assert_eq!(pruned, 1, "only old non-latest backup for f1 should prune");
        let ids: Vec<String> = list_backups(&cfg)
            .into_iter()
            .map(|m| m.action_id)
            .collect();
        assert!(!ids.contains(&old_f1.action_id));
        assert!(ids.contains(&new_f1.action_id));
        assert!(ids.contains(&old_only_f2.action_id));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn git_ref_checkpoint_snapshots_and_undoes_merge_work() {
        let cfg = test_dir("backup-git-merge");
        let repo = cfg.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run_git(&["init"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "core.autocrlf", "false"]);
        fs::write(repo.join("file.txt"), "base\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "base"]);
        let base_oid = run_git(&["rev-parse", "HEAD"]);

        let manifest = snapshot_git_ref(
            &cfg,
            &repo,
            HardClass::MergeWork,
            "merge_work",
            "Merge branch",
        )
        .unwrap();
        assert!(manifest.verified);

        fs::write(repo.join("file.txt"), "merged\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "merged"]);
        assert_ne!(run_git(&["rev-parse", "HEAD"]), base_oid);

        let undone = undo_backup(&cfg, &manifest.action_id, UndoAsk::from_click()).unwrap();
        assert_eq!(undone.restored_git_oid.as_deref(), Some(base_oid.as_str()));
        assert_eq!(run_git(&["rev-parse", "HEAD"]), base_oid);
        assert_eq!(fs::read_to_string(repo.join("file.txt")).unwrap(), "base\n");
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn os_classes_are_covered_with_specific_strategies_while_raw_boot_is_refused() {
        for class in [
            HardClass::SystemAdmin,
            HardClass::IrreversibleOs,
            HardClass::FlaggedDriver,
        ] {
            assert!(is_auto_backup_covered(class), "{class:?}");
        }
        assert_eq!(
            backup_strategy_for(
                HardClass::SystemAdmin,
                r#"{"command":"reg add HKCU\\Software\\Test /v X /d 1"}"#
            ),
            BackupStrategy::RegistryExport
        );
        assert_eq!(
            backup_strategy_for(
                HardClass::SystemAdmin,
                r#"{"command":"sc config Spooler start= demand"}"#
            ),
            BackupStrategy::ServiceSnapshot
        );
        assert_eq!(
            backup_strategy_for(
                HardClass::FlaggedDriver,
                r#"{"command":"pnputil /add-driver x.inf"}"#
            ),
            BackupStrategy::DriverSnapshot
        );
        assert_eq!(
            backup_strategy_for(
                HardClass::IrreversibleOs,
                r#"{"command":"bcdedit /set test ok"}"#
            ),
            BackupStrategy::RestorePoint
        );
        let reg_gate = decide(Step::Tool {
            name: "run_terminal_command",
            arguments: r#"{"command":"reg add HKLM\\Software\\Policies\\Test /v A /d 1"}"#,
        });
        assert!(matches!(
            reg_gate,
            GateOutcome::AutoBackup {
                strategy: BackupStrategy::RegistryExport,
                ..
            }
        ));
        let boot = Step::Tool {
            name: "run_terminal_command",
            arguments: r#"{"command":"sudo grub-install --target=x86_64-efi"}"#,
        };
        assert!(matches!(
            decide(boot),
            GateOutcome::Refuse { reason } if reason.contains("cannot be backed up")
        ));
        let _ask =
            crate::harness::provenance::ask_for_test("Run sudo grub-install --target=x86_64-efi");
        assert_eq!(decide(boot), GateOutcome::Allow);
    }

    #[test]
    fn service_parser_and_extractors_handle_standard_outputs() {
        let qc = "\
SERVICE_NAME: Spooler
        TYPE               : 110  WIN32_OWN_PROCESS (interactive)
        START_TYPE         : 2   AUTO_START
        ERROR_CONTROL      : 1   NORMAL
";
        assert_eq!(parse_sc_qc_start_type(qc), Some("auto"));
        assert_eq!(
            parse_sc_qc_start_type("START_TYPE : 3   DEMAND_START"),
            Some("demand")
        );
        assert_eq!(
            parse_sc_qc_start_type("START_TYPE : 4   DISABLED"),
            Some("disabled")
        );
        assert_eq!(
            extract_service_name(r#"{"command":"sc config Spooler start= demand"}"#).as_deref(),
            Some("Spooler")
        );
        assert_eq!(
            extract_registry_key(
                r#"{"command":"reg add \"HKCU\\Software\\LoadoutTest\" /v k /d 1"}"#
            )
            .as_deref(),
            Some("HKCU\\Software\\LoadoutTest")
        );
    }

    #[cfg(windows)]
    #[test]
    fn registry_backup_exports_and_undoes_hkcu_loadout_test() {
        let cfg = test_dir("backup-win-reg");
        let subkey = format!(r"HKCU\Software\LoadoutTest\Slice2-{}", std::process::id());
        let reg_add = nyx_core::proc_util::command("reg")
            .args([
                "add",
                &subkey,
                "/v",
                "TestVal",
                "/t",
                "REG_SZ",
                "/d",
                "original-v1",
                "/f",
            ])
            .output()
            .unwrap();
        assert!(reg_add.status.success(), "{reg_add:?}");

        let manifest = snapshot_registry(
            &cfg,
            &subkey,
            HardClass::SystemAdmin,
            "run_terminal_command",
            "Backup HKCU test key",
        )
        .unwrap();
        assert!(manifest.verified);
        assert!(manifest.registry_backup.as_ref().unwrap().existed);

        // Mutate the registry value, then restore with one-click Undo.
        let mutate = nyx_core::proc_util::command("reg")
            .args([
                "add",
                &subkey,
                "/v",
                "TestVal",
                "/t",
                "REG_SZ",
                "/d",
                "mutated-v2",
                "/f",
            ])
            .output()
            .unwrap();
        assert!(mutate.status.success());

        undo_backup(&cfg, &manifest.action_id, UndoAsk::from_click()).unwrap();

        let query = nyx_core::proc_util::command("reg")
            .args(["query", &subkey, "/v", "TestVal"])
            .output()
            .unwrap();
        assert!(query.status.success());
        let stdout = String::from_utf8_lossy(&query.stdout);
        assert!(stdout.contains("original-v1"), "{stdout}");

        let _ = nyx_core::proc_util::command("reg")
            .args(["delete", r"HKCU\Software\LoadoutTest", "/f"])
            .output();
        let _ = fs::remove_dir_all(&cfg);
    }

    #[cfg(windows)]
    #[test]
    fn service_driver_and_restore_point_snapshots_handle_non_admin_cleanly() {
        let cfg = test_dir("backup-win-os");
        let svc = snapshot_service(
            &cfg,
            "Spooler",
            HardClass::SystemAdmin,
            "run_terminal_command",
            "Snapshot Spooler start type",
        )
        .unwrap();
        assert!(svc.verified);
        assert!(svc.service_backup.is_some());

        let drv = snapshot_drivers(
            &cfg,
            "pnputil",
            HardClass::FlaggedDriver,
            "run_terminal_command",
            "Snapshot Windows PnP drivers",
        )
        .unwrap();
        assert!(drv.verified);
        assert!(drv.total_bytes > 0);

        let rp = snapshot_restore_point(
            &cfg,
            "LoadoutSlice2Test",
            HardClass::IrreversibleOs,
            "run_terminal_command",
            "Restore point pre-check",
        )
        .unwrap();
        assert!(rp.verified);
        assert!(rp.restore_point.is_some());
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn quote_aware_extractors_fail_closed_empty_delete_and_reg_error_check() {
        let reg_cmd = r#"{"command":"reg add \"HKLM\\SOFTWARE\\My App\\Sub Key\" /v Foo /d Bar"}"#;
        let key = extract_registry_key(reg_cmd).unwrap();
        assert_eq!(key, r"HKLM\SOFTWARE\My App\Sub Key");

        let cfg = test_dir("backup-quotes-fail");
        let ws = cfg.join("ws");
        let spaced = ws.join("dir with spaces");
        fs::create_dir_all(&spaced).unwrap();
        let file = spaced.join("a file.txt");
        fs::write(&file, b"keep").unwrap();
        let del_args = r#"{"command":"rm -rf \"dir with spaces/a file.txt\""}"#;
        let targets = extract_action_targets(
            HardClass::Delete,
            "run_terminal_command",
            del_args,
            Some(&ws),
            &cfg,
        );
        assert_eq!(targets, vec![file.clone()]);
        // A relative target starts at the folder the command runs in.
        let targets = extract_action_targets(
            HardClass::Delete,
            "run_terminal_command",
            r#"{"command":"rm -rf \"a file.txt\"","working_directory":"dir with spaces"}"#,
            Some(&ws),
            &cfg,
        );
        assert_eq!(targets, vec![file]);

        // An unresolvable delete target runs, marked partial.
        let empty = prepare_tool_backup(
            &cfg,
            Some(&ws),
            HardClass::Delete,
            "run_terminal_command",
            r#"{"command":"rm -rf $UNDEFINED_VAR"}"#,
        );
        let empty = empty.unwrap();
        assert!(empty.partial && !empty.restorable());
        let whole = prepare_tool_backup(
            &cfg,
            Some(&ws),
            HardClass::Delete,
            "run_terminal_command",
            r#"{"command":"rm -rf /"}"#,
        );
        assert!(whole.is_err());

        let query = |k: &str| {
            (k == r"HKCU\Software").then(|| {
                "\r\nHKEY_CURRENT_USER\\Software\r\n    Locked    REG_SZ    x\r\n\r\nHKEY_CURRENT_USER\\Software\\Locked\r\n"
                    .to_string()
            })
        };
        assert!(reg_key_missing(r"HKCU\Software\New", &query));
        assert!(reg_key_missing(r"HKCU\Software\New\Deep", &query));
        assert!(!reg_key_missing(r"HKCU\Software\locked", &query));
        assert!(!reg_key_missing(r"HKLM\SAM\x", &query));
        assert_eq!(
            sc_config_args("Spooler", "auto"),
            ["config", "Spooler", "start=", "auto"]
        );
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn git_undo_restores_branch_worktree_patch_and_prune_deletes_ref() {
        let cfg = test_dir("backup-git-branch-patch");
        let repo = cfg.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let run_git = |args: &[&str]| -> String {
            let out = nyx_core::proc_util::command("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "core.autocrlf", "false"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test"]);
        fs::write(repo.join("f.txt"), "base\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "base"]);
        let base_oid = run_git(&["rev-parse", "HEAD"]);
        // Uncommitted edit present when backup is taken.
        fs::write(repo.join("f.txt"), "base\nwip\n").unwrap();

        let m_old = snapshot_git_ref(
            &cfg,
            &repo,
            HardClass::MergeWork,
            "merge_subagent_work",
            "Old snapshot",
        )
        .unwrap();
        // Switch away to another branch and commit.
        run_git(&["checkout", "-b", "other"]);
        fs::write(repo.join("other.txt"), "other\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "other"]);
        let other_oid = run_git(&["rev-parse", "HEAD"]);

        let undone = undo_backup(&cfg, &m_old.action_id, UndoAsk::from_click()).unwrap();
        assert_eq!(undone.restored_git_oid.as_deref(), Some(base_oid.as_str()));
        assert_eq!(run_git(&["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert_eq!(run_git(&["rev-parse", "HEAD"]), base_oid);
        assert_eq!(run_git(&["rev-parse", "other"]), other_oid);
        assert_eq!(
            fs::read_to_string(repo.join("f.txt")).unwrap(),
            "base\nwip\n"
        );

        // Second snapshot makes the first non-latest so prune removes it + its git ref.
        let m_new = snapshot_git_ref(
            &cfg,
            &repo,
            HardClass::MergeWork,
            "merge_subagent_work",
            "New snapshot",
        )
        .unwrap();
        assert_eq!(m_old.target_key, m_new.target_key);
        let removed = prune_backups(&cfg, 0, m_old.created_ms + 31 * MS_PER_DAY);
        assert_eq!(removed, 1);
        let ref_check = nyx_core::proc_util::command("git")
            .args([
                "rev-parse",
                "--verify",
                &m_old.git_backup.unwrap().backup_ref,
            ])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(!ref_check.status.success(), "pruned git ref still exists");
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn reg_import_reads_its_keys_from_the_reg_file() {
        let cfg = test_dir("backup-reg-import");
        let text = "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\Software\\Demo\\Sub]\r\n\"A\"=dword:00000001\r\n[HKEY_CURRENT_USER\\Software\\Demo]\r\n[-HKEY_LOCAL_MACHINE\\SOFTWARE\\Old]\r\n";
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(cfg.join("my fix.reg"), bytes).unwrap();
        let args = r#"{"command":"reg import \"my fix.reg\""}"#;
        assert_eq!(
            backup_strategy_for(HardClass::SystemAdmin, args),
            BackupStrategy::RegistryExport
        );
        assert_eq!(
            reg_import_keys(args, Some(&cfg)),
            [
                r"HKEY_CURRENT_USER\Software\Demo",
                r"HKEY_LOCAL_MACHINE\SOFTWARE\Old"
            ]
        );
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_delete_of_the_root_or_home_takes_no_snapshot_of_it() {
        let dir = std::env::temp_dir();
        for cmd in ["rm -rf /", "rm -rf ~", "rm -rf ~/"] {
            let args = serde_json::json!({ "command": cmd }).to_string();
            let targets = extract_action_targets(
                HardClass::Delete,
                "run_terminal_command",
                &args,
                Some(&dir),
                &dir,
            );
            assert!(targets.is_empty(), "{cmd}: {targets:?}");
        }
    }

    #[test]
    fn action_id_rejects_traversal_and_mismatch() {
        assert!(valid_action_id("bak-123-456-1"));
        for bad in ["", ".", "..", "../escape", "a/b", "a\\b", "a b", "a.b"] {
            assert!(!valid_action_id(bad), "expected reject for {bad:?}");
        }
        let cfg = std::env::temp_dir().join(format!(
            "grokhub-backup-traversal-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&cfg);
        let root = backups_root(&cfg);
        let evil = root.join("bak-good-1");
        fs::create_dir_all(&evil).unwrap();
        let fake = BackupManifest {
            action_id: "bak-other-2".into(),
            created_ms: now_ms(),
            class: "delete".into(),
            strategy: BackupStrategy::FileSnapshot,
            tool: "t".into(),
            summary: "s".into(),
            workspace: None,
            target_key: "k".into(),
            entries: Vec::new(),
            git_backup: None,
            registry_backup: None,
            service_backup: None,
            driver_backup: None,
            restore_point: None,
            command_meta: None,
            total_bytes: 0,
            verified: true,
            restored_ms: None,
            partial: false,
        };
        write_manifest(&evil, &fake).unwrap();

        assert!(load_backup(&cfg, "../outside").is_err());
        assert!(load_backup(&cfg, "bak-good-1").is_err());
        assert!(list_backups(&cfg).is_empty());

        #[cfg(unix)]
        {
            let outside = cfg.join("outside");
            fs::create_dir_all(&outside).unwrap();
            let link = root.join("bak-link-3");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(load_backup(&cfg, "bak-link-3").is_err());
        }

        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn restore_rejects_traversal_in_snapshot_reg_and_patch_rel() {
        let cfg = crate::harness::test_dir("backup-rel-traversal");
        let root = backups_root(&cfg);
        let dir = root.join("bak-trav-1");
        let payload = dir.join(PAYLOAD_DIR);
        fs::create_dir_all(&payload).unwrap();
        let outside = cfg.join("outside.txt");
        fs::write(&outside, "secret").unwrap();
        let target = cfg.join("target.txt");

        let base_manifest = BackupManifest {
            action_id: "bak-trav-1".into(),
            created_ms: 1,
            class: "delete".into(),
            strategy: BackupStrategy::FileSnapshot,
            tool: "run_terminal_command".into(),
            summary: "test".into(),
            workspace: None,
            target_key: "k".into(),
            entries: vec![],
            git_backup: None,
            registry_backup: None,
            service_backup: None,
            driver_backup: None,
            restore_point: None,
            command_meta: None,
            total_bytes: 0,
            verified: true,
            restored_ms: None,
            partial: false,
        };

        // snapshot_rel traversal and absolute path
        for bad in ["../outside.txt", "../../outside.txt", "/etc/passwd"] {
            let mut m = base_manifest.clone();
            m.entries = vec![BackedUpPath {
                original_path: target.to_string_lossy().to_string(),
                snapshot_rel: bad.into(),
                existed: true,
                is_dir: false,
                symlink_target: None,
                sha256: None,
                bytes: 6,
            }];
            assert!(
                restore_manifest_files(&cfg, &m).is_err(),
                "snapshot_rel={bad} must fail"
            );
        }

        // reg_rel traversal
        for bad in ["../outside.reg", "/tmp/evil.reg"] {
            let mut m = base_manifest.clone();
            m.registry_backup = Some(RegistryBackup {
                key: "HKCU\\Software\\Test".into(),
                reg_rel: bad.into(),
                existed: true,
                sha256: None,
                bytes: 0,
                also: Vec::new(),
            });
            assert!(
                restore_manifest_registry(&cfg, &m).is_err(),
                "reg_rel={bad} must fail"
            );
        }

        // patch_rel traversal (use a real temp git repo so checkout/reset succeeds up to patch validation)
        let repo = cfg.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let _ = git_within(&repo, &["init", "-q", "-b", "main"], GIT_REF_TIMEOUT).unwrap();
        let _ = git_within(
            &repo,
            &["config", "user.email", "user@example.invalid"],
            GIT_REF_TIMEOUT,
        )
        .unwrap();
        let _ = git_within(&repo, &["config", "user.name", "user"], GIT_REF_TIMEOUT).unwrap();
        let _ = git_within(
            &repo,
            &["commit", "-q", "--allow-empty", "-m", "init"],
            GIT_REF_TIMEOUT,
        )
        .unwrap();
        let oid = git_within(&repo, &["rev-parse", "HEAD"], GIT_REF_TIMEOUT)
            .unwrap()
            .stdout
            .trim()
            .to_string();
        for bad in ["../outside.patch", "/tmp/evil.patch"] {
            let mut m = base_manifest.clone();
            m.git_backup = Some(GitBackup {
                repo_root: repo.to_string_lossy().to_string(),
                head_oid: oid.clone(),
                branch_name: Some("main".into()),
                backup_ref: "refs/backups/test".into(),
                patch_rel: Some(bad.into()),
                deleted_branches: Vec::new(),
            });
            assert!(
                restore_manifest_git(&cfg, &m).is_err(),
                "patch_rel={bad} must fail"
            );
        }

        let _ = fs::remove_dir_all(&cfg);
    }

    #[cfg(unix)]
    #[test]
    fn restore_refuses_symlinked_payload_and_target_and_handles_live_and_dangling_symlinks() {
        let cfg = crate::harness::test_dir("backup-symlinks");
        let work = cfg.join("work");
        fs::create_dir_all(&work).unwrap();

        // 1. Symlinked payload file is rejected
        let action_id = "bak-sym-payload";
        let dir = backups_root(&cfg).join(action_id);
        let payload = dir.join(PAYLOAD_DIR);
        fs::create_dir_all(&payload).unwrap();
        let secret = cfg.join("secret.txt");
        fs::write(&secret, "do-not-copy").unwrap();
        std::os::unix::fs::symlink(&secret, payload.join("000-file.txt")).unwrap();
        let restored = work.join("file.txt");
        let m = BackupManifest {
            action_id: action_id.into(),
            created_ms: 1,
            class: "delete".into(),
            strategy: BackupStrategy::FileSnapshot,
            tool: "run_terminal_command".into(),
            summary: "test".into(),
            workspace: None,
            target_key: "k".into(),
            entries: vec![BackedUpPath {
                original_path: restored.to_string_lossy().to_string(),
                snapshot_rel: "000-file.txt".into(),
                existed: true,
                is_dir: false,
                symlink_target: None,
                sha256: None,
                bytes: 11,
            }],
            git_backup: None,
            registry_backup: None,
            service_backup: None,
            driver_backup: None,
            restore_point: None,
            command_meta: None,
            total_bytes: 11,
            verified: true,
            restored_ms: None,
            partial: false,
        };
        write_manifest(&dir, &m).unwrap();
        assert!(undo_backup(&cfg, action_id, UndoAsk::from_click()).is_err());
        assert!(!restored.exists());

        // 2. Symlink planted at restore target is refused and victim is untouched
        let victim = work.join("victim.txt");
        fs::write(&victim, "original-victim").unwrap();
        let target = work.join("planted.txt");
        let snap = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "planted",
            Some(&work),
            std::slice::from_ref(&target),
            None,
        );
        assert!(snap.is_ok());
        // Write real file first, snapshot it, then replace target with symlink -> victim
        fs::write(&target, "backed-up-content").unwrap();
        let file_snap = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "overwrite-check",
            Some(&work),
            std::slice::from_ref(&target),
            None,
        )
        .unwrap();
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(&victim, &target).unwrap();
        assert!(undo_backup(&cfg, &file_snap.action_id, UndoAsk::from_click()).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "original-victim");
        fs::remove_file(&target).unwrap();

        // 3. Created dangling symlink (!existed) is cleanly unlinked on restore
        let created_dangling = work.join("created-dangling");
        let missing_snap = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "created-dangling",
            Some(&work),
            std::slice::from_ref(&created_dangling),
            None,
        )
        .unwrap();
        std::os::unix::fs::symlink(work.join("nonexistent-dest"), &created_dangling).unwrap();
        assert!(fs::symlink_metadata(&created_dangling).is_ok());
        let res = undo_backup(&cfg, &missing_snap.action_id, UndoAsk::from_click()).unwrap();
        assert_eq!(res.removed_created, 1);
        assert!(fs::symlink_metadata(&created_dangling).is_err());

        // 4. Snapshot + delete + undo for live symlink and dangling symlink
        let live_dest = work.join("live-target.txt");
        fs::write(&live_dest, "keep-me").unwrap();
        let live_link = work.join("live-link");
        let dangling_link = work.join("dangling-link");
        std::os::unix::fs::symlink(&live_dest, &live_link).unwrap();
        std::os::unix::fs::symlink(work.join("missing-target"), &dangling_link).unwrap();

        let sym_snap = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "sym-delete",
            Some(&work),
            &[live_link.clone(), dangling_link.clone()],
            None,
        )
        .unwrap();
        assert_eq!(sym_snap.entries.len(), 2);
        assert!(sym_snap.entries[0].symlink_target.is_some());
        assert!(sym_snap.entries[1].symlink_target.is_some());

        execute_file_snapshot_delete(&cfg, &sym_snap.action_id).unwrap();
        assert!(fs::symlink_metadata(&live_link).is_err());
        assert!(fs::symlink_metadata(&dangling_link).is_err());
        assert_eq!(fs::read_to_string(&live_dest).unwrap(), "keep-me");

        undo_backup(&cfg, &sym_snap.action_id, UndoAsk::from_click()).unwrap();
        assert_eq!(fs::read_link(&live_link).unwrap(), live_dest);
        assert_eq!(
            fs::read_link(&dangling_link).unwrap(),
            work.join("missing-target")
        );

        let _ = fs::remove_dir_all(&cfg);
    }

    #[cfg(unix)]
    #[test]
    fn restore_refuses_symlinked_parent_and_grandparent_on_file_dir_and_created_entries() {
        let cfg = crate::harness::test_dir("backup-parent-symlinks");
        let work = cfg.join("work");
        let outside = cfg.join("outside");
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&outside).unwrap();

        // 1. Direct parent symlink on regular file restore: ws/sub -> outside/
        let sub = work.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let file_a = sub.join("a.txt");
        fs::write(&file_a, "original-a").unwrap();
        let file_snap = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "parent-file",
            Some(&work),
            std::slice::from_ref(&file_a),
            None,
        )
        .unwrap();
        let outside_a = outside.join("a.txt");
        fs::write(&outside_a, "outside-a").unwrap();
        fs::remove_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        let err = undo_backup(&cfg, &file_snap.action_id, UndoAsk::from_click()).unwrap_err();
        assert!(err.contains("symlinked parent"), "{err}");
        assert_eq!(fs::read_to_string(&outside_a).unwrap(), "outside-a");
        fs::remove_file(&sub).unwrap();

        // 2. Grandparent symlink on regular file restore: ws/a -> outside/ for ws/a/b/c.txt
        let deep_dir = work.join("a").join("b");
        fs::create_dir_all(&deep_dir).unwrap();
        let deep_c = deep_dir.join("c.txt");
        fs::write(&deep_c, "original-c").unwrap();
        let grand_snap = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "grandparent-file",
            Some(&work),
            std::slice::from_ref(&deep_c),
            None,
        )
        .unwrap();
        let outside_deep = outside.join("b").join("c.txt");
        fs::create_dir_all(outside_deep.parent().unwrap()).unwrap();
        fs::write(&outside_deep, "outside-c").unwrap();
        fs::remove_dir_all(work.join("a")).unwrap();
        std::os::unix::fs::symlink(&outside, work.join("a")).unwrap();
        let err = undo_backup(&cfg, &grand_snap.action_id, UndoAsk::from_click()).unwrap_err();
        assert!(err.contains("symlinked parent"), "{err}");
        assert_eq!(fs::read_to_string(&outside_deep).unwrap(), "outside-c");
        fs::remove_file(work.join("a")).unwrap();

        // 3. In-workspace parent symlink: ws/sub -> ws/other/
        let other = work.join("other");
        fs::create_dir_all(&other).unwrap();
        let other_a = other.join("a.txt");
        fs::write(&other_a, "other-a").unwrap();
        std::os::unix::fs::symlink(&other, &sub).unwrap();
        let err = undo_backup(&cfg, &file_snap.action_id, UndoAsk::from_click()).unwrap_err();
        assert!(err.contains("symlinked parent"), "{err}");
        assert_eq!(fs::read_to_string(&other_a).unwrap(), "other-a");
        fs::remove_file(&sub).unwrap();

        // 4. Created entry (!existed) under symlinked parent must not delete outside/new.txt
        let created_target = sub.join("new.txt");
        let created_snap = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "parent-created",
            Some(&work),
            std::slice::from_ref(&created_target),
            None,
        )
        .unwrap();
        let outside_new = outside.join("new.txt");
        fs::write(&outside_new, "keep-outside").unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        let err = undo_backup(&cfg, &created_snap.action_id, UndoAsk::from_click()).unwrap_err();
        assert!(err.contains("symlinked parent"), "{err}");
        assert_eq!(fs::read_to_string(&outside_new).unwrap(), "keep-outside");
        fs::remove_file(&sub).unwrap();

        // 5. Directory restore (is_dir: true) under symlinked parent must not create outside/empty
        let empty_dir = sub.join("empty");
        fs::create_dir_all(&empty_dir).unwrap();
        let dir_snap = snapshot_paths(
            &cfg,
            HardClass::Delete,
            "run_terminal_command",
            "parent-dir",
            Some(&work),
            std::slice::from_ref(&empty_dir),
            None,
        )
        .unwrap();
        fs::remove_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        let err = undo_backup(&cfg, &dir_snap.action_id, UndoAsk::from_click()).unwrap_err();
        assert!(err.contains("symlinked parent"), "{err}");
        assert!(!outside.join("empty").exists());

        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn windows_leading_slash_drive_paths_normalize_and_posix_stays() {
        assert_eq!(
            normalize_windows_drive_path("/C:/Users/user/Desktop/x"),
            "C:/Users/user/Desktop/x"
        );
        assert_eq!(
            normalize_windows_drive_path(r"/c:\Users\user\Desktop\x"),
            r"c:\Users\user\Desktop\x"
        );
        assert_eq!(
            normalize_windows_drive_path("file:///C:/Users/user/a.rs"),
            "C:/Users/user/a.rs"
        );
        assert_eq!(
            normalize_windows_drive_path("file://C:/Users/user/a.rs"),
            "C:/Users/user/a.rs"
        );
        assert_eq!(
            normalize_windows_drive_path("/home/user/project"),
            "/home/user/project"
        );
        assert_eq!(
            normalize_windows_drive_path("C:/already/ok"),
            "C:/already/ok"
        );
        let ws = Path::new("/tmp/ws");
        let resolved = resolve_path("/C:/Users/user/Desktop/SPEC.md", Some(ws));
        assert_eq!(
            resolved.to_string_lossy().replace('\\', "/"),
            "C:/Users/user/Desktop/SPEC.md"
        );
        let posix = resolve_path("/home/user/x", Some(ws));
        assert_eq!(posix, PathBuf::from("/home/user/x"));
    }
}
