import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as api from "./api";
import type { TelemetryView } from "./api";
import { LINK_POLL_MS, loadedSlots, usePrinterLink } from "./usePrinterLink";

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
  async function linkFor(reported: string, picked: string) {
    const slots = [{ boxId: 1, slotId: 0, material: "PETG", color: "#ff0000" }] as api.SlotView[];
    vi.mocked(api.printLabTelemetry).mockResolvedValue(TELEMETRY({ model: reported, slots }));
    const { result } = renderHook(() => usePrinterLink(picked));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    return result.current;
  }

  it("links the catalog model the app resolved from F008 and offers its slots", async () => {
    const link = await linkFor("Creality K2 Plus", "Creality K2 Plus");
    expect(link).toMatchObject({ kind: "online", name: "K2 Plus" });
    expect(loadedSlots(link)).toEqual({ A1: "PETG" });
  });

  it("keeps a K1, which reports CR-K1, away from the K1 Max", async () => {
    expect(await linkFor("Creality K1", "Creality K1 Max")).toEqual({ kind: "unmatched" });
    expect(await linkFor("K1", "Creality K1 Max")).toEqual({ kind: "unmatched" });
  });

  it("links a K1 to its CFS-C upgrade profile", async () => {
    expect((await linkFor("Creality K1", "Creality K1_CFS-C")).kind).toBe("online");
  });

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
