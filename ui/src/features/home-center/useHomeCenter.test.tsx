import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HomeCenterSnapshot } from "./api";

const api = vi.hoisted(() => ({
  getHomeCenter: vi.fn<(conversationId?: string) => Promise<HomeCenterSnapshot>>(),
  getHomeCenterSnapshot: vi.fn<() => Promise<HomeCenterSnapshot | null>>(),
}));

vi.mock("./api", () => api);

import {
  clearHomeSnapshotCache,
  readCachedHomeCenter,
  writeCachedHomeCenter,
} from "./snapshot";
import { useHomeCenter } from "./useHomeCenter";

function makeSnapshot(over: {
  updatedAtMs: number;
  stale: boolean;
  attentionTotal: number;
}): HomeCenterSnapshot {
  return {
    version: 1,
    updatedAtMs: over.updatedAtMs,
    stale: over.stale,
    payload: {
      needsAttention: {
        total: over.attentionTotal,
        counts: {
          decisions: over.attentionTotal,
          workboard: 0,
          openLoops: 0,
          helperQuestions: 0,
          printerAlerts: 0,
        },
        items: [],
      },
      live: {
        activeCount: 0,
        printers: [],
        bgRuns: { liveCount: 0, jobs: [] },
        routines: [],
      },
      whatsNew: {
        items: [],
        pulsePosts: [],
        ideas: [],
        appUpdate: {
          version: "3.16.0",
          channel: "beta",
          updatable: true,
          phase: "idle",
          targetVersion: null,
          downloadPct: null,
          note: null,
          checkFailed: null,
        },
        updatesTile: {
          headline: "Up to date",
          caption: "",
          detail: null,
          tone: "quiet",
          checked: false,
          waitingCount: 0,
        },
        modelDrops: [],
      },
      quickActions: [],
    },
  };
}

describe("useHomeCenter", () => {
  beforeEach(() => {
    clearHomeSnapshotCache();
    api.getHomeCenter.mockReset();
    api.getHomeCenterSnapshot.mockReset().mockResolvedValue(null);
  });

  it("hydrates synchronously from localStorage and updates in place when live resolves", async () => {
    const cached = makeSnapshot({ updatedAtMs: 1000, stale: false, attentionTotal: 2 });
    writeCachedHomeCenter(cached);

    let resolveLive: (snap: HomeCenterSnapshot) => void = () => {};
    api.getHomeCenter.mockReturnValueOnce(new Promise((resolve) => (resolveLive = resolve)));

    const { result } = renderHook(() =>
      useHomeCenter({ conversationId: "chat-1", enabled: true }),
    );

    expect(result.current.snapshot?.stale).toBe(true);
    expect(result.current.snapshot?.payload.needsAttention.total).toBe(2);
    expect(api.getHomeCenterSnapshot).not.toHaveBeenCalled();

    const live = makeSnapshot({ updatedAtMs: 2000, stale: false, attentionTotal: 5 });
    await act(async () => {
      resolveLive(live);
    });

    await waitFor(() => expect(result.current.snapshot?.stale).toBe(false));
    expect(result.current.snapshot?.payload.needsAttention.total).toBe(5);
    expect(readCachedHomeCenter()?.payload.needsAttention.total).toBe(5);
    expect(readCachedHomeCenter()?.stale).toBe(true);
  });

  it("falls back to backend snapshot before slow live read resolves", async () => {
    const saved = makeSnapshot({ updatedAtMs: 500, stale: true, attentionTotal: 1 });
    let resolveSaved: (snap: HomeCenterSnapshot | null) => void = () => {};
    let resolveLive: (snap: HomeCenterSnapshot) => void = () => {};
    api.getHomeCenterSnapshot.mockReturnValueOnce(
      new Promise((resolve) => (resolveSaved = resolve)),
    );
    api.getHomeCenter.mockReturnValueOnce(new Promise((resolve) => (resolveLive = resolve)));

    const { result } = renderHook(() =>
      useHomeCenter({ conversationId: "chat-2", enabled: true }),
    );
    expect(result.current.snapshot).toBeNull();

    await act(async () => {
      resolveSaved(saved);
    });
    await waitFor(() => expect(result.current.snapshot?.payload.needsAttention.total).toBe(1));
    expect(result.current.snapshot?.stale).toBe(true);

    await act(async () => {
      resolveLive(makeSnapshot({ updatedAtMs: 900, stale: false, attentionTotal: 4 }));
    });
    await waitFor(() => expect(result.current.snapshot?.stale).toBe(false));
    expect(result.current.snapshot?.payload.needsAttention.total).toBe(4);
  });

  it("preserves the last snapshot if the live refresh fails", async () => {
    writeCachedHomeCenter(makeSnapshot({ updatedAtMs: 1000, stale: true, attentionTotal: 3 }));
    api.getHomeCenter.mockRejectedValueOnce(new Error("offline"));

    const { result } = renderHook(() => useHomeCenter({ enabled: true }));
    await waitFor(() => expect(api.getHomeCenter).toHaveBeenCalledTimes(1));
    expect(result.current.snapshot?.payload.needsAttention.total).toBe(3);
    expect(result.current.snapshot?.stale).toBe(true);
  });
});
