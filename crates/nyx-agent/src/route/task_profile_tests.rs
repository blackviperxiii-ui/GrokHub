use std::time::Instant;

use super::*;
use crate::route::ask_set::{PROFILE_HELD_OUT, PROFILE_SET};

const ASKS: &str = include_str!("../../tests/fixtures/route_replay/asks.txt");
const SESSIONS: &str = include_str!("../../tests/fixtures/route_replay/sessions.txt");

fn of(text: &str) -> TaskProfile {
    profile(&Input {
        text,
        ..Default::default()
    })
}

fn pair(text: &str) -> (Domain, Level) {
    let p = of(text);
    (p.domain, p.level)
}

fn rows(set: &str) -> impl Iterator<Item = (&str, &str)> {
    set.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("=="))
        .filter_map(|l| l.split_once(" | "))
}

fn input<'a>(head: &str, text: &'a str) -> Input<'a> {
    let mut i = Input {
        text,
        ..Default::default()
    };
    for flag in head.split_whitespace() {
        match flag.split_once('=') {
            Some(("ctx", v)) => i.history_tokens = v.parse().unwrap(),
            Some(("doc", v)) => i.doc_tokens = v.parse().unwrap(),
            Some(("img", v)) => i.images = v.parse().unwrap(),
            _ => {}
        }
    }
    i
}

fn label(head: &str) -> (Domain, Level) {
    let mut w = head.split_whitespace();
    (
        parse_domain(w.next().unwrap()).unwrap(),
        parse_level(w.next().unwrap()).unwrap(),
    )
}

/// Domain and level accuracy in percent.
fn accuracy(name: &str, set: &str, show: bool) -> (usize, f64, f64) {
    let (mut n, mut d, mut l, mut unsure) = (0, 0, 0, 0);
    for (head, text) in rows(set) {
        let want = label(head);
        let got = profile(&input(head, text));
        n += 1;
        d += usize::from(got.domain == want.0);
        l += usize::from(got.level == want.1);
        unsure += usize::from(got.uncertain());
        if show && (got.domain, got.level) != want {
            println!(
                "  miss {text:?}: got {} {}, want {} {}",
                domain_id(got.domain),
                level_id(got.level),
                domain_id(want.0),
                level_id(want.1)
            );
        }
    }
    let pct = |x: usize| 100.0 * x as f64 / n as f64;
    println!(
        "task profile {name}: {n} asks · domain {:.1}% · level {:.1}% · unsure {unsure}",
        pct(d),
        pct(l)
    );
    (n, pct(d), pct(l))
}

#[test]
fn task_profile_accuracy_on_held_out_asks() {
    let (n, d, l) = accuracy("held-out", PROFILE_HELD_OUT, false);
    assert!(n >= 100);
    assert!(d >= 90.0, "domain {d:.1}%");
    assert!(l >= 85.0, "level {l:.1}%");
}

#[test]
fn task_profile_accuracy_on_tuning_asks() {
    for (name, set) in [("tuning", PROFILE_SET), ("replay", ASKS)] {
        let (_, d, l) = accuracy(name, set, true);
        assert!(d >= 90.0, "{name} domain {d:.1}%");
        assert!(l >= 85.0, "{name} level {l:.1}%");
    }
}

#[test]
fn task_profile_fixes_the_known_misreads() {
    use Domain::*;
    use Level::*;
    for (text, want) in [
        (
            "add a dark mode toggle to the settings page and update the tests",
            (Code, Standard),
        ),
        (
            "look through my downloads folder and organize the PDFs by date",
            (Agentic, Standard),
        ),
        (
            "go through my inbox, find every receipt, and add them to a table",
            (Agentic, Heavy),
        ),
        (
            "implement a REST API in Go with pagination, auth middleware and unit tests",
            (Code, Heavy),
        ),
        (
            "plan a three day trip to the coast with a rough itinerary",
            (Reasoning, Standard),
        ),
        (
            "help me plan my week so I can study for an exam and still go to the gym",
            (Reasoning, Standard),
        ),
        (
            "write a python function that reverses a string",
            (Code, Light),
        ),
        (
            "write a bash script that backs up my documents folder every night",
            (Code, Standard),
        ),
        (
            "debug why my docker container keeps exiting immediately",
            (Code, Standard),
        ),
        (
            "why does my rust code fail with error[E0382]: borrow of moved value",
            (Code, Standard),
        ),
        (
            "check my calendar and find a free hour this week",
            (Agentic, Standard),
        ),
        (
            "create a spreadsheet of my monthly expenses",
            (Agentic, Standard),
        ),
        ("explain how a refrigerator works", (Chat, Standard)),
        (
            "think hard about whether I should learn Rust or Go next",
            (Reasoning, Standard),
        ),
    ] {
        assert_eq!(pair(text), want, "{text}");
    }
}

fn walk(turns: &[&str]) -> Vec<TaskProfile> {
    let mut prior: Vec<String> = Vec::new();
    let mut out: Vec<TaskProfile> = Vec::new();
    for text in turns {
        let p = profile(&Input {
            text,
            previous: out.last(),
            prior_user: &prior,
            ..Default::default()
        });
        out.push(p);
        prior.push(text.to_string());
    }
    out
}

#[test]
fn task_profile_carries_through_follow_ups_only() {
    use Relation::*;
    let got = walk(&[
        "refactor the order module to remove the circular dependency between billing and inventory",
        "now make it handle unicode properly",
        "thanks",
        "that's wrong, try again",
        "design a distributed rate limiter that handles a million requests per second across regions, with tradeoffs",
        "anyway what should I cook tonight?",
    ]);
    let seen: Vec<_> = got
        .iter()
        .map(|p| (p.relation, p.domain, p.level))
        .collect();
    assert_eq!(
        seen,
        [
            (New, Domain::Code, Level::Heavy),
            (Continuation, Domain::Code, Level::Heavy),
            (Acknowledgement, Domain::Code, Level::Heavy),
            (Correction, Domain::Code, Level::Heavy),
            (New, Domain::Reasoning, Level::Extreme),
            (New, Domain::Chat, Level::Light),
        ]
    );
}

#[test]
fn task_profile_correction_rereads_a_misread_task() {
    let got = walk(&[
        "what about the other approach for the cache",
        "no, I mean the Redis caching layer in services/cache.go is returning stale values after writes, debug it",
    ]);
    assert_eq!(got[0].domain, Domain::Chat);
    assert_eq!(
        (got[1].relation, got[1].domain, got[1].level),
        (Relation::Correction, Domain::Code, Level::Standard)
    );
    let got = walk(&[
        "explain how a refrigerator works",
        "and should I pay off my credit card debt?",
    ]);
    assert_eq!(
        (got[1].relation, got[1].risk),
        (Relation::Continuation, Some(Risk::Money))
    );
    // With nothing before it, "thanks" is a turn of its own.
    assert_eq!(of("thanks").relation, Relation::New);
}

#[test]
fn task_profile_relations_on_replay_sessions() {
    let (mut n, mut hit) = (0, 0);
    let mut prior: Vec<String> = Vec::new();
    let mut prev: Option<TaskProfile> = None;
    let mut project = false;
    for line in SESSIONS.lines().map(str::trim) {
        if line.starts_with("==") {
            prior.clear();
            prev = None;
            project = line.ends_with(" project");
            continue;
        }
        let Some((head, text)) = rows(line).next() else {
            continue;
        };
        let want = match head.split_whitespace().next().unwrap() {
            "cont" => Relation::Continuation,
            "ack" => Relation::Acknowledgement,
            "fix" => Relation::Correction,
            _ => Relation::New,
        };
        let p = profile(&Input {
            previous: prev.as_ref(),
            prior_user: &prior,
            project,
            ..input(head, text)
        });
        n += 1;
        if p.relation == want {
            hit += 1;
        } else {
            println!(
                "  miss {text:?} after {:?}: got {}, want {}",
                prior.last(),
                p.relation.id(),
                want.id()
            );
        }
        prev = Some(p);
        prior.push(text.into());
    }
    let pct = 100.0 * f64::from(hit) / f64::from(n);
    println!("task profile relations: {hit}/{n} ({pct:.1}%)");
    assert!(pct >= 90.0, "{pct:.1}%");
}

#[test]
fn task_profile_needs_risks_and_wishes() {
    let p = of("set a timer for 20 minutes");
    assert!(p.needs.tools && !p.needs.vision && !p.casual());
    assert_eq!(
        p.needs.min_context,
        1_024 + crate::tokens::estimate_tokens("set a timer for 20 minutes")
    );
    assert!(of("hey there").casual());

    let p = profile(&Input {
        text: "what plant is this?",
        images: 1,
        structured: true,
        ..Default::default()
    });
    assert!(p.needs.vision && p.needs.structured);
    assert_eq!(p.level, Level::Standard);

    let p = profile(&Input {
        text: "summarize the key points of this report",
        doc_tokens: 12_000,
        ..Default::default()
    });
    assert_eq!(p.domain, Domain::LongContext);
    assert!((14_048..14_100).contains(&p.needs.min_context));
    assert_eq!(p.needs.content, p.needs.min_context - 2_048);
    // Old history alone doesn't make a new ask long.
    let p = profile(&Input {
        text: "tell me a joke",
        history_tokens: 50_000,
        ..Default::default()
    });
    assert_eq!(p.domain, Domain::Chat);
    // History a turn asks about is wanted, but compaction may shrink it.
    let text = "what did we decide earlier in this conversation?";
    let p = profile(&Input {
        text,
        history_tokens: 50_000,
        ..Default::default()
    });
    assert_eq!(p.needs.content, crate::tokens::estimate_tokens(text));
    assert!(p.needs.min_context > 50_000);

    assert_eq!(
        of("should I put my savings in an index fund or pay off my credit card?").risk,
        Some(Risk::Money)
    );
    assert_eq!(
        of("I have a headache and a stiff neck, what could it be?").risk,
        Some(Risk::Health)
    );
    assert_eq!(
        of("git push --force to main after the rebase").risk,
        Some(Risk::Destructive)
    );
    assert_eq!(
        of("how should I hash passwords in rust").risk,
        Some(Risk::Security)
    );
    assert_eq!(of("write a poem about a fever dream").risk, None);

    let p = of("use the best model to review my cover letter");
    assert!(p.strongest);
    assert_eq!(
        p.rules(),
        [
            "domain:writing",
            "level:standard",
            "relation:new",
            "profile:strongest"
        ]
    );
    assert!(!of("what's the best pizza in town?").strongest);
}

#[test]
fn task_profile_reads_the_given_brief_and_project() {
    let text = "the thing on the left side keeps flickering whenever";
    let brief = Brief {
        intent: Intent::Image,
        domain: "media".into(),
        by: "model".into(),
        confidence: 90,
        ..Default::default()
    };
    let p = profile(&Input {
        text,
        brief: Some(&brief),
        ..Default::default()
    });
    assert_eq!(p.domain, Domain::Agentic);
    let inside = |text| {
        profile(&Input {
            text,
            project: true,
            ..Default::default()
        })
        .domain
    };
    assert_eq!(inside("where is the configuration loaded?"), Domain::Code);
    assert_eq!(inside("taking a quick break, how are you?"), Domain::Chat);
}

#[test]
fn task_profile_triage_settles_unsure_asks_of_any_length() {
    let short = "sort out the thing with the dates";
    let long = "so I was talking with my cousin over the weekend about the thing with the dates and we went back and forth on it for a while before lunch ended";
    for text in [short, long] {
        let i = Input {
            text,
            ..Default::default()
        };
        let rules = profile(&i);
        assert!(rules.uncertain(), "{text}: {rules:?}");
        let got = profile_with(
            &i,
            Duration::from_secs(5),
            |_| Ok("agentic standard".into()),
        );
        assert_eq!(
            (got.domain, got.level, got.triaged, got.needs.tools),
            (Domain::Agentic, Level::Standard, true, true)
        );
        let started = Instant::now();
        let late = profile_with(&i, local_triage::PROFILE_CAP, |_| {
            std::thread::sleep(Duration::from_secs(3));
            Ok("agentic standard".into())
        });
        assert_eq!(late, rules);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(profile_live(&i), rules);
    }
    let sure = Input {
        text: "write a python function that reverses a string",
        ..Default::default()
    };
    assert_eq!(
        profile_with(&sure, Duration::from_secs(5), |_| Ok("chat light".into())),
        profile(&sure)
    );
}

#[test]
fn task_profile_is_quick() {
    let mut times: Vec<Duration> = Vec::new();
    for _ in 0..2 {
        times = rows(ASKS)
            .map(|(head, text)| {
                let i = input(head, text);
                let at = Instant::now();
                std::hint::black_box(profile(&i));
                at.elapsed()
            })
            .collect();
    }
    times.sort();
    let p95 = times[times.len() * 95 / 100];
    println!(
        "task profile p95: {p95:?}, median {:?}",
        times[times.len() / 2]
    );
    // Unoptimized test builds on a busy machine get more room.
    let cap = if cfg!(debug_assertions) { 50 } else { 5 };
    assert!(p95 < Duration::from_millis(cap), "{p95:?}");
}
