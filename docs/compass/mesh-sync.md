# Compass: mesh sync (memory, skills, settings, chats, attachments, docs)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: engine for paged deltas (`export_page_with_caps`, `apply_page_for_device`), `mesh-sync-items.json`, `apply_blob_chunk`, `PeerCursors`, `PeerCapabilities`, and `sync_with_peer`.
- `crates/nyx-core/src/mesh_docs.rs`: E2EE `ItemKind::MemoryDoc` (`doc:`) strictly for `SOUL.md` and `USER.md` (`MEMORY.md` stays out because AMR CRDT handles structured memories); outbound sanitization, HLC conflicts, tombstones, fresh-install guard, `memory_writes_enabled_in`.
- `crates/nyx-core/src/mesh_chat.rs`: chat/attachment helpers, `sanitize_sync_text`, `attachment_safe_to_sync`, conflict-safe `merge_chat`, chunked E2EE blobs, `rebuild_session_search_index`.
- `crates/nyx-core/src/chat_sync_policy.rs`: Main and per-chat opt-out (`shell-chat-tabs.json`); excluded chats stay in `present_*` so stopping sync never tombstones peers.
- `crates/nyx-hub/src/mesh_link.rs`: `HttpPeerLink` (E2EE pages, `/v1/sync/blob`, `MAX_SYNC_REPLY`, `caps=memory_docs`) and `/v1/fleet/mesh-link` advert (`accept_advert`, `advertise`).
- `src-tauri/src/hub_join.rs`: `mesh_links_pass`, `PeerSyncCoordinator` coalescing, and `sync_all_peers` behind `/sync`.
## Quick commands
- `cargo test -p nyx-core --lib mesh_sync` · `mesh_chat` · `chat_sync_policy`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `crates/nyx-core/src/amr/store.rs`: `export_delta_page_at` pages memory by rev.
- `crates/nyx-core/src/fleet_sync_crypto.rs`: `derive_link_token` (bearer from pairing root key).
- `crates/nyx-core/src/state.rs`: `ensure_link_peer`, `purge_legacy_hub_snapshots`; `crates/nyx-core/src/fleet_reconnect.rs`: `PeerIdentityRecord` `mesh_link`.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` (`itemsSince`, `maxBytes`, `caps`, `more`, `nextItemsCursor`, `missingBlobs`, `capabilities`), `/v1/sync/blob`; `/v1/snapshot` returns `410 Gone`.
## Change recipe
- New synced kind: add an `ItemKind`, export in `refresh_items`, apply in `apply_page_for_device`, test in `crates/nyx-core/src/mesh_sync_tests.rs`.
- Wire change: keep old peers working. No `maxBytes` means 64 KiB reader (`export_legacy_page`); omit `memory_docs` unless peer advertises `CAP_MEMORY_DOCS`; push bodies use `deny_unknown_fields`, so send only `envelope`.
## What breaks it
- A merge bumping a rev without content change: pages echo forever.
- Tombstoning paused/excluded items: only missing keys (`present_skill_keys`, `scan_live_chats`, `scan_live_attachments`, `scan_live_memory_docs`) become tombstones.
- Putting secrets, tokens, `cwd`, or scratch chats on the wire: `api_keys_tokens_paths_and_hardware_settings_never_leave_the_device`, `chats_and_attachments_never_leak_secrets_tokens_scratch_or_local_paths`, and `sync_memory_docs_redact_tokens_and_paths_on_wire_only` guard it.
## What depends on it
- Mesh UI, `nyx-hub sync` (`crates/nyx-hub/src/sync_cli.rs`), `notify_history_changed`, and `notify_memory_docs_changed`.
## Non-obvious
- Cursors are a version vector over memory and item logs; state-based merges re-enter the receiver's log and relay on.
- Blobs transfer by SHA-256 only when listed in `mesh-pending-attachments.json`; unrequested chunks are rejected.
- A mesh-link `Peer` may only sync (`route_open_to_link`); pairing by code clears it.
- Skill tombstones archive into `skills/.archived/`; chat/attachment/doc tombstones remove local copies and rebuild indexes.
- Lock order: policy gate -> item-log -> pending; never hold policy gate across network I/O.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
