# SPDX-License-Identifier: GPL-3.0-or-later
"""What the live bridge does in Blender. Off until a person starts it.

Whether scripts may run is kept here, not in a Blender property: Blender saves
properties into .blend files, so a downloaded file could switch it on.
"""

import atexit
import contextlib
import io
import sys
import traceback

import bpy

from . import scene
from .server import Bridge

PUMP_SECONDS = 0.1
MAX_OUTPUT = 256 * 1024
# The exit code the headless runner gives a script that raised.
PYTHON_ERROR_EXIT = 97

_bridge = None
_scripts = False


def running():
    return _bridge is not None and _bridge.running


def scripts_allowed():
    return running() and _scripts


def allow_scripts(on):
    global _scripts
    _scripts = bool(on)


def start():
    global _bridge
    if running():
        return
    allow_scripts(False)
    version = bpy.app.version_string
    bridge = Bridge(
        bpy.utils.user_resource("CONFIG", create=True),
        lambda: {"blender": version, "scripts": scripts_allowed()},
        _work,
    )
    bridge.start()
    _bridge = bridge
    # Quitting Blender doesn't unregister add-ons, so the session file goes here.
    atexit.register(bridge.stop)
    if not bpy.app.timers.is_registered(_pump):
        bpy.app.timers.register(_pump, persistent=True)


def stop():
    global _bridge
    bridge, _bridge = _bridge, None
    allow_scripts(False)
    if bridge is not None:
        atexit.unregister(bridge.stop)
        bridge.stop()
    if bpy.app.timers.is_registered(_pump):
        bpy.app.timers.unregister(_pump)


def _pump():
    if not running():
        return None
    _bridge.pump()
    return PUMP_SECONDS if running() else None


def _work(ask):
    if ask.get("op") == "inspect":
        return {"ok": True, "scene": scene.summary(), "unsaved": bool(bpy.data.is_dirty)}
    if ask.get("op") == "run":
        if not scripts_allowed():
            return {
                "ok": False,
                "error": "Scripts are off in this Blender. The person can press "
                "\"Let it run scripts\" in the Nyx Agent sidebar.",
            }
        return _run(str(ask.get("script", "")), [str(a) for a in ask.get("args") or []])
    return {"ok": False, "error": "The bridge doesn't know that request."}


def _in_window():
    """A timer has no window of its own, and most operators need one."""
    windows = bpy.context.window_manager.windows
    if not windows:
        return contextlib.nullcontext()
    return bpy.context.temp_override(window=windows[0])


def _undo_step(message):
    try:
        with _in_window():
            bpy.ops.ed.undo_push(message=message)
        return True
    except RuntimeError:  # undo is off, or Blender has no window
        return False


def _run(script, args):
    """Run a script as the headless runner would, with an undo step on each side."""
    out = io.StringIO()
    code = 0
    argv, sys.argv = sys.argv, ["blender", "--", *args]
    undo = _undo_step("Before Nyx Agent")
    try:
        with _in_window(), contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            try:
                exec(compile(script, "<nyx>", "exec"), {"__name__": "__main__"})
            except SystemExit as stop_:
                # One byte, as a process on its own would end.
                code = stop_.code & 0xFF if isinstance(stop_.code, int) else int(stop_.code is not None)
            except BaseException:
                traceback.print_exc()
                code = PYTHON_ERROR_EXIT
    finally:
        sys.argv = argv
        undo = _undo_step("Nyx Agent script") and undo
    # The end of a long output holds the error, so keep that.
    return {"ok": True, "exitCode": code, "undo": undo, "output": out.getvalue()[-MAX_OUTPUT:]}
