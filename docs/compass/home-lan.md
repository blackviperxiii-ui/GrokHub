# Compass: Matter / Thread LAN scan (Order 0.143)

## Owns
- Read-only mDNS browse for `_matter._tcp`, `_matterc._udp`, `_meshcop._udp` via `mdns-sd`.
- Thread reachability doctor: OMR route check plus Linux `accept_ra` / `accept_ra_rt_info_max_plen` findings.
- Pure parsers and fixture tests in `crates/nyx-core/src/home_lan.rs`. Never publishes; never writes sysctls.

## Quick commands
- `cargo test -p nyx-core --locked home_lan`
- `cargo clippy -p nyx-core --locked --all-targets -- -D warnings`

## Key files
- `crates/nyx-core/src/home_lan.rs`: parse, group, diagnose, `scan`.
- `crates/nyx-core/src/lib.rs`: `pub mod home_lan`.
- `docs/research/smart-home-scout.md`: scout §§3–4 and §10 steps 6–7.

## Change recipe
- New TXT key or finding: extend the pure parser/doctor and add a literal fixture test.
- Live browse change: keep `scan` register-free; widen only through `mdns-sd` browse APIs.

## What breaks it
- Calling `ServiceDaemon::register` (publishes; forbidden here).
- Writing sysctls or routes from the doctor.
- Skipping `offline_guard` if a new raw `UdpSocket::bind` lands in this file.

## What depends on it
- Matter controller sidecar lazy-download trigger ([matter-sidecar](matter-sidecar.md)).
- Future Home / Matter UI and commissioning flows.

## Non-obvious
- Acceptance is fixture-only; CI must not require a live LAN.
- Two Meshcop ads with the same `xp` become one `ThreadNetwork`.

## See also
- [home-assistant](home-assistant.md), [nyx-core](nyx-core.md)
