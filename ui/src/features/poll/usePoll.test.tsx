import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { startPoll } from "./startPoll";
import { usePoll } from "./usePoll";

function setVisibility(state: DocumentVisibilityState) {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => state,
  });
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get: () => state === "hidden",
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

function Probe({
  tick,
  intervalMs,
  enabled = true,
}: {
  tick: () => void;
  intervalMs: number;
  enabled?: boolean;
}) {
  usePoll(tick, { intervalMs, enabled });
  return null;
}

describe("usePoll", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    setVisibility("visible");
  });

  afterEach(() => {
    vi.useRealTimers();
    setVisibility("visible");
  });

  it("fires at 1000, 2000, and 3000 ms while visible (counts 1, 2, 3)", () => {
    const tick = vi.fn();
    render(<Probe tick={tick} intervalMs={1000} />);
    expect(tick).toHaveBeenCalledTimes(0);

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(tick).toHaveBeenCalledTimes(1);

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(tick).toHaveBeenCalledTimes(2);

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(tick).toHaveBeenCalledTimes(3);
  });

  it("pauses while hidden: hide at 1500 ms, advance 5000 ms, count stays 1", () => {
    const tick = vi.fn();
    render(<Probe tick={tick} intervalMs={1000} />);

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(tick).toHaveBeenCalledTimes(1);

    act(() => {
      vi.advanceTimersByTime(500);
      setVisibility("hidden");
      vi.advanceTimersByTime(5000);
    });
    expect(tick).toHaveBeenCalledTimes(1);
  });

  it("flushes once on resume, then waits a full interval for the next tick", () => {
    const tick = vi.fn();
    render(<Probe tick={tick} intervalMs={1000} />);

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(tick).toHaveBeenCalledTimes(1);

    act(() => {
      setVisibility("hidden");
      vi.advanceTimersByTime(5000);
    });
    expect(tick).toHaveBeenCalledTimes(1);

    act(() => {
      setVisibility("visible");
    });
    expect(tick).toHaveBeenCalledTimes(2);

    act(() => {
      vi.advanceTimersByTime(999);
    });
    expect(tick).toHaveBeenCalledTimes(2);

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(tick).toHaveBeenCalledTimes(3);
  });

  it("flushes on becoming visible when it started hidden", () => {
    const tick = vi.fn();
    setVisibility("hidden");
    render(<Probe tick={tick} intervalMs={1000} />);
    act(() => {
      vi.advanceTimersByTime(5000);
    });
    expect(tick).toHaveBeenCalledTimes(0);

    act(() => {
      setVisibility("visible");
    });
    expect(tick).toHaveBeenCalledTimes(1);
  });

  it("stays stopped when the resume tick stops it", () => {
    const tick = vi.fn(() => stop());
    const stop = startPoll(tick, { intervalMs: 1000 });
    setVisibility("hidden");
    setVisibility("visible");
    expect(tick).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("clears the timer on unmount", () => {
    const tick = vi.fn();
    const view = render(<Probe tick={tick} intervalMs={1000} />);

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(tick).toHaveBeenCalledTimes(1);

    view.unmount();

    act(() => {
      vi.advanceTimersByTime(5000);
    });
    expect(tick).toHaveBeenCalledTimes(1);
  });

  it("does not start when enabled is false", () => {
    const tick = vi.fn();
    render(<Probe tick={tick} intervalMs={1000} enabled={false} />);

    act(() => {
      vi.advanceTimersByTime(5000);
    });
    expect(tick).toHaveBeenCalledTimes(0);
  });
});
