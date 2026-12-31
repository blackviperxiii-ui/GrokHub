# CI policy: what runs when

For verification, hold labels, coding lanes and branch updates, AGENTS.md is the current instruction. CI is intentionally disabled for PRs. Do not wait for GitHub Actions or status checks, and do not treat missing checks as a failure. Run the local checks for every area you changed before pushing, and paste the output in the PR body. The full command set, including the separate src-tauri workspace, lives in AGENTS.md under **Local build and proof**. Never add a hold label. Update a PR branch with `git fetch origin && git merge origin/beta` (a merge commit), rerun the relevant local checks, and push normally. Never rebase or force-push.

The following workflow definitions are currently disabled: `ci.yml`, `ci-full.yml`, `ci-proof.yml`, `pii-guard.yml`, `auto-merge.yml`, `hold-guard.yml`, `claude.yml` and `retarget.yml`. `release.yml`, `nightly.yml` and `cards-sync.yml` remain active and keep their separate roles.

This page remains an inventory of the workflow definitions under `.github/workflows/`. If you change a workflow, update this page in the same PR.

CI has two halves in the workflow definitions. `ci.yml` was the lean Linux gate that every pull request and every push to `beta` ran; it aimed for a median of 6 minutes or less and a p90 of 10 or less. `ci-full.yml` was everything heavy (Windows, macOS, phones, bundles, screenshots), and it ran only on the nightly, on `v*` tags and by hand. Heavy jobs never ran on a pull request.

## ci.yml: the gate (disabled)

Runs on a pull request into `beta` or `main` (opened, synchronize, reopened, ready_for_review), on a push to `beta`, and by hand. `ci-full.yml` also calls it with `full: true`, which runs every job with no path gating and the full test suite.

| Job | Runs when |
|---|---|
| `changes` | always. Decides what the rest runs. |
| `fmt` | Rust or shell paths changed. `cargo fmt --check` for the root workspace and `src-tauri`. |
| `versions` | any code changed. `scripts/check-tauri-versions.mjs`: the npm `@tauri-apps/*` packages in `ui/package-lock.json` must match the `tauri*` crates in `src-tauri/Cargo.lock` on major.minor. |
| `guards` | always, except a docs-only PR. `scripts/ci-guards.sh`, plus the helper self-tests whose files changed (`.github/scripts/helper_tests.py` picks them; all of them on a push or when `ci.yml` changed). |
| `rust-lint` | Rust paths changed. `cargo clippy --workspace --all-targets --locked -- -D warnings`. |
| `rust-test` | Rust paths changed. `cargo nextest` on the crates the diff reaches (`scripts/affected_crates.py`, whole workspace on a push or a shared change), then doc tests. The `ci` nextest profile retries a failed test once, so a flake shows as FLAKY, not red. |
| `ui` | `ui/`, `brand/` or `ci.yml` changed. `npm ci`, eslint, `tsc --noEmit`, vitest, and the web smoke (`ui/e2e/web.mjs`) when `ui/` or `brand/` changed. |
| `shell` | `ui/`, `src-tauri/` or the crates the shell builds changed. Builds the UI and runs clippy for `src-tauri`; runs its nextest and doc tests only when Rust under the shell changed. |
| `deny` | `Cargo.lock`, `src-tauri/Cargo.lock` or `deny.toml` changed. |
| `ci-gate` | always. Passes only when every job above passed or was skipped. `ci-gate` was the workflow's aggregate job and is not a required PR check. |
| `report-failure` | PRs from this repository. Keeps one comment on the PR naming the failed jobs, the failed step, the run link and the last 30 log lines; edits it to say fixed on the next green run. |
| `notify-failure` | pushes to `beta`. Opens one `ci-failure` issue per workflow (`CI failure on beta: <workflow>`), comments on it when the next run also fails, and closes it on the next green run. |
| `auto-merge` | PRs into `beta` after `ci-gate` passed. Calls `auto-merge.yml`, which acts only on PRs labelled `merge-ok`. |

A docs-only PR (`docs/`, `*.md`, `screenshots/`, `research/`) runs only `changes` and `ci-gate`, in under a minute. Markdown compiled into the binaries counts as code: a PR that touches `crates/**/*.md`, `src-tauri/**/*.md` or `PRIVACY.md` runs the Rust jobs, and so does one that touches `docs/compass/` or `docs/eval/`, which tests read from disk. The `guards` job fails when Rust embeds a skipped file from anywhere else with `include_str!` or `include_bytes!`. It cannot see a file a test opens at run time, so a new test of that kind needs its path added to the `embedded` filter in `ci.yml` and to `scripts/ci-guards.d/90-embedded-markdown.sh`.

A UI-only PR skips the root Rust jobs, and a PR that touches only `crates/` skips `ui`.

Every gate is a job-level `if:`, never a workflow-level path filter, so every job reports. A skipped job counts as passed. `ci-gate` runs even when a job before it failed (`!cancelled()`), and its first step fails when `changes` itself failed, so a broken filter can never turn into a green skip. `scripts/ci-guards.d/50-changes-gate.sh` fails when a job is missing from `ci-gate`'s `needs` or when that first step is gone.

A newer push to the same PR cancels the run it replaces. A push to `beta` never cancels, so every merged commit gets a full result. Caches are saved only from pushes to `beta` and from `ci-full.yml`, never from a PR.

## ci-full.yml: the heavy half (disabled)

Runs on the nightly (`nightly.yml` dispatches it on `beta` at 08:00 UTC), on `v*` tags and by hand. It runs:

| Job | What it does |
|---|---|
| `ci` | `ci.yml` with `full: true`: every Linux job on the whole workspace, the Tauri version check included |
| `deny` | `cargo deny` for both workspaces |
| `vstack-upstream` | the vstack upstream check |
| `shell` (ubuntu, windows, macos) | the desktop shell: tests, release bundles and the tauri-driver desktop smoke (Linux and Windows) |
| `windows` (1/2, 2/2) | the workspace's clippy and tests on Windows, in two parts |
| `windows-release` | the Windows release build |
| `cross-check` | macOS, iOS, Android and wasm checks |
| `phone` (android, ios) | the phone builds |
| `ui-shots` | UI screenshots; never fails the run (`continue-on-error`) |
| `nightly-green` | saves the green marker for the nightly skip |
| `notify-failure` | the same one-issue-per-workflow loop as `ci.yml` |

Runs of `ci-full.yml` never cancel each other.

### Nightly skip when green

The nightly looks up the cache key `ci-nightly-green-<beta sha>`. If the key is there, every heavy job skips. `nightly-green` saves the key after a nightly in which no job failed or was cancelled. Any new commit on `beta` changes the SHA, so the next nightly runs in full. If the cache entry is evicted, the nightly just runs in full again.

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
- `plan` first runs the Tauri version check (`scripts/check-tauri-versions.mjs`), so a mismatch stops the release before any build.
- A failed release run opens or updates the `CI failure on <branch>: Release` issue, and the next green run closes it.
- A tag builds only when it is `v<VERSION>` or `v<VERSION>-beta.N` for the tagged commit. `plan` runs `scripts/release-tag-check.sh` before any build or signing, and the `guards` job fails when that call is missing or is not the first command for a tag (`scripts/ci-guards.sh`).
- `publish` downloads only the `shell-*` artifacts.
- Windows and macOS ignore letter case in file names, and Linux CI doesn't. The `guards` job fails when two tracked names in one folder (files, folders or links) or two JS/TS import names differ only by case, because a Windows checkout keeps only one of them and the Windows `ui` build would load the wrong file (`scripts/ci-guards.sh`). An import name counts `games/index.tsx` as `games` too.
- A manual run on any branch other than `beta` builds nothing.
- Pull requests and pushes to `main` never run release.yml.

## Other workflows

| Workflow | Runs on |
|---|---|
| `pii-guard.yml` (`pii-guard`) (disabled) | PR, Queue, push to `beta` and `main`. Superseded PR and beta runs are cancelled. |
| `nightly.yml` | Schedule (08:00 UTC) and manual. Dispatches `ci-full.yml` and `release.yml` on `beta`. Builds nothing. |
| `auto-merge.yml` (disabled) | PR events into `beta`. Opt-in: enables squash auto-merge only when the PR carries the `merge-ok` label and is not skipped (draft, `hold`, `visual`, `needs-windows-shots`, or changes requested). Without `merge-ok` it disables auto-merge and does not merge. A `merge-ok` PR that is already clean can still be squash-merged here. Job-level concurrency so a skipped bot review does not cancel a ready_for_review run. Builds nothing. Base `main` does not run this job. |
| `retarget.yml` (disabled) | PRs opened against `main`. Moves them to `beta`. Builds nothing. |
| `cards-sync.yml` | Bot workflow: schedule, issue and manual triggers. Builds nothing. |
| `claude.yml` (disabled) | Non-draft, same-repo PRs into `beta` opened by people, not bots. Review-only: the `claude-review` job comments on the diff using the job token (`contents: read`). It never pushes, approves, labels or merges. A newer push cancels the older run. Not a required check. Builds nothing. |

## Beta merge gate

The integrator merges into `beta` after local checks and independent review. Never add a hold label and never merge or approve a PR carrying a legacy hold label. An agent never merges its own PR. The beta ruleset requires a pull request and currently lists no required status checks. The disabled `hold-guard.yml` previously failed when a PR carried a hold label. Historical note: older rulesets required one approving review and a Cursor approval check; `auto-merge.yml` also skipped a PR labelled `hold`. Renaming or replacing a Required check names (`ci-gate`, `pii-guard`) entry needs the matching ruleset change.

## Live eval (offline by default)

`cargo run -p nyx-agent --example eval -- --live` is opt-in. It needs
`GROKHUB_EVAL_API_KEY` and `--budget-usd` with `0 < amount <= 0.20`, and every
model call is held under that dollar/token cap. The disabled CI workflow
definitions for default PR builds never pass `--live` or set that key: they
stay on the offline dry-run path (and the separate `live_eval` example is
manual only).

## Rules for workflow changes

- Heavy jobs stay off pull requests: release builds, screenshots, packaging, Windows, macOS, phones and full matrices. PRs are verified locally.
- Never add `--live` or `GROKHUB_EVAL_API_KEY` to a required PR job.
- Every job sets `timeout-minutes`.
- `actions/upload-artifact` steps for CI evidence (smoke and deck screenshots) keep files for 7 days or less. release.yml's build artifacts only carry files to `publish`, and the files ship on the GitHub release.
- Required check names (`ci-gate`, `pii-guard`) don't change without the matching ruleset change. New jobs in `ci.yml` go in `ci-gate`'s `needs`, never into the ruleset.
- Heavy jobs go in `ci-full.yml`, never in `ci.yml`.
- Actions are pinned to a commit SHA (`scripts/ci-guards.sh`).
