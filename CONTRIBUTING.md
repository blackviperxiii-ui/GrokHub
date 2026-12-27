# Contributing to GrokHub

These rules apply to every contributor and every bot (Cursor, Claude, GrokHub). `CLAUDE.md` and `.cursor/rules/` hold the full repo gates; this is the short version.

## Beta first

- Every new feature and fix PR branches off `beta` and targets `beta`.
- `beta` moves to `main` only when the maintainer approves, as one squash-merged `beta` → `main` PR.
- Hotfixes go to `main` only when the maintainer approves. Afterward, `main` is merged back into `beta` with a merge commit, never a force-push.
- Never push straight to `main` or `beta`, never force-push, and never delete branches unless user asks.

## Open the PR, prove it, stop

- Open the PR into `beta` with the hold label and without `merge-ok`, put the proof in the PR body (what was run and seen, plus the base branch and its starting SHA), and stop. Do not merge it. The maintainer's integrator verifies the PR (Linux and Windows CI passing), removes hold, applies `merge-ok` and squash-merges it. The builder never creates or applies `merge-ok`. Only an explicit instruction in the task lets an agent merge its own PR.
- Only promoting `beta` to `main`, and the tag and release that follow, need the maintainer's approval. Stop and ask when CI can't go green or a product decision only the maintainer can make comes up.
- **Latest base branch:** the base is `beta` for feature and fix PRs, and `main` for hotfixes and the promotion. Fetch origin and merge the latest base into your branch (a merge commit, no rebase or force-push) before you start, before reporting the PR ready, right before merging into `beta`, and again before a tag the maintainer asked for. Name the base branch and its starting SHA in the PR body.
- Every PR body has the proof of work (the real run path exercised and what was seen) and a **Skipped / not verified** section.

## Versions

- PRs into `beta` don't bump the version. They add a fragment under `changelog.d/<slug>.md` (see `changelog.d/README.md`) and do not edit `CHANGELOG.md` or the version files; the `guards` check fails a PR without the `release` label that touches them.
- Semver: PATCH (`x.y.Z`) for a fix or polish rollout, MINOR (`x.Y.0`) for a promotion with at least one new user-facing feature, MAJOR (`X.0.0`) only with the maintainer's approval. No cap on any part.
- Beta builds carry `-beta.N` (e.g. `2.11.0-beta.3`), shown in Settings → About; `nyx-agent --version` prints the plain `X.Y.Z`. `src-tauri/build.rs` sets N from commits since the newest stable `vX.Y.Z` tag; never edit the Cargo version for them.
- Each `beta` → `main` promotion carries exactly one bump (PATCH or MINOR) and one release.
- A hotfix to `main` carries its own PATCH bump and is merged back into `beta`.
- A bump changes the files listed in `CLAUDE.md` (Commits, PRs, versions).

## Tests

- CI runs `cargo nextest run --workspace --locked --profile ci` (each test in its own process, in parallel), `cargo test --doc --workspace --locked`, and `cargo clippy --workspace --all-targets -- -D warnings` on Linux and Windows.
- Which CI jobs run on which event (PR, merge queue, `beta` and `main` pushes, tags, nightly, manual) is in [docs/ci-policy.md](docs/ci-policy.md).
- Locally, run only the tests you touched. They use a temp data folder, never the app's own.
- Without nextest, `cargo test --workspace --locked` runs one test at a time in each test binary (`.cargo/config.toml`), so it needs no extra flags.
- Tests assert literal expected values. Never skip, ignore, delete, or loosen a test to get green.
- Format only the lines you touch; don't mass `cargo fmt`.

## Channels on your machine

- `./scripts/install.sh --user --channel beta` switches a Linux install to beta.
- `./scripts/install.sh --user --channel stable` switches it back to `main`.
- `./scripts/install.sh --user` builds and installs the Tauri app and the hub.
- See the **Channels** section of [docs/REFERENCE.md](docs/REFERENCE.md) for details.

## Branch cleanup
After merge or close, delete your head branch. Scratch branches go as soon as the proof is done. Never delete `main` or `beta`.

## Merge-back (main → beta)
After a hotfix or a promotion lands on `main`, bring `beta` up with a **PR from main into beta**, merged with a **merge commit** (not squash), after linux + windows CI. Direct pushes to `beta` are blocked when the branch ruleset is active.

## Tooling
- Semgrep before Ready. dyl-review for draft asks only. Continual Learning updates `AGENTS.md`. No dyl-ready-pr merge/babysit.
- Grok Build bundled roles: explore, plan, implementer (use implementer for build/code).

