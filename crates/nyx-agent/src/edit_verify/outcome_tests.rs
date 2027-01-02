use super::outcome::{judge, Outcome};
use super::EditVerifyState;
use crate::checkpoint::project_turn_tests::{fix, sh, Chat, FakeGo, GO_REPO};

const ASK: &str = "The Add function returns the wrong value, please correct it";

#[cfg(unix)]
mod engine {
    use serde_json::json;

    use super::ASK;
    use crate::checkpoint::project_turn_tests::{
        fix, read, sh, Chat, FakeBin, Step, Turn, GO_REPO,
    };

    /// `go` whose tests fail while `a.go` multiplies or `-run Broken` is given,
    /// match nothing for `-run Nothing`, and take a while for `-run Slow`.
    fn fake_go(tag: &str) -> FakeBin {
        FakeBin::install(
            tag,
            "go",
            r#"case "$*" in
build*) exit 0;;
*Nothing*) printf 'ok  \tex\t0.002s [no tests to run]\n'; exit 0;;
*Slow*) sleep 2;;
esac
if grep -q 'a \* b' a.go || [ "$3" = Broken ]; then
  printf -- '--- FAIL: TestAdd (0.00s)\nFAIL\nFAIL\tex\t0.002s\nFAIL\n'
  exit 1
fi
printf 'ok  \tex\t0.002s\n'"#,
        )
    }

    fn breaks() -> Step {
        (
            "search_replace",
            json!({ "file_path": "a.go", "old_string": "a - b", "new_string": "a * b" }),
        )
    }

    fn run(tag: &str, steps: Vec<Step>) -> (Vec<String>, Turn) {
        let go = fake_go(tag);
        let mut chat = Chat::project(tag, GO_REPO);
        let turn = chat.turn(ASK, steps);
        (go.runs(), turn)
    }

    /// The manual runs come first, then the automatic check finds the defect.
    fn auto_checked(tag: &str, manual: &[&str], steps: Vec<Step>) {
        let mut all = vec![read("a.go")];
        all.extend(steps);
        let (runs, turn) = run(tag, all);
        assert_eq!(&runs[..manual.len().min(runs.len())], manual, "{turn:?}");
        assert!(runs.len() > manual.len(), "{tag}: {runs:?} {turn:?}");
        assert!(runs[manual.len()].starts_with("test"), "{runs:?}");
        assert!(turn.noted("Verification failed"), "{tag}: {turn:?}");
    }

    #[test]
    fn a_hidden_failure_leads_to_an_automatic_check() {
        for (tag, cmd) in [
            ("f5-pipe", "go test ./... 2>&1 | tail -5"),
            ("f5-or", "go test ./... || true"),
            ("f5-semi", "go test ./...; echo finished"),
        ] {
            auto_checked(tag, &["test ./..."], vec![breaks(), sh(cmd)]);
        }
    }

    #[test]
    fn a_build_alone_leads_to_an_automatic_check() {
        auto_checked(
            "f5-build",
            &["build ./..."],
            vec![breaks(), sh("go build ./...")],
        );
    }

    #[test]
    fn a_run_of_no_tests_leads_to_an_automatic_check() {
        auto_checked(
            "f5-none",
            &["test -run Nothing ./..."],
            vec![breaks(), sh("go test -run Nothing ./...")],
        );
    }

    #[test]
    fn a_later_failure_clears_an_earlier_pass() {
        auto_checked(
            "f5-later",
            &["build ./...", "test ./..."],
            vec![breaks(), sh("go build ./..."), sh("go test ./...")],
        );
        let (runs, turn) = run(
            "f5-cleared",
            vec![fix(), sh("go test ./..."), sh("go test -run Broken")],
        );
        assert_eq!(runs.len(), 3, "{turn:?}");
        assert_eq!(runs[..2], ["test ./...", "test -run Broken"]);
    }

    #[test]
    fn unfinished_runs_are_waited_for() {
        let bg = (
            "run_terminal_command",
            json!({ "command": "go test -run Slow ./...", "is_background": true }),
        );
        auto_checked(
            "f5-bg",
            &["test -run Slow ./..."],
            vec![breaks(), bg.clone()],
        );
        let slow = (
            "run_terminal_command",
            json!({ "command": "go test -run Slow ./...", "timeout": 500 }),
        );
        auto_checked("f5-slow", &["test -run Slow ./..."], vec![breaks(), slow]);
        // A background run that passes counts.
        let (runs, turn) = run("f5-bg-pass", vec![fix(), bg]);
        assert!(turn.outputs[1].contains("task id:"), "{turn:?}");
        assert_eq!(runs, ["test -run Slow ./..."], "{turn:?}");
    }

    #[test]
    fn a_wrapped_or_piped_pass_runs_the_suite_once() {
        for (tag, cmd) in [
            ("f5-timeout", "timeout 60 go test ./..."),
            ("f5-env", "env CGO_ENABLED=0 go test ./..."),
            ("f5-piped", "go test ./... 2>&1 | tail -5"),
        ] {
            let (runs, turn) = run(tag, vec![fix(), sh(cmd)]);
            assert_eq!(runs, ["test ./..."], "{cmd}: {turn:?}");
            assert_eq!(turn.calls, 3, "{turn:?}");
        }
    }
}

#[test]
fn a_plain_chat_keeps_judging_by_exit_code() {
    let go = FakeGo::install("f5-plain");
    let mut chat = Chat::plain("f5-plain", GO_REPO);
    let turn = chat.turn(ASK, vec![fix(), sh("go build ./...")]);
    assert_eq!(go.runs(), ["build ./..."], "{turn:?}");
}

#[test]
fn checks_are_judged_by_what_they_printed() {
    use Outcome::{Failed, Passed, Unknown};
    let cargo_ok = "running 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored";
    let cargo_bad = "test result: FAILED. 1 passed; 1 failed; 0 ignored";
    let cases = [
        ("cargo test", true, cargo_ok, true, Passed),
        ("cargo test", false, cargo_bad, true, Failed),
        (
            "cargo check",
            true,
            "    Finished `dev` profile",
            true,
            Unknown,
        ),
        (
            "cargo check",
            false,
            "error[E0308]: mismatched types",
            true,
            Failed,
        ),
        ("cargo check", true, "", false, Passed),
        ("cargo test --no-run", true, "", true, Unknown),
        (
            "cargo test nope",
            true,
            "running 0 tests\ntest result: ok. 0 passed; 0 failed",
            true,
            Unknown,
        ),
        ("cargo test 2>&1 | tail -3", true, cargo_ok, true, Passed),
        ("cargo test 2>&1 | tail -3", true, cargo_bad, true, Failed),
        (
            "cargo test | tail -1",
            true,
            "something else",
            true,
            Unknown,
        ),
        (
            "npm test || true",
            true,
            "Tests  4 passed (4)",
            true,
            Passed,
        ),
        ("npm test || exit 1", true, "", true, Passed),
        ("npm test; echo done", true, "done", true, Unknown),
        ("cd ui && npm test", true, "", true, Passed),
        ("pytest -k none", true, "collected 0 items", true, Unknown),
        (
            "pytest | tail",
            true,
            "\x1b[32m3 passed\x1b[0m in 0.1s",
            true,
            Passed,
        ),
        (
            "mvn test",
            true,
            "Tests run: 0, Failures: 0, Errors: 0\nTests run: 5, Failures: 0, Errors: 0",
            true,
            Passed,
        ),
        ("mvn package -DskipTests", true, "", true, Unknown),
        (
            "timeout -k 5 2m cargo nextest run",
            true,
            "Summary [ 1.0s] 3 tests run: 3 passed, 0 skipped",
            true,
            Passed,
        ),
        ("time env -u HOME pytest", true, "1 passed", true, Passed),
        ("cargo test && git push", false, cargo_ok, true, Passed),
    ];
    for (cmd, ok, out, tests, want) in cases {
        assert_eq!(judge(cmd, ok, out, tests), Some(want), "{cmd}");
    }
    assert_eq!(judge("git log cargo test", true, "", true), None);
    assert_eq!(judge("cargo test --help", true, "", true), None);
}

#[test]
fn state_outside_a_project_chat_is_unchanged() {
    let mut st = EditVerifyState::default();
    st.judge_strictly("f5-not-a-project");
    st.note_edit("src/lib.rs");
    st.note_manual_run(std::path::Path::new("."), "cargo check", true, "");
    assert!(!st.untested());
}
