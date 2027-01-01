import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const transport = vi.hoisted(() => ({ call: vi.fn() }));
vi.mock("../../transport", () => transport);
vi.mock("./api", () => ({
  printLabTelemetry: vi.fn(() =>
    Promise.resolve({ reachable: true, state: "printing", file: "benchy.gcode", progressPct: 40, layer: 12 }),
  ),
}));
vi.mock("./CameraFeed", () => ({
  captureVisionSnapshot: vi.fn(() => Promise.resolve({ dataUrl: "data:image/jpeg;base64,AAAA" })),
}));

import { act, cleanup, renderHook } from "@testing-library/react";
import {
  listSavedVisionSettings,
  loadVisionSettings,
  reportVisionStopped,
  SAVED_PRINTER_CHANGED,
  saveVisionSettings,
  startVisionMonitor,
  stopVisionMonitor,
  useVisionMonitor,
  VISION_INTERVAL_MS,
  type VisionStatus,
} from "./visionMonitor";

const CONFIG = { enabled: true, obicoPort: 3333, dockerBridge: false, vlm: null };

function status(alertId: number | null): VisionStatus {
  return {
    enabled: true,
    frames: 9,
    warmupFrames: 3,
    consecutive: alertId === null ? 0 : 3,
    score: alertId === null ? 0.1 : 0.9,
    verdict: null,
    vlmError: null,
    alert: alertId === null ? null : { id: alertId, file: "benchy.gcode", score: 0.9, verdict: null, vlmError: null },
  };
}

/** The desktop's answers: one session, and `frames` in the order they are asked for. */
function desktop(frames: VisionStatus[]) {
  let next = 0;
  transport.call.mockImplementation((command: string) => {
    if (command === "print_lab_vision_start") return Promise.resolve("vision-7");
    if (command === "print_lab_vision_frame") {
      const frame = frames[Math.min(next, frames.length - 1)];
      next += 1;
      return Promise.resolve(frame);
    }
    return Promise.resolve(undefined);
  });
}

function announced() {
  return transport.call.mock.calls.filter(([command]) => command === "print_lab_vision_notice");
}

async function settle() {
  await vi.advanceTimersByTimeAsync(0);
}

describe("the vision failure guard's alert", () => {
  const BrowserNotification = Object.assign(vi.fn(), { permission: "default" });

  beforeEach(() => {
    vi.useFakeTimers();
    localStorage.clear();
    transport.call.mockReset();
    BrowserNotification.mockClear();
    vi.stubGlobal("Notification", BrowserNotification);
  });

  afterEach(() => {
    cleanup();
    stopVisionMonitor("K1 Max");
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it.each(["default", "denied", "granted"])(
    "goes out through the desktop once, with the browser's permission %s",
    async (permission) => {
      BrowserNotification.permission = permission;
      desktop([status(null), status(1), status(1)]);
      await startVisionMonitor("K1 Max", "http://192.168.1.60", CONFIG);
      await settle();
      expect(announced()).toEqual([]);

      await vi.advanceTimersByTimeAsync(VISION_INTERVAL_MS);
      expect(announced()).toEqual([["print_lab_vision_notice", { session: "vision-7" }]]);

      // The same alert on the next frame is not announced again.
      await vi.advanceTimersByTimeAsync(VISION_INTERVAL_MS);
      expect(announced()).toHaveLength(1);
      expect(BrowserNotification).not.toHaveBeenCalled();
    },
  );

  it("announces a second alert after the first", async () => {
    desktop([status(1), status(1), status(2)]);
    await startVisionMonitor("K1 Max", "http://192.168.1.60", CONFIG);
    await settle();
    expect(announced()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(VISION_INTERVAL_MS * 2);
    expect(announced()).toHaveLength(2);
  });

  it("keeps watching when the announcement fails", async () => {
    desktop([status(1), status(1)]);
    const answer = transport.call.getMockImplementation();
    transport.call.mockImplementation((command: string) =>
      command === "print_lab_vision_notice" ? Promise.reject(new Error("no desktop")) : answer?.(command),
    );
    await startVisionMonitor("K1 Max", "http://192.168.1.60", CONFIG);
    await settle();
    expect(announced()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(VISION_INTERVAL_MS);
    const frames = transport.call.mock.calls.filter(([command]) => command === "print_lab_vision_frame");
    expect(frames).toHaveLength(2);
  });

  it("turns saved enabled off when the backend reports the saved printer changed", async () => {
    saveVisionSettings("K1 Max", { enabled: true, link: "http://192.168.1.60" });
    transport.call.mockImplementation((command: string) => {
      if (command === "print_lab_vision_start") return Promise.resolve("vision-7");
      if (command === "print_lab_vision_frame") return Promise.reject(new Error(SAVED_PRINTER_CHANGED));
      return Promise.resolve(undefined);
    });
    await startVisionMonitor("K1 Max", "http://192.168.1.60", CONFIG);
    await settle();
    expect(loadVisionSettings("K1 Max").enabled).toBe(false);
    const { result } = renderHook(() => useVisionMonitor("K1 Max"));
    expect(result.current?.phase).toBe("off");
    expect(result.current?.error).toBe(SAVED_PRINTER_CHANGED);
  });
});

describe("vision guard saved settings", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    stopVisionMonitor("K1 Max");
    stopVisionMonitor("Other");
  });

  it("saves and lists enabled and link alongside port and model settings", () => {
    saveVisionSettings("K1 Max", {
      enabled: true,
      link: "http://192.168.1.60",
      obicoPort: 4444,
      dockerBridge: true,
      model: "eyes:8b",
      modelPort: 11434,
    });
    expect(loadVisionSettings("K1 Max")).toEqual({
      enabled: true,
      link: "http://192.168.1.60",
      obicoPort: 4444,
      dockerBridge: true,
      model: "eyes:8b",
      modelPort: 11434,
    });
    expect(listSavedVisionSettings()).toEqual([
      {
        printer: "K1 Max",
        settings: {
          enabled: true,
          link: "http://192.168.1.60",
          obicoPort: 4444,
          dockerBridge: true,
          model: "eyes:8b",
          modelPort: 11434,
        },
      },
    ]);
  });

  it("reads old entries without enabled/link as off while preserving ports and model", () => {
    localStorage.setItem(
      "print-lab-vision-guard",
      JSON.stringify({ "K1 Max": { obicoPort: 4444, dockerBridge: true, model: "eyes:8b", modelPort: 9001 } }),
    );
    expect(loadVisionSettings("K1 Max")).toEqual({
      enabled: false,
      link: "",
      obicoPort: 4444,
      dockerBridge: true,
      model: "eyes:8b",
      modelPort: 9001,
    });
  });

  it("reads damaged storage and invalid field types as safe off defaults", () => {
    for (const raw of ["{not json", "[]", "null", JSON.stringify({ "K1 Max": { enabled: "yes", link: 42 } })]) {
      localStorage.setItem("print-lab-vision-guard", raw);
      expect(loadVisionSettings("K1 Max")).toEqual({
        enabled: false,
        link: "",
        obicoPort: 3333,
        dockerBridge: false,
        model: "",
        modelPort: 8080,
      });
    }
  });

  it("records a stopped reason without overwriting an active monitor and clears it on stop", async () => {
    desktop([status(null)]);
    reportVisionStopped("K1 Max", "http://192.168.1.61", SAVED_PRINTER_CHANGED);
    const { result, rerender } = renderHook(() => useVisionMonitor("K1 Max"));
    expect(result.current?.phase).toBe("off");
    expect(result.current?.error).toBe(SAVED_PRINTER_CHANGED);

    act(() => stopVisionMonitor("K1 Max"));
    rerender();
    expect(result.current).toBeNull();

    await act(async () => {
      await startVisionMonitor("K1 Max", "http://192.168.1.60", CONFIG);
      reportVisionStopped("K1 Max", "http://192.168.1.61", SAVED_PRINTER_CHANGED);
    });
    rerender();
    expect(result.current?.phase).toBe("on");
    expect(result.current?.error).toBeNull();
  });
});
