# Compass: Blender runner and live bridge

## Owns
- `crates/nyx-core/src/blender/`: which Blender to use (`detect`), runs with no window (`headless`), four-view renders (`preview`), the add-on's install and socket (`bridge`), what the UI reads (`view`).
- `crates/nyx-agent/src/tools/blender.rs`: the deferred `blender` toolset. `addons/blender/`: the GPL Python that Blender itself runs.

## Quick commands
- `cargo test -p nyx-core --lib blender --locked` and `cargo test -p nyx-agent --lib blender --locked`
- `python3 -m unittest discover -s addons/blender/nyx_agent_bridge`
- With a real Blender: `NYX_TEST_BLENDER=/path/to/blender`, then the first command with `-- --ignored`.

## Key files
- `crates/nyx-core/src/blender/headless.rs`: `arguments`, `run_script`, `PYTHON_ERROR_EXIT`.
- `addons/blender/headless/preview.py` and `addons/blender/headless/inspect.py`: the app's own two scripts.
- `addons/blender/nyx_agent_bridge/server.py`: the socket, with no `bpy`, so it has plain tests. `pump` runs work on Blender's main thread.
- `crates/nyx-agent/src/perm/blender.rs`: which of the person's rules reach a script.

## Change recipe
- New tool: its row in `crates/nyx-agent/src/tools/defs.rs`, its gate list, `toolset_for`, then `looking_is_read_only_and_the_rest_is_not`.
- New add-on file: add it to `ADDON`, or the installed zip lacks it.

## What breaks it
- Moving `--python-exit-code` after `--python`: a script that raises then exits 0.
- Opening a .blend to look at it, or using its own render setup: a fluid cache or a compositor then writes where the file says. `scene.py` appends the scenes and takes the fluids out first.

## What depends on it
- Fleet's Detected tools card (`blender_status`) and Print Lab (`print_lab_blender_previews`) read `view`. `offline_guard` counts the socket.

## Non-obvious
- `is_script` makes `hard_class` read a Blender script like `run_tool_script`, and no allow rule clears one.
- An answer file stands even when Blender crashes on exit: some graphics drivers make it do that after the work is done.
- The bridge is off until the person starts it, and scripts in the open scene need a second switch there. Both live in the module, since a .blend could set a Blender property.

## See also
- [print3d-pipeline](print3d-pipeline.md), [creality](creality.md), [harness](harness.md)
