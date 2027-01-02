from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

import manifold3d as m3d
import numpy as np
import trimesh

from mesh_worker.ops import plane_split_mesh


def _box(size: tuple[float, float, float], at: tuple[float, float, float]) -> m3d.Manifold:
    return m3d.Manifold.cube(size).translate(at)


def _split(solid: m3d.Manifold, tmp: str, origin=(0.0, 0.0, 200.0), normal=(0.0, 0.0, 1.0)):
    mesh = solid.to_mesh()
    src = Path(tmp) / "part.stl"
    trimesh.Trimesh(
        vertices=np.asarray(mesh.vert_properties[:, :3]),
        faces=np.asarray(mesh.tri_verts),
    ).export(str(src))
    return plane_split_mesh(src, Path(tmp) / "out", plane_origin=origin, plane_normal=normal)


def _bodies(path: str) -> int:
    mesh = trimesh.load(path, force="mesh")
    solid = m3d.Manifold(
        m3d.Mesh(
            vert_properties=np.asarray(mesh.vertices, dtype=np.float32),
            tri_verts=np.asarray(mesh.faces, dtype=np.uint32),
        )
    )
    return len(solid.decompose())


class DowelPlacementTests(unittest.TestCase):
    def _channel(self) -> m3d.Manifold:
        # 100 x 100 x 400 U-channel with 20 mm walls, open toward +Y.
        return _box((100, 100, 400), (0, 0, 0)) - _box((60, 100, 402), (20, 20, -1))

    def test_dowels_in_a_u_channel_sit_inside_its_walls(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            res = _split(self._channel(), tmp)
            self.assertEqual(res["dowels_added"], 2)
            self.assertEqual(_bodies(res["part_a_path"]), 1)
            self.assertEqual(_bodies(res["part_b_path"]), 1)
            for x, y, z in res["dowel_centers_mm"]:
                self.assertAlmostEqual(z, 200.0)
                in_left = 2.0 < x < 18.0 and 2.0 < y < 98.0
                in_right = 82.0 < x < 98.0 and 2.0 < y < 98.0
                in_base = 2.0 < y < 18.0 and 2.0 < x < 98.0
                self.assertTrue(in_left or in_right or in_base, (x, y))
            a, b = (np.array(c) for c in res["dowel_centers_mm"])
            self.assertGreater(float(np.linalg.norm(a - b)), 40.0)
            # Both sockets are cut out of the lower half.
            self.assertLess(res["part_b"]["volume_mm3"], 5200.0 * 200.0 - 150.0)

    def test_dowels_follow_a_tilted_cut(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            res = _split(self._channel(), tmp, origin=(50.0, 50.0, 200.0), normal=(0.3, 0.2, 1.0))
            self.assertEqual(res["dowels_added"], 2)
            self.assertEqual(_bodies(res["part_a_path"]), 1)
            self.assertEqual(_bodies(res["part_b_path"]), 1)
            for x, y, _ in res["dowel_centers_mm"]:
                self.assertTrue(x < 19.0 or x > 81.0 or y < 19.0, (x, y))

    def test_a_solid_box_keeps_its_two_centered_dowels(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            res = _split(_box((100, 60, 400), (0, 0, 0)), tmp)
            self.assertEqual(res["dowels_added"], 2)
            centers = sorted(res["dowel_centers_mm"])
            self.assertAlmostEqual(centers[0][0], 3.78, places=2)
            self.assertAlmostEqual(centers[1][0], 96.22, places=2)
            self.assertAlmostEqual(centers[0][1], 30.0)

    def test_a_half_too_thin_for_a_socket_gets_no_dowels(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            res = _split(_box((100, 60, 400), (0, 0, 0)), tmp, origin=(0.0, 0.0, 3.0))
            self.assertEqual(res["dowels_added"], 0)
            self.assertAlmostEqual(res["part_b"]["volume_mm3"], 18000.0, places=0)


if __name__ == "__main__":
    unittest.main()
