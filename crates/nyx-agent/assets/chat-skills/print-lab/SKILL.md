---
name: print-lab
description: "Print Lab: safely prepare and run 3D prints."
---
1. print3d_printers/print3d_status: identify by live port fingerprint. Never open USB before explicit Connect.
2. Decorative=detail, functional=strength, articulated=both. Preserve originals. Check units/bounds/orientation, nozzle, supports, exact presets, preview. Support/brim: load blender-splitting. Reuse known-good slices; never guess settings. print_lab_models: find models/split parts; print3d_inspect: mesh vs build volume; print3d_profiles: compatible presets. print3d_repair/print3d_slice save new Print Lab copies; report name, slice time/filament grams.
3. Confirm material/color/slot, enough grams incl. purge; reconciled ledger overrides RFID %. Non-RFID: explicit OK + manual type/color. Loaded but unread: rescan, re-read; don't assume empty. Verify actual CFS mapping (not just T0).
4. print3d_upload reviewed G-code only on request. print3d_preflight: exact printer/file, idle, clear plate, verified mapping. print3d_start: native one-tap approval per print; changed checks: new preflight. Never simulate a tap or bypass via shell/G-code.
5. Read status. Never auto-retry failed/uncertain commands. Wrong slot: receipt-bound watcher pauses; report, wait; no auto-cancel/resume.

Rails: no physical actions/uploads unless the user clearly asks; each physical command needs its own approval card.
