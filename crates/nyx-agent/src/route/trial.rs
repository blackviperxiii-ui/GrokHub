//! Failover step 9, the router's side of a new model's two-week tryout
//! ([`nyx_core::model_registry::probation`] keeps the tally and the
//! rules). A model's evidence is the turns it takes; nothing here asks one
//! for an answer. Each registry refresh:
//!
//! - reads the learner's steps for how each tryout model's checked
//!   answers compare with its peers' in the same classes ([`quality_of`]);
//! - judges every tryout (graduate, fail, retry two weeks on) and logs
//!   any model whose announced expiry is now inside the scorer's stop
//!   window.
//!
//! The canary itself — 5% of low-risk, non-sensitive, ordinary turns that
//! hand a tryout model a real tiny or short turn — is the scorer's
//! ([`super::score::order`]); [`CANARY`] is its draw's name.

use std::collections::BTreeMap;
use std::path::Path;

use nyx_core::model_registry::probation::{Quality, Stage};
use nyx_core::model_registry::quota::utc_day_key;
use nyx_core::model_registry::{Registry, RegistryEvent};
use nyx_core::outcome::read_outcomes;

use super::tune::{Step, CANARY_MIN_N, CARD_MIN_N, DAY_MS};

/// The canary draw's name ([`super::tune::in_canary`]): one episode in
/// twenty that is eligible lands a tryout model up front.
pub const CANARY: &str = "probation";
/// How far a tryout model's checked-answer pass rate may sit under its
/// peers' before it counts as worse, in points: the tuner's own
/// margin once there are canary-sized numbers, a wider one before.
pub const QUALITY_MARGIN_PTS: f64 = 2.0;
pub const QUALITY_MARGIN_WIDE_PTS: f64 = 5.0;
/// The scorer's expiry stop window, in days.
pub const EXPIRY_STOP_DAYS: u64 = 14;

/// Checked answers (a VerifyGate pass or reject, or a task outcome) and
/// how many passed, as a percent.
fn pass_rate<'a>(steps: impl Iterator<Item = &'a Step>) -> (u32, f64) {
    let judged: Vec<bool> = steps.filter_map(|s| s.pass).collect();
    let n = judged.len() as u32;
    let pct = if n == 0 {
        0.0
    } else {
        judged.iter().filter(|p| **p).count() as f64 * 100.0 / f64::from(n)
    };
    (n, pct)
}

/// How `model`'s checked answers since its tryout began compare with its
/// peers' — every other model's in the classes it served, over the same
/// span. Too few checked answers on either side says nothing.
pub fn quality_of(steps: &[Step], model: &str, since_ms: u64) -> Quality {
    let window = steps.iter().filter(|s| s.at >= since_ms);
    let mine: Vec<&Step> = window.clone().filter(|s| s.model == model).collect();
    let (n, pct) = pass_rate(mine.iter().copied());
    if n < CARD_MIN_N {
        return Quality::Unknown;
    }
    let classes: Vec<&str> = mine
        .iter()
        .filter(|s| s.pass.is_some())
        .map(|s| s.class.as_str())
        .collect();
    let (peer_n, peer_pct) =
        pass_rate(window.filter(|s| s.model != model && classes.contains(&s.class.as_str())));
    if peer_n < CARD_MIN_N {
        return Quality::Unknown;
    }
    let margin = if n >= CANARY_MIN_N {
        QUALITY_MARGIN_PTS
    } else {
        QUALITY_MARGIN_WIDE_PTS
    };
    if peer_pct - pct > margin {
        Quality::Fell
    } else {
        Quality::Held
    }
}

/// The learner's word on every model on tryout.
fn trial_quality(config_dir: &Path, reg: &Registry, now_ms: u64) -> BTreeMap<String, Quality> {
    let on_trial: Vec<(&String, u64)> = reg
        .models
        .iter()
        .filter_map(|(id, r)| {
            r.probation
                .as_ref()
                .filter(|p| p.stage == Stage::Trial)
                .map(|p| (id, p.since_ms))
        })
        .collect();
    if on_trial.is_empty() {
        return BTreeMap::new();
    }
    let log = super::learn::steps_from(
        &super::log::route_records(config_dir, super::learn::TUNE_SCAN_LINES),
        &read_outcomes(config_dir),
        reg,
        now_ms,
    );
    on_trial
        .into_iter()
        .map(|(id, since)| (id.clone(), quality_of(&log.steps, id, since)))
        .collect()
}

/// Judge every tryout and log close expiries. The events, for spans.
pub fn judge(config_dir: &Path, reg: &mut Registry, now_ms: u64) -> Vec<RegistryEvent> {
    let quality = trial_quality(config_dir, reg, now_ms);
    let mut events = reg.judge_probation(
        &|id: &str| quality.get(id).copied().unwrap_or_default(),
        now_ms,
    );
    events.extend(reg.note_expiring(&utc_day_key(now_ms + EXPIRY_STOP_DAYS * DAY_MS)));
    events
}

#[cfg(test)]
mod tests {
    use super::super::tune::Arm;
    use super::*;

    fn step(model: &str, class: &str, at: u64, pass: Option<bool>) -> Step {
        Step {
            at,
            class: class.into(),
            model: model.into(),
            arm: Arm::Live,
            pass,
            ..Step::default()
        }
    }

    fn many(model: &str, class: &str, ok: usize, bad: usize, at: u64) -> Vec<Step> {
        (0..ok)
            .map(|_| step(model, class, at, Some(true)))
            .chain((0..bad).map(|_| step(model, class, at, Some(false))))
            .collect()
    }

    #[test]
    fn quality_compares_checked_answers_with_peers_in_the_same_classes() {
        let new = "openrouter/vendor/new";
        let mut steps = many("grok-4.3", "chat:default", 45, 5, 10);
        // Too few checked answers of its own: nothing to say.
        steps.extend(many(new, "chat:default", 10, 0, 10));
        assert_eq!(quality_of(&steps, new, 0), Quality::Unknown);
        // 20 checked, 85% against the peers' 90%: inside the wide margin.
        steps.extend(many(new, "chat:default", 7, 3, 10));
        assert_eq!(quality_of(&steps, new, 0), Quality::Held);
        // Unjudged steps count for nothing either way.
        steps.extend((0..40).map(|_| step(new, "chat:default", 10, None)));
        assert_eq!(quality_of(&steps, new, 0), Quality::Held);
        // 30 checked at 70%: worse than its peers by more than the margin.
        steps.extend(many(new, "chat:default", 4, 6, 10));
        assert_eq!(quality_of(&steps, new, 0), Quality::Fell);
        // Only steps since the tryout began count.
        assert_eq!(quality_of(&steps, new, 11), Quality::Unknown);
    }

    #[test]
    fn peers_are_only_the_classes_it_served() {
        let new = "openrouter/vendor/new";
        let mut steps = many(new, "chat:default", 20, 0, 10);
        steps.extend(many("grok-4.3", "code:edit", 50, 0, 10));
        assert_eq!(quality_of(&steps, new, 0), Quality::Unknown);
        steps.extend(many("grok-4.3", "chat:default", 20, 0, 10));
        assert_eq!(quality_of(&steps, new, 0), Quality::Held);
    }

    #[test]
    fn unjudged_steps_do_not_pull_peer_classes() {
        let new = "openrouter/vendor/new";
        let mut steps = many(new, "chat:default", 16, 4, 10);
        steps.push(step(new, "code:edit", 10, None));
        steps.extend(many("grok-4.3", "chat:default", 16, 4, 10));
        steps.extend(many("grok-4.3", "code:edit", 49, 1, 10));
        assert_eq!(quality_of(&steps, new, 0), Quality::Held);
    }
}
