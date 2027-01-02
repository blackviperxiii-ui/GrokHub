use super::*;
use nyx_core::local_profile::PowerInfo;

#[test]
fn the_shells_readers_fill_game_power_heat_and_memory() {
    let slow = SlowRead {
        power: Some(PowerInfo {
            battery: true,
            on_ac: false,
            percent: Some(55),
            power_saver: false,
        }),
        thermal: Thermal::Serious,
        free_ram_mb: Some(6_000),
        idle_secs: Some(42),
    };
    let s = signals(Some(true), &slow, Some(32_000), false);
    assert_eq!(s.game, Some(true));
    assert_eq!(s.thermal, Thermal::Serious);
    assert_eq!(s.power.map(|p| p.percent), Some(Some(55)));
    assert_eq!(
        s.memory,
        Some(Memory {
            avail_mb: 6_000,
            total_mb: 32_000,
        })
    );
    assert_eq!(s.fullscreen, None);
    assert_eq!(s.idle_secs, Some(42));
    let unread = signals(None, &SlowRead::default(), None, true);
    assert_eq!(unread.memory, None);
    assert!(unread.needed);
}

#[test]
fn local_ai_on_keeps_the_model_warm_but_a_game_still_unloads_it() {
    struct WarmDummy;
    impl crate::route::local::LocalRuntime for WarmDummy {
        fn classify(&self, _: &str, labels: &[&str]) -> Result<serde_json::Value, String> {
            Ok(serde_json::json!({"label": labels[0], "score": 0.9}))
        }
        fn summarize(&self, _: &str, _: u32) -> Result<serde_json::Value, String> {
            Ok(serde_json::json!({"summary": "ok"}))
        }
        fn difficulty(&self, _: &str) -> Result<serde_json::Value, String> {
            Ok(serde_json::json!({"d": 0.2}))
        }
    }
    let _on = local::ForceOn::with(Some(std::sync::Arc::new(WarmDummy)));
    assert!(
        local::warm_wanted(),
        "Local AI on with a runtime stays warm at startup"
    );
    assert!(
        !local::needed(),
        "keep-warm is not Signals::needed while the cloud can answer"
    );
    let game = signals(Some(true), &SlowRead::default(), None, local::needed());
    assert_eq!(
        g::target(&game, &Rules::default()).map(|w| w.level),
        Some(Level::Unload),
        "unload-for-games still unloads while Local AI is on"
    );
    let _off = crate::route::connectivity::ForceOffline::on();
    assert!(local::needed(), "offline, the device is the only route");
    let needed_game = signals(Some(true), &SlowRead::default(), None, local::needed());
    assert_eq!(
        g::target(&needed_game, &Rules::default()).map(|w| w.level),
        Some(Level::Throttle),
        "offline, a game throttles instead of unloading"
    );
}

#[test]
fn a_game_pauses_the_model_at_its_first_sample() {
    let _lock = local_gov::test_lock();
    local_gov::reset_for_test();
    let mut sampler = Sampler::new();
    let game = Signals {
        game: Some(true),
        ..Signals::default()
    };
    let want = sampler.observe(&game, 1_000);
    assert_eq!(want.map(|w| w.level), Some(Level::Unload));
    assert_eq!(local_gov::level(), Level::Unload);
    assert_eq!(local_gov::reason(), "a game is running");
    assert!(local_gov::gpu_contended());
    local_gov::reset_for_test();
}

#[test]
fn sampler_applies_same_level_reason_change_between_battery_and_game() {
    let _lock = local_gov::test_lock();
    local_gov::reset_for_test();
    let mut sampler = Sampler::new();
    let battery = Signals {
        power: Some(PowerInfo {
            battery: true,
            on_ac: false,
            percent: Some(60),
            power_saver: false,
        }),
        ..Signals::default()
    };
    for i in 1..=g::DOWN_SAMPLES {
        sampler.observe(&battery, u64::from(i) * 5_000);
    }
    assert_eq!(local_gov::level(), Level::Throttle);
    assert_eq!(local_gov::reason(), "on battery");
    local_gov::clear_restart();

    let needed_game = Signals {
        game: Some(true),
        needed: true,
        ..battery
    };
    sampler.observe(&needed_game, 30_000);
    assert_eq!(local_gov::level(), Level::Throttle);
    assert_eq!(local_gov::reason(), "a game is running");
    assert!(local_gov::restart_due());
    local_gov::reset_for_test();
}

/// Samples `s` until the governor settles, ending on a slow tick.
fn settle(sampler: &mut Sampler, dir: &Path, s: &Signals, from: &mut u64) -> bool {
    for _ in 0..g::UP_SAMPLES + g::DOWN_SAMPLES {
        *from += 2_000;
        sampler.step_at(dir, s, None, *from);
    }
    while !sampler.slow() {
        *from += 2_000;
        sampler.step_at(dir, s, None, *from);
    }
    *from += 2_000;
    sampler.step_at(dir, s, None, *from);
    nyx_core::local_draft::auto_test_due(&sampler.last_quiet, 0, 1)
}

#[test]
fn ten_calm_idle_minutes_make_the_speed_test_due() {
    struct Warm;
    impl crate::route::local::LocalRuntime for Warm {
        fn classify(&self, _: &str, _: &[&str]) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
        fn summarize(&self, _: &str, _: u32) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
        fn difficulty(&self, _: &str) -> Result<serde_json::Value, String> {
            Err("unused".into())
        }
    }
    let _gov = local_gov::test_lock();
    let _slot = local_sidecar::test_lock();
    local_gov::reset_for_test();
    local_sidecar::stop_global();
    // Local AI on keeps the model warm, as it does in the app.
    let _on = local::ForceOn::with(Some(std::sync::Arc::new(Warm)));
    assert!(local::warm_wanted());
    let dir = crate::harness::test_dir("sampler-idle-test");
    let now = now_ms() / 1_000;
    local_sidecar::plant_idle_for_test();
    local_sidecar::set_idle_timestamps_for_test(now - 600);
    let read = |idle: u64, power: PowerInfo| {
        let slow = SlowRead {
            power: Some(power),
            thermal: Thermal::Nominal,
            free_ram_mb: Some(20_000),
            idle_secs: Some(idle),
        };
        signals(Some(false), &slow, Some(32_000), false)
    };
    let ac = PowerInfo::default();
    let mut sampler = Sampler::new();
    let mut at = 1_000_000;

    assert!(!settle(&mut sampler, &dir, &read(5, ac), &mut at));
    assert!(sampler.last_quiet.calm, "{:?}", sampler.last_quiet);
    assert_eq!(sampler.last_quiet.user_idle_secs, Some(5));
    assert_eq!(local_gov::level(), Level::Normal);

    assert!(!settle(&mut sampler, &dir, &read(300, ac), &mut at));
    assert_eq!(local_gov::level(), Level::RampUp);
    assert_eq!(local_gov::reason(), "idle on AC power");

    local_sidecar::set_idle_timestamps_for_test(now - 600);
    assert!(
        settle(&mut sampler, &dir, &read(600, ac), &mut at),
        "{:?}",
        sampler.last_quiet
    );
    assert_eq!(sampler.last_quiet.user_idle_secs, Some(600));

    // The model answered a minute ago.
    local_sidecar::set_idle_timestamps_for_test(now - 60);
    assert!(!settle(&mut sampler, &dir, &read(600, ac), &mut at));
    local_sidecar::set_idle_timestamps_for_test(now - 600);

    // Offline the model is the only route, so it stays up.
    {
        let _off = crate::route::connectivity::ForceOffline::on();
        assert!(!settle(&mut sampler, &dir, &read(600, ac), &mut at));
        assert!(sampler.last_quiet.warm_wanted);
    }

    assert!(!settle(&mut sampler, &dir, &read(0, ac), &mut at));
    assert_eq!(local_gov::level(), Level::Normal);

    let battery = PowerInfo {
        battery: true,
        on_ac: false,
        percent: Some(80),
        power_saver: false,
    };
    assert!(!settle(&mut sampler, &dir, &read(600, battery), &mut at));
    assert!(sampler.last_quiet.on_battery && !sampler.last_quiet.calm);

    let game = Signals {
        game: Some(true),
        ..read(600, ac)
    };
    assert!(!settle(&mut sampler, &dir, &game, &mut at));
    assert!(sampler.last_quiet.game && !sampler.last_quiet.calm);

    local_sidecar::stop_global();
    local_sidecar::set_idle_timestamps_for_test(0);
    local_gov::reset_for_test();
}

mod game_reload {
    use super::*;
    use crate::route::local_sidecar::{note_local_use, SidecarHolder};
    use nyx_core::local_setup;

    const LIGHT: &str = "gemma-4-e2b-it-abliterated-q4_k";
    const BASE_MS: u64 = 1_000_000_000;

    struct ReloadTestGuard {
        _gov: std::sync::MutexGuard<'static, ()>,
        _sidecar: std::sync::MutexGuard<'static, ()>,
    }

    impl ReloadTestGuard {
        fn lock() -> Self {
            let gov = local_gov::test_lock();
            let sidecar = local_sidecar::test_lock();
            local_sidecar::join_co_run_for_test();
            let _ = local_sidecar::take_co_run_failed();
            local_gov::reset_for_test();
            Self {
                _gov: gov,
                _sidecar: sidecar,
            }
        }
    }

    impl Drop for ReloadTestGuard {
        fn drop(&mut self) {
            local_sidecar::join_co_run_for_test();
            let _ = local_sidecar::take_co_run_failed();
            local_gov::reset_for_test();
        }
    }

    fn dir_with_light_model(name: &str) -> PathBuf {
        let dir = crate::harness::test_dir(name);
        let models = dir.join("models");
        std::fs::create_dir_all(&models).unwrap();
        let m = local_setup::model_by_id(LIGHT).unwrap();
        std::fs::write(nyx_core::model_download::final_path(&models, m), b"x").unwrap();
        dir
    }

    fn room(free_ram_mb: u64) -> local_scale::Room {
        local_scale::Room {
            free_vram_mb: Some(6_000),
            free_ram_mb,
            ..local_scale::Room::default()
        }
    }

    fn game_signals() -> Signals {
        Signals {
            game: Some(true),
            ..Signals::default()
        }
    }

    fn start_game(sampler: &mut Sampler, dir: &Path, base: u64) {
        sampler.step_at(dir, &game_signals(), Some(room(20_000)), base);
        assert_eq!(local_gov::level(), Level::Unload);
    }

    #[test]
    fn a_settled_game_with_room_and_recent_use_starts_a_light_model_beside_it() {
        let _guard = ReloadTestGuard::lock();
        let dir = dir_with_light_model("game-reload-on");
        let base = BASE_MS;
        note_local_use(SidecarHolder::Chat, base - 60_000);
        let mut sampler = Sampler::new();
        start_game(&mut sampler, &dir, base);
        let s = game_signals();
        for i in 1..3u64 {
            sampler.tick_game_reload(&dir, &s, Some(room(20_000)), true, base + i * 10_000);
            assert!(!sampler.game.co_run, "still loading at {}s", i * 10);
        }
        sampler.tick_game_reload(&dir, &s, Some(room(20_000)), true, base + 30_000);
        assert!(sampler.game.co_run);
        assert_eq!(local_gov::level(), Level::Throttle);
        assert_eq!(local_gov::reason(), "a game is running");
        // The sampler's own next game sample keeps it at Throttle.
        sampler.observe(&s, base + 32_000);
        assert_eq!(local_gov::level(), Level::Throttle);
    }

    #[test]
    fn nothing_starts_while_free_memory_is_still_moving() {
        let _guard = ReloadTestGuard::lock();
        let dir = dir_with_light_model("game-reload-loading");
        let base = BASE_MS;
        note_local_use(SidecarHolder::Chat, base - 60_000);
        let mut sampler = Sampler::new();
        start_game(&mut sampler, &dir, base);
        let s = game_signals();
        for (i, free) in [30_000u64, 26_000, 22_000, 18_000, 14_000, 10_000]
            .into_iter()
            .enumerate()
        {
            sampler.tick_game_reload(
                &dir,
                &s,
                Some(room(free)),
                true,
                base + (i as u64 + 1) * 10_000,
            );
        }
        assert!(!sampler.game.co_run);
        assert!(!sampler.game.attempted);
        assert_eq!(local_gov::level(), Level::Unload);
    }

    #[test]
    fn nothing_starts_when_the_last_local_use_was_over_an_hour_ago() {
        let _guard = ReloadTestGuard::lock();
        let dir = dir_with_light_model("game-reload-stale");
        let base = BASE_MS;
        note_local_use(SidecarHolder::Chat, base - 3_600_001);
        let mut sampler = Sampler::new();
        start_game(&mut sampler, &dir, base);
        let s = game_signals();
        for i in 1..6u64 {
            sampler.tick_game_reload(&dir, &s, Some(room(20_000)), true, base + i * 10_000);
        }
        assert!(!sampler.game.co_run);
        assert_eq!(sampler.game.last_hold, Some(Hold::NoRecentUse));
        assert_eq!(local_gov::level(), Level::Unload);
    }

    #[test]
    fn nothing_starts_when_the_games_setting_is_off() {
        let _guard = ReloadTestGuard::lock();
        let dir = dir_with_light_model("game-reload-off");
        let base = BASE_MS;
        note_local_use(SidecarHolder::Chat, base - 60_000);
        for rules in [
            Rules {
                pause_for_games: false,
                ..Rules::default()
            },
            Rules {
                unload_for_games: false,
                ..Rules::default()
            },
        ] {
            let mut sampler = Sampler::new();
            sampler.rules = rules;
            let s = game_signals();
            for i in 0..6u64 {
                sampler.tick_game_reload(&dir, &s, Some(room(20_000)), true, base + i * 10_000);
            }
            assert!(!sampler.game.co_run);
            assert_eq!(sampler.game.last_hold, Some(Hold::Off));
        }
    }

    #[test]
    fn the_game_ending_clears_the_hold_at_throttle() {
        let _guard = ReloadTestGuard::lock();
        let dir = dir_with_light_model("game-reload-end");
        let base = BASE_MS;
        note_local_use(SidecarHolder::Chat, base - 60_000);
        let mut sampler = Sampler::new();
        start_game(&mut sampler, &dir, base);
        let s = game_signals();
        for i in 1..4u64 {
            sampler.tick_game_reload(&dir, &s, Some(room(20_000)), true, base + i * 10_000);
        }
        assert!(sampler.game.co_run);
        local_sidecar::join_co_run_for_test();
        sampler.tick_game_reload(&dir, &Signals::default(), None, false, base + 40_000);
        assert!(!sampler.game.co_run);
        assert!(!sampler.game.attempted);
    }

    #[test]
    fn reload_beside_game_returning_false_does_not_reset_attempted_or_retry_every_10s() {
        let _guard = ReloadTestGuard::lock();
        let dir = dir_with_light_model("game-reload-false");
        let base = BASE_MS;
        note_local_use(SidecarHolder::Chat, base - 60_000);
        let mut sampler = Sampler::new();
        start_game(&mut sampler, &dir, base);
        let s = game_signals();

        sampler.game.attempted = true;
        sampler.game.co_run = true;
        sampler.gov.force(Level::Throttle, base + 30_000);
        local_gov::apply(Level::Throttle, local_gov::reason());
        sampler.finish_co_run_start(false, &s, base + 30_000);

        assert!(!sampler.game.co_run);
        assert!(
            sampler.game.attempted,
            "a refused reload must stay marked attempted so it does not retry every 10s"
        );
        assert_eq!(local_gov::level(), Level::Unload);

        for i in 4..8u64 {
            sampler.tick_game_reload(&dir, &s, Some(room(20_000)), true, base + i * 10_000);
            assert!(!sampler.game.co_run);
            assert!(sampler.game.attempted);
            assert_eq!(local_gov::level(), Level::Unload);
        }
    }

    #[test]
    fn failed_async_co_run_load_clears_co_run_and_restores_unload() {
        let _guard = ReloadTestGuard::lock();
        let dir = dir_with_light_model("game-reload-async-fail");
        let base = BASE_MS;
        note_local_use(SidecarHolder::Chat, base - 60_000);
        let mut sampler = Sampler::new();
        start_game(&mut sampler, &dir, base);
        let s = game_signals();

        for i in 1..4u64 {
            sampler.tick_game_reload(&dir, &s, Some(room(20_000)), true, base + i * 10_000);
        }
        assert!(sampler.game.co_run);
        assert!(sampler.game.attempted);
        assert_eq!(local_gov::level(), Level::Throttle);

        // Deterministically join the spawned `Want::CoRun` thread (no runtime binary in `dir`).
        local_sidecar::join_co_run_for_test();
        assert!(
            !local_sidecar::is_loaded_or_loading(),
            "WARMING must clear once the async load finishes"
        );

        // Next sample (even fast) sees the failure and restores Unload without retrying.
        sampler.tick_game_reload(&dir, &s, Some(room(20_000)), false, base + 32_000);
        assert!(!sampler.game.co_run);
        assert!(sampler.game.attempted);
        assert_eq!(local_gov::level(), Level::Unload);

        sampler.tick_game_reload(&dir, &s, Some(room(20_000)), true, base + 40_000);
        assert!(!sampler.game.co_run);
        assert_eq!(local_gov::level(), Level::Unload);
    }
}

fn rx_9070_xt(os: &'static str) -> nyx_core::local_profile::LocalProfile {
    use nyx_core::local_profile::{CpuInfo, DiskKind, Gpu, GpuVendor, LocalProfile};
    LocalProfile {
        os,
        arch: "x86_64",
        gpus: vec![Gpu {
            vendor: GpuVendor::Amd,
            name: "AMD Radeon RX 9070 XT".into(),
            vram_mb: 16_304,
            free_vram_mb: None,
            integrated: false,
            unified: false,
            driver: String::new(),
            device_id: None,
            gfx: None,
        }],
        cpu: CpuInfo::new(32, 16, 0, nyx_core::local_picker::CpuSimd::Avx2),
        ram_mb: 65_536,
        free_ram_mb: None,
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 0,
        disk_kind: DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

#[test]
fn the_planner_counts_the_dedicated_vram_windows_gives_one_process() {
    let win = || Some(rx_9070_xt("windows"));
    // No free-VRAM reader on Windows AMD: 82% of 16,304 MiB, less what's loaded.
    assert_eq!(room_vram_mb(win(), None, 0), Some(13_369));
    assert_eq!(room_vram_mb(win(), None, 4_466), Some(8_903));
    // A live reading stays as read under the cap and is capped over it.
    assert_eq!(room_vram_mb(win(), Some(9_000), 4_466), Some(9_000));
    assert_eq!(room_vram_mb(win(), Some(16_000), 0), Some(13_369));
    // Linux reads free VRAM and keeps it all.
    assert_eq!(
        room_vram_mb(Some(rx_9070_xt("linux")), Some(16_000), 0),
        Some(16_000)
    );
    assert_eq!(room_vram_mb(None, None, 0), None);
}

#[test]
fn the_windows_budget_reads_as_live_free_vram_and_counts_the_loaded_model() {
    use crate::device::windows_vram::{constrain, AdapterRoom};
    use nyx_core::local_profile::GpuVendor;
    let budget = |room_mb| {
        let row = AdapterRoom {
            vendor: GpuVendor::Amd,
            total_mb: 16_304,
            room_mb,
        };
        constrain(rx_9070_xt("windows"), &[row])
    };
    // 9,000 MiB left with a model loaded: the budget already counts it.
    let p = budget(9_000);
    let now = os_room_mb(Some(&p));
    assert_eq!(now, Some(9_000));
    assert_eq!(room_vram_mb(Some(p), now, 4_466), Some(9_000));
    assert_eq!(os_room_mb(Some(&rx_9070_xt("windows"))), None);
    assert_eq!(os_room_mb(Some(&rx_9070_xt("linux"))), None);
}

#[test]
fn the_windows_budget_counts_only_the_cards_a_model_runs_on() {
    let mut p = rx_9070_xt("windows");
    p.gpus[0].free_vram_mb = Some(3_000);
    let mut other = p.gpus[0].clone();
    other.vendor = nyx_core::local_profile::GpuVendor::Nvidia;
    other.name = "NVIDIA GeForce RTX 3060".into();
    other.vram_mb = 12_288;
    other.free_vram_mb = Some(11_000);
    p.gpus.push(other);
    assert_eq!(os_room_mb(Some(&p)), Some(3_000));
}
