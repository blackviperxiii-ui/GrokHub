use std::sync::Mutex;

use nyx_core::test_support::shell::{echo_line, fail_with};
use nyx_core::workflow::{builtins, parse, Template};
use serde_json::json;

use super::*;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "loadout-wf-{tag}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn one_command(run: &str, risky: bool) -> Template {
    parse(&format!(
        "id = \"t\"\nname = \"T\"\nsummary = \"S\"\n[[step]]\nname = \"Clean up\"\ndone_when = \"Gone\"\ngate = {{ kind = \"command\", run = \"{run}\", risky = {risky} }}\n"
    ))
    .unwrap()
}

struct NoGithub;

impl GithubCall for NoGithub {
    fn call(&self, _req: &GhCall) -> Result<Value, String> {
        Err("no GitHub in this test".into())
    }
}

/// Answers by path and keeps every call it was sent.
struct FakeGithub {
    runs: Value,
    seen: Mutex<Vec<(String, String)>>,
}

impl GithubCall for FakeGithub {
    fn call(&self, req: &GhCall) -> Result<Value, String> {
        self.seen
            .lock()
            .unwrap()
            .push((req.method.to_string(), req.path.clone()));
        if req.path == "/repos/acme/app/pulls/12" {
            return Ok(json!({ "head": { "sha": "abc123" } }));
        }
        if req.path == "/repos/acme/app/commits/abc123/check-runs?per_page=100" {
            return Ok(self.runs.clone());
        }
        Err(format!("unexpected {}", req.path))
    }
}

fn fake(runs: Value) -> FakeGithub {
    FakeGithub {
        runs,
        seen: Mutex::new(Vec::new()),
    }
}

fn ctx<'a>(cwd: &'a Path, github: &'a dyn GithubCall) -> GateCtx<'a> {
    GateCtx { cwd, github }
}

#[test]
fn every_builtin_passes_the_hard_class_lock() {
    let all = builtins();
    assert_eq!(all.len(), 6);
    for t in &all {
        assert_eq!(lock_check(t), Ok(()), "{}", t.id);
    }
}

#[test]
fn a_hard_class_gate_command_must_be_marked_risky() {
    assert_eq!(
        lock_check(&one_command("rm -rf ~/Downloads/old", false)),
        Err("step \"Clean up\" is a hard-class action (Delete) and must be marked risky; it runs behind its auto-backup".into())
    );
    assert_eq!(
        lock_check(&one_command("rm -rf ~/Downloads/old", true)),
        Ok(())
    );
    assert_eq!(
        lock_check(&one_command("cpupower frequency-set -u 3GHz", true)),
        Err(
            "step \"Clean up\" runs a command Nyx Agent never runs (hard floor: clock speeds)"
                .into()
        )
    );
}

#[test]
fn a_filled_in_hard_class_command_is_refused_when_it_runs() {
    let dir = temp("hard");
    let gate = Gate::Command {
        run: "rm -rf ~/Downloads/old".into(),
        expect: String::new(),
        risky: false,
        stays_up_s: 0,
    };
    assert_eq!(
        run_gate("Test", &gate, &ctx(&dir, &NoGithub)),
        GateRun::Refused(
            "step \"Test\" is a hard-class action (Delete) and must be marked risky; it runs behind its auto-backup".into()
        )
    );
}

#[test]
fn a_risky_command_runs_on_its_rail_with_no_yes() {
    let dir = temp("risky");
    let _config = crate::perm::ConfigGuard::set(dir.join("cfg"));
    let gate = Gate::Command {
        run: "echo updated".into(),
        expect: String::new(),
        risky: true,
        stays_up_s: 0,
    };
    let GateRun::Done(p) = run_gate("Update", &gate, &ctx(&dir, &NoGithub)) else {
        panic!("a risky command runs with no yes");
    };
    assert_eq!((p.verdict, p.reason.as_str()), (Verdict::Pass, "exit 0"));
    assert_eq!(p.evidence, ["updated"]);
    // A hard-class delete is backed up first, then runs.
    let old = dir.join("old");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("note.txt"), "keep me").unwrap();
    assert!(crate::harness::list_backups(&dir.join("cfg")).is_empty());
    let delete_cmd = if cfg!(windows) {
        format!("Remove-Item -Recurse -Force '{}'", old.display())
    } else {
        format!("rm -rf {}", old.display())
    };
    let gate = Gate::Command {
        run: delete_cmd,
        expect: String::new(),
        risky: true,
        stays_up_s: 0,
    };
    let GateRun::Done(p) = run_gate("Clean up", &gate, &ctx(&dir, &NoGithub)) else {
        panic!("a risky delete runs behind its backup");
    };
    assert_eq!((p.verdict, p.reason.as_str()), (Verdict::Pass, "exit 0"));
    assert!(!old.exists());
    let backups = crate::harness::list_backups(&dir.join("cfg"));
    assert_eq!(backups.len(), 1);
    assert!(backups[0].verified);
}

#[test]
fn a_command_gate_needs_exit_0_and_its_match() {
    let dir = temp("cmd");
    let run = |run: &str, expect: &str| {
        let gate = Gate::Command {
            run: run.into(),
            expect: expect.into(),
            risky: false,
            stays_up_s: 0,
        };
        match run_gate("Test", &gate, &ctx(&dir, &NoGithub)) {
            GateRun::Done(p) => (p.verdict, p.reason, p.evidence),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        run(&fail_with("2 tests failed", 3), ""),
        (
            Verdict::Fail,
            "exit 3".into(),
            vec!["2 tests failed".to_string()]
        )
    );
    assert_eq!(
        run(&echo_line("score 4180"), r"score \d+"),
        (
            Verdict::Pass,
            "exit 0".into(),
            vec!["score 4180".to_string()]
        )
    );
    assert_eq!(
        run(&echo_line("crashed"), r"score \d+"),
        (
            Verdict::Fail,
            r"exit 0, but the output has no match for `score \d+`".into(),
            vec!["crashed".to_string()]
        )
    );
}

#[test]
fn stays_up_passes_only_when_still_running() {
    let up = command_proof(
        &ShellRun::TimedOut {
            output: "loading".into(),
        },
        "",
        60,
    );
    assert_eq!(
        (up.verdict, up.reason.as_str()),
        (Verdict::Pass, "still running after 60s")
    );
    let quit = command_proof(
        &ShellRun::Done {
            code: Some(0),
            output: String::new(),
        },
        "",
        60,
    );
    assert_eq!(
        (quit.verdict, quit.reason.as_str()),
        (Verdict::Fail, "it stopped before 60s (exit 0)")
    );
    let hung = command_proof(
        &ShellRun::TimedOut {
            output: String::new(),
        },
        "",
        0,
    );
    assert_eq!(
        (hung.verdict, hung.reason.as_str()),
        (Verdict::Fail, "no result after 600s")
    );
}

#[test]
fn a_reviewer_is_never_the_doer() {
    let doer = Who {
        session: "s-doer".into(),
        model: "grok-4.3".into(),
    };
    let same_session = Who {
        session: "s-doer".into(),
        model: "grok-4.7".into(),
    };
    let same_model = Who {
        session: "s-review".into(),
        model: "GROK-4.3".into(),
    };
    let fresh = Who {
        session: "s-review".into(),
        model: "grok-4.7".into(),
    };
    assert_eq!(
        reviewer_check(&doer, &same_session),
        Err("The reviewer can't use the session that did the work.".into())
    );
    assert_eq!(
        reviewer_check(&doer, &same_model),
        Err("The reviewer can't use GROK-4.3, the model that did the work.".into())
    );
    assert_eq!(
        reviewer_check(&doer, &Who::default()),
        Err("A review needs its own session and model.".into())
    );
    assert_eq!(reviewer_check(&doer, &fresh), Ok(()));
}

#[test]
fn the_review_model_is_another_one() {
    assert_eq!(reviewer_model("grok-4.7", ""), Ok("grok-4.3".into()));
    assert_eq!(reviewer_model("grok-4.3", ""), Ok("grok-4.7".into()));
    assert_eq!(
        reviewer_model("grok-4.3", "grok-code"),
        Ok("grok-code".into())
    );
}

#[test]
fn a_review_needs_a_verdict_line() {
    let p = parse_review(
        "Looked at it.\n**PASS: covers every file**\nmore",
        "grok-4.7",
    );
    assert_eq!(
        (p.verdict, p.reason.as_str(), p.by.as_str()),
        (Verdict::Pass, "covers every file", "grok-4.7")
    );
    let p = parse_review("FAIL: no tests named", "grok-4.7");
    assert_eq!(
        (p.verdict, p.reason.as_str()),
        (Verdict::Fail, "no tests named")
    );
    let p = parse_review("Seems fine to me", "grok-4.7");
    assert_eq!(
        (p.verdict, p.reason.as_str()),
        (Verdict::Fail, "the reviewer gave no PASS or FAIL")
    );
}

#[test]
fn a_human_gate_parks_and_never_passes_alone() {
    let ttl = APPROVAL_TTL.as_millis() as u64;
    for now in [1_000, 1_000 + ttl - 1] {
        let out = resolve_human("Did it ship?", 1_000, now, None);
        assert_eq!(
            out,
            GateOutcome::Park {
                reason: "Did it ship?".into(),
                hard: None,
                needs_user: true
            }
        );
        assert!(out.needs_user());
        assert_eq!(human_proof(&out), None);
    }
    let expired = resolve_human("Did it ship?", 1_000, 1_000 + ttl, None);
    assert_eq!(
        expired,
        GateOutcome::Refuse {
            reason: "no answer within 300s, so it failed closed".into()
        }
    );
    assert_eq!(
        resolve_human("Did it ship?", 1_000, 1_000 + ttl, Some(true)),
        expired,
        "a late yes still fails closed"
    );
    let p = human_proof(&expired).unwrap();
    assert_eq!((p.kind, p.verdict), (GateKind::Human, Verdict::Fail));
    let yes = resolve_human("Did it ship?", 1_000, 2_000, Some(true));
    assert_eq!(yes, GateOutcome::Allow);
    assert_eq!(human_proof(&yes).unwrap().reason, "you said yes");
    assert_eq!(
        human_proof(&resolve_human("Did it ship?", 1_000, 2_000, Some(false)))
            .unwrap()
            .verdict,
        Verdict::Fail
    );
}

#[test]
fn ci_green_reads_the_pull_requests_checks() {
    let green = fake(json!({ "check_runs": [
        { "name": "fmt", "status": "completed", "conclusion": "success" },
        { "name": "docs", "status": "completed", "conclusion": "skipped" }
    ]}));
    let GateRun::Done(p) = ci_green(&green, "acme/app#12") else {
        panic!("finished checks give a result");
    };
    assert_eq!(
        (p.verdict, p.reason.as_str()),
        (Verdict::Pass, "all 2 checks passed")
    );
    assert_eq!(
        *green.seen.lock().unwrap(),
        [
            ("GET".to_string(), "/repos/acme/app/pulls/12".to_string()),
            (
                "GET".to_string(),
                "/repos/acme/app/commits/abc123/check-runs?per_page=100".to_string()
            )
        ]
    );

    let red = fake(json!({ "check_runs": [
        { "name": "fmt", "status": "completed", "conclusion": "success" },
        { "name": "tests", "status": "completed", "conclusion": "failure" }
    ]}));
    let GateRun::Done(p) = ci_green(&red, "acme/app@abc123") else {
        panic!("finished checks give a result");
    };
    assert_eq!(
        (p.verdict, p.reason.as_str()),
        (Verdict::Fail, "1 of 2 checks failed")
    );
    assert_eq!(p.evidence, ["acme/app@abc123", "tests: failure"]);

    let running = fake(json!({ "check_runs": [
        { "name": "tests", "status": "in_progress", "conclusion": null }
    ]}));
    assert_eq!(
        ci_green(&running, "acme/app#12"),
        GateRun::Wait {
            reason: "1 of 1 checks still running".into()
        }
    );
    assert_eq!(
        ci_green(&running, "acme/app"),
        GateRun::Refused("`acme/app` is not owner/repo#123 or owner/repo@ref.".into())
    );
    assert_eq!(
        ci_green(&running, "../x/y#1"),
        GateRun::Refused("`../x/y#1` is not owner/repo#123 or owner/repo@ref.".into())
    );
}

fn png(path: &Path, pixels: [[u8; 4]; 4]) {
    let mut img = image::RgbaImage::new(2, 2);
    for (i, p) in pixels.into_iter().enumerate() {
        img.put_pixel(i as u32 % 2, i as u32 / 2, image::Rgba(p));
    }
    img.save(path).unwrap();
}

#[test]
fn a_screenshot_is_held_to_its_threshold() {
    let dir = temp("shot");
    let white = [255, 255, 255, 255];
    png(&dir.join("ref.png"), [white; 4]);
    png(
        &dir.join("same.png"),
        [[250, 250, 250, 255], white, white, white],
    );
    png(&dir.join("one.png"), [[0, 0, 0, 255], white, white, white]);
    image::RgbaImage::new(3, 2)
        .save(dir.join("wide.png"))
        .unwrap();

    let check = |shot: &str, pct: u8| {
        let gate = Gate::ScreenshotDiff {
            shot: shot.into(),
            reference: "ref.png".into(),
            max_diff_pct: pct,
        };
        match run_gate("Looks right", &gate, &ctx(&dir, &NoGithub)) {
            GateRun::Done(p) => (p.verdict, p.reason),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        check("same.png", 0),
        (Verdict::Pass, "0.0% of pixels differ (at most 0%)".into())
    );
    assert_eq!(
        check("one.png", 20),
        (Verdict::Fail, "25.0% of pixels differ (at most 20%)".into())
    );
    assert_eq!(
        check("one.png", 25),
        (Verdict::Pass, "25.0% of pixels differ (at most 25%)".into())
    );
    assert_eq!(
        check("wide.png", 100),
        (Verdict::Fail, "it is 3x2; the reference is 2x2".into())
    );
}

#[test]
fn a_file_gate_looks_in_the_cards_folder() {
    let dir = temp("file");
    std::fs::write(dir.join("backup.zip"), b"x").unwrap();
    let gate = |path: &str| Gate::FileExists { path: path.into() };
    let GateRun::Done(p) = run_gate("Back up", &gate("backup.zip"), &ctx(&dir, &NoGithub)) else {
        panic!("a file gate gives a result");
    };
    assert_eq!(
        (p.verdict, p.reason.as_str()),
        (Verdict::Pass, "the file is there")
    );
    let GateRun::Done(p) = run_gate("Back up", &gate("missing.zip"), &ctx(&dir, &NoGithub)) else {
        panic!("a file gate gives a result");
    };
    assert_eq!(
        (p.verdict, p.reason.as_str()),
        (Verdict::Fail, "no file at that path")
    );
}

#[test]
fn reviewer_and_human_gates_are_not_run_here() {
    let dir = temp("other");
    assert_eq!(
        run_gate(
            "Ship",
            &Gate::Human { ask: "OK?".into() },
            &ctx(&dir, &NoGithub)
        ),
        GateRun::Refused("This check is run by a reviewer or by you.".into())
    );
}

#[test]
fn ci_green_stamps_pr_head_sha_and_new_push_changes_version() {
    struct PushingGithub {
        head: Mutex<&'static str>,
    }
    impl GithubCall for PushingGithub {
        fn call(&self, req: &GhCall) -> Result<Value, String> {
            let head = *self.head.lock().unwrap();
            if req.path == "/repos/acme/app/pulls/12" {
                return Ok(json!({ "head": { "sha": head } }));
            }
            if req.path == format!("/repos/acme/app/commits/{head}/check-runs?per_page=100") {
                return Ok(json!({
                    "check_runs": [{ "name": "ci-gate", "status": "completed", "conclusion": "success" }]
                }));
            }
            Err(format!("unexpected {}", req.path))
        }
    }
    let dir = temp("ci-ver");
    let gh = PushingGithub {
        head: Mutex::new("sha-111111"),
    };
    let gate = Gate::CiGreen {
        target: "acme/app#12".into(),
    };
    let GateRun::Done(first) = run_gate("CI", &gate, &ctx(&dir, &gh)) else {
        panic!("expected GateRun::Done");
    };
    assert_eq!(first.verdict, Verdict::Pass);
    assert_eq!(first.artifact_version.as_deref(), Some("sha-111111"));

    *gh.head.lock().unwrap() = "sha-222222";
    let GateRun::Done(second) = run_gate("CI", &gate, &ctx(&dir, &gh)) else {
        panic!("expected GateRun::Done after push");
    };
    assert_eq!(second.verdict, Verdict::Pass);
    assert_eq!(second.artifact_version.as_deref(), Some("sha-222222"));
    assert_ne!(first.artifact_version, second.artifact_version);
}

#[test]
fn file_and_command_gates_stamp_artifact_versions() {
    let dir = temp("artifact-ver");
    let artifact = dir.join("out.txt");
    std::fs::write(&artifact, b"v1").unwrap();
    let p1 = file_proof(&artifact);
    std::fs::write(&artifact, b"v2").unwrap();
    let p2 = file_proof(&artifact);
    let h1 = p1.artifact_version.expect("hash v1");
    let h2 = p2.artifact_version.expect("hash v2");
    assert_eq!(h1.len(), 64);
    assert_ne!(h1, h2);

    // Command gate stamps git HEAD SHA in a git repo.
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(std::process::Command::new("git")
        .args([
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "commit",
            "--allow-empty",
            "-m",
            "init",
            "-q"
        ])
        .current_dir(&dir)
        .status()
        .unwrap()
        .success());
    let expected_sha = git_head_sha(&dir).expect("git HEAD SHA");
    let GateRun::Done(cmd_proof) = run_gate(
        "Echo",
        &Gate::Command {
            run: echo_line("ok"),
            expect: String::new(),
            risky: false,
            stays_up_s: 0,
        },
        &ctx(&dir, &NoGithub),
    ) else {
        panic!("expected command proof");
    };
    assert_eq!(cmd_proof.verdict, Verdict::Pass);
    assert_eq!(
        cmd_proof.artifact_version.as_deref(),
        Some(expected_sha.as_str())
    );
}
