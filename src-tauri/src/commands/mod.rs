//! Cohesive domain `#[tauri::command]` groups extracted from `lib.rs`.
//! Handlers are registered in `lib.rs`'s `tauri::generate_handler![]`.

pub(crate) mod channels;
pub(crate) mod chat_handoff;
pub(crate) mod chat_history;
pub(crate) mod chat_project;
pub(crate) mod code;
pub(crate) mod connectors;
#[cfg(desktop)]
pub(crate) mod desktop_nyx;
pub(crate) mod fleet;
pub(crate) mod games;
pub(crate) mod github_readiness;
pub(crate) mod held_followups;
pub(crate) mod imagine;
pub(crate) mod media;
pub(crate) mod memory;
pub(crate) mod models;
pub(crate) mod pc;
pub(crate) mod personal_locations;
pub(crate) mod personalities;
pub(crate) mod privacy;
pub(crate) mod pulse;
pub(crate) mod route_mode;
pub(crate) mod skills;
pub(crate) mod sync_categories;
pub(crate) mod updates;
pub(crate) mod workboard;
