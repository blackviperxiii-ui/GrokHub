import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { Menu, MenuItem } from "./Menu";

describe("Menu", () => {
  it("moves focus with the arrow keys, wrapping at both ends", async () => {
    const user = userEvent.setup();
    render(
      <Menu aria-label="Demo">
        <MenuItem>Open</MenuItem>
        <MenuItem>Save</MenuItem>
        <MenuItem>Close</MenuItem>
      </Menu>,
    );
    screen.getByRole("menuitem", { name: "Open" }).focus();
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("menuitem", { name: "Save" })).toHaveFocus();
    await user.keyboard("{ArrowUp}{ArrowUp}");
    expect(screen.getByRole("menuitem", { name: "Close" })).toHaveFocus();
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("menuitem", { name: "Open" })).toHaveFocus();
  });

  it("calls onClose on Escape and runs the item's action on click", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onSave = vi.fn();
    render(
      <Menu aria-label="Demo" onClose={onClose}>
        <MenuItem onClick={onSave}>Save</MenuItem>
      </Menu>,
    );
    await user.click(screen.getByRole("menuitem", { name: "Save" }));
    expect(onSave).toHaveBeenCalledTimes(1);
    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("skips disabled items during arrow navigation", async () => {
    const user = userEvent.setup();
    render(
      <Menu aria-label="Demo">
        <MenuItem>Open</MenuItem>
        <MenuItem disabled>Saved</MenuItem>
        <MenuItem>Close</MenuItem>
      </Menu>,
    );
    screen.getByRole("menuitem", { name: "Open" }).focus();
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("menuitem", { name: "Close" })).toHaveFocus();
  });
});
