//! The local model's self-check: why this computer's model is or isn't ready,
//! read from the files and the engine's own state, never guessed. It reads the
//! models folders (the chat model, its drafter, unfinished downloads, files
//! the engine can't see), the pick, the engine, the governor and the last
//! start, and says what's wrong in plain words and what the app does about it.
//!
//! Three places use it: the `local_ai_status` tool, the note a chat turn gets
//! when it asks about the local model ([`question`], [`note`]), and the line an
//! 18+ turn gets when the model can't take it ([`super::adult::no_local_notice`]),
//! so that reply needs no model at all.

use std::path::{Path, PathBuf};

use nyx_core::local_draft as ld;
use nyx_core::local_governor::Level;
use nyx_core::local_profile::{Backend, Gpu, GpuVendor};
use nyx_core::local_sysmem::HugePages;
use nyx_core::runtime_download::{self as rd, RocmProbe, VulkanProbe};
use serde::Serialize;

use super::local_vision::ProjectorRefusal;
use super::{local, local_autoconfig, local_gov, local_sidecar, local_spec};

/// Structured diagnostics reported by Local Doctor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorDetails {
    pub installed_variant: Option<String>,
    pub selected_variant: Option<String>,
    pub installed_pin: Option<String>,
    pub pinned_version: Option<String>,
    pub gpu_name: Option<String>,
    pub driver: Option<String>,
    pub vulkan_loader: bool,
    pub vulkan_icds: Vec<String>,
    pub vulkan_missing_hint: Option<String>,
    pub hip_path: Option<String>,
    pub gfx_arch: Option<String>,
    pub rocm_ready: Option<bool>,
    pub cpu_on_gpu_plan: bool,
    pub planned_backend: Option<String>,
    pub loaded_backend: Option<String>,
    /// Linux transparent huge pages: the setting, and advice when it can
    /// pause the engine.
    pub huge_pages: Option<String>,
}

/// Pure input snapshot for [`diagnose_environment`].
#[derive(Debug, Clone)]
pub struct EnvironmentInput {
    pub installed_variant: Option<String>,
    pub selected_variant: Option<String>,
    pub installed_build: Option<u32>,
    pub pinned_version: Option<String>,
    pub gpus: Vec<Gpu>,
    pub vulkan: VulkanProbe,
    pub rocm: RocmProbe,
    pub planned_backend: Option<Backend>,
    pub loaded_backend: Option<Backend>,
    pub gpu_notice_cpu_fallback: bool,
    pub huge_pages: Option<HugePages>,
}

/// What stands between the chat and this computer's model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Loaded, or starts on the next message.
    Ready,
    /// Starting now.
    Loading,
    /// Local AI is switched off.
    Off,
    /// No `llama-server`.
    NoEngine,
    /// No chat model the engine can load.
    NoModel,
    /// A game, low battery or heat paused it.
    Paused(String),
    /// It kept crashing, so the crash breaker holds it.
    Breaker(String),
    /// Running degraded (for example CPU-loaded on a GPU plan).
    Degraded(String),
    /// The files are there, but the last start failed.
    StartFailed(String),
}

/// The self-check's findings: the verdict, structured details, and every fact it read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub verdict: Verdict,
    /// One fact a line: folders, files, the pick, the drafter, the engine.
    pub facts: Vec<String>,
    pub details: DoctorDetails,
}

impl Report {
    /// One or two plain sentences: what's wrong and what the app does now.
    pub fn summary(&self) -> String {
        match &self.verdict {
            Verdict::Ready => "This computer's model is ready.".into(),
            Verdict::Loading => "This computer's model is starting now.".into(),
            Verdict::Off => "Local AI is switched off, so the model on disk isn't used.".into(),
            Verdict::NoEngine => {
                "The local engine (llama-server) isn't installed yet, so no model can run. Setting up Local AI downloads it.".into()
            }
            Verdict::NoModel => {
                "No chat model the engine can load is in the models folder.".into()
            }
            Verdict::Paused(why) => format!("The model is paused because {why}. It comes back by itself."),
            Verdict::Breaker(why) => format!("{}.", capital(why)),
            Verdict::Degraded(why) => format!("The model is running in a degraded mode: {why}."),
            Verdict::StartFailed(why) => format!(
                "The model is on disk, but it didn't start: {why}. It tries again on your next message."
            ),
        }
    }

    /// The summary, then every fact.
    pub fn text(&self) -> String {
        let mut out = vec![self.summary(), "What the check read:".into()];
        out.extend(self.facts.iter().map(|f| format!("- {f}")));
        out.join("\n")
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

fn size(bytes: u64) -> String {
    const GB: f64 = 1_000_000_000.0;
    if bytes >= 100_000_000 {
        format!("{:.1} GB", bytes as f64 / GB)
    } else {
        format!("{} MB", bytes / 1_000_000)
    }
}

/// Files in `dir` whose name ends in `ext` (case-insensitive), sorted.
fn files_with(dir: &Path, ext: &str) -> Vec<(PathBuf, u64)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<(PathBuf, u64)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?.to_ascii_lowercase();
            let md = e.metadata().ok()?;
            (md.is_file() && name.ends_with(ext)).then_some((p, md.len()))
        })
        .collect();
    out.sort();
    out
}

/// Folders the chat model may sit in, as the engine looks: the shared models
/// root, then the config folder's own.
fn model_dirs(config_dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ld::models_root().into_iter().collect();
    let own = config_dir.join("models");
    if !dirs.contains(&own) {
        dirs.push(own);
    }
    dirs
}

/// Folders the models folder keeps for other kinds; not a misplaced model.
const KIND_DIRS: &[&str] = &[ld::DRAFTERS_DIR, "image", "voice", "other"];

/// GGUFs one folder down that the engine never looks at.
fn tucked_away(dir: &Path) -> Vec<(PathBuf, u64)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.filter_map(|e| e.ok()) {
        let p = e.path();
        let skip = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| KIND_DIRS.iter().any(|k| k.eq_ignore_ascii_case(n)));
        if p.is_dir() && !skip {
            out.extend(
                files_with(&p, ".gguf")
                    .into_iter()
                    .filter(|(f, _)| !local_sidecar::helper_gguf(f)),
            );
        }
    }
    out
}

fn name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// How many model files the user added in `local_ai.json` (`ownFiles`).
fn added_files(config_dir: &Path) -> usize {
    std::fs::read_to_string(config_dir.join("local_ai.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("ownFiles")?.as_array().map(Vec::len))
        .unwrap_or(0)
}

/// What the models folders hold, one line each.
fn folder_facts(config_dir: &Path, facts: &mut Vec<String>) {
    for dir in model_dirs(config_dir) {
        if !dir.is_dir() {
            continue;
        }
        let ggufs = files_with(&dir, ".gguf");
        let (helpers, chat): (Vec<_>, Vec<_>) = ggufs
            .into_iter()
            .partition(|(p, _)| local_sidecar::helper_gguf(p));
        let list = |v: &[(PathBuf, u64)]| {
            v.iter()
                .map(|(p, b)| format!("{} ({})", name(p), size(*b)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        facts.push(if chat.is_empty() {
            format!("{}: no chat model.", dir.display())
        } else {
            format!("{}: {}.", dir.display(), list(&chat))
        });
        if !helpers.is_empty() {
            facts.push(format!(
                "Helper files there, never loaded as the chat model: {}.",
                list(&helpers)
            ));
        }
        for (model, _) in &chat {
            if let Err(why @ ProjectorRefusal::Mismatch(_)) =
                super::local_vision::projector_for(model)
            {
                facts.push(format!("{} can't read pictures: {why}.", name(model)));
            }
        }
        let parts = files_with(&dir, ".part");
        if !parts.is_empty() {
            facts.push(format!(
                "Unfinished downloads (they resume, and don't count until done): {}.",
                list(&parts)
            ));
        }
        let away = tucked_away(&dir);
        if !away.is_empty() {
            facts.push(format!(
                "In a subfolder the engine doesn't look in: {}. Pick it under Local AI, or move it into {}.",
                away.iter()
                    .map(|(p, b)| format!("{} ({})", p.display(), size(*b)))
                    .collect::<Vec<_>>()
                    .join(", "),
                dir.display()
            ));
        }
        let drafters = files_with(&dir.join(ld::DRAFTERS_DIR), ".gguf");
        if !drafters.is_empty() {
            facts.push(format!("Draft models: {}.", list(&drafters)));
        }
        if let Some(rec) = nyx_core::model_download::installed(&dir) {
            facts.push(format!("Last finished download there: {}.", rec.file));
        } else if dir.join(nyx_core::model_download::INSTALLED_FILE).is_file() {
            facts.push(
                "The download record there names a file that's gone or a different size.".into(),
            );
        }
    }
}

/// The huge page setting in words. Advice only: the app never changes it.
fn huge_pages_line(thp: &HugePages) -> String {
    let now = format!("{} (defrag {})", thp.enabled, thp.defrag);
    if thp.can_stall() {
        format!(
            "{now}. Linux may pause the engine to compact memory while a model loads; defrag=never avoids that. It's a system setting, so the app leaves it alone"
        )
    } else {
        now
    }
}

/// Pure evaluation of engine variant/pin, GPU/driver, Vulkan loader/ICD,
/// HIP/ROCm Tensile readiness, and CPU-loaded-on-a-GPU-plan degradation.
/// Returns `(details, facts, degraded_reason)`.
pub fn diagnose_environment(input: &EnvironmentInput) -> (DoctorDetails, Vec<String>, Option<String>) {
    let mut facts = Vec::new();
    let primary_gpu = input
        .gpus
        .iter()
        .find(|g| g.discrete())
        .or_else(|| input.gpus.first());
    let gpu_name = primary_gpu.map(|g| g.name.clone()).filter(|s| !s.is_empty());
    let driver = primary_gpu
        .map(|g| g.driver.clone())
        .filter(|s| !s.is_empty());
    let installed_pin = input.installed_build.map(|b| format!("b{b}"));

    if input.installed_variant.is_some() || input.selected_variant.is_some() {
        let inst = input.installed_variant.as_deref().unwrap_or("none");
        let sel = input.selected_variant.as_deref().unwrap_or("unknown");
        if input.installed_variant.is_some()
            && input.selected_variant.is_some()
            && inst != sel
        {
            facts.push(format!(
                "Engine variant: installed {inst}, selected {sel} (mismatch)."
            ));
        } else {
            facts.push(format!("Engine variant: installed {inst}, selected {sel}."));
        }
    }
    if installed_pin.is_some() || input.pinned_version.is_some() {
        let have = installed_pin.as_deref().unwrap_or("unknown");
        let want = input.pinned_version.as_deref().unwrap_or("unknown");
        facts.push(format!("Engine pin: {have} (pinned {want})."));
    }
    if let Some(name) = gpu_name.as_deref() {
        match driver.as_deref() {
            Some(drv) => facts.push(format!("GPU: {name} (driver {drv}).")),
            None => facts.push(format!("GPU: {name}.")),
        }
    }
    if input.vulkan.ready {
        if !input.vulkan.icd_files.is_empty() {
            facts.push(format!(
                "Vulkan: loader found, ICDs: {}.",
                input.vulkan.icd_files.join(", ")
            ));
        } else {
            facts.push("Vulkan: loader found.".into());
        }
    } else if let Some(msg) = rd::vulkan_missing_message(&input.vulkan) {
        facts.push(format!("Vulkan: {msg}"));
    }

    let has_amd = input.gpus.iter().any(|g| g.vendor == GpuVendor::Amd);
    let rocm_relevant = has_amd
        || input.rocm.hip_path.is_some()
        || input.selected_variant.as_deref() == Some("rocm")
        || input.installed_variant.as_deref() == Some("rocm");
    let rocm_ready = rocm_relevant.then_some(input.rocm.ready);
    if rocm_relevant {
        let hip = input.rocm.hip_path.as_deref().unwrap_or("not found");
        let arch = input.rocm.gfx_arch.as_deref().unwrap_or("unknown");
        if input.rocm.ready {
            facts.push(format!(
                "ROCm/HIP: path {hip}, arch {arch}, Tensile kernels ready."
            ));
        } else {
            let reason = input
                .rocm
                .fallback_reason
                .as_deref()
                .unwrap_or("using Vulkan instead.");
            facts.push(format!("ROCm/HIP: path {hip}, arch {arch} — {reason}"));
        }
    }

    let huge_pages = input.huge_pages.as_ref().map(huge_pages_line);
    if let Some(line) = &huge_pages {
        facts.push(format!("Transparent huge pages: {line}."));
    }

    let gpu_planned = input.planned_backend.is_some_and(|b| b != Backend::Cpu);
    let cpu_loaded = input.loaded_backend == Some(Backend::Cpu) || input.gpu_notice_cpu_fallback;
    let cpu_on_gpu_plan =
        (gpu_planned && cpu_loaded) || (input.gpu_notice_cpu_fallback && primary_gpu.is_some());
    let degraded_reason = if cpu_on_gpu_plan {
        let planned = input
            .planned_backend
            .filter(|b| *b != Backend::Cpu)
            .map(Backend::label)
            .unwrap_or("GPU");
        let why = format!("loaded on CPU instead of planned {planned} GPU backend");
        facts.push(format!("GPU plan degraded: {why}."));
        Some(why)
    } else {
        None
    };

    let details = DoctorDetails {
        installed_variant: input.installed_variant.clone(),
        selected_variant: input.selected_variant.clone(),
        installed_pin,
        pinned_version: input.pinned_version.clone(),
        gpu_name,
        driver,
        vulkan_loader: input.vulkan.loader_found,
        vulkan_icds: input.vulkan.icd_files.clone(),
        vulkan_missing_hint: input.vulkan.missing_package_hint.clone(),
        hip_path: input.rocm.hip_path.clone(),
        gfx_arch: input.rocm.gfx_arch.clone(),
        rocm_ready,
        cpu_on_gpu_plan,
        planned_backend: input.planned_backend.map(|b| b.label().to_string()),
        loaded_backend: input.loaded_backend.map(|b| b.label().to_string()),
        huge_pages,
    };
    (details, facts, degraded_reason)
}

/// Read everything and decide. Reads files and in-memory state only: it never
/// starts the model or touches the network.
pub fn diagnose(config_dir: &Path) -> Report {
    let mut facts = Vec::new();
    let on = local::switched_on();
    facts.push(format!(
        "Local AI switch: {}.",
        if on { "on" } else { "off" }
    ));
    let binary = local_sidecar::find_binary(config_dir);
    facts.push(match &binary {
        Some(b) => format!("Engine: {}.", b.display()),
        None => "Engine: llama-server not found in the app's bin folder or on PATH.".into(),
    });
    if let Some((skipped, why)) = rd::refused_engine() {
        facts.push(format!("Skipped engine {}: {why}", skipped.display()));
    }
    let gpus = local_autoconfig::profile()
        .map(|p| p.gpus)
        .unwrap_or_default();
    let selected = rd::selected_manifest_for_host(&gpus);
    let selected_variant = selected.as_ref().map(|(m, _)| {
        m.variant
            .clone()
            .unwrap_or_else(|| match rd::platform_key() {
                Some("macos-aarch64") => "metal".into(),
                Some("macos-x86_64") => "cpu".into(),
                Some(_) => "vulkan".into(),
                None => "cpu".into(),
            })
    });
    let (planned_backend, loaded_backend) = local_sidecar::backend_status(config_dir);
    let gpu_notice_cpu_fallback =
        local_sidecar::gpu_notice().is_some_and(|n| n.title.to_ascii_lowercase().contains("cpu"));
    let env_input = EnvironmentInput {
        installed_variant: rd::installed_variant_display(config_dir),
        selected_variant,
        installed_build: rd::own_engine_build(config_dir),
        pinned_version: selected
            .as_ref()
            .map(|(m, _)| m.version.clone())
            .or_else(rd::pinned_version_for_host),
        vulkan: rd::probe_vulkan(&gpus),
        rocm: rd::probe_rocm(&gpus),
        gpus,
        planned_backend,
        loaded_backend,
        gpu_notice_cpu_fallback,
        huge_pages: nyx_core::local_sysmem::huge_pages(),
    };
    let (details, env_facts, degraded_reason) = diagnose_environment(&env_input);
    facts.extend(env_facts);
    facts.extend(gpu_backend_facts(
        binary.as_deref(),
        &rd::missing_engine_libs(config_dir),
    ));
    facts.extend(super::local_engine_ab::facts(config_dir));
    folder_facts(config_dir, &mut facts);
    let added = added_files(config_dir);
    if added > 0 {
        facts.push(match local_sidecar::own_model(config_dir) {
            Some(f) => format!(
                "Added model file: {} (loads when no downloaded model is there).",
                f.display()
            ),
            None => format!("None of the {added} added model file(s) is on disk."),
        });
    }
    let model = local_sidecar::find_model(config_dir);
    facts.push(match &model {
        Some(m) => format!("The engine loads: {}.", m.display()),
        None => "The engine finds no chat model to load.".into(),
    });
    if let Some((drafter, decision)) = local_spec::draft_status() {
        facts.push(draft_fact(&drafter, decision));
    }
    let start_error = local::start_failure();
    if let Some(e) = &start_error {
        facts.push(format!("Last start: failed ({e})."));
    }
    let verdict = if !on {
        Verdict::Off
    } else if binary.is_none() {
        Verdict::NoEngine
    } else if model.is_none() {
        Verdict::NoModel
    } else if local_gov::level() == Level::Unload {
        Verdict::Paused(local_gov::reason().to_string())
    } else if let Err(why) = local_gov::may_start(local_sidecar::unix_ms()) {
        Verdict::Breaker(why)
    } else if let Some(e) = start_error {
        Verdict::StartFailed(e)
    } else if let Some(why) = degraded_reason {
        Verdict::Degraded(why)
    } else {
        match local_sidecar::runtime(config_dir) {
            local_sidecar::Runtime::Loading => Verdict::Loading,
            local_sidecar::Runtime::Error(e) => Verdict::StartFailed(e),
            _ => Verdict::Ready,
        }
    };
    Report {
        verdict,
        facts,
        details,
    }
}

/// Why the engine's GPU backend can't run: libraries the installed build
/// needs and this computer lacks, and each GPU backend the last start's
/// `llama-server.log` says failed to load (the server then runs on the CPU).
fn gpu_backend_facts(binary: Option<&Path>, missing: &[String]) -> Vec<String> {
    let mut facts = Vec::new();
    if !missing.is_empty() {
        facts.push(format!(
            "The installed engine build needs {} on this computer and can't find them, so its GPU backend can't load. Get engine in Settings → Local AI swaps in the standard build, which uses the GPU through Vulkan.",
            missing.join(" and ")
        ));
    }
    let log = binary
        .and_then(|b| std::fs::read_to_string(local_sidecar::server_log_path(b)).ok())
        .unwrap_or_default();
    for (backend, why) in local_sidecar::unloaded_backends(&log) {
        facts.push(format!(
            "GPU backend: {} didn't load at the last start ({why}), so the model ran on the CPU.",
            backend.label()
        ));
    }
    facts
}

/// The turn asks why this computer's model isn't ready, or to check it.
pub fn question(text: &str) -> bool {
    let t = super::ask::own_words(text).to_lowercase();
    const LOCAL: &[&str] = &[
        "local model",
        "local ai",
        "local llm",
        "on-device model",
        "on device model",
        "draft model",
        "drafter",
        "model folder",
        "models folder",
        "model directory",
        "models directory",
    ];
    const ASK: &[&str] = &[
        "ready", "working", "work?", "detect", "pick", "find", "found", "load", "diagnose",
        "check", "why", "broke", "fix", "see it", "recogni", "running", "start",
    ];
    LOCAL.iter().any(|w| t.contains(w)) && ASK.iter().any(|w| t.contains(w))
}

pub const NOTE_OPENS: &str = "[Local check] ";

/// The note a turn asking about the local model carries: the check's result,
/// and that the answer comes from it.
pub fn note(report: &Report) -> String {
    format!(
        "{NOTE_OPENS}The user asked about this computer's model. The app just read its model folders and engine:\n{}\nTell the user what it found and what the app is doing about it, plainly and in your own voice. This check is the look at their files: never say you can't reach their files, and never ask them to check folders, paths or file names themselves. If a step is truly theirs (a switch only they should flip), name it once. Don't mention this note.",
        report.text()
    )
}

/// The check's line for the running model's drafter and its decision.
fn draft_fact(drafter: &str, decision: ld::Decision) -> String {
    match decision {
        ld::Decision::On => format!("Draft model {drafter}: on."),
        ld::Decision::Off(why) => format!("Draft model {drafter}: off, because {why}."),
        ld::Decision::NeedsTest => {
            format!("Draft model {drafter}: off until its speed test shows it helps.")
        }
        ld::Decision::Held(why) => {
            format!("Draft model {drafter}: held back until its speed test passes, because {why}.")
        }
        ld::Decision::NoRoom => format!(
            "Draft model {drafter}: off, because {}.",
            local_spec::DRAFT_NO_ROOM
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gpu_backend_that_could_not_load_is_named_in_the_check() {
        let dir = std::env::temp_dir().join(format!("nyx-doctor-gpu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("llama-server.exe");
        std::fs::write(&bin, b"fake").unwrap();
        assert!(
            gpu_backend_facts(Some(&bin), &[]).is_empty(),
            "no log, no fact"
        );
        std::fs::write(
            dir.join("llama-server.log"),
            "load_backend: failed to load C:\\nyx\\bin\\ggml-hip.dll: The specified module could not be found.\nmain: server is listening\n",
        )
        .unwrap();
        let missing = vec!["hipblas.dll".to_string(), "rocblas.dll".to_string()];
        assert_eq!(
            gpu_backend_facts(Some(&bin), &missing),
            vec![
                "The installed engine build needs hipblas.dll and rocblas.dll on this computer and can't find them, so its GPU backend can't load. Get engine in Settings → Local AI swaps in the standard build, which uses the GPU through Vulkan.".to_string(),
                "GPU backend: ROCm didn't load at the last start (ggml-hip.dll: The specified module could not be found.), so the model ran on the CPU.".to_string(),
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_draft_line_says_on_off_pending_or_no_room() {
        let d = "Gemma 4 12B draft model";
        assert_eq!(
            draft_fact(d, ld::Decision::On),
            "Draft model Gemma 4 12B draft model: on."
        );
        assert_eq!(
            draft_fact(
                d,
                ld::Decision::Off("the speed test found the draft model didn't help")
            ),
            "Draft model Gemma 4 12B draft model: off, because the speed test found the draft model didn't help."
        );
        assert_eq!(
            draft_fact(d, ld::Decision::NeedsTest),
            "Draft model Gemma 4 12B draft model: off until its speed test shows it helps."
        );
        assert_eq!(
            draft_fact(d, ld::Decision::NoRoom),
            "Draft model Gemma 4 12B draft model: off, because the draft model doesn't fit beside the model on this computer."
        );
    }

    #[test]
    fn asks_about_the_local_model_get_the_check_and_others_dont() {
        for ask in [
            "why does the app keep saying that no local model is ready when one is downloaded along with draft model",
            "check the model directory for me then diagnose why its not picking it up",
            "is my local ai working?",
            "why won't the drafter load",
        ] {
            assert!(question(ask), "{ask}");
        }
        for ask in [
            "keep going",
            "whats a good budget gaming mouse",
            "check my wifi",
            "load my last save in elden ring",
        ] {
            assert!(!question(ask), "{ask}");
        }
    }

    #[test]
    fn a_failed_start_says_the_files_are_there_and_that_it_retries() {
        let r = Report {
            verdict: Verdict::StartFailed("the draft model's tokenizer doesn't match".into()),
            facts: vec!["Engine: /bin/llama-server.".into()],
            details: DoctorDetails::default(),
        };
        assert_eq!(
            r.summary(),
            "The model is on disk, but it didn't start: the draft model's tokenizer doesn't match. It tries again on your next message."
        );
        assert_eq!(
            r.text(),
            "The model is on disk, but it didn't start: the draft model's tokenizer doesn't match. It tries again on your next message.\nWhat the check read:\n- Engine: /bin/llama-server."
        );
        let n = note(&r);
        assert!(n.starts_with(NOTE_OPENS), "{n}");
        assert!(n.contains("never ask them to check folders"), "{n}");
    }

    #[test]
    fn doctor_reports_variant_pin_driver_vulkan_hip_arch_and_degraded_cpu_on_gpu_plan() {
        let gpu = Gpu {
            vendor: GpuVendor::Amd,
            name: "AMD Radeon RX 9070 XT".into(),
            vram_mb: 16_304,
            free_vram_mb: None,
            integrated: false,
            unified: false,
            driver: "25.2.0".into(),
            device_id: None,
            gfx: None,
        };
        let input = EnvironmentInput {
            installed_variant: Some("rocm".into()),
            selected_variant: Some("vulkan".into()),
            installed_build: Some(13_600),
            pinned_version: Some("b13695".into()),
            gpus: vec![gpu.clone()],
            vulkan: rd::probe_vulkan_with(
                "linux",
                "cachyos",
                "arch",
                std::slice::from_ref(&gpu),
                true,
                vec!["radeon_icd.x86_64.json".into()],
            ),
            rocm: rd::probe_rocm_with(
                Some("/opt/rocm"),
                Some("gfx1201"),
                true,
                &["TensileLibrary_lazy_gfx1201.dat".into()],
            ),
            planned_backend: Some(Backend::Vulkan),
            loaded_backend: Some(Backend::Cpu),
            gpu_notice_cpu_fallback: false,
            huge_pages: Some(HugePages {
                enabled: "always".into(),
                defrag: "madvise".into(),
            }),
        };
        let (details, facts, degraded) = diagnose_environment(&input);
        assert_eq!(details.installed_variant.as_deref(), Some("rocm"));
        assert_eq!(details.selected_variant.as_deref(), Some("vulkan"));
        assert_eq!(details.installed_pin.as_deref(), Some("b13600"));
        assert_eq!(details.pinned_version.as_deref(), Some("b13695"));
        assert_eq!(details.driver.as_deref(), Some("25.2.0"));
        assert!(details.vulkan_loader);
        assert_eq!(details.vulkan_icds, vec!["radeon_icd.x86_64.json"]);
        assert_eq!(details.hip_path.as_deref(), Some("/opt/rocm"));
        assert_eq!(details.gfx_arch.as_deref(), Some("gfx1201"));
        assert_eq!(details.rocm_ready, Some(true));
        assert!(details.cpu_on_gpu_plan);
        assert!(degraded.is_some());
        let report = Report {
            verdict: Verdict::Degraded(degraded.unwrap()),
            facts: facts.clone(),
            details,
        };
        assert_ne!(report.verdict, Verdict::Ready);
        assert!(report.summary().contains("degraded mode"));
        let joined = facts.join("\n");
        assert!(joined.contains("mismatch"), "{joined}");
        assert!(joined.contains("b13600"), "{joined}");
        assert!(joined.contains("gfx1201"), "{joined}");
        assert!(joined.contains("GPU plan degraded"), "{joined}");
        assert!(
            facts.contains(&"Transparent huge pages: always (defrag madvise). Linux may pause the engine to compact memory while a model loads; defrag=never avoids that. It's a system setting, so the app leaves it alone.".to_string()),
            "{joined}"
        );
    }

    #[test]
    fn huge_pages_that_never_defragment_need_no_advice() {
        let line = |enabled: &str, defrag: &str| {
            huge_pages_line(&HugePages {
                enabled: enabled.into(),
                defrag: defrag.into(),
            })
        };
        assert_eq!(line("madvise", "never"), "madvise (defrag never)");
        assert_eq!(line("never", "madvise"), "never (defrag madvise)");
    }

    #[test]
    fn doctor_reports_missing_vulkan_icd_package_name() {
        let gpu = Gpu {
            vendor: GpuVendor::Amd,
            name: "AMD Radeon RX 9070 XT".into(),
            vram_mb: 16_304,
            free_vram_mb: None,
            integrated: false,
            unified: false,
            driver: "25.2.0".into(),
            device_id: None,
            gfx: None,
        };
        let input = EnvironmentInput {
            installed_variant: Some("vulkan".into()),
            selected_variant: Some("vulkan".into()),
            installed_build: Some(13_695),
            pinned_version: Some("b13695".into()),
            gpus: vec![gpu.clone()],
            vulkan: rd::probe_vulkan_with("linux", "cachyos", "arch", &[gpu], true, vec![]),
            rocm: rd::probe_rocm_with(None, None, false, &[]),
            planned_backend: Some(Backend::Vulkan),
            loaded_backend: Some(Backend::Vulkan),
            gpu_notice_cpu_fallback: false,
            huge_pages: None,
        };
        let (details, facts, degraded) = diagnose_environment(&input);
        assert!(!details.cpu_on_gpu_plan);
        assert_eq!(degraded, None);
        assert_eq!(details.huge_pages, None);
        assert!(!facts.iter().any(|f| f.contains("huge pages")), "{facts:?}");
        assert_eq!(
            details.vulkan_missing_hint.as_deref(),
            Some("vulkan-radeon")
        );
        assert!(
            facts.iter().any(|f| f.contains("vulkan-radeon")),
            "{facts:?}"
        );
    }

    #[test]
    fn the_folder_read_finds_unfinished_downloads_drafters_and_tucked_away_models() {
        let dir = std::env::temp_dir().join(format!("gh-doctor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        std::fs::create_dir_all(models.join(ld::DRAFTERS_DIR)).unwrap();
        std::fs::create_dir_all(models.join("gemma")).unwrap();
        std::fs::write(models.join("big.gguf.part"), vec![0u8; 10]).unwrap();
        std::fs::write(models.join(ld::DRAFTERS_DIR).join("small.gguf"), b"d").unwrap();
        std::fs::write(models.join("gemma").join("gemma-26b.gguf"), b"m").unwrap();
        std::fs::write(models.join("vision-mmproj-f16.gguf"), b"p").unwrap();
        let mut facts = Vec::new();
        folder_facts(&dir, &mut facts);
        let all = facts.join("\n");
        assert!(
            all.contains(&format!("{}: no chat model.", models.display())),
            "{all}"
        );
        assert!(all.contains("Unfinished downloads"), "{all}");
        assert!(all.contains("big.gguf.part (0 MB)"), "{all}");
        assert!(all.contains("Draft models: small.gguf (0 MB)."), "{all}");
        assert!(all.contains("gemma-26b.gguf"), "{all}");
        assert!(
            all.contains("subfolder the engine doesn't look in"),
            "{all}"
        );
        assert!(
            all.contains("never loaded as the chat model: vision-mmproj-f16.gguf"),
            "{all}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
