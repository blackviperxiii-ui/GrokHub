//! Playbook injection / outcome logging and local mismatch review.
//!
//! Stores no prompt text, playbook body, or todo text — only hashed ids,
//! enums, origins, fit flags, and outcome kinds. Surfaces a bounded top-N
//! mismatch summary for developer review (not Chat, not notifications).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use super::events::{
    self, EventContext, EventKind, EventOrigin, EventRecord, EventStore, OutcomeKind, StoredEvent,
    LaneTag, Surface,
};

/// Last injected playbook per conversation (for append-only outcomes).
fn last_inject() -> &'static Mutex<HashMap<String, (String, String)>> {
    static LAST: OnceLock<Mutex<HashMap<String, (String, String)>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Remember the playbook just injected for `conversation_id`.
pub fn remember_session(conversation_id: &str, playbook_id_hash: &str, playbook_name: &str) {
    if conversation_id.is_empty() || playbook_id_hash.is_empty() {
        return;
    }
    if let Ok(mut g) = last_inject().lock() {
        g.insert(
            conversation_id.to_string(),
            (playbook_id_hash.to_string(), playbook_name.to_string()),
        );
    }
}

/// Clear remembered injects (Forget / tests).
pub fn forget_sessions() {
    if let Ok(mut g) = last_inject().lock() {
        g.clear();
    }
}

/// Log an outcome for the last playbook injected in this conversation.
pub fn log_outcome_for_session(conversation_id: &str, outcome: PlaybookRunOutcome, now_ms: u64) {
    if conversation_id.is_empty() {
        return;
    }
    let Some((pb_hash, _)) = last_inject()
        .lock()
        .ok()
        .and_then(|g| g.get(conversation_id).cloned())
    else {
        return;
    };
    let run = hash_run_id(conversation_id);
    log_outcome(&run, &pb_hash, outcome, now_ms);
}

/// Default top-N rows in the mismatch summary.
pub const MISMATCH_TOP_N: usize = 20;

/// Outcome recorded for an injected playbook (append-only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybookRunOutcome {
    Completed,
    Abandoned,
    UserCorrection,
    Canceled,
    Unknown,
}

impl PlaybookRunOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Abandoned => "abandoned",
            Self::UserCorrection => "user_correction",
            Self::Canceled => "canceled",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_mismatch_signal(self) -> bool {
        matches!(
            self,
            Self::Abandoned | Self::UserCorrection | Self::Canceled
        )
    }
}

/// One injection record (no free text).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybookInjected {
    pub playbook_id_hash: String,
    pub playbook_name: String,
    pub intent: String,
    pub domain: String,
    pub origin: String,
    pub fit_matched: bool,
    pub run_id_hash: String,
    pub suspected_mismatch: bool,
}

/// Aggregate row for the mismatch review UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MismatchRow {
    pub playbook_name: String,
    pub playbook_id_hash: String,
    pub intent: String,
    pub injected: u32,
    pub completed: u32,
    pub abandoned_or_corrected: u32,
    pub mismatch_rate: f64,
}

/// Review payload with empty/loaded semantics for the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MismatchSummary {
    pub rows: Vec<MismatchRow>,
    pub total: usize,
    pub has_more: bool,
}

/// Hash a playbook id (custom user ids included) with the device salt.
pub fn hash_playbook_id(id: &str) -> String {
    events::hash_subject("playbook", id)
}

/// Hash a run / conversation id for correlation.
pub fn hash_run_id(run: &str) -> String {
    events::hash_subject("ep", run)
}

/// Append a `playbook_select` event. Never stores prompt or playbook body.
pub fn log_injected(rec: &PlaybookInjected, now_ms: u64) {
    if !events::started() {
        return;
    }
    let ctx = EventContext::from_live(Surface::Chat, LaneTag::Plan, now_ms);
    let value = if rec.fit_matched { 1.0 } else { 0.0 };
    let weight = if rec.suspected_mismatch { 1.0 } else { 0.0 };
    // Pack intent/domain/origin/name into subject-adjacent fields safely:
    // subject stays the playbook hash; correlation carries run hash; context
    // JSON-free string uses only enums and a short name (≤ 64 chars).
    let name = sanitize_name(&rec.playbook_name);
    let meta = format!(
        "intent={};domain={};origin={};name={};fit={};mismatch={}",
        sanitize_enum(&rec.intent),
        sanitize_enum(&rec.domain),
        sanitize_enum(&rec.origin),
        name,
        u8::from(rec.fit_matched),
        u8::from(rec.suspected_mismatch),
    );
    events::record_event(EventRecord {
        at_ms: now_ms,
        kind: EventKind::PlaybookSelect,
        subject: rec.playbook_id_hash.clone(),
        context: ctx,
        origin: parse_origin(&rec.origin),
        correlation_id: Some(format!("pb:{}:{}", rec.run_id_hash, rec.playbook_id_hash)),
        value,
        outcome: None,
        outcome_kind: Some(OutcomeKind::Censored),
        weight,
        dedupe_key: Some(format!(
            "playbook:{}:{}:{}",
            rec.run_id_hash, rec.playbook_id_hash, meta
        )),
    });
}

/// Append a playbook outcome (history is append-only).
pub fn log_outcome(
    run_id_hash: &str,
    playbook_id_hash: &str,
    outcome: PlaybookRunOutcome,
    now_ms: u64,
) {
    if !events::started() {
        return;
    }
    let ctx = EventContext::from_live(Surface::Chat, LaneTag::Plan, now_ms);
    let mismatch = outcome.is_mismatch_signal();
    events::record_event(EventRecord {
        at_ms: now_ms,
        kind: EventKind::PlaybookOutcome,
        subject: playbook_id_hash.to_string(),
        context: ctx,
        origin: EventOrigin::UserTyped,
        correlation_id: Some(format!("pb:{}:{}", run_id_hash, playbook_id_hash)),
        value: match outcome {
            PlaybookRunOutcome::Completed => 1.0,
            PlaybookRunOutcome::Unknown => 0.5,
            _ => 0.0,
        },
        outcome: match outcome {
            PlaybookRunOutcome::Completed => Some(true),
            PlaybookRunOutcome::Unknown => None,
            _ => Some(false),
        },
        outcome_kind: Some(match outcome {
            PlaybookRunOutcome::Completed => OutcomeKind::Implicit,
            PlaybookRunOutcome::UserCorrection => OutcomeKind::Explicit,
            PlaybookRunOutcome::Unknown => OutcomeKind::Censored,
            _ => OutcomeKind::Implicit,
        }),
        weight: if mismatch { 1.0 } else { 0.0 },
        dedupe_key: Some(format!(
            "playbook-out:{}:{}:{}:{}",
            run_id_hash,
            playbook_id_hash,
            outcome.as_str(),
            now_ms
        )),
    });
}

fn sanitize_enum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect()
}

fn sanitize_name(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect::<String>()
        .replace(';', ",")
}

fn parse_origin(s: &str) -> EventOrigin {
    match s {
        "user_typed" => EventOrigin::UserTyped,
        "chip" => EventOrigin::Chip,
        "card" => EventOrigin::Card,
        "automation" => EventOrigin::Automation,
        "nyx_generated" => EventOrigin::NyxGenerated,
        _ => EventOrigin::System,
    }
}

#[derive(Default)]
struct Agg {
    name: String,
    intent: String,
    injected: u32,
    completed: u32,
    bad: u32,
    mismatch_flags: u32,
}

/// Build a mismatch summary from stored events under `config_dir`.
pub fn summarize(config_dir: &Path, limit: usize) -> Result<MismatchSummary, String> {
    let store = EventStore::open(config_dir)?;
    let events = store.events()?;
    Ok(summarize_events(&events, limit))
}

/// Pure summary over already-loaded events (tests + in-process).
pub fn summarize_events(events: &[StoredEvent], limit: usize) -> MismatchSummary {
    let mut by_pb: BTreeMap<String, Agg> = BTreeMap::new();
    for ev in events {
        match ev.kind.as_str() {
            "playbook_select" => {
                let a = by_pb.entry(ev.subject.clone()).or_default();
                a.injected = a.injected.saturating_add(1);
                if ev.weight > 0.0 {
                    a.mismatch_flags = a.mismatch_flags.saturating_add(1);
                }
                if let Some(meta) = ev.dedupe_key.as_deref().and_then(parse_meta_from_dedupe) {
                    if a.name.is_empty() {
                        a.name = meta.name;
                    }
                    if a.intent.is_empty() {
                        a.intent = meta.intent;
                    }
                }
            }
            "playbook_outcome" => {
                let a = by_pb.entry(ev.subject.clone()).or_default();
                if ev.outcome == Some(true) {
                    a.completed = a.completed.saturating_add(1);
                } else if ev.outcome == Some(false) || ev.weight > 0.0 {
                    a.bad = a.bad.saturating_add(1);
                }
            }
            _ => {}
        }
    }
    let mut rows: Vec<MismatchRow> = by_pb
        .into_iter()
        .map(|(id, a)| {
            let denom = a.injected.max(1) as f64;
            let mismatches = a.bad.max(a.mismatch_flags);
            MismatchRow {
                playbook_name: if a.name.is_empty() {
                    id.clone()
                } else {
                    a.name
                },
                playbook_id_hash: id,
                intent: a.intent,
                injected: a.injected,
                completed: a.completed,
                abandoned_or_corrected: a.bad,
                mismatch_rate: f64::from(mismatches) / denom,
            }
        })
        .filter(|r| r.abandoned_or_corrected > 0 || r.mismatch_rate > 0.0)
        .collect();
    rows.sort_by(|a, b| {
        b.abandoned_or_corrected
            .cmp(&a.abandoned_or_corrected)
            .then(
                b.mismatch_rate
                    .partial_cmp(&a.mismatch_rate)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.playbook_name.cmp(&b.playbook_name))
    });
    let total = rows.len();
    let lim = limit.max(1);
    let has_more = total > lim;
    rows.truncate(lim);
    MismatchSummary {
        rows,
        total,
        has_more,
    }
}

struct Meta {
    intent: String,
    name: String,
}

fn parse_meta_from_dedupe(dedupe: &str) -> Option<Meta> {
    // playbook:{run}:{pb}:intent=…;domain=…;origin=…;name=…;fit=…;mismatch=…
    let meta = dedupe.splitn(4, ':').nth(3)?;
    let mut intent = String::new();
    let mut name = String::new();
    for part in meta.split(';') {
        if let Some(v) = part.strip_prefix("intent=") {
            intent = v.to_string();
        } else if let Some(v) = part.strip_prefix("name=") {
            name = v.to_string();
        }
    }
    Some(Meta { intent, name })
}

/// Regression helper: scheduling intent + game-tuning playbook is a mismatch.
pub fn scheduling_vs_game_tuning_mismatch(intent: &str, domain: &str, playbook_domain: &str) -> bool {
    let scheduling = matches!(
        intent,
        "schedule" | "scheduling" | "plan_time" | "calendar"
    ) || intent.contains("schedul");
    let game = playbook_domain == "gaming"
        || playbook_domain == "game"
        || domain == "gaming"
        || playbook_domain.contains("game");
    scheduling && game
}

#[cfg(test)]
mod tests {
    use super::*;
    fn select_ev(subject: &str, mismatch: bool, intent: &str, name: &str) -> StoredEvent {
        StoredEvent {
            id: 1,
            at_ms: 1_000,
            kind: "playbook_select".into(),
            subject: subject.into(),
            context: String::new(),
            context_hash: 0,
            origin: "system".into(),
            correlation_id: Some(format!("pb:run:{subject}")),
            value: 1.0,
            outcome: None,
            outcome_kind: Some("censored".into()),
            weight: if mismatch { 1.0 } else { 0.0 },
            dedupe_key: Some(format!(
                "playbook:run:{subject}:intent={intent};domain=gaming;origin=system;name={name};fit=0;mismatch={}",
                u8::from(mismatch)
            )),
        }
    }

    fn outcome_ev(subject: &str, ok: bool) -> StoredEvent {
        StoredEvent {
            id: 2,
            at_ms: 2_000,
            kind: "playbook_outcome".into(),
            subject: subject.into(),
            context: String::new(),
            context_hash: 0,
            origin: "user_typed".into(),
            correlation_id: Some(format!("pb:run:{subject}")),
            value: if ok { 1.0 } else { 0.0 },
            outcome: Some(ok),
            outcome_kind: Some("implicit".into()),
            weight: if ok { 0.0 } else { 1.0 },
            dedupe_key: Some(format!("playbook-out:run:{subject}:x:2000")),
        }
    }

    #[test]
    fn scheduling_game_tuning_fixture_appears() {
        assert!(scheduling_vs_game_tuning_mismatch(
            "schedule",
            "personal",
            "gaming"
        ));
        let events = vec![
            select_ev("pbhash", true, "schedule", "Game Tuning"),
            outcome_ev("pbhash", false),
        ];
        let summary = summarize_events(&events, 20);
        assert_eq!(summary.rows.len(), 1);
        assert_eq!(summary.rows[0].playbook_name, "Game Tuning");
        assert!(summary.rows[0].mismatch_rate > 0.0);
        let blob = serde_json::to_string(&summary).unwrap();
        assert!(!blob.contains("Help me pick a night"));
        assert!(!blob.contains("todo"));
    }

    #[test]
    fn multiple_outcomes_append_and_sort_by_mismatch() {
        let events = vec![
            select_ev("a", true, "schedule", "A"),
            outcome_ev("a", false),
            outcome_ev("a", false),
            select_ev("b", false, "code", "B"),
            outcome_ev("b", true),
            select_ev("c", true, "schedule", "C"),
            outcome_ev("c", false),
        ];
        let summary = summarize_events(&events, 20);
        assert!(summary.rows[0].abandoned_or_corrected >= summary.rows[1].abandoned_or_corrected);
    }

    #[test]
    fn empty_summary_when_no_mismatches() {
        let events = vec![
            select_ev("x", false, "code", "Ok"),
            outcome_ev("x", true),
        ];
        let summary = summarize_events(&events, 20);
        assert!(summary.rows.is_empty());
        assert_eq!(summary.total, 0);
    }

    #[test]
    fn playbook_mismatch_log_is_events_only_not_a_router() {
        // Mismatch logging must never import or call the Auto Router / bandit.
        // Strip the test module so this file's own guard strings don't match.
        let src = include_str!("playbook_log.rs");
        let code = src.split("#[cfg(test)]").next().unwrap_or(src);
        for forbidden in [
            "nyx_agent::route",
            "bandit::",
            "Router::",
            "choose_planner",
            "note_switch",
            "route::",
        ] {
            assert!(
                !code.contains(forbidden),
                "playbook_log must stay log-only; found {forbidden}"
            );
        }
        assert!(scheduling_vs_game_tuning_mismatch(
            "schedule",
            "personal",
            "gaming"
        ));
    }
}
