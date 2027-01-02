//! What the installed `llama-server` accepts, read once per binary from its
//! `--help`, so a launch only passes flags this build knows (an unknown flag
//! stops the engine before it loads), and the run flags the planner picks
//! from it ([`RunFlags`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nyx_core::local_facts::routing::{self, ExecutionProfile, ThinkMode};
use nyx_core::local_profile::{Backend, Gpu, GpuVendor};
use nyx_core::local_starter::estimate;

use super::local_autoconfig::GovState;

/// How long a `--help` or `--list-devices` probe may run before it is killed
/// and read as no text.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Cap on each stream a probe keeps.
const PROBE_CAP: u64 = 4 * 1024 * 1024;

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
    let mut cmd = nyx_core::proc_util::command(binary);
    cmd.arg("--help");
    let Some(o) = nyx_core::proc_util::capture_within(&mut cmd, PROBE_TIMEOUT, PROBE_CAP) else {
        return Arc::from("");
    };
    let mut raw = o.stdout;
    raw.push_str(&o.stderr);
    let text: Arc<str> = raw.into();
    if let Some(k) = key {
        if o.success && !text.trim().is_empty() {
            if let Ok(mut c) = help_cache().lock() {
                c.insert(k, text.clone());
            }
        }
    }
    text
}

/// Tests only: `binary --help` answers `text` without running it.
#[cfg(test)]
pub(crate) fn seed_help_for_test(binary: &Path, text: &str) {
    if let (Some(k), Ok(mut c)) = (binary_stamp(binary), help_cache().lock()) {
        c.insert(k, text.into());
    }
}

/// The options `binary` accepts (see [`parse_options`]).
pub fn engine_options(binary: &Path) -> BTreeSet<String> {
    parse_options(&help_text(binary))
}

/// Flags for how the engine shares the machine, each passed only when the
/// build has it. Empty (the engine's defaults) unless the planner set them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunFlags {
    /// Disable engine auto-fit when an OS budget supplied the explicit plan.
    pub fit_off: bool,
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
    /// `--numa`, when the user set it on a machine with several nodes.
    pub numa: Option<super::local_load::Numa>,
    /// Server slots and the prompt cache, on every launch.
    pub slots: Slots,
    /// The auto-tune arm this launch runs, when it is tuned.
    pub tune: Option<Box<super::local_tune::Tag>>,
    /// The model family's own settings ([`family_flags`]).
    pub family: Vec<(&'static str, Option<String>)>,
    /// This launch's drafter passed the tool check
    /// ([`super::local_spec::tools_verified`]), so tool turns keep it.
    pub draft_tools: bool,
    /// Measured prefill grew this launch's context past the usual caps.
    pub grown: bool,
}

/// `-np`, unified KV and prompt-cache reuse. Every field is `None` when the
/// engine's `--help` doesn't list its flag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Slots {
    pub parallel: Option<u32>,
    pub kv_unified: Option<bool>,
    pub cache_reuse: Option<u32>,
    pub cache_ram_mb: Option<u64>,
    /// `--no-cache-idle-slots`: a background call leaves the chat's slot
    /// alone. By default the engine empties every idle slot of a unified pool
    /// when a request starts, and a second tab or a save then finds nothing.
    pub keep_idle: bool,
    /// `--slot-prompt-similarity` [`SAME_CHAT`].
    pub match_chat: bool,
}

/// Smallest prompt chunk worth shifting back into place from the cache.
pub const CACHE_REUSE: u32 = 256;
/// How much of a prompt a slot must already hold to count as the same chat.
/// Two tabs share only their system prompt, which the engine's own 0.1 takes
/// for a match: it then never looks in the RAM cache for the tab's history.
pub const SAME_CHAT: &str = "0.5";
/// A smaller prompt cache holds no useful chat, so it is turned off.
pub const CACHE_RAM_MIN_MB: u64 = 256;

/// `--cache-ram`: half of the RAM a launch may still use (`ram_mb`) once its
/// weights, KV and buffers (`need_mb`) are in. The engine fills it only as
/// chats need it; the other half stays with the rest of the machine.
pub fn cache_ram_mb(ram_mb: u64, need_mb: u64) -> u64 {
    let half = ram_mb.saturating_sub(need_mb) / 2;
    if half < CACHE_RAM_MIN_MB {
        0
    } else {
        half
    }
}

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
pub fn slots(options: &BTreeSet<String>, n: u32, cache_ram_mb: u64) -> Slots {
    let has = |f: &str| options.contains(f);
    Slots {
        parallel: has("--parallel").then_some(n),
        kv_unified: (has("--kv-unified") && has("--no-kv-unified")).then_some(n > 1),
        cache_reuse: has("--cache-reuse").then_some(CACHE_REUSE),
        cache_ram_mb: has("--cache-ram").then_some(cache_ram_mb),
        keep_idle: n > 1 && has("--no-cache-idle-slots"),
        match_chat: has("--slot-prompt-similarity"),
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
        fit_off: false,
        poll: has("--poll").then_some(0),
        prio: has("--prio").then_some(-1),
        ubatch: (on_gpu && has("--ubatch-size")).then_some(SHARED_UBATCH),
        vk_nodes_per_submit: (on_gpu && backend == Backend::Vulkan).then_some(SHARED_VK_NODES),
        low_priority: true,
        numa: None,
        slots: Slots::default(),
        ..RunFlags::default()
    }
}

impl RunFlags {
    /// The command-line half (the env var and priority go on the child).
    pub fn to_args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if self.fit_off {
            a.extend(["--fit".into(), "off".into()]);
        }
        if let Some(p) = self.poll {
            a.extend(["--poll".to_string(), p.to_string()]);
        }
        if let Some(p) = self.prio {
            a.extend(["--prio".to_string(), p.to_string()]);
        }
        if let Some(u) = self.ubatch {
            a.extend(["--ubatch-size".to_string(), u.to_string()]);
        }
        if let Some(n) = self.numa {
            a.extend(["--numa".to_string(), n.value().to_string()]);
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
        if s.keep_idle {
            a.push("--no-cache-idle-slots".to_string());
        }
        if s.match_chat {
            a.extend([
                "--slot-prompt-similarity".to_string(),
                SAME_CHAT.to_string(),
            ]);
        }
        for (flag, value) in &self.family {
            a.push((*flag).to_string());
            a.extend(value.clone());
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

/// `args` without GPU placement flags, keeping the engine on the CPU with
/// `-ngl 0 --device none`.
pub fn cpu_args(args: &[String]) -> Vec<String> {
    const VALUED: &[&str] = &[
        "-ngl",
        "--gpu-layers",
        "--n-gpu-layers",
        "-dev",
        "--device",
        "-sm",
        "--split-mode",
        "-ts",
        "--tensor-split",
        "-mg",
        "--main-gpu",
        "-ncmoe",
        "--n-cpu-moe",
        "-ncffn",
        "--n-cpu-ffn",
        "-ot",
        "--override-tensor",
        "--moe-cache-mib",
        "-fit",
        "--fit",
        "-fitt",
        "--fit-target",
        "-fitc",
        "--fit-ctx",
        "--spec-draft-device",
        "-devd",
        "--device-draft",
        "--spec-draft-ngl",
        "-ngld",
        "--gpu-layers-draft",
        "--n-gpu-layers-draft",
    ];
    const BARE: &[&str] = &[
        "-cmoe",
        "--cpu-moe",
        "-kvo",
        "--kv-offload",
        "--mmproj-offload",
    ];
    let mut out = Vec::with_capacity(args.len() + 4);
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if VALUED.contains(&a) {
            i += 2;
            continue;
        }
        let inline = a
            .split_once('=')
            .is_some_and(|(name, _)| VALUED.contains(&name));
        if !inline && !BARE.contains(&a) {
            out.push(args[i].clone());
        }
        i += 1;
    }
    out.extend(["-ngl", "0", "--device", "none"].map(String::from));
    out
}

/// A router preset with every model on the CPU.
pub fn cpu_preset(text: &str) -> String {
    const GPU_KEYS: &[&str] = &[
        "ngl",
        "gpu-layers",
        "n-gpu-layers",
        "dev",
        "device",
        "sm",
        "split-mode",
        "ts",
        "tensor-split",
        "mg",
        "main-gpu",
        "ncmoe",
        "n-cpu-moe",
        "cmoe",
        "cpu-moe",
        "ot",
        "override-tensor",
        "fit",
        "fit-target",
        "fit-ctx",
        "spec-draft-device",
        "device-draft",
        "devd",
        "spec-draft-ngl",
        "gpu-layers-draft",
        "n-gpu-layers-draft",
        "ngld",
        "kv-offload",
        "kvo",
        "mmproj-offload",
    ];
    let mut out = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            out.push_str(line);
            out.push_str("\nn-gpu-layers = 0\ndevice = none\n");
            continue;
        }
        if let Some((k, _)) = t.split_once('=')
            && GPU_KEYS.contains(&k.trim())
        {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Whether a child environment variable configures a GPU backend.
pub fn is_gpu_env(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    [
        "HIP_",
        "HSA_",
        "ROCR_",
        "ROCM_",
        "VK_",
        "GGML_VK",
        "GGML_HIP",
        "GGML_ROCM",
        "GGML_CUDA",
        "CUDA_",
        "GGML_METAL",
        "GGML_SYCL",
    ]
    .iter()
    .any(|p| n.starts_with(p))
        || matches!(
            n.as_str(),
            "LLAMA_ARG_DEVICE"
                | "LLAMA_ARG_N_GPU_LAYERS"
                | "LLAMA_ARG_MAIN_GPU"
                | "LLAMA_ARG_SPLIT_MODE"
                | "LLAMA_ARG_TENSOR_SPLIT"
                | "LLAMA_ARG_N_CPU_MOE"
                | "LLAMA_ARG_CPU_MOE"
                | "LLAMA_ARG_OVERRIDE_TENSOR"
                | "LLAMA_ARG_FIT"
                | "LLAMA_ARG_FIT_TARGET"
                | "LLAMA_ARG_FIT_CTX"
                | "LLAMA_ARG_KV_OFFLOAD"
                | "LLAMA_ARG_OP_OFFLOAD"
                | "LLAMA_ARG_MMPROJ_OFFLOAD"
        )
}

/// Remove GPU settings from a CPU child's environment, both those this
/// launch set and those it would inherit.
pub fn clear_gpu_env(cmd: &mut Command) {
    let names: BTreeSet<std::ffi::OsString> = std::env::vars_os()
        .map(|(k, _)| k)
        .chain(cmd.get_envs().map(|(k, _)| k.to_os_string()))
        .filter(|k| k.to_str().is_some_and(is_gpu_env))
        .collect();
    for k in names {
        cmd.env_remove(k);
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
    if backend != Backend::Rocm || is_set("HIP_VISIBLE_DEVICES") || is_set("ROCR_VISIBLE_DEVICES") {
        return Vec::new();
    }
    hip_discrete_devices(gpus)
        .map(|d| {
            let indices: Vec<u32> = d.split(',').filter_map(|i| i.parse().ok()).collect();
            devices::hip_pin_env(&indices, cfg!(target_os = "windows"))
        })
        .unwrap_or_default()
}

/// Environment variables for a Windows ROCm launch of a disk-table (`ple`)
/// model: avoids pinned HIP host buffers and sequential mmap hints.
pub fn rocm_table_env_for(
    windows: bool,
    backend: Backend,
    is_table: bool,
) -> Vec<(&'static str, String)> {
    if windows && backend == Backend::Rocm && is_table {
        vec![
            ("GGML_CUDA_NO_PINNED", "1".to_string()),
            ("LLAMA_MMAP_RANDOM", "1".to_string()),
        ]
    } else {
        Vec::new()
    }
}

/// [`rocm_table_env_for`] for the current host OS.
pub fn rocm_table_env(backend: Backend, is_table: bool) -> Vec<(&'static str, String)> {
    rocm_table_env_for(cfg!(target_os = "windows"), backend, is_table)
}

fn list_devices_cache() -> &'static HelpCache {
    static C: std::sync::OnceLock<HelpCache> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

/// `binary --list-devices`, stdout + stderr, cached by binary stamp.
pub fn list_devices_text(binary: &Path) -> Arc<str> {
    let key = binary_stamp(binary);
    if let Some(ref k) = key {
        if let Some(t) = list_devices_cache()
            .lock()
            .ok()
            .and_then(|c| c.get(k).cloned())
        {
            return t;
        }
    }
    let mut cmd = nyx_core::proc_util::command(binary);
    cmd.arg("--list-devices");
    crate::route::local_engine_ab::apply_env(&mut cmd, binary);
    let Some(o) = nyx_core::proc_util::capture_within(&mut cmd, PROBE_TIMEOUT, PROBE_CAP) else {
        return Arc::from("");
    };
    let mut raw = o.stdout;
    raw.push_str(&o.stderr);
    let text: Arc<str> = raw.into();
    if let Some(k) = key {
        if o.success && !text.trim().is_empty() {
            if let Ok(mut c) = list_devices_cache().lock() {
                c.insert(k, text.clone());
            }
        }
    }
    text
}

/// Parse `llama-server --list-devices` lines (`Vulkan0: AMD Radeon RX 9070 XT (...)`).
pub fn parse_vulkan_devices(output: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        let Some((id, desc)) = trimmed.split_once(':') else {
            continue;
        };
        let id = id.trim();
        let lower = id.to_ascii_lowercase();
        if let Some(suffix) = lower.strip_prefix("vulkan") {
            if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
                out.push((id.to_string(), desc.trim().to_string()));
            }
        }
    }
    out
}

fn norm_tokens(s: &str) -> Vec<String> {
    let cleaned = s
        .to_ascii_lowercase()
        .replace("(tm)", " ")
        .replace("(r)", " ");
    let name_part = cleaned.split('(').next().unwrap_or(&cleaned);
    name_part
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty() && !matches!(*t, "corporation" | "inc"))
        .map(str::to_string)
        .collect()
}

fn desc_matches_gpu(desc: &str, gpu_name: &str) -> bool {
    let d_tokens = norm_tokens(desc);
    let g_tokens = norm_tokens(gpu_name);
    if d_tokens.is_empty() || g_tokens.is_empty() {
        return false;
    }
    // Check if the GPU's model identifier (a token containing digits, e.g. 9070, 4090, 780m)
    // or all non-trivial tokens match.
    let model_tokens: Vec<&String> = g_tokens
        .iter()
        .filter(|t| t.bytes().any(|b| b.is_ascii_digit()))
        .collect();
    if !model_tokens.is_empty() {
        return model_tokens.iter().all(|t| d_tokens.contains(t));
    }
    g_tokens.iter().all(|t| d_tokens.contains(t))
}

fn parsed_vram_mib(desc: &str) -> u64 {
    let Some(open) = desc.rfind('(') else {
        return 0;
    };
    let inside = &desc[open + 1..];
    let Some(first) = inside.split(',').next() else {
        return 0;
    };
    first
        .split_whitespace()
        .next()
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0)
}

/// Select the discrete GPU's `--device <id>` from `llama-server --list-devices`
/// when `Backend::Vulkan` runs on a machine with BOTH an integrated GPU and a
/// discrete GPU. Returns `None` when only discrete GPU(s) or only iGPU exist.
pub fn vulkan_dgpu_device(gpus: &[Gpu], list_devices_output: &str) -> Option<String> {
    let has_igpu = gpus.iter().any(|g| g.integrated);
    let dgpus: Vec<&Gpu> = gpus.iter().filter(|g| !g.integrated).collect();
    if !has_igpu || dgpus.is_empty() {
        return None;
    }
    let devices = parse_vulkan_devices(list_devices_output);
    if devices.is_empty() {
        return None;
    }
    let igpus: Vec<&Gpu> = gpus.iter().filter(|g| g.integrated).collect();
    // 1. Direct name/model-number match against a discrete GPU (preferring entries
    //    that don't also match an iGPU and breaking ties by largest VRAM).
    if let Some((id, _)) = devices
        .iter()
        .filter(|(_, desc)| dgpus.iter().any(|g| desc_matches_gpu(desc, &g.name)))
        .max_by_key(|(_, desc)| {
            (
                !igpus.iter().any(|g| desc_matches_gpu(desc, &g.name)),
                parsed_vram_mib(desc),
            )
        })
    {
        return Some(id.clone());
    }
    // 2. Otherwise pick the entry that does not match an iGPU, preferring largest reported VRAM.
    devices
        .iter()
        .filter(|(_, desc)| !igpus.iter().any(|g| desc_matches_gpu(desc, &g.name)))
        .max_by_key(|(_, desc)| parsed_vram_mib(desc))
        .map(|(id, _)| id.clone())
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

#[path = "local_flags_devices.rs"]
pub(crate) mod devices;

/// A family's output budget from which its launch aims past the usual context.
const LONG_OUTPUT: u32 = 65_536;

type FamilyCache =
    Mutex<BTreeMap<(PathBuf, u64, std::time::SystemTime), Option<Arc<ExecutionProfile>>>>;

/// The execution profile of the known family `model` belongs to: its
/// catalog row's, else the one its GGUF header names. `None` for a family
/// the routing facts don't cover, which keeps the engine's defaults.
pub fn family_profile(model: &Path) -> Option<Arc<ExecutionProfile>> {
    static CACHE: FamilyCache = Mutex::new(BTreeMap::new());
    let facts = routing::current();
    if let Some(m) = super::local_autoconfig::catalog_model_for(model) {
        let key = facts.model(m.id)?.profile.as_deref()?;
        return facts.profile(key).cloned().map(Arc::new);
    }
    let key = binary_stamp(model)?;
    if let Some(hit) = CACHE.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return hit;
    }
    let found = estimate::read_header(model).ok().and_then(|h| {
        facts.profile(facts.arch(&h.arch)?.profile_for(&h.header_name())?)?;
        let name = model.file_stem()?.to_string_lossy();
        Some(Arc::new(
            estimate::estimate(&name, &name, &h, None).execution,
        ))
    });
    if let Ok(mut c) = CACHE.lock() {
        c.insert(key, found.clone());
    }
    found
}

/// Whether the family writes long enough replies to want more context.
pub fn long_output(p: &ExecutionProfile) -> bool {
    p.output_tokens >= LONG_OUTPUT
}

/// Launch flags from a family's profile, each only when `options` lists it:
/// the sampling of the mode it starts in, kept reasoning across tool steps,
/// a thinking budget where the family needs one, and a cap on picture
/// tokens where pictures take a varying number. Per-request values still win.
pub fn family_flags(
    p: &ExecutionProfile,
    options: &BTreeSet<String>,
    ctx: u32,
    coding: bool,
    sees: bool,
) -> Vec<(&'static str, Option<String>)> {
    let mut out = Vec::new();
    let mut put = |flag: &'static str, value: Option<String>| {
        if options.contains(flag) {
            out.push((flag, value));
        }
    };
    let t = &p.thinking;
    let thinks = match t.mode {
        ThinkMode::None => false,
        ThinkMode::Switch => t.default_on,
        ThinkMode::Always | ThinkMode::Levels => true,
    };
    let s = &p.sampling;
    let thinking = s.thinking_code.filter(|_| coding).or(s.thinking);
    let sample = if thinks {
        thinking.or(s.non_thinking)
    } else {
        s.non_thinking.or(thinking)
    }
    .unwrap_or_default();
    let num = |v: Option<f32>| v.map(|v| v.to_string());
    for (flag, value) in [
        ("--temp", num(sample.temperature)),
        ("--top-p", num(sample.top_p)),
        ("--top-k", sample.top_k.map(|k| k.to_string())),
        ("--min-p", num(sample.min_p)),
        ("--repeat-penalty", num(sample.repeat_penalty)),
        ("--presence-penalty", num(sample.presence_penalty)),
    ] {
        if value.is_some() {
            put(flag, value);
        }
    }
    if let Some(keep) = &t.keep_thinking {
        let kwargs = serde_json::json!({ keep.kwarg.as_str(): keep.value });
        put("--chat-template-kwargs", Some(kwargs.to_string()));
    }
    let family = p.family.as_str();
    if t.keep_thinking.is_some() || (t.thinks() && matches!(family, "qwen3" | "qwen3.5")) {
        put("--reasoning-preserve", None);
    }
    // Hermes can think through its whole reply; half of it stays for the answer.
    if family == "hermes4" && t.thinks() {
        let budget = (ctx / 4).min(p.output_tokens / 2).max(512);
        put("--reasoning-budget", Some(budget.to_string()));
    }
    if sees && matches!(family, "qwen3-vl" | "qwen3.5" | "qwen4") {
        let most = super::local_fit::LOCAL_IMAGE_TOKENS;
        put("--image-max-tokens", Some(most.to_string()));
    }
    out
}

#[cfg(test)]
#[path = "local_flags_tests.rs"]
mod tests;
