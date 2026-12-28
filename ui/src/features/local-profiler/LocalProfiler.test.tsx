import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProfilerView, Timing } from "./api";
import { LocalProfiler } from "./LocalProfiler";

const host = vi.hoisted(() => ({ call: vi.fn() }));

vi.mock("../../transport", () => ({
  inShell: () => true,
  call: host.call,
}));

function timing(backend: string, decodeTokS: number, over: Partial<Timing> = {}): Timing {
  return {
    atMs: 1_700_000_000_000,
    model: "my-model",
    device: "Test GPU",
    backend,
    decodeTokS,
    prefillTokS: 640,
    source: "bench",
    ...over,
  };
}

function sample(over: Partial<ProfilerView> = {}): ProfilerView {
  return {
    model: "my-model",
    hardware: { device: "Test GPU", vramMb: 12_288, ramMb: 32_768, cores: 8 },
    backends: ["Vulkan", "CPU"],
    history: [],
    comparison: [],
    calibration: [],
    saved: null,
    crashesPer10Min: 0,
    progress: null,
    ...over,
  };
}

function serve(handlers: Record<string, (args?: Record<string, unknown>) => unknown>) {
  host.call.mockImplementation(async (command: string, args?: Record<string, unknown>) => handlers[command]?.(args));
}

beforeEach(() => host.call.mockReset());
afterEach(cleanup);

describe("LocalProfiler", () => {
  it("benches the model in one click and shows the new timing", async () => {
    const t = timing("Vulkan", 42.5);
    serve({
      get_local_profiler: () => sample({ crashesPer10Min: 2 }),
      run_local_profiler: () => sample({ history: [t], comparison: [t] }),
    });
    const changed = vi.fn();
    render(<LocalProfiler enabled onChanged={changed} />);
    expect(await screen.findByText("Test GPU · 12 GB VRAM · 32 GB RAM · 8 cores")).toBeInTheDocument();
    expect(screen.getByText("2 crashes in the last 10 min")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Bench this model" }));
    expect(host.call).toHaveBeenCalledWith("run_local_profiler", { mode: "bench" });
    expect(await screen.findByText(/Latest: 42.5 tok\/s on Vulkan, reading prompts at 640 tok\/s/)).toBeInTheDocument();
    expect(within(screen.getByRole("list", { name: "Bench history", hidden: true })).getByText("42.5 tok/s")).toBeInTheDocument();
    expect(changed).toHaveBeenCalledTimes(1);
  });

  it("shows tuning progress, then the saved preset, and resets it", async () => {
    let finish: (v: ProfilerView) => void = () => {};
    let current = sample();
    serve({
      get_local_profiler: () => current,
      run_local_profiler: () => {
        current = sample({ progress: { mode: "tune", phase: "timing", step: 2, steps: 4, label: "Trying large prompt batch" } });
        return new Promise<ProfilerView>((resolve) => {
          finish = resolve;
        });
      },
      stop_local_profiler: () => undefined,
      reset_local_profiler: () => sample(),
    });
    render(<LocalProfiler enabled />);
    await userEvent.click(await screen.findByRole("button", { name: "Tune for this computer" }));
    expect(screen.getByRole("button", { name: "Bench this model" })).toBeDisabled();
    expect(await screen.findByText("Trying large prompt batch (2 of 4)", undefined, { timeout: 3000 })).toBeInTheDocument();
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "50");
    expect(screen.getByText("Try presets")).toHaveAttribute("aria-current", "step");
    finish(
      sample({
        saved: {
          label: "Large prompt batch",
          model: "my-model",
          device: "Test GPU",
          backend: "Vulkan",
          decodeTokS: 50,
          prefillTokS: 900,
          gainPct: 14.2,
          trials: [
            { preset: "Standard", decodeTokS: 44, prefillTokS: 600 },
            { preset: "Large prompt batch", decodeTokS: 50, prefillTokS: 900 },
            { preset: "Compact prompt batch", decodeTokS: null, prefillTokS: null },
          ],
          goldenArgv: ["--batch-size", "2048"],
          atMs: 1,
        },
      }),
    );
    const saved = await screen.findByRole("group", { name: "Saved preset" });
    expect(within(saved).getByText("Using Large prompt batch")).toBeInTheDocument();
    expect(within(saved).getByText("14% faster replies")).toBeInTheDocument();
    expect(within(saved).getByText("Didn't run")).toBeInTheDocument();
    expect(within(saved).getByText("--batch-size 2048")).toBeInTheDocument();
    expect(screen.queryByRole("progressbar")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Use default settings" }));
    await waitFor(() => expect(screen.queryByRole("group", { name: "Saved preset" })).toBeNull());
  });

  it("shows a bench taken after tuning beside the saved preset", async () => {
    const saved = {
      label: "Standard",
      model: "my-model",
      device: "Test GPU",
      backend: "Vulkan",
      decodeTokS: 40,
      prefillTokS: null,
      gainPct: 0,
      trials: [],
      goldenArgv: [],
      atMs: 1_700_000_000_000,
    };
    const before = timing("Vulkan", 39, { atMs: saved.atMs - 1 });
    serve({
      get_local_profiler: () => sample({ saved, history: [before] }),
      run_local_profiler: () =>
        sample({ saved, history: [timing("Vulkan", 41, { atMs: saved.atMs + 1 }), before] }),
    });
    render(<LocalProfiler enabled />);
    await screen.findByRole("group", { name: "Saved preset" });
    expect(screen.queryByText(/Latest:/)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Bench this model" }));
    expect(await screen.findByText(/Latest: 41.0 tok\/s on Vulkan/)).toBeInTheDocument();
  });

  it("compares backends fastest first and reports failures", async () => {
    serve({
      get_local_profiler: () => sample({ comparison: [timing("Vulkan", 40), timing("CPU", 10)] }),
      run_local_profiler: () => {
        throw "The local model is busy. Try again when it finishes.";
      },
    });
    render(<LocalProfiler enabled />);
    const rows = within(await screen.findByRole("group", { name: "Backend comparison" })).getAllByRole("listitem");
    expect(rows.map((r) => r.textContent)).toEqual(["Vulkan40.0 tok/s", "CPU10.0 tok/s"]);
    await userEvent.click(screen.getByRole("button", { name: "Compare backends" }));
    expect(await screen.findByText("The local model is busy. Try again when it finishes.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Compare backends" })).toBeEnabled();
  });

  it("resumes watching a measurement that is already running", async () => {
    serve({
      get_local_profiler: () =>
        sample({ progress: { mode: "compare", phase: "timing", step: 1, steps: 2, label: "Timing Vulkan" } }),
      stop_local_profiler: () => undefined,
    });
    render(<LocalProfiler enabled />);
    await userEvent.click(await screen.findByRole("button", { name: "Stop" }));
    expect(host.call).toHaveBeenCalledWith("stop_local_profiler");
    expect(screen.getByRole("button", { name: "Stopping…" })).toBeDisabled();
  });

  it("explains why nothing can run and hides without data", async () => {
    serve({ get_local_profiler: () => sample() });
    const shown = render(<LocalProfiler enabled={false} />);
    expect(await screen.findByText(/Turn on Use Local AI/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Tune for this computer" })).toBeDisabled();
    shown.unmount();

    host.call.mockReset();
    serve({ get_local_profiler: () => ({}) });
    const { container } = render(<LocalProfiler enabled />);
    await waitFor(() => expect(host.call).toHaveBeenCalled());
    expect(container).toBeEmptyDOMElement();
  });
});
