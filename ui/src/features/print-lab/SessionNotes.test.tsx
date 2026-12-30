import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { SessionNotes } from "./SessionNotes";
import type { SettingState } from "./sessionApi";

const STAGE_SETTINGS: SettingState[] = [
  {
    key: "walls",
    label: "Walls",
    group: "strength",
    unit: "",
    preset: 2,
    rulesValue: 3,
    aiReviewValue: 4,
    aiReviewWhy: "Thin pins need extra shell strength.",
    value: 4,
    source: "ai",
    pinned: true,
  },
  {
    key: "infill",
    label: "Infill",
    group: "strength",
    unit: "%",
    preset: 15,
    rulesValue: 20,
    value: 20,
    source: "ai",
    why: "Functional goal adds infill.",
  },
  {
    key: "layerHeight",
    label: "Layer height",
    group: "quality",
    unit: "mm",
    preset: 0.2,
    rulesValue: 0.2,
    value: 0.16,
    source: "user",
  },
  {
    key: "supports",
    label: "Supports",
    group: "supports",
    unit: "",
    preset: true,
    rulesValue: false,
    value: false,
    source: "ai",
    why: "No overhangs require support.",
  },
];

describe("SessionNotes Preset -> Rules -> AI review diff", () => {
  it("shows Rules and AI review stages, unchanged marker, Set by you, Pinned, and Show all expander", async () => {
    const user = userEvent.setup();
    const onRevert = vi.fn();
    render(
      <SessionNotes
        settings={STAGE_SETTINGS}
        warnings={[]}
        notes={[]}
        error={null}
        onRevert={onRevert}
        onFix={vi.fn()}
      />,
    );

    const region = screen.getByRole("region", { name: "Changed settings" });
    expect(within(region).getAllByRole("listitem")).toHaveLength(3);
    expect(within(region).getByText("Pinned")).toBeVisible();
    expect(within(region).getAllByText("unchanged").length).toBeGreaterThanOrEqual(1);
    expect(within(region).getAllByText("Set by you.").length).toBeGreaterThanOrEqual(1);
    expect(within(region).getAllByText("Rules").length).toBeGreaterThanOrEqual(1);
    expect(within(region).getAllByText("AI review").length).toBeGreaterThanOrEqual(1);

    await user.click(screen.getByRole("button", { name: "Show all 4 changes" }));
    expect(within(region).getAllByRole("listitem")).toHaveLength(4);

    await user.click(screen.getByRole("button", { name: "Undo Walls" }));
    expect(onRevert).toHaveBeenCalledWith(["walls"], "preset");
  });
});
