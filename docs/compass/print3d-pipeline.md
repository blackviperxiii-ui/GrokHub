# Compass: 3D print preparation pipeline (print3d)

## Owns
- `crates/nyx-core/src/print3d/`: managed OrcaSlicer CLI runner, native 3MF/STL I/O (`lib3mf`), and sealed mesh-worker client.
- `sidecars/mesh-worker/`: out-of-process Python geometry worker (`manifold3d` + `trimesh`) over stdio JSON-RPC.
- `src-tauri/src/bg_runs.rs`: cancellable background job handle (`start_job`, `cancel_run`, `job_phase`).

## Quick commands
- `cargo test -p nyx-core --lib print3d --locked` and `tool_engine --locked`
- `cargo test --manifest-path src-tauri/Cargo.toml --lib bg_runs --locked`

## Key files
- `crates/nyx-core/src/print3d/slicer.rs`: `ORCA_SLICER`, `build_cli_args`, `slice_headless`.
- `crates/nyx-core/src/print3d/profiles.rs`: version-matched Creality data, exact preset selection and isolated `prepare_slice`.
- `crates/nyx-core/src/print3d/threemf.rs`: `read_3mf`, `write_3mf`, `read_stl`, `stl_to_3mf`.
- `crates/nyx-core/src/print3d/mesh_worker.rs` and `crates/nyx-core/data/mesh_worker_sidecar.json`.
- `crates/nyx-core/src/proc_util.rs`: `capture_cancellable`, `CaptureOutcome`.

## Change recipe
- Profile refresh: match `ORCA_VERSION`, regenerate with `scripts/bundle-creality-profiles.py`, and run the bundled K2 Plus live slice test.
- New slicer option: add to `SliceRequest` and `build_cli_args` using `--flag=0/1` form before `--`.
- New mesh-worker op: add to `sidecars/mesh-worker/mesh_worker/ops.py`, dispatch in `main.py`, wrap in `MeshWorkerClient`.

## What breaks it
- Linking or bundling AGPL-3.0 OrcaSlicer or GPL-3.0 PyMeshLab into Rust or `src-tauri/tauri.conf.json`.
- Omitting `--` before input file paths, or allowing `;` in `--load-settings` / `--load-filaments` paths.
- Spawning subprocesses without `nyx_core::proc_util::command` or `capture_cancellable`.

## What depends on it
- [creality](creality.md) consumes `JobFacts` from sliced `.3mf` plate gcode entries.

## Non-obvious
- Linux AppImages install as `{config}/bin/orcaslicer/orca-slicer` and set `APPIMAGE_EXTRACT_AND_RUN=1` without `/dev/fuse`.
- `paint_color` decoding stays separate from `crates/nyx-core/src/print3d/threemf.rs`.

## See also
- [print3d](print3d.md), [creality](creality.md), [matter-sidecar](matter-sidecar.md), [nyx-core](nyx-core.md)
