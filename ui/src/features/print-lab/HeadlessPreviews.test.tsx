import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PREVIEW_MISSING_NOTE } from "./headlessPreviews";

const api = vi.hoisted(() => ({
  printLabBlenderPreviews: vi.fn(),
}));

vi.mock("./api", () => api);

import { HeadlessPreviews } from "./HeadlessPreviews";

const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

describe("HeadlessPreviews", () => {
  beforeEach(() => {
    api.printLabBlenderPreviews.mockReset();
  });

  it("shows the stub when Blender previews are unavailable", async () => {
    api.printLabBlenderPreviews.mockRejectedValue("command print_lab_blender_previews not found");
    render(<HeadlessPreviews />);
    expect(await screen.findByText(PREVIEW_MISSING_NOTE)).toBeVisible();
    expect(screen.queryByRole("button", { name: /buy|purchase/i })).not.toBeInTheDocument();
  });

  it("renders headless, split, and connector preview images", async () => {
    api.printLabBlenderPreviews.mockResolvedValue({
      shots: [
        { kind: "workbench", name: "front", mime: "image/png", bytesBase64: PNG },
        { kind: "split", name: "left", mime: "image/png", bytesBase64: PNG },
        { kind: "connector", name: "pin", mime: "image/png", bytesBase64: PNG },
      ],
    });
    render(<HeadlessPreviews model="cube.stl" />);
    expect(await screen.findByAltText("Workbench preview front")).toBeVisible();
    expect(screen.getByAltText("Split preview left")).toBeVisible();
    expect(screen.getByAltText("Connector preview pin")).toBeVisible();
    expect(screen.getByText("Connector · pin")).toBeVisible();
    expect(api.printLabBlenderPreviews).toHaveBeenCalledWith("cube.stl");
  });
});
