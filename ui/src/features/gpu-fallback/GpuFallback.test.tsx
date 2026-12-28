import "@testing-library/jest-dom/vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setGpuNotice } from "./api";
import { GpuFallbackNotice, GpuFallbackToast } from "./GpuFallback";

const host = vi.hoisted(() => ({
  handlers: new Map<string, (payload: unknown) => void>(),
  call: vi.fn(),
}));

vi.mock("../../transport", () => ({
  inShell: () => false,
  call: host.call,
  subscribe: async (event: string, handler: (payload: unknown) => void) => {
    host.handlers.set(event, handler);
    return () => host.handlers.delete(event);
  },
}));

const cpu = {
  id: 1,
  title: "Running on CPU — GPU backend failed to load",
  reason: "ggml-hip.dll: The specified module could not be found.",
  nextStep: "Use Get engine in Settings → Local AI to install the standard engine with Vulkan.",
  getEngine: true,
};

function emit(value: unknown) {
  act(() => {
    host.handlers.get("local-model-load")?.({ phase: "gpu_fallback", model: "", label: JSON.stringify(value) });
  });
}

beforeEach(() => {
  setGpuNotice(null);
  host.handlers.clear();
  host.call.mockReset();
});
afterEach(cleanup);

describe("GPU fallback notice", () => {
  it("shows the CPU fallback, downloads the engine, and dismisses", async () => {
    host.call.mockResolvedValue({
      state: "ready",
      button: "",
      hint: "",
      progress: { line: "Downloading engine b1: 10%" },
    });
    render(<GpuFallbackToast />);
    await waitFor(() => expect(host.handlers.has("local-model-load")).toBe(true));
    expect(screen.queryByRole("alert")).toBeNull();

    emit(cpu);
    expect(screen.getByRole("alert")).toHaveTextContent("Running on CPU — GPU backend failed to load");
    expect(screen.getByRole("alert")).toHaveTextContent("ggml-hip.dll: The specified module could not be found.");

    await userEvent.click(screen.getByRole("button", { name: "Get engine" }));
    expect(host.call).toHaveBeenCalledWith("start_local_engine_download");
    expect(await screen.findByText("Downloading engine b1: 10%")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("shows Vulkan fallback without an engine download and clears on recovery", async () => {
    render(<GpuFallbackToast />);
    await waitFor(() => expect(host.handlers.has("local-model-load")).toBe(true));
    emit({
      ...cpu,
      id: 2,
      title: "Running on Vulkan — GPU backend failed to load",
      getEngine: false,
    });
    expect(screen.getByRole("alert")).toHaveTextContent("Running on Vulkan — GPU backend failed to load");
    expect(screen.queryByRole("button", { name: "Get engine" })).toBeNull();
    emit(null);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("keeps the settings notice and reports a failed download", async () => {
    host.call.mockImplementation(async (command: string) => {
      if (command === "get_local_ai") return { gpuNotice: cpu };
      throw new Error("Download unavailable");
    });
    render(<GpuFallbackNotice view={{ gpuNotice: cpu }} />);
    expect(await screen.findByText(cpu.title)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Get engine" }));
    expect(await screen.findByText(/Download unavailable/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Get engine" })).toBeEnabled();
  });

  it("uses the backend notice instead of a stale cached settings view", async () => {
    let backend: typeof cpu | null = cpu;
    host.call.mockImplementation(async () => ({ gpuNotice: backend }));
    render(<GpuFallbackToast />);
    const first = render(<GpuFallbackNotice view={{ gpuNotice: cpu }} />);
    expect(await screen.findAllByText(cpu.title)).toHaveLength(2);
    first.unmount();

    backend = null;
    const second = render(<GpuFallbackNotice view={{ gpuNotice: cpu }} />);
    await waitFor(() => expect(screen.queryByText(cpu.title)).toBeNull());

    backend = cpu;
    second.rerender(<GpuFallbackNotice view={{ gpuNotice: cpu }} />);
    expect(await screen.findAllByText(cpu.title)).toHaveLength(2);
    backend = null;
    second.rerender(<GpuFallbackNotice view={{}} />);
    await waitFor(() => expect(screen.queryByText(cpu.title)).toBeNull());
  });
});
