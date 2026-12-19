import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { Tooltip } from "./Tooltip";
import { useFloatingLayer } from "./useFloatingLayer";

describe("Tooltip", () => {
  it("shows the label on keyboard focus with aria-describedby", async () => {
    render(
      <Tooltip label="Chat">
        <button type="button">Chat</button>
      </Tooltip>,
    );
    const trigger = screen.getByRole("button", { name: "Chat" });
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    await userEvent.tab();
    expect(trigger).toHaveFocus();
    const tip = await screen.findByRole("tooltip");
    expect(tip).toHaveTextContent("Chat");
    expect(trigger).toHaveAttribute("aria-describedby", tip.id);
  });

  it("shows on pointer hover and hides on Escape", async () => {
    render(
      <Tooltip label="Home">
        <button type="button">Home</button>
      </Tooltip>,
    );
    const trigger = screen.getByRole("button", { name: "Home" });
    fireEvent.pointerEnter(trigger, { pointerType: "mouse" });
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Home");
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
  });

  it("shows after a touch press-and-hold and hides on blur", async () => {
    vi.useFakeTimers();
    render(
      <Tooltip label="Devices">
        <button type="button">Devices</button>
      </Tooltip>,
    );
    const trigger = screen.getByRole("button", { name: "Devices" });
    fireEvent.pointerDown(trigger, { pointerType: "touch", pointerId: 1 });
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    await act(async () => {
      vi.advanceTimersByTime(500);
    });
    expect(screen.getByRole("tooltip")).toHaveTextContent("Devices");
    fireEvent.blur(trigger);
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
    vi.useRealTimers();
  });

  it("cancels a pending touch hold on disable and does not revive it on re-enable", async () => {
    vi.useFakeTimers();
    try {
      const tree = (disabled: boolean) => (
        <Tooltip label="Devices" disabled={disabled}>
          <button type="button" aria-describedby="hint">Devices</button>
        </Tooltip>
      );
      const { rerender } = render(tree(false));
      const trigger = screen.getByRole("button", { name: "Devices" });
      fireEvent.pointerDown(trigger, { pointerType: "touch", pointerId: 1 });
      rerender(tree(true));
      await act(async () => vi.advanceTimersByTime(500));
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
      expect(trigger).toHaveAttribute("aria-describedby", "hint");
      rerender(tree(false));
      expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
      fireEvent.pointerDown(trigger, { pointerType: "touch", pointerId: 1 });
      await act(async () => vi.advanceTimersByTime(500));
      expect(screen.getByRole("tooltip")).toHaveTextContent("Devices");
    } finally {
      vi.useRealTimers();
    }
  });

  it("hides on scroll while open", async () => {
    render(
      <Tooltip label="Fleet">
        <button type="button">Fleet</button>
      </Tooltip>,
    );
    const trigger = screen.getByRole("button", { name: "Fleet" });
    fireEvent.pointerEnter(trigger, { pointerType: "mouse" });
    expect(await screen.findByRole("tooltip")).toBeInTheDocument();
    fireEvent.scroll(window);
    expect(screen.queryByRole("tooltip")).not.toBeInTheDocument();
  });
});

/** Same positioning helper drives a popover — no second floating library. */
function DemoPopover() {
  const [open, setOpen] = useState(false);
  const { setReference, setFloating, floatingStyles } = useFloatingLayer({
    open,
    placement: "bottom",
  });
  return (
    <div>
      <button type="button" ref={setReference} onClick={() => setOpen((v) => !v)}>
        Open
      </button>
      {open && (
        <div ref={setFloating} role="dialog" style={floatingStyles} data-testid="popover">
          Popover body
        </div>
      )}
    </div>
  );
}

describe("useFloatingLayer reuse", () => {
  it("positions a popover with the same helper, no second library", async () => {
    render(<DemoPopover />);
    await userEvent.click(screen.getByRole("button", { name: "Open" }));
    const pop = await screen.findByTestId("popover");
    expect(pop).toHaveTextContent("Popover body");
    expect(pop).toHaveAttribute("role", "dialog");
    await act(async () => {});
  });
});
