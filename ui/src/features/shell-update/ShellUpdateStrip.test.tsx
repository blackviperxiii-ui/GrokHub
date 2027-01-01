import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { DOWNLOADING, INSTALL_NOW, RESTART, RETRY } from "./phase";
import { ShellUpdateStrip } from "./ShellUpdateStrip";
import type { ShellUpdatePhase } from "./phase";

function show(phase: ShellUpdatePhase, restarting = false) {
  const onRestart = vi.fn();
  const onRetry = vi.fn();
  render(
    <ShellUpdateStrip
      phase={phase}
      onRestart={onRestart}
      onRetry={onRetry}
      restarting={restarting}
    />,
  );
  return { onRestart, onRetry };
}

describe("ShellUpdateStrip", () => {
  it("shows nothing while idle", () => {
    show({ kind: "idle" });
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("shows the quiet downloading row without Stop", () => {
    show({ kind: "downloading", version: "3.5.0-beta.48", pct: 37 });
    expect(screen.getByRole("status")).toHaveTextContent(DOWNLOADING);
    expect(screen.getByText("37%")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("offers Restart to update when ready", async () => {
    const { onRestart } = show({ kind: "ready", version: "3.5.0-beta.48" });
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: RESTART }));
    expect(onRestart).toHaveBeenCalledTimes(1);
  });

  it("shows the defer note and Install now while a print is active", async () => {
    const note = "Update ready, it will install after your print finishes";
    const { onRestart } = show({ kind: "ready", version: "3.19.0", note });
    expect(screen.getByRole("status")).toHaveTextContent(note);
    await userEvent.click(screen.getByRole("button", { name: INSTALL_NOW }));
    expect(onRestart).toHaveBeenCalledTimes(1);
  });

  it("offers Retry after a failure and still has no Stop", async () => {
    const { onRetry } = show({
      kind: "failed",
      version: "3.5.0-beta.48",
      note: "Couldn't download the update: network",
    });
    expect(screen.getByRole("status")).toHaveTextContent("Couldn't download the update: network");
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: RETRY }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });
});
