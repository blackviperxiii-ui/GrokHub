# CI policy: what runs when

This page describes which GitHub Actions jobs run on which event, as the workflows under `.github/workflows/` define them. If you change a workflow, update this page in the same PR.

Columns, left to right:

- **PR**: a pull request into `beta` or `main`. A cell that names one base applies only to PRs into that base.
- **Queue**: `merge_group`.
- **Beta**: a push to `beta`, which every merged PR makes.
- **Main**: a push to `main`, made by a promotion or a hotfix.
- **Tag**: a `v*` tag.
- **Nightly**: `nightly.yml` fires at 08:00 UTC from `main` and dispatches `ci.yml` and `release.yml` on `beta` with `nightly=true`. The build runs in `beta`'s cache scope, so `beta`'s code never writes the caches of `main`, which every branch reads.
- **Manual**: `workflow_dispatch`.

## ci.yml

| Job | PR | Queue | Beta | Main | Tag | Nightly | Manual |
|---|---|---|---|---|---|---|---|
| `changes`, `fmt`, `guards` | yes | yes | yes | yes | yes | yes | yes |
| `linux` (required) | code ¹ | yes | yes | yes | yes | yes ² | yes |
| `windows` (required) | into `main`, Rust ³ | yes | yes | yes | yes | yes ² | yes |
| `deny` | lock ⁴ | yes | no | yes | yes | yes ² | yes |
| `shell` | into `main`, ubuntu ⁵ | ubuntu, windows | ubuntu, windows ⁵ | ubuntu, windows | 3 OS | 3 OS ² | 3 OS |
| `shell-lint` ⁷ | into `beta`, shell ⁵ | no | no | no | no | no | no |
| `phone (android)` | into `main`, phone ⁶ | yes | phone ⁶ | phone ⁶ | yes | yes ² | yes |
| `phone (ios)` | no | no | no | no | yes | yes ² | yes |
| `cross-check` (macOS, iOS, Android, wasm) | no | no | no | no | yes | yes ² | yes |
| `windows-release` | no | no | no | no | no | yes ² | yes |
| `nightly-green` | no | no | no | no | no | yes | no |

1. Skipped when a PR touches only `docs/`, `*.md`, `screenshots/` or `research/`. Markdown that is compiled into the binaries counts as code: a PR that touches `crates/**/*.md`, `src-tauri/**/*.md` or `PRIVACY.md` runs `linux` and `windows`. So does a PR that touches `docs/compass/` or `docs/eval/`, which tests read from disk when they run. The `guards` job fails when Rust embeds a skipped file from anywhere else with `include_str!` or `include_bytes!`. It cannot see a file that a test opens when it runs, so a new test of that kind needs its path added to the `embedded` filter in `ci.yml` and to `scripts/ci-guards.d/90-embedded-markdown.sh`.
2. Skipped when `beta` has not moved since the last green nightly (see below).
3. Same as 1, and also skipped when a PR touches only `ui/` or workflows other than `ci.yml`.
4. Only when `Cargo.lock` or `deny.toml` changes.
5. Only when shell paths change: `ui/`, `src-tauri/`, `brand/`, the crates the shell builds, the root `Cargo.toml`, the root Rust config (`clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`, `.cargo/`), `ci.yml`, `release.yml` and the two scripts the shell tests read. The Windows WebView2 smoke test runs on every event that runs the Windows shell job.
6. Only when `ui/`, `src-tauri/` or `ci.yml` changes.
7. The lint and test half of `shell` on ubuntu: ui eslint, vitest, the UI build and the web smoke (`ui/e2e/web.mjs`), then `cargo fmt --check`, `cargo clippy --all-targets -D warnings` and, unless the PR is UI-only (`rust` false), `cargo nextest` for `src-tauri`. The desktop smoke and bundles still run only on push to `beta`. It restores the `shell-ubuntu-latest` cache that a push to `beta` saves, and never saves one. It is not a required check of its own: `linux` fails unless `shell-lint` passed, or was skipped because no shell path changed.

Every gate is a job-level `if:`, never a workflow-level path filter. A skipped job still reports, so a required check (`fmt`, `guards`, `linux`, `windows`, `pii-guard`) never sits waiting.

A skipped required check counts as passed. So `linux` and `windows` skip only when `changes` succeeded and decided to skip them. When `changes` fails, both run and fail in their first step.

A newer push to the same PR, or a newer push to `beta`, cancels the run it replaces. Runs on `main`, tags, the nightly and manual runs always finish.

### Nightly skip when green

The `changes` job looks up the cache key `ci-nightly-green-<beta sha>`. If the key is there, `code` is false and every build job skips. Only `changes`, `fmt` and `guards` run, all on Linux. `nightly-green` saves the key after a nightly in which no job failed or was cancelled. Any new commit on `beta` changes the SHA, so the next nightly runs in full. If the cache entry is evicted, the nightly just runs in full again.

## release.yml

Beta builds are on request only: a push to `beta` no longer starts release.yml. Run it by hand on `beta` (Actions → Release → Run workflow), or let the nightly dispatch it, to publish a `vX.Y.Z-beta.N` pre-release. `v*` tags still release as before.

| Job | Tag | Nightly | Manual on `beta` |
|---|---|---|---|
| `plan` | yes | yes | yes |
| `shell bundles` | 3 OS | 3 OS ⁷ | 3 OS, cached |
| `publish` | release (Latest only for `vX.Y.Z`) | pre-release ⁷ | pre-release |

7. The nightly skips everything after `plan` when `vX.Y.Z-beta.N` already exists, which means nothing new landed on `beta`.

- Rust caches (`shell-<os>`) are used only on the `beta` ref, the nightly included. Tags build cold.
- A beta build that has started finishes and publishes; only the newest waiting run builds next. Tag runs never cancel.
- A tag builds only when it is `v<VERSION>` or `v<VERSION>-beta.N` for the tagged commit. `plan` runs `scripts/release-tag-check.sh` before any build or signing, and the `guards` job fails when that call is missing or is not the first command for a tag (`scripts/ci-guards.sh`).
- `publish` downloads only the `shell-*` artifacts.
- Windows and macOS ignore letter case in file names, and Linux CI doesn't. The `guards` job fails when two tracked names in one folder (files, folders or links) or two JS/TS import names differ only by case, because a Windows checkout keeps only one of them and the Windows `ui` build would load the wrong file (`scripts/ci-guards.sh`). An import name counts `games/index.tsx` as `games` too.
- A manual run on any branch other than `beta` builds nothing.
- Pull requests and pushes to `main` never run release.yml.

## Other workflows

| Workflow | Runs on |
|---|---|
| `pii-guard.yml` (required `pii-guard`) | PR, Queue, push to `beta` and `main`. Superseded PR and beta runs are cancelled. |
| `nightly.yml` | Schedule (08:00 UTC) and manual. Dispatches the `ci.yml` and `release.yml` nightly on `beta`. Builds nothing. |
| `auto-merge.yml` | PR events into `beta`. Opt-in: enables squash auto-merge only when the PR carries the `merge-ok` label and is not skipped (draft, `hold`, `visual`, `needs-windows-shots`, or changes requested). Without `merge-ok` it disables auto-merge and does not merge. A `merge-ok` PR that is already clean can still be squash-merged here. Job-level concurrency so a skipped bot review does not cancel a ready_for_review run. Builds nothing. Base `main` does not run this job. |
| `retarget.yml` | PRs opened against `main`. Moves them to `beta`. Builds nothing. |
| `cards-sync.yml` | Bot workflow: schedule, issue and manual triggers. Builds nothing. |
| `claude.yml` | Non-draft, same-repo PRs into `beta` opened by people, not bots. Review-only: the `claude-review` job comments on the diff using the job token (`contents: read`). It never pushes, approves, labels or merges. A newer push cancels the older run. Not a required check. Builds nothing. |

## Beta merge gate

A repository ruleset on `beta` requires a pull request, one approving review (stale approvals are dismissed on push), and the Cursor app's `Cursor Approval Agent: Pull Request Router and Approver (3)` check. The router's approval is the review that satisfies the rule; a PR labelled `hold` is not approved. `Cursor Bugbot` and `Cursor Security Agent: Security Reviewer` run when a PR opens, not on later pushes, so they are not required checks; a check that never reports on a new push would block the PR. `hold-guard.yml` fails its `hold-guard` check while a PR into `beta` carries the `hold` label and passes once the label is removed; it reruns on `labeled` and `unlabeled`, so lifting `hold` turns it green without a new push. It becomes a required check on `beta` only after it exists on `beta`. `auto-merge.yml` also skips a PR labelled `hold`, and an agent never merges its own PR. Renaming or replacing the required check needs the matching ruleset change.

## Live eval (offline by default)

`cargo run -p nyx-agent --example eval -- --live` is opt-in. It needs
`GROKHUB_EVAL_API_KEY` and `--budget-usd` with `0 < amount <= 0.20`, and every
model call is held under that dollar/token cap. Default PR CI, the merge
queue, and push builds never pass `--live` or set that key: they stay on the
offline dry-run path (and the separate `live_eval` example is manual only).

## Rules for workflow changes

- Heavy jobs stay off pull requests: release builds, screenshots, packaging, macOS and full matrices. PRs run the light gate.
- Never add `--live` or `GROKHUB_EVAL_API_KEY` to a required PR job.
- Every job sets `timeout-minutes`.
- `actions/upload-artifact` steps for CI evidence (smoke and deck screenshots) keep files for 7 days or less. release.yml's build artifacts only carry files to `publish`, and the files ship on the GitHub release.
- Required check names (`fmt`, `guards`, `linux`, `windows`, `pii-guard`) don't change without the matching ruleset change.
- Actions are pinned to a commit SHA (`scripts/ci-guards.sh`).
