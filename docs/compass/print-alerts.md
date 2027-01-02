# Compass: print finished/failed alerts (card 60)

## Owns
- Opt-in LAN discovery and read-only polling of Moonraker/Klipper and OctoPrint printers; Pulse + OS notify on finish, fail, pause, or filament runout; optional camera snapshot; pause/cancel/resume gated by the hard approval card.
- Pure parsers and transition rules in `crates/nyx-core/src/print_alerts.rs`; cabin I/O in `print_alerts_ui.rs`.

## Quick commands
- `cargo test -p nyx-core print_alerts --locked -- --test-threads=1`

## Key files
- `crates/nyx-core/src/print_alerts.rs`: parse, `observe`, `alert_card`, control paths.
- `crates/nyx-core/src/print_alerts/vision.rs`: opt-in local vision failure guard. `probe_detector` checks loopback on turn-on; after 30 warm-up frames it serves JPEGs to a separate Obico detector (AGPL-3.0), with an optional local vision-model second opinion. Two consecutive flagged frames raise an alert. `src-tauri/src/print_lab/vision.rs` sessions drive `ui/src/features/print-lab/VisionGuard.tsx`; pause stays one click.
- `src-tauri/src/print_lab/fleet_watch.rs`: alerts for printers saved in Print Lab, governed by the "Print Lab alerts" switch; skips printers the PC helpers watch.
- `crates/nyx-core/src/pulse.rs`: alert cards land in the Pulse feed.
- `crates/nyx-core/src/update_feed.rs`: feed wiring that names print alerts.

## Change recipe
- New printer API: add a pure parse fn + fixture test, then a cabin fetch branch.
- Controls always `requires_approval`; park `CONTROL_TOOL` before any POST.

## What breaks it
- Shipping host IPs or API keys in the repo or changelog.
- Calling poll/discover when `print_alerts.enabled` is false (the fleet watch follows its own switch).
- Raising `mod.rs` past the ci-guards budget — keep Housekeep in tick_housekeep.

## What depends on it
- Pulse Feed via post_feed_card; Settings → Pulse; hard park Approve runs execute_print_control.

## Non-obvious
- First sample never alerts (missed mid-print); cooldown is `ALERT_COOLDOWN_MS`.
- Discovery probes localhost plus a capped /24 slice (not a full subnet storm).

## See also
- [nudge-watchers](nudge-watchers.md), [harness](harness.md), [heartbeat](heartbeat.md)
