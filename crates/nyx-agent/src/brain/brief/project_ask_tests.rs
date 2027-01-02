use serde_json::json;

use crate::brain::{Brief, BriefInput, Intent};
use crate::checkpoint::project_turn_tests::{put, read, sh, Chat, FakeGo, Step, GO_REPO};

const MISMATCHED: &[&str] = &[
    "Code changes.",
    "Research. Gather sources",
    "enough sources",
    "claims cited",
    "\"it builds\"",
    "\"tests pass\"",
    "report_findings",
    "Work through the checklist",
];

fn style_and_steps(context: &str) -> String {
    context
        .lines()
        .filter(|l| {
            l.starts_with("Talk style for this turn:")
                || l.starts_with("Steps for this turn:")
                || l.starts_with("Cover:")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn brief(text: &str, code_project: bool) -> Brief {
    crate::brain::classify(
        &BriefInput {
            text,
            code_project,
            ..Default::default()
        },
        None,
    )
}

#[test]
fn asks_that_build_nothing_end_on_the_first_reply() {
    let _go = FakeGo::install("f2-asks");
    let write = (
        "write",
        json!({"path": "README.md", "content": "# ex\nAdd adds.\n"}),
    );
    let cases: Vec<(&str, Vec<Step>, &str, &str)> = vec![
        (
            "Update the README to mention the Add function",
            vec![read("README.md"), write, read("README.md")],
            "The README now mentions the Add function.",
            "documentation.",
        ),
        (
            "Investigate how the Add function is used across this codebase and summarize",
            vec![read("a.go"), ("grep", json!({"pattern": "Add"}))],
            "Add is defined in a.go and used only by TestAdd in a_test.go.",
            "a code investigation.",
        ),
        (
            "Explain how this codebase is structured",
            vec![read("a.go"), read("go.mod")],
            "One package ex with Add.",
            "a code investigation.",
        ),
        (
            "Review my changes on this branch for bugs",
            vec![sh("git diff"), read("a.go")],
            "No bugs found in the diff.",
            "a code review.",
        ),
        (
            "Review the change: start one helper with type review, then tell me what it found.",
            vec![sh("git diff"), read("a.go")],
            "The change looks fine.",
            "a code review.",
        ),
        (
            "Make a plan for adding a cache layer to this service, do not change any code yet",
            vec![read("a.go")],
            "1. Add a map. 2. Wrap Add.",
            "a plan for code.",
        ),
        (
            "Commit my changes with the message \"wip\"",
            vec![sh("git status"), sh("git commit --allow-empty -m wip")],
            "Committed as wip.",
            "a commit.",
        ),
        (
            "Run the tests and tell me what fails",
            vec![sh("go test ./...")],
            "TestAdd fails with bad.",
            "a code investigation.",
        ),
    ];
    for (i, (ask, steps, reply, style)) in cases.into_iter().enumerate() {
        let mut chat = Chat::project(&format!("f2-ask{i}"), GO_REPO);
        put(&chat.ws, "README.md", "# ex\n");
        crate::work::test_support::git_repo(&chat.ws);
        let want = steps.len() + 1;
        let turn = chat.turn_saying(ask, steps, reply);
        let shown = style_and_steps(&turn.context);
        assert!(
            shown.contains(&format!("Talk style for this turn: {style}")),
            "{ask}: {shown}"
        );
        for bad in MISMATCHED {
            assert!(!shown.contains(bad), "{ask}: {shown}");
        }
        assert_eq!(turn.calls, want, "{ask}: {turn:?}");
        assert_eq!(turn.notes, Vec::<String>::new(), "{ask}");
        assert_eq!(turn.reply, reply, "{ask}");
        assert_eq!(brief(ask, true).done, Vec::<String>::new(), "{ask}");
    }
}

#[test]
fn web_research_keeps_its_style_without_enforcement() {
    let mut chat = Chat::project("f2-web", GO_REPO);
    let ask = "Research the best Go testing libraries for this project and compare them";
    let turn = chat.turn_saying(
        ask,
        vec![read("go.mod"), read("a_test.go")],
        "testify and gomega are the main options.",
    );
    let shown = style_and_steps(&turn.context);
    assert!(
        shown.contains("Talk style for this turn: research."),
        "{shown}"
    );
    assert!(shown.contains("the links you used"), "{shown}");
    assert!(!shown.contains("report_findings"), "{shown}");
    assert_eq!(turn.calls, 3, "{turn:?}");
    assert_eq!(turn.notes, Vec::<String>::new());
    let b = crate::checkpoint::turn_brief(&chat.id).unwrap();
    assert_eq!((b.intent, b.domain.as_str()), (Intent::Research, "web"));
}

#[test]
fn everyday_fix_wording_is_a_repair() {
    for ask in [
        "The Add function returns the wrong value, please correct it",
        "make Add work",
        "The parser panics on empty input. Sort it out.",
        "Resolve the race condition in the worker pool",
        "The totals are incorrect, patch the billing code",
        "Get the login form working again",
        "Stop the sidebar from flickering on resize",
        "Solve the off-by-one in paginate",
        "The build doesn't compile after the merge, please address this",
        "This endpoint returns a 500 instead of a 404. Rectify that.",
        "Login is misbehaving, deal with it",
        "Get the build passing",
    ] {
        let b = brief(ask, true);
        assert_eq!(
            (b.intent, b.domain.as_str()),
            (Intent::Repair, "code"),
            "{ask}"
        );
        assert_eq!(
            b.done,
            ["it builds", "tests pass", "the error is gone"],
            "{ask}"
        );
    }
    assert_ne!(
        brief(
            "The Add function returns the wrong value, please correct it",
            false
        )
        .intent,
        Intent::Repair
    );
}

#[test]
fn build_asks_keep_their_build_steps() {
    for ask in [
        "Change Add in a.go to add instead of subtract.",
        "Add a comment feature to posts",
        "Add pagination without changing the API",
        "Implement the plan",
        "Work only in the local repository at /home/user/app. Read `SPEC.md`, investigate the codebase, and complete the ticket. Run the checks locally and finish with the requested summary.",
    ] {
        let b = brief(ask, true);
        assert_eq!((b.intent, b.domain.as_str()), (Intent::Task, "code"), "{ask}");
        assert_eq!(b.done, ["it builds", "tests pass"], "{ask}");
    }
    let mut chat = Chat::project("f2-build", GO_REPO);
    let turn = chat.turn("Add a Sub function to a.go", vec![read("a.go")]);
    assert!(
        style_and_steps(&turn.context).contains("Steps for this turn: Code changes."),
        "{}",
        turn.context
    );
}

#[test]
fn plain_chat_keeps_its_repair_style() {
    let mut chat = Chat::plain("f2-plain", GO_REPO);
    let turn = chat.turn("Fix the bug in a.go so the tests pass.", vec![]);
    assert!(
        turn.context
            .contains(&nyx_core::talk::TalkStyle::Findings.block()),
        "{}",
        turn.context
    );
}

#[test]
fn a_project_fix_asks_for_no_findings_card() {
    let mut chat = Chat::project("f2-fix", GO_REPO);
    let turn = chat.turn(
        "The Add function returns the wrong value, please correct it",
        vec![],
    );
    let shown = style_and_steps(&turn.context);
    assert!(
        shown.contains("Talk style for this turn: a code fix."),
        "{shown}"
    );
    assert!(!shown.contains("report_findings"), "{shown}");
    let b = crate::checkpoint::turn_brief(&chat.id).unwrap();
    assert_eq!(b.intent, Intent::Repair);
}
