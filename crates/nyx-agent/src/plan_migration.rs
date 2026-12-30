//! One-time v2 migration of legacy session todo sidecars into versioned plans.

use std::path::{Path, PathBuf};

use nyx_core::wire::{PlanMeta, PlanOrigin, PlanState, PlanTrigger};

use crate::session_tools::{StoredPlan, PLAN_SIDECAR_VERSION};

const DONE_MARKER: &str = "plan-migration-v2.done";
const BACKUP_DIR: &str = "plan-migration-v2-backup";

/// Run migration once per data directory. Safe to call repeatedly.
pub fn migrate_sessions(sessions_dir: &Path) -> Result<(), String> {
    if !sessions_dir.is_dir() {
        return Ok(());
    }
    let done = sessions_dir.join(DONE_MARKER);
    if done.is_file() {
        // Drop previous backup set after a later successful start.
        let backup = sessions_dir.join(BACKUP_DIR);
        if backup.is_dir() {
            let _ = std::fs::remove_dir_all(&backup);
        }
        return Ok(());
    }
    let backup = sessions_dir.join(BACKUP_DIR);
    std::fs::create_dir_all(&backup).map_err(|e| e.to_string())?;

    let mut failed = false;
    for entry in std::fs::read_dir(sessions_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.ends_with(".todos.json") {
            continue;
        }
        if let Err(err) = migrate_one(&path, &backup) {
            eprintln!("plan migration skipped {name}: {err}");
            failed = true;
        }
    }
    if !failed {
        std::fs::write(&done, b"ok").map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn migrate_one(path: &Path, backup_dir: &Path) -> Result<(), String> {
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    // Already versioned.
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
        if value.get("version").and_then(|v| v.as_u64()) == Some(u64::from(PLAN_SIDECAR_VERSION)) {
            return Ok(());
        }
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("bad path")?;
    let backup_path = backup_dir.join(name);
    if !backup_path.exists() {
        std::fs::copy(path, &backup_path).map_err(|e| e.to_string())?;
    }

    let todos: Vec<crate::TodoItem> = match serde_json::from_str(&raw) {
        Ok(rows) => rows,
        Err(_) => {
            // Corrupt: leave unchanged; Chat will not show it (load treats corrupt as empty).
            return Err("corrupt sidecar".into());
        }
    };
    if todos.is_empty() {
        let empty = serde_json::json!({"version": PLAN_SIDECAR_VERSION, "plans": []});
        crate::atomic_write::atomic_write(path, empty.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
        return Ok(());
    }

    let session = name.trim_end_matches(".todos.json");
    let origin = infer_legacy_origin(session, &todos);
    let finished = todos.iter().all(|t| {
        matches!(
            crate::ledger::State::parse(&t.status),
            Some(crate::ledger::State::Completed | crate::ledger::State::Cancelled)
        )
    });
    let mut meta = PlanMeta::new(
        session,
        "migration",
        origin,
        Some(PlanTrigger::Migration),
    );
    meta.state = if finished {
        PlanState::Completed
    } else if origin.hide_from_chat() {
        PlanState::Stopped
    } else {
        // Unfinished user plans: retire from Chat after migration.
        PlanState::Retired
    };
    meta.finished_ms = Some(meta.updated_ms);
    let file = serde_json::json!({
        "version": PLAN_SIDECAR_VERSION,
        "plans": [StoredPlan { meta, todos }],
    });
    let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
    crate::atomic_write::atomic_write(path, &bytes).map_err(|e| e.to_string())?;
    Ok(())
}

fn infer_legacy_origin(session: &str, _todos: &[crate::TodoItem]) -> PlanOrigin {
    // Prefer session history when available.
    if let Ok(info) = crate::session::load_session(session) {
        for item in info.input().iter().rev() {
            let crate::InputItem::Message { role, content, .. } = item else {
                continue;
            };
            if role != "user" {
                continue;
            }
            let text = content
                .iter()
                .filter_map(|part| match part {
                    crate::ContentPart::InputText(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if looks_like_nyx_template(&text) {
                return PlanOrigin::Nyx;
            }
            // First prior user message that isn't a known template: treat as user
            // only when it clearly isn't empty.
            if !text.trim().is_empty() {
                return PlanOrigin::User;
            }
        }
    }
    PlanOrigin::LegacyUnknown
}

fn looks_like_nyx_template(text: &str) -> bool {
    let t = text.trim();
    (t.contains("Help me pick a night this week for my next ") && t.contains("My goal there:"))
        || t.contains("Help me pick a night this week to work on my goal:")
        || t.starts_with("WAKE:")
        || t.contains("[routine]")
        || t.contains("[automation]")
}

/// Sessions directory under the app data / config dir.
pub fn sessions_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("sessions")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TodoItem;

    #[test]
    fn migrates_legacy_array_and_is_idempotent() {
        let root = crate::harness::test_dir("plan-mig-v2");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let path = sessions.join("shell-main-test.todos.json");
        let rows = vec![TodoItem {
            id: "1".into(),
            content: "hardware read".into(),
            status: "completed".into(),
            ..TodoItem::default()
        }];
        std::fs::write(&path, serde_json::to_string(&rows).unwrap()).unwrap();
        migrate_sessions(&sessions).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["version"], PLAN_SIDECAR_VERSION);
        assert_eq!(value["plans"].as_array().unwrap().len(), 1);
        assert!(sessions.join(DONE_MARKER).is_file());
        // Second run is a no-op that also clears the backup.
        migrate_sessions(&sessions).unwrap();
        assert!(!sessions.join(BACKUP_DIR).exists() || !sessions.join(BACKUP_DIR).read_dir().unwrap().next().is_some());
    }

    #[test]
    fn follow_up_prompt_is_nyx() {
        assert!(looks_like_nyx_template(
            "Help me pick a night this week for my next World of Warcraft session. My goal there: Just vibing."
        ));
        assert!(!looks_like_nyx_template("Tune World of Warcraft for 120 FPS"));
    }
}
