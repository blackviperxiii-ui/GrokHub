import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { SlicerErrorDetails } from "./StudioFlow";

describe("SlicerErrorDetails copy", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    Reflect.deleteProperty(window.navigator, "clipboard");
    Reflect.deleteProperty(document, "execCommand");
  });

  it("copies through copyText and says so", async () => {
    const user = userEvent.setup();
    const writeText = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
    render(<SlicerErrorDetails details="raw slicer output" />);
    await user.click(screen.getByText("Details"));
    await user.click(screen.getByRole("button", { name: "Copy" }));
    expect(await screen.findByRole("button", { name: "Copied" })).toBeVisible();
    expect(writeText).toHaveBeenCalledWith("raw slicer output");
  });

  it("still copies where navigator.clipboard is missing, via the copyText fallback", async () => {
    const user = userEvent.setup();
    Object.defineProperty(window.navigator, "clipboard", { value: undefined, configurable: true });
    const exec = vi.fn(() => true);
    Object.defineProperty(document, "execCommand", { value: exec, configurable: true });
    render(<SlicerErrorDetails details="raw slicer output" />);
    await user.click(screen.getByText("Details"));
    await user.click(screen.getByRole("button", { name: "Copy" }));
    expect(await screen.findByRole("button", { name: "Copied" })).toBeVisible();
    expect(exec).toHaveBeenCalledWith("copy");
  });
});
