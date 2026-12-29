//! Settings → Error reports: local self-heal store and Tauri commands.
//! Reports never leave the machine. No chat, prompts, or file contents.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_core::{
    ingest, user_home, ErrorCategory, ErrorReport, HealAction, HealExecutor, HealOutcome,
    IngestInput, ReportStore,
};
use serde::Serialize;

use crate::shell_update;

/// Process-wide store lock keyed by config dir path string.
static STORES: Mutex<Vec<(PathBuf, ReportStore)>> = Mutex::new(Vec::new());

fn with_store<R>(config_dir: &Path, f: impl FnOnce(&mut ReportStore) -> R) -> R {
    let mut all = STORES.lock().unwrap_or_else(|e| e.into_inner());
    let at = all.iter().position(|(dir, _)| dir == config_dir);
    let at = match at {
        Some(i) => i,
        None => {
            let loaded = ReportStore::load(config_dir);
            all.push((config_dir.to_path_buf(), loaded));
            all.len() - 1
        }
    };
    f(&mut all[at].1)
}

fn persist(config_dir: &Path, store: &ReportStore) -> Result<(), String> {
    store.save(config_dir)
}

/// Shell heal executor: only safe local actions. Never weakens guards, never
/// changes settings except corrupt-file reset, never sends data off-device.
pub struct ShellHealer {
    pub config_dir: PathBuf,
    pub last: Vec<HealAction>,
}

impl HealExecutor for ShellHealer {
    fn run(&mut self, action: HealAction) -> Result<(), String> {
        self.last.push(action);
        match action {
            HealAction::ReloadUiPane => Ok(()),
            HealAction::ResetCorruptSettings => reset_corrupt_settings(&self.config_dir),
            HealAction::RestartLocalModel
            | HealAction::UnloadLocalModel
            | HealAction::FallBackModel => {
                // Hook point for the local-model sidecar; without a live server
                // the playbook records the attempt and leaves NeedsDev/partial.
                Err("Local model heal is not wired in this build.".into())
            }
            HealAction::ResumeDownload | HealAction::MarkUrlDead => {
                Err("Download heal is not wired in this build.".into())
            }
            HealAction::ReconnectMcp | HealAction::DisableMcp => {
                Err("Connector heal is not wired in this build.".into())
            }
        }
    }
}

fn reset_corrupt_settings(config_dir: &Path) -> Result<(), String> {
    let app = config_dir.join("app.json");
    if !app.is_file() {
        return Ok(());
    }
    let raw = std::fs::read_to_string(&app).map_err(|e| e.to_string())?;
    if serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .filter(serde_json::Value::is_object)
        .is_some()
    {
        return Ok(());
    }
    // Prefer a sibling backup; otherwise quarantine and write empty defaults.
    let backup = config_dir.join("app.json.bak");
    if backup.is_file() {
        let raw = std::fs::read_to_string(&backup).map_err(|e| e.to_string())?;
        return nyx_core::pulse_writer::write_atomic(&app, &raw);
    }
    nyx_core::recovered::quarantine(&app, nyx_core::recovered::RESTORED_DEFAULTS)
        .ok_or_else(|| "Couldn't quarantine corrupt app.json.".to_string())?;
    nyx_core::pulse_writer::write_atomic(&app, "{\n}\n")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub reports: Vec<ErrorReport>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Export {
    pub json: String,
    pub markdown: String,
    pub path: Option<String>,
    pub token: Option<String>,
    pub status: String,
}

pub const PRIVACY_NOTE: &str = "Local only. Reports never include chat, prompts, or file contents. Paths, usernames, tokens and emails are redacted. Nothing is sent off this computer.";

pub fn page(config_dir: &Path) -> Page {
    with_store(config_dir, |store| Page {
        reports: store.grouped().into_iter().cloned().collect(),
        note: PRIVACY_NOTE.into(),
    })
}

pub fn get(config_dir: &Path, id: &str) -> Result<ErrorReport, String> {
    with_store(config_dir, |store| {
        store
            .get(id)
            .cloned()
            .ok_or_else(|| "That error report is gone.".into())
    })
}

pub fn report(
    config_dir: &Path,
    category: &str,
    message: &str,
    stack: &str,
) -> Result<ErrorReport, String> {
    let category = parse_category(category)?;
    let home = user_home().map(|p| p.display().to_string());
    let mut healer = ShellHealer {
        config_dir: config_dir.to_path_buf(),
        last: Vec::new(),
    };
    let input = IngestInput {
        category,
        message: message.into(),
        stack: stack.into(),
        occurred_at_ms: nyx_core::now_ms(),
        app_version: shell_update::version(),
        commit: commit_short(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        hardware: hardware_summary(),
        home,
    };
    with_store(config_dir, |store| {
        let row = ingest(input, store, &mut healer);
        persist(config_dir, store)?;
        Ok(row)
    })
}

pub fn export(config_dir: &Path, save: bool) -> Result<Export, String> {
    with_store(config_dir, |store| {
        let json = store.export_json()?;
        let markdown = store.export_markdown();
        if !save {
            return Ok(Export {
                json,
                markdown,
                path: None,
                token: None,
                status: "Copied export ready.".into(),
            });
        }
        let stamp = std::time::SystemTime::now();
        let zip_path =
            nyx_core::diagnostics::diagnostics_zip_path_in(config_dir, stamp).map(|p| {
                let name = format!("error-reports-{}.zip", nyx_core::now_ms());
                p.with_file_name(name)
            })?;
        if let Some(parent) = zip_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        store.write_export_zip(&zip_path)?;
        Ok(Export {
            json,
            markdown,
            path: Some(zip_path.display().to_string()),
            token: None,
            status: format!("Saved to {}", zip_path.display()),
        })
    })
}

/// Register a saved export zip path with the window's reveal store so
/// `reveal_saved` can open its containing folder by token only.
pub fn attach_reveal_token(exported: &mut Export, saves: &crate::export::Saves) {
    if let Some(path) = exported.path.as_ref() {
        exported.token = Some(saves.keep(PathBuf::from(path)));
    }
}

pub fn clear(config_dir: &Path) -> Result<Page, String> {
    with_store(config_dir, |store| {
        store.reports.clear();
        persist(config_dir, store)?;
        Ok(Page {
            reports: vec![],
            note: PRIVACY_NOTE.into(),
        })
    })
}

/// Startup cleanup: drops the fake reports older test runs left behind. The
/// store is only written when it held one.
pub fn drop_test_fixtures(config_dir: &Path) {
    with_store(config_dir, |store| {
        if store.drop_test_fixtures() {
            // Best effort: the next start tries again.
            let _ = persist(config_dir, store);
        }
    });
}

fn parse_category(raw: &str) -> Result<ErrorCategory, String> {
    Ok(match raw {
        "panic" => ErrorCategory::Panic,
        "tauri" => ErrorCategory::Tauri,
        "ui" => ErrorCategory::Ui,
        "localModel" | "local_model" => ErrorCategory::LocalModel,
        "download" => ErrorCategory::Download,
        "mcp" => ErrorCategory::Mcp,
        "routing" => ErrorCategory::Routing,
        "tool" => ErrorCategory::Tool,
        "settings" => ErrorCategory::Settings,
        "other" | "" => ErrorCategory::Other,
        other => return Err(format!("Unknown error category: {other}")),
    })
}

fn commit_short() -> String {
    option_env!("NYX_SHELL_COMMIT")
        .or(option_env!("GROKHUB_SHELL_COMMIT"))
        .or(option_env!("GIT_COMMIT"))
        .unwrap_or("unknown")
        .chars()
        .take(12)
        .collect()
}

fn hardware_summary() -> String {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    format!("{cpus} logical CPUs")
}

/// Outcome label helpers for tests / UI copy.
pub fn outcome_label(o: HealOutcome) -> &'static str {
    o.label()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::test_support::files_root::pin_files_root;

    #[test]
    fn report_redacts_and_stores_locally() {
        let dir = std::env::temp_dir().join(format!(
            "gh-err-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _files = pin_files_root(&dir.join("files"));
        let row = report(
            &dir,
            "ui",
            "boom at /home/user/secret sk-abcdefghijklmnopqrstuv user@example.com",
            "stack /home/user/app.rs",
        )
        .unwrap();
        assert!(!row.message.contains("sk-abcdefghijklmnopqrstuv"));
        assert!(!row.message.contains("user@example.com"));
        assert!(!row.stack.contains("/home/user/app.rs") || row.stack.contains("[path]"));
        let page = page(&dir);
        assert_eq!(page.reports.len(), 1);
        assert!(page.note.contains("never include chat"));
        let ex = export(&dir, true).unwrap();
        let zip = PathBuf::from(ex.path.expect("saved zip"));
        assert!(zip.is_file());
        assert_eq!(
            zip.parent(),
            Some(dir.join("files").join("Diagnostics").as_path())
        );
        assert!(ex.markdown.contains("Local only"));
        assert!(!ex.json.contains("sk-abcdefghijklmnopqrstuv"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!zip.exists());
    }

    #[test]
    fn corrupt_settings_reset_uses_backup_only() {
        let dir = std::env::temp_dir().join(format!("gh-err-set-{}", nyx_core::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = dir.join("app.json");
        std::fs::write(&app, "not-json{{{").unwrap();
        std::fs::write(dir.join("app.json.bak"), "{\n  \"ok\": true\n}\n").unwrap();
        reset_corrupt_settings(&dir).unwrap();
        let raw = std::fs::read_to_string(&app).unwrap();
        assert!(raw.contains("\"ok\""));
    }

    /// A heal must never loosen approvals, permission rules, or safety guards.
    /// Only the corrupt-settings reset may rewrite `app.json`, and a valid
    /// file with guard values is left alone.
    #[test]
    fn heal_refuses_to_loosen_safety_guards_and_keeps_literal_values() {
        let dir = std::env::temp_dir().join(format!("gh-err-safe-{}", nyx_core::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();

        let shell_body = "{\n  \"approvals\": \"ask\",\n  \"desktopControl\": false\n}\n";
        let rules_body = "{\n  \"allow\": [],\n  \"ask\": [],\n  \"deny\": [\"Bash(rm *)\"]\n}\n";
        let app_body = "{\n  \"screen_record\": false,\n  \"priorityServiceTier\": false\n}\n";
        let shell = dir.join("shell.json");
        let rules = dir.join("permission-rules.json");
        let app = dir.join("app.json");
        std::fs::write(&shell, shell_body).unwrap();
        std::fs::write(&rules, rules_body).unwrap();
        std::fs::write(&app, app_body).unwrap();

        assert_eq!(
            nyx_core::playbook(ErrorCategory::Settings),
            &[HealAction::ResetCorruptSettings]
        );

        let mut healer = ShellHealer {
            config_dir: dir.clone(),
            last: Vec::new(),
        };
        let (attempts, outcome) =
            nyx_core::run_playbook(ErrorCategory::Settings, &mut healer, 1_000, None);
        assert_eq!(outcome, HealOutcome::Healed);
        assert_eq!(healer.last, vec![HealAction::ResetCorruptSettings]);
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].outcome, HealOutcome::Healed);

        // Valid settings file: reset refuses to rewrite; guard values stay.
        assert_eq!(std::fs::read_to_string(&app).unwrap(), app_body);
        assert_eq!(std::fs::read_to_string(&shell).unwrap(), shell_body);
        assert_eq!(std::fs::read_to_string(&rules).unwrap(), rules_body);
        assert!(shell_body.contains("\"approvals\": \"ask\""));
        assert!(rules_body.contains("\"deny\": [\"Bash(rm *)\"]"));
        assert!(app_body.contains("\"screen_record\": false"));

        // Every other heal action also leaves safety files untouched.
        for action in [
            HealAction::RestartLocalModel,
            HealAction::UnloadLocalModel,
            HealAction::ResumeDownload,
            HealAction::MarkUrlDead,
            HealAction::ReconnectMcp,
            HealAction::DisableMcp,
            HealAction::FallBackModel,
            HealAction::ReloadUiPane,
        ] {
            let _ = healer.run(action);
            assert_eq!(std::fs::read_to_string(&shell).unwrap(), shell_body);
            assert_eq!(std::fs::read_to_string(&rules).unwrap(), rules_body);
            assert_eq!(std::fs::read_to_string(&app).unwrap(), app_body);
        }
    }

    #[test]
    fn export_save_attaches_reveal_token_and_non_save_has_none() {
        let dir = std::env::temp_dir().join(format!(
            "gh-err-reveal-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _files = pin_files_root(&dir.join("files"));
        let _ = report(&dir, "tauri", "command failed", "at src/lib.rs").unwrap();
        let saves = crate::export::Saves::default();

        let mut unsaved = export(&dir, false).unwrap();
        attach_reveal_token(&mut unsaved, &saves);
        assert_eq!(unsaved.path, None);
        assert_eq!(unsaved.token, None);

        let mut saved = export(&dir, true).unwrap();
        attach_reveal_token(&mut saved, &saves);
        let path = saved.path.as_deref().expect("saved export path");
        let token = saved.token.as_deref().expect("saved export reveal token");
        assert!(!token.is_empty());
        assert_eq!(saves.path(token).unwrap(), PathBuf::from(path));
        assert!(PathBuf::from(path).is_file());
        assert!(Path::new(path).starts_with(&dir), "{path}");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!Path::new(path).exists());
    }

    #[test]
    fn startup_drops_only_the_exact_reports_old_test_runs_left() {
        let dir = std::env::temp_dir().join(format!(
            "gh-err-fixtures-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // The reports the two export tests make, as a store on disk holds them.
        let mut store = ReportStore::default();
        for (category, message, stack) in [
            (
                ErrorCategory::Ui,
                "boom at /home/user/secret sk-abcdefghijklmnopqrstuv user@example.com",
                "stack /home/user/app.rs",
            ),
            (ErrorCategory::Tauri, "command failed", "at src/lib.rs"),
        ] {
            ingest(
                IngestInput {
                    category,
                    message: message.into(),
                    stack: stack.into(),
                    occurred_at_ms: 1,
                    app_version: "1".into(),
                    commit: "c".into(),
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    hardware: "n/a".into(),
                    home: None,
                },
                &mut store,
                &mut ShellHealer {
                    config_dir: dir.clone(),
                    last: Vec::new(),
                },
            );
        }
        let prints: Vec<&str> = store
            .reports
            .iter()
            .map(|r| r.fingerprint.as_str())
            .collect();
        assert_eq!(prints, ["eacbaae75651e99c", "ed204666e9291338"]);
        // Real errors: one shares the message and fingerprint, one the text.
        let mut same_print = store.reports[1].clone();
        same_print.id = "real-same-print".into();
        same_print.stack = "at src/commands/chat.rs".into();
        let mut same_text = store.reports[1].clone();
        same_text.id = "real-same-text".into();
        same_text.fingerprint = "0123456789abcdef".into();
        store.reports.extend([same_print, same_text]);
        store.save(&dir).unwrap();

        drop_test_fixtures(&dir);

        let left: Vec<String> = ReportStore::load(&dir)
            .reports
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(left, ["real-same-print", "real-same-text"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn startup_leaves_a_store_without_fixtures_as_it_was() {
        let dir = std::env::temp_dir().join(format!(
            "gh-err-untouched-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        drop_test_fixtures(&dir);
        let store = ReportStore::path(&dir);
        assert!(!store.exists(), "no store is made for nothing");
        STORES.lock().unwrap_or_else(|e| e.into_inner()).clear();
        std::fs::write(&store, "{ not json").unwrap();
        drop_test_fixtures(&dir);
        assert_eq!(std::fs::read_to_string(&store).unwrap(), "{ not json");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn markdown_export_has_no_chat_toggle_fields() {
        let md = nyx_core::report_markdown(&ErrorReport {
            id: "er-1".into(),
            fingerprint: "fp".into(),
            category: ErrorCategory::Other,
            message: "x".into(),
            stack: "".into(),
            occurred_at_ms: 1,
            app_version: "1".into(),
            commit: "c".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            hardware: "n/a".into(),
            heal_attempts: vec![],
            outcome: HealOutcome::NeedsDev,
            count: 1,
        });
        assert!(!md.to_lowercase().contains("include chat"));
    }
}
