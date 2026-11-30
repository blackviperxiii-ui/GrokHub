#!/usr/bin/env python3
"""Pick which workspace packages a pull request's tests must cover.

Prints cargo package args for nextest and doctests: `--workspace`, or one
`-p NAME` per package. A package is picked when a file under its directory
changed, and so is every workspace package that depends on it (directly or
through others, dev-dependencies included). Any pick also takes the
SCANNERS: packages whose tests read other packages' source files from disk
(the offline, xAI and Grok CLI guards, egress coverage, the self-improvement
loop's host check), since a change can break them without being their
dependency. Anything the script can't place
in one package runs the whole workspace: Cargo files, CI, scripts, assets,
data, packaging, src-tauri, and any path it doesn't know. Docs, screenshots,
research, top-level Markdown (except PRIVACY.md), changelog fragments and
ui/ are ignored: no workspace crate compiles in or reads them (ci-guards
90-embedded-markdown.sh fails on an include_str! of ui/ or changelog.d/
under crates/ or xtask/). The `changes` job skips the Rust jobs when a PR
touches nothing else.

Usage: affected_crates.py METADATA_JSON < changed-paths
"""
import json
import sys

WORKSPACE = "--workspace"
# Read from disk or compiled in by tests (see ci.yml `embedded`).
FULL_DOCS = ("docs/compass/", "docs/eval/")
# The Tauri shell's frontend and the changelog fragments; shell-lint and
# guards check those.
IGNORED_PREFIXES = ("docs/", "screenshots/", "research/", "ui/", "changelog.d/")
# Packages with tests that read other packages' files from disk. Tested by
# test_affected_crates.py against the real tree: a package outside this list
# whose Rust code reaches above its own directory fails that test.
SCANNERS = ("grokhub-core", "grokhub-agent", "xtask")


def packages(metadata):
    root = metadata["workspace_root"].rstrip("/") + "/"
    members = set(metadata["workspace_members"])
    pkgs = {}
    for p in metadata["packages"]:
        if p["id"] not in members:
            continue
        manifest = p["manifest_path"]
        if not manifest.startswith(root):
            return None
        rel_dir = manifest[len(root):].rsplit("/", 1)[0]
        if not rel_dir or rel_dir == manifest[len(root):]:
            # A package at the workspace root owns every path; no narrowing.
            return None
        deps = {d["name"] for d in p["dependencies"]}
        pkgs[p["name"]] = (rel_dir + "/", deps)
    return pkgs


def select(metadata, paths, scanners=SCANNERS):
    pkgs = packages(metadata)
    if not pkgs or not set(scanners) <= set(pkgs):
        # A renamed or removed scanner: no narrowing until the list is fixed.
        return [WORKSPACE]
    hit = set()
    for path in paths:
        path = path.strip()
        if not path:
            continue
        if path.startswith(FULL_DOCS):
            return [WORKSPACE]
        if path.startswith(IGNORED_PREFIXES):
            continue
        if "/" not in path and path.endswith(".md") and path != "PRIVACY.md":
            continue
        owner = [n for n, (d, _) in pkgs.items() if path.startswith(d)]
        if len(owner) != 1:
            return [WORKSPACE]
        name = owner[0]
        # A manifest change can change features or deps for its dependents.
        if path == pkgs[name][0] + "Cargo.toml":
            return [WORKSPACE]
        hit.add(name)
    if not hit:
        return [WORKSPACE]
    # Close over reverse dependencies inside the workspace.
    changed = True
    while changed:
        changed = False
        for name, (_, deps) in pkgs.items():
            if name not in hit and deps & hit:
                hit.add(name)
                changed = True
    # Their tests read the changed files; their dependents don't, so no closure.
    hit |= set(scanners)
    if hit == set(pkgs):
        return [WORKSPACE]
    args = []
    for name in sorted(hit):
        args += ["-p", name]
    return args


def main():
    with open(sys.argv[1]) as f:
        metadata = json.load(f)
    print(" ".join(select(metadata, sys.stdin.read().splitlines())))


if __name__ == "__main__":
    main()
