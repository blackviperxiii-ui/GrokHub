#!/usr/bin/env python3
"""Build a pinned mesh-worker archive for one platform.

PyInstaller onedir, then pack `mesh-worker` (or `mesh-worker.exe`) at the
archive root so `{config}/bin/mesh-worker` can spawn it. The archive name
matches `crates/nyx-core/data/mesh_worker_sidecar.json`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKER = ROOT / "sidecars" / "mesh-worker"
MANIFEST = ROOT / "crates" / "nyx-core" / "data" / "mesh_worker_sidecar.json"

PLATFORMS = {
    "linux-x86_64": {"format": "tar.gz", "entry": "mesh-worker"},
    "linux-aarch64": {"format": "tar.gz", "entry": "mesh-worker"},
    "windows-x86_64": {"format": "zip", "entry": "mesh-worker.exe"},
    "windows-aarch64": {"format": "zip", "entry": "mesh-worker.exe"},
    "macos-aarch64": {"format": "tar.gz", "entry": "mesh-worker"},
    "macos-x86_64": {"format": "tar.gz", "entry": "mesh-worker"},
}


def host_platform_key() -> str:
    system = platform.system().lower()
    machine = platform.machine().lower()
    arch = {
        "x86_64": "x86_64",
        "amd64": "x86_64",
        "aarch64": "aarch64",
        "arm64": "aarch64",
    }.get(machine)
    os_name = {"linux": "linux", "darwin": "macos", "windows": "windows"}.get(system)
    if not arch or not os_name:
        raise SystemExit(f"unsupported host {system}/{machine}")
    return f"{os_name}-{arch}"


def archive_name(key: str) -> str:
    spec = PLATFORMS[key]
    ext = "zip" if spec["format"] == "zip" else "tar.gz"
    return f"mesh-worker-{key}.{ext}"


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def pack_dir(src: Path, dest: Path, fmt: str, entry: str) -> None:
    binary = src / entry
    if not binary.is_file():
        raise SystemExit(f"missing entry {binary}")
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists():
        dest.unlink()
    if fmt == "zip":
        with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            for path in sorted(src.rglob("*")):
                if path.is_file():
                    zf.write(path, path.relative_to(src).as_posix())
        return
    with tarfile.open(dest, "w:gz") as tar:
        for path in sorted(src.rglob("*")):
            tar.add(path, arcname=path.relative_to(src).as_posix())


CUBE_MM = 20.0


def write_cube_3mf(path: Path, size: float = CUBE_MM) -> None:
    """Write a closed cube as a minimal 3MF package, without trimesh."""
    corners = [(x, y, z) for z in (0, 1) for y in (0, 1) for x in (0, 1)]
    quads = [(0, 2, 3, 1), (4, 5, 7, 6), (0, 1, 5, 4), (2, 6, 7, 3), (0, 4, 6, 2), (1, 3, 7, 5)]
    vertices = "".join(
        f'<vertex x="{x * size}" y="{y * size}" z="{z * size}"/>' for x, y, z in corners
    )
    triangles = "".join(
        f'<triangle v1="{a}" v2="{b}" v3="{c}"/><triangle v1="{a}" v2="{c}" v3="{d}"/>'
        for a, b, c, d in quads
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as package:
        package.writestr(
            "[Content_Types].xml",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>'
            "</Types>",
        )
        package.writestr(
            "_rels/.rels",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Target="/3D/3dmodel.model" Id="rel0" '
            'Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>'
            "</Relationships>",
        )
        package.writestr(
            "3D/3dmodel.model",
            '<?xml version="1.0" encoding="UTF-8"?>'
            '<model unit="millimeter" xml:lang="en-US" '
            'xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">'
            f'<resources><object id="1" type="model"><mesh><vertices>{vertices}</vertices>'
            f"<triangles>{triangles}</triangles></mesh></object></resources>"
            '<build><item objectid="1"/></build></model>',
        )


def check_cube(method: str, reply: dict) -> None:
    if "error" in reply:
        raise SystemExit(f"mesh-worker {method} of a 3MF cube failed: {reply['error'].get('message')}")
    result = reply.get("result") or {}
    extents = (result.get("bounds_mm") or {}).get("extents") or []
    if len(extents) != 3 or any(abs(float(e) - CUBE_MM) > 0.01 for e in extents):
        raise SystemExit(f"mesh-worker {method} of a 3MF cube measured {extents}")
    if not result.get("is_watertight"):
        raise SystemExit(f"mesh-worker {method} of a 3MF cube is not watertight")


def ping_worker(entry: Path | list[str]) -> None:
    """Start the worker, ping it, and have it inspect and repair a 3MF cube."""
    command = [str(entry)] if isinstance(entry, Path) else entry
    with tempfile.TemporaryDirectory(prefix="mesh-worker-smoke-") as tmp, tempfile.TemporaryFile(
        mode="w+", errors="replace"
    ) as errors:
        cube = Path(tmp) / "cube.3mf"
        repaired = Path(tmp) / "repaired.3mf"
        write_cube_3mf(cube)
        proc = subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=errors,
            text=True,
        )
        assert proc.stdin is not None and proc.stdout is not None
        watchdog = threading.Timer(90, proc.kill)
        watchdog.start()

        def receive() -> dict:
            while True:
                line = proc.stdout.readline()
                if not line:
                    errors.seek(0)
                    raise SystemExit(f"mesh-worker stopped during its smoke test: {errors.read()}")
                try:
                    return json.loads(line)
                except ValueError:
                    continue

        def call(number: int, method: str, **params: str) -> dict:
            request = {"jsonrpc": "2.0", "id": number, "method": method, "params": params}
            proc.stdin.write(json.dumps(request) + "\n")
            proc.stdin.flush()
            while True:
                reply = receive()
                if reply.get("id") == number:
                    return reply

        try:
            while receive().get("method") != "ready":
                pass
            if not (call(1, "ping").get("result") or {}).get("ok"):
                raise SystemExit("mesh-worker ping failed")
            check_cube("inspect", call(2, "inspect", path=str(cube)))
            check_cube("repair", call(3, "repair", input_path=str(cube), output_path=str(repaired)))
            if not repaired.is_file():
                raise SystemExit("mesh-worker repair of a 3MF cube wrote no file")
            call(4, "shutdown")
            proc.wait(timeout=10)
        finally:
            watchdog.cancel()
            proc.kill()
            proc.wait(timeout=10)
            proc.stdin.close()
            proc.stdout.close()


def pyinstaller_build(work: Path) -> Path:
    dist = work / "dist"
    build = work / "build"
    spec = work / "spec"
    cmd = [
        sys.executable,
        "-m",
        "PyInstaller",
        "--noconfirm",
        "--clean",
        "--onedir",
        "--name",
        "mesh-worker",
        "--distpath",
        str(dist),
        "--workpath",
        str(build),
        "--specpath",
        str(spec),
        "--paths",
        str(WORKER),
        "--collect-all",
        "manifold3d",
        "--collect-all",
        "trimesh",
        "--hidden-import",
        "mesh_worker",
        "--hidden-import",
        "mesh_worker.main",
        "--hidden-import",
        "mesh_worker.ops",
        "--hidden-import",
        "mesh_worker.split_fit",
        "--hidden-import",
        "mesh_worker.units",
        "--hidden-import",
        "mesh_worker.cad_brep",
        "--hidden-import",
        "networkx",
        "--hidden-import",
        "lxml.etree",
        "--hidden-import",
        "numpy",
        "--hidden-import",
        "manifold3d",
        str(WORKER / "run_mesh_worker.py"),
    ]
    subprocess.run(cmd, check=True, cwd=WORKER)
    out = dist / "mesh-worker"
    if not out.is_dir():
        raise SystemExit(f"PyInstaller did not write {out}")
    return out


def install_deps() -> None:
    subprocess.run(
        [
            sys.executable,
            "-m",
            "pip",
            "install",
            "--upgrade",
            "pip",
            "pyinstaller>=6.11",
            "manifold3d>=3.0",
            "trimesh>=4.4",
            "numpy>=1.26",
            "networkx>=3.0",
            "lxml>=5.0",
        ],
        check=True,
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=sorted(PLATFORMS), default=None)
    parser.add_argument("--out", type=Path, default=ROOT / "dist-mesh-worker")
    parser.add_argument("--skip-deps", action="store_true")
    parser.add_argument("--from-dir", type=Path, default=None, help="Pack an existing onedir")
    parser.add_argument("--skip-ping", action="store_true")
    args = parser.parse_args()

    key = args.platform or host_platform_key()
    spec = PLATFORMS[key]
    if args.from_dir is None and not args.skip_deps:
        install_deps()

    args.out.mkdir(parents=True, exist_ok=True)
    archive = args.out / archive_name(key)

    if args.from_dir is not None:
        packed = args.from_dir
        pack_dir(packed, archive, spec["format"], spec["entry"])
    else:
        with tempfile.TemporaryDirectory(prefix="mesh-worker-build-") as tmp:
            packed = pyinstaller_build(Path(tmp))
            entry = packed / spec["entry"]
            if not args.skip_ping:
                ping_worker(entry)
            pack_dir(packed, archive, spec["format"], spec["entry"])

    report = {
        "platform": key,
        "file": archive.name,
        "size": archive.stat().st_size,
        "sha256": sha256_file(archive),
        "format": spec["format"],
    }
    (args.out / f"{archive.name}.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
