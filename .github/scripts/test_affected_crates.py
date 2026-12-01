#!/usr/bin/env python3
"""Tests for affected_crates.py against a fixed fake workspace."""
import os
import re
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from affected_crates import SCANNERS, WORKSPACE, select  # noqa: E402

ROOT = "/w"


def pkg(name, rel, deps=()):
    return {
        "id": name + " 0.1.0",
        "name": name,
        "manifest_path": f"{ROOT}/{rel}/Cargo.toml",
        "dependencies": [{"name": d} for d in deps] + [{"name": "serde"}],
    }


META = {
    "workspace_root": ROOT,
    "workspace_members": [n + " 0.1.0" for n in ("proto", "core", "agent", "probe", "desktop", "hub", "code", "xtask")],
    "packages": [
        pkg("proto", "crates/proto"),
        pkg("core", "crates/core", ["proto"]),
        pkg("probe", "crates/probe"),
        pkg("agent", "crates/agent", ["core", "probe"]),
        pkg("desktop", "crates/desktop", ["agent", "core"]),
        pkg("hub", "crates/hub", ["agent", "core", "desktop"]),
        pkg("code", "crates/code", ["agent", "core"]),
        pkg("xtask", "xtask"),
    ],
}


FAKE_SCANNERS = ("core", "agent", "xtask")
# What every pick includes: the fake workspace's scanners.
S = ["-p", "agent", "-p", "core", "-p", "xtask"]


def pick(paths, meta=META):
    return select(meta, paths, scanners=FAKE_SCANNERS)


def args(*names):
    out = []
    for name in sorted(set(names) | set(FAKE_SCANNERS)):
        out += ["-p", name]
    return out


class Select(unittest.TestCase):
    def test_leaf_crate_runs_itself_and_the_scanners(self):
        self.assertEqual(
            pick(["crates/code/src/lib.rs"]),
            ["-p", "agent", "-p", "code", "-p", "core", "-p", "xtask"],
        )

    def test_xtask_alone_still_runs_the_scanners(self):
        self.assertEqual(pick(["xtask/src/main.rs"]), S)

    def test_agent_pulls_in_its_dependents(self):
        self.assertEqual(
            pick(["crates/agent/src/run.rs"]),
            ["-p", "agent", "-p", "code", "-p", "core", "-p", "desktop", "-p", "hub", "-p", "xtask"],
        )

    def test_probe_dependents_are_transitive(self):
        self.assertEqual(
            pick(["crates/probe/src/lib.rs"]),
            ["-p", "agent", "-p", "code", "-p", "core", "-p", "desktop", "-p", "hub", "-p", "probe", "-p", "xtask"],
        )

    def test_proto_skips_crates_that_do_not_use_it(self):
        # probe doesn't depend on proto, directly or otherwise.
        self.assertEqual(
            pick(["crates/proto/src/lib.rs"]),
            ["-p", "agent", "-p", "code", "-p", "core", "-p", "desktop", "-p", "hub", "-p", "proto", "-p", "xtask"],
        )

    def test_scanners_are_not_closed_over(self):
        # core is always tested, but core's dependents only when core changed.
        self.assertNotIn("desktop", pick(["crates/code/src/lib.rs"]))

    def test_a_missing_scanner_disables_narrowing(self):
        self.assertEqual(select(META, ["crates/code/src/lib.rs"], scanners=("core", "gone")), [WORKSPACE])

    def test_the_real_scanners_exist(self):
        self.assertEqual(set(SCANNERS) - set(real_packages()), set())

    def test_markdown_inside_a_crate_counts_for_that_crate(self):
        self.assertEqual(pick(["crates/code/prompts/system.md"]), args("code"))

    def test_root_cargo_files_run_everything(self):
        self.assertEqual(pick(["crates/code/src/lib.rs", "Cargo.lock"]), [WORKSPACE])
        self.assertEqual(pick(["Cargo.toml"]), [WORKSPACE])

    def test_crate_manifest_runs_everything(self):
        self.assertEqual(pick(["crates/code/Cargo.toml"]), [WORKSPACE])

    def test_paths_outside_crates_run_everything(self):
        for p in ("assets/skills/x/SKILL.md", "data/model_profiles.toml", ".github/workflows/ci.yml",
                  "scripts/install.sh", "src-tauri/src/main.rs", ".config/nextest.toml", "brand/brand.json",
                  "PRIVACY.md", "docs/compass/a.md", "docs/eval/b.json"):
            with self.subTest(p=p):
                self.assertEqual(pick([p]), [WORKSPACE])

    def test_docs_only_falls_back_to_everything(self):
        # The changes job skips these PRs; if tests run anyway, run them all.
        self.assertEqual(pick(["docs/guide.md", "README.md"]), [WORKSPACE])

    def test_ignored_paths_do_not_widen_a_crate_pick(self):
        self.assertEqual(
            pick(["crates/code/src/a.rs", "docs/guide.md", "README.md", "screenshots/a.png", "research/n.md"]),
            args("code"),
        )

    def test_ui_and_changelog_do_not_widen_a_crate_pick(self):
        # No workspace crate reads ui/ or changelog.d/; src-tauri still does.
        self.assertEqual(
            pick(["crates/code/src/a.rs", "ui/src/App.tsx", "changelog.d/x.md"]),
            args("code"),
        )
        self.assertEqual(pick(["ui/src/App.tsx", "src-tauri/src/lib.rs"]), [WORKSPACE])

    def test_ui_or_changelog_alone_falls_back_to_everything(self):
        # The changes job skips the Rust jobs for these PRs; if they run anyway,
        # run them all.
        self.assertEqual(pick(["ui/src/App.tsx", "changelog.d/x.md"]), [WORKSPACE])

    def test_empty_diff_runs_everything(self):
        self.assertEqual(pick([]), [WORKSPACE])
        self.assertEqual(pick(["", "  "]), [WORKSPACE])

    def test_root_package_disables_narrowing(self):
        meta = dict(META, packages=META["packages"] + [pkg("rootpkg", ".")],
                    workspace_members=META["workspace_members"] + ["rootpkg 0.1.0"])
        meta["packages"][-1]["manifest_path"] = f"{ROOT}/Cargo.toml"
        self.assertEqual(pick(["crates/code/src/lib.rs"], meta=meta), [WORKSPACE])

    def test_non_member_packages_are_ignored(self):
        meta = dict(META, packages=META["packages"] + [pkg("vendored", "vendor/x", ["code"])])
        self.assertEqual(pick(["crates/code/src/lib.rs"], meta=meta), args("code"))


def real_packages():
    """name -> repo-relative dir for every member of the real workspace."""
    root = os.path.normpath(os.path.join(HERE, "..", ".."))
    with open(os.path.join(root, "Cargo.toml")) as f:
        members = re.search(r"members\s*=\s*\[(.*?)\]", f.read(), re.S).group(1)
    out = {}
    for rel in re.findall(r'"([^"]+)"', members):
        with open(os.path.join(root, rel, "Cargo.toml")) as f:
            out[re.search(r'^name\s*=\s*"([^"]+)"', f.read(), re.M).group(1)] = rel
    return out


def reaches_other_packages(root, rel, others):
    """Files under `rel` whose Rust code reads another package's files."""
    hits = []
    for dirpath, _, files in os.walk(os.path.join(root, rel)):
        if "/target" in dirpath:
            continue
        for name in files:
            if not name.endswith(".rs"):
                continue
            path = os.path.join(dirpath, name)
            with open(path, encoding="utf-8", errors="replace") as f:
                text = f.read()
            here = os.path.relpath(path, root)
            # A relative path literal that lands in another package.
            for lit in re.findall(r'"(\.\./[^"]*)"', text):
                target = os.path.normpath(os.path.join(os.path.dirname(here), lit))
                if any(target == o or target.startswith(o + "/") for o in others):
                    hits.append(f"{here}: {lit}")
            # A walk from the manifest dir up into the tree.
            if re.search(r"CARGO_MANIFEST_DIR|fn repo_root|fn workspace_root", text) and re.search(
                r'"\.\.|\.parent\(\)|\.ancestors\(\)', text
            ):
                hits.append(f"{here}: reads above its package from CARGO_MANIFEST_DIR")
    return hits


class RealTree(unittest.TestCase):
    def test_only_scanners_read_other_packages(self):
        # A test in a non-scanner package that reads another package's files
        # would be skipped when only that other package changes. Add the
        # package to SCANNERS in affected_crates.py instead.
        root = os.path.normpath(os.path.join(HERE, "..", ".."))
        pkgs = real_packages()
        for name, rel in pkgs.items():
            if name in SCANNERS:
                continue
            others = [r for n, r in pkgs.items() if n != name]
            with self.subTest(package=name):
                self.assertEqual(reaches_other_packages(root, rel, others), [])

    def test_the_check_sees_a_cross_package_read(self):
        root = os.path.normpath(os.path.join(HERE, "..", ".."))
        # grokhub-core's guard tests read crates/; the check must say so.
        hits = reaches_other_packages(root, "crates/grokhub-core", ["crates/grokhub-hub"])
        self.assertTrue(any("reads above its package" in h for h in hits), hits)


if __name__ == "__main__":
    unittest.main()
