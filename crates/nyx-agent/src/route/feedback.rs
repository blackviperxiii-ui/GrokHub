//! Built-in routing feedback: record when Auto's pick was right or wrong and
//! nudge later attention (escalate bias per class). **No LLM** — pure local
//! weights from product signals (correction, repair failure, redo, success
//! after a cheap Stay).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use nyx_core::model_registry::store::{models_dir, read_json, write_json};
use nyx_core::outcome::{OutcomeResult, TaskOutcome, REASON_CORRECTION};

pub const FEEDBACK_FILE: &str = "attention_feedback.json";
pub const FEEDBACK_SCHEMA: u32 = 1;
/// Bias clamp: −2 (prefer stay) … +2 (prefer escalate).
pub const BIAS_MAX: i8 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassFeedback {
    /// Learned escalate preference for this class.
    #[serde(default)]
    pub escalate_bias: i8,
    /// Stay/DeEscalate followed by correction / failure / redo.
    #[serde(default)]
    pub under_care: u32,
    /// Escalate followed by clean success on a light ask (over-care signal).
    #[serde(default)]
    pub over_care: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackStore {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub classes: BTreeMap<String, ClassFeedback>,
    #[serde(default)]
    pub last_finished_at: u64,
    #[serde(default)]
    pub last_episode_ids: Vec<String>,
}

impl FeedbackStore {
    pub fn bias(&self, class: &str) -> i8 {
        self.classes
            .get(class)
            .map(|c| c.escalate_bias.clamp(-BIAS_MAX, BIAS_MAX))
            .unwrap_or(0)
    }

    /// Note a bad Stay/DeEscalate (user correction, failure, redo).
    pub fn note_under_care(&mut self, class: &str) {
        if class == "repair:diagnose" || class == "prepare:hard" {
            return;
        }
        let e = self.classes.entry(class.into()).or_default();
        e.under_care = e.under_care.saturating_add(1);
        e.escalate_bias = (e.escalate_bias + 1).clamp(-BIAS_MAX, BIAS_MAX);
    }

    /// Note an Escalate that looked unnecessary (clean success, light ask).
    pub fn note_over_care(&mut self, class: &str) {
        if class == "repair:diagnose" || class == "prepare:hard" {
            return;
        }
        let e = self.classes.entry(class.into()).or_default();
        e.over_care = e.over_care.saturating_add(1);
        e.escalate_bias = (e.escalate_bias - 1).clamp(-BIAS_MAX, BIAS_MAX);
    }
}

pub fn feedback_path(config_dir: &Path) -> std::path::PathBuf {
    models_dir(config_dir).join(FEEDBACK_FILE)
}

pub fn load(config_dir: &Path) -> FeedbackStore {
    let mut s: FeedbackStore = read_json(&feedback_path(config_dir)).unwrap_or_default();
    if s.schema == 0 {
        s.schema = FEEDBACK_SCHEMA;
    }
    s
}

pub fn save(config_dir: &Path, store: &FeedbackStore) {
    let _ = write_json(&feedback_path(config_dir), store);
}

/// Clear learned attention-feedback bias under `config_dir`.
pub fn forget_all(config_dir: &Path) -> Result<(), String> {
    let path = feedback_path(config_dir);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Fold recent outcomes into escalate bias. `attn_by_episode` maps episode id →
/// attention rule that fired (`attn:stay`, `attn:escalate:host`, …).
pub fn absorb_outcomes(
    store: &mut FeedbackStore,
    outcomes: &[TaskOutcome],
    attn_by_episode: &BTreeMap<String, String>,
    class_by_episode: &BTreeMap<String, String>,
    now_ms: u64,
) {
    let _ = now_ms;
    let mut max_ts = 0_u64;
    let mut max_ids: Vec<String> = Vec::new();
    for o in outcomes {
        if matches!(o.result, OutcomeResult::Pending) {
            continue;
        }
        let ep = if o.episode.is_empty() {
            o.task.as_str()
        } else {
            o.episode.as_str()
        };
        let event_ts = o.at.max(o.finished_at);
        if event_ts < store.last_finished_at
            || (event_ts == store.last_finished_at
                && store.last_episode_ids.iter().any(|id| id == ep))
        {
            continue;
        }
        if event_ts > max_ts {
            max_ts = event_ts;
            max_ids.clear();
            max_ids.push(ep.to_string());
        } else if event_ts == max_ts && !max_ids.iter().any(|id| id == ep) {
            max_ids.push(ep.to_string());
        }
        let key = if attn_by_episode.contains_key(ep) {
            Some(ep)
        } else if o.episode.is_empty() {
            o.task
                .match_indices(':')
                .map(|(at, _)| &o.task[..at])
                .find(|prefix| attn_by_episode.contains_key(*prefix))
        } else {
            None
        };
        let Some(key) = key else {
            continue;
        };
        let attn = &attn_by_episode[key];
        let class = class_by_episode
            .get(key)
            .map(String::as_str)
            .unwrap_or(o.task.as_str());
        let stayed = attn.starts_with("attn:stay") || attn.starts_with("attn:deescalate");
        let escalated = attn.starts_with("attn:escalate");
        let failed = matches!(o.result, OutcomeResult::Failure)
            || o.reasons
                .iter()
                .any(|r| r == REASON_CORRECTION || r == "redo");
        if stayed && failed {
            store.note_under_care(class);
        } else if escalated
            && matches!(o.result, OutcomeResult::Success)
            && !failed
            && o.reasons.iter().any(|r| r == "verify_ok" || r == "done")
        {
            store.note_over_care(class);
        }
    }
    if !max_ids.is_empty() {
        if max_ts > store.last_finished_at {
            store.last_finished_at = max_ts;
            store.last_episode_ids = max_ids;
        } else if max_ts == store.last_finished_at {
            for id in max_ids {
                if !store.last_episode_ids.contains(&id) {
                    store.last_episode_ids.push(id);
                }
            }
        }
    }
}

/// Hourly/tick path: load outcomes + route records' attention rules, update weights.
pub fn tick(
    config_dir: &Path,
    outcomes: &[TaskOutcome],
    attn_by_episode: &BTreeMap<String, String>,
    class_by_episode: &BTreeMap<String, String>,
    now_ms: u64,
) {
    let mut store = load(config_dir);
    absorb_outcomes(
        &mut store,
        outcomes,
        attn_by_episode,
        class_by_episode,
        now_ms,
    );
    store.schema = FEEDBACK_SCHEMA;
    save(config_dir, &store);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_care_raises_bias_and_repair_is_immune() {
        let mut s = FeedbackStore::default();
        s.note_under_care("chat:default");
        s.note_under_care("chat:default");
        assert_eq!(s.bias("chat:default"), 2);
        s.note_under_care("repair:diagnose");
        assert_eq!(s.bias("repair:diagnose"), 0);
        s.note_over_care("chat:default");
        assert_eq!(s.bias("chat:default"), 1);
    }

    #[test]
    fn absorb_outcomes_learns_from_correction_after_stay() {
        let mut s = FeedbackStore::default();
        let mut attn = BTreeMap::new();
        attn.insert("ep1".into(), "attn:stay".into());
        let mut classes = BTreeMap::new();
        classes.insert("ep1".into(), "chat:default".into());
        let o = TaskOutcome {
            episode: "ep1".into(),
            task: "chat:default".into(),
            result: OutcomeResult::Failure,
            reasons: vec![REASON_CORRECTION.into()],
            finished_at: 1,
            ..TaskOutcome::default()
        };
        absorb_outcomes(&mut s, &[o], &attn, &classes, 2);
        assert!(s.bias("chat:default") > 0);
        assert_eq!(s.classes["chat:default"].under_care, 1);
    }

    #[test]
    fn absorb_outcomes_skips_pending_and_replayed_outcomes() {
        let mut s = FeedbackStore::default();
        let mut attn = BTreeMap::new();
        attn.insert("ep-done".into(), "attn:stay".into());
        attn.insert("ep-pend".into(), "attn:stay".into());
        let mut classes = BTreeMap::new();
        classes.insert("ep-done".into(), "chat:default".into());
        classes.insert("ep-pend".into(), "chat:default".into());
        let done = TaskOutcome {
            episode: "ep-done".into(),
            task: "chat:default".into(),
            result: OutcomeResult::Failure,
            reasons: vec![REASON_CORRECTION.into()],
            finished_at: 100,
            ..TaskOutcome::default()
        };
        let pend = TaskOutcome {
            episode: "ep-pend".into(),
            task: "chat:default".into(),
            result: OutcomeResult::Pending,
            reasons: vec![REASON_CORRECTION.into()],
            finished_at: 200,
            ..TaskOutcome::default()
        };
        absorb_outcomes(&mut s, &[done.clone(), pend.clone()], &attn, &classes, 300);
        assert_eq!(s.classes["chat:default"].under_care, 1);
        assert_eq!(s.last_finished_at, 100);
        assert_eq!(s.last_episode_ids, vec!["ep-done".to_string()]);
        absorb_outcomes(&mut s, &[done, pend], &attn, &classes, 400);
        assert_eq!(s.classes["chat:default"].under_care, 1);
    }

    #[test]
    fn absorb_outcomes_learns_from_late_superseded_correction_and_task_prefix() {
        let mut s = FeedbackStore::default();
        let mut attn = BTreeMap::new();
        attn.insert("ep-1".into(), "attn:stay".into());
        attn.insert("ep-2".into(), "attn:stay".into());
        let mut classes = BTreeMap::new();
        classes.insert("ep-1".into(), "chat:default".into());
        classes.insert("ep-2".into(), "code:edit-small".into());

        // ep-1 starts Pending at t=100; ep-2 finishes at t=200 advancing the watermark.
        let ep1 = TaskOutcome::finished(
            "ep-1:1",
            "topic:wifi",
            &nyx_core::outcome::OutcomeSignals::default(),
            100,
        );
        let ep2 = TaskOutcome {
            episode: "ep-2".into(),
            task: "ep-2:1".into(),
            result: OutcomeResult::Success,
            reasons: vec!["verify_ok".into()],
            finished_at: 200,
            at: 200,
            ..TaskOutcome::default()
        };
        absorb_outcomes(&mut s, &[ep1.clone(), ep2.clone()], &attn, &classes, 250);
        assert_eq!(s.last_finished_at, 200);
        assert_eq!(s.bias("chat:default"), 0);

        // Late correction on ep-1 keeps finished_at=100 but sets at=300; empty episode resolves via task prefix.
        let ep1_corrected = ep1.superseded(REASON_CORRECTION, 300);
        absorb_outcomes(&mut s, &[ep1_corrected, ep2], &attn, &classes, 350);
        assert_eq!(s.classes["chat:default"].under_care, 1);
        assert_eq!(s.bias("chat:default"), 1);
        assert_eq!(s.last_finished_at, 300);
    }
}
