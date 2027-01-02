# Compass: Hub mode and background service (Order 0.146)

## Owns
- Auto-detect join vs primary from a LAN scan; exact PC-on notice; hub settings.
- Settings panel that offers the existing `--automations` login service.
- Literal acceptance: unattended `home_disarm`, notice string, join/primary offer.

## Quick commands
- `cargo test -p nyx-core --locked --lib hub_mode`
- `cargo test -p nyx-agent --locked --lib home_disarm_unattended`
- `cd ui && npm test -- --run src/features/hub-mode`

## Key files
- `crates/nyx-core/src/hub_mode.rs` (`HUB_NOTICE`, `HUB_NOTICE_NO_MATTER`, `default_offer`).
- `crates/nyx-agent/src/tools/home_assistant.rs` (unattended disarm).
- `docs/research/smart-home-scout.md` section 7 and step 12.

## Change recipe
- Notice copy: edit `HUB_NOTICE` and the literal test in one place.
- New detect finding: extend the shell hub_mode view and the Settings panel.

## What breaks it
- Editing `tauri.conf.json` sidecars for this card (leave for path-fix work).
- Auto-running PhysicalAccess under `--automations` when unattended.

## What depends on it
- OTBR opt-in and Matter bridge cards (later Orders).

## Non-obvious
- USB RCP list is empty until the OTBR card; detect still shows LAN findings.
- Login service is the same Automations login install path (`--automations`).

## See also
- [home-lan](home-lan.md), [matter-backend](matter-backend.md), [home-assistant](home-assistant.md)
