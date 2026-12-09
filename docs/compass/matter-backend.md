# Compass: Matter backend and Add a device (Order 0.145)

## Owns
- `Backend::Matter` routing in named home tools (`home_unlock`, set power, …).
- Pairing-code normalize, `fabric_slots_full`, Action→cluster map in `home_devices.rs`.
- Add a device UI (scan + join / new) under PC helpers.

## Quick commands
- `cargo test -p nyx-core --locked --lib home_devices`
- `cargo test -p nyx-agent --locked --lib home_matter`
- `cd ui && npx vitest run src/features/home-matter`

## Key files
- `crates/nyx-agent/src/tools/home_matter.rs`
- `crates/nyx-agent/src/tools/home_assistant.rs`
- `crates/nyx-core/src/home_devices.rs`
- `crates/nyx-agent/src/tools/home_device_change.rs`

## Change recipe
- New Matter action: extend `matter_invoke` + home_matter::run + a literal FakeMatter test.
- New commission error: map in `commission_error_key` and the sidecar catch.

## What breaks it
- Sending `matter:` ids through the Home Assistant host.
- Undo ledger ids with raw colons (must sanitize to underscores).

## What depends on it
- Hub mode, OTBR, and Matter bridge cards (later Orders).

## Non-obvious
- PhysicalAccess ask is shared `ask_physical`; unattended refuses with no invoke.
- Door Lock: every command other than LockDoor is unlock-class at the tools layer.

## See also
- [matter-sidecar](matter-sidecar.md), [home-assistant](home-assistant.md), [home-lan](home-lan.md)
