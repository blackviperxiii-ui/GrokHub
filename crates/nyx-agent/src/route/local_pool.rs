//! A two-model on-device pool for machines with room: the strong model
//! answers chat and code, and a small one beside it in llama-server's router
//! mode takes micro-tasks and compaction summaries. Tier 0 and 1 machines
//! run one model, so nothing swaps in and out of memory.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nyx_core::gguf::{self, GgufMeta};
use nyx_core::local_setup::{LocalModel, ModelKind};

use super::local::LocalRuntime;
use super::local_autoconfig::{self as autoconfig, FreeNow, LaunchArgs};
use super::local_flags::CACHE_RAM_MIN_MB;
use super::local_preset::{self as preset, RouterPreset, SLOT_CHAT, SLOT_SMALL};
use super::local_resident::{fit_slices, Kind, Mem, Slice};
use crate::local_harness::Memory;

/// The small model's window.
pub(crate) const SIDE_CTX: u32 = 8_192;
/// The largest file taken as the small model.
const SIDE_MAX_MB: u64 = 4_096;

/// An installed model offered as the small one.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub(crate) path: PathBuf,
    pub(crate) template: Option<PathBuf>,
}

/// Choose a small model for `preset`'s chat model and add it. False when
/// this machine keeps a single model.
pub(crate) fn plan(
    router: &mut RouterPreset,
    launch: &LaunchArgs,
    memory: Memory,
    now: FreeNow,
    help: &str,
    candidates: &[Candidate],
) -> bool {
    if !memory.tier().pools() || !willing(launch, router, help) {
        return false;
    }
    let Some(chat) = router.models.iter().find(|m| m.id == SLOT_CHAT) else {
        return false;
    };
    let chat_path = chat.model.clone();
    let draft_path = chat.draft_model.clone();
    let Ok(strong) = gguf::read_meta(&chat_path) else {
        return false;
    };
    let (mut gpu, ram) = autoconfig::launch_need_mb(&strong, launch);
    if let Some(d) = &draft_path {
        let Some(mb) = preset::model_ram_mb(d, Some(launch.ctx)) else {
            return false;
        };
        gpu += mb;
    }
    gpu += launch.projector.as_ref().map_or(0, |p| p.mb);
    let chat_mem = Mem {
        ram_mb: ram,
        vram_mb: gpu,
    };
    let held: Vec<Slice> = router
        .embed_slot()
        .and_then(|e| e.room.ok())
        .into_iter()
        .collect();

    let mut best: Option<(&Candidate, GgufMeta, Slice, Mem)> = None;
    for c in candidates {
        if c.path == chat_path || Some(&c.path) == draft_path.as_ref() {
            continue;
        }
        let Ok(meta) = gguf::read_meta(&c.path) else {
            continue;
        };
        if meta.file_mb > SIDE_MAX_MB || meta.file_mb.saturating_mul(3) > strong.file_mb {
            continue;
        }
        if meta.context_length > 0 && meta.context_length < SIDE_CTX {
            continue;
        }
        let Some(mb) = preset::ram_need_mb(&meta, SIDE_CTX) else {
            continue;
        };
        let slice = Slice {
            kind: Kind::Worker,
            mem: Mem {
                ram_mb: 512,
                vram_mb: mb,
            },
        };
        let mut slices = held.clone();
        slices.push(slice);
        let Ok(spare) = fit_slices(chat_mem, &slices, now, memory.unified) else {
            continue;
        };
        // The largest that fits and stays small next to the strong model.
        if best
            .as_ref()
            .is_none_or(|(_, b, _, _)| meta.file_mb > b.file_mb)
        {
            best = Some((c, meta, slice, spare));
        }
    }
    let Some((c, meta, slice, spare)) = best else {
        return false;
    };
    router.add_small(
        &c.path,
        c.template.clone(),
        (SIDE_CTX, meta.block_count.saturating_add(1)),
        slice,
        launch,
        help,
    );
    if let Some(chat) = router.models.iter_mut().find(|m| m.id == SLOT_CHAT)
        && let Some((_, v)) = chat.extra.iter_mut().find(|(k, _)| k == "cache-ram")
        && v.parse::<u64>().is_ok_and(|mb| mb > spare.ram_mb)
    {
        let left = if spare.ram_mb < CACHE_RAM_MIN_MB {
            0
        } else {
            spare.ram_mb
        };
        *v = left.to_string();
    }
    true
}

/// Only a fixed, wholly-on-GPU chat launch has the bounded room for a second.
fn willing(launch: &LaunchArgs, router: &RouterPreset, help: &str) -> bool {
    let options = super::local_flags::parse_options(help);
    let own_heads = launch.draft.as_ref().is_some_and(|d| d.model.is_none());
    !launch.fit
        && launch.whole_on_gpu()
        && !own_heads
        && preset::can_preserve_placement(launch)
        && router.small_slot().is_none()
        && router.embed_slot().is_none_or(|e| e.room.is_ok())
        && ["--fit", "--parallel", "--n-gpu-layers", "--cache-type-k"]
            .into_iter()
            .all(|f| options.contains(f))
}

fn installed(config_dir: &Path, strong: Option<&LocalModel>) -> Vec<Candidate> {
    let open = strong.is_some_and(|m| m.uncensored);
    super::local_sidecar::on_disk(config_dir)
        .into_iter()
        .filter(|(m, _)| m.kind == ModelKind::Chat && !m.is_drafter)
        .filter(|(m, _)| !open || m.uncensored)
        .filter(|(m, _)| m.shards.is_empty() && !m.avoid_for.contains(&"classification"))
        .filter_map(|(m, path)| {
            let template = match m.template_file {
                Some(file) => Some(
                    nyx_core::local_setup::resolve_vetted_template(
                        file,
                        m.template_sha256,
                        &nyx_core::paths::config_dir(),
                    )
                    .ok()?,
                ),
                None => None,
            };
            Some(Candidate { path, template })
        })
        .collect()
}

/// [`plan`] for this machine and its installed models.
pub(crate) fn plan_here(router: &mut RouterPreset, launch: &LaunchArgs, help: &str) -> bool {
    // The profiler times the chat model alone.
    if cfg!(test)
        || super::local_profiler::measuring()
        || super::hardware_profiler::benching()
        || (super::gaming::is_active() || super::contention::holds_back())
    {
        return false;
    }
    let Some(profile) = autoconfig::launch_profile() else {
        return false;
    };
    let memory = Memory::of_local(&profile);
    if !crate::local_harness::known_tier()
        .unwrap_or_else(|| memory.tier())
        .pools()
        || !willing(launch, router, help)
    {
        return false;
    }
    let strong = router
        .models
        .iter()
        .find(|m| m.id == SLOT_CHAT)
        .and_then(|m| autoconfig::catalog_model_for(&m.model));
    let cands = installed(&crate::perm::app_config_dir(), strong);
    plan(router, launch, memory, autoconfig::free_now(), help, &cands)
}

#[cfg(test)]
thread_local! {
    static SIDE: std::cell::RefCell<Option<Arc<dyn LocalRuntime>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_side(rt: Arc<dyn LocalRuntime>, f: impl FnOnce()) {
    SIDE.with(|s| *s.borrow_mut() = Some(rt));
    f();
    SIDE.with(|s| *s.borrow_mut() = None);
}

/// The running pool's small model, held busy while the runtime lives.
pub(crate) fn side() -> Option<Arc<dyn LocalRuntime>> {
    #[cfg(test)]
    if let Some(rt) = SIDE.with(|s| s.borrow().clone()) {
        return Some(rt);
    }
    if cfg!(test)
        || !super::local::available()
        || (super::gaming::is_active() || super::contention::holds_back())
    {
        return None;
    }
    let (url, token, busy) = super::local_sidecar::small_endpoint()?;
    Some(Arc::new(super::local_http::SideRuntime::new(
        url,
        token,
        SLOT_SMALL,
        Some(busy),
    )))
}

/// Text short enough for the small model's window.
pub(crate) fn fits(text: &str) -> bool {
    (text.len() as u64).div_ceil(3) <= u64::from(SIDE_CTX) / 2
}

/// Whether a side call with `text` goes to the small model of this server.
pub(crate) fn takes(token: &str, text: &str) -> bool {
    fits(text) && super::local_sidecar::pooled(token)
}

/// Name the right slot when `token` belongs to a pooled server. A side
/// call goes to the small model, anything else to the chat model.
pub(crate) fn aim(token: &str, body: &mut serde_json::Value, side_call: bool) {
    if !super::local_sidecar::pooled(token) {
        return;
    }
    let Some(o) = body.as_object_mut() else {
        return;
    };
    if side_call {
        o.remove("id_slot");
        o.insert("model".into(), SLOT_SMALL.into());
    } else {
        o.insert("model".into(), SLOT_CHAT.into());
    }
}
