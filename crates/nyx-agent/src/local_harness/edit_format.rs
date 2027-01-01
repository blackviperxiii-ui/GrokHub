//! Per-model, per-edit-format attempt and failure tracking (local only, never uploaded).
//!
//! When a model repeatedly fails hashline edits, the harness switches that model
//! to plain `search_replace` exact text. Repeated unrecovered failures still
//! feed into the 2-strike escalation ladder with the last edit format and error.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const FILE_NAME: &str = "edit_format_stats.json";
const ERROR_CLIP: usize = 300;

/// Edit format used by a file-modifying tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditFormat {
    Hashline,
    SearchReplace,
    ApplyPatch,
    Write,
}

impl EditFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hashline => "hashline",
            Self::SearchReplace => "search_replace",
            Self::ApplyPatch => "apply_patch",
            Self::Write => "write",
        }
    }
}

/// Detect which edit format a tool call used from its name and JSON arguments.
pub fn detect_format(tool_name: &str, args: &str) -> EditFormat {
    match tool_name {
        "apply_patch" => EditFormat::ApplyPatch,
        "write" => EditFormat::Write,
        "search_replace" => {
            let has_label = serde_json::from_str::<Value>(args)
                .ok()
                .and_then(|v| {
                    v.get("old_string")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .is_some_and(|old| super::hashline::names_lines(&old));
            if has_label {
                EditFormat::Hashline
            } else {
                EditFormat::SearchReplace
            }
        }
        "multi_edit" => {
            let has_label = serde_json::from_str::<Value>(args)
                .ok()
                .and_then(|v| v.get("edits").and_then(Value::as_array).cloned())
                .is_some_and(|edits| {
                    edits.iter().any(|e| {
                        e.get("old_string")
                            .and_then(Value::as_str)
                            .is_some_and(super::hashline::names_lines)
                    })
                });
            if has_label {
                EditFormat::Hashline
            } else {
                EditFormat::SearchReplace
            }
        }
        _ => EditFormat::SearchReplace,
    }
}

/// Cumulative local statistics for one `(model, edit_format)` pair.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatStats {
    pub attempts: u64,
    pub failures: u64,
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl FormatStats {
    pub fn failure_rate(&self) -> f64 {
        if self.attempts == 0 {
            0.0
        } else {
            self.failures as f64 / self.attempts as f64
        }
    }
}

/// Persisted table of edit-format statistics keyed by model id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditFormatTable {
    #[serde(default)]
    pub models: BTreeMap<String, BTreeMap<EditFormat, FormatStats>>,
}

/// Outcome returned when recording an edit attempt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditFormatDecision {
    pub switched_to_search_replace: bool,
    pub failure_rate: f64,
}

static TABLES: LazyLock<Mutex<HashMap<PathBuf, EditFormatTable>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn path_for(config_dir: &Path) -> PathBuf {
    config_dir.join("local").join(FILE_NAME)
}

fn load_table(config_dir: &Path) -> EditFormatTable {
    let path = path_for(config_dir);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_table(config_dir: &Path, table: &EditFormatTable) {
    let path = path_for(config_dir);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(table) {
        let _ = crate::atomic_write::atomic_write(&path, json.as_bytes());
    }
}

fn normalize_model_id(model_id: &str) -> String {
    model_id
        .trim()
        .strip_prefix(crate::route::local::LOCAL_PREFIX)
        .unwrap_or(model_id.trim())
        .to_string()
}

fn clip_error(err: &str) -> String {
    let trimmed = err.trim();
    if trimmed.chars().count() <= ERROR_CLIP {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(ERROR_CLIP).collect();
        format!("{head}…")
    }
}

fn should_prefer_search_replace(by_format: &BTreeMap<EditFormat, FormatStats>) -> bool {
    let Some(hash) = by_format.get(&EditFormat::Hashline) else {
        return false;
    };
    let hash_bad = hash.consecutive_failures >= 2
        || (hash.attempts >= 3 && hash.failures.saturating_mul(2) > hash.attempts);
    if !hash_bad {
        return false;
    }
    match by_format.get(&EditFormat::SearchReplace) {
        Some(sr) if sr.attempts >= 3 => sr.failure_rate() <= hash.failure_rate(),
        _ => true,
    }
}

/// Record one edit attempt for `(model_id, format)` strictly on local disk.
pub fn record(
    config_dir: &Path,
    model_id: &str,
    format: EditFormat,
    ok: bool,
    error: Option<&str>,
) -> EditFormatDecision {
    let key = normalize_model_id(model_id);
    if key.is_empty() {
        return EditFormatDecision {
            switched_to_search_replace: false,
            failure_rate: 0.0,
        };
    }
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let table = tables
        .entry(config_dir.to_path_buf())
        .or_insert_with(|| load_table(config_dir));
    let by_format = table.models.entry(key).or_default();
    let was_preferring_sr = should_prefer_search_replace(by_format);

    let entry = by_format.entry(format).or_default();
    entry.attempts = entry.attempts.saturating_add(1);
    if ok {
        entry.consecutive_failures = 0;
    } else {
        entry.failures = entry.failures.saturating_add(1);
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        if let Some(err) = error.filter(|s| !s.trim().is_empty()) {
            entry.last_error = Some(clip_error(err));
        }
    }
    let failure_rate = entry.failure_rate();
    let now_preferring_sr = should_prefer_search_replace(by_format);
    let snapshot = table.clone();
    drop(tables);
    save_table(config_dir, &snapshot);

    EditFormatDecision {
        switched_to_search_replace: !was_preferring_sr && now_preferring_sr,
        failure_rate,
    }
}

/// True when the harness should switch `model_id` from hashline to plain `search_replace`.
pub fn prefer_search_replace(config_dir: &Path, model_id: &str) -> bool {
    let key = normalize_model_id(model_id);
    if key.is_empty() {
        return false;
    }
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let table = tables
        .entry(config_dir.to_path_buf())
        .or_insert_with(|| load_table(config_dir));
    table
        .models
        .get(&key)
        .is_some_and(should_prefer_search_replace)
}

/// Read persisted statistics for one `(model_id, format)` pair.
#[cfg(test)]
pub fn stats(config_dir: &Path, model_id: &str, format: EditFormat) -> FormatStats {
    let key = normalize_model_id(model_id);
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let table = tables
        .entry(config_dir.to_path_buf())
        .or_insert_with(|| load_table(config_dir));
    table
        .models
        .get(&key)
        .and_then(|m| m.get(&format))
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_attempts_and_failures_per_model_and_switches_hashline_to_search_replace() {
        let dir = crate::harness::test_dir("edit-format-stats");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let model = "devstral-small2-24b-q4_k_m";
        let other = "qwen3-coder-30b-a3b";

        assert_eq!(
            detect_format(
                "search_replace",
                r#"{"old_string":"12:ab","new_string":"x"}"#
            ),
            EditFormat::Hashline
        );
        assert_eq!(
            detect_format(
                "search_replace",
                r#"{"old_string":"fn a() {}","new_string":"fn b() {}"}"#
            ),
            EditFormat::SearchReplace
        );
        assert_eq!(detect_format("apply_patch", "{}"), EditFormat::ApplyPatch);
        assert_eq!(detect_format("write", "{}"), EditFormat::Write);

        let d1 = record(&dir, model, EditFormat::Hashline, false, Some("stale tag"));
        assert!(!d1.switched_to_search_replace);
        assert!(!prefer_search_replace(&dir, model));

        let d2 = record(
            &dir,
            model,
            EditFormat::Hashline,
            false,
            Some("stale tag 2"),
        );
        assert!(d2.switched_to_search_replace);
        assert!(prefer_search_replace(&dir, model));
        assert!(!prefer_search_replace(&dir, other));

        let st = stats(&dir, model, EditFormat::Hashline);
        assert_eq!(st.attempts, 2);
        assert_eq!(st.failures, 2);
        assert_eq!(st.last_error.as_deref(), Some("stale tag 2"));
        assert!(path_for(&dir).exists());

        let _ = std::fs::remove_dir_all(dir);
    }
}
