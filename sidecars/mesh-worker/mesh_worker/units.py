"""The unit a 3MF file states. trimesh reports it but leaves the points as they are."""

from __future__ import annotations

import zipfile
from pathlib import Path
from xml.etree import ElementTree

UNIT_MM = {
    "micron": 0.001,
    "millimeter": 1.0,
    "centimeter": 10.0,
    "inch": 25.4,
    "foot": 304.8,
    "meter": 1000.0,
}


def _main_model(package: zipfile.ZipFile, names: dict[str, str]) -> str:
    """The model trimesh loads: the one the package points at, or the usual one."""
    if "_rels/.rels" in names:
        with package.open(names["_rels/.rels"]) as rels:
            for _, link in ElementTree.iterparse(rels):
                if link.get("Type", "").endswith("/3dmodel"):
                    return link.get("Target", "").strip("/").lower()
    return "3d/3dmodel.model"


def threemf_unit_mm(path: Path) -> float:
    """Millimetres in one unit of the 3MF at `path`. A file that states none is in millimetres."""
    with zipfile.ZipFile(path) as package:
        names = {name.lower(): name for name in package.namelist()}
        with package.open(names[_main_model(package, names)]) as model:
            _, root = next(ElementTree.iterparse(model, events=("start",)))
    name = root.get("unit", "millimeter")
    if name not in UNIT_MM:
        raise ValueError(f"unknown 3mf unit: {name}")
    return UNIT_MM[name]
