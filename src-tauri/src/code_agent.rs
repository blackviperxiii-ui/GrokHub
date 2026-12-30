//! The agent drives a project chat.
//!
//! - The always-on bundled vstack skills are in a project chat's rules, so
//!   the agent follows them whenever it codes, and the rest are listed by name
//!   for the skill tool. They can't be switched off and still don't show on
//!   the Skills tab.
//! - The agent's own `git push` goes through the project chat push guard
//!   (`nyx_code::chat_push`, on `ship::guard`): never main, the default
//!   branch or a force-push. A push it lets through runs with no card.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nyx_agent::code_guard;
use nyx_agent::code_guard::Decision;
use nyx_code::chat_push::{self, Verdict};

/// The tools that run a shell command the agent wrote.
const SHELL_TOOLS: &[&str] = &["run_terminal_command", "monitor"];

pub const SKILLS_HEAD: &str = "## Coding skills (always on in a project chat)";
pub const SKILLS_NOTE: &str = "This chat has a project attached. Follow these built-in skills whenever you code here; they are always loaded and can't be switched off.";
pub const MORE_HEAD: &str = "### More built-in skills";
pub const MORE_NOTE: &str = "Load one of these with the skill tool when it fits the task.";
pub const PUSH_NOTE: &str = "Push with `git push origin <branch>` (or `git push origin HEAD`) on its own. The push guard checks every push: never main or the default branch, never a force-push, and a form it can't read is refused.";
pub const DO_THE_WORK_NOTE: &str = "A card's commands are the task: run them with run_terminal_command and report the output you saw, not what you would expect it to be.";
pub const BOARD_MCP_NOTE: &str = "When the ask is about the Notion Command Center or a board card assigned to you, call a Notion connector tool first (search or query). Do not search the repo for the card.";

/// Project chat identity: the companion's name, so Assigned-to-you cards are yours.
/// Chat personality tone stays out; only who you are goes in (Order 0.109).
pub fn code_identity_block() -> String {
    let name = nyx_core::brand::companion_name();
    format!(
        "You are {name}. Cards and board work assigned to {name} are yours. {DO_THE_WORK_NOTE} {BOARD_MCP_NOTE}"
    )
}

/// A skill's text without its `---` front matter.
fn body(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("---") else {
        return text.trim();
    };
    match rest.split_once("\n---") {
        Some((_, after)) => after.trim_start_matches(['\r', '\n']).trim(),
        None => text.trim(),
    }
}

/// A skill's `---` front matter, or "" without one.
fn front(text: &str) -> &str {
    text.strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---"))
        .map_or("", |(front, _)| front)
}

/// A skill's `description:` front matter line, or "" without one.
fn description(text: &str) -> &str {
    front(text)
        .lines()
        .find_map(|line| line.strip_prefix("description:"))
        .map(|v| v.trim().trim_matches('"'))
        .unwrap_or("")
}

/// Upstream marks some skills to start only when the user asks for them.
fn user_only(text: &str) -> bool {
    front(text)
        .lines()
        .any(|line| line.trim() == "disable-model-invocation: true")
}

/// The block a project chat's rules carry: the always-on bundled skills in
/// full, then one line for each other bundled skill the model may load itself.
/// A skill upstream marks user-only still loads when the user names it.
pub fn skills_block() -> String {
    let mut out = format!("{SKILLS_HEAD}\n\n{SKILLS_NOTE}\n\n{PUSH_NOTE}");
    let always = nyx_agent::active_always_on();
    for name in &always {
        if let Some(text) = nyx_agent::builtin_text(name) {
            out.push_str(&format!("\n\n### {name}\n\n{}", body(&text)));
        }
    }
    out.push_str(&format!("\n\n{MORE_HEAD}\n\n{MORE_NOTE}\n"));
    for (name, text) in nyx_agent::active_builtin_bodies() {
        if !always.contains(&name.as_str()) && !user_only(&text) {
            out.push_str(&format!("\n- {name}: {}", description(&text)));
        }
    }
    out
}

/// The shell command in a tool call's arguments, with the folder it runs in.
fn command_of(arguments: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(arguments).ok()?;
    nyx_agent::command_with_dir(&v)
}

/// What the push guard says about one tool call, `None` when it isn't a push.
pub fn check(config_dir: &Path, name: &str, arguments: &str, workspace: &Path) -> Option<Decision> {
    if !SHELL_TOOLS.contains(&name) {
        return None;
    }
    let command = command_of(arguments)?;
    let cfg = nyx_code::ship::load_from_shell_json(config_dir);
    Some(
        match chat_push::decide(config_dir, workspace, &cfg, &command)? {
            Verdict::Run => Decision::Run,
            Verdict::Refuse(why) => Decision::Refuse(why),
        },
    )
}

/// Turns only the push guard on (`coding`); a chat with a project attached
/// uses [`bind_project`]. Otherwise marks a normal Chat session
/// isolated from coding/repo/shell tools and repository context.
pub fn bind(config_dir: &Path, conversation_id: &str, coding: bool) {
    let guard: Option<code_guard::Guard> = coding.then(|| {
        let dir: PathBuf = config_dir.to_path_buf();
        Arc::new(move |name: &str, arguments: &str, workspace: &Path| {
            check(&dir, name, arguments, workspace)
        }) as code_guard::Guard
    });
    code_guard::set(conversation_id, guard);
    code_guard::set_chat_only(conversation_id, !coding);
    code_guard::set_project_chat(conversation_id, false);
}

/// The tools that land a helper's work in the checked-out branch.
const MERGE_TOOLS: &[&str] = &["merge_work", "merge_subagent_work"];

/// What the merge guard says about one tool call from a Chat with a project
/// attached: `Some(Refuse)` when it merges into a protected branch or merges
/// a pull request, which is the person's to do (`nyx_code::chat_merge`).
pub fn merge_check(
    config_dir: &Path,
    name: &str,
    arguments: &str,
    workspace: &Path,
) -> Option<Decision> {
    let cfg = nyx_code::ship::load_from_shell_json(config_dir);
    if MERGE_TOOLS.contains(&name) {
        return nyx_code::chat_merge::landing(workspace, &cfg).map(Decision::Refuse);
    }
    if !SHELL_TOOLS.contains(&name) {
        return None;
    }
    let command = command_of(arguments)?;
    nyx_code::chat_merge::decide(workspace, &cfg, &command).map(Decision::Refuse)
}

/// Gives a Chat with a project attached full coding power: the
/// coding rules and tools, and git writes through the push guard. Merges
/// into a protected branch stay with the person.
pub fn bind_project(config_dir: &Path, conversation_id: &str) {
    let dir: PathBuf = config_dir.to_path_buf();
    let guard = Arc::new(move |name: &str, arguments: &str, workspace: &Path| {
        merge_check(&dir, name, arguments, workspace)
            .or_else(|| check(&dir, name, arguments, workspace))
    }) as code_guard::Guard;
    code_guard::set(conversation_id, Some(guard));
    code_guard::set_chat_only(conversation_id, false);
    code_guard::set_project_chat(conversation_id, true);
}

#[cfg(test)]
#[path = "code_agent_tests.rs"]
mod tests;
