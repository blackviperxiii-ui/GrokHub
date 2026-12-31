//! Unified local-only adaptive-learning event log, decision-time replay store,
//! and censoring/settlement coordinator (`{config}/learn/learning.sqlite`).
//!
//! Zero free text and zero PII reach this database: subjects and candidate ids
//! are salted SHA-256 hashes using a local-only device salt, and kinds/contexts
//! are typed enums. Writes are async and bounded off the UI, Chat, routing, and
//! print hot paths; a full queue, locked DB, or disk error increments a drop
//! counter and never blocks or fails the caller.
//!
//! Strictly local: never synced or uploaded (even when portable beliefs/habits
//! are opted into mesh sync).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::context_log::{self, ContextField};
use super::habit;
use super::now::{PrintPhase, SituationalContext, Tri};
use super::sequence;
use crate::sqlite_wal;

/// `(at_ms, field, prev, new, context_hash, is_baseline)` tuple inserted into `context_changes`.
pub type ContextChangeTuple = (u64, ContextField, Option<u8>, u8, u64, bool);

/// Dedicated learning SQLite file under `{config}/learn/`.
pub const DB_FILE: &str = "learning.sqlite";
/// Local-only 32-byte salt file under `{config}/learn/`. Never synced or logged.
pub const SALT_FILE: &str = "device_salt";
/// Current SQLite schema version (`PRAGMA user_version`).
pub const SCHEMA_VERSION: i32 = 1;
/// Version of the `EventContext` bit layout.
pub const CONTEXT_SCHEMA_VERSION: u8 = 1;
/// Default retention age in days (matches `route_telemetry.rs`).
pub const RETENTION_DAYS: u64 = crate::route_telemetry::RETENTION_DAYS;
/// Default retention age in milliseconds.
pub const RETENTION_MS: u64 = crate::route_telemetry::RETENTION_MS;
/// Default per-table maximum rows.
pub const MAX_ROWS: usize = crate::route_telemetry::MAX_ROWS;
/// Bounded queue capacity for the background writer thread.
pub const ASYNC_QUEUE_CAPACITY: usize = 1024;
/// Prune after this many inserted rows on the background writer.
pub const PRUNE_EVERY_WRITES: u64 = 100;
/// Short busy timeout on writes so a locked DB drops fast instead of stalling.
const WRITE_BUSY_MS: u32 = 50;
/// Default expiry for delivered/shown notifications (24 h).
pub const NOTIFY_EXPIRY_MS: u64 = 24 * 60 * 60 * 1_000;

const SCHEMA_V1: &str = "
CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL CHECK(at_ms >= 0),
    kind TEXT NOT NULL,
    subject TEXT NOT NULL,
    context TEXT NOT NULL,
    context_hash INTEGER NOT NULL,
    context_bits INTEGER NOT NULL,
    context_ver INTEGER NOT NULL,
    origin TEXT NOT NULL,
    correlation_id TEXT,
    value REAL NOT NULL,
    outcome INTEGER CHECK(outcome IS NULL OR outcome IN (0, 1)),
    outcome_kind TEXT CHECK(outcome_kind IS NULL OR outcome_kind IN ('explicit','implicit','censored')),
    weight REAL NOT NULL,
    dedupe_key TEXT
) STRICT;
CREATE INDEX idx_events_kind_at ON events(kind, at_ms);
CREATE INDEX idx_events_subject_at ON events(subject, at_ms);
CREATE INDEX idx_events_corr ON events(correlation_id) WHERE correlation_id IS NOT NULL;
CREATE UNIQUE INDEX idx_events_dedupe ON events(dedupe_key) WHERE dedupe_key IS NOT NULL;

CREATE TABLE features (
    subject TEXT NOT NULL,
    context TEXT NOT NULL,
    yes REAL NOT NULL,
    no REAL NOT NULL,
    circ_sin REAL NOT NULL,
    circ_cos REAL NOT NULL,
    distinct_days INTEGER NOT NULL,
    last_day INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (subject, context)
) STRICT;

CREATE TABLE transitions (
    from_key TEXT NOT NULL,
    to_key TEXT NOT NULL,
    w REAL NOT NULL,
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (from_key, to_key)
) STRICT;

CREATE TABLE models (
    name TEXT NOT NULL,
    version INTEGER NOT NULL,
    schema INTEGER NOT NULL,
    trained_ms INTEGER NOT NULL,
    n INTEGER NOT NULL,
    brier REAL,
    ece REAL,
    blob BLOB NOT NULL,
    active INTEGER NOT NULL CHECK(active IN (0, 1)),
    PRIMARY KEY (name, version)
) STRICT;

CREATE TABLE shadow (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL CHECK(at_ms >= 0),
    name TEXT NOT NULL,
    rule_choice TEXT NOT NULL,
    model_choice TEXT NOT NULL,
    model_p REAL NOT NULL,
    actual INTEGER CHECK(actual IS NULL OR actual IN (0, 1)),
    correlation_id TEXT NOT NULL,
    feature_schema_ver INTEGER NOT NULL,
    context_hash INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_shadow_name_at ON shadow(name, at_ms);
CREATE INDEX idx_shadow_corr ON shadow(correlation_id);

CREATE TABLE decisions (
    decision_id TEXT PRIMARY KEY,
    at_ms INTEGER NOT NULL CHECK(at_ms >= 0),
    learner TEXT NOT NULL,
    learner_version INTEGER NOT NULL,
    action_taken TEXT NOT NULL,
    candidates_json TEXT NOT NULL,
    propensity REAL,
    ope_eligible INTEGER NOT NULL CHECK(ope_eligible IN (0, 1)),
    exploring INTEGER NOT NULL CHECK(exploring IN (0, 1)),
    context_hash INTEGER NOT NULL,
    feature_schema_ver INTEGER NOT NULL,
    features_json TEXT NOT NULL,
    shadow_picks_json TEXT NOT NULL,
    elig_guard INTEGER NOT NULL CHECK(elig_guard IN (0, 1)),
    elig_holdout INTEGER NOT NULL CHECK(elig_holdout IN (0, 1)),
    elig_privacy_stage INTEGER NOT NULL,
    recording_gen INTEGER NOT NULL,
    shown_or_delivered INTEGER NOT NULL CHECK(shown_or_delivered IN (0, 1)),
    expires_at_ms INTEGER
) STRICT;
CREATE INDEX idx_decisions_learner_at ON decisions(learner, at_ms);

CREATE TABLE decision_outcomes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    decision_id TEXT NOT NULL,
    settled_at_ms INTEGER,
    outcome REAL,
    outcome_kind TEXT NOT NULL CHECK(outcome_kind IN ('explicit','implicit','censored')),
    component TEXT NOT NULL,
    supersedes INTEGER NOT NULL DEFAULT 0 CHECK(supersedes IN (0, 1)),
    recording_gen INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_decision_outcomes_did ON decision_outcomes(decision_id, id);

CREATE TABLE pending_decisions (
    decision_id TEXT PRIMARY KEY,
    learner TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL CHECK(created_at_ms >= 0),
    expires_at_ms INTEGER,
    shown_or_delivered INTEGER NOT NULL CHECK(shown_or_delivered IN (0, 1)),
    recording_gen INTEGER NOT NULL,
    payload_json TEXT NOT NULL
) STRICT;

CREATE TABLE context_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL CHECK(at_ms >= 0),
    field INTEGER NOT NULL CHECK(field BETWEEN 0 AND 15),
    prev INTEGER CHECK(prev IS NULL OR (prev >= 0 AND prev <= 255)),
    new INTEGER NOT NULL CHECK(new >= 0 AND new <= 255),
    context_hash INTEGER NOT NULL,
    is_baseline INTEGER NOT NULL DEFAULT 0 CHECK(is_baseline IN (0, 1))
) STRICT;
CREATE INDEX idx_context_changes_at_ms ON context_changes(at_ms);

CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

PRAGMA user_version = 1;
";

fn err(e: impl std::fmt::Display) -> String {
    format!("Learning event log: {e}")
}

/// Path to `{config}/learn/learning.sqlite`.
pub fn db_path(config_dir: &Path) -> PathBuf {
    super::store::dir(config_dir).join(DB_FILE)
}

/// Path to `{config}/learn/device_salt`.
pub fn salt_path(config_dir: &Path) -> PathBuf {
    super::store::dir(config_dir).join(SALT_FILE)
}

fn restrict_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        let _ = crate::win_acl::restrict_user_only(path);
    }
}

/// Load or create the local-only 32-byte device salt.
pub fn load_or_create_salt(config_dir: &Path) -> [u8; 32] {
    let path = salt_path(config_dir);
    if let Ok(bytes) = std::fs::read(&path) {
        if bytes.len() == 32 {
            let mut salt = [0u8; 32];
            salt.copy_from_slice(&bytes);
            return salt;
        }
    }
    rotate_salt(config_dir)
}

/// Generate and persist a fresh 32-byte local-only device salt (used on init and Forget).
pub fn rotate_salt(config_dir: &Path) -> [u8; 32] {
    let mut salt = [0u8; 32];
    if getrandom::fill(&mut salt).is_err() {
        let mut h = Sha256::new();
        h.update(crate::now_ms().to_le_bytes());
        h.update(std::process::id().to_le_bytes());
        salt.copy_from_slice(&h.finalize());
    }
    let dir = super::store::dir(config_dir);
    if std::fs::create_dir_all(&dir).is_ok() {
        let path = salt_path(config_dir);
        let _ = std::fs::write(&path, salt);
        restrict_file(&path);
    }
    salt
}

/// Domain-separated salted SHA-256 hash truncated to 16 lowercase hex chars.
pub fn salted_hash(salt: &[u8; 32], domain: &str, raw: &str) -> String {
    let mut h = Sha256::new();
    h.update(salt);
    h.update(b":");
    h.update(domain.as_bytes());
    h.update(b":");
    h.update(raw.as_bytes());
    hex::encode(h.finalize())[..16].to_string()
}

/// Hash a chip using the existing `chip_log_key` helper salted with the device salt.
pub fn hash_chip(salt: &[u8; 32], chip: &crate::chips::QuickChip) -> String {
    let key = crate::chip_log_key(chip);
    salted_hash(salt, "chip", &key)
}

/// Typed event kinds — callers cannot pass arbitrary free text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Ask,
    ChipShown,
    ChipPick,
    ChipDismiss,
    Route,
    TurnFail,
    NotifyOpen,
    NotifyDismiss,
    NotifyIgnore,
    PrintRated,
    Undo,
    Reask,
    SettingRevert,
    RunCancel,
    ExplicitFeedback,
    PlaybookSelect,
    PlaybookOutcome,
    DecisionMade,
    DecisionSettled,
    DecisionSuperseded,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::ChipShown => "chip_shown",
            Self::ChipPick => "chip_pick",
            Self::ChipDismiss => "chip_dismiss",
            Self::Route => "route",
            Self::TurnFail => "turn_fail",
            Self::NotifyOpen => "notify_open",
            Self::NotifyDismiss => "notify_dismiss",
            Self::NotifyIgnore => "notify_ignore",
            Self::PrintRated => "print_rated",
            Self::Undo => "undo",
            Self::Reask => "reask",
            Self::SettingRevert => "setting_revert",
            Self::RunCancel => "run_cancel",
            Self::ExplicitFeedback => "explicit_feedback",
            Self::PlaybookSelect => "playbook_select",
            Self::PlaybookOutcome => "playbook_outcome",
            Self::DecisionMade => "decision_made",
            Self::DecisionSettled => "decision_settled",
            Self::DecisionSuperseded => "decision_superseded",
        }
    }
}

/// Source of an event so Nyx-generated prompts are never learned as user-typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventOrigin {
    UserTyped,
    Chip,
    Card,
    Automation,
    NyxGenerated,
    System,
}

impl EventOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserTyped => "user_typed",
            Self::Chip => "chip",
            Self::Card => "card",
            Self::Automation => "automation",
            Self::NyxGenerated => "nyx_generated",
            Self::System => "system",
        }
    }

    /// True when this origin may feed user-behavior learning.
    pub fn learn_as_user_behavior(self) -> bool {
        !matches!(self, Self::NyxGenerated)
    }
}

/// App surface enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Chat,
    Home,
    Pulse,
    PrintLab,
    Settings,
    Notification,
    Background,
    Unknown,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Home => "home",
            Self::Pulse => "pulse",
            Self::PrintLab => "print_lab",
            Self::Settings => "settings",
            Self::Notification => "notification",
            Self::Background => "background",
            Self::Unknown => "unknown",
        }
    }
}

/// Routing / ask lane tag enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneTag {
    Casual,
    Code,
    Research,
    Reasoning,
    Plan,
    Hard,
    Background,
    Unknown,
}

impl LaneTag {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Casual => "casual",
            Self::Code => "code",
            Self::Research => "research",
            Self::Reasoning => "reasoning",
            Self::Plan => "plan",
            Self::Hard => "hard",
            Self::Background => "background",
            Self::Unknown => "unknown",
        }
    }
}

/// How an outcome was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    Explicit,
    Implicit,
    Censored,
}

impl OutcomeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Implicit => "implicit",
            Self::Censored => "censored",
        }
    }
}

/// Component to attribute an outcome to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributionComponent {
    Router,
    Knn,
    Playbook,
    Chips,
    Decide,
    AutoTune,
    Notification,
    PrintLab,
    Chat,
}

impl AttributionComponent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Router => "router",
            Self::Knn => "knn",
            Self::Playbook => "playbook",
            Self::Chips => "chips",
            Self::Decide => "decide",
            Self::AutoTune => "autotune",
            Self::Notification => "notification",
            Self::PrintLab => "print_lab",
            Self::Chat => "chat",
        }
    }
}

/// Closing event that settles an implicit decision window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosingEvent {
    NextUserAction,
    ExplicitFeedback,
    ChipRowClosed,
    ChatClosed,
    PrintJobSent,
    PrintLabEnded,
    AppExit,
    NotificationExpired,
}

/// Cross-feature context captured strictly from cached in-app state.
/// Never stores game names, print names, or free text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventContext {
    pub surface: Surface,
    pub lane: LaneTag,
    pub part_of_day: habit::Part,
    pub active_game: bool,
    pub active_print: bool,
    pub context_hash: u64,
    pub context_bits: u64,
    pub context_ver: u8,
}

impl EventContext {
    /// Build from cached `hub::context()` without polling network or hardware.
    pub fn from_live(surface: Surface, lane: LaneTag, now_ms: u64) -> Self {
        let live = super::hub::context();
        Self::from_situation(surface, lane, &live, now_ms)
    }

    pub fn from_situation(
        surface: Surface,
        lane: LaneTag,
        live: &SituationalContext,
        now_ms: u64,
    ) -> Self {
        let active_game = matches!(live.gaming, Tri::Yes);
        let active_print = matches!(
            live.print,
            PrintPhase::Preparing | PrintPhase::Printing | PrintPhase::Paused
        );
        let part_of_day = habit::Part::of_hour(super::hub::local_hour(now_ms));
        let context_bits = u64::from(active_game)
            | (u64::from(active_print) << 1)
            | (u64::from(live.quiet_hours) << 2)
            | (u64::from(live.on_battery) << 3)
            | (u64::from(live.halted_now()) << 4)
            | ((part_of_day as u64) << 5)
            | ((surface as u64) << 8)
            | ((lane as u64) << 12);
        Self {
            surface,
            lane,
            part_of_day,
            active_game,
            active_print,
            context_hash: live.context_hash(),
            context_bits,
            context_ver: CONTEXT_SCHEMA_VERSION,
        }
    }

    pub fn compact_key(&self) -> String {
        format!(
            "{}|{}|{}|g{}|p{}",
            self.surface.as_str(),
            self.lane.as_str(),
            self.part_of_day.as_str(),
            u8::from(self.active_game),
            u8::from(self.active_print)
        )
    }
}

/// One append-only event record.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRecord {
    pub at_ms: u64,
    pub kind: EventKind,
    /// Salted hash or typed enum id — never free text.
    pub subject: String,
    pub context: EventContext,
    pub origin: EventOrigin,
    pub correlation_id: Option<String>,
    pub value: f64,
    pub outcome: Option<bool>,
    pub outcome_kind: Option<OutcomeKind>,
    pub weight: f64,
    pub dedupe_key: Option<String>,
}

/// One shadow prediction written alongside the deterministic rule decision.
#[derive(Debug, Clone, PartialEq)]
pub struct ShadowEntry {
    pub at_ms: u64,
    pub name: String,
    pub rule_choice: String,
    pub model_choice: String,
    pub model_p: f64,
    pub actual: Option<bool>,
    pub correlation_id: String,
    pub feature_schema_ver: u8,
    pub context_hash: u64,
}

/// Challenger pick recorded on a [`DecisionRecord`] without acting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShadowPick {
    pub learner: String,
    pub action: String,
    pub p: f64,
}

/// Eligibility flags captured at decision time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EligibilityFlags {
    pub guard: bool,
    pub holdout: bool,
    pub privacy_stage: u8,
}

/// Complete decision-time replay record.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionRecord {
    pub decision_id: String,
    pub at_ms: u64,
    pub learner: String,
    pub learner_version: u32,
    pub action_taken: String,
    /// Salted hashed candidate identifiers.
    pub candidates: Vec<String>,
    /// Logging policy propensity for `action_taken`, or `None` if unavailable.
    pub propensity: Option<f64>,
    /// True iff `!eligibility.holdout` and `0 < propensity < 1` (finite).
    pub ope_eligible: bool,
    pub exploring: bool,
    pub context_hash: u64,
    pub feature_schema_ver: u8,
    pub features_json: String,
    pub shadow_picks: Vec<ShadowPick>,
    pub eligibility: EligibilityFlags,
    pub recording_gen: u64,
    pub shown_or_delivered: bool,
    pub expires_at_ms: Option<u64>,
}

/// Honest OPE eligibility rule: missing, invalid, holdout, or deterministic
/// (`p = 1.0`) propensities are always `false`.
pub fn compute_ope_eligible(propensity: Option<f64>, holdout: bool) -> bool {
    if holdout {
        return false;
    }
    propensity.is_some_and(|p| p.is_finite() && p > 0.0 && p < 1.0)
}

impl DecisionRecord {
    /// Construct a decision record with `ope_eligible` computed honestly.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        decision_id: impl Into<String>,
        at_ms: u64,
        learner: impl Into<String>,
        learner_version: u32,
        action_taken: impl Into<String>,
        candidates: Vec<String>,
        propensity: Option<f64>,
        exploring: bool,
        context_hash: u64,
        feature_schema_ver: u8,
        features_json: impl Into<String>,
        shadow_picks: Vec<ShadowPick>,
        eligibility: EligibilityFlags,
        recording_gen: u64,
        shown_or_delivered: bool,
        expires_at_ms: Option<u64>,
    ) -> Self {
        let ope_eligible = compute_ope_eligible(propensity, eligibility.holdout);
        Self {
            decision_id: decision_id.into(),
            at_ms,
            learner: learner.into(),
            learner_version,
            action_taken: action_taken.into(),
            candidates,
            propensity,
            ope_eligible,
            exploring,
            context_hash,
            feature_schema_ver,
            features_json: features_json.into(),
            shadow_picks,
            eligibility,
            recording_gen,
            shown_or_delivered,
            expires_at_ms,
        }
    }

    /// Load a legacy decision row without inventing a propensity.
    /// Legacy rows are always marked `ope_eligible = false`.
    pub fn from_legacy(
        decision_id: impl Into<String>,
        at_ms: u64,
        learner: impl Into<String>,
        action_taken: impl Into<String>,
        context_hash: u64,
    ) -> Self {
        Self::new(
            decision_id,
            at_ms,
            learner,
            0,
            action_taken,
            Vec::new(),
            None,
            false,
            context_hash,
            0,
            "{}",
            Vec::new(),
            EligibilityFlags::default(),
            0,
            true,
            None,
        )
    }
}

/// Persisted unsettled decision row so restarts never score crashes as negative.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDecision {
    pub decision_id: String,
    pub learner: String,
    pub scope_key: String,
    pub created_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub shown_or_delivered: bool,
    pub recording_gen: u64,
    pub payload_json: String,
}

/// Outcome settlement attached to a `decision_id`.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionSettlement {
    pub decision_id: String,
    pub settled_at_ms: Option<u64>,
    pub outcome: Option<f64>,
    pub outcome_kind: OutcomeKind,
    pub component: AttributionComponent,
    pub supersedes: bool,
    pub recording_gen: u64,
}

/// Stored row in `events` (read-back for tests / replay).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub id: i64,
    pub at_ms: u64,
    pub kind: String,
    pub subject: String,
    pub context: String,
    pub context_hash: u64,
    pub origin: String,
    pub correlation_id: Option<String>,
    pub value: f64,
    pub outcome: Option<bool>,
    pub outcome_kind: Option<String>,
    pub weight: f64,
    /// Present when the writer set a dedupe key (playbook meta, chip rows, …).
    pub dedupe_key: Option<String>,
}

/// Stored row in `decisions` (read-back for tests / replay).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredDecision {
    pub decision_id: String,
    pub at_ms: u64,
    pub learner: String,
    pub learner_version: u32,
    pub action_taken: String,
    pub candidates_json: String,
    pub propensity: Option<f64>,
    pub ope_eligible: bool,
    pub exploring: bool,
    pub context_hash: u64,
    pub feature_schema_ver: u8,
    pub features_json: String,
    pub shadow_picks_json: String,
    pub elig_guard: bool,
    pub elig_holdout: bool,
    pub elig_privacy_stage: u8,
    pub shown_or_delivered: bool,
    pub expires_at_ms: Option<u64>,
}

/// Synchronous handle to `{config}/learn/learning.sqlite`.
/// Production hot paths should use [`AsyncEventLog`] / module-level helpers.
pub struct EventStore {
    conn: Connection,
}

impl EventStore {
    pub fn open(config_dir: &Path) -> Result<Self, String> {
        let dir = super::store::dir(config_dir);
        std::fs::create_dir_all(&dir).map_err(err)?;
        let path = db_path(config_dir);
        let existed = path.exists();
        let conn = sqlite_wal::open_wal(&path).map_err(err)?;
        if !existed {
            restrict_file(&path);
        }
        conn.busy_timeout(Duration::from_millis(u64::from(WRITE_BUSY_MS)))
            .map_err(err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(err)?;
        let mut store = Self { conn };
        store.migrate()?;
        store.adopt_legacy_context_log(config_dir)?;
        Ok(store)
    }

    pub fn open_path(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(err)?;
        }
        let existed = path.exists();
        let conn = sqlite_wal::open_wal(path).map_err(err)?;
        if !existed {
            restrict_file(path);
        }
        conn.busy_timeout(Duration::from_millis(u64::from(WRITE_BUSY_MS)))
            .map_err(err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(err)?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(err)?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<(), String> {
        let version: i32 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(err)?;
        if version == 0 {
            self.conn.execute_batch(SCHEMA_V1).map_err(err)?;
            return Ok(());
        }
        if version == SCHEMA_VERSION {
            return Ok(());
        }
        Err(err(format!(
            "unsupported schema version {version} (expected {SCHEMA_VERSION})"
        )))
    }

    /// One-time adoption of legacy `context_changes.sqlite` rows into this DB.
    fn adopt_legacy_context_log(&mut self, config_dir: &Path) -> Result<(), String> {
        let migrated: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'migrated_context_log'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        if migrated.as_deref() == Some("1") {
            return Ok(());
        }
        let legacy_path = context_log::db_path(config_dir);
        if legacy_path.exists() {
            if let Ok(legacy) = context_log::ContextLogStore::open(&legacy_path) {
                if let Ok(rows) = legacy.rows() {
                    let tx = self
                        .conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(err)?;
                    for row in rows {
                        tx.execute(
                            "INSERT INTO context_changes(at_ms, field, prev, new, context_hash, is_baseline)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![
                                row.at_ms as i64,
                                row.field as u8,
                                row.prev.map(i64::from),
                                i64::from(row.new),
                                row.context_hash as i64,
                                i64::from(row.is_baseline),
                            ],
                        )
                        .map_err(err)?;
                    }
                    tx.execute(
                        "INSERT INTO meta(key, value) VALUES ('migrated_context_log', '1')
                         ON CONFLICT(key) DO UPDATE SET value = '1'",
                        [],
                    )
                    .map_err(err)?;
                    tx.commit().map_err(err)?;
                    return Ok(());
                }
            }
        }
        self.conn
            .execute(
                "INSERT INTO meta(key, value) VALUES ('migrated_context_log', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i32, String> {
        self.conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(err)
    }

    pub fn journal_mode(&self) -> Result<String, String> {
        self.conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .map_err(err)
    }

    pub fn insert_event(&self, ev: &EventRecord) -> Result<bool, String> {
        if !ev.origin.learn_as_user_behavior() && ev.kind == EventKind::Ask {
            // Still record Nyx-generated prompts with origin='nyx_generated' so
            // consumers can filter them out; never rewrite origin.
        }
        let outcome_int = ev.outcome.map(i64::from);
        let outcome_kind = ev.outcome_kind.map(OutcomeKind::as_str);
        let changed = self
            .conn
            .execute(
                "INSERT OR IGNORE INTO events(
                    at_ms, kind, subject, context, context_hash, context_bits, context_ver,
                    origin, correlation_id, value, outcome, outcome_kind, weight, dedupe_key
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    ev.at_ms as i64,
                    ev.kind.as_str(),
                    ev.subject,
                    ev.context.compact_key(),
                    ev.context.context_hash as i64,
                    ev.context.context_bits as i64,
                    i64::from(ev.context.context_ver),
                    ev.origin.as_str(),
                    ev.correlation_id,
                    if ev.value.is_finite() { ev.value } else { 0.0 },
                    outcome_int,
                    outcome_kind,
                    if ev.weight.is_finite() && ev.weight >= 0.0 {
                        ev.weight
                    } else {
                        0.0
                    },
                    ev.dedupe_key,
                ],
            )
            .map_err(err)?;
        if changed > 0 && ev.origin.learn_as_user_behavior() && ev.outcome.is_some() {
            let local_hour = super::hub::local_hour(ev.at_ms) as u8;
            let local_day = super::hub::local_day(ev.at_ms);
            self.update_feature_row(
                &ev.subject,
                &ev.context.compact_key(),
                ev.outcome,
                ev.weight,
                local_hour,
                local_day,
                ev.at_ms,
                sequence::HABIT_HALF_LIFE_MS,
            )?;
        }
        Ok(changed > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_feature_row(
        &self,
        subject: &str,
        context: &str,
        outcome: Option<bool>,
        weight: f64,
        local_hour: u8,
        local_day: i64,
        now_ms: u64,
        half_life_ms: u64,
    ) -> Result<(), String> {
        let mut st: sequence::FeatureState = self
            .conn
            .query_row(
                "SELECT yes, no, circ_sin, circ_cos, distinct_days, last_day, updated_ms
                 FROM features WHERE subject = ?1 AND context = ?2",
                params![subject, context],
                |r| {
                    Ok(sequence::FeatureState {
                        yes: r.get(0)?,
                        no: r.get(1)?,
                        circ_sin: r.get(2)?,
                        circ_cos: r.get(3)?,
                        distinct_days: u32::try_from(r.get::<_, i64>(4)?.max(0)).unwrap_or(0),
                        last_day: r.get(5)?,
                        updated_ms: u64::try_from(r.get::<_, i64>(6)?.max(0)).unwrap_or(0),
                    })
                },
            )
            .optional()
            .map_err(err)?
            .unwrap_or_default();
        sequence::update_feature(
            &mut st,
            outcome,
            weight,
            local_hour,
            local_day,
            now_ms,
            half_life_ms,
        );
        self.conn
            .execute(
                "INSERT INTO features(subject, context, yes, no, circ_sin, circ_cos, distinct_days, last_day, updated_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(subject, context) DO UPDATE SET
                    yes = excluded.yes,
                    no = excluded.no,
                    circ_sin = excluded.circ_sin,
                    circ_cos = excluded.circ_cos,
                    distinct_days = excluded.distinct_days,
                    last_day = excluded.last_day,
                    updated_ms = excluded.updated_ms",
                params![
                    subject,
                    context,
                    st.yes,
                    st.no,
                    st.circ_sin,
                    st.circ_cos,
                    i64::from(st.distinct_days),
                    st.last_day,
                    st.updated_ms as i64,
                ],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn insert_transition(
        &self,
        from_key: &str,
        to_key: &str,
        add_w: f64,
        now_ms: u64,
        half_life_ms: u64,
    ) -> Result<(), String> {
        let cur: Option<(f64, i64)> = self
            .conn
            .query_row(
                "SELECT w, updated_ms FROM transitions WHERE from_key = ?1 AND to_key = ?2",
                params![from_key, to_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        let (w_cur, u_cur) = cur.unwrap_or((0.0, 0));
        let (w_next, u_next) = sequence::update_transition(
            w_cur,
            u64::try_from(u_cur.max(0)).unwrap_or(0),
            add_w,
            now_ms,
            half_life_ms,
        );
        self.conn
            .execute(
                "INSERT INTO transitions(from_key, to_key, w, updated_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(from_key, to_key) DO UPDATE SET
                    w = excluded.w,
                    updated_ms = excluded.updated_ms",
                params![from_key, to_key, w_next, u_next as i64],
            )
            .map_err(err)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_model(
        &mut self,
        name: &str,
        version: i64,
        schema: i64,
        trained_ms: u64,
        n: i64,
        brier: Option<f64>,
        ece: Option<f64>,
        blob: &[u8],
        active: bool,
    ) -> Result<(), String> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        if active {
            tx.execute(
                "UPDATE models SET active = 0 WHERE name = ?1",
                params![name],
            )
            .map_err(err)?;
        }
        tx.execute(
            "INSERT INTO models(name, version, schema, trained_ms, n, brier, ece, blob, active)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(name, version) DO UPDATE SET
                schema = excluded.schema,
                trained_ms = excluded.trained_ms,
                n = excluded.n,
                brier = excluded.brier,
                ece = excluded.ece,
                blob = excluded.blob,
                active = excluded.active",
            params![
                name,
                version,
                schema,
                trained_ms as i64,
                n,
                brier,
                ece,
                blob,
                i64::from(active)
            ],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(())
    }

    pub fn insert_shadow(&self, entry: &ShadowEntry) -> Result<(), String> {
        let p = if entry.model_p.is_finite() {
            entry.model_p
        } else {
            f64::NAN
        };
        self.conn
            .execute(
                "INSERT INTO shadow(
                    at_ms, name, rule_choice, model_choice, model_p, actual,
                    correlation_id, feature_schema_ver, context_hash
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    entry.at_ms as i64,
                    entry.name,
                    entry.rule_choice,
                    entry.model_choice,
                    p,
                    entry.actual.map(i64::from),
                    entry.correlation_id,
                    i64::from(entry.feature_schema_ver),
                    entry.context_hash as i64,
                ],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn record_decision(&self, rec: &DecisionRecord) -> Result<(), String> {
        let candidates_json = serde_json::to_string(&rec.candidates).map_err(err)?;
        let shadow_picks_json = serde_json::to_string(&rec.shadow_picks).map_err(err)?;
        let ope = compute_ope_eligible(rec.propensity, rec.eligibility.holdout) && rec.ope_eligible;
        self.conn
            .execute(
                "INSERT OR IGNORE INTO decisions(
                    decision_id, at_ms, learner, learner_version, action_taken, candidates_json,
                    propensity, ope_eligible, exploring, context_hash, feature_schema_ver,
                    features_json, shadow_picks_json, elig_guard, elig_holdout, elig_privacy_stage,
                    recording_gen, shown_or_delivered, expires_at_ms
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                params![
                    rec.decision_id,
                    rec.at_ms as i64,
                    rec.learner,
                    i64::from(rec.learner_version),
                    rec.action_taken,
                    candidates_json,
                    rec.propensity,
                    i64::from(ope),
                    i64::from(rec.exploring),
                    rec.context_hash as i64,
                    i64::from(rec.feature_schema_ver),
                    rec.features_json,
                    shadow_picks_json,
                    i64::from(rec.eligibility.guard),
                    i64::from(rec.eligibility.holdout),
                    i64::from(rec.eligibility.privacy_stage),
                    rec.recording_gen as i64,
                    i64::from(rec.shown_or_delivered),
                    rec.expires_at_ms.map(|v| v as i64),
                ],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn put_pending(&self, pending: &PendingDecision) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO pending_decisions(
                    decision_id, learner, scope_key, created_at_ms, expires_at_ms,
                    shown_or_delivered, recording_gen, payload_json
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ON CONFLICT(decision_id) DO UPDATE SET
                    expires_at_ms = excluded.expires_at_ms,
                    shown_or_delivered = excluded.shown_or_delivered,
                    payload_json = excluded.payload_json",
                params![
                    pending.decision_id,
                    pending.learner,
                    pending.scope_key,
                    pending.created_at_ms as i64,
                    pending.expires_at_ms.map(|v| v as i64),
                    i64::from(pending.shown_or_delivered),
                    pending.recording_gen as i64,
                    pending.payload_json,
                ],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Restore unsettled pending decisions (crash/exit never converts them to negatives).
    pub fn load_pending(&self, learner: Option<&str>) -> Result<Vec<PendingDecision>, String> {
        let mut out = Vec::new();
        let sql = if learner.is_some() {
            "SELECT decision_id, learner, scope_key, created_at_ms, expires_at_ms,
                    shown_or_delivered, recording_gen, payload_json
             FROM pending_decisions WHERE learner = ?1 ORDER BY created_at_ms ASC"
        } else {
            "SELECT decision_id, learner, scope_key, created_at_ms, expires_at_ms,
                    shown_or_delivered, recording_gen, payload_json
             FROM pending_decisions ORDER BY created_at_ms ASC"
        };
        let mut stmt = self.conn.prepare(sql).map_err(err)?;
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok(PendingDecision {
                decision_id: r.get(0)?,
                learner: r.get(1)?,
                scope_key: r.get(2)?,
                created_at_ms: u64::try_from(r.get::<_, i64>(3)?.max(0)).unwrap_or(0),
                expires_at_ms: r
                    .get::<_, Option<i64>>(4)?
                    .map(|v| u64::try_from(v.max(0)).unwrap_or(0)),
                shown_or_delivered: r.get::<_, i64>(5)? != 0,
                recording_gen: u64::try_from(r.get::<_, i64>(6)?.max(0)).unwrap_or(0),
                payload_json: r.get(7)?,
            })
        };
        if let Some(l) = learner {
            let rows = stmt.query_map([l], map_row).map_err(err)?;
            for row in rows {
                out.push(row.map_err(err)?);
            }
        } else {
            let rows = stmt.query_map([], map_row).map_err(err)?;
            for row in rows {
                out.push(row.map_err(err)?);
            }
        }
        Ok(out)
    }

    /// Settle a decision once by appending to `decision_outcomes`.
    ///
    /// - A duplicate close (`!supersedes`) is ignored without double-counting.
    /// - A late explicit correction (`supersedes = true`) appends a superseding
    ///   row linked to the same `decision_id`.
    /// - Censored outcomes store `outcome = NULL` and never alter shadow scores.
    pub fn settle_decision(&mut self, s: &DecisionSettlement) -> Result<bool, String> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;

        let existing_non_censored: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM decision_outcomes
                 WHERE decision_id = ?1 AND outcome_kind <> 'censored'",
                params![s.decision_id],
                |r| r.get(0),
            )
            .map_err(err)?;

        if !s.supersedes && existing_non_censored > 0 {
            tx.execute(
                "DELETE FROM pending_decisions WHERE decision_id = ?1",
                params![s.decision_id],
            )
            .map_err(err)?;
            tx.commit().map_err(err)?;
            return Ok(false);
        }

        let (stored_outcome, stored_settled_ms) = match s.outcome_kind {
            OutcomeKind::Censored => (None, None),
            OutcomeKind::Explicit | OutcomeKind::Implicit => {
                (s.outcome.filter(|v| v.is_finite()), s.settled_at_ms)
            }
        };

        tx.execute(
            "INSERT INTO decision_outcomes(
                decision_id, settled_at_ms, outcome, outcome_kind, component, supersedes, recording_gen
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                s.decision_id,
                stored_settled_ms.map(|v| v as i64),
                stored_outcome,
                s.outcome_kind.as_str(),
                s.component.as_str(),
                i64::from(s.supersedes),
                s.recording_gen as i64,
            ],
        )
        .map_err(err)?;

        // Derived shadow.actual may be filled without rewriting historical events rows.
        if let Some(val) = stored_outcome {
            let actual_int = i64::from(val >= 0.5);
            tx.execute(
                "UPDATE shadow SET actual = ?1 WHERE correlation_id = ?2",
                params![actual_int, s.decision_id],
            )
            .map_err(err)?;
        }

        tx.execute(
            "DELETE FROM pending_decisions WHERE decision_id = ?1",
            params![s.decision_id],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(true)
    }

    /// Expire pending decisions past their deadline.
    ///
    /// Shown/delivered items settle as weak implicit ignore (`0.0`);
    /// suppressed/undelivered/holdout items remain **censored** (`NULL`).
    pub fn expire_pending(&mut self, now_ms: u64, recording_gen: u64) -> Result<usize, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT decision_id, learner, shown_or_delivered
                 FROM pending_decisions
                 WHERE expires_at_ms IS NOT NULL AND expires_at_ms <= ?1",
            )
            .map_err(err)?;
        let expired: Vec<(String, String, bool)> = stmt
            .query_map([now_ms as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        drop(stmt);

        let mut settled = 0usize;
        for (did, learner, shown) in expired {
            let component = match learner.as_str() {
                "notifications" => AttributionComponent::Notification,
                "chip_rank" | "chips" => AttributionComponent::Chips,
                "route_bandit" => AttributionComponent::Router,
                "route_knn" => AttributionComponent::Knn,
                "playbook_select" => AttributionComponent::Playbook,
                "autotune" => AttributionComponent::AutoTune,
                "print_lab" => AttributionComponent::PrintLab,
                _ => AttributionComponent::Decide,
            };
            let settlement = if shown {
                DecisionSettlement {
                    decision_id: did,
                    settled_at_ms: Some(now_ms),
                    outcome: Some(0.0),
                    outcome_kind: OutcomeKind::Implicit,
                    component,
                    supersedes: false,
                    recording_gen,
                }
            } else {
                DecisionSettlement {
                    decision_id: did,
                    settled_at_ms: None,
                    outcome: None,
                    outcome_kind: OutcomeKind::Censored,
                    component,
                    supersedes: false,
                    recording_gen,
                }
            };
            if self.settle_decision(&settlement)? {
                settled += 1;
            }
        }
        Ok(settled)
    }

    pub fn insert_context_changes(&mut self, rows: &[ContextChangeTuple]) -> Result<usize, String> {
        if rows.is_empty() {
            return Ok(0);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        for &(at_ms, field, prev, new, hash, is_baseline) in rows {
            tx.execute(
                "INSERT INTO context_changes(at_ms, field, prev, new, context_hash, is_baseline)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    at_ms as i64,
                    field as u8,
                    prev.map(i64::from),
                    i64::from(new),
                    hash as i64,
                    i64::from(is_baseline),
                ],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(rows.len())
    }

    /// Return the `context_hash` of the latest `context_changes` row at or before `at_ms`.
    pub fn context_hash_at(&self, at_ms: u64) -> Result<Option<u64>, String> {
        let hash: Option<i64> = self
            .conn
            .query_row(
                "SELECT context_hash FROM context_changes
                 WHERE at_ms <= ?1
                 ORDER BY at_ms DESC, id DESC
                 LIMIT 1",
                [at_ms as i64],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        Ok(hash.map(|h| h as u64))
    }

    /// Prune rows older than `retention_ms` or beyond `max_rows` per table.
    /// Keeps `features`, protects the latest complete `context_changes` baseline,
    /// and keeps the active model plus at most one previous version per name.
    pub fn prune(&mut self, now_ms: u64, retention_ms: u64, max_rows: usize) -> Result<(), String> {
        let cutoff = i64::try_from(now_ms.saturating_sub(retention_ms)).unwrap_or(i64::MAX);
        let max_i64 = max_rows as i64;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;

        for (table, col) in [
            ("events", "at_ms"),
            ("shadow", "at_ms"),
            ("decisions", "at_ms"),
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE {col} < ?1"),
                params![cutoff],
            )
            .map_err(err)?;
            let id_col = if table == "decisions" { "rowid" } else { "id" };
            let count: i64 = tx
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .map_err(err)?;
            if count > max_i64 {
                let overflow = count - max_i64;
                tx.execute(
                    &format!(
                        "DELETE FROM {table} WHERE {id_col} IN (
                            SELECT {id_col} FROM {table} ORDER BY {col} ASC, {id_col} ASC LIMIT ?1
                         )"
                    ),
                    params![overflow],
                )
                .map_err(err)?;
            }
        }

        // decision_outcomes: prune orphaned or expired rows and cap size.
        tx.execute(
            "DELETE FROM decision_outcomes
             WHERE (settled_at_ms IS NOT NULL AND settled_at_ms < ?1)
                OR decision_id NOT IN (SELECT decision_id FROM decisions)",
            params![cutoff],
        )
        .map_err(err)?;
        let out_count: i64 = tx
            .query_row("SELECT COUNT(*) FROM decision_outcomes", [], |r| r.get(0))
            .map_err(err)?;
        if out_count > max_i64 {
            tx.execute(
                "DELETE FROM decision_outcomes WHERE id IN (
                    SELECT id FROM decision_outcomes ORDER BY id ASC LIMIT ?1
                 )",
                params![out_count - max_i64],
            )
            .map_err(err)?;
        }

        // context_changes: protect latest complete baseline group.
        let protect_from: i64 = tx
            .query_row(
                "SELECT MIN(id) FROM context_changes
                 WHERE is_baseline = 1 AND at_ms = (
                    SELECT MAX(at_ms) FROM context_changes WHERE is_baseline = 1
                 )",
                [],
                |r| r.get::<_, Option<i64>>(0),
            )
            .map_err(err)?
            .unwrap_or(i64::MAX);
        tx.execute(
            "DELETE FROM context_changes WHERE at_ms < ?1 AND id < ?2",
            params![cutoff, protect_from],
        )
        .map_err(err)?;
        let ctx_count: i64 = tx
            .query_row("SELECT COUNT(*) FROM context_changes", [], |r| r.get(0))
            .map_err(err)?;
        if ctx_count > max_i64 {
            tx.execute(
                "DELETE FROM context_changes WHERE id IN (
                    SELECT id FROM context_changes WHERE id < ?1 ORDER BY at_ms ASC, id ASC LIMIT ?2
                 )",
                params![protect_from, ctx_count - max_i64],
            )
            .map_err(err)?;
        }

        // models: keep active version plus at most 1 highest-version inactive row per name.
        let model_names: Vec<String> = {
            let mut stmt = tx
                .prepare("SELECT DISTINCT name FROM models")
                .map_err(err)?;
            stmt.query_map([], |r| r.get(0))
                .map_err(err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?
        };
        for name in model_names {
            let prev: Option<i64> = tx
                .query_row(
                    "SELECT version FROM models WHERE name = ?1 AND active = 0
                     ORDER BY version DESC LIMIT 1",
                    params![name],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            if let Some(keep_prev) = prev {
                tx.execute(
                    "DELETE FROM models WHERE name = ?1 AND active = 0 AND version <> ?2",
                    params![name, keep_prev],
                )
                .map_err(err)?;
            }
        }

        tx.commit().map_err(err)?;
        Ok(())
    }

    /// Clear all learning tables and truncate the WAL so no old bytes remain.
    pub fn clear_all(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "BEGIN IMMEDIATE;
                 DELETE FROM events;
                 DELETE FROM features;
                 DELETE FROM transitions;
                 DELETE FROM models;
                 DELETE FROM shadow;
                 DELETE FROM decisions;
                 DELETE FROM decision_outcomes;
                 DELETE FROM pending_decisions;
                 DELETE FROM context_changes;
                 COMMIT;
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn count_table(&self, table: &str) -> Result<usize, String> {
        let allowed = [
            "events",
            "features",
            "transitions",
            "models",
            "shadow",
            "decisions",
            "decision_outcomes",
            "pending_decisions",
            "context_changes",
            "meta",
        ];
        if !allowed.contains(&table) {
            return Err(err(format!("unknown table {table}")));
        }
        let n: i64 = self
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .map_err(err)?;
        Ok(usize::try_from(n.max(0)).unwrap_or(0))
    }

    pub fn events(&self) -> Result<Vec<StoredEvent>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, at_ms, kind, subject, context, context_hash, origin,
                        correlation_id, value, outcome, outcome_kind, weight, dedupe_key
                 FROM events ORDER BY id ASC",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                let outcome: Option<i64> = r.get(9)?;
                Ok(StoredEvent {
                    id: r.get(0)?,
                    at_ms: u64::try_from(r.get::<_, i64>(1)?.max(0)).unwrap_or(0),
                    kind: r.get(2)?,
                    subject: r.get(3)?,
                    context: r.get(4)?,
                    context_hash: r.get::<_, i64>(5)? as u64,
                    origin: r.get(6)?,
                    correlation_id: r.get(7)?,
                    value: r.get(8)?,
                    outcome: outcome.map(|v| v != 0),
                    outcome_kind: r.get(10)?,
                    weight: r.get(11)?,
                    dedupe_key: r.get(12)?,
                })
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(rows)
    }

    pub fn decisions(&self) -> Result<Vec<StoredDecision>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT decision_id, at_ms, learner, learner_version, action_taken,
                        candidates_json, propensity, ope_eligible, exploring, context_hash,
                        feature_schema_ver, features_json, shadow_picks_json,
                        elig_guard, elig_holdout, elig_privacy_stage,
                        shown_or_delivered, expires_at_ms
                 FROM decisions ORDER BY at_ms ASC, decision_id ASC",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(StoredDecision {
                    decision_id: r.get(0)?,
                    at_ms: u64::try_from(r.get::<_, i64>(1)?.max(0)).unwrap_or(0),
                    learner: r.get(2)?,
                    learner_version: u32::try_from(r.get::<_, i64>(3)?.max(0)).unwrap_or(0),
                    action_taken: r.get(4)?,
                    candidates_json: r.get(5)?,
                    propensity: r.get(6)?,
                    ope_eligible: r.get::<_, i64>(7)? != 0,
                    exploring: r.get::<_, i64>(8)? != 0,
                    context_hash: r.get::<_, i64>(9)? as u64,
                    feature_schema_ver: u8::try_from(r.get::<_, i64>(10)?.max(0)).unwrap_or(0),
                    features_json: r.get(11)?,
                    shadow_picks_json: r.get(12)?,
                    elig_guard: r.get::<_, i64>(13)? != 0,
                    elig_holdout: r.get::<_, i64>(14)? != 0,
                    elig_privacy_stage: u8::try_from(r.get::<_, i64>(15)?.max(0)).unwrap_or(0),
                    shown_or_delivered: r.get::<_, i64>(16)? != 0,
                    expires_at_ms: r
                        .get::<_, Option<i64>>(17)?
                        .map(|v| u64::try_from(v.max(0)).unwrap_or(0)),
                })
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(rows)
    }

    pub fn outcomes_for(
        &self,
        decision_id: &str,
    ) -> Result<Vec<(Option<f64>, String, bool)>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT outcome, outcome_kind, supersedes
                 FROM decision_outcomes WHERE decision_id = ?1 ORDER BY id ASC",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([decision_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(rows)
    }

    pub fn model_versions(&self, name: &str) -> Result<Vec<(i64, bool)>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT version, active FROM models WHERE name = ?1 ORDER BY version ASC")
            .map_err(err)?;
        let rows = stmt
            .query_map([name], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(rows)
    }

    /// Hold an exclusive lock on the DB for locked/failure tests.
    pub fn raw_busy_lock(path: &Path) -> Result<Connection, String> {
        let conn = sqlite_wal::open_wal(path).map_err(err)?;
        conn.execute_batch("BEGIN EXCLUSIVE;").map_err(err)?;
        Ok(conn)
    }
}

enum Cmd {
    Event {
        reset_gen: u64,
        ev: EventRecord,
    },
    Shadow {
        reset_gen: u64,
        entry: ShadowEntry,
    },
    Decision {
        reset_gen: u64,
        rec: DecisionRecord,
    },
    Pending {
        reset_gen: u64,
        pending: PendingDecision,
    },
    Settle {
        reset_gen: u64,
        settlement: DecisionSettlement,
    },
    ContextChanges {
        reset_gen: u64,
        rows: Vec<(u64, ContextField, Option<u8>, u8, u64, bool)>,
    },
    Clear {
        reset_gen: u64,
        ack: mpsc::Sender<Result<(), String>>,
    },
    Flush(mpsc::Sender<()>),
    Shutdown,
}

/// Non-blocking bounded async writer for `learning.sqlite`.
pub struct AsyncEventLog {
    tx: SyncSender<Cmd>,
    dropped: Arc<AtomicU64>,
    reset_generation: Arc<AtomicU64>,
    last_ctx: Mutex<Option<SituationalContext>>,
    baselined: AtomicU64,
    config_dir: PathBuf,
    worker: Option<JoinHandle<()>>,
}

impl AsyncEventLog {
    pub fn open(config_dir: &Path) -> Result<Self, String> {
        let _ = EventStore::open(config_dir)?;
        let _ = load_or_create_salt(config_dir);
        let (tx, rx) = mpsc::sync_channel::<Cmd>(ASYNC_QUEUE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let reset_generation = Arc::new(AtomicU64::new(0));
        let dropped_w = Arc::clone(&dropped);
        let cfg = config_dir.to_path_buf();
        let worker = std::thread::Builder::new()
            .name("learn-events".into())
            .spawn(move || writer_loop(cfg, rx, dropped_w))
            .map_err(err)?;
        Ok(Self {
            tx,
            dropped,
            reset_generation,
            last_ctx: Mutex::new(None),
            baselined: AtomicU64::new(0),
            config_dir: config_dir.to_path_buf(),
            worker: Some(worker),
        })
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn reset_generation(&self) -> u64 {
        self.reset_generation.load(Ordering::Acquire)
    }

    pub fn enqueue_event(&self, ev: EventRecord) -> bool {
        let cmd = Cmd::Event {
            reset_gen: self.reset_generation(),
            ev,
        };
        if self.tx.try_send(cmd).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn enqueue_shadow(&self, entry: ShadowEntry) -> bool {
        let cmd = Cmd::Shadow {
            reset_gen: self.reset_generation(),
            entry,
        };
        if self.tx.try_send(cmd).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn enqueue_decision(&self, rec: DecisionRecord) -> bool {
        let cmd = Cmd::Decision {
            reset_gen: self.reset_generation(),
            rec,
        };
        if self.tx.try_send(cmd).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn enqueue_pending(&self, pending: PendingDecision) -> bool {
        let cmd = Cmd::Pending {
            reset_gen: self.reset_generation(),
            pending,
        };
        if self.tx.try_send(cmd).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn enqueue_settlement(&self, settlement: DecisionSettlement) -> bool {
        let cmd = Cmd::Settle {
            reset_gen: self.reset_generation(),
            settlement,
        };
        if self.tx.try_send(cmd).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn observe_context(&self, ctx: SituationalContext) {
        let reset_gen = self.reset_generation();
        let mut last = self.last_ctx.lock().unwrap_or_else(|e| e.into_inner());
        let need_baseline = self.baselined.load(Ordering::Acquire) == 0 || last.is_none();
        let at_ms = if ctx.at_ms == 0 {
            crate::now_ms()
        } else {
            ctx.at_ms
        };
        let hash = ctx.context_hash();
        let rows = if need_baseline {
            self.baselined.store(1, Ordering::Release);
            ContextField::ALL
                .into_iter()
                .map(|f| {
                    (
                        at_ms,
                        f,
                        None,
                        context_log::field_value(&ctx, f),
                        hash,
                        true,
                    )
                })
                .collect()
        } else if let Some(prev) = *last {
            context_log::diff(&prev, &ctx)
                .into_iter()
                .map(|(f, old, new)| (at_ms, f, Some(old), new, hash, false))
                .collect()
        } else {
            Vec::new()
        };
        *last = Some(ctx);
        drop(last);
        if rows.is_empty() {
            return;
        }
        let n = rows.len() as u64;
        if self
            .tx
            .try_send(Cmd::ContextChanges { reset_gen, rows })
            .is_err()
        {
            self.dropped.fetch_add(n, Ordering::Relaxed);
        }
    }

    pub fn flush(&self) -> bool {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(Cmd::Flush(ack_tx)).is_err() {
            return false;
        }
        !matches!(
            ack_rx.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected)
        )
    }

    /// Increment reset generation, drop queued pre-reset writes, clear all
    /// tables, truncate the WAL, and rotate the local device salt.
    pub fn forget(&self) -> Result<(), String> {
        let next_gen = self.reset_generation.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut last) = self.last_ctx.lock() {
            *last = None;
        }
        self.baselined.store(0, Ordering::Release);
        let _ = rotate_salt(&self.config_dir);
        let (ack_tx, ack_rx) = mpsc::channel();
        self.tx
            .send(Cmd::Clear {
                reset_gen: next_gen,
                ack: ack_tx,
            })
            .map_err(|_| err("writer thread unavailable"))?;
        match ack_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(res) => res,
            Err(_) => Err(err("timed out clearing learning database")),
        }
    }
}

impl Drop for AsyncEventLog {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn writer_loop(config_dir: PathBuf, rx: mpsc::Receiver<Cmd>, dropped: Arc<AtomicU64>) {
    let Ok(mut store) = EventStore::open(&config_dir) else {
        while let Ok(cmd) = rx.recv() {
            match cmd {
                Cmd::Clear { ack, .. } => {
                    let _ = ack.send(Err(err("database unavailable")));
                }
                Cmd::Flush(ack) => {
                    let _ = ack.send(());
                }
                Cmd::Shutdown => break,
                _ => {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        return;
    };
    let mut since_prune = 0u64;
    let mut active_gen = 0u64;
    while let Ok(cmd) = rx.recv() {
        let mut batch = vec![cmd];
        while let Ok(next) = rx.try_recv() {
            batch.push(next);
        }

        // Apply any Clear command first so pre-reset items in the same batch drop.
        let mut shutdown = false;
        let mut flush_acks = Vec::new();
        for item in &batch {
            if let Cmd::Clear { reset_gen, .. } = item {
                active_gen = active_gen.max(*reset_gen);
            }
        }
        for item in batch {
            match item {
                Cmd::Clear { reset_gen, ack } => {
                    active_gen = active_gen.max(reset_gen);
                    let _ = ack.send(store.clear_all());
                }
                Cmd::Flush(ack) => flush_acks.push(ack),
                Cmd::Shutdown => shutdown = true,
                Cmd::Event { reset_gen, ev } if reset_gen >= active_gen => {
                    match store.insert_event(&ev) {
                        Ok(true) => since_prune = since_prune.saturating_add(1),
                        Ok(false) => {}
                        Err(_) => {
                            dropped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                Cmd::Shadow { reset_gen, entry } if reset_gen >= active_gen => {
                    if store.insert_shadow(&entry).is_ok() {
                        since_prune = since_prune.saturating_add(1);
                    } else {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Cmd::Decision { reset_gen, rec } if reset_gen >= active_gen => {
                    if store.record_decision(&rec).is_ok() {
                        since_prune = since_prune.saturating_add(1);
                    } else {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Cmd::Pending { reset_gen, pending } if reset_gen >= active_gen => {
                    if store.put_pending(&pending).is_err() {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Cmd::Settle {
                    reset_gen,
                    settlement,
                } if reset_gen >= active_gen => {
                    if store.settle_decision(&settlement).is_err() {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Cmd::ContextChanges { reset_gen, rows } if reset_gen >= active_gen => {
                    if let Ok(n) = store.insert_context_changes(&rows) {
                        since_prune = since_prune.saturating_add(n as u64);
                    } else {
                        dropped.fetch_add(rows.len() as u64, Ordering::Relaxed);
                    }
                }
                // Stale pre-reset command: silently discard.
                _ => {}
            }
        }

        if since_prune >= PRUNE_EVERY_WRITES {
            since_prune = 0;
            let _ = store.prune(crate::now_ms(), RETENTION_MS, MAX_ROWS);
        }
        for ack in flush_acks {
            let _ = ack.send(());
        }
        if shutdown {
            break;
        }
    }
}

struct GlobalState {
    log: Option<AsyncEventLog>,
    salt: [u8; 32],
    config_dir: PathBuf,
}

static GLOBAL: OnceLock<Mutex<GlobalState>> = OnceLock::new();

/// Start the process-wide unified event log under `config_dir`. Safe to call once.
pub fn start(config_dir: &Path) {
    let _ = GLOBAL.get_or_init(|| {
        let salt = load_or_create_salt(config_dir);
        let log = AsyncEventLog::open(config_dir).ok();
        Mutex::new(GlobalState {
            log,
            salt,
            config_dir: config_dir.to_path_buf(),
        })
    });
}

fn with_global<R>(f: impl FnOnce(&mut GlobalState) -> R) -> Option<R> {
    GLOBAL
        .get()
        .map(|m| f(&mut m.lock().unwrap_or_else(|e| e.into_inner())))
}

/// True once [`start`] has been called in this process.
pub fn started() -> bool {
    GLOBAL.get().is_some()
}

/// Local device salt for hashing subjects/candidates, if started.
pub fn device_salt() -> Option<[u8; 32]> {
    with_global(|g| g.salt)
}

/// Salted hash using the process device salt (or a fallback hash if not started).
pub fn hash_subject(domain: &str, raw: &str) -> String {
    let salt = device_salt().unwrap_or([0u8; 32]);
    salted_hash(&salt, domain, raw)
}

/// Number of dropped events/writes due to full queue or DB error.
pub fn dropped() -> u64 {
    with_global(|g| g.log.as_ref().map_or(0, AsyncEventLog::dropped)).unwrap_or(0)
}

/// Non-blocking event enqueue. No-op before [`start`] or when learning is paused.
pub fn record_event(ev: EventRecord) {
    if super::hub::paused() {
        return;
    }
    let _ = with_global(|g| {
        if let Some(log) = g.log.as_ref() {
            log.enqueue_event(ev);
        }
    });
}

/// Non-blocking shadow prediction enqueue.
pub fn log_shadow(entry: ShadowEntry) {
    if super::hub::paused() {
        return;
    }
    let _ = with_global(|g| {
        if let Some(log) = g.log.as_ref() {
            log.enqueue_shadow(entry);
        }
    });
}

/// Non-blocking decision-time replay record enqueue.
pub fn record_decision(rec: DecisionRecord) {
    if super::hub::paused() {
        return;
    }
    let _ = with_global(|g| {
        if let Some(log) = g.log.as_ref() {
            log.enqueue_decision(rec);
        }
    });
}

/// Non-blocking pending-decision persistence.
pub fn put_pending_decision(pending: PendingDecision) {
    if super::hub::paused() {
        return;
    }
    let _ = with_global(|g| {
        if let Some(log) = g.log.as_ref() {
            log.enqueue_pending(pending);
        }
    });
}

/// Non-blocking decision settlement enqueue.
pub fn settle_decision(settlement: DecisionSettlement) {
    if super::hub::paused() {
        return;
    }
    let _ = with_global(|g| {
        if let Some(log) = g.log.as_ref() {
            log.enqueue_settlement(settlement);
        }
    });
}

/// Record a context-change diff into `learning.sqlite`.
pub fn observe_context(ctx: SituationalContext) {
    if super::hub::paused() {
        return;
    }
    let _ = with_global(|g| {
        if let Some(log) = g.log.as_ref() {
            log.observe_context(ctx);
        }
    });
}

/// Flush pending async writes.
pub fn flush() -> bool {
    with_global(|g| g.log.as_ref().is_some_and(AsyncEventLog::flush)).unwrap_or(false)
}

/// Forget the process-wide event log and rotate its salt.
pub fn forget() -> Result<(), String> {
    match with_global(|g| {
        let res = if let Some(log) = g.log.as_ref() {
            log.forget()
        } else {
            forget_in(&g.config_dir)
        };
        g.salt = load_or_create_salt(&g.config_dir);
        res
    }) {
        Some(res) => res,
        None => Ok(()),
    }
}

/// Forget the learning database under an explicit `config_dir` (for coordinator / tests).
pub fn forget_in(config_dir: &Path) -> Result<(), String> {
    let path = db_path(config_dir);
    if path.exists() {
        let store = EventStore::open_path(&path)?;
        store.clear_all()?;
    }
    let _ = rotate_salt(config_dir);
    Ok(())
}

/// Convenience helper to check if the global log belongs to `config_dir`.
pub fn owns(config_dir: &Path) -> bool {
    with_global(|g| g.config_dir == config_dir).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nyx-learn-events-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn schema_wal_strict_and_user_version() {
        let dir = tmp("schema");
        let store = EventStore::open(&dir).unwrap();
        assert_eq!(store.schema_version().unwrap(), 1);
        assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");
        for table in [
            "events",
            "features",
            "transitions",
            "models",
            "shadow",
            "decisions",
            "decision_outcomes",
            "pending_decisions",
            "context_changes",
        ] {
            assert_eq!(store.count_table(table).unwrap(), 0, "table {table}");
        }
        assert_eq!(store.count_table("meta").unwrap(), 1, "table meta");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ope_eligibility_rejects_missing_invalid_holdout_and_deterministic() {
        assert!(!compute_ope_eligible(None, false));
        assert!(!compute_ope_eligible(Some(1.0), false));
        assert!(!compute_ope_eligible(Some(0.0), false));
        assert!(!compute_ope_eligible(Some(-0.2), false));
        assert!(!compute_ope_eligible(Some(1.2), false));
        assert!(!compute_ope_eligible(Some(f64::NAN), false));
        assert!(!compute_ope_eligible(Some(0.5), true));
        assert!(compute_ope_eligible(Some(0.5), false));
        assert!(!DecisionRecord::from_legacy("d1", 10, "bandit", "a", 123).ope_eligible);
    }

    #[test]
    fn retention_prunes_age_rows_and_keeps_active_plus_one_model() {
        let dir = tmp("retention");
        let mut store = EventStore::open(&dir).unwrap();
        let now = 200 * 86_400_000u64;
        let old = now - RETENTION_MS - 1_000;
        let ctx = EventContext::from_situation(
            Surface::Chat,
            LaneTag::Casual,
            &SituationalContext::default(),
            now,
        );
        store
            .insert_event(&EventRecord {
                at_ms: old,
                kind: EventKind::Ask,
                subject: "subj-old".into(),
                context: ctx,
                origin: EventOrigin::UserTyped,
                correlation_id: None,
                value: 1.0,
                outcome: Some(true),
                outcome_kind: Some(OutcomeKind::Explicit),
                weight: 1.0,
                dedupe_key: None,
            })
            .unwrap();
        store
            .insert_event(&EventRecord {
                at_ms: now,
                kind: EventKind::Ask,
                subject: "subj-new".into(),
                context: ctx,
                origin: EventOrigin::UserTyped,
                correlation_id: None,
                value: 1.0,
                outcome: Some(true),
                outcome_kind: Some(OutcomeKind::Explicit),
                weight: 1.0,
                dedupe_key: None,
            })
            .unwrap();
        for v in 1..=4i64 {
            store
                .insert_model(
                    "chip_model",
                    v,
                    1,
                    now,
                    100,
                    Some(0.1),
                    Some(0.05),
                    b"m",
                    v == 4,
                )
                .unwrap();
        }
        store.prune(now, RETENTION_MS, MAX_ROWS).unwrap();
        assert_eq!(store.count_table("events").unwrap(), 1);
        assert_eq!(store.count_table("features").unwrap(), 2);
        assert_eq!(
            store.model_versions("chip_model").unwrap(),
            vec![(3, false), (4, true)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_dedupe_key_does_not_double_count() {
        let dir = tmp("dedupe");
        let store = EventStore::open(&dir).unwrap();
        let ctx = EventContext::from_situation(
            Surface::Chat,
            LaneTag::Casual,
            &SituationalContext::default(),
            1_000,
        );
        let ev = EventRecord {
            at_ms: 1_000,
            kind: EventKind::ChipPick,
            subject: "chip-abc".into(),
            context: ctx,
            origin: EventOrigin::Chip,
            correlation_id: Some("d-1".into()),
            value: 1.0,
            outcome: Some(true),
            outcome_kind: Some(OutcomeKind::Explicit),
            weight: 1.0,
            dedupe_key: Some("chip-pick:row1:chip-abc".into()),
        };
        assert!(store.insert_event(&ev).unwrap());
        assert!(!store.insert_event(&ev).unwrap());
        assert_eq!(store.count_table("events").unwrap(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
