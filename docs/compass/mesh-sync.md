# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas (`export_page_for`, `apply_page_from`), item log, echo `held_by`, blob retry loop, `sync_with_peer`.
- `crates/nyx-core/src/sync_clock.rs`: persistent HLC; `crates/nyx-core/src/sync_gc.rs`: tombstone acks, 30/90-day GC, `cursor_expired`.
- `crates/nyx-core/src/mesh_chat.rs`: `sanitize_sync_text`, `merge_chat` (local `model` stays), pending blob retries.
- `crates/nyx-core/src/chat_state.rs`: `chatstate:` archive/trash/restore; Main and `syncDisabled` stay local.
- `crates/nyx-core/src/chat_sync_policy.rs`: excluded chats stay present so stopping sync never tombstones peers.
## Quick commands
- `cargo nextest run -p nyx-core -E 'test(sync_) | test(mesh_)' --locked`
- `cargo test -p nyx-core --lib mesh_chat`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `crates/nyx-core/src/amr/store.rs`: sealed deferral (`mesh-sealed-cursors.json`), `export_delta_page_for`.
- `crates/nyx-core/src/amr/edge_orset.rs`: edge OR-set tags and observed-remove tombstones.
- `crates/nyx-core/src/app_json.rs`: allowlisted prefs, HLC stamps, `gone_prefs`, `syncPersonalLocations`.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` query caps (`chatState`, `personalLocations`).
## Change recipe
- New synced kind: add an `ItemKind`, export in `refresh_items`, apply in `apply_page_from`, test in `mesh_sync_tests.rs`.
- Wire change: optional serde fields only. Legacy pages omit `maxBytes` (`export_legacy_page`).
## What breaks it
- Echoing a held item back to the peer that sent it, or advancing the public AMR cursor past a sealed node.
- Tombstoning Main/opted-out chats, or treating a missing helper manifest as a helper delete.
- `AmrError::WritesOff` aborting skills/prefs/chats instead of skipping AMR only.
## What depends on it
- Devices fleet links, `src-tauri/src/chat_tabs.rs` stamps, `HttpPeerLink` caps.
## Non-obvious
- Delete that observed the current HLC wins; a concurrent edit is kept as `{id}-conflict-{ts}`.
- `personalLocations` travels only when both sides set `syncPersonalLocations`. Device-local prefs stay local. A late receiver opt-in re-emits withheld locations even when the items cursor already passed them (`held_by` stops repeat sends).
- `cursor_expired` snapshots stay in snapshot mode (flag + no `skip_echo`) until `!more`, even after the items cursor crosses the GC watermark (`mesh-sync-expired-export.json`). Receivers persist the seen-set (`mesh-sync-expired-import.json`) across disconnect / `MAX_PAGES_PER_RUN` and reconcile only when a flagged page ends the snapshot. Hub push sends `more` and calls `finish_expired_snapshot_page`. Omission never deletes chats (`syncDisabled` / Main). Skills omitted after GC still archive.
- Skill body and enabled use independent HLCs. Attachment blob failure retries; outbound push still runs.
- Lock order: policy gate → item-log → pending; never hold the policy gate across network I/O.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
