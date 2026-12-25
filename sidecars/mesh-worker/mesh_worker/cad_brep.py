"""Optional Apache-2.0 build123d B-Rep/STEP compilation for nyx-mesh-worker."""

from __future__ import annotations

import importlib
import math
from pathlib import Path
from typing import Any

MAX_SCRIPT_BYTES = 262_144
RESULT_NAMES = ("result", "part", "model", "shape")


def _import_build123d() -> Any:
    try:
        return importlib.import_module("build123d")
    except ImportError as exc:
        raise RuntimeError(
            "build123d is not installed in mesh-worker; install optional extra 'cad' "
            "(Apache-2.0, Python >= 3.12)"
        ) from exc


def probe_build123d() -> dict[str, Any]:
    """Report whether build123d is importable in this worker environment."""
    try:
        mod = importlib.import_module("build123d")
    except ImportError:
        return {
            "available": False,
            "version": None,
            "license": "Apache-2.0",
        }
    version = getattr(mod, "__version__", None)
    return {
        "available": True,
        "version": str(version) if version is not None else None,
        "license": "Apache-2.0",
    }


def _positive_finite(value: float, name: str) -> float:
    parsed = float(value)
    if not math.isfinite(parsed) or parsed <= 0.0:
        raise ValueError(f"{name} must be a finite positive number")
    return parsed


def _extract_shape(namespace: dict[str, Any], b3d: Any) -> Any:
    build_part_cls = getattr(b3d, "BuildPart", None)
    for key in RESULT_NAMES:
        if key not in namespace:
            continue
        candidate = namespace[key]
        if candidate is None:
            continue
        if build_part_cls is not None and isinstance(candidate, build_part_cls):
            return candidate.part
        if hasattr(candidate, "part") and not callable(getattr(candidate, "bounding_box", None)):
            return candidate.part
        return candidate
    raise ValueError(
        "build123d script did not produce a B-Rep shape; assign one of: "
        + ", ".join(RESULT_NAMES)
    )


def _bounds_dict(shape: Any) -> dict[str, list[float]]:
    bb = shape.bounding_box()
    min_pt = [float(bb.min.X), float(bb.min.Y), float(bb.min.Z)]
    max_pt = [float(bb.max.X), float(bb.max.Y), float(bb.max.Z)]
    extents = [
        max_pt[0] - min_pt[0],
        max_pt[1] - min_pt[1],
        max_pt[2] - min_pt[2],
    ]
    return {"min": min_pt, "max": max_pt, "extents": extents}


def compile_brep(
    script: str,
    stl_path: str | Path,
    step_path: str | Path | None = None,
    params: dict[str, Any] | None = None,
    tolerance_mm: float = 0.05,
    angular_tolerance_deg: float = 5.0,
) -> dict[str, Any]:
    """Execute a build123d script and export tessellated STL and optional STEP."""
    if not isinstance(script, str) or not script.strip():
        raise ValueError("build123d script is empty")
    if len(script.encode("utf-8")) > MAX_SCRIPT_BYTES:
        raise ValueError(f"build123d script exceeds {MAX_SCRIPT_BYTES} byte limit")

    tol = _positive_finite(tolerance_mm, "tolerance_mm")
    ang_tol = _positive_finite(angular_tolerance_deg, "angular_tolerance_deg")

    stl_out = Path(stl_path)
    if not str(stl_out):
        raise ValueError("stl_path is empty")
    step_out = Path(step_path) if step_path is not None and str(step_path) else None

    b3d = _import_build123d()

    namespace: dict[str, Any] = {
        "__name__": "__nyx_build123d__",
        "PARAMS": dict(params or {}),
    }
    for name in dir(b3d):
        if not name.startswith("_"):
            namespace[name] = getattr(b3d, name)

    compiled = compile(script, "<build123d>", "exec")
    exec(compiled, namespace)  # noqa: S102

    shape = _extract_shape(namespace, b3d)

    stl_out.parent.mkdir(parents=True, exist_ok=True)
    export_stl = getattr(b3d, "export_stl")
    export_stl(shape, str(stl_out), tolerance=tol, angular_tolerance=ang_tol)
    if not stl_out.is_file() or stl_out.stat().st_size == 0:
        raise RuntimeError(f"build123d STL export did not create a non-empty file: {stl_out}")

    if step_out is not None:
        step_out.parent.mkdir(parents=True, exist_ok=True)
        export_step = getattr(b3d, "export_step")
        export_step(shape, str(step_out))
        if not step_out.is_file() or step_out.stat().st_size == 0:
            raise RuntimeError(
                f"build123d STEP export did not create a non-empty file: {step_out}"
            )

    volume = float(shape.volume)
    bounds = _bounds_dict(shape)
    version = getattr(b3d, "__version__", None)
    return {
        "stl_path": str(stl_out),
        "step_path": str(step_out) if step_out is not None else None,
        "volume_mm3": volume,
        "bounds_mm": bounds,
        "build123d_version": str(version) if version is not None else None,
    }
