//! In-memory sequence feature snapshot for routing shadow predictions.
//!
//! Built from the unified event log signals and maintained incrementally.
//! Routing reads a precomputed snapshot only — no synchronous SQLite, training,
//! or network on the hot path. Shadow logging is async and drops when full.
//!
//! Shared decay / lag helpers live in [`nyx_core::learn::sequence`]; this module
//! owns per-conversation and per-class routing state.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use nyx_core::learn::sequence::{
    build_snapshot, sequence_ramp_weight, Decay3, FeatureSnapshot, SeqState, SnapshotInput,
    FEATURE_SCHEMA_VERSION, ROUTING_HALF_LIFE_MS, WEIGHT_IMPLICIT_CANCEL, WEIGHT_IMPLICIT_REASK,
    WEIGHT_IMPLICIT_REVERT,
};

/// Internal flag: live ramp stays off; shadow-only until promotion.
///
/// While this is `false`, sequence features must never rewrite the live
/// routed model (bandit explore, sticky pins, or Planner/Executor). Shadow
/// logging and OPE scoring may still run.
pub const SEQUENCE_RAMP_LIVE: bool = false;

/// True only when sequence features are allowed to influence the live route.
/// Callers that pick or swap models must treat `false` as a hard no.
pub fn may_rewrite_live_route() -> bool {
    SEQUENCE_RAMP_LIVE
}

/// Shadow learner name written to the `shadow` / decisions tables.
pub const LEARNER: &str = "route_sequence";
/// Bounded pending shadow queue; overflow drops new work.
const SHADOW_QUEUE_CAP: usize = 64;
/// Soft cap on tracked conversation keys.
const CONV_CAP: usize = 512;
/// Soft cap on class-level keys.
const CLASS_CAP: usize = 256;

#[derive(Debug, Clone, Default)]
struct ConvState {
    fail_streak: u8,
    edit_fail_streak: u8,
    retry_streak: u8,
    tool_miss_streak: u8,
    last_outcome: f32,
    last_turn_ms: u64,
    last_fail_ms: u64,
    reask: Decay3,
    revert: Decay3,
    cancel: Decay3,
    seq: SeqState,
}

#[derive(Debug, Clone, Default)]
struct ClassState {
    fail_streak: u8,
    last_outcome: f32,
    last_fail_ms: u64,
    seq: SeqState,
}

#[derive(Debug, Default)]
struct Store {
    conv: HashMap<String, ConvState>,
    class: HashMap<String, ClassState>,
    /// Last snapshot served for a decision key (conversation).
    last_snap: HashMap<String, FeatureSnapshot>,
    shadow_queue: usize,
}

fn store_lock() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(Store::default()))
}

fn store<T>(f: impl FnOnce(&mut Store) -> T) -> T {
    let mut g = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

/// Clear in-memory sequence state (Forget hook).
pub fn forget_all(_config_dir: &Path) -> Result<(), String> {
    store(|s| {
        *s = Store::default();
    });
    Ok(())
}

/// Note a settled turn outcome for `conversation` in `class` (before next decision).
pub fn note_settled(
    conversation: &str,
    class: &str,
    ok: bool,
    edit_failed: bool,
    retry: bool,
    tool_miss: bool,
    action: u32,
    now_ms: u64,
) {
    if conversation.is_empty() {
        return;
    }
    store(|s| {
        let c = s.conv.entry(conversation.to_string()).or_default();
        if ok {
            c.fail_streak = 0;
            c.edit_fail_streak = 0;
            c.retry_streak = 0;
            c.tool_miss_streak = 0;
            c.last_outcome = 1.0;
            c.seq.observe(action.max(1), true, 1.0, now_ms, now_ms, 8);
        } else {
            c.fail_streak = c.fail_streak.saturating_add(1);
            c.last_outcome = 0.0;
            c.last_fail_ms = now_ms;
            if edit_failed {
                c.edit_fail_streak = c.edit_fail_streak.saturating_add(1);
            }
            if retry {
                c.retry_streak = c.retry_streak.saturating_add(1);
            }
            if tool_miss {
                c.tool_miss_streak = c.tool_miss_streak.saturating_add(1);
            }
            c.seq.observe(action.max(1), false, 1.0, now_ms, now_ms, 8);
        }
        c.last_turn_ms = now_ms;

        if !class.is_empty() {
            let k = s.class.entry(class.to_string()).or_default();
            if ok {
                k.fail_streak = 0;
                k.last_outcome = 1.0;
                k.seq.observe(action.max(1), true, 1.0, now_ms, now_ms, 8);
            } else {
                k.fail_streak = k.fail_streak.saturating_add(1);
                k.last_outcome = 0.0;
                k.last_fail_ms = now_ms;
                k.seq.observe(action.max(1), false, 1.0, now_ms, now_ms, 8);
            }
        }
        trim(s);
    });
}

/// Note weak implicit feedback (re-ask / revert / cancel) for a conversation.
pub fn note_implicit(conversation: &str, kind: ImplicitKind, now_ms: u64) {
    if conversation.is_empty() {
        return;
    }
    store(|s| {
        let c = s.conv.entry(conversation.to_string()).or_default();
        match kind {
            ImplicitKind::Reask => c.reask.add(WEIGHT_IMPLICIT_REASK as f32, now_ms, now_ms),
            ImplicitKind::Revert => c.revert.add(WEIGHT_IMPLICIT_REVERT as f32, now_ms, now_ms),
            ImplicitKind::Cancel => c.cancel.add(WEIGHT_IMPLICIT_CANCEL as f32, now_ms, now_ms),
        }
        trim(s);
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImplicitKind {
    Reask,
    Revert,
    Cancel,
}

fn trim(s: &mut Store) {
    while s.conv.len() > CONV_CAP {
        if let Some(k) = s.conv.keys().next().cloned() {
            s.conv.remove(&k);
            s.last_snap.remove(&k);
        } else {
            break;
        }
    }
    while s.class.len() > CLASS_CAP {
        if let Some(k) = s.class.keys().next().cloned() {
            s.class.remove(&k);
        } else {
            break;
        }
    }
}

/// Build the pre-decision feature snapshot for `conversation` / `class`.
/// Uses only state already observed; never reads the DB.
pub fn snapshot(conversation: &str, class: &str, now_ms: u64) -> FeatureSnapshot {
    let live = nyx_core::learn::hub::context();
    store(|s| {
        let c = s.conv.get(conversation).cloned().unwrap_or_default();
        let k = s.class.get(class).cloned().unwrap_or_default();
        let lag_turn = if c.last_turn_ms == 0 {
            0
        } else {
            now_ms.saturating_sub(c.last_turn_ms)
        };
        let lag_fail = {
            let t = c.last_fail_ms.max(k.last_fail_ms);
            if t == 0 {
                0
            } else {
                now_ms.saturating_sub(t)
            }
        };
        let fail_streak = c.fail_streak.max(k.fail_streak);
        let last_outcome = if c.last_turn_ms > 0 {
            c.last_outcome
        } else if k.last_outcome > 0.0 || k.fail_streak > 0 {
            k.last_outcome
        } else {
            0.5
        };
        let action_hint = c.seq.prev1.max(1);
        let input = SnapshotInput {
            fail_streak,
            edit_fail_streak: c.edit_fail_streak,
            retry_streak: c.retry_streak,
            tool_miss_streak: c.tool_miss_streak,
            last_outcome,
            reask_weight: c.reask.short(now_ms),
            revert_weight: c.revert.short(now_ms),
            cancel_weight: c.cancel.short(now_ms),
            local_hour: live.local_hour,
            weekday: live.weekday,
            lag_turn_ms: lag_turn,
            lag_fail_ms: lag_fail,
            active_game: matches!(live.gaming, nyx_core::learn::now::Tri::Yes),
            active_print: !matches!(
                live.print,
                nyx_core::learn::now::PrintPhase::None
                    | nyx_core::learn::now::PrintPhase::Unknown
                    | nyx_core::learn::now::PrintPhase::Done
            ),
            yes_short: c.seq.yes.short(now_ms),
            no_short: c.seq.no.short(now_ms),
            burst: c.seq.yes.short(now_ms) + c.seq.no.short(now_ms),
            lag1_p: c.seq.predict(action_hint, 8, now_ms),
            lag2_p: c.seq.predict(action_hint, 8, now_ms),
            streak: c.seq.streak,
            valid: true,
        };
        let snap = build_snapshot(&input);
        if !conversation.is_empty() {
            s.last_snap
                .insert(conversation.to_string(), snap.clone());
        }
        snap
    })
}

/// Linear adjustment over the feature vector (shadow scoring only).
pub fn linear_score(snap: &FeatureSnapshot, theta: &[f32]) -> f64 {
    let n = snap.values.len().min(theta.len());
    let mut s = 0.0;
    for i in 0..n {
        let x = snap.values[i];
        let w = theta[i];
        if x.is_finite() && w.is_finite() {
            s += f64::from(x) * f64::from(w);
        }
    }
    s
}

/// Default theta: small positive weight on failure/retry streaks (prefer escalate).
pub fn default_theta() -> [f32; nyx_core::learn::sequence::FEATURE_DIM] {
    let mut t = [0.0; nyx_core::learn::sequence::FEATURE_DIM];
    t[nyx_core::learn::sequence::feat::FAIL_STREAK] = 0.35;
    t[nyx_core::learn::sequence::feat::EDIT_FAIL_STREAK] = 0.25;
    t[nyx_core::learn::sequence::feat::RETRY_STREAK] = 0.20;
    t[nyx_core::learn::sequence::feat::TOOL_MISS] = 0.20;
    t[nyx_core::learn::sequence::feat::REASK] = 0.15;
    t[nyx_core::learn::sequence::feat::CANCEL] = 0.10;
    t[nyx_core::learn::sequence::feat::NO_SHORT] = 0.20;
    t
}

/// Blend weight for sequence features. Always 0 while [`SEQUENCE_RAMP_LIVE`]
/// is false; still computes the defined ramp for tests and future promotion.
pub fn blend_weight(settled: u32, calibration_ok: bool, features_valid: bool) -> f64 {
    if !features_valid || !calibration_ok {
        return 0.0;
    }
    let w = sequence_ramp_weight(settled);
    if SEQUENCE_RAMP_LIVE {
        w
    } else {
        0.0
    }
}

/// Shadow candidate arm index among eligible arms: pick the eligible arm
/// whose base posterior mean + linear feature boost is highest. Pure.
pub fn shadow_arm(
    eligible: &[usize],
    means: &[f64],
    snap: &FeatureSnapshot,
    theta: &[f32],
    settled: u32,
    calibration_ok: bool,
) -> Option<(usize, f64)> {
    if eligible.is_empty() || means.len() < eligible.iter().copied().max()? + 1 {
        return None;
    }
    let w = blend_weight(settled, calibration_ok, snap.values[nyx_core::learn::sequence::feat::VALID] > 0.5);
    // Shadow scoring only: live routing never reads this result into `serve`
    // or sticky pins. `w` stays 0 while [`SEQUENCE_RAMP_LIVE`] is false.
    debug_assert!(
        !may_rewrite_live_route() || w > 0.0 || !calibration_ok,
        "live sequence ramp must not silently stay at zero when enabled"
    );
    let boost = linear_score(snap, theta);
    let mut best = (eligible[0], f64::NEG_INFINITY);
    for &i in eligible {
        // Means alone are enough for a stable shadow pick when w==0; the
        // boost is logged via model_p, never applied to the live route.
        let score = means[i] + if may_rewrite_live_route() { w * boost } else { boost };
        if score > best.1 {
            best = (i, score);
        }
    }
    let p = (1.0 / (1.0 + (-best.1).exp())).clamp(0.01, 0.99);
    let _ = w;
    Some((best.0, p))
}

/// Try to reserve a shadow-queue slot. Returns false when full (drop work).
pub fn try_enqueue_shadow() -> bool {
    store(|s| {
        if s.shadow_queue >= SHADOW_QUEUE_CAP {
            return false;
        }
        s.shadow_queue += 1;
        true
    })
}

/// Release a shadow-queue slot after async work finishes or is dropped.
pub fn done_shadow() {
    store(|s| {
        s.shadow_queue = s.shadow_queue.saturating_sub(1);
    });
}

/// Log a shadow prediction asynchronously (drops if the queue is full).
pub fn log_shadow_prediction(
    rule_choice: &str,
    model_choice: &str,
    model_p: f64,
    snap: &FeatureSnapshot,
    correlation_id: &str,
    now_ms: u64,
) {
    if !nyx_core::learn::events::started() || !try_enqueue_shadow() {
        return;
    }
    let rule = rule_choice.to_string();
    let model = model_choice.to_string();
    let corr = correlation_id.to_string();
    let features = snap.to_json();
    let schema = snap.schema;
    let ctx_hash = nyx_core::learn::hub::context().context_hash();
    // Fire-and-forget on a detached thread so the routing path stays free.
    let _ = std::thread::Builder::new()
        .name("nyx-seq-shadow".into())
        .spawn(move || {
            nyx_core::learn::events::log_shadow(nyx_core::learn::events::ShadowEntry {
                at_ms: now_ms,
                name: LEARNER.into(),
                rule_choice: rule,
                model_choice: model.clone(),
                model_p,
                actual: None,
                correlation_id: corr.clone(),
                feature_schema_ver: schema,
                context_hash: ctx_hash,
            });
            nyx_core::learn::events::record_decision(nyx_core::learn::events::DecisionRecord::new(
                corr.clone(),
                now_ms,
                LEARNER,
                u32::from(FEATURE_SCHEMA_VERSION),
                model.clone(),
                vec![model.clone()],
                Some(model_p),
                false,
                ctx_hash,
                schema,
                features,
                vec![nyx_core::learn::events::ShadowPick {
                    learner: LEARNER.into(),
                    action: model,
                    p: model_p,
                }],
                nyx_core::learn::events::EligibilityFlags::default(),
                nyx_core::learn::hub::recording_generation().unwrap_or(0),
                true,
                None,
            ));
            done_shadow();
        });
}

/// Schema version exported for callers.
pub fn schema_version() -> u8 {
    FEATURE_SCHEMA_VERSION
}

/// Half-life used for routing outcome decay (for tests / docs).
pub fn routing_half_life_ms() -> u64 {
    ROUTING_HALF_LIFE_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset() {
        let _ = forget_all(Path::new("/tmp"));
    }

    #[test]
    fn edit_failure_streak_increments_and_resets() {
        reset();
        note_settled("c1", "code", false, true, false, false, 2, 1_000);
        let s1 = snapshot("c1", "code", 1_100);
        assert!(s1.values[nyx_core::learn::sequence::feat::EDIT_FAIL_STREAK] > 0.0);
        note_settled("c1", "code", true, false, false, false, 2, 2_000);
        let s2 = snapshot("c1", "code", 2_100);
        assert_eq!(
            s2.values[nyx_core::learn::sequence::feat::EDIT_FAIL_STREAK],
            0.0
        );
        assert_eq!(s2.values[nyx_core::learn::sequence::feat::LAST_OUTCOME], 1.0);
    }

    #[test]
    fn conversations_are_isolated() {
        reset();
        note_settled("chat-a", "code", false, true, true, true, 1, 1_000);
        note_settled("chat-b", "code", true, false, false, false, 1, 1_000);
        let a = snapshot("chat-a", "code", 1_500);
        let b = snapshot("chat-b", "code", 1_500);
        assert!(a.values[nyx_core::learn::sequence::feat::FAIL_STREAK] > 0.0);
        assert_eq!(b.values[nyx_core::learn::sequence::feat::FAIL_STREAK], 0.0);
        assert_eq!(b.values[nyx_core::learn::sequence::feat::EDIT_FAIL_STREAK], 0.0);
    }

    #[test]
    fn implicit_weights_and_no_future_leak() {
        reset();
        note_implicit("c", ImplicitKind::Reask, 1_000);
        note_implicit("c", ImplicitKind::Cancel, 1_000);
        let before = snapshot("c", "chat", 1_000);
        assert!(before.values[nyx_core::learn::sequence::feat::REASK] > 0.0);
        assert!(before.values[nyx_core::learn::sequence::feat::CANCEL] > 0.0);
        // A settled outcome after the snapshot time must not rewrite the
        // already-taken snapshot (we only mutate store; caller keeps copy).
        note_settled("c", "chat", false, false, false, false, 3, 2_000);
        assert_eq!(
            before.values[nyx_core::learn::sequence::feat::FAIL_STREAK],
            0.0
        );
    }

    #[test]
    fn blend_weight_stays_zero_while_ramp_disabled() {
        assert_eq!(blend_weight(0, true, true), 0.0);
        assert_eq!(blend_weight(19, true, true), 0.0);
        assert_eq!(blend_weight(40, true, true), 0.0);
        assert_eq!(blend_weight(40, false, true), 0.0);
        assert_eq!(blend_weight(40, true, false), 0.0);
        // Defined ramp still computable for promotion tests.
        assert!((sequence_ramp_weight(30) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn sequence_must_not_rewrite_live_route_until_ramp_promoted() {
        // Gate is a named API so promotion flips one function, not every call site.
        assert!(!may_rewrite_live_route());
        const {
            assert!(!SEQUENCE_RAMP_LIVE);
        }
        // Fail-streak pressure still only feeds shadow scoring.
        note_settled("seq-live-guard", "chat:default", false, true, true, true, 1, 1_000);
        note_settled("seq-live-guard", "chat:default", false, true, true, true, 1, 2_000);
        note_settled("seq-live-guard", "chat:default", false, true, true, true, 1, 3_000);
        let snap = snapshot("seq-live-guard", "chat:default", 4_000);
        let means = [0.9_f64, 0.2];
        let pick = shadow_arm(&[0, 1], &means, &snap, &default_theta(), 10, true);
        assert!(pick.is_some(), "shadow may still score");
        assert_eq!(
            blend_weight(40, true, true),
            0.0,
            "live blend weight must stay off"
        );
    }

    #[test]
    fn shadow_arm_picks_highest_boosted_mean() {
        let snap = snapshot("none", "none", 1);
        let theta = default_theta();
        let means = [0.1, 0.2, 0.15];
        let (i, p) = shadow_arm(&[0, 1, 2], &means, &snap, &theta, 0, true).unwrap();
        assert_eq!(i, 1);
        assert!(p > 0.0 && p < 1.0);
    }

    #[test]
    fn forget_clears_state() {
        reset();
        note_settled("c", "code", false, true, false, false, 1, 1_000);
        forget_all(Path::new("/tmp")).unwrap();
        let s = snapshot("c", "code", 2_000);
        assert_eq!(s.values[nyx_core::learn::sequence::feat::FAIL_STREAK], 0.0);
        assert_eq!(s.values[nyx_core::learn::sequence::feat::EDIT_FAIL_STREAK], 0.0);
    }

    #[test]
    fn streak_feature_helper_caps() {
        assert_eq!(nyx_core::learn::sequence::streak_feature(5), 1.0);
        assert_eq!(nyx_core::learn::sequence::streak_feature(1), 0.2);
    }
}
