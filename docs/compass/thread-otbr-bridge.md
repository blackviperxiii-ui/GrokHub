# Compass: Thread OTBR and Matter bridge (Order 0.147)

## Owns
- USB RCP filtering, HDLC/Spinel probe, and per-OS OTBR path (`crates/nyx-core/src/thread_otbr.rs`).
- Optional Matter bridge settings, default filter, and QR SVG (`crates/nyx-core/src/matter_bridge.rs`).
- Direct backend forwarding for bridge commands (`crates/nyx-agent/src/matter/bridge.rs`).

## Quick commands
- `cargo test -p nyx-core --locked --lib thread_otbr`
- `cargo test -p nyx-core --locked --lib matter_bridge`
- `cd ui && npm.cmd test -- --run src/features/hub-mode`

## Key files
- `crates/nyx-core/src/thread_otbr.rs` (`classify_usb_candidate`, `classify_probe_bytes`, `generate_defaults_file`).
- `crates/nyx-core/src/matter_bridge.rs` (`offered_by_default`, `BRIDGE_CERTIFICATION_STATUS`).
- `crates/nyx-agent/src/matter/bridge.rs` (`forward_command`, `map_ha_command`).

## Change recipe
- New RCP dongle: add its VID/PID and product pattern in `classify_usb_candidate`.
- New bridged device type: extend bridge endpoint types and `map_ha_command`.

## What breaks it
- Starting OTBR when a `_meshcop._udp` border router already exists on the LAN.
- Offering locks, garage/gate/door covers, or alarms by default on the bridge.
- Running `elicit` or `hard_class` on commands arriving from Apple Home or Google Home.

## What depends on it
- [hub-mode](hub-mode.md) (`usb_rcp_scan` and Settings Hub mode panels).

## Non-obvious
- `10C4:EA60` matches ZBT-1/SkyConnect only, never generic CP2102 bridges.
- Bridge is uncertified (matter.js); Apple Home / Google Home may warn or refuse.

## See also
- [hub-mode](hub-mode.md), [home-lan](home-lan.md), [matter-sidecar](matter-sidecar.md)
