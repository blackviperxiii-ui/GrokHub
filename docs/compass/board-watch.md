# Compass: board watch

## Owns
- Board watcher, Spec v1: `BoardProvider`, the poll, the lease, and its panel in Settings → Code.
- Notion uses the signed-in connector. GitHub polls with the saved token (`DELIVERY`). Obsidian reads a kanban file in a vault the user picks. The toggle in `board-watch.json` defaults off. A start is `StartOrder` with `StartPermission::Ask`.

## Quick commands
- `cargo test -p nyx-core board_watch --locked -- --test-threads=1`
- `cargo test -p nyx-agent board_ --locked -- --test-threads=1`
- `cargo test --manifest-path src-tauri/Cargo.toml board_watch --locked -- --test-threads=1`

## Key files
- `crates/nyx-core/src/board_watch.rs`: `tick_board_watch`, `upsert_project`, `set_enabled`.
- `crates/nyx-agent/src/board_notion.rs` (`NotionBoard`), `crates/nyx-agent/src/board_github.rs` (`GithubBoard`), and `crates/nyx-agent/src/board_obsidian.rs` (`ObsidianBoard`).
- `crates/nyx-agent/src/mcp/mod.rs`: `notion_board_call`, `notion_picker_call`.
- `src-tauri/src/board_watch_cmd.rs` saves the config. `ui/src/BoardWatchPanel.tsx` shows it in Settings → Code. A claimed card starts a chat with its project attached and queues one Workboard card linked to that chat (`src-tauri/src/board_watch.rs`, `start_code_session`). The Workboard queue (`src-tauri/src/card_chat.rs`) runs it, so it waits out Halt and runs once. The poll itself is skipped under Halt. A project chat reads that same `ProjectBoard` with `board_cards` (`crates/nyx-agent/src/tools/board_cards.rs`); it does not write the board.

## Change recipe
- New provider: implement `BoardProvider`, `registry.insert`, and run `exercise_contract`.
- The poll stays on `notion-fetch`, `notion-query-data-sources`, and `notion-update-page`.
- The board picker is the only caller of `notion-search`, via `notion_picker_call`.

## What breaks it
- A start that sets an approval, or a lease that ignores `LEASE_FRESH_MS`.
- A poll that calls `notion-search`.

## What depends on it
- The shell loop in `src-tauri/src/lib.rs` and the project binding from `projects::chat::attach`.

## Non-obvious
- Two projects share one card lease. A fresh `scheduler_lease` held by the cabin skips the tick.
- Toggle off leaves a claimed card. A failed write is queued and retried. Obsidian claims with `LOCK_MARK`.

## See also
- [nyx-core](nyx-core.md), [nyx-agent](nyx-agent.md)
