# Compass: Home Assistant local devices (Order 973)

## Owns
- First-class Home Assistant path: list entities/devices, read state, list services, call services, and named control tools over the REST API with explicit consent and a keychain token. MCP remains available separately; this is not an MCP-only workaround.
- PhysicalAccess hard class for unlock / garage-gate-door open / disarm: asks via `elicit::ask_choice` even under Always; refused unattended. Kind/script/scene maps + `nyx_core::home_devices::exposes`.
- Device undo: `ChangeKind::Device` + `DeviceTarget` mirrors under `{config}/home-devices/`; `put` refuses unlock / open garage-gate-door / disarm snapshots.
- Lock/alarm PIN: keychain account `home-code-<entity_id>`; collected via `ask_secret` when missing.
- Pure validation, formatting, and HTTP in `crates/nyx-core/src/home_assistant.rs`; chat tools in `crates/nyx-agent/src/tools/home_assistant.rs` and `home_device_change.rs`; shell I/O in `src-tauri/src/home_assistant.rs` and Settings → PC helpers (`ui/src/PcFiles.tsx`).

## Quick commands
- `cargo test -p nyx-core home_devices --locked`
- `cargo test -p nyx-agent --lib home_assistant --locked`
- `cargo test -p nyx-shell home_assistant --locked`

## Key files
- `crates/nyx-core/src/home_assistant.rs`: settings shape, URL/entity gates, blocked domains, REST helpers.
- `crates/nyx-core/src/home_devices.rs`: `exposes(kind, action)` table + `kind_from_entity`.
- `crates/nyx-agent/src/tools/home_assistant.rs`: host trait, named tools, kind/script/scene maps, ask before host call, Silence undo, PIN.
- `crates/nyx-agent/src/tools/home_device_change.rs`: `DeviceTarget`, snapshot refuse, free-action `record_change`.
- `crates/nyx-agent/src/harness/hard.rs`: `HardClass::PhysicalAccess`, `home_exposure`.
- `crates/nyx-agent/src/harness/rails.rs`: physical-access rail (native home tools only).
- `crates/nyx-agent/src/mcp/elicit.rs`: `ask_choice`, `ask_secret`.
- `src-tauri/src/home_assistant.rs`: `app.json` + keychain + host registration.
- `src-tauri/src/change_rows.rs`: Devices group in the change list.
- `ui/src/PcFiles.tsx`: consent toggle, address, token, test connection.

## Change recipe
- New tool: schema + defs + gate list + dispatch arm + card-line row; bump `native.len` in `run.rs`.
- New blocked domain: add to `BLOCKED_DOMAINS` and a unit test.
- Physical-access pair: update `home_devices::exposes`, kind map, and literal hard_class tests.
- Free action with undo: wrap in `home_device_change::record_free`; lock/arm/garage-close skip the ledger.

## What breaks it
- Shipping tokens, PINs, or LAN IPs in the repo or changelog.
- Offering tools when `enabled` is false or the token is missing.
- Dialing without `saved_host` / `with_saved_host` (SSRF).
- Letting MCP/`server__tool` or shell curl bypass the physical-access rail.
- Replaying an unlock / open garage / disarm via Device `put`.

## What depends on it
- Chat tool registry; Settings → Your PC → PC helpers; harness rails and UNCOVERABLE_CLASSES; change-rows Devices group.

## Non-obvious
- Token and PIN never leave the keychain into `app.json` or the view payload (`has_token` only).
- Soft CONTROL tools run under Always unattended; PhysicalAccess does not — the ask is tool-internal (`ask_choice`), and `class_of` / routine consent refuse the class so routines never pre-consent.
- `lock.open` asks; `alarm_trigger` is free with a one-tap Silence undo (`apply_silence_undo`).
- Scripts/automations: resolve sequence; ask only if a step is PhysicalAccess or the body is opaque.
- `home_call_service` without a clear `entity_id` is PhysicalAccess. Scenes fail closed when the member map is missing.

## See also
- [desktop-mcp](desktop-mcp.md), [print-alerts](print-alerts.md), [harness](harness.md)
