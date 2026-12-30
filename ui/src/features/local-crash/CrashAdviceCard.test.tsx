import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { CrashAdviceCard } from "./CrashAdviceCard";
import { DoctorPanel } from "./DoctorPanel";
import type { CrashAdvice, DoctorSummary } from "./types";

describe("CrashAdviceCard", () => {
  it("renders OOM, TDR, backend-load, and port-conflict recovery buttons and fires callbacks", async () => {
    const user = userEvent.setup();
    const cases: CrashAdvice[] = [
      {
        kind: "outOfMemory",
        title: "Not enough memory for this model",
        detail: "Lower context or keep more layers in RAM.",
        actions: [
          { kind: "lowerContext", label: "Lower context" },
          { kind: "moreExpertsInRam", label: "Keep more layers in RAM" },
          { kind: "switchSmallerModel", label: "Switch to a smaller model" },
        ],
      },
      {
        kind: "gpuDriverReset",
        title: "Graphics driver reset while running",
        detail: "TDR / device lost.",
        actions: [
          { kind: "lowerContext", label: "Lower context & retry" },
          { kind: "switchToVulkan", label: "Use standard Vulkan engine" },
          { kind: "runOnCpu", label: "Run on CPU" },
        ],
      },
      {
        kind: "backendLoadFailed",
        title: "GPU backend could not load",
        detail: "Install vulkan-radeon and rescan.",
        actions: [
          { kind: "switchToVulkan", label: "Get standard Vulkan engine" },
          { kind: "rescanHardware", label: "Rescan hardware" },
          { kind: "runOnCpu", label: "Run on CPU" },
        ],
      },
      {
        kind: "portConflict",
        title: "Local model server port is busy",
        detail: "Retry on a free port.",
        actions: [
          { kind: "retryStart", label: "Retry on a free port" },
          { kind: "backToAuto", label: "Back to Auto" },
        ],
      },
    ];

    for (const advice of cases) {
      const onAction = vi.fn();
      const { unmount } = render(<CrashAdviceCard advice={advice} onAction={onAction} />);
      expect(screen.getByRole("alert")).toHaveTextContent(advice.title);
      expect(screen.getByRole("alert")).toHaveTextContent(advice.detail);
      for (const action of advice.actions) {
        await user.click(screen.getByRole("button", { name: action.label }));
        expect(onAction).toHaveBeenCalledWith(action.kind);
      }
      unmount();
    }
  });
});

describe("DoctorPanel", () => {
  it("shows variant, pin, driver, Vulkan ICD hint, HIP/gfx arch, and degraded CPU-on-GPU badge", () => {
    const doctor: DoctorSummary = {
      verdict: "degraded",
      summary: "The model is running in a degraded mode: loaded on CPU instead of planned Vulkan GPU backend.",
      details: {
        installedVariant: "rocm",
        selectedVariant: "vulkan",
        installedPin: "b13600",
        pinnedVersion: "b13695",
        gpuName: "AMD Radeon RX 9070 XT",
        driver: "25.2.0",
        vulkanLoader: true,
        vulkanIcds: [],
        vulkanMissingHint: "vulkan-radeon",
        hipPath: "/opt/rocm",
        gfxArch: "gfx1201",
        rocmReady: false,
        cpuOnGpuPlan: true,
        plannedBackend: "Vulkan",
        loadedBackend: "CPU",
        hugePages: "always (defrag madvise)",
      },
      facts: [],
    };
    render(<DoctorPanel doctor={doctor} />);
    expect(screen.getByText("Degraded")).toBeInTheDocument();
    expect(screen.getByText(/rocm installed \/ vulkan selected/)).toBeInTheDocument();
    expect(screen.getByText(/b13600 \(pinned b13695\)/)).toBeInTheDocument();
    expect(screen.getByText(/AMD Radeon RX 9070 XT \(driver 25\.2\.0\)/)).toBeInTheDocument();
    expect(screen.getByText(/vulkan-radeon/)).toBeInTheDocument();
    expect(screen.getByText(/\/opt\/rocm · arch gfx1201 · fallback to Vulkan/)).toBeInTheDocument();
    expect(screen.getByText(/CPU loaded on a Vulkan plan/)).toBeInTheDocument();
    expect(screen.getByText("Huge pages").nextElementSibling).toHaveTextContent("always (defrag madvise)");
  });
});
