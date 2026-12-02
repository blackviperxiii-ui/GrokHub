# Antigravity as a subagent: scout findings (card 0.121)

Research only. Nothing in this PR changes code, the router, or any setting.
Nothing here is built until the user reads the findings and says go.

Read on 2026-12-02 from the live Antigravity pages (terms, CLI headless mode,
CLI reference, ACP, Authenticate, Plans, Get started). The terms page has no
effective date, so re-read clause 6 right before any build starts.

**Verdict: prototype, behind the user's yes.** Hand a whole job to
`agy -p` (one process, one brief, one result). Do not build ACP first. Do not
build anything that streams single prompts through it.

## 1. What is allowed

Clause 6 of the [Antigravity Additional Terms](https://antigravity.google/terms/)
forbids three things:

> (a) using entitlements or credentials (such as OAuth tokens) provided by the
> Antigravity service directly within third-party software, tools, or services
> outside the official Antigravity runtime; (b) modifying or bypassing the
> Antigravity runtime, or repurposing the Antigravity harness to act as a raw
> model proxy for an external agent loop or inference backend; or (c) sharing,
> pooling, or reselling individual entitlements across multiple users.

and then allows:

> running the unmodified Antigravity harness through its supported
> interfaces—such as wrapping it with a third-party user interface (e.g., via
> agent client protocol), calling it as a tool or subagent from another
> harness, using the Antigravity CLI in headless mode, or configuring it
> through supported customization and extension mechanisms (such as custom
> agents, MCP servers, skills, rules, hooks, plugins, or supported prompt
> extensions)—is permitted.

> Violations may result in suspension of your Antigravity access with an
> appeal path for re-enablement.

So "launch the real `agy` and take its result" is named as allowed three ways
(subagent, headless CLI, ACP). Using it as a model behind our own loop, or
touching its sign-in, is not.

### Hard rules for any build

1. **No model route.** The router never lists Antigravity as a model. A test
   pins this (the registry has no `antigravity` entry and no `agy` model slug).
2. **No credentials.** Loadout launches the process and nothing else. It never
   reads, copies, logs or forwards the keyring entry, `settings.json` tokens,
   or any Google token. It never sets `GEMINI_API_KEY`, `AGY_ADC_AUTH` or
   `GOOGLE_GEMINI_BASE_URL` for the child. `agy` signs itself in.
3. **No patching.** No wrapper that edits, shims or replaces the `agy` binary,
   its settings, or its install. Argv and the working folder only.
4. **No pooling.** One signed-in user, one machine. Never shared across
   people or devices.
5. **Whole jobs, not turns.** One `agy -p` process per job. The multi-turn
   `--input-format stream-json` mode is out of scope: driving it prompt by
   prompt from our own loop looks like the "raw model proxy" the clause bans.

Any doubt on these goes to the user before it is built.

## 2. Interfaces compared

| | Headless `agy -p` | ACP `agy acp` |
|---|---|---|
| Shape | One prompt in, one result out, process exits | Long-lived stdio JSON-RPC (protocol v1) session |
| Fits "hand over a whole job" | Yes, exactly | Possible, but built for a chat panel |
| Result | `text`, one `json` envelope, or `stream-json` events | Streamed session updates, diffs, tool calls |
| Permissions | Soft-deny by policy (no prompt); allow rules in `permissions.allow` | Live Allow/Deny requests to the client |
| Cancel | SIGINT gives status `INTERRUPTED`; `--print-timeout` limit | Cancel a turn; open tool calls end |
| Resume | `--conversation <id>` (new process) | Load, resume, list, close sessions |
| Moving parts | argv plus one JSON parser | JSON-RPC client, session state, permission UI |
| Terms line | "using the Antigravity CLI in headless mode" | "wrapping it with a third-party user interface (e.g., via agent client protocol)" |

**Recommendation: headless `agy -p --output-format stream-json`.** It is the
smallest boundary, one process per job, and the final `result` event carries
the status, the response, token counts and the `conversation_id`. ACP is a
later option if the user wants live approval cards for each AGY tool call
routed through our own gate; it is a bigger build and is not needed for
"hand over a job".

### Headless facts (from the docs)

- Run: `agy -p "<brief>"` (aliases `--print`, `--prompt`). Response on stdout,
  diagnostics on stderr. Attach the prompt to the flag (`--print="..."`) when
  other flags follow, because a bare `--print` takes the next token as its value.
- Folder: the process working directory is the workspace (`init.cwd` in the
  stream). Extra folders: `--add-dir` (repeatable).
- Output: `--output-format text|json|stream-json`. `json` is one envelope with
  `conversation_id`, `status`, `response`, `error`, `duration_seconds`,
  `num_turns`, `usage`. `stream-json` is NDJSON: one `init`, many
  `step_update` (tool steps carry `tool_name`, `tool_info`, and
  `subagent_info`), one `result`. `--json-schema` returns `structured_output`.
- Status values: `SUCCESS`, `ERROR`, `CANCELED`, `INTERRUPTED`, `INVALID`,
  `WAITING`, `RUNNING`.
- Exit codes: `0` on success; non-zero when no response was produced (unknown
  `--model` exits `1` with an `ERROR` envelope); `2` for control events and
  CLI-handled slash commands in stream input. **A tool action that needed
  approval and could not get it is soft-denied: the run continues, exits `0`,
  and only `stderr` names the tool.** So exit `0` is not success. Read
  `result.status`, and treat a `SUCCESS` with no changes when changes were
  expected as "needs a look".
- Time limit: `--print-timeout` (default `0s`, no limit). Always set one.
- Mode: since v1.5.7, `agy -p` runs in `auto` mode where available, else
  `default`. `auto` is not available on business or enterprise accounts. Pin it
  with `--mode`.
- Safety flags: `--sandbox` (terminal sandbox), `--disable-slash-commands`
  (so a brief starting with `/` is not run as a command). Never pass
  `--dangerously-skip-permissions`.
- Not authenticated: a non-interactive run exits with `authentication
  required` instead of hanging. The user signs in once in an interactive `agy`.
- Known gap: in headless `stream-json`, the built-in `ask_question` tool is
  auto-answered blank (issue #1896 on the CLI's tracker, open on 2026-11-26).
  Briefs must be self-contained and say "do not ask questions".

### Install

- Linux and macOS: `curl -fsSL https://antigravity.google/cli/install.sh | bash`
  (binary at `~/.local/bin/agy`).
- Windows: PowerShell `irm https://antigravity.google/cli/install.ps1 | iex`
  (binary under `%LOCALAPPDATA%\agy\bin`), or the `.cmd` installer.
- Check with `agy --version` and `agy models`. Loadout should never run an
  installer for the user; it detects `agy` on `PATH` and says how to install it.

### Models: Neon, Hydrogen, Carbon, never Argon

`agy models` lists slugs such as `gemini-4-neon-high`, `gemini-4-carbon-medium`,
`gemini-4-hydrogen-low`, plus orchestrators and older Flash/Pro models, and
`gemini-4-argon-*`. Headless mode does not fall back silently: an unknown
`--model` fails with exit `1`. If `--model` is omitted, the model comes from the
user's `settings.json`, which could be Argon. So the tool always passes
`--model` from an allow-list (Neon, Carbon, Hydrogen slugs; effort via the
slug) and refuses any slug that contains `argon`. The allow-list is data in
one file, so a rename on Google's side is a one-line change.

## 3. Loadout fit

Where it sits after the harness rewrite: a **job tool**, `hand_to_antigravity`,
registered like the other native tools and gated by `harness::decide` (see
[harness](../../compass/harness.md)). It is not a model call, so it never goes
through `route::call_model`.

- **Call shape.** Inputs: brief, working folder, optional model slug from the
  allow-list, time limit. Output: `status`, `response`, changed files (from a
  `git status` diff of the folder before and after), `conversation_id`,
  token usage, exit code, and the soft-deny notice if `stderr` had one.
- **Gate.** A new step class sits at "ships work to a third party and edits
  local files". It parks an approval card on first use per folder; Always
  approval is allowed per folder, never global. `--dangerously-skip-permissions`
  is never an option, and the child gets `permissions.allow` only from a
  user-edited file, not from us.
- **Data leaves the machine.** AGY sends the folder's content to Google, and
  Google's terms say interactions may be reviewed by staff and used to improve
  products unless the user turned that off in AGY's own settings. So the first
  hand-off needs an egress consent grant for the Google host, with a plain
  card ("this folder goes to Google's agent"), through the same
  `guard_or_park` path other outbound calls use. The child process is not a
  `ureq` call, so it gets its own row in the egress coverage list.
- **Backup first.** Because AGY edits files, the tool takes the pre-action
  backup (Order 0.1172, `crates/grokhub-agent/src/harness/backup.rs`) of the
  folder, or a git worktree when the folder is a repo, before launch. Undo
  restores it. If a backup cannot be made, the tool refuses.
- **Chat.** Show a Work-tree row while it runs (elapsed time, step count from
  `step_update`, tool names only), then a result card: status, the response
  text, the changed-file list with Undo, and tokens used. Raw tool output is
  not shown unless expanded. Brief text is stored as its length in spans, like
  typed text elsewhere.
- **Cancel and timeouts.** Stop sends SIGINT to the child (Windows: a
  console control event, then terminate after a short wait), expects status
  `INTERRUPTED`, and keeps the backup. A default limit of 30 minutes is passed
  as `--print-timeout`, and the tool also enforces a wall-clock kill a minute
  later in case the CLI hangs.
- **Router.** Unchanged. No Antigravity model route, no cost or health entry.

## 4. Coder fit

Coder on the Linux box can run `agy -p` in a git worktree for a heavy card
instead of a manual hand-off, under the same PR rules: branch from the latest
`beta`, one clean squash with no `Co-authored-by` trailer, starting SHA in the
PR body, no `.github/` or version files touched. Per-card flow:

1. `git worktree add` from a fresh `origin/beta`; record the SHA.
2. `agy -p "<brief>" --model <allow-listed slug> --mode auto --sandbox
   --output-format json --print-timeout 45m` inside the worktree.
3. Check `status` is `SUCCESS` and the diff is non-empty and in scope; run the
   repo gates (`pii_guard.py`, `ci-guards.sh`, tests) outside AGY.
4. Commit and open the PR as Coder, not as AGY. AGY never gets push access and
   never sees repo secrets (the worktree has none; the env is scrubbed).

This is a Coder runbook change, not a Loadout feature, and does not depend on
the job tool.

## 5. Limits and cost

- Usage counts against the signed-in user's Google AI plan quota. Plans
  refresh a five-hour window and a weekly cap; the Ultra tier has the largest.
  Each model group shares both limits. A turn's cost grows with the work done,
  so a whole job costs more than a chat answer.
- No extra spend as long as AI credit overages stay at **Never**. In the CLI
  that is `useG1Credits: false` (the default). The tool checks `settings.json`
  for it only to warn, read-only, and never edits it.
- There is no documented read-only quota API. `/usage` is an interactive panel.
  The Fleet page already treats Antigravity as a row the person fills in
  (`docs/design/fleet-view/README.md`); this feature adds nothing there.
  The result card shows the run's own `usage` tokens, not the plan quota.
- Do not use the Gemini API key path. It is separate billing and Loadout must
  not set it for the child.
- This scout made no sign-up, no paid call, and no `agy` run.

## 6. Build plan (cards, if the user says go)

Suggested sizes only; routing follows whatever split is current.

| # | Card | Size | Notes |
|---|---|---|---|
| A | `agy` runner: detect, version check, fixed argv builder, `stream-json` parser, result type | S | New module under `crates/grokhub-agent/src/`. Tests drive a fake `agy` script that prints recorded events. Pins the allow-list and the no-Argon rule. |
| B | `hand_to_antigravity` tool: gate step class, folder-scoped approval, egress consent, backup, cancel and timeout | M | Depends on A and the 0.1172 backup. Needs the user's decision on the approval wording. |
| C | Chat card: running row, result card, changed files with Undo | S-M | `ui/src/features/<name>/` per the repo layout rules. |
| D | Coder runbook: worktree `agy -p` flow | S | Docs and a small script on the box; no product code. |
| E | ACP session mode | L | Only if the user wants live per-tool approval. Not recommended first. |
| F | Router guard test: no Antigravity model route | XS | Can ride with A. |

One live smoke call (`agy -p "reply with ok" --output-format json`) is needed
before B ships. It needs the user's yes.

## 7. Risks

- **Terms drift.** Clause 6 changed between 11/28 and 11/30 and has no date.
  Re-read it at build start and at release; the "unmodified harness" wording
  is the line we live on.
- **Looks like a proxy.** A caller that sends many tiny prompts through `agy`
  reads as the banned pattern. Enforce one job per process and a minimum brief
  size in the tool; no multi-turn stream.
- **Silent soft-deny.** Exit `0` with nothing done. Mitigated by reading
  `status`, the `stderr` notice, and the diff.
- **Data to Google.** Folder content leaves the machine, and Google staff may
  review interactions. Needs a visible consent card and a "no secrets in this
  folder" check (the existing sensitive-leaf filter used by checkpoints).
- **Large edits.** AGY can edit many files. Backup plus an Undo is the
  mitigation; outside-workspace writes stay denied (`allowNonWorkspaceAccess`
  false).
- **CLI churn.** The CLI is on 1.5.x and moves fast (flags, mode names).
  Pin the minimum version in the runner and fail with a plain message.
- **Account suspension** if the rules are broken. Appealable, but it would
  cost the user their AGY access, so the hard rules above are tests, not
  guidelines.

## 8. Not verified

- No `agy` binary was installed or run: no live `-p` call, so every output
  shape above is from the docs, not observed.
- Windows install and the Windows console-control cancel path are untested.
- ACP was read, not exercised.
- Soft-deny `stderr` wording, `INTERRUPTED` on SIGINT, and the `--print-timeout`
  exit code are from the docs and third-party reports only.
- Whether a plan's quota shows anywhere on disk was not checked (needs an
  installed CLI).
