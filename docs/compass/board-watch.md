# Compass: board watch

## Owns
- Code-tab board watcher, Spec v1: `BoardProvider`, the poll, the lease, and the Code settings panel.
- Notion uses the signed-in connector. GitHub polls with the saved token (`DELIVERY`). Obsidian reads a kanban file in a vault the user picks. The toggle in `board-watch.json` defaults off. A start is `StartOrder` with `StartPermission::Ask`.

## Quick commands
- `cargo test -p grokhub-core board_watch --locked -- --test-threads=1`
- `cargo test -p grokhub-agent board_ --locked -- --test-threads=1`
- `cargo test --manifest-path src-tauri/Cargo.toml board_watch --locked -- --test-threads=1`

## Key files
- `crates/grokhub-core/src/board_watch.rs`: `tick_board_watch`, `upsert_project`, `set_enabled`.
- `crates/grokhub-agent/src/board_notion.rs` (`NotionBoard`), `crates/grokhub-agent/src/board_github.rs` (`GithubBoard`), and `crates/grokhub-agent/src/board_obsidian.rs` (`ObsidianBoard`).
- `crates/grokhub-agent/src/mcp/mod.rs`: `notion_board_call`, `notion_picker_call`.
- `src-tauri/src/board_watch_cmd.rs` saves the Code tab config. `ui/src/BoardWatchPanel.tsx` shows it. The Code agent reads that same `ProjectBoard` with `board_cards` (`crates/grokhub-agent/src/tools/board_cards.rs`); it does not write the board.

## Change recipe
- New provider: implement `BoardProvider`, `registry.insert`, and run `exercise_contract`.
- The poll stays on `notion-fetch`, `notion-query-data-sources`, and `notion-update-page`.
- The board picker is the only caller of `notion-search`, via `notion_picker_call`.

## What breaks it
- A start that sets an approval, or a lease that ignores `LEASE_FRESH_MS`.
- A poll that calls `notion-search`.

## What depends on it
- The shell loop in `src-tauri/src/lib.rs` and the Code session file from `record_turn`.

## Non-obvious
- Two projects share one card lease. A fresh `scheduler_lease` held by the cabin skips the tick.
- Toggle off leaves a claimed card. A failed write is queued and retried. Obsidian claims with `LOCK_MARK`.

## See also
- [grokhub-core](grokhub-core.md), [grokhub-agent](grokhub-agent.md)
