---
name: creality-tuning
description: "Creality: choose material, nozzle, CFS feed and calibration settings."
---

# Creality material and tuning

1. Use print3d_status for live printer state and CFS slots; identify protocol by port fingerprint, never model name. Verify material, color, nozzle and sufficient remaining grams (including purge). Do not assume a slot from a name or box type.
2. Use the exact Creality machine/process/filament presets. Compare the spool maker's limits and printer capabilities; don't invent temperatures, speed, or compatibility. Change one setting at a time on a small calibration piece, and inspect the result.
3. K2 Plus: calibration ON by default (enableSelfTest: 1). TPU skips calibration automatically (enableSelfTest: 0); this is not permission to feed flexible TPU through a CFS. Verify feed compatibility; use the spool holder when appropriate.
4. Run print3d_preflight on the exact sliced file and printer. Start only on the native one-tap approval. If a wrong CFS slot is observed, the receipt-bound watcher pauses; read status, tell the person and wait. If pause is unconfirmed, do not retry, cancel or resume automatically.

Rails: no heating, movement, material changes or print commands unless the user clearly asks and confirms each physical action. Never auto-retry.
