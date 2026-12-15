# Compass: self-improvement (Spike-7)

## Owns
- Per-task outcomes: one `TaskOutcome` per finished task in `{config}/outcomes.jsonl`, keyed by signature (`skill:<name>` or `topic:<words>`). Success is VERIFY_OK, accepted, or no undo in `UNDO_WINDOW_MS`; failure is a detector finding, a deny, an undo, a correction, or the ladder's pause. A late fact is a superseding line; `fold_outcomes` keeps the newest per task.
- Per-run metrics and cost per accepted: `{config}/metrics/runs.jsonl` via `run_metrics` (`accepted_cost`, `accepted_cost_report`); shown on Home usage and `/usage`. No budgets or caps. Eval-only `cost_per_solved_task` stays in `crates/nyx-agent/src/eval/metrics.rs`.
- The weekly self-review: `self_review_due` (Sunday at or after `dreamHour`, default `REVIEW_NIGHT_HOUR` 21; `night_passes` runs systems briefing, then this, then AMR dream), at most `SELF_REVIEW_CAP` (5) Pulse Suggestion cards, skill drafts, revert offers, and the replay gate. Separate: weekly systems briefing (`systems_brief`, Digest card, `/brief`) — read-only, no skill patches. Daily Start my day brief (`day_brief`, Digest card) aggregates existing resume / watcher / game / next-step signals once per day — see [heartbeat](heartbeat.md). Separate again: fun `week_recap` Digest at the usual active hour (`week_recap.rs` / `week_recap_ui.rs`), not Sunday night.
## Quick commands
- `cargo test -p nyx-core outcome::` / `run_metrics::` / `self_review::` / `systems_brief::` (pure rules, fake clock)
- `cargo test -p nyx-agent self_improve`, then `cargo test --manifest-path src-tauri/Cargo.toml self_review -- --test-threads=1` (isolate `GROKHUB_CONFIG`)
## Key files
- `crates/nyx-core/src/outcome.rs`: `TaskOutcome`, `classify`, `append_outcome`, `undo_supersedes`, `is_correction`.
- `crates/nyx-core/src/run_metrics.rs`: `RunMetrics`, `append_run`, `accepted_cost`, `accepted_cost_report`.
- `crates/nyx-core/src/self_review.rs` / `systems_brief.rs`: weekly ranking vs state-of-systems aggregation (`build_brief`).
- `crates/nyx-agent/src/harness/self_improve.rs`: `outcome_from_spans`, `replay_gate`, `lesson_checks`, `run_weekly` (`background:review`).
- the retired cabin's self_review_ui.rs + `systems_brief_ui.rs`: `night_passes`, Pulse cards, `/brief`.
## Change recipe
- New outcome signal: add it to `OutcomeSignals` and `classify` (failures first), set it where the cabin learns it, and add a literal test. Never put reply text or args on a record.
- New proposal kind: a `CardTarget` variant with its source prefix, a branch in apply_self_review_card, and a scope check before anything is written.
- Cost-per-accepted display: extend `AcceptedCost` / `usage_lines` / Home `usage_from`; never add a budget or throttle.
## What breaks it
- Writing a skill patch without `replay_gate`, or a replay that runs a step, calls a model, or writes the host (`the_weekly_pass_makes_one_routed_call_and_replays_make_none`).
- Letting `check_target` pass anything but `skill:<name>`: policy, consent, egress, the hard-class list, Access, and the gate stay refused with a finding.
- More than five cards a pass, or a pass outside Sunday night (`due_only_on_sunday_after_the_hour_once`).
- Counting Pending inside `UNDO_WINDOW_MS` as accepted, or dividing when `accepted == 0`.
## What depends on it
- harness_turn_end (one record per stepped turn), send_from_composer (corrections), finish_skill_revert (undo lines), apply_review_skill_patches (the nightly patch passes the replay gate too).
- The Pulse row menu: Apply change and Revert are click-only items that go through pulse_accept.
- Home usage tile (`src-tauri/src/home_tiles.rs`) and `/usage` (`src-tauri/src/slash_ops.rs`).
## Non-obvious
- A skill with no recorded successful run can't be patched: the replay has nothing to replay, so it refuses.
- Revert builds its `UndoAsk` from the click in apply_self_review_card; the source-scan test lists that one site.
- The 6a card budget isn't in the base yet; the pass keeps its own cap of five and skips a source that already has a live card.
- Pending past `UNDO_WINDOW_MS` counts as accepted; fresh Pending is shown separately and never in the per-accepted divisor.
- Cost figures only see what `read_runs` still has after retention prune of `runs.jsonl`.
## See also
- [harness](harness.md), [heartbeat](heartbeat.md), [slash](slash.md), app-module, [nyx-core](nyx-core.md)
