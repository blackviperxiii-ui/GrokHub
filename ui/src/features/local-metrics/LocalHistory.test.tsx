import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HISTORY_POLL_MS, type History, type Run } from "./history";
import { LocalHistoryPanel } from "./LocalHistory";

const host = vi.hoisted(() => ({ call: vi.fn() }));

vi.mock("../../transport", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../transport")>()),
  inShell: () => true,
  call: host.call,
}));

function run(seq: number, decodeTps: number, over: Partial<Run> = {}): Run {
  return { seq, tsMs: seq * 1000, source: "chat", decodeTps, prefillTps: 400, ttftMs: 500, backend: "Vulkan", ...over };
}

let history: History;
let exportFails: string | null;

function saved(name: string) {
  return {
    token: "saved-1",
    name,
    folder: "Diagnostics",
    path: `/home/user/Diagnostics/${name}`,
    line: `Saved ${name} to Diagnostics`,
    revealLabel: "Show in folder",
  };
}

async function tick(ms = 0) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

async function click(name: string) {
  fireEvent.click(screen.getByRole("button", { name }));
  await tick();
}

beforeEach(() => {
  vi.useFakeTimers();
  window.localStorage.clear();
  exportFails = null;
  history = {
    models: [
      { model: "Alpha", runs: [run(1, 20), run(2, 30), run(3, 25)] },
      { model: "Bravo", runs: [run(4, 60, { source: "speedTest" })] },
    ],
    exportable: true,
    perSource: 20,
  };
  host.call.mockReset();
  host.call.mockImplementation(async (command: string) => {
    if (command === "get_local_history") return history;
    if (exportFails) throw new Error(exportFails);
    return saved(command === "export_local_benches" ? "benches.csv" : "diagnostics.zip");
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("LocalHistoryPanel", () => {
  it("draws a speed sparkline for each model", async () => {
    render(<LocalHistoryPanel />);
    await tick();
    const alpha = screen.getByRole("img", { name: "Alpha: 3 chat replies, latest 25.0 tok/s" });
    expect(alpha.querySelector("path")?.getAttribute("d")).toBe("M0.0 26.0L60.0 2.0L120.0 14.0");
    const bravo = screen.getByRole("img", { name: "Bravo: 1 speed test, latest 60.0 tok/s" });
    expect(bravo.querySelector("path")?.getAttribute("d")).toBe("M0 14.0L120 14.0");
  });

  it("compares later runs of the same kind against the saved baseline", async () => {
    const first = render(<LocalHistoryPanel />);
    await tick();
    await click("Save baseline A");
    expect(screen.getByText(/Baseline saved from 3 chat replies/)).toBeInTheDocument();

    first.unmount();
    const before = history.models[0].runs;
    history = {
      ...history,
      models: [
        {
          model: "Alpha",
          runs: [
            ...before,
            run(5, 100, { source: "speedTest" }),
            run(6, 30, { ttftMs: 400, backend: "ROCm" }),
            run(7, 30, { ttftMs: 400, backend: "ROCm" }),
          ],
        },
      ],
    };
    render(<LocalHistoryPanel />);
    await tick();
    expect(screen.getByText("A: 3 chat replies on Vulkan. B: 2 chat replies on ROCm. Medians shown.")).toBeInTheDocument();
    expect(screen.getByText("Decode").nextElementSibling?.textContent).toBe("25.0 tok/s → 30.0 tok/s +20%");
    const ttft = screen.getByText("-20%");
    expect(ttft).toHaveClass("local-history-better");

    await click("Clear baseline");
    expect(screen.getByRole("button", { name: "Save baseline A" })).toBeInTheDocument();
    await tick(HISTORY_POLL_MS);
    expect(screen.queryByText(/^A:/)).toBeNull();
  });

  it("exports the diagnostics zip and the benchmark CSV", async () => {
    render(<LocalHistoryPanel />);
    await tick();
    await click("Export diagnostics (.zip)");
    expect(host.call).toHaveBeenCalledWith("export_local_diagnostics");
    expect(screen.getByRole("status", { name: "Saved diagnostics.zip to Diagnostics" })).toBeInTheDocument();

    await click("Export benchmarks (.csv)");
    expect(host.call).toHaveBeenCalledWith("export_local_benches");
    expect(screen.getByRole("status", { name: "Saved benches.csv to Diagnostics" })).toBeInTheDocument();

    await click("Show in folder");
    expect(host.call).toHaveBeenCalledWith("reveal_saved", { token: "saved-1" });

    exportFails = "Disk full";
    await click("Export diagnostics (.zip)");
    expect(screen.getByRole("alert")).toHaveTextContent("Disk full");
  });

  it("offers diagnostics and holds back the CSV before any runs", async () => {
    history = { models: [], exportable: false, perSource: 20 };
    render(<LocalHistoryPanel />);
    await tick();
    expect(screen.getByRole("button", { name: "Export diagnostics (.zip)" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Export benchmarks (.csv)" })).toBeDisabled();
    expect(screen.queryByRole("group", { name: "A/B comparison" })).toBeNull();
  });
});
