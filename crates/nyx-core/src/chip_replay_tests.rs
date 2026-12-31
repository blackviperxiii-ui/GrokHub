//! Offline proof for the chip engine, with no model call and nothing for a
//! person to run.
//!
//! **Replay.** A scripted month of a person with steady habits: four times of
//! day, two steps each, the second following the first, and one step in ten
//! swapped for a random one. At each step the engine ranks the pool, the
//! person does their next step (from the row when it is there, another way
//! when not), and the engine learns as it would in the app. Recall@3 and
//! MRR@3 are read over the last three weeks and compared with a frecency
//! ranking over the same rows, so both show chips equally often.
//!
//! **Speed.** Ranking 200 candidates against a full log stays well inside a
//! frame, and the whole chip memory stays small.

use crate::chip_rank::{rank_quick_chips, rank_quick_chips_from, RankCtx, CHIP_ROW_MAX};
use crate::chip_store::{
    log_chip_outcome, log_chips_shown, outcome_signals, shown_signals, ChipClient, CHIP_LOG_MAX,
};
use crate::chips::{remember_chip_click, ChipKind, ChipMemory, QuickChip};
use crate::learn::{Beliefs, Signal};

const HOUR_MS: u64 = 60 * 60 * 1000;
const DAYS: u64 = 30;
const WARMUP_DAYS: u64 = 9;
/// Frecency's half-life, as in the engine.
const HALF_LIFE_MS: f64 = 14.0 * 24.0 * HOUR_MS as f64;

fn act(i: usize) -> QuickChip {
    QuickChip {
        id: format!("act-{i}"),
        label: format!("Step {i}"),
        value: format!("Do step {i}."),
        kind: ChipKind::Chat,
        score: 10.0,
        hint: String::new(),
        primary: false,
    }
}

/// Deterministic noise for the script.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// The month: (time, hour, step).
fn script() -> Vec<(u64, u8, usize)> {
    const ROUTINE: [(u8, [usize; 2]); 4] = [(8, [0, 1]), (12, [2, 3]), (18, [4, 5]), (22, [6, 7])];
    let mut rng = Rng(7);
    let mut out = Vec::new();
    for day in 0..DAYS {
        for (hour, steps) in ROUTINE {
            for (k, &step) in steps.iter().enumerate() {
                let step = if rng.next().is_multiple_of(10) {
                    (rng.next() % 8) as usize
                } else {
                    step
                };
                let at = day * 24 * HOUR_MS + u64::from(hour) * HOUR_MS + k as u64 * 60_000;
                out.push((at, hour, step));
            }
        }
    }
    out
}

/// Frecency alone: past uses, halved every two weeks.
fn frecency_row(history: &[(u64, usize)], now: u64, pool: usize) -> Vec<usize> {
    let mut score = vec![0.0f64; pool];
    for &(at, step) in history {
        score[step] += 0.5f64.powf(now.saturating_sub(at) as f64 / HALF_LIFE_MS);
    }
    let mut order: Vec<usize> = (0..pool).collect();
    order.sort_by(|&a, &b| score[b].total_cmp(&score[a]).then(a.cmp(&b)));
    order.truncate(CHIP_ROW_MAX);
    order
}

#[derive(Default)]
struct Score {
    steps: u32,
    hits: u32,
    rr: f64,
}

impl Score {
    fn add(&mut self, row: &[usize], target: usize) {
        self.steps += 1;
        if let Some(rank) = row.iter().position(|&s| s == target) {
            self.hits += 1;
            self.rr += 1.0 / (rank + 1) as f64;
        }
    }

    fn recall(&self) -> f64 {
        f64::from(self.hits) / f64::from(self.steps.max(1))
    }

    fn mrr(&self) -> f64 {
        self.rr / f64::from(self.steps.max(1))
    }
}

#[test]
fn the_engine_beats_frecency_on_a_month_of_steady_habits() {
    let pool: Vec<QuickChip> = (0..8).map(act).collect();
    let id_of = |c: &QuickChip| c.id.trim_start_matches("act-").parse::<usize>().unwrap();
    let mut mem = ChipMemory::default();
    // The learning engine's beliefs, told what the running app tells them.
    let mut beliefs = Beliefs::default();
    let hear = |beliefs: &mut Beliefs, told: Vec<Signal>| {
        for s in &told {
            beliefs.apply(s);
        }
    };
    let mut history: Vec<(u64, usize)> = Vec::new();
    let (mut engine, mut base) = (Score::default(), Score::default());
    let mut held_back = 0;
    for (i, (at, hour, target)) in script().into_iter().enumerate() {
        let ctx = RankCtx {
            surface: "composer",
            client: ChipClient::App,
            hour,
            now_ms: at,
            seed: i as u64,
            max: CHIP_ROW_MAX,
        };
        let row = rank_quick_chips_from(&beliefs, &mut mem, pool.clone(), ctx);
        let scored = at >= WARMUP_DAYS * 24 * HOUR_MS;
        if row.is_empty() {
            // Held back (or gated): neither ranking is counted for this step.
            held_back += 1;
        } else {
            let told = shown_signals(&mut mem, "composer", ChipClient::App, &row, at);
            hear(&mut beliefs, told);
            let shown: Vec<usize> = row.iter().map(id_of).collect();
            if scored {
                engine.add(&shown, target);
                base.add(&frecency_row(&history, at, pool.len()), target);
            }
            if shown.contains(&target) {
                let told = outcome_signals(
                    &mut mem,
                    "composer",
                    ChipClient::App,
                    &pool[target],
                    true,
                    at + 1_000,
                );
                hear(&mut beliefs, told);
            } else {
                crate::chip_health::log_chip_next_action(
                    &mut mem,
                    "composer",
                    ChipClient::App,
                    at + 1_000,
                );
            }
        }
        // The step is done either way: from the row, or another way.
        remember_chip_click(&mut mem, &pool[target], None, at + 1_000, hour);
        history.push((at, target));
    }
    assert!(engine.steps >= 120, "too few scored rows: {}", engine.steps);
    assert!(held_back > 0, "the holdout should take a few boundaries");
    assert!(
        mem.events
            .iter()
            .filter(|e| e.holdout)
            .all(|e| e.outcome.is_none() && !e.ignored),
        "no holdout row may ever be labeled"
    );
    let (r, b) = (engine.recall(), base.recall());
    let (m, bm) = (engine.mrr(), base.mrr());
    assert!(
        r >= b + 0.10,
        "Recall@3 engine {r:.2} vs frecency {b:.2} (MRR {m:.2} vs {bm:.2})"
    );
    assert!(m > bm, "MRR@3 engine {m:.2} vs frecency {bm:.2}");
    // The steps the habit predicts should mostly be on the row.
    assert!(r >= 0.6, "Recall@3 {r:.2}");
}

#[test]
fn ranking_two_hundred_chips_fits_in_a_frame_and_memory_stays_small() {
    let mut mem = ChipMemory::default();
    let pool: Vec<QuickChip> = (0..200)
        .map(|i| QuickChip {
            score: (i % 17) as f32,
            ..act(i)
        })
        .collect();
    // A full history: every chip used, the log at its cap.
    for (i, c) in pool.iter().enumerate() {
        remember_chip_click(&mut mem, c, None, i as u64 * 1_000, (i % 24) as u8);
    }
    for i in 0..CHIP_LOG_MAX as u64 {
        let row: Vec<QuickChip> = (0..3)
            .map(|k| pool[((i * 3 + k) % 200) as usize].clone())
            .collect();
        log_chips_shown(&mut mem, "composer", ChipClient::App, &row, 300_000 + i);
        if i % 4 == 0 {
            log_chip_outcome(
                &mut mem,
                "composer",
                ChipClient::App,
                &row[0],
                true,
                300_000 + i,
            );
        }
    }
    assert_eq!(mem.events.len(), CHIP_LOG_MAX);
    let mut times = Vec::new();
    for s in 0..200u64 {
        let ctx = RankCtx {
            surface: "home",
            client: ChipClient::App,
            hour: 9,
            now_ms: 10_000_000 + s,
            seed: s,
            max: CHIP_ROW_MAX,
        };
        let start = std::time::Instant::now();
        let row = rank_quick_chips(&mut mem, pool.clone(), ctx);
        times.push(start.elapsed());
        assert!(row.len() <= CHIP_ROW_MAX);
    }
    times.sort();
    let p99 = times[times.len() * 99 / 100];
    // An optimized build must stay under a millisecond; a test build is far
    // slower, so it gets room without hiding a real slowdown. A shared
    // Windows runner has gone past 40 ms in a test build, so it gets 100.
    let budget = if cfg!(debug_assertions) {
        std::time::Duration::from_millis(100)
    } else {
        std::time::Duration::from_millis(1)
    };
    assert!(p99 < budget, "p99 {p99:?} over {budget:?}");
    let bytes = serde_json::to_vec(&mem).unwrap().len();
    assert!(bytes < 5 * 1024 * 1024, "chip memory {bytes} bytes");
}

#[test]
fn fixed_log_replay_unbiased_vs_legacy_labels_with_holdout_and_propensity() {
    use crate::chip_rank::{learn_from_row, ChipRanker, SlotExam};
    use crate::chip_store::{ChipEvent, ChipOutcome, ShownChip};

    let dot12 = |a: &[f32], b: &[f32]| -> f32 { a.iter().zip(b).map(|(x, y)| x * y).sum() };
    let sigmoid = |z: f32| -> f32 { 1.0 / (1.0 + (-z).exp()) };
    let legacy_step = |ranker: &mut ChipRanker, x: &[f32], picked: bool, weight: f32| {
        let p = sigmoid(dot12(&ranker.mean, x));
        let y = if picked { 1.0 } else { 0.0 };
        for ((m, prec), &xi) in ranker
            .mean
            .iter_mut()
            .zip(ranker.precision.iter_mut())
            .zip(x)
        {
            *prec += weight * xi * xi * p * (1.0 - p);
            *m += weight * (y - p) * xi / *prec;
        }
        ranker.learned = ranker.learned.saturating_add(1);
    };
    let legacy_learn_from_row =
        |ranker: &mut ChipRanker, shown: &[ShownChip], outcome: Option<&ChipOutcome>| {
            if shown.is_empty() {
                return;
            }
            ranker.rows = ranker.rows.saturating_add(1);
            match outcome {
                Some(ChipOutcome::Picked { slot, .. }) => {
                    ranker.picks = ranker.picks.saturating_add(1);
                    for s in shown {
                        if s.slot < *slot {
                            legacy_step(ranker, &s.x, false, 1.0);
                        } else if s.slot == *slot {
                            legacy_step(ranker, &s.x, true, 1.0);
                        }
                    }
                }
                Some(ChipOutcome::Dismissed { slot, .. }) => {
                    if let Some(s) = shown.iter().find(|s| s.slot == *slot) {
                        legacy_step(ranker, &s.x, false, 1.0);
                    }
                }
                None => {
                    if let Some(s) = shown.iter().find(|s| s.slot == 0) {
                        legacy_step(ranker, &s.x, false, 0.25);
                    }
                }
            }
        };

    // Three distinct chip archetypes in a 3-slot row (12-dim features).
    let x_ask = vec![1.0, 0.85, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0];
    let x_page = vec![1.0, 0.65, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.5, 0.0, 0.0, 0.0];
    let x_cmd = vec![1.0, 0.45, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.5, 1.0, 0.0, 0.0];

    // Fixed deterministic log: 160 boundaries including 5% holdouts, picks across
    // slots 0/1/2 (slot 2 picked often, exposing legacy position bias against slot 0/1),
    // explicit dismissals, and ignored visible rows.
    let mut events = Vec::new();
    let mut holdouts = 0u32;
    for i in 0..160u64 {
        let at = 1_000_000 + i * 60_000;
        if crate::chip_health::in_holdout(i) {
            holdouts += 1;
            events.push(ChipEvent {
                at,
                surface: "composer".into(),
                client: ChipClient::App,
                holdout: true,
                ..ChipEvent::default()
            });
            continue;
        }
        let shown = vec![
            ShownChip {
                key: "k-ask".into(),
                source: "pred".into(),
                slot: 0,
                p: 0.60,
                x: x_ask.clone(),
            },
            ShownChip {
                key: "k-page".into(),
                source: "pred".into(),
                slot: 1,
                p: 0.30,
                x: x_page.clone(),
            },
            ShownChip {
                key: "k-cmd".into(),
                source: "reply".into(),
                slot: 2,
                p: 0.25,
                x: x_cmd.clone(),
            },
        ];
        // Mix: slot 2 picked 45%, slot 0 picked 30%, slot 1 picked 10%, dismissed 5%, ignored 10%.
        let bucket = i % 20;
        let (outcome, ignored) = match bucket {
            0..=8 => (
                Some(ChipOutcome::Picked {
                    key: "k-cmd".into(),
                    slot: 2,
                    at: at + 1_000,
                }),
                false,
            ),
            9..=14 => (
                Some(ChipOutcome::Picked {
                    key: "k-ask".into(),
                    slot: 0,
                    at: at + 1_000,
                }),
                false,
            ),
            15..=16 => (
                Some(ChipOutcome::Picked {
                    key: "k-page".into(),
                    slot: 1,
                    at: at + 1_000,
                }),
                false,
            ),
            17 => (
                Some(ChipOutcome::Dismissed {
                    key: "k-page".into(),
                    slot: 1,
                    at: at + 1_000,
                }),
                false,
            ),
            _ => (None, true),
        };
        events.push(ChipEvent {
            at,
            surface: "composer".into(),
            client: ChipClient::App,
            shown,
            outcome,
            ignored,
            ..ChipEvent::default()
        });
    }
    assert!(holdouts > 0, "fixed log must include holdout boundaries");

    let mut legacy = ChipRanker::default();
    let mut unbiased = ChipRanker::default();
    let mut labeled_holdouts = 0u32;

    // Evaluation accumulators on the second half (online prequential ranking before update).
    let eval_start = events.len() / 2;
    let mut legacy_r1 = 0.0f64;
    let mut legacy_mrr = 0.0f64;
    let mut legacy_ips_r1 = 0.0f64;
    let mut unbiased_r1 = 0.0f64;
    let mut unbiased_mrr = 0.0f64;
    let mut unbiased_ips_r1 = 0.0f64;
    let mut eval_picks = 0u32;
    let mut ips_denom = 0.0f64;

    let rank_indices = |ranker: &ChipRanker, shown: &[ShownChip]| -> Vec<usize> {
        let mut idx: Vec<usize> = (0..shown.len()).collect();
        idx.sort_by(|&a, &b| {
            dot12(&ranker.mean, &shown[b].x)
                .total_cmp(&dot12(&ranker.mean, &shown[a].x))
                .then(a.cmp(&b))
        });
        idx
    };

    for (idx, e) in events.iter().enumerate() {
        if e.holdout {
            if e.outcome.is_some() || e.ignored {
                labeled_holdouts += 1;
            }
            continue;
        }
        if idx >= eval_start {
            if let Some(ChipOutcome::Picked { slot, .. }) = &e.outcome {
                let target = usize::from(*slot);
                let p = f64::from(e.shown[target].p.max(0.05));
                let w = 1.0 / p;
                eval_picks += 1;
                ips_denom += w;

                let lo = rank_indices(&legacy, &e.shown);
                let lr = lo.iter().position(|&k| k == target).unwrap();
                legacy_mrr += 1.0 / (lr + 1) as f64;
                if lr == 0 {
                    legacy_r1 += 1.0;
                    legacy_ips_r1 += w;
                }

                let uo = rank_indices(&unbiased, &e.shown);
                let ur = uo.iter().position(|&k| k == target).unwrap();
                unbiased_mrr += 1.0 / (ur + 1) as f64;
                if ur == 0 {
                    unbiased_r1 += 1.0;
                    unbiased_ips_r1 += w;
                }
            }
        }
        if let Some(outcome) = &e.outcome {
            legacy_learn_from_row(&mut legacy, &e.shown, Some(outcome));
            learn_from_row(&mut unbiased, &mut SlotExam::default(), &e.shown, Some(outcome), e.shuffled);
        } else if e.ignored {
            legacy_learn_from_row(&mut legacy, &e.shown, None);
            learn_from_row(&mut unbiased, &mut SlotExam::default(), &e.shown, None, e.shuffled);
        }
    }

    assert_eq!(labeled_holdouts, 0, "no holdout row may be labeled");
    assert!(
        eval_picks >= 30,
        "expected >= 30 eval picks, got {eval_picks}"
    );

    let n = f64::from(eval_picks);
    let (lr1, lmrr, lips) = (legacy_r1 / n, legacy_mrr / n, legacy_ips_r1 / ips_denom);
    let (ur1, umrr, uips) = (
        unbiased_r1 / n,
        unbiased_mrr / n,
        unbiased_ips_r1 / ips_denom,
    );
    let legacy_ask_score = dot12(&legacy.mean, &x_ask);
    let unbiased_ask_score = dot12(&unbiased.mean, &x_ask);
    eprintln!(
        "fixed-log replay ({eval_picks} picks, {holdouts} holdouts): legacy R@1={lr1:.3} MRR={lmrr:.3} IPS-R@1={lips:.3} ask_logit={legacy_ask_score:.3} | unbiased R@1={ur1:.3} MRR={umrr:.3} IPS-R@1={uips:.3} ask_logit={unbiased_ask_score:.3}"
    );
    assert!(
        unbiased_ask_score > legacy_ask_score,
        "unbiased labels must not falsely depress slot-0 chip: unbiased={unbiased_ask_score:.3} vs legacy={legacy_ask_score:.3}"
    );
    assert!(
        umrr >= lmrr && uips >= lips,
        "unbiased policy should match or beat legacy MRR/IPS-R@1: unbiased=({umrr:.3}, {uips:.3}) vs legacy=({lmrr:.3}, {lips:.3})"
    );
}
