import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { AutoTuneReview, confidenceLabel } from "./AutoTuneReview";
import type { AiReviewDropped, AiReviewProposal } from "./sessionApi";

const PROPOSALS: AiReviewProposal[] = [
  {
    key: "walls",
    label: "Walls",
    unit: "",
    from: 3,
    value: 4,
    reason: "Thin pins benefit from an extra wall.",
    confidence: "high",
    source: "local",
  },
  {
    key: "outerWallSpeed",
    label: "Outer wall speed",
    unit: "mm/s",
    from: 200,
    value: 180,
    originalValue: 215,
    clamped: true,
    clampNote: "Outer wall speed adjusted from 215 mm/s to safe limit 180 mm/s.",
    reason: "Lower speed helps surface quality.",
    confidence: 0.62,
    source: "local",
  },
];

const DROPPED: AiReviewDropped[] = [
  { key: "nozzleTemp", reason: "300 °C is outside PLA allowed range (180–240 °C)." },
];

describe("AutoTuneReview", () => {
  it("maps legacy numeric and string confidence to Low, Medium, High", () => {
    expect(confidenceLabel(0.85)).toBe("High");
    expect(confidenceLabel(0.8)).toBe("High");
    expect(confidenceLabel(0.5)).toBe("Medium");
    expect(confidenceLabel(0.2)).toBe("Low");
    expect(confidenceLabel("high")).toBe("High");
    expect(confidenceLabel("medium")).toBe("Medium");
    expect(confidenceLabel("low")).toBe("Low");
  });

  it("starts undecided, supports Accept/Reject/Pin/Unpin, switching, Accept all, Reject all, and exact counts", async () => {
    const user = userEvent.setup();
    const onApply = vi.fn();
    render(
      <AutoTuneReview
        phase="proposals"
        reviewId="rev-1"
        modelSource="local"
        proposals={PROPOSALS}
        dropped={DROPPED}
        adjusted={[PROPOSALS[1].clampNote!]}
        mode="slice"
        onApply={onApply}
      />,
    );

    expect(screen.getByText("Local AI review")).toBeVisible();
    expect(screen.getByRole("button", { name: "Slice with these settings (0)" })).toBeVisible();
    expect(screen.getByText("High")).toBeVisible();
    expect(screen.getByText("Medium")).toBeVisible();
    expect(screen.getByText(/clamped from 215 mm\/s/i)).toBeVisible();

    // Collapsed safety note lists dropped & clamped reasons.
    expect(screen.getByText("1 suggestion removed for safety")).toBeVisible();
    expect(screen.getByText(/nozzleTemp removed for safety/i)).not.toBeVisible();

    // Accept Walls, reject Outer wall speed, then switch Outer wall speed to accepted.
    await user.click(screen.getByRole("button", { name: "Accept Walls" }));
    expect(screen.getByRole("button", { name: "Slice with these settings (1)" })).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Reject Outer wall speed" }));
    const speedRow = screen.getByRole("button", { name: "Reject Outer wall speed" }).closest("li")!;
    expect(speedRow).toHaveAttribute("data-decision", "rejected");
    expect(screen.getByRole("button", { name: "Accept Outer wall speed" })).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Pin Walls" }));
    expect(screen.getByRole("button", { name: "Unpin Walls" })).toBeVisible();
    expect(within(screen.getByRole("region", { name: "AI review" })).getByText("Pinned")).toBeVisible();

    // Accept all excludes dropped proposals.
    await user.click(screen.getByRole("button", { name: "Accept all" }));
    expect(screen.getByRole("button", { name: "Slice with these settings (2)" })).toBeVisible();

    // Reject all marks remaining rows rejected.
    await user.click(screen.getByRole("button", { name: "Reject all" }));
    expect(screen.getByRole("button", { name: "Slice with these settings (0)" })).toBeVisible();

    // Switch back to Accept Walls and commit.
    await user.click(screen.getByRole("button", { name: "Accept Walls" }));
    await user.click(screen.getByRole("button", { name: "Slice with these settings (1)" }));
    expect(onApply).toHaveBeenCalledWith({
      reviewId: "rev-1",
      acceptedKeys: ["walls"],
      rejectedKeys: ["outerWallSpeed"],
      pinKeys: ["walls"],
      unpinKeys: [],
    });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("preserves decisions when collapsed and never applies on toggle", async () => {
    const user = userEvent.setup();
    const onApply = vi.fn();
    render(
      <AutoTuneReview
        phase="proposals"
        reviewId="rev-2"
        modelSource="online"
        proposals={PROPOSALS}
        mode="apply"
        onApply={onApply}
      />,
    );

    expect(screen.getByText("Online AI review")).toBeVisible();
    await user.click(screen.getByRole("button", { name: "Accept Walls" }));
    const toggle = screen.getByRole("button", { name: /AI review 2 suggestions/i });
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(onApply).not.toHaveBeenCalled();

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("button", { name: "Apply accepted changes (1)" })).toBeVisible();
  });

  it("supports scoped keyboard shortcuts and ignores them while typing in an input", () => {
    const onApply = vi.fn();
    render(
      <div>
        <input aria-label="Outside input" />
        <AutoTuneReview
          phase="proposals"
          reviewId="rev-3"
          proposals={PROPOSALS}
          mode="apply"
          onApply={onApply}
        />
      </div>,
    );

    const outside = screen.getByLabelText("Outside input");
    fireEvent.keyDown(outside, { key: "a", altKey: true });
    expect(screen.getByRole("button", { name: "Apply accepted changes (0)" })).toBeVisible();

    const region = screen.getByRole("region", { name: "AI review" });
    fireEvent.keyDown(region, { key: "a", altKey: true });
    expect(screen.getByRole("button", { name: "Apply accepted changes (2)" })).toBeVisible();

    fireEvent.keyDown(region, { key: "r", altKey: true });
    expect(screen.getByRole("button", { name: "Apply accepted changes (0)" })).toBeVisible();

    fireEvent.keyDown(region, { key: "a", altKey: true });
    fireEvent.keyDown(region, { key: "Enter", altKey: true });
    expect(onApply).toHaveBeenCalledTimes(1);
    expect(onApply.mock.calls[0][0].acceptedKeys).toEqual(["walls", "outerWallSpeed"]);
  });

  it("reuses the same component for print-in-place fixes with brim dropped and per-row revert / Undo", async () => {
    const user = userEvent.setup();
    const onApply = vi.fn();
    const onRevertOne = vi.fn();
    const onUndo = vi.fn();
    const pipProposals: AiReviewProposal[] = [
      {
        key: "elephantFoot",
        label: "Elephant-foot compensation",
        unit: "mm",
        from: 0,
        value: 0.2,
        reason: "Keeps first-layer moving gaps open.",
        confidence: "high",
        source: "print-in-place",
      },
    ];
    const pipDropped: AiReviewDropped[] = [
      { key: "brimType", reason: "Brim cannot be added to a print-in-place model." },
    ];

    const { rerender } = render(
      <AutoTuneReview
        phase="proposals"
        reviewId="pip-1"
        heading="Print-in-place suggestions"
        proposals={pipProposals}
        dropped={pipDropped}
        mode="apply"
        onApply={onApply}
        onRevertOne={onRevertOne}
        onUndo={onUndo}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Accept Elephant-foot compensation" }));
    await user.click(screen.getByRole("button", { name: "Apply accepted changes (1)" }));
    expect(onApply).toHaveBeenCalledWith(
      expect.objectContaining({ acceptedKeys: ["elephantFoot"] }),
    );
    expect(screen.getByText("1 suggestion removed for safety")).toBeVisible();

    rerender(
      <AutoTuneReview
        phase="applied"
        reviewId="pip-1"
        heading="Print-in-place suggestions"
        proposals={pipProposals}
        dropped={pipDropped}
        canUndo
        appliedCount={1}
        onRevertOne={onRevertOne}
        onUndo={onUndo}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Revert Elephant-foot compensation" }));
    expect(onRevertOne).toHaveBeenCalledWith("elephantFoot");
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(onUndo).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("renders looksGood, allDropped (never labeled looks good), slow, and fallback states cleanly", () => {
    const { rerender } = render(<AutoTuneReview phase="looksGood" proposals={[]} />);
    expect(screen.getByText("AI review: looks good. The recommended settings are ready.")).toBeVisible();

    rerender(<AutoTuneReview phase="allDropped" proposals={[]} dropped={DROPPED} />);
    expect(screen.getByText(/1 suggestion was removed for safety/i)).toBeVisible();
    expect(screen.queryByText(/looks good/i)).toBeNull();

    rerender(<AutoTuneReview phase="slow" proposals={[]} onSkip={vi.fn()} onSliceBaseline={vi.fn()} />);
    expect(screen.getByText(/AI review still running/i)).toBeVisible();
    expect(screen.getByRole("button", { name: "Skip AI review" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Slice with baseline" })).toBeVisible();

    rerender(<AutoTuneReview phase="fallback" proposals={[]} />);
    expect(screen.getByText("Using the recommended baseline settings.")).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
