"""Unit tests for the unit a 3MF file states."""

from __future__ import annotations

import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from mesh_worker.units import threemf_unit_mm


class UnitTests(unittest.TestCase):
    def unit_mm(self, attrs: str) -> float:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "part.3mf"
            with zipfile.ZipFile(path, "w") as package:
                package.writestr("3D/Objects/part.model", '<model unit="foot"/>')
                package.writestr("3D/3dmodel.model", f'<?xml version="1.0"?><model{attrs} xmlns="x"></model>')
            return threemf_unit_mm(path)

    def test_reads_every_unit_and_defaults_to_millimetres(self) -> None:
        self.assertEqual(self.unit_mm(""), 1.0)
        for unit, mm in {
            "micron": 0.001,
            "millimeter": 1.0,
            "centimeter": 10.0,
            "inch": 25.4,
            "foot": 304.8,
            "meter": 1000.0,
        }.items():
            self.assertEqual(self.unit_mm(f' unit="{unit}"'), mm)

    def test_reads_the_model_the_package_points_at(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "part.3mf"
            with zipfile.ZipFile(path, "w") as package:
                package.writestr("3D/other.model", '<model unit="inch"/>')
                package.writestr("3D/Main.model", '<!-- <model unit="inch"> --><model unit="foot"/>')
                package.writestr(
                    "_rels/.rels",
                    '<Relationships xmlns="r"><Relationship Type="x/thumbnail" Target="/a.png"/>'
                    '<Relationship Type="x/3dmodel" Target="/3D/Main.model"/></Relationships>',
                )
            self.assertEqual(threemf_unit_mm(path), 304.8)

    def test_refuses_a_unit_the_format_does_not_have(self) -> None:
        with self.assertRaisesRegex(ValueError, "parsec"):
            self.unit_mm(' unit="parsec"')


if __name__ == "__main__":
    unittest.main()
