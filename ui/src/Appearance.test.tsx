import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Theme } from "./api";

const api = vi.hoisted(() => ({
  setTheme: vi.fn<(theme: Theme) => Promise<{ theme: Theme }>>(),
}));

const themeSpy = vi.hoisted(() => ({
  applyTheme: vi.fn<(theme: Theme) => void>(),
}));

vi.mock("./api", () => api);
vi.mock("./theme", () => themeSpy);
vi.mock("./AutoSetup", () => ({
  LookRows: () => <div data-testid="look-rows">Text size and Reduce motion</div>,
}));

import { APPEARANCE_NOTE, Appearance } from "./Appearance";

describe("Appearance", () => {
  beforeEach(() => {
    api.setTheme.mockReset();
    themeSpy.applyTheme.mockReset();
  });

  it("shows all five theme choices with the current theme pressed and maps legacy dark to Ops Dark", () => {
    const { rerender } = render(<Appearance theme="system" onSaved={vi.fn()} />);
    expect(screen.getByText(APPEARANCE_NOTE)).toBeVisible();
    expect(screen.getByRole("button", { name: "System" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Ops Dark" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "OLED Black" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "Soft Charcoal" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "Light" })).toHaveAttribute("aria-pressed", "false");

    rerender(<Appearance theme="dark" onSaved={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Ops Dark" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "System" })).toHaveAttribute("aria-pressed", "false");
  });

  it("applies the picked theme immediately, saves it, and shows a named toast", async () => {
    const onSaved = vi.fn();
    api.setTheme.mockResolvedValueOnce({ theme: "oled-black" });
    render(<Appearance theme="ops-dark" onSaved={onSaved} />);

    await userEvent.click(screen.getByRole("button", { name: "OLED Black" }));
    expect(themeSpy.applyTheme).toHaveBeenCalledWith("oled-black");
    expect(api.setTheme).toHaveBeenCalledWith("oled-black");
    expect(onSaved).toHaveBeenCalledWith("oled-black");
    expect(await screen.findByText("Theme saved")).toBeVisible();
  });

  it("rolls back the theme and shows a plain error when saving fails", async () => {
    const onSaved = vi.fn();
    api.setTheme.mockRejectedValueOnce(new Error("theme store locked"));
    render(<Appearance theme="soft-charcoal" onSaved={onSaved} />);

    await userEvent.click(screen.getByRole("button", { name: "Light" }));
    expect(themeSpy.applyTheme).toHaveBeenNthCalledWith(1, "light");
    expect(themeSpy.applyTheme).toHaveBeenNthCalledWith(2, "soft-charcoal");
    expect(onSaved).not.toHaveBeenCalled();
    expect(await screen.findByRole("alert")).toHaveTextContent("theme store locked");
  });

  it("renders LookRows only when textSize is enabled", () => {
    const { rerender } = render(<Appearance theme="system" onSaved={vi.fn()} />);
    expect(screen.queryByTestId("look-rows")).toBeNull();

    rerender(<Appearance theme="system" textSize onSaved={vi.fn()} />);
    expect(screen.getByTestId("look-rows")).toBeVisible();
  });
});
