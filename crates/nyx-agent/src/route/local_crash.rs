//! Actionable crash and startup-failure classification for local model runs.
//!
//! Maps raw engine errors and `llama-server` log output to plain-language
//! titles, explanations, and specific recovery action buttons so users know
//! what went wrong and what to click next. Pure module (no I/O).

use serde::{Deserialize, Serialize};

/// Category of local model startup or runtime crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CrashKind {
    OutOfMemory,
    GpuDriverReset,
    BackendLoadFailed,
    ModelLoadFailed,
    PortConflict,
    Unknown,
}

/// Specific one-click recovery action exposed in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CrashActionKind {
    LowerContext,
    MoreExpertsInRam,
    SwitchSmallerModel,
    SwitchToVulkan,
    UpdateEngine,
    RunOnCpu,
    RetryStart,
    RescanHardware,
    BackToAuto,
}

/// One labeled recovery button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashAction {
    pub kind: CrashActionKind,
    pub label: String,
}

impl CrashAction {
    fn new(kind: CrashActionKind, label: &str) -> Self {
        Self {
            kind,
            label: label.to_string(),
        }
    }
}

/// Plain-language diagnosis and actionable recovery buttons for a crash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashAdvice {
    pub kind: CrashKind,
    pub title: String,
    pub detail: String,
    pub actions: Vec<CrashAction>,
}

impl CrashAdvice {
    /// Leave the recovery buttons to the out-of-memory fixes shown below,
    /// which know what this launch can still give up.
    pub fn beside_memory_fixes(mut self) -> Self {
        if self.kind == CrashKind::OutOfMemory {
            self.actions.clear();
            self.detail =
                "The model or its context window needed more memory than was free. The fixes below load it again with less.".into();
        }
        self
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// What kept a model from loading.
enum LoadFailure {
    /// The engine doesn't know the model's architecture yet.
    NewerModel,
    ModelFile,
    Backend,
}

/// A line that says the model file itself is bad. "truncated" and "corrupt"
/// alone don't: every finished reply logs `truncated = 0`.
fn bad_model_line(line: &str) -> bool {
    contains_any(line, &["invalid gguf", "invalid magic"])
        || (contains_any(line, &["corrupt", "truncated"])
            && contains_any(line, &["gguf", "model", "tensor"])
            && !line.contains("truncated ="))
}

/// A line that says a GPU backend or its driver didn't load.
fn bad_backend_line(line: &str) -> bool {
    contains_any(
        line,
        &[
            "cannot open shared object",
            "specified module could not be found",
            "no vulkan devices",
            "failed to initialize vulkan",
            "vulkan icd",
            "hiperrornodevice",
            "gpu backend failed",
            "missing library",
            "tensile",
        ],
    ) || (line.contains("failed to load")
        && contains_any(line, &["backend", "ggml-", ".dll", ".so", ".dylib"]))
}

/// The engine ends every failed load with "failed to load model", whatever
/// the cause, so that line counts only when nothing names the cause. `err` is
/// the reason already picked from the log, so it is read first.
fn load_failure(err: &str, log: &str) -> Option<LoadFailure> {
    let texts = [err.to_ascii_lowercase(), log.to_ascii_lowercase()];
    let any = |test: fn(&str) -> bool| texts.iter().any(|t| t.lines().any(test));
    if any(|l| l.contains("unknown model architecture")) {
        return Some(LoadFailure::NewerModel);
    }
    if any(bad_model_line) {
        return Some(LoadFailure::ModelFile);
    }
    for text in &texts {
        if text.lines().any(bad_backend_line) {
            return Some(LoadFailure::Backend);
        }
        if contains_any(
            text,
            &[
                "failed to load model",
                "error loading model",
                "couldn't load the model file",
            ],
        ) {
            return Some(LoadFailure::ModelFile);
        }
    }
    any(|l| l.contains("failed to load") || l.contains("rocm")).then_some(LoadFailure::Backend)
}

fn backend_load_failed(vulkan_hint: Option<&str>, macos: bool) -> CrashAdvice {
    let (detail, engine) = if macos {
        (
            "The engine's Metal backend could not initialize. Update the engine, rescan hardware, or run on CPU.".into(),
            CrashAction::new(CrashActionKind::UpdateEngine, "Update engine"),
        )
    } else {
        (
            match vulkan_hint.map(str::trim).filter(|s| !s.is_empty()) {
                Some(hint) => format!("The GPU backend could not initialize. {hint}"),
                None => "The GPU backend library or driver could not initialize. Install the standard Vulkan engine, rescan hardware, or run on CPU.".into(),
            },
            CrashAction::new(CrashActionKind::SwitchToVulkan, "Get standard Vulkan engine"),
        )
    };
    CrashAdvice {
        kind: CrashKind::BackendLoadFailed,
        title: "GPU backend could not load".into(),
        detail,
        actions: vec![
            engine,
            CrashAction::new(CrashActionKind::RescanHardware, "Rescan hardware"),
            CrashAction::new(CrashActionKind::RunOnCpu, "Run on CPU"),
        ],
    }
}

/// Classify a local model error + recent server log into actionable advice
/// for this computer's OS.
pub fn classify(err: &str, log: &str, vulkan_hint: Option<&str>, is_moe: bool) -> CrashAdvice {
    classify_on(std::env::consts::OS, err, log, vulkan_hint, is_moe)
}

/// [`classify`] for `os`. macOS engines run on Metal, so Vulkan is never
/// offered there.
fn classify_on(
    os: &str,
    err: &str,
    log: &str,
    vulkan_hint: Option<&str>,
    is_moe: bool,
) -> CrashAdvice {
    let macos = os == "macos";
    let combined = format!("{}\n{}", err.trim(), log.trim()).to_ascii_lowercase();

    if contains_any(
        &combined,
        &[
            "port is held by another process",
            "address already in use",
            "eaddrinuse",
            "couldn't bind http server socket",
            "failed to bind",
        ],
    ) {
        return CrashAdvice {
            kind: CrashKind::PortConflict,
            title: "Local model server port is busy".into(),
            detail: "Another process is holding the port the local server tried to use. Retry on a free port or switch back to Auto.".into(),
            actions: vec![
                CrashAction::new(CrashActionKind::RetryStart, "Retry on a free port"),
                CrashAction::new(CrashActionKind::BackToAuto, "Back to Auto"),
            ],
        };
    }

    if contains_any(
        &combined,
        &[
            "out of memory",
            "not enough memory",
            "cudamalloc",
            "hiperroroutofmemory",
            "vk_error_out_of_device_memory",
            "erroroutofdevicememory",
            "failed to allocate",
            "failed to fit",
            "ran out of",
            " oom",
            "(oom",
            "oom:",
        ],
    ) || super::local_oom::out_of_memory(&combined)
    {
        let mut actions = vec![CrashAction::new(
            CrashActionKind::LowerContext,
            "Lower context",
        )];
        if is_moe {
            actions.push(CrashAction::new(
                CrashActionKind::MoreExpertsInRam,
                "Keep more layers in RAM",
            ));
        }
        actions.push(CrashAction::new(
            CrashActionKind::SwitchSmallerModel,
            "Switch to a smaller model",
        ));
        return CrashAdvice {
            kind: CrashKind::OutOfMemory,
            title: "Not enough memory for this model".into(),
            detail: "The model or its context window exceeded available GPU or system memory. Lower the context size, offload more layers to RAM, or pick a smaller model.".into(),
            actions,
        };
    }

    if contains_any(
        &combined,
        &[
            "vk_error_device_lost",
            "errordevicelost",
            "dxgi_error_device_hung",
            "dxgi_error_device_removed",
            "device lost",
            "tdr",
            "gpu hang",
            "gpu reset",
            "ring gfx",
            "hiperrorlaunchfailure",
            "cuda_error_launch_timeout",
            "watchdog timeout",
        ],
    ) {
        let mut actions = vec![CrashAction::new(
            CrashActionKind::LowerContext,
            "Lower context & retry",
        )];
        let detail = if macos {
            "The GPU stopped responding or macOS reset it. Lowering the context or running on CPU avoids the hang."
        } else {
            actions.push(CrashAction::new(
                CrashActionKind::SwitchToVulkan,
                "Use standard Vulkan engine",
            ));
            "The GPU stopped responding or the driver reset it (TDR / device lost). Lowering the context, switching to the standard Vulkan engine, or running on CPU avoids the hang."
        };
        actions.push(CrashAction::new(CrashActionKind::RunOnCpu, "Run on CPU"));
        return CrashAdvice {
            kind: CrashKind::GpuDriverReset,
            title: "Graphics driver reset while running".into(),
            detail: detail.into(),
            actions,
        };
    }

    if let Some(cause) = load_failure(err, log) {
        return match cause {
            LoadFailure::NewerModel => CrashAdvice {
                kind: CrashKind::ModelLoadFailed,
                title: "This model needs a newer engine".into(),
                detail: "The installed engine doesn't know this model's architecture. Update the engine, or go back to Auto to use another model.".into(),
                actions: vec![
                    CrashAction::new(CrashActionKind::UpdateEngine, "Update engine"),
                    CrashAction::new(CrashActionKind::BackToAuto, "Back to Auto"),
                ],
            },
            LoadFailure::ModelFile => CrashAdvice {
                kind: CrashKind::ModelLoadFailed,
                title: "Model file could not be loaded".into(),
                detail: "The model file may be incomplete, damaged, or made for a newer engine. Download it again and retry, update the engine, or go back to Auto.".into(),
                actions: vec![
                    CrashAction::new(CrashActionKind::RetryStart, "Try again"),
                    CrashAction::new(CrashActionKind::UpdateEngine, "Update engine"),
                    CrashAction::new(CrashActionKind::BackToAuto, "Back to Auto"),
                ],
            },
            LoadFailure::Backend => backend_load_failed(vulkan_hint, macos),
        };
    }

    let detail = if err.trim().is_empty() {
        "The local model server stopped unexpectedly. Try starting again or return to Auto.".into()
    } else {
        err.trim().to_string()
    };
    CrashAdvice {
        kind: CrashKind::Unknown,
        title: "Local model could not start".into(),
        detail,
        actions: vec![
            CrashAction::new(CrashActionKind::RetryStart, "Try starting again"),
            CrashAction::new(CrashActionKind::BackToAuto, "Back to Auto"),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_oom_with_moe_option_when_applicable() {
        let dense = classify(
            "local model server stopped before it was ready",
            "ggml_vulkan: Device memory allocation failed: ErrorOutOfDeviceMemory",
            None,
            false,
        );
        assert_eq!(dense.kind, CrashKind::OutOfMemory);
        assert_eq!(
            dense.actions.iter().map(|a| a.kind).collect::<Vec<_>>(),
            vec![
                CrashActionKind::LowerContext,
                CrashActionKind::SwitchSmallerModel,
            ]
        );

        let moe = classify("cudaMalloc failed: out of memory", "", None, true);
        assert_eq!(moe.kind, CrashKind::OutOfMemory);
        assert_eq!(
            moe.actions.iter().map(|a| a.kind).collect::<Vec<_>>(),
            vec![
                CrashActionKind::LowerContext,
                CrashActionKind::MoreExpertsInRam,
                CrashActionKind::SwitchSmallerModel,
            ]
        );
    }

    #[test]
    fn memory_refusals_count_as_out_of_memory_and_defer_to_its_fixes() {
        for err in [
            "Not enough free RAM to load this model (needs 9000 MB, 4000 MB usable free).",
            "this model is too big for this computer: it needs about 40 GB",
            "hipErrorOutOfMemory",
        ] {
            let advice = classify(err, "", None, false);
            assert_eq!(advice.kind, CrashKind::OutOfMemory, "{err}");
            assert_eq!(advice.beside_memory_fixes().actions, vec![]);
        }
        let port = classify("address already in use", "", None, false);
        assert_eq!(port.clone().beside_memory_fixes(), port);
    }

    #[test]
    fn classifies_tdr_and_device_lost_across_vendors() {
        for sample in [
            "VK_ERROR_DEVICE_LOST",
            "DXGI_ERROR_DEVICE_HUNG",
            "amdgpu: ring gfx timeout, GPU reset triggered",
            "hipErrorLaunchFailure on kernel dispatch",
            "cuda_error_launch_timeout watchdog timeout",
        ] {
            let advice = classify_on("linux", "server crashed", sample, None, false);
            assert_eq!(advice.kind, CrashKind::GpuDriverReset, "{sample}");
            assert_eq!(
                advice.actions.iter().map(|a| a.kind).collect::<Vec<_>>(),
                vec![
                    CrashActionKind::LowerContext,
                    CrashActionKind::SwitchToVulkan,
                    CrashActionKind::RunOnCpu,
                ]
            );
        }
    }

    #[test]
    fn classifies_backend_load_failure_and_includes_vulkan_hint() {
        let hint = "No Vulkan ICD driver manifest was found on this computer. Install vulkan-radeon and rescan to run local models on your GPU.";
        let advice = classify_on(
            "linux",
            "GPU backend failed",
            "load_backend: failed to load libggml-hip.so: cannot open shared object file",
            Some(hint),
            false,
        );
        assert_eq!(advice.kind, CrashKind::BackendLoadFailed);
        assert!(advice.detail.contains("vulkan-radeon"), "{}", advice.detail);
        assert_eq!(
            advice.actions.iter().map(|a| a.kind).collect::<Vec<_>>(),
            vec![
                CrashActionKind::SwitchToVulkan,
                CrashActionKind::RescanHardware,
                CrashActionKind::RunOnCpu,
            ]
        );
    }

    #[test]
    fn classifies_port_conflict_and_unknown() {
        let port = classify(
            "local model server port is held by another process",
            "main: couldn't bind HTTP server socket, port: 8080",
            None,
            false,
        );
        assert_eq!(port.kind, CrashKind::PortConflict);
        assert_eq!(
            port.actions.iter().map(|a| a.kind).collect::<Vec<_>>(),
            vec![CrashActionKind::RetryStart, CrashActionKind::BackToAuto]
        );

        let unknown = classify("unexpected tokenizer mismatch", "", None, false);
        assert_eq!(unknown.kind, CrashKind::Unknown);
        assert_eq!(unknown.detail, "unexpected tokenizer mismatch");
        assert_eq!(
            unknown.actions.iter().map(|a| a.kind).collect::<Vec<_>>(),
            vec![CrashActionKind::RetryStart, CrashActionKind::BackToAuto]
        );
    }

    fn kinds(advice: &CrashAdvice) -> Vec<CrashActionKind> {
        advice.actions.iter().map(|a| a.kind).collect()
    }

    #[test]
    fn a_bad_model_file_is_not_a_gpu_backend_failure() {
        let generic = "llama_model_load_from_file_impl: failed to load model";
        for (err, log) in [
            (generic, ""),
            ("server stopped", generic),
            ("server stopped", "gguf_init_from_file: invalid magic characters: 'abcd', expected 'GGUF'"),
            ("invalid GGUF file", ""),
            ("server stopped", "llama_model_load: error loading model: tensor 'blk.0' data is not within the file bounds, model is corrupted or incomplete"),
            ("the model file is truncated", ""),
            // A GPU that started fine is not to blame.
            ("server stopped", "llama_model_load_from_file_impl: using device ROCm0 (Test GPU)\nllama_model_load_from_file_impl: failed to load model"),
            // Nor is another backend's missing library, once the cause is known.
            (
                "the local model stopped: it couldn't load the model file (gguf_init_from_file: failed to read magic)",
                "load_backend: failed to load ggml-cuda.dll: The specified module could not be found.",
            ),
        ] {
            let advice = classify_on("linux", err, log, None, false);
            assert_eq!(advice.kind, CrashKind::ModelLoadFailed, "{err} / {log}");
            assert_eq!(
                kinds(&advice),
                [
                    CrashActionKind::RetryStart,
                    CrashActionKind::UpdateEngine,
                    CrashActionKind::BackToAuto,
                ]
            );
        }
        let newer = classify_on(
            "windows",
            "server stopped",
            "llama_model_load: error loading model: unknown model architecture: 'gemma9'\nllama_model_load_from_file_impl: failed to load model",
            None,
            false,
        );
        assert_eq!(newer.kind, CrashKind::ModelLoadFailed);
        assert_eq!(newer.title, "This model needs a newer engine");
        assert_eq!(
            kinds(&newer),
            [CrashActionKind::UpdateEngine, CrashActionKind::BackToAuto]
        );
    }

    #[test]
    fn a_backend_failure_stays_one_when_the_model_load_fails_after_it() {
        for log in [
            "load_backend: failed to load libggml-hip.so: cannot open shared object file\nllama_model_load_from_file_impl: failed to load model",
            "error: failed to load TensileLibrary.dat",
            "ggml_vulkan: No Vulkan devices found",
        ] {
            let advice = classify_on("linux", "server stopped", log, None, false);
            assert_eq!(advice.kind, CrashKind::BackendLoadFailed, "{log}");
        }
        // Every finished reply logs this; it says nothing about the file.
        let served = classify_on(
            "linux",
            "server stopped",
            "slot release: model stopped processing: n_tokens = 12, truncated = 0",
            None,
            false,
        );
        assert_eq!(served.kind, CrashKind::Unknown);
    }

    #[test]
    fn macos_never_offers_vulkan() {
        let hint = Some("Install vulkan-radeon and rescan.");
        let on_mac = |err: &str| classify_on("macos", err, "", hint, true);
        let reset = on_mac("GPU hang");
        assert_eq!(reset.kind, CrashKind::GpuDriverReset);
        assert_eq!(
            kinds(&reset),
            [CrashActionKind::LowerContext, CrashActionKind::RunOnCpu]
        );
        let backend = on_mac("load_backend: failed to load libggml-metal.dylib");
        assert_eq!(backend.kind, CrashKind::BackendLoadFailed);
        assert_eq!(
            kinds(&backend),
            [
                CrashActionKind::UpdateEngine,
                CrashActionKind::RescanHardware,
                CrashActionKind::RunOnCpu,
            ]
        );
        for advice in [reset, backend] {
            assert!(!advice.detail.contains("ulkan"), "{}", advice.detail);
        }
    }
}
