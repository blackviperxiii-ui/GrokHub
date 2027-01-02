# Compass: Creality printers and the print3d tools

## Owns
- `crates/nyx-core/src/creality/`: which protocol a printer speaks (`probe`), its status and CFS (`snapshot`), the checks before a print (`preflight`), and every command to a printer (`start`, `act`).
- `crates/nyx-agent/src/tools/print3d.rs`: the `print3d` toolset and the card each physical step waits on.

## Quick commands
- `cargo test -p nyx-core --lib creality --locked`
- `cargo test -p nyx-agent --lib print3d --locked`

## Key files
- `crates/nyx-core/src/creality/router.rs`: the ports asked, in order, and `Fingerprint`.
- `crates/nyx-core/src/creality/control.rs`: `UserTap`, `ActionPermit`, `StartPermit`, `watch_slots`. `ControlDraft` prepares the single-use cards in `src-tauri/src/printer_controls/mod.rs`: `tier` 1 runs on the click, `tier` 2 (cancel, exclude object) asks first. `ui/src/features/print-lab/usePrinterControl.ts` sends them.
- `crates/nyx-core/src/creality/preflight.rs`: `Check`, `Receipt`, `SelfTest`. `HalotDraft` checks one approved resin action over `crates/nyx-core/src/creality/halot.rs`; `src-tauri/src/halot/mod.rs` holds its cards for `ui/src/features/print-lab/HalotTab.tsx`. `crates/nyx-core/src/creality/http.rs`: `camera_offer` exchanges base64 SDP with the K2 Plus camera on port 8000. `src-tauri/src/print_lab/camera.rs` keeps the latest JPEG snapshot's metadata for `print_lab_context`; `ui/src/features/print-lab/CameraFeed.tsx` shows the live feed or the job thumbnail.
- `crates/nyx-core/src/creality/cfs.rs`: CFS slots. `MaterialDraft` and `modify_material` in `crates/nyx-core/src/creality/control.rs` edit non-RFID spools; `src-tauri/src/cfs_tray/mod.rs` sends one edit when the form in `ui/src/features/print-lab/CfsTray.tsx` is saved. `suggest_cfs_mapping` in `preflight.rs` and `verify_box_map` in `control.rs` back `src-tauri/src/print_lab/send.rs` and `ui/src/features/print-lab/SendPanel.tsx`. Rescanning from the app (`refreshBox`) remains experimental and disabled.
- `crates/nyx-agent/src/gate.rs`: `is_physical` refuses these tools with nobody here.

## Change recipe
- New printer protocol: a `Bucket`, a probe that proves the protocol, then a fake in `crates/nyx-core/src/creality/fake.rs`.
- New command: an `Action`, its rule in `allowed`, and its card text in `print3d.rs`. New tool that acts: add it to `PHYSICAL`.

## What breaks it
- Picking a protocol by model name: an Ender-3 V3 SE is Marlin and a V3 KE is Creality OS.
- Retrying a command. `ControlError::Unknown` means it may have run.
- Sending an empty `colorMatch` list, or `multiColorPrint` less than 1.5 s after it (`match_to_start`).

## What depends on it
- `offline_guard` and `egress_coverage` count its connections. Printers saved for print alerts join its fleet (`FLEET_FILE`).

## Non-obvious
- A permit is spent by value and a `Receipt` starts one print. The printer is probed and read again right before each command.
- `watch_slots` is the one command with no tap of its own: it can only pause, and only a print the person started.
- Opening a USB port can restart an older board, so nothing opens one before a person presses Connect.
- `MODEL_CODES` in `router.rs` maps firmware codes such as `F008` to catalog models. `ProfileRegistry::model_of` matches whole names only.
## See also
- [print-ledger](print-ledger.md), [print-alerts](print-alerts.md), [harness](harness.md), [nyx-agent](nyx-agent.md)
