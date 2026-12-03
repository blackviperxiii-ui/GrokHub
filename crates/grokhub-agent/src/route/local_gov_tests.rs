use super::*;
use crate::route::local_sidecar::{busy, ensure_global, in_flight, tick_governor};

#[test]
fn levels_map_to_launch_states_and_unload_never_launches() {
    assert_eq!(gov_state(Level::Unload), None);
    assert_eq!(gov_state(Level::Throttle), Some(GovState::Throttle));
    assert_eq!(gov_state(Level::Normal), Some(GovState::Normal));
    assert_eq!(gov_state(Level::RampUp), Some(GovState::RampUp));
}

#[test]
fn a_change_between_running_levels_restarts_and_unload_pauses() {
    let _lock = test_lock();
    reset_for_test();
    apply(Level::Throttle, "a game is running");
    assert_eq!(autoconfig::state(), GovState::Throttle);
    assert!(restart_due());
    assert!(!paused());
    assert_eq!(reason(), "a game is running");
    clear_restart();

    apply(Level::Unload, "the battery is low");
    assert!(paused());
    assert!(!restart_due());
    // The launch state stays at the last running level.
    assert_eq!(autoconfig::state(), GovState::Throttle);
    let dir = std::env::temp_dir();
    assert_eq!(
        ensure_global(&dir),
        Err("the on-device model is paused because the battery is low".into())
    );

    apply(Level::Normal, "normal use");
    assert!(!paused());
    assert!(
        !restart_due(),
        "out of Unload starts fresh, nothing to restart"
    );
    assert_eq!(autoconfig::state(), GovState::Normal);

    // The same level again only refreshes the reason.
    apply(Level::Normal, "idle on AC power");
    assert!(!restart_due());
    assert_eq!(reason(), "idle on AC power");
    reset_for_test();
}

#[test]
fn restarts_wait_for_requests_in_flight() {
    let _lock = test_lock();
    reset_for_test();
    apply(Level::RampUp, "idle on AC power");
    assert!(restart_due());
    let guard = busy();
    assert_eq!(in_flight(), 1);
    tick_governor();
    assert!(restart_due(), "a request is in flight, so nothing restarts");
    drop(guard);
    assert_eq!(in_flight(), 0);
    tick_governor();
    assert!(!restart_due());
    reset_for_test();
}

#[test]
fn three_failed_starts_open_the_crash_breaker() {
    let _lock = test_lock();
    reset_for_test();
    assert_eq!(may_start(0), Ok(()));
    start_failed(0);
    start_failed(1_000);
    assert_eq!(may_start(2_000), Ok(()));
    start_failed(2_000);
    assert_eq!(
        may_start(3_000),
        Err("the local model server kept stopping, so Nyx Agent paused it for 30 minutes".into())
    );
    assert_eq!(may_start(2_000 + 1_800_000), Ok(()));
    reset_for_test();
}

#[cfg(unix)]
#[test]
fn the_breaker_stops_starting_a_server_that_keeps_dying_without_leaking_a_request() {
    use std::os::unix::fs::PermissionsExt;
    let _lock = test_lock();
    reset_for_test();
    let dir = crate::harness::test_dir("gov-breaker");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join("llama-server");
    std::fs::write(&bin, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut gguf = b"GGUF".to_vec();
    gguf.extend(3u32.to_le_bytes());
    gguf.extend(0u64.to_le_bytes());
    gguf.extend(1u64.to_le_bytes());
    let key = "general.architecture";
    gguf.extend((key.len() as u64).to_le_bytes());
    gguf.extend(key.as_bytes());
    gguf.extend(8u32.to_le_bytes());
    let val = "llama";
    gguf.extend((val.len() as u64).to_le_bytes());
    gguf.extend(val.as_bytes());
    std::fs::write(dir.join("models").join("m.gguf"), gguf).unwrap();
    for _ in 0..3 {
        assert_eq!(
            crate::route::local_sidecar::acquire(&dir).err(),
            Some("local model server stopped before it was ready: it exited with code 1 (it didn't start on the CPU either)".into())
        );
    }
    assert_eq!(
        crate::route::local_sidecar::acquire(&dir).err(),
        Some("the local model server kept stopping, so Nyx Agent paused it for 30 minutes".into())
    );
    assert_eq!(in_flight(), 0, "a failed start holds no request guard");
    assert_eq!(crate::route::local_sidecar::global_pid(), None);
    reset_for_test();
}

#[test]
fn the_governor_log_keeps_seven_days_of_level_changes() {
    let dir = crate::harness::test_dir("gov-log");
    let day = 24 * 60 * 60 * 1_000;
    append_log(
        &dir,
        1_000,
        Level::Normal,
        Level::Throttle,
        "a game is running",
    )
    .unwrap();
    append_log(&dir, 3 * day, Level::Throttle, Level::Normal, "normal use").unwrap();
    append_log(
        &dir,
        8 * day + 500,
        Level::Normal,
        Level::Unload,
        "the battery is low",
    )
    .unwrap();
    let text = std::fs::read_to_string(dir.join(LOG_FILE)).unwrap();
    assert_eq!(
        text,
        format!(
            "{}\n{}\n",
            r#"{"at":259200000,"from":"throttle","reason":"normal use","to":"normal"}"#,
            r#"{"at":691200500,"from":"normal","reason":"the battery is low","to":"unload"}"#
        )
    );
    // Deleting it is fine: the next change starts a new file.
    let _lock = test_lock();
    std::fs::remove_file(dir.join(LOG_FILE)).unwrap();
    reset_for_test();
    set_log_dir(dir.clone());
    apply(Level::RampUp, "idle on AC power");
    let line = std::fs::read_to_string(dir.join(LOG_FILE)).unwrap();
    assert!(
        line.ends_with("\"from\":\"normal\",\"reason\":\"idle on AC power\",\"to\":\"ramp_up\"}\n"),
        "{line}"
    );
    reset_for_test();
}

#[test]
fn same_level_battery_to_gaming_transition_marks_restart_due() {
    let _lock = test_lock();
    reset_for_test();
    apply(Level::Throttle, "the battery is low");
    clear_restart();
    assert!(!restart_due());
    apply(Level::Throttle, "a game is running");
    assert_eq!(reason(), "a game is running");
    assert!(
        restart_due(),
        "switching between battery Throttle and gaming Throttle must mark restart_due"
    );
    clear_restart();
    apply(Level::Throttle, "a game is running");
    assert!(!restart_due());
    reset_for_test();
}
