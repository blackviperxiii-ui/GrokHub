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
import time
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


def ping_worker(entry: Path) -> None:
    proc = subprocess.Popen(
        [str(entry)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    assert proc.stdin is not None and proc.stdout is not None
    try:
        deadline = time.time() + 30
        ready = False
        while time.time() < deadline:
            line = proc.stdout.readline()
            if not line:
                break
            compact = line.replace(" ", "")
            if '"method":"ready"' in compact:
                ready = True
                proc.stdin.write('{"jsonrpc":"2.0","id":1,"method":"ping","params":{}}\n')
                proc.stdin.flush()
                continue
            if ready and ('"ok":true' in compact or '"ok": true' in line):
                proc.stdin.write('{"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}\n')
                proc.stdin.flush()
                return
        err = proc.stderr.read() if proc.stderr else ""
        raise SystemExit(f"mesh-worker ping failed: ready={ready} {err}")
    finally:
        proc.kill()
        proc.wait(timeout=10)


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
