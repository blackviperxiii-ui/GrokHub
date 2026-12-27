"""Tests for Apache-2.0 build123d B-Rep/STEP compilation in mesh-worker."""

from __future__ import annotations

import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

from mesh_worker.cad_brep import MAX_SCRIPT_BYTES, compile_brep, probe_build123d
from mesh_worker.main import _dispatch
from mesh_worker.ops import repair_mesh
from mesh_worker.split_fit import K2_PLUS_VOLUME_MM


class _FakeVec:
    def __init__(self, x: float, y: float, z: float) -> None:
        self.X = x
        self.Y = y
        self.Z = z


class _FakeBox:
    def __init__(self) -> None:
        self.min = _FakeVec(0.0, 0.0, 0.0)
        self.max = _FakeVec(60.0, 40.0, 35.0)


class _FakeShape:
    def __init__(self, volume: float) -> None:
        self.volume = volume

    def bounding_box(self) -> _FakeBox:
        return _FakeBox()


def _make_stub_build123d() -> types.SimpleNamespace:
    def export_stl(shape: _FakeShape, path: str, tolerance: float, angular_tolerance: float) -> None:
        Path(path).write_text(
            f"solid fake tol={tolerance} ang={angular_tolerance} vol={shape.volume}\nendsolid fake\n",
            encoding="utf-8",
        )

    def export_step(shape: _FakeShape, path: str) -> None:
        Path(path).write_text(
            f"ISO-10303-21;\n/* fake step vol={shape.volume} */\nEND-ISO-10303-21;\n",
            encoding="utf-8",
        )

    return types.SimpleNamespace(
        __version__="0.15.0-stub",
        FakeShape=_FakeShape,
        export_stl=export_stl,
        export_step=export_step,
    )


class TestCadBrep(unittest.TestCase):
    def test_probe_build123d_shape(self) -> None:
        info = probe_build123d()
        self.assertIsInstance(info["available"], bool)
        self.assertEqual(info["license"], "Apache-2.0")
        self.assertIn("version", info)

    def test_missing_build123d_raises_clear_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            stl_path = Path(tmp) / "out.stl"
            with mock.patch(
                "mesh_worker.cad_brep.importlib.import_module",
                side_effect=ImportError("No module named 'build123d'"),
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    compile_brep("result = None", stl_path)
            self.assertIn("build123d", str(ctx.exception))
            self.assertIn("Apache-2.0", str(ctx.exception))

    def test_validation_rejects_empty_oversize_and_missing_result(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            stl_path = Path(tmp) / "out.stl"
            with self.assertRaises(ValueError):
                compile_brep("   ", stl_path)
            with self.assertRaises(ValueError):
                compile_brep("x" * (MAX_SCRIPT_BYTES + 1), stl_path)
            with self.assertRaises(ValueError):
                compile_brep("result = None", stl_path, tolerance_mm=0.0)
            with self.assertRaises(ValueError):
                compile_brep("result = None", stl_path, angular_tolerance_deg=-1.0)

            stub = _make_stub_build123d()
            with mock.patch("mesh_worker.cad_brep.importlib.import_module", return_value=stub):
                with self.assertRaises(ValueError) as ctx:
                    compile_brep("other = 42", stl_path)
            self.assertIn("did not produce a B-Rep shape", str(ctx.exception))

    def test_compile_brep_and_dispatch_with_stub(self) -> None:
        stub = _make_stub_build123d()
        script = "result = FakeShape(float(PARAMS['width']) * 10.0)"
        with tempfile.TemporaryDirectory() as tmp:
            stl_path = Path(tmp) / "nested" / "bracket.stl"
            step_path = Path(tmp) / "nested" / "bracket.step"
            with mock.patch("mesh_worker.cad_brep.importlib.import_module", return_value=stub):
                out, stop = _dispatch(
                    "compile_brep",
                    {
                        "script": script,
                        "stl_path": str(stl_path),
                        "step_path": str(step_path),
                        "params": {"width": 60},
                        "tolerance_mm": 0.04,
                        "angular_tolerance_deg": 4.0,
                    },
                )
            self.assertFalse(stop)
            self.assertTrue(stl_path.is_file())
            self.assertTrue(step_path.is_file())
            self.assertAlmostEqual(out["volume_mm3"], 600.0)
            self.assertEqual(out["bounds_mm"]["extents"], [60.0, 40.0, 35.0])
            self.assertEqual(out["build123d_version"], "0.15.0-stub")
            self.assertIn("tol=0.04", stl_path.read_text(encoding="utf-8"))
            self.assertIn("ISO-10303-21", step_path.read_text(encoding="utf-8"))

            caps, cap_stop = _dispatch("cad_capabilities", {})
            self.assertFalse(cap_stop)
            self.assertTrue(caps["available"])
            self.assertEqual(caps["license"], "Apache-2.0")

    @unittest.skipUnless(probe_build123d()["available"], "build123d extra not installed")
    def test_live_build123d_bracket_step_stl_and_repair(self) -> None:
        script = """
w = float(PARAMS.get("width", 60.0))
d = float(PARAMS.get("depth", 40.0))
h = float(PARAMS.get("height", 35.0))
t = float(PARAMS.get("thickness", 5.0))
hole_d = float(PARAMS.get("hole_d", 4.5))

with BuildPart() as bp:
    Box(w, d, t, align=(Align.MIN, Align.MIN, Align.MIN))
    Box(w, t, h, align=(Align.MIN, Align.MIN, Align.MIN))
    with Locations((w * 0.25, d * 0.6, t / 2.0), (w * 0.75, d * 0.6, t / 2.0)):
        Cylinder(radius=hole_d / 2.0, height=t + 2.0, mode=Mode.SUBTRACT)
    with Locations((w * 0.25, t / 2.0, h * 0.65), (w * 0.75, t / 2.0, h * 0.65)):
        Cylinder(
            radius=hole_d / 2.0,
            height=t + 2.0,
            rotation=(90.0, 0.0, 0.0),
            mode=Mode.SUBTRACT,
        )
result = bp.part
"""
        with tempfile.TemporaryDirectory() as tmp:
            stl_path = Path(tmp) / "bracket.stl"
            step_path = Path(tmp) / "bracket.step"
            repaired_path = Path(tmp) / "bracket_repaired.stl"
            out = compile_brep(
                script,
                stl_path,
                step_path=step_path,
                params={"width": 60.0, "depth": 40.0, "height": 35.0, "thickness": 5.0, "hole_d": 4.5},
            )
            self.assertTrue(stl_path.is_file())
            self.assertGreater(stl_path.stat().st_size, 0)
            self.assertTrue(step_path.is_file())
            self.assertIn("ISO-10303-21", step_path.read_text(encoding="utf-8", errors="ignore"))
            self.assertGreater(out["volume_mm3"], 0.0)

            repaired = repair_mesh(stl_path, repaired_path, build_volume_mm=K2_PLUS_VOLUME_MM)
            self.assertTrue(repaired["is_watertight"])
            self.assertTrue(repaired["is_winding_consistent"])
            self.assertGreater(repaired["volume_mm3"], 0.0)
            self.assertTrue(repaired["fits_build_volume"])


if __name__ == "__main__":
    unittest.main()
