use super::*;
use std::sync::atomic::AtomicU8;
use std::sync::Barrier;
use std::thread;

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "shell-situational-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

static GAMING: AtomicU8 = AtomicU8::new(0);
static HALTED: AtomicBool = AtomicBool::new(false);
static QUIET: AtomicBool = AtomicBool::new(false);
static CONTENDED: AtomicBool = AtomicBool::new(false);
static FULLSCREEN: AtomicBool = AtomicBool::new(false);
static BATTERY: AtomicBool = AtomicBool::new(false);
static GPU: AtomicU8 = AtomicU8::new(255);
/// Timed Halt deadline for test disk injectors (`0` = none / until send).
static HALT_EXPIRES_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn test_sources() -> Sources {
    Sources {
        gaming: || match GAMING.load(Ordering::Relaxed) {
            1 => Tri::Yes,
            2 => Tri::No,
            _ => Tri::Unknown,
        },
        reading: || {
            Some(CachedReading {
                fullscreen: FULLSCREEN.load(Ordering::Relaxed),
                gpu_pct: match GPU.load(Ordering::Relaxed) {
                    255 => None,
                    p => Some(p),
                },
                on_battery: BATTERY.load(Ordering::Relaxed),
                game: false,
            })
        },
        contended: || CONTENDED.load(Ordering::Relaxed),
        local_model: || LocalModel::NotLoaded,
        net: || Net::Online,
        offset_min: || -360, // UTC−6
        offset_known: || true,
    }
}

fn test_disk() -> TestDiskSources {
    test_disk_sources(
        || QUIET.load(Ordering::Relaxed),
        || HALTED.load(Ordering::Relaxed),
        || false,
        || {
            let at = HALT_EXPIRES_AT.load(Ordering::Relaxed);
            if at == 0 {
                None
            } else {
                Some(at)
            }
        },
    )
}

fn reset_flags() {
    GAMING.store(0, Ordering::Relaxed);
    HALTED.store(false, Ordering::Relaxed);
    QUIET.store(false, Ordering::Relaxed);
    CONTENDED.store(false, Ordering::Relaxed);
    FULLSCREEN.store(false, Ordering::Relaxed);
    BATTERY.store(false, Ordering::Relaxed);
    GPU.store(255, Ordering::Relaxed);
    HALT_EXPIRES_AT.store(0, Ordering::Relaxed);
}

fn boot(name: &str) -> PathBuf {
    reset_flags();
    let dir = temp_dir(name);
    start_with(dir.clone(), test_sources(), test_disk());
    dir
}

#[test]
fn live_context_reflects_each_signal() {
    let dir = boot("live");

    QUIET.store(true, Ordering::Relaxed);
    refresh_and_publish();
    assert!(hub::context().quiet_hours);
    assert!(hub::context().situation().quiet);

    QUIET.store(false, Ordering::Relaxed);
    GAMING.store(1, Ordering::Relaxed);
    refresh_and_publish();
    assert!(matches!(hub::context().gaming, Tri::Yes));
    assert!(hub::context().situation().busy);

    GAMING.store(0, Ordering::Relaxed); // Unknown
    FULLSCREEN.store(true, Ordering::Relaxed);
    publish();
    assert!(matches!(hub::context().gaming, Tri::Unknown));
    assert!(hub::context().situation().busy, "Unknown + fullscreen");

    FULLSCREEN.store(false, Ordering::Relaxed);
    CONTENDED.store(true, Ordering::Relaxed);
    publish();
    assert!(hub::context().situation().busy, "Unknown + contended");

    CONTENDED.store(false, Ordering::Relaxed);
    publish();
    assert!(!hub::context().situation().busy);

    BATTERY.store(true, Ordering::Relaxed);
    GPU.store(90, Ordering::Relaxed);
    publish();
    assert!(hub::context().on_battery);
    assert!(matches!(hub::context().gpu_busy, GpuBusy::High));

    note_halt();
    assert!(hub::context().halted);
    assert!(hub::context().situation().halted);

    HALTED.store(false, Ordering::Relaxed);
    note_halt_cleared();
    assert!(!hub::context().halted);

    note_turn_begin();
    assert!(hub::context().turn_busy);
    note_turn_begin();
    note_turn_end();
    assert!(hub::context().turn_busy, "overlapping turns");
    note_turn_end();
    assert!(!hub::context().turn_busy);

    note_no_printers();
    assert!(matches!(hub::context().print, PrintPhase::None));

    note_prints(&[PrintPhase::Done, PrintPhase::Printing, PrintPhase::Error]);
    assert!(matches!(hub::context().print, PrintPhase::Printing));

    let (_, hour) = nyx_core::rhythm::local_slot(nyx_core::now_ms(), -360);
    assert_eq!(hub::context().local_hour, hour as u8);
    assert!(hub::context().offset_known);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn halt_between_refresh_and_decision_still_blocks() {
    let dir = boot("halt-latch");
    publish();
    assert!(!hub::context().situation().halted);
    note_halt();
    assert!(hub::context().situation().halted);
    // Stamp not readable yet: live cache flipped false must not drop the latch
    // before it has been confirmed.
    HALTED.store(false, Ordering::Relaxed);
    refresh_and_publish();
    assert!(
        hub::context().situation().halted,
        "sticky Halt until confirmed or cleared"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn halt_expiry_resumes_automatic_learning() {
    let dir = boot("halt-expiry");
    note_halt();
    assert!(hub::context().situation().halted);

    // Confirm live Halt (stamp on disk / injector says yes).
    HALTED.store(true, Ordering::Relaxed);
    refresh_and_publish();
    assert!(hub::context().situation().halted);
    assert!(hub::context().halted);

    // Default 15-minute hold expired: live Halt is false.
    HALTED.store(false, Ordering::Relaxed);
    refresh_and_publish();
    assert!(
        !hub::context().situation().halted,
        "automatic learning must resume when Halt expires"
    );
    assert!(!hub::context().halted);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn halt_expires_without_contention_sample_when_local_models_off() {
    // Contention's watch skips ON_SAMPLE while local models / sidecar assets
    // are missing. Expiry must still clear from the in-memory deadline on a
    // plain publish (no disk refresh).
    let dir = boot("halt-no-sample");
    note_halt();
    HALTED.store(true, Ordering::Relaxed);
    // Confirm with a future deadline (as a normal 15-minute hold would).
    let future = nyx_core::now_ms().saturating_add(15 * 60 * 1_000);
    HALT_EXPIRES_AT.store(future, Ordering::Relaxed);
    refresh_and_publish();
    assert!(hub::context().halted);
    let refreshes = disk_refresh_count();

    // Local models off: no further contention refresh. Deadline passes in memory.
    force_halt_expires_at(1);
    publish();
    assert!(
        !hub::context().situation().halted,
        "timed Halt must end without a contention sample"
    );
    assert!(!hub::context().halted);
    assert_eq!(
        disk_refresh_count(),
        refreshes,
        "expiry must not require a disk refresh"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn concurrent_publish_does_not_clobber_fresh_halt() {
    let dir = boot("halt-race");
    note_halt();
    HALTED.store(true, Ordering::Relaxed);
    refresh_and_publish();
    assert!(hub::context().halted);

    let barrier = std::sync::Arc::new(Barrier::new(5));
    let mut handles = Vec::new();
    for i in 0..4 {
        let barrier = std::sync::Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            for _ in 0..80 {
                match i % 4 {
                    0 => note_turn_begin(),
                    1 => note_turn_end(),
                    2 => note_print(PrintPhase::Printing),
                    _ => publish(),
                }
            }
        }));
    }
    barrier.wait();
    for _ in 0..80 {
        // A stale low-seq write must not clear Halt.
        let stale = {
            let mut ctx = hub::context();
            ctx.halted = false;
            ctx.turn_busy = false;
            ctx
        };
        hub::set_context_at(stale, 1);
        assert!(
            hub::context().halted,
            "stale seq must not clobber a fresh Halt"
        );
    }
    for h in handles {
        h.join().expect("worker");
    }
    assert!(hub::context().halted);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn hot_path_publish_skips_disk_refresh() {
    let dir = boot("hot-path");
    let before = disk_refresh_count();
    assert!(before >= 1, "start refreshes disk once");

    note_turn_begin();
    note_turn_end();
    note_print(PrintPhase::Paused);
    note_prints(&[PrintPhase::Printing, PrintPhase::Done]);
    note_shell_busy(true);
    note_shell_busy(false);
    publish();

    assert_eq!(
        disk_refresh_count(),
        before,
        "chat turn and printer hooks must not refresh disk-backed caches"
    );

    refresh_and_publish();
    assert_eq!(
        disk_refresh_count(),
        before + 1,
        "explicit refresh still updates disk cache"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn turn_exit_on_error_and_cancel_clears_busy() {
    let dir = boot("turn-exit");
    note_turn_begin();
    note_turn_errors(4, true);
    assert!(hub::context().turn_busy);
    assert!(matches!(hub::context().error_streak, CountBucket::Many));
    assert!(hub::context().stalled);
    // Cancel / error path still ends the turn.
    note_turn_end();
    assert!(!hub::context().turn_busy);
    assert!(matches!(hub::context().error_streak, CountBucket::Zero));
    assert!(!hub::context().stalled);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn aggregate_print_prefers_active() {
    assert_eq!(aggregate_print(&[]), PrintPhase::None);
    assert_eq!(
        aggregate_print(&[PrintPhase::Done, PrintPhase::Error]),
        PrintPhase::Error
    );
    assert_eq!(
        aggregate_print(&[PrintPhase::Done, PrintPhase::Paused, PrintPhase::Error]),
        PrintPhase::Paused
    );
}

#[test]
fn print_phase_mapping() {
    assert_eq!(
        print_phase_from_job(JobState::Printing),
        PrintPhase::Printing
    );
    assert_eq!(print_phase_from_job(JobState::Complete), PrintPhase::Done);
    assert_eq!(print_phase_from_job(JobState::Idle), PrintPhase::None);
}
