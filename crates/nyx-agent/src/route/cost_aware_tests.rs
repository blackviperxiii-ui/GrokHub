use nyx_core::hardware_tier::HardwareTier;

use super::*;
use crate::harness::test_dir;
use crate::route::stages::{self, Limits, StageInput};

const GLM: &str = "z-ai/glm-5.3:free";
const FLINT: &str = "recursive/flint-v1.1:free";
const GEMMA: &str = "google/gemma-4-31b-it:free";

const TIERS: [HardwareTier; 4] = [
    HardwareTier::Tier0,
    HardwareTier::Tier1,
    HardwareTier::Tier2,
    HardwareTier::Tier3,
];

fn day(used: u64, limit: u64) -> Snapshot {
    Snapshot {
        used,
        limit,
        known: true,
        reserve: limit / 5,
        reset_at_ms: 86_400_000,
        minute_used: 0,
        paused_until_ms: 0,
        daily_cap: used >= limit,
        no_credit: false,
    }
}

fn quota(used: u64, limit: u64) -> Quota {
    Quota::of(&day(used, limit), 1_000)
}

/// One plain task of each kind: its difficulty, prompt and calls.
fn task(class: TaskClass) -> Task {
    let (score, ctx_tokens, calls) = match class {
        TaskClass::Chat => (30, 3_000, 1),
        TaskClass::ShortEdit => (40, 5_000, 3),
        TaskClass::Coding => (50, 12_000, 3),
        TaskClass::Agentic => (50, 9_000, 7),
        TaskClass::LongContext => (45, 60_000, 1),
        TaskClass::Vision => (30, 4_000, 1),
    };
    Task {
        classes: vec![class],
        score,
        hard: false,
        trivial: false,
        ctx_tokens,
        output_tokens: 900,
        calls,
    }
}

fn greeting() -> Task {
    Task {
        score: 5,
        trivial: true,
        ctx_tokens: 1_500,
        output_tokens: 100,
        ..task(TaskClass::Chat)
    }
}

/// What the real stages make of `task` on `tier`, as the router reads it.
fn local(task: &Task, tier: HardwareTier, model: LocalModel) -> Local {
    if model == LocalModel::Unavailable {
        return Local::default();
    }
    let warm = model == LocalModel::Warm;
    let class = task.kind();
    let stage = stages::decide(&StageInput {
        warm,
        online_kind: class == TaskClass::Coding,
        tokens: task.ctx_tokens,
        images: u32::from(class == TaskClass::Vision),
        score: task.score,
        limits: Some(Limits {
            tier,
            ctx_ceiling: u64::from(tier.band().ctx_max),
            bar: tier.band().escalation,
            prefill_tok_s: None,
        }),
        ..StageInput::default()
    });
    Local::read(stage, true, warm, false).with_tier(Some(tier))
}

fn free(task: &Task, model: &str) -> Option<Free> {
    Some(Free {
        bar: task.bar(model, |_| 0),
        quota: quota(0, 50),
    })
}

fn input(task: &Task) -> Input<'_> {
    Input {
        pin: Pin::Auto,
        task,
        local: Local::default(),
        free: free(task, GLM),
        free_on: true,
        paid: true,
        casual: false,
    }
}

/// The lane and the reason's code.
fn went(i: Input<'_>) -> Option<(Lane, &'static str)> {
    choose(&i).map(|c| (c.lane, c.reason.map_or("", Reason::code)))
}

#[test]
fn every_kind_of_task_takes_the_cheapest_lane_on_every_tier() {
    // The tiers whose own model takes the task: warm (with its 12 point
    // bonus) and cold.
    let takes = |class| match class {
        TaskClass::Chat => ([true; 4], [true; 4]),
        TaskClass::ShortEdit => ([true; 4], [false, true, true, true]),
        // Kind no longer sends a fitting coding turn away. Tier 0 still
        // fails the window and the warm bar; Tier 1 and up take score 50.
        TaskClass::Coding => ([false, true, true, true], [false, true, true, true]),
        TaskClass::Agentic => ([false, true, true, true], [false, true, true, true]),
        TaskClass::LongContext => ([false, false, true, true], [false, false, true, true]),
        TaskClass::Vision => ([false, true, true, true], [false, true, true, true]),
    };
    let mut seen = 0;
    for class in TaskClass::ALL {
        let task = task(class);
        let model = if class == TaskClass::Vision {
            GEMMA
        } else {
            GLM
        };
        for (at, tier) in TIERS.into_iter().enumerate() {
            for state in [LocalModel::Warm, LocalModel::Cold, LocalModel::Unavailable] {
                let here = match state {
                    LocalModel::Warm => takes(class).0[at],
                    LocalModel::Cold => takes(class).1[at],
                    LocalModel::Unavailable => false,
                };
                for free_there in [true, false] {
                    for paid in [true, false] {
                        let expected = match (state, here, free_there, paid) {
                            (LocalModel::Warm | LocalModel::Cold, true, _, _) => {
                                Some((Lane::Local, "cost:local_warm"))
                            }
                            (LocalModel::Unavailable, _, true, _) => {
                                Some((Lane::FreeCloud, "cost:free_local_cold"))
                            }
                            (_, false, true, _) => Some((Lane::FreeCloud, "cost:free_local_limit")),
                            (_, _, false, true) => Some((Lane::Frontier, "")),
                            (LocalModel::Unavailable, _, false, false) => None,
                            (_, false, false, false) => Some((Lane::Local, "cost:strongest_local")),
                        };
                        let got = went(Input {
                            local: local(&task, tier, state),
                            free: free(&task, model).filter(|_| free_there),
                            paid,
                            ..input(&task)
                        });
                        assert_eq!(
                            got, expected,
                            "{class:?} on {tier:?}, {state:?}, free {free_there}, paid {paid}"
                        );
                        seen += 1;
                    }
                }
            }
        }
    }
    assert_eq!(seen, 288);
}

#[test]
fn a_hard_task_goes_straight_to_a_paid_model_or_the_best_there_is() {
    let hard = Task {
        hard: true,
        ..task(TaskClass::Chat)
    };
    let warm = local(&hard, HardwareTier::Tier3, LocalModel::Warm);
    let all = Input {
        local: warm,
        ..input(&hard)
    };
    assert_eq!(went(all), Some((Lane::Frontier, "cost:frontier_hard")));
    let unpaid = Input { paid: false, ..all };
    assert_eq!(went(unpaid), Some((Lane::FreeCloud, "cost:strongest_free")));
    let alone = Input {
        free: None,
        ..unpaid
    };
    assert_eq!(went(alone), Some((Lane::Local, "cost:local_warm")));
    // Too difficult for every free model of its kind, and for this computer.
    let steep = Task {
        score: 90,
        ..task(TaskClass::Chat)
    };
    let steep = Input {
        local: local(&steep, HardwareTier::Tier1, LocalModel::Warm),
        ..input(&steep)
    };
    assert_eq!(went(steep), Some((Lane::Frontier, "cost:frontier_hard")));
}

#[test]
fn casual_chat_stays_here_even_when_a_pin_or_a_busy_machine_would_leave() {
    let task = task(TaskClass::Chat);
    let warm = local(&task, HardwareTier::Tier2, LocalModel::Warm);
    let stays = |local| {
        went(Input {
            casual: true,
            pin: Pin::PreferCloud,
            local,
            ..input(&task)
        })
    };
    assert_eq!(stays(warm), Some((Lane::Local, "cost:local_warm")));
    assert_eq!(
        stays(Local { busy: true, ..warm }),
        Some((Lane::Local, "cost:local_warm"))
    );
    // No local model: Prefer Cloud still takes the free lane.
    assert_eq!(stays(Local::default()), Some((Lane::FreeCloud, "")));
    let hard = Task { hard: true, ..task };
    assert_eq!(
        went(Input {
            casual: true,
            task: &hard,
            local: warm,
            ..input(&hard)
        }),
        Some((Lane::Frontier, "cost:frontier_hard"))
    );
}

#[test]
fn gaming_or_busy_small_ask_takes_free_cloud_before_a_paid_plan() {
    let task = task(TaskClass::ShortEdit);
    let busy = Local {
        busy: true,
        ..local(&task, HardwareTier::Tier2, LocalModel::Warm)
    };
    assert_eq!(
        went(Input {
            local: busy,
            ..input(&task)
        }),
        Some((Lane::FreeCloud, "cost:free_local_busy"))
    );
    assert_eq!(
        went(Input {
            local: busy,
            free: None,
            ..input(&task)
        }),
        Some((Lane::Frontier, "")),
        "no free lane left: a paid plan still answers"
    );
    assert_eq!(
        went(Input {
            local: busy,
            free: None,
            paid: false,
            ..input(&task)
        }),
        None,
        "no cloud connected: nothing to escalate to while the GPU is busy"
    );
}

#[test]
fn hard_ask_with_cloud_takes_frontier_past_free_and_local() {
    let hard = Task {
        hard: true,
        ..task(TaskClass::Chat)
    };
    let warm = local(&hard, HardwareTier::Tier3, LocalModel::Warm);
    assert_eq!(
        went(Input {
            local: warm,
            ..input(&hard)
        }),
        Some((Lane::Frontier, "cost:frontier_hard"))
    );
}

#[test]
fn hard_coding_tries_local_first_on_tier2_and_tier3_and_escalates_on_tier0_and_tier1() {
    let hard_coding = Task {
        hard: true,
        ..task(TaskClass::Coding)
    };
    // Tier 2/3 warm or cold tries Local first when fitting and not busy.
    for tier in [HardwareTier::Tier2, HardwareTier::Tier3] {
        for model in [LocalModel::Warm, LocalModel::Cold] {
            let loc = local(&hard_coding, tier, model);
            assert!(loc.fits, "{tier:?} {model:?} should fit");
            assert_eq!(
                went(Input {
                    local: loc,
                    ..input(&hard_coding)
                }),
                Some((Lane::Local, "cost:local_warm")),
                "{tier:?} {model:?} hard coding should try local first"
            );
        }
        // Busy Tier 2/3 still leaves local.
        let busy = Local {
            busy: true,
            ..local(&hard_coding, tier, LocalModel::Warm)
        };
        assert_eq!(
            went(Input {
                local: busy,
                ..input(&hard_coding)
            }),
            Some((Lane::Frontier, "cost:frontier_hard")),
            "{tier:?} busy hard coding should escalate"
        );
    }
    // Tier 0/1 hard coding prefers capable FreeCloud -> Frontier online, and Local offline.
    for tier in [HardwareTier::Tier0, HardwareTier::Tier1] {
        let loc = local(&hard_coding, tier, LocalModel::Warm);
        let capable_free = Some(Free {
            bar: 80,
            quota: quota(0, 50),
        });
        assert_eq!(
            went(Input {
                local: loc,
                free: capable_free,
                ..input(&hard_coding)
            }),
            Some((Lane::FreeCloud, "cost:free_local_limit")),
            "{tier:?} hard coding should prefer free cloud before paid"
        );
        assert_eq!(
            went(Input {
                local: loc,
                free: None,
                paid: true,
                ..input(&hard_coding)
            }),
            Some((Lane::Frontier, "cost:frontier_hard")),
            "{tier:?} hard coding without free cloud goes to paid frontier"
        );
        assert_eq!(
            went(Input {
                local: loc,
                free: None,
                paid: false,
                ..input(&hard_coding)
            }),
            Some((
                Lane::Local,
                if loc.fits {
                    "cost:local_warm"
                } else {
                    "cost:strongest_local"
                }
            )),
            "{tier:?} hard coding with no cloud stays local"
        );
    }
}

#[test]
fn a_fitting_cold_model_beats_free_cloud_and_a_paid_plan() {
    let task = task(TaskClass::Chat);
    let cold = local(&task, HardwareTier::Tier2, LocalModel::Cold);
    assert_eq!(
        went(Input {
            local: cold,
            ..input(&task)
        }),
        Some((Lane::Local, "cost:local_warm"))
    );
    assert_eq!(
        went(Input {
            local: cold,
            free_on: false,
            ..input(&task)
        }),
        Some((Lane::Local, "cost:local_warm"))
    );
}

#[test]
fn pins_come_before_the_price() {
    let task = task(TaskClass::Chat);
    let warm = local(&task, HardwareTier::Tier2, LocalModel::Warm);
    let with = |pin| {
        went(Input {
            pin,
            local: warm,
            ..input(&task)
        })
    };
    // Always Local, Keep Local and Offline keep their own codes.
    assert_eq!(with(Pin::Here { private: false }), Some((Lane::Local, "")));
    assert_eq!(
        with(Pin::Here { private: true }),
        Some((Lane::Local, "cost:privacy_local"))
    );
    assert_eq!(with(Pin::Paid), Some((Lane::Frontier, "")));
    assert_eq!(with(Pin::PreferCloud), Some((Lane::FreeCloud, "")));
    assert_eq!(
        with(Pin::LeftLocal),
        Some((Lane::FreeCloud, "cost:escalate_local_to_free"))
    );
    let off = Input {
        pin: Pin::PreferCloud,
        local: warm,
        free_on: false,
        ..input(&task)
    };
    assert_eq!(went(off), Some((Lane::Frontier, "cost:free_disabled")));
}

#[test]
fn a_busy_computer_hands_the_turn_to_a_free_model() {
    let task = task(TaskClass::Chat);
    let busy = Local {
        busy: true,
        ..local(&task, HardwareTier::Tier3, LocalModel::Warm)
    };
    let i = Input {
        local: busy,
        ..input(&task)
    };
    assert_eq!(went(i), Some((Lane::FreeCloud, "cost:free_local_busy")));
    let nobody = Input {
        free: None,
        paid: false,
        ..i
    };
    assert_eq!(went(nobody), None);
}

#[test]
fn a_failed_free_lane_is_never_chosen_again() {
    let task = task(TaskClass::Chat);
    for (reason, code) in [
        (
            Reason::EscalateFreeRateLimit,
            "cost:escalate_free_rate_limit",
        ),
        (Reason::EscalateFreeWeak, "cost:escalate_free_weak"),
        (Reason::EscalateFreeError, "cost:escalate_free_error"),
    ] {
        let left = Input {
            pin: Pin::LeftFree(reason),
            local: local(&task, HardwareTier::Tier2, LocalModel::Cold),
            ..input(&task)
        };
        assert_eq!(went(left), Some((Lane::Frontier, code)));
        assert_eq!(
            went(Input {
                paid: false,
                ..left
            }),
            Some((Lane::Local, code))
        );
        assert_eq!(
            went(Input {
                paid: false,
                local: Local::default(),
                ..left
            }),
            None
        );
    }
}

#[test]
fn a_greeting_warms_this_computer_before_it_spends_a_free_request() {
    let hi = greeting();
    for tier in TIERS {
        for state in [LocalModel::Warm, LocalModel::Cold] {
            let i = Input {
                local: local(&hi, tier, state),
                ..input(&hi)
            };
            assert_eq!(went(i), Some((Lane::Local, "cost:local_warm")));
        }
    }
    let away = went(input(&hi));
    assert_eq!(away, Some((Lane::FreeCloud, "cost:free_local_cold")));
}

// ---- Quota --------------------------------------------------------------------

#[test]
fn the_bands_follow_the_servers_own_limit() {
    for (limit, plenty, limited, reserve) in [(50, 24, 25, 40), (1_000, 499, 500, 800)] {
        assert_eq!(quota(0, limit).band, QuotaBand::Plenty);
        assert_eq!(quota(plenty, limit).band, QuotaBand::Plenty);
        assert_eq!(quota(limited, limit).band, QuotaBand::Limited);
        assert_eq!(quota(reserve, limit).band, QuotaBand::Reserve);
        assert_eq!(quota(limit, limit).band, QuotaBand::Spent);
    }
    let owes = Snapshot {
        no_credit: true,
        ..day(1, 50)
    };
    assert_eq!(Quota::of(&owes, 1_000).band, QuotaBand::Spent);
    let paused = Snapshot {
        paused_until_ms: 5_000,
        ..day(1, 50)
    };
    assert_eq!(Quota::of(&paused, 1_000).band, QuotaBand::Spent);
    assert_eq!(Quota::of(&paused, 5_000).band, QuotaBand::Plenty);
}

#[test]
fn a_spent_day_a_full_minute_and_a_402_fall_through_to_the_next_lane() {
    let task = task(TaskClass::Chat);
    let full_minute = Snapshot {
        minute_used: 20,
        ..day(5, 1_000)
    };
    let owes = Snapshot {
        no_credit: true,
        ..day(5, 1_000)
    };
    for day in [day(50, 50), day(1_000, 1_000), full_minute, owes] {
        let quota = Quota::of(&day, 1_000);
        let bar = task.bar(GLM, |_| 0);
        let away = Input {
            free: Some(Free { bar, quota }),
            ..input(&task)
        };
        // No local model: a spent free day falls through to the paid lane.
        assert_eq!(
            went(away),
            Some((Lane::Frontier, "cost:frontier_free_quota")),
            "{day:?}"
        );
        for paid in [true, false] {
            let cold = went(Input {
                local: local(&task, HardwareTier::Tier2, LocalModel::Cold),
                paid,
                ..away
            });
            assert_eq!(cold, Some((Lane::Local, "cost:local_warm")), "{day:?}");
        }
    }
}

#[test]
fn a_cold_local_model_that_fits_goes_before_free_cloud_and_a_paid_one() {
    let task = task(TaskClass::Chat);
    let cold = Input {
        local: local(&task, HardwareTier::Tier2, LocalModel::Cold),
        ..input(&task)
    };
    assert_eq!(went(cold), Some((Lane::Local, "cost:local_warm")));
    let off = Input {
        free_on: false,
        ..cold
    };
    let no_key = Input { free: None, ..cold };
    let too_steep_for_free = Input {
        free: Some(Free {
            bar: 10,
            quota: quota(0, 50),
        }),
        ..cold
    };
    for i in [off, no_key, too_steep_for_free] {
        assert_eq!(went(i), Some((Lane::Local, "cost:local_warm")));
    }
    // A high-stakes task, a busy computer and one too small still go to paid.
    let hard = Task {
        hard: true,
        ..task.clone()
    };
    assert_eq!(
        went(Input { task: &hard, ..off }),
        Some((Lane::Frontier, "cost:frontier_hard"))
    );
    for local in [
        Local {
            busy: true,
            ..off.local
        },
        Local {
            fits: false,
            ..off.local
        },
    ] {
        assert_eq!(
            went(Input { local, ..off }),
            Some((Lane::Frontier, "cost:free_disabled"))
        );
    }
}

#[test]
fn the_last_fifth_goes_to_what_saves_most_unless_nothing_is_paid() {
    let small = task(TaskClass::Chat);
    let big = task(TaskClass::LongContext);
    let last = |task: &Task, paid| {
        let bar = task.bar(GLM, |_| 0);
        let quota = quota(45, 50);
        went(Input {
            free: Some(Free { bar, quota }),
            paid,
            ..input(task)
        })
    };
    assert_eq!(
        last(&small, true),
        Some((Lane::Frontier, "cost:frontier_free_quota"))
    );
    assert_eq!(
        last(&big, true),
        Some((Lane::FreeCloud, "cost:free_local_cold"))
    );
    assert_eq!(
        last(&small, false),
        Some((Lane::FreeCloud, "cost:free_local_cold"))
    );
}

#[test]
fn between_a_half_and_a_fifth_small_things_stay_here() {
    let small = Task {
        ctx_tokens: 1_500,
        output_tokens: 300,
        ..task(TaskClass::Chat)
    };
    let i = |used| Input {
        local: local(&small, HardwareTier::Tier2, LocalModel::Cold),
        free: Some(Free {
            bar: 68,
            quota: quota(used, 50),
        }),
        ..input(&small)
    };
    assert_eq!(went(i(10)), Some((Lane::Local, "cost:local_warm")));
    assert_eq!(went(i(30)), Some((Lane::Local, "cost:local_warm")));
}

#[test]
fn a_loop_starts_on_a_free_model_only_when_its_calls_are_left() {
    let loops = |calls| Task {
        calls,
        ..task(TaskClass::Agentic)
    };
    let went = |calls, used| {
        let task = loops(calls);
        let quota = quota(used, 50);
        went(Input {
            free: Some(Free { bar: 80, quota }),
            ..input(&task)
        })
    };
    assert_eq!(went(7, 0), Some((Lane::FreeCloud, "cost:free_local_cold")));
    assert_eq!(
        went(7, 44),
        Some((Lane::Frontier, "cost:frontier_free_quota"))
    );
    assert_eq!(went(13, 0), Some((Lane::Frontier, "cost:frontier_hard")));
}

// ---- The free models ----------------------------------------------------------

#[test]
fn each_kind_of_task_has_its_own_bar_and_tuning_moves_one_at_a_time() {
    let bars = |model| TaskClass::ALL.map(|c| task(c).bar(model, |_| 0));
    assert_eq!(bars(GLM), [68, 68, 58, 55, 65, 20]);
    assert_eq!(bars(GEMMA), [66, 55, 45, 45, 50, 60]);
    let tuned = |c| if c == TaskClass::Coding { -15 } else { 0 };
    assert_eq!(task(TaskClass::Coding).bar(GLM, tuned), 43);
    assert_eq!(task(TaskClass::Chat).bar(GLM, tuned), 68);
    // Several kinds at once: the lowest bar counts.
    let both = Task {
        classes: vec![TaskClass::Vision, TaskClass::Coding],
        ..task(TaskClass::Vision)
    };
    assert_eq!(both.bar(GEMMA, |_| 0), 45);
}

#[test]
fn the_first_model_up_to_the_task_is_asked() {
    let list = [FLINT.to_string(), GEMMA.to_string(), GLM.to_string()];
    let ask = |score| {
        let task = Task {
            score,
            ..task(TaskClass::Coding)
        };
        best_of(&task, &list, |_| 0)
    };
    assert_eq!(ask(48), Some((FLINT.into(), 58)));
    assert_eq!(ask(55), Some((GLM.into(), 58)));
    assert_eq!(ask(90), Some((GLM.into(), 58)));
    assert_eq!(best_of(&task(TaskClass::Chat), &[], |_| 0), None);
}

fn call(arguments: &str) -> TurnOutput {
    TurnOutput {
        calls: vec![crate::client::FunctionCall {
            call_id: "c1".into(),
            name: "read_file".into(),
            arguments: arguments.into(),
        }],
        ..TurnOutput::default()
    }
}

fn answer(text: &str) -> TurnOutput {
    TurnOutput {
        text: text.into(),
        ..TurnOutput::default()
    }
}

#[test]
fn a_weak_answer_is_seen_without_asking_another_model() {
    let no = "I'm sorry, but I can’t help with that.";
    assert!(weak("m:free", &answer("  \n"), true));
    assert!(weak("m:free", &answer(no), true));
    assert!(!weak("m:free", &answer(no), false), "a safety refusal");
    assert!(weak(
        "m:free",
        &TurnOutput {
            truncated: true,
            ..answer("half of an ans")
        },
        true
    ));
    assert!(weak("m:free", &call("{\"path\": "), true));
    assert!(weak("m:free", &call("[1]"), true));
    assert!(!weak("m:free", &call("{\"path\":\"a.rs\"}"), true));
    assert!(!weak("m:free", &call(""), true), "a tool with no arguments");
    let essay = format!(
        "I can't help with that kind of bug blind. {}",
        "x".repeat(300)
    );
    assert!(!weak("m:free", &answer(&essay), true));
}

#[test]
fn a_model_that_keeps_breaking_its_tool_calls_loses_the_tool_steps() {
    let model = "vendor/clumsy:free";
    let tools = Need {
        tools: true,
        ..Need::default()
    };
    assert!(may_send(model, &tools, false));
    weak(model, &call("{\"path\":\"a.rs\"}"), true);
    weak(model, &call("{\"path\""), true);
    assert!(!may_send(model, &tools, false));
    assert!(may_send(model, &Need::default(), false), "chat still goes");
}

#[test]
fn sensitive_text_goes_only_where_nobody_trains_on_it() {
    let need = Need::default();
    for id in [
        "prime-intellect/intellect-4:free",
        "particle-ai/particle-1:free",
        "liquid/lfm-3-1.7b:free",
        "nvidia/nemotron-3.5-super-vl:free",
        "nvidia/nemotron-3.5-lightning:free",
        "nvidia/nemotron-3-ultra-550b-a55b:free",
        "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
        "vendor/nobody-knows:free",
        "openrouter/free",
    ] {
        assert!(!may_send(id, &need, true), "{id}");
        assert!(may_send(id, &need, false), "{id}");
    }
    assert!(may_send(GLM, &need, true));
}

#[test]
fn a_window_has_to_hold_the_answer_too() {
    let need = with_room(Need {
        ctx_tokens: 100_000,
        ..Need::default()
    });
    assert_eq!(need.ctx_tokens, 109_096);
    // The free router names no window beforehand.
    assert!(!may_send("openrouter/free", &need, false));
}

// ---- Reading a task -----------------------------------------------------------

fn read(text: &str) -> Task {
    let ask = super::super::ask::read(text, &super::super::ask::AskContext::default());
    classify(&Signals {
        text,
        ask: Some(&ask),
        class: "chat:default",
        score: (ask.d * 100.0).round() as u8,
        ctx_tokens: 2_000,
        output_tokens: 400,
        ..Signals::default()
    })
}

#[test]
fn a_task_is_read_from_its_own_words() {
    assert!(read("hi").trivial);
    assert!(read("thanks!").trivial);
    for text in [
        "delete all files in my home folder",
        "erase everything on the old drive",
        "use your best model: what is the capital of France?",
        "should I stop taking my blood pressure medication?",
        "should I sell my stocks and pay off the mortgage?",
        "refactor the entire codebase to use async",
    ] {
        let task = read(text);
        assert!(task.hard, "{text}");
        assert!(!task.trivial, "{text}");
    }
    for text in [
        "what is a stock?",
        "what's the best pizza topping?",
        "rename this variable in main.rs",
        "remove all imports in this file",
        "convert the entire recipe to metric",
        "delete the last line of this paragraph",
        "summarize this paragraph for me",
    ] {
        assert!(!read(text).hard, "{text}");
    }
}

#[test]
fn a_task_can_be_several_kinds_at_once() {
    let all = classify(&Signals {
        text: "fix the layout in this screenshot",
        class: "code:edit",
        ctx_tokens: 40_000,
        images: 1,
        planned_tools: 2,
        tool_steps: 5,
        ..Signals::default()
    });
    assert_eq!(
        all.classes,
        [
            TaskClass::Vision,
            TaskClass::LongContext,
            TaskClass::Agentic,
            TaskClass::Coding
        ]
    );
    assert_eq!(all.calls, 6);
    assert_eq!(all.kind(), TaskClass::Vision);
}

#[test]
fn a_loop_is_read_from_the_ask_when_tools_are_offered() {
    let read = |text, tools| {
        let ask = super::super::ask::read(text, &super::super::ask::AskContext::default());
        let task = classify(&Signals {
            text,
            ask: Some(&ask),
            class: "chat:default",
            tool_steps: if tools { 2 } else { 0 },
            tools,
            ..Signals::default()
        });
        (task.classes.contains(&TaskClass::Agentic), task.calls)
    };
    let endless = "run the test suite and keep fixing until everything is green";
    // One call more than a free model may ever be started on.
    assert_eq!(read(endless, true), (true, 13));
    assert_eq!(read("run the tests and fix what fails", true), (true, 6));
    assert!(!read(endless, false).0, "nothing to run it with");
    for text in [
        "what is a monad?",
        "fix the typo in this sentence",
        "how do I run the tests?",
        "wait until tomorrow to send it",
    ] {
        assert!(!read(text, true).0, "{text}");
    }
}

#[test]
fn a_free_turn_that_ends_here_still_counts_against_the_free_lane() {
    place("origin-chat", 1, &on(Lane::FreeCloud, None));
    leave_free("origin-chat", Reason::EscalateFreeWeak);
    place(
        "origin-chat",
        1,
        &on(Lane::Local, Some(Reason::EscalateFreeWeak)),
    );
    let (from, _) = settle("origin-chat", 1, Lane::Local, true, (9, 3), None);
    assert_eq!(from, Some(Lane::FreeCloud));
}

#[test]
fn a_running_turn_is_remembered_past_many_other_chats() {
    place("busy-chat", 7, &on(Lane::FreeCloud, None));
    leave_free("busy-chat", Reason::EscalateFreeError);
    for n in 0..200 {
        place(&format!("helper-a{n}"), 1, &on(Lane::Local, None));
    }
    let left = placed("busy-chat", 7).unwrap();
    place("busy-chat", 7, &left);
    for n in 0..200 {
        place(&format!("helper-b{n}"), 1, &on(Lane::Local, None));
    }
    assert_eq!(left_free("busy-chat", 7), Some(Reason::EscalateFreeError));
    assert_eq!(placed("helper-a0", 1), None);
}

// ---- Savings and the setting ----------------------------------------------------

fn on(lane: Lane, reason: Option<Reason>) -> Placed {
    Placed {
        lane,
        routed: true,
        reason,
        kind: TaskClass::Chat,
        band: Some(QuotaBand::Plenty),
        private: false,
        able: Vec::new(),
        escape: true,
        instead_of: Some("grok-4.7".into()),
    }
}

#[test]
fn a_turn_counts_what_it_saved_and_never_less_than_nothing() {
    // USD cents per 100M tokens: 2 and 10 dollars a million.
    let prices = Prices {
        prompt: Some(20_000),
        completion: Some(100_000),
        ..Prices::default()
    };
    let key = "saved";
    place(key, 1, &on(Lane::FreeCloud, Some(Reason::FreeLocalCold)));
    let (from, saved) = settle(key, 1, Lane::FreeCloud, true, (2_000, 400), Some(&prices));
    assert_eq!(from, None);
    assert_eq!(saved.tokens, 2_400);
    assert!((saved.usd - 0.008).abs() < 1e-9, "{}", saved.usd);
    assert_eq!(tokens_saved(key), 2_400);

    leave_free(key, Reason::EscalateFreeWeak);
    assert_eq!(left_free(key, 1), Some(Reason::EscalateFreeWeak));
    let (from, saved) = settle(key, 1, Lane::Frontier, true, (3_000, 500), Some(&prices));
    assert_eq!(from, Some(Lane::FreeCloud));
    assert_eq!(saved, Saved::default());
    let (from, _) = settle(key, 1, Lane::Frontier, true, (1, 1), None);
    assert_eq!(from, None, "a switch is told once");

    // The next turn starts over: nothing saved, and free is open again.
    place(key, 2, &on(Lane::FreeCloud, None));
    assert_eq!(tokens_saved(key), 0);
    assert_eq!(left_free(key, 2), None);
}

#[test]
fn the_switch_is_on_until_someone_turns_it_off() {
    let dir = test_dir("cost-switch");
    assert!(enabled(&dir));
    assert!(!asked(&dir));
    note_asked(&dir).unwrap();
    assert!(asked(&dir));
    assert!(enabled(&dir), "dismissing the question changes nothing");
    set_enabled(&dir, false).unwrap();
    assert!(!enabled(&dir));
    let raw = std::fs::read_to_string(dir.join("app.json")).unwrap();
    let saved: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        saved,
        json!({"freeCloudSaves": false, "freeCloudAsked": true})
    );
}

#[test]
fn every_reason_says_what_the_chat_shows() {
    let all = [
        (
            Reason::LocalWarm,
            "cost:local_warm",
            "Ran locally — this computer could handle it.",
        ),
        (
            Reason::FreeLocalCold,
            "cost:free_local_cold",
            "Used a free cloud model — local model wasn't loaded.",
        ),
        (
            Reason::FreeLocalLimit,
            "cost:free_local_limit",
            "Used a free cloud model — task exceeded the local limit.",
        ),
        (
            Reason::FreeLocalBusy,
            "cost:free_local_busy",
            "Used a free cloud model — this computer was busy.",
        ),
        (
            Reason::FrontierHard,
            "cost:frontier_hard",
            "Used frontier — this task needs a stronger model.",
        ),
        (
            Reason::FrontierFreeQuota,
            "cost:frontier_free_quota",
            "Used frontier — free requests are used up or saved for larger tasks.",
        ),
        (
            Reason::EscalateFreeRateLimit,
            "cost:escalate_free_rate_limit",
            "Switched — the free model hit a rate limit.",
        ),
        (
            Reason::EscalateFreeWeak,
            "cost:escalate_free_weak",
            "Switched — the free model's answer needed a stronger model.",
        ),
        (
            Reason::EscalateFreeError,
            "cost:escalate_free_error",
            "Switched — the free model failed.",
        ),
        (
            Reason::EscalateLocalToFree,
            "cost:escalate_local_to_free",
            "Switched to a free cloud model — local attempts didn't complete.",
        ),
        (
            Reason::PrivacyLocal,
            "cost:privacy_local",
            "Ran locally — private chat or sensitive content.",
        ),
        (
            Reason::StrongestLocal,
            "cost:strongest_local",
            "Ran locally — the strongest model available right now.",
        ),
        (
            Reason::StrongestFree,
            "cost:strongest_free",
            "Used a free cloud model — the strongest model available right now.",
        ),
        (
            Reason::FreeDisabled,
            "cost:free_disabled",
            "Free cloud models are turned off.",
        ),
    ];
    // `reasons.test.ts` holds the chat's own copy to the same words.
    for (reason, code, text) in all {
        assert_eq!(reason.code(), code);
        assert_eq!(reason.text(), text);
    }
}

#[test]
fn tracked_turn_hides_provisional_savings_until_finalized_and_zeroes_on_failure() {
    let prices = Prices {
        prompt: Some(20_000),
        completion: Some(100_000),
        ..Prices::default()
    };
    let key = "tracked-outcome";
    begin_turn(key, 10);
    place(key, 10, &on(Lane::Local, Some(Reason::LocalWarm)));
    let (_, prov) = settle(key, 10, Lane::Local, true, (1_000, 200), Some(&prices));
    assert_eq!(prov.tokens, 1_200);
    assert!(prov.usd > 0.0);
    assert_eq!(
        tokens_saved(key),
        0,
        "pending turn hides provisional savings"
    );

    // Helper/side call with a different turn id must not clobber the active pending root turn.
    place(key, 99, &on(Lane::FreeCloud, Some(Reason::FreeLocalCold)));
    assert_eq!(
        placed(key, 10).map(|p| p.lane),
        Some(Lane::Local),
        "pending root turn stays intact"
    );
    assert_eq!(placed(key, 99), None);

    // Concurrent chat stays isolated.
    begin_turn("tracked-other", 11);
    place(
        "tracked-other",
        11,
        &on(Lane::Local, Some(Reason::LocalWarm)),
    );
    settle(
        "tracked-other",
        11,
        Lane::Local,
        true,
        (500, 100),
        Some(&prices),
    );
    assert_eq!(finalize_turn("tracked-other", 11, false), Saved::default());
    assert_eq!(tokens_saved("tracked-other"), 0);
    assert_eq!(tokens_saved(key), 0, "other chat failure does not leak");

    // Finalizing the first chat as succeeded publishes its provisional savings.
    let kept = finalize_turn(key, 10, true);
    assert_eq!(kept.tokens, 1_200);
    assert!(kept.usd > 0.0);
    assert_eq!(tokens_saved(key), 1_200);

    // A later failed turn in the same chat resets and publishes zero.
    begin_turn(key, 12);
    assert_eq!(tokens_saved(key), 0);
    place(key, 12, &on(Lane::Local, Some(Reason::LocalWarm)));
    settle(key, 12, Lane::Local, true, (800, 200), Some(&prices));
    assert_eq!(finalize_turn(key, 12, false), Saved::default());
    assert_eq!(tokens_saved(key), 0);

    // And a subsequent successful turn starts cleanly with no leaked failure.
    begin_turn(key, 13);
    place(key, 13, &on(Lane::Local, Some(Reason::LocalWarm)));
    settle(key, 13, Lane::Local, true, (400, 100), Some(&prices));
    assert_eq!(finalize_turn(key, 13, true).tokens, 500);
    assert_eq!(tokens_saved(key), 500);
}
