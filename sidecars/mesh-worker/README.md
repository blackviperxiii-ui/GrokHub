# Mesh worker sidecar

Out-of-process Python geometry worker driven by Rust over line-delimited stdio
JSON-RPC 2.0 (`inspect`, `repair`, `plane_split`, `split_to_fit`, `check`, `ping`, `shutdown`).

Dependencies are permissively licensed:
- `manifold3d` (Apache-2.0) for exact watertight booleans and plane splits
- `trimesh` (MIT) for mesh I/O, metrics, and repair helpers
- `numpy` (BSD-3-Clause)
- `networkx` (BSD-3-Clause) for `trimesh.repair` hole-filling and winding graphs
- `lxml` (BSD-3-Clause) for reading and writing 3MF files

If PyMeshLab (GPL-3.0) is ever added as an optional backend, it must stay
strictly out-of-process in this worker and never be linked into Rust binaries.

This worker is **not** bundled into the desktop installer (`src-tauri/tauri.conf.json`).
Nyx Agent downloads a pinned, SHA-256-sealed archive into `{config}/bin/mesh-worker`.

Build one platform archive with `python3 scripts/build-mesh-worker.py`.
The build fails unless the packaged worker inspects and repairs a 3MF cube.
The `Mesh worker` GitHub workflow publishes all six platform archives.

## Local development

```sh
python3 -m venv .venv
.venv/bin/pip install -e .
.venv/bin/python -m mesh_worker.main
.venv/bin/python -m unittest discover -s tests -v
```
