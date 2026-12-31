//! Local-only JSONL logging of coding task token usage, split by planner and executor.
//!
//! Shared record format used by both normal coding turns and hybrid
//! planner/executor runs (`route::hybrid`). Stored locally under
//! `{config_dir}/local/coding_task_tokens.jsonl` and never uploaded.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "coding_task_tokens.jsonl";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodingRole {
    Planner,
    Executor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodingLane {
    Local,
    FreeCloud,
    Paid,
}

/// Token and call counts for one role (planner or executor) in a coding task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleTokens {
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<CodingLane>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub calls: u32,
}

impl RoleTokens {
    pub fn record(&mut self, model: &str, lane: CodingLane, usage: &crate::Usage) {
        if !model.trim().is_empty() {
            self.model = model.trim().to_string();
        }
        self.lane = Some(lane);
        self.input_tokens = self.input_tokens.saturating_add(usage.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(usage.cached_tokens);
        self.calls = self.calls.saturating_add(1);
    }
}

/// One JSONL record written locally at the end of a coding task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodingTaskLog {
    pub ts_ms: u64,
    pub session_id: String,
    pub task_id: String,
    pub planner: RoleTokens,
    pub executor: RoleTokens,
    pub retries: u32,
    pub escalations: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_passed: Option<bool>,
}

/// In-memory accumulator for a single coding turn/task.
#[derive(Debug, Clone, Default)]
pub struct CodingTaskTracker {
    session_id: String,
    task_id: String,
    planner: RoleTokens,
    executor: RoleTokens,
    retries: u32,
    escalations: u32,
    verify_passed: Option<bool>,
}

impl CodingTaskTracker {
    pub fn new(session_id: impl Into<String>, task_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            task_id: task_id.into(),
            ..Self::default()
        }
    }

    pub fn record_call(
        &mut self,
        role: CodingRole,
        model: &str,
        lane: CodingLane,
        usage: &crate::Usage,
    ) {
        match role {
            CodingRole::Planner => self.planner.record(model, lane, usage),
            CodingRole::Executor => self.executor.record(model, lane, usage),
        }
    }

    pub fn note_retry(&mut self) {
        self.retries = self.retries.saturating_add(1);
    }

    pub fn note_escalation(&mut self) {
        self.escalations = self.escalations.saturating_add(1);
    }

    pub fn set_verify_passed(&mut self, passed: bool) {
        self.verify_passed = Some(passed);
    }

    pub fn has_activity(&self) -> bool {
        self.planner.calls > 0
            || self.executor.calls > 0
            || self.retries > 0
            || self.escalations > 0
            || self.verify_passed.is_some()
    }

    pub fn into_log(self, ts_ms: u64) -> CodingTaskLog {
        CodingTaskLog {
            ts_ms,
            session_id: self.session_id,
            task_id: self.task_id,
            planner: self.planner,
            executor: self.executor,
            retries: self.retries,
            escalations: self.escalations,
            verify_passed: self.verify_passed,
        }
    }
}

/// Classify a call's routing lane for token logging.
pub fn lane_of(model: &str, on_device: bool, on_free: bool) -> CodingLane {
    if on_device || super::local::is_local(model) {
        CodingLane::Local
    } else if on_free || super::providers::is_free_model(model) {
        CodingLane::FreeCloud
    } else {
        CodingLane::Paid
    }
}

pub fn log_path(config_dir: &Path) -> PathBuf {
    config_dir.join("local").join(FILE_NAME)
}

/// Append one coding task log record to local disk only. Never uploads anything.
pub fn append(config_dir: &Path, log: &CodingTaskLog) -> Result<(), String> {
    let path = log_path(config_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let line = serde_json::to_string(log).map_err(|e| e.to_string())?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

/// Read all locally logged coding task token records for `config_dir`.
pub fn read_all(config_dir: &Path) -> Vec<CodingTaskLog> {
    let path = log_path(config_dir);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| serde_json::from_str::<CodingTaskLog>(line).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_planner_and_executor_tokens_separately_to_local_disk() {
        let dir = crate::harness::test_dir("coding-tokens");
        let mut tracker = CodingTaskTracker::new("sess-1", "task-1");
        tracker.record_call(
            CodingRole::Planner,
            "grok-4.7",
            lane_of("grok-4.7", false, false),
            &crate::Usage {
                input_tokens: 1_200,
                output_tokens: 300,
                cached_tokens: 400,
                ..crate::Usage::default()
            },
        );
        tracker.record_call(
            CodingRole::Executor,
            "qwen3-coder-30b-a3b",
            lane_of("qwen3-coder-30b-a3b", true, false),
            &crate::Usage {
                input_tokens: 2_500,
                output_tokens: 600,
                cached_tokens: 1_000,
                ..crate::Usage::default()
            },
        );
        tracker.note_retry();
        tracker.note_escalation();
        assert!(tracker.has_activity());
        append(&dir, &tracker.into_log(123_456)).unwrap();

        let records = read_all(&dir);
        assert_eq!(records.len(), 1);
        let r = &records[0];
        assert_eq!(r.planner.model, "grok-4.7");
        assert_eq!(r.planner.lane, Some(CodingLane::Paid));
        assert_eq!(r.planner.input_tokens, 1_200);
        assert_eq!(r.planner.output_tokens, 300);
        assert_eq!(r.planner.cached_tokens, 400);
        assert_eq!(r.executor.model, "qwen3-coder-30b-a3b");
        assert_eq!(r.executor.lane, Some(CodingLane::Local));
        assert_eq!(r.executor.input_tokens, 2_500);
        assert_eq!(r.executor.output_tokens, 600);
        assert_eq!(r.executor.cached_tokens, 1_000);
        assert_eq!(r.retries, 1);
        assert_eq!(r.escalations, 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
