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

import { startVisionMonitor, stopVisionMonitor, VISION_INTERVAL_MS, type VisionStatus } from "./visionMonitor";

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
    transport.call.mockReset();
    BrowserNotification.mockClear();
    vi.stubGlobal("Notification", BrowserNotification);
  });

  afterEach(() => {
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
});
