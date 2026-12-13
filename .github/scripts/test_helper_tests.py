#!/usr/bin/env python3
"""Tests for helper_tests.py: which helper self-tests a change runs."""
import os
import subprocess
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)
from helper_tests import HELPERS, select  # noqa: E402


def names(paths, run_all=False):
    return [h[0] for h in select(paths, run_all)]


class Select(unittest.TestCase):
    def test_rust_only_change_runs_no_helper(self):
        self.assertEqual(names(["crates/nyx-code/src/lib.rs", "ui/src/App.tsx"]), [])

    def test_docs_change_runs_the_tests_that_read_the_policy(self):
        self.assertEqual(names(["docs/ci-policy.md"]), ["auto-merge decision", "hold guard"])

    def test_data_file_runs_its_helper(self):
        self.assertEqual(names(["crates/nyx-core/data/local_catalog.toml"]), ["local model profiles"])
        self.assertEqual(
            names(["crates/nyx-agent/assets/skills/tdd/SKILL.md"]), ["built-in vstack skills"])

    def test_guard_folder_matches_by_prefix_only(self):
        self.assertEqual(names(["scripts/ci-guards.d/50-changes-gate.sh"]), ["guard fail-closed tests"])
        self.assertEqual(names(["scripts/ci-guards.d.bak"]), [])
        self.assertEqual(names(["scripts/ci-guards.sh.orig"]), [])

    def test_ci_workflow_or_empty_list_or_flag_runs_everything(self):
        every = [h[0] for h in HELPERS]
        self.assertEqual(names([".github/workflows/ci.yml"]), every)
        self.assertEqual(names(["", "  "]), every)
        self.assertEqual(names(["README.md"], run_all=True), every)

    def test_every_listed_file_exists(self):
        for name, command, prefixes in HELPERS:
            for p in prefixes:
                self.assertTrue(os.path.exists(os.path.join(ROOT, p)), f"{name}: {p}")
            test_file = command.split()[-1]
            self.assertTrue(os.path.exists(os.path.join(ROOT, test_file)), f"{name}: {test_file}")


class Cli(unittest.TestCase):
    def test_prints_name_tab_command(self):
        out = subprocess.run(
            [sys.executable, os.path.join(HERE, "helper_tests.py")],
            input="scripts/release-tag-check.sh\n", capture_output=True, text=True, check=True).stdout
        self.assertEqual(out, "release tag check\tbash scripts/test-release-tag-check.sh\n")


if __name__ == "__main__":
    unittest.main()
