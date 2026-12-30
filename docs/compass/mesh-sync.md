# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas (`export_page_with_expected`, `apply_page`), item log (`mesh-sync-items.json`, `logId`), `PeerCursors`, `sync_with_peer`, and `ResetRequired` snapshot resets.
- `crates/nyx-core/src/mesh_chat.rs`: `with_session_lock`, raw local storage vs outbound `sanitize_sync_text`, `turn_open` export gating, alias map, durable pending-merge queue, conflict-safe `merge_chat_with_config`, and `rebuild_session_search_index`.
- `crates/nyx-core/src/sync_recovery.rs`: `read_json_checked` (never quarantines on I/O errors), `quarantine_file`, `quarantine_sqlite_bundle`, and `SyncRecoveryStatus`.
- `crates/nyx-core/src/chat_sync_policy.rs`: Main and per-chat opt-out (`shell-chat-tabs.json`); excluded chats stay in `present_*` so stopping sync never tombstones peers.
- `crates/nyx-hub/src/mesh_link.rs`: `HttpPeerLink` (`syncProto=2`, `409` `resetRequired`, `/v1/sync/blob` over pinned TLS) and `/v1/fleet/mesh-link` adverts (`accept_advert`, `advertise`).
## Quick commands
- `cargo test -p nyx-core --lib mesh_sync` / `mesh_chat` / `sync_recovery`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1` (loopback HTTPS hubs)
## Key files
- `crates/nyx-core/src/amr/store.rs`: `SyncMeta` `logId`, `read_or_recover_sync_meta`, `export_delta_page_at`.
- `crates/nyx-core/src/sqlite_wal.rs`: `run_startup_sync_db_checks` (`PRAGMA quick_check` -> `integrity_check`) and `recover_corrupt_sqlite_runtime`.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` (`amrLogId`, `itemsLogId`, `syncProto`, `409` `resetRequired`) and `/v1/sync/blob`; `/v1/snapshot` filters excluded chats.
- `src-tauri/src/hub_join.rs`: `load_or_recover_sync_cursors`, `mesh_links_pass`, startup DB check and pending-merge drain.
- `ui/src/features/fleet/FleetLinksCard.tsx`: calm inline sync recovery indicator (`get_sync_recovery_status`).
## Change recipe
- New synced kind: add an `ItemKind`, export in `refresh_items`, apply in `apply_page`, test in `crates/nyx-core/src/mesh_sync_tests.rs`.
- Wire change: keep old peers working; missing `maxBytes` serves `export_legacy_page`, missing `logId` stays in legacy mode, and POST `/v1/sync/delta` uses `deny_unknown_fields` (new fields live in `AmrDelta`).
## What breaks it
- A merge bumping a rev without content change, or recomputing legacy `syncId` when `usage` arrives.
- Writing wire-sanitized text or `OLD_IMAGE_PLACEHOLDER` over raw local chats, or quarantining on I/O errors instead of parse corruption.
- Tombstoning excluded/quarantined/unreadable items: only missing live keys become tombstones; excluded chats stay present.
- Putting secrets, tokens, `cwd`, or scratch chats onto the wire (`api_keys_tokens_paths_and_hardware_settings_never_leave_the_device`).
## What depends on it
- Devices UI (`FleetLinksCard.tsx`) reads `FleetLinkView` (`recovering` state) and `SyncRecoveryStatus`.
## Non-obvious
- Cursors are a version vector plus per-peer `logId`s; mismatches trigger a staged snapshot from cursor 0 that preserves tombstones.
- Blobs transfer by SHA-256 only for targets in `mesh-pending-attachments.json`; only allowed chats serve bytes.
- Lock order: policy gate -> item-log -> session lock -> pending-merge lock; never hold across network I/O.
- Corrupt stores quarantine to `<name>.corrupt.<timestamp>` (`0o600`), never salvage corrupt rows into the mesh, and commit cursors strictly after data.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
