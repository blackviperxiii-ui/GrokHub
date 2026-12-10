---
name: bag-and-tag
description: "Use when the user asks to bag and tag, bag-and-tag, use the bag and tag skill, promote beta to main, bump VERSION/CHANGELOG, tag a release, or publish GitHub Release artifacts, or types /bag-and-tag. Load this skill and follow its preflight; do not start a promotion unless they clearly asked in this turn."
aliases:
  - bag and tag
  - bag & tag
---

# Bag and Tag

Promote ritual: integration branch to stable branch (**beta → main** here), version bump, annotated tag, release artifacts, install verify. The branch names, version files and release workflow below are vstack's own. In another project, read its release doc first and use its branch names, version files and release tool. A step with no equivalent there is skipped with a one-line note. Not day-to-day beta PRs (**viper-mode** / **qa-walkthrough**). Do not start a promotion unless the user clearly asked in this turn.

**Read `GUIDE.md` in this folder** for preflight, reconcile, bump files, tag, and verify.

Cite **principle-prove-it-works**, **principle-make-operations-idempotent**, **AGENTS.md** branch rules.

## Playbook

1. **Preflight:** the user clearly asked to promote in this turn; beta tip green; Unreleased has content or bump is intentional.
2. **Reconcile:** compare `beta` vs `main` trees; never force-push either branch.
3. **Bump on beta:** `VERSION`, root `plugin.json`, `.cursor-plugin/plugin.json`, `.claude-plugin/plugin.json`, marketplace files; move CHANGELOG Unreleased → `## X.Y.Z`; PR → beta; squash-merge on green.
4. **Promote:** PR beta → main (squash-merge on green; same pattern as prior promote PRs).
5. **Bag & tag:** annotated `vX.Y.Z` on main tip matching VERSION (or `workflow_dispatch` Release on main).
6. **Artifacts:** confirm GitHub Release has tarball/zip/SHA256SUMS (`.github/workflows/release.yml`).
7. **Installers:** verify `install.sh` / `install_for.sh` / marketplace paths still match `docs/CONSUMING.md`.
8. **Report:** PR URLs, merge SHAs, release URL, `git diff beta main` empty.
