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

/// Classify a local model error + recent server log into actionable advice.
pub fn classify(err: &str, log: &str, vulkan_hint: Option<&str>, is_moe: bool) -> CrashAdvice {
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
        return CrashAdvice {
            kind: CrashKind::GpuDriverReset,
            title: "Graphics driver reset while running".into(),
            detail: "The GPU stopped responding or the driver reset it (TDR / device lost). Lowering the context, switching to the standard Vulkan engine, or running on CPU avoids the hang.".into(),
            actions: vec![
                CrashAction::new(CrashActionKind::LowerContext, "Lower context & retry"),
                CrashAction::new(
                    CrashActionKind::SwitchToVulkan,
                    "Use standard Vulkan engine",
                ),
                CrashAction::new(CrashActionKind::RunOnCpu, "Run on CPU"),
            ],
        };
    }

    if contains_any(
        &combined,
        &[
            "failed to load",
            "cannot open shared object",
            "specified module could not be found",
            "no vulkan devices",
            "failed to initialize vulkan",
            "vulkan icd",
            "hiperrornodevice",
            "gpu backend failed",
            "missing library",
            "tensile",
            "rocm",
        ],
    ) {
        let detail = match vulkan_hint.map(str::trim).filter(|s| !s.is_empty()) {
            Some(hint) => format!(
                "The GPU backend could not initialize. {hint}"
            ),
            None => "The GPU backend library or driver could not initialize. Install the standard Vulkan engine, rescan hardware, or run on CPU.".into(),
        };
        return CrashAdvice {
            kind: CrashKind::BackendLoadFailed,
            title: "GPU backend could not load".into(),
            detail,
            actions: vec![
                CrashAction::new(
                    CrashActionKind::SwitchToVulkan,
                    "Get standard Vulkan engine",
                ),
                CrashAction::new(CrashActionKind::RescanHardware, "Rescan hardware"),
                CrashAction::new(CrashActionKind::RunOnCpu, "Run on CPU"),
            ],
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
            let advice = classify("server crashed", sample, None, false);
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
        let advice = classify(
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
}
