use super::*;
use nyx_core::local_setup;

const H: u64 = 3_600_000;

fn disk(ids: &[&str]) -> Vec<(&'static LocalModel, PathBuf)> {
    ids.iter()
        .map(|id| {
            let m = local_setup::model_by_id(id).expect("catalog model");
            (m, PathBuf::from(format!("/home/user/models/{}", m.file)))
        })
        .collect()
}

fn path(id: &str) -> PathBuf {
    PathBuf::from(format!(
        "/home/user/models/{}",
        local_setup::model_by_id(id).expect("catalog model").file
    ))
}

fn room(free_ram_mb: u64, free_vram_mb: Option<u64>) -> Room {
    Room {
        free_vram_mb,
        free_ram_mb,
        ..Room::default()
    }
}

fn settled<'a>(
    on_disk: &'a [(&'static LocalModel, PathBuf)],
    room: Option<Room>,
    last_use: Option<(SidecarHolder, u64)>,
) -> Facts<'a> {
    Facts {
        enabled: true,
        phase: Phase::Settled,
        now_ms: 10 * H,
        last_use,
        loaded: false,
        room,
        on_disk,
    }
}

const CHAT_MODELS: [&str; 4] = [
    "gemma-4-e4b-it-abliterated-q4_k",
    "ibm-granite4.2-3b-heretic-q4_k_m",
    "gemma-4-e2b-it-abliterated-q4_k",
    "gemma-4-26b-a4b-it-abliterated-q4_k",
];
const CODE_MODELS: [&str; 3] = [
    "qwen3-coder-30b-a3b-heretic-q4_k_m",
    "devstral-small2-24b-abliterated-q4_k_m",
    "ibm-granite4.2-3b-heretic-q4_k_m",
];

fn game(at_ms: u64, free_ram_mb: u64, free_vram_mb: u64, gpu_pct: u8) -> Sample {
    Sample {
        at_ms,
        game: true,
        free_vram_mb: Some(free_vram_mb),
        free_ram_mb: Some(free_ram_mb),
        gpu_pct: Some(gpu_pct),
    }
}

#[test]
fn a_game_is_loading_until_memory_and_gpu_hold_steady_for_the_window() {
    let mut t = Tracker::default();
    // Assets streaming in: free RAM keeps falling, so it never settles.
    assert_eq!(t.observe(game(0, 20_000, 8_000, 90)), Phase::Loading);
    assert_eq!(t.observe(game(10_000, 17_000, 6_000, 95)), Phase::Loading);
    assert_eq!(t.observe(game(20_000, 14_000, 4_500, 95)), Phase::Loading);
    assert_eq!(t.observe(game(30_000, 12_000, 4_000, 95)), Phase::Loading);
    assert_eq!(t.observe(game(40_000, 11_900, 4_000, 94)), Phase::Loading);
    // The 20 s reading (14_000 MB free) is still in the window.
    assert_eq!(t.observe(game(50_000, 11_800, 3_950, 96)), Phase::Loading);
    // The last 30 s moved free RAM by 200 MB, VRAM by 50 MB, GPU by 2 points.
    assert_eq!(t.observe(game(60_000, 11_800, 3_950, 95)), Phase::Settled);
}

#[test]
fn a_steady_game_settles_at_the_window_not_before() {
    let mut t = Tracker::default();
    assert_eq!(t.observe(game(0, 12_000, 4_000, 95)), Phase::Loading);
    assert_eq!(t.observe(game(10_000, 11_900, 4_000, 94)), Phase::Loading);
    assert_eq!(t.observe(game(20_000, 11_950, 4_050, 96)), Phase::Loading);
    assert_eq!(t.observe(game(29_999, 11_950, 4_050, 96)), Phase::Loading);
    assert_eq!(t.observe(game(30_000, 11_900, 4_000, 95)), Phase::Settled);
}

#[test]
fn a_gpu_burst_or_a_missing_memory_reading_keeps_the_game_loading() {
    let mut t = Tracker::default();
    for (i, pct) in [10u8, 12, 60, 11].into_iter().enumerate() {
        let at = i as u64 * 10_000;
        t.observe(game(at, 12_000, 4_000, pct));
    }
    assert_eq!(t.observe(game(40_000, 12_000, 4_000, 10)), Phase::Loading);

    let mut blind = Tracker::default();
    for i in 0..6u64 {
        let s = Sample {
            at_ms: i * 10_000,
            game: true,
            free_vram_mb: None,
            free_ram_mb: None,
            gpu_pct: None,
        };
        assert_eq!(blind.observe(s), Phase::Loading);
    }
}

#[test]
fn without_a_gpu_reading_steady_memory_alone_settles_it() {
    let mut t = Tracker::default();
    let s = |at_ms| Sample {
        at_ms,
        game: true,
        free_vram_mb: None,
        free_ram_mb: Some(9_000),
        gpu_pct: None,
    };
    assert_eq!(t.observe(s(0)), Phase::Loading);
    assert_eq!(t.observe(s(15_000)), Phase::Loading);
    assert_eq!(t.observe(s(30_000)), Phase::Settled);
}

#[test]
fn the_game_ending_forgets_the_window() {
    let mut t = Tracker::default();
    for i in 0..4u64 {
        t.observe(game(i * 10_000, 12_000, 4_000, 95));
    }
    let off = Sample {
        at_ms: 40_000,
        game: false,
        ..game(40_000, 12_000, 4_000, 95)
    };
    assert_eq!(t.observe(off), Phase::NoGame);
    assert_eq!(t.observe(game(50_000, 12_000, 4_000, 95)), Phase::Loading);
}

#[test]
fn nothing_loads_while_the_game_is_loading_or_before_it_runs() {
    let disk = disk(&CHAT_MODELS);
    let recent = Some((SidecarHolder::Chat, 10 * H - 60_000));
    let mut f = settled(&disk, Some(room(40_000, Some(8_000))), recent);
    f.phase = Phase::Loading;
    assert_eq!(decide(&f), Decision::Hold(Hold::StillLoading));
    f.phase = Phase::NoGame;
    assert_eq!(decide(&f), Decision::Hold(Hold::NoGame));
}

#[test]
fn the_games_setting_off_disables_the_reload() {
    let disk = disk(&CHAT_MODELS);
    let recent = Some((SidecarHolder::Chat, 10 * H - 60_000));
    let mut f = settled(&disk, Some(room(40_000, Some(8_000))), recent);
    assert_eq!(
        decide(&f),
        Decision::Load {
            model: path("ibm-granite4.2-3b-heretic-q4_k_m"),
            mode: SidecarHolder::Chat,
        }
    );
    f.enabled = false;
    assert_eq!(decide(&f), Decision::Hold(Hold::Off));
}

#[test]
fn no_reload_when_the_last_local_use_was_over_an_hour_ago() {
    let disk = disk(&CHAT_MODELS);
    let room = Some(room(40_000, Some(8_000)));
    let stale = settled(&disk, room, Some((SidecarHolder::Chat, 10 * H - H - 1)));
    assert_eq!(decide(&stale), Decision::Hold(Hold::NoRecentUse));
    let never = settled(&disk, room, None);
    assert_eq!(decide(&never), Decision::Hold(Hold::NoRecentUse));
    let edge = settled(&disk, room, Some((SidecarHolder::Chat, 10 * H - H)));
    assert!(matches!(decide(&edge), Decision::Load { .. }));
}

#[test]
fn no_reload_when_there_is_no_room_beside_the_game() {
    let disk = disk(&CHAT_MODELS);
    let recent = Some((SidecarHolder::Chat, 10 * H - 60_000));
    // The 3 GB model needs 3380 + 2048 MB, so 80% of free RAM must reach 5428.
    let tight = settled(&disk, Some(room(6_700, Some(8_000))), recent);
    assert_eq!(decide(&tight), Decision::Hold(Hold::NoRoom));
    let enough = settled(&disk, Some(room(6_800, Some(8_000))), recent);
    assert!(matches!(decide(&enough), Decision::Load { .. }));
    // The game is squeezed for VRAM: it is spilling into RAM we'd take.
    let squeezed = settled(&disk, Some(room(40_000, Some(900))), recent);
    assert_eq!(decide(&squeezed), Decision::Hold(Hold::NoRoom));
    let unread = settled(&disk, None, recent);
    assert_eq!(decide(&unread), Decision::Hold(Hold::NoRoom));
}

#[test]
fn a_chat_reload_picks_the_lightest_non_coding_model_that_fits() {
    let disk = disk(&CHAT_MODELS);
    let recent = Some((SidecarHolder::Chat, 10 * H - 60_000));
    let plenty = settled(&disk, Some(room(64_000, Some(8_000))), recent);
    assert_eq!(
        decide(&plenty),
        Decision::Load {
            model: path("ibm-granite4.2-3b-heretic-q4_k_m"),
            mode: SidecarHolder::Chat,
        }
    );
    let only_bigger = self::disk(&[CHAT_MODELS[0], CHAT_MODELS[3]]);
    // 5868 + 2048 = 7916 needs 9895 MB free; the 8399 MB one needs 13059.
    let some = settled(&only_bigger, Some(room(10_000, None)), recent);
    assert_eq!(
        decide(&some),
        Decision::Load {
            model: path("gemma-4-e4b-it-abliterated-q4_k"),
            mode: SidecarHolder::Chat,
        }
    );
    let little = settled(&only_bigger, Some(room(9_800, None)), recent);
    assert_eq!(decide(&little), Decision::Hold(Hold::NoRoom));
}

#[test]
fn a_code_reload_picks_the_lightest_coding_model_that_fits() {
    let disk = disk(&CODE_MODELS);
    let recent = Some((SidecarHolder::Code, 10 * H - 60_000));
    // The 3 GB chat model is lighter but not a coding model.
    let plenty = settled(&disk, Some(room(64_000, Some(8_000))), recent);
    assert_eq!(
        decide(&plenty),
        Decision::Load {
            model: path("devstral-small2-24b-abliterated-q4_k_m"),
            mode: SidecarHolder::Code,
        }
    );
    // Devstral needs 16190 + headroom, so 18_000 MB free RAM is still too tight.
    let tight = settled(&disk, Some(room(18_000, Some(8_000))), recent);
    assert_eq!(decide(&tight), Decision::Hold(Hold::NoRoom));
}

#[test]
fn a_mode_with_no_model_on_disk_loads_nothing() {
    let recent_code = Some((SidecarHolder::Code, 10 * H - 60_000));
    let chat_only = disk(&CHAT_MODELS);
    let f = settled(&chat_only, Some(room(64_000, Some(8_000))), recent_code);
    assert_eq!(decide(&f), Decision::Hold(Hold::NoModel));
    let recent_chat = Some((SidecarHolder::Chat, 10 * H - 60_000));
    let code_only = disk(&CODE_MODELS[..2]);
    let g = settled(&code_only, Some(room(64_000, Some(8_000))), recent_chat);
    assert_eq!(decide(&g), Decision::Hold(Hold::NoModel));
}

#[test]
fn a_model_already_loaded_is_left_alone() {
    let disk = disk(&CHAT_MODELS);
    let recent = Some((SidecarHolder::Chat, 10 * H - 60_000));
    let mut f = settled(&disk, Some(room(64_000, Some(8_000))), recent);
    f.loaded = true;
    assert_eq!(decide(&f), Decision::Hold(Hold::AlreadyLoaded));
}

#[test]
fn the_notices_are_short_and_name_the_model() {
    assert_eq!(
        loaded_notice(SidecarHolder::Code, "Devstral Small 2 24B"),
        "Your game has finished loading, so a light coding model (Devstral Small 2 24B) is back beside it."
    );
    assert_eq!(
        UNLOAD_NOTICE,
        "A game started, so the on-device model was unloaded to give it the memory and the GPU."
    );
}
