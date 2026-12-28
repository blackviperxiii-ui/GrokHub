//! A model that ran out of memory, and what one click can do about it.
//!
//! `local_autoconfig::after_oom` already backs off by itself. When that isn't
//! enough, the failed launch is kept here and [`offer`] lists the
//! [`MemoryFix`]es that would change it. [`apply`] writes the fix where the
//! next launch already looks: the model's `autotune.json` record (which grows
//! back by itself after clean starts) or the pair's verdict.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_core::local_setup::LocalModel;
use serde::{Deserialize, Serialize};

use super::local_autoconfig::{self as autoconfig, LaunchArgs, Tuned};

/// The shortest context a fix goes down to.
const MIN_CTX: u32 = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemoryFix {
    DraftOff,
    LowerContext,
    MoreExpertsInRam,
    SmallerModel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FixButton {
    pub fix: MemoryFix,
    pub label: String,
}

/// The line and buttons for the last model that ran out of memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub line: String,
    pub fixes: Vec<FixButton>,
}

/// What the caller does once a fix is saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    Reload,
    /// Switch to this catalog model.
    Pick(&'static str),
}

/// A launch that ran out of memory after every automatic back-off.
#[derive(Debug, Clone)]
struct Failure {
    model: PathBuf,
    /// The last launch tried, its `autotune.json` key and folder.
    launch: LaunchArgs,
    key: String,
    dir: PathBuf,
    /// The verdict key and folder of the pair it drafted with.
    draft: Option<(String, PathBuf)>,
}

static LAST: Mutex<Option<Failure>> = Mutex::new(None);

fn last() -> std::sync::MutexGuard<'static, Option<Failure>> {
    LAST.lock().unwrap_or_else(|e| e.into_inner())
}

/// `launch` of `model` ran out of memory and nothing automatic is left. Not
/// kept during a game: its launch runs on the processor, and a fix would cap
/// the normal one to match.
pub(super) fn failed(model: &Path, launch: &LaunchArgs, key: &str, dir: &Path) {
    if super::local_gov::gpu_contended() || autoconfig::gaming_test() {
        return;
    }
    let draft = launch
        .draft
        .is_some()
        .then(super::local_spec::drafting_pair)
        .flatten();
    *last() = Some(Failure {
        model: model.to_path_buf(),
        launch: launch.clone(),
        key: key.to_string(),
        dir: dir.to_path_buf(),
        draft,
    });
}

/// `model` ran, so its last failure no longer matters.
pub(super) fn ran(model: &Path) {
    let mut last = last();
    if last.as_ref().is_some_and(|f| f.model == model) {
        *last = None;
    }
}

impl Failure {
    /// The failed launch with its layers placed by us, not by the engine.
    fn placed(&self) -> LaunchArgs {
        if self.launch.fit {
            autoconfig::fallback_from_fit(&self.launch)
        } else {
            self.launch.clone()
        }
    }

    fn lower_context(&self) -> Option<u32> {
        (self.launch.ctx > MIN_CTX).then(|| (self.launch.ctx / 2).max(MIN_CTX))
    }

    /// A quarter more of a mixture-of-experts model's layers keep their
    /// experts in RAM. A pair ignores that cap, so its drafter goes first.
    fn more_experts(&self) -> Option<u32> {
        let l = self.placed();
        let blocks = l.all_layers.saturating_sub(1);
        let now = l.n_cpu_moe.unwrap_or(0);
        (l.experts_mb.is_some() && l.draft.is_none() && !l.cpu_only && l.ngl > 0 && now < blocks)
            .then(|| (now + (blocks / 4).max(1)).min(blocks))
    }

    fn tuned(&self) -> Tuned {
        let l = self.placed();
        Tuned {
            ngl: l.ngl,
            n_cpu_moe: l.n_cpu_moe,
            ctx: l.ctx,
            kv: l.kv,
            cpu_only: l.cpu_only,
            clean: 0,
        }
    }

    fn offer(&self, smaller: Option<&LocalModel>) -> Option<Offer> {
        let button = |fix, label: String| FixButton { fix, label };
        let fixes: Vec<FixButton> = [
            self.draft
                .as_ref()
                .map(|_| button(MemoryFix::DraftOff, "Turn off the draft model".into())),
            self.lower_context().map(|ctx| {
                button(
                    MemoryFix::LowerContext,
                    format!("Shorten its memory of the chat to {ctx} tokens"),
                )
            }),
            self.more_experts().map(|_| {
                button(
                    MemoryFix::MoreExpertsInRam,
                    "Keep more of it in RAM (slower)".into(),
                )
            }),
            smaller.map(|m| button(MemoryFix::SmallerModel, format!("Use {} instead", m.name))),
        ]
        .into_iter()
        .flatten()
        .collect();
        let name = autoconfig::catalog_model_for(&self.model).map_or_else(
            || {
                self.model
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            },
            |m| m.name.to_string(),
        );
        (!fixes.is_empty()).then(|| Offer {
            line: format!("{name} ran out of memory. Pick a fix and it loads again."),
            fixes,
        })
    }

    fn smaller(&self, disk: &[(&'static LocalModel, PathBuf)]) -> Option<&'static LocalModel> {
        let file = super::local_swap::out_of_memory_stand_in(&self.model, disk)?;
        super::local_swap::catalog_for(&file)
    }
}

/// The fixes for the last model that ran out of memory, or `None`. Once
/// another model is the pick, the failure no longer matters.
pub fn offer(config_dir: &Path) -> Option<Offer> {
    let failure = last().clone()?;
    if super::local_sidecar::resolve_paths(config_dir)
        .is_some_and(|p| !super::local_sidecar::same_file(&p.model, &failure.model))
    {
        return None;
    }
    failure.offer(failure.smaller(&super::local_sidecar::on_disk(config_dir)))
}

/// Save `fix` for the next launch.
pub fn apply(config_dir: &Path, fix: MemoryFix) -> Result<Next, String> {
    const GONE: &str = "That fix doesn't apply any more.";
    let failure = last().clone().ok_or(GONE)?;
    let save = |t: Tuned| autoconfig::save_tuned(&failure.dir, &failure.key, &t);
    let next = match fix {
        MemoryFix::DraftOff => {
            let (key, dir) = failure.draft.as_ref().ok_or(GONE)?;
            super::local_spec::turn_off(dir, key).map_err(|e| e.to_string())?;
            Next::Reload
        }
        MemoryFix::LowerContext => {
            save(Tuned {
                ctx: failure.lower_context().ok_or(GONE)?,
                ..failure.tuned()
            })?;
            Next::Reload
        }
        MemoryFix::MoreExpertsInRam => {
            save(Tuned {
                n_cpu_moe: Some(failure.more_experts().ok_or(GONE)?),
                ..failure.tuned()
            })?;
            Next::Reload
        }
        MemoryFix::SmallerModel => {
            let disk = super::local_sidecar::on_disk(config_dir);
            Next::Pick(failure.smaller(&disk).ok_or(GONE)?.id)
        }
    };
    ran(&failure.model);
    Ok(next)
}

#[cfg(test)]
#[path = "local_oom_tests.rs"]
mod tests;
