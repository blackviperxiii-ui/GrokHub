//! Metrics over replayed turns, and the report that prints them.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::sessions::Level;

/// A return to the model before the last switch counts as a bounce when it
/// comes within this many turns of that switch.
pub(super) const BOUNCE_WINDOW: usize = 5;
/// The most points of task success a change may lose.
pub(super) const MAX_SUCCESS_DROP: f64 = 2.0;
/// The `live_eval` suites the task success guard reads.
pub(super) const GUARD_SUITES: [&str; 2] = ["coding", "do-anything"];
/// Reasons that justify an automatic online route.
pub(super) const FALLBACK_CODES: [&str; 6] = [
    "missing_capability",
    "beyond_local",
    "local_exhausted",
    "context_exceeded",
    "local_unavailable",
    "hardware_busy",
];
pub(super) const USER_CHOICE: &str = "user_choice";

/// Where one model ran a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "side", rename_all = "snake_case")]
pub(super) enum Pick {
    Local {
        model: String,
        /// The model's skill in the turn's domain, when it is a known model.
        skill: Option<u8>,
    },
    Online {
        model: String,
        reason: String,
    },
    /// Nothing answered.
    Held,
}

impl Pick {
    fn model(&self) -> Option<&str> {
        match self {
            Pick::Local { model, .. } | Pick::Online { model, .. } => Some(model),
            Pick::Held => None,
        }
    }
}

/// One replayed user turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Turn {
    pub(super) level: Level,
    /// Best skill any installed model has in the turn's domain.
    pub(super) best_skill: u8,
    pub(super) routed: Pick,
    pub(super) served: Pick,
    pub(super) load_ms: u64,
    pub(super) active_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Rate {
    pub(super) count: u64,
    pub(super) of: u64,
}

impl Rate {
    fn new(count: usize, of: usize) -> Self {
        Self {
            count: count as u64,
            of: of as u64,
        }
    }

    fn add(&mut self, other: Rate) {
        self.count += other.count;
        self.of += other.of;
    }

    pub(super) fn percent(self) -> f64 {
        if self.of == 0 {
            0.0
        } else {
            self.count as f64 * 100.0 / self.of as f64
        }
    }

    fn show(self) -> String {
        format!("{:.1}% ({}/{})", self.percent(), self.count, self.of)
    }
}

/// Turns whose model differs from the previous answered turn's.
pub(super) fn switches(picks: &[&Pick]) -> Rate {
    let models: Vec<&str> = picks.iter().filter_map(|p| p.model()).collect();
    Rate::new(
        models.windows(2).filter(|w| w[0] != w[1]).count(),
        picks.len(),
    )
}

/// Returns to the model left at the last switch, within [`BOUNCE_WINDOW`] turns.
pub(super) fn bounces(picks: &[&Pick]) -> Rate {
    let mut count = 0;
    let mut current: Option<&str> = None;
    let mut left: Option<(&str, usize)> = None;
    for (i, pick) in picks.iter().enumerate() {
        let Some(model) = pick.model() else { continue };
        if let Some(prev) = current.filter(|prev| *prev != model) {
            if left.is_some_and(|(m, at)| m == model && i - at <= BOUNCE_WINDOW) {
                count += 1;
            }
            left = Some((prev, i));
        }
        current = Some(model);
    }
    Rate::new(count, picks.len())
}

/// Automatic online turns out of all turns the user didn't place by hand.
pub(super) fn fallbacks(picks: &[&Pick]) -> (Rate, BTreeMap<String, u64>) {
    let mut by_reason = BTreeMap::new();
    let (mut online, mut auto) = (0, 0);
    for pick in picks {
        if let Pick::Online { reason, .. } = pick {
            if reason == USER_CHOICE {
                continue;
            }
            online += 1;
            *by_reason.entry(reason.clone()).or_insert(0) += 1;
        }
        auto += 1;
    }
    (Rate::new(online, auto), by_reason)
}

/// The fallback code a rule list carries, else the router's own reason.
pub(super) fn fallback_reason(rules: &[String], legacy: String) -> String {
    for rule in rules {
        let code = rule.rsplit(':').next().unwrap_or(rule);
        if code == USER_CHOICE || FALLBACK_CODES.contains(&code) {
            return code.to_string();
        }
    }
    if matches!(
        legacy.as_str(),
        "mode:retry_frontier" | "stage0:retry_frontier" | "mode:prefer_cloud" | "words:model"
    ) {
        return USER_CHOICE.into();
    }
    legacy
}

/// Heavy and extreme turns served below the required skill while an
/// installed model meets it. Online turns count as served well.
pub(super) fn under_powered(turns: &[Turn], pick: fn(&Turn) -> &Pick) -> Rate {
    let (mut low, mut of) = (0, 0);
    for t in turns {
        let need = t.level.required();
        if t.level < Level::Heavy || t.best_skill < need {
            continue;
        }
        match pick(t) {
            Pick::Held => continue,
            Pick::Local { skill, .. } if skill.unwrap_or(0) < need => low += 1,
            _ => {}
        }
        of += 1;
    }
    Rate::new(low, of)
}

/// Answered turns where the served model isn't the routed one. A generic
/// `local:` tier names no model, so any local model matches it.
pub(super) fn mismatches(turns: &[Turn]) -> Rate {
    let (mut differ, mut of) = (0, 0);
    for t in turns {
        let (Some(routed), Some(served)) = (t.routed.model(), t.served.model()) else {
            continue;
        };
        of += 1;
        let generic =
            crate::route::local::TIERS.contains(&routed) && matches!(t.served, Pick::Local { .. });
        if routed != served && !generic {
            differ += 1;
        }
    }
    Rate::new(differ, of)
}

pub(super) fn swap_share(turns: &[Turn]) -> Rate {
    Rate {
        count: turns.iter().map(|t| t.load_ms).sum(),
        of: turns.iter().map(|t| t.active_ms).sum(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Side {
    pub(super) switch_rate: Rate,
    pub(super) bounce_rate: Rate,
    pub(super) fallback_rate: Rate,
    pub(super) fallback_reasons: BTreeMap<String, u64>,
    /// Fallbacks that carry one of [`FALLBACK_CODES`].
    pub(super) coded_fallbacks: Rate,
    pub(super) under_powered_rate: Rate,
    pub(super) held: Rate,
}

impl Side {
    pub(super) fn of(turns: &[Turn], pick: fn(&Turn) -> &Pick) -> Self {
        let picks: Vec<&Pick> = turns.iter().map(pick).collect();
        let (fallback_rate, fallback_reasons) = fallbacks(&picks);
        let coded = fallback_reasons
            .iter()
            .filter(|(r, _)| FALLBACK_CODES.contains(&r.as_str()))
            .map(|(_, n)| n)
            .sum();
        Self {
            switch_rate: switches(&picks),
            bounce_rate: bounces(&picks),
            fallback_rate,
            fallback_reasons,
            coded_fallbacks: Rate {
                count: coded,
                of: fallback_rate.count,
            },
            under_powered_rate: under_powered(turns, pick),
            held: Rate::new(
                picks.iter().filter(|p| ***p == Pick::Held).count(),
                picks.len(),
            ),
        }
    }

    pub(super) fn add(&mut self, o: &Side) {
        self.switch_rate.add(o.switch_rate);
        self.bounce_rate.add(o.bounce_rate);
        self.fallback_rate.add(o.fallback_rate);
        for (r, n) in &o.fallback_reasons {
            *self.fallback_reasons.entry(r.clone()).or_insert(0) += n;
        }
        self.coded_fallbacks.add(o.coded_fallbacks);
        self.under_powered_rate.add(o.under_powered_rate);
        self.held.add(o.held);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Metrics {
    pub(super) served: Side,
    pub(super) routed: Side,
    pub(super) mismatch_rate: Rate,
    /// Load ms out of active ms.
    pub(super) swap_time_share: Rate,
}

impl Metrics {
    pub(super) fn of(turns: &[Turn]) -> Self {
        Self {
            served: Side::of(turns, |t| &t.served),
            routed: Side::of(turns, |t| &t.routed),
            mismatch_rate: mismatches(turns),
            swap_time_share: swap_share(turns),
        }
    }

    /// Sessions add up one by one, so no switch spans two of them.
    pub(super) fn add(&mut self, o: &Metrics) {
        self.served.add(&o.served);
        self.routed.add(&o.routed);
        self.mismatch_rate.add(o.mismatch_rate);
        self.swap_time_share.add(o.swap_time_share);
    }
}

/// Passed tries in one `live_eval` suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Score {
    pub(super) passed: u64,
    pub(super) tries: u64,
}

impl Score {
    fn points(self) -> f64 {
        Rate {
            count: self.passed,
            of: self.tries,
        }
        .percent()
    }
}

/// Read a `live_eval` result: the coding `.results.json` or the `.jsonl`
/// progress file every suite writes.
pub(super) fn read_score(text: &str) -> Option<Score> {
    if let Ok(score) = serde_json::from_str::<Score>(text) {
        return Some(score);
    }
    let mut score = Score {
        passed: 0,
        tries: 0,
    };
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let row: Value = serde_json::from_str(line).ok()?;
        score.tries += 1;
        score.passed += u64::from(row.get("pass")?.as_bool()?);
    }
    (score.tries > 0).then_some(score)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Guard {
    pub(super) suite: String,
    pub(super) baseline: Option<Score>,
    pub(super) current: Option<Score>,
    pub(super) verdict: String,
}

pub(super) fn guard(suite: &str, baseline: Option<Score>, current: Option<Score>) -> Guard {
    let verdict = match (baseline, current) {
        (None, _) => "no baseline",
        (Some(_), None) => "not run",
        (Some(b), Some(c)) if b.points() - c.points() > MAX_SUCCESS_DROP => "regressed",
        _ => "ok",
    };
    Guard {
        suite: suite.into(),
        baseline,
        current,
        verdict: verdict.into(),
    }
}

/// The guard for every suite. `dir` holds what `live_eval --suite <suite>
/// --out <suite>.md` writes, or a plain `<suite>.json` or `<suite>.jsonl`.
pub(super) fn guards(baseline: &BTreeMap<String, Option<Score>>, dir: Option<&Path>) -> Vec<Guard> {
    GUARD_SUITES
        .iter()
        .map(|suite| {
            let current = dir.and_then(|d| {
                ["md.results.json", "md.jsonl", "json", "jsonl"]
                    .iter()
                    .find_map(|ext| {
                        let text =
                            std::fs::read_to_string(d.join(format!("{suite}.{ext}"))).ok()?;
                        Some(
                            read_score(&text).unwrap_or_else(|| panic!("unreadable {suite}.{ext}")),
                        )
                    })
            });
            guard(suite, baseline.get(*suite).copied().flatten(), current)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SessionReport {
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) metrics: Metrics,
    pub(super) turns: Vec<Turn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct MachineReport {
    pub(super) machine: String,
    pub(super) tier: u8,
    /// Single asks through `live::decide`.
    pub(super) asks: Side,
    pub(super) all: Metrics,
    /// Without the error and pressure sessions.
    pub(super) healthy: Metrics,
    pub(super) task_success: Vec<Guard>,
    pub(super) sessions: Vec<SessionReport>,
}

impl MachineReport {
    pub(super) fn new(
        machine: &str,
        tier: u8,
        asks: &[Turn],
        sessions: Vec<SessionReport>,
        task_success: Vec<Guard>,
    ) -> Self {
        let (mut all, mut healthy) = (Metrics::default(), Metrics::default());
        for s in &sessions {
            all.add(&s.metrics);
            if s.kind == "healthy" {
                healthy.add(&s.metrics);
            }
        }
        Self {
            machine: machine.into(),
            tier,
            asks: Side::of(asks, |t| &t.routed),
            all,
            healthy,
            task_success,
            sessions,
        }
    }
}

fn reasons(side: &Side) -> String {
    if side.fallback_reasons.is_empty() {
        return "none".into();
    }
    let mut rows: Vec<_> = side.fallback_reasons.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let rows: Vec<String> = rows.iter().map(|(r, n)| format!("{r} {n}")).collect();
    rows.join(", ")
}

pub(super) fn render(machines: &[MachineReport]) -> String {
    let mut out = String::from("Route replay report\n");
    for m in machines {
        let _ = writeln!(out, "\n== {} (tier {}) ==", m.machine, m.tier);
        let _ = writeln!(
            out,
            "{:<22} {:>20} {:>20} {:>20} {:>20}",
            "", "served", "routed", "served healthy", "routed healthy"
        );
        type Row = (&'static str, fn(&Side) -> Rate);
        let rows: [Row; 6] = [
            ("switch rate", |s| s.switch_rate),
            ("bounce rate", |s| s.bounce_rate),
            ("online fallback rate", |s| s.fallback_rate),
            ("coded fallbacks", |s| s.coded_fallbacks),
            ("under-powered rate", |s| s.under_powered_rate),
            ("held turns", |s| s.held),
        ];
        for (name, get) in rows {
            let _ = writeln!(
                out,
                "{name:<22} {:>20} {:>20} {:>20} {:>20}",
                get(&m.all.served).show(),
                get(&m.all.routed).show(),
                get(&m.healthy.served).show(),
                get(&m.healthy.routed).show(),
            );
        }
        let _ = writeln!(
            out,
            "decision mismatch: {} (healthy {})",
            m.all.mismatch_rate.show(),
            m.healthy.mismatch_rate.show()
        );
        let _ = writeln!(
            out,
            "swap time share: {:.1}% (healthy {:.1}%)",
            m.all.swap_time_share.percent(),
            m.healthy.swap_time_share.percent()
        );
        let _ = writeln!(out, "fallback reasons: {}", reasons(&m.all.served));
        let _ = writeln!(
            out,
            "single asks: fallback {}, under-powered {}, held {}",
            m.asks.fallback_rate.show(),
            m.asks.under_powered_rate.show(),
            m.asks.held.show()
        );
        for g in &m.task_success {
            let show = |s: Option<Score>| {
                s.map_or("not recorded".into(), |s| format!("{:.1}%", s.points()))
            };
            let _ = writeln!(
                out,
                "task success {}: baseline {}, now {} ({})",
                g.suite,
                show(g.baseline),
                show(g.current),
                g.verdict
            );
        }
        for s in &m.sessions {
            let side = &s.metrics.served;
            let _ = writeln!(
                out,
                "  {:<14} switch {:>2}  bounce {:>2}  online {:>2}  under {:>2}  mismatch {:>2}  held {:>2}  swap {:.1}%",
                s.name,
                side.switch_rate.count,
                side.bounce_rate.count,
                side.fallback_rate.count,
                side.under_powered_rate.count,
                s.metrics.mismatch_rate.count,
                side.held.count,
                s.metrics.swap_time_share.percent()
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(model: &str, skill: u8) -> Pick {
        Pick::Local {
            model: model.into(),
            skill: Some(skill),
        }
    }

    fn online(reason: &str) -> Pick {
        Pick::Online {
            model: "cloud".into(),
            reason: reason.into(),
        }
    }

    fn seq(models: &str) -> Vec<Pick> {
        models
            .chars()
            .map(|c| match c {
                '-' => Pick::Held,
                c => local(&c.to_string(), 50),
            })
            .collect()
    }

    fn rate(count: u64, of: u64) -> Rate {
        Rate { count, of }
    }

    fn turn(level: Level, best_skill: u8, routed: Pick, served: Pick) -> Turn {
        Turn {
            level,
            best_skill,
            routed,
            served,
            load_ms: 0,
            active_ms: 0,
        }
    }

    #[test]
    fn route_replay_switch_rate_counts_changes_over_all_turns() {
        let picks = seq("aab-ba");
        assert_eq!(switches(&picks.iter().collect::<Vec<_>>()), rate(2, 6));
        assert_eq!(rate(1, 4).percent(), 25.0);
        assert_eq!(rate(0, 0).percent(), 0.0);
    }

    #[test]
    fn route_replay_bounce_rate_counts_returns_within_five_turns() {
        let count = |s: &str| bounces(&seq(s).iter().collect::<Vec<_>>());
        assert_eq!(count("aba"), rate(1, 3));
        assert_eq!(count("abbbbba"), rate(1, 7));
        assert_eq!(count("abbbbbba"), rate(0, 8));
        assert_eq!(count("abca"), rate(0, 4));
        assert_eq!(count("abab"), rate(2, 4));
    }

    #[test]
    fn route_replay_fallbacks_split_by_reason_and_skip_user_choice() {
        let picks = [
            local("a", 50),
            online("beyond_local"),
            online("beyond_local"),
            online("stage3:cold"),
            online(USER_CHOICE),
            Pick::Held,
        ];
        let (r, by) = fallbacks(&picks.iter().collect::<Vec<_>>());
        assert_eq!(r, rate(3, 5));
        assert_eq!(by["beyond_local"], 2);
        assert_eq!(by["stage3:cold"], 1);
        let turns: Vec<Turn> = picks
            .into_iter()
            .map(|p| turn(Level::Light, 50, p.clone(), p))
            .collect();
        let side = Side::of(&turns, |t| &t.served);
        assert_eq!(side.coded_fallbacks, rate(2, 3));
        assert_eq!(side.held, rate(1, 6));
    }

    #[test]
    fn route_replay_fallback_reason_prefers_a_code() {
        let rules = vec!["x:y".to_string(), "fallback:context_exceeded".to_string()];
        assert_eq!(
            fallback_reason(&rules, "stage2:context".into()),
            "context_exceeded"
        );
        assert_eq!(
            fallback_reason(&[], "stage2:context".into()),
            "stage2:context"
        );
        assert_eq!(
            fallback_reason(&[], "mode:retry_frontier".into()),
            "user_choice"
        );
    }

    #[test]
    fn route_replay_under_powered_needs_a_capable_installed_model() {
        let t = |level, best, pick: Pick| turn(level, best, pick.clone(), pick);
        let turns = [
            t(Level::Heavy, 80, local("a", 74)),
            t(Level::Heavy, 80, local("b", 75)),
            t(Level::Extreme, 90, online("beyond_local")),
            t(Level::Extreme, 84, local("a", 50)),
            t(Level::Standard, 90, local("a", 50)),
            t(Level::Heavy, 90, Pick::Held),
        ];
        assert_eq!(under_powered(&turns, |t| &t.served), rate(1, 3));
    }

    #[test]
    fn route_replay_mismatch_ignores_generic_tiers_and_held_turns() {
        let t = |r, s| turn(Level::Light, 50, r, s);
        let turns = [
            t(local("a", 50), local("a", 50)),
            t(local("a", 50), local("b", 50)),
            t(local("local:small", 50), local("b", 50)),
            t(local("local:small", 50), online("x")),
            t(local("a", 50), Pick::Held),
        ];
        assert_eq!(mismatches(&turns), rate(2, 4));
    }

    #[test]
    fn route_replay_sessions_add_up_without_crossing() {
        let session = |name: &str, kind: &str, models: &str| {
            let turns: Vec<Turn> = seq(models)
                .into_iter()
                .map(|p| Turn {
                    load_ms: 100,
                    active_ms: 400,
                    ..turn(Level::Light, 50, p.clone(), p)
                })
                .collect();
            SessionReport {
                name: name.into(),
                kind: kind.into(),
                metrics: Metrics::of(&turns),
                turns,
            }
        };
        let m = MachineReport::new(
            "box",
            2,
            &[],
            vec![
                session("one", "healthy", "aab"),
                session("two", "errors", "aba"),
            ],
            guards(&BTreeMap::new(), None),
        );
        assert_eq!(m.all.served.switch_rate, rate(3, 6));
        assert_eq!(m.healthy.served.switch_rate, rate(1, 3));
        assert_eq!(m.all.swap_time_share, rate(600, 2400));
        let text = render(&[m]);
        for want in [
            "== box (tier 2) ==",
            "switch rate",
            "50.0% (3/6)",
            "bounce rate",
            "online fallback rate",
            "under-powered rate",
            "decision mismatch: 0.0% (0/6)",
            "swap time share: 25.0%",
            "fallback reasons: none",
            "task success coding: baseline not recorded",
            "task success do-anything",
        ] {
            assert!(text.contains(want), "{want} missing in\n{text}");
        }
    }

    #[test]
    fn route_replay_guard_reads_live_eval_output() {
        let coding = crate::eval::coding::results_json(&crate::eval::coding::CodingTotals {
            model: "m",
            provider: "local",
            task_set: 50,
            tries: 50,
            passed: 40,
            escalations: 0,
            input_tokens: 0,
            output_tokens: 0,
            wall_ms: 0,
            p50_wall_ms: 0,
            no_tool_tries: 0,
        });
        let score = |passed, tries| Some(Score { passed, tries });
        assert_eq!(read_score(&coding), score(40, 50));
        let rows = "{\"task\":\"a\",\"pass\":true}\n{\"task\":\"b\",\"pass\":false}\n";
        assert_eq!(read_score(rows), score(1, 2));
        assert_eq!(read_score(""), None);
        assert_eq!(guard("coding", score(40, 50), score(39, 50)).verdict, "ok");
        assert_eq!(
            guard("coding", score(40, 50), score(38, 50)).verdict,
            "regressed"
        );
        assert_eq!(guard("coding", score(40, 50), None).verdict, "not run");

        let dir = crate::harness::test_dir("route-replay-guard");
        std::fs::write(dir.join("coding.md.results.json"), coding).unwrap();
        std::fs::write(dir.join("do-anything.md.jsonl"), rows).unwrap();
        let base = BTreeMap::from([("coding".to_string(), score(45, 50))]);
        let got = guards(&base, Some(&dir));
        assert_eq!(got[0].verdict, "regressed");
        assert_eq!(got[1].current, score(1, 2));
        assert_eq!(got[1].verdict, "no baseline");
        let _ = std::fs::remove_dir_all(dir);
    }
}
