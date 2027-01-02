use super::*;
use crate::gate;
use std::path::PathBuf;

/// Refuses a push to main, lets a beta push (or fetch) run, refuses any
/// other push, and leaves every other call alone.
fn pushes() -> Guard {
    Arc::new(|name: &str, arguments: &str, _: &Path| {
        let git = arguments.contains("git push") || arguments.contains("git fetch");
        if name != "run_terminal_command" || !git {
            return None;
        }
        Some(if arguments.contains("main") {
            Decision::Refuse("main is the main or default branch.".into())
        } else if arguments.contains("code/fix") {
            Decision::Run
        } else {
            Decision::Refuse(OTHER_PUSH.into())
        })
    })
}

const OTHER_PUSH: &str = "a push to another branch needs the person in the project chat.";

fn shell(command: &str) -> String {
    serde_json::json!({ "command": command }).to_string()
}

fn ws() -> PathBuf {
    std::env::temp_dir()
}

#[test]
fn no_guard_leaves_the_gate_as_it_was() {
    let args = shell("git push origin main");
    for base in [
        Decision::Run,
        Decision::Refuse(gate::unattended_deny("run_terminal_command")),
    ] {
        assert_eq!(
            apply(
                "cg-none",
                "run_terminal_command",
                &args,
                &ws(),
                None,
                base.clone()
            ),
            base
        );
    }
    assert!(!is_set("cg-none"));
}

#[test]
fn a_refusal_wins_even_over_always() {
    set("cg-refuse", Some(pushes()));
    let args = shell("git push origin main");
    assert_eq!(
        apply(
            "cg-refuse",
            "run_terminal_command",
            &args,
            &ws(),
            None,
            Decision::Run
        ),
        Decision::Refuse("main is the main or default branch.".into())
    );
    set("cg-refuse", None);
    assert_eq!(
        apply(
            "cg-refuse",
            "run_terminal_command",
            &args,
            &ws(),
            None,
            Decision::Run
        ),
        Decision::Run
    );
}

#[test]
fn an_allowed_call_and_push_run_without_a_card_and_others_are_refused() {
    set("cg-run", Some(pushes()));
    let ok = shell("git fetch origin code/fix");
    assert_eq!(
        apply(
            "cg-run",
            "run_terminal_command",
            &ok,
            &ws(),
            None,
            Decision::Run
        ),
        Decision::Run
    );
    // A push to the allowed branch runs too.
    let push = shell("git push origin code/fix");
    assert_eq!(
        apply(
            "cg-run",
            "run_terminal_command",
            &push,
            &ws(),
            None,
            Decision::Run
        ),
        Decision::Run
    );
    let other = shell("git push origin code/other");
    assert_eq!(
        apply(
            "cg-run",
            "run_terminal_command",
            &other,
            &ws(),
            None,
            Decision::Run
        ),
        Decision::Refuse(OTHER_PUSH.into())
    );
    // Not a push: the gate's answer stands.
    let test = shell("cargo test");
    assert_eq!(
        apply(
            "cg-run",
            "run_terminal_command",
            &test,
            &ws(),
            None,
            Decision::Refuse(gate::unattended_deny("run_terminal_command"))
        ),
        Decision::Refuse(gate::unattended_deny("run_terminal_command"))
    );
    set("cg-run", None);
}

#[test]
fn the_guard_never_loosens_a_refusal() {
    set("cg-plan", Some(pushes()));
    let ok = shell("git push origin code/fix");
    assert_eq!(
        apply(
            "cg-plan",
            "run_terminal_command",
            &ok,
            &ws(),
            None,
            Decision::Refuse("read-only in this phase".into())
        ),
        Decision::Refuse("read-only in this phase".into())
    );
    set("cg-plan", None);
}

#[test]
fn a_helper_uses_its_parent_chats_guard() {
    set("cg-parent", Some(pushes()));
    assert!(is_set("cg-parent/helper-1"));
    let args = shell("git push --force origin main");
    assert_eq!(
        apply(
            "cg-parent/helper-1/inner",
            "run_terminal_command",
            &args,
            &ws(),
            None,
            Decision::Run
        ),
        Decision::Refuse("main is the main or default branch.".into())
    );
    assert!(!is_set("cg-parentless"));
    set("cg-parent", None);
    assert!(!is_set("cg-parent/helper-1"));
}

/// Hard-action gate AC-4: every worker kind under a chat with a merge guard
/// inherits it (session id `parent/kind`), so `gh pr merge` and `git merge`
/// into the default stay refused for helpers too.
#[test]
fn every_worker_kind_inherits_the_parents_merge_guard() {
    const PR_MERGE: &str = "Merging a pull request is the person's call.";
    const ONTO_MAIN: &str = "Merging into main is the person's call.";
    let merges: Guard = Arc::new(|name: &str, arguments: &str, _: &Path| {
        if name == "merge_work" || name == "merge_subagent_work" {
            return Some(Decision::Refuse(ONTO_MAIN.into()));
        }
        if name != "run_terminal_command" {
            return None;
        }
        if arguments.contains("gh pr merge") || arguments.contains("/merge") {
            return Some(Decision::Refuse(PR_MERGE.into()));
        }
        if arguments.contains("git merge") || arguments.contains("git pull") {
            return Some(Decision::Refuse(ONTO_MAIN.into()));
        }
        None
    });
    let lead = "cg-merge-lead";
    set(lead, Some(merges));
    for kind in [
        "foreground-1",
        "background-1",
        "worktree-1",
        "continued-1",
        "local-model-1",
    ] {
        let helper = format!("{lead}/{kind}");
        assert!(is_set(&helper), "{kind}");
        assert_eq!(
            apply(
                &helper,
                "run_terminal_command",
                &shell("gh pr merge 12 --squash"),
                &ws(),
                None,
                Decision::Run
            ),
            Decision::Refuse(PR_MERGE.into()),
            "{kind}"
        );
        assert_eq!(
            apply(
                &helper,
                "run_terminal_command",
                &shell("git merge feature-x"),
                &ws(),
                None,
                Decision::Run
            ),
            Decision::Refuse(ONTO_MAIN.into()),
            "{kind}"
        );
        assert_eq!(
            apply(&helper, "merge_work", "{}", &ws(), None, Decision::Run),
            Decision::Refuse(ONTO_MAIN.into()),
            "{kind}"
        );
    }
    set(lead, None);
}

/// One scripted turn of the real loop: `command` runs once, then the model
/// answers. The tool's output.
fn turn(
    ws: &Path,
    session: &str,
    history: &mut Vec<crate::InputItem>,
    ask: &str,
    command: &str,
) -> String {
    struct Once(std::sync::Mutex<Option<crate::FunctionCall>>);
    impl crate::ModelClient for Once {
        fn stream(
            &self,
            _req: &crate::ResponsesRequest,
            _cancel: &crate::CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            Ok(match self.0.lock().unwrap().take() {
                Some(call) => crate::TurnOutput {
                    calls: vec![call],
                    ..Default::default()
                },
                None => crate::TurnOutput {
                    text: "done".into(),
                    ..Default::default()
                },
            })
        }
    }
    struct Never;
    impl crate::HaltCheck for Never {
        fn halted(&self) -> bool {
            false
        }
    }
    let id = format!("call-{}", history.len());
    let client = Once(std::sync::Mutex::new(Some(crate::FunctionCall {
        call_id: id.clone(),
        name: "run_terminal_command".into(),
        arguments: shell(command),
    })));
    let (cancel, steer) = (crate::CancelToken::new(), crate::SteerQueue::new());
    let input = crate::LoopIn {
        client: &client,
        workspace: ws,
        model: "grok-4.7",
        effort: None,
        system: "",
        conversation_id: session,
        max_turns: 4,
        usage_base: Default::default(),
        cancel: &cancel,
        steer: &steer,
        halt: &Never,
        gate: gate::Gate {
            mode: gate::PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        },
        desktop: None,
        permits: &crate::ClosedPermits,
        perms: None,
        context_length: 0,
        tasks: None,
        depth: 0,
        agent_id: None,
        shared_client: None,
        shared_permits: None,
        shared_desktop: None,
        plan: Default::default(),
    };
    crate::run_loop(&input, history, ask, None, &mut |_| {});
    history
        .iter()
        .find_map(|item| match item {
            crate::InputItem::FunctionCallOutput { call_id, output } if *call_id == id => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("the tool's output")
}

/// A repository on `code/fix` with a local bare origin. `(root, workspace)`.
fn repo(tag: &str) -> (PathBuf, PathBuf) {
    use crate::work::test_support::{git, git_repo};
    let root = crate::harness::test_dir(tag);
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("my-app");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(root.join("cfg")).unwrap();
    git(&root, &["init", "-q", "--bare", "origin.git"]);
    git_repo(&ws);
    git(&ws, &["checkout", "-q", "-b", "code/fix"]);
    git(&ws, &["branch", "code/other"]);
    let origin = root.join("origin.git");
    git(&ws, &["remote", "add", "origin", origin.to_str().unwrap()]);
    (root, ws)
}

fn on_origin(root: &Path) -> String {
    crate::work::test_support::git(
        &root.join("origin.git"),
        &["for-each-ref", "--format=%(refname)"],
    )
    .trim()
    .to_string()
}

#[test]
fn go_ahead_after_a_refused_push_allows_that_push_only() {
    let (root, ws) = repo("cg-go-ahead");
    let _cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
    let session = format!("cg-go-ahead-{}", std::process::id());
    let push = "git push origin code/fix";
    let mut history = Vec::new();
    let out = turn(&ws, &session, &mut history, "Fix the failing test", push);
    assert!(out.contains("has not asked for it"), "{out}");
    assert_eq!(on_origin(&root), "");

    let mut other = history.clone();
    let out = turn(
        &ws,
        &session,
        &mut other,
        "go ahead",
        "git push origin code/other",
    );
    assert!(out.contains("has not asked for it"), "{out}");
    assert_eq!(on_origin(&root), "");

    let mut later = history.clone();
    turn(&ws, &session, &mut later, "What changed?", "git status");
    let out = turn(&ws, &session, &mut later, "yes", push);
    assert!(out.contains("has not asked for it"), "{out}");

    let out = turn(&ws, &session, &mut history, "go ahead", push);
    assert!(!out.contains("has not asked for it"), "{out}");
    assert_eq!(on_origin(&root), "refs/heads/code/fix");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_push_the_project_guard_approves_runs_unasked() {
    let (root, ws) = repo("cg-guarded");
    let _cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
    let session = format!("cg-guarded-{}", std::process::id());
    set(&session, Some(pushes()));
    let mut history = Vec::new();
    let ask = "Fix the failing test";

    let out = turn(
        &ws,
        &session,
        &mut history,
        ask,
        "git push origin code/other",
    );
    assert!(out.contains(OTHER_PUSH), "{out}");
    // Something else hard in the same command still needs the person.
    let out = turn(
        &ws,
        &session,
        &mut history,
        ask,
        "git push origin code/fix && gh pr merge 3",
    );
    assert!(out.contains("has not asked for it"), "{out}");
    assert_eq!(on_origin(&root), "");

    let out = turn(&ws, &session, &mut history, ask, "git push origin code/fix");
    assert!(!out.contains("has not asked for it"), "{out}");
    assert_eq!(on_origin(&root), "refs/heads/code/fix");
    set(&session, None);
    let _ = std::fs::remove_dir_all(&root);
}

/// An unattended run powers off or partitions only when its job text asks.
/// Neither looser consent matching, a "yes" nor an approved push lifts that.
#[test]
fn an_unattended_os_command_still_needs_its_job_to_ask() {
    use crate::client::{ContentPart, InputItem};
    use crate::harness::provenance;
    let (root, ws) = repo("cg-unattended");
    let _cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
    let session = format!("cg-unattended-{}", std::process::id());
    set(&session, Some(pushes()));
    let verdict = |attended: bool, command: &str| {
        let gate = gate::Gate {
            mode: gate::PermMode::Always,
            readonly_session: false,
            attended,
            desktop: false,
        };
        let args = shell(command);
        let base = gate::decide_with(&gate, "run_terminal_command", &args, true, None, &ws, None);
        apply(&session, "run_terminal_command", &args, &ws, None, base)
    };
    let refused = |command: &str| {
        matches!(verdict(false, command), Decision::Refuse(why)
            if why.contains("the job this unattended run follows doesn't ask for it"))
    };
    let user = |text: &str| InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText(text.into())],
    };

    for (command, job) in [
        ("sudo reboot", "Check whether the machine rebooted"),
        (
            "sudo reboot",
            "Rebooting the server is something I don't want",
        ),
        ("sudo reboot", "Restart the service, not the computer"),
        ("sudo fdisk /dev/sdb", "Report which disks were formatted"),
        ("git push origin code/fix && sudo reboot", "Push the fix"),
    ] {
        let _ask = provenance::ask_for_test(job);
        assert!(refused(command), "{command} after {job}");
    }

    // A "yes" after the same call was refused for want of consent.
    let command = "sudo fdisk /dev/sdb";
    let args = shell(command);
    let crate::harness::GateOutcome::Refuse { reason } =
        crate::harness::decide(crate::harness::Step::Tool {
            name: "run_terminal_command",
            arguments: &args,
        })
    else {
        panic!("a raw disk write needs consent outside a run");
    };
    let history = [
        user("Check the logs"),
        InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "run_terminal_command".into(),
            arguments: args.clone(),
        },
        InputItem::FunctionCallOutput {
            call_id: "c1".into(),
            output: reason,
        },
        user("yes"),
    ];
    {
        let _ask = provenance::begin(&history, &[], &ws, 0);
        assert!(provenance::agreed_to("run_terminal_command", &args));
        assert!(refused(command));
        assert_eq!(verdict(true, command), Decision::Run);
    }

    let _ask = provenance::ask_for_test("Reboot the machine at 3am");
    assert_eq!(verdict(false, "sudo reboot"), Decision::Run);
    set(&session, None);
    let _ = std::fs::remove_dir_all(&root);
}
