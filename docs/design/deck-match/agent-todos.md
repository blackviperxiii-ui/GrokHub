# Agent To-Do Surfaces (Order 0.118)

Shared live agent to-do planning component across Chat, narrow windows, Code sessions, and Workboard sync.

## Surfaces & Verification

| File | Surface | Notes |
| --- | --- | --- |
| `ui/src/features/todos/TodoPlan.tsx` | Chat rail (`RailTodoPlan`), narrow `<900px` pill, Code session row, collapsed inline default | Uses `TodoProgress` (`GlowBar` `tone="progress"`), interactive check-off (`sessionToggleTodo`), `"Add to board"`, 3s done auto-exit |
| `ui/src/features/rail/railLayout.ts` | Fluid Chat right rail | Priority `0` (`critical`) slot for active plans, 180px narrow compact layout, zero overlap across `layout-sweep` |
| `ui/src/CodeProjects.tsx` | Code tab Sessions list | Expandable `done/total` session pill loading persisted session todos via `getQueue` |
