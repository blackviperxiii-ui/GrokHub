# SPDX-License-Identifier: GPL-3.0-or-later
bl_info = {
    "name": "Nyx Agent Bridge",
    "author": "Nyx Agent",
    "version": (0, 2, 0),
    "blender": (4, 2, 0),
    "location": "View3D > Sidebar > Nyx Agent",
    "description": "Lets Nyx Agent on this computer see the open scene. Does not buy add-ons.",
    "category": "System",
}

import json
from pathlib import Path

import bpy

from . import live
from .status import STATUS_FILE, blender_version_string, cleave_installed, status_payload


def _addon_ids() -> list[str]:
    prefs = getattr(bpy.context, "preferences", None)
    addons = getattr(prefs, "addons", None)
    if addons is None:
        return []
    return [str(item.module) for item in addons]


def write_status() -> Path:
    payload = status_payload(
        blender_version=blender_version_string(tuple(bpy.app.version)),
        bridge="live" if live.running() else "idle",
        cleave_installed=cleave_installed(_addon_ids()),
    )
    folder = Path(bpy.utils.user_resource("CONFIG"))
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / STATUS_FILE
    path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return path


class NYX_PT_agent_bridge(bpy.types.Panel):
    bl_label = "Nyx Agent"
    bl_idname = "NYX_PT_agent_bridge"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "Nyx Agent"

    def draw(self, context):
        layout = self.layout
        version = blender_version_string(tuple(bpy.app.version))
        layout.label(text=f"Blender {version}")
        if live.running():
            layout.label(text="Bridge live")
            layout.label(text="Nyx can run scripts here" if live.scripts_allowed()
                         else "Nyx can look, not change")
            layout.operator("nyx.toggle_scripts", text="Stop letting it run scripts"
                            if live.scripts_allowed() else "Let it run scripts")
            layout.operator("nyx.stop_bridge", text="Stop bridge")
        else:
            layout.label(text="Bridge idle")
            layout.operator("nyx.start_bridge", text="Start bridge")
        if cleave_installed(_addon_ids()):
            layout.label(text="Cleave is installed")
        else:
            layout.label(text="Cleave is not installed")
        layout.label(text="Nyx Agent never buys add-ons")
        layout.operator("nyx.write_bridge_status", text="Refresh status")


class NYX_OT_write_bridge_status(bpy.types.Operator):
    bl_idname = "nyx.write_bridge_status"
    bl_label = "Refresh Nyx Agent bridge status"

    def execute(self, context):
        write_status()
        self.report({"INFO"}, "Wrote Nyx Agent bridge status")
        return {"FINISHED"}


class NYX_OT_start_bridge(bpy.types.Operator):
    bl_idname = "nyx.start_bridge"
    bl_label = "Start the Nyx Agent bridge"
    bl_description = "Let Nyx Agent on this computer look at the open scene until you stop it or quit"

    def execute(self, context):
        try:
            live.start()
        except OSError as err:
            self.report({"ERROR"}, f"The bridge didn't start: {err}")
            return {"CANCELLED"}
        write_status()
        return {"FINISHED"}


class NYX_OT_stop_bridge(bpy.types.Operator):
    bl_idname = "nyx.stop_bridge"
    bl_label = "Stop the Nyx Agent bridge"

    def execute(self, context):
        live.stop()
        write_status()
        return {"FINISHED"}


class NYX_OT_toggle_scripts(bpy.types.Operator):
    bl_idname = "nyx.toggle_scripts"
    bl_label = "Let Nyx Agent run scripts here"
    bl_description = "A script can change this scene and your files. This turns off when the bridge stops"

    def execute(self, context):
        live.allow_scripts(not live.scripts_allowed())
        return {"FINISHED"}


_CLASSES = (
    NYX_OT_write_bridge_status,
    NYX_OT_start_bridge,
    NYX_OT_stop_bridge,
    NYX_OT_toggle_scripts,
    NYX_PT_agent_bridge,
)


def register():
    for cls in _CLASSES:
        bpy.utils.register_class(cls)
    write_status()


def unregister():
    live.stop()
    for cls in reversed(_CLASSES):
        bpy.utils.unregister_class(cls)
