# Guardrails 4/4: feature folders for new code, ratcheted

- Added `scripts/ci-guards.d/26-feature-folders.sh` and `scripts/ci-guards.d/baselines/26-feature-folders-ui.txt` (`416` existing top-level `ui/src/` files, `557` existing `#[tauri::command]` handlers in `src-tauri/src/lib.rs`) to fail CI on new top-level `ui/src/` files or new command definitions directly inside `src-tauri/src/lib.rs`.
- Added fail-closed regression cases in `scripts/test-ci-guards.sh` verifying flat `ui/src/` files and new `lib.rs` commands fail while `ui/src/features/<name>/` and `src-tauri/src/<name>/` modules pass.
- Added the `Where code goes` section to `AGENTS.md`.
