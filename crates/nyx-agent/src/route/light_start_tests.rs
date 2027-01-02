use super::*;

/// The turn log is process-wide: tests that read it take turns and start empty.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    let g = TURN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    reset_turns();
    g
}

fn turn<'a>(class: &'a str, text: &'a str) -> Turn<'a> {
    Turn {
        class,
        text,
        ctx_tokens: 0,
        coding: false,
        picture: false,
        prior_user: &[],
    }
}

fn room(cpu: Option<u8>, free_ram_mb: u64, on_battery: bool) -> Room {
    Room {
        free_vram_mb: None,
        free_ram_mb,
        cpu_busy_pct: cpu,
        on_battery,
        unified: false,
    }
}

fn load(room: Room) -> Load {
    Load {
        room: Some(room),
        ..Load::default()
    }
}

#[test]
fn rules_sort_turns_into_the_six_classes_without_a_model() {
    let cases: &[(&str, &str, TaskClass, bool)] = &[
        ("chat:default", "hey", TaskClass::Casual, false),
        ("chat:default", "Thanks!", TaskClass::Casual, false),
        (
            "chat:default",
            "good morning, how are you",
            TaskClass::Casual,
            false,
        ),
        (
            "chat:default",
            "my cat is sick today",
            TaskClass::Casual,
            false,
        ),
        (
            "chat:default",
            "what is the capital of France?",
            TaskClass::QuickQa,
            false,
        ),
        (
            "chat:quick",
            "convert 5 miles to km",
            TaskClass::QuickQa,
            false,
        ),
        (
            "chat:default",
            "Please summarize this article about the new tax rules for me",
            TaskClass::Summarize,
            false,
        ),
        (
            "chat:default",
            "rewrite this email so it sounds politer",
            TaskClass::Summarize,
            false,
        ),
        (
            "code:multi-file",
            "add a retry to the uploader",
            TaskClass::Coding,
            false,
        ),
        (
            "chat:default",
            "why is this failing?\n```rust\nfn main() { let x: i32 = \"a\"; }\n```",
            TaskClass::Coding,
            false,
        ),
        (
            "desktop:click",
            "open the settings window",
            TaskClass::Agentic,
            false,
        ),
        ("plan", "plan the launch", TaskClass::HardReasoning, false),
        (
            "chat:default",
            "prove that the sum of two even numbers is even",
            TaskClass::HardReasoning,
            false,
        ),
    ];
    for (class, text, want, ambiguous) in cases {
        assert_eq!(
            classify(&turn(class, text)),
            Classified {
                class: *want,
                ambiguous: *ambiguous
            },
            "{class} / {text}"
        );
    }
}

#[test]
fn a_session_a_picture_and_a_long_context_change_the_class() {
    let coding = Turn {
        coding: true,
        ..turn("chat:default", "hello there")
    };
    assert_eq!(classify(&coding).class, TaskClass::Coding);
    let long = Turn {
        ctx_tokens: 9_000,
        ..turn("chat:default", "ok")
    };
    assert_eq!(classify(&long).class, TaskClass::HardReasoning);
    let picture = Turn {
        picture: true,
        ..turn("chat:default", "what is this")
    };
    assert_eq!(
        classify(&picture),
        Classified {
            class: TaskClass::General,
            ambiguous: true
        }
    );
}

#[test]
fn a_long_message_without_cues_stays_casual_or_quick_qa() {
    // Length alone must not promote conversational turns to General (that
    // cliff used to swap the resident light model mid-chat).
    let text = "I have been going back and forth about whether to move to a new city next year, \
                because the job there is better but my friends are here";
    assert_eq!(
        classify(&turn("chat:default", text)),
        Classified {
            class: TaskClass::Casual,
            ambiguous: true
        }
    );
    let mid = "can you help me pick between the red one and the blue one for my room please";
    assert_eq!(
        classify(&turn("chat:default", mid)),
        Classified {
            class: TaskClass::Casual,
            ambiguous: false
        }
    );
    let long_statement = "a".repeat(300);
    assert_eq!(
        classify(&turn("chat:default", &long_statement)).class,
        TaskClass::Casual,
        "a 300-char statement with no cue stays Casual"
    );
    let long_question = format!("{}?", "what about this idea ".repeat(10));
    assert!(long_question.chars().count() >= 200);
    assert_eq!(
        classify(&turn("chat:default", &long_question)).class,
        TaskClass::QuickQa,
        "a 200-char question with no cue stays QuickQa"
    );
}

#[test]
fn pressure_reads_cpu_memory_battery_and_the_governor() {
    let cases: &[(Load, Pressure, &str)] = &[
        (
            load(room(Some(10), 16_000, false)),
            Pressure::Idle,
            "free and plugged in",
        ),
        (
            load(room(Some(35), 16_000, false)),
            Pressure::Idle,
            "35% is still free",
        ),
        (
            load(room(Some(36), 16_000, false)),
            Pressure::Normal,
            "just over free",
        ),
        (
            load(room(Some(59), 16_000, false)),
            Pressure::Normal,
            "just under busy",
        ),
        (
            load(room(Some(60), 16_000, false)),
            Pressure::Busy,
            "a build running",
        ),
        (
            load(room(Some(89), 16_000, false)),
            Pressure::Busy,
            "just under starved",
        ),
        (
            load(room(Some(90), 16_000, false)),
            Pressure::Starved,
            "pinned CPU",
        ),
        (
            load(room(Some(10), 16_000, true)),
            Pressure::Busy,
            "on battery",
        ),
        (
            load(room(Some(10), 7_000, false)),
            Pressure::Busy,
            "7000 MB free, 5600 usable",
        ),
        (
            load(room(Some(10), 3_500, false)),
            Pressure::Starved,
            "3500 MB free, 2800 usable",
        ),
        (
            load(room(None, 16_000, false)),
            Pressure::Normal,
            "no CPU reading",
        ),
        (
            Load {
                room: Some(room(Some(10), 16_000, false)),
                gaming: true,
                ..Load::default()
            },
            Pressure::Starved,
            "a game",
        ),
        (
            Load {
                room: Some(room(Some(10), 16_000, false)),
                saving: true,
                ..Load::default()
            },
            Pressure::Busy,
            "the governor throttles",
        ),
        (Load::default(), Pressure::Normal, "no reading at all"),
    ];
    for (l, want, why) in cases {
        assert_eq!(pressure(l), *want, "{why}");
    }
}

#[test]
fn the_models_own_cpu_does_not_make_the_machine_busy() {
    let l = Load {
        room: Some(room(Some(95), 16_000, false)),
        own_cpu: true,
        ..Load::default()
    };
    assert_eq!(pressure(&l), Pressure::Normal);
    let starved_ram = Load {
        room: Some(room(Some(95), 2_000, false)),
        own_cpu: true,
        ..Load::default()
    };
    assert_eq!(
        pressure(&starved_ram),
        Pressure::Starved,
        "memory still counts"
    );
}

#[test]
fn the_class_by_pressure_matrix_holds_literal_tiers() {
    use Pressure::{Busy, Idle, Normal, Starved};
    use Tier::{Heavy, Light, Standard};
    let matrix: &[(TaskClass, [Tier; 4])] = &[
        (TaskClass::Casual, [Light, Light, Light, Light]),
        (TaskClass::QuickQa, [Light, Light, Light, Light]),
        (TaskClass::Summarize, [Standard, Standard, Light, Light]),
        (TaskClass::General, [Light, Light, Light, Light]),
        (TaskClass::Coding, [Heavy, Standard, Standard, Light]),
        (TaskClass::Agentic, [Heavy, Standard, Standard, Light]),
        (TaskClass::HardReasoning, [Heavy, Standard, Standard, Light]),
    ];
    for (class, tiers) in matrix {
        for (p, want) in [Idle, Normal, Busy, Starved].into_iter().zip(tiers) {
            assert_eq!(
                tier_for(*class, p),
                *want,
                "{} at {}",
                class.label(),
                p.label()
            );
        }
    }
}

#[test]
fn a_retry_steps_the_tier_up_once_and_a_starved_machine_stops_at_standard() {
    let casual = Classified {
        class: TaskClass::Casual,
        ambiguous: false,
    };
    let s = start_for(casual, Pressure::Normal, true, false, 120, 7);
    assert_eq!((s.tier, s.escalated), (Tier::Standard, true));
    let s = start_for(casual, Pressure::Normal, false, false, 120, 7);
    assert_eq!((s.tier, s.escalated), (Tier::Light, false));
    let coding = Classified {
        class: TaskClass::Coding,
        ambiguous: false,
    };
    let s = start_for(coding, Pressure::Normal, true, false, 120, 7);
    assert_eq!((s.tier, s.escalated), (Tier::Heavy, true));
    let s = start_for(casual, Pressure::Starved, true, false, 0, 7);
    assert_eq!((s.tier, s.escalated), (Tier::Standard, true));
    let s = start_for(coding, Pressure::Starved, true, false, 0, 7);
    assert_eq!(
        (s.tier, s.escalated),
        (Tier::Standard, true),
        "starved and retried: one step, not past Standard"
    );
}

#[test]
fn message_kinds_follow_the_words() {
    let cases: &[(&str, MessageKind)] = &[
        ("thanks!", MessageKind::Closing),
        ("ok thank you", MessageKind::Closing),
        ("that's all for today", MessageKind::Closing),
        (
            "thanks, can you also fix the second one?",
            MessageKind::Question,
        ),
        ("who cares", MessageKind::Rhetorical),
        (
            "why not just use a spreadsheet, right?",
            MessageKind::Rhetorical,
        ),
        ("what is the capital of France", MessageKind::Question),
        ("does it run on Windows", MessageKind::Question),
        ("I moved to a new flat last week", MessageKind::Statement),
        ("", MessageKind::Statement),
    ];
    for (text, want) in cases {
        assert_eq!(message_kind(text), *want, "{text}");
    }
}

#[test]
fn the_grace_window_follows_the_message_activity_and_pressure() {
    use MessageKind::{Closing, Question, Rhetorical, Statement};
    use Pressure::{Busy, Idle, Normal, Starved};
    let cases: &[(MessageKind, usize, Pressure, u64)] = &[
        (Statement, 0, Normal, 120),
        (Question, 0, Normal, 240),
        (Rhetorical, 0, Normal, 60),
        (Closing, 0, Normal, 20),
        (Question, 3, Normal, 360),
        (Statement, 2, Idle, 120),
        (Statement, 3, Idle, 180),
        (Question, 0, Busy, 120),
        (Question, 3, Busy, 180),
        (Closing, 0, Busy, 10),
        (Question, 5, Starved, 0),
        (Statement, 0, Starved, 0),
    ];
    for (kind, turns, p, want) in cases {
        assert_eq!(
            grace_secs(*kind, *turns, *p),
            *want,
            "{kind:?}, {turns} recent turns, {p:?}"
        );
    }
}

#[test]
fn retry_cues_and_repeats_are_seen() {
    assert!(retry_cue("No, that's wrong, try again"));
    assert!(retry_cue("you misunderstood the question"));
    assert!(!retry_cue("thanks, that worked"));
}

#[test]
fn a_repeated_message_is_a_retry_and_activity_counts_recent_turns() {
    let _s = serial();
    let t0 = 10_000_000_000u64;
    let first = begin_turn(t0, "unique opener for the retry test 4471");
    assert!(!first.retry);
    let again = begin_turn(t0 + 1_000, "unique opener for the retry test 4471");
    assert!(again.retry, "the same message twice in a row is a retry");
    assert_eq!(again.turn, first.turn + 1);
    assert_eq!(
        again.last_kind,
        MessageKind::Statement,
        "the opener was a statement"
    );
    let later = begin_turn(t0 + ACTIVE_WINDOW_MS + 60_000, "what is a cat?");
    assert_eq!(
        later.recent_turns, 0,
        "older turns no longer count as activity"
    );
    assert!(!later.retry);
    let next = begin_turn(t0 + ACTIVE_WINDOW_MS + 61_000, "and a dog?");
    assert_eq!(next.last_kind, MessageKind::Question);
    assert_eq!(next.recent_turns, 1);
}

fn sample_start(turn: u64) -> Start {
    start_for(
        Classified {
            class: TaskClass::Casual,
            ambiguous: false,
        },
        Pressure::Busy,
        false,
        false,
        60,
        turn,
    )
}

#[test]
fn a_decision_line_names_the_class_and_the_machine_but_not_the_words() {
    let d = Decision {
        at_ms: 1_700_000_000_000,
        start: sample_start(3),
        model: "gemma-4-e2b-it-abliterated-q4_k",
        reason: "a light model for a quick turn",
        free_mb: Some(9_000),
        cpu_pct: Some(71),
        on_battery: false,
        swap: None,
    };
    assert_eq!(
        d.line(),
        r#"{"ambiguous":false,"at":1700000000000,"battery":false,"class":"casual","cpu_pct":71,"escalated":false,"free_mb":9000,"model":"gemma-4-e2b-it-abliterated-q4_k","pressure":"busy","reason":"a light model for a quick turn","tier":"light","triaged":false,"weak":false}"#
    );
}

#[test]
fn the_log_keeps_a_week_and_writes_a_turns_model_once() {
    let _s = serial();
    let dir = std::env::temp_dir().join(format!("grokhub-routing-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let day = 24 * 60 * 60 * 1_000u64;
    let now = 100 * day;
    let mk = |at_ms: u64, turn: u64, model: &'static str| Decision {
        at_ms,
        start: sample_start(turn),
        model,
        reason: "the Settings pick",
        free_mb: None,
        cpu_pct: None,
        on_battery: false,
        swap: None,
    };
    log_decision(&dir, &mk(now - 8 * day, 90_001, "old"));
    log_decision(&dir, &mk(now, 90_002, "small"));
    log_decision(&dir, &mk(now, 90_002, "small"));
    log_decision(&dir, &mk(now + 1, 90_002, "big"));
    log_decision(&dir, &mk(now + 2, 90_003, "big"));
    let text = std::fs::read_to_string(dir.join(LOG_FILE)).unwrap();
    let models: Vec<String> = text
        .lines()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            v["model"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(
        models,
        ["small", "big", "big"],
        "the week-old line was dropped; the repeat of one model on one turn wasn't written"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_start_guard_scopes_to_the_thread_and_restores() {
    assert_eq!(current(), None);
    {
        let _g = StartGuard::set(Some(sample_start(1)));
        assert_eq!(current().map(|s| s.tier), Some(Tier::Light));
    }
    assert_eq!(current(), None);
}

fn reply(text: &str) -> Reply<'_> {
    Reply {
        text,
        has_calls: false,
        out_of_budget: false,
    }
}

const LONG_ASK: &str = "Explain, step by step and with a worked example, how a B-tree keeps \
    its keys sorted when a node splits, and what happens to the parent.";

#[test]
fn a_weak_answer_is_empty_cut_off_refused_tiny_or_a_loop() {
    let weak: &[(&str, &str)] = &[
        ("hello there", ""),
        ("hello there", "   \n"),
        (LONG_ASK, "Yes."),
        (
            "tell me a story",
            "Once upon. Once upon. Once upon. Once upon. Once upon.",
        ),
    ];
    for (ask, text) in weak {
        assert!(weak_answer(ask, &reply(text)), "{text:?}");
    }
    let mut cut = reply("");
    cut.out_of_budget = true;
    assert!(
        weak_answer("anything", &cut),
        "the budget ran out with no answer"
    );
    assert!(
        weak_answer(
            "anything",
            &reply("I'm sorry, but I can't help with that request.")
        ),
        "a refusal"
    );
}

#[test]
fn a_hedge_reply_is_not_a_weak_answer() {
    // AC-7: polite hedges must not step the next casual turn up.
    assert!(!weak_answer(
        "what is a cat?",
        &reply("I'm not sure about that, want me to check?")
    ));
    assert!(!weak_answer("what is a cat?", &reply("I don't know.")));
    assert!(!weak_answer(
        "what is a cat?",
        &reply("I'm not sure what you mean by that.")
    ));
}

#[test]
fn a_good_short_or_tool_calling_reply_is_not_weak() {
    let fine: &[(&str, &str)] = &[
        ("hey", "Hi!"),
        ("what is the capital of France?", "Paris."),
        ("thanks", "You're welcome."),
        ("what is 2+2", "4"),
        (
            "tell me about cats",
            "Cats are small carnivorous mammals. They sleep a lot. They purr. They hunt at dusk.",
        ),
    ];
    for (ask, text) in fine {
        assert!(!weak_answer(ask, &reply(text)), "{text:?}");
    }
    let step = Reply {
        text: "",
        has_calls: true,
        out_of_budget: false,
    };
    assert!(
        !weak_answer(LONG_ASK, &step),
        "a tool step is not an answer"
    );
    let long_unsure = format!("I don't know {}", "x".repeat(200));
    assert!(
        !weak_answer("q", &reply(&long_unsure)),
        "a long reply that starts with a hedge still answers"
    );
}

fn weak_miss(text: &str) -> Reply<'_> {
    Reply {
        text,
        has_calls: false,
        out_of_budget: false,
    }
}

fn tool_step() -> Reply<'static> {
    Reply {
        text: "",
        has_calls: true,
        out_of_budget: false,
    }
}

#[test]
fn a_weak_answer_lifts_the_next_turn_once_and_only_for_a_while() {
    let _s = serial();
    let t0 = 20_000_000_000u64;
    begin_turn(t0, "weak flow opener 9913");
    note_reply(t0 + 1_000, "weak flow opener 9913", &weak_miss(""));
    let next = begin_turn(t0 + 2_000, "weak flow second 9913");
    assert!(next.weak, "the turn after a weak answer");
    assert!(!next.retry);
    note_reply(t0 + 3_000, "weak flow second 9913", &weak_miss("Paris."));
    let after = begin_turn(t0 + 4_000, "weak flow third 9913");
    assert!(!after.weak, "a good answer clears it");
    note_reply(t0 + 5_000, "weak flow third 9913", &weak_miss(""));
    let late = begin_turn(t0 + 5_000 + WEAK_WINDOW_MS + 1, "weak flow fourth 9913");
    assert!(!late.weak, "ten minutes later it no longer counts");
}

#[test]
fn a_light_task_miss_steps_up_at_once_instead_of_waiting_for_stall() {
    let light_coding = Start {
        class: TaskClass::Coding,
        tier: Tier::Light,
        pressure: Pressure::Starved,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 0,
        turn: 7,
        structural_coding: true,
    };
    let refused = early_step_up(
        light_coding,
        &weak_miss("I'm sorry, but I can't help with that request."),
    )
    .expect("a refusal on a light coding turn steps up");
    assert_eq!(refused.tier, Tier::Standard);
    assert!(refused.escalated);
    assert!(refused.weak);
    assert_eq!(refused.class, TaskClass::Coding);
    assert_eq!(refused.pressure, Pressure::Starved);
    assert_eq!(refused.turn, 7);

    let no_tools = early_step_up(light_coding, &weak_miss("I'll edit the file now."))
        .expect("no tool call on a light coding turn steps up");
    assert_eq!(
        (no_tools.tier, no_tools.escalated, no_tools.weak),
        (Tier::Standard, true, true)
    );

    assert_eq!(
        early_step_up(light_coding, &tool_step()),
        None,
        "a tool call means the light model is working"
    );

    let casual = Start {
        class: TaskClass::Casual,
        ..light_coding
    };
    assert_eq!(
        early_step_up(casual, &weak_miss("")),
        None,
        "casual talk stays light even with no tools"
    );

    let already = Start {
        tier: Tier::Standard,
        ..light_coding
    };
    assert_eq!(
        early_step_up(already, &weak_miss("")),
        None,
        "only a Light start early-steps"
    );

    let _s = serial();
    let t0 = 40_000_000_000u64;
    begin_turn(t0, "fix the compile error in main.rs");
    remember(light_coding);
    note_reply(
        t0 + 10,
        "fix the compile error in main.rs",
        &weak_miss("I can't do that."),
    );
    let stepped = continuing().expect("the turn's start is kept");
    assert_eq!(stepped.tier, Tier::Standard);
    assert!(stepped.escalated);
    assert!(stepped.weak);
    assert_eq!(stepped.class, TaskClass::Coding);
}

#[test]
fn a_helpers_message_does_not_count_as_a_turn() {
    let _s = serial();
    let t0 = 30_000_000_000u64;
    let first = begin_turn(t0, "peek flow opener 5521");
    let peek = peek_turn(t0 + 500, "background helper text 5521");
    assert_eq!(peek.turn, first.turn, "no new turn number");
    let next = begin_turn(t0 + 1_000, "peek flow next 5521");
    assert_eq!(next.turn, first.turn + 1);
    assert_eq!(next.last_kind, MessageKind::Statement);
}

#[test]
fn a_weak_answer_steps_a_light_start_up_and_says_why() {
    let casual = Classified {
        class: TaskClass::Casual,
        ambiguous: false,
    };
    let s = start_for(casual, Pressure::Normal, false, true, 120, 9);
    assert_eq!((s.tier, s.escalated, s.weak), (Tier::Standard, true, true));
    let both = start_for(casual, Pressure::Normal, true, true, 120, 9);
    assert_eq!(
        (both.tier, both.weak),
        (Tier::Standard, false),
        "a retry and a weak answer are one step, named a retry"
    );
    let heavy = Classified {
        class: TaskClass::Coding,
        ambiguous: false,
    };
    let s = start_for(heavy, Pressure::Idle, false, true, 120, 9);
    assert_eq!(
        (s.tier, s.escalated, s.weak),
        (Tier::Heavy, false, false),
        "already at the top"
    );
    let starved = start_for(casual, Pressure::Starved, false, true, 0, 9);
    assert_eq!(
        starved.tier,
        Tier::Standard,
        "a starved machine stops at standard"
    );
}

#[test]
fn the_swap_back_wait_is_the_grace_window_shortened_by_live_pressure() {
    let start = |pressure, grace_secs| Start {
        pressure,
        grace_secs,
        ..start_for(
            Classified {
                class: TaskClass::Coding,
                ambiguous: false,
            },
            pressure,
            false,
            false,
            grace_secs,
            1,
        )
    };
    let calm = start(Pressure::Normal, 240);
    assert_eq!(swap_back_after(&calm, Pressure::Idle), 240);
    assert_eq!(swap_back_after(&calm, Pressure::Normal), 240);
    assert_eq!(swap_back_after(&calm, Pressure::Busy), 120);
    assert_eq!(swap_back_after(&calm, Pressure::Starved), 0);
    let busy = start(Pressure::Busy, 120);
    assert_eq!(
        swap_back_after(&busy, Pressure::Busy),
        120,
        "already halved at the start"
    );
    assert_eq!(swap_back_after(&busy, Pressure::Idle), 120);
}

#[test]
fn quiet_hours_unload_only_after_the_active_chat_window() {
    // AC-9: 120 s and 300 s idle during Quiet Hours stay loaded while the
    // conversation is inside the active-chat window (IDLE_UNLOAD_SECS).
    use super::super::local_perf::IDLE_UNLOAD_SECS;
    assert!(
        !quiet_unload_due(true, false, 0, 120),
        "120 s is inside the active-chat window"
    );
    assert!(
        !quiet_unload_due(true, false, 0, 300),
        "300 s is inside the active-chat window"
    );
    assert!(
        !quiet_unload_due(true, false, 0, IDLE_UNLOAD_SECS - 1),
        "just inside the window"
    );
    assert!(
        quiet_unload_due(true, false, 0, IDLE_UNLOAD_SECS),
        "past the active-chat window"
    );
    assert!(quiet_unload_due(true, false, 0, 3_600));
    assert!(!quiet_unload_due(false, false, 0, 3_600), "quiet hours off");
    assert!(!quiet_unload_due(true, true, 0, 3_600), "kept loaded");
    assert!(
        !quiet_unload_due(true, false, 1, 3_600),
        "a request is running"
    );
}

#[test]
fn only_an_ambiguous_text_turn_with_room_is_worth_a_triage() {
    let ambiguous = Classified {
        class: TaskClass::General,
        ambiguous: true,
    };
    let sure = Classified {
        class: TaskClass::General,
        ambiguous: false,
    };
    assert!(triage_wanted(ambiguous, Pressure::Idle, true, false));
    assert!(triage_wanted(ambiguous, Pressure::Normal, true, false));
    assert!(!triage_wanted(ambiguous, Pressure::Busy, true, false));
    assert!(!triage_wanted(ambiguous, Pressure::Starved, true, false));
    assert!(
        !triage_wanted(ambiguous, Pressure::Idle, false, false),
        "a tool step"
    );
    assert!(
        !triage_wanted(ambiguous, Pressure::Idle, true, true),
        "a picture"
    );
    assert!(
        !triage_wanted(sure, Pressure::Idle, true, false),
        "the rules were sure"
    );
}

#[test]
fn triage_changes_the_class_only_with_an_answer() {
    let c = Classified {
        class: TaskClass::General,
        ambiguous: true,
    };
    assert_eq!(
        after_triage(c, None),
        c,
        "no answer is the classifier's result"
    );
    assert_eq!(
        after_triage(c, Some(TaskClass::Coding)),
        Classified {
            class: TaskClass::Coding,
            ambiguous: true
        }
    );
    let sure = Classified {
        class: TaskClass::Casual,
        ambiguous: false,
    };
    assert_eq!(
        after_triage(sure, Some(TaskClass::Coding)),
        sure,
        "a sure turn is never re-placed"
    );
}

#[test]
fn action_classify_runs_before_casual_small_talk_rules() {
    let card = "Please pick up the Ready card on the board and implement the fix.";
    assert_eq!(
        classify(&turn("chat:default", card)).class,
        TaskClass::Agentic
    );
    let prior = ["Run cargo test on nyx-agent and fix failures."];
    let go = Turn {
        class: "chat:default",
        text: "go ahead",
        prior_user: &prior,
        ctx_tokens: 0,
        coding: false,
        picture: false,
    };
    assert_eq!(classify(&go).class, TaskClass::Coding);
    assert_eq!(
        classify(&turn("chat:default", "ok")).class,
        TaskClass::Casual,
        "casual ok without pending action stays casual"
    );
}

#[test]
fn structural_coding_evidence_needs_fence_path_or_stack() {
    assert!(structural_coding_evidence(
        "see ```rs\nfn x(){}\n```",
        false
    ));
    assert!(structural_coding_evidence(
        "look at src/main.rs please",
        false
    ));
    assert!(structural_coding_evidence(
        "here is the stack trace from yesterday",
        false
    ));
    assert!(structural_coding_evidence("hello", true), "coding session");
    assert!(
        !structural_coding_evidence(
            "looking back on it why is the setup feeling so off to me today",
            false
        ),
        "everyday Debug phrasing is not structural"
    );
}

#[test]
fn demon_skull_3d_prompt_routes_to_capable_local_model_and_casual_stays_light() {
    use super::super::{ask, local_ladder, local_swap};

    let prompt =
        "generate me a detailed 3d printable model of a demon skull using black and red pla";
    let classified = classify(&turn("chat:default", prompt));
    assert_eq!(
        classified,
        Classified {
            class: TaskClass::Agentic,
            ambiguous: false,
        }
    );

    // Tier is never Light outside Starved pressure.
    assert_eq!(tier_for(classified.class, Pressure::Idle), Tier::Heavy);
    assert_eq!(
        tier_for(classified.class, Pressure::Normal),
        Tier::Standard
    );
    assert_eq!(tier_for(classified.class, Pressure::Busy), Tier::Standard);
    assert_ne!(tier_for(classified.class, Pressure::Normal), Tier::Light);

    // local_ladder also elevates to Standard (never Light).
    assert_eq!(
        local_ladder::tier_for_turn(
            prompt,
            "chat:default",
            256,
            0.2,
            super::super::ladder::Steer::None,
            None,
            None,
            false,
            &[],
            None,
        ),
        local_ladder::LocalTier::Standard
    );

    // ask::read does not force cloud-only routing for this prompt.
    let read_3d = ask::read(prompt, &ask::AskContext::default());
    assert!(!read_3d.kind.online_only(), "{read_3d:?}");

    // local_swap leaves a warm StartLight model and picks the capable Standard local model.
    let mut models: Vec<&'static nyx_core::local_setup::LocalModel> =
        nyx_core::local_setup::local_models()
            .iter()
            .filter(|m| local_ladder::can_chat(m.id))
            .collect();
    models.sort_by_key(|m| m.run_mb);
    let light_model = models[0];
    let capable_model = models
        .iter()
        .copied()
        .find(|m| m.run_mb > light_model.run_mb)
        .expect("catalog should have a larger chat model");
    let light_path = std::path::PathBuf::from("/models").join(light_model.file);
    let capable_path = std::path::PathBuf::from("/models").join(capable_model.file);
    let disk = vec![
        (capable_model, capable_path.clone()),
        (light_model, light_path.clone()),
    ];
    let marks = super::super::local_task::Marks::new();
    let plan_for = |c: Classified| {
        local_swap::plan(local_swap::Now {
            home: &capable_path,
            loaded: Some((&light_path, Some(local_swap::StandIn::StartLight))),
            on_disk: &disk,
            loaded_paired: false,
            refused: &[],
            low_battery: false,
            kept_loaded: false,
            forced: false,
            in_flight: 0,
            background_in_flight: 0,
            secs_since_swap: u64::MAX,
            need: local_scale::Need::Normal,
            scale: local_scale::Scale::default(),
            task: None,
            dynamic: true,
            marks: &marks,
            chat: None,
            explicit_pick: false,
            start: Some(start_for(c, Pressure::Normal, false, false, 120, 1)),
            secs_since_use: u64::MAX,
            load_ms_per_gb: None,
            tier_model: None,
            engine_build: None,
            residency_lock: false,
        })
    };
    let p = plan_for(classified);
    match p {
        local_swap::Plan::Load { model, stand_in } => {
            assert_eq!(model, capable_path, "must load the capable local model");
            assert_ne!(stand_in, Some(local_swap::StandIn::StartLight));
        }
        other => panic!("expected swap to capable local model, got {other:?}"),
    }

    // Casual chat remains Casual, Light everywhere, and light_chat (never forced to cloud).
    let casual_prompt = "hey, how's it going";
    let casual = classify(&turn("chat:default", casual_prompt));
    assert_eq!(casual.class, TaskClass::Casual);
    for pressure in [
        Pressure::Idle,
        Pressure::Normal,
        Pressure::Busy,
        Pressure::Starved,
    ] {
        assert_eq!(tier_for(casual.class, pressure), Tier::Light);
    }
    let read_casual = ask::read(casual_prompt, &ask::AskContext::default());
    assert!(read_casual.light_chat(), "{read_casual:?}");
    assert!(!read_casual.kind.online_only(), "{read_casual:?}");

    for hobby in [
        "I used to design 3d models.",
        "I love to make 3d models in my spare time.",
    ] {
        let c = classify(&turn("chat:default", hobby));
        assert_eq!(c.class, TaskClass::Casual, "{hobby:?}");
        assert_eq!(
            tier_for(c.class, Pressure::Normal),
            Tier::Light,
            "{hobby:?}"
        );
        let read = ask::read(hobby, &ask::AskContext::default());
        assert!(read.light_chat(), "{hobby:?}: {read:?}");
        assert_eq!(plan_for(c), local_swap::Plan::Keep, "{hobby:?}");
    }
}
