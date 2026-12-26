import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { BLENDER_MISSING_NOTE } from "./detectedTools";

const tools = vi.hoisted(() => ({
  fetchBlenderStatus: vi.fn(),
}));

vi.mock("./blenderTools", () => tools);

import { DetectedBlenderCard } from "./DetectedBlenderCard";

describe("DetectedBlenderCard", () => {
  beforeEach(() => {
    tools.fetchBlenderStatus.mockReset();
  });

  it("shows the missing stub when Blender is not on this computer", async () => {
    tools.fetchBlenderStatus.mockResolvedValue({ kind: "missing", note: BLENDER_MISSING_NOTE });
    render(<DetectedBlenderCard />);
    expect(await screen.findByLabelText("Blender")).toHaveTextContent(BLENDER_MISSING_NOTE);
    expect(screen.getByLabelText("Blender")).toHaveTextContent(
      "Optional 3D splitting add-on is not installed. Nyx Agent never buys add-ons.",
    );
    expect(screen.getByLabelText("Blender")).not.toHaveTextContent("Cleave");
    expect(screen.queryByRole("button", { name: /buy|purchase/i })).not.toBeInTheDocument();
  });

  it("shows the detected version and live bridge", async () => {
    tools.fetchBlenderStatus.mockResolvedValue({
      kind: "found",
      version: "4.2.3",
      supported: true,
      bridge: "live",
      cleaveInstalled: false,
    });
    render(<DetectedBlenderCard />);
    expect(await screen.findByLabelText("Blender")).toHaveTextContent("Blender 4.2.3. Bridge live.");
    expect(screen.getByLabelText("Blender")).toHaveTextContent(
      "Optional 3D splitting add-on is not installed. Nyx Agent never buys add-ons.",
    );
  });
});
