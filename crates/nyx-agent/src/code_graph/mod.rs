//! Persistent local code graph: SQLite symbols, typed edges, incremental sync.
//!
//! `code_explore` (and tests) call [`explore`]. The DB lives under the config
//! dir, never inside the workspace. `repo_map` stays the in-memory ranked map.
//!
//! Indexing runs on a background thread ([`warm_up`] starts it early). A
//! query that can't wait for all of it answers from what is indexed.

mod background;
pub(crate) mod extract;
mod query;
mod resolve;
pub(crate) mod sampling;
mod schema;
mod search;
mod sync;
mod walk;

use std::path::{Path, PathBuf};

pub use background::{cancel_indexing, is_indexing, warm_up};
#[cfg(test)]
pub(crate) use background::{
    hold as hold_index, release as release_index, wait_held as wait_index_held,
};
pub use extract::PARSE_COUNT;
pub use query::{ExploreMode, ExploreRequest};
pub(crate) use search::{split as split_words, stem as stem_word};
pub(crate) use sync::in_parallel;
pub use sync::{mark_dirty, SyncStats};

/// Look up a symbol and return definition, callers, callees, and impact.
pub fn explore(
    workspace: &Path,
    config_dir: &Path,
    req: &ExploreRequest,
) -> Result<String, String> {
    explore_until(workspace, config_dir, req, &|| false)
}

/// [`explore`] that stops waiting when `stop` says so. Indexing goes on.
pub fn explore_until(
    workspace: &Path,
    config_dir: &Path,
    req: &ExploreRequest,
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    let path = req.path.as_deref().map(str::trim).filter(|p| !p.is_empty());
    let query = req.query.trim();
    if req.mode == ExploreMode::Outline {
        if path.is_none() {
            return Err("path is required when mode is outline".into());
        }
    } else if query.is_empty() {
        return Err("query is required".into());
    }
    let root = workspace
        .canonicalize()
        .map_err(|e| format!("workspace: {e}"))?;
    let mut focus = Vec::new();
    if let Some(p) = path {
        focus.push(p.to_string());
    }
    if !query.is_empty()
        && (query.contains('/')
            || query.contains('\\')
            || extract::Lang::from_path(Path::new(query)).is_some())
    {
        focus.push(query.to_string());
    }
    background::answer(
        &root,
        config_dir,
        req,
        &focus,
        background::budget(&root, config_dir),
        stop,
    )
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
mod background_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod tests;
