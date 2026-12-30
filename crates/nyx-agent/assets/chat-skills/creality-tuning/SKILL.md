---
name: creality-tuning
description: "Creality: choose material, nozzle, CFS feed and calibration settings."
---

# Creality material and tuning

Use print3d_status; verify slots/fingerprint, presets/spool limits. Normal Hyper PLA, not Hyper PLA RFID (50 mm/s cap). TPU: compatible external feed, never CFS.

K2 Plus WS: calibration ON (enableSelfTest: 1); TPU OFF (enableSelfTest: 0), or explicit skip to preserve measured PA. Enable saved PA in preset. Moonraker-only start has no calibration flag; don't promise firmware behavior. Change one setting at a time.

Stardust Pink (Hyper Stardust PLA): filigree v2 stringed at 220 C/0.8 mm retraction; v3 215 C/1.0 mm is unverified. Dry spool first; avoid crossing walls. No lighter/flame on PLA; use tweezers/cutters or gentle air.

Waste: prime tower on, flush into supports/opaque infill, long retract on cut if supported, match colors, fewer color changes.

K2 fault hints: FR2833 feed, FR2832 retract, FR2839 runout, FS2843 unread RFID; 2784/2788/2789 check extrusion; CA2720/CA2721 belt tension. CM2784 = communication; verify conflicts in firmware docs. Unknown keys: raw text, never guess. On a wrong CFS slot: receipt-bound pause; read status, wait; no auto-cancel/resume. Start only after exact print3d_preflight and native one-tap approval.

Rails: no physical commands unless the user clearly asks and approves each; never auto-retry.
