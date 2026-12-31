import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const transport = vi.hoisted(() => ({
  inShell: vi.fn(() => true),
  currentWindow: vi.fn(() => Promise.resolve({ label: "main" })),
  call: vi.fn(),
}));
const appApi = vi.hoisted(() => ({
  getCapabilities: vi.fn(() => Promise.resolve({ printLab: true, remote: false })),
}));
const printLabApi = vi.hoisted(() => ({
  printLabFleet: vi.fn(),
  printLabTelemetry: vi.fn(() =>
    Promise.resolve({ reachable: true, state: "idle", file: null, progressPct: null, layer: null }),
  ),
}));

vi.mock("../../transport", () => transport);
vi.mock("../../api", () => appApi);
vi.mock("./api", () => printLabApi);
vi.mock("./CameraFeed", () => ({
  captureVisionSnapshot: vi.fn(() => Promise.resolve({ dataUrl: "data:image/jpeg;base64,AAAA" })),
}));

import {
  loadVisionSettings,
  SAVED_PRINTER_CHANGED,
  saveVisionSettings,
  startVisionMonitor,
  stopVisionMonitor,
  useVisionMonitor,
} from "./visionMonitor";
import { resumeSavedVisionGuards, VISION_REARM_MAX_TRIES } from "./visionRearm";
import { act, cleanup, renderHook } from "@testing-library/react";

const PRINTER = "K2 Plus";
const LINK = "192.168.1.40";

function visionStarts() {
  return transport.call.mock.calls.filter(([command]) => command === "print_lab_vision_start");
}

function visionNotices() {
  return transport.call.mock.calls.filter(([command]) => command === "print_lab_vision_notice");
}

async function flush() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(0);
    await Promise.resolve();
    await Promise.resolve();
  });
}

let stopRearm: (() => void) | null = null;

beforeEach(() => {
  vi.useFakeTimers();
  localStorage.clear();
  transport.inShell.mockReset().mockReturnValue(true);
  transport.currentWindow.mockReset().mockResolvedValue({ label: "main" });
  transport.call.mockReset().mockImplementation((command: string) => {
    if (command === "print_lab_vision_start") return Promise.resolve("vision-rearm-1");
    if (command === "print_lab_vision_frame") {
      return Promise.resolve({
        enabled: true,
        frames: 1,
        warmupFrames: 30,
        consecutive: 0,
        score: null,
        verdict: null,
        vlmError: null,
        alert: null,
      });
    }
    return Promise.resolve(undefined);
  });
  appApi.getCapabilities.mockReset().mockResolvedValue({ printLab: true, remote: false });
  printLabApi.printLabFleet.mockReset().mockResolvedValue({
    printers: [{ name: PRINTER, link: LINK, lan: true, k2Plus: true }],
  });
  printLabApi.printLabTelemetry.mockReset().mockResolvedValue({
    reachable: true,
    state: "idle",
    file: null,
    progressPct: null,
    layer: null,
  });
});

afterEach(() => {
  cleanup();
  stopRearm?.();
  stopRearm = null;
  stopVisionMonitor(PRINTER);
  stopVisionMonitor("Other");
  vi.useRealTimers();
});

describe("resumeSavedVisionGuards", () => {
  it("re-arms a saved enabled guard with matching link and saved config without opening Print Lab", async () => {
    saveVisionSettings(PRINTER, {
      enabled: true,
      link: LINK,
      obicoPort: 4444,
      dockerBridge: true,
      model: "eyes:8b",
      modelPort: 11434,
    });

    stopRearm = resumeSavedVisionGuards();
    expect(printLabApi.printLabFleet).not.toHaveBeenCalled();

    await flush();

    expect(printLabApi.printLabFleet).toHaveBeenCalledTimes(1);
    expect(visionStarts()).toEqual([
      [
        "print_lab_vision_start",
        {
          name: PRINTER,
          config: {
            enabled: true,
            obicoPort: 4444,
            dockerBridge: true,
            vlm: { model: "eyes:8b", port: 11434 },
          },
        },
      ],
    ]);
    expect(visionNotices()).toEqual([]);
  });

  it("does nothing when the guard is saved off or no entry exists", async () => {
    stopRearm = resumeSavedVisionGuards();
    await flush();
    expect(printLabApi.printLabFleet).not.toHaveBeenCalled();
    expect(visionStarts()).toEqual([]);
    stopRearm();

    saveVisionSettings(PRINTER, { enabled: false, link: LINK });
    stopRearm = resumeSavedVisionGuards();
    await flush();
    expect(printLabApi.printLabFleet).not.toHaveBeenCalled();
    expect(visionStarts()).toEqual([]);
  });

  it("disables and records the reason when the printer link changed", async () => {
    saveVisionSettings(PRINTER, { enabled: true, link: LINK });
    printLabApi.printLabFleet.mockResolvedValue({
      printers: [{ name: PRINTER, link: "192.168.1.99", lan: true, k2Plus: true }],
    });

    stopRearm = resumeSavedVisionGuards();
    await flush();

    expect(visionStarts()).toEqual([]);
    expect(loadVisionSettings(PRINTER).enabled).toBe(false);
    const { result } = renderHook(() => useVisionMonitor(PRINTER));
    expect(result.current?.phase).toBe("off");
    expect(result.current?.error).toBe(SAVED_PRINTER_CHANGED);
  });

  it("disables and records the reason when the saved printer was removed", async () => {
    saveVisionSettings(PRINTER, { enabled: true, link: LINK });
    printLabApi.printLabFleet.mockResolvedValue({ printers: [] });

    stopRearm = resumeSavedVisionGuards();
    await flush();

    expect(visionStarts()).toEqual([]);
    expect(loadVisionSettings(PRINTER).enabled).toBe(false);
    const { result } = renderHook(() => useVisionMonitor(PRINTER));
    expect(result.current?.phase).toBe("off");
    expect(result.current?.error).toBe(SAVED_PRINTER_CHANGED);
  });

  it.each([
    ["old entry without enabled/link", JSON.stringify({ [PRINTER]: { obicoPort: 4444, dockerBridge: true, model: "eyes:8b", modelPort: 9001 } })],
    ["damaged JSON", "{not json"],
    ["wrong enabled type", JSON.stringify({ [PRINTER]: { enabled: "yes", link: LINK } })],
  ])("stays off for %s", async (_label, raw) => {
    localStorage.setItem("print-lab-vision-guard", raw);
    stopRearm = resumeSavedVisionGuards();
    await flush();
    expect(printLabApi.printLabFleet).not.toHaveBeenCalled();
    expect(visionStarts()).toEqual([]);
  });

  it("keeps the saved on choice when printLabFleet fails, retries on focus, and caps tries", async () => {
    saveVisionSettings(PRINTER, { enabled: true, link: LINK });
    printLabApi.printLabFleet
      .mockRejectedValueOnce(new Error("Fleet not ready"))
      .mockResolvedValueOnce({ printers: [{ name: PRINTER, link: LINK, lan: true, k2Plus: true }] });

    stopRearm = resumeSavedVisionGuards();
    await flush();

    expect(printLabApi.printLabFleet).toHaveBeenCalledTimes(1);
    expect(visionStarts()).toEqual([]);
    expect(loadVisionSettings(PRINTER).enabled).toBe(true);

    window.dispatchEvent(new Event("focus"));
    await flush();

    expect(printLabApi.printLabFleet).toHaveBeenCalledTimes(2);
    expect(visionStarts()).toHaveLength(1);
    stopRearm();
    stopVisionMonitor(PRINTER);
    transport.call.mockClear();

    printLabApi.printLabFleet.mockReset().mockRejectedValue(new Error("Still unavailable"));
    saveVisionSettings(PRINTER, { enabled: true, link: LINK });
    stopRearm = resumeSavedVisionGuards();
    await flush();
    for (let i = 0; i < VISION_REARM_MAX_TRIES + 2; i += 1) {
      window.dispatchEvent(new Event("focus"));
      await flush();
    }
    expect(printLabApi.printLabFleet).toHaveBeenCalledTimes(VISION_REARM_MAX_TRIES);
    expect(loadVisionSettings(PRINTER).enabled).toBe(true);
    expect(visionStarts()).toEqual([]);
  });

  it("does not start a second session when a monitor is already running", async () => {
    saveVisionSettings(PRINTER, { enabled: true, link: LINK });
    await startVisionMonitor(PRINTER, LINK, { enabled: true, obicoPort: 3333, dockerBridge: false, vlm: null });
    await flush();
    expect(visionStarts()).toHaveLength(1);

    stopRearm = resumeSavedVisionGuards();
    await flush();
    expect(visionStarts()).toHaveLength(1);
  });

  it("does not re-arm in the remote web view", async () => {
    transport.inShell.mockReturnValue(false);
    saveVisionSettings(PRINTER, { enabled: true, link: LINK });

    stopRearm = resumeSavedVisionGuards();
    await flush();

    expect(printLabApi.printLabFleet).not.toHaveBeenCalled();
    expect(visionStarts()).toEqual([]);
    expect(loadVisionSettings(PRINTER).enabled).toBe(true);
  });

  it.each([
    ["printLab is false", { printLab: false, remote: false }],
    ["remote is true", { printLab: true, remote: true }],
  ])("does not re-arm or retry on focus when %s", async (_label, caps) => {
    appApi.getCapabilities.mockResolvedValue(caps);
    saveVisionSettings(PRINTER, { enabled: true, link: LINK });

    stopRearm = resumeSavedVisionGuards();
    await flush();
    window.dispatchEvent(new Event("focus"));
    await flush();

    expect(printLabApi.printLabFleet).not.toHaveBeenCalled();
    expect(visionStarts()).toEqual([]);
    expect(loadVisionSettings(PRINTER).enabled).toBe(true);
  });

  it("does not re-arm in a non-main window", async () => {
    transport.currentWindow.mockResolvedValue({ label: "settings" });
    saveVisionSettings(PRINTER, { enabled: true, link: LINK });

    stopRearm = resumeSavedVisionGuards();
    await flush();

    expect(printLabApi.printLabFleet).not.toHaveBeenCalled();
    expect(visionStarts()).toEqual([]);
    expect(loadVisionSettings(PRINTER).enabled).toBe(true);
  });
});
