from __future__ import annotations

import importlib.util
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

WORKER = Path(__file__).resolve().parents[1]
SCRIPT = WORKER.parents[1] / "scripts" / "build-mesh-worker.py"


def _build_script():
    spec = importlib.util.spec_from_file_location("build_mesh_worker", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _entry(tmp: str, prelude: str = "") -> list[str]:
    launcher = Path(tmp) / "launch.py"
    launcher.write_text(
        f"import sys\nsys.path.insert(0, {str(WORKER)!r})\n"
        + textwrap.dedent(prelude)
        + "from mesh_worker.main import main\nraise SystemExit(main())\n"
    )
    return [sys.executable, str(launcher)]


class BuildSmokeTests(unittest.TestCase):
    def test_a_worker_that_reads_3mf_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            self.assertIsNone(_build_script().ping_worker(_entry(tmp)))

    def test_a_worker_without_lxml_fails_the_build(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            entry = _entry(tmp, "sys.modules['lxml'] = None\nsys.modules['lxml.etree'] = None\n")
            with self.assertRaises(SystemExit) as caught:
                _build_script().ping_worker(entry)
            self.assertIn("3MF", str(caught.exception))
            self.assertIn("inspect", str(caught.exception))

    def test_a_worker_that_cannot_repair_fails_the_build(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            entry = _entry(
                tmp,
                """
                import mesh_worker.main as server
                def broken(*args, **kwargs):
                    raise ValueError("no repair today")
                server.repair_mesh = broken
                """,
            )
            with self.assertRaises(SystemExit) as caught:
                _build_script().ping_worker(entry)
            self.assertIn("repair", str(caught.exception))
            self.assertIn("no repair today", str(caught.exception))


if __name__ == "__main__":
    unittest.main()
