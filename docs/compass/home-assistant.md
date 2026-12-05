# Compass: Home Assistant local devices (Order 973)

## Owns
- First-class Home Assistant path: list entities, read state, list services, call services over the REST API with explicit consent and a keychain token. MCP remains available separately; this is not an MCP-only workaround.
- PhysicalAccess hard class for unlock / garage-gate-door open / disarm: asks via `elicit::ask_choice` even under Always; refused unattended. Kind/script maps + `nyx_core::home_devices::exposes`.
- Pure validation, formatting, and HTTP in `crates/nyx-core/src/home_assistant.rs`; chat tools in `crates/nyx-agent/src/tools/home_assistant.rs`; shell I/O in `src-tauri/src/home_assistant.rs` and Settings → PC helpers (`ui/src/PcFiles.tsx`).

## Quick commands
- `cargo test -p nyx-core home_assistant --locked`
- `cargo test -p nyx-agent --lib home_assistant --locked`
- `cargo test -p nyx-shell home_assistant --locked`

## Key files
- `crates/nyx-core/src/home_assistant.rs`: settings shape, URL/entity gates, blocked domains, REST helpers.
- `crates/nyx-core/src/home_devices.rs`: `exposes(kind, action)` table for PhysicalAccess.
- `crates/nyx-agent/src/tools/home_assistant.rs`: host trait, tools, kind/script maps, ask before host call, Silence undo.
- `crates/nyx-agent/src/harness/hard.rs`: `HardClass::PhysicalAccess`, `home_exposure`.
- `crates/nyx-agent/src/harness/rails.rs`: physical-access rail (native home tools only).
- `crates/nyx-agent/src/mcp/elicit.rs`: `ask_choice`.
- `src-tauri/src/home_assistant.rs`: `app.json` + keychain + host registration.
- `ui/src/PcFiles.tsx`: consent toggle, address, token, test connection.

## Change recipe
- New tool: schema + defs + gate list + dispatch arm + card-line row; bump `native.len` in `run.rs`.
- New blocked domain: add to `BLOCKED_DOMAINS` and a unit test.
- Physical-access pair: update `home_devices::exposes`, kind map, and literal hard_class tests.

## What breaks it
- Shipping tokens or LAN IPs in the repo or changelog.
- Offering tools when `enabled` is false or the token is missing.
- Dialing without `saved_host` / `with_saved_host` (SSRF).
- Letting MCP/`server__tool` or shell curl bypass the physical-access rail.

## What depends on it
- Chat tool registry; Settings → Your PC → PC helpers; harness rails and UNCOVERABLE_CLASSES.

## Non-obvious
- Token never leaves the keychain into `app.json` or the view payload (`has_token` only).
- Soft CONTROL tools run under Always unattended; PhysicalAccess does not — the ask is tool-internal (`ask_choice`), and `class_of` / routine consent refuse the class so routines never pre-consent.
- `lock.open` asks; `alarm_trigger` is free with a one-tap Silence undo (`apply_silence_undo`).
- Scripts/automations: resolve sequence; ask only if a step is PhysicalAccess or the body is opaque.

## See also
- [desktop-mcp](desktop-mcp.md), [print-alerts](print-alerts.md), [harness](harness.md)
