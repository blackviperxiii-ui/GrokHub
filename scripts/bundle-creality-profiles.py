#!/usr/bin/env python3
"""Pack the pinned OrcaSlicer Creality JSON data; no slicer source/code is included."""
import gzip
import json
import pathlib
import subprocess
import sys

PIN = "74449c731fb5ebcbb13dd950aa2016feef83a76c"
VERSION = "v2.5.4"
src = pathlib.Path(sys.argv[1]).resolve(strict=True)
if subprocess.check_output(["git", "-C", str(src), "rev-parse", "HEAD"], text=True).strip() != PIN:
    raise SystemExit("Wrong OrcaSlicer source commit")
profiles = src / "resources/profiles"
index = json.loads((profiles / "Creality.json").read_text(encoding="utf-8"))
data = {"version": VERSION, "commit": PIN, "index": index, "profiles": {}}
for section in ("machine_model_list", "machine_list", "process_list", "filament_list"):
    for entry in index[section]:
        relative = pathlib.PurePosixPath(entry["sub_path"])
        if relative.is_absolute() or ".." in relative.parts:
            raise ValueError(relative)
        path = (profiles / "Creality" / relative).resolve(strict=True)
        if not path.is_relative_to(profiles / "Creality"):
            raise ValueError(path)
        # Verify each actual file is the pinned Git blob (not a dirty working copy).
        raw = subprocess.check_output(["git", "-C", str(src), "show", f"{PIN}:resources/profiles/Creality/{relative}"])
        if path.read_bytes() != raw:
            raise ValueError(f"Modified pinned profile {relative}")
        data["profiles"][str(relative)] = json.loads(raw)
if json.loads(subprocess.check_output(["git", "-C", str(src), "show", f"{PIN}:resources/profiles/Creality.json"])) != index:
    raise ValueError("Modified pinned index")
out = pathlib.Path(__file__).resolve().parents[1] / "crates/nyx-core/data/print3d/creality"
raw = json.dumps(data, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
(out / "profiles.json.gz").write_bytes(gzip.compress(raw, compresslevel=9, mtime=0))
(out / "LICENSE.txt").write_bytes(subprocess.check_output(["git", "-C", str(src), "show", f"{PIN}:LICENSE.txt"]))
print(f"{len(data['profiles'])} profiles, {len(raw)} bytes JSON")
