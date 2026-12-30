# Agent To-Do Surfaces (Order 0.118)

Shared live agent to-do planning component across Chat, narrow windows, Code sessions, and Workboard sync.

## Plan scoping (Chat vs Workboard)

| Layer | Role |
| --- | --- |
| `crates/nyx-agent/src/session_tools.rs` | Versioned `{session}.todos.json` sidecar (`PLAN_SIDECAR_VERSION`); `chat_plan_for` / `chat_projection` return **user-origin** plans only |
| `crates/nyx-agent/src/plan_run.rs` | Per-root-run `PlanRunCtx` (origin, `run_id`, `no_playbook_todos`); subagents inherit via `inherit_for_child` |
| `crates/nyx-agent/src/plan_migration.rs` | One-time legacy array → v2 plans; Nyx follow-up prompts inferred as Nyx origin |
| `crates/nyx-agent/src/brain/no_playbook.rs` | Scheduling / casual / Nyx goal follow-ups skip execution playbook todos (`decide_no_playbook_todos`) |
| `src-tauri/src/workboard.rs` | `upsert_run_plan` (Nyx/legacy, keyed by `plan_id`); user plans sync via `sync_session_todos` |
| `src-tauri/src/queue.rs` | Queue projection matches Chat: user visible plans only |

Chat never shows Nyx, legacy-unknown, dismissed, or retired plans. Finished user plans may show briefly as completed, then retire on load or Mark done. Workboards keep Nyx/background plans on cards matched by `plan_id`.

## Surfaces & Verification

| File | Surface | Notes |
| --- | --- | --- |
| `ui/src/features/todos/TodoPlan.tsx` | Chat rail (`RailTodoPlan`), narrow `<900px` pill, Code session row, collapsed inline default | Uses `TodoProgress` (`GlowBar` `tone="progress"`), interactive check-off (`sessionToggleTodo`), `"Add to board"`, 3s done auto-exit |
| `ui/src/features/rail/railLayout.ts` | Fluid Chat right rail | Priority `0` (`critical`) slot for active plans, 180px narrow compact layout, zero overlap across `layout-sweep` |
| `ui/src/CodeProjects.tsx` | Code tab Sessions list | Expandable `done/total` session pill loading persisted session todos via `getQueue` |

## Automated tests (Rust)

- `nyx-agent` `session_tools::tests::plan_scope_*` — origins, inherit, multi-plan, mark done, legacy v2 empty sidecar, no-playbook → Nyx storage
- `nyx-agent` `plan_run`, `plan_migration`, `brain::no_playbook`, `brain::playbook::wow_goal_follow_up_*`
- `nyx-core` `wire::tests::plan_meta_json_roundtrip`, `todos_wire_event_empty_collections_*`
- `src-tauri` `workboard::tests::upsert_run_plan_*`, `session_mark_plan_done_*`, `sync_plan_card_*`