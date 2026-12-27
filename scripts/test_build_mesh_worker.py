#!/usr/bin/env python3
"""Pack a fake onedir and check archive names, entry, size, and SHA-256."""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "build-mesh-worker.py"


def run_pack(platform: str, src: Path, out: Path) -> dict:
    proc = subprocess.run(
        [
            sys.executable,
            str(SCRIPT),
            "--platform",
            platform,
            "--from-dir",
            str(src),
            "--out",
            str(out),
            "--skip-deps",
            "--skip-ping",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(proc.stdout.strip().splitlines()[-1])


class PackMeshWorker(unittest.TestCase):
    def test_linux_tarball_keeps_the_entry_and_hash(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "onedir"
            src.mkdir()
            (src / "mesh-worker").write_bytes(b"#!/bin/sh\necho worker\n")
            (src / "_internal").mkdir()
            (src / "_internal" / "lib.txt").write_text("lib\n", encoding="utf-8")
            out = Path(tmp) / "out"
            report = run_pack("linux-x86_64", src, out)
            archive = out / "mesh-worker-linux-x86_64.tar.gz"
            self.assertEqual(report["file"], "mesh-worker-linux-x86_64.tar.gz")
            self.assertEqual(report["size"], archive.stat().st_size)
            digest = hashlib.sha256(archive.read_bytes()).hexdigest()
            self.assertEqual(report["sha256"], digest)
            with tarfile.open(archive, "r:gz") as tar:
                names = set(tar.getnames())
            self.assertIn("mesh-worker", names)
            self.assertIn("_internal/lib.txt", names)

    def test_windows_zip_uses_the_exe_name(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "onedir"
            src.mkdir()
            (src / "mesh-worker.exe").write_bytes(b"MZ fake")
            out = Path(tmp) / "out"
            report = run_pack("windows-x86_64", src, out)
            archive = out / "mesh-worker-windows-x86_64.zip"
            self.assertEqual(report["file"], archive.name)
            with zipfile.ZipFile(archive) as zf:
                self.assertIn("mesh-worker.exe", zf.namelist())

    def test_missing_entry_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "onedir"
            src.mkdir()
            (src / "readme.txt").write_text("no binary\n", encoding="utf-8")
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "--platform",
                    "linux-x86_64",
                    "--from-dir",
                    str(src),
                    "--out",
                    str(Path(tmp) / "out"),
                    "--skip-deps",
                    "--skip-ping",
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("missing entry", proc.stderr + proc.stdout)


if __name__ == "__main__":
    unittest.main()
