import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MessageMenu } from "./DeleteMessage";
import { Menu, MenuItem } from "./Menu";
import { MENU_VIEWPORT_PAD, placeMenuInViewport } from "./menuPlacement";

function rect(partial: Partial<DOMRect> & Pick<DOMRect, "left" | "top" | "width" | "height">): DOMRect {
  const left = partial.left;
  const top = partial.top;
  const width = partial.width;
  const height = partial.height;
  return {
    left,
    top,
    width,
    height,
    right: left + width,
    bottom: top + height,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

describe("Menu", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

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

  it("Home moves to the first item and End to the last", async () => {
    const user = userEvent.setup();
    render(
      <Menu aria-label="Demo">
        <MenuItem>Open</MenuItem>
        <MenuItem>Save</MenuItem>
        <MenuItem>Close</MenuItem>
      </Menu>,
    );
    screen.getByRole("menuitem", { name: "Open" }).focus();
    await user.keyboard("{End}");
    expect(screen.getByRole("menuitem", { name: "Close" })).toHaveFocus();
    await user.keyboard("{Home}");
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

  it("flips and stays inside the viewport when anchored at the bottom-right", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 400 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    const spy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.getAttribute("role") === "menu") {
        const left = Number.parseFloat(this.style.left || "350");
        const top = Number.parseFloat(this.style.top || "250");
        return rect({ left, top, width: 120, height: 100 });
      }
      return rect({ left: 0, top: 0, width: 0, height: 0 });
    });

    render(
      <Menu aria-label="Demo" className="feed-menu tab-menu" style={{ left: 350, top: 250 }}>
        <MenuItem>Open</MenuItem>
        <MenuItem>Save</MenuItem>
      </Menu>,
    );
    const menu = screen.getByRole("menu", { name: "Demo" });
    expect(menu).toHaveAttribute("data-align", "end");
    expect(menu).toHaveAttribute("data-side", "top");
    const box = menu.getBoundingClientRect();
    expect(box.left).toBeGreaterThanOrEqual(MENU_VIEWPORT_PAD);
    expect(box.top).toBeGreaterThanOrEqual(MENU_VIEWPORT_PAD);
    expect(box.right).toBeLessThanOrEqual(window.innerWidth - MENU_VIEWPORT_PAD);
    expect(box.bottom).toBeLessThanOrEqual(window.innerHeight - MENU_VIEWPORT_PAD);
    expect(box.left).toBe(230);
    expect(box.top).toBe(150);
    spy.mockRestore();
  });

  it("stays inside the viewport when anchored at the top-left", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 400 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    const spy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.getAttribute("role") === "menu") {
        const left = Number.parseFloat(this.style.left || "0");
        const top = Number.parseFloat(this.style.top || "0");
        return rect({ left, top, width: 120, height: 100 });
      }
      return rect({ left: 0, top: 0, width: 0, height: 0 });
    });

    render(
      <Menu aria-label="Demo" className="feed-menu tab-menu" style={{ left: 0, top: 0 }}>
        <MenuItem>Open</MenuItem>
      </Menu>,
    );
    const menu = screen.getByRole("menu", { name: "Demo" });
    expect(menu).not.toHaveAttribute("data-align");
    expect(menu).not.toHaveAttribute("data-side");
    const box = menu.getBoundingClientRect();
    expect(box.left).toBe(MENU_VIEWPORT_PAD);
    expect(box.top).toBe(MENU_VIEWPORT_PAD);
    expect(box.right).toBeLessThanOrEqual(window.innerWidth - MENU_VIEWPORT_PAD);
    expect(box.bottom).toBeLessThanOrEqual(window.innerHeight - MENU_VIEWPORT_PAD);
    spy.mockRestore();
  });
});

describe("placeMenuInViewport for CSS-anchored menus", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("sets data-align and data-side when an absolute menu would overflow", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 400 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    const el = document.createElement("div");
    el.className = "board-menu";
    document.body.appendChild(el);
    vi.spyOn(el, "getBoundingClientRect").mockReturnValue(
      rect({ left: window.innerWidth - 40, top: 200, width: 140, height: 120 }),
    );
    const placed = placeMenuInViewport(el);
    expect(placed.flippedX).toBe(true);
    expect(placed.flippedY).toBe(true);
    expect(el.dataset.align).toBe("end");
    expect(el.dataset.side).toBe("top");
    el.remove();
  });
});

describe("shared Menu consumers", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  function mockMenuBox() {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 400 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    return vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.getAttribute("role") === "menu") {
        const left = Number.parseFloat(this.style.left || "350");
        const top = Number.parseFloat(this.style.top || "250");
        return rect({ left, top, width: 120, height: 100 });
      }
      return rect({ left: 0, top: 0, width: 0, height: 0 });
    });
  }

  it("positioned tab-menu flips at the bottom-right and Home/End walk its items", async () => {
    const user = userEvent.setup();
    const spy = mockMenuBox();
    render(
      <Menu className="feed-menu tab-menu" aria-label="Chat" style={{ left: 350, top: 250 }} onClose={() => {}}>
        <MenuItem onClick={() => {}}>Open</MenuItem>
      </Menu>,
    );
    const menu = screen.getByRole("menu", { name: "Chat" });
    expect(menu).toHaveAttribute("data-align", "end");
    expect(menu).toHaveAttribute("data-side", "top");
    const box = menu.getBoundingClientRect();
    expect(box.right).toBeLessThanOrEqual(window.innerWidth - MENU_VIEWPORT_PAD);
    expect(box.bottom).toBeLessThanOrEqual(window.innerHeight - MENU_VIEWPORT_PAD);
    const item = screen.getByRole("menuitem", { name: "Open" });
    item.focus();
    await user.keyboard("{End}");
    expect(item).toHaveFocus();
    await user.keyboard("{Home}");
    expect(item).toHaveFocus();
    spy.mockRestore();
  });

  it("MessageMenu flips at the bottom-right and Home/End walk its items", async () => {
    const user = userEvent.setup();
    const spy = mockMenuBox();
    render(
      <MessageMenu at={{ x: 350, y: 250 }} onDelete={() => {}} onClose={() => {}} />,
    );
    const menu = screen.getByRole("menu", { name: "Message" });
    expect(menu).toHaveAttribute("data-align", "end");
    expect(menu).toHaveAttribute("data-side", "top");
    const item = screen.getByRole("menuitem", { name: "Delete message…" });
    item.focus();
    await user.keyboard("{End}{Home}");
    expect(item).toHaveFocus();
    spy.mockRestore();
  });
});
