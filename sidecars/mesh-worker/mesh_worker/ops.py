"""Mesh inspection, repair, plane splitting with dowels, and print checks."""

from __future__ import annotations

import math
from pathlib import Path
from typing import Any

import manifold3d as m3d
import numpy as np
import trimesh

from .units import threemf_unit_mm

def _load_mesh(path: str | Path) -> trimesh.Trimesh:
    p = Path(path)
    if not p.is_file():
        raise FileNotFoundError(f"mesh file not found: {p}")
    loaded = trimesh.load(str(p), force="mesh")
    if isinstance(loaded, trimesh.Scene):
        geoms = [g for g in loaded.geometry.values() if isinstance(g, trimesh.Trimesh)]
        if not geoms:
            raise ValueError(f"no triangle mesh found in {p}")
        loaded = trimesh.util.concatenate(geoms)
    if not isinstance(loaded, trimesh.Trimesh) or len(loaded.faces) == 0:
        raise ValueError(f"empty or unsupported mesh in {p}")
    if p.suffix.lower() == ".3mf":
        loaded.apply_scale(threemf_unit_mm(p))
    return loaded


def _compute_metrics(
    mesh: trimesh.Trimesh,
    build_volume_mm: tuple[float, float, float] = (250.0, 250.0, 250.0),
    overhang_deg: float = 45.0,
) -> dict[str, Any]:
    bounds = mesh.bounds
    min_pt = [float(v) for v in bounds[0]]
    max_pt = [float(v) for v in bounds[1]]
    extents = [float(v) for v in mesh.extents]

    bx, by, bz = (float(build_volume_mm[0]), float(build_volume_mm[1]), float(build_volume_mm[2]))
    fits_build = extents[0] <= bx and extents[1] <= by and extents[2] <= bz

    # Overhang faces: downward-facing triangles (normal.z < 0) not resting on the
    # build plate whose slope from horizontal is steeper than `overhang_deg`.
    normals = np.asarray(mesh.face_normals, dtype=np.float64)
    areas = np.asarray(mesh.area_faces, dtype=np.float64)
    centroids_z = np.asarray(mesh.triangles_center, dtype=np.float64)[:, 2]
    z_floor = min_pt[2] + 0.05
    # Angle from -Z vertical axis: cos(theta) = -normal.z. A 45 deg overhang
    # corresponds to normal.z < -cos(radians(overhang_deg)) when measured from vertical.
    threshold = -math.cos(math.radians(90.0 - max(0.0, min(89.9, float(overhang_deg)))))
    # At overhang_deg=45, threshold=-0.7071; faces pointing more downward than 45 deg count.
    overhang_mask = (normals[:, 2] < threshold) & (centroids_z > z_floor)
    overhang_face_count = int(np.count_nonzero(overhang_mask))
    total_area = float(np.sum(areas))
    overhang_area = float(np.sum(areas[overhang_mask]))
    overhang_area_ratio = (overhang_area / total_area) if total_area > 0.0 else 0.0

    is_watertight = bool(mesh.is_watertight)
    is_winding = bool(mesh.is_winding_consistent)
    raw_volume = float(mesh.volume) if is_watertight else float(mesh.volume)
    return {
        "vertex_count": int(len(mesh.vertices)),
        "face_count": int(len(mesh.faces)),
        "is_watertight": is_watertight,
        "is_winding_consistent": is_winding,
        "euler_number": int(mesh.euler_number),
        "volume_mm3": raw_volume,
        "surface_area_mm2": float(mesh.area),
        "bounds_mm": {
            "min": min_pt,
            "max": max_pt,
            "extents": extents,
        },
        "fits_build_volume": bool(fits_build),
        "overhang_face_count": overhang_face_count,
        "overhang_area_ratio": float(overhang_area_ratio),
        "needs_supports": bool(overhang_face_count > 0 and overhang_area_ratio > 0.02),
    }


def _to_manifold(mesh: trimesh.Trimesh) -> m3d.Manifold:
    verts = np.ascontiguousarray(mesh.vertices, dtype=np.float32)
    faces = np.ascontiguousarray(mesh.faces, dtype=np.uint32)
    mm = m3d.Mesh(vert_properties=verts, tri_verts=faces)
    mm.merge()
    mani = m3d.Manifold(mm)
    if mani.status() != m3d.Error.NoError:
        raise ValueError(f"manifold3d conversion failed: {mani.status()}")
    return mani


def _from_manifold(mani: m3d.Manifold) -> trimesh.Trimesh:
    if mani.status() != m3d.Error.NoError:
        raise ValueError(f"manifold3d error: {mani.status()}")
    out_mesh = mani.to_mesh()
    verts = np.asarray(out_mesh.vert_properties[:, :3], dtype=np.float64)
    faces = np.asarray(out_mesh.tri_verts, dtype=np.int64)
    if len(faces) == 0:
        raise ValueError("resulting manifold mesh is empty")
    tm = trimesh.Trimesh(vertices=verts, faces=faces, process=True)
    tm.merge_vertices()
    trimesh.repair.fix_normals(tm, multibody=False)
    return tm


def _clean_trimesh(mesh: trimesh.Trimesh) -> trimesh.Trimesh:
    cleaned = mesh.copy()
    cleaned.merge_vertices()
    cleaned.update_faces(cleaned.unique_faces())
    cleaned.update_faces(cleaned.nondegenerate_faces())
    cleaned.remove_unreferenced_vertices()
    trimesh.repair.fill_holes(cleaned)
    trimesh.repair.fix_winding(cleaned)
    trimesh.repair.fix_inversion(cleaned)
    trimesh.repair.fix_normals(cleaned, multibody=False)
    cleaned.merge_vertices()
    cleaned.update_faces(cleaned.unique_faces())
    cleaned.update_faces(cleaned.nondegenerate_faces())
    cleaned.remove_unreferenced_vertices()
    if cleaned.is_watertight and float(cleaned.volume) < 0.0:
        cleaned.invert()
        trimesh.repair.fix_normals(cleaned, multibody=False)
    return cleaned


def _rotation_matrix_from_z(target: np.ndarray) -> np.ndarray:
    z = np.array([0.0, 0.0, 1.0], dtype=np.float64)
    t = target / np.linalg.norm(target)
    dot = float(np.clip(np.dot(z, t), -1.0, 1.0))
    if dot > 1.0 - 1e-9:
        return np.eye(3, dtype=np.float64)
    if dot < -1.0 + 1e-9:
        return np.array(
            [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]],
            dtype=np.float64,
        )
    v = np.cross(z, t)
    s = float(np.linalg.norm(v))
    vx = np.array(
        [[0.0, -v[2], v[1]], [v[2], 0.0, -v[0]], [-v[1], v[0], 0.0]],
        dtype=np.float64,
    )
    return np.eye(3, dtype=np.float64) + vx + (vx @ vx) * ((1.0 - dot) / (s * s))


def _orthonormal_basis(normal: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    ref = np.array([1.0, 0.0, 0.0]) if abs(normal[0]) < 0.8 else np.array([0.0, 1.0, 0.0])
    u = np.cross(normal, ref)
    u /= np.linalg.norm(u)
    v = np.cross(normal, u)
    v /= np.linalg.norm(v)
    return u, v


def _dowel_cylinder(
    center_on_plane: np.ndarray,
    direction: np.ndarray,
    start_offset: float,
    length: float,
    radius: float,
    segments: int = 24,
) -> m3d.Manifold:
    cyl = m3d.Manifold.cylinder(length, radius, radius, segments, False)
    rot = _rotation_matrix_from_z(direction)
    trans = center_on_plane + direction * start_offset
    mat = np.zeros((3, 4), dtype=np.float64)
    mat[:, :3] = rot
    mat[:, 3] = trans
    return cyl.transform(mat)


def _pick_dowel_points(
    mesh: trimesh.Trimesh,
    origin: np.ndarray,
    normal: np.ndarray,
    count: int,
    clearance_radius: float,
) -> list[np.ndarray]:
    if count <= 0:
        return []
    segments = trimesh.intersections.mesh_plane(mesh, normal, origin)
    if segments is None or len(segments) == 0:
        return []
    pts = segments.reshape(-1, 3)
    u, v = _orthonormal_basis(normal)
    rel = pts - origin
    uv = np.column_stack([rel @ u, rel @ v])
    uv_min = uv.min(axis=0)
    uv_max = uv.max(axis=0)
    center_uv = 0.5 * (uv_min + uv_max)
    span_u = float(uv_max[0] - uv_min[0])
    span_v = float(uv_max[1] - uv_min[1])
    if span_u < clearance_radius * 2.4 or span_v < clearance_radius * 2.4:
        return []

    if span_u >= span_v:
        axis, span = u, span_u
    else:
        axis, span = v, span_v
    center_3d = origin + center_uv[0] * u + center_uv[1] * v
    if count == 1 or span < clearance_radius * 6.0:
        return [center_3d]

    usable = max(0.0, span * 0.5 - clearance_radius * 1.8)
    if usable <= 0.0:
        return [center_3d]
    offsets = np.linspace(-usable, usable, count)
    return [center_3d + float(o) * axis for o in offsets]


# Share of a dowel's volume that must sit in solid material.
_DOWEL_FILL = 0.98
# Material left around a socket when a dowel moves off the center line.
_DOWEL_WALL_MM = 1.0
_DOWEL_GRID = 64
_DOWEL_TRIES = 24


def _filled(probe: m3d.Manifold, solid: m3d.Manifold) -> bool:
    want = probe.volume()
    return want > 0.0 and (probe ^ solid).volume() >= want * _DOWEL_FILL


def _dowel_holds(
    pt: np.ndarray,
    into_b: np.ndarray,
    part_a: m3d.Manifold,
    part_b: m3d.Manifold,
    pin_r: float,
    sock_r: float,
    depth: float,
    embed: float,
) -> bool:
    """Whether the pin is rooted in part A and the socket is buried in part B."""
    root = _dowel_cylinder(pt, -into_b, 0.0, embed, pin_r)
    hole = _dowel_cylinder(pt, into_b, 0.0, depth, sock_r)
    return _filled(root, part_a) and _filled(hole, part_b)


def _edges(section: m3d.CrossSection) -> np.ndarray:
    rings = [np.asarray(r, dtype=np.float64) for r in section.to_polygons() if len(r) >= 3]
    if not rings:
        return np.zeros((0, 2, 2))
    return np.concatenate([np.stack([r, np.roll(r, -1, axis=0)], axis=1) for r in rings])


def _inside(points: np.ndarray, edges: np.ndarray) -> np.ndarray:
    """Even-odd test of 2D points against closed outlines."""
    inside = np.zeros(len(points), dtype=bool)
    for (x0, y0), (x1, y1) in edges:
        if y0 == y1:
            continue
        crosses = (y0 > points[:, 1]) != (y1 > points[:, 1])
        at = x0 + (points[:, 1] - y0) * (x1 - x0) / (y1 - y0)
        inside ^= crosses & (points[:, 0] < at)
    return inside


def _distance(points: np.ndarray, edges: np.ndarray) -> np.ndarray:
    best = np.full(len(points), np.inf)
    for a, b in edges:
        ab = b - a
        length = float(ab @ ab)
        t = np.clip(((points - a) @ ab) / length, 0.0, 1.0) if length > 0 else np.zeros(len(points))
        gap = points - (a + t[:, None] * ab)
        best = np.minimum(best, np.einsum("ij,ij->i", gap, gap))
    return np.sqrt(best)


def _section_candidates(
    solid: m3d.Manifold,
    origin: np.ndarray,
    normal: np.ndarray,
    sock_r: float,
    depth: float,
    embed: float,
) -> tuple[np.ndarray, np.ndarray]:
    """Points on the cut where a dowel fits, with each one's distance to the outline."""
    u, v = _orthonormal_basis(normal)
    rot = np.array([u, v, normal])
    mat = np.zeros((3, 4), dtype=np.float64)
    mat[:, :3] = rot
    mat[:, 3] = -(rot @ origin)
    local = solid.transform(mat)
    near = min(0.05, depth * 0.1)
    section = local.slice(near)
    for height in (embed, -near, -depth * 0.5, -depth):
        section = section ^ local.slice(height)
    if section.is_empty():
        return np.zeros((0, 3)), np.zeros(0)
    section = section.simplify(0.05)

    inner = section.offset(-(sock_r + _DOWEL_WALL_MM))
    if inner.is_empty():
        inner = section.offset(-sock_r)
    if inner.is_empty():
        return np.zeros((0, 3)), np.zeros(0)
    x0, y0, x1, y1 = inner.bounds()
    step = max(max(x1 - x0, y1 - y0) / _DOWEL_GRID, 0.25)
    nx = max(2, int((x1 - x0) / step) + 1)
    ny = max(2, int((y1 - y0) / step) + 1)
    xs = x0 + (np.arange(nx) + 0.5) * (x1 - x0) / nx
    ys = y0 + (np.arange(ny) + 0.5) * (y1 - y0) / ny
    grid = np.array(np.meshgrid(xs, ys)).reshape(2, -1).T
    grid = grid[_inside(grid, _edges(inner))]
    if len(grid) == 0:
        return np.zeros((0, 3)), np.zeros(0)
    room = _distance(grid, _edges(section))
    return origin + grid[:, :1] * u + grid[:, 1:] * v, room


def _next_candidate(points: np.ndarray, room: np.ndarray, taken: list[np.ndarray], sock_r: float) -> int | None:
    """The roomiest point first, then the one farthest from those taken."""
    if len(points) == 0:
        return None
    if not taken:
        return int(np.argmax(room))
    gap = np.min([np.linalg.norm(points - t, axis=1) for t in taken], axis=0)
    if gap.max() < sock_r * 4.0:
        return None
    # Among points nearly as far away, prefer the one deeper in the material.
    far = gap >= gap.max() * 0.9
    return int(np.argmax(np.where(far, room, -1.0)))


def inspect_mesh(
    path: str | Path,
    build_volume_mm: tuple[float, float, float] = (250.0, 250.0, 250.0),
    overhang_deg: float = 45.0,
) -> dict[str, Any]:
    mesh = _load_mesh(path)
    return _compute_metrics(mesh, build_volume_mm=build_volume_mm, overhang_deg=overhang_deg)


def repair_mesh(
    input_path: str | Path,
    output_path: str | Path,
    build_volume_mm: tuple[float, float, float] = (250.0, 250.0, 250.0),
    overhang_deg: float = 45.0,
) -> dict[str, Any]:
    raw = _load_mesh(input_path)
    repaired = _clean_trimesh(raw)
    try:
        mani = _to_manifold(repaired)
        repaired = _from_manifold(mani)
    except ValueError:
        pass
    if repaired.is_watertight and float(repaired.volume) < 0.0:
        repaired.invert()
        trimesh.repair.fix_normals(repaired, multibody=False)
    if not repaired.is_watertight:
        raise ValueError("repaired mesh is not watertight")
    if float(repaired.volume) <= 0.0:
        raise ValueError(f"repaired mesh volume must be positive, got {float(repaired.volume)}")

    out = Path(output_path)
    out.parent.mkdir(parents=True, exist_ok=True)
    repaired.export(str(out))

    metrics = _compute_metrics(repaired, build_volume_mm=build_volume_mm, overhang_deg=overhang_deg)
    metrics["output_path"] = str(out)
    metrics["repaired"] = True
    return metrics


def plane_split_mesh(
    input_path: str | Path,
    output_dir: str | Path,
    plane_origin: tuple[float, float, float] | list[float],
    plane_normal: tuple[float, float, float] | list[float],
    add_dowels: bool = True,
    dowel_diameter_mm: float = 4.0,
    dowel_depth_mm: float = 6.0,
    dowel_clearance_mm: float = 0.2,
    dowel_count: int = 2,
    file_format: str = "stl",
    build_volume_mm: tuple[float, float, float] = (250.0, 250.0, 250.0),
    overhang_deg: float = 45.0,
) -> dict[str, Any]:
    fmt = file_format.lower().lstrip(".")
    if fmt not in {"stl", "obj", "ply", "3mf"}:
        raise ValueError(f"unsupported split output format: {file_format}")

    origin = np.asarray(plane_origin, dtype=np.float64)
    normal = np.asarray(plane_normal, dtype=np.float64)
    n_len = float(np.linalg.norm(normal))
    if n_len < 1e-9:
        raise ValueError("plane_normal must be non-zero")
    unit_normal = normal / n_len
    offset = float(np.dot(unit_normal, origin))

    mesh = _clean_trimesh(_load_mesh(input_path))
    mani = _to_manifold(mesh)
    part_a, part_b = mani.split_by_plane(
        (float(unit_normal[0]), float(unit_normal[1]), float(unit_normal[2])),
        offset,
    )
    if part_a.is_empty() or part_b.is_empty():
        raise ValueError("split plane does not divide the mesh into two non-empty solids")

    dowels_placed: list[list[float]] = []
    if add_dowels and dowel_diameter_mm > 0.0 and dowel_depth_mm > 0.0 and dowel_count > 0:
        pin_r = max(0.2, dowel_diameter_mm * 0.5 - dowel_clearance_mm * 0.5)
        sock_r = dowel_diameter_mm * 0.5 + dowel_clearance_mm * 0.5
        pin_len = max(0.5, dowel_depth_mm - dowel_clearance_mm)
        embed = 0.5
        pts = _pick_dowel_points(mesh, origin, unit_normal, dowel_count, sock_r)
        # Part A sits on +normal side; pins protrude along -normal into sockets in Part B.
        into_b = -unit_normal
        def holds(pt: np.ndarray) -> bool:
            return _dowel_holds(pt, into_b, part_a, part_b, pin_r, sock_r, dowel_depth_mm, embed)

        wanted = len(pts)
        pts = [pt for pt in pts if holds(pt)]
        if len(pts) < wanted:
            spare, room = _section_candidates(mani, origin, unit_normal, sock_r, dowel_depth_mm, embed)
            for _ in range(_DOWEL_TRIES):
                if len(pts) >= wanted:
                    break
                pick = _next_candidate(spare, room, pts, sock_r)
                if pick is None:
                    break
                pt = spare[pick]
                if holds(pt):
                    pts.append(pt)
                    continue
                keep = np.linalg.norm(spare - pt, axis=1) > sock_r
                spare, room = spare[keep], room[keep]
        for pt in pts:
            pin = _dowel_cylinder(pt, into_b, -embed, pin_len + embed, pin_r)
            socket = _dowel_cylinder(pt, into_b, -embed, dowel_depth_mm + embed, sock_r)
            cand_a = part_a + pin
            cand_b = part_b - socket
            if (
                cand_a.status() == m3d.Error.NoError
                and cand_b.status() == m3d.Error.NoError
                and not cand_a.is_empty()
                and not cand_b.is_empty()
            ):
                part_a = cand_a
                part_b = cand_b
                dowels_placed.append([float(pt[0]), float(pt[1]), float(pt[2])])

    tm_a = _from_manifold(part_a)
    tm_b = _from_manifold(part_b)
    if not (tm_a.is_watertight and tm_b.is_watertight):
        raise ValueError("split halves are not watertight")
    if float(tm_a.volume) <= 0.0 or float(tm_b.volume) <= 0.0:
        raise ValueError("split halves must have positive volume")

    out_dir = Path(output_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    path_a = out_dir / f"part_a.{fmt}"
    path_b = out_dir / f"part_b.{fmt}"
    tm_a.export(str(path_a))
    tm_b.export(str(path_b))

    return {
        "part_a_path": str(path_a),
        "part_b_path": str(path_b),
        "part_a": _compute_metrics(tm_a, build_volume_mm=build_volume_mm, overhang_deg=overhang_deg),
        "part_b": _compute_metrics(tm_b, build_volume_mm=build_volume_mm, overhang_deg=overhang_deg),
        "dowels_added": len(dowels_placed),
        "dowel_centers_mm": dowels_placed,
    }


def check_mesh(
    path: str | Path,
    build_volume_mm: tuple[float, float, float] = (250.0, 250.0, 250.0),
    overhang_deg: float = 45.0,
) -> dict[str, Any]:
    metrics = inspect_mesh(path, build_volume_mm=build_volume_mm, overhang_deg=overhang_deg)
    checks = [
        {
            "name": "watertight",
            "verdict": "pass" if metrics["is_watertight"] else "fail",
            "detail": "mesh is watertight" if metrics["is_watertight"] else "mesh has open edges or holes",
        },
        {
            "name": "positive_volume",
            "verdict": "pass" if metrics["volume_mm3"] > 0.0 else "fail",
            "detail": f"volume={metrics['volume_mm3']:.2f} mm^3",
        },
        {
            "name": "build_volume",
            "verdict": "pass" if metrics["fits_build_volume"] else "fail",
            "detail": (
                f"extents={metrics['bounds_mm']['extents']} vs "
                f"build_volume={[float(v) for v in build_volume_mm]}"
            ),
        },
        {
            "name": "overhangs",
            "verdict": "warn" if metrics["needs_supports"] else "pass",
            "detail": (
                f"overhang_faces={metrics['overhang_face_count']} "
                f"area_ratio={metrics['overhang_area_ratio']:.3f}"
            ),
        },
    ]
    ok = all(c["verdict"] != "fail" for c in checks)
    return {
        "ok": ok,
        "checks": checks,
        "metrics": metrics,
    }
