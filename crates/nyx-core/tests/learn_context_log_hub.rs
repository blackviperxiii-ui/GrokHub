//! Hub-wired situational context log: pause, set_context feed, and Forget.
//! Own binary because the hub and event log are one per process.
//!
//! After the learning-foundation migration, hub writes to the unified local
//! event log (`learning.sqlite` → `context_changes`) when it starts; the
//! legacy `context_changes.sqlite` is only the fallback when events cannot
//! open.

use std::fs;

use nyx_core::learn::context_log::ContextField;
use nyx_core::learn::events::{self, EventStore};
use nyx_core::learn::hub;
use nyx_core::learn::now::{SituationalContext, Tri};

fn context_change_count(dir: &std::path::Path) -> usize {
    EventStore::open(dir)
        .expect("open learning.sqlite")
        .count_table("context_changes")
        .expect("count context_changes")
}

#[test]
fn set_context_feeds_log_pause_skips_writes_forget_clears() {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-learn-ctx-log-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    hub::start(&dir);
    hub::flush();
    assert!(
        events::started(),
        "hub start must open the unified event log"
    );

    let baseline = context_change_count(&dir);
    assert_eq!(
        baseline,
        ContextField::ALL.len(),
        "hub start writes one baseline"
    );

    // Identical + clock-only: no new rows.
    let mut ctx = hub::context();
    ctx.at_ms = ctx.at_ms.saturating_add(1_000);
    ctx.local_hour = ctx.local_hour.wrapping_add(1) % 24;
    hub::set_context(ctx);
    hub::flush();
    assert_eq!(context_change_count(&dir), baseline);

    // One field change → one row.
    ctx.gaming = Tri::Yes;
    ctx.at_ms = ctx.at_ms.saturating_add(1);
    hub::set_context(ctx);
    hub::flush();
    assert_eq!(context_change_count(&dir), baseline + 1);

    // Learning pause: in-memory context still updates, disk does not.
    hub::set_paused(true).unwrap();
    assert!(hub::paused());
    ctx.quiet_hours = true;
    ctx.at_ms = ctx.at_ms.saturating_add(1);
    hub::set_context(ctx);
    assert!(hub::context().quiet_hours);
    hub::flush();
    assert_eq!(
        context_change_count(&dir),
        baseline + 1,
        "pause must not persist context changes"
    );

    hub::set_paused(false).unwrap();
    // Resume with a further change → one row (diff from paused last).
    ctx.turn_busy = true;
    ctx.at_ms = ctx.at_ms.saturating_add(1);
    hub::set_context(ctx);
    hub::flush();
    let after_resume = context_change_count(&dir);
    assert!(
        after_resume > baseline + 1,
        "resume should persist the next change"
    );

    // Forget clears the unified context_changes table.
    hub::forget_all().unwrap();
    hub::flush();
    assert_eq!(context_change_count(&dir), 0);

    // A later publish baselines again.
    hub::set_context(SituationalContext {
        at_ms: 99_000,
        offset_known: true,
        ..SituationalContext::default()
    });
    hub::flush();
    assert_eq!(context_change_count(&dir), ContextField::ALL.len());

    let _ = fs::remove_dir_all(&dir);
}
