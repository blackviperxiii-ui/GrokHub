//! Settings → Playbooks → Workflows: build your own workflow, edit a copy of
//! a shipped one, and share one as a single TOML file. An import shows every
//! command a gate would run and saves it at once; a hard-class command not
//! marked risky is refused, and a risky one runs behind its rail or not at
//! all.

use std::path::{Path, PathBuf};

use nyx_agent::workflow_store::{self as store, Source};
use nyx_core::workflow::share::GateCommand;
use nyx_core::workflow::Template;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub template: Template,
    /// "shipped", "edited" (Reset puts the shipped one back) or "yours".
    pub source: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub rows: Vec<Row>,
    /// Files of yours that could not be used, each naming the file and why.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    pub template: Template,
    pub commands: Vec<GateCommand>,
}

pub fn load(config_dir: &Path) -> Page {
    let (all, problems) = store::load(config_dir);
    Page {
        rows: all
            .into_iter()
            .map(|l| Row {
                template: l.template,
                source: match l.source {
                    Source::Shipped => "shipped",
                    Source::Edited => "edited",
                    Source::Yours => "yours",
                },
            })
            .collect(),
        problems,
    }
}

/// Saves the editor's template. A new one (`is_new`) never replaces a
/// workflow the user already has; an edit saves in place.
pub fn save(config_dir: &Path, t: Template, is_new: bool) -> Result<Page, String> {
    let saved = if is_new {
        store::create(config_dir, t)
    } else {
        store::save(config_dir, t)
    };
    saved.map_err(|e| format!("Not saved: {e}"))?;
    Ok(load(config_dir))
}

pub fn reset(config_dir: &Path, id: &str) -> Result<Page, String> {
    store::reset(config_dir, id).map_err(|e| format!("Couldn't reset: {e}"))?;
    Ok(load(config_dir))
}

/// Writes `<id>.workflow.toml` in `to` and returns its path.
pub fn export(config_dir: &Path, id: &str, to: &Path) -> Result<PathBuf, String> {
    let text = store::export(config_dir, id)?;
    let path = to.join(format!("{id}.workflow.toml"));
    nyx_core::pulse_writer::write_atomic(&path, &text)?;
    Ok(path)
}

pub fn preview(text: &str) -> Result<ImportPreview, String> {
    store::preview(text)
        .map(|p| ImportPreview {
            template: p.template,
            commands: p.commands,
        })
        .map_err(|e| format!("Can't import this file: {e}"))
}

/// Saves a shared file as one of yours; `as_copy` saves it beside a
/// workflow with the same id instead of refusing.
pub fn import(config_dir: &Path, text: &str, as_copy: bool) -> Result<Page, String> {
    let saved = if as_copy {
        store::import_copy(config_dir, text)
    } else {
        store::import(config_dir, text)
    };
    saved.map_err(|e| format!("Not imported: {e}"))?;
    Ok(load(config_dir))
}

#[tauri::command]
pub(crate) async fn workflow_library(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<Page, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || load(&dir)).await
}

#[tauri::command]
pub(crate) async fn workflow_save(
    state: tauri::State<'_, crate::ShellState>,
    template: Template,
    is_new: Option<bool>,
) -> Result<Page, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || save(&dir, template, is_new.unwrap_or(false))).await?
}

#[tauri::command]
pub(crate) async fn workflow_reset(
    state: tauri::State<'_, crate::ShellState>,
    id: String,
) -> Result<Page, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || reset(&dir, &id)).await?
}

/// Saves the shared file in Downloads on this computer and returns its path.
#[tauri::command]
pub(crate) async fn workflow_export(
    state: tauri::State<'_, crate::ShellState>,
    id: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || {
        let to = nyx_core::diagnostics::downloads_dir()
            .ok_or_else(|| "Couldn't find your Downloads folder.".to_string())?;
        export(&dir, &id, &to).map(|p| p.display().to_string())
    })
    .await?
}

#[tauri::command]
pub(crate) async fn workflow_import_preview(text: String) -> Result<ImportPreview, String> {
    crate::off_main(move || preview(&text)).await?
}

#[tauri::command]
pub(crate) async fn workflow_import(
    state: tauri::State<'_, crate::ShellState>,
    text: String,
    as_copy: Option<bool>,
) -> Result<Page, String> {
    let dir = state.config_dir.clone();
    crate::off_main(move || import(&dir, &text, as_copy.unwrap_or(false))).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gh-shell-wf-lib-{tag}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn row<'a>(page: &'a Page, id: &str) -> &'a Row {
        page.rows.iter().find(|r| r.template.id == id).unwrap()
    }

    #[test]
    fn share_a_copy_and_import_it_on_another_computer() {
        let (here, there, downloads) = (scratch("here"), scratch("there"), scratch("dl"));
        let mut t = row(&load(&here), "game-mod-install").template.clone();
        t.id = "skyrim-mod".into();
        t.name = "Skyrim mod".into();
        let page = save(&here, t, true).unwrap();
        assert_eq!(row(&page, "skyrim-mod").source, "yours");

        let path = export(&here, "skyrim-mod", &downloads).unwrap();
        assert_eq!(path, downloads.join("skyrim-mod.workflow.toml"));
        let text = std::fs::read_to_string(&path).unwrap();
        let p = preview(&text).unwrap();
        assert_eq!(
            p.commands,
            [GateCommand {
                step: "Launch".into(),
                run: "{launch}".into(),
                risky: false
            }]
        );
        let page = import(&there, &text, false).unwrap();
        assert_eq!(
            row(&page, "skyrim-mod").template,
            row(&load(&here), "skyrim-mod").template
        );
        assert_eq!(
            import(&there, &text, false).unwrap_err(),
            "Not imported: You already have a workflow called `skyrim-mod`. Import it as a copy, or reset yours first."
        );
        let page = import(&there, &text, true).unwrap();
        assert_eq!(
            row(&page, "skyrim-mod-copy").template.name,
            "Skyrim mod (copy)"
        );
        assert_eq!(row(&page, "skyrim-mod").source, "yours");
    }

    #[test]
    fn a_new_workflow_with_a_taken_id_is_refused_and_an_edit_saves_in_place() {
        let cfg = scratch("new-taken");
        let mut t = row(&load(&cfg), "app-update").template.clone();
        assert_eq!(
            save(&cfg, t.clone(), true).unwrap_err(),
            "Not saved: You already have a workflow with the id `app-update`. Give this one another name."
        );
        assert_eq!(row(&load(&cfg), "app-update").source, "shipped");
        t.retry.max = 5;
        let page = save(&cfg, t, false).unwrap();
        assert_eq!(row(&page, "app-update").source, "edited");
        assert_eq!(row(&page, "app-update").template.retry.max, 5);
    }

    #[test]
    fn a_new_workflow_with_a_taken_id_is_refused_and_an_edit_saves_in_place() {
        let cfg = scratch("new-taken");
        let mut t = row(&load(&cfg), "app-update").template.clone();
        assert_eq!(
            save(&cfg, t.clone(), true).unwrap_err(),
            "Not saved: You already have a workflow with the id `app-update`. Give this one another name."
        );
        assert_eq!(row(&load(&cfg), "app-update").source, "shipped");
        t.retry.max = 5;
        let page = save(&cfg, t, false).unwrap();
        assert_eq!(row(&page, "app-update").source, "edited");
        assert_eq!(row(&page, "app-update").template.retry.max, 5);
    }

    #[test]
    fn a_bad_file_is_refused_in_words() {
        let err = preview("id = ").unwrap_err();
        assert!(err.starts_with("Can't import this file: "), "{err}");
        assert_eq!(
            reset(&scratch("reset"), "default").unwrap_err(),
            "Couldn't reset: `default` has no copy of yours to reset"
        );
    }
}
