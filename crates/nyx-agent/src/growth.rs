//! Bounded desktop-only view of the existing learning stores. This is a
//! projection, not a second log or a new source of learned facts.

use std::path::Path;

use nyx_core::anticipation::{self, ROUTINE_MIN};
use serde::{Deserialize, Serialize};

use crate::dialogue_reflect::{self, CandidateSourceKind};
use crate::harness::{self, ChangeKind, ChangeLedger, ChangeOp, Origin, UndoAsk};
use crate::personal_evolve::{SoulTarget, SOUL_LEDGER_ID};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Playbook,
    Soul,
    OpenLoop,
    Workflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Pin,
    Forget,
    Wrong,
    Undo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub why: String,
    pub at_ms: u64,
    pub actions: Vec<Action>,
    pub pinned: bool,
    pub diff: Vec<String>,
}

const DISPLAY_CAP: usize = 35;

fn bounded(value: &str) -> String {
    nyx_core::redact_secrets(value).chars().take(200).collect()
}

fn snapshot(config: &Path, hash: &str) -> Result<Vec<u8>, String> {
    if hash.is_empty() {
        return Ok(Vec::new());
    }
    harness::kept_bytes(config, ChangeKind::Snippet, SOUL_LEDGER_ID, hash)
}

fn diff(before: &[u8], after: &[u8]) -> Vec<String> {
    let before = String::from_utf8_lossy(before);
    let after = String::from_utf8_lossy(after);
    let count = |s: &str| {
        let mut bag = std::collections::HashMap::new();
        for line in s.lines().filter(|line| !line.trim().is_empty()) {
            *bag.entry(line.to_owned()).or_insert(0usize) += 1;
        }
        bag
    };
    let mut out = Vec::new();
    for (source, other, prefix) in [(&before, &after, "-"), (&after, &before, "+")] {
        let mut other = count(other);
        for line in source.lines().filter(|line| !line.trim().is_empty()) {
            if let Some(n) = other.get_mut(line).filter(|n| **n > 0) {
                *n -= 1;
            } else if out.len() < 8 {
                out.push(format!("{prefix} {}", bounded(line)));
            }
        }
    }
    out
}

/// Read-only: viewing Growth cannot re-ingest or recreate a forgotten event.
pub fn list(config: &Path, now: u64) -> Vec<Entry> {
    let store = dialogue_reflect::load_store(config);
    let active = dialogue_reflect::load_playbook_rules(config);
    let mut rows = Vec::new();
    for r in store
        .active_rules
        .iter()
        .filter(|r| active.contains(&r.rule))
    {
        let pinned = store.pinned_ids.contains(&r.id);
        let mut actions = vec![Action::Forget, Action::Wrong];
        if !pinned {
            actions.insert(0, Action::Pin);
        }
        let why = if !r.rationale.trim().is_empty() {
            bounded(&r.rationale)
        } else if r.source_kind == CandidateSourceKind::ExplicitCorrection {
            "Saved from an explicit correction.".into()
        } else {
            "A repeated reply pattern was promoted to the Playbook.".into()
        };
        rows.push(Entry {
            id: format!("playbook:{}", r.id),
            kind: Kind::Playbook,
            title: bounded(&r.rule),
            why,
            at_ms: r.promoted_at_ms,
            actions,
            pinned,
            diff: Vec::new(),
        });
    }

    let ledger = ChangeLedger::load_kind(config, ChangeKind::Snippet);
    let open = ledger.open_self_change(SOUL_LEDGER_ID).map(|c| c.seq);
    for c in ledger
        .all()
        .iter()
        .rev()
        .filter(|c| {
            c.id == SOUL_LEDGER_ID
                && c.origin == Origin::SelfManage
                && matches!(c.op, ChangeOp::Create | ChangeOp::Modify)
        })
        .take(8)
    {
        let diff = match (
            snapshot(config, &c.before_hash),
            snapshot(config, &c.after_hash),
        ) {
            (Ok(before), Ok(after)) => diff(&before, &after),
            _ => Vec::new(),
        };
        let undone = ledger.all().iter().any(|line| line.undoes == Some(c.seq));
        let mut why = if c.reason.is_empty() {
            "Updated after repeated tone evidence.".into()
        } else {
            bounded(&c.reason)
        };
        if undone {
            why.push_str(" (Undone.)");
        }
        rows.push(Entry {
            id: format!("soul:{}", c.seq),
            kind: Kind::Soul,
            title: "How Nyx responds".into(),
            why,
            at_ms: c.at,
            actions: if open == Some(c.seq) {
                vec![Action::Undo]
            } else {
                Vec::new()
            },
            pinned: false,
            diff,
        });
    }

    let anticipated = anticipation::load(config);
    for l in anticipated
        .loops
        .iter()
        .filter(|l| anticipation::is_loop_visible(&anticipated, l, now))
    {
        rows.push(Entry {
            id: format!("loop:{}", l.key),
            kind: Kind::OpenLoop,
            title: bounded(l.display_text()),
            why: "A recent conversation left this open.".into(),
            at_ms: l.opened_ms,
            actions: vec![Action::Wrong],
            pinned: l.pinned,
            diff: Vec::new(),
        });
    }
    for w in anticipated
        .workflows
        .iter()
        .filter(|w| w.count >= ROUTINE_MIN)
    {
        rows.push(Entry {
            id: anticipation::workflow_growth_key(&w.trigger, &w.next_step),
            kind: Kind::Workflow,
            title: format!("{} → {}", bounded(&w.trigger), bounded(&w.next_step)),
            why: "Reflection noticed this recurring next step.".into(),
            at_ms: w.last_ms,
            actions: vec![Action::Wrong],
            pinned: false,
            diff: Vec::new(),
        });
    }
    rows.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.id.cmp(&b.id)));
    rows.truncate(DISPLAY_CAP);
    rows
}

/// Revalidate an item against its real store instead of trusting a row from
/// an old renderer snapshot. No action can create an arbitrary path or rule.
pub fn act(config: &Path, id: &str, action: Action, ask: UndoAsk) -> Result<(), String> {
    let row = list(config, nyx_core::now_ms())
        .into_iter()
        .find(|e| e.id == id && e.actions.contains(&action))
        .ok_or("That Growth item has changed. Refresh and try again.")?;
    match (row.kind, action) {
        (Kind::Playbook, Action::Pin) => dialogue_reflect::growth_rule_action(
            config,
            id.strip_prefix("playbook:").ok_or("Invalid rule id.")?,
            "pin",
        ),
        (Kind::Playbook, Action::Forget) => dialogue_reflect::growth_rule_action(
            config,
            id.strip_prefix("playbook:").ok_or("Invalid rule id.")?,
            "forget",
        ),
        (Kind::Playbook, Action::Wrong) => dialogue_reflect::growth_rule_action(
            config,
            id.strip_prefix("playbook:").ok_or("Invalid rule id.")?,
            "wrong",
        ),
        (Kind::OpenLoop | Kind::Workflow, Action::Wrong) => {
            anticipation::reject_growth_item(config, id)
        }
        (Kind::Soul, Action::Undo) => {
            let seq = id
                .strip_prefix("soul:")
                .ok_or("Invalid SOUL revision.")?
                .parse::<u64>()
                .map_err(|e| e.to_string())?;
            let ledger = ChangeLedger::load_kind(config, ChangeKind::Snippet);
            let row = ledger
                .open_self_change(SOUL_LEDGER_ID)
                .filter(|c| c.seq == seq)
                .ok_or("A newer tone & style update took its place.")?;
            let before = if row.before_hash.is_empty() {
                None
            } else {
                Some(snapshot(config, &row.before_hash)?)
            };
            let target = SoulTarget { config_dir: config };
            harness::undo_change_at(config, &target, seq, ask, |current| {
                if current.as_deref().map(harness::content_hash).as_deref()
                    != Some(row.after_hash.as_str())
                {
                    return Err(
                        "How Nyx responds was edited after this change; open Personal to review it.".into(),
                    );
                }
                Ok(before)
            })?
            .ok_or("A newer tone & style update took its place.")?;
            Ok(())
        }
        _ => Err("This action does not apply to that Growth item.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_only_displays_changed_lines_and_handles_duplicates() {
        assert_eq!(
            diff(b"Keep\nOld\nKeep", b"Keep\nNew"),
            ["- Old", "- Keep", "+ New"]
        );
    }

    fn test_config() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("learn")).unwrap();
        dir
    }

    #[test]
    fn playbook_pin_and_wrong_survive_reload_and_block_automatic_relearning() {
        use crate::dialogue_reflect::{
            apply_candidates, load_playbook_rules, PlaybookCandidateDraft,
        };
        let sandbox = test_config();
        let config = sandbox.path();
        let now = nyx_core::now_ms();
        let draft = PlaybookCandidateDraft {
            rule: "Keep replies concise.".into(),
            topic: "reply length".into(),
            source_kind: CandidateSourceKind::ExplicitCorrection,
            ..Default::default()
        };
        assert_eq!(
            apply_candidates(config, "session-a", std::slice::from_ref(&draft), now)
                .unwrap()
                .promoted
                .len(),
            1
        );
        let id = list(config, now)[0].id.clone();
        act(config, &id, Action::Pin, UndoAsk::from_click()).unwrap();
        assert!(list(config, now)[0].pinned);
        let conflicting = PlaybookCandidateDraft {
            rule: "Give detailed replies.".into(),
            ..draft.clone()
        };
        assert!(
            apply_candidates(config, "session-b", &[conflicting], now + 1)
                .unwrap()
                .promoted
                .is_empty()
        );
        assert_eq!(load_playbook_rules(config), ["Keep replies concise."]);
        act(config, &id, Action::Wrong, UndoAsk::from_click()).unwrap();
        assert!(load_playbook_rules(config).is_empty());
        assert!(apply_candidates(config, "session-c", &[draft], now + 2)
            .unwrap()
            .promoted
            .is_empty());
        assert!(list(config, now + 2).is_empty());
    }

    #[test]
    fn soul_undo_restores_exact_revision_but_never_overwrites_a_manual_edit() {
        use crate::harness::ChangeTarget;
        let sandbox = test_config();
        let config = sandbox.path();
        let target = SoulTarget { config_dir: config };
        target.put(Some(b"Before\n")).unwrap();
        harness::record_change(config, &target, Origin::SelfManage, "Test why", || {
            target.put(Some(b"After\n"))
        })
        .unwrap();
        let row = list(config, nyx_core::now_ms())
            .into_iter()
            .find(|r| r.kind == Kind::Soul)
            .unwrap();
        assert_eq!(row.title, "How Nyx responds");
        assert_eq!(row.diff, ["- Before", "+ After"]);
        target.put(Some(b"User edit\n")).unwrap();
        assert_eq!(
            act(config, &row.id, Action::Undo, UndoAsk::from_click()).unwrap_err(),
            "How Nyx responds was edited after this change; open Personal to review it."
        );
        assert_eq!(target.read().unwrap().unwrap(), b"User edit\n");
        target.put(Some(b"After\n")).unwrap();
        act(config, &row.id, Action::Undo, UndoAsk::from_click()).unwrap();
        assert_eq!(target.read().unwrap().unwrap(), b"Before\n");
        assert!(act(config, &row.id, Action::Undo, UndoAsk::from_click()).is_err());
    }

    #[test]
    fn paused_or_forgotten_personal_slots_are_not_overwritten_or_revived() {
        use nyx_core::amr::{upsert_personal_slot, AmrStore, PersonalGroup, SlotUpsert};
        let sandbox = test_config();
        let store = AmrStore::at(sandbox.path().join("amr"));
        store.init().unwrap();
        let now = nyx_core::now_ms();
        let write = |text| {
            upsert_personal_slot(
                &store,
                PersonalGroup::About,
                "work-summary",
                text,
                0.8,
                "dialogue reflection",
                now,
            )
            .unwrap()
        };
        let SlotUpsert::Applied { id } = write("Original Personal summary") else {
            panic!("slot not created");
        };
        store.set_paused(&id, true).unwrap();
        assert_eq!(
            write("Do not overwrite the paused summary"),
            SlotUpsert::SkippedProtected { id: id.clone() }
        );
        assert!(store.live_node(&id).unwrap().body.contains("Original"));
        store.forget(&id).unwrap();
        assert_eq!(
            write("Do not restore the forgotten summary"),
            SlotUpsert::SkippedProtected { id: id.clone() }
        );
        assert!(store.is_forgotten(&id));
    }

    #[test]
    fn wrong_open_loop_persists_and_cannot_be_replayed() {
        let sandbox = test_config();
        let dir = sandbox.path();
        let now = nyx_core::now_ms();
        let input = [anticipation::LoopDraft {
            key: "check-task".into(),
            summary: "Check task".into(),
            status: "open".into(),
            ..Default::default()
        }];
        anticipation::update_store(dir, |s| {
            anticipation::ingest(s, &input, &[], now);
            Ok(())
        })
        .unwrap();
        assert_eq!(list(dir, now)[0].title, "Check task");
        anticipation::reject_growth_item(dir, "loop:check-task").unwrap();
        anticipation::update_store(dir, |s| {
            anticipation::ingest(s, &input, &[], now + 10);
            Ok(())
        })
        .unwrap();
        assert!(list(dir, now + 10).is_empty());
    }
}
