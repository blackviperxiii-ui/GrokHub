//! What the installed `llama-server` accepts, read once per binary from its
//! `--help`, so a launch only passes flags this build knows (an unknown flag
//! stops the engine before it loads), and the run flags the planner picks
//! from it ([`RunFlags`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use grokhub_core::local_profile::{Backend, Gpu, GpuVendor};

use super::local_autoconfig::GovState;

/// The option names in `--help` text: the dash-led names that start each
/// option's line (`-ub, --ubatch-size N` gives `-ub` and `--ubatch-size`).
pub fn parse_options(help: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in help.lines() {
        for token in line.split_whitespace() {
            if !token.starts_with('-') {
                break;
            }
            let name = token.trim_end_matches(',');
            // A name, not a rule of dashes or a negative number.
            if !name
                .trim_start_matches('-')
                .starts_with(|c: char| c.is_ascii_alphabetic())
            {
                break;
            }
            out.insert(name.to_string());
            if !token.ends_with(',') {
                break;
            }
        }
    }
    out
}

type HelpCache = Mutex<BTreeMap<(PathBuf, u64, std::time::SystemTime), Arc<str>>>;

fn help_cache() -> &'static HelpCache {
    static C: std::sync::OnceLock<HelpCache> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

fn binary_stamp(binary: &Path) -> Option<(PathBuf, u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(binary).ok()?;
    let modified = meta.modified().ok()?;
    Some((binary.to_path_buf(), meta.len(), modified))
}

/// `binary --help`, stdout and stderr, read once per binary version (empty
/// when it won't run, without poisoning the cache).
pub fn help_text(binary: &Path) -> Arc<str> {
    let key = binary_stamp(binary);
    if let Some(ref k) = key {
        if let Some(t) = help_cache().lock().ok().and_then(|c| c.get(k).cloned()) {
            return t;
        }
    }
    let mut cmd = Command::new(binary);
    cmd.arg("--help").stdin(Stdio::null());
    grokhub_core::proc_util::hide_windows_console(&mut cmd);
    let Ok(o) = cmd.output() else {
        return Arc::from("");
    };
    let mut raw = String::from_utf8_lossy(&o.stdout).into_owned();
    raw.push_str(&String::from_utf8_lossy(&o.stderr));
    let text: Arc<str> = raw.into();
    if let Some(k) = key {
        if o.status.success() && !text.trim().is_empty() {
            if let Ok(mut c) = help_cache().lock() {
                c.insert(k, text.clone());
            }
        }
    }
    text
}

/// The options `binary` accepts (see [`parse_options`]).
pub fn engine_options(binary: &Path) -> BTreeSet<String> {
    parse_options(&help_text(binary))
}

/// Flags for how the engine shares the machine, each passed only when the
/// build has it. Empty (the engine's defaults) unless the planner set them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunFlags {
    /// `--poll`: 0 sleeps between jobs instead of spinning on a core.
    pub poll: Option<u32>,
    /// `--prio`: -1 runs the engine's threads at low priority.
    pub prio: Option<i32>,
    /// `--ubatch-size`: smaller GPU batches, so each submission is short.
    pub ubatch: Option<u32>,
    /// `GGML_VK_MAX_NODES_PER_SUBMIT` in the child's environment: fewer
    /// graph nodes per Vulkan submission, so a game's frames wait less.
    pub vk_nodes_per_submit: Option<u32>,
    /// Start the child below normal priority (nice 10, `BELOW_NORMAL`).
    pub low_priority: bool,
    /// Server slots and the prompt cache, on every launch.
    pub slots: Slots,
    /// The auto-tune arm this launch runs, when it is tuned.
    pub tune: Option<Box<super::local_tune::Tag>>,
}

/// `-np`, unified KV and prompt-cache reuse. Every field is `None` when the
/// engine's `--help` doesn't list its flag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Slots {
    pub parallel: Option<u32>,
    pub kv_unified: Option<bool>,
    pub cache_reuse: Option<u32>,
    pub cache_ram_mb: Option<u64>,
}

/// Smallest prompt chunk worth shifting back into place from the cache.
pub const CACHE_REUSE: u32 = 256;
/// The engine's own default host prompt cache; never more than a quarter of free RAM.
pub const CACHE_RAM_MAX_MB: u64 = 8_192;

/// Slots for a launch in `state` with `ctx` tokens: one when the machine is
/// shared, the context is short or the model runs on the CPU; else two, or
/// four in Ramp-up with 32k or more. One slot stays free for the chat on
/// screen whenever there is more than one.
pub fn slot_count(state: GovState, ctx: u32, on_cpu: bool) -> u32 {
    match state {
        _ if on_cpu || ctx < 16_384 => 1,
        GovState::Throttle => 1,
        GovState::Normal => 2,
        GovState::RampUp if ctx >= 32_768 => 4,
        GovState::RampUp => 2,
    }
}

/// [`Slots`] for `n` slots, each flag only when `options` lists it. One slot
/// keeps its KV to itself; more share one unified pool, so an idle slot's
/// room goes to the busy one.
pub fn slots(options: &BTreeSet<String>, n: u32, ram_free_mb: Option<u64>) -> Slots {
    let has = |f: &str| options.contains(f);
    Slots {
        parallel: has("--parallel").then_some(n),
        kv_unified: (has("--kv-unified") && has("--no-kv-unified")).then_some(n > 1),
        cache_reuse: has("--cache-reuse").then_some(CACHE_REUSE),
        cache_ram_mb: has("--cache-ram")
            .then(|| ram_free_mb.map_or(CACHE_RAM_MAX_MB, |f| (f / 4).min(CACHE_RAM_MAX_MB))),
    }
}

/// Ubatch size while the model shares the GPU under Throttle.
pub const SHARED_UBATCH: u32 = 128;
/// Vulkan graph nodes per submission while it shares the GPU.
pub const SHARED_VK_NODES: u32 = 20;

/// The run flags for a model kept up under Throttle: no spinning, low
/// priority, and (on a GPU) short submissions, from what `options` has.
pub fn shared(options: &BTreeSet<String>, backend: Backend, on_gpu: bool) -> RunFlags {
    let has = |f: &str| options.contains(f);
    RunFlags {
        poll: has("--poll").then_some(0),
        prio: has("--prio").then_some(-1),
        ubatch: (on_gpu && has("--ubatch-size")).then_some(SHARED_UBATCH),
        vk_nodes_per_submit: (on_gpu && backend == Backend::Vulkan).then_some(SHARED_VK_NODES),
        low_priority: true,
        slots: Slots::default(),
        tune: None,
    }
}

impl RunFlags {
    /// The command-line half (the env var and priority go on the child).
    pub fn to_args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if let Some(p) = self.poll {
            a.extend(["--poll".to_string(), p.to_string()]);
        }
        if let Some(p) = self.prio {
            a.extend(["--prio".to_string(), p.to_string()]);
        }
        if let Some(u) = self.ubatch {
            a.extend(["--ubatch-size".to_string(), u.to_string()]);
        }
        let s = &self.slots;
        if let Some(n) = s.parallel {
            a.extend(["--parallel".to_string(), n.to_string()]);
        }
        match s.kv_unified {
            Some(true) => a.push("--kv-unified".to_string()),
            Some(false) => a.push("--no-kv-unified".to_string()),
            None => {}
        }
        if let Some(n) = s.cache_reuse {
            a.extend(["--cache-reuse".to_string(), n.to_string()]);
        }
        if let Some(mb) = s.cache_ram_mb {
            a.extend(["--cache-ram".to_string(), mb.to_string()]);
        }
        a
    }

    /// Sequences the KV cache holds at once (`-np`, 1 when unset).
    pub fn seqs(&self) -> u32 {
        self.slots.parallel.unwrap_or(1).max(1)
    }

    /// Environment the child starts with.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        self.vk_nodes_per_submit
            .map(|n| ("GGML_VK_MAX_NODES_PER_SUBMIT", n.to_string()))
            .into_iter()
            .collect()
    }
}

/// HIP device indices of discrete AMD GPUs among every AMD GPU HIP would
/// see (probe order). `None` when there is no discrete AMD card.
pub fn hip_discrete_devices(gpus: &[Gpu]) -> Option<String> {
    let ids: Vec<String> = gpus
        .iter()
        .filter(|g| g.vendor == GpuVendor::Amd)
        .enumerate()
        .filter(|(_, g)| !g.integrated)
        .map(|(i, _)| i.to_string())
        .collect();
    (!ids.is_empty()).then(|| ids.join(","))
}

/// Env for a ROCm launch: pin HIP to the discrete AMD GPUs so an iGPU
/// cannot crash the run. Empty when the backend isn't ROCm, there is no
/// discrete AMD GPU, or the user already set `HIP_VISIBLE_DEVICES`
/// (`is_set`).
pub fn hip_visible_env(
    backend: Backend,
    gpus: &[Gpu],
    is_set: impl Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    if backend != Backend::Rocm || is_set("HIP_VISIBLE_DEVICES") {
        return Vec::new();
    }
    hip_discrete_devices(gpus)
        .map(|d| vec![("HIP_VISIBLE_DEVICES", d)])
        .unwrap_or_default()
}

/// Nice value a low-priority child runs at on Unix.
pub const LOW_NICE: i32 = 10;

/// Start `cmd`'s child below normal priority on Windows (on Unix, see
/// [`lower_priority`] once it runs). Call after `hide_windows_console`,
/// which this keeps.
pub fn below_normal(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    let _ = cmd;
}

/// Lower a running child to [`LOW_NICE`] on Unix (best effort).
pub fn lower_priority(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: setpriority only reads its arguments; a stale pid fails.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, LOW_NICE);
        }
    }
    let _ = pid;
}

#[cfg(test)]
#[path = "local_flags_tests.rs"]
mod tests;
