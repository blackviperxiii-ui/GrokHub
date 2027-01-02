//! Router R2b: weekly spend tracking (§14.5) and the upgrade nudge (§14.9).
//!
//! Spend is summed per day and per week (weeks start Monday 00:00 UTC) from
//! the route records in `spans/model-calls.jsonl`: `usage.cost_in_usd_ticks`
//! when reported, else registry list prices × tokens. No in-app usage cap,
//! pause, or downgrade applies on spend.
//!
//! Everything here is pure (the clock is an argument) except [`load_week`] and
//! [`BudgetNotes`], which read and write `models/budget_notes.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use nyx_core::model_registry::store::{read_json, write_json};
use nyx_core::model_registry::Registry;

use super::log::{route_records, with_route_records, RouteRecord};

pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;
pub const WEEK_MS: u64 = 7 * DAY_MS;
/// The upgrade nudge shows at most once in this long, and "Not now" mutes it this long.
pub const NUDGE_EVERY_MS: u64 = 30 * DAY_MS;
/// Tasks in 7 days where a model outside your plan would have been picked.
pub const NUDGE_MIN_TASKS: usize = 5;
/// Failed checks or usage-limit hits on your plan's models this week.
pub const NUDGE_MIN_FAILS: usize = 2;
/// Route-record lines the budget reads from the end of the model-call log.
pub const BUDGET_SCAN_LINES: usize = 20_000;
/// The budget snapshot is re-read at most this often.
pub const BUDGET_EVERY_MS: u64 = 60 * 1000;
const NOTES_FILE: &str = "budget_notes.json";

/// The week number (weeks start Monday 00:00 UTC; 1970-01-01 was a Thursday).
pub fn week_of(ms: u64) -> u64 {
    (ms / DAY_MS + 3) / 7
}

/// One routed call's spend.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CallCost {
    pub ts_ms: u64,
    pub usd: f64,
    /// A `background:*` class, or automation or proactive work.
    pub background: bool,
    /// It hit the plan's usage limit (429 `free-usage-exhausted`).
    pub limit: bool,
}

/// A class or origin that nobody is waiting on.
pub fn is_background(class: &str, origin: Option<&str>) -> bool {
    class.trim().starts_with("background:") || matches!(origin, Some("automation" | "proactive"))
}

/// The cost of one record: what xAI reported, else list price × tokens.
pub fn call_cost(ts_ms: u64, rec: &RouteRecord, reg: &Registry) -> CallCost {
    let background = is_background(&rec.class, rec.signals.origin.as_deref());
    let Some(out) = &rec.outcome else {
        return CallCost {
            ts_ms,
            usd: 0.0,
            background,
            limit: false,
        };
    };
    let usd = if out.cost_usd > 0.0 {
        out.cost_usd
    } else {
        reg.get(&rec.used.model).map_or(0.0, |r| {
            let p = &r.meta.prices;
            let t = &out.tokens;
            let (prompt, cached, completion) = p.rates_at(t.input).unwrap_or((
                p.prompt.unwrap_or(0),
                p.cached.or(p.prompt).unwrap_or(0),
                p.completion.unwrap_or(0),
            ));
            let fresh = t.input.saturating_sub(t.cached);
            let cents = fresh * prompt + t.cached * cached + (t.out + t.reasoning) * completion;
            cents as f64 / 100_000_000.0 / 100.0
        })
    };
    CallCost {
        ts_ms,
        usd,
        background,
        limit: out.limit,
    }
}

/// One week of spend.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Week {
    pub week: u64,
    pub spent_usd: f64,
    pub background_usd: f64,
    /// Day number → USD.
    pub by_day: BTreeMap<u64, f64>,
    pub limit_hit: bool,
}

/// Sum this week's calls.
pub fn tally(calls: &[CallCost], now_ms: u64) -> Week {
    let week = week_of(now_ms);
    let mut w = Week {
        week,
        ..Week::default()
    };
    for c in calls.iter().filter(|c| week_of(c.ts_ms) == week) {
        w.spent_usd += c.usd;
        if c.background {
            w.background_usd += c.usd;
        }
        *w.by_day.entry(c.ts_ms / DAY_MS).or_default() += c.usd;
        w.limit_hit |= c.limit;
    }
    w
}

/// Upgrade-nudge note timestamps stored in `models/budget_notes.json`.
/// Unknown legacy fields from earlier versions (`eighty_week`, `go_on_week`) are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetNotes {
    #[serde(default)]
    pub nudge_shown_ms: u64,
    #[serde(default)]
    pub nudge_muted_until_ms: u64,
}

pub fn notes_path(config_dir: &Path) -> PathBuf {
    config_dir.join("models").join(NOTES_FILE)
}

impl BudgetNotes {
    pub fn load(config_dir: &Path) -> Self {
        read_json(&notes_path(config_dir)).unwrap_or_default()
    }

    pub fn save(&self, config_dir: &Path) {
        let _ = write_json(&notes_path(config_dir), self);
    }
}

/// The facts the upgrade nudge counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NudgeFacts {
    /// Tasks (episodes) in the last 7 days where a model outside your plan would have been picked.
    pub would_upgrade: usize,
    /// This week's plan-model calls that failed the check or hit the usage limit.
    pub fails: usize,
    /// Of the last (up to) 5 would-upgrade tasks, how many failed the check.
    pub last_failed: usize,
    pub last_of: usize,
}

/// Count the nudge facts from route records `(ts_ms, record)`, oldest first.
pub fn nudge_facts(records: &[(u64, RouteRecord)], now_ms: u64) -> NudgeFacts {
    let week = week_of(now_ms);
    let recent: Vec<&(u64, RouteRecord)> = records
        .iter()
        .filter(|(t, _)| now_ms.saturating_sub(*t) <= WEEK_MS)
        .collect();
    let mut tasks: Vec<(String, bool)> = Vec::new();
    let mut seen = BTreeSet::new();
    for (_, r) in &recent {
        if r.rule_ids.iter().any(|x| x == "plan:would_pick") && seen.insert(r.episode.clone()) {
            tasks.push((r.episode.clone(), false));
        }
    }
    let rejected = |r: &RouteRecord| {
        r.outcome
            .as_ref()
            .is_some_and(|o| o.verify.as_deref() == Some("reject"))
    };
    for (ep, failed) in tasks.iter_mut() {
        *failed = recent.iter().any(|(_, r)| r.episode == *ep && rejected(r));
    }
    let fails = records
        .iter()
        .filter(|(t, r)| week_of(*t) == week && r.cost_class == "included")
        .filter(|(_, r)| rejected(r) || r.outcome.as_ref().is_some_and(|o| o.limit))
        .count();
    let last: Vec<&(String, bool)> = tasks.iter().rev().take(5).collect();
    NudgeFacts {
        would_upgrade: tasks.len(),
        fails,
        last_failed: last.iter().filter(|(_, f)| *f).count(),
        last_of: last.len(),
    }
}

/// Where the nudge stands right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NudgeGate {
    /// A turn or episode is running.
    pub in_task: bool,
    pub quiet_hours: bool,
    /// The P2 card throttle has no room.
    pub throttled: bool,
}

/// The nudge may show: its thresholds hold, nothing is running, not in quiet
/// hours or under the throttle, and not shown or muted in the last 30 days.
pub fn nudge_due(f: &NudgeFacts, notes: &BudgetNotes, gate: NudgeGate, now_ms: u64) -> bool {
    if gate.in_task || gate.quiet_hours || gate.throttled {
        return false;
    }
    if now_ms < notes.nudge_muted_until_ms
        || (notes.nudge_shown_ms > 0
            && now_ms.saturating_sub(notes.nudge_shown_ms) < NUDGE_EVERY_MS)
    {
        return false;
    }
    f.would_upgrade >= NUDGE_MIN_TASKS && f.fails >= NUDGE_MIN_FAILS
}

/// The nudge card's words. It names SuperGrok Heavy only when your plan is a
/// smaller one GrokHub knows.
pub fn nudge_text(f: &NudgeFacts, tier: Option<&str>) -> String {
    let plan = match tier {
        Some(t) if !t.to_ascii_lowercase().contains("heavy") => "SuperGrok Heavy includes",
        _ => "A bigger Grok plan includes",
    };
    let lead = if f.last_of > 0 && f.last_failed > 0 {
        format!(
            "{} of your last {} big tasks failed the check on your plan's models.",
            f.last_failed, f.last_of
        )
    } else {
        format!(
            "Your plan's models failed the check or hit the usage limit {} times this week.",
            f.fails
        )
    };
    format!("{lead} {plan} more capacity for this kind of work. Want details?")
}

/// "Want details": counts and where plans live. GrokHub opens nothing and
/// buys nothing; plans are changed on grok.com by you.
pub fn nudge_details(f: &NudgeFacts) -> String {
    format!(
        "In the last 7 days, {} tasks would have used a model outside your plan, and {} checks failed or hit the usage limit this week. Plans and their limits are on grok.com, under your account. {product} doesn't change plans or buy anything.",
        f.would_upgrade, f.fails, product = nyx_core::brand::product_name()
    )
}

/// Route records from the model-call log, `(ts_ms, record)`, oldest first.
pub fn read_records(config_dir: &Path) -> Vec<(u64, RouteRecord)> {
    route_records(config_dir, BUDGET_SCAN_LINES)
}

type WeekCache = Option<((PathBuf, u64), Week)>;
static WEEK: Mutex<WeekCache> = Mutex::new(None);

/// This week's spend, re-read at most every [`BUDGET_EVERY_MS`].
pub fn load_week(config_dir: &Path, reg: &Registry, now_ms: u64) -> Week {
    let slot = now_ms / BUDGET_EVERY_MS;
    let key = (config_dir.to_path_buf(), slot);
    if let Some((k, w)) = WEEK.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if *k == key {
            return w.clone();
        }
    }
    // Read without the lock: a send never waits on the cabin's own budget tick.
    let calls: Vec<CallCost> = with_route_records(config_dir, BUDGET_SCAN_LINES, |records| {
        records.map(|(t, r)| call_cost(*t, r, reg)).collect()
    });
    let w = tally(&calls, now_ms);
    *WEEK.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, w.clone()));
    w
}

/// Clears the cached weekly spend snapshot (for tests).
#[allow(dead_code)]
pub fn forget_week() {
    *WEEK.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::log::{RouteOutcome, RouteTokens};

    /// Monday 2026-10-05 00:00 UTC.
    const MON: u64 = 20_731 * DAY_MS;

    fn cost(day: u64, usd: f64, background: bool) -> CallCost {
        CallCost {
            ts_ms: MON + day * DAY_MS + 1_000,
            usd,
            background,
            limit: false,
        }
    }

    #[test]
    fn weeks_start_on_monday_and_spend_sums_per_day_and_week() {
        assert_eq!(week_of(MON), week_of(MON + 6 * DAY_MS + DAY_MS - 1));
        assert_eq!(week_of(MON) + 1, week_of(MON + WEEK_MS));
        assert_eq!(
            week_of(MON - 1) + 1,
            week_of(MON),
            "Sunday night is last week"
        );
        let calls = [
            cost(0, 1.0, false),
            cost(0, 0.5, true),
            cost(3, 2.0, false),
            cost(7, 9.0, false),
        ];
        let w = tally(&calls, MON + 4 * DAY_MS);
        assert_eq!(
            (w.spent_usd, w.background_usd, w.by_day.len()),
            (3.5, 0.5, 2)
        );
        assert_eq!(w.by_day[&(MON / DAY_MS)], 1.5);
        assert!(!w.limit_hit);
    }

    #[test]
    fn legacy_budget_notes_with_eighty_and_go_on_week_load_cleanly() {
        let dir =
            std::env::temp_dir().join(format!("nyx-budget-notes-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(
            notes_path(&dir),
            r#"{"eighty_week":42,"go_on_week":43,"nudge_shown_ms":1234,"nudge_muted_until_ms":5678}"#,
        )
        .unwrap();
        let notes = BudgetNotes::load(&dir);
        assert_eq!(
            notes,
            BudgetNotes {
                nudge_shown_ms: 1234,
                nudge_muted_until_ms: 5678,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn rec(episode: &str, rules: &[&str], verify: Option<&str>, limit: bool) -> RouteRecord {
        RouteRecord {
            episode: episode.into(),
            class: "code:multi-file".into(),
            rule_ids: rules.iter().map(|s| s.to_string()).collect(),
            cost_class: "included".into(),
            outcome: Some(RouteOutcome {
                ok: true,
                verify: verify.map(str::to_string),
                tokens: RouteTokens::default(),
                cost_usd: 0.0,
                limit,
                ..RouteOutcome::default()
            }),
            ..RouteRecord::default()
        }
    }

    fn week_of_tasks(fails: usize) -> Vec<(u64, RouteRecord)> {
        let mut out = Vec::new();
        for i in 0..5usize {
            let verify = (i < fails).then_some("reject");
            out.push((
                MON + i as u64 * DAY_MS,
                rec(&format!("ep{i}"), &["plan:would_pick"], verify, false),
            ));
        }
        out
    }

    #[test]
    fn the_nudge_needs_its_thresholds_never_runs_mid_task_and_shows_once_in_30_days() {
        let now = MON + 5 * DAY_MS;
        let gate = NudgeGate::default();
        let f = nudge_facts(&week_of_tasks(3), now);
        assert_eq!(
            f,
            NudgeFacts {
                would_upgrade: 5,
                fails: 3,
                last_failed: 3,
                last_of: 5
            }
        );
        let mut notes = BudgetNotes::default();
        assert!(nudge_due(&f, &notes, gate, now));
        assert_eq!(
            nudge_text(&f, Some("SuperGrok")),
            "3 of your last 5 big tasks failed the check on your plan's models. SuperGrok Heavy includes more capacity for this kind of work. Want details?"
        );
        assert!(nudge_text(&f, Some("SuperGrok Heavy")).contains("A bigger Grok plan includes"));
        // Thresholds: 4 tasks, or only 1 failure, is not enough.
        let four = nudge_facts(&week_of_tasks(3)[1..], now);
        assert!(!nudge_due(&four, &notes, gate, now));
        assert!(!nudge_due(
            &nudge_facts(&week_of_tasks(1), now),
            &notes,
            gate,
            now
        ));
        // A usage-limit hit counts as a failure too.
        let mut limits = week_of_tasks(1);
        limits.push((MON + DAY_MS, rec("ep9", &[], None, true)));
        assert_eq!(nudge_facts(&limits, now).fails, 2);
        // Never mid-task, in quiet hours or under the throttle.
        for g in [
            NudgeGate {
                in_task: true,
                ..gate
            },
            NudgeGate {
                quiet_hours: true,
                ..gate
            },
            NudgeGate {
                throttled: true,
                ..gate
            },
        ] {
            assert!(!nudge_due(&f, &notes, g, now), "{g:?}");
        }
        // Shown: not again for 30 days.
        notes.nudge_shown_ms = now;
        assert!(!nudge_due(&f, &notes, gate, now + NUDGE_EVERY_MS - 1));
        assert!(nudge_due(&f, &notes, gate, now + NUDGE_EVERY_MS));
        // "Not now" mutes it for 30 days.
        let muted = BudgetNotes {
            nudge_muted_until_ms: now + NUDGE_EVERY_MS,
            ..BudgetNotes::default()
        };
        assert!(!nudge_due(&f, &muted, gate, now + NUDGE_EVERY_MS - 1));
        assert!(nudge_due(&f, &muted, gate, now + NUDGE_EVERY_MS));
        // Old tasks fall out of the 7-day window.
        assert_eq!(
            nudge_facts(&week_of_tasks(3), now + 2 * WEEK_MS).would_upgrade,
            0
        );
    }

    #[test]
    fn a_record_without_a_reported_cost_is_priced_from_the_registry() {
        use nyx_core::model_registry::{Listing, ModelMeta, Prices, SourceKind};
        let mut reg = Registry::default();
        let meta = ModelMeta {
            id: "grok-4.7".into(),
            context_length: Some(1),
            prices: Prices {
                prompt: Some(20_000),
                cached: Some(5_000),
                completion: Some(100_000),
                ..Prices::default()
            },
            ..ModelMeta::default()
        };
        reg.apply_refresh(&[Listing::new(SourceKind::XaiApi, vec![meta])], &[], 1);
        let mut r = rec("e", &[], None, false);
        r.used.model = "grok-4.7".into();
        r.signals.origin = Some("automation".into());
        r.outcome.as_mut().unwrap().tokens = RouteTokens {
            input: 10_000,
            cached: 4_000,
            out: 500,
            reasoning: 500,
        };
        let c = call_cost(5, &r, &reg);
        let want = (6_000.0 * 20_000.0 + 4_000.0 * 5_000.0 + 1_000.0 * 100_000.0) / 1e8 / 100.0;
        assert_eq!((c.usd, c.background), (want, true));
        r.outcome.as_mut().unwrap().cost_usd = 0.25;
        assert_eq!(call_cost(5, &r, &reg).usd, 0.25);
    }

    #[test]
    fn grok5_cost_steps_up_at_256k_prompt_tokens() {
        let mut reg = Registry::default();
        reg.apply_refresh(
            &[nyx_core::model_registry::gb_listing(
                &["grok-5-beta".into()],
                None,
            )],
            &[],
            1,
        );
        let cost = |input: u64, cached: u64| {
            let mut r = rec("e", &[], None, false);
            r.used.model = "grok-5-beta".into();
            r.outcome.as_mut().unwrap().tokens = RouteTokens {
                input,
                cached,
                out: 6_000,
                reasoning: 4_000,
            };
            (call_cost(5, &r, &reg).usd * 1e6).round() / 1e6
        };
        // 150k x $2 + 100k x $0.20 + 10k x $6, per 1M.
        assert_eq!(cost(250_000, 100_000), 0.38);
        // 156k x $4 + 100k x $0.40 + 10k x $12, per 1M.
        assert_eq!(cost(256_000, 100_000), 0.784);
    }

    #[test]
    fn call_cost_uses_long_context_rates_past_threshold() {
        use nyx_core::model_registry::{Listing, ModelMeta, Prices, SourceKind};
        let mut reg = Registry::default();
        let meta = ModelMeta {
            id: "grok-4.7".into(),
            context_length: Some(1_000_000),
            prices: Prices {
                prompt: Some(20_000),
                cached: Some(5_000),
                completion: Some(100_000),
                long_context_threshold: Some(200_000),
                prompt_long: Some(40_000),
                completion_long: Some(200_000),
                ..Prices::default()
            },
            ..ModelMeta::default()
        };
        reg.apply_refresh(&[Listing::new(SourceKind::XaiApi, vec![meta])], &[], 1);
        let mut r = rec("e", &[], None, false);
        r.used.model = "grok-4.7".into();
        r.outcome.as_mut().unwrap().tokens = RouteTokens {
            input: 250_000,
            cached: 200_000,
            out: 1_000,
            reasoning: 0,
        };
        let c = call_cost(5, &r, &reg);
        let want = (50_000.0 * 40_000.0 + 200_000.0 * 10_000.0 + 1_000.0 * 200_000.0) / 1e8 / 100.0;
        assert!((c.usd - want).abs() < 1e-12, "got {} want {}", c.usd, want);
    }
}
