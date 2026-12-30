# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas (`export_page_for`, `apply_page_from`), SQLite item log, echo `held_by`, blob retry, `sync_with_peer` / `sync_with_peer_opts` (pass-scoped AMR/FTS, `more_pending`).
- `sync_clock.rs` / `sync_gc.rs`: HLC; tombstone acks, 30/90-day GC, `cursor_expired`. `sync_signal.rs`: local-write wakes vs remote-apply.
- `mesh_chat.rs` / `mesh_blob_index.rs` / `mesh_scan_cache.rs` / `mesh_item_log.rs` / `mesh_sync_pass.rs`: chat merge, lazy blobs (1 MiB auto / Sync now), chunk bitmaps, 24h GC grace, scan cache, WAL item log, one backup+FTS per pass.
- `chat_state.rs` / `chat_sync_policy.rs`: archive/trash; Main and `syncDisabled` stay local; excluded chats stay present.
- `nyx-hub/mesh_link.rs` + `fleet_reconnect.rs` + `hub_join` reconnect: E2EE pages/blobs, `missingBlobs` objects, `max_auto_blob` / caps / `LinkFault`, LAN→Tailscale→Relay, `upgrade_due`, wake debounce, live `sync://applied`.
## Quick commands
- `cargo nextest run -p nyx-core -E 'test(sync_) | test(mesh_)' --locked`
- `cargo test -p nyx-core --lib mesh_chat`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `crates/nyx-core/src/amr/store.rs` + `edge_orset.rs`: paged memory, sealed deferral, OR-set edges.
- `crates/nyx-core/src/app_json.rs`: allowlisted prefs, HLC stamps, `syncPersonalLocations`, `local_write` wake.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` + `/v1/sync/blob` (caps, `missingBlobs` objects).
## Change recipe
- New kind: `ItemKind` → `refresh_items` → `apply_page_from` → `mesh_sync_tests.rs`. Wire: optional serde only; legacy omits `maxBytes`; string `missingBlobs` still parse.
## What breaks it
- Echoing `held_by` back, bumping rev without content change, tombstoning Main/opted-out chats, `local_write` during remote apply, or `WritesOff` aborting non-AMR kinds.
## What depends on it
- Devices fleet UI, `sync://applied` listeners, `chat_tabs` stamps, `HttpPeerLink` caps.
## Non-obvious
- Version-vector cursors; state-based relay. Lazy blobs until open/Sync now; unrequested blob POSTs rejected. `cursor_expired` snapshots until `!more` (export/import seen-sets). `personalLocations` needs both opt-ins; late opt-in re-emits. Skill body/enabled use independent HLCs; blob failure retries while push continues. Lock: policy → item-log → pending. Pin mismatch is hard `CertificateMismatch`.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
