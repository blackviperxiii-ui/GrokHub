//! The push and the pull request from the agent window's Tasks panel, after
//! the commit made there. Each runs on the person's click, with no confirm,
//! and each runs every check below again inside the call that acts; what the
//! page showed is never trusted.
//!
//! What is pushed is the commit the Tasks panel made, by its id, never
//! `HEAD`: HEAD must still be that commit on the branch it was made on, the
//! commits it adds on top of the session's start must be the ones on record,
//! the folder must hold nothing it left out, its review must be the one it
//! was made from or a review of the commit itself, with every blocker
//! waived, no helper work may be open, and the repository's own git config
//! must name no unusual program or transport. A pull request
//! also needs the push to have gone through, and right before gh starts,
//! origin's branch must still be that commit: gh opens the pull request for
//! whatever the branch on origin holds.
//!
//! When HEAD is a commit made elsewhere (by the agent or by hand), that
//! commit is pushed by its id through the same push guard, once the project
//! is settled and no review of it has an open blocker.
//!
//! Every git call that reads the project for these checks is one of
//! `nyx_agent::ship_tree`'s, with replace refs and grafts off.

use crate::commit::unread;
use crate::ship::{self, Action, CodeShip, Plan, Probe};
use nyx_agent::review::{self, Shipped};
use nyx_agent::ship_tree::{self, same_folder};
use std::path::Path;

const OTHER_FOLDER: &str = "The commit was made in another project folder.";
const HISTORY: &str =
    "The history under the commit changed since it was made; push from your terminal.";
const FILES_LEFT: &str =
    "Files changed since the commit. Commit them, or put them back, before a push.";
const NO_REVIEW: &str = "The review the commit was made from is no longer on record.";
const OTHER_REVIEW: &str = "The review on record is not the one the commit was made from.";
const NOT_PUSHED: &str = "Push the commit first: the pull request is opened for it.";

fn counted(count: u32, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// The commit a push sends.
struct Target {
    sha: String,
    /// None on a detached HEAD, which the push guard refuses.
    branch: Option<String>,
    /// The record of the commit made here, when it is that commit.
    made_here: Option<Shipped>,
}

/// Runs every check of a push, or of a pull request, of the commit HEAD
/// names in `folder`. That commit when they all pass, else the sentence of
/// the first that does not.
fn gate(folder: &Path, session: &str, action: Action) -> Result<Target, String> {
    // 1. The commit made here, in this repository.
    let record = review::shipped_for(session)
        .map_err(|err| format!("The commit's record can't be read: {err}"))?;
    let (top, head) = ship_tree::head(folder).map_err(|err| unread(&err))?;
    if record
        .as_ref()
        .is_some_and(|shipped| !same_folder(Path::new(&shipped.project), &top))
    {
        return Err(OTHER_FOLDER.into());
    }
    // 7, first: a program the repository's config names stops every read
    // below. It is read again right before git or gh is spawned.
    if let Some(key) = ship_tree::untrusted_config(&top).map_err(|err| unread(&err))? {
        return Err(ship::untrusted_sentence(&key));
    }
    let Some(shipped) = record.filter(|shipped| shipped.sha == head) else {
        return made_elsewhere(folder, &top, head, session, action);
    };
    // 2. HEAD is that commit, on its branch.
    if ship_tree::branch(&top)
        .map_err(|err| unread(&err))?
        .as_deref()
        != Some(&shipped.branch)
    {
        return Err(format!(
            "The commit was made on {}, which is not checked out now.",
            shipped.branch
        ));
    }
    // 3. It adds exactly the commits on record on top of the session's start.
    let since = match ship_tree::commits_since(&top, &shipped.base, &shipped.sha) {
        Ok(commits) => commits,
        Err(err) if err == ship_tree::NOT_AN_ANCESTOR => return Err(HISTORY.into()),
        Err(err) => return Err(unread(&err)),
    };
    if !since
        .iter()
        .map(|commit| &commit.sha)
        .eq(shipped.commits.iter())
    {
        return Err(HISTORY.into());
    }
    // 4. Nothing in the folder was left out of it.
    let snap = ship_tree::snapshot(folder).map_err(|err| unread(&err))?;
    if snap.tree != shipped.tree {
        return Err(FILES_LEFT.into());
    }
    // 5. Its review is the one it was made from, or a review of the commit
    // itself ("Review again" after the commit), every blocker waived.
    let review = review::review_for(session)
        .map_err(|err| format!("The review can't be read: {err}"))?
        .ok_or(NO_REVIEW)?;
    let made_from = review.head == shipped.parent;
    let of_commit = review.head == shipped.sha
        && review.base == shipped.base
        && review.commits == shipped.commits;
    if !same_folder(Path::new(&review.project), &top)
        || review.tree != shipped.tree
        || !(made_from || of_commit)
    {
        return Err(OTHER_REVIEW.into());
    }
    let open = review.open_blockers();
    if open > 0 {
        return Err(format!("The review found {}.", counted(open, "blocker")));
    }
    // 6. No helper work is open. The shell adds the agent's own turn.
    nyx_agent::settled(session, folder)?;
    // 9. A pull request is opened for a commit that was pushed.
    if action == Action::Pr && !shipped.pushed {
        return Err(NOT_PUSHED.into());
    }
    Ok(Target {
        sha: shipped.sha.clone(),
        branch: Some(shipped.branch.clone()),
        made_here: Some(shipped),
    })
}

/// The checks for a commit made outside the panel. The push guard judges
/// the branch and the host.
fn made_elsewhere(
    folder: &Path,
    top: &Path,
    head: String,
    session: &str,
    action: Action,
) -> Result<Target, String> {
    let review =
        review::review_for(session).map_err(|err| format!("The review can't be read: {err}"))?;
    if let Some(review) = review.filter(|review| same_folder(Path::new(&review.project), top)) {
        let open = review.open_blockers();
        // The review is of this commit, or of the files it was made from.
        if open > 0
            && (review.head == head
                || ship_tree::snapshot(folder)
                    .map_err(|err| unread(&err))?
                    .tree
                    == review.tree)
        {
            return Err(format!("The review found {}.", counted(open, "blocker")));
        }
    }
    nyx_agent::settled(session, folder)?;
    let branch = ship_tree::branch(top).map_err(|err| unread(&err))?;
    if let (Action::Pr, Some(branch)) = (action, &branch) {
        let there = ship_tree::tip_of(top, &format!("refs/remotes/origin/{branch}"))
            .map_err(|err| unread(&err))?;
        if there.as_deref() != Some(head.as_str()) {
            return Err(NOT_PUSHED.into());
        }
    }
    Ok(Target {
        sha: head,
        branch,
        made_here: None,
    })
}

/// A plan that does not run, and why.
fn refused(folder: &Path, cfg: &CodeShip, action: Action, why: String) -> Plan {
    Plan {
        action,
        branch: ship::current_branch(folder),
        command: String::new(),
        blocked: Some(why),
        auto_base: cfg.auto_base.clone(),
        app_made: false,
        pr_url: None,
        skips_hook: false,
    }
}

/// What the Tasks panel's push, or its pull request, of the session's
/// commit in `folder` would run, with the exact command.
/// Read only.
pub fn plan(
    config_dir: &Path,
    folder: &Path,
    session: &str,
    cfg: &CodeShip,
    action: Action,
) -> Plan {
    plan_with(config_dir, folder, session, cfg, action, None)
}

pub(crate) fn plan_with(
    config_dir: &Path,
    folder: &Path,
    session: &str,
    cfg: &CodeShip,
    action: Action,
    probe: Probe,
) -> Plan {
    let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
    match gate(folder, session, action) {
        Ok(target) => {
            let mut plan = ship::plan_at_with(config_dir, folder, cfg, action, &target.sha, probe);
            if target.made_here.is_none() && plan.blocked.is_some() {
                plan.command.clear();
            }
            plan
        }
        Err(why) => refused(folder, cfg, action, why),
    }
}

/// Pushes the session's commit in `folder`, or opens its pull request, with
/// no confirm. Every check runs again here; `command`, when given, must be
/// the exact command the panel showed. A push that went through is kept on
/// the commit's record, which a pull request needs.
pub fn push_with(
    config_dir: &Path,
    folder: &Path,
    session: &str,
    cfg: &CodeShip,
    action: Action,
    command: Option<&str>,
) -> Result<ship::Shipped, String> {
    push_probed(config_dir, folder, session, cfg, action, command, None)
}

pub(crate) fn push_probed(
    config_dir: &Path,
    folder: &Path,
    session: &str,
    cfg: &CodeShip,
    action: Action,
    command: Option<&str>,
    probe: Probe,
) -> Result<ship::Shipped, String> {
    let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
    let shipped = gate(folder, session, action)?;
    // gh opens the pull request for what origin's branch holds, so it must
    // be the commit made here.
    if let (Action::Pr, Some(branch)) = (action, &shipped.branch) {
        if ship::origin_branch(folder, branch)?.as_deref() != Some(shipped.sha.as_str()) {
            let which = match shipped.made_here {
                Some(_) => "the commit made here",
                None => "the commit checked out here",
            };
            return Err(format!(
                "{branch} on origin is not {which}; open the pull request from your terminal."
            ));
        }
    }
    let mut done = ship::ship_at_with(
        config_dir,
        folder,
        cfg,
        action,
        &shipped.sha,
        command,
        probe,
    )?;
    if let Some(record) = shipped
        .made_here
        .filter(|record| action == Action::Push && done.exit == 0 && !record.pushed)
    {
        let pushed = Shipped {
            pushed: true,
            ..record
        };
        if let Err(err) = review::note_shipped(session, &pushed) {
            done.summary.push_str(&format!(
                " Its record could not be kept ({err}), so open the pull request from your terminal."
            ));
        }
    }
    Ok(done)
}

#[cfg(test)]
#[path = "push_tests.rs"]
mod tests;
