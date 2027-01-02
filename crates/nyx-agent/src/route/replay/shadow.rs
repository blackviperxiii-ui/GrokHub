//! The local-first policy driven by the same fixtures, beside the live
//! router. It reads each turn with [`task_profile::profile`] and assumes the
//! server runs what it chose. `route_replay_shadow` writes
//! `target/route-replay/shadow.json`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use nyx_core::local_facts::routing;
use nyx_core::local_skills::record::{for_catalog, Measured, Memory};

use super::report::{self, MachineReport, Metrics, Pick, Rate, SessionReport, Side, Turn};
use super::sessions::{self, Fault, Gpu, Level, Machine, Relation, Scripted, Session};
use super::{
    catalog, decode_tok_s, free_ram, load_ms, skill, ASK_MODEL, BASE_TOKENS, NOW, ONLINE_MS,
};
use crate::route::local_policy::{
    self as policy, Candidate, Choice, Conversation, Decision, Failure, Load, Placement, Swap,
    Target, World,
};
use crate::route::task_profile::{self, Input};

/// Share of a model's speed left while a game or contention is active.
const BUSY_SPEED: f64 = 0.5;

fn window(m: &Machine, id: &str) -> u64 {
    u64::from(m.ctx.min(catalog(id).profile.ctx_max.unwrap_or(u32::MAX)))
}

fn candidate(m: &Machine, id: &str, t: &Scripted) -> Candidate {
    let model = catalog(id);
    let memory = match m.gpu {
        Gpu::Discrete => Memory::Gpu,
        Gpu::Unified => Memory::Unified,
        _ => Memory::Cpu,
    };
    let mut record = for_catalog(model, Some(13_800), memory);
    let mut speed = decode_tok_s(m, model) as f64;
    let busy = t.game || t.busy;
    if t.game {
        speed = f64::from(model.tok_s.cpu).max(1.0);
    } else if t.busy {
        speed *= BUSY_SPEED;
    }
    record.usable_context = window(m, id);
    record.measured = Measured {
        decode_tok_s: Some(speed),
        prefill_tok_s: Some(m.prefill_tok_s as f64),
        load_ms: Some(load_ms(m, model)),
    };
    let mut c = Candidate::new(record, None);
    if t.game {
        c.placement = Placement::Cpu;
    }
    let smallest = m.models.iter().map(|id| catalog(id).run_mb).min();
    let room = match (busy, t.low_mem) {
        (true, _) => free_ram(m) / 2,
        (_, true) => free_ram(m) / 4,
        _ => u64::MAX,
    };
    c.fits = model.run_mb <= room || Some(model.run_mb) == smallest;
    c
}

fn best(m: &Machine, t: &Scripted) -> u8 {
    m.models
        .iter()
        .map(|id| skill(catalog(id), t.domain))
        .max()
        .unwrap_or(0)
}

fn pick(d: &Decision, t: &Scripted) -> Pick {
    let online = |reason: &str| Pick::Online {
        model: ASK_MODEL.into(),
        reason: reason.into(),
    };
    match &d.target {
        Target::Local(id) => Pick::Local {
            model: id.clone(),
            skill: Some(skill(catalog(id), t.domain)),
        },
        Target::Online(code) => online(code.id()),
        Target::ChosenOnline => online(report::USER_CHOICE),
        Target::Unavailable(_) | Target::Legacy => Pick::Held,
    }
}

struct Shadow<'a> {
    m: &'a Machine,
    project: bool,
    conv: Conversation,
    prior: Vec<String>,
    loaded: Option<String>,
    history: u64,
    cached: u64,
    now: u64,
    loads: u64,
    reasons: BTreeMap<String, u64>,
}

impl<'a> Shadow<'a> {
    fn new(m: &'a Machine, project: bool, history: u64) -> Self {
        Shadow {
            m,
            project,
            conv: Conversation::default(),
            prior: Vec::new(),
            loaded: None,
            history,
            cached: 0,
            now: NOW,
            loads: 0,
            reasons: BTreeMap::new(),
        }
    }

    fn run(&mut self, d: &Decision) -> u64 {
        let Some(id) = d.model() else { return 0 };
        if self.loaded.as_deref() == Some(id) {
            return 0;
        }
        let ms = load_ms(self.m, catalog(id));
        self.loads += 1;
        self.conv.record_load(&Load {
            id: self.loads,
            from: self.loaded.replace(id.into()),
            to: id.into(),
            kind: d.swap.unwrap_or(Swap::Required),
            ms,
            ok: true,
        });
        self.cached = 0;
        ms
    }

    fn turn(&mut self, i: usize, t: &Scripted) -> Turn {
        let m = self.m;
        self.now += t.gap_secs * 1_000;
        let mut world = World {
            candidates: m.models.iter().map(|id| candidate(m, id, t)).collect(),
            thresholds: routing::current().thresholds(),
            loaded: self.loaded.clone(),
            busy: t.game || t.busy,
            memory_pressure: t.low_mem,
            ..World::default()
        };
        if policy::idle_release(&mut self.conv, &world, self.now).is_some() || t.busy {
            self.loaded = None;
            self.cached = 0;
            world.loaded = None;
        }
        let profile = task_profile::profile(&Input {
            text: &t.text,
            previous: self.conv.profile(),
            prior_user: &self.prior,
            history_tokens: self.history,
            doc_tokens: t.doc,
            images: t.images,
            planned_tools: u32::from(t.tools),
            project: self.project,
            ..Input::default()
        });
        self.prior.push(t.text.clone());
        let own = t.text.len() as u64 / 4 + t.doc;
        let prompt = BASE_TOKENS + self.history + own;
        let mut turn = policy::Turn::new(i as u64 + 1, profile, self.now);
        turn.prompt_tokens = prompt;
        turn.cached_tokens = self.cached;
        turn.choice = t.online.then_some(Choice::Online);

        let first = policy::decide(&mut self.conv, &world, &turn);
        *self.reasons.entry(first.reason()).or_insert(0) += 1;
        let mut d = first.clone();
        let mut spent = 0;
        let step = |s: &mut Self, d: &mut Decision, f: Failure, world: &World| {
            if let Some(next) = policy::fail(&mut s.conv, world, f) {
                *d = next;
            }
        };
        match t.fault {
            Fault::All | Fault::Dead => {
                while d.model().is_some() {
                    step(self, &mut d, Failure::Engine, &world);
                }
                self.loaded = None;
            }
            Fault::Once => {
                spent += self.run(&d);
                world.loaded.clone_from(&self.loaded);
                step(self, &mut d, Failure::Engine, &world);
            }
            Fault::Strike => {
                spent += self.run(&d);
                world.loaded.clone_from(&self.loaded);
                step(self, &mut d, Failure::StruckOut, &world);
            }
            _ => {}
        }
        spent += self.run(&d);
        world.loaded.clone_from(&self.loaded);
        if t.fault == Fault::Verify {
            step(self, &mut d, Failure::Verify, &world);
        }
        let reply = if t.relation == Relation::Ack {
            Level::Light.reply_tokens() / 5
        } else {
            t.level.reply_tokens()
        };
        let steps = u64::from(t.steps);
        let work = match &d.target {
            Target::Local(id) => {
                let seen = prompt.min(window(m, id));
                let fresh = seen.saturating_sub(self.cached) + steps * 100;
                self.cached = seen;
                fresh * 1_000 / m.prefill_tok_s.max(1)
                    + (reply + steps * 80) * 1_000 / decode_tok_s(m, catalog(id))
            }
            Target::Online(_) | Target::ChosenOnline => ONLINE_MS * (steps + 1),
            _ => 0,
        };
        self.history += own + reply + steps * 100;
        self.now += work + spent;
        self.conv.record_active(work, self.now);
        Turn {
            level: t.level,
            best_skill: best(m, t),
            routed: pick(&first, t),
            served: pick(&d, t),
            load_ms: spent,
            active_ms: work + spent,
        }
    }
}

fn shadow(
    m: &Machine,
    asks: &[Scripted],
    sessions: &[Session],
) -> (MachineReport, BTreeMap<String, u64>) {
    let single: Vec<Turn> = asks
        .iter()
        .map(|t| Shadow::new(m, false, t.history).turn(0, t))
        .collect();
    let mut reasons = BTreeMap::new();
    let played = sessions
        .iter()
        .map(|s| {
            let mut run = Shadow::new(m, s.project, s.turns[0].history);
            let turns: Vec<Turn> = s
                .turns
                .iter()
                .enumerate()
                .map(|(i, t)| run.turn(i, t))
                .collect();
            for (r, n) in run.reasons {
                *reasons.entry(r).or_insert(0) += n;
            }
            SessionReport {
                name: s.name.clone(),
                kind: s.kind.clone(),
                metrics: Metrics::of(&turns),
                turns,
            }
        })
        .collect();
    (
        MachineReport::new(&m.name, m.tier, &single, played, Vec::new()),
        reasons,
    )
}

/// Most switches, bounces and fallbacks a weaker machine may have in healthy
/// sessions: the lower of the routed and served counts the router had before
/// this policy, out of 303 turns (302 for fallbacks).
const BEFORE: [(&str, [u64; 3]); 4] = [
    ("tier0", [65, 33, 46]),
    ("tier1", [66, 31, 45]),
    ("cpu_only", [72, 32, 46]),
    ("unified", [48, 21, 40]),
];

/// The targets `side` misses on `machine`.
fn missed(machine: &str, side: &Side) -> Vec<String> {
    let rate = |count, of| Rate { count, of };
    let limits = match BEFORE.iter().find(|(m, _)| *m == machine) {
        Some((_, [switch, bounce, fallback])) => vec![
            ("switch", side.switch_rate, rate(*switch, 303)),
            ("bounce", side.bounce_rate, rate(*bounce, 303)),
            ("fallback", side.fallback_rate, rate(*fallback, 302)),
        ],
        None => {
            assert!(["tier2", "tier3"].contains(&machine), "{machine}");
            assert!(side.under_powered_rate.of > 0, "{machine}");
            vec![
                ("switch", side.switch_rate, rate(8, 100)),
                ("bounce", side.bounce_rate, rate(2, 100)),
                ("fallback", side.fallback_rate, rate(0, 100)),
                ("under-powered", side.under_powered_rate, rate(5, 100)),
            ]
        }
    };
    limits
        .into_iter()
        .filter(|(_, got, max)| got.percent() > max.percent())
        .map(|(name, got, max)| {
            format!(
                "{machine} {name}: {:.1}% over {:.1}%",
                got.percent(),
                max.percent()
            )
        })
        .collect()
}

#[test]
fn route_replay_shadow() {
    let (asks, sessions) = (sessions::asks(), sessions::sessions());
    let mut reports = Vec::new();
    let mut notes = String::new();
    for m in sessions::machines() {
        let (r, reasons) = shadow(&m, &asks, &sessions);
        if m.models.is_empty() {
            assert_eq!(
                reasons,
                BTreeMap::from([("policy:legacy".to_string(), 363)])
            );
            continue;
        }
        for side in [&r.all.served, &r.all.routed, &r.asks] {
            assert_eq!(
                side.coded_fallbacks.count, side.coded_fallbacks.of,
                "{}",
                m.name
            );
        }
        assert_eq!(r.healthy.mismatch_rate.count, 0, "{}", m.name);
        let _ = writeln!(notes, "{} reasons: {reasons:?}", m.name);
        reports.push(r);
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/route-replay");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("shadow.json"),
        serde_json::to_string_pretty(&reports).unwrap(),
    )
    .unwrap();
    println!("Shadow {}\n{notes}", report::render(&reports));
    let over: Vec<String> = reports
        .iter()
        .flat_map(|r| {
            [&r.healthy.routed, &r.healthy.served]
                .into_iter()
                .flat_map(|side| missed(&r.machine, side))
        })
        .collect();
    assert!(over.is_empty(), "{over:?}");
}

#[test]
fn route_replay_shadow_repeats_exactly() {
    let m = super::machine("tier1");
    let asks: Vec<Scripted> = sessions::asks().into_iter().step_by(20).collect();
    let some: Vec<Session> = sessions::sessions()
        .into_iter()
        .filter(|s| ["failures", "pressure"].contains(&s.name.as_str()))
        .collect();
    let a = shadow(&m, &asks, &some);
    assert!(a
        .0
        .all
        .served
        .fallback_reasons
        .contains_key("local_unavailable"));
    assert_eq!(a, shadow(&m, &asks, &some));
}
