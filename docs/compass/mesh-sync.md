# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas, item log, echo `held_by`, blob retry, collection kinds.
- `crates/nyx-core/src/mesh_collections/`: category policy, export gates, owner-gated routines (`chatpin:` pins; Sync 02 owns `chatstate:` archive/trash).
- `crates/nyx-core/src/sync_clock.rs` / `sync_gc.rs`: HLC, tombstone acks, 30/90-day GC, `cursor_expired`.
- `crates/nyx-core/src/chat_state.rs`: archive/trash/restore; Main and `syncDisabled` stay local.
- `crates/nyx-core/src/mesh_chat.rs` / `chat_sync_policy.rs`: sanitize, merge, blobs; excluded chats stay present.
- `crates/nyx-hub/src/mesh_link.rs` / `src-tauri/src/hub_join.rs`: E2EE pages, blob chunks, mesh-link advert.
## Quick commands
- `cargo nextest run -p nyx-core -E 'test(sync_) | test(mesh_)' --locked`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `mesh_collections/category.rs` + `sync_ops.rs`: SyncCategory toggles and owner rules.
- `amr/store.rs` / `edge_orset.rs` / `app_json.rs`: sealed cursors, OR-set edges, gone prefs.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` and `/v1/sync/blob`.
## Change recipe
- Collection kind: add SyncCategory gate, wire Devices toggle, test in `mesh_collections/tests.rs`.
- Archive/trash: `chat_state.rs` + `ItemKind::ChatState` only — not collections.
- Wire: optional serde fields only; legacy pages omit `maxBytes`.
## What breaks it
- Echoing held items; advancing past sealed AMR; tombstoning Main/opted-out chats.
## What depends on it
- Devices fleet links, chat tab stamps, `HttpPeerLink` caps.
## Non-obvious
- `personalLocations` needs both peers opted in; `held_by` stops repeat sends.
- `cursor_expired` snapshots stay flagged until `!more`; omission never deletes chats.
- Lock order: policy gate → item-log → pending; never hold the gate across I/O.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
