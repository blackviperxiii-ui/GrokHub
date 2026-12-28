# Compass: filament ledger and print history

## Owns
- `crates/nyx-core/src/print_ledger.rs`: spools, resin and counted prints in `print-lab-filament.json`. The Filament Ledger tab and the `print3d_ledger_read`, `print3d_ledger_write` and `print3d_history` tools share it.
- `crates/nyx-core/src/creality/history.rs`: `printer_log` reads past prints from Moonraker (`/server/history`) or Creality OS (`:9999` `reqHistory`) into one `PastJob`; `copy_job_file` fetches the G-code one ran.

## Quick commands
- `cargo test -p nyx-core --lib print_ledger --locked`
- `cargo test -p nyx-agent --lib print3d --locked`
- `cargo test --manifest-path src-tauri/Cargo.toml --lib print_lab::ledger --locked`

## Key files
- `src-tauri/src/print_lab/ledger.rs`: the tab's commands, and `saw`, which counts a print soon after a status read shows it ended.
- `crates/nyx-agent/src/tools/print3d_ledger.rs`: the three chat tools. Text from a printer goes to the model fenced.
- `ui/src/features/print-lab/FilamentTab.tsx`, `LedgerForms.tsx` and `PrintHistory.tsx` draw the tab. `SlicerTab.tsx` opens and sends a cloned slice.

## Change recipe
- New printer history: fill a `PastJob` in `history.rs` with a key that stays the same on every read, then add it to `crates/nyx-core/src/creality/fake.rs`.

## What breaks it
- Counting a print by anything but its `PastJob` key. The printer lists every print again on each read, so `sync` has to land on the same grams.

## What depends on it
- The Printers tab's status reads call `saw`. The Slicer tab and `src-tauri/src/print_lab/send.rs` read the cloned slices in `KNOWN_GOOD_DIR`.

## Non-obvious
- A print counts by itself only when one spool fits its material and color, and only when it ended after that spool was weighed (`since`) and put on that printer (`placed`). Otherwise the person picks the spool. `Job::ended_before` trusts what this computer saw over the printer's clock.
- An RFID percent never changes a weight. The tab shows both and offers to use the tag's.
- Creality OS gives no reason for a failed print and no way to download its G-code, so a cause comes from the fault seen on the status read, and Clone needs Moonraker.
## See also
- [creality](creality.md), [print3d](print3d.md), [print-alerts](print-alerts.md)
