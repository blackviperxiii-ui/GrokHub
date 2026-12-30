//! What the user is told when a GPU backend didn't load the model, or only
//! part of it.

use std::sync::Mutex;

use nyx_core::local_profile::Backend;
use serde::Serialize;

use super::{autoconfig, loaded_backend, unloaded_backends, LaunchArgs};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuNotice {
    pub id: u64,
    pub title: String,
    pub reason: String,
    pub next_step: String,
    /// Offer Get engine: the standard Vulkan engine, or on macOS an update.
    pub get_engine: bool,
}

static NOTICE: Mutex<Option<GpuNotice>> = Mutex::new(None);

pub fn notice() -> Option<GpuNotice> {
    NOTICE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn clear() {
    let old = NOTICE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if old.is_some() {
        super::notify_gpu_notice();
    }
}

pub(super) fn publish(on_vulkan: bool, reason: &str) {
    let (title, next_step) = fallback_text(std::env::consts::OS, on_vulkan);
    show(title, reason, next_step, !on_vulkan);
}

/// The notice's title and next step. The macOS engine runs on Metal, so there
/// is no Vulkan engine to offer there.
pub(super) fn fallback_text(os: &str, on_vulkan: bool) -> (&'static str, &'static str) {
    if on_vulkan {
        (
            "Running on Vulkan — GPU backend failed to load",
            "The model is using the GPU through Vulkan. Update the graphics driver to use the original GPU backend again.",
        )
    } else if os == "macos" {
        (
            "Running on CPU — GPU backend failed to load",
            "Use Get engine to update the local engine and its Metal backend, or install the latest macOS update.",
        )
    } else {
        (
            "Running on CPU — GPU backend failed to load",
            "Use Get engine in Settings → Local AI to install the standard engine with Vulkan, or update the graphics driver.",
        )
    }
}

/// The model only started with part of its layers on the CPU.
pub(super) fn publish_partial_cpu(l: &LaunchArgs) {
    show(
        "Running partly on the CPU — not enough free GPU memory",
        &format!(
            "The model ran out of GPU memory, so {} of its {} layers are on the GPU and the rest run on the CPU. Replies will be slower.",
            l.ngl, l.all_layers
        ),
        "Close other apps that use the GPU and load the model again, or pick a smaller model in Settings → Local AI.",
        false,
    );
}

fn show(title: &str, reason: &str, next_step: &str, get_engine: bool) {
    let changed = {
        let mut n = NOTICE.lock().unwrap_or_else(|e| e.into_inner());
        let same = n
            .as_ref()
            .is_some_and(|old| old.title == title && old.reason == reason);
        if same {
            false
        } else {
            *n = Some(GpuNotice {
                id: nyx_core::now_ms(),
                title: title.into(),
                reason: reason.into(),
                next_step: next_step.into(),
                get_engine,
            });
            true
        }
    };
    if changed {
        super::notify_gpu_notice();
    }
}

/// The GPU backend this launch expects to use, if any.
pub(super) fn expected(launch: Option<&LaunchArgs>, bare_cpu: bool, log: &str) -> Option<Backend> {
    match launch {
        Some(l) if l.cpu_only || l.backend == Backend::Cpu || (!l.fit && l.ngl == 0) => None,
        Some(l) => Some(l.backend),
        None if bare_cpu => None,
        None => unloaded_backends(log).first().map(|(b, _)| *b),
    }
}

/// Why a healthy server isn't running on the GPU backend it was planned for.
pub(super) fn mismatch(
    launch: Option<&LaunchArgs>,
    bare_cpu: bool,
    log: &str,
    routed: bool,
) -> Option<(Backend, String)> {
    let planned = expected(launch, bare_cpu, log)?;
    let actual = loaded_backend(log, routed);
    // An unplanned launch can use any GPU backend that loaded the model.
    if launch.is_none() && actual.is_some_and(|b| b != Backend::Cpu) {
        return None;
    }
    if actual == Some(planned) {
        return None;
    }
    if let Some((_, why)) = unloaded_backends(log)
        .into_iter()
        .find(|(b, _)| *b == planned)
    {
        return Some((planned, why));
    }
    match actual {
        Some(Backend::Cpu) => Some((
            planned,
            format!(
                "the model loaded on the CPU although {} was planned",
                planned.label()
            ),
        )),
        Some(other) => Some((
            planned,
            format!(
                "the model loaded on {} although {} was planned",
                other.label(),
                planned.label()
            ),
        )),
        None => None,
    }
}

/// The reason a CPU launch was planned because every GPU backend failed.
pub(super) fn remembered_failure(launch: Option<&LaunchArgs>) -> Option<String> {
    let l = launch?;
    if !(l.cpu_only || l.backend == Backend::Cpu) {
        return None;
    }
    let p = autoconfig::launch_profile()?;
    let dir = autoconfig::tune_dir()?;
    let build = dir
        .parent()
        .and_then(nyx_core::runtime_download::installed_build);
    let now = nyx_core::now_ms();
    let all = super::super::local_backend::load(&dir);
    [
        Backend::Cuda,
        Backend::Rocm,
        Backend::Metal,
        Backend::Vulkan,
        Backend::Sycl,
    ]
    .into_iter()
    .filter_map(|b| all.get(&super::super::local_backend::key(&p, build, b)))
    .filter(|v| now.saturating_sub(v.at_ms) < super::super::local_backend::EXPIRES_MS)
    .max_by_key(|v| v.at_ms)
    .map(|v| v.why.clone())
}
