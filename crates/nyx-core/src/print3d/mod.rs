//! Print jobs as files: what is inside a 3MF, before any printer sees it.
//! Talking to a printer is [`crate::creality`]'s job.
//!
//! - [`paint`] reads and writes one triangle's `paint_color` code.
//! - [`painted`] finds those codes in a 3MF, names the filament behind each
//!   one, and puts them back after an edit.
//! - [`slicer`] runs the managed, pinned OrcaSlicer CLI out-of-process.
//! - [`threemf`] provides native 3MF/STL I/O backed by `lib3mf` (MIT).
//! - [`mesh_worker`] drives the sealed Python geometry sidecar (`manifold3d` + `trimesh`).
//!
//! Clean room: written from published notes on the format and from files that
//! slicers saved. No slicer source was read or copied, and none may be: the
//! slicers that share this code are AGPL.

pub mod mesh_worker;
pub mod paint;
pub mod painted;
pub mod profiles;
pub mod slicer;
pub mod split;
pub mod threemf;

#[cfg(test)]
mod split_tests;
#[cfg(test)]
mod tests;

pub use mesh_worker::{
    MeshCheck, MeshCheckItem, MeshInspect, MeshRepair, MeshSplit, MeshWorkerClient, SplitRequest,
    WorkerError, WorkerLaunch,
};
pub use profiles::{CrealityProfiles, ResolvedProfiles};
pub use slicer::{
    build_cli_args, export_stls, export_stls_args, slice_headless, SliceError, SliceRequest,
    SliceResult, ORCA_SLICER, ORCA_VERSION,
};
pub use split::{
    split_on_host, split_oversized, HostDrivers, RouteSkip, SplitDrivers, SplitJob, SplitOutcome,
    SplitPart, SplitRoute, FALLBACK_ORDER, K2_PLUS_BUILD_MM, PLA_DOWEL_CLEARANCE_MM,
};
pub use threemf::{
    read_3mf, read_3mf_bytes, read_stl, stl_to_3mf, write_3mf, BoundsMm, MeshData, ThreeMfInfo,
};
