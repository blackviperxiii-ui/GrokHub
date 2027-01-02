# Compass: Parametric CAD & local Gen3D pipeline (cad)

## Owns
- `crates/nyx-core/src/print3d/cad.rs`: OpenSCAD CLI (`--backend=Manifold`), mandatory `RepairedMesh` gate, bracket generator, closed loop.
- `crates/nyx-core/src/print3d/gen3d.rs`: loopback-only ComfyUI ROCm Gen3D client, MIT default catalog, restricted-license guard.
- `crates/nyx-agent/src/tools/cad.rs`: deferred `"cad"` toolset (`cad_status`, `cad_compile`, `cad_gen3d`, `cad_repair_export`).
- `sidecars/mesh-worker/mesh_worker/cad_brep.py`: optional Apache-2.0 `build123d` B-Rep/STEP compilation in the mesh worker.

## Quick commands
- `cargo test -p nyx-core --lib print3d --locked`
- `cargo test -p nyx-agent --lib tools::cad --locked`

## Key files
- `crates/nyx-core/src/print3d/cad.rs`: `OPENSCAD`, `compile_openscad`, `run_mandatory_repair`, `export_repaired_3mf`, `run_cad_loop`.
- `crates/nyx-core/src/print3d/gen3d.rs`: `GEN3D_MODELS`, `select_model`, `probe_comfyui`, `generate_and_repair`.
- `crates/nyx-core/src/print3d/slicer.rs`: `slice_repaired` refuses tampered or unverified meshes before OrcaSlicer runs.
- `crates/nyx-agent/src/tools/cad.rs`, `crates/nyx-agent/src/tools/defs.rs`, `crates/nyx-agent/src/tools/registry.rs`.

## Change recipe
- New Gen3D model: add to `GEN3D_MODELS` in `crates/nyx-core/src/print3d/gen3d.rs`; keep non-MIT/restricted entries `default_safe: false`.
- New CAD RPC op: implement in `sidecars/mesh-worker/mesh_worker/cad_brep.py`, dispatch in `main.py`, wrap on `MeshWorkerClient`.

## What breaks it
- Linking or bundling GPL OpenSCAD (`FORBIDDEN_INSTALLER_NAMES` enforces exclusion from `src-tauri/tauri.conf.json`).
- Allowing non-loopback URLs in `validate_loopback_base_url` or skipping `run_mandatory_repair` before `.3mf` export / `slice_repaired`.

## What depends on it
- [print3d-pipeline](print3d-pipeline.md) supplies `MeshWorkerClient`, `threemf`, and `slice_headless`.

## Non-obvious
- `RepairedMesh` keeps its fields private and seals the SHA-256 of the repaired STL; any post-repair edit fails `verify_intact`. `cad_compile` compiles once and returns the error. `HostCadDrivers` never refines, and its template serves only bracket prompts. `ensure_openscad` and `ensure_uvtools` download the pinned build on first use through `Tool::install_on_first_use` in `crates/nyx-core/src/tool_engine.rs`. Mac builds keep their `.app` layout.
- `cad_gen3d` is listed only when ComfyUI's `/object_info` has a model's nodes, and `build123d` only when the worker reports it. The offline evals in `crates/nyx-agent/src/eval/ab.rs` hide both with `HideHostBackends`, so their golden report is the same on every computer. `hunyuan3d-2.1` is blocked unless `allow_restricted_models` is true and `region_code` is outside EU, UK, and KR.

## See also
- [print3d-pipeline](print3d-pipeline.md), [blender](blender.md), [creality](creality.md), [nyx-agent](nyx-agent.md)
