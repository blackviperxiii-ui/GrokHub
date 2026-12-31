# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas (`export_page_for`, `apply_page_from`), SQLite item log, echo `held_by`, blob retry, collection kinds, editable docs / conflict copies, `sync_with_peer` / `sync_with_peer_opts` (pass-scoped AMR/FTS, `more_pending`).
- `crates/nyx-core/src/mesh_collections/`: category policy, export gates, owner-gated routines (`chatpin:` pins; Sync 02 owns `chatstate:` archive/trash).
- `crates/nyx-core/src/sync_settings.rs` / `sync_status.rs` / `sync_activity.rs` / `sync_conflicts.rs` / `pair_verify.rs`: pause, categories, attach limit, status, redacted log, VV conflicts, QR verify.
- `sync_clock.rs` / `sync_gc.rs` / `sync_signal.rs`: HLC; tombstone acks, 30/90-day GC, `cursor_expired`; local-write wakes vs remote-apply.
- `mesh_chat.rs` / `mesh_blob_index.rs` / `mesh_scan_cache.rs` / `mesh_item_log.rs` / `mesh_sync_pass.rs`: chat merge, lazy blobs (1 MiB auto / Sync now), chunk bitmaps, 24h GC grace, scan cache, WAL item log, one backup+FTS per pass, attach limit on index path.
- `chat_state.rs` / `chat_sync_policy.rs`: archive/trash; Main and `syncDisabled` stay local; excluded chats stay present.
- `nyx-hub/mesh_link.rs` + `fleet_reconnect.rs` + `hub_join` reconnect: E2EE pages/blobs, `missingBlobs` objects, `/v1/pair/verify`, `max_auto_blob` / caps / `LinkFault`, LAN→Tailscale→Relay, `upgrade_due`, wake debounce, live `sync://applied`.
## Quick commands
- `cargo nextest run -p nyx-core -E 'test(sync_) | test(mesh_)' --locked`
- `cargo test -p nyx-core --lib mesh_sync`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `mesh_collections/category.rs` + `sync_ops.rs`: SyncCategory toggles and owner rules.
- `crates/nyx-core/src/amr/store.rs` + `edge_orset.rs`: paged memory, sealed deferral, OR-set edges, VV merge.
- `crates/nyx-core/src/app_json.rs`: `scan_safe_app_prefs` refresh / `export_safe_app_prefs` outbound, HLC stamps, `syncPersonalLocations`, `gone_prefs`, `local_write` wake.
- `crates/nyx-hub/src/server.rs`: `/v1/pair/verify`, `/v1/sync/delta` + `/v1/sync/blob` (caps, `missingBlobs` objects, pause/category `423`).
## Change recipe
- Collection kind: add SyncCategory gate, wire Devices toggle, test in `mesh_collections/tests.rs`.
- Archive/trash: `chat_state.rs` + `ItemKind::ChatState` only — not collections.
- New kind: `ItemKind` + `SyncCategory` → `refresh_items` → `apply_page_from` → `mesh_sync_tests.rs`. Wire: optional serde only; legacy omits `maxBytes`; string `missingBlobs` still parse.
## What breaks it
- Echoing `held_by`, tombstoning Main/opted-out/disabled categories, data before mutual verify, or `local_write` during remote apply.
## What depends on it
- `src-tauri/src/hub_join.rs`, `src-tauri/src/hub_share.rs`, `ui/src/features/sync/`, `ui/src/Devices.tsx`, `ui/src/features/fleet/FleetLinksCard.tsx`.
## Non-obvious
- Concurrent differing edits → HLC winner + conflict copy; identical → none. Category off stops send/apply without tombstones. Prefs scan without stamp; stamp on outbound page. Pause + pass sync cap; `more_pending` → syncing.
- Version-vector cursors; state-based relay. Lazy blobs until open/Sync now; unrequested blob POSTs rejected. `cursor_expired` snapshots until `!more` (export/import seen-sets). `personalLocations` needs both opt-ins; late opt-in re-emits. Skill body/enabled use independent HLCs; blob failure retries while push continues. Lock: policy → item-log → pending. Pin mismatch is hard `CertificateMismatch`. Collection digests ignore volatile HLCs; refresh passes the real hub device id (never literal `"local"` as a persisted routine owner). Open loops store `source_chat` on local create (dialogue_reflect `session_id`) and mesh meta so excluded/Main/`syncDisabled` chats never export those loops. Routine claims write `pending_owner` / `pending_epoch` / `pending_claimed_at_ms` into the synced payload; the current owner auto-acks on apply/scan, and the claimant may finalize after `ROUTINE_CLAIM_TIMEOUT_MS` when the owner stays offline.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
