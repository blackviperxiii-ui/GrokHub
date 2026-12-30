import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import type { TelemetryView } from "./api";
import { LINK_POLL_MS, usePrinterLink } from "./usePrinterLink";

vi.mock("./api", async (original) => ({
  ...(await original<typeof api>()),
  printLabFleet: vi.fn(),
  printLabTelemetry: vi.fn(),
}));

const TELEMETRY = (overrides: Partial<TelemetryView> = {}): TelemetryView =>
  ({
    name: "K2 Plus",
    reachable: true,
    error: null,
    model: "K2 Plus",
    bucket: "Moonraker",
    state: "idle",
    progressPct: null,
    etaSecs: null,
    layer: null,
    layers: null,
    nozzle: { now: 25, target: 0 },
    bed: { now: 24, target: 0 },
    chamber: null,
    thumbnail: null,
    slots: [],
    k2Plus: true,
    calibrationDefault: true,
    message: null,
    excludeObject: null,
    boxStatus: null,
    boxes: [],
    sampledAtMs: 1,
    ...overrides,
  }) as TelemetryView;

function setHidden(hidden: boolean) {
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => (hidden ? "hidden" : "visible"),
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

beforeEach(() => {
  vi.resetAllMocks();
  setHidden(false);
  vi.mocked(api.printLabFleet).mockResolvedValue({
    printers: [{ name: "K2 Plus", link: "192.168.1.40", lan: true, k2Plus: true }],
  });
  vi.mocked(api.printLabTelemetry).mockResolvedValue(TELEMETRY());
});

afterEach(() => {
  vi.useRealTimers();
  setHidden(false);
});

describe("usePrinterLink", () => {
  it("pauses polling while hidden and checks at once with a fresh backoff when shown", async () => {
    vi.useFakeTimers();
    vi.mocked(api.printLabTelemetry)
      .mockRejectedValueOnce(new Error("offline"))
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValue(TELEMETRY());

    const { result } = renderHook(() => usePrinterLink("Creality K2 Plus"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(result.current.kind).toBe("offline");
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(LINK_POLL_MS * 2);
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(2);

    act(() => setHidden(true));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(2);

    act(() => setHidden(false));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(3);
    expect(result.current).toMatchObject({ kind: "online", name: "K2 Plus" });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(LINK_POLL_MS);
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(4);
  });

  it("ignores a stale in-flight poll after the window is shown again", async () => {
    vi.useFakeTimers();
    let resolveFirst: (value: TelemetryView) => void = () => {
      throw new Error("first telemetry was not started");
    };
    let resolveSecond: (value: TelemetryView) => void = () => {
      throw new Error("second telemetry was not started");
    };
    vi.mocked(api.printLabTelemetry)
      .mockImplementationOnce(() => new Promise((resolve) => {
        resolveFirst = resolve;
      }))
      .mockImplementationOnce(() => new Promise((resolve) => {
        resolveSecond = resolve;
      }))
      .mockResolvedValue(TELEMETRY());

    const { result, unmount } = renderHook(() => usePrinterLink("Creality K2 Plus"));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(1);
    expect(result.current.kind).toBe("checking");

    act(() => setHidden(true));
    act(() => setHidden(false));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(2);

    await act(async () => {
      resolveSecond(TELEMETRY());
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(result.current).toMatchObject({ kind: "online", name: "K2 Plus" });

    await act(async () => {
      resolveFirst(TELEMETRY({ reachable: false }));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(result.current).toMatchObject({ kind: "online", name: "K2 Plus" });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(LINK_POLL_MS);
    });
    expect(api.printLabTelemetry).toHaveBeenCalledTimes(3);
    unmount();
  });
});
