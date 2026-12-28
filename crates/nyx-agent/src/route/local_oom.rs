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

/// What the engine's log says about the allocation that failed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OomReport {
    /// MB the largest failed allocation asked for, when a line says so.
    pub mb: Option<u64>,
    /// RAM ran out, not the GPU's memory.
    pub host: bool,
}

impl OomReport {
    pub fn parse(log: &str) -> Self {
        let failed: Vec<String> = log
            .lines()
            .map(str::to_ascii_lowercase)
            .filter(|l| autoconfig::oom_in_log(l) || l.contains("memory allocation of size"))
            .collect();
        let names = |l: &str, keys: &[&str]| keys.iter().any(|k| l.contains(k));
        // `CUDA_Host` and `Vulkan_Host` buffers are RAM the GPU can reach.
        let ram = |l: &str| names(l, &["cpu buffer", "cpu_", "_host", "hostmemory"]);
        let gpu = |l: &str| {
            let devices = ["cuda", "rocm", "hip", "vulkan", "metal", "sycl", "device"];
            !ram(l) && names(l, &devices)
        };
        let any = |test: &dyn Fn(&str) -> bool| failed.iter().any(|l| test(l));
        Self {
            mb: failed.iter().filter_map(|l| asked_mb(l)).max(),
            // Lines that name no memory follow either kind of failure, and so
            // does a `bad_alloc`, which means RAM only on its own.
            host: !any(&gpu)
                && (any(&ram)
                    || (!failed.is_empty()
                        && failed
                            .iter()
                            .all(|l| names(l, &["bad_alloc", "bad allocation"])))),
        }
    }

    /// Layers to move into RAM after this failure, out of `blocks`: what the
    /// allocation asked for, at least a tenth. At most a quarter, since a
    /// failed weight buffer asks for far more than it is short.
    pub(super) fn expert_layers(&self, experts_mb: Option<u64>, blocks: u32) -> u32 {
        let tenth = (blocks / 10).max(1);
        let per_layer = experts_mb.map(|e| e / u64::from(blocks.max(1)));
        self.mb
            .zip(per_layer.filter(|mb| *mb > 0))
            .map_or(tenth, |(mb, layer)| {
                u32::try_from(mb.div_ceil(layer)).unwrap_or(u32::MAX)
            })
            .clamp(tenth, (blocks / 4).max(tenth))
    }
}

/// The MB a (lowercase) failure line asked for: `of size 1048576` in bytes,
/// or `allocating 9000.00 MiB` and `size = 9000.00 MiB`.
fn asked_mb(line: &str) -> Option<u64> {
    let number = |after: &str| {
        let rest = line.split_once(after)?.1.trim_start();
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let n: f64 = rest[..end].trim_end_matches('.').parse().ok()?;
        Some((n, rest[end..].trim_start().starts_with("mib")))
    };
    ["of size ", "allocating ", "size = "]
        .iter()
        .find_map(|k| number(k))
        .map(|(n, mib)| if mib { n } else { n / 1_048_576.0 })
        .map(|mb| mb.ceil() as u64)
}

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

/// The last failure of each model, newest last: a smaller stand-in that fails
/// too must not hide the pick's.
static FAILED: Mutex<Vec<Failure>> = Mutex::new(Vec::new());

fn failures() -> std::sync::MutexGuard<'static, Vec<Failure>> {
    FAILED.lock().unwrap_or_else(|e| e.into_inner())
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
    let failure = Failure {
        model: model.to_path_buf(),
        launch: launch.clone(),
        key: key.to_string(),
        dir: dir.to_path_buf(),
        draft,
    };
    ran(model);
    failures().push(failure);
}

/// `model` ran, so its last failure no longer matters.
pub(super) fn ran(model: &Path) {
    failures().retain(|f| f.model != model);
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
            batch: l.batch,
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

/// The picked model's failure; another model's no longer matters. With no
/// pick to compare, the newest.
fn current(config_dir: &Path) -> Option<Failure> {
    let pick = super::local_sidecar::resolve_paths(config_dir).map(|p| p.model);
    let failures = failures();
    failures
        .iter()
        .rev()
        .find(|f| {
            pick.as_ref()
                .is_none_or(|p| super::local_sidecar::same_file(p, &f.model))
        })
        .cloned()
}

/// The fixes for the picked model when it ran out of memory, or `None`.
pub fn offer(config_dir: &Path) -> Option<Offer> {
    let failure = current(config_dir)?;
    failure.offer(failure.smaller(&super::local_sidecar::on_disk(config_dir)))
}

/// Save `fix` for the next launch.
pub fn apply(config_dir: &Path, fix: MemoryFix) -> Result<Next, String> {
    const GONE: &str = "That fix doesn't apply any more.";
    let failure = current(config_dir).ok_or(GONE)?;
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
