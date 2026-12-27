"""Bridge status payload written for the Nyx Agent app. No bpy import."""

from __future__ import annotations

ADDON_ID = "nyx_agent_bridge"
STATUS_FILE = "nyx_agent_bridge_status.json"


def blender_version_string(version: tuple[int, ...]) -> str:
    major = version[0] if len(version) > 0 else 0
    minor = version[1] if len(version) > 1 else 0
    patch = version[2] if len(version) > 2 else 0
    return f"{major}.{minor}.{patch}"


def status_payload(
    *,
    blender_version: str,
    bridge: str,
    cleave_installed: bool,
) -> dict[str, object]:
    return {
        "found": True,
        "addon": ADDON_ID,
        "version": blender_version,
        "bridge": "live" if bridge == "live" else "idle",
        "cleaveInstalled": bool(cleave_installed),
    }


def cleave_installed(addon_ids: list[str]) -> bool:
    return any("cleave" in addon_id.lower() for addon_id in addon_ids)
