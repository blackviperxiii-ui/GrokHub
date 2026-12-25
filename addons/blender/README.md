# Nyx Agent Bridge for Blender

Nyx Agent ships this add-on under `addons/blender/nyx_agent_bridge/`. Install it in Blender 4.2 through 5.2 with **Edit → Preferences → Add-ons**, or with:

```sh
blender --command extension install-file addons/blender/nyx_agent_bridge --repo user_default --enable
```

Copy the folder by hand into Blender's extensions or add-ons directory when you install without the app.

## What it does

The add-on draws a **Nyx Agent** sidebar in the 3D View. It shows the running Blender version, whether the live bridge is idle or connected, and whether Cleave is already installed. **Refresh status** writes `nyx_agent_bridge_status.json` in Blender's user config folder.

Nyx Agent never buys Cleave or any other add-on. The panel only reports what is already on the computer.

The live socket or MCP bridge is owned by the Blender runner. Until that runner is present, the panel reports **Bridge idle**.

## Status shape

```json
{
  "found": true,
  "addon": "nyx_agent_bridge",
  "version": "4.2.3",
  "bridge": "idle",
  "cleaveInstalled": false
}
```

The Fleet **Detected tools** card reads `blender_status` when the runner is on the build, and otherwise shows that Blender is not installed. Print Lab reads `print_lab_blender_previews` for Workbench, Cycles, split, and connector images.
