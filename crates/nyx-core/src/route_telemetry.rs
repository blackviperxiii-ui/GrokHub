//! Local-only SQLite routing telemetry and per-tier threshold auto-tuner.
//!
//! Records lightweight, non-content routing telemetry strictly on-device
//! (never synced or uploaded). Writes happen asynchronously off the routing
//! hot path through [`AsyncTelemetryWriter`]. Periodically (every 100 turns or
//! weekly) the tuner evaluates escalation pressure, user overrides, and live
//! throughput against the startup micro-benchmark baseline, while enforcing
//! hard per-tier anti-collapse clamps so `Auto (Local-First)` never silently
//! turns into 100% cloud on healthy hardware.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::hardware_tier::{HardwarePlan, HardwareTier};

/// Local-only SQLite database path under the config directory.
pub const DB_FILE: &str = "local/routing_telemetry.sqlite";
/// Persisted per-class escalation thresholds beside `local/hardware_tier.json`.
pub const THRESHOLDS_FILE: &str = "local/route_thresholds.json";

/// Current SQLite schema version (`PRAGMA user_version`).
pub const SCHEMA_VERSION: i32 = 3;
/// Current JSON schema version for [`TunedThresholds`].
pub const THRESHOLDS_VERSION: u32 = 1;

/// Default retention age in days.
pub const RETENTION_DAYS: u64 = 90;
/// Default retention age in milliseconds.
pub const RETENTION_MS: u64 = RETENTION_DAYS * 86_400_000;
/// Default maximum rows kept in `routing_telemetry`.
pub const MAX_ROWS: usize = 50_000;

/// Run tuning after this many new turns.
pub const TUNE_EVERY_TURNS: u64 = 100;
/// Run tuning at least this often (7 days).
pub const TUNE_EVERY_MS: u64 = 7 * 86_400_000;
/// Combined `auto_escalated` + `user_override=retry_frontier` share above
/// which a task class's local threshold is lowered.
pub const ESCALATION_PRESSURE_LIMIT: f64 = 0.20;
/// `user_override=keep_local` share above which a task class's local threshold
/// is nudged upward.
pub const KEEP_LOCAL_PRESSURE_LIMIT: f64 = 0.20;
/// Points to adjust a class's threshold per tune run.
pub const THRESHOLD_STEP: u8 = 5;
/// Fractional drop in live `tg_tps` below the startup micro-benchmark baseline
/// that triggers a silent re-probe.
pub const TPS_DROP_FRACTION: f64 = 0.30;
/// Minimum samples in a task class before adjusting its threshold.
pub const MIN_CLASS_SAMPLES: usize = 10;
/// Minimum idle local throughput samples before evaluating re-probe trigger.
pub const MIN_TPS_SAMPLES: usize = 5;
/// Cooldown between automatic silent re-probes (24 hours).
pub const REPROBE_COOLDOWN_MS: u64 = 24 * 60 * 60 * 1000;

/// Bounded queue capacity for the asynchronous writer thread.
pub const ASYNC_QUEUE_CAPACITY: usize = 1024;
/// Run retention pruning on the writer thread after this many inserted rows.
pub const PRUNE_EVERY_WRITES: u64 = 100;

/// Bounds of the free cloud lane's difficulty bar, whatever it was seeded with.
pub const FREE_BAR_FLOOR: u8 = 20;
pub const FREE_BAR_CEILING: u8 = 80;
/// How far tuning may move a class's free bar from its seed.
pub const FREE_SHIFT_MIN: i16 = -40;
pub const FREE_SHIFT_MAX: i16 = 10;
/// Points a reliable class's free bar rises per tune run.
pub const FREE_RAISE_STEP: i16 = 1;
/// A class under this share of weak free answers counts as reliable.
pub const FREE_RELIABLE_LIMIT: f64 = 0.05;

const META_LAST_TUNED_ROW_ID: &str = "last_tuned_row_id";
const META_LAST_TUNED_AT_MS: &str = "last_tuned_at_ms";
const META_LAST_REPROBE_AT_MS: &str = "last_reprobe_at_ms";

const SCHEMA_V1: &str = "
CREATE TABLE routing_telemetry (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    timestamp INTEGER NOT NULL,
    hardware_tier INTEGER NOT NULL CHECK(hardware_tier BETWEEN 0 AND 3),
    hardware_fingerprint TEXT NOT NULL DEFAULT '',
    os_backend TEXT NOT NULL,
    task_class TEXT NOT NULL DEFAULT 'general',
    route_target TEXT NOT NULL CHECK(route_target IN ('local','frontier')),
    route_stage INTEGER NOT NULL CHECK(route_stage BETWEEN 0 AND 4),
    route_reason_code TEXT NOT NULL,
    was_warm INTEGER NOT NULL CHECK(was_warm IN (0,1)),
    prompt_tokens INTEGER NOT NULL CHECK(prompt_tokens >= 0),
    ttft_ms INTEGER,
    tg_tps REAL,
    tool_failures INTEGER NOT NULL DEFAULT 0 CHECK(tool_failures >= 0),
    auto_escalated INTEGER NOT NULL DEFAULT 0 CHECK(auto_escalated IN (0,1)),
    user_override TEXT CHECK(user_override IS NULL OR user_override IN ('retry_frontier','keep_local')),
    contention_state TEXT NOT NULL
) STRICT;
CREATE INDEX idx_routing_telemetry_ts ON routing_telemetry(timestamp);
CREATE INDEX idx_routing_telemetry_class_ts ON routing_telemetry(task_class, timestamp);
CREATE TABLE telemetry_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
PRAGMA user_version = 1;
";

/// Auto-Route 7. `route_target` keeps saying whether a row ran on this
/// computer; `route_lane` splits the rest into free and paid.
const SCHEMA_V2: &str = "
ALTER TABLE routing_telemetry ADD COLUMN route_lane TEXT NOT NULL DEFAULT 'frontier'
    CHECK(route_lane IN ('local','free_cloud','frontier'));
ALTER TABLE routing_telemetry ADD COLUMN origin_lane TEXT
    CHECK(origin_lane IS NULL OR origin_lane IN ('local','free_cloud','frontier'));
ALTER TABLE routing_telemetry ADD COLUMN task_kind TEXT NOT NULL DEFAULT '';
ALTER TABLE routing_telemetry ADD COLUMN model_id TEXT NOT NULL DEFAULT '';
ALTER TABLE routing_telemetry ADD COLUMN estimated_frontier_tokens_saved INTEGER NOT NULL DEFAULT 0
    CHECK(estimated_frontier_tokens_saved >= 0);
ALTER TABLE routing_telemetry ADD COLUMN estimated_cost_saved_usd REAL NOT NULL DEFAULT 0
    CHECK(estimated_cost_saved_usd >= 0);
ALTER TABLE routing_telemetry ADD COLUMN free_quota_band TEXT
    CHECK(free_quota_band IS NULL OR free_quota_band IN ('plenty','limited','reserve','spent'));
UPDATE routing_telemetry SET route_lane = route_target;
PRAGMA user_version = 2;
";

/// Turn outcomes, swap costs and fallback reasons. Every column is nullable,
/// so rows from before read back empty.
const SCHEMA_V3: &str = "
ALTER TABLE routing_telemetry ADD COLUMN conversation_id TEXT;
ALTER TABLE routing_telemetry ADD COLUMN turn_index INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN turn_success INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN resident_model_before TEXT;
ALTER TABLE routing_telemetry ADD COLUMN swapped INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN swap_cost_ms INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN difficulty_score REAL;
ALTER TABLE routing_telemetry ADD COLUMN knn_confidence REAL;
ALTER TABLE routing_telemetry ADD COLUMN knn_confidence_calibrated REAL;
ALTER TABLE routing_telemetry ADD COLUMN ctx_fill_pct REAL;
ALTER TABLE routing_telemetry ADD COLUMN retry_count INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN user_correction INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN has_image INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN needs_tools INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN loop_detected INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN test_or_lint_passed INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN served_model TEXT;
ALTER TABLE routing_telemetry ADD COLUMN routed_model TEXT;
ALTER TABLE routing_telemetry ADD COLUMN fallback_reason TEXT;
ALTER TABLE routing_telemetry ADD COLUMN local_tried TEXT;
ALTER TABLE routing_telemetry ADD COLUMN task_level TEXT;
ALTER TABLE routing_telemetry ADD COLUMN under_powered INTEGER;
ALTER TABLE routing_telemetry ADD COLUMN active_ms INTEGER;
CREATE INDEX idx_routing_telemetry_conv ON routing_telemetry(conversation_id, id);
PRAGMA user_version = 3;
";

/// Every column [`decode_row`] reads, in its order.
const COLUMNS: &str = "id, timestamp, hardware_tier, hardware_fingerprint, os_backend,
    task_class, route_target, route_stage, route_reason_code,
    was_warm, prompt_tokens, ttft_ms, tg_tps, tool_failures,
    auto_escalated, user_override, contention_state,
    route_lane, origin_lane, task_kind, model_id,
    estimated_frontier_tokens_saved, estimated_cost_saved_usd, free_quota_band,
    conversation_id, turn_index, turn_success, resident_model_before, swapped,
    swap_cost_ms, difficulty_score, knn_confidence, knn_confidence_calibrated,
    ctx_fill_pct, retry_count, user_correction, has_image, needs_tools, loop_detected,
    test_or_lint_passed, served_model, routed_model, fallback_reason, local_tried,
    task_level, under_powered, active_ms";

/// Rows that say something about this computer's model. What the free cloud
/// models got right or wrong tunes their own bar only.
const LOCAL_EVIDENCE: &str = "COALESCE(origin_lane, '') <> 'free_cloud'
    AND (route_lane <> 'free_cloud' OR origin_lane = 'local')";

fn err(e: impl std::fmt::Display) -> String {
    format!("Routing telemetry: {e}")
}

/// Target selected by the router for a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteTarget {
    Local,
    Frontier,
}

impl RouteTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Frontier => "frontier",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "local" => Ok(Self::Local),
            "frontier" => Ok(Self::Frontier),
            other => Err(err(format!("unknown route_target `{other}`"))),
        }
    }
}

/// The cost lane a turn ran in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteLane {
    Local,
    FreeCloud,
    Frontier,
}

impl RouteLane {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::FreeCloud => "free_cloud",
            Self::Frontier => "frontier",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "local" => Ok(Self::Local),
            "free_cloud" => Ok(Self::FreeCloud),
            "frontier" => Ok(Self::Frontier),
            other => Err(err(format!("unknown route_lane `{other}`"))),
        }
    }
}

/// How much of the day's free requests was left when a turn was routed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaBand {
    /// Over half.
    Plenty,
    /// Between the reserve and half.
    Limited,
    /// The last fifth.
    Reserve,
    /// Nothing, or OpenRouter refuses free requests for now.
    Spent,
}

impl QuotaBand {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plenty => "plenty",
            Self::Limited => "limited",
            Self::Reserve => "reserve",
            Self::Spent => "spent",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "plenty" => Ok(Self::Plenty),
            "limited" => Ok(Self::Limited),
            "reserve" => Ok(Self::Reserve),
            "spent" => Ok(Self::Spent),
            other => Err(err(format!("unknown free_quota_band `{other}`"))),
        }
    }
}

/// Stage of the 5-stage auto-router that produced the decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum RouteStage {
    /// Stage 0: user pin, privacy/offline mode, or explicit override.
    Stage0PinPrivacy = 0,
    /// Stage 1: resource and contention gate.
    Stage1ResourceGate = 1,
    /// Stage 2: tier-adjusted complexity and context gate.
    Stage2ComplexityContext = 2,
    /// Stage 3: sticky session and warm-model cost gate.
    Stage3StickyWarm = 3,
    /// Stage 4: runtime escalation after consecutive failures.
    Stage4RuntimeEscalation = 4,
}

impl RouteStage {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(v: u8) -> Result<Self, String> {
        match v {
            0 => Ok(Self::Stage0PinPrivacy),
            1 => Ok(Self::Stage1ResourceGate),
            2 => Ok(Self::Stage2ComplexityContext),
            3 => Ok(Self::Stage3StickyWarm),
            4 => Ok(Self::Stage4RuntimeEscalation),
            other => Err(err(format!("unknown route_stage `{other}`"))),
        }
    }
}

/// Explicit user override emitted by the UI route pill actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserOverride {
    RetryFrontier,
    KeepLocal,
}

impl UserOverride {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RetryFrontier => "retry_frontier",
            Self::KeepLocal => "keep_local",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "retry_frontier" => Ok(Self::RetryFrontier),
            "keep_local" => Ok(Self::KeepLocal),
            other => Err(err(format!("unknown user_override `{other}`"))),
        }
    }
}

/// Contention state observed when the turn was routed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentionState {
    #[default]
    Idle,
    Contended,
    ContendedGame,
    ContendedFullscreen,
    ContendedThermal,
    ContendedBattery,
    ContendedLowPower,
    ContendedHeavyApp,
    ContendedGpu,
    ContendedHeadroom,
}

impl ContentionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Contended => "contended",
            Self::ContendedGame => "contended_game",
            Self::ContendedFullscreen => "contended_fullscreen",
            Self::ContendedThermal => "contended_thermal",
            Self::ContendedBattery => "contended_battery",
            Self::ContendedLowPower => "contended_low_power",
            Self::ContendedHeavyApp => "contended_heavy_app",
            Self::ContendedGpu => "contended_gpu",
            Self::ContendedHeadroom => "contended_headroom",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "idle" => Ok(Self::Idle),
            "contended" => Ok(Self::Contended),
            "contended_game" => Ok(Self::ContendedGame),
            "contended_fullscreen" => Ok(Self::ContendedFullscreen),
            "contended_thermal" => Ok(Self::ContendedThermal),
            "contended_battery" => Ok(Self::ContendedBattery),
            "contended_low_power" => Ok(Self::ContendedLowPower),
            "contended_heavy_app" => Ok(Self::ContendedHeavyApp),
            "contended_gpu" => Ok(Self::ContendedGpu),
            "contended_headroom" => Ok(Self::ContendedHeadroom),
            other => Err(err(format!("unknown contention_state `{other}`"))),
        }
    }

    pub fn is_idle(self) -> bool {
        matches!(self, Self::Idle)
    }
}

/// Formats a normalized cross-platform `<os>/<backend>` identifier.
pub fn format_os_backend(os: &str, backend: &str) -> String {
    let os_norm = normalize_label(os, "unknown", 24).to_ascii_lowercase();
    let backend_norm = normalize_label(backend, "cpu", 24).to_ascii_lowercase();
    format!("{os_norm}/{backend_norm}")
}

/// Restricts a metadata label to short ASCII identifier characters so prompt
/// text, paths, or whitespace can never enter the telemetry database.
pub fn normalize_label(raw: &str, fallback: &str, max_len: usize) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '/' | '-'))
        .take(max_len)
        .collect();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn tier_from_level(level: u8) -> Result<HardwareTier, String> {
    match level {
        0 => Ok(HardwareTier::Tier0),
        1 => Ok(HardwareTier::Tier1),
        2 => Ok(HardwareTier::Tier2),
        3 => Ok(HardwareTier::Tier3),
        other => Err(err(format!("unknown hardware_tier `{other}`"))),
    }
}

fn sanitize_tps(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite() && *x > 0.0)
}

/// What schema v3 adds to a row. `None` is stored as NULL: the value wasn't
/// known, or the row predates v3.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnDetail {
    /// [`conversation_hash`] of the chat. Never the raw id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    /// Zero-based user turn in the chat. Every call of one turn shares it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_index: Option<u32>,
    /// The call finished without an error or a local strike-out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_success: Option<bool>,
    /// The local model loaded before the turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resident_model_before: Option<String>,
    /// The call replaced one local model with another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swapped: Option<bool>,
    /// Measured local load time. A cold start has a cost and no swap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap_cost_ms: Option<u64>,
    /// The router's difficulty, 0 to 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub difficulty_score: Option<f64>,
    /// Weighted vote share of the top lane among the nearest neighbours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knn_confidence: Option<f64>,
    /// The same confidence after calibration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knn_confidence_calibrated: Option<f64>,
    /// Context tokens over the model's window, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctx_fill_pct: Option<f64>,
    /// Retries and failovers in this turn so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_count: Option<u32>,
    /// The user said this turn's answer was wrong.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_correction: Option<bool>,
    /// The ask carries a picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_image: Option<bool>,
    /// The call offered or planned tools.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_tools: Option<bool>,
    /// The turn repeated itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_detected: Option<bool>,
    /// Outcome of the tests or lint that ran after this call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_or_lint_passed: Option<bool>,
    /// The model that answered. On this computer, the one really loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub served_model: Option<String>,
    /// The model the router first picked for the call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routed_model: Option<String>,
    /// Why the call ran online: one of [`FALLBACK_CODES`], [`USER_CHOICE`],
    /// or the router's own rule id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Local models tried in this turn, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub local_tried: Vec<String>,
    /// `light`, `standard`, `heavy` or `extreme`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_level: Option<String>,
    /// For a heavy turn with a capable local model installed: whether the
    /// served model fell short.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub under_powered: Option<bool>,
    /// Wall time of the call, load included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_ms: Option<u64>,
}

/// The stored form of a conversation id.
pub fn conversation_hash(conversation_id: &str) -> String {
    crate::skill::sha256_hex_bytes(format!("nyx-route-telemetry:v3:{conversation_id}").as_bytes())
}

/// Context used over the window, in percent. `None` when the window is unknown.
pub fn ctx_fill_pct(tokens: u64, window: Option<u64>) -> Option<f64> {
    window
        .filter(|w| *w > 0)
        .map(|w| tokens as f64 * 100.0 / w as f64)
}

/// One private, on-device routing telemetry event. Holds counts and labels
/// only — never prompts, outputs, secrets, or personal data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryEvent {
    pub timestamp: i64,
    pub hardware_tier: HardwareTier,
    pub hardware_fingerprint: String,
    pub os_backend: String,
    pub task_class: String,
    pub route_target: RouteTarget,
    pub route_stage: RouteStage,
    pub route_reason_code: String,
    pub was_warm: bool,
    pub prompt_tokens: u64,
    pub ttft_ms: Option<u64>,
    pub tg_tps: Option<f64>,
    pub tool_failures: u32,
    pub auto_escalated: bool,
    pub user_override: Option<UserOverride>,
    pub contention_state: ContentionState,
    pub route_lane: RouteLane,
    /// The lane that had the turn before `route_lane` took it over, or that
    /// gave the reply a one-click override is about.
    pub origin_lane: Option<RouteLane>,
    /// The cost router's task class (`short_edit`), beside the router's own
    /// `task_class`.
    pub task_kind: String,
    /// The answering model's public id. Empty for a file on this computer
    /// the app has no name for.
    pub model_id: String,
    pub estimated_frontier_tokens_saved: u64,
    pub estimated_cost_saved_usd: f64,
    pub free_quota_band: Option<QuotaBand>,
    #[serde(default)]
    pub detail: TurnDetail,
}

/// A persisted row read back from `routing_telemetry`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTelemetryRow {
    pub id: i64,
    pub event: TelemetryEvent,
}

/// Counts removed by a retention pruning pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub expired_deleted: usize,
    pub overflow_deleted: usize,
}

/// Aggregated counters for one task class over a tuning window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClassStats {
    pub total: usize,
    /// Rows with `auto_escalated = 1 OR user_override = 'retry_frontier'`
    /// (counted once per row when both are set).
    pub escalated_or_retry_frontier: usize,
    /// Rows with `user_override = 'keep_local'`.
    pub keep_local: usize,
}

/// Summary of untuned rows for one hardware fingerprint.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TuneWindow {
    pub total_rows: usize,
    pub max_row_id: i64,
    pub oldest_timestamp_ms: Option<u64>,
    pub by_class: BTreeMap<String, ClassStats>,
    /// The free cloud lane's own counts, by [`TelemetryEvent::task_kind`].
    pub free_by_kind: BTreeMap<String, ClassStats>,
    pub local_idle_tg_tps: Vec<f64>,
}

/// Local-only SQLite store for routing telemetry.
pub struct TelemetryStore {
    conn: Connection,
}

impl TelemetryStore {
    /// Opens or creates the telemetry database at `path` with user-only
    /// permissions (`0600` on Unix, user-only DACL on Windows), WAL mode, and
    /// schema migrations applied.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(err)?;
        }
        if !path.exists() {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(path) {
                Ok(_) => {
                    #[cfg(windows)]
                    crate::win_acl::restrict_user_only(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(err(e)),
            }
        }
        let mut conn = Connection::open(path).map_err(err)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(err)?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// Opens an in-memory telemetry database with migrations applied.
    pub fn open_in_memory() -> Result<Self, String> {
        let mut conn = Connection::open_in_memory().map_err(err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(err)?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// Returns the database's `PRAGMA user_version`.
    pub fn schema_version(&self) -> Result<i32, String> {
        self.conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(err)
    }

    /// Inserts one telemetry event and returns its row id.
    pub fn insert(&self, event: &TelemetryEvent) -> Result<i64, String> {
        insert_with(&self.conn, event)
    }

    /// Inserts a batch of telemetry events inside a single `IMMEDIATE`
    /// transaction.
    pub fn insert_batch(&mut self, events: &[TelemetryEvent]) -> Result<usize, String> {
        if events.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        for event in events {
            insert_with(&tx, event)?;
        }
        tx.commit().map_err(err)?;
        Ok(events.len())
    }

    /// Inserts a batch of telemetry events inside a single `IMMEDIATE`
    /// transaction and returns the inserted row ids in input order.
    pub fn insert_batch_returning_ids(
        &mut self,
        events: &[TelemetryEvent],
    ) -> Result<Vec<i64>, String> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let mut ids = Vec::with_capacity(events.len());
        for event in events {
            ids.push(insert_with(&tx, event)?);
        }
        tx.commit().map_err(err)?;
        Ok(ids)
    }

    /// Writes finalized estimated savings onto previously inserted rows for a
    /// succeeded tracked turn inside one `IMMEDIATE` transaction.
    pub fn apply_turn_savings(&mut self, updates: &[(i64, u64, f64)]) -> Result<(), String> {
        if updates.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        {
            let mut stmt = tx
                .prepare(
                    "UPDATE routing_telemetry
                     SET estimated_frontier_tokens_saved = ?1,
                         estimated_cost_saved_usd = ?2
                     WHERE id = ?3",
                )
                .map_err(err)?;
            for &(row_id, tokens, usd) in updates {
                let safe_tokens = i64::try_from(tokens).unwrap_or(i64::MAX);
                let safe_usd = if usd.is_finite() { usd.max(0.0) } else { 0.0 };
                stmt.execute(params![safe_tokens, safe_usd, row_id])
                    .map_err(err)?;
            }
        }
        tx.commit().map_err(err)?;
        Ok(())
    }

    /// Marks the newest row of one conversation as corrected by the user and
    /// failed. Returns whether there was one.
    pub fn mark_correction(&self, conversation_hash: &str) -> Result<bool, String> {
        let changed = self
            .conn
            .execute(
                "UPDATE routing_telemetry SET user_correction = 1, turn_success = 0
                 WHERE id = (SELECT MAX(id) FROM routing_telemetry WHERE conversation_id = ?1)",
                [conversation_hash],
            )
            .map_err(err)?;
        Ok(changed > 0)
    }

    /// Writes what happened after a turn's calls onto that turn's rows.
    pub fn settle_turn(&mut self, settle: &TurnSettle) -> Result<(), String> {
        const TURN: &str = "conversation_id = ?1 AND turn_index = ?2";
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let (conv, turn) = (&settle.conversation_id, i64::from(settle.turn_index));
        let last = format!("id = (SELECT MAX(id) FROM routing_telemetry WHERE {TURN})");
        let run = |set: &str, rows: &str| {
            tx.execute(
                &format!("UPDATE routing_telemetry SET {set} WHERE {rows}"),
                params![conv, turn],
            )
            .map_err(err)
        };
        if settle.struck_out {
            run(
                "turn_success = 0",
                &format!("{TURN} AND route_target = 'local'"),
            )?;
        }
        if settle.loop_detected {
            run("loop_detected = 1", &last)?;
        }
        if let Some(passed) = settle.test_or_lint_passed {
            let set = format!("test_or_lint_passed = {}", i64::from(passed));
            run(&set, &last)?;
        }
        tx.commit().map_err(err)
    }

    /// Rows of user turns written at or after `since_ms`, oldest first.
    pub fn turns_since(&self, since_ms: u64) -> Result<Vec<StoredTelemetryRow>, String> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM routing_telemetry
                 WHERE timestamp >= ?1 AND conversation_id IS NOT NULL AND turn_index IS NOT NULL
                 ORDER BY id"
            ))
            .map_err(err)?;
        stmt.query_map([i64::try_from(since_ms).unwrap_or(i64::MAX)], decode_row)
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)
    }

    /// The routing report over the `days` before `now_ms`.
    pub fn report(&self, now_ms: u64, days: u64) -> Result<RouteReport, String> {
        let since = now_ms.saturating_sub(days.saturating_mul(86_400_000));
        Ok(RouteReport::of(&self.turns_since(since)?))
    }

    /// Returns the total number of stored telemetry rows.
    pub fn count(&self) -> Result<usize, String> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM routing_telemetry", [], |r| r.get(0))
            .map_err(err)?;
        Ok(usize::try_from(n.max(0)).unwrap_or(0))
    }

    /// Returns the most recent `limit` rows, newest first.
    pub fn recent(&self, limit: usize) -> Result<Vec<StoredTelemetryRow>, String> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM routing_telemetry
                 ORDER BY timestamp DESC, id DESC
                 LIMIT ?1"
            ))
            .map_err(err)?;
        let rows = stmt
            .query_map([limit as i64], decode_row)
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(rows)
    }

    /// Prunes rows older than `retention_ms` relative to `now_ms`, then trims
    /// oldest rows so at most `max_rows` remain.
    pub fn prune(
        &self,
        now_ms: u64,
        retention_ms: u64,
        max_rows: usize,
    ) -> Result<PruneReport, String> {
        let cutoff = i64::try_from(now_ms.saturating_sub(retention_ms)).unwrap_or(i64::MAX);
        let expired_deleted = self
            .conn
            .execute(
                "DELETE FROM routing_telemetry WHERE timestamp < ?1",
                [cutoff],
            )
            .map_err(err)?;
        let overflow_deleted = self
            .conn
            .execute(
                "DELETE FROM routing_telemetry
                 WHERE id IN (
                     SELECT id FROM routing_telemetry
                     ORDER BY timestamp DESC, id DESC
                     LIMIT -1 OFFSET ?1
                 )",
                [max_rows as i64],
            )
            .map_err(err)?;
        Ok(PruneReport {
            expired_deleted,
            overflow_deleted,
        })
    }

    /// Prunes using [`RETENTION_MS`] (90 days) and [`MAX_ROWS`] (50,000 rows).
    pub fn prune_default(&self, now_ms: u64) -> Result<PruneReport, String> {
        self.prune(now_ms, RETENTION_MS, MAX_ROWS)
    }

    /// Clear all routing telemetry rows and metadata and truncate the WAL.
    pub fn clear_all(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "BEGIN IMMEDIATE;
                 DELETE FROM routing_telemetry;
                 DELETE FROM telemetry_meta;
                 COMMIT;
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .map_err(err)
    }
}

/// Forget learned routing telemetry and tuned thresholds under `config_dir`.
pub fn forget_learned(config_dir: &Path) -> Result<(), String> {
    let db = config_dir.join(DB_FILE);
    if db.exists() {
        let store = TelemetryStore::open(&db)?;
        store.clear_all()?;
    }
    let thresholds = config_dir.join(THRESHOLDS_FILE);
    match std::fs::remove_file(&thresholds) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    }
    Ok(())
}

impl TelemetryStore {
    pub fn meta_u64(&self, key: &str) -> Result<Option<u64>, String> {
        let val: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM telemetry_meta WHERE key = ?1",
                [key],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        Ok(val.and_then(|s| s.parse::<u64>().ok()))
    }

    pub fn set_meta_u64(&self, key: &str, value: u64) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO telemetry_meta(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value.to_string()],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn meta_i64(&self, key: &str) -> Result<Option<i64>, String> {
        let val: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM telemetry_meta WHERE key = ?1",
                [key],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        Ok(val.and_then(|s| s.parse::<i64>().ok()))
    }

    pub fn set_meta_i64(&self, key: &str, value: i64) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO telemetry_meta(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value.to_string()],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Aggregates untuned rows after `after_id`. When `hardware_fingerprint`
    /// is non-empty, only rows matching that fingerprint are included.
    pub fn window_summary(
        &self,
        after_id: i64,
        hardware_fingerprint: &str,
    ) -> Result<TuneWindow, String> {
        let mut window = TuneWindow::default();
        let (total, max_id, oldest): (i64, Option<i64>, Option<i64>) =
            if hardware_fingerprint.is_empty() {
                self.conn
                    .query_row(
                        "SELECT COUNT(*), MAX(id), MIN(timestamp)
                         FROM routing_telemetry
                         WHERE id > ?1",
                        [after_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .map_err(err)?
            } else {
                self.conn
                    .query_row(
                        "SELECT COUNT(*), MAX(id), MIN(timestamp)
                         FROM routing_telemetry
                         WHERE id > ?1 AND hardware_fingerprint = ?2",
                        params![after_id, hardware_fingerprint],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .map_err(err)?
            };
        window.total_rows = usize::try_from(total.max(0)).unwrap_or(0);
        window.max_row_id = max_id.unwrap_or(after_id);
        window.oldest_timestamp_ms = oldest.and_then(|t| u64::try_from(t).ok());

        window.by_class = self.class_stats(
            "task_class",
            LOCAL_EVIDENCE,
            "1",
            after_id,
            hardware_fingerprint,
        )?;
        // An answer counts once, whether it stood or was weak. A limit or an
        // outage is a row of neither kind: it says nothing about the model.
        window.free_by_kind = self.class_stats(
            "task_kind",
            "(route_lane = 'free_cloud' AND user_override IS NULL)
             OR (origin_lane = 'free_cloud' AND (auto_escalated != 0 OR user_override IS NOT NULL))",
            "COALESCE(origin_lane, '') = 'free_cloud'",
            after_id,
            hardware_fingerprint,
        )?;

        let mut tps_stmt = if hardware_fingerprint.is_empty() {
            self.conn
                .prepare(
                    "SELECT tg_tps FROM routing_telemetry
                     WHERE id > ?1
                       AND route_target = 'local'
                       AND contention_state = 'idle'
                       AND tg_tps IS NOT NULL
                       AND tg_tps > 0.0",
                )
                .map_err(err)?
        } else {
            self.conn
                .prepare(
                    "SELECT tg_tps FROM routing_telemetry
                     WHERE id > ?1
                       AND hardware_fingerprint = ?2
                       AND route_target = 'local'
                       AND contention_state = 'idle'
                       AND tg_tps IS NOT NULL
                       AND tg_tps > 0.0",
                )
                .map_err(err)?
        };
        let mut tps_rows = if hardware_fingerprint.is_empty() {
            tps_stmt.query([after_id]).map_err(err)?
        } else {
            tps_stmt
                .query(params![after_id, hardware_fingerprint])
                .map_err(err)?
        };
        while let Some(row) = tps_rows.next().map_err(err)? {
            let tps: f64 = row.get(0).map_err(err)?;
            if tps.is_finite() && tps > 0.0 {
                window.local_idle_tg_tps.push(tps);
            }
        }
        Ok(window)
    }

    /// Counts per `label` over the rows matching `rows`. Only rows matching
    /// `blamed` can count as escalated.
    fn class_stats(
        &self,
        label: &str,
        rows: &str,
        blamed: &str,
        after_id: i64,
        hardware_fingerprint: &str,
    ) -> Result<BTreeMap<String, ClassStats>, String> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {label},
                        COUNT(*),
                        SUM(CASE WHEN ({blamed}) AND (auto_escalated != 0 OR user_override = 'retry_frontier') THEN 1 ELSE 0 END),
                        SUM(CASE WHEN user_override = 'keep_local' THEN 1 ELSE 0 END)
                 FROM routing_telemetry
                 WHERE id > ?1 AND (?2 = '' OR hardware_fingerprint = ?2) AND ({rows})
                 GROUP BY {label}"
            ))
            .map_err(err)?;
        let count = |n: Option<i64>| usize::try_from(n.unwrap_or(0).max(0)).unwrap_or(0);
        stmt.query_map(params![after_id, hardware_fingerprint], |r| {
            Ok((
                r.get(0)?,
                ClassStats {
                    total: count(r.get(1)?),
                    escalated_or_retry_frontier: count(r.get(2)?),
                    keep_local: count(r.get(3)?),
                },
            ))
        })
        .map_err(err)?
        .collect::<Result<_, _>>()
        .map_err(err)
    }
}

fn migrate(conn: &mut Connection) -> Result<(), String> {
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(err)?;
    if version > SCHEMA_VERSION {
        return Err(err(format!(
            "telemetry database schema v{version} is newer than supported v{SCHEMA_VERSION}"
        )));
    }
    if version < SCHEMA_VERSION {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let current: i32 = tx
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(err)?;
        if current < 1 {
            tx.execute_batch(SCHEMA_V1).map_err(err)?;
        }
        if current < 2 {
            tx.execute_batch(SCHEMA_V2).map_err(err)?;
        }
        if current < 3 {
            tx.execute_batch(SCHEMA_V3).map_err(err)?;
        }
        tx.commit().map_err(err)?;
    }
    Ok(())
}

fn label(v: &Option<String>, max_len: usize) -> Option<String> {
    v.as_deref()
        .map(|s| normalize_label(s, "", max_len))
        .filter(|s| !s.is_empty())
}

fn unit(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0))
}

/// Model ids joined by commas, which [`normalize_label`] never keeps.
fn model_list(models: &[String]) -> Option<String> {
    let ids: Vec<String> = models
        .iter()
        .map(|m| normalize_label(m, "", 96))
        .filter(|m| !m.is_empty())
        .take(8)
        .collect();
    (!ids.is_empty()).then(|| ids.join(","))
}

fn insert_with(conn: &Connection, event: &TelemetryEvent) -> Result<i64, String> {
    let os_backend = normalize_label(&event.os_backend, "unknown/cpu", 48).to_ascii_lowercase();
    let task_class = normalize_label(&event.task_class, "general", 48).to_ascii_lowercase();
    let reason = normalize_label(&event.route_reason_code, "unspecified", 64);
    let fingerprint = event.hardware_fingerprint.trim();
    let prompt_tokens = i64::try_from(event.prompt_tokens).unwrap_or(i64::MAX);
    let ttft_ms = event.ttft_ms.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
    let tg_tps = sanitize_tps(event.tg_tps);
    let tool_failures = i64::from(event.tool_failures);
    let user_override = event.user_override.map(UserOverride::as_str);
    let d = &event.detail;

    conn.execute(
        "INSERT INTO routing_telemetry (
             timestamp, hardware_tier, hardware_fingerprint, os_backend,
             task_class, route_target, route_stage, route_reason_code,
             was_warm, prompt_tokens, ttft_ms, tg_tps, tool_failures,
             auto_escalated, user_override, contention_state,
             route_lane, origin_lane, task_kind, model_id,
             estimated_frontier_tokens_saved, estimated_cost_saved_usd, free_quota_band,
             conversation_id, turn_index, turn_success, resident_model_before, swapped,
             swap_cost_ms, difficulty_score, knn_confidence, knn_confidence_calibrated,
             ctx_fill_pct, retry_count, user_correction, has_image, needs_tools,
             loop_detected, test_or_lint_passed, served_model, routed_model,
             fallback_reason, local_tried, task_level, under_powered, active_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                   ?17, ?18, ?19, ?20, ?21, ?22, ?23,
                   ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37,
                   ?38, ?39, ?40, ?41, ?42, ?43, ?44, ?45, ?46)",
        params![
            event.timestamp,
            i64::from(event.hardware_tier.level()),
            fingerprint,
            os_backend,
            task_class,
            event.route_target.as_str(),
            i64::from(event.route_stage.as_u8()),
            reason,
            i64::from(event.was_warm),
            prompt_tokens,
            ttft_ms,
            tg_tps,
            tool_failures,
            i64::from(event.auto_escalated),
            user_override,
            event.contention_state.as_str(),
            event.route_lane.as_str(),
            event.origin_lane.map(RouteLane::as_str),
            normalize_label(&event.task_kind, "", 24).to_ascii_lowercase(),
            normalize_label(&event.model_id, "", 96),
            i64::try_from(event.estimated_frontier_tokens_saved).unwrap_or(i64::MAX),
            if event.estimated_cost_saved_usd.is_finite() {
                event.estimated_cost_saved_usd.max(0.0)
            } else {
                0.0
            },
            event.free_quota_band.map(QuotaBand::as_str),
            label(&d.conversation_id, 64),
            d.turn_index.map(i64::from),
            d.turn_success.map(i64::from),
            label(&d.resident_model_before, 96),
            d.swapped.map(i64::from),
            d.swap_cost_ms.map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
            unit(d.difficulty_score),
            unit(d.knn_confidence),
            unit(d.knn_confidence_calibrated),
            d.ctx_fill_pct.filter(|v| v.is_finite() && *v >= 0.0),
            d.retry_count.map(i64::from),
            d.user_correction.map(i64::from),
            d.has_image.map(i64::from),
            d.needs_tools.map(i64::from),
            d.loop_detected.map(i64::from),
            d.test_or_lint_passed.map(i64::from),
            label(&d.served_model, 96),
            label(&d.routed_model, 96),
            label(&d.fallback_reason, 64),
            model_list(&d.local_tried),
            label(&d.task_level, 16),
            d.under_powered.map(i64::from),
            d.active_ms.map(|v| i64::try_from(v).unwrap_or(i64::MAX)),
        ],
    )
    .map_err(err)?;
    Ok(conn.last_insert_rowid())
}

fn decode_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredTelemetryRow> {
    let to_sql = |msg: String| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::from(msg))
    };
    let id: i64 = r.get(0)?;
    let timestamp: i64 = r.get(1)?;
    let tier_num: i64 = r.get(2)?;
    let hardware_tier =
        tier_from_level(u8::try_from(tier_num).map_err(|_| to_sql("bad tier".into()))?)
            .map_err(to_sql)?;
    let hardware_fingerprint: String = r.get(3)?;
    let os_backend: String = r.get(4)?;
    let task_class: String = r.get(5)?;
    let target_s: String = r.get(6)?;
    let route_target = RouteTarget::parse(&target_s).map_err(to_sql)?;
    let stage_num: i64 = r.get(7)?;
    let route_stage =
        RouteStage::from_u8(u8::try_from(stage_num).map_err(|_| to_sql("bad stage".into()))?)
            .map_err(to_sql)?;
    let route_reason_code: String = r.get(8)?;
    let was_warm: i64 = r.get(9)?;
    let prompt_tokens: i64 = r.get(10)?;
    let ttft_ms: Option<i64> = r.get(11)?;
    let tg_tps: Option<f64> = r.get(12)?;
    let tool_failures: i64 = r.get(13)?;
    let auto_escalated: i64 = r.get(14)?;
    let override_s: Option<String> = r.get(15)?;
    let user_override = match override_s {
        Some(s) => Some(UserOverride::parse(&s).map_err(to_sql)?),
        None => None,
    };
    let contention_s: String = r.get(16)?;
    let contention_state = ContentionState::parse(&contention_s).map_err(to_sql)?;
    let route_lane = RouteLane::parse(&r.get::<_, String>(17)?).map_err(to_sql)?;
    let origin_lane = r
        .get::<_, Option<String>>(18)?
        .map(|s| RouteLane::parse(&s))
        .transpose()
        .map_err(to_sql)?;
    let tokens_saved: i64 = r.get(21)?;
    let free_quota_band = r
        .get::<_, Option<String>>(23)?
        .map(|s| QuotaBand::parse(&s))
        .transpose()
        .map_err(to_sql)?;

    Ok(StoredTelemetryRow {
        id,
        event: TelemetryEvent {
            timestamp,
            hardware_tier,
            hardware_fingerprint,
            os_backend,
            task_class,
            route_target,
            route_stage,
            route_reason_code,
            was_warm: was_warm != 0,
            prompt_tokens: u64::try_from(prompt_tokens.max(0)).unwrap_or(0),
            ttft_ms: ttft_ms.and_then(|v| u64::try_from(v).ok()),
            tg_tps: sanitize_tps(tg_tps),
            tool_failures: u32::try_from(tool_failures.max(0)).unwrap_or(0),
            auto_escalated: auto_escalated != 0,
            user_override,
            contention_state,
            route_lane,
            origin_lane,
            task_kind: r.get(19)?,
            model_id: r.get(20)?,
            estimated_frontier_tokens_saved: u64::try_from(tokens_saved).unwrap_or(0),
            estimated_cost_saved_usd: r.get(22)?,
            free_quota_band,
            detail: decode_detail(r)?,
        },
    })
}

fn decode_detail(r: &rusqlite::Row<'_>) -> rusqlite::Result<TurnDetail> {
    Ok(TurnDetail {
        conversation_id: r.get(24)?,
        turn_index: r
            .get::<_, Option<i64>>(25)?
            .and_then(|v| u32::try_from(v).ok()),
        turn_success: r.get::<_, Option<i64>>(26)?.map(|v| v != 0),
        resident_model_before: r.get(27)?,
        swapped: r.get::<_, Option<i64>>(28)?.map(|v| v != 0),
        swap_cost_ms: r
            .get::<_, Option<i64>>(29)?
            .and_then(|v| u64::try_from(v).ok()),
        difficulty_score: r.get(30)?,
        knn_confidence: r.get(31)?,
        knn_confidence_calibrated: r.get(32)?,
        ctx_fill_pct: r.get(33)?,
        retry_count: r
            .get::<_, Option<i64>>(34)?
            .and_then(|v| u32::try_from(v).ok()),
        user_correction: r.get::<_, Option<i64>>(35)?.map(|v| v != 0),
        has_image: r.get::<_, Option<i64>>(36)?.map(|v| v != 0),
        needs_tools: r.get::<_, Option<i64>>(37)?.map(|v| v != 0),
        loop_detected: r.get::<_, Option<i64>>(38)?.map(|v| v != 0),
        test_or_lint_passed: r.get::<_, Option<i64>>(39)?.map(|v| v != 0),
        served_model: r.get(40)?,
        routed_model: r.get(41)?,
        fallback_reason: r.get(42)?,
        local_tried: r
            .get::<_, Option<String>>(43)?
            .map(|s| s.split(',').map(str::to_string).collect())
            .unwrap_or_default(),
        task_level: r.get(44)?,
        under_powered: r.get::<_, Option<i64>>(45)?.map(|v| v != 0),
        active_ms: r
            .get::<_, Option<i64>>(46)?
            .and_then(|v| u64::try_from(v).ok()),
    })
}

/// Callback invoked on the telemetry writer thread after committing a batch.
/// Receives the cumulative number of inserted rows on this writer instance.
pub type BatchCallback = Arc<dyn Fn(u64) + Send + Sync>;

const PENDING_TURNS_CAP: usize = 256;

/// A change to rows already written.
enum Amend {
    Correction(String),
    Settle(TurnSettle),
}

/// What became known about a turn after its calls were written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnSettle {
    /// [`conversation_hash`] of the chat.
    pub conversation_id: String,
    pub turn_index: u32,
    /// A local model struck out: every local row of the turn failed.
    pub struck_out: bool,
    /// Tests or lint that ran after the turn's newest call.
    pub test_or_lint_passed: Option<bool>,
    pub loop_detected: bool,
}

enum WriteCmd {
    Record {
        event: Box<TelemetryEvent>,
        turn_key: Option<String>,
    },
    FinalizeTurn {
        turn_key: String,
        succeeded: bool,
    },
    Amend(Amend),
    Prune {
        now_ms: u64,
    },
    Flush(mpsc::Sender<()>),
    Shutdown,
}

fn flush_record_batch(
    store: &mut TelemetryStore,
    batch: &mut Vec<(TelemetryEvent, Option<String>)>,
    pending: &mut HashMap<String, Vec<(i64, u64, f64)>>,
    pending_order: &mut VecDeque<String>,
    written: &mut u64,
    since_prune: &mut u64,
    on_batch: &Option<BatchCallback>,
) {
    if batch.is_empty() {
        return;
    }
    let mut to_insert = Vec::with_capacity(batch.len());
    let mut tracked = Vec::with_capacity(batch.len());
    for (mut ev, turn_key) in batch.drain(..) {
        if let Some(key) = turn_key {
            let provisional = (
                ev.estimated_frontier_tokens_saved,
                ev.estimated_cost_saved_usd,
            );
            ev.estimated_frontier_tokens_saved = 0;
            ev.estimated_cost_saved_usd = 0.0;
            tracked.push(Some((key, provisional)));
        } else {
            tracked.push(None);
        }
        to_insert.push(ev);
    }
    if let Ok(ids) = store.insert_batch_returning_ids(&to_insert) {
        for (row_id, meta) in ids.into_iter().zip(tracked) {
            if let Some((key, (tokens, usd))) = meta
                && (tokens > 0 || usd > 0.0)
            {
                if !pending.contains_key(&key) {
                    if pending.len() >= PENDING_TURNS_CAP
                        && let Some(oldest) = pending_order.pop_front()
                    {
                        pending.remove(&oldest);
                    }
                    pending_order.push_back(key.clone());
                }
                pending.entry(key).or_default().push((row_id, tokens, usd));
            }
        }
        let added = to_insert.len() as u64;
        *written = written.saturating_add(added);
        *since_prune = since_prune.saturating_add(added);
        if *since_prune >= PRUNE_EVERY_WRITES {
            *since_prune = 0;
            let _ = store.prune_default(crate::now_ms());
        }
        if let Some(cb) = on_batch {
            cb(*written);
        }
    }
}

/// Non-blocking, off-hot-path writer backed by a single named worker thread.
pub struct AsyncTelemetryWriter {
    tx: mpsc::SyncSender<WriteCmd>,
    dropped: Arc<AtomicU64>,
    worker: Option<JoinHandle<()>>,
}

impl AsyncTelemetryWriter {
    /// Spawns a background writer opening `path`.
    pub fn open(path: &Path, on_batch: Option<BatchCallback>) -> Result<Self, String> {
        let store = TelemetryStore::open(path)?;
        Self::from_store(store, on_batch)
    }

    /// Spawns a background writer over an existing [`TelemetryStore`].
    pub fn from_store(
        mut store: TelemetryStore,
        on_batch: Option<BatchCallback>,
    ) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<WriteCmd>(ASYNC_QUEUE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let worker = std::thread::Builder::new()
            .name("route-telemetry".into())
            .spawn(move || {
                let mut written: u64 = 0;
                let mut since_prune: u64 = 0;
                let mut batch: Vec<(TelemetryEvent, Option<String>)> = Vec::new();
                let mut pending: HashMap<String, Vec<(i64, u64, f64)>> = HashMap::new();
                let mut pending_order: VecDeque<String> = VecDeque::new();
                while let Ok(first) = rx.recv() {
                    let mut cmds = vec![first];
                    // Drain queued commands so contiguous writes commit in one
                    // transaction while preserving strict FIFO order.
                    while let Ok(next) = rx.try_recv() {
                        let is_shutdown = matches!(next, WriteCmd::Shutdown);
                        cmds.push(next);
                        if is_shutdown {
                            break;
                        }
                    }

                    let mut shutdown = false;
                    for cmd in cmds {
                        match cmd {
                            WriteCmd::Record { event, turn_key } => {
                                batch.push((*event, turn_key));
                            }
                            WriteCmd::FinalizeTurn {
                                turn_key,
                                succeeded,
                            } => {
                                flush_record_batch(
                                    &mut store,
                                    &mut batch,
                                    &mut pending,
                                    &mut pending_order,
                                    &mut written,
                                    &mut since_prune,
                                    &on_batch,
                                );
                                if let Some(entries) = pending.remove(&turn_key) {
                                    pending_order.retain(|k| k != &turn_key);
                                    if succeeded && !entries.is_empty() {
                                        let _ = store.apply_turn_savings(&entries);
                                    }
                                }
                            }
                            WriteCmd::Amend(amend) => {
                                flush_record_batch(
                                    &mut store,
                                    &mut batch,
                                    &mut pending,
                                    &mut pending_order,
                                    &mut written,
                                    &mut since_prune,
                                    &on_batch,
                                );
                                let _ = match amend {
                                    Amend::Correction(hash) => {
                                        store.mark_correction(&hash).map(|_| ())
                                    }
                                    Amend::Settle(settle) => store.settle_turn(&settle),
                                };
                            }
                            WriteCmd::Prune { now_ms } => {
                                flush_record_batch(
                                    &mut store,
                                    &mut batch,
                                    &mut pending,
                                    &mut pending_order,
                                    &mut written,
                                    &mut since_prune,
                                    &on_batch,
                                );
                                let _ = store.prune_default(now_ms);
                            }
                            WriteCmd::Flush(ack) => {
                                flush_record_batch(
                                    &mut store,
                                    &mut batch,
                                    &mut pending,
                                    &mut pending_order,
                                    &mut written,
                                    &mut since_prune,
                                    &on_batch,
                                );
                                let _ = ack.send(());
                            }
                            WriteCmd::Shutdown => {
                                flush_record_batch(
                                    &mut store,
                                    &mut batch,
                                    &mut pending,
                                    &mut pending_order,
                                    &mut written,
                                    &mut since_prune,
                                    &on_batch,
                                );
                                shutdown = true;
                                break;
                            }
                        }
                    }

                    flush_record_batch(
                        &mut store,
                        &mut batch,
                        &mut pending,
                        &mut pending_order,
                        &mut written,
                        &mut since_prune,
                        &on_batch,
                    );

                    if shutdown {
                        break;
                    }
                }
            })
            .map_err(err)?;
        Ok(Self {
            tx,
            dropped,
            worker: Some(worker),
        })
    }

    /// Enqueues an event without blocking. Returns `false` if the queue is
    /// full or closed.
    pub fn enqueue(&self, event: TelemetryEvent) -> bool {
        self.enqueue_for_turn(event, None)
    }

    /// Enqueues an event without blocking. When `turn_key` is `Some`, savings
    /// are held as zero on insert until [`Self::finalize_turn`] runs.
    pub fn enqueue_for_turn(&self, event: TelemetryEvent, turn_key: Option<String>) -> bool {
        match self.tx.try_send(WriteCmd::Record {
            event: Box::new(event),
            turn_key,
        }) {
            Ok(()) => true,
            Err(_) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Enqueues a non-blocking finalization command for `turn_key`.
    pub fn finalize_turn(&self, turn_key: String, succeeded: bool) -> bool {
        match self.tx.try_send(WriteCmd::FinalizeTurn {
            turn_key,
            succeeded,
        }) {
            Ok(()) => true,
            Err(_) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Queues [`TelemetryStore::mark_correction`] behind every insert queued
    /// so far. Takes the [`conversation_hash`].
    pub fn mark_correction(&self, conversation_hash: String) -> bool {
        self.amend(Amend::Correction(conversation_hash))
    }

    /// Queues [`TelemetryStore::settle_turn`] behind earlier inserts.
    pub fn settle_turn(&self, settle: TurnSettle) -> bool {
        self.amend(Amend::Settle(settle))
    }

    fn amend(&self, amend: Amend) -> bool {
        match self.tx.try_send(WriteCmd::Amend(amend)) {
            Ok(()) => true,
            Err(_) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Schedules a non-blocking retention pruning pass.
    pub fn schedule_prune(&self, now_ms: u64) -> bool {
        self.tx.try_send(WriteCmd::Prune { now_ms }).is_ok()
    }

    /// Number of events dropped because the queue was full or shut down.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Waits for all previously queued commands to finish committing.
    pub fn flush(&self) -> bool {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(WriteCmd::Flush(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(Duration::from_secs(5)).is_ok()
    }
}

impl Drop for AsyncTelemetryWriter {
    fn drop(&mut self) {
        let _ = self.tx.send(WriteCmd::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// Hard anti-collapse bounds for one hardware tier's escalation threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThresholdBounds {
    pub floor: u8,
    pub ceiling: u8,
}

/// Hard floor/ceiling bounds per tier so `Auto (Local-First)` never silently
/// collapses into 100% cloud (or locks out escalation) on healthy hardware.
pub fn tier_bounds(tier: HardwareTier) -> ThresholdBounds {
    match tier {
        HardwareTier::Tier0 => ThresholdBounds {
            floor: 20,
            ceiling: 50,
        },
        HardwareTier::Tier1 => ThresholdBounds {
            floor: 35,
            ceiling: 70,
        },
        HardwareTier::Tier2 => ThresholdBounds {
            floor: 55,
            ceiling: 90,
        },
        HardwareTier::Tier3 => ThresholdBounds {
            floor: 65,
            ceiling: 95,
        },
    }
}

/// Clamps an escalation threshold into its tier's anti-collapse bounds.
pub fn clamp_threshold(tier: HardwareTier, value: u8) -> u8 {
    let b = tier_bounds(tier);
    value.clamp(b.floor, b.ceiling)
}

/// Persisted auto-tuned escalation thresholds stored beside
/// `local/hardware_tier.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunedThresholds {
    pub version: u32,
    pub hardware_fingerprint: String,
    pub tier: HardwareTier,
    pub by_class: BTreeMap<String, u8>,
    /// Points added to the free cloud lane's seeded bar, per task class.
    #[serde(default)]
    pub free_shift: BTreeMap<String, i16>,
    pub updated_at_ms: u64,
    pub tune_runs: u64,
}

impl TunedThresholds {
    /// Default un-tuned thresholds for `plan`.
    pub fn for_plan(plan: &HardwarePlan) -> Self {
        Self {
            version: THRESHOLDS_VERSION,
            hardware_fingerprint: plan.fingerprint.clone(),
            tier: plan.tier,
            by_class: BTreeMap::new(),
            free_shift: BTreeMap::new(),
            updated_at_ms: 0,
            tune_runs: 0,
        }
    }

    /// Effective threshold for `task_class`, clamped to this tier's bounds.
    pub fn effective(&self, task_class: &str) -> u8 {
        let key = normalize_label(task_class, "general", 48).to_ascii_lowercase();
        let base = self
            .by_class
            .get(&key)
            .copied()
            .unwrap_or_else(|| self.tier.band().escalation);
        clamp_threshold(self.tier, base)
    }

    /// How far tuning moved the free cloud lane's bar for `task_kind`.
    pub fn free_shift(&self, task_kind: &str) -> i16 {
        let shift = self.free_shift.get(task_kind).copied().unwrap_or(0);
        shift.clamp(FREE_SHIFT_MIN, FREE_SHIFT_MAX)
    }

    /// Clamps every stored per-class threshold into `self.tier`'s bounds.
    pub fn clamp_all(&mut self) {
        for v in self.free_shift.values_mut() {
            *v = (*v).clamp(FREE_SHIFT_MIN, FREE_SHIFT_MAX);
        }
        for v in self.by_class.values_mut() {
            *v = clamp_threshold(self.tier, *v);
        }
    }
}

/// The free cloud lane's difficulty bar: `seed` from the model's profile,
/// moved by what tuning learned.
pub fn free_bar(seed: u8, shift: i16) -> u8 {
    let bar = i16::from(seed) + shift.clamp(FREE_SHIFT_MIN, FREE_SHIFT_MAX);
    bar.clamp(i16::from(FREE_BAR_FLOOR), i16::from(FREE_BAR_CEILING)) as u8
}

/// Loads tuned thresholds matching `plan`. Missing, corrupt, outdated, or
/// other-hardware files return fresh defaults for `plan`.
pub fn load_thresholds(path: &Path, plan: &HardwarePlan) -> TunedThresholds {
    let Some(text) = std::fs::read_to_string(path).ok() else {
        return TunedThresholds::for_plan(plan);
    };
    let Ok(mut loaded) = serde_json::from_str::<TunedThresholds>(&text) else {
        return TunedThresholds::for_plan(plan);
    };
    if loaded.version != THRESHOLDS_VERSION
        || loaded.hardware_fingerprint != plan.fingerprint
        || loaded.tier != plan.tier
    {
        return TunedThresholds::for_plan(plan);
    }
    loaded.clamp_all();
    loaded
}

/// Atomically persists tuned thresholds to `path`.
pub fn save_thresholds(path: &Path, thresholds: &TunedThresholds) -> Result<(), String> {
    let text = serde_json::to_string_pretty(thresholds).map_err(err)?;
    crate::pulse_writer::write_atomic(path, &text)
}

/// Syncs persisted thresholds with `plan`. When an existing file belongs to
/// different hardware (fingerprint or tier changed) or is invalid, resets it
/// on disk to fresh defaults and returns `was_reset = true`.
pub fn sync_thresholds_for_hardware(
    path: &Path,
    plan: &HardwarePlan,
) -> Result<(TunedThresholds, bool), String> {
    let existed = path.exists();
    if !existed {
        return Ok((TunedThresholds::for_plan(plan), false));
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => {
            let fresh = TunedThresholds::for_plan(plan);
            save_thresholds(path, &fresh)?;
            return Ok((fresh, true));
        }
    };
    match serde_json::from_str::<TunedThresholds>(&text) {
        Ok(mut loaded)
            if loaded.version == THRESHOLDS_VERSION
                && loaded.hardware_fingerprint == plan.fingerprint
                && loaded.tier == plan.tier =>
        {
            loaded.clamp_all();
            Ok((loaded, false))
        }
        _ => {
            let fresh = TunedThresholds::for_plan(plan);
            save_thresholds(path, &fresh)?;
            Ok((fresh, true))
        }
    }
}

/// Parameters controlling auto-tuning cadence and adjustment rules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TunerConfig {
    pub tune_every_turns: u64,
    pub tune_every_ms: u64,
    pub escalation_pressure_limit: f64,
    pub keep_local_pressure_limit: f64,
    pub threshold_step: u8,
    pub tps_drop_fraction: f64,
    pub min_class_samples: usize,
    pub min_tps_samples: usize,
    pub reprobe_cooldown_ms: u64,
}

impl Default for TunerConfig {
    fn default() -> Self {
        Self {
            tune_every_turns: TUNE_EVERY_TURNS,
            tune_every_ms: TUNE_EVERY_MS,
            escalation_pressure_limit: ESCALATION_PRESSURE_LIMIT,
            keep_local_pressure_limit: KEEP_LOCAL_PRESSURE_LIMIT,
            threshold_step: THRESHOLD_STEP,
            tps_drop_fraction: TPS_DROP_FRACTION,
            min_class_samples: MIN_CLASS_SAMPLES,
            min_tps_samples: MIN_TPS_SAMPLES,
            reprobe_cooldown_ms: REPROBE_COOLDOWN_MS,
        }
    }
}

/// Why a tuning pass ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuneTrigger {
    TurnCadence,
    WeeklyCadence,
}

/// Determines whether auto-tuning should run now.
pub fn should_tune(
    turns_since_last: u64,
    last_tuned_at_ms: Option<u64>,
    oldest_untuned_ms: Option<u64>,
    now_ms: u64,
    cfg: &TunerConfig,
) -> Option<TuneTrigger> {
    if turns_since_last == 0 {
        return None;
    }
    if turns_since_last >= cfg.tune_every_turns {
        return Some(TuneTrigger::TurnCadence);
    }
    let anchor = last_tuned_at_ms.or(oldest_untuned_ms);
    if let Some(since) = anchor
        && now_ms.saturating_sub(since) >= cfg.tune_every_ms
    {
        return Some(TuneTrigger::WeeklyCadence);
    }
    None
}

/// Median of finite positive values.
pub fn median(values: &[f64]) -> Option<f64> {
    let mut clean: Vec<f64> = values
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if clean.is_empty() {
        return None;
    }
    clean.sort_by(f64::total_cmp);
    let mid = clean.len() / 2;
    if clean.len() % 2 == 1 {
        Some(clean[mid])
    } else {
        Some((clean[mid - 1] + clean[mid]) / 2.0)
    }
}

/// One threshold adjustment computed by [`evaluate_tuning`].
#[derive(Debug, Clone, PartialEq)]
pub struct ThresholdAdjustment {
    pub task_class: String,
    pub before: u8,
    pub after: u8,
    pub pressure: f64,
    pub keep_local_rate: f64,
    pub sample_count: usize,
}

/// Result of evaluating one tuning window.
#[derive(Debug, Clone, PartialEq)]
pub struct TuneOutcome {
    pub thresholds: TunedThresholds,
    pub adjustments: Vec<ThresholdAdjustment>,
    pub reprobe_required: bool,
    pub median_live_tps: Option<f64>,
    pub baseline_tps: Option<f64>,
    pub tps_drop_fraction: Option<f64>,
}

/// Pure auto-tuning step over `window`. Applies per-class escalation pressure,
/// optional `keep_local` upward nudge, anti-collapse clamps, and the >30%
/// live `tg_tps` drop check against `plan.bench`.
pub fn evaluate_tuning(
    current: &TunedThresholds,
    plan: &HardwarePlan,
    window: &TuneWindow,
    cfg: &TunerConfig,
    last_reprobe_at_ms: Option<u64>,
    now_ms: u64,
) -> TuneOutcome {
    let mut next = if current.hardware_fingerprint == plan.fingerprint
        && current.tier == plan.tier
        && current.version == THRESHOLDS_VERSION
    {
        current.clone()
    } else {
        TunedThresholds::for_plan(plan)
    };
    next.clamp_all();

    let mut adjustments = Vec::new();
    for (task_class, stats) in &window.by_class {
        if stats.total < cfg.min_class_samples {
            continue;
        }
        let pressure = stats.escalated_or_retry_frontier as f64 / stats.total as f64;
        let keep_local_rate = stats.keep_local as f64 / stats.total as f64;
        let before = next.effective(task_class);
        let raw_after = if pressure > cfg.escalation_pressure_limit {
            before.saturating_sub(cfg.threshold_step)
        } else if keep_local_rate > cfg.keep_local_pressure_limit {
            before.saturating_add(cfg.threshold_step)
        } else {
            before
        };
        let after = clamp_threshold(plan.tier, raw_after);
        if after != before {
            let key = normalize_label(task_class, "general", 48).to_ascii_lowercase();
            next.by_class.insert(key, after);
            adjustments.push(ThresholdAdjustment {
                task_class: task_class.clone(),
                before,
                after,
                pressure,
                keep_local_rate,
                sample_count: stats.total,
            });
        }
    }

    tune_free(&mut next, window, cfg);

    next.updated_at_ms = now_ms;
    next.tune_runs = next.tune_runs.saturating_add(1);

    let baseline_tps = plan
        .bench
        .as_ref()
        .map(|b| b.decode_tok_s)
        .filter(|v| v.is_finite() && *v > 0.0);
    let median_live_tps = if window.local_idle_tg_tps.len() >= cfg.min_tps_samples {
        median(&window.local_idle_tg_tps)
    } else {
        None
    };
    let tps_drop_fraction = match (baseline_tps, median_live_tps) {
        (Some(base), Some(live)) => Some((base - live) / base),
        _ => None,
    };
    let cooldown_ok =
        last_reprobe_at_ms.is_none_or(|t| now_ms.saturating_sub(t) >= cfg.reprobe_cooldown_ms);
    let reprobe_required =
        cooldown_ok && tps_drop_fraction.is_some_and(|drop| drop > cfg.tps_drop_fraction);

    TuneOutcome {
        thresholds: next,
        adjustments,
        reprobe_required,
        median_live_tps,
        baseline_tps,
        tps_drop_fraction,
    }
}

/// Lowers the free bar of a class whose free answers keep needing a stronger
/// model, and slowly raises it for one that is reliable.
fn tune_free(next: &mut TunedThresholds, window: &TuneWindow, cfg: &TunerConfig) {
    for (kind, stats) in &window.free_by_kind {
        if kind.is_empty() || stats.total < cfg.min_class_samples {
            continue;
        }
        let weak = stats.escalated_or_retry_frontier as f64 / stats.total as f64;
        let step = if weak > cfg.escalation_pressure_limit {
            -i16::from(cfg.threshold_step)
        } else if weak < FREE_RELIABLE_LIMIT {
            FREE_RAISE_STEP
        } else {
            continue;
        };
        let shift = (next.free_shift(kind) + step).clamp(FREE_SHIFT_MIN, FREE_SHIFT_MAX);
        next.free_shift.insert(kind.clone(), shift);
    }
}

/// Runs the tuner against `store` if due (or when `force` is true), persisting
/// updated thresholds and advancing the cursor metadata.
pub fn run_tuner_if_due(
    store: &TelemetryStore,
    thresholds_path: &Path,
    plan: &HardwarePlan,
    cfg: &TunerConfig,
    now_ms: u64,
    force: bool,
) -> Result<Option<TuneOutcome>, String> {
    let last_row_id = store.meta_i64(META_LAST_TUNED_ROW_ID)?.unwrap_or(0);
    let last_tuned_at_ms = store.meta_u64(META_LAST_TUNED_AT_MS)?;
    let last_reprobe_at_ms = store.meta_u64(META_LAST_REPROBE_AT_MS)?;

    let window = store.window_summary(last_row_id, &plan.fingerprint)?;
    if !force
        && should_tune(
            window.total_rows as u64,
            last_tuned_at_ms,
            window.oldest_timestamp_ms,
            now_ms,
            cfg,
        )
        .is_none()
    {
        return Ok(None);
    }
    if window.total_rows == 0 && !force {
        return Ok(None);
    }

    let (current, hw_reset) = sync_thresholds_for_hardware(thresholds_path, plan)?;
    let outcome = evaluate_tuning(&current, plan, &window, cfg, last_reprobe_at_ms, now_ms);

    let _ = hw_reset;
    save_thresholds(thresholds_path, &outcome.thresholds)?;
    store.set_meta_i64(META_LAST_TUNED_ROW_ID, window.max_row_id)?;
    store.set_meta_u64(META_LAST_TUNED_AT_MS, now_ms)?;
    if outcome.reprobe_required {
        store.set_meta_u64(META_LAST_REPROBE_AT_MS, now_ms)?;
    }
    Ok(Some(outcome))
}

/// Reasons that justify an automatic online route.
pub const FALLBACK_CODES: [&str; 6] = [
    "missing_capability",
    "beyond_local",
    "local_exhausted",
    "context_exceeded",
    "local_unavailable",
    "hardware_busy",
];
/// The user placed the turn online. Left out of the fallback rate.
pub const USER_CHOICE: &str = "user_choice";
/// A return to the model left at the last switch is a bounce within this
/// many turns.
pub const BOUNCE_WINDOW: usize = 5;
/// Days the live report covers.
pub const REPORT_DAYS: u64 = 7;
/// Local tiers that name no model: any local model matches them.
const GENERIC_LOCAL: [&str; 2] = ["local:small", "local:tiny"];

/// The fallback code one of `rules` ends in (`fallback:context_exceeded`).
pub fn fallback_code<'a>(rules: impl IntoIterator<Item = &'a str>) -> Option<&'static str> {
    rules.into_iter().find_map(|rule| {
        let code = rule.rsplit(':').next().unwrap_or(rule);
        FALLBACK_CODES
            .into_iter()
            .chain([USER_CHOICE])
            .find(|c| *c == code)
    })
}

/// `count` out of `of`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rate {
    pub count: u64,
    pub of: u64,
}

impl Rate {
    fn tally(&mut self, hit: bool) {
        self.count += u64::from(hit);
        self.of += 1;
    }
}

impl std::fmt::Display for Rate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.of == 0 {
            return write!(f, "n/a (0/0)");
        }
        let pct = self.count as f64 * 100.0 / self.of as f64;
        write!(f, "{pct:.1}% ({}/{})", self.count, self.of)
    }
}

/// Routing health over recorded user turns. A turn is judged by the call
/// that ended it and the model its first call was routed to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteReport {
    pub conversations: u64,
    pub turns: u64,
    pub switch_rate: Rate,
    pub bounce_rate: Rate,
    pub fallback_rate: Rate,
    pub fallback_reasons: BTreeMap<String, u64>,
    /// Fallbacks that carry one of [`FALLBACK_CODES`].
    pub coded_fallbacks: Rate,
    pub under_powered_rate: Rate,
    pub mismatch_rate: Rate,
    /// Load ms out of active ms.
    pub swap_time_share: Rate,
    pub success_rate: Rate,
}

impl RouteReport {
    /// `rows` oldest first. Rows outside a user turn are skipped.
    pub fn of(rows: &[StoredTelemetryRow]) -> Self {
        let mut chats: BTreeMap<&str, Vec<(u32, Vec<&TelemetryEvent>)>> = BTreeMap::new();
        for row in rows {
            let d = &row.event.detail;
            let (Some(chat), Some(index)) = (d.conversation_id.as_deref(), d.turn_index) else {
                continue;
            };
            let turns = chats.entry(chat).or_default();
            match turns.last_mut() {
                Some((i, calls)) if *i == index => calls.push(&row.event),
                _ => turns.push((index, vec![&row.event])),
            }
        }
        let mut out = Self {
            conversations: chats.len() as u64,
            ..Self::default()
        };
        for turns in chats.values() {
            let mut current: Option<&str> = None;
            let mut left: Option<(&str, usize)> = None;
            for (i, (_, calls)) in turns.iter().enumerate() {
                let (first, last) = (calls[0], calls[calls.len() - 1]);
                let served = last.detail.served_model.as_deref();
                let (mut switched, mut bounced) = (false, false);
                if let Some(model) = served {
                    if let Some(prev) = current.filter(|p| *p != model) {
                        switched = true;
                        bounced = left.is_some_and(|(m, at)| m == model && i - at <= BOUNCE_WINDOW);
                        left = Some((prev, i));
                    }
                    current = Some(model);
                }
                out.turns += 1;
                out.switch_rate.tally(switched);
                out.bounce_rate.tally(bounced);
                out.success_rate
                    .tally(last.detail.turn_success == Some(true));
                for call in calls {
                    out.swap_time_share.count += call.detail.swap_cost_ms.unwrap_or(0);
                    out.swap_time_share.of += call.detail.active_ms.unwrap_or(0);
                }
                let reason = served
                    .filter(|_| last.route_target == RouteTarget::Frontier)
                    .map(|_| {
                        last.detail
                            .fallback_reason
                            .as_deref()
                            .unwrap_or("unspecified")
                    });
                if reason != Some(USER_CHOICE) {
                    out.fallback_rate.tally(reason.is_some());
                }
                if let Some(reason) = reason.filter(|r| *r != USER_CHOICE) {
                    *out.fallback_reasons.entry(reason.to_string()).or_insert(0) += 1;
                    out.coded_fallbacks.tally(FALLBACK_CODES.contains(&reason));
                }
                let Some(served) = served else { continue };
                if let Some(low) = last.detail.under_powered {
                    out.under_powered_rate.tally(low);
                }
                if let Some(routed) = first.detail.routed_model.as_deref() {
                    let generic =
                        GENERIC_LOCAL.contains(&routed) && last.route_target == RouteTarget::Local;
                    out.mismatch_rate.tally(routed != served && !generic);
                }
            }
        }
        out
    }
}

impl std::fmt::Display for RouteReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "{} turns in {} conversations",
            self.turns, self.conversations
        )?;
        for (name, rate) in [
            ("Switch rate", self.switch_rate),
            ("Bounce rate", self.bounce_rate),
            ("Online fallback rate", self.fallback_rate),
            ("Fallbacks with a code", self.coded_fallbacks),
            ("Under-powered rate", self.under_powered_rate),
            ("Decision mismatch", self.mismatch_rate),
            ("Swap time share (ms)", self.swap_time_share),
            ("Turn success", self.success_rate),
        ] {
            writeln!(f, "{name:<24}{rate}")?;
        }
        if !self.fallback_reasons.is_empty() {
            writeln!(f, "Fallback reasons")?;
            for (reason, n) in &self.fallback_reasons {
                writeln!(f, "  {reason:<30}{n}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "route_telemetry_tests.rs"]
mod tests;
