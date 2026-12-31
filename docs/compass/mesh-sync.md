# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas (`export_page_for` / `export_page_with_expected`, `apply_page_from`), SQLite item log with `logId`, echo `held_by`, blob retry, collection kinds, `ResetRequired` snapshot resets, `sync_with_peer` / `sync_with_peer_opts` (pass-scoped AMR/FTS, `more_pending`).
- `crates/nyx-core/src/mesh_collections/`: category policy, export gates, owner-gated routines (`chatpin:` pins; Sync 02 owns `chatstate:` archive/trash).
- `sync_clock.rs` / `sync_gc.rs`: HLC; tombstone acks, 30/90-day GC, `cursor_expired`. `sync_signal.rs`: local-write wakes vs remote-apply.
- `mesh_chat.rs` / `mesh_blob_index.rs` / `mesh_scan_cache.rs` / `mesh_item_log.rs` / `mesh_sync_pass.rs` / `sync_recovery.rs`: chat merge with `with_session_lock` and pending-merge queue, lazy blobs (1 MiB auto / Sync now), chunk bitmaps, 24h GC grace, scan cache, WAL item log (`logId` generation), corrupt-store quarantine, one backup+FTS per pass.
- `chat_state.rs` / `chat_sync_policy.rs`: archive/trash; Main and `syncDisabled` stay local; excluded chats stay present.
- `nyx-hub/mesh_link.rs` + `fleet_reconnect.rs` + `hub_join` reconnect: E2EE pages/blobs, `missingBlobs` objects, `max_auto_blob` / caps / `LinkFault`, `409` `resetRequired`, LAN→Tailscale→Relay, `upgrade_due`, wake debounce, live `sync://applied`.
## Quick commands
- `cargo nextest run -p nyx-core -E 'test(sync_) | test(mesh_) | test(sync_recovery)' --locked`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `mesh_collections/category.rs` + `sync_ops.rs`: SyncCategory toggles and owner rules.
- `crates/nyx-core/src/amr/store.rs` + `edge_orset.rs`: paged memory, sealed deferral, OR-set edges, `SyncMeta` `logId`.
- `crates/nyx-core/src/sqlite_wal.rs`: `run_startup_sync_db_checks` and `recover_corrupt_sqlite_runtime`.
- `crates/nyx-core/src/app_json.rs`: allowlisted prefs, HLC stamps, `syncPersonalLocations`, `local_write` wake.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` + `/v1/sync/blob` (caps, `amrLogId`/`itemsLogId`, `409` `resetRequired`, `missingBlobs` objects).
- `ui/src/features/fleet/FleetLinksCard.tsx`: calm inline sync recovery indicator (`get_sync_recovery_status`).
## Change recipe
- Collection kind: add SyncCategory gate, wire Devices toggle, test in `mesh_collections/tests.rs`.
- Archive/trash: `chat_state.rs` + `ItemKind::ChatState` only — not collections.
- New kind: `ItemKind` → `refresh_items` → `apply_page_from` → `mesh_sync_tests.rs`. Wire: optional serde only; legacy omits `maxBytes`/`logId`; string `missingBlobs` still parse; POST `/v1/sync/delta` uses `deny_unknown_fields`.
## What breaks it
- Echoing `held_by` back, bumping rev without content change, recomputing legacy `syncId` when `usage` arrives, writing wire-sanitized text over raw local chats, quarantining on I/O errors, tombstoning Main/opted-out chats, `local_write` during remote apply, or `WritesOff` aborting non-AMR kinds.
## What depends on it
- Devices fleet UI (`FleetLinkView` recovering state), `sync://applied` listeners, `chat_tabs` stamps, `HttpPeerLink` caps.
## Non-obvious
- Version-vector cursors plus per-peer `logId`s; mismatches trigger a staged snapshot from cursor 0 that preserves tombstones. State-based relay. Lazy blobs until open/Sync now; unrequested blob POSTs rejected. `cursor_expired` snapshots until `!more` (export/import seen-sets). `personalLocations` needs both opt-ins; late opt-in re-emits. Skill body/enabled use independent HLCs; blob failure retries while push continues. Lock: policy → item-log → session → pending-merge; never hold across network I/O. Pin mismatch is hard `CertificateMismatch`. Collection digests ignore volatile HLCs; refresh passes the real hub device id (never literal `"local"` as a persisted routine owner). Open loops store `source_chat` on local create (dialogue_reflect `session_id`) and mesh meta so excluded/Main/`syncDisabled` chats never export those loops. Routine claims write `pending_owner` / `pending_epoch` / `pending_claimed_at_ms` into the synced payload; the current owner auto-acks on apply/scan, and the claimant may finalize after `ROUTINE_CLAIM_TIMEOUT_MS` when the owner stays offline. Corrupt stores quarantine to `<name>.corrupt.<timestamp>` (`0o600`) and never salvage corrupt rows into the mesh.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
