from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np
import trimesh

from mesh_worker.ops import check_mesh, inspect_mesh, plane_split_mesh, repair_mesh


class MeshWorkerOpsTests(unittest.TestCase):
    def test_repair_closes_hole_and_fixes_inverted_winding(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            box = trimesh.creation.box(extents=[20.0, 20.0, 20.0])
            box.invert()
            broken_faces = box.faces[:-1]
            broken = trimesh.Trimesh(vertices=box.vertices.copy(), faces=broken_faces, process=False)
            self.assertFalse(broken.is_watertight)

            in_path = Path(tmp) / "broken.stl"
            out_path = Path(tmp) / "repaired.stl"
            broken.export(str(in_path))

            result = repair_mesh(in_path, out_path)
            self.assertTrue(out_path.is_file())
            self.assertTrue(result["is_watertight"])
            self.assertGreater(result["volume_mm3"], 7900.0)

            reloaded = inspect_mesh(out_path)
            self.assertTrue(reloaded["is_watertight"])
            self.assertGreater(reloaded["volume_mm3"], 7900.0)

    def test_plane_split_with_dowels_produces_two_watertight_halves(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            box = trimesh.creation.box(extents=[40.0, 20.0, 30.0])
            in_path = Path(tmp) / "block.stl"
            out_dir = Path(tmp) / "split"
            box.export(str(in_path))

            res = plane_split_mesh(
                in_path,
                out_dir,
                plane_origin=[0.0, 0.0, 0.0],
                plane_normal=[0.0, 0.0, 1.0],
                add_dowels=True,
                dowel_diameter_mm=4.0,
                dowel_depth_mm=6.0,
                dowel_clearance_mm=0.2,
                dowel_count=2,
            )
            self.assertEqual(res["dowels_added"], 2)
            self.assertTrue(Path(res["part_a_path"]).is_file())
            self.assertTrue(Path(res["part_b_path"]).is_file())
            self.assertTrue(res["part_a"]["is_watertight"])
            self.assertTrue(res["part_b"]["is_watertight"])
            self.assertGreater(res["part_a"]["volume_mm3"], 11000.0)
            self.assertGreater(res["part_b"]["volume_mm3"], 10000.0)

    def test_check_flags_build_volume_overflow_and_overhangs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            # Inverted pyramid-like overhang: a flat wide cap supported by a narrow stem.
            stem = trimesh.creation.box(extents=[10.0, 10.0, 20.0])
            stem.apply_translation([0.0, 0.0, 10.0])
            cap = trimesh.creation.box(extents=[60.0, 60.0, 6.0])
            cap.apply_translation([0.0, 0.0, 23.0])
            combined = trimesh.util.concatenate([stem, cap])
            path = Path(tmp) / "overhang.stl"
            combined.export(str(path))

            report = check_mesh(path, build_volume_mm=(50.0, 50.0, 50.0), overhang_deg=45.0)
            self.assertFalse(report["ok"])
            by_name = {c["name"]: c for c in report["checks"]}
            self.assertEqual(by_name["build_volume"]["verdict"], "fail")
            self.assertEqual(by_name["overhangs"]["verdict"], "warn")
            self.assertGreater(report["metrics"]["overhang_face_count"], 0)

    def test_stdio_jsonrpc_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            box = trimesh.creation.box(extents=[10.0, 10.0, 10.0])
            stl_path = Path(tmp) / "cube.stl"
            box.export(str(stl_path))

            with subprocess.Popen(
                [sys.executable, "-m", "mesh_worker.main"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                cwd=str(Path(__file__).resolve().parents[1]),
            ) as proc:
                try:
                    assert proc.stdout is not None and proc.stdin is not None
                    ready = json.loads(proc.stdout.readline())
                    self.assertEqual(ready.get("method"), "ready")

                    proc.stdin.write(
                        json.dumps(
                            {
                                "jsonrpc": "2.0",
                                "id": 1,
                                "method": "inspect",
                                "params": {"path": str(stl_path)},
                            }
                        )
                        + "\n"
                    )
                    proc.stdin.flush()
                    resp = json.loads(proc.stdout.readline())
                    self.assertEqual(resp["id"], 1)
                    self.assertTrue(resp["result"]["is_watertight"])
                    self.assertAlmostEqual(resp["result"]["volume_mm3"], 1000.0, places=1)

                    proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}) + "\n")
                    proc.stdin.flush()
                    bye = json.loads(proc.stdout.readline())
                    self.assertEqual(bye["result"], {"ok": True})
                    self.assertEqual(proc.wait(timeout=5), 0)
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
