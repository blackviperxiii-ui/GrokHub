import { renderHook } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FreeCloudAsk } from "./api";

const api = vi.hoisted(() => ({ askFreeCloud: vi.fn<() => Promise<FreeCloudAsk>>() }));
vi.mock("./api", () => api);

import { announceProviders } from "../openrouter/providersChanged";
import { FREE_CLOUD_QUESTION, useFreeCloudNotice } from "./useFreeCloudNotice";

describe("useFreeCloudNotice", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    api.askFreeCloud.mockReset().mockResolvedValue("later");
  });
  afterEach(() => vi.useRealTimers());

  it("asks as soon as OpenRouter connects, then never looks again", async () => {
    const onAsk = vi.fn();
    renderHook(() => useFreeCloudNotice(true, onAsk));
    await vi.advanceTimersByTimeAsync(1_000);
    expect(onAsk).not.toHaveBeenCalled();
    api.askFreeCloud.mockResolvedValue("now");
    announceProviders();
    await vi.advanceTimersByTimeAsync(0);
    expect(onAsk).toHaveBeenCalledTimes(1);
    announceProviders();
    await vi.advanceTimersByTimeAsync(60 * 60_000);
    expect(onAsk).toHaveBeenCalledTimes(1);
    expect(api.askFreeCloud).toHaveBeenCalledTimes(2);
  });

  it("stays quiet when it was asked before, and on a paired browser", async () => {
    const onAsk = vi.fn();
    api.askFreeCloud.mockResolvedValue("never");
    renderHook(() => useFreeCloudNotice(true, onAsk));
    await vi.advanceTimersByTimeAsync(60 * 60_000);
    expect(api.askFreeCloud).toHaveBeenCalledTimes(1);
    renderHook(() => useFreeCloudNotice(false, onAsk));
    await vi.advanceTimersByTimeAsync(60 * 60_000);
    expect(api.askFreeCloud).toHaveBeenCalledTimes(1);
    expect(onAsk).not.toHaveBeenCalled();
  });

  it("still asks once when React runs the effect twice", async () => {
    const onAsk = vi.fn();
    // The shell says "now" a single time, whoever hears it.
    api.askFreeCloud.mockResolvedValueOnce("now").mockResolvedValue("never");
    const { rerender } = renderHook(({ ask }) => useFreeCloudNotice(true, ask), {
      wrapper: StrictMode,
      initialProps: { ask: onAsk },
    });
    await vi.advanceTimersByTimeAsync(0);
    expect(onAsk).toHaveBeenCalledTimes(1);
    const later = vi.fn();
    rerender({ ask: later });
    await vi.advanceTimersByTimeAsync(60 * 60_000);
    expect(later).not.toHaveBeenCalled();
  });

  it("asks in the agreed words", () => {
    expect(FREE_CLOUD_QUESTION).toBe(
      "Nyx Agent can use free cloud models to reduce costs when local models aren't the best fit. Use free cloud models?",
    );
  });
});
