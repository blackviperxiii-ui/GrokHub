//! Explicit allowlisted collection payloads (never raw store dumps).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hub_sync::SyncHlc;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkCardPayload {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub status: String,
    /// Fractional order key so concurrent moves converge.
    #[serde(default)]
    pub order_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub priority: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<u64>,
    /// Synced chat link only when that chat is allowed to sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub step_titles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenLoopPayload {
    pub key: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub opened_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_ms: Option<u64>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub accepted: bool,
    /// Chat that opened the loop, when known and syncable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_chat: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatStatePayload {
    pub session_id: String,
    /// Explicit pinned value — never a toggle.
    pub pinned: bool,
    pub pinned_hlc: SyncHlc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_hlc: Option<SyncHlc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFolderPayload {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub order_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeStatePayload {
    /// Stable cross-device key.
    pub key: String,
    #[serde(default)]
    pub source: String,
    pub read: bool,
    pub dismissed: bool,
    pub state_hlc: SyncHlc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintPayload {
    /// spool | usage | calibration | rating
    pub subtype: String,
    pub printer_sync_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spool_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grams: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grams_delta: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearningBeliefPayload {
    pub subject: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub standing: String,
    #[serde(default)]
    pub first_ms: u64,
    #[serde(default)]
    pub last_ms: u64,
    /// Per-origin contribution digests so relays do not double-count.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origin_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearningHabitPayload {
    pub subject: String,
    #[serde(default)]
    pub skill: String,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origin_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutinePayload {
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// Mandatory owner — reject when empty.
    pub owner_device_id: String,
    #[serde(default)]
    pub ownership_epoch: u64,
    /// Claimant waiting for the current owner to acknowledge a handoff.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pending_owner: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub pending_epoch: u64,
    /// Wall clock when the pending claim was filed (ms), for offline timeout.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub pending_claimed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trigger_labels: Vec<String>,
    /// Portable instruction steps only (no local shell/scripts/env).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub portable_steps: Vec<String>,
    #[serde(default)]
    pub timezone: String,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationPayload {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub schedule: String,
    #[serde(default)]
    pub time: String,
    /// Portable instructions only — never local check_command / env / credentials.
    #[serde(default)]
    pub instructions: String,
    pub owner_device_id: String,
    #[serde(default)]
    pub ownership_epoch: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}
