# SPDX-License-Identifier: GPL-3.0-or-later
"""Headless: read one file and write what is in it to the job folder.

    blender ... --python inspect.py -- <job folder>
"""

import json
import sys
from pathlib import Path

job = Path(sys.argv[-1])
sys.path.insert(0, str(job))

import scene  # noqa: E402

ask = json.loads((job / "ask.json").read_text(encoding="utf-8"))
found = scene.open_file(ask["file"])
(job / "answer.json").write_text(json.dumps({**scene.summary(), **found}), encoding="utf-8")
