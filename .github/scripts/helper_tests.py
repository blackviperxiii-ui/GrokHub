#!/usr/bin/env python3
"""Pick the repo helper self-tests a change needs.

Reads changed paths (one per line) on stdin and prints one `name<TAB>command`
line per test to run. `--all`, an empty change list, or a change to ci.yml
runs every test. Each helper lists the files its test reads, so a change to a
data file a helper checks still runs that helper's test.
"""
import sys

# (name, command, path prefixes; a prefix ending in "/" matches a folder)
HELPERS = [
    ("guard fail-closed tests", "bash scripts/test-ci-guards.sh",
     ["scripts/ci-guards.sh", "scripts/ci-guards.d/", "scripts/test-ci-guards.sh"]),
    ("shell update manifest", "bash scripts/test-shell-update-manifest.sh",
     ["scripts/shell-update-manifest.sh", "scripts/test-shell-update-manifest.sh", "packaging/minisign.pub"]),
    ("release tag check", "bash scripts/test-release-tag-check.sh",
     ["scripts/release-tag-check.sh", "scripts/test-release-tag-check.sh"]),
    ("windows msix", "node --test scripts/test-windows-msix.mjs",
     ["scripts/package-windows-msix.mjs", "scripts/test-windows-msix.mjs"]),
    ("tauri version check", "node --test scripts/test-check-tauri-versions.mjs",
     ["scripts/check-tauri-versions.mjs", "scripts/test-check-tauri-versions.mjs"]),
    ("auto-merge decision", "node --test .github/scripts/test_auto_merge_decision.js",
     [".github/scripts/auto_merge_decision.js", ".github/scripts/test_auto_merge_decision.js",
      ".github/workflows/auto-merge.yml", ".github/workflows/claude.yml", "docs/ci-policy.md"]),
    ("hold guard", "node --test .github/scripts/test_hold_guard.js",
     [".github/scripts/test_hold_guard.js", ".github/workflows/hold-guard.yml", "docs/ci-policy.md"]),
    ("cards sync", "python3 .github/scripts/test_cards_sync.py",
     [".github/scripts/cards_sync.py", ".github/scripts/test_cards_sync.py"]),
    ("model profiles", "python3 .github/scripts/test_model_profiles.py",
     [".github/scripts/model_profiles.py", ".github/scripts/test_model_profiles.py",
      "crates/nyx-core/data/model_profiles.toml"]),
    ("local model profiles", "python3 .github/scripts/test_local_profiles.py",
     [".github/scripts/local_profiles.py", ".github/scripts/test_local_profiles.py",
      "crates/nyx-core/data/local_catalog.toml"]),
    ("built-in vstack skills", "python3 .github/scripts/test_vstack_sync.py",
     [".github/scripts/vstack_sync.py", ".github/scripts/test_vstack_sync.py",
      "crates/nyx-agent/assets/skills/", "crates/nyx-agent/src/builtin_skills.rs"]),
    ("ci failure report", "python3 .github/scripts/test_ci_report.py",
     [".github/scripts/ci_report.py", ".github/scripts/test_ci_report.py", ".github/actions/ci-failure-issue/"]),
    ("helper test picker", "python3 .github/scripts/test_helper_tests.py",
     [".github/scripts/helper_tests.py", ".github/scripts/test_helper_tests.py"]),
]

EVERYTHING = (".github/workflows/ci.yml",)


def _hits(path, prefixes):
    return any(path.startswith(p) if p.endswith("/") else path == p for p in prefixes)


def select(paths, run_all=False):
    paths = [p.strip() for p in paths if p.strip()]
    if run_all or not paths or any(p in EVERYTHING for p in paths):
        return list(HELPERS)
    return [h for h in HELPERS if any(_hits(p, h[2]) for p in paths)]


def main(argv):
    picked = select(sys.stdin.read().splitlines(), run_all="--all" in argv)
    for name, command, _ in picked:
        print(f"{name}\t{command}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
