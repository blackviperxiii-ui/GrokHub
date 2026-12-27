# Nyx Agent and Blender

Everything in this folder is Python that Blender runs, under GPL-3.0-or-later like Blender itself. Nyx Agent always starts Blender as a separate program and never links to it.

- `headless/`: the app's own two scripts, `inspect.py` and `preview.py`. Nyx Agent runs them in a Blender with no window. They need no install.
- `nyx_agent_bridge/`: the add-on, for work in the Blender you have open. It is optional.

## Install the add-on

Ask Nyx Agent to add its bridge to Blender, or do it by hand in Blender 4.2 through 5.2:

```sh
cd addons/blender/nyx_agent_bridge
blender --command extension build --output-dir /tmp
blender --command extension install-file /tmp/nyx_agent_bridge-0.2.0.zip --repo user_default --enable
```

## What it does

The add-on draws a **Nyx Agent** sidebar in the 3D View (press N). It shows the running Blender version, whether the live bridge is on, and whether Cleave is already installed.

- **Start bridge** lets Nyx Agent on this computer look at the open scene until you press **Stop bridge** or quit Blender.
- **Let it run scripts** lets it change the scene too. It turns off whenever the bridge stops. **Edit > Undo** takes a script's change back.
- **Refresh status** writes `nyx_agent_bridge_status.json` in Blender's user config folder.

The bridge listens on 127.0.0.1 only. Each start picks a new port and a new secret and writes them to `nyx_agent_bridge_session.json` in Blender's user config folder. A request without the secret gets no answer.

Nyx Agent never buys Cleave or any other add-on. The panel only reports what is already on the computer.

## What the app's pages read

Fleet's **Detected tools** card calls `blender_status`:

```json
{ "found": true, "version": "5.2.6", "bridge": "live", "cleaveInstalled": false }
```

Print Lab calls `print_lab_blender_previews` and gets the newest Workbench or Cycles preview as `{ "shots": [{ "kind", "name", "mime", "bytesBase64" }] }`. The pictures are in `blender/previews/` under the app's config folder.
