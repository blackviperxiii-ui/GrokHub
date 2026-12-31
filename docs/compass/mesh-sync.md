# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas, SQLite item log, `held_by`, `sync_with_peer` / `sync_with_peer_opts` (`more_pending`).
- `crates/nyx-core/src/sync_settings.rs` / `sync_status.rs` / `sync_activity.rs` / `sync_conflicts.rs` / `pair_verify.rs`: pause, categories, attach limit, status, redacted log, VV conflicts, QR verify.
- `crates/nyx-core/src/sync_clock.rs` / `sync_gc.rs` / `sync_signal.rs`: HLC; tombstone GC; local-write wakes vs remote-apply.
- `crates/nyx-core/src/mesh_chat.rs` / `mesh_blob_index.rs` / `mesh_item_log.rs` / `mesh_sync_pass.rs`: lazy blobs, bitmaps, WAL item log, attach limit on index path.
- `crates/nyx-hub/src/mesh_link.rs` + `hub_join`: E2EE pages/blobs, `missingBlobs`, LAN→Tailscale→Relay, live apply + status events.
## Quick commands
- `cargo nextest run -p nyx-core -E 'test(sync_) | test(mesh_)' --locked`
- `cargo test -p nyx-core --lib mesh_sync`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `crates/nyx-core/src/amr/store.rs`: sealed deferral, OR-set edges, VV merge.
- `crates/nyx-core/src/app_json.rs`: `scan_safe_app_prefs` refresh / `export_safe_app_prefs` outbound, `gone_prefs`.
- `crates/nyx-hub/src/server.rs`: `/v1/pair/verify`, `/v1/sync/delta|blob` caps, pause/category `423`.
- `crates/nyx-core/src/chat_sync_policy.rs`: Main/`syncDisabled` stay local; excluded chats stay present.
## Change recipe
- New kind: `ItemKind` + `SyncCategory` → `refresh_items` → `apply_page_from` → `mesh_sync_tests.rs`. Wire: optional serde; legacy omits `maxBytes`.
## What breaks it
- Echoing `held_by`, tombstoning Main/opted-out/disabled categories, data before mutual verify, or `local_write` during remote apply.
## What depends on it
- `src-tauri/src/hub_join.rs`, `src-tauri/src/hub_share.rs`, `ui/src/features/sync/`, `ui/src/Devices.tsx`, `ui/src/features/fleet/FleetLinksCard.tsx`.
## Non-obvious
- Concurrent differing edits → HLC winner + conflict copy; identical → none. Category off stops send/apply without tombstones. Prefs scan without stamp; stamp on outbound page. Pause + pass sync cap; `more_pending` → syncing. Pin mismatch is hard `CertificateMismatch`.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
