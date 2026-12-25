from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

import trimesh

from mesh_worker.split_fit import split_to_fit


class SplitToFitTests(unittest.TestCase):
    def test_oversized_bar_splits_into_parts_that_fit_with_connectors(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            bar = trimesh.creation.box(extents=[400.0, 40.0, 40.0])
            src = Path(tmp) / "oversized.stl"
            out = Path(tmp) / "parts"
            bar.export(str(src))

            result = split_to_fit(
                src,
                out,
                build_volume_mm=(350.0, 350.0, 350.0),
                add_dowels=True,
                dowel_clearance_mm=0.2,
            )
            self.assertFalse(result["already_fits"])
            self.assertGreaterEqual(len(result["parts"]), 2)
            self.assertGreaterEqual(result["connectors"], 1)
            self.assertGreaterEqual(result["cuts"], 1)
            for part in result["parts"]:
                path = Path(part["path"])
                self.assertTrue(path.is_file(), part["path"])
                extents = part["extents_mm"]
                self.assertLessEqual(extents[0], 350.0)
                self.assertLessEqual(extents[1], 350.0)
                self.assertLessEqual(extents[2], 350.0)
                loaded = trimesh.load(str(path), force="mesh")
                self.assertTrue(loaded.is_watertight)
                self.assertGreater(float(loaded.volume), 0.0)

    def test_fitting_model_is_copied_without_a_cut(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cube = trimesh.creation.box(extents=[20.0, 20.0, 20.0])
            src = Path(tmp) / "small.stl"
            out = Path(tmp) / "parts"
            cube.export(str(src))
            result = split_to_fit(src, out, build_volume_mm=(350.0, 350.0, 350.0))
            self.assertTrue(result["already_fits"])
            self.assertEqual(len(result["parts"]), 1)
            self.assertEqual(result["connectors"], 0)
            self.assertEqual(result["cuts"], 0)


if __name__ == "__main__":
    unittest.main()
