use super::*;
use crate::local_picker::BenchCache;
use crate::local_setup::CpuSimd;
use crate::model_library::rows;

fn pc(gpus: &[u64], ram_mb: u64, free_disk_mb: u64) -> Profile {
    Profile {
        gpus_vram_mb: gpus.to_vec(),
        unified: false,
        ram_mb,
        free_disk_mb,
        simd: CpuSimd::Avx2,
        llama_build: None,
        gpu_name: String::new(),
        amd_windows: false,
    }
}

fn lineup_for(p: &Profile, on: &[&str], free: Option<u64>) -> Lineup {
    let rows = rows(p, &BenchCache::new(), |m| on.contains(&m.id));
    recommend(&rows, p, free)
}

fn slot(l: &Lineup, g: Goal) -> &Slot {
    l.slot(g).unwrap()
}

fn id(s: &Slot) -> Option<&'static str> {
    s.pick.map(|m| m.id)
}

const E2B: &str = "gemma-4-e2b-it-abliterated-q4_k";
const E4B: &str = "gemma-4-e4b-it-abliterated-q4_k";
const G26: &str = "gemma-4-26b-a4b-it-abliterated-q4_k";

#[test]
fn an_8gb_gpu_gets_a_quick_model_an_everyday_one_a_step_up_and_pictures() {
    let p = pc(&[8_192], 32_768, 500_000);
    let l = lineup_for(&p, &[], Some(500_000));
    assert_eq!(l.slots.len(), Goal::ALL.len());
    assert_eq!(
        id(slot(&l, Goal::Everyday)),
        Some(E4B),
        "the picker's default"
    );
    assert_eq!(
        Some(E4B),
        crate::local_picker::preselected(&p).map(|m| m.id),
        "Everyday is what auto setup picks"
    );
    assert_eq!(id(slot(&l, Goal::Speed)), Some(E2B));
    // A mixture-of-experts model spills to RAM and still clears the floor.
    assert_eq!(id(slot(&l, Goal::Performance)), Some(G26));
    assert!(est_tok_s(&p, slot(&l, Goal::Performance).pick.unwrap()) >= PERFORMANCE_FLOOR_TOK_S);
    assert_eq!(id(slot(&l, Goal::Image)), Some("z-image-turbo-q4_k"));
    assert_eq!(slot(&l, Goal::Image).extras[0].kind, ModelKind::ImageGuard);
    assert_eq!(
        id(slot(&l, Goal::Video)),
        Some("wan2.2-ti2v-5b-q4_k_m"),
        "an 8 GB GPU is the smallest card the 5B video model targets"
    );
    // Hot-swap fit: Speed is smaller than Balance, Performance bigger.
    let run = |g| slot(&l, g).pick.unwrap().run_mb;
    assert!(run(Goal::Speed) < run(Goal::Everyday));
    assert!(run(Goal::Performance) > run(Goal::Everyday));
}

#[test]
fn the_queue_puts_the_everyday_model_first_and_each_draft_model_after_its_chat_model() {
    let p = pc(&[8_192], 32_768, 500_000);
    let l = lineup_for(&p, &[], Some(500_000));
    let ids: Vec<&str> = l.queue.iter().map(|m| m.id).collect();
    assert_eq!(ids[0], E4B);
    for (i, m) in l.queue.iter().enumerate() {
        if m.kind == ModelKind::Drafter {
            assert_eq!(Some(l.queue[i - 1].id), m.pairs_with, "{ids:?}");
        }
    }
    assert!(
        l.queue.iter().all(|m| !m.optional),
        "never an optional model"
    );
    let mut dedup = ids.clone();
    dedup.sort_unstable();
    dedup.dedup();
    assert_eq!(dedup.len(), ids.len(), "each model once");
    let line = lineup_line(&l);
    assert!(
        line.starts_with(&format!("Downloads {} models", l.queue.len()))
            || line.starts_with("Downloads 1 model"),
        "{line}"
    );
    for g in Goal::ALL {
        // Coding is said only once the user asks for it.
        let said = line.contains(&format!("{}: ", g.label()));
        assert_eq!(said, g != Goal::Coding, "{line}");
    }
}

#[test]
fn a_big_gpu_keeps_e4b_every_day_and_steps_up_to_the_fast_moe() {
    let p = pc(&[24_576], 65_536, 500_000);
    let l = lineup_for(&p, &[], None);
    assert_eq!(id(slot(&l, Goal::Everyday)), Some(E4B));
    assert_eq!(id(slot(&l, Goal::Performance)), Some(G26));
    let speed = slot(&l, Goal::Speed).pick.unwrap();
    assert!(speed.run_mb < slot(&l, Goal::Everyday).pick.unwrap().run_mb);
}

#[test]
fn a_cpu_only_pc_skips_a_step_up_too_slow_for_hot_swap() {
    let p = pc(&[], 16_384, 500_000);
    let l = lineup_for(&p, &[], None);
    assert_eq!(id(slot(&l, Goal::Everyday)), Some(E4B));
    assert_eq!(id(slot(&l, Goal::Speed)), Some(E2B));
    assert!(slot(&l, Goal::Performance).pick.is_none());
}

#[test]
fn what_is_on_disk_stays_in_the_lineup_but_out_of_the_queue() {
    let p = pc(&[8_192], 32_768, 500_000);
    let l = lineup_for(&p, &[E4B, "gemma-4-e4b-it-abliterated-mtp"], Some(500_000));
    let balance = slot(&l, Goal::Everyday);
    assert_eq!(id(balance), Some(E4B));
    assert!(balance.on_disk);
    assert!(l.queue.iter().all(|m| !m.id.starts_with("gemma-4-e4b")));
    assert!(slot_line(balance).ends_with("(downloaded)"));
}

#[test]
fn the_queue_stops_before_the_disk_runs_out_and_says_what_waits() {
    let p = pc(&[8_192], 32_768, 500_000);
    let full = lineup_for(&p, &[], Some(500_000));
    let need: u64 = full
        .queue
        .iter()
        .take_while(|m| m.id != G26)
        .map(|m| m.download_mb)
        .sum();
    let l = lineup_for(&p, &[], Some(need + DISK_HEADROOM_MB));
    let mb: u64 = l.queue.iter().map(|m| m.download_mb).sum();
    assert!(mb <= need, "{mb} > {need}");
    assert!(l.queue.iter().all(|m| m.id != G26));
    let perf = slot(&l, Goal::Performance);
    assert_eq!(id(perf), Some(G26));
    assert!(perf.note.starts_with("Needs "), "{}", perf.note);
    // A model and its draft model come together or not at all.
    assert!(!l.queue.iter().any(|m| m.pairs_with == Some(G26)));
}

#[test]
fn nothing_to_fetch_says_so_and_a_pc_without_avx_gets_no_chat_models() {
    let p = pc(&[8_192], 32_768, 500_000);
    let full = lineup_for(&p, &[], None);
    let all: Vec<&str> = full.queue.iter().map(|m| m.id).collect();
    let done = lineup_for(&p, &all, None);
    assert!(done.queue.is_empty());
    assert!(lineup_line(&done).starts_with("This PC has its best lineup."));
    let old = Profile {
        simd: CpuSimd::NoAvx,
        ..p
    };
    let l = lineup_for(&old, &[], None);
    for g in [Goal::Speed, Goal::Everyday, Goal::Performance] {
        assert!(slot(&l, g).pick.is_none());
        assert!(slot(&l, g).note.contains("AVX"), "{}", slot(&l, g).note);
    }
    assert!(l.queue.iter().all(|m| !m.is_chat()));
}

#[test]
fn lineup_line_has_no_stray_double_period_after_role_notes() {
    let p = pc(&[8_192], 16_384, 500_000);
    let l = lineup_for(&p, &[], Some(500_000));
    let line = lineup_line(&l);
    assert!(!line.contains(".."), "{line}");
    assert_eq!(lineup_roles(&l).len(), 5);
    assert!(lineup_head(&l).ends_with('.'), "{}", lineup_head(&l));
}

#[test]
fn a_gpu_starts_from_its_tiers_speed_estimate() {
    let e2b = ls::model_by_id(E2B).expect("catalog model");
    let speeds = e2b.profile.tok_s_tier;
    let (big, small) = (pc(&[24_564], 32_768, 0), pc(&[6_141], 16_384, 0));
    assert_eq!(Some(est_tok_s(&big, e2b)), speeds.t4);
    assert_eq!(Some(est_tok_s(&small, e2b)), speeds.t1);
    assert!(
        speeds.t4 > speeds.t1,
        "a bigger card reads the weights faster"
    );
}

fn named_pc(
    gpus: &[u64],
    ram_mb: u64,
    gpu_name: &str,
    amd_windows: bool,
    unified: bool,
) -> Profile {
    Profile {
        gpu_name: gpu_name.into(),
        amd_windows,
        unified,
        ..pc(gpus, ram_mb, 500_000)
    }
}

#[test]
fn tier_fixtures_pick_literal_performance_and_video() {
    // 16 GB AMD desktop: Everyday is E4B; 26B is the Performance step-up.
    let amd = named_pc(&[16_384], 65_536, "AMD Radeon RX 9070 XT", false, false);
    let l = lineup_for(&amd, &[], None);
    assert_eq!(id(slot(&l, Goal::Everyday)), Some(E4B));
    assert_eq!(id(slot(&l, Goal::Performance)), Some(G26));
    assert_eq!(id(slot(&l, Goal::Video)), Some("wan2.2-ti2v-5b-q4_k_m"));
    assert_eq!(
        l.reason,
        "Picked Gemma 4 26B-A4B for AMD Radeon RX 9070 XT (16 GB VRAM)."
    );

    // 8 GB NVIDIA: Everyday E4B, Performance MoE, video fits.
    let nvidia = named_pc(&[8_192], 32_768, "NVIDIA GeForce RTX 3070", false, false);
    let l = lineup_for(&nvidia, &[], None);
    assert_eq!(id(slot(&l, Goal::Everyday)), Some(E4B));
    assert_eq!(id(slot(&l, Goal::Performance)), Some(G26));
    assert_eq!(id(slot(&l, Goal::Video)), Some("wan2.2-ti2v-5b-q4_k_m"));

    // CPU-only: no Performance step-up, no video.
    let cpu = named_pc(&[], 32_768, "", false, false);
    let l = lineup_for(&cpu, &[], None);
    assert!(slot(&l, Goal::Performance).pick.is_none());
    assert!(slot(&l, Goal::Video).pick.is_none());
    assert_eq!(slot(&l, Goal::Video).note, "No video model fits this PC.");

    // Apple unified 32 GB: Everyday is E4B; 26B is the Performance step-up.
    let apple = named_pc(&[], 32_768, "Apple GPU", false, true);
    let l = lineup_for(&apple, &[], None);
    assert_eq!(id(slot(&l, Goal::Everyday)), Some(E4B));
    assert_eq!(id(slot(&l, Goal::Performance)), Some(G26));
    assert_eq!(id(slot(&l, Goal::Video)), Some("wan2.2-ti2v-5b-q4_k_m"));
    assert!(l.reason.contains("Apple unified memory"), "{}", l.reason);
}

#[test]
fn amd_windows_video_fits_but_isnt_supported_yet() {
    let amd = named_pc(&[16_384], 65_536, "AMD Radeon RX 9070 XT", true, false);
    let l = lineup_for(&amd, &[], None);
    assert_eq!(id(slot(&l, Goal::Everyday)), Some(E4B));
    assert_eq!(id(slot(&l, Goal::Performance)), Some(G26));
    assert!(slot(&l, Goal::Video).pick.is_none());
    assert_eq!(
        slot(&l, Goal::Video).note,
        "Fits, but AMD video on Windows isn't supported yet"
    );
}

#[test]
fn performance_follows_the_hardware_tiers_model() {
    let p = pc(&[8_192], 32_768, 500_000);
    let rows = rows(&p, &BenchCache::new(), |_| false);
    let t1 = recommend_for_tier(&rows, &p, None, &[], false, ls::model_by_id(E4B));
    assert_eq!(id(slot(&t1, Goal::Everyday)), Some(E4B));
    assert_eq!(id(slot(&t1, Goal::Performance)), None);
    let t2 = recommend_for_tier(&rows, &p, None, &[], false, ls::model_by_id(G26));
    assert_eq!(id(slot(&t2, Goal::Performance)), Some(G26));
}

fn unified(ram_mb: u64) -> Profile {
    named_pc(&[], ram_mb, "", false, true)
}

fn coding_lineup(p: &Profile, on: &[&str], free: Option<u64>, skipped: &[&str]) -> Lineup {
    let rows = rows(p, &BenchCache::new(), |m| on.contains(&m.id));
    recommend_skipping(&rows, p, free, skipped, true)
}

const QWEN3_4B: &str = "qwen3-4b-q4_k_m";
const CODER_7B: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const CODER_14B: &str = "qwen2.5-coder-14b-instruct-q4_k_m";
const DEVSTRAL: &str = "devstral-small2-24b-q4_k_m";
const NANBEIGE_IQ4: &str = "nanbeige4.3-33b-iq4_xs";
const NANBEIGE_Q4: &str = "nanbeige4.3-33b-q4_k_m";
const CODER_30B: &str = "qwen3-coder-30b-a3b-instruct-q4_k_m";
const NEXT_UD: &str = "qwen3-coder-next-80b-a3b-ud-iq4_xs";
const NEXT_IQ4: &str = "qwen3-coder-next-80b-a3b-iq4_xs";
const NEXT_Q4: &str = "qwen3-coder-next-80b-a3b-q4_k_m";

#[test]
fn the_coding_slot_takes_the_biggest_coder_each_machine_holds() {
    let gb = |n: u64| n * 1_024;
    let machines = [
        // CPU only: always the small general model, however much RAM.
        ("8 GB CPU", pc(&[], gb(8), 500_000), Some(QWEN3_4B)),
        ("16 GB CPU", pc(&[], gb(16), 500_000), Some(QWEN3_4B)),
        ("64 GB CPU", pc(&[], gb(64), 500_000), Some(QWEN3_4B)),
        ("4 GB RAM CPU", pc(&[], gb(4), 500_000), None),
        // Cards report a little under their label.
        ("4 GB GPU", pc(&[4_096], gb(16), 500_000), Some(QWEN3_4B)),
        ("6 GB GPU", pc(&[6_141], gb(16), 500_000), Some(CODER_7B)),
        ("8 GB GPU", pc(&[8_188], gb(16), 500_000), Some(CODER_7B)),
        ("10 GB GPU", pc(&[10_240], gb(32), 500_000), Some(CODER_7B)),
        ("12 GB GPU", pc(&[12_282], gb(32), 500_000), Some(CODER_14B)),
        ("16 GB GPU", pc(&[16_376], gb(32), 500_000), Some(DEVSTRAL)),
        (
            "16 GB GPU, reports less",
            pc(&[16_303], gb(32), 500_000),
            Some(DEVSTRAL),
        ),
        (
            "20 GB GPU",
            pc(&[20_464], gb(32), 500_000),
            Some(NANBEIGE_IQ4),
        ),
        (
            "22 GB GPU",
            pc(&[22_528], gb(32), 500_000),
            Some(NANBEIGE_Q4),
        ),
        ("24 GB GPU", pc(&[24_564], gb(32), 500_000), Some(CODER_30B)),
        ("32 GB GPU", pc(&[32_607], gb(64), 500_000), Some(CODER_30B)),
        (
            "2 x 20 GB GPU",
            pc(&[20_464, 20_464], gb(64), 500_000),
            Some(NEXT_UD),
        ),
        ("48 GB GPU", pc(&[49_140], gb(64), 500_000), Some(NEXT_Q4)),
        (
            "2 x 24 GB GPU",
            pc(&[24_564, 24_564], gb(64), 500_000),
            Some(NEXT_Q4),
        ),
        // Unified memory runs models from 70% of it.
        ("8 GB unified", unified(gb(8)), Some(QWEN3_4B)),
        ("16 GB unified", unified(gb(16)), Some(CODER_14B)),
        ("24 GB unified", unified(gb(24)), Some(DEVSTRAL)),
        ("32 GB unified", unified(gb(32)), Some(CODER_30B)),
        ("48 GB unified", unified(gb(48)), Some(CODER_30B)),
        ("64 GB unified", unified(gb(64)), Some(NEXT_IQ4)),
        ("128 GB unified", unified(gb(128)), Some(NEXT_Q4)),
    ];
    for (name, p, want) in machines {
        let l = coding_lineup(&p, &[], None, &[]);
        assert_eq!(id(slot(&l, Goal::Coding)), want, "{name}");
        let Some(m) = slot(&l, Goal::Coding).pick else {
            assert_eq!(
                slot(&l, Goal::Coding).note,
                "No coding model runs well on this PC."
            );
            continue;
        };
        assert!(m.run_mb <= p.capacity(), "{name}");
        assert!(est_tok_s(&p, m) >= PERFORMANCE_FLOOR_TOK_S, "{name}");
        assert_ne!(m.license, "Qwen Research License", "{name}");
    }
}

#[test]
fn the_coding_slot_downloads_only_when_asked_for_and_changes_no_other_slot() {
    let p = pc(&[24_564], 65_536, 500_000);
    let off = lineup_for(&p, &[], Some(500_000));
    let on = coding_lineup(&p, &[], Some(500_000), &[]);
    let queued = |l: &Lineup| l.queue.iter().any(|m| m.id == CODER_30B);
    assert!(!queued(&off));
    assert!(queued(&on));
    assert_eq!(off.slots, on.slots, "off still names the pick");
    assert_eq!(
        lineup_roles(&on).last().map(String::as_str),
        Some("Coding: Qwen3-Coder 30B-A3B Instruct")
    );
    assert!(lineup_roles(&off).iter().all(|r| !r.starts_with("Coding")));

    let done = coding_lineup(&p, &[CODER_30B], Some(500_000), &[]);
    assert!(slot(&done, Goal::Coding).on_disk);
    assert!(!queued(&done));
}

#[test]
fn a_coding_model_waits_for_disk_room_and_gives_way_when_it_failed_its_check() {
    let p = pc(&[24_564], 65_536, 500_000);
    let tight = coding_lineup(&p, &[E4B, E2B], Some(20_000), &[]);
    assert!(tight.queue.iter().all(|m| m.id != CODER_30B));
    let note = &slot(&tight, Goal::Coding).note;
    assert!(note.ends_with("more free disk."), "{note}");

    let l = coding_lineup(&p, &[], None, &[CODER_30B]);
    assert_eq!(id(slot(&l, Goal::Coding)), Some(NANBEIGE_Q4));
}
