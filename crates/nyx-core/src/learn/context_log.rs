//! Local SQLite log of [`SituationalContext`] field changes.
//!
//! One baseline per app start, then only changed enum/bool fields. Clock-only
//! moves (`at_ms`, `local_hour`, `weekday`) are never logged — compute time
//! when needed. Writes are async and bounded off Chat, routing, and printing;
//! a full queue or failed DB bumps a drop counter and never blocks the caller.
//! Learning pause and Forget discard persistence without failing the user path.
//!
//! [`ContextChange`] is the permanent row shape the unified event-log card can
//! adopt or migrate once — do not add a second on-disk log for the same facts.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::now::{
    CountBucket, GpuBusy, LocalModel, Net, PrintPhase, SituationalContext, Tri,
};
use crate::sqlite_wal;

/// SQLite file under `{config}/learn/`.
pub const DB_FILE: &str = "context_changes.sqlite";
/// Same retention age as [`crate::route_telemetry::RETENTION_DAYS`].
pub const RETENTION_DAYS: u64 = crate::route_telemetry::RETENTION_DAYS;
/// Same retention window as routing telemetry.
pub const RETENTION_MS: u64 = crate::route_telemetry::RETENTION_MS;
/// Same row cap as routing telemetry.
pub const MAX_ROWS: usize = crate::route_telemetry::MAX_ROWS;
/// Bounded queue for the writer thread.
pub const ASYNC_QUEUE_CAPACITY: usize = 256;
/// Prune after this many committed inserts on the writer.
pub const PRUNE_EVERY_WRITES: u64 = 100;
/// Schema version (`PRAGMA user_version`).
pub const SCHEMA_VERSION: i32 = 1;
/// How long a write waits on a locked DB before counting as a drop.
const WRITE_BUSY_MS: u32 = 50;

const SCHEMA: &str = "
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
PRAGMA user_version = 1;
";

/// Fields the log persists. Clock fields are intentionally absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ContextField {
    OffsetKnown = 0,
    QuietHours = 1,
    Gaming = 2,
    Fullscreen = 3,
    GpuBusy = 4,
    OnBattery = 5,
    Contended = 6,
    Print = 7,
    LocalModel = 8,
    Net = 9,
    CloudLimited = 10,
    TurnBusy = 11,
    Halted = 12,
    RecentDismissals = 13,
    ErrorStreak = 14,
    Stalled = 15,
}

impl ContextField {
    /// Every logged field, in stable id order.
    pub const ALL: [Self; 16] = [
        Self::OffsetKnown,
        Self::QuietHours,
        Self::Gaming,
        Self::Fullscreen,
        Self::GpuBusy,
        Self::OnBattery,
        Self::Contended,
        Self::Print,
        Self::LocalModel,
        Self::Net,
        Self::CloudLimited,
        Self::TurnBusy,
        Self::Halted,
        Self::RecentDismissals,
        Self::ErrorStreak,
        Self::Stalled,
    ];

    pub fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|f| *f as u8 == v)
    }
}

/// One change row — the shape a unified event log can migrate without a
/// second permanent store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextChange {
    pub id: i64,
    pub at_ms: u64,
    pub field: ContextField,
    /// `None` on a baseline row.
    pub prev: Option<u8>,
    pub new: u8,
    pub context_hash: u64,
    pub is_baseline: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingRow {
    at_ms: u64,
    field: ContextField,
    prev: Option<u8>,
    new: u8,
    context_hash: u64,
    is_baseline: bool,
    reset_generation: u64,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("Context log: {e}")
}

/// Path of the context-change database under `config_dir`.
pub fn db_path(config_dir: &Path) -> PathBuf {
    super::store::dir(config_dir).join(DB_FILE)
}

/// Encode one logged field as a compact u8. Never encodes text.
pub fn field_value(ctx: &SituationalContext, field: ContextField) -> u8 {
    match field {
        ContextField::OffsetKnown => u8::from(ctx.offset_known),
        ContextField::QuietHours => u8::from(ctx.quiet_hours),
        ContextField::Gaming => ctx.gaming as u8,
        ContextField::Fullscreen => u8::from(ctx.fullscreen),
        ContextField::GpuBusy => ctx.gpu_busy as u8,
        ContextField::OnBattery => u8::from(ctx.on_battery),
        ContextField::Contended => u8::from(ctx.contended),
        ContextField::Print => ctx.print as u8,
        ContextField::LocalModel => ctx.local_model as u8,
        ContextField::Net => ctx.net as u8,
        ContextField::CloudLimited => u8::from(ctx.cloud_limited),
        ContextField::TurnBusy => u8::from(ctx.turn_busy),
        ContextField::Halted => u8::from(ctx.halted),
        ContextField::RecentDismissals => ctx.recent_dismissals as u8,
        ContextField::ErrorStreak => ctx.error_streak as u8,
        ContextField::Stalled => u8::from(ctx.stalled),
    }
}

/// Apply a stored value onto a context skeleton (reconstruction / migration).
pub fn apply_field(ctx: &mut SituationalContext, field: ContextField, value: u8) {
    match field {
        ContextField::OffsetKnown => ctx.offset_known = value != 0,
        ContextField::QuietHours => ctx.quiet_hours = value != 0,
        ContextField::Gaming => {
            ctx.gaming = match value {
                v if v == Tri::Yes as u8 => Tri::Yes,
                v if v == Tri::No as u8 => Tri::No,
                _ => Tri::Unknown,
            };
        }
        ContextField::Fullscreen => ctx.fullscreen = value != 0,
        ContextField::GpuBusy => {
            ctx.gpu_busy = match value {
                v if v == GpuBusy::Low as u8 => GpuBusy::Low,
                v if v == GpuBusy::Mid as u8 => GpuBusy::Mid,
                v if v == GpuBusy::High as u8 => GpuBusy::High,
                _ => GpuBusy::Unknown,
            };
        }
        ContextField::OnBattery => ctx.on_battery = value != 0,
        ContextField::Contended => ctx.contended = value != 0,
        ContextField::Print => {
            ctx.print = match value {
                v if v == PrintPhase::Preparing as u8 => PrintPhase::Preparing,
                v if v == PrintPhase::Printing as u8 => PrintPhase::Printing,
                v if v == PrintPhase::Paused as u8 => PrintPhase::Paused,
                v if v == PrintPhase::Done as u8 => PrintPhase::Done,
                v if v == PrintPhase::Error as u8 => PrintPhase::Error,
                v if v == PrintPhase::Unknown as u8 => PrintPhase::Unknown,
                _ => PrintPhase::None,
            };
        }
        ContextField::LocalModel => {
            ctx.local_model = match value {
                v if v == LocalModel::Idle as u8 => LocalModel::Idle,
                v if v == LocalModel::Busy as u8 => LocalModel::Busy,
                v if v == LocalModel::Starting as u8 => LocalModel::Starting,
                _ => LocalModel::NotLoaded,
            };
        }
        ContextField::Net => {
            ctx.net = match value {
                v if v == Net::Offline as u8 => Net::Offline,
                v if v == Net::Degraded as u8 => Net::Degraded,
                _ => Net::Online,
            };
        }
        ContextField::CloudLimited => ctx.cloud_limited = value != 0,
        ContextField::TurnBusy => ctx.turn_busy = value != 0,
        ContextField::Halted => ctx.halted = value != 0,
        ContextField::RecentDismissals => {
            ctx.recent_dismissals = match value {
                v if v == CountBucket::One as u8 => CountBucket::One,
                v if v == CountBucket::Few as u8 => CountBucket::Few,
                v if v == CountBucket::Many as u8 => CountBucket::Many,
                _ => CountBucket::Zero,
            };
        }
        ContextField::ErrorStreak => {
            ctx.error_streak = match value {
                v if v == CountBucket::One as u8 => CountBucket::One,
                v if v == CountBucket::Few as u8 => CountBucket::Few,
                v if v == CountBucket::Many as u8 => CountBucket::Many,
                _ => CountBucket::Zero,
            };
        }
        ContextField::Stalled => ctx.stalled = value != 0,
    }
}

/// Diff `next` against `prev` for logged fields only. Empty when only the
/// clock moved (or nothing changed).
pub fn diff(
    prev: &SituationalContext,
    next: &SituationalContext,
) -> Vec<(ContextField, u8, u8)> {
    ContextField::ALL
        .into_iter()
        .filter_map(|field| {
            let a = field_value(prev, field);
            let b = field_value(next, field);
            (a != b).then_some((field, a, b))
        })
        .collect()
}

fn baseline_rows(ctx: &SituationalContext, reset_generation: u64) -> Vec<PendingRow> {
    let at_ms = if ctx.at_ms == 0 {
        crate::now_ms()
    } else {
        ctx.at_ms
    };
    let hash = ctx.context_hash();
    ContextField::ALL
        .into_iter()
        .map(|field| PendingRow {
            at_ms,
            field,
            prev: None,
            new: field_value(ctx, field),
            context_hash: hash,
            is_baseline: true,
            reset_generation,
        })
        .collect()
}

fn change_rows(
    prev: &SituationalContext,
    next: &SituationalContext,
    reset_generation: u64,
) -> Vec<PendingRow> {
    let at_ms = if next.at_ms == 0 {
        crate::now_ms()
    } else {
        next.at_ms
    };
    let hash = next.context_hash();
    diff(prev, next)
        .into_iter()
        .map(|(field, old, new)| PendingRow {
            at_ms,
            field,
            prev: Some(old),
            new,
            context_hash: hash,
            is_baseline: false,
            reset_generation,
        })
        .collect()
}

/// Synchronous store. Prefer [`AsyncContextLog`] on live writes.
pub struct ContextLogStore {
    conn: Connection,
}

impl ContextLogStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(err)?;
        }
        let conn = sqlite_wal::open_wal(path).map_err(err)?;
        conn.busy_timeout(Duration::from_millis(u64::from(WRITE_BUSY_MS)))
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
            self.conn.execute_batch(SCHEMA).map_err(err)?;
            return Ok(());
        }
        if version == SCHEMA_VERSION {
            return Ok(());
        }
        Err(err(format!(
            "unsupported schema version {version} (want {SCHEMA_VERSION})"
        )))
    }

    pub fn schema_version(&self) -> Result<i32, String> {
        self.conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(err)
    }

    fn insert_batch(&mut self, rows: &[PendingRow]) -> Result<usize, String> {
        if rows.is_empty() {
            return Ok(0);
        }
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
        tx.commit().map_err(err)?;
        Ok(rows.len())
    }

    /// Insert one row synchronously (tests / migration helpers).
    pub fn insert(
        &mut self,
        at_ms: u64,
        field: ContextField,
        prev: Option<u8>,
        new: u8,
        context_hash: u64,
        is_baseline: bool,
    ) -> Result<(), String> {
        self.insert_batch(&[PendingRow {
            at_ms,
            field,
            prev,
            new,
            context_hash,
            is_baseline,
            reset_generation: 0,
        }])?;
        Ok(())
    }

    pub fn count(&self) -> Result<usize, String> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM context_changes", [], |r| r.get(0))
            .map_err(err)?;
        Ok(usize::try_from(n.max(0)).unwrap_or(0))
    }

    /// All rows oldest-first — the migration surface for a unified event log.
    pub fn rows(&self) -> Result<Vec<ContextChange>, String> {
        self.rows_after(0)
    }

    /// Rows with `id > after_id`, oldest first.
    pub fn rows_after(&self, after_id: i64) -> Result<Vec<ContextChange>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, at_ms, field, prev, new, context_hash, is_baseline
                 FROM context_changes
                 WHERE id > ?1
                 ORDER BY id ASC",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([after_id], decode_row)
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(rows)
    }

    pub fn clear(&self) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM context_changes", [])
            .map_err(err)?;
        Ok(())
    }

    /// Rebuild enum fields from the latest complete baseline plus later
    /// changes. Clock fields stay at defaults — recompute them from `at_ms`.
    pub fn reconstruct(&self) -> Result<Option<SituationalContext>, String> {
        let Some(start_id) = self.latest_baseline_start_id()? else {
            return Ok(None);
        };
        let mut ctx = SituationalContext::default();
        let mut last_at = 0u64;
        for row in self.rows_after(start_id - 1)? {
            apply_field(&mut ctx, row.field, row.new);
            last_at = row.at_ms;
        }
        ctx.at_ms = last_at;
        Ok(Some(ctx))
    }

    /// Min id of the newest complete baseline group, if any.
    pub fn latest_baseline_start_id(&self) -> Result<Option<i64>, String> {
        let latest_at: Option<i64> = self
            .conn
            .query_row(
                "SELECT MAX(at_ms) FROM context_changes WHERE is_baseline = 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?
            .flatten();
        let Some(at) = latest_at else {
            return Ok(None);
        };
        let n: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(DISTINCT field) FROM context_changes
                 WHERE is_baseline = 1 AND at_ms = ?1",
                [at],
                |r| r.get(0),
            )
            .map_err(err)?;
        if n < ContextField::ALL.len() as i64 {
            return Ok(None);
        }
        let min_id: i64 = self
            .conn
            .query_row(
                "SELECT MIN(id) FROM context_changes
                 WHERE is_baseline = 1 AND at_ms = ?1",
                [at],
                |r| r.get(0),
            )
            .map_err(err)?;
        Ok(Some(min_id))
    }

    /// Age + row-cap prune, keeping the latest complete baseline needed to
    /// reconstruct current context inside the bound.
    pub fn prune(
        &self,
        now_ms: u64,
        retention_ms: u64,
        max_rows: usize,
    ) -> Result<(), String> {
        let protect_from = self.latest_baseline_start_id()?.unwrap_or(i64::MAX);
        let cutoff = i64::try_from(now_ms.saturating_sub(retention_ms)).unwrap_or(i64::MAX);
        self.conn
            .execute(
                "DELETE FROM context_changes
                 WHERE at_ms < ?1 AND id < ?2",
                params![cutoff, protect_from],
            )
            .map_err(err)?;

        let mut count = self.count()?;
        if count <= max_rows {
            return Ok(());
        }

        let overflow = (count - max_rows) as i64;
        self.conn
            .execute(
                "DELETE FROM context_changes
                 WHERE id IN (
                     SELECT id FROM context_changes
                     WHERE id < ?1
                     ORDER BY at_ms ASC, id ASC
                     LIMIT ?2
                 )",
                params![protect_from, overflow],
            )
            .map_err(err)?;

        count = self.count()?;
        if count <= max_rows {
            return Ok(());
        }

        let still = (count - max_rows) as i64;
        self.conn
            .execute(
                "DELETE FROM context_changes
                 WHERE id IN (
                     SELECT id FROM context_changes
                     WHERE id >= ?1 AND is_baseline = 0
                     ORDER BY at_ms ASC, id ASC
                     LIMIT ?2
                 )",
                params![protect_from, still],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn prune_default(&self, now_ms: u64) -> Result<(), String> {
        self.prune(now_ms, RETENTION_MS, MAX_ROWS)
    }

    /// Hold an exclusive lock for busy/drop tests.
    pub fn raw_path_busy_lock(path: &Path) -> Result<Connection, String> {
        let conn = sqlite_wal::open_wal(path).map_err(err)?;
        conn.execute_batch("BEGIN EXCLUSIVE;").map_err(err)?;
        Ok(conn)
    }
}

fn decode_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ContextChange> {
    let field_u8: u8 = r.get::<_, i64>(2)? as u8;
    let field = ContextField::from_u8(field_u8).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Integer,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unknown context field",
            )),
        )
    })?;
    let prev: Option<i64> = r.get(3)?;
    let new: i64 = r.get(4)?;
    let hash: i64 = r.get(5)?;
    let baseline: i64 = r.get(6)?;
    Ok(ContextChange {
        id: r.get(0)?,
        at_ms: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
        field,
        prev: prev.map(|v| v as u8),
        new: new as u8,
        context_hash: hash as u64,
        is_baseline: baseline != 0,
    })
}

enum WriteCmd {
    Rows(Vec<PendingRow>),
    Clear {
        generation: u64,
        ack: mpsc::Sender<()>,
    },
    Flush(mpsc::Sender<()>),
    Shutdown,
}

/// Non-blocking writer with baseline/diff tracking. The hub holds one; tests
/// and the future unified event log can open their own.
pub struct AsyncContextLog {
    tx: SyncSender<WriteCmd>,
    dropped: Arc<AtomicU64>,
    reset_generation: AtomicU64,
    last: Mutex<Option<SituationalContext>>,
    baselined: AtomicU64,
    worker: Option<JoinHandle<()>>,
}

impl AsyncContextLog {
    pub fn open(path: &Path) -> Result<Self, String> {
        // Ensure schema exists before the worker races a lock test.
        let _ = ContextLogStore::open(path)?;
        let (tx, rx) = mpsc::sync_channel::<WriteCmd>(ASYNC_QUEUE_CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        let dropped_worker = Arc::clone(&dropped);
        let path = path.to_path_buf();
        let worker = std::thread::Builder::new()
            .name("learn-context-log".into())
            .spawn(move || writer_loop(path, rx, dropped_worker))
            .map_err(err)?;
        Ok(Self {
            tx,
            dropped,
            reset_generation: AtomicU64::new(0),
            last: Mutex::new(None),
            baselined: AtomicU64::new(0),
            worker: Some(worker),
        })
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Observe a published context. Writes nothing when only the clock moved.
    /// Never blocks; full queue increments [`Self::dropped`].
    pub fn observe(&self, ctx: SituationalContext) {
        let reset = self.reset_generation.load(Ordering::Acquire);
        let mut last_guard = match self.last.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let need_baseline =
            self.baselined.load(Ordering::Acquire) == 0 || last_guard.is_none();
        let rows = if need_baseline {
            self.baselined.store(1, Ordering::Release);
            baseline_rows(&ctx, reset)
        } else if let Some(prev) = *last_guard {
            change_rows(&prev, &ctx, reset)
        } else {
            self.baselined.store(1, Ordering::Release);
            baseline_rows(&ctx, reset)
        };
        *last_guard = Some(ctx);
        drop(last_guard);
        if rows.is_empty() {
            return;
        }
        let n = rows.len() as u64;
        if self.tx.try_send(WriteCmd::Rows(rows)).is_err() {
            self.dropped.fetch_add(n, Ordering::Relaxed);
        }
    }

    pub fn flush(&self) -> bool {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(WriteCmd::Flush(ack_tx)).is_err() {
            return false;
        }
        !matches!(
            ack_rx.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected)
        )
    }

    /// Bump reset generation, drop queued pre-reset rows, clear the table.
    pub fn forget(&self) -> bool {
        let reset = self.reset_generation.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut last) = self.last.lock() {
            *last = None;
        }
        self.baselined.store(0, Ordering::Release);
        let (ack_tx, ack_rx) = mpsc::channel();
        if self
            .tx
            .send(WriteCmd::Clear {
                generation: reset,
                ack: ack_tx,
            })
            .is_err()
        {
            return false;
        }
        ack_rx.recv_timeout(Duration::from_secs(5)).is_ok()
    }
}

impl Drop for AsyncContextLog {
    fn drop(&mut self) {
        let _ = self.tx.send(WriteCmd::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn writer_loop(path: PathBuf, rx: mpsc::Receiver<WriteCmd>, dropped: Arc<AtomicU64>) {
    let Ok(mut store) = ContextLogStore::open(&path) else {
        while let Ok(cmd) = rx.recv() {
            match cmd {
                WriteCmd::Rows(rows) => {
                    dropped.fetch_add(rows.len() as u64, Ordering::Relaxed);
                }
                WriteCmd::Clear { ack, .. } | WriteCmd::Flush(ack) => {
                    let _ = ack.send(());
                }
                WriteCmd::Shutdown => break,
            }
        }
        return;
    };
    let mut since_prune = 0u64;
    let mut active_reset = 0u64;
    while let Ok(cmd) = rx.recv() {
        let mut batch: Vec<PendingRow> = Vec::new();
        let mut flush_acks: Vec<mpsc::Sender<()>> = Vec::new();
        let mut clear_ack: Option<(u64, mpsc::Sender<()>)> = None;
        let mut shutdown = false;

        match cmd {
            WriteCmd::Rows(rows) => batch.extend(rows),
            WriteCmd::Clear { generation, ack } => clear_ack = Some((generation, ack)),
            WriteCmd::Flush(ack) => flush_acks.push(ack),
            WriteCmd::Shutdown => shutdown = true,
        }
        while let Ok(next) = rx.try_recv() {
            match next {
                WriteCmd::Rows(rows) => batch.extend(rows),
                WriteCmd::Clear { generation, ack } => clear_ack = Some((generation, ack)),
                WriteCmd::Flush(ack) => flush_acks.push(ack),
                WriteCmd::Shutdown => {
                    shutdown = true;
                    break;
                }
            }
        }

        if let Some((generation, ack)) = clear_ack.take() {
            active_reset = generation;
            let _ = store.clear();
            let _ = ack.send(());
        }

        if !batch.is_empty() {
            let keep: Vec<PendingRow> = batch
                .into_iter()
                .filter(|r| r.reset_generation >= active_reset)
                .collect();
            if !keep.is_empty() {
                match store.insert_batch(&keep) {
                    Ok(n) => {
                        since_prune = since_prune.saturating_add(n as u64);
                        if since_prune >= PRUNE_EVERY_WRITES {
                            since_prune = 0;
                            let _ = store.prune_default(crate::now_ms());
                        }
                    }
                    Err(_) => {
                        dropped.fetch_add(keep.len() as u64, Ordering::Relaxed);
                    }
                }
            }
        }

        for ack in flush_acks {
            let _ = ack.send(());
        }
        if shutdown {
            break;
        }
    }
}

struct HubState {
    /// `None` only when the DB could not be opened at start; observe is then
    /// a no-op so Chat / routing / printing never fail.
    log: Option<AsyncContextLog>,
    config_dir: PathBuf,
}

static HUB: OnceLock<HubState> = OnceLock::new();

/// Open the process log under `config_dir`. A second call is a no-op.
pub fn start(config_dir: &Path) {
    let config_dir_buf = config_dir.to_path_buf();
    let path = db_path(config_dir);
    let _ = HUB.get_or_init(|| {
        let log = AsyncContextLog::open(&path).ok().or_else(|| {
            let fallback = std::env::temp_dir().join(format!(
                "nyx-context-log-fallback-{}",
                std::process::id()
            ));
            let _ = std::fs::create_dir_all(&fallback);
            AsyncContextLog::open(&fallback.join(DB_FILE)).ok()
        });
        HubState {
            log,
            config_dir: config_dir_buf,
        }
    });
}

pub fn started() -> bool {
    HUB.get().is_some()
}

pub fn dropped() -> u64 {
    HUB.get()
        .and_then(|h| h.log.as_ref())
        .map_or(0, AsyncContextLog::dropped)
}

/// Feed a published context. No-op before [`start`] or while learning is
/// paused. Never blocks.
pub fn observe(ctx: SituationalContext) {
    let Some(hub) = HUB.get() else {
        return;
    };
    let Some(log) = hub.log.as_ref() else {
        return;
    };
    if super::hub::recording_generation().is_none() {
        // Pause: remember last in-memory picture without persisting.
        log.pause_remember(ctx);
        return;
    }
    log.observe(ctx);
}

impl AsyncContextLog {
    /// Update the in-memory last snapshot without writing (learning paused).
    fn pause_remember(&self, ctx: SituationalContext) {
        if let Ok(mut last) = self.last.lock() {
            *last = Some(ctx);
        }
    }
}

pub fn flush() -> bool {
    HUB.get()
        .and_then(|h| h.log.as_ref())
        .is_some_and(AsyncContextLog::flush)
}

/// Forget: discard queued pre-reset writes and clear the table. Also removes
/// the file when the process log was never started.
pub fn forget_all(config_dir: &Path) -> Result<(), String> {
    if let Some(hub) = HUB.get() {
        if let Some(log) = hub.log.as_ref() {
            let _ = log.forget();
        }
        return Ok(());
    }
    remove_db_files(config_dir)
}

fn remove_db_files(config_dir: &Path) -> Result<(), String> {
    let path = db_path(config_dir);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    }
    for suffix in ["-wal", "-shm"] {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(side));
    }
    Ok(())
}

/// Map source-side strings into enum context without ever storing them.
pub fn context_from_source_hints(
    game_title: Option<&str>,
    printer_name: Option<&str>,
    prompt: Option<&str>,
    path: Option<&str>,
) -> SituationalContext {
    let _ = (prompt, path);
    SituationalContext {
        gaming: if game_title.is_some_and(|s| !s.is_empty()) {
            Tri::Yes
        } else {
            Tri::No
        },
        print: if printer_name.is_some_and(|s| !s.is_empty()) {
            PrintPhase::Printing
        } else {
            PrintPhase::None
        },
        ..SituationalContext::default()
    }
}

/// Read-only open for migration / tests.
pub fn open_store(config_dir: &Path) -> Result<ContextLogStore, String> {
    ContextLogStore::open(&db_path(config_dir))
}

pub fn config_dir() -> Option<PathBuf> {
    HUB.get().map(|h| h.config_dir.clone())
}

#[cfg(test)]
#[path = "context_log_tests.rs"]
mod tests;
