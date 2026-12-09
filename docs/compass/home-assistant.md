# Compass: Home Assistant local devices (Order 973)

## Owns
- First-class HA path: list/read/control over REST with consent and a keychain token.
- PhysicalAccess for unlock / garage open / disarm: `ask_choice` even under Always; refused unattended.
- Device undo via `ChangeKind::Device`; `put` refuses unlock / open garage / disarm snapshots.

## Quick commands
- `cargo test -p nyx-core home_devices --locked`
- `cargo test -p nyx-agent --lib home_assistant --locked`

## Key files
- `crates/nyx-core/src/home_assistant.rs`, `crates/nyx-core/src/home_devices.rs`.
- `crates/nyx-agent/src/tools/home_assistant.rs`, `home_device_change.rs`.
- `crates/nyx-agent/src/harness/hard.rs`, `rails.rs`; `mcp/elicit.rs`.
- `src-tauri/src/home_assistant.rs`, `change_rows.rs`; `ui/src/PcFiles.tsx`.

## Change recipe
- New tool: schema + defs + gate + dispatch + card-line; bump `native.len` in `run.rs`.
- Physical-access pair: update `exposes`, kind map, and literal hard_class tests.
- Free action with undo: wrap in `record_free`; lock/arm/garage-close skip the ledger.

## What breaks it
- Tokens/PINs/LAN IPs in the repo; tools when disabled; dialing without `saved_host`.
- MCP/shell bypass of the physical-access rail; replaying unlock/open/disarm via Device `put`.

## What depends on it
- Chat tool registry; Settings → PC helpers; harness rails; change-rows Devices group.

## Non-obvious
- Token/PIN stay in the keychain (`has_token` only). PhysicalAccess ask is tool-internal.
- Scenes fail closed when the member map is missing; opaque scripts ask first.

## See also
- [matter-sidecar](matter-sidecar.md), [home-lan](home-lan.md), [harness](harness.md)
