# Guardrails 3/4: one frontend path to the backend (lint)

- Routed `ui/src/pcFilesApi.ts`, `ui/src/phoneSmoke.ts`, `ui/src/McpAppHost.tsx`, `ui/src/api.ts` (`currentWebview`), and remaining `UnlistenFn` type imports through `ui/src/transport.ts`.
- Added ESLint `no-restricted-imports` in `ui/eslint.config.mjs` forbidding direct `@tauri-apps/api/*` imports outside `src/transport.ts` (and `@tauri-apps/api/window` for frameless chrome in `src/WindowControls.tsx`).
- Added `ui/src/transportLint.test.ts` verifying direct Tauri API imports fail lint while `./transport` passes.
