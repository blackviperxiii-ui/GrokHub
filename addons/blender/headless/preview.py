# SPDX-License-Identifier: GPL-3.0-or-later
"""Headless: render four views of a model, and one sheet that holds them all.

    blender ... --python preview.py -- [--cycles-device HIP] <job folder>

The render runs in a scene made here, never in one from the file. A file's own
render setup can name output files anywhere on the disk (compositor file
outputs), run shader scripts (OSL) or line-art scripts (Freestyle), so none of
it is used.
"""

import json
import math
import sys
from pathlib import Path

import bpy
import numpy as np
from mathutils import Matrix, Vector

job = Path(sys.argv[-1])
sys.path.insert(0, str(job))

import scene as reader  # noqa: E402

MARGIN = 1.15
# Which way each view looks, from the model outward, and which way is up.
VIEWS = {
    "front": (Vector((0, -1, 0)), Vector((0, 0, 1))),
    "right": (Vector((1, 0, 0)), Vector((0, 0, 1))),
    "top": (Vector((0, 0, 1)), Vector((0, 1, 0))),
    "iso": (Vector((1, -1, 0.8)).normalized(), Vector((0, 0, 1))),
}


def rendered(collection):
    """Objects in a collection that renders, down through its children."""
    if collection.hide_render:
        return set()
    return set(collection.objects).union(*(rendered(child) for child in collection.children))


def shown(source, layer):
    """What the file's own scene would render, lights and cameras aside."""
    skip = {"CAMERA", "LIGHT", "LIGHT_PROBE", "SPEAKER"}
    return [
        o for o in rendered(source.collection)
        if o.type not in skip and not o.hide_render and o.visible_get(view_layer=layer)
    ]


def corners(depsgraph):
    """Every corner of every shape in the scene, instances included."""
    found = []
    for item in depsgraph.object_instances:
        if item.object.type in reader.SHAPES:
            found += [item.matrix_world @ Vector(c) for c in item.object.bound_box]
    return found


def aim(camera, out, up, points, centre):
    side = up.cross(out).normalized()
    top = out.cross(side).normalized()
    turn = Matrix((side, top, out)).transposed()
    wide = max(abs((p - centre).dot(side)) for p in points)
    tall = max(abs((p - centre).dot(top)) for p in points)
    deep = max(abs((p - centre).dot(out)) for p in points)
    reach = max(wide, tall, 1e-6)
    camera.matrix_world = Matrix.Translation(centre + out * (deep + reach * 2)) @ turn.to_4x4()
    camera.data.ortho_scale = 2 * reach * MARGIN
    camera.data.clip_start = reach / 1000
    camera.data.clip_end = (deep + reach * 2) * 2 + reach


def lights(scene, centre, size):
    """A key and a fill light and a pale sky, for Cycles."""
    for turn, strength in ((Matrix.Rotation(math.radians(40), 4, "X"), 3.0),
                           (Matrix.Rotation(math.radians(-60), 4, "Y"), 1.5),
                           (Matrix.Rotation(math.radians(60), 4, "Y"), 1.5)):
        lamp = bpy.data.lights.new("nyx_light", "SUN")
        lamp.energy = strength
        lamp.angle = 0.2
        lit = bpy.data.objects.new("nyx_light", lamp)
        lit.matrix_world = Matrix.Translation(centre) @ turn
        scene.collection.objects.link(lit)
    world = bpy.data.worlds.new("nyx_world")
    world.color = (0.35, 0.35, 0.35)
    scene.world = world


def sheet(paths, size, target):
    """The four views, two by two. Blender keeps rows bottom first."""
    grid = np.zeros((size * 2, size * 2, 4), dtype=np.float32)
    for (row, col), path in zip(((1, 0), (1, 1), (0, 0), (0, 1)), paths):
        image = bpy.data.images.load(str(path))
        image.colorspace_settings.name = "Non-Color"
        pixels = np.empty(size * size * 4, dtype=np.float32)
        image.pixels.foreach_get(pixels)
        grid[row * size:(row + 1) * size, col * size:(col + 1) * size] = pixels.reshape(size, size, 4)
        bpy.data.images.remove(image)
    out = bpy.data.images.new("nyx_sheet", size * 2, size * 2, alpha=True)
    out.colorspace_settings.name = "Non-Color"
    out.pixels.foreach_set(grid.ravel())
    out.filepath_raw = str(target)
    out.file_format = "PNG"
    out.save()


def main():
    ask = json.loads((job / "ask.json").read_text(encoding="utf-8"))
    size = int(ask["size"])
    reader.open_file(ask["file"])

    source, layer = bpy.context.scene, bpy.context.view_layer
    found = shown(source, layer)
    stage = bpy.data.scenes.new("nyx_preview")
    stage.frame_set(source.frame_current)
    for obj in found:
        stage.collection.objects.link(obj)
    camera = bpy.data.objects.new("nyx_camera", bpy.data.cameras.new("nyx_camera"))
    camera.data.type = "ORTHO"
    stage.collection.objects.link(camera)
    stage.camera = camera

    view = stage.view_layers[0]
    view.update()
    points = corners(view.depsgraph)
    if not points:
        raise ValueError("there is no visible model in this file to preview")
    low = Vector([min(p[i] for p in points) for i in range(3)])
    high = Vector([max(p[i] for p in points) for i in range(3)])
    centre = (low + high) / 2

    render = stage.render
    render.resolution_x = render.resolution_y = size
    render.resolution_percentage = 100
    render.film_transparent = True
    render.use_compositing = False
    render.use_sequencer = False
    render.image_settings.file_format = "PNG"
    render.image_settings.color_mode = "RGBA"
    if ask["engine"] == "cycles":
        render.engine = "CYCLES"
        stage.cycles.samples = int(ask["samples"])
        stage.cycles.use_denoising = True
        lights(stage, centre, high - low)
    else:
        render.engine = "BLENDER_WORKBENCH"
        stage.display.shading.light = "STUDIO"
        stage.display.shading.show_cavity = True
        stage.display.shading.color_type = "MATERIAL"

    paths = []
    for name, (out, up) in VIEWS.items():
        aim(camera, out, up, points, centre)
        render.filepath = str(job / f"{name}.png")
        bpy.ops.render.render(write_still=True, scene=stage.name)
        paths.append(job / f"{name}.png")
        if not paths[-1].is_file():
            raise RuntimeError(f"Blender rendered no {name} view")
    sheet(paths, size, job / "sheet.png")
    (job / "answer.json").write_text(
        json.dumps({
            "blender": bpy.app.version_string,
            "views": list(VIEWS),
            "size": [round(v, 4) for v in high - low],
            "objects": len(found),
        }),
        encoding="utf-8",
    )


main()
