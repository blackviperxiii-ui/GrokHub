//! Cohesive domain `#[tauri::command]` groups extracted from `lib.rs`.
//! Handlers are registered in `lib.rs`'s `tauri::generate_handler![]`.

pub(crate) mod code;
pub(crate) mod connectors;
pub(crate) mod games;
pub(crate) mod imagine;
pub(crate) mod memory;
pub(crate) mod models;
pub(crate) mod pc;
pub(crate) mod privacy;
pub(crate) mod pulse;
pub(crate) mod skills;
