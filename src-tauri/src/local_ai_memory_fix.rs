//! One-click fixes for a local model that ran out of memory.

use std::path::Path;

use nyx_agent::route::local_crash::CrashAdvice;
use nyx_agent::route::local_oom::{self, MemoryFix, Next, Offer};
use nyx_agent::route::local_sidecar::{self, PreferredEnsure};

use super::LocalAiView;
use super::{load, max_threads, refreshed, save, set_manual_load_error, set_preferred_with};

/// Save one of [`LocalAiView::memory_fix`]'s fixes and load the model again.
pub fn apply_memory_fix(config_dir: &Path, fix: MemoryFix) -> Result<LocalAiView, String> {
    let next = local_oom::apply(config_dir, fix)?;
    local_sidecar::stop_global();
    nyx_agent::route::local::clear_start_error();
    let pick = match next {
        Next::Chain(first) => {
            return run_chain(
                config_dir,
                &first,
                local_sidecar::ensure_preferred,
                local_oom::chain_end,
                refreshed,
            );
        }
        Next::Pick(id) => id,
        Next::Reload => load(config_dir).preferred_model.trim().to_string(),
    };
    if !pick.is_empty() {
        return super::set_preferred(config_dir, &pick);
    }
    local_sidecar::clear_refusals();
    match local_sidecar::ensure_global(config_dir) {
        // Still too big: the page offers what is left.
        Err(err) if local_oom::offer(config_dir).is_none() => Err(err),
        _ => Ok(refreshed(config_dir)),
    }
}

/// Load `first`, whose start walks the rest of its fallback chain, and pin
/// the model the walk stopped at.
fn run_chain(
    config_dir: &Path,
    first: &str,
    ensure: impl FnOnce(&Path) -> Result<PreferredEnsure, String>,
    end: impl FnOnce() -> Option<String>,
    refresh: impl FnOnce(&Path) -> LocalAiView,
) -> Result<LocalAiView, String> {
    let mut failed = None;
    let started = set_preferred_with(
        config_dir,
        first,
        |dir| {
            let out = ensure(dir);
            if let Err(err) = &out {
                failed = Some(err.clone());
            }
            out
        },
        |_| (),
    );
    let reached = end();
    started?;
    if let Some(pick) = reached.filter(|p| p != first) {
        let mut config = load(config_dir).clamped(max_threads());
        config.preferred_model = pick;
        save(config_dir, &config)?;
        local_sidecar::clear_paths_cache();
        // The mismatch was only the walk moving past `first`.
        let elsewhere = failed.is_none()
            && local_sidecar::loaded().is_some()
            && !local_sidecar::loaded_matches_preferred(config_dir);
        if !elsewhere {
            set_manual_load_error(failed);
        }
    }
    Ok(refresh(config_dir))
}

/// The crash card beside the out-of-memory fixes, without repeating them.
pub(super) fn crash_advice(advice: CrashAdvice, fixes: Option<&Offer>) -> CrashAdvice {
    match fixes {
        Some(_) => advice.beside_memory_fixes(),
        None => advice,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_ai::{view_isolated, LocalAiConfig};

    fn models(tag: &str) -> (std::path::PathBuf, String, String) {
        let dir = std::env::temp_dir().join(format!(
            "nyx-memory-fix-{tag}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(dir.join("models")).unwrap();
        let file = |name: &str| {
            let p = dir.join("models").join(name);
            std::fs::write(&p, b"GGUF").unwrap();
            p.to_string_lossy().into_owned()
        };
        let (a, b) = (file("my-app-Q4_K_M.gguf"), file("my-app-Q3_K_M.gguf"));
        let config = LocalAiConfig {
            own_files: vec![a.clone(), b.clone()],
            ..LocalAiConfig::default()
        };
        save(&dir, &config).unwrap();
        (dir, a, b)
    }

    #[test]
    fn a_fallback_chain_pins_the_model_it_reached() {
        let (dir, a, b) = models("reached");
        let view = run_chain(
            &dir,
            &a,
            |d| {
                assert_eq!(load(d).preferred_model, a);
                Ok(PreferredEnsure::Mismatch)
            },
            || Some(b.clone()),
            view_isolated,
        )
        .unwrap();
        assert_eq!(view.config.preferred_model, b);
        assert_eq!(view.load_error, None);

        let oom = "the local model ran out of memory even with fewer GPU layers.";
        let view = run_chain(
            &dir,
            &a,
            |_| Err(oom.into()),
            || Some(b.clone()),
            view_isolated,
        )
        .unwrap();
        assert_eq!(view.config.preferred_model, b);
        assert_eq!(view.load_error.as_deref(), Some(oom));

        set_manual_load_error(None);
        local_sidecar::clear_paths_cache();
        let _ = std::fs::remove_dir_all(dir);
    }
}
