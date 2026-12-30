# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: the engine. Paged deltas (`export_page`, `apply_page`), the item log (`mesh-sync-items.sqlite` WAL, migrated from `mesh-sync-items.json`), `apply_blob_chunk`, per-peer `PeerCursors`, and `sync_with_peer` (pass-scoped AMR backup + deferred FTS via `mesh_sync_pass`, `more_pending` after `MAX_PAGES_PER_RUN`).
- `crates/nyx-core/src/mesh_chat.rs`: chat/attachment sync helpers, secret/path stripping (`sanitize_sync_text`, `attachment_safe_to_sync`), conflict-safe `merge_chat`, chunked E2EE blobs with ranged reads and chunk bitmaps, and `rebuild_session_search_index`.
- `crates/nyx-core/src/mesh_scan_cache.rs`: rebuildable path → (size, ns mtime, sha256, eligibility, optional file id) cache so unchanged scans skip content reads.
- `crates/nyx-core/src/mesh_blob_index.rs`: `sha256 → [paths]` index, lazy auto-pull (`LAZY_AUTO_PULL_MAX_BYTES` = 1 MiB), chunk bitmaps, single-fsync finalize, reference-counted blob GC (24h grace on orphans and `.part` files; never deletes deferred pending partials). Scheduled from `hub_join::reconnect_pass_with`.
- `crates/nyx-core/src/mesh_item_log.rs`: compact SQLite WAL item log with transactional cursors; preserves `logId` & revisions across migration.
- `crates/nyx-core/src/mesh_sync_pass.rs`: one AMR backup and one FTS flush per `sync_with_peer` pass (including crash recovery via `mesh-fts-pending.json`); catch-up tagging.
- `crates/nyx-core/src/sync_signal.rs`: local-write wakes vs remote-apply UI events (no feedback loop).
- `crates/nyx-core/src/chat_sync_policy.rs`: Main and per-chat opt-out (`shell-chat-tabs.json`); excluded chats stay in `present_*` so stopping sync never tombstones peers.
- `crates/nyx-hub/src/mesh_link.rs`: `HttpPeerLink` (E2EE pages and `/v1/sync/blob` chunks over pinned TLS, `MAX_SYNC_REPLY`, resumable `missingBlobs: [{sha256,offset,bitmap?}]`, `LinkFault`, `max_auto_blob`), and the `/v1/fleet/mesh-link` advert (`accept_advert` with IPv6 LAN/Tailscale + authenticated Cloudflare Tunnel URL, `advertise`).
- `crates/nyx-core/src/fleet_reconnect.rs`: LAN Direct → Tailscale → Relay preference, `upgrade_due` / `note_upgrade_check`, IPv6 helpers.
- `mesh_links_pass` / reconnect worker in `src-tauri/src/hub_join.rs`: wake debounce (2s / 10s max), 5m fallback poll (7m when battery/gaming throttled), sticky active transport unless `upgrade_due`, `more_pending` keeps `"syncing"` and continues, adaptive peer concurrency (2 / 1 throttled), live `sync://applied` events, catch-up suppression of OS notifications and routine triggers; `ensure_chat_attachment` / Sync now pull deferred large blobs; resume replay from items cursor 0.
## Quick commands
- `cargo test -p nyx-core --lib mesh_sync`
- `cargo test -p nyx-core --lib mesh_chat`
- `cargo test -p nyx-core --lib chat_sync_policy`
- `cargo nextest run -p nyx-core -p nyx-hub -E 'test(sync_) | test(mesh_)'`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1` (loopback HTTPS hubs)
## Key files
- `crates/nyx-core/src/amr/store.rs`: `export_delta_page_at` pages memory by rev; pass-scoped backup slot.
- `crates/nyx-core/src/fleet_sync_crypto.rs`: `derive_link_token` (mesh link bearer from the pairing root key).
- `crates/nyx-core/src/state.rs`: `ensure_link_peer`; `PeerIdentityRecord` `mesh_link`.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` (`itemsSince`, `maxBytes`, `more`, `nextItemsCursor`, `missingBlobs` objects) and `/v1/sync/blob`; `/v1/snapshot` filters excluded chats.
## Change recipe
- New synced kind: add an `ItemKind`, export it in `refresh_items`, apply it in `apply_page`, test it in `crates/nyx-core/src/mesh_sync_tests.rs`.
- Wire change: keep old peers working. No `maxBytes` means a 64 KiB reader with no items cursor (`export_legacy_page`, newest skills/prefs first; chats/attachments skipped); push bodies use `deny_unknown_fields`, so send only `envelope`. String `missingBlobs` still parse; upgraded peers send `{sha256,offset,bitmap?}`.
## What breaks it
- A merge that bumps a rev without a content change: pages echo forever.
- Tombstoning an item that only stopped exporting (quarantined skill, unreadable chat, Main/opted-out chat, secret/oversized attachment): only missing keys (`present_skill_keys`, `scan_live_chats`, `scan_live_attachments`) become tombstones; excluded chats stay present.
- Putting a secret, token, `cwd`, or scratch chat onto the wire: `api_keys_tokens_paths_and_hardware_settings_never_leave_the_device` and `chats_and_attachments_never_leak_secrets_tokens_scratch_or_local_paths` guard it.
- Calling `local_write` while applying a peer page: wrap applies (and post-sync `invalidate_discover_cache`) in `sync_signal::remote_apply()` so wakes do not loop.
## What depends on it
- The mesh UI and cleanup cards build on `ItemKind`, `FleetLinkView` `mesh_link`, and `notify_history_changed`. Settings/Memory/theme listen for `sync://applied`.
## Non-obvious
- Cursors are a version vector: per peer, how far this device read each of the peer's two logs (memory, items). Merges are state-based, so merged changes re-enter the receiver's log and relay on.
- Attachment blobs transfer by SHA-256 only for targets previously listed in `mesh-pending-attachments.json`; unrequested `POST /v1/sync/blob` chunks are rejected. Only an allowed chat can serve bytes. Large blobs stay lazy until opened (or Sync now via `sync_with_peer_opts(..., include_lazy: true)`); background throttle sets `max_auto_blob`. Chat shows "Available when another device is online" + Retry for deferred rows.
- A mesh-link `Peer` may only sync (`route_open_to_link`): no compute, snapshot, frame, fleet list or agents. Pairing by code clears it.
- Skill tombstones archive into `skills/.archived/`, never delete; chat and attachment tombstones remove local copies and rebuild `session_search.sqlite`.
- Lock order: policy gate → item-log → pending; never hold the policy gate across network I/O.
- Pin mismatch stays a hard `LinkFault::CertificateMismatch`; other faults stay typed and secret-free. A 409 epoch mismatch pulls the named epoch and retries once.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
