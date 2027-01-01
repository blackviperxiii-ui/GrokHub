# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas (`export_page_for` / `export_page_with_expected`, `apply_page_from`), SQLite item log with `logId`, echo `held_by`, blob retry, collection kinds, editable docs / conflict copies, `ResetRequired` snapshot resets, `PeerCapabilities` / `CAP_MEMORY_DOCS`, `AmrDelta.memory_docs` for SOUL.md/USER.md, `sync_with_peer` / `sync_with_peer_opts` (pass-scoped AMR/FTS, `more_pending`).
- `crates/nyx-core/src/mesh_docs.rs`: E2EE allowlisted `SOUL.md` / `USER.md` (not `MEMORY.md`); outbound sanitization, HLC conflicts, tombstones, fresh-install guard, `memory_writes` deferral.
- `crates/nyx-core/src/mesh_collections/`: category policy, export gates, owner-gated routines (`chatpin:` pins; Sync 02 owns `chatstate:` archive/trash).
- `crates/nyx-core/src/sync_settings.rs` / `sync_status.rs` / `sync_activity.rs` / `sync_conflicts.rs` / `pair_verify.rs` / `sync_recovery.rs`: pause, categories, attach limit, status, redacted log, VV conflicts, QR verify, corrupt-store quarantine.
- `sync_clock.rs` / `sync_gc.rs` / `sync_signal.rs`: HLC; tombstone acks, 30/90-day GC, `cursor_expired`; local-write wakes vs remote-apply.
- `mesh_chat.rs` / `mesh_blob_index.rs` / `mesh_scan_cache.rs` / `mesh_item_log.rs` / `mesh_sync_pass.rs`: chat merge, lazy blobs, chunk bitmaps, WAL item log, one backup+FTS per pass.
- `chat_state.rs` / `chat_sync_policy.rs`: archive/trash; Main and `syncDisabled` stay local.
- `nyx-hub/mesh_link.rs` + `server.rs` + `fleet_reconnect` + `hub_join`: E2EE pages/blobs, `missingBlobs`, `/v1/pair/verify`, caps + `capabilities` (`memory_docs`), **`/v1/snapshot` returns 410 Gone**, `purge_legacy_hub_snapshots`, LAN→Tailscale→Relay, `sync://applied`.
- `hub_send::retire_legacy_sync_grants` + `/sync` over E2EE mesh (no ConsentLedger card); `nyx-hub/src/sync_cli.rs` is the CLI twin.
## Quick commands
- `cargo nextest run -p nyx-core -E 'test(sync_) | test(mesh_) | test(sync_recovery) | test(memory_doc)' --locked`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `mesh_collections/category.rs` + `sync_ops.rs`: SyncCategory toggles and owner rules.
- `crates/nyx-core/src/amr/store.rs` + `edge_orset.rs`: paged memory, sealed deferral, OR-set edges, `SyncMeta` `logId`.
- `crates/nyx-core/src/app_json.rs`: `scan_safe_app_prefs` / `export_safe_app_prefs`, HLC stamps, `syncPersonalLocations`.
- `crates/nyx-hub/src/server.rs`: `/v1/pair/verify`, `/v1/sync/delta` + `/v1/sync/blob`, authenticated `/v1/snapshot` → 410.
- `ui/src/features/fleet/FleetLinksCard.tsx`: recovery, Pause/Resume, snapshot cleanup retry; `ui/src/Memory.tsx`: SOUL/USER "Synced across devices".
## Change recipe
- Collection kind: SyncCategory gate + Devices toggle + `mesh_collections/tests.rs`.
- Memory docs: keep allowlist in `mesh_docs.rs`; never add `MEMORY.md` (AMR CRDT owns structured memories).
- Wire: optional serde only; legacy omits `maxBytes`/`logId`/`capabilities`; string `missingBlobs` still parse.
## What breaks it
- Echoing `held_by`, writing wire-sanitized text over raw local chats, resurrecting plaintext `/v1/snapshot`, tombstoning Main/opted-out chats, data before mutual verify, `local_write` during remote apply.
## What depends on it
- Devices fleet UI, `sync://applied`, `HttpPeerLink` caps + capabilities, `/sync` slash command.
## Non-obvious
- `ItemKind::MemoryDoc` and `EditableDoc` share the `doc:` prefix; parse treats `SOUL.md`/`USER.md` as MemoryDoc, other `doc:kind/id` as EditableDoc.
- Version-vector cursors plus per-peer `logId`s; mismatches trigger staged snapshot from cursor 0 that preserves tombstones.
- Open loops store `source_chat` so excluded/Main/`syncDisabled` chats never export those loops. Corrupt stores quarantine to `<name>.corrupt.<timestamp>` (`0o600`).
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
