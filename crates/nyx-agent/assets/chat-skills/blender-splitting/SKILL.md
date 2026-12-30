---
name: blender-splitting
description: "Blender and Cleave: inspect, preview, repair and split oversized models."
---

# Blender and splitting

1. Use blender_inspect_scene for units, bounds, mesh closure and materials; blender_render_preview for four views. Preserve originals/paint. Requested headless edits on copies; verify outputs and exit code; live scripts only with bridge and script permission.
2. Split oversized: designer pre-split, Orca export, manifold plane split with connectors, EasySlice Print if available, then Cleave as GUI co-pilot only. Headless Cleave API unverified; never invent it. Never buy it or install silently.
3. Verify actual build volume, connector clearance, orientation, watertight mesh, materials/paint and joins. Report lost paint. If missing tool, report and offer manual workflow.
4. Review sliced preview: easy-release PLA supports top Z 0.25 mm (round up to layer multiple), XY 0.4 mm, 2 top interface layers, spacing 0.5 mm. Flat undersides: Tree Hybrid/Normal, 3 interface layers, spacing 0.2-0.3 mm. Brim off on stable PLA; tall/narrow or ABS/ASA: ears/outer-only gap 0.1-0.15 mm. Skirt one loop >=3 mm away, none with brim; recheck imported presets.
5. Split/preview never starts print; follow Print Lab preflight and native one-tap approval.

Rails: no live scene edits, installs, spending or sending files unless the user clearly asks.
