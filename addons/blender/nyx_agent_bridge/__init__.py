bl_info = {
    "name": "Nyx Agent Bridge",
    "author": "Nyx Agent",
    "version": (0, 1, 0),
    "blender": (4, 2, 0),
    "location": "View3D > Sidebar > Nyx Agent",
    "description": "Shows Nyx Agent bridge status. Does not buy add-ons.",
    "category": "System",
}

import json
from pathlib import Path

import bpy

from .status import STATUS_FILE, blender_version_string, cleave_installed, status_payload

_BRIDGE = "idle"


def _addon_ids() -> list[str]:
    prefs = getattr(bpy.context, "preferences", None)
    addons = getattr(prefs, "addons", None)
    if addons is None:
        return []
    return [str(item.module) for item in addons]


def write_status() -> Path:
    payload = status_payload(
        blender_version=blender_version_string(tuple(bpy.app.version)),
        bridge=_BRIDGE,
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
        layout.label(text="Bridge live" if _BRIDGE == "live" else "Bridge idle")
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


_CLASSES = (NYX_OT_write_bridge_status, NYX_PT_agent_bridge)


def register():
    for cls in _CLASSES:
        bpy.utils.register_class(cls)
    write_status()


def unregister():
    for cls in reversed(_CLASSES):
        bpy.utils.unregister_class(cls)
