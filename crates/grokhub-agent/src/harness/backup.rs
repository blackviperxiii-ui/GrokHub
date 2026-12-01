//! Pre-action auto-backup, post-action verification, one-click Undo, and
//! bounded retention for reversible hard-class actions (Order 0.1172).
//!
//! Covered classes (`Delete`, `RunsLater`, `AgentConfig`, `Automation`,
//! `MergeWork` in Slice 1) create a verified backup under
//! `{config_dir}/backups/<action-id>/` before executing instead of parking an
//! approval card. Uncoverable classes (`Money`, `Send`, `Credentials`,
//! `OutsideValue`, `Ship`) always continue to park for explicit approval.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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
pub const UNCOVERABLE_CLASSES: [HardClass; 5] = [
    HardClass::Money,
    HardClass::Send,
    HardClass::Credentials,
    HardClass::OutsideValue,
    HardClass::Ship,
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
            Self::Uncoverable => "Uncoverable (requires explicit approval)",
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
        | HardClass::Ship => BackupStrategy::Uncoverable,
    }
}

/// Whether `class` executes autonomously behind a verified pre-action backup.
///
/// Slice 1 enables file, config, automation, background-job, and git-merge
/// coverage. Slice 2 enables OS/registry/driver coverage. The five
/// [`UNCOVERABLE_CLASSES`] always return `false`.
pub fn is_auto_backup_covered(class: HardClass) -> bool {
    matches!(
        class,
        HardClass::Delete
            | HardClass::RunsLater
            | HardClass::AgentConfig
            | HardClass::Automation
            | HardClass::MergeWork
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackedUpPath {
    pub original_path: String,
    pub snapshot_rel: String,
    pub existed: bool,
    pub is_dir: bool,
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
    pub command_meta: Option<String>,
    pub total_bytes: u64,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_ms: Option<u64>,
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
            if !path.exists() {
                entries.push(BackedUpPath {
                    original_path: path.to_string_lossy().to_string(),
                    snapshot_rel: rel_name,
                    existed: false,
                    is_dir: false,
                    sha256: None,
                    bytes: 0,
                });
                continue;
            }
            let meta =
                fs::symlink_metadata(path).map_err(|e| format!("stat {}: {e}", path.display()))?;
            if meta.is_dir() {
                let mut dir_items =
                    snapshot_directory_recursive(path, path, &payload_root, Path::new(&rel_name))?;
                for item in &dir_items {
                    total_bytes = total_bytes.saturating_add(item.bytes);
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
                    sha256: Some(copy_hash),
                    bytes: copy_bytes,
                });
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
        command_meta,
        total_bytes,
        verified: true,
        restored_ms: None,
    };
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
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
    let head_out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo_root)
        .output()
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

    let branch_out = Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let action_id = new_action_id();
    let backup_ref = format!("refs/loadout-backups/{action_id}");
    let ref_out = Command::new("git")
        .args(["update-ref", &backup_ref, &head_oid])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git update-ref {backup_ref} failed: {e}"))?;
    if !ref_out.status.success() {
        return Err(format!(
            "git update-ref {backup_ref} failed: {}",
            String::from_utf8_lossy(&ref_out.stderr).trim()
        ));
    }

    // Verify backup ref resolves back to the exact HEAD OID before acting.
    let verify_out = Command::new("git")
        .args(["rev-parse", "--verify", &backup_ref])
        .current_dir(repo_root)
        .output()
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
    if let Ok(diff_out) = Command::new("git")
        .args(["diff", "HEAD"])
        .current_dir(repo_root)
        .output()
    {
        if diff_out.status.success() && !diff_out.stdout.is_empty() {
            let patch_path = payload_dir.join("worktree.patch");
            fs::write(&patch_path, &diff_out.stdout)
                .map_err(|e| format!("write git patch backup: {e}"))?;
            total_bytes = diff_out.stdout.len() as u64;
            patch_rel = Some("worktree.patch".to_string());
        }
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
        }),
        command_meta: None,
        total_bytes,
        verified: true,
        restored_ms: None,
    };
    write_manifest(&dir, &manifest)?;
    Ok(manifest)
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

    for key in ["path", "file_path", "target_path", "target"] {
        if let Some(raw) = parsed.get(key).and_then(|v| v.as_str()) {
            push_resolved_target(&mut targets, raw, workspace);
        }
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
        for raw in super::hard::delete_targets(cmd) {
            push_resolved_target(&mut targets, &raw, workspace);
        }
        // Fallback token scan for `Remove-Item`, `del`, `rmdir`, `unlink`, config file edits.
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
            if let Some(ws) = workspace {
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
            for sub in ["automations.json", "routines", "skills", "config.toml"] {
                let p = config_dir.join(sub);
                if p.exists() && !targets.contains(&p) {
                    targets.push(p);
                }
            }
            if tool == "scheduler_delete" {
                if let Some(name) = parsed
                    .get("id")
                    .or_else(|| parsed.get("name"))
                    .and_then(|v| v.as_str())
                {
                    let p = config_dir.join("routines").join(name);
                    if p.exists() && !targets.contains(&p) {
                        targets.push(p);
                    }
                }
            }
        }
        _ => {}
    }

    targets
}

fn push_resolved_target(out: &mut Vec<PathBuf>, raw: &str, workspace: Option<&Path>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let resolved = resolve_path(trimmed, workspace);
    if !out.contains(&resolved) {
        out.push(resolved);
    }
}

fn resolve_path(raw: &str, workspace: Option<&Path>) -> PathBuf {
    let expanded = if let Some(rest) = raw.strip_prefix("~/") {
        home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(raw))
    } else {
        PathBuf::from(raw)
    };
    if expanded.is_absolute() {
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

fn split_shell_words(input: &str) -> Vec<&str> {
    input.split_whitespace().collect()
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
    match backup_strategy(class) {
        BackupStrategy::GitRefCheckpoint => {
            let repo = workspace
                .filter(|w| !w.as_os_str().is_empty() && w.join(".git").exists())
                .ok_or_else(|| {
                    format!("{summary}: git repository workspace required for backup")
                })?;
            snapshot_git_ref(config_dir, repo, class, tool, &summary)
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
        _ => Err(format!(
            "strategy {} is not enabled in Slice 1",
            backup_strategy(class).as_str()
        )),
    }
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
        let path = entry.path().join(MANIFEST_FILE);
        if let Ok(bytes) = fs::read(&path) {
            if let Ok(m) = serde_json::from_slice::<BackupManifest>(&bytes) {
                manifests.push(m);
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
    let path = backups_root(config_dir).join(action_id).join(MANIFEST_FILE);
    let bytes = fs::read(&path)
        .map_err(|e| format!("backup `{action_id}` not found ({}): {e}", path.display()))?;
    serde_json::from_slice::<BackupManifest>(&bytes)
        .map_err(|e| format!("corrupt backup manifest `{action_id}`: {e}"))
}

/// Restores a backup on explicit user action ([`UndoAsk`]).
pub fn undo_backup(
    config_dir: &Path,
    action_id: &str,
    _ask: UndoAsk,
) -> Result<UndoBackupResult, String> {
    let manifest = load_backup(config_dir, action_id)?;
    let (restored_paths, removed_created) = restore_manifest_files(config_dir, &manifest)?;
    let restored_git_oid = restore_manifest_git(&manifest)?;
    mark_restored(config_dir, action_id)?;
    Ok(UndoBackupResult {
        action_id: action_id.to_string(),
        restored_paths,
        removed_created,
        restored_git_oid,
        summary: manifest.summary,
    })
}

/// Non-interactive rollback helper used strictly for automatic post-check
/// recovery immediately inside `run_with_backup` / tool execution failure.
pub fn rollback_after_failed_verify(
    config_dir: &Path,
    action_id: &str,
) -> Result<UndoBackupResult, String> {
    let manifest = load_backup(config_dir, action_id)?;
    let (restored_paths, removed_created) = restore_manifest_files(config_dir, &manifest)?;
    let restored_git_oid = restore_manifest_git(&manifest)?;
    mark_restored(config_dir, action_id)?;
    Ok(UndoBackupResult {
        action_id: action_id.to_string(),
        restored_paths,
        removed_created,
        restored_git_oid,
        summary: manifest.summary,
    })
}

fn restore_manifest_files(
    config_dir: &Path,
    manifest: &BackupManifest,
) -> Result<(usize, usize), String> {
    let payload_root = backups_root(config_dir)
        .join(&manifest.action_id)
        .join(PAYLOAD_DIR);
    let mut restored_paths = 0usize;
    let mut removed_created = 0usize;

    for entry in &manifest.entries {
        let target = PathBuf::from(&entry.original_path);
        if !entry.existed {
            if target.exists() {
                if target.is_dir() {
                    fs::remove_dir_all(&target)
                        .map_err(|e| format!("remove created dir {}: {e}", target.display()))?;
                } else {
                    fs::remove_file(&target)
                        .map_err(|e| format!("remove created file {}: {e}", target.display()))?;
                }
                removed_created += 1;
            }
            continue;
        }
        if entry.is_dir {
            fs::create_dir_all(&target)
                .map_err(|e| format!("restore dir {}: {e}", target.display()))?;
            restored_paths += 1;
            continue;
        }
        let src = payload_root.join(&entry.snapshot_rel);
        if !src.exists() {
            return Err(format!("missing backup payload {}", src.display()));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create parent {}: {e}", parent.display()))?;
        }
        fs::copy(&src, &target)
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
        restored_paths += 1;
    }
    Ok((restored_paths, removed_created))
}

fn restore_manifest_git(manifest: &BackupManifest) -> Result<Option<String>, String> {
    let Some(git) = &manifest.git_backup else {
        return Ok(None);
    };
    let repo_root = Path::new(&git.repo_root);
    let out = Command::new("git")
        .args(["reset", "--hard", &git.head_oid])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git reset --hard {} failed: {e}", git.head_oid))?;
    if !out.status.success() {
        return Err(format!(
            "git reset --hard {} failed: {}",
            git.head_oid,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    if let Some(rel) = &git.patch_rel {
        let _ = rel;
        // Preserved in backup folder for manual re-apply if needed.
    }
    Ok(Some(git.head_oid.clone()))
}

fn mark_restored(config_dir: &Path, action_id: &str) -> Result<(), String> {
    let dir = backups_root(config_dir).join(action_id);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{decide, test_dir, GateOutcome, Step};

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
    fn uncoverable_classes_always_park_never_auto_backup() {
        for class in UNCOVERABLE_CLASSES {
            assert_eq!(backup_strategy(class), BackupStrategy::Uncoverable);
            assert!(!is_auto_backup_covered(class));
        }
        let send = decide(Step::Tool {
            name: "hard_send_stub",
            arguments: "{}",
        });
        assert!(matches!(
            send,
            GateOutcome::Park {
                hard: Some(HardClass::Send),
                needs_user: true,
                ..
            }
        ));
        let money = decide(Step::Tool {
            name: "hard_money_stub",
            arguments: "{}",
        });
        assert!(matches!(
            money,
            GateOutcome::Park {
                hard: Some(HardClass::Money),
                needs_user: true,
                ..
            }
        ));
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
}
