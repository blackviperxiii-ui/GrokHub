# Compass: Creality printers and the print3d tools

## Owns
- `crates/nyx-core/src/creality/`: which protocol a printer speaks (`probe`), its status and CFS (`snapshot`), the checks before a print (`preflight`), and every command to a printer (`start`, `act`).
- `crates/nyx-agent/src/tools/print3d.rs`: the `print3d` toolset and the card each physical step waits on.
- `crates/nyx-core/src/print_ledger.rs`: spools, resin and counted prints in `print-lab-filament.json`. The Filament Ledger tab and the `print3d_ledger_read`, `print3d_ledger_write` and `print3d_history` tools share it.

## Quick commands
- `cargo test -p nyx-core --lib creality --locked`
- `cargo test -p nyx-core --lib print_ledger --locked`
- `cargo test -p nyx-agent --lib print3d --locked`
- `cargo test --manifest-path src-tauri/Cargo.toml --lib print_lab::ledger --locked`

## Key files
- `crates/nyx-core/src/creality/router.rs`: the ports asked, in order, and `Fingerprint`.
- `crates/nyx-core/src/creality/control.rs`: `UserTap`, `ActionPermit`, `StartPermit`, `watch_slots`. `ControlDraft` prepares the single-use approval cards in `src-tauri/src/printer_controls/mod.rs` for `ui/src/features/print-lab/PrinterControls.tsx`.
- `crates/nyx-core/src/creality/preflight.rs`: `Check`, `Receipt`, `SelfTest`. `HalotDraft` checks one approved resin action over `crates/nyx-core/src/creality/halot.rs`; `src-tauri/src/halot/mod.rs` holds its cards for `ui/src/features/print-lab/HalotTab.tsx`. `crates/nyx-core/src/creality/http.rs`: `camera_offer` exchanges base64 SDP with the K2 Plus camera on port 8000. `src-tauri/src/print_lab/camera.rs` keeps the latest JPEG snapshot's metadata for `print_lab_context`; `ui/src/features/print-lab/CameraFeed.tsx` shows the live feed or the job thumbnail.
- `crates/nyx-core/src/creality/cfs.rs`: CFS slots. `MaterialDraft` and `modify_material` in `crates/nyx-core/src/creality/control.rs` edit non-RFID spools after one approval; `src-tauri/src/cfs_tray/mod.rs` holds the approval cards for `ui/src/features/print-lab/CfsTray.tsx`. `suggest_cfs_mapping` in `preflight.rs` and `verify_box_map` in `control.rs` back `src-tauri/src/print_lab/send.rs` and `ui/src/features/print-lab/SendPanel.tsx`. Rescanning from the app (`refreshBox`) remains experimental and disabled.
- `crates/nyx-core/src/creality/history.rs`: `printer_log` reads past prints from Moonraker (`/server/history`) or Creality OS (`:9999` `reqHistory`) into one `PastJob`; `copy_job_file` fetches the G-code one ran.
- `src-tauri/src/print_lab/ledger.rs`: the tab's commands, and `saw`, which counts a print soon after a status read shows it ended. `ui/src/features/print-lab/FilamentTab.tsx`, `LedgerForms.tsx` and `PrintHistory.tsx` draw it.
- `crates/nyx-agent/src/gate.rs`: `is_physical` refuses these tools with nobody here.

## Change recipe
- New printer protocol: a `Bucket`, a probe that proves the protocol, then a fake in `crates/nyx-core/src/creality/fake.rs`.
- New command: an `Action`, its rule in `allowed`, and its card text in `print3d.rs`. New tool that acts: add it to `PHYSICAL`.

## What breaks it
- Picking a protocol by model name: an Ender-3 V3 SE is Marlin and a V3 KE is Creality OS.
- Retrying a command. `ControlError::Unknown` means it may have run.
- Counting a print by anything but its `PastJob` key. The printer lists every print again on each read, so `sync` has to land on the same grams.
- Sending an empty `colorMatch` list, or `multiColorPrint` less than 1.5 s after it (`match_to_start`).

## What depends on it
- `offline_guard` and `egress_coverage` count its connections. Printers saved for print alerts join its fleet (`FLEET_FILE`).

## Non-obvious
- A permit is spent by value and a `Receipt` starts one print. The printer is probed and read again right before each command.
- `watch_slots` is the one command with no tap of its own: it can only pause, and only a print the person started.
- A print counts by itself only when one spool fits its material and color, and only when it ended after that spool was weighed (`since`) and put on that printer (`placed`). Otherwise the person picks the spool. `Job::ended_before` trusts what this computer saw over the printer's clock.
- An RFID percent never changes a weight. The tab shows both and offers to use the tag's.
- Creality OS gives no reason for a failed print and no way to download its G-code, so a cause comes from the fault seen on the status read, and Clone needs Moonraker.
- Opening a USB port can restart an older board, so nothing opens one before a person presses Connect.
## See also
- [print-alerts](print-alerts.md), [harness](harness.md), [nyx-agent](nyx-agent.md)
