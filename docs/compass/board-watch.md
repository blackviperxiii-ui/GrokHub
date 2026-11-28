# Compass: board watch

## Owns
- Code-tab board watcher, Spec v1 slice S1: `BoardProvider`, the registry, the poll, and the local lease.
- Notion goes through the signed-in connector. The toggle in `board-watch.json` defaults off. A start is `StartOrder` with `StartPermission::Ask`.

## Quick commands
- `cargo test -p grokhub-core board_watch --locked -- --test-threads=1`
- `cargo test -p grokhub-agent board_notion --locked -- --test-threads=1`
- `cargo test --manifest-path src-tauri/Cargo.toml board_watch --locked -- --test-threads=1`

## Key files
- `crates/grokhub-core/src/board_watch.rs`: `tick_board_watch`, `try_board_lease`, `exercise_contract`.
- `crates/grokhub-agent/src/board_notion.rs`: `NotionBoard`, `mine_query`.
- `crates/grokhub-agent/src/mcp/mod.rs`: `notion_board_call`.
- `src-tauri/src/board_watch.rs` hosts the loop and writes the session with `record_turn`.

## Change recipe
- New provider: implement `BoardProvider`, `registry.insert`, and run `exercise_contract`.
- Notion tool names stay `notion-fetch`, `notion-query-data-sources`, and `notion-update-page`.

## What breaks it
- A start that sets an approval, or a lease that ignores `LEASE_FRESH_MS`.
- Calling a Notion tool outside the three board tools.

## What depends on it
- The shell loop in `src-tauri/src/lib.rs` and the Code session file from `record_turn`.

## Non-obvious
- Two projects share one card lease. A fresh `scheduler_lease` held by the cabin skips the tick.
- Toggle off leaves a claimed card. A failed write is queued and retried.

## See also
- [grokhub-core](grokhub-core.md), [grokhub-agent](grokhub-agent.md)
