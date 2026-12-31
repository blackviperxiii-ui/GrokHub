//! The Slicer tab's side of the live setup it shares with Print Lab Chat. The
//! setup itself and its rules are [`nyx_core::print3d::session`]. Every change,
//! from here or from the AI, reaches the window as one event.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use nyx_agent::print_lab_autotune::{self, AutoTuneReviewResult, ReviewOutcomeStatus};
use nyx_agent::CancelToken;
use nyx_core::print3d::profiles::{SettingKey, SettingValue};
use nyx_core::print3d::recommend::Goal;
use nyx_core::print3d::safety::{Finding, Rule};
use nyx_core::print3d::session::{
    self, RevertTo, Selection, SlicerSessionState, TuneReply, TuneRequest,
};
use nyx_core::print_ledger;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use super::{library, require_print_lab};
use crate::{off_main, ShellState};

pub const AI_REVIEW_STATUS_EVENT: &str = "print-lab://ai-review-status";

/// Active AI review cancel tokens, at most one in flight per config folder.
fn active_reviews() -> &'static Mutex<HashMap<PathBuf, (u64, CancelToken)>> {
    static ACTIVE: OnceLock<Mutex<HashMap<PathBuf, (u64, CancelToken)>>> = OnceLock::new();
    ACTIVE.get_or_init(Default::default)
}

fn next_review_seq() -> u64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub(super) fn cancel_active_review(config: &Path) {
    let mut map = active_reviews().lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, token)) = map.remove(config) {
        token.cancel();
    }
}

fn replace_active_review(config: &Path, seq: u64, token: CancelToken) {
    let mut map = active_reviews().lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, prev)) = map.insert(config.to_path_buf(), (seq, token)) {
        prev.cancel();
    }
}

fn finish_active_review(config: &Path, seq: u64) {
    let mut map = active_reviews().lock().unwrap_or_else(|e| e.into_inner());
    if map.get(config).is_some_and(|(cur, _)| *cur == seq) {
        map.remove(config);
    }
}

/// The setup after a change, and what the change itself brought up.
#[derive(Debug, Serialize)]
pub struct SessionReply {
    state: SlicerSessionState,
    /// Settings a new printer couldn't keep.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
    /// What an edit made unsafe, each with its fix.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<Finding>,
    /// What Auto-Tune changed, and what it left as the person set it.
    #[serde(skip_serializing_if = "Option::is_none")]
    tuned: Option<TuneReply>,
}

/// Reply returned by `print_lab_session_ai_review`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiReviewReply {
    pub review: AutoTuneReviewResult,
    pub state: SlicerSessionState,
    /// True when the review was discarded because the session changed during inference.
    #[serde(default)]
    pub stale: bool,
}

/// Decision action payload for `print_lab_session_ai_review_decide`.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum AiReviewDecideRequest {
    #[serde(rename_all = "camelCase")]
    Apply {
        review_id: String,
        #[serde(default)]
        accepted_keys: Vec<SettingKey>,
        #[serde(default)]
        rejected_keys: Vec<SettingKey>,
        #[serde(default)]
        pin_keys: Vec<SettingKey>,
        #[serde(default)]
        unpin_keys: Vec<SettingKey>,
    },
    Undo {},
    RevertOne {
        key: SettingKey,
    },
    #[serde(rename_all = "camelCase")]
    Pin {
        key: SettingKey,
        value: SettingValue,
        #[serde(default)]
        review_id: Option<String>,
    },
    Unpin {
        key: SettingKey,
    },
}

/// Status update emitted while an AI review runs.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AiReviewStatusEvent {
    status: String,
}

fn reply(state: SlicerSessionState) -> SessionReply {
    SessionReply {
        state,
        notes: Vec::new(),
        warnings: Vec::new(),
        tuned: None,
    }
}

fn sync(config: &Path, selection: Selection) -> Result<SessionReply, String> {
    cancel_active_review(config);
    let ledger = print_ledger::load(config).unwrap_or_default();
    let (notes, _) = session::with(config, |session, registry| {
        let notes = session.select(registry, selection)?;
        session.remember(registry, &ledger);
        Ok(notes)
    })?;
    let state = session::measure(config, &|name| library::library_path(config, name))?;
    Ok(SessionReply {
        notes,
        ..reply(state)
    })
}

fn edit(
    config: &Path,
    edits: BTreeMap<SettingKey, Option<SettingValue>>,
) -> Result<SessionReply, String> {
    cancel_active_review(config);
    let (warnings, state) = session::with(config, |session, registry| {
        if edits.len() == 1 {
            if let Some((&key, value)) = edits.first_key_value() {
                if session.is_pinned(key) {
                    session.pin(config, registry, key, value.clone())?;
                    return Ok(Vec::new());
                }
            }
        }
        session.edit(registry, edits)
    })?;
    Ok(SessionReply {
        warnings,
        ..reply(state)
    })
}

/// Measure what is on the plate and put the rules settings for `goal` in. What
/// the person set stays.
pub(super) fn tune(config: &Path, goal: Goal) -> Result<SessionReply, String> {
    cancel_active_review(config);
    session::measure(config, &|name| library::library_path(config, name))?;
    let request = TuneRequest {
        goal: Some(goal),
        ..TuneRequest::default()
    };
    let (tuned, state) = session::tune(config, request)?;
    Ok(SessionReply {
        tuned: Some(tuned),
        ..reply(state)
    })
}

fn run_ai_review(
    config: &Path,
    goal: Goal,
    intent: Option<String>,
    on_status: &dyn Fn(&str),
) -> Result<AiReviewReply, String> {
    let seq = next_review_seq();
    let cancel = CancelToken::new();
    replace_active_review(config, seq, cancel.clone());
    let ledger = print_ledger::load(config).unwrap_or_default();
    let (ctx, _) = session::with(config, |session, registry| {
        session.remember(registry, &ledger);
        session.build_ai_review_context(registry, goal, intent.as_deref())
    })?;

    // Inference runs with NO session lock held.
    let xai_client = crate::model_client_for_review(config);
    let result = print_lab_autotune::run_live_review(
        config,
        &ctx,
        xai_client
            .as_ref()
            .map(|c| c as &dyn nyx_agent::ModelClient),
        &cancel,
        on_status,
    );
    finish_active_review(config, seq);

    let (stale, state) = session::with(config, |session, _| {
        if cancel.is_cancelled() {
            return Ok(true);
        }
        if matches!(
            result.status,
            ReviewOutcomeStatus::Proposals
                | ReviewOutcomeStatus::LooksGood
                | ReviewOutcomeStatus::AllDropped
        ) {
            let source = result
                .model_source
                .unwrap_or(nyx_core::print3d::ai_review::ReviewModelSource::Local);
            let verdict = result
                .verdict
                .unwrap_or(nyx_core::print3d::ai_review::ReviewVerdict::LooksGood);
            let staged = session.stage_ai_review(
                result.review_id.clone(),
                &result.fingerprint,
                source,
                verdict,
                result.proposals.clone(),
                result.dropped.clone(),
                result.adjusted.clone(),
                goal,
                ctx.intent.clone(),
            );
            Ok(!staged)
        } else {
            Ok(false)
        }
    })?;
    Ok(AiReviewReply {
        review: result,
        state,
        stale,
    })
}

fn decide_ai_review(config: &Path, req: AiReviewDecideRequest) -> Result<SessionReply, String> {
    let now_ms = nyx_core::now_ms();
    match req {
        AiReviewDecideRequest::Apply {
            review_id,
            accepted_keys,
            rejected_keys,
            pin_keys,
            unpin_keys,
        } => {
            let ((tuned, decisions, saved_pins, removed_pins, printer_and_model), state) =
                session::with(config, |session, registry| {
                    let printer_and_model = (
                        session.stable_printer_id().to_string(),
                        session.active_model_name().unwrap_or_default().to_string(),
                    );
                    let (reply, decisions, saved_pins, removed_pins, _conflicts) = session
                        .apply_ai_review_decisions(
                            registry,
                            &review_id,
                            &accepted_keys,
                            &rejected_keys,
                            &pin_keys,
                            &unpin_keys,
                            now_ms,
                        )?;
                    Ok((
                        reply,
                        decisions,
                        saved_pins,
                        removed_pins,
                        printer_and_model,
                    ))
                })?;
            let mut notes = Vec::new();
            if let Err(err) = print_ledger::record_ai_review_decisions(config, &decisions) {
                notes.push(format!("Review choices kept for this session ({err})."));
            }
            for pin in saved_pins {
                if let Err(err) = print_ledger::save_setting_pin(config, pin) {
                    notes.push(format!("Pin kept for this session ({err})."));
                }
            }
            for key in removed_pins {
                let _ = print_ledger::remove_setting_pin(
                    config,
                    &printer_and_model.0,
                    &printer_and_model.1,
                    key,
                );
            }
            Ok(SessionReply {
                state,
                notes,
                warnings: Vec::new(),
                tuned: Some(tuned),
            })
        }
        AiReviewDecideRequest::Undo {} => {
            let (undone_id, state) =
                session::with(config, |session, _| Ok(session.undo_ai_review()))?;
            if let Some(review_id) = undone_id {
                let _ = print_ledger::remove_review_pins(config, &review_id);
            }
            Ok(reply(state))
        }
        AiReviewDecideRequest::RevertOne { key } => {
            let (_, state) = session::with(config, |session, _| {
                session.revert_review_setting(key);
                Ok(())
            })?;
            Ok(reply(state))
        }
        AiReviewDecideRequest::Pin {
            key,
            value,
            review_id,
        } => {
            let (saved, state) = session::with(config, |session, registry| {
                session.set_pin(registry, key, Some(value), review_id, now_ms)
            })?;
            let mut notes = Vec::new();
            if let Some(pin) = saved {
                if let Err(err) = print_ledger::save_setting_pin(config, pin) {
                    notes.push(format!("Pin kept for this session ({err})."));
                }
            }
            Ok(SessionReply {
                notes,
                ..reply(state)
            })
        }
        AiReviewDecideRequest::Unpin { key } => {
            let (ids, state) = session::with(config, |session, registry| {
                session.set_pin(registry, key, None, None, now_ms)?;
                Ok((
                    session.stable_printer_id().to_string(),
                    session.active_model_name().unwrap_or_default().to_string(),
                ))
            })?;
            let _ = print_ledger::remove_setting_pin(config, &ids.0, &ids.1, key);
            Ok(reply(state))
        }
    }
}

/// What is picked on the Slicer tab: model, plate, printer, presets and slots.
#[tauri::command]
pub(crate) async fn print_lab_session_sync(
    state: State<'_, ShellState>,
    selection: Selection,
) -> Result<SessionReply, String> {
    require_print_lab()?;
    let dir: PathBuf = state.config_dir.clone();
    off_main(move || sync(&dir, selection)).await?
}

/// Settings the person changed. `null` lets go of one.
#[tauri::command]
pub(crate) async fn print_lab_session_edit(
    pin: Option<SettingKey>,
    state: State<'_, ShellState>,
    edits: BTreeMap<SettingKey, Option<SettingValue>>,
) -> Result<SessionReply, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || {
        if let Some(key) = pin {
            let value = edits.get(&key).ok_or("Missing pin value.")?.clone();
            return session::with(&dir, |session, registry| {
                session.pin(&dir, registry, key, value)
            })
            .map(|(_, state)| reply(state));
        }
        edit(&dir, edits)
    })
    .await?
}

/// Auto-Tune: the rules baseline profile for one goal.
#[tauri::command]
pub(crate) async fn print_lab_session_tune(
    state: State<'_, ShellState>,
    goal: Goal,
) -> Result<SessionReply, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || tune(&dir, goal)).await?
}

/// Run the local-first AI pre-slice review pass over the current rules baseline.
#[tauri::command]
pub(crate) async fn print_lab_session_ai_review(
    app: AppHandle,
    state: State<'_, ShellState>,
    goal: Goal,
    intent: Option<String>,
) -> Result<AiReviewReply, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || {
        run_ai_review(&dir, goal, intent, &|status| {
            let _ = app.emit(
                AI_REVIEW_STATUS_EVENT,
                AiReviewStatusEvent {
                    status: status.to_string(),
                },
            );
        })
    })
    .await?
}

/// Apply accepted/rejected/pinned AI review decisions, undo the last apply, or revert one setting.
#[tauri::command]
pub(crate) async fn print_lab_session_ai_review_decide(
    state: State<'_, ShellState>,
    decision: AiReviewDecideRequest,
) -> Result<SessionReply, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || decide_ai_review(&dir, decision)).await?
}

/// Cancel an in-flight AI pre-slice review and discard any staged proposals.
#[tauri::command]
pub(crate) async fn print_lab_session_ai_review_cancel(
    state: State<'_, ShellState>,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    let _ = off_main(move || {
        cancel_active_review(&dir);
        let _ = session::with(&dir, |session, _| {
            session.discard_staged_review();
            Ok(())
        });
    })
    .await;
    Ok(())
}

/// The Print Lab tab the person looks at.
#[tauri::command]
pub(crate) async fn print_lab_session_tab(
    state: State<'_, ShellState>,
    tab: String,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || {
        session::with(&dir, |session, _| {
            session.show_tab(tab);
            Ok(())
        })
        .map(|_| ())
    })
    .await?
}

/// The model picked while the Slicer tab is closed, so the chat tunes that one.
#[tauri::command]
pub(crate) async fn print_lab_session_model(
    state: State<'_, ShellState>,
    model: String,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || {
        cancel_active_review(&dir);
        session::with(&dir, |session, registry| {
            session.show_model(registry, model)
        })
        .map(|_| ())
    })
    .await?
}

/// Undo one setting, several, or without `keys` all of them.
#[tauri::command]
pub(crate) async fn print_lab_session_revert(
    state: State<'_, ShellState>,
    keys: Option<Vec<SettingKey>>,
    to: RevertTo,
) -> Result<SessionReply, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || {
        cancel_active_review(&dir);
        session::with(&dir, |session, _| {
            session.revert(keys.as_deref(), to);
            Ok(())
        })
        .map(|(_, state)| reply(state))
    })
    .await?
}

/// Make the change a warning suggests.
#[tauri::command]
pub(crate) async fn print_lab_session_fix(
    state: State<'_, ShellState>,
    rule: Rule,
) -> Result<SessionReply, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || {
        cancel_active_review(&dir);
        session::with(&dir, |session, registry| session.fix(registry, rule))
            .map(|(_, state)| reply(state))
    })
    .await?
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
