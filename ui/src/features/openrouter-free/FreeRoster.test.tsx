import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { OpenRouterView } from "../../api";
import { FREE_VIEW } from "./fixtures";
import { FreeRoster } from "./FreeRoster";

function show(over: Partial<OpenRouterView> = {}, busy = false) {
  const onRefresh = vi.fn();
  const onRetain = vi.fn();
  render(<FreeRoster view={{ ...FREE_VIEW, ...over }} busy={busy} onRefresh={onRefresh} onRetain={onRetain} />);
  return { onRefresh, onRetain };
}

describe("the free models in Settings", () => {
  it("numbers them in the order they are tried", () => {
    show();
    const rows = within(screen.getAllByRole("list")[0]!).getAllByRole("listitem");
    expect(rows.map((r) => r.textContent)).toEqual([
      "1GLM 5.3ToolsKeeps prompts, no training",
      "2Flint v1.1ToolsKeeps prompts, no training",
      "3Gemma 4 31BToolsVisionKeeps prompts, no training",
      "4Gemma 4 26BToolsVisionKeeps prompts, no training",
      "5Free Models RouterToolsVision",
    ]);
  });

  it("says how much every model of the order can hold, once that is known", () => {
    show({ freeContext: 200_000 });
    expect(screen.getByText("Context available across the free chain: 200,000 tokens")).toBeInTheDocument();
    cleanup();
    show({ freeContext: null });
    expect(screen.queryByText(/Context available/)).toBeNull();
    cleanup();
    show({ freeContext: 200_000, roster: [] });
    expect(screen.queryByText(/Context available/)).toBeNull();
  });

  it("refreshes in one click, and says when it is at it", async () => {
    const { onRefresh } = show();
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect(onRefresh).toHaveBeenCalledTimes(1);
    show({}, true);
    expect(screen.getByRole("button", { name: "Refreshing…" })).toBeDisabled();
  });

  it("can't refresh offline, and says so when nothing fits or was read", () => {
    show({ offline: true, roster: [], rosterReadMs: 0 });
    expect(screen.getByRole("button", { name: "Refresh" })).toBeDisabled();
    expect(screen.getByText("Not read from OpenRouter yet")).toBeVisible();
    expect(screen.getByText("None of the free models fits your privacy setting right now.")).toBeVisible();
  });

  it("turns models that keep prompts off in one click", async () => {
    const { onRetain } = show();
    const toggle = screen.getByRole("switch", { name: "Allow free models that retain but don't train on prompts" });
    expect(toggle).toBeChecked();
    await userEvent.click(toggle);
    expect(onRetain).toHaveBeenCalledExactlyOnceWith(false);
  });

  it("shows a stricter saved policy as it is", () => {
    show({ dataPolicy: "zdr" });
    const toggle = screen.getByRole("switch");
    expect(toggle).not.toBeChecked();
    expect(toggle).toBeDisabled();
  });
});
