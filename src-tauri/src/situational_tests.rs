use super::*;
use std::sync::atomic::AtomicU8;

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
        quiet: |_, _| QUIET.load(Ordering::Relaxed),
        halted: |_, _| HALTED.load(Ordering::Relaxed),
        local_model: || LocalModel::NotLoaded,
        net: || Net::Online,
        cloud_limited: |_, _| false,
        offset_min: || -360, // UTC−6
        offset_known: || true,
    }
}

fn reset_flags() {
    GAMING.store(0, Ordering::Relaxed);
    HALTED.store(false, Ordering::Relaxed);
    QUIET.store(false, Ordering::Relaxed);
    CONTENDED.store(false, Ordering::Relaxed);
    FULLSCREEN.store(false, Ordering::Relaxed);
    BATTERY.store(false, Ordering::Relaxed);
    GPU.store(255, Ordering::Relaxed);
}

#[test]
fn live_context_reflects_each_signal() {
    reset_flags();
    let dir = temp_dir("live");
    start_with(dir.clone(), test_sources());

    QUIET.store(true, Ordering::Relaxed);
    publish();
    assert!(hub::context().quiet_hours);
    assert!(hub::context().situation().quiet);

    QUIET.store(false, Ordering::Relaxed);
    GAMING.store(1, Ordering::Relaxed);
    publish();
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
    reset_flags();
    let dir = temp_dir("halt-latch");
    start_with(dir.clone(), test_sources());
    publish();
    assert!(!hub::context().situation().halted);
    note_halt();
    assert!(hub::context().situation().halted);
    HALTED.store(false, Ordering::Relaxed);
    assert!(hub::context().situation().halted);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn turn_exit_on_error_and_cancel_clears_busy() {
    reset_flags();
    let dir = temp_dir("turn-exit");
    start_with(dir.clone(), test_sources());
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
