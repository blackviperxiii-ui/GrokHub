---
name: print-lab
description: "Print Lab: prepare, inspect, stage, and supervise a 3D print safely."
---

# Print Lab

1. Identify the saved printer with print3d_printers, then print3d_status. Use the live port/protocol fingerprint, not the model name. Do not open USB until the person explicitly connects it.
2. Inspect the model, dimensions, units, orientation, build volume, supports and materials. Resolve the exact printer/nozzle/process/filament in the slicer. Preserve the original; report uncertain or missing presets. Review the sliced file and preview, not a guess.
3. Staging is not starting. Only with the person's request, use print3d_upload for the reviewed .gcode. Run print3d_preflight for that exact printer and uploaded file: idle, slots, material, enough filament, and remaining confirmations.
4. On passed pre-flight, print3d_start needs the native one-tap approval for that one print. Never simulate a tap or bypass it with shell/G-code. If the file, printer, or checks change, get a fresh pre-flight.
5. Use status to verify progress. Never auto-retry an uncertain or failed start/control command. Report what is known; wait for the person.

Rails: no physical actions or uploads unless the user clearly asks; every physical command needs its own approval card.
