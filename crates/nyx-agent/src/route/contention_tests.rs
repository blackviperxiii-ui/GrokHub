use nyx_core::local_profile::PowerInfo;

use super::*;

fn pool(total_mb: u64, free_mb: u64, own_mb: Option<u64>) -> Pool {
    Pool {
        total_mb,
        free_mb,
        own_mb,
    }
}

fn gpu(p: Pool) -> Reading {
    Reading {
        gpu: Some(p),
        ..Reading::default()
    }
}

const MODEL: Footprint = Footprint {
    gpu_mb: 4_000,
    ram_mb: 512,
};

#[test]
fn a_busy_second_trips_and_a_single_blip_does_not() {
    let mut m = Hysteresis::default();
    assert_eq!(m.observe(Some(Reason::Game), 0), None);
    assert_eq!(m.observe(None, 1_000), None);
    assert_eq!(m.state(), State::Idle);
    assert_eq!(m.observe(Some(Reason::Game), 2_000), None);
    assert_eq!(m.observe(Some(Reason::Game), 2_500), None);
    assert_eq!(
        m.observe(Some(Reason::Game), 2_980),
        Some(Change::Tripped(Reason::Game))
    );
    assert_eq!(m.state(), CONTENDED_ONLINE);
    assert_eq!(m.reason(), Some(Reason::Game));
}

#[test]
fn calm_must_last_the_whole_cooldown_before_it_clears() {
    let mut m = Hysteresis::default();
    m.observe(Some(Reason::Thermal), 0);
    m.observe(Some(Reason::Thermal), 1_000);
    for t in (2_000..47_000).step_by(1_000) {
        assert_eq!(m.observe(None, t), None, "held at {t}");
    }
    assert_eq!(m.state(), CONTENDED_ONLINE);
    assert_eq!(m.observe(None, 47_000), Some(Change::Cleared));
    assert_eq!(m.state(), State::Idle);
    assert_eq!(m.reason(), None);
}

#[test]
fn flickering_load_never_flaps_the_route() {
    let mut m = Hysteresis::default();
    let mut changes = Vec::new();
    m.observe(Some(Reason::Gpu), 0);
    changes.extend(m.observe(Some(Reason::Gpu), 1_000));
    // Forty calm seconds, then one busy sample, for ten minutes.
    for s in 2..600u64 {
        let busy = s.is_multiple_of(41).then_some(Reason::Headroom);
        changes.extend(m.observe(busy, s * 1_000));
    }
    assert_eq!(changes, vec![Change::Tripped(Reason::Gpu)]);
    assert_eq!(m.reason(), Some(Reason::Headroom));
}

#[test]
fn each_busy_signal_names_its_reason() {
    let rules = Rules::default();
    let why = |r: Reading| judge(&r, Load::default(), &rules);
    assert_eq!(why(Reading::default()), None);
    let battery = |on_ac, pct, saver| Reading {
        power: Some(PowerInfo {
            battery: true,
            on_ac,
            percent: Some(pct),
            power_saver: saver,
        }),
        ..Reading::default()
    };
    assert_eq!(
        why(Reading {
            game: true,
            ..Reading::default()
        }),
        Some(Reason::Game)
    );
    assert_eq!(
        why(Reading {
            fullscreen: true,
            ..Reading::default()
        }),
        Some(Reason::Fullscreen)
    );
    let heat = |thermal| Reading {
        thermal,
        ..Reading::default()
    };
    assert_eq!(why(heat(Thermal::Fair)), None);
    assert_eq!(why(heat(Thermal::Serious)), Some(Reason::Thermal));
    assert_eq!(why(battery(false, 24, false)), Some(Reason::Battery));
    assert_eq!(why(battery(false, 25, false)), None);
    assert_eq!(why(battery(true, 10, false)), None);
    assert_eq!(why(battery(false, 80, true)), Some(Reason::LowPower));
    let load = |pct| Reading {
        gpu_pct: Some(pct),
        ..Reading::default()
    };
    assert_eq!(why(load(74)), None);
    assert_eq!(why(load(75)), Some(Reason::Gpu));
    assert_eq!(
        why(Reading {
            heavy_app: true,
            ..Reading::default()
        }),
        Some(Reason::HeavyApp)
    );
    let off = Rules {
        unload_for_games: false,
        ..Rules::default()
    };
    let game = Reading {
        game: true,
        ..Reading::default()
    };
    assert_eq!(judge(&game, Load::default(), &off), None);
}

#[test]
fn headroom_counts_the_models_own_share() {
    // 4,000 MiB plus a 400 MiB margin.
    assert!(!headroom_short(
        &gpu(pool(16_000, 4_400, None)),
        MODEL,
        false
    ));
    assert!(headroom_short(
        &gpu(pool(16_000, 4_399, None)),
        MODEL,
        false
    ));
    // Loaded: its own memory comes back into the headroom.
    assert!(!headroom_short(
        &gpu(pool(16_000, 1_000, Some(4_000))),
        MODEL,
        true
    ));
    assert!(headroom_short(
        &gpu(pool(16_000, 300, Some(4_000))),
        MODEL,
        true
    ));
    assert!(!headroom_short(
        &gpu(pool(16_000, 1_000, None)),
        MODEL,
        true
    ));
    let cpu = Footprint {
        gpu_mb: 0,
        ram_mb: 3_000,
    };
    let r = Reading {
        ram: Some(pool(32_000, 2_000, None)),
        ..gpu(pool(16_000, 15_000, None))
    };
    assert!(headroom_short(&r, cpu, false));
    let load = Load {
        footprint: Some(MODEL),
        resident: false,
        starting: true,
    };
    assert_eq!(
        judge(&gpu(pool(16_000, 100, None)), load, &Rules::default()),
        None
    );
}

#[test]
fn only_a_roomy_cold_model_is_measured_before_it_loads() {
    let r = gpu(pool(8_000, 8_000, None));
    assert_eq!(cold_footprint(MODEL, &r), Some(MODEL));
    let big = Footprint {
        gpu_mb: 7_000,
        ram_mb: 512,
    };
    assert_eq!(cold_footprint(big, &r), None);
}

fn trip(w: &mut Watch, required: bool) -> Option<Change> {
    let unload = |why: Reason| local_sidecar::unload_for_contention(why.words());
    w.step(Some(Reason::Game), 0, required, unload);
    w.step(Some(Reason::Game), 1_000, required, unload)
}

#[test]
fn tripping_unloads_the_local_model_once() {
    let _one = local_sidecar::test_lock();
    local_sidecar::stop_global();
    local_sidecar::plant_idle_for_test();
    let mut w = Watch::default();
    assert_eq!(trip(&mut w, false), Some(Change::Tripped(Reason::Game)));
    assert_eq!(local_sidecar::global_pid(), None);
    assert!(w.holds_back(false));
    // A model loaded later on purpose stays through the same spell.
    let pid = local_sidecar::plant_idle_for_test();
    w.step(Some(Reason::Game), 2_000, false, |why| {
        local_sidecar::unload_for_contention(why.words())
    });
    assert_eq!(local_sidecar::global_pid(), Some(pid));
    local_sidecar::stop_global();
}

#[test]
fn an_idle_model_slot_skips_the_unload() {
    let _one = local_sidecar::test_lock();
    local_sidecar::stop_global();
    assert_eq!(
        local_sidecar::unload_for_contention("test"),
        ContendedStop::NotLoaded
    );
    let mut asked = Vec::new();
    let mut w = Watch::default();
    for t in [0, 1_000, 2_000, 3_000] {
        w.step(Some(Reason::Gpu), t, false, |why| {
            let out = local_sidecar::unload_for_contention(why.words());
            asked.push(out);
            out
        });
    }
    assert_eq!(asked, vec![ContendedStop::NotLoaded]);
}

#[test]
fn a_running_reply_finishes_before_the_unload() {
    let _one = local_sidecar::test_lock();
    local_sidecar::stop_global();
    let pid = local_sidecar::plant_idle_for_test();
    let reply = local_sidecar::busy();
    let mut w = Watch::default();
    trip(&mut w, false);
    assert_eq!(local_sidecar::global_pid(), Some(pid));
    drop(reply);
    w.step(Some(Reason::Game), 2_000, false, |why| {
        local_sidecar::unload_for_contention(why.words())
    });
    assert_eq!(local_sidecar::global_pid(), None);
}

#[test]
fn the_only_route_stays_until_the_cloud_can_answer() {
    let _one = local_sidecar::test_lock();
    local_sidecar::stop_global();
    let pid = local_sidecar::plant_idle_for_test();
    let mut w = Watch::default();
    trip(&mut w, true);
    assert_eq!(local_sidecar::global_pid(), Some(pid));
    assert!(!w.holds_back(true));
    w.step(Some(Reason::Game), 2_000, false, |why| {
        local_sidecar::unload_for_contention(why.words())
    });
    assert_eq!(local_sidecar::global_pid(), None);
}

#[test]
fn keep_warm_loads_wait_while_the_machine_is_busy() {
    let _one = local_sidecar::test_lock();
    let _on = super::super::local::ForceOn::with(None);
    let calm = ForceContendedGuard::set(false);
    assert_eq!(local_sidecar::warm_refused_for_test(), None);
    drop(calm);
    let _busy = ForceContendedGuard::set(true);
    assert_eq!(
        local_sidecar::warm_refused_for_test(),
        Some("the machine is busy")
    );
}

#[test]
fn the_router_reads_the_cached_state_without_sampling() {
    // Off the test override this is the published atomic.
    let began = Instant::now();
    for _ in 0..10_000 {
        assert!(!std::hint::black_box(is_contended()));
    }
    let each = began.elapsed() / 10_000;
    assert!(each < Duration::from_micros(200), "{each:?}");
}
