#!/usr/bin/env python3
"""Tests for ci_report.py with a fake `gh api` and literal job data."""
import os
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import ci_report as cr  # noqa: E402

LOG = "\n".join(
    ["﻿2026-12-10T03:30:00.0000000Z ##[group]Run cargo clippy"]
    + [f"2026-12-10T03:30:{i:02d}.1234567Z line {i}" for i in range(1, 41)]
    + [
        "2026-12-10T03:31:00.0000000Z \x1b[1m\x1b[91merror\x1b[0m: unused variable: `x`",
        "2026-12-10T03:31:01.0000000Z ##[error]Process completed with exit code 101.",
        "2026-12-10T03:31:02.0000000Z Post job cleanup.",
        "2026-12-10T03:31:03.0000000Z Cleaning up orphan processes",
    ]
)

JOBS = [
    {"id": 1, "name": "lean / changes", "conclusion": "success", "html_url": "https://x/job/1", "steps": []},
    {"id": 2, "name": "lean / rust-lint", "conclusion": "failure", "html_url": "https://x/job/2",
     "steps": [{"name": "Set up job", "conclusion": "success"}, {"name": "Run cargo clippy", "conclusion": "failure"}]},
    {"id": 3, "name": "lean / ci-gate", "conclusion": "failure", "html_url": "https://x/job/3",
     "steps": [{"name": "Every job passed or was skipped", "conclusion": "failure"}]},
    {"id": 4, "name": "lean / ui", "conclusion": "skipped", "html_url": "https://x/job/4", "steps": []},
]


class FakeGh:
    def __init__(self, comments=(), issues=(), label_exists=False):
        self.repo = "owner/repo"
        self.calls = []
        self.comments = list(comments)
        self.issues = list(issues)
        self.label_exists = label_exists

    def api(self, path, method="GET", fields=None, raw=False):
        self.calls.append((method, path, dict(fields or {})))
        if path.endswith("/logs"):
            return LOG
        if "/attempts/" in path:
            return {"jobs": JOBS}
        if method == "GET" and "/comments" in path:
            return self.comments
        if method == "GET" and "issues?state=open" in path:
            return self.issues
        if method == "POST" and path == "repos/{repo}/labels" and self.label_exists:
            raise RuntimeError("gh api POST labels: HTTP 422 already_exists")
        if method == "POST" and path == "repos/{repo}/issues":
            return {"number": 77}
        return {}

    def writes(self):
        return [(m, p) for m, p, _ in self.calls if m != "GET"]


ARGS = ["--run-id", "555", "--sha", "abcdef1234567890"]


class Tail(unittest.TestCase):
    def test_keeps_30_lines_ending_at_the_exit_line_without_stamps_or_colors(self):
        out = cr.tail(LOG).splitlines()
        self.assertEqual(len(out), 30)
        self.assertEqual(out[0], "line 13")
        self.assertEqual(out[-2], "error: unused variable: `x`")
        self.assertEqual(out[-1], "##[error]Process completed with exit code 101.")

    def test_without_an_exit_line_keeps_the_end_and_cuts_long_lines(self):
        out = cr.tail("a\n" + "b" * 400 + "\n\n", n=5).splitlines()
        self.assertEqual(out[0], "a")
        self.assertEqual(out[1], "b" * 300 + " …")

    def test_other_escape_codes_and_control_bytes_are_dropped(self):
        log = "\x1b]8;;https://x\x07link\x1b]8;;\x07 \x1b[?25lok\x1b(B\tend\x00"
        self.assertEqual(cr.tail(log), "link ok\tend")

    def test_code_fences_in_the_log_cannot_close_the_block(self):
        self.assertEqual(cr.tail("```\nx"), "'''\nx")

    def test_the_tail_starts_at_the_failing_step(self):
        log = "\n".join(["##[group]Run actions/checkout", "cleanup", "##[endgroup]", "##[group]Run node check.mjs", "FAIL x", "##[error]Process completed with exit code 1.", "post step"])
        self.assertEqual(cr.tail(log).splitlines(), ["##[group]Run node check.mjs", "FAIL x", "##[error]Process completed with exit code 1."])


class Failures(unittest.TestCase):
    def test_names_each_failed_job_and_its_step(self):
        self.assertEqual(cr.failures(JOBS), [
            ("lean / rust-lint", "Run cargo clippy", "https://x/job/2", 2),
            ("lean / ci-gate", "Every job passed or was skipped", "https://x/job/3", 3),
        ])

    def test_logs_skip_the_gate_when_a_real_job_failed(self):
        self.assertEqual([f[3] for f in cr.logs_wanted(cr.failures(JOBS))], [2])
        gate_only = [j for j in cr.failures(JOBS) if j[3] == 3]
        self.assertEqual([f[3] for f in cr.logs_wanted(gate_only)], [3])


class PrComment(unittest.TestCase):
    def test_red_creates_one_comment_with_jobs_step_run_and_log(self):
        gh = FakeGh(comments=[{"id": 9, "body": "a review"}])
        cr.main(["pr-comment", "--result", "failure", "--pr", "12"] + ARGS, gh)
        self.assertEqual(gh.writes(), [("POST", "repos/{repo}/issues/12/comments")])
        body = gh.calls[-1][2]["body"]
        self.assertIn(cr.MARKER, body)
        self.assertIn("CI is red on `abcdef1`", body)
        self.assertIn("https://github.com/owner/repo/actions/runs/555", body)
        self.assertIn("**lean / rust-lint** failed at step `Run cargo clippy`", body)
        self.assertIn("error: unused variable: `x`", body)
        self.assertNotIn("Cleaning up orphan processes", body)
        self.assertNotIn("2026-12-10T", body)

    def test_red_again_edits_the_same_comment(self):
        gh = FakeGh(comments=[{"id": 31, "body": cr.MARKER + " old"}])
        cr.main(["pr-comment", "--result", "failure", "--pr", "12"] + ARGS, gh)
        self.assertEqual(gh.writes(), [("PATCH", "repos/{repo}/issues/comments/31")])

    def test_green_rewrites_an_existing_comment_and_never_creates_one(self):
        gh = FakeGh(comments=[{"id": 31, "body": cr.MARKER + " old"}])
        cr.main(["pr-comment", "--result", "success", "--pr", "12"] + ARGS, gh)
        self.assertEqual(gh.writes(), [("PATCH", "repos/{repo}/issues/comments/31")])
        self.assertIn("is fixed", gh.calls[-1][2]["body"])
        gh = FakeGh()
        cr.main(["pr-comment", "--result", "success", "--pr", "12"] + ARGS, gh)
        self.assertEqual(gh.writes(), [])


ISSUE = ["issue", "--workflow", "CI", "--branch", "beta"]


class Issue(unittest.TestCase):
    def test_first_red_makes_the_label_and_opens_the_issue(self):
        gh = FakeGh()
        cr.main(ISSUE + ["--result", "failure"] + ARGS, gh)
        self.assertEqual(gh.writes(), [("POST", "repos/{repo}/labels"), ("POST", "repos/{repo}/issues")])
        made = gh.calls[-1][2]
        self.assertEqual(made["title"], "CI failure on beta: CI")
        self.assertEqual(made["labels[]"], "ci-failure")

    def test_label_that_exists_is_fine(self):
        gh = FakeGh(label_exists=True)
        cr.main(ISSUE + ["--result", "failure"] + ARGS, gh)
        self.assertEqual(gh.writes()[-1], ("POST", "repos/{repo}/issues"))

    def test_second_red_comments_on_the_open_issue(self):
        gh = FakeGh(issues=[
            {"number": 5, "title": "CI failure on beta: CI", "pull_request": {}},
            {"number": 6, "title": "CI failure on beta: Release"},
            {"number": 7, "title": "CI failure on beta: CI"},
        ])
        cr.main(ISSUE + ["--result", "failure"] + ARGS, gh)
        self.assertEqual(gh.writes(), [("POST", "repos/{repo}/issues/7/comments")])

    def test_green_comments_and_closes_and_does_nothing_without_an_issue(self):
        gh = FakeGh(issues=[{"number": 7, "title": "CI failure on beta: CI"}])
        cr.main(ISSUE + ["--result", "success"] + ARGS, gh)
        self.assertEqual(gh.writes(), [("POST", "repos/{repo}/issues/7/comments"), ("PATCH", "repos/{repo}/issues/7")])
        self.assertEqual(gh.calls[-1][2]["state"], "closed")
        gh = FakeGh()
        cr.main(ISSUE + ["--result", "success"] + ARGS, gh)
        self.assertEqual(gh.writes(), [])


if __name__ == "__main__":
    unittest.main()
