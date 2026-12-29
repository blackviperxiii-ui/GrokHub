//! The Slicer tab's side of the live setup it shares with Print Lab Chat. The
//! setup itself and its rules are [`nyx_core::print3d::session`]. Every change,
//! from here or from the AI, reaches the window as one event.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nyx_core::print3d::profiles::{SettingKey, SettingValue};
use nyx_core::print3d::safety::{Finding, Rule};
use nyx_core::print3d::session::{self, RevertTo, Selection, SlicerSessionState};
use serde::Serialize;
use tauri::State;

use super::{library, require_print_lab};
use crate::{off_main, ShellState};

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
}

fn reply(state: SlicerSessionState) -> SessionReply {
    SessionReply {
        state,
        notes: Vec::new(),
        warnings: Vec::new(),
    }
}

fn sync(config: &Path, selection: Selection) -> Result<SessionReply, String> {
    let (notes, _) = session::with(config, |session, registry| {
        session.select(registry, selection)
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
    let (warnings, state) =
        session::with(config, |session, registry| session.edit(registry, edits))?;
    Ok(SessionReply {
        warnings,
        ..reply(state)
    })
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
    state: State<'_, ShellState>,
    edits: BTreeMap<SettingKey, Option<SettingValue>>,
) -> Result<SessionReply, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || edit(&dir, edits)).await?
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
        session::with(&dir, |session, registry| session.fix(registry, rule))
            .map(|(_, state)| reply(state))
    })
    .await?
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
