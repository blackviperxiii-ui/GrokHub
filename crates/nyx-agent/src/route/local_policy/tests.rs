use std::path::PathBuf;
use std::time::Instant;

use nyx_core::local_facts::routing::{self, Skill};
use nyx_core::local_facts::ToolStanding;
use nyx_core::local_profile::Backend;
use nyx_core::local_skills::record::{for_catalog, generic_profile, Measured, Memory, Origin};

use super::settle::{BUDGET_FLOOR_MS, IDLE_MS};
use super::*;
use crate::route::local_autoconfig::{self, Ceiling};
use crate::route::task_profile::{Needs, Relation, Risk};

/// A model with one skill in every domain.
fn model(id: &str, skill: u8, tok_s: f64) -> Candidate {
    Candidate::new(
        CapabilityRecord {
            id: id.into(),
            name: id.into(),
            origin: Origin::Added,
            arch: None,
            skills: Domain::ALL
                .into_iter()
                .map(|d| (d, Skill::estimated(skill)))
                .collect(),
            tool_reliability: Skill::estimated(90),
            tool_standing: ToolStanding::Clear,
            engine_issues: Vec::new(),
            vision: false,
            max_context: 131_072,
            usable_context: 32_768,
            execution: generic_profile("generic"),
            measured: Measured {
                decode_tok_s: Some(tok_s),
                prefill_tok_s: Some(2_000.0),
                load_ms: Some(2_000),
            },
            expected_tok_s: None,
        },
        None,
    )
}

fn with(mut c: Candidate, d: Domain, skill: u8) -> Candidate {
    c.record.skills.insert(d, Skill::estimated(skill));
    c
}

fn sees(mut c: Candidate) -> Candidate {
    c.record.vision = true;
    c.vision_context = c.context;
    c
}

fn world(candidates: Vec<Candidate>) -> World {
    World {
        candidates,
        ..World::default()
    }
}

fn pair() -> World {
    world(vec![model("small", 65, 100.0), model("big", 90, 30.0)])
}

fn profile(domain: Domain, level: Level) -> TaskProfile {
    TaskProfile {
        domain,
        level,
        needs: Needs {
            min_context: 2_048,
            content: 20,
            ..Needs::default()
        },
        relation: Relation::New,
        risk: None,
        strongest: false,
        confidence: 90,
        triaged: false,
    }
}

fn turn(domain: Domain, level: Level) -> Turn {
    Turn::new(1, profile(domain, level), 1_000)
}

fn code(level: Level) -> Turn {
    turn(Domain::Code, level)
}

fn first(w: &World, t: &Turn) -> Decision {
    decide(&mut Conversation::default(), w, t)
}

fn got(d: &Decision) -> (&str, Option<Why>) {
    (d.model().unwrap_or("-"), d.why)
}

/// A conversation driven one turn at a time.
struct Chat {
    conv: Conversation,
    w: World,
    n: u64,
    now: u64,
}

impl Chat {
    fn new(w: World) -> Self {
        Chat {
            conv: Conversation::default(),
            w,
            n: 0,
            now: 1_000,
        }
    }

    fn say(&mut self, mut t: Turn) -> Decision {
        self.n += 1;
        self.now += 10_000;
        t.id = self.n;
        t.now_ms = self.now;
        let d = decide(&mut self.conv, &self.w, &t);
        self.ran(&d);
        d
    }

    fn ran(&mut self, d: &Decision) {
        if let Some(id) = d.model() {
            let ms = self.w.get(id).map_or(0, Candidate::load_cost);
            self.conv.record_load(&Load {
                id: self.n * 10 + d.tried.len() as u64,
                from: self.w.loaded.clone(),
                to: id.into(),
                kind: d.swap.unwrap_or(Swap::Required),
                ms,
                ok: true,
            });
            self.w.loaded = Some(id.into());
        }
    }

    fn fail(&mut self, f: Failure) -> Decision {
        let d = fail(&mut self.conv, &self.w, f).unwrap();
        self.ran(&d);
        d
    }

    fn next(&mut self, relation: Relation) -> Decision {
        let mut p = *self.conv.profile().unwrap();
        p.relation = relation;
        self.say(Turn::new(0, p, 0))
    }

    fn edit(&mut self, id: &str) -> &mut Candidate {
        self.w.candidates.iter_mut().find(|c| c.id() == id).unwrap()
    }
}

// ------------------------------------------------------------ choosing

#[test]
fn only_models_that_fit_and_meet_hard_needs_are_chosen() {
    let mut w = pair();
    assert_eq!(
        got(&first(&w, &code(Level::Standard))),
        ("small", Some(Why::Cheapest))
    );
    w.candidates[0].fits = false;
    assert_eq!(first(&w, &code(Level::Standard)).model(), Some("big"));

    let mut w = pair();
    w.candidates[1] = sees(w.candidates[1].clone());
    let mut t = code(Level::Standard);
    t.profile.needs.vision = true;
    assert_eq!(first(&w, &t).model(), Some("big"));

    let mut w = pair();
    w.candidates[0].record.tool_standing = ToolStanding::Held;
    let mut t = code(Level::Standard);
    assert_eq!(first(&w, &t).model(), Some("small"));
    t.profile.needs.tools = true;
    assert_eq!(first(&w, &t).model(), Some("big"));

    let mut w = pair();
    w.candidates[0].context = 8_192;
    let mut t = code(Level::Standard);
    t.content_tokens = Some(6_000);
    assert_eq!(first(&w, &t).model(), Some("small"));
    t.content_tokens = Some(7_000);
    assert_eq!(first(&w, &t).model(), Some("big"));
}

#[test]
fn each_level_and_tools_have_their_threshold() {
    let rows = [
        (Level::Light, 40),
        (Level::Standard, 60),
        (Level::Heavy, 75),
        (Level::Extreme, 85),
    ];
    for (level, need) in rows {
        let met = first(&world(vec![model("m", need, 50.0)]), &code(level));
        let want = if level >= Level::Heavy {
            Why::Strongest
        } else {
            Why::Cheapest
        };
        assert_eq!(met.why, Some(want), "{level:?}");
        let missed = first(&world(vec![model("m", need - 1, 50.0)]), &code(level));
        assert_eq!(missed.why, Some(Why::BestAvailable), "{level:?}");
    }
    let mut w = pair();
    let mut t = code(Level::Standard);
    t.profile.needs.tools = true;
    w.candidates[0].record.tool_reliability = Skill::estimated(75);
    assert_eq!(first(&w, &t).model(), Some("small"));
    w.candidates[0].record.tool_reliability = Skill::estimated(74);
    assert_eq!(first(&w, &t).model(), Some("big"));
}

#[test]
fn a_qualifying_resident_is_kept() {
    let mut w = pair();
    w.loaded = Some("big".into());
    assert_eq!(
        got(&first(&w, &code(Level::Standard))),
        ("big", Some(Why::Resident))
    );
    w.loaded = Some("small".into());
    assert_eq!(
        got(&first(&w, &code(Level::Heavy))),
        ("big", Some(Why::Strongest))
    );
}

#[test]
fn the_quickest_qualifying_model_wins_and_heavy_work_takes_the_strongest() {
    let mut w = world(vec![
        model("a", 80, 100.0),
        model("b", 95, 40.0),
        model("c", 82, 60.0),
    ]);
    assert_eq!(
        got(&first(&w, &code(Level::Standard))),
        ("a", Some(Why::Cheapest))
    );
    assert_eq!(
        got(&first(&w, &code(Level::Heavy))),
        ("b", Some(Why::Strongest))
    );
    assert_eq!(
        got(&first(&w, &code(Level::Extreme))),
        ("b", Some(Why::Strongest))
    );
    // A slow load outweighs faster decoding.
    w.candidates[0].record.measured.load_ms = Some(9_000);
    assert_eq!(first(&w, &code(Level::Standard)).model(), Some("c"));

    // 2,000 ms load + 1,000 ms prefill + 4,000 ms decode.
    let c = model("x", 70, 100.0);
    let mut t = code(Level::Standard);
    t.prompt_tokens = 2_000;
    t.cached_tokens = 1_000;
    let mut w = world(vec![c.clone()]);
    assert_eq!(expected_ms(&c, &t, &w), 7_000);
    w.loaded = Some("x".into());
    assert_eq!(expected_ms(&c, &t, &w), 4_500);
}

#[test]
fn when_none_qualifies_the_strongest_serves() {
    let w = world(vec![model("a", 45, 100.0), model("b", 55, 30.0)]);
    assert_eq!(
        got(&first(&w, &code(Level::Standard))),
        ("b", Some(Why::BestAvailable))
    );
    let w = world(vec![model("a", 60, 100.0), model("b", 75, 30.0)]);
    assert_eq!(
        got(&first(&w, &code(Level::Standard))),
        ("a", Some(Why::Cheapest))
    );
}

#[test]
fn the_faster_model_wins_a_tie_of_three_points() {
    let w = world(vec![model("slow", 90, 20.0), model("fast", 87, 60.0)]);
    assert_eq!(first(&w, &code(Level::Heavy)).model(), Some("fast"));
    let w = world(vec![model("slow", 90, 20.0), model("fast", 86, 60.0)]);
    assert_eq!(first(&w, &code(Level::Heavy)).model(), Some("slow"));
}

#[test]
fn asking_for_the_best_and_risky_tasks_take_the_strongest() {
    let w = world(vec![
        with(model("coder", 65, 100.0), Domain::Code, 90),
        with(model("writer", 65, 50.0), Domain::Writing, 90),
    ]);
    let mut t = turn(Domain::Writing, Level::Standard);
    t.profile.strongest = true;
    let d = first(&w, &t);
    assert_eq!(got(&d), ("writer", Some(Why::Strongest)));
    assert_eq!((d.level, d.effort.rung), (Level::Heavy, "high"));
    t.profile.domain = Domain::Code;
    assert_eq!(first(&w, &t).model(), Some("coder"));

    for risk in [Risk::Money, Risk::Health, Risk::Security, Risk::Destructive] {
        let mut t = turn(Domain::Writing, Level::Standard);
        assert_eq!(first(&w, &t).model(), Some("coder"));
        t.profile.risk = Some(risk);
        assert_eq!(got(&first(&w, &t)), ("writer", Some(Why::Strongest)));
    }
    // The normal fallback rules still apply.
    let mut t = code(Level::Extreme);
    t.profile.risk = Some(Risk::Money);
    let weak = world(vec![model("m", 50, 50.0)]);
    assert_eq!(first(&weak, &t).fallback(), Some(Code::BeyondLocal));
}

#[test]
fn effort_follows_the_level() {
    let w = pair();
    let rows = [
        (Level::Light, "none"),
        (Level::Standard, "medium"),
        (Level::Heavy, "high"),
        (Level::Extreme, "xhigh"),
    ];
    for (level, rung) in rows {
        assert_eq!(first(&w, &code(level)).effort.rung, rung);
    }
    let mut t = code(Level::Light);
    t.named_effort = Some("high".into());
    assert_eq!(first(&w, &t).effort.rung, "high");
    let mut chat = Chat::new(w);
    chat.say(code(Level::Standard));
    assert_eq!(chat.next(Relation::Acknowledgement).effort.rung, "none");
    assert_eq!(chat.next(Relation::Continuation).effort.rung, "medium");
    assert_eq!(chat.next(Relation::Correction).effort.rung, "high");
}

// ------------------------------------------------------------ settling

#[test]
fn a_decision_holds_for_the_whole_turn() {
    let mut w = pair();
    w.candidates[1] = sees(w.candidates[1].clone());
    let mut conv = Conversation::default();
    let t = code(Level::Standard);
    assert_eq!(decide(&mut conv, &w, &t).model(), Some("small"));
    // A later step read as harder stays put.
    let mut step = code(Level::Heavy);
    step.prompt_tokens = 20_000;
    assert_eq!(
        got(&decide(&mut conv, &w, &step)),
        ("small", Some(Why::SameTurn))
    );
    let mut step = t.clone();
    step.profile.needs.vision = true;
    assert_eq!(
        got(&decide(&mut conv, &w, &step)),
        ("big", Some(Why::HardNeed))
    );
    assert_eq!(
        got(&decide(&mut conv, &w, &step)),
        ("big", Some(Why::SameTurn))
    );
}

#[test]
fn moving_up_needs_a_miss_of_more_than_five() {
    for (skill, want) in [(55, "small"), (54, "big")] {
        let mut chat = Chat::new(world(vec![
            with(model("small", 65, 100.0), Domain::Writing, skill),
            model("big", 90, 30.0),
        ]));
        assert_eq!(chat.say(code(Level::Standard)).model(), Some("small"));
        let d = chat.say(turn(Domain::Writing, Level::Standard));
        assert_eq!(d.model(), Some(want));
        let swap = (want == "big").then_some(Swap::Discretionary);
        assert_eq!(d.swap, swap);
    }
}

#[test]
fn heavy_work_always_moves_up_to_a_qualifying_model() {
    let start = |small, big| {
        let mut chat = Chat::new(world(vec![
            model("small", small, 100.0),
            model("big", big, 30.0),
        ]));
        let mut t = code(Level::Light);
        t.choice = Some(Choice::Local("small".into()));
        chat.say(t);
        chat
    };
    for (small, big, level) in [(74, 75, Level::Heavy), (84, 85, Level::Extreme)] {
        for risk in [None, Some(Risk::Money)] {
            let mut t = code(level);
            t.profile.risk = risk;
            let d = start(small, big).say(t);
            assert_eq!(
                (got(&d), d.swap),
                (("big", Some(Why::Upgrade)), Some(Swap::Required))
            );
        }
    }
    // A qualifying resident stays, and so does one with nothing qualifying.
    let d = start(75, 90).say(code(Level::Heavy));
    assert_eq!(got(&d), ("small", Some(Why::Settled)));
    let d = start(70, 74).say(code(Level::Heavy));
    assert_eq!(got(&d), ("small", Some(Why::Settled)));
    let d = start(60, 74).say(code(Level::Heavy));
    assert_eq!(
        (d.model(), d.swap),
        (Some("big"), Some(Swap::Discretionary))
    );

    let mut chat = start(74, 80);
    chat.w.quiet = true;
    assert_eq!(chat.say(code(Level::Heavy)).why, Some(Why::OverBudget));
}

#[test]
fn follow_ups_and_small_talk_never_move_down() {
    let mut chat = Chat::new(pair());
    assert_eq!(chat.say(code(Level::Heavy)).model(), Some("big"));
    for r in [Relation::Acknowledgement, Relation::Continuation] {
        assert_eq!(got(&chat.next(r)), ("big", Some(Why::Settled)));
    }
    for t in [
        turn(Domain::Chat, Level::Light),
        code(Level::Light),
        code(Level::Standard),
    ] {
        assert_eq!(got(&chat.say(t)), ("big", Some(Why::Settled)));
    }
    // A continuation doesn't move up either.
    let mut chat = Chat::new(pair());
    chat.say(code(Level::Standard));
    *chat.edit("small") = with(chat.edit("small").clone(), Domain::Code, 40);
    assert_eq!(chat.next(Relation::Continuation).model(), Some("small"));
    assert_eq!(chat.say(code(Level::Standard)).model(), Some("big"));
}

#[test]
fn moving_down_waits_for_idle_time_a_new_chat_or_pressure() {
    let mut chat = Chat::new(pair());
    chat.say(code(Level::Heavy));
    assert_eq!(
        idle_release(&mut chat.conv, &chat.w, chat.now + IDLE_MS - 1),
        None
    );
    chat.now += IDLE_MS - 20_000;
    assert_eq!(chat.say(code(Level::Light)).model(), Some("big"));
    assert_eq!(
        idle_release(&mut chat.conv, &chat.w, chat.now + IDLE_MS),
        Some(Release::Unload)
    );
    assert_eq!(
        idle_release(&mut chat.conv, &chat.w, chat.now + IDLE_MS),
        None
    );
    chat.w.loaded = None;
    assert_eq!(
        got(&chat.say(code(Level::Light))),
        ("small", Some(Why::Cheapest))
    );

    chat.say(code(Level::Heavy));
    chat.w.chat_model = Some("small".into());
    assert_eq!(
        idle_release(&mut chat.conv, &chat.w, chat.now + IDLE_MS),
        Some(Release::ReturnTo("small".into()))
    );

    // Idle time counts even when nothing released the model.
    let mut chat = Chat::new(pair());
    chat.say(code(Level::Heavy));
    chat.w.loaded = None;
    chat.now += IDLE_MS;
    assert_eq!(chat.say(code(Level::Light)).model(), Some("small"));

    let mut chat = Chat::new(pair());
    chat.say(code(Level::Heavy));
    chat.w.loaded = None;
    assert_eq!(first(&chat.w, &code(Level::Light)).model(), Some("small"));
    assert_eq!(chat.say(code(Level::Light)).model(), Some("big"));
    chat.w.memory_pressure = true;
    chat.edit("big").fits = false;
    let d = chat.next(Relation::Continuation);
    assert_eq!(got(&d), ("small", Some(Why::Pressure)));
    assert_eq!(d.swap, Some(Swap::Required));
}

#[test]
fn a_close_call_goes_straight_to_the_strongest() {
    let w = world(vec![model("a", 71, 100.0), model("b", 80, 30.0)]);
    assert_eq!(
        got(&first(&w, &code(Level::Standard))),
        ("b", Some(Why::Strongest))
    );
    assert_eq!(
        got(&first(&w, &code(Level::Light))),
        ("a", Some(Why::Cheapest))
    );
    let w = world(vec![model("a", 70, 100.0), model("b", 80, 30.0)]);
    assert_eq!(
        got(&first(&w, &code(Level::Standard))),
        ("a", Some(Why::Cheapest))
    );
}

#[test]
fn a_task_uses_at_most_two_models() {
    let w = world(vec![
        model("a", 62, 100.0),
        model("b", 75, 60.0),
        model("c", 90, 30.0),
    ]);
    let mut chat = Chat::new(w.clone());
    assert_eq!(chat.say(code(Level::Standard)).model(), Some("a"));
    let d = chat.fail(Failure::StruckOut);
    assert_eq!(got(&d), ("c", Some(Why::Climb)));
    assert_eq!(d.tried, ["a", "c"]);
    assert_eq!(d.level, Level::Heavy);
    assert_eq!(
        chat.fail(Failure::StruckOut).fallback(),
        Some(Code::LocalExhausted)
    );

    let mut chat = Chat::new(w);
    chat.say(code(Level::Standard));
    assert_eq!(
        got(&chat.next(Relation::Correction)),
        ("c", Some(Why::Climb))
    );
}

// ------------------------------------------------------------ swap budget

/// Two specialists that each miss the other's work, and a third.
fn specialists() -> World {
    let mut w = world(vec![
        with(model("writer", 50, 100.0), Domain::Writing, 70),
        with(model("coder", 50, 60.0), Domain::Code, 70),
        with(model("thinker", 50, 40.0), Domain::Reasoning, 70),
    ]);
    for c in &mut w.candidates {
        c.record.measured.load_ms = Some(6_000);
    }
    w
}

fn alternate(chat: &mut Chat) -> Vec<Decision> {
    (0..12)
        .map(|i| {
            let d = if i % 2 == 0 {
                Domain::Writing
            } else {
                Domain::Code
            };
            let out = chat.say(turn(d, Level::Standard));
            chat.conv.record_active(2_000, chat.now);
            out
        })
        .collect()
}

#[test]
fn alternating_turns_swap_once_and_wait_for_budget() {
    let mut chat = Chat::new(specialists());
    let out = alternate(&mut chat);
    let swaps: Vec<_> = out.iter().filter_map(|d| d.swap).collect();
    assert_eq!(swaps, [Swap::Discretionary]);
    assert!(out[1..].iter().all(|d| d.model() == Some("coder")));
    assert_eq!(out[2].why, Some(Why::OverBudget));
    let b = chat.conv.budget();
    assert_eq!(
        (b.swap_ms, b.swaps, b.discretionary, b.active_ms),
        (6_000, 1, 1, 24_000)
    );
    assert_eq!(b.limit_ms(), 4_800);

    // 60 s of active time allows 12 s of swapping.
    chat.conv.record_active(35_999, chat.now);
    assert_eq!(
        chat.say(turn(Domain::Writing, Level::Standard)).why,
        Some(Why::OverBudget)
    );
    chat.conv.record_active(1, chat.now);
    assert_eq!(
        got(&chat.say(turn(Domain::Writing, Level::Standard))),
        ("writer", Some(Why::Upgrade))
    );
}

#[test]
fn hard_overrides_pass_an_exhausted_budget() {
    let over = || {
        let mut w = specialists();
        w.candidates[2] = sees(w.candidates[2].clone());
        w.candidates[2].context = 65_536;
        let mut chat = Chat::new(w);
        alternate(&mut chat);
        assert_eq!(chat.conv.resident(), Some("coder"));
        chat
    };
    let mut t = code(Level::Standard);
    t.profile.needs.vision = true;
    let d = over().say(t);
    assert_eq!((d.model(), d.swap), (Some("thinker"), Some(Swap::Required)));

    let mut t = code(Level::Standard);
    t.content_tokens = Some(40_000);
    let d = over().say(t);
    assert_eq!(
        (got(&d), d.swap),
        (("thinker", Some(Why::HardNeed)), Some(Swap::Required))
    );

    let mut t = code(Level::Standard);
    t.choice = Some(Choice::Local("writer".into()));
    let d = over().say(t);
    assert_eq!(
        (got(&d), d.swap),
        (("writer", Some(Why::UserChoice)), Some(Swap::Required))
    );

    let mut chat = over();
    *chat.edit("thinker") = with(chat.edit("thinker").clone(), Domain::Code, 90);
    let d = chat.fail(Failure::StruckOut);
    assert_eq!(
        (got(&d), d.swap),
        (("thinker", Some(Why::Climb)), Some(Swap::Required))
    );
    // Their time still counts.
    assert_eq!(chat.conv.budget().swap_ms, 12_000);
    assert_eq!(chat.conv.budget().discretionary, 1);

    let mut chat = over();
    chat.w.busy = true;
    chat.edit("coder").fits = false;
    let d = chat.say(code(Level::Standard));
    assert_eq!((d.why, d.swap), (Some(Why::Pressure), Some(Swap::Required)));
}

#[test]
fn heavy_work_passes_an_exhausted_budget_only_for_a_qualifying_model() {
    let over = |skill| {
        let mut w = specialists();
        w.candidates[0] = with(w.candidates[0].clone(), Domain::Writing, skill);
        let mut chat = Chat::new(w);
        alternate(&mut chat);
        assert_eq!(chat.conv.resident(), Some("coder"));
        chat
    };
    let mut chat = over(80);
    let d = chat.say(turn(Domain::Writing, Level::Standard));
    assert_eq!(got(&d), ("coder", Some(Why::OverBudget)));
    let d = chat.say(turn(Domain::Writing, Level::Heavy));
    assert_eq!(
        (got(&d), d.swap),
        (("writer", Some(Why::Upgrade)), Some(Swap::Required))
    );
    let b = chat.conv.budget();
    assert_eq!((b.swap_ms, b.discretionary), (12_000, 1));

    let d = over(74).say(turn(Domain::Writing, Level::Heavy));
    assert_eq!(got(&d), ("coder", Some(Why::OverBudget)));
}

#[test]
fn only_completed_swaps_count_once() {
    let mut conv = Conversation::default();
    let load = |id, from: Option<&str>, ok| Load {
        id,
        from: from.map(str::to_string),
        to: "b".into(),
        kind: Swap::Discretionary,
        ms: 4_000,
        ok,
    };
    conv.record_load(&load(1, None, true));
    conv.record_load(&load(2, Some("b"), true));
    conv.record_load(&load(3, Some("a"), false));
    assert_eq!(conv.budget().swap_ms, 0);
    assert_eq!(conv.budget().limit_ms(), BUDGET_FLOOR_MS);
    assert!(conv.budget().allows(60_000));
    conv.record_load(&load(4, Some("a"), true));
    conv.record_load(&load(4, Some("a"), true));
    assert_eq!((conv.budget().swap_ms, conv.budget().swaps), (4_000, 1));
    // An unknown estimate is the average swap.
    conv.record_active(39_000, 0);
    assert!(conv.budget().allows(3_000));
    assert!(!conv.budget().allows(0));
    conv.record_active(1_000, 0);
    assert!(conv.budget().allows(0));
}

#[test]
fn budgets_belong_to_one_conversation() {
    let mut one = Chat::new(specialists());
    let mut two = Chat::new(specialists());
    two.say(turn(Domain::Writing, Level::Standard));
    alternate(&mut one);
    assert_eq!(two.conv.budget().swaps, 0);
    assert_eq!(two.say(code(Level::Standard)).why, Some(Why::Upgrade));
    one.conv.clear();
    assert_eq!(one.conv, Conversation::default());
}

#[test]
fn casual_chat_and_quiet_hours_cause_no_swaps() {
    let mut w = world(vec![model("tiny", 30, 100.0), model("big", 90, 30.0)]);
    w.candidates[1].fits = false;
    let mut chat = Chat::new(w);
    chat.say(turn(Domain::Chat, Level::Light));
    chat.edit("big").fits = true;
    for _ in 0..30 {
        assert_eq!(chat.say(turn(Domain::Chat, Level::Light)).swap, None);
    }
    assert_eq!(chat.conv.budget().swaps, 0);
    chat.w.quiet = true;
    assert_eq!(chat.say(code(Level::Standard)).why, Some(Why::OverBudget));
    chat.w.quiet = false;
    assert_eq!(chat.say(code(Level::Standard)).why, Some(Why::Upgrade));
}

// ------------------------------------------------------------ fallbacks

fn facts(vision: Vision) -> LaunchFacts {
    LaunchFacts {
        id: "m".into(),
        path: PathBuf::from("m.gguf"),
        ceiling: Some(Ceiling {
            ctx: 16_384,
            placement: local_autoconfig::Placement::Gpu,
            backend: Backend::Cuda,
            prefill_tok_s: Some(500.0),
        }),
        vision,
        loaded: true,
    }
}

#[test]
fn f1_missing_capability() {
    let mut t = turn(Domain::Chat, Level::Standard);
    t.profile.needs.vision = true;
    let d = first(&pair(), &t);
    assert_eq!(d.target, Target::Online(Code::MissingCapability));
    assert_eq!(d.reason(), "fallback:missing_capability");

    let record = model("m", 70, 50.0).record;
    let installed = Vision::Installed {
        projector: PathBuf::from("mmproj.gguf"),
        ctx: 8_192,
    };
    let c = Candidate::new(record.clone(), Some(&facts(installed)));
    assert_eq!((c.context, c.vision_context), (16_384, 8_192));
    assert_eq!(c.record.measured.prefill_tok_s, Some(500.0));
    assert_eq!(first(&world(vec![c]), &t).model(), Some("m"));
    let blind = Candidate::new(record, Some(&facts(Vision::Unavailable("none".into()))));
    assert_eq!(
        first(&world(vec![blind]), &t).fallback(),
        Some(Code::MissingCapability)
    );

    let mut t = code(Level::Standard);
    t.media = true;
    let mut w = pair();
    assert_eq!(first(&w, &t).fallback(), Some(Code::MissingCapability));
    w.media_helper = true;
    assert_eq!(first(&w, &t).model(), Some("small"));
}

#[test]
fn f2_beyond_local() {
    let one = |s| world(vec![model("m", s, 50.0)]);
    // Heavy work tries the strongest model first, however weak.
    let mut chat = Chat::new(world(vec![model("a", 30, 80.0), model("b", 40, 50.0)]));
    assert_eq!(
        got(&chat.say(code(Level::Heavy))),
        ("b", Some(Why::BestAvailable))
    );
    assert_eq!(
        chat.fail(Failure::StruckOut).fallback(),
        Some(Code::LocalExhausted)
    );
    assert_eq!(first(&one(60), &code(Level::Extreme)).model(), Some("m"));
    assert_eq!(
        first(&one(59), &code(Level::Extreme)).fallback(),
        Some(Code::BeyondLocal)
    );
    assert_eq!(first(&one(30), &code(Level::Standard)).model(), Some("m"));

    let gap = |gap| {
        let text = format!(r#"{{"schema":1,"thresholds":{{"beyond_gap":{gap}}}}}"#);
        let mut w = one(59);
        w.thresholds = routing::RoutingFacts::parse(&text).unwrap().thresholds();
        first(&w, &code(Level::Extreme)).fallback()
    };
    assert_eq!(gap(26), None);
    assert_eq!(gap(25), Some(Code::BeyondLocal));
    assert_eq!(routing::current().thresholds(), Thresholds::default());

    let record = |passed, tries, level| {
        let mut c = model("m", 90, 50.0);
        c.outcomes.insert(Domain::Code, Outcomes { passed, tries });
        first(&world(vec![c]), &code(level)).fallback()
    };
    assert_eq!(record(4, 10, Level::Heavy), Some(Code::BeyondLocal));
    assert_eq!(record(5, 10, Level::Heavy), None);
    assert_eq!(record(0, 9, Level::Heavy), None);
    assert_eq!(record(0, 20, Level::Standard), None);
}

#[test]
fn a_mid_sized_coder_keeps_heavy_work_local() {
    let m = nyx_core::local_setup::model_by_id("qwen3-coder-30b-a3b-instruct-q4_k_m").unwrap();
    let mut w = world(vec![Candidate::new(
        for_catalog(m, None, Memory::Gpu),
        None,
    )]);
    w.thresholds = routing::current().thresholds();
    let mut t = code(Level::Heavy);
    t.profile.needs.tools = true;
    assert_eq!(first(&w, &t).model(), Some(m.id));
    t.profile.level = Level::Extreme;
    assert_eq!(first(&w, &t).model(), Some(m.id));
}

#[test]
fn f3_local_exhausted() {
    let mut chat = Chat::new(pair());
    chat.say(code(Level::Standard));
    assert_eq!(
        got(&chat.fail(Failure::Strike)),
        ("small", Some(Why::Retry))
    );
    assert_eq!(got(&chat.fail(Failure::Strike)), ("big", Some(Why::Climb)));
    assert_eq!(got(&chat.fail(Failure::Strike)), ("big", Some(Why::Retry)));
    let d = chat.fail(Failure::Strike);
    assert_eq!(d.fallback(), Some(Code::LocalExhausted));
    assert_eq!(d.tried, ["small", "big"]);

    let mut chat = Chat::new(pair());
    chat.say(code(Level::Standard));
    assert_eq!(chat.fail(Failure::Verify).model(), Some("small"));
    assert_eq!(
        got(&chat.next(Relation::Continuation)),
        ("big", Some(Why::Climb))
    );
    chat.fail(Failure::Verify);
    assert_eq!(
        chat.next(Relation::Continuation).fallback(),
        Some(Code::LocalExhausted)
    );

    let mut chat = Chat::new(pair());
    chat.say(code(Level::Heavy));
    assert_eq!(chat.next(Relation::Correction).model(), Some("big"));
    assert_eq!(
        chat.next(Relation::Correction).fallback(),
        Some(Code::LocalExhausted)
    );
}

#[test]
fn a_correction_is_judged_on_the_corrected_profile() {
    let mut chat = Chat::new(world(vec![model("m", 90, 50.0)]));
    chat.say(turn(Domain::Chat, Level::Light));
    assert_eq!(chat.next(Relation::Correction).model(), Some("m"));
    assert_eq!(chat.next(Relation::Correction).model(), Some("m"));
    assert_eq!(
        chat.say(fix(Domain::Code, Level::Standard)).model(),
        Some("m")
    );
    // The same two corrections now count against a task that may go online.
    assert_eq!(chat.next(Relation::Correction).model(), Some("m"));
    assert_eq!(
        chat.next(Relation::Correction).fallback(),
        Some(Code::LocalExhausted)
    );
}

fn fix(domain: Domain, level: Level) -> Turn {
    let mut t = turn(domain, level);
    t.profile.relation = Relation::Correction;
    t
}

#[test]
fn a_correction_that_reidentifies_the_task_is_not_counted() {
    let one = || Chat::new(world(vec![model("m", 90, 50.0)]));
    let mut sure = fix(Domain::Code, Level::Standard);
    sure.profile.confidence = 80;
    for (before, after) in [
        (
            code(Level::Standard),
            fix(Domain::Reasoning, Level::Standard),
        ),
        (code(Level::Standard), fix(Domain::Code, Level::Heavy)),
        (code(Level::Heavy), fix(Domain::Code, Level::Standard)),
        (
            {
                let mut t = code(Level::Standard);
                t.profile.confidence = 30;
                t
            },
            sure,
        ),
    ] {
        let mut chat = one();
        chat.say(before);
        chat.next(Relation::Correction);
        assert_eq!(got(&chat.say(after)), ("m", Some(Why::Settled)));
        assert_eq!(chat.next(Relation::Correction).model(), Some("m"));
        assert_eq!(
            chat.next(Relation::Correction).fallback(),
            Some(Code::LocalExhausted)
        );
    }

    // The floor every correction outside chat gets is no change.
    let mut chat = one();
    chat.say(code(Level::Light));
    assert_eq!(
        chat.say(fix(Domain::Code, Level::Standard)).model(),
        Some("m")
    );
    assert_eq!(
        chat.next(Relation::Correction).fallback(),
        Some(Code::LocalExhausted)
    );

    // A failed verification still counts.
    let mut chat = one();
    chat.say(code(Level::Standard));
    chat.fail(Failure::Verify);
    assert_eq!(
        chat.say(fix(Domain::Code, Level::Heavy)).fallback(),
        Some(Code::LocalExhausted)
    );

    // Heavy work found this way reaches a qualifying model even in a tie.
    let mut chat = Chat::new(world(vec![
        with(model("a", 65, 100.0), Domain::Reasoning, 74),
        with(model("b", 90, 30.0), Domain::Reasoning, 75),
    ]));
    assert_eq!(chat.say(code(Level::Standard)).model(), Some("a"));
    assert_eq!(
        got(&chat.say(fix(Domain::Reasoning, Level::Heavy))),
        ("b", Some(Why::Upgrade))
    );
}

#[test]
fn f4_context_exceeded() {
    let w = pair();
    let mut t = turn(Domain::LongContext, Level::Standard);
    t.prompt_tokens = 40_000;
    t.profile.needs.min_context = 34_000;
    let d = first(&w, &t);
    assert_eq!((d.model(), d.compact), (Some("small"), true));
    assert!(!first(&w, &code(Level::Standard)).compact);
    t.content_tokens = Some(27_852);
    assert_eq!(first(&w, &t).model(), Some("small"));
    t.content_tokens = Some(27_853);
    assert_eq!(first(&w, &t).fallback(), Some(Code::ContextExceeded));
    t.content_tokens = Some(100_000);
    assert_eq!(first(&w, &t).fallback(), Some(Code::ContextExceeded));

    // 300 tok/s reads 18,000 tokens in a minute.
    let mut w = pair();
    for c in &mut w.candidates {
        c.record.measured.prefill_tok_s = Some(300.0);
    }
    t.content_tokens = Some(18_000);
    assert!(first(&w, &t).model().is_some());
    t.content_tokens = Some(18_300);
    assert_eq!(first(&w, &t).fallback(), Some(Code::ContextExceeded));
    t.cached_tokens = 10_000;
    assert_eq!(first(&w, &t).fallback(), Some(Code::ContextExceeded));
    w.loaded = Some("big".into());
    assert_eq!(first(&w, &t).model(), Some("big"));
}

#[test]
fn f5_local_unavailable() {
    let mut chat = Chat::new(pair());
    chat.say(code(Level::Standard));
    assert_eq!(
        got(&chat.fail(Failure::Engine)),
        ("small", Some(Why::Retry))
    );
    // The next turn starts counting again.
    chat.next(Relation::Continuation);
    assert_eq!(
        got(&chat.fail(Failure::Engine)),
        ("small", Some(Why::Retry))
    );
    assert_eq!(
        got(&chat.fail(Failure::Engine)),
        ("big", Some(Why::Alternate))
    );
    let d = chat.fail(Failure::Engine);
    assert_eq!(d.fallback(), Some(Code::LocalUnavailable));
    assert_eq!(d.tried, ["small", "big"]);

    let mut chat = Chat::new(world(vec![model("m", 70, 50.0)]));
    chat.say(code(Level::Standard));
    chat.fail(Failure::Engine);
    assert_eq!(
        chat.fail(Failure::Engine).fallback(),
        Some(Code::LocalUnavailable)
    );
}

#[test]
fn f6_hardware_busy() {
    let mut w = pair();
    w.busy = true;
    w.candidates[1].fits = false;
    w.candidates[0].placement = Placement::Cpu;
    w.candidates[0].record.measured.decode_tok_s = Some(8.0);
    assert_eq!(first(&w, &code(Level::Standard)).model(), Some("small"));
    w.candidates[0].record.measured.decode_tok_s = Some(7.9);
    assert_eq!(
        first(&w, &code(Level::Standard)).fallback(),
        Some(Code::HardwareBusy)
    );
    w.busy = false;
    assert_eq!(first(&w, &code(Level::Standard)).model(), Some("small"));
}

#[test]
fn casual_and_local_only_turns_never_fall_back() {
    let weak = world(vec![model("m", 40, 5.0)]);
    let mut t = code(Level::Extreme);
    t.scope = Scope::LocalOnly;
    assert_eq!(first(&weak, &t).model(), Some("m"));
    let mut long = t.clone();
    long.content_tokens = Some(500_000);
    let d = first(&weak, &long);
    assert_eq!((d.model(), d.compact), (Some("m"), true));
    let mut conv = Conversation::default();
    decide(&mut conv, &weak, &t);
    assert_eq!(
        fail(&mut conv, &weak, Failure::StruckOut).unwrap().model(),
        Some("m")
    );
    fail(&mut conv, &weak, Failure::Engine);
    let d = fail(&mut conv, &weak, Failure::Engine).unwrap();
    assert_eq!(d.target, Target::Unavailable(Code::LocalUnavailable));
    assert_eq!(d.reason(), "policy:unavailable:local_unavailable");

    let mut busy = weak.clone();
    busy.busy = true;
    // A slow placement still beats none.
    assert_eq!(
        first(&busy, &turn(Domain::Chat, Level::Light)).model(),
        Some("m")
    );
    assert_eq!(first(&busy, &t).model(), Some("m"));
    busy.candidates[0].fits = false;
    assert_eq!(
        first(&busy, &t).target,
        Target::Unavailable(Code::HardwareBusy)
    );
    assert_eq!(
        first(&world(vec![]), &t).target,
        Target::Unavailable(Code::LocalUnavailable)
    );
}

#[test]
fn the_rest_of_a_fallen_back_task_stays_online() {
    let mut chat = Chat::new(world(vec![model("m", 55, 50.0)]));
    assert_eq!(
        chat.say(code(Level::Extreme)).fallback(),
        Some(Code::BeyondLocal)
    );
    for r in [
        Relation::Continuation,
        Relation::Acknowledgement,
        Relation::Correction,
    ] {
        assert_eq!(chat.next(r).fallback(), Some(Code::BeyondLocal));
    }
    assert_eq!(chat.say(code(Level::Standard)).model(), Some("m"));
}

#[test]
fn choices_and_out_of_scope_turns() {
    let mut t = code(Level::Standard);
    t.choice = Some(Choice::Online);
    let d = first(&pair(), &t);
    assert_eq!(
        (d.target.clone(), d.fallback()),
        (Target::ChosenOnline, None)
    );
    assert_eq!(d.reason(), "fallback:user_choice");

    let mut chat = Chat::new(pair());
    t.choice = Some(Choice::Local("small".into()));
    t.profile.level = Level::Heavy;
    assert_eq!(chat.say(t).reason(), "policy:user_choice");
    assert_eq!(
        got(&chat.next(Relation::Correction)),
        ("small", Some(Why::UserChoice))
    );

    let mut t = code(Level::Standard);
    assert_eq!(first(&world(vec![]), &t).target, Target::Legacy);
    t.scope = Scope::Legacy;
    assert_eq!(first(&pair(), &t).target, Target::Legacy);
}

#[test]
fn a_substitution_becomes_the_resident() {
    let mut chat = Chat::new(pair());
    chat.say(code(Level::Standard));
    chat.conv.substituted("big");
    assert_eq!(chat.conv.resident(), Some("big"));
    assert_eq!(chat.next(Relation::Continuation).tried, ["big"]);
}

// ------------------------------------------------------------ properties

struct Rng(u64);

impl Rng {
    fn n(&mut self, below: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % below
    }

    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.n(xs.len() as u64) as usize]
    }
}

const LEVELS: [Level; 4] = [Level::Light, Level::Standard, Level::Heavy, Level::Extreme];

fn random_world(r: &mut Rng) -> World {
    let n = 1 + r.n(5);
    world(
        (0..n)
            .map(|i| {
                let mut c = model(&format!("m{i}"), 50, (10 + r.n(100)) as f64);
                for d in Domain::ALL {
                    c = with(c, d, 30 + r.n(65) as u8);
                }
                c.context = r.pick(&[8_192, 16_384, 32_768]);
                if r.n(2) == 0 {
                    sees(c)
                } else {
                    c
                }
            })
            .collect(),
    )
}

fn random_turn(r: &mut Rng, prev: Option<TaskProfile>, rough: bool) -> Turn {
    let mut p = match prev {
        Some(mut p) if r.n(2) == 0 => {
            p.relation = r.pick(&[
                Relation::Continuation,
                Relation::Acknowledgement,
                Relation::Correction,
            ]);
            p
        }
        _ => {
            let mut p = profile(r.pick(&Domain::ALL), r.pick(&LEVELS));
            p.needs.tools = r.n(2) == 0;
            p.strongest = r.n(10) == 0;
            if rough {
                p.needs.vision = r.n(6) == 0;
                p.needs.content = r.pick(&[20, 20, 5_000, 12_000, 40_000]);
            }
            p
        }
    };
    if !rough && p.relation == Relation::Correction {
        p.relation = Relation::Continuation;
    }
    let mut t = Turn::new(0, p, 0);
    if rough && r.n(8) == 0 {
        t.scope = Scope::LocalOnly;
    }
    t
}

#[test]
fn no_downgrade_mid_conversation() {
    let mut r = Rng(7);
    let mut upgrades = 0;
    for _ in 0..200 {
        let mut chat = Chat::new(random_world(&mut r));
        for _ in 0..30 {
            let before = chat.conv.resident().map(str::to_string);
            let t = random_turn(&mut r, chat.conv.profile().copied(), false);
            let d = chat.say(t.clone());
            chat.conv.record_active(20_000, chat.now);
            if let (Some(a), Some(b)) = (before, d.model())
                && a != b
            {
                let skill = |id| chat.w.get(id).unwrap().skill(t.profile.domain);
                assert!(skill(b) > skill(&a), "{a} -> {b}");
                assert_eq!(t.profile.relation, Relation::New);
                upgrades += 1;
            }
        }
    }
    assert!(upgrades > 50, "{upgrades}");
}

fn rough_run(seed: u64) -> Vec<Decision> {
    let mut r = Rng(seed);
    let mut out = Vec::new();
    for _ in 0..100 {
        let mut chat = Chat::new(random_world(&mut r));
        for _ in 0..25 {
            chat.w.busy = r.n(10) == 0;
            for c in &mut chat.w.candidates {
                c.fits = !chat.w.busy || r.n(3) > 0;
            }
            let t = random_turn(&mut r, chat.conv.profile().copied(), true);
            let mut d = chat.say(t.clone());
            let mut check = |d: &Decision| {
                match &d.target {
                    Target::Online(c) => {
                        assert!(t.may_go_online());
                        assert_eq!(d.reason(), format!("fallback:{}", c.id()));
                    }
                    Target::Local(_) => assert!(d.why.is_some()),
                    Target::Unavailable(_) => assert!(!t.may_go_online()),
                    other => panic!("{other:?}"),
                }
                out.push(d.clone());
            };
            check(&d);
            if r.n(4) == 0 {
                for _ in 0..3 {
                    let f = r.pick(&[
                        Failure::Engine,
                        Failure::Strike,
                        Failure::StruckOut,
                        Failure::Verify,
                    ]);
                    d = chat.fail(f);
                    check(&d);
                }
            }
        }
    }
    out
}

#[test]
fn every_fallback_has_a_code_and_runs_repeat() {
    let a = rough_run(11);
    for code in Code::ALL {
        assert!(a.iter().any(|d| d.fallback() == Some(code)), "{code:?}");
    }
    assert_eq!(a, rough_run(11));
}

#[test]
fn a_decision_is_quick() {
    let mut r = Rng(3);
    let mut w = random_world(&mut r);
    while w.candidates.len() < 12 {
        let mut c = w.candidates[0].clone();
        c.record.id = format!("x{}", w.candidates.len());
        w.candidates.push(c);
    }
    let mut chat = Chat::new(w);
    let mut worst = Vec::new();
    for _ in 0..500 {
        let mut t = random_turn(&mut r, chat.conv.profile().copied(), true);
        chat.n += 1;
        t.id = chat.n;
        let at = Instant::now();
        let d = decide(&mut chat.conv, &chat.w, &t);
        worst.push(at.elapsed());
        chat.ran(&d);
    }
    worst.sort();
    let p99 = worst[495];
    println!("local policy p99: {p99:?}, median {:?}", worst[250]);
    let cap = if cfg!(debug_assertions) { 20 } else { 2 };
    assert!(p99.as_millis() < cap, "{p99:?}");
}
