# Compass: 3D print preparation pipeline (print3d)

## Owns
- `crates/nyx-core/src/print3d/`: OrcaSlicer CLI, native 3MF/STL I/O (`lib3mf`), mesh-worker client, oversized-model split.
- `sidecars/mesh-worker/`: out-of-process Python geometry worker (`manifold3d` + `trimesh`) over stdio JSON-RPC.
- `src-tauri/src/bg_runs.rs`: cancellable background job handle (`start_job`, `cancel_run`, `job_phase`).
## Quick commands
- `cargo test -p nyx-core --lib print3d --locked` and `tool_engine --locked`; `cargo test --manifest-path src-tauri/Cargo.toml --lib bg_runs --locked`

## Key files
- `crates/nyx-core/src/print3d/slicer.rs`: `ORCA_SLICER`, `build_cli_args`, `slice_headless`, `slice_with_progress`, `export_stls`. `crates/nyx-core/src/print3d/slice_progress.rs` reads the CLI's `--pipe` progress. `crates/nyx-core/src/print3d/profiles.rs`: bundled Creality presets and `starting_presets`; `crates/nyx-core/src/print3d/profiles/tuning.rs`: purpose, easy-removal supports and brim, and a measured pressure advance. `crates/nyx-agent/src/tools/print3d_prepare.rs`: agent tools for listing, inspecting and repairing models, choosing profiles and slicing. `slice_library_models` there also runs the Slicer tab's job in `src-tauri/src/print_lab/slice.rs`. Repair and slice publish new copies; `src-tauri/src/print_lab.rs` forwards each save to the UI as `print-lab://output-written`.
- `crates/nyx-core/src/print3d/plate.rs`: reversible plate copies. `src-tauri/src/print_lab/plate.rs` saves them to the library; `ui/src/features/print-lab/PlateTools.tsx` provides Move, Rotate, Scale, Lay on face, Auto-Orient, Arrange and Convert units. `crates/nyx-core/src/print3d/split.rs`: `FALLBACK_ORDER`, `split_oversized`, `split_on_host`. `src-tauri/src/print_lab/library.rs` and `src-tauri/src/print_lab/trash.rs`: the model library and Recently deleted. A deleted model keeps its library path under `print-lab-trash/<ms>-<n>/`, so Restore puts split parts back in their folder.
- `crates/nyx-core/src/print3d/threemf.rs`: `read_3mf`, `write_3mf`, `read_stl`, `stl_to_3mf`. `read_3mf` sizes files with `Layout` in `crates/nyx-core/src/print3d/layout.rs`, the parts of a 3MF and where each sits.
- `crates/nyx-core/src/pulse_models.rs`: persistent SQLite index keyed by BLAKE3 content hash, with 3MF metadata and geometry cues. `crates/nyx-core/src/model_drop.rs` discovers files in Downloads and the folders listed in `{config}/pulse-models.json` and groups multi-part folders into Model Packs. The opt-in model-drop helper runs the scan. `crates/nyx-core/src/print3d/threemf.rs` `profile_3mf` reads 3MF metadata, thumbnails and paint after checking archive paths. `crates/nyx-core/src/pulse_models_visual.rs`: permanent `pulse_model_visuals` table in the same SQLite database, keyed by content hash. `ui/src/features/pulse-models/` renders a four-view clay contact sheet and a thumbnail for STL, OBJ, GLB and 3MF; `src-tauri/src/pulse_models/` attaches previews to model-drop cards and requests tags through `crates/nyx-agent/src/route/local_vision.rs`. Local vision runs first; online fallback requires `{config}/vision_helper.toml` to set `enabled = true`. Without a vision model, previews remain and tagging is retried later.
- `crates/nyx-core/src/print3d/mesh_worker.rs`, `crates/nyx-core/data/mesh_worker_sidecar.json`, `scripts/build-mesh-worker.py`, `.github/workflows/mesh-worker.yml`. Print Lab and CAD call `ensure_installed` to fetch the pinned archive, check SHA-256, then seal. Only a sealed install counts as ready. Print Lab Split tries the routes that do not need the worker first, then downloads. `src-tauri/src/print_lab/mesh_jobs.rs` bounds viewport mesh work and cancels obsolete checks. Python (`dev_python`) still runs the worker from a source checkout. Tests use `crates/nyx-core/src/test_support/mesh_worker.rs`. `ui/src/features/print-lab/SliceForm.tsx` and `ui/src/features/print-lab/useSliceJob.ts`: pick presets, start, follow and stop a slice. `ui/src/features/print-lab/SlicerTab.tsx` and `ui/src/features/print-lab/GcodePreview.tsx`: open local `.gcode` and `.gcode.3mf` files and preview layers and moves. `ui/src/features/print-lab/gcodePreview.worker.ts` parses files and calculates filament usage off the main thread. `crates/nyx-core/src/print3d/uvtools.rs`: out-of-process `UVtoolsCmd` runner for resin inspection, layer PNG preview extraction, and conversion.

- `crates/nyx-core/src/pulse_print3d.rs`: maps identified local models to `print3d:subject:…`, `print3d:style:…` and `print3d:tech:fdm|resin` traits, and builds official discovery requests. `src-tauri/src/pulse_models/discovery.rs` runs every six hours when model detection is on, posting up to four deduplicated models. GitHub Search needs no key. Optional settings in `{config}/pulse-print3d.json`: `enabled` (default `true`), `include_paid` (default `false`), `thingiverse_token`, `myminifactory_key`, `cults3d_username` and `cults3d_api_key`. Credentials can also come from `THINGIVERSE_TOKEN`, `MYMINIFACTORY_API_KEY`, `CULTS3D_USERNAME` and `CULTS3D_API_KEY`. MakerWorld, Printables, Thangs, Creality Cloud and MakerOnline are outbound search links only, saved in `PulseMeta.print3d.searchChips`.
- `crates/nyx-core/src/pulse_print3d_view.rs` builds the details for Pulse's 3D Prints tab (`ui/src/features/pulse-prints/`). `src-tauri/src/pulse_prints/` copies a downloaded model or fetches one from GitHub or Thingiverse into Print Lab; other providers ask the user to choose a downloaded file.
## Change recipe
- Profile refresh: match `ORCA_VERSION`, regenerate with `scripts/bundle-creality-profiles.py`, and run the bundled K2 Plus live slice test.
- New slicer option: add to `SliceRequest` and `build_cli_args` using `--flag=0/1` form before `--`.
- New mesh-worker op: add to `sidecars/mesh-worker/mesh_worker/ops.py` or `split_fit.py`, dispatch in `main.py`, wrap in `MeshWorkerClient`.

## What breaks it
- Linking AGPL-3.0 OrcaSlicer, AGPL-3.0 UVtools, GPL-3.0 EasySlice Print, or GPL-3.0 PyMeshLab into Rust or `src-tauri/tauri.conf.json`.
- Omitting `--` before input file paths, allowing `;` in profile paths, spawning without `capture_cancellable`, or purchasing Cleave.

## What depends on it
- [creality](creality.md) consumes `JobFacts` from sliced `.3mf` plate gcode entries.

## Non-obvious
- `lib3mf` only writes 3MF here. It refuses files with a slicer's own attributes, such as `paint_color`, so `layout.rs` reads them.
- Only the Linux CLI writes `--pipe` progress; elsewhere the Slicer tab shows a bar without a percent. A filament sliced with a measured pressure advance carries the note `manual pressure advance`. `JobFacts` reads it and preflight then sends `enableSelfTest: 0`, because calibration would replace the number.
- Linux AppImages install as `{config}/bin/orcaslicer/orca-slicer` and set `APPIMAGE_EXTRACT_AND_RUN=1` without `/dev/fuse`.
- Fallback after a too-large model: designer pre-split, Orca export, manifold plane split, EasySlice, then Cleave GUI co-pilot.
## See also
- [print3d](print3d.md), [creality](creality.md), [matter-sidecar](matter-sidecar.md), [nyx-core](nyx-core.md)
