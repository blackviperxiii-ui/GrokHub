//! Settings -> Behavior: one-click Undo list for autonomous hard-class
//! action backups (`{config_dir}/backups/<action-id>/`).
//!
//! Uses `crate::off_main` so directory scanning and file restoration never run
//! synchronously on the Tauri main thread. Undo requires [`UndoAsk::from_click`]
//! from a pointer click in Settings.

use std::path::Path;

use grokhub_agent::harness::{list_backups, undo_backup, UndoAsk};
use serde::Serialize;
use tauri::State;

use crate::ShellState;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionBackupRow {
    pub action_id: String,
    pub created_ms: u64,
    pub class: String,
    pub strategy: String,
    pub strategy_label: String,
    pub tool: String,
    pub summary: String,
    pub total_bytes: u64,
    pub verified: bool,
    pub restored_ms: Option<u64>,
    pub target_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionBackupsAnswer {
    pub rows: Vec<ActionBackupRow>,
    pub status: String,
}

pub fn rows(config_dir: &Path) -> Vec<ActionBackupRow> {
    list_backups(config_dir)
        .into_iter()
        .map(|m| {
            let target_count = m.entries.len()
                + usize::from(m.git_backup.is_some())
                + usize::from(m.registry_backup.is_some())
                + usize::from(m.service_backup.is_some())
                + usize::from(m.driver_backup.is_some())
                + usize::from(m.restore_point.is_some());
            ActionBackupRow {
                action_id: m.action_id,
                created_ms: m.created_ms,
                class: m.class,
                strategy: m.strategy.as_str().to_string(),
                strategy_label: m.strategy.label().to_string(),
                tool: m.tool,
                summary: m.summary,
                total_bytes: m.total_bytes,
                verified: m.verified,
                restored_ms: m.restored_ms,
                target_count,
            }
        })
        .collect()
}

pub fn undo_and_refresh(config_dir: &Path, action_id: &str) -> ActionBackupsAnswer {
    let status = match undo_backup(config_dir, action_id, UndoAsk::from_click()) {
        Ok(res) => format!(
            "Restored {} ({} file{}, {} removed).",
            res.summary,
            res.restored_paths,
            if res.restored_paths == 1 { "" } else { "s" },
            res.removed_created
        ),
        Err(err) => err,
    };
    ActionBackupsAnswer {
        rows: rows(config_dir),
        status,
    }
}

#[tauri::command]
pub(crate) async fn list_action_backups(
    state: State<'_, ShellState>,
) -> Result<Vec<ActionBackupRow>, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || rows(&dir)).await
}

#[tauri::command]
pub(crate) async fn undo_action_backup(
    state: State<'_, ShellState>,
    action_id: String,
) -> Result<ActionBackupsAnswer, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || undo_and_refresh(&dir, &action_id)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use grokhub_agent::harness::{snapshot_paths, HardClass};

    #[test]
    fn list_and_undo_action_backup_restores_file() {
        let dir = std::env::temp_dir().join(format!("backups-cmd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let f = ws.join("sample.txt");
        std::fs::write(&f, b"hello backup").unwrap();

        let manifest = snapshot_paths(
            &dir,
            HardClass::Delete,
            "run_terminal_command",
            "Delete sample.txt",
            Some(&ws),
            std::slice::from_ref(&f),
            None,
        )
        .unwrap();
        std::fs::remove_file(&f).unwrap();

        let listed = rows(&dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].action_id, manifest.action_id);
        assert_eq!(listed[0].summary, "Delete sample.txt");
        assert!(listed[0].restored_ms.is_none());

        let answered = undo_and_refresh(&dir, &manifest.action_id);
        assert!(answered.status.contains("Restored"), "{}", answered.status);
        assert!(answered.rows[0].restored_ms.is_some());
        assert_eq!(std::fs::read(&f).unwrap(), b"hello backup");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
