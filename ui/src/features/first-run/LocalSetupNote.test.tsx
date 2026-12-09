import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LocalSetupNote, READY_MS } from "./LocalSetupNote";
import type { SetupPhase } from "./useLocalSetup";

function show(phase: SetupPhase) {
  const fns = { onStop: vi.fn(), onResume: vi.fn(), onClose: vi.fn() };
  render(<LocalSetupNote phase={phase} {...fns} />);
  return fns;
}

afterEach(() => vi.useRealTimers());

describe("LocalSetupNote", () => {
  it("shows nothing while idle", () => {
    show({ kind: "idle" });
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("shows one progress bar with a Stop button", async () => {
    const { onStop } = show({ kind: "working", pct: 42 });
    expect(
      screen.getByRole("progressbar", {
        name: "Getting your helper ready on this PC",
      }),
    ).toHaveValue(42);
    expect(screen.getByRole("status")).toHaveTextContent("42%");
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("a bar with no size yet has no value", () => {
    show({ kind: "working", pct: null });
    expect(screen.getByRole("progressbar")).not.toHaveAttribute("value");
  });

  it("offers Continue after a stop", async () => {
    const { onResume, onClose } = show({ kind: "stopped" });
    await userEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(onResume).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Not now" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("offers Try again only when the app is no longer trying by itself", () => {
    show({
      kind: "trouble",
      line: "The helper didn't finish downloading.",
      canRetry: false,
    });
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  });

  it("offers Try again after giving up", async () => {
    const { onResume } = show({ kind: "trouble", line: "x", canRetry: true });
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(onResume).toHaveBeenCalledTimes(1);
  });

  it("the ready note leaves on its own", () => {
    vi.useFakeTimers();
    const { onClose } = show({ kind: "ready" });
    expect(screen.getByRole("status")).toHaveTextContent(
      "Your helper is ready on this PC",
    );
    vi.advanceTimersByTime(READY_MS - 1);
    expect(onClose).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
