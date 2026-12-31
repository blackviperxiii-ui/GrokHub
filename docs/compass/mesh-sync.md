# Compass: mesh sync (peer-to-peer memory, skills, settings, chats and attachments)

## Owns
- `crates/nyx-core/src/mesh_sync.rs`: paged deltas (`export_page_for`, `apply_page_from`), SQLite item log, echo `held_by`, blob retry, `sync_with_peer` / `sync_with_peer_opts` (pass-scoped AMR/FTS, `more_pending`).
- `crates/nyx-core/src/sync_settings.rs`: per-peer pause, category toggles, attachment limit (1–128 MB), auto-download, never-synced list.
- `crates/nyx-core/src/sync_activity.rs`: bounded, redacted SQLite activity log (`sync-activity.sqlite`, 30 days / 5,000 rows).
- `crates/nyx-core/src/sync_conflicts.rs`: conflict copies, version history (10 versions / 30 days), `resolve_conflict`.
- `crates/nyx-core/src/sync_status.rs`: typed status snapshot, `transport_display_label`, `derive_global_state`.
- `crates/nyx-core/src/pair_verify.rs`: local QR payload/SVG (`qrcode`) and HKDF-SHA256 mutual verification SAS.
- `sync_clock.rs` / `sync_gc.rs`: HLC; tombstone acks, 30/90-day GC, `cursor_expired`. `sync_signal.rs`: local-write wakes vs remote-apply.
- `mesh_chat.rs` / `mesh_blob_index.rs` / `mesh_scan_cache.rs` / `mesh_item_log.rs` / `mesh_sync_pass.rs`: chat merge, lazy blobs (1 MiB auto / Sync now), chunk bitmaps, 24h GC grace, scan cache, WAL item log, one backup+FTS per pass. Attachment max size from `sync_settings` applies on top of the blob index path.
- `chat_state.rs` / `chat_sync_policy.rs`: archive/trash; Main and `syncDisabled` stay local; excluded chats stay present.
- `nyx-hub/mesh_link.rs` + `fleet_reconnect.rs` + `hub_join` reconnect: E2EE pages/blobs, `missingBlobs` objects, `max_auto_blob` / caps / `LinkFault`, LAN→Tailscale→Relay, `upgrade_due`, wake debounce, live `sync://applied` and coalesced `sync://status-changed`.
## Quick commands
- `cargo test -p nyx-core --lib sync_ --no-fail-fast`
- `cargo test -p nyx-core --lib mesh_sync`
- `cargo test -p nyx-hub --lib mesh_link -- --test-threads=1`
## Key files
- `crates/nyx-core/src/amr/store.rs` + `edge_orset.rs`: paged memory, sealed deferral (`mesh-sealed-cursors.json`), OR-set edges, VV merge.
- `crates/nyx-core/src/app_json.rs`: allowlisted prefs, HLC stamps (`scan_safe_app_prefs` on refresh / `export_safe_app_prefs` on outbound page), `gone_prefs`, `syncPersonalLocations`, `local_write` wake.
- `crates/nyx-hub/src/server.rs`: `/v1/pair/verify`, `/v1/sync/delta` + `/v1/sync/blob` (caps `chatState`, `personalLocations`, `attachmentMaxBytes`, `missingBlobs` objects), pause/category `423`.
- `crates/nyx-core/src/chat_sync_policy.rs`: excluded chats stay present so stopping sync never tombstones peers.
## Change recipe
- New synced kind: add an `ItemKind`, gate by `SyncCategory`, export in `refresh_items`, apply in `apply_page_from`, test in `mesh_sync_tests.rs`.
- Wire change: optional serde fields only. Legacy pages omit `maxBytes` (`export_legacy_page`); string `missingBlobs` still parse.
## What breaks it
- Echoing a held item back to the peer that sent it, or advancing the public AMR cursor past a sealed node.
- Tombstoning Main/opted-out chats or disabled categories, or exchanging data before mutual pairing verification.
- `local_write` during remote apply, or `WritesOff` aborting non-AMR kinds.
## What depends on it
- `src-tauri/src/hub_join.rs`, `src-tauri/src/hub_share.rs`, Devices fleet UI, `sync://applied` listeners, `ui/src/features/sync/`, `ui/src/Devices.tsx`, `ui/src/features/fleet/FleetLinksCard.tsx`, `chat_tabs` stamps, `HttpPeerLink` caps.
## Non-obvious
- Concurrent differing edits keep the deterministic HLC winner and store the loser as a shared conflict copy; identical concurrent edits create no conflict.
- Turning off a category stops send/apply immediately without emitting tombstones; existing copies on other devices stay.
- `Keep both` on routines writes a disabled copy (`off: true` in `routines/state.json`). Conflict copies count as blob GC references.
- Verified pairing holds `PendingHubPair` in memory only (zeroized on cancel/mismatch/expiry) and issues no token until both sides confirm.
- Version-vector cursors; state-based relay. Lazy blobs until open/Sync now; unrequested blob POSTs rejected. `cursor_expired` snapshots until `!more` (export/import seen-sets). `personalLocations` needs both opt-ins; late opt-in re-emits. Skill body/enabled use independent HLCs; blob failure retries while push continues. Lock: policy → item-log → pending. Pin mismatch is hard `CertificateMismatch`.
- Pref refresh scans without stamping; outbound `export_page_for` stamps via `export_safe_app_prefs`. Per-peer pause combines with the pass-scoped sync cap. `more_pending` keeps sync state as `syncing`.
## See also
- [nyx-hub](nyx-hub.md), [hub-mode](hub-mode.md), [nyx-core](nyx-core.md)
