# GrokHub repo gates

Rust crates (`crates/`) and the Tauri desktop app (`src-tauri/`, `ui/`). These rules apply to every Cursor, Claude, and Grok chat working here. For verification, hold labels, coding lanes and branch updates, `AGENTS.md` is the current instruction. Other rule copies under `.cursor/rules/` may lag; follow `AGENTS.md` when they disagree.

## Product & UX Guardrails (Allowed / Not Allowed)

These rules are non-negotiable for every Nyx Agent change, including Print Lab. A change that breaks one is not done, whatever the card says.

### Fluid, clean, premium UI across every screen size
- **Allowed:** Every page, panel, and component is fluid and uses the full screen space cleanly on laptop, 1080p, 1440p, and ultrawide monitors. Keep consistent spacing, alignment, and visual hierarchy, with cohesive premium desktop styling, and make every list and panel scroll to its last item.
- **Not allowed:** Fixed narrow centered columns that leave dead black voids on the sides. Squeezed control strips (for example a 180px strip). Clipped scroll traps (`overflow-hidden` without `min-h-0` / `overflow-y-auto`). Double scrollbars. Layouts that look thrown together or land inconsistently.

### No approval popups on harmless controls
- **Allowed:** A confirmation only for genuinely destructive or physical-safety actions: deleting user data, starting or canceling a physical 3D print, or sending external messages.
- **Not allowed:** Confirmation modals or second-click approval gates on harmless controls the user clicked, such as toggling printer lights, fans, or the camera, editing spool metadata, settings toggles, or view switches.

### No sandboxing / no restrictive jails
- **Allowed:** Nyx Agent is a full-access, trustworthy desktop super app that relies on intelligence and checkpoints.
- **Not allowed:** Never propose or add OS sandboxing, workspace filesystem jails, or restrictive shell approval popups.

### No persistent config cards in Chat, and no arbitrary limit clutter
- **Allowed:** A feature opt-in is a clean, dismissible **Yes / No** notification, plus a simple **Yes / No** toggle in Settings.
- **Not allowed:** Persistent settings, onboarding, or feature-config boxes injected inline in the Chat view. Arbitrary daily or monthly dollar-cap or quota-limit forms on features.

### Useful notifications only (no self-action spam)
- **Allowed:** Notifications are reserved for genuinely useful alerts or clean Yes / No opt-ins. Section actions stay scoped strictly to their own section.
- **Not allowed:** Notifications that confirm an action the user just clicked (for example "Marked N items seen" or "Dismissed: ..."). `Mark all seen` in `What's New` must never dismiss unrelated Pulse cards.

### Hardware-agnostic and cross-platform
- **Allowed:** Detect and adapt smoothly across any user's hardware (CPU-only laptops, low-to-high VRAM NVIDIA, AMD, and Intel GPUs, Apple Silicon unified memory) and OS (Windows, macOS, Linux).
- **Not allowed:** Hardcoding, optimizing, or tuning the architecture around one specific machine.

### Print Lab slicer policy
- **Allowed:** The default built-in slicer engine is **Creality Print CLI**. Every other engine (PrusaSlicer CLI, BambuStudio CLI, CuraEngine, OrcaSlicer) stays an optional choice the user can select, with 1-click install or auto-detect in Settings. Invoke CLI engines strictly out-of-process.
- **Not allowed:** Linking AGPL slicer code into Rust, or removing the optional engines.

## Branches, merges, releases
- **Beta first.** Every new feature and fix PR from every bot (Cursor, Claude, GrokHub) branches off `beta` and targets `beta`. `beta` moves to `main` only with the maintainer's approval, as one squash-merged `beta` → `main` PR. Hotfixes go to `main` only with the maintainer's approval, and then `main` is merged back into `beta` (a merge commit, no force). Never push straight to `main` or `beta`, never rebase or force-push, never delete branches unless user asks. Update a PR branch with `git fetch origin && git merge origin/beta` (a merge commit), rerun the relevant local checks, and push normally.
- **Open the PR, prove it, stop.** CI is intentionally disabled for PRs. Do not wait for GitHub Actions or status checks, and do not treat missing checks as a failure. Run the local checks for every area you changed before pushing, and paste the output in the PR body. Never add a hold label. Every agent (Cursor, Claude, GrokHub, any bot) opens the PR into beta without a hold label, puts the proof in the PR body (what was run and seen, plus the base branch and its starting SHA), and stops. Builders do not merge their own PRs. The maintainer's integrator reviews the PR and its local proof, and a different agent than the builder reviews every PR before the integrator squash-merges it. Only an explicit instruction in the task lets an agent merge its own PR. Stop and ask when a product decision only the maintainer can make comes up. The steps that need the maintainer's approval are promoting `beta` to `main` and the tag/release that follows. Steps: `.cursor/rules/merge-prs.mdc`.
- `.github/`, `clippy.toml`, and release scripts (`scripts/name-shell-bundles.sh`, `scripts/shell-update-manifest.sh`, `packaging/aur/`) ship in PRs like any other change: local checks pass, then the maintainer's integrator merges it into `beta`. Version bumps still only belong on a `release`-labeled promotion or hotfix (`cargo xtask bump`).

## Secrets
- Never commit `.env*` (only `.env.example`), tokens, keys, certs, `auth.json`, `secrets.json`, or credential files. Tests use obvious fakes (`sk-abcdefghijklmnopqrstuv`).
- Never read, copy, link, or reuse `~/.grok/auth.json` or `~/.grok/config.toml`, or the Grok CLI's credentials. Imagine uses its own sign-in in the OS keychain.
- If you find a committed secret, don't rewrite history. Report the file, commit, type, and first 4 characters, never the value.

## Tests (local verification)
Agents run these checks locally on Linux with the toolchain from `rust-toolchain.toml` (stable). CI is intentionally disabled for PRs. Do not wait for GitHub Actions or status checks, and do not treat missing checks as a failure. The full command set, including the separate `src-tauri` workspace, lives in `AGENTS.md` under **Local build and proof**.

```sh
cargo nextest run --workspace --locked --profile ci
cargo test --doc --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

- nextest runs each test in its own process, in parallel (`.config/nextest.toml`). Without nextest, `cargo test --workspace --locked` runs the same tests one at a time (`.cargo/config.toml` sets `RUST_TEST_THREADS=1`). A test that only fails side by side goes in the `serial` group with a comment, never skipped. `--profile ci` is only the local nextest profile name in `.config/nextest.toml`.

- Tests get a temp data folder instead of the app's own with no setup (`nyx_core::test_support::data_dir`, on through each crate's `[dev-dependencies]`), and fail when `NYX_CONFIG` or `GROKHUB_CONFIG` names the real one. They can still read the real `~/.grok`. Run only the crate or test you changed, then run the full local checks for the areas you changed before opening the PR.
- **Test shape:** assert literal expected values, no tautologies (would it still pass if the code returned a default or stub?). Never skip, `#[ignore]`, delete, or loosen a test to get green; fix the code and report suspect tests. Don't add `#[allow(dead_code)]`; delete dead code.
- Don't mass `cargo fmt`. Format only the lines you touch.

## How bots work
- **Proof of work:** every PR body names the real run path exercised and what was seen (passing local checks are the floor, not the proof), plus a **Skipped / not verified** line.
- **Findings:** log non-blocking findings to the box findings log and fix them in batches; no per-finding or one-test PRs.
- **Stacks:** order them so every PR ends with passing local checks; one agent owns stack topology by merging, others push only their own branch.
- **Agent briefs** follow the template: intent, data shape, scope and non-goals, file boundaries, required evidence, file pointers, exact error plus at most 20 log lines.
- **Local check failures:** find and fix the cause, then rerun the failing check locally.
- **Latest base branch:** the base branch is `beta` for feature and fix PRs, and `main` for hotfixes and the `beta` → `main` promotion. Before touching a branch, fetch origin, confirm it is based on the latest base branch, and merge the base into it with `git fetch origin && git merge origin/beta` (a merge commit; no rebase or force-push). Fetch and re-check before reporting a PR ready, right before merging into `beta`, and again before a tag the maintainer asked for. Right before merging, merge a newer base in again only when GitHub reports a conflict or the new base commits touch a file the PR touches, a lockfile, or `.github/` (check with `git diff --name-only <base the PR last had> origin/beta`); otherwise merge as is and name the base SHA you checked, so an unrelated bump doesn't require rerunning the local checks. Never render or screenshot from a stale checkout. Every PR body and report names the base branch and the SHA the work started from.

## Commits, PRs, versions
- Titles: a plain sentence for PRs into `beta`. A PR that bumps (a promotion or a hotfix) uses `Cabin X.Y.Z: <what changed>`, or a plain sentence ending in `(X.Y.Z)`. Add a short bullet body and the PR number when merged.
- **Versions:** PRs into `beta` don't bump the version. Add a fragment under `changelog.d/<slug>.md` (see `changelog.d/README.md`); do not edit `CHANGELOG.md` or the version files. Semver: **PATCH** (`x.y.Z`) is a fix or polish rollout; **MINOR** (`x.Y.0`, patch back to 0) is a promotion with at least one new user-facing feature; **MAJOR** (`X.0.0`) is a big milestone, only with the maintainer's approval. No cap on any part (`2.10.99` was followed by `2.11.0` because it added features, not because of a cap). Each `beta` → `main` promotion carries exactly one bump (PATCH or MINOR by that rule) and one release. A hotfix to `main` is a PATCH bump and is merged back into `beta`. Beta builds carry `-beta.N` (e.g. `2.11.0-beta.3`) so beta never burns release numbers: `VERSION` stays plain and `src-tauri/build.rs` labels `X.Y.Z-beta.N` with N = commits since the newest stable `vX.Y.Z` tag; never edit the Cargo version for it.
- A promotion or hotfix labels the PR `release` and runs `cargo xtask bump <X.Y.Z>`, which updates the same files as #453 (`VERSION`, `Cargo.toml` `[workspace.package] version`, the `nyx-*` entries in `Cargo.lock`, `docs/REFERENCE.md` headline and Latest rows; `README.md` has no version strings), `packaging/PKGBUILD`, `packaging/aur/PKGBUILD`, and the shell's `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock` and `src-tauri/tauri.conf.json`) and folds `changelog.d/*.md` plus any leftover `## Unreleased` bullets into a dated `CHANGELOG.md` section with the Arch and shell artifact lines. `scripts/ci-guards.sh` keeps copies in lockstep (`cargo xtask bump --check`) and fails a non-`release` PR that touches those version files.
- Don't bump the Imagine `Quality (v2.0)`, specs marked `(do not bump)`, the diagnostics fixture, or `packaging/nyx-agent.desktop` `Version=`.

## Branch cleanup
- After a PR merges or closes, delete **your own** head branch (`gh pr view --json headRefName` then `git push origin --delete <branch>`). Prefer GitHub auto-delete when enabled.
- Delete scratch / proof / throwaway branches as soon as the proof is done.
- Never delete `main` or `beta`.

## Which bot runs the job
- **Grok Build** (this box): default for coding, PRs, Semgrep, and GrokHub ship work. Cursor / Grok Build cloud agents are an active coding lane.
- **Cursor**: UI Critiquito handoff coordination stays with the parent. Prefer Grok Build for implement/explore/plan roles when both are available.
- Pick one bot per job; do not double-run the same PR.

## Grok Build roles (bundled)
Grok Build 1.0.49+ ships explore / plan / implementer (and reviewer, test-writer, …) under `~/.grok/bundled/roles/`. There is no separate "build" role name — use **implementer** for build/code. Invoke with `grok --agent <role>` or project agent config when spawning subagents. Do not invent custom role TOML unless user asks.

## Cross-platform recode
- user approved Tauri 2 + React + TS for the cross-platform shell (2026-10-23); it replaced the egui cabin. Electron stays out.
- Never add a hold label. Open the PR into `beta` without a hold label and stop; the maintainer's integrator merges it. Only `beta` → `main`, tags, and releases need the maintainer. Plan, phases and open decisions: `docs/cross-platform/README.md`.

## Semgrep + dyl-review + Continual Learning
- Run **Semgrep** on touched paths before marking a PR Ready (`semgrep --config=auto` or the Semgrep plugin). Fix or justify findings in the PR body. Do **not** use dyl-ready-pr merge/babysit.
- **dyl-review** (quick): draft review asks for the human; do not use dyl-ready-pr to merge or babysit. Agents open the PR, post proof, and stop; the maintainer's integrator merges.
- **Continual Learning**: when mining chats, update `AGENTS.md` via the continual-learning skill / agents-memory-updater. Keep AGENTS.md short and factual.

## Skill cues
Reach for these coding skills at the matching moment (same practice by hand if a skill is not installed). Cues only — do not vendor plugin or skill files into the repo.

- **check-compiler-errors** after Rust or TypeScript edits, before pushing
- Rerun the relevant local checks when local verification fails or when new changes are merged in
- **fix-merge-conflicts** while merging `origin/beta` when a PR is behind `beta`
- **verify-this** or **run-smoke-tests** before marking work Done
- **blast-radius** before changing shared code (router, agent loop, memory, local model launcher)
- **tdd** for logic with clear behavior
- **statechart** for multi-state flows (online/offline/degraded, intentions)
- **make-pr-easy-to-review** when opening a PR

## Require vstack
Coding agents working on this repo use the [vstack](https://github.com/blackviperxiii-ui/vstack) skills; start with `viper-mode`. Do not copy vstack skills or rules into this repository.
- Claude Code: `.claude/settings.json` adds the vstack marketplace and turns on `vstack@vstack`, so it loads once you trust the folder. If `/plugin` doesn't list it, run `/plugin marketplace add blackviperxiii-ui/vstack` and `/plugin install vstack@vstack`.
- Cursor: import `blackviperxiii-ui/vstack` as a team marketplace; set it to Required and enable Auto Refresh.
- Other agents (Codex, Copilot, Jules): run `npx skills add blackviperxiii-ui/vstack -g -y` before you start, so the skills install for your user and nothing lands in the repo.
- The `blast-radius`, `tdd` and `statechart` cues above are vstack skills (`/vstack:blast-radius` and so on once the plugin loads).

How to use vstack here:
- Start nontrivial work with `viper-mode`. It routes to `how` and `why` before edits, `architect` for new modules, `blast-radius` before shared code, `tdd` for bugs and `interrogate` for reviews.
- Issues and board cards: run `follow-through` from pickup to PR (start comment, blocked note, done with proof).
- PR bodies and docs: `technical-writing`.
- `ui/` TypeScript: `typescript-best-practices`. Multi-state flows: `statechart`. Before a beta to main promotion: `qa-walkthrough`.
- No install? Read a skill straight from `https://github.com/blackviperxiii-ui/vstack/blob/main/skills/<name>/SKILL.md`.

## No personal info (hard rule)

This is open-source work meant for anyone to use. Keep every file, commit, PR and issue generic.

- Never include a real name, nickname used as a person, personal email, phone, address, employer, city, machine name, or real home-folder path. Where a name is needed, write "user". Paths use `/home/user`.
- Never mention the maintainer's other projects, personal bots or assistants, task boards, or personal workflow (Notion cards, Slack pings, approval habits). Examples use neutral names like `my-app`.
- Commits use the GitHub no-reply email. Squash merges use a clean subject and body with no `Co-authored-by` lines.
- Run `scripts/pii-guard/pii_guard.py` locally before pushing.

## PR quality gate (2026-12-09)

- **One Ready card per PR.** Cards start Draft; only Ready cards (with clear done-criteria) get built. Fuzzy or large work gets a scout pass first. Keep PRs small; no grab-bag PRs.
- **Current code.** Before starting, and again before merge, fetch origin and confirm the branch includes the latest base. Update with `git fetch origin && git merge origin/beta` (a merge commit); never rebase or force-push. Each PR states the `beta` (or default-branch) SHA it started from and exactly what it was tested on.
- **Real tests.** Tests must exercise real behavior (run the script or code against temp dirs or fixtures). Tests that only assert some text exists in a file don't count as proof.
- **Independent review.** A different agent than the builder reviews every PR before the integrator squash-merges it.
- **No self-merging.** Builders never merge or approve their own PRs.
- **Open PRs.** There is no open-PR count cap.
- **Releases.** Merged work soaks on `beta`, with one manual beta release a week. Never promote `beta` to `main` without the maintainer's explicit say-so.
- **Hold.** Never add a hold label. Never merge or approve a PR that already carries a legacy hold label.
