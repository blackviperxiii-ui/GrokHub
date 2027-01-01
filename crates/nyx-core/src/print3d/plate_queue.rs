//! Per-printer plate queue state and bed cool-down readiness tracking.
//!
//! This module is pure state and persistence only. It never opens a socket,
//! never talks to Moonraker `[job_queue]`, and never starts a print on its own.
//! The only way an item transitions to [`QueueItemState::Printing`] is
//! [`PlateQueueStore::mark_started_after_approval`] after the user approves the
//! existing Print Lab pre-flight card with the physical bed-clear check.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::profiles::WasteReduction;
use crate::creality::JobState;

/// File inside the config directory where queued plates and cool-down prefs live.
pub const PLATE_QUEUE_FILE: &str = "print-lab-plate-queue.json";

/// Lower bound for a user-supplied bed cool-down alert threshold (°C).
pub const MIN_COOLDOWN_TEMP_C: f32 = 10.0;

/// Upper bound for a user-supplied bed cool-down alert threshold (°C).
pub const MAX_COOLDOWN_TEMP_C: f32 = 100.0;

/// Lifecycle state of one queued plate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueItemState {
    Queued,
    WaitingForYou,
    ReadyToApprove,
    Printing,
    Done,
    Skipped,
    Failed,
}

impl QueueItemState {
    /// Whether this item has not yet started or reached a terminal state.
    pub fn is_pending(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::WaitingForYou | Self::ReadyToApprove
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::WaitingForYou => "Waiting for you",
            Self::ReadyToApprove => "Ready to approve",
            Self::Printing => "Printing",
            Self::Done => "Done",
            Self::Skipped => "Skipped",
            Self::Failed => "Failed",
        }
    }
}

/// Overall display phase for one printer's queue panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuePhase {
    Empty,
    Queued,
    Printing,
    FinishedCooling,
    ReadyForNextPlate,
    WaitingForApproval,
    PrinterOffline,
    ItemFailed,
}

/// Protocol-neutral printer job state observed from telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedJobState {
    Idle,
    Preparing,
    Printing,
    Paused,
    Complete,
    Stopped,
    Error,
    Unknown,
}

impl From<JobState> for ObservedJobState {
    fn from(value: JobState) -> Self {
        match value {
            JobState::Idle => Self::Idle,
            JobState::Preparing => Self::Preparing,
            JobState::Printing => Self::Printing,
            JobState::Paused => Self::Paused,
            JobState::Complete => Self::Complete,
            JobState::Stopped => Self::Stopped,
            JobState::Error => Self::Error,
            JobState::Unknown => Self::Unknown,
        }
    }
}

impl ObservedJobState {
    /// Parse a telemetry state label produced by `JobState::label` or a protocol adapter.
    pub fn from_label(label: &str) -> Self {
        match label.trim().to_ascii_lowercase().as_str() {
            "idle" | "ready" | "standby" => Self::Idle,
            "getting ready" | "preparing" => Self::Preparing,
            "printing" => Self::Printing,
            "paused" => Self::Paused,
            "finished" | "complete" | "completed" => Self::Complete,
            "stopped" | "cancelled" | "canceled" => Self::Stopped,
            "reporting a fault" | "error" | "failed" => Self::Error,
            _ => Self::Unknown,
        }
    }

    pub fn is_busy(self) -> bool {
        matches!(self, Self::Preparing | Self::Printing | Self::Paused)
    }

    pub fn is_ready(self) -> bool {
        matches!(self, Self::Idle | Self::Complete | Self::Stopped)
    }
}

/// Minimal cool-down alert preference stored with the queue.
///
/// No default temperature threshold is assumed; if `threshold_c` is `None` or
/// `enabled` is `false`, the queue skips the cool-down wait and marks the next
/// plate ready right after the previous print finishes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CooldownPrefs {
    pub enabled: bool,
    pub threshold_c: Option<f32>,
}

impl CooldownPrefs {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(temp) = self.threshold_c {
            if !temp.is_finite() || !(MIN_COOLDOWN_TEMP_C..=MAX_COOLDOWN_TEMP_C).contains(&temp) {
                return Err(format!(
                    "Cool-down threshold must be between {} and {} °C.",
                    MIN_COOLDOWN_TEMP_C as i32, MAX_COOLDOWN_TEMP_C as i32
                ));
            }
        }
        Ok(())
    }

    /// The active cool-down threshold in °C, when enabled and valid.
    pub fn active_threshold(&self) -> Option<f32> {
        self.threshold_c.filter(|t| {
            self.enabled && t.is_finite() && (MIN_COOLDOWN_TEMP_C..=MAX_COOLDOWN_TEMP_C).contains(t)
        })
    }
}

/// Preserved tool-to-slot filament mapping for multi-material printers (e.g. CFS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlateSlotMapping {
    pub tool: u8,
    #[serde(default)]
    pub box_id: Option<i64>,
    #[serde(default)]
    pub slot_id: Option<i64>,
}

/// Per-slot filament the slice said this plate needs (0-based tool).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlateFilamentNeed {
    pub tool: u8,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub grams: Option<f32>,
}

/// One sliced plate lined up in a printer's queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedPlate {
    pub id: String,
    pub file: String,
    pub name: String,
    pub printer: String,
    #[serde(default)]
    pub estimate_secs: Option<u64>,
    /// Sum of per-slot grams from the slice, when known.
    #[serde(default)]
    pub estimate_grams: Option<f32>,
    /// Per CFS / tool slot needs from the slice comments.
    #[serde(default)]
    pub filaments: Vec<PlateFilamentNeed>,
    #[serde(default)]
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub mappings: Vec<PlateSlotMapping>,
    #[serde(default)]
    pub use_spool_holder: bool,
    /// Calibration stays ON by default (`false`) unless explicitly skipped (e.g. TPU).
    #[serde(default)]
    pub skip_self_test: bool,
    #[serde(default)]
    pub waste: WasteReduction,
    pub state: QueueItemState,
    #[serde(default)]
    pub failure_reason: Option<String>,
    #[serde(default)]
    pub added_at_ms: u64,
}

/// Snapshot of a removed item so a single-click Undo restores its exact place and mappings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedPlate {
    pub printer: String,
    pub index: usize,
    pub item: QueuedPlate,
}

/// Bed temperature and job state sampled from existing telemetry (`bedTemp0`, `heater_bed`, etc.).
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetrySample {
    pub reachable: bool,
    pub state: ObservedJobState,
    pub bed_temp_c: Option<f32>,
    pub file: Option<String>,
    pub message: Option<String>,
}

/// One-shot alert emitted when the bed cools to or below the user's threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct CooldownAlert {
    pub printer: String,
    pub item_id: String,
    pub item_name: String,
    pub bed_temp_c: f32,
    pub threshold_c: f32,
}

/// Result of observing one telemetry sample against a printer's queue.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ObserveOutcome {
    pub cooldown_alert: Option<CooldownAlert>,
    pub changed: bool,
}

/// Per-printer queue state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterQueue {
    pub printer: String,
    #[serde(default)]
    pub items: Vec<QueuedPlate>,
    #[serde(default)]
    pub last_job_state: Option<ObservedJobState>,
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub bed_temp_c: Option<f32>,
    #[serde(default)]
    pub awaiting_cooldown: bool,
    #[serde(default)]
    pub bed_cooled: bool,
    #[serde(default)]
    pub cooled_at_temp_c: Option<f32>,
    #[serde(default)]
    pub notified_item_id: Option<String>,
    #[serde(default)]
    pub approving_item_id: Option<String>,
    #[serde(default)]
    pub finished_waiting: bool,
}

impl PrinterQueue {
    pub fn new(printer: impl Into<String>) -> Self {
        Self {
            printer: printer.into(),
            items: Vec::new(),
            last_job_state: None,
            offline: false,
            bed_temp_c: None,
            awaiting_cooldown: false,
            bed_cooled: false,
            cooled_at_temp_c: None,
            notified_item_id: None,
            approving_item_id: None,
            finished_waiting: false,
        }
    }

    /// The next plate eligible for "Review and start": prefers a staged item
    /// (`ReadyToApprove` or `WaitingForYou`), else the first `Queued` item.
    pub fn next_actionable(&self) -> Option<&QueuedPlate> {
        self.items
            .iter()
            .find(|item| {
                matches!(
                    item.state,
                    QueueItemState::ReadyToApprove | QueueItemState::WaitingForYou
                )
            })
            .or_else(|| {
                self.items
                    .iter()
                    .find(|item| item.state == QueueItemState::Queued)
            })
    }

    pub fn phase(&self, prefs: &CooldownPrefs) -> QueuePhase {
        let has_pending = self.items.iter().any(|i| i.state.is_pending());
        let has_printing = self
            .items
            .iter()
            .any(|i| i.state == QueueItemState::Printing);
        let has_failed = self.items.iter().any(|i| i.state == QueueItemState::Failed);

        if !has_pending && !has_printing && !has_failed {
            return QueuePhase::Empty;
        }
        if self.offline && (has_pending || has_printing) {
            return QueuePhase::PrinterOffline;
        }
        if self.approving_item_id.is_some() {
            return QueuePhase::WaitingForApproval;
        }
        if has_printing {
            return QueuePhase::Printing;
        }
        if self.finished_waiting && has_pending {
            if self.awaiting_cooldown && prefs.active_threshold().is_some() {
                return QueuePhase::FinishedCooling;
            }
            return QueuePhase::ReadyForNextPlate;
        }
        if has_failed
            && self
                .items
                .iter()
                .rev()
                .find(|i| {
                    matches!(
                        i.state,
                        QueueItemState::Done | QueueItemState::Failed | QueueItemState::Printing
                    )
                })
                .is_some_and(|i| i.state == QueueItemState::Failed)
        {
            return QueuePhase::ItemFailed;
        }
        if has_pending {
            QueuePhase::Queued
        } else {
            QueuePhase::Empty
        }
    }

    pub fn status_line(&self, prefs: &CooldownPrefs) -> String {
        match self.phase(prefs) {
            QueuePhase::Empty => {
                "Queue is empty. Add sliced plates to line up your next print.".into()
            }
            QueuePhase::PrinterOffline => {
                "Printer offline — queue is on hold until it reconnects.".into()
            }
            QueuePhase::WaitingForApproval => {
                let name = self
                    .approving_item_id
                    .as_deref()
                    .and_then(|id| self.items.iter().find(|i| i.id == id))
                    .map(|i| i.name.as_str())
                    .unwrap_or("next plate");
                format!("Reviewing {name} — confirm the build plate is clear to start.")
            }
            QueuePhase::Printing => {
                let printing = self
                    .items
                    .iter()
                    .find(|i| i.state == QueueItemState::Printing)
                    .map(|i| i.name.as_str())
                    .unwrap_or("current plate");
                match self
                    .items
                    .iter()
                    .find(|i| i.state.is_pending())
                    .map(|i| i.name.as_str())
                {
                    Some(next) => format!("Printing {printing}. Next up: {next}."),
                    None => format!("Printing {printing}."),
                }
            }
            QueuePhase::ItemFailed => {
                let reason = self
                    .items
                    .iter()
                    .rev()
                    .find(|i| i.state == QueueItemState::Failed)
                    .and_then(|i| i.failure_reason.as_deref())
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or("Printer reported a fault.");
                format!("Last plate failed: {reason} Check the bed before starting the next plate.")
            }
            QueuePhase::FinishedCooling => {
                let threshold = prefs.active_threshold().unwrap_or(0.0);
                match self.bed_temp_c {
                    Some(temp) => format!(
                        "Queued, waiting for you — bed at {} °C (waiting for ≤ {} °C)",
                        round_c(temp),
                        round_c(threshold)
                    ),
                    None => "Queued, waiting for you — waiting for bed temperature".into(),
                }
            }
            QueuePhase::ReadyForNextPlate => {
                if self.bed_cooled {
                    if let Some(temp) = self.cooled_at_temp_c.or(self.bed_temp_c) {
                        return format!(
                            "Bed cooled to {} °C, ready for the next plate",
                            round_c(temp)
                        );
                    }
                }
                "Print finished, ready for the next plate".into()
            }
            QueuePhase::Queued => {
                let count = self.items.iter().filter(|i| i.state.is_pending()).count();
                if count == 1 {
                    "1 plate queued — click Review and start when ready.".into()
                } else {
                    format!("{count} plates queued — click Review and start when ready.")
                }
            }
        }
    }

    fn reset_wait_flags(&mut self) {
        self.awaiting_cooldown = false;
        self.bed_cooled = false;
        self.cooled_at_temp_c = None;
        self.notified_item_id = None;
        self.finished_waiting = false;
    }

    fn clear_approval_for(&mut self, item_id: &str) {
        if self.approving_item_id.as_deref() == Some(item_id) {
            self.approving_item_id = None;
        }
    }

    fn stage_next_waiting(&mut self, prefs: &CooldownPrefs) -> bool {
        let Some(pos) = self
            .items
            .iter()
            .position(|item| item.state == QueueItemState::Queued)
        else {
            self.reset_wait_flags();
            return false;
        };
        self.finished_waiting = true;
        self.bed_cooled = false;
        self.cooled_at_temp_c = None;
        self.notified_item_id = None;
        self.awaiting_cooldown = prefs.active_threshold().is_some();
        self.items[pos].state = QueueItemState::WaitingForYou;
        true
    }
}

/// Persisted collection of per-printer queues and cool-down alert preferences.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlateQueueStore {
    pub cooldown: CooldownPrefs,
    pub queues: Vec<PrinterQueue>,
}

impl PlateQueueStore {
    /// Load the queue store from `config_dir`. A missing file yields an empty store;
    /// a corrupt file returns an error so existing data is never silently overwritten.
    pub fn load(config_dir: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(config_dir.join(PLATE_QUEUE_FILE)) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|_| "The saved plate queue can't be read.".to_string()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(format!("The saved plate queue can't be read: {err}")),
        }
    }

    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|err| err.to_string())?;
        crate::work_file::write_private_atomic(&config_dir.join(PLATE_QUEUE_FILE), &bytes)
    }

    pub fn set_cooldown(&mut self, prefs: CooldownPrefs) -> Result<(), String> {
        prefs.validate()?;
        self.cooldown = prefs;
        let threshold = self.cooldown.active_threshold();
        for queue in &mut self.queues {
            if !queue.finished_waiting {
                continue;
            }
            if let Some(target) = threshold {
                let already_cooled = queue
                    .bed_temp_c
                    .is_some_and(|temp| temp.is_finite() && temp <= target);
                if already_cooled {
                    queue.awaiting_cooldown = false;
                } else {
                    queue.awaiting_cooldown = true;
                    queue.bed_cooled = false;
                    queue.cooled_at_temp_c = None;
                    if let Some(staged) = queue
                        .items
                        .iter_mut()
                        .find(|i| i.state == QueueItemState::ReadyToApprove)
                    {
                        staged.state = QueueItemState::WaitingForYou;
                    }
                }
            } else {
                queue.awaiting_cooldown = false;
                queue.bed_cooled = false;
                queue.cooled_at_temp_c = None;
                if let Some(staged) = queue
                    .items
                    .iter_mut()
                    .find(|i| i.state == QueueItemState::ReadyToApprove)
                {
                    staged.state = QueueItemState::WaitingForYou;
                }
            }
        }
        Ok(())
    }

    pub fn get(&self, printer: &str) -> Option<&PrinterQueue> {
        let wanted = printer.trim();
        self.queues
            .iter()
            .find(|q| q.printer.eq_ignore_ascii_case(wanted))
    }

    fn ensure_mut(&mut self, printer: &str) -> &mut PrinterQueue {
        let wanted = printer.trim();
        let index = match self
            .queues
            .iter()
            .position(|q| q.printer.eq_ignore_ascii_case(wanted))
        {
            Some(index) => index,
            None => {
                let index = self.queues.len();
                self.queues.push(PrinterQueue::new(wanted));
                index
            }
        };
        &mut self.queues[index]
    }

    /// Add a sliced plate to a printer's queue. Never starts the print.
    pub fn add_plate(
        &mut self,
        printer: &str,
        mut plate: QueuedPlate,
    ) -> Result<&PrinterQueue, String> {
        let printer = printer.trim();
        if printer.is_empty() {
            return Err("Choose a printer for the plate queue.".into());
        }
        plate.file = plate.file.trim().to_string();
        if plate.file.is_empty() {
            return Err("Choose a sliced file to add to the queue.".into());
        }
        if plate.id.trim().is_empty() {
            return Err("Queued plate is missing an id.".into());
        }
        if plate.name.trim().is_empty() {
            plate.name = plate
                .file
                .rsplit('/')
                .next()
                .unwrap_or(&plate.file)
                .to_string();
        }
        plate.printer = printer.to_string();
        plate.state = QueueItemState::Queued;
        plate.failure_reason = None;

        let queue = self.ensure_mut(printer);
        if queue.items.iter().any(|item| item.id == plate.id) {
            return Err("That plate is already in the queue.".into());
        }
        queue.items.push(plate);
        Ok(queue)
    }

    /// Reorder a pending item inside the pending segment without crossing done or printing items.
    pub fn reorder_item(
        &mut self,
        printer: &str,
        item_id: &str,
        to_index: usize,
    ) -> Result<&PrinterQueue, String> {
        let queue = self.ensure_mut(printer);
        let Some(from_pos) = queue.items.iter().position(|item| item.id == item_id) else {
            return Err("That plate isn't in this queue.".into());
        };
        if !queue.items[from_pos].state.is_pending() {
            return Err("Only queued plates can be reordered.".into());
        }
        let pending_positions: Vec<usize> = queue
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| item.state.is_pending().then_some(idx))
            .collect();
        let Some(from_pending) = pending_positions.iter().position(|&idx| idx == from_pos) else {
            return Err("Only queued plates can be reordered.".into());
        };
        let target_pending = to_index.min(pending_positions.len().saturating_sub(1));
        if from_pending == target_pending {
            return Ok(queue);
        }

        let mut pending_items: Vec<QueuedPlate> = pending_positions
            .iter()
            .map(|&idx| queue.items[idx].clone())
            .collect();
        let moved = pending_items.remove(from_pending);
        pending_items.insert(target_pending, moved);
        for (slot, item) in pending_positions.into_iter().zip(pending_items) {
            queue.items[slot] = item;
        }
        Ok(queue)
    }

    /// Remove a non-printing item from the queue, returning it so Undo can restore it.
    pub fn remove_item(&mut self, printer: &str, item_id: &str) -> Result<RemovedPlate, String> {
        let cooldown = self.cooldown;
        let queue = self.ensure_mut(printer);
        let Some(index) = queue.items.iter().position(|item| item.id == item_id) else {
            return Err("That plate isn't in this queue.".into());
        };
        if queue.items[index].state == QueueItemState::Printing {
            return Err("Can't remove a plate that is currently printing.".into());
        }
        let item = queue.items.remove(index);
        queue.clear_approval_for(&item.id);
        if queue.notified_item_id.as_deref() == Some(item.id.as_str()) {
            queue.notified_item_id = None;
        }
        if queue.finished_waiting
            && !queue.items.iter().any(|i| {
                matches!(
                    i.state,
                    QueueItemState::WaitingForYou | QueueItemState::ReadyToApprove
                )
            })
        {
            if !queue.stage_next_waiting(&cooldown) {
                queue.reset_wait_flags();
            }
        }
        Ok(RemovedPlate {
            printer: queue.printer.clone(),
            index,
            item,
        })
    }

    /// Restore a previously removed plate at its former position for Undo.
    pub fn restore_item(&mut self, removed: RemovedPlate) -> Result<&PrinterQueue, String> {
        let printer = removed.printer.trim();
        if printer.is_empty() {
            return Err("Removed plate is missing its printer name.".into());
        }
        let queue = self.ensure_mut(printer);
        if queue.items.iter().any(|item| item.id == removed.item.id) {
            return Err("That plate is already back in the queue.".into());
        }
        let at = removed.index.min(queue.items.len());
        queue.items.insert(at, removed.item);
        Ok(queue)
    }

    /// Skip a pending plate and, when waiting after a finish, advance staging to the next queued item.
    pub fn skip_item(&mut self, printer: &str, item_id: &str) -> Result<&PrinterQueue, String> {
        let cooldown = self.cooldown;
        let queue = self.ensure_mut(printer);
        let Some(index) = queue.items.iter().position(|item| item.id == item_id) else {
            return Err("That plate isn't in this queue.".into());
        };
        let was_state = queue.items[index].state;
        if !was_state.is_pending() {
            return Err("Only queued plates can be skipped.".into());
        }
        queue.items[index].state = QueueItemState::Skipped;
        queue.clear_approval_for(item_id);
        if matches!(
            was_state,
            QueueItemState::WaitingForYou | QueueItemState::ReadyToApprove
        ) && queue.finished_waiting
        {
            queue.stage_next_waiting(&cooldown);
        }
        Ok(queue)
    }

    /// Mark an item as currently open in the pre-flight approval panel.
    pub fn begin_approval(&mut self, printer: &str, item_id: &str) -> Result<(), String> {
        let queue = self.ensure_mut(printer);
        let Some(item) = queue.items.iter().find(|i| i.id == item_id) else {
            return Err("That plate isn't in this queue.".into());
        };
        if !item.state.is_pending() {
            return Err("Only a queued plate can be reviewed to start.".into());
        }
        queue.approving_item_id = Some(item_id.to_string());
        Ok(())
    }

    pub fn cancel_approval(&mut self, printer: &str, item_id: &str) {
        let queue = self.ensure_mut(printer);
        queue.clear_approval_for(item_id);
    }

    /// The ONLY transition to [`QueueItemState::Printing`]: called after the user
    /// explicitly approves the physical start card in Print Lab.
    pub fn mark_started_after_approval(
        &mut self,
        printer: &str,
        item_id: &str,
    ) -> Result<&PrinterQueue, String> {
        let queue = self.ensure_mut(printer);
        let Some(index) = queue.items.iter().position(|item| item.id == item_id) else {
            return Err("That plate isn't in this queue.".into());
        };
        if !queue.items[index].state.is_pending() {
            return Err("Only a queued plate can be marked printing.".into());
        }
        queue.items[index].state = QueueItemState::Printing;
        queue.items[index].failure_reason = None;
        queue.clear_approval_for(item_id);
        queue.reset_wait_flags();
        queue.last_job_state = Some(ObservedJobState::Printing);
        Ok(queue)
    }

    /// Fold one telemetry sample into the printer's queue. Never starts a print.
    pub fn observe_telemetry(&mut self, printer: &str, sample: &TelemetrySample) -> ObserveOutcome {
        let cooldown = self.cooldown;
        let queue = self.ensure_mut(printer);
        let before = queue.clone();
        let mut cooldown_alert = None;

        if !sample.reachable {
            queue.offline = true;
            return ObserveOutcome {
                cooldown_alert: None,
                changed: *queue != before,
            };
        }

        queue.offline = false;
        if let Some(temp) = sample.bed_temp_c.filter(|t| t.is_finite()) {
            queue.bed_temp_c = Some(temp);
        }

        if sample.state.is_busy() {
            queue.reset_wait_flags();
            queue.last_job_state = Some(sample.state);
            return ObserveOutcome {
                cooldown_alert: None,
                changed: *queue != before,
            };
        }

        if sample.state == ObservedJobState::Error {
            let reason = sample
                .message
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Printer reported a fault.")
                .to_string();
            for item in &mut queue.items {
                if item.state == QueueItemState::Printing {
                    item.state = QueueItemState::Failed;
                    item.failure_reason = Some(reason.clone());
                }
            }
            queue.approving_item_id = None;
            queue.reset_wait_flags();
            queue.last_job_state = Some(sample.state);
            return ObserveOutcome {
                cooldown_alert: None,
                changed: *queue != before,
            };
        }

        if sample.state.is_ready() {
            let was_busy = queue.last_job_state.is_some_and(ObservedJobState::is_busy);
            let mut finished_now = false;

            if let Some(printing) = queue
                .items
                .iter_mut()
                .find(|item| item.state == QueueItemState::Printing)
            {
                if sample.state == ObservedJobState::Stopped {
                    let reason = sample
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Print was stopped.")
                        .to_string();
                    printing.state = QueueItemState::Failed;
                    printing.failure_reason = Some(reason);
                    queue.reset_wait_flags();
                } else {
                    printing.state = QueueItemState::Done;
                    printing.failure_reason = None;
                    finished_now = true;
                }
            } else if was_busy
                && matches!(
                    sample.state,
                    ObservedJobState::Complete | ObservedJobState::Idle
                )
            {
                finished_now = true;
            }

            if finished_now {
                queue.stage_next_waiting(&cooldown);
            }

            if queue.finished_waiting {
                let staged_pos = queue.items.iter().position(|item| {
                    matches!(
                        item.state,
                        QueueItemState::WaitingForYou | QueueItemState::ReadyToApprove
                    )
                });
                match staged_pos {
                    None => {
                        queue.reset_wait_flags();
                    }
                    Some(pos) => {
                        if let Some(threshold) = cooldown.active_threshold() {
                            if let Some(temp) = queue.bed_temp_c.filter(|t| *t <= threshold) {
                                queue.awaiting_cooldown = false;
                                queue.bed_cooled = true;
                                queue.cooled_at_temp_c = queue.cooled_at_temp_c.or(Some(temp));
                                queue.items[pos].state = QueueItemState::ReadyToApprove;
                                let item_id = queue.items[pos].id.clone();
                                if queue.notified_item_id.as_deref() != Some(item_id.as_str()) {
                                    queue.notified_item_id = Some(item_id.clone());
                                    cooldown_alert = Some(CooldownAlert {
                                        printer: queue.printer.clone(),
                                        item_id,
                                        item_name: queue.items[pos].name.clone(),
                                        bed_temp_c: temp,
                                        threshold_c: threshold,
                                    });
                                }
                            } else if !queue.bed_cooled {
                                queue.awaiting_cooldown = true;
                                queue.items[pos].state = QueueItemState::WaitingForYou;
                            }
                        } else {
                            queue.awaiting_cooldown = false;
                            queue.bed_cooled = false;
                            queue.cooled_at_temp_c = None;
                            queue.items[pos].state = QueueItemState::WaitingForYou;
                        }
                    }
                }
            }

            queue.last_job_state = Some(sample.state);
        }

        ObserveOutcome {
            cooldown_alert,
            changed: *queue != before,
        }
    }
}

fn round_c(value: f32) -> i32 {
    value.round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plate(id: &str, file: &str) -> QueuedPlate {
        QueuedPlate {
            id: id.into(),
            file: file.into(),
            name: file.into(),
            printer: "Workshop".into(),
            estimate_secs: Some(3600),
            estimate_grams: None,
            filaments: Vec::new(),
            thumbnail: None,
            mappings: vec![
                PlateSlotMapping {
                    tool: 0,
                    box_id: Some(1),
                    slot_id: Some(0),
                },
                PlateSlotMapping {
                    tool: 1,
                    box_id: Some(1),
                    slot_id: Some(2),
                },
            ],
            use_spool_holder: false,
            skip_self_test: false,
            waste: WasteReduction::default(),
            state: QueueItemState::Queued,
            failure_reason: None,
            added_at_ms: 1_700_000_000_000,
        }
    }

    fn sample(
        reachable: bool,
        state: ObservedJobState,
        bed_temp_c: Option<f32>,
        message: Option<&str>,
    ) -> TelemetrySample {
        TelemetrySample {
            reachable,
            state,
            bed_temp_c,
            file: Some("plate.gcode.3mf".into()),
            message: message.map(str::to_string),
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nyx-plate-queue-{tag}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn persistence_round_trip_and_corrupt_file_protection() {
        let dir = temp_dir("persist");
        let empty = PlateQueueStore::load(&dir).unwrap();
        assert!(empty.queues.is_empty());
        assert!(!empty.cooldown.enabled);
        assert_eq!(empty.cooldown.threshold_c, None);

        let mut store = PlateQueueStore::default();
        store
            .set_cooldown(CooldownPrefs {
                enabled: true,
                threshold_c: Some(30.0),
            })
            .unwrap();
        store
            .add_plate("Workshop", plate("p1", "a.gcode.3mf"))
            .unwrap();
        store.save(&dir).unwrap();

        let loaded = PlateQueueStore::load(&dir).unwrap();
        assert_eq!(loaded, store);
        assert!(!loaded.queues[0].items[0].skip_self_test);
        assert_eq!(loaded.queues[0].items[0].mappings.len(), 2);

        std::fs::write(dir.join(PLATE_QUEUE_FILE), b"{not-json").unwrap();
        assert!(PlateQueueStore::load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_reorder_remove_restore_and_validation() {
        let mut store = PlateQueueStore::default();
        store
            .add_plate("Workshop", plate("p1", "one.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p2", "two.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p3", "three.gcode.3mf"))
            .unwrap();

        store.reorder_item("Workshop", "p3", 0).unwrap();
        let ids: Vec<&str> = store
            .get("workshop")
            .unwrap()
            .items
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids, vec!["p3", "p1", "p2"]);

        let removed = store.remove_item("Workshop", "p1").unwrap();
        assert_eq!(removed.index, 1);
        assert_eq!(removed.item.mappings.len(), 2);
        assert_eq!(store.get("Workshop").unwrap().items.len(), 2);

        store.restore_item(removed).unwrap();
        let ids_restored: Vec<&str> = store
            .get("Workshop")
            .unwrap()
            .items
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids_restored, vec!["p3", "p1", "p2"]);

        // Printing item cannot be removed or reordered.
        store.mark_started_after_approval("Workshop", "p3").unwrap();
        assert!(store.remove_item("Workshop", "p3").is_err());
        assert!(store.reorder_item("Workshop", "p3", 2).is_err());

        // Reordering a pending item never crosses the printing item.
        store.reorder_item("Workshop", "p2", 0).unwrap();
        let ids_after: Vec<&str> = store
            .get("Workshop")
            .unwrap()
            .items
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids_after, vec!["p3", "p2", "p1"]);

        // Bad threshold rejected.
        assert!(store
            .set_cooldown(CooldownPrefs {
                enabled: true,
                threshold_c: Some(5.0),
            })
            .is_err());
        assert!(store
            .set_cooldown(CooldownPrefs {
                enabled: true,
                threshold_c: Some(150.0),
            })
            .is_err());
    }

    #[test]
    fn finish_waits_for_cooldown_threshold_and_alerts_only_once() {
        let mut store = PlateQueueStore::default();
        store
            .set_cooldown(CooldownPrefs {
                enabled: true,
                threshold_c: Some(30.0),
            })
            .unwrap();
        store
            .add_plate("Workshop", plate("p1", "first.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p2", "second.gcode.3mf"))
            .unwrap();
        store.mark_started_after_approval("Workshop", "p1").unwrap();

        // Finish while bed is still hot (58 °C > 30 °C): stages p2, no alert yet.
        let out_hot = store.observe_telemetry(
            "Workshop",
            &sample(true, ObservedJobState::Complete, Some(58.0), None),
        );
        assert!(out_hot.cooldown_alert.is_none());
        let q = store.get("Workshop").unwrap();
        assert_eq!(q.items[0].state, QueueItemState::Done);
        assert_eq!(q.items[1].state, QueueItemState::WaitingForYou);
        assert_eq!(q.phase(&store.cooldown), QueuePhase::FinishedCooling);
        assert!(q
            .status_line(&store.cooldown)
            .starts_with("Queued, waiting for you"));

        // Still cooling at 40 °C: no alert yet.
        let out_mid = store.observe_telemetry(
            "Workshop",
            &sample(true, ObservedJobState::Idle, Some(40.0), None),
        );
        assert!(out_mid.cooldown_alert.is_none());

        // Hits 30 °C threshold: alerts exactly once and flips to ReadyToApprove.
        let out_cool = store.observe_telemetry(
            "Workshop",
            &sample(true, ObservedJobState::Idle, Some(30.0), None),
        );
        let alert = out_cool
            .cooldown_alert
            .expect("expected one cooldown alert");
        assert_eq!(alert.item_id, "p2");
        assert_eq!(alert.bed_temp_c, 30.0);
        assert_eq!(alert.threshold_c, 30.0);

        let q = store.get("Workshop").unwrap();
        assert_eq!(q.items[1].state, QueueItemState::ReadyToApprove);
        assert_eq!(q.phase(&store.cooldown), QueuePhase::ReadyForNextPlate);
        assert_eq!(
            q.status_line(&store.cooldown),
            "Bed cooled to 30 °C, ready for the next plate"
        );

        // Further polls below threshold emit zero additional alerts and never auto-start.
        let out_28 = store.observe_telemetry(
            "Workshop",
            &sample(true, ObservedJobState::Idle, Some(28.0), None),
        );
        let out_25 = store.observe_telemetry(
            "Workshop",
            &sample(true, ObservedJobState::Idle, Some(25.0), None),
        );
        assert!(out_28.cooldown_alert.is_none());
        assert!(out_25.cooldown_alert.is_none());
        assert_eq!(
            store.get("Workshop").unwrap().items[1].state,
            QueueItemState::ReadyToApprove
        );
    }

    #[test]
    fn finish_without_threshold_skips_cooldown_alert() {
        let mut store = PlateQueueStore::default();
        store
            .add_plate("Workshop", plate("p1", "a.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p2", "b.gcode.3mf"))
            .unwrap();
        store.mark_started_after_approval("Workshop", "p1").unwrap();

        let out = store.observe_telemetry(
            "Workshop",
            &sample(true, ObservedJobState::Complete, Some(60.0), None),
        );
        assert!(out.cooldown_alert.is_none());
        let q = store.get("Workshop").unwrap();
        assert_eq!(q.items[1].state, QueueItemState::WaitingForYou);
        assert_eq!(q.phase(&store.cooldown), QueuePhase::ReadyForNextPlate);
        assert_eq!(
            q.status_line(&store.cooldown),
            "Print finished, ready for the next plate"
        );
    }

    #[test]
    fn offline_holds_queue_and_fault_marks_item_failed() {
        let mut store = PlateQueueStore::default();
        store
            .set_cooldown(CooldownPrefs {
                enabled: true,
                threshold_c: Some(32.0),
            })
            .unwrap();
        store
            .add_plate("Workshop", plate("p1", "a.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p2", "b.gcode.3mf"))
            .unwrap();
        store.mark_started_after_approval("Workshop", "p1").unwrap();

        let off = store.observe_telemetry(
            "Workshop",
            &sample(false, ObservedJobState::Unknown, None, None),
        );
        assert!(off.cooldown_alert.is_none());
        let q = store.get("Workshop").unwrap();
        assert_eq!(q.phase(&store.cooldown), QueuePhase::PrinterOffline);
        assert_eq!(q.items[0].state, QueueItemState::Printing);
        assert_eq!(q.items[1].state, QueueItemState::Queued);

        let fault = store.observe_telemetry(
            "Workshop",
            &sample(
                true,
                ObservedJobState::Error,
                Some(55.0),
                Some("Filament runout"),
            ),
        );
        assert!(fault.cooldown_alert.is_none());
        let q = store.get("Workshop").unwrap();
        assert!(!q.offline);
        assert_eq!(q.items[0].state, QueueItemState::Failed);
        assert_eq!(
            q.items[0].failure_reason.as_deref(),
            Some("Filament runout")
        );
        assert_eq!(q.items[1].state, QueueItemState::Queued);
        assert_eq!(q.phase(&store.cooldown), QueuePhase::ItemFailed);
        assert!(q.status_line(&store.cooldown).contains("Filament runout"));
    }

    #[test]
    fn never_auto_starts_across_full_sequence() {
        let mut store = PlateQueueStore::default();
        store
            .set_cooldown(CooldownPrefs {
                enabled: true,
                threshold_c: Some(35.0),
            })
            .unwrap();
        store
            .add_plate("Workshop", plate("p1", "first.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p2", "second.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p3", "third.gcode.3mf"))
            .unwrap();

        // Simulate a manually started job finishing, cooling down, going offline/online,
        // skipping, and reordering: no item may EVER enter Printing without approval.
        let steps = [
            sample(true, ObservedJobState::Printing, Some(60.0), None),
            sample(true, ObservedJobState::Complete, Some(59.0), None),
            sample(true, ObservedJobState::Idle, Some(34.0), None),
            sample(false, ObservedJobState::Unknown, None, None),
            sample(true, ObservedJobState::Idle, Some(26.0), None),
            sample(true, ObservedJobState::Idle, Some(24.0), None),
        ];
        for s in &steps {
            store.observe_telemetry("Workshop", s);
            assert!(store
                .get("Workshop")
                .unwrap()
                .items
                .iter()
                .all(|item| item.state != QueueItemState::Printing));
        }

        store.skip_item("Workshop", "p1").unwrap();
        store.reorder_item("Workshop", "p3", 0).unwrap();
        let items = &store.get("Workshop").unwrap().items;
        assert!(items
            .iter()
            .all(|item| item.state != QueueItemState::Printing));
        assert_eq!(items[0].id, "p1");
        assert_eq!(items[0].state, QueueItemState::Skipped);
        assert_eq!(items[1].id, "p3");
        assert_eq!(items[1].state, QueueItemState::Queued);
        assert_eq!(items[2].id, "p2");
        assert_eq!(items[2].state, QueueItemState::WaitingForYou);
    }

    #[test]
    fn skip_advances_waiting_stage_and_resets_alert() {
        let mut store = PlateQueueStore::default();
        store
            .set_cooldown(CooldownPrefs {
                enabled: true,
                threshold_c: Some(30.0),
            })
            .unwrap();
        store
            .add_plate("Workshop", plate("p1", "a.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p2", "b.gcode.3mf"))
            .unwrap();
        store
            .add_plate("Workshop", plate("p3", "c.gcode.3mf"))
            .unwrap();
        store.mark_started_after_approval("Workshop", "p1").unwrap();
        store.observe_telemetry(
            "Workshop",
            &sample(true, ObservedJobState::Complete, Some(28.0), None),
        );
        assert_eq!(
            store.get("Workshop").unwrap().items[1].state,
            QueueItemState::ReadyToApprove
        );

        store.skip_item("Workshop", "p2").unwrap();
        assert_eq!(
            store.get("Workshop").unwrap().items[1].state,
            QueueItemState::Skipped
        );
        assert_eq!(
            store.get("Workshop").unwrap().items[2].state,
            QueueItemState::WaitingForYou
        );
        let out = store.observe_telemetry(
            "Workshop",
            &sample(true, ObservedJobState::Idle, Some(27.0), None),
        );
        assert_eq!(
            out.cooldown_alert.as_ref().map(|a| a.item_id.as_str()),
            Some("p3")
        );
    }
}
