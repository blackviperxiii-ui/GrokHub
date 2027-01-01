//! Print jobs as files: what is inside a 3MF, before any printer sees it.
//! Talking to a printer is [`crate::creality`]'s job.
//!
//! - [`paint`] reads and writes one triangle's `paint_color` code.
//! - [`painted`] finds those codes in a 3MF, names the filament behind each
//!   one, and puts them back after an edit.
//! - [`slicer`] runs the managed, pinned OrcaSlicer CLI out-of-process.
//! - [`engines`] lists the slicers to choose from and installs them on request.
//! - [`pipeline`] slices with the chosen engine and packs what it wrote.
//! - [`estimates`] reads the time, weight, length and cost of a sliced file.
//! - [`model_analysis`] measures what a model's shape asks of the slicer.
//! - [`profiles`] holds the presets, every setting and each printer's abilities.
//! - [`safety`] checks a job's settings before anything slices.
//! - [`session`] is the live slicer setup the person and the AI both edit.
//! - [`threemf`] provides native 3MF/STL I/O backed by `lib3mf` (MIT).
//! - [`mesh_worker`] drives the sealed Python geometry sidecar (`manifold3d` + `trimesh`).
//!
//! Clean room: written from published notes on the format and from files that
//! slicers saved. No slicer source was read or copied, and none may be: the
//! slicers that share this code are AGPL.

pub mod ai_review;
pub mod cad;
pub mod engines;
pub mod estimates;
pub mod gen3d;
mod layout;
mod learned;
pub mod mesh_worker;
pub mod model_analysis;
pub mod orient;
pub mod paint;
pub mod painted;
pub mod pip_detect;
pub mod pipeline;
pub mod plate;
pub mod plate_queue;
pub mod profiles;
pub mod recommend;
pub mod safety;
pub mod session;
mod slice_progress;
pub mod slicer;
pub mod split;
pub mod threemf;
pub mod uvtools;

#[cfg(test)]
mod cad_tests;
#[cfg(test)]
mod split_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod threemf_tests;
#[cfg(test)]
mod uvtools_tests;

pub use cad::{
    build_openscad_args, compile_openscad, download_openscad, export_repaired_3mf, find_openscad,
    openscad_asset_for, openscad_cli_path, openscad_installed, parse_bracket_spec,
    render_bracket_build123d, render_bracket_scad, run_cad_loop, run_mandatory_repair,
    validate_openscad_builds, BracketSpec, CadBackend, CadLoopConfig, CadLoopDrivers, CadLoopError,
    CadLoopOutcome, CritiqueFn, CritiqueVerdict, HostCadDrivers, IterationRecord, OpenScadError,
    OpenScadRequest, OpenScadResult, RepairGateError, RepairedMesh, OPENSCAD, OPENSCAD_VERSION,
};
pub use gen3d::{
    build_comfy_workflow, generate_and_repair, generate_raw_mesh, probe_comfyui, select_model,
    validate_loopback_base_url, ComfyUiStatus, Gen3dError, Gen3dLicenseKind, Gen3dLicensePolicy,
    Gen3dModel, Gen3dOutcome, DEFAULT_COMFYUI_URL, DEFAULT_GEN3D_MODEL_ID, GEN3D_MODELS,
};
pub use mesh_worker::{
    BrepCompileRequest, BrepCompileResult, CadCapabilities, MeshCheck, MeshCheckItem, MeshInspect,
    MeshRepair, MeshSplit, MeshWorkerClient, SplitRequest, WorkerError, WorkerLaunch,
};
pub use model_analysis::{
    analyze_with, layer1_clearance_mm, layer1_expand_fuse_mm, layer1_fuse_mm,
};
pub use estimates::{
    estimate_from_gcode, low_filament_from_ledger, read_estimates, read_gcode_comments,
    LowFilamentNotice, LowFilamentSource, PlateEstimate,
};
pub use painted::{extract_plate_gcode, Painted, PaintedFilament, PaintedSummary, SlicedFilament};
pub use profiles::{ProfileRegistry, ResolvedProfiles, WasteReduction};
pub use slice_progress::SliceProgress;
pub use slicer::{
    build_cli_args, export_stls, export_stls_args, slice_headless, slice_repaired, SliceError,
    SliceRequest, SliceResult, ORCA_SLICER, ORCA_VERSION,
};
pub use split::{
    split_on_host, split_oversized, HostDrivers, RouteSkip, SplitDrivers, SplitJob, SplitOutcome,
    SplitPart, SplitRoute, FALLBACK_ORDER, PLA_DOWEL_CLEARANCE_MM,
};
pub use threemf::{
    read_3mf, read_3mf_bytes, read_stl, stl_to_3mf, write_3mf, BoundsMm, MeshData, ThreeMfInfo,
};
pub use uvtools::{
    build_convert_args, build_extract_layers_args, build_issues_args, build_properties_args,
    collect_extracted_layers, download_uvtools, find_uvtools, inspect_resin_file,
    parse_issues_output, parse_properties_output, run_convert, run_extract_layers,
    run_print_issues, run_print_properties, uvtools_asset_for, uvtools_cli_path, uvtools_installed,
    validate_uvtools_builds, ConvertResult, ExtractedLayers, IssueCheckOptions, ResinInspection,
    ResinIssueItem, ResinIssueKind, ResinIssueReport, ResinProperties, UvtoolsBinary, UvtoolsError,
    UVTOOLS, UVTOOLS_ENV, UVTOOLS_VERSION,
};
