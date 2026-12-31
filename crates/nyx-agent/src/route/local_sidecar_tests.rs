use super::*;

#[test]
fn the_pick_comes_back_only_once_a_game_has_been_gone_a_while() {
    let gone = GAME_OVER_SECS * 1_000;
    assert!(!game_settled(1_000_000, 0), "no game seen");
    assert!(!game_settled(1_000_000 + gone - 1, 1_000_000), "alt-tab");
    assert!(game_settled(1_000_000 + gone, 1_000_000));
}

#[test]
fn a_zero_idle_timeout_does_not_unload_a_model_that_just_answered() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(0, unix_secs()));
    let pid = global_pid().expect("planted");
    tick_idle_unload();
    assert_eq!(
        global_pid(),
        Some(pid),
        "a cleared timeout waits the default, it does not unload now"
    );
    assert!(answers_now(), "the server is still warm");
    assert!(
        !will_start_or_switch(Path::new("/no/such/config")),
        "a warm server is not a cold load when its paths cannot be read"
    );
    stop_global();
}

#[cfg(unix)]
#[test]
fn a_symlink_to_the_loaded_model_is_not_a_different_file() {
    let dir = crate::harness::test_dir("same-model-file");
    let file = dir.join("model.gguf");
    let link = dir.join("link.gguf");
    std::fs::write(&file, b"gguf").unwrap();
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert_ne!(file, link);
    assert!(same_file(&file, &link));
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn two_chat_turns_keep_one_server() {
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    let dir = crate::harness::test_dir("sidecar-stay");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let bin = dir.join("bin").join("llama-server");
    let seen = dir.join("args.txt");
    std::fs::write(
        &bin,
        format!("#!/bin/sh\necho \"$@\" > {}\nexit 1\n", seen.display()),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let model = dir.join("models").join("m.gguf");
    std::fs::create_dir_all(model.parent().expect("models")).unwrap();
    std::fs::write(&model, b"gguf").unwrap();
    clear_paths_cache();
    let paths = resolve_paths(&dir).expect("the test engine and model");
    let _on = crate::route::local::ForceOn::with(None);
    let _need = super::super::local_scale::NeedGuard::set(super::super::local_scale::Need::Normal);
    let mut planted = idle_child_sidecar(600, unix_secs());
    planted.model = paths.model.clone();
    planted.binary = paths.binary.clone();
    *global_slot().lock().unwrap() = Some(planted);
    let pid = global_pid().expect("planted");
    assert!(
        !will_start_or_switch(&dir),
        "the loaded file is the one this turn would start"
    );
    for _ in 0..2 {
        let busy = acquire_for_request(&dir).expect("the loaded model answers");
        assert!(busy.endpoint().is_some());
        drop(busy);
        assert_eq!(global_pid(), Some(pid), "the server stayed up");
    }
    assert!(!seen.exists(), "llama-server was not started again");
    stop_global();
    clear_paths_cache();
    set_last_error(None);
    let _ = std::fs::remove_dir_all(dir);
}

/// A long-running stand-in child (not llama-server) in a [`Sidecar`].
#[test]
fn a_request_waits_for_the_speed_test_and_asks_it_to_stop() {
    let gate = speed_test_gate();
    assert!(!speed_test_wanted_back());
    // A keep-warm load waits too, but doesn't count as someone waiting.
    let warm = std::thread::spawn(|| wait_for_speed_test(Want::Warm(0)));
    let req = std::thread::spawn(|| wait_for_speed_test(Want::Request));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !speed_test_wanted_back() {
        assert!(
            std::time::Instant::now() < deadline,
            "the request never waited"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(WAITING.load(Ordering::SeqCst), 1);
    drop(gate);
    req.join().unwrap();
    warm.join().unwrap();
    assert!(!speed_test_wanted_back());
}

pub(super) fn idle_child_sidecar(idle_unload_secs: u64, last_used_secs: u64) -> Sidecar {
    #[cfg(windows)]
    let child = Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    #[cfg(not(windows))]
    let child = Command::new("sleep").arg("60").spawn().unwrap();
    Sidecar {
        child: Mutex::new(child),
        host: "127.0.0.1".into(),
        port: 9,
        token: "t".into(),
        binary: PathBuf::from("llama-server"),
        model: PathBuf::from("m.gguf"),
        embed: None,
        _embed_hold: None,
        _pool: None,
        routed: false,
        launch_log: None,
        loaded_backend: Mutex::new(None),
        failed_chat_allocation: AtomicBool::new(false),
        bench_engine: None,
        restarts: AtomicU64::new(0),
        last_used_secs: AtomicU64::new(last_used_secs),
        idle_unload_secs,
        launch: None,
        bare_cpu: false,
        thinking: Default::default(),
        stand_in: None,
        refused: Default::default(),
        in_flight: Arc::new(AtomicUsize::new(0)),
        health_timeout: HEALTH_TIMEOUT,
        managed: None,
    }
}

#[test]
fn a_refused_pair_holds_only_while_its_server_runs_and_against_newer_readings() {
    use super::super::local_scale::Room;
    use super::super::local_swap::{Hold, Refusals};
    let pick = PathBuf::from("/home/user/models/pick.gguf");
    let pair = Hold::Pair(autoconfig::PairRefusal {
        pool: autoconfig::Pool::Vram,
        free_mb: Some(6_000),
        state: autoconfig::state(),
        on_gpu: true,
    });
    let mut side = idle_child_sidecar(600, 0);
    side.refused = Refusals {
        models: vec![(pick.clone(), pair)],
        since_ms: 5_000,
    };
    let grown = Room {
        free_vram_mb: Some(9_000),
        free_ram_mb: 10_000,
        ..Room::default()
    };
    // The next unload drops the server and its refusals with it.
    assert_eq!(running_view(None, Some((grown, 6_000))), (false, vec![]));
    // Up, it holds the pick until a reading taken since then shows room.
    assert_eq!(
        running_view(Some(&side), Some((grown, 4_999))),
        (false, vec![pick.clone()])
    );
    assert_eq!(running_view(Some(&side), None), (false, vec![pick.clone()]));
    assert_eq!(
        running_view(Some(&side), Some((grown, 5_000))),
        (false, vec![])
    );
}

#[test]
fn the_pick_refused_record_outlives_the_stand_in_and_clears_when_the_pick_loads() {
    use super::super::local_swap::{Hold, Refusals};
    let pick = PathBuf::from("/home/user/models/pick-record.gguf");
    let stand_in = PathBuf::from("/home/user/models/stand-in-record.gguf");
    let refused = Refusals {
        models: vec![(pick.clone(), Hold::UntilUnload)],
        since_ms: 0,
    };
    note_pick_refused(&pick, &stand_in, &refused);
    assert_eq!(stand_in_for_refused(&pick), Some(stand_in.clone()));
    assert_eq!(stand_in_for_refused(&stand_in), None, "only for that pick");
    // A walk that didn't refuse the pick leaves the record alone.
    note_pick_refused(&pick, &stand_in, &Refusals::default());
    assert_eq!(stand_in_for_refused(&pick), Some(stand_in.clone()));
    note_pick_refused(&pick, &pick, &Refusals::default());
    assert_eq!(stand_in_for_refused(&pick), None);
}

#[test]
fn a_server_that_exited_reads_ready_and_is_reaped() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gh-sidecar-dead-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();
    std::fs::write(dir.join("models").join("a.gguf"), b"gguf").unwrap();
    stop_global();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, unix_secs()));
    assert_eq!(runtime(&dir), Runtime::Running);
    // Killed from outside (a shell `kill`, a crash): the OS has it as exited
    // but nobody has waited on it yet.
    {
        let slot = global_slot().lock().unwrap();
        let mut child = slot.as_ref().unwrap().child.lock().unwrap();
        child.kill().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        #[cfg(unix)]
        {
            let pid = child.id();
            while std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|st| !st.contains(") Z "))
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = deadline;
    }
    // Windows ends a killed process asynchronously, so give it a moment to exit.
    let deadline = Instant::now() + Duration::from_secs(10);
    while runtime(&dir) == Runtime::Running && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(runtime(&dir), Runtime::Ready);
    #[cfg(target_os = "linux")]
    {
        let pid = global_pid().unwrap();
        assert!(
            std::fs::metadata(format!("/proc/{pid}")).is_err(),
            "the status read must reap the exited child, not leave it defunct"
        );
    }
    stop_global();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The tests below share the process-wide slot with `local_sampler_tests`.
use super::SLOT_TESTS;

#[test]
fn keep_warm_holds_the_model_while_needed_and_unloads_after_the_timeout() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = std::env::temp_dir().join(format!("gh-sidecar-warm-{}", std::process::id()));
    let now = unix_secs();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, now - 1_000));
    LAST_DONE_SECS.store(now - 1_000, Ordering::SeqCst);
    // Online with the cloud up: nothing to keep warm.
    LAST_NEEDED_SECS.store(0, Ordering::SeqCst);
    tick_keep_warm(&dir, false);
    assert_eq!(LAST_NEEDED_SECS.load(Ordering::SeqCst), 0);
    // Offline or the cloud down: the loaded model stays, however long it sat idle.
    tick_keep_warm(&dir, true);
    assert!(
        !WARMING.load(Ordering::SeqCst),
        "already loaded: no second load"
    );
    tick_idle_unload();
    assert!(
        global_pid().is_some(),
        "needed as the fallback, so it stays loaded"
    );
    // The cloud is back: it stays for the timeout, counted from then.
    tick_keep_warm(&dir, false);
    tick_idle_unload();
    assert!(global_pid().is_some(), "unloads only after the timeout");
    LAST_NEEDED_SECS.store(now - 1_000, Ordering::SeqCst);
    tick_idle_unload();
    assert_eq!(
        global_pid(),
        None,
        "idle past the timeout once it isn't needed"
    );
    LAST_NEEDED_SECS.store(0, Ordering::SeqCst);
}

#[test]
fn keep_warm_skips_the_load_during_quiet_hours() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = std::env::temp_dir().join(format!("gh-sidecar-warm-quiet-{}", std::process::id()));
    LAST_NEEDED_SECS.store(0, Ordering::SeqCst);
    set_quiet_hours(true);
    tick_keep_warm(&dir, true);
    assert_eq!(LAST_NEEDED_SECS.load(Ordering::SeqCst), 0);
    assert!(!WARMING.load(Ordering::SeqCst));
    assert!(global_pid().is_none());
    set_quiet_hours(false);
}

#[test]
fn idle_unload_waits_for_requests_in_flight_and_counts_from_the_last_one_done() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let now = unix_secs();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, now - 1_000));
    LAST_DONE_SECS.store(now - 1_000, Ordering::SeqCst);
    let held = busy();
    tick_idle_unload();
    assert!(
        global_pid().is_some(),
        "a request in flight is never cut off by the idle rule"
    );
    drop(held);
    tick_idle_unload();
    assert!(
        global_pid().is_some(),
        "a request that just finished keeps the model warm for the timeout"
    );
    LAST_DONE_SECS.store(now - 1_000, Ordering::SeqCst);
    tick_idle_unload();
    assert_eq!(global_pid(), None, "idle past the timeout unloads");
}

#[test]
fn a_reload_soon_after_an_idle_unload_doubles_that_models_timer() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = std::env::temp_dir().join(format!("grokhub-learn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let now = unix_secs();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, now - 1_000));
    LAST_DONE_SECS.store(now - 1_000, Ordering::SeqCst);
    tick_idle_unload();
    assert_eq!(global_pid(), None);
    let m = Path::new("m.gguf");
    assert_eq!(learned_idle(&dir, m, 600), 1_200, "back within a minute");
    assert_eq!(learned_idle(&dir, m, 600), 1_200, "kept for the next start");
    assert_eq!(learned_idle(&dir, Path::new("other.gguf"), 600), 600);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_running_model_is_swapped_only_with_nothing_in_flight() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = std::env::temp_dir();
    let side = idle_child_sidecar(600, unix_secs());
    let home = Path::new("m.gguf");
    assert_eq!(
        swap_plan(&dir, home, Some(&side), Want::Request).0,
        Plan::Keep
    );
    assert_eq!(
        swap_plan(&dir, Path::new("other.gguf"), Some(&side), Want::Request).0,
        Plan::Load {
            model: PathBuf::from("other.gguf"),
            stand_in: None
        },
        "a new pick replaces the running model"
    );
    let held = busy();
    assert_eq!(
        swap_plan(&dir, Path::new("other.gguf"), Some(&side), Want::Request).0,
        Plan::Keep,
        "a request in flight keeps its model"
    );
    drop(held);
}

#[cfg(unix)]
#[test]
fn a_picture_loads_a_model_that_can_see_it_and_one_that_can_keeps_it() {
    use super::super::local_swap::StandIn;
    use super::super::local_vision::PictureGuard;
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    super::super::local_scale::clear_room();
    let dir = std::env::temp_dir().join(format!("grokhub-vision-plan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let models = dir.join("models");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(&models).unwrap();
    let binary = dir.join("bin").join("llama-server");
    std::fs::write(
        &binary,
        "#!/bin/sh\ncat <<'EOF'\n-mm,   --mmproj FILE   path to a multimodal projector file\nEOF\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let file = |id: &str| {
        let m = nyx_core::local_setup::model_by_id(id).expect("catalog model");
        let p = nyx_core::model_download::final_path(&models, m);
        std::fs::write(&p, b"gguf").unwrap();
        p
    };
    let mid = file("gemma-4-e4b-it-abliterated-q4_k");
    let small = file("gemma-4-e2b-it-abliterated-q4_k");
    let mid_eyes = file("gemma-4-e4b-it-abliterated-mmproj");
    let small_eyes = file("gemma-4-e2b-it-abliterated-mmproj");
    super::super::local_vision::trust_projector(&mid_eyes);
    super::super::local_vision::trust_projector(&small_eyes);
    let mut side = idle_child_sidecar(600, unix_secs());
    side.model = mid.clone();
    side.binary = binary;
    let plan = |side: &Sidecar| swap_plan(&dir, &mid, Some(side), Want::Request);
    assert_eq!(
        plan(&side),
        (Plan::Keep, false),
        "no picture: the pick stays"
    );
    {
        let _picture = PictureGuard::set(true);
        // The pick's projector is on disk: it reloads with it.
        assert_eq!(
            plan(&side),
            (
                Plan::Load {
                    model: mid.clone(),
                    stand_in: None
                },
                true
            )
        );
        // Without it, the smaller model that can see it loads.
        std::fs::remove_file(&mid_eyes).unwrap();
        assert_eq!(
            plan(&side),
            (
                Plan::Load {
                    model: small.clone(),
                    stand_in: Some(StandIn::Vision)
                },
                true
            )
        );
        // A launch that already reads pictures keeps its model.
        side.launch = Some(LaunchArgs {
            projector: Some(Box::new(autoconfig::ProjectorArgs {
                file: models.join("mmproj.gguf"),
                mb: 1_083,
                off_gpu_flag: false,
            })),
            ..gpu_launch()
        });
        assert!(side.sees_pictures() && side.endpoint().sees_pictures);
        assert_eq!(plan(&side), (Plan::Keep, false));
    }
    // A background request holds the model that can't see: the picture
    // waits for it, then loads the model that can, past it.
    side.launch = None;
    std::fs::write(&mid_eyes, b"gguf").unwrap();
    super::super::local_vision::trust_projector(&mid_eyes);
    let held = busy();
    assert_eq!(in_flight(), 1);
    let _picture = PictureGuard::set(true);
    assert_eq!(plan(&side), (Plan::Keep, false), "a reply in flight");
    super::super::local_vision::note_waited();
    assert_eq!(
        plan(&side),
        (
            Plan::Load {
                model: mid.clone(),
                stand_in: None
            },
            true
        ),
        "the turn waited: the swap goes ahead"
    );
    drop(held);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_turns_tier_reaches_the_planner_and_its_outcome_is_taken_once() {
    use super::super::local_scale::{ChatGuard, Source, SpeedQuality};
    use super::super::local_swap::{AskOutcome, StandIn};
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    super::super::local_scale::clear_room();
    let dir = std::env::temp_dir().join(format!("grokhub-tier-plan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    let file = |id: &str| {
        let m = nyx_core::local_setup::model_by_id(id).expect("catalog model");
        let p = nyx_core::model_download::final_path(&models, m);
        std::fs::write(&p, b"gguf").unwrap();
        p
    };
    let mid = file("gemma-4-e4b-it-abliterated-q4_k");
    let small = file("gemma-4-e2b-it-abliterated-q4_k");
    let mut side = idle_child_sidecar(600, unix_secs());
    side.model = mid.clone();
    take_ask_outcome();
    assert_eq!(
        swap_plan(&dir, &mid, Some(&side), Want::Request).0,
        Plan::Keep,
        "no tier: the pick stays"
    );
    assert_eq!(take_ask_outcome(), None, "no ask, no outcome");
    {
        let _tier = ChatGuard::set(Some((SpeedQuality::Speed, Source::Words)));
        assert_eq!(
            swap_plan(&dir, &mid, Some(&side), Want::Request).0,
            Plan::Load {
                model: small.clone(),
                stand_in: Some(StandIn::Asked(SpeedQuality::Speed, Source::Words))
            }
        );
        assert_eq!(
            take_ask_outcome(),
            Some((
                AskOutcome::Got(SpeedQuality::Speed, Source::Words),
                small.clone()
            ))
        );
        assert_eq!(take_ask_outcome(), None, "taken once");
        // A background helper's request doesn't hold the ask back...
        let helper = {
            let _bg = super::super::local_scale::NeedGuard::set(
                super::super::local_scale::Need::Background,
            );
            busy()
        };
        assert_eq!((in_flight(), background_in_flight()), (1, 1));
        assert_eq!(
            swap_plan(&dir, &mid, Some(&side), Want::Request).0,
            Plan::Load {
                model: small.clone(),
                stand_in: Some(StandIn::Asked(SpeedQuality::Speed, Source::Words))
            }
        );
        // ...another chat's reply does.
        let reply = busy();
        assert_eq!(
            swap_plan(&dir, &mid, Some(&side), Want::Request).0,
            Plan::Keep
        );
        assert_eq!(
            take_ask_outcome().map(|(a, _)| a),
            Some(AskOutcome::Refused(
                SpeedQuality::Speed,
                super::super::local_swap::Refused::Busy(Source::Words)
            ))
        );
        drop((helper, reply));
        assert_eq!((in_flight(), background_in_flight()), (0, 0));
    }
    assert_eq!(
        swap_plan(&dir, &mid, Some(&side), Want::Request).0,
        Plan::Keep,
        "the guard dropped: back on Auto"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_ask_waits_for_background_work_then_stops_waiting_at_the_deadline() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let helper = {
        let _bg =
            super::super::local_scale::NeedGuard::set(super::super::local_scale::Need::Background);
        busy()
    };
    let began = Instant::now();
    assert!(!wait_for_idle(Duration::from_millis(200)), "still running");
    assert!(began.elapsed() >= Duration::from_millis(200));
    let done = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        drop(helper);
    });
    assert!(wait_for_idle(Duration::from_secs(10)), "it finished");
    assert_eq!(background_in_flight(), 0);
    done.join().unwrap();
}

#[test]
fn a_kept_loaded_model_outlasts_the_idle_timeout_and_shows_as_loaded() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let now = unix_secs();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, now - 1_000));
    LAST_DONE_SECS.store(now - 1_000, Ordering::SeqCst);
    let l = loaded().expect("a running model shows as loaded");
    assert_eq!(
        (l.model, l.idle_unload_secs),
        (PathBuf::from("m.gguf"), 600)
    );
    set_keep_loaded(true);
    tick_idle_unload();
    assert!(global_pid().is_some(), "keep loaded skips the idle unload");
    set_keep_loaded(false);
    tick_idle_unload();
    assert_eq!(
        global_pid(),
        None,
        "letting it unload goes back to the timeout"
    );
    assert!(loaded().is_none());
}

#[test]
fn turning_local_ai_off_stops_now_or_right_after_the_request_in_flight() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let now = unix_secs();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, now));
    stop_when_idle();
    assert_eq!(global_pid(), None, "off with nothing in flight stops now");

    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, now));
    let held = busy();
    stop_when_idle();
    assert!(
        global_pid().is_some(),
        "off never cuts off a request in flight"
    );
    drop(held);
    assert_eq!(
        global_pid(),
        None,
        "the stop happens as soon as the last request finishes, not after the idle timeout"
    );

    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, now));
    let held = busy();
    stop_when_idle();
    cancel_pending_stop();
    drop(held);
    assert!(global_pid().is_some(), "turning it back on keeps the model");
    stop_global();
}

#[test]
fn a_keep_warm_load_started_before_a_stop_loads_nothing() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    assert_eq!(
        refused(Want::Any),
        None,
        "tests and ensure_global always load"
    );
    let started = WARM_GEN.load(Ordering::SeqCst);
    stop_when_idle();
    assert!(
        refused(Want::Warm(started)).is_some(),
        "Local AI turned off after the warm-up began"
    );
    let started = WARM_GEN.load(Ordering::SeqCst);
    stop_global();
    assert!(
        refused(Want::Warm(started)).is_some(),
        "model switched or app quitting"
    );

    let now = unix_secs();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(1, now - 1_000));
    LAST_DONE_SECS.store(now - 1_000, Ordering::SeqCst);
    LAST_NEEDED_SECS.store(0, Ordering::SeqCst);
    let started = WARM_GEN.load(Ordering::SeqCst);
    tick_idle_unload();
    assert_eq!(global_pid(), None, "idle past the timeout unloads");
    assert!(
        refused(Want::Warm(started)).is_some(),
        "an idle unload cancels a warm-up started before it too"
    );
}

#[test]
fn a_request_that_checked_the_toggle_before_it_went_off_starts_nothing() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let now = unix_secs();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, now));
    let held = busy();
    stop_when_idle();
    assert_eq!(
        refused(Want::Request),
        Some("Local AI is off"),
        "a new request waits out the pending stop instead of joining it"
    );
    assert_eq!(
        refused(Want::Any),
        None,
        "only routed requests check the toggle"
    );
    drop(held);
    assert_eq!(
        global_pid(),
        None,
        "the request in flight finished, so it stopped"
    );
    cancel_pending_stop();
}
use crate::route::local::LocalRuntime;
use fake_server::FakeServer;

#[test]
fn llama_args_pin_loopback_without_api_key() {
    let args = llama_args(Path::new("/m.gguf"), "127.0.0.1", 4711);
    assert!(args.windows(2).any(|w| w == ["--host", "127.0.0.1"]));
    assert!(args.windows(2).any(|w| w == ["--port", "4711"]));
    assert!(!args.iter().any(|a| a.contains("--api-key")));
    assert!(args.windows(2).any(|w| w == ["-m", "/m.gguf"]));
    assert!(args
        .windows(2)
        .any(|w| w == ["--reasoning-format", "deepseek"]));
    assert!(args.iter().any(|a| a == "--jinja"));
    // Perf defaults (PR C) ride along even with the CPU floor.
    assert!(args.windows(2).any(|w| w[0] == "-ngl"));
    assert!(args.iter().any(|a| a == "--cache-prompt"));
}

fn gpu_launch() -> LaunchArgs {
    LaunchArgs {
        backend: nyx_core::local_profile::Backend::Vulkan,
        fit: false,
        placement: autoconfig::Placement::Split,
        ngl: 49,
        all_layers: 49,
        n_cpu_moe: Some(4),
        expert_part: None,
        experts_mb: None,
        fallback_offload: None,
        ctx: 8192,
        kv: autoconfig::KvType::Q8,
        threads: 4,
        cpu_threads: 4,
        threads_batch: None,
        flash_attn: true,
        load: Default::default(),
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: Some(vec![3, 1]),
        draft: None,
        cpu_only: false,
        run: Default::default(),
        projector: None,
        batch: None,
    }
}

#[test]
fn gaming_runs_the_model_on_the_cpu_with_half_the_threads() {
    let g = autoconfig::gaming_launch(&LaunchArgs {
        threads: 4,
        cpu_threads: 16,
        threads_batch: Some(16),
        ..gpu_launch()
    });
    assert!(g.cpu_only);
    assert_eq!(
        (g.ngl, g.n_cpu_moe, g.tensor_split.clone()),
        (0, None, None)
    );
    assert_eq!((g.threads, g.threads_batch), (8, Some(8)));
    assert!(g.to_args().windows(2).any(|w| w == ["--device", "none"]));
    let two = autoconfig::gaming_launch(&gpu_launch());
    assert_eq!(two.threads, 2, "never under two threads");
}

#[test]
fn a_start_that_crashed_on_the_gpu_is_retried_on_the_cpu_once() {
    let died = "local model server stopped before it was ready";
    let vk = "ggml_vulkan: Failed to create device";
    let gpu = gpu_launch();
    let cpu = autoconfig::on_cpu(&gpu);
    // A crash while a GPU was in play: try the CPU.
    assert!(retry_on_cpu(died, vk, Some(&gpu), false));
    assert!(retry_on_cpu(died, "", None, false));
    // `--fit on` falls back via `fallback_from_fit` before retrying CPU.
    let fit_launch = LaunchArgs {
        fit: true,
        fallback_offload: Some((49, Some(10))),
        ..gpu.clone()
    };
    assert!(!retry_on_cpu(died, vk, Some(&fit_launch), false));
    // Already on the CPU: nothing left to drop.
    assert!(!retry_on_cpu(died, vk, Some(&cpu), false));
    assert!(!retry_on_cpu(died, vk, None, true));
    // Out of memory keeps its own retry (fewer layers, smaller model).
    assert!(!retry_on_cpu(
        died,
        "ggml_vulkan: Device memory allocation of size 1 failed: ErrorOutOfDeviceMemory",
        Some(&gpu),
        false
    ));
    // A slow load is not a crash.
    assert!(!retry_on_cpu(
        "local model server did not become healthy in time",
        "",
        Some(&gpu),
        false
    ));
}

#[test]
fn a_drafter_or_vision_projector_file_is_never_the_chat_model() {
    use nyx_core::local_setup::{local_models, ModelKind};
    let dir = Path::new("/home/user/GrokHub/models");
    let helpers: Vec<_> = local_models()
        .iter()
        .filter(|m| matches!(m.kind, ModelKind::Drafter | ModelKind::VisionProjector))
        .collect();
    assert_eq!(
        helpers
            .iter()
            .filter(|m| m.kind == ModelKind::VisionProjector)
            .count(),
        11
    );
    for m in helpers {
        assert!(helper_gguf(&dir.join(m.file)), "{}", m.file);
    }
    assert!(!helper_gguf(&dir.join(
        "Huihui-gemma-4-E2B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf"
    )));
    assert!(helper_gguf(&dir.join("mmproj-gemma-4-E4B-it-BF16.gguf")));
    // A picture model and its text encoder aren't chat models either, so the
    // Local AI page never lists or blocks them.
    assert!(helper_gguf(&dir.join("z_image_turbo-Q4_K.gguf")));
    assert!(helper_gguf(&dir.join("Qwen3-4B-Instruct-2507-Q4_K_M.gguf")));
}

#[test]
fn only_a_start_the_projector_alone_stopped_blames_the_projector() {
    let died = "local model server stopped before it was ready";
    let slow = "local model server did not become healthy in time";
    let off = Some(Shed::Projector { oom: false });
    let mut blame = ProjectorBlame::default();
    assert!(!blame.ran(), "a clean first start");
    blame.failed(off, died);
    assert!(blame.ran(), "it ran right after the projector came off");
    // Anything else that changed after it clears the blame: the drafter
    // came off, or the CPU retry (nothing shed) ran.
    blame.failed(Some(Shed::Draft), died);
    assert!(!blame.ran());
    blame.failed(off, died);
    blame.failed(None, died);
    assert!(!blame.ran(), "the start that ran was the CPU retry");
    // Out of memory or a slow load isn't the engine refusing it.
    blame.failed(Some(Shed::Projector { oom: true }), died);
    assert!(!blame.ran());
    blame.failed(off, slow);
    assert!(!blame.ran());
}

#[test]
fn a_picture_start_steps_down_only_to_a_smaller_model_that_can_see_it() {
    let m = |id: &str| nyx_core::local_setup::model_by_id(id).unwrap();
    let file = |id: &str| PathBuf::from("/home/user/models").join(m(id).file);
    let (g26, e4b, blind, e2b) = (
        "gemma-4-26b-a4b-it-abliterated-q4_k",
        "gemma-4-e4b-it-abliterated-q4_k",
        "nous-hermes4-14b-abliterated-q4_k_m",
        "gemma-4-e2b-it-abliterated-q4_k",
    );
    let disk: Vec<_> = [g26, blind, e4b, e2b]
        .iter()
        .map(|id| (m(id), file(id)))
        .collect();
    let seeing = [g26, e4b, e2b];
    assert_eq!(
        next_seeing(&file(g26), &disk, &seeing, false),
        Some(file(e4b)),
        "past the model that can't see"
    );
    assert_eq!(
        next_seeing(&file(blind), &disk, &seeing, false),
        Some(file(e4b))
    );
    assert_eq!(next_seeing(&file(e2b), &disk, &seeing, false), None);
    // Keep loaded or a forced file: the pick only.
    assert_eq!(next_seeing(&file(g26), &disk, &seeing, true), None);
    assert_eq!(
        next_seeing(
            Path::new("/home/user/models/own.gguf"),
            &disk,
            &seeing,
            false
        ),
        None
    );
}

#[test]
fn a_picture_waits_for_the_requests_in_flight_until_they_finish_or_the_deadline() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    assert_eq!(in_flight(), 0);
    assert_eq!(
        wait_until_idle(Duration::from_secs(5), &|| false),
        Drain::Free
    );
    // A background request that ends after 200 ms: the wait ends with it.
    let held = busy();
    let done = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(held);
    });
    let began = Instant::now();
    assert_eq!(
        wait_until_idle(Duration::from_secs(5), &|| false),
        Drain::Free
    );
    assert!(began.elapsed() < Duration::from_secs(5));
    assert!(began.elapsed() >= Duration::from_millis(150));
    done.join().unwrap();
    // One that never ends: the deadline, then the swap goes ahead.
    let held = busy();
    let began = Instant::now();
    assert_eq!(
        wait_until_idle(Duration::from_millis(300), &|| false),
        Drain::TimedOut
    );
    assert!(began.elapsed() >= Duration::from_millis(300));
    // Stop ends the wait at once.
    assert_eq!(
        wait_until_idle(Duration::from_secs(5), &|| true),
        Drain::Cancelled
    );
    drop(held);
    // Nothing loaded: nothing to wait for.
    let held = busy();
    assert_eq!(
        wait_for_vision(&std::env::temp_dir(), Duration::from_secs(5), &|| false),
        Drain::Free
    );
    drop(held);
    assert_eq!(VISION_DRAIN, Duration::from_secs(20));
}

/// A GGUF header the launch planner reads: 16 layers, 8k context.
#[cfg(unix)]
fn tiny_gguf() -> Vec<u8> {
    let mut kv = Vec::new();
    let key = |kv: &mut Vec<u8>, k: &str, t: u32| {
        kv.extend((k.len() as u64).to_le_bytes());
        kv.extend(k.as_bytes());
        kv.extend(t.to_le_bytes());
    };
    key(&mut kv, "general.architecture", 8);
    kv.extend(5u64.to_le_bytes());
    kv.extend(b"llama");
    for (k, v) in [
        ("llama.block_count", 16u32),
        ("llama.context_length", 8_192),
        ("llama.embedding_length", 2_048),
        ("llama.attention.head_count", 32),
        ("llama.attention.head_count_kv", 8),
    ] {
        key(&mut kv, k, 4);
        kv.extend(v.to_le_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(6u64.to_le_bytes());
    out.extend(kv);
    out
}

/// A machine with no GPU and `free_ram_mb` of RAM free.
#[cfg(unix)]
fn cpu_box(free_ram_mb: u64) -> nyx_core::local_profile::LocalProfile {
    use nyx_core::local_picker::CpuSimd;
    use nyx_core::local_profile::{CpuInfo, LocalProfile, PowerInfo, Thermal};
    LocalProfile {
        os: "linux",
        arch: "x86_64",
        gpus: Vec::new(),
        cpu: CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
        ram_mb: 32_768,
        free_ram_mb: Some(free_ram_mb),
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: nyx_core::local_profile::DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

#[cfg(unix)]
#[test]
fn a_picture_keeps_the_running_model_when_the_launch_planner_refuses_every_vision_launch() {
    use super::super::local_vision::PictureGuard;
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    super::super::local_scale::clear_room();
    let dir = std::env::temp_dir().join(format!("grokhub-vision-fit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let models = dir.join("models");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(&models).unwrap();
    let binary = dir.join("bin").join("llama-server");
    std::fs::write(
        &binary,
        "#!/bin/sh\ncat <<'EOF'\n-mm,   --mmproj FILE   path to a multimodal projector file\n--mmproj-offload, --no-mmproj-offload   offload\nEOF\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let place = |id: &str, body: Option<&[u8]>| {
        let m = nyx_core::local_setup::model_by_id(id).expect("catalog model");
        let p = nyx_core::model_download::final_path(&models, m);
        match body {
            Some(b) => std::fs::write(&p, b).unwrap(),
            // A 200 MB projector, sparse.
            None => std::fs::File::create(&p)
                .unwrap()
                .set_len(200 * 1024 * 1024)
                .unwrap(),
        }
        p
    };
    let mid = place("gemma-4-e4b-it-abliterated-q4_k", Some(&tiny_gguf()));
    let small = place("gemma-4-e2b-it-abliterated-q4_k", Some(&tiny_gguf()));
    for id in [
        "gemma-4-e4b-it-abliterated-mmproj",
        "gemma-4-e2b-it-abliterated-mmproj",
    ] {
        super::super::local_vision::trust_projector(&place(id, None));
    }
    let mut side = idle_child_sidecar(600, unix_secs());
    side.model = mid.clone();
    side.binary = binary;
    side.token = "vision-fit-server".into();
    // 300 MB of RAM free plans for 240: no model fits with its 230 MB
    // projector, so the running model stays and both launches are held.
    autoconfig::set_profile(cpu_box(300), dir.join("local"));
    autoconfig::set_free_probe(Arc::new(|| autoconfig::FreeNow {
        vram_free_mb: None,
        ram_free_mb: Some(300),
    }));
    let _picture = PictureGuard::set(true);
    let plan = |side: &Sidecar| swap_plan(&dir, &mid, Some(side), Want::Request);
    assert_eq!(plan(&side), (Plan::Keep, false));
    assert_eq!(
        vision_held(&side.token, None),
        vec![mid.clone(), small.clone()]
    );
    // A newer server holds nothing, and with room the pick reloads with
    // its projector.
    side.token = "vision-fit-server-2".into();
    autoconfig::set_free_probe(Arc::new(|| autoconfig::FreeNow {
        vram_free_mb: None,
        ram_free_mb: Some(24_000),
    }));
    autoconfig::set_profile(cpu_box(24_000), dir.join("local"));
    assert_eq!(
        plan(&side),
        (
            Plan::Load {
                model: mid.clone(),
                stand_in: None
            },
            true
        )
    );
    *VISION_HOLDS.lock().unwrap() = None;
    autoconfig::reset_free_probe();
    autoconfig::forget_profile();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_picture_waits_only_while_a_model_that_can_see_it_could_load() {
    use super::super::local_swap::Hold;
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    super::super::local_scale::clear_room();
    let dir = std::env::temp_dir().join(format!("grokhub-vision-wait-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let models = dir.join("models");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(&models).unwrap();
    let binary = dir.join("bin").join("llama-server");
    std::fs::write(
        &binary,
        "#!/bin/sh\ncat <<'EOF'\n-mm,   --mmproj FILE   path to a multimodal projector file\nEOF\n",
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let place = |id: &str| {
        let m = nyx_core::local_setup::model_by_id(id).expect("catalog model");
        let p = nyx_core::model_download::final_path(&models, m);
        std::fs::write(&p, b"gguf").unwrap();
        p
    };
    let mid = place("gemma-4-e4b-it-abliterated-q4_k");
    super::super::local_vision::trust_projector(&place("gemma-4-e4b-it-abliterated-mmproj"));
    let mut side = idle_child_sidecar(600, unix_secs());
    side.model = mid.clone();
    side.binary = binary;
    side.token = "vision-wait-server".into();
    *global_slot().lock().unwrap() = Some(side);
    let held = busy();
    // The E4B can load its projector: the picture waits for the request.
    let began = Instant::now();
    assert_eq!(
        wait_for_vision(&dir, Duration::from_millis(300), &|| false),
        Drain::TimedOut
    );
    assert!(began.elapsed() >= Duration::from_millis(300));
    // Once its vision launch is held there's nothing to wait for.
    hold_vision("vision-wait-server", mid.clone(), Hold::UntilUnload);
    let began = Instant::now();
    assert_eq!(
        wait_for_vision(&dir, Duration::from_secs(5), &|| false),
        Drain::Free
    );
    assert!(began.elapsed() < Duration::from_secs(1));
    drop(held);
    stop_global();
    *VISION_HOLDS.lock().unwrap() = None;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_held_vision_launch_releases_with_more_room_and_goes_with_its_server() {
    use super::super::local_autoconfig::{PairRefusal, Pool};
    use super::super::local_scale::{Room, HEADROOM_MB};
    use super::super::local_swap::Hold;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (g12b, e2b) = (
        PathBuf::from("/home/user/models/g12b.gguf"),
        PathBuf::from("/home/user/models/e2b.gguf"),
    );
    let refusal = PairRefusal {
        pool: Pool::Vram,
        free_mb: Some(1_000),
        state: autoconfig::state(),
        on_gpu: true,
    };
    hold_vision("server-a", g12b.clone(), Hold::Pair(refusal));
    hold_vision("server-a", e2b.clone(), Hold::UntilUnload);
    // No newer reading: both hold.
    assert_eq!(
        vision_held("server-a", None),
        vec![g12b.clone(), e2b.clone()]
    );
    let room = |vram: u64| {
        Some((
            Room {
                free_vram_mb: Some(vram),
                free_ram_mb: 0,
                cpu_busy_pct: Some(10),
                on_battery: false,
                unified: false,
            },
            unix_ms() + 1_000,
        ))
    };
    let own = autoconfig::own_use().vram_free_mb.unwrap_or(0);
    assert_eq!(
        vision_held("server-a", room(1_000 + HEADROOM_MB - 1 - own)),
        vec![g12b.clone(), e2b.clone()]
    );
    // The pool the vision launch was sized from has room again.
    assert_eq!(
        vision_held("server-a", room(1_000 + HEADROOM_MB - own)),
        vec![e2b.clone()]
    );
    // Another server holds nothing, and its first hold replaces these.
    assert_eq!(vision_held("server-b", None), Vec::<PathBuf>::new());
    hold_vision("server-b", e2b.clone(), Hold::UntilUnload);
    assert_eq!(vision_held("server-b", None), vec![e2b.clone()]);
    assert_eq!(vision_held("server-a", None), Vec::<PathBuf>::new());
    *VISION_HOLDS.lock().unwrap() = None;
}

#[test]
fn a_failed_start_sheds_its_projector_before_its_drafter() {
    let both = LaunchArgs {
        draft: Some(Box::new(super::super::local_spec::DraftArgs {
            kind: ld::DraftKind::Mtp,
            model: Some(PathBuf::from("/home/user/models/drafters/heads.gguf")),
            on_gpu: true,
            flags: Default::default(),
        })),
        projector: Some(Box::new(autoconfig::ProjectorArgs {
            file: PathBuf::from("/home/user/models/mmproj.gguf"),
            mb: 1_083,
            off_gpu_flag: true,
        })),
        ..gpu_launch()
    };
    let mut l = both.clone();
    assert_eq!(shed(&mut l, false), Some(Shed::Projector { oom: false }));
    assert!(l.projector.is_none() && l.draft.is_some());
    assert_eq!(shed(&mut l, false), Some(Shed::Draft));
    assert_eq!(l, gpu_launch());
    assert_eq!(shed(&mut l, false), None);
    // Out of memory sheds the projector too, then leaves the pair to
    // its own back-off.
    let mut l = both;
    assert_eq!(shed(&mut l, true), Some(Shed::Projector { oom: true }));
    assert_eq!(shed(&mut l, true), None);
    assert!(l.draft.is_some());
}

#[test]
fn only_running_out_of_memory_steps_down_and_only_once() {
    use super::super::local_swap::StandIn;
    let m = |id: &str| nyx_core::local_setup::model_by_id(id).unwrap();
    let file = |id: &str| PathBuf::from("/home/user/models").join(m(id).file);
    let (g26, e4b, e2b) = (
        "gemma-4-26b-a4b-it-abliterated-q4_k",
        "gemma-4-e4b-it-abliterated-q4_k",
        "gemma-4-e2b-it-abliterated-q4_k",
    );
    let disk: Vec<_> = [g26, e4b, e2b].iter().map(|id| (m(id), file(id))).collect();
    // Out of memory steps once; a second one ends the walk.
    let drafted = LaunchArgs {
        draft: Some(Box::new(super::super::local_spec::DraftArgs {
            kind: ld::DraftKind::Mtp,
            model: Some(PathBuf::from("/home/user/models/drafters/heads.gguf")),
            on_gpu: true,
            flags: Default::default(),
        })),
        ..gpu_launch()
    };
    let oom = oom_error(&drafted, "");
    assert_eq!(
        next_step(&oom, &file(g26), &disk, false),
        Some((file(e4b), StandIn::OutOfMemory))
    );
    assert_eq!(next_step(&oom, &file(e4b), &disk, true), None);
    assert_eq!(
        next_step(&oom, &file(e2b), &disk, false),
        None,
        "nothing smaller on disk"
    );
    // Any other failed start stays on the pick: a drafter that doesn't fit
    // never reaches the walk, since the model then starts alone.
    for err in [
        "local model server stopped before it was ready",
        "there isn't room for the model and its draft model together",
    ] {
        assert_eq!(next_step(err, &file(g26), &disk, false), None, "{err}");
    }
}

#[test]
fn a_stand_in_is_labelled_smaller_only_when_it_is_smaller_than_the_pick() {
    use super::super::local_swap::StandIn;
    let m = |id: &str| nyx_core::local_setup::model_by_id(id).unwrap();
    let file = |id: &str| PathBuf::from("/home/user/models").join(m(id).file);
    let (moe, mid, small) = (
        "gemma-4-26b-a4b-it-abliterated-q4_k",
        "gemma-4-e4b-it-abliterated-q4_k",
        "gemma-4-e2b-it-abliterated-q4_k",
    );
    let perf = Some(StandIn::Performance);
    let tight = Some(StandIn::Tight);
    assert_eq!(stand_in_label(&file(small), &file(mid), None, tight), tight);
    // A refused step up that lands on the pick runs the pick.
    assert_eq!(stand_in_label(&file(mid), &file(mid), perf, tight), None);
    assert_eq!(
        stand_in_label(&file(mid), &file(mid), perf, Some(StandIn::OutOfMemory)),
        None
    );
    // One still bigger than the pick is still the step up.
    assert_eq!(stand_in_label(&file(moe), &file(small), perf, tight), perf);
    assert_eq!(stand_in_label(&file(small), &file(mid), perf, None), perf);
}

#[test]
fn the_out_of_memory_error_says_whether_the_drafter_was_loaded() {
    let drafted = LaunchArgs {
        draft: Some(Box::new(super::super::local_spec::DraftArgs {
            kind: ld::DraftKind::Mtp,
            model: Some(PathBuf::from("/home/user/models/drafters/heads.gguf")),
            on_gpu: true,
            flags: Default::default(),
        })),
        ..gpu_launch()
    };
    let try_e4b = " Try Gemma 4 E4B in Settings → Local model.";
    assert_eq!(
        oom_error(&drafted, try_e4b),
        "the local model ran out of memory with its draft model. Try Gemma 4 E4B in Settings → Local model."
    );
    assert_eq!(
        oom_error(&gpu_launch(), ""),
        "the local model ran out of memory even with fewer GPU layers."
    );
}

#[test]
fn a_start_waits_for_the_drafter_file_too() {
    let dir = std::env::temp_dir().join(format!("gh-load-bytes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let model = dir.join("model.gguf");
    let heads = dir.join("heads.gguf");
    std::fs::write(&model, [0u8; 3]).unwrap();
    std::fs::write(&heads, [0u8; 5]).unwrap();
    let with = |model: Option<PathBuf>| LaunchArgs {
        draft: Some(Box::new(super::super::local_spec::DraftArgs {
            kind: ld::DraftKind::Mtp,
            model,
            on_gpu: true,
            flags: Default::default(),
        })),
        ..gpu_launch()
    };
    assert_eq!(load_bytes(&model, None), 3);
    assert_eq!(load_bytes(&model, Some(&gpu_launch())), 3);
    assert_eq!(load_bytes(&model, Some(&with(Some(heads.clone())))), 8);
    assert_eq!(
        load_bytes(&model, Some(&with(None))),
        3,
        "heads inside the model"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_cpu_retry_leaves_every_gpu_out() {
    let m = Path::new("/m.gguf");
    let cpu = autoconfig::on_cpu(&gpu_launch());
    let a = spawn_args(m, "127.0.0.1", 4711, Some(&cpu), false);
    assert!(a.windows(2).any(|w| w == ["-ngl", "0"]));
    assert!(a.windows(2).any(|w| w == ["--device", "none"]));
    assert!(!a
        .iter()
        .any(|x| x == "--tensor-split" || x == "--n-cpu-moe"));
    // The one-shot defaults get the same flags.
    let bare = spawn_args(m, "127.0.0.1", 4711, None, true);
    assert!(bare.ends_with(&CPU_ONLY_ARGS.map(String::from)));
    // A normal GPU start is unchanged.
    let gpu = spawn_args(m, "127.0.0.1", 4711, Some(&gpu_launch()), false);
    assert!(!gpu.iter().any(|x| x == "--device"));
    assert!(!spawn_args(m, "127.0.0.1", 4711, None, false)
        .iter()
        .any(|x| x == "--device"));
}

#[test]
fn llama_command_passes_api_key_only_in_child_environment() {
    let launch = LaunchArgs {
        backend: nyx_core::local_profile::Backend::Cpu,
        fit: false,
        placement: autoconfig::Placement::Cpu,
        ngl: 0,
        all_layers: 1,
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: None,
        fallback_offload: None,
        ctx: 4096,
        kv: autoconfig::KvType::Q8,
        threads: 2,
        cpu_threads: 2,
        threads_batch: None,
        flash_attn: false,
        load: Default::default(),
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: None,
        cpu_only: false,
        run: Default::default(),
        projector: None,
        batch: None,
    };
    for args in [
        llama_args(Path::new("/m.gguf"), "127.0.0.1", 4711),
        llama_args_with_launch(Path::new("/m.gguf"), "127.0.0.1", 4711, &launch),
    ] {
        let cmd = llama_command(Path::new(llama_server_name()), &args, "fake-local-token");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert!(!args.iter().any(|a| a.contains("fake-local-token")));
        assert!(
            !args
                .iter()
                .any(|a| *a == "--api-key" || a.starts_with("--api-key=")),
            "{args:?}"
        );
        assert!(args.windows(2).any(|w| w == ["--host", "127.0.0.1"]));
        assert!(args.windows(2).any(|w| w == ["--port", "4711"]));
        let key = cmd
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new("LLAMA_API_KEY"))
            .and_then(|(_, v)| v);
        assert_eq!(key, Some(std::ffi::OsStr::new("fake-local-token")));
    }
}

#[test]
fn llama_args_with_perf_include_gpu_defaults() {
    let perf = super::super::local_perf::defaults_for(&nyx_core::local_setup::Hardware {
        gpu: "AMD Radeon RX 9070 XT".into(),
        vram_mb: 16_384,
        ram_mb: 32_768,
        free_disk_mb: 100_000,
        disk_kind: nyx_core::local_profile::DiskKind::Unknown,
        ram_speed_mhz: None,
    });
    let dir = crate::harness::test_dir("perf-gguf-layers");
    std::fs::create_dir_all(&dir).unwrap();
    let model = dir.join("m.gguf");
    std::fs::write(&model, crate::route::local_autoconfig::tests::tiny_gguf()).unwrap();
    let args = llama_args_with_perf(&model, "127.0.0.1", 9, &perf);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(args.windows(2).any(|w| w == ["-ngl", "17"]));
    assert!(args.windows(2).any(|w| w == ["-c", "16384"]));
    assert!(args.windows(2).any(|w| w == ["--flash-attn", "on"]));
}

#[test]
fn s4_ac4_rocm_table_emits_token_embd_cpu_override_and_windows_env() {
    let launch = LaunchArgs {
        backend: nyx_core::local_profile::Backend::Rocm,
        fit: true,
        placement: autoconfig::Placement::Split,
        ngl: 31,
        all_layers: 31,
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: Some(12_000),
        fallback_offload: Some((31, Some(10))),
        ctx: 16_384,
        kv: autoconfig::KvType::Q8,
        threads: 8,
        cpu_threads: 8,
        threads_batch: None,
        flash_attn: true,
        load: super::super::local_load::LoadMode::Locked,
        ple: Some(std::path::PathBuf::from("/m-ple.gguf")),
        rocm_table: true,
        device: None,
        tensor_split: None,
        draft: None,
        cpu_only: false,
        run: Default::default(),
        projector: None,
        batch: None,
    };
    let args = llama_args_with_launch(Path::new("/m.gguf"), "127.0.0.1", 8080, &launch);
    assert!(
        args.windows(2)
            .any(|w| w == ["-ot", "per_layer_token_embd=CPU"]),
        "missing -ot per_layer_token_embd=CPU in {args:?}"
    );
    assert!(!args.iter().any(|a| a == "mmap+mlock"));

    let mut win_cmd = Command::new("llama-server");
    apply_launch_env(&mut win_cmd, Some(&launch), true);
    let win_envs: Vec<(String, String)> = win_cmd
        .get_envs()
        .filter_map(|(k, v)| {
            Some((
                k.to_string_lossy().into_owned(),
                v?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    assert_eq!(
        win_envs,
        vec![
            ("GGML_CUDA_NO_PINNED".to_string(), "1".to_string()),
            ("LLAMA_MMAP_RANDOM".to_string(), "1".to_string()),
        ]
    );

    let mut linux_cmd = Command::new("llama-server");
    apply_launch_env(&mut linux_cmd, Some(&launch), false);
    assert_eq!(linux_cmd.get_envs().count(), 0);
}

#[test]
fn spawn_rejects_wrong_binary_name_and_non_loopback() {
    let dir = std::env::temp_dir().join(format!("gh-sidecar-name-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let evil = dir.join("not-llama");
    std::fs::write(&evil, b"x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut p = std::fs::metadata(&evil).unwrap().permissions();
        p.set_mode(0o755);
        std::fs::set_permissions(&evil, p).unwrap();
    }
    let err = spawn_llama(
        &evil,
        Path::new("/m.gguf"),
        "127.0.0.1",
        9,
        "tok",
        None,
        false,
        true,
    )
    .unwrap_err();
    assert!(err.contains("must be named"), "{err}");
    let named = dir.join(llama_server_name());
    std::fs::write(&named, b"x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut p = std::fs::metadata(&named).unwrap().permissions();
        p.set_mode(0o755);
        std::fs::set_permissions(&named, p).unwrap();
    }
    let err = spawn_llama(
        &named,
        Path::new("/m.gguf"),
        "0.0.0.0",
        9,
        "tok",
        None,
        false,
        true,
    )
    .unwrap_err();
    assert!(err.contains("loopback"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn free_port_is_on_loopback_only() {
    let port = free_loopback_port().expect("port");
    assert!(port > 0);
    assert!(is_loopback_host("127.0.0.1"));
    assert!(!is_loopback_host("0.0.0.0"));
    assert!(!is_loopback_host("192.168.1.1"));
}

#[test]
fn fake_server_health_and_chat_contract() {
    let fake = FakeServer::start(None);
    assert!(health_ok(
        &fake.host,
        fake.port,
        &fake.token,
        Duration::from_secs(2)
    ));
    assert!(!health_ok(
        &fake.host,
        fake.port,
        "wrong",
        Duration::from_secs(1)
    ));
    let rt = super::super::local_http::HttpLocalRuntime::new(fake.base_url(), fake.token.clone());
    let v = rt
        .classify("hello", &["routine", "sensitive"])
        .expect("classify");
    assert_eq!(v["label"], "routine");
    assert_eq!(v["score"], 0.91);
    let s = rt.summarize("long text", 40).expect("summarize");
    assert_eq!(s["summary"], "fake summary");
    let mut deltas = String::new();
    let chat = rt
        .chat_stream(
            &[super::super::local::ChatMessage {
                role: "user".into(),
                content: "hi".into(),
            }],
            &mut |d| deltas.push_str(d),
        )
        .expect("chat");
    assert!(!chat.is_empty());
    assert!(!deltas.is_empty());
    assert!(fake.completion_hits() >= 3);
}

#[test]
fn resolve_paths_needs_binary_and_gguf() {
    let dir = std::env::temp_dir().join(format!("gh-sidecar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    assert!(resolve_paths(&dir).is_none());
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();
    assert!(resolve_paths(&dir).is_none());
    std::fs::write(dir.join("models").join("a.gguf"), b"gguf").unwrap();
    // Same timestamp tick: the folder mtime does not move, so the earlier
    // "nothing here" answer would stand. Both files are on disk now.
    clear_paths_cache();
    let p = resolve_paths(&dir).expect("paths");
    assert!(p.binary.ends_with(llama_server_name()));
    assert!(p.model.ends_with("a.gguf"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolved_paths_are_reused_until_a_folder_or_file_they_came_from_changes() {
    let dir = crate::harness::test_dir("sidecar-paths-cache");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();
    std::fs::write(dir.join("models").join("a.gguf"), b"gguf").unwrap();
    let first = resolve_paths(&dir).expect("paths");
    assert_eq!(resolve_paths(&dir), Some(first.clone()));
    assert_eq!(paths_stamp(&dir), paths_stamp(&dir), "nothing changed");
    // Swapping the model file changes the folder: the new file is found.
    std::fs::remove_file(dir.join("models").join("a.gguf")).unwrap();
    std::fs::write(dir.join("models").join("b.gguf"), b"gguf").unwrap();
    let next = resolve_paths(&dir).expect("paths");
    assert!(next.model.ends_with("b.gguf"), "{:?}", next.model);
    // The added files live in a Settings file it reads, so it counts too.
    let before = paths_stamp(&dir);
    std::fs::write(dir.join("local_ai.json"), r#"{"ownFiles":["/x.gguf"]}"#).unwrap();
    assert_ne!(paths_stamp(&dir), before);
}

#[test]
fn a_missing_engine_says_runtime_missing_instead_of_failing_blank() {
    let dir = std::env::temp_dir().join(format!("gh-sidecar-rt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("models").join("a.gguf"), b"gguf").unwrap();
    // PATH comes back even when an assert fails, or later shell tests break.
    struct RestorePath(Option<std::ffi::OsString>);
    impl Drop for RestorePath {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => unsafe { std::env::set_var("PATH", v) },
                None => unsafe { std::env::remove_var("PATH") },
            }
        }
    }
    let path = RestorePath(std::env::var_os("PATH"));
    unsafe { std::env::set_var("PATH", dir.join("empty")) };
    // No sidecar or start error left over from another test.
    stop_global();
    assert_eq!(runtime(&dir), Runtime::Missing);
    let err = acquire(&dir).map(drop).unwrap_err();
    assert_eq!(
        err,
        "Runtime missing: llama-server isn't installed. Turning on Local AI downloads it."
    );
    // The health log names it once, however often it's asked.
    let _ = acquire(&dir).map(drop);
    let logged: Vec<String> = health::read(&dir).into_iter().map(|e| e.event).collect();
    assert_eq!(logged, vec!["missing_binary".to_string()]);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();
    assert_eq!(runtime(&dir), Runtime::Ready);
    assert_eq!(runtime_label(&Runtime::Ready), "Runtime ready");
    std::fs::remove_file(dir.join("models").join("a.gguf")).unwrap();
    if user_models_dir().is_none_or(|d| first_gguf(&d).is_none()) {
        assert_eq!(runtime(&dir), Runtime::NoModel);
    }
    drop(path);
    assert_eq!(
        runtime_label(&Runtime::Error("the local model ran out of memory".into())),
        "Error: the local model ran out of memory"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolve_paths_falls_back_to_path_after_config_bin() {
    let dir = std::env::temp_dir().join(format!("gh-sidecar-path-{}", std::process::id()));
    let path_dir = dir.join("pathbin");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::create_dir_all(&path_dir).unwrap();
    std::fs::write(dir.join("models").join("a.gguf"), b"gguf").unwrap();
    // PATH comes back even when an assert fails, or later tests break.
    struct RestorePath(Option<std::ffi::OsString>);
    impl Drop for RestorePath {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => unsafe { std::env::set_var("PATH", v) },
                None => unsafe { std::env::remove_var("PATH") },
            }
        }
    }
    let _path = RestorePath(std::env::var_os("PATH"));
    unsafe { std::env::set_var("PATH", &path_dir) };
    // An engine on PATH that doesn't say its build is skipped.
    let engine = path_dir.join(llama_server_name());
    std::fs::write(&engine, b"x").unwrap();
    clear_paths_cache();
    assert!(resolve_paths(&dir).is_none());
    let (skipped, why) = nyx_core::runtime_download::refused_engine().expect("refused");
    assert_eq!(skipped, engine);
    assert_eq!(
        why,
        "This llama.cpp build doesn't say its version; the app needs b11996 or newer for safe model loading."
    );
    // One that says b12963 is used.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(
            &engine,
            "#!/bin/sh\necho 'version: 1 (build 12963, commit abc)' >&2\n",
        )
        .unwrap();
        std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        clear_paths_cache();
        let p = resolve_paths(&dir).expect("paths");
        assert_eq!(p.binary, engine);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_binary_error_mentions_get_engine() {
    let paths = SidecarPaths {
        binary: PathBuf::from("/no/such/llama-server"),
        model: PathBuf::from("/m.gguf"),
    };
    let err = start(&paths).unwrap_err();
    assert!(
        err.contains("Get engine"),
        "missing binary should name Settings action: {err}"
    );
}

#[test]
fn resolve_paths_prefers_model_download_installed_json() {
    let dir = std::env::temp_dir().join(format!("gh-sidecar-inst-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();
    let gguf = dir.join("models").join("picked.gguf");
    std::fs::write(&gguf, b"1234567890").unwrap(); // 10 bytes
    std::fs::write(
        dir.join("models").join("installed.json"),
        r#"{"id":"qwen","file":"picked.gguf","sha256":"abc","bytes":10}"#,
    )
    .unwrap();
    std::fs::write(dir.join("models").join("other.gguf"), b"other").unwrap();
    let p = resolve_paths(&dir).expect("paths");
    assert!(p.model.ends_with("picked.gguf"), "{}", p.model.display());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_added_model_file_loads_when_it_is_the_only_one_or_scores_best() {
    let dir = std::env::temp_dir().join(format!("gh-sidecar-own-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    let own = dir.join("mine.gguf");
    std::fs::write(&own, b"gguf").unwrap();
    let added = |files: &[&std::path::Path]| {
        let list: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
        std::fs::write(
            dir.join("local_ai.json"),
            serde_json::json!({ "ownFiles": list }).to_string(),
        )
        .unwrap();
        resolve_model_file(&dir)
    };
    // A file that's gone or a projector is skipped; the next one loads.
    let gone = dir.join("gone.gguf");
    let projector = dir.join("mmproj-x.gguf");
    std::fs::write(&projector, b"gguf").unwrap();
    assert_eq!(added(&[&gone, &projector, &own]), Some(own.clone()));
    // An old Settings pick is no longer read.
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({ "localModel": { "selected": own.display().to_string() } }).to_string(),
    )
    .unwrap();
    assert_ne!(resolve_model_file(&dir), Some(own.clone()));
    // A tiny added file can beat a slower catalog download on merit.
    // Hermes is capable but slower than E2B on catalog tok/s estimates.
    let slow = nyx_core::local_setup::model_by_id("hermes-4.3-36b-heretic-i1-iq4_xs")
        .expect("slower catalog model");
    let fast = nyx_core::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k")
        .expect("fast capable catalog model");
    let slow_path = models.join(slow.file);
    std::fs::write(&slow_path, vec![0u8; 64]).unwrap();
    std::fs::write(
        models.join("installed.json"),
        serde_json::json!({
            "id": slow.id,
            "file": slow.file,
            "sha256": "abc",
            "bytes": 64
        })
        .to_string(),
    )
    .unwrap();
    let own_fast = dir.join(fast.file);
    std::fs::write(&own_fast, vec![0u8; 32]).unwrap();
    assert_eq!(
        added(&[&own_fast]),
        Some(own_fast.clone()),
        "the faster added catalog file beats the slow download"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_start_waits_longer_for_a_bigger_model_file() {
    assert_eq!(health_timeout(0), Duration::from_secs(30));
    assert_eq!(health_timeout(16 << 30), Duration::from_secs(111));
    assert_eq!(health_timeout(100 << 30), Duration::from_secs(300));
}

#[test]
fn an_identical_plan_never_restarts_and_a_changed_one_relaunches_warm_when_both_fit() {
    let a = gpu_launch();
    let fits = |_: &LaunchArgs| true;
    let full = |_: &LaunchArgs| false;
    assert_eq!(
        relaunch_kind(Some(&a), Some(&a.clone()), full),
        Relaunch::Skip
    );
    assert_eq!(relaunch_kind(None, None, fits), Relaunch::Skip);
    let b = LaunchArgs {
        ctx: 4_096,
        ..gpu_launch()
    };
    assert_eq!(relaunch_kind(Some(&a), Some(&b), fits), Relaunch::Warm);
    assert_eq!(relaunch_kind(Some(&a), Some(&b), full), Relaunch::Cold);
    assert_eq!(relaunch_kind(Some(&a), None, fits), Relaunch::Cold);
}

#[test]
fn a_level_change_with_the_same_launch_keeps_the_model_loaded() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, unix_secs()));
    let pid = global_pid();
    local_gov::request_restart();
    assert!(local_gov::restart_due());
    tick_governor();
    assert_eq!(global_pid(), pid, "the same launch never restarts");
    assert!(!local_gov::restart_due());
    stop_global();
    local_gov::reset_for_test();
}

#[test]
fn a_request_counts_toward_the_server_it_was_admitted_to() {
    let side = idle_child_sidecar(600, unix_secs());
    let before = in_flight();
    let held = side.busy();
    assert_eq!(side.in_flight.load(Ordering::SeqCst), 1);
    assert_eq!(in_flight(), before + 1);
    assert_eq!(
        held.endpoint().map(|e| e.base_url.as_str()),
        Some("http://127.0.0.1:9")
    );
    drop(held);
    assert_eq!(side.in_flight.load(Ordering::SeqCst), 0);
}

/// Whether `pid` is a live process: there, and not a zombie waiting to
/// be reaped.
#[cfg(target_os = "linux")]
fn running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|st| !st.contains(") Z "))
}

/// The same answer where there is no `/proc`: `ps` prints the state
/// letters of a process that is there, and fails for one that is not.
#[cfg(all(unix, not(target_os = "linux")))]
fn running(pid: u32) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|out| {
            out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().starts_with('Z')
        })
}

#[cfg(target_os = "linux")]
#[test]
fn a_retired_server_stops_only_once_its_requests_are_done_or_the_deadline_passes() {
    let old = idle_child_sidecar(600, unix_secs());
    let pid = old.pid();
    let held = old.busy();
    drain(old, Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(300));
    assert!(running(pid), "a request still runs on it");
    drop(held);
    let until = Instant::now() + Duration::from_secs(5);
    while running(pid) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!running(pid), "stopped once its last request finished");

    let stuck = idle_child_sidecar(600, unix_secs());
    let pid = stuck.pid();
    let _held = stuck.busy();
    drain(stuck, Duration::from_millis(200));
    let until = Instant::now() + Duration::from_secs(5);
    while running(pid) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!running(pid), "cut at the deadline");
}

#[cfg(unix)]
#[test]
fn a_cold_start_never_holds_the_slot_so_a_stop_answers_at_once() {
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    let dir = crate::harness::test_dir("sidecar-slow-start");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join("llama-server");
    std::fs::write(&bin, "#!/bin/sh\nsleep 2\nexit 1\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("models").join("m.gguf"), tiny_gguf_bytes()).unwrap();
    let load_dir = dir.clone();
    let loading = std::thread::spawn(move || acquire(&load_dir).map(drop));
    // Wait for the cold start itself: a check that only sees the slot
    // locked for a moment also reads as Loading.
    let until = Instant::now() + Duration::from_secs(5);
    while !STARTING.load(Ordering::SeqCst) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(runtime(&dir), Runtime::Loading);
    let began = Instant::now();
    stop_global();
    assert_eq!(global_pid(), None);
    assert!(
        began.elapsed() < Duration::from_millis(500),
        "waited {:?} on a loading model",
        began.elapsed()
    );
    assert_eq!(
        loading.join().unwrap(),
        Err("local model server stopped before it was ready: it exited with code 1 (it didn't start on the CPU either)".into())
    );
    local_gov::reset_for_test();
    set_last_error(None);
}

#[cfg(target_os = "linux")]
#[test]
fn a_game_cuts_a_running_gpu_turn_at_once_and_says_why() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, unix_secs()));
    let pid = global_pid().unwrap();
    let turn = busy();
    local_gov::apply(nyx_core::local_governor::Level::Unload, "a game is running");
    let began = Instant::now();
    tick_governor();
    assert_eq!(global_pid(), None, "cut with a request still in flight");
    assert!(!running(pid));
    assert!(began.elapsed() < Duration::from_secs(2));
    assert_eq!(
        cut_reason(),
        Some("the on-device model stopped because a game started")
    );
    drop(turn);
    CUT_AT_MS.store(0, Ordering::SeqCst);
    local_gov::reset_for_test();
}

#[cfg(target_os = "linux")]
#[test]
fn a_game_cuts_a_cpu_only_turn_too_and_posts_a_notice() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    let mut side = idle_child_sidecar(600, unix_secs());
    side.bare_cpu = true;
    *global_slot().lock().unwrap() = Some(side);
    let pid = global_pid().unwrap();
    let turn = busy();
    local_gov::apply(nyx_core::local_governor::Level::Unload, "a game is running");
    tick_governor();
    assert_eq!(global_pid(), None, "the CPU server went too");
    assert!(!running(pid));
    assert_eq!(
        local_gov::notice().as_deref(),
        Some(super::super::local_game_reload::UNLOAD_NOTICE)
    );
    drop(turn);
    CUT_AT_MS.store(0, Ordering::SeqCst);
    local_gov::reset_for_test();
}

#[cfg(target_os = "linux")]
#[test]
fn a_cpu_server_stays_up_when_the_pause_is_not_for_a_game() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    let mut side = idle_child_sidecar(600, unix_secs());
    side.bare_cpu = true;
    *global_slot().lock().unwrap() = Some(side);
    let pid = global_pid().unwrap();
    let turn = busy();
    local_gov::apply(
        nyx_core::local_governor::Level::Unload,
        "the battery is low",
    );
    tick_governor();
    assert_eq!(global_pid(), Some(pid), "a request in flight is waited for");
    assert_eq!(local_gov::notice(), None);
    drop(turn);
    stop_global();
    local_gov::reset_for_test();
}

#[test]
fn the_reload_beside_a_game_loads_its_pick_on_the_cpu_only_when_nothing_runs() {
    let pick = PathBuf::from("/home/user/models/pick.gguf");
    *CO_RUN_PICK.lock().unwrap() = Some(pick.clone());
    assert!(matches!(
        co_run_plan(false),
        Plan::Load { model, stand_in: Some(super::super::local_swap::StandIn::Gaming) }
            if model == pick
    ));
    assert!(matches!(co_run_plan(true), Plan::Keep));
    *CO_RUN_PICK.lock().unwrap() = None;
    assert!(matches!(co_run_plan(false), Plan::Keep));
}

/// The engine is started with load flags its own `--help` lists, never with
/// the other spelling, which would stop it before it loads.
#[cfg(unix)]
#[test]
fn the_engine_starts_with_the_load_flags_its_help_lists() {
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    for (name, help, want, never) in [
        (
            "new",
            "-lm,   --load-mode MODE   loading mode\n          - dio: DirectIO",
            "--load-mode mmap+mlock",
            "--mlock",
        ),
        ("old", "--mlock   keep it in RAM", "--mlock", "--load-mode"),
        ("neither", "--threads N   threads", "--threads 2", "mlock"),
    ] {
        let dir = crate::harness::test_dir(&format!("sidecar-load-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        let (bin, model) = (dir.join("llama-server"), dir.join("m.gguf"));
        let seen = dir.join("args.txt");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --help ]; then cat <<'EOF'\n{help}\nEOF\nexit 0; fi\necho \"$@\" > {}\n",
                seen.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&model, tiny_gguf_bytes()).unwrap();
        let mut launch = crate::route::local_pair_fit::orch_launch(
            &nyx_core::gguf::read_meta(&model).unwrap(),
            4_096,
            autoconfig::KvType::Q8,
            Some(1),
        );
        launch.threads = 2;
        launch.load = super::super::local_load::LoadMode::Locked;
        assert!(spawn_and_wait_for_test(&bin, &model, Some(&launch), false));
        let args = std::fs::read_to_string(&seen).unwrap();
        assert!(args.contains(want), "{name}: {args}");
        assert!(!args.contains(never), "{name}: {args}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(unix)]
#[test]
fn while_a_game_holds_the_gpu_a_new_request_starts_the_model_on_the_cpu() {
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    let dir = crate::harness::test_dir("sidecar-game-cpu");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join("llama-server");
    let seen = dir.join("args.txt");
    std::fs::write(
        &bin,
        format!("#!/bin/sh\necho \"$@\" > {}\nexit 1\n", seen.display()),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("models").join("m.gguf"), tiny_gguf_bytes()).unwrap();
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, unix_secs()));
    let gpu_pid = global_pid().unwrap();
    local_gov::apply(
        nyx_core::local_governor::Level::Throttle,
        "a game is running",
    );
    assert!(acquire(&dir).is_err());
    assert!(!running(gpu_pid), "the server on the GPU stopped");
    let args = std::fs::read_to_string(&seen).unwrap();
    assert!(args.contains("--device none"), "started on the CPU: {args}");
    local_gov::reset_for_test();
    set_last_error(None);
}

#[cfg(unix)]
#[test]
fn background_work_never_starts_the_model_and_rides_on_one_already_loaded() {
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    let dir = crate::harness::test_dir("sidecar-background");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join("llama-server");
    let seen = dir.join("args.txt");
    std::fs::write(
        &bin,
        format!("#!/bin/sh\necho \"$@\" > {}\nexit 1\n", seen.display()),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("models").join("m.gguf"), tiny_gguf_bytes()).unwrap();
    let _on = crate::route::local::ForceOn::with(None);
    let _need =
        super::super::local_scale::NeedGuard::set(super::super::local_scale::Need::Background);
    let none = acquire_for_request(&dir).expect("no error, just no server");
    assert!(none.endpoint().is_none());
    drop(none);
    assert!(!seen.exists(), "no engine started");
    assert!(global_pid().is_none());
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(600, unix_secs()));
    let pid = global_pid().unwrap();
    let on = acquire_for_request(&dir).expect("the loaded model answers");
    assert!(on.endpoint().is_some());
    drop(on);
    assert_eq!(global_pid(), Some(pid), "the loaded model stayed");
    assert!(!seen.exists(), "still no engine started");
    stop_global();
    set_last_error(None);
}

#[cfg(unix)]
#[test]
fn a_death_names_its_reason_from_the_log_and_the_exit() {
    use std::os::unix::process::ExitStatusExt;
    let code = |c: i32| Some(std::process::ExitStatus::from_raw(c << 8));
    let signal = |s: i32| Some(std::process::ExitStatus::from_raw(s));
    assert_eq!(
        death_reason("llama_model_load: error loading model: unknown model architecture: 'gemma9'\n", code(1)).as_deref(),
        Some("this engine is too old for the model (llama_model_load: error loading model: unknown model architecture: 'gemma9'). Get engine in Settings → Local AI updates it")
    );
    assert_eq!(
        death_reason("main: couldn't bind HTTP server socket, hostname: 127.0.0.1, port: 8080\n", code(1)).as_deref(),
        Some("its port was taken (main: couldn't bind HTTP server socket, hostname: 127.0.0.1, port: 8080)")
    );
    assert_eq!(
        death_reason("error: invalid argument: --models-max\n", code(1)).as_deref(),
        Some("it refused how it was started (error: invalid argument: --models-max)")
    );
    // A backend names itself on a good start too: only its error counts.
    let rocm = "ggml_cuda_init: found 1 ROCm devices:\n  Device 0: AMD Radeon RX 9070 XT, gfx1201\nrocBLAS error: Cannot read TensileLibrary.dat for GPU arch gfx1201\n";
    assert_eq!(
        death_reason(rocm, signal(6)).as_deref(),
        Some("the ROCm GPU backend failed (rocBLAS error: Cannot read TensileLibrary.dat for GPU arch gfx1201)")
    );
    assert_eq!(
        death_reason(
            "ggml_vulkan: Found 1 Vulkan devices:\nload_tensors: loading model\n",
            signal(11)
        )
        .as_deref(),
        Some("the Vulkan GPU backend failed: it crashed (segmentation fault) (ggml_vulkan: Found 1 Vulkan devices:)")
    );
    assert_eq!(
        death_reason(
            "ggml_cuda_init: found 1 ROCm devices (Total VRAM: 16368 MiB):\n",
            code(1)
        )
        .as_deref(),
        Some("the ROCm GPU backend failed: it exited with code 1 (ggml_cuda_init: found 1 ROCm devices (Total VRAM: 16368 MiB):)")
    );
    assert_eq!(
        death_reason("ggml_cuda_init: found 1 CUDA devices:\n", None).as_deref(),
        Some("the CUDA GPU backend failed (ggml_cuda_init: found 1 CUDA devices:)")
    );
    assert_eq!(
        death_reason("gguf_init_from_file: invalid magic characters 'xxxx'\n", code(1)).as_deref(),
        Some("it couldn't load the model file (gguf_init_from_file: invalid magic characters 'xxxx')")
    );
    assert_eq!(
        death_reason(
            "ggml_vulkan: Device memory allocation of size 1 failed: ErrorOutOfDeviceMemory\n",
            code(1)
        )
        .as_deref(),
        Some("it ran out of memory loading the model")
    );
    assert_eq!(
        death_reason("", signal(4)).as_deref(),
        Some("it crashed: this processor lacks an instruction the engine was built for (illegal instruction)")
    );
    assert_eq!(
        death_reason("", code(3)).as_deref(),
        Some("it exited with code 3")
    );
    assert_eq!(death_reason("", None), None);
    let long = format!("{}\n", "x".repeat(200));
    assert_eq!(
        death_reason(&long, None),
        Some(format!("it exited (last log line: {}…)", "x".repeat(160)))
    );
}

#[test]
fn compiling_kernels_detection_handles_tensile_hiprtc_vulkan_and_completion() {
    assert!(log_says_compiling_kernels(
        "rocBLAS: loading TensileLibrary_lazy_gfx1201.dat\n"
    ));
    assert!(log_says_compiling_kernels(
        "hiprtc: compiling kernel gemm_f16\n"
    ));
    assert!(log_says_compiling_kernels(
        "ggml_vulkan: compiling shaders for device 0\n"
    ));
    assert!(!log_says_compiling_kernels(
        "error: failed to load TensileLibrary.dat\n"
    ));
    assert!(!log_says_compiling_kernels(
        "rocBLAS: loading TensileLibrary_lazy_gfx1201.dat\nmain: server is listening on http://127.0.0.1:8080\n"
    ));
    assert!(!log_says_compiling_kernels(""));
}

#[cfg(unix)]
#[test]
fn a_start_router_mode_stops_runs_the_model_alone_then_says_why() {
    use std::os::unix::fs::PermissionsExt;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    let dir = crate::harness::test_dir("sidecar-router-off");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join("llama-server");
    let seen = dir.join("args.txt");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --help ]; then echo '--models-preset PATH'; exit 0; fi\necho \"$@\" >> {}\necho 'error: invalid argument: --models-max' >&2\nexit 1\n",
            seen.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("models").join("m.gguf"), tiny_gguf_bytes()).unwrap();
    std::fs::write(
        dir.join("models").join("nomic-embed-text.gguf"),
        tiny_gguf_bytes(),
    )
    .unwrap();
    assert_eq!(
        acquire(&dir).err().as_deref(),
        Some("local model server stopped before it was ready: it refused how it was started (error: invalid argument: --models-max) (it didn't start on the CPU either)")
    );
    let starts = std::fs::read_to_string(&seen).unwrap();
    let starts: Vec<&str> = starts.lines().collect();
    assert_eq!(starts.len(), 3, "{starts:?}");
    assert!(starts[0].contains("--models-preset"), "{}", starts[0]);
    assert!(!starts[1].contains("--models-preset"), "{}", starts[1]);
    assert!(starts[2].contains("--device none"), "{}", starts[2]);
    local_gov::reset_for_test();
    set_last_error(None);
}

#[test]
fn select_launch_args_only_reports_embedding_model_when_router_mode_launches() {
    let dir = crate::harness::test_dir("sidecar-select-launch");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join(llama_server_name());
    std::fs::write(&bin, b"x").unwrap();
    let chat = dir.join("models").join("chat.gguf");
    let embed = dir.join("models").join("nomic-embed-text.gguf");
    std::fs::write(&chat, b"c").unwrap();
    std::fs::write(&embed, b"e").unwrap();

    let (args_off, routed_off, emb_off) = select_launch_args(
        &bin,
        &chat,
        "127.0.0.1",
        8080,
        None,
        false,
        false,
        "--models-preset PATH",
    );
    assert!(!routed_off);
    assert_eq!(emb_off, None);
    assert!(!args_off.iter().any(|a| a == "--models-preset"));

    let (args_on, routed_on, emb_on) = select_launch_args(
        &bin,
        &chat,
        "127.0.0.1",
        8080,
        None,
        false,
        true,
        "--models-preset PATH",
    );
    assert!(routed_on);
    let emb_on = emb_on.expect("an embeddings slot");
    assert_eq!(emb_on.id, "embed");
    assert!(emb_on.room.is_err(), "no room is promised without a plan");
    assert!(args_on.iter().any(|a| a == "--models-preset"));
    assert!(
        args_on.windows(2).any(|w| w == ["--models-max", "1"]),
        "without a proven first plan the real launch refuses co-load"
    );
    let ini = std::fs::read_to_string(bin.with_file_name("llama-models-preset.ini")).unwrap();
    assert!(ini
        .split_once("[embed]\n")
        .unwrap()
        .1
        .contains("n-gpu-layers = 0"));

    let (_, routed_no_flag, emb_no_flag) =
        select_launch_args(&bin, &chat, "127.0.0.1", 8080, None, false, true, "-m FILE");
    assert!(!routed_no_flag);
    assert_eq!(emb_no_flag, None);

    let _ = std::fs::remove_dir_all(&dir);
}

fn tiny_gguf_bytes() -> Vec<u8> {
    let mut gguf = Vec::new();
    gguf.extend_from_slice(b"GGUF");
    gguf.extend_from_slice(&3u32.to_le_bytes());
    gguf.extend_from_slice(&0u64.to_le_bytes());
    gguf.extend_from_slice(&1u64.to_le_bytes());
    gguf.extend_from_slice(&("general.architecture".len() as u64).to_le_bytes());
    gguf.extend_from_slice(b"general.architecture");
    gguf.extend_from_slice(&8u32.to_le_bytes());
    gguf.extend_from_slice(&("llama".len() as u64).to_le_bytes());
    gguf.extend_from_slice(b"llama");
    gguf
}

#[test]
fn embeddings_are_refused_with_the_reason_when_the_chat_model_leaves_no_room() {
    use super::super::local_resident::{Kind, Mem, Slice};
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let ask = || super::super::local_http::embed_local(&["hi".to_string()]);
    assert_eq!(ask(), Err("no resident local embedding model".to_string()));
    let mut side = idle_child_sidecar(600, unix_secs());
    side.embed = Some(EmbedSlot {
        id: "embed".into(),
        room: Err("it needs 900 MB and the chat model leaves 300 MB".into()),
    });
    *global_slot().lock().unwrap() = Some(side);
    assert_eq!(
        ask(),
        Err("it needs 900 MB and the chat model leaves 300 MB".to_string())
    );
    if let Some(side) = global_slot().lock().unwrap().as_mut() {
        side.embed = Some(EmbedSlot {
            id: "embed".into(),
            room: Ok(Slice {
                kind: Kind::Embeddings,
                mem: Mem::ram(900),
            }),
        });
    }
    assert_eq!(sidecar_embedding_endpoint().unwrap().2, "embed");
    stop_global();
}

#[test]
fn sidecar_base_url_brackets_ipv6_loopback() {
    let mut side = idle_child_sidecar(600, unix_secs());
    side.host = "::1".into();
    side.port = 8123;
    assert_eq!(side.base_url(), "http://[::1]:8123");
}

#[test]
fn pinned_vetted_template_adds_chat_template_file_flag_with_jinja() {
    let dir = std::env::temp_dir().join(format!("gh-sidecar-tpl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = nyx_core::local_setup::local_models()[0];
    let body = nyx_core::local_setup::vetted_template("chatml.jinja").unwrap();
    let sha: &'static str = nyx_core::model_download::sha256_hex(body.as_bytes()).leak();
    let pinned = nyx_core::local_setup::LocalModel {
        template_file: Some("chatml.jinja"),
        template_sha256: Some(sha),
        ..base
    };
    let args = llama_args_with_launch_for(
        Path::new("/models/pinned.gguf"),
        "127.0.0.1",
        8080,
        &gpu_launch(),
        Some(&pinned),
        &dir,
    )
    .unwrap();
    assert!(args.iter().any(|a| a == "--jinja"));
    let expected = dir
        .join("templates")
        .join("chatml.jinja")
        .display()
        .to_string();
    assert!(
        args.windows(2)
            .any(|w| w == ["--chat-template-file", expected.as_str()]),
        "{args:?}"
    );
    assert!(std::path::Path::new(&expected).is_file());

    let unpinned = nyx_core::local_setup::LocalModel {
        template_file: None,
        template_sha256: None,
        ..base
    };
    let args_plain = llama_args_with_launch_for(
        Path::new("/models/plain.gguf"),
        "127.0.0.1",
        8080,
        &gpu_launch(),
        Some(&unpinned),
        &dir,
    )
    .unwrap();
    assert!(!args_plain.iter().any(|a| a == "--chat-template-file"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn spawn_refuses_and_quarantines_hostile_non_catalog_gguf() {
    let dir = std::env::temp_dir().join(format!("gh-sidecar-hostile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join(llama_server_name());
    std::fs::write(&bin, b"x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut p = std::fs::metadata(&bin).unwrap().permissions();
        p.set_mode(0o755);
        std::fs::set_permissions(&bin, p).unwrap();
    }
    let mut gguf = Vec::new();
    gguf.extend_from_slice(b"GGUF");
    gguf.extend_from_slice(&3u32.to_le_bytes());
    gguf.extend_from_slice(&0u64.to_le_bytes());
    gguf.extend_from_slice(&1u64.to_le_bytes());
    gguf.extend_from_slice(&("general.architecture".len() as u64).to_le_bytes());
    gguf.extend_from_slice(b"general.architecture");
    gguf.extend_from_slice(&8u32.to_le_bytes());
    gguf.extend_from_slice(&("llama".len() as u64).to_le_bytes());
    gguf.extend_from_slice(b"llama");
    // Header ends at 69 bytes (mod 32 = 5); alignment padding allows 27.
    gguf.extend_from_slice(&[0xAB; 28]);
    let model = dir.join("evil-non-catalog.gguf");
    std::fs::write(&model, &gguf).unwrap();

    let err = spawn_llama(&bin, &model, "127.0.0.1", 8080, "tok", None, false, false).unwrap_err();
    assert_eq!(err, "Blocked: 28 bytes sit after the last tensor.");
    assert!(!model.exists());
    assert!(dir.join("quarantine/evil-non-catalog.gguf").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auto_switch_too_slow_activates_smaller_downloaded_model_only_when_enabled() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!(
        "gh-auto-switch-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();

    let big =
        nyx_core::local_setup::model_by_id("gemma-4-26b-a4b-it-abliterated-q4_k").expect("26b");
    let small = nyx_core::local_setup::model_by_id("gemma-4-e4b-it-abliterated-q4_k").expect("e4b");
    let big_path = nyx_core::model_download::final_path(&models, big);
    let small_path = nyx_core::model_download::final_path(&models, small);
    std::fs::write(&big_path, b"big").unwrap();
    std::fs::write(&small_path, b"small").unwrap();
    nyx_core::model_download::activate(&models, big).unwrap();

    set_auto_switch_too_slow(false);
    assert!(maybe_auto_switch_too_slow(&dir, &big_path, 1.5).is_none());

    set_auto_switch_too_slow(true);
    assert!(maybe_auto_switch_too_slow(&dir, &big_path, 2.5).is_none());
    let switched = maybe_auto_switch_too_slow(&dir, &big_path, 1.5)
        .expect("should switch when enabled and < 2.0 tok/s");
    assert_eq!(switched.id, small.id);
    let active = nyx_core::model_download::installed(&models).unwrap();
    assert_eq!(active.id, small.id);

    set_auto_switch_too_slow(false);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn user_models_dir_prefers_nyxagent_and_falls_back_to_legacy_grokhub() {
    let root = crate::harness::test_dir("user-models-dir");
    let new_dir = root.join("NyxAgent").join("models");
    let legacy_dir = root.join("GrokHub").join("models");

    assert_eq!(user_models_dir_in(&root), new_dir);

    std::fs::create_dir_all(&legacy_dir).unwrap();
    assert_eq!(user_models_dir_in(&root), legacy_dir);

    std::fs::create_dir_all(&new_dir).unwrap();
    assert_eq!(user_models_dir_in(&root), new_dir);
}

#[test]
fn warming_guard_resets_on_panic_and_failed_co_run_reports_failure() {
    let _gov = super::local_gov::test_lock();
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    super::local_gov::reset_for_test();
    let _ = take_co_run_failed();

    assert!(!WARMING.swap(true, Ordering::SeqCst));
    let dir = crate::harness::test_dir("sidecar-warming-guard");
    let model = dir.join("models").join("tiny.gguf");
    assert!(
        !reload_beside_game(&dir, model.clone(), SidecarHolder::Chat),
        "must refuse when WARMING is already held"
    );

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = WarmingGuard;
        panic!("simulated panic while warming");
    }));
    assert!(res.is_err());
    assert!(
        !WARMING.load(Ordering::SeqCst),
        "WarmingGuard must reset WARMING on panic"
    );

    assert!(reload_beside_game(&dir, model, SidecarHolder::Chat));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while WARMING.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!WARMING.load(Ordering::SeqCst));
    assert!(take_co_run_failed());
    assert!(!take_co_run_failed());
    assert!(CO_RUN_PICK.lock().unwrap().is_none());
    super::local_gov::reset_for_test();
}

#[test]
fn user_models_dir_isolates_across_crate_boundaries_when_config_or_models_overridden() {
    let home = PathBuf::from("/real-home");
    let custom_cfg = nyx_core::test_support::shell::tmp_dir("isolated-cfg");
    let custom_models = nyx_core::test_support::shell::tmp_dir("isolated-models");

    // Cross-crate calls have is_test == false: overriding GROKHUB_CONFIG / NYX_CONFIG
    // must still isolate model discovery from host ~/nyx/models.
    assert_eq!(
        user_models_dir_with(false, false, Some(&custom_cfg), None, Some(&home)),
        None
    );
    // Pinned to a test's own folder: isolated too. A turn pinned to the
    // app's own folder is `pinned_elsewhere == false` and still finds it.
    assert_eq!(
        user_models_dir_with(false, true, None, None, Some(&home)),
        None
    );
    // Explicit NYX_MODELS_DIR wins even in tests or with config overrides.
    assert_eq!(
        user_models_dir_with(
            true,
            true,
            Some(&custom_cfg),
            Some(&custom_models),
            Some(&home)
        ),
        Some(custom_models.clone())
    );
    // Unpinned production without overrides still discovers ~/nyx/models (or ~/grokhub/models).
    assert_eq!(
        user_models_dir_with(false, false, None, None, Some(&home)),
        Some(home.join(nyx_core::brand::INTERNAL_ID).join("models"))
    );
}

#[test]
fn unified_ladder_selection_and_loading_note_share_one_path() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = crate::harness::test_dir("sidecar-unified-ladder");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();

    let light = nyx_core::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
    let standard = nyx_core::local_setup::model_by_id("gemma-4-e4b-it-abliterated-q4_k").unwrap();
    let coding =
        nyx_core::local_setup::model_by_id("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m")
            .unwrap();
    let light_path = nyx_core::model_download::final_path(&models, light);
    let standard_path = nyx_core::model_download::final_path(&models, standard);
    let coding_path = nyx_core::model_download::final_path(&models, coding);
    std::fs::write(&light_path, b"light").unwrap();
    std::fs::write(&standard_path, b"standard").unwrap();
    std::fs::write(&coding_path, b"coding").unwrap();
    nyx_core::model_download::activate(&models, standard).unwrap();
    clear_paths_cache();

    // Plant running Light sidecar so will_start_or_switch_for & swap_plan_for can inspect it.
    let mut planted = idle_child_sidecar(600, unix_secs());
    planted.model = light_path.clone();
    *global_slot().lock().unwrap() = Some(planted);
    LAST_SWAP_SECS.store(unix_secs(), Ordering::SeqCst);

    // Asking for Light keeps Light (no switch).
    assert!(!will_start_or_switch_for(&dir, Some(light.id)));
    // Asking for Standard (local_ladder escalation) triggers immediate switch even inside cooldown/QUIET_SECS!
    assert!(will_start_or_switch_for(&dir, Some(standard.id)));

    // Refusal check: under CodingOnlyGuard with no coding model selected/allowed vs NonCodingOnlyGuard
    // when running is coding and no non-coding model is on disk.
    {
        let mut slot = global_slot().lock().unwrap();
        slot.as_mut().unwrap().model = coding_path.clone();
    }
    {
        let _nc = super::super::local_swap::NonCodingOnlyGuard::arm(true);
        // Non-coding models exist on disk, so Chat switches off coding to Standard (not blocked).
        assert!(will_start_or_switch_for(&dir, Some(standard.id)));
        // When only a coding file is on disk, acquire_for_request_model refuses to serve Chat on it.
        std::fs::remove_file(&light_path).unwrap();
        std::fs::remove_file(&standard_path).unwrap();
        clear_paths_cache();
        let _on = crate::route::local::ForceOn::with(None);
        let err = acquire_for_request_model(&dir, None, false)
            .err()
            .expect("must refuse coding model under NonCodingOnlyGuard");
        assert!(err.contains("non-coding"), "unexpected error: {err}");
    }

    stop_global();
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_idle_timer_steps_a_warm_big_model_back_to_the_light_one_after_its_grace_window() {
    use super::super::light_start as ls;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let _turns = ls::TURN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = crate::harness::test_dir("sidecar-swap-back");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();
    let light = nyx_core::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
    let big = nyx_core::local_setup::model_by_id("gemma-4-e4b-it-abliterated-q4_k").unwrap();
    let light_path = nyx_core::model_download::final_path(&models, light);
    let big_path = nyx_core::model_download::final_path(&models, big);
    std::fs::write(&light_path, b"light").unwrap();
    std::fs::write(&big_path, b"big").unwrap();
    nyx_core::model_download::activate(&models, big).unwrap();
    clear_paths_cache();
    let _on = crate::route::local::ForceOn::with(None);

    ls::reset_turns();
    ls::remember(ls::Start {
        class: ls::TaskClass::Coding,
        tier: ls::Tier::Heavy,
        pressure: ls::Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 1,
        structural_coding: true,
    });
    let mut planted = idle_child_sidecar(600, unix_secs());
    planted.model = big_path.clone();
    *global_slot().lock().unwrap() = Some(planted);
    LAST_SWAP_SECS.store(0, Ordering::SeqCst);

    LAST_REPLY_DONE_MS.store(unix_ms().saturating_sub(10_000), Ordering::SeqCst);
    tick_swap_back(&dir);
    assert_eq!(
        global_slot()
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.model.clone()),
        Some(big_path.clone()),
        "ten seconds after the reply the big model stays"
    );

    LAST_REPLY_DONE_MS.store(unix_ms().saturating_sub(3_600_000), Ordering::SeqCst);
    set_quiet_hours(true);
    tick_swap_back(&dir);
    assert_eq!(
        global_slot()
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.model.clone()),
        Some(big_path.clone()),
        "inside quiet hours the swap-back never loads the light model"
    );
    set_quiet_hours(false);
    tick_swap_back(&dir);
    assert!(
        global_slot().lock().unwrap().is_none(),
        "an hour after the reply the big model is stopped for the light one"
    );

    ls::reset_turns();
    stop_global();
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quiet_hours_unload_an_idle_warm_model() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    LAST_DONE_SECS.store(0, Ordering::SeqCst);
    LAST_NEEDED_SECS.store(0, Ordering::SeqCst);
    let long_ago = unix_secs().saturating_sub(3_600);
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(100_000, long_ago));

    set_quiet_hours(false);
    tick_quiet_unload();
    assert!(
        global_slot().lock().unwrap().is_some(),
        "outside quiet hours the idle model stays (its own idle timer is 100000 s)"
    );

    set_quiet_hours(true);
    *global_slot().lock().unwrap() = Some(idle_child_sidecar(100_000, unix_secs()));
    tick_quiet_unload();
    assert!(
        global_slot().lock().unwrap().is_some(),
        "a model used just now stays through the base grace window"
    );

    *global_slot().lock().unwrap() = Some(idle_child_sidecar(100_000, long_ago));
    tick_quiet_unload();
    assert!(
        global_slot().lock().unwrap().is_none(),
        "an hour idle inside quiet hours unloads it"
    );

    set_quiet_hours(false);
    stop_global();
}

#[test]
fn a_triage_asks_only_a_warm_idle_server_and_never_loads_one() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = crate::harness::test_dir("triage-endpoint");
    assert!(idle_endpoint().is_none(), "nothing is loaded");
    assert_eq!(
        super::super::local_triage::triage(&dir, "a long message"),
        None
    );
    assert!(
        global_slot().lock().unwrap().is_none(),
        "triage never loads a model"
    );

    let planted = idle_child_sidecar(600, unix_secs());
    let model = planted.model.clone();
    let token = planted.token.clone();
    *global_slot().lock().unwrap() = Some(planted);
    let (url, tok, m) = idle_endpoint().expect("a warm idle server");
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert_eq!((tok, m), (token, model));

    let _busy = global_slot().lock().unwrap().as_ref().unwrap().busy();
    assert!(idle_endpoint().is_none(), "a request is running");
    drop(_busy);

    stop_global();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preferred_model_pins_home_and_resolves_a_path_on_disk() {
    let dir = crate::harness::test_dir("preferred-home");
    assert!(!preferred_set(&dir));
    assert!(!home_forced(&dir));

    let model = dir.join("pinned.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({
            "preferredModel": model.to_string_lossy(),
            "ownFiles": [model.to_string_lossy()],
        })
        .to_string(),
    )
    .unwrap();

    assert_eq!(
        preferred_model(&dir).as_deref(),
        Some(model.to_string_lossy().as_ref())
    );
    assert!(preferred_set(&dir));
    assert!(home_forced(&dir));
    assert_eq!(
        resolve_preferred_file(&dir).as_deref(),
        Some(model.as_path())
    );
    assert_eq!(find_model(&dir).as_deref(), Some(model.as_path()));

    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({ "preferredModel": "" }).to_string(),
    )
    .unwrap();
    assert!(!preferred_set(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_persisted_cut_catalog_selection_still_loads_by_file() {
    // AC-5: installed.json still names a curated-out id; the GGUF on disk
    // remains the Auto home path even though model_by_id returns None.
    let dir = crate::harness::test_dir("cut-catalog-installed-file");
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    let id = "gemma-4-12b-it-abliterated-q4_k";
    let file = "gemma-4-12B-it-abliterated-Q4_K.gguf";
    let bytes = 64u64;
    let path = models.join(file);
    std::fs::write(&path, vec![9u8; bytes as usize]).unwrap();
    assert!(nyx_core::local_setup::model_by_id(id).is_none());
    std::fs::write(
        models.join(nyx_core::model_download::INSTALLED_FILE),
        serde_json::json!({
            "id": id,
            "file": file,
            "sha256": "cut-row-sha",
            "bytes": bytes,
        })
        .to_string(),
    )
    .unwrap();
    clear_paths_cache();
    let loaded = nyx_core::model_download::installed(&models).expect("cut-row install");
    assert_eq!(loaded.id, id);
    assert_eq!(loaded.file, file);
    assert_eq!(loaded.bytes, bytes);
    assert_eq!(find_model(&dir).as_deref(), Some(path.as_path()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switching_preferred_model_retires_old_and_loads_new_single_sidecar() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    super::super::local_scale::clear_room();

    let dir = crate::harness::test_dir("preferred-switch-single");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join(llama_server_name());
    std::fs::write(&bin, b"stub").unwrap();
    let gemma = dir.join("models").join("gemma-4-26b-a4b.gguf");
    let flash_next = dir.join("models").join("qwen3.8-flash-next.gguf");
    std::fs::write(&gemma, b"GGUF").unwrap();
    std::fs::write(&flash_next, b"GGUF").unwrap();

    let mut planted = idle_child_sidecar(600, unix_secs());
    planted.model = gemma.clone();
    planted.binary = bin.clone();
    *global_slot().lock().unwrap() = Some(planted);
    let old_pid = global_pid().expect("planted pid");

    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({
            "preferredModel": flash_next.to_string_lossy(),
            "ownFiles": [gemma.to_string_lossy(), flash_next.to_string_lossy()],
        })
        .to_string(),
    )
    .unwrap();
    clear_paths_cache();
    clear_refusals();

    let seen_steps = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen_ref = Arc::clone(&seen_steps);
    set_load_step_observer(Arc::new(move |step| {
        seen_ref
            .lock()
            .unwrap()
            .push((step.phase.clone(), step.label.clone()));
    }));

    let started_models = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let started_ref = Arc::clone(&started_models);
    let _hook = set_test_start_hook(Box::new(move |paths| {
        started_ref.lock().unwrap().push(paths.model.clone());
        let mut s = idle_child_sidecar(600, unix_secs());
        s.binary = paths.binary.clone();
        s.model = paths.model.clone();
        Ok(s)
    }));

    let busy = acquire(&dir).expect("switch succeeds");
    drop(busy);

    let new_pid = global_pid().expect("new pid");
    assert_ne!(new_pid, old_pid, "old sidecar retired and replaced");
    let current = loaded().expect("new sidecar resident");
    assert_eq!(current.model, flash_next);
    assert_eq!(started_models.lock().unwrap().as_slice(), &[flash_next]);
    assert!(loaded_matches_preferred(&dir));
    assert_eq!(load_step(), None, "load step cleared once idle");

    let steps = seen_steps.lock().unwrap().clone();
    let phases: Vec<&str> = steps.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(phases, vec!["unloading", "loading", "idle"]);

    stop_global();
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn forced_preferred_pick_never_falls_back_to_smaller_stand_in() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    super::super::local_scale::clear_room();

    let dir = crate::harness::test_dir("forced-no-standin");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join(llama_server_name());
    std::fs::write(&bin, b"stub").unwrap();
    let forced = dir.join("models").join("qwen3.8-flash-next.gguf");
    std::fs::write(&forced, b"GGUF").unwrap();
    let small_meta =
        nyx_core::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").expect("catalog");
    let smaller = nyx_core::model_download::final_path(&dir.join("models"), small_meta);
    std::fs::write(&smaller, b"GGUF").unwrap();

    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({
            "preferredModel": forced.to_string_lossy(),
            "ownFiles": [forced.to_string_lossy()],
        })
        .to_string(),
    )
    .unwrap();
    clear_paths_cache();
    clear_refusals();

    let tried = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let tried_ref = Arc::clone(&tried);
    let _hook = set_test_start_hook(Box::new(move |paths| {
        tried_ref.lock().unwrap().push(paths.model.clone());
        Err("not enough memory for this model".into())
    }));

    let err = ensure_global(&dir).expect_err("forced load failure surfaces directly");
    assert_eq!(err, "not enough memory for this model");
    assert_eq!(tried.lock().unwrap().as_slice(), &[forced]);
    assert!(loaded().is_none(), "no stand-in model loaded on failure");

    stop_global();
    clear_paths_cache();
    local_gov::reset_for_test();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_fallback_chain_walks_past_a_pinned_model_that_runs_out_of_memory() {
    use super::super::local_oom;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    super::super::local_scale::clear_room();

    let dir = crate::harness::test_dir("oom-chain");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"stub").unwrap();
    let file = |name: &str| {
        let p = dir.join("models").join(name);
        std::fs::write(&p, b"GGUF").unwrap();
        p
    };
    let (q4, q3) = (file("my-app-Q4_K_M.gguf"), file("my-app-Q3_K_M.gguf"));
    let paths = serde_json::json!({ "preferredModel": q4, "ownFiles": [q4, q3] });
    std::fs::write(dir.join("local_ai.json"), paths.to_string()).unwrap();
    clear_paths_cache();
    clear_refusals();

    let tried = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let tried_ref = Arc::clone(&tried);
    let too_large = q4.clone();
    let _hook = set_test_start_hook(Box::new(move |paths| {
        tried_ref.lock().unwrap().push(paths.model.clone());
        if paths.model == too_large {
            return Err(format!("{OUT_OF_MEMORY} even with fewer GPU layers."));
        }
        let mut s = idle_child_sidecar(600, unix_secs());
        s.binary = paths.binary.clone();
        s.model = paths.model.clone();
        Ok(s)
    }));
    local_oom::arm_chain_for_test(&[&q4, &q3]);
    ensure_preferred(&dir).expect("the chain loads a model");
    assert_eq!(tried.lock().unwrap().as_slice(), &[q4, q3.clone()]);
    assert_eq!(loaded().expect("resident").model, q3);
    assert_eq!(
        local_oom::chain_end(),
        Some(q3.to_string_lossy().into_owned())
    );

    stop_global();
    clear_paths_cache();
    local_gov::reset_for_test();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A drafter only ever loads inside its model's own server: no file from the
/// catalog's draft models can be picked as a chat model or a second server's.
#[test]
fn a_catalog_draft_model_is_never_a_server_of_its_own() {
    let drafters: Vec<_> = nyx_core::local_setup::local_models()
        .iter()
        .filter_map(|m| ld::pair_for_file(m.file))
        .map(|p| p.drafter)
        .collect();
    assert!(!drafters.is_empty());
    for d in drafters {
        assert!(!d.is_chat(), "{}", d.id);
        assert!(helper_gguf(Path::new(d.file)), "{}", d.file);
    }
}

/// A drafting server never answers a tool request: the same model starts
/// again without its drafter, once. Background work gets no server until then.
#[test]
fn tool_use_restarts_a_drafting_server_without_its_drafter() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    super::super::local_scale::clear_room();
    let _on = crate::route::local::ForceOn::with(None);

    let dir = crate::harness::test_dir("tools-drop-draft");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join(llama_server_name());
    std::fs::write(&bin, b"stub").unwrap();
    let model = dir.join("models").join("gemma-4-26b-a4b.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({
            "preferredModel": model.to_string_lossy(),
            "ownFiles": [model.to_string_lossy()],
        })
        .to_string(),
    )
    .unwrap();
    clear_paths_cache();
    clear_refusals();
    let profile = autoconfig::profile();
    let tune_dir = autoconfig::tune_dir();
    autoconfig::set_profile(
        nyx_core::local_profile::LocalProfile {
            os: "linux",
            arch: "x86_64",
            gpus: vec![],
            cpu: nyx_core::local_profile::CpuInfo::new(
                8,
                4,
                0,
                nyx_core::local_picker::CpuSimd::Avx2,
            ),
            ram_mb: 32_768,
            free_ram_mb: Some(24_000),
            power: Default::default(),
            thermal: nyx_core::local_profile::Thermal::Nominal,
            free_disk_mb: 500_000,
            disk_kind: nyx_core::local_profile::DiskKind::Unknown,
            ram_speed_mhz: None,
        },
        dir.join("local"),
    );

    let drafting = |model: &Path| {
        let mut side = idle_child_sidecar(600, unix_secs());
        side.binary = bin.clone();
        side.model = model.to_path_buf();
        side.launch = Some(LaunchArgs {
            draft: Some(Box::new(super::super::local_spec::DraftArgs {
                kind: ld::DraftKind::Mtp,
                model: Some(PathBuf::from("/home/user/models/drafters/heads.gguf")),
                on_gpu: true,
                flags: Default::default(),
            })),
            ..gpu_launch()
        });
        *global_slot().lock().unwrap() = Some(side);
    };
    let starts = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&starts);
    let _hook = set_test_start_hook(Box::new(move |paths| {
        counted.fetch_add(1, Ordering::SeqCst);
        let mut s = idle_child_sidecar(600, unix_secs());
        s.binary = paths.binary.clone();
        s.model = paths.model.clone();
        s.launch = Some(gpu_launch());
        Ok(s)
    }));
    let drafts = || {
        global_slot()
            .lock()
            .unwrap()
            .as_ref()
            .map(Sidecar::drafting)
    };

    // Plain chat keeps the drafting server.
    drafting(&model);
    let drafted = |b: Busy| b.endpoint().expect("an endpoint").drafting;
    assert!(drafted(acquire(&dir).expect("a server")));
    assert_eq!(starts.load(Ordering::SeqCst), 0);

    // A tool request restarts it without the drafter, once.
    super::super::local_spec::note_tools();
    for _ in 0..2 {
        assert!(!drafted(acquire(&dir).expect("a server")));
    }
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(drafts(), Some(false));

    // Background work doesn't cut the reply still running on it.
    drafting(&model);
    let reply = busy();
    {
        let _bg =
            super::super::local_scale::NeedGuard::set(super::super::local_scale::Need::Background);
        assert_eq!(acquire(&dir).err().as_deref(), Some(DROPPING_DRAFT));
    }
    assert_eq!(drafts(), Some(true));
    assert!(local_gov::restart_due());
    // Nor does a chat's: it gives up, and the next one gets the restart.
    local_gov::reset_for_test();
    assert!(drafting_a_reply());
    {
        let _pin = crate::perm::ConfigGuard::set(&dir);
        assert_eq!(
            crate::route::local::no_runtime_msg(),
            "The on-device model is still writing another reply. Try again in a moment."
        );
    }
    // A restart that is due waits for the reply too, and stays due.
    local_gov::request_restart();
    tick_governor();
    assert_eq!(drafts(), Some(true));
    assert!(local_gov::restart_due());
    local_gov::reset_for_test();
    assert_eq!(acquire(&dir).err().as_deref(), Some(DROPPING_DRAFT));
    assert_eq!(drafts(), Some(true));
    assert!(local_gov::restart_due());
    drop(reply);
    assert!(!drafting_a_reply());
    assert!(!drafted(acquire(&dir).expect("a server")));
    assert_eq!(drafts(), Some(false));

    // Only a background job on it: a chat doesn't give up for that.
    local_gov::reset_for_test();
    drafting(&model);
    let job = {
        let _bg =
            super::super::local_scale::NeedGuard::set(super::super::local_scale::Need::Background);
        busy()
    };
    assert!(!drafting_a_reply());
    assert!(!drafted(acquire(&dir).expect("a server")));
    drop(job);

    stop_global();
    clear_paths_cache();
    local_gov::reset_for_test();
    if let Some((p, d)) = profile.zip(tune_dir) {
        autoconfig::set_profile(p, d);
    } else {
        autoconfig::forget_profile();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ensure_preferred_drains_background_work_and_defers_cleanly_while_reply_runs() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    super::super::local_scale::clear_room();
    let _on = crate::route::local::ForceOn::with(None);

    let dir = crate::harness::test_dir("preferred-busy-switch");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let bin = dir.join("bin").join(llama_server_name());
    std::fs::write(&bin, b"stub").unwrap();
    let gemma = dir.join("models").join("gemma-4-26b-a4b.gguf");
    let flash_next = dir.join("models").join("qwen3.8-flash-next.gguf");
    std::fs::write(&gemma, b"GGUF").unwrap();
    std::fs::write(&flash_next, b"GGUF").unwrap();

    let mut planted = idle_child_sidecar(600, unix_secs());
    planted.model = gemma.clone();
    planted.binary = bin.clone();
    *global_slot().lock().unwrap() = Some(planted);

    let _hook = set_test_start_hook(Box::new(move |paths| {
        let mut s = idle_child_sidecar(600, unix_secs());
        s.binary = paths.binary.clone();
        s.model = paths.model.clone();
        Ok(s)
    }));

    // 1. Background request in flight: drains background work and loads preferred model.
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({
            "preferredModel": flash_next.to_string_lossy(),
            "ownFiles": [gemma.to_string_lossy(), flash_next.to_string_lossy()],
        })
        .to_string(),
    )
    .unwrap();
    clear_paths_cache();
    clear_refusals();

    let bg_guard = {
        let _bg =
            super::super::local_scale::NeedGuard::set(super::super::local_scale::Need::Background);
        busy()
    };
    let release_bg = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        drop(bg_guard);
    });
    assert_eq!(ensure_preferred(&dir), Ok(PreferredEnsure::Loaded));
    release_bg.join().unwrap();
    assert_eq!(loaded().expect("loaded").model, flash_next);

    // 2. User reply in flight: keeps active reply running and reports DeferredBusy,
    // then swaps to the preferred model once the reply finishes.
    let reply_guard = {
        let _fg =
            super::super::local_scale::NeedGuard::set(super::super::local_scale::Need::Normal);
        busy()
    };
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({
            "preferredModel": gemma.to_string_lossy(),
            "ownFiles": [gemma.to_string_lossy(), flash_next.to_string_lossy()],
        })
        .to_string(),
    )
    .unwrap();
    clear_paths_cache();
    clear_refusals();

    assert_eq!(ensure_preferred(&dir), Ok(PreferredEnsure::DeferredBusy));
    assert_eq!(
        loaded().expect("active reply server kept").model,
        flash_next
    );

    // 3. Unresolved preferred model while busy still reports Mismatch.
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({
            "preferredModel": "missing-model-not-on-disk",
            "ownFiles": [gemma.to_string_lossy(), flash_next.to_string_lossy()],
        })
        .to_string(),
    )
    .unwrap();
    clear_paths_cache();
    assert_eq!(ensure_preferred(&dir), Ok(PreferredEnsure::Mismatch));

    // Restore valid preferred model, finish the reply, and confirm the next acquire swaps.
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({
            "preferredModel": gemma.to_string_lossy(),
            "ownFiles": [gemma.to_string_lossy(), flash_next.to_string_lossy()],
        })
        .to_string(),
    )
    .unwrap();
    clear_paths_cache();
    drop(reply_guard);

    let next = acquire_for_request(&dir).expect("next turn swaps to preferred");
    drop(next);
    assert_eq!(loaded().expect("preferred loaded").model, gemma);

    stop_global();
    clear_paths_cache();
    local_gov::reset_for_test();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn llama_args_honors_manual_ctx_override_and_clears() {
    let _perf_guard = crate::route::local_perf::test_lock();
    crate::route::local_perf::set_ctx_override(Some(24_576));
    let args = llama_args(Path::new("/m.gguf"), "127.0.0.1", 4711);
    assert!(
        args.windows(2).any(|w| w == ["-c", "24576"]),
        "expected -c 24576 in {args:?}"
    );
    crate::route::local_perf::set_ctx_override(None);
}

#[test]
fn a_gpu_backend_that_did_not_load_is_named_with_the_loader_reason() {
    let log = "load_backend: failed to load C:\\Users\\user\\AppData\\Roaming\\app\\bin\\ggml-hip.dll: The specified module could not be found.\r\n\
load_backend: loaded CPU backend from C:\\Users\\user\\AppData\\Roaming\\app\\bin\\ggml-cpu-zen4.dll\r\n\
main: server is listening on http://127.0.0.1:8080\n";
    assert_eq!(
        unloaded_backends(log),
        vec![(
            Backend::Rocm,
            "ggml-hip.dll: The specified module could not be found.".to_string()
        )]
    );
    let linux = "ggml_backend_load_best: failed to load /home/user/.config/app/bin/libggml-vulkan.so: libvulkan.so.1: cannot open shared object file\n\
load_backend: failed to load /home/user/.config/app/bin/libggml-vulkan.so\n";
    assert_eq!(
        unloaded_backends(linux),
        vec![(
            Backend::Vulkan,
            "libggml-vulkan.so: libvulkan.so.1: cannot open shared object file".to_string()
        )]
    );
    // A model that failed to load, or a healthy GPU start, names no backend.
    assert!(unloaded_backends(
        "llama_model_load: failed to load model from /home/user/models/m.gguf\n\
load_backend: loaded Vulkan backend from /home/user/bin/libggml-vulkan.so\n"
    )
    .is_empty());
    assert_eq!(
        unloaded_backends("load_backend: failed to load C:\\bin\\ggml-cuda.dll\n"),
        vec![(Backend::Cuda, "ggml-cuda.dll didn't load".to_string())]
    );
}

#[test]
fn actual_backend_comes_from_model_buffers_not_loaded_libraries() {
    let silent_cpu = "load_backend: loaded ROCm backend from ggml-hip.dll
load_backend: loaded CPU backend from ggml-cpu.dll
load_tensors: CPU_Mapped model buffer size = 13350.00 MiB
";
    assert_eq!(loaded_backend(silent_cpu, false), Some(Backend::Cpu));
    let gpu = format!(
        "{silent_cpu}load_tensors: ROCm0 model buffer size = 11000.00 MiB
"
    );
    assert_eq!(loaded_backend(&gpu, false), Some(Backend::Rocm));
    let host_only = "load_tensors: CUDA_Host model buffer size = 256.00 MiB
load_tensors: CPU_Mapped model buffer size = 2560.00 MiB";
    assert_eq!(loaded_backend(host_only, false), Some(Backend::Cpu));
    assert_eq!(
        loaded_backend(
            "load_backend: loaded Vulkan backend from ggml-vulkan.dll",
            false
        ),
        None
    );
    assert_eq!(
        loaded_backend(
            "load_tensors: Unknown0 model buffer size = 100.00 MiB",
            false
        ),
        None
    );
    assert_eq!(
        loaded_backend(
            "load_tensors: Vulkan0 model buffer size = 100.00 MiB
load_tensors: CUDA0 model buffer size = 100.00 MiB",
            false
        ),
        None
    );
    // Even a healthy router parent is not proof that a particular child loaded.
    assert_eq!(loaded_backend(&gpu, true), None);
}

#[test]
fn router_backend_uses_only_latest_chat_child_buffers() {
    let log = "spawning server instance with name=chat on port 41001
[41001] load_tensors: ROCm0 model buffer size = 10000.00 MiB
spawning server instance with name=embed on port 41002
[41002] load_tensors: CPU model buffer size = 90.00 MiB
";
    assert_eq!(loaded_backend(log, true), Some(Backend::Rocm));
    let switched = format!(
        "{log}spawning server instance with name=chat on port 41003
"
    );
    assert_eq!(
        loaded_backend(&switched, true),
        None,
        "new child has not loaded"
    );
    let switched = format!(
        "{switched}[41003] load_tensors: CPU_Mapped model buffer size = 16018.00 MiB
[41002] load_tensors: CUDA0 model buffer size = 99.00 MiB
"
    );
    assert_eq!(loaded_backend(&switched, true), Some(Backend::Cpu));
}

#[cfg(unix)]
#[test]
fn independent_launch_logs_survive_a_new_server() {
    let dir = crate::harness::test_dir("isolated-backend-logs");
    let binary = dir.join("llama-server");
    let (old, old_reader) = launch_log(&binary, 41001);
    let (new, new_reader) = launch_log(&binary, 41002);
    let write = |stderr: Stdio, msg: &str| {
        let status = std::process::Command::new("sh")
            .args(["-c", msg])
            .stderr(stderr)
            .status()
            .unwrap();
        assert!(status.success());
    };
    write(
        old,
        "echo 'load_tensors: ROCm0 model buffer size = 42 MiB' >&2",
    );
    write(
        new,
        "echo 'load_tensors: CPU model buffer size = 42 MiB' >&2",
    );
    assert_eq!(
        loaded_backend(&old_reader.unwrap().text().unwrap(), false),
        Some(Backend::Rocm)
    );
    assert_eq!(
        loaded_backend(&new_reader.unwrap().text().unwrap(), false),
        Some(Backend::Cpu)
    );
    assert!(std::fs::read_to_string(server_log_path(&binary))
        .unwrap()
        .contains("CPU model buffer"));
}

#[test]
fn only_the_current_chat_child_can_reject_a_tuning_arm() {
    let chat = "spawning server instance with name=chat on port 4010";
    let embedding_oom = "[4011] out of memory";
    let chat_oom = "[4010] out of memory";
    let new_chat = "spawning server instance with name=chat on port 4020";
    assert!(chat_allocation_failed(chat_oom, false));
    assert!(!chat_allocation_failed("failed to parse config", false));
    assert!(!chat_allocation_failed(
        &format!("{chat}\n{embedding_oom}"),
        true
    ));
    assert!(chat_allocation_failed(&format!("{chat}\n{chat_oom}"), true));
    assert!(!chat_allocation_failed(
        &format!("{chat}\n{chat_oom}\n{new_chat}"),
        true
    ));
}

#[test]
fn health_timeout_scales_by_model_size_and_first_load_backend() {
    let size_16g = 16u64 << 30;
    let rocm_cold = health_timeout_for(size_16g, Some(Backend::Rocm), true);
    let rocm_warm = health_timeout_for(size_16g, Some(Backend::Rocm), false);
    let vulkan_cold = health_timeout_for(size_16g, Some(Backend::Vulkan), true);
    let cuda_cold = health_timeout_for(size_16g, Some(Backend::Cuda), true);
    let metal_cold = health_timeout_for(size_16g, Some(Backend::Metal), true);
    let cpu_warm = health_timeout_for(size_16g, Some(Backend::Cpu), false);

    assert!(
        rocm_cold > rocm_warm,
        "ROCm first load ({rocm_cold:?}) must exceed warm ROCm load ({rocm_warm:?})"
    );
    assert!(
        rocm_cold > vulkan_cold && vulkan_cold > cuda_cold && cuda_cold > metal_cold,
        "backend cold compile ordering: rocm={rocm_cold:?} vulkan={vulkan_cold:?} cuda={cuda_cold:?} metal={metal_cold:?}"
    );
    assert!(rocm_warm > cpu_warm);
    assert_eq!(
        health_timeout_for(200u64 << 30, Some(Backend::Rocm), true),
        HEALTH_TIMEOUT_FIRST_LOAD_MAX
    );
    assert_eq!(
        health_timeout_for(200u64 << 30, Some(Backend::Cpu), false),
        HEALTH_TIMEOUT_MAX
    );
}

#[test]
fn parse_health_response_and_log_progress_distinguish_loading_from_ready() {
    assert_eq!(parse_health_response(200, "ok"), HealthProbe::Ready);
    assert_eq!(
        parse_health_response(200, r#"{"status":"ok"}"#),
        HealthProbe::Ready
    );
    assert_eq!(
        parse_health_response(503, r#"{"status":"loading model","progress":0.42}"#),
        HealthProbe::Loading {
            progress_pct: Some(42)
        }
    );
    assert_eq!(
        parse_health_response(
            503,
            r#"{"error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#
        ),
        HealthProbe::Loading { progress_pct: None }
    );
    assert_eq!(
        parse_health_response(200, r#"{"status":"loading model","progress":0.73}"#),
        HealthProbe::Loading {
            progress_pct: Some(73)
        }
    );
    assert_eq!(
        parse_health_response(200, r#"{"status":"warming up"}"#),
        HealthProbe::Loading { progress_pct: None }
    );
    assert!(matches!(
        parse_health_response(200, r#"{"status":"error"}"#),
        HealthProbe::Unhealthy(_)
    ));
    assert!(matches!(
        parse_health_response(401, "unauthorized"),
        HealthProbe::Unhealthy(_)
    ));

    let log = "llm_load_tensors: offloaded 20/40 layers to GPU\n....................";
    assert_eq!(log_load_progress_pct(log), Some(45));
    assert_eq!(
        log_load_progress_pct("llama_model_load: progress = 0.81"),
        Some(81)
    );
}

#[test]
fn wait_healthy_waits_for_not_ready_health_and_emits_load_percent() {
    use std::io::Write;
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock health server");
    let port = listener.local_addr().unwrap().port();
    let token = random_token();
    let token_srv = token.clone();
    let polls = Arc::new(AtomicUsize::new(0));
    let polls_srv = Arc::clone(&polls);

    let srv = std::thread::spawn(move || {
        listener.set_nonblocking(false).ok();
        let responses = [
            (
                "503 Service Unavailable",
                r#"{"status":"loading model","progress":0.25}"#,
            ),
            ("200 OK", r#"{"status":"loading model","progress":0.68}"#),
            ("200 OK", r#"{"status":"warming up"}"#),
            ("200 OK", r#"{"status":"ok"}"#),
        ];
        for (code, body) in responses {
            let (mut stream, _) = listener.accept().expect("accept");
            let req = fake_server::read_http_request(&mut stream).expect("read req");
            assert!(req.contains(&format!("Bearer {token_srv}")));
            polls_srv.fetch_add(1, Ordering::SeqCst);
            let resp = format!(
                "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let seen = Arc::new(Mutex::new(Vec::<(String, Option<u8>)>::new()));
    let seen_cb = Arc::clone(&seen);
    set_load_step_observer(Arc::new(move |step| {
        seen_cb
            .lock()
            .unwrap()
            .push((step.phase.clone(), step.progress_pct));
    }));

    let mut side = idle_child_sidecar(1_200, unix_secs());
    side.port = port;
    side.token = token;
    side.health_timeout = Duration::from_secs(5);

    side.wait_healthy()
        .expect("becomes ready once /health reports status ok");
    srv.join().unwrap();

    assert_eq!(
        polls.load(Ordering::SeqCst),
        4,
        "must wait through 503, 200-loading, and warming-up before declaring ready"
    );
    let steps = seen.lock().unwrap().clone();
    assert!(
        steps.contains(&("loading".into(), Some(25))),
        "expected 25% load step: {steps:?}"
    );
    assert!(
        steps.contains(&("loading".into(), Some(68))),
        "expected 68% load step: {steps:?}"
    );
    assert!(
        steps.contains(&("warming_up".into(), Some(99))),
        "expected warming_up step before ready: {steps:?}"
    );
    side.stop();
}

#[test]
fn idle_unload_frees_model_and_next_request_reloads_cleanly() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = crate::harness::test_dir("idle-unload-reload");
    let bin_dir = dir.join("bin");
    let models_dir = dir.join("models");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();
    let bin = bin_dir.join(llama_server_name());
    let model = models_dir.join("test-model.gguf");
    std::fs::write(&bin, b"fake-bin").unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    clear_paths_cache();

    let starts = Arc::new(AtomicUsize::new(0));
    let starts_cb = Arc::clone(&starts);
    let _hook = set_test_start_hook(Box::new(move |paths| {
        starts_cb.fetch_add(1, Ordering::SeqCst);
        let mut s = idle_child_sidecar(1_200, unix_secs());
        s.binary = paths.binary.clone();
        s.model = paths.model.clone();
        Ok(s)
    }));

    // Initial request loads the model.
    let first = acquire(&dir).expect("first load succeeds");
    drop(first);
    let first_pid = global_pid().expect("sidecar resident after first load");
    assert_eq!(starts.load(Ordering::SeqCst), 1);

    // Age past the 20-minute default idle timeout and tick idle unload.
    let stale = unix_secs().saturating_sub(super::super::local_perf::IDLE_UNLOAD_SECS + 5);
    if let Some(side) = global_slot().lock().unwrap().as_ref() {
        side.last_used_secs.store(stale, Ordering::SeqCst);
    }
    LAST_DONE_SECS.store(stale, Ordering::SeqCst);
    LAST_NEEDED_SECS.store(0, Ordering::SeqCst);
    tick_idle_unload();
    assert_eq!(
        global_pid(),
        None,
        "idle unload must stop the model and release memory"
    );

    // Next request reloads cleanly on demand.
    let second = acquire(&dir).expect("clean reload after idle unload");
    drop(second);
    let second_pid = global_pid().expect("sidecar reloaded on next request");
    assert_ne!(second_pid, first_pid);
    assert_eq!(starts.load(Ordering::SeqCst), 2);

    stop_global();
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn chat_acquire_waits_during_engine_install_and_proceeds_when_ready() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = crate::harness::test_dir("engine-install-wait");
    let bin_dir = dir.join("bin");
    let models_dir = dir.join("models");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();
    let bin = bin_dir.join(llama_server_name());
    let model = models_dir.join("test-model.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    clear_paths_cache();

    let guard = begin_engine_install();
    assert!(engine_installing());
    assert_eq!(runtime(&dir), Runtime::Loading);
    assert!(
        assets_present(&dir),
        "model on disk + installing engine counts as assets_present so chats queue"
    );

    let _hook = set_test_start_hook(Box::new(move |paths| {
        let mut s = idle_child_sidecar(1_200, unix_secs());
        s.binary = paths.binary.clone();
        s.model = paths.model.clone();
        Ok(s)
    }));

    let dir_t = dir.clone();
    let waiter = std::thread::spawn(move || acquire(&dir_t).map(drop));

    let spin_until = Instant::now() + Duration::from_secs(2);
    while engine_waiters() < 1 && Instant::now() < spin_until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        engine_waiters(),
        1,
        "chat must wait behind engine install lock"
    );
    assert!(!waiter.is_finished());

    // Finish installing the engine binary and release the lock.
    std::fs::write(&bin, b"fake-bin").unwrap();
    guard.finish_ready();

    waiter
        .join()
        .unwrap()
        .expect("chat proceeds cleanly once engine is Ready");
    assert!(global_pid().is_some());

    stop_global();
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preflight_vram_check_refuses_start_when_another_app_exhausts_vram_and_ram() {
    struct ResetFreeProbe;
    impl Drop for ResetFreeProbe {
        fn drop(&mut self) {
            autoconfig::reset_free_probe();
        }
    }

    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = crate::harness::test_dir("preflight-vram-refuse");
    let bin = dir.join(llama_server_name());
    let model = dir.join("big-model.gguf");
    std::fs::write(&bin, b"fake-bin").unwrap();
    // Valid minimal GGUF so safety validation passes and start_planned reaches
    // the preflight free VRAM/RAM gate (estimate_launch_mem adds 512 MB runtime
    // overhead + 256 MB host RAM, exceeding the 400 MB VRAM / 500 MB RAM free).
    std::fs::write(&model, tiny_gguf_bytes()).unwrap();

    let _reset = ResetFreeProbe;
    autoconfig::set_free_probe(Arc::new(|| autoconfig::FreeNow {
        vram_free_mb: Some(400),
        ram_free_mb: Some(500),
    }));

    let err = start_planned(&SidecarPaths { binary: bin, model }, None)
        .expect_err("must refuse before spawning when another app leaves too little VRAM and RAM");
    assert!(
        err.contains("Not enough free"),
        "expected actionable preflight refusal message: {err}"
    );

    drop(_reset);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac2_start_light_warm_model_reused_on_light_chat_without_reload() {
    // F5: no residency lock armed — only StartLight warm reuse (chat_may_use_warm
    // / sidecar Keep) prevents a reload. Must fail if StartLight is stripped
    // from chat_may_use_warm (proved via live::decide in local_first_tests).
    use super::super::light_start as ls;
    use super::super::local_task;
    use super::super::sticky::clear_all_residency;
    use nyx_core::local_skills::TaskKind;

    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let _turns = ls::TURN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    clear_all_residency();
    let dir = crate::harness::test_dir("ac2-start-light-reuse");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();

    let light = nyx_core::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
    let light_path = nyx_core::model_download::final_path(&models, light);
    std::fs::write(&light_path, b"light").unwrap();
    nyx_core::model_download::activate(&models, light).unwrap();
    clear_paths_cache();

    plant_model_for_test_with_stand_in(
        &light_path,
        Some(super::super::local_swap::StandIn::StartLight),
    );
    LAST_SWAP_SECS.store(unix_secs(), Ordering::SeqCst);

    ls::reset_turns();
    ls::remember(ls::Start {
        class: ls::TaskClass::Casual,
        tier: ls::Tier::Light,
        pressure: ls::Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 1,
        structural_coding: false,
    });
    let _kind = local_task::KindGuard::set(Some(TaskKind::Chat));
    // Deliberately no ResidencyLockGuard — card 2 warm path alone.

    assert!(
        !will_start_or_switch_for(&dir, None),
        "AC-2/F5: StartLight warm reused with no lock and no reload"
    );
    assert_eq!(
        loaded().map(|l| l.model),
        Some(light_path.clone()),
        "still on the StartLight file"
    );
    assert_eq!(
        loaded().and_then(|l| l.stand_in),
        Some(super::super::local_swap::StandIn::StartLight)
    );

    stop_global();
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_requested_resident_id_not_user_pick_lock_holds_keyword_code() {
    // F2/F7 sidecar: structural coding would swap without the lock. Requesting
    // the resident id must Keep with the lock; without the lock it swaps.
    // Reverting same_as_running / differs makes resident id an explicit_pick
    // override and this Keep fails.
    use super::super::light_start as ls;
    use super::super::local_task;
    use super::super::sticky::{ResidencyDecision, ResidencyLockGuard};
    use nyx_core::local_skills::TaskKind;

    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let _turns = ls::TURN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let dir = crate::harness::test_dir("e2e-resident-id-not-userpick");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"x").unwrap();

    let light = nyx_core::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
    let coder =
        nyx_core::local_setup::model_by_id("qwen2.5-coder-7b-instruct-q4_k_m").unwrap();
    let light_path = nyx_core::model_download::final_path(&models, light);
    let coder_path = nyx_core::model_download::final_path(&models, coder);
    std::fs::write(&light_path, b"light").unwrap();
    std::fs::write(&coder_path, b"coder").unwrap();
    nyx_core::model_download::activate(&models, light).unwrap();
    clear_paths_cache();

    plant_model_for_test_with_stand_in(
        &light_path,
        Some(super::super::local_swap::StandIn::StartLight),
    );
    LAST_SWAP_SECS.store(0, Ordering::SeqCst); // outside cooldown
    // Room must fit the larger coder or best_for never leaves the light home
    // (may_run requires run_mb <= home when room is None).
    set_keep_loaded(false);
    super::super::local_scale::set_room(
        super::super::local_scale::Room {
            free_vram_mb: Some(48_000),
            free_ram_mb: 64_000,
            cpu_busy_pct: Some(10),
            on_battery: false,
            unified: false,
        },
        unix_ms(),
    );

    // StartGuard (not remember) feeds light_start::current into swap_plan_for.
    let structural = ls::Start {
        class: ls::TaskClass::Coding,
        tier: ls::Tier::Standard,
        pressure: ls::Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 2,
        structural_coding: true,
    };
    let _start = ls::StartGuard::set(Some(structural));
    let _kind = local_task::KindGuard::set(Some(TaskKind::Code));
    let keep = ResidencyDecision {
        target_model: light.id.to_string(),
        keep_loaded: true,
        swap_trigger: None,
        evidence: "same_lane",
    };
    {
        let _lock = ResidencyLockGuard::arm(&keep);
        assert!(
            !will_start_or_switch_for(&dir, Some(light.id)),
            "F2: resident id is not UserPick; lock Holds through structural Code"
        );
    }
    // Paired: without the lock the same turn swaps off StartLight.
    assert!(
        will_start_or_switch_for(&dir, Some(light.id)),
        "F2: without residency lock the structural turn must swap"
    );
    assert!(
        will_start_or_switch_for(&dir, Some(coder.id)),
        "a real differing pick still overrides"
    );

    stop_global();
    super::super::local_scale::clear_room();
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}
