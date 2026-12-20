//! Persistent local code graph: SQLite symbols, typed edges, incremental sync.
//!
//! `code_explore` (and tests) call [`explore`]. The DB lives under the config
//! dir, never inside the workspace. `repo_map` stays the in-memory ranked map.

mod extract;
mod query;
mod resolve;
mod schema;
mod sync;

use std::path::{Path, PathBuf};

pub use extract::PARSE_COUNT;
pub use query::{ExploreMode, ExploreRequest};
pub use sync::{mark_dirty, SyncStats};

/// Look up a symbol and return definition, callers, callees, and impact.
pub fn explore(
    workspace: &Path,
    config_dir: &Path,
    req: &ExploreRequest,
) -> Result<String, String> {
    if req.query.trim().is_empty() {
        return Err("query is required".into());
    }
    let root = workspace
        .canonicalize()
        .map_err(|e| format!("workspace: {e}"))?;
    let (conn, stats) = sync::sync_workspace(&root, config_dir)?;
    query::render(&conn, &root, req, &stats)
}

/// Absolute path of the SQLite cache for `workspace` under `config_dir`.
pub fn db_path(workspace: &Path, config_dir: &Path) -> PathBuf {
    let root = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let key = crate::tools::workspace_tools::workspace_key(&root);
    config_dir.join("code_graph").join(format!("{key}.sqlite"))
}

#[cfg(test)]
mod tests;
