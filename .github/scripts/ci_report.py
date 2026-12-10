#!/usr/bin/env python3
"""Tell people when CI goes red, with no AI and no secrets.

pr-comment: keep one sticky comment on a pull request. A red run writes the
failing jobs, the step that failed, the run link and the last lines of each
failing job's log; a later green run rewrites the same comment as fixed.

issue: keep one open issue per workflow and branch, titled
"CI failure on <branch>: <workflow>". A red run comments on it, or opens it
with the `ci-failure` label; the next green run comments and closes it.

Both read the run's jobs through `gh api`, with GH_TOKEN from the workflow.
"""
import argparse
import json
import os
import re
import subprocess
import sys

MARKER = "<!-- ci-failure-report -->"
LABEL = "ci-failure"
TAIL_LINES = 30
MAX_JOB_LOGS = 4
LINE_CAP = 300

_STAMP = re.compile(r"^\ufeff?\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z ?")
# CSI and OSC sequences, any other escape, and stray control bytes but tab.
_ANSI = re.compile(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[ -/]*[0-~])|[\x00-\x08\x0b-\x1f\x7f]")
_END = "##[error]Process completed with exit code"
_STEP = "##[group]Run "


def tail(log, n=TAIL_LINES):
    """The last n lines of the failing step, without timestamps or colors.

    The window ends at the step's exit line and starts no earlier than that
    step's own header, so lines of earlier steps don't crowd it out.
    """
    lines = [_ANSI.sub("", _STAMP.sub("", line)) for line in log.splitlines()]
    end = next((i for i, line in enumerate(lines) if line.startswith(_END)), None)
    if end is not None:
        lines = lines[: end + 1]
        start = next((i for i in range(len(lines) - 1, -1, -1) if lines[i].startswith(_STEP)), 0)
        lines = lines[start:]
    while lines and not lines[-1].strip():
        lines.pop()
    out = [line if len(line) <= LINE_CAP else line[:LINE_CAP] + " …" for line in lines[-n:]]
    return "\n".join(out).replace("```", "'''")


def failures(jobs, skip=()):
    """(job name, failing step name, job url, job id) for every failed job."""
    out = []
    for job in jobs:
        if job.get("conclusion") != "failure" or job.get("name") in skip:
            continue
        step = next((s["name"] for s in job.get("steps") or [] if s.get("conclusion") == "failure"), "(no step reported)")
        out.append((job["name"], step, job.get("html_url", ""), job["id"]))
    return out


def logs_wanted(failed):
    """Jobs whose logs go in the report: the real failures before the gate."""
    real = [f for f in failed if f[0].split(" / ")[-1] != "ci-gate"]
    return (real or failed)[:MAX_JOB_LOGS]


def red_body(run_url, sha, failed, logs):
    lines = [MARKER, f"### CI is red on `{sha[:7]}`", "", f"Run: {run_url}", ""]
    lines += [f"- **{name}** failed at step `{step}` ([job]({url}))" for name, step, url, _ in failed]
    for (name, _, _, job_id) in logs_wanted(failed):
        text = logs.get(job_id)
        if text is None:
            continue
        lines += ["", f"<details><summary>Last {TAIL_LINES} log lines: {name}</summary>", "", "```text", text, "```", "", "</details>"]
    return "\n".join(lines) + "\n"


def green_body(run_url, sha, mode):
    fixed = "The earlier failure on this PR is fixed." if mode == "pr-comment" else "Green again, so this issue closes."
    return f"{MARKER}\n### CI is green on `{sha[:7]}`\n\nRun: {run_url}\n\n{fixed}\n"


def issue_title(branch, workflow):
    return f"CI failure on {branch}: {workflow}"


class Gh:
    """Thin wrapper over `gh api` so tests can swap in a fake."""

    def __init__(self, repo):
        self.repo = repo

    def api(self, path, method="GET", fields=None, raw=False):
        cmd = ["gh", "api", "-X", method, path.replace("{repo}", self.repo)]
        if raw:
            # Job logs carry color codes; gh refuses to print them without this.
            cmd.append("--allow-escape-sequences")
        for key, value in (fields or {}).items():
            cmd += ["-f", f"{key}={value}"]
        out = subprocess.run(cmd, capture_output=True, text=True)
        if out.returncode != 0:
            raise RuntimeError(f"gh api {method} {path}: {out.stderr.strip()}")
        return out.stdout if raw else (json.loads(out.stdout) if out.stdout.strip() else None)


def run_jobs(gh, run_id, attempt):
    jobs, page = [], 1
    while True:
        got = gh.api(f"repos/{{repo}}/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100&page={page}")
        jobs += got["jobs"]
        if len(got["jobs"]) < 100:
            return jobs
        page += 1


def job_logs(gh, failed):
    logs = {}
    for (_, _, _, job_id) in logs_wanted(failed):
        try:
            logs[job_id] = tail(gh.api(f"repos/{{repo}}/actions/jobs/{job_id}/logs", raw=True))
        except RuntimeError as err:
            logs[job_id] = f"(log not available: {err})"
    return logs


def sticky_comment(gh, pr, body, red):
    """Create or update the marker comment. Green only edits one that exists."""
    page = 1
    while True:
        comments = gh.api(f"repos/{{repo}}/issues/{pr}/comments?per_page=100&page={page}")
        mine = next((c for c in comments if MARKER in (c.get("body") or "")), None)
        if mine or len(comments) < 100:
            break
        page += 1
    if mine:
        gh.api(f"repos/{{repo}}/issues/comments/{mine['id']}", "PATCH", {"body": body})
        return "updated"
    if red:
        gh.api(f"repos/{{repo}}/issues/{pr}/comments", "POST", {"body": body})
        return "created"
    return "none"


def open_issue(gh, title):
    for issue in gh.api(f"repos/{{repo}}/issues?state=open&labels={LABEL}&per_page=100"):
        if issue.get("title") == title and "pull_request" not in issue:
            return issue
    return None


def ensure_label(gh):
    try:
        gh.api("repos/{repo}/labels", "POST", {"name": LABEL, "color": "d73a4a", "description": "A CI workflow is red on a branch"})
    except RuntimeError as err:
        if "already_exists" not in str(err) and "422" not in str(err):
            raise


def sync_issue(gh, title, red, body):
    issue = open_issue(gh, title)
    if red:
        if issue:
            gh.api(f"repos/{{repo}}/issues/{issue['number']}/comments", "POST", {"body": body})
            return f"commented #{issue['number']}"
        ensure_label(gh)
        made = gh.api("repos/{repo}/issues", "POST", {"title": title, "body": body, "labels[]": LABEL})
        return f"opened #{made['number']}"
    if issue:
        gh.api(f"repos/{{repo}}/issues/{issue['number']}/comments", "POST", {"body": body})
        gh.api(f"repos/{{repo}}/issues/{issue['number']}", "PATCH", {"state": "closed", "state_reason": "completed"})
        return f"closed #{issue['number']}"
    return "none"


def report(gh, args, red):
    run_url = f"{os.environ.get('GITHUB_SERVER_URL', 'https://github.com')}/{gh.repo}/actions/runs/{args.run_id}"
    if red:
        failed = failures(run_jobs(gh, args.run_id, args.attempt), skip=set(args.skip_job or []))
        body = red_body(run_url, args.sha, failed, job_logs(gh, failed))
    else:
        body = green_body(run_url, args.sha, args.mode)
    return body


def main(argv, gh=None):
    p = argparse.ArgumentParser()
    p.add_argument("mode", choices=["pr-comment", "issue"])
    p.add_argument("--result", required=True, choices=["failure", "success"])
    p.add_argument("--run-id", required=True)
    p.add_argument("--attempt", default="1")
    p.add_argument("--sha", required=True)
    p.add_argument("--pr")
    p.add_argument("--workflow")
    p.add_argument("--branch")
    p.add_argument("--skip-job", action="append")
    args = p.parse_args(argv)
    gh = gh or Gh(os.environ["GITHUB_REPOSITORY"])
    red = args.result == "failure"
    body = report(gh, args, red)
    if args.mode == "pr-comment":
        print("pr comment:", sticky_comment(gh, args.pr, body, red))
    else:
        print("issue:", sync_issue(gh, issue_title(args.branch, args.workflow), red, body))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
