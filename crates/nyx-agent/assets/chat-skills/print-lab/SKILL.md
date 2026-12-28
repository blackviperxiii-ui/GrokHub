---
name: print-lab
description: "Print Lab: prepare, inspect, stage, and supervise a 3D print safely."
---

# Print Lab

1. Use print3d_printers and print3d_status; identify via live port fingerprint. Never open USB before explicit Connect.
2. Classify decorative (detail), functional (strength), articulated (both). Check units, bounds, orientation, nozzle, supports, exact presets and preview; preserve originals. For support/brim guidance load blender-splitting. Clone known-good slices for repeats; don't guess settings.
   Use print_lab_models to find models and split parts, print3d_inspect to check a mesh against the build volume, and print3d_profiles to choose compatible presets. print3d_repair and print3d_slice save new copies in Print Lab; report the saved name, and for slices the estimated time and filament grams.
3. Confirm material/color/slot and enough grams including purge; reconciled ledger beats RFID percentage estimates. Non-RFID needs explicit OK and manual type/color; if loaded but unread, ask for rescan then re-read, not an empty-slot assumption. Check actual CFS mapping, not just T0.
4. Stage reviewed G-code via print3d_upload only on request. Run print3d_preflight for exact printer/file, idle, clear plate and verified mapping. print3d_start needs native one-tap approval for that print; changed checks require fresh preflight. Never simulate a tap or bypass via shell/G-code.
5. Read status. Never auto-retry uncertain or failed commands. Wrong slot: receipt-bound watcher pauses; report and wait, no auto-cancel/resume.

Rails: no physical actions or uploads unless the user clearly asks; every physical command needs its own approval card.
