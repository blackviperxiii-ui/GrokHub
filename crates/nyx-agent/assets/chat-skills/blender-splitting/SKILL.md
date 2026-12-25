---
name: blender-splitting
description: "Blender and Cleave: inspect, preview, repair and split oversized models."
---

# Blender and splitting

1. Use blender_inspect_scene to check availability, units, bounds, materials, closed meshes and objects; blender_render_preview for four views. Keep originals and preserve paint/material intent.
2. Work on copies with the headless Blender tool, only for requested edits; verify its exit code and output. Use live mode only when the person started the bridge and allowed scripts. Don't claim an export or render succeeded from intent alone.
3. For an oversized part, use the Print Lab split workflow: designer pre-split first, Orca export, manifold plane split with connectors, EasySlice Print if available, then Cleave as GUI co-pilot only. Cleave's headless API is unverified. Never buy it, install it silently or invent an API.
4. Verify each output fits the selected printer's actual build volume, connector clearance, orientation, watertight mesh, materials and preview. Report changed or stripped paint and inspect the joins before slicing. If a tool is missing, say so and offer the manual workflow.
5. Split/preview does not print; follow Print Lab pre-flight and one-tap approval for any start.

Rails: do not edit live scenes, install tools, spend or send files unless the user clearly asks.
