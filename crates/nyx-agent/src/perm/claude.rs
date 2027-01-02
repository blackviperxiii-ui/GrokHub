// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! Read a project's `.claude/settings.json` permissions block. Nothing else.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::perm::rules::{parse_rule, Action, PatMode, Rule, Tool};

const MAX_BYTES: u64 = 1_048_576;

pub fn import_claude_json(text: &str) -> Vec<Rule> {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(perms) = value.get("permissions") else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    for (action, key) in [
        (Action::Allow, "allow"),
        (Action::Deny, "deny"),
        (Action::Ask, "ask"),
    ] {
        let Some(entries) = perms.get(key).and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            let Some(text) = entry.as_str() else {
                continue;
            };
            if let Ok(mut rule) = parse_rule(text, action) {
                translate_path(&mut rule);
                rules.push(rule);
            }
        }
    }
    rules
}

pub fn load_project(workspace: &Path) -> Option<Vec<Rule>> {
    let claude = workspace.join(".claude");
    let dir_meta = fs::symlink_metadata(&claude).ok()?;
    if !dir_meta.file_type().is_dir() {
        return None;
    }
    let path = claude.join("settings.json");
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    Some(import_claude_json(&text))
}

/// Rewrites a Claude Code path pattern into this engine's: `//abs` is
/// absolute, `/rel` starts at the project, and a bare name matches at any
/// depth. `source` keeps what the file says.
fn translate_path(rule: &mut Rule) {
    if !matches!(rule.tool, Tool::Read | Tool::Edit | Tool::Grep) || rule.mode != PatMode::Glob {
        return;
    }
    let Some(pattern) = rule.pattern.as_deref() else {
        return;
    };
    let pattern = pattern.replace('\\', "/");
    let wide = rule.action != Action::Allow;
    let translated = if let Some(abs) = pattern.strip_prefix("//") {
        absolute(abs, cfg!(windows))
    } else if pattern == "~"
        || pattern.starts_with("~/")
        || pattern.starts_with('!')
        || pattern.as_bytes().get(1) == Some(&b':')
    {
        return;
    } else {
        let body = pattern.trim_end_matches('/');
        let rel = if let Some(rel) = body.strip_prefix('/').or_else(|| body.strip_prefix("./")) {
            rel.to_string()
        } else if body.starts_with("**") || body.starts_with("..") {
            body.to_string()
        } else {
            let one_folder = body
                .strip_suffix("/**")
                .is_some_and(|dir| !dir.contains('/'));
            if !body.contains('/') || (wide && one_folder) {
                format!("**/{body}")
            } else {
                body.to_string()
            }
        };
        if rel.is_empty() {
            return;
        }
        rel
    };
    rule.pattern = Some(translated);
}

pub(super) fn absolute(abs: &str, windows: bool) -> String {
    if abs.starts_with("**") {
        return abs.to_string();
    }
    let (drive, rest) = abs.split_once('/').unwrap_or((abs, ""));
    if windows && drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic() {
        return format!("{drive}:/{rest}");
    }
    format!("/{abs}")
}
