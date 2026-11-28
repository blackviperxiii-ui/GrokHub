//! Code tab board watcher settings. One row per open project, plus the
//! process-wide on/off toggle. The toggle defaults off. Saving a board does
//! not approve anything.

use std::path::Path;

use grokhub_agent::board_github::GithubBoard;
use grokhub_agent::board_notion::{BoardPick, NotionBoard, NotionCall};
use grokhub_agent::board_obsidian::ObsidianBoard;
use grokhub_core::{
    load_board_watch, set_board_watch_enabled, upsert_board_project, BoardActivity, ProjectBoard,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

use crate::{off_main, workspace, ShellState};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardWatchView {
    pub enabled: bool,
    pub project_id: String,
    pub project_name: String,
    pub provider: String,
    pub board_id: String,
    pub mine: String,
    pub assignee_property: String,
    pub assignee_kind: String,
    pub providers: Vec<String>,
    pub activities: Vec<BoardActivity>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardWatchSave {
    pub enabled: bool,
    pub provider: String,
    pub board_id: String,
    pub mine: String,
    pub assignee_property: String,
    pub assignee_kind: String,
}

struct PickerCall;

impl NotionCall for PickerCall {
    fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
        grokhub_agent::mcp::notion_picker_call(tool, args)
    }
}

fn providers() -> Vec<String> {
    vec!["notion".into(), "github".into(), "obsidian".into()]
}

fn open_project(config_dir: &Path, workspace: &Path) -> Result<Option<(String, String)>, String> {
    let bound = workspace.to_string_lossy();
    let list = crate::projects::listing(config_dir, &bound)?;
    Ok(list
        .projects
        .into_iter()
        .find(|row| row.current)
        .map(|row| (row.id, row.name)))
}

fn view_from(
    config_dir: &Path,
    project: Option<(String, String)>,
) -> Result<BoardWatchView, String> {
    let config = load_board_watch(config_dir)?;
    let (project_id, project_name) = project.unwrap_or_default();
    let row = config
        .projects
        .iter()
        .find(|row| row.project_id == project_id);
    Ok(BoardWatchView {
        enabled: config.enabled,
        project_id,
        project_name,
        provider: row
            .map(|row| row.provider.clone())
            .unwrap_or_else(|| "notion".into()),
        board_id: row.map(|row| row.board_id.clone()).unwrap_or_default(),
        mine: row.map(|row| row.mine.clone()).unwrap_or_default(),
        assignee_property: row
            .map(|row| row.assignee_property.clone())
            .unwrap_or_else(|| "Assigned".into()),
        assignee_kind: row
            .map(|row| row.assignee_kind.clone())
            .unwrap_or_else(|| "select".into()),
        providers: providers(),
        activities: grokhub_core::board_watch_activities(config_dir),
    })
}

pub fn view(config_dir: &Path, workspace: &Path) -> Result<BoardWatchView, String> {
    let project = open_project(config_dir, workspace)?;
    view_from(config_dir, project)
}

pub fn save(
    config_dir: &Path,
    workspace: &Path,
    input: BoardWatchSave,
) -> Result<BoardWatchView, String> {
    let project = open_project(config_dir, workspace)?;
    let board_id = input.board_id.trim();
    let mine = input.mine.trim();
    if board_id.is_empty() ^ mine.is_empty() {
        return Err("A board and a mine value are both required.".into());
    }
    if !board_id.is_empty() {
        let Some((project_id, _)) = project.clone() else {
            return Err("Open a project first.".into());
        };
        if input.provider != "notion" && input.provider != "github" && input.provider != "obsidian"
        {
            return Err("That provider is not available yet.".into());
        }
        let github = input.provider == "github";
        let obsidian = input.provider == "obsidian";
        let mut board_id = board_id.to_string();
        if github {
            grokhub_agent::board_github::parse_board_id(&board_id)?;
        }
        if obsidian {
            board_id = grokhub_agent::board_obsidian::require_board(&board_id)?
                .to_string_lossy()
                .into_owned();
        }
        let kind = if github {
            "assignee"
        } else if obsidian {
            "tag"
        } else if input.assignee_kind == "person" {
            "person"
        } else if input.assignee_kind == "select" || input.assignee_kind.trim().is_empty() {
            "select"
        } else {
            return Err("Assignee kind is select or person.".into());
        };
        let property = input.assignee_property.trim();
        let property = if github {
            "assignee"
        } else if obsidian {
            "tag"
        } else if property.is_empty() {
            "Assigned"
        } else {
            property
        };
        let mut row = if github {
            ProjectBoard::github(project_id, &board_id, mine)
        } else if obsidian {
            ProjectBoard::obsidian(project_id, &board_id, mine)
        } else {
            ProjectBoard::notion(project_id, &board_id, mine)
        };
        if let Some((id, _)) = project.clone() {
            if let Some(existing) = load_board_watch(config_dir)?
                .projects
                .into_iter()
                .find(|row| row.project_id == id)
            {
                row = existing;
            }
        }
        row.provider = input.provider.clone();
        row.board_id = board_id;
        row.mine = mine.to_string();
        row.assignee_property = property.to_string();
        row.assignee_kind = kind.to_string();
        upsert_board_project(config_dir, row)?;
    }
    set_board_watch_enabled(config_dir, input.enabled)?;
    view_from(config_dir, project)
}

pub fn list_boards(provider: &str, query: &str) -> Result<Vec<BoardPick>, String> {
    if provider == "obsidian" {
        return Ok(ObsidianBoard::live()
            .list_boards(query)?
            .into_iter()
            .map(|hit| BoardPick {
                id: hit.id,
                title: hit.title,
            })
            .collect());
    }
    if provider == "github" {
        return Ok(GithubBoard::live()
            .list_boards(query)?
            .into_iter()
            .map(|hit| BoardPick {
                id: hit.id,
                title: hit.title,
            })
            .collect());
    }
    if provider != "notion" {
        return Err("That provider is not available yet.".into());
    }
    NotionBoard::new(PickerCall).list_boards(query)
}

#[tauri::command]
pub async fn board_watch_view(state: State<'_, ShellState>) -> Result<BoardWatchView, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    off_main(move || view(&config, &dir)).await?
}

#[tauri::command]
pub async fn board_watch_save(
    state: State<'_, ShellState>,
    input: BoardWatchSave,
) -> Result<BoardWatchView, String> {
    let dir = workspace(&state);
    let config = state.config_dir.clone();
    off_main(move || save(&config, &dir, input)).await?
}

#[tauri::command]
pub async fn board_watch_boards(provider: String, query: String) -> Result<Vec<BoardPick>, String> {
    off_main(move || list_boards(&provider, &query)).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use grokhub_core::ProjectKind;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "grokhub-board-ui-{name}-{}-{}",
            std::process::id(),
            grokhub_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn project(config: &Path, folder: &Path) {
        crate::projects::save(
            config,
            &[grokhub_core::ProjectNode {
                id: "proj-1".into(),
                name: "Example".into(),
                kind: ProjectKind::Project,
                path: folder.to_string_lossy().to_string(),
                parent: None,
                open: true,
                remote_url: None,
                preferred_branch: None,
            }],
        )
        .unwrap();
    }

    fn input(enabled: bool) -> BoardWatchSave {
        BoardWatchSave {
            enabled,
            provider: "notion".into(),
            board_id: "collection://11111111-1111-1111-1111-111111111111".into(),
            mine: "Code".into(),
            assignee_property: "Assigned".into(),
            assignee_kind: "select".into(),
        }
    }

    #[test]
    fn a_new_project_is_off_and_a_saved_board_survives_the_toggle() {
        let config = dir("cfg");
        let folder = dir("repo");
        project(&config, &folder);
        let first = view(&config, &folder).unwrap();
        assert!(!first.enabled);
        assert_eq!(first.project_id, "proj-1");
        assert_eq!(first.project_name, "Example");
        assert_eq!(first.provider, "notion");
        assert_eq!(first.board_id, "");
        assert_eq!(first.mine, "");
        assert_eq!(first.assignee_property, "Assigned");
        assert_eq!(first.assignee_kind, "select");
        assert_eq!(
            first.providers,
            vec![
                "notion".to_string(),
                "github".to_string(),
                "obsidian".to_string()
            ]
        );
        assert!(first.activities.is_empty());

        let saved = save(&config, &folder, input(false)).unwrap();
        assert!(!saved.enabled);
        assert_eq!(
            saved.board_id,
            "collection://11111111-1111-1111-1111-111111111111"
        );
        assert_eq!(saved.mine, "Code");
        assert_eq!(saved.assignee_property, "Assigned");

        let on = save(&config, &folder, input(true)).unwrap();
        assert!(on.enabled);
        assert_eq!(on.mine, "Code");
        let off = save(
            &config,
            &folder,
            BoardWatchSave {
                enabled: false,
                ..input(false)
            },
        )
        .unwrap();
        assert!(!off.enabled);
        assert_eq!(off.board_id, on.board_id);
        assert_eq!(off.mine, "Code");
        let again = view(&config, &folder).unwrap();
        assert!(!again.enabled);
        assert_eq!(again.mine, "Code");
        let _ = std::fs::remove_dir_all(&config);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_board_without_a_project_is_refused_and_github_uses_the_saved_token() {
        let config = dir("none");
        let folder = dir("loose");
        let err = save(&config, &folder, input(true)).unwrap_err();
        assert_eq!(err, "Open a project first.");
        assert!(!view(&config, &folder).unwrap().enabled);
        grokhub_agent::route::providers::use_vault_for(
            &config,
            std::sync::Arc::new(grokhub_agent::route::providers::MemoryVault::default()),
        );
        let _pin = grokhub_agent::perm::ConfigGuard::set(&config);
        let boards = list_boards("github", "Example").unwrap_err();
        assert_eq!(boards, "Save a GitHub token first.");
        assert!(list_boards("github", " ").unwrap().is_empty());
        assert!(list_boards("notion", " ").unwrap().is_empty());
        let mut github = input(false);
        github.provider = "github".into();
        github.board_id = "acme/widgets".into();
        github.mine = "Code".into();
        let saved = save(&config, &folder, github).unwrap_err();
        assert_eq!(saved, "Open a project first.");
        project(&config, &folder);
        let mut github = input(false);
        github.provider = "github".into();
        github.board_id = "https://evil.example/x".into();
        let bad = save(&config, &folder, github).unwrap_err();
        assert_eq!(bad, "A GitHub board is owner/repo or project:owner/number.");
        let mut github = input(false);
        github.provider = "github".into();
        github.board_id = "project:acme/4".into();
        let saved = save(&config, &folder, github).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.provider, "github");
        assert_eq!(saved.board_id, "project:acme/4");
        assert_eq!(saved.mine, "Code");
        assert_eq!(saved.assignee_kind, "assignee");
        assert_eq!(saved.assignee_property, "assignee");
        let src = include_str!("board_watch_cmd.rs");
        for parts in [["Perm", "Mode"], ["Approve", "Always"]] {
            let needle: String = parts.into_iter().collect();
            assert!(!src.contains(&needle), "{needle} is in the board settings");
        }
        let _ = std::fs::remove_dir_all(&config);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_obsidian_vault_file_is_the_board() {
        let config = dir("obsidian");
        let folder = dir("obsidian-repo");
        project(&config, &folder);
        let vault = dir("vault");
        let board = vault.join("Code.md");
        std::fs::write(
            &board,
            "---\n\nkanban-plugin: board\n\n---\n\n## Ready\n\n- [ ] Mine #Code ^card-mine\n",
        )
        .unwrap();
        let mut bad = input(false);
        bad.provider = "obsidian".into();
        bad.board_id = "https://evil.example/x.md".into();
        assert_eq!(
            save(&config, &folder, bad).unwrap_err(),
            "An Obsidian board is an absolute path to a kanban markdown file."
        );
        let mut row = input(false);
        row.provider = "obsidian".into();
        row.board_id = board.to_string_lossy().into_owned();
        row.mine = "Code".into();
        let saved = save(&config, &folder, row).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.provider, "obsidian");
        assert_eq!(
            saved.board_id,
            board.canonicalize().unwrap().to_string_lossy()
        );
        assert_eq!(saved.mine, "Code");
        assert_eq!(saved.assignee_kind, "tag");
        assert_eq!(saved.assignee_property, "tag");
        let hits = list_boards("obsidian", &vault.to_string_lossy()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Code.md");
        assert_eq!(hits[0].id, saved.board_id);
        let _ = std::fs::remove_dir_all(&config);
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&vault);
    }
}
