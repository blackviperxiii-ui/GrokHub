# Compass: subagents and work orders

## Owns
- `spawn_subagent`: a lead starts a general, explore, review or worktree helper (`crates/nyx-agent/src/subagent.rs`). A plain general helper forks the chat to reuse its cached prefix; any other helper starts fresh.
- The typed work order (`crates/nyx-agent/src/work_order.rs`), sent as `work_order` instead of `prompt`. Fields: `title`, `goal`, `context` {`facts`, `files`, `read_first`}, `steps`, `constraints`, `target` {`writes`, `reads`}, `acceptance` [{`kind`: command | file | ci | screenshot | judge}], `report` {`format`: markdown | json | plain, `max_words`}, `size` (small | medium | large), `tier` (worker | strong | inherit), `depends_on`, `continue`, `isolation` (none | worktree).
- Required (`REQUIRED`): goal, at least one acceptance check, report.format, and a target with writes or reads. A refusal names every missing field.
## Quick commands
- `cargo test -p nyx-agent work_order`
- `cargo test -p nyx-agent subagent::`
## Key files
- `crates/nyx-agent/src/work_order.rs`: `WorkOrder`, `parse`, `missing`, `schema`, `render` (the helper's whole task), `Check::gate`, `result_block`.
- `crates/nyx-agent/src/order_check.rs`: `check` runs an order's checks on the finished work (each a `WorkStep` with a proof stamped by `workflow_gate::paths_version`), `Row` (verified or NOT VERIFIED + blocked), `record` / `take_unverified` (the lead's reply banner). `judge.rs`: `order_criteria`, `grade_order` (sees only the order and the artifact).
- `crates/nyx-agent/src/subagent.rs`: `spawn_schema`, `parse_spec`, `spawn`, `run_job` (appends the result block), `status_kind`, `format_result`.
- `crates/nyx-agent/src/ledger.rs`: the work ledger on the session's todo rows. `State` (pending | in_progress | waiting_user | waiting_external | completed | cancelled | failed, with `a2a()`), `dispatch` (row before the helper starts, from `spawn`), `mark_checking` (acceptance / climb), `land` (report and verdict, from `run_job`; a stall lands `failed` with a `failed: stalled` finding), `resume_note` (depth-0 note after a run stopped mid-turn), `kept` (what compaction keeps). The Chat Plan card (`ui/src/features/todos/TodoPlan.tsx`) reads these rows; Composer Stop calls `halt_session` then `cancel_open_todos` so every helper ends and open rows show stopped.
- `crates/nyx-agent/src/subagent_policy.rs`: `worker_model` (rules `worker:strong`, `worker:cheap`), `Rung`, `effort_up`, `effort_menu`. `crates/nyx-agent/src/route/live.rs`: `EffortFloor`.
- `crates/nyx-agent/src/code_guard.rs`: `set_project_chat` / `is_project_chat`, set by `bind_project` in `src-tauri/src/code_agent.rs`.
## Change recipe
- New acceptance kind: add a `Check` variant, map it in `Check::gate` to a `nyx_core::workflow::Gate`, give it a `line`, and list it in `schema`.
- New order field: `#[serde(default)]` on `WorkOrder` (it denies unknown fields), add it to `schema` and, if the helper needs it, to `render`.
## What breaks it
- Letting an ordered helper fork the chat or carry `known_context`: the order plus the project rules is the whole first request (`a_project_chat_helper_runs_its_work_order_with_the_rules_and_nothing_of_the_chat`).
- A command check that skips `workflow_gate::command_check`: a hard-class command must be marked `risky`.
## What depends on it
- The result ends with one `result block: {json}` line: status (done | partial | failed | stopped), task_id, report {format, max_words, words, ok}, the acceptance gates and `verification` {verified, row: done | blocked, why, checks with proofs}.
## Non-obvious
- A general helper needs an order only in a Chat with a project attached or with boundary routing on (`route::boundary::enabled`); a plain `prompt` keeps working everywhere else. Explore, review, persona and worktree helpers never need one.
- A helper or peer whose run a loop guard cut short (`EndCause::cut_short`: stall, repeat cut, cut-off streak, bad arguments, denial breaker, schema or search give-up) ends Failed with the reason (`Stopped early: …` in the log, `Outcome::Failed` for a peer, status `failed`), never Completed, and skips the SubagentStop rerun.
- An order runs on a `Rung`: worker (the cheapest online model with Dynamic on, else `workerModel` or the lead's), worker_high for `size: large` (one effort up), lead for `tier: strong`. A failed check goes back to the same helper with its output (`RETRIES_PER_RUNG` = 2; the same defect twice per `DefectLedger` stops the rung early). A failed run, a broken report contract (`report_defects`) or checks still failing make `climb` rerun it one rung up, the defects appended to the brief; three rungs at most. A lead's reply opens with `NOT VERIFIED:` for each row not verified at turn end (`run/finalize.rs`), including a verified row whose `writes` changed since. `depends_on` is carried; nothing waits on it yet. `continue` names the helper whose ledger row the order picks back up.
- On-device pair (`crates/nyx-agent/src/route/local_pair.rs`): with an on-device lead, a helper whose model is another on-device model (`workerModel`) runs on a worker server beside the loaded model instead of swapping it out. It loads only with room for both plus `MARGIN_MB` (`local_resident::Kind::Worker`), takes turns with the lead (`take_turn`: never both decoding), and goes first at governor Throttle or Unload; then helpers run on the lead and `rows()` says why. `local::runtime_for` is the one entry (`pick`). Fit planner (`local_pair_fit.rs`) picks a pair under VRAM with MoE `--n-cpu-moe` OK and no dense spill; `local_pair_bench` stores a per-device 6-task verdict that can disable the worker.
- An order's ledger row lands as completed (pass) only when the run ended done, `report_defects` found nothing and its checks passed; a failed run, report or check fails it, a stopped run cancels it, a partial run stays in progress. A replaced todo list keeps helper rows, and compaction's `Work ledger:` list keeps every unfinished row and every helper row (older ledgers' `Open todos:` still parse).
## See also
- [nyx-agent](nyx-agent.md), [harness](harness.md)
