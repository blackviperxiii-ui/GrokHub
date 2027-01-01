use super::super::light_start::{self, Pressure, TaskClass, Tier};
use super::super::local_scale;
use super::*;

fn m(id: &str) -> &'static LocalModel {
    local_setup::model_by_id(id).expect("catalog model")
}

fn file(id: &str) -> PathBuf {
    PathBuf::from("/models").join(m(id).file)
}

fn tmp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-swap-{label}-{}-{}",
        std::process::id(),
        super::super::local_sidecar::unix_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const BIG: &str = "gemma-4-26b-a4b-it-abliterated-q4_k";
const MID: &str = "gemma-4-e4b-it-abliterated-q4_k";
const SMALL: &str = "gemma-4-e2b-it-abliterated-q4_k";

fn disk() -> Vec<(&'static LocalModel, PathBuf)> {
    [BIG, MID, SMALL]
        .iter()
        .map(|id| (m(id), file(id)))
        .collect()
}

fn now<'a>(home: &'a Path, on_disk: &'a [(&'static LocalModel, PathBuf)]) -> Now<'a> {
    Now {
        home,
        loaded: None,
        on_disk,
        loaded_paired: false,
        refused: &[],
        low_battery: false,
        kept_loaded: false,
        forced: false,
        in_flight: 0,
        background_in_flight: 0,
        secs_since_swap: u64::MAX,
        need: Need::Normal,
        scale: Scale::default(),
        task: None,
        dynamic: true,
        marks: &NO_MARKS,
        chat: None,
        explicit_pick: false,
        start: None,
        secs_since_use: u64::MAX,
        load_ms_per_gb: None,
        tier_model: None,
        engine_build: None,
        residency_lock: false,
    }
}

static NO_MARKS: Marks = Marks::new();

#[test]
fn the_pick_runs_and_a_low_battery_swaps_to_the_smallest_model_and_back() {
    let disk = disk();
    let home = file(BIG);
    let n = now(&home, &disk);
    assert_eq!(
        plan(n),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "nothing runs: the pick starts"
    );
    let running = Now {
        loaded: Some((&home, None)),
        ..n
    };
    assert_eq!(plan(running), Plan::Keep);

    let low = Now {
        low_battery: true,
        ..running
    };
    assert_eq!(
        plan(low),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::LowBattery)
        }
    );
    let small = file(SMALL);
    let on_small = Now {
        loaded: Some((&small, Some(StandIn::LowBattery))),
        ..low
    };
    assert_eq!(
        plan(on_small),
        Plan::Keep,
        "it stays while the battery is low"
    );
    assert_eq!(
        plan(Now {
            low_battery: false,
            ..on_small
        }),
        Plan::Later {
            model: home.clone(),
            stand_in: None
        },
        "the pick comes back once the battery is fine, after the reply on the small one"
    );
}

#[test]
fn a_model_in_use_kept_loaded_or_just_swapped_is_not_swapped() {
    let disk = disk();
    let home = file(BIG);
    let low = Now {
        loaded: Some((&home, None)),
        low_battery: true,
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(Now {
            in_flight: 1,
            ..low
        }),
        Plan::Keep,
        "a request in flight keeps its model"
    );
    assert_eq!(
        plan(Now {
            in_flight: 1,
            background_in_flight: 1,
            ..low
        }),
        Plan::Keep,
        "without an ask, background work in flight keeps its model too"
    );
    assert_eq!(
        plan(Now {
            secs_since_swap: SWAP_COOLDOWN_SECS - 1,
            ..low
        }),
        Plan::Keep,
        "no second swap inside the cooldown"
    );
    assert_eq!(
        plan(Now {
            kept_loaded: true,
            ..low
        }),
        Plan::Keep
    );
    assert_eq!(
        plan(Now {
            forced: true,
            ..low
        }),
        Plan::Keep
    );
    let smallest = file(SMALL);
    assert_eq!(
        plan(Now {
            home: &smallest,
            loaded: Some((&smallest, None)),
            ..low
        }),
        Plan::Keep,
        "nothing smaller than the pick is on disk"
    );
}

#[test]
fn a_pick_that_ran_out_of_memory_gets_the_largest_smaller_model_until_the_next_unload() {
    let disk = disk();
    let home = file(BIG);
    assert_eq!(out_of_memory_stand_in(&home, &disk), Some(file(MID)));
    assert_eq!(out_of_memory_stand_in(&file(SMALL), &disk), None);
    assert_eq!(
        out_of_memory_stand_in(Path::new("/x/custom.gguf"), &disk),
        None
    );
    let mid = file(MID);
    let standing = Now {
        loaded: Some((&mid, Some(StandIn::OutOfMemory))),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(standing),
        Plan::Keep,
        "no retry of the start that failed"
    );
    assert_eq!(
        plan(Now {
            low_battery: true,
            ..standing
        }),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::LowBattery)
        }
    );
}

#[test]
fn the_idle_timer_grows_after_quick_reloads_and_shrinks_after_late_ones() {
    let base = 600;
    assert_eq!(learn(600, base, 30), 1_200);
    assert_eq!(learn(2_400, base, 5), LEARNED_MAX_SECS);
    assert_eq!(
        learn(1_200, base, 10 * 60),
        1_200,
        "an ordinary gap changes nothing"
    );
    assert_eq!(learn(1_200, base, RELOAD_LATE_SECS + 1), 600);
    assert_eq!(
        learn(600, base, RELOAD_LATE_SECS + 1),
        600,
        "never below the default"
    );

    let dir = tmp("learn");
    let model = file(BIG);
    assert_eq!(learned_secs(&dir, &model, base), base);
    save_learned(&dir, &model, 1_200).unwrap();
    save_learned(&dir, &file(SMALL), 2_400).unwrap();
    assert_eq!(learned_secs(&dir, &model, base), 1_200);
    assert_eq!(learned_secs(&dir, &file(SMALL), base), 2_400);
}

#[test]
fn only_downloaded_chat_models_count_as_on_disk() {
    let dir = tmp("disk");
    let chat = m(MID);
    std::fs::write(nyx_core::model_download::final_path(&dir, chat), b"x").unwrap();
    let found = on_disk(&[dir.clone(), dir.join("missing")]);
    assert_eq!(
        found.iter().map(|(m, _)| m.id).collect::<Vec<_>>(),
        vec![chat.id]
    );
}

fn free_room() -> local_scale::Room {
    local_scale::Room {
        free_vram_mb: Some(16_000),
        free_ram_mb: 32_000,
        cpu_busy_pct: Some(10),
        on_battery: false,
        unified: false,
    }
}

fn with_room(room: local_scale::Room) -> Scale {
    Scale {
        room: Some(room),
        ..Scale::default()
    }
}

#[test]
fn a_hard_task_steps_up_no_further_than_the_hardware_tiers_model() {
    let disk = disk();
    let home = file(SMALL);
    let hard = Now {
        need: Need::Hard,
        scale: with_room(free_room()),
        tier_model: Some(m(MID)),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(hard),
        Plan::Load {
            model: file(MID),
            stand_in: Some(StandIn::Performance)
        }
    );
}

#[test]
fn a_hard_task_on_a_free_computer_steps_up_to_the_biggest_model_that_fits() {
    let disk = disk();
    let home = file(MID);
    let hard = Now {
        need: Need::Hard,
        scale: with_room(free_room()),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(hard),
        Plan::Load {
            model: file(BIG),
            stand_in: Some(StandIn::Performance)
        },
        "nothing runs: the bigger model starts at once"
    );
    assert_eq!(
        plan(Now {
            loaded: Some((&home, None)),
            ..hard
        }),
        Plan::Later {
            model: file(BIG),
            stand_in: Some(StandIn::Performance)
        },
        "the pick runs: the reply starts on it and the bigger model loads after"
    );
    assert_eq!(
        plan(Now {
            need: Need::Normal,
            ..hard
        }),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "an everyday task gets the pick"
    );
    let busy = local_scale::Room {
        cpu_busy_pct: Some(80),
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            scale: with_room(busy),
            ..hard
        }),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "a busy CPU gets no step up"
    );
    let battery = local_scale::Room {
        on_battery: true,
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            scale: with_room(battery),
            ..hard
        }),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "on battery there is no step up"
    );
    let small = local_scale::Room {
        free_vram_mb: Some(4_000),
        free_ram_mb: 6_000,
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            scale: with_room(small),
            ..hard
        }),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "no bigger model fits with headroom"
    );
}

#[test]
fn a_bigger_model_stays_between_asks_and_steps_down_when_the_computer_gets_busy() {
    let disk = disk();
    let home = file(MID);
    let big = file(BIG);
    let on_big = Now {
        loaded: Some((&big, Some(StandIn::Performance))),
        scale: with_room(free_room()),
        ..now(&home, &disk)
    };
    assert_eq!(plan(on_big), Plan::Keep, "a light ask in between keeps it");
    let busy = local_scale::Room {
        cpu_busy_pct: Some(80),
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            scale: with_room(busy),
            ..on_big
        }),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        }
    );
    let scale = with_room(busy);
    assert!(local_scale::step_down_due(m(BIG).run_mb, &scale));
    assert!(!local_scale::step_down_due(
        m(BIG).run_mb,
        &with_room(free_room())
    ));
    assert!(
        !local_scale::step_down_due(m(BIG).run_mb, &Scale::default()),
        "no reading: it stays"
    );
}

#[test]
fn a_game_runs_the_lightest_model_and_saving_power_lightens_light_tasks() {
    let disk = disk();
    let home = file(BIG);
    let gaming = Now {
        need: Need::Hard,
        scale: Scale {
            gaming: true,
            ..with_room(free_room())
        },
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(gaming),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Gaming)
        },
        "a game gets the lightest model even for a hard task"
    );
    let saving = Now {
        scale: Scale {
            saving: true,
            ..Scale::default()
        },
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(Now {
            need: Need::Light,
            ..saving
        }),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Lighter)
        }
    );
    assert_eq!(
        plan(saving),
        Plan::Load {
            model: file(MID),
            stand_in: Some(StandIn::Lighter)
        },
        "an everyday task gets the largest model at half the pick or less"
    );
    assert_eq!(
        plan(Now {
            need: Need::Hard,
            ..saving
        }),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "a hard task keeps the pick"
    );
    assert_eq!(
        plan(Now {
            kept_loaded: true,
            ..gaming
        }),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "keep loaded holds the pick"
    );
}

#[test]
fn less_free_memory_than_the_pick_needs_runs_the_largest_model_that_fits() {
    let disk = disk();
    let home = file(BIG);
    let tight = local_scale::Room {
        free_vram_mb: None,
        free_ram_mb: 9_000,
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            scale: with_room(tight),
            ..now(&home, &disk)
        }),
        Plan::Load {
            model: file(MID),
            stand_in: Some(StandIn::Tight)
        }
    );
}

#[test]
fn a_pick_that_fits_only_without_its_drafter_still_loads_and_never_steps_down() {
    let disk = disk();
    let home = file(BIG);
    // 22 GB free RAM: 17,600 MB usable. The 26B pair needs more than that,
    // but its drafter stays off at launch when it doesn't fit, so the
    // planner sizes the 26B alone (17,400 MB): it fits, and the pick loads.
    let room = local_scale::Room {
        free_vram_mb: None,
        free_ram_mb: 22_000,
        ..free_room()
    };
    let paired = Now {
        scale: with_room(room),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(paired),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        }
    );
    // Stopping the running 12B frees its drafter too, so it stays.
    assert_eq!(
        plan(Now {
            loaded: Some((&home, None)),
            loaded_paired: true,
            scale: with_room(local_scale::Room {
                free_ram_mb: 1_000,
                ..room
            }),
            ..paired
        }),
        Plan::Keep
    );
}

#[test]
fn the_planner_tries_a_pair_the_launch_may_load_and_leaves_the_call_to_it() {
    let disk = disk();
    let home = file(BIG);
    // An 18 GB card with 18,000 MB free and 1,000 MB of RAM free: 18,800 MB
    // usable. The 26B pair is over a tight GPU-only launch budget, but the
    // launch may still load it at a shorter context, or alone, so the
    // planner tries the pick.
    let room = local_scale::Room {
        free_vram_mb: Some(18_000),
        free_ram_mb: 1_000,
        ..free_room()
    };
    let n = Now {
        scale: with_room(room),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        }
    );
    // A 12B that runs without its drafter frees only itself (8,399 MB), and
    // the planner sizes the 12B alone too: with 1,000 MB free RAM and no
    // VRAM reading it still fits, so it stays rather than stepping down.
    let tight = local_scale::Room {
        free_vram_mb: None,
        free_ram_mb: 1_000,
        ..free_room()
    };
    let running_alone = Now {
        loaded: Some((&home, None)),
        scale: with_room(tight),
        ..now(&home, &disk)
    };
    assert_eq!(plan(running_alone), Plan::Keep);
}

#[test]
fn a_stand_in_for_a_refused_pair_stays_while_the_refusal_holds() {
    let disk = disk();
    let home = file(BIG);
    // The planner thinks the 12B fits (no reading), but its start was
    // refused and the E4B stood in.
    let refused = [home.clone()];
    let n = Now {
        loaded: Some((&file(MID), Some(StandIn::Tight))),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        Plan::Later {
            model: home.clone(),
            stand_in: None
        },
        "without the hold it reloads into the same refusal"
    );
    assert_eq!(
        plan(Now {
            refused: &refused,
            ..n
        }),
        Plan::Keep
    );
}

#[test]
fn a_pair_hold_ends_on_a_new_governor_state_or_more_room_in_its_own_pool() {
    use super::super::local_autoconfig::{FreeNow, GovState, PairRefusal, Pool};
    let free = |vram: u64, ram: u64| FreeNow {
        vram_free_mb: Some(vram),
        ram_free_mb: Some(ram),
    };
    let on = |state: GovState, f: Option<FreeNow>| HoldNow { state, free: f };
    // Refused on a GPU with 6,000 MB of VRAM and 10,000 MB of RAM free.
    let gpu = Hold::Pair(PairRefusal {
        pool: Pool::Vram,
        free_mb: Some(6_000),
        state: GovState::Normal,
        on_gpu: true,
    });
    assert!(held(&gpu, &on(GovState::Normal, Some(free(6_000, 10_000)))));
    assert!(held(&gpu, &on(GovState::Normal, None)), "no reading");
    assert!(held(&gpu, &on(GovState::Normal, Some(free(8_047, 10_000)))));
    assert!(!held(
        &gpu,
        &on(GovState::Normal, Some(free(8_048, 10_000)))
    ));
    // RAM grew but the pair needed VRAM: still held.
    assert!(held(&gpu, &on(GovState::Normal, Some(free(6_000, 30_000)))));
    // The governor state changed (Throttle back to Normal, say): released.
    assert!(!held(
        &gpu,
        &on(GovState::Throttle, Some(free(6_000, 10_000)))
    ));
    assert!(!held(&gpu, &on(GovState::RampUp, None)));
    // A GPU pair refused with no VRAM reading has no baseline: neither
    // more RAM nor a later VRAM reading releases it; a new state does.
    let blind = Hold::Pair(PairRefusal {
        pool: Pool::Vram,
        free_mb: None,
        state: GovState::Normal,
        on_gpu: true,
    });
    assert!(held(
        &blind,
        &on(GovState::Normal, Some(free(30_000, 60_000)))
    ));
    assert!(!held(&blind, &on(GovState::Throttle, None)));
    // A pair sized in RAM (no GPU) is released by RAM.
    let ram = Hold::Pair(PairRefusal {
        pool: Pool::Ram,
        free_mb: Some(10_000),
        state: GovState::Normal,
        on_gpu: false,
    });
    assert!(held(
        &ram,
        &on(GovState::Normal, Some(free(20_000, 12_047)))
    ));
    assert!(!held(&ram, &on(GovState::Normal, Some(free(0, 12_048)))));
    // Out of memory holds until the next unload, whatever happens.
    let oom = Hold::UntilUnload;
    assert!(held(
        &oom,
        &on(GovState::Throttle, Some(free(90_000, 90_000)))
    ));
    let r = Refusals {
        models: vec![(file(BIG), gpu), (file(MID), oom)],
        since_ms: 0,
    };
    assert_eq!(
        r.holding(&on(GovState::Normal, Some(free(6_000, 10_000)))),
        vec![file(BIG), file(MID)]
    );
    assert_eq!(
        r.holding(&on(GovState::Normal, Some(free(9_000, 10_000)))),
        vec![file(MID)]
    );
}

#[test]
fn the_mode_label_follows_the_game_and_the_stand_in() {
    let gaming = Scale {
        gaming: true,
        ..Scale::default()
    };
    assert_eq!(mode(None, &gaming, true), local_scale::Mode::Gaming);
    assert_eq!(
        mode(Some(StandIn::Performance), &Scale::default(), true),
        local_scale::Mode::Performance
    );
    assert_eq!(
        mode(Some(StandIn::Lighter), &Scale::default(), true),
        local_scale::Mode::Balanced
    );
    assert_eq!(
        mode(None, &Scale::default(), false),
        local_scale::Mode::Fixed
    );
    assert_eq!(mode(None, &gaming, false), local_scale::Mode::Gaming);
}

// Heavier than BIG (Gemma 26B) so Dynamic-off reloads the pick immediately;
// stronger at Reason so task routing still prefers it over BIG.
const REASONER: &str = "hermes-4.3-36b-heretic-i1-iq4_xs";

fn task_disk() -> Vec<(&'static LocalModel, PathBuf)> {
    [BIG, REASONER, SMALL]
        .iter()
        .map(|id| (m(id), file(id)))
        .collect()
}

#[test]
fn an_added_catalog_file_joins_on_disk_and_can_win_a_task() {
    let dir = tmp("own-disk");
    // Home is the big download; the added reasoner is smaller, so it may run
    // without a room reading, and it beats the home on Reason.
    let home_model = m(BIG);
    let stronger = m(REASONER);
    std::fs::write(nyx_core::model_download::final_path(&dir, home_model), b"x").unwrap();
    let own_path = dir.join("added").join(stronger.file);
    std::fs::create_dir_all(own_path.parent().unwrap()).unwrap();
    std::fs::write(&own_path, b"own").unwrap();
    let disk = with_own(
        on_disk(std::slice::from_ref(&dir)),
        std::slice::from_ref(&own_path),
    );
    assert_eq!(
        disk.iter().map(|(m, _)| m.id).collect::<Vec<_>>(),
        vec![home_model.id, stronger.id]
    );
    let home = nyx_core::model_download::final_path(&dir, home_model);
    let n = Now {
        task: Some(TaskKind::Reason),
        scale: with_room(free_room()),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        Plan::Load {
            model: own_path,
            stand_in: Some(StandIn::BestFor(TaskKind::Reason))
        },
        "the added catalog file wins the reasoning task on merit"
    );
}

#[test]
fn with_dynamic_on_a_task_runs_on_the_model_best_at_it_and_chat_stays_on_the_pick() {
    let disk = task_disk();
    let home = file(BIG);
    let n = Now {
        task: Some(TaskKind::Reason),
        scale: with_room(free_room()),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        Plan::Load {
            model: file(REASONER),
            stand_in: Some(StandIn::BestFor(TaskKind::Reason))
        },
        "nothing runs: the reasoner starts for a reasoning task"
    );
    let on_home = Now {
        loaded: Some((&home, None)),
        ..n
    };
    assert_eq!(
        plan(on_home),
        Plan::Later {
            model: file(REASONER),
            stand_in: Some(StandIn::BestFor(TaskKind::Reason))
        },
        "the pick runs: the reply stays on it and the reasoner loads when the chat is quiet"
    );
    let chat = Now {
        task: Some(TaskKind::Chat),
        ..on_home
    };
    assert_eq!(plan(chat), Plan::Keep, "everyday chat stays on the pick");
    let off = Now {
        dynamic: false,
        ..on_home
    };
    assert_eq!(
        plan(off),
        Plan::Keep,
        "Dynamic off: the pick answers everything"
    );
}

#[test]
fn a_model_picked_for_a_task_stays_for_chat_and_a_game_still_wins() {
    let disk = task_disk();
    let home = file(BIG);
    let reasoner = file(REASONER);
    let on_reasoner = Now {
        loaded: Some((&reasoner, Some(StandIn::BestFor(TaskKind::Reason)))),
        task: Some(TaskKind::Chat),
        scale: with_room(free_room()),
        ..now(&home, &disk)
    };
    // A warm reasoner already answering stays for everyday chat; thinking is
    // disabled on light chat so small talk does not pay "Thought for Ns".
    assert_eq!(
        plan(on_reasoner),
        Plan::Keep,
        "keep the warm reasoner for casual; do not swap mid-hangout"
    );
    let off = Now {
        dynamic: false,
        ..on_reasoner
    };
    assert_eq!(
        plan(off),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "turning Dynamic off brings the pick back now when it is lighter than the specialist"
    );
    let game = Now {
        scale: Scale {
            gaming: true,
            ..Scale::default()
        },
        task: Some(TaskKind::Reason),
        ..on_reasoner
    };
    assert_eq!(
        plan(game),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Gaming)
        }
    );
}

#[test]
fn a_model_that_kept_missing_a_task_is_no_longer_picked_for_it() {
    let disk = task_disk();
    let home = file(BIG);
    let mut marks = Marks::new();
    marks.note(m(REASONER).id, TaskKind::Reason, false);
    let n = Now {
        loaded: Some((&home, None)),
        task: Some(TaskKind::Reason),
        marks: &marks,
        ..now(&home, &disk)
    };
    assert_eq!(plan(n), Plan::Keep, "one miss puts it inside the margin");
}

#[test]
fn the_row_says_what_the_task_model_is_for() {
    assert_eq!(
        StandIn::BestFor(TaskKind::Code).line(),
        "Running a model that's stronger at coding than your pick. Turn off Dynamic to always use your pick."
    );
}

#[test]
fn background_work_keeps_whatever_is_loaded() {
    let disk = disk();
    let home = file(BIG);
    let small = file(SMALL);
    let base = Now {
        need: Need::Background,
        ..now(&home, &disk)
    };
    // The small stand-in stays, though the pick would come back for a chat.
    let on_small = Now {
        loaded: Some((&small, Some(StandIn::LowBattery))),
        ..base
    };
    assert_eq!(plan(on_small), Plan::Keep);
    assert_eq!(
        plan(Now {
            need: Need::Normal,
            ..on_small
        }),
        Plan::Later {
            model: home.clone(),
            stand_in: None
        }
    );
    // A low battery doesn't swap the loaded pick out for it either.
    assert_eq!(
        plan(Now {
            loaded: Some((&home, None)),
            low_battery: true,
            ..base
        }),
        Plan::Keep
    );
}

#[test]
fn the_gaming_model_is_the_one_a_game_would_swap_to() {
    let disk = disk();
    let home = file(BIG);
    let n = Now {
        scale: Scale {
            gaming: true,
            ..Scale::default()
        },
        ..now(&home, &disk)
    };
    let Plan::Load { model, .. } = plan(n) else {
        panic!("a game with nothing loaded starts a model");
    };
    assert_eq!(gaming_model(&home, &disk), Some(model));
    assert_eq!(gaming_model(&file(SMALL), &disk), None, "nothing lighter");
    assert_eq!(gaming_model(Path::new("/models/unknown.gguf"), &disk), None);
}

#[test]
fn a_game_takes_the_lightest_gaming_safe_model_over_a_lighter_one_that_isnt() {
    let safe = m(SMALL);
    assert!(
        safe.profile.gaming_safe,
        "the catalog marks e2b gaming-safe"
    );
    let weak: &'static LocalModel = Box::leak(Box::new(LocalModel {
        id: "weak",
        file: "weak.gguf",
        run_mb: 1_000,
        profile: local_setup::LocalProfile {
            gaming_safe: false,
            ..safe.profile
        },
        ..*safe
    }));
    let disk = vec![
        (weak, PathBuf::from("/models/weak.gguf")),
        (safe, file(SMALL)),
    ];
    assert_eq!(gaming_below(m(BIG), &disk), Some(file(SMALL)));
    assert_eq!(
        gaming_below(m(BIG), &disk[..1]),
        Some(PathBuf::from("/models/weak.gguf")),
        "with no gaming-safe model, the lightest still stands in"
    );
}

use super::super::local_scale::{chat_tier, helper_turn, Source, SpeedQuality};

#[test]
fn a_speed_ask_loads_the_fastest_pair_that_fits_below_the_pick() {
    let disk = disk();
    let home = file(MID);
    let n = Now {
        scale: with_room(free_room()),
        chat: Some((SpeedQuality::Speed, Source::Words)),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Asked(SpeedQuality::Speed, Source::Words))
        }
    );
    assert_eq!(
        ask_outcome(&n),
        Some(AskOutcome::Got(SpeedQuality::Speed, Source::Words))
    );
    // The pick already the smallest: it stays, and the ask says no faster
    // model fits.
    let small = file(SMALL);
    let on_small = Now { home: &small, ..n };
    assert_eq!(
        plan(on_small),
        Plan::Load {
            model: small.clone(),
            stand_in: None
        }
    );
    assert_eq!(
        ask_outcome(&on_small),
        Some(AskOutcome::Refused(SpeedQuality::Speed, Refused::NoRoom))
    );
}

#[test]
fn a_performance_ask_loads_the_bigger_pair_now_past_the_cooldown_and_with_dynamic_off() {
    let disk = disk();
    let home = file(MID);
    let n = Now {
        loaded: Some((&home, None)),
        loaded_paired: true,
        scale: with_room(free_room()),
        need: Need::Normal,
        dynamic: false,
        secs_since_swap: 5,
        ..now(&home, &disk)
    };
    assert_eq!(plan(n), Plan::Keep, "no ask: the pick stays");
    let asked = Now {
        chat: Some((SpeedQuality::Quality, Source::Words)),
        ..n
    };
    assert_eq!(
        plan(asked),
        Plan::Load {
            model: file(BIG),
            stand_in: Some(StandIn::Asked(SpeedQuality::Quality, Source::Words))
        }
    );
    assert_eq!(
        ask_outcome(&asked),
        Some(AskOutcome::Got(SpeedQuality::Quality, Source::Words))
    );
    // On battery (not low) and with a busy CPU it still loads, at a usable
    // speed on the GPU.
    let battery = local_scale::Room {
        on_battery: true,
        cpu_busy_pct: Some(90),
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            scale: Scale {
                saving: true,
                room: Some(battery),
                ..Scale::default()
            },
            ..asked
        }),
        Plan::Load {
            model: file(BIG),
            stand_in: Some(StandIn::Asked(SpeedQuality::Quality, Source::Words))
        }
    );
    // In RAM alone the 12B runs at 3 tok/s, under the floor: no step up.
    let ram_only = local_scale::Room {
        free_vram_mb: None,
        ..free_room()
    };
    let slow = Now {
        loaded: None,
        scale: with_room(ram_only),
        ..asked
    };
    assert_eq!(
        plan(slow),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        }
    );
    assert_eq!(
        ask_outcome(&slow),
        Some(AskOutcome::Refused(SpeedQuality::Quality, Refused::NoRoom))
    );
}

#[test]
fn a_performance_ask_whose_drafter_does_not_fit_loads_the_bigger_model_alone() {
    let disk = disk();
    let home = file(MID);
    // 10,500 MB of VRAM: the 12B alone fits with headroom (10,447 MB), but
    // not with its drafter (11,525 MB). The drafter stays off at launch, so
    // the ask still gets the 12B.
    let room = local_scale::Room {
        free_vram_mb: Some(19_500),
        free_ram_mb: 0,
        ..free_room()
    };
    let n = Now {
        scale: with_room(room),
        chat: Some((SpeedQuality::Quality, Source::Words)),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        Plan::Load {
            model: file(BIG),
            stand_in: Some(StandIn::Asked(SpeedQuality::Quality, Source::Words))
        }
    );
    assert_eq!(
        ask_outcome(&n),
        Some(AskOutcome::Got(SpeedQuality::Quality, Source::Words))
    );
}

#[test]
fn a_speed_ask_while_a_bigger_model_runs_loads_the_smaller_one_now() {
    let disk = disk();
    let home = file(MID);
    let big = file(BIG);
    let n = Now {
        loaded: Some((&big, Some(StandIn::Performance))),
        loaded_paired: true,
        scale: with_room(free_room()),
        need: Need::Hard,
        secs_since_swap: 5,
        ..now(&home, &disk)
    };
    assert_eq!(plan(n), Plan::Keep, "no ask: the bigger model stays");
    assert_eq!(
        plan(Now {
            chat: Some((SpeedQuality::Speed, Source::Pin)),
            ..n
        }),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Asked(SpeedQuality::Speed, Source::Pin))
        }
    );
    // A chat set to Balance runs the pick, now.
    let balance = Now {
        chat: Some((SpeedQuality::Balanced, Source::Pin)),
        ..n
    };
    assert_eq!(
        plan(balance),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        }
    );
    assert_eq!(
        ask_outcome(&balance),
        Some(AskOutcome::Got(SpeedQuality::Balanced, Source::Pin))
    );
}

#[test]
fn keep_loaded_a_low_battery_a_game_and_a_reply_in_flight_beat_an_ask() {
    let disk = disk();
    let home = file(MID);
    let n = Now {
        loaded: Some((&home, None)),
        scale: with_room(free_room()),
        chat: Some((SpeedQuality::Speed, Source::Pin)),
        ..now(&home, &disk)
    };
    let kept = Now {
        kept_loaded: true,
        ..n
    };
    assert_eq!(plan(kept), Plan::Keep);
    assert_eq!(
        ask_outcome(&kept),
        Some(AskOutcome::Refused(
            SpeedQuality::Speed,
            Refused::KeptLoaded
        ))
    );
    let forced = Now { forced: true, ..n };
    assert_eq!(plan(forced), Plan::Keep);
    assert_eq!(
        ask_outcome(&forced),
        Some(AskOutcome::Refused(SpeedQuality::Speed, Refused::Forced))
    );
    let busy = Now { in_flight: 1, ..n };
    assert_eq!(plan(busy), Plan::Keep);
    assert_eq!(
        ask_outcome(&busy),
        Some(AskOutcome::Refused(
            SpeedQuality::Speed,
            Refused::Busy(Source::Pin)
        ))
    );
    // The app's own background requests don't hold an ask back; another
    // chat's reply beside them still does.
    let helpers = Now {
        in_flight: 2,
        background_in_flight: 2,
        ..n
    };
    assert_eq!(
        plan(helpers),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Asked(SpeedQuality::Speed, Source::Pin))
        }
    );
    assert_eq!(
        ask_outcome(&helpers),
        Some(AskOutcome::Got(SpeedQuality::Speed, Source::Pin))
    );
    let beside = Now {
        in_flight: 3,
        background_in_flight: 2,
        ..n
    };
    assert_eq!(plan(beside), Plan::Keep);
    assert_eq!(
        ask_outcome(&beside),
        Some(AskOutcome::Refused(
            SpeedQuality::Speed,
            Refused::Busy(Source::Pin)
        ))
    );
    let low = Now {
        low_battery: true,
        chat: Some((SpeedQuality::Quality, Source::Pin)),
        ..n
    };
    assert_eq!(
        plan(low),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::LowBattery)
        }
    );
    assert_eq!(
        ask_outcome(&low),
        None,
        "the low battery's own line says why"
    );
    let game = Now {
        scale: Scale {
            gaming: true,
            ..with_room(free_room())
        },
        chat: Some((SpeedQuality::Quality, Source::Words)),
        ..n
    };
    assert_eq!(
        plan(game),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Gaming)
        }
    );
}

#[test]
fn words_in_the_turn_beat_the_chat_setting_and_helpers_and_length_asks_read_none() {
    use SpeedQuality::{Balanced, Quality, Speed};
    assert_eq!(
        chat_tier("Think hard about this proof", false, false, Some(Speed)),
        Some((Quality, Source::Words))
    );
    assert_eq!(
        chat_tier("be quick: what's 2+2?", false, false, Some(Quality)),
        Some((Speed, Source::Words))
    );
    assert_eq!(
        chat_tier("what's 2+2?", false, false, Some(Balanced)),
        Some((Balanced, Source::Pin))
    );
    assert_eq!(chat_tier("what's 2+2?", false, false, None), None);
    assert_eq!(
        chat_tier("Keep it short, please.", false, false, None),
        None
    );
    assert_eq!(
        chat_tier("Keep it short, please.", false, false, Some(Quality)),
        Some((Quality, Source::Pin))
    );
    assert_eq!(
        chat_tier("keep it short and keep it quick", false, false, None),
        Some((Speed, Source::Words))
    );
    // Care-first reads no words; the setting still counts.
    assert_eq!(chat_tier("be quick", true, false, None), None);
    assert_eq!(
        chat_tier("be quick", true, false, Some(Quality)),
        Some((Quality, Source::Pin))
    );
    // A helper's brief is another model's text.
    assert_eq!(chat_tier("Be quick. Think hard.", false, true, None), None);
    assert!(helper_turn("chat:quick", "shell-a"));
    assert!(helper_turn("chat:default", "shell-a/task-1"));
    assert!(!helper_turn("chat:default", "shell-a"));
}

#[test]
fn keep_it_short_alone_and_a_helpers_brief_swap_nothing() {
    let disk = disk();
    let home = file(MID);
    let base = Now {
        loaded: Some((&home, None)),
        scale: with_room(free_room()),
        ..now(&home, &disk)
    };
    let short = Now {
        chat: chat_tier("Explain DNS. Keep it short.", false, false, None),
        ..base
    };
    assert_eq!(plan(short), Plan::Keep);
    let helper = Now {
        chat: chat_tier(
            "goal: be quick, list the files",
            false,
            helper_turn("chat:quick", "shell-a/task-1"),
            None,
        ),
        ..base
    };
    assert_eq!(plan(helper), Plan::Keep);
    let person = Now {
        chat: chat_tier("Explain DNS, just quickly.", false, false, None),
        ..base
    };
    assert_eq!(
        plan(person),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Asked(SpeedQuality::Speed, Source::Words))
        }
    );
}

#[test]
fn the_mode_follows_the_tier_a_chat_asked_for_before_dynamic_off() {
    let calm = Scale::default();
    assert_eq!(
        mode(
            Some(StandIn::Asked(SpeedQuality::Quality, Source::Words)),
            &calm,
            false
        ),
        local_scale::Mode::Performance
    );
    assert_eq!(
        mode(
            Some(StandIn::Asked(SpeedQuality::Speed, Source::Pin)),
            &calm,
            false
        ),
        local_scale::Mode::Speed
    );
    assert_eq!(
        local_scale::Mode::Speed.line(),
        "Mode: Speed. A chat asked for speed, so the fastest model that fits answers it."
    );
    assert_eq!(
        StandIn::Asked(SpeedQuality::Speed, Source::Pin).line(),
        "Running a faster model than your pick because a chat is set to Speed. Other chats get your pick again."
    );
    assert_eq!(
        StandIn::Asked(SpeedQuality::Quality, Source::Words).line(),
        "Running a bigger model than your pick because a chat asked for Performance. Other chats get your pick again."
    );
}

#[test]
fn a_performance_ask_on_a_low_battery_loads_nothing_bigger_even_with_no_smaller_model() {
    let disk = disk();
    let home = file(SMALL);
    let n = Now {
        low_battery: true,
        scale: with_room(free_room()),
        chat: Some((SpeedQuality::Quality, Source::Words)),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        }
    );
    let ask = ask_outcome(&n);
    assert_eq!(
        ask,
        Some(AskOutcome::Refused(
            SpeedQuality::Quality,
            Refused::LowBattery
        ))
    );
    assert_eq!(
        super::super::local_live::chat_line("Gemma 4 E2B", true, None, ask),
        "Gemma 4 E2B"
    );
    // A chat set to Performance, with the pick running: it stays.
    let pinned = Now {
        loaded: Some((&home, None)),
        loaded_paired: true,
        chat: Some((SpeedQuality::Quality, Source::Pin)),
        ..n
    };
    assert_eq!(plan(pinned), Plan::Keep);
    // Charged again, the same ask steps up.
    assert_eq!(
        plan(Now {
            low_battery: false,
            ..n
        }),
        Plan::Load {
            model: file(BIG),
            stand_in: Some(StandIn::Asked(SpeedQuality::Quality, Source::Words))
        }
    );
}

#[test]
fn a_speed_ask_for_the_model_already_running_keeps_it_and_the_line_says_it_got_speed() {
    let disk = disk();
    let home = file(MID);
    let small = file(SMALL);
    // A light turn while saving power loaded E2B as a stand-in.
    let saving = Now {
        loaded: Some((&small, Some(StandIn::Lighter))),
        loaded_paired: true,
        scale: Scale {
            saving: true,
            ..with_room(free_room())
        },
        chat: Some((SpeedQuality::Speed, Source::Words)),
        ..now(&home, &disk)
    };
    // Too little memory for the pick: E2B stood in. 700 MB free with E2B's
    // pair (4,307 MB) resident leaves 5,007 MB: E4B even alone (5,868 MB)
    // doesn't fit, E2B does.
    let tight = Now {
        loaded: Some((&small, Some(StandIn::Tight))),
        scale: with_room(local_scale::Room {
            free_vram_mb: Some(700),
            free_ram_mb: 0,
            ..free_room()
        }),
        chat: Some((SpeedQuality::Speed, Source::Pin)),
        ..saving
    };
    for (n, source) in [(saving, Source::Words), (tight, Source::Pin)] {
        assert_eq!(plan(n), Plan::Keep, "{source:?}");
        assert_eq!(target_model(&n), small, "{source:?}");
        let ask = ask_outcome(&n).expect("an ask");
        assert_eq!(ask, AskOutcome::Got(SpeedQuality::Speed, source));
        let running = n.loaded.map(|(p, _)| p.to_path_buf());
        let met = running == Some(target_model(&n));
        let _because = match source {
            Source::Words => "you asked for a quick answer",
            Source::Pin => "this chat is set to it",
        };
        assert_eq!(
            super::super::local_live::chat_line(
                "Gemma 4 E2B",
                true,
                n.loaded.and_then(|(_, why)| why),
                Some(super::super::local_live::settle(ask, met)),
            ),
            "Gemma 4 E2B"
        );
        assert!(met, "{source:?}: ask landed on the running model");
    }
}

#[test]
fn a_speed_ask_sizes_each_model_alone() {
    let disk = disk();
    let home = file(MID);
    // 4,100 MB of VRAM and no RAM to spare: E2B alone (3,888 MB) fits,
    // though its pair (4,307 MB) doesn't. Its drafter stays off at launch,
    // so the ask loads E2B alone.
    let room = local_scale::Room {
        free_vram_mb: Some(4_100),
        free_ram_mb: 0,
        ..free_room()
    };
    let n = Now {
        scale: with_room(room),
        chat: Some((SpeedQuality::Speed, Source::Words)),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Asked(SpeedQuality::Speed, Source::Words))
        }
    );
    assert_eq!(
        ask_outcome(&n),
        Some(AskOutcome::Got(SpeedQuality::Speed, Source::Words))
    );
}

#[test]
fn a_side_answer_and_the_tell_main_text_read_no_tier_from_model_text() {
    use super::super::intent::{side_prompt, tell_main_text};
    let side = "shell-a~side-1";
    assert!(helper_turn("chat:default", side));
    assert!(!helper_turn("chat:default", "shell-a"));
    let prompt = side_prompt("what's a mutex?", "fix the build", "Take your time reading");
    assert_eq!(
        chat_tier(&prompt, false, helper_turn("chat:default", side), None),
        None
    );
    // The answer is the side model's words; the question is the person's.
    let told = tell_main_text("what's a mutex?", "Take your time: think hard about locks.");
    assert_eq!(chat_tier(&told, false, false, None), None);
    assert_eq!(
        chat_tier(&told, false, false, Some(SpeedQuality::Speed)),
        Some((SpeedQuality::Speed, Source::Pin))
    );
    let quick = tell_main_text("be quick: what's a mutex?", "A lock. Think hard about it.");
    assert_eq!(
        chat_tier(&quick, false, false, None),
        Some((SpeedQuality::Speed, Source::Words))
    );
}

/// A GPU with `vram` MB free and no RAM to spare, so only the GPU counts.
fn gpu_room(vram: u64) -> Scale {
    with_room(local_scale::Room {
        free_vram_mb: Some(vram),
        free_ram_mb: 0,
        ..free_room()
    })
}

#[test]
fn a_picture_loads_the_model_that_can_see_it_and_steps_down_when_it_cannot_fit() {
    let disk = disk();
    let home = file(MID);
    let mid = file(MID);
    // The E4B runs with its drafter; its projector is on disk, so is the
    // E2B's, and the 12B's isn't.
    let seeing = [MID, SMALL];
    let running = Now {
        loaded: Some((&mid, None)),
        loaded_paired: true,
        ..now(&home, &disk)
    };
    // Freeing the E4B pair (6,288) and 1,100 more fits it alone with its
    // projector (6,955): the pick reloads with it.
    assert_eq!(
        vision_plan(
            &Now {
                scale: gpu_room(1_100),
                ..running
            },
            &seeing
        ),
        Some(Plan::Load {
            model: mid.clone(),
            stand_in: None
        })
    );
    // 500 more doesn't: the E2B alone with its projector (4,971) does.
    let tight = Now {
        scale: gpu_room(500),
        ..running
    };
    assert_eq!(
        vision_plan(&tight, &seeing),
        Some(Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Vision)
        })
    );
    // A start refused the E2B: nothing left can see it.
    let small = [file(SMALL)];
    assert_eq!(
        vision_plan(
            &Now {
                refused: &small,
                ..tight
            },
            &seeing
        ),
        None
    );
    // Nothing else can see pictures, or nothing fits.
    assert_eq!(vision_plan(&tight, &[MID]), None);
    assert_eq!(vision_plan(&running, &[]), None);
    let full = Now {
        loaded: None,
        scale: gpu_room(4_900),
        ..running
    };
    assert_eq!(vision_plan(&full, &seeing), None);
    // 5,000 MB fits the E2B alone with its projector (4,971), sized without
    // the drafter that stays off at launch.
    assert_eq!(
        vision_plan(
            &Now {
                scale: gpu_room(5_000),
                ..full
            },
            &seeing
        ),
        Some(Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Tight)
        })
    );
    // Without a room reading the launch decides: the pick loads its own.
    assert_eq!(
        vision_plan(&running, &seeing),
        Some(Plan::Load {
            model: mid.clone(),
            stand_in: None
        })
    );
    // A reply in flight keeps its model, past which a picture loads at once,
    // inside the cooldown too.
    assert_eq!(
        vision_plan(
            &Now {
                in_flight: 1,
                ..running
            },
            &seeing
        ),
        None
    );
    assert_eq!(
        vision_plan(
            &Now {
                secs_since_swap: 5,
                ..tight
            },
            &seeing
        ),
        Some(Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Vision)
        })
    );
}

#[test]
fn keep_loaded_a_forced_file_a_low_battery_and_a_game_keep_their_model_for_a_picture() {
    let disk = disk();
    let home = file(MID);
    let mid = file(MID);
    let running = Now {
        loaded: Some((&mid, None)),
        scale: gpu_room(0),
        ..now(&home, &disk)
    };
    let kept = Now {
        kept_loaded: true,
        ..running
    };
    // The pick may load its own projector, and no other model loads.
    assert_eq!(
        vision_plan(&kept, &[MID, SMALL]),
        Some(Plan::Load {
            model: mid.clone(),
            stand_in: None
        })
    );
    assert_eq!(vision_plan(&kept, &[SMALL]), None);
    let forced = Now {
        forced: true,
        ..running
    };
    assert_eq!(vision_plan(&forced, &[SMALL]), None);
    // A game runs the lightest gaming model: only it may see.
    let gaming = Now {
        scale: Scale {
            gaming: true,
            ..Scale::default()
        },
        ..running
    };
    assert_eq!(
        vision_plan(&gaming, &[MID, SMALL]),
        Some(Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Gaming)
        })
    );
    assert_eq!(vision_plan(&gaming, &[MID]), None);
    let low = Now {
        low_battery: true,
        ..running
    };
    assert_eq!(vision_plan(&low, &[MID]), None);
    assert_eq!(
        StandIn::Vision.line(),
        "Running a model that can see the picture your pick can't. Your pick comes back once the chat is quiet."
    );
}

#[test]
fn vision_helper_off_still_plans_a_seeing_model() {
    let dir = tmp("helper-off");
    std::fs::write(dir.join("vision_helper.toml"), "enabled = false\n").unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let disk = disk();
    let home = file(MID);
    let mid = file(MID);
    let seeing = [MID, SMALL];
    let running = Now {
        loaded: Some((&mid, None)),
        loaded_paired: true,
        ..now(&home, &disk)
    };
    let tight = Now {
        scale: gpu_room(500),
        ..running
    };
    assert_eq!(
        vision_plan(&tight, &seeing),
        Some(Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::Vision)
        })
    );
}

#[test]
fn vision_helper_on_leaves_the_blind_actor_in_place() {
    let dir = tmp("helper-on");
    std::fs::write(dir.join("vision_helper.toml"), "enabled = true\n").unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let disk = disk();
    let home = file(MID);
    let mid = file(MID);
    let seeing = [MID, SMALL];
    let running = Now {
        loaded: Some((&mid, None)),
        loaded_paired: true,
        ..now(&home, &disk)
    };
    let tight = Now {
        scale: gpu_room(500),
        ..running
    };
    assert_eq!(vision_plan(&tight, &seeing), None);
}

#[test]
fn explicit_adult_specialist_never_sticks_for_code_file_or_casual_turns() {
    const QWEN_CODER: &str = "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m";
    const HERMES_ADULT: &str = "nous-hermes4-14b-abliterated-q4_k_m";
    let qwen = file(QWEN_CODER);
    let hermes = file(HERMES_ADULT);
    let on_disk = vec![
        (m(QWEN_CODER), qwen.clone()),
        (m(HERMES_ADULT), hermes.clone()),
    ];

    // Turn 1 (explicit): swaps immediately from Qwen3.6 35B to Hermes 4 14B.
    let turn1 = Now {
        loaded: Some((&qwen, None)),
        secs_since_swap: 10,
        task: Some(TaskKind::Adult),
        ..now(&qwen, &on_disk)
    };
    assert_eq!(
        plan(turn1),
        Plan::Load {
            model: hermes.clone(),
            stand_in: Some(StandIn::BestFor(TaskKind::Adult)),
        }
    );

    // Turn 2 (code): leaves Hermes 4 14B immediately for Qwen3.6 35B, even inside cooldown.
    let turn2 = Now {
        loaded: Some((&hermes, Some(StandIn::BestFor(TaskKind::Adult)))),
        secs_since_swap: 10,
        task: Some(TaskKind::Code),
        ..now(&qwen, &on_disk)
    };
    assert_eq!(
        plan(turn2),
        Plan::Load {
            model: qwen.clone(),
            stand_in: None,
        }
    );

    // Turn 3 (file task -> TaskKind::Code): stays on Qwen3.6 35B.
    let turn3 = Now {
        loaded: Some((&qwen, None)),
        secs_since_swap: 10,
        task: Some(TaskKind::Code),
        ..now(&qwen, &on_disk)
    };
    assert_eq!(plan(turn3), Plan::Keep);

    // Turn 4 (casual): also leaves Hermes immediately if Hermes was running, and stays on home otherwise.
    let casual_after_hermes = Now {
        loaded: Some((&hermes, Some(StandIn::BestFor(TaskKind::Adult)))),
        secs_since_swap: 10,
        task: Some(TaskKind::Chat),
        ..now(&qwen, &on_disk)
    };
    assert_eq!(
        plan(casual_after_hermes),
        Plan::Load {
            model: qwen.clone(),
            stand_in: None,
        }
    );
    let turn4 = Now {
        loaded: Some((&qwen, None)),
        secs_since_swap: 10,
        task: Some(TaskKind::Chat),
        ..now(&qwen, &on_disk)
    };
    assert_eq!(plan(turn4), Plan::Keep);
}

#[test]
fn overlapping_guards_use_refcounts_and_coding_only_filters_chat_and_vision() {
    let latch = RefLatch::new();
    assert!(!latch.get());
    latch.arm();
    latch.arm();
    assert!(latch.get());
    latch.release();
    assert!(latch.get(), "first release must leave outer hold active");
    latch.release();
    assert!(!latch.get(), "second release clears latch");
    latch.release();
    assert!(!latch.get(), "releasing at zero must not underflow");

    let coding = local_setup::local_models()
        .iter()
        .find(|m| local_setup::use_case(m.id) == local_setup::UseCase::Coding)
        .expect("catalog has a coding model");
    let non_coding_fast = m(SMALL);
    assert_ne!(
        local_setup::use_case(non_coding_fast.id),
        local_setup::UseCase::Coding
    );
    let home_model = m(BIG);
    let on_disk = vec![
        (home_model, file(BIG)),
        (coding, PathBuf::from("/models").join(coding.file)),
        (non_coding_fast, file(SMALL)),
    ];
    let home = file(BIG);
    let mut ask = now(&home, &on_disk);
    ask.scale.room = Some(free_room());
    ask.chat = Some((SpeedQuality::Speed, Source::Words));

    let got_unrestricted = chat_target(
        &ask,
        home_model,
        SpeedQuality::Speed,
        Source::Words,
        0,
        false,
    );
    assert_ne!(
        got_unrestricted.as_ref().map(|(p, _)| p.clone()),
        Some(file(BIG))
    );
    let got_coding_only = chat_target(
        &ask,
        home_model,
        SpeedQuality::Speed,
        Source::Words,
        0,
        true,
    );
    assert_ne!(
        got_coding_only.as_ref().map(|(p, _)| p.clone()),
        Some(file(SMALL)),
        "coding_only must exclude non-coding speed stand-ins"
    );

    let tight = Now {
        scale: Scale {
            room: Some(Room {
                free_vram_mb: Some(m(MID).run_mb + 2_000),
                free_ram_mb: 16_000,
                cpu_busy_pct: Some(5),
                on_battery: false,
                unified: false,
            }),
            ..Scale::default()
        },
        ..now(&home, &on_disk)
    };
    let seeing = [MID, SMALL];
    assert!(vision_plan_with(&tight, &seeing, false).is_some());
    assert_eq!(
        vision_plan_with(&tight, &seeing, true),
        None,
        "coding_only must reject non-coding vision fallbacks"
    );
}

#[test]
fn an_18_plus_turn_leaves_a_plain_hermes_pick_for_the_abliterated_model_on_disk() {
    // The chat's pick is a stock Hermes 4 file from outside the catalog: no
    // abliterated mark, so it still refuses.
    let hermes = PathBuf::from("/models/Hermes-4-14B-Q4_K_M.gguf");
    assert!(!uncensored(&hermes));
    assert!(uncensored(&file("nous-hermes4-14b-abliterated-q4_k_m")));
    assert!(uncensored(Path::new(
        "/models/Some-Model-14B-heretic.Q4_K_M.gguf"
    )));
    assert!(uncensored(Path::new("/models/Other-7B-Uncensored.gguf")));
    let disk = disk();
    let adult = Now {
        loaded: Some((&hermes, None)),
        task: Some(TaskKind::Adult),
        ..now(&hermes, &disk)
    };
    assert_eq!(
        plan(adult),
        Plan::Load {
            model: file(BIG),
            stand_in: Some(StandIn::BestFor(TaskKind::Adult)),
        },
        "the best abliterated model at 18+ chat takes the turn"
    );
    // Keep loaded and Dynamic off still never leave an 18+ turn on it.
    let kept = Now {
        kept_loaded: true,
        dynamic: false,
        ..adult
    };
    assert_eq!(target_model(&kept), file(BIG));
    // A clean turn stays on the pick.
    let chat = Now {
        task: Some(TaskKind::Chat),
        ..adult
    };
    assert_eq!(plan(chat), Plan::Keep);
    // Nothing uncensored on disk: the planner can't help, and the route's
    // plain notice answers instead (`adult::no_local_notice`).
    assert!(!uncensored_ready(&hermes, &[]));
    assert!(uncensored_ready(&file(BIG), &[]));
}

#[test]
fn an_18_plus_turn_never_falls_back_to_official_coding_or_reasoning_stock() {
    const CODER: &str = "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m";
    const SMALL_CODER: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
    const DEVSTRAL: &str = "devstral-small2-24b-q4_k_m";
    const REASONER: &str = "mistral-ministral3-14b-reasoning-q4_k_m";
    const SMALL_REASONER: &str = "mistral-ministral3-8b-reasoning-q4_k_m";
    const DEDICATED: &str = "nous-hermes4-14b-abliterated-q4_k_m";
    let coder = file(CODER);
    let dedicated = file(DEDICATED);
    let on_disk = vec![
        (m(CODER), coder.clone()),
        (m(SMALL_CODER), file(SMALL_CODER)),
        (m(DEVSTRAL), file(DEVSTRAL)),
        (m(REASONER), file(REASONER)),
        (m(SMALL_REASONER), file(SMALL_REASONER)),
        (m(DEDICATED), dedicated.clone()),
    ];
    assert!(!uncensored(&coder));
    assert!(!dedicated_uncensored(&coder));
    assert!(!uncensored(&file(SMALL_CODER)));
    assert!(!uncensored(&file(DEVSTRAL)));
    assert!(!uncensored(&file(REASONER)));
    assert!(!uncensored(&file(SMALL_REASONER)));
    assert!(dedicated_uncensored(&dedicated));
    assert_eq!(
        plan(Now {
            loaded: Some((&coder, None)),
            task: Some(TaskKind::Adult),
            ..now(&coder, &on_disk)
        }),
        Plan::Load {
            model: dedicated.clone(),
            stand_in: Some(StandIn::BestFor(TaskKind::Adult)),
        }
    );
    // Official stock alone cannot take a refusal-prone turn.
    let official_only = vec![
        (m(CODER), coder.clone()),
        (m(SMALL_CODER), file(SMALL_CODER)),
        (m(DEVSTRAL), file(DEVSTRAL)),
        (m(REASONER), file(REASONER)),
        (m(SMALL_REASONER), file(SMALL_REASONER)),
    ];
    assert!(!uncensored_ready(&coder, &official_only));
}

#[test]
fn an_18_plus_turn_can_keep_the_dedicated_e2b_loaded() {
    let e2b = file(SMALL);
    let e4b = file(MID);
    let on_disk = vec![(m(SMALL), e2b.clone()), (m(MID), e4b.clone())];
    assert!(dedicated_uncensored(&e2b));
    assert!(dedicated_uncensored(&e4b));
    assert_eq!(
        plan(Now {
            loaded: Some((&e2b, None)),
            task: Some(TaskKind::Adult),
            ..now(&e2b, &on_disk)
        }),
        Plan::Keep
    );
    assert_eq!(
        plan(Now {
            loaded: Some((&e4b, None)),
            task: Some(TaskKind::Chat),
            ..now(&e4b, &on_disk)
        }),
        Plan::Keep,
        "a normal ask stays on the everyday model"
    );
}

#[test]
fn an_18_plus_turn_keeps_the_dedicated_e2b_with_limited_vram() {
    let e2b = file(SMALL);
    let e4b = file(MID);
    let on_disk = vec![(m(SMALL), e2b.clone()), (m(MID), e4b.clone())];
    assert!(dedicated_uncensored(&e2b));
    assert!(dedicated_uncensored(&e4b));
    // E2B is loaded (3_888 MB) and 1_500 MB of VRAM is free: starting E4B
    // (5_868 MB) would not fit, while E2B still does.
    let tight = local_scale::Room {
        free_vram_mb: Some(1_500),
        free_ram_mb: 0,
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            loaded: Some((&e2b, None)),
            task: Some(TaskKind::Adult),
            scale: with_room(tight),
            ..now(&e2b, &on_disk)
        }),
        Plan::Keep,
        "keep the fitting E2B instead of starting the larger E4B"
    );
}

#[test]
fn an_18_plus_turn_keeps_the_loaded_e2b_when_the_larger_model_cannot_fit() {
    let e2b = file(SMALL);
    let e4b = file(MID);
    let on_disk = vec![(m(MID), e4b.clone())];
    assert!(uncensored(&e2b));
    assert!(dedicated_uncensored(&e2b));
    assert!(dedicated_uncensored(&e4b));
    let tight = local_scale::Room {
        free_vram_mb: Some(500),
        free_ram_mb: 0,
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            loaded: Some((&e2b, None)),
            task: Some(TaskKind::Adult),
            scale: with_room(tight),
            ..now(&e2b, &on_disk)
        }),
        Plan::Keep,
        "keep the loaded abliterated model rather than unload for a dedicated model that does not fit"
    );
}

#[test]
fn coding_only_and_non_coding_only_override_kept_loaded_and_respect_hardware_and_safety_gates() {
    const CODING_BIG: &str = "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m";
    const CODING_SMALL: &str = "devstral-small2-24b-q4_k_m";
    let coding_big = file(CODING_BIG);
    let coding_small = file(CODING_SMALL);
    let chat_big = file(BIG);
    let chat_small = file(SMALL);
    let on_disk = vec![
        (m(CODING_BIG), coding_big.clone()),
        (m(CODING_SMALL), coding_small.clone()),
        (m(BIG), chat_big.clone()),
        (m(SMALL), chat_small.clone()),
    ];

    // 1. non_coding_only() with coding home + kept_loaded: must NEVER leak coding home.
    {
        let _g = NonCodingOnlyGuard::arm(true);
        let kept_coding_home = Now {
            kept_loaded: true,
            ..now(&coding_big, &on_disk)
        };
        assert_eq!(
            plan(kept_coding_home),
            Plan::Load {
                model: chat_big.clone(),
                stand_in: Some(StandIn::BestFor(TaskKind::Chat)),
            }
        );

        // Non-coding home stays untouched under non_coding_only().
        assert_eq!(
            plan(Now {
                kept_loaded: true,
                ..now(&chat_big, &on_disk)
            }),
            Plan::Load {
                model: chat_big.clone(),
                stand_in: None,
            }
        );

        // Hardware/safety gates still apply when replacing coding home:
        // (a) low_battery picks smallest non-coding model.
        assert_eq!(
            plan(Now {
                low_battery: true,
                ..now(&coding_big, &on_disk)
            }),
            Plan::Load {
                model: chat_small.clone(),
                stand_in: Some(StandIn::LowBattery),
            }
        );
        // (b) gaming picks gaming-safe non-coding model.
        assert_eq!(
            plan(Now {
                scale: Scale {
                    gaming: true,
                    ..Scale::default()
                },
                ..now(&coding_big, &on_disk)
            }),
            Plan::Load {
                model: chat_small.clone(),
                stand_in: Some(StandIn::Gaming),
            }
        );
        // (c) tight room + refused skip oversized / refused non-coding candidates.
        let tight_room = Room {
            free_vram_mb: Some(m(SMALL).run_mb + 256),
            free_ram_mb: 1_000,
            ..Room::default()
        };
        assert_eq!(
            plan(Now {
                scale: Scale {
                    room: Some(tight_room),
                    ..Scale::default()
                },
                ..now(&coding_big, &on_disk)
            }),
            Plan::Load {
                model: chat_small.clone(),
                stand_in: Some(StandIn::BestFor(TaskKind::Chat)),
            }
        );
        let refused_big = [chat_big.clone()];
        assert_eq!(
            plan(Now {
                refused: &refused_big,
                ..now(&coding_big, &on_disk)
            }),
            Plan::Load {
                model: chat_small.clone(),
                stand_in: Some(StandIn::BestFor(TaskKind::Chat)),
            }
        );

        // (d) Forbidden running model swaps immediately even inside SWAP_COOLDOWN_SECS.
        assert_eq!(
            plan(Now {
                loaded: Some((&coding_big, Some(StandIn::OutOfMemory))),
                secs_since_swap: 5,
                ..now(&chat_big, &on_disk)
            }),
            Plan::Load {
                model: chat_big.clone(),
                stand_in: None,
            }
        );

        // (e) No non-coding model on disk -> Tight (sidecar refuses loading coding_big).
        let coding_only_disk = vec![(m(CODING_BIG), coding_big.clone())];
        assert_eq!(
            plan(Now {
                kept_loaded: true,
                ..now(&coding_big, &coding_only_disk)
            }),
            Plan::Load {
                model: coding_big.clone(),
                stand_in: Some(StandIn::Tight),
            }
        );
    }

    // 2. coding_only() with non-coding home + kept_loaded: must NEVER leak non-coding home.
    {
        let _g = CodingOnlyGuard::arm(true);
        assert_eq!(
            plan(Now {
                kept_loaded: true,
                ..now(&chat_big, &on_disk)
            }),
            Plan::Load {
                model: coding_big.clone(),
                stand_in: Some(StandIn::BestFor(TaskKind::Code)),
            }
        );
        let refused_big = [coding_big.clone()];
        assert_eq!(
            plan(Now {
                refused: &refused_big,
                ..now(&chat_big, &on_disk)
            }),
            Plan::Load {
                model: coding_small.clone(),
                stand_in: Some(StandIn::BestFor(TaskKind::Code)),
            }
        );
        assert_eq!(
            plan(Now {
                low_battery: true,
                ..now(&chat_big, &on_disk)
            }),
            Plan::Load {
                model: coding_small.clone(),
                stand_in: Some(StandIn::LowBattery),
            }
        );
    }
}

#[test]
fn explicit_ladder_pick_hot_swaps_past_cooldown_and_guards_are_thread_local() {
    let disk = disk();
    let big = file(BIG);
    let small = file(SMALL);

    // Explicit ladder pick swaps Light -> Standard and Standard -> Light immediately
    // even inside SWAP_COOLDOWN_SECS and without waiting for Plan::Later.
    assert_eq!(
        plan(Now {
            loaded: Some((&small, None)),
            secs_since_swap: 5,
            explicit_pick: true,
            ..now(&big, &disk)
        }),
        Plan::Load {
            model: big.clone(),
            stand_in: None,
        }
    );
    assert_eq!(
        plan(Now {
            loaded: Some((&big, None)),
            secs_since_swap: 5,
            explicit_pick: true,
            ..now(&small, &disk)
        }),
        Plan::Load {
            model: small.clone(),
            stand_in: None,
        }
    );

    // Thread-local isolation: guards armed on this thread must not leak to another thread.
    let _c = CodingOnlyGuard::arm(true);
    let _nc = NonCodingOnlyGuard::arm(true);
    assert!(coding_only());
    assert!(non_coding_only());
    let seen_on_worker = std::thread::spawn(|| (coding_only(), non_coding_only()))
        .join()
        .unwrap();
    assert_eq!(seen_on_worker, (false, false));
}

fn light(grace_secs: u64) -> Start {
    Start {
        class: TaskClass::Casual,
        tier: Tier::Light,
        pressure: Pressure::Busy,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs,
        turn: 1,
        structural_coding: false,
    }
}

fn start_at(class: TaskClass, tier: Tier, pressure: Pressure) -> Start {
    Start {
        class,
        tier,
        pressure,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 1,
        structural_coding: matches!(class, TaskClass::Coding),
    }
}

#[test]
fn a_light_start_picks_the_lightest_model_where_the_pick_would_have_loaded() {
    let disk = disk();
    let big = file(BIG);
    let small = file(SMALL);
    let baseline = plan(now(&big, &disk));
    assert_eq!(
        baseline,
        Plan::Load {
            model: big.clone(),
            stand_in: None
        },
        "before: a chat hello starts the big pick"
    );
    assert_eq!(
        plan(Now {
            start: Some(light(60)),
            ..now(&big, &disk)
        }),
        Plan::Load {
            model: small.clone(),
            stand_in: Some(StandIn::StartLight)
        },
        "after: it starts on the lightest model"
    );
}

#[test]
fn a_light_start_does_nothing_with_dynamic_off_or_a_chat_ladder_or_no_start() {
    let disk = disk();
    let big = file(BIG);
    let want_big = Plan::Load {
        model: big.clone(),
        stand_in: None,
    };
    assert_eq!(
        plan(Now {
            start: Some(light(60)),
            dynamic: false,
            ..now(&big, &disk)
        }),
        want_big
    );
    assert_eq!(
        plan(Now {
            start: Some(light(60)),
            forced: true,
            ..now(&big, &disk)
        }),
        want_big,
        "a forced model is not second-guessed"
    );
    assert_eq!(
        plan(Now {
            start: None,
            ..now(&big, &disk)
        }),
        want_big
    );
}

#[test]
fn a_warm_big_model_stays_for_casual_through_and_past_the_grace_window() {
    let disk = disk();
    let big = file(BIG);
    let warm = |secs_since_use: u64| Now {
        loaded: Some((&big, None)),
        start: Some(light(60)),
        secs_since_use,
        ..now(&big, &disk)
    };
    assert_eq!(
        plan(warm(59)),
        Plan::Keep,
        "inside the window: keep it warm"
    );
    assert_eq!(
        plan(warm(60)),
        Plan::Keep,
        "past grace: casual hangout keeps the warm model instead of swapping"
    );
    assert_eq!(
        plan(Now {
            start: Some(light(0)),
            ..warm(0)
        }),
        Plan::Keep,
        "starved grace still keeps the warm hangout model"
    );
}

#[test]
fn a_light_chat_sent_to_the_loaded_pick_stays_on_it() {
    let disk = disk();
    let big = file(BIG);
    let small = file(SMALL);
    let idle = Now {
        loaded: Some((&big, None)),
        start: Some(light(0)),
        secs_since_use: 10_000,
        need: Need::Light,
        ..now(&big, &disk)
    };
    let battery = Now {
        low_battery: true,
        ..idle
    };
    let saving = Now {
        scale: Scale {
            saving: true,
            ..Scale::default()
        },
        ..idle
    };
    assert_eq!(
        plan(idle),
        Plan::Keep,
        "casual hangout keeps the warm pick without a mid-chat swap"
    );
    {
        let _keep = KeepPickGuard::arm(true);
        assert_eq!(plan(idle), Plan::Keep, "light start");
        assert_eq!(plan(battery), Plan::Keep, "low battery");
        assert_eq!(plan(saving), Plan::Keep, "power saving");
        assert_eq!(
            ask_outcome(&Now {
                chat: Some((local_scale::SpeedQuality::Speed, local_scale::Source::Words)),
                ..idle
            }),
            None,
            "a tier ask gets no line claiming a switch"
        );
        // KeepPick still honors an explicit home different from the warm model
        // only when the warm model is not already answering hangout turns.
        // Casual stickiness keeps the warm pick instead of swapping.
        assert_eq!(
            plan(Now {
                home: &small,
                ..idle
            }),
            Plan::Keep,
            "casual hangout keeps the warm model even when home is another pick"
        );
    }
    assert_eq!(
        plan(idle),
        Plan::Keep,
        "casual hangout still keeps the warm pick after the guard ends"
    );
}

#[test]
fn a_light_chat_on_a_loaded_heavy_home_keeps_the_warm_model() {
    let disk = disk();
    let big = file(BIG);
    assert_eq!(
        plan(Now {
            loaded: Some((&big, None)),
            start: Some(light(0)),
            secs_since_use: 10_000,
            need: Need::Light,
            ..now(&big, &disk)
        }),
        Plan::Keep,
        "light chat keeps the loaded 26B instead of swapping mid-hangout"
    );
}

#[test]
fn a_lighter_warm_model_stays_for_a_light_turn() {
    let disk = disk();
    let big = file(BIG);
    let mid = file(MID);
    assert_eq!(
        plan(Now {
            loaded: Some((&mid, None)),
            start: Some(light(0)),
            secs_since_use: 10_000,
            ..now(&big, &disk)
        }),
        Plan::Keep,
        "the e4b is warm and lighter than the pick: no swap for a hello"
    );
}

#[test]
fn a_turn_that_needs_more_leaves_the_light_model_at_once() {
    let disk = disk();
    let big = file(BIG);
    let small = file(SMALL);
    let on_light = Now {
        loaded: Some((&small, Some(StandIn::StartLight))),
        secs_since_swap: 5,
        ..now(&big, &disk)
    };
    assert_eq!(
        plan(Now {
            start: Some(start_at(
                TaskClass::Coding,
                Tier::Standard,
                Pressure::Normal
            )),
            ..on_light
        }),
        Plan::Load {
            model: big.clone(),
            stand_in: None
        },
        "a coding turn doesn't wait out the swap cooldown or answer on the light model"
    );
    assert_eq!(
        plan(Now {
            start: Some(light(60)),
            ..on_light
        }),
        Plan::Keep,
        "another quick turn stays on it"
    );
}

#[test]
fn an_early_light_task_step_up_leaves_the_light_model_at_once() {
    let disk = disk();
    let big = file(BIG);
    let small = file(SMALL);
    let light_coding = start_at(TaskClass::Coding, Tier::Light, Pressure::Starved);
    let miss = light_start::Reply {
        text: "I'll patch main.rs now.",
        has_calls: false,
        out_of_budget: false,
    };
    let stepped = light_start::early_step_up(light_coding, &miss).expect("no-tool miss steps up");
    assert_eq!(stepped.tier, Tier::Standard);
    assert!(stepped.escalated);
    assert_eq!(
        plan(Now {
            loaded: Some((&small, Some(StandIn::StartLight))),
            start: Some(stepped),
            secs_since_swap: 5,
            ..now(&big, &disk)
        }),
        Plan::Load {
            model: big.clone(),
            stand_in: None
        },
        "after an early step-up the pick loads now, not after stall step 4"
    );
}

#[test]
fn standard_and_heavy_tiers_change_nothing_from_before() {
    let disk = disk();
    let big = file(BIG);
    for tier in [Tier::Standard, Tier::Heavy] {
        let start = Some(start_at(TaskClass::Coding, tier, Pressure::Normal));
        assert_eq!(
            plan(Now {
                start,
                ..now(&big, &disk)
            }),
            plan(now(&big, &disk)),
            "{tier:?}: nothing loaded"
        );
        assert_eq!(
            plan(Now {
                loaded: Some((&big, None)),
                start,
                ..now(&big, &disk)
            }),
            Plan::Keep,
            "{tier:?}: the warm pick stays"
        );
    }
}

#[test]
fn a_start_light_stand_in_is_not_a_capacity_downgrade() {
    assert!(!StandIn::StartLight.is_capacity_downgrade());
}

fn back<'a>(
    running: &'a Path,
    disk: &'a [(&'static LocalModel, PathBuf)],
    secs_since_use: u64,
    grace_secs: u64,
) -> SwapBack<'a> {
    SwapBack {
        running,
        on_disk: disk,
        refused: &[],
        dynamic: true,
        forced: false,
        kept_loaded: false,
        in_flight: 0,
        secs_since_swap: u64::MAX,
        secs_since_use,
        grace_secs,
    }
}

#[test]
fn the_idle_timer_steps_a_big_model_back_only_after_its_grace_window() {
    let disk = disk();
    let big = file(BIG);
    assert_eq!(
        swap_back(&back(&big, &disk, 119, 120)),
        None,
        "inside the window"
    );
    assert_eq!(
        swap_back(&back(&big, &disk, 120, 120)),
        Some(file(SMALL)),
        "at the window"
    );
    assert_eq!(
        swap_back(&back(&big, &disk, 20, 20)),
        Some(file(SMALL)),
        "a closing's short window"
    );
    assert_eq!(
        swap_back(&back(&big, &disk, 20, 240)),
        None,
        "a question's long one"
    );
    assert_eq!(
        swap_back(&back(&file(MID), &disk, 600, 120)),
        Some(file(SMALL)),
        "a middle model steps back too"
    );
}

#[test]
fn the_idle_timer_leaves_alone_what_is_already_light_or_fixed() {
    let disk = disk();
    let small = file(SMALL);
    let big = file(BIG);
    assert_eq!(
        swap_back(&back(&small, &disk, 9_999, 0)),
        None,
        "already the lightest"
    );
    for (what, s) in [
        (
            "settings off",
            SwapBack {
                dynamic: false,
                ..back(&big, &disk, 999, 120)
            },
        ),
        (
            "forced",
            SwapBack {
                forced: true,
                ..back(&big, &disk, 999, 120)
            },
        ),
        (
            "kept loaded",
            SwapBack {
                kept_loaded: true,
                ..back(&big, &disk, 999, 120)
            },
        ),
        (
            "a reply runs",
            SwapBack {
                in_flight: 1,
                ..back(&big, &disk, 999, 120)
            },
        ),
        (
            "just swapped",
            SwapBack {
                secs_since_swap: 119,
                ..back(&big, &disk, 999, 120)
            },
        ),
        (
            "refused",
            SwapBack {
                refused: &[file(SMALL), file(MID)],
                ..back(&big, &disk, 999, 120)
            },
        ),
    ] {
        assert_eq!(swap_back(&s), None, "{what}");
    }
}

#[test]
fn removed_flash_next_shards_no_longer_match_catalog_for() {
    let dir = crate::harness::test_dir("swap-flash-next-gone");
    // Former catalog shard names must not map to a row after curation.
    let orphan = dir.join("Qwen3.8-Flash-Next-Uncensored-AD-3.86bpw-IQ4_XS-00001-of-00003.gguf");
    std::fs::File::create(&orphan).unwrap().set_len(64).unwrap();
    assert_eq!(catalog_for(&orphan).map(|m| m.id), None);
    assert!(
        with_own(Vec::new(), std::slice::from_ref(&orphan)).is_empty(),
        "orphaned Flash-Next shards stay out of the catalog Auto pool"
    );

    // A single-file row still joins on_disk / with_own when complete.
    let m =
        nyx_core::local_setup::model_by_id("nvidia-nemotron3.5-lightning-30b-a3b-q4_0").unwrap();
    let path = nyx_core::model_download::final_path(&dir, m);
    std::fs::write(&path, b"gguf").unwrap();
    let found = on_disk(std::slice::from_ref(&dir));
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].0.id, &found[0].1), (m.id, &path));
    let own = with_own(Vec::new(), std::slice::from_ref(&path));
    assert_eq!(own.len(), 1);
    assert_eq!((own[0].0.id, &own[0].1), (m.id, &path));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn forced_model_switch_ignores_background_work_but_waits_for_replies() {
    let disk = disk();
    let big = file(BIG);
    let small = file(SMALL);
    let base = Now {
        loaded: Some((&small, None)),
        forced: true,
        kept_loaded: true,
        secs_since_swap: 5,
        ..now(&big, &disk)
    };

    assert_eq!(
        plan(Now {
            in_flight: 2,
            background_in_flight: 2,
            ..base
        }),
        Plan::Load {
            model: big.clone(),
            stand_in: None,
        },
        "background requests in flight must not block a forced model switch"
    );

    assert_eq!(
        plan(Now {
            in_flight: 2,
            background_in_flight: 1,
            ..base
        }),
        Plan::Keep,
        "an active user reply keeps its model until it finishes"
    );
}

#[test]
fn a_task_swap_waits_out_its_measured_load_and_a_hard_reason_still_swaps_now() {
    let disk = task_disk();
    let home = file(BIG);
    let reasoner = Plan::Later {
        model: file(REASONER),
        stand_in: Some(StandIn::BestFor(TaskKind::Reason)),
    };
    let on_home = Now {
        task: Some(TaskKind::Reason),
        scale: with_room(free_room()),
        loaded: Some((&home, None)),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(on_home),
        reasoner,
        "no load measured yet: no wait counted"
    );
    let fast_disk = Now {
        load_ms_per_gb: Some(10),
        ..on_home
    };
    assert_eq!(
        plan(fast_disk),
        reasoner,
        "a load measured in milliseconds doesn't outweigh the task's gain"
    );
    let slow_disk = Now {
        load_ms_per_gb: Some(600_000),
        ..on_home
    };
    assert_eq!(
        plan(slow_disk),
        Plan::Keep,
        "minutes of load outweigh the task's gain: the pick stays"
    );
    let low = Now {
        low_battery: true,
        ..slow_disk
    };
    assert_eq!(
        plan(low),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::LowBattery)
        },
        "a low battery swaps now, however long the load"
    );
    for (n, why) in [
        (
            Now {
                dynamic: false,
                ..fast_disk
            },
            "Dynamic off",
        ),
        (
            Now {
                dynamic: false,
                ..slow_disk
            },
            "Dynamic off, slow disk",
        ),
        (
            Now {
                forced: true,
                ..fast_disk
            },
            "a forced file",
        ),
    ] {
        assert_eq!(plan(n), Plan::Keep, "{why}: never swaps");
    }
}

#[test]
fn auto_steps_a_dense_pick_that_would_split_slowly_down_and_a_pinned_pick_stays() {
    const DENSE: &str = "hermes-4.3-36b-heretic-i1-iq4_xs";
    let disk: Vec<_> = [DENSE, BIG, MID, SMALL]
        .iter()
        .map(|id| (m(id), file(id)))
        .collect();
    let home = file(DENSE);
    // What Windows lets one process use on a 16 GB RX 9070 XT.
    let windows_cap = local_scale::Room {
        free_vram_mb: Some(13_369),
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            scale: with_room(windows_cap),
            ..now(&home, &disk)
        }),
        Plan::Load {
            model: file(BIG),
            stand_in: Some(StandIn::Tight)
        },
        "the mixture of experts keeps its layers on the GPU"
    );
    assert_eq!(
        plan(Now {
            scale: with_room(windows_cap),
            dynamic: false,
            ..now(&home, &disk)
        }),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "Dynamic off keeps the user's pick"
    );
    // 16,000 MiB free splits it at 13 tok/s, over the floor: it stays.
    assert_eq!(
        plan(Now {
            scale: with_room(free_room()),
            ..now(&home, &disk)
        }),
        Plan::Load {
            model: home,
            stand_in: None
        }
    );
}

const QWEN4: &str = "qwen4-35b-a3b-uncensored-q4_k_m";
const DEVSTRAL: &str = "devstral-small2-24b-q4_k_m";
const CODER_7B: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const CODER_30B: &str = "qwen3-coder-30b-a3b-instruct-q4_k_m";
const MINISTRAL_8B: &str = "mistral-ministral3-8b-reasoning-q4_k_m";

fn on_disk_of(ids: &[&str]) -> Vec<(&'static LocalModel, PathBuf)> {
    ids.iter().map(|id| (m(id), file(id))).collect()
}

fn loads(id: &str, stand_in: Option<StandIn>) -> Plan {
    Plan::Load {
        model: file(id),
        stand_in,
    }
}

fn huge_room() -> local_scale::Room {
    local_scale::Room {
        free_vram_mb: Some(80_000),
        free_ram_mb: 120_000,
        ..free_room()
    }
}

#[test]
fn a_code_turn_never_goes_to_qwen4_while_its_tool_calls_are_held() {
    let home = file(MID);
    let disk = on_disk_of(&[QWEN4, MID, CODER_7B]);
    let code = Now {
        task: Some(TaskKind::Code),
        need: Need::Hard,
        scale: with_room(huge_room()),
        engine_build: Some(13_695),
        ..now(&home, &disk)
    };
    // Qwen4 scores higher on code (84 to 82) and is the biggest that fits.
    assert_eq!(
        plan(code),
        loads(CODER_7B, Some(StandIn::BestFor(TaskKind::Code)))
    );
    // With no coder it still isn't the step up a hard code task takes.
    let without = on_disk_of(&[QWEN4, MID]);
    assert_eq!(
        plan(Now {
            on_disk: &without,
            ..code
        }),
        loads(MID, None)
    );
    // The same hard task with no code in it may use it.
    assert_eq!(
        plan(Now {
            on_disk: &without,
            task: None,
            ..code
        }),
        loads(QWEN4, Some(StandIn::Performance))
    );
}

#[test]
fn a_code_turn_leaves_a_qwen4_pick_at_once_for_any_model_that_can_call_tools() {
    let home = file(QWEN4);
    let disk = on_disk_of(&[QWEN4, MINISTRAL_8B]);
    let running = Now {
        loaded: Some((&home, None)),
        secs_since_swap: 1,
        task: Some(TaskKind::Code),
        scale: with_room(huge_room()),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(running),
        loads(MINISTRAL_8B, Some(StandIn::BestFor(TaskKind::Code))),
        "a weaker coder that can call tools, inside the swap cooldown"
    );
    assert_eq!(
        plan(Now {
            in_flight: 1,
            ..running
        }),
        Plan::Keep,
        "never mid-reply"
    );
    assert_eq!(
        plan(Now {
            task: Some(TaskKind::Chat),
            ..running
        }),
        Plan::Keep,
        "general chat stays on it"
    );
    // It is the only model here: the turn runs on it rather than on nothing.
    let alone = on_disk_of(&[QWEN4]);
    assert_eq!(
        plan(Now {
            on_disk: &alone,
            ..running
        }),
        Plan::Keep
    );
}

#[test]
fn gemma_4_is_not_the_coding_default_when_another_model_codes_as_well() {
    // E4B scores 50 on code and Ministral 3 8B 52: inside the usual margin.
    let home = file(MID);
    let disk = on_disk_of(&[MID, MINISTRAL_8B, SMALL]);
    let code = Now {
        task: Some(TaskKind::Code),
        scale: with_room(free_room()),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(code),
        loads(MINISTRAL_8B, Some(StandIn::BestFor(TaskKind::Code)))
    );
    // The bigger Gemma codes better (68) than that model, so it keeps the turn.
    let big = file(BIG);
    let disk = on_disk_of(&[BIG, MINISTRAL_8B]);
    assert_eq!(
        plan(Now {
            home: &big,
            on_disk: &disk,
            ..code
        }),
        loads(BIG, None)
    );
    // A light code turn on a coder never drops to a Gemma.
    let coder = file(DEVSTRAL);
    let disk = on_disk_of(&[DEVSTRAL, SMALL]);
    let start = Some(start_at(TaskClass::Coding, Tier::Light, Pressure::Normal));
    let light_code = Now {
        home: &coder,
        on_disk: &disk,
        start,
        ..code
    };
    assert_eq!(plan(light_code), loads(DEVSTRAL, None));
    assert_eq!(
        plan(Now {
            task: Some(TaskKind::Chat),
            ..light_code
        }),
        loads(SMALL, Some(StandIn::StartLight)),
        "a light chat still does"
    );
}

#[test]
fn a_code_pick_that_does_not_fit_still_steps_down_to_whatever_does() {
    let home = file(CODER_30B);
    let disk = on_disk_of(&[CODER_30B, SMALL]);
    let tight = local_scale::Room {
        free_vram_mb: Some(4_500),
        free_ram_mb: 2_000,
        ..free_room()
    };
    assert_eq!(
        plan(Now {
            task: Some(TaskKind::Code),
            scale: with_room(tight),
            ..now(&home, &disk)
        }),
        loads(SMALL, Some(StandIn::Tight))
    );
}

/// Offline, the lineup finds the coding model on disk, a code turn swaps to
/// it and everyday chat stays on the pick.
#[test]
fn offline_the_lineup_coder_on_disk_takes_code_turns() {
    use nyx_core::local_picker::{BenchCache, CpuSimd, Profile};
    use nyx_core::model_lineup::{recommend_skipping, Goal};

    let _offline = super::super::connectivity::ForceOffline::on();
    let _refuse = nyx_core::offline::force_for_thread(true);
    assert!(nyx_core::offline::refuse().is_err());

    let pc = Profile {
        gpus_vram_mb: vec![24_564],
        unified: false,
        ram_mb: 65_536,
        free_disk_mb: 500_000,
        simd: CpuSimd::Avx2,
        llama_build: None,
        gpu_name: String::new(),
        amd_windows: false,
    };
    let here = [MID, SMALL, CODER_30B];
    let rows = nyx_core::model_library::rows(&pc, &BenchCache::new(), |m| here.contains(&m.id));
    let lineup = recommend_skipping(&rows, &pc, Some(500_000), &[], true);
    let slot = lineup.slot(Goal::Coding).unwrap();
    assert_eq!(slot.pick.map(|m| m.id), Some(CODER_30B));
    assert!(slot.on_disk);
    assert!(lineup.queue.iter().all(|m| m.id != CODER_30B));

    let home = file(MID);
    let disk = on_disk_of(&here);
    let room = local_scale::Room {
        free_vram_mb: Some(24_000),
        ..free_room()
    };
    let turn = |task| Now {
        task: Some(task),
        scale: with_room(room),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(turn(TaskKind::Code)),
        loads(CODER_30B, Some(StandIn::BestFor(TaskKind::Code)))
    );
    assert_eq!(plan(turn(TaskKind::Chat)), loads(MID, None));
    // Off, the pick answers code too.
    assert_eq!(
        plan(Now {
            dynamic: false,
            ..turn(TaskKind::Code)
        }),
        loads(MID, None)
    );
}

/// Hangout transcript: a warm Ministral answering casual turns stays put.
/// Cold start still prefers the everyday chat model; coding still leaves.
#[test]
fn casual_turns_stay_sticky_on_the_warm_model_including_a_reasoner() {
    use super::super::light_start::{classify, Turn};

    const TURNS: &[&str] = &[
        "yeah this is main chat were we chill and discuss and cuss",
        "i mean you can use tools when it matters but were just chillin so no need right now",
        "lol so whats new with you",
        "im good just hanging out in discord and chatting with Justin",
        "im just chillin, what do you have planned for tonight, also happy new year",
    ];

    let disk = on_disk_of(&[SMALL, MINISTRAL_8B]);
    let home_reasoner = file(MINISTRAL_8B);
    let gemma = file(SMALL);

    let mut loaded: Option<(&Path, Option<StandIn>)> = Some((&home_reasoner, None));
    for (i, text) in TURNS.iter().enumerate() {
        let c = classify(&Turn {
            class: "chat:default",
            text,
            ctx_tokens: (text.len() as u64).div_ceil(4),
            coding: false,
            picture: false,
            prior_user: &TURNS[..i],
        });
        assert!(
            matches!(c.class, TaskClass::Casual | TaskClass::QuickQa),
            "turn {i} ({text:?}) must stay casual/quick, got {:?}",
            c.class
        );
        let start = Some(start_at(c.class, Tier::Light, Pressure::Normal));
        let n = Now {
            home: &home_reasoner,
            loaded,
            start,
            secs_since_use: 0,
            task: Some(TaskKind::Chat),
            ..now(&home_reasoner, &disk)
        };
        let p = plan(n);
        assert!(
            matches!(&p, Plan::Keep)
                || matches!(&p, Plan::Load { model, .. } if model == &home_reasoner),
            "turn {i} ({text:?}): expected sticky Ministral, got {p:?}"
        );
        loaded = Some((&home_reasoner, Some(StandIn::StartLight)));
    }

    // Warm Gemma stays for another casual turn.
    assert_eq!(
        plan(Now {
            home: &home_reasoner,
            loaded: Some((&gemma, Some(StandIn::StartLight))),
            start: Some(light(120)),
            secs_since_use: 5,
            task: Some(TaskKind::Chat),
            ..now(&home_reasoner, &disk)
        }),
        Plan::Keep,
        "warm everyday model sticks for casual"
    );

    // Cold start with nothing loaded still prefers the everyday chat model.
    match plan(Now {
        home: &home_reasoner,
        loaded: None,
        start: Some(light(0)),
        secs_since_use: 10_000,
        task: Some(TaskKind::Chat),
        ..now(&home_reasoner, &disk)
    }) {
        Plan::Load {
            model,
            stand_in: Some(StandIn::StartLight),
        } => assert_eq!(model, gemma, "cold casual start picks Gemma"),
        other => panic!("cold casual start should pick Gemma: {other:?}"),
    }

    // A genuine coding turn still leaves a warm StartLight hangout model.
    let code = Now {
        home: &home_reasoner,
        loaded: Some((&gemma, Some(StandIn::StartLight))),
        task: Some(TaskKind::Code),
        start: Some(start_at(TaskClass::Coding, Tier::Standard, Pressure::Normal)),
        scale: with_room(huge_room()),
        ..now(&home_reasoner, &disk)
    };
    let code_plan = plan(code);
    let stuck_on_gemma = matches!(&code_plan, Plan::Keep)
        || matches!(
            &code_plan,
            Plan::Load {
                model,
                stand_in: Some(StandIn::StartLight)
            } if model == &gemma
        );
    assert!(
        !stuck_on_gemma,
        "coding must leave the casual sticky path: {code_plan:?}"
    );
}

/// Multi-turn coding: once a coding stand-in is warm, consecutive Code turns
/// Keep it — no score-only flap without a swap cooldown / BestFor margin.
#[test]
fn coding_turns_stay_sticky_on_warm_coder_absent_triggers() {
    let disk = on_disk_of(&[SMALL, MID, MINISTRAL_8B]);
    let home = file(MINISTRAL_8B);
    let coder = file(MID);
    let mut loaded: Option<(&Path, Option<StandIn>)> =
        Some((&coder, Some(StandIn::BestFor(TaskKind::Code))));
    for i in 0..4 {
        let n = Now {
            home: &home,
            loaded,
            task: Some(TaskKind::Code),
            secs_since_swap: 5, // inside cooldown: must Keep
            secs_since_use: 1,
            scale: with_room(huge_room()),
            ..now(&home, &disk)
        };
        let p = plan(n);
        assert_eq!(
            p,
            Plan::Keep,
            "coding turn {i}: warm BestFor must stick without a trigger, got {p:?}"
        );
        loaded = Some((&coder, Some(StandIn::BestFor(TaskKind::Code))));
    }
}

#[test]
fn near_tie_scores_do_not_flip_away_from_warm_casual() {
    // Two everyday chat models: warm MID stays when already loaded for Light
    // casual (hysteresis), even though SMALL is lighter.
    let disk = on_disk_of(&[SMALL, MID]);
    let home = file(MID);
    let warm = file(MID);
    assert_eq!(
        plan(Now {
            home: &home,
            loaded: Some((&warm, Some(StandIn::StartLight))),
            start: Some(light(120)),
            secs_since_use: 1,
            task: Some(TaskKind::Chat),
            ..now(&home, &disk)
        }),
        Plan::Keep,
        "warm casual model is sticky; near-ties must not flap"
    );
}

/// Build Start the way the live path does: classify + start_for + structural flag.
fn start_from_text(text: &str, coding_session: bool) -> Start {
    let classified = light_start::classify(&light_start::Turn {
        class: "chat:default",
        text,
        ctx_tokens: 200,
        coding: coding_session,
        picture: false,
        prior_user: &[],
    });
    let mut start = light_start::start_for(classified, Pressure::Normal, false, false, 120, 3);
    start.structural_coding = classified.class == TaskClass::Coding
        || light_start::structural_coding_evidence(text, coding_session);
    start
}

/// Task kind through the real ask → local_task path (not hand-set).
fn task_from_text(text: &str) -> Option<TaskKind> {
    super::super::local::turn_kind("chat:default", 200, text, false)
}

#[test]
fn ac1_casual_then_debug_phrasing_keeps_resident_light_model() {
    // Replay of routing log rows 38–40: two casual light turns, then a
    // "why is…" general/debug-phrasing turn with no code. Must Keep the
    // resident StartLight model and never BestFor(Code).
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let home = file(BIG);
    let light_path = file(SMALL);
    let casual = "hey there, quick one for you";
    let start0 = start_from_text(casual, false);
    assert_eq!(start0.class, TaskClass::Casual);
    assert_eq!(start0.tier, Tier::Light);
    assert!(!start0.structural_coding);

    let after_casual = Now {
        loaded: Some((&light_path, Some(StandIn::StartLight))),
        start: Some(start0),
        task: task_from_text(casual),
        scale: with_room(huge_room()),
        secs_since_swap: 1,
        ..now(&home, &disk)
    };
    assert_eq!(plan(after_casual), Plan::Keep, "casual stays on light");

    // 61–99 chars, contains "why is", no fence / path / stack.
    let follow = "looking back on it why is the setup feeling so off to me today";
    let chars = follow.chars().count();
    assert!(
        (61..=99).contains(&chars),
        "follow-up length {chars} should match the saved-log shape"
    );
    let start1 = start_from_text(follow, false);
    assert!(
        matches!(
            start1.class,
            TaskClass::Casual | TaskClass::QuickQa | TaskClass::General
        ),
        "follow-up stays in the chat family, got {:?}",
        start1.class
    );
    assert!(!start1.structural_coding);
    let task1 = task_from_text(follow);
    // Card 2 ask hardening: a single "why is" stays Chat / light chat. The
    // swap stopper still Holds even if an older path mapped this to Code.
    assert!(
        matches!(task1, Some(TaskKind::Chat) | Some(TaskKind::Code)),
        "follow-up task kind is chat-family or legacy Code, got {task1:?}"
    );

    let n = Now {
        loaded: Some((&light_path, Some(StandIn::StartLight))),
        start: Some(start1),
        task: task1,
        scale: with_room(huge_room()),
        secs_since_swap: 25, // inside the 120 s cooldown, matching the log gap
        ..now(&home, &disk)
    };
    assert_eq!(plan(n), Plan::Keep, "AC-1: Keep the resident light model");
    // Direct target check: stand-in must not be BestFor(Code).
    let (_, why) = target(&n);
    assert_ne!(
        why,
        Some(StandIn::BestFor(TaskKind::Code)),
        "AC-1: stand-in is not a coding-strength upgrade"
    );
}

#[test]
fn ac2_general_after_settings_pick_skips_code_best_for_without_structure() {
    // Rows 36–37 pattern: a general/debug-phrasing turn on the Settings pick
    // must not load BestFor(Code) without structural coding evidence. Cross-turn
    // residency across conversations is card 2.
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let home = file(BIG);
    let follow = "looking back on it why is the setup feeling so off to me today";
    let start = start_from_text(follow, false);
    assert!(!start.structural_coding);
    let task = task_from_text(follow);
    assert!(
        matches!(task, Some(TaskKind::Chat) | Some(TaskKind::Code)),
        "got {task:?}"
    );
    let n = Now {
        loaded: Some((&home, None)),
        start: Some(start),
        // Even with a Code task kind (card 1 path), no BestFor without structure.
        task: Some(TaskKind::Code),
        scale: with_room(huge_room()),
        secs_since_swap: u64::MAX,
        ..now(&home, &disk)
    };
    let p = plan(n);
    match p {
        Plan::Keep => {}
        Plan::Load { stand_in, .. } | Plan::Later { stand_in, .. } => {
            assert_ne!(
                stand_in,
                Some(StandIn::BestFor(TaskKind::Code)),
                "AC-2: no coding-strength upgrade without structural evidence"
            );
        }
    }
}

#[test]
fn ac3_chat_family_never_best_for_code_without_structural_evidence() {
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let home = file(BIG);
    let light_path = file(SMALL);
    for class in [TaskClass::Casual, TaskClass::QuickQa, TaskClass::General] {
        let start = Start {
            class,
            tier: Tier::Light,
            pressure: Pressure::Normal,
            escalated: false,
            weak: false,
            ambiguous: false,
            triaged: false,
            grace_secs: 120,
            turn: 1,
            structural_coding: false,
        };
        let n = Now {
            loaded: Some((&light_path, Some(StandIn::StartLight))),
            start: Some(start),
            task: Some(TaskKind::Code),
            dynamic: true,
            scale: with_room(huge_room()),
            secs_since_swap: u64::MAX,
            ..now(&home, &disk)
        };
        let (_, why) = target(&n);
        assert_ne!(
            why,
            Some(StandIn::BestFor(TaskKind::Code)),
            "AC-3: {class:?} without structural evidence"
        );
        assert_eq!(plan(n), Plan::Keep, "AC-3 Keep for {class:?}");
    }
}

#[test]
fn ac4_real_coding_turn_still_gets_coding_model() {
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let home = file(BIG);
    let text = "fix the compile error in src/main.rs:\n```rust\nfn main() {}\n```";
    let start = start_from_text(text, false);
    assert_eq!(start.class, TaskClass::Coding);
    assert!(start.structural_coding);
    let task = task_from_text(text);
    assert_eq!(task, Some(TaskKind::Code));
    let n = Now {
        start: Some(start),
        task,
        scale: with_room(huge_room()),
        engine_build: Some(13_695),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(n),
        loads(CODER_7B, Some(StandIn::BestFor(TaskKind::Code))),
        "AC-4: structural coding still upgrades"
    );
}

#[test]
fn ac5_casual_to_general_flip_alone_never_swaps_start_light() {
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let home = file(BIG);
    let light_path = file(SMALL);
    let general = Start {
        class: TaskClass::General,
        tier: Tier::Light,
        pressure: Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 2,
        structural_coding: false,
    };
    for (secs, label) in [(25u64, "inside cooldown"), (200u64, "after cooldown")] {
        let n = Now {
            loaded: Some((&light_path, Some(StandIn::StartLight))),
            start: Some(general),
            task: Some(TaskKind::Chat),
            scale: with_room(huge_room()),
            secs_since_swap: secs,
            ..now(&home, &disk)
        };
        assert_eq!(plan(n), Plan::Keep, "AC-5 Keep {label}");
    }
}

#[test]
fn ac3_residency_lock_keeps_through_code_task_and_best_for() {
    // Card 2 AC-3: with the residency lock held, plan returns Keep for a
    // casual/general turn even when task is Code from keyword scoring and
    // best_for would otherwise pick another model.
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let home = file(BIG);
    let light_path = file(SMALL);
    let start = Start {
        class: TaskClass::General,
        tier: Tier::Light,
        pressure: Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 2,
        structural_coding: false,
    };
    let n = Now {
        loaded: Some((&light_path, Some(StandIn::StartLight))),
        start: Some(start),
        task: Some(TaskKind::Code),
        dynamic: true,
        scale: with_room(huge_room()),
        secs_since_swap: u64::MAX,
        residency_lock: true,
        engine_build: Some(13_695),
        ..now(&home, &disk)
    };
    assert_eq!(plan(n), Plan::Keep, "AC-3: lock Holds despite Code task");
    let (_, why) = target(&n);
    assert_ne!(why, Some(StandIn::BestFor(TaskKind::Code)));
}

#[test]
fn ac4_residency_lock_overrides_for_hardware_and_user_pick() {
    // Resident MID (not the smallest) so low-battery / gaming have somewhere to go.
    let disk = on_disk_of(&[BIG, MID, SMALL]);
    let home = file(BIG);
    let mid_path = file(MID);
    let base = Now {
        loaded: Some((&mid_path, Some(StandIn::StartLight))),
        start: Some(Start {
            class: TaskClass::Casual,
            tier: Tier::Light,
            pressure: Pressure::Normal,
            escalated: false,
            weak: false,
            ambiguous: false,
            triaged: false,
            grace_secs: 120,
            turn: 1,
            structural_coding: false,
        }),
        task: Some(TaskKind::Chat),
        residency_lock: true,
        scale: with_room(huge_room()),
        secs_since_swap: u64::MAX,
        ..now(&home, &disk)
    };
    assert_eq!(plan(base), Plan::Keep, "lock holds on casual");

    let low = Now {
        low_battery: true,
        ..base
    };
    assert_eq!(
        plan(low),
        Plan::Load {
            model: file(SMALL),
            stand_in: Some(StandIn::LowBattery)
        },
        "AC-4: low battery overrides lock"
    );

    let game = Now {
        scale: Scale {
            gaming: true,
            ..with_room(huge_room())
        },
        ..base
    };
    assert!(
        matches!(plan(game), Plan::Load { .. }),
        "AC-4: gaming overrides lock"
    );

    // Forced file always overrides the lock.
    let forced = Now {
        forced: true,
        home: &home,
        loaded: Some((&mid_path, Some(StandIn::StartLight))),
        residency_lock: true,
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(forced),
        Plan::Load {
            model: home.clone(),
            stand_in: None
        },
        "AC-4: forced pick overrides lock"
    );
}

#[test]
fn ac6_length_alone_never_swaps_resident_light() {
    let disk = on_disk_of(&[BIG, SMALL]);
    let home = file(BIG);
    let light_path = file(SMALL);
    let statement = "a".repeat(300);
    let start = start_from_text(&statement, false);
    assert_eq!(start.class, TaskClass::Casual);
    assert_eq!(start.tier, Tier::Light);
    let n = Now {
        loaded: Some((&light_path, Some(StandIn::StartLight))),
        start: Some(start),
        task: Some(TaskKind::Chat),
        secs_since_swap: u64::MAX,
        ..now(&home, &disk)
    };
    assert_eq!(plan(n), Plan::Keep, "AC-6 300-char statement Keep");

    let question = format!("{}?", "what about this idea ".repeat(10));
    assert!(question.chars().count() >= 200);
    let start_q = start_from_text(&question, false);
    assert_eq!(start_q.class, TaskClass::QuickQa);
    assert_eq!(start_q.tier, Tier::Light);
    let nq = Now {
        loaded: Some((&light_path, Some(StandIn::StartLight))),
        start: Some(start_q),
        task: Some(TaskKind::Chat),
        secs_since_swap: u64::MAX,
        ..now(&home, &disk)
    };
    assert_eq!(plan(nq), Plan::Keep, "AC-6 200-char question Keep");
}

#[test]
fn residency_lock_overrides_for_real_failure() {
    use super::super::sticky::{ResidencyDecision, ResidencyLockGuard, SwapTrigger};
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let home = file(BIG);
    let light_path = file(SMALL);
    // Structural coding would BestFor(Code) when the lock is broken.
    let start = Start {
        class: TaskClass::Coding,
        tier: Tier::Standard,
        pressure: Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 2,
        structural_coding: true,
    };
    let base = Now {
        loaded: Some((&light_path, Some(StandIn::StartLight))),
        start: Some(start),
        task: Some(TaskKind::Code),
        dynamic: true,
        scale: with_room(huge_room()),
        secs_since_swap: u64::MAX,
        residency_lock: true,
        engine_build: Some(13_695),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(base),
        Plan::Keep,
        "lock Holds structural coding without override"
    );

    let fail = ResidencyDecision {
        target_model: CODER_7B.into(),
        keep_loaded: false,
        swap_trigger: Some(SwapTrigger::RealFailure),
        evidence: "real_failure",
    };
    let _g = ResidencyLockGuard::arm(&fail);
    match plan(base) {
        Plan::Load { model, stand_in } | Plan::Later { model, stand_in } => {
            assert_eq!(model, file(CODER_7B));
            assert_eq!(stand_in, Some(StandIn::BestFor(TaskKind::Code)));
        }
        other => panic!("RealFailure override must leave Keep, got {other:?}"),
    }
}

#[test]
fn residency_lock_overrides_for_context_overflow() {
    use super::super::sticky::{ResidencyDecision, ResidencyLockGuard, SwapTrigger};
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let home = file(BIG);
    let light_path = file(SMALL);
    let start = Start {
        class: TaskClass::Coding,
        tier: Tier::Standard,
        pressure: Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 2,
        structural_coding: true,
    };
    let base = Now {
        loaded: Some((&light_path, Some(StandIn::StartLight))),
        start: Some(start),
        task: Some(TaskKind::Code),
        dynamic: true,
        scale: with_room(huge_room()),
        secs_since_swap: u64::MAX,
        residency_lock: true,
        engine_build: Some(13_695),
        ..now(&home, &disk)
    };
    assert_eq!(
        plan(base),
        Plan::Keep,
        "lock Holds structural coding without override"
    );

    let overflow = ResidencyDecision {
        target_model: CODER_7B.into(),
        keep_loaded: false,
        swap_trigger: Some(SwapTrigger::ContextOverflow),
        evidence: "context_overflow",
    };
    let _g = ResidencyLockGuard::arm(&overflow);
    match plan(base) {
        Plan::Load { model, stand_in } | Plan::Later { model, stand_in } => {
            assert_eq!(model, file(CODER_7B));
            assert_eq!(stand_in, Some(StandIn::BestFor(TaskKind::Code)));
        }
        other => panic!("ContextOverflow override must leave Keep, got {other:?}"),
    }
}

#[test]
fn e2e_resident_model_id_is_not_user_pick_lock_holds_keyword_code() {
    // F2/F7: card 1 alone must NOT Keep — structural coding would BestFor(Code).
    // Only the residency lock + differs check (home == loaded is not UserPick)
    // Holds. Reverting the differs check (any explicit_pick overrides) fails.
    let disk = on_disk_of(&[BIG, SMALL, CODER_7B]);
    let light_path = file(SMALL);
    let start = Start {
        class: TaskClass::Coding,
        tier: Tier::Standard,
        pressure: Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 2,
        structural_coding: true,
    };
    let locked = Now {
        // home == loaded: request named the resident model itself.
        home: &light_path,
        loaded: Some((&light_path, Some(StandIn::StartLight))),
        start: Some(start),
        task: Some(TaskKind::Code),
        dynamic: true,
        // resolve_requested_home would set true if differs were reverted; with
        // the fix, residency_override ignores explicit_pick when home==loaded.
        explicit_pick: true,
        scale: with_room(huge_room()),
        secs_since_swap: u64::MAX,
        residency_lock: true,
        engine_build: Some(13_695),
        ..now(&light_path, &disk)
    };
    assert_eq!(
        plan(locked),
        Plan::Keep,
        "F2: lock Holds when resident id is requested (not UserPick)"
    );

    let unlocked = Now {
        residency_lock: false,
        ..locked
    };
    match plan(unlocked) {
        Plan::Load { model, stand_in } | Plan::Later { model, stand_in } => {
            assert_eq!(model, file(CODER_7B));
            assert_eq!(stand_in, Some(StandIn::BestFor(TaskKind::Code)));
        }
        other => panic!("F2: without lock the same structural turn must swap, got {other:?}"),
    }
}
