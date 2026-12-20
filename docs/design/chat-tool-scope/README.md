# Chat tool scope and repair tools: design note

Normal Chat (and every surface built on it: voice, the desktop companion,
remote, routines) does the user's PC work end to end. File tools run on every
surface, and the Chat shell turns back only a command that would change a git
repository. This note records three decisions and the slices that carry them
out.

## How other agents scope tools

Codex, Goose, Claude Code, Cline and OpenHands all give one tool set
everywhere and decide per call with a sandbox mode plus an approval policy
(Codex defaults to workspace-write with on-request approvals; Goose has
Autonomous, Manual, Smart Approval and Chat Only modes). None removes file or
shell tools from a surface because the surface is "chat". A prompt line that
says "don't code here" is not isolation; the gate and the sandbox are. This
app already has those: the gate, the sandbox, AutoBackup and Undo.

## 3.2 The Chat shell refuses only git repository writes (shipped here)

Before: `pc_scope` refused any command naming a coding program (git, gh,
cargo, npm, npx, node, python, pip, docker, vim and more), any repo marker
file (`Cargo.toml`, `package.json`, `AGENTS.md`), any path that resolved inside
a repository, and moved the working folder out of a repository.

After: the Chat shell and `monitor` refuse only a command that would change a
git repository. Everything else runs under the usual gate.

- Refused: any git verb that is not a read (commit, push, pull, fetch, reset,
  checkout, merge, rebase, add, rm, stash, gc and the rest); `branch`, `tag`,
  `remote`, `stash`, `worktree` and `submodule` unless they only list; `git
  config` writes; `git-<verb>` forms; `gh` calls other than reads (`gh api`,
  `gh pr merge`, `gh auth login`); git front ends that write (hub, lazygit,
  gitui); any path into a `.git` folder.
- Allowed: git reads (status, log, diff, show, blame, ls-files, rev-parse,
  config reads, branch and tag listings), `git clone` and `git init` (they make
  a new repository, they don't change one), gh reads (`list`, `view`,
  `status`, `diff`, `checks`, `clone`, `search`, `auth status`), and every
  runtime and editor.
- The detection still walks launchers (sudo, env, timeout, nice, xargs,
  find -exec), substitutions, eval and iex, PowerShell and cmd wrappers, and a
  shell fed by a pipe or here-document, so `sudo bash -c 'git push'` is caught.
- The refusal says what still works ("Reading a repository works here") and
  where the write belongs (a Code session), keeping the
  `chat_code_tool_refused` prefix the loop and UI already key on.
- `repo_path_refusal` and `workdir` are gone: once Chat can read and write user
  files (3.1), refusing `cat ~/src/app/README.md` protects nothing.

Why git writes stay out: a commit or push from Chat lands outside the review
flow a Code session has (worktrees, merge_work, the board), and a push leaves
the machine, which AutoBackup can't undo.

## 3.1 Chat gets the file tools (shipped)

Decision: every surface gets `read_file`, `list_dir`, `grep`, `glob`, `write`
and `search_replace` on user and OS paths. Writes go through the same gate,
AutoBackup and Undo as a Code session. These stay Code-only, because they act
on the repository and its review flow rather than on the user's files:
`merge_work`, `merge_subagent_work`, `board_cards`, `repo_map`, `code_explore` and `lsp`.
`ptc` and `run_tool_script` also stay Code-only for now: they run model-written
programs against the tool table, and Chat gets the same reach from the shell
under the gate. The "use the Code tab" refusal text is gone; a refused
Code-only tool says what Chat can do instead.

Shipped touch points:

- `crates/nyx-agent/src/tools/set.rs`: `CODE_ONLY_TOOLS` is the list above;
  `chat_code_tool_refusal` names the Chat file tools and the shell.
- `crates/nyx-agent/src/tools/mod.rs` dispatch and `dispatch_readonly`, and
  `run/tool_exec.rs` (the read-nudge exclusion keyed on the refusal prefix).
- `crates/nyx-agent/src/tools/registry.rs` (which schemas a chat-only session
  sees), `routine_run.rs`, `subagent.rs` (its own Chat helper refusal),
  `code_guard.rs`.
- `src-tauri/src/agent.rs` (the chat-only session wiring and its isolation
  test, rewritten so Chat edits files and still refuses git writes).
- `crates/nyx-core/src/cabin_rules.rs`: Chat reads and edits files with the
  file tools; changing a git repository stays a Code session's job.
- Tests assert a Chat write lands under AutoBackup and Undo restores it.

## 3.4 Repair tools (design; slices below)

Today `diagnose` is a read-only tool, and the apply pipeline
(`repair::fix::plans_for`, `FixPlan`, `ApplyRun`) is only driven by the
desktop's Fix button. `restore_point`, `repair_step`, `repair_apply` and
`repair_undo` exist as span names in `repair/apply.rs` but are not tools.

Design:

- `diagnose` returns, with its findings, the fix plans `plans_for` builds,
  each with a stable `plan_id`, its plain steps, which steps are elevated, and
  what it touches. Still read-only.
- `repair_apply { plan_id }` begins an `ApplyRun`: writes the restore point
  (span `restore_point`), then runs each step in turn (span `repair_step`) and
  the re-check probe, and returns the checklist and result text. The
  agent loop drives `next_action` instead of the desktop.
- `repair_undo { run_id }` calls `ApplyRun::undo` and returns its text.
- Elevated steps run through `elevate.rs` (`root_sh` via pkexec on Linux,
  `admin_ps` via UAC on Windows, `admin_sh` via osascript on macOS), so the
  user answers the OS prompt and the `Elevated` outcome (Done, Dismissed,
  NoPrompt, Failed) maps to the step mark. `fix::elevate` keeps the raw
  command; the prompt runs at apply time.
- Unchanged: apply needs the user at the computer (`UNATTENDED` refusal for
  heartbeat, routines and remote runs with nobody in the seat), the hard floor
  still refuses its steps, and system-state consent still gates the scope.
- macOS: `Os::Mac` probes (disk, memory, network, DNS, Homebrew outdated) and
  matching `plans_for` / `repair_apply` / `repair_undo` paths.

## Slices

1. **3.2 git-only Chat shell.** Shipped with this note.
2. **3.1 file tools on every surface.** Shipped. In a normal Chat session a
   full path (`/…`, `~/…`) reaches the user's own files through
   `tools::reach`, and the permission check lets it past the workspace bound
   under `perm::WideReach`; relative paths and Code sessions stay inside the
   workspace.
3. **3.7 surface parity test.** Shipped. Literal-name tests lock
   `CHAT_FILE_TOOLS` / `CODE_ONLY_TOOLS` across the shared gate
   (`offered_defs`), Chat-scoped routines, and the shell surfaces
   (`agent.rs`, `voice*.rs`, `desktop_nyx.rs`, `remote.rs`).
4. **3.4a diagnose returns plans.** Add plan ids and plan output to
   `diagnose`; register the four tool names with schemas that refuse "not yet"
   until 3.4b lands. Small.
5. **3.4b apply loop.** Drive `ApplyRun` from the agent loop for
   `repair_apply` and `repair_undo`, route elevated steps through `elevate.rs`,
   keep the attended rule. Larger; depends on 3.4a.
6. **3.4c macOS repair.** `Os::Mac` probes, plans, elevate routing, and apply/undo.
