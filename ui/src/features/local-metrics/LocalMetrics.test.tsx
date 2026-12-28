import "@testing-library/jest-dom/vitest";
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { METRICS_POLL_MS, resetLocalMetrics, type LocalMetrics } from "./api";
import { LocalMetricsPanel, LocalMetricsStrip, STRIP_TAIL_MS } from "./LocalMetrics";

const host = vi.hoisted(() => ({ call: vi.fn() }));

vi.mock("../../transport", () => ({
  inShell: () => true,
  call: host.call,
}));

function sample(over: Partial<LocalMetrics["speed"]> = {}): LocalMetrics {
  return {
    speed: { phase: "decode", prefillTps: 412.4, decodeTps: 38.26, ttftMs: 640, request: 3, ageMs: 500, ...over },
    usage: {
      ram: { usedMb: 8192, totalMb: 16384 },
      vram: { usedMb: 4096, totalMb: 8192 },
      gpuPct: 72,
      reader: "sysfs",
    },
    history: [
      { vramPct: 40, ramPct: 50, gpuPct: 10 },
      { vramPct: 50, ramPct: 50, gpuPct: 72 },
    ],
    processing: 1,
  };
}

async function tick(ms = 0) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

function stat(label: string) {
  return screen.getByText(label).nextElementSibling?.textContent;
}

beforeEach(() => {
  vi.useFakeTimers();
  resetLocalMetrics();
  host.call.mockReset();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("LocalMetricsPanel", () => {
  it("shows live speeds, TTFT and memory, and charts them", async () => {
    host.call.mockResolvedValue(sample());
    render(<LocalMetricsPanel />);
    await tick();
    expect(host.call).toHaveBeenCalledWith("get_local_metrics");
    expect(stat("Prefill")).toBe("412 tok/s");
    expect(stat("Decode")).toBe("38.3 tok/s");
    expect(stat("TTFT")).toBe("640 ms");
    expect(stat("VRAM")).toBe("4.0 / 8.0 GB");
    expect(stat("RAM")).toBe("8.0 / 16.0 GB");
    expect(stat("GPU")).toBe("72%");
    expect(screen.getByText("Generating")).toBeInTheDocument();
    const chart = screen.getByRole("img", { name: "VRAM, RAM, GPU use over the last minute" });
    expect(chart.querySelectorAll("path")).toHaveLength(3);

    host.call.mockResolvedValue(sample({ decodeTps: 41, ttftMs: 1250 }));
    await tick(METRICS_POLL_MS);
    expect(stat("Decode")).toBe("41.0 tok/s");
    expect(stat("TTFT")).toBe("1.25 s");
  });

  it("reads at most once a second, even with two views", async () => {
    host.call.mockResolvedValue(sample());
    render(
      <>
        <LocalMetricsPanel />
        <LocalMetricsPanel />
      </>,
    );
    await tick();
    expect(host.call).toHaveBeenCalledTimes(1);
    await tick(METRICS_POLL_MS - 1);
    expect(host.call).toHaveBeenCalledTimes(1);
    await tick(1);
    expect(host.call).toHaveBeenCalledTimes(2);
    await tick(3000);
    expect(host.call.mock.calls.length).toBeLessThanOrEqual(5);
  });

  it("stays hidden without a model or when the read fails", async () => {
    host.call.mockResolvedValue(null);
    const { container } = render(<LocalMetricsPanel />);
    await tick();
    expect(container).toBeEmptyDOMElement();
    host.call.mockRejectedValue(new Error("offline"));
    await tick(METRICS_POLL_MS);
    expect(container).toBeEmptyDOMElement();
  });

  it("leaves out readings this machine can't give", async () => {
    const snap = sample();
    snap.usage = { ram: snap.usage.ram, vram: null, gpuPct: null, reader: null };
    snap.history = [{ vramPct: null, ramPct: 50, gpuPct: null }];
    host.call.mockResolvedValue(snap);
    render(<LocalMetricsPanel />);
    await tick();
    expect(screen.queryByText("VRAM")).toBeNull();
    expect(screen.queryByText("GPU")).toBeNull();
    expect(screen.getByRole("img", { name: "RAM use over the last minute" })).toBeInTheDocument();
  });
});

describe("LocalMetricsStrip", () => {
  it("shows during a local turn and clears after it", async () => {
    host.call.mockResolvedValue(sample());
    const view = render(<LocalMetricsStrip conversationId="c1" busy={false} />);
    await tick(2000);
    expect(host.call).not.toHaveBeenCalled();

    view.rerender(<LocalMetricsStrip conversationId="c1" busy />);
    await tick();
    expect(stat("Decode")).toBe("38.3 tok/s");

    host.call.mockResolvedValue(sample({ phase: "idle", decodeTps: 40 }));
    view.rerender(<LocalMetricsStrip conversationId="c1" busy={false} />);
    await tick(METRICS_POLL_MS);
    expect(stat("Decode")).toBe("40.0 tok/s");

    await tick(STRIP_TAIL_MS + METRICS_POLL_MS);
    expect(screen.queryByRole("region", { name: "Live local model metrics" })).toBeNull();
    const calls = host.call.mock.calls.length;
    await tick(3000);
    expect(host.call).toHaveBeenCalledTimes(calls);
  });

  it("stays hidden on a turn that doesn't use the local model", async () => {
    host.call.mockResolvedValue(sample({ phase: "idle", ageMs: 60_000 }));
    render(<LocalMetricsStrip conversationId="c1" busy />);
    await tick(2000);
    expect(host.call).toHaveBeenCalled();
    expect(screen.queryByRole("region", { name: "Live local model metrics" })).toBeNull();
  });
});
