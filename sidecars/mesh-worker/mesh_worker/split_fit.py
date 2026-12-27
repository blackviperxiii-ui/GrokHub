"""Split an oversized mesh until every part fits a printer build volume."""

from __future__ import annotations

import shutil
from pathlib import Path
from typing import Any

from .ops import _load_mesh, plane_split_mesh

K2_PLUS_VOLUME_MM = (350.0, 350.0, 350.0)
PLA_DOWEL_CLEARANCE_MM = 0.2
MAX_PARTS = 64


def _fits(extents: list[float], volume: tuple[float, float, float]) -> bool:
    return all(float(extents[i]) <= float(volume[i]) + 1e-6 for i in range(3))


def split_to_fit(
    input_path: str | Path,
    output_dir: str | Path,
    build_volume_mm: tuple[float, float, float] = K2_PLUS_VOLUME_MM,
    add_dowels: bool = True,
    dowel_diameter_mm: float = 4.0,
    dowel_depth_mm: float = 6.0,
    dowel_clearance_mm: float = PLA_DOWEL_CLEARANCE_MM,
    dowel_count: int = 2,
    file_format: str = "stl",
    overhang_deg: float = 45.0,
) -> dict[str, Any]:
    fmt = file_format.lower().lstrip(".")
    volume = (
        float(build_volume_mm[0]),
        float(build_volume_mm[1]),
        float(build_volume_mm[2]),
    )
    src = Path(input_path)
    mesh = _load_mesh(src)
    extents = [float(v) for v in mesh.extents]
    out_dir = Path(output_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    if _fits(extents, volume):
        dest = out_dir / f"part_00.{fmt}"
        if src.resolve() != dest.resolve():
            shutil.copy2(src, dest)
        return {
            "already_fits": True,
            "parts": [
                {
                    "path": str(dest),
                    "extents_mm": extents,
                    "fits_build_volume": True,
                }
            ],
            "connectors": 0,
            "cuts": 0,
        }

    work = out_dir / "_work"
    work.mkdir(parents=True, exist_ok=True)
    pending: list[Path] = [src]
    finished: list[dict[str, Any]] = []
    connectors = 0
    cuts = 0

    while pending:
        if len(finished) + len(pending) > MAX_PARTS:
            raise ValueError(f"split exceeded {MAX_PARTS} parts")
        current = pending.pop(0)
        part_mesh = _load_mesh(current)
        part_extents = [float(v) for v in part_mesh.extents]
        if _fits(part_extents, volume):
            dest = out_dir / f"part_{len(finished):02d}.{fmt}"
            if current.resolve() != dest.resolve():
                shutil.copy2(current, dest)
            finished.append(
                {
                    "path": str(dest),
                    "extents_mm": part_extents,
                    "fits_build_volume": True,
                }
            )
            continue

        overflow = [part_extents[i] / volume[i] if volume[i] > 0 else 0.0 for i in range(3)]
        axis = max(range(3), key=lambda i: overflow[i])
        bounds = part_mesh.bounds
        origin = [0.0, 0.0, 0.0]
        origin[axis] = 0.5 * (float(bounds[0][axis]) + float(bounds[1][axis]))
        normal = [0.0, 0.0, 0.0]
        normal[axis] = 1.0
        cut_dir = work / f"cut_{cuts:02d}"
        result = plane_split_mesh(
            current,
            cut_dir,
            plane_origin=origin,
            plane_normal=normal,
            add_dowels=add_dowels,
            dowel_diameter_mm=dowel_diameter_mm,
            dowel_depth_mm=dowel_depth_mm,
            dowel_clearance_mm=dowel_clearance_mm,
            dowel_count=dowel_count,
            file_format=fmt,
            build_volume_mm=volume,
            overhang_deg=overhang_deg,
        )
        cuts += 1
        connectors += int(result["dowels_added"])
        pending.append(Path(result["part_a_path"]))
        pending.append(Path(result["part_b_path"]))

    if not finished or not all(p["fits_build_volume"] for p in finished):
        raise ValueError("split finished with a part that still exceeds the build volume")

    return {
        "already_fits": False,
        "parts": finished,
        "connectors": connectors,
        "cuts": cuts,
    }
