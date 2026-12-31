# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas (`export_page_for`, `apply_page_from`), item log, echo `held_by`, blob retry loop, `sync_with_peer`.
- `crates/nyx-core/src/sync_settings.rs`: per-peer pause, category toggles, attachment limit (1–128 MB), auto-download, never-synced list.
- `crates/nyx-core/src/sync_activity.rs`: bounded, redacted SQLite activity log (`sync-activity.sqlite`, 30 days / 5,000 rows).
- `crates/nyx-core/src/sync_conflicts.rs`: conflict copies, version history (10 versions / 30 days), `resolve_conflict`.
- `crates/nyx-core/src/sync_status.rs`: typed status snapshot, `transport_display_label`, `derive_global_state`.
- `crates/nyx-core/src/pair_verify.rs`: local QR payload/SVG (`qrcode`) and HKDF-SHA256 mutual verification SAS.
- `crates/nyx-core/src/sync_clock.rs`: persistent HLC and `local_vv_node_id`; `crates/nyx-core/src/sync_gc.rs`: tombstone acks, GC, `cursor_expired`.
- `crates/nyx-core/src/mesh_chat.rs`: `sanitize_sync_text`, `merge_chat`, pending blob retries, `gc_unreferenced_blobs`.
## Quick commands
- `cargo test -p nyx-core --lib sync_ --no-fail-fast`
- `cargo test -p nyx-core --lib mesh_sync`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `crates/nyx-core/src/amr/store.rs`: sealed deferral (`mesh-sealed-cursors.json`), `export_delta_page_for`, VV merge.
- `crates/nyx-core/src/app_json.rs`: allowlisted prefs, HLC stamps, `gone_prefs`, `syncPersonalLocations`.
- `crates/nyx-hub/src/server.rs`: `/v1/pair/verify`, `/v1/sync/delta` caps (`chatState`, `personalLocations`, `attachmentMaxBytes`), pause/category `423`.
- `crates/nyx-core/src/chat_sync_policy.rs`: excluded chats stay present so stopping sync never tombstones peers.
## Change recipe
- New synced kind: add an `ItemKind`, gate by `SyncCategory`, export in `refresh_items`, apply in `apply_page_from`, test in `mesh_sync_tests.rs`.
- Wire change: optional serde fields only. Legacy pages omit `maxBytes` (`export_legacy_page`).
## What breaks it
- Echoing a held item back to the peer that sent it, or advancing the public AMR cursor past a sealed node.
- Tombstoning Main/opted-out chats or disabled categories, or exchanging data before mutual pairing verification.
## What depends on it
- `src-tauri/src/hub_join.rs`, `src-tauri/src/hub_share.rs`, `ui/src/features/sync/`, `ui/src/Devices.tsx`, `ui/src/features/fleet/FleetLinksCard.tsx`.
## Non-obvious
- Concurrent differing edits keep the deterministic HLC winner and store the loser as a shared conflict copy; identical concurrent edits create no conflict.
- Turning off a category stops send/apply immediately without emitting tombstones; existing copies on other devices stay.
- `Keep both` on routines writes a disabled copy (`off: true` in `routines/state.json`). Conflict copies count as blob GC references.
- Verified pairing holds `PendingHubPair` in memory only (zeroized on cancel/mismatch/expiry) and issues no token until both sides confirm.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
