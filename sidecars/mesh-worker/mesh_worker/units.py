"""The unit a 3MF file states. trimesh reports it but leaves the points as they are."""

from __future__ import annotations

import re
import zipfile
from pathlib import Path

UNIT_MM = {
    "micron": 0.001,
    "millimeter": 1.0,
    "centimeter": 10.0,
    "inch": 25.4,
    "foot": 304.8,
    "meter": 1000.0,
}


def threemf_unit_mm(path: Path) -> float:
    """Millimetres in one unit of the 3MF at `path`. A file that states none is in millimetres."""
    with zipfile.ZipFile(path) as package:
        mains = [n for n in package.namelist() if re.fullmatch(r"3D/[^/]*\.model", n)]
        xml = package.read(mains[0]).decode("utf-8", "replace") if mains else ""
    tag = re.search(r"<(?:\w+:)?model\s[^>]*>", xml)
    unit = re.search(r"\sunit\s*=\s*[\"']([^\"']*)[\"']", tag[0]) if tag else None
    name = unit[1] if unit else "millimeter"
    if name not in UNIT_MM:
        raise ValueError(f"unknown 3mf unit: {name}")
    return UNIT_MM[name]
