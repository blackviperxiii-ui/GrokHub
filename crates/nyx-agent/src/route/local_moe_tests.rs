use super::*;

/// 40 layers, the first 4 dense; 36 of 300 MB of experts and 1,200 MB of the
/// rest. A sixteenth of the experts are read per token.
fn moe() -> GgufMeta {
    GgufMeta {
        block_count: 40,
        expert_count: 64,
        expert_used_count: 4,
        first_expert_block: 4,
        expert_bytes: 10_800 * 1_024 * 1_024,
        file_mb: 12_000,
        ..GgufMeta::default()
    }
}

#[test]
fn the_room_is_filled_by_whole_layers_then_by_thirds() {
    use ExpertPart::{OneThird, TwoThirds};
    let cases = [
        (0, (40, None)),
        (99, (40, None)),
        (100, (40, Some(OneThird))),
        (200, (40, Some(TwoThirds))),
        (300, (39, None)),
        (3_000 + 250, (30, Some(TwoThirds))),
        (10_800 - 1, (5, Some(TwoThirds))),
        (10_800, (0, None)),
    ];
    for (room, want) in cases {
        assert_eq!(place_experts(&moe(), room), want, "{room} MB");
    }
}

#[test]
fn weights_on_the_gpu_count_the_split_layer_and_skip_offloaded_ones() {
    let on_gpu = |ngl, n, part| weights_on_gpu_mb(&moe(), (ngl, 41), n, part);
    assert_eq!(on_gpu(41, 0, None), 12_000);
    // The dense first four hold no experts to move.
    assert_eq!(on_gpu(41, 4, None), 12_000);
    assert_eq!(on_gpu(41, 40, None), 1_200);
    assert_eq!(on_gpu(41, 40, Some(ExpertPart::TwoThirds)), 1_400);
    assert_eq!(on_gpu(41, 30, Some(ExpertPart::OneThird)), 1_200 + 3_100);
    // 21 layers on the CPU: their experts are there too, whatever the flag.
    assert_eq!(on_gpu(20, 10, None), 1_200 * 20 / 41 + 19 * 300);
    assert_eq!(on_gpu(0, 0, None), 0);
}

#[test]
fn a_token_costs_the_experts_in_use_and_more_from_ram() {
    let cost = |n, part, ram| token_cost(&moe(), (41, 41), n, part, ram);
    // All on the GPU: 1,200 + 10,800 / 16.
    assert_eq!(cost(0, None, 8.0), 1_875.0);
    // All experts in RAM: 1,200 + 8 * 675.
    assert_eq!(cost(40, None, 8.0), 6_600.0);
    assert_eq!(cost(40, None, 2.0), 2_550.0);
    // Two thirds of a layer back on the GPU save 7 * 200 / 16.
    assert_eq!(cost(40, Some(ExpertPart::TwoThirds), 8.0), 6_512.5);
}

fn point(ctx: u32, kv: KvType, draft: bool, cost: f64) -> Point {
    Point {
        ctx,
        kv,
        draft,
        cost,
    }
}

#[test]
fn the_front_drops_only_what_another_launch_beats_on_every_count() {
    let long = point(16_384, KvType::Q8, false, 900.0);
    let quick = point(16_384, KvType::Q4, false, 700.0);
    let short = point(8_192, KvType::Q8, false, 800.0);
    let worse = point(8_192, KvType::Q4, false, 800.0);
    let slow_pair = point(16_384, KvType::Q8, true, 950.0);
    assert_eq!(
        pareto(&[worse, long, slow_pair, quick, short]),
        [long, quick, short]
    );
}

#[test]
fn quality_and_context_are_given_up_only_for_a_real_speedup() {
    let best = point(16_384, KvType::Q8, false, 1_000.0);
    let pick = |others: &[Point]| {
        let mut all = others.to_vec();
        all.push(best);
        choose(&all, 16_384).unwrap()
    };
    // 10% faster on a worse cache: not worth it. A third faster: worth it.
    assert_eq!(pick(&[point(16_384, KvType::Q4, false, 900.0)]), best);
    let quick = point(16_384, KvType::Q8kQ4v, false, 750.0);
    assert_eq!(pick(&[quick]), quick);
    // Below the context a chat needs it takes twice the speed.
    assert_eq!(pick(&[point(8_192, KvType::Q8, false, 600.0)]), best);
    let twice = point(8_192, KvType::Q8, false, 500.0);
    assert_eq!(pick(&[twice]), twice);
    // A drafter that makes the same launch faster wins outright.
    let pair = point(16_384, KvType::Q8, true, 800.0);
    assert_eq!(pick(&[pair]), pair);
    assert_eq!(choose(&[], 16_384), None);
}

#[test]
fn a_drafter_is_dropped_only_when_the_model_alone_is_no_worse_at_all() {
    let alone = point(16_384, KvType::Q8, false, 1_000.0);
    assert!(draft_pays(point(16_384, KvType::Q8, true, 900.0), alone));
    assert!(!draft_pays(point(16_384, KvType::Q8, true, 1_100.0), alone));
    assert!(draft_pays(
        point(16_384, KvType::Q8, true, 1_100.0),
        point(8_192, KvType::Q8, false, 1_000.0)
    ));
}
