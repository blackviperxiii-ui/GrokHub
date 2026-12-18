# Compass: repair (diagnose, then fix)

## Owns
- Spike-8b diagnose (pillar P6 step 1): "something's wrong with my computer", `/diagnose`, or the native `diagnose` tool runs fixed read-only probes and answers in plain words. Diagnose itself writes nothing to the system.
- Spike-9 fix (pillar P6 steps 2–4): `plans_for` turns warning findings into `FixPlan`s (what, why, undo, risk; empty ones are rejected). Rules classify each step through `harness::decide(Step::Repair)`. `repair_apply` begins an `ApplyRun` (attended only), writes the `restore_point` span, drives `next_action` for each step and the re-check, and returns the checklist; `repair_undo` restores by `run_id`. Elevated steps use `repair/elevate.rs` → `crate::elevate` (pkexec / UAC / osascript); hard-floor steps never run.
- Probes are ids (`ProbeId`), never commands. `probe_spec_with` maps each id to one program and argv per `Os`, run by `run_spec` with no shell, a 10 s `PROBE_TIMEOUT`, and `OUTPUT_CAP` per stream.
## Quick commands
- `cargo test -p nyx-agent repair::` (classifier, fixtures, gate, redaction, timeout)
- `cargo test --manifest-path src-tauri/Cargo.toml diagnose`, `cargo test --manifest-path src-tauri/Cargo.toml wifi` and `cargo test --manifest-path src-tauri/Cargo.toml auto_fixes` (shell answers and fix cards; isolate `GROKHUB_CONFIG`)
## Key files
- `crates/nyx-agent/src/repair/mod.rs`: `diagnose`, `DiagnoseCtx`, `report_text`, `probes_for_intent`, `SCOPE_ASK`, `NEEDS_ADMIN`, `apply_tool_run`, `undo_tool_run`.
- `crates/nyx-agent/src/repair/probes.rs`: `ProbeId`, `ProbeSpec`, `probe_spec_with`, `PackageManager`, `read_only_violation`.
- `crates/nyx-agent/src/repair/interpret.rs`: `interpret`, `Finding`, `Severity`, `DISK_WARN_PCT`, `DISK_CRIT_PCT`, `MEM_WARN_PCT`.
- `crates/nyx-agent/src/repair/run.rs` (`run_spec`, `redact_output`) and the retired cabin's repair_ui.rs (run_diagnose, try_diagnose_intent, Spike-9 FixUi, fix_card, apply_fix, poll_fix, paint_fix_cards).
- `crates/nyx-agent/src/repair/fix.rs` (`FixPlan`, `DraftStep`, `StepClass`, `classify_step`, `gate_text`, `plans_for`, `elevate`), `crates/nyx-agent/src/repair/elevate.rs` (`run`, `step_mark`), `crates/nyx-agent/src/repair/restore.rs`, `crates/nyx-agent/src/repair/apply.rs` (`ApplyRun`, `Action`, `drive`), tests in `crates/nyx-agent/src/repair/fix_tests.rs`.
## Change recipe
- New probe: add a `ProbeId` variant with `key` and `label`, its argv in `probe_spec_with`, a parser in `interpret.rs` with a fixture test, and bump the counts in `every_probe_argv_on_both_oses_is_read_only`.
- New fix: add a `plan_for` arm with all four texts, steps as `DraftStep`s (never a class), names from probe output only through `safe_name`, and its row in `every_fix_card_has_what_why_undo_and_risk`. New hard repair pattern: a row in the `fix.rs` tables plus a case in `steps_are_classified_by_rules_soft_hard_and_floor`.
- New write verb or wrapper to refuse: add it to `WRITE_WORDS`, `WRAPPERS`, or `PS_WRITES`, with a case in `the_classifier_catches_writes_and_shell_wrappers`.
## What breaks it
- A probe that takes user text, a shell (`sh -c`, `cmd /c`, `Invoke-Expression`), a pipe or `;` in a PowerShell script, or a refresh that writes package caches.
- Running anything before `Step::Scope` for `system_state` allows it, or skipping the per-probe `harness::decide` tool step.
- Output reaching a span or the model before `redact_output`, or a span without `Origin::Repair`.
- A step sent before the `restore_point` span, a hard-floor step (clocks, power limits, voltages, a driver anti-cheats flag) that runs, wrapping elevated commands in `pkexec` / `Start-Process` strings again, an `UndoAsk` built outside a click or typing (only_typing_or_a_click_builds_an_undo_ask), or a "fixed" line without a `pass` verify span.
## What depends on it
- The native registry (`tool_schemas`, `dispatch` in `crates/nyx-agent/src/tools/mod.rs`), `Slash::Diagnose` in `crates/nyx-core/src/slash/mod.rs`, and the send path in the retired cabin's chat_kick.rs.
## Non-obvious
- Diagnose never elevates: a probe marked `needs_admin` (zypper verify) is skipped with "needs admin, skipped". Apt uses `dpkg --audit` because `apt-get check` takes the dpkg lock.
- Findings are worded by the interpreter, so diagnose makes no model call. The first sentence never names a command.
- Fix steps never type a password: elevated plans keep the raw command and an `elevated` flag; `repair/elevate.rs` calls `root_sh` / `admin_ps` / `admin_sh`. `Elevated::Dismissed` → `StepMark::Skipped`. macOS uses `Os::Mac` probes and osascript elevation; Time Machine is not a scripted snapshot backend (file backup only). `sudo -S` or `--stdin` is hard credentials. A failed snapshot step keeps going on the file backup. Undo can't roll a snapshot back. `system_state` is on with no grant step (`ConsentLedger::scope_grant` answers a built-in `default-system-state` grant, never a ledger line; Settings → Permissions can revoke it); a revoked `system_state` line, or a locked or damaged ledger, means zero probes and `SCOPE_ASK`.
## See also
- [harness](harness.md), [slash](slash.md), [nyx-agent](nyx-agent.md)
