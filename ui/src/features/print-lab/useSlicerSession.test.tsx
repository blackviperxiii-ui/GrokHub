import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as sessionApi from "./sessionApi";
import type { SessionSelection, SlicerSession } from "./sessionApi";
import { useSlicerSession } from "./useSlicerSession";

vi.mock("./sessionApi", async (original) => ({
  ...(await original<typeof sessionApi>()),
  sessionSync: vi.fn(),
  sessionTune: vi.fn(),
  sessionEdit: vi.fn(),
  sessionRevert: vi.fn(),
  sessionFix: vi.fn(),
  onSessionChange: vi.fn(),
}));

const BASE_STATE: SlicerSession = {
  revision: 1,
  machine: "Acme Box 0.4 nozzle",
  filaments: [],
  settings: [],
  warnings: [],
};

const SELECTION: SessionSelection = {
  model: "part.stl",
  plate: [],
  machine: "Acme Box 0.4 nozzle",
  printer: null,
  process: "0.20mm Standard",
  preset: null,
  presetSettings: {},
  purpose: "articulated",
  supports: false,
  brim: false,
  waste: { flushIntoInfill: false, flushIntoSupport: false, reducePurgeVolume: false },
  filaments: [{ name: "Acme PLA", pressureAdvance: null, slot: null, loaded: null, color: null }],
  keepSlots: false,
};

describe("useSlicerSession", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.mocked(sessionApi.onSessionChange).mockResolvedValue(() => {});
    vi.mocked(sessionApi.sessionSync).mockReset();
    vi.mocked(sessionApi.sessionTune).mockReset();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("flushes a pending sessionSync and awaits it before calling sessionTune", async () => {
    const order: string[] = [];
    let resolveSync!: (value: sessionApi.SessionReply) => void;
    vi.mocked(sessionApi.sessionSync).mockImplementation(() => {
      order.push("sync:start");
      return new Promise((resolve) => {
        resolveSync = (val) => {
          order.push("sync:done");
          resolve(val);
        };
      });
    });
    vi.mocked(sessionApi.sessionTune).mockImplementation(async (goal) => {
      order.push(`tune:${goal}`);
      return {
        state: { ...BASE_STATE, revision: 2 },
        tuned: { applied: [], keptUser: [], learned: [], adjusted: [] },
      };
    });

    const { result } = renderHook(() => useSlicerSession(SELECTION, () => {}));

    // Call tune() inside the 200 ms debounce window before sessionSync has fired.
    let tunePromise!: Promise<string | null>;
    act(() => {
      tunePromise = result.current.tune("articulated");
    });

    expect(order).toEqual(["sync:start"]);
    expect(sessionApi.sessionSync).toHaveBeenCalledTimes(1);
    expect(sessionApi.sessionSync).toHaveBeenCalledWith(SELECTION);
    expect(sessionApi.sessionTune).not.toHaveBeenCalled();

    await act(async () => {
      resolveSync({ state: BASE_STATE });
      await tunePromise;
    });

    expect(order).toEqual(["sync:start", "sync:done", "tune:articulated"]);
    expect(sessionApi.sessionTune).toHaveBeenCalledTimes(1);
    expect(sessionApi.sessionTune).toHaveBeenCalledWith("articulated");
  });
});
