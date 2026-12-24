# Compass: Pulse Weather (forecast and NWS alerts)

## Owns
- Early-AM Open-Meteo forecast and US NWS alerts on Pulse; parse/schedule in `crates/nyx-core/src/pulse_weather.rs`, I/O in `src-tauri/src/pulse_weather.rs`.

## Quick commands
- `GROKHUB_CONFIG=$(mktemp -d) cargo test -p nyx-core pulse_weather --locked -- --test-threads=1`
- `GROKHUB_CONFIG=$(mktemp -d) cargo test --manifest-path src-tauri/Cargo.toml pulse_weather --locked -- --test-threads=1`

## Key files
- `crates/nyx-core/src/pulse_weather.rs`: parsers, `forecast_due`, `reconcile_alerts`, `pin_alerts`.
- `src-tauri/src/pulse_weather.rs`: `app.json` `pulseWeather`, `pulse-weather.json`, guarded GET.
- `src-tauri/src/pulse_feed.rs`: `tick` calls weather before the writer quiet/cadence gate.
- `ui/src/features/pulse-weather/PulseWeather.tsx`: Settings → Pulse → Weather.

## Change recipe
- New field: parse it in core, paint it on the card, pin a literal in the `pulse_weather` tests.
- Keep weather off the writer model path; no summary call.

## What breaks it
- Running weather only when `writer_due` is true: quiet hours would hide the 5:00 AM forecast and warnings.
- Sharing source name `NWS` without `pin_alerts`: `TODAY_PER_SOURCE` would drop extra alerts.

## What depends on it
- Pulse Feed cards in `updates.json`; Settings commands `get_pulse_weather` and friends.
- Offline guard row for `src-tauri/src/pulse_weather.rs`.

## Non-obvious
- No clock yet: wait; do not treat UTC as local 5:00 AM.
- Warnings and watches bypass quiet hours; advisories stay `held` until quiet ends.
- Location: active Personal location, else saved place, else profile query, else one IP lookup; never a hardcoded city.

## See also
- [pulse-auto](pulse-auto.md), [print-alerts](print-alerts.md)
