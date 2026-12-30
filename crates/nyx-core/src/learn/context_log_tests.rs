use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::*;
use crate::learn::now::{GpuBusy, PrintPhase, SituationalContext, Tri};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nyx-context-log-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn base(at_ms: u64) -> SituationalContext {
    SituationalContext {
        at_ms,
        local_hour: 10,
        weekday: 3,
        offset_known: true,
        ..SituationalContext::default()
    }
}

#[test]
fn clock_only_changes_are_not_diffed() {
    let a = base(1_000);
    let mut b = a;
    b.at_ms = 2_000;
    b.local_hour = 11;
    b.weekday = 4;
    assert!(diff(&a, &b).is_empty());
}

#[test]
fn each_changed_field_produces_one_diff_row() {
    let a = base(1_000);
    let mut b = a;
    b.quiet_hours = true;
    b.gaming = Tri::Yes;
    b.gpu_busy = GpuBusy::High;
    let d = diff(&a, &b);
    assert_eq!(d.len(), 3);
    assert!(d
        .iter()
        .any(|(f, _, n)| *f == ContextField::QuietHours && *n == 1));
    assert!(d
        .iter()
        .any(|(f, _, n)| *f == ContextField::Gaming && *n == Tri::Yes as u8));
    assert!(d
        .iter()
        .any(|(f, _, n)| *f == ContextField::GpuBusy && *n == GpuBusy::High as u8));
}

#[test]
fn offset_known_is_a_logged_field() {
    let a = SituationalContext {
        offset_known: false,
        ..base(1)
    };
    let b = SituationalContext {
        offset_known: true,
        ..base(1)
    };
    assert_eq!(diff(&a, &b), vec![(ContextField::OffsetKnown, 0, 1)]);
}

#[test]
fn async_log_baseline_then_one_row_per_changed_field() {
    let tmp = TempDir::new("async-diff");
    let path = db_path(tmp.path());
    let log = AsyncContextLog::open(&path).unwrap();

    let mut ctx = base(5_000);
    log.observe(ctx);
    assert!(log.flush());

    // Identical poll + clock-only move: nothing new.
    ctx.at_ms = 5_100;
    ctx.local_hour = 11;
    log.observe(ctx);
    assert!(log.flush());
    let store = ContextLogStore::open(&path).unwrap();
    assert_eq!(store.count().unwrap(), ContextField::ALL.len());

    // Three field changes → three rows.
    ctx.quiet_hours = true;
    ctx.gaming = Tri::Yes;
    ctx.turn_busy = true;
    ctx.at_ms = 6_000;
    log.observe(ctx);
    assert!(log.flush());
    drop(store);
    let store = ContextLogStore::open(&path).unwrap();
    assert_eq!(
        store.count().unwrap(),
        ContextField::ALL.len() + 3,
        "baseline + one row per changed field"
    );
    let changes: Vec<_> = store
        .rows()
        .unwrap()
        .into_iter()
        .filter(|r| !r.is_baseline)
        .collect();
    assert_eq!(changes.len(), 3);
}

#[test]
fn reconstruct_across_reopen_keeps_latest_enums() {
    let tmp = TempDir::new("reopen");
    let path = db_path(tmp.path());
    {
        let log = AsyncContextLog::open(&path).unwrap();
        let mut ctx = base(5_000);
        log.observe(ctx);
        ctx.halted = true;
        ctx.at_ms = 6_000;
        log.observe(ctx);
        assert!(log.flush());
    }
    let store = ContextLogStore::open(&path).unwrap();
    let rebuilt = store.reconstruct().unwrap().unwrap();
    assert!(rebuilt.halted);
    assert!(rebuilt.offset_known);
}

#[test]
fn retention_keeps_latest_baseline_for_reconstruction() {
    let mut store = ContextLogStore::open_in_memory().unwrap();

    let old = base(1_000);
    let old_hash = old.context_hash();
    for field in ContextField::ALL {
        store
            .insert(1_000, field, None, field_value(&old, field), old_hash, true)
            .unwrap();
    }
    let mut mid = base(50_000);
    mid.halted = true;
    let mid_hash = mid.context_hash();
    for field in ContextField::ALL {
        store
            .insert(
                50_000,
                field,
                None,
                field_value(&mid, field),
                mid_hash,
                true,
            )
            .unwrap();
    }
    store
        .insert(
            51_000,
            ContextField::TurnBusy,
            Some(0),
            1,
            mid_hash,
            false,
        )
        .unwrap();

    store.prune(60_000, 20_000, MAX_ROWS).unwrap();
    let rebuilt = store.reconstruct().unwrap().unwrap();
    assert!(rebuilt.halted);
    assert!(rebuilt.turn_busy);

    // Row-cap: protect latest baseline.
    let mut store = ContextLogStore::open_in_memory().unwrap();
    let h = base(1_000).context_hash();
    for i in 0..40 {
        store
            .insert(
                1_000 + i,
                ContextField::QuietHours,
                Some(0),
                1,
                h,
                false,
            )
            .unwrap();
    }
    let mut late = base(100_000);
    late.on_battery = true;
    let lh = late.context_hash();
    for field in ContextField::ALL {
        store
            .insert(100_000, field, None, field_value(&late, field), lh, true)
            .unwrap();
    }
    store
        .insert(
            100_100,
            ContextField::CloudLimited,
            Some(0),
            1,
            lh,
            false,
        )
        .unwrap();
    store.prune(200_000, RETENTION_MS, 20).unwrap();
    let rebuilt = store.reconstruct().unwrap().unwrap();
    assert!(rebuilt.on_battery);
    assert!(rebuilt.cloud_limited);
    assert!(store.count().unwrap() <= 20);
}

#[test]
fn forget_discards_queued_pre_reset_writes_and_clears_table() {
    let tmp = TempDir::new("forget");
    let path = db_path(tmp.path());
    let log = AsyncContextLog::open(&path).unwrap();
    let mut ctx = base(1_000);
    log.observe(ctx);
    assert!(log.flush());
    assert!(ContextLogStore::open(&path).unwrap().count().unwrap() > 0);

    // Queue a change, then Forget before it must not survive.
    ctx.quiet_hours = true;
    ctx.at_ms = 2_000;
    log.observe(ctx);
    assert!(log.forget());
    assert!(log.flush());
    assert_eq!(ContextLogStore::open(&path).unwrap().count().unwrap(), 0);

    // Fresh baseline after Forget.
    ctx.quiet_hours = false;
    ctx.at_ms = 3_000;
    log.observe(ctx);
    assert!(log.flush());
    let store = ContextLogStore::open(&path).unwrap();
    assert_eq!(store.count().unwrap(), ContextField::ALL.len());
    assert!(store.rows().unwrap().iter().all(|r| r.is_baseline));
}

#[test]
fn locked_db_increments_drop_counter_without_blocking_caller() {
    let tmp = TempDir::new("busy");
    let path = db_path(tmp.path());
    let log = AsyncContextLog::open(&path).unwrap();
    let lock = ContextLogStore::raw_path_busy_lock(&path).unwrap();

    let started = std::time::Instant::now();
    let before = log.dropped();
    log.observe(base(1_000));
    assert!(log.flush());
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
    assert!(
        log.dropped() > before,
        "locked write must count as a drop (before={before}, after={})",
        log.dropped()
    );
    drop(lock);
}

#[test]
fn marker_strings_never_appear_in_db_or_wal() {
    let tmp = TempDir::new("pii");
    let path = db_path(tmp.path());
    let log = AsyncContextLog::open(&path).unwrap();

    let prompt = "SECRET_PROMPT_MARKER_xyzzy";
    let file_path = "/home/user/SECRET_PATH_MARKER/notes.txt";
    let game = "SECRET_GAME_TITLE_Marker";
    let printer = "SECRET_PRINTER_NAME_Marker";
    let ctx = context_from_source_hints(Some(game), Some(printer), Some(prompt), Some(file_path));
    assert_eq!(ctx.gaming, Tri::Yes);
    assert_eq!(ctx.print, PrintPhase::Printing);

    log.observe(SituationalContext {
        at_ms: 9_000,
        ..ctx
    });
    assert!(log.flush());
    drop(log);

    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let wal_path = PathBuf::from(wal);
    for file in [&path, &wal_path] {
        if !file.exists() {
            continue;
        }
        let bytes = std::fs::read(file).unwrap();
        for marker in [prompt, file_path, game, printer] {
            assert!(
                !contains_bytes(&bytes, marker.as_bytes()),
                "{marker} leaked into {}",
                file.display()
            );
        }
    }
}

fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}
