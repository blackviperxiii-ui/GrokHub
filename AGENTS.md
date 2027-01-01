# AGENTS.md — GrokHub notes

## Base branch
Feature/fix PRs → `beta`. CI is intentionally disabled for PRs. Do not wait for GitHub Actions or status checks, and do not treat missing checks as a failure. Run the local checks for every area you changed before pushing, and paste the output in the PR body. Never add a hold label. Builders open the PR into beta without a hold label, put the proof in the PR body (what was run and seen, plus the base branch and its starting SHA), and stop. Builders do not merge their own PRs. The maintainer's integrator reviews the PR and its local proof, and a different agent than the builder reviews every PR before the integrator squash-merges it. Only an explicit instruction in the task lets an agent merge its own PR. Update a PR branch with `git fetch origin && git merge origin/beta` (a merge commit), rerun the relevant local checks, and push normally. Never rebase or force-push. `.github/`, clippy, and release-script changes go the same way. Only `beta` → `main` promotion, tags, and releases need the maintainer's approval. Hotfixes → `main` only with the maintainer's approval, then merge-back PR into beta (merge commit). No version bump on beta PRs — add `changelog.d/<slug>.md`; promotions run `cargo xtask bump`. For verification, hold labels, coding lanes and branch updates, `AGENTS.md` is the current instruction.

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

## Bot
Prefer Grok Build on the box (roles: explore, plan, implementer). Cursor / Grok Build cloud agents are an active coding lane. One bot per job.

## Compass files
Read the compass file before editing a module: `docs/compass/README.md` lists one short map per crate and hot module (owns, change recipe, what breaks, gotchas). Fix it in the same PR when you move code; `compass_paths` fails on stale paths.

## Where code goes
- New frontend features go in `ui/src/features/<name>/` (component, API wrapper, tests, styles together); do not add new top-level files to `ui/src/`.
- New Tauri backend features go in `src-tauri/src/<name>/` modules; keep `src-tauri/src/lib.rs` to command registration only.
- Existing flat files stay put until a task already touches them (no mass moves).
- Enforced by `scripts/ci-guards.d/26-feature-folders.sh` (`ui/src` top-level allowlist + `lib.rs` `#[tauri::command]` ratchet).

## Cross-platform recode
Tauri 2 + React + TS shell approved (2026-10-23); it replaced the egui cabin. Plan and decisions: `docs/cross-platform/README.md`.

## Quality gates
Semgrep before Ready. dyl-review quick for draft asks — never dyl-ready-pr merge/babysit. Continual Learning keeps this file current.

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

## Branch cleanup
Delete own head after merge/close; scratch ASAP; never main/beta. GitHub auto-delete head branches is on.

## UI theme (Wave 1 + Critiquito motion 4–5)
- Composer glow: white `#e7e9ea` (`composer_glow_rgb` / FG). Breath via `icons::composer_breath`. Idle α≈0.25; streaming 0.25↔0.55; settle to idle in `GLOW_SETTLE_SECS` (200ms). Skip when `motion_ok` is false.
- Always permission: white ring on dark; settle fill α 0→1 and scale 0.98→1.0 over `ALWAYS_SETTLE_SECS` (140ms), then stop — no perpetual pulse.


## No personal info (hard rule)

This is open-source work meant for anyone to use. Keep every file, commit, PR and issue generic.

- Never include a real name, nickname used as a person, personal email, phone, address, employer, city, machine name, or real home-folder path. Where a name is needed, write "user". Paths use `/home/user`.
- Never mention the maintainer's other projects, personal bots or assistants, task boards, or personal workflow (Notion cards, Slack pings, approval habits). Examples use neutral names like `my-app`.
- Commits use the GitHub no-reply email. Squash merges use a clean subject and body with no `Co-authored-by` lines.
- Run `scripts/pii-guard/pii_guard.py` locally before pushing.

## Command Centre board guide (GitHub access only)

Canonical guide: `docs/agents/board-guide.md` (moved out of `.github`).

Work is planned on the Notion board "Grok Bot Command Centre". Cards with
Status = Ready sync to GitHub issues on blackviperxiii-ui/GrokHub (app "Nyx Agent").
You don't need Notion access: the issue is your copy of the card.

### Finding your work
1. Open issues with your label: nyx, cursor or antigravity.
2. Do High priority first, then lowest Order (both are shown on the card, linked from the issue).
3. Each issue links its Notion card and copies its Evidence / Fix / Acceptance.
4. There is no open-PR count cap.

### Board terms used in issues
- Status: Idea, Ready, Doing, Waiting, Needs you, Done, Notes.
- Assigned: Nyx, Cursor or Antigravity (matches your label).
- Priority: High, Medium, Low, Eh... Whenever.
- Order: pickup sequence. Lower goes first.
- Result: the card's outcome line. Picked up / Done at: start and finish dates.

### Working an issue
- Start: comment on the issue saying you've started (the card moves to Doing).
- PR body must include:
  - `Closes #N` (the issue number)
  - a one-line summary of the change
- On merge to beta, the cards-sync workflow sets the card to Done, fills in
  Done at, puts the PR link in Result and closes the issue. Don't do this yourself.
- Blocked: comment on the issue with what blocked you and what's needed,
  then stop. The card goes back to Ready with your note.

### Never
- Work issues labelled for another coder, or change their labels.
- Close or delete issues, or relabel your own issue to someone else.

### Repo rules
- PRs target beta only. Never main or genesis.
- Squash-merge style: one clean subject line, no Co-authored-by lines.
- Never rebase or force-push. Update a PR branch with `git fetch origin && git merge origin/beta` (a merge commit), rerun the relevant local checks, and push normally.
- CI is intentionally disabled for PRs. Do not wait for GitHub Actions or status checks, and do not treat missing checks as a failure. Run the local checks for every area you changed before pushing, paste the output in the PR body, then push once.
- There is no open-PR count cap.
- Merges: Never add a hold label. Builders open the PR into beta without a hold label, put the proof in the PR body (what was run and seen, plus the base branch and its starting SHA), and stop. Builders do not merge their own PRs. The maintainer's integrator reviews the PR and its local proof, and a different agent than the builder reviews every PR before the integrator squash-merges it. Never merge into main.
- No personal info in the repo: write 'user' for names and /home/user for paths.

Coders with Notion access: see `docs/agents/board-guide-notion.md`.

## PR quality gate (2026-12-09)

- **One Ready card per PR.** Cards start Draft; only Ready cards (with clear done-criteria) get built. Fuzzy or large work gets a scout pass first. Keep PRs small; no grab-bag PRs.
- **Current code.** Before starting, and again before merge, fetch origin and confirm the branch includes the latest base. Update with `git fetch origin && git merge origin/beta` (a merge commit); never rebase or force-push. Each PR states the `beta` (or default-branch) SHA it started from and exactly what it was tested on.
- **Real tests.** Tests must exercise real behavior (run the script or code against temp dirs or fixtures). Tests that only assert some text exists in a file don't count as proof.
- **Independent review.** A different agent than the builder reviews every PR before the integrator squash-merges it.
- **No self-merging.** Builders never merge or approve their own PRs.
- **Open PRs.** There is no open-PR count cap.
- **Releases.** Merged work soaks on `beta`, with one manual beta release a week. Never promote `beta` to `main` without the maintainer's explicit say-so.
- **Hold.** Never add a hold label. Never merge or approve a PR that already carries a legacy hold label.

## Local build and proof

There is no root `package.json`. Run all commands from the repo root. CI is intentionally disabled for PRs. Do not wait for GitHub Actions or status checks, and do not treat missing checks as a failure. Run the local checks for every area you changed before pushing, paste the output in the PR body, and list anything skipped. A shell or `src-tauri` change is never merged without the shell build. `--profile ci` is only the local nextest profile name in `.config/nextest.toml`.

```bash
# Install UI dependencies. There is no root package.json; run all commands from the repo root.
npm ci --prefix ui

# UI
npm --prefix ui run lint
npm --prefix ui run build          # tsc --noEmit && vite build
npm --prefix ui run test

# Formatting, both Cargo workspaces (check only)
cargo fmt --all -- --check && cargo fmt --manifest-path src-tauri/Cargo.toml --check

# Root Rust workspace
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo nextest run --workspace --locked --profile ci
# Fallback when cargo-nextest is not installed:
cargo test --workspace --locked

# src-tauri is a separate Cargo workspace and must be checked on its own
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
cargo nextest run --manifest-path src-tauri/Cargo.toml --locked --config-file .config/nextest.toml --profile ci

# Repo guards
bash scripts/ci-guards.sh

# UI layout changes
npm --prefix ui run layout-sweep

# Shell or src-tauri changes
node scripts/stage-hub-sidecar.mjs && ui/node_modules/.bin/tauri build -- --locked
```

## UI verification

- Typecheck from repo root with `-p ui/tsconfig.json`: `npx --prefix ui tsc -p ui/tsconfig.json --noEmit`.
- Run lint (`npm --prefix ui run lint`); `eslint-plugin-react-hooks` forbids synchronous `setState` inside `useEffect` (reset via `key`, event handlers, or async callbacks).
- Run Vitest through npm (`npm --prefix ui run test` or `npm --prefix ui run test -- <file>`) so `ui/vite.config.ts` loads; running `npx --prefix ui vitest` from repo root skips it.
- Add any stylesheet imported via `?raw` in tests to `test.css.include` in `ui/vite.config.ts` or Vitest stubs it to an empty string.
