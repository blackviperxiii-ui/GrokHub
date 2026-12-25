"""Headless EasySlice Print split. Invoked as blender --background --python this.py -- ..."""

from __future__ import annotations

import json
import sys
from pathlib import Path

import bpy
from mathutils import Vector


PIN_DIAMETER_MM = 4.0
PIN_HEIGHT_MM = 6.0


def _argv() -> list[str]:
    if "--" in sys.argv:
        return sys.argv[sys.argv.index("--") + 1 :]
    return []


def _fail(message: str, code: int = 2) -> None:
    sys.stderr.write(message + "\n")
    raise SystemExit(code)


def _clear_scene() -> None:
    bpy.ops.object.select_all(action="SELECT")
    bpy.ops.object.delete(use_global=False)


def _mm_scene() -> None:
    settings = bpy.context.scene.unit_settings
    settings.system = "METRIC"
    settings.scale_length = 0.001
    settings.length_unit = "MILLIMETERS"


def _import_stl(path: Path):
    bpy.ops.wm.stl_import(filepath=str(path), global_scale=1.0)
    meshes = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    if not meshes:
        _fail(f"no mesh imported from {path}")
    obj = meshes[-1]
    bpy.context.view_layer.objects.active = obj
    obj.select_set(True)
    return obj


def _world_bounds(obj):
    corners = [obj.matrix_world @ Vector(c) for c in obj.bound_box]
    xs = [c.x for c in corners]
    ys = [c.y for c in corners]
    zs = [c.z for c in corners]
    return (min(xs), min(ys), min(zs)), (max(xs), max(ys), max(zs))


def _fits(obj, volume) -> bool:
    lo, hi = _world_bounds(obj)
    extents = (hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
    return all(extents[i] <= volume[i] + 1e-4 for i in range(3))


def _pin_matrix(obj, verts, faces):
    from easy_slice_print.core import connectors, cutting, mesh_utils
    from easy_slice_print.core.units import mm_to_bu

    bu = mm_to_bu(bpy.context.scene)
    depsgraph = bpy.context.evaluated_depsgraph_get()
    bvh = mesh_utils.bvh_from_pydata(verts, faces)
    diag = max(obj.dimensions) if obj.dimensions else 1.0
    lo, hi = _world_bounds(obj)
    hint = Vector(((lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5, (lo[2] + hi[2]) * 0.5))
    center, normal, _inscribed = cutting.estimate_pin_frame(
        obj, depsgraph, bvh, diag, center_hint=hint
    )
    return connectors.connector_matrix(
        center,
        cutting.protrude_direction(normal, "A"),
        PIN_DIAMETER_MM * bu,
        PIN_HEIGHT_MM * bu,
    )


def _axis_cut(obj, volume, clearance_mm: float):
    from easy_slice_print.core.cutting import ContactSpec, CutSpec, perform_cut
    from easy_slice_print.core.surfaces import plane_patch
    from easy_slice_print.core.units import mm_to_bu

    lo, hi = _world_bounds(obj)
    extents = (hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
    overflow = [extents[i] / volume[i] if volume[i] else 0.0 for i in range(3)]
    axis = max(range(3), key=lambda i: overflow[i])
    center = [(lo[i] + hi[i]) * 0.5 for i in range(3)]
    normal = [0.0, 0.0, 0.0]
    normal[axis] = 1.0
    u_dir = [0.0, 0.0, 0.0]
    u_dir[(axis + 1) % 3] = 1.0
    size = max(extents) * 3.0 + 10.0
    verts, faces = plane_patch(center, normal, u_dir, size)
    scene = bpy.context.scene
    out_col = bpy.data.collections.get("ESP_Built_nyx")
    if out_col is None:
        out_col = bpy.data.collections.new("ESP_Built_nyx")
        scene.collection.children.link(out_col)
    spec = CutSpec(
        contacts=[
            ContactSpec(
                verts=verts,
                faces=faces,
                add_pin=True,
                pin_matrix=_pin_matrix(obj, verts, faces),
            )
        ],
        gap=0.0,
        clearance=clearance_mm * mm_to_bu(scene),
        pin_side="A",
    )
    names = (f"{obj.name}_A", f"{obj.name}_B")
    part_a, part_b, _elapsed = perform_cut(bpy.context, obj, spec, names, out_col)
    bpy.data.objects.remove(obj, do_unlink=True)
    return part_a, part_b


def _export_stl(obj, path: Path) -> None:
    for other in bpy.context.view_layer.objects:
        other.select_set(False)
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj
    bpy.ops.wm.stl_export(filepath=str(path), export_selected_objects=True, apply_modifiers=True)


def main() -> None:
    args = _argv()
    if len(args) < 3:
        _fail("usage: blender --background --python easy_slice_split.py -- INPUT OUTPUT_DIR VOLUME_JSON")
    src = Path(args[0])
    out_dir = Path(args[1])
    volume = tuple(float(v) for v in json.loads(args[2]))
    clearance = float(args[3]) if len(args) > 3 else 0.2
    if not src.is_file():
        _fail(f"missing input {src}")
    try:
        import easy_slice_print  # noqa: F401
    except ImportError:
        _fail("EasySlice Print is not installed in this Blender")

    _mm_scene()
    _clear_scene()
    root = _import_stl(src)
    pending = [root]
    finished = []
    cuts = 0
    while pending:
        if len(finished) + len(pending) > 64:
            _fail("split exceeded 64 parts")
        obj = pending.pop(0)
        if _fits(obj, volume):
            finished.append(obj)
            continue
        part_a, part_b = _axis_cut(obj, volume, clearance)
        cuts += 1
        pending.extend([part_a, part_b])

    out_dir.mkdir(parents=True, exist_ok=True)
    parts = []
    for i, obj in enumerate(finished):
        dest = out_dir / f"part_{i:02d}.stl"
        _export_stl(obj, dest)
        lo, hi = _world_bounds(obj)
        extents = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]
        parts.append({"path": str(dest), "extents_mm": extents, "fits_build_volume": True})
    print(json.dumps({"parts": parts, "cuts": cuts, "connectors": cuts}))


if __name__ == "__main__":
    main()
