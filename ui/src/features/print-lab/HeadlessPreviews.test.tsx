import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PREVIEW_MISSING_NOTE } from "./previewShots";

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

  it("shows the empty-state note when no previews are available", async () => {
    api.printLabBlenderPreviews.mockResolvedValue({ shots: [] });
    render(<HeadlessPreviews />);
    expect(await screen.findByText(PREVIEW_MISSING_NOTE)).toBeVisible();
    expect(PREVIEW_MISSING_NOTE).not.toContain("Cleave");
    expect(screen.queryByRole("button", { name: /buy|purchase/i })).not.toBeInTheDocument();
  });

  it("shows an error card with Retry instead of swallowing fetch failures", async () => {
    const user = userEvent.setup();
    api.printLabBlenderPreviews
      .mockRejectedValueOnce(new Error("blender daemon offline"))
      .mockResolvedValueOnce({
        shots: [{ kind: "workbench", name: "front", mime: "image/png", bytesBase64: PNG }],
      });

    render(<HeadlessPreviews model="bracket.stl" />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/Couldn't load headless previews: blender daemon offline/);
    expect(screen.queryByText(PREVIEW_MISSING_NOTE)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByAltText("Workbench preview front")).toBeVisible();
    expect(api.printLabBlenderPreviews).toHaveBeenCalledTimes(2);
    expect(api.printLabBlenderPreviews).toHaveBeenNthCalledWith(1, "bracket.stl");
    expect(api.printLabBlenderPreviews).toHaveBeenNthCalledWith(2, "bracket.stl");
  });

  it("resets stale shots when model changes and ignores late previous responses", async () => {
    let resolveFirst!: (value: unknown) => void;
    let resolveSecond!: (value: unknown) => void;
    api.printLabBlenderPreviews
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveFirst = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveSecond = resolve;
          }),
      );

    const view = render(<HeadlessPreviews model="first.stl" />);
    expect(screen.getByText("Loading headless previews…")).toBeVisible();

    // Switch to second model before first resolves.
    view.rerender(<HeadlessPreviews model="second.stl" />);
    expect(screen.getByText("Loading headless previews…")).toBeVisible();

    await act(async () => {
      resolveFirst({
        shots: [{ kind: "workbench", name: "old-front", mime: "image/png", bytesBase64: PNG }],
      });
      await Promise.resolve();
    });
    expect(screen.queryByAltText("Workbench preview old-front")).not.toBeInTheDocument();
    expect(screen.getByText("Loading headless previews…")).toBeVisible();

    await act(async () => {
      resolveSecond({
        shots: [{ kind: "workbench", name: "new-front", mime: "image/png", bytesBase64: PNG }],
      });
      await Promise.resolve();
    });
    expect(await screen.findByAltText("Workbench preview new-front")).toBeVisible();

    // Switching again clears previously rendered shots immediately.
    api.printLabBlenderPreviews.mockImplementationOnce(() => new Promise(() => {}));
    view.rerender(<HeadlessPreviews model="third.stl" />);
    expect(screen.queryByAltText("Workbench preview new-front")).not.toBeInTheDocument();
    expect(screen.getByText("Loading headless previews…")).toBeVisible();
  });

  it("renders headless, split, and connector preview images and supports Refresh", async () => {
    const user = userEvent.setup();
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

    await user.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(api.printLabBlenderPreviews).toHaveBeenCalledTimes(2));
  });

  it("loads the previews again when reloadKey changes", async () => {
    api.printLabBlenderPreviews.mockResolvedValue({
      shots: [{ kind: "workbench", name: "front", mime: "image/png", bytesBase64: PNG }],
    });
    const view = render(<HeadlessPreviews model="bar.stl" reloadKey={0} />);
    expect(await screen.findByAltText("Workbench preview front")).toBeVisible();
    view.rerender(<HeadlessPreviews model="bar.stl" reloadKey={1} />);
    await waitFor(() => expect(api.printLabBlenderPreviews).toHaveBeenCalledTimes(2));
    expect(api.printLabBlenderPreviews).toHaveBeenLastCalledWith("bar.stl");
  });
});
