//! A model that ran out of memory, and what one click can do about it.
//!
//! `local_autoconfig::after_oom` already backs off by itself. When that isn't
//! enough, the failed launch is kept here and [`offer`] lists the
//! [`MemoryFix`]es that would change it. [`apply`] writes the fix where the
//! next launch already looks: the model's `autotune.json` record (which grows
//! back by itself after clean starts) or the pair's verdict.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::local_autoconfig::{self as autoconfig, LaunchArgs, Tuned};

#[path = "local_oom_fallback.rs"]
mod fallback;
use fallback::Fallbacks;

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
        let ram = |l: &str| {
            names(
                l,
                &[
                    "cpu buffer",
                    "cpu_",
                    "_host",
                    "hostmemory",
                    "cannot allocate memory",
                ],
            )
        };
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
    SmallerQuant,
    SmallerModel,
    /// Try each smaller model in turn until one loads.
    FallbackChain,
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
    /// The models [`MemoryFix::FallbackChain`] tries, in order.
    pub chain: Vec<String>,
}

/// What the caller does once a fix is saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    Reload,
    /// Switch to this catalog id or model file.
    Pick(String),
    /// Switch to this first model of a fallback chain. Its start tries the
    /// rest in turn; [`chain_end`] then names the model it stopped at.
    Chain(String),
}

/// Whether a start's error says the model didn't fit in memory.
pub fn out_of_memory(err: &str) -> bool {
    let l = err.to_ascii_lowercase();
    autoconfig::oom_in_log(&l)
        || l.contains(autoconfig::NO_FIT)
        || ["ran out of memory", "not enough free", "not enough memory"]
            .iter()
            .any(|k| l.contains(k))
}

/// A fallback chain the user asked for.
struct Chain {
    /// Each model's pick and file.
    steps: Vec<(String, PathBuf)>,
    /// The step the start stopped at, once it ran.
    reached: Option<usize>,
}

static CHAIN: Mutex<Option<Chain>> = Mutex::new(None);

fn chain() -> std::sync::MutexGuard<'static, Option<Chain>> {
    CHAIN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start `model` with `start` and, while each doesn't fit, the rest of the
/// fallback chain that begins with it. `None` when no chain begins with it.
pub(super) fn walk_chain<T>(
    model: &Path,
    mut start: impl FnMut(&Path) -> Result<T, String>,
) -> Option<(Result<T, String>, PathBuf)> {
    let (steps, mut at) = chain()
        .as_ref()
        .filter(|c| {
            c.steps
                .first()
                .is_some_and(|(_, p)| super::local_sidecar::same_file(p, model))
        })
        // A start that has to be made again goes on from where it was.
        .map(|c| (c.steps.clone(), c.reached.unwrap_or(0)))?;
    let mut started = start(&steps[at].1);
    while let Err(err) = &started
        && out_of_memory(err)
        && at + 1 < steps.len()
    {
        ran(&steps[at].1);
        super::local_health::log(
            "swap",
            Some(&format!("{err}; trying the next smaller model")),
        );
        at += 1;
        started = start(&steps[at].1);
    }
    if let Some(c) = chain().as_mut() {
        c.reached = Some(at);
    }
    Some((started, steps[at].1.clone()))
}

#[cfg(test)]
pub(super) fn arm_chain_for_test(models: &[&Path]) {
    *chain() = Some(Chain {
        steps: models
            .iter()
            .map(|p| (p.to_string_lossy().into_owned(), p.to_path_buf()))
            .collect(),
        reached: None,
    });
}

/// The pick the fallback chain stopped at, and the chain is over.
pub fn chain_end() -> Option<String> {
    let c = chain().take()?;
    c.steps.into_iter().nth(c.reached?).map(|(pick, _)| pick)
}

/// A launch that ran out of memory after every automatic back-off.
#[derive(Debug, Clone)]
struct Failure {
    model: PathBuf,
    /// The last launch tried, its `autotune.json` key and folder. `None`
    /// when no setting of this model would help.
    launch: Option<LaunchArgs>,
    key: String,
    dir: PathBuf,
    /// The verdict key and folder of the pair it drafted with.
    draft: Option<(String, PathBuf)>,
    /// RAM ran out, so moving more into it can't help.
    host: bool,
}

/// The last failure of each model, newest last: a smaller stand-in that fails
/// too must not hide the pick's.
static FAILED: Mutex<Vec<Failure>> = Mutex::new(Vec::new());

fn failures() -> std::sync::MutexGuard<'static, Vec<Failure>> {
    FAILED.lock().unwrap_or_else(|e| e.into_inner())
}

fn keep(failure: Failure) {
    if super::local_gov::gpu_contended() || autoconfig::gaming_test() {
        return;
    }
    ran(&failure.model);
    failures().push(failure);
}

/// `launch` of `model` ran out of memory and nothing automatic is left. Not
/// kept during a game: its launch runs on the processor, and a fix would cap
/// the normal one to match.
/// `shed_draft` says the start had taken its drafter off on the way, and
/// `host` that RAM ran out.
pub(super) fn failed_after(
    model: &Path,
    launch: &LaunchArgs,
    key: &str,
    dir: &Path,
    shed_draft: bool,
    host: bool,
) {
    let draft = (launch.draft.is_some() || shed_draft)
        .then(super::local_spec::drafting_pair)
        .flatten();
    keep(Failure {
        model: model.to_path_buf(),
        launch: Some(launch.clone()),
        key: key.to_string(),
        dir: dir.to_path_buf(),
        draft,
        host,
    });
}

/// `model` can't fit with any setting of its own: only another model can.
pub(super) fn too_big(model: &Path) {
    keep(Failure {
        model: model.to_path_buf(),
        launch: None,
        key: String::new(),
        dir: PathBuf::new(),
        draft: None,
        host: true,
    });
}

/// `model` ran, so its last failure no longer matters.
pub(super) fn ran(model: &Path) {
    failures().retain(|f| f.model != model);
}

impl Failure {
    /// The failed launch with its layers placed by us, not by the engine.
    fn placed(&self) -> Option<LaunchArgs> {
        let l = self.launch.as_ref()?;
        Some(if l.fit {
            autoconfig::fallback_from_fit(l)
        } else {
            l.clone()
        })
    }

    fn lower_context(&self) -> Option<u32> {
        let ctx = self.launch.as_ref()?.ctx;
        (ctx > MIN_CTX).then(|| (ctx / 2).max(MIN_CTX))
    }

    /// A quarter more of a mixture-of-experts model's layers keep their
    /// experts in RAM. A pair ignores that cap, so its drafter goes first.
    fn more_experts(&self) -> Option<u32> {
        let l = self.placed()?;
        let blocks = l.all_layers.saturating_sub(1);
        let now = l.n_cpu_moe.unwrap_or(0);
        (l.experts_mb.is_some()
            && l.draft.is_none()
            && self.draft.is_none()
            && !self.host
            && !l.cpu_only
            && l.ngl > 0
            && now < blocks)
            .then(|| (now + (blocks / 4).max(1)).min(blocks))
    }

    fn tuned(&self) -> Option<Tuned> {
        let l = self.placed()?;
        Some(Tuned {
            ngl: l.ngl,
            n_cpu_moe: l.n_cpu_moe,
            ctx: l.ctx,
            kv: l.kv,
            cpu_only: l.cpu_only,
            clean: 0,
            batch: l.batch,
        })
    }

    fn offer(&self, fallbacks: &Fallbacks) -> Option<Offer> {
        let button = |fix, label: String| FixButton { fix, label };
        let chain = fallbacks.chain();
        let chained = chain.len() > 1;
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
            fallbacks.quants.first().map(|(_, quant)| {
                button(
                    MemoryFix::SmallerQuant,
                    format!("Use its smaller {quant} version"),
                )
            }),
            fallbacks
                .models
                .first()
                .map(|m| button(MemoryFix::SmallerModel, format!("Use {} instead", m.name()))),
            chained.then(|| {
                button(
                    MemoryFix::FallbackChain,
                    "Try smaller ones until one fits".into(),
                )
            }),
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
            chain: if chained {
                chain.iter().map(|c| c.name()).collect()
            } else {
                Vec::new()
            },
        })
    }

    fn fallbacks(&self, config_dir: &Path) -> Fallbacks {
        fallback::on_this_computer(config_dir, &self.model)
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
    failure.offer(&failure.fallbacks(config_dir))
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
                ..failure.tuned().ok_or(GONE)?
            })?;
            Next::Reload
        }
        MemoryFix::MoreExpertsInRam => {
            save(Tuned {
                n_cpu_moe: Some(failure.more_experts().ok_or(GONE)?),
                ..failure.tuned().ok_or(GONE)?
            })?;
            Next::Reload
        }
        MemoryFix::SmallerQuant => {
            let f = failure.fallbacks(config_dir);
            Next::Pick(f.quants.first().ok_or(GONE)?.0.pick())
        }
        MemoryFix::SmallerModel => {
            let f = failure.fallbacks(config_dir);
            let next = f.models.first().or(f.quants.first().map(|(c, _)| c));
            Next::Pick(next.ok_or(GONE)?.pick())
        }
        MemoryFix::FallbackChain => {
            let f = failure.fallbacks(config_dir);
            let chain = f.chain();
            if chain.len() < 2 {
                return Err(GONE.into());
            }
            let first = chain[0].pick();
            *self::chain() = Some(Chain {
                steps: chain.iter().map(|c| (c.pick(), c.path.clone())).collect(),
                reached: None,
            });
            Next::Chain(first)
        }
    };
    ran(&failure.model);
    Ok(next)
}

#[cfg(test)]
#[path = "local_oom_tests.rs"]
mod tests;
