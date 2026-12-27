# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: the engine. Paged deltas (`export_page`, `apply_page`), the item log (`mesh-sync-items.json`), `apply_blob_chunk`, per-peer `PeerCursors`, and `sync_with_peer`.
- `crates/nyx-core/src/mesh_chat.rs`: chat/attachment sync helpers, secret/path stripping (`sanitize_sync_text`, `attachment_safe_to_sync`), conflict-safe `merge_chat`, chunked E2EE blobs, and `rebuild_session_search_index`.
- `crates/nyx-hub/src/mesh_link.rs`: `HttpPeerLink` (E2EE pages and `/v1/sync/blob` chunks over pinned TLS, `MAX_SYNC_REPLY`), and the `/v1/fleet/mesh-link` advert (`accept_advert`, `advertise`).
- `mesh_links_pass` in `src-tauri/src/hub_join.rs`: opens this computer's hub back to each hub it joined and closes links whose pairing is gone.
## Quick commands
- `cargo test -p nyx-core --lib mesh_sync`
- `cargo test -p nyx-core --lib mesh_chat`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1` (three loopback HTTPS hubs)
## Key files
- `crates/nyx-core/src/amr/store.rs`: `export_delta_page_at` pages memory by rev.
- `crates/nyx-core/src/fleet_sync_crypto.rs`: `derive_link_token` (mesh link bearer from the pairing root key).
- `crates/nyx-core/src/state.rs`: `ensure_link_peer`; `crates/nyx-core/src/fleet_reconnect.rs`: `PeerIdentityRecord` `mesh_link`.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` (`itemsSince`, `maxBytes`, `more`, `nextItemsCursor`, `missingBlobs`) and `/v1/sync/blob`.
## Change recipe
- New synced kind: add an `ItemKind`, export it in `refresh_items`, apply it in `apply_page`, test it in `crates/nyx-core/src/mesh_sync_tests.rs`.
- Wire change: keep old peers working. No `maxBytes` means a 64 KiB reader with no items cursor (`export_legacy_page`, newest skills/prefs first; chats/attachments skipped); push bodies use `deny_unknown_fields`, so send only `envelope`.
## What breaks it
- A merge that bumps a rev without a content change: pages echo forever.
- Tombstoning an item that only stopped exporting (quarantined skill, unreadable chat, secret/oversized attachment): only missing keys (`present_skill_keys`, `scan_live_chats`, `scan_live_attachments`) become tombstones.
- Putting a secret, token, `cwd`, or scratch chat onto the wire: `api_keys_tokens_paths_and_hardware_settings_never_leave_the_device` and `chats_and_attachments_never_leak_secrets_tokens_scratch_or_local_paths` guard it.
## What depends on it
- The mesh UI and cleanup cards build on `ItemKind`, `FleetLinkView` `mesh_link`, and `notify_history_changed`.
## Non-obvious
- Cursors are a version vector: per peer, how far this device read each of the peer's two logs (memory, items). Merges are state-based, so merged changes re-enter the receiver's log and relay on.
- Attachment blobs transfer by SHA-256 only for targets previously listed in `mesh-pending-attachments.json`; unrequested `POST /v1/sync/blob` chunks are rejected.
- A mesh-link `Peer` may only sync (`route_open_to_link`): no compute, snapshot, frame, fleet list or agents. Pairing by code clears it.
- Skill tombstones archive into `skills/.archived/`, never delete; chat and attachment tombstones remove local copies and rebuild `session_search.sqlite`.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
