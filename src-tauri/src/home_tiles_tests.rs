//! The shell's shared-model tiles say what the data says.

use super::*;
use nyx_core::disk::DiskUse;
use nyx_core::game_guard::GameGuard;
use nyx_core::home::TileState;

const NOW: u64 = 1_800_000_000_000;

#[test]
fn storage_lists_the_fullest_drive_first_with_a_free_up_button() {
    let drives = [
        DiskUse {
            label: "/".into(),
            total: 1_000_000_000_000,
            free: 400_000_000_000,
        },
        DiskUse {
            label: "Games".into(),
            total: 2_000_000_000_000,
            free: 60_000_000_000,
        },
    ];
    let v = storage_view(&drives);
    assert_eq!(v.text.big, "60 GB free");
    assert_eq!(v.rows[0].label, "Games");
    assert_eq!(v.buttons[0].action, TileAction::ask(FREE_STORAGE_ASK));
    assert_eq!(storage_view(&[]).state, TileState::Error);
}

#[test]
fn speeds_is_off_until_the_internet_log_is_on() {
    let mut log = nyx_core::net_log::NetLog::default();
    let off = speeds_view(&log, NOW);
    assert_eq!(off.state, TileState::Off);
    log.on = true;
    let quiet = speeds_view(&log, NOW);
    assert_eq!(quiet.text.big, "Online");
    assert_eq!(quiet.text.detail.as_deref(), Some("No drops this week"));
    log.speed.push(nyx_core::net_log::SpeedTest {
        at_ms: NOW - 120_000,
        mbps: 512.4,
    });
    let tested = speeds_view(&log, NOW);
    assert_eq!(tested.text.big, "512 Mbps");
    assert_eq!(tested.text.caption, "Down · 2m ago");
    assert_eq!(tested.updated_ms, Some(NOW - 120_000));
    assert_eq!(tested.rows.len(), 1, "no ping row before a probe");
}

#[test]
fn speeds_shows_ping_and_jitter_from_the_probe() {
    let mut log = nyx_core::net_log::NetLog {
        on: true,
        ..Default::default()
    };
    for (i, ms) in [20u32, 30, 25].into_iter().enumerate() {
        log.note(Some(ms), NOW - (3 - i as u64) * 60_000, 0);
    }
    let v = speeds_view(&log, NOW);
    let row = |label: &str| {
        v.rows
            .iter()
            .find(|r| r.label == label)
            .map(|r| r.value.clone())
    };
    assert_eq!(row("Ping").as_deref(), Some("25 ms"));
    assert_eq!(row("Jitter").as_deref(), Some("8 ms"));
}

#[test]
fn game_mode_tags_on_while_a_game_runs() {
    let idle = game_mode_view(GameGuard::default(), false);
    assert_eq!(idle.tag.as_deref(), Some("OFF"));
    let playing = GameGuard {
        gaming: true,
        ..GameGuard::default()
    };
    assert_eq!(game_mode_view(playing, true).tag.as_deref(), Some("ON"));
}

#[test]
fn connection_and_usage_read_like_the_desktop_app() {
    let facts = SendFacts {
        sends_24h: Some(3),
        top_dest: Some("api.x.ai".into()),
        local_ready: true,
    };
    let v = connection_from(NetLink::Online, true, &facts);
    assert_eq!(v.text.big, "3 sends");
    assert_eq!(v.text.caption, "Online · local AI ready");
    let u = usage_from(3.5, Some(42), 80, None, None);
    assert_eq!(u.text.big, "$3.50");
    assert_eq!(usage_from(12.40, None, 80, None, None).text.big, "$12.40");
    assert_eq!(u.text.detail.as_deref(), Some("Prompt cache 42% (low)"));
    assert_eq!(usage_from(0.0, None, 80, None, None).text.tone, Tone::Quiet);
    let with_share = usage_from(
        1.25,
        Some(90),
        80,
        Some("Local 72% · frontier escalations 8% this week".into()),
        Some("$0.85 / accepted (7d)".into()),
    );
    assert_eq!(
        with_share.text.detail.as_deref(),
        Some(
            "Local 72% · frontier escalations 8% this week · Prompt cache 90% · $0.85 / accepted (7d)"
        )
    );
    let no_accepted = usage_from(0.5, None, 80, None, Some("no accepted runs (7d)".into()));
    assert_eq!(
        no_accepted.text.detail.as_deref(),
        Some("no accepted runs (7d)")
    );
}

#[test]
fn disk_scanning_tiles_are_kept_for_their_refresh_time_only() {
    let v = storage_view(&[DiskUse {
        label: "C:".into(),
        total: 1_000,
        free: 600,
    }])
    .at(NOW);
    keep("storage", false, &v);
    assert_eq!(cached("storage", false, NOW + 30_000), Some(v.clone()));
    assert_eq!(
        cached("storage", true, NOW + 30_000),
        None,
        "web asks keep their own"
    );
    assert_eq!(cached("storage", false, NOW + 61_000), None);
    keep("workboard", false, &v);
    assert_eq!(
        cached("workboard", false, NOW),
        None,
        "small reads stay fresh"
    );
}

#[test]
fn frame_rate_reads_the_os_count_and_never_the_game() {
    use nyx_core::home::text::FpsRead;
    let live = frame_rate_view(Some(FpsRead::Rate(143.6)), false, None, false);
    assert_eq!(live.text.big, "144 FPS");
    assert_eq!(live.tag.as_deref(), Some("LIVE"));
    assert!(live.buttons.is_empty());
    let win = frame_rate_view(Some(FpsRead::Rate(239.7)), true, Some("cs2.exe"), false);
    assert_eq!(win.text.caption, "From cs2");
    let none = frame_rate_view(None, false, None, false);
    assert_eq!(none.text.big, "Not read");
    assert!(none.text.caption.ends_with("never hooks into games"));
    assert_eq!(none.buttons.len(), 1);
    let setup = frame_rate_view(Some(FpsRead::NeedsSetup), true, None, false);
    assert_eq!(setup.text.caption, "Needs a one-time admin setup");
}

#[test]
fn frame_rate_setup_is_one_tap_with_the_steps_beside_it() {
    use nyx_core::home::text::{FpsRead, FpsSetup};
    let run = TileAction::setup("frame_rate", false);
    let copy = TileAction::copy_setup("frame_rate");
    let need = frame_rate_view(Some(FpsRead::NeedsSetup), false, None, false);
    assert_eq!(need.text.caption, "Needs a one-time setup");
    assert_eq!(need.buttons[0].label, "Set up");
    assert!(need.buttons[0].primary);
    assert_eq!(need.buttons[0].action, run);
    assert_eq!(need.buttons[1].action, copy);
    // Small tiles show no buttons, so the tap runs it too.
    assert_eq!(need.tap, Some(run.clone()));
    let closed = frame_rate_view(
        Some(FpsRead::Setup(FpsSetup::Dismissed)),
        false,
        None,
        false,
    );
    assert_eq!(closed.text.caption, "The password prompt was closed");
    assert_eq!(closed.tap, Some(run));
    let no_agent = frame_rate_view(Some(FpsRead::Setup(FpsSetup::NoPrompt)), false, None, false);
    assert_eq!(no_agent.buttons.len(), 1);
    assert_eq!(no_agent.buttons[0].action, copy);
    let sign_out = frame_rate_view(Some(FpsRead::Setup(FpsSetup::SignOut)), true, None, false);
    assert_eq!(sign_out.text.caption, "Sign out of Windows to finish");
    assert!(sign_out.buttons.is_empty());
    let undo = frame_rate_view(Some(FpsRead::Rate(60.0)), false, None, true);
    assert_eq!(undo.buttons[0].label, "Undo setup");
    assert_eq!(
        undo.buttons[0].action,
        TileAction::setup("frame_rate", true)
    );
}

#[test]
fn feed_tiles_read_their_pulse_cards_and_turn_on_in_place() {
    let d = std::env::temp_dir().join(format!(
        "grokhub-shell-feed-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    std::fs::create_dir_all(&d).unwrap();
    // Achievements and Deals turn on right here, no other app needed.
    let off = feed("achievements", &d, NOW);
    assert_eq!(off.state, TileState::Off);
    assert_eq!(off.buttons.len(), 1);
    assert_eq!(off.buttons[0].label, "Turn on");
    assert_eq!(
        off.buttons[0].action,
        TileAction::setup("achievements", false)
    );
    assert_eq!(off.tap, Some(TileAction::setup("achievements", false)));
    // Patch Notes turns on here too, with the launch companion's own switch.
    let companion = feed("patch_notes", &d, NOW);
    assert_eq!(companion.buttons[0].label, "Turn on");
    assert_eq!(
        companion.buttons[0].action,
        TileAction::setup("patch_notes", false)
    );
    crate::game_companion::set(&d, true).unwrap();
    let ours = feed("patch_notes", &d, NOW);
    assert_ne!(ours.state, TileState::Off);
    assert!(ours
        .buttons
        .iter()
        .any(|b| b.action == TileAction::setup("patch_notes", true)));
    crate::game_companion::set(&d, false).unwrap();

    // Turned off here, an old desktop app's switch no longer turns it on.
    std::fs::write(
        d.join("app.json"),
        r#"{"gameCompanion":true,"theme":"dark"}"#,
    )
    .unwrap();
    assert_eq!(feed("patch_notes", &d, NOW).state, TileState::Off);
    assert_eq!(feed("deals", &d, NOW).state, TileState::Off);
    let _ = std::fs::remove_dir_all(&d);

    // With no switch of this app's yet, the old one carries over once, and
    // this app can then turn it off.
    let fresh = std::env::temp_dir().join(format!(
        "grokhub-shell-feed-legacy-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    std::fs::create_dir_all(&fresh).unwrap();
    std::fs::write(
        fresh.join("app.json"),
        r#"{"gameCompanion":true,"theme":"dark"}"#,
    )
    .unwrap();
    let mut card =
        nyx_core::update_feed::digest_card("source:game-companion:570", "Back to Dota 2", "", 6);
    card.created_at = NOW - 60_000;
    crate::pulse::add_post(&fresh, card).unwrap();
    let on = feed("patch_notes", &fresh, NOW);
    assert_eq!(on.state, TileState::Ready);
    assert_eq!(on.text.big, "Back to Dota 2");
    assert!(on
        .buttons
        .iter()
        .any(|b| b.label == "Turn off" && b.action == TileAction::setup("patch_notes", true)));
    assert_eq!(
        crate::game_companion::load(&fresh),
        crate::game_companion::Switch {
            on: true,
            ping: false
        }
    );
    let _ = std::fs::remove_dir_all(&fresh);
}

#[test]
fn pc_loadout_shows_temps_and_what_starts_with_the_pc() {
    let m = local_ai::Machine {
        gpus: Vec::new(),
        reader: local_ai::GpuReader::None,
        unified: false,
        ram_mb: Some(32 * 1024),
        free_disk_mb: None,
        simd: nyx_core::local_picker::CpuSimd::Avx2,
        llama_build: None,
        disk_kind: nyx_core::local_profile::DiskKind::Unknown,
        ram_speed_mhz: None,
    };
    let extras = PcExtras {
        cpu_c: Some(55),
        gpu_c: Some(86),
        startup: Some(vec!["Discord".into(), "Steam".into(), "Spotify".into()]),
    };
    let v = pc_view(&m, &extras);
    let row = |label: &str| v.rows.iter().find(|r| r.label == label).cloned();
    let gpu = row("GPU temp").unwrap();
    assert_eq!(gpu.value, "86°C");
    // Past the hot line: the row says so.
    assert_eq!(gpu.tone, Tone::Warn);
    assert_eq!(row("CPU temp").unwrap().tone, Tone::Normal);
    assert_eq!(row("Startup apps").unwrap().value, "3 apps");
    // Nothing read: no rows invented.
    let bare = pc_view(&m, &PcExtras::default());
    assert!(bare.rows.iter().all(|r| !r.label.contains("temp")));
    assert!(bare.rows.iter().all(|r| r.label != "Startup apps"));
    // Tune-up asks; Details and a tap on the tile open the hardware sheet.
    assert_eq!(
        v.buttons
            .iter()
            .map(|b| (b.label.as_str(), b.primary, b.action.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("Tune-up", true, TileAction::ask(TUNE_UP_ASK)),
            ("Details", false, TileAction::details("pc_loadout")),
        ]
    );
    assert_eq!(v.tap, Some(TileAction::details("pc_loadout")));
}

#[test]
fn chat_side_gets_the_same_pc_loadout_tile_on_its_own() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    reset_snapshots_for_test();
    let d = std::env::temp_dir().join(format!("shell-pc-tile-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    assert_eq!(pc_tile(&d).state, TileState::Warming);
    warm_for_test(empty_machine_for_test(), PcExtras::default());
    let v = pc_tile(&d);
    assert_eq!(v.state, TileState::Ready);
    assert_eq!(
        v.buttons
            .iter()
            .map(|b| b.label.as_str())
            .collect::<Vec<_>>(),
        ["Tune-up", "Details"]
    );
    assert_eq!(v.tap, Some(TileAction::details("pc_loadout")));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_playbooks_row_runs_its_playbook() {
    let page = crate::playbooks::Page {
        rows: vec![crate::playbooks::Row {
            id: "linux_repair".into(),
            name: "Linux repair".into(),
            summary: "Fix a broken package".into(),
            source: "shipped",
            fits: "Fits repair · linux".into(),
            steps: "3 steps, up to Safe".into(),
            text: String::new(),
        }],
        problems: Vec::new(),
    };
    let v = playbooks_view(&page);
    assert_eq!(
        v.rows[0].tap,
        Some(TileAction::RunPlaybook {
            id: "linux_repair".into()
        })
    );
    // With none yet, the tile still opens Playbooks to make one.
    let none = crate::playbooks::Page {
        rows: Vec::new(),
        problems: Vec::new(),
    };
    assert_eq!(
        playbooks_view(&none).buttons[0].action,
        TileAction::settings("playbooks")
    );
}

#[test]
fn an_on_feed_tile_says_what_its_check_found_and_can_turn_off() {
    let on = tiles::feed_view("deals", true, &[], NOW);
    let v = feed_turn(
        "deals",
        on,
        Some("Checked 4 wishlisted games. No new sales.".into()),
    );
    assert_eq!(
        v.text.detail.as_deref(),
        Some("Checked 4 wishlisted games. No new sales.")
    );
    assert!(v
        .buttons
        .iter()
        .any(|b| b.label == "Turn off" && b.action == TileAction::setup("deals", true)));
    // A turn-on that couldn't find an account says why on the Off tile.
    let off = tiles::feed_view("achievements", false, &[], NOW);
    let v = feed_turn(
        "achievements",
        off,
        Some("Sign in to Steam on this PC once, then tap Turn on again.".into()),
    );
    assert_eq!(v.buttons[0].label, "Turn on");
    assert!(v
        .text
        .detail
        .as_deref()
        .unwrap()
        .starts_with("Sign in to Steam"));
}

#[test]
fn updates_opens_its_page_and_shows_what_the_page_last_found() {
    use nyx_core::home::updates::{Found, Sources, UpdateItem};
    let fresh = updates_view("3.5.0", None);
    assert_eq!(fresh.text.caption, "Tap to see what's waiting to update");
    assert_eq!(fresh.tap, Some(TileAction::nav("updates")));
    assert_eq!(fresh.buttons[0].action, TileAction::nav("updates"));
    let read = Sources {
        version: "3.5.0".into(),
        steam: Some(vec!["Hades II".into()]),
        system: Some(Found::items(vec![
            UpdateItem::named("linux"),
            UpdateItem::named("mesa"),
        ])),
        gpu_driver: Some("560.35".into()),
        ..Sources::default()
    };
    let v = updates_view("3.5.0", Some(&read));
    // The same count the Updates page heads with: one game and two packages.
    assert_eq!(v.text.big, "3 waiting");
    assert_eq!(v.text.caption, "Hades II · 2 system packages");
    assert_eq!(v.text.detail.as_deref(), Some("GPU driver 560.35"));
    assert_eq!(nyx_core::home::updates::page(&read).headline, v.text.big);

    let apps_only = Sources {
        version: "3.5.0".into(),
        apps: Some(Found::items(vec![UpdateItem::named("7-Zip")])),
        ..Sources::default()
    };
    let v = updates_view("3.5.0", Some(&apps_only));
    assert_eq!(v.text.big, "1 waiting");
    assert_eq!(v.text.caption, "1 app update");
}

#[test]
fn the_journal_tile_opens_a_mission_chat_only_for_a_viewer_who_sees_it() {
    let question = |mission: Option<&str>| journal::Question {
        id: "q1".into(),
        question: "Which router?".into(),
        status: "Investigating".into(),
        active: true,
        options: Vec::new(),
        leaning: None,
        chosen: None,
        mission: mission.map(str::to_string),
        board_id: None,
    };
    let page = journal::Page {
        active: vec![question(Some("shell-desktop-1")), question(None)],
        history: Vec::new(),
    };
    let open = Some(TileAction::OpenChat {
        id: "shell-desktop-1".into(),
    });

    // A paired browser that didn't start the chat gets no way into it, and
    // no Journal page to fall back to.
    let stranger = journal_view(&page, &Viewer::Web(&|_| false));
    assert_eq!(stranger.rows[0].label, "Which router?");
    assert_eq!(stranger.rows[0].tap, None);
    assert_eq!(stranger.rows[1].tap, None);

    let owner = journal_view(&page, &Viewer::Web(&|id| id == "shell-desktop-1"));
    assert_eq!(owner.rows[0].tap, open);

    let desktop = journal_view(&page, &Viewer::Desktop);
    assert_eq!(desktop.rows[0].tap, open);
    assert_eq!(desktop.rows[1].tap, Some(TileAction::nav("journal")));
}

#[test]
fn todays_pick_sends_a_skill_idea_to_pulse_instead_of_a_chat() {
    let idea = |skill: bool| crate::pulse::Idea {
        id: "i1".into(),
        title: "Tidy the board".into(),
        icon: String::new(),
        summary: "Sort open cards".into(),
        kind: "Learn".into(),
        action: "sort cards by due date".into(),
        verdict: None,
        fix: String::new(),
        more: String::new(),
        chips: Vec::new(),
        loved: false,
        evidence: String::new(),
        skill,
    };
    let page = |skill: bool| crate::pulse::Page {
        feed: Vec::new(),
        today: 0,
        ideas: vec![crate::pulse::Group {
            label: String::new(),
            ideas: vec![idea(skill)],
        }],
        note: String::new(),
        weather_note: String::new(),
        areas: Vec::new(),
        variety: "balanced".into(),
    };
    let skill = daily_drop_view(&page(true));
    assert_eq!(skill.buttons.len(), 1);
    assert_eq!(skill.buttons[0].label, "Open Pulse");
    assert_eq!(skill.buttons[0].action, TileAction::nav_to("pulse", "i1"));
    assert_eq!(skill.tap, Some(TileAction::nav_to("pulse", "i1")));
    let plain = daily_drop_view(&page(false));
    assert_eq!(plain.buttons[0].label, "Let's do it");
    assert_eq!(
        plain.buttons[0].action,
        TileAction::DraftIdea {
            id: "i1".into(),
            text: "sort cards by due date".into(),
        }
    );
    assert_eq!(plain.buttons[1].label, "Open Pulse");
}

#[test]
fn the_local_ai_tile_says_off_when_the_switch_is_off() {
    let cfg = local_ai::LocalAiConfig::default();
    let tile = |on, ready| {
        let v = local_ai_view(&cfg, true, on, ready);
        (v.text.big, v.text.tone, v.text.detail)
    };
    let steps_aside = Some("Steps aside while you play".to_string());
    assert_eq!(tile(false, false), ("Off".to_string(), Tone::Quiet, None));
    assert_eq!(
        tile(true, true),
        ("Ready".to_string(), Tone::Normal, steps_aside.clone())
    );
    assert_eq!(
        tile(true, false),
        ("Paused".to_string(), Tone::Warn, steps_aside)
    );
    for on in [true, false] {
        let empty = local_ai_view(&cfg, false, on, false);
        assert_eq!(
            (empty.state, empty.text.big.as_str()),
            (TileState::Empty, "—"),
            "with nothing installed the tile offers Set up either way"
        );
    }
}

#[test]
fn cold_start_layout_page_is_fast_warming_and_spawns_zero_probes() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    reset_snapshots_for_test();
    nyx_agent::device::reset_probe_spawn_count();

    let d = std::env::temp_dir().join(format!("shell-cold-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let settings = crate::settings::ShellSettings::default();
    let src = crate::home::Sources {
        config_dir: &d,
        workspace: &d,
        settings: &settings,
        caps: crate::capabilities::current(),
        clock: nyx_core::LocalClock {
            now_ms: NOW,
            weekday: 1,
            hour: 9,
            minute: 0,
        },
        viewer: Viewer::Desktop,
        conversation_id: None,
    };

    let t0 = std::time::Instant::now();
    let page = crate::home::layout_page(&src);
    let elapsed = t0.elapsed();

    let modules: Vec<&str> = page.slots.iter().map(|s| s.module.as_str()).collect();
    assert_eq!(
        modules,
        vec![
            "workboard",
            "decisions",
            "pc_loadout",
            "objectives",
            "recent_chats",
            "automations",
            "up_next"
        ]
    );
    let pc = &page.slots[2];
    match &pc.tile {
        crate::home::Tile::View { view } => {
            assert_eq!(view.state, TileState::Warming);
            assert_eq!(serde_json::to_value(view.state).unwrap(), "warming");
        }
        other => panic!("expected view tile for pc_loadout, got {other:?}"),
    }
    assert_eq!(
        nyx_agent::device::probe_spawn_count(),
        0,
        "cold-start layout_page must start 0 child processes"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(300),
        "cold-start layout_page took {elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn blocked_warmer_probe_never_stalls_slot_reads_and_is_single_flight() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    reset_snapshots_for_test();
    let d = std::env::temp_dir().join(format!("shell-blocked-warm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let settings = crate::settings::ShellSettings::default();
    let src = crate::home::Sources {
        config_dir: &d,
        workspace: &d,
        settings: &settings,
        caps: crate::capabilities::current(),
        clock: nyx_core::LocalClock {
            now_ms: NOW,
            weekday: 1,
            hour: 9,
            minute: 0,
        },
        viewer: Viewer::Desktop,
        conversation_id: None,
    };

    let seed = local_ai::Machine {
        ram_mb: Some(32_768),
        free_disk_mb: Some(128_000),
        ..empty_machine_for_test()
    };
    warm_for_test(seed, PcExtras::default());

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runs_bg = std::sync::Arc::clone(&runs);

    let worker = std::thread::spawn(move || {
        warm_machine_single_flight_with(|| {
            runs_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = started_tx.send(());
            let _ = release_rx.recv();
            local_ai::Machine {
                ram_mb: Some(65_536),
                free_disk_mb: Some(256_000),
                ..empty_machine_for_test()
            }
        });
    });

    started_rx.recv().unwrap();

    // Another refresh attempt while one is already in-flight must be skipped.
    let ran_second = warm_machine_single_flight_with(|| {
        runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        empty_machine_for_test()
    });
    assert!(!ran_second);

    for i in 0..5 {
        let t0 = std::time::Instant::now();
        let tile = crate::home::slot_tile("pc_loadout", &src);
        let elapsed = t0.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(50),
            "call {i} took {elapsed:?}, expected < 50ms"
        );
        match tile {
            crate::home::Tile::View { view } => {
                assert_eq!(view.state, TileState::Ready);
                assert!(view.text.caption.contains("32 GB RAM"), "{:?}", view.text);
            }
            other => panic!("expected view tile, got {other:?}"),
        }
    }

    let _ = release_tx.send(());
    worker.join().unwrap();
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn home_reads_never_hit_network_with_closed_loopback_env() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    reset_snapshots_for_test();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = listener.local_addr().unwrap().port();
    drop(listener);

    let prev = std::env::var_os(crate::pulse_feed::NET_ENV);
    unsafe {
        std::env::set_var(
            crate::pulse_feed::NET_ENV,
            format!("http://127.0.0.1:{closed_port}"),
        );
    }

    let d = std::env::temp_dir().join(format!("shell-nonet-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let settings = crate::settings::ShellSettings::default();
    let src = crate::home::Sources {
        config_dir: &d,
        workspace: &d,
        settings: &settings,
        caps: crate::capabilities::current(),
        clock: nyx_core::LocalClock {
            now_ms: NOW,
            weekday: 1,
            hour: 9,
            minute: 0,
        },
        viewer: Viewer::Desktop,
        conversation_id: None,
    };

    let t0 = std::time::Instant::now();
    let page = crate::home::layout_page(&src);
    assert_eq!(page.slots.len(), 7);
    for m in nyx_core::home::REGISTRY {
        let _ = crate::home::slot_tile(m.id, &src);
    }
    let elapsed = t0.elapsed();

    match prev {
        Some(v) => unsafe { std::env::set_var(crate::pulse_feed::NET_ENV, v) },
        None => unsafe { std::env::remove_var(crate::pulse_feed::NET_ENV) },
    }
    let _ = std::fs::remove_dir_all(&d);

    assert!(
        elapsed < std::time::Duration::from_millis(300),
        "layout + all slot reads took {elapsed:?}"
    );
}

fn test_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "shell-home-tiles-{tag}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn test_game(app_id: u32, name: &str) -> library::Game {
    library::Game {
        app_id,
        name: name.into(),
        installed: true,
        last_played: NOW / 1000 - 10 * 86_400,
        playtime_min: 120,
    }
}

#[test]
fn running_games_show_live_and_restart_the_session_on_a_switch() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = test_dir("running");
    let settings = crate::settings::ShellSettings::default();
    let src = Sources {
        config_dir: &d,
        workspace: &d,
        settings: &settings,
        caps: crate::capabilities::current(),
        clock: nyx_core::LocalClock::at_offset(NOW, 0),
        viewer: Viewer::Desktop,
        conversation_id: None,
    };
    let games = vec![
        test_game(1, "Hades"),
        test_game(2, "Portal 2"),
        test_game(3, "Celeste"),
    ];
    STEAM_LIBRARY_SNAP.swap(library::Page {
        steam_found: true,
        games,
    });
    record_session(None, NOW);
    let idle = view("now_playing", &src).unwrap();
    assert_eq!(idle.tag, None);
    assert!(idle.text.caption.starts_with("Last played"));

    let portal = RunningGame {
        steam_app: Some(2),
        process: None,
    };
    record_session(Some(portal.clone()), NOW - 20 * 60_000);
    let live = view("now_playing", &src).unwrap();
    assert_eq!(live.text.big, "Portal 2");
    assert_eq!(live.text.caption, "Playing now · 2.0 h total");
    assert_eq!(live.tag.as_deref(), Some("LIVE"));
    let timer = view("session_timer", &src).unwrap();
    assert_eq!(timer.text.big, "20 min");
    assert_eq!(timer.text.caption, "Portal 2 · this session");

    record_session(Some(portal), NOW - 10 * 60_000);
    assert_eq!(view("session_timer", &src).unwrap().text.big, "20 min");

    record_session(
        Some(RunningGame {
            steam_app: None,
            process: Some("minecraft".into()),
        }),
        NOW - 5 * 60_000,
    );
    let switched = view("now_playing", &src).unwrap();
    assert_eq!(switched.text.big, "minecraft");
    assert_eq!(switched.tag.as_deref(), Some("LIVE"));
    let timer = view("session_timer", &src).unwrap();
    assert_eq!(timer.text.big, "5 min");
    assert_eq!(timer.text.caption, "minecraft · this session");

    record_session(None, NOW);
    assert_eq!(view("session_timer", &src).unwrap().state, TileState::Empty);

    let first = crate::home::slot_tile("what_to_play", &src);
    let mut picks = Vec::new();
    for i in 0..3 {
        if i > 0 {
            reroll_what_to_play();
        }
        match crate::home::slot_tile("what_to_play", &src) {
            crate::home::Tile::View { view } => {
                assert!(view
                    .buttons
                    .iter()
                    .any(|b| b.label == "Another" && b.action == TileAction::Reroll));
                picks.push(view.text.big);
            }
            other => panic!("expected a shared tile, got {other:?}"),
        }
    }
    match first {
        crate::home::Tile::View { view } => assert_eq!(picks[0], view.text.big),
        other => panic!("expected a shared tile, got {other:?}"),
    }
    assert_ne!(picks[0], picks[1]);
    assert_ne!(picks[1], picks[2]);
    assert_ne!(picks[0], picks[2]);

    match crate::home::slot_tile("up_next", &src) {
        crate::home::Tile::UpNext { games } => {
            assert_eq!(games[0].name, "Hades");
            assert!(
                games[0].detail.starts_with("2.0 h played · last played "),
                "{}",
                games[0].detail
            );
        }
        other => panic!("expected Up Next, got {other:?}"),
    }
    STEAM_LIBRARY_SNAP.clear_for_test();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn decisions_include_chat_approvals_the_viewer_can_see() {
    let d = test_dir("decisions");
    let settings = crate::settings::ShellSettings::default();
    let mut src = Sources {
        config_dir: &d,
        workspace: &d,
        settings: &settings,
        caps: crate::capabilities::current(),
        clock: nyx_core::LocalClock::at_offset(NOW, 0),
        viewer: Viewer::Desktop,
        conversation_id: None,
    };
    assert_eq!(view("decisions", &src).unwrap().text.big, "All clear");
    crate::inbox::note(
        "home-test-chat",
        &crate::agent::UiEvent::Permission {
            id: "home-test-ask".into(),
            title: "run_command".into(),
            action: "cargo test".into(),
            reason: "check the fix".into(),
            hard: true,
        },
    );
    let desktop = view("decisions", &src).unwrap();
    assert_eq!(desktop.text.big, "1");
    assert_eq!(desktop.rows[0].value, "Approval");
    assert_eq!(
        desktop.rows[0].tap,
        Some(TileAction::OpenChat {
            id: "home-test-chat".into()
        })
    );
    let none = |_: &str| false;
    src.viewer = Viewer::Web(&none);
    assert_eq!(view("decisions", &src).unwrap().text.big, "All clear");
    let owns = |id: &str| id == "home-test-chat";
    src.viewer = Viewer::Web(&owns);
    assert_eq!(view("decisions", &src).unwrap().text.big, "1");
    crate::inbox::answered("home-test-chat", "home-test-ask");
    src.viewer = Viewer::Desktop;
    assert_eq!(view("decisions", &src).unwrap().text.big, "All clear");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn playbooks_show_the_files_that_could_not_be_read() {
    let d = test_dir("playbooks");
    let folder = d.join("playbooks");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("broken.toml"), [0xff, 0xfe, 0xff]).unwrap();
    std::fs::write(folder.join("bad.toml"), "this is not = [valid").unwrap();
    let v = playbooks_view(&crate::playbooks::load(&d));
    assert_eq!(v.text.tone, Tone::Warn);
    assert!(
        v.text.caption.contains("2 need a fix"),
        "{}",
        v.text.caption
    );
    assert!(
        v.rows[0].label.starts_with("bad.toml:"),
        "{}",
        v.rows[0].label
    );
    assert!(
        v.rows[1]
            .label
            .starts_with("broken.toml: couldn't read the file"),
        "{}",
        v.rows[1].label
    );

    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::write(&folder, "not a folder").unwrap();
    let page = crate::playbooks::load(&d);
    assert_eq!(page.problems.len(), 1);
    assert!(page.problems[0].starts_with("Couldn't read the playbooks folder:"));

    let empty = playbooks_view(&crate::playbooks::Page {
        rows: Vec::new(),
        problems: vec!["Couldn't read the playbooks folder: denied".into()],
    });
    assert_eq!(empty.state, TileState::Error);
    assert_eq!(
        empty.text.caption,
        "Couldn't read the playbooks folder: denied"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn updates_caption_lists_every_source_in_the_count() {
    use nyx_core::home::updates::{Drivers, Found, Sources as Updates, UpdateItem};
    let s = Updates {
        loadout_newer: Some("9.0.0".into()),
        steam: Some(vec!["Hades".into(), "Portal 2".into()]),
        system: Some(Found::items(vec![UpdateItem::named("linux")])),
        apps: Some(Found::items(vec![UpdateItem::named("7-Zip")])),
        windows: Some(Found::items(vec![
            UpdateItem::named("KB1"),
            UpdateItem::named("KB2"),
        ])),
        drivers: Some(Drivers::Windows {
            items: vec![UpdateItem::named("GPU")],
        }),
        ..Updates::default()
    };
    let v = updates_view("3.5.0", Some(&s));
    assert_eq!(v.text.big, "8 waiting");
    assert_eq!(
        v.text.caption,
        format!(
            "{} · 2 Steam games · 1 system package · 1 app update · 2 Windows updates · 1 driver update",
            nyx_core::brand::product_name()
        )
    );
}

#[test]
fn objectives_show_todays_app_objectives_whatever_chat_is_open() {
    use nyx_core::objectives::{self, GoalAct};
    let d = test_dir("objectives");
    let settings = crate::settings::ShellSettings::default();
    let mut src = Sources {
        config_dir: &d,
        workspace: &d,
        settings: &settings,
        caps: crate::capabilities::current(),
        clock: nyx_core::LocalClock::at_offset(NOW, 0),
        viewer: Viewer::Desktop,
        conversation_id: Some("some-chat".into()),
    };
    let mut o = objectives::Objectives::default();
    objectives::apply(
        &mut o,
        &[
            GoalAct::Add {
                text: "99 fishing in osrs".into(),
            },
            GoalAct::Add {
                text: "finish hades".into(),
            },
        ],
        &[],
        NOW,
    );
    objectives::save(&d, &o).unwrap();
    let read = |src: &Sources<'_>| match crate::home::slot_tile("objectives", src) {
        crate::home::Tile::Objectives { today, .. } => today,
        other => panic!("expected objectives, got {other:?}"),
    };
    let today = read(&src);
    assert_eq!(today.len(), 1);
    assert_eq!(today[0].title, "Old School RuneScape · 99 fishing");
    src.conversation_id = None;
    assert_eq!(read(&src), today);

    let hades = o.goals[1].id.clone();
    assert!(o.done(&hades, NOW));
    objectives::save(&d, &o).unwrap();
    let today = read(&src);
    assert_eq!(today.len(), 2);
    assert!(today[1].done);
    src.clock = nyx_core::LocalClock::at_offset(NOW + 2 * 86_400_000, 0);
    assert!(read(&src).iter().all(|g| !g.done));
    let _ = std::fs::remove_dir_all(&d);
}
