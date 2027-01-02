//! Per-model, per-edit-format attempt and failure tracking (local only, never uploaded).
//!
//! Each model starts in the format its capability record names. When a model
//! repeatedly fails hashline edits, the harness switches that model to plain
//! `search_replace` exact text, and a model whose plain edits keep failing
//! moves to hashline. Repeated unrecovered failures still feed into the
//! 2-strike escalation ladder with the last edit format and error.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use nyx_core::local_facts::routing::EditStyle;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::route::local_ladder::records;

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

/// One model, however it was named: catalog id, added file id or file stem.
#[derive(Debug, Clone)]
struct Known {
    key: String,
    /// The format its capability record starts it in.
    start: EditFormat,
}

/// How long a model's identity and starting format are remembered.
const REMEMBER: Duration = Duration::from_secs(300);

type Seen = HashMap<(PathBuf, String), (Instant, Known)>;
static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(Default::default);

fn known(config_dir: &Path, model_id: &str) -> Known {
    let bare = normalize_model_id(model_id);
    let slot = (config_dir.to_path_buf(), bare.clone());
    let lock = || SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, hit)) = lock().get(&slot)
        && at.elapsed() < REMEMBER
    {
        return hit.clone();
    }
    let found = identify(config_dir, &bare);
    let mut seen = lock();
    if seen.len() > 64 {
        seen.clear();
    }
    seen.insert(slot, (Instant::now(), found.clone()));
    found
}

fn identify(config_dir: &Path, bare: &str) -> Known {
    let unknown = || Known {
        key: bare.to_string(),
        start: EditFormat::Hashline,
    };
    if bare.is_empty() {
        return unknown();
    }
    let file = if bare.ends_with(".gguf") {
        bare.to_string()
    } else {
        format!("{bare}.gguf")
    };
    let catalog = nyx_core::local_setup::model_by_id(bare)
        .or_else(|| crate::route::local_swap::catalog_for(Path::new(&file)));
    let id = match catalog {
        Some(m) => m.id.to_string(),
        None => records::resolve(config_dir, bare)
            .or_else(|| records::resolve(config_dir, &file))
            .map_or_else(|| bare.to_string(), |r| r.id),
    };
    let Some(record) = records::record_for(config_dir, &id) else {
        return unknown();
    };
    Known {
        key: normalize_model_id(&id),
        start: match record.execution.edit_format {
            EditStyle::Hashline => EditFormat::Hashline,
            EditStyle::SearchReplace => EditFormat::SearchReplace,
            EditStyle::ApplyPatch => EditFormat::ApplyPatch,
            EditStyle::Write => EditFormat::Write,
        },
    }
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

/// Whether a model that starts in `start` now edits by plain text.
fn chooses_search_replace(
    start: EditFormat,
    by_format: &BTreeMap<EditFormat, FormatStats>,
) -> bool {
    if start == EditFormat::Hashline {
        return should_prefer_search_replace(by_format);
    }
    let Some(plain) = by_format.get(&EditFormat::SearchReplace) else {
        return true;
    };
    let plain_bad = plain.consecutive_failures >= 3
        || (plain.attempts >= 4 && plain.failures.saturating_mul(2) > plain.attempts);
    !plain_bad || should_prefer_search_replace(by_format)
}

/// Record one edit attempt for `(model_id, format)` strictly on local disk.
pub fn record(
    config_dir: &Path,
    model_id: &str,
    format: EditFormat,
    ok: bool,
    error: Option<&str>,
) -> EditFormatDecision {
    let Known { key, start } = known(config_dir, model_id);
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
    let was_preferring_sr = chooses_search_replace(start, by_format);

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
    let now_preferring_sr = chooses_search_replace(start, by_format);
    let snapshot = table.clone();
    drop(tables);
    save_table(config_dir, &snapshot);

    EditFormatDecision {
        switched_to_search_replace: !was_preferring_sr && now_preferring_sr,
        failure_rate,
    }
}

/// The format `model_id` edits in: the one its capability record names, until
/// its own results here say the other works better.
pub fn chosen(config_dir: &Path, model_id: &str) -> EditFormat {
    let Known { key, start } = known(config_dir, model_id);
    if key.is_empty() {
        return start;
    }
    let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
    let table = tables
        .entry(config_dir.to_path_buf())
        .or_insert_with(|| load_table(config_dir));
    let none = BTreeMap::new();
    let by_format = table.models.get(&key).unwrap_or(&none);
    match (chooses_search_replace(start, by_format), start) {
        (false, _) => EditFormat::Hashline,
        (true, EditFormat::Hashline) => EditFormat::SearchReplace,
        (true, other) => other,
    }
}

/// True when `model_id` edits by plain `search_replace` text, without anchors.
pub fn prefer_search_replace(config_dir: &Path, model_id: &str) -> bool {
    chosen(config_dir, model_id) != EditFormat::Hashline
}

/// Read persisted statistics for one `(model_id, format)` pair.
#[cfg(test)]
pub fn stats(config_dir: &Path, model_id: &str, format: EditFormat) -> FormatStats {
    let key = known(config_dir, model_id).key;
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

    #[test]
    fn each_model_starts_in_its_records_format_under_any_name() {
        let dir = crate::harness::test_dir("edit-format-choice");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let coder = "devstral-small2-24b-q4_k_m";
        let coder_file = "Devstral-Small-2-24B-Instruct-2512-Q4_K_M";
        let small = "qwen3-4b-q4_k_m";

        assert_eq!(chosen(&dir, coder), EditFormat::Hashline);
        assert_eq!(chosen(&dir, coder_file), EditFormat::Hashline);
        assert_eq!(chosen(&dir, small), EditFormat::SearchReplace);
        assert!(prefer_search_replace(&dir, "Qwen3-4B-Q4_K_M"));
        assert_eq!(chosen(&dir, "unlisted-model"), EditFormat::Hashline);

        // Recorded by id, read back by file name.
        record(&dir, coder, EditFormat::Hashline, false, Some("stale"));
        let d = record(&dir, coder, EditFormat::Hashline, false, Some("stale"));
        assert!(d.switched_to_search_replace);
        assert!(prefer_search_replace(&dir, coder_file));

        // Plain edits that keep failing move a model to anchors.
        for _ in 0..2 {
            record(
                &dir,
                small,
                EditFormat::SearchReplace,
                false,
                Some("no match"),
            );
        }
        assert_eq!(chosen(&dir, small), EditFormat::SearchReplace);
        record(
            &dir,
            small,
            EditFormat::SearchReplace,
            false,
            Some("no match"),
        );
        assert_eq!(chosen(&dir, small), EditFormat::Hashline);
        let _ = std::fs::remove_dir_all(dir);
    }
}
