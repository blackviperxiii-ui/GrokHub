//! Runs [`grokhub_core::model_lifecycle`] in the app: after a catalog update
//! replaces or drops a model, install its successor when the old one is
//! installed here, and remove a dropped model nothing uses. The work and its
//! rules are in the core module; this file only says what this app has in
//! use, where the folders are and how to download.

use std::path::{Path, PathBuf};

use grokhub_agent::route::local_sidecar;
use grokhub_core::local_setup::LocalModel;
use grokhub_core::model_download::Fetch;
use grokhub_core::model_lifecycle::{self as ml, Dirs, Env, Folder};

use crate::local_engine::{self, HfFetch};

/// How long a notice stays in the model library.
pub const NOTICE_WINDOW_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
/// Most notices the model library shows.
pub const NOTICES_SHOWN: usize = 5;

struct App<'a> {
    config_dir: &'a Path,
    fetch: HfFetch,
}

/// The models folders: the shared one in the home folder and the default one
/// under the config folder.
pub(crate) fn dirs(config_dir: &Path) -> Dirs {
    let mut models: Vec<PathBuf> = crate::local_ai::models_dir().into_iter().collect();
    let default = config_dir.join("models");
    if !models.contains(&default) {
        models.push(default);
    }
    Dirs {
        models,
        drafters: local_engine::drafters_dir(config_dir),
    }
}

impl Env for App<'_> {
    fn fetch(&self) -> &dyn Fetch {
        &self.fetch
    }

    fn lookup(&self, id: &str) -> Option<&'static LocalModel> {
        ml::catalog_lookup(self.config_dir, id)
    }

    fn keeps(&self, folder: Folder, file: &str) -> bool {
        ml::catalog_keeps(self.config_dir, folder, file)
    }

    fn in_use(&self, files: &[PathBuf]) -> bool {
        let loaded = local_sidecar::loaded();
        if loaded.as_ref().is_some_and(|l| files.contains(&l.model)) {
            return true;
        }
        if local_sidecar::find_model(self.config_dir).is_some_and(|m| files.contains(&m)) {
            return true;
        }
        // A drafter's pairing isn't tracked per file: while a model is
        // loaded, drafters stay.
        let drafters = local_engine::drafters_dir(self.config_dir);
        loaded.is_some() && files.iter().any(|f| f.starts_with(&drafters))
    }

    fn release(&self, files: &[PathBuf]) -> bool {
        match local_sidecar::loaded() {
            Some(l) if files.contains(&l.model) => {
                local_sidecar::unload_for_opts("model replaced by a catalog update", &l.model, true)
            }
            _ => true,
        }
    }

    fn free_mb(&self, dir: &Path) -> Option<u64> {
        crate::local_ai::free_disk_mb(&crate::local_ai::existing(dir))
    }

    fn online(&self) -> bool {
        grokhub_core::offline::refuse().is_ok()
    }
}

/// One pass over the models a catalog update changed or dropped. The notices
/// are returned, and kept for the model library.
pub fn run(config_dir: &Path, now_ms: u64) -> Vec<String> {
    if ml::pending(config_dir).is_empty() {
        return Vec::new();
    }
    let app = App {
        config_dir,
        fetch: HfFetch,
    };
    ml::run(config_dir, &dirs(config_dir), &app, now_ms)
}

/// What the model library says about the last replacements and clean-ups.
pub fn notices(config_dir: &Path, now_ms: u64) -> Vec<String> {
    ml::recent_notices(config_dir, now_ms, NOTICE_WINDOW_MS, NOTICES_SHOWN)
}

#[cfg(test)]
mod tests;
