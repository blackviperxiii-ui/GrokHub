---
name: print-lab
description: "Print Lab: prepare, inspect, stage, and supervise a 3D print safely."
---

# Print Lab

1. print3d_printers, print3d_status; identify by live port fingerprint. Never open USB before explicit Connect.
2. print_lab_models, print3d_inspect, print3d_profiles: check units, bounds, orientation, nozzle, supports, presets, preview. Classify: decorative=detail, functional=strength, articulated=both. Supports/brim: load blender-splitting. Repeats: print3d_history, then print3d_ledger_write: clone_slice.
   Settings: print3d_tune read, then apply a goal or single settings, each with a plain why. The person's own values stay unless they ask. Relay warnings.
   print3d_repair and print3d_slice save copies; keep originals. Report name, time, filament grams.
3. Confirm material/color/slot and grams with purge; print3d_ledger_read beats RFID estimates. Non-RFID needs explicit OK and manual type/color. Loaded but unread: ask for rescan, re-read, not empty. Check actual CFS mapping, not just T0.
4. print3d_upload reviewed G-code only on request. print3d_preflight that printer/file: idle, clear plate, verified mapping. print3d_start needs native one-tap approval for that print; changes need fresh preflight. Never simulate a tap or bypass via shell/G-code.
5. Read status. Never auto-retry uncertain or failed commands. Wrong slot: receipt-bound watcher pauses; report, wait, no auto-cancel/resume.

Rails: no physical actions or uploads unless the user clearly asks; every physical command needs its own approval card.
