# Guardrails 2/4: no heavy work on the UI thread (Tauri sync commands)

- Converted 32 blocking disk/process `#[tauri::command]` handlers in `src-tauri/src/lib.rs` (settings save, auto-setup, attachment staging, slash hits, automations CRUD/queries, memory operations/exports, and diagnostics/error report I/O) from sync main-thread execution to `async fn` + `off_main()` (`tauri::async_runtime::spawn_blocking`), making `attach::Trays` cheaply cloneable (`Arc<Mutex<_>>`).
- Added `scripts/ci-guards.d/24-sync-commands.sh` and `scripts/ci-guards.d/baselines/24-sync-commands.txt` to fail CI on any new unlisted sync `#[tauri::command]` (every allowlisted entry requires a `# <reason>` comment).
- Added fail-closed regression cases in `scripts/test-ci-guards.sh` and a main-thread offload benchmark test in `src-tauri/src/attach.rs`.
