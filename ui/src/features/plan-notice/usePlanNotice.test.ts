import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlanNudge } from "./api";

const plan = vi.hoisted(() => ({ planNudge: vi.fn<() => Promise<PlanNudge | null>>() }));
vi.mock("./api", () => plan);

import { usePlanNotice } from "./usePlanNotice";

const NUDGE: PlanNudge = { title: "Want details?", primary: "Details", secondary: "Not now" };

describe("usePlanNotice", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    plan.planNudge.mockReset().mockResolvedValue(null);
  });
  afterEach(() => vi.useRealTimers());

  it("looks each minute, even past an error, until a nudge arrives, then never again", async () => {
    const onNudge = vi.fn();
    plan.planNudge.mockRejectedValueOnce(new Error("busy"));
    renderHook(() => usePlanNotice(true, onNudge));
    await vi.advanceTimersByTimeAsync(60_000);
    expect(plan.planNudge).toHaveBeenCalledTimes(2);
    expect(onNudge).not.toHaveBeenCalled();

    plan.planNudge.mockResolvedValue(NUDGE);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(onNudge.mock.calls).toEqual([[NUDGE]]);
    await vi.advanceTimersByTimeAsync(60 * 60_000);
    expect(plan.planNudge).toHaveBeenCalledTimes(3);
    expect(onNudge).toHaveBeenCalledTimes(1);
  });

  it("stays quiet on a paired browser, and after the window closes", async () => {
    const onNudge = vi.fn();
    renderHook(() => usePlanNotice(false, onNudge));
    await vi.advanceTimersByTimeAsync(120_000);
    expect(plan.planNudge).not.toHaveBeenCalled();

    plan.planNudge.mockResolvedValue(NUDGE);
    renderHook(() => usePlanNotice(true, onNudge)).unmount();
    await vi.advanceTimersByTimeAsync(120_000);
    expect(onNudge).not.toHaveBeenCalled();
  });
});
