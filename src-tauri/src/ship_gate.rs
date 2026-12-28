//! The checks on a session's change before it can be committed, as the Tasks
//! panel reads them, and the clicks that act on them: Commit and Waive, then
//! Push and Open PR for the commit made there. The checks and the steps
//! themselves are `nyx_code::commit`'s and `nyx_code::push`'s; this
//! adds what only the shell knows, which is whether a turn of the session
//! runs now. While one runs, nothing is committed, waived, pushed or opened,
//! no commit is reverted and no conflict is resolved.

use std::path::Path;

use crate::code_commit::{self, Committed, Draft, ShipStatus};
use crate::code_conflict::{self, Conflicts, Pick, Picked};
use crate::code_push;
use crate::code_rollback::{self, RevertPlan, Reverted, Seen};
use crate::code_secrets::Keychain;
use crate::code_ship::{self, Action, CodeShip, Plan};

/// The agent may still be changing the files the checks read.
pub const IN_TURN: &str = "Wait for the agent to finish its turn.";

/// The checks on the change of `conversation_id` in `folder`, with the
/// project's secret values read from the keychain.
pub fn status(
    config_dir: &Path,
    folder: &Path,
    conversation_id: &str,
    cfg: &CodeShip,
    draft: &Draft,
) -> ShipStatus {
    let mut status =
        code_commit::status_for(config_dir, folder, conversation_id, cfg, &Keychain, draft);
    if crate::helper_asks::in_turn(conversation_id) {
        status.blocked.insert(0, IN_TURN.into());
        if let Some(plan) = status.commit.as_mut() {
            plan.confirm = None;
        }
    }
    status
}

/// Commit: the session's change becomes one commit, after the person's yes
/// to the exact text the confirm showed. Every check runs again first.
pub fn commit(
    config_dir: &Path,
    folder: &Path,
    conversation_id: &str,
    cfg: &CodeShip,
    draft: &Draft,
    confirmed: bool,
    command: Option<&str>,
) -> Result<Committed, String> {
    if crate::helper_asks::in_turn(conversation_id) {
        return Err(IN_TURN.into());
    }
    let done = code_commit::commit_with(
        config_dir,
        folder,
        conversation_id,
        cfg,
        &Keychain,
        draft,
        confirmed,
        command,
    );
    crate::task_feed::touch(conversation_id);
    done
}

/// Waive: the person ships with the blocker at `index` of the review of the
/// tree `tree`, written at `at_ms`, open.
pub fn waive(
    config_dir: &Path,
    folder: &Path,
    conversation_id: &str,
    cfg: &CodeShip,
    tree: &str,
    at_ms: u64,
    index: u32,
) -> Result<(), String> {
    if crate::helper_asks::in_turn(conversation_id) {
        return Err(IN_TURN.into());
    }
    let done = code_commit::waive(config_dir, folder, conversation_id, cfg, tree, at_ms, index);
    crate::task_feed::touch(conversation_id);
    done
}

/// What the Tasks panel's push of the session's commit, or its PR, would
/// run. Read only.
pub fn push_plan(
    config_dir: &Path,
    folder: &Path,
    conversation_id: &str,
    cfg: &CodeShip,
    action: Action,
) -> Plan {
    let mut plan = code_push::plan(config_dir, folder, conversation_id, cfg, action);
    if crate::helper_asks::in_turn(conversation_id) {
        plan.blocked = Some(IN_TURN.into());
    }
    plan
}

/// Push or Open PR, with no confirm. Every check runs again first. An opened
/// PR's link goes to the board card the session was started for, if any.
pub fn push(
    config_dir: &Path,
    folder: &Path,
    conversation_id: &str,
    cfg: &CodeShip,
    action: Action,
    command: Option<&str>,
) -> Result<code_ship::Shipped, String> {
    if crate::helper_asks::in_turn(conversation_id) {
        return Err(IN_TURN.into());
    }
    let done = code_push::push_with(config_dir, folder, conversation_id, cfg, action, command);
    let pr_opened = done
        .as_ref()
        .ok()
        .filter(|ran| action == Action::Pr && ran.exit == 0);
    if let Some(opened) = pr_opened {
        crate::board_watch_cmd::pr_opened(config_dir, conversation_id, &opened.output);
    }
    crate::task_feed::touch(conversation_id);
    done
}

/// What reverting the commit `sha` would run. Read only.
pub fn revert_plan(
    config_dir: &Path,
    folder: &Path,
    conversation_id: &str,
    cfg: &CodeShip,
    sha: &str,
) -> RevertPlan {
    let mut plan = code_rollback::plan(config_dir, folder, cfg, sha);
    if crate::helper_asks::in_turn(conversation_id) {
        plan.blocked = Some(IN_TURN.into());
    }
    plan
}

/// Revert the commit `sha`, after the person's yes to what `seen` holds.
pub fn revert(
    config_dir: &Path,
    folder: &Path,
    conversation_id: &str,
    cfg: &CodeShip,
    sha: &str,
    confirmed: bool,
    seen: &Seen,
) -> Result<Reverted, String> {
    if crate::helper_asks::in_turn(conversation_id) {
        return Err(IN_TURN.into());
    }
    let done = code_rollback::revert(config_dir, folder, cfg, sha, confirmed, seen);
    crate::task_feed::touch(conversation_id);
    done
}

/// Write one version of a file in conflict.
pub fn conflict_pick(
    config_dir: &Path,
    folder: &Path,
    conversation_id: &str,
    path: &str,
    pick: Pick,
) -> Result<Picked, String> {
    if crate::helper_asks::in_turn(conversation_id) {
        return Err(IN_TURN.into());
    }
    code_conflict::pick(config_dir, folder, path, pick)
}

/// Mark one file in conflict resolved.
pub fn conflict_resolved(
    folder: &Path,
    conversation_id: &str,
    path: &str,
) -> Result<Conflicts, String> {
    if crate::helper_asks::in_turn(conversation_id) {
        return Err(IN_TURN.into());
    }
    let done = code_conflict::mark_resolved(folder, path);
    crate::task_feed::touch(conversation_id);
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_turn_blocks_first_and_its_end_clears_the_block() {
        let base = std::env::temp_dir().join(format!(
            "gh-ship-gate-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        // A folder with no repository: the read stops before the keychain.
        let folder = base.join("plain");
        std::fs::create_dir_all(&folder).unwrap();
        let chat = format!("ship-gate-{}", nyx_core::now_ms());
        let read = || {
            status(
                &base.join("cfg"),
                &folder,
                &chat,
                &CodeShip::default(),
                &Draft::default(),
            )
        };
        assert_eq!(
            read(),
            ShipStatus {
                blocked: vec!["This folder is not a git repository.".into()],
                checks: None,
                commit: None,
                shipped: None,
            }
        );
        crate::helper_asks::turn_started(&chat);
        assert_eq!(
            read().blocked,
            [
                "Wait for the agent to finish its turn.",
                "This folder is not a git repository.",
            ]
        );
        crate::helper_asks::turn_ended(&chat);
        assert_eq!(read().blocked, ["This folder is not a git repository."]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn commit_and_waive_wait_for_the_turn_and_then_run_every_check() {
        let base = std::env::temp_dir().join(format!(
            "gh-ship-gate-act-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let folder = base.join("plain");
        std::fs::create_dir_all(&folder).unwrap();
        let cfg = base.join("cfg");
        let chat = format!("ship-gate-act-{}", nyx_core::now_ms());
        let commit_it = || {
            commit(
                &cfg,
                &folder,
                &chat,
                &CodeShip::default(),
                &Draft::default(),
                true,
                Some("commit"),
            )
        };
        let waive_it = || waive(&cfg, &folder, &chat, &CodeShip::default(), "abc", 1, 0);
        crate::helper_asks::turn_started(&chat);
        assert_eq!(
            commit_it(),
            Err("Wait for the agent to finish its turn.".to_string())
        );
        assert_eq!(
            waive_it(),
            Err("Wait for the agent to finish its turn.".to_string())
        );
        crate::helper_asks::turn_ended(&chat);
        assert_eq!(
            commit_it(),
            Err("This folder is not a git repository.".to_string())
        );
        assert_eq!(
            waive_it(),
            Err("There is no review to waive a finding of.".to_string())
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn push_and_pr_wait_for_the_turn_and_then_run_every_check() {
        let base = std::env::temp_dir().join(format!(
            "gh-ship-gate-push-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let folder = base.join("plain");
        std::fs::create_dir_all(&folder).unwrap();
        let cfg = base.join("cfg");
        let chat = format!("ship-gate-push-{}", nyx_core::now_ms());
        let none = "Commit the change here first: only the commit made here is pushed.";
        crate::helper_asks::turn_started(&chat);
        for action in [Action::Push, Action::Pr] {
            let plan = push_plan(&cfg, &folder, &chat, &CodeShip::default(), action);
            assert_eq!(plan.blocked.as_deref(), Some(IN_TURN));
            assert_eq!(plan.command, "");
            assert_eq!(
                push(
                    &cfg,
                    &folder,
                    &chat,
                    &CodeShip::default(),
                    action,
                    Some("git push")
                ),
                Err("Wait for the agent to finish its turn.".to_string())
            );
        }
        crate::helper_asks::turn_ended(&chat);
        for action in [Action::Push, Action::Pr] {
            let plan = push_plan(&cfg, &folder, &chat, &CodeShip::default(), action);
            assert_eq!(plan.blocked.as_deref(), Some(none));
            for command in [Some("git push"), None] {
                assert_eq!(
                    push(&cfg, &folder, &chat, &CodeShip::default(), action, command),
                    Err(none.to_string())
                );
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_revert_and_a_conflict_pick_wait_for_the_turn() {
        let base = std::env::temp_dir().join(format!(
            "gh-ship-gate-revert-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let folder = base.join("plain");
        std::fs::create_dir_all(&folder).unwrap();
        let cfg = base.join("cfg");
        let chat = format!("ship-gate-revert-{}", nyx_core::now_ms());
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let seen: Seen = serde_json::from_value(serde_json::json!({
            "revertCommand": format!("git revert --no-edit {sha}"),
            "pushCommand": null,
            "backup": "nyx-backup/fix-0123456789ab",
        }))
        .unwrap();
        let ship = CodeShip::default();
        let revert_it = || revert(&cfg, &folder, &chat, &ship, sha, true, &seen);
        let pick_it = || conflict_pick(&cfg, &folder, &chat, "a.txt", Pick::Ours);
        let resolve_it = || conflict_resolved(&folder, &chat, "a.txt");
        let wait = Err("Wait for the agent to finish its turn.".to_string());
        crate::helper_asks::turn_started(&chat);
        assert_eq!(
            revert_plan(&cfg, &folder, &chat, &ship, sha)
                .blocked
                .as_deref(),
            Some("Wait for the agent to finish its turn.")
        );
        assert_eq!(revert_it().map(|_| ()), wait);
        assert_eq!(pick_it().map(|_| ()), wait);
        assert_eq!(resolve_it().map(|_| ()), wait);
        crate::helper_asks::turn_ended(&chat);
        // The turn is over, so the folder itself is what refuses now.
        for refused in [
            revert_it().map(|_| ()),
            pick_it().map(|_| ()),
            resolve_it().map(|_| ()),
        ] {
            assert!(refused.is_err());
            assert_ne!(refused, wait);
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
