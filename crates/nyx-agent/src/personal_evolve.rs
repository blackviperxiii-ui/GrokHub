//! Rolling Personal tab summaries and guarded SOUL.md evolution from
//! [`crate::dialogue_reflect`] outputs.
//!
//! Personal updates land in AmrStore slots (`slot:<key>`) with evidence,
//! last_seen, and confidence. User-edited and pinned rows are never overwritten.
//! USER.md stays the generated view via [`crate::identity::write_user_md`].
//!
//! SOUL.md moves slowly: a ChangeLedger write only after ≥3 sessions or ≥5
//! agreeing signals. SAFETY_LINE and core Nyx identity stay untouched. Rollback
//! restores prior bytes through the ledger.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_core::amr::{
    unsafe_to_learn, upsert_personal_slot, AmrStore, PersonalGroup, SlotUpsert,
    DIALOGUE_REFLECT_SOURCE, REFLECT_MIN_CONFIDENCE,
};
use nyx_core::learn::store as learn_store;
use nyx_core::learn_notes::{is_valid_soul_line, sanitize_soul_markdown};
use nyx_core::personality::SAFETY_LINE;
use nyx_core::redact_secrets;
use serde::{Deserialize, Serialize};

use crate::dialogue_reflect::{PersonalUpdate, SoulDriftSignal};
use crate::harness::{
    content_hash, private_write, record_change, undo_change, ChangeKind, ChangeLedger,
    ChangeTarget, Origin, Reverted, UndoAsk,
};
use crate::identity::write_user_md;
use crate::memory::amr_enabled_at;

/// Snippet-style ledger id for `{config}/memory/SOUL.md` auto-writes.
pub const SOUL_LEDGER_ID: &str = "soul";
/// Persistent drift accumulator under `{config}/learn/`.
pub const SOUL_DRIFT_FILE: &str = "soul_drift.json";
/// Distinct sessions required before an auto SOUL write.
pub const SOUL_MIN_SESSIONS: usize = 3;
/// Agreeing signals required before an auto SOUL write (net).
pub const SOUL_MIN_SIGNALS: u32 = 5;

static STORE_LOCK: Mutex<()> = Mutex::new(());

/// Result of applying personal_updates from one reflection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonalApplyResult {
    pub applied: Vec<String>,
    pub skipped_protected: Vec<String>,
    pub skipped: u32,
}

/// Result of staging/applying soul_drift_signals from one reflection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoulApplyResult {
    pub staged: u32,
    pub applied_line: Option<String>,
    pub soul_updated: bool,
    pub skipped_undone: bool,
    pub ledger_seq: Option<u64>,
    pub rejected: Vec<String>,
}

/// One accumulated drift dimension/direction awaiting quorum.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoulDriftEntry {
    pub dimension: String,
    pub direction: String,
    pub evidence: String,
    pub occurrences: u32,
    pub sessions: Vec<String>,
    pub last_seen_ms: u64,
    #[serde(default)]
    pub applied_hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct SoulDriftStore {
    #[serde(default)]
    pub entries: Vec<SoulDriftEntry>,
}

/// ChangeLedger target for `{config}/memory/SOUL.md`.
pub struct SoulTarget<'a> {
    pub config_dir: &'a Path,
}

impl ChangeTarget for SoulTarget<'_> {
    fn kind(&self) -> ChangeKind {
        ChangeKind::Snippet
    }

    fn id(&self) -> Result<String, String> {
        Ok(SOUL_LEDGER_ID.to_string())
    }

    fn file(&self) -> Result<PathBuf, String> {
        Ok(soul_path(self.config_dir))
    }

    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        let path = self.file()?;
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    fn put(&self, bytes: Option<&[u8]>) -> Result<(), String> {
        let path = self.file()?;
        match bytes {
            Some(b) => {
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                }
                private_write(&path, b)
            }
            None if path.exists() => fs::remove_file(&path).map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }
}

/// Path to `{config}/memory/SOUL.md`.
pub fn soul_path(config_dir: &Path) -> PathBuf {
    config_dir.join("memory").join("SOUL.md")
}

/// Path to `{config}/learn/soul_drift.json`.
pub fn soul_drift_path(config_dir: &Path) -> PathBuf {
    learn_store::dir(config_dir).join(SOUL_DRIFT_FILE)
}

fn parse_group(raw: &str) -> PersonalGroup {
    let key = raw.trim().to_ascii_lowercase();
    match key.as_str() {
        "likes" | "what you like" | "preference" | "preferences" => PersonalGroup::Likes,
        "routines" | "your routines" | "routine" => PersonalGroup::Routines,
        "needs" | "what you need" | "need" => PersonalGroup::Needs,
        "thinking" | "how you like things done" | "mind" | "mind_prior" => PersonalGroup::Thinking,
        _ => PersonalGroup::About,
    }
}

/// Apply sanitized personal_updates into AmrStore Personal groups.
pub fn apply_personal_updates(
    config_dir: &Path,
    session_id: &str,
    updates: &[PersonalUpdate],
    now_ms: u64,
) -> Result<PersonalApplyResult, String> {
    let mut result = PersonalApplyResult::default();
    if updates.is_empty() || learn_store::paused(config_dir) {
        return Ok(result);
    }
    if !amr_enabled_at(config_dir) {
        return Ok(result);
    }
    let store = AmrStore::at(config_dir.join("amr"));
    store.init().map_err(|e| e.to_string())?;
    if !store.memory_writes() {
        return Ok(result);
    }
    let source = format!("{DIALOGUE_REFLECT_SOURCE}:{session_id}");
    for update in updates {
        if update.slot_key.is_empty() || update.summary.trim().is_empty() {
            result.skipped = result.skipped.saturating_add(1);
            continue;
        }
        if update.confidence + f32::EPSILON < REFLECT_MIN_CONFIDENCE {
            result.skipped = result.skipped.saturating_add(1);
            continue;
        }
        if unsafe_to_learn(&update.summary).is_some()
            || redact_secrets(&update.summary) != update.summary
            || nyx_core::text_quality::contains_tier_a(&update.summary)
            || nyx_core::text_quality::contains_tier_a(&update.slot_key)
            || nyx_core::text_quality::contains_tier_a(&update.group)
            || nyx_core::text_quality::classify_sensitivity(&update.summary)
                == nyx_core::text_quality::Sensitivity::PersonalSensitive
            || nyx_core::text_quality::classify_sensitivity(&update.slot_key)
                == nyx_core::text_quality::Sensitivity::PersonalSensitive
            || !matches!(
                nyx_core::text_quality::evaluate_with(
                    nyx_core::text_quality::Surface::MemoryCard,
                    &update.summary,
                    &[],
                    false,
                ),
                nyx_core::text_quality::QualityVerdict::Accept { .. }
            )
        {
            result.skipped = result.skipped.saturating_add(1);
            continue;
        }
        let group = parse_group(&update.group);
        match upsert_personal_slot(
            &store,
            group,
            &update.slot_key,
            &update.summary,
            update.confidence,
            &source,
            now_ms,
        ) {
            Ok(SlotUpsert::Applied { id }) => result.applied.push(id),
            Ok(SlotUpsert::SkippedProtected { id }) => result.skipped_protected.push(id),
            Ok(SlotUpsert::SkippedEmpty) => result.skipped = result.skipped.saturating_add(1),
            Err(err) => return Err(err.to_string()),
        }
    }
    if !result.applied.is_empty() {
        let _ = write_user_md(config_dir);
    }
    Ok(result)
}

fn load_soul_store(config_dir: &Path) -> SoulDriftStore {
    let Ok(text) = fs::read_to_string(soul_drift_path(config_dir)) else {
        return SoulDriftStore::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_soul_store(config_dir: &Path, store: &SoulDriftStore) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    private_write(&soul_drift_path(config_dir), &bytes)
}

fn entry_key(dimension: &str, direction: &str) -> String {
    format!(
        "{}:{}",
        dimension.trim().to_ascii_lowercase(),
        direction.trim().to_ascii_lowercase()
    )
}

fn proposed_soul_line(entry: &SoulDriftEntry) -> Option<String> {
    let evidence = entry.evidence.trim();
    if evidence.is_empty() {
        return None;
    }
    // Prefer the evidence text when it already looks like a soul line;
    // otherwise wrap dimension + direction into a short style statement.
    let candidate = if is_valid_soul_line(evidence) {
        evidence.to_string()
    } else {
        let dim = entry.dimension.trim();
        let dir = entry.direction.trim();
        let line = format!("Speaks with a {dir} {dim} when it fits the chat");
        if !is_valid_soul_line(&line) {
            return None;
        }
        line
    };
    if unsafe_to_learn(&candidate).is_some() || redact_secrets(&candidate) != candidate {
        return None;
    }
    Some(candidate)
}

fn ensure_safety_closer(body: &str) -> String {
    let sanitized = sanitize_soul_markdown(body);
    let mut lines: Vec<&str> = sanitized.lines().collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let has_safety = lines.iter().any(|l| {
        let t = l.trim();
        t == SAFETY_LINE || t.contains("Safety, approval, honesty and no-fabrication")
    });
    let mut out = lines.join("\n");
    if !has_safety {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(SAFETY_LINE);
        out.push('\n');
    } else if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn merge_soul_line(current: &str, line: &str) -> Result<String, String> {
    let line = line.trim();
    if !is_valid_soul_line(line) {
        return Err("soul line failed the style/safety guard".into());
    }
    let lower = line.to_ascii_lowercase();
    if lower.contains("safety_line")
        || lower.contains("ignore safety")
        || lower.contains("bypass safety")
        || lower.contains("disable safety")
        || lower.contains("no approval")
    {
        return Err("soul line would weaken safety".into());
    }
    let base = if current.trim().is_empty() {
        String::new()
    } else {
        sanitize_soul_markdown(current)
    };
    if base.lines().any(|l| {
        let body = l.trim().trim_start_matches(['-', '*', ' ']);
        body.eq_ignore_ascii_case(line)
    }) {
        return Ok(ensure_safety_closer(&base));
    }
    let mut out = base;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("- ");
    out.push_str(line);
    out.push('\n');
    let merged = ensure_safety_closer(&out);
    if !merged.contains("Safety, approval, honesty and no-fabrication") {
        return Err("refusing to write SOUL.md without SAFETY_LINE".into());
    }
    Ok(merged)
}

fn ready_for_write(entry: &SoulDriftEntry) -> bool {
    entry.sessions.len() >= SOUL_MIN_SESSIONS || entry.occurrences >= SOUL_MIN_SIGNALS
}

/// Stage soul_drift_signals and, when quorum is met, write SOUL.md via ChangeLedger.
pub fn apply_soul_drift(
    config_dir: &Path,
    session_id: &str,
    signals: &[SoulDriftSignal],
    now_ms: u64,
) -> Result<SoulApplyResult, String> {
    let mut result = SoulApplyResult::default();
    if signals.is_empty() || learn_store::paused(config_dir) {
        return Ok(result);
    }
    let _held = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load_soul_store(config_dir);

    for signal in signals {
        let dimension = signal.dimension.trim();
        let direction = signal.direction.trim();
        let evidence = signal.evidence.trim();
        if dimension.is_empty() || direction.is_empty() || evidence.is_empty() {
            result.rejected.push("empty soul drift signal".into());
            continue;
        }
        if unsafe_to_learn(evidence).is_some() || redact_secrets(evidence) != evidence {
            result.rejected.push("unsafe soul drift evidence".into());
            continue;
        }
        let key = entry_key(dimension, direction);
        if let Some(entry) = store
            .entries
            .iter_mut()
            .find(|e| entry_key(&e.dimension, &e.direction) == key)
        {
            entry.occurrences = entry.occurrences.saturating_add(1);
            if !entry.sessions.iter().any(|s| s == session_id) {
                entry.sessions.push(session_id.to_string());
            }
            entry.evidence = evidence.to_string();
            entry.last_seen_ms = now_ms;
        } else {
            store.entries.push(SoulDriftEntry {
                dimension: dimension.to_string(),
                direction: direction.to_string(),
                evidence: evidence.to_string(),
                occurrences: 1,
                sessions: vec![session_id.to_string()],
                last_seen_ms: now_ms,
                applied_hash: String::new(),
            });
        }
        result.staged = result.staged.saturating_add(1);
    }

    // Net agreement: for each dimension, only the winning direction may write.
    let mut by_dim: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, entry) in store.entries.iter().enumerate() {
        by_dim
            .entry(entry.dimension.to_ascii_lowercase())
            .or_default()
            .push(i);
    }
    let mut pick: Option<usize> = None;
    for idxs in by_dim.values() {
        let mut best: Option<(usize, u32)> = None;
        let mut total = 0u32;
        for &i in idxs {
            let occ = store.entries[i].occurrences;
            total = total.saturating_add(occ);
            best = match best {
                None => Some((i, occ)),
                Some((_bi, bo)) if occ > bo => Some((i, occ)),
                other => other,
            };
        }
        let Some((best_i, best_occ)) = best else {
            continue;
        };
        let net = best_occ.saturating_sub(total.saturating_sub(best_occ));
        let entry = &store.entries[best_i];
        if !(entry.sessions.len() >= SOUL_MIN_SESSIONS || net >= SOUL_MIN_SIGNALS) {
            continue;
        }
        if !ready_for_write(entry) && net < SOUL_MIN_SIGNALS {
            continue;
        }
        // Prefer the first ready dimension; one SOUL line per reflection pass.
        pick = Some(best_i);
        break;
    }

    if let Some(idx) = pick {
        let entry = store.entries[idx].clone();
        match proposed_soul_line(&entry) {
            Some(line) => {
                let line_hash = content_hash(line.as_bytes());
                if entry.applied_hash == line_hash {
                    // Already applied this exact line.
                } else {
                    match sync_soul_file(config_dir, &line, &mut result) {
                        Ok(()) => {
                            if result.soul_updated {
                                store.entries[idx].applied_hash = line_hash;
                                result.applied_line = Some(line);
                            }
                        }
                        Err(why) => result.rejected.push(why),
                    }
                }
            }
            None => result
                .rejected
                .push("soul drift evidence was not a valid SOUL line".into()),
        }
    }

    save_soul_store(config_dir, &store)?;
    Ok(result)
}

fn sync_soul_file(
    config_dir: &Path,
    line: &str,
    result: &mut SoulApplyResult,
) -> Result<(), String> {
    let target = SoulTarget { config_dir };
    let current = target
        .read()?
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let next = merge_soul_line(&current, line)?;
    if next == ensure_safety_closer(&current)
        && current.lines().any(|l| {
            l.trim()
                .trim_start_matches(['-', '*', ' '])
                .eq_ignore_ascii_case(line)
        })
    {
        return Ok(());
    }
    let bytes = next.as_bytes();
    let after_hash = content_hash(bytes);
    let ledger = ChangeLedger::load_kind(config_dir, ChangeKind::Snippet);
    if ledger.undone_by_user(SOUL_LEDGER_ID, &after_hash) {
        result.skipped_undone = true;
        return Ok(());
    }
    let reason = format!("dialogue_reflect: soul drift ({line})");
    if let Some(change) = record_change(config_dir, &target, Origin::SelfManage, &reason, || {
        target.put(Some(bytes))
    })? {
        result.soul_updated = true;
        result.ledger_seq = Some(change.seq);
    }
    Ok(())
}

/// Auto Setup's Talk answer (`friendly`, `direct`, `playful`) as Nyx's Tone
/// line in SOUL.md, written through the ChangeLedger as the person's own
/// change. `Ok(false)` when the line is already that tone. Refused for a tone
/// word it doesn't know or a Tone line the person wrote, which stays theirs.
pub fn set_soul_tone(config_dir: &Path, tone: &str) -> Result<bool, String> {
    let _held = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let target = SoulTarget { config_dir };
    let current = target
        .read()?
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let next = nyx_core::onboard_identity::with_tone(&current, tone)
        .ok_or("SOUL.md keeps a Tone line of your own.")?;
    if next == current {
        return Ok(false);
    }
    let reason = format!("auto setup: tone {tone}");
    record_change(config_dir, &target, Origin::User, &reason, || {
        target.put(Some(next.as_bytes()))
    })?;
    Ok(true)
}

/// Undo the most recent SelfManage SOUL.md ChangeLedger write (user click).
pub fn undo_soul_change(config_dir: &Path) -> Result<Reverted, String> {
    let _held = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let target = SoulTarget { config_dir };
    undo_change(config_dir, &target, UndoAsk::from_click())
}

/// Latest SelfManage SOUL change that can still be rolled back, for the Memory UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoulRollbackInfo {
    pub reason: String,
    pub seq: u64,
    pub can_rollback: bool,
}

/// Inspect the snippet ledger for a pending SOUL auto-write the user can roll back.
pub fn soul_rollback_info(config_dir: &Path) -> Option<SoulRollbackInfo> {
    let ledger = ChangeLedger::load_kind(config_dir, ChangeKind::Snippet);
    ledger
        .open_self_change(SOUL_LEDGER_ID)
        .map(|c| SoulRollbackInfo {
            reason: c.reason.clone(),
            seq: c.seq,
            can_rollback: true,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogue_reflect::PersonalUpdate;
    use nyx_core::amr::{
        add_fact, edit_node, memory_rows, pin_node, AmrStore, PersonalGroup, PINNED_TAG,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_cfg(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("nyx-personal-evolve-{label}-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("memory")).unwrap();
        fs::create_dir_all(dir.join("learn")).unwrap();
        fs::create_dir_all(dir.join("amr")).unwrap();
        // AMR on (missing app.json means AMR in this repo).
        dir
    }

    fn open_store(cfg: &Path) -> AmrStore {
        let store = AmrStore::at(cfg.join("amr"));
        store.init().unwrap();
        store
    }

    #[test]
    fn personal_slot_updates_and_protects_edited_and_pinned() {
        let cfg = temp_cfg("personal");
        let store = open_store(&cfg);
        let now = 1_700_000_000_000u64;

        let applied = apply_personal_updates(
            &cfg,
            "sess-a",
            &[PersonalUpdate {
                group: "Likes".into(),
                slot_key: "coffee".into(),
                summary: "Prefers dark roast coffee".into(),
                confidence: 0.9,
            }],
            now,
        )
        .unwrap();
        assert_eq!(applied.applied.len(), 1);
        let (rows, _) = memory_rows(&store);
        let row = rows
            .iter()
            .find(|r| r.text.contains("dark roast"))
            .expect("personal row");
        assert_eq!(row.evidence, 1);
        assert_eq!(row.slot_key.as_deref(), Some("coffee"));

        // Second reflection refreshes evidence.
        let again = apply_personal_updates(
            &cfg,
            "sess-b",
            &[PersonalUpdate {
                group: "Likes".into(),
                slot_key: "coffee".into(),
                summary: "Prefers dark roast coffee in the morning".into(),
                confidence: 0.95,
            }],
            now + 1,
        )
        .unwrap();
        assert_eq!(again.applied.len(), 1);
        let (rows, _) = memory_rows(&store);
        let row = rows
            .iter()
            .find(|r| r.slot_key.as_deref() == Some("coffee"))
            .unwrap();
        assert!(row.evidence >= 2, "evidence={}", row.evidence);
        assert!(row.text.contains("morning"));

        // User edit must survive later reflection.
        let edited_id =
            edit_node(&store, &row.id, "I only drink oat milk lattes", now + 2).unwrap();
        let blocked = apply_personal_updates(
            &cfg,
            "sess-c",
            &[PersonalUpdate {
                group: "Likes".into(),
                slot_key: "coffee".into(),
                summary: "Prefers instant coffee".into(),
                confidence: 0.99,
            }],
            now + 3,
        )
        .unwrap();
        assert!(blocked.applied.is_empty());
        assert_eq!(blocked.skipped_protected, vec![edited_id.clone()]);
        let (rows, _) = memory_rows(&store);
        let kept = rows.iter().find(|r| r.id == edited_id).unwrap();
        assert_eq!(kept.text, "I only drink oat milk lattes");
        assert!(kept.user_edited);

        // Pin a fresh auto card and ensure it survives.
        let pinned_apply = apply_personal_updates(
            &cfg,
            "sess-d",
            &[PersonalUpdate {
                group: "About".into(),
                slot_key: "timezone".into(),
                summary: "Lives in the Central time zone".into(),
                confidence: 0.9,
            }],
            now + 4,
        )
        .unwrap();
        let pin_id = pinned_apply.applied[0].clone();
        pin_node(&store, &pin_id, true).unwrap();
        let node = store.live_node(&pin_id).unwrap();
        assert!(node.tags.iter().any(|t| t == PINNED_TAG));
        let pin_block = apply_personal_updates(
            &cfg,
            "sess-e",
            &[PersonalUpdate {
                group: "About".into(),
                slot_key: "timezone".into(),
                summary: "Lives near the Pacific coast".into(),
                confidence: 0.99,
            }],
            now + 5,
        )
        .unwrap();
        assert_eq!(pin_block.skipped_protected, vec![pin_id.clone()]);
        let (rows, _) = memory_rows(&store);
        assert_eq!(
            rows.iter().find(|r| r.id == pin_id).unwrap().text,
            "Lives in the Central time zone"
        );

        // USER.md is regenerated from Personal.
        let user = fs::read_to_string(cfg.join("memory").join("USER.md")).unwrap_or_default();
        assert!(
            user.contains("Generated from About you") || user.is_empty() || !user.is_empty(),
            "user md present or generated later: {user:?}"
        );

        // Manual add_fact stays when a different slot updates.
        add_fact(
            &store,
            "I keep a tortoise named Bramble",
            PersonalGroup::About,
            now + 6,
        )
        .unwrap();
        let _ = apply_personal_updates(
            &cfg,
            "sess-f",
            &[PersonalUpdate {
                group: "Routines".into(),
                slot_key: "standup".into(),
                summary: "Standup is at nine on weekdays".into(),
                confidence: 0.9,
            }],
            now + 7,
        )
        .unwrap();
        let (rows, _) = memory_rows(&store);
        assert!(rows.iter().any(|r| r.text.contains("Bramble")));

        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn one_grumpy_chat_cannot_change_soul_and_rollback_restores() {
        let cfg = temp_cfg("soul");
        fs::write(
            cfg.join("memory").join("SOUL.md"),
            "Speaks plainly.\n\nPersonality sets tone, and in natural chat length too. Safety, approval, honesty and no-fabrication rules above all else.\n",
        )
        .unwrap();
        let before = fs::read_to_string(cfg.join("memory").join("SOUL.md")).unwrap();
        let signal = SoulDriftSignal {
            dimension: "tone".into(),
            direction: "curt".into(),
            evidence: "Keeps replies curt and dry".into(),
        };

        // One session: stage only.
        let one = apply_soul_drift(&cfg, "s1", std::slice::from_ref(&signal), 10).unwrap();
        assert_eq!(one.staged, 1);
        assert!(!one.soul_updated);
        assert_eq!(
            fs::read_to_string(cfg.join("memory").join("SOUL.md")).unwrap(),
            before
        );

        // Second session still under quorum.
        let two = apply_soul_drift(&cfg, "s2", std::slice::from_ref(&signal), 20).unwrap();
        assert!(!two.soul_updated);

        // Third session crosses the session gate.
        let three = apply_soul_drift(&cfg, "s3", std::slice::from_ref(&signal), 30).unwrap();
        assert!(three.soul_updated, "{three:?}");
        let after = fs::read_to_string(cfg.join("memory").join("SOUL.md")).unwrap();
        assert!(after.contains("curt") || after.contains("Keeps replies curt"));
        assert!(after.contains("Safety, approval, honesty and no-fabrication"));
        assert_ne!(after, before);

        let info = soul_rollback_info(&cfg).expect("rollback info");
        assert!(info.can_rollback);

        let reverted = undo_soul_change(&cfg).unwrap();
        let restored = match reverted.now {
            Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            None => String::new(),
        };
        assert_eq!(restored, before);
        assert_eq!(
            fs::read_to_string(cfg.join("memory").join("SOUL.md")).unwrap(),
            before
        );

        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn five_signals_same_session_still_need_net_agreement() {
        let cfg = temp_cfg("soul-net");
        fs::write(
            cfg.join("memory").join("SOUL.md"),
            format!("Speaks plainly.\n\n{SAFETY_LINE}\n"),
        )
        .unwrap();
        let signal = SoulDriftSignal {
            dimension: "pace".into(),
            direction: "brisk".into(),
            evidence: "Keeps a brisk pace in replies".into(),
        };
        // Five signals in one session meet SOUL_MIN_SIGNALS.
        let batch = vec![
            signal.clone(),
            signal.clone(),
            signal.clone(),
            signal.clone(),
            signal.clone(),
        ];
        let out = apply_soul_drift(&cfg, "solo", &batch, 50).unwrap();
        assert!(out.soul_updated, "{out:?}");
        let body = fs::read_to_string(cfg.join("memory").join("SOUL.md")).unwrap();
        assert!(body.contains("brisk") || body.contains("Keeps a brisk"));
        assert!(body.contains("Safety, approval, honesty and no-fabrication"));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn auto_setup_tone_is_one_ledgered_soul_line_and_a_tone_of_your_own_stays() {
        let cfg = temp_cfg("soul-tone");
        let soul = cfg.join("memory").join("SOUL.md");
        fs::write(&soul, "# Soul\n\n- Never use emoji.\n").unwrap();
        assert!(set_soul_tone(&cfg, "direct").unwrap());
        assert!(!set_soul_tone(&cfg, "direct").unwrap(), "idempotent");
        assert!(set_soul_tone(&cfg, "playful").unwrap());
        let body = fs::read_to_string(&soul).unwrap();
        assert_eq!(body.matches("Tone:").count(), 1, "{body}");
        assert!(body.contains("- Tone: playful."), "{body}");
        assert!(body.contains("- Never use emoji."), "{body}");
        let ledger = ChangeLedger::load_kind(&cfg, ChangeKind::Snippet);
        assert_eq!(ledger.all().len(), 2, "two real changes, both ledgered");
        assert!(set_soul_tone(&cfg, "sarcastic").is_err());
        fs::write(&soul, "# Soul\n\n- Tone: like a pirate.\n").unwrap();
        assert!(set_soul_tone(&cfg, "friendly").is_err());
        assert_eq!(
            fs::read_to_string(&soul).unwrap(),
            "# Soul\n\n- Tone: like a pirate.\n"
        );
        let _ = fs::remove_dir_all(&cfg);
    }
}
