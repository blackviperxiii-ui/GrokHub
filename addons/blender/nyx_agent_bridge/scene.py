# SPDX-License-Identifier: GPL-3.0-or-later
"""Read a scene. Nothing here saves, changes or runs anything in the file.

The live bridge and the headless `inspect.py` both answer with `summary`, so an
open window and a file on disk read the same way.
"""

from pathlib import Path

import bmesh
import bpy

MAX_OBJECTS = 200
MAX_NAMES = 100
MAX_NAME = 120
# Past this many faces an object is not checked for holes: that needs a copy.
MAX_CHECK_FACES = 1_000_000
SHAPES = {"MESH", "CURVE", "SURFACE", "FONT", "META"}


def open_file(path):
    """Bring a model into an empty scene. Returns what only the file itself
    could say, to lay over `summary`."""
    kind = Path(path).suffix.lower()
    bpy.ops.wm.read_factory_settings(use_empty=True)
    if kind == ".blend":
        return {"file": path, **_append_blend(path)}
    if kind == ".stl":
        bpy.ops.wm.stl_import(filepath=path)
    elif kind == ".obj":
        bpy.ops.wm.obj_import(filepath=path)
    elif kind == ".ply":
        bpy.ops.wm.ply_import(filepath=path)
    elif kind in {".glb", ".gltf"}:
        bpy.ops.import_scene.gltf(filepath=path)
    elif kind == ".fbx":
        bpy.ops.import_scene.fbx(filepath=path)
    else:
        raise ValueError(f"Blender can't open a {kind or 'nameless'} file from here")
    return {"file": path}


def _append_blend(path):
    """Copy the scenes out of a .blend instead of opening it.

    Opening one works its scene out at once, and a fluid simulation then makes
    its cache folder wherever the file says. A copied scene is only worked out
    after `_quiet` has taken those away. No script in the file runs either way.
    """
    empty = bpy.context.scene
    empty.name = "nyx_empty"
    with bpy.data.libraries.load(path, link=False) as (there, here):
        here.scenes = list(there.scenes)
        texts = [_name(text) for text in there.texts[:MAX_NAMES]]
    scenes = [s for s in here.scenes if s is not None]
    if not scenes:
        raise ValueError("there is no scene in this file")
    skipped = _quiet()
    # A .blend doesn't say here which scene was open: take the first with a shape.
    chosen = next((s for s in scenes if any(o.type in SHAPES for o in s.objects)), scenes[0])
    bpy.context.window_manager.windows[0].scene = chosen
    bpy.data.scenes.remove(empty)
    return {
        "linkedFiles": [
            _name(lib.filepath) for lib in list(bpy.data.libraries)[:MAX_NAMES]
            if Path(bpy.path.abspath(lib.filepath)) != Path(path)
        ],
        "embeddedScripts": texts,
        "fluidsSkipped": skipped,
    }


def _quiet():
    """Take out what writes to the disk when a scene is worked out."""
    skipped = []
    for obj in list(bpy.data.objects):
        name = _name(obj.name)
        caches = [getattr(m, "point_cache", None) for m in obj.modifiers]
        for cache in caches + [p.point_cache for p in obj.particle_systems]:
            if cache is not None:
                cache.use_disk_cache = False
        fluids = [m for m in obj.modifiers if m.type == "FLUID"]
        if not fluids:
            continue
        skipped.append(name)
        for modifier in fluids:
            try:
                obj.modifiers.remove(modifier)
            except RuntimeError:  # an object linked from another file is fixed
                pass
        if any(m.type == "FLUID" for m in obj.modifiers):
            bpy.data.objects.remove(obj)
    return skipped[:MAX_NAMES]


def _name(text):
    return str(text)[:MAX_NAME]


def _is_missing(image):
    path = bpy.path.abspath(image.filepath, library=image.library)
    # Looking for a file on another computer would sign in to that computer.
    return not path.startswith(("\\\\", "//")) and not Path(path).is_file()


def _names(items):
    return [_name(item.name) for item in list(items)[:MAX_NAMES]]


def _round(vector):
    return [round(float(v), 4) for v in vector]


def _mesh_facts(obj, depsgraph):
    """Counts of the shape as it renders, and whether a printer could fill it."""
    shape = obj.evaluated_get(depsgraph)
    mesh = shape.to_mesh()
    if mesh is None:
        return None
    try:
        facts = {
            "vertices": len(mesh.vertices),
            "faces": len(mesh.polygons),
            "triangles": sum(len(p.vertices) - 2 for p in mesh.polygons),
        }
        if 0 < facts["faces"] <= MAX_CHECK_FACES:
            bm = bmesh.new()
            try:
                bm.from_mesh(mesh)
                open_edges = sum(1 for e in bm.edges if not e.is_manifold)
                facts["openEdges"] = open_edges
                facts["watertight"] = open_edges == 0
            finally:
                bm.free()
        return facts
    finally:
        shape.to_mesh_clear()


def _object(obj, depsgraph):
    out = {
        "name": _name(obj.name),
        "type": obj.type,
        "size": _round(obj.dimensions),
        "location": _round(obj.matrix_world.translation),
        "scale": _round(obj.matrix_world.to_scale()),
        "hiddenInRender": bool(obj.hide_render),
    }
    if obj.parent:
        out["parent"] = _name(obj.parent.name)
    if obj.modifiers:
        out["modifiers"] = [f"{_name(m.name)} ({m.type})" for m in obj.modifiers]
    slots = [s.material for s in obj.material_slots if s.material]
    if slots:
        out["materials"] = _names(slots)
    if obj.type in SHAPES:
        facts = _mesh_facts(obj, depsgraph)
        if facts:
            out["mesh"] = facts
    return out


def summary():
    scene = bpy.context.scene
    depsgraph = bpy.context.evaluated_depsgraph_get()
    objects = list(scene.objects)
    units = scene.unit_settings
    missing = [
        i for i in bpy.data.images
        if i.source == "FILE" and not i.packed_file and i.filepath and _is_missing(i)
    ]
    return {
        "blender": bpy.app.version_string,
        "file": bpy.data.filepath,
        "scene": _name(scene.name),
        "scenes": _names(bpy.data.scenes),
        "frame": scene.frame_current,
        "engine": scene.render.engine,
        "units": {
            "system": units.system,
            "length": units.length_unit,
            # Multiply a size by this for millimetres.
            "toMillimetres": round(units.scale_length * 1000.0, 6),
        },
        "objectCount": len(objects),
        "objects": [_object(o, depsgraph) for o in objects[:MAX_OBJECTS]],
        "collections": _names(bpy.data.collections),
        "materials": _names(bpy.data.materials),
        "missingImages": _names(missing),
        "linkedFiles": [_name(lib.filepath) for lib in list(bpy.data.libraries)[:MAX_NAMES]],
        # Scripts saved in the file. None of them ran.
        "embeddedScripts": _names(bpy.data.texts),
    }
