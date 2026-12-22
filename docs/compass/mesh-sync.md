# Compass: mesh sync (peer-to-peer memory, skills and settings)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: the engine. Paged deltas (`export_page`, `apply_page`), the skills/prefs item log (`mesh-sync-items.json`), per-peer `PeerCursors`, and `sync_with_peer` that either side may run.
- `crates/nyx-hub/src/mesh_link.rs`: `HttpPeerLink` (E2EE pages over pinned TLS, `MAX_SYNC_REPLY`), and the `/v1/fleet/mesh-link` advert (`accept_advert`, `advertise`).
- `mesh_links_pass` in `src-tauri/src/hub_join.rs`: opens this computer's hub back to each hub it joined and closes links whose pairing is gone.
## Quick commands
- `cargo test -p nyx-core --lib mesh_sync`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1` (three loopback HTTPS hubs)
## Key files
- `crates/nyx-core/src/amr/store.rs`: `export_delta_page_at` pages memory by rev.
- `crates/nyx-core/src/fleet_sync_crypto.rs`: `derive_link_token` (mesh link bearer from the pairing root key).
- `crates/nyx-core/src/state.rs`: `ensure_link_peer`; `crates/nyx-core/src/fleet_reconnect.rs`: `PeerIdentityRecord` `mesh_link`.
- `crates/nyx-hub/src/server.rs`: `/v1/sync/delta` (`itemsSince`, `maxBytes`, `more`, `nextItemsCursor`).
## Change recipe
- New synced kind (chats, attachments): add an `ItemKind`, export it in `refresh_items`, apply it in `apply_page`, test it in `crates/nyx-core/src/mesh_sync_tests.rs`.
- Wire change: keep old peers working. No `maxBytes` means a 64 KiB reader with no items cursor (`export_legacy_page`, newest items first); a push body has `deny_unknown_fields`, so send only `envelope`.
## What breaks it
- A merge that bumps a rev without a content change: pages echo forever.
- Tombstoning a skill that only stopped exporting (quarantined, unsafe, too big): peers would archive good copies. Only a key no folder maps to (`present_skill_keys`) is a tombstone.
- Putting a secret into an item body: `api_keys_tokens_paths_and_hardware_settings_never_leave_the_device` guards the wire.
## What depends on it
- The chats/attachments, mesh UI and cleanup cards build on `ItemKind` and `FleetLinkView` `mesh_link`.
## Non-obvious
- Cursors are a version vector: per peer, how far this device read each of the peer's two logs (memory, items). Merges are state-based, so a merged change re-enters the receiver's log and relays on.
- A mesh-link `Peer` may only sync (`route_open_to_link`): no compute, snapshot, frame, fleet list or agents. Pairing by code clears it. It needs the joiner's id on the hub to equal its own hub id (AAD binding), and Start share on.
- Skill tombstones archive into `skills/.archived/`, never delete.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
